//! PDF page-level text extraction.

use std::path::Path;

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::{DocumentText, TextPage};

/// Extract text for each PDF page.
///
/// An empty text layer is returned as an empty page list; the import pipeline
/// marks such a document unreadable and surfaces it for review.
pub fn extract_pdf(path: &Path) -> Result<DocumentText, BxWealthError> {
    let pages = pdf_extract::extract_text_by_pages(path).map_err(|error| {
        BxWealthError::UnreadableDocument {
            document_key: path.display().to_string(),
            reason: error.to_string(),
        }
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
    let pages = pdf_extract::extract_text_from_mem_by_pages(bytes).map_err(|error| {
        BxWealthError::UnreadableDocument {
            document_key: document_key.to_string(),
            reason: error.to_string(),
        }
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
