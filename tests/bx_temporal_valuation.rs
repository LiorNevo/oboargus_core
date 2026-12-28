//! BX Wealth temporal valuation tests.

use chrono::{DateTime, Utc};
use obolargus_core::bx_wealth::id::BX_WEALTH_OWNER_SENTINEL;
use obolargus_core::bx_wealth::temporal_backfill::project_bx_temporal;
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::DomainId;
use obolargus_core::portfolio_tree::{PortfolioNode, ensure_portfolio_tree, resolve_tree_at};
use obolargus_core::temporal::{KnownAt, ValidAt};
use sqlx::PgPool;
use uuid::Uuid;

fn valid(raw: &str) -> ValidAt {
    ValidAt::new(
        format!("{raw}T00:00:00Z")
            .parse::<DateTime<Utc>>()
            .expect("instant"),
    )
    .expect("valid")
}

fn known(raw: &str) -> KnownAt {
    KnownAt::new(raw.parse::<DateTime<Utc>>().expect("instant")).expect("known")
}

async fn bx_node(pool: &PgPool, valid_at: ValidAt, known_at: Option<KnownAt>) -> PortfolioNode {
    let tree = resolve_tree_at(pool, "owner-test", valid_at, known_at)
        .await
        .expect("tree");
    let nevo = tree
        .roots
        .iter()
        .find(|root| root.name == "Nevo Family")
        .expect("Nevo Family root");
    nevo.children
        .iter()
        .find(|child| child.name == "BX Wealth")
        .cloned()
        .expect("BX Wealth starter")
}

struct Fixture {
    root: Uuid,
    fund_asset: Uuid,
    bx_units: Uuid,
}

async fn seed(pool: &PgPool) -> Fixture {
    let dataset = Uuid::new_v4();
    let fund = Uuid::new_v4();
    let root = Uuid::new_v4();
    let strategy = Uuid::new_v4();
    let fund_portfolio = Uuid::new_v4();
    let bx_units = Uuid::new_v4();
    let bx_asset = Uuid::new_v4();
    let fund_asset = Uuid::new_v4();
    let document = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO bx_approved_datasets
             (id, owner_id, version, corpus_fingerprint, approved_at, approved_by)
         VALUES ($1, 'owner-test', 1, 'fixture', '2026-11-01T00:00:00Z', 'test')",
    )
    .bind(dataset)
    .execute(pool)
    .await
    .expect("dataset");
    sqlx::query(
        "INSERT INTO bx_funds (id, owner_id, short_code, legal_name, strategy)
         VALUES ($1, 'owner-test', 'BREP X', 'BREP X', 'real_estate')",
    )
    .bind(fund)
    .execute(pool)
    .await
    .expect("fund");
    for (id, name, parent, kind, strategy_value, fund_value) in [
        (root, "BX Wealth", None, "root", None, None),
        (
            strategy,
            "Real Estate",
            Some(root),
            "strategy",
            Some("real_estate"),
            None,
        ),
        (
            fund_portfolio,
            "BREP X",
            Some(strategy),
            "fund",
            Some("real_estate"),
            Some(fund),
        ),
        (
            bx_units,
            "BX Units",
            Some(root),
            "corporate_equity",
            None,
            None,
        ),
    ] {
        sqlx::query(
            "INSERT INTO portfolios (id, name, purpose, created_by, parent_id)
             VALUES ($1, $2, $2, 'owner-test', $3)",
        )
        .bind(id)
        .bind(name)
        .bind(parent)
        .execute(pool)
        .await
        .expect("portfolio");
        sqlx::query(
            "INSERT INTO bx_wealth_portfolios
                 (portfolio_id, owner_id, node_kind, strategy, fund_id, sort_order, status)
             VALUES ($1, $5, $2, $3, $4, 0, 'active')",
        )
        .bind(id)
        .bind(kind)
        .bind(strategy_value)
        .bind(fund_value)
        .bind(BX_WEALTH_OWNER_SENTINEL)
        .execute(pool)
        .await
        .expect("bx portfolio");
    }
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'BX Units', 'USD')",
    )
    .bind(bx_asset)
    .execute(pool)
    .await
    .expect("bx asset");
    sqlx::query(
        "INSERT INTO bx_wealth_assets (asset_id, owner_id, asset_kind, fund_id)
         VALUES ($1, 'owner-test', 'bx_units', NULL)",
    )
    .bind(bx_asset)
    .execute(pool)
    .await
    .expect("bx wealth asset");
    sqlx::query(
        "INSERT INTO bx_documents
             (id, owner_id, dataset_id, document_key, report_key, original_filename,
              canonical_filename, original_relative_path, organized_relative_path,
              sha256, size_bytes, mime_type, document_family, document_date, page_count)
         VALUES ($1, 'owner-test', $2, 'doc', 'report', 'doc.pdf', 'doc.pdf',
                 'doc.pdf', 'doc.pdf', 'sha', 10, 'application/pdf',
                 'investor_statement', '2026-09-30', 1)",
    )
    .bind(document)
    .bind(dataset)
    .execute(pool)
    .await
    .expect("document");
    sqlx::query(
        "INSERT INTO bx_valuation_snapshots
             (id, dataset_id, owner_id, fund_id, portfolio_id, as_of_date,
              total_remaining_invested_capital, total_net_invested,
              unrealized_invested_capital, total_unrealized_value,
              source_document_id, source_page, natural_key, knowledge_at)
         VALUES (gen_random_uuid(), $1, 'owner-test', $2, $3, '2026-09-30', 10, 10, 10, 65700,
                 $4, 1, 'valuation:fixture', '2026-11-01T00:00:00Z')",
    )
    .bind(dataset)
    .bind(fund)
    .bind(fund_portfolio)
    .bind(document)
    .execute(pool)
    .await
    .expect("fund valuation");
    sqlx::query(
        "INSERT INTO bx_bx_equity_snapshots
             (id, dataset_id, owner_id, portfolio_id, as_of_date, units_granted,
              gross_withheld_for_taxes, net_units, unvested_units,
              vested_restricted_units, total_awards_settled, value_per_unit,
              total_value, source_document_id, source_page, natural_key, knowledge_at)
         VALUES (gen_random_uuid(), $1, 'owner-test', $2, '2026-10-01', 3808, 536, 723, 2282,
                 267, 2549, 120, 305880, $3, 1, 'bx-equity:fixture',
                 '2026-11-01T00:00:00Z')",
    )
    .bind(dataset)
    .bind(bx_units)
    .bind(document)
    .execute(pool)
    .await
    .expect("equity");
    sqlx::query(
        "INSERT INTO market_observations
             (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
              content_hash, close, currency, adjustment)
         VALUES (gen_random_uuid(), $1, 'eod', 0, '2026-12-09T00:00:00Z',
                 'market', '2026-12-09T21:00:00Z', 'bx-market', 130, 'USD', 'unadjusted')",
    )
    .bind(bx_asset)
    .execute(pool)
    .await
    .expect("market");
    project_bx_temporal(pool).await.expect("projection");
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'private_equity_fund_interest', 'BREP X position', 'USD')",
    )
    .bind(fund_asset)
    .execute(pool)
    .await
    .expect("fund asset");
    sqlx::query(
        "INSERT INTO position_history
             (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
         VALUES (gen_random_uuid(), $1, $2, '2026-09-30T00:00:00Z',
                 '2026-11-01T00:00:00Z', 1, 'test:fund-position', NULL)",
    )
    .bind(fund_portfolio)
    .bind(fund_asset)
    .execute(pool)
    .await
    .expect("fund position");
    obolargus_core::temporal::write_fact(
        pool,
        obolargus_core::temporal::FactInput {
            subject: obolargus_core::temporal::FactSubject::Asset(
                obolargus_core::domain::id::AssetId::from_uuid(fund_asset),
            ),
            fact_type: "nav".to_string(),
            valid_at: valid("2026-09-30"),
            known_at: known("2026-11-01T00:00:00Z"),
            source: "test:fund-position".to_string(),
            value: obolargus_core::temporal::FactValue::Decimal {
                value: rust_decimal::Decimal::from(65700),
            },
        },
    )
    .await
    .expect("fund nav");
    ensure_portfolio_tree(pool, "owner-test", true, Utc::now())
        .await
        .expect("bootstrap unified tree");
    Fixture {
        root,
        fund_asset,
        bx_units,
    }
}

#[tokio::test]
async fn bx_tree_uses_latest_price_and_aggregates_children() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    let root = bx_node(&pool, valid("2026-12-10"), None).await;
    assert_eq!(root.portfolio_id, fixture.root);
    assert_eq!(root.value.clone(), Some("397070".to_string()));
    assert_eq!(root.coverage, "complete");
    let bx_units = root
        .children
        .iter()
        .find(|child| child.portfolio_id == fixture.bx_units)
        .expect("bx units");
    assert_eq!(bx_units.value.clone(), Some("331370".to_string()));
    assert_eq!(bx_units.value_source.as_deref(), Some("market_price"));

    guard.cleanup().await;
}

#[tokio::test]
async fn bx_tree_uses_reported_nav_before_market_close() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    let root = bx_node(&pool, valid("2026-10-15"), None).await;
    assert_eq!(root.value.clone(), Some("371580".to_string()));
    let bx_units = root
        .children
        .iter()
        .find(|child| child.portfolio_id == fixture.bx_units)
        .expect("bx units");
    assert_eq!(bx_units.value.clone(), Some("305880".to_string()));
    assert_eq!(bx_units.value_source.as_deref(), Some("nav"));

    guard.cleanup().await;
}

#[tokio::test]
async fn bx_tree_excludes_later_knowledge_from_as_known_view() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    let root = bx_node(
        &pool,
        valid("2026-12-10"),
        Some(known("2026-11-01T00:00:00Z")),
    )
    .await;
    assert_eq!(root.value.clone(), Some("371580".to_string()));
    let bx_units = root
        .children
        .iter()
        .find(|child| child.portfolio_id == fixture.bx_units)
        .expect("bx units");
    assert_eq!(bx_units.value_source.as_deref(), Some("nav"));

    guard.cleanup().await;
}

#[tokio::test]
async fn bx_tree_hides_nodes_with_a_later_known_inception() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    sqlx::query(
        "UPDATE bx_wealth_portfolios SET inception_date = '2027-01-01' WHERE portfolio_id = $1",
    )
    .bind(fixture.bx_units)
    .execute(&pool)
    .await
    .expect("inception");

    let root = bx_node(&pool, valid("2026-12-10"), None).await;
    assert_eq!(root.value.clone(), Some("65700".to_string()));
    assert!(
        root.children
            .iter()
            .all(|child| child.portfolio_id != fixture.bx_units)
    );

    sqlx::query("UPDATE bx_wealth_portfolios SET inception_date = NULL WHERE portfolio_id = $1")
        .bind(fixture.bx_units)
        .execute(&pool)
        .await
        .expect("clear inception");
    let root = bx_node(&pool, valid("2026-12-10"), None).await;
    assert!(
        root.children
            .iter()
            .any(|child| child.portfolio_id == fixture.bx_units)
    );

    guard.cleanup().await;
}

#[tokio::test]
async fn bx_tree_reports_partial_coverage_for_an_unpriced_holding() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    let second_asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Unpriced asset', 'USD')",
    )
    .bind(second_asset)
    .execute(&pool)
    .await
    .expect("asset");
    obolargus_core::temporal::positions::append_position_version(
        &pool,
        fixture.bx_units,
        second_asset,
        valid("2026-10-01"),
        known("2026-11-01T00:00:00Z"),
        rust_decimal::Decimal::from(10),
        "fixture:unpriced",
        None,
    )
    .await
    .expect("position");

    let root = bx_node(&pool, valid("2026-12-10"), None).await;
    assert_eq!(root.value.clone(), Some("397070".to_string()));
    assert_eq!(root.coverage, "partial");
    assert_eq!(root.unpriced_children, vec![second_asset]);
    assert_eq!(root.unpriced_names, vec!["Unpriced asset"]);

    guard.cleanup().await;
}

#[tokio::test]
async fn bx_tree_prefers_a_later_restatement_and_hides_it_from_as_known() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    use obolargus_core::temporal::facts::write::write_fact;
    use obolargus_core::temporal::{FactInput, FactSubject, FactValue};

    write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Asset(obolargus_core::domain::id::AssetId::from_uuid(
                fixture.fund_asset,
            )),
            fact_type: "nav".to_string(),
            valid_at: valid("2026-09-30"),
            known_at: known("2026-12-01T00:00:00Z"),
            source: "bx:valuation:restated".to_string(),
            value: FactValue::Decimal {
                value: rust_decimal::Decimal::from(70000),
            },
        },
    )
    .await
    .expect("restatement");

    let latest = bx_node(&pool, valid("2026-12-10"), None).await;
    assert_eq!(latest.value.clone(), Some("401370".to_string()));

    let earlier = bx_node(
        &pool,
        valid("2026-12-10"),
        Some(known("2026-11-15T00:00:00Z")),
    )
    .await;
    assert_eq!(earlier.value.clone(), Some("371580".to_string()));

    guard.cleanup().await;
}

#[tokio::test]
async fn bx_tree_reports_no_value_before_first_datapoint() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let _fixture = seed(&pool).await;
    let root = bx_node(&pool, valid("2026-09-29"), None).await;
    assert!(root.value.is_none());
    assert_eq!(root.coverage, "none");

    guard.cleanup().await;
}
