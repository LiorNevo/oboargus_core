//! K-1 summary / PTET workbook extractor.

use rust_decimal::Decimal;

use crate::bx_wealth::extract::SheetRows;
use crate::tax::extract::{K1AllocationDraft, extract_ein, parse_amount};
use crate::tax::model::{ExtractedValue, mask_identifier};

fn is_box_code(cell: &str) -> bool {
    let trimmed = cell.trim();
    !trimmed.is_empty()
        && trimmed.len() <= 4
        && trimmed.chars().next().is_some_and(|c| c.is_ascii_digit())
        && trimmed.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Normalize v1 K-1 summary workbook rows or pipe-delimited text rows.
pub fn extract(
    text: &str,
    sheets: &[SheetRows],
    tax_year: i32,
) -> (Vec<ExtractedValue>, Vec<K1AllocationDraft>) {
    let mut rows: Vec<(Option<String>, Vec<String>)> = Vec::new();
    for sheet in sheets {
        for row in &sheet.rows {
            rows.push((Some(sheet.name.clone()), row.clone()));
        }
    }
    if rows.is_empty() {
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let cells: Vec<String> = line.split('|').map(|c| c.trim().to_string()).collect();
            if cells.len() > 1 {
                rows.push((None, cells));
            }
        }
    }
    let mut fields = Vec::new();
    let mut allocations = Vec::new();
    let mut current_entity = String::new();
    let mut current_ein: Option<String> = None;
    let mut current_fund: Option<String> = None;
    for (sheet_name, row) in rows {
        let cells: Vec<String> = row.into_iter().map(|c| c.trim().to_string()).collect();
        if cells.iter().all(String::is_empty) {
            continue;
        }
        if let Some(ein_index) = cells.iter().position(|c| extract_ein(c).is_some()) {
            if let Some(ein_raw) = extract_ein(&cells[ein_index]) {
                current_ein = Some(mask_identifier(&ein_raw));
            }
            // Entity name is the alphabetic cell immediately before the EIN.
            if let Some(name) = cells[..ein_index]
                .iter()
                .rev()
                .find(|c| !c.is_empty() && c.chars().any(|ch| ch.is_ascii_alphabetic()))
            {
                current_entity = name.clone();
            } else if let Some(name) = cells.iter().skip(ein_index + 1).find(|c| {
                !c.is_empty() && c.chars().any(|ch| ch.is_ascii_alphabetic()) && !is_box_code(c)
            }) && current_entity.is_empty()
            {
                current_entity = name.clone();
            }
            if let Some(fund) = cells.iter().find(|c| {
                let upper = c.to_uppercase();
                !upper.contains(' ')
                    && (upper.contains("BX")
                        || upper.contains("BEP")
                        || upper.contains("BREP")
                        || upper.contains("BTOF"))
            }) {
                current_fund = Some(fund.clone());
            }
        }
        let Some(box_index) = cells.iter().position(|c| is_box_code(c)) else {
            continue;
        };
        let box_code = cells[box_index].to_uppercase();
        let amount = cells
            .iter()
            .skip(box_index + 1)
            .rev()
            .find_map(|cell| parse_amount(cell.replace(',', "").as_str()));
        let Some(amount) = amount else { continue };
        let entity_name = if current_entity.is_empty() {
            cells
                .iter()
                .find(|c| c.chars().any(|ch| ch.is_ascii_alphabetic()))
                .cloned()
                .unwrap_or_else(|| "Unknown Partnership".to_string())
        } else {
            current_entity.clone()
        };
        let description = cells
            .get(box_index + 1)
            .filter(|c| c.chars().any(|ch| ch.is_ascii_alphabetic()))
            .cloned();
        let passive = if description
            .as_deref()
            .is_some_and(|d| d.to_lowercase().contains("passive"))
        {
            "passive"
        } else if matches!(
            box_code.as_str(),
            "5" | "6A" | "6B" | "9A" | "13H" | "16L" | "20A"
        ) {
            "portfolio"
        } else {
            "nonpassive"
        };
        let page = sheet_name.as_ref().map(|name| {
            if name.eq_ignore_ascii_case("Federal") {
                1
            } else {
                2
            }
        });
        allocations.push(K1AllocationDraft {
            entity_name: entity_name.clone(),
            entity_ein_masked: current_ein.clone(),
            fund_code: current_fund.clone(),
            box_code: box_code.clone(),
            line_description: description.clone(),
            country_code: None,
            passive_classification: Some(passive.to_string()),
            amount: Some(amount),
            text_value: None,
            source_page: page,
            source_cell: Some(format!("row:{}", box_index + 1)),
        });
        fields.push(ExtractedValue::text(
            format!(
                "k1_summary.{}.{}",
                entity_name.to_lowercase().replace(' ', "_"),
                box_code.to_lowercase()
            ),
            format!("K-1 summary {entity_name} Box {box_code}"),
            format!("{amount:.2}"),
            Some(amount),
            page,
        ));
    }
    if !allocations.is_empty() {
        fields.push(ExtractedValue::text(
            "k1_summary.entity_count",
            "K-1 summary entity count",
            allocations
                .iter()
                .map(|a| a.entity_name.clone())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                .to_string(),
            None,
            Some(1),
        ));
    }
    let _ = tax_year;
    let _: Option<Decimal> = None;
    (fields, allocations)
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    fn row(cells: &[&str]) -> Vec<String> {
        cells.iter().map(|c| (*c).to_string()).collect()
    }

    #[test]
    fn extracts_sheets_with_names_funds_and_passive_classifications() {
        let sheets = vec![
            SheetRows {
                name: "Federal".to_string(),
                rows: vec![
                    row(&[
                        "ENTITY NAME",
                        "ENTITY EIN",
                        "LINE DESCRIPTION",
                        "CODE",
                        "TOTAL",
                    ]),
                    row(&[]),
                    row(&["ONLY TEXT"]),
                    row(&["1", "not an amount"]),
                    row(&[
                        "98-1565398",
                        "Fallback Partnership",
                        "BX2025",
                        "1",
                        "154.00",
                    ]),
                    row(&["Passive Fund", "98-1565399", "2", "Passive rental", "50.00"]),
                    row(&["Portfolio Fund", "98-1565400", "5", "Interest", "25.00"]),
                ],
            },
            SheetRows {
                name: "State".to_string(),
                rows: vec![row(&["1", "12.00"])],
            },
        ];
        let (fields, allocations) = extract("", &sheets, 2025);
        assert!(!fields.is_empty());
        assert!(
            allocations
                .iter()
                .any(|a| a.entity_name == "Fallback Partnership"
                    && a.fund_code.as_deref() == Some("BX2025"))
        );
        assert!(
            allocations
                .iter()
                .any(|a| a.passive_classification.as_deref() == Some("passive"))
        );
        assert!(
            allocations
                .iter()
                .any(|a| a.passive_classification.as_deref() == Some("portfolio"))
        );
        assert!(
            allocations
                .iter()
                .any(|a| a.passive_classification.as_deref() == Some("nonpassive"))
        );
        assert!(allocations.iter().any(|a| a.source_page == Some(2)));
    }

    #[test]
    fn unknown_entities_and_pipe_text_are_handled() {
        let sheets = vec![SheetRows {
            name: "Sheet".to_string(),
            rows: vec![row(&["1", "10.00"])],
        }];
        let (_, allocations) = extract("", &sheets, 2025);
        assert!(
            allocations
                .iter()
                .any(|a| a.entity_name == "Unknown Partnership")
        );

        let text = "Acme Fund | 98-1470282 | Ordinary business income | 1 | 100.00\n\nignored line without pipes\n";
        let (fields, allocations) = extract(text, &[], 2025);
        assert_eq!(allocations.len(), 1);
        assert_eq!(allocations[0].entity_name, "Acme Fund");
        assert_eq!(allocations[0].amount, Some(Decimal::from(100)));
        assert!(
            fields
                .iter()
                .any(|f| f.field_key == "k1_summary.entity_count")
        );
    }
}
