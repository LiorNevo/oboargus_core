//! Staging repositories for BX Wealth import runs, datasets, documents,
//! records, reconciliations, and review decisions.
//!
//! The runtime import writes here only. Final `bx_*` economic rows are produced
//! by the approved seed migration package.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::bx_wealth::error::BxWealthError;

/// One import run.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct ImportRun {
    pub id: Uuid,
    pub owner_id: String,
    pub kind: String,
    pub status: String,
    pub phase: String,
    pub inputs: serde_json::Value,
    pub corpus_root: String,
    pub corpus_fingerprint: Option<String>,
    pub started_at: Option<DateTime<Utc>>,
    pub ended_at: Option<DateTime<Utc>>,
    pub counts: serde_json::Value,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One staged dataset.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct StagedDataset {
    pub id: Uuid,
    pub owner_id: String,
    pub import_run_id: Uuid,
    pub version: i32,
    pub status: String,
    pub corpus_fingerprint: String,
    pub manifest_key: String,
    pub record_counts: serde_json::Value,
    pub totals: serde_json::Value,
    pub approved_at: Option<DateTime<Utc>>,
    pub approved_by: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// One staged source document.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct StagedDocument {
    pub id: Uuid,
    pub dataset_id: Uuid,
    pub document_key: String,
    pub report_key: String,
    pub original_filename: String,
    pub canonical_filename: String,
    pub original_relative_path: String,
    pub organized_relative_path: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub mime_type: String,
    pub document_family: String,
    pub document_date: Option<NaiveDate>,
    pub period_start: Option<NaiveDate>,
    pub period_end: Option<NaiveDate>,
    pub tax_year: Option<i32>,
    pub fund_id: Option<Uuid>,
    pub jurisdiction: Option<String>,
    pub variant: Option<String>,
    pub rendition_group: Option<String>,
    pub parent_document_key: Option<String>,
    pub classification_confidence: Option<Decimal>,
    pub extraction_status: String,
    pub page_count: Option<i32>,
    pub status: String,
    pub reason: Option<String>,
}

/// One staged economic/tax record.
#[derive(Debug, Clone, FromRow, Serialize, Deserialize)]
pub struct StagedRecord {
    pub id: Uuid,
    pub dataset_id: Uuid,
    pub record_type: String,
    pub natural_key: String,
    pub payload: serde_json::Value,
    pub source_document_key: Option<String>,
    pub source_page: Option<i32>,
    pub status: String,
    pub reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Input for one staged document.
#[derive(Debug, Clone)]
pub struct NewStagedDocument {
    pub document_key: String,
    pub report_key: String,
    pub original_filename: String,
    pub canonical_filename: String,
    pub original_relative_path: String,
    pub organized_relative_path: String,
    pub sha256: String,
    pub size_bytes: i64,
    pub mime_type: String,
    pub document_family: String,
    pub document_date: Option<NaiveDate>,
    pub period_start: Option<NaiveDate>,
    pub period_end: Option<NaiveDate>,
    pub tax_year: Option<i32>,
    pub fund_id: Option<Uuid>,
    pub jurisdiction: Option<String>,
    pub variant: Option<String>,
    pub rendition_group: Option<String>,
    pub parent_document_key: Option<String>,
    pub classification_confidence: Option<Decimal>,
    pub extraction_status: String,
    pub page_count: Option<i32>,
    pub status: String,
    pub reason: Option<String>,
}

/// Input for one staged record.
#[derive(Debug, Clone)]
pub struct NewStagedRecord {
    pub record_type: String,
    pub natural_key: String,
    pub payload: serde_json::Value,
    pub source_document_key: Option<String>,
    pub source_page: Option<i32>,
    pub status: String,
    pub reason: Option<String>,
}

/// Input for one staged reconciliation.
#[derive(Debug, Clone)]
pub struct NewStagedReconciliation {
    pub subject_type: String,
    pub subject_key: String,
    pub expected: Decimal,
    pub actual: Decimal,
    pub difference: Decimal,
    pub tolerance: Decimal,
    pub status: String,
    pub source_document_key: Option<String>,
    pub source_page: Option<i32>,
    pub details: serde_json::Value,
}

/// Input for one review decision.
#[derive(Debug, Clone)]
pub struct NewReviewDecision {
    pub subject_type: String,
    pub subject_key: String,
    pub decision: String,
    pub reason: String,
    pub decided_by: String,
}

/// Create an import run and return its id.
pub async fn create_import_run(
    pool: &PgPool,
    owner_id: &str,
    kind: &str,
    phase: &str,
    corpus_root: &str,
    inputs: &serde_json::Value,
) -> Result<Uuid, BxWealthError> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO bx_import_runs
              (owner_id, kind, status, phase, inputs, corpus_root, started_at)
           VALUES ($1, $2, 'running', $3, $4, $5, NOW())
           RETURNING id"#,
    )
    .bind(owner_id)
    .bind(kind)
    .bind(phase)
    .bind(inputs)
    .bind(corpus_root)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Persist progress for a running import.
pub async fn update_import_run_progress(
    pool: &PgPool,
    id: Uuid,
    phase: &str,
    counts: &serde_json::Value,
) -> Result<(), BxWealthError> {
    sqlx::query("UPDATE bx_import_runs SET phase = $2, counts = $3 WHERE id = $1")
        .bind(id)
        .bind(phase)
        .bind(counts)
        .execute(pool)
        .await?;
    Ok(())
}

/// Update an import run's terminal state.
pub async fn finish_import_run(
    pool: &PgPool,
    id: Uuid,
    status: &str,
    phase: &str,
    corpus_fingerprint: Option<&str>,
    counts: &serde_json::Value,
    error: Option<&str>,
) -> Result<(), BxWealthError> {
    sqlx::query(
        r#"UPDATE bx_import_runs
           SET status = $2, phase = $3, corpus_fingerprint = $4,
               counts = $5, error = $6, ended_at = NOW()
           WHERE id = $1"#,
    )
    .bind(id)
    .bind(status)
    .bind(phase)
    .bind(corpus_fingerprint)
    .bind(counts)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// Read one import run.
pub async fn get_import_run(pool: &PgPool, id: Uuid) -> Result<ImportRun, BxWealthError> {
    sqlx::query_as::<_, ImportRun>(
        r#"SELECT id, owner_id, kind, status, phase, inputs, corpus_root,
                  corpus_fingerprint, started_at, ended_at, counts, error, created_at
           FROM bx_import_runs WHERE id = $1"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| BxWealthError::NotFound(format!("import run {id}")))
}

/// Create a draft staged dataset.
#[allow(clippy::too_many_arguments)]
pub async fn create_staged_dataset(
    pool: &PgPool,
    owner_id: &str,
    import_run_id: Uuid,
    version: i32,
    corpus_fingerprint: &str,
    manifest_key: &str,
    record_counts: &serde_json::Value,
    totals: &serde_json::Value,
) -> Result<Uuid, BxWealthError> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO bx_staged_datasets
              (owner_id, import_run_id, version, status, corpus_fingerprint,
               manifest_key, record_counts, totals)
           VALUES ($1, $2, $3, 'draft', $4, $5, $6, $7)
           RETURNING id"#,
    )
    .bind(owner_id)
    .bind(import_run_id)
    .bind(version)
    .bind(corpus_fingerprint)
    .bind(manifest_key)
    .bind(record_counts)
    .bind(totals)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Read one staged dataset.
pub async fn get_staged_dataset(pool: &PgPool, id: Uuid) -> Result<StagedDataset, BxWealthError> {
    sqlx::query_as::<_, StagedDataset>(
        r#"SELECT id, owner_id, import_run_id, version, status,
                  corpus_fingerprint, manifest_key, record_counts, totals,
                  approved_at, approved_by, created_at
           FROM bx_staged_datasets WHERE id = $1"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| BxWealthError::NotFound(format!("dataset {id}")))
}

/// Insert one staged document and return its id.
pub async fn insert_staged_document(
    pool: &PgPool,
    dataset_id: Uuid,
    input: &NewStagedDocument,
) -> Result<Uuid, BxWealthError> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO bx_staged_documents
              (dataset_id, document_key, report_key, original_filename,
               canonical_filename, original_relative_path, organized_relative_path,
               sha256, size_bytes, mime_type, document_family, document_date,
               period_start, period_end, tax_year, fund_id, jurisdiction, variant,
               rendition_group, parent_document_key, classification_confidence,
               extraction_status, page_count, status, reason)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                   $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25)
           RETURNING id"#,
    )
    .bind(dataset_id)
    .bind(&input.document_key)
    .bind(&input.report_key)
    .bind(&input.original_filename)
    .bind(&input.canonical_filename)
    .bind(&input.original_relative_path)
    .bind(&input.organized_relative_path)
    .bind(&input.sha256)
    .bind(input.size_bytes)
    .bind(&input.mime_type)
    .bind(&input.document_family)
    .bind(input.document_date)
    .bind(input.period_start)
    .bind(input.period_end)
    .bind(input.tax_year)
    .bind(input.fund_id)
    .bind(&input.jurisdiction)
    .bind(&input.variant)
    .bind(&input.rendition_group)
    .bind(&input.parent_document_key)
    .bind(input.classification_confidence)
    .bind(&input.extraction_status)
    .bind(input.page_count)
    .bind(&input.status)
    .bind(&input.reason)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Insert one staged record and return its id.
pub async fn insert_staged_record(
    pool: &PgPool,
    dataset_id: Uuid,
    input: &NewStagedRecord,
) -> Result<Uuid, BxWealthError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO bx_staged_records
              (dataset_id, record_type, natural_key, payload,
               source_document_key, source_page, status, reason)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (dataset_id, record_type, natural_key) DO NOTHING
           RETURNING id"#,
    )
    .bind(dataset_id)
    .bind(&input.record_type)
    .bind(&input.natural_key)
    .bind(&input.payload)
    .bind(&input.source_document_key)
    .bind(input.source_page)
    .bind(&input.status)
    .bind(&input.reason)
    .fetch_optional(pool)
    .await?;
    Ok(id.unwrap_or_default())
}

/// Record a per-document status in the import run journal.
pub async fn record_run_document(
    pool: &PgPool,
    run_id: Uuid,
    document_key: &str,
    status: &str,
    reason: Option<&str>,
    counts: &serde_json::Value,
) -> Result<(), BxWealthError> {
    sqlx::query(
        r#"INSERT INTO bx_import_run_documents
              (run_id, document_key, status, reason, counts)
           VALUES ($1, $2, $3, $4, $5)
           ON CONFLICT (run_id, document_key) DO UPDATE
           SET status = EXCLUDED.status, reason = EXCLUDED.reason,
               counts = EXCLUDED.counts"#,
    )
    .bind(run_id)
    .bind(document_key)
    .bind(status)
    .bind(reason)
    .bind(counts)
    .execute(pool)
    .await?;
    Ok(())
}

/// Insert one staging exception.
pub async fn insert_exception(
    pool: &PgPool,
    dataset_id: Uuid,
    document_key: Option<&str>,
    kind: &str,
    severity: &str,
    message: &str,
    details: &serde_json::Value,
) -> Result<Uuid, BxWealthError> {
    let id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO bx_exceptions
              (dataset_id, document_key, kind, severity, message, details, status)
           VALUES ($1, $2, $3, $4, $5, $6, 'open')
           RETURNING id"#,
    )
    .bind(dataset_id)
    .bind(document_key)
    .bind(kind)
    .bind(severity)
    .bind(message)
    .bind(details)
    .fetch_one(pool)
    .await?;
    Ok(id)
}

/// Mark a staged document as an exception with a reason.
pub async fn mark_document_exception(
    pool: &PgPool,
    dataset_id: Uuid,
    document_key: &str,
    reason: &str,
) -> Result<(), BxWealthError> {
    sqlx::query(
        r#"UPDATE bx_staged_documents
           SET status = 'exception', reason = $3, extraction_status = 'low_confidence'
           WHERE dataset_id = $1 AND document_key = $2"#,
    )
    .bind(dataset_id)
    .bind(document_key)
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(())
}

/// Persist the dataset's record counts and totals.
pub async fn update_dataset_summary(
    pool: &PgPool,
    dataset_id: Uuid,
    record_counts: &serde_json::Value,
    totals: &serde_json::Value,
) -> Result<(), BxWealthError> {
    sqlx::query("UPDATE bx_staged_datasets SET record_counts = $2, totals = $3 WHERE id = $1")
        .bind(dataset_id)
        .bind(record_counts)
        .bind(totals)
        .execute(pool)
        .await?;
    Ok(())
}

/// Insert one staged reconciliation.
pub async fn insert_staged_reconciliation(
    pool: &PgPool,
    dataset_id: Uuid,
    input: &NewStagedReconciliation,
) -> Result<(), BxWealthError> {
    sqlx::query(
        r#"INSERT INTO bx_staged_reconciliations
              (dataset_id, subject_type, subject_key, expected, actual,
               difference, tolerance, status, source_document_key,
               source_page, details)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"#,
    )
    .bind(dataset_id)
    .bind(&input.subject_type)
    .bind(&input.subject_key)
    .bind(input.expected)
    .bind(input.actual)
    .bind(input.difference)
    .bind(input.tolerance)
    .bind(&input.status)
    .bind(&input.source_document_key)
    .bind(input.source_page)
    .bind(&input.details)
    .execute(pool)
    .await?;
    Ok(())
}

/// Record one review decision.
pub async fn insert_review_decision(
    pool: &PgPool,
    dataset_id: Uuid,
    input: &NewReviewDecision,
) -> Result<(), BxWealthError> {
    let natural_key = format!(
        "review-decision:{dataset_id}:{}:{}",
        input.subject_type, input.subject_key
    );
    sqlx::query(
        r#"INSERT INTO bx_review_decisions
              (dataset_id, subject_type, subject_key, decision, reason,
               decided_by, decided_at, natural_key)
           VALUES ($1, $2, $3, $4, $5, $6, NOW(), $7)
           ON CONFLICT (dataset_id, subject_type, subject_key)
           DO UPDATE SET decision = EXCLUDED.decision, reason = EXCLUDED.reason,
                         decided_by = EXCLUDED.decided_by,
                         decided_at = EXCLUDED.decided_at,
                         natural_key = EXCLUDED.natural_key"#,
    )
    .bind(dataset_id)
    .bind(&input.subject_type)
    .bind(&input.subject_key)
    .bind(&input.decision)
    .bind(&input.reason)
    .bind(&input.decided_by)
    .bind(natural_key)
    .execute(pool)
    .await?;
    Ok(())
}

/// List staged documents for a dataset.
pub async fn list_staged_documents(
    pool: &PgPool,
    dataset_id: Uuid,
) -> Result<Vec<StagedDocument>, BxWealthError> {
    let rows = sqlx::query_as::<_, StagedDocument>(
        r#"SELECT id, dataset_id, document_key, report_key, original_filename,
                  canonical_filename, original_relative_path, organized_relative_path,
                  sha256, size_bytes, mime_type, document_family, document_date,
                  period_start, period_end, tax_year, fund_id, jurisdiction, variant,
                  rendition_group, parent_document_key, classification_confidence,
                  extraction_status, page_count, status, reason
           FROM bx_staged_documents WHERE dataset_id = $1
           ORDER BY document_date NULLS LAST, canonical_filename"#,
    )
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// List documents that should be emitted into the final seed package.
pub async fn list_seed_documents(
    pool: &PgPool,
    dataset_id: Uuid,
) -> Result<Vec<StagedDocument>, BxWealthError> {
    let rows = sqlx::query_as::<_, StagedDocument>(
        r#"SELECT id, dataset_id, document_key, report_key, original_filename,
                  canonical_filename, original_relative_path, organized_relative_path,
                  sha256, size_bytes, mime_type, document_family, document_date,
                  period_start, period_end, tax_year, fund_id, jurisdiction, variant,
                  rendition_group, parent_document_key, classification_confidence,
                  extraction_status, page_count, status, reason
           FROM bx_staged_documents
           WHERE dataset_id = $1 AND status NOT IN ('excluded', 'deferred')
           ORDER BY document_date NULLS LAST, canonical_filename"#,
    )
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// List records that should be emitted into the final seed package.
pub async fn list_seed_records(
    pool: &PgPool,
    dataset_id: Uuid,
) -> Result<Vec<StagedRecord>, BxWealthError> {
    let rows = sqlx::query_as::<_, StagedRecord>(
        r#"SELECT id, dataset_id, record_type, natural_key, payload,
                  source_document_key, source_page, status, reason, created_at
           FROM bx_staged_records
           WHERE dataset_id = $1 AND status NOT IN ('excluded', 'deferred')
           ORDER BY record_type, natural_key"#,
    )
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// List staged records for a dataset.
pub async fn list_staged_records(
    pool: &PgPool,
    dataset_id: Uuid,
) -> Result<Vec<StagedRecord>, BxWealthError> {
    let rows = sqlx::query_as::<_, StagedRecord>(
        r#"SELECT id, dataset_id, record_type, natural_key, payload,
                  source_document_key, source_page, status, reason, created_at
           FROM bx_staged_records WHERE dataset_id = $1
           ORDER BY record_type, natural_key"#,
    )
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// List staged datasets for an owner, optionally filtered by status.
pub async fn list_staged_datasets(
    pool: &PgPool,
    owner_id: &str,
    status: Option<&str>,
) -> Result<Vec<StagedDataset>, BxWealthError> {
    let rows = sqlx::query_as::<_, StagedDataset>(
        r#"SELECT id, owner_id, import_run_id, version, status,
                  corpus_fingerprint, manifest_key, record_counts, totals,
                  approved_at, approved_by, created_at
           FROM bx_staged_datasets
           WHERE owner_id = $1 AND ($2::text IS NULL OR status = $2)
           ORDER BY version DESC"#,
    )
    .bind(owner_id)
    .bind(status)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Set a dataset to discarded when it is still a draft.
pub async fn discard_dataset(pool: &PgPool, id: Uuid) -> Result<(), BxWealthError> {
    sqlx::query(
        "UPDATE bx_staged_datasets SET status = 'discarded' WHERE id = $1 AND status = 'draft'",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Mark a draft dataset approved.
pub async fn approve_dataset(
    pool: &PgPool,
    id: Uuid,
    approved_by: &str,
    expected_version: Option<i32>,
) -> Result<(), BxWealthError> {
    approve_dataset_with_overrides(pool, id, approved_by, expected_version, &[]).await
}

/// Mark a draft dataset approved, allowing explicitly listed exception keys.
pub async fn approve_dataset_with_overrides(
    pool: &PgPool,
    id: Uuid,
    approved_by: &str,
    expected_version: Option<i32>,
    overrides: &[String],
) -> Result<(), BxWealthError> {
    let dataset = get_staged_dataset(pool, id).await?;
    if dataset.status != "draft" {
        return Err(BxWealthError::Conflict(format!(
            "dataset {id} is not a draft"
        )));
    }
    if let Some(expected) = expected_version
        && dataset.version != expected
    {
        return Err(BxWealthError::Conflict(format!(
            "dataset {id} is now version {}; expected version {expected}",
            dataset.version
        )));
    }
    let exceptions: Vec<String> = sqlx::query_scalar(
        "SELECT natural_key FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'reconciliation'
           AND payload->>'status' = 'exception'
         ORDER BY natural_key",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let unresolved: Vec<&String> = exceptions
        .iter()
        .filter(|key| !overrides.iter().any(|override_key| override_key == *key))
        .collect();
    let blocking_exceptions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM bx_exceptions
         WHERE dataset_id = $1 AND status = 'open' AND severity = 'blocking'",
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    if !unresolved.is_empty() || blocking_exceptions > 0 {
        return Err(BxWealthError::ReconciliationFailed(format!(
            "{} reconciliation and {} blocking exception(s) remain",
            unresolved.len(),
            blocking_exceptions
        )));
    }
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"UPDATE bx_staged_datasets
           SET status = 'superseded'
           WHERE owner_id = $1 AND status = 'approved' AND id <> $2"#,
    )
    .bind(&dataset.owner_id)
    .bind(dataset.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"INSERT INTO bx_approved_datasets
              (id, owner_id, version, corpus_fingerprint, record_counts,
               totals, source_run_id, approved_at, approved_by)
           VALUES ($1, $2, $3, $4, $5, $6, $7, NOW(), $8)
           ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(dataset.id)
    .bind(&dataset.owner_id)
    .bind(dataset.version)
    .bind(&dataset.corpus_fingerprint)
    .bind(&dataset.record_counts)
    .bind(&dataset.totals)
    .bind(dataset.import_run_id)
    .bind(approved_by)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE bx_staged_datasets
           SET status = 'approved', approved_at = NOW(), approved_by = $2
           WHERE id = $1 AND status = 'draft'"#,
    )
    .bind(id)
    .bind(approved_by)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Err(error) =
        crate::documents::jobs::enqueue_bx_dataset(pool, &dataset.owner_id, id).await
    {
        tracing::warn!(%error, dataset_id = %id, "could not enqueue approved BX documents for indexing");
    }
    Ok(())
}
