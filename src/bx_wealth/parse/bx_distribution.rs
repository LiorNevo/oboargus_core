//! Parser for the BX corporate-equity distribution account summary.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::DocumentText;
use crate::bx_wealth::parse::{lines, parse_decimal, parse_long_date};

/// One BX account-summary distribution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedBxAccountDistribution {
    /// Summary date.
    pub effective_date: Option<NaiveDate>,
    /// Delivered common stock/units.
    pub delivered_units: Decimal,
    /// Undelivered common units entitled to distributions.
    pub undelivered_units: Decimal,
    /// Total common units entitled to distributions.
    pub total_units: Decimal,
    /// Distribution per unit.
    pub distribution_per_unit: Decimal,
    /// Gross distribution.
    pub gross_amount: Decimal,
    /// Net common distribution.
    pub net_common_amount: Decimal,
    /// Net distribution after payment sources.
    pub net_amount: Decimal,
    /// Payment source rows: label and amount.
    pub payment_sources: Vec<(String, Decimal)>,
}

/// Parse a BX Distributions Account Summary.
pub fn parse(text: &DocumentText) -> Result<ParsedBxAccountDistribution, BxWealthError> {
    let mut result = ParsedBxAccountDistribution {
        effective_date: text
            .pages
            .iter()
            .find_map(|page| parse_long_date(&page.text)),
        ..ParsedBxAccountDistribution::default()
    };
    for page in &text.pages {
        for line in lines(&page.text) {
            let lower = line.to_lowercase();
            if lower.starts_with("delivered common") {
                result.delivered_units = last_number(&line);
            } else if lower.starts_with("undelivered common") {
                result.undelivered_units = last_number(&line);
            } else if lower.starts_with("total common units") {
                result.total_units = last_number(&line);
            } else if lower.starts_with("distribution per unit") {
                result.distribution_per_unit = last_number(&line);
            } else if lower.starts_with("gross common distribution") {
                result.gross_amount = last_number(&line);
            } else if lower.starts_with("net common distribution") {
                result.net_common_amount = last_number(&line);
            } else if lower.starts_with("net distribution")
                && !lower.starts_with("net distribution payment")
            {
                result.net_amount = last_number(&line);
            } else if lower.contains("payment")
                && !lower.starts_with("net distribution payment sources")
                && let Some((name, amount)) = payment_line(&line)
            {
                result.payment_sources.push((name, amount));
            }
        }
    }
    Ok(result)
}

fn last_number(line: &str) -> Decimal {
    line.split_whitespace()
        .rev()
        .find_map(|token| parse_decimal(token.trim_start_matches('$')))
        .unwrap_or(Decimal::ZERO)
}

fn payment_line(line: &str) -> Option<(String, Decimal)> {
    let token = line.split_whitespace().last()?;
    let amount = if token == "-" || token == "$" {
        Decimal::ZERO
    } else {
        parse_decimal(token.trim_start_matches('$'))?
    };
    let name = line
        .trim_end_matches(token)
        .trim()
        .trim_end_matches('$')
        .trim()
        .to_string();
    (!name.is_empty()).then_some((name, amount))
}
