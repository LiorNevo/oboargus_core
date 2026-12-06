//! Investor statement parser.

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::DocumentText;
use crate::bx_wealth::fund_catalog::resolve_fund_in_text;
use crate::bx_wealth::parse::{ParsedValuation, lines, numeric_tokens, parse_long_date};

/// Parse the fund summary rows of an investor statement.
pub fn parse(text: &DocumentText) -> Result<Vec<ParsedValuation>, BxWealthError> {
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
            if numbers.len() < 10 {
                continue;
            }
            let values = &numbers[numbers.len() - 10..];
            rows.push(ParsedValuation {
                fund_code: fund.short_code.to_string(),
                as_of_date,
                carried_interest: values[0],
                mandatory_commitment: values[1],
                optional_side_by_side: values[2],
                total_remaining_invested_capital: values[3],
                firm_pending_third_party_loans: values[4],
                third_party_loan: values[5],
                total_net_invested: values[6],
                unrealized_invested_capital: values[7],
                unrealized_carried_interest: values[8],
                total_unrealized_value: values[9],
                source_page: page.page as i32,
            });
        }
    }
    Ok(rows)
}

/// Parse a single page of synthetic text.
pub fn parse_page(text: &str) -> Result<Vec<ParsedValuation>, BxWealthError> {
    parse(&DocumentText {
        pages: vec![crate::bx_wealth::extract::TextPage {
            page: 1,
            text: text.to_string(),
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use rust_decimal::Decimal;

    #[test]
    fn parses_fund_summary_rows() {
        let text = "As of September 30, 2026\n\
                    Real Estate BREP X - - 49,922 49,922 968 - 48,954 65,700 - 65,700";
        let rows = parse_page(text).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].fund_code, "BREP X");
        assert_eq!(rows[0].total_unrealized_value, Decimal::new(6_570_000, 2));
        assert_eq!(rows[0].as_of_date, NaiveDate::from_ymd_opt(2026, 9, 30));
    }
}
