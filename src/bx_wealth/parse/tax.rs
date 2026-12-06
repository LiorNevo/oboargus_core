//! Tax document parser for K-1s, summaries, PTET, withholding, and estimates.
//!
//! The parser is intentionally conservative: it records the key totals and
//! line items it can identify with a label, and never invents values.

use std::collections::BTreeMap;

use rust_decimal::Decimal;

use crate::bx_wealth::classify::{Classification, DocumentFamily};
use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::DocumentText;
use crate::bx_wealth::parse::{lines, numeric_tokens};

/// One parsed tax line item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTaxLine {
    /// Stable line id within the document.
    pub line_id: String,
    /// Optional box identifier.
    pub line_box: Option<String>,
    /// Human-readable description.
    pub line_description: String,
    /// Amount.
    pub amount: Decimal,
    /// Sort order.
    pub sort_order: i32,
}

/// Parsed tax record.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedTax {
    /// Form type label.
    pub form_type: String,
    /// Partner reference.
    pub partner_reference: Option<String>,
    /// Key totals by label.
    pub key_totals: BTreeMap<String, Decimal>,
    /// Line items.
    pub line_items: Vec<ParsedTaxLine>,
}

/// Parse a tax document.
pub fn parse(
    classification: &Classification,
    text: &DocumentText,
) -> Result<ParsedTax, BxWealthError> {
    let mut result = ParsedTax {
        form_type: form_type(classification.family).to_string(),
        partner_reference: partner_reference(text),
        ..ParsedTax::default()
    };
    let labels = [
        "Ordinary business income",
        "Net rental real estate income",
        "Net short-term capital gain",
        "Net long-term capital gain",
        "Section 1231 gain",
        "Other income",
        "Section 179 deduction",
        "Other deductions",
        "Total distributive share",
        "Withholding",
        "PTET",
    ];
    let mut seen = std::collections::BTreeSet::new();
    let mut order = 0i32;
    for page in &text.pages {
        for line in lines(&page.text) {
            let lower = line.to_lowercase();
            for label in labels {
                if !lower.contains(&label.to_lowercase()) {
                    continue;
                }
                let values = numeric_tokens(&line);
                let Some(amount) = values.last().copied() else {
                    continue;
                };
                let key = label.to_string();
                if !seen.insert(key.clone()) {
                    continue;
                }
                result.key_totals.insert(key.clone(), amount);
                result.line_items.push(ParsedTaxLine {
                    line_id: slug(&key),
                    line_box: line_box(&line),
                    line_description: key,
                    amount,
                    sort_order: order,
                });
                order += 1;
                break;
            }
        }
    }
    Ok(result)
}

fn form_type(family: DocumentFamily) -> &'static str {
    match family {
        DocumentFamily::ScheduleK1 => "K-1",
        DocumentFamily::K1Summary => "K-1 Summary",
        DocumentFamily::PtetSummary => "PTET",
        DocumentFamily::CompositeWithholding => "Composite Withholding",
        DocumentFamily::CarriedInterestTaxEstimate => "Carried Interest Estimate",
        DocumentFamily::TaxResidencyNotice => "Tax Residency",
        _ => "Tax",
    }
}

fn partner_reference(text: &DocumentText) -> Option<String> {
    for page in &text.pages {
        for line in lines(&page.text) {
            if line.len() > 3
                && line
                    .chars()
                    .all(|character| character.is_alphabetic() || character.is_whitespace())
                && line.split_whitespace().count() >= 2
                && line.split_whitespace().count() <= 4
            {
                return Some(line);
            }
        }
    }
    None
}

fn line_box(line: &str) -> Option<String> {
    let first = line.split_whitespace().next()?;
    if first.len() <= 4
        && first
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || character == '-')
    {
        Some(first.to_string())
    } else {
        None
    }
}

fn slug(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .map(|character| {
            if character.is_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect::<String>()
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Parse a single page of synthetic text for tests.
pub fn parse_page(text: &str) -> Result<ParsedTax, BxWealthError> {
    parse(
        &Classification {
            family: DocumentFamily::ScheduleK1,
            fund_code: Some("BCP VIII".to_string()),
            document_date: None,
            tax_year: Some(2025),
            jurisdiction: Some("federal".to_string()),
            reason: None,
        },
        &DocumentText {
            pages: vec![crate::bx_wealth::extract::TextPage {
                page: 1,
                text: text.to_string(),
            }],
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_key_totals_and_deduplicates_labels() {
        let parsed = parse_page(
            "Box 1 Ordinary business income (loss) 1,234\n\
             Box 9a Net long-term capital gain (loss) 56\n\
             Box 1 Ordinary business income (loss) 1,234",
        )
        .unwrap();
        assert_eq!(parsed.key_totals.len(), 2);
        assert_eq!(parsed.line_items.len(), 2);
        assert_eq!(
            parsed
                .key_totals
                .get("Ordinary business income")
                .unwrap()
                .to_string(),
            "1234"
        );
    }
}
