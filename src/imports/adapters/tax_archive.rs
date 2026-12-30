//! US tax archive adapter.

use std::sync::OnceLock;

use sha2::{Digest, Sha256};

use crate::imports::adapter::{
    AdapterDescriptor, AdapterFile, Detection, ImportAdapter, ParsedBatch,
};
use crate::imports::canonical::{CanonicalRecord, ImportIssue};
use crate::imports::error::ImportResult;
use crate::tax::extract::classify;

/// Descriptor shared by the import registry and tax archive ingestion.
pub fn descriptor() -> AdapterDescriptor {
    AdapterDescriptor::new(
        "tax_archive",
        "US Tax Archive",
        "1.0.0",
        &[
            "application/pdf",
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
            "application/vnd.ms-excel",
            "text/csv",
            "text/plain",
            "image/png",
            "image/jpeg",
            "image/tiff",
        ],
        false,
        true,
    )
}

/// Adapter producing canonical `tax_document` records for the tax workspace.
pub struct TaxArchiveAdapter;

impl ImportAdapter for TaxArchiveAdapter {
    fn descriptor(&self) -> &AdapterDescriptor {
        static DESCRIPTOR: OnceLock<AdapterDescriptor> = OnceLock::new();
        DESCRIPTOR.get_or_init(descriptor)
    }

    fn detect(&self, file: &AdapterFile) -> Vec<Detection> {
        let classification = classify(
            &file.filename,
            file.text.as_deref().unwrap_or(""),
            &file.mime_type,
        );
        if classification.document_family == "other" && !classification.is_out_of_scope {
            return Vec::new();
        }
        vec![Detection {
            adapter_id: self.descriptor().id.clone(),
            confidence: 65,
            reason: format!(
                "tax archive document classified as {}",
                classification.document_family
            ),
        }]
    }

    fn parse(&self, file: &AdapterFile) -> ImportResult<ParsedBatch> {
        let classification = classify(
            &file.filename,
            file.text.as_deref().unwrap_or(""),
            &file.mime_type,
        );
        let content_sha256 = hex::encode(Sha256::digest(&file.bytes));
        let mut batch = ParsedBatch {
            document_family: classification.document_family.clone(),
            tax_year: classification.tax_year,
            jurisdiction: classification.jurisdiction.clone(),
            page_count: None,
            ..ParsedBatch::default()
        };
        if classification.is_out_of_scope {
            batch.issues.push(ImportIssue {
                kind: "out_of_scope_document".to_string(),
                severity: "info".to_string(),
                message: "Tax document is catalogued as out of scope".to_string(),
                details: serde_json::json!({
                    "document_family": classification.document_family,
                    "tax_year": classification.tax_year,
                }),
            });
        }
        batch.records.push(CanonicalRecord::new(
            "tax_document",
            format!("{}:{content_sha256}", classification.document_family),
            serde_json::json!({
                "document_family": classification.document_family,
                "document_subtype": classification.document_subtype,
                "is_out_of_scope": classification.is_out_of_scope,
                "content_sha256": content_sha256,
                "tax_year": classification.tax_year,
                "jurisdiction": classification.jurisdiction,
                "original_filename": file.filename,
                "extraction_method": classification.extraction_method,
                "extraction_status": classification.extraction_status,
            }),
        ));
        Ok(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, mime: &str, bytes: &[u8], text: Option<&str>) -> AdapterFile {
        AdapterFile {
            filename: name.to_string(),
            mime_type: mime.to_string(),
            bytes: bytes.to_vec(),
            text: text.map(str::to_string),
        }
    }

    #[test]
    fn detects_and_parses_supported_tax_documents() {
        let adapter = TaxArchiveAdapter;
        let input = file(
            "2025 Schedule K-1 - Fund.pdf",
            "application/pdf",
            b"%PDF-1.7",
            Some("Schedule K-1 2025"),
        );
        let detections = adapter.detect(&input);
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].adapter_id, "tax_archive");
        let batch = adapter.parse(&input).expect("parse");
        assert_eq!(batch.document_family, "k1");
        assert_eq!(batch.tax_year, Some(2025));
        assert_eq!(batch.records.len(), 1);
        assert_eq!(batch.records[0].record_type, "tax_document");
        assert_eq!(
            batch.records[0].natural_key,
            format!("k1:{}", hex::encode(Sha256::digest(b"%PDF-1.7")))
        );
        assert_eq!(
            batch.records[0].payload["document_family"],
            serde_json::json!("k1")
        );
        assert_eq!(
            batch.records[0].payload["content_sha256"],
            serde_json::json!(hex::encode(Sha256::digest(b"%PDF-1.7")))
        );
    }

    #[test]
    fn classifies_standalone_forms_and_out_of_scope_archives() {
        let adapter = TaxArchiveAdapter;
        let form = file(
            "2025 Form 8995-A.pdf",
            "application/pdf",
            b"%PDF-1.7",
            Some("Form 8995-A"),
        );
        let batch = adapter.parse(&form).expect("parse");
        assert_eq!(batch.document_family, "form_schedule");
        assert_eq!(
            batch.records[0].payload["is_out_of_scope"],
            serde_json::json!(false)
        );

        let old = file(
            "2019 1040 tax return.pdf",
            "application/pdf",
            b"%PDF-1.4",
            Some("Form 1040 2019"),
        );
        let batch = adapter.parse(&old).expect("parse");
        assert_eq!(batch.document_family, "out_of_scope");
        assert!(batch.tax_year.is_some_and(|year| year < 2021));
        assert_eq!(
            batch.records[0].payload["is_out_of_scope"],
            serde_json::json!(true)
        );
        assert_eq!(batch.issues.len(), 1);
        assert_eq!(batch.issues[0].kind, "out_of_scope_document");
    }

    #[test]
    fn ignores_unrelated_files() {
        let adapter = TaxArchiveAdapter;
        let input = file(
            "portfolio.csv",
            "text/csv",
            b"symbol,value\nABC,10\n",
            Some("symbol,value"),
        );
        assert!(adapter.detect(&input).is_empty());
    }
}
