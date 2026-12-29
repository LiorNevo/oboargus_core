//! Automatic upgrade migration, manual reindex runs, and run progress.

use chrono::Utc;
use serde_json::json;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::documents::error::{DocumentIndexError, DocumentIndexResult};
use crate::documents::jobs::{enqueue_ingest, enqueue_reindex_source};
use crate::documents::model::{
    EXTRACTION_VERSION, RunSummary, SOURCE_KIND_BX_DOCUMENT, SOURCE_KIND_IMPORT_FILE,
};

/// Feature version marker for the automatic upgrade migration.
pub const FEATURE_VERSION: &str = "050-document-rag-hybrid-v1";

async fn ensure_upgrade_run(pool: &PgPool) -> DocumentIndexResult<(Uuid, bool)> {
    let completed: Option<(Uuid,)> = sqlx::query_as(
        r#"
        SELECT id FROM document_index_runs
        WHERE kind = 'upgrade_migration'
          AND feature_version = $1
          AND extraction_version = $2
          AND status = 'completed'
        LIMIT 1
        "#,
    )
    .bind(FEATURE_VERSION)
    .bind(EXTRACTION_VERSION)
    .fetch_optional(pool)
    .await?;
    if completed.is_some() {
        return Ok((Uuid::nil(), false));
    }
    let running: Option<(Uuid,)> = sqlx::query_as(
        r#"
        SELECT id FROM document_index_runs
        WHERE kind = 'upgrade_migration'
          AND feature_version = $1
          AND extraction_version = $2
          AND status = 'running'
        LIMIT 1
        "#,
    )
    .bind(FEATURE_VERSION)
    .bind(EXTRACTION_VERSION)
    .fetch_optional(pool)
    .await?;
    if let Some((id,)) = running {
        return Ok((id, true));
    }
    let id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO document_index_runs (
            id, kind, status, feature_version, extraction_version, counts, cursor
        ) VALUES ($1, 'upgrade_migration', 'running', $2, $3, $4, NULL)
        "#,
    )
    .bind(id)
    .bind(FEATURE_VERSION)
    .bind(EXTRACTION_VERSION)
    .bind(json!({
        "queued": 0, "processed": 0, "indexed": 0,
        "unreadable": 0, "failed": 0, "skipped": 0
    }))
    .execute(pool)
    .await?;
    Ok((id, true))
}

/// Create (or reuse) the automatic upgrade migration run.
pub async fn ensure_upgrade_migration(pool: &PgPool) -> DocumentIndexResult<Option<Uuid>> {
    let (id, created) = ensure_upgrade_run(pool).await?;
    if created { Ok(Some(id)) } else { Ok(None) }
}

/// Scan eligible history in bounded batches, enqueue jobs, and persist cursor.
pub async fn scan_upgrade_migration(pool: &PgPool, run_id: Uuid) -> DocumentIndexResult<u64> {
    let mut queued_total = 0u64;
    loop {
        let cursor_row: Option<(serde_json::Value,)> = sqlx::query_as(
            "SELECT COALESCE(cursor, '{}'::jsonb) FROM document_index_runs WHERE id = $1",
        )
        .bind(run_id)
        .fetch_optional(pool)
        .await?;
        let cursor = cursor_row
            .map(|row| row.0)
            .unwrap_or(serde_json::Value::Null);
        if cursor.get("complete").and_then(|v| v.as_bool()) == Some(true) {
            break;
        }
        let after_time: Option<chrono::DateTime<Utc>> = cursor
            .get("created_at")
            .and_then(|v| v.as_str())
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc));
        let after_kind: Option<String> = cursor
            .get("source_kind")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let after_id: Option<Uuid> = cursor
            .get("source_id")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse().ok());
        let rows = sqlx::query(
            r#"
            WITH eligible AS (
                SELECT f.owner_id AS owner_id, 'import_file'::text AS source_kind,
                       f.id AS source_id, f.created_at AS created_at
                FROM import_files f
                JOIN import_sessions s ON s.id = f.session_id
                LEFT JOIN import_documents d ON d.file_id = f.id
                WHERE s.status = 'complete'
                  AND f.deleted_at IS NULL
                  AND f.status NOT IN ('deleted', 'failed', 'unsupported', 'duplicate')
                  AND COALESCE(d.status, 'approved') <> 'excluded'
                UNION ALL
                SELECT bx.owner_id, 'bx_document'::text, bx.id, bx.created_at
                FROM bx_documents bx
            )
            SELECT owner_id, source_kind, source_id, created_at
            FROM eligible
            WHERE ($1::timestamptz IS NULL)
               OR (created_at, source_kind, source_id) > ($1, $2, $3)
            ORDER BY created_at, source_kind, source_id
            LIMIT 100
            "#,
        )
        .bind(after_time)
        .bind(after_kind.as_deref())
        .bind(after_id)
        .fetch_all(pool)
        .await?;
        if rows.is_empty() {
            sqlx::query(
                "UPDATE document_index_runs SET cursor = jsonb_set(COALESCE(cursor,'{}'::jsonb), '{complete}', 'true'::jsonb), counts = counts || jsonb_build_object('queued', COALESCE((counts->>'queued')::bigint, 0) + $2) WHERE id = $1",
            )
            .bind(run_id)
            .bind(queued_total as i64)
            .execute(pool)
            .await?;
            break;
        }
        for row in &rows {
            let owner_id: String = row.get("owner_id");
            let source_kind: String = row.get("source_kind");
            let source_id: Uuid = row.get("source_id");
            if enqueue_ingest(pool, &owner_id, &source_kind, source_id)
                .await?
                .is_some()
            {
                queued_total += 1;
            }
        }
        let Some(last) = rows.last() else {
            break;
        };
        let last_time: chrono::DateTime<Utc> = last.get("created_at");
        let last_kind: String = last.get("source_kind");
        let last_id: Uuid = last.get("source_id");
        let cursor_json = json!({
            "created_at": last_time.to_rfc3339(),
            "source_kind": last_kind,
            "source_id": last_id,
            "complete": false,
        });
        sqlx::query(
            r#"
            UPDATE document_index_runs
            SET cursor = $2,
                counts = jsonb_set(counts, '{queued}', to_jsonb(COALESCE((counts->>'queued')::bigint, 0) + $3))
            WHERE id = $1
            "#,
        )
        .bind(run_id)
        .bind(cursor_json)
        .bind(rows.len() as i64)
        .execute(pool)
        .await?;
    }
    Ok(queued_total)
}

/// Recompute progress and finalize settled runs.
pub async fn refresh_runs(pool: &PgPool) -> DocumentIndexResult<()> {
    let runs: Vec<(Uuid, serde_json::Value)> =
        sqlx::query_as("SELECT id, cursor FROM document_index_runs WHERE status = 'running'")
            .fetch_all(pool)
            .await?;
    for (run_id, cursor) in runs {
        let active_jobs: i64 = sqlx::query_scalar(
            "SELECT COUNT(*)::int8 FROM document_index_jobs WHERE status IN ('queued', 'running')",
        )
        .fetch_one(pool)
        .await?;
        let counts: (i64, i64, i64, i64, i64, i64) = sqlx::query_as(
            r#"
            SELECT COUNT(*)::int8,
                   COUNT(*) FILTER (WHERE status = 'queued')::int8,
                   COUNT(*) FILTER (WHERE status = 'indexed')::int8,
                   COUNT(*) FILTER (WHERE status = 'unreadable')::int8,
                   COUNT(*) FILTER (WHERE status = 'failed')::int8,
                   COUNT(*) FILTER (WHERE status = 'processing')::int8
            FROM document_index_documents
            "#,
        )
        .fetch_one(pool)
        .await?;
        let processed = counts.2 + counts.3 + counts.4;
        let new_counts = json!({
            "queued": counts.1,
            "processing": counts.5,
            "processed": processed,
            "indexed": counts.2,
            "unreadable": counts.3,
            "failed": counts.4,
            "skipped": 0,
            "total": counts.0,
        });
        let complete = cursor.get("complete").and_then(|value| value.as_bool()) == Some(true);
        if complete && active_jobs == 0 {
            let status = if counts.3 > 0 || counts.4 > 0 {
                "partial"
            } else {
                "completed"
            };
            sqlx::query(
                "UPDATE document_index_runs SET status = $2, counts = $3, ended_at = NOW() WHERE id = $1",
            )
            .bind(run_id)
            .bind(status)
            .bind(new_counts)
            .execute(pool)
            .await?;
        } else {
            sqlx::query("UPDATE document_index_runs SET counts = $2 WHERE id = $1")
                .bind(run_id)
                .bind(new_counts)
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}

/// Enqueue a manual reindex for one source or all existing index documents.
pub async fn reindex(
    pool: &PgPool,
    owner_id: &str,
    source_kind: Option<&str>,
    source_id: Option<Uuid>,
    all: bool,
    include_all_owners: bool,
) -> DocumentIndexResult<(Uuid, u64, u64)> {
    if all == (source_kind.is_some() || source_id.is_some()) {
        return Err(DocumentIndexError::Validation(
            "provide either all=true or source_kind with source_id".to_string(),
        ));
    }
    let run_id = Uuid::new_v4();
    let mut queued = 0u64;
    let mut skipped = 0u64;
    sqlx::query(
        r#"
        INSERT INTO document_index_runs
            (id, kind, status, feature_version, extraction_version, counts, cursor)
        VALUES ($1, 'manual_reindex', 'running', $2, $3, '{}'::jsonb, '{"complete": true}'::jsonb)
        "#,
    )
    .bind(run_id)
    .bind(FEATURE_VERSION)
    .bind(EXTRACTION_VERSION)
    .execute(pool)
    .await?;
    if let (Some(kind), Some(id)) = (source_kind, source_id) {
        let exists: Option<(Uuid,)> = sqlx::query_as(
            "SELECT document_id FROM document_index_sources WHERE owner_id = $1 AND source_kind = $2 AND source_id = $3",
        )
        .bind(owner_id)
        .bind(kind)
        .bind(id)
        .fetch_optional(pool)
        .await?;
        if exists.is_none() {
            return Err(DocumentIndexError::NotFound(
                "source document is not indexed".to_string(),
            ));
        }
        if enqueue_reindex_source(pool, owner_id, kind, id)
            .await?
            .is_some()
        {
            queued += 1;
        } else {
            skipped += 1;
        }
    } else {
        let rows: Vec<(String, String, Uuid)> = sqlx::query_as(
            r#"
            SELECT d.owner_id, s.source_kind, s.source_id
            FROM document_index_documents d
            JOIN LATERAL (
                SELECT source_kind, source_id FROM document_index_sources
                WHERE document_id = d.id AND owner_id = d.owner_id
                ORDER BY is_primary DESC, created_at ASC LIMIT 1
            ) s ON TRUE
            WHERE ($1::bool OR d.owner_id = $2)
            ORDER BY d.created_at
            "#,
        )
        .bind(include_all_owners)
        .bind(owner_id)
        .fetch_all(pool)
        .await?;
        for (owner, kind, id) in rows {
            if enqueue_reindex_source(pool, &owner, &kind, id)
                .await?
                .is_some()
            {
                queued += 1;
            } else {
                skipped += 1;
            }
        }
    }
    sqlx::query("UPDATE document_index_runs SET counts = $2 WHERE id = $1")
        .bind(run_id)
        .bind(json!({ "queued": queued, "skipped": skipped }))
        .execute(pool)
        .await?;
    refresh_runs(pool).await?;
    Ok((run_id, queued, skipped))
}

/// Latest run summary wrapper.
pub async fn latest_run_summary(pool: &PgPool) -> DocumentIndexResult<Option<RunSummary>> {
    crate::documents::index::latest_run(pool, None).await
}

/// Expose version constants for tests/fixtures.
pub fn versions() -> (&'static str, &'static str) {
    (FEATURE_VERSION, EXTRACTION_VERSION)
}

/// Ensure source kind strings remain referenced in public docs.
pub fn supported_source_kinds() -> [&'static str; 2] {
    [SOURCE_KIND_IMPORT_FILE, SOURCE_KIND_BX_DOCUMENT]
}

/// Build a migration cursor for a source timestamp.
pub fn cursor_for(
    created_at: chrono::DateTime<Utc>,
    source_kind: &str,
    source_id: Uuid,
) -> serde_json::Value {
    json!({
        "created_at": created_at.to_rfc3339(),
        "source_kind": source_kind,
        "source_id": source_id,
        "complete": false,
    })
}

/// Current UTC time helper used by tests.
pub fn now() -> chrono::DateTime<Utc> {
    Utc::now()
}
