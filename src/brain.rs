use crate::{
    domain::{
        PlannedTask, ProjectSnapshot, Roadmap, Task, VerificationReport, WorkerContract, WorkerKind,
    },
    error::Result,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptanceDecision {
    Accept,
    Reject,
}

/// The Brain is intentionally a pure decision port. It receives immutable state
/// and evidence, and owns no filesystem, process, Git, or database capability.
pub trait Brain: Send + Sync {
    fn create_roadmap(&self, goal: &str, snapshot: &ProjectSnapshot) -> Result<Roadmap>;

    fn decide(&self, task: &Task, verification: &VerificationReport) -> Result<AcceptanceDecision>;

    fn project_complete(&self, snapshot: &ProjectSnapshot) -> bool;
}

#[derive(Debug, Default)]
pub struct DeterministicBrain;

impl Brain for DeterministicBrain {
    fn create_roadmap(&self, goal: &str, _snapshot: &ProjectSnapshot) -> Result<Roadmap> {
        let forbidden = vec![
            "agentswarm.toml".into(),
            ".git".into(),
            ".project-ai/brain".into(),
            ".project-ai/index".into(),
            ".project-ai/logs".into(),
            ".project-ai/runtime".into(),
            ".project-ai/worktrees".into(),
        ];
        let contract = |worker: WorkerKind, task_goal: String, expected: &str| WorkerContract {
            goal: task_goal,
            allowed_files: match worker {
                WorkerKind::Architecture => vec![".project-ai/architecture".into()],
                WorkerKind::Testing => vec!["tests".into(), "src".into()],
                WorkerKind::Documentation => vec!["README.md".into(), "docs".into()],
                _ => vec![".".into()],
            },
            forbidden_files: forbidden.clone(),
            time_budget_seconds: 1_800,
            token_budget: 24_000,
            expected_output: expected.into(),
            validation_rules: vec!["All configured verification gates pass".into()],
        };

        Ok(Roadmap {
            goal: goal.into(),
            rationale: "Establish architecture, implement the goal, then verify and document it. Dependencies are explicit so independent verification work can run concurrently.".into(),
            tasks: vec![
                PlannedTask {
                    title: "Define implementation architecture".into(),
                    worker: WorkerKind::Architecture,
                    priority: 100,
                    dependencies: vec![],
                    contract: contract(
                        WorkerKind::Architecture,
                        format!("Analyze the project and define an implementation architecture for: {goal}"),
                        "An architecture note with boundaries, risks, and acceptance checks",
                    ),
                },
                PlannedTask {
                    title: "Implement project goal".into(),
                    worker: WorkerKind::Backend,
                    priority: 90,
                    dependencies: vec![0],
                    contract: contract(
                        WorkerKind::Backend,
                        format!("Implement the requested project goal: {goal}"),
                        "A focused implementation with no out-of-scope changes",
                    ),
                },
                PlannedTask {
                    title: "Add and run tests".into(),
                    worker: WorkerKind::Testing,
                    priority: 80,
                    dependencies: vec![1],
                    contract: contract(
                        WorkerKind::Testing,
                        format!("Add objective tests for the implemented goal: {goal}"),
                        "Tests that demonstrate success and reject unsafe behavior",
                    ),
                },
                PlannedTask {
                    title: "Document the completed behavior".into(),
                    worker: WorkerKind::Documentation,
                    priority: 70,
                    dependencies: vec![1],
                    contract: contract(
                        WorkerKind::Documentation,
                        format!("Document the implemented goal and its operation: {goal}"),
                        "Accurate setup, usage, architecture, and limitation documentation",
                    ),
                },
            ],
        })
    }

    fn decide(
        &self,
        _task: &Task,
        verification: &VerificationReport,
    ) -> Result<AcceptanceDecision> {
        Ok(
            if verification.passed && verification.evidence.iter().all(|item| item.passed) {
                AcceptanceDecision::Accept
            } else {
                AcceptanceDecision::Reject
            },
        )
    }

    fn project_complete(&self, snapshot: &ProjectSnapshot) -> bool {
        !snapshot.tasks.is_empty()
            && snapshot
                .tasks
                .iter()
                .all(|task| task.status == crate::domain::TaskStatus::Done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_plan_has_explicit_dependencies() {
        let snapshot = ProjectSnapshot {
            root: "/tmp/project".into(),
            vision: String::new(),
            architecture: String::new(),
            current_sprint: String::new(),
            tasks: vec![],
        };
        let roadmap = DeterministicBrain
            .create_roadmap("ship v1", &snapshot)
            .unwrap();
        assert_eq!(roadmap.tasks.len(), 4);
        assert_eq!(roadmap.tasks[2].dependencies, vec![1]);
    }
}
