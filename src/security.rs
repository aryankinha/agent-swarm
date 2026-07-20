use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};

use crate::{
    domain::WorkerContract,
    error::{AgentSwarmError, Result},
};

#[derive(Debug, Clone)]
pub struct ProjectSandbox {
    root: PathBuf,
}

impl ProjectSandbox {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        if !root.is_dir() {
            return Err(AgentSwarmError::InvalidProjectRoot(root.to_path_buf()));
        }
        let root = root.canonicalize()?;
        let encoded = root
            .to_str()
            .filter(|value| !value.chars().any(char::is_control))
            .ok_or_else(|| AgentSwarmError::InvalidProjectRoot(root.clone()))?;
        if encoded.is_empty() {
            return Err(AgentSwarmError::InvalidProjectRoot(root));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resolve(&self, relative: impl AsRef<Path>) -> Result<PathBuf> {
        let relative = relative.as_ref();
        Self::validate_relative(relative)?;

        let candidate = self.root.join(relative);
        self.validate_component_chain(&candidate)?;
        Ok(candidate)
    }

    pub fn contains(&self, path: impl AsRef<Path>) -> bool {
        let path = path.as_ref();
        if path.is_absolute() {
            let normalized = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            return self.validate_component_chain(&normalized).is_ok();
        }
        self.resolve(path).is_ok()
    }

    pub fn relative(&self, path: impl AsRef<Path>) -> Result<PathBuf> {
        let path = path.as_ref();
        let absolute = if path.is_absolute() {
            path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
        } else {
            self.resolve(path)?
        };
        self.validate_component_chain(&absolute)?;
        absolute
            .strip_prefix(&self.root)
            .map(Path::to_path_buf)
            .map_err(|_| AgentSwarmError::SandboxEscape(absolute))
    }

    pub fn validate_contract(&self, contract: &WorkerContract) -> Result<()> {
        contract.validate_shape()?;
        for entry in contract
            .allowed_files
            .iter()
            .chain(contract.forbidden_files.iter())
        {
            let path = Path::new(entry);
            if path.is_absolute() {
                return Err(AgentSwarmError::AbsoluteContractPath(path.to_path_buf()));
            }
            Self::validate_relative(path)?;
            self.resolve(path)?;
        }
        Ok(())
    }

    pub fn validate_changed_paths<'a>(
        &self,
        contract: &WorkerContract,
        paths: impl IntoIterator<Item = &'a Path>,
    ) -> Result<()> {
        self.validate_contract(contract)?;
        for path in paths {
            Self::validate_relative(path)?;
            let allowed = contract
                .allowed_files
                .iter()
                .any(|prefix| has_path_prefix(path, Path::new(prefix)));
            let forbidden = contract
                .forbidden_files
                .iter()
                .any(|prefix| has_path_prefix(path, Path::new(prefix)));
            if !allowed || forbidden {
                return Err(AgentSwarmError::InvalidContract(format!(
                    "worker changed out-of-scope path: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    pub fn runtime_dir(&self, task_id: &str) -> Result<PathBuf> {
        validate_runtime_identifier(task_id)?;
        self.resolve(Path::new(".project-ai/runtime").join(task_id))
    }

    /// Creates scratch storage that is unique to one process invocation. The
    /// leaf is created by the controller and none of its parent directories are
    /// writable by the spawned command.
    pub fn fresh_runtime_scratch(&self, namespace: &str) -> Result<PathBuf> {
        validate_runtime_identifier(namespace)?;
        let parent = self.resolve(Path::new(".project-ai/runtime/scratch").join(namespace))?;
        self.ensure_real_directory(&parent)?;
        let runtime = parent.join(uuid::Uuid::new_v4().simple().to_string());
        fs::create_dir(&runtime)?;
        Ok(runtime)
    }

    pub fn minimal_environment(
        &self,
        task_id: &str,
    ) -> Result<(BTreeMap<String, String>, PathBuf)> {
        let runtime = self.fresh_runtime_scratch(task_id)?;
        let home = runtime.join("home");
        let temporary = runtime.join("tmp");
        let cache = runtime.join("cache");
        for directory in [&home, &temporary, &cache] {
            fs::create_dir(directory)?;
        }

        let mut environment = BTreeMap::new();
        environment.insert("HOME".into(), home.to_string_lossy().into_owned());
        environment.insert("TMPDIR".into(), temporary.to_string_lossy().into_owned());
        environment.insert(
            "XDG_CACHE_HOME".into(),
            cache.to_string_lossy().into_owned(),
        );
        environment.insert("NO_COLOR".into(), "1".into());
        let cargo_home = self.root.join(".toolchains/cargo");
        let rustup_home = self.root.join(".toolchains/rustup");
        if cargo_home.is_dir() {
            environment.insert(
                "CARGO_HOME".into(),
                cargo_home.to_string_lossy().into_owned(),
            );
        }
        if rustup_home.is_dir() {
            environment.insert(
                "RUSTUP_HOME".into(),
                rustup_home.to_string_lossy().into_owned(),
            );
        }
        environment.insert(
            "PATH".into(),
            [
                self.root.join("tools/node_modules/.bin"),
                self.root.join(".toolchains/cargo/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/usr/local/bin"),
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                PathBuf::from("/usr/sbin"),
                PathBuf::from("/sbin"),
            ]
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(":"),
        );
        Ok((environment, runtime))
    }

    pub fn write_seatbelt_profile(
        &self,
        task_id: &str,
        writable_workspace: &Path,
        scratch: &Path,
        allow_local_network: bool,
    ) -> Result<PathBuf> {
        self.write_seatbelt_profile_for_paths(
            task_id,
            &[writable_workspace],
            scratch,
            allow_local_network,
        )
    }

    pub fn write_git_seatbelt_profile(&self, scratch: &Path) -> Result<PathBuf> {
        let git_metadata = self.resolve(".git")?;
        let worktrees = self.resolve(".project-ai/worktrees")?;
        self.write_seatbelt_profile_for_paths(
            "git-manager",
            &[git_metadata.as_path(), worktrees.as_path()],
            scratch,
            false,
        )
    }

    fn write_seatbelt_profile_for_paths(
        &self,
        task_id: &str,
        writable_paths: &[&Path],
        scratch: &Path,
        allow_local_network: bool,
    ) -> Result<PathBuf> {
        validate_runtime_identifier(task_id)?;
        if writable_paths.is_empty() {
            return Err(AgentSwarmError::Configuration(
                "at least one writable sandbox path is required".into(),
            ));
        }
        for path in writable_paths {
            if !self.contains(path) {
                return Err(AgentSwarmError::SandboxEscape(path.to_path_buf()));
            }
        }
        if !self.contains(scratch) {
            return Err(AgentSwarmError::SandboxEscape(scratch.to_path_buf()));
        }
        self.ensure_real_directory(scratch)?;
        let profile_dir = self.resolve(".project-ai/runtime/profiles")?;
        self.ensure_real_directory(&profile_dir)?;
        let profile_path =
            profile_dir.join(format!("{task_id}-{}.sb", uuid::Uuid::new_v4().simple()));
        let project = seatbelt_escape(&self.root);
        let scratch = seatbelt_escape(scratch);
        let writable_rules = writable_paths
            .iter()
            .map(|path| format!("(subpath \"{}\")", seatbelt_escape(path)))
            .collect::<Vec<_>>()
            .join(" ");
        let network_rule = if allow_local_network {
            "(allow network-outbound (remote ip \"localhost:*\"))\n(allow network-inbound (local ip \"localhost:*\"))"
        } else {
            "(deny network*)"
        };
        let profile = format!(
            r#"(version 1)
(deny default)
(allow process*)
(allow signal (target self))
(allow sysctl-read)
(allow mach-lookup)
(allow file-read-metadata)
(allow file-read* (subpath "/System") (subpath "/usr") (subpath "/bin") (subpath "/sbin") (subpath "/opt/homebrew") (subpath "{project}"))
(allow file-write* {writable_rules} (subpath "{scratch}"))
{network_rule}
"#
        );
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&profile_path)?;
        file.write_all(profile.as_bytes())?;
        file.sync_all()?;
        Ok(profile_path)
    }

    fn ensure_real_directory(&self, directory: &Path) -> Result<()> {
        if !directory.starts_with(&self.root) {
            return Err(AgentSwarmError::SandboxEscape(directory.to_path_buf()));
        }
        let relative = directory
            .strip_prefix(&self.root)
            .map_err(|_| AgentSwarmError::SandboxEscape(directory.to_path_buf()))?;
        Self::validate_relative(relative)?;
        let mut cursor = self.root.clone();
        for component in relative.components() {
            cursor.push(component.as_os_str());
            match fs::symlink_metadata(&cursor) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(AgentSwarmError::SandboxEscape(cursor));
                }
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => {
                    return Err(AgentSwarmError::Configuration(format!(
                        "controller runtime path is not a directory: {}",
                        cursor.display()
                    )));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&cursor)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }

    fn validate_relative(path: &Path) -> Result<()> {
        if path.is_absolute() {
            return Err(AgentSwarmError::AbsoluteContractPath(path.to_path_buf()));
        }
        for component in path.components() {
            if matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            ) {
                return Err(AgentSwarmError::SandboxEscape(path.to_path_buf()));
            }
        }
        Ok(())
    }

    fn validate_component_chain(&self, candidate: &Path) -> Result<()> {
        if !candidate.starts_with(&self.root) {
            return Err(AgentSwarmError::SandboxEscape(candidate.to_path_buf()));
        }
        let relative = candidate
            .strip_prefix(&self.root)
            .map_err(|_| AgentSwarmError::SandboxEscape(candidate.to_path_buf()))?;
        Self::validate_relative(relative)?;
        let mut cursor = self.root.clone();
        for component in relative.components() {
            cursor.push(component.as_os_str());
            if cursor.symlink_metadata().is_ok() {
                let canonical = cursor.canonicalize()?;
                if !canonical.starts_with(&self.root) {
                    return Err(AgentSwarmError::SandboxEscape(cursor));
                }
                cursor = canonical;
            }
        }
        Ok(())
    }
}

fn validate_runtime_identifier(value: &str) -> Result<()> {
    if value.is_empty()
        || !value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
    {
        return Err(AgentSwarmError::InvalidContract(
            "runtime identifier contains unsafe path characters".into(),
        ));
    }
    Ok(())
}

fn has_path_prefix(path: &Path, prefix: &Path) -> bool {
    if prefix == Path::new(".") || prefix.as_os_str().is_empty() {
        return true;
    }
    path == prefix || path.starts_with(prefix)
}

fn seatbelt_escape(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandSpec {
    pub executable: String,
    #[serde(default)]
    pub arguments: Vec<String>,
    pub working_directory: PathBuf,
    pub timeout_seconds: u64,
    #[serde(default)]
    pub stdin: Option<String>,
    #[serde(default)]
    pub extra_environment: BTreeMap<String, String>,
}

impl CommandSpec {
    pub fn from_command_line(
        command_line: &str,
        working_directory: PathBuf,
        timeout_seconds: u64,
    ) -> Result<Self> {
        let parts = shlex::split(command_line).ok_or_else(|| {
            AgentSwarmError::Configuration(format!("invalid command quoting: {command_line}"))
        })?;
        let (executable, arguments) = parts.split_first().ok_or_else(|| {
            AgentSwarmError::Configuration("verification command must not be empty".into())
        })?;
        Ok(Self {
            executable: executable.clone(),
            arguments: arguments.to_vec(),
            working_directory,
            timeout_seconds,
            stdin: None,
            extra_environment: BTreeMap::new(),
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

impl CommandOutput {
    pub fn succeeded(&self) -> bool {
        self.exit_code == Some(0)
    }

    pub fn combined_output(&self) -> String {
        const OUTPUT_LIMIT: usize = 128 * 1024;
        let combined = if self.stderr.is_empty() {
            self.stdout.clone()
        } else if self.stdout.is_empty() {
            self.stderr.clone()
        } else {
            format!("{}\n{}", self.stdout, self.stderr)
        };
        if combined.len() <= OUTPUT_LIMIT {
            combined
        } else {
            let mut boundary = OUTPUT_LIMIT;
            while !combined.is_char_boundary(boundary) {
                boundary -= 1;
            }
            format!("{}\n… output truncated …", &combined[..boundary])
        }
    }
}

#[derive(Debug, Clone)]
pub struct CommandRunner {
    sandbox: ProjectSandbox,
    strict: bool,
    allow_local_network: bool,
}

impl CommandRunner {
    pub fn new(sandbox: ProjectSandbox, strict: bool) -> Self {
        Self {
            sandbox,
            strict,
            allow_local_network: false,
        }
    }

    pub fn with_local_network(mut self, allowed: bool) -> Self {
        self.allow_local_network = allowed;
        self
    }

    pub async fn run(&self, task_id: &str, spec: &CommandSpec) -> Result<CommandOutput> {
        if !self.sandbox.contains(&spec.working_directory) {
            return Err(AgentSwarmError::SandboxEscape(
                spec.working_directory.clone(),
            ));
        }
        if spec.timeout_seconds == 0 {
            return Err(AgentSwarmError::Configuration(
                "command timeout must be greater than zero".into(),
            ));
        }
        const RESERVED_ENVIRONMENT: &[&str] = &[
            "HOME",
            "TMPDIR",
            "XDG_CACHE_HOME",
            "PATH",
            "CARGO_HOME",
            "RUSTUP_HOME",
        ];
        if let Some(name) = spec
            .extra_environment
            .keys()
            .find(|name| RESERVED_ENVIRONMENT.contains(&name.as_str()))
        {
            return Err(AgentSwarmError::Configuration(format!(
                "command cannot override reserved environment variable {name}"
            )));
        }

        let (environment, scratch) = self.sandbox.minimal_environment(task_id)?;
        let mut artifacts = RuntimeArtifacts::new(scratch.clone());
        let mut command = if self.strict && cfg!(target_os = "macos") {
            let profile = self.sandbox.write_seatbelt_profile(
                task_id,
                &spec.working_directory,
                &scratch,
                self.allow_local_network,
            )?;
            artifacts.profile = Some(profile.clone());
            let mut wrapped = Command::new("/usr/bin/sandbox-exec");
            wrapped.arg("-f").arg(profile).arg(&spec.executable);
            wrapped
        } else {
            Command::new(&spec.executable)
        };

        command
            .args(&spec.arguments)
            .current_dir(&spec.working_directory)
            .env_clear()
            .envs(environment)
            .envs(&spec.extra_environment)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command.process_group(0);

        if spec.stdin.is_some() {
            command.stdin(Stdio::piped());
        } else {
            command.stdin(Stdio::null());
        }

        let started = Instant::now();
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                AgentSwarmError::MissingTool(spec.executable.clone())
            } else {
                AgentSwarmError::Io(error)
            }
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            AgentSwarmError::Configuration("spawned command stdout was not captured".into())
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            AgentSwarmError::Configuration("spawned command stderr was not captured".into())
        })?;
        let mut stdout_task = tokio::spawn(drain_child_output(stdout));
        let mut stderr_task = tokio::spawn(drain_child_output(stderr));
        let process_group = ProcessGroupGuard::new(child.id())?;

        let outcome = timeout(Duration::from_secs(spec.timeout_seconds), async {
            if let (Some(input), Some(mut stdin)) = (&spec.stdin, child.stdin.take()) {
                stdin.write_all(input.as_bytes()).await?;
                stdin.shutdown().await?;
            }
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
                    "spawned command output pipes remained open after process-group termination"
                        .into(),
                ));
            }
        };
        let status =
            outcome.map_err(|_| AgentSwarmError::CommandTimeout(spec.timeout_seconds))??;

        Ok(CommandOutput {
            exit_code: status.code(),
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }
}

pub(crate) async fn drain_child_output<R>(mut reader: R) -> std::io::Result<Vec<u8>>
where
    R: AsyncRead + Unpin,
{
    const CAPTURE_LIMIT: usize = 128 * 1024 + 1;
    let mut captured = Vec::new();
    let mut chunk = [0_u8; 8 * 1024];
    loop {
        let count = reader.read(&mut chunk).await?;
        if count == 0 {
            break;
        }
        let remaining = CAPTURE_LIMIT.saturating_sub(captured.len());
        if remaining > 0 {
            captured.extend_from_slice(&chunk[..count.min(remaining)]);
        }
    }
    Ok(captured)
}

/// Owns a child process group rather than only its leader. Model CLIs and
/// verification commands may fork background descendants; all of them must be
/// gone before their worktree is inspected or accepted.
#[derive(Debug)]
pub(crate) struct ProcessGroupGuard {
    process_group_id: i32,
    armed: bool,
}

impl ProcessGroupGuard {
    pub(crate) fn new(child_id: Option<u32>) -> Result<Self> {
        let process_group_id = child_id
            .and_then(|id| i32::try_from(id).ok())
            .filter(|id| *id > 1)
            .ok_or_else(|| {
                AgentSwarmError::Configuration(
                    "spawned command did not expose a safe process-group id".into(),
                )
            })?;
        Ok(Self {
            process_group_id,
            armed: true,
        })
    }

    pub(crate) async fn terminate(mut self) -> Result<()> {
        // Stop first so a descendant cannot continue forking while the fatal
        // signal is delivered to the group.
        self.signal(libc::SIGSTOP)?;
        tokio::time::sleep(Duration::from_millis(10)).await;
        self.signal(libc::SIGKILL)?;
        for _ in 0..10 {
            if !self.exists()? {
                self.armed = false;
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // macOS can retain an already-dead process-group leader as a zombie
        // until its asynchronous process driver finishes reaping it. A second
        // SIGKILL is harmless and closes the live-process race without adding
        // a one-second delay to every short Git query.
        self.signal(libc::SIGKILL)?;
        self.armed = false;
        Ok(())
    }

    fn signal(&self, signal: i32) -> Result<()> {
        // SAFETY: this positive id came from a child placed in its own process
        // group. Its negation addresses only that group and no memory crosses
        // the FFI boundary.
        let result = unsafe { libc::kill(-self.process_group_id, signal) };
        if result == 0 {
            return Ok(());
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(())
        } else {
            Err(error.into())
        }
    }

    fn exists(&self) -> Result<bool> {
        // SAFETY: signal 0 performs existence/permission checking only for the
        // validated, dedicated child process group.
        let result = unsafe { libc::kill(-self.process_group_id, 0) };
        if result == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(error.into())
        }
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if self.armed
            && let Err(error) = self.signal(libc::SIGKILL)
        {
            tracing::warn!(
                process_group_id = self.process_group_id,
                %error,
                "failed to terminate spawned process group during cleanup"
            );
        }
    }
}

#[derive(Debug)]
struct RuntimeArtifacts {
    scratch: PathBuf,
    profile: Option<PathBuf>,
}

impl RuntimeArtifacts {
    fn new(scratch: PathBuf) -> Self {
        Self {
            scratch,
            profile: None,
        }
    }
}

impl Drop for RuntimeArtifacts {
    fn drop(&mut self) {
        if let Some(profile) = &self.profile
            && let Err(error) = fs::remove_file(profile)
        {
            tracing::warn!(path = %profile.display(), %error, "failed to remove Seatbelt profile");
        }
        if let Err(error) = fs::remove_dir_all(&self.scratch) {
            tracing::warn!(path = %self.scratch.display(), %error, "failed to remove command scratch directory");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn rejects_parent_and_absolute_paths() {
        let project = TempDir::new().unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        assert!(sandbox.resolve("../outside").is_err());
        assert!(sandbox.resolve("/tmp/outside").is_err());
        assert!(sandbox.resolve("src/main.rs").is_ok());
    }

    #[test]
    fn rejects_project_roots_that_cannot_be_safely_embedded_in_a_profile() {
        let parent = TempDir::new().unwrap();
        let project = parent.path().join("unsafe\nproject");
        std::fs::create_dir(&project).unwrap();
        assert!(ProjectSandbox::new(project).is_err());
    }

    #[test]
    fn rejects_symlink_escape() {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        symlink(outside.path(), project.path().join("escape")).unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        assert!(sandbox.resolve("escape/secret.txt").is_err());
    }

    #[test]
    fn forbidden_scope_overrides_allowed_scope() {
        let project = TempDir::new().unwrap();
        std::fs::create_dir(project.path().join("src")).unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let contract = WorkerContract {
            goal: "edit source".into(),
            allowed_files: vec!["src".into()],
            forbidden_files: vec!["src/secrets".into()],
            time_budget_seconds: 10,
            token_budget: 10,
            expected_output: "patch".into(),
            validation_rules: vec![],
        };
        assert!(
            sandbox
                .validate_changed_paths(&contract, [Path::new("src/lib.rs")])
                .is_ok()
        );
        assert!(
            sandbox
                .validate_changed_paths(&contract, [Path::new("src/secrets/key.rs")])
                .is_err()
        );
    }

    #[test]
    fn output_truncation_preserves_utf8_boundaries() {
        let output = CommandOutput {
            exit_code: Some(0),
            stdout: format!("{}é", "a".repeat(128 * 1024 - 1)),
            stderr: String::new(),
            duration_ms: 0,
        };
        assert!(output.combined_output().ends_with("… output truncated …"));
    }

    #[tokio::test]
    async fn runner_scrubs_parent_home() {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/runtime")).unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let runner = CommandRunner::new(sandbox, false);
        let spec = CommandSpec {
            executable: "/usr/bin/printenv".into(),
            arguments: vec!["HOME".into()],
            working_directory: project.path().to_path_buf(),
            timeout_seconds: 5,
            stdin: None,
            extra_environment: BTreeMap::new(),
        };
        let output = runner.run("test", &spec).await.unwrap();
        assert!(output.succeeded());
        assert!(output.stdout.contains(".project-ai/runtime/scratch/test/"));
        assert!(output.stdout.trim_end().ends_with("/home"));
    }

    #[tokio::test]
    async fn runner_terminates_background_descendants_after_success() {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/runtime")).unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let runner = CommandRunner::new(sandbox, false);
        let output = runner
            .run(
                "descendant-canary",
                &CommandSpec {
                    executable: "/bin/sh".into(),
                    arguments: vec!["-c".into(), "sleep 30 & echo $!".into()],
                    working_directory: project.path().canonicalize().unwrap(),
                    timeout_seconds: 5,
                    stdin: None,
                    extra_environment: BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        assert!(output.succeeded());
        let descendant: i32 = output.stdout.trim().parse().unwrap();
        // SAFETY: signal 0 only checks whether the fixture-reported PID exists.
        let exists = unsafe { libc::kill(descendant, 0) } == 0;
        assert!(!exists, "background descendant {descendant} survived");
    }

    #[test]
    fn runtime_scratch_rejects_preplaced_symlink_and_profiles_are_controller_owned() {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/runtime/scratch")).unwrap();
        symlink(
            outside.path(),
            project.path().join(".project-ai/runtime/scratch/unsafe"),
        )
        .unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        assert!(sandbox.fresh_runtime_scratch("unsafe").is_err());
        assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());

        let scratch = sandbox.fresh_runtime_scratch("safe").unwrap();
        let first = sandbox
            .write_seatbelt_profile("safe", project.path(), &scratch, false)
            .unwrap();
        let second = sandbox
            .write_seatbelt_profile("safe", project.path(), &scratch, false)
            .unwrap();
        assert_ne!(first, second);
        assert!(!first.starts_with(&scratch));
        assert!(
            first.starts_with(
                project
                    .path()
                    .canonicalize()
                    .unwrap()
                    .join(".project-ai/runtime/profiles")
            )
        );
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn strict_runner_denies_reads_and_writes_outside_project() {
        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let secret = outside.path().join("secret.txt");
        let attempted_write = outside.path().join("written.txt");
        std::fs::write(&secret, "must remain private").unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/runtime")).unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let runner = CommandRunner::new(sandbox, true);

        let read = runner
            .run(
                "read-canary",
                &CommandSpec {
                    executable: "/bin/cat".into(),
                    arguments: vec![secret.to_string_lossy().into_owned()],
                    working_directory: project.path().canonicalize().unwrap(),
                    timeout_seconds: 5,
                    stdin: None,
                    extra_environment: BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        assert!(!read.succeeded());
        assert!(!read.stdout.contains("must remain private"));

        let write = runner
            .run(
                "write-canary",
                &CommandSpec {
                    executable: "/usr/bin/touch".into(),
                    arguments: vec![attempted_write.to_string_lossy().into_owned()],
                    working_directory: project.path().canonicalize().unwrap(),
                    timeout_seconds: 5,
                    stdin: None,
                    extra_environment: BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        assert!(!write.succeeded());
        assert!(!attempted_write.exists());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn strict_runner_denies_hard_links_from_outside_its_writable_workspace() {
        let project = TempDir::new().unwrap();
        let workspace = project.path().join("workspace");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/runtime")).unwrap();
        let protected = project.path().join("protected.txt");
        let linked = workspace.join("linked.txt");
        std::fs::write(&protected, "protected").unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let runner = CommandRunner::new(sandbox, true);

        let output = runner
            .run(
                "hard-link-canary",
                &CommandSpec {
                    executable: "/bin/ln".into(),
                    arguments: vec![
                        protected.to_string_lossy().into_owned(),
                        linked.to_string_lossy().into_owned(),
                    ],
                    working_directory: workspace.canonicalize().unwrap(),
                    timeout_seconds: 5,
                    stdin: None,
                    extra_environment: BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        assert!(!output.succeeded());
        assert!(!linked.exists());
        assert_eq!(std::fs::read_to_string(protected).unwrap(), "protected");
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn local_network_profile_parses_or_outer_sandbox_rejects_escalation() {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(project.path().join(".project-ai/runtime")).unwrap();
        let sandbox = ProjectSandbox::new(project.path()).unwrap();
        let runner = CommandRunner::new(sandbox, true).with_local_network(true);
        let output = runner
            .run(
                "local-network-profile",
                &CommandSpec {
                    executable: "/usr/bin/true".into(),
                    arguments: vec![],
                    working_directory: project.path().canonicalize().unwrap(),
                    timeout_seconds: 5,
                    stdin: None,
                    extra_environment: BTreeMap::new(),
                },
            )
            .await
            .unwrap();
        assert!(
            output.succeeded()
                || output.stderr.contains("Operation not permitted")
                || (output.exit_code.is_none() && output.stderr.is_empty()),
            "{}",
            output.stderr
        );
        assert!(
            !output
                .stderr
                .to_ascii_lowercase()
                .contains("invalid filter")
        );
    }
}
