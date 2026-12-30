//! OCR candidate extraction and mandatory owner-confirmation tests.

use rust_decimal::Decimal;

use obolargus_core::tax::extract::extract_outcome;
use obolargus_core::tax::ocr::{FakeOcrEngine, OcrEngine, engine_from_models_dir};

#[test]
fn fake_ocr_engine_returns_deterministic_text_and_region() {
    let engine = FakeOcrEngine::with_text("W-2 2025\nWages 100000");
    assert!(engine.is_available());
    let output = engine
        .recognize(b"fake-png-bytes", "image/png")
        .expect("ocr");
    assert!(output.text.contains("Wages"));
    assert_eq!(output.regions.len(), 1);
    assert_eq!(output.engine, "fake-ocr-v1");
}

#[test]
fn ocr_extracted_fields_require_confirmation_and_have_metadata() {
    let engine = FakeOcrEngine::with_text(
        "Form W-2 Wage and Tax Statement 2025\nEmployer: Example School\nEIN: 12-3456789\nWages, tips, other comp: 104,734.00\nFederal income tax withheld: 16,221.00\nState income tax: 6,073.00\nNY\n",
    );
    let output = engine.recognize(b"fake-png", "image/png").expect("ocr");
    let outcome = extract_outcome("Sarit W2.png", &output.text, &[], "image/png", Some("ocr"));
    assert_eq!(outcome.classification.document_family, "w2");
    assert_eq!(outcome.classification.extraction_method, "ocr");
    assert_eq!(outcome.classification.extraction_status, "ocr_extracted");
    assert!(!outcome.fields.is_empty());
    assert!(outcome.fields.iter().all(|f| f.requires_confirmation));
    assert!(outcome.fields.iter().all(|f| f.extraction_method == "ocr"));
    let wages = outcome
        .fields
        .iter()
        .find(|f| f.field_key == "w2.box1_wages")
        .expect("wages");
    assert_eq!(wages.amount, Some(Decimal::from(104_734)));
    assert!(wages.confidence.is_some());
}

#[test]
fn image_only_document_gets_ocr_pending_and_missing_models_are_unavailable() {
    let outcome = extract_outcome("Lian W2.png", "", &[], "image/png", None);
    assert_eq!(outcome.classification.extraction_method, "ocr");
    assert_eq!(outcome.classification.extraction_status, "ocr_pending");
    let engine = engine_from_models_dir(None);
    assert!(!engine.is_available());
    let error = engine
        .recognize(b"png", "image/png")
        .expect_err("unavailable");
    assert_eq!(error.code(), "ocr_unavailable");
}

#[test]
fn representative_ocr_fixture_covers_required_w2_boxes() {
    let engine = FakeOcrEngine::with_text(
        "Form W-2 Wage and Tax Statement 2025\nEmployer: Example School\nEIN: 12-3456789\nWages, tips, other comp: 104,734.00\nFederal income tax withheld: 16,221.00\nSocial security wages: 104,734.00\nSocial security tax withheld: 6,494.00\nMedicare wages and tips: 104,734.00\nMedicare tax withheld: 1,519.00\nState wages: 104,734.00\nState income tax: 6,073.00\nNY\n",
    );
    let output = engine.recognize(b"png", "image/png").expect("ocr");
    let outcome = extract_outcome("Sarit W2.png", &output.text, &[], "image/png", Some("ocr"));
    let required = [
        "w2.box1_wages",
        "w2.box2_federal_withheld",
        "w2.box3_ss_wages",
        "w2.box4_ss_tax",
        "w2.box5_medicare_wages",
        "w2.box6_medicare_tax",
        "w2.box16_state_wages",
        "w2.box17_state_withheld",
    ];
    let covered = required
        .iter()
        .filter(|key| outcome.fields.iter().any(|f| f.field_key == **key))
        .count();
    assert!(
        covered as f64 / required.len() as f64 >= 0.90,
        "covered {covered}/{}",
        required.len()
    );
}

/// Opt-in real model test; run when TAX_OCR_MODELS_DIR points to ocrs models.
#[test]
#[ignore = "requires local ocrs models configured via TAX_OCR_MODELS_DIR"]
fn real_model_ocr_smoke() {
    let dir = std::env::var("TAX_OCR_MODELS_DIR").expect("TAX_OCR_MODELS_DIR");
    let engine = engine_from_models_dir(Some(&dir));
    assert!(engine.is_available());
}
