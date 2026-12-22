//! Typed errors for the unified portfolio tree.

use thiserror::Error;

use crate::temporal::error::TemporalError;

/// Errors returned by portfolio tree reads, writes, and bootstrap.
#[derive(Debug, Error)]
pub enum PortfolioTreeError {
    /// Invalid user input or tree rule violation.
    #[error("validation error: {0}")]
    Validation(String),
    /// Requested portfolio/resource was not found in the owner's tree.
    #[error("not found: {0}")]
    NotFound(String),
    /// Protected root/system operation or owner mismatch.
    #[error("forbidden: {0}")]
    Forbidden(String),
    /// Concurrent or conflicting tree state.
    #[error("conflict: {0}")]
    Conflict(String),
    /// Temporal parsing/resolution error.
    #[error(transparent)]
    Temporal(#[from] TemporalError),
    /// Database failure.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
}

impl PortfolioTreeError {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation_error",
            Self::NotFound(_) => "not_found",
            Self::Forbidden(_) => "forbidden",
            Self::Conflict(_) => "conflict",
            Self::Temporal(error) => match error {
                TemporalError::InvalidTime { .. } => "invalid_time",
                TemporalError::UnknownSubject { .. } => "not_found",
                _ => "infrastructure",
            },
            Self::Database(_) => "infrastructure",
        }
    }
}
