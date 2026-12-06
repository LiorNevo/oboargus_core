//! Proves ongoing BX documents use the runtime path and no migration set.

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::imports::adapter::AdapterRegistry;
use obolargus_core::imports::commit::commit_session;
use obolargus_core::imports::session::{create_session, list_records, process_session};
use obolargus_core::imports::storage::{StorageConfig, store_upload};
use sqlx::PgPool;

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

#[tokio::test]
async fn ongoing_bx_document_commits_without_a_migration_set() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bx_migration_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/plain".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-bx", "upload", None)
        .await
        .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-bx",
        session.id,
        "02-12-26 - Capital Call Due Feb 23, 2026.txt",
        Some("text/plain"),
        b"Capital Call\nReal Estate BREP X Altus 8/13/2025 2025 Annual Period - - 220.46 220.46 - 220.46\nTotal Amount Due By 2/23/2026 $14,094.10",
    )
    .await
    .unwrap();
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-bx",
        session.id,
    )
    .await
    .unwrap();
    commit_session(&pool, "owner-bx", session.id).await.unwrap();
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bx_migration_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn a_real_bx_capital_call_uses_the_runtime_import_path() {
    let Some(corpus) = std::env::var_os("BX_WEALTH_TEST_CORPUS").map(std::path::PathBuf::from)
    else {
        return;
    };
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let file = std::fs::read_dir(&corpus).ok().and_then(|entries| {
        entries.flatten().find_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let lower = name.to_lowercase();
            (lower.contains("capital call") && lower.ends_with(".pdf")).then_some(entry.path())
        })
    });
    let Some(file) = file else { return };
    let bytes = std::fs::read(&file).expect("read corpus pdf");
    let filename = file
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["application/pdf".to_string()],
        ..StorageConfig::default()
    };
    let before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bx_migration_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    let session = create_session(&pool, "owner-bx-real", "upload", None)
        .await
        .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-bx-real",
        session.id,
        &filename,
        Some("application/pdf"),
        &bytes,
    )
    .await
    .unwrap();
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-bx-real",
        session.id,
    )
    .await
    .unwrap();
    let records = list_records(&pool, session.id).await.unwrap();
    assert!(
        records
            .iter()
            .any(|record| record.record_type == "contribution"),
        "{filename} produced {:?}",
        records
            .iter()
            .map(|record| record.record_type.as_str())
            .collect::<Vec<_>>()
    );
    commit_session(&pool, "owner-bx-real", session.id)
        .await
        .unwrap();
    let after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bx_migration_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(before, after);
}
