//! Postgres-backed indexing job queue and worker pipeline.

use std::time::Duration;

use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

use crate::documents::chunk::chunk_document;
use crate::documents::error::{DocumentIndexError, DocumentIndexResult};
use crate::documents::extract::extract_document;
use crate::documents::index::{
    existing_indexed_document, load_source, mark_document_state, reuse_indexed_document,
    write_indexed_document,
};
use crate::documents::model::{
    DocumentRuntime, EXTRACTION_VERSION, JobRow, SOURCE_KIND_BX_DOCUMENT, SOURCE_KIND_IMPORT_FILE,
    SourceDocument,
};
use crate::documents::search::insert_query_log;

/// Enqueue an idempotent ingest job for a source, returning the job id.
pub async fn enqueue_ingest(
    pool: &PgPool,
    owner_id: &str,
    source_kind: &str,
    source_id: Uuid,
) -> DocumentIndexResult<Option<Uuid>> {
    enqueue_job(pool, owner_id, source_kind, source_id, "ingest").await
}

/// Enqueue an idempotent reindex job for a source.
pub async fn enqueue_reindex_source(
    pool: &PgPool,
    owner_id: &str,
    source_kind: &str,
    source_id: Uuid,
) -> DocumentIndexResult<Option<Uuid>> {
    enqueue_job(pool, owner_id, source_kind, source_id, "reindex").await
}

type SourceMetadataRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<chrono::NaiveDate>,
    Option<i32>,
    Option<String>,
    Option<i32>,
);

async fn queued_document_id(
    pool: &PgPool,
    owner_id: &str,
    source_kind: &str,
    source_id: Uuid,
) -> DocumentIndexResult<Option<Uuid>> {
    let metadata: Option<SourceMetadataRow> = match source_kind {
        SOURCE_KIND_IMPORT_FILE => {
            sqlx::query_as(
                r#"
                    SELECT f.sha256, f.display_filename, f.validated_mime_type,
                           d.document_family, d.fund_code, d.document_date,
                           d.tax_year, d.jurisdiction, d.page_count
                    FROM import_files f
                    JOIN import_sessions s ON s.id = f.session_id
                    LEFT JOIN LATERAL (
                        SELECT * FROM import_documents WHERE file_id = f.id
                        ORDER BY created_at LIMIT 1
                    ) d ON TRUE
                    WHERE f.id = $2 AND f.owner_id = $1
                      AND f.deleted_at IS NULL
                      AND s.status = 'complete'
                      AND f.status NOT IN ('deleted', 'failed', 'unsupported', 'duplicate')
                    "#,
            )
            .bind(owner_id)
            .bind(source_id)
            .fetch_optional(pool)
            .await?
        }
        SOURCE_KIND_BX_DOCUMENT => {
            sqlx::query_as(
                r#"
                    SELECT d.sha256, d.canonical_filename, d.mime_type,
                           d.document_family, f.short_code, d.document_date,
                           d.tax_year, d.jurisdiction, d.page_count
                    FROM bx_documents d
                    LEFT JOIN bx_funds f ON f.id = d.fund_id
                    WHERE d.id = $2 AND d.owner_id = $1
                    "#,
            )
            .bind(owner_id)
            .bind(source_id)
            .fetch_optional(pool)
            .await?
        }
        _ => None,
    };
    let Some((sha256, title, mime, family, fund, date, tax_year, jurisdiction, page_count)) =
        metadata
    else {
        return Ok(None);
    };
    let doc_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO document_index_documents (
            id, owner_id, content_sha256, title, mime_type, document_family,
            fund_code, document_date, tax_year, jurisdiction, page_count,
            status, extraction_version
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,'queued',$12)
        ON CONFLICT (owner_id, content_sha256) DO NOTHING
        "#,
    )
    .bind(doc_id)
    .bind(owner_id)
    .bind(&sha256)
    .bind(&title)
    .bind(&mime)
    .bind(family)
    .bind(fund)
    .bind(date)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(page_count)
    .bind(EXTRACTION_VERSION)
    .execute(pool)
    .await?;
    let existing: Option<(Uuid,)> = sqlx::query_as(
        "SELECT id FROM document_index_documents WHERE owner_id = $1 AND content_sha256 = $2",
    )
    .bind(owner_id)
    .bind(&sha256)
    .fetch_optional(pool)
    .await?;
    Ok(existing.map(|row| row.0))
}

async fn enqueue_job(
    pool: &PgPool,
    owner_id: &str,
    source_kind: &str,
    source_id: Uuid,
    kind: &str,
) -> DocumentIndexResult<Option<Uuid>> {
    let doc_id = queued_document_id(pool, owner_id, source_kind, source_id).await?;
    let job_id = Uuid::new_v4();
    let inserted: Option<(Uuid,)> = sqlx::query_as(
        r#"
        INSERT INTO document_index_jobs
            (id, owner_id, document_id, source_kind, source_id, kind, status)
        VALUES ($1, $2, $3, $4, $5, $6, 'queued')
        ON CONFLICT DO NOTHING
        RETURNING id
        "#,
    )
    .bind(job_id)
    .bind(owner_id)
    .bind(doc_id)
    .bind(source_kind)
    .bind(source_id)
    .bind(kind)
    .fetch_optional(pool)
    .await?;
    if let Some((id,)) = inserted {
        return Ok(Some(id));
    }
    let existing: Option<(Uuid,)> = sqlx::query_as(
        r#"
        SELECT id FROM document_index_jobs
        WHERE kind = $1 AND source_kind = $2 AND source_id = $3
          AND status IN ('queued', 'running')
        LIMIT 1
        "#,
    )
    .bind(kind)
    .bind(source_kind)
    .bind(source_id)
    .fetch_optional(pool)
    .await?;
    Ok(existing.map(|row| row.0))
}

/// Enqueue all committed, non-excluded import files for a session.
pub async fn enqueue_import_session(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> DocumentIndexResult<u64> {
    let rows: Vec<(Uuid,)> = sqlx::query_as(
        r#"
        SELECT DISTINCT f.id
        FROM import_files f
        JOIN import_sessions s ON s.id = f.session_id
        LEFT JOIN import_documents d ON d.file_id = f.id
        WHERE f.session_id = $1
          AND f.owner_id = $2
          AND s.status = 'complete'
          AND f.deleted_at IS NULL
          AND f.status NOT IN ('deleted', 'failed', 'unsupported', 'duplicate')
          AND COALESCE(d.status, 'approved') <> 'excluded'
        "#,
    )
    .bind(session_id)
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    let mut count = 0u64;
    for (file_id,) in rows {
        if enqueue_ingest(pool, owner_id, SOURCE_KIND_IMPORT_FILE, file_id)
            .await?
            .is_some()
        {
            count += 1;
        }
    }
    Ok(count)
}

/// Enqueue all documents of an approved BX Wealth dataset.
pub async fn enqueue_bx_dataset(
    pool: &PgPool,
    owner_id: &str,
    dataset_id: Uuid,
) -> DocumentIndexResult<u64> {
    let rows: Vec<(Uuid,)> =
        sqlx::query_as("SELECT id FROM bx_documents WHERE dataset_id = $1 AND owner_id = $2")
            .bind(dataset_id)
            .bind(owner_id)
            .fetch_all(pool)
            .await?;
    let mut count = 0u64;
    for (doc_id,) in rows {
        if enqueue_ingest(pool, owner_id, SOURCE_KIND_BX_DOCUMENT, doc_id)
            .await?
            .is_some()
        {
            count += 1;
        }
    }
    Ok(count)
}

/// Claim one queued job or an expired-lease running job.
pub async fn claim_job(pool: &PgPool, lease_seconds: i64) -> DocumentIndexResult<Option<JobRow>> {
    let lease = lease_seconds.clamp(5, 3600);
    let row = sqlx::query_as::<_, JobRow>(
        r#"
        WITH next AS (
            SELECT id FROM document_index_jobs
            WHERE status = 'queued'
               OR (status = 'running' AND lease_until IS NOT NULL AND lease_until < NOW())
            ORDER BY created_at ASC
            FOR UPDATE SKIP LOCKED
            LIMIT 1
        )
        UPDATE document_index_jobs j
        SET status = 'running',
            attempts = attempts + 1,
            lease_until = NOW() + ($1::bigint * INTERVAL '1 second'),
            error = NULL,
            updated_at = NOW()
        FROM next
        WHERE j.id = next.id
        RETURNING j.id, j.owner_id, j.document_id, j.source_kind, j.source_id,
                  j.kind, j.status, j.attempts, j.max_attempts
        "#,
    )
    .bind(lease)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Mark a claimed job done.
pub async fn complete_job(pool: &PgPool, id: Uuid) -> DocumentIndexResult<()> {
    sqlx::query(
        "UPDATE document_index_jobs SET status = 'done', lease_until = NULL, error = NULL, updated_at = NOW() WHERE id = $1",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Mark a job failed or requeue it while attempts remain.
pub async fn fail_job(pool: &PgPool, job: &JobRow, error: &str) -> DocumentIndexResult<()> {
    let message: String = error.chars().take(500).collect();
    if job.attempts >= job.max_attempts {
        sqlx::query(
            "UPDATE document_index_jobs SET status = 'failed', lease_until = NULL, error = $2, updated_at = NOW() WHERE id = $1",
        )
        .bind(job.id)
        .bind(&message)
        .execute(pool)
        .await?;
    } else {
        sqlx::query(
            "UPDATE document_index_jobs SET status = 'queued', lease_until = NULL, error = $2, updated_at = NOW() WHERE id = $1",
        )
        .bind(job.id)
        .bind(&message)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Process one claimed job. Returns true when a job was handled.
pub async fn process_next_job(
    pool: &PgPool,
    runtime: &DocumentRuntime,
) -> DocumentIndexResult<bool> {
    let Some(job) = claim_job(pool, 300).await? else {
        return Ok(false);
    };
    let result = match job.kind.as_str() {
        "ingest" | "reindex" => process_ingest_job(pool, runtime, &job).await,
        "delete_cleanup" => crate::documents::index::reconcile_sources(pool)
            .await
            .map(|_| ()),
        _ => Err(DocumentIndexError::Validation(format!(
            "unknown job kind {}",
            job.kind
        ))),
    };
    match result {
        Ok(()) => complete_job(pool, job.id).await?,
        Err(error) => {
            fail_job(pool, &job, &error.to_string()).await?;
            if let Some(doc_id) = job.document_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE document_index_documents
                    SET status = CASE WHEN status = 'indexed' THEN status ELSE 'failed' END,
                        error = $2, updated_at = NOW()
                    WHERE id = $1
                    "#,
                )
                .bind(doc_id)
                .bind(error.user_message())
                .execute(pool)
                .await;
            }
        }
    }
    Ok(true)
}

async fn process_ingest_job(
    pool: &PgPool,
    runtime: &DocumentRuntime,
    job: &JobRow,
) -> DocumentIndexResult<()> {
    if !runtime.config.is_configured() {
        return Err(DocumentIndexError::NotConfigured(
            "embedding model and storage encryption are required".to_string(),
        ));
    }
    let (Some(source_kind), Some(source_id)) = (job.source_kind.as_deref(), job.source_id) else {
        return Err(DocumentIndexError::Validation(
            "ingest job is missing source identity".to_string(),
        ));
    };
    let Some(source) =
        load_source(pool, &runtime.config, &job.owner_id, source_kind, source_id).await?
    else {
        // Source was removed or is no longer eligible; nothing to index.
        return Ok(());
    };
    if job.kind == "ingest"
        && let Some(existing) = existing_indexed_document(pool, &source, &runtime.config).await?
    {
        reuse_indexed_document(pool, &source, existing).await?;
        return Ok(());
    }
    let doc_id =
        mark_document_state(pool, &source, &runtime.config, "processing", None, None).await?;
    let extracted = match extract_document(&source.title, &source.mime_type, &source.bytes) {
        Ok(extracted) => extracted,
        Err(DocumentIndexError::Unreadable(reason)) => {
            mark_document_state(
                pool,
                &source,
                &runtime.config,
                "unreadable",
                Some(&reason),
                Some(0),
            )
            .await?;
            return Ok(());
        }
        Err(error) => return Err(error),
    };
    let page_count = extracted.page_count();
    let chunked = chunk_document(&source.title, &extracted.pages);
    let chunks = chunked.chunks();
    if chunks.is_empty() {
        mark_document_state(
            pool,
            &source,
            &runtime.config,
            "unreadable",
            Some("document contains no chunkable text"),
            Some(page_count),
        )
        .await?;
        return Ok(());
    }
    let inputs: Vec<String> = chunks
        .iter()
        .map(|chunk| format!("{}\n{}", chunk.section_path, chunk.text))
        .collect();
    let batch_size = runtime.config.embedding_batch_size.max(1);
    let mut embeddings: Vec<Vec<f32>> = Vec::with_capacity(inputs.len());
    let mut semantic_available = true;
    for batch in inputs.chunks(batch_size) {
        let vectors = match runtime
            .embedder
            .embed(&runtime.config.embedding_model, batch)
            .await
        {
            Ok(vectors) => vectors,
            Err(error) => {
                tracing::warn!(%error, "document embedding unavailable; storing keyword-only index");
                semantic_available = false;
                embeddings.clear();
                break;
            }
        };
        if vectors.len() != batch.len() {
            tracing::warn!(
                expected = batch.len(),
                got = vectors.len(),
                "embedding provider returned wrong count; storing keyword-only index"
            );
            semantic_available = false;
            embeddings.clear();
            break;
        }
        for vector in vectors {
            if crate::verified::valid_embedding_dimensions(
                runtime.config.embedding_dimensions as u64,
            ) && vector.len() != runtime.config.embedding_dimensions
            {
                tracing::warn!(
                    expected = runtime.config.embedding_dimensions,
                    got = vector.len(),
                    "embedding dimension mismatch; storing keyword-only index"
                );
                semantic_available = false;
                embeddings.clear();
                break;
            }
            embeddings.push(vector);
        }
        if !semantic_available {
            break;
        }
    }
    if !semantic_available {
        embeddings.clear();
    }
    write_indexed_document(
        pool,
        &source,
        &runtime.config,
        &chunked,
        if semantic_available { &embeddings } else { &[] },
    )
    .await?;
    sqlx::query("UPDATE document_index_jobs SET document_id = $2 WHERE id = $1")
        .bind(job.id)
        .bind(doc_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Retry failed jobs for an owner (optionally one document).
pub async fn retry_failed_jobs(
    pool: &PgPool,
    owner_id: &str,
    document_id: Option<Uuid>,
) -> DocumentIndexResult<u64> {
    let mut tx = pool.begin().await?;
    let rows: Vec<(Uuid, Option<Uuid>)> = sqlx::query_as(
        r#"
        UPDATE document_index_jobs
        SET status = 'queued', attempts = 0, lease_until = NULL, error = NULL, updated_at = NOW()
        WHERE owner_id = $1
          AND status = 'failed'
          AND ($2::uuid IS NULL OR document_id = $2)
        RETURNING id, document_id
        "#,
    )
    .bind(owner_id)
    .bind(document_id)
    .fetch_all(&mut *tx)
    .await?;
    for (_, doc_id) in &rows {
        if let Some(doc_id) = doc_id {
            sqlx::query(
                "UPDATE document_index_documents SET status = 'queued', error = NULL, updated_at = NOW() WHERE id = $1 AND status = 'failed'",
            )
            .bind(doc_id)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(rows.len() as u64)
}

/// Run one worker loop until shutdown is requested.
pub async fn run_worker_loop(
    pool: PgPool,
    runtime: DocumentRuntime,
    mut shutdown: watch::Receiver<bool>,
) {
    while !*shutdown.borrow() {
        match process_next_job(&pool, &runtime).await {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => tracing::warn!(%error, "document index worker iteration failed"),
        }
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
}

/// Build a `SourceDocument` for tests/tools without decrypting DB rows.
pub fn test_source(
    owner_id: &str,
    source_kind: &str,
    source_id: Uuid,
    title: &str,
    mime_type: &str,
    bytes: &[u8],
) -> SourceDocument {
    use sha2::{Digest, Sha256};
    SourceDocument {
        source_kind: source_kind.to_string(),
        source_id,
        owner_id: owner_id.to_string(),
        title: title.to_string(),
        mime_type: mime_type.to_string(),
        content_sha256: hex::encode(Sha256::digest(bytes)),
        bytes: bytes.to_vec(),
        document_family: None,
        fund_code: None,
        document_date: None,
        tax_year: None,
        jurisdiction: None,
        page_count: None,
        source_metadata: serde_json::json!({ "filename": title, "mime_type": mime_type }),
    }
}

/// Re-export helper used by integration fixtures to avoid unused warning.
pub async fn log_search(
    pool: &PgPool,
    owner_id: &str,
    key: &[u8],
    query: &str,
    diagnostics: &crate::documents::model::SearchDiagnostics,
) -> DocumentIndexResult<()> {
    insert_query_log(pool, owner_id, key, query, diagnostics).await
}
