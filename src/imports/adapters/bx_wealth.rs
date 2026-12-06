//! BX Wealth runtime adapter.
//!
//! Reuses the existing document classifier and parsers. The encrypted
//! schema-plus-seed bootstrap remains a separate one-time path.

use chrono::NaiveDate;

use crate::bx_wealth::classify::{DocumentFamily, classify_filename};
use crate::bx_wealth::extract::{DocumentText, TextPage};
use crate::bx_wealth::parse::{ParsedFamily, parse_document};
use crate::imports::adapter::{
    AdapterDescriptor, AdapterFile, Detection, ImportAdapter, ParsedBatch,
};
use crate::imports::canonical::{CanonicalRecord, ImportIssue};
use crate::imports::error::ImportResult;

/// BX Wealth adapter.
pub struct BxWealthAdapter;

impl BxWealthAdapter {
    fn descriptor_value() -> AdapterDescriptor {
        AdapterDescriptor::new(
            "bx_wealth",
            "BX Wealth",
            "1.0.0",
            &[
                "application/pdf",
                "text/csv",
                "application/vnd.ms-excel",
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            ],
            true,
            true,
        )
    }
}

impl ImportAdapter for BxWealthAdapter {
    fn descriptor(&self) -> &AdapterDescriptor {
        static DESCRIPTOR: std::sync::OnceLock<AdapterDescriptor> = std::sync::OnceLock::new();
        DESCRIPTOR.get_or_init(Self::descriptor_value)
    }

    fn detect(&self, file: &AdapterFile) -> Vec<Detection> {
        let lower = file.filename.to_lowercase();
        let is_bx = lower.contains("bx wealth")
            || lower.contains("capital call")
            || lower.contains("investor statement")
            || lower.contains("distribution")
            || lower.contains("equity statement")
            || lower.contains("schedule k-1")
            || lower.contains("k-1")
            || lower.contains("ptet")
            || lower.contains("ytd")
            || lower.contains("brep")
            || lower.contains("bcp")
            || lower.contains("bxg")
            || lower.contains("bxls")
            || lower.contains("btop")
            || lower.contains("betp")
            || lower.contains("bep");
        if is_bx {
            vec![Detection {
                adapter_id: self.descriptor().id.clone(),
                confidence: 95,
                reason: "BX Wealth filename signal".to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch> {
        let classification = classify_filename(&file.filename);
        let family = classification.family;
        let mut batch = ParsedBatch {
            document_family: family.as_str().to_string(),
            document_date: classification.document_date,
            tax_year: classification.tax_year,
            fund_code: classification.fund_code.clone(),
            jurisdiction: classification.jurisdiction.clone(),
            page_count: Some(1),
            ..ParsedBatch::default()
        };
        let text = file.text.clone().unwrap_or_default();
        if text.trim().is_empty() || family == DocumentFamily::Unclassified {
            batch.records.push(CanonicalRecord::new(
                "document",
                format!("bx:{}:{}", file.filename, file.bytes.len()),
                serde_json::json!({
                    "filename": file.filename,
                    "document_family": family.as_str(),
                    "mime_type": file.mime_type,
                    "source": "bx_wealth",
                }),
            ));
            return Ok(batch);
        }
        let document = DocumentText {
            pages: vec![TextPage { page: 1, text }],
        };
        match parse_document(&classification, &document) {
            Ok(parsed) => {
                map_parsed(parsed, &file.filename, &mut batch);
            }
            Err(error) => {
                batch.issues.push(ImportIssue {
                    kind: "parse_error".to_string(),
                    severity: "warning".to_string(),
                    message: error.to_string(),
                    details: serde_json::json!({ "filename": file.filename }),
                });
                batch.records.push(CanonicalRecord::new(
                    "document",
                    format!("bx:{}:{}", file.filename, file.bytes.len()),
                    serde_json::json!({
                        "filename": file.filename,
                        "document_family": family.as_str(),
                        "mime_type": file.mime_type,
                        "source": "bx_wealth",
                    }),
                ));
            }
        }
        Ok(batch)
    }
}

fn map_parsed(parsed: ParsedFamily, filename: &str, batch: &mut ParsedBatch) {
    match parsed {
        ParsedFamily::CapitalCall(call) => {
            for (index, contribution) in call.contributions.into_iter().enumerate() {
                batch.records.push(CanonicalRecord::new(
                    "contribution",
                    format!(
                        "bx:contribution:{filename}:{index}:{}",
                        contribution.investment_name
                    ),
                    serde_json::json!({
                        "fund_code": contribution.fund_code,
                        "investment_name": contribution.investment_name,
                        "investment_date": contribution.investment_date,
                        "election_period": contribution.election_period,
                        "amount": contribution.amount.to_string(),
                        "amount_type": contribution.amount_type,
                        "currency": "USD",
                    }),
                ));
            }
        }
        ParsedFamily::Distribution(rows) => {
            for (index, row) in rows.into_iter().enumerate() {
                batch.records.push(CanonicalRecord::new(
                    "distribution",
                    format!("bx:distribution:{filename}:{index}:{}", row.investment_name),
                    serde_json::json!({
                        "fund_code": row.fund_code,
                        "investment_name": row.investment_name,
                        "effective_date": row.effective_date,
                        "total_net_distribution": row.components.total_net_distribution.to_string(),
                        "return_of_capital": row.components.return_of_capital.to_string(),
                        "gain_on_investment": row.components.gain_on_investment.to_string(),
                        "current_income": row.components.current_income.to_string(),
                        "currency": "USD",
                    }),
                ));
            }
        }
        ParsedFamily::InvestorStatement(rows) => {
            for (index, row) in rows.into_iter().enumerate() {
                batch.records.push(CanonicalRecord::new(
                    "valuation",
                    format!("bx:valuation:{filename}:{index}:{}:{}", row.fund_code, row.as_of_date.map(|d| d.to_string()).unwrap_or_default()),
                    serde_json::json!({
                        "fund_code": row.fund_code,
                        "as_of_date": row.as_of_date,
                        "total_unrealized_value": row.total_unrealized_value.to_string(),
                        "total_remaining_invested_capital": row.total_remaining_invested_capital.to_string(),
                        "currency": "USD",
                    }),
                ));
            }
        }
        ParsedFamily::BxEquity(statement) => {
            batch.records.push(CanonicalRecord::new(
                "bx_equity_snapshot",
                format!("bx:equity:{filename}"),
                serde_json::json!({
                    "as_of_date": statement.as_of_date,
                    "total_awards_settled": statement.total_awards_settled.to_string(),
                    "total_value": statement.total_value.to_string(),
                    "value_per_unit": statement.value_per_unit.to_string(),
                    "currency": "USD",
                }),
            ));
        }
        ParsedFamily::BxDistribution(account) => {
            batch.records.push(CanonicalRecord::new(
                "bx_equity_distribution",
                format!(
                    "bx:account-distribution:{filename}:{}",
                    account
                        .effective_date
                        .map(|date| date.to_string())
                        .unwrap_or_else(|| "undated".to_string())
                ),
                serde_json::json!({
                    "effective_date": account.effective_date,
                    "units_entitled": account.total_units.to_string(),
                    "distribution_per_unit": account.distribution_per_unit.to_string(),
                    "gross_amount": account.gross_amount.to_string(),
                    "net_amount": account.net_amount.to_string(),
                    "payment_sources": account.payment_sources.iter()
                        .map(|(name, amount)| serde_json::json!({ "name": name, "amount": amount.to_string() }))
                        .collect::<Vec<_>>(),
                    "currency": "USD",
                    "source": "bx_wealth",
                }),
            ));
        }
        ParsedFamily::Tax(tax) => {
            batch.records.push(CanonicalRecord::new(
                "tax_form",
                format!("bx:tax:{filename}"),
                serde_json::json!({
                    "form_type": tax.form_type,
                    "tax_year": batch.tax_year,
                    "jurisdiction": batch.jurisdiction,
                    "key_totals": tax.key_totals.iter().map(|(k, v)| (k.clone(), v.to_string())).collect::<std::collections::BTreeMap<_, _>>(),
                    "source": "bx_wealth",
                }),
            ));
        }
        ParsedFamily::Ytd(ytd) => {
            let total: rust_decimal::Decimal =
                ytd.rows.iter().map(|row| row.net_distribution).sum();
            batch.records.push(CanonicalRecord::new(
                "reconciliation",
                format!("bx:ytd:{filename}"),
                serde_json::json!({
                    "as_of_date": ytd.as_of_date,
                    "net_distribution": total.to_string(),
                    "row_count": ytd.rows.len(),
                }),
            ));
        }
        ParsedFamily::Unsupported => {
            batch.records.push(CanonicalRecord::new(
                "document",
                format!("bx:document:{filename}"),
                serde_json::json!({
                    "filename": filename,
                    "document_family": batch.document_family,
                    "mime_type": "application/octet-stream",
                }),
            ));
        }
    }
}

/// Parse a `YYYY-MM-DD` date.
pub fn parse_date(value: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(value, "%Y-%m-%d").ok()
}
