//! Pay slip extractor for per-period or annual payroll earning statements.

use chrono::{Datelike, NaiveDate};
use regex::Regex;
use rust_decimal::Decimal;

use crate::tax::extract::amount_tokens;
use crate::tax::model::ExtractedValue;

const DATE_PATTERN: &str = r"(?i)(?:\d{4}-\d{2}-\d{2}|\d{1,2}/\d{1,2}/\d{2,4}|(?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\s+\d{1,2},?\s+\d{4})";

fn line_is_ytd(line: &str) -> bool {
    let lower = line.to_lowercase();
    lower.contains("ytd") || lower.contains("year to date") || lower.contains("year-to-date")
}

fn contains_any(lower: &str, labels: &[&str]) -> bool {
    labels.iter().any(|label| lower.contains(label))
}

fn parse_date_token(token: &str) -> Option<NaiveDate> {
    let cleaned = token.trim().trim_end_matches([',', '.']);
    let expanded = ['/', '-'].into_iter().find_map(|separator| {
        let parts: Vec<&str> = cleaned.split(separator).collect();
        if parts.len() == 3
            && parts[0].len() <= 2
            && parts[1].len() <= 2
            && parts[2].len() == 2
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
        {
            let year = parts[2].parse::<i32>().ok()?;
            Some(format!(
                "{}{separator}{}{separator}{:04}",
                parts[0],
                parts[1],
                2000 + year
            ))
        } else {
            None
        }
    });
    let candidate = expanded.as_deref().unwrap_or(cleaned);
    for format in [
        "%Y-%m-%d",
        "%m/%d/%Y",
        "%m-%d-%Y",
        "%b %d, %Y",
        "%B %d, %Y",
        "%b %d %Y",
        "%B %d %Y",
    ] {
        if let Ok(date) = NaiveDate::parse_from_str(candidate, format) {
            return Some(date);
        }
    }
    None
}

fn dates_in_line(line: &str) -> Vec<NaiveDate> {
    let Ok(regex) = Regex::new(DATE_PATTERN) else {
        return Vec::new();
    };
    regex
        .find_iter(line)
        .filter_map(|matched| parse_date_token(matched.as_str()))
        .collect()
}

fn find_label_value(text: &str, labels: &[&str]) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    for (index, line) in lines.iter().enumerate() {
        let lower = line.to_lowercase();
        for label in labels {
            if let Some(position) = lower.find(label) {
                let after = line[position + label.len()..]
                    .trim_start_matches([':', '=', ' ', '\t'])
                    .trim();
                if !after.is_empty() {
                    return Some(after.chars().take(120).collect());
                }
                if let Some(next) = lines.get(index + 1) {
                    return Some(next.chars().take(120).collect());
                }
            }
        }
    }
    None
}

fn find_date_label(text: &str, labels: &[&str]) -> Option<NaiveDate> {
    for line in text.lines() {
        let lower = line.to_lowercase();
        for label in labels {
            if let Some(position) = lower.find(label) {
                let rest = &line[position + label.len()..];
                if let Some(date) = dates_in_line(rest).into_iter().next() {
                    return Some(date);
                }
            }
        }
    }
    None
}

fn find_period_range(text: &str) -> (Option<NaiveDate>, Option<NaiveDate>) {
    let start = find_date_label(
        text,
        &["period start", "pay period start", "pay period begin"],
    );
    let end = find_date_label(
        text,
        &["period end", "pay period end", "pay period through"],
    );
    if start.is_some() || end.is_some() {
        return (start, end);
    }
    for line in text.lines() {
        let lower = line.to_lowercase();
        if lower.contains("pay period") || lower.contains("period:") {
            let dates = dates_in_line(line);
            if dates.len() >= 2 {
                return (Some(dates[0]), Some(dates[1]));
            }
        }
    }
    (None, None)
}

fn dollar_tokens(line: &str) -> Vec<Decimal> {
    let Ok(regex) = Regex::new(r"\$\s*[\d,]+(?:\.\d+)?") else {
        return Vec::new();
    };
    regex
        .find_iter(line)
        .filter_map(|matched| parse_amount_token(matched.as_str()))
        .collect()
}

fn parse_amount_token(raw: &str) -> Option<Decimal> {
    let cleaned = raw.trim().trim_start_matches('$').replace([',', ' '], "");
    cleaned.parse::<Decimal>().ok()
}

/// Current and year-to-date amounts from one row (for example
/// `Earnings $9,791.67 $544,975.73`).
fn row_current_ytd(line: &str) -> (Option<Decimal>, Option<Decimal>) {
    let dollars = dollar_tokens(line);
    if dollars.len() >= 2 {
        return (Some(dollars[0]), Some(dollars[dollars.len() - 1]));
    }
    if dollars.len() == 1 {
        return (Some(dollars[0]), None);
    }
    let tokens = amount_tokens(line);
    match tokens.as_slice() {
        [] => (None, None),
        [only] => (Some(*only), None),
        [first, .., last] => (Some(*first), Some(*last)),
    }
}

fn row_amount(line: &str) -> Option<Decimal> {
    row_current_ytd(line).0
}

#[derive(Debug, Default)]
struct Statement {
    employer: Option<String>,
    pay_date: Option<NaiveDate>,
    period_start: Option<NaiveDate>,
    period_end: Option<NaiveDate>,
    gross_current: Option<Decimal>,
    gross_ytd: Option<Decimal>,
    net_current: Option<Decimal>,
    net_ytd: Option<Decimal>,
    federal_current: Option<Decimal>,
    federal_ytd: Option<Decimal>,
    state_current: Option<Decimal>,
    state_ytd: Option<Decimal>,
}

impl Statement {
    fn has_data(&self) -> bool {
        self.pay_date.is_some()
            || self.gross_current.is_some()
            || self.gross_ytd.is_some()
            || self.net_current.is_some()
            || self.federal_current.is_some()
            || self.state_current.is_some()
    }
}

fn split_statement_blocks(text: &str) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            let lower = line.to_lowercase();
            (lower.contains("employee name:") || lower.trim_start().starts_with("employee name"))
                .then_some(index)
        })
        .collect();
    if starts.len() <= 1 {
        return vec![text.to_string()];
    }
    starts
        .iter()
        .enumerate()
        .map(|(position, start)| {
            let end = starts.get(position + 1).copied().unwrap_or(lines.len());
            lines[*start..end].join("\n")
        })
        .filter(|block| !block.trim().is_empty())
        .collect()
}

fn parse_statement(block: &str) -> Statement {
    let mut statement = Statement {
        employer: find_label_value(
            block,
            &["employer name", "employer", "company name", "company"],
        ),
        pay_date: find_date_label(
            block,
            &["pay date", "check date", "payment date", "paid on"],
        ),
        ..Statement::default()
    };
    let (period_start, period_end) = find_period_range(block);
    statement.period_start = period_start;
    statement.period_end = period_end;
    for line in block.lines() {
        let lower = line.to_lowercase();
        if line_is_ytd(line) {
            if contains_any(
                &lower,
                &[
                    "ytd gross",
                    "year to date gross",
                    "year-to-date gross",
                    "gross ytd",
                ],
            ) {
                statement.gross_ytd = row_amount(line);
            } else if contains_any(
                &lower,
                &[
                    "ytd federal income tax",
                    "ytd federal withholding",
                    "year to date federal",
                    "year-to-date federal",
                ],
            ) {
                statement.federal_ytd = row_amount(line);
            } else if contains_any(
                &lower,
                &[
                    "ytd state income tax",
                    "ytd state withholding",
                    "year to date state",
                    "year-to-date state",
                ],
            ) {
                statement.state_ytd = row_amount(line);
            }
            continue;
        }
        if lower.trim_start().starts_with("earnings")
            || contains_any(
                &lower,
                &[
                    "gross pay",
                    "total gross",
                    "gross wages",
                    "gross earnings",
                    "current gross",
                    "gross amount",
                ],
            )
        {
            let (current, ytd) = row_current_ytd(line);
            if current.is_some() {
                statement.gross_current = current;
            }
            if statement.gross_ytd.is_none() {
                statement.gross_ytd = ytd;
            }
            continue;
        }
        if lower.trim_start().starts_with("net pay")
            || contains_any(
                &lower,
                &[
                    "net pay",
                    "net amount",
                    "take home",
                    "net earnings",
                    "net wages",
                ],
            )
        {
            let (current, ytd) = row_current_ytd(line);
            if current.is_some() {
                statement.net_current = current;
            }
            if statement.net_ytd.is_none() {
                statement.net_ytd = ytd;
            }
            continue;
        }
        if contains_any(
            &lower,
            &[
                "fed w/h",
                "federal income tax withheld",
                "federal income tax",
                "federal withholding",
                "fed withholding",
                "federal tax withheld",
            ],
        ) {
            let (current, ytd) = row_current_ytd(line);
            if current.is_some() {
                statement.federal_current = current;
            }
            if statement.federal_ytd.is_none() {
                statement.federal_ytd = ytd;
            }
            continue;
        }
        if contains_any(
            &lower,
            &[
                "ny w/h",
                "state income tax withheld",
                "state income tax",
                "state withholding",
                "state tax withheld",
                "ny state tax",
                "new york state tax",
            ],
        ) {
            let (current, ytd) = row_current_ytd(line);
            if current.is_some() {
                statement.state_current = current;
            }
            if statement.state_ytd.is_none() {
                statement.state_ytd = ytd;
            }
        }
    }
    statement
}

fn sum_statements<F>(statements: &[Statement], get: F) -> Option<Decimal>
where
    F: Fn(&Statement) -> Option<Decimal>,
{
    let values: Vec<Decimal> = statements.iter().filter_map(get).collect();
    if values.is_empty() {
        None
    } else {
        Some(values.into_iter().sum())
    }
}

fn push_amount(fields: &mut Vec<ExtractedValue>, key: &str, label: &str, amount: Option<Decimal>) {
    if let Some(amount) = amount {
        fields.push(ExtractedValue::text(
            key,
            label,
            format!("{amount:.2}"),
            Some(amount),
            Some(1),
        ));
    }
}

fn push_date(fields: &mut Vec<ExtractedValue>, key: &str, label: &str, date: Option<NaiveDate>) {
    if let Some(date) = date {
        fields.push(ExtractedValue::date(key, label, date, Some(1)));
    }
}

/// Extract pay-slip fields from text, OCR output, or an annual payroll report.
pub fn extract(text: &str) -> Vec<ExtractedValue> {
    let blocks = split_statement_blocks(text);
    let statements: Vec<Statement> = blocks
        .iter()
        .map(|block| parse_statement(block))
        .filter(Statement::has_data)
        .collect();
    let multi_period = text.to_lowercase().contains("employee name:") && statements.len() > 1;
    let latest = statements
        .iter()
        .max_by_key(|statement| statement.pay_date)
        .or_else(|| statements.last());
    let Some(latest) = latest else {
        return Vec::new();
    };

    let mut fields = Vec::new();
    if let Some(employer) = &latest.employer {
        fields.push(ExtractedValue::text(
            "pay_slip.employer",
            "Employer",
            employer.clone(),
            None,
            Some(1),
        ));
    }
    push_date(
        &mut fields,
        "pay_slip.pay_date",
        "Pay date",
        latest.pay_date,
    );
    push_date(
        &mut fields,
        "pay_slip.period_start",
        "Pay period start",
        latest.period_start,
    );
    push_date(
        &mut fields,
        "pay_slip.period_end",
        "Pay period end",
        latest.period_end,
    );

    if multi_period {
        let gross = latest
            .gross_ytd
            .or_else(|| sum_statements(&statements, |item| item.gross_current));
        let net = latest
            .net_ytd
            .or_else(|| sum_statements(&statements, |item| item.net_current));
        let federal = latest
            .federal_ytd
            .or_else(|| sum_statements(&statements, |item| item.federal_current));
        let state = latest
            .state_ytd
            .or_else(|| sum_statements(&statements, |item| item.state_current));
        push_amount(&mut fields, "pay_slip.gross_pay", "Gross pay (YTD)", gross);
        push_amount(&mut fields, "pay_slip.net_pay", "Net pay (YTD)", net);
        push_amount(
            &mut fields,
            "pay_slip.federal_withholding",
            "Federal income tax withheld (YTD)",
            federal,
        );
        push_amount(
            &mut fields,
            "pay_slip.state_withholding",
            "State income tax withheld (YTD)",
            state,
        );
        push_amount(&mut fields, "pay_slip.ytd_gross", "YTD gross pay", gross);
        push_amount(
            &mut fields,
            "pay_slip.ytd_federal_withholding",
            "YTD federal income tax withheld",
            federal,
        );
        push_amount(
            &mut fields,
            "pay_slip.ytd_state_withholding",
            "YTD state income tax withheld",
            state,
        );
    } else {
        push_amount(
            &mut fields,
            "pay_slip.gross_pay",
            "Gross pay",
            latest.gross_current.or(latest.gross_ytd),
        );
        push_amount(
            &mut fields,
            "pay_slip.net_pay",
            "Net pay",
            latest.net_current.or(latest.net_ytd),
        );
        push_amount(
            &mut fields,
            "pay_slip.federal_withholding",
            "Federal income tax withheld",
            latest.federal_current.or(latest.federal_ytd),
        );
        push_amount(
            &mut fields,
            "pay_slip.state_withholding",
            "State income tax withheld",
            latest.state_current.or(latest.state_ytd),
        );
        push_amount(
            &mut fields,
            "pay_slip.ytd_gross",
            "YTD gross pay",
            latest.gross_ytd,
        );
        push_amount(
            &mut fields,
            "pay_slip.ytd_federal_withholding",
            "YTD federal income tax withheld",
            latest.federal_ytd,
        );
        push_amount(
            &mut fields,
            "pay_slip.ytd_state_withholding",
            "YTD state income tax withheld",
            latest.state_ytd,
        );
    }
    fields
}

/// Derive the tax year from extracted pay-slip dates.
pub fn tax_year_from_fields(fields: &[ExtractedValue]) -> Option<i32> {
    for key in [
        "pay_slip.pay_date",
        "pay_slip.period_end",
        "pay_slip.period_start",
    ] {
        if let Some(year) = fields
            .iter()
            .find(|field| field.field_key == key)
            .and_then(|field| field.value_date.map(|date| date.year()))
        {
            return Some(year);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "Employer: Example Employer\n\
Pay Date: 12/31/2026\n\
Pay Period: 12/16/2026 - 12/31/2026\n\
Gross Pay: $5,000.00\n\
Net Pay: $3,850.00\n\
Federal Income Tax Withheld: $900.00\n\
State Income Tax Withheld: $250.00\n\
YTD Gross Pay: $60,000.00\n\
YTD Federal Income Tax Withheld: $10,800.00\n\
YTD State Income Tax Withheld: $3,000.00\n";

    #[test]
    fn extracts_current_and_ytd_pay_period_values() {
        let fields = extract(SAMPLE);
        let get = |key: &str| {
            fields
                .iter()
                .find(|field| field.field_key == key)
                .cloned()
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        assert_eq!(get("pay_slip.employer").value, "Example Employer");
        assert_eq!(
            get("pay_slip.pay_date").value_date,
            NaiveDate::from_ymd_opt(2026, 12, 31)
        );
        assert_eq!(
            get("pay_slip.period_start").value_date,
            NaiveDate::from_ymd_opt(2026, 12, 16)
        );
        assert_eq!(get("pay_slip.gross_pay").amount, Some(Decimal::from(5000)));
        assert_eq!(get("pay_slip.net_pay").amount, Some(Decimal::from(3850)));
        assert_eq!(
            get("pay_slip.federal_withholding").amount,
            Some(Decimal::from(900))
        );
        assert_eq!(
            get("pay_slip.state_withholding").amount,
            Some(Decimal::from(250))
        );
        assert_eq!(get("pay_slip.ytd_gross").amount, Some(Decimal::from(60000)));
        assert_eq!(
            get("pay_slip.ytd_federal_withholding").amount,
            Some(Decimal::from(10800))
        );
        assert_eq!(
            get("pay_slip.ytd_state_withholding").amount,
            Some(Decimal::from(3000))
        );
        assert_eq!(tax_year_from_fields(&fields), Some(2026));
    }

    #[test]
    fn handles_explicit_period_labels_and_alternate_date_formats() {
        let fields = extract(
            "Company Name:\nAcme LLC\n\
Pay Date: 2026-01-15\n\
Period Start: 2025-12-16\n\
Period End: 2026-01-15\n\
Total Gross: 2,500.00\n\
Take Home: 2,000.00\n\
Federal Withholding: 300.00\n\
NY State Tax: 100.00\n",
        );
        let keys: Vec<&str> = fields.iter().map(|f| f.field_key.as_str()).collect();
        assert!(keys.contains(&"pay_slip.employer"));
        assert!(keys.contains(&"pay_slip.pay_date"));
        assert!(keys.contains(&"pay_slip.period_start"));
        assert!(keys.contains(&"pay_slip.period_end"));
        assert_eq!(tax_year_from_fields(&fields), Some(2026));
        let employer = fields
            .iter()
            .find(|f| f.field_key == "pay_slip.employer")
            .expect("employer");
        assert_eq!(employer.value, "Acme LLC");
    }

    #[test]
    fn parses_annual_statement_reports_using_latest_ytd_totals() {
        let report = "\
Employee Name: Lior Nevo Pay Date: 12/31/2026\n\
Pay Period: 12/16/2026 - 12/31/2026\n\
Employer Name: Example Employer\n\
Earnings $9,791.67 6,739.09 $544,975.73\n\
Fed W/H $1,742.50 $138,140.64\n\
NY W/H $550.54 $47,927.34\n\
Net Pay $6,609.07 $253,284.13\n\
Employee Name: Lior Nevo Pay Date: 12/15/2026\n\
Pay Period: 12/1/2026 - 12/15/2026\n\
Earnings $9,791.67 $310,184.06\n\
Fed W/H $1,600.00 $90,000.00\n\
NY W/H $500.00 $30,000.00\n\
Net Pay $6,057.56 $136,541.56\n";
        let fields = extract(report);
        let get = |key: &str| {
            fields
                .iter()
                .find(|field| field.field_key == key)
                .cloned()
                .unwrap_or_else(|| panic!("missing {key}"))
        };
        assert_eq!(
            get("pay_slip.gross_pay").amount,
            Some(Decimal::new(54497573, 2))
        );
        assert_eq!(
            get("pay_slip.ytd_gross").amount,
            Some(Decimal::new(54497573, 2))
        );
        assert_eq!(
            get("pay_slip.federal_withholding").amount,
            Some(Decimal::new(13814064, 2))
        );
        assert_eq!(
            get("pay_slip.state_withholding").amount,
            Some(Decimal::new(4792734, 2))
        );
        assert_eq!(
            get("pay_slip.net_pay").amount,
            Some(Decimal::new(25328413, 2))
        );
        assert_eq!(
            get("pay_slip.pay_date").value_date,
            NaiveDate::from_ymd_opt(2026, 12, 31)
        );
    }

    #[test]
    fn sum_current_periods_when_annual_report_has_no_ytd_columns() {
        let report = "\
Employee Name: Lior Nevo Pay Date: 1/31/2026\n\
Pay Period: 1/1/2026 - 1/15/2026\n\
Earnings $1,000.00\n\
Fed W/H $100.00\n\
NY W/H $20.00\n\
Net Pay $800.00\n\
Employee Name: Lior Nevo Pay Date: 1/15/2026\n\
Pay Period: 1/1/2026 - 1/15/2026\n\
Earnings $1,500.00\n\
Fed W/H $150.00\n\
NY W/H $30.00\n\
Net Pay $1,200.00\n";
        let fields = extract(report);
        let amount = |key: &str| {
            fields
                .iter()
                .find(|field| field.field_key == key)
                .and_then(|field| field.amount)
        };
        assert_eq!(amount("pay_slip.gross_pay"), Some(Decimal::from(2500)));
        assert_eq!(
            amount("pay_slip.federal_withholding"),
            Some(Decimal::from(250))
        );
        assert_eq!(
            amount("pay_slip.state_withholding"),
            Some(Decimal::from(50))
        );
        assert_eq!(amount("pay_slip.net_pay"), Some(Decimal::from(2000)));
    }

    #[test]
    fn parses_dates_and_handles_missing_values() {
        assert!(extract("").is_empty());
        assert_eq!(tax_year_from_fields(&extract("")), None);
        assert_eq!(
            parse_date_token("Dec 31, 2026"),
            NaiveDate::from_ymd_opt(2026, 12, 31)
        );
        assert_eq!(parse_date_token("not a date"), None);
        assert!(dates_in_line("period 12/01/2026 - 12/15/2026").len() == 2);
        let fields = extract("Pay Period: 12/01/26 - 12/15/26\nGross Pay: 10");
        assert_eq!(
            fields
                .iter()
                .filter(|f| f.field_key.starts_with("pay_slip.period_"))
                .count(),
            2
        );
        let two_digit_year = extract("Pay Date: 12/31/26\nGross Pay: 10");
        assert_eq!(tax_year_from_fields(&two_digit_year), Some(2026));
    }
}
