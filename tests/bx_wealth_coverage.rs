//! Coverage-oriented BX Wealth corpus, staging, and package tests.

use std::fs;
use std::io::Write;

use chrono::NaiveDate;
use obolargus_core::bx_wealth::classify::{
    DocumentFamily, classify_filename, parse_jurisdiction, parse_tax_year,
};
use obolargus_core::bx_wealth::corpus::inventory;
use obolargus_core::bx_wealth::error::BxWealthError;
use obolargus_core::bx_wealth::import::{
    import_corpus, stage_k1_summary_reconciliations, stage_reissue_exceptions,
};
use obolargus_core::bx_wealth::manifest::Manifest as CorpusManifest;
use obolargus_core::bx_wealth::migrations::package::{
    create_private_dir, package_path, private_file, read_encrypted,
};
use obolargus_core::bx_wealth::organize::{organize, planned_paths, relative, restore};
use obolargus_core::bx_wealth::staging::{
    NewReviewDecision, NewStagedDocument, NewStagedReconciliation, NewStagedRecord,
    approve_dataset, approve_dataset_with_overrides, create_import_run, create_staged_dataset,
    discard_dataset, finish_import_run, get_import_run, get_staged_dataset, insert_exception,
    insert_review_decision, insert_staged_document, insert_staged_reconciliation,
    insert_staged_record, list_seed_documents, list_seed_records, list_staged_datasets,
    list_staged_documents, list_staged_records, mark_document_exception, record_run_document,
    update_dataset_summary,
};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn temp_root(name: &str) -> std::path::PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("obolargus-bx-cov-{name}-{stamp}"));
    fs::create_dir_all(&root).unwrap();
    root
}

async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    Some(pool)
}

#[test]
fn organize_plans_collisions_and_reports_errors() {
    let root = temp_root("organize");
    fs::write(root.join("02-25-26 BREP X - Distribution_M1.pdf"), b"one").unwrap();
    fs::write(root.join("02-25-26 BREP X - Distribution_M2.pdf"), b"two").unwrap();
    fs::write(root.join("notes.txt"), b"notes").unwrap();
    let placements = planned_paths(&root).unwrap();
    assert_eq!(placements.len(), 3);
    let mut names: Vec<&str> = placements
        .iter()
        .map(|placement| placement.organized_relative_path.as_str())
        .collect();
    names.sort();
    assert_eq!(
        names[0],
        "private-equity/distributions/2026/2026-02-25 - BREP X - Distribution - 1.pdf"
    );
    assert_eq!(
        names[1],
        "private-equity/distributions/2026/2026-02-25 - BREP X - Distribution.pdf"
    );
    assert_eq!(
        relative(&root, &root.join("notes.txt")),
        std::path::PathBuf::from("notes.txt")
    );

    let target =
        root.join("private-equity/distributions/2026/2026-02-25 - BREP X - Distribution.pdf");
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, b"already here").unwrap();
    let (manifest, report) = organize(&root, true).unwrap();
    assert!(!report.errors.is_empty());
    assert!(!report.errors[0].is_empty());
    let _ = manifest;

    let mut missing_manifest = CorpusManifest::from_inventory(&inventory(&root).unwrap());
    if let Some(entry) = missing_manifest.entries.first_mut() {
        entry.organized_relative_path = "does-not-exist.pdf".into();
    }
    let missing = restore(&root, &missing_manifest).unwrap();
    assert!(!missing.errors.is_empty());

    fs::write(root.join("copy.pdf"), b"copy").unwrap();
    let mut existing_manifest = CorpusManifest::from_inventory(&inventory(&root).unwrap());
    if let Some(entry) = existing_manifest
        .entries
        .iter_mut()
        .find(|entry| entry.original_filename == "copy.pdf")
    {
        entry.organized_relative_path = "notes.txt".into();
    }
    let existing = restore(&root, &existing_manifest).unwrap();
    assert!(!existing.errors.is_empty());
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn staging_runs_datasets_documents_records_and_decisions() {
    let Some(pool) = pool().await else { return };
    let _guard = LOCK.lock().await;
    let owner = format!("bx-cov-{}", Uuid::new_v4());
    let run = create_import_run(
        &pool,
        &owner,
        "extract",
        "inventory",
        "/tmp/corpus",
        &serde_json::json!({ "mode": "test" }),
    )
    .await
    .unwrap();
    assert!(matches!(
        get_import_run(&pool, Uuid::new_v4()).await,
        Err(BxWealthError::NotFound(_))
    ));
    finish_import_run(
        &pool,
        run,
        "complete",
        "report",
        Some("sha256:test"),
        &serde_json::json!({}),
        None,
    )
    .await
    .unwrap();
    let fetched = get_import_run(&pool, run).await.unwrap();
    assert_eq!(fetched.status, "complete");

    let dataset = create_staged_dataset(
        &pool,
        &owner,
        run,
        1,
        "sha256:test",
        "manifest:test",
        &serde_json::json!({}),
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    assert!(matches!(
        get_staged_dataset(&pool, Uuid::new_v4()).await,
        Err(BxWealthError::NotFound(_))
    ));
    assert_eq!(
        list_staged_datasets(&pool, &owner, Some("draft"))
            .await
            .unwrap()
            .len(),
        1
    );
    update_dataset_summary(
        &pool,
        dataset,
        &serde_json::json!({ "capital_call": 1 }),
        &serde_json::json!({ "total": "1" }),
    )
    .await
    .unwrap();
    insert_staged_document(
        &pool,
        dataset,
        &NewStagedDocument {
            document_key: "doc-1".into(),
            report_key: "report-1".into(),
            original_filename: "file.pdf".into(),
            canonical_filename: "2026-01-01 - BREP X - Distribution.pdf".into(),
            original_relative_path: "file.pdf".into(),
            organized_relative_path: "private-equity/distributions/2026/file.pdf".into(),
            sha256: "sha".into(),
            size_bytes: 10,
            mime_type: "application/pdf".into(),
            document_family: "fund_distribution".into(),
            document_date: NaiveDate::from_ymd_opt(2026, 1, 1),
            period_start: None,
            period_end: None,
            tax_year: None,
            fund_id: None,
            jurisdiction: None,
            variant: None,
            rendition_group: None,
            parent_document_key: None,
            classification_confidence: Some(Decimal::ONE),
            extraction_status: "parsed".into(),
            page_count: Some(1),
            status: "staged".into(),
            reason: None,
        },
    )
    .await
    .unwrap();
    insert_staged_record(
        &pool,
        dataset,
        &NewStagedRecord {
            record_type: "distribution".into(),
            natural_key: "distribution:1".into(),
            payload: serde_json::json!({ "amount": "1.00" }),
            source_document_key: Some("doc-1".into()),
            source_page: Some(1),
            status: "staged".into(),
            reason: None,
        },
    )
    .await
    .unwrap();
    record_run_document(
        &pool,
        run,
        "doc-1",
        "classified",
        Some("ok"),
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    insert_exception(
        &pool,
        dataset,
        Some("doc-1"),
        "rounding",
        "warning",
        "rounding difference",
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    mark_document_exception(&pool, dataset, "doc-1", "low confidence")
        .await
        .unwrap();
    insert_staged_reconciliation(
        &pool,
        dataset,
        &NewStagedReconciliation {
            subject_type: "distribution".into(),
            subject_key: "1".into(),
            expected: Decimal::ONE,
            actual: Decimal::ONE,
            difference: Decimal::ZERO,
            tolerance: Decimal::ONE,
            status: "pass".into(),
            source_document_key: Some("doc-1".into()),
            source_page: Some(1),
            details: serde_json::json!({}),
        },
    )
    .await
    .unwrap();
    for decision in ["approve", "defer"] {
        insert_review_decision(
            &pool,
            dataset,
            &NewReviewDecision {
                subject_type: "record".into(),
                subject_key: "distribution:1".into(),
                decision: decision.into(),
                reason: "coverage".into(),
                decided_by: owner.clone(),
            },
        )
        .await
        .unwrap();
    }
    assert_eq!(
        list_staged_documents(&pool, dataset).await.unwrap().len(),
        1
    );
    assert_eq!(list_staged_records(&pool, dataset).await.unwrap().len(), 1);
    assert_eq!(list_seed_documents(&pool, dataset).await.unwrap().len(), 1);
    assert_eq!(list_seed_records(&pool, dataset).await.unwrap().len(), 1);

    assert!(matches!(
        approve_dataset(&pool, Uuid::new_v4(), &owner, None).await,
        Err(BxWealthError::NotFound(_))
    ));
    assert!(matches!(
        approve_dataset(&pool, dataset, &owner, Some(9)).await,
        Err(BxWealthError::Conflict(_))
    ));
    insert_exception(
        &pool,
        dataset,
        None,
        "blocking",
        "blocking",
        "cannot approve",
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    assert!(matches!(
        approve_dataset_with_overrides(&pool, dataset, &owner, None, &[]).await,
        Err(BxWealthError::ReconciliationFailed(_))
    ));
    discard_dataset(&pool, dataset).await.unwrap();
}

#[tokio::test]
async fn an_unknown_fund_is_held_as_a_blocking_exception() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let root = temp_root("new-fund");
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/bx_wealth/sample.pdf");
    fs::copy(&fixture, root.join("02-25-26 NEWFUND - Distribution.pdf")).unwrap();
    let owner = format!("bx-new-fund-{}", Uuid::new_v4());
    let summary = import_corpus(&pool, &owner, &root)
        .await
        .expect("import unknown fund");
    let (kind, severity): (String, String) =
        sqlx::query_as("SELECT kind, severity FROM bx_exceptions WHERE dataset_id = $1")
            .bind(summary.dataset_id)
            .fetch_one(&pool)
            .await
            .expect("exception");
    assert_eq!(kind, "new_fund");
    assert_eq!(severity, "blocking");
    fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn k1_summary_reconciles_against_individual_k1s() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let owner = format!("bx-k1-{}", Uuid::new_v4());
    let run = create_import_run(
        &pool,
        &owner,
        "extract",
        "inventory",
        "/tmp/corpus",
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    let dataset = create_staged_dataset(
        &pool,
        &owner,
        run,
        1,
        "sha256:k1",
        "manifest:k1",
        &serde_json::json!({}),
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    insert_staged_record(
        &pool,
        dataset,
        &NewStagedRecord {
            record_type: "tax_record".into(),
            natural_key: "tax:summary".into(),
            payload: serde_json::json!({
                "document_type": "k1_summary",
                "tax_year": 2025,
                "fund_code": "BCP VIII",
                "key_totals": {
                    "Ordinary business income": "100.00",
                    "Net long-term capital gain": "5.00"
                },
                "source_document_key": "summary.pdf",
                "source_page": 1
            }),
            source_document_key: Some("summary.pdf".into()),
            source_page: Some(1),
            status: "staged".into(),
            reason: None,
        },
    )
    .await
    .unwrap();
    for (index, (ordinary, gain)) in [("60.00", "10.00"), ("40.00", "0.00")]
        .into_iter()
        .enumerate()
    {
        insert_staged_record(
            &pool,
            dataset,
            &NewStagedRecord {
                record_type: "tax_record".into(),
                natural_key: format!("tax:individual:{index}"),
                payload: serde_json::json!({
                    "document_type": "schedule_k1",
                    "tax_year": 2025,
                    "fund_code": "BCP VIII",
                    "key_totals": {
                        "Ordinary business income": ordinary,
                        "Net long-term capital gain": gain
                    }
                }),
                source_document_key: Some(format!("individual-{index}.pdf")),
                source_page: Some(1),
                status: "staged".into(),
                reason: None,
            },
        )
        .await
        .unwrap();
    }
    stage_k1_summary_reconciliations(&pool, dataset)
        .await
        .expect("k1 reconciliation");
    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT natural_key, payload FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'reconciliation'
         ORDER BY natural_key",
    )
    .bind(dataset)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    let ordinary = rows
        .iter()
        .find(|(_, payload)| payload["subject_key"] == "Ordinary business income")
        .expect("ordinary reconciliation");
    assert_eq!(ordinary.1["status"], "pass");
    assert_eq!(ordinary.1["expected"], "100.00");
    let gain = rows
        .iter()
        .find(|(_, payload)| payload["subject_key"] == "Net long-term capital gain")
        .expect("gain reconciliation");
    assert_eq!(gain.1["status"], "exception");
    assert_eq!(gain.1["expected"], "5.00");
    assert_eq!(gain.1["actual"], "10.00");
}

#[tokio::test]
async fn a_reissued_document_is_flagged_without_mutating_the_prior_dataset() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let owner = format!("bx-reissue-{}", Uuid::new_v4());
    let run1 = create_import_run(
        &pool,
        &owner,
        "extract",
        "inventory",
        "/tmp/a",
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    let first = create_staged_dataset(
        &pool,
        &owner,
        run1,
        1,
        "sha256:a",
        "manifest:a",
        &serde_json::json!({}),
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    let run2 = create_import_run(
        &pool,
        &owner,
        "extract",
        "inventory",
        "/tmp/b",
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    let second = create_staged_dataset(
        &pool,
        &owner,
        run2,
        2,
        "sha256:b",
        "manifest:b",
        &serde_json::json!({}),
        &serde_json::json!({}),
    )
    .await
    .unwrap();
    for (dataset, key, sha, name) in [
        (first, "doc-old", "a", "old.pdf"),
        (second, "doc-new", "b", "new.pdf"),
    ] {
        insert_staged_document(
            &pool,
            dataset,
            &NewStagedDocument {
                document_key: key.into(),
                report_key: "report:same".into(),
                original_filename: name.into(),
                canonical_filename: name.into(),
                original_relative_path: name.into(),
                organized_relative_path: name.into(),
                sha256: sha.into(),
                size_bytes: 1,
                mime_type: "application/pdf".into(),
                document_family: "fund_distribution".into(),
                document_date: None,
                period_start: None,
                period_end: None,
                tax_year: None,
                fund_id: None,
                jurisdiction: None,
                variant: None,
                rendition_group: None,
                parent_document_key: None,
                classification_confidence: Some(Decimal::ONE),
                extraction_status: "parsed".into(),
                page_count: Some(1),
                status: "staged".into(),
                reason: None,
            },
        )
        .await
        .unwrap();
    }
    stage_reissue_exceptions(&pool, second, &owner)
        .await
        .expect("reissue detection");
    let (kind, severity): (String, String) =
        sqlx::query_as("SELECT kind, severity FROM bx_exceptions WHERE dataset_id = $1")
            .bind(second)
            .fetch_one(&pool)
            .await
            .expect("reissue exception");
    assert_eq!(kind, "reissue");
    assert_eq!(severity, "warning");
    let old_status: String = sqlx::query_scalar(
        "SELECT status FROM bx_staged_documents WHERE dataset_id = $1 AND document_key = 'doc-old'",
    )
    .bind(first)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(old_status, "staged");
    let new_status: String = sqlx::query_scalar(
        "SELECT status FROM bx_staged_documents WHERE dataset_id = $1 AND document_key = 'doc-new'",
    )
    .bind(second)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(new_status, "exception");
}

#[tokio::test]
async fn a_changed_report_in_the_corpus_is_flagged_as_reissued() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let owner = format!("bx-reissue-import-{}", Uuid::new_v4());
    let root = temp_root("reissue-import");
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/bx_wealth/sample.pdf");
    let target = root.join("02-25-26 BREP X - Distribution.pdf");
    fs::copy(&fixture, &target).unwrap();

    import_corpus(&pool, &owner, &root).await.unwrap();
    fs::OpenOptions::new()
        .append(true)
        .open(&target)
        .unwrap()
        .write_all(b"\n%reissued\n")
        .unwrap();
    let second = import_corpus(&pool, &owner, &root).await.unwrap();

    let kind: String = sqlx::query_scalar(
        "SELECT kind FROM bx_exceptions WHERE dataset_id = $1 AND kind = 'reissue'",
    )
    .bind(second.dataset_id)
    .fetch_one(&pool)
    .await
    .expect("reissue exception");
    assert_eq!(kind, "reissue");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn package_helpers_and_classification_branches() {
    let root = temp_root("package");
    let manifest = CorpusManifest::from_inventory(&inventory(&root).unwrap());
    manifest.write_json(&root.join("manifest.json")).unwrap();
    let read = CorpusManifest::read_json(&root.join("manifest.json")).unwrap();
    assert_eq!(read.entries.len(), 0);
    assert_eq!(package_path(&root, "x"), root.join("x"));
    create_private_dir(&root.join("private")).unwrap();
    private_file(&root.join("manifest.json")).unwrap();
    let (identity, recipient) = obolargus_core::bx_wealth::migrations::package::keygen();
    let ciphertext =
        obolargus_core::bx_wealth::migrations::package::encrypt(b"secret", &recipient).unwrap();
    fs::write(root.join("secret.age"), &ciphertext).unwrap();
    let wrong = read_encrypted(&root.join("secret.age"), "wrong", None, &identity);
    assert!(wrong.is_err());
    let wrong_cipher = read_encrypted(
        &root.join("secret.age"),
        &obolargus_core::bx_wealth::migrations::package::sha256_hex(b"secret"),
        Some("wrong"),
        &identity,
    );
    assert!(wrong_cipher.is_err());
    fs::remove_dir_all(root).unwrap();

    let families = [
        (
            "2025_Schedule K-1_BCP VIII_Federal.pdf",
            DocumentFamily::ScheduleK1,
        ),
        (
            "02-25-26 BREP X - Distribution.pdf",
            DocumentFamily::FundDistribution,
        ),
        (
            "Fund Financial Statements FY2025.pdf",
            DocumentFamily::FundFinancialStatements,
        ),
        (
            "02-12-26 - Capital Call Due Feb 23, 2026.pdf",
            DocumentFamily::CapitalCall,
        ),
        (
            "02-17-26 - BX Distributions Account Summary.pdf",
            DocumentFamily::BxDistributionsAccountSummary,
        ),
        (
            "2026-03-31 - Portfolio - YTD Distribution Summary - Q1 2026.pdf",
            DocumentFamily::YtdDistribution,
        ),
        (
            "2026-10-01 - BX - Equity Statement.pdf",
            DocumentFamily::BxEquityStatement,
        ),
        (
            "Capital Call Schedule A.pdf",
            DocumentFamily::CapitalCallScheduleA,
        ),
        (
            "2026-09-30 - Portfolio - Investor Statement - Q3 2026.pdf",
            DocumentFamily::InvestorStatement,
        ),
        (
            "Carried Interest and Side-by-Side Tax Estimate.pdf",
            DocumentFamily::CarriedInterestTaxEstimate,
        ),
        (
            "Composite and Withholding Statement.pdf",
            DocumentFamily::CompositeWithholding,
        ),
        ("2023 K-1 Summary Round 1.xlsx", DocumentFamily::K1Summary),
        ("2023 PTET Summary.xlsx", DocumentFamily::PtetSummary),
        (
            "Side-by-Side Election.pdf",
            DocumentFamily::SideBySideElection,
        ),
        (
            "GP Election Portal Communication.pdf",
            DocumentFamily::GpElectionCommunication,
        ),
        (
            "Tax Residency Action Memo.pdf",
            DocumentFamily::TaxResidencyNotice,
        ),
        ("unreadable.unknown", DocumentFamily::Unclassified),
    ];
    for (filename, expected) in families {
        assert_eq!(classify_filename(filename).family, expected);
        assert!(!expected.as_str().is_empty());
    }
    assert_eq!(parse_jurisdiction("State K-1.pdf"), "state");
    assert_eq!(parse_jurisdiction("Final Federal.pdf"), "federal");
    assert_eq!(parse_jurisdiction("memo.pdf"), "unknown");
    assert_eq!(parse_tax_year("2025 K-1.pdf"), Some(2025));
    assert_eq!(parse_tax_year("no year.pdf"), None);
}
