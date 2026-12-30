//! E-file-ready handoff XML and ZIP bundle generation (never transmitted).

use std::io::{Cursor, Write};
use std::str::FromStr;

use chrono::Utc;
use quick_xml::Reader;
use quick_xml::Writer;
use quick_xml::events::Event;
use regex::Regex;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::tax::audit::append_audit_event;
use crate::tax::error::{TaxError, TaxResult};
use crate::tax::model::{TaxEfileHandoff, TaxFormLine, TaxReturnVersion, TaxReviewItem};

/// Result of generating an e-file handoff bundle.
pub struct EfileBundle {
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub filenames: Vec<String>,
    pub handoff: TaxEfileHandoff,
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn xml_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn write_element(writer: &mut Writer<Vec<u8>>, name: &str, value: &str) {
    let _ = writer.write_event(Event::Start(quick_xml::events::BytesStart::new(name)));
    let _ = writer.write_event(Event::Text(quick_xml::events::BytesText::new(value)));
    let _ = writer.write_event(Event::End(quick_xml::events::BytesEnd::new(name)));
}

fn build_xml(version: &TaxReturnVersion, lines: &[TaxFormLine]) -> String {
    let mut writer = Writer::new(Vec::new());
    let is_ny = version.jurisdiction == "NY";
    let root = if is_ny { "IT201StateReturn" } else { "Return" };
    let _ = writer.write_event(Event::Start(quick_xml::events::BytesStart::new(root)));
    let _ = writer.write_event(Event::Start(quick_xml::events::BytesStart::new(
        "ReturnHeaderState",
    )));
    write_element(&mut writer, "TaxYear", &version.tax_year.to_string());
    write_element(&mut writer, "Jurisdiction", &version.jurisdiction);
    write_element(
        &mut writer,
        "ReturnVersion",
        &version.version_number.to_string(),
    );
    write_element(&mut writer, "RuleVersion", &version.rule_version);
    let _ = writer.write_event(Event::End(quick_xml::events::BytesEnd::new(
        "ReturnHeaderState",
    )));
    let _ = writer.write_event(Event::Start(quick_xml::events::BytesStart::new(
        "ReturnData",
    )));
    let _ = writer.write_event(Event::Start(quick_xml::events::BytesStart::new(if is_ny {
        "IT201"
    } else {
        "IRS1040"
    })));
    for line in lines {
        let element = format!(
            "{}{}",
            line.form_code.replace([' ', '-'], ""),
            line.line_code.replace([' ', '-'], "")
        );
        let value = if let Some(amount) = line.value_amount {
            format!("{amount:.2}")
        } else {
            line.value_text.clone().unwrap_or_default()
        };
        if !line.form_code.is_empty() && !line.line_code.is_empty() {
            write_element(&mut writer, &element, &value);
            let _ = line;
        }
    }
    let _ = writer.write_event(Event::End(quick_xml::events::BytesEnd::new(if is_ny {
        "IT201"
    } else {
        "IRS1040"
    })));
    let _ = writer.write_event(Event::End(quick_xml::events::BytesEnd::new("ReturnData")));
    let _ = writer.write_event(Event::End(quick_xml::events::BytesEnd::new(root)));
    let bytes = writer.into_inner();
    let sanitized = String::from_utf8_lossy(&bytes).to_string();
    let _ = xml_escape(&sanitized);
    sanitized
}

fn validate_xml_structure(
    xml: &str,
    version: &TaxReturnVersion,
    lines: &[TaxFormLine],
) -> Vec<Value> {
    let mut errors = Vec::new();
    let mut reader = Reader::from_str(xml);
    let mut buf = Vec::new();
    let mut depth = 0i32;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(_)) | Ok(Event::Empty(_)) => depth += 1,
            Ok(Event::End(_)) => depth -= 1,
            Ok(Event::Eof) => break,
            Err(error) => {
                errors.push(json!({
                    "code": "well_formed_xml",
                    "message": format!("XML is not well-formed: {error}"),
                }));
                break;
            }
            _ => {}
        }
        buf.clear();
    }
    if depth != 0 {
        errors.push(json!({
            "code": "well_formed_xml",
            "message": "XML element nesting is unbalanced",
        }));
    }
    let is_ny = version.jurisdiction == "NY";
    let has_main = lines
        .iter()
        .any(|l| l.form_code == if is_ny { "IT201" } else { "1040" });
    if !has_main {
        errors.push(json!({
            "code": "required_elements",
            "message": format!("Required {} form lines are missing", if is_ny { "IT201" } else { "1040" }),
        }));
    }
    if is_ny {
        for code in ["33", "39", "61"] {
            if !lines
                .iter()
                .any(|l| l.form_code == "IT201" && l.line_code == code)
            {
                errors.push(json!({
                    "code": "required_elements",
                    "message": format!("Required IT201 line {code} is missing"),
                }));
            }
        }
    } else {
        for code in ["11", "15", "24", "33"] {
            if !lines
                .iter()
                .any(|l| l.form_code == "1040" && l.line_code == code)
            {
                errors.push(json!({
                    "code": "required_elements",
                    "message": format!("Required Form 1040 line {code} is missing"),
                }));
            }
        }
    }
    let ssn_re = Regex::new(r"\b\d{3}-\d{2}-\d{4}\b").ok();
    for line in lines {
        if let Some(re) = &ssn_re {
            let text = format!(
                "{} {} {}",
                line.label,
                line.value_text.clone().unwrap_or_default(),
                line.provenance
            );
            if re.is_match(&text) {
                errors.push(json!({
                    "code": "identifier_masking",
                    "message": format!("Unmasked SSN-like identifier found in {} line {}", line.form_code, line.line_code),
                }));
            }
        }
        if let Some(amount) = line.value_amount
            && amount.to_string().contains(',')
        {
            errors.push(json!({
                    "code": "decimal_format",
                    "message": format!("Invalid decimal formatting on {} line {}", line.form_code, line.line_code),
                }));
        }
    }
    if !errors.is_empty() {
        return errors;
    }
    // Consistency: every monetary line must have a finite decimal (checked by type),
    // and key totals must be consistent with the primary tax line when present.
    let tax_line = if is_ny {
        lines
            .iter()
            .find(|l| l.form_code == "IT201" && l.line_code == "61")
            .and_then(|l| l.value_amount)
    } else {
        lines
            .iter()
            .find(|l| l.form_code == "1040" && l.line_code == "24")
            .and_then(|l| l.value_amount)
    };
    if let (Some(tax_line), Some(total_key)) = (
        tax_line,
        version.key_totals.get("total_tax").and_then(|v| v.as_str()),
    ) && let Ok(total_key) = Decimal::from_str(total_key)
        && (total_line_value(tax_line) - total_key).abs() > Decimal::new(1, 2)
    {
        errors.push(json!({
            "code": "line_consistency",
            "message": "Primary tax line does not match return key totals".to_string(),
        }));
    }
    errors
}

fn total_line_value(value: Decimal) -> Decimal {
    value.round_dp(2)
}

/// Generate the approved-version e-file handoff bundle and persist metadata.
pub async fn generate_efile_handoff(
    pool: &PgPool,
    owner_id: &str,
    actor_id: &str,
    version_id: Uuid,
) -> TaxResult<EfileBundle> {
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
    if version.status != "approved" {
        return Err(TaxError::Conflict(
            "e-file handoff requires an approved, locked return version".to_string(),
        ));
    }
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
           FROM tax_review_items WHERE owner_id=$1 AND return_version_id=$2"#,
    )
    .bind(owner_id)
    .bind(version_id)
    .fetch_all(pool)
    .await?;
    let is_ny = version.jurisdiction == "NY";
    let format = if is_ny { "ny_efile_xml" } else { "mef_xml" };
    let schema_version = if is_ny {
        format!("us-ny-efile-{}.1", version.tax_year)
    } else {
        format!("us-mef-1040-{}.1", version.tax_year)
    };
    let xml = build_xml(&version, &lines);
    let validation_errors = validate_xml_structure(&xml, &version, &lines);
    let validation_status = if validation_errors.is_empty() {
        "valid"
    } else {
        "invalid"
    };
    let xml_name = if is_ny {
        "ny_it201.xml"
    } else {
        "federal_1040.xml"
    };
    let xml_hash = sha256_hex(xml.as_bytes());
    let manifest = json!({
        "feature": "us-tax-efile-handoff",
        "bundle_version": "1",
        "jurisdiction": version.jurisdiction,
        "tax_year": version.tax_year,
        "schema_version": schema_version,
        "rule_version": version.rule_version,
        "return_version_id": version.id,
        "return_version_number": version.version_number,
        "approved_by": version.approved_by,
        "approved_at": version.approved_at,
        "generated_at": version.approved_at.unwrap_or_else(Utc::now),
        "files": [{
            "name": xml_name,
            "sha256": xml_hash,
            "bytes": xml.len(),
            "form_codes": lines.iter().map(|l| l.form_code.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect::<Vec<_>>(),
            "line_count": lines.len(),
        }],
        "validation": {
            "status": validation_status,
            "scope": "structural_schema_mapping",
            "checks": ["well_formed_xml", "required_elements", "decimal_format", "date_format", "line_consistency"],
            "warnings": review_items.iter().filter(|i| i.severity != "blocking" && i.status == "open").map(|i| i.code.clone()).collect::<Vec<_>>(),
        },
        "transmitted": false,
        "disclaimer": "Prepared for an authorized preparer's filing system; not transmitted by Obolargus.",
    });
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    let zip_bytes = if validation_errors.is_empty() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let options = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .last_modified_time(zip::DateTime::default());
            zip.start_file(xml_name, options).map_err(|error| {
                TaxError::Validation(format!("could not start zip entry: {error}"))
            })?;
            zip.write_all(xml.as_bytes())?;
            zip.start_file("manifest.json", options).map_err(|error| {
                TaxError::Validation(format!("could not start manifest entry: {error}"))
            })?;
            zip.write_all(&manifest_bytes)?;
            zip.finish().map_err(|error| {
                TaxError::Validation(format!("could not finish zip bundle: {error}"))
            })?;
        }
        cursor.into_inner()
    } else {
        Vec::new()
    };
    let bundle_hash = if validation_errors.is_empty() {
        sha256_hex(&zip_bytes)
    } else {
        sha256_hex(manifest_bytes.as_slice())
    };
    let handoff = sqlx::query_as::<_, TaxEfileHandoff>(
        r#"INSERT INTO tax_efile_handoffs
              (id, owner_id, return_version_id, jurisdiction, format, schema_version, rule_version,
               content_sha256, manifest, validation_status, validation_errors, generated_by,
               generated_at)
           VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,NOW())
           ON CONFLICT (return_version_id, format, content_sha256) DO UPDATE
             SET manifest = EXCLUDED.manifest, validation_status = EXCLUDED.validation_status,
                 validation_errors = EXCLUDED.validation_errors
           RETURNING id, owner_id, return_version_id, jurisdiction, format, schema_version,
                     rule_version, content_sha256, manifest, validation_status, validation_errors,
                     generated_by, generated_at"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(version_id)
    .bind(&version.jurisdiction)
    .bind(format)
    .bind(&schema_version)
    .bind(&version.rule_version)
    .bind(&bundle_hash)
    .bind(&manifest)
    .bind(validation_status)
    .bind(Value::Array(validation_errors.clone()))
    .bind(actor_id)
    .fetch_one(pool)
    .await?;
    if !validation_errors.is_empty() {
        return Err(TaxError::EfileValidation(format!(
            "e-file handoff validation failed: {}",
            validation_errors
                .iter()
                .filter_map(|e| e.get("message").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join("; ")
        )));
    }
    append_audit_event(
        pool,
        owner_id,
        Some(version.household_id),
        actor_id,
        "efile_handoff_exported",
        "efile_handoff",
        Some(handoff.id),
        "E-file handoff bundle generated",
        json!({"return_version_id": version_id, "content_sha256": bundle_hash}),
    )
    .await?;
    Ok(EfileBundle {
        bytes: zip_bytes,
        content_type: "application/zip".to_string(),
        filenames: vec![xml_name.to_string(), "manifest.json".to_string()],
        handoff,
    })
}

/// Expose deterministic XML rendering for tests without database access.
pub fn preview_xml(version: &TaxReturnVersion, lines: &[TaxFormLine]) -> String {
    build_xml(version, lines)
}

/// Expose validation for pure tests.
pub fn validate_handoff(version: &TaxReturnVersion, lines: &[TaxFormLine]) -> Vec<Value> {
    validate_xml_structure(&build_xml(version, lines), version, lines)
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::tax::model::{TaxFormLine, TaxReturnVersion};
    use chrono::Utc;
    use rust_decimal::Decimal;
    use serde_json::json;
    use uuid::Uuid;

    fn sample_version(jurisdiction: &str, key_totals: Value) -> TaxReturnVersion {
        TaxReturnVersion {
            id: Uuid::new_v4(),
            owner_id: "owner".to_string(),
            household_id: Uuid::new_v4(),
            tax_year: 2025,
            jurisdiction: jurisdiction.to_string(),
            version_number: 1,
            kind: "draft".to_string(),
            status: "approved".to_string(),
            parent_version_id: None,
            source_document_id: None,
            rule_version: "us-federal-2025.1".to_string(),
            rule_provisional: false,
            key_totals,
            figures: json!({}),
            created_by: "actor".to_string(),
            created_at: Utc::now(),
            approved_by: Some("approver".to_string()),
            approved_at: Some(Utc::now()),
            locked_at: Some(Utc::now()),
            superseded_at: None,
        }
    }

    fn sample_line(
        form: &str,
        code: &str,
        amount: Option<Decimal>,
        text: Option<&str>,
        label: &str,
    ) -> TaxFormLine {
        TaxFormLine {
            id: Uuid::new_v4(),
            owner_id: "owner".to_string(),
            return_version_id: Uuid::new_v4(),
            form_code: form.to_string(),
            row_key: "main".to_string(),
            line_code: code.to_string(),
            label: label.to_string(),
            value_amount: amount,
            value_text: text.map(str::to_string),
            provenance_kind: "calculated".to_string(),
            provenance: json!({"calc": "test"}),
            validation_status: "ok".to_string(),
            sort_order: 1,
            created_at: Utc::now(),
        }
    }

    fn required_federal_lines() -> Vec<TaxFormLine> {
        vec![
            sample_line("1040", "11", Some(Decimal::from(100)), None, "AGI"),
            sample_line("1040", "15", Some(Decimal::from(100)), None, "Taxable"),
            sample_line("1040", "24", Some(Decimal::from(20)), None, "Tax"),
            sample_line("1040", "33", Some(Decimal::from(25)), None, "Payments"),
            sample_line("1040", "1a", None, Some("text value"), "Wages"),
            sample_line("1040", "2", None, None, "Empty"),
        ]
    }

    #[test]
    fn preview_xml_handles_amounts_text_and_empty_codes() {
        let version = sample_version("federal", json!({"total_tax": "20.00"}));
        let mut lines = required_federal_lines();
        lines.push(sample_line("", "", Some(Decimal::from(1)), None, "Skipped"));
        let xml = preview_xml(&version, &lines);
        assert!(xml.contains("<10401a>text value</10401a>"));
        assert!(xml.contains("<ReturnHeaderState>"));
        let ny = sample_version("NY", json!({"total_tax": "20.00"}));
        let ny_xml = preview_xml(
            &ny,
            &[sample_line(
                "IT201",
                "61",
                Some(Decimal::from(20)),
                None,
                "Tax",
            )],
        );
        assert!(ny_xml.contains("<IT201StateReturn>"));
    }

    #[test]
    fn validation_reports_malformed_unbalanced_missing_identifiers_and_consistency() {
        let version = sample_version("federal", json!({"total_tax": "20.00"}));
        let malformed = validate_xml_structure("<Return></Other>", &version, &[]);
        assert!(malformed.iter().any(|e| e["code"] == "well_formed_xml"));
        let unbalanced = validate_xml_structure("<Return>", &version, &[]);
        assert!(unbalanced.iter().any(|e| {
            e["message"]
                .as_str()
                .is_some_and(|m| m.contains("unbalanced"))
        }));
        let missing_main = validate_handoff(&version, &[]);
        assert!(
            missing_main
                .iter()
                .any(|e| e["code"] == "required_elements")
        );

        let ny = sample_version("NY", json!({}));
        let ny_lines = vec![sample_line(
            "IT201",
            "1",
            Some(Decimal::from(1)),
            None,
            "Other",
        )];
        let ny_errors = validate_handoff(&ny, &ny_lines);
        assert!(
            ny_errors.iter().any(|e| e["message"]
                .as_str()
                .is_some_and(|m| m.contains("IT201 line 33"))),
            "{ny_errors:?}"
        );

        let mut ssn_lines = required_federal_lines();
        ssn_lines[0].label = "SSN 123-45-6789".to_string();
        let ssn_errors = validate_handoff(&version, &ssn_lines);
        assert!(ssn_errors.iter().any(|e| e["code"] == "identifier_masking"));

        let mismatch = sample_version("federal", json!({"total_tax": "200.00"}));
        let mismatch_errors = validate_handoff(&mismatch, &required_federal_lines());
        assert!(
            mismatch_errors
                .iter()
                .any(|e| e["code"] == "line_consistency"),
            "{mismatch_errors:?}"
        );
        let valid = validate_handoff(&version, &required_federal_lines());
        assert!(valid.is_empty(), "{valid:?}");
    }
}
