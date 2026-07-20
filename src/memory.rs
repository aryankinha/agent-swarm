use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::Utc;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::{
    domain::{Event, ProjectSnapshot, Task, TaskStatus, VerificationReport},
    error::{AgentSwarmError, Result},
    security::ProjectSandbox,
    state_machine,
};

const MEMORY_DIRS: &[&str] = &[
    "brain",
    "memory",
    "architecture",
    "tasks",
    "decisions",
    "logs",
    "index",
    "agents",
    "runtime",
    "worktrees",
    ".obsidian",
];

/// Durable intent to move the managed integration ref from one exact commit to
/// another. SQLite stores at most one publication because integration itself is
/// serialized by the execution controller.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationPublication {
    pub task_id: String,
    pub previous_commit: String,
    pub merged_commit: String,
}

#[derive(Debug, Clone)]
pub struct MemoryStore {
    sandbox: ProjectSandbox,
    ai_root: PathBuf,
    database_path: PathBuf,
}

#[derive(Debug)]
pub(crate) struct ControllerLease {
    _file: File,
}

impl MemoryStore {
    pub fn open(project_root: impl AsRef<Path>) -> Result<Self> {
        let sandbox = ProjectSandbox::new(project_root)?;
        let ai_root = resolve_owned_path(&sandbox, "")?;
        fs::create_dir_all(&ai_root)?;
        ensure_directory(&ai_root)?;
        for directory in MEMORY_DIRS {
            let path = resolve_owned_path(&sandbox, directory)?;
            fs::create_dir_all(&path)?;
            ensure_directory(&path)?;
        }
        let database_path = resolve_owned_path(&sandbox, "index/state.sqlite3")?;
        let store = Self {
            sandbox,
            ai_root,
            database_path,
        };
        store.migrate()?;
        store.ensure_default_documents()?;
        store.sync_all_projections()?;
        Ok(store)
    }

    pub fn sandbox(&self) -> &ProjectSandbox {
        &self.sandbox
    }

    pub fn ai_root(&self) -> &Path {
        &self.ai_root
    }

    pub fn database_path(&self) -> &Path {
        &self.database_path
    }

    pub(crate) fn acquire_controller_lease(&self) -> Result<ControllerLease> {
        let path = self.owned_path("runtime/controller.lock")?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        file.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => AgentSwarmError::Configuration(
                "another AgentSwarm execution controller is active for this project".into(),
            ),
            std::fs::TryLockError::Error(error) => AgentSwarmError::Io(error),
        })?;
        Ok(ControllerLease { _file: file })
    }

    fn acquire_projection_lease(&self) -> Result<File> {
        let path = self.owned_path("runtime/projection.lock")?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        file.lock()?;
        Ok(file)
    }

    pub fn initialize_project(&self, goal: &str) -> Result<()> {
        let goal = goal.trim();
        if goal.is_empty() {
            return Err(AgentSwarmError::Configuration(
                "project goal must not be empty".into(),
            ));
        }
        self.write_document("brain/vision.md", &format!("# Project Vision\n\n{goal}\n"))?;
        self.set_metadata("project_goal", goal)?;
        self.append_event(
            "project.initialized",
            None,
            serde_json::json!({ "goal": goal }),
        )?;
        self.best_effort_sync_all_projections();
        Ok(())
    }

    pub fn save_task(&self, task: &Task, event_kind: &str) -> Result<()> {
        self.validate_task(task)?;
        let json = serde_json::to_string(task)?;
        let event_payload = serde_json::to_value(task)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_task_not_reserved(&transaction, &task.id)?;
        transaction.execute(
            r#"INSERT INTO tasks (id, status, priority, json, updated_at)
               VALUES (?1, ?2, ?3, ?4, ?5)
               ON CONFLICT(id) DO UPDATE SET
                 status = excluded.status,
                 priority = excluded.priority,
                 json = excluded.json,
                 updated_at = excluded.updated_at"#,
            params![
                task.id,
                task.status.to_string(),
                task.priority,
                json,
                task.updated_at.to_rfc3339(),
            ],
        )?;
        insert_event(&transaction, event_kind, Some(&task.id), event_payload)?;
        transaction.commit()?;
        self.best_effort_sync_all_projections();
        Ok(())
    }

    /// Atomically persists a newly generated roadmap and makes its root tasks ready.
    ///
    /// All tasks must be in their initial `TODO` state. Dependencies must refer to
    /// another task in this same roadmap and the dependency graph must be acyclic.
    /// The SQLite transaction contains the active goal, every task row, task
    /// creation/initial-transition events, and the final `roadmap.created` event.
    pub fn save_roadmap(&self, goal: &str, tasks: &[Task]) -> Result<()> {
        let goal = goal.trim();
        if goal.is_empty() {
            return Err(AgentSwarmError::Configuration(
                "roadmap goal must not be empty".into(),
            ));
        }
        if tasks.is_empty() {
            return Err(AgentSwarmError::Configuration(
                "roadmap must contain at least one task".into(),
            ));
        }
        self.validate_roadmap(tasks)?;

        // Serialize every payload before opening the transaction. This keeps
        // validation/encoding failures from occurring partway through the write.
        let mut prepared = Vec::with_capacity(tasks.len());
        for original in tasks {
            let mut stored = original.clone();
            if stored.dependencies.is_empty() {
                stored.transition(TaskStatus::Ready)?;
            }
            prepared.push((
                serde_json::to_value(original)?,
                serde_json::to_string(&stored)?,
                stored,
            ));
        }

        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "INSERT INTO metadata (key, value) VALUES ('active_goal', ?1) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [goal],
        )?;
        for (created_payload, json, stored) in &prepared {
            transaction.execute(
                r#"INSERT INTO tasks (id, status, priority, json, updated_at)
                   VALUES (?1, ?2, ?3, ?4, ?5)"#,
                params![
                    stored.id,
                    stored.status.to_string(),
                    stored.priority,
                    json,
                    stored.updated_at.to_rfc3339(),
                ],
            )?;
            insert_event(
                &transaction,
                "task.created",
                Some(&stored.id),
                created_payload.clone(),
            )?;
            if stored.status == TaskStatus::Ready {
                insert_event(
                    &transaction,
                    "task.transitioned",
                    Some(&stored.id),
                    serde_json::json!({
                        "from": TaskStatus::Todo.to_string(),
                        "to": TaskStatus::Ready.to_string()
                    }),
                )?;
            }
        }
        insert_event(
            &transaction,
            "roadmap.created",
            None,
            serde_json::json!({ "goal": goal, "task_count": prepared.len() }),
        )?;
        transaction.commit()?;
        self.best_effort_sync_all_projections();
        Ok(())
    }

    pub fn task(&self, id: &str) -> Result<Task> {
        let connection = self.connection()?;
        let json: Option<String> = connection
            .query_row("SELECT json FROM tasks WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        let json = json.ok_or_else(|| AgentSwarmError::TaskNotFound(id.into()))?;
        Ok(serde_json::from_str(&json)?)
    }

    pub fn list_tasks(&self) -> Result<Vec<Task>> {
        let connection = self.connection()?;
        let mut statement = connection
            .prepare("SELECT json FROM tasks ORDER BY priority DESC, updated_at ASC, id ASC")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(serde_json::from_str(&row?)?);
        }
        Ok(tasks)
    }

    pub fn transition_task(&self, id: &str, next: TaskStatus) -> Result<Task> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_task_not_reserved(&transaction, id)?;
        let json: Option<String> = transaction
            .query_row("SELECT json FROM tasks WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        let json = json.ok_or_else(|| AgentSwarmError::TaskNotFound(id.into()))?;
        let mut task: Task = serde_json::from_str(&json)?;
        let previous = task.status;
        task.transition(next)?;
        let updated = serde_json::to_string(&task)?;
        transaction.execute(
            "UPDATE tasks SET status = ?1, json = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                task.status.to_string(),
                updated,
                task.updated_at.to_rfc3339(),
                task.id
            ],
        )?;
        insert_event(
            &transaction,
            "task.transitioned",
            Some(id),
            serde_json::json!({
                "from": previous.to_string(),
                "to": task.status.to_string()
            }),
        )?;
        transaction.commit()?;
        self.best_effort_sync_all_projections();
        Ok(task)
    }

    /// Claims one ready task in a single SQLite transaction.
    ///
    /// The attempt increment, stale-error clearing, `READY -> RUNNING` transition,
    /// row update, and `task.claimed` event either all commit or all roll back.
    pub fn claim_task(&self, id: &str) -> Result<Task> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_task_not_reserved(&transaction, id)?;
        let json: Option<String> = transaction
            .query_row("SELECT json FROM tasks WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        let json = json.ok_or_else(|| AgentSwarmError::TaskNotFound(id.into()))?;
        let mut task: Task = serde_json::from_str(&json)?;
        self.validate_task(&task)?;
        if task.attempts >= task.max_attempts {
            return Err(AgentSwarmError::InvalidContract(format!(
                "task exhausted its {} allowed attempts",
                task.max_attempts
            )));
        }
        let previous = task.status;
        task.attempts += 1;
        task.last_error = None;
        task.transition(TaskStatus::Running)?;
        let updated = serde_json::to_string(&task)?;
        let changed = transaction.execute(
            "UPDATE tasks SET status = ?1, json = ?2, updated_at = ?3 \
             WHERE id = ?4 AND status = ?5",
            params![
                task.status.to_string(),
                updated,
                task.updated_at.to_rfc3339(),
                task.id,
                previous.to_string(),
            ],
        )?;
        if changed != 1 {
            return Err(AgentSwarmError::InvalidContract(format!(
                "task {} was claimed concurrently",
                task.id
            )));
        }
        insert_event(
            &transaction,
            "task.claimed",
            Some(id),
            serde_json::json!({
                "from": previous.to_string(),
                "to": task.status.to_string(),
                "attempt": task.attempts,
                "max_attempts": task.max_attempts
            }),
        )?;
        transaction.commit()?;
        self.best_effort_sync_all_projections();
        Ok(task)
    }

    pub fn mark_task_failed(&self, id: &str, reason: impl Into<String>) -> Result<Task> {
        let reason = reason.into();
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_task_not_reserved(&transaction, id)?;
        let json: Option<String> = transaction
            .query_row("SELECT json FROM tasks WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?;
        let json = json.ok_or_else(|| AgentSwarmError::TaskNotFound(id.into()))?;
        let mut task: Task = serde_json::from_str(&json)?;
        if task.status != TaskStatus::Failed {
            task.transition(TaskStatus::Failed)?;
        } else {
            task.updated_at = Utc::now();
        }
        task.last_error = Some(reason.clone());
        let updated = serde_json::to_string(&task)?;
        transaction.execute(
            "UPDATE tasks SET status = ?1, json = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                task.status.to_string(),
                updated,
                task.updated_at.to_rfc3339(),
                task.id
            ],
        )?;
        insert_event(
            &transaction,
            "task.failed",
            Some(id),
            serde_json::to_value(&task)?,
        )?;
        insert_event(
            &transaction,
            "task.failure_reason",
            Some(id),
            serde_json::json!({ "reason": reason }),
        )?;
        transaction.commit()?;
        self.best_effort_sync_all_projections();
        Ok(task)
    }

    pub fn ready_tasks(&self, limit: usize) -> Result<Vec<Task>> {
        let all = self.list_tasks()?;
        let done = all
            .iter()
            .filter(|task| task.status == TaskStatus::Done)
            .map(|task| task.id.clone())
            .collect::<std::collections::HashSet<_>>();
        Ok(all
            .into_iter()
            .filter(|task| {
                task.status == TaskStatus::Ready
                    && task
                        .dependencies
                        .iter()
                        .all(|dependency| done.contains(dependency))
            })
            .take(limit)
            .collect())
    }

    pub fn append_event(
        &self,
        kind: &str,
        task_id: Option<&str>,
        payload: serde_json::Value,
    ) -> Result<i64> {
        let connection = self.connection()?;
        let sequence = insert_event(&connection, kind, task_id, payload)?;
        self.best_effort_sync_event_projection();
        Ok(sequence)
    }

    pub fn event(&self, sequence: i64) -> Result<Event> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT sequence, occurred_at, kind, task_id, payload FROM events WHERE sequence = ?1",
                [sequence],
                |row| {
                    let occurred_at: String = row.get(1)?;
                    let payload: String = row.get(4)?;
                    Ok((
                        row.get::<_, i64>(0)?,
                        occurred_at,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        payload,
                    ))
                },
            )
            .map_err(Into::into)
            .and_then(|(sequence, occurred_at, kind, task_id, payload)| {
                Ok(Event {
                    sequence,
                    occurred_at: chrono::DateTime::parse_from_rfc3339(&occurred_at)
                        .map_err(|error| anyhow::anyhow!(error))?
                        .with_timezone(&Utc),
                    kind,
                    task_id,
                    payload: serde_json::from_str(&payload)?,
                })
            })
    }

    pub fn events_after(&self, sequence: i64, limit: usize) -> Result<Vec<Event>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT sequence FROM events WHERE sequence > ?1 ORDER BY sequence ASC LIMIT ?2",
        )?;
        let sequences = statement.query_map(params![sequence, limit as i64], |row| row.get(0))?;
        let mut events = Vec::new();
        for sequence in sequences {
            events.push(self.event(sequence?)?);
        }
        Ok(events)
    }

    pub fn record_verification(&self, report: &VerificationReport) -> Result<()> {
        let report_json = serde_json::to_string(report)?;
        let event_payload = serde_json::to_value(report)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute(
            "INSERT INTO verification_runs (task_id, passed, report_json, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                report.task_id,
                report.passed,
                report_json,
                Utc::now().to_rfc3339()
            ],
        )?;
        insert_event(
            &transaction,
            "verification.completed",
            Some(&report.task_id),
            event_payload,
        )?;
        transaction.commit()?;
        self.best_effort_sync_event_projection();
        Ok(())
    }

    /// Durably records the exact integration-ref update that is about to be
    /// published. Repeating the same intent is idempotent; any different pending
    /// tuple fails closed because the controller permits only one publication.
    pub fn begin_integration_publication(
        &self,
        publication: &IntegrationPublication,
    ) -> Result<()> {
        validate_publication(publication)?;
        let payload = serde_json::to_value(publication)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = load_task(&transaction, &publication.task_id)?;
        if task.status != TaskStatus::Verify {
            return Err(AgentSwarmError::InvalidContract(format!(
                "integration publication requires task {} to be VERIFY, found {}",
                publication.task_id, task.status
            )));
        }

        if let Some(existing) = pending_publication(&transaction)? {
            if existing == *publication {
                transaction.commit()?;
                return Ok(());
            }
            return Err(publication_mismatch("begin", publication, &existing));
        }

        transaction.execute(
            r#"INSERT INTO integration_publications
               (singleton, task_id, previous_commit, merged_commit, created_at)
               VALUES (1, ?1, ?2, ?3, ?4)"#,
            params![
                publication.task_id,
                publication.previous_commit,
                publication.merged_commit,
                Utc::now().to_rfc3339()
            ],
        )?;
        insert_event(
            &transaction,
            "integration.publication_started",
            Some(&publication.task_id),
            payload,
        )?;
        transaction.commit()?;
        self.best_effort_sync_event_projection();
        Ok(())
    }

    pub fn pending_integration_publications(&self) -> Result<Vec<IntegrationPublication>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT task_id, previous_commit, merged_commit \
             FROM integration_publications ORDER BY singleton ASC",
        )?;
        let rows = statement.query_map([], publication_from_row)?;
        let mut publications = Vec::new();
        for row in rows {
            let publication = row?;
            validate_publication(&publication)?;
            publications.push(publication);
        }
        Ok(publications)
    }

    pub fn has_pending_integration(&self) -> Result<bool> {
        let connection = self.connection()?;
        connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM integration_publications)",
                [],
                |row| row.get(0),
            )
            .map_err(Into::into)
    }

    /// Removes one exact publication intent. An exact retry after a successful
    /// abort is idempotent; a mismatched tuple or completed task fails closed.
    pub fn abort_integration_publication(
        &self,
        publication: &IntegrationPublication,
    ) -> Result<()> {
        validate_publication(publication)?;
        let payload = serde_json::to_value(publication)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;

        match pending_publication(&transaction)? {
            Some(existing) if existing == *publication => {
                let deleted = transaction.execute(
                    "DELETE FROM integration_publications \
                     WHERE singleton = 1 AND task_id = ?1 \
                       AND previous_commit = ?2 AND merged_commit = ?3",
                    params![
                        publication.task_id,
                        publication.previous_commit,
                        publication.merged_commit
                    ],
                )?;
                if deleted != 1 {
                    return Err(AgentSwarmError::InvalidContract(
                        "integration publication changed while aborting".into(),
                    ));
                }
                insert_event(
                    &transaction,
                    "integration.publication_aborted",
                    Some(&publication.task_id),
                    payload,
                )?;
                transaction.commit()?;
                self.best_effort_sync_event_projection();
                Ok(())
            }
            Some(existing) => Err(publication_mismatch("abort", publication, &existing)),
            None => {
                let task = load_task(&transaction, &publication.task_id)?;
                if task.status == TaskStatus::Done {
                    return Err(AgentSwarmError::InvalidContract(format!(
                        "cannot abort completed integration publication for task {}",
                        publication.task_id
                    )));
                }
                let previous = latest_publication_event(
                    &transaction,
                    "integration.publication_aborted",
                    &publication.task_id,
                )?;
                if previous.as_ref() != Some(publication) {
                    return Err(AgentSwarmError::InvalidContract(format!(
                        "no exact pending integration publication exists to abort for task {}",
                        publication.task_id
                    )));
                }
                transaction.commit()?;
                Ok(())
            }
        }
    }

    /// Finalizes one exact publication. The task transition, acceptance evidence,
    /// and intent deletion are a single SQLite transaction. Retrying an already
    /// completed exact tuple is idempotent and emits no duplicate events.
    pub fn complete_integration_publication(
        &self,
        publication: &IntegrationPublication,
    ) -> Result<Task> {
        validate_publication(publication)?;
        let payload = serde_json::to_value(publication)?;
        let mut connection = self.connection()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let existing = pending_publication(&transaction)?;
        if let Some(existing) = &existing
            && existing != publication
        {
            return Err(publication_mismatch("complete", publication, existing));
        }

        let mut task = load_task(&transaction, &publication.task_id)?;
        if existing.is_none() {
            let accepted =
                latest_publication_event(&transaction, "task.accepted", &publication.task_id)?;
            if task.status == TaskStatus::Done && accepted.as_ref() == Some(publication) {
                transaction.commit()?;
                return Ok(task);
            }
            return Err(AgentSwarmError::InvalidContract(format!(
                "no exact pending integration publication exists to complete for task {}",
                publication.task_id
            )));
        }

        if task.status != TaskStatus::Verify {
            return Err(AgentSwarmError::InvalidContract(format!(
                "integration publication completion requires task {} to be VERIFY, found {}",
                publication.task_id, task.status
            )));
        }
        let previous_status = task.status;
        task.transition(TaskStatus::Done)?;
        transaction.execute(
            "UPDATE tasks SET status = ?1, json = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                task.status.to_string(),
                serde_json::to_string(&task)?,
                task.updated_at.to_rfc3339(),
                task.id
            ],
        )?;
        insert_event(
            &transaction,
            "task.transitioned",
            Some(&publication.task_id),
            serde_json::json!({
                "from": previous_status.to_string(),
                "to": task.status.to_string()
            }),
        )?;
        insert_event(
            &transaction,
            "task.accepted",
            Some(&publication.task_id),
            payload,
        )?;
        let deleted = transaction.execute(
            "DELETE FROM integration_publications \
             WHERE singleton = 1 AND task_id = ?1 \
               AND previous_commit = ?2 AND merged_commit = ?3",
            params![
                publication.task_id,
                publication.previous_commit,
                publication.merged_commit
            ],
        )?;
        if deleted != 1 {
            return Err(AgentSwarmError::InvalidContract(
                "integration publication changed while completing".into(),
            ));
        }
        transaction.commit()?;
        self.best_effort_sync_all_projections();
        Ok(task)
    }

    pub fn latest_verification(&self, task_id: &str) -> Result<Option<VerificationReport>> {
        let connection = self.connection()?;
        let json: Option<String> = connection
            .query_row(
                "SELECT report_json FROM verification_runs WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
                [task_id],
                |row| row.get(0),
            )
            .optional()?;
        json.map(|value| serde_json::from_str(&value).map_err(Into::into))
            .transpose()
    }

    pub fn snapshot(&self) -> Result<ProjectSnapshot> {
        Ok(ProjectSnapshot {
            root: self.sandbox.root().to_string_lossy().into_owned(),
            vision: self.read_document("brain/vision.md")?,
            architecture: self.read_document("architecture/system.md")?,
            current_sprint: self.read_document("memory/current-sprint.md")?,
            tasks: self.list_tasks()?,
        })
    }

    pub fn read_document(&self, relative: &str) -> Result<String> {
        let path = self.owned_path(relative)?;
        match fs::read_to_string(&path) {
            Ok(contents) => Ok(contents),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn write_document(&self, relative: &str, contents: &str) -> Result<()> {
        let mut path = self.owned_path(relative)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Re-resolve after creating parents so a preplaced symlink in any newly
        // materialized component is rejected before the target is opened.
        path = self.owned_path(relative)?;
        atomic_write(&path, contents.as_bytes())?;
        Ok(())
    }

    pub fn search_memory(&self, query: &str, limit: usize) -> Result<Vec<(String, String)>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT path, snippet(memory_fts, 1, '[', ']', ' … ', 16) FROM memory_fts WHERE memory_fts MATCH ?1 LIMIT ?2",
        )?;
        let rows = statement.query_map(params![query, limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn reindex_markdown(&self) -> Result<()> {
        let _lease = self.acquire_projection_lease()?;
        self.reindex_markdown_unlocked()
    }

    fn reindex_markdown_unlocked(&self) -> Result<()> {
        self.owned_path("")?;
        let mut connection = self.connection()?;
        let mut documents = Vec::new();
        collect_markdown(&self.ai_root, &self.ai_root, &mut documents)?;
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM memory_documents", [])?;
        transaction.execute("DELETE FROM memory_fts", [])?;
        for (relative, content) in documents {
            let hash = format!("{:x}", Sha256::digest(content.as_bytes()));
            let modified_at = fs::metadata(self.ai_root.join(&relative))
                .and_then(|metadata| metadata.modified())
                .ok()
                .map(chrono::DateTime::<Utc>::from)
                .unwrap_or_else(Utc::now)
                .to_rfc3339();
            transaction.execute(
                "INSERT INTO memory_documents (path, content_hash, modified_at, indexed_at) VALUES (?1, ?2, ?3, ?4)",
                params![relative, hash, modified_at, Utc::now().to_rfc3339()],
            )?;
            transaction.execute(
                "INSERT INTO memory_fts (path, content) VALUES (?1, ?2)",
                params![relative, content],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn set_metadata(&self, key: &str, value: &str) -> Result<()> {
        let connection = self.connection()?;
        connection.execute(
            "INSERT INTO metadata (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        self.best_effort_sync_all_projections();
        Ok(())
    }

    pub fn metadata(&self, key: &str) -> Result<Option<String>> {
        let connection = self.connection()?;
        connection
            .query_row("SELECT value FROM metadata WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(Into::into)
    }

    pub fn recover_interrupted_tasks(&self) -> Result<usize> {
        let mut recovered = 0;
        let reserved = self
            .pending_integration_publications()?
            .into_iter()
            .map(|publication| publication.task_id)
            .collect::<HashSet<_>>();
        for mut task in self.list_tasks()? {
            if reserved.contains(&task.id) {
                continue;
            }
            if state_machine::recover_after_restart(&mut task)? {
                self.save_task(&task, "task.recovered")?;
                recovered += 1;
            }
        }
        Ok(recovered)
    }

    fn ensure_default_documents(&self) -> Result<()> {
        let defaults = [
            (
                "brain/vision.md",
                "# Project Vision\n\nDescribe the project goal here.\n",
            ),
            (
                "brain/roadmap.md",
                "---\nmanaged: true\n---\n\n# Roadmap\n\nNo roadmap has been generated.\n",
            ),
            (
                "memory/current-sprint.md",
                "# Current Sprint\n\nNo sprint is active.\n",
            ),
            (
                "architecture/system.md",
                "# Architecture\n\nArchitecture decisions will be recorded here.\n",
            ),
            (
                "decisions/README.md",
                "# Decisions\n\nStore one architecture decision record per Markdown file.\n",
            ),
            (
                "agents/README.md",
                "# Agent Records\n\nRuntime contracts and evidence are generated here.\n",
            ),
            (
                ".obsidian/app.json",
                "{\n  \"showUnsupportedFiles\": true\n}\n",
            ),
        ];
        for (relative, contents) in defaults {
            let mut path = self.owned_path(relative)?;
            if !path.try_exists()? {
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)?;
                }
                path = self.owned_path(relative)?;
                atomic_write(&path, contents.as_bytes())?;
            }
        }
        Ok(())
    }

    fn sync_all_projections(&self) -> Result<()> {
        let _lease = self.acquire_projection_lease()?;
        self.sync_event_log_unlocked()?;
        self.sync_task_projection_unlocked()?;
        self.reindex_markdown_unlocked()
    }

    fn sync_event_projection(&self) -> Result<()> {
        let _lease = self.acquire_projection_lease()?;
        self.sync_event_log_unlocked()
    }

    fn best_effort_sync_all_projections(&self) {
        if let Err(error) = self.sync_all_projections() {
            tracing::warn!(
                error = %error,
                "SQLite commit succeeded but derived Markdown/FTS projection repair failed"
            );
        }
    }

    fn best_effort_sync_event_projection(&self) {
        if let Err(error) = self.sync_event_projection() {
            tracing::warn!(
                error = %error,
                "SQLite commit succeeded but derived event-log projection repair failed"
            );
        }
    }

    fn owned_path(&self, relative: impl AsRef<Path>) -> Result<PathBuf> {
        resolve_owned_path(&self.sandbox, relative)
    }

    fn validate_task(&self, task: &Task) -> Result<()> {
        validate_task_id(&task.id)?;
        if task.title.trim().is_empty() {
            return Err(AgentSwarmError::InvalidContract(
                "task title must not be empty".into(),
            ));
        }
        if task.max_attempts == 0 {
            return Err(AgentSwarmError::InvalidContract(
                "task max_attempts must be greater than zero".into(),
            ));
        }
        if task.attempts > task.max_attempts {
            return Err(AgentSwarmError::InvalidContract(format!(
                "task attempts {} exceed max_attempts {}",
                task.attempts, task.max_attempts
            )));
        }
        let mut dependencies = HashSet::new();
        for dependency in &task.dependencies {
            validate_task_id(dependency)?;
            if dependency == &task.id {
                return Err(AgentSwarmError::InvalidContract(
                    "task must not depend on itself".into(),
                ));
            }
            if !dependencies.insert(dependency) {
                return Err(AgentSwarmError::InvalidContract(format!(
                    "task {} repeats dependency {dependency}",
                    task.id
                )));
            }
        }
        self.sandbox.validate_contract(&task.contract)
    }

    fn validate_roadmap(&self, tasks: &[Task]) -> Result<()> {
        let mut ids = HashSet::with_capacity(tasks.len());
        for task in tasks {
            self.validate_task(task)?;
            if task.status != TaskStatus::Todo || task.attempts != 0 || task.last_error.is_some() {
                return Err(AgentSwarmError::InvalidContract(format!(
                    "roadmap task {} must be in its initial TODO state",
                    task.id
                )));
            }
            if !ids.insert(task.id.clone()) {
                return Err(AgentSwarmError::InvalidContract(format!(
                    "roadmap contains duplicate task id {}",
                    task.id
                )));
            }
        }

        let mut indegree = HashMap::with_capacity(tasks.len());
        let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
        for task in tasks {
            indegree.insert(task.id.clone(), task.dependencies.len());
            for dependency in &task.dependencies {
                if !ids.contains(dependency) {
                    return Err(AgentSwarmError::InvalidContract(format!(
                        "roadmap task {} references unknown dependency {dependency}",
                        task.id
                    )));
                }
                dependents
                    .entry(dependency.clone())
                    .or_default()
                    .push(task.id.clone());
            }
        }

        let mut ready = indegree
            .iter()
            .filter_map(|(id, count)| (*count == 0).then_some(id.clone()))
            .collect::<VecDeque<_>>();
        let mut visited = 0;
        while let Some(id) = ready.pop_front() {
            visited += 1;
            if let Some(children) = dependents.get(&id) {
                for child in children {
                    let count = indegree.get_mut(child).ok_or_else(|| {
                        AgentSwarmError::InvalidContract(
                            "roadmap dependency graph is inconsistent".into(),
                        )
                    })?;
                    *count -= 1;
                    if *count == 0 {
                        ready.push_back(child.clone());
                    }
                }
            }
        }
        if visited != tasks.len() {
            return Err(AgentSwarmError::InvalidContract(
                "roadmap dependency graph contains a cycle".into(),
            ));
        }
        Ok(())
    }

    fn sync_task_projection_unlocked(&self) -> Result<()> {
        let tasks = self.list_tasks()?;
        let mut markdown = String::from(
            "---\nmanaged: true\nsource: index/state.sqlite3\n---\n\n# Task Board\n\n",
        );
        for status in TaskStatus::ALL {
            markdown.push_str(&format!("## {status}\n\n"));
            let matching = tasks.iter().filter(|task| task.status == status);
            let mut count = 0;
            for task in matching {
                count += 1;
                markdown.push_str(&format!(
                    "- [{}] **{}** · `{}` · {}\n",
                    task.id, task.title, task.worker, task.updated_at
                ));
            }
            if count == 0 {
                markdown.push_str("_None_\n");
            }
            markdown.push('\n');
        }
        let task_board = self.owned_path("tasks/current.md")?;
        atomic_write(&task_board, markdown.as_bytes())?;

        let goal = self
            .metadata("active_goal")?
            .or(self.metadata("project_goal")?)
            .unwrap_or_else(|| "No active goal has been recorded.".into());
        let mut sprint = format!(
            "---\nmanaged: true\nsource: index/state.sqlite3\n---\n\n# Current Sprint\n\n## Goal\n\n{goal}\n\n## Tasks\n\n"
        );
        if tasks.is_empty() {
            sprint.push_str("_No tasks._\n");
        } else {
            for task in &tasks {
                let checked = if task.status == TaskStatus::Done {
                    "x"
                } else {
                    " "
                };
                sprint.push_str(&format!(
                    "- [{checked}] **{}** — `{}` — {} (attempt {}/{})\n",
                    task.title, task.id, task.status, task.attempts, task.max_attempts
                ));
            }
        }
        let current_sprint = self.owned_path("memory/current-sprint.md")?;
        atomic_write(&current_sprint, sprint.as_bytes())?;
        Ok(())
    }

    fn sync_event_log_unlocked(&self) -> Result<()> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT sequence, occurred_at, kind, task_id, payload FROM events ORDER BY sequence ASC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        let mut contents = String::new();
        for row in rows {
            let (sequence, occurred_at, kind, task_id, payload) = row?;
            let event = Event {
                sequence,
                occurred_at: chrono::DateTime::parse_from_rfc3339(&occurred_at)
                    .map_err(|error| anyhow::anyhow!(error))?
                    .with_timezone(&Utc),
                kind,
                task_id,
                payload: serde_json::from_str(&payload)?,
            };
            contents.push_str(&serde_json::to_string(&event)?);
            contents.push('\n');
        }
        let event_log = self.owned_path("logs/events.jsonl")?;
        atomic_write(&event_log, contents.as_bytes())?;
        Ok(())
    }

    fn migrate(&self) -> Result<()> {
        let connection = self.connection()?;
        connection.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS metadata (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS tasks (
                id TEXT PRIMARY KEY,
                status TEXT NOT NULL,
                priority INTEGER NOT NULL,
                json TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS events (
                sequence INTEGER PRIMARY KEY AUTOINCREMENT,
                occurred_at TEXT NOT NULL,
                kind TEXT NOT NULL,
                task_id TEXT,
                payload TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS verification_runs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id TEXT NOT NULL,
                passed INTEGER NOT NULL,
                report_json TEXT NOT NULL,
                created_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS integration_publications (
                singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                task_id TEXT NOT NULL UNIQUE,
                previous_commit TEXT NOT NULL,
                merged_commit TEXT NOT NULL,
                created_at TEXT NOT NULL,
                FOREIGN KEY(task_id) REFERENCES tasks(id)
            );

            CREATE TABLE IF NOT EXISTS memory_documents (
                path TEXT PRIMARY KEY,
                content_hash TEXT NOT NULL,
                modified_at TEXT NOT NULL,
                indexed_at TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(path UNINDEXED, content);

            INSERT INTO metadata (key, value) VALUES ('schema_version', '2')
            ON CONFLICT(key) DO UPDATE SET value = excluded.value;
            "#,
        )?;
        Ok(())
    }

    fn connection(&self) -> Result<Connection> {
        let database_path = self.owned_path("index/state.sqlite3")?;
        if database_path != self.database_path {
            return Err(AgentSwarmError::SandboxEscape(database_path));
        }
        // SQLite may create any of these beside the database. Reject a
        // pre-positioned symlink before allowing SQLite to open a sidecar.
        for suffix in ["-wal", "-shm", "-journal"] {
            self.owned_path(format!("index/state.sqlite3{suffix}"))?;
        }
        let connection = Connection::open_with_flags(
            &database_path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        connection.pragma_update(None, "foreign_keys", true)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        Ok(connection)
    }
}

fn validate_publication(publication: &IntegrationPublication) -> Result<()> {
    validate_task_id(&publication.task_id)?;
    for (name, commit) in [
        ("previous_commit", &publication.previous_commit),
        ("merged_commit", &publication.merged_commit),
    ] {
        if !matches!(commit.len(), 40 | 64)
            || !commit
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(AgentSwarmError::InvalidContract(format!(
                "integration publication {name} must be a 40- or 64-character lowercase hexadecimal commit identifier"
            )));
        }
    }
    if publication.previous_commit == publication.merged_commit {
        return Err(AgentSwarmError::InvalidContract(
            "integration publication must advance to a different commit".into(),
        ));
    }
    Ok(())
}

fn publication_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<IntegrationPublication> {
    Ok(IntegrationPublication {
        task_id: row.get(0)?,
        previous_commit: row.get(1)?,
        merged_commit: row.get(2)?,
    })
}

fn pending_publication(connection: &Connection) -> Result<Option<IntegrationPublication>> {
    let publication = connection
        .query_row(
            "SELECT task_id, previous_commit, merged_commit \
             FROM integration_publications WHERE singleton = 1",
            [],
            publication_from_row,
        )
        .optional()
        .map_err(AgentSwarmError::from)?;
    if let Some(publication) = &publication {
        validate_publication(publication)?;
    }
    Ok(publication)
}

fn latest_publication_event(
    connection: &Connection,
    kind: &str,
    task_id: &str,
) -> Result<Option<IntegrationPublication>> {
    let payload: Option<String> = connection
        .query_row(
            "SELECT payload FROM events WHERE kind = ?1 AND task_id = ?2 \
             ORDER BY sequence DESC LIMIT 1",
            params![kind, task_id],
            |row| row.get(0),
        )
        .optional()?;
    let publication = payload
        .map(|payload| serde_json::from_str::<IntegrationPublication>(&payload))
        .transpose()?;
    if let Some(publication) = &publication {
        validate_publication(publication)?;
    }
    Ok(publication)
}

fn load_task(connection: &Connection, id: &str) -> Result<Task> {
    let json: Option<String> = connection
        .query_row("SELECT json FROM tasks WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()?;
    let json = json.ok_or_else(|| AgentSwarmError::TaskNotFound(id.into()))?;
    serde_json::from_str(&json).map_err(Into::into)
}

fn ensure_task_not_reserved(connection: &Connection, task_id: &str) -> Result<()> {
    let reserved: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM integration_publications WHERE task_id = ?1)",
        [task_id],
        |row| row.get(0),
    )?;
    if reserved {
        return Err(AgentSwarmError::InvalidContract(format!(
            "task {task_id} is reserved by a pending integration publication"
        )));
    }
    Ok(())
}

fn publication_mismatch(
    operation: &str,
    requested: &IntegrationPublication,
    pending: &IntegrationPublication,
) -> AgentSwarmError {
    AgentSwarmError::InvalidContract(format!(
        "cannot {operation} integration publication for task {} at {} -> {}; pending publication is for task {} at {} -> {}",
        requested.task_id,
        requested.previous_commit,
        requested.merged_commit,
        pending.task_id,
        pending.previous_commit,
        pending.merged_commit
    ))
}

fn insert_event(
    connection: &Connection,
    kind: &str,
    task_id: Option<&str>,
    payload: serde_json::Value,
) -> Result<i64> {
    connection.execute(
        "INSERT INTO events (occurred_at, kind, task_id, payload) VALUES (?1, ?2, ?3, ?4)",
        params![
            Utc::now().to_rfc3339(),
            kind,
            task_id,
            serde_json::to_string(&payload)?
        ],
    )?;
    Ok(connection.last_insert_rowid())
}

fn resolve_owned_path(sandbox: &ProjectSandbox, relative: impl AsRef<Path>) -> Result<PathBuf> {
    let owned_relative = Path::new(".project-ai").join(relative.as_ref());
    let path = sandbox.resolve(&owned_relative)?;

    // ProjectSandbox rejects links that escape the root. Controller-owned
    // state is stricter: no component below `.project-ai` may be a symlink,
    // even when its target happens to remain inside the selected project.
    let mut cursor = sandbox.root().to_path_buf();
    for component in owned_relative.components() {
        cursor.push(component.as_os_str());
        reject_symlink(&cursor)?;
    }
    Ok(path)
}

fn reject_symlink(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(AgentSwarmError::SandboxEscape(path.to_path_buf()))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn ensure_directory(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(AgentSwarmError::SandboxEscape(path.to_path_buf()));
    }
    Ok(())
}

fn validate_task_id(id: &str) -> Result<()> {
    if id.is_empty()
        || !id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
    {
        return Err(AgentSwarmError::InvalidContract(
            "task id contains unsafe path characters".into(),
        ));
    }
    Ok(())
}

fn atomic_write(path: &Path, contents: &[u8]) -> Result<()> {
    reject_symlink(path)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("document");
    let temporary = path.with_file_name(format!(
        ".{file_name}.{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    reject_symlink(&temporary)?;

    // Do not clean up when `create_new` itself fails: in the astronomically
    // unlikely event of a UUID collision, that path was not ours to remove.
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let write_result = file.write_all(contents).and_then(|_| file.sync_all());
    drop(file);
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    Ok(())
}

fn collect_markdown(
    root: &Path,
    directory: &Path,
    output: &mut Vec<(String, String)>,
) -> Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name();
            if matches!(name.to_str(), Some("index" | "runtime" | "worktrees")) {
                continue;
            }
            collect_markdown(root, &path, output)?;
        } else if path.extension().and_then(|value| value.to_str()) == Some("md") {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| AgentSwarmError::SandboxEscape(path.clone()))?
                .to_string_lossy()
                .into_owned();
            output.push((relative, fs::read_to_string(path)?));
        }
    }
    output.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use tempfile::TempDir;

    use crate::domain::{WorkerContract, WorkerKind};

    use super::*;

    fn sample_task() -> Task {
        Task::new(
            "Persist me",
            WorkerKind::Documentation,
            10,
            WorkerContract {
                goal: "Write docs".into(),
                allowed_files: vec!["docs".into()],
                forbidden_files: vec![],
                time_budget_seconds: 60,
                token_budget: 500,
                expected_output: "Documentation".into(),
                validation_rules: vec![],
            },
        )
        .unwrap()
    }

    #[test]
    fn persists_tasks_and_projects_markdown() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let task = sample_task();
        store.save_task(&task, "task.created").unwrap();
        assert_eq!(store.task(&task.id).unwrap().title, "Persist me");
        let board = store.read_document("tasks/current.md").unwrap();
        assert!(board.contains("Persist me"));
        let events = std::fs::read_to_string(store.ai_root().join("logs/events.jsonl")).unwrap();
        assert!(events.contains("task.created"));
    }

    #[test]
    fn restart_recovers_running_tasks() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let mut task = sample_task();
        task.transition(TaskStatus::Ready).unwrap();
        task.transition(TaskStatus::Running).unwrap();
        store.save_task(&task, "task.running").unwrap();
        drop(store);

        let reopened = MemoryStore::open(project.path()).unwrap();
        assert_eq!(reopened.task(&task.id).unwrap().status, TaskStatus::Running);
        assert_eq!(reopened.recover_interrupted_tasks().unwrap(), 1);
        assert_eq!(reopened.task(&task.id).unwrap().status, TaskStatus::Ready);
    }

    #[test]
    fn indexes_markdown_for_obsidian_search() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        store
            .write_document("decisions/0001.md", "# Local first\n\nUse SQLite.")
            .unwrap();
        store.reindex_markdown().unwrap();
        let results = store.search_memory("SQLite", 5).unwrap();
        assert_eq!(results[0].0, "decisions/0001.md");
    }

    #[test]
    fn controller_lease_excludes_a_second_execution_controller() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let first = store.acquire_controller_lease().unwrap();
        assert!(store.acquire_controller_lease().is_err());
        drop(first);
        assert!(store.acquire_controller_lease().is_ok());
    }

    #[test]
    fn concurrent_commits_produce_complete_serialized_mirrors() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let handles = (0..8)
            .map(|index| {
                let store = store.clone();
                std::thread::spawn(move || {
                    let mut task = sample_task();
                    task.title = format!("parallel-{index}");
                    store.save_task(&task, "task.created").unwrap();
                })
            })
            .collect::<Vec<_>>();
        for handle in handles {
            handle.join().unwrap();
        }

        assert_eq!(store.list_tasks().unwrap().len(), 8);
        let events = std::fs::read_to_string(store.ai_root().join("logs/events.jsonl")).unwrap();
        assert_eq!(events.lines().count(), 8);
        for line in events.lines() {
            serde_json::from_str::<Event>(line).unwrap();
        }
        let board = store.read_document("tasks/current.md").unwrap();
        for index in 0..8 {
            assert!(board.contains(&format!("parallel-{index}")));
        }
    }

    #[test]
    fn save_roadmap_is_atomic_and_readies_only_roots() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let root = sample_task();
        let mut dependent = sample_task();
        dependent.title = "dependent".into();
        dependent.dependencies = vec![root.id.clone()];

        store
            .save_roadmap("Ship the local system", &[root.clone(), dependent.clone()])
            .unwrap();

        assert_eq!(
            store.metadata("active_goal").unwrap().as_deref(),
            Some("Ship the local system")
        );
        assert_eq!(store.task(&root.id).unwrap().status, TaskStatus::Ready);
        assert_eq!(store.task(&dependent.id).unwrap().status, TaskStatus::Todo);
        let events = store.events_after(0, 20).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "task.created")
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "task.transitioned")
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "roadmap.created")
                .count(),
            1
        );
    }

    #[test]
    fn invalid_roadmap_rolls_back_every_canonical_write() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let mut first = sample_task();
        let mut second = sample_task();
        first.dependencies = vec![second.id.clone()];
        second.dependencies = vec![first.id.clone()];

        assert!(store.save_roadmap("cyclic", &[first, second]).is_err());
        assert!(store.list_tasks().unwrap().is_empty());
        assert_eq!(store.metadata("active_goal").unwrap(), None);
        assert!(store.events_after(0, 20).unwrap().is_empty());
    }

    #[test]
    fn database_conflict_rolls_back_roadmap_metadata_tasks_and_events() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let existing = sample_task();
        store.save_task(&existing, "task.created").unwrap();
        let event_count = store.events_after(0, 20).unwrap().len();
        let newcomer = sample_task();

        assert!(
            store
                .save_roadmap("must roll back", &[existing.clone(), newcomer.clone()])
                .is_err()
        );
        assert_eq!(store.metadata("active_goal").unwrap(), None);
        assert!(matches!(
            store.task(&newcomer.id),
            Err(AgentSwarmError::TaskNotFound(_))
        ));
        assert_eq!(store.list_tasks().unwrap().len(), 1);
        assert_eq!(store.events_after(0, 20).unwrap().len(), event_count);
    }

    #[test]
    fn concurrent_claims_increment_and_transition_exactly_once() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let mut task = sample_task();
        task.transition(TaskStatus::Ready).unwrap();
        store.save_task(&task, "task.created").unwrap();

        let workers = 8;
        let barrier = Arc::new(Barrier::new(workers));
        let handles = (0..workers)
            .map(|_| {
                let store = store.clone();
                let barrier = Arc::clone(&barrier);
                let id = task.id.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    store.claim_task(&id)
                })
            })
            .collect::<Vec<_>>();
        let claims = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>();

        assert_eq!(claims.iter().filter(|claim| claim.is_ok()).count(), 1);
        let stored = store.task(&task.id).unwrap();
        assert_eq!(stored.status, TaskStatus::Running);
        assert_eq!(stored.attempts, 1);
        assert_eq!(
            store
                .events_after(0, 20)
                .unwrap()
                .iter()
                .filter(|event| event.kind == "task.claimed")
                .count(),
            1
        );
    }

    #[test]
    fn exhausted_task_cannot_be_claimed_or_incremented() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let mut task = sample_task();
        task.transition(TaskStatus::Ready).unwrap();
        task.attempts = task.max_attempts;
        store.save_task(&task, "task.created").unwrap();

        assert!(store.claim_task(&task.id).is_err());
        let stored = store.task(&task.id).unwrap();
        assert_eq!(stored.status, TaskStatus::Ready);
        assert_eq!(stored.attempts, stored.max_attempts);
        assert!(
            store
                .events_after(0, 20)
                .unwrap()
                .iter()
                .all(|event| event.kind != "task.claimed")
        );
    }

    fn verifying_task() -> Task {
        let mut task = sample_task();
        task.transition(TaskStatus::Ready).unwrap();
        task.attempts = 1;
        task.transition(TaskStatus::Running).unwrap();
        task.transition(TaskStatus::Verify).unwrap();
        task
    }

    fn publication(task: &Task) -> IntegrationPublication {
        IntegrationPublication {
            task_id: task.id.clone(),
            previous_commit: "a".repeat(40),
            merged_commit: "b".repeat(40),
        }
    }

    #[test]
    fn integration_publication_completes_exactly_once() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let task = verifying_task();
        store.save_task(&task, "task.created").unwrap();
        let publication = publication(&task);

        store.begin_integration_publication(&publication).unwrap();
        store.begin_integration_publication(&publication).unwrap();
        assert!(store.has_pending_integration().unwrap());
        assert_eq!(
            store.pending_integration_publications().unwrap(),
            vec![publication.clone()]
        );

        // The journal reserves the task against ordinary state writers.
        assert!(store.transition_task(&task.id, TaskStatus::Done).is_err());
        assert!(store.mark_task_failed(&task.id, "must not win").is_err());
        let mut overwritten = task.clone();
        overwritten.title = "must not overwrite".into();
        assert!(store.save_task(&overwritten, "task.updated").is_err());

        let completed = store
            .complete_integration_publication(&publication)
            .unwrap();
        assert_eq!(completed.status, TaskStatus::Done);
        assert!(!store.has_pending_integration().unwrap());
        assert_eq!(
            store
                .complete_integration_publication(&publication)
                .unwrap()
                .status,
            TaskStatus::Done
        );

        let events = store.events_after(0, 30).unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "integration.publication_started")
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "task.accepted")
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.kind == "task.transitioned")
                .count(),
            1
        );
    }

    #[test]
    fn publication_mismatches_fail_closed_and_singleton_is_enforced() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let first = verifying_task();
        let second = verifying_task();
        store.save_task(&first, "task.created").unwrap();
        store.save_task(&second, "task.created").unwrap();
        let expected = publication(&first);
        let mut wrong_commit = expected.clone();
        wrong_commit.merged_commit = "c".repeat(40);
        let second_publication = publication(&second);

        let mut uppercase = expected.clone();
        uppercase.previous_commit = "A".repeat(40);
        assert!(store.begin_integration_publication(&uppercase).is_err());
        let mut no_advance = expected.clone();
        no_advance.merged_commit = no_advance.previous_commit.clone();
        assert!(store.begin_integration_publication(&no_advance).is_err());
        assert!(!store.has_pending_integration().unwrap());

        store.begin_integration_publication(&expected).unwrap();
        assert!(store.begin_integration_publication(&wrong_commit).is_err());
        assert!(
            store
                .begin_integration_publication(&second_publication)
                .is_err()
        );
        assert!(
            store
                .complete_integration_publication(&wrong_commit)
                .is_err()
        );
        assert!(store.abort_integration_publication(&wrong_commit).is_err());
        assert_eq!(store.task(&first.id).unwrap().status, TaskStatus::Verify);
        assert_eq!(
            store.pending_integration_publications().unwrap(),
            vec![expected.clone()]
        );

        store.complete_integration_publication(&expected).unwrap();
        assert!(
            store
                .complete_integration_publication(&wrong_commit)
                .is_err()
        );
        assert!(store.abort_integration_publication(&expected).is_err());
        assert_eq!(store.task(&first.id).unwrap().status, TaskStatus::Done);
    }

    #[test]
    fn publication_abort_is_exact_and_idempotent() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let task = verifying_task();
        store.save_task(&task, "task.created").unwrap();
        let publication = publication(&task);
        let mut wrong = publication.clone();
        wrong.previous_commit = "c".repeat(40);

        store.begin_integration_publication(&publication).unwrap();
        assert!(store.abort_integration_publication(&wrong).is_err());
        store.abort_integration_publication(&publication).unwrap();
        store.abort_integration_publication(&publication).unwrap();
        assert!(!store.has_pending_integration().unwrap());
        assert_eq!(store.task(&task.id).unwrap().status, TaskStatus::Verify);
        assert!(
            store
                .complete_integration_publication(&publication)
                .is_err()
        );
        assert_eq!(
            store
                .events_after(0, 30)
                .unwrap()
                .iter()
                .filter(|event| event.kind == "integration.publication_aborted")
                .count(),
            1
        );

        // Exact abort releases the reservation for ordinary lifecycle handling.
        assert_eq!(
            store
                .mark_task_failed(&task.id, "publication failed")
                .unwrap()
                .status,
            TaskStatus::Failed
        );
    }

    #[test]
    fn begin_requires_verify_and_recovery_skips_reserved_task() {
        let project = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let mut ready = sample_task();
        ready.transition(TaskStatus::Ready).unwrap();
        store.save_task(&ready, "task.created").unwrap();
        assert!(
            store
                .begin_integration_publication(&publication(&ready))
                .is_err()
        );
        assert!(!store.has_pending_integration().unwrap());

        let task = verifying_task();
        store.save_task(&task, "task.created").unwrap();
        let publication = publication(&task);
        store.begin_integration_publication(&publication).unwrap();
        assert_eq!(store.recover_interrupted_tasks().unwrap(), 0);
        assert_eq!(store.task(&task.id).unwrap().status, TaskStatus::Verify);

        store.abort_integration_publication(&publication).unwrap();
        assert_eq!(store.recover_interrupted_tasks().unwrap(), 1);
        assert_eq!(store.task(&task.id).unwrap().status, TaskStatus::Ready);
    }

    #[cfg(unix)]
    #[test]
    fn opening_rejects_preplaced_controller_directory_symlink() {
        use std::os::unix::fs::symlink;

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        fs::create_dir(project.path().join(".project-ai")).unwrap();
        symlink(outside.path(), project.path().join(".project-ai/index")).unwrap();

        assert!(MemoryStore::open(project.path()).is_err());
        assert!(!outside.path().join("state.sqlite3").exists());
    }

    #[cfg(unix)]
    #[test]
    fn document_reads_and_writes_reject_target_symlinks() {
        use std::os::unix::fs::symlink;

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let outside_document = outside.path().join("outside.md");
        fs::write(&outside_document, "private").unwrap();
        let linked = store.ai_root().join("decisions/linked.md");
        symlink(&outside_document, &linked).unwrap();

        assert!(store.read_document("decisions/linked.md").is_err());
        assert!(
            store
                .write_document("decisions/linked.md", "overwrite")
                .is_err()
        );
        assert_eq!(fs::read_to_string(outside_document).unwrap(), "private");
    }

    #[cfg(unix)]
    #[test]
    fn every_connection_revalidates_the_database_file() {
        use std::os::unix::fs::symlink;

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        fs::remove_file(store.database_path()).unwrap();
        let outside_database = outside.path().join("outside.sqlite3");
        fs::write(&outside_database, "not a database").unwrap();
        symlink(&outside_database, store.database_path()).unwrap();

        assert!(store.list_tasks().is_err());
        assert_eq!(
            fs::read_to_string(outside_database).unwrap(),
            "not a database"
        );
    }

    #[cfg(unix)]
    #[test]
    fn connection_rejects_preplaced_sqlite_sidecar_symlink() {
        use std::os::unix::fs::symlink;

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let outside_journal = outside.path().join("outside-journal");
        fs::write(&outside_journal, "do not touch").unwrap();
        let journal = store.ai_root().join("index/state.sqlite3-journal");
        symlink(&outside_journal, journal).unwrap();

        assert!(store.list_tasks().is_err());
        assert_eq!(fs::read_to_string(outside_journal).unwrap(), "do not touch");
    }

    #[cfg(unix)]
    #[test]
    fn committed_sqlite_mutation_survives_projection_repair_failure() {
        use std::os::unix::fs::symlink;

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let store = MemoryStore::open(project.path()).unwrap();
        let board = store.ai_root().join("tasks/current.md");
        fs::remove_file(&board).unwrap();
        let outside_board = outside.path().join("outside.md");
        fs::write(&outside_board, "do not overwrite").unwrap();
        symlink(&outside_board, &board).unwrap();

        let task = sample_task();
        store.save_task(&task, "task.created").unwrap();

        assert_eq!(store.task(&task.id).unwrap().title, task.title);
        assert_eq!(
            fs::read_to_string(outside_board).unwrap(),
            "do not overwrite"
        );
    }
}
