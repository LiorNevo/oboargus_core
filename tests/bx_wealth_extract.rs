//! PDF and spreadsheet extraction tests.

#[path = "bx_wealth_common.rs"]
mod common;

use std::fs;

use obolargus_core::bx_wealth::error::BxWealthError;
use obolargus_core::bx_wealth::extract::pdf::{extract_pdf, extract_pdf_bytes};

#[test]
fn pdf_text_is_extracted_from_a_path_and_from_memory() {
    let path = common::fixture_dir().join("sample.pdf");
    let from_path = extract_pdf(&path).expect("path extraction");
    assert!(from_path.full_text().contains("Hello Import"));
    assert!(!from_path.is_empty());

    let bytes = fs::read(&path).expect("read fixture");
    let from_memory = extract_pdf_bytes("sample", &bytes).expect("memory extraction");
    assert_eq!(from_memory.full_text(), from_path.full_text());
}

#[test]
fn a_non_pdf_is_reported_as_unreadable() {
    let error = extract_pdf_bytes("broken", b"not a pdf").unwrap_err();
    assert!(matches!(error, BxWealthError::UnreadableDocument { .. }));
}

#[test]
fn spreadsheet_cells_sheets_and_text_helpers_are_covered() {
    use calamine::Data;
    use obolargus_core::bx_wealth::extract::spreadsheet::{
        cell_to_string, extract_sheet_page_bytes, extract_spreadsheet,
    };
    use obolargus_core::bx_wealth::extract::{DocumentText, SpreadsheetRows, TextPage};

    let path = common::fixture_dir().join("sample.xlsx");
    let rows = extract_spreadsheet(&path).expect("xlsx extraction");
    assert_eq!(rows.sheets[0].name, "Sheet1");
    assert_eq!(rows.sheets[0].rows[1][0], "BREP X");

    let bytes = fs::read(&path).expect("read fixture");
    let page = extract_sheet_page_bytes("sample", &bytes, 0, 0, 10, 10).expect("sheet page");
    assert_eq!(page.sheets, vec!["Sheet1".to_string()]);
    assert_eq!(page.index, 0);
    assert_eq!(page.name, "Sheet1");
    assert_eq!(page.rows, rows.sheets[0].rows);
    assert_eq!(page.total_rows, rows.sheets[0].rows.len());
    assert_eq!(
        page.total_columns,
        rows.sheets[0].rows.iter().map(Vec::len).max().unwrap_or(0)
    );

    let window = extract_sheet_page_bytes("sample", &bytes, 0, 1, 1, 1).expect("window");
    assert_eq!(window.rows, vec![vec!["BREP X".to_string()]]);
    assert_eq!(window.total_rows, page.total_rows);
    assert_eq!(window.total_columns, page.total_columns);

    let empty = extract_sheet_page_bytes("sample", &bytes, 0, 50, 10, 10).expect("empty page");
    assert!(empty.rows.is_empty());
    assert!(extract_sheet_page_bytes("sample", &bytes, 9, 0, 10, 10).is_err());
    assert!(extract_sheet_page_bytes("broken", b"not a spreadsheet", 0, 0, 10, 10).is_err());
    assert!(rows.sheet("sheet1").is_some());
    assert!(rows.sheet("missing").is_none());
    assert_eq!(cell_to_string(&Data::Empty), "");
    assert_eq!(cell_to_string(&Data::String("x".into())), "x");
    assert_eq!(cell_to_string(&Data::Float(1.5)), "1.5");
    assert_eq!(cell_to_string(&Data::Int(2)), "2");
    assert_eq!(cell_to_string(&Data::Bool(true)), "true");
    assert_eq!(
        cell_to_string(&Data::DateTimeIso("2026-01-01".into())),
        "2026-01-01"
    );
    assert_eq!(cell_to_string(&Data::DurationIso("PT1H".into())), "PT1H");

    let empty = DocumentText::default();
    assert!(empty.is_empty());
    assert_eq!(empty.full_text(), "");
    let text = DocumentText {
        pages: vec![TextPage {
            page: 1,
            text: "a".into(),
        }],
    };
    assert_eq!(text.full_text(), "a");
    assert_eq!(SpreadsheetRows::default().sheets.len(), 0);
    assert!(extract_spreadsheet(std::path::Path::new("/does/not/exist.xlsx")).is_err());
}
