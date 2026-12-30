//! Return draft lifecycle, editing, approval, immutability, and review items.

use std::collections::BTreeMap;
use std::str::FromStr;

use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use uuid::Uuid;

use crate::tax::audit::append_audit_event;
use crate::tax::calc::TaxInputs;
use crate::tax::error::{TaxError, TaxResult};
use crate::tax::model::{TaxCarryforward, TaxFormLine, TaxReturnVersion, TaxReviewItem};
use crate::tax::prepare::{PreparedLine, prepare_return, rehydrate_prepared};
use crate::tax::validate::{has_open_blocking_items, load_review_items, validate_return_version};

/// Load one return version owned by `owner_id`.
pub async fn load_return_version(
    pool: &PgPool,
    owner_id: &str,
    version_id: Uuid,
) -> TaxResult<TaxReturnVersion> {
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
    .ok_or_else(|| TaxError::NotFound("return version not found".to_string()))?;
    Ok(version)
}

/// Load form lines for a version.
pub async fn load_form_lines(
    pool: &PgPool,
    owner_id: &str,
    version_id: Uuid,
) -> TaxResult<Vec<TaxFormLine>> {
    let lines = sqlx::query_as::<_, TaxFormLine>(
        r#"SELECT id, owner_id, return_version_id, form_code, row_key, line_code, label,
                  value_amount, value_text, provenance_kind, provenance, validation_status,
                  sort_order, created_at
           FROM tax_form_lines WHERE owner_id=$1 AND return_version_id=$2
           ORDER BY sort_order, form_code, line_code"#,
    )
    .bind(owner_id)
    .bind(version_id)
    .fetch_all(pool)
    .await?;
    Ok(lines)
}

async fn next_version_number(
    pool: &PgPool,
    household_id: Uuid,
    tax_year: i32,
    jurisdiction: &str,
) -> TaxResult<i32> {
    let next: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version_number), 0) + 1 FROM tax_return_versions
         WHERE household_id=$1 AND tax_year=$2 AND jurisdiction=$3",
    )
    .bind(household_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .fetch_one(pool)
    .await?;
    Ok(next)
}

async fn insert_lines(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    owner_id: &str,
    version_id: Uuid,
    lines: &[PreparedLine],
) -> TaxResult<()> {
    for line in lines {
        sqlx::query(
            r#"INSERT INTO tax_form_lines
                  (id, owner_id, return_version_id, form_code, row_key, line_code, label,
                   value_amount, value_text, provenance_kind, provenance, validation_status,
                   sort_order, created_at)
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(owner_id)
        .bind(version_id)
        .bind(&line.form_code)
        .bind(&line.row_key)
        .bind(&line.line_code)
        .bind(&line.label)
        .bind(line.value_amount)
        .bind(&line.value_text)
        .bind(&line.provenance_kind)
        .bind(&line.provenance)
        .bind(&line.validation_status)
        .bind(line.sort_order)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn create_draft_for_jurisdiction(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    tax_year: i32,
    jurisdiction: &str,
    base_return_version_id: Option<Uuid>,
) -> TaxResult<TaxReturnVersion> {
    if !matches!(jurisdiction, "federal" | "NY") {
        return Err(TaxError::Validation(format!(
            "unsupported jurisdiction: {jurisdiction}"
        )));
    }
    if !(2000..=2100).contains(&tax_year) {
        return Err(TaxError::Validation(
            "tax year outside 2000-2100".to_string(),
        ));
    }
    let household = crate::tax::intake::ensure_household(pool, owner_id).await?;
    if let Some(base) = base_return_version_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM tax_return_versions WHERE id=$1 AND owner_id=$2)",
        )
        .bind(base)
        .bind(owner_id)
        .fetch_one(pool)
        .await?;
        if !exists {
            return Err(TaxError::NotFound(
                "base return version not found".to_string(),
            ));
        }
    }
    let prepared = prepare_return(pool, owner_id, &household, tax_year, jurisdiction).await?;
    let version_id = Uuid::new_v4();
    let version_number = next_version_number(pool, household.id, tax_year, jurisdiction).await?;
    let figures = json!({
        "inputs": prepared.inputs,
        "dependents": prepared.dependents,
        "carryforwards_used": prepared.carryforwards_used,
        "carryforwards_out": prepared.carried_forwards_out,
    });
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO tax_return_versions
              (id, owner_id, household_id, tax_year, jurisdiction, version_number, kind, status,
               parent_version_id, source_document_id, rule_version, rule_provisional, key_totals,
               figures, created_by, created_at)
           VALUES ($1,$2,$3,$4,$5,$6,'draft','draft',$7,NULL,$8,$9,$10,$11,$12,NOW())"#,
    )
    .bind(version_id)
    .bind(owner_id)
    .bind(household.id)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(version_number)
    .bind(base_return_version_id)
    .bind(&prepared.calculation.rule_version)
    .bind(prepared.calculation.rule_provisional)
    .bind(prepared.calculation.key_totals_json())
    .bind(&figures)
    .bind(actor_id)
    .execute(&mut *tx)
    .await?;
    insert_lines(&mut tx, owner_id, version_id, &prepared.lines).await?;
    tx.commit().await?;
    validate_return_version(pool, owner_id, version_id).await?;
    append_audit_event(
        pool,
        owner_id,
        Some(household.id),
        actor_id,
        "draft_generated",
        "return_version",
        Some(version_id),
        "Draft return generated",
        json!({"tax_year": tax_year, "jurisdiction": jurisdiction, "version_number": version_number}),
    )
    .await?;
    load_return_version(pool, owner_id, version_id).await
}

fn summary_json(version: &TaxReturnVersion, review_items: &[TaxReviewItem]) -> Value {
    let blocking = review_items
        .iter()
        .filter(|i| i.severity == "blocking" && i.status == "open")
        .count();
    let warnings = review_items
        .iter()
        .filter(|i| i.severity == "warning" && i.status == "open")
        .count();
    json!({
        "version_id": version.id,
        "tax_year": version.tax_year,
        "jurisdiction": version.jurisdiction,
        "kind": version.kind,
        "status": version.status,
        "rule_version": version.rule_version,
        "rule_provisional": version.rule_provisional,
        "version_number": version.version_number,
        "key_totals": version.key_totals,
        "validation": {"blocking": blocking, "warnings": warnings},
        "efile_available": version.status == "approved",
    })
}

/// Create draft returns for one or more jurisdictions.
pub async fn create_drafts_response(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    tax_year: i32,
    jurisdictions: &[String],
    base_return_version_id: Option<Uuid>,
) -> TaxResult<Value> {
    let selected: Vec<String> = if jurisdictions.is_empty() {
        vec!["federal".to_string(), "NY".to_string()]
    } else {
        jurisdictions.to_vec()
    };
    let mut returns = Vec::new();
    for jurisdiction in selected {
        let normalized = if jurisdiction.eq_ignore_ascii_case("new york") {
            "NY".to_string()
        } else {
            jurisdiction.to_lowercase()
        };
        let jurisdiction = if normalized == "ny" {
            "NY"
        } else {
            normalized.as_str()
        };
        let version = create_draft_for_jurisdiction(
            pool,
            owner_id,
            actor_id,
            tax_year,
            jurisdiction,
            base_return_version_id,
        )
        .await?;
        let items = load_review_items(pool, owner_id, version.id).await?;
        returns.push(summary_json(&version, &items));
    }
    Ok(json!({"returns": returns}))
}

/// List returns for an owner with optional filters.
pub async fn list_returns_response(
    pool: &PgPool,
    owner_id: &str,
    tax_year: Option<i32>,
    jurisdiction: Option<&str>,
    status: Option<&str>,
    kind: Option<&str>,
) -> TaxResult<Value> {
    let rows = sqlx::query_as::<_, TaxReturnVersion>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, version_number, kind, status,
                  parent_version_id, source_document_id, rule_version, rule_provisional, key_totals,
                  figures, created_by, created_at, approved_by, approved_at, locked_at, superseded_at
           FROM tax_return_versions
           WHERE owner_id=$1
             AND ($2::int IS NULL OR tax_year=$2)
             AND ($3::text IS NULL OR jurisdiction=$3)
             AND ($4::text IS NULL OR status=$4)
             AND ($5::text IS NULL OR kind=$5)
           ORDER BY created_at DESC"#,
    )
    .bind(owner_id)
    .bind(tax_year)
    .bind(jurisdiction)
    .bind(status)
    .bind(kind)
    .fetch_all(pool)
    .await?;
    let mut items = Vec::new();
    for row in rows {
        let review_items = load_review_items(pool, owner_id, row.id).await?;
        items.push(summary_json(&row, &review_items));
    }
    let total = items.len();
    Ok(json!({"items": items, "total": total, "limit": 50, "offset": 0}))
}

async fn filed_comparison(
    pool: &PgPool,
    owner_id: &str,
    version: &TaxReturnVersion,
) -> TaxResult<Option<Value>> {
    let baseline = sqlx::query_as::<_, TaxReturnVersion>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, version_number, kind, status,
                  parent_version_id, source_document_id, rule_version, rule_provisional, key_totals,
                  figures, created_by, created_at, approved_by, approved_at, locked_at, superseded_at
           FROM tax_return_versions
           WHERE owner_id=$1 AND tax_year=$2 AND jurisdiction=$3 AND kind='filed_baseline' AND status='approved'
           ORDER BY version_number DESC LIMIT 1"#,
    )
    .bind(owner_id)
    .bind(version.tax_year)
    .bind(&version.jurisdiction)
    .fetch_optional(pool)
    .await?;
    let Some(baseline) = baseline else {
        return Ok(None);
    };
    let baseline_lines = load_form_lines(pool, owner_id, baseline.id).await?;
    let draft_lines = load_form_lines(pool, owner_id, version.id).await?;
    let mut diffs = Vec::new();
    for (key, value) in baseline.key_totals.as_object().into_iter().flatten() {
        let draft_value = version.key_totals.get(key).cloned().unwrap_or(Value::Null);
        if &draft_value != value {
            diffs.push(json!({"key": key, "filed": value, "draft": draft_value}));
        }
    }
    let map_b = baseline_lines
        .iter()
        .map(|l| {
            (
                (l.form_code.clone(), l.row_key.clone(), l.line_code.clone()),
                l.value_amount,
            )
        })
        .collect::<BTreeMap<_, _>>();
    let map_d = draft_lines
        .iter()
        .map(|l| {
            (
                (l.form_code.clone(), l.row_key.clone(), l.line_code.clone()),
                l.value_amount,
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut line_diffs = Vec::new();
    let keys: std::collections::BTreeSet<_> = map_b.keys().chain(map_d.keys()).cloned().collect();
    for key in keys {
        let a = map_b.get(&key).copied().flatten();
        let b = map_d.get(&key).copied().flatten();
        if a != b {
            line_diffs.push(json!({
                "form_code": key.0,
                "row_key": key.1,
                "line_code": key.2,
                "filed": a.map(|v| format!("{v:.2}")),
                "draft": b.map(|v| format!("{v:.2}")),
            }));
        }
    }
    Ok(Some(json!({
        "baseline_version_id": baseline.id,
        "key_total_diffs": diffs,
        "line_diffs": line_diffs,
    })))
}

/// Full return detail payload.
pub async fn return_detail_response(
    pool: &PgPool,
    owner_id: &str,
    version_id: Uuid,
) -> TaxResult<Value> {
    let version = load_return_version(pool, owner_id, version_id).await?;
    let lines = load_form_lines(pool, owner_id, version_id).await?;
    let review_items = load_review_items(pool, owner_id, version_id).await?;
    let household = crate::tax::intake::ensure_household(pool, owner_id).await?;
    let carryforwards = sqlx::query_as::<_, TaxCarryforward>(
        r#"SELECT id, owner_id, household_id, jurisdiction, carryforward_type, origin_tax_year,
                  source_return_version_id, amount_generated, amount_used, amount_remaining,
                  expires_after_year, note, created_at, updated_at
           FROM tax_carryforwards WHERE owner_id=$1 AND household_id=$2 AND jurisdiction=$3
           ORDER BY origin_tax_year, carryforward_type"#,
    )
    .bind(owner_id)
    .bind(household.id)
    .bind(&version.jurisdiction)
    .fetch_all(pool)
    .await?;
    let comparison = filed_comparison(pool, owner_id, &version).await?;
    let mut forms_map: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for line in &lines {
        forms_map
            .entry(line.form_code.clone())
            .or_default()
            .push(json!({
                "id": line.id,
                "row_key": line.row_key,
                "line_code": line.line_code,
                "label": line.label,
                "value": line.value_amount.map(|v| format!("{v:.2}")),
                "value_text": line.value_text,
                "value_amount": line.value_amount.map(|v| format!("{v:.2}")),
                "provenance_kind": line.provenance_kind,
                "provenance": line.provenance,
                "validation_status": line.validation_status,
                "sort_order": line.sort_order,
            }));
    }
    let forms: Vec<Value> = forms_map
        .into_iter()
        .map(|(form_code, lines)| json!({"form_code": form_code, "lines": lines}))
        .collect();
    let blocking = review_items
        .iter()
        .filter(|i| i.severity == "blocking" && i.status == "open")
        .count();
    let warnings = review_items
        .iter()
        .filter(|i| i.severity == "warning" && i.status == "open")
        .count();
    Ok(json!({
        "version": {
            "id": version.id,
            "tax_year": version.tax_year,
            "jurisdiction": version.jurisdiction,
            "kind": version.kind,
            "status": version.status,
            "version_number": version.version_number,
            "rule_version": version.rule_version,
            "rule_provisional": version.rule_provisional,
            "created_by": version.created_by,
            "created_at": version.created_at,
            "approved_by": version.approved_by,
            "approved_at": version.approved_at,
            "locked_at": version.locked_at,
            "superseded_at": version.superseded_at,
            "parent_version_id": version.parent_version_id,
            "efile_available": version.status == "approved",
        },
        "key_totals": version.key_totals,
        "forms": forms,
        "review_items": review_items.iter().map(review_item_json).collect::<Vec<_>>(),
        "validation": {"blocking": blocking, "warnings": warnings},
        "carryforwards": carryforwards.iter().map(|c| json!({
            "id": c.id,
            "type": c.carryforward_type,
            "jurisdiction": c.jurisdiction,
            "origin_tax_year": c.origin_tax_year,
            "amount_generated": format!("{:.2}", c.amount_generated),
            "amount_used": format!("{:.2}", c.amount_used),
            "remaining": format!("{:.2}", c.amount_remaining),
            "expires_after_year": c.expires_after_year,
        })).collect::<Vec<_>>(),
        "filed_comparison": comparison,
    }))
}

fn review_item_json(item: &TaxReviewItem) -> Value {
    json!({
        "id": item.id,
        "code": item.code,
        "severity": item.severity,
        "message": item.message,
        "status": item.status,
        "entity_ref": item.entity_ref,
        "assigned_to": item.assigned_to,
        "comments": item.comments,
        "resolution_note": item.resolution_note,
        "resolved_by": item.resolved_by,
        "resolved_at": item.resolved_at,
        "created_at": item.created_at,
    })
}

/// Apply fact edits to a draft return and regenerate lines in place.
pub async fn patch_return_response(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    version_id: Uuid,
    facts: &[Value],
) -> TaxResult<Value> {
    let version = load_return_version(pool, owner_id, version_id).await?;
    if matches!(version.status.as_str(), "approved" | "superseded") {
        return Err(TaxError::Conflict(
            "approved or superseded return versions cannot be edited".to_string(),
        ));
    }
    let mut inputs: TaxInputs = version
        .figures
        .get("inputs")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .ok_or_else(|| TaxError::Validation("return has no stored inputs".to_string()))?;
    for fact in facts {
        let key = fact
            .get("fact_key")
            .and_then(|v| v.as_str())
            .ok_or_else(|| TaxError::Validation("fact_key is required".to_string()))?;
        let raw = fact
            .get("value")
            .and_then(|v| v.as_str())
            .ok_or_else(|| TaxError::Validation("fact value must be a string".to_string()))?;
        if key == "dependents" {
            let dependents = raw
                .parse::<i32>()
                .map_err(|_| TaxError::Validation("dependents must be an integer".to_string()))?;
            inputs.dependents = dependents;
            continue;
        }
        if key == "filing_status" {
            inputs.filing_status = raw.to_string();
            continue;
        }
        let value = Decimal::from_str(raw.trim().trim_start_matches('$').replace(',', "").as_str())
            .map_err(|_| TaxError::Validation(format!("invalid decimal for {key}")))?;
        match key {
            "wages" | "wages_tips" => inputs.wages = value,
            "interest" | "interest_income" => inputs.interest = value,
            "ordinary_dividends" => inputs.ordinary_dividends = value,
            "qualified_dividends" => inputs.qualified_dividends = value,
            "capital_gains_net" => inputs.capital_gains_net = value,
            "partnership_ordinary" | "k1_income" => inputs.partnership_ordinary = value,
            "partnership_rental" => inputs.partnership_rental = value,
            "partnership_other" => inputs.partnership_other = value,
            "other_income" => inputs.other_income = value,
            "adjustments" => inputs.adjustments = value,
            "itemized_deductions" => inputs.itemized_deductions = value,
            "foreign_tax_paid" => inputs.foreign_tax_paid = value,
            "investment_interest_expense" => inputs.investment_interest_expense = value,
            "dependent_care_expenses" => inputs.dependent_care_expenses = value,
            "state_additions" => inputs.state_additions = value,
            "state_subtractions" => inputs.state_subtractions = value,
            "withholding" | "federal_withholding" | "ny_withholding" => inputs.withholding = value,
            "estimated_payments" | "federal_estimated_payments" | "ny_estimated_payments" => {
                inputs.estimated_payments = value
            }
            "extension_payments" | "federal_extension_payments" | "ny_extension_payments" => {
                inputs.extension_payments = value
            }
            other => {
                return Err(TaxError::Validation(format!("unknown fact key: {other}")));
            }
        }
    }
    let prepared = rehydrate_prepared(&inputs, &version.jurisdiction).await?;
    let figures = json!({
        "inputs": prepared.inputs,
        "dependents": prepared.dependents,
        "carryforwards_used": prepared.carryforwards_used,
        "carryforwards_out": prepared.carried_forwards_out,
    });
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM tax_form_lines WHERE owner_id=$1 AND return_version_id=$2")
        .bind(owner_id)
        .bind(version_id)
        .execute(&mut *tx)
        .await?;
    insert_lines(&mut tx, owner_id, version_id, &prepared.lines).await?;
    sqlx::query(
        r#"UPDATE tax_return_versions
           SET key_totals=$3, figures=$4, rule_version=$5, rule_provisional=$6, status='draft'
           WHERE id=$1 AND owner_id=$2"#,
    )
    .bind(version_id)
    .bind(owner_id)
    .bind(prepared.calculation.key_totals_json())
    .bind(&figures)
    .bind(&prepared.calculation.rule_version)
    .bind(prepared.calculation.rule_provisional)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    validate_return_version(pool, owner_id, version_id).await?;
    append_audit_event(
        pool,
        owner_id,
        Some(version.household_id),
        actor_id,
        "draft_edited",
        "return_version",
        Some(version_id),
        "Draft return facts edited",
        json!({"fact_count": facts.len()}),
    )
    .await?;
    return_detail_response(pool, owner_id, version_id).await
}

/// Approve a ready return version and lock it immutably.
pub async fn approve_return(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    version_id: Uuid,
    comment: Option<&str>,
) -> TaxResult<Value> {
    let version = load_return_version(pool, owner_id, version_id).await?;
    if version.status != "ready" {
        return Err(TaxError::Conflict(format!(
            "return version must be ready to approve (current status: {})",
            version.status
        )));
    }
    if has_open_blocking_items(pool, owner_id, version_id).await? {
        return Err(TaxError::Conflict(
            "open blocking review items must be resolved before approval".to_string(),
        ));
    }
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"UPDATE tax_return_versions
           SET status='superseded', superseded_at=NOW()
           WHERE owner_id=$1 AND household_id=$2 AND tax_year=$3 AND jurisdiction=$4
             AND kind='draft' AND status='approved' AND id<>$5"#,
    )
    .bind(owner_id)
    .bind(version.household_id)
    .bind(version.tax_year)
    .bind(&version.jurisdiction)
    .bind(version_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE tax_return_versions
           SET status='approved', approved_by=$3, approved_at=NOW(), locked_at=NOW()
           WHERE id=$1 AND owner_id=$2"#,
    )
    .bind(version_id)
    .bind(owner_id)
    .bind(actor_id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    append_audit_event(
        pool,
        owner_id,
        Some(version.household_id),
        actor_id,
        "return_approved",
        "return_version",
        Some(version_id),
        "Return version approved and locked",
        json!({"tax_year": version.tax_year, "jurisdiction": version.jurisdiction, "comment": comment}),
    )
    .await?;
    let (_, _, html_package) =
        crate::tax::package::ensure_package(pool, owner_id, actor_id, version_id, "html").await?;
    let _ =
        crate::tax::package::ensure_package(pool, owner_id, actor_id, version_id, "json").await?;
    let approved = load_return_version(pool, owner_id, version_id).await?;
    Ok(json!({
        "version": {
            "id": approved.id,
            "tax_year": approved.tax_year,
            "jurisdiction": approved.jurisdiction,
            "status": approved.status,
            "version_number": approved.version_number,
            "approved_by": approved.approved_by,
            "approved_at": approved.approved_at,
            "locked_at": approved.locked_at,
        },
        "package_manifest": html_package.manifest,
    }))
}

/// Resolve or acknowledge one review item.
pub async fn update_review_item(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    item_id: Uuid,
    status: &str,
    resolution_note: Option<&str>,
) -> TaxResult<Value> {
    if !matches!(status, "resolved" | "acknowledged") {
        return Err(TaxError::Validation(
            "status must be resolved or acknowledged".to_string(),
        ));
    }
    let item = sqlx::query_as::<_, TaxReviewItem>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, return_version_id,
                  forecast_scenario_id, document_id, code, severity, message, entity_ref,
                  assigned_to, comments, status, resolution_note, resolved_by, resolved_at,
                  created_at, updated_at
           FROM tax_review_items WHERE id=$1 AND owner_id=$2"#,
    )
    .bind(item_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| TaxError::NotFound("review item not found".to_string()))?;
    if item.severity == "blocking" && status == "acknowledged" {
        return Err(TaxError::Validation(
            "blocking review items must be resolved, not acknowledged".to_string(),
        ));
    }
    if status == "resolved" && resolution_note.unwrap_or_default().trim().is_empty() {
        return Err(TaxError::Validation(
            "resolving a review item requires a resolution_note".to_string(),
        ));
    }
    if let Some(version_id) = item.return_version_id {
        let version = load_return_version(pool, owner_id, version_id).await?;
        if matches!(version.status.as_str(), "approved" | "superseded") {
            return Err(TaxError::Conflict(
                "review items cannot be changed after approval".to_string(),
            ));
        }
    }
    let updated = sqlx::query_as::<_, TaxReviewItem>(
        r#"UPDATE tax_review_items
           SET status=$3, resolution_note=COALESCE($4, resolution_note),
               resolved_by=$5, resolved_at=NOW(), updated_at=NOW()
           WHERE id=$1 AND owner_id=$2
           RETURNING id, owner_id, household_id, tax_year, jurisdiction, return_version_id,
                     forecast_scenario_id, document_id, code, severity, message, entity_ref,
                     assigned_to, comments, status, resolution_note, resolved_by, resolved_at,
                     created_at, updated_at"#,
    )
    .bind(item_id)
    .bind(owner_id)
    .bind(status)
    .bind(resolution_note)
    .bind(actor_id)
    .fetch_one(pool)
    .await?;
    append_audit_event(
        pool,
        owner_id,
        Some(item.household_id),
        actor_id,
        if status == "resolved" {
            "review_item_resolved"
        } else {
            "review_item_acknowledged"
        },
        "review_item",
        Some(item_id),
        "Review item updated",
        json!({"code": item.code, "status": status}),
    )
    .await?;
    if let Some(version_id) = item.return_version_id {
        let _ = validate_return_version(pool, owner_id, version_id).await;
    }
    Ok(review_item_json(&updated))
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    fn lazy_pool() -> PgPool {
        PgPool::connect_lazy("postgres://user:pass@127.0.0.1:1/obolargus").expect("lazy pool")
    }

    #[tokio::test]
    async fn draft_creation_validates_jurisdiction_and_year_before_db() {
        let pool = lazy_pool();
        let bad_jurisdiction =
            create_draft_for_jurisdiction(&pool, "owner", "actor", 2025, "CA", None)
                .await
                .expect_err("bad jurisdiction");
        assert!(matches!(bad_jurisdiction, TaxError::Validation(_)));

        let bad_year =
            create_draft_for_jurisdiction(&pool, "owner", "actor", 1999, "federal", None)
                .await
                .expect_err("bad year");
        assert!(matches!(bad_year, TaxError::Validation(_)));
    }

    #[tokio::test]
    async fn create_drafts_normalizes_default_and_new_york_selection_before_db() {
        let pool = lazy_pool();
        let default_error = create_drafts_response(&pool, "owner", "actor", 2025, &[], None)
            .await
            .expect_err("no database");
        assert!(matches!(default_error, TaxError::Database(_)));

        let jurisdictions = vec!["new york".to_string()];
        let ny_error = create_drafts_response(&pool, "owner", "actor", 2025, &jurisdictions, None)
            .await
            .expect_err("no database");
        assert!(matches!(ny_error, TaxError::Database(_)));
    }

    #[tokio::test]
    async fn update_review_item_rejects_unknown_status_before_db() {
        let pool = lazy_pool();
        let error = update_review_item(&pool, "owner", "actor", Uuid::new_v4(), "dismissed", None)
            .await
            .expect_err("invalid status");
        assert!(matches!(error, TaxError::Validation(_)));
    }
}
