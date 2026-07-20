use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use tokio::{sync::Mutex, task::JoinSet};

use crate::{
    brain::{AcceptanceDecision, Brain, DeterministicBrain},
    config::AppConfig,
    domain::{
        Roadmap, Task, TaskStatus, VerificationEvidence, VerificationKind, VerificationReport,
    },
    error::{AgentSwarmError, Result},
    memory::{IntegrationPublication, MemoryStore},
    provider::{McoWorkerAdapter, WorkerAdapter},
    runtime::{GitWorktreeRuntime, WorktreeSession},
    verification::VerificationPipeline,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RunSummary {
    pub processed: usize,
    pub completed: usize,
    pub failed: usize,
    pub project_complete: bool,
}

pub struct Orchestrator {
    store: Arc<MemoryStore>,
    config: AppConfig,
    brain: Arc<dyn Brain>,
    worker: Arc<dyn WorkerAdapter>,
    runtime: Arc<GitWorktreeRuntime>,
    run_lock: Arc<Mutex<()>>,
}

impl Orchestrator {
    pub fn production(project_root: impl AsRef<Path>) -> Result<Self> {
        let store = Arc::new(MemoryStore::open(project_root.as_ref())?);
        let config = AppConfig::load(project_root.as_ref())?;
        let sandbox = store.sandbox().clone();
        let providers = config
            .integrations
            .worker_provider
            .split(',')
            .map(str::trim)
            .filter(|provider| !provider.is_empty())
            .map(str::to_string)
            .collect::<Vec<_>>();
        if providers.is_empty() {
            return Err(AgentSwarmError::Configuration(
                "at least one worker provider must be configured".into(),
            ));
        }
        let worker = Arc::new(McoWorkerAdapter::new(
            sandbox.clone(),
            config.integrations.mco_command.clone(),
            providers,
            config.project.strict_sandbox,
        ));
        Ok(Self::with_components(
            store,
            config,
            Arc::new(DeterministicBrain),
            worker,
        ))
    }

    pub fn with_components(
        store: Arc<MemoryStore>,
        config: AppConfig,
        brain: Arc<dyn Brain>,
        worker: Arc<dyn WorkerAdapter>,
    ) -> Self {
        let runtime = Arc::new(GitWorktreeRuntime::new(
            store.sandbox().clone(),
            config.project.strict_sandbox,
        ));
        Self {
            store,
            config,
            brain,
            worker,
            runtime,
            run_lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn store(&self) -> &MemoryStore {
        &self.store
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn worker_name(&self) -> &str {
        self.worker.name()
    }

    pub async fn preflight(&self) -> Result<String> {
        self.runtime.preflight().await
    }

    pub async fn recover_after_restart(&self) -> Result<usize> {
        let _lease = self.store.acquire_controller_lease()?;
        self.recover_under_controller_lease().await
    }

    async fn recover_under_controller_lease(&self) -> Result<usize> {
        let completed_publications = self.reconcile_integration_publications().await?;
        Ok(completed_publications + self.store.recover_interrupted_tasks()?)
    }

    async fn reconcile_integration_publications(&self) -> Result<usize> {
        let publications = self.store.pending_integration_publications()?;
        if publications.len() > 1 {
            return Err(AgentSwarmError::Configuration(
                "multiple pending integration publications require manual recovery".into(),
            ));
        }

        let mut completed = 0;
        for publication in publications {
            let integration_head = self.runtime.integration_head().await?;
            if integration_head == publication.merged_commit {
                self.store.complete_integration_publication(&publication)?;
                completed += 1;
            } else if integration_head == publication.previous_commit {
                self.store.abort_integration_publication(&publication)?;
            } else {
                return Err(AgentSwarmError::Configuration(format!(
                    "integration ref {} disagrees with pending publication for task {} (expected {} or {})",
                    integration_head,
                    publication.task_id,
                    publication.previous_commit,
                    publication.merged_commit
                )));
            }
        }
        Ok(completed)
    }

    pub fn create_roadmap(&self, goal: &str) -> Result<Roadmap> {
        if goal.trim().is_empty() {
            return Err(AgentSwarmError::Configuration(
                "roadmap goal must not be empty".into(),
            ));
        }
        let snapshot = self.store.snapshot()?;
        let roadmap = self.brain.create_roadmap(goal, &snapshot)?;
        if roadmap.tasks.is_empty() {
            return Err(AgentSwarmError::Configuration(
                "Brain returned an empty roadmap".into(),
            ));
        }
        if roadmap.goal.trim().is_empty() {
            return Err(AgentSwarmError::Configuration(
                "Brain returned a roadmap with an empty goal".into(),
            ));
        }
        let mut tasks = roadmap
            .tasks
            .iter()
            .map(|planned| {
                Task::new(
                    planned.title.clone(),
                    planned.worker,
                    planned.priority,
                    planned.contract.clone(),
                )
            })
            .collect::<Result<Vec<_>>>()?;

        let ids = tasks.iter().map(|task| task.id.clone()).collect::<Vec<_>>();
        for (index, task) in tasks.iter_mut().enumerate() {
            task.dependencies = roadmap.tasks[index]
                .dependencies
                .iter()
                .map(|dependency| {
                    ids.get(*dependency).cloned().ok_or_else(|| {
                        AgentSwarmError::Configuration(format!(
                            "roadmap dependency index {dependency} is invalid"
                        ))
                    })
                })
                .collect::<Result<Vec<_>>>()?;
        }
        validate_dependency_dag(&tasks)?;
        self.store.save_roadmap(&roadmap.goal, &tasks)?;

        let mut markdown = format!(
            "---\nmanaged: true\n---\n\n# Roadmap\n\n## Goal\n\n{}\n\n## Rationale\n\n{}\n\n## Tasks\n\n",
            roadmap.goal, roadmap.rationale
        );
        for (index, task) in tasks.iter().enumerate() {
            let dependencies = if task.dependencies.is_empty() {
                "none".into()
            } else {
                task.dependencies.join(", ")
            };
            markdown.push_str(&format!(
                "{}. **{}** (`{}`) — {} — depends on: {}\n",
                index + 1,
                task.title,
                task.id,
                task.worker,
                dependencies
            ));
        }
        if let Err(error) = self
            .store
            .write_document("brain/roadmap.md", &markdown)
            .and_then(|()| self.store.reindex_markdown())
        {
            tracing::warn!(
                error = %error,
                "roadmap was saved but its rich Markdown projection could not be refreshed"
            );
        }
        Ok(roadmap)
    }

    pub fn add_task(&self, task: &Task) -> Result<()> {
        self.store.save_task(task, "task.created")
    }

    pub fn mark_ready(&self, id: &str) -> Result<Task> {
        let task = self.store.task(id)?;
        if task.status == TaskStatus::Failed && task.attempts >= task.max_attempts {
            return Err(AgentSwarmError::InvalidContract(format!(
                "task exhausted its {} allowed attempts",
                task.max_attempts
            )));
        }
        if !task.dependencies.iter().all(|dependency| {
            self.store
                .task(dependency)
                .map(|dependency| dependency.status == TaskStatus::Done)
                .unwrap_or(false)
        }) {
            return Err(AgentSwarmError::InvalidContract(
                "task dependencies are not complete".into(),
            ));
        }
        self.store.transition_task(id, TaskStatus::Ready)
    }

    pub async fn run_once(self: &Arc<Self>) -> Result<RunSummary> {
        let _guard = self.run_lock.lock().await;
        let _lease = self.store.acquire_controller_lease()?;
        self.recover_under_controller_lease().await?;
        self.run_cycle().await
    }

    async fn run_cycle(self: &Arc<Self>) -> Result<RunSummary> {
        self.release_ready_tasks()?;
        let ready = self
            .store
            .ready_tasks(self.config.project.max_parallel_workers)?;
        if ready.is_empty() {
            let snapshot = self.store.snapshot()?;
            return Ok(RunSummary {
                project_complete: self.brain.project_complete(&snapshot),
                ..RunSummary::default()
            });
        }

        let mut claimed = Vec::with_capacity(ready.len());
        for ready_task in ready {
            match self.store.claim_task(&ready_task.id) {
                Ok(task) => claimed.push(task),
                Err(error) => {
                    for task in claimed {
                        let _ = self.fail_active_task(
                            &task.id,
                            "scheduler batch aborted while claiming ready tasks",
                        );
                    }
                    return Err(error);
                }
            }
        }

        let mut join_set = JoinSet::new();
        let mut task_ids = HashMap::new();
        for task in claimed {
            let orchestrator = Arc::clone(self);
            let task_id = task.id.clone();
            let attempt = task.attempts;
            let handle = join_set.spawn(async move { orchestrator.execute_candidate(task).await });
            task_ids.insert(handle.id(), (task_id, attempt));
        }

        let mut summary = RunSummary::default();
        let mut candidates = Vec::new();
        let mut background_error = None;
        while let Some(result) = join_set.join_next_with_id().await {
            summary.processed += 1;
            match result {
                Ok((join_id, candidate_result)) => {
                    task_ids.remove(&join_id);
                    match candidate_result {
                        Ok(Some(candidate)) => candidates.push(candidate),
                        Ok(None) => summary.failed += 1,
                        Err(error) => {
                            summary.failed += 1;
                            if background_error.is_none() {
                                background_error = Some(error);
                            }
                        }
                    }
                }
                Err(error) => {
                    summary.failed += 1;
                    let task = task_ids.remove(&error.id());
                    if let Some((task_id, attempt)) = task {
                        let reason =
                            format!("worker execution task terminated unexpectedly: {error}");
                        if let Err(cleanup_error) =
                            self.runtime.remove_attempt(&task_id, attempt).await
                        {
                            tracing::warn!(
                                task_id,
                                attempt,
                                error = %cleanup_error,
                                "failed to clean up worktree after worker task panic"
                            );
                            let _ = self.store.append_event(
                                "runtime.cleanup_failed",
                                Some(&task_id),
                                serde_json::json!({
                                    "kind": "candidate",
                                    "attempt": attempt,
                                    "reason": reason,
                                    "error": cleanup_error.to_string()
                                }),
                            );
                        }
                        if let Err(mark_error) = self.fail_active_task(&task_id, &reason)
                            && background_error.is_none()
                        {
                            background_error = Some(mark_error);
                        }
                    }
                    if background_error.is_none() {
                        background_error = Some(AgentSwarmError::Other(anyhow::anyhow!(error)));
                    }
                }
            }
        }

        candidates.sort_by(|left, right| {
            right
                .task
                .priority
                .cmp(&left.task.priority)
                .then_with(|| left.task.id.cmp(&right.task.id))
        });
        for candidate in candidates {
            let task_id = candidate.task.id.clone();
            match self.integrate_candidate(candidate).await {
                Ok(true) => summary.completed += 1,
                Ok(false) => summary.failed += 1,
                Err(error) => {
                    self.fail_active_task(&task_id, &error.to_string())?;
                    summary.failed += 1;
                }
            }
        }
        self.release_ready_tasks()?;
        let snapshot = self.store.snapshot()?;
        summary.project_complete = self.brain.project_complete(&snapshot);
        if let Some(error) = background_error {
            return Err(error);
        }
        Ok(summary)
    }

    pub async fn run_loop(self: &Arc<Self>) -> Result<RunSummary> {
        let _guard = self.run_lock.lock().await;
        let _lease = self.store.acquire_controller_lease()?;
        self.recover_under_controller_lease().await?;
        let mut aggregate = RunSummary::default();
        for _ in 0..self.config.project.max_loop_iterations {
            let cycle = self.run_cycle().await?;
            aggregate.processed += cycle.processed;
            aggregate.completed += cycle.completed;
            aggregate.failed += cycle.failed;
            aggregate.project_complete = cycle.project_complete;
            if cycle.project_complete {
                break;
            }
            let retried = if cycle.failed > 0 || cycle.processed == 0 {
                self.release_retryable_failed_tasks()?
            } else {
                0
            };
            if (cycle.processed == 0 || cycle.failed > 0) && retried == 0 {
                break;
            }
        }
        Ok(aggregate)
    }

    async fn execute_candidate(&self, task: Task) -> Result<Option<Candidate>> {
        let task_id = task.id.clone();
        match self.execute_candidate_inner(task).await {
            Ok(candidate) => Ok(candidate),
            Err(error) => {
                self.fail_active_task(&task_id, &error.to_string())?;
                Ok(None)
            }
        }
    }

    async fn execute_candidate_inner(&self, task: Task) -> Result<Option<Candidate>> {
        if task.status != TaskStatus::Running || task.attempts == 0 {
            return Err(AgentSwarmError::InvalidContract(format!(
                "task {} was not atomically claimed before execution",
                task.id
            )));
        }
        let session = self.runtime.create(&task.id, task.attempts).await?;
        let result = self.execute_in_session(task, session.clone()).await;
        match result {
            Ok(candidate) => Ok(Some(candidate)),
            Err(error) => {
                self.cleanup_candidate(&session, &error.to_string()).await;
                Err(error)
            }
        }
    }

    async fn execute_in_session(&self, task: Task, session: WorktreeSession) -> Result<Candidate> {
        self.store.append_event(
            "worker.started",
            Some(&task.id),
            serde_json::to_value(&session)?,
        )?;

        let worker_result = self.worker.execute(&task, &session.path).await?;
        self.store.append_event(
            "worker.completed",
            Some(&task.id),
            serde_json::to_value(&worker_result)?,
        )?;
        if !worker_result.succeeded {
            return Err(AgentSwarmError::CommandFailed {
                code: worker_result.exit_code.unwrap_or(1),
                message: worker_result.summary,
            });
        }

        let candidate_commit = self
            .runtime
            .commit_candidate(&session, &task.contract)
            .await?;
        let changed_paths = self.runtime.changed_paths(&session).await?;
        let task = self.store.transition_task(&task.id, TaskStatus::Verify)?;
        let pipeline = self.pipeline(&session.path);
        let mut branch_report = pipeline.run(&task, &session.path, &changed_paths).await;
        if let Err(error) = self
            .runtime
            .assert_candidate_unchanged(&session, &candidate_commit)
            .await
        {
            append_security_failure(
                &mut branch_report,
                "internal: post-verification candidate immutability",
                &error,
            );
        }
        self.store.record_verification(&branch_report)?;
        if !branch_report.passed {
            return Err(AgentSwarmError::CommandFailed {
                code: 1,
                message: "branch verification failed".into(),
            });
        }

        Ok(Candidate {
            task,
            session,
            candidate_commit,
            changed_paths,
            branch_report,
        })
    }

    async fn integrate_candidate(&self, candidate: Candidate) -> Result<bool> {
        let integration = match self
            .runtime
            .prepare_integration(&candidate.candidate_commit)
            .await
        {
            Ok(integration) => integration,
            Err(error) => {
                self.cleanup_candidate(&candidate.session, &error.to_string())
                    .await;
                self.store
                    .mark_task_failed(&candidate.task.id, error.to_string())?;
                return Ok(false);
            }
        };
        let integration_changed_paths = match self
            .runtime
            .integration_changed_paths(&integration)
            .await
            .and_then(|paths| {
                self.store.sandbox().validate_changed_paths(
                    &candidate.task.contract,
                    paths.iter().map(|p| p.as_path()),
                )?;
                Ok(paths)
            }) {
            Ok(paths) => paths,
            Err(error) => {
                self.cleanup_integration(&integration, &error.to_string())
                    .await;
                self.cleanup_candidate(&candidate.session, &error.to_string())
                    .await;
                return Err(error);
            }
        };
        if let Err(error) = self
            .runtime
            .validate_integrated_tree(&integration, &integration_changed_paths)
            .await
        {
            self.cleanup_integration(&integration, &error.to_string())
                .await;
            self.cleanup_candidate(&candidate.session, &error.to_string())
                .await;
            return Err(error);
        }
        let pipeline = self.pipeline(&integration.path);
        let mut integrated_report = pipeline
            .run(
                &candidate.task,
                &integration.path,
                &integration_changed_paths,
            )
            .await;
        if let Err(error) = self
            .runtime
            .assert_integration_unchanged(&integration, &integration_changed_paths)
            .await
        {
            append_security_failure(
                &mut integrated_report,
                "internal: post-verification integration immutability",
                &error,
            );
        }
        let mut combined = candidate.branch_report;
        combined.passed = combined.passed && integrated_report.passed;
        combined.evidence.extend(integrated_report.evidence);
        let candidate_paths = candidate.changed_paths.iter().collect::<BTreeSet<_>>();
        let integration_paths = integration_changed_paths.iter().collect::<BTreeSet<_>>();
        if candidate_paths != integration_paths {
            combined.passed = false;
            combined.evidence.push(VerificationEvidence {
                kind: VerificationKind::Security,
                passed: false,
                command: "internal: candidate/integration path equivalence".into(),
                exit_code: Some(1),
                duration_ms: 0,
                output: format!(
                    "Integration changed paths differ from the verified candidate: candidate={:?}, integration={:?}",
                    candidate_paths, integration_paths
                ),
            });
        }
        if let Err(error) = self.store.record_verification(&combined) {
            self.cleanup_integration(&integration, &error.to_string())
                .await;
            self.cleanup_candidate(&candidate.session, &error.to_string())
                .await;
            return Err(error);
        }

        let decision = match self.brain.decide(&candidate.task, &combined) {
            Ok(decision) => decision,
            Err(error) => {
                self.cleanup_integration(&integration, &error.to_string())
                    .await;
                self.cleanup_candidate(&candidate.session, &error.to_string())
                    .await;
                return Err(error);
            }
        };
        if decision != AcceptanceDecision::Accept {
            self.cleanup_integration(&integration, "Brain rejected verification evidence")
                .await;
            self.store
                .mark_task_failed(&candidate.task.id, "Brain rejected verification evidence")?;
            self.cleanup_candidate(&candidate.session, "Brain rejected verification evidence")
                .await;
            return Ok(false);
        }

        let publication = IntegrationPublication {
            task_id: candidate.task.id.clone(),
            previous_commit: integration.previous_commit.clone(),
            merged_commit: integration.merged_commit.clone(),
        };
        if let Err(error) = self.store.begin_integration_publication(&publication) {
            self.cleanup_integration(&integration, &error.to_string())
                .await;
            self.cleanup_candidate(&candidate.session, &error.to_string())
                .await;
            return Err(error);
        }

        if let Err(error) = self.runtime.accept_integration(&integration).await {
            self.cleanup_integration(&integration, &error.to_string())
                .await;
            self.cleanup_candidate(&candidate.session, &error.to_string())
                .await;
            // A Git subprocess can report a post-execution pipe/cleanup error even
            // after update-ref took effect. Reconcile the durable intent against
            // the ref instead of assuming that every reported error means the CAS
            // did not publish.
            return match self.reconcile_integration_publications().await {
                Ok(1) => Ok(true),
                Ok(0) => Err(error),
                Ok(count) => Err(AgentSwarmError::Other(anyhow::anyhow!(
                    "unexpectedly reconciled {count} integration publications after Git reported: {error}"
                ))),
                Err(reconciliation_error) => Err(AgentSwarmError::Other(anyhow::anyhow!(
                    "integration publication reported an ambiguous error ({error}); durable recovery remains pending because ref reconciliation failed ({reconciliation_error})"
                ))),
            };
        }
        if let Err(error) = self.store.complete_integration_publication(&publication) {
            self.cleanup_candidate(&candidate.session, &error.to_string())
                .await;
            return Err(error);
        }
        self.cleanup_candidate(&candidate.session, "accepted").await;
        Ok(true)
    }

    fn fail_active_task(&self, task_id: &str, reason: &str) -> Result<()> {
        if self
            .store
            .pending_integration_publications()?
            .iter()
            .any(|publication| publication.task_id == task_id)
        {
            tracing::warn!(
                task_id,
                reason,
                "leaving task active because integration publication recovery is pending"
            );
            return Ok(());
        }
        let task = self.store.task(task_id)?;
        match task.status {
            TaskStatus::Ready => {
                self.store.transition_task(task_id, TaskStatus::Running)?;
                self.store.mark_task_failed(task_id, reason)?;
            }
            TaskStatus::Running | TaskStatus::Verify | TaskStatus::Failed => {
                self.store.mark_task_failed(task_id, reason)?;
            }
            TaskStatus::Todo | TaskStatus::Done => {
                self.store.append_event(
                    "orchestration.error",
                    Some(task_id),
                    serde_json::json!({ "reason": reason, "status": task.status }),
                )?;
            }
        }
        Ok(())
    }

    async fn cleanup_candidate(&self, session: &WorktreeSession, reason: &str) {
        if let Err(error) = self.runtime.remove(session).await {
            tracing::warn!(
                task_id = %session.task_id,
                path = %session.path.display(),
                error = %error,
                "failed to clean up candidate worktree"
            );
            let _ = self.store.append_event(
                "runtime.cleanup_failed",
                Some(&session.task_id),
                serde_json::json!({
                    "kind": "candidate",
                    "path": &session.path,
                    "reason": reason,
                    "error": error.to_string()
                }),
            );
        }
    }

    async fn cleanup_integration(
        &self,
        integration: &crate::runtime::IntegrationSession,
        reason: &str,
    ) {
        if let Err(error) = self.runtime.discard_integration(integration).await {
            tracing::warn!(
                path = %integration.path.display(),
                error = %error,
                "failed to clean up integration worktree"
            );
            let _ = self.store.append_event(
                "runtime.cleanup_failed",
                None,
                serde_json::json!({
                    "kind": "integration",
                    "path": &integration.path,
                    "reason": reason,
                    "error": error.to_string()
                }),
            );
        }
    }

    fn release_ready_tasks(&self) -> Result<()> {
        let tasks = self.store.list_tasks()?;
        let done = tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Done)
            .map(|task| task.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        for task in tasks.iter().filter(|task| {
            task.status == TaskStatus::Todo
                && task
                    .dependencies
                    .iter()
                    .all(|dependency| done.contains(dependency.as_str()))
        }) {
            self.store.transition_task(&task.id, TaskStatus::Ready)?;
        }
        Ok(())
    }

    fn release_retryable_failed_tasks(&self) -> Result<usize> {
        let tasks = self.store.list_tasks()?;
        let done = tasks
            .iter()
            .filter(|task| task.status == TaskStatus::Done)
            .map(|task| task.id.as_str())
            .collect::<std::collections::HashSet<_>>();
        let mut released = 0;
        for task in tasks.iter().filter(|task| {
            task.status == TaskStatus::Failed
                && task.attempts < task.max_attempts
                && task
                    .dependencies
                    .iter()
                    .all(|dependency| done.contains(dependency.as_str()))
        }) {
            self.store.transition_task(&task.id, TaskStatus::Ready)?;
            self.store.append_event(
                "task.auto_retry_scheduled",
                Some(&task.id),
                serde_json::json!({
                    "attempts": task.attempts,
                    "max_attempts": task.max_attempts
                }),
            )?;
            released += 1;
        }
        Ok(released)
    }

    fn pipeline(&self, workspace: &Path) -> VerificationPipeline {
        if self.config.verification.steps.is_empty() {
            VerificationPipeline::with_detected_steps(
                self.store.sandbox().clone(),
                self.config.project.strict_sandbox,
                workspace,
            )
        } else {
            VerificationPipeline::new(
                self.store.sandbox().clone(),
                self.config.project.strict_sandbox,
                self.config.verification.steps.clone(),
            )
        }
    }
}

fn append_security_failure(
    report: &mut VerificationReport,
    command: &str,
    error: &AgentSwarmError,
) {
    report.passed = false;
    report.evidence.push(VerificationEvidence {
        kind: VerificationKind::Security,
        passed: false,
        command: command.into(),
        exit_code: Some(1),
        duration_ms: 0,
        output: error.to_string(),
    });
}

fn validate_dependency_dag(tasks: &[Task]) -> Result<()> {
    let ids = tasks
        .iter()
        .map(|task| task.id.as_str())
        .collect::<HashSet<_>>();
    if ids.len() != tasks.len() {
        return Err(AgentSwarmError::Configuration(
            "Brain returned duplicate task identifiers".into(),
        ));
    }

    let mut indegree = HashMap::new();
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for task in tasks {
        let mut unique = HashSet::new();
        for dependency in &task.dependencies {
            if dependency == &task.id {
                return Err(AgentSwarmError::Configuration(format!(
                    "roadmap task {} depends on itself",
                    task.id
                )));
            }
            if !ids.contains(dependency.as_str()) {
                return Err(AgentSwarmError::Configuration(format!(
                    "roadmap task {} references unknown dependency {dependency}",
                    task.id
                )));
            }
            if !unique.insert(dependency.as_str()) {
                return Err(AgentSwarmError::Configuration(format!(
                    "roadmap task {} repeats dependency {dependency}",
                    task.id
                )));
            }
            dependents.entry(dependency).or_default().push(&task.id);
        }
        indegree.insert(task.id.as_str(), task.dependencies.len());
    }

    let mut ready = indegree
        .iter()
        .filter_map(|(id, degree)| (*degree == 0).then_some(*id))
        .collect::<Vec<_>>();
    let mut visited = 0;
    while let Some(id) = ready.pop() {
        visited += 1;
        for dependent in dependents.get(id).into_iter().flatten() {
            let degree = indegree
                .get_mut(dependent)
                .expect("validated dependent must have an indegree");
            *degree -= 1;
            if *degree == 0 {
                ready.push(dependent);
            }
        }
    }
    if visited != tasks.len() {
        return Err(AgentSwarmError::Configuration(
            "Brain returned a roadmap with a dependency cycle".into(),
        ));
    }
    Ok(())
}

struct Candidate {
    task: Task,
    session: WorktreeSession,
    candidate_commit: String,
    changed_paths: Vec<PathBuf>,
    branch_report: VerificationReport,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{WorkerContract, WorkerKind};

    fn task(title: &str) -> Task {
        Task::new(
            title,
            WorkerKind::Backend,
            1,
            WorkerContract {
                goal: title.into(),
                allowed_files: vec!["src".into()],
                forbidden_files: vec![".project-ai".into()],
                time_budget_seconds: 60,
                token_budget: 100,
                expected_output: "fixture".into(),
                validation_rules: vec![],
            },
        )
        .unwrap()
    }

    #[test]
    fn dependency_validation_rejects_cycles_before_persistence() {
        let mut first = task("first");
        let mut second = task("second");
        first.dependencies = vec![second.id.clone()];
        second.dependencies = vec![first.id.clone()];

        assert!(validate_dependency_dag(&[first, second]).is_err());
    }
}
