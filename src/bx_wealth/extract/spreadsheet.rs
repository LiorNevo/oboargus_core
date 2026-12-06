//! Spreadsheet extraction for legacy XLS and XLSX files.

use std::path::Path;

use calamine::{Data, Reader, open_workbook_auto};

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::{SheetRows, SpreadsheetRows};

/// Extract every sheet's cell values as strings.
pub fn extract_spreadsheet(path: &Path) -> Result<SpreadsheetRows, BxWealthError> {
    let mut workbook =
        open_workbook_auto(path).map_err(|error| BxWealthError::UnreadableDocument {
            document_key: path.display().to_string(),
            reason: error.to_string(),
        })?;
    let mut sheets = Vec::new();
    for name in workbook.sheet_names().to_vec() {
        let range =
            workbook
                .worksheet_range(&name)
                .map_err(|error| BxWealthError::UnreadableDocument {
                    document_key: path.display().to_string(),
                    reason: format!("sheet {name}: {error}"),
                })?;
        let rows = range
            .rows()
            .map(|row| row.iter().map(cell_to_string).collect())
            .collect();
        sheets.push(SheetRows { name, rows });
    }
    Ok(SpreadsheetRows { sheets })
}

/// Convert a spreadsheet cell to its displayed-ish string value.
pub fn cell_to_string(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        Data::Float(value) => value.to_string(),
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => value.as_f64().to_string(),
        Data::DateTimeIso(value) => value.clone(),
        Data::DurationIso(value) => value.clone(),
        Data::Error(value) => format!("{value:?}"),
    }
}
