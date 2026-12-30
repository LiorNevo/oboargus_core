//! Draft assembly, provenance, blocking validation, and regeneration tests.

use rust_decimal::Decimal;
use serde_json::json;

use obolargus_core::tax::review::{
    create_drafts_response, patch_return_response, return_detail_response,
};

#[path = "tax_support/mod.rs"]
mod support;
use support::{add_carryforward, add_income, add_payment, pool, unique_owner};

#[tokio::test]
async fn draft_has_forms_provenance_and_blocking_missing_w2_issue() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    add_income(
        &pool,
        &owner,
        2026,
        "federal",
        "wages",
        Decimal::from(80_000),
        "Example Employer",
    )
    .await;
    add_income(
        &pool,
        &owner,
        2026,
        "federal",
        "interest",
        Decimal::from(1_000),
        "Example Broker",
    )
    .await;
    add_payment(
        &pool,
        &owner,
        2026,
        "federal",
        "withholding",
        Decimal::from(10_000),
    )
    .await;
    let created =
        create_drafts_response(&pool, &owner, &owner, 2026, &["federal".to_string()], None)
            .await
            .expect("draft");
    let version_id = created["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let detail = return_detail_response(&pool, &owner, version_id)
        .await
        .expect("detail");
    assert_eq!(detail["version"]["status"], "needs_review");
    assert!(
        detail["review_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["code"] == "missing_w2")
    );
    let forms = detail["forms"].as_array().unwrap();
    assert!(forms.iter().any(|f| f["form_code"] == "1040"));
    assert!(forms.iter().any(|f| f["form_code"] == "Schedule1"));
    assert!(forms.iter().any(|f| f["form_code"] == "ScheduleB"));
    let lines = forms
        .iter()
        .flat_map(|f| f["lines"].as_array().unwrap().iter())
        .collect::<Vec<_>>();
    assert!(!lines.is_empty());
    for line in lines {
        assert!(
            !line["provenance_kind"]
                .as_str()
                .unwrap_or_default()
                .is_empty()
        );
        assert!(!line["provenance"].to_string().is_empty());
        assert!(line["provenance"].is_object());
    }
    assert!(detail["validation"]["blocking"].as_i64().unwrap_or(0) >= 1);
}

#[tokio::test]
async fn draft_includes_at_risk_basis_forms_and_patch_regenerates() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    add_carryforward(
        &pool,
        &owner,
        "federal",
        "basis_loss",
        2024,
        Decimal::from(900),
    )
    .await;
    let created =
        create_drafts_response(&pool, &owner, &owner, 2026, &["federal".to_string()], None)
            .await
            .expect("draft");
    let version_id = created["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let detail = return_detail_response(&pool, &owner, version_id)
        .await
        .expect("detail");
    assert!(
        detail["forms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["form_code"] == "6198")
    );
    assert!(
        detail["forms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["form_code"] == "K1BasisWorksheet")
    );
    let prior_total = detail["key_totals"]["total_tax"]
        .as_str()
        .unwrap()
        .to_string();

    let patched = patch_return_response(
        &pool,
        &owner,
        &owner,
        version_id,
        &[
            json!({"fact_key": "wages", "value": "120000"}),
            json!({"fact_key": "dependent_care_expenses", "value": "5000"}),
        ],
    )
    .await
    .expect("patch");
    assert!(
        patched["forms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["form_code"] == "2441")
    );
    assert_ne!(
        patched["key_totals"]["total_tax"].as_str().unwrap(),
        prior_total
    );
    assert!(
        patched["forms"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|f| f["lines"].as_array().unwrap().iter())
            .all(|l| l["provenance"].is_object())
    );

    // Unknown fact keys are rejected.
    let error = patch_return_response(
        &pool,
        &owner,
        &owner,
        version_id,
        &[json!({"fact_key": "not_a_fact", "value": "1"})],
    )
    .await;
    assert!(error.is_err());
}

#[tokio::test]
async fn proprietary_forms_and_regeneration_are_deterministic() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    add_income(
        &pool,
        &owner,
        2026,
        "NY",
        "wages",
        Decimal::from(75_000),
        "Example Employer",
    )
    .await;
    add_income(
        &pool,
        &owner,
        2026,
        "federal",
        "wages",
        Decimal::from(75_000),
        "Example Employer",
    )
    .await;
    add_income(
        &pool,
        &owner,
        2026,
        "federal",
        "partnership_ordinary",
        Decimal::from(10_000),
        "Example Fund",
    )
    .await;
    let created = create_drafts_response(
        &pool,
        &owner,
        &owner,
        2026,
        &["NY".to_string(), "federal".to_string()],
        None,
    )
    .await
    .expect("drafts");
    assert_eq!(created["returns"].as_array().map(Vec::len), Some(2));
    let ny_id = created["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let detail = return_detail_response(&pool, &owner, ny_id)
        .await
        .expect("ny detail");
    assert!(
        detail["forms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["form_code"] == "IT201")
    );
    assert!(
        detail["forms"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["form_code"] == "IT2")
    );
    let before = detail["key_totals"].clone();
    let same = patch_return_response(&pool, &owner, &owner, ny_id, &[])
        .await
        .expect("noop patch");
    assert_eq!(same["key_totals"], before);
}
