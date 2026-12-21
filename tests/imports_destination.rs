//! Commit writes mapped canonical records into shared domain reference data.

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::imports::adapter::AdapterRegistry;
use obolargus_core::imports::commit::commit_session;
use obolargus_core::imports::review::save_mapping;
use obolargus_core::imports::session::{create_session, list_records, process_session};
use obolargus_core::imports::storage::{StorageConfig, store_upload};
use sqlx::PgPool;
use uuid::Uuid;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    sqlx::query(
        "TRUNCATE import_commits, import_mappings, import_exceptions, import_records,
                  import_documents, import_file_contents, import_files,
                  import_sessions, import_adapters CASCADE",
    )
    .execute(&pool)
    .await
    .ok()?;
    Some(pool)
}

fn storage() -> StorageConfig {
    let (identity, recipient) = package::keygen();
    StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    }
}

#[tokio::test]
async fn mapped_transaction_writes_a_portfolio_fact_and_unmapped_stays_audited() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let storage = storage();
    let owner = format!("owner-dest-{}", Uuid::new_v4());
    let portfolio = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by)
         VALUES ($1, 'Import destination', 'test', $2)",
    )
    .bind(portfolio)
    .bind(&owner)
    .execute(&pool)
    .await
    .expect("portfolio");

    let session = create_session(&pool, &owner, "upload", None).await.unwrap();
    store_upload(
        &pool,
        &storage,
        &owner,
        session.id,
        "schwab.csv",
        Some("text/csv"),
        b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n",
    )
    .await
    .unwrap();
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        &owner,
        session.id,
    )
    .await
    .unwrap();
    let record = list_records(&pool, session.id).await.unwrap().remove(0);
    save_mapping(
        &pool,
        &owner,
        session.id,
        &record.record_type,
        &record.natural_key,
        "portfolio",
        portfolio,
        None,
    )
    .await
    .unwrap();
    let report = commit_session(&pool, &owner, session.id).await.unwrap();
    assert_eq!(report.counts.created, 1);
    let (fact_type, value): (String, String) = sqlx::query_as(
        "SELECT f.fact_type, v.value FROM temporal_facts f
         JOIN fact_text_values v ON v.fact_id = f.id
         WHERE f.portfolio_id = $1",
    )
    .bind(portfolio)
    .fetch_one(&pool)
    .await
    .expect("portfolio fact");
    assert_eq!(fact_type, "import.record");
    assert!(value.contains("ABC"));
    assert!(value.contains("transaction"));
    let (target, status): (Option<Uuid>, String) =
        sqlx::query_as("SELECT target_entity_id, status FROM import_records WHERE id = $1")
            .bind(record.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(target, Some(portfolio));
    assert_eq!(status, "committed");

    let unmapped = create_session(&pool, &owner, "upload", None).await.unwrap();
    store_upload(
        &pool,
        &storage,
        &owner,
        unmapped.id,
        "schwab.csv",
        Some("text/csv"),
        b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-03,Sell,ABC,Example,10,13.00,130.00\n",
    )
    .await
    .unwrap();
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        &owner,
        unmapped.id,
    )
    .await
    .unwrap();
    let report = commit_session(&pool, &owner, unmapped.id).await.unwrap();
    assert_eq!(report.counts.created, 0);
    let (target, reason): (Option<Uuid>, Option<String>) =
        sqlx::query_as("SELECT target_entity_id, reason FROM import_records WHERE session_id = $1")
            .bind(unmapped.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(target, None);
    assert_eq!(reason.as_deref(), Some("no destination mapping"));

    sqlx::query(
        "DELETE FROM fact_text_values WHERE fact_id IN
             (SELECT id FROM temporal_facts WHERE portfolio_id = $1)",
    )
    .bind(portfolio)
    .execute(&pool)
    .await
    .ok();
    sqlx::query("DELETE FROM temporal_facts WHERE portfolio_id = $1")
        .bind(portfolio)
        .execute(&pool)
        .await
        .ok();
    sqlx::query("DELETE FROM portfolios WHERE id = $1")
        .bind(portfolio)
        .execute(&pool)
        .await
        .ok();
}
