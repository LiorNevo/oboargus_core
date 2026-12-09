//! Spreadsheet extraction for legacy XLS and XLSX files.

use std::io::{Cursor, Read, Seek};
use std::path::Path;

use calamine::{
    CellType, Data, DataRef, Range, Reader, ReaderRef, Sheets, open_workbook_auto,
    open_workbook_auto_from_rs,
};

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::{SheetRows, SpreadsheetRows};

/// One sheet's metadata and a bounded row window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SheetPage {
    /// Sheet names in workbook order.
    pub sheets: Vec<String>,
    /// Zero-based index of the returned sheet.
    pub index: usize,
    /// Name of the returned sheet.
    pub name: String,
    /// Rows in the requested window.
    pub rows: Vec<Vec<String>>,
    /// Rows in the sheet before windowing.
    pub total_rows: usize,
    /// Columns in the sheet before truncation.
    pub total_columns: usize,
}

/// Extract every sheet's cell values as strings.
pub fn extract_spreadsheet(path: &Path) -> Result<SpreadsheetRows, BxWealthError> {
    let document_key = path.display().to_string();
    let mut workbook =
        open_workbook_auto(path).map_err(|error| unreadable(document_key.clone(), &error))?;
    collect_sheets(&mut workbook, &document_key)
}

/// Extract one sheet's row window from workbook bytes held in memory.
///
/// Only the requested sheet is read. XLSX/XLSB cells are borrowed so the whole
/// sheet is never cloned just to render a bounded window.
pub fn extract_sheet_page_bytes(
    document_key: &str,
    bytes: &[u8],
    sheet_index: usize,
    row_offset: usize,
    row_limit: usize,
    column_limit: usize,
) -> Result<SheetPage, BxWealthError> {
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))
        .map_err(|error| unreadable(document_key.to_string(), &error))?;
    let sheets = workbook.sheet_names().to_vec();
    let name = sheets.get(sheet_index).cloned().ok_or_else(|| {
        BxWealthError::Validation(format!("sheet {sheet_index} is not in the workbook"))
    })?;
    let borrowed = matches!(&workbook, Sheets::Xlsx(_) | Sheets::Xlsb(_));
    let (rows, total_rows, total_columns) = if borrowed {
        let range = workbook
            .worksheet_range_ref(&name)
            .map_err(|error| unreadable(document_key.to_string(), &error))?;
        (
            page_rows(
                &range,
                row_offset,
                row_limit,
                column_limit,
                cell_ref_to_string,
            ),
            range.height(),
            range.width(),
        )
    } else {
        let range = workbook
            .worksheet_range(&name)
            .map_err(|error| unreadable(document_key.to_string(), &error))?;
        (
            page_rows(&range, row_offset, row_limit, column_limit, cell_to_string),
            range.height(),
            range.width(),
        )
    };
    Ok(SheetPage {
        sheets,
        index: sheet_index,
        name,
        rows,
        total_rows,
        total_columns,
    })
}

fn unreadable(document_key: String, error: &calamine::Error) -> BxWealthError {
    BxWealthError::UnreadableDocument {
        document_key,
        reason: error.to_string(),
    }
}

fn page_rows<T: CellType>(
    range: &Range<T>,
    row_offset: usize,
    row_limit: usize,
    column_limit: usize,
    to_string: fn(&T) -> String,
) -> Vec<Vec<String>> {
    range
        .rows()
        .skip(row_offset)
        .take(row_limit)
        .map(|row| row.iter().take(column_limit).map(to_string).collect())
        .collect()
}

fn collect_sheets<RS: Read + Seek>(
    workbook: &mut Sheets<RS>,
    document_key: &str,
) -> Result<SpreadsheetRows, BxWealthError> {
    let mut sheets = Vec::new();
    for name in workbook.sheet_names().to_vec() {
        let range =
            workbook
                .worksheet_range(&name)
                .map_err(|error| BxWealthError::UnreadableDocument {
                    document_key: document_key.to_string(),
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

fn cell_ref_to_string(cell: &DataRef) -> String {
    match cell {
        DataRef::Empty => String::new(),
        DataRef::String(value) => value.clone(),
        DataRef::SharedString(value) => (*value).to_string(),
        DataRef::Float(value) => value.to_string(),
        DataRef::Int(value) => value.to_string(),
        DataRef::Bool(value) => value.to_string(),
        DataRef::DateTime(value) => value.as_f64().to_string(),
        DataRef::DateTimeIso(value) => value.clone(),
        DataRef::DurationIso(value) => value.clone(),
        DataRef::Error(value) => format!("{value:?}"),
    }
}
