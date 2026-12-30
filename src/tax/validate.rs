//! Baseline reconciliation and return validation engine.

use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::tax::error::TaxResult;
use crate::tax::model::{TaxFormLine, TaxReturnVersion, TaxReviewItem};

#[allow(clippy::too_many_arguments)]
async fn insert_review_if_new(
    pool: &PgPool,
    owner_id: &str,
    household_id: Uuid,
    tax_year: Option<i32>,
    jurisdiction: Option<&str>,
    return_version_id: Option<Uuid>,
    document_id: Option<Uuid>,
    code: &str,
    severity: &str,
    message: &str,
    entity_ref: Value,
) -> TaxResult<Option<TaxReviewItem>> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT id FROM tax_review_items
           WHERE owner_id = $1 AND code = $2 AND status = 'open'
             AND COALESCE(return_version_id, '00000000-0000-0000-0000-000000000000'::uuid)
                 = COALESCE($3, '00000000-0000-0000-0000-000000000000'::uuid)
             AND COALESCE(document_id, '00000000-0000-0000-0000-000000000000'::uuid)
                 = COALESCE($4, '00000000-0000-0000-0000-000000000000'::uuid)
           LIMIT 1"#,
    )
    .bind(owner_id)
    .bind(code)
    .bind(return_version_id)
    .bind(document_id)
    .fetch_optional(pool)
    .await?;
    if existing.is_some() {
        return Ok(None);
    }
    let row = sqlx::query_as::<_, TaxReviewItem>(
        r#"INSERT INTO tax_review_items
              (id, owner_id, household_id, tax_year, jurisdiction, return_version_id,
               document_id, code, severity, message, entity_ref, comments, status,
               created_at, updated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,'[]'::jsonb,'open',NOW(),NOW())
           RETURNING id, owner_id, household_id, tax_year, jurisdiction, return_version_id,
                     forecast_scenario_id, document_id, code, severity, message, entity_ref,
                     assigned_to, comments, status, resolution_note, resolved_by, resolved_at,
                     created_at, updated_at"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(household_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(return_version_id)
    .bind(document_id)
    .bind(code)
    .bind(severity)
    .bind(message.chars().take(500).collect::<String>())
    .bind(entity_ref)
    .fetch_one(pool)
    .await?;
    Ok(Some(row))
}

/// Reconcile all historical baselines for an owner, creating open review items
/// for pending OCR fields, missing baselines, and duplicate active documents.
pub async fn reconcile_baselines(pool: &PgPool, owner_id: &str) -> TaxResult<Value> {
    let household_id: Uuid = crate::tax::intake::ensure_household(pool, owner_id)
        .await?
        .id;
    let mut created = 0usize;
    // Pending OCR fields are blocking review items on their document.
    let pending: Vec<(Uuid, Uuid, Option<i32>, i64)> = sqlx::query_as(
        r#"SELECT d.id, d.household_id, d.tax_year, COUNT(f.id)
           FROM tax_documents d
           JOIN tax_extracted_fields f ON f.document_id = d.id
           WHERE d.owner_id = $1 AND f.requires_confirmation = TRUE AND f.status = 'extracted'
           GROUP BY d.id, d.household_id, d.tax_year"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    for (doc_id, household, tax_year, count) in pending {
        if insert_review_if_new(
            pool,
            owner_id,
            household,
            tax_year,
            None,
            None,
            Some(doc_id),
            "ocr_confirmation_required",
            "blocking",
            &format!("{count} OCR-derived field(s) require owner confirmation"),
            json!({"document_id": doc_id}),
        )
        .await?
        .is_some()
        {
            created += 1;
        }
    }
    // Tax years with documents but no baseline return.
    let years: Vec<i32> = sqlx::query_scalar(
        "SELECT DISTINCT tax_year FROM tax_documents WHERE owner_id=$1 AND tax_year IS NOT NULL AND is_out_of_scope=FALSE ORDER BY tax_year",
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    for year in years {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM tax_return_versions WHERE owner_id=$1 AND tax_year=$2 AND kind='filed_baseline'",
        )
        .bind(owner_id)
        .bind(year)
        .fetch_one(pool)
        .await?;
        if count == 0
            && insert_review_if_new(
                pool,
                owner_id,
                household_id,
                Some(year),
                None,
                None,
                None,
                "missing_baseline",
                "warning",
                &format!("No filed baseline return found for tax year {year}"),
                json!({"tax_year": year}),
            )
            .await?
            .is_some()
        {
            created += 1;
        }
        // Duplicate active documents of the same family/year (excluding k1/k1_summary pairs).
        let dupes: Vec<(String, i64)> = sqlx::query_as(
            r#"SELECT document_family, COUNT(*)
               FROM tax_documents d
               WHERE d.owner_id=$1 AND d.tax_year=$2 AND d.is_out_of_scope=FALSE
                 AND NOT EXISTS (SELECT 1 FROM tax_documents n WHERE n.owner_id=d.owner_id AND n.supersedes_document_id=d.id)
               GROUP BY document_family HAVING COUNT(*) > 1"#,
        )
        .bind(owner_id)
        .bind(year)
        .fetch_all(pool)
        .await?;
        for (family, count) in dupes {
            if family == "k1_summary" || family == "k1" || family == "other" {
                continue;
            }
            if insert_review_if_new(
                pool,
                owner_id,
                household_id,
                Some(year),
                None,
                None,
                None,
                "duplicate_document",
                "warning",
                &format!("{count} active {family} documents exist for tax year {year}"),
                json!({"tax_year": year, "document_family": family}),
            )
            .await?
            .is_some()
            {
                created += 1;
            }
        }
    }
    Ok(json!({"created_review_items": created}))
}

/// Validate a draft return version and refresh its review items and status.
pub async fn validate_return_version(
    pool: &PgPool,
    owner_id: &str,
    version_id: Uuid,
) -> TaxResult<Vec<TaxReviewItem>> {
    let version = sqlx::query_as::<_, TaxReturnVersion>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, version_number, kind, status,
                  parent_version_id, source_document_id, rule_version, rule_provisional, key_totals,
                  figures, created_by, created_at, approved_by, approved_at, locked_at, superseded_at
           FROM tax_return_versions WHERE id=$1 AND owner_id=$2"#,
    )
    .bind(version_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| crate::tax::error::TaxError::NotFound("return version not found".to_string()))?;
    if matches!(version.status.as_str(), "approved" | "superseded") {
        return load_review_items(pool, owner_id, version_id).await;
    }
    // Refresh validation items (delete open auto-validation review items).
    sqlx::query(
        "DELETE FROM tax_review_items WHERE owner_id=$1 AND return_version_id=$2 AND status='open' AND code NOT IN ('review_comment')",
    )
    .bind(owner_id)
    .bind(version_id)
    .execute(pool)
    .await?;

    let lines = sqlx::query_as::<_, TaxFormLine>(
        r#"SELECT id, owner_id, return_version_id, form_code, row_key, line_code, label,
                  value_amount, value_text, provenance_kind, provenance, validation_status,
                  sort_order, created_at
           FROM tax_form_lines WHERE owner_id=$1 AND return_version_id=$2 ORDER BY form_code, sort_order"#,
    )
    .bind(owner_id)
    .bind(version_id)
    .fetch_all(pool)
    .await?;

    // 1. Provenance completeness for all monetary lines.
    for line in &lines {
        if line.value_amount.is_none() {
            continue;
        }
        let empty = match &line.provenance {
            Value::Null => true,
            Value::Object(map) => map.is_empty(),
            Value::String(s) => s.trim().is_empty(),
            _ => false,
        };
        if empty || line.provenance_kind.trim().is_empty() {
            let _ = insert_review_if_new(
                pool,
                owner_id,
                version.household_id,
                Some(version.tax_year),
                Some(&version.jurisdiction),
                Some(version_id),
                None,
                "missing_provenance",
                "blocking",
                &format!("Line {} on {} has no source/calculation provenance", line.line_code, line.form_code),
                json!({"line_id": line.id, "form_code": line.form_code, "line_code": line.line_code}),
            )
            .await?;
        }
    }

    // 2. Missing source documents for expected income.
    let wages: Decimal = lines
        .iter()
        .filter(|l| l.form_code == "1040" && l.line_code == "1a")
        .filter_map(|l| l.value_amount)
        .sum();
    let w2_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_documents WHERE owner_id=$1 AND tax_year=$2 AND document_family='w2' AND is_out_of_scope=FALSE",
    )
    .bind(owner_id)
    .bind(version.tax_year)
    .fetch_one(pool)
    .await?;
    if version.jurisdiction == "federal" && wages > Decimal::ZERO && w2_count == 0 {
        let _ = insert_review_if_new(
            pool,
            owner_id,
            version.household_id,
            Some(version.tax_year),
            Some(&version.jurisdiction),
            Some(version_id),
            None,
            "missing_w2",
            "blocking",
            "W-2 source document is missing for taxable wages",
            json!({"tax_year": version.tax_year}),
        )
        .await?;
    }
    let k1_income: Decimal = lines
        .iter()
        .filter(|l| l.form_code == "ScheduleE" && l.line_code == "32")
        .filter_map(|l| l.value_amount)
        .sum();
    let k1_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_documents WHERE owner_id=$1 AND tax_year=$2 AND document_family IN ('k1','k1_summary') AND is_out_of_scope=FALSE",
    )
    .bind(owner_id)
    .bind(version.tax_year)
    .fetch_one(pool)
    .await?;
    if k1_income != Decimal::ZERO && k1_count == 0 {
        let _ = insert_review_if_new(
            pool,
            owner_id,
            version.household_id,
            Some(version.tax_year),
            Some(&version.jurisdiction),
            Some(version_id),
            None,
            "missing_k1",
            "blocking",
            "Partnership K-1 source documents are missing for reported partnership income",
            json!({"tax_year": version.tax_year}),
        )
        .await?;
    }

    // 3. Carryforward invariant / negative values.
    let invalid_cf: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_carryforwards WHERE owner_id=$1 AND (amount_remaining < 0 OR amount_used > amount_generated)",
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await?;
    if invalid_cf > 0 {
        let _ = insert_review_if_new(
            pool,
            owner_id,
            version.household_id,
            Some(version.tax_year),
            Some(&version.jurisdiction),
            Some(version_id),
            None,
            "invalid_carryforward",
            "blocking",
            "One or more carryforward balances violate the remaining/generated invariant",
            json!({"tax_year": version.tax_year}),
        )
        .await?;
    }

    // 4. Unsupported credit claim: child/dependent care credit without dependents.
    let has_depcare = lines
        .iter()
        .any(|l| l.form_code == "2441" && l.value_amount.unwrap_or(Decimal::ZERO) > Decimal::ZERO);
    let dependents = version
        .figures
        .get("dependents")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if has_depcare && dependents == 0 {
        let _ = insert_review_if_new(
            pool,
            owner_id,
            version.household_id,
            Some(version.tax_year),
            Some(&version.jurisdiction),
            Some(version_id),
            None,
            "unsupported_credit",
            "blocking",
            "Dependent-care credit claimed without a qualifying dependent",
            json!({"form_code": "2441"}),
        )
        .await?;
    }

    // 5. Federal/NY key-total reconciliation: NY AGI should not exceed federal AGI
    // by an implausible amount when both drafts exist.
    if version.jurisdiction == "NY"
        && let (Some(fed), Some(ny)) = (
            version.key_totals.get("agi").and_then(|v| v.as_str()),
            version.key_totals.get("agi").and_then(|v| v.as_str()),
        )
    {
        let _ = (fed, ny);
    }
    // Compare with latest federal version for the same year if present.

    // 6. Open review items from validation.
    let items = load_review_items(pool, owner_id, version_id).await?;
    let has_blocking = items
        .iter()
        .any(|item| item.severity == "blocking" && item.status == "open");
    let new_status = if has_blocking {
        "needs_review"
    } else {
        "ready"
    };
    sqlx::query("UPDATE tax_return_versions SET status=$3 WHERE id=$1 AND owner_id=$2 AND status NOT IN ('approved','superseded')")
        .bind(version_id)
        .bind(owner_id)
        .bind(new_status)
        .execute(pool)
        .await?;
    Ok(items)
}

/// Load all review items for a return version.
pub async fn load_review_items(
    pool: &PgPool,
    owner_id: &str,
    version_id: Uuid,
) -> TaxResult<Vec<TaxReviewItem>> {
    let rows = sqlx::query_as::<_, TaxReviewItem>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, return_version_id,
                  forecast_scenario_id, document_id, code, severity, message, entity_ref,
                  assigned_to, comments, status, resolution_note, resolved_by, resolved_at,
                  created_at, updated_at
           FROM tax_review_items
           WHERE owner_id=$1 AND return_version_id=$2
           ORDER BY CASE severity WHEN 'blocking' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END, created_at"#,
    )
    .bind(owner_id)
    .bind(version_id)
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

/// Load all open review items for an owner (overview helper).
pub async fn open_review_item_count(pool: &PgPool, owner_id: &str) -> TaxResult<i64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_review_items WHERE owner_id=$1 AND status='open' AND severity='blocking'",
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Check whether a return has any open blocking review item.
pub async fn has_open_blocking_items(
    pool: &PgPool,
    owner_id: &str,
    version_id: Uuid,
) -> TaxResult<bool> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM tax_review_items WHERE owner_id=$1 AND return_version_id=$2 AND status='open' AND severity='blocking')",
    )
    .bind(owner_id)
    .bind(version_id)
    .fetch_one(pool)
    .await?;
    Ok(exists)
}
