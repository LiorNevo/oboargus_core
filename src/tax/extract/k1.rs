//! Schedule K-1 extractor for partnership PDFs.

use regex::Regex;
use rust_decimal::Decimal;

use crate::tax::extract::K1AllocationDraft;
use crate::tax::extract::{extract_ein, find_amount, parse_amount};
use crate::tax::model::{ExtractedValue, mask_identifier};

/// Extract K-1 boxes and per-entity allocations.
pub fn extract(text: &str, tax_year: i32) -> (Vec<ExtractedValue>, Vec<K1AllocationDraft>) {
    let entity_name = text
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            let lower = trimmed.to_lowercase();
            if lower.starts_with("entity name:")
                || lower.starts_with("partnership:")
                || lower.starts_with("partnership name:")
            {
                trimmed
                    .split_once(':')
                    .map(|(_, v)| v.trim().to_string())
                    .filter(|v| !v.is_empty())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "Unknown Partnership".to_string());
    let ein_raw = extract_ein(text);
    let ein_masked = ein_raw.as_deref().map(mask_identifier);
    let fund_code = Regex::new(r"(?i)(?:fund(?: code)?|entity)\s*[:=]\s*([A-Z0-9 .\-]{2,40})")
        .ok()
        .and_then(|re| re.captures(text))
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string());

    let mut fields = vec![ExtractedValue::text(
        "k1.entity_name",
        "Partnership entity",
        entity_name.clone(),
        None,
        Some(1),
    )];
    if let Some(ein) = &ein_masked {
        fields.push(ExtractedValue::text(
            "k1.entity_ein_masked",
            "Partnership EIN (masked)",
            ein.clone(),
            None,
            Some(1),
        ));
    }
    if let Some(fund) = &fund_code {
        fields.push(ExtractedValue::text(
            "k1.fund_code",
            "Fund code",
            fund.clone(),
            None,
            Some(1),
        ));
    }

    let boxes: [(&str, &str, &[&str], &str); 9] = [
        (
            "1",
            "Ordinary business income",
            &["Ordinary business income", "Box 1"],
            "nonpassive",
        ),
        (
            "2",
            "Net rental real estate income",
            &["Net rental real estate income", "Box 2"],
            "passive",
        ),
        (
            "5",
            "Interest income",
            &["Interest income", "Box 5"],
            "portfolio",
        ),
        (
            "6A",
            "Ordinary dividends",
            &["Ordinary dividends", "Box 6A", "6a"],
            "portfolio",
        ),
        (
            "6B",
            "Qualified dividends",
            &["Qualified dividends", "Box 6B", "6b"],
            "portfolio",
        ),
        (
            "9A",
            "Long-term capital gain",
            &["Long-term capital gain", "Box 9A", "9a"],
            "portfolio",
        ),
        (
            "13H",
            "Investment interest expense",
            &["Investment interest expense", "Box 13H", "13H", "13h"],
            "portfolio",
        ),
        (
            "16L",
            "Foreign taxes paid",
            &[
                "Foreign taxes paid",
                "Foreign tax paid",
                "Box 16L",
                "16L",
                "16l",
            ],
            "portfolio",
        ),
        (
            "20A",
            "Investment income",
            &["Investment income", "Box 20A", "20A", "20a"],
            "portfolio",
        ),
    ];
    let mut allocations = Vec::new();
    for (box_code, label, labels, classification) in boxes {
        let amount = find_amount(text, labels).or_else(|| {
            let pattern = format!(r"(?i)Box\s*{box_code}\s*[:=]\s*([$()0-9,.\-]+)");
            Regex::new(&pattern)
                .ok()
                .and_then(|re| re.captures(text))
                .and_then(|c| c.get(1))
                .and_then(|m| parse_amount(m.as_str()))
        });
        let Some(amount) = amount else { continue };
        fields.push(ExtractedValue::text(
            format!("k1.box{}", box_code.to_lowercase()),
            format!("K-1 Box {box_code}: {label}"),
            format!("{amount:.2}"),
            Some(amount),
            Some(1),
        ));
        allocations.push(K1AllocationDraft {
            entity_name: entity_name.clone(),
            entity_ein_masked: ein_masked.clone(),
            fund_code: fund_code.clone(),
            box_code: box_code.to_string(),
            line_description: Some(label.to_string()),
            country_code: None,
            passive_classification: Some(classification.to_string()),
            amount: Some(amount),
            text_value: None,
            source_page: Some(1),
            source_cell: None,
        });
    }
    let _ = tax_year;
    let _: Option<Decimal> = None;
    (fields, allocations)
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    #[test]
    fn extracts_fund_box_fallbacks_and_uses_unknown_entity_default() {
        let (fields, allocations) = extract(
            "Partnership:\nFund Code: BX2025\nEIN: 12-3456789\nBox  2: 154.00\nBox  5: 25.00\nBox 16L: 3.00\n",
            2025,
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "k1.entity_name" && f.value == "Unknown Partnership")
        );
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "k1.fund_code" && f.value == "BX2025")
        );
        assert!(
            allocations
                .iter()
                .any(|a| a.box_code == "2" && a.amount == Some(Decimal::from(154)))
        );
        assert!(allocations.iter().any(|a| a.box_code == "5"));
        assert!(allocations.iter().any(|a| a.box_code == "16L"));
        assert!(
            allocations
                .iter()
                .all(|a| a.entity_name == "Unknown Partnership")
        );

        let (fields_no_fund, _) =
            extract("Entity Name: Example Fund\nFund: FUNDX\nBox 1: 10\n", 2025);
        assert!(
            fields_no_fund
                .iter()
                .any(|f| f.field_key == "k1.entity_name" && f.value == "Example Fund")
        );
        assert!(fields_no_fund.iter().any(|f| f.field_key == "k1.fund_code"));
    }
}
