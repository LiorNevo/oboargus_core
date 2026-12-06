//! Fund distribution parser.

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::DocumentText;
use crate::bx_wealth::fund_catalog::resolve_fund_in_text;
use crate::bx_wealth::parse::{
    DistributionComponents, ParsedDistribution, ParsedWithholding, lines, numeric_tokens,
    parse_long_date,
};

/// Parse a fund distribution statement.
pub fn parse(text: &DocumentText) -> Result<Vec<ParsedDistribution>, BxWealthError> {
    let statement_date = text
        .pages
        .iter()
        .find_map(|page| parse_long_date(&page.text));
    let mut rows = Vec::new();
    for page in &text.pages {
        let mut current_fund: Option<String> = None;
        for (line_index, line) in lines(&page.text).into_iter().enumerate() {
            if line.starts_with("Subtotal") || line.starts_with("Total") {
                continue;
            }
            if let Some(fund) = resolve_fund_in_text(&line) {
                current_fund = Some(fund.short_code.to_string());
            }
            let Some(fund_code) = current_fund.clone() else {
                continue;
            };
            let numbers = numeric_tokens(&line);
            if numbers.len() < 12 {
                continue;
            }
            let values = &numbers[numbers.len() - 12..];
            let components = DistributionComponents {
                return_of_capital: values[0],
                gain_on_investment: values[1],
                current_income: values[2],
                gross_performance_fees: values[3],
                performance_fee_adjustments: values[4],
                subtotal_gross_distribution: values[5],
                holdback: values[6],
                firm_pending_third_party_loans: values[7],
                third_party_loan: values[8],
                ptet_withholding: values[9],
                other_withholding: values[10],
                total_net_distribution: values[11],
            };
            let mut withholdings = Vec::new();
            if !components.ptet_withholding.is_zero() {
                withholdings.push(ParsedWithholding {
                    jurisdiction: "US".to_string(),
                    withholding_type: "ptet".to_string(),
                    amount: components.ptet_withholding,
                });
            }
            if !components.other_withholding.is_zero() {
                withholdings.push(ParsedWithholding {
                    jurisdiction: "US".to_string(),
                    withholding_type: "other".to_string(),
                    amount: components.other_withholding,
                });
            }
            rows.push(ParsedDistribution {
                fund_code,
                investment_name: investment_name(&line),
                effective_date: statement_date,
                components,
                withholdings,
                source_page: page.page as i32,
                line_index: line_index as i32,
            });
        }
    }
    Ok(rows)
}

fn investment_name(line: &str) -> String {
    let mut words = Vec::new();
    for word in line.split_whitespace() {
        if crate::bx_wealth::parse::parse_decimal(word).is_some() {
            break;
        }
        words.push(word);
    }
    words.join(" ").chars().take(160).collect()
}

/// Parse a single page of synthetic text.
pub fn parse_page(text: &str) -> Result<Vec<ParsedDistribution>, BxWealthError> {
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
    use rust_decimal::Decimal;

    #[test]
    fn parses_distribution_components() {
        let text = "FEBRUARY 25, 2026\n\
                    Blackstone Real Estate Holdings (Offshore) X-ESC L.P. Count Last Mile Logistics Portfolio 9.17 9.19 - - - 18.36 - - - (1.00) - 17.36";
        let rows = parse_page(text).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].fund_code, "BREP X");
        assert_eq!(
            rows[0].components.total_net_distribution,
            Decimal::new(1_736, 2)
        );
        assert_eq!(rows[0].components.ptet_withholding, Decimal::new(-100, 2));
        assert!(rows[0].effective_date.is_some());
    }
}
