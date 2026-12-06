//! Extraction primitives for PDF and spreadsheet documents.

pub mod pdf;
pub mod spreadsheet;
pub mod text;

/// One page or sheet-equivalent block of text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextPage {
    /// 1-based page number for PDFs, or 1-based sheet index for spreadsheets.
    pub page: u32,
    /// Raw text for the page or sheet.
    pub text: String,
}

/// Extracted text for one document.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DocumentText {
    /// Page/sheet text blocks.
    pub pages: Vec<TextPage>,
}

impl DocumentText {
    /// Whole-document text.
    pub fn full_text(&self) -> String {
        self.pages
            .iter()
            .map(|page| page.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// True when no page contains non-whitespace text.
    pub fn is_empty(&self) -> bool {
        self.pages.iter().all(|page| page.text.trim().is_empty())
    }
}

/// One spreadsheet sheet with stringified cell values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetRows {
    /// Sheet name.
    pub name: String,
    /// Rows of cells, in source order.
    pub rows: Vec<Vec<String>>,
}

/// Extracted spreadsheet sheets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpreadsheetRows {
    /// Sheets in workbook order.
    pub sheets: Vec<SheetRows>,
}

impl SpreadsheetRows {
    /// Find a sheet by case-insensitive name.
    pub fn sheet(&self, name: &str) -> Option<&SheetRows> {
        self.sheets
            .iter()
            .find(|sheet| sheet.name.eq_ignore_ascii_case(name))
    }
}
