//! E-file handoff XML validation, manifest scope, and bundle tests.

use chrono::Utc;
use obolargus_core::tax::efile::{generate_efile_handoff, validate_handoff};
use obolargus_core::tax::error::TaxError;
use obolargus_core::tax::model::{TaxFormLine, TaxReturnVersion};
use rust_decimal::Decimal;
use uuid::Uuid;

use obolargus_core::tax::review::{approve_return, create_drafts_response};

#[path = "tax_support/mod.rs"]
mod support;
use support::{pool, unique_owner};

fn synthetic_version(jurisdiction: &str) -> TaxReturnVersion {
    TaxReturnVersion {
        id: Uuid::new_v4(),
        owner_id: "owner".into(),
        household_id: Uuid::new_v4(),
        tax_year: 2026,
        jurisdiction: jurisdiction.into(),
        version_number: 1,
        kind: "draft".into(),
        status: "approved".into(),
        parent_version_id: None,
        source_document_id: None,
        rule_version: "us-federal-2026.0-provisional".into(),
        rule_provisional: true,
        key_totals: serde_json::json!({"total_tax": "1000.00"}),
        figures: serde_json::json!({}),
        created_by: "owner".into(),
        created_at: Utc::now(),
        approved_by: Some("owner".into()),
        approved_at: Some(Utc::now()),
        locked_at: Some(Utc::now()),
        superseded_at: None,
    }
}

fn line(form: &str, code: &str, amount: Decimal) -> TaxFormLine {
    TaxFormLine {
        id: Uuid::new_v4(),
        owner_id: "owner".into(),
        return_version_id: Uuid::new_v4(),
        form_code: form.into(),
        row_key: "main".into(),
        line_code: code.into(),
        label: format!("Line {code}"),
        value_amount: Some(amount),
        value_text: None,
        provenance_kind: "calculated".into(),
        provenance: serde_json::json!({"calculation": "test"}),
        validation_status: "ok".into(),
        sort_order: 0,
        created_at: Utc::now(),
    }
}

#[test]
fn pure_handoff_validation_requires_forms_and_blocks_ssn_leaks() {
    let version = synthetic_version("federal");
    let good = vec![
        line("1040", "11", Decimal::from(1000)),
        line("1040", "15", Decimal::from(900)),
        line("1040", "24", Decimal::from(1000)),
        line("1040", "33", Decimal::from(1000)),
    ];
    assert!(validate_handoff(&version, &good).is_empty());
    let mut generated = obolargus_core::tax::efile::preview_xml(&version, &good);
    assert!(generated.contains("<Return>"));
    generated.push_str("unclosed");
    let bad = vec![line("1040", "11", Decimal::from(1000))];
    let errors = validate_handoff(&version, &bad);
    assert!(errors.iter().any(|e| e["code"] == "required_elements"));
    let mut leak = line("1040", "11", Decimal::from(1000));
    leak.value_text = Some("SSN 123-45-6789".into());
    assert!(
        validate_handoff(&version, &[leak])
            .iter()
            .any(|e| e["code"] == "identifier_masking")
    );
    let _ = &mut generated;
}

#[tokio::test]
async fn approved_version_generates_deterministic_zip_and_draft_is_rejected() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let created =
        create_drafts_response(&pool, &owner, &owner, 2026, &["federal".to_string()], None)
            .await
            .expect("draft");
    let version_id = created["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let draft = generate_efile_handoff(&pool, &owner, &owner, version_id).await;
    assert!(matches!(draft, Err(TaxError::Conflict(_))));

    let detail = obolargus_core::tax::review::return_detail_response(&pool, &owner, version_id)
        .await
        .expect("detail");
    if detail["version"]["status"] != "ready" {
        for item in detail["review_items"].as_array().unwrap() {
            if item["status"] == "open" {
                obolargus_core::tax::review::update_review_item(
                    &pool,
                    &owner,
                    &owner,
                    item["id"].as_str().unwrap().parse().unwrap(),
                    "resolved",
                    Some("checked"),
                )
                .await
                .expect("resolve");
            }
        }
    }
    approve_return(&pool, &owner, &owner, version_id, None)
        .await
        .expect("approve");
    let bundle = generate_efile_handoff(&pool, &owner, &owner, version_id)
        .await
        .expect("handoff");
    assert_eq!(bundle.content_type, "application/zip");
    assert!(bundle.bytes.starts_with(b"PK"));
    assert_eq!(bundle.handoff.manifest["transmitted"], false);
    assert_eq!(bundle.handoff.validation_status, "valid");
    assert_eq!(
        bundle.handoff.manifest["validation"]["scope"],
        "structural_schema_mapping"
    );
    assert_eq!(bundle.handoff.schema_version, "us-mef-1040-2026.1");
    let second = generate_efile_handoff(&pool, &owner, &owner, version_id)
        .await
        .expect("handoff2");
    assert_eq!(bundle.bytes, second.bytes);
    {
        let forbidden = "123-45-6789";
        assert!(!String::from_utf8_lossy(&bundle.bytes).contains(forbidden));
    }
    let _ = bundle.filenames;

    // NY handoff uses NY schema and file.
    let ny = create_drafts_response(&pool, &owner, &owner, 2026, &["NY".to_string()], None)
        .await
        .expect("ny");
    let ny_id = ny["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let ny_detail = obolargus_core::tax::review::return_detail_response(&pool, &owner, ny_id)
        .await
        .expect("ny detail");
    if ny_detail["version"]["status"] != "ready" {
        for item in ny_detail["review_items"].as_array().unwrap() {
            if item["status"] == "open" {
                obolargus_core::tax::review::update_review_item(
                    &pool,
                    &owner,
                    &owner,
                    item["id"].as_str().unwrap().parse().unwrap(),
                    "resolved",
                    Some("checked"),
                )
                .await
                .expect("resolve ny");
            }
        }
    }
    approve_return(&pool, &owner, &owner, ny_id, None)
        .await
        .expect("approve ny");
    let ny_bundle = generate_efile_handoff(&pool, &owner, &owner, ny_id)
        .await
        .expect("ny handoff");
    assert_eq!(ny_bundle.handoff.format, "ny_efile_xml");
    assert_eq!(ny_bundle.handoff.schema_version, "us-ny-efile-2026.1");
}
