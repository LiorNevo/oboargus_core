//! Extraction fixture tests for US tax documents and calibration totals.

use rust_decimal::Decimal;
use std::str::FromStr;

use obolargus_core::bx_wealth::extract::SheetRows;
use obolargus_core::tax::extract::{classify, extract_outcome, spreadsheet_sheets};

fn amount(fields: &[obolargus_core::tax::model::ExtractedValue], key: &str) -> Option<Decimal> {
    fields
        .iter()
        .find(|f| f.field_key == key)
        .and_then(|f| f.amount.or_else(|| Decimal::from_str(&f.value).ok()))
}

#[test]
fn extracts_filed_1040_and_it201_totals() {
    let federal = "Form 1040 2025\nFiling status: Married filing jointly\nAdjusted gross income: 593,423\nTaxable income: 561,923\nTotal tax: 139,565\nTotal payments: 139,182\nAmount you owe: 903\nPreparer: Block Advisors\nSchedule B\nSchedule D\nSchedule E\n";
    let outcome = extract_outcome(
        "2025 Individual Tax Return.pdf",
        federal,
        &[],
        "application/pdf",
        None,
    );
    assert_eq!(outcome.classification.document_family, "filed_return");
    assert_eq!(outcome.classification.tax_year, Some(2025));
    assert_eq!(
        amount(&outcome.fields, "1040.line11_agi"),
        Some(Decimal::from(593_423))
    );
    assert_eq!(
        amount(&outcome.fields, "1040.line15_taxable_income"),
        Some(Decimal::from(561_923))
    );
    assert_eq!(
        amount(&outcome.fields, "1040.line24_total_tax"),
        Some(Decimal::from(139_565))
    );
    assert_eq!(
        amount(&outcome.fields, "1040.line37_amount_owed"),
        Some(Decimal::from(903))
    );
    assert!(
        outcome
            .fields
            .iter()
            .any(|f| f.field_key == "return.forms_present")
    );

    let ny = "New York State IT-201 2025\nAdjusted gross income: 593,355\nTaxable income: 575,305\nTotal tax: 39,408\nTotal payments: 49,667\nRefund amount: 10,259\n";
    let ny_outcome = extract_outcome("2025 IT-201.pdf", ny, &[], "application/pdf", None);
    assert_eq!(
        amount(&ny_outcome.fields, "it201.agi"),
        Some(Decimal::from(593_355))
    );
    assert_eq!(
        amount(&ny_outcome.fields, "it201.total_tax"),
        Some(Decimal::from(39_408))
    );
    assert_eq!(
        amount(&ny_outcome.fields, "it201.refund"),
        Some(Decimal::from(10_259))
    );
}

#[test]
fn extracts_w2_and_1099_components() {
    let w2 = "Form W-2 Wage and Tax Statement 2025\nEmployer: Example Employer LLC\nEIN: 12-3456789\nWages, tips, other comp: 250,000.00\nFederal income tax withheld: 45,000.00\nSocial security wages: 176,100.00\nMedicare wages: 250,000.00\nState wages: 250,000.00\nState income tax: 12,000.00\nNY\n";
    let outcome = extract_outcome("Lior W2.pdf", w2, &[], "application/pdf", None);
    assert_eq!(outcome.classification.document_family, "w2");
    assert_eq!(
        amount(&outcome.fields, "w2.box1_wages"),
        Some(Decimal::from(250_000))
    );
    assert_eq!(
        amount(&outcome.fields, "w2.box2_federal_withheld"),
        Some(Decimal::from(45_000))
    );
    assert!(
        outcome
            .fields
            .iter()
            .any(|f| f.field_key == "w2.ein_masked" && f.value.starts_with("****"))
    );
    assert!(
        outcome
            .fields
            .iter()
            .any(|f| f.field_key == "w2.state" && f.value == "NY")
    );

    let d1099 = "1099 Composite 2025\nPayer: Charles Schwab\nInterest income: 6,003.00\nOrdinary dividends: 19,904.00\nQualified dividends: 11,973.00\nCapital gain distributions: 53,435.00\nForeign tax paid: 120.00\nFederal income tax withheld: 0.00\n";
    let outcome = extract_outcome(
        "1099 Composite 2025.pdf",
        d1099,
        &[],
        "application/pdf",
        None,
    );
    assert_eq!(outcome.classification.document_family, "1099_composite");
    assert_eq!(
        amount(&outcome.fields, "1099.interest"),
        Some(Decimal::from(6_003))
    );
    assert_eq!(
        amount(&outcome.fields, "1099.qualified_dividends"),
        Some(Decimal::from(11_973))
    );
    assert_eq!(
        amount(&outcome.fields, "1099.capital_gains"),
        Some(Decimal::from(53_435))
    );
    assert_eq!(
        amount(&outcome.fields, "1099.foreign_tax"),
        Some(Decimal::from(120))
    );
}

#[test]
fn extracts_k1_pdf_and_k1_summary_workbook() {
    let k1_text = "Schedule K-1 (Form 1065) 2025\nPartnership: BLACKSTONE EXAMPLE FUND LP\nEIN: 98-1470282\nBox 1 Ordinary business income: 154.00\nBox 5 Interest income: 250.00\nBox 6A Ordinary dividends: 28.00\nBox 16L Foreign taxes paid: 36.00\n";
    let outcome = extract_outcome(
        "2025 Schedule K-1 Example.pdf",
        k1_text,
        &[],
        "application/pdf",
        None,
    );
    assert_eq!(outcome.classification.document_family, "k1");
    assert_eq!(outcome.k1_allocations.len(), 4);
    assert!(
        outcome
            .k1_allocations
            .iter()
            .any(|a| a.box_code == "1" && a.amount == Some(Decimal::from(154)))
    );
    assert!(
        outcome
            .k1_allocations
            .iter()
            .all(|a| a.entity_ein_masked.as_deref() == Some("****0282"))
    );

    let sheet = SheetRows {
        name: "Federal".to_string(),
        rows: vec![
            vec![
                "ENTITY NAME".into(),
                "ENTITY EIN".into(),
                "LINE DESCRIPTION".into(),
                "CODE".into(),
                "TOTAL".into(),
            ],
            vec![
                "BLACKSTONE ASIA FAMILY".into(),
                "98-1565398".into(),
                "Ordinary business income".into(),
                "1".into(),
                "154.00".into(),
            ],
            vec![
                "BLACKSTONE ASIA FAMILY".into(),
                "98-1565398".into(),
                "Foreign taxes".into(),
                "16L".into(),
                "36.00".into(),
            ],
        ],
    };
    let outcome = extract_outcome(
        "2025 K-1 Summary.xlsx",
        "",
        &[sheet],
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        None,
    );
    assert_eq!(outcome.classification.document_family, "k1_summary");
    assert_eq!(outcome.k1_allocations.len(), 2);
    assert_eq!(
        outcome.k1_allocations[0].entity_name,
        "BLACKSTONE ASIA FAMILY"
    );
    assert!(
        outcome
            .fields
            .iter()
            .any(|f| f.field_key == "k1_summary.entity_count" && f.value == "1")
    );
}

#[test]
fn classifies_form_schedule_extension_and_extracts_extension() {
    let schedule = classify(
        "Schedule B 2025.pdf",
        "SCHEDULE B Interest and Ordinary Dividends",
        "application/pdf",
    );
    assert_eq!(schedule.document_family, "form_schedule");
    let ext = extract_outcome(
        "Extension IRS.pdf",
        "Form 4868 2025\nEstimate of total tax liability: 136,465\nTotal 2025 payments: 111,682\nBalance due: 24,783\nAmount you're paying: 24,783\n",
        &[],
        "application/pdf",
        None,
    );
    assert_eq!(ext.classification.document_family, "extension");
    assert_eq!(
        amount(&ext.fields, "extension.total_tax"),
        Some(Decimal::from(136_465))
    );
    assert_eq!(
        amount(&ext.fields, "extension.amount_paid"),
        Some(Decimal::from(24_783))
    );
}

#[test]
fn calibration_fixture_reconciles_within_one_dollar_and_has_provenance() {
    let raw = include_str!("fixtures/tax/baseline_2021_2025.json");
    let years: serde_json::Value = serde_json::from_str(raw).expect("fixture json");
    let entries = years.as_array().expect("array");
    assert!(!entries.is_empty());
    let mut linked = 0usize;
    let mut total = 0usize;
    for entry in entries {
        let year = entry["tax_year"].as_i64().expect("year");
        let federal = &entry["federal"];
        let agi = federal["agi"].as_str().expect("agi");
        let text = format!(
            "Form 1040 {year}\nFiling status: Married filing jointly\nAdjusted gross income: {agi}\nTaxable income: {}\nTotal tax: {}\nTotal payments: {}\n",
            federal["taxable_income"].as_str().unwrap_or("0"),
            federal["total_tax"].as_str().unwrap_or("0"),
            federal["total_payments"].as_str().unwrap_or("0"),
        );
        let outcome = extract_outcome(
            &format!("{year} Return.pdf"),
            &text,
            &[],
            "application/pdf",
            None,
        );
        let extracted = amount(&outcome.fields, "1040.line11_agi").expect("extracted agi");
        let expected = Decimal::from_str(agi).expect("expected agi");
        assert!(
            (extracted - expected).abs() <= Decimal::new(1, 0),
            "year {year}"
        );
        let lines = entry["line_count"].as_u64().unwrap_or(0);
        let linked_lines = entry["linked_lines"].as_u64().unwrap_or(0);
        total += lines as usize;
        linked += linked_lines as usize;
    }
    assert!(linked as f64 / total.max(1) as f64 >= 0.95);
}

#[test]
fn spreadsheet_bytes_with_invalid_workbook_are_empty() {
    assert!(spreadsheet_sheets(b"not a workbook").is_empty());
}
