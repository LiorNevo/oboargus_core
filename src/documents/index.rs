//! Transactional document index persistence, source mapping, and cleanup.

use std::fmt::Write as _;

use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row};
use uuid::Uuid;

use crate::bx_wealth::migrations::package;
use crate::documents::bm25::postings_for_text;
use crate::documents::chunk::{ChunkDraft, ChunkedDocument, SectionDraft};
use crate::documents::error::{DocumentIndexError, DocumentIndexResult};
use crate::documents::model::{
    EMBEDDING_VERSION, EXTRACTION_VERSION, IndexCoverage, RuntimeConfig, SOURCE_KIND_BX_DOCUMENT,
    SOURCE_KIND_IMPORT_FILE, SourceDocument,
};
use crate::imports::storage::{StorageConfig, read_upload};

/// Encrypt plaintext with the configured age recipient.
pub fn encrypt_content(plaintext: &str, recipient: &str) -> DocumentIndexResult<Vec<u8>> {
    package::encrypt(plaintext.as_bytes(), recipient)
        .map_err(|error| DocumentIndexError::Encryption(error.to_string()))
}

/// Decrypt passage ciphertext with the configured age identity.
pub fn decrypt_content(ciphertext: &[u8], identity: &str) -> DocumentIndexResult<String> {
    let bytes = package::decrypt(ciphertext, identity)
        .map_err(|error| DocumentIndexError::Encryption(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| DocumentIndexError::Encryption(error.to_string()))
}

/// Format a vector as a pgvector literal.
pub fn vector_literal(values: &[f32]) -> String {
    let mut out = String::from("[");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let _ = write!(out, "{value}");
    }
    out.push(']');
    out
}

/// SHA-256 hex of plaintext.
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Load an eligible source document for indexing.
pub async fn load_source(
    pool: &PgPool,
    config: &RuntimeConfig,
    owner_id: &str,
    source_kind: &str,
    source_id: Uuid,
) -> DocumentIndexResult<Option<SourceDocument>> {
    match source_kind {
        SOURCE_KIND_IMPORT_FILE => {
            let row = sqlx::query(
                r#"
                SELECT f.id, f.owner_id, f.session_id, f.display_filename, f.original_filename,
                       f.sha256, f.validated_mime_type, f.status AS file_status,
                       s.status AS session_status,
                       d.document_family, d.fund_code, d.document_date, d.tax_year,
                       d.jurisdiction, d.page_count, d.status AS document_status
                FROM import_files f
                JOIN import_sessions s ON s.id = f.session_id
                LEFT JOIN LATERAL (
                    SELECT * FROM import_documents WHERE file_id = f.id
                    ORDER BY created_at LIMIT 1
                ) d ON TRUE
                WHERE f.id = $1 AND f.owner_id = $2 AND f.deleted_at IS NULL
                "#,
            )
            .bind(source_id)
            .bind(owner_id)
            .fetch_optional(pool)
            .await?;
            let Some(row) = row else {
                return Ok(None);
            };
            let file_status: String = row.get("file_status");
            let session_status: String = row.get("session_status");
            let document_status: Option<String> = row.get("document_status");
            if session_status != "complete"
                || matches!(
                    file_status.as_str(),
                    "deleted" | "failed" | "unsupported" | "duplicate"
                )
                || document_status
                    .as_deref()
                    .is_some_and(|status| matches!(status, "excluded" | "failed"))
            {
                return Ok(None);
            }
            if !config.storage_recipient.trim().is_empty()
                && !config.storage_identity.trim().is_empty()
            {
                let storage = StorageConfig {
                    recipient: config.storage_recipient.clone(),
                    identity: config.storage_identity.clone(),
                    ..StorageConfig::default()
                };
                let bytes = read_upload(pool, &storage, owner_id, source_id)
                    .await
                    .map_err(|error| match error {
                        crate::imports::error::ImportError::NotFound(message) => {
                            DocumentIndexError::NotFound(message)
                        }
                        crate::imports::error::ImportError::Encryption(message) => {
                            DocumentIndexError::Encryption(message)
                        }
                        other => {
                            DocumentIndexError::Database(sqlx::Error::Protocol(other.to_string()))
                        }
                    })?;
                let filename: String = row.get("display_filename");
                let original: String = row.get("original_filename");
                let session_id: Uuid = row.get("session_id");
                Ok(Some(SourceDocument {
                    source_kind: SOURCE_KIND_IMPORT_FILE.to_string(),
                    source_id,
                    owner_id: owner_id.to_string(),
                    title: filename.clone(),
                    mime_type: row.get("validated_mime_type"),
                    content_sha256: row.get("sha256"),
                    bytes,
                    document_family: row.get("document_family"),
                    fund_code: row.get("fund_code"),
                    document_date: row.get("document_date"),
                    tax_year: row.get("tax_year"),
                    jurisdiction: row.get("jurisdiction"),
                    page_count: row.get("page_count"),
                    source_metadata: json!({
                        "session_id": session_id,
                        "filename": filename,
                        "original_filename": original,
                        "content_url": format!("/api/imports/{session_id}/files/{source_id}/content"),
                    }),
                }))
            } else {
                Err(DocumentIndexError::NotConfigured(
                    "storage encryption credentials are missing".to_string(),
                ))
            }
        }
        SOURCE_KIND_BX_DOCUMENT => {
            let row = sqlx::query(
                r#"
                SELECT d.id, d.owner_id, d.canonical_filename, d.sha256, d.mime_type,
                       d.document_family, d.document_date, d.tax_year, d.jurisdiction,
                       d.page_count, f.short_code, c.content, c.mime_type AS content_mime
                FROM bx_documents d
                JOIN bx_document_content c ON c.document_id = d.id
                LEFT JOIN bx_funds f ON f.id = d.fund_id
                WHERE d.id = $1 AND d.owner_id = $2
                "#,
            )
            .bind(source_id)
            .bind(owner_id)
            .fetch_optional(pool)
            .await?;
            let Some(row) = row else {
                return Ok(None);
            };
            let filename: String = row.get("canonical_filename");
            let content_mime: String = row.get("content_mime");
            let mime: String = row.get("mime_type");
            let mime = if content_mime.trim().is_empty() {
                mime
            } else {
                content_mime
            };
            Ok(Some(SourceDocument {
                source_kind: SOURCE_KIND_BX_DOCUMENT.to_string(),
                source_id,
                owner_id: owner_id.to_string(),
                title: filename.clone(),
                mime_type: mime,
                content_sha256: row.get("sha256"),
                bytes: row.get("content"),
                document_family: row.get("document_family"),
                fund_code: row.get("short_code"),
                document_date: row.get("document_date"),
                tax_year: row.get("tax_year"),
                jurisdiction: row.get("jurisdiction"),
                page_count: row.get("page_count"),
                source_metadata: json!({
                    "filename": filename,
                    "content_url": format!("/api/bx-wealth/documents/{source_id}/content"),
                }),
            }))
        }
        other => Err(DocumentIndexError::Validation(format!(
            "unknown source_kind {other}"
        ))),
    }
}

async fn add_source_mapping(
    tx: &mut PgConnection,
    source: &SourceDocument,
    document_id: Uuid,
) -> DocumentIndexResult<()> {
    sqlx::query(
        r#"
        INSERT INTO document_index_sources
            (source_kind, source_id, owner_id, document_id, source_metadata, is_primary)
        VALUES (
            $1, $2, $3, $4, $5,
            NOT EXISTS (
                SELECT 1 FROM document_index_sources
                WHERE document_id = $4 AND is_primary
            )
        )
        ON CONFLICT (source_kind, source_id) DO UPDATE SET
            owner_id = EXCLUDED.owner_id,
            document_id = EXCLUDED.document_id,
            source_metadata = EXCLUDED.source_metadata
        "#,
    )
    .bind(&source.source_kind)
    .bind(source.source_id)
    .bind(&source.owner_id)
    .bind(document_id)
    .bind(&source.source_metadata)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn upsert_document_row(
    tx: &mut PgConnection,
    source: &SourceDocument,
    config: &RuntimeConfig,
    status: &str,
    error: Option<&str>,
    page_count: Option<i32>,
    chunk_count: i32,
) -> DocumentIndexResult<Uuid> {
    let id = Uuid::new_v4();
    let model = config.embedding_model.trim();
    let row: (Uuid,) = sqlx::query_as(
        r#"
        INSERT INTO document_index_documents (
            id, owner_id, content_sha256, title, mime_type, document_family,
            fund_code, document_date, tax_year, jurisdiction, page_count,
            status, error, extraction_version, embedding_model, embedding_version,
            chunk_count, indexed_at
        )
        VALUES (
            $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11,
            $12, $13, $14, $15, $16, $17,
            CASE WHEN $12 = 'indexed' THEN NOW() ELSE NULL END
        )
        ON CONFLICT (owner_id, content_sha256) DO UPDATE SET
            title = EXCLUDED.title,
            mime_type = EXCLUDED.mime_type,
            document_family = EXCLUDED.document_family,
            fund_code = EXCLUDED.fund_code,
            document_date = EXCLUDED.document_date,
            tax_year = EXCLUDED.tax_year,
            jurisdiction = EXCLUDED.jurisdiction,
            page_count = EXCLUDED.page_count,
            status = EXCLUDED.status,
            error = EXCLUDED.error,
            extraction_version = EXCLUDED.extraction_version,
            embedding_model = EXCLUDED.embedding_model,
            embedding_version = EXCLUDED.embedding_version,
            chunk_count = EXCLUDED.chunk_count,
            indexed_at = EXCLUDED.indexed_at,
            updated_at = NOW()
        RETURNING id
        "#,
    )
    .bind(id)
    .bind(&source.owner_id)
    .bind(&source.content_sha256)
    .bind(&source.title)
    .bind(&source.mime_type)
    .bind(&source.document_family)
    .bind(&source.fund_code)
    .bind(source.document_date)
    .bind(source.tax_year)
    .bind(&source.jurisdiction)
    .bind(page_count.or(source.page_count))
    .bind(status)
    .bind(error)
    .bind(EXTRACTION_VERSION)
    .bind(if model.is_empty() { None } else { Some(model) })
    .bind(if model.is_empty() {
        None
    } else {
        Some(EMBEDDING_VERSION)
    })
    .bind(chunk_count)
    .fetch_one(&mut *tx)
    .await?;
    Ok(row.0)
}

/// Find an already indexed canonical document for this content and version.
pub async fn existing_indexed_document(
    pool: &PgPool,
    source: &SourceDocument,
    config: &RuntimeConfig,
) -> DocumentIndexResult<Option<Uuid>> {
    let row: Option<(Uuid,)> = sqlx::query_as(
        r#"
        SELECT id FROM document_index_documents
        WHERE owner_id = $1 AND content_sha256 = $2
          AND status = 'indexed'
          AND extraction_version = $3
          AND embedding_model = $4
          AND embedding_version = $5
        "#,
    )
    .bind(&source.owner_id)
    .bind(&source.content_sha256)
    .bind(EXTRACTION_VERSION)
    .bind(config.embedding_model.trim())
    .bind(EMBEDDING_VERSION)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| row.0))
}

/// Reuse an existing indexed document by adding/updating its source mapping.
pub async fn reuse_indexed_document(
    pool: &PgPool,
    source: &SourceDocument,
    document_id: Uuid,
) -> DocumentIndexResult<Uuid> {
    let mut tx = pool.begin().await?;
    add_source_mapping(&mut tx, source, document_id).await?;
    tx.commit().await?;
    Ok(document_id)
}

/// Persist an unreadable/failed/processing document status and map its source.
pub async fn mark_document_state(
    pool: &PgPool,
    source: &SourceDocument,
    config: &RuntimeConfig,
    status: &str,
    error: Option<&str>,
    page_count: Option<i32>,
) -> DocumentIndexResult<Uuid> {
    let mut tx = pool.begin().await?;
    let doc_id = upsert_document_row(&mut tx, source, config, status, error, page_count, 0).await?;
    add_source_mapping(&mut tx, source, doc_id).await?;
    tx.commit().await?;
    Ok(doc_id)
}

/// Mark a previously-created document as processing.
pub async fn mark_processing(
    pool: &PgPool,
    source: &SourceDocument,
    config: &RuntimeConfig,
    page_count: Option<i32>,
) -> DocumentIndexResult<Uuid> {
    mark_document_state(pool, source, config, "processing", None, page_count).await
}

/// Mark a document failed without discarding an already-complete index.
pub async fn mark_failed(
    pool: &PgPool,
    source: &SourceDocument,
    _config: &RuntimeConfig,
    message: &str,
) -> DocumentIndexResult<()> {
    let mut tx = pool.begin().await?;
    if let Some((doc_id, status)) = sqlx::query_as::<_, (Uuid, String)>(
        "SELECT id, status FROM document_index_documents WHERE owner_id = $1 AND content_sha256 = $2 FOR UPDATE",
    )
    .bind(&source.owner_id)
    .bind(&source.content_sha256)
    .fetch_optional(&mut *tx)
    .await?
    {
        add_source_mapping(&mut tx, source, doc_id).await?;
        if status != "indexed" {
            sqlx::query(
                "UPDATE document_index_documents SET status = 'failed', error = $2, updated_at = NOW() WHERE id = $1",
            )
            .bind(doc_id)
            .bind(message)
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Atomically replace all sections/chunks/embeddings/postings for a document.
pub async fn write_indexed_document(
    pool: &PgPool,
    source: &SourceDocument,
    config: &RuntimeConfig,
    chunked: &ChunkedDocument,
    embeddings: &[Vec<f32>],
) -> DocumentIndexResult<Uuid> {
    let all_chunks: Vec<&ChunkDraft> = chunked.chunks();
    let has_embeddings = !embeddings.is_empty();
    if has_embeddings && all_chunks.len() != embeddings.len() {
        return Err(DocumentIndexError::Validation(format!(
            "embedding count {} does not match chunk count {}",
            embeddings.len(),
            all_chunks.len()
        )));
    }
    let key = config.key_material();
    let mut tx = pool.begin().await?;
    let doc_id = upsert_document_row(
        &mut tx,
        source,
        config,
        "processing",
        None,
        Some(i32::try_from(chunked.sections.len()).unwrap_or(i32::MAX)),
        0,
    )
    .await?;
    add_source_mapping(&mut tx, source, doc_id).await?;
    sqlx::query("DELETE FROM document_index_sections WHERE document_id = $1")
        .bind(doc_id)
        .execute(&mut *tx)
        .await?;

    let mut chunk_cursor = 0usize;
    for section in &chunked.sections {
        insert_section(&mut tx, doc_id, section, config).await?;
        for chunk in &section.chunks {
            let embedding = has_embeddings.then(|| embeddings[chunk_cursor].as_slice());
            insert_chunk(
                &mut tx,
                doc_id,
                &source.owner_id,
                section,
                chunk,
                embedding,
                config,
                &key,
            )
            .await?;
            chunk_cursor += 1;
        }
    }
    sqlx::query(
        r#"
        UPDATE document_index_documents
        SET status = 'indexed', error = NULL, chunk_count = $2,
            extraction_version = $3, embedding_model = $4, embedding_version = $5,
            indexed_at = NOW(), updated_at = NOW()
        WHERE id = $1
        "#,
    )
    .bind(doc_id)
    .bind(i32::try_from(all_chunks.len()).unwrap_or(i32::MAX))
    .bind(EXTRACTION_VERSION)
    .bind(has_embeddings.then(|| config.embedding_model.trim()))
    .bind(has_embeddings.then_some(EMBEDDING_VERSION))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(doc_id)
}

async fn insert_section(
    tx: &mut PgConnection,
    doc_id: Uuid,
    section: &SectionDraft,
    config: &RuntimeConfig,
) -> DocumentIndexResult<()> {
    let section_id = Uuid::new_v4();
    let ciphertext = encrypt_content(&section.text, &config.storage_recipient)?;
    sqlx::query(
        r#"
        INSERT INTO document_index_sections (
            id, document_id, ordinal, section_path, page_start, page_end,
            char_start, char_end, token_count, content_ciphertext
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)
        "#,
    )
    .bind(section_id)
    .bind(doc_id)
    .bind(i32::try_from(section.ordinal).unwrap_or(i32::MAX))
    .bind(&section.section_path)
    .bind(section.page_start)
    .bind(section.page_end)
    .bind(section.char_start)
    .bind(section.char_end)
    .bind(i32::try_from(section.token_count).unwrap_or(i32::MAX))
    .bind(ciphertext)
    .execute(&mut *tx)
    .await?;
    // The section id is deterministic per insert and looked up by chunk code.
    sqlx::query("UPDATE document_index_documents SET updated_at = NOW() WHERE id = $1")
        .bind(doc_id)
        .execute(&mut *tx)
        .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_chunk(
    tx: &mut PgConnection,
    doc_id: Uuid,
    owner_id: &str,
    section: &SectionDraft,
    chunk: &ChunkDraft,
    embedding: Option<&[f32]>,
    config: &RuntimeConfig,
    key: &[u8],
) -> DocumentIndexResult<()> {
    let section_id: (Uuid,) = sqlx::query_as(
        "SELECT id FROM document_index_sections WHERE document_id = $1 AND ordinal = $2",
    )
    .bind(doc_id)
    .bind(i32::try_from(section.ordinal).unwrap_or(i32::MAX))
    .fetch_one(&mut *tx)
    .await?;
    let chunk_id = Uuid::new_v4();
    let ciphertext = encrypt_content(&chunk.text, &config.storage_recipient)?;
    let content_hash = sha256_hex(chunk.text.as_bytes());
    sqlx::query(
        r#"
        INSERT INTO document_index_chunks (
            id, document_id, section_id, owner_id, ordinal, section_path,
            page_start, page_end, char_start, char_end, content_ciphertext,
            content_sha256, token_count
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
        "#,
    )
    .bind(chunk_id)
    .bind(doc_id)
    .bind(section_id.0)
    .bind(owner_id)
    .bind(i32::try_from(chunk.ordinal).unwrap_or(i32::MAX))
    .bind(&chunk.section_path)
    .bind(chunk.page_start)
    .bind(chunk.page_end)
    .bind(chunk.char_start)
    .bind(chunk.char_end)
    .bind(ciphertext)
    .bind(content_hash)
    .bind(i32::try_from(chunk.token_count).unwrap_or(i32::MAX))
    .execute(&mut *tx)
    .await?;
    if let Some(embedding) = embedding {
        sqlx::query(
            r#"
            INSERT INTO document_index_embeddings (
                chunk_id, document_id, owner_id, embedding, embedding_model, embedding_version
            ) VALUES ($1,$2,$3,$4::vector,$5,$6)
            "#,
        )
        .bind(chunk_id)
        .bind(doc_id)
        .bind(owner_id)
        .bind(vector_literal(embedding))
        .bind(config.embedding_model.trim())
        .bind(EMBEDDING_VERSION)
        .execute(&mut *tx)
        .await?;
    }
    for (term_hash, tf) in postings_for_text(key, &chunk.section_path, &chunk.text)? {
        sqlx::query(
            "INSERT INTO document_index_postings (owner_id, chunk_id, term_hash, tf) VALUES ($1,$2,$3,$4)",
        )
        .bind(owner_id)
        .bind(chunk_id)
        .bind(term_hash)
        .bind(tf)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Remove a source mapping and delete canonical documents with no remaining source.
pub async fn remove_source_mapping(
    pool: &PgPool,
    owner_id: &str,
    source_kind: &str,
    source_id: Uuid,
) -> DocumentIndexResult<u64> {
    let mut tx = pool.begin().await?;
    let removed = sqlx::query(
        "DELETE FROM document_index_sources WHERE owner_id = $1 AND source_kind = $2 AND source_id = $3",
    )
    .bind(owner_id)
    .bind(source_kind)
    .bind(source_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        r#"
        DELETE FROM document_index_documents d
        WHERE d.owner_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM document_index_sources s WHERE s.document_id = d.id
          )
        "#,
    )
    .bind(owner_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(removed)
}

/// Remove all import-file source mappings belonging to one session.
pub async fn remove_session_sources(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> DocumentIndexResult<u64> {
    let mut tx = pool.begin().await?;
    let removed = sqlx::query(
        r#"
        DELETE FROM document_index_sources
        WHERE owner_id = $1
          AND source_kind = 'import_file'
          AND source_id IN (
              SELECT id FROM import_files WHERE session_id = $2 AND owner_id = $1
          )
        "#,
    )
    .bind(owner_id)
    .bind(session_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        r#"
        DELETE FROM document_index_documents d
        WHERE d.owner_id = $1
          AND NOT EXISTS (
              SELECT 1 FROM document_index_sources s WHERE s.document_id = d.id
          )
        "#,
    )
    .bind(owner_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(removed)
}

/// Remove invalid/stale source mappings and orphaned canonical documents.
pub async fn reconcile_sources(pool: &PgPool) -> DocumentIndexResult<u64> {
    let mut tx = pool.begin().await?;
    let removed = sqlx::query(
        r#"
        DELETE FROM document_index_sources s
        WHERE NOT (
            (s.source_kind = 'import_file' AND EXISTS (
                SELECT 1 FROM import_files f
                JOIN import_sessions sess ON sess.id = f.session_id
                WHERE f.id = s.source_id
                  AND f.owner_id = s.owner_id
                  AND sess.status = 'complete'
                  AND f.deleted_at IS NULL
                  AND f.status NOT IN ('deleted', 'failed', 'unsupported', 'duplicate')
                  AND NOT EXISTS (
                      SELECT 1 FROM import_documents d
                      WHERE d.file_id = f.id AND d.status = 'excluded'
                  )
            ))
            OR
            (s.source_kind = 'bx_document' AND EXISTS (
                SELECT 1 FROM bx_documents d
                WHERE d.id = s.source_id AND d.owner_id = s.owner_id
            ))
        )
        "#,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(
        r#"
        DELETE FROM document_index_documents d
        WHERE NOT EXISTS (
            SELECT 1 FROM document_index_sources s WHERE s.document_id = d.id
        )
          AND NOT EXISTS (
            SELECT 1 FROM document_index_jobs j
            WHERE j.document_id = d.id AND j.status IN ('queued', 'running')
        )
        "#,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(removed)
}

/// Owner-scoped coverage counts.
pub async fn coverage(pool: &PgPool, owner_id: &str) -> DocumentIndexResult<IndexCoverage> {
    let row: (i64, i64, i64, i64, i64, i64, i64, i64) = sqlx::query_as(
        r#"
        SELECT
            COUNT(*)::int8,
            COUNT(*) FILTER (WHERE status = 'queued')::int8,
            COUNT(*) FILTER (WHERE status = 'processing')::int8,
            COUNT(*) FILTER (WHERE status = 'indexed')::int8,
            COUNT(*) FILTER (WHERE status = 'unreadable')::int8,
            COUNT(*) FILTER (WHERE status = 'failed')::int8,
            COALESCE(SUM(chunk_count), 0)::int8,
            (SELECT COUNT(*)::int8 FROM document_index_embeddings WHERE owner_id = $1)
        FROM document_index_documents
        WHERE owner_id = $1
        "#,
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await?;
    Ok(IndexCoverage {
        documents: row.0,
        queued: row.1,
        processing: row.2,
        indexed: row.3,
        unreadable: row.4,
        failed: row.5,
        chunks: row.6,
        embeddings: row.7,
    })
}

/// Read one source document's citation metadata and status.
pub async fn document_status_rows(
    pool: &PgPool,
    owner_id: &str,
    limit: i64,
    offset: i64,
) -> DocumentIndexResult<(Vec<crate::documents::model::DocumentStatusItem>, i64)> {
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id = $1",
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await?;
    let rows = sqlx::query(
        r#"
        SELECT d.id AS document_id, s.source_kind, s.source_id, d.title,
               d.status, d.error,
               COALESCE(j.attempts, 0) AS attempts,
               d.updated_at
        FROM document_index_documents d
        LEFT JOIN LATERAL (
            SELECT source_kind, source_id FROM document_index_sources
            WHERE document_id = d.id AND owner_id = d.owner_id
            ORDER BY is_primary DESC, created_at ASC LIMIT 1
        ) s ON TRUE
        LEFT JOIN LATERAL (
            SELECT attempts FROM document_index_jobs
            WHERE document_id = d.id
            ORDER BY updated_at DESC LIMIT 1
        ) j ON TRUE
        WHERE d.owner_id = $1
        ORDER BY d.updated_at DESC, d.id
        LIMIT $2 OFFSET $3
        "#,
    )
    .bind(owner_id)
    .bind(limit)
    .bind(offset)
    .fetch_all(pool)
    .await?;
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        items.push(crate::documents::model::DocumentStatusItem {
            document_id: row.get("document_id"),
            source_kind: row.get("source_kind"),
            source_id: row.get("source_id"),
            title: row.get("title"),
            status: row.get("status"),
            error: row.get("error"),
            attempts: row.get("attempts"),
            updated_at: row.get::<DateTime<Utc>, _>("updated_at"),
        });
    }
    Ok((items, total))
}

/// Latest migration/reindex run summary.
pub async fn latest_run(
    pool: &PgPool,
    kind: Option<&str>,
) -> DocumentIndexResult<Option<crate::documents::model::RunSummary>> {
    let row = sqlx::query(
        r#"
        SELECT id, kind, status, counts, started_at, ended_at
        FROM document_index_runs
        WHERE ($1::text IS NULL OR kind = $1)
        ORDER BY started_at DESC
        LIMIT 1
        "#,
    )
    .bind(kind)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let counts: Value = row.get("counts");
    Ok(Some(crate::documents::model::RunSummary {
        id: row.get("id"),
        kind: row.get("kind"),
        status: row.get("status"),
        counts,
        started_at: row.get("started_at"),
        ended_at: row.get("ended_at"),
    }))
}

/// Build the full status response for an owner.
pub async fn index_status(
    pool: &PgPool,
    owner_id: &str,
    limit: i64,
    offset: i64,
) -> DocumentIndexResult<crate::documents::model::IndexStatusResponse> {
    let coverage = coverage(pool, owner_id).await?;
    let migration = latest_run(pool, None).await?;
    let (documents, total) = document_status_rows(pool, owner_id, limit, offset).await?;
    Ok(crate::documents::model::IndexStatusResponse {
        coverage,
        migration,
        documents,
        total,
        limit,
        offset,
    })
}

/// Return the primary citation fields for a document.
pub async fn primary_source(
    pool: &PgPool,
    document_id: Uuid,
) -> DocumentIndexResult<Option<(String, Uuid, Value)>> {
    let row: Option<(String, Uuid, Value)> = sqlx::query_as(
        r#"
        SELECT source_kind, source_id, source_metadata
        FROM document_index_sources
        WHERE document_id = $1
        ORDER BY is_primary DESC, created_at ASC
        LIMIT 1
        "#,
    )
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Parse an optional date string as `NaiveDate`.
pub fn parse_optional_date(value: Option<&str>) -> DocumentIndexResult<Option<NaiveDate>> {
    match value {
        None => Ok(None),
        Some(value) if value.trim().is_empty() => Ok(None),
        Some(value) => NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
            .map(Some)
            .map_err(|_| DocumentIndexError::Validation(format!("invalid date {value}"))),
    }
}

/// Delete retrieval diagnostics older than the configured retention window.
pub async fn prune_query_logs(pool: &PgPool, retention_days: u64) -> DocumentIndexResult<u64> {
    let days = i64::try_from(retention_days.max(1)).unwrap_or(30);
    let rows = sqlx::query(
        "DELETE FROM document_index_query_logs WHERE created_at < NOW() - ($1::bigint * INTERVAL '1 day')",
    )
    .bind(days)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(rows)
}
