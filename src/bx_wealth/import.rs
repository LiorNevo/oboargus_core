//! Import orchestration: inventory, classify, extract, parse, and stage.
//!
//! The import writes only `bx_staged_*` rows. It never writes final portfolio,
//! document, economic, or tax rows.

use std::path::Path;

use chrono::{NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::bx_wealth::classify::{Classification, classify_file};
use crate::bx_wealth::corpus::{CorpusFile, corpus_fingerprint, inventory};
use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::extract::{DocumentText, TextPage, pdf, spreadsheet};
use crate::bx_wealth::fund_catalog::FUNDS;
use crate::bx_wealth::id::BxId;
use crate::bx_wealth::parse::{ParsedDistribution, ParsedFamily, ParsedValuation, parse_document};
use crate::bx_wealth::report::{ImportCounts, ImportOutcome};
use crate::bx_wealth::staging::{
    NewStagedDocument, NewStagedRecord, create_import_run, create_staged_dataset,
    finish_import_run, insert_exception, insert_staged_document, insert_staged_record,
    mark_document_exception, record_run_document, update_dataset_summary,
    update_import_run_progress,
};

/// Import summary.
#[derive(Debug, Clone)]
pub struct ImportSummary {
    /// Run id.
    pub run_id: Uuid,
    /// Dataset id.
    pub dataset_id: Uuid,
    /// Counts.
    pub counts: ImportCounts,
    /// Outcome.
    pub outcome: ImportOutcome,
}

/// Run an import against the corpus root.
pub async fn import_corpus(
    pool: &PgPool,
    owner_id: &str,
    root: &Path,
) -> Result<ImportSummary, BxWealthError> {
    let run_id = create_import_run(
        pool,
        owner_id,
        "extract",
        "inventory",
        &root.display().to_string(),
        &serde_json::json!({ "mode": "extract" }),
    )
    .await?;
    import_corpus_with_run(pool, owner_id, root, run_id).await
}

/// Scan-only summary.
#[derive(Debug, Clone)]
pub struct ScanSummary {
    /// Run id.
    pub run_id: Uuid,
    /// Files discovered.
    pub discovered: usize,
    /// Files classified.
    pub classified: usize,
    /// Files needing review.
    pub unclassified: usize,
}

/// Inventory and classify a corpus without staging economic records.
pub async fn scan_corpus(
    pool: &PgPool,
    owner_id: &str,
    root: &Path,
) -> Result<ScanSummary, BxWealthError> {
    let run_id = create_import_run(
        pool,
        owner_id,
        "scan",
        "inventory",
        &root.display().to_string(),
        &serde_json::json!({ "mode": "scan" }),
    )
    .await?;
    let files = inventory(root)?;
    let fingerprint = corpus_fingerprint(&files);
    let mut classified = 0usize;
    let mut unclassified = 0usize;
    for file in &files {
        let classification = classify_file(file);
        let status = if classification.is_complete() {
            classified += 1;
            "classified"
        } else {
            unclassified += 1;
            "unclassified"
        };
        record_run_document(
            pool,
            run_id,
            &file.document_key,
            status,
            classification.reason.as_deref(),
            &serde_json::json!({ "family": classification.family.as_str() }),
        )
        .await?;
    }
    finish_import_run(
        pool,
        run_id,
        "complete",
        "report",
        Some(&fingerprint),
        &serde_json::json!({
            "discovered": files.len(),
            "classified": classified,
            "unclassified": unclassified,
        }),
        None,
    )
    .await?;
    Ok(ScanSummary {
        run_id,
        discovered: files.len(),
        classified,
        unclassified,
    })
}

/// Run an import using an already-created run row.
pub async fn import_corpus_with_run(
    pool: &PgPool,
    owner_id: &str,
    root: &Path,
    run_id: Uuid,
) -> Result<ImportSummary, BxWealthError> {
    let inventory_root = root.to_path_buf();
    let files = tokio::task::spawn_blocking(move || inventory(&inventory_root))
        .await
        .map_err(|error| BxWealthError::StorageFailure(format!("inventory task: {error}")))??;
    let fingerprint = corpus_fingerprint(&files);
    let existing: Option<crate::bx_wealth::staging::StagedDataset> = sqlx::query_as(
        r#"SELECT id, owner_id, import_run_id, version, status,
                  corpus_fingerprint, manifest_key, record_counts, totals,
                  approved_at, approved_by, created_at
           FROM bx_staged_datasets
           WHERE owner_id = $1 AND corpus_fingerprint = $2
             AND status IN ('approved', 'draft')
           ORDER BY version DESC LIMIT 1"#,
    )
    .bind(owner_id)
    .bind(&fingerprint)
    .fetch_optional(pool)
    .await?;
    if let Some(dataset) = existing {
        let counts: ImportCounts = dataset
            .totals
            .get("import_counts")
            .and_then(|value| serde_json::from_value(value.clone()).ok())
            .unwrap_or_default();
        finish_import_run(
            pool,
            run_id,
            "complete",
            "unchanged",
            Some(&fingerprint),
            &serde_json::to_value(&counts)?,
            None,
        )
        .await?;
        return Ok(ImportSummary {
            run_id,
            dataset_id: dataset.id,
            counts,
            outcome: ImportOutcome::Complete,
        });
    }
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version), 0) + 1 FROM bx_staged_datasets WHERE owner_id = $1",
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await?;
    let dataset_id = create_staged_dataset(
        pool,
        owner_id,
        run_id,
        version,
        &fingerprint,
        &format!("manifest:{fingerprint}"),
        &serde_json::json!({}),
        &serde_json::json!({}),
    )
    .await?;

    let mut counts = ImportCounts {
        discovered: files.len() as u64,
        ..ImportCounts::default()
    };
    let mut record_counts = std::collections::BTreeMap::new();
    stage_reference_hierarchy(pool, dataset_id, &mut record_counts).await?;

    update_import_run_progress(pool, run_id, "extract", &serde_json::to_value(&counts)?).await?;
    for (index, file) in files.iter().enumerate() {
        if index > 0 && index % 10 == 0 {
            update_import_run_progress(pool, run_id, "extract", &serde_json::to_value(&counts)?)
                .await?;
        }
        if file.size_bytes == 0 {
            counts.skipped += 1;
            record_run_document(
                pool,
                run_id,
                &file.document_key,
                "skipped",
                Some("empty file"),
                &serde_json::json!({}),
            )
            .await?;
            continue;
        }
        let classification = classify_file(file);
        counts.classified += 1;
        let extraction_root = root.to_path_buf();
        let extraction_file = file.clone();
        let extracted = tokio::task::spawn_blocking(move || {
            extract_document(&extraction_root, &extraction_file)
        })
        .await
        .map_err(|error| BxWealthError::StorageFailure(format!("extract task: {error}")))?;
        let (text, unreadable_reason) = match extracted {
            Ok(text) => (Some(text), None),
            Err(error) => {
                counts.unreadable += 1;
                (None, Some(error.to_string()))
            }
        };
        let reason = classification.reason.clone().or(unreadable_reason);
        let extraction_status = if text.is_none() {
            "unreadable"
        } else if reason.is_some() {
            "low_confidence"
        } else {
            "parsed"
        };
        let status = if reason.is_some() {
            "exception"
        } else {
            "staged"
        };
        insert_staged_document(
            pool,
            dataset_id,
            &NewStagedDocument {
                document_key: file.document_key.clone(),
                report_key: report_key(file, &classification),
                original_filename: file.original_filename.clone(),
                canonical_filename: file.original_filename.clone(),
                original_relative_path: file.relative_path.clone(),
                organized_relative_path: file.relative_path.clone(),
                sha256: file.sha256.clone(),
                size_bytes: file.size_bytes as i64,
                mime_type: file.mime_type.clone(),
                document_family: classification.family.as_str().to_string(),
                document_date: classification.document_date,
                period_start: None,
                period_end: None,
                tax_year: classification.tax_year,
                fund_id: classification
                    .fund_code
                    .as_ref()
                    .map(|code| BxId::from_natural_key(&format!("fund:{code}")).as_uuid()),
                jurisdiction: classification.jurisdiction.clone(),
                variant: None,
                rendition_group: None,
                parent_document_key: None,
                classification_confidence: Some(Decimal::ONE),
                extraction_status: extraction_status.to_string(),
                page_count: text.as_ref().map(|text| text.pages.len() as i32),
                status: status.to_string(),
                reason: reason.clone(),
            },
        )
        .await?;
        if let Some(reason) = &reason {
            let (kind, severity) = if text.is_none() {
                ("unreadable", "warning")
            } else if crate::bx_wealth::classify::requires_single_fund(classification.family) {
                ("new_fund", "blocking")
            } else {
                ("classification", "warning")
            };
            insert_exception(
                pool,
                dataset_id,
                Some(&file.document_key),
                kind,
                severity,
                reason,
                &serde_json::json!({ "family": classification.family.as_str() }),
            )
            .await?;
            let run_status = if text.is_none() {
                "unreadable"
            } else {
                "unclassified"
            };
            record_run_document(
                pool,
                run_id,
                &file.document_key,
                run_status,
                Some(reason),
                &serde_json::json!({ "family": classification.family.as_str() }),
            )
            .await?;
            continue;
        }
        let Some(text) = text else { continue };
        let parsed = match parse_document(&classification, &text) {
            Ok(parsed) => parsed,
            Err(error) => {
                counts.failed += 1;
                let message = error.to_string();
                mark_document_exception(pool, dataset_id, &file.document_key, &message).await?;
                insert_exception(
                    pool,
                    dataset_id,
                    Some(&file.document_key),
                    "parse_error",
                    "blocking",
                    &message,
                    &serde_json::json!({ "family": classification.family.as_str() }),
                )
                .await?;
                record_run_document(
                    pool,
                    run_id,
                    &file.document_key,
                    "failed",
                    Some(&message),
                    &serde_json::json!({ "family": classification.family.as_str() }),
                )
                .await?;
                continue;
            }
        };
        if let Err(error) = stage_parsed(
            pool,
            dataset_id,
            file,
            &classification,
            parsed,
            &mut counts,
            &mut record_counts,
        )
        .await
        {
            counts.failed += 1;
            let message = error.to_string();
            mark_document_exception(pool, dataset_id, &file.document_key, &message).await?;
            insert_exception(
                pool,
                dataset_id,
                Some(&file.document_key),
                "staging_error",
                "blocking",
                &message,
                &serde_json::json!({ "family": classification.family.as_str() }),
            )
            .await?;
            record_run_document(
                pool,
                run_id,
                &file.document_key,
                "failed",
                Some(&message),
                &serde_json::json!({ "family": classification.family.as_str() }),
            )
            .await?;
            continue;
        }
        counts.extracted += 1;
        counts.imported += 1;
        record_run_document(
            pool,
            run_id,
            &file.document_key,
            "imported",
            None,
            &serde_json::json!({ "family": classification.family.as_str() }),
        )
        .await?;
    }

    let record_counts_value = serde_json::to_value(&record_counts)?;
    let mut totals = compute_totals(pool, dataset_id).await?;
    totals["import_counts"] = serde_json::to_value(&counts)?;
    stage_reconciliations(pool, dataset_id, &totals).await?;
    stage_k1_summary_reconciliations(pool, dataset_id).await?;
    stage_reissue_exceptions(pool, dataset_id, owner_id).await?;
    update_dataset_summary(pool, dataset_id, &record_counts_value, &totals).await?;

    let counts_json = serde_json::to_value(&counts)?;
    let outcome = if counts.unreadable > 0 || counts.failed > 0 {
        ImportOutcome::Partial
    } else {
        ImportOutcome::Complete
    };
    let status = match outcome {
        ImportOutcome::Complete => "complete",
        ImportOutcome::Partial => "partial",
        ImportOutcome::Failed => "failed",
    };
    finish_import_run(
        pool,
        run_id,
        status,
        "report",
        Some(&fingerprint),
        &counts_json,
        None,
    )
    .await?;
    Ok(ImportSummary {
        run_id,
        dataset_id,
        counts,
        outcome,
    })
}

async fn stage_reconciliations(
    pool: &PgPool,
    dataset_id: Uuid,
    totals: &serde_json::Value,
) -> Result<(), BxWealthError> {
    let q1_expected: Decimal = totals
        .get("q1_2026_net_distributions")
        .and_then(|value| value.as_str())
        .and_then(|value| value.parse().ok())
        .unwrap_or(Decimal::ZERO);
    let q1_actual: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM((payload->>'total_net_distribution')::numeric), 0)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'distribution'
           AND (payload->>'effective_date')::date BETWEEN '2026-01-01' AND '2026-03-31'",
    )
    .bind(dataset_id)
    .fetch_one(pool)
    .await?;
    let q1_source: Option<String> = sqlx::query_scalar(
        "SELECT source_document_key FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'ytd_distribution'
         ORDER BY (payload->>'as_of_date')::date DESC NULLS LAST LIMIT 1",
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await?;
    let q1_difference = q1_actual - q1_expected;
    insert_record(
        pool,
        dataset_id,
        "reconciliation",
        "reconciliation:q1-2026-ytd-distributions",
        &serde_json::json!({
            "subject_type": "distribution_total",
            "subject_key": "q1-2026-net",
            "expected": q1_expected.to_string(),
            "actual": q1_actual.to_string(),
            "difference": q1_difference.to_string(),
            "tolerance": "1",
            "status": if q1_difference.abs() <= Decimal::ONE { "pass" } else { "exception" },
            "source_document_key": q1_source,
            "source_page": 2,
            "details": { "period": "2026-Q1", "summary": "YTD distribution summary" },
        }),
        None,
    )
    .await?;

    let call_actual: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM((payload->>'total_amount_due')::numeric), 0)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'capital_call'
           AND payload->>'due_date' = '2026-02-23'",
    )
    .bind(dataset_id)
    .fetch_one(pool)
    .await?;
    let call_source: Option<String> = sqlx::query_scalar(
        "SELECT source_document_key FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'capital_call'
           AND payload->>'due_date' = '2026-02-23' LIMIT 1",
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await?;
    let call_difference = call_actual - Decimal::new(1_409_410, 2);
    insert_record(
        pool,
        dataset_id,
        "reconciliation",
        "reconciliation:capital-call-2026-02-23",
        &serde_json::json!({
            "subject_type": "capital_call_total",
            "subject_key": "2026-02-23",
            "expected": "14094.10",
            "actual": call_actual.to_string(),
            "difference": call_difference.to_string(),
            "tolerance": "1",
            "status": if call_difference.abs() <= Decimal::ONE { "pass" } else { "exception" },
            "source_document_key": call_source,
            "source_page": 3,
            "details": { "notice": "2026-02-23 capital call" },
        }),
        None,
    )
    .await?;
    Ok(())
}

/// Flag a document whose report identity already exists with different bytes.
///
/// The prior dataset is never mutated; the new document is staged as an
/// exception and the report names both document versions.
pub async fn stage_reissue_exceptions(
    pool: &PgPool,
    dataset_id: Uuid,
    owner_id: &str,
) -> Result<(), BxWealthError> {
    let prior: Vec<(String, String, String, i32)> = sqlx::query_as(
        "SELECT d.report_key, d.document_key, d.sha256, ds.version
         FROM bx_staged_documents d
         JOIN bx_staged_datasets ds ON ds.id = d.dataset_id
         WHERE ds.owner_id = $1 AND ds.id <> $2
           AND ds.status IN ('draft', 'approved', 'superseded')
         ORDER BY ds.version DESC",
    )
    .bind(owner_id)
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    let current: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT report_key, document_key, sha256 FROM bx_staged_documents
         WHERE dataset_id = $1",
    )
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    for (report_key, document_key, sha256) in current {
        let Some((_, prior_key, prior_sha, prior_version)) =
            prior.iter().find(|(prior_report, _, prior_sha, _)| {
                prior_report == &report_key && prior_sha != &sha256
            })
        else {
            continue;
        };
        sqlx::query(
            "UPDATE bx_staged_documents SET status = 'exception', reason = $3
             WHERE dataset_id = $1 AND document_key = $2",
        )
        .bind(dataset_id)
        .bind(&document_key)
        .bind(format!(
            "reissued document; prior version {prior_version} remains auditable"
        ))
        .execute(pool)
        .await?;
        insert_exception(
            pool,
            dataset_id,
            Some(&document_key),
            "reissue",
            "warning",
            "document was reissued with different content",
            &serde_json::json!({
                "report_key": report_key,
                "prior_document_key": prior_key,
                "prior_sha256": prior_sha,
                "current_sha256": sha256,
                "prior_dataset_version": prior_version,
            }),
        )
        .await?;
    }
    Ok(())
}

/// Reconcile each K-1 summary key total against the staged individual K-1s.
///
/// A summary key is only checked when at least one individual K-1 for the same
/// tax year (and fund, when the summary names one) reports that key.
pub async fn stage_k1_summary_reconciliations(
    pool: &PgPool,
    dataset_id: Uuid,
) -> Result<(), BxWealthError> {
    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT natural_key, payload FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'tax_record'",
    )
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    let mut summaries = Vec::new();
    let mut individuals = Vec::new();
    for (key, payload) in rows {
        match payload
            .get("document_type")
            .and_then(|value| value.as_str())
        {
            Some("k1_summary") => summaries.push((key, payload)),
            Some("schedule_k1") => individuals.push(payload),
            _ => {}
        }
    }
    for (summary_key, summary) in summaries {
        let tax_year = summary.get("tax_year").and_then(|value| value.as_i64());
        let fund_code = summary
            .get("fund_code")
            .and_then(|value| value.as_str())
            .map(|value| value.to_string());
        let Some(key_totals) = summary
            .get("key_totals")
            .and_then(|value| value.as_object())
        else {
            continue;
        };
        for (label, expected_value) in key_totals {
            let Some(expected) = expected_value
                .as_str()
                .and_then(|value| value.parse::<Decimal>().ok())
            else {
                continue;
            };
            let mut actual = Decimal::ZERO;
            let mut matched = 0usize;
            for individual in &individuals {
                if individual.get("tax_year").and_then(|value| value.as_i64()) != tax_year {
                    continue;
                }
                if let Some(fund) = &fund_code
                    && individual.get("fund_code").and_then(|value| value.as_str()) != Some(fund)
                {
                    continue;
                }
                let Some(individual_totals) = individual
                    .get("key_totals")
                    .and_then(|value| value.as_object())
                else {
                    continue;
                };
                if let Some(value) = individual_totals
                    .get(label)
                    .and_then(|value| value.as_str())
                    .and_then(|value| value.parse::<Decimal>().ok())
                {
                    actual += value;
                    matched += 1;
                }
            }
            if matched == 0 {
                continue;
            }
            let difference = expected - actual;
            insert_record(
                pool,
                dataset_id,
                "reconciliation",
                &format!(
                    "reconciliation:k1-summary:{}:{}:{}",
                    tax_year
                        .map(|year| year.to_string())
                        .unwrap_or_else(|| "undated".to_string()),
                    fund_code.as_deref().unwrap_or("portfolio"),
                    slug(label)
                ),
                &serde_json::json!({
                    "subject_type": "k1_summary_total",
                    "subject_key": label,
                    "expected": expected.to_string(),
                    "actual": actual.to_string(),
                    "difference": difference.to_string(),
                    "tolerance": "1",
                    "status": if difference.abs() <= Decimal::ONE { "pass" } else { "exception" },
                    "source_document_key": summary.get("source_document_key"),
                    "source_page": summary.get("source_page"),
                    "details": { "summary_record": summary_key, "matched_individuals": matched },
                }),
                None,
            )
            .await?;
        }
    }
    Ok(())
}

async fn compute_totals(
    pool: &PgPool,
    dataset_id: Uuid,
) -> Result<serde_json::Value, BxWealthError> {
    let latest_valuation_date: Option<chrono::NaiveDate> = sqlx::query_scalar(
        "SELECT MAX((payload->>'as_of_date')::date)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'valuation'",
    )
    .bind(dataset_id)
    .fetch_one(pool)
    .await?;
    let private_equity_unrealized_value: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM((payload->>'total_unrealized_value')::numeric), 0)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'valuation'
           AND ($2::date IS NULL OR (payload->>'as_of_date')::date = $2)",
    )
    .bind(dataset_id)
    .bind(latest_valuation_date)
    .fetch_one(pool)
    .await?;
    let capital_call_2026_02_23: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM((payload->>'total_amount_due')::numeric), 0)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'capital_call'
           AND payload->>'due_date' = '2026-02-23'",
    )
    .bind(dataset_id)
    .fetch_one(pool)
    .await?;
    let latest_ytd_date: Option<chrono::NaiveDate> = sqlx::query_scalar(
        "SELECT MAX((payload->>'as_of_date')::date)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'ytd_distribution'
           AND (payload->>'as_of_date')::date <= '2026-03-31'",
    )
    .bind(dataset_id)
    .fetch_one(pool)
    .await?;
    let q1_2026_net_distributions: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM((payload->>'net_distribution')::numeric), 0)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'ytd_distribution'
           AND ($2::date IS NULL OR (payload->>'as_of_date')::date = $2)",
    )
    .bind(dataset_id)
    .bind(latest_ytd_date)
    .fetch_one(pool)
    .await?;
    type BxSnapshotRow = (Option<chrono::NaiveDate>, Decimal, Decimal);
    let bx_snapshot: Option<BxSnapshotRow> = sqlx::query_as(
        "SELECT (payload->>'as_of_date')::date,
                COALESCE((payload->>'total_awards_settled')::numeric, 0),
                COALESCE((payload->>'total_value')::numeric, 0)
         FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'bx_equity_snapshot'
         ORDER BY (payload->>'as_of_date')::date DESC NULLS LAST
         LIMIT 1",
    )
    .bind(dataset_id)
    .fetch_optional(pool)
    .await?;
    let (bx_as_of, bx_units, bx_value) =
        bx_snapshot.unwrap_or((None, Decimal::ZERO, Decimal::ZERO));
    let root_reported_value = private_equity_unrealized_value + bx_value;
    Ok(serde_json::json!({
        "private_equity_unrealized_value": private_equity_unrealized_value.to_string(),
        "bx_equity_units": bx_units.to_string(),
        "bx_equity_value": bx_value.to_string(),
        "root_reported_value": root_reported_value.to_string(),
        "capital_call_2026_02_23": capital_call_2026_02_23.to_string(),
        "q1_2026_net_distributions": q1_2026_net_distributions.to_string(),
        "latest_valuation_date": latest_valuation_date.map(|date| date.to_string()),
        "latest_bx_equity_date": bx_as_of.map(|date| date.to_string()),
    }))
}

fn report_key(file: &CorpusFile, classification: &Classification) -> String {
    format!(
        "{}:{}:{}:{}:{}",
        classification.family.as_str(),
        classification.fund_code.as_deref().unwrap_or("portfolio"),
        classification
            .document_date
            .map(|date| date.to_string())
            .or_else(|| classification.tax_year.map(|year| year.to_string()))
            .unwrap_or_else(|| "undated".to_string()),
        classification
            .jurisdiction
            .as_deref()
            .unwrap_or("portfolio"),
        file.original_filename
    )
}

fn extract_document(root: &Path, file: &CorpusFile) -> Result<DocumentText, BxWealthError> {
    let path = root.join(&file.relative_path);
    match file.mime_type.as_str() {
        "application/pdf" => pdf::extract_pdf(&path),
        "application/vnd.ms-excel"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
            let workbook = spreadsheet::extract_spreadsheet(&path)?;
            Ok(DocumentText {
                pages: workbook
                    .sheets
                    .iter()
                    .enumerate()
                    .map(|(index, sheet)| TextPage {
                        page: index as u32 + 1,
                        text: sheet
                            .rows
                            .iter()
                            .map(|row| crate::bx_wealth::extract::text::row_line(row))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    })
                    .collect(),
            })
        }
        _ => Err(BxWealthError::UnreadableDocument {
            document_key: file.document_key.clone(),
            reason: format!("unsupported MIME type {}", file.mime_type),
        }),
    }
}

async fn stage_reference_hierarchy(
    pool: &PgPool,
    dataset_id: Uuid,
    record_counts: &mut std::collections::BTreeMap<String, u64>,
) -> Result<(), BxWealthError> {
    for fund in FUNDS {
        insert_record(
            pool,
            dataset_id,
            "fund",
            &format!("fund:{}", fund.short_code),
            &serde_json::json!({
                "short_code": fund.short_code,
                "legal_name": fund.legal_name,
                "strategy": fund.strategy,
                "status": "active",
            }),
            None,
        )
        .await?;
        *record_counts.entry("fund".to_string()).or_insert(0) += 1;
    }
    type PortfolioNode = (
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
        Option<&'static str>,
    );
    let nodes: [PortfolioNode; 7] = [
        (
            "portfolio:root",
            "BX Wealth — Lior Nevo",
            "root",
            None,
            None,
        ),
        (
            "portfolio:strategy:real-estate",
            "Real Estate",
            "strategy",
            None,
            Some("real_estate"),
        ),
        (
            "portfolio:strategy:private-equity",
            "Private Equity",
            "strategy",
            None,
            Some("private_equity"),
        ),
        (
            "portfolio:strategy:tactical-opportunities",
            "Tactical Opportunities",
            "strategy",
            None,
            Some("tactical_opportunities"),
        ),
        (
            "portfolio:strategy:growth-equity",
            "Growth Equity",
            "strategy",
            None,
            Some("growth_equity"),
        ),
        (
            "portfolio:strategy:life-sciences",
            "Life Sciences",
            "strategy",
            None,
            Some("life_sciences"),
        ),
        (
            "portfolio:bx-units",
            "BX Units",
            "corporate_equity",
            None,
            Some("corporate_equity"),
        ),
    ];
    for (key, name, kind, fund_code, strategy) in nodes {
        insert_record(
            pool,
            dataset_id,
            "portfolio_node",
            key,
            &serde_json::json!({
                "key": key,
                "name": name,
                "node_kind": kind,
                "fund_code": fund_code,
                "strategy": strategy,
            }),
            None,
        )
        .await?;
        *record_counts
            .entry("portfolio_node".to_string())
            .or_insert(0) += 1;
    }
    for fund in FUNDS {
        insert_record(
            pool,
            dataset_id,
            "portfolio_node",
            &format!("portfolio:fund:{}", fund.short_code),
            &serde_json::json!({
                "key": format!("portfolio:fund:{}", fund.short_code),
                "name": fund.short_code,
                "node_kind": "fund",
                "fund_code": fund.short_code,
                "strategy": fund.strategy,
            }),
            None,
        )
        .await?;
        *record_counts
            .entry("portfolio_node".to_string())
            .or_insert(0) += 1;
        insert_record(
            pool,
            dataset_id,
            "asset",
            &format!("asset:fund:{}", fund.short_code),
            &serde_json::json!({
                "asset_key": format!("asset:fund:{}", fund.short_code),
                "asset_kind": "fund_interest",
                "fund_code": fund.short_code,
            }),
            None,
        )
        .await?;
        *record_counts.entry("asset".to_string()).or_insert(0) += 1;
    }
    insert_record(
        pool,
        dataset_id,
        "asset",
        "asset:bx-units",
        &serde_json::json!({
            "asset_key": "asset:bx-units",
            "asset_kind": "bx_units",
        }),
        None,
    )
    .await?;
    *record_counts.entry("asset".to_string()).or_insert(0) += 1;
    Ok(())
}

async fn stage_parsed(
    pool: &PgPool,
    dataset_id: Uuid,
    file: &CorpusFile,
    classification: &Classification,
    parsed: ParsedFamily,
    counts: &mut ImportCounts,
    record_counts: &mut std::collections::BTreeMap<String, u64>,
) -> Result<(), BxWealthError> {
    if classification.family.is_tax()
        && let Some(year) = classification.tax_year
    {
        *counts.tax_by_year.entry(year).or_insert(0) += 1;
    }
    match parsed {
        ParsedFamily::CapitalCall(call) => {
            let effective_date = call
                .due_date
                .or(call.notice_date)
                .or(classification.document_date);
            let notice_date = call
                .notice_date
                .or(call.due_date)
                .or(classification.document_date);
            let printed_total = call.total_amount_due;
            let mut by_fund: std::collections::BTreeMap<
                String,
                Vec<crate::bx_wealth::parse::ParsedContribution>,
            > = std::collections::BTreeMap::new();
            for contribution in call.contributions {
                by_fund
                    .entry(contribution.fund_code.clone())
                    .or_default()
                    .push(contribution);
            }
            for (fund_code, rows) in &by_fund {
                let label = if fund_code.is_empty() {
                    "program"
                } else {
                    fund_code
                };
                let capital_call_key = format!(
                    "capital-call:{}:{}:{}",
                    label,
                    effective_date
                        .map(|date| date.to_string())
                        .unwrap_or_else(|| "undated".to_string()),
                    file.document_key
                );
                let sum = |select: fn(&crate::bx_wealth::parse::ParsedContribution) -> Decimal| {
                    rows.iter().map(select).sum::<Decimal>()
                };
                let carried = sum(|row| row.carried_interest);
                let mandatory = sum(|row| row.mandatory_investment);
                let optional = sum(|row| row.optional_side_by_side);
                let total_capital = sum(|row| row.total_capital_investment);
                let financing = sum(|row| row.financing_amount);
                // A single-fund notice prints one total; use it so a missed
                // row becomes a reconciliation exception instead of a
                // silently smaller call. Multi-fund notices reconcile on the
                // sum of their per-fund records.
                let total_due = if by_fund.len() == 1 {
                    printed_total.unwrap_or_else(|| sum(|row| row.amount))
                } else {
                    sum(|row| row.amount)
                };
                insert_record(
                    pool,
                    dataset_id,
                    "capital_call",
                    &capital_call_key,
                    &serde_json::json!({
                        "fund_code": if fund_code.is_empty() { None } else { Some(fund_code) },
                        "notice_date": notice_date,
                        "due_date": effective_date,
                        "carried_interest": carried.to_string(),
                        "mandatory_investment": mandatory.to_string(),
                        "optional_side_by_side": optional.to_string(),
                        "total_capital_investment": total_capital.to_string(),
                        "financing_amount": financing.to_string(),
                        "total_amount_due": total_due.to_string(),
                        "currency": "USD",
                        "source_document_key": file.document_key,
                        "source_page": rows.first().map(|row| row.source_page).unwrap_or(1),
                    }),
                    Some((
                        &file.document_key,
                        rows.first().map(|row| row.source_page).unwrap_or(1),
                    )),
                )
                .await?;
                *record_counts.entry("capital_call".to_string()).or_insert(0) += 1;
                counts.records.insert(
                    "capital_call".to_string(),
                    counts.records.get("capital_call").copied().unwrap_or(0) + 1,
                );
                for contribution in rows {
                    let investment_key = slug(&contribution.investment_name);
                    let natural_key = format!(
                        "contribution:{}:{}:{}:{}:{}:{}",
                        file.document_key,
                        fund_code,
                        contribution.amount_type,
                        investment_key,
                        contribution.source_page,
                        contribution.amount
                    );
                    insert_record(
                        pool,
                        dataset_id,
                        "contribution",
                        &natural_key,
                        &serde_json::json!({
                            "capital_call_key": capital_call_key,
                            "fund_code": if fund_code.is_empty() { None } else { Some(fund_code) },
                            "portfolio_key": if fund_code.is_empty() {
                                "portfolio:root".to_string()
                            } else {
                                format!("portfolio:fund:{fund_code}")
                            },
                            "investment_key": investment_key,
                            "investment_name": contribution.investment_name,
                            "investment_date": contribution.investment_date,
                            "election_period": contribution.election_period,
                            "effective_date": effective_date,
                            "source_line": contribution.source_page.to_string(),
                            "amount": contribution.amount.to_string(),
                            "amount_type": if fund_code.is_empty() {
                                "other".to_string()
                            } else {
                                contribution.amount_type.clone()
                            },
                            "currency": "USD",
                            "source_document_key": file.document_key,
                            "source_page": contribution.source_page,
                        }),
                        Some((&file.document_key, contribution.source_page)),
                    )
                    .await?;
                    counts.records.insert(
                        "contribution".to_string(),
                        counts.records.get("contribution").copied().unwrap_or(0) + 1,
                    );
                    *record_counts.entry("contribution".to_string()).or_insert(0) += 1;
                }
            }
            counts.records.insert(
                "capital_call_notice".to_string(),
                counts
                    .records
                    .get("capital_call_notice")
                    .copied()
                    .unwrap_or(0)
                    + 1,
            );
        }
        ParsedFamily::Distribution(rows) => {
            for row in rows {
                stage_distribution(pool, dataset_id, file, row, counts, record_counts).await?;
            }
        }
        ParsedFamily::InvestorStatement(rows) => {
            for row in rows {
                stage_valuation(
                    pool,
                    dataset_id,
                    file,
                    classification,
                    row,
                    counts,
                    record_counts,
                )
                .await?;
            }
        }
        ParsedFamily::Ytd(ytd) => {
            let as_of = ytd.as_of_date.or(classification.document_date);
            for row in ytd.rows {
                let natural_key = format!(
                    "ytd:{}:{}:{}",
                    as_of
                        .map(|date| date.to_string())
                        .unwrap_or_else(|| "undated".to_string()),
                    row.fund_code,
                    row.distribution_date
                        .map(|date| date.to_string())
                        .unwrap_or_else(|| "undated".to_string())
                );
                insert_record(
                    pool,
                    dataset_id,
                    "ytd_distribution",
                    &natural_key,
                    &serde_json::json!({
                        "fund_code": row.fund_code,
                        "as_of_date": as_of,
                        "distribution_date": row.distribution_date,
                        "net_distribution": row.net_distribution.to_string(),
                        "currency": "USD",
                        "source_document_key": file.document_key,
                        "source_page": 1,
                    }),
                    Some((&file.document_key, 1)),
                )
                .await?;
                counts.records.insert(
                    "ytd_distribution".to_string(),
                    counts.records.get("ytd_distribution").copied().unwrap_or(0) + 1,
                );
                *record_counts
                    .entry("ytd_distribution".to_string())
                    .or_insert(0) += 1;
            }
        }
        ParsedFamily::BxEquity(statement) => {
            let as_of = statement.as_of_date.or(classification.document_date);
            let as_of_key = as_of
                .map(|date| date.to_string())
                .unwrap_or_else(|| "undated".to_string());
            let snapshot_key = format!("bx-equity-snapshot:{as_of_key}");
            insert_record(
                pool,
                dataset_id,
                "bx_equity_snapshot",
                &snapshot_key,
                &serde_json::json!({
                    "portfolio_key": "portfolio:bx-units",
                    "as_of_date": as_of,
                    "units_granted": statement.units_granted.to_string(),
                    "gross_withheld_for_taxes": statement.gross_withheld_for_taxes.to_string(),
                    "net_units": statement.net_units.to_string(),
                    "unvested_units": statement.unvested_units.to_string(),
                    "vested_restricted_units": statement.vested_restricted_units.to_string(),
                    "total_awards_settled": statement.total_awards_settled.to_string(),
                    "value_per_unit": statement.value_per_unit.to_string(),
                    "total_value": statement.total_value.to_string(),
                    "currency": "USD",
                    "source_document_key": file.document_key,
                    "source_page": 1,
                }),
                Some((&file.document_key, 1)),
            )
            .await?;
            counts.records.insert(
                "bx_equity_snapshot".to_string(),
                counts
                    .records
                    .get("bx_equity_snapshot")
                    .copied()
                    .unwrap_or(0)
                    + 1,
            );
            *record_counts
                .entry("bx_equity_snapshot".to_string())
                .or_insert(0) += 1;
            for (index, award) in statement.awards.iter().enumerate() {
                let key = format!(
                    "bx-equity-award:{as_of_key}:{}:{}",
                    slug(&award.award_name),
                    index
                );
                insert_record(
                    pool,
                    dataset_id,
                    "bx_equity_award",
                    &key,
                    &serde_json::json!({
                        "snapshot_key": snapshot_key,
                        "award_name": award.award_name,
                        "award_date": award.award_date,
                        "units_granted": award.units_granted.to_string(),
                        "gross_withheld_for_taxes": award.gross_withheld_for_taxes.to_string(),
                        "net_units": award.net_units.to_string(),
                        "unvested_units": award.unvested_units.to_string(),
                        "vested_units": award.vested_units.to_string(),
                        "vested_restricted_units": award.vested_restricted_units.to_string(),
                        "total_awards_settled": award.total_awards_settled.to_string(),
                        "sort_order": index,
                        "source_document_key": file.document_key,
                        "source_page": 1,
                    }),
                    Some((&file.document_key, 1)),
                )
                .await?;
                counts.records.insert(
                    "bx_equity_award".to_string(),
                    counts.records.get("bx_equity_award").copied().unwrap_or(0) + 1,
                );
                *record_counts
                    .entry("bx_equity_award".to_string())
                    .or_insert(0) += 1;
            }
            for distribution in statement.distributions {
                let key = format!(
                    "bx-equity-distribution:{}:{}",
                    distribution
                        .effective_date
                        .map(|date| date.to_string())
                        .unwrap_or_else(|| "undated".to_string()),
                    distribution.payment_source
                );
                insert_record(
                    pool,
                    dataset_id,
                    "bx_equity_distribution",
                    &key,
                    &serde_json::json!({
                        "portfolio_key": "portfolio:bx-units",
                        "effective_date": distribution.effective_date,
                        "units_entitled": distribution.units_entitled.to_string(),
                        "distribution_per_unit": distribution.distribution_per_unit.to_string(),
                        "gross_amount": distribution.gross_amount.to_string(),
                        "net_amount": distribution.net_amount.to_string(),
                        "payment_source": distribution.payment_source,
                        "currency": "USD",
                        "source_document_key": file.document_key,
                        "source_page": 3,
                    }),
                    Some((&file.document_key, 3)),
                )
                .await?;
                counts.records.insert(
                    "bx_equity_distribution".to_string(),
                    counts
                        .records
                        .get("bx_equity_distribution")
                        .copied()
                        .unwrap_or(0)
                        + 1,
                );
                *record_counts
                    .entry("bx_equity_distribution".to_string())
                    .or_insert(0) += 1;
            }
        }
        ParsedFamily::BxDistribution(account) => {
            let as_of = account.effective_date.or(classification.document_date);
            let key = format!(
                "bx-account-distribution:{}:{}",
                as_of
                    .map(|date| date.to_string())
                    .unwrap_or_else(|| "undated".to_string()),
                file.document_key
            );
            let payment_sources: Vec<serde_json::Value> = account
                .payment_sources
                .iter()
                .map(|(name, amount)| {
                    serde_json::json!({ "name": name, "amount": amount.to_string() })
                })
                .collect();
            insert_record(
                pool,
                dataset_id,
                "bx_equity_distribution",
                &key,
                &serde_json::json!({
                    "portfolio_key": "portfolio:bx-units",
                    "effective_date": as_of,
                    "units_entitled": account.total_units.to_string(),
                    "delivered_units": account.delivered_units.to_string(),
                    "undelivered_units": account.undelivered_units.to_string(),
                    "distribution_per_unit": account.distribution_per_unit.to_string(),
                    "gross_amount": account.gross_amount.to_string(),
                    "net_amount": account.net_amount.to_string(),
                    "net_common_amount": account.net_common_amount.to_string(),
                    "payment_sources": payment_sources,
                    "currency": "USD",
                    "source_document_key": file.document_key,
                    "source_page": 1,
                }),
                Some((&file.document_key, 1)),
            )
            .await?;
            counts.records.insert(
                "bx_equity_distribution".to_string(),
                counts
                    .records
                    .get("bx_equity_distribution")
                    .copied()
                    .unwrap_or(0)
                    + 1,
            );
            *record_counts
                .entry("bx_equity_distribution".to_string())
                .or_insert(0) += 1;
        }
        ParsedFamily::Tax(tax) => {
            let tax_year = classification.tax_year;
            let fund_code = classification.fund_code.clone();
            let tax_key = format!(
                "tax:{}:{}:{}:{}",
                tax_year
                    .map(|year| year.to_string())
                    .unwrap_or_else(|| "undated".to_string()),
                fund_code.as_deref().unwrap_or("portfolio"),
                classification.family.as_str(),
                file.document_key
            );
            let key_totals: serde_json::Map<String, serde_json::Value> = tax
                .key_totals
                .iter()
                .map(|(key, value)| (key.clone(), serde_json::Value::String(value.to_string())))
                .collect();
            insert_record(
                pool,
                dataset_id,
                "tax_record",
                &tax_key,
                &serde_json::json!({
                    "tax_year": tax_year,
                    "fund_code": fund_code,
                    "document_type": classification.family.as_str(),
                    "jurisdiction": classification.jurisdiction,
                    "form_type": tax.form_type,
                    "partner_reference": tax.partner_reference,
                    "key_totals": key_totals,
                    "currency": "USD",
                    "source_document_key": file.document_key,
                    "source_page": 1,
                }),
                Some((&file.document_key, 1)),
            )
            .await?;
            counts.records.insert(
                "tax_record".to_string(),
                counts.records.get("tax_record").copied().unwrap_or(0) + 1,
            );
            *record_counts.entry("tax_record".to_string()).or_insert(0) += 1;
            for line in tax.line_items {
                let key = format!("{tax_key}:{}", line.line_id);
                insert_record(
                    pool,
                    dataset_id,
                    "tax_line_item",
                    &key,
                    &serde_json::json!({
                        "tax_record_key": tax_key,
                        "line_id": line.line_id,
                        "line_box": line.line_box,
                        "line_description": line.line_description,
                        "country_code": serde_json::Value::Null,
                        "amount": line.amount.to_string(),
                        "sort_order": line.sort_order,
                        "source_document_key": file.document_key,
                        "source_page": 1,
                    }),
                    Some((&file.document_key, 1)),
                )
                .await?;
                counts.records.insert(
                    "tax_line_item".to_string(),
                    counts.records.get("tax_line_item").copied().unwrap_or(0) + 1,
                );
                *record_counts
                    .entry("tax_line_item".to_string())
                    .or_insert(0) += 1;
            }
        }
        ParsedFamily::Unsupported => {}
    }
    Ok(())
}

async fn stage_distribution(
    pool: &PgPool,
    dataset_id: Uuid,
    file: &CorpusFile,
    row: ParsedDistribution,
    counts: &mut ImportCounts,
    record_counts: &mut std::collections::BTreeMap<String, u64>,
) -> Result<(), BxWealthError> {
    let investment_key = slug(&row.investment_name);
    let natural_key = format!(
        "distribution:{}:{}:{}:{}:{}",
        row.fund_code,
        row.effective_date
            .map(|date| date.to_string())
            .unwrap_or_else(|| "undated".to_string()),
        investment_key,
        row.source_page,
        row.line_index
    );
    insert_record(
        pool,
        dataset_id,
        "distribution",
        &natural_key,
        &serde_json::json!({
            "fund_code": row.fund_code,
            "portfolio_key": format!("portfolio:fund:{}", row.fund_code),
            "investment_key": investment_key,
            "investment_name": row.investment_name,
            "effective_date": row.effective_date,
            "return_of_capital": row.components.return_of_capital.to_string(),
            "gain_on_investment": row.components.gain_on_investment.to_string(),
            "current_income": row.components.current_income.to_string(),
            "gross_performance_fees": row.components.gross_performance_fees.to_string(),
            "performance_fee_adjustments": row.components.performance_fee_adjustments.to_string(),
            "subtotal_gross_distribution": row.components.subtotal_gross_distribution.to_string(),
            "holdback": row.components.holdback.to_string(),
            "firm_pending_third_party_loans": row.components.firm_pending_third_party_loans.to_string(),
            "third_party_loan": row.components.third_party_loan.to_string(),
            "ptet_withholding": row.components.ptet_withholding.to_string(),
            "other_withholding": row.components.other_withholding.to_string(),
            "total_net_distribution": row.components.total_net_distribution.to_string(),
            "currency": "USD",
            "source_document_key": file.document_key,
            "source_page": row.source_page,
        }),
        Some((&file.document_key, row.source_page)),
    )
    .await?;
    counts.records.insert(
        "distribution".to_string(),
        counts.records.get("distribution").copied().unwrap_or(0) + 1,
    );
    *record_counts.entry("distribution".to_string()).or_insert(0) += 1;
    for withholding in row.withholdings {
        let key = format!(
            "{natural_key}:{}:{}",
            withholding.jurisdiction, withholding.withholding_type
        );
        insert_record(
            pool,
            dataset_id,
            "distribution_withholding",
            &key,
            &serde_json::json!({
                "distribution_key": natural_key,
                "jurisdiction": withholding.jurisdiction,
                "withholding_type": withholding.withholding_type,
                "amount": withholding.amount.to_string(),
                "source_document_key": file.document_key,
                "source_page": row.source_page,
            }),
            Some((&file.document_key, row.source_page)),
        )
        .await?;
        counts.records.insert(
            "distribution_withholding".to_string(),
            counts
                .records
                .get("distribution_withholding")
                .copied()
                .unwrap_or(0)
                + 1,
        );
        *record_counts
            .entry("distribution_withholding".to_string())
            .or_insert(0) += 1;
    }
    Ok(())
}

async fn stage_valuation(
    pool: &PgPool,
    dataset_id: Uuid,
    file: &CorpusFile,
    classification: &Classification,
    row: ParsedValuation,
    counts: &mut ImportCounts,
    record_counts: &mut std::collections::BTreeMap<String, u64>,
) -> Result<(), BxWealthError> {
    let as_of = row
        .as_of_date
        .or(classification.document_date)
        .unwrap_or_else(|| Utc::now().date_naive());
    let natural_key = format!("valuation:{}:{}", row.fund_code, as_of);
    insert_record(
        pool,
        dataset_id,
        "valuation",
        &natural_key,
        &serde_json::json!({
            "fund_code": row.fund_code,
            "portfolio_key": format!("portfolio:fund:{}", row.fund_code),
            "as_of_date": as_of,
            "carried_interest": row.carried_interest.to_string(),
            "mandatory_commitment": row.mandatory_commitment.to_string(),
            "optional_side_by_side": row.optional_side_by_side.to_string(),
            "total_remaining_invested_capital": row.total_remaining_invested_capital.to_string(),
            "firm_pending_third_party_loans": row.firm_pending_third_party_loans.to_string(),
            "third_party_loan": row.third_party_loan.to_string(),
            "total_net_invested": row.total_net_invested.to_string(),
            "unrealized_invested_capital": row.unrealized_invested_capital.to_string(),
            "unrealized_carried_interest": row.unrealized_carried_interest.to_string(),
            "total_unrealized_value": row.total_unrealized_value.to_string(),
            "currency": "USD",
            "source_document_key": file.document_key,
            "source_page": row.source_page,
        }),
        Some((&file.document_key, row.source_page)),
    )
    .await?;
    counts.records.insert(
        "valuation".to_string(),
        counts.records.get("valuation").copied().unwrap_or(0) + 1,
    );
    *record_counts.entry("valuation".to_string()).or_insert(0) += 1;
    Ok(())
}

async fn insert_record(
    pool: &PgPool,
    dataset_id: Uuid,
    record_type: &str,
    natural_key: &str,
    payload: &serde_json::Value,
    source: Option<(&str, i32)>,
) -> Result<(), BxWealthError> {
    insert_staged_record(
        pool,
        dataset_id,
        &NewStagedRecord {
            record_type: record_type.to_string(),
            natural_key: natural_key.to_string(),
            payload: payload.clone(),
            source_document_key: source.map(|(key, _)| key.to_string()),
            source_page: source.map(|(_, page)| page),
            status: "staged".to_string(),
            reason: None,
        },
    )
    .await?;
    Ok(())
}

fn slug(value: &str) -> String {
    let slug = value
        .to_lowercase()
        .chars()
        .map(|character| {
            if character.is_alphanumeric() {
                character
            } else {
                '-'
            }
        })
        .collect::<String>();
    let slug = slug
        .split('-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "line".to_string()
    } else {
        slug
    }
}

/// Convenience type for a date that may be absent.
pub type MaybeDate = Option<NaiveDate>;
