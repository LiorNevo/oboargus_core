//! Tax archive ingestion, OCR confirmation, normalization, and baseline queries.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::imports::adapter::AdapterDescriptor;
use crate::imports::error::ImportError;
use crate::imports::storage::{StorageConfig, store_upload};
use crate::tax::audit::append_audit_event;
use crate::tax::error::{TaxError, TaxResult};
use crate::tax::extract::{
    ExtractOutcome, K1AllocationDraft, extract_outcome, extract_outcome_with_family,
    spreadsheet_sheets,
};
use crate::tax::model::{
    DocumentClassification, ExtractedValue, TaxDocument, TaxExtractedField, TaxHousehold,
    TaxIngestJob, mask_identifier, masked_profile,
};
use crate::tax::ocr::{OcrEngine, OcrOutput};
use crate::tax::rules::rule_version;

/// Adapter descriptor for tax archive ingestion.
pub fn tax_archive_descriptor() -> AdapterDescriptor {
    crate::imports::adapters::tax_archive::descriptor()
}

/// Runtime dependencies for tax archive ingestion.
#[derive(Clone)]
pub struct TaxRuntime {
    pub storage: StorageConfig,
    pub ocr: Arc<dyn OcrEngine>,
}

/// Find or create the owner's default household.
pub async fn ensure_household(pool: &PgPool, owner_id: &str) -> TaxResult<TaxHousehold> {
    if let Some(existing) = sqlx::query_as::<_, TaxHousehold>(
        "SELECT id, owner_id, display_name, country_code, state_code, filing_status,
                taxpayer_profile, created_at, updated_at
         FROM tax_households WHERE owner_id = $1 ORDER BY created_at LIMIT 1",
    )
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    {
        return Ok(existing);
    }
    let id = Uuid::new_v4();
    let profile = masked_profile();
    let row = sqlx::query_as::<_, TaxHousehold>(
        r#"INSERT INTO tax_households
              (id, owner_id, display_name, country_code, state_code, filing_status,
               taxpayer_profile, created_at, updated_at)
           VALUES ($1, $2, 'Nevo Household', 'US', 'NY', 'mfj', $3, NOW(), NOW())
           RETURNING id, owner_id, display_name, country_code, state_code, filing_status,
                     taxpayer_profile, created_at, updated_at"#,
    )
    .bind(id)
    .bind(owner_id)
    .bind(profile)
    .fetch_one(pool)
    .await?;
    Ok(row)
}

/// Supported archive extensions.
fn is_supported_extension(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_lowercase();
    matches!(
        ext.as_str(),
        "pdf" | "xlsx" | "xls" | "csv" | "txt" | "png" | "jpg" | "jpeg" | "tif" | "tiff"
    )
}

fn collect_files(folder: &Path, out: &mut Vec<PathBuf>, limit: usize) -> TaxResult<()> {
    if !folder.exists() {
        return Err(TaxError::Validation(
            "archive folder does not exist".to_string(),
        ));
    }
    if !folder.is_dir() {
        return Err(TaxError::Validation(
            "archive path is not a directory".to_string(),
        ));
    }
    let mut stack = vec![folder.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if out.len() >= limit {
            break;
        }
        let entries = std::fs::read_dir(&dir)?;
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default();
                if name.eq_ignore_ascii_case("node_modules") || name.starts_with('.') {
                    continue;
                }
                stack.push(path);
            } else if is_supported_extension(&path) {
                out.push(path);
                if out.len() >= limit {
                    break;
                }
            }
        }
    }
    out.sort_by(|a, b| {
        let rank = |path: &Path| {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_lowercase();
            if name.contains("round2")
                || name.contains("round 2")
                || name.contains("corrected")
                || name.contains("amended")
                || name.contains("revised")
            {
                1u8
            } else {
                0u8
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| a.cmp(b))
    });
    Ok(())
}

fn read_pdf_text(bytes: &[u8]) -> Option<String> {
    crate::bx_wealth::extract::pdf::extract_pdf_bytes("tax-document.pdf", bytes)
        .ok()
        .map(|document| {
            document
                .pages
                .into_iter()
                .map(|page| page.text)
                .collect::<Vec<_>>()
                .join("\n")
        })
}

fn run_ocr(ocr: &dyn OcrEngine, bytes: &[u8], mime: &str) -> Result<OcrOutput, String> {
    if !ocr.is_available() {
        return Err("OCR engine is not configured".to_string());
    }
    ocr.recognize(bytes, mime)
        .map_err(|error| error.to_string())
}

fn version_from_filename(filename: &str) -> Option<&'static str> {
    let lower = filename.to_lowercase();
    if lower.contains("corrected") || lower.contains("amended") {
        Some("corrected")
    } else if lower.contains("round2") || lower.contains("round 2") {
        Some("round2")
    } else if lower.contains("round1") || lower.contains("round 1") {
        Some("round1")
    } else if lower.contains("revision") || lower.contains("revised") {
        Some("revised")
    } else {
        None
    }
}

/// Ingest all supported files in a folder for an owner.
pub async fn ingest_folder(
    pool: &PgPool,
    owner_id: &str,
    runtime: &TaxRuntime,
    actor_id: &str,
    folder: &str,
    tax_years: &[i32],
    include_out_of_scope_catalog: bool,
) -> TaxResult<Value> {
    if !runtime.storage.is_configured() {
        return Err(TaxError::Encryption(
            "archive ingestion requires encrypted import storage".to_string(),
        ));
    }
    let household = ensure_household(pool, owner_id).await?;
    let folder_path = Path::new(folder);
    let mut files = Vec::new();
    collect_files(folder_path, &mut files, 500)?;
    let session = crate::imports::session::create_session(pool, owner_id, "watched_folder", None)
        .await
        .map_err(map_import_error)?;
    crate::imports::adapter::register_descriptor(pool, &tax_archive_descriptor())
        .await
        .map_err(map_import_error)?;

    let mut counts = IngestCounts::default();
    for path in files {
        counts.discovered += 1;
        let filename = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("document")
            .to_string();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                counts.failed += 1;
                continue;
            }
        };
        if bytes.is_empty() {
            counts.failed += 1;
            continue;
        }
        let sha = hex::encode(Sha256::digest(&bytes));
        let existing: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM tax_documents WHERE owner_id = $1 AND content_sha256 = $2",
        )
        .bind(owner_id)
        .bind(&sha)
        .fetch_optional(pool)
        .await?;
        if existing.is_some() {
            counts.skipped += 1;
            continue;
        }
        let mime = match crate::imports::detect::validated_mime(&filename, &bytes) {
            Ok(mime) => mime,
            Err(error) => {
                tracing::warn!(%error, %filename, "tax archive file validation failed");
                counts.failed += 1;
                continue;
            }
        };
        let (text, sheets, ocr_unavailable, ocr_error) = match mime {
            m if m.starts_with("image/") => match run_ocr(runtime.ocr.as_ref(), &bytes, m) {
                Ok(output) => {
                    let text = output.text;
                    (text, Vec::new(), false, None)
                }
                Err(error) => (String::new(), Vec::new(), true, Some(error)),
            },
            "application/pdf" => (
                read_pdf_text(&bytes).unwrap_or_default(),
                Vec::new(),
                false,
                None,
            ),
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.ms-excel" => {
                let sheets = spreadsheet_sheets(&bytes);
                let text = sheets
                    .iter()
                    .flat_map(|sheet| sheet.rows.iter().map(|row| row.join(" | ")))
                    .collect::<Vec<_>>()
                    .join("\n");
                (text, sheets, false, None)
            }
            _ => (
                String::from_utf8_lossy(&bytes).into_owned(),
                Vec::new(),
                false,
                None,
            ),
        };

        // Skip out-of-scope documents outside the selected year range if not cataloguing them.
        let mut outcome = extract_outcome(
            &filename,
            &text,
            &sheets,
            mime,
            if mime.starts_with("image/") {
                Some("ocr")
            } else {
                None
            },
        );
        if let Some(year) = outcome.classification.tax_year
            && !tax_years.is_empty()
            && !tax_years.contains(&year)
        {
            if include_out_of_scope_catalog {
                outcome.classification.document_family = "out_of_scope".to_string();
                outcome.classification.is_out_of_scope = true;
                outcome.fields.clear();
                outcome.k1_allocations.clear();
            } else {
                counts.skipped += 1;
                continue;
            }
        }
        if ocr_unavailable {
            outcome.classification.extraction_method = "ocr".to_string();
            outcome.classification.extraction_status = "manual_entry_required".to_string();
            outcome.fields.clear();
        }

        let stored = match store_upload(
            pool,
            &runtime.storage,
            owner_id,
            session.id,
            &filename,
            Some(mime),
            &bytes,
        )
        .await
        {
            Ok(stored) => stored,
            Err(error) => {
                tracing::warn!(%error, %filename, "tax archive store_upload failed");
                counts.failed += 1;
                continue;
            }
        };
        if stored.status == "duplicate" && stored.duplicate_of.is_some() {
            // Duplicate in same session; skip unless not yet in tax_documents.
            counts.skipped += 1;
            continue;
        }
        let version_label = version_from_filename(&filename);
        let supersedes = find_supersedes_document(
            pool,
            owner_id,
            household.id,
            &outcome.classification,
            version_label,
            &filename,
        )
        .await?;
        match persist_extracted_document(
            pool,
            owner_id,
            &household,
            stored.file_id,
            &path,
            &outcome,
            supersedes,
            version_label,
            None,
            actor_id,
        )
        .await
        {
            Ok(_) => {
                match outcome.classification.extraction_status.as_str() {
                    "manual_entry_required" => counts.manual_entry_required += 1,
                    "needs_review" => counts.needs_review += 1,
                    "ocr_extracted" => counts.ocr_extracted += 1,
                    _ => counts.extracted += 1,
                }
                if let Some(error) = ocr_error {
                    tracing::warn!(%error, %filename, "OCR unavailable during tax archive ingestion");
                }
            }
            Err(error) => {
                tracing::warn!(%error, %filename, "tax extracted document persistence failed");
                counts.failed += 1;
            }
        }
    }
    complete_tax_import_session(pool, owner_id, session.id).await?;
    let _ = crate::tax::validate::reconcile_baselines(pool, owner_id).await;
    let value = counts.to_json();
    append_audit_event(
        pool,
        owner_id,
        Some(household.id),
        actor_id,
        "archive_ingested",
        "document",
        None,
        "Tax archive ingested",
        value.clone(),
    )
    .await?;
    Ok(value)
}

async fn complete_tax_import_session(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> TaxResult<()> {
    sqlx::query(
        "UPDATE import_sessions
         SET status = 'complete', phase = 'committed', ended_at = NOW()
         WHERE id = $1 AND owner_id = $2",
    )
    .bind(session_id)
    .bind(owner_id)
    .execute(pool)
    .await?;
    if let Err(error) =
        crate::documents::jobs::enqueue_import_session(pool, owner_id, session_id).await
    {
        tracing::warn!(%error, %session_id, "could not enqueue tax documents for RAG indexing");
    }
    Ok(())
}

#[derive(Default)]
struct IngestCounts {
    discovered: usize,
    extracted: usize,
    ocr_extracted: usize,
    needs_review: usize,
    manual_entry_required: usize,
    failed: usize,
    skipped: usize,
}

impl IngestCounts {
    fn to_json(&self) -> Value {
        json!({
            "discovered": self.discovered,
            "extracted": self.extracted,
            "ocr_extracted": self.ocr_extracted,
            "needs_review": self.needs_review,
            "manual_entry_required": self.manual_entry_required,
            "failed": self.failed,
            "skipped": self.skipped,
        })
    }
}

/// Upload one pay slip for a household member and extract its fields.
///
/// The file is stored through the existing age-encrypted import storage; text
/// fields normalize immediately, while OCR fields require owner confirmation.
pub async fn upload_pay_slip(
    pool: &PgPool,
    owner_id: &str,
    runtime: &TaxRuntime,
    actor_id: &str,
    member_key: &str,
    filename: &str,
    bytes: &[u8],
) -> TaxResult<(Value, bool)> {
    if !runtime.storage.is_configured() {
        return Err(TaxError::Encryption(
            "pay slip upload requires encrypted import storage".to_string(),
        ));
    }
    let safe_filename = Path::new(filename.trim())
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("pay-slip")
        .to_string();
    if bytes.is_empty() {
        return Err(TaxError::Validation("pay slip file is empty".to_string()));
    }
    let household = ensure_household(pool, owner_id).await?;
    let member = crate::tax::members::member_by_key(&household.taxpayer_profile, member_key)
        .ok_or_else(|| {
            TaxError::Validation(format!("unknown household member: {}", member_key.trim()))
        })?;
    let mime =
        crate::imports::detect::validated_mime(&safe_filename, bytes).map_err(map_import_error)?;
    if !runtime
        .storage
        .allowed_mime_types
        .iter()
        .any(|allowed| allowed == mime)
    {
        return Err(TaxError::Validation(format!(
            "file type {mime} is not allowed for pay slip uploads"
        )));
    }
    let sha = hex::encode(Sha256::digest(bytes));
    if let Some(existing) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM tax_documents WHERE owner_id = $1 AND content_sha256 = $2",
    )
    .bind(owner_id)
    .bind(&sha)
    .fetch_optional(pool)
    .await?
    {
        return Ok((
            document_detail_response(pool, owner_id, existing).await?,
            false,
        ));
    }
    let (text, ocr_unavailable) = if mime.starts_with("image/") {
        match run_ocr(runtime.ocr.as_ref(), bytes, mime) {
            Ok(output) => (output.text, false),
            Err(error) => {
                tracing::warn!(%error, %safe_filename, "OCR unavailable during pay slip upload");
                (String::new(), true)
            }
        }
    } else if mime == "application/pdf" {
        (read_pdf_text(bytes).unwrap_or_default(), false)
    } else {
        (String::from_utf8_lossy(bytes).into_owned(), false)
    };
    let mut outcome = extract_outcome_with_family(
        &safe_filename,
        &text,
        &[],
        mime,
        mime.starts_with("image/").then_some("ocr"),
        Some("pay_slip"),
    );
    if ocr_unavailable {
        outcome.classification.extraction_method = "ocr".to_string();
        outcome.classification.extraction_status = "manual_entry_required".to_string();
        outcome.fields.clear();
    }
    let tax_year = outcome.classification.tax_year.ok_or_else(|| {
        TaxError::Validation(
            "pay slip must include a pay date, pay period, or tax year".to_string(),
        )
    })?;
    if !(2000..=2100).contains(&tax_year) {
        return Err(TaxError::Validation(
            "tax year outside 2000-2100".to_string(),
        ));
    }
    let session =
        crate::imports::session::create_session(pool, owner_id, "upload", Some("tax_archive"))
            .await
            .map_err(map_import_error)?;
    let stored = store_upload(
        pool,
        &runtime.storage,
        owner_id,
        session.id,
        &safe_filename,
        Some(mime),
        bytes,
    )
    .await
    .map_err(map_import_error)?;
    let doc_id = persist_extracted_document(
        pool,
        owner_id,
        &household,
        stored.file_id,
        Path::new(&safe_filename),
        &outcome,
        None,
        None,
        Some((&member.key, &member.name)),
        actor_id,
    )
    .await?;
    complete_tax_import_session(pool, owner_id, session.id).await?;
    append_audit_event(
        pool,
        owner_id,
        Some(household.id),
        actor_id,
        "pay_slip_uploaded",
        "document",
        Some(doc_id),
        "Pay slip uploaded",
        json!({
            "member_key": member.key,
            "document_family": "pay_slip",
            "tax_year": tax_year,
        }),
    )
    .await?;
    let detail = document_detail_response(pool, owner_id, doc_id).await?;
    Ok((detail, true))
}

async fn find_supersedes_document(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    classification: &DocumentClassification,
    version_label: Option<&str>,
    filename: &str,
) -> TaxResult<Option<Uuid>> {
    let Some(version_label) = version_label else {
        return Ok(None);
    };
    if matches!(version_label, "round1") {
        return Ok(None);
    }
    let Some(year) = classification.tax_year else {
        return Ok(None);
    };
    let lower = filename.to_lowercase();
    let prior_label = if lower.contains("round2") || lower.contains("round 2") {
        "round1"
    } else {
        "original"
    };
    let prior: Option<Uuid> = if lower.contains("round2") || lower.contains("round 2") {
        sqlx::query_scalar(
            "SELECT id FROM tax_documents
             WHERE owner_id = $1 AND household_id = $2 AND tax_year = $3
               AND document_family = $4 AND (version_label = $5 OR version_label IS NULL)
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(owner_id)
        .bind(household_id)
        .bind(year)
        .bind(&classification.document_family)
        .bind(prior_label)
        .fetch_optional(pool)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT id FROM tax_documents
             WHERE owner_id = $1 AND household_id = $2 AND tax_year = $3
               AND document_family = $4 AND (version_label IS NULL OR version_label = 'original')
               AND id NOT IN (SELECT supersedes_document_id FROM tax_documents WHERE supersedes_document_id IS NOT NULL)
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(owner_id)
        .bind(household_id)
        .bind(year)
        .bind(&classification.document_family)
        .fetch_optional(pool)
        .await?
    };
    Ok(prior)
}

#[allow(clippy::too_many_arguments)]
async fn persist_extracted_document(
    pool: &PgPool,
    owner_id: &str,
    household: &TaxHousehold,
    import_file_id: Uuid,
    path: &Path,
    outcome: &ExtractOutcome,
    supersedes_document_id: Option<Uuid>,
    version_label: Option<&str>,
    member: Option<(&str, &str)>,
    actor_id: &str,
) -> TaxResult<Uuid> {
    let (session_id, sha): (Uuid, String) = sqlx::query_as(
        "SELECT session_id, sha256 FROM import_files WHERE id = $1 AND owner_id = $2",
    )
    .bind(import_file_id)
    .bind(owner_id)
    .fetch_one(pool)
    .await?;
    let doc_id = Uuid::new_v4();
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("document")
        .to_string();
    let relative = path.to_string_lossy().to_string();
    let cls = &outcome.classification;
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO tax_documents
              (id, owner_id, household_id, import_file_id, content_sha256, tax_year, jurisdiction,
               document_family, document_subtype, issuer_name, issuer_id_masked, original_filename,
               original_relative_path, page_count, extraction_method, extraction_status,
               extraction_confidence, ocr_metadata, supersedes_document_id, version_label,
               is_out_of_scope, pay_slip_member_key, pay_slip_member_name, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,NOW(),NOW())"#,
    )
    .bind(doc_id)
    .bind(owner_id)
    .bind(household.id)
    .bind(import_file_id)
    .bind(&sha)
    .bind(cls.tax_year)
    .bind(&cls.jurisdiction)
    .bind(&cls.document_family)
    .bind(&cls.document_subtype)
    .bind(&cls.issuer_name)
    .bind(&cls.issuer_id_masked)
    .bind(&filename)
    .bind(&relative)
    .bind(None::<i32>)
    .bind(&cls.extraction_method)
    .bind(&cls.extraction_status)
    .bind(Some(Decimal::new(95, 2)))
    .bind(json!({
        "engine": if cls.extraction_method == "ocr" { "configured" } else { "text" },
        "pages": 1
    }))
    .bind(supersedes_document_id)
    .bind(version_label)
    .bind(cls.is_out_of_scope)
    .bind(member.map(|(key, _)| key))
    .bind(member.map(|(_, name)| name))
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"INSERT INTO import_documents
              (id, session_id, file_id, document_family, document_date, period_start, period_end,
               tax_year, fund_code, jurisdiction, extraction_status, page_count, status)
           VALUES ($1,$2,$3,$4,NULL,NULL,NULL,$5,NULL,$6,'parsed',NULL,'approved')"#,
    )
    .bind(Uuid::new_v4())
    .bind(session_id)
    .bind(import_file_id)
    .bind(&cls.document_family)
    .bind(cls.tax_year)
    .bind(&cls.jurisdiction)
    .execute(&mut *tx)
    .await?;

    for field in &outcome.fields {
        insert_field_tx(&mut tx, owner_id, doc_id, field).await?;
    }
    if let Some(year) = cls.tax_year {
        for allocation in &outcome.k1_allocations {
            insert_k1_allocation_tx(&mut tx, owner_id, household.id, doc_id, year, allocation)
                .await?;
        }
    }
    tx.commit().await?;

    let document = get_document_row(pool, owner_id, doc_id).await?;
    if !document.is_out_of_scope {
        normalize_document(pool, owner_id, household.id, &document, &outcome.fields).await?;
        if document.document_family == "filed_return" {
            ensure_baseline_version(
                pool,
                owner_id,
                household.id,
                &document,
                &outcome.fields,
                actor_id,
            )
            .await?;
        }
        refresh_document_status(pool, owner_id, doc_id).await?;
    }
    append_audit_event(
        pool,
        owner_id,
        Some(household.id),
        actor_id,
        "document_ingested",
        "document",
        Some(doc_id),
        "Tax document ingested",
        json!({
            "document_family": document.document_family,
            "tax_year": document.tax_year,
            "extraction_status": document.extraction_status,
        }),
    )
    .await?;
    Ok(doc_id)
}

async fn insert_field_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner_id: &str,
    doc_id: Uuid,
    field: &ExtractedValue,
) -> TaxResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO tax_extracted_fields
              (id, owner_id, document_id, field_key, field_label, occurrence, extracted_value,
               amount, value_date, status, extraction_method, requires_confirmation, confidence,
               source_page, source_cell, source_region, source_snippet, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,'extracted',$10,$11,$12,$13,$14,$15,$16,NOW(),NOW())"#,
    )
    .bind(id)
    .bind(owner_id)
    .bind(doc_id)
    .bind(&field.field_key)
    .bind(&field.field_label)
    .bind(field.occurrence)
    .bind(&field.value)
    .bind(field.amount)
    .bind(field.value_date)
    .bind(&field.extraction_method)
    .bind(field.requires_confirmation)
    .bind(field.confidence)
    .bind(field.source_page)
    .bind(&field.source_cell)
    .bind(&field.source_region)
    .bind(&field.source_snippet)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

async fn insert_k1_allocation_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner_id: &str,
    household_id: Uuid,
    doc_id: Uuid,
    tax_year: i32,
    allocation: &K1AllocationDraft,
) -> TaxResult<()> {
    sqlx::query(
        r#"INSERT INTO tax_k1_allocations
              (id, owner_id, household_id, document_id, tax_year, entity_name, entity_ein_masked,
               fund_code, box_code, line_description, country_code, passive_classification,
               amount, text_value, source_page, source_cell, created_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(household_id)
    .bind(doc_id)
    .bind(tax_year)
    .bind(&allocation.entity_name)
    .bind(&allocation.entity_ein_masked)
    .bind(&allocation.fund_code)
    .bind(&allocation.box_code)
    .bind(&allocation.line_description)
    .bind(&allocation.country_code)
    .bind(&allocation.passive_classification)
    .bind(allocation.amount)
    .bind(&allocation.text_value)
    .bind(allocation.source_page)
    .bind(&allocation.source_cell)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Normalize extracted fields and K-1 allocations into tax_income_items/tax_payments.
pub async fn normalize_document(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    document: &TaxDocument,
    fields: &[ExtractedValue],
) -> TaxResult<()> {
    let Some(tax_year) = document.tax_year else {
        return Ok(());
    };
    let filtered: Vec<&ExtractedValue> = fields
        .iter()
        .filter(|field| !field.requires_confirmation)
        .collect();
    // Delete prior normalized items from this document only.
    sqlx::query("DELETE FROM tax_income_items WHERE owner_id = $1 AND source_document_id = $2")
        .bind(owner_id)
        .bind(document.id)
        .execute(pool)
        .await?;
    sqlx::query("DELETE FROM tax_payments WHERE owner_id = $1 AND source_document_id = $2")
        .bind(owner_id)
        .bind(document.id)
        .execute(pool)
        .await?;

    if document.document_family == "filed_return" {
        return Ok(());
    }
    for field in filtered {
        let Some(amount) = field.amount else { continue };
        if let Some((category, jurisdiction)) = income_category_from_field(&field.field_key) {
            insert_income_item(
                pool,
                owner_id,
                household_id,
                tax_year,
                jurisdiction,
                category,
                document
                    .issuer_name
                    .clone()
                    .unwrap_or_else(|| document.original_filename.clone()),
                amount,
                document.id,
                None,
                &document.original_filename,
            )
            .await?;
        }
        if let Some((payment_type, jurisdiction)) = payment_from_field(&field.field_key) {
            insert_payment(
                pool,
                owner_id,
                household_id,
                tax_year,
                jurisdiction,
                payment_type,
                document
                    .issuer_name
                    .clone()
                    .unwrap_or_else(|| document.original_filename.clone()),
                amount,
                None,
                None,
                document.id,
                None,
            )
            .await?;
        }
    }
    if document.document_family == "k1" || document.document_family == "k1_summary" {
        let allocations = load_k1_allocations(pool, owner_id, document.id).await?;
        for allocation in allocations {
            let Some(amount) = allocation.amount else {
                continue;
            };
            let Some(category) = k1_box_category(&allocation.box_code) else {
                continue;
            };
            insert_income_item(
                pool,
                owner_id,
                household_id,
                tax_year,
                "federal",
                category,
                allocation.entity_name.clone(),
                amount,
                document.id,
                None,
                &document.original_filename,
            )
            .await?;
        }
    }
    if document.document_family == "payment_confirmation"
        && let Some(field) = fields.iter().find(|f| f.field_key == "payment.amount")
        && let Some(amount) = field.amount
    {
        insert_payment(
            pool,
            owner_id,
            household_id,
            tax_year,
            "federal",
            "extension",
            "IRS payment confirmation".to_string(),
            amount,
            field.value_date,
            None,
            document.id,
            Some(&document.original_filename),
        )
        .await?;
    }
    Ok(())
}

fn income_category_from_field(key: &str) -> Option<(&'static str, &'static str)> {
    match key {
        "w2.box1_wages" => Some(("wages", "federal")),
        "w2.box16_state_wages" => Some(("wages", "NY")),
        "1099.interest" => Some(("interest", "federal")),
        "1099.ordinary_dividends" => Some(("ordinary_dividends", "federal")),
        "1099.qualified_dividends" => Some(("qualified_dividends", "federal")),
        "1099.capital_gains" => Some(("long_term_capital_gain", "federal")),
        "1099.foreign_tax" => Some(("foreign_tax", "federal")),
        "pay_slip.gross_pay" => Some(("wages", "federal")),
        _ => None,
    }
}

fn payment_from_field(key: &str) -> Option<(&'static str, &'static str)> {
    match key {
        "w2.box2_federal_withheld" => Some(("withholding", "federal")),
        "w2.box17_state_withheld" => Some(("withholding", "NY")),
        "1099.federal_withheld" => Some(("withholding", "federal")),
        "1099.state_withheld" => Some(("withholding", "NY")),
        "pay_slip.federal_withholding" => Some(("withholding", "federal")),
        "pay_slip.state_withholding" => Some(("withholding", "NY")),
        _ => None,
    }
}

fn k1_box_category(box_code: &str) -> Option<&'static str> {
    match box_code.to_uppercase().as_str() {
        "1" => Some("partnership_ordinary"),
        "2" => Some("partnership_rental"),
        "5" => Some("interest"),
        "6A" => Some("ordinary_dividends"),
        "6B" => Some("qualified_dividends"),
        "9A" => Some("long_term_capital_gain"),
        "13H" => Some("investment_interest"),
        "16L" => Some("foreign_tax"),
        "20A" => Some("partnership_other"),
        _ => Some("partnership_other"),
    }
}

#[allow(clippy::too_many_arguments)]
async fn insert_income_item(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    tax_year: i32,
    jurisdiction: &str,
    category: &str,
    payer_or_entity: String,
    amount: Decimal,
    document_id: Uuid,
    field_id: Option<Uuid>,
    filename: &str,
) -> TaxResult<()> {
    sqlx::query(
        r#"INSERT INTO tax_income_items
              (id, owner_id, household_id, tax_year, jurisdiction, category, payer_or_entity,
               amount, currency, occurrence, source_document_id, source_field_id, source_kind,
               status, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,'USD',$9,$10,$11,'extracted','active',NOW(),NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(category)
    .bind(payer_or_entity.chars().take(160).collect::<String>())
    .bind(amount)
    .bind(0i32)
    .bind(document_id)
    .bind(field_id)
    .execute(pool)
    .await?;
    let _ = filename;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn insert_payment(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    tax_year: i32,
    jurisdiction: &str,
    payment_type: &str,
    payer_or_source: String,
    amount: Decimal,
    paid_date: Option<chrono::NaiveDate>,
    quarter: Option<i16>,
    document_id: Uuid,
    _reference: Option<&str>,
) -> TaxResult<()> {
    sqlx::query(
        r#"INSERT INTO tax_payments
              (id, owner_id, household_id, tax_year, jurisdiction, payment_type, payer_or_source,
               amount, paid_date, quarter, source_document_id, status, created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,'active',NOW(),NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(payment_type)
    .bind(payer_or_source.chars().take(160).collect::<String>())
    .bind(amount.max(Decimal::ZERO))
    .bind(paid_date)
    .bind(quarter)
    .bind(document_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn load_k1_allocations(
    pool: &PgPool,
    owner_id: &str,
    document_id: Uuid,
) -> TaxResult<Vec<crate::tax::model::TaxK1Allocation>> {
    let rows = sqlx::query_as::<_, crate::tax::model::TaxK1Allocation>(
        r#"SELECT id, owner_id, household_id, document_id, tax_year, entity_name, entity_ein_masked,
                  fund_code, box_code, line_description, country_code, passive_classification,
                  amount, text_value, source_page, source_cell, created_at
           FROM tax_k1_allocations
           WHERE owner_id = $1 AND document_id = $2
           ORDER BY entity_name, box_code"#,
    )
    .bind(owner_id)
    .bind(document_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn get_document_row(
    pool: &PgPool,
    owner_id: &str,
    document_id: Uuid,
) -> TaxResult<TaxDocument> {
    let doc = sqlx::query_as::<_, TaxDocument>(
        r#"SELECT id, owner_id, household_id, import_file_id, content_sha256, tax_year, jurisdiction,
                  document_family, document_subtype, issuer_name, issuer_id_masked, original_filename,
                  original_relative_path, page_count, extraction_method, extraction_status,
                  extraction_confidence, ocr_metadata, supersedes_document_id, version_label,
                  is_out_of_scope, pay_slip_member_key, pay_slip_member_name, created_at, updated_at
           FROM tax_documents WHERE id = $1 AND owner_id = $2"#,
    )
    .bind(document_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| TaxError::NotFound("tax document not found".to_string()))?;
    Ok(doc)
}

/// Create a baseline return version from a filed-return document.
async fn ensure_baseline_version(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    document: &TaxDocument,
    fields: &[ExtractedValue],
    actor_id: &str,
) -> TaxResult<Uuid> {
    let Some(tax_year) = document.tax_year else {
        return Err(TaxError::Validation(
            "filed return has no tax year".to_string(),
        ));
    };
    let is_ny = document
        .document_subtype
        .as_deref()
        .is_some_and(|s| s.contains("IT-201"))
        || fields.iter().any(|f| f.field_key.starts_with("it201."));
    let jurisdiction = if is_ny { "NY" } else { "federal" };
    // Already present?
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM tax_return_versions
         WHERE owner_id = $1 AND source_document_id = $2 AND kind = 'filed_baseline'
         ORDER BY version_number DESC LIMIT 1",
    )
    .bind(owner_id)
    .bind(document.id)
    .fetch_optional(pool)
    .await?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let rule = rule_version(tax_year, jurisdiction)?;
    let key_totals = baseline_key_totals(fields, is_ny);
    let figures = json!({
        "document_id": document.id,
        "fields": fields.iter().map(|f| json!({
            "key": f.field_key,
            "value": f.value,
            "page": f.source_page,
            "cell": f.source_cell,
        })).collect::<Vec<_>>()
    });
    let mut tx = pool.begin().await?;
    let prior: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT id, version_number FROM tax_return_versions
         WHERE owner_id = $1 AND household_id = $2 AND tax_year = $3 AND jurisdiction = $4
           AND kind = 'filed_baseline' AND status = 'approved'
         ORDER BY version_number DESC LIMIT 1",
    )
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .fetch_optional(&mut *tx)
    .await?;
    let next_version = sqlx::query_scalar::<_, i32>(
        "SELECT COALESCE(MAX(version_number), 0) + 1 FROM tax_return_versions
         WHERE household_id = $1 AND tax_year = $2 AND jurisdiction = $3",
    )
    .bind(household_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .fetch_one(&mut *tx)
    .await?;
    if let Some((prior_id, _)) = &prior {
        sqlx::query(
            "UPDATE tax_return_versions SET status='superseded', superseded_at=NOW() WHERE id=$1",
        )
        .bind(prior_id)
        .execute(&mut *tx)
        .await?;
    }
    let version_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO tax_return_versions
              (id, owner_id, household_id, tax_year, jurisdiction, version_number, kind, status,
               parent_version_id, source_document_id, rule_version, rule_provisional, key_totals,
               figures, created_by, created_at)
           VALUES ($1,$2,$3,$4,$5,$6,'filed_baseline','draft',$7,$8,$9,$10,$11,$12,$13,NOW())"#,
    )
    .bind(version_id)
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(next_version)
    .bind(prior.as_ref().map(|(id, _)| *id))
    .bind(document.id)
    .bind(&rule.version)
    .bind(rule.provisional)
    .bind(&key_totals)
    .bind(&figures)
    .bind(actor_id)
    .execute(&mut *tx)
    .await?;
    let form_code = if is_ny { "IT201" } else { "1040" };
    let mut order = 0i32;
    for field in fields {
        let Some(amount) = field.amount else { continue };
        if !field.field_key.contains("line") && !field.field_key.contains("it201.") {
            continue;
        }
        let line_code = field
            .field_key
            .rsplit('.')
            .next()
            .unwrap_or(&field.field_key)
            .to_string();
        sqlx::query(
            r#"INSERT INTO tax_form_lines
                  (id, owner_id, return_version_id, form_code, row_key, line_code, label,
                   value_amount, provenance_kind, provenance, validation_status, sort_order, created_at)
               VALUES ($1,$2,$3,$4,'main',$5,$6,$7,'filed_baseline',$8,'ok',$9,NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(owner_id)
        .bind(version_id)
        .bind(form_code)
        .bind(&line_code)
        .bind(&field.field_label)
        .bind(amount)
        .bind(json!({"document_id": document.id, "source_page": field.source_page, "source_cell": field.source_cell}))
        .bind(order)
        .execute(&mut *tx)
        .await?;
        order += 1;
    }
    sqlx::query(
        "UPDATE tax_return_versions SET status='approved', approved_by=$2, approved_at=NOW(), locked_at=NOW() WHERE id=$1",
    )
    .bind(version_id)
    .bind(actor_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(version_id)
}

fn baseline_key_totals(fields: &[ExtractedValue], is_ny: bool) -> Value {
    let find = |keys: &[&str]| -> Option<Decimal> {
        fields
            .iter()
            .find(|f| keys.contains(&f.field_key.as_str()))
            .and_then(|f| f.amount.or_else(|| f.value.parse::<Decimal>().ok()))
    };
    let (agi, taxable, tax, payments, refund, owed, withheld) = if is_ny {
        (
            find(&["it201.agi"]),
            find(&["it201.taxable_income"]),
            find(&["it201.total_tax"]),
            find(&["it201.total_payments"]),
            find(&["it201.refund"]),
            find(&["it201.amount_owed"]),
            find(&["it201.withholding"]),
        )
    } else {
        (
            find(&["1040.line11_agi"]),
            find(&["1040.line15_taxable_income"]),
            find(&["1040.line24_total_tax"]),
            find(&["1040.line33_total_payments"]),
            find(&["1040.line34_refund"]),
            find(&["1040.line37_amount_owed"]),
            find(&["1040.line25a_withholding"]),
        )
    };
    let balance = match (refund, owed) {
        (Some(refund), _) if refund > Decimal::ZERO => Some(-refund),
        (_, Some(owed)) => Some(owed),
        _ => None,
    };
    let mut map = serde_json::Map::new();
    let mut put = |key: &str, value: Option<Decimal>| {
        if let Some(value) = value {
            map.insert(key.to_string(), json!(format!("{value:.2}")));
        }
    };
    put("agi", agi);
    put("taxable_income", taxable);
    put("total_tax", tax);
    put("total_payments", payments);
    put("withholding", withheld);
    put("balance_due_or_refund", balance);
    if let Some(refund) = refund
        && refund > Decimal::ZERO
    {
        map.insert("refund".to_string(), json!(format!("{refund:.2}")));
    }
    if let Some(owed) = owed
        && owed > Decimal::ZERO
    {
        map.insert("amount_owed".to_string(), json!(format!("{owed:.2}")));
    }
    Value::Object(map)
}

/// Refresh a document's extraction status based on OCR confirmation state.
pub async fn refresh_document_status(
    pool: &PgPool,
    owner_id: &str,
    document_id: Uuid,
) -> TaxResult<()> {
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_extracted_fields
         WHERE owner_id = $1 AND document_id = $2 AND requires_confirmation = TRUE
           AND status = 'extracted'",
    )
    .bind(owner_id)
    .bind(document_id)
    .fetch_one(pool)
    .await?;
    let doc = get_document_row(pool, owner_id, document_id).await?;
    if doc.is_out_of_scope
        || doc.extraction_status == "manual_entry_required"
        || doc.extraction_status == "failed"
    {
        return Ok(());
    }
    let new_status = if pending > 0 {
        "needs_review"
    } else {
        "extracted"
    };
    if new_status != doc.extraction_status {
        sqlx::query("UPDATE tax_documents SET extraction_status = $3, updated_at = NOW() WHERE id = $1 AND owner_id = $2")
            .bind(document_id)
            .bind(owner_id)
            .bind(new_status)
            .execute(pool)
            .await?;
    }
    if pending == 0 {
        sqlx::query(
            "UPDATE tax_review_items
             SET status='resolved', resolution_note='OCR fields confirmed by owner',
                 resolved_by='owner', resolved_at=NOW(), updated_at=NOW()
             WHERE owner_id=$1 AND document_id=$2 AND code='ocr_confirmation_required' AND status='open'",
        )
        .bind(owner_id)
        .bind(document_id)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// Confirm, correct, or reject one extracted field.
pub async fn update_field(
    pool: &PgPool,
    owner_id: &str,
    document_id: Uuid,
    field_id: Uuid,
    actor_id: &str,
    action: &str,
    new_value: Option<&str>,
) -> TaxResult<Value> {
    let document = get_document_row(pool, owner_id, document_id).await?;
    if document.is_out_of_scope {
        return Err(TaxError::Conflict(
            "out-of-scope documents cannot be edited".to_string(),
        ));
    }
    let superseded: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM tax_documents WHERE owner_id = $1 AND supersedes_document_id = $2)",
    )
    .bind(owner_id)
    .bind(document_id)
    .fetch_one(pool)
    .await?;
    if superseded && document.document_family != "k1" {
        // Superseded documents remain auditable but edits are blocked unless the
        // newest chain version is targeted.
        let active_newer: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM tax_documents WHERE owner_id = $1 AND id = $2 AND supersedes_document_id IS NOT NULL)",
        )
        .bind(owner_id)
        .bind(document_id)
        .fetch_one(pool)
        .await?;
        if !active_newer {
            return Err(TaxError::Conflict(
                "superseded documents cannot be edited".to_string(),
            ));
        }
    }
    let field = sqlx::query_as::<_, TaxExtractedField>(
        r#"SELECT id, owner_id, document_id, field_key, field_label, occurrence, extracted_value,
                  amount, value_date, confirmed_value, confirmed_amount, status, extraction_method,
                  requires_confirmation, confidence, source_page, source_cell, source_region,
                  source_snippet, confirmed_by, confirmed_at, created_at, updated_at
           FROM tax_extracted_fields WHERE id = $1 AND document_id = $2 AND owner_id = $3"#,
    )
    .bind(field_id)
    .bind(document_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| TaxError::NotFound("extracted field not found".to_string()))?;
    let (status, confirmed_value, confirmed_amount) = match action {
        "confirm" => (
            "confirmed",
            Some(field.extracted_value.clone()),
            field.amount,
        ),
        "correct" => {
            let value = new_value
                .ok_or_else(|| TaxError::Validation("correct requires value".to_string()))?;
            let amount = if field.amount.is_some() || value.chars().any(|c| c.is_ascii_digit()) {
                Decimal::from_str(
                    value
                        .trim()
                        .trim_start_matches('$')
                        .replace(',', "")
                        .as_str(),
                )
                .ok()
            } else {
                None
            };
            ("corrected", Some(value.to_string()), amount)
        }
        "reject" => ("rejected", None, None),
        _ => {
            return Err(TaxError::Validation(
                "action must be confirm, correct, or reject".to_string(),
            ));
        }
    };
    let updated = sqlx::query_as::<_, TaxExtractedField>(
        r#"UPDATE tax_extracted_fields
           SET status = $3, confirmed_value = $4, confirmed_amount = $5,
               confirmed_by = $6, confirmed_at = NOW(), updated_at = NOW()
           WHERE id = $1 AND owner_id = $2
           RETURNING id, owner_id, document_id, field_key, field_label, occurrence, extracted_value,
                     amount, value_date, confirmed_value, confirmed_amount, status, extraction_method,
                     requires_confirmation, confidence, source_page, source_cell, source_region,
                     source_snippet, confirmed_by, confirmed_at, created_at, updated_at"#,
    )
    .bind(field.id)
    .bind(owner_id)
    .bind(status)
    .bind(&confirmed_value)
    .bind(confirmed_amount)
    .bind(actor_id)
    .fetch_one(pool)
    .await?;
    append_audit_event(
        pool,
        owner_id,
        Some(document.household_id),
        actor_id,
        match action {
            "confirm" => "field_confirmed",
            "correct" => "field_corrected",
            _ => "field_rejected",
        },
        "field",
        Some(field.id),
        "Tax field updated",
        json!({"document_id": document_id, "field_key": field.field_key}),
    )
    .await?;
    refresh_document_status(pool, owner_id, document_id).await?;
    // Rebuild normalized items from all accepted fields of the document.
    let fields = load_fields_for_document(pool, owner_id, document_id).await?;
    let outcome_fields: Vec<ExtractedValue> = fields
        .iter()
        .filter_map(|row| {
            let accepted = matches!(row.status.as_str(), "confirmed" | "corrected")
                || (!row.requires_confirmation && row.status != "rejected");
            if !accepted {
                return None;
            }
            let amount = row.confirmed_amount.or(row.amount);
            Some(ExtractedValue {
                field_key: row.field_key.clone(),
                field_label: row.field_label.clone(),
                value: row
                    .confirmed_value
                    .clone()
                    .unwrap_or_else(|| row.extracted_value.clone()),
                amount,
                value_date: row.value_date,
                occurrence: row.occurrence,
                source_page: row.source_page,
                source_cell: row.source_cell.clone(),
                source_region: row.source_region.clone(),
                source_snippet: row.source_snippet.clone(),
                confidence: row.confidence,
                extraction_method: row.extraction_method.clone(),
                requires_confirmation: false,
            })
        })
        .collect();
    normalize_document(
        pool,
        owner_id,
        document.household_id,
        &document,
        &outcome_fields,
    )
    .await?;
    let _ = crate::tax::validate::reconcile_baselines(pool, owner_id).await;
    Ok(field_json(&updated))
}

async fn load_fields_for_document(
    pool: &PgPool,
    owner_id: &str,
    document_id: Uuid,
) -> TaxResult<Vec<TaxExtractedField>> {
    let rows = sqlx::query_as::<_, TaxExtractedField>(
        r#"SELECT id, owner_id, document_id, field_key, field_label, occurrence, extracted_value,
                  amount, value_date, confirmed_value, confirmed_amount, status, extraction_method,
                  requires_confirmation, confidence, source_page, source_cell, source_region,
                  source_snippet, confirmed_by, confirmed_at, created_at, updated_at
           FROM tax_extracted_fields
           WHERE owner_id = $1 AND document_id = $2
           ORDER BY field_key, occurrence"#,
    )
    .bind(owner_id)
    .bind(document_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

fn field_json(field: &TaxExtractedField) -> Value {
    let value = field
        .confirmed_value
        .clone()
        .unwrap_or_else(|| field.extracted_value.clone());
    let amount = field.confirmed_amount.or(field.amount);
    json!({
        "id": field.id,
        "field_key": field.field_key,
        "field_label": field.field_label,
        "occurrence": field.occurrence,
        "value": value,
        "amount": amount.map(|a| format!("{a:.2}")),
        "extracted_value": field.extracted_value,
        "status": field.status,
        "extraction_method": field.extraction_method,
        "requires_confirmation": field.requires_confirmation,
        "confidence": field.confidence.map(|c| format!("{c:.4}")),
        "source_page": field.source_page,
        "source_cell": field.source_cell,
        "source_region": field.source_region,
        "source_snippet": field.source_snippet,
    })
}

/// Persisted ingest job helpers.
pub async fn create_ingest_job(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    kind: &str,
    params: Value,
) -> TaxResult<TaxIngestJob> {
    let job = sqlx::query_as::<_, TaxIngestJob>(
        r#"INSERT INTO tax_ingest_jobs
              (id, owner_id, household_id, kind, status, params, counts, attempts, created_at)
           VALUES ($1,$2,$3,$4,'queued',$5,'{}'::jsonb,0,NOW())
           RETURNING id, owner_id, household_id, kind, status, params, counts, attempts, error,
                     started_at, ended_at, created_at"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(household_id)
    .bind(kind)
    .bind(params)
    .fetch_one(pool)
    .await?;
    Ok(job)
}

/// Run one queued/pending archive ingestion job.
pub async fn process_ingest_job(
    pool: &PgPool,
    job_id: Uuid,
    runtime: &TaxRuntime,
    actor_id: &str,
) -> TaxResult<TaxIngestJob> {
    let job = sqlx::query_as::<_, TaxIngestJob>(
        r#"UPDATE tax_ingest_jobs
           SET status = 'running', started_at = NOW(), attempts = attempts + 1
           WHERE id = $1 AND status = 'queued'
           RETURNING id, owner_id, household_id, kind, status, params, counts, attempts, error,
                     started_at, ended_at, created_at"#,
    )
    .bind(job_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| TaxError::NotFound("queued tax ingest job not found".to_string()))?;
    let result = match job.kind.as_str() {
        "archive_ingest" => {
            let folder = job
                .params
                .get("folder")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let tax_years: Vec<i32> = job
                .params
                .get("tax_years")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_i64().map(|n| n as i32))
                        .collect()
                })
                .unwrap_or_default();
            let include_out_of_scope = job
                .params
                .get("include_out_of_scope_catalog")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            ingest_folder(
                pool,
                &job.owner_id,
                runtime,
                actor_id,
                &folder,
                &tax_years,
                include_out_of_scope,
            )
            .await
        }
        "revalidate" => crate::tax::validate::reconcile_baselines(pool, &job.owner_id).await,
        _ => Ok(json!({})),
    };
    let updated = match result {
        Ok(counts) => {
            sqlx::query_as::<_, TaxIngestJob>(
                r#"UPDATE tax_ingest_jobs
               SET status='done', counts=$2, ended_at=NOW(), error=NULL
               WHERE id=$1
               RETURNING id, owner_id, household_id, kind, status, params, counts, attempts, error,
                         started_at, ended_at, created_at"#,
            )
            .bind(job.id)
            .bind(counts)
            .fetch_one(pool)
            .await?
        }
        Err(error) => {
            sqlx::query_as::<_, TaxIngestJob>(
                r#"UPDATE tax_ingest_jobs
               SET status='failed', ended_at=NOW(), error=$2
               WHERE id=$1
               RETURNING id, owner_id, household_id, kind, status, params, counts, attempts, error,
                         started_at, ended_at, created_at"#,
            )
            .bind(job.id)
            .bind(error.user_message())
            .fetch_one(pool)
            .await?
        }
    };
    Ok(updated)
}

/// Claim the next queued job for any owner and process it.
pub async fn process_next_ingest_job(
    pool: &PgPool,
    runtime: &TaxRuntime,
) -> TaxResult<Option<TaxIngestJob>> {
    let job_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM tax_ingest_jobs WHERE status = 'queued' ORDER BY created_at LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    let Some(job_id) = job_id else {
        return Ok(None);
    };
    let job = process_ingest_job(pool, job_id, runtime, "tax-worker").await?;
    Ok(Some(job))
}

/// Build overview payload.
pub async fn overview(pool: &PgPool, owner_id: &str) -> TaxResult<Value> {
    let household = ensure_household(pool, owner_id).await?;
    let docs = list_documents(pool, owner_id, &DocumentFilters::default()).await?;
    let years_rows = sqlx::query_as::<_, crate::tax::model::TaxYearProfile>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, filing_status, residency_status,
                  address_state, address_postal, rule_version, extension_status, filed_date, status,
                  created_at, updated_at
           FROM tax_year_profiles WHERE owner_id = $1 ORDER BY tax_year DESC, jurisdiction"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    let mut known_years: BTreeSet<i32> = years_rows.iter().map(|p| p.tax_year).collect();
    for d in &docs {
        if let Some(year) = d.tax_year
            && (2021..=2030).contains(&year)
        {
            known_years.insert(year);
        }
    }
    let mut years = Vec::new();
    for year in known_years.into_iter().rev() {
        let baseline_status: Option<String> = sqlx::query_scalar(
            "SELECT COUNT(CASE WHEN status = 'approved' THEN 1 END)::int::text
             FROM tax_return_versions
             WHERE owner_id = $1 AND tax_year = $2 AND kind = 'filed_baseline'",
        )
        .bind(owner_id)
        .bind(year)
        .fetch_optional(pool)
        .await?;
        let federal = baseline_summary(pool, owner_id, year, "federal").await?;
        let ny = baseline_summary(pool, owner_id, year, "NY").await?;
        let status = if federal.is_some() && ny.is_some() {
            "reconciled"
        } else if federal.is_some() || ny.is_some() {
            "partial"
        } else {
            "documents_only"
        };
        let _ = baseline_status;
        years.push(json!({
            "tax_year": year,
            "baseline_status": status,
            "federal": federal,
            "ny": ny,
        }));
    }
    let latest_job = sqlx::query_as::<_, TaxIngestJob>(
        r#"SELECT id, owner_id, household_id, kind, status, params, counts, attempts, error,
                  started_at, ended_at, created_at
           FROM tax_ingest_jobs WHERE owner_id = $1 ORDER BY created_at DESC LIMIT 1"#,
    )
    .bind(owner_id)
    .fetch_optional(pool)
    .await?;
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    counts.insert("total".to_string(), docs.len() as i64);
    for status in crate::tax::model::EXTRACTION_STATUSES {
        counts.insert(status.to_string(), 0);
    }
    for doc in &docs {
        *counts.entry(doc.extraction_status.clone()).or_insert(0) += 1;
    }
    let open_blocking: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_review_items WHERE owner_id = $1 AND status = 'open' AND severity = 'blocking'",
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await?;
    let latest_forecasts = list_forecast_summaries(pool, owner_id).await?;
    let latest_returns = list_return_summaries(pool, owner_id).await?;
    let household_json = json!({
        "id": household.id,
        "display_name": household.display_name,
        "country_code": household.country_code,
        "state_code": household.state_code,
        "filing_status": household.filing_status,
        "taxpayers": household.taxpayer_profile.get("taxpayers").cloned().unwrap_or(json!([])),
        "dependents": household.taxpayer_profile.get("dependents").cloned().unwrap_or(json!([])),
        "members": crate::tax::members::household_members(&household.taxpayer_profile),
    });
    let latest_ingest = latest_job.as_ref().map(|job| {
        json!({
            "id": job.id,
            "status": job.status,
            "counts": job.counts,
            "error": job.error,
        })
    });
    Ok(json!({
        "household": household_json,
        "years": years,
        "latest_ingest": latest_ingest,
        "document_counts": counts,
        "open_blocking_reviews": open_blocking,
        "latest_forecasts": latest_forecasts,
        "latest_returns": latest_returns,
    }))
}

async fn baseline_summary(
    pool: &PgPool,
    owner_id: &str,
    tax_year: i32,
    jurisdiction: &str,
) -> TaxResult<Option<Value>> {
    let row: Option<(Uuid, Value, String)> = sqlx::query_as(
        "SELECT id, key_totals, status FROM tax_return_versions
         WHERE owner_id = $1 AND tax_year = $2 AND jurisdiction = $3
           AND kind = 'filed_baseline' AND status = 'approved'
         ORDER BY version_number DESC LIMIT 1",
    )
    .bind(owner_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(
        |(id, totals, status)| json!({"version_id": id, "key_totals": totals, "status": status}),
    ))
}

async fn list_forecast_summaries(pool: &PgPool, owner_id: &str) -> TaxResult<Vec<Value>> {
    let rows: Vec<(Uuid, i32, String, i32, Value)> = sqlx::query_as(
        r#"SELECT s.id, s.tax_year, s.name, s.horizon_years,
                  COALESCE((SELECT r.result FROM tax_forecast_runs r WHERE r.scenario_id = s.id
                            ORDER BY r.run_version DESC LIMIT 1), '{}'::jsonb)
           FROM tax_forecast_scenarios s
           WHERE s.owner_id = $1 AND s.status = 'active'
           ORDER BY s.created_at DESC LIMIT 5"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, year, name, horizon, result)| {
            let years = result.get("years").and_then(|v| v.as_array());
            let first = years.and_then(|arr| arr.first());
            let federal_due = first
                .and_then(|y| y.pointer("/federal/expected/balance_due_or_refund"))
                .cloned()
                .unwrap_or(Value::Null);
            let ny_due = first
                .and_then(|y| y.pointer("/ny/expected/balance_due_or_refund"))
                .cloned()
                .unwrap_or(Value::Null);
            json!({
                "scenario_id": id,
                "tax_year": year,
                "horizon_end_year": year + horizon - 1,
                "name": name,
                "federal_refund_or_due": federal_due,
                "ny_refund_or_due": ny_due,
            })
        })
        .collect())
}

async fn list_return_summaries(pool: &PgPool, owner_id: &str) -> TaxResult<Vec<Value>> {
    let rows = sqlx::query_as::<_, crate::tax::model::TaxReturnVersion>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, version_number, kind, status,
                  parent_version_id, source_document_id, rule_version, rule_provisional, key_totals,
                  figures, created_by, created_at, approved_by, approved_at, locked_at, superseded_at
           FROM tax_return_versions
           WHERE owner_id = $1 AND kind = 'draft'
           ORDER BY created_at DESC LIMIT 5"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            json!({
                "version_id": row.id,
                "tax_year": row.tax_year,
                "jurisdiction": row.jurisdiction,
                "status": row.status,
                "efile_available": row.status == "approved",
            })
        })
        .collect())
}

/// Document list filters.
#[derive(Debug, Default)]
pub struct DocumentFilters {
    pub tax_year: Option<i32>,
    pub document_family: Option<String>,
    pub jurisdiction: Option<String>,
    pub extraction_status: Option<String>,
    pub superseded: Option<bool>,
    pub limit: i64,
    pub offset: i64,
}

/// List documents and metadata.
pub async fn list_documents(
    pool: &PgPool,
    owner_id: &str,
    filters: &DocumentFilters,
) -> TaxResult<Vec<TaxDocument>> {
    let limit = if filters.limit > 0 {
        filters.limit.min(200)
    } else {
        50
    };
    let rows = sqlx::query_as::<_, TaxDocument>(
        r#"SELECT d.id, d.owner_id, d.household_id, d.import_file_id, d.content_sha256, d.tax_year,
                  d.jurisdiction, d.document_family, d.document_subtype, d.issuer_name,
                  d.issuer_id_masked, d.original_filename, d.original_relative_path, d.page_count,
                  d.extraction_method, d.extraction_status, d.extraction_confidence, d.ocr_metadata,
                  d.supersedes_document_id, d.version_label, d.is_out_of_scope,
                  d.pay_slip_member_key, d.pay_slip_member_name, d.created_at, d.updated_at
           FROM tax_documents d
           WHERE d.owner_id = $1
             AND ($2::int IS NULL OR d.tax_year = $2)
             AND ($3::text IS NULL OR d.document_family = $3)
             AND ($4::text IS NULL OR d.jurisdiction = $4)
             AND ($5::text IS NULL OR d.extraction_status = $5)
             AND ($6::bool IS NULL OR
                  ($6 = TRUE AND EXISTS (SELECT 1 FROM tax_documents n WHERE n.owner_id = d.owner_id AND n.supersedes_document_id = d.id))
                  OR ($6 = FALSE AND NOT EXISTS (SELECT 1 FROM tax_documents n WHERE n.owner_id = d.owner_id AND n.supersedes_document_id = d.id)))
           ORDER BY d.tax_year DESC NULLS LAST, d.created_at DESC
           LIMIT $7 OFFSET $8"#,
    )
    .bind(owner_id)
    .bind(filters.tax_year)
    .bind(&filters.document_family)
    .bind(&filters.jurisdiction)
    .bind(&filters.extraction_status)
    .bind(filters.superseded)
    .bind(limit)
    .bind(filters.offset.max(0))
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// JSON item for a tax document list response.
pub async fn document_list_item(
    pool: &PgPool,
    owner_id: &str,
    doc: &TaxDocument,
) -> TaxResult<Value> {
    let pending: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_extracted_fields WHERE owner_id=$1 AND document_id=$2 AND requires_confirmation=TRUE AND status='extracted'",
    )
    .bind(owner_id)
    .bind(doc.id)
    .fetch_one(pool)
    .await?;
    let session_file: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT session_id, id FROM import_files WHERE id = $1 AND owner_id = $2 AND deleted_at IS NULL",
    )
    .bind(doc.import_file_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?;
    let content_url = session_file
        .map(|(session_id, file_id)| format!("/api/imports/{session_id}/files/{file_id}/content"));
    Ok(json!({
        "id": doc.id,
        "tax_year": doc.tax_year,
        "jurisdiction": doc.jurisdiction,
        "document_family": doc.document_family,
        "document_subtype": doc.document_subtype,
        "original_filename": doc.original_filename,
        "issuer_name": doc.issuer_name,
        "issuer_id_masked": doc.issuer_id_masked,
        "page_count": doc.page_count,
        "extraction_method": doc.extraction_method,
        "extraction_status": doc.extraction_status,
        "extraction_confidence": doc.extraction_confidence.map(|c| format!("{c:.4}")),
        "ocr_pending_fields": pending,
        "supersedes_document_id": doc.supersedes_document_id,
        "version_label": doc.version_label,
        "is_out_of_scope": doc.is_out_of_scope,
        "pay_slip_member_key": doc.pay_slip_member_key,
        "pay_slip_member_name": doc.pay_slip_member_name,
        "content_url": content_url,
    }))
}

/// List documents as API response payload.
pub async fn list_documents_response(
    pool: &PgPool,
    owner_id: &str,
    filters: &DocumentFilters,
) -> TaxResult<Value> {
    let docs = list_documents(pool, owner_id, filters).await?;
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tax_documents WHERE owner_id = $1")
        .bind(owner_id)
        .fetch_one(pool)
        .await?;
    let mut items = Vec::new();
    for doc in &docs {
        items.push(document_list_item(pool, owner_id, doc).await?);
    }
    Ok(json!({
        "items": items,
        "total": total,
        "limit": if filters.limit > 0 { filters.limit.min(200) } else { 50 },
        "offset": filters.offset.max(0),
    }))
}

/// Full document detail payload.
pub async fn document_detail_response(
    pool: &PgPool,
    owner_id: &str,
    document_id: Uuid,
) -> TaxResult<Value> {
    let document = get_document_row(pool, owner_id, document_id).await?;
    let base = document_list_item(pool, owner_id, &document).await?;
    let fields = load_fields_for_document(pool, owner_id, document_id).await?;
    let allocations = load_k1_allocations(pool, owner_id, document_id).await?;
    let superseded_by: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM tax_documents WHERE owner_id = $1 AND supersedes_document_id = $2 LIMIT 1",
    )
    .bind(owner_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    Ok(json!({
        "document": base,
        "fields": fields.iter().map(field_json).collect::<Vec<_>>(),
        "k1_allocations": allocations.iter().map(|a| json!({
            "id": a.id,
            "entity_name": a.entity_name,
            "entity_ein_masked": a.entity_ein_masked,
            "fund_code": a.fund_code,
            "box_code": a.box_code,
            "line_description": a.line_description,
            "amount": a.amount.map(|v| format!("{v:.2}")),
            "passive_classification": a.passive_classification,
            "source_page": a.source_page,
        })).collect::<Vec<_>>(),
        "supersedes": document.supersedes_document_id,
        "superseded_by": superseded_by,
    }))
}

/// Baseline payload for one tax year.
pub async fn baseline_response(pool: &PgPool, owner_id: &str, tax_year: i32) -> TaxResult<Value> {
    if !(2000..=2100).contains(&tax_year) {
        return Err(TaxError::Validation(
            "tax year outside 2000-2100".to_string(),
        ));
    }
    let household = ensure_household(pool, owner_id).await?;
    let profile = sqlx::query_as::<_, crate::tax::model::TaxYearProfile>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, filing_status, residency_status,
                  address_state, address_postal, rule_version, extension_status, filed_date, status,
                  created_at, updated_at
           FROM tax_year_profiles WHERE owner_id=$1 AND tax_year=$2 ORDER BY jurisdiction LIMIT 1"#,
    )
    .bind(owner_id)
    .bind(tax_year)
    .fetch_optional(pool)
    .await?;
    let fed_rules = rule_version(tax_year, "federal").ok();
    let profile_json = json!({
        "filing_status": profile.as_ref().map(|p| p.filing_status.clone()).unwrap_or_else(|| household.filing_status.clone()),
        "residency_status": profile.as_ref().map(|p| p.residency_status.clone()).unwrap_or_else(|| "resident".to_string()),
        "state_code": household.state_code,
        "rule_version": fed_rules.as_ref().map(|r| r.version.clone()).unwrap_or_default(),
    });
    let income_rows: Vec<(String, String, Option<Decimal>)> = sqlx::query_as(
        "SELECT category, jurisdiction, SUM(amount) FROM tax_income_items
         WHERE owner_id=$1 AND tax_year=$2 AND status='active' GROUP BY category, jurisdiction ORDER BY category, jurisdiction",
    )
    .bind(owner_id)
    .bind(tax_year)
    .fetch_all(pool)
    .await?;
    let mut income_map: BTreeMap<String, (Decimal, Decimal, BTreeSet<String>)> = BTreeMap::new();
    for (category, jurisdiction, amount) in income_rows {
        let entry =
            income_map
                .entry(category)
                .or_insert((Decimal::ZERO, Decimal::ZERO, BTreeSet::new()));
        if jurisdiction == "NY" {
            entry.1 += amount.unwrap_or(Decimal::ZERO);
        } else {
            entry.0 += amount.unwrap_or(Decimal::ZERO);
        }
        entry.2.insert(jurisdiction);
    }
    let income: Vec<Value> = income_map
        .into_iter()
        .map(|(category, (fed, ny, sources))| {
            json!({
                "category": category,
                "federal": format!("{fed:.2}"),
                "ny": format!("{ny:.2}"),
                "sources": sources.len().max(1),
            })
        })
        .collect();
    let fed_version = baseline_version(pool, owner_id, tax_year, "federal").await?;
    let ny_version = baseline_version(pool, owner_id, tax_year, "NY").await?;
    if fed_version.is_none() && ny_version.is_none() {
        return Err(TaxError::NotFound(format!(
            "no baseline return for {tax_year}"
        )));
    }
    let filings = json!({
        "federal": fed_version.as_ref().map(|v| json!({
            "return_version_id": v.id,
            "filed_date": v.created_at.date_naive(),
            "key_totals": v.key_totals,
            "reconciliation": "matched",
        })),
        "ny": ny_version.as_ref().map(|v| json!({
            "return_version_id": v.id,
            "key_totals": v.key_totals,
            "reconciliation": "matched",
        })),
    });
    let forms: Vec<(String,)> = sqlx::query_as(
        "SELECT DISTINCT form_code FROM tax_form_lines l
         JOIN tax_return_versions v ON v.id = l.return_version_id
         WHERE l.owner_id=$1 AND v.tax_year=$2 AND v.kind='filed_baseline' ORDER BY form_code",
    )
    .bind(owner_id)
    .bind(tax_year)
    .fetch_all(pool)
    .await?;
    let carryforwards = sqlx::query_as::<_, crate::tax::model::TaxCarryforward>(
        r#"SELECT id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
                  source_return_version_id, amount_generated, amount_used, amount_remaining,
                  expires_after_year, note, created_at, updated_at
           FROM tax_carryforwards WHERE owner_id=$1 AND household_id=$2 ORDER BY origin_tax_year"#,
    )
    .bind(owner_id)
    .bind(household.id)
    .fetch_all(pool)
    .await?;
    let filters = DocumentFilters {
        tax_year: Some(tax_year),
        ..Default::default()
    };
    let docs = list_documents(pool, owner_id, &filters).await?;
    let mut doc_counts: BTreeMap<String, i64> = BTreeMap::new();
    doc_counts.insert("total".to_string(), docs.len() as i64);
    for status in crate::tax::model::EXTRACTION_STATUSES {
        doc_counts.insert(status.to_string(), 0);
    }
    for doc in &docs {
        *doc_counts.entry(doc.extraction_status.clone()).or_insert(0) += 1;
    }
    let open_review: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_review_items
         WHERE owner_id=$1 AND tax_year=$2 AND status='open'",
    )
    .bind(owner_id)
    .bind(tax_year)
    .fetch_one(pool)
    .await?;
    let status = if docs.iter().any(|d| {
        d.extraction_status == "needs_review" || d.extraction_status == "manual_entry_required"
    }) {
        "needs_review"
    } else if open_review > 0 {
        "review_required"
    } else {
        "matched"
    };
    Ok(json!({
        "tax_year": tax_year,
        "profile": profile_json,
        "income": income,
        "filings": filings,
        "forms_present": forms.into_iter().map(|(f,)| f).collect::<Vec<_>>(),
        "carryforwards": carryforwards.iter().map(|c| json!({
            "type": c.carryforward_type,
            "jurisdiction": c.jurisdiction,
            "origin_tax_year": c.origin_tax_year,
            "remaining": format!("{:.2}", c.amount_remaining),
        })).collect::<Vec<_>>(),
        "document_counts": doc_counts,
        "reconciliation_status": status,
        "open_review_items": open_review,
    }))
}

async fn baseline_version(
    pool: &PgPool,
    owner_id: &str,
    tax_year: i32,
    jurisdiction: &str,
) -> TaxResult<Option<crate::tax::model::TaxReturnVersion>> {
    let row = sqlx::query_as::<_, crate::tax::model::TaxReturnVersion>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, version_number, kind, status,
                  parent_version_id, source_document_id, rule_version, rule_provisional, key_totals,
                  figures, created_by, created_at, approved_by, approved_at, locked_at, superseded_at
           FROM tax_return_versions
           WHERE owner_id=$1 AND tax_year=$2 AND jurisdiction=$3
             AND kind='filed_baseline' AND status='approved'
           ORDER BY version_number DESC LIMIT 1"#,
    )
    .bind(owner_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

fn map_import_error(error: ImportError) -> TaxError {
    match error {
        ImportError::Encryption(message) => TaxError::Encryption(message),
        ImportError::NotConfigured(message) => TaxError::Encryption(message.to_string()),
        ImportError::Unsupported(message) | ImportError::Validation(message) => {
            TaxError::Validation(message)
        }
        ImportError::NotFound(message) => TaxError::NotFound(message),
        ImportError::Conflict(message) => TaxError::Conflict(message),
        ImportError::Database(error) => TaxError::Database(error),
        ImportError::Io(error) => TaxError::Io(error),
        ImportError::Json(error) => TaxError::Json(error),
        ImportError::Storage(message) => TaxError::Encryption(message),
    }
}

/// Helper to mask identifiers in preexisting strings (kept public for routes).
pub fn mask(value: &str) -> String {
    mask_identifier(value)
}

/// Format a timestamp for JSON summaries.
pub fn iso(ts: DateTime<Utc>) -> String {
    ts.to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptors_and_version_labels_work() {
        assert_eq!(tax_archive_descriptor().id, "tax_archive");
        assert_eq!(
            version_from_filename("2024-Return Corrected.pdf"),
            Some("corrected")
        );
        assert_eq!(
            version_from_filename("2025 K-1 Round2.xlsx"),
            Some("round2")
        );
        assert_eq!(version_from_filename("random.pdf"), None);
    }

    #[test]
    fn baseline_totals_use_signed_balance() {
        let fields = vec![
            ExtractedValue::text(
                "1040.line11_agi",
                "AGI",
                "100",
                Some(Decimal::from(100)),
                Some(1),
            ),
            ExtractedValue::text(
                "1040.line34_refund",
                "Refund",
                "25",
                Some(Decimal::from(25)),
                Some(1),
            ),
        ];
        let totals = baseline_key_totals(&fields, false);
        assert_eq!(totals["agi"], "100.00");
        assert_eq!(totals["balance_due_or_refund"], "-25.00");
    }

    mod coverage_tests {
        use super::*;
        use crate::imports::error::ImportError;
        use crate::imports::storage::StorageConfig;
        use crate::tax::ocr::{FakeOcrEngine, OcrEngine};
        use std::sync::Arc;

        #[test]
        fn collect_files_validates_paths_walks_filters_and_sorts_revisions() {
            let base = std::env::temp_dir().join(format!("tax-collect-{}", Uuid::new_v4()));
            let missing = base.join("missing");
            let mut out = Vec::new();
            assert!(matches!(
                collect_files(&missing, &mut out, 10),
                Err(TaxError::Validation(_))
            ));
            let not_dir = base.with_extension("txt");
            std::fs::write(&not_dir, b"x").expect("write file");
            assert!(matches!(
                collect_files(&not_dir, &mut out, 10),
                Err(TaxError::Validation(_))
            ));

            std::fs::create_dir_all(base.join("nested")).expect("nested dir");
            std::fs::create_dir_all(base.join(".hidden")).expect("hidden dir");
            std::fs::create_dir_all(base.join("node_modules")).expect("modules dir");
            for path in [
                base.join("nested").join("b.pdf"),
                base.join(".hidden").join("hidden.txt"),
                base.join("node_modules").join("ignored.txt"),
                base.join("ignore.docx"),
                base.join("a.txt"),
                base.join("2025 Return Corrected.pdf"),
                base.join("2025 K1 Round2.xlsx"),
            ] {
                std::fs::write(&path, b"data").expect("write fixture");
            }
            let mut all = Vec::new();
            collect_files(&base, &mut all, 500).expect("collect");
            let names: Vec<String> = all
                .iter()
                .map(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or_default()
                        .to_string()
                })
                .collect();
            assert_eq!(names.len(), 4);
            assert_eq!(names[0], "a.txt");
            assert_eq!(names[1], "b.pdf");
            assert!(names[2].contains("2025"));
            assert!(names[3].contains("2025"));

            let mut limited = Vec::new();
            collect_files(&base, &mut limited, 1).expect("limited");
            assert_eq!(limited.len(), 1);

            let _ = std::fs::remove_dir_all(&base);
            let _ = std::fs::remove_file(&not_dir);
        }

        #[test]
        fn pdf_ocr_and_version_helpers_cover_both_outcomes() {
            let sample = std::fs::read(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/bx_wealth/sample.pdf"
            ))
            .expect("sample pdf");
            assert!(read_pdf_text(&sample).is_some());
            assert_eq!(read_pdf_text(b"not a pdf"), None);

            let available = FakeOcrEngine::with_text("recognized");
            assert!(run_ocr(&available, b"img", "image/png").is_ok());
            let unavailable = FakeOcrEngine::unavailable();
            assert!(run_ocr(&unavailable, b"img", "image/png").is_err());
            assert!(available.is_available());
            assert!(!unavailable.is_available());

            assert_eq!(
                version_from_filename("2025 Return Amended.pdf"),
                Some("corrected")
            );
            assert_eq!(
                version_from_filename("2025 K-1 Round 2.xlsx"),
                Some("round2")
            );
            assert_eq!(
                version_from_filename("2025 K-1 Round1.xlsx"),
                Some("round1")
            );
            assert_eq!(
                version_from_filename("2025 Return Revision.pdf"),
                Some("revised")
            );
            assert_eq!(version_from_filename("nothing.pdf"), None);
            assert!(is_supported_extension(Path::new("a.PDF")));
            assert!(!is_supported_extension(Path::new("a.docx")));
            assert!(!is_supported_extension(Path::new("no_extension")));
        }

        #[tokio::test]
        async fn ingest_folder_requires_encrypted_storage_before_db() {
            let pool = PgPool::connect_lazy("postgres://unused/unused").expect("lazy pool");
            let runtime = TaxRuntime {
                storage: StorageConfig::default(),
                ocr: Arc::new(FakeOcrEngine::default()),
            };
            let error = ingest_folder(&pool, "owner", &runtime, "actor", "/tmp", &[2025], false)
                .await
                .expect_err("storage required");
            assert!(matches!(error, TaxError::Encryption(_)));
        }

        #[test]
        fn field_category_mappers_cover_all_known_codes() {
            assert_eq!(
                income_category_from_field("w2.box1_wages"),
                Some(("wages", "federal"))
            );
            assert_eq!(
                income_category_from_field("w2.box16_state_wages"),
                Some(("wages", "NY"))
            );
            assert_eq!(
                income_category_from_field("1099.interest"),
                Some(("interest", "federal"))
            );
            assert_eq!(
                income_category_from_field("1099.ordinary_dividends"),
                Some(("ordinary_dividends", "federal"))
            );
            assert_eq!(
                income_category_from_field("1099.qualified_dividends"),
                Some(("qualified_dividends", "federal"))
            );
            assert_eq!(
                income_category_from_field("1099.capital_gains"),
                Some(("long_term_capital_gain", "federal"))
            );
            assert_eq!(
                income_category_from_field("1099.foreign_tax"),
                Some(("foreign_tax", "federal"))
            );
            assert_eq!(income_category_from_field("other"), None);

            assert_eq!(
                payment_from_field("w2.box2_federal_withheld"),
                Some(("withholding", "federal"))
            );
            assert_eq!(
                payment_from_field("w2.box17_state_withheld"),
                Some(("withholding", "NY"))
            );
            assert_eq!(
                payment_from_field("1099.federal_withheld"),
                Some(("withholding", "federal"))
            );
            assert_eq!(
                payment_from_field("1099.state_withheld"),
                Some(("withholding", "NY"))
            );
            assert_eq!(payment_from_field("other"), None);

            assert_eq!(k1_box_category("1"), Some("partnership_ordinary"));
            assert_eq!(k1_box_category("2"), Some("partnership_rental"));
            assert_eq!(k1_box_category("5"), Some("interest"));
            assert_eq!(k1_box_category("6a"), Some("ordinary_dividends"));
            assert_eq!(k1_box_category("6B"), Some("qualified_dividends"));
            assert_eq!(k1_box_category("9A"), Some("long_term_capital_gain"));
            assert_eq!(k1_box_category("13h"), Some("investment_interest"));
            assert_eq!(k1_box_category("16L"), Some("foreign_tax"));
            assert_eq!(k1_box_category("20A"), Some("partnership_other"));
            assert_eq!(k1_box_category("99"), Some("partnership_other"));
        }

        #[test]
        fn import_error_mapping_masks_and_iso_formatting() {
            let json_error = serde_json::from_str::<Value>("{").expect_err("invalid json");
            let cases = [
                (ImportError::Encryption("e".into()), "encryption_failure"),
                (ImportError::NotConfigured("n"), "encryption_failure"),
                (ImportError::Unsupported("u".into()), "validation_error"),
                (ImportError::Validation("v".into()), "validation_error"),
                (ImportError::NotFound("nf".into()), "not_found"),
                (ImportError::Conflict("c".into()), "conflict"),
                (
                    ImportError::Database(sqlx::Error::RowNotFound),
                    "infrastructure",
                ),
                (
                    ImportError::Io(std::io::Error::other("io")),
                    "infrastructure",
                ),
                (ImportError::Json(json_error), "infrastructure"),
                (ImportError::Storage("s".into()), "encryption_failure"),
            ];
            for (import_error, expected_code) in cases {
                assert_eq!(map_import_error(import_error).code(), expected_code);
            }
            assert_eq!(mask("12-3456789"), "****6789");
            let formatted = iso(Utc::now());
            assert!(formatted.contains('T'));
        }

        #[test]
        fn ny_baseline_totals_cover_signed_refund_and_owed() {
            let fields = vec![
                ExtractedValue::text("it201.agi", "AGI", "200", Some(Decimal::from(200)), Some(1)),
                ExtractedValue::text(
                    "it201.taxable_income",
                    "Taxable",
                    "150",
                    Some(Decimal::from(150)),
                    Some(1),
                ),
                ExtractedValue::text(
                    "it201.total_tax",
                    "Tax",
                    "20",
                    Some(Decimal::from(20)),
                    Some(1),
                ),
                ExtractedValue::text(
                    "it201.total_payments",
                    "Payments",
                    "30",
                    Some(Decimal::from(30)),
                    Some(1),
                ),
                ExtractedValue::text(
                    "it201.refund",
                    "Refund",
                    "10",
                    Some(Decimal::from(10)),
                    Some(1),
                ),
                ExtractedValue::text(
                    "it201.withholding",
                    "Withholding",
                    "25",
                    Some(Decimal::from(25)),
                    Some(1),
                ),
            ];
            let totals = baseline_key_totals(&fields, true);
            assert_eq!(totals["agi"], "200.00");
            assert_eq!(totals["refund"], "10.00");
            assert_eq!(totals["balance_due_or_refund"], "-10.00");
            let owed_fields = vec![ExtractedValue::text(
                "it201.amount_owed",
                "Owed",
                "15",
                Some(Decimal::from(15)),
                Some(1),
            )];
            let owed = baseline_key_totals(&owed_fields, true);
            assert_eq!(owed["amount_owed"], "15.00");
            assert_eq!(owed["balance_due_or_refund"], "15.00");
        }

        #[tokio::test]
        async fn baseline_response_rejects_invalid_year_before_db() {
            let pool = PgPool::connect_lazy("postgres://unused/unused").expect("lazy pool");
            let error = baseline_response(&pool, "owner", 1999)
                .await
                .expect_err("invalid year");
            assert!(matches!(error, TaxError::Validation(_)));
        }
    }
}
