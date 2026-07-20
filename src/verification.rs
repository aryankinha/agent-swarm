use std::{path::Path, sync::Arc};

use crate::{
    config::VerificationStepConfig,
    domain::{Task, VerificationEvidence, VerificationKind, VerificationReport},
    error::{AgentSwarmError, Result},
    security::{CommandRunner, CommandSpec, ProjectSandbox},
};

#[derive(Clone)]
pub struct VerificationPipeline {
    sandbox: ProjectSandbox,
    runner: Arc<CommandRunner>,
    steps: Vec<VerificationStepConfig>,
}

impl VerificationPipeline {
    pub fn new(
        sandbox: ProjectSandbox,
        strict_sandbox: bool,
        steps: Vec<VerificationStepConfig>,
    ) -> Self {
        Self {
            runner: Arc::new(CommandRunner::new(sandbox.clone(), strict_sandbox)),
            sandbox,
            steps,
        }
    }

    pub fn with_detected_steps(
        sandbox: ProjectSandbox,
        strict_sandbox: bool,
        workspace: &Path,
    ) -> Self {
        let mut steps = Vec::new();
        if workspace.join("Cargo.toml").exists() {
            steps.extend([
                step("tests", "cargo test --all-targets", 900),
                step("lint", "cargo clippy --all-targets -- -D warnings", 900),
                step("format", "cargo fmt --all -- --check", 300),
            ]);
        }
        if workspace.join("Package.swift").exists() {
            steps.push(step("tests", "swift test --disable-sandbox", 900));
        } else if workspace.join("apps/macos/Package.swift").exists() {
            steps.push(step(
                "tests",
                "swift test --disable-sandbox --package-path apps/macos",
                900,
            ));
        }
        if workspace.join("package.json").exists() {
            steps.push(step("tests", "npm test", 900));
        }
        Self::new(sandbox, strict_sandbox, steps)
    }

    pub async fn run(
        &self,
        task: &Task,
        workspace: &Path,
        changed_paths: &[std::path::PathBuf],
    ) -> VerificationReport {
        let mut evidence = Vec::new();
        let security_result = self.sandbox.validate_changed_paths(
            &task.contract,
            changed_paths.iter().map(|path| path.as_path()),
        );
        evidence.push(VerificationEvidence {
            kind: VerificationKind::Security,
            passed: security_result.is_ok(),
            command: "internal: changed-path and symlink policy".into(),
            exit_code: Some(if security_result.is_ok() { 0 } else { 1 }),
            duration_ms: 0,
            output: security_result
                .err()
                .map(|error| error.to_string())
                .unwrap_or_else(|| "All changed paths are inside the worker contract.".into()),
        });

        let architecture_passed = changed_paths.iter().all(|path| {
            path != Path::new("agentswarm.toml")
                && !path.starts_with(".git")
                && !path.starts_with(".project-ai/brain")
                && !path.starts_with(".project-ai/index")
                && !path.starts_with(".project-ai/logs")
                && !path.starts_with(".project-ai/runtime")
                && !path.starts_with(".project-ai/worktrees")
                && !path.starts_with(".project-ai/agents")
                && !path.starts_with(".project-ai/tasks")
                && path != Path::new(".project-ai/memory/current-sprint.md")
        });
        evidence.push(VerificationEvidence {
            kind: VerificationKind::Architecture,
            passed: architecture_passed,
            command: "internal: protected control-plane boundary".into(),
            exit_code: Some(if architecture_passed { 0 } else { 1 }),
            duration_ms: 0,
            output: if architecture_passed {
                "No protected Brain or state-store path changed.".into()
            } else {
                "A protected control-plane path changed.".into()
            },
        });

        if !self.steps.iter().any(|step| step.required) {
            let output = if self.steps.is_empty() {
                "No executable verification steps were configured or detected; acceptance fails closed."
            } else {
                "All configured verification steps are optional; at least one required executable verification gate is needed for acceptance."
            };
            evidence.push(VerificationEvidence {
                kind: VerificationKind::StaticAnalysis,
                passed: false,
                command: "internal: executable verification gate discovery".into(),
                exit_code: None,
                duration_ms: 0,
                output: output.into(),
            });
        }

        if evidence.iter().all(|item| item.passed) {
            for configured in &self.steps {
                let kind = match verification_kind(&configured.kind) {
                    Ok(kind) => kind,
                    Err(error) => {
                        evidence.push(VerificationEvidence {
                            kind: VerificationKind::StaticAnalysis,
                            passed: false,
                            command: configured.command.clone(),
                            exit_code: None,
                            duration_ms: 0,
                            output: error.to_string(),
                        });
                        break;
                    }
                };
                let result = CommandSpec::from_command_line(
                    &configured.command,
                    workspace.to_path_buf(),
                    configured.timeout_seconds,
                );
                let command_result = match result {
                    Ok(spec) => self.runner.run(&format!("verify-{}", task.id), &spec).await,
                    Err(error) => Err(error),
                };
                match command_result {
                    Ok(output) => {
                        let passed = output.succeeded() || !configured.required;
                        evidence.push(VerificationEvidence {
                            kind,
                            passed,
                            command: configured.command.clone(),
                            exit_code: output.exit_code,
                            duration_ms: output.duration_ms,
                            output: output.combined_output(),
                        });
                        if !passed {
                            break;
                        }
                    }
                    Err(error) => {
                        evidence.push(VerificationEvidence {
                            kind,
                            passed: !configured.required,
                            command: configured.command.clone(),
                            exit_code: None,
                            duration_ms: 0,
                            output: error.to_string(),
                        });
                        if configured.required {
                            break;
                        }
                    }
                }
            }
        }
        VerificationReport {
            task_id: task.id.clone(),
            passed: !evidence.is_empty() && evidence.iter().all(|item| item.passed),
            evidence,
        }
    }
}

fn step(kind: &str, command: &str, timeout_seconds: u64) -> VerificationStepConfig {
    VerificationStepConfig {
        kind: kind.into(),
        command: command.into(),
        timeout_seconds,
        required: true,
    }
}

fn verification_kind(value: &str) -> Result<VerificationKind> {
    match value {
        "tests" => Ok(VerificationKind::Tests),
        "lint" => Ok(VerificationKind::Lint),
        "format" => Ok(VerificationKind::Format),
        "static_analysis" => Ok(VerificationKind::StaticAnalysis),
        "security" => Ok(VerificationKind::Security),
        "architecture" => Ok(VerificationKind::Architecture),
        _ => Err(AgentSwarmError::Configuration(format!(
            "unknown verification kind: {value}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::domain::{TaskStatus, WorkerContract, WorkerKind};

    fn task() -> Task {
        let mut task = Task::new(
            "verify fixture",
            WorkerKind::Testing,
            1,
            WorkerContract {
                goal: "verify fixture".into(),
                allowed_files: vec!["outputs".into()],
                forbidden_files: vec![".project-ai".into()],
                time_budget_seconds: 60,
                token_budget: 100,
                expected_output: "verified output".into(),
                validation_rules: vec![],
            },
        )
        .unwrap();
        task.transition(TaskStatus::Ready).unwrap();
        task
    }

    #[tokio::test]
    async fn all_optional_steps_fail_closed_without_running_as_acceptance_gates() {
        let project = TempDir::new().unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let pipeline = VerificationPipeline::new(
            sandbox,
            false,
            vec![VerificationStepConfig {
                kind: "tests".into(),
                command: "/usr/bin/true".into(),
                timeout_seconds: 10,
                required: false,
            }],
        );

        let report = pipeline.run(&task(), project.path(), &[]).await;

        assert!(!report.passed);
        assert!(report.evidence.iter().any(|evidence| {
            !evidence.passed && evidence.output.contains("verification steps are optional")
        }));
    }
}
