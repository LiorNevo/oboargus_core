//! W-2 PDF adapter.

use regex::Regex;

use crate::imports::adapter::{
    AdapterDescriptor, AdapterFile, Detection, ImportAdapter, ParsedBatch,
};
use crate::imports::canonical::{CanonicalRecord, ImportIssue};
use crate::imports::error::ImportResult;

/// W-2 adapter.
pub struct W2Adapter;

impl W2Adapter {
    fn descriptor_value() -> AdapterDescriptor {
        AdapterDescriptor::new("w2", "W-2", "1.0.0", &["application/pdf"], false, true)
    }
}

impl ImportAdapter for W2Adapter {
    fn descriptor(&self) -> &AdapterDescriptor {
        static DESCRIPTOR: std::sync::OnceLock<AdapterDescriptor> = std::sync::OnceLock::new();
        DESCRIPTOR.get_or_init(Self::descriptor_value)
    }

    fn detect(&self, file: &AdapterFile) -> Vec<Detection> {
        let lower = file.filename.to_lowercase();
        let text = file.text.as_deref().unwrap_or("").to_lowercase();
        if lower.contains("w-2")
            || lower.contains("w2")
            || text.contains("wage and tax statement")
            || text.contains("wages, tips")
        {
            vec![Detection {
                adapter_id: self.descriptor().id.clone(),
                confidence: 90,
                reason: "W-2 filename or form text".to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch> {
        let text = file.text.clone().unwrap_or_default();
        let mut batch = ParsedBatch {
            document_family: "w2".to_string(),
            ..ParsedBatch::default()
        };
        let year = Regex::new(r"(20\d{2})")
            .ok()
            .and_then(|regex| regex.captures(&text))
            .and_then(|captures| captures.get(1))
            .and_then(|value| value.as_str().parse::<i32>().ok());
        batch.tax_year = year;
        let wages = extract_amount(&text, "Wages, tips");
        let federal_tax = extract_amount(&text, "Federal income tax withheld");
        if wages.is_none() && federal_tax.is_none() {
            batch.issues.push(ImportIssue {
                kind: "unrecognized_w2".to_string(),
                severity: "blocking".to_string(),
                message: "W-2 key totals could not be extracted".to_string(),
                details: serde_json::json!({ "filename": file.filename }),
            });
            return Ok(batch);
        }
        let mut totals = serde_json::Map::new();
        if let Some(value) = wages {
            totals.insert(
                "wages_tips_other_compensation".to_string(),
                serde_json::json!(value),
            );
        }
        if let Some(value) = federal_tax {
            totals.insert(
                "federal_income_tax_withheld".to_string(),
                serde_json::json!(value),
            );
        }
        batch.records.push(CanonicalRecord::new(
            "tax_form",
            format!("w2:{}:{}", year.unwrap_or_default(), file.filename),
            serde_json::json!({
                "source": "w2",
                "tax_year": year,
                "form_type": "W-2",
                "key_totals": totals,
                "filename": file.filename,
            }),
        ));
        Ok(batch)
    }
}

fn extract_amount(text: &str, label: &str) -> Option<String> {
    for line in text.lines() {
        if line.to_lowercase().contains(&label.to_lowercase()) {
            let values: Vec<&str> = line
                .split_whitespace()
                .filter(|token| token.chars().any(|character| character.is_ascii_digit()))
                .collect();
            if let Some(value) = values.last() {
                return Some(
                    value
                        .trim_matches(|character: char| {
                            !character.is_ascii_digit() && character != '.' && character != '-'
                        })
                        .to_string(),
                );
            }
        }
    }
    None
}
