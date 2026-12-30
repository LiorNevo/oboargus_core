//! Deterministic printable HTML and JSON filing-package rendering.

use std::collections::BTreeMap;

use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::tax::audit::append_audit_event;
use crate::tax::error::{TaxError, TaxResult};
use crate::tax::model::{TaxFilingPackage, TaxFormLine, TaxReturnVersion, TaxReviewItem};

const DISCLAIMER: &str = "Tax estimates and draft documents are provided for review only and do not constitute legal or tax advice. Review and sign with a qualified tax professional before filing. Obolargus does not transmit returns or payments to any tax authority.";

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn format_value(line: &TaxFormLine) -> String {
    if let Some(amount) = line.value_amount {
        format!("${amount:.2}")
    } else {
        line.value_text.clone().unwrap_or_default()
    }
}

/// Render a self-contained print-ready HTML filing package.
pub fn render_html(
    version: &TaxReturnVersion,
    lines: &[TaxFormLine],
    review_items: &[TaxReviewItem],
) -> String {
    let mut forms: BTreeMap<&str, Vec<&TaxFormLine>> = BTreeMap::new();
    for line in lines {
        forms.entry(line.form_code.as_str()).or_default().push(line);
    }
    let is_draft = version.status != "approved";
    let status_banner = if is_draft {
        "DRAFT — NOT FILED"
    } else {
        "APPROVED"
    };
    let mut html = String::new();
    html.push_str("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">");
    html.push_str(&format!(
        "<title>{} {} Return {}</title>",
        escape_html(&version.jurisdiction),
        version.tax_year,
        version.version_number
    ));
    html.push_str("<style>body{font-family:Georgia,serif;margin:32px;color:#111}h1,h2,h3{font-family:Arial,sans-serif}table{width:100%;border-collapse:collapse;margin:12px 0 24px}td,th{border:1px solid #999;padding:6px;text-align:left;vertical-align:top}th{background:#f0f0f0}.amount{text-align:right;font-variant-numeric:tabular-nums}.banner{border:3px solid #111;padding:12px;text-align:center;font-weight:bold;font-size:20px;margin-bottom:16px}.draft{border-color:#a00;color:#a00}.disclaimer{border:1px solid #666;padding:10px;font-size:12px;margin-top:24px}.provenance{font-size:11px;color:#444}</style></head><body>");
    html.push_str(&format!(
        "<div class=\"banner{}\">{}</div>",
        if is_draft { " draft" } else { "" },
        status_banner
    ));
    html.push_str(&format!(
        "<h1>{} Tax Return — Tax Year {}</h1>",
        escape_html(&version.jurisdiction),
        version.tax_year
    ));
    html.push_str(&format!(
        "<p><strong>Version:</strong> {} ({}) &nbsp; <strong>Status:</strong> {} &nbsp; <strong>Rule version:</strong> {}{}</p>",
        version.version_number,
        escape_html(&version.kind),
        escape_html(&version.status),
        escape_html(&version.rule_version),
        if version.rule_provisional { " — PROVISIONAL" } else { "" }
    ));
    html.push_str(
        "<h2>Cover Summary</h2><table><tr><th>Total</th><th class=\"amount\">Amount</th></tr>",
    );
    if let Some(obj) = version.key_totals.as_object() {
        for (key, value) in obj {
            let display = value
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| value.to_string());
            html.push_str(&format!(
                "<tr><td>{}</td><td class=\"amount\">{}</td></tr>",
                escape_html(key),
                escape_html(&display)
            ));
        }
    }
    html.push_str("</table>");
    for (form, form_lines) in forms {
        html.push_str(&format!("<h2>{}</h2><table><tr><th>Line</th><th>Description</th><th class=\"amount\">Amount / Value</th><th>Source</th></tr>", escape_html(form)));
        for line in form_lines {
            html.push_str(&format!(
                "<tr><td>{}</td><td>{}</td><td class=\"amount\">{}</td><td class=\"provenance\">{} ({})</td></tr>",
                escape_html(&line.line_code),
                escape_html(&line.label),
                escape_html(&format_value(line)),
                escape_html(&line.provenance.to_string()),
                escape_html(&line.provenance_kind)
            ));
        }
        html.push_str("</table>");
    }
    html.push_str("<h2>Provenance Appendix</h2><table><tr><th>Form</th><th>Line</th><th>Kind</th><th>Source / Calculation</th></tr>");
    for line in lines {
        html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td class=\"provenance\">{}</td></tr>",
            escape_html(&line.form_code),
            escape_html(&line.line_code),
            escape_html(&line.provenance_kind),
            escape_html(&line.provenance.to_string())
        ));
    }
    html.push_str("</table>");
    html.push_str("<h2>Review Notes</h2><table><tr><th>Severity</th><th>Code</th><th>Status</th><th>Message</th></tr>");
    for item in review_items {
        html.push_str(&format!(
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
            escape_html(&item.severity),
            escape_html(&item.code),
            escape_html(&item.status),
            escape_html(&item.message)
        ));
    }
    html.push_str("</table>");
    html.push_str("<h2>Signature Authorization</h2><p>Taxpayer signature: ______________________________ Date: ______________</p><p>Spouse signature (joint return): ______________________________ Date: ______________</p><p>Preparer signature: ______________________________ Date: ______________</p>");
    html.push_str(&format!(
        "<div class=\"disclaimer\">{}</div>",
        escape_html(DISCLAIMER)
    ));
    html.push_str("</body></html>");
    html
}

/// Render deterministic JSON worksheet bundle.
pub fn render_json(
    version: &TaxReturnVersion,
    lines: &[TaxFormLine],
    review_items: &[TaxReviewItem],
) -> String {
    let mut forms: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for line in lines {
        forms
            .entry(line.form_code.as_str())
            .or_default()
            .push(json!({
                "id": line.id,
                "row_key": line.row_key,
                "line_code": line.line_code,
                "label": line.label,
                "value_amount": line.value_amount.map(|v| format!("{v:.2}")),
                "value_text": line.value_text,
                "provenance_kind": line.provenance_kind,
                "provenance": line.provenance,
                "validation_status": line.validation_status,
                "sort_order": line.sort_order,
            }));
    }
    let payload = json!({
        "return_version": {
            "id": version.id,
            "tax_year": version.tax_year,
            "jurisdiction": version.jurisdiction,
            "version_number": version.version_number,
            "kind": version.kind,
            "status": version.status,
            "rule_version": version.rule_version,
            "rule_provisional": version.rule_provisional,
            "approved_by": version.approved_by,
            "approved_at": version.approved_at,
            "locked_at": version.locked_at,
        },
        "key_totals": version.key_totals,
        "forms": forms,
        "review_items": review_items.iter().map(|item| json!({
            "id": item.id,
            "code": item.code,
            "severity": item.severity,
            "status": item.status,
            "message": item.message,
        })).collect::<Vec<_>>(),
        "disclaimer": DISCLAIMER,
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
}

/// Build package manifest metadata.
pub fn manifest(
    version: &TaxReturnVersion,
    lines: &[TaxFormLine],
    review_items: &[TaxReviewItem],
    format: &str,
    content_sha256: &str,
) -> Value {
    let form_codes: Vec<String> = lines
        .iter()
        .map(|l| l.form_code.clone())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let blocking_open = review_items
        .iter()
        .filter(|i| i.severity == "blocking" && i.status == "open")
        .count();
    json!({
        "format": format,
        "return_version_id": version.id,
        "tax_year": version.tax_year,
        "jurisdiction": version.jurisdiction,
        "version_number": version.version_number,
        "rule_version": version.rule_version,
        "rule_provisional": version.rule_provisional,
        "content_sha256": content_sha256,
        "form_codes": form_codes,
        "line_count": lines.len(),
        "monetary_line_count": lines.iter().filter(|l| l.value_amount.is_some()).count(),
        "review_item_count": review_items.len(),
        "open_blocking_items": blocking_open,
        "disclaimer": DISCLAIMER,
    })
}

fn content_hash(bytes: &str) -> String {
    hex::encode(Sha256::digest(bytes.as_bytes()))
}

/// Render and persist a filing package for a return version.
pub async fn ensure_package(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    version_id: Uuid,
    format: &str,
) -> TaxResult<(String, String, TaxFilingPackage)> {
    if !matches!(format, "html" | "json") {
        return Err(TaxError::Validation(
            "format must be html or json".to_string(),
        ));
    }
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
    let lines = sqlx::query_as::<_, TaxFormLine>(
        r#"SELECT id, owner_id, return_version_id, form_code, row_key, line_code, label,
                  value_amount, value_text, provenance_kind, provenance, validation_status,
                  sort_order, created_at
           FROM tax_form_lines WHERE owner_id=$1 AND return_version_id=$2
           ORDER BY form_code, sort_order, line_code"#,
    )
    .bind(owner_id)
    .bind(version_id)
    .fetch_all(pool)
    .await?;
    let review_items = sqlx::query_as::<_, TaxReviewItem>(
        r#"SELECT id, owner_id, household_id, tax_year, jurisdiction, return_version_id,
                  forecast_scenario_id, document_id, code, severity, message, entity_ref,
                  assigned_to, comments, status, resolution_note, resolved_by, resolved_at,
                  created_at, updated_at
           FROM tax_review_items WHERE owner_id=$1 AND return_version_id=$2 ORDER BY created_at"#,
    )
    .bind(owner_id)
    .bind(version_id)
    .fetch_all(pool)
    .await?;
    let rendered = if format == "html" {
        render_html(&version, &lines, &review_items)
    } else {
        render_json(&version, &lines, &review_items)
    };
    let hash = content_hash(&rendered);
    let manifest_value = manifest(&version, &lines, &review_items, format, &hash);
    sqlx::query(
        "UPDATE tax_filing_packages SET status='superseded' WHERE owner_id=$1 AND return_version_id=$2 AND format=$3 AND content_sha256<>$4 AND status='current'",
    )
    .bind(owner_id)
    .bind(version_id)
    .bind(format)
    .bind(&hash)
    .execute(pool)
    .await?;
    let package = sqlx::query_as::<_, TaxFilingPackage>(
        r#"INSERT INTO tax_filing_packages
              (id, owner_id, return_version_id, format, content_sha256, manifest, status,
               generated_by, generated_at)
           VALUES ($1,$2,$3,$4,$5,$6,'current',$7,NOW())
           ON CONFLICT (return_version_id, format, content_sha256) DO UPDATE
             SET manifest = EXCLUDED.manifest, status='current'
           RETURNING id, owner_id, return_version_id, format, content_sha256, manifest, status,
                     generated_by, generated_at"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(version_id)
    .bind(format)
    .bind(&hash)
    .bind(&manifest_value)
    .bind(actor_id)
    .fetch_one(pool)
    .await?;
    append_audit_event(
        pool,
        owner_id,
        Some(version.household_id),
        actor_id,
        "package_exported",
        "package",
        Some(package.id),
        "Filing package rendered",
        json!({"return_version_id": version_id, "format": format, "content_sha256": hash}),
    )
    .await?;
    let content_type = if format == "html" {
        "text/html; charset=utf-8".to_string()
    } else {
        "application/json".to_string()
    };
    Ok((rendered, content_type, package))
}

/// Parse decimal helper exposed for tests.
pub fn decimal_string(value: Decimal) -> String {
    format!("{value:.2}")
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::tax::model::{TaxFormLine, TaxReturnVersion, TaxReviewItem};
    use chrono::Utc;
    use rust_decimal::Decimal;
    use serde_json::json;
    use uuid::Uuid;

    fn sample_version(status: &str, key_totals: Value) -> TaxReturnVersion {
        TaxReturnVersion {
            id: Uuid::new_v4(),
            owner_id: "owner".to_string(),
            household_id: Uuid::new_v4(),
            tax_year: 2025,
            jurisdiction: "federal".to_string(),
            version_number: 1,
            kind: "draft".to_string(),
            status: status.to_string(),
            parent_version_id: None,
            source_document_id: None,
            rule_version: "us-federal-2025.1".to_string(),
            rule_provisional: false,
            key_totals,
            figures: json!({}),
            created_by: "actor".to_string(),
            created_at: Utc::now(),
            approved_by: None,
            approved_at: None,
            locked_at: None,
            superseded_at: None,
        }
    }

    fn sample_line(
        form: &str,
        code: &str,
        amount: Option<Decimal>,
        text: Option<&str>,
    ) -> TaxFormLine {
        TaxFormLine {
            id: Uuid::new_v4(),
            owner_id: "owner".to_string(),
            return_version_id: Uuid::new_v4(),
            form_code: form.to_string(),
            row_key: "main".to_string(),
            line_code: code.to_string(),
            label: "Line <label>".to_string(),
            value_amount: amount,
            value_text: text.map(str::to_string),
            provenance_kind: "calculated".to_string(),
            provenance: json!({"calc": "test"}),
            validation_status: "ok".to_string(),
            sort_order: 1,
            created_at: Utc::now(),
        }
    }

    fn sample_review(severity: &str, status: &str) -> TaxReviewItem {
        TaxReviewItem {
            id: Uuid::new_v4(),
            owner_id: "owner".to_string(),
            household_id: Uuid::new_v4(),
            tax_year: Some(2025),
            jurisdiction: Some("federal".to_string()),
            return_version_id: None,
            forecast_scenario_id: None,
            document_id: None,
            code: "review_code".to_string(),
            severity: severity.to_string(),
            message: "Message <check>".to_string(),
            entity_ref: json!({}),
            assigned_to: None,
            comments: json!([]),
            status: status.to_string(),
            resolution_note: None,
            resolved_by: None,
            resolved_at: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn renders_draft_and_approved_html_with_review_notes_and_non_string_totals() {
        let draft = sample_version("draft", json!({"agi": "100.00", "count": 2}));
        let lines = vec![
            sample_line("1040", "1a", Some(Decimal::new(100050, 2)), None),
            sample_line("1040", "2", None, Some("text value")),
            sample_line("1040", "3", None, None),
        ];
        let reviews = vec![sample_review("warning", "open")];
        let html = render_html(&draft, &lines, &reviews);
        assert!(html.contains("DRAFT"));
        assert!(html.contains("count"));
        assert!(html.contains("review_code"));
        assert!(html.contains("Line &lt;label&gt;"));
        assert!(html.contains("text value"));

        let approved = sample_version("approved", json!({"agi": "200.00"}));
        let approved_html = render_html(&approved, &[], &[]);
        assert!(approved_html.contains("APPROVED"));
    }

    #[test]
    fn renders_json_and_manifest_with_blocking_review_count() {
        let version = sample_version("ready", json!({"agi": "100.00"}));
        let lines = vec![sample_line("1040", "1a", Some(Decimal::from(100)), None)];
        let reviews = vec![
            sample_review("blocking", "open"),
            sample_review("warning", "open"),
        ];
        let rendered = render_json(&version, &lines, &reviews);
        let parsed: Value = serde_json::from_str(&rendered).expect("json");
        assert_eq!(parsed["review_items"].as_array().map(Vec::len), Some(2));
        let manifest_value = manifest(&version, &lines, &reviews, "json", "abc");
        assert_eq!(manifest_value["open_blocking_items"], 1);
        assert_eq!(manifest_value["form_codes"], json!(["1040"]));
        assert_eq!(decimal_string(Decimal::new(1234, 2)), "12.34");
    }

    #[tokio::test]
    async fn ensure_package_rejects_unknown_format_before_db() {
        let pool = PgPool::connect_lazy("postgres://unused/unused").expect("lazy pool");
        let err = ensure_package(&pool, "owner", "actor", Uuid::new_v4(), "pdf")
            .await
            .expect_err("invalid format");
        assert!(matches!(err, TaxError::Validation(_)));
    }
}
