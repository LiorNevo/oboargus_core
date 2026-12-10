//! Investment Breakdown XLSX adapter.
//!
//! The quarterly holdings workbook is hierarchical: one row per investment,
//! wrapped by fund and business-unit rollup rows. Only investment-level rows
//! become canonical positions so the rollups are not committed twice.

use std::io::Cursor;
use std::str::FromStr;

use calamine::{Data, ExcelDateTimeType, Reader, open_workbook_auto_from_rs};
use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;

use crate::imports::adapter::{
    AdapterDescriptor, AdapterFile, Detection, ImportAdapter, ParsedBatch,
};
use crate::imports::canonical::{CanonicalRecord, ImportIssue};
use crate::imports::error::{ImportError, ImportResult};

const XLSX_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
const XLS_MIME: &str = "application/vnd.ms-excel";

/// Quarterly Investment Breakdown workbook adapter.
pub struct InvestmentBreakdownAdapter;

impl InvestmentBreakdownAdapter {
    fn descriptor_value() -> AdapterDescriptor {
        AdapterDescriptor::new(
            "investment_breakdown",
            "Investment Breakdown",
            "1.0.0",
            &[XLSX_MIME, XLS_MIME],
            false,
            true,
        )
    }
}

impl ImportAdapter for InvestmentBreakdownAdapter {
    fn descriptor(&self) -> &AdapterDescriptor {
        static DESCRIPTOR: std::sync::OnceLock<AdapterDescriptor> = std::sync::OnceLock::new();
        DESCRIPTOR.get_or_init(Self::descriptor_value)
    }

    fn detect(&self, file: &AdapterFile) -> Vec<Detection> {
        let lower = file.filename.to_lowercase();
        let spreadsheet = matches!(file.mime_type.as_str(), XLSX_MIME | XLS_MIME);
        if spreadsheet && lower.contains("investment breakdown") {
            vec![Detection {
                adapter_id: self.descriptor().id.clone(),
                confidence: 95,
                reason: "Investment Breakdown filename".to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch> {
        let mut workbook =
            open_workbook_auto_from_rs(Cursor::new(file.bytes.as_slice())).map_err(|error| {
                ImportError::Validation(format!("could not open investment breakdown: {error}"))
            })?;
        let sheet_count = workbook.sheet_names().len() as i32;
        let mut parsed = None;
        for name in workbook.sheet_names() {
            let range = workbook.worksheet_range(&name).map_err(|error| {
                ImportError::Validation(format!("could not read sheet {name}: {error}"))
            })?;
            let rows: Vec<Vec<String>> = range
                .rows()
                .map(|row| row.iter().map(cell_text).collect())
                .collect();
            if find_header(&rows).is_some() {
                parsed = Some(parse_rows(&file.filename, &rows));
                break;
            }
        }
        let mut batch = parsed.unwrap_or_else(|| {
            let mut batch = ParsedBatch {
                document_family: "investment_breakdown".to_string(),
                document_date: filename_date(&file.filename),
                page_count: Some(sheet_count),
                ..ParsedBatch::default()
            };
            batch.issues.push(ImportIssue {
                kind: "unrecognized_investment_breakdown".to_string(),
                severity: "blocking".to_string(),
                message: "no Investment Breakdown header row was found".to_string(),
                details: serde_json::json!({ "filename": file.filename }),
            });
            batch
        });
        batch.page_count = Some(sheet_count);
        Ok(batch)
    }
}

#[derive(Clone, Copy)]
struct Columns {
    business_unit: usize,
    fund: usize,
    investment_date: usize,
    investment: usize,
    capital_invested: usize,
    return_of_capital: usize,
    realized_gain_loss: usize,
    carry_and_incentive_fees: usize,
    realized_total: usize,
    remaining_investment: usize,
    unrealized_gain_loss: usize,
    unrealized_carry: usize,
    unrealized_total: usize,
}

fn find_header(rows: &[Vec<String>]) -> Option<(usize, Columns)> {
    rows.iter().enumerate().find_map(|(index, row)| {
        let headers: Vec<String> = row.iter().map(|cell| normalize(cell)).collect();
        let find = |name: &str, occurrence: usize| {
            headers
                .iter()
                .enumerate()
                .filter(|(_, header)| header.as_str() == name)
                .nth(occurrence)
                .map(|(position, _)| position)
        };
        Some((
            index,
            Columns {
                business_unit: find("business unit", 0)?,
                fund: find("fund", 0)?,
                investment_date: find("investment date", 0)?,
                investment: find("investment", 0)?,
                capital_invested: find("capital invested", 0)?,
                return_of_capital: find("return of capital", 0)?,
                realized_gain_loss: find("gain/loss", 0)?,
                carry_and_incentive_fees: find("carry and incentive fees", 0)?,
                realized_total: find("realized total", 0)?,
                remaining_investment: find("remaining investment", 0)?,
                unrealized_gain_loss: find("gain/loss", 1)?,
                unrealized_carry: find("carry", 0)?,
                unrealized_total: find("unrealized total", 0)?,
            },
        ))
    })
}

fn parse_rows(filename: &str, rows: &[Vec<String>]) -> ParsedBatch {
    let document_date = filename_date(filename);
    let Some((header_index, columns)) = find_header(rows) else {
        return ParsedBatch {
            document_family: "investment_breakdown".to_string(),
            document_date,
            issues: vec![ImportIssue {
                kind: "unrecognized_investment_breakdown".to_string(),
                severity: "blocking".to_string(),
                message: "no Investment Breakdown header row was found".to_string(),
                details: serde_json::json!({ "filename": filename }),
            }],
            ..ParsedBatch::default()
        };
    };
    let header_text = rows[..header_index]
        .iter()
        .flatten()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(" ");
    let (period_start, period_end) = period_range(&header_text);
    let as_of_date = as_of_date(&header_text).or(period_end).or(document_date);
    let mut batch = ParsedBatch {
        document_family: "investment_breakdown".to_string(),
        document_date,
        period_start,
        period_end,
        page_count: Some(1),
        ..ParsedBatch::default()
    };
    let mut issues = Vec::new();
    let mut created = 0usize;
    for (row_index, row) in rows.iter().enumerate().skip(header_index + 1) {
        let cell = |column: usize| row.get(column).map(String::as_str).unwrap_or("").trim();
        let business_unit = cell(columns.business_unit);
        let fund_raw = cell(columns.fund);
        let investment = cell(columns.investment);
        if business_unit.is_empty() || investment.is_empty() {
            continue;
        }
        let is_rollup = business_unit.eq_ignore_ascii_case("all")
            || investment.eq_ignore_ascii_case("total")
            || investment == business_unit
            || investment == fund_raw;
        if is_rollup {
            continue;
        }
        let fund = if fund_raw.is_empty() {
            business_unit
        } else {
            fund_raw
        };
        let mut amount = |column: usize, field: &str| {
            let value = cell(column);
            match parse_amount(value) {
                Some(value) => value.to_string(),
                None => {
                    issues.push(ImportIssue {
                        kind: "unparsed_amount".to_string(),
                        severity: "warning".to_string(),
                        message: format!("{field} is not a number; staged as zero"),
                        details: serde_json::json!({
                            "row": row_index + 1,
                            "field": field,
                            "value": value,
                        }),
                    });
                    "0".to_string()
                }
            }
        };
        let as_of_text = as_of_date.map(|date| date.to_string()).unwrap_or_default();
        let investment_date =
            parse_date(cell(columns.investment_date)).map(|date| date.to_string());
        // Stable business identity: the same holding in the same quarter is a
        // duplicate regardless of which workbook filename carried it.
        let natural_key = format!(
            "investment_breakdown:{as_of_text}:{}:{}",
            normalize(fund),
            normalize(investment)
        );
        batch.records.push(CanonicalRecord::new(
            "position",
            natural_key,
            serde_json::json!({
                "source": "investment_breakdown",
                "as_of_date": as_of_date,
                "business_unit": business_unit,
                "fund_code": fund,
                "investment_name": investment,
                "investment_date": investment_date,
                "currency": "USD",
                "capital_invested": amount(columns.capital_invested, "capital_invested"),
                "return_of_capital": amount(columns.return_of_capital, "return_of_capital"),
                "realized_gain_loss": amount(columns.realized_gain_loss, "realized_gain_loss"),
                "carry_and_incentive_fees": amount(columns.carry_and_incentive_fees, "carry_and_incentive_fees"),
                "realized_total": amount(columns.realized_total, "realized_total"),
                "remaining_investment": amount(columns.remaining_investment, "remaining_investment"),
                "unrealized_gain_loss": amount(columns.unrealized_gain_loss, "unrealized_gain_loss"),
                "unrealized_carry": amount(columns.unrealized_carry, "unrealized_carry"),
                "unrealized_total": amount(columns.unrealized_total, "unrealized_total"),
            }),
        ));
        created += 1;
    }
    if as_of_date.is_none() {
        issues.push(ImportIssue {
            kind: "missing_as_of_date".to_string(),
            severity: "warning".to_string(),
            message: "the workbook does not state an unrealized-value as-of date".to_string(),
            details: serde_json::json!({ "filename": filename }),
        });
    }
    if created == 0 {
        issues.push(ImportIssue {
            kind: "no_rows".to_string(),
            severity: "blocking".to_string(),
            message: "the Investment Breakdown contained no investment rows".to_string(),
            details: serde_json::json!({ "filename": filename }),
        });
    }
    batch.issues.extend(issues);
    batch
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

fn normalize(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn parse_amount(value: &str) -> Option<Decimal> {
    let mut text = value.trim().replace(',', "");
    let negative = text.starts_with('(') && text.ends_with(')');
    if negative {
        text = text[1..text.len() - 1].to_string();
    }
    let text = text.trim_start_matches('$').trim();
    if text.is_empty() || text == "-" {
        return Some(Decimal::ZERO);
    }
    let amount = Decimal::from_str(text).ok()?;
    Some(if negative { -amount } else { amount })
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    for format in ["%Y-%m-%d", "%Y/%m/%d"] {
        if let Ok(date) = NaiveDate::parse_from_str(value, format) {
            return Some(date);
        }
    }
    let serial = value.parse::<f64>().ok()?;
    let (year, month, day, ..) =
        calamine::ExcelDateTime::new(serial, ExcelDateTimeType::DateTime, false).to_ymd_hms_milli();
    NaiveDate::from_ymd_opt(year as i32, month as u32, day as u32)
}

fn filename_date(filename: &str) -> Option<NaiveDate> {
    static DATE: std::sync::OnceLock<Option<Regex>> = std::sync::OnceLock::new();
    let regex = DATE.get_or_init(|| Regex::new(r"(\d{8})").ok()).as_ref()?;
    let stem = filename
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .unwrap_or(filename);
    let value = regex.find_iter(stem).last()?.as_str();
    NaiveDate::parse_from_str(value, "%Y%m%d").ok()
}

fn dates_in(text: &str) -> Vec<NaiveDate> {
    static DATES: std::sync::OnceLock<Option<Regex>> = std::sync::OnceLock::new();
    let Some(regex) = DATES
        .get_or_init(|| Regex::new(r"(\d{4})[/-](\d{1,2})[/-](\d{1,2})").ok())
        .as_ref()
    else {
        return Vec::new();
    };
    regex
        .captures_iter(text)
        .filter_map(|captures| {
            let year = captures.get(1)?.as_str().parse::<i32>().ok()?;
            let month = captures.get(2)?.as_str().parse::<u32>().ok()?;
            let day = captures.get(3)?.as_str().parse::<u32>().ok()?;
            NaiveDate::from_ymd_opt(year, month, day)
        })
        .collect()
}

fn period_range(header: &str) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let dates = dates_in(header);
    match dates.as_slice() {
        [start, end, ..] => (Some(*start), Some(*end)),
        [only] => (None, Some(*only)),
        [] => (None, None),
    }
}

fn as_of_date(header: &str) -> Option<NaiveDate> {
    let lower = header.to_lowercase();
    let index = lower.find("as of")?;
    dates_in(&header[index..]).first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(cells: &[&str]) -> Vec<String> {
        cells.iter().map(|cell| cell.to_string()).collect()
    }

    fn breakdown_rows() -> Vec<Vec<String>> {
        vec![
            row(&[
                "",
                "",
                "",
                "",
                "Capital Invested (2023/10/01 - 2026/12/10)",
                "Realized Proceeds (2023/10/01 - 2026/12/10)",
                "",
                "",
                "",
                "Unrealized Value (as of 2026/09/30)",
                "",
                "",
                "",
            ]),
            row(&[
                "Business Unit",
                "Fund",
                "Investment Date",
                "Investment",
                "Capital Invested",
                "Return of Capital",
                "Gain/Loss",
                "Carry and Incentive Fees",
                "Realized Total",
                "Remaining Investment",
                "Gain/Loss",
                "Carry",
                "Unrealized Total",
            ]),
            row(&[
                "Growth Equity",
                "Growth Equity",
                "",
                "Growth Equity",
                "13588.8",
                "0.57",
                "73.28",
                "0",
                "73.85",
                "9401",
                "8725",
                "0",
                "18126",
            ]),
            row(&[
                "Growth Equity",
                "BXG",
                "",
                "BXG",
                "4230.47",
                "0.57",
                "73.28",
                "0",
                "73.85",
                "4230",
                "8482",
                "0",
                "12712",
            ]),
            row(&[
                "Growth Equity",
                "BXG",
                "45371",
                "7 Brew BXG Common Equity",
                "1480.39",
                "0.57",
                "73.28",
                "0",
                "73.85",
                "1480",
                "7931",
                "0",
                "9411",
            ]),
            row(&[
                "ALL",
                "ALL",
                "",
                "Total",
                "217242.56",
                "23884.31",
                "20386.73",
                "0",
                "44271.04",
                "192392",
                "88328",
                "0",
                "280720",
            ]),
        ]
    }

    #[test]
    fn detection_requires_a_spreadsheet_named_investment_breakdown() {
        let adapter = InvestmentBreakdownAdapter;
        let mut file = AdapterFile {
            filename: "Investment Breakdown_20261210.xlsx".to_string(),
            mime_type: XLSX_MIME.to_string(),
            bytes: Vec::new(),
            text: None,
        };
        assert_eq!(adapter.detect(&file).len(), 1);
        file.mime_type = "text/csv".to_string();
        assert!(adapter.detect(&file).is_empty());
        file.mime_type = XLSX_MIME.to_string();
        file.filename = "statement.xlsx".to_string();
        assert!(adapter.detect(&file).is_empty());
    }

    #[test]
    fn parses_investment_rows_without_double_counting_rollups() {
        let batch = parse_rows("Investment Breakdown_20261210.xlsx", &breakdown_rows());
        assert_eq!(batch.document_family, "investment_breakdown");
        assert_eq!(batch.document_date, NaiveDate::from_ymd_opt(2026, 12, 10));
        assert_eq!(batch.period_start, NaiveDate::from_ymd_opt(2023, 10, 1));
        assert_eq!(batch.period_end, NaiveDate::from_ymd_opt(2026, 12, 10));
        assert_eq!(batch.records.len(), 1);
        let record = &batch.records[0];
        assert_eq!(record.record_type, "position");
        assert_eq!(record.payload["as_of_date"], "2026-09-30");
        assert_eq!(record.payload["fund_code"], "BXG");
        assert_eq!(record.payload["investment_date"], "2024-03-20");
        assert_eq!(record.payload["capital_invested"], "1480.39");
        assert_eq!(record.payload["unrealized_total"], "9411");
        assert!(batch.issues.is_empty());
    }

    #[test]
    fn the_same_quarter_has_one_natural_key_across_filenames() {
        let first = parse_rows("Investment Breakdown_20261210.xlsx", &breakdown_rows());
        let second = parse_rows("Investment Breakdown_20261210 (1).xlsx", &breakdown_rows());
        assert_eq!(first.records[0].natural_key, second.records[0].natural_key);
        assert_eq!(
            first.records[0].natural_key,
            "investment_breakdown:2026-09-30:bxg:7 brew bxg common equity"
        );
    }

    #[test]
    fn rejects_non_spreadsheet_bytes() {
        let file = AdapterFile {
            filename: "Investment Breakdown_20261210.xlsx".to_string(),
            mime_type: XLSX_MIME.to_string(),
            bytes: b"not a workbook".to_vec(),
            text: None,
        };
        assert!(InvestmentBreakdownAdapter.parse(&file).is_err());
    }
}
