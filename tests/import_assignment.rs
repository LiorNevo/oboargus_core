//! Import destination assignment, commit blockers, and branch isolation.

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::DomainId;
use obolargus_core::imports::adapter::AdapterRegistry;
use obolargus_core::imports::assignment;
use obolargus_core::imports::commit::commit_session;
use obolargus_core::imports::error::ImportError;
use obolargus_core::imports::review::preview;
use obolargus_core::imports::session::{
    create_session_with_destination, list_records, process_session,
};
use obolargus_core::imports::storage::{StorageConfig, store_upload};
use obolargus_core::portfolio_tree::{ensure_portfolio_tree, parse_valid, resolve_tree_at};
use uuid::Uuid;

async fn storage() -> StorageConfig {
    let (identity, recipient) = package::keygen();
    StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec!["text/csv".to_string()],
        ..StorageConfig::default()
    }
}

#[tokio::test]
async fn destination_is_required_and_routes_records_to_selected_portfolio() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = format!("owner-assign-{}", Uuid::new_v4());
    let roots = ensure_portfolio_tree(&pool, &owner, false, chrono::Utc::now())
        .await
        .expect("tree");
    let nevo = roots.nevo_family.as_uuid();
    let storage = storage().await;
    let csv = b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-02,Buy,ABC,Example,10,12.50,-125.00\n";

    let blocked = create_session_with_destination(&pool, &owner, "upload", None, None)
        .await
        .expect("session");
    store_upload(
        &pool,
        &storage,
        &owner,
        blocked.id,
        "schwab.csv",
        Some("text/csv"),
        csv,
    )
    .await
    .expect("upload");
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        &owner,
        blocked.id,
    )
    .await
    .expect("process");
    let staged = preview(&pool, &owner, blocked.id).await.expect("preview");
    assert!(!staged.can_commit);
    assert!(!staged.commit_blockers.is_empty());
    assert_eq!(
        staged.record_assignments[0].scope,
        assignment::SCOPE_PORTFOLIO_REQUIRED
    );
    assert_eq!(
        staged.record_assignments[0].blocker.as_deref(),
        Some("portfolio_destination_required")
    );
    assert!(matches!(
        commit_session(&pool, &owner, blocked.id).await,
        Err(ImportError::Validation(_))
    ));

    let assigned = create_session_with_destination(&pool, &owner, "upload", None, Some(nevo))
        .await
        .expect("assigned session");
    store_upload(
        &pool,
        &storage,
        &owner,
        assigned.id,
        "schwab.csv",
        Some("text/csv"),
        b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-03,Buy,ABC,Example,10,13.00,-130.00\n",
    )
    .await
    .expect("upload");
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        &owner,
        assigned.id,
    )
    .await
    .expect("process");
    let staged = preview(&pool, &owner, assigned.id).await.expect("preview");
    assert!(staged.can_commit, "{:?}", staged.commit_blockers);
    assert_eq!(staged.record_assignments[0].assignment_source, "load");
    assert_eq!(
        staged.record_assignments[0].effective_destination_portfolio_id,
        Some(nevo)
    );
    let report = commit_session(&pool, &owner, assigned.id)
        .await
        .expect("commit");
    assert_eq!(report.counts.records.get("transaction"), Some(&1));
    let record = list_records(&pool, assigned.id)
        .await
        .expect("records")
        .remove(0);
    assert_eq!(record.target_entity_id, Some(nevo));
    let fact_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM temporal_facts WHERE portfolio_id = $1 AND fact_type = 'import.record'",
    )
    .bind(nevo)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(fact_count, 1);

    // Re-running the same unchanged content is idempotent for facts.
    let rerun = create_session_with_destination(&pool, &owner, "upload", None, Some(nevo))
        .await
        .expect("rerun session");
    store_upload(
        &pool,
        &storage,
        &owner,
        rerun.id,
        "schwab.csv",
        Some("text/csv"),
        b"Date,Action,Symbol,Description,Quantity,Price,Amount\n2026-01-03,Buy,ABC,Example,10,13.00,-130.00\n",
    )
    .await
    .expect("upload");
    process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        &owner,
        rerun.id,
    )
    .await
    .expect("process");
    let rerun_report = commit_session(&pool, &owner, rerun.id)
        .await
        .expect("commit rerun");
    assert_eq!(rerun_report.counts.created, 0);
    let fact_count_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM temporal_facts WHERE portfolio_id = $1 AND fact_type = 'import.record'",
    )
    .bind(nevo)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(fact_count_after, fact_count);

    // Tree still resolves and the unrelated Ariela root has no value.
    let tree = resolve_tree_at(
        &pool,
        &owner,
        parse_valid(Some("2026-01-05")).unwrap(),
        None,
    )
    .await
    .expect("tree");
    assert_eq!(tree.roots.len(), 3);
    assert!(tree.roots[1].value.is_none());
    guard.cleanup().await;
}

#[test]
fn scope_classifier_covers_exemptions_and_fails_closed_for_unknown_types() {
    for record_type in [
        "position",
        "holding",
        "transaction",
        "event",
        "valuation",
        "contribution",
        "distribution",
        "capital_call",
        "ytd_distribution",
        "bx_equity_snapshot",
        "allocation",
        "mystery_economic_record",
    ] {
        assert_eq!(
            assignment::record_scope(record_type),
            assignment::SCOPE_PORTFOLIO_REQUIRED,
            "{record_type}"
        );
        assert!(assignment::requires_portfolio_destination(record_type));
    }
    for record_type in [
        "asset",
        "asset_reference",
        "market_price",
        "market_data",
        "price",
        "quote",
        "reference",
    ] {
        assert_eq!(
            assignment::record_scope(record_type),
            assignment::SCOPE_ASSET_LEVEL,
            "{record_type}"
        );
        assert!(!assignment::requires_portfolio_destination(record_type));
    }
    for record_type in [
        "document",
        "tax_document",
        "tax_form",
        "tax_line",
        "tax_record",
        "ptet_summary",
        "k1_summary",
        "composite_withholding",
        "schedule_k1",
    ] {
        assert_eq!(
            assignment::record_scope(record_type),
            assignment::SCOPE_DOCUMENT_OR_TAX,
            "{record_type}"
        );
        assert!(!assignment::requires_portfolio_destination(record_type));
    }
}

#[tokio::test]
async fn asset_level_and_document_tax_records_do_not_require_a_destination() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = format!("owner-exempt-{}", Uuid::new_v4());
    ensure_portfolio_tree(&pool, &owner, false, chrono::Utc::now())
        .await
        .expect("tree");
    let session = create_session_with_destination(&pool, &owner, "upload", None, None)
        .await
        .expect("session");
    for (record_type, key) in [
        ("market_price", "price:abc:2026-01-02"),
        ("tax_form", "tax:2025:k1"),
    ] {
        sqlx::query(
            "INSERT INTO import_records
                 (id, session_id, owner_id, record_type, natural_key, adapter_id,
                  adapter_version, payload, status, created_at)
             VALUES ($1, $2, $3, $4, $5, 'fixture', '1.0', '{}'::jsonb, 'staged', NOW())",
        )
        .bind(Uuid::new_v4())
        .bind(session.id)
        .bind(&owner)
        .bind(record_type)
        .bind(key)
        .execute(&pool)
        .await
        .expect("record");
    }
    sqlx::query("UPDATE import_sessions SET status = 'review', phase = 'review' WHERE id = $1")
        .bind(session.id)
        .execute(&pool)
        .await
        .expect("review");
    let staged = preview(&pool, &owner, session.id).await.expect("preview");
    assert!(staged.can_commit, "{:?}", staged.commit_blockers);
    assert!(staged.commit_blockers.is_empty());
    assert!(staged.portfolios.len() >= 19);
    let assignments: std::collections::HashMap<_, _> = staged
        .record_assignments
        .iter()
        .map(|item| (item.record_type.as_str(), item))
        .collect();
    assert_eq!(
        assignments["market_price"].scope,
        assignment::SCOPE_ASSET_LEVEL
    );
    assert_eq!(
        assignments["tax_form"].scope,
        assignment::SCOPE_DOCUMENT_OR_TAX
    );
    assert!(assignments.values().all(|item| item.blocker.is_none()));
    let report = commit_session(&pool, &owner, session.id)
        .await
        .expect("exempt commit");
    assert_eq!(report.counts.records.get("market_price"), Some(&1));
    assert_eq!(report.counts.records.get("tax_form"), Some(&1));
    let rows: Vec<(Option<Uuid>, String)> =
        sqlx::query_as("SELECT target_entity_id, status FROM import_records WHERE session_id = $1")
            .bind(session.id)
            .fetch_all(&pool)
            .await
            .expect("committed records");
    assert!(
        rows.iter()
            .all(|(target, status)| target.is_none() && status == "committed")
    );
    guard.cleanup().await;
}

#[tokio::test]
async fn mapping_validation_rejects_foreign_portfolios_and_invalid_shares() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = format!("owner-map-{}", Uuid::new_v4());
    let other = format!("owner-map-other-{}", Uuid::new_v4());
    let roots = ensure_portfolio_tree(&pool, &owner, false, chrono::Utc::now())
        .await
        .expect("tree");
    let other_roots = ensure_portfolio_tree(&pool, &other, false, chrono::Utc::now())
        .await
        .expect("other tree");
    let foreign = other_roots.ariela.as_uuid();
    let session = create_session_with_destination(&pool, &owner, "upload", None, None)
        .await
        .expect("session");
    sqlx::query(
        "INSERT INTO import_records
             (id, session_id, owner_id, record_type, natural_key, adapter_id,
              adapter_version, payload, status, created_at)
         VALUES ($1, $2, $3, 'position', 'key', 'fixture', '1.0', '{}'::jsonb,
                 'staged', NOW())",
    )
    .bind(Uuid::new_v4())
    .bind(session.id)
    .bind(&owner)
    .execute(&pool)
    .await
    .expect("record");
    let own = roots.nevo_family.as_uuid();
    assert!(matches!(
        save_for(&pool, &owner, session.id, foreign, None).await,
        Err(ImportError::Validation(_))
    ));
    assert!(matches!(
        save_for(&pool, &owner, session.id, own, Some("1.5")).await,
        Err(ImportError::Validation(_))
    ));
    assert!(
        save_for(&pool, &owner, session.id, own, Some("0.7"))
            .await
            .is_ok()
    );
    // The stored mapping overrides the load destination in preview.
    let staged = preview(&pool, &owner, session.id).await.expect("preview");
    assert_eq!(staged.record_assignments[0].assignment_source, "mapping");
    assert_eq!(
        staged.record_assignments[0].effective_destination_portfolio_id,
        Some(own)
    );
    assert_eq!(staged.record_assignments[0].share.as_deref(), Some("0.7"));
    guard.cleanup().await;
}

async fn save_for(
    pool: &sqlx::PgPool,
    owner: &str,
    session_id: Uuid,
    target: Uuid,
    share: Option<&str>,
) -> Result<(), ImportError> {
    let share = share.map(|raw| raw.parse::<rust_decimal::Decimal>().expect("decimal"));
    obolargus_core::imports::review::save_mapping(
        pool,
        owner,
        session_id,
        "position",
        "key",
        "portfolio",
        target,
        share,
    )
    .await
}
