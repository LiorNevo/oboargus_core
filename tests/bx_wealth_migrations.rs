//! BX Wealth schema migration tests.
//!
//! Gated on `TEST_DATABASE_URL`; skips as a no-op when no test database is
//! configured.

use sqlx::PgPool;

use obolargus_core::bin_helpers::run_migrations;

async fn test_pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    Some(pool)
}

#[tokio::test]
async fn migration_creates_marker_and_is_idempotent() {
    let Some(pool) = test_pool().await else {
        return;
    };
    run_migrations(&pool).await.expect("migrations apply");
    run_migrations(&pool).await.expect("migrations re-apply");

    let marker: Option<String> =
        sqlx::query_scalar("SELECT version FROM bx_wealth_schema_marker WHERE version = '0021'")
            .fetch_optional(&pool)
            .await
            .expect("marker query");
    assert_eq!(marker.as_deref(), Some("0021"));

    for table in [
        "bx_approved_datasets",
        "bx_funds",
        "bx_fund_aliases",
        "bx_wealth_portfolios",
        "bx_wealth_assets",
        "bx_documents",
        "bx_document_content",
        "bx_document_links",
        "bx_capital_calls",
        "bx_contributions",
        "bx_distributions",
        "bx_distribution_withholdings",
        "bx_bx_equity_distributions",
        "bx_valuation_snapshots",
        "bx_investment_details",
        "bx_bx_equity_snapshots",
        "bx_bx_equity_awards",
        "bx_bx_equity_vesting",
        "bx_tax_records",
        "bx_tax_line_items",
        "bx_commitments",
        "bx_forecasts",
        "bx_reconciliations",
        "bx_import_runs",
        "bx_import_run_documents",
        "bx_staged_datasets",
        "bx_staged_documents",
        "bx_staged_records",
        "bx_staged_reconciliations",
        "bx_review_decisions",
        "bx_exceptions",
        "bx_migration_sets",
        "bx_migration_files",
        "_bx_wealth_seed_migrations",
        "bx_wealth_schema_marker",
    ] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM information_schema.tables
                            WHERE table_schema = 'public' AND table_name = $1)",
        )
        .bind(table)
        .fetch_one(&pool)
        .await
        .expect("table existence query");
        assert!(exists, "table {table} is missing");
    }
}

#[tokio::test]
async fn seed_tracking_is_primary_keyed_by_package_and_path() {
    let Some(pool) = test_pool().await else {
        return;
    };
    run_migrations(&pool).await.expect("migrations apply");
    let columns: Vec<String> = sqlx::query_scalar(
        "SELECT column_name FROM information_schema.columns
         WHERE table_name = '_bx_wealth_seed_migrations'
         ORDER BY ordinal_position",
    )
    .fetch_all(&pool)
    .await
    .expect("column query");
    let dataset_kind: Option<String> = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns
         WHERE table_name = 'bx_approved_datasets' AND column_name = 'dataset_kind'",
    )
    .fetch_optional(&pool)
    .await
    .expect("dataset_kind query");
    assert_eq!(dataset_kind.as_deref(), Some("text"));
    assert_eq!(
        columns,
        vec![
            "package_version",
            "file_path",
            "plaintext_sha256",
            "ciphertext_sha256",
            "migration_set_id",
            "applied_at",
        ]
    );
}

#[test]
fn sql_literals_are_deterministic_and_escape_quotes() {
    use obolargus_core::bx_wealth::sql_literal;
    use rust_decimal::Decimal;
    assert_eq!(sql_literal::text("O'Brien"), "'O''Brien'");
    assert_eq!(sql_literal::decimal(Decimal::new(12345, 2)), "123.45");
    assert_eq!(
        serde_json::json!({ "month": sql_literal::decimal(Decimal::new(12345, 2)) }).to_string(),
        "{\"month\":\"123.45\"}"
    );
}

#[test]
fn age_encryption_round_trips_and_rejects_wrong_keys() {
    use obolargus_core::bx_wealth::migrations::package;
    let (identity, recipient) = package::keygen();
    let (other_identity, _) = package::keygen();
    let ciphertext = package::encrypt(b"confidential", &recipient).unwrap();
    assert_eq!(
        package::decrypt(&ciphertext, &identity).unwrap(),
        b"confidential"
    );
    assert!(package::decrypt(&ciphertext, &other_identity).is_err());
    assert_eq!(
        package::sha256_hex(b"confidential"),
        package::sha256_hex(b"confidential")
    );
}

fn manifest_fixture(dir: &std::path::Path, schema_version: &str, schema_hash: String) {
    use obolargus_core::bx_wealth::migrations::package::{EncryptionInfo, Manifest, ManifestFile};
    std::fs::create_dir_all(dir.join("schema")).unwrap();
    std::fs::write(dir.join("schema/0021.sql"), b"schema").unwrap();
    let manifest = Manifest {
        format_version: 1,
        package_version: "test-package".to_string(),
        dataset_id: uuid::Uuid::new_v4(),
        dataset_version: 1,
        corpus_fingerprint: "sha256:test".to_string(),
        approved_at: chrono::Utc::now(),
        approved_by: "test".to_string(),
        bootstrap_adapter_version: "1.0.0".to_string(),
        schema_version: schema_version.to_string(),
        owner_sentinel: "bx-wealth-primary".to_string(),
        encryption: EncryptionInfo {
            format: "age".to_string(),
            recipient: "age1test".to_string(),
        },
        counts: serde_json::json!({}),
        totals: serde_json::json!({}),
        files: vec![ManifestFile {
            ordinal: 0,
            kind: "schema".to_string(),
            path: "schema/0021.sql".to_string(),
            plaintext_sha256: schema_hash,
            ciphertext_sha256: None,
            size_bytes: 6,
        }],
        documents: Vec::new(),
    };
    manifest.write_json(&dir.join("manifest.json")).unwrap();
}

#[tokio::test]
async fn apply_rejects_a_schema_marker_mismatch() {
    let Some(url) = std::env::var("TEST_DATABASE_URL").ok() else {
        return;
    };
    let pool = PgPool::connect(&url).await.unwrap();
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .unwrap();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("obolargus-bx-package-{stamp}"));
    manifest_fixture(&dir, "9999", "wrong".to_string());
    let identity = dir.join("identity.txt");
    std::fs::write(&identity, "AGE-SECRET-KEY-1TEST").unwrap();
    let error =
        obolargus_core::bx_wealth::migrations::runner::apply_package(&pool, &dir, &identity)
            .await
            .unwrap_err();
    assert!(matches!(
        error,
        obolargus_core::bx_wealth::error::BxWealthError::SchemaMismatch { .. }
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn verify_rejects_a_plaintext_hash_mismatch() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("obolargus-bx-verify-{stamp}"));
    manifest_fixture(&dir, "0021", "not-the-real-hash".to_string());
    let identity = dir.join("identity.txt");
    std::fs::write(&identity, "AGE-SECRET-KEY-1TEST").unwrap();
    let error =
        obolargus_core::bx_wealth::migrations::runner::verify_package_hashes(&dir, &identity)
            .unwrap_err();
    assert!(matches!(
        error,
        obolargus_core::bx_wealth::error::BxWealthError::ChecksumMismatch { .. }
    ));
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn generate_rejects_a_non_bootstrap_dataset() {
    let Some(url) = std::env::var("TEST_DATABASE_URL").ok() else {
        return;
    };
    let pool = PgPool::connect(&url).await.unwrap();
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .unwrap();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let out = std::env::temp_dir().join(format!("obolargus-bx-guard-{stamp}"));
    let (_, recipient) = obolargus_core::bx_wealth::migrations::package::keygen();
    let error = obolargus_core::bx_wealth::migrations::generate::generate_package(
        &pool,
        uuid::Uuid::new_v4(),
        &out,
        &recipient,
        "guard-test",
    )
    .await
    .unwrap_err();
    assert!(matches!(
        error,
        obolargus_core::bx_wealth::error::BxWealthError::DatasetNotApproved(_)
    ));
}
