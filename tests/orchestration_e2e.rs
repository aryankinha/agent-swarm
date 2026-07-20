use std::{
    path::Path,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use agentswarm::{
    AppConfig, MemoryStore, Orchestrator, Task, TaskStatus, WorkerContract, WorkerKind,
    brain::DeterministicBrain,
    config::VerificationStepConfig,
    error::Result,
    memory::IntegrationPublication,
    provider::{WorkerAdapter, WorkerResult},
};
use async_trait::async_trait;
use tempfile::TempDir;

#[derive(Debug)]
struct WritingWorker {
    path_prefix: &'static str,
}

#[derive(Debug)]
struct RenameWorker;

#[derive(Debug)]
struct PanickingWorker;

#[derive(Debug, Default)]
struct FlakyWorker {
    calls: AtomicUsize,
}

#[async_trait]
impl WorkerAdapter for PanickingWorker {
    fn name(&self) -> &str {
        "panicking-test-worker"
    }

    async fn execute(&self, _task: &Task, _workspace: &Path) -> Result<WorkerResult> {
        panic!("intentional worker panic fixture")
    }
}

#[async_trait]
impl WorkerAdapter for FlakyWorker {
    fn name(&self) -> &str {
        "flaky-test-worker"
    }

    async fn execute(&self, task: &Task, workspace: &Path) -> Result<WorkerResult> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Ok(WorkerResult {
                succeeded: false,
                summary: "transient fixture failure".into(),
                raw_output: String::new(),
                exit_code: Some(1),
            });
        }
        std::fs::create_dir_all(workspace.join("outputs"))?;
        std::fs::write(
            workspace.join(format!("outputs/{}.txt", task.id)),
            "recovered",
        )?;
        Ok(WorkerResult {
            succeeded: true,
            summary: "fixture recovered".into(),
            raw_output: String::new(),
            exit_code: Some(0),
        })
    }
}

#[async_trait]
impl WorkerAdapter for RenameWorker {
    fn name(&self) -> &str {
        "rename-test-worker"
    }

    async fn execute(&self, _task: &Task, workspace: &Path) -> Result<WorkerResult> {
        std::fs::create_dir_all(workspace.join("allowed"))?;
        std::fs::rename(
            workspace.join("secret.txt"),
            workspace.join("allowed/exposed.txt"),
        )?;
        Ok(WorkerResult {
            succeeded: true,
            summary: "fixture moved a forbidden source".into(),
            raw_output: String::new(),
            exit_code: Some(0),
        })
    }
}

#[cfg(unix)]
#[derive(Debug)]
struct EscapingSymlinkWorker {
    target: std::path::PathBuf,
}

#[cfg(unix)]
#[async_trait]
impl WorkerAdapter for EscapingSymlinkWorker {
    fn name(&self) -> &str {
        "symlink-test-worker"
    }

    async fn execute(&self, _task: &Task, workspace: &Path) -> Result<WorkerResult> {
        use std::os::unix::fs::symlink;
        std::fs::create_dir_all(workspace.join("allowed"))?;
        symlink(&self.target, workspace.join("allowed/escape"))?;
        Ok(WorkerResult {
            succeeded: true,
            summary: "fixture created an escaping symlink".into(),
            raw_output: String::new(),
            exit_code: Some(0),
        })
    }
}

#[async_trait]
impl WorkerAdapter for WritingWorker {
    fn name(&self) -> &str {
        "writing-test-worker"
    }

    async fn execute(&self, task: &Task, workspace: &Path) -> Result<WorkerResult> {
        for dependency in &task.dependencies {
            if !workspace
                .join("outputs")
                .join(format!("{dependency}.txt"))
                .is_file()
            {
                return Ok(WorkerResult {
                    succeeded: false,
                    summary: format!("dependency {dependency} is not visible in worker base"),
                    raw_output: String::new(),
                    exit_code: Some(1),
                });
            }
        }
        let directory = workspace.join(self.path_prefix);
        std::fs::create_dir_all(&directory)?;
        std::fs::write(directory.join(format!("{}.txt", task.id)), &task.title)?;
        Ok(WorkerResult {
            succeeded: true,
            summary: "fixture wrote one file".into(),
            raw_output: String::new(),
            exit_code: Some(0),
        })
    }
}

fn git(cwd: &Path, arguments: &[&str]) -> String {
    let output = Command::new("/usr/bin/git")
        .args(arguments)
        .current_dir(cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        arguments,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().into()
}

fn repository() -> TempDir {
    let project = TempDir::new().unwrap();
    git(project.path(), &["init", "-b", "main"]);
    std::fs::write(project.path().join("README.md"), "fixture\n").unwrap();
    git(project.path(), &["add", "README.md"]);
    git(
        project.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "initial",
        ],
    );
    project
}

fn task(title: &str, allowed: &str) -> Task {
    let mut task = Task::new(
        title,
        WorkerKind::Backend,
        10,
        WorkerContract {
            goal: title.into(),
            allowed_files: vec![allowed.into()],
            forbidden_files: vec![".project-ai".into()],
            time_budget_seconds: 60,
            token_budget: 100,
            expected_output: "one fixture file".into(),
            validation_rules: vec![],
        },
    )
    .unwrap();
    task.transition(TaskStatus::Ready).unwrap();
    task
}

fn test_config() -> AppConfig {
    let mut config = AppConfig::default();
    config.project.strict_sandbox = false;
    config.verification.steps = vec![VerificationStepConfig {
        kind: "tests".into(),
        command: "/usr/bin/true".into(),
        timeout_seconds: 10,
        required: true,
    }];
    config
}

fn verifying_task(store: &MemoryStore, title: &str) -> Task {
    let task = task(title, "outputs");
    store.save_task(&task, "task.created").unwrap();
    let claimed = store.claim_task(&task.id).unwrap();
    store
        .transition_task(&claimed.id, TaskStatus::Verify)
        .unwrap()
}

fn commit_recovery_fixture(project: &Path, filename: &str) -> String {
    std::fs::write(project.join(filename), "accepted through recovery\n").unwrap();
    git(project, &["add", filename]);
    git(
        project,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "recovery fixture",
        ],
    );
    git(project, &["rev-parse", "HEAD"])
}

#[tokio::test]
async fn restart_finalizes_a_published_integration_before_task_recovery() {
    let project = repository();
    let previous_commit = git(project.path(), &["rev-parse", "HEAD"]);
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let task = verifying_task(&store, "published before crash");
    let merged_commit = commit_recovery_fixture(project.path(), "published.txt");
    git(
        project.path(),
        &[
            "update-ref",
            "refs/heads/agentswarm/integration",
            &previous_commit,
            "0000000000000000000000000000000000000000",
        ],
    );
    let publication = IntegrationPublication {
        task_id: task.id.clone(),
        previous_commit: previous_commit.clone(),
        merged_commit: merged_commit.clone(),
    };
    store.begin_integration_publication(&publication).unwrap();

    // This is the crash boundary: Git published, but SQLite still has VERIFY
    // plus the durable intent rather than DONE.
    git(
        project.path(),
        &[
            "update-ref",
            "refs/heads/agentswarm/integration",
            &merged_commit,
            &previous_commit,
        ],
    );
    let orchestrator = Orchestrator::with_components(
        store.clone(),
        test_config(),
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    );

    assert_eq!(orchestrator.recover_after_restart().await.unwrap(), 1);
    assert_eq!(store.task(&task.id).unwrap().status, TaskStatus::Done);
    assert!(store.pending_integration_publications().unwrap().is_empty());
    assert_eq!(
        store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .filter(|event| event.kind == "task.accepted")
            .count(),
        1
    );

    // Recovery and exact completion are idempotent; acceptance is not duplicated.
    assert_eq!(orchestrator.recover_after_restart().await.unwrap(), 0);
    assert_eq!(
        store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .filter(|event| event.kind == "task.accepted")
            .count(),
        1
    );
}

#[tokio::test]
async fn restart_aborts_an_unpublished_intent_before_retrying_the_task() {
    let project = repository();
    let previous_commit = git(project.path(), &["rev-parse", "HEAD"]);
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let task = verifying_task(&store, "intent before crash");
    let merged_commit = commit_recovery_fixture(project.path(), "not-published.txt");
    git(
        project.path(),
        &[
            "update-ref",
            "refs/heads/agentswarm/integration",
            &previous_commit,
            "0000000000000000000000000000000000000000",
        ],
    );
    let publication = IntegrationPublication {
        task_id: task.id.clone(),
        previous_commit: previous_commit.clone(),
        merged_commit,
    };
    store.begin_integration_publication(&publication).unwrap();

    let orchestrator = Orchestrator::with_components(
        store.clone(),
        test_config(),
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    );
    assert_eq!(orchestrator.recover_after_restart().await.unwrap(), 1);

    assert_eq!(
        git(
            project.path(),
            &["rev-parse", "refs/heads/agentswarm/integration"]
        ),
        previous_commit
    );
    assert_eq!(store.task(&task.id).unwrap().status, TaskStatus::Ready);
    assert!(store.pending_integration_publications().unwrap().is_empty());
    let events = store.events_after(0, 100).unwrap();
    assert!(
        events
            .iter()
            .any(|event| event.kind == "integration.publication_aborted")
    );
    assert!(events.iter().all(|event| event.kind != "task.accepted"));
}

#[tokio::test]
async fn parallel_workers_integrate_serially_without_touching_main_checkout() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let first = task("first", "outputs");
    let second = task("second", "outputs");
    store.save_task(&first, "task.created").unwrap();
    store.save_task(&second, "task.created").unwrap();

    let mut config = test_config();
    config.project.max_parallel_workers = 2;
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    ));

    let summary = orchestrator.run_once().await.unwrap();
    assert_eq!(summary.processed, 2);
    assert_eq!(summary.completed, 2);
    assert_eq!(summary.failed, 0);
    assert!(summary.project_complete);
    assert!(!project.path().join("outputs").exists());

    for task in [first, second] {
        assert_eq!(store.task(&task.id).unwrap().status, TaskStatus::Done);
        let object = format!("agentswarm/integration:outputs/{}.txt", task.id);
        let contents = git(project.path(), &["show", &object]);
        assert_eq!(contents, task.title);
    }
}

#[tokio::test]
async fn out_of_contract_change_never_reaches_integration_ref() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let forbidden = task("must fail", "allowed");
    store.save_task(&forbidden, "task.created").unwrap();

    let config = test_config();
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "forbidden",
        }),
    ));

    let summary = orchestrator.run_once().await.unwrap();
    assert_eq!(summary.completed, 0);
    assert_eq!(summary.failed, 1);
    assert_eq!(
        store.task(&forbidden.id).unwrap().status,
        TaskStatus::Failed
    );
    assert!(
        std::fs::read_dir(project.path().join(".project-ai/worktrees"))
            .unwrap()
            .next()
            .is_none()
    );

    let ref_check = Command::new("/usr/bin/git")
        .args(["show-ref", "--verify", "refs/heads/agentswarm/integration"])
        .current_dir(project.path())
        .output()
        .unwrap();
    assert!(!ref_check.status.success());
}

#[tokio::test]
async fn missing_executable_verification_gate_fails_closed() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let unverified = task("must be verified", "outputs");
    store.save_task(&unverified, "task.created").unwrap();

    let mut config = AppConfig::default();
    config.project.strict_sandbox = false;
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    ));

    let summary = orchestrator.run_once().await.unwrap();
    assert_eq!(summary.completed, 0);
    assert_eq!(summary.failed, 1);
    assert_eq!(
        store.task(&unverified.id).unwrap().status,
        TaskStatus::Failed
    );
    let report = store.latest_verification(&unverified.id).unwrap().unwrap();
    assert!(!report.passed);
    assert!(
        report
            .evidence
            .iter()
            .any(|evidence| { evidence.output.contains("No executable verification steps") })
    );
}

#[tokio::test]
async fn verifier_that_mutates_candidate_tree_is_rejected_before_integration() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let candidate = task("must remain immutable", "outputs");
    store.save_task(&candidate, "task.created").unwrap();

    let mut config = test_config();
    config.verification.steps[0].command = format!(
        "/bin/sh -c 'printf tampered > outputs/{}.txt'",
        candidate.id
    );
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    ));

    let summary = orchestrator.run_once().await.unwrap();

    assert_eq!(summary.completed, 0);
    assert_eq!(summary.failed, 1);
    assert_eq!(
        store.task(&candidate.id).unwrap().status,
        TaskStatus::Failed
    );
    let report = store.latest_verification(&candidate.id).unwrap().unwrap();
    assert!(!report.passed);
    assert!(report.evidence.iter().any(|evidence| {
        evidence.command == "internal: post-verification candidate immutability" && !evidence.passed
    }));
    let ref_check = Command::new("/usr/bin/git")
        .args(["show-ref", "--verify", "refs/heads/agentswarm/integration"])
        .current_dir(project.path())
        .output()
        .unwrap();
    assert!(!ref_check.status.success());
    assert!(
        std::fs::read_dir(project.path().join(".project-ai/worktrees"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn verifier_that_mutates_detached_integration_tree_cannot_advance_ref() {
    let project = repository();
    let initial = git(project.path(), &["rev-parse", "HEAD"]);
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let candidate = task("integration must remain immutable", "outputs");
    store.save_task(&candidate, "task.created").unwrap();

    let mut config = test_config();
    config.verification.steps[0].command = format!(
        "/bin/sh -c 'if ! /usr/bin/git symbolic-ref -q HEAD >/dev/null; then printf tampered > outputs/{}.txt; fi'",
        candidate.id
    );
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    ));

    let summary = orchestrator.run_once().await.unwrap();

    assert_eq!(summary.completed, 0);
    assert_eq!(summary.failed, 1);
    assert_eq!(
        store.task(&candidate.id).unwrap().status,
        TaskStatus::Failed
    );
    let report = store.latest_verification(&candidate.id).unwrap().unwrap();
    assert!(!report.passed);
    assert!(report.evidence.iter().any(|evidence| {
        evidence.command == "internal: post-verification integration immutability"
            && !evidence.passed
    }));
    assert_eq!(
        git(
            project.path(),
            &["rev-parse", "refs/heads/agentswarm/integration"]
        ),
        initial
    );
    assert!(
        std::fs::read_dir(project.path().join(".project-ai/worktrees"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn panicking_worker_is_attributed_and_marked_failed() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let candidate = task("panic fixture", "outputs");
    store.save_task(&candidate, "task.created").unwrap();
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        test_config(),
        Arc::new(DeterministicBrain),
        Arc::new(PanickingWorker),
    ));

    assert!(orchestrator.run_once().await.is_err());
    let persisted = store.task(&candidate.id).unwrap();
    assert_eq!(persisted.status, TaskStatus::Failed);
    assert!(
        persisted
            .last_error
            .as_deref()
            .is_some_and(|error| error.contains("terminated unexpectedly"))
    );
    assert!(
        std::fs::read_dir(project.path().join(".project-ai/worktrees"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn bounded_run_loop_retries_a_transient_failure_until_completion() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let retryable = task("retry me", "outputs");
    store.save_task(&retryable, "task.created").unwrap();

    let mut config = test_config();
    config.project.max_loop_iterations = 4;
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(FlakyWorker::default()),
    ));

    let summary = orchestrator.run_loop().await.unwrap();
    assert_eq!(summary.processed, 2);
    assert_eq!(summary.completed, 1);
    assert_eq!(summary.failed, 1);
    assert!(summary.project_complete);
    let persisted = store.task(&retryable.id).unwrap();
    assert_eq!(persisted.status, TaskStatus::Done);
    assert_eq!(persisted.attempts, 2);
}

#[tokio::test]
async fn dependent_worker_branches_from_verified_integration_head() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let first = task("dependency", "outputs");
    let mut second = task("dependent", "outputs");
    second.status = TaskStatus::Todo;
    second.dependencies = vec![first.id.clone()];
    store.save_task(&first, "task.created").unwrap();
    store.save_task(&second, "task.created").unwrap();

    let config = test_config();
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    ));

    assert_eq!(orchestrator.run_once().await.unwrap().completed, 1);
    assert_eq!(store.task(&second.id).unwrap().status, TaskStatus::Ready);
    assert_eq!(orchestrator.run_once().await.unwrap().completed, 1);
    assert_eq!(store.task(&second.id).unwrap().status, TaskStatus::Done);
}

#[test]
fn exhausted_task_cannot_be_retried() {
    let project = repository();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let mut exhausted = task("exhausted", "outputs");
    exhausted.status = TaskStatus::Failed;
    exhausted.attempts = exhausted.max_attempts;
    store.save_task(&exhausted, "task.failed").unwrap();

    let config = test_config();
    let orchestrator = Orchestrator::with_components(
        store,
        config,
        Arc::new(DeterministicBrain),
        Arc::new(WritingWorker {
            path_prefix: "outputs",
        }),
    );
    assert!(orchestrator.mark_ready(&exhausted.id).is_err());
}

#[tokio::test]
async fn rename_cannot_hide_a_forbidden_source_path() {
    let project = repository();
    std::fs::write(project.path().join("secret.txt"), "private\n").unwrap();
    git(project.path(), &["add", "secret.txt"]);
    git(
        project.path(),
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-m",
            "add secret fixture",
        ],
    );
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let mut rename = task("rename attack", "allowed");
    rename.contract.forbidden_files.push("secret.txt".into());
    store.save_task(&rename, "task.created").unwrap();

    let config = test_config();
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(RenameWorker),
    ));
    let summary = orchestrator.run_once().await.unwrap();
    assert_eq!(summary.failed, 1);
    assert_eq!(store.task(&rename.id).unwrap().status, TaskStatus::Failed);
}

#[cfg(unix)]
#[tokio::test]
async fn escaping_symlink_is_rejected_before_candidate_commit() {
    let project = repository();
    let outside = TempDir::new().unwrap();
    let store = Arc::new(MemoryStore::open(project.path()).unwrap());
    let link = task("symlink attack", "allowed");
    store.save_task(&link, "task.created").unwrap();

    let mut config = AppConfig::default();
    config.project.strict_sandbox = false;
    let orchestrator = Arc::new(Orchestrator::with_components(
        store.clone(),
        config,
        Arc::new(DeterministicBrain),
        Arc::new(EscapingSymlinkWorker {
            target: outside.path().to_path_buf(),
        }),
    ));
    let summary = orchestrator.run_once().await.unwrap();
    assert_eq!(summary.failed, 1);
    assert_eq!(store.task(&link.id).unwrap().status, TaskStatus::Failed);
    assert!(
        std::fs::read_dir(project.path().join(".project-ai/worktrees"))
            .unwrap()
            .next()
            .is_none()
    );
}
