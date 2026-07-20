use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum AgentSwarmError {
    #[error("project root does not exist or is not a directory: {0}")]
    InvalidProjectRoot(PathBuf),

    #[error("path escapes the selected project sandbox: {0}")]
    SandboxEscape(PathBuf),

    #[error("absolute paths are not allowed in worker contracts: {0}")]
    AbsoluteContractPath(PathBuf),

    #[error("invalid task transition from {from} to {to}")]
    InvalidTransition { from: String, to: String },

    #[error("task not found: {0}")]
    TaskNotFound(String),

    #[error("worker contract is invalid: {0}")]
    InvalidContract(String),

    #[error("command is not permitted by the project policy: {0}")]
    CommandDenied(String),

    #[error("required external tool is unavailable: {0}")]
    MissingTool(String),

    #[error("external command timed out after {0} seconds")]
    CommandTimeout(u64),

    #[error("external command failed ({code}): {message}")]
    CommandFailed { code: i32, message: String },

    #[error("configuration error: {0}")]
    Configuration(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),

    #[error(transparent)]
    Sql(#[from] rusqlite::Error),

    #[error(transparent)]
    Json(#[from] serde_json::Error),

    #[error(transparent)]
    TomlDecode(#[from] toml::de::Error),

    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type Result<T> = std::result::Result<T, AgentSwarmError>;
