//! TD Bank CSV/OFX/PDF adapter.

use crate::imports::adapter::{
    AdapterDescriptor, AdapterFile, Detection, ImportAdapter, ParsedBatch,
};
use crate::imports::canonical::{CanonicalRecord, ImportIssue};
use crate::imports::error::ImportResult;

/// TD Bank adapter.
pub struct TdBankAdapter;

impl TdBankAdapter {
    fn descriptor_value() -> AdapterDescriptor {
        AdapterDescriptor::new(
            "td_bank",
            "TD Bank",
            "1.0.0",
            &["text/csv", "application/pdf", "application/x-ofx"],
            false,
            true,
        )
    }
}

impl ImportAdapter for TdBankAdapter {
    fn descriptor(&self) -> &AdapterDescriptor {
        static DESCRIPTOR: std::sync::OnceLock<AdapterDescriptor> = std::sync::OnceLock::new();
        DESCRIPTOR.get_or_init(Self::descriptor_value)
    }

    fn detect(&self, file: &AdapterFile) -> Vec<Detection> {
        let lower = file.filename.to_lowercase();
        let text = file.text.as_deref().unwrap_or("").to_lowercase();
        if lower.contains("td bank")
            || lower.contains("tdbank")
            || text.contains("<ofx>")
            || text.contains("debit") && text.contains("credit")
        {
            vec![Detection {
                adapter_id: self.descriptor().id.clone(),
                confidence: 85,
                reason: "TD Bank filename or statement header".to_string(),
            }]
        } else {
            Vec::new()
        }
    }

    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch> {
        let text = file.text.clone().unwrap_or_default();
        let mut batch = ParsedBatch {
            document_family: "td_bank_statement".to_string(),
            ..ParsedBatch::default()
        };
        if file.mime_type == "application/pdf" || text.trim_start().starts_with("<OFX") {
            batch.records.push(CanonicalRecord::new(
                "document",
                format!("td:document:{}:{}", file.filename, file.bytes.len()),
                serde_json::json!({ "filename": file.filename, "source": "td_bank", "mime_type": file.mime_type }),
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
                message: "TD Bank statement has no data rows".to_string(),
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
        let date_idx = index("Date");
        let description_idx = index("Description");
        let debit_idx = index("Debit");
        let credit_idx = index("Credit");
        let balance_idx = index("Balance").or_else(|| index("Account Running Balance"));
        let mut occurrences: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        let mut created = 0usize;
        for (row_index, line) in lines.iter().enumerate().skip(1) {
            let cells = split_csv_line(line);
            let get = |idx: Option<usize>| {
                idx.and_then(|idx| cells.get(idx))
                    .map(|value| value.trim().to_string())
                    .unwrap_or_default()
            };
            let date = get(date_idx);
            if date.is_empty() {
                continue;
            }
            let description = get(description_idx);
            let debit = get(debit_idx);
            let credit = get(credit_idx);
            let balance = get(balance_idx);
            let base_key = format!("td:{date}:{description}:{debit}:{credit}");
            let occurrence = occurrences.entry(base_key.clone()).or_insert(0);
            let natural_key = format!("{base_key}:{balance}:{occurrence}");
            *occurrence += 1;
            batch.records.push(CanonicalRecord::new(
                "transaction",
                natural_key,
                serde_json::json!({
                    "source": "td_bank",
                    "date": date,
                    "description": description,
                    "debit": debit,
                    "credit": credit,
                    "balance": balance,
                    "row": row_index,
                }),
            ));
            created += 1;
        }
        if created == 0 {
            batch.issues.push(ImportIssue {
                kind: "no_rows".to_string(),
                severity: "blocking".to_string(),
                message: "TD Bank statement contained no recognizable rows".to_string(),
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
