use std::{fmt, str::FromStr};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::error::{AgentSwarmError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TaskStatus {
    Todo,
    Ready,
    Running,
    Verify,
    Done,
    Failed,
}

impl TaskStatus {
    pub const ALL: [Self; 6] = [
        Self::Todo,
        Self::Ready,
        Self::Running,
        Self::Verify,
        Self::Done,
        Self::Failed,
    ];

    pub fn can_transition_to(self, next: Self) -> bool {
        matches!(
            (self, next),
            (Self::Todo, Self::Ready)
                | (Self::Ready, Self::Running)
                | (Self::Running, Self::Verify)
                | (Self::Running, Self::Failed)
                | (Self::Verify, Self::Done)
                | (Self::Verify, Self::Failed)
                | (Self::Failed, Self::Ready)
        )
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Todo => "TODO",
            Self::Ready => "READY",
            Self::Running => "RUNNING",
            Self::Verify => "VERIFY",
            Self::Done => "DONE",
            Self::Failed => "FAILED",
        };
        f.write_str(value)
    }
}

impl FromStr for TaskStatus {
    type Err = AgentSwarmError;

    fn from_str(value: &str) -> Result<Self> {
        match value.to_ascii_uppercase().as_str() {
            "TODO" => Ok(Self::Todo),
            "READY" => Ok(Self::Ready),
            "RUNNING" => Ok(Self::Running),
            "VERIFY" => Ok(Self::Verify),
            "DONE" => Ok(Self::Done),
            "FAILED" => Ok(Self::Failed),
            _ => Err(AgentSwarmError::Configuration(format!(
                "unknown task status: {value}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkerKind {
    Backend,
    Frontend,
    Research,
    Documentation,
    Testing,
    Refactoring,
    Security,
    DevOps,
    Architecture,
}

impl fmt::Display for WorkerKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let value = match self {
            Self::Backend => "backend",
            Self::Frontend => "frontend",
            Self::Research => "research",
            Self::Documentation => "documentation",
            Self::Testing => "testing",
            Self::Refactoring => "refactoring",
            Self::Security => "security",
            Self::DevOps => "devops",
            Self::Architecture => "architecture",
        };
        f.write_str(value)
    }
}

impl FromStr for WorkerKind {
    type Err = AgentSwarmError;

    fn from_str(value: &str) -> Result<Self> {
        match value.to_ascii_lowercase().as_str() {
            "backend" => Ok(Self::Backend),
            "frontend" => Ok(Self::Frontend),
            "research" => Ok(Self::Research),
            "documentation" | "docs" => Ok(Self::Documentation),
            "testing" | "test" => Ok(Self::Testing),
            "refactoring" | "refactor" => Ok(Self::Refactoring),
            "security" => Ok(Self::Security),
            "devops" => Ok(Self::DevOps),
            "architecture" => Ok(Self::Architecture),
            _ => Err(AgentSwarmError::Configuration(format!(
                "unknown worker kind: {value}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerContract {
    pub goal: String,
    pub allowed_files: Vec<String>,
    #[serde(default)]
    pub forbidden_files: Vec<String>,
    pub time_budget_seconds: u64,
    pub token_budget: u64,
    pub expected_output: String,
    #[serde(default)]
    pub validation_rules: Vec<String>,
}

impl WorkerContract {
    pub fn validate_shape(&self) -> Result<()> {
        if self.goal.trim().is_empty() {
            return Err(AgentSwarmError::InvalidContract(
                "goal must not be empty".into(),
            ));
        }
        if self.allowed_files.is_empty() {
            return Err(AgentSwarmError::InvalidContract(
                "at least one allowed file or directory is required".into(),
            ));
        }
        for scope in self.allowed_files.iter().chain(self.forbidden_files.iter()) {
            if scope.trim().is_empty() {
                return Err(AgentSwarmError::InvalidContract(
                    "file scopes must not be empty".into(),
                ));
            }
            if scope.contains(',') {
                return Err(AgentSwarmError::InvalidContract(
                    "file scopes must not contain commas".into(),
                ));
            }
        }
        if self.time_budget_seconds == 0 {
            return Err(AgentSwarmError::InvalidContract(
                "time budget must be greater than zero".into(),
            ));
        }
        if self.token_budget == 0 {
            return Err(AgentSwarmError::InvalidContract(
                "token budget must be greater than zero".into(),
            ));
        }
        if self.expected_output.trim().is_empty() {
            return Err(AgentSwarmError::InvalidContract(
                "expected output must not be empty".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub worker: WorkerKind,
    pub status: TaskStatus,
    pub priority: i32,
    #[serde(default)]
    pub dependencies: Vec<String>,
    pub contract: WorkerContract,
    pub attempts: u32,
    pub max_attempts: u32,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub last_error: Option<String>,
}

impl Task {
    pub fn new(
        title: impl Into<String>,
        worker: WorkerKind,
        priority: i32,
        contract: WorkerContract,
    ) -> Result<Self> {
        contract.validate_shape()?;
        let title = title.into();
        if title.trim().is_empty() {
            return Err(AgentSwarmError::InvalidContract(
                "task title must not be empty".into(),
            ));
        }
        let now = Utc::now();
        Ok(Self {
            id: Uuid::new_v4().to_string(),
            title,
            worker,
            status: TaskStatus::Todo,
            priority,
            dependencies: Vec::new(),
            contract,
            attempts: 0,
            max_attempts: 2,
            created_at: now,
            updated_at: now,
            last_error: None,
        })
    }

    pub fn transition(&mut self, next: TaskStatus) -> Result<()> {
        if !self.status.can_transition_to(next) {
            return Err(AgentSwarmError::InvalidTransition {
                from: self.status.to_string(),
                to: next.to_string(),
            });
        }
        self.status = next;
        self.updated_at = Utc::now();
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedTask {
    pub title: String,
    pub worker: WorkerKind,
    pub priority: i32,
    #[serde(default)]
    pub dependencies: Vec<usize>,
    pub contract: WorkerContract,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Roadmap {
    pub goal: String,
    pub rationale: String,
    pub tasks: Vec<PlannedTask>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectSnapshot {
    pub root: String,
    pub vision: String,
    pub architecture: String,
    pub current_sprint: String,
    pub tasks: Vec<Task>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub sequence: i64,
    pub occurred_at: DateTime<Utc>,
    pub kind: String,
    pub task_id: Option<String>,
    pub payload: serde_json::Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationKind {
    Tests,
    Lint,
    Format,
    StaticAnalysis,
    Security,
    Architecture,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationEvidence {
    pub kind: VerificationKind,
    pub passed: bool,
    pub command: String,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub output: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerificationReport {
    pub task_id: String,
    pub passed: bool,
    pub evidence: Vec<VerificationEvidence>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> WorkerContract {
        WorkerContract {
            goal: "Create a focused change".into(),
            allowed_files: vec!["src/".into()],
            forbidden_files: vec![".project-ai/brain/".into()],
            time_budget_seconds: 60,
            token_budget: 1_000,
            expected_output: "A tested patch".into(),
            validation_rules: vec!["cargo test".into()],
        }
    }

    #[test]
    fn lifecycle_has_no_hidden_transitions() {
        let mut task = Task::new("test", WorkerKind::Testing, 1, contract()).unwrap();
        for status in [
            TaskStatus::Ready,
            TaskStatus::Running,
            TaskStatus::Verify,
            TaskStatus::Done,
        ] {
            task.transition(status).unwrap();
        }
        assert_eq!(task.status, TaskStatus::Done);
        assert!(task.transition(TaskStatus::Running).is_err());
    }

    #[test]
    fn contract_requires_budgets_and_scope() {
        let mut invalid = contract();
        invalid.allowed_files.clear();
        assert!(invalid.validate_shape().is_err());

        let mut blank = contract();
        blank.allowed_files = vec!["   ".into()];
        assert!(blank.validate_shape().is_err());

        let mut comma_delimited = contract();
        comma_delimited.allowed_files = vec!["src,tests".into()];
        assert!(comma_delimited.validate_shape().is_err());
    }
}
