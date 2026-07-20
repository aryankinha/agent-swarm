use std::{fs, path::Path};

use serde::{Deserialize, Serialize};

use crate::{
    error::{AgentSwarmError, Result},
    security::ProjectSandbox,
};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    #[serde(default)]
    pub project: ProjectConfig,
    #[serde(default)]
    pub integrations: IntegrationConfig,
    #[serde(default)]
    pub verification: VerificationConfig,
}

impl AppConfig {
    pub fn load(project_root: &Path) -> Result<Self> {
        let sandbox = ProjectSandbox::new(project_root)?;
        let path = sandbox.resolve("agentswarm.toml")?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(AgentSwarmError::SandboxEscape(path));
            }
            Ok(metadata) if !metadata.is_file() => {
                return Err(AgentSwarmError::Configuration(format!(
                    "agentswarm.toml is not a regular file: {}",
                    path.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(error.into()),
        }
        let contents = fs::read_to_string(&path)?;
        let config: Self = toml::from_str(&contents)?;
        config.validate()?;
        Ok(config)
    }

    pub fn validate(&self) -> Result<()> {
        if self.project.max_parallel_workers == 0 {
            return Err(AgentSwarmError::Configuration(
                "max_parallel_workers must be greater than zero".into(),
            ));
        }
        if self.project.max_loop_iterations == 0 {
            return Err(AgentSwarmError::Configuration(
                "max_loop_iterations must be greater than zero".into(),
            ));
        }
        if self.project.default_branch.trim().is_empty() {
            return Err(AgentSwarmError::Configuration(
                "default_branch must not be empty".into(),
            ));
        }
        if self.integrations.runtime != "native" {
            return Err(AgentSwarmError::Configuration(format!(
                "unsupported runtime {:?}; only native is implemented",
                self.integrations.runtime
            )));
        }
        if self.integrations.mco_command.trim().is_empty()
            || self.integrations.ao_command.trim().is_empty()
        {
            return Err(AgentSwarmError::Configuration(
                "integration command paths must not be empty".into(),
            ));
        }
        if self
            .integrations
            .worker_provider
            .split(',')
            .any(|provider| provider.trim().is_empty())
        {
            return Err(AgentSwarmError::Configuration(
                "worker_provider must contain only non-empty comma-separated provider names".into(),
            ));
        }
        for step in &self.verification.steps {
            if step.command.trim().is_empty() {
                return Err(AgentSwarmError::Configuration(
                    "verification commands must not be empty".into(),
                ));
            }
            if step.timeout_seconds == 0 {
                return Err(AgentSwarmError::Configuration(
                    "verification timeouts must be greater than zero".into(),
                ));
            }
            if !matches!(
                step.kind.as_str(),
                "tests" | "lint" | "format" | "static_analysis" | "security" | "architecture"
            ) {
                return Err(AgentSwarmError::Configuration(format!(
                    "unknown verification kind: {}",
                    step.kind
                )));
            }
        }
        if !self.verification.steps.is_empty()
            && !self.verification.steps.iter().any(|step| step.required)
        {
            return Err(AgentSwarmError::Configuration(
                "at least one verification step must be required".into(),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    #[serde(default = "default_parallelism")]
    pub max_parallel_workers: usize,
    #[serde(default = "default_iterations")]
    pub max_loop_iterations: usize,
    #[serde(default = "default_true")]
    pub strict_sandbox: bool,
    #[serde(default = "default_branch")]
    pub default_branch: String,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            max_parallel_workers: default_parallelism(),
            max_loop_iterations: default_iterations(),
            strict_sandbox: true,
            default_branch: default_branch(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationConfig {
    #[serde(default = "default_mco")]
    pub mco_command: String,
    #[serde(default = "default_ao")]
    pub ao_command: String,
    #[serde(default = "default_provider")]
    pub worker_provider: String,
    #[serde(default = "default_runtime")]
    pub runtime: String,
}

impl Default for IntegrationConfig {
    fn default() -> Self {
        Self {
            mco_command: default_mco(),
            ao_command: default_ao(),
            worker_provider: default_provider(),
            runtime: default_runtime(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationConfig {
    #[serde(default)]
    pub steps: Vec<VerificationStepConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationStepConfig {
    pub kind: String,
    pub command: String,
    #[serde(default = "default_step_timeout")]
    pub timeout_seconds: u64,
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_parallelism() -> usize {
    4
}

fn default_iterations() -> usize {
    50
}

fn default_true() -> bool {
    true
}

fn default_branch() -> String {
    "main".into()
}

fn default_mco() -> String {
    "tools/node_modules/.bin/mco".into()
}

fn default_ao() -> String {
    "tools/node_modules/.bin/ao".into()
}

fn default_provider() -> String {
    "codex".into()
}

fn default_runtime() -> String {
    "native".into()
}

fn default_step_timeout() -> u64 {
    900
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use tempfile::TempDir;

    use super::*;

    #[test]
    fn rejects_unknown_fields_and_inactive_runtimes() {
        assert!(toml::from_str::<AppConfig>("[project]\nmax_parallel_worker = 2").is_err());

        let mut config = AppConfig::default();
        config.integrations.runtime = "ao".into();
        assert!(config.validate().is_err());
    }

    #[test]
    fn rejects_all_optional_verification_and_symlinked_configuration() {
        let mut config = AppConfig::default();
        config.verification.steps.push(VerificationStepConfig {
            kind: "tests".into(),
            command: "/usr/bin/false".into(),
            timeout_seconds: 10,
            required: false,
        });
        assert!(config.validate().is_err());

        let project = TempDir::new().unwrap();
        let outside = TempDir::new().unwrap();
        let outside_config = outside.path().join("secret.toml");
        std::fs::write(&outside_config, "[project]\nmax_parallel_workers = 99\n").unwrap();
        symlink(&outside_config, project.path().join("agentswarm.toml")).unwrap();
        assert!(AppConfig::load(project.path()).is_err());
    }
}
