//! Business error type mirroring the TypeScript `NexusError`.
//!
//! `code` is a stable identifier the UI/agent switch on; `message` is redacted
//! of secrets before it ever leaves the core.

use crate::security::redact_secrets;

#[derive(Debug, Clone)]
pub struct NexusError {
    pub code: String,
    pub message: String,
}

impl NexusError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: redact_secrets(&message.into()),
        }
    }
}

impl std::fmt::Display for NexusError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for NexusError {}

pub type CoreResult<T> = Result<T, NexusError>;

/// Stable error codes shared with `packages/shared/src/errors.ts`.
pub mod codes {
    pub const E_PROVIDER: &str = "E_PROVIDER";
    pub const E_NETWORK: &str = "E_NETWORK";
    pub const E_AUTH: &str = "E_AUTH";
    pub const E_RATE_LIMIT: &str = "E_RATE_LIMIT";
    pub const E_CONTEXT_OVERFLOW: &str = "E_CONTEXT_OVERFLOW";
    pub const E_TOOL: &str = "E_TOOL";
    pub const E_PERMISSION: &str = "E_PERMISSION";
    pub const E_FS: &str = "E_FS";
    pub const E_TERMINAL: &str = "E_TERMINAL";
    pub const E_GIT: &str = "E_GIT";
    pub const E_DB: &str = "E_DB";
    pub const E_CANCELLED: &str = "E_CANCELLED";
    pub const E_TIMEOUT: &str = "E_TIMEOUT";
    pub const E_VALIDATION: &str = "E_VALIDATION";
    pub const E_CONFIG: &str = "E_CONFIG";
    pub const E_INTERNAL: &str = "E_INTERNAL";
    pub const E_METHOD: &str = "E_METHOD";
    pub const E_NOT_FOUND: &str = "E_NOT_FOUND";
    pub const E_INTERRUPTED: &str = "E_INTERRUPTED";
}