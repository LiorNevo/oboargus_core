//! Return lifecycle, review rules, approval immutability, and audit tests.

use obolargus_core::tax::error::TaxError;
use obolargus_core::tax::review::{
    approve_return, create_drafts_response, load_return_version, return_detail_response,
    update_review_item,
};

#[path = "tax_support/mod.rs"]
mod support;
use support::{pool, unique_owner};

#[tokio::test]
async fn approval_locks_versions_supersedes_and_rejects_mutation() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let created =
        create_drafts_response(&pool, &owner, &owner, 2026, &["federal".to_string()], None)
            .await
            .expect("draft");
    let first_id = created["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let detail = return_detail_response(&pool, &owner, first_id)
        .await
        .expect("detail");
    assert_eq!(detail["version"]["status"], "ready");
    let approved = approve_return(&pool, &owner, &owner, first_id, Some("Reviewed"))
        .await
        .expect("approve");
    assert_eq!(approved["version"]["status"], "approved");
    assert!(approved["version"]["locked_at"].is_string());
    assert!(approved["package_manifest"].is_object());

    // Approved version and lines reject edits.
    let patch = sqlx::query("UPDATE tax_form_lines SET label='changed' WHERE return_version_id=$1")
        .bind(first_id)
        .execute(&pool)
        .await;
    assert!(patch.is_err());
    let delete = sqlx::query("DELETE FROM tax_return_versions WHERE id=$1")
        .bind(first_id)
        .execute(&pool)
        .await;
    assert!(delete.is_err());

    // New approved draft supersedes the prior one.
    let second = create_drafts_response(
        &pool,
        &owner,
        &owner,
        2026,
        &["federal".to_string()],
        Some(first_id),
    )
    .await
    .expect("second draft");
    let second_id = second["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    // Adding a review item resolves after validation; ensure ready.
    let second_detail = return_detail_response(&pool, &owner, second_id)
        .await
        .expect("detail2");
    if second_detail["version"]["status"] == "ready" {
        approve_return(&pool, &owner, &owner, second_id, None)
            .await
            .expect("approve2");
    } else {
        for item in second_detail["review_items"].as_array().unwrap() {
            if item["status"] == "open" {
                let item_id = item["id"].as_str().unwrap().parse().unwrap();
                update_review_item(&pool, &owner, &owner, item_id, "resolved", Some("checked"))
                    .await
                    .expect("resolve");
            }
        }
        approve_return(&pool, &owner, &owner, second_id, None)
            .await
            .expect("approve2");
    }
    let old = load_return_version(&pool, &owner, first_id)
        .await
        .expect("old");
    assert_eq!(old.status, "superseded");
    let _ = detail;
}

#[tokio::test]
async fn review_items_enforce_resolution_rules_and_audit() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let created =
        create_drafts_response(&pool, &owner, &owner, 2026, &["federal".to_string()], None)
            .await
            .expect("draft");
    let version_id: uuid::Uuid = created["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    // Insert a blocking review item linked to the draft.
    let item_id: uuid::Uuid = sqlx::query_scalar(
        r#"INSERT INTO tax_review_items
              (id, owner_id, household_id, tax_year, jurisdiction, return_version_id, code,
               severity, message, entity_ref, status, created_at, updated_at)
           SELECT $1, $2, household_id, 2026, 'federal', id, 'manual_block', 'blocking',
                  'Needs review', '{}'::jsonb, 'open', NOW(), NOW()
           FROM tax_return_versions WHERE id=$3
           RETURNING id"#,
    )
    .bind(uuid::Uuid::new_v4())
    .bind(&owner)
    .bind(version_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let error = update_review_item(&pool, &owner, &owner, item_id, "acknowledged", None).await;
    assert!(matches!(error, Err(TaxError::Validation(_))));
    let error = update_review_item(&pool, &owner, &owner, item_id, "resolved", Some("  ")).await;
    assert!(matches!(error, Err(TaxError::Validation(_))));
    let resolved = update_review_item(&pool, &owner, &owner, item_id, "resolved", Some("Verified"))
        .await
        .expect("resolve");
    assert_eq!(resolved["status"], "resolved");
    let audit_events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tax_audit_events WHERE owner_id=$1 AND entity_id=$2",
    )
    .bind(&owner)
    .bind(item_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(audit_events, 1);
}

#[tokio::test]
async fn owner_isolation_hides_versions() {
    let Some(pool) = pool().await else { return };
    let owner = unique_owner();
    let other = unique_owner();
    let created =
        create_drafts_response(&pool, &owner, &owner, 2026, &["federal".to_string()], None)
            .await
            .expect("draft");
    let version_id: uuid::Uuid = created["returns"][0]["version_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let error = load_return_version(&pool, &other, version_id).await;
    assert!(matches!(error, Err(TaxError::NotFound(_))));
}
