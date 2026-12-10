//! As-of position and valuation history tests.

use chrono::{DateTime, Utc};
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::{AssetId, DomainId, PortfolioId};
use obolargus_core::temporal::facts::write::write_fact;
use obolargus_core::temporal::positions::{
    Coverage, append_position_version, asset_price_at, position_at, resolved_portfolio_at,
};
use obolargus_core::temporal::{FactInput, FactSubject, FactValue, KnownAt, ValidAt};
use rust_decimal::Decimal;
use sqlx::PgPool;
use std::str::FromStr;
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

fn decimal(raw: &str) -> Decimal {
    Decimal::from_str(raw).expect("decimal")
}

async fn seed(pool: &PgPool) -> (Uuid, Uuid) {
    let portfolio = Uuid::new_v4();
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by)
         VALUES ($1, 'Position test', 'testing', 'fixture')",
    )
    .bind(portfolio)
    .execute(pool)
    .await
    .expect("portfolio");
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Position asset', 'USD')",
    )
    .bind(asset)
    .execute(pool)
    .await
    .expect("asset");
    (portfolio, asset)
}

#[tokio::test]
async fn position_history_resolves_valid_and_known_time() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let (portfolio, asset) = seed(&pool).await;
    append_position_version(
        &pool,
        portfolio,
        asset,
        valid("2026-01-01"),
        known("2026-01-02T00:00:00Z"),
        decimal("10"),
        "fixture:v1",
        None,
    )
    .await
    .expect("v1");
    append_position_version(
        &pool,
        portfolio,
        asset,
        valid("2026-01-05"),
        known("2026-01-06T00:00:00Z"),
        decimal("15"),
        "fixture:v2",
        None,
    )
    .await
    .expect("v2");
    append_position_version(
        &pool,
        portfolio,
        asset,
        valid("2026-01-05"),
        known("2026-01-10T00:00:00Z"),
        decimal("20"),
        "fixture:v3",
        None,
    )
    .await
    .expect("v3");

    let before = position_at(&pool, portfolio, asset, valid("2026-01-03"), None)
        .await
        .expect("before");
    assert_eq!(before.expect("v1 winner").quantity, decimal("10"));

    let latest = position_at(&pool, portfolio, asset, valid("2026-01-05"), None)
        .await
        .expect("latest");
    assert_eq!(latest.expect("v3 winner").quantity, decimal("20"));

    let earlier = position_at(
        &pool,
        portfolio,
        asset,
        valid("2026-01-05"),
        Some(known("2026-01-07T00:00:00Z")),
    )
    .await
    .expect("earlier");
    assert_eq!(earlier.expect("v2 winner").quantity, decimal("15"));

    let none = position_at(&pool, portfolio, asset, valid("2025-12-31"), None)
        .await
        .expect("none");
    assert!(none.is_none());

    guard.cleanup().await;
}

#[tokio::test]
async fn asset_price_prefers_latest_valid_and_market_on_exact_tie() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Price asset', 'USD')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .expect("asset");
    let subject = FactSubject::Asset(AssetId::from_uuid(asset));

    write_fact(
        &pool,
        FactInput {
            subject,
            fact_type: "nav".to_string(),
            valid_at: valid("2026-01-01"),
            known_at: known("2026-01-02T00:00:00Z"),
            source: "bx:nav:1".to_string(),
            value: FactValue::Decimal {
                value: decimal("100"),
            },
        },
    )
    .await
    .expect("nav 1");
    sqlx::query(
        "INSERT INTO market_observations
             (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
              content_hash, close, currency, adjustment)
         VALUES (gen_random_uuid(), $1, 'eod', 0, '2026-01-05T00:00:00Z',
                 'market', '2026-01-06T00:00:00Z', 'm1', 110, 'USD', 'unadjusted')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .expect("market 1");
    write_fact(
        &pool,
        FactInput {
            subject,
            fact_type: "nav".to_string(),
            valid_at: valid("2026-01-09"),
            known_at: known("2026-01-10T00:00:00Z"),
            source: "bx:nav:2".to_string(),
            value: FactValue::Decimal {
                value: decimal("130"),
            },
        },
    )
    .await
    .expect("nav 2");
    write_fact(
        &pool,
        FactInput {
            subject,
            fact_type: "nav".to_string(),
            valid_at: valid("2026-01-05"),
            known_at: known("2026-01-06T00:00:00Z"),
            source: "bx:nav:tie".to_string(),
            value: FactValue::Decimal {
                value: decimal("105"),
            },
        },
    )
    .await
    .expect("nav tie");

    let market = asset_price_at(&pool, asset, valid("2026-01-06"), None)
        .await
        .expect("market")
        .expect("market price");
    assert_eq!(market.source_kind, "market_price");
    assert_eq!(market.price, decimal("110"));

    let latest = asset_price_at(&pool, asset, valid("2026-01-10"), None)
        .await
        .expect("latest")
        .expect("latest price");
    assert_eq!(latest.source_kind, "nav");
    assert_eq!(latest.price, decimal("130"));

    guard.cleanup().await;
}

#[tokio::test]
async fn unresolved_portfolio_reports_unpriced_instead_of_zero() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let (portfolio, asset) = seed(&pool).await;
    append_position_version(
        &pool,
        portfolio,
        asset,
        valid("2026-01-01"),
        known("2026-01-02T00:00:00Z"),
        decimal("10"),
        "fixture",
        None,
    )
    .await
    .expect("position");

    let resolved = resolved_portfolio_at(
        &pool,
        portfolio,
        "Position test".to_string(),
        None,
        "corporate_equity".to_string(),
        None,
        None,
        "active".to_string(),
        valid("2026-01-03"),
        None,
    )
    .await
    .expect("resolve")
    .expect("node");
    assert!(resolved.value.is_none());
    assert_eq!(resolved.coverage, Coverage::None);
    assert_eq!(resolved.unpriced_children, vec![asset]);
    assert_eq!(resolved.unpriced_names, vec!["Position asset"]);

    guard.cleanup().await;
}

#[tokio::test]
async fn portfolio_remaining_capital_is_a_temporal_fact() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let (portfolio, _) = seed(&pool).await;
    write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Portfolio(PortfolioId::from_uuid(portfolio)),
            fact_type: "portfolio_remaining_capital".to_string(),
            valid_at: valid("2026-01-01"),
            known_at: known("2026-01-02T00:00:00Z"),
            source: "bx:remaining".to_string(),
            value: FactValue::Decimal {
                value: decimal("42"),
            },
        },
    )
    .await
    .expect("remaining fact");
    let value = obolargus_core::temporal::positions::portfolio_remaining_capital_at(
        &pool,
        portfolio,
        valid("2026-01-03"),
        None,
    )
    .await
    .expect("read")
    .expect("value");
    assert_eq!(value, decimal("42"));

    guard.cleanup().await;
}
