//! Typed errors for BX Wealth corpus and migration operations.

use thiserror::Error;

/// Stable error taxonomy shared by the core, CLI, and API layers.
#[derive(Debug, Error)]
pub enum BxWealthError {
    /// The corpus root is missing or not readable.
    #[error("corpus unavailable: {0}")]
    CorpusUnavailable(String),

    /// A document cannot be read as text or rows.
    #[error("unreadable document {document_key}: {reason}")]
    UnreadableDocument {
        /// Stable document key.
        document_key: String,
        /// Human-readable reason.
        reason: String,
    },

    /// A document is ambiguous or cannot be classified.
    #[error("ambiguous document {document_key}: {reason}")]
    AmbiguousDocument {
        /// Stable document key.
        document_key: String,
        /// Human-readable reason.
        reason: String,
    },

    /// A fund reference could not be resolved.
    #[error("unknown fund: {0}")]
    UnknownFund(String),

    /// A parser failed on a document.
    #[error("parse error in {document_key}: {reason}")]
    ParseError {
        /// Stable document key.
        document_key: String,
        /// Human-readable reason.
        reason: String,
    },

    /// Reconciliation failed.
    #[error("reconciliation failed: {0}")]
    ReconciliationFailed(String),

    /// The dataset has not been approved.
    #[error("dataset not approved: {0}")]
    DatasetNotApproved(String),

    /// The dataset version is stale.
    #[error("stale dataset: expected {expected}, found {actual}")]
    StaleDataset {
        /// Expected version.
        expected: i32,
        /// Actual version.
        actual: i32,
    },

    /// The schema version does not match the package.
    #[error("schema mismatch: expected {expected}, found {actual}")]
    SchemaMismatch {
        /// Expected schema version.
        expected: String,
        /// Actual schema version.
        actual: String,
    },

    /// A content hash does not match.
    #[error("checksum mismatch for {subject}: expected {expected}, found {actual}")]
    ChecksumMismatch {
        /// Subject identifier.
        subject: String,
        /// Expected hash.
        expected: String,
        /// Actual hash.
        actual: String,
    },

    /// Decryption failed.
    #[error("decryption failed: {0}")]
    DecryptionFailed(String),

    /// The migration package is invalid.
    #[error("invalid migration package: {0}")]
    PackageInvalid(String),

    /// The actor is not the primary owner.
    #[error("owner denied: {0}")]
    OwnerDenied(String),

    /// A record was not found.
    #[error("not found: {0}")]
    NotFound(String),

    /// A conflicting state prevents the operation.
    #[error("conflict: {0}")]
    Conflict(String),

    /// A validation error.
    #[error("validation error: {0}")]
    Validation(String),

    /// A database or storage failure.
    #[error("storage failure: {0}")]
    StorageFailure(String),
}

impl From<sqlx::Error> for BxWealthError {
    fn from(value: sqlx::Error) -> Self {
        Self::StorageFailure(value.to_string())
    }
}

impl From<std::io::Error> for BxWealthError {
    fn from(value: std::io::Error) -> Self {
        Self::StorageFailure(value.to_string())
    }
}

impl From<serde_json::Error> for BxWealthError {
    fn from(value: serde_json::Error) -> Self {
        Self::Validation(value.to_string())
    }
}
