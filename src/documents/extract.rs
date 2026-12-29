//! Page/sheet text extraction with unreadable-document detection.

use crate::bx_wealth::extract::{pdf, spreadsheet, text::row_line};
use crate::documents::error::{DocumentIndexError, DocumentIndexResult};

/// One extracted page or spreadsheet sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedPage {
    /// 1-based page/sheet number.
    pub page: u32,
    /// Extracted text.
    pub text: String,
}

/// Extracted document content.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExtractedDocument {
    /// Pages in source order.
    pub pages: Vec<ExtractedPage>,
}

impl ExtractedDocument {
    /// True when every page is empty/whitespace.
    pub fn is_empty(&self) -> bool {
        self.pages.iter().all(|page| page.text.trim().is_empty())
    }

    /// Number of extracted pages/sheets.
    pub fn page_count(&self) -> i32 {
        i32::try_from(self.pages.len()).unwrap_or(i32::MAX)
    }
}

fn is_spreadsheet_mime(mime: &str, filename: &str) -> bool {
    let lower_mime = mime.to_ascii_lowercase();
    let lower_name = filename.to_ascii_lowercase();
    lower_mime.contains("spreadsheet")
        || lower_mime.contains("ms-excel")
        || lower_name.ends_with(".xlsx")
        || lower_name.ends_with(".xls")
        || lower_name.ends_with(".xlsm")
}

/// Extract text from an in-memory document, preserving page/sheet context.
pub fn extract_document(
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> DocumentIndexResult<ExtractedDocument> {
    if bytes.is_empty() {
        return Err(DocumentIndexError::Unreadable("file is empty".to_string()));
    }
    let lower_mime = mime.to_ascii_lowercase();
    let lower_name = filename.to_ascii_lowercase();
    let is_pdf = lower_mime.contains("pdf") || lower_name.ends_with(".pdf");
    let extracted = if is_pdf {
        let doc = pdf::extract_pdf_bytes(filename, bytes)
            .map_err(|error| DocumentIndexError::Unreadable(error.to_string()))?;
        ExtractedDocument {
            pages: doc
                .pages
                .into_iter()
                .map(|page| ExtractedPage {
                    page: page.page,
                    text: page.text,
                })
                .collect(),
        }
    } else if is_spreadsheet_mime(mime, filename) {
        extract_spreadsheet_bytes(filename, bytes)?
    } else {
        let decoded = crate::imports::detect::decode_text(mime, bytes).or_else(|| {
            if lower_mime.starts_with("text/") || lower_name.ends_with(".txt") {
                Some(String::from_utf8_lossy(bytes).into_owned())
            } else {
                None
            }
        });
        let Some(content) = decoded else {
            return Err(DocumentIndexError::Unreadable(
                "unsupported or unreadable document content".to_string(),
            ));
        };
        ExtractedDocument {
            pages: vec![ExtractedPage {
                page: 1,
                text: content,
            }],
        }
    };
    if extracted.is_empty() {
        return Err(DocumentIndexError::Unreadable(
            "document contains no extractable text".to_string(),
        ));
    }
    Ok(extracted)
}

fn extract_spreadsheet_bytes(
    filename: &str,
    bytes: &[u8],
) -> DocumentIndexResult<ExtractedDocument> {
    let mut pages = Vec::new();
    let mut index = 0usize;
    loop {
        let page = spreadsheet::extract_sheet_page_bytes(filename, bytes, index, 0, 100_000, 100);
        let Ok(page) = page else {
            if index == 0 {
                return Err(DocumentIndexError::Unreadable(
                    "spreadsheet could not be read".to_string(),
                ));
            }
            break;
        };
        let mut text = String::new();
        text.push_str("Sheet: ");
        text.push_str(&page.name);
        text.push('\n');
        for row in &page.rows {
            let line = row_line(row);
            if !line.is_empty() {
                text.push_str(&line);
                text.push('\n');
            }
        }
        pages.push(ExtractedPage {
            page: (index + 1) as u32,
            text,
        });
        index += 1;
        if index >= page.sheets.len() {
            break;
        }
    }
    if pages.is_empty() {
        return Err(DocumentIndexError::Unreadable(
            "spreadsheet contains no sheets".to_string(),
        ));
    }
    Ok(ExtractedDocument { pages })
}
