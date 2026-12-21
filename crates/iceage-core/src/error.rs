use thiserror::Error;

pub type Result<T> = std::result::Result<T, IceAgeError>;

#[derive(Debug, Error)]
pub enum IceAgeError {
    #[error("Puffin error: {0}")]
    Puffin(String),

    #[error("Bundle error: {0}")]
    Bundle(String),

    #[error("Untrusted bundle ({code}): {message}")]
    UntrustedBundle { code: String, message: String },

    #[error("Keyring error: {0}")]
    Keyring(String),

    #[error("Cron parse/evaluation error: {0}")]
    Cron(String),

    #[error("Security violation: {0}")]
    Security(String),

    #[error("Storage error: {0}")]
    Storage(String),

    #[error("Iceberg catalog/metadata error: {0}")]
    Iceberg(String),

    /// The table uses a layout IceAge's native Iceberg reader or writer cannot handle correctly
    /// (equality deletes, deletion vectors, an unsupported partition transform, ...). Refused
    /// instead of returning or writing wrong data.
    #[error("Unsupported table layout: {0}")]
    UnsupportedTable(String),

    #[error("LakeSail is not configured for catalog '{0}'")]
    SailNotConfigured(String),

    #[error("SQLite state error: {0}")]
    Sqlite(String),

    #[error("Execution error: {0}")]
    Execution(String),

    #[error("Transform failed: {0}")]
    TransformFailed(String),

    #[error("Quality gate failed: {0:?}")]
    GateFailed(Vec<String>),

    #[error("Sandbox unavailable: {0}")]
    SandboxUnavailable(String),

    #[error("Blocked by guardrails: {}", .0.join("; "))]
    GuardrailBlocked(Vec<String>),

    #[error("Lifecycle hook '{hook}' failed: {message}")]
    HookFailed {
        hook: String,
        message: String,
        auto_rolled_back: bool,
    },

    #[error("Git repository error: {0}")]
    Git(String),

    #[error("Plugin error: {0}")]
    Plugin(String),

    #[error("Unauthorized: {0}")]
    Unauthorized(String),

    #[error("Forbidden: {0}")]
    Forbidden(String),

    #[error("Not found: {0}")]
    NotFound(String),

    #[error("Conflict: {0}")]
    Conflict(String),

    #[error("Invalid input: {0}")]
    InvalidInput(String),

    #[error("HTTP error: {0}")]
    Http(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

impl IceAgeError {
    pub fn untrusted(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::UntrustedBundle {
            code: code.into(),
            message: message.into(),
        }
    }
}
