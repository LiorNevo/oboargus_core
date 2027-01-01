//! PDF page-level text extraction.

use std::path::Path;

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::{DocumentText, TextPage};

fn panic_reason(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).to_string();
    }
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    "unknown panic".to_string()
}

/// Extract text for each PDF page.
///
/// An empty text layer is returned as an empty page list; the import pipeline
/// marks such a document unreadable and surfaces it for review.
pub fn extract_pdf(path: &Path) -> Result<DocumentText, BxWealthError> {
    let pages = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_by_pages(path)
    }))
    .map_err(|payload| BxWealthError::UnreadableDocument {
        document_key: path.display().to_string(),
        reason: format!("PDF parser panicked: {}", panic_reason(payload)),
    })?
    .map_err(|error| BxWealthError::UnreadableDocument {
        document_key: path.display().to_string(),
        reason: error.to_string(),
    })?;
    Ok(DocumentText {
        pages: pages
            .into_iter()
            .enumerate()
            .map(|(index, text)| TextPage {
                page: index as u32 + 1,
                text,
            })
            .collect(),
    })
}

/// Extract text from an in-memory PDF.
pub fn extract_pdf_bytes(document_key: &str, bytes: &[u8]) -> Result<DocumentText, BxWealthError> {
    let pages = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem_by_pages(bytes)
    }))
    .map_err(|payload| BxWealthError::UnreadableDocument {
        document_key: document_key.to_string(),
        reason: format!("PDF parser panicked: {}", panic_reason(payload)),
    })?
    .map_err(|error| BxWealthError::UnreadableDocument {
        document_key: document_key.to_string(),
        reason: error.to_string(),
    })?;
    Ok(DocumentText {
        pages: pages
            .into_iter()
            .enumerate()
            .map(|(index, text)| TextPage {
                page: index as u32 + 1,
                text,
            })
            .collect(),
    })
}
