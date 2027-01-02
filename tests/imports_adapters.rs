//! Adapter contract tests for BX Wealth and Charles Schwab.

use obolargus_core::imports::adapter::{AdapterFile, AdapterRegistry};

fn file(name: &str, text: &str) -> AdapterFile {
    AdapterFile {
        filename: name.to_string(),
        mime_type: "text/csv".to_string(),
        bytes: text.as_bytes().to_vec(),
        text: Some(text.to_string()),
    }
}

#[test]
fn schwab_csv_parses_transactions() {
    let registry = AdapterRegistry::built_in();
    let text = "Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n";
    let file = file("schwab.csv", text);
    let (adapter, detection) = registry.detect(&file).expect("adapter");
    assert_eq!(adapter.descriptor().id, "schwab");
    assert!(detection.confidence >= 80);
    let batch = adapter.parse(&file).unwrap();
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.records[0].record_type, "transaction");
}

#[test]
fn td_bank_csv_parses_transactions() {
    let registry = AdapterRegistry::built_in();
    let text = "Date,Description,Debit,Credit,Balance\n2026-01-02,Example,10.00,,100.00\n";
    let file = file("td-bank.csv", text);
    let (adapter, _) = registry.detect(&file).expect("adapter");
    assert_eq!(adapter.descriptor().id, "td_bank");
    let batch = adapter.parse(&file).unwrap();
    assert_eq!(batch.records.len(), 1);
}

#[test]
fn td_bank_keeps_duplicate_rows_and_account_running_balance() {
    let registry = AdapterRegistry::built_in();
    let text = "Date,Bank RTN,Account Number,Transaction Type,Description,Debit,Credit,Check Number,Account Running Balance\n\
2026-01-02,011103093,4354678662,DEBIT,Coffee,5.00,,,95.00\n\
2026-01-02,011103093,4354678662,DEBIT,Coffee,5.00,,,90.00\n";
    let file = file("transactions.csv", text);
    let (adapter, _) = registry.detect(&file).expect("adapter");
    assert_eq!(adapter.descriptor().id, "td_bank");
    let batch = adapter.parse(&file).unwrap();
    assert_eq!(batch.records.len(), 2);
    assert_ne!(batch.records[0].natural_key, batch.records[1].natural_key);
    assert_eq!(batch.records[0].payload["balance"], "95.00");
}

#[test]
fn w2_adapter_extracts_key_totals() {
    let registry = AdapterRegistry::built_in();
    let text = "W-2 Wage and Tax Statement 2025\nWages, tips, other compensation 100000.00\nFederal income tax withheld 12000.00";
    let mut file = file("w2.pdf", text);
    file.mime_type = "application/pdf".to_string();
    let (adapter, _) = registry.detect(&file).expect("adapter");
    assert_eq!(adapter.descriptor().id, "w2");
    let batch = adapter.parse(&file).unwrap();
    assert_eq!(batch.records.len(), 1);
    assert_eq!(batch.tax_year, Some(2025));
}

#[test]
fn adapter_descriptors_are_stable() {
    let registry = AdapterRegistry::built_in();
    let ids: Vec<String> = registry.descriptors().into_iter().map(|d| d.id).collect();
    assert!(ids.contains(&"bx_wealth".to_string()));
    assert!(ids.contains(&"bx_wealth_tax".to_string()));
    assert!(ids.contains(&"investment_breakdown".to_string()));
    assert!(ids.contains(&"schwab".to_string()));
    assert!(ids.contains(&"tax_archive".to_string()));
    assert!(ids.contains(&"td_bank".to_string()));
    assert!(ids.contains(&"w2".to_string()));
}

fn bx_file(name: &str, text: &str) -> AdapterFile {
    AdapterFile {
        filename: name.to_string(),
        mime_type: "text/plain".to_string(),
        bytes: text.as_bytes().to_vec(),
        text: Some(text.to_string()),
    }
}

#[test]
fn bx_wealth_adapter_maps_every_parsed_family() {
    use obolargus_core::imports::adapter::ImportAdapter;
    use obolargus_core::imports::adapters::bx_wealth::BxWealthAdapter;

    let adapter = BxWealthAdapter;
    let cases = [
        (
            "02-12-26 - Capital Call Due Feb 23, 2026.pdf",
            "Capital CallFEBRUARY 12, 2026\nDue on February 23, 2026\nReal Estate BREP X Altus 8/13/2025 2025 Annual Period - - 220.46 220.46 - 220.46\nTotal Amount Due By 2/23/2026 $14,094.10",
            "contribution",
        ),
        (
            "02-25-26 BREP X - Distribution.pdf",
            "FEBRUARY 25, 2026\nBlackstone Real Estate Holdings (Offshore) X-ESC L.P. Count Last Mile Logistics Portfolio 9.17 9.19 - - - 18.36 - - - (1.00) - 17.36",
            "distribution",
        ),
        (
            "2026-09-30 - Portfolio - Investor Statement - Q3 2026.pdf",
            "As of September 30, 2026\nReal Estate BREP X - - 49,922 49,922 968 - 48,954 65,700 - 65,700",
            "valuation",
        ),
        (
            "2025_Schedule K-1_BCP VIII_Federal.pdf",
            "Box 1 Ordinary business income (loss) 1,234\nBox 9a Net long-term capital gain (loss) 56\nTotal distributive share 1,290",
            "tax_form",
        ),
        (
            "2026-10-01 - BX - Equity Statement.pdf",
            "BX Equity Statement - As of October 1, 2026\nTotal BX Units  3,808 1,259 (536) 723 2,282 267 2,549\nValue @ $120/share $273,840 $32,040 $305,880\nCommon Units 2/17/2026  $ 1.49 218 - 162 380 1,474 1,854  $ 2,762.46",
            "bx_equity_snapshot",
        ),
        (
            "2026-03-31 - Portfolio - YTD Distribution Summary - Q1 2026.pdf",
            "As of March 31, 2026\nBREP X 1 2 3 4 5 6 7 8 9 10 11 17.36",
            "reconciliation",
        ),
        (
            "02-17-26 - BX Distributions Account Summary.pdf",
            "Blackstone Distributions Summary - February 12, 2024\nDelivered Common Stock in Brokerage 65\nUndelivered Common Units Entitled to Distributions 784\nTotal Common Units Entitled to Distributions 849\nDistribution per Unit $0.94\nGross Common Distribution $798.06\nNet Common Distribution $798.06\nNet Distribution Payment Sources\nWire Payments  $ -\nMerrill Lynch Brokerage Payment 61.10\nPayroll Payments (1) 736.96\nNet Distribution $798.06",
            "bx_equity_distribution",
        ),
    ];
    for (filename, text, expected) in cases {
        let file = bx_file(filename, text);
        assert!(!adapter.detect(&file).is_empty(), "{filename}");
        let batch = adapter.parse(&file).expect("bx parse");
        assert!(
            batch
                .records
                .iter()
                .any(|record| record.record_type == expected),
            "{filename} produced {:?}",
            batch
                .records
                .iter()
                .map(|record| record.record_type.as_str())
                .collect::<Vec<_>>()
        );
    }
    let fallback = adapter
        .parse(&bx_file("notes.txt", "nothing parseable"))
        .expect("fallback");
    assert_eq!(fallback.records[0].record_type, "document");
    let unsupported = adapter
        .parse(&bx_file("unknown.bin", "   "))
        .expect("unsupported");
    assert!(!unsupported.records.is_empty());
}
