use crate::{
    domain::{Task, TaskStatus},
    error::Result,
};

pub fn transition(task: &mut Task, next: TaskStatus) -> Result<()> {
    task.transition(next)
}

pub fn recover_after_restart(task: &mut Task) -> Result<bool> {
    if matches!(task.status, TaskStatus::Running | TaskStatus::Verify) {
        if task.attempts >= task.max_attempts {
            task.status = TaskStatus::Failed;
            task.last_error = Some("Restart recovery found an exhausted attempt budget".into());
        } else {
            task.status = TaskStatus::Ready;
            task.last_error = Some("Recovered after orchestrator restart".into());
        }
        task.updated_at = chrono::Utc::now();
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use crate::domain::{WorkerContract, WorkerKind};

    use super::*;

    #[test]
    fn interrupted_work_returns_to_ready() {
        let contract = WorkerContract {
            goal: "x".into(),
            allowed_files: vec!["src".into()],
            forbidden_files: vec![],
            time_budget_seconds: 1,
            token_budget: 1,
            expected_output: "x".into(),
            validation_rules: vec![],
        };
        let mut task = Task::new("x", WorkerKind::Backend, 0, contract).unwrap();
        task.transition(TaskStatus::Ready).unwrap();
        task.transition(TaskStatus::Running).unwrap();
        assert!(recover_after_restart(&mut task).unwrap());
        assert_eq!(task.status, TaskStatus::Ready);
    }

    #[test]
    fn exhausted_interrupted_work_recovers_as_visible_failure() {
        let contract = WorkerContract {
            goal: "x".into(),
            allowed_files: vec!["src".into()],
            forbidden_files: vec![],
            time_budget_seconds: 1,
            token_budget: 1,
            expected_output: "x".into(),
            validation_rules: vec![],
        };
        let mut task = Task::new("x", WorkerKind::Backend, 0, contract).unwrap();
        task.max_attempts = 1;
        task.attempts = 1;
        task.transition(TaskStatus::Ready).unwrap();
        task.transition(TaskStatus::Running).unwrap();
        assert!(recover_after_restart(&mut task).unwrap());
        assert_eq!(task.status, TaskStatus::Failed);
        assert!(task.last_error.unwrap().contains("exhausted"));
    }
}
