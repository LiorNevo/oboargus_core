//! BX Wealth tax statement adapter.
//!
//! Handles the composite/withholding statement PDF, the withholding detail
//! XLSX, and the carried-interest / side-by-side tax estimate PDF.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::str::FromStr;

use calamine::{Data, Reader, open_workbook_auto_from_rs};
use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::bx_wealth::extract::TextPage;
use crate::bx_wealth::extract::pdf::extract_pdf_bytes;
use crate::imports::adapter::{
    AdapterDescriptor, AdapterFile, Detection, ImportAdapter, ParsedBatch,
};
use crate::imports::canonical::{CanonicalRecord, ImportIssue};
use crate::imports::error::{ImportError, ImportResult};

const ADAPTER_ID: &str = "bx_wealth_tax";
const PDF_MIME: &str = "application/pdf";
const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

/// BX Wealth tax document adapter.
pub struct BxWealthTaxAdapter;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    CompositeStatement,
    CompositeDetail,
    CarriedEstimate,
}

impl BxWealthTaxAdapter {
    fn descriptor_value() -> AdapterDescriptor {
        AdapterDescriptor::new(
            ADAPTER_ID,
            "BX Wealth Tax",
            "1.0.0",
            &[PDF_MIME, XLSX_MIME],
            false,
            true,
        )
    }
}

fn kind_from_signals(filename: &str, mime: &str, text: &str) -> Option<Kind> {
    let lower_name = filename.to_lowercase();
    let lower_text = text.to_lowercase();
    if mime == XLSX_MIME {
        if lower_name.contains("composite and withholding detail")
            || lower_name.contains("withholding detail")
        {
            return Some(Kind::CompositeDetail);
        }
        return None;
    }
    if mime != PDF_MIME {
        return None;
    }
    let carried_name = lower_name.contains("carried interest")
        && (lower_name.contains("side-by-side") || lower_name.contains("tax estimates"));
    let carried_text = lower_text.contains("carried interest & side by side tax estimates")
        || lower_text.contains("carried interest and side by side");
    if carried_name || carried_text {
        return Some(Kind::CarriedEstimate);
    }
    let composite_name = lower_name.contains("composite") && lower_name.contains("withholding");
    let composite_text = lower_text.contains("partnership withholding taxes")
        || (lower_text.contains("composite") && lower_text.contains("withholding"));
    if composite_name || composite_text {
        return Some(Kind::CompositeStatement);
    }
    None
}

impl ImportAdapter for BxWealthTaxAdapter {
    fn descriptor(&self) -> &AdapterDescriptor {
        static DESCRIPTOR: std::sync::OnceLock<AdapterDescriptor> = std::sync::OnceLock::new();
        DESCRIPTOR.get_or_init(Self::descriptor_value)
    }

    fn detect(&self, file: &AdapterFile) -> Vec<Detection> {
        let text = file.text.as_deref().unwrap_or("");
        let Some(kind) = kind_from_signals(&file.filename, &file.mime_type, text) else {
            return Vec::new();
        };
        let reason = match kind {
            Kind::CompositeStatement => "BX Wealth composite withholding statement",
            Kind::CompositeDetail => "BX Wealth composite withholding detail",
            Kind::CarriedEstimate => "BX Wealth carried interest tax estimate",
        };
        vec![Detection {
            adapter_id: self.descriptor().id.clone(),
            confidence: 98,
            reason: reason.to_string(),
        }]
    }

    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch> {
        let text = file.text.as_deref().unwrap_or("");
        match kind_from_signals(&file.filename, &file.mime_type, text) {
            Some(Kind::CompositeStatement) => parse_composite_statement(file),
            Some(Kind::CompositeDetail) => parse_composite_detail(file),
            Some(Kind::CarriedEstimate) => parse_carried_estimate(file),
            None => {
                if file.mime_type == XLSX_MIME && file.bytes.starts_with(b"PK\x03\x04") {
                    parse_composite_detail(file)
                } else if file.mime_type == PDF_MIME && file.bytes.starts_with(b"%PDF") {
                    parse_composite_statement(file)
                } else {
                    let mut batch = ParsedBatch {
                        document_family: "unclassified".to_string(),
                        page_count: Some(1),
                        ..ParsedBatch::default()
                    };
                    batch.issues.push(ImportIssue {
                        kind: "unrecognized_bx_wealth_tax".to_string(),
                        severity: "blocking".to_string(),
                        message: "the document is not a recognized BX Wealth tax statement"
                            .to_string(),
                        details: json!({ "filename": file.filename }),
                    });
                    Ok(batch)
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct DocMeta {
    kind: &'static str,
    family: &'static str,
    form_type: &'static str,
    tax_year: Option<i32>,
    document_date: Option<NaiveDate>,
    investor: Option<String>,
    source_reference: Option<String>,
    filename: String,
    page_count: i32,
}

impl DocMeta {
    fn base_key(&self) -> String {
        let year = self
            .tax_year
            .map(|year| year.to_string())
            .unwrap_or_else(|| "undated".to_string());
        let reference = self.source_reference.as_deref().unwrap_or("unknown");
        format!(
            "bx_wealth_tax:{}:{}:{}:{}",
            self.kind,
            year,
            slug(reference),
            slug(&self.filename)
        )
    }

    fn base_json(&self) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("source".to_string(), json!("bx_wealth_tax"));
        map.insert("document_kind".to_string(), json!(self.kind));
        map.insert("form_type".to_string(), json!(self.form_type));
        map.insert("tax_year".to_string(), json!(self.tax_year));
        map.insert("document_date".to_string(), json!(self.document_date));
        map.insert("investor".to_string(), json!(self.investor));
        map.insert("source_reference".to_string(), json!(self.source_reference));
        map.insert("filename".to_string(), json!(self.filename));
        map.insert("page_count".to_string(), json!(self.page_count));
        map
    }
}

fn new_batch(meta: &DocMeta) -> ParsedBatch {
    ParsedBatch {
        document_family: meta.family.to_string(),
        document_date: meta.document_date,
        tax_year: meta.tax_year,
        page_count: Some(meta.page_count),
        ..ParsedBatch::default()
    }
}

fn make_form_record(meta: &DocMeta, extra: Map<String, Value>) -> CanonicalRecord {
    let mut payload = meta.base_json();
    for (key, value) in extra {
        payload.insert(key, value);
    }
    CanonicalRecord::new(
        "tax_form",
        format!("{}:form", meta.base_key()),
        Value::Object(payload),
    )
}

#[allow(clippy::too_many_arguments)]
fn make_line_record(
    meta: &DocMeta,
    section: &str,
    scope: &str,
    line_item: &str,
    column: &str,
    amount: Decimal,
    jurisdiction: Option<&str>,
    page: Option<i32>,
    extra: &Map<String, Value>,
) -> CanonicalRecord {
    let mut payload = meta.base_json();
    payload.insert(
        "form_natural_key".to_string(),
        json!(format!("{}:form", meta.base_key())),
    );
    payload.insert("section".to_string(), json!(section));
    payload.insert("line_item".to_string(), json!(line_item));
    payload.insert("column".to_string(), json!(column));
    payload.insert("amount".to_string(), json!(amount.to_string()));
    payload.insert("currency".to_string(), json!("USD"));
    payload.insert("jurisdiction".to_string(), json!(jurisdiction));
    payload.insert("source_page".to_string(), json!(page));
    for (key, value) in extra {
        payload.insert(key.clone(), value.clone());
    }
    let natural_key = format!(
        "{}:line:{}:{}:{}:{}",
        meta.base_key(),
        slug(section),
        slug(scope),
        slug(line_item),
        slug(column)
    );
    let mut record = CanonicalRecord::new("tax_line", natural_key, Value::Object(payload));
    record.source_page = page;
    record
}

fn push_issue(
    batch: &mut ParsedBatch,
    kind: &str,
    severity: &str,
    message: impl Into<String>,
    details: Value,
) {
    batch.issues.push(ImportIssue {
        kind: kind.to_string(),
        severity: severity.to_string(),
        message: message.into(),
        details,
    });
}

fn slug(value: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for character in value.chars() {
        if character.is_ascii_alphanumeric() {
            out.push(character.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        "none".to_string()
    } else {
        trimmed.to_string()
    }
}

fn title_case_words(value: &str) -> String {
    value
        .split_whitespace()
        .map(|word| {
            let mut characters = word.chars();
            match characters.next() {
                Some(first) => first
                    .to_uppercase()
                    .chain(characters.flat_map(|character| character.to_lowercase()))
                    .collect(),
                None => String::new(),
            }
        })
        .collect::<Vec<String>>()
        .join(" ")
}

fn filename_reference(filename: &str) -> Option<String> {
    let regex = Regex::new(r"_([A-Za-z]\d{4,})(?:\.[^.]+)?$").ok()?;
    regex
        .captures(filename)?
        .get(1)
        .map(|capture| capture.as_str().to_string())
}

fn filename_year(filename: &str) -> Option<i32> {
    let regex = Regex::new(r"(20\d{2})").ok()?;
    regex
        .captures(filename)?
        .get(1)?
        .as_str()
        .parse::<i32>()
        .ok()
}

fn parse_amount(value: &str) -> Option<Decimal> {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || matches!(trimmed, "-" | "–" | "—")
        || trimmed.eq_ignore_ascii_case("none")
    {
        return Some(Decimal::ZERO);
    }
    let negative = trimmed.starts_with('(') && trimmed.ends_with(')');
    let inner = if negative {
        &trimmed[1..trimmed.len() - 1]
    } else {
        trimmed
    };
    let cleaned = inner.trim().trim_start_matches('$').trim().replace(',', "");
    if cleaned.is_empty() || matches!(cleaned.as_str(), "-" | "–" | "—") {
        return Some(Decimal::ZERO);
    }
    let amount = Decimal::from_str(&cleaned).ok()?;
    Some(if negative { -amount } else { amount })
}

fn pdf_pages(file: &AdapterFile) -> ImportResult<Vec<TextPage>> {
    if file.bytes.starts_with(b"%PDF") {
        let document = extract_pdf_bytes(&file.filename, &file.bytes).map_err(|error| {
            ImportError::Validation(format!("could not extract PDF text: {error}"))
        })?;
        if document.pages.is_empty() {
            return Err(ImportError::Validation(
                "the PDF contained no pages".to_string(),
            ));
        }
        Ok(document.pages)
    } else if let Some(text) = &file.text {
        Ok(vec![TextPage {
            page: 1,
            text: text.clone(),
        }])
    } else {
        Err(ImportError::Validation(
            "the PDF bytes could not be decoded".to_string(),
        ))
    }
}

// ---------------------------------------------------------------------------
// Composite and Withholding Statement PDF
// ---------------------------------------------------------------------------

struct SummaryRowDef {
    label: &'static str,
    section: &'static str,
    jurisdiction: Option<&'static str>,
}

const SUMMARY_COLUMNS: [(&str, &str); 3] = [
    (
        "taxes_paid_on_partners_behalf",
        "Taxes Paid on Partner's Behalf",
    ),
    (
        "current_year_withholding_applied",
        "Current Year Withholding Applied",
    ),
    ("net_due_from_to_partner", "Net Due From/(To) Partner"),
];

const SUMMARY_ROWS: [SummaryRowDef; 10] = [
    SummaryRowDef {
        label: "Composite",
        section: "state_non_resident",
        jurisdiction: Some("state"),
    },
    SummaryRowDef {
        label: "Non-Composite",
        section: "state_non_resident",
        jurisdiction: Some("state"),
    },
    SummaryRowDef {
        label: "Subtotal",
        section: "state_non_resident",
        jurisdiction: Some("state"),
    },
    SummaryRowDef {
        label: "8804, 1042",
        section: "federal",
        jurisdiction: Some("federal"),
    },
    SummaryRowDef {
        label: "Subtotal",
        section: "federal",
        jurisdiction: Some("federal"),
    },
    SummaryRowDef {
        label: "Grand Total",
        section: "grand_total",
        jurisdiction: None,
    },
    SummaryRowDef {
        label: "Previous Overwithholding Utilized",
        section: "summary",
        jurisdiction: None,
    },
    SummaryRowDef {
        label: "Balance Due",
        section: "summary",
        jurisdiction: None,
    },
    SummaryRowDef {
        label: "State Overwithholding",
        section: "summary",
        jurisdiction: Some("state"),
    },
    SummaryRowDef {
        label: "Federal Overwithholding",
        section: "summary",
        jurisdiction: Some("federal"),
    },
];

fn parse_composite_statement(file: &AdapterFile) -> ImportResult<ParsedBatch> {
    let pages = pdf_pages(file)?;
    let full_text = pages
        .iter()
        .map(|page| page.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let tax_year = Regex::new(r"(?i)(20\d{2})\s+tax year statement")
        .ok()
        .and_then(|regex| regex.captures(&full_text))
        .and_then(|captures| captures.get(1))
        .and_then(|value| value.as_str().parse::<i32>().ok())
        .or_else(|| filename_year(&file.filename));
    let investor = full_text.lines().find_map(|line| {
        line.trim()
            .strip_prefix("Investor:")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    });
    let meta = DocMeta {
        kind: "composite_withholding_statement",
        family: "composite_withholding",
        form_type: "Composite and Withholding Statement",
        tax_year,
        document_date: None,
        investor,
        source_reference: filename_reference(&file.filename),
        filename: file.filename.clone(),
        page_count: pages.len() as i32,
    };
    let mut batch = new_batch(&meta);

    let mut value_text = String::new();
    let mut in_values = false;
    for line in full_text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Federal Overwithholding") {
            in_values = true;
            continue;
        }
        if in_values && trimmed.starts_with("This is a summary") {
            break;
        }
        if in_values && !trimmed.is_empty() {
            value_text.push_str(trimmed);
            value_text.push(' ');
        }
    }
    let money = Regex::new(r"\$\s*(-|–|—|\(?[\d,]+(?:\.\d+)?\)?)").expect("money regex");
    let tokens: Vec<&str> = money
        .captures_iter(&value_text)
        .filter_map(|captures| captures.get(1))
        .map(|capture| capture.as_str())
        .collect();
    if tokens.len() != 22 {
        push_issue(
            &mut batch,
            "unrecognized_withholding_statement",
            "blocking",
            format!(
                "expected 22 withholding statement cells but found {}",
                tokens.len()
            ),
            json!({ "filename": file.filename, "expected_cells": 22, "found_cells": tokens.len() }),
        );
        return Ok(batch);
    }

    let mut values: [[Option<Decimal>; 3]; 10] = [[None; 3]; 10];
    let mut position = 0usize;
    for (column, row_count) in [6usize, 6, 10].into_iter().enumerate() {
        for row_values in values.iter_mut().take(row_count) {
            row_values[column] = parse_amount(tokens[position]);
            position += 1;
        }
    }

    let mut rows_json = Vec::new();
    let mut line_records = Vec::new();
    for (row_index, row) in SUMMARY_ROWS.iter().enumerate() {
        let mut cell_map = Map::new();
        for (column_index, (column_key, column_label)) in SUMMARY_COLUMNS.iter().enumerate() {
            let amount = values[row_index][column_index];
            cell_map.insert(
                (*column_key).to_string(),
                amount.map_or(Value::Null, |value| json!(value.to_string())),
            );
            if let Some(amount) = amount
                && !amount.is_zero()
            {
                let empty = Map::new();
                line_records.push(make_line_record(
                    &meta,
                    row.section,
                    row.label,
                    row.label,
                    column_label,
                    amount,
                    row.jurisdiction,
                    Some(1),
                    &empty,
                ));
            }
        }
        rows_json.push(json!({
            "section": row.section,
            "line_item": row.label,
            "values": Value::Object(cell_map),
        }));
    }

    validate_summary_totals(&values, &mut batch);

    let mut extra = Map::new();
    extra.insert(
        "columns".to_string(),
        json!(
            SUMMARY_COLUMNS
                .iter()
                .map(|(key, label)| json!({ "key": key, "label": label }))
                .collect::<Vec<_>>()
        ),
    );
    extra.insert("rows".to_string(), Value::Array(rows_json));
    batch.records.push(make_form_record(&meta, extra));
    batch.records.extend(line_records);
    Ok(batch)
}

fn cell_value(values: &[[Option<Decimal>; 3]; 10], row: usize, column: usize) -> Decimal {
    values
        .get(row)
        .and_then(|row| row.get(column))
        .and_then(|value| *value)
        .unwrap_or(Decimal::ZERO)
}

fn validate_summary_totals(values: &[[Option<Decimal>; 3]; 10], batch: &mut ParsedBatch) {
    let mut compare = |check: &str, expected: Decimal, actual: Decimal, column: usize| {
        if expected != actual {
            push_issue(
                batch,
                "reconciliation_mismatch",
                "warning",
                format!("{check} does not equal the reported total"),
                json!({
                    "check": check,
                    "column": column,
                    "expected": expected.to_string(),
                    "actual": actual.to_string(),
                }),
            );
        }
    };
    for column in 0..3 {
        compare(
            "state_non_resident_subtotal",
            cell_value(values, 0, column) + cell_value(values, 1, column),
            cell_value(values, 2, column),
            column,
        );
        compare(
            "federal_subtotal",
            cell_value(values, 3, column),
            cell_value(values, 4, column),
            column,
        );
        compare(
            "grand_total",
            cell_value(values, 2, column) + cell_value(values, 4, column),
            cell_value(values, 5, column),
            column,
        );
    }
    compare(
        "balance_due",
        cell_value(values, 5, 2) - cell_value(values, 6, 2),
        cell_value(values, 7, 2),
        2,
    );
}

// ---------------------------------------------------------------------------
// Composite and Withholding Detail XLSX
// ---------------------------------------------------------------------------

const DETAIL_AMOUNT_COLUMNS: [(&str, &str); 10] = [
    ("state_liability", "State Liability"),
    ("federal_liability", "Federal Liability"),
    (
        "current_year_withholding_applied_state",
        "Current Year Withholding Applied - State",
    ),
    (
        "current_year_withholding_applied_federal",
        "Current Year Withholding Applied - Federal",
    ),
    (
        "prior_year_overwithholding_applied",
        "Prior Year Overwithholding Applied",
    ),
    ("balance_due", "Balance Due"),
    ("state_withholding", "State Withholding"),
    ("federal_withholding", "Federal Withholding"),
    (
        "current_year_state_overwithholding",
        "Current Year State Overwithholding",
    ),
    (
        "current_year_federal_overwithholding",
        "Current Year Federal Overwithholding",
    ),
];

#[derive(Clone, Copy)]
struct DetailColumns {
    legal_entity: usize,
    ein: usize,
    state_name: usize,
    amounts: [usize; 10],
}

struct DetailEntry {
    legal_entity: String,
    ein: String,
    state_name: String,
    amounts: Vec<Decimal>,
}

fn normalize_xlsx_header(value: &str) -> String {
    value
        .trim()
        .trim_end_matches('*')
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn find_detail_header(rows: &[Vec<String>]) -> Option<(usize, DetailColumns)> {
    rows.iter().enumerate().find_map(|(index, row)| {
        let headers: Vec<String> = row.iter().map(|cell| normalize_xlsx_header(cell)).collect();
        let find = |name: &str| headers.iter().position(|header| header == name);
        let legal_entity = find("legal entity")?;
        let ein = find("ein")?;
        let state_name = find("state name")?;
        let mut amounts = [0usize; 10];
        for (slot, (_, label)) in DETAIL_AMOUNT_COLUMNS.iter().enumerate() {
            let key = normalize_xlsx_header(label);
            amounts[slot] = headers.iter().position(|header| header == &key)?;
        }
        Some((
            index,
            DetailColumns {
                legal_entity,
                ein,
                state_name,
                amounts,
            },
        ))
    })
}

fn parse_composite_detail(file: &AdapterFile) -> ImportResult<ParsedBatch> {
    let mut workbook =
        open_workbook_auto_from_rs(Cursor::new(file.bytes.as_slice())).map_err(|error| {
            ImportError::Validation(format!(
                "could not open withholding detail workbook: {error}"
            ))
        })?;
    let sheet_count = workbook.sheet_names().len() as i32;
    let mut found = None;
    for name in workbook.sheet_names() {
        let range = workbook.worksheet_range(&name).map_err(|error| {
            ImportError::Validation(format!("could not read sheet {name}: {error}"))
        })?;
        let rows: Vec<Vec<String>> = range
            .rows()
            .map(|row| row.iter().map(cell_text).collect())
            .collect();
        if find_detail_header(&rows).is_some() {
            found = Some((name, rows));
            break;
        }
    }

    let (sheet_name, rows) = match found {
        Some(found) => found,
        None => {
            let meta = DocMeta {
                kind: "composite_withholding_detail",
                family: "composite_withholding",
                form_type: "Composite and Withholding Detail",
                tax_year: filename_year(&file.filename),
                document_date: None,
                investor: None,
                source_reference: filename_reference(&file.filename),
                filename: file.filename.clone(),
                page_count: sheet_count,
            };
            let mut batch = new_batch(&meta);
            push_issue(
                &mut batch,
                "unrecognized_withholding_detail",
                "blocking",
                "no Composite and Withholding Detail header row was found",
                json!({ "filename": file.filename }),
            );
            return Ok(batch);
        }
    };

    let Some((header_index, columns)) = find_detail_header(&rows) else {
        return Err(ImportError::Validation(
            "withholding detail header disappeared".to_string(),
        ));
    };
    let mut title: Option<String> = None;
    let mut investor: Option<String> = None;
    for row in rows.iter().take(header_index) {
        for cell in row {
            let text = cell.trim();
            if text.is_empty() {
                continue;
            }
            if title.is_none() {
                title = Some(text.to_string());
            } else if investor.is_none()
                && text.chars().any(|character| character.is_alphabetic())
                && text.chars().any(|character| character.is_lowercase())
                && Some(text) != title.as_deref()
            {
                investor = Some(text.to_string());
            }
        }
    }
    let title_text = title.clone().unwrap_or_default();
    let tax_year = Regex::new(r"(20\d{2})")
        .ok()
        .and_then(|regex| regex.captures(&title_text))
        .and_then(|captures| captures.get(1))
        .and_then(|value| value.as_str().parse::<i32>().ok())
        .or_else(|| filename_year(&file.filename));
    let meta = DocMeta {
        kind: "composite_withholding_detail",
        family: "composite_withholding",
        form_type: "Composite and Withholding Detail",
        tax_year,
        document_date: None,
        investor,
        source_reference: filename_reference(&file.filename),
        filename: file.filename.clone(),
        page_count: sheet_count,
    };
    let mut batch = new_batch(&meta);
    let mut details: Vec<DetailEntry> = Vec::new();
    let mut grand_totals: Option<Vec<Decimal>> = None;

    for (row_index, row) in rows.iter().enumerate().skip(header_index + 1) {
        let cell = |column: usize| {
            row.get(column)
                .map(String::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let legal_entity = cell(columns.legal_entity);
        if legal_entity.is_empty() {
            continue;
        }
        let ein = cell(columns.ein);
        let state_name = cell(columns.state_name);
        let is_grand_total = legal_entity.eq_ignore_ascii_case("grand total");
        if !is_grand_total && ein.is_empty() {
            continue;
        }
        let mut amounts = Vec::with_capacity(DETAIL_AMOUNT_COLUMNS.len());
        for (slot, (field, _)) in DETAIL_AMOUNT_COLUMNS.iter().enumerate() {
            let raw = cell(columns.amounts[slot]);
            match parse_amount(&raw) {
                Some(amount) => amounts.push(amount),
                None => {
                    push_issue(
                        &mut batch,
                        "unparsed_amount",
                        "blocking",
                        format!("{field} is not a number in row {}", row_index + 1),
                        json!({
                            "row": row_index + 1,
                            "field": field,
                            "value": raw,
                        }),
                    );
                    amounts.push(Decimal::ZERO);
                }
            }
        }
        if is_grand_total {
            grand_totals = Some(amounts);
        } else {
            details.push(DetailEntry {
                legal_entity,
                ein,
                state_name,
                amounts,
            });
        }
    }

    if details.is_empty() {
        push_issue(
            &mut batch,
            "no_rows",
            "blocking",
            "the withholding detail workbook contained no entity rows",
            json!({ "filename": file.filename, "sheet": sheet_name }),
        );
    }
    if let Some(totals) = &grand_totals {
        for (slot, (field, _)) in DETAIL_AMOUNT_COLUMNS.iter().enumerate() {
            let expected = details
                .iter()
                .map(|detail| detail.amounts[slot])
                .sum::<Decimal>();
            let actual = totals[slot];
            if expected != actual {
                push_issue(
                    &mut batch,
                    "reconciliation_mismatch",
                    "warning",
                    format!("{field} grand total does not equal the sum of detail rows"),
                    json!({
                        "field": field,
                        "expected": expected.to_string(),
                        "actual": actual.to_string(),
                    }),
                );
            }
        }
    } else if !details.is_empty() {
        push_issue(
            &mut batch,
            "missing_grand_total",
            "warning",
            "the withholding detail workbook has no Grand Total row",
            json!({ "filename": file.filename, "sheet": sheet_name }),
        );
    }

    let mut row_payloads = Vec::new();
    let mut line_records = Vec::new();
    for detail in &details {
        let mut amount_map = Map::new();
        for (slot, (key, label)) in DETAIL_AMOUNT_COLUMNS.iter().enumerate() {
            let amount = detail.amounts[slot];
            amount_map.insert((*key).to_string(), json!(amount.to_string()));
            if !amount.is_zero() {
                let mut line_extra = Map::new();
                line_extra.insert("legal_entity".to_string(), json!(detail.legal_entity));
                line_extra.insert("ein".to_string(), json!(detail.ein));
                line_extra.insert("state_name".to_string(), json!(detail.state_name));
                let scope = format!(
                    "{}:{}:{}",
                    detail.ein, detail.state_name, detail.legal_entity
                );
                line_records.push(make_line_record(
                    &meta,
                    "entity_detail",
                    &scope,
                    &detail.state_name,
                    label,
                    amount,
                    detail_jurisdiction(key),
                    Some(1),
                    &line_extra,
                ));
            }
        }
        row_payloads.push(json!({
            "legal_entity": detail.legal_entity,
            "ein": detail.ein,
            "state_name": detail.state_name,
            "amounts": Value::Object(amount_map),
        }));
    }
    let grand_total_payload = grand_totals.as_ref().map(|totals| {
        let mut amount_map = Map::new();
        for (slot, (key, label)) in DETAIL_AMOUNT_COLUMNS.iter().enumerate() {
            let amount = totals[slot];
            amount_map.insert((*key).to_string(), json!(amount.to_string()));
            if !amount.is_zero() {
                let empty = Map::new();
                line_records.push(make_line_record(
                    &meta,
                    "grand_total",
                    "grand-total",
                    "Grand Total",
                    label,
                    amount,
                    detail_jurisdiction(key),
                    Some(1),
                    &empty,
                ));
            }
        }
        Value::Object(amount_map)
    });

    let mut extra = Map::new();
    extra.insert("sheet".to_string(), json!(sheet_name));
    extra.insert("detail_rows".to_string(), Value::Array(row_payloads));
    extra.insert(
        "grand_total".to_string(),
        grand_total_payload.unwrap_or(Value::Null),
    );
    extra.insert(
        "columns".to_string(),
        json!(
            DETAIL_AMOUNT_COLUMNS
                .iter()
                .map(|(key, label)| json!({ "key": key, "label": label }))
                .collect::<Vec<_>>()
        ),
    );
    batch.records.push(make_form_record(&meta, extra));
    batch.records.extend(line_records);
    Ok(batch)
}

fn detail_jurisdiction(field: &str) -> Option<&'static str> {
    match field {
        "state_liability"
        | "current_year_withholding_applied_state"
        | "state_withholding"
        | "current_year_state_overwithholding" => Some("state"),
        "federal_liability"
        | "current_year_withholding_applied_federal"
        | "federal_withholding"
        | "current_year_federal_overwithholding" => Some("federal"),
        _ => None,
    }
}

fn cell_text(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(value) => value.clone(),
        Data::Float(value) => value.to_string(),
        Data::Int(value) => value.to_string(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => {
            let (year, month, day, ..) = value.to_ymd_hms_milli();
            NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32)
                .map(|date| date.to_string())
                .unwrap_or_else(|| value.as_f64().to_string())
        }
        Data::DateTimeIso(value) => value.clone(),
        Data::DurationIso(value) => value.clone(),
        Data::Error(value) => format!("{value:?}"),
    }
}

// ---------------------------------------------------------------------------
// Carried Interest and Side-by-Side Combined Tax Estimates PDF
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct RowDef {
    label: &'static str,
}

#[derive(Clone, Copy)]
struct ColumnDef {
    key: &'static str,
    label: &'static str,
}

const INCOME_ROWS: [RowDef; 14] = [
    RowDef {
        label: "Ordinary Income/(Loss)",
    },
    RowDef {
        label: "Passive Income/(Loss)",
    },
    RowDef {
        label: "Portfolio Income/(Loss)",
    },
    RowDef {
        label: "Qualified Dividend Income (QDI)",
    },
    RowDef {
        label: "Passive Short Term Capital Gain/(Loss)",
    },
    RowDef {
        label: "Passive Long Term Capital Gain/(Loss)",
    },
    RowDef {
        label: "Passive Long Term Capital Gain/(Loss) held >1 yr & <=3 yrs-Promote",
    },
    RowDef {
        label: "Portfolio Short Term Capital Gain/(Loss)",
    },
    RowDef {
        label: "Portfolio Long Term Capital Gain/(Loss)",
    },
    RowDef {
        label: "Portfolio Long Term Capital Gain/(Loss) held >1 yr & <=3 yrs-Promote",
    },
    RowDef {
        label: "Total Income/(Loss)",
    },
    RowDef {
        label: "Effectively Connected Income (ECI)",
    },
    RowDef {
        label: "Fixed, Determinable, Annual, Periodical (FDAP) Income",
    },
    RowDef {
        label: "Unrelated Business Taxable Income (UBTI)",
    },
];

const OVERVIEW_COLUMNS: [ColumnDef; 5] = [
    ColumnDef {
        key: "private_equity",
        label: "Private Equity",
    },
    ColumnDef {
        key: "total_real_estate",
        label: "Total Real Estate",
    },
    ColumnDef {
        key: "bxma",
        label: "BXMA",
    },
    ColumnDef {
        key: "other",
        label: "Other",
    },
    ColumnDef {
        key: "grand_total",
        label: "Grand Total",
    },
];

const PE_DETAIL_COLUMNS: [ColumnDef; 4] = [
    ColumnDef {
        key: "private_equity",
        label: "Private Equity",
    },
    ColumnDef {
        key: "bip",
        label: "BIP",
    },
    ColumnDef {
        key: "btof",
        label: "BTOF",
    },
    ColumnDef {
        key: "bxg",
        label: "BXG",
    },
];

const PE_CONTINUATION_COLUMNS: [ColumnDef; 4] = [
    ColumnDef {
        key: "life_sciences",
        label: "Life Sciences",
    },
    ColumnDef {
        key: "strategic_partners",
        label: "Strategic Partners",
    },
    ColumnDef {
        key: "pe_retail",
        label: "PE Retail",
    },
    ColumnDef {
        key: "total_private_equity",
        label: "Total Private Equity",
    },
];

const RE_DETAIL_COLUMNS: [ColumnDef; 5] = [
    ColumnDef {
        key: "real_estate",
        label: "Real Estate",
    },
    ColumnDef {
        key: "bpp",
        label: "BPP",
    },
    ColumnDef {
        key: "breds",
        label: "BREDS",
    },
    ColumnDef {
        key: "breit",
        label: "BREIT",
    },
    ColumnDef {
        key: "total_real_estate",
        label: "Total Real Estate",
    },
];

struct Grid {
    columns: &'static [ColumnDef],
    rows: Vec<Option<Vec<Decimal>>>,
    page: u32,
}

impl Grid {
    fn cell(&self, row: usize, column: usize) -> Option<Decimal> {
        self.rows.get(row)?.as_ref()?.get(column).copied()
    }
}

fn normalize_label(value: &str) -> String {
    let mut normalized = value
        .trim()
        .to_lowercase()
        .replace(['–', '—'], "-")
        .replace('≤', "<=")
        .replace(['’', '‘'], "'")
        .replace(['“', '”'], "\"");
    loop {
        let trimmed = normalized.trim_end();
        if let Some(stripped) = trimmed.strip_suffix('*') {
            normalized = stripped.trim_end().to_string();
            continue;
        }
        if trimmed.ends_with(')')
            && let Some(open) = trimmed.rfind('(')
        {
            let inside = &trimmed[open + 1..trimmed.len() - 1];
            if !inside.is_empty() && inside.chars().all(|character| character.is_ascii_digit()) {
                normalized = trimmed[..open].trim_end().to_string();
                continue;
            }
        }
        normalized = trimmed.to_string();
        break;
    }
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_value_token(token: &str) -> bool {
    let trimmed = token.trim();
    if matches!(trimmed, "-" | "–" | "—") || trimmed.eq_ignore_ascii_case("none") {
        return true;
    }
    let inner = trimmed
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
        .unwrap_or(trimmed)
        .trim_start_matches('$');
    !inner.is_empty()
        && inner
            .chars()
            .all(|character| character.is_ascii_digit() || matches!(character, ',' | '.' | '-'))
        && inner.chars().any(|character| character.is_ascii_digit())
}

fn split_label_values(line: &str) -> Option<(String, Vec<&str>)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let mut first_value = words.len();
    while first_value > 0 && is_value_token(words[first_value - 1]) {
        first_value -= 1;
    }
    if first_value == 0 || first_value == words.len() {
        return None;
    }
    Some((
        words[..first_value].join(" "),
        words[first_value..].to_vec(),
    ))
}

fn split_label_and_exact_values(line: &str, value_count: usize) -> Option<(String, Vec<&str>)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    if words.len() <= value_count {
        return None;
    }
    let split = words.len() - value_count;
    let values = &words[split..];
    if !values.iter().all(|token| is_value_token(token)) {
        return None;
    }
    Some((words[..split].join(" "), values.to_vec()))
}

fn parse_grid(
    page_text: &str,
    columns: &'static [ColumnDef],
    section: &str,
    page: u32,
    batch: &mut ParsedBatch,
) -> Grid {
    let mut rows: Vec<Option<Vec<Decimal>>> = vec![None; INCOME_ROWS.len()];
    for line in page_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((raw_label, tokens)) = split_label_and_exact_values(trimmed, columns.len()) else {
            continue;
        };
        let normalized = normalize_label(&raw_label);
        let Some(row_index) = INCOME_ROWS
            .iter()
            .position(|row| normalize_label(row.label) == normalized)
        else {
            continue;
        };
        if rows[row_index].is_some() {
            continue;
        }
        let mut values = Vec::with_capacity(columns.len());
        let mut parsed = true;
        for token in tokens {
            match parse_amount(token) {
                Some(value) => values.push(value),
                None => {
                    parsed = false;
                    push_issue(
                        batch,
                        "unparsed_amount",
                        "blocking",
                        format!("unrecognized amount {token} in {section}"),
                        json!({ "section": section, "page": page, "line": trimmed, "token": token }),
                    );
                }
            }
        }
        if parsed {
            rows[row_index] = Some(values);
        }
    }
    let missing: Vec<&str> = INCOME_ROWS
        .iter()
        .enumerate()
        .filter(|(index, _)| rows[*index].is_none())
        .map(|(_, row)| row.label)
        .collect();
    if !missing.is_empty() {
        push_issue(
            batch,
            "missing_rows",
            "blocking",
            format!("{section} is missing expected income rows"),
            json!({ "section": section, "page": page, "missing": missing }),
        );
    }
    Grid {
        columns,
        rows,
        page,
    }
}

fn grid_json(grid: &Grid) -> Value {
    let rows = INCOME_ROWS
        .iter()
        .enumerate()
        .map(|(row_index, row)| {
            let mut values = Map::new();
            for (column_index, column) in grid.columns.iter().enumerate() {
                let value = grid
                    .rows
                    .get(row_index)
                    .and_then(|values| values.as_ref())
                    .and_then(|values| values.get(column_index))
                    .map(|amount| json!(amount.to_string()))
                    .unwrap_or(Value::Null);
                values.insert(column.key.to_string(), value);
            }
            json!({
                "line_item": row.label,
                "values": Value::Object(values),
            })
        })
        .collect::<Vec<_>>();
    json!({
        "page": grid.page,
        "columns": grid.columns.iter().map(|column| json!({
            "key": column.key,
            "label": column.label,
        })).collect::<Vec<_>>(),
        "rows": rows,
    })
}

#[allow(clippy::too_many_arguments)]
fn push_grid_lines(
    grid: &Grid,
    meta: &DocMeta,
    section: &str,
    line_records: &mut Vec<CanonicalRecord>,
) {
    for (row_index, row) in INCOME_ROWS.iter().enumerate() {
        let Some(values) = grid.rows.get(row_index).and_then(|values| values.as_ref()) else {
            continue;
        };
        for (column_index, column) in grid.columns.iter().enumerate() {
            let Some(amount) = values.get(column_index).copied() else {
                continue;
            };
            if amount.is_zero() {
                continue;
            }
            let empty = Map::new();
            line_records.push(make_line_record(
                meta,
                section,
                row.label,
                row.label,
                column.label,
                amount,
                None,
                Some(grid.page as i32),
                &empty,
            ));
        }
    }
}

fn compare_value(
    batch: &mut ParsedBatch,
    check: &str,
    detail: &str,
    expected: Decimal,
    actual: Decimal,
) {
    if expected != actual {
        push_issue(
            batch,
            "reconciliation_mismatch",
            "warning",
            format!("{check} does not reconcile"),
            json!({
                "check": check,
                "detail": detail,
                "expected": expected.to_string(),
                "actual": actual.to_string(),
            }),
        );
    }
}

fn parse_carried_estimate(file: &AdapterFile) -> ImportResult<ParsedBatch> {
    let pages = pdf_pages(file)?;
    let full_text = pages
        .iter()
        .map(|page| page.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let tax_year = Regex::new(r"(?i)tax year\s+(20\d{2})")
        .ok()
        .and_then(|regex| regex.captures(&full_text))
        .and_then(|captures| captures.get(1))
        .and_then(|value| value.as_str().parse::<i32>().ok())
        .or_else(|| filename_year(&file.filename));
    let document_date = crate::bx_wealth::parse::parse_long_date(&pages[0].text).or_else(|| {
        pages
            .iter()
            .find_map(|page| crate::bx_wealth::parse::parse_long_date(&page.text))
    });
    let investor = pages.iter().find_map(|page| {
        page.text.lines().find_map(|line| {
            let prefix = line
                .trim()
                .strip_suffix("TRADE SECRET & CONFIDENTIAL")?
                .trim();
            if !prefix.is_empty()
                && prefix.chars().all(|character| {
                    character.is_uppercase() || matches!(character, ' ' | '.' | '\'' | '-')
                })
            {
                Some(title_case_words(prefix))
            } else {
                None
            }
        })
    });
    let meta = DocMeta {
        kind: "carried_interest_tax_estimate",
        family: "carried_interest_tax_estimate",
        form_type: "Carried Interest and Side-by-Side Combined Tax Estimates",
        tax_year,
        document_date,
        investor,
        source_reference: filename_reference(&file.filename),
        filename: file.filename.clone(),
        page_count: pages.len() as i32,
    };
    let mut batch = new_batch(&meta);
    let mut overview: Option<Grid> = None;
    let mut pe_grids: Vec<Grid> = Vec::new();
    let mut re_grid: Option<Grid> = None;

    for page in &pages {
        let lower = page.text.to_lowercase();
        if lower.contains("line item") && lower.contains("private equity detail") {
            let continuation =
                lower.contains("total private equity") || lower.contains("strategic partners");
            let columns: &'static [ColumnDef] = if continuation {
                &PE_CONTINUATION_COLUMNS
            } else {
                &PE_DETAIL_COLUMNS
            };
            let section = if continuation {
                "private_equity_detail_continuation"
            } else {
                "private_equity_detail"
            };
            let grid = parse_grid(&page.text, columns, section, page.page, &mut batch);
            pe_grids.push(grid);
        } else if lower.contains("line item")
            && lower.contains("real estate detail")
            && lower.contains("total real estate")
        {
            let grid = parse_grid(
                &page.text,
                &RE_DETAIL_COLUMNS,
                "real_estate_detail",
                page.page,
                &mut batch,
            );
            re_grid = Some(grid);
        } else if lower.contains("line item")
            && lower.contains("total real estate")
            && !lower.contains("private equity detail")
            && !lower.contains("real estate detail")
        {
            let grid = parse_grid(
                &page.text,
                &OVERVIEW_COLUMNS,
                "overview",
                page.page,
                &mut batch,
            );
            overview = Some(grid);
        }
    }

    if overview.is_none() {
        push_issue(
            &mut batch,
            "missing_section",
            "blocking",
            "the carried-interest overview table was not found",
            json!({ "filename": file.filename }),
        );
    }
    if pe_grids.is_empty() {
        push_issue(
            &mut batch,
            "missing_section",
            "blocking",
            "the private equity detail tables were not found",
            json!({ "filename": file.filename }),
        );
    }
    if re_grid.is_none() {
        push_issue(
            &mut batch,
            "missing_section",
            "blocking",
            "the real estate detail table was not found",
            json!({ "filename": file.filename }),
        );
    }

    let mut ptet: BTreeMap<String, (Option<Decimal>, Option<Decimal>)> = BTreeMap::new();
    let mut ptet_cash: Option<Decimal> = None;
    for line in full_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((raw_label, tokens)) = split_label_values(trimmed) else {
            continue;
        };
        let normalized = normalize_label(&raw_label);
        if normalized.contains("cash withheld for ptet") && tokens.len() == 1 {
            if let Some(value) = parse_amount(tokens[0]) {
                ptet_cash = Some(value);
            }
            continue;
        }
        let suffix = if normalized.ends_with(" ptet tax credit") {
            Some((" ptet tax credit", true))
        } else if normalized.ends_with(" ptet deduction") {
            Some((" ptet deduction", false))
        } else if normalized.ends_with(" ptet credit") {
            Some((" ptet credit", true))
        } else {
            None
        };
        let Some((suffix, is_credit)) = suffix else {
            continue;
        };
        if tokens.len() != 1 {
            continue;
        }
        let jurisdiction_raw = normalized.trim_end_matches(suffix).trim();
        if jurisdiction_raw.is_empty() {
            continue;
        }
        let jurisdiction = title_case_words(jurisdiction_raw);
        let Some(value) = parse_amount(tokens[0]) else {
            push_issue(
                &mut batch,
                "unparsed_amount",
                "blocking",
                format!("unrecognized PTET amount for {jurisdiction}"),
                json!({ "line": trimmed, "token": tokens[0] }),
            );
            continue;
        };
        let entry = ptet.entry(jurisdiction).or_insert((None, None));
        if is_credit {
            entry.1 = Some(value);
        } else {
            entry.0 = Some(value);
        }
    }
    if ptet.is_empty() {
        push_issue(
            &mut batch,
            "missing_section",
            "warning",
            "no PTET deduction or credit lines were found",
            json!({ "filename": file.filename }),
        );
    }

    let mut pfic: Vec<(String, Decimal)> = Vec::new();
    let mut last_nonempty = String::new();
    for page in &pages {
        for line in page.text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with("Estimated Fair Market Value of your PFIC stock") {
                let amount_text = trimmed
                    .rsplit_once(':')
                    .map(|(_, value)| value.trim())
                    .unwrap_or("");
                match parse_amount(amount_text) {
                    Some(value) if !last_nonempty.is_empty() => {
                        pfic.push((last_nonempty.clone(), value));
                    }
                    Some(_) => {}
                    None => push_issue(
                        &mut batch,
                        "unparsed_amount",
                        "warning",
                        format!("unrecognized PFIC fair market value for {last_nonempty}"),
                        json!({ "entity": last_nonempty, "value": amount_text }),
                    ),
                }
                continue;
            }
            last_nonempty = trimmed.to_string();
        }
    }
    if pfic.is_empty() && full_text.to_lowercase().contains("pfic") {
        push_issue(
            &mut batch,
            "missing_section",
            "warning",
            "no PFIC fair market values were found",
            json!({ "filename": file.filename }),
        );
    }

    let mut firpta: Option<Decimal> = None;
    let mut breit_proceeds: Option<Decimal> = None;
    for page in &pages {
        for line in page.text.lines() {
            let trimmed = line.trim();
            if firpta.is_none()
                && trimmed.contains("FIRPTA")
                && trimmed.contains("liquidation")
                && let Some((_, value)) = trimmed.rsplit_once(':')
            {
                firpta = parse_amount(value);
            }
            if breit_proceeds.is_none()
                && trimmed.contains("Sale of Partnership Interest Cash Proceed")
                && let Some((_, value)) = trimmed.rsplit_once(':')
            {
                breit_proceeds = parse_amount(value);
            }
        }
    }

    let mut line_records = Vec::new();
    if let Some(grid) = &overview {
        push_grid_lines(grid, &meta, "overview", &mut line_records);
    }
    for grid in &pe_grids {
        let section = if is_pe_continuation(grid) {
            "private_equity_detail_continuation"
        } else {
            "private_equity_detail"
        };
        push_grid_lines(grid, &meta, section, &mut line_records);
    }
    if let Some(grid) = &re_grid {
        push_grid_lines(grid, &meta, "real_estate_detail", &mut line_records);
    }
    for (jurisdiction, (deduction, credit)) in &ptet {
        let mut extra = Map::new();
        extra.insert("state".to_string(), json!(jurisdiction));
        for (amount, field, label) in [
            (*deduction, "deduction", "PTET Deduction"),
            (*credit, "credit", "PTET Credit"),
        ] {
            if let Some(amount) = amount
                && !amount.is_zero()
            {
                line_records.push(make_line_record(
                    &meta,
                    "ptet",
                    jurisdiction,
                    label,
                    field,
                    amount,
                    Some("state"),
                    None,
                    &extra,
                ));
            }
        }
    }
    if let Some(amount) = ptet_cash
        && !amount.is_zero()
    {
        let empty = Map::new();
        line_records.push(make_line_record(
            &meta,
            "ptet",
            "all",
            "Cash withheld for PTET",
            "cash_withheld",
            amount,
            None,
            None,
            &empty,
        ));
    }
    for (entity, value) in &pfic {
        if !value.is_zero() {
            let mut extra = Map::new();
            extra.insert("entity".to_string(), json!(entity));
            line_records.push(make_line_record(
                &meta,
                "pfic_fair_market_values",
                entity,
                "Estimated Fair Market Value",
                "pfic",
                *value,
                None,
                None,
                &extra,
            ));
        }
    }
    if let Some(amount) = firpta
        && !amount.is_zero()
    {
        let empty = Map::new();
        line_records.push(make_line_record(
            &meta,
            "real_estate_detail",
            "firpta_eci",
            "FIRPTA/ECI long-term gain upon REIT liquidation",
            "amount",
            amount,
            None,
            None,
            &empty,
        ));
    }
    if let Some(amount) = breit_proceeds
        && !amount.is_zero()
    {
        let empty = Map::new();
        line_records.push(make_line_record(
            &meta,
            "breit_promote_cash_election",
            "all",
            "Sale of Partnership Interest Cash Proceed",
            "amount",
            amount,
            None,
            None,
            &empty,
        ));
    }

    reconcile_carried(&overview, &pe_grids, &re_grid, &mut batch);

    let mut ptet_json = Map::new();
    for (jurisdiction, (deduction, credit)) in &ptet {
        ptet_json.insert(
            jurisdiction.clone(),
            json!({
                "deduction": deduction.map(|value| value.to_string()),
                "credit": credit.map(|value| value.to_string()),
            }),
        );
    }
    let mut extra = Map::new();
    extra.insert(
        "overview".to_string(),
        overview.as_ref().map(grid_json).unwrap_or(Value::Null),
    );
    extra.insert(
        "private_equity_detail".to_string(),
        Value::Array(pe_grids.iter().map(grid_json).collect()),
    );
    extra.insert(
        "real_estate_detail".to_string(),
        re_grid
            .as_ref()
            .map(|grid| {
                let mut value = grid_json(grid);
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "firpta_eci_long_term_gain".to_string(),
                        json!(firpta.map(|amount| amount.to_string())),
                    );
                }
                value
            })
            .unwrap_or(Value::Null),
    );
    extra.insert(
        "ptet".to_string(),
        json!({
            "jurisdictions": Value::Object(ptet_json),
            "cash_withheld_for_ptet": ptet_cash.map(|value| value.to_string()),
        }),
    );
    extra.insert(
        "pfic_fair_market_values".to_string(),
        json!(
            pfic.iter()
                .map(|(entity, value)| json!({
                    "entity": entity,
                    "estimated_fair_market_value": value.to_string(),
                }))
                .collect::<Vec<_>>()
        ),
    );
    extra.insert(
        "breit_promote_cash_election".to_string(),
        json!({
            "sale_of_partnership_interest_cash_proceeds": breit_proceeds.map(|value| value.to_string()),
        }),
    );
    batch.records.push(make_form_record(&meta, extra));
    batch.records.extend(line_records);
    Ok(batch)
}

fn is_pe_continuation(grid: &Grid) -> bool {
    grid.columns
        .iter()
        .any(|column| column.key == "total_private_equity")
}

fn reconcile_carried(
    overview: &Option<Grid>,
    pe_grids: &[Grid],
    re_grid: &Option<Grid>,
    batch: &mut ParsedBatch,
) {
    let pe_continuation = pe_grids.iter().find(|grid| is_pe_continuation(grid));

    if let (Some(overview), Some(continuation)) = (overview, pe_continuation) {
        for (row_index, row) in INCOME_ROWS.iter().enumerate() {
            if let (Some(overview_pe), Some(detail_total)) =
                (overview.cell(row_index, 0), continuation.cell(row_index, 3))
            {
                compare_value(
                    batch,
                    "private_equity_overview_vs_detail",
                    row.label,
                    detail_total,
                    overview_pe,
                );
            }
            let mut component_sum = Decimal::ZERO;
            let mut complete = true;
            for grid in pe_grids {
                if is_pe_continuation(grid) {
                    for column in 0..3 {
                        match grid.cell(row_index, column) {
                            Some(value) => component_sum += value,
                            None => complete = false,
                        }
                    }
                } else {
                    for column in 0..4 {
                        match grid.cell(row_index, column) {
                            Some(value) => component_sum += value,
                            None => complete = false,
                        }
                    }
                }
            }
            if complete && let Some(detail_total) = continuation.cell(row_index, 3) {
                compare_value(
                    batch,
                    "private_equity_components_vs_total",
                    row.label,
                    component_sum,
                    detail_total,
                );
            }
        }
    }

    if let (Some(overview), Some(re_grid)) = (overview, re_grid) {
        for (row_index, row) in INCOME_ROWS.iter().enumerate() {
            if let (Some(overview_re), Some(detail_total)) =
                (overview.cell(row_index, 1), re_grid.cell(row_index, 4))
            {
                compare_value(
                    batch,
                    "real_estate_overview_vs_detail",
                    row.label,
                    detail_total,
                    overview_re,
                );
            }
            let mut component_sum = Decimal::ZERO;
            let mut complete = true;
            for column in 0..4 {
                match re_grid.cell(row_index, column) {
                    Some(value) => component_sum += value,
                    None => complete = false,
                }
            }
            if complete && let Some(detail_total) = re_grid.cell(row_index, 4) {
                compare_value(
                    batch,
                    "real_estate_components_vs_total",
                    row.label,
                    component_sum,
                    detail_total,
                );
            }
        }
    }

    if let Some(overview) = overview {
        for (row_index, row) in INCOME_ROWS.iter().enumerate() {
            let parts = (0..4)
                .map(|column| overview.cell(row_index, column))
                .collect::<Option<Vec<_>>>();
            if let (Some(parts), Some(reported)) = (parts, overview.cell(row_index, 4)) {
                let expected = parts.into_iter().sum::<Decimal>();
                compare_value(batch, "overview_grand_total", row.label, expected, reported);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use calamine::{CellErrorType, ExcelDateTime, ExcelDateTimeType};

    fn adapter() -> BxWealthTaxAdapter {
        BxWealthTaxAdapter
    }

    fn text_file(filename: &str, mime: &str, text: &str) -> AdapterFile {
        AdapterFile {
            filename: filename.to_string(),
            mime_type: mime.to_string(),
            bytes: Vec::new(),
            text: Some(text.to_string()),
        }
    }

    fn xlsx_file(filename: &str, bytes: &[u8]) -> AdapterFile {
        AdapterFile {
            filename: filename.to_string(),
            mime_type: XLSX_MIME.to_string(),
            bytes: bytes.to_vec(),
            text: None,
        }
    }

    fn dec(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    #[test]
    fn kind_signals_cover_filename_and_text_variants() {
        assert_eq!(
            kind_from_signals("Composite and Withholding Detail.xlsx", XLSX_MIME, ""),
            Some(Kind::CompositeDetail)
        );
        assert_eq!(
            kind_from_signals("withholding detail.xlsx", XLSX_MIME, ""),
            Some(Kind::CompositeDetail)
        );
        assert_eq!(kind_from_signals("other.xlsx", XLSX_MIME, "anything"), None);
        assert_eq!(
            kind_from_signals("x.pdf", "text/plain", "withholding detail"),
            None
        );
        assert_eq!(
            kind_from_signals("Carried Interest side-by-side.pdf", PDF_MIME, ""),
            Some(Kind::CarriedEstimate)
        );
        assert_eq!(
            kind_from_signals("Carried Interest tax estimates.pdf", PDF_MIME, ""),
            Some(Kind::CarriedEstimate)
        );
        assert_eq!(
            kind_from_signals(
                "statement.pdf",
                PDF_MIME,
                "CARRIED INTEREST & SIDE BY SIDE TAX ESTIMATES"
            ),
            Some(Kind::CarriedEstimate)
        );
        assert_eq!(
            kind_from_signals(
                "statement.pdf",
                PDF_MIME,
                "carried interest and side by side"
            ),
            Some(Kind::CarriedEstimate)
        );
        assert_eq!(
            kind_from_signals("Composite withholding.pdf", PDF_MIME, ""),
            Some(Kind::CompositeStatement)
        );
        assert_eq!(
            kind_from_signals("statement.pdf", PDF_MIME, "partnership withholding taxes"),
            Some(Kind::CompositeStatement)
        );
        assert_eq!(
            kind_from_signals(
                "statement.pdf",
                PDF_MIME,
                "Composite schedule and WITHHOLDING summary"
            ),
            Some(Kind::CompositeStatement)
        );
        assert_eq!(
            kind_from_signals("statement.pdf", PDF_MIME, "unrelated tax document"),
            None
        );
    }

    #[test]
    fn descriptor_and_detection_report_each_kind() {
        let adapter = adapter();
        assert_eq!(adapter.descriptor().id, ADAPTER_ID);
        assert_eq!(
            adapter.detect(&text_file(
                "Composite Withholding.pdf",
                PDF_MIME,
                "unrelated"
            ))[0]
                .reason,
            "BX Wealth composite withholding statement"
        );
        assert_eq!(
            adapter.detect(&text_file("Withholding Detail.xlsx", XLSX_MIME, ""))[0].reason,
            "BX Wealth composite withholding detail"
        );
        assert_eq!(
            adapter.detect(&text_file(
                "Carried Interest side-by-side.pdf",
                PDF_MIME,
                ""
            ))[0]
                .reason,
            "BX Wealth carried interest tax estimate"
        );
        let mut plain = text_file("notes.pdf", PDF_MIME, "nothing");
        plain.text = None;
        assert!(adapter.detect(&plain).is_empty());
    }

    #[test]
    fn parse_fallbacks_and_unrecognized_documents() {
        let adapter = adapter();
        let unrecognized = AdapterFile {
            filename: "random.bin".to_string(),
            mime_type: "application/octet-stream".to_string(),
            bytes: b"not a document".to_vec(),
            text: None,
        };
        let batch = adapter.parse(&unrecognized).unwrap();
        assert_eq!(batch.document_family, "unclassified");
        assert_eq!(batch.issues.len(), 1);
        assert_eq!(batch.issues[0].kind, "unrecognized_bx_wealth_tax");

        let malformed_pdf = AdapterFile {
            filename: "statement.pdf".to_string(),
            mime_type: PDF_MIME.to_string(),
            bytes: b"%PDF-1.4 broken".to_vec(),
            text: None,
        };
        assert!(matches!(
            adapter.parse(&malformed_pdf),
            Err(ImportError::Validation(_))
        ));

        let malformed_xlsx = AdapterFile {
            filename: "detail.xlsx".to_string(),
            mime_type: XLSX_MIME.to_string(),
            bytes: b"PK\x03\x04 broken".to_vec(),
            text: None,
        };
        assert!(matches!(
            adapter.parse(&malformed_xlsx),
            Err(ImportError::Validation(_))
        ));
    }

    #[test]
    fn formatting_helpers_cover_edge_cases() {
        assert_eq!(slug("Hello, World!! -- x"), "hello-world-x");
        assert_eq!(slug("!!!"), "none");
        assert_eq!(title_case_words("  JANE   DOE "), "Jane Doe");
        assert_eq!(
            filename_reference("report_M21944143.pdf"),
            Some("M21944143".into())
        );
        assert_eq!(
            filename_reference("report_M21944143"),
            Some("M21944143".into())
        );
        assert_eq!(filename_reference("report.pdf"), None);
        assert_eq!(filename_year("2024 statement"), Some(2024));
        assert_eq!(filename_year("statement"), None);
        assert_eq!(filename_year("1234 statement"), None);

        assert_eq!(parse_amount(""), Some(Decimal::ZERO));
        assert_eq!(parse_amount("-"), Some(Decimal::ZERO));
        assert_eq!(parse_amount("–"), Some(Decimal::ZERO));
        assert_eq!(parse_amount("—"), Some(Decimal::ZERO));
        assert_eq!(parse_amount("None"), Some(Decimal::ZERO));
        assert_eq!(parse_amount(" $ "), Some(Decimal::ZERO));
        assert_eq!(parse_amount("$1,234.50"), Some(dec("1234.50")));
        assert_eq!(parse_amount("(1,000.25)"), Some(dec("-1000.25")));
        assert_eq!(parse_amount("nonsense"), None);
    }

    #[test]
    fn meta_records_and_batch_assembly() {
        let meta = DocMeta {
            kind: "kind",
            family: "family",
            form_type: "Form",
            tax_year: Some(2024),
            document_date: NaiveDate::from_ymd_opt(2025, 1, 2),
            investor: Some("Jane Doe".into()),
            source_reference: Some("M1234".into()),
            filename: "file_2024.pdf".into(),
            page_count: 2,
        };
        assert_eq!(
            meta.base_key(),
            "bx_wealth_tax:kind:2024:m1234:file-2024-pdf"
        );
        assert_eq!(meta.base_json()["source"], "bx_wealth_tax");

        let undated = DocMeta {
            tax_year: None,
            source_reference: None,
            ..meta.clone()
        };
        assert!(undated.base_key().contains(":undated:unknown:"));
        let batch = new_batch(&undated);
        assert_eq!(batch.document_family, "family");
        assert_eq!(batch.page_count, Some(2));

        let mut extra = Map::new();
        extra.insert("extra".into(), json!("value"));
        let form = make_form_record(&meta, extra);
        assert_eq!(form.record_type, "tax_form");
        assert_eq!(form.natural_key, format!("{}:form", meta.base_key()));
        let empty = Map::new();
        let line = make_line_record(
            &meta,
            "section",
            "scope",
            "Line Item",
            "Column",
            dec("12.50"),
            Some("state"),
            Some(3),
            &empty,
        );
        assert_eq!(line.record_type, "tax_line");
        assert_eq!(line.source_page, Some(3));
        assert_eq!(line.payload["amount"], "12.50");
        assert_eq!(line.payload["jurisdiction"], "state");
        let mut batch = ParsedBatch::default();
        push_issue(&mut batch, "kind", "warning", "message", json!({}));
        assert_eq!(batch.issues[0].message, "message");
    }

    #[test]
    fn pdf_pages_prefers_bytes_but_accepts_text() {
        let text = text_file("x.pdf", PDF_MIME, "page text");
        let pages = pdf_pages(&text).unwrap();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].text, "page text");
        let empty = AdapterFile {
            filename: "x.pdf".into(),
            mime_type: PDF_MIME.into(),
            bytes: Vec::new(),
            text: None,
        };
        assert!(matches!(pdf_pages(&empty), Err(ImportError::Validation(_))));
    }

    #[test]
    fn composite_statement_parses_totals_and_lines() {
        let text = "\
2024 Tax Year Statement
Investor: Jane Doe
Federal Overwithholding
$10 $20 $30 $40 $40 $70
$1 $2 $3 $4 $4 $7
$5 $6 $11 $12 $12 $23 $3 $20 $0 $0
This is a summary
";
        let file = text_file(
            "Composite and Withholding Statement_M21944143.pdf",
            PDF_MIME,
            text,
        );
        let batch = adapter().parse(&file).unwrap();
        assert_eq!(batch.document_family, "composite_withholding");
        assert_eq!(batch.tax_year, Some(2024));
        assert_eq!(batch.records.len(), 21);
        assert!(batch.issues.is_empty());
        assert_eq!(batch.records[0].record_type, "tax_form");
        assert_eq!(batch.records[0].payload["investor"], "Jane Doe");
        assert_counts(&batch);
    }

    fn assert_counts(batch: &ParsedBatch) {
        // Make sure the mutable accumulator loops ran over both zero and
        // non-zero cells.
        assert!(
            batch
                .records
                .iter()
                .any(|record| record.record_type == "tax_line")
        );
    }

    #[test]
    fn composite_statement_rejects_wrong_cell_count_and_reconciles() {
        let file = text_file(
            "Composite Withholding_2023.pdf",
            PDF_MIME,
            "Federal Overwithholding\n$10 $20\nThis is a summary\n",
        );
        let batch = adapter().parse(&file).unwrap();
        assert_eq!(batch.issues.len(), 1);
        assert_eq!(batch.issues[0].kind, "unrecognized_withholding_statement");
        assert_eq!(batch.issues[0].details["found_cells"], 2);
        assert_eq!(batch.issues[0].details["expected_cells"], 22);

        let mut values = [[None; 3]; 10];
        for column in 0..3 {
            values[0][column] = Some(Decimal::from(1));
            values[1][column] = Some(Decimal::from(2));
            values[2][column] = Some(Decimal::from(4));
            values[3][column] = Some(Decimal::from(5));
            values[4][column] = Some(Decimal::from(6));
            values[5][column] = Some(Decimal::from(9));
            values[6][column] = Some(Decimal::from(1));
            values[7][column] = Some(Decimal::from(7));
        }
        let mut batch = ParsedBatch::default();
        validate_summary_totals(&values, &mut batch);
        assert_eq!(batch.issues.len(), 10);
        assert_eq!(cell_value(&values, 99, 0), Decimal::ZERO);
        assert_eq!(cell_value(&values, 0, 99), Decimal::ZERO);
    }

    #[test]
    fn composite_detail_parses_workbook_rows_and_grand_total() {
        let file = xlsx_file(
            "Composite and Withholding Detail_M21944143.xlsx",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/bx_wealth_tax/composite_detail.xlsx"
            )),
        );
        let batch = adapter().parse(&file).unwrap();
        assert_eq!(batch.document_family, "composite_withholding");
        assert_eq!(batch.tax_year, Some(2024));
        assert_eq!(batch.records[0].record_type, "tax_form");
        assert_eq!(batch.records[0].payload["sheet"], "Detail");
        assert_eq!(batch.records[0].payload["investor"], "Jane Doe");
        assert_eq!(
            batch.records[0].payload["detail_rows"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(batch.issues.is_empty());
        assert!(
            batch
                .records
                .iter()
                .any(|record| record.record_type == "tax_line")
        );
    }

    #[test]
    fn composite_detail_reports_invalid_amounts_mismatches_and_missing_rows() {
        let bad = xlsx_file(
            "Composite and Withholding Detail_bad.xlsx",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/bx_wealth_tax/composite_detail_bad.xlsx"
            )),
        );
        let batch = adapter().parse(&bad).unwrap();
        assert_eq!(batch.tax_year, None);
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "unparsed_amount")
        );
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "reconciliation_mismatch")
        );

        let no_totals = xlsx_file(
            "Composite and Withholding Detail_no_totals.xlsx",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/bx_wealth_tax/composite_detail_no_totals.xlsx"
            )),
        );
        let batch = adapter().parse(&no_totals).unwrap();
        assert_eq!(batch.tax_year, Some(2023));
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "missing_grand_total")
        );
        assert_eq!(batch.records[0].payload["grand_total"], Value::Null);

        let empty = xlsx_file(
            "Composite and Withholding Detail_empty.xlsx",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/bx_wealth_tax/composite_detail_empty.xlsx"
            )),
        );
        let batch = adapter().parse(&empty).unwrap();
        assert!(batch.issues.iter().any(|issue| issue.kind == "no_rows"));
        assert!(
            !batch
                .issues
                .iter()
                .any(|issue| issue.kind == "missing_grand_total")
        );

        let unrecognized = xlsx_file(
            "Withholding Detail_unrecognized.xlsx",
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/bx_wealth_tax/composite_detail_unrecognized.xlsx"
            )),
        );
        let batch = adapter().parse(&unrecognized).unwrap();
        assert_eq!(batch.issues.len(), 1);
        assert_eq!(batch.issues[0].kind, "unrecognized_withholding_detail");
    }

    #[test]
    fn spreadsheet_helpers_cover_text_and_header_normalization() {
        assert_eq!(normalize_xlsx_header("  Legal   Entity * "), "legal entity");
        let header = vec![
            "Legal Entity".to_string(),
            "EIN".to_string(),
            "State Name".to_string(),
        ]
        .into_iter()
        .chain(
            DETAIL_AMOUNT_COLUMNS
                .iter()
                .map(|(_, label)| label.to_string()),
        )
        .collect::<Vec<_>>();
        let (row, columns) = find_detail_header(&[vec!["title".into()], header]).unwrap();
        assert_eq!(row, 1);
        assert_eq!(columns.legal_entity, 0);
        assert_eq!(columns.ein, 1);
        assert_eq!(columns.state_name, 2);
        assert_eq!(columns.amounts[0], 3);
        assert!(find_detail_header(&[vec!["missing".into()]]).is_none());

        assert_eq!(cell_text(&Data::Empty), "");
        assert_eq!(cell_text(&Data::String("text".into())), "text");
        assert_eq!(cell_text(&Data::Float(1.5)), "1.5");
        assert_eq!(cell_text(&Data::Int(7)), "7");
        assert_eq!(cell_text(&Data::Bool(true)), "true");
        let date = ExcelDateTime::new(1.0, ExcelDateTimeType::DateTime, false);
        assert_eq!(cell_text(&Data::DateTime(date)), "1900-01-01");
        assert_eq!(
            cell_text(&Data::DateTimeIso("2024-01-01".into())),
            "2024-01-01"
        );
        assert_eq!(cell_text(&Data::DurationIso("PT1H".into())), "PT1H");
        assert!(cell_text(&Data::Error(CellErrorType::Div0)).contains("Div0"));
    }

    #[test]
    fn detail_jurisdiction_maps_state_and_federal_columns() {
        assert_eq!(detail_jurisdiction("state_liability"), Some("state"));
        assert_eq!(detail_jurisdiction("state_withholding"), Some("state"));
        assert_eq!(detail_jurisdiction("federal_liability"), Some("federal"));
        assert_eq!(
            detail_jurisdiction("current_year_federal_overwithholding"),
            Some("federal")
        );
        assert_eq!(
            detail_jurisdiction("prior_year_overwithholding_applied"),
            None
        );
        assert_eq!(detail_jurisdiction("balance_due"), None);
    }

    fn grid_rows(label_count: usize, values: &[Decimal]) -> Vec<Option<Vec<Decimal>>> {
        (0..label_count).map(|_| Some(values.to_vec())).collect()
    }

    fn overview_text() -> String {
        let mut text = String::from(
            "Line Item Overview Tax Year 2025 Total Real Estate January 15, 2025\n\
JANE DOE TRADE SECRET & CONFIDENTIAL\n",
        );
        for row in INCOME_ROWS {
            text.push_str(&format!("{} 1 2 3 4 10\n", row.label));
        }
        text.push_str(
            "Cash withheld for PTET $50\n\
New York PTET Tax Credit $75\n\
California PTET Deduction $25\n\
Texas PTET Credit $10\n\
Badland PTET Credit -1-2\n\
PFIC Fund A\n\
Estimated Fair Market Value of your PFIC stock: $1,000\n\
PFIC Fund B\n\
Estimated Fair Market Value of your PFIC stock: $oops\n\
FIRPTA liquidation gain: $42\n\
Sale of Partnership Interest Cash Proceed: $43\n",
        );
        text
    }

    #[test]
    fn carried_estimate_parses_overview_ptet_pfic_firpta_and_breit() {
        let file = text_file(
            "Carried Interest side-by-side.pdf",
            PDF_MIME,
            &overview_text(),
        );
        let batch = adapter().parse(&file).unwrap();
        assert_eq!(batch.document_family, "carried_interest_tax_estimate");
        assert_eq!(batch.tax_year, Some(2025));
        assert_eq!(batch.document_date, NaiveDate::from_ymd_opt(2025, 1, 15));
        assert_eq!(batch.records[0].payload["investor"], "Jane Doe");
        assert_eq!(
            batch.records[0].payload["ptet"]["cash_withheld_for_ptet"],
            "50"
        );
        assert_eq!(
            batch.records[0].payload["pfic_fair_market_values"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            batch.records[0].payload["breit_promote_cash_election"]["sale_of_partnership_interest_cash_proceeds"],
            "43"
        );
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "missing_section")
        );
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "unparsed_amount")
        );
        assert!(batch.records.len() > 10);
    }

    #[test]
    fn carried_estimate_parses_pe_and_re_detail_pages() {
        let pe_text = {
            let mut text = String::from("Line Item Private Equity Detail Tax Year 2024\n");
            for row in INCOME_ROWS {
                text.push_str(&format!("{} 1 2 3 4\n", row.label));
            }
            text
        };
        let batch = adapter()
            .parse(&text_file(
                "Carried Interest side-by-side.pdf",
                PDF_MIME,
                &pe_text,
            ))
            .unwrap();
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "missing_section")
        );
        let sections = batch
            .records
            .iter()
            .filter_map(|record| record.payload["section"].as_str())
            .collect::<Vec<_>>();
        assert!(sections.contains(&"private_equity_detail"));

        let continuation_text = {
            let mut text =
                String::from("Line Item Private Equity Detail Total Private Equity 2024\n");
            for row in INCOME_ROWS {
                text.push_str(&format!("{} 1 2 3 4\n", row.label));
            }
            text
        };
        let batch = adapter()
            .parse(&text_file(
                "Carried Interest side-by-side.pdf",
                PDF_MIME,
                &continuation_text,
            ))
            .unwrap();
        let sections = batch
            .records
            .iter()
            .filter_map(|record| record.payload["section"].as_str())
            .collect::<Vec<_>>();
        assert!(sections.contains(&"private_equity_detail_continuation"));

        let re_text = {
            let mut text = String::from("Line Item Real Estate Detail Total Real Estate 2024\n");
            for row in INCOME_ROWS {
                text.push_str(&format!("{} 1 2 3 4 10\n", row.label));
            }
            text
        };
        let batch = adapter()
            .parse(&text_file(
                "Carried Interest side-by-side.pdf",
                PDF_MIME,
                &re_text,
            ))
            .unwrap();
        let sections = batch
            .records
            .iter()
            .filter_map(|record| record.payload["section"].as_str())
            .collect::<Vec<_>>();
        assert!(sections.contains(&"real_estate_detail"));
    }

    #[test]
    fn carried_estimate_without_tables_or_ptet_reports_missing_sections() {
        let file = text_file(
            "Carried Interest side-by-side.pdf",
            PDF_MIME,
            "Unrelated page\nTax Year 2024\n",
        );
        let batch = adapter().parse(&file).unwrap();
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "missing_section")
        );
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.message.contains("PTET"))
        );
    }

    #[test]
    fn normalize_and_token_helpers_cover_typographic_inputs() {
        assert_eq!(normalize_label("  Label – dash  "), "label - dash");
        assert_eq!(normalize_label("Label ≤ more"), "label <= more");
        assert_eq!(normalize_label("It’s “quoted”"), "it's \"quoted\"");
        assert_eq!(normalize_label("Label *"), "label");
        assert_eq!(normalize_label("Label (123)"), "label");
        assert_eq!(normalize_label("Label (ABC)"), "label (abc)");
        assert_eq!(normalize_label("Label   spaced"), "label spaced");

        assert!(is_value_token("-"));
        assert!(is_value_token("–"));
        assert!(is_value_token("None"));
        assert!(is_value_token("($1,234.50)"));
        assert!(is_value_token("12"));
        assert!(!is_value_token("12x"));
        assert!(!is_value_token("$"));
        assert!(!is_value_token(""));

        assert_eq!(
            split_label_values("Net Income $10 $20"),
            Some(("Net Income".into(), vec!["$10", "$20"]))
        );
        assert_eq!(split_label_values("No values"), None);
        assert_eq!(split_label_values("10 20"), None);
        assert_eq!(
            split_label_and_exact_values("Net Income 10 20", 2),
            Some(("Net Income".into(), vec!["10", "20"]))
        );
        assert_eq!(split_label_and_exact_values("10 20", 2), None);
        assert_eq!(split_label_and_exact_values("Net Income $10 bad", 2), None);
    }

    #[test]
    fn parse_grid_handles_duplicates_invalid_tokens_and_missing_rows() {
        let mut batch = ParsedBatch::default();
        let text = format!(
            "{}\n{}\n{}\n{}\nUnknown Label 1 2 3 4 5\n",
            "Ordinary Income/(Loss) 1 2 3 4 5",
            "Ordinary Income/(Loss) 9 9 9 9 9",
            "Passive Income/(Loss) -1-2 2 3 4 5",
            format_args!("Portfolio Income/(Loss) 1 2 3 4 5"),
        );
        let grid = parse_grid(&text, &OVERVIEW_COLUMNS, "overview", 2, &mut batch);
        assert_eq!(grid.page, 2);
        assert_eq!(grid.cell(0, 0), Some(Decimal::from(1)));
        assert_eq!(grid.cell(0, 99), None);
        assert_eq!(grid.cell(99, 0), None);
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "unparsed_amount")
        );
        assert!(
            batch
                .issues
                .iter()
                .any(|issue| issue.kind == "missing_rows")
        );

        let json = grid_json(&grid);
        assert_eq!(json["page"], 2);
        assert_eq!(json["columns"].as_array().unwrap().len(), 5);

        let mut empty_batch = ParsedBatch::default();
        let empty_grid = parse_grid("", &OVERVIEW_COLUMNS, "overview", 1, &mut empty_batch);
        assert_eq!(empty_grid.cell(0, 0), None);
        assert!(!is_pe_continuation(&empty_grid));

        let continuation = Grid {
            columns: &PE_CONTINUATION_COLUMNS,
            rows: Vec::new(),
            page: 1,
        };
        assert!(is_pe_continuation(&continuation));
    }

    #[test]
    fn reconcile_carried_reports_each_mismatch_family() {
        let mut rows = vec![None; INCOME_ROWS.len()];
        rows[0] = Some(vec![
            Decimal::from(1),
            Decimal::from(2),
            Decimal::from(3),
            Decimal::from(4),
            Decimal::from(11),
        ]);
        let overview = Some(Grid {
            columns: &OVERVIEW_COLUMNS,
            rows,
            page: 1,
        });
        let mut pe_rows = vec![None; INCOME_ROWS.len()];
        pe_rows[0] = Some(vec![
            Decimal::from(1),
            Decimal::from(2),
            Decimal::from(3),
            Decimal::from(4),
        ]);
        let pe_grids = vec![
            Grid {
                columns: &PE_DETAIL_COLUMNS,
                rows: pe_rows.clone(),
                page: 1,
            },
            Grid {
                columns: &PE_CONTINUATION_COLUMNS,
                rows: pe_rows,
                page: 2,
            },
        ];
        let mut re_rows = vec![None; INCOME_ROWS.len()];
        re_rows[0] = Some(vec![
            Decimal::from(1),
            Decimal::from(1),
            Decimal::from(1),
            Decimal::from(1),
            Decimal::from(10),
        ]);
        let re_grid = Some(Grid {
            columns: &RE_DETAIL_COLUMNS,
            rows: re_rows,
            page: 3,
        });
        let mut batch = ParsedBatch::default();
        reconcile_carried(&overview, &pe_grids, &re_grid, &mut batch);
        let checks = batch
            .issues
            .iter()
            .filter_map(|issue| issue.details["check"].as_str())
            .collect::<Vec<_>>();
        for expected in [
            "private_equity_overview_vs_detail",
            "private_equity_components_vs_total",
            "real_estate_overview_vs_detail",
            "real_estate_components_vs_total",
            "overview_grand_total",
        ] {
            assert!(checks.contains(&expected), "missing {expected}");
        }
    }

    #[test]
    fn compare_value_only_records_mismatches() {
        let mut batch = ParsedBatch::default();
        compare_value(
            &mut batch,
            "check",
            "detail",
            Decimal::from(1),
            Decimal::from(1),
        );
        assert!(batch.issues.is_empty());
        compare_value(
            &mut batch,
            "check",
            "detail",
            Decimal::from(1),
            Decimal::from(2),
        );
        assert_eq!(batch.issues.len(), 1);
        let records = grid_rows(1, &[Decimal::from(1)]);
        let grid = Grid {
            columns: &OVERVIEW_COLUMNS,
            rows: records,
            page: 7,
        };
        let meta = DocMeta {
            kind: "k",
            family: "f",
            form_type: "form",
            tax_year: None,
            document_date: None,
            investor: None,
            source_reference: None,
            filename: "x".into(),
            page_count: 1,
        };
        let mut meta_batch = new_batch(&meta);
        assert!(meta_batch.records.is_empty());
        meta_batch.document_family = "f".into();
        let mut line_records = Vec::new();
        push_grid_lines(&grid, &meta, "overview", &mut line_records);
        assert!(!line_records.is_empty());
    }
}
