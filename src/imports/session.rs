//! Import sessions, files, documents, and the parse pipeline.

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use std::sync::Arc;
use uuid::Uuid;

use crate::imports::adapter::{AdapterFile, AdapterRegistry, ImportAdapter};
use crate::imports::detect::decode_text;
use crate::imports::error::{ImportError, ImportResult};
use crate::imports::storage::{StorageConfig, read_upload, store_upload};

/// One import session.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ImportSession {
    pub id: Uuid,
    pub owner_id: String,
    pub destination_portfolio_id: Option<Uuid>,
    pub adapter_id: Option<String>,
    pub adapter_version: Option<String>,
    pub kind: String,
    pub status: String,
    pub phase: String,
    pub inputs: serde_json::Value,
    pub counts: serde_json::Value,
    pub totals: serde_json::Value,
    pub error: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// One uploaded file.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ImportFile {
    pub id: Uuid,
    pub session_id: Uuid,
    pub owner_id: String,
    pub original_filename: String,
    pub display_filename: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub detected_mime_type: String,
    pub validated_mime_type: String,
    pub storage_key: String,
    pub detected_adapter_id: Option<String>,
    pub detection_confidence: Option<rust_decimal::Decimal>,
    pub status: String,
    pub reason: Option<String>,
    pub duplicate_of: Option<Uuid>,
    #[sqlx(default)]
    pub blocked_by_display_filename: Option<String>,
    #[sqlx(default)]
    pub blocked_by_session_id: Option<Uuid>,
    #[sqlx(default)]
    pub blocked_by_session_status: Option<String>,
    #[sqlx(default)]
    pub blocked_by_created_at: Option<DateTime<Utc>>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// One staged document.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ImportDocument {
    pub id: Uuid,
    pub session_id: Uuid,
    pub file_id: Uuid,
    pub document_family: String,
    pub document_date: Option<NaiveDate>,
    pub period_start: Option<NaiveDate>,
    pub period_end: Option<NaiveDate>,
    pub tax_year: Option<i32>,
    pub fund_code: Option<String>,
    pub jurisdiction: Option<String>,
    pub extraction_status: String,
    pub page_count: Option<i32>,
    pub portfolio_id: Option<Uuid>,
    pub status: String,
    pub reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One staged record.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ImportRecord {
    pub id: Uuid,
    pub session_id: Uuid,
    pub owner_id: String,
    pub document_id: Option<Uuid>,
    pub record_type: String,
    pub natural_key: String,
    pub adapter_id: String,
    pub adapter_version: String,
    pub payload: serde_json::Value,
    pub target_entity_type: Option<String>,
    pub target_entity_id: Option<Uuid>,
    pub source_page: Option<i32>,
    pub status: String,
    pub reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One staged exception.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ImportException {
    pub id: Uuid,
    pub session_id: Uuid,
    pub file_id: Option<Uuid>,
    pub document_id: Option<Uuid>,
    pub record_id: Option<Uuid>,
    pub kind: String,
    pub severity: String,
    pub message: String,
    pub details: serde_json::Value,
    pub status: String,
    pub resolution: Option<String>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// Create a session.
pub async fn create_session(
    pool: &PgPool,
    owner_id: &str,
    kind: &str,
    adapter_id: Option<&str>,
) -> ImportResult<ImportSession> {
    create_session_with_destination(pool, owner_id, kind, adapter_id, None).await
}

/// Create a session with an optional destination portfolio.
pub async fn create_session_with_destination(
    pool: &PgPool,
    owner_id: &str,
    kind: &str,
    adapter_id: Option<&str>,
    destination_portfolio_id: Option<Uuid>,
) -> ImportResult<ImportSession> {
    if let Some(id) = adapter_id {
        let adapter = AdapterRegistry::built_in().require(id)?;
        crate::imports::adapter::register_descriptor(pool, adapter.descriptor()).await?;
    }
    if let Some(destination) = destination_portfolio_id {
        crate::imports::assignment::validate_portfolio_target(pool, owner_id, destination).await?;
    }
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO import_sessions
              (id, owner_id, destination_portfolio_id, adapter_id, kind, status, phase, inputs, started_at)
           VALUES ($1, $2, $3, $4, $5, 'created', 'upload', '{}'::jsonb, NOW())"#,
    )
    .bind(id)
    .bind(owner_id)
    .bind(destination_portfolio_id)
    .bind(adapter_id)
    .bind(kind)
    .execute(pool)
    .await?;
    get_session(pool, owner_id, id).await
}

/// Set or clear the destination portfolio for an editable session.
pub async fn set_session_destination(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
    portfolio_id: Option<Uuid>,
) -> ImportResult<ImportSession> {
    let session = get_session(pool, owner_id, session_id).await?;
    if !matches!(
        session.status.as_str(),
        "created" | "review" | "partial" | "failed"
    ) {
        return Err(ImportError::Conflict(format!(
            "session {session_id} cannot change destination"
        )));
    }
    if let Some(destination) = portfolio_id {
        crate::imports::assignment::validate_portfolio_target(pool, owner_id, destination).await?;
    }
    sqlx::query(
        "UPDATE import_sessions SET destination_portfolio_id = $3
         WHERE id = $1 AND owner_id = $2",
    )
    .bind(session_id)
    .bind(owner_id)
    .bind(portfolio_id)
    .execute(pool)
    .await?;
    get_session(pool, owner_id, session_id).await
}

/// Get one session scoped to its owner.
pub async fn get_session(pool: &PgPool, owner_id: &str, id: Uuid) -> ImportResult<ImportSession> {
    sqlx::query_as::<_, ImportSession>(
        r#"SELECT id, owner_id, destination_portfolio_id, adapter_id, adapter_version, kind, status, phase,
                  inputs, counts, totals, error, started_at, ended_at, created_at
           FROM import_sessions WHERE id = $1 AND owner_id = $2"#,
    )
    .bind(id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ImportError::NotFound(format!("import session {id}")))
}

/// List sessions.
pub async fn list_sessions(
    pool: &PgPool,
    owner_id: &str,
    limit: i64,
    offset: i64,
) -> ImportResult<Vec<ImportSession>> {
    Ok(sqlx::query_as::<_, ImportSession>(
        r#"SELECT id, owner_id, destination_portfolio_id, adapter_id, adapter_version, kind, status, phase,
                  inputs, counts, totals, error, started_at, ended_at, created_at
           FROM import_sessions WHERE owner_id = $1
           ORDER BY created_at DESC LIMIT $2 OFFSET $3"#,
    )
    .bind(owner_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?)
}

/// List files for a session.
pub async fn list_files(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> ImportResult<Vec<ImportFile>> {
    Ok(sqlx::query_as::<_, ImportFile>(
        r#"SELECT f.id, f.session_id, f.owner_id, f.original_filename, f.display_filename,
                  f.sha256, f.size_bytes, f.detected_mime_type, f.validated_mime_type,
                  f.storage_key, f.detected_adapter_id, f.detection_confidence, f.status,
                  f.reason, f.duplicate_of, f.deleted_at, f.created_at,
                  b.display_filename AS blocked_by_display_filename,
                  b.session_id AS blocked_by_session_id,
                  bs.status AS blocked_by_session_status,
                  b.created_at AS blocked_by_created_at
           FROM import_files f
           LEFT JOIN import_files b ON b.id = f.duplicate_of
           LEFT JOIN import_sessions bs ON bs.id = b.session_id
           WHERE f.session_id = $1 AND f.owner_id = $2
           ORDER BY f.created_at"#,
    )
    .bind(session_id)
    .bind(owner_id)
    .fetch_all(pool)
    .await?)
}

/// List documents for a session.
pub async fn list_documents(pool: &PgPool, session_id: Uuid) -> ImportResult<Vec<ImportDocument>> {
    Ok(sqlx::query_as::<_, ImportDocument>(
        r#"SELECT id, session_id, file_id, document_family, document_date,
                  period_start, period_end, tax_year, fund_code, jurisdiction,
                  extraction_status, page_count, portfolio_id, status, reason, created_at
           FROM import_documents WHERE session_id = $1 ORDER BY created_at"#,
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?)
}

/// List records for a session.
pub async fn list_records(pool: &PgPool, session_id: Uuid) -> ImportResult<Vec<ImportRecord>> {
    Ok(sqlx::query_as::<_, ImportRecord>(
        r#"SELECT id, session_id, owner_id, document_id, record_type, natural_key,
                  adapter_id, adapter_version, payload, target_entity_type,
                  target_entity_id, source_page, status, reason, created_at
           FROM import_records WHERE session_id = $1
           ORDER BY record_type, natural_key"#,
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?)
}

/// List exceptions for a session.
pub async fn list_exceptions(
    pool: &PgPool,
    session_id: Uuid,
) -> ImportResult<Vec<ImportException>> {
    Ok(sqlx::query_as::<_, ImportException>(
        r#"SELECT id, session_id, file_id, document_id, record_id, kind, severity,
                  message, details, status, resolution, resolved_at, created_at
           FROM import_exceptions WHERE session_id = $1 ORDER BY created_at"#,
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?)
}

/// Run detection, parsing, validation, and staging for a session.
pub async fn process_session(
    pool: &PgPool,
    storage: &StorageConfig,
    registry: &AdapterRegistry,
    owner_id: &str,
    session_id: Uuid,
) -> ImportResult<ImportSession> {
    let session = get_session(pool, owner_id, session_id).await?;
    let forced_adapter = match session.adapter_id.as_deref() {
        Some(id) => Some(registry.require(id)?),
        None => None,
    };
    let claimed = sqlx::query(
        "UPDATE import_sessions
         SET status = 'parsing', phase = 'detect', error = NULL
         WHERE id = $1 AND owner_id = $2
           AND status IN ('created', 'review', 'partial', 'failed')",
    )
    .bind(session_id)
    .bind(owner_id)
    .execute(pool)
    .await?
    .rows_affected();
    if claimed == 0 {
        return Err(ImportError::Conflict(format!(
            "session {session_id} is already being processed"
        )));
    }
    let result = process_claimed_session(
        pool,
        storage,
        registry,
        owner_id,
        session_id,
        forced_adapter,
    )
    .await;
    if result.is_err() {
        let _ = sqlx::query(
            "UPDATE import_sessions SET status = 'review'
             WHERE id = $1 AND status = 'parsing'",
        )
        .bind(session_id)
        .execute(pool)
        .await;
    }
    result
}

/// Runs the parse pipeline for a session that has already been claimed.
async fn process_claimed_session(
    pool: &PgPool,
    storage: &StorageConfig,
    registry: &AdapterRegistry,
    owner_id: &str,
    session_id: Uuid,
    forced_adapter: Option<Arc<dyn ImportAdapter>>,
) -> ImportResult<ImportSession> {
    sqlx::query("DELETE FROM import_documents WHERE session_id = $1")
        .bind(session_id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM import_records WHERE session_id = $1")
        .bind(session_id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM import_exceptions WHERE session_id = $1")
        .bind(session_id)
        .execute(pool)
        .await?;

    let files = list_files(pool, owner_id, session_id).await?;
    let mut counts = serde_json::Map::new();
    let mut failed_files = 0usize;
    let mut used_adapters: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    for (index, file) in files.into_iter().enumerate() {
        if index > 0 && index % 5 == 0 {
            sqlx::query("UPDATE import_sessions SET phase = 'parse', counts = $2 WHERE id = $1")
                .bind(session_id)
                .bind(serde_json::Value::Object(counts.clone()))
                .execute(pool)
                .await?;
        }
        if file.status == "duplicate" {
            insert_exception(
                pool,
                session_id,
                Some(file.id),
                None,
                None,
                "duplicate",
                "info",
                &file
                    .reason
                    .unwrap_or_else(|| "duplicate upload".to_string()),
                serde_json::json!({ "sha256": file.sha256 }),
            )
            .await?;
            continue;
        }
        let bytes = match read_upload(pool, storage, owner_id, file.id).await {
            Ok(bytes) => bytes,
            Err(error) => {
                failed_files += 1;
                mark_file_failed(pool, file.id, &error.to_string()).await?;
                insert_exception(
                    pool,
                    session_id,
                    Some(file.id),
                    None,
                    None,
                    "storage",
                    "blocking",
                    &error.to_string(),
                    serde_json::json!({}),
                )
                .await?;
                continue;
            }
        };
        let adapter_file = AdapterFile {
            filename: file.original_filename.clone(),
            mime_type: file.validated_mime_type.clone(),
            text: extract_text(&file.validated_mime_type, &bytes),
            bytes,
        };
        let detected = match forced_adapter.clone() {
            Some(adapter) => {
                let adapter_id = adapter.descriptor().id.clone();
                Some((
                    adapter,
                    crate::imports::adapter::Detection {
                        adapter_id,
                        confidence: 100,
                        reason: "owner-selected adapter".to_string(),
                    },
                ))
            }
            None => registry.detect(&adapter_file),
        };
        let Some((adapter, detection)) = detected else {
            failed_files += 1;
            mark_file_failed(pool, file.id, "no adapter recognized the file").await?;
            insert_exception(
                pool,
                session_id,
                Some(file.id),
                None,
                None,
                "unsupported",
                "blocking",
                "no adapter recognized the file",
                serde_json::json!({}),
            )
            .await?;
            continue;
        };
        let batch = match adapter.parse(&adapter_file) {
            Ok(batch) => batch,
            Err(error) => {
                failed_files += 1;
                mark_file_failed(pool, file.id, &error.to_string()).await?;
                insert_exception(
                    pool,
                    session_id,
                    Some(file.id),
                    None,
                    None,
                    "parse_error",
                    "blocking",
                    &error.to_string(),
                    serde_json::json!({}),
                )
                .await?;
                continue;
            }
        };
        if adapter.descriptor().id == "investment_breakdown" {
            crate::portfolio_allocations::ensure_portfolios(pool, owner_id, chrono::Utc::now())
                .await?;
        }
        crate::imports::adapter::register_descriptor(pool, adapter.descriptor()).await?;
        used_adapters.insert(
            adapter.descriptor().id.clone(),
            adapter.descriptor().version.clone(),
        );
        let document_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO import_documents
                  (id, session_id, file_id, document_family, document_date,
                   period_start, period_end, tax_year, fund_code, jurisdiction,
                   extraction_status, page_count, status)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'parsed', $11, 'staged')"#,
        )
        .bind(document_id)
        .bind(session_id)
        .bind(file.id)
        .bind(&batch.document_family)
        .bind(batch.document_date)
        .bind(batch.period_start)
        .bind(batch.period_end)
        .bind(batch.tax_year)
        .bind(&batch.fund_code)
        .bind(&batch.jurisdiction)
        .bind(batch.page_count)
        .execute(pool)
        .await?;
        for record in batch.records {
            let id = Uuid::new_v4();
            let inserted = sqlx::query(
                r#"INSERT INTO import_records
                      (id, session_id, owner_id, document_id, record_type,
                       natural_key, adapter_id, adapter_version, payload,
                       target_entity_type, target_entity_id, source_page, status)
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'staged')
                   ON CONFLICT (owner_id, record_type, natural_key) DO NOTHING"#,
            )
            .bind(id)
            .bind(session_id)
            .bind(owner_id)
            .bind(document_id)
            .bind(&record.record_type)
            .bind(&record.natural_key)
            .bind(&detection.adapter_id)
            .bind(&adapter.descriptor().version)
            .bind(&record.payload)
            .bind(&record.target_entity_type)
            .bind(record.target_entity_id)
            .bind(record.source_page)
            .execute(pool)
            .await?
            .rows_affected();
            if inserted == 0 {
                insert_exception(
                    pool,
                    session_id,
                    Some(file.id),
                    Some(document_id),
                    None,
                    "duplicate_record",
                    "warning",
                    "record already exists for this owner; it will not be duplicated",
                    serde_json::json!({ "record_type": record.record_type, "natural_key": record.natural_key }),
                )
                .await?;
            } else {
                *counts
                    .entry(record.record_type)
                    .or_insert(serde_json::json!(0)) = serde_json::json!(
                    counts
                        .get(&record.record_type)
                        .and_then(|value| value.as_u64())
                        .unwrap_or(0)
                        + 1
                );
            }
        }
        for issue in batch.issues {
            insert_exception(
                pool,
                session_id,
                Some(file.id),
                Some(document_id),
                None,
                &issue.kind,
                &issue.severity,
                &issue.message,
                issue.details,
            )
            .await?;
        }
        sqlx::query(
            r#"UPDATE import_files
               SET status = 'parsed', detected_adapter_id = $2,
                   detection_confidence = $3, reason = NULL
               WHERE id = $1"#,
        )
        .bind(file.id)
        .bind(&detection.adapter_id)
        .bind(rust_decimal::Decimal::new(detection.confidence as i64, 2))
        .execute(pool)
        .await?;
    }
    let status = if failed_files > 0 && !counts.is_empty() {
        "partial"
    } else if counts.is_empty() && failed_files > 0 {
        "failed"
    } else {
        "review"
    };
    let (adapter_id, adapter_version) = match (&forced_adapter, used_adapters.len()) {
        (Some(adapter), _) => (
            Some(adapter.descriptor().id.clone()),
            Some(adapter.descriptor().version.clone()),
        ),
        (None, 1) => used_adapters
            .iter()
            .next()
            .map(|(id, version)| (Some(id.clone()), Some(version.clone())))
            .unwrap_or((None, None)),
        _ => (None, None),
    };
    let error = if status == "failed" {
        Some(format!("{failed_files} file(s) could not be processed"))
    } else {
        None
    };
    let counts_value = serde_json::Value::Object(counts);
    sqlx::query(
        r#"UPDATE import_sessions
           SET status = $2, phase = 'review', counts = $3, ended_at = NOW(),
               adapter_id = COALESCE(adapter_id, $4),
               adapter_version = COALESCE(adapter_version, $5),
               error = $6
           WHERE id = $1"#,
    )
    .bind(session_id)
    .bind(status)
    .bind(&counts_value)
    .bind(&adapter_id)
    .bind(&adapter_version)
    .bind(&error)
    .execute(pool)
    .await?;
    get_session(pool, owner_id, session_id).await
}

/// Insert one exception.
#[allow(clippy::too_many_arguments)]
async fn insert_exception(
    pool: &PgPool,
    session_id: Uuid,
    file_id: Option<Uuid>,
    document_id: Option<Uuid>,
    record_id: Option<Uuid>,
    kind: &str,
    severity: &str,
    message: &str,
    details: serde_json::Value,
) -> ImportResult<()> {
    sqlx::query(
        r#"INSERT INTO import_exceptions
              (id, session_id, file_id, document_id, record_id, kind, severity,
               message, details, status)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'open')"#,
    )
    .bind(Uuid::new_v4())
    .bind(session_id)
    .bind(file_id)
    .bind(document_id)
    .bind(record_id)
    .bind(kind)
    .bind(severity)
    .bind(message)
    .bind(details)
    .execute(pool)
    .await?;
    Ok(())
}

async fn mark_file_failed(pool: &PgPool, file_id: Uuid, reason: &str) -> ImportResult<()> {
    sqlx::query("UPDATE import_files SET status = 'failed', reason = $2 WHERE id = $1")
        .bind(file_id)
        .bind(reason)
        .execute(pool)
        .await?;
    Ok(())
}

fn extract_text(mime: &str, bytes: &[u8]) -> Option<String> {
    if let Some(text) = decode_text(mime, bytes) {
        return Some(text);
    }
    if mime == "application/pdf" {
        // Parse in memory: plaintext uploads must never be written to disk.
        return crate::bx_wealth::extract::pdf::extract_pdf_bytes("upload", bytes)
            .ok()
            .map(|document| document.full_text());
    }
    None
}

/// Scan a watched folder, create one session for the new files, and stage it.
///
/// Files whose content already exists for the owner are suppressed: a repeated
/// scan reports an empty batch instead of re-importing or spamming history.
pub async fn scan_watched_folder(
    pool: &PgPool,
    storage: &StorageConfig,
    registry: &AdapterRegistry,
    owner_id: &str,
    folder: &str,
) -> ImportResult<Vec<ImportSession>> {
    use sha2::{Digest, Sha256};

    let folder = folder.to_string();
    let entries =
        tokio::task::spawn_blocking(move || -> ImportResult<Vec<(String, std::path::PathBuf)>> {
            let mut files = Vec::new();
            for entry in std::fs::read_dir(&folder)? {
                let entry = entry?;
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let filename = path
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "upload".to_string());
                if filename.starts_with('.') {
                    continue;
                }
                files.push((filename, path));
            }
            Ok(files)
        })
        .await
        .map_err(|error| ImportError::Storage(format!("watched-folder scan task: {error}")))??;

    let mut session_id: Option<Uuid> = None;
    let mut stored = 0usize;
    let mut skipped: Vec<(String, String)> = Vec::new();
    for (filename, path) in entries {
        let max_bytes = storage.limits.max_bytes;
        let read_path = path.clone();
        let bytes =
            match tokio::task::spawn_blocking(move || read_watched_file(&read_path, max_bytes))
                .await
            {
                Ok(Ok(Some(bytes))) => bytes,
                Ok(Ok(None)) => {
                    if session_id.is_none() {
                        let session =
                            create_session(pool, owner_id, "watched_folder", None).await?;
                        session_id = Some(session.id);
                    }
                    skipped.push((
                        filename,
                        format!("file is empty or over the {max_bytes} byte limit"),
                    ));
                    continue;
                }
                Ok(Err(error)) => {
                    tracing::warn!(path = %path.display(), %error, "watched file read failed");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(path = %path.display(), %error, "watched file read task failed");
                    continue;
                }
            };
        let sha256 = hex::encode(Sha256::digest(&bytes));
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT f.id FROM import_files f
             JOIN import_sessions s ON s.id = f.session_id
             WHERE f.owner_id = $1 AND f.sha256 = $2 AND f.deleted_at IS NULL
               AND s.status NOT IN ('discarded', 'failed')
               AND f.status NOT IN ('duplicate', 'failed', 'unsupported', 'deleted')
               AND ($3::uuid IS NULL OR f.session_id <> $3)
             ORDER BY f.created_at LIMIT 1",
        )
        .bind(owner_id)
        .bind(&sha256)
        .bind(session_id)
        .fetch_optional(pool)
        .await?;
        if existing.is_some() {
            continue;
        }
        let sid = match session_id {
            Some(id) => id,
            None => {
                let session = create_session(pool, owner_id, "watched_folder", None).await?;
                session_id = Some(session.id);
                session.id
            }
        };
        match store_upload(pool, storage, owner_id, sid, &filename, None, &bytes).await {
            Ok(_) => stored += 1,
            Err(error) => {
                insert_exception(
                    pool,
                    sid,
                    None,
                    None,
                    None,
                    "unsupported",
                    "blocking",
                    &error.to_string(),
                    serde_json::json!({ "filename": filename }),
                )
                .await?;
            }
        }
    }
    let Some(session_id) = session_id else {
        return Ok(Vec::new());
    };
    if stored == 0 {
        sqlx::query(
            "UPDATE import_sessions
             SET status = 'failed', phase = 'review', ended_at = NOW(), error = $2
             WHERE id = $1",
        )
        .bind(session_id)
        .bind("no watched file passed validation")
        .execute(pool)
        .await?;
    }
    let processed = if stored == 0 {
        get_session(pool, owner_id, session_id).await?
    } else {
        process_session(pool, storage, registry, owner_id, session_id).await?
    };
    for (filename, message) in &skipped {
        insert_exception(
            pool,
            session_id,
            None,
            None,
            None,
            "unsupported",
            "blocking",
            message,
            serde_json::json!({ "filename": filename }),
        )
        .await?;
    }
    Ok(vec![processed])
}

/// Reads one watched file only when its size is within the upload limit.
fn read_watched_file(path: &std::path::Path, max_bytes: usize) -> std::io::Result<Option<Vec<u8>>> {
    let size = std::fs::metadata(path)?.len();
    if size == 0 || size > max_bytes as u64 {
        return Ok(None);
    }
    std::fs::read(path).map(Some)
}
