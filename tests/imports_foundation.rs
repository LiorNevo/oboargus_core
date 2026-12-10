//! Foundational tests for the generic import platform.

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::imports::adapter::AdapterRegistry;
use obolargus_core::imports::commit::{commit_session, discard_session};
use obolargus_core::imports::detect::validated_mime;
use obolargus_core::imports::error::ImportError;
use obolargus_core::imports::report::get_commit;
use obolargus_core::imports::review::{decide_document, decide_record, preview};
use obolargus_core::imports::session::{create_session, list_files, list_records, process_session};
use obolargus_core::imports::storage::{StorageConfig, read_upload, store_upload};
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
async fn csv_upload_is_staged_and_committed() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let csv = b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n";
    let stored = store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "schwab.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .unwrap();
    assert_eq!(stored.status, "stored");
    let decrypted = read_upload(&pool, &storage, "owner-1", stored.file_id)
        .await
        .unwrap();
    assert_eq!(decrypted, csv);
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        session.id,
    )
    .await
    .unwrap();
    assert_eq!(processed.status, "review");
    let records = list_records(&pool, session.id).await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].record_type, "transaction");
    let preview = preview(&pool, "owner-1", session.id).await.unwrap();
    assert!(preview.can_commit);
    let report = commit_session(&pool, "owner-1", session.id).await.unwrap();
    assert_eq!(report.counts.records.get("transaction"), Some(&1));
}

#[tokio::test]
async fn duplicate_upload_is_reported() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let first = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let second = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let csv = b"Date,Description,Debit,Credit,Balance\n2026-01-02,Example,10.00,,100.00\n";
    let a = store_upload(
        &pool,
        &storage,
        "owner-1",
        first.id,
        "td.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .unwrap();
    let b = store_upload(
        &pool,
        &storage,
        "owner-1",
        second.id,
        "td-copy.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .unwrap();
    assert_eq!(a.status, "stored");
    assert_eq!(b.status, "duplicate");
    assert_eq!(b.duplicate_of, Some(a.file_id));
    let files = list_files(&pool, "owner-1", second.id).await.unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].duplicate_of, Some(a.file_id));
    assert_eq!(
        files[0].blocked_by_display_filename.as_deref(),
        Some("td.csv")
    );
    assert_eq!(files[0].blocked_by_session_id, Some(first.id));
    assert_eq!(
        files[0].blocked_by_session_status.as_deref(),
        Some("created")
    );
}

#[tokio::test]
async fn discarded_uploads_do_not_block_reupload() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let first = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let csv = b"Date,Description,Debit,Credit,Balance\n2026-01-02,Example,10.00,,100.00\n";
    let a = store_upload(
        &pool,
        &storage,
        "owner-1",
        first.id,
        "td.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .unwrap();
    assert_eq!(a.status, "stored");
    discard_session(&pool, "owner-1", first.id).await.unwrap();
    let second = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let b = store_upload(
        &pool,
        &storage,
        "owner-1",
        second.id,
        "td.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .unwrap();
    assert_eq!(b.status, "stored");
    assert_eq!(b.duplicate_of, None);
}

#[tokio::test]
async fn unsupported_mime_is_rejected() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let error = store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "bad.exe",
        Some("application/octet-stream"),
        b"not a supported file",
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ImportError::Unsupported(_)));
}

#[tokio::test]
async fn pdf_uploads_are_parsed_in_memory() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["application/pdf".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let bytes = std::fs::read(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/bx_wealth/sample.pdf"),
    )
    .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "02-25-26 BREP X - Distribution.pdf",
        Some("application/pdf"),
        &bytes,
    )
    .await
    .unwrap();
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        session.id,
    )
    .await
    .unwrap();
    assert_eq!(processed.status, "review");
    let documents = obolargus_core::imports::session::list_documents(&pool, session.id)
        .await
        .unwrap();
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].document_family, "fund_distribution");
}

#[tokio::test]
async fn owner_selected_adapter_is_used_and_versioned() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", Some("bx_wealth"))
        .await
        .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "unrecognized.csv",
        Some("text/csv"),
        b"Date,Action\n2026-01-02,Buy\n",
    )
    .await
    .unwrap();
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        session.id,
    )
    .await
    .unwrap();
    assert_eq!(processed.adapter_id.as_deref(), Some("bx_wealth"));
    assert_eq!(processed.adapter_version.as_deref(), Some("1.0.0"));
    assert_eq!(processed.status, "review");
    let records = list_records(&pool, session.id).await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].adapter_id, "bx_wealth");
}

#[tokio::test]
async fn an_unknown_adapter_override_is_rejected() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let error = create_session(&pool, "owner-1", "upload", Some("does-not-exist"))
        .await
        .unwrap_err();
    assert!(matches!(error, ImportError::Unsupported(_)));
}

#[tokio::test]
async fn a_failed_file_makes_the_session_partial_and_keeps_the_good_records() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string(), "text/plain".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "schwab.csv",
        Some("text/csv"),
        b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n",
    )
    .await
    .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "notes.txt",
        Some("text/plain"),
        b"no adapter recognizes this",
    )
    .await
    .unwrap();
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        session.id,
    )
    .await
    .unwrap();
    assert_eq!(processed.status, "partial");
    let records = list_records(&pool, session.id).await.unwrap();
    assert_eq!(records.len(), 1);
    let preview = preview(&pool, "owner-1", session.id).await.unwrap();
    assert!(!preview.can_commit);
    assert!(
        preview
            .exceptions
            .iter()
            .any(|exception| exception.kind == "unsupported")
    );
}

#[tokio::test]
async fn commit_report_keeps_excluded_records_in_its_counts() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "schwab.csv",
        Some("text/csv"),
        b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n2026-01-03,Sell,ABC,Example,10,13.00,130.00\n",
    )
    .await
    .unwrap();
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        session.id,
    )
    .await
    .unwrap();
    let records = list_records(&pool, session.id).await.unwrap();
    assert_eq!(records.len(), 2);
    decide_record(
        &pool,
        "owner-1",
        session.id,
        records[0].id,
        "exclude",
        "duplicate of the other row",
    )
    .await
    .unwrap();
    commit_session(&pool, "owner-1", session.id).await.unwrap();
    let report = get_commit(&pool, "owner-1", session.id).await.unwrap();
    assert_eq!(report.counts.records.get("transaction"), Some(&1));
    assert_eq!(report.counts.skipped, 1);
}

#[tokio::test]
async fn re_uploading_the_same_content_into_one_session_is_a_duplicate() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let csv = b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n";
    let first = store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "schwab.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .unwrap();
    let second = store_upload(
        &pool,
        &storage,
        "owner-1",
        session.id,
        "schwab-copy.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .unwrap();
    assert_eq!(second.status, "duplicate");
    assert_eq!(second.file_id, first.file_id);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM import_files WHERE session_id = $1")
        .bind(session.id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

#[tokio::test]
async fn excluding_a_document_keeps_its_records_out_of_the_commit() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let stored = store_upload(
        &pool,
        &storage,
        "owner-1",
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
        "owner-1",
        session.id,
    )
    .await
    .unwrap();
    let staged = preview(&pool, "owner-1", session.id).await.unwrap();
    decide_document(
        &pool,
        "owner-1",
        session.id,
        staged.documents[0].id,
        "exclude",
        "owner excluded the source document",
    )
    .await
    .unwrap();
    commit_session(&pool, "owner-1", session.id).await.unwrap();
    let report = get_commit(&pool, "owner-1", session.id).await.unwrap();
    assert!(report.counts.records.is_empty());
    assert_eq!(report.counts.skipped, 1);
    let records = list_records(&pool, session.id).await.unwrap();
    assert_eq!(records[0].status, "excluded");
    let bytes = read_upload(&pool, &storage, "owner-1", stored.file_id)
        .await
        .expect("source file is preserved after document exclusion");
    assert!(bytes.starts_with(b"Date,Action"));
}

#[test]
fn legacy_excel_signature_is_accepted() {
    let mut bytes = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    bytes.extend_from_slice(&[0u8; 32]);
    assert_eq!(
        validated_mime("positions.xls", &bytes).unwrap(),
        "application/vnd.ms-excel"
    );
}
