//! YTD distribution summary parser (reconciliation only).

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::DocumentText;
use crate::bx_wealth::fund_catalog::resolve_fund_in_text;
use crate::bx_wealth::parse::{ParsedYtd, ParsedYtdRow, lines, numeric_tokens, parse_long_date};

/// Parse a YTD distribution summary. Rows are used for reconciliation and
/// never become independent distribution events.
pub fn parse(text: &DocumentText) -> Result<ParsedYtd, BxWealthError> {
    let as_of_date = text
        .pages
        .iter()
        .find_map(|page| parse_long_date(&page.text));
    let mut rows = Vec::new();
    for page in &text.pages {
        for line in lines(&page.text) {
            let Some(fund) = resolve_fund_in_text(&line) else {
                continue;
            };
            let numbers = numeric_tokens(&line);
            if numbers.len() < 12 {
                continue;
            }
            rows.push(ParsedYtdRow {
                fund_code: fund.short_code.to_string(),
                distribution_date: None,
                net_distribution: numbers[11],
            });
        }
    }
    Ok(ParsedYtd { as_of_date, rows })
}
