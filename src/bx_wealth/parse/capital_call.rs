//! Capital call parser.

use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::{DocumentText, TextPage};
use crate::bx_wealth::fund_catalog::resolve_fund_in_text;
use crate::bx_wealth::parse::{
    ParsedCapitalCall, ParsedContribution, lines, parse_decimal, parse_long_date,
};

/// Parse a capital call notice.
pub fn parse(text: &DocumentText) -> Result<ParsedCapitalCall, BxWealthError> {
    let mut result = ParsedCapitalCall {
        notice_date: parse_notice_date(text),
        due_date: parse_due_date(text),
        contributions: Vec::new(),
        total_amount_due: parse_total_due(text),
    };
    for page in &text.pages {
        let mut current_fund: Option<String> = None;
        for line in lines(&page.text) {
            if line.starts_with("Subtotal") || line.starts_with("Total") {
                continue;
            }
            if let Some(fund) = resolve_fund_in_text(&line) {
                current_fund = Some(fund.short_code.to_string());
            }
            let Some(row) = parse_row(&line) else {
                continue;
            };
            let fund_code = if line.trim_start().starts_with("Other ") {
                String::new()
            } else {
                current_fund.clone().unwrap_or_default()
            };
            if fund_code.is_empty() && !line.trim_start().starts_with("Other ") {
                continue;
            }
            if row.total_amount_due <= Decimal::ZERO {
                continue;
            }
            result.contributions.push(ParsedContribution {
                fund_code: fund_code.clone(),
                investment_name: investment_name(&line, &fund_code),
                investment_date: parse_investment_date(&line),
                election_period: parse_election_period(&line),
                amount_type: amount_type(&row),
                amount: row.total_amount_due,
                carried_interest: row.carried_interest,
                mandatory_investment: row.mandatory_investment,
                optional_side_by_side: row.optional_side_by_side,
                total_capital_investment: row.total_capital_investment,
                financing_amount: row.financing_amount,
                source_page: page.page as i32,
            });
        }
    }
    Ok(result)
}

#[derive(Debug, Default)]
struct Row {
    carried_interest: Decimal,
    mandatory_investment: Decimal,
    optional_side_by_side: Decimal,
    total_capital_investment: Decimal,
    financing_amount: Decimal,
    total_amount_due: Decimal,
}

fn parse_row(line: &str) -> Option<Row> {
    let re = Regex::new(
        r"(-|[\d,]+\.\d{2})\s+(-|[\d,]+\.\d{2})\s+(-|[\d,]+\.\d{2})\s+(-|[\d,]+\.\d{2})\s+(-|[\d,]+\.\d{2})\s+(-|[\d,]+\.\d{2})\s*$",
    )
    .ok()?;
    let captures = re.captures(line)?;
    let value = |index: usize| -> Decimal {
        captures
            .get(index)
            .map(|matched| matched.as_str())
            .filter(|value| *value != "-")
            .and_then(parse_decimal)
            .unwrap_or(Decimal::ZERO)
    };
    Some(Row {
        carried_interest: value(1),
        mandatory_investment: value(2),
        optional_side_by_side: value(3),
        total_capital_investment: value(4),
        financing_amount: value(5),
        total_amount_due: value(6),
    })
}

fn amount_type(row: &Row) -> String {
    if row.carried_interest > Decimal::ZERO {
        "carried_interest".to_string()
    } else if row.mandatory_investment > Decimal::ZERO {
        "mandatory".to_string()
    } else if row.optional_side_by_side > Decimal::ZERO {
        "optional_side_by_side".to_string()
    } else if row.financing_amount > Decimal::ZERO {
        "financing".to_string()
    } else {
        "other".to_string()
    }
}

fn parse_notice_date(text: &DocumentText) -> Option<NaiveDate> {
    let re = Regex::new(r"Capital Call\s*([A-Z][a-z]+ \d{1,2}, \d{4})").ok()?;
    text.pages
        .iter()
        .find_map(|page| re.captures(&page.text))
        .and_then(|captures| parse_long_date(captures.get(1)?.as_str()))
}

fn parse_due_date(text: &DocumentText) -> Option<NaiveDate> {
    let re = Regex::new(r"Due on ([A-Z][a-z]+ \d{1,2}, \d{4})").ok()?;
    text.pages
        .iter()
        .find_map(|page| re.captures(&page.text))
        .and_then(|captures| parse_long_date(captures.get(1)?.as_str()))
}

fn parse_total_due(text: &DocumentText) -> Option<Decimal> {
    let re = Regex::new(r"Total Amount Due By[^\n]*?\$?([\d,]+\.\d{2})").ok()?;
    text.pages.iter().find_map(|page| {
        re.captures(&page.text)
            .and_then(|captures| parse_decimal(captures.get(1)?.as_str()))
    })
}

fn parse_investment_date(line: &str) -> Option<NaiveDate> {
    let re = Regex::new(r"(\d{1,2}/\d{1,2}/\d{2,4})").ok()?;
    let value = re.captures(line)?.get(1)?.as_str();
    for format in ["%m/%d/%Y", "%m/%d/%y"] {
        if let Ok(date) = NaiveDate::parse_from_str(value, format) {
            return Some(date);
        }
    }
    None
}

fn parse_election_period(line: &str) -> Option<String> {
    let re = Regex::new(r"(\d{4} Annual Period|Not Applicable|\d{4} [A-Z] Period)").ok()?;
    re.captures(line)
        .and_then(|captures| captures.get(1))
        .map(|matched| matched.as_str().to_string())
}

fn investment_name(line: &str, fund_code: &str) -> String {
    let start = if fund_code.is_empty() {
        line.find("Other ")
            .map(|index| index + "Other ".len())
            .unwrap_or(0)
    } else {
        line.find(fund_code)
            .map(|index| index + fund_code.len())
            .unwrap_or(0)
    };
    let rest = &line[start..];
    let stop = rest
        .find(|character: char| character.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..stop]
        .trim_matches(|character: char| character == '-' || character.is_whitespace())
        .to_string()
}

/// Parse a single page of synthetic text (used by tests).
pub fn parse_page(text: &str) -> Result<ParsedCapitalCall, BxWealthError> {
    parse(&DocumentText {
        pages: vec![TextPage {
            page: 1,
            text: text.to_string(),
        }],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fund_lines_and_due_total() {
        let text = "Capital CallFEBRUARY 12, 2026\nDue on February 23, 2026\n\
                    Real Estate BREP X Altus Affordable Housing Portfolio 8/13/2025 2025 Annual Period - - 220.46 220.46 - 220.46\n\
                    Total Amount Due By 2/23/2026 $14,094.10";
        let parsed = parse_page(text).unwrap();
        assert_eq!(parsed.due_date, NaiveDate::from_ymd_opt(2026, 2, 23));
        assert_eq!(parsed.total_amount_due, Some(Decimal::new(1_409_410, 2)));
        assert!(!parsed.contributions.is_empty());
        assert_eq!(parsed.contributions[0].fund_code, "BREP X");
        assert_eq!(parsed.contributions[0].amount, Decimal::new(22_046, 2));
    }
}
