//! BX equity statement parser.
//!
//! Parses the quarterly BX Equity Statement into a snapshot, one row per
//! award, the vesting schedule, and YTD equity distributions.

use chrono::NaiveDate;
use regex::Regex;
use rust_decimal::Decimal;

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::DocumentText;
use crate::bx_wealth::parse::{lines, parse_decimal, parse_long_date};

/// One BX award row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBxAward {
    /// Award name.
    pub award_name: String,
    /// Award date.
    pub award_date: Option<NaiveDate>,
    /// Units granted.
    pub units_granted: Decimal,
    /// Units delivered.
    pub vested_units: Decimal,
    /// Units withheld for taxes (positive magnitude).
    pub gross_withheld_for_taxes: Decimal,
    /// Net units.
    pub net_units: Decimal,
    /// Unvested units.
    pub unvested_units: Decimal,
    /// Vested restricted units.
    pub vested_restricted_units: Decimal,
    /// Total outstanding/settled units.
    pub total_awards_settled: Decimal,
}

/// One scheduled vesting event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBxVesting {
    /// `vesting` or `delivery`.
    pub schedule_type: String,
    /// Event date.
    pub event_date: NaiveDate,
    /// Award name.
    pub award_name: String,
    /// Units.
    pub units: Decimal,
}

/// One BX equity distribution row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedBxDistribution {
    /// Distribution date.
    pub effective_date: Option<NaiveDate>,
    /// Rate per unit.
    pub distribution_per_unit: Decimal,
    /// Units entitled.
    pub units_entitled: Decimal,
    /// Gross amount.
    pub gross_amount: Decimal,
    /// Net amount.
    pub net_amount: Decimal,
    /// Payment source.
    pub payment_source: String,
}

/// Parsed BX equity statement.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedBxEquity {
    /// Statement as-of date.
    pub as_of_date: Option<NaiveDate>,
    /// Units granted.
    pub units_granted: Decimal,
    /// Gross withheld for taxes.
    pub gross_withheld_for_taxes: Decimal,
    /// Net units.
    pub net_units: Decimal,
    /// Unvested units.
    pub unvested_units: Decimal,
    /// Vested restricted units.
    pub vested_restricted_units: Decimal,
    /// Total units outstanding.
    pub total_awards_settled: Decimal,
    /// Value per unit.
    pub value_per_unit: Decimal,
    /// Total value.
    pub total_value: Decimal,
    /// Award rows.
    pub awards: Vec<ParsedBxAward>,
    /// Vesting schedule rows.
    pub vesting: Vec<ParsedBxVesting>,
    /// Distribution rows.
    pub distributions: Vec<ParsedBxDistribution>,
}

/// Parse a BX equity statement.
pub fn parse(text: &DocumentText) -> Result<ParsedBxEquity, BxWealthError> {
    let mut result = ParsedBxEquity {
        as_of_date: text.pages.iter().find_map(|page| {
            Regex::new(r"(?i)as of ([A-Z][a-z]+ \d{1,2}, \d{4})")
                .ok()
                .and_then(|re| re.captures(&page.text))
                .and_then(|captures| parse_long_date(captures.get(1)?.as_str()))
        }),
        ..ParsedBxEquity::default()
    };
    let total_re = Regex::new(
        r"Total BX Units\s+([\d,]+)\s+([\d,]+)\s+\(([\d,]+)\)\s+([\d,]+)\s+([\d,]+)\s+([\d,]+)\s+([\d,]+)",
    )
    .ok();
    let value_re = Regex::new(r"Value @ \$([\d,.]+)/share").ok();
    let award_re = Regex::new(
        r"^(?P<name>\d{4} .+?)\s+(?P<date>\d{1,2}/\d{1,2}/\d{2,4})\s+(?P<granted>[\d,]+|-)\s+(?P<delivered>[\d,]+|-)\s+(?P<withheld>\([\d,]+\)|-)\s+(?P<net>[\d,]+|-)\s+(?P<unvested>[\d,]+|-)\s+(?P<restricted>[\d,]+|-)\s+(?P<settled>[\d,]+|-)\s*$",
    )
    .ok();
    let distribution_re = Regex::new(
        r"^Common Units\s+(?P<date>\d{1,2}/\d{1,2}/\d{2,4})\s+\$?\s*(?P<rate>[\d,.]+)\s+(?P<units>[\d,]+)\s+-?\s*[\d,]*\s*-?\s*[\d,]*\s+(?P<total>[\d,]+)\s+[\d,]+\s+[\d,]+\s+\$\s*(?P<amount>[\d,.]+)",
    )
    .ok();

    for page in &text.pages {
        for line in lines(&page.text) {
            if let Some(re) = &value_re
                && let Some(captures) = re.captures(&line)
            {
                if let Some(value) = captures.get(1).and_then(|m| parse_decimal(m.as_str())) {
                    result.value_per_unit = value;
                }
                let values = data_numbers(&line);
                if let Some(total) = values.last().copied() {
                    result.total_value = total;
                }
            }
            if let Some(re) = &total_re
                && let Some(captures) = re.captures(&line)
            {
                let value = |index: usize| {
                    captures
                        .get(index)
                        .and_then(|m| parse_decimal(m.as_str()))
                        .unwrap_or(Decimal::ZERO)
                };
                result.units_granted = value(1);
                result.net_units = value(4);
                result.gross_withheld_for_taxes = value(3);
                result.unvested_units = value(5);
                result.vested_restricted_units = value(6);
                result.total_awards_settled = value(7);
            }
            if let Some(re) = &award_re
                && let Some(captures) = re.captures(&line)
            {
                let number = |name: &str| {
                    captures
                        .name(name)
                        .map(|m| m.as_str())
                        .filter(|value| *value != "-")
                        .and_then(parse_decimal)
                        .map(|value| value.abs())
                        .unwrap_or(Decimal::ZERO)
                };
                let award_date = captures.name("date").and_then(|m| parse_date(m.as_str()));
                result.awards.push(ParsedBxAward {
                    award_name: captures
                        .name("name")
                        .map(|m| m.as_str().trim().to_string())
                        .unwrap_or_default(),
                    award_date,
                    units_granted: number("granted"),
                    vested_units: number("delivered"),
                    gross_withheld_for_taxes: number("withheld"),
                    net_units: number("net"),
                    unvested_units: number("unvested"),
                    vested_restricted_units: number("restricted"),
                    total_awards_settled: number("settled"),
                });
            }
            if let Some(re) = &distribution_re
                && let Some(captures) = re.captures(&line)
            {
                result.distributions.push(ParsedBxDistribution {
                    effective_date: captures.name("date").and_then(|m| parse_date(m.as_str())),
                    distribution_per_unit: captures
                        .name("rate")
                        .and_then(|m| parse_decimal(m.as_str()))
                        .unwrap_or(Decimal::ZERO),
                    units_entitled: captures
                        .name("total")
                        .and_then(|m| parse_decimal(m.as_str()))
                        .unwrap_or(Decimal::ZERO),
                    gross_amount: captures
                        .name("amount")
                        .and_then(|m| parse_decimal(m.as_str()))
                        .unwrap_or(Decimal::ZERO),
                    net_amount: captures
                        .name("amount")
                        .and_then(|m| parse_decimal(m.as_str()))
                        .unwrap_or(Decimal::ZERO),
                    payment_source: "BX".to_string(),
                });
            }
        }
    }
    Ok(result)
}

fn data_numbers(line: &str) -> Vec<Decimal> {
    line.split_whitespace().filter_map(parse_decimal).collect()
}

fn parse_date(value: &str) -> Option<NaiveDate> {
    for format in ["%m/%d/%Y", "%m/%d/%y"] {
        if let Ok(date) = NaiveDate::parse_from_str(value, format) {
            return Some(date);
        }
    }
    None
}

/// Parse a single page of synthetic text.
pub fn parse_page(text: &str) -> Result<ParsedBxEquity, BxWealthError> {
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

    #[test]
    fn parses_snapshot_totals_and_value() {
        let parsed = parse_page(
            "BX Equity Statement - As of October 1, 2026\n\
             Total BX Units  3,808 1,259 (536) 723 2,282 267 2,549\n\
             Value @ $120/share $273,840 $32,040 $305,880",
        )
        .unwrap();
        assert_eq!(parsed.total_awards_settled.to_string(), "2549");
        assert_eq!(parsed.value_per_unit.to_string(), "120");
        assert_eq!(parsed.total_value.to_string(), "305880");
    }

    #[test]
    fn parses_equity_distribution_row() {
        let parsed =
            parse_page("Common Units 2/17/2026  $ 1.49 218 - 162 380 1,474 1,854  $ 2,762.46")
                .unwrap();
        assert_eq!(parsed.distributions.len(), 1);
        assert_eq!(parsed.distributions[0].net_amount.to_string(), "2762.46");
    }
}
