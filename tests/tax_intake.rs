//! Postgres integration tests for tax archive ingestion.

use std::path::PathBuf;

use rust_decimal::Decimal;
use uuid::Uuid;

use obolargus_core::tax::intake::{
    DocumentFilters, baseline_response, document_detail_response, ingest_folder, list_documents,
    update_field, upload_pay_slip,
};
use obolargus_core::tax::ocr::FakeOcrEngine;
use std::sync::Arc;

#[path = "tax_support/mod.rs"]
mod support;
use support::{pool, runtime, unique_owner};

fn temp_folder(files: &[(&str, &[u8])]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("obolargus-tax-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).expect("write fixture");
    }
    dir
}

#[tokio::test]
async fn archive_ingestion_classifies_supersedes_and_stores_encrypted() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let dir = temp_folder(&[
        ("2025 Lior W2.txt", b"Form W-2 Wage and Tax Statement 2025\nEmployer: Example Employer\nEIN: 12-3456789\nWages, tips, other comp: 200,000.00\nFederal income tax withheld: 30,000.00\nState wages: 200,000.00\nState income tax: 10,000.00\nNY\n"),
        ("2025 1099 Composite.txt", b"1099 Composite 2025\nPayer: Example Broker\nInterest income: 5,000.00\nOrdinary dividends: 10,000.00\nQualified dividends: 8,000.00\nForeign tax paid: 40.00\n"),
        ("2025 Schedule K-1 Example.txt", b"Schedule K-1 2025\nPartnership: EXAMPLE FUND LP\nEIN: 98-1470282\nBox 1 Ordinary business income: 1,000.00\nBox 16L Foreign taxes paid: 36.00\n"),
        ("2025 K-1 Summary.txt", b"ENTITY NAME | EIN | DESCRIPTION | CODE | AMOUNT\nEXAMPLE FUND LP | 98-1470282 | Ordinary business income | 1 | 1000.00\n"),
        ("2025 Return.txt", b"Form 1040 2025\nFiling status: Married filing jointly\nAdjusted gross income: 215,000.00\nTaxable income: 185,000.00\nTotal tax: 42,000.00\nTotal payments: 40,000.00\nAmount you owe: 2,000.00\n"),
        ("2024 Return.txt", b"Form 1040 2024\nAdjusted gross income: 100,000\nTaxable income: 80,000\nTotal tax: 12,000\nTotal payments: 12,000\n"),
        ("2024 Return Corrected.txt", b"Form 1040 2024\nAdjusted gross income: 101,000\nTaxable income: 81,000\nTotal tax: 12,100\nTotal payments: 12,000\n"),
        ("דוח 2025.txt", "הצהרה 2025".as_bytes()),
        ("2019 Return.txt", b"Form 1040 2019\nAdjusted gross income: 10,000\n"),
    ]);
    let rt = runtime(None);
    let counts = ingest_folder(
        &pool,
        &owner,
        &rt,
        &owner,
        dir.to_str().unwrap(),
        &[2021, 2022, 2023, 2024, 2025],
        true,
    )
    .await
    .expect("ingest");
    assert!(counts["discovered"].as_u64().unwrap_or(0) >= 9);
    assert!(counts["extracted"].as_u64().unwrap_or(0) >= 4);

    let docs = list_documents(&pool, &owner, &DocumentFilters::default())
        .await
        .expect("docs");
    assert!(
        docs.iter()
            .any(|d| d.document_family == "w2" && d.tax_year == Some(2025))
    );
    assert!(
        docs.iter()
            .any(|d| d.document_family == "k1_summary" && d.tax_year == Some(2025))
    );
    assert!(docs.iter().filter(|d| d.is_out_of_scope).count() >= 2);

    // Corrected return supersedes the original 2024 baseline.
    let corrected = docs
        .iter()
        .find(|d| d.original_filename.contains("Corrected"))
        .expect("corrected");
    assert!(corrected.supersedes_document_id.is_some());
    let detail = document_detail_response(&pool, &owner, corrected.id)
        .await
        .expect("detail");
    assert_eq!(detail["fields"][0]["source_page"], 1);

    // Encrypted content linkage.
    let file_id: Uuid = sqlx::query_scalar("SELECT import_file_id FROM tax_documents WHERE id=$1")
        .bind(corrected.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    let has_ciphertext: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM import_file_contents WHERE file_id=$1 AND octet_length(ciphertext) > 0)",
    )
    .bind(file_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(has_ciphertext);

    // 2025 baseline exists with key totals.
    let baseline = baseline_response(&pool, &owner, 2025)
        .await
        .expect("baseline");
    assert_eq!(
        baseline["filings"]["federal"]["key_totals"]["agi"],
        "215000.00"
    );
    assert_eq!(
        baseline["filings"]["federal"]["key_totals"]["total_tax"],
        "42000.00"
    );

    // Idempotent re-ingest does not duplicate documents.
    let before = docs.len();
    let _ = ingest_folder(
        &pool,
        &owner,
        &rt,
        &owner,
        dir.to_str().unwrap(),
        &[2021, 2022, 2023, 2024, 2025],
        true,
    )
    .await
    .expect("re-ingest");
    let after = list_documents(&pool, &owner, &DocumentFilters::default())
        .await
        .expect("docs2")
        .len();
    assert_eq!(before, after);

    // Field correction is audited and updates the normalized value.
    let w2 = docs.iter().find(|d| d.document_family == "w2").unwrap();
    let w2_detail = document_detail_response(&pool, &owner, w2.id)
        .await
        .expect("w2 detail");
    let wages_field = w2_detail["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["field_key"] == "w2.box1_wages")
        .expect("wages field");
    let field_id: Uuid = wages_field["id"].as_str().unwrap().parse().unwrap();
    let w2_id = w2.id;
    let updated = update_field(
        &pool,
        &owner,
        w2_id,
        field_id,
        &owner,
        "correct",
        Some("205000.00"),
    )
    .await
    .expect("correct");
    assert_eq!(updated["status"], "corrected");
    let item_sum: Option<Decimal> = sqlx::query_scalar(
        "SELECT SUM(amount) FROM tax_income_items WHERE owner_id=$1 AND tax_year=2025 AND category='wages' AND jurisdiction='federal'",
    )
    .bind(&owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(item_sum, Some(Decimal::from(205_000)));
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_audit_events WHERE owner_id=$1 AND event_type='field_corrected'",
    )
    .bind(&owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(audit_count >= 1);
}

#[tokio::test]
async fn pay_slip_upload_attributes_member_normalizes_and_validates() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let rt = runtime(None);

    let slip = b"Employer: Example Employer\nPay Date: 12/31/2026\nPay Period: 12/16/2026 - 12/31/2026\nGross Pay: $5,000.00\nNet Pay: $3,850.00\nFederal Income Tax Withheld: $900.00\nState Income Tax Withheld: $250.00\nYTD Gross Pay: $60,000.00\n";
    let (detail, created) = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "spouse",
        "2026-12-31-pay-slip.txt",
        slip,
    )
    .await
    .expect("upload");
    assert!(created);
    assert_eq!(detail["document"]["document_family"], "pay_slip");
    assert_eq!(detail["document"]["pay_slip_member_key"], "spouse");
    assert_eq!(detail["document"]["pay_slip_member_name"], "Sarit Nevo");
    assert_eq!(detail["document"]["tax_year"], 2026);
    assert_eq!(detail["document"]["extraction_status"], "extracted");
    assert!(
        detail["fields"]
            .as_array()
            .expect("fields")
            .iter()
            .any(|field| field["field_key"] == "pay_slip.gross_pay" && field["value"] == "5000.00")
    );
    let wages: Option<Decimal> = sqlx::query_scalar(
        "SELECT SUM(amount) FROM tax_income_items WHERE owner_id=$1 AND tax_year=2026 AND category='wages'",
    )
    .bind(&owner)
    .fetch_one(&pool)
    .await
    .expect("wages");
    assert_eq!(wages, Some(Decimal::from(5000)));
    let federal: Option<Decimal> = sqlx::query_scalar(
        "SELECT SUM(amount) FROM tax_payments WHERE owner_id=$1 AND tax_year=2026 AND jurisdiction='federal' AND payment_type='withholding'",
    )
    .bind(&owner)
    .fetch_one(&pool)
    .await
    .expect("federal withholding");
    assert_eq!(federal, Some(Decimal::from(900)));
    let ny: Option<Decimal> = sqlx::query_scalar(
        "SELECT SUM(amount) FROM tax_payments WHERE owner_id=$1 AND tax_year=2026 AND jurisdiction='NY' AND payment_type='withholding'",
    )
    .bind(&owner)
    .fetch_one(&pool)
    .await
    .expect("ny withholding");
    assert_eq!(ny, Some(Decimal::from(250)));
    let rag_jobs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM document_index_jobs j
         JOIN document_index_documents d ON d.id = j.document_id
         WHERE j.owner_id = $1 AND d.document_family = 'pay_slip' AND d.tax_year = 2026",
    )
    .bind(&owner)
    .fetch_one(&pool)
    .await
    .expect("rag jobs");
    assert!(rag_jobs >= 1);

    // Duplicate content returns the existing document without a second row.
    let (duplicate, created_again) = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "spouse",
        "2026-12-31-pay-slip.txt",
        slip,
    )
    .await
    .expect("duplicate upload");
    assert!(!created_again);
    assert_eq!(duplicate["document"]["id"], detail["document"]["id"]);

    // Validation, encryption, and OCR-unavailable branches.
    let unknown_member = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "nobody",
        "2026-slip.txt",
        b"Pay Date: 12/31/2026\nGross Pay: 10",
    )
    .await
    .expect_err("unknown member");
    assert!(matches!(
        unknown_member,
        obolargus_core::tax::error::TaxError::Validation(_)
    ));
    let empty = upload_pay_slip(&pool, &owner, &rt, &owner, "taxpayer", "2026.txt", b"")
        .await
        .expect_err("empty file");
    assert!(matches!(
        empty,
        obolargus_core::tax::error::TaxError::Validation(_)
    ));
    let mut unconfigured = runtime(None);
    unconfigured.storage = obolargus_core::imports::storage::StorageConfig::default();
    let encryption = upload_pay_slip(
        &pool,
        &owner,
        &unconfigured,
        &owner,
        "taxpayer",
        "2026.txt",
        b"Pay Date: 12/31/2026\nGross Pay: 10",
    )
    .await
    .expect_err("storage required");
    assert!(matches!(
        encryption,
        obolargus_core::tax::error::TaxError::Encryption(_)
    ));
    let (pdf_detail, created) = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "taxpayer",
        "2026-pay-slip.pdf",
        b"%PDF-1.4\nnot a full pdf body",
    )
    .await
    .expect("pdf upload");
    assert!(created);
    assert_eq!(pdf_detail["document"]["tax_year"], 2026);
    assert_eq!(pdf_detail["document"]["extraction_status"], "extracted");

    let missing_year = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "taxpayer",
        "pay-slip.txt",
        b"Gross Pay: 10\nNet Pay: 8",
    )
    .await
    .expect_err("year required");
    assert!(matches!(
        missing_year,
        obolargus_core::tax::error::TaxError::Validation(_)
    ));
    let invalid_mime = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "taxpayer",
        "pay-slip.docx",
        b"not really a docx",
    )
    .await
    .expect_err("invalid mime");
    assert!(matches!(
        invalid_mime,
        obolargus_core::tax::error::TaxError::Validation(_)
    ));
    let out_of_range = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "taxpayer",
        "old-pay-slip.txt",
        b"Employer: Old Co\nPay Date: 01/15/1999\nGross Pay: 10\nNet Pay: 8",
    )
    .await
    .expect_err("out of range year");
    assert!(matches!(
        out_of_range,
        obolargus_core::tax::error::TaxError::Validation(_)
    ));
    let disallowed = upload_pay_slip(
        &pool,
        &owner,
        &rt,
        &owner,
        "taxpayer",
        "2026-pay-slip.tif",
        b"II*\x00fake",
    )
    .await
    .expect_err("tiff not allowed by configured storage");
    assert!(matches!(
        disallowed,
        obolargus_core::tax::error::TaxError::Validation(_)
    ));

    let mut unavailable = runtime(None);
    unavailable.ocr = Arc::new(FakeOcrEngine::unavailable());
    let (manual, created) = upload_pay_slip(
        &pool,
        &owner,
        &unavailable,
        &owner,
        "dependent:1",
        "2026-pay-slip.png",
        b"\x89PNG\r\n\x1a\nfake",
    )
    .await
    .expect("manual upload");
    assert!(created);
    assert_eq!(
        manual["document"]["extraction_status"],
        "manual_entry_required"
    );
    assert_eq!(manual["document"]["pay_slip_member_name"], "Lian Nevo");

    let mut ocr = runtime(Some(
        "Employer: Example Employer\nPay Date: 12/31/2026\nGross Pay: 1,000.00\nNet Pay: 800.00\nFederal Income Tax Withheld: 100.00\nState Income Tax Withheld: 20.00",
    ));
    ocr.ocr = Arc::new(FakeOcrEngine::with_text(
        "Employer: Example Employer\nPay Date: 12/31/2026\nGross Pay: 1,000.00\nNet Pay: 800.00\nFederal Income Tax Withheld: 100.00\nState Income Tax Withheld: 20.00",
    ));
    let (ocr_detail, created) = upload_pay_slip(
        &pool,
        &owner,
        &ocr,
        &owner,
        "dependent:2",
        "2026-pay-slip-image.png",
        b"\x89PNG\r\n\x1a\nfake-two",
    )
    .await
    .expect("ocr upload");
    assert!(created);
    assert_eq!(ocr_detail["document"]["extraction_status"], "needs_review");
    assert!(
        ocr_detail["fields"]
            .as_array()
            .expect("fields")
            .iter()
            .all(|field| field["requires_confirmation"] == true)
    );
}
