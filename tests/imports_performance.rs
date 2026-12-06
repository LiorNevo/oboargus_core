//! Lightweight performance guard for the import platform.

use std::time::Instant;

use obolargus_core::imports::adapter::{AdapterFile, AdapterRegistry};

#[test]
fn twenty_small_documents_parse_within_budget() {
    let registry = AdapterRegistry::built_in();
    let text = "Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n";
    let started = Instant::now();
    for index in 0..20 {
        let file = AdapterFile {
            filename: format!("schwab-{index}.csv"),
            mime_type: "text/csv".to_string(),
            bytes: text.as_bytes().to_vec(),
            text: Some(text.to_string()),
        };
        let (adapter, _) = registry.detect(&file).expect("adapter");
        let batch = adapter.parse(&file).unwrap();
        assert_eq!(batch.records.len(), 1);
    }
    assert!(started.elapsed().as_secs() < 5);
}
