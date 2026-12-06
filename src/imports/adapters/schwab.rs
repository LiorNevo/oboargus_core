//! Charles Schwab CSV/PDF adapter.

use crate::imports::adapter::{
    AdapterDescriptor, AdapterFile, Detection, ImportAdapter, ParsedBatch,
};
use crate::imports::canonical::{CanonicalRecord, ImportIssue};
use crate::imports::error::ImportResult;

/// Charles Schwab adapter.
pub struct SchwabAdapter;

impl SchwabAdapter {
    fn descriptor_value() -> AdapterDescriptor {
        AdapterDescriptor::new(
            "schwab",
            "Charles Schwab",
            "1.0.0",
            &["text/csv", "application/pdf"],
            false,
            true,
        )
    }
}

impl ImportAdapter for SchwabAdapter {
    fn descriptor(&self) -> &AdapterDescriptor {
        static DESCRIPTOR: std::sync::OnceLock<AdapterDescriptor> = std::sync::OnceLock::new();
        DESCRIPTOR.get_or_init(Self::descriptor_value)
    }

    fn detect(&self, file: &AdapterFile) -> Vec<Detection> {
        let lower = file.filename.to_lowercase();
        let header = file.text.as_deref().unwrap_or("").to_lowercase();
        if lower.contains("schwab") || header.contains("schwab") || header.contains("\"action\"") {
            vec![Detection {
                adapter_id: self.descriptor().id.clone(),
                confidence: if lower.contains("schwab") { 95 } else { 80 },
                reason: "Schwab filename or CSV header".to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch> {
        let text = file.text.clone().unwrap_or_default();
        let mut batch = ParsedBatch {
            document_family: "schwab_statement".to_string(),
            ..ParsedBatch::default()
        };
        if file.mime_type == "application/pdf" {
            batch.records.push(CanonicalRecord::new(
                "document",
                format!("schwab:pdf:{}:{}", file.filename, file.bytes.len()),
                serde_json::json!({ "filename": file.filename, "source": "schwab" }),
            ));
            return Ok(batch);
        }
        let lines: Vec<&str> = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        if lines.len() < 2 {
            batch.issues.push(ImportIssue {
                kind: "empty_statement".to_string(),
                severity: "blocking".to_string(),
                message: "Schwab CSV has no data rows".to_string(),
                details: serde_json::json!({ "filename": file.filename }),
            });
            return Ok(batch);
        }
        let headers = split_csv_line(lines[0]);
        let index = |name: &str| {
            headers
                .iter()
                .position(|header| header.trim().eq_ignore_ascii_case(name))
        };
        let date_idx = index("Date").or_else(|| index("As Of Date"));
        let action_idx = index("Action");
        let symbol_idx = index("Symbol");
        let description_idx = index("Description");
        let amount_idx = index("Amount");
        let quantity_idx = index("Quantity");
        let price_idx = index("Price");
        let mut created = 0usize;
        for (row_index, line) in lines.iter().enumerate().skip(1) {
            let cells = split_csv_line(line);
            let get = |idx: Option<usize>| {
                idx.and_then(|idx| cells.get(idx))
                    .map(|value| value.trim().to_string())
                    .unwrap_or_default()
            };
            let date = get(date_idx);
            let action = get(action_idx);
            if date.is_empty() && action.is_empty() {
                continue;
            }
            let natural_key = format!(
                "schwab:{}:{}:{}:{}:{}",
                date,
                action,
                get(symbol_idx),
                get(amount_idx),
                row_index
            );
            batch.records.push(CanonicalRecord::new(
                "transaction",
                natural_key,
                serde_json::json!({
                    "source": "schwab",
                    "date": date,
                    "action": action,
                    "symbol": get(symbol_idx),
                    "description": get(description_idx),
                    "amount": get(amount_idx),
                    "quantity": get(quantity_idx),
                    "price": get(price_idx),
                }),
            ));
            created += 1;
        }
        if created == 0 {
            batch.issues.push(ImportIssue {
                kind: "no_rows".to_string(),
                severity: "blocking".to_string(),
                message: "Schwab CSV contained no recognizable rows".to_string(),
                details: serde_json::json!({ "filename": file.filename }),
            });
        }
        Ok(batch)
    }
}

fn split_csv_line(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '"' if quoted && chars.peek() == Some(&'"') => {
                current.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            ',' if !quoted => {
                out.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(character),
        }
    }
    out.push(current.trim().to_string());
    out
}
