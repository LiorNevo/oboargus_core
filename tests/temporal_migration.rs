//! Backfill/parity tests for the BX temporal projection.

use chrono::{DateTime, Utc};
use obolargus_core::bx_wealth::temporal_backfill::{ensure_backfill, project_bx_temporal};
use obolargus_core::common::tx_pool;
use obolargus_core::temporal::instant::{KnownAt, ValidAt};
use obolargus_core::temporal::positions::{asset_price_at, portfolio_value_at, position_at};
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

struct Fixture {
    fund_portfolio: Uuid,
    bx_units: Uuid,
    bx_asset: Uuid,
}

async fn seed(pool: &PgPool) -> Fixture {
    let dataset = Uuid::new_v4();
    let fund = Uuid::new_v4();
    let fund_portfolio = Uuid::new_v4();
    let bx_units = Uuid::new_v4();
    let bx_asset = Uuid::new_v4();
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
    for (id, name, kind, fund_id, strategy) in [
        (
            fund_portfolio,
            "BREP X",
            "fund",
            Some(fund),
            Some("real_estate"),
        ),
        (bx_units, "BX Units", "corporate_equity", None, None),
    ] {
        sqlx::query(
            "INSERT INTO portfolios (id, name, purpose, created_by)
             VALUES ($1, $2, $2, 'owner-test')",
        )
        .bind(id)
        .bind(name)
        .execute(pool)
        .await
        .expect("portfolio");
        sqlx::query(
            "INSERT INTO bx_wealth_portfolios
                 (portfolio_id, owner_id, node_kind, fund_id, strategy, sort_order, status)
             VALUES ($1, 'owner-test', $2, $3, $4, 0, 'active')",
        )
        .bind(id)
        .bind(kind)
        .bind(fund_id)
        .bind(strategy)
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
    .expect("asset");
    sqlx::query(
        "INSERT INTO bx_wealth_assets (asset_id, owner_id, asset_kind, fund_id)
         VALUES ($1, 'owner-test', 'bx_units', NULL)",
    )
    .bind(bx_asset)
    .execute(pool)
    .await
    .expect("bx asset");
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
         VALUES (gen_random_uuid(), $1, 'owner-test', $2, $3, '2026-09-30', 49922, 65700,
                 48954, 65700, $4, 1, 'valuation:parity',
                 '2026-11-01T00:00:00Z')",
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
                 267, 2549, 120, 305880, $3, 1, 'bx-equity:parity',
                 '2026-11-01T00:00:00Z')",
    )
    .bind(dataset)
    .bind(bx_units)
    .bind(document)
    .execute(pool)
    .await
    .expect("equity snapshot");
    Fixture {
        fund_portfolio,
        bx_units,
        bx_asset,
    }
}

async fn fact_count(pool: &PgPool, fact_type: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM temporal_facts WHERE fact_type = $1")
        .bind(fact_type)
        .fetch_one(pool)
        .await
        .expect("count facts")
}

#[tokio::test]
async fn bx_snapshots_project_to_parity_facts_and_positions() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    let written = project_bx_temporal(&pool).await.expect("projection");
    assert_eq!(written, 4);
    assert_eq!(fact_count(&pool, "portfolio_value").await, 1);
    assert_eq!(fact_count(&pool, "portfolio_remaining_capital").await, 1);
    assert_eq!(fact_count(&pool, "nav").await, 1);

    let (value, value_at, known_at, _) =
        portfolio_value_at(&pool, fixture.fund_portfolio, valid("2026-12-10"), None)
            .await
            .expect("value")
            .expect("fact");
    assert_eq!(value.normalize().to_string(), "65700");
    assert_eq!(value_at.date_naive().to_string(), "2026-09-30");
    assert_eq!(known_at.date_naive().to_string(), "2026-11-01");

    let position = position_at(
        &pool,
        fixture.bx_units,
        fixture.bx_asset,
        valid("2026-12-10"),
        None,
    )
    .await
    .expect("position")
    .expect("quantity");
    assert_eq!(position.quantity.normalize().to_string(), "2549");

    let price = asset_price_at(&pool, fixture.bx_asset, valid("2026-12-10"), None)
        .await
        .expect("price")
        .expect("nav");
    assert_eq!(price.price.normalize().to_string(), "120");

    let current: rust_decimal::Decimal = sqlx::query_scalar(
        "SELECT quantity FROM positions WHERE portfolio_id = $1 AND asset_id = $2",
    )
    .bind(fixture.bx_units)
    .bind(fixture.bx_asset)
    .fetch_one(&pool)
    .await
    .expect("current position");
    assert_eq!(current.normalize().to_string(), "2549");

    guard.cleanup().await;
}

#[tokio::test]
async fn projection_and_backfill_are_idempotent() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    project_bx_temporal(&pool).await.expect("first projection");
    project_bx_temporal(&pool).await.expect("second projection");
    assert_eq!(fact_count(&pool, "portfolio_value").await, 1);
    assert_eq!(fact_count(&pool, "nav").await, 1);
    let positions: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM position_history")
        .fetch_one(&pool)
        .await
        .expect("count positions");
    assert_eq!(positions, 1);

    ensure_backfill(&pool).await.expect("backfill");
    let marker: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM temporal_backfills")
        .fetch_one(&pool)
        .await
        .expect("marker");
    assert_eq!(marker, 1);
    ensure_backfill(&pool).await.expect("second backfill");
    let marker: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM temporal_backfills")
        .fetch_one(&pool)
        .await
        .expect("marker");
    assert_eq!(marker, 1);
    assert_eq!(fact_count(&pool, "portfolio_value").await, 1);

    let _ = fixture;
    guard.cleanup().await;
}

#[tokio::test]
async fn backfill_skips_an_empty_database() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    ensure_backfill(&pool).await.expect("empty backfill");
    let marker: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM temporal_backfills")
        .fetch_one(&pool)
        .await
        .expect("marker");
    assert_eq!(marker, 0);

    guard.cleanup().await;
}

#[tokio::test]
async fn price_reads_prefer_a_later_nav_over_a_stale_market_close() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    project_bx_temporal(&pool).await.expect("projection");
    sqlx::query(
        "INSERT INTO market_observations
             (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
              content_hash, close, currency, adjustment)
         VALUES (gen_random_uuid(), $1, 'eod', 0, '2026-09-15T00:00:00Z',
                 'market', '2026-09-15T21:00:00Z', 'm1', 110, 'USD', 'unadjusted')",
    )
    .bind(fixture.bx_asset)
    .execute(&pool)
    .await
    .expect("market");

    let earlier = asset_price_at(&pool, fixture.bx_asset, valid("2026-09-20"), None)
        .await
        .expect("price")
        .expect("market");
    assert_eq!(earlier.source_kind, "market_price");
    assert_eq!(earlier.price.normalize().to_string(), "110");

    let later = asset_price_at(&pool, fixture.bx_asset, valid("2026-12-10"), None)
        .await
        .expect("price")
        .expect("nav");
    assert_eq!(later.source_kind, "nav");
    assert_eq!(later.price.normalize().to_string(), "120");

    guard.cleanup().await;
}

#[tokio::test]
async fn projection_requires_a_bx_units_asset_for_equity_snapshots() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    sqlx::query("DELETE FROM bx_wealth_assets WHERE asset_id = $1")
        .bind(fixture.bx_asset)
        .execute(&pool)
        .await
        .expect("delete asset marker");
    let written = project_bx_temporal(&pool).await.expect("projection");
    assert_eq!(written, 2);
    assert_eq!(fact_count(&pool, "nav").await, 0);

    guard.cleanup().await;
}

#[tokio::test]
async fn known_as_of_keeps_the_pre_projection_state_empty() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let fixture = seed(&pool).await;
    project_bx_temporal(&pool).await.expect("projection");
    let before = portfolio_value_at(
        &pool,
        fixture.fund_portfolio,
        valid("2026-12-10"),
        Some(known("2026-10-01T00:00:00Z")),
    )
    .await
    .expect("read");
    assert!(before.is_none());

    guard.cleanup().await;
}
