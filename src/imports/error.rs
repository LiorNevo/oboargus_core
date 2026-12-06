//! Typed errors for the runtime import platform.

use thiserror::Error;

/// Import-platform error.
#[derive(Debug, Error)]
pub enum ImportError {
    /// Invalid input or state.
    #[error("{0}")]
    Validation(String),
    /// Missing object.
    #[error("{0}")]
    NotFound(String),
    /// Conflicting state.
    #[error("{0}")]
    Conflict(String),
    /// Unsupported file or adapter.
    #[error("{0}")]
    Unsupported(String),
    /// Storage failure.
    #[error("{0}")]
    Storage(String),
    /// Encryption or decryption failure.
    #[error("{0}")]
    Encryption(String),
    /// Required configuration is missing.
    #[error("import configuration is incomplete: {0}")]
    NotConfigured(&'static str),
    /// Database failure.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// IO failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// JSON failure.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

/// Result alias.
pub type ImportResult<T> = Result<T, ImportError>;
