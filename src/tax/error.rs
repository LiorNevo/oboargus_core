//! Typed errors for the US tax forecasting and return-preparation domain.

use thiserror::Error;

/// Stable error taxonomy shared by core, server routes, and workers.
#[derive(Debug, Error)]
pub enum TaxError {
    /// Invalid request or domain value.
    #[error("{0}")]
    Validation(String),
    /// Missing or unowned object.
    #[error("{0}")]
    NotFound(String),
    /// Conflicting state.
    #[error("{0}")]
    Conflict(String),
    /// Document cannot be parsed.
    #[error("unreadable document: {0}")]
    Unreadable(String),
    /// OCR engine or models are unavailable.
    #[error("OCR is unavailable: {0}")]
    OcrUnavailable(String),
    /// E-file handoff structural/schema-mapping validation failed.
    #[error("e-file validation failed: {0}")]
    EfileValidation(String),
    /// Encryption or decryption failure.
    #[error("tax encryption failure: {0}")]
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

impl TaxError {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation_error",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Unreadable(_) => "unreadable_document",
            Self::OcrUnavailable(_) => "ocr_unavailable",
            Self::EfileValidation(_) => "efile_validation_failed",
            Self::Encryption(_) => "encryption_failure",
            Self::Database(_) | Self::Io(_) | Self::Json(_) => "infrastructure",
        }
    }

    /// User-safe error description (never includes internal paths/SQL).
    pub fn user_message(&self) -> String {
        match self {
            Self::Validation(message) | Self::NotFound(message) | Self::Conflict(message) => {
                message.clone()
            }
            Self::Unreadable(_) => "The document could not be read.".to_string(),
            Self::OcrUnavailable(_) => {
                "OCR is unavailable; the document requires manual entry.".to_string()
            }
            Self::EfileValidation(message) => message.clone(),
            Self::Encryption(_) => "The tax document could not be decrypted.".to_string(),
            Self::Database(_) | Self::Io(_) | Self::Json(_) => {
                "The tax request could not be completed.".to_string()
            }
        }
    }
}

/// Result alias for tax-domain operations.
pub type TaxResult<T> = Result<T, TaxError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_and_messages_are_safe() {
        let validation = TaxError::Validation("tax year must be 2026".to_string());
        assert_eq!(validation.code(), "validation_error");
        assert_eq!(validation.user_message(), "tax year must be 2026");

        let db = TaxError::Database(sqlx::Error::RowNotFound);
        assert_eq!(db.code(), "infrastructure");
        assert!(!db.user_message().contains("row not found"));

        let ocr = TaxError::OcrUnavailable("models missing".to_string());
        assert_eq!(ocr.code(), "ocr_unavailable");
        assert!(ocr.user_message().contains("manual entry"));
    }

    #[test]
    fn covers_every_error_variant_code_and_safe_message() {
        let json_error = serde_json::from_str::<serde_json::Value>("{").expect_err("invalid json");
        let variants = [
            TaxError::Validation("v".to_string()),
            TaxError::NotFound("n".to_string()),
            TaxError::Conflict("c".to_string()),
            TaxError::Unreadable("raw parser detail".to_string()),
            TaxError::OcrUnavailable("raw model path".to_string()),
            TaxError::EfileValidation("missing line".to_string()),
            TaxError::Encryption("raw key".to_string()),
            TaxError::Database(sqlx::Error::RowNotFound),
            TaxError::Io(std::io::Error::other("raw io")),
            TaxError::Json(json_error),
        ];
        assert_eq!(variants[0].code(), "validation_error");
        assert_eq!(variants[0].user_message(), "v");
        assert_eq!(variants[1].code(), "not_found");
        assert_eq!(variants[1].user_message(), "n");
        assert_eq!(variants[2].code(), "conflict");
        assert_eq!(variants[2].user_message(), "c");
        assert_eq!(variants[3].code(), "unreadable_document");
        assert_eq!(
            variants[3].user_message(),
            "The document could not be read."
        );
        assert_eq!(variants[4].code(), "ocr_unavailable");
        assert!(variants[4].user_message().contains("manual entry"));
        assert_eq!(variants[5].code(), "efile_validation_failed");
        assert_eq!(variants[5].user_message(), "missing line");
        assert_eq!(variants[6].code(), "encryption_failure");
        assert!(variants[6].user_message().contains("decrypted"));
        for variant in &variants[7..] {
            assert_eq!(variant.code(), "infrastructure");
            assert_eq!(
                variant.user_message(),
                "The tax request could not be completed."
            );
        }
    }
}
