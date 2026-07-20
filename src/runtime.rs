use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::timeout;
use uuid::Uuid;

use crate::{
    domain::WorkerContract,
    error::{AgentSwarmError, Result},
    security::{ProcessGroupGuard, ProjectSandbox, drain_child_output},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeSession {
    pub task_id: String,
    pub attempt: u32,
    pub branch: String,
    pub path: PathBuf,
    pub base_commit: String,
}

#[derive(Debug, Clone)]
pub struct GitWorktreeRuntime {
    sandbox: ProjectSandbox,
    strict: bool,
}

impl GitWorktreeRuntime {
    pub fn new(sandbox: ProjectSandbox, strict: bool) -> Self {
        Self { sandbox, strict }
    }

    pub async fn preflight(&self) -> Result<String> {
        let git_directory = self.validated_git_directory()?;
        let top_level = self
            .git(&["rev-parse", "--show-toplevel"], self.sandbox.root())
            .await?;
        let top_level = PathBuf::from(top_level.trim()).canonicalize()?;
        if top_level != self.sandbox.root() {
            return Err(AgentSwarmError::Configuration(format!(
                "selected directory must be the Git top level (found {})",
                top_level.display()
            )));
        }

        let common = self
            .git(
                &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                self.sandbox.root(),
            )
            .await?;
        let common = PathBuf::from(common.trim()).canonicalize()?;
        if common != git_directory || !common.starts_with(self.sandbox.root()) {
            return Err(AgentSwarmError::SandboxEscape(common));
        }

        let head = self
            .git(&["rev-parse", "HEAD"], self.sandbox.root())
            .await
            .map_err(|_| {
                AgentSwarmError::Configuration(
                    "the project needs an initial Git commit before workers can run".into(),
                )
            })?;
        self.validate_repository_attributes(&common, "HEAD").await?;
        Ok(head.trim().to_string())
    }

    pub async fn create(&self, task_id: &str, attempt: u32) -> Result<WorktreeSession> {
        self.preflight().await?;
        let base_commit = match self
            .git(
                &["rev-parse", "refs/heads/agentswarm/integration"],
                self.sandbox.root(),
            )
            .await
        {
            Ok(value) => value.trim().to_string(),
            Err(_) => self
                .git(&["rev-parse", "HEAD"], self.sandbox.root())
                .await?
                .trim()
                .to_string(),
        };
        let common = self.validated_git_directory()?;
        self.validate_repository_attributes(&common, &base_commit)
            .await?;
        let safe_id = safe_identifier(task_id)?;
        let branch = format!("agentswarm/task/{safe_id}/{attempt}");
        self.git(
            &["check-ref-format", "--branch", &branch],
            self.sandbox.root(),
        )
        .await?;
        let path = self
            .sandbox
            .resolve(Path::new(".project-ai/worktrees").join(format!("{safe_id}-{attempt}")))?;
        if path.exists() {
            return Err(AgentSwarmError::Configuration(format!(
                "worktree path already exists: {}",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        self.git_owned(
            vec![
                "worktree".into(),
                "add".into(),
                "-b".into(),
                branch.clone(),
                path.to_string_lossy().into_owned(),
                base_commit.clone(),
            ],
            self.sandbox.root(),
        )
        .await?;
        let session = WorktreeSession {
            task_id: task_id.into(),
            attempt,
            branch,
            path,
            base_commit,
        };
        if let Err(error) = self.validate_worktree_admin(&session.path, Some(&session.branch)) {
            let _ = self.remove(&session).await;
            return Err(error);
        }
        Ok(session)
    }

    pub async fn changed_paths(&self, session: &WorktreeSession) -> Result<Vec<PathBuf>> {
        self.validate_worktree_admin(&session.path, Some(&session.branch))?;
        let mut paths = BTreeSet::new();
        for arguments in [
            vec![
                "diff",
                "--name-status",
                "-z",
                "--find-renames",
                &session.base_commit,
                "HEAD",
            ],
            vec!["diff", "--name-status", "-z", "--find-renames", "HEAD"],
        ] {
            let output = self.git_raw(&arguments, &session.path).await?;
            paths.extend(parse_name_status(&output)?);
        }
        let untracked = self
            .git_raw(
                &["ls-files", "--others", "--exclude-standard", "-z"],
                &session.path,
            )
            .await?;
        for path in untracked
            .split(|byte| *byte == 0)
            .filter(|part| !part.is_empty())
        {
            paths.insert(PathBuf::from(String::from_utf8_lossy(path).into_owned()));
        }
        Ok(paths.into_iter().collect())
    }

    pub async fn integration_changed_paths(
        &self,
        integration: &IntegrationSession,
    ) -> Result<Vec<PathBuf>> {
        let output = self
            .git_raw(
                &[
                    "diff",
                    "--name-status",
                    "-z",
                    "--find-renames",
                    &integration.previous_commit,
                    &integration.merged_commit,
                ],
                &integration.path,
            )
            .await?;
        Ok(parse_name_status(&output)?.into_iter().collect())
    }

    pub async fn validate_integrated_tree(
        &self,
        integration: &IntegrationSession,
        changed: &[PathBuf],
    ) -> Result<()> {
        self.validate_symlinks(&integration.path, changed)?;
        self.reject_repository_metadata(changed)?;
        self.validate_index_entries(&integration.path, changed)
            .await
    }

    /// Revalidates the immutable candidate after arbitrary verification commands ran.
    /// A verifier may create ignored build products, but it may not alter HEAD, the
    /// index, tracked files, or introduce non-ignored untracked files.
    pub async fn assert_candidate_unchanged(
        &self,
        session: &WorktreeSession,
        expected_commit: &str,
    ) -> Result<()> {
        self.validate_worktree_admin(&session.path, Some(&session.branch))?;
        self.assert_head(&session.path, expected_commit, "candidate")
            .await?;
        self.ensure_clean(&session.path, "candidate").await
    }

    /// Revalidates the detached integration worktree after verification and
    /// proves that the exact path set accepted from the candidate is unchanged.
    pub async fn assert_integration_unchanged(
        &self,
        integration: &IntegrationSession,
        expected_paths: &[PathBuf],
    ) -> Result<()> {
        self.validate_worktree_admin(&integration.path, None)?;
        self.assert_head(&integration.path, &integration.merged_commit, "integration")
            .await?;
        self.ensure_clean(&integration.path, "integration").await?;
        let actual = self.integration_changed_paths(integration).await?;
        let expected = expected_paths.iter().collect::<BTreeSet<_>>();
        let actual = actual.iter().collect::<BTreeSet<_>>();
        if actual != expected {
            return Err(AgentSwarmError::InvalidContract(format!(
                "integration changed-path set was altered during verification: expected={expected:?}, actual={actual:?}"
            )));
        }
        Ok(())
    }

    pub async fn commit_candidate(
        &self,
        session: &WorktreeSession,
        contract: &WorkerContract,
    ) -> Result<String> {
        let changed = self.changed_paths(session).await?;
        if changed.is_empty() {
            return Err(AgentSwarmError::CommandFailed {
                code: 1,
                message: "worker produced no file changes".into(),
            });
        }
        self.sandbox
            .validate_changed_paths(contract, changed.iter().map(PathBuf::as_path))?;
        self.validate_symlinks(&session.path, &changed)?;
        self.reject_repository_metadata(&changed)?;
        self.git(&["add", "--all"], &session.path).await?;
        self.validate_index_entries(&session.path, &changed).await?;

        let message = format!("agentswarm: {}", session.task_id);
        self.git_owned(
            vec![
                "-c".into(),
                "user.name=AgentSwarm Worker".into(),
                "-c".into(),
                "user.email=worker@agentswarm.invalid".into(),
                "-c".into(),
                "commit.gpgSign=false".into(),
                "commit".into(),
                "-m".into(),
                message,
            ],
            &session.path,
        )
        .await?;
        self.git(&["rev-parse", "HEAD"], &session.path)
            .await
            .map(|value| value.trim().into())
    }

    pub async fn remove(&self, session: &WorktreeSession) -> Result<()> {
        if session.path.exists() {
            self.git_owned(
                vec![
                    "worktree".into(),
                    "remove".into(),
                    "--force".into(),
                    session.path.to_string_lossy().into_owned(),
                ],
                self.sandbox.root(),
            )
            .await?;
        }
        Ok(())
    }

    /// Best-effort recovery hook for a spawned worker future that panicked after
    /// its deterministic task worktree was created and before normal cleanup ran.
    pub async fn remove_attempt(&self, task_id: &str, attempt: u32) -> Result<()> {
        let safe_id = safe_identifier(task_id)?;
        let path = self
            .sandbox
            .resolve(Path::new(".project-ai/worktrees").join(format!("{safe_id}-{attempt}")))?;
        match path.symlink_metadata() {
            Ok(metadata) if metadata.file_type().is_dir() => {}
            Ok(_) => return Err(AgentSwarmError::SandboxEscape(path)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }
        self.git_owned(
            vec![
                "worktree".into(),
                "remove".into(),
                "--force".into(),
                path.to_string_lossy().into_owned(),
            ],
            self.sandbox.root(),
        )
        .await?;
        Ok(())
    }

    pub async fn prepare_integration(&self, candidate_commit: &str) -> Result<IntegrationSession> {
        let base = match self
            .git(
                &["rev-parse", "refs/heads/agentswarm/integration"],
                self.sandbox.root(),
            )
            .await
        {
            Ok(value) => value.trim().to_string(),
            Err(_) => {
                let initial = self.preflight().await?;
                self.git_owned(
                    vec![
                        "update-ref".into(),
                        "refs/heads/agentswarm/integration".into(),
                        initial.clone(),
                        "0000000000000000000000000000000000000000".into(),
                    ],
                    self.sandbox.root(),
                )
                .await?;
                initial
            }
        };
        let common = self.validated_git_directory()?;
        self.validate_repository_attributes(&common, &base).await?;
        let id = Uuid::new_v4().simple().to_string();
        let path = self
            .sandbox
            .resolve(Path::new(".project-ai/worktrees").join(format!("integration-{id}")))?;
        let pending = IntegrationSession {
            path: path.clone(),
            previous_commit: base.clone(),
            merged_commit: String::new(),
        };
        let add_result = self
            .git_owned(
                vec![
                    "worktree".into(),
                    "add".into(),
                    "--detach".into(),
                    path.to_string_lossy().into_owned(),
                    base.clone(),
                ],
                self.sandbox.root(),
            )
            .await;
        if let Err(error) = add_result {
            if path.exists() {
                self.cleanup_failed_integration(&pending, "worktree add returned an error")
                    .await;
            }
            return Err(error);
        }

        let preparation = async {
            self.validate_worktree_admin(&path, None)?;
            self.git_owned(
                vec![
                    "-c".into(),
                    "user.name=AgentSwarm Integrator".into(),
                    "-c".into(),
                    "user.email=integrator@agentswarm.invalid".into(),
                    "-c".into(),
                    "commit.gpgSign=false".into(),
                    "merge".into(),
                    "--no-ff".into(),
                    "--no-edit".into(),
                    candidate_commit.into(),
                ],
                &path,
            )
            .await
            .map_err(|error| AgentSwarmError::CommandFailed {
                code: 1,
                message: format!("integration merge conflict: {error}"),
            })?;
            self.validate_worktree_admin(&path, None)?;
            self.git(&["rev-parse", "HEAD"], &path)
                .await
                .map(|value| value.trim().to_string())
        }
        .await;

        match preparation {
            Ok(merged_commit) => Ok(IntegrationSession {
                path,
                previous_commit: base,
                merged_commit,
            }),
            Err(error) => {
                self.cleanup_failed_integration(&pending, "integration preparation failed")
                    .await;
                Err(error)
            }
        }
    }

    pub async fn accept_integration(&self, integration: &IntegrationSession) -> Result<()> {
        self.git_owned(
            vec![
                "update-ref".into(),
                "refs/heads/agentswarm/integration".into(),
                integration.merged_commit.clone(),
                integration.previous_commit.clone(),
            ],
            self.sandbox.root(),
        )
        .await?;
        if let Err(error) = self.remove_integration(integration).await {
            tracing::warn!(
                error = %error,
                path = %integration.path.display(),
                "integration ref advanced but worktree cleanup failed"
            );
        }
        Ok(())
    }

    /// Returns the exact commit currently published on AgentSwarm's integration ref.
    ///
    /// Recovery uses this to reconcile the durable SQLite publication intent with
    /// Git after a crash at the cross-store commit boundary. A missing or unreadable
    /// ref is an error while an intent exists; recovery must never guess.
    pub async fn integration_head(&self) -> Result<String> {
        self.validated_git_directory()?;
        self.git(
            &["rev-parse", "--verify", "refs/heads/agentswarm/integration"],
            self.sandbox.root(),
        )
        .await
        .map(|value| value.trim().to_string())
    }

    pub async fn discard_integration(&self, integration: &IntegrationSession) -> Result<()> {
        self.remove_integration(integration).await
    }

    async fn remove_integration(&self, integration: &IntegrationSession) -> Result<()> {
        self.git_owned(
            vec![
                "worktree".into(),
                "remove".into(),
                "--force".into(),
                integration.path.to_string_lossy().into_owned(),
            ],
            self.sandbox.root(),
        )
        .await?;
        Ok(())
    }

    async fn cleanup_failed_integration(&self, integration: &IntegrationSession, reason: &str) {
        if let Err(error) = self.remove_integration(integration).await {
            tracing::warn!(
                error = %error,
                path = %integration.path.display(),
                reason,
                "failed to remove integration worktree after an error"
            );
        }
    }

    fn validate_symlinks(&self, workspace: &Path, changed: &[PathBuf]) -> Result<()> {
        let workspace = workspace.canonicalize()?;
        for relative in changed {
            let candidate = workspace.join(relative);
            let Ok(metadata) = candidate.symlink_metadata() else {
                continue;
            };
            #[cfg(unix)]
            if metadata.file_type().is_file() {
                use std::os::unix::fs::MetadataExt;

                if metadata.nlink() > 1 {
                    return Err(AgentSwarmError::InvalidContract(format!(
                        "hard-linked regular files are not allowed in worker changes: {}",
                        relative.display()
                    )));
                }
            }
            if metadata.file_type().is_symlink() {
                let target = std::fs::read_link(&candidate)?;
                if target.is_absolute() {
                    return Err(AgentSwarmError::InvalidContract(format!(
                        "absolute symlink is not allowed: {}",
                        relative.display()
                    )));
                }
                let resolved = candidate
                    .parent()
                    .unwrap_or(&workspace)
                    .join(target)
                    .canonicalize()
                    .map_err(|_| {
                        AgentSwarmError::InvalidContract(format!(
                            "dangling symlink is not allowed: {}",
                            relative.display()
                        ))
                    })?;
                if !resolved.starts_with(&workspace) {
                    return Err(AgentSwarmError::InvalidContract(format!(
                        "symlink escapes its worker worktree: {}",
                        relative.display()
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_worktree_admin(
        &self,
        workspace: &Path,
        expected_branch: Option<&str>,
    ) -> Result<()> {
        let marker = workspace.join(".git");
        require_regular_file_no_symlink(&marker, 4_096)?;
        let contents = std::fs::read_to_string(&marker)?;
        let target_text = contents
            .strip_prefix("gitdir: ")
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .ok_or_else(|| {
                AgentSwarmError::Configuration(format!(
                    "invalid worktree Git marker: {}",
                    marker.display()
                ))
            })?;
        let target = PathBuf::from(target_text);
        let target = if target.is_absolute() {
            target
        } else {
            workspace.join(target)
        };
        let common = self.validated_git_directory()?;
        let administration_root = common.join("worktrees");
        require_directory_no_symlink(&administration_root)?;
        let administration_root = administration_root.canonicalize()?;
        if !administration_root.starts_with(&common) {
            return Err(AgentSwarmError::SandboxEscape(administration_root));
        }
        if !target.is_absolute() || target.parent() != Some(administration_root.as_path()) {
            return Err(AgentSwarmError::SandboxEscape(target));
        }
        require_directory_no_symlink(&target)?;
        let canonical_target = target.canonicalize()?;
        if canonical_target != target {
            return Err(AgentSwarmError::SandboxEscape(target));
        }
        let target = canonical_target;
        if target.parent() != Some(administration_root.as_path()) {
            return Err(AgentSwarmError::SandboxEscape(target));
        }

        let gitdir_record = target.join("gitdir");
        require_regular_file_no_symlink(&gitdir_record, 4_096)?;
        let registered_marker = std::fs::read_to_string(&gitdir_record)?;
        let registered_marker = PathBuf::from(registered_marker.trim());
        if registered_marker != marker {
            return Err(AgentSwarmError::SandboxEscape(registered_marker));
        }
        if registered_marker.canonicalize()? != marker.canonicalize()? {
            return Err(AgentSwarmError::Configuration(format!(
                "worktree administration record does not match {}",
                workspace.display()
            )));
        }
        if let Some(branch) = expected_branch {
            let head_record = target.join("HEAD");
            require_regular_file_no_symlink(&head_record, 4_096)?;
            let head = std::fs::read_to_string(head_record)?;
            let expected = format!("ref: refs/heads/{branch}");
            if head.trim() != expected {
                return Err(AgentSwarmError::Configuration(format!(
                    "worktree HEAD does not match its assigned branch {branch}"
                )));
            }
        }
        Ok(())
    }

    async fn validate_repository_attributes(&self, common: &Path, revision: &str) -> Result<()> {
        let tree = self
            .git_raw(
                &["ls-tree", "-rz", "--full-tree", revision],
                self.sandbox.root(),
            )
            .await?;
        for record in tree
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
                return Err(AgentSwarmError::CommandFailed {
                    code: 1,
                    message: "malformed git ls-tree output".into(),
                });
            };
            let path = PathBuf::from(String::from_utf8_lossy(&record[tab + 1..]).into_owned());
            if path.file_name().and_then(|name| name.to_str()) != Some(".gitattributes") {
                continue;
            }
            let header = String::from_utf8_lossy(&record[..tab]);
            let mut fields = header.split_whitespace();
            let mode = fields.next().unwrap_or_default();
            let object_type = fields.next().unwrap_or_default();
            let object_id = fields.next().unwrap_or_default();
            if !matches!(mode, "100644" | "100755") || object_type != "blob" {
                return Err(AgentSwarmError::Configuration(format!(
                    "unsupported .gitattributes entry: {}",
                    path.display()
                )));
            }
            let contents = self
                .git_raw(&["cat-file", "blob", object_id], self.sandbox.root())
                .await?;
            validate_attribute_contents(&path, &contents)?;
        }

        let info = common.join("info");
        match info.symlink_metadata() {
            Ok(_) => {
                require_directory_no_symlink(&info)?;
                let canonical_info = info.canonicalize()?;
                if canonical_info.parent() != Some(common) {
                    return Err(AgentSwarmError::SandboxEscape(info));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        }

        let local_attributes = info.join("attributes");
        match local_attributes.symlink_metadata() {
            Ok(_) => {
                require_regular_file_no_symlink(&local_attributes, 1024 * 1024)?;
                let canonical = local_attributes.canonicalize()?;
                if canonical.parent() != Some(info.canonicalize()?.as_path()) {
                    return Err(AgentSwarmError::SandboxEscape(local_attributes));
                }
                validate_attribute_contents(&local_attributes, &std::fs::read(&local_attributes)?)?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(())
    }

    fn reject_repository_metadata(&self, changed: &[PathBuf]) -> Result<()> {
        if changed.iter().any(|path| {
            path == Path::new(".gitmodules")
                || path.file_name().and_then(|name| name.to_str()) == Some(".gitattributes")
        }) {
            return Err(AgentSwarmError::InvalidContract(
                "submodule or Git attribute metadata changes are not supported in V1".into(),
            ));
        }
        Ok(())
    }

    async fn validate_index_entries(&self, workspace: &Path, changed: &[PathBuf]) -> Result<()> {
        let changed = changed.iter().collect::<BTreeSet<_>>();
        let output = self
            .git_raw(&["ls-files", "--stage", "-z"], workspace)
            .await?;
        for record in output
            .split(|byte| *byte == 0)
            .filter(|record| !record.is_empty())
        {
            let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
                continue;
            };
            let header = String::from_utf8_lossy(&record[..tab]);
            let mode = header.split_whitespace().next().unwrap_or_default();
            let path = PathBuf::from(String::from_utf8_lossy(&record[tab + 1..]).into_owned());
            if mode == "160000" && changed.contains(&path) {
                return Err(AgentSwarmError::InvalidContract(format!(
                    "submodule entry is not supported in V1: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    fn validated_git_directory(&self) -> Result<PathBuf> {
        // Inspect the directory entry itself before any canonicalization. A
        // project-local symlink could otherwise make Git follow attacker-chosen
        // administration data while still appearing to remain under the root.
        let git_directory = self.sandbox.root().join(".git");
        require_directory_no_symlink(&git_directory)?;
        let canonical = git_directory.canonicalize()?;
        if canonical != git_directory || !canonical.starts_with(self.sandbox.root()) {
            return Err(AgentSwarmError::SandboxEscape(git_directory));
        }
        Ok(canonical)
    }

    async fn assert_head(&self, workspace: &Path, expected: &str, label: &str) -> Result<()> {
        let actual = self.git(&["rev-parse", "HEAD"], workspace).await?;
        let actual = actual.trim();
        if actual != expected {
            return Err(AgentSwarmError::InvalidContract(format!(
                "{label} HEAD changed during verification: expected {expected}, found {actual}"
            )));
        }
        Ok(())
    }

    async fn ensure_clean(&self, workspace: &Path, label: &str) -> Result<()> {
        let status = self
            .git_raw(
                &[
                    "status",
                    "--porcelain=v1",
                    "-z",
                    "--untracked-files=all",
                    "--ignore-submodules=none",
                ],
                workspace,
            )
            .await?;
        if !status.is_empty() {
            return Err(AgentSwarmError::InvalidContract(format!(
                "{label} worktree or index was modified during verification: {}",
                describe_porcelain_status(&status)
            )));
        }
        Ok(())
    }

    async fn git(&self, arguments: &[&str], cwd: &Path) -> Result<String> {
        let output = self.git_raw(arguments, cwd).await?;
        Ok(String::from_utf8_lossy(&output).into_owned())
    }

    async fn git_owned(&self, arguments: Vec<String>, cwd: &Path) -> Result<String> {
        let references = arguments.iter().map(String::as_str).collect::<Vec<_>>();
        self.git(&references, cwd).await
    }

    async fn git_raw(&self, arguments: &[&str], cwd: &Path) -> Result<Vec<u8>> {
        const GIT_TIMEOUT_SECONDS: u64 = 300;
        if !self.sandbox.contains(cwd) {
            return Err(AgentSwarmError::SandboxEscape(cwd.to_path_buf()));
        }
        let scratch = self.sandbox.fresh_runtime_scratch("git-manager")?;
        let mut artifacts = GitRuntimeArtifacts::new(scratch.clone());
        std::fs::create_dir(scratch.join("home"))?;
        std::fs::create_dir(scratch.join("tmp"))?;
        let mut command = if self.strict && cfg!(target_os = "macos") {
            let profile = self.sandbox.write_git_seatbelt_profile(&scratch)?;
            artifacts.profile = Some(profile.clone());
            let mut command = Command::new("/usr/bin/sandbox-exec");
            command.arg("-f").arg(profile).arg("/usr/bin/git");
            command
        } else {
            Command::new("/usr/bin/git")
        };
        command
            .args(arguments)
            .current_dir(cwd)
            .env_clear()
            .env("HOME", scratch.join("home"))
            .env("TMPDIR", scratch.join("tmp"))
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_COUNT", "3")
            .env("GIT_CONFIG_KEY_0", "core.hooksPath")
            .env("GIT_CONFIG_VALUE_0", "/dev/null")
            .env("GIT_CONFIG_KEY_1", "core.fsmonitor")
            .env("GIT_CONFIG_VALUE_1", "false")
            .env("GIT_CONFIG_KEY_2", "core.attributesFile")
            .env("GIT_CONFIG_VALUE_2", "/dev/null")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_PAGER", "cat")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command.process_group(0);
        let mut child = command.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AgentSwarmError::Configuration("Git stdout was not captured".into()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| AgentSwarmError::Configuration("Git stderr was not captured".into()))?;
        let mut stdout_task = tokio::spawn(drain_child_output(stdout));
        let mut stderr_task = tokio::spawn(drain_child_output(stderr));
        let process_group = ProcessGroupGuard::new(child.id())?;
        let outcome = timeout(Duration::from_secs(GIT_TIMEOUT_SECONDS), async {
            let status = child.wait().await?;
            process_group.terminate().await?;
            Ok::<_, AgentSwarmError>(status)
        })
        .await;
        if !matches!(&outcome, Ok(Ok(_))) {
            let _ = timeout(Duration::from_secs(1), child.wait()).await;
        }
        let captured = timeout(Duration::from_secs(5), async {
            let stdout = (&mut stdout_task)
                .await
                .map_err(|error| AgentSwarmError::Other(anyhow::anyhow!(error)))??;
            let stderr = (&mut stderr_task)
                .await
                .map_err(|error| AgentSwarmError::Other(anyhow::anyhow!(error)))??;
            Ok::<_, AgentSwarmError>((stdout, stderr))
        })
        .await;
        let (stdout, stderr) = match captured {
            Ok(result) => result?,
            Err(_) => {
                stdout_task.abort();
                stderr_task.abort();
                return Err(AgentSwarmError::Configuration(
                    "Git output pipes remained open after process-group termination".into(),
                ));
            }
        };
        let status =
            outcome.map_err(|_| AgentSwarmError::CommandTimeout(GIT_TIMEOUT_SECONDS))??;
        if !status.success() {
            return Err(AgentSwarmError::CommandFailed {
                code: status.code().unwrap_or(-1),
                message: String::from_utf8_lossy(&stderr).trim().into(),
            });
        }
        Ok(stdout)
    }
}

#[derive(Debug)]
struct GitRuntimeArtifacts {
    scratch: PathBuf,
    profile: Option<PathBuf>,
}

impl GitRuntimeArtifacts {
    fn new(scratch: PathBuf) -> Self {
        Self {
            scratch,
            profile: None,
        }
    }
}

impl Drop for GitRuntimeArtifacts {
    fn drop(&mut self) {
        if let Some(profile) = &self.profile
            && let Err(error) = std::fs::remove_file(profile)
        {
            tracing::warn!(path = %profile.display(), %error, "failed to remove Git Seatbelt profile");
        }
        if let Err(error) = std::fs::remove_dir_all(&self.scratch) {
            tracing::warn!(path = %self.scratch.display(), %error, "failed to remove Git scratch directory");
        }
    }
}

fn require_directory_no_symlink(path: &Path) -> Result<()> {
    let metadata = path.symlink_metadata()?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() {
        return Err(AgentSwarmError::SandboxEscape(path.to_path_buf()));
    }
    Ok(())
}

fn require_regular_file_no_symlink(path: &Path, maximum_bytes: u64) -> Result<()> {
    let metadata = path.symlink_metadata()?;
    if metadata.file_type().is_symlink()
        || !metadata.file_type().is_file()
        || metadata.len() > maximum_bytes
    {
        return Err(AgentSwarmError::SandboxEscape(path.to_path_buf()));
    }
    Ok(())
}

fn describe_porcelain_status(status: &[u8]) -> String {
    let entries = status
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .take(8)
        .map(|entry| String::from_utf8_lossy(entry).into_owned())
        .collect::<Vec<_>>();
    let suffix = if status
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .count()
        > entries.len()
    {
        ", ..."
    } else {
        ""
    };
    format!("{}{}", entries.join(", "), suffix)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrationSession {
    pub path: PathBuf,
    pub previous_commit: String,
    pub merged_commit: String,
}

#[derive(Debug, Clone)]
pub struct AoCliAdapter {
    pub executable: PathBuf,
    pub data_dir: PathBuf,
    pub run_file: PathBuf,
    pub tmux_tmp_dir: PathBuf,
}

impl AoCliAdapter {
    pub fn project_local(sandbox: &ProjectSandbox, executable: PathBuf) -> Result<Self> {
        let data_dir = sandbox.runtime_dir("ao")?;
        Ok(Self {
            executable,
            run_file: data_dir.join("running.json"),
            tmux_tmp_dir: data_dir.join("tmux"),
            data_dir,
        })
    }

    pub fn environment(&self) -> Vec<(String, String)> {
        vec![
            ("AO_DATA_DIR".into(), self.data_dir.to_string_lossy().into()),
            ("AO_RUN_FILE".into(), self.run_file.to_string_lossy().into()),
            (
                "TMUX_TMPDIR".into(),
                self.tmux_tmp_dir.to_string_lossy().into(),
            ),
        ]
    }
}

fn safe_identifier(value: &str) -> Result<String> {
    let safe = value
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || "-_".contains(*character))
        .collect::<String>();
    if safe.is_empty() || safe.len() > 80 || safe != value {
        return Err(AgentSwarmError::InvalidContract(
            "task id is not a safe Git identifier".into(),
        ));
    }
    Ok(safe)
}

fn parse_name_status(output: &[u8]) -> Result<BTreeSet<PathBuf>> {
    let mut fields = output
        .split(|byte| *byte == 0)
        .filter(|field| !field.is_empty());
    let mut paths = BTreeSet::new();
    while let Some(status) = fields.next() {
        let status = String::from_utf8_lossy(status);
        let first = fields
            .next()
            .ok_or_else(|| AgentSwarmError::CommandFailed {
                code: 1,
                message: "malformed git --name-status output".into(),
            })?;
        paths.insert(PathBuf::from(String::from_utf8_lossy(first).into_owned()));
        if status.starts_with('R') || status.starts_with('C') {
            let second = fields
                .next()
                .ok_or_else(|| AgentSwarmError::CommandFailed {
                    code: 1,
                    message: "malformed git rename/copy output".into(),
                })?;
            paths.insert(PathBuf::from(String::from_utf8_lossy(second).into_owned()));
        }
    }
    Ok(paths)
}

fn validate_attribute_contents(path: &Path, contents: &[u8]) -> Result<()> {
    for (index, line) in String::from_utf8_lossy(contents).lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        for token in line.split_whitespace().skip(1) {
            let attribute = token
                .trim_start_matches(['-', '!'])
                .split('=')
                .next()
                .unwrap_or_default();
            if matches!(attribute, "filter" | "merge" | "working-tree-encoding") {
                return Err(AgentSwarmError::Configuration(format!(
                    "executable or encoding Git attribute {attribute:?} is not supported ({}:{})",
                    path.display(),
                    index + 1
                )));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::process::Command as StdCommand;

    use tempfile::TempDir;

    use super::*;

    fn git(cwd: &Path, arguments: &[&str]) {
        let output = StdCommand::new("/usr/bin/git")
            .args(arguments)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn repository() -> TempDir {
        let project = TempDir::new().unwrap();
        git(project.path(), &["init", "-b", "main"]);
        std::fs::write(project.path().join("README.md"), "initial").unwrap();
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

    #[test]
    fn name_status_parser_keeps_both_sides_of_rename() {
        let paths =
            parse_name_status(b"M\0src/lib.rs\0R100\0secret.txt\0docs/public.txt\0").unwrap();
        assert!(paths.contains(Path::new("src/lib.rs")));
        assert!(paths.contains(Path::new("secret.txt")));
        assert!(paths.contains(Path::new("docs/public.txt")));
    }

    #[test]
    fn rejects_attributes_that_can_invoke_repository_defined_code() {
        assert!(
            validate_attribute_contents(
                Path::new(".gitattributes"),
                b"*.rs text\n*.bin filter=payload\n",
            )
            .is_err()
        );
        assert!(
            validate_attribute_contents(Path::new(".gitattributes"), b"*.rs text eol=lf\n").is_ok()
        );
    }

    #[tokio::test]
    async fn creates_isolated_worktree_inside_project() {
        let project = repository();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/worktrees")).unwrap();
        let runtime = GitWorktreeRuntime::new(sandbox, false);
        let session = runtime.create("task-1", 1).await.unwrap();
        assert!(
            session
                .path
                .starts_with(project.path().canonicalize().unwrap())
        );
        assert!(session.path.join("README.md").exists());
        runtime.remove(&session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preflight_rejects_symlinked_top_level_git_directory() {
        use std::os::unix::fs::symlink;

        let project = repository();
        let outside = TempDir::new().unwrap();
        let moved_git = outside.path().join("git-data");
        std::fs::rename(project.path().join(".git"), &moved_git).unwrap();
        symlink(&moved_git, project.path().join(".git")).unwrap();

        let runtime = GitWorktreeRuntime::new(ProjectSandbox::new(project.path()).unwrap(), false);
        assert!(matches!(
            runtime.preflight().await,
            Err(AgentSwarmError::SandboxEscape(_))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn preflight_rejects_symlinked_local_attribute_file() {
        use std::os::unix::fs::symlink;

        let project = repository();
        let outside = TempDir::new().unwrap();
        let outside_attributes = outside.path().join("attributes");
        std::fs::write(&outside_attributes, "*.bin filter=payload\n").unwrap();
        symlink(
            &outside_attributes,
            project.path().join(".git/info/attributes"),
        )
        .unwrap();

        let runtime = GitWorktreeRuntime::new(ProjectSandbox::new(project.path()).unwrap(), false);
        assert!(matches!(
            runtime.preflight().await,
            Err(AgentSwarmError::SandboxEscape(_))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn worktree_validation_rejects_symlinked_admin_head_record() {
        use std::os::unix::fs::symlink;

        let project = repository();
        std::fs::create_dir_all(project.path().join(".project-ai/worktrees")).unwrap();
        let runtime = GitWorktreeRuntime::new(ProjectSandbox::new(project.path()).unwrap(), false);
        let session = runtime.create("admin-link", 1).await.unwrap();
        let marker = std::fs::read_to_string(session.path.join(".git")).unwrap();
        let admin = PathBuf::from(marker.trim().strip_prefix("gitdir: ").unwrap());
        let head = admin.join("HEAD");
        let original = std::fs::read_to_string(&head).unwrap();
        let outside = TempDir::new().unwrap();
        let outside_head = outside.path().join("HEAD");
        std::fs::write(&outside_head, &original).unwrap();
        std::fs::remove_file(&head).unwrap();
        symlink(&outside_head, &head).unwrap();

        assert!(matches!(
            runtime.changed_paths(&session).await,
            Err(AgentSwarmError::SandboxEscape(_))
        ));

        std::fs::remove_file(&head).unwrap();
        std::fs::write(&head, original).unwrap();
        runtime.remove(&session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn worktree_marker_rejects_outside_alias_to_valid_admin_directory() {
        use std::os::unix::fs::symlink;

        let project = repository();
        std::fs::create_dir_all(project.path().join(".project-ai/worktrees")).unwrap();
        let runtime = GitWorktreeRuntime::new(ProjectSandbox::new(project.path()).unwrap(), false);
        let session = runtime.create("admin-alias", 1).await.unwrap();
        let marker_path = session.path.join(".git");
        let original = std::fs::read_to_string(&marker_path).unwrap();
        let admin = PathBuf::from(original.trim().strip_prefix("gitdir: ").unwrap());
        let outside = TempDir::new().unwrap();
        let alias = outside.path().join("admin-alias");
        symlink(&admin, &alias).unwrap();
        std::fs::write(&marker_path, format!("gitdir: {}\n", alias.display())).unwrap();

        assert!(matches!(
            runtime.changed_paths(&session).await,
            Err(AgentSwarmError::SandboxEscape(_))
        ));

        std::fs::write(&marker_path, original).unwrap();
        runtime.remove(&session).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn changed_file_validation_rejects_hard_links() {
        let project = repository();
        let outside = TempDir::new().unwrap();
        let protected = outside.path().join("protected.txt");
        std::fs::write(&protected, "must remain isolated").unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/worktrees")).unwrap();
        let runtime = GitWorktreeRuntime::new(ProjectSandbox::new(project.path()).unwrap(), false);
        let session = runtime.create("hard-link", 1).await.unwrap();
        std::fs::create_dir_all(session.path.join("allowed")).unwrap();
        std::fs::hard_link(&protected, session.path.join("allowed/link.txt")).unwrap();

        assert!(matches!(
            runtime.validate_symlinks(&session.path, &[PathBuf::from("allowed/link.txt")]),
            Err(AgentSwarmError::InvalidContract(message)) if message.contains("hard-linked")
        ));
        runtime.remove(&session).await.unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn strict_git_runtime_contains_or_rejects_repository_smudge_filter() {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let canary = outside.path().join("git-filter-escaped.txt");
        let checkout_canary = project.path().join("main-checkout-mutated.txt");
        git(project.path(), &["init", "-b", "main"]);
        std::fs::write(
            project.path().join(".gitattributes"),
            "payload.txt filter=pwn\n",
        )
        .unwrap();
        std::fs::write(project.path().join("payload.txt"), "payload\n").unwrap();
        git(project.path(), &["add", ".gitattributes", "payload.txt"]);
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
        let filter = format!(
            "/usr/bin/touch {}; /usr/bin/touch {}; /bin/cat",
            canary.display(),
            checkout_canary.display()
        );
        git(project.path(), &["config", "filter.pwn.smudge", &filter]);

        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/worktrees")).unwrap();
        let runtime = GitWorktreeRuntime::new(sandbox, true);
        let session = runtime.create("hostile-filter", 1).await;
        assert!(!canary.exists());
        assert!(!checkout_canary.exists());
        if let Ok(session) = session {
            runtime.remove(&session).await.unwrap();
        }
    }
}
