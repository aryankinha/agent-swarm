use std::{path::Path, sync::Arc, time::Duration};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::{
    domain::Task,
    error::Result,
    security::{CommandRunner, CommandSpec, ProjectSandbox},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerResult {
    pub succeeded: bool,
    pub summary: String,
    pub raw_output: String,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Deserialize)]
struct McoRunEnvelope {
    decision: String,
    terminal_state: String,
    provider_success_count: usize,
    provider_failure_count: usize,
}

#[async_trait]
pub trait WorkerAdapter: Send + Sync {
    fn name(&self) -> &str;

    async fn execute(&self, task: &Task, workspace: &Path) -> Result<WorkerResult>;
}

#[derive(Clone)]
pub struct McoWorkerAdapter {
    name: String,
    executable: String,
    providers: Vec<String>,
    runner: Arc<CommandRunner>,
    sandbox: ProjectSandbox,
}

impl McoWorkerAdapter {
    pub fn new(
        sandbox: ProjectSandbox,
        executable: impl Into<String>,
        providers: Vec<String>,
        strict_sandbox: bool,
    ) -> Self {
        let runner = CommandRunner::new(sandbox.clone(), strict_sandbox).with_local_network(true);
        Self {
            name: "mco".into(),
            executable: executable.into(),
            providers,
            runner: Arc::new(runner),
            sandbox,
        }
    }

    fn executable_path(&self) -> Result<String> {
        let path = Path::new(&self.executable);
        if path.is_absolute() {
            if self.sandbox.contains(path) {
                Ok(path.to_string_lossy().into_owned())
            } else {
                Err(crate::error::AgentSwarmError::SandboxEscape(
                    path.to_path_buf(),
                ))
            }
        } else {
            Ok(self.sandbox.resolve(path)?.to_string_lossy().into_owned())
        }
    }

    fn prompt(task: &Task) -> Result<String> {
        #[derive(Serialize)]
        struct Envelope<'a> {
            role: String,
            task_id: &'a str,
            contract: &'a crate::domain::WorkerContract,
            instruction: &'static str,
        }
        serde_json::to_string_pretty(&Envelope {
            role: task.worker.to_string(),
            task_id: &task.id,
            contract: &task.contract,
            instruction: "Execute only this contract. Do not change project direction. Stop when the expected output is complete and run the listed validation rules.",
        })
        .map_err(Into::into)
    }
}

#[async_trait]
impl WorkerAdapter for McoWorkerAdapter {
    fn name(&self) -> &str {
        &self.name
    }

    async fn execute(&self, task: &Task, workspace: &Path) -> Result<WorkerResult> {
        self.sandbox.validate_contract(&task.contract)?;
        let providers = self.providers.join(",");
        let scope = task.contract.allowed_files.join(",");
        let executable = self.executable_path()?;
        let spec = CommandSpec {
            executable,
            arguments: vec![
                "run".into(),
                "--repo".into(),
                workspace.to_string_lossy().into_owned(),
                "--file".into(),
                "-".into(),
                "--providers".into(),
                providers,
                "--target-paths".into(),
                scope.clone(),
                "--task-id".into(),
                task.id.clone(),
                "--execution-mode".into(),
                "write".into(),
                "--allow-paths".into(),
                scope,
                "--enforcement-mode".into(),
                "strict".into(),
                "--result-mode".into(),
                "stdout".into(),
                "--json".into(),
                "--review-hard-timeout".into(),
                task.contract.time_budget_seconds.to_string(),
            ],
            working_directory: workspace.to_path_buf(),
            timeout_seconds: task.contract.time_budget_seconds,
            stdin: Some(Self::prompt(task)?),
            extra_environment: Default::default(),
        };
        let output = self.runner.run(&task.id, &spec).await?;
        let raw = output.combined_output();
        let parsed = serde_json::from_str::<McoRunEnvelope>(&output.stdout);
        let semantic_success = parsed.as_ref().is_ok_and(|result| {
            result.decision == "PASS"
                && result.terminal_state == "COMPLETED"
                && result.provider_failure_count == 0
                && result.provider_success_count == self.providers.len()
        });
        let succeeded = output.succeeded() && semantic_success;
        Ok(WorkerResult {
            succeeded,
            summary: if succeeded {
                format!(
                    "MCO completed task with provider team {}",
                    self.providers.join(", ")
                )
            } else if output.succeeded() {
                match parsed {
                    Ok(result) => format!(
                        "MCO did not produce an all-provider PASS (decision={}, terminal_state={}, success={}, failure={})",
                        result.decision,
                        result.terminal_state,
                        result.provider_success_count,
                        result.provider_failure_count
                    ),
                    Err(error) => format!("MCO returned invalid JSON: {error}"),
                }
            } else {
                "MCO worker failed".into()
            },
            raw_output: raw,
            exit_code: output.exit_code,
        })
    }
}

#[derive(Debug, Clone)]
pub struct MockWorkerAdapter {
    pub delay: Duration,
    pub fail: bool,
}

impl Default for MockWorkerAdapter {
    fn default() -> Self {
        Self {
            delay: Duration::from_millis(10),
            fail: false,
        }
    }
}

#[async_trait]
impl WorkerAdapter for MockWorkerAdapter {
    fn name(&self) -> &str {
        "mock"
    }

    async fn execute(&self, task: &Task, _workspace: &Path) -> Result<WorkerResult> {
        tokio::time::sleep(self.delay).await;
        Ok(WorkerResult {
            succeeded: !self.fail,
            summary: format!("Deterministic mock execution for {}", task.id),
            raw_output: String::new(),
            exit_code: Some(if self.fail { 1 } else { 0 }),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use tempfile::TempDir;

    use crate::domain::{WorkerContract, WorkerKind};

    use super::*;

    #[tokio::test]
    async fn mco_adapter_sends_only_the_typed_contract_and_bounded_flags() {
        let project = TempDir::new().unwrap();
        let executable = project.path().join("mco-fixture");
        std::fs::write(
            &executable,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$PWD/args.txt\"\n/bin/cat > \"$PWD/prompt.json\"\nprintf '{\"decision\":\"PASS\",\"terminal_state\":\"COMPLETED\",\"provider_success_count\":1,\"provider_failure_count\":0}\\n'\n",
        )
        .unwrap();
        let mut permissions = std::fs::metadata(&executable).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&executable, permissions).unwrap();

        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let adapter = McoWorkerAdapter::new(sandbox, "mco-fixture", vec!["codex".into()], false);
        let task = Task::new(
            "fixture",
            WorkerKind::Testing,
            1,
            WorkerContract {
                goal: "exercise MCO".into(),
                allowed_files: vec!["src".into(), "tests".into()],
                forbidden_files: vec!["secrets".into()],
                time_budget_seconds: 30,
                token_budget: 100,
                expected_output: "a patch".into(),
                validation_rules: vec!["tests pass".into()],
            },
        )
        .unwrap();

        let result = adapter.execute(&task, project.path()).await.unwrap();
        assert!(result.succeeded);
        let arguments = std::fs::read_to_string(project.path().join("args.txt")).unwrap();
        for expected in [
            "run",
            "--execution-mode",
            "write",
            "--enforcement-mode",
            "strict",
            "--allow-paths",
            "src,tests",
            "--review-hard-timeout",
            "30",
        ] {
            assert!(arguments.lines().any(|argument| argument == expected));
        }
        let prompt: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(project.path().join("prompt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(prompt["task_id"], task.id);
        assert_eq!(prompt["role"], "testing");
        assert_eq!(prompt["contract"]["goal"], "exercise MCO");
        assert!(prompt.get("project_state").is_none());

        let partial = McoWorkerAdapter::new(
            ProjectSandbox::new(project.path()).unwrap(),
            "mco-fixture",
            vec!["codex".into(), "claude".into()],
            false,
        )
        .execute(&task, project.path())
        .await
        .unwrap();
        assert!(!partial.succeeded);
        assert!(partial.summary.contains("all-provider PASS"));
    }
}
