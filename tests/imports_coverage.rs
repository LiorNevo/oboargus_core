//! Coverage-oriented runtime import tests: error paths, decisions, scanning,
//! and commit guards. Database-gated like the other import integration tests.

use std::fs;

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::imports::adapter::AdapterRegistry;
use obolargus_core::imports::canonical::RecordStatus;
use obolargus_core::imports::commit::{commit_session, discard_session};
use obolargus_core::imports::detect::{UploadLimits, validate_upload, validated_mime};
use obolargus_core::imports::error::ImportError;
use obolargus_core::imports::report::get_commit;
use obolargus_core::imports::review::{decide_document, decide_record, preview, save_mapping};
use obolargus_core::imports::session::{
    create_session, list_sessions, process_session, scan_watched_folder,
};
use obolargus_core::imports::storage::{StorageConfig, delete_upload, read_upload, store_upload};
use sqlx::PgPool;

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
const CSV: &[u8] =
    b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n";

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

fn storage(allowed: &[&str]) -> StorageConfig {
    let (identity, recipient) = package::keygen();
    StorageConfig {
        recipient,
        identity,
        allowed_mime_types: allowed.iter().map(|value| value.to_string()).collect(),
        limits: UploadLimits::default(),
    }
}

#[tokio::test]
async fn storage_and_deletion_error_paths() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let unconfigured = StorageConfig::default();
    assert!(!unconfigured.is_configured());
    assert!(matches!(
        unconfigured.require_configured(),
        Err(ImportError::NotConfigured(_))
    ));
    let storage = storage(&["text/csv"]);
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
        CSV,
    )
    .await
    .unwrap();
    assert_eq!(
        read_upload(&pool, &storage, "owner-1", stored.file_id)
            .await
            .unwrap(),
        CSV
    );
    assert!(matches!(
        read_upload(&pool, &storage, "owner-1", uuid::Uuid::new_v4()).await,
        Err(ImportError::NotFound(_))
    ));
    delete_upload(&pool, "owner-1", stored.file_id)
        .await
        .unwrap();
    assert!(matches!(
        read_upload(&pool, &storage, "owner-1", stored.file_id).await,
        Err(ImportError::NotFound(_))
    ));
    assert!(matches!(
        delete_upload(&pool, "owner-1", stored.file_id).await,
        Err(ImportError::NotFound(_))
    ));
    assert!(matches!(
        delete_upload(&pool, "owner-2", stored.file_id).await,
        Err(ImportError::NotFound(_))
    ));
}

#[tokio::test]
async fn process_session_reports_unsupported_parse_and_storage_failures() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let storage = storage(&["text/csv", "text/plain"]);

    let unsupported = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-1",
        unsupported.id,
        "notes.txt",
        Some("text/plain"),
        b"nothing recognizes this",
    )
    .await
    .unwrap();
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        unsupported.id,
    )
    .await
    .unwrap();
    assert_eq!(processed.status, "failed");
    assert!(processed.error.is_some());

    let empty = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    store_upload(
        &pool,
        &storage,
        "owner-1",
        empty.id,
        "schwab.csv",
        Some("text/csv"),
        b"Date,Action,Symbol,Description,Quantity,Price,Amount\n",
    )
    .await
    .unwrap();
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        empty.id,
    )
    .await
    .unwrap();
    assert_eq!(processed.status, "review");
    let preview = preview(&pool, "owner-1", empty.id).await.unwrap();
    assert!(!preview.can_commit);
    assert!(matches!(
        commit_session(&pool, "owner-1", empty.id).await,
        Err(ImportError::Validation(_))
    ));

    let tampered = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    let stored = store_upload(
        &pool,
        &storage,
        "owner-1",
        tampered.id,
        "schwab.csv",
        Some("text/csv"),
        CSV,
    )
    .await
    .unwrap();
    sqlx::query("UPDATE import_file_contents SET ciphertext = $2 WHERE file_id = $1")
        .bind(stored.file_id)
        .bind(vec![0u8, 1, 2, 3])
        .execute(&pool)
        .await
        .unwrap();
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        "owner-1",
        tampered.id,
    )
    .await
    .unwrap();
    assert_eq!(processed.status, "failed");
}

#[tokio::test]
async fn review_decisions_mappings_and_preview() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let storage = storage(&["text/csv"]);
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
        CSV,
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
    assert!(staged.can_commit);
    let record = &staged.records[0];
    decide_record(
        &pool,
        "owner-1",
        session.id,
        record.id,
        "approve",
        "looks right",
    )
    .await
    .unwrap();
    assert!(matches!(
        decide_record(&pool, "owner-1", session.id, record.id, "nonsense", "x").await,
        Err(ImportError::Validation(_))
    ));
    assert!(matches!(
        decide_record(&pool, "owner-1", session.id, record.id, "approve", "").await,
        Err(ImportError::Validation(_))
    ));
    assert!(matches!(
        decide_record(
            &pool,
            "owner-1",
            session.id,
            uuid::Uuid::new_v4(),
            "approve",
            "x"
        )
        .await,
        Err(ImportError::NotFound(_))
    ));
    let document_id = staged.documents[0].id;
    decide_document(&pool, "owner-1", session.id, document_id, "defer", "wait")
        .await
        .unwrap();
    assert!(matches!(
        decide_document(&pool, "owner-2", session.id, document_id, "defer", "wait").await,
        Err(ImportError::NotFound(_))
    ));
    let portfolio = uuid::Uuid::new_v4();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by)
         VALUES ($1, 'Import target', 'test', 'owner-1')",
    )
    .bind(portfolio)
    .execute(&pool)
    .await
    .expect("portfolio");
    for _ in 0..2 {
        save_mapping(
            &pool,
            "owner-1",
            session.id,
            "account",
            "ABC",
            "portfolio",
            portfolio,
            None,
        )
        .await
        .unwrap();
    }
    assert!(matches!(
        save_mapping(
            &pool, "owner-1", session.id, "account", "ABC", "issuer", portfolio, None
        )
        .await,
        Err(ImportError::Validation(_))
    ));
    assert!(matches!(
        save_mapping(
            &pool,
            "owner-2",
            session.id,
            "account",
            "ABC",
            "portfolio",
            portfolio,
            None
        )
        .await,
        Err(ImportError::NotFound(_))
    ));
    sqlx::query("DELETE FROM portfolios WHERE id = $1")
        .bind(portfolio)
        .execute(&pool)
        .await
        .expect("cleanup portfolio");
}

#[tokio::test]
async fn commit_and_discard_guards() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let storage = storage(&["text/csv"]);
    let created = create_session(&pool, "owner-1", "upload", None)
        .await
        .unwrap();
    assert!(matches!(
        commit_session(&pool, "owner-1", created.id).await,
        Err(ImportError::Conflict(_))
    ));
    discard_session(&pool, "owner-1", created.id).await.unwrap();
    assert!(matches!(
        discard_session(&pool, "owner-1", created.id).await,
        Err(ImportError::Conflict(_))
    ));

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
        CSV,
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
    commit_session(&pool, "owner-1", session.id).await.unwrap();
    assert!(matches!(
        commit_session(&pool, "owner-1", session.id).await,
        Err(ImportError::Conflict(_))
    ));
    assert!(matches!(
        get_commit(&pool, "owner-1", uuid::Uuid::new_v4()).await,
        Err(ImportError::NotFound(_))
    ));
}

#[tokio::test]
async fn session_listing_and_watched_folder_scans() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let storage = storage(&["text/csv", "text/plain"]);
    let registry = AdapterRegistry::built_in();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("obolargus-imports-scan-{stamp}"));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("schwab.csv"), CSV).unwrap();
    let sessions = scan_watched_folder(
        &pool,
        &storage,
        &registry,
        "owner-1",
        root.to_str().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, "review");
    let again = scan_watched_folder(
        &pool,
        &storage,
        &registry,
        "owner-1",
        root.to_str().unwrap(),
    )
    .await
    .unwrap();
    assert!(again.is_empty());

    let bad = std::env::temp_dir().join(format!("obolargus-imports-bad-{stamp}"));
    fs::create_dir_all(&bad).unwrap();
    fs::write(bad.join("unknown.bin"), b"nope").unwrap();
    let failed = scan_watched_folder(&pool, &storage, &registry, "owner-1", bad.to_str().unwrap())
        .await
        .unwrap();
    assert_eq!(failed[0].status, "failed");
    assert!(matches!(
        scan_watched_folder(&pool, &storage, &registry, "owner-1", "/does/not/exist").await,
        Err(ImportError::Io(_))
    ));
    assert!(
        !list_sessions(&pool, "owner-1", 10, 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        list_sessions(&pool, "owner-2", 10, 0)
            .await
            .unwrap()
            .is_empty()
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(bad).unwrap();
}

#[test]
fn mime_and_record_status_branches() {
    let mut ole = vec![0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    ole.extend_from_slice(&[0u8; 16]);
    assert_eq!(
        validated_mime("positions.xls", &ole).unwrap(),
        "application/vnd.ms-excel"
    );
    assert_eq!(validated_mime("notes.txt", b"hello").unwrap(), "text/plain");
    assert_eq!(validated_mime("notes.csv", b"a,b").unwrap(), "text/csv");
    assert!(validated_mime("fake.pdf", b"not a pdf").is_err());
    assert!(validated_mime("fake.xlsx", b"not a zip").is_err());
    assert!(validated_mime("unknown.bin", b"x").is_err());
    let allowed = vec!["text/csv".to_string()];
    assert!(
        validate_upload(
            "x.csv",
            Some("text/plain"),
            b"a,b",
            &allowed,
            UploadLimits::default()
        )
        .is_err()
    );
    assert!(
        validate_upload(
            "x.csv",
            Some("text/csv"),
            b"",
            &allowed,
            UploadLimits::default()
        )
        .is_err()
    );
    assert!(
        validate_upload(
            "x.csv",
            Some("text/csv"),
            b"a,b",
            &allowed,
            UploadLimits { max_bytes: 1 }
        )
        .is_err()
    );
    for status in [
        RecordStatus::Staged,
        RecordStatus::Approved,
        RecordStatus::Excluded,
        RecordStatus::Deferred,
        RecordStatus::Committed,
        RecordStatus::Failed,
    ] {
        assert!(!status.as_str().is_empty());
    }
}

#[tokio::test]
async fn watched_folder_suppresses_same_scan_duplicates_and_records_oversize_exceptions() {
    let _guard = LOCK.lock().await;
    let Some(pool) = pool().await else { return };
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        limits: UploadLimits { max_bytes: 100 },
    };
    let registry = AdapterRegistry::built_in();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("obolargus-imports-limits-{stamp}"));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("a.csv"), CSV).unwrap();
    fs::write(root.join("b.csv"), CSV).unwrap();
    fs::write(root.join("big.csv"), vec![b'x'; 200]).unwrap();

    let sessions = scan_watched_folder(
        &pool,
        &storage,
        &registry,
        "owner-1",
        root.to_str().unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(sessions.len(), 1);
    let files: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM import_files WHERE session_id = $1")
        .bind(sessions[0].id)
        .fetch_one(&pool)
        .await
        .unwrap();
    // Identical content in one session is one row: the session content key is
    // `UNIQUE (session_id, sha256)` and a re-upload is a duplicate, not a new row.
    assert_eq!(files, 1, "same-scan duplicate must be suppressed");
    let messages: Vec<String> =
        sqlx::query_scalar("SELECT message FROM import_exceptions WHERE session_id = $1")
            .bind(sessions[0].id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert!(
        messages
            .iter()
            .any(|m| m.contains("over the 100 byte limit")),
        "oversize file must leave an exception: {messages:?}"
    );
    fs::remove_dir_all(root).unwrap();
}
