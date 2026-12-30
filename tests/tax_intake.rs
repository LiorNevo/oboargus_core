//! Postgres integration tests for tax archive ingestion.

use std::path::PathBuf;

use rust_decimal::Decimal;
use uuid::Uuid;

use obolargus_core::tax::intake::{
    DocumentFilters, baseline_response, document_detail_response, ingest_folder, list_documents,
    update_field,
};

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
