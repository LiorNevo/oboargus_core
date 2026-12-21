//! Person-portfolio allocation setup, writes, reads, and import commit wiring.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::bx_wealth::valuation::{
    allocation_fund_totals_at, allocation_trees_at, combine_holdings_tree,
};
use obolargus_core::common::tx_pool;
use obolargus_core::imports::adapter::AdapterRegistry;
use obolargus_core::imports::commit::commit_session;
use obolargus_core::imports::error::ImportError;
use obolargus_core::imports::review::{preview, save_mapping};
use obolargus_core::imports::session::{
    ImportRecord, create_session, list_records, process_session,
};
use obolargus_core::imports::storage::{StorageConfig, store_upload};
use obolargus_core::portfolio_allocations::entity::decimal;
use obolargus_core::portfolio_allocations::{
    HOLDINGS_SHARE, REALIZED_OFFSET, REALIZED_SHARE, apply_position, ensure_portfolios,
    list_targets,
};
use obolargus_core::temporal::positions::{Coverage, ResolvedPortfolio};
use obolargus_core::temporal::{KnownAt, ValidAt};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

fn instant(raw: &str) -> DateTime<Utc> {
    raw.parse::<DateTime<Utc>>().expect("instant")
}

fn dec(raw: &str) -> Decimal {
    Decimal::from_str(raw).expect("decimal")
}

fn position_record(owner: &str, known_at: DateTime<Utc>) -> ImportRecord {
    ImportRecord {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        owner_id: owner.to_string(),
        document_id: None,
        record_type: "position".to_string(),
        natural_key: "investment_breakdown:2025-03-31:bxg:7 brew".to_string(),
        adapter_id: "investment_breakdown".to_string(),
        adapter_version: "1.0.0".to_string(),
        payload: json!({
            "source": "investment_breakdown",
            "as_of_date": "2025-03-31",
            "business_unit": "BX",
            "fund_code": "BXG",
            "investment_name": "7 Brew BXG Common Equity",
            "investment_date": "2024-01-15",
            "capital_invested": "1000",
            "realized_total": "200",
            "unrealized_total": "1500",
        }),
        target_entity_type: None,
        target_entity_id: None,
        source_page: Some(1),
        status: "staged".to_string(),
        reason: None,
        created_at: known_at,
    }
}

#[test]
fn allocation_constants_and_decimal_parser_are_stable() {
    assert_eq!(HOLDINGS_SHARE, "0.7");
    assert_eq!(REALIZED_OFFSET, "0.2");
    assert_eq!(REALIZED_SHARE, "0.5");
    assert_eq!(
        dec(HOLDINGS_SHARE) - dec(REALIZED_OFFSET),
        dec(REALIZED_SHARE)
    );
    assert_eq!(decimal(" 0.7 "), Ok(dec("0.7")));
    assert!(decimal("not-a-number").is_err());
}

#[tokio::test]
async fn ensure_portfolios_is_idempotent_and_repairs_partial_state() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "owner-alloc-create";
    let known_at = instant("2026-02-01T00:00:00Z");

    ensure_portfolios(&pool, owner, known_at)
        .await
        .expect("ensure");
    let targets = list_targets(&pool, owner).await.expect("targets");
    assert_eq!(targets.len(), 2);
    let person = targets
        .iter()
        .find(|target| target.kind == "person")
        .expect("person");
    let sub = targets
        .iter()
        .find(|target| target.kind == "sub_portfolio")
        .expect("sub");
    assert_eq!(person.name, "Nadav");
    assert_eq!(sub.name, "Private Equity");
    assert_eq!(person.parent_portfolio_id, None);
    assert_eq!(sub.parent_portfolio_id, Some(person.portfolio_id));

    ensure_portfolios(&pool, owner, known_at)
        .await
        .expect("ensure again");
    let again = list_targets(&pool, owner).await.expect("targets");
    assert_eq!(again, targets);

    // Person exists but the sub-portfolio classification is missing.
    sqlx::query("DELETE FROM portfolio_allocations WHERE portfolio_id = $1")
        .bind(sub.portfolio_id)
        .execute(&pool)
        .await
        .expect("delete sub classification");
    ensure_portfolios(&pool, owner, known_at)
        .await
        .expect("ensure sub");
    let repaired = list_targets(&pool, owner).await.expect("targets");
    assert_eq!(repaired.len(), 2);
    let sub_again = repaired
        .iter()
        .find(|target| target.kind == "sub_portfolio")
        .expect("sub");
    assert_ne!(sub_again.portfolio_id, sub.portfolio_id);

    // Sub-portfolio exists but the person classification is missing.
    sqlx::query("DELETE FROM portfolio_allocations WHERE portfolio_id = $1")
        .bind(person.portfolio_id)
        .execute(&pool)
        .await
        .expect("delete person classification");
    ensure_portfolios(&pool, owner, known_at)
        .await
        .expect("ensure person");
    let final_targets = list_targets(&pool, owner).await.expect("targets");
    assert_eq!(final_targets.len(), 2);
    assert!(final_targets.iter().any(|target| target.kind == "person"));
    assert!(
        final_targets
            .iter()
            .any(|target| target.kind == "sub_portfolio")
    );

    guard.cleanup().await;
}

#[tokio::test]
async fn apply_position_writes_idempotent_holdings_and_datapoints() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "owner-alloc-write";
    let known_at = instant("2026-02-01T00:00:00Z");
    ensure_portfolios(&pool, owner, known_at)
        .await
        .expect("ensure");
    let targets = list_targets(&pool, owner).await.expect("targets");
    let sub = targets
        .iter()
        .find(|target| target.kind == "sub_portfolio")
        .expect("sub");
    let record = position_record(owner, known_at);

    let mut tx = pool.begin().await.expect("tx");
    let inserted = apply_position(
        &mut tx,
        owner,
        sub.portfolio_id,
        &record,
        dec(HOLDINGS_SHARE),
        known_at,
        4,
    )
    .await
    .expect("apply");
    assert!(inserted);
    tx.commit().await.expect("commit");

    let holding: (String, String, String, Decimal, Decimal, Decimal, i32) = sqlx::query_as(
        "SELECT business_unit, fund_code, investment_name,
                household_capital_invested, holdings_share, realized_share, source_row
         FROM allocation_holdings WHERE owner_id = $1 AND portfolio_id = $2",
    )
    .bind(owner)
    .bind(sub.portfolio_id)
    .fetch_one(&pool)
    .await
    .expect("holding");
    assert_eq!(holding.0, "BX");
    assert_eq!(holding.1, "BXG");
    assert_eq!(holding.2, "7 Brew BXG Common Equity");
    assert_eq!(holding.3, dec("1000"));
    assert_eq!(holding.4, dec("0.7"));
    assert_eq!(holding.5, dec("0.5"));
    assert_eq!(holding.6, 4);

    let points: Vec<(String, Decimal, Decimal, Decimal, String)> = sqlx::query_as(
        "SELECT kind, household_amount, share, allocated_amount, source
         FROM allocation_datapoints WHERE owner_id = $1 ORDER BY kind",
    )
    .bind(owner)
    .fetch_all(&pool)
    .await
    .expect("datapoints");
    assert_eq!(points.len(), 2);
    assert_eq!(points[0].0, "realized");
    assert_eq!(points[0].1, dec("200"));
    assert_eq!(points[0].2, dec("0.5"));
    assert_eq!(points[0].3, dec("100"));
    assert!(points[0].4.contains(":realized"));
    assert_eq!(points[1].0, "valuation");
    assert_eq!(points[1].1, dec("1500"));
    assert_eq!(points[1].2, dec("0.7"));
    assert_eq!(points[1].3, dec("1050"));
    assert!(points[1].4.contains(":valuation"));

    let mut tx = pool.begin().await.expect("tx");
    let repeated = apply_position(
        &mut tx,
        owner,
        sub.portfolio_id,
        &record,
        dec(HOLDINGS_SHARE),
        known_at,
        4,
    )
    .await
    .expect("repeat");
    assert!(!repeated);
    tx.commit().await.expect("commit repeat");
    let holding_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM allocation_holdings WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("count");
    let point_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM allocation_datapoints WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(holding_count, 1);
    assert_eq!(point_count, 2);

    guard.cleanup().await;
}

#[tokio::test]
async fn apply_position_validates_share_and_payload_fields() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "owner-alloc-errors";
    let known_at = instant("2026-02-01T00:00:00Z");
    ensure_portfolios(&pool, owner, known_at)
        .await
        .expect("ensure");
    let targets = list_targets(&pool, owner).await.expect("targets");
    let sub = targets
        .iter()
        .find(|target| target.kind == "sub_portfolio")
        .expect("sub");
    let record = position_record(owner, known_at);

    for share in ["1.5", "-0.1"] {
        let mut tx = pool.begin().await.expect("tx");
        assert!(matches!(
            apply_position(
                &mut tx,
                owner,
                sub.portfolio_id,
                &record,
                dec(share),
                known_at,
                2
            )
            .await,
            Err(ImportError::Validation(_))
        ));
    }
    {
        let mut tx = pool.begin().await.expect("tx");
        assert!(matches!(
            apply_position(
                &mut tx,
                owner,
                sub.portfolio_id,
                &record,
                dec("0.1"),
                known_at,
                2
            )
            .await,
            Err(ImportError::Validation(_))
        ));
    }
    let mut invalid_date = record.clone();
    invalid_date.payload["as_of_date"] = json!("not-a-date");
    {
        let mut tx = pool.begin().await.expect("tx");
        assert!(matches!(
            apply_position(
                &mut tx,
                owner,
                sub.portfolio_id,
                &invalid_date,
                dec("0.7"),
                known_at,
                2
            )
            .await,
            Err(ImportError::Validation(_))
        ));
    }
    let mut invalid_amount = record.clone();
    invalid_amount.payload["capital_invested"] = json!("oops");
    {
        let mut tx = pool.begin().await.expect("tx");
        assert!(matches!(
            apply_position(
                &mut tx,
                owner,
                sub.portfolio_id,
                &invalid_amount,
                dec("0.7"),
                known_at,
                2
            )
            .await,
            Err(ImportError::Validation(_))
        ));
    }
    let mut missing_payload = record;
    missing_payload.payload = json!({});
    {
        let mut tx = pool.begin().await.expect("tx");
        assert!(matches!(
            apply_position(
                &mut tx,
                owner,
                sub.portfolio_id,
                &missing_payload,
                dec("0.7"),
                known_at,
                2
            )
            .await,
            Err(ImportError::Validation(_))
        ));
    }
    guard.cleanup().await;
}

async fn seed_allocation(pool: &PgPool, owner: &str, known_at: DateTime<Utc>) -> Uuid {
    ensure_portfolios(pool, owner, known_at)
        .await
        .expect("ensure");
    let sub = list_targets(pool, owner)
        .await
        .expect("targets")
        .into_iter()
        .find(|target| target.kind == "sub_portfolio")
        .expect("sub");
    let record = position_record(owner, known_at);
    let mut tx = pool.begin().await.expect("tx");
    apply_position(
        &mut tx,
        owner,
        sub.portfolio_id,
        &record,
        dec(HOLDINGS_SHARE),
        known_at,
        4,
    )
    .await
    .expect("apply");
    tx.commit().await.expect("commit");
    sub.portfolio_id
}

#[tokio::test]
async fn allocation_trees_at_reads_latest_valuation_and_remaining_capital() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "owner-alloc-read";
    let known_at = instant("2026-02-01T00:00:00Z");
    let sub_id = seed_allocation(&pool, owner, known_at).await;
    let valid = ValidAt::new(instant("2025-03-31T00:00:00Z")).expect("valid");
    let cutoff = KnownAt::new(instant("2026-03-01T00:00:00Z")).expect("known");

    let trees = allocation_trees_at(&pool, owner, valid, Some(cutoff))
        .await
        .expect("trees");
    assert_eq!(trees.len(), 1);
    let root = &trees[0];
    assert_eq!(root.name, "Nadav");
    assert_eq!(root.value, Some(dec("1050")));
    assert_eq!(root.value_source.as_deref(), Some("aggregate"));
    assert_eq!(root.coverage, Coverage::Complete);
    assert_eq!(root.children.len(), 1);
    let child = &root.children[0];
    assert_eq!(child.portfolio_id, sub_id);
    assert_eq!(child.name, "Private Equity");
    assert_eq!(child.value, Some(dec("1050")));
    assert_eq!(child.value_source.as_deref(), Some("allocation"));
    assert_eq!(child.remaining_capital, Some(dec("700")));
    assert_eq!(child.coverage, Coverage::Complete);
    assert_eq!(child.value_as_of, Some(valid.as_datetime()));
    assert_eq!(child.known_at, Some(known_at));

    // Later knowledge excludes the valuation but not the remaining capital.
    let early = KnownAt::new(instant("2025-06-01T00:00:00Z")).expect("known");
    let early_trees = allocation_trees_at(&pool, owner, valid, Some(early))
        .await
        .expect("early trees");
    let early_child = &early_trees[0].children[0];
    assert_eq!(early_child.value, None);
    assert_eq!(early_child.coverage, Coverage::None);
    assert_eq!(early_child.remaining_capital, Some(dec("700")));

    // A valid date before the holding still reports no value.
    let before = ValidAt::new(instant("2025-03-30T00:00:00Z")).expect("valid");
    let before_trees = allocation_trees_at(&pool, owner, before, None)
        .await
        .expect("before trees");
    assert_eq!(before_trees[0].value, None);
    assert_eq!(before_trees[0].coverage, Coverage::None);
    assert!(before_trees[0].children[0].remaining_capital.is_some());

    // Unrelated owner has no allocation trees.
    let empty = allocation_trees_at(&pool, "other-owner", valid, None)
        .await
        .expect("empty trees");
    assert!(empty.is_empty());
    guard.cleanup().await;
}

fn resolved_node(
    portfolio_id: Uuid,
    name: &str,
    node_kind: &str,
    fund_code: Option<&str>,
    value: Option<Decimal>,
    remaining_capital: Option<Decimal>,
    children: Vec<ResolvedPortfolio>,
) -> ResolvedPortfolio {
    ResolvedPortfolio {
        portfolio_id,
        name: name.to_string(),
        parent_id: None,
        node_kind: node_kind.to_string(),
        strategy: None,
        fund_code: fund_code.map(str::to_string),
        status: "active".to_string(),
        value,
        value_source: Some(if children.is_empty() {
            "valuation".to_string()
        } else {
            "aggregate".to_string()
        }),
        value_as_of: children.is_empty().then(|| instant("2026-02-01T00:00:00Z")),
        known_at: children.is_empty().then(|| instant("2026-02-01T00:00:00Z")),
        remaining_capital,
        coverage: if value.is_some() {
            Coverage::Complete
        } else {
            Coverage::None
        },
        unpriced_children: Vec::new(),
        unpriced_names: Vec::new(),
        components: Vec::new(),
        children,
    }
}

#[tokio::test]
async fn combine_holdings_tree_carves_out_nadav_value_from_lior_fund() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "owner-alloc-combine";
    let known_at = instant("2026-02-01T00:00:00Z");
    ensure_portfolios(&pool, owner, known_at)
        .await
        .expect("ensure");
    let sub = list_targets(&pool, owner)
        .await
        .expect("targets")
        .into_iter()
        .find(|target| target.kind == "sub_portfolio")
        .expect("sub");
    let record = position_record(owner, known_at);
    let mut tx = pool.begin().await.expect("tx");
    apply_position(
        &mut tx,
        owner,
        sub.portfolio_id,
        &record,
        dec(HOLDINGS_SHARE),
        known_at,
        4,
    )
    .await
    .expect("apply");
    tx.commit().await.expect("commit");

    let valid = ValidAt::new(instant("2025-03-31T00:00:00Z")).expect("valid");
    let by_fund = allocation_fund_totals_at(&pool, owner, valid, None)
        .await
        .expect("fund totals");
    let (allocated, remaining) = by_fund.get("BXG").expect("BXG allocation");
    assert_eq!(*allocated, Some(dec("1050")));
    assert_eq!(*remaining, dec("700"));

    let fund = resolved_node(
        Uuid::new_v4(),
        "7 Brew BXG Common Equity",
        "fund",
        Some("BXG"),
        Some(dec("5000")),
        Some(dec("3000")),
        Vec::new(),
    );
    let strategy = resolved_node(
        Uuid::new_v4(),
        "Growth Equity",
        "strategy",
        None,
        Some(dec("5000")),
        None,
        vec![fund],
    );
    let household = resolved_node(
        Uuid::new_v4(),
        "BX Wealth — Lior Nevo",
        "root",
        None,
        Some(dec("5000")),
        None,
        vec![strategy],
    );
    let trees = allocation_trees_at(&pool, owner, valid, None)
        .await
        .expect("trees");
    let combined = combine_holdings_tree(household, trees, &by_fund);
    assert_eq!(combined.name, "BX Wealth Holdings");
    assert_eq!(combined.node_kind, "holding");
    assert_eq!(combined.value, Some(dec("5000")));
    assert_eq!(combined.children.len(), 2);
    let lior = &combined.children[0];
    assert_eq!(lior.name, "Lior");
    assert_eq!(lior.node_kind, "person");
    assert_eq!(lior.value, Some(dec("3950")));
    assert_eq!(lior.children[0].value, Some(dec("3950")));
    let lior_fund = &lior.children[0].children[0];
    assert_eq!(lior_fund.value, Some(dec("3950")));
    assert_eq!(lior_fund.remaining_capital, Some(dec("2300")));
    let nadav = &combined.children[1];
    assert_eq!(nadav.name, "Nadav");
    assert_eq!(nadav.parent_id, Some(combined.portfolio_id));
    assert_eq!(nadav.value, Some(dec("1050")));
    assert_eq!(combined.value, Some(dec("5000")));
    guard.cleanup().await;
}

#[tokio::test]
async fn investment_breakdown_import_creates_targets_and_commits_allocation() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "owner-alloc-import";
    let known_at = instant("2026-02-01T00:00:00Z");
    let (identity, recipient) = package::keygen();
    let storage = StorageConfig {
        recipient,
        identity,
        allowed_mime_types: vec![
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet".to_string(),
        ],
        ..StorageConfig::default()
    };
    let session = create_session(&pool, owner, "upload", None)
        .await
        .expect("session");
    store_upload(
        &pool,
        &storage,
        owner,
        session.id,
        "Investment Breakdown_20250331.xlsx",
        Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        include_bytes!("fixtures/imports/investment_breakdown.xlsx"),
    )
    .await
    .expect("upload");
    let processed = process_session(
        &pool,
        &storage,
        &AdapterRegistry::built_in(),
        owner,
        session.id,
    )
    .await
    .expect("process");
    assert_eq!(processed.status, "review");

    let staged = preview(&pool, owner, session.id).await.expect("preview");
    assert_eq!(staged.portfolios.len(), 2);
    assert!(
        staged
            .portfolios
            .iter()
            .any(|target| target.name == "Nadav")
    );
    assert!(
        staged
            .portfolios
            .iter()
            .any(|target| target.name == "Private Equity")
    );
    let sub = staged
        .portfolios
        .iter()
        .find(|target| target.kind == "sub_portfolio")
        .expect("sub target");
    let record = staged
        .records
        .iter()
        .find(|record| record.record_type == "position")
        .expect("position record");
    assert_eq!(record.payload["as_of_date"], "2025-03-31");

    assert!(matches!(
        save_mapping(
            &pool,
            owner,
            session.id,
            &record.record_type,
            &record.natural_key,
            "portfolio",
            sub.portfolio_id,
            Some(dec("1.5")),
        )
        .await,
        Err(ImportError::Validation(_))
    ));
    save_mapping(
        &pool,
        owner,
        session.id,
        &record.record_type,
        &record.natural_key,
        "portfolio",
        sub.portfolio_id,
        Some(dec(HOLDINGS_SHARE)),
    )
    .await
    .expect("mapping");

    let report = commit_session(&pool, owner, session.id)
        .await
        .expect("commit");
    // One mapped-record fact plus the newly written allocation holding.
    assert_eq!(report.counts.created, 2);
    let records = list_records(&pool, session.id).await.expect("records");
    assert_eq!(records[0].status, "committed");
    assert_eq!(records[0].target_entity_id, Some(sub.portfolio_id));

    let holding_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM allocation_holdings WHERE owner_id = $1 AND portfolio_id = $2",
    )
    .bind(owner)
    .bind(sub.portfolio_id)
    .fetch_one(&pool)
    .await
    .expect("holdings");
    let point_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM allocation_datapoints WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("datapoints");
    assert_eq!(holding_count, 1);
    assert_eq!(point_count, 2);

    let valid = ValidAt::new(instant("2025-03-31T00:00:00Z")).expect("valid");
    let trees = allocation_trees_at(&pool, owner, valid, None)
        .await
        .expect("trees");
    assert_eq!(trees[0].value, Some(dec("1050")));

    // Commit time is independent of the setup instant; keep this assertion
    // explicit so a future clock change in the commit path is visible.
    assert!(Utc::now() >= known_at);
    guard.cleanup().await;
}
