//! Typed errors for the document index and retrieval pipeline.

use thiserror::Error;

/// Error taxonomy shared by core, server, and worker jobs.
#[derive(Debug, Error)]
pub enum DocumentIndexError {
    /// The document index feature is not configured.
    #[error("document indexing is not configured: {0}")]
    NotConfigured(String),
    /// A document has no extractable text (empty, scanned, or encrypted).
    #[error("document is unreadable: {0}")]
    Unreadable(String),
    /// The embedding/rerank provider is unavailable.
    #[error("document provider unavailable: {0}")]
    ProviderUnavailable(String),
    /// The provider returned a malformed response.
    #[error("document provider returned a bad response: {0}")]
    ProviderBadResponse(String),
    /// Invalid request or document metadata.
    #[error("{0}")]
    Validation(String),
    /// Missing owner-scoped object.
    #[error("{0}")]
    NotFound(String),
    /// State conflict.
    #[error("{0}")]
    Conflict(String),
    /// Encryption/decryption failure.
    #[error("document encryption failure: {0}")]
    Encryption(String),
    /// Database failure.
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    /// Filesystem failure.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// JSON failure.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl DocumentIndexError {
    /// Stable machine-readable error code for API responses.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured(_) => "document_index_not_configured",
            Self::Validation(_) => "validation_error",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Unreadable(_) => "document_unreadable",
            Self::ProviderUnavailable(_) | Self::ProviderBadResponse(_) => "provider_unavailable",
            Self::Encryption(_) => "encryption_failure",
            Self::Database(_) | Self::Io(_) | Self::Json(_) => "infrastructure",
        }
    }

    /// User-safe message suitable for a 4xx/5xx envelope.
    pub fn user_message(&self) -> String {
        match self {
            Self::NotConfigured(_) => "Document indexing is not configured.".to_string(),
            Self::Unreadable(_) => "The document contains no extractable text.".to_string(),
            Self::ProviderUnavailable(_) | Self::ProviderBadResponse(_) => {
                "The document retrieval provider is unavailable.".to_string()
            }
            Self::Validation(message) | Self::NotFound(message) | Self::Conflict(message) => {
                message.clone()
            }
            Self::Encryption(_) | Self::Database(_) | Self::Io(_) | Self::Json(_) => {
                "The document index could not complete the request.".to_string()
            }
        }
    }
}

/// Result alias for document-index operations.
pub type DocumentIndexResult<T> = Result<T, DocumentIndexError>;
