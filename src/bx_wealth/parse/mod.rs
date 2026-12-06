//! Document-family parsers.
//!
//! Parsers operate on extracted page text or spreadsheet rows and return typed
//! values. They never write the database; staging and migration generation are
//! separate layers.

pub mod bx_distribution;
pub mod bx_equity;
pub mod capital_call;
pub mod distribution;
pub mod investor_statement;
pub mod tax;
pub mod ytd_distribution;

use chrono::{NaiveDate, NaiveDateTime};
use regex::Regex;
use rust_decimal::Decimal;
use std::str::FromStr;

use crate::bx_wealth::classify::{Classification, DocumentFamily};
use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::DocumentText;

/// One parsed capital-call contribution line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedContribution {
    /// Fund short code.
    pub fund_code: String,
    /// Investment name.
    pub investment_name: String,
    /// Investment date, when parsed.
    pub investment_date: Option<NaiveDate>,
    /// Election period.
    pub election_period: Option<String>,
    /// Amount type.
    pub amount_type: String,
    /// Amount due for this line.
    pub amount: Decimal,
    /// Carried-interest component.
    pub carried_interest: Decimal,
    /// Mandatory-investment component.
    pub mandatory_investment: Decimal,
    /// Optional side-by-side component.
    pub optional_side_by_side: Decimal,
    /// Total capital investment component.
    pub total_capital_investment: Decimal,
    /// Financing component.
    pub financing_amount: Decimal,
    /// Source page.
    pub source_page: i32,
}

/// Parsed capital call.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedCapitalCall {
    /// Notice date.
    pub notice_date: Option<NaiveDate>,
    /// Due date.
    pub due_date: Option<NaiveDate>,
    /// Per-fund contributions.
    pub contributions: Vec<ParsedContribution>,
    /// Printed total amount due.
    pub total_amount_due: Option<Decimal>,
}

/// Parsed distribution components.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DistributionComponents {
    /// Return of capital.
    pub return_of_capital: Decimal,
    /// Gain on investment.
    pub gain_on_investment: Decimal,
    /// Current income.
    pub current_income: Decimal,
    /// Gross performance fees.
    pub gross_performance_fees: Decimal,
    /// Performance fee adjustments.
    pub performance_fee_adjustments: Decimal,
    /// Gross subtotal.
    pub subtotal_gross_distribution: Decimal,
    /// Holdback.
    pub holdback: Decimal,
    /// Firm/pending third-party loans.
    pub firm_pending_third_party_loans: Decimal,
    /// Third-party loan.
    pub third_party_loan: Decimal,
    /// PTET withholding.
    pub ptet_withholding: Decimal,
    /// Other withholding.
    pub other_withholding: Decimal,
    /// Net distribution.
    pub total_net_distribution: Decimal,
}

/// One withholding component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedWithholding {
    /// Jurisdiction label.
    pub jurisdiction: String,
    /// Withholding type.
    pub withholding_type: String,
    /// Amount as reported (usually negative).
    pub amount: Decimal,
}

/// One parsed distribution line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDistribution {
    /// Fund short code.
    pub fund_code: String,
    /// Investment name.
    pub investment_name: String,
    /// Distribution date.
    pub effective_date: Option<NaiveDate>,
    /// Components.
    pub components: DistributionComponents,
    /// Withholding detail.
    pub withholdings: Vec<ParsedWithholding>,
    /// Source page.
    pub source_page: i32,
    /// Zero-based source line on the page.
    pub line_index: i32,
}

/// One parsed investor-statement fund row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedValuation {
    /// Fund short code.
    pub fund_code: String,
    /// As-of date.
    pub as_of_date: Option<NaiveDate>,
    /// Carried interest.
    pub carried_interest: Decimal,
    /// Mandatory commitment.
    pub mandatory_commitment: Decimal,
    /// Optional side-by-side.
    pub optional_side_by_side: Decimal,
    /// Total remaining invested capital.
    pub total_remaining_invested_capital: Decimal,
    /// Firm/pending third-party loans.
    pub firm_pending_third_party_loans: Decimal,
    /// Third-party loan.
    pub third_party_loan: Decimal,
    /// Total net invested.
    pub total_net_invested: Decimal,
    /// Unrealized invested capital.
    pub unrealized_invested_capital: Decimal,
    /// Unrealized carried interest.
    pub unrealized_carried_interest: Decimal,
    /// Total unrealized value.
    pub total_unrealized_value: Decimal,
    /// Source page.
    pub source_page: i32,
}

/// One YTD distribution row, used only for reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedYtdRow {
    /// Fund short code.
    pub fund_code: String,
    /// Distribution date.
    pub distribution_date: Option<NaiveDate>,
    /// Net distribution.
    pub net_distribution: Decimal,
}

/// Parsed YTD summary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedYtd {
    /// Period end.
    pub as_of_date: Option<NaiveDate>,
    /// Rows.
    pub rows: Vec<ParsedYtdRow>,
}

/// Result of parsing one document family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedFamily {
    /// Capital call.
    CapitalCall(ParsedCapitalCall),
    /// Fund distribution.
    Distribution(Vec<ParsedDistribution>),
    /// Investor statement.
    InvestorStatement(Vec<ParsedValuation>),
    /// YTD distribution summary.
    Ytd(ParsedYtd),
    /// BX equity statement.
    BxEquity(bx_equity::ParsedBxEquity),
    /// BX distribution account summary.
    BxDistribution(bx_distribution::ParsedBxAccountDistribution),
    /// Tax document.
    Tax(tax::ParsedTax),
    /// Family has no structured economic records.
    Unsupported,
}

/// Dispatch a document to its family parser.
pub fn parse_document(
    classification: &Classification,
    text: &DocumentText,
) -> Result<ParsedFamily, BxWealthError> {
    if classification.family.is_tax() {
        return Ok(ParsedFamily::Tax(tax::parse(classification, text)?));
    }
    match classification.family {
        DocumentFamily::CapitalCall => Ok(ParsedFamily::CapitalCall(capital_call::parse(text)?)),
        DocumentFamily::FundDistribution => {
            Ok(ParsedFamily::Distribution(distribution::parse(text)?))
        }
        DocumentFamily::InvestorStatement => Ok(ParsedFamily::InvestorStatement(
            investor_statement::parse(text)?,
        )),
        DocumentFamily::YtdDistribution => Ok(ParsedFamily::Ytd(ytd_distribution::parse(text)?)),
        DocumentFamily::BxEquityStatement => Ok(ParsedFamily::BxEquity(bx_equity::parse(text)?)),
        DocumentFamily::BxDistributionsAccountSummary => {
            Ok(ParsedFamily::BxDistribution(bx_distribution::parse(text)?))
        }
        _ => Ok(ParsedFamily::Unsupported),
    }
}

/// Parse a long date such as `February 12, 2026`.
pub fn parse_long_date(text: &str) -> Option<NaiveDate> {
    let re = Regex::new(r"([A-Za-z]+ \d{1,2}, \d{4})").ok()?;
    let value = re.captures(text)?.get(1)?.as_str();
    let mut parts = value.split_whitespace();
    let month = parts.next()?;
    let day = parts.next()?.trim_end_matches(',');
    let year = parts.next()?;
    let month_title = {
        let mut characters = month.chars();
        let first = characters.next()?.to_ascii_uppercase();
        format!("{first}{}", characters.as_str().to_ascii_lowercase())
    };
    NaiveDate::parse_from_str(&format!("{month_title} {day}, {year}"), "%B %d, %Y").ok()
}

/// Extract numeric tokens in source order.
///
/// Date-like tokens and four-digit years are skipped; a standalone `-` becomes
/// zero so statement columns keep their positions.
pub fn numeric_tokens(line: &str) -> Vec<Decimal> {
    let mut out = Vec::new();
    for token in line.split_whitespace() {
        if token.contains('/') {
            continue;
        }
        if token.len() == 4
            && token.chars().all(|character| character.is_ascii_digit())
            && (token.starts_with("19") || token.starts_with("20"))
        {
            continue;
        }
        if token == "-" {
            out.push(Decimal::ZERO);
            continue;
        }
        let negative = token.starts_with('(') && token.ends_with(')');
        let cleaned = token
            .trim_matches(|character| matches!(character, '$' | ',' | '(' | ')'))
            .replace(',', "");
        if cleaned.is_empty() {
            continue;
        }
        if let Ok(value) = Decimal::from_str(&cleaned) {
            out.push(if negative { -value } else { value });
        }
    }
    out
}

/// Parse one decimal value from a cell or token.
pub fn parse_decimal(value: &str) -> Option<Decimal> {
    let negative = value.trim().starts_with('(') && value.trim().ends_with(')');
    let cleaned = value
        .trim()
        .trim_matches(|character| matches!(character, '$' | ',' | '(' | ')'))
        .replace(',', "");
    if cleaned.is_empty() || cleaned == "-" {
        return None;
    }
    Decimal::from_str(&cleaned)
        .ok()
        .map(|value| if negative { -value } else { value })
}

/// Convert a page/sheet text block to lines.
pub fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect()
}

/// Parse a `YYYY-MM-DD` or `MM/DD/YYYY` date from a cell.
pub fn parse_date_cell(value: &str) -> Option<NaiveDate> {
    for format in ["%Y-%m-%d", "%m/%d/%Y", "%m/%d/%y"] {
        if let Ok(date) = NaiveDate::parse_from_str(value.trim(), format) {
            return Some(date);
        }
    }
    None
}

/// Parse a timestamp cell if present.
pub fn parse_timestamp_cell(value: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(value.trim(), "%Y-%m-%d %H:%M:%S").ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_tokens_keep_columns_and_drop_dates() {
        let values =
            numeric_tokens("BREP X Project 1/5/2024 2024 Annual Period - - 232.36 232.36 - 232.36");
        assert_eq!(
            values,
            vec![
                Decimal::ZERO,
                Decimal::ZERO,
                Decimal::from_str("232.36").unwrap(),
                Decimal::from_str("232.36").unwrap(),
                Decimal::ZERO,
                Decimal::from_str("232.36").unwrap()
            ]
        );
    }

    #[test]
    fn parenthesized_values_are_negative() {
        assert_eq!(
            parse_decimal("(1.00)").unwrap(),
            Decimal::from_str("-1.00").unwrap()
        );
    }
}
