//! Performance guard for the temporal valuation read path.

use std::time::Instant;

use obolargus_core::common::tx_pool;
use obolargus_core::temporal::instant::ValidAt;
use obolargus_core::temporal::positions::{Coverage, resolved_portfolio_at};
use sqlx::PgPool;
use uuid::Uuid;

fn valid(raw: &str) -> ValidAt {
    ValidAt::new(
        format!("{raw}T23:59:59Z")
            .parse::<chrono::DateTime<chrono::Utc>>()
            .expect("instant"),
    )
    .expect("valid")
}

async fn seed(pool: &PgPool) -> Uuid {
    let portfolio = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by)
         VALUES ($1, 'Temporal performance', 'testing', 'fixture')",
    )
    .bind(portfolio)
    .execute(pool)
    .await
    .expect("portfolio");
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         SELECT gen_random_uuid(), 'stock', 'Perf ' || series, 'USD'
         FROM generate_series(1, 1000) AS series",
    )
    .execute(pool)
    .await
    .expect("assets");
    sqlx::query(
        "INSERT INTO position_history
             (id, portfolio_id, asset_id, valid_at, known_at, quantity, source)
         SELECT gen_random_uuid(), $1, a.id, '2026-01-01T00:00:00Z',
                '2026-01-02T00:00:00Z', series, 'perf'
         FROM assets a
         JOIN generate_series(1, 1000) AS series ON a.display_name = 'Perf ' || series",
    )
    .bind(portfolio)
    .execute(pool)
    .await
    .expect("positions");
    sqlx::query(
        "INSERT INTO market_observations
             (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
              content_hash, close, currency, adjustment)
         SELECT gen_random_uuid(), a.id, 'eod', 0, '2026-01-03T00:00:00Z',
                'perf', '2026-01-03T21:00:00Z', 'perf-' || a.id, 2, 'USD', 'unadjusted'
         FROM assets a
         WHERE a.display_name LIKE 'Perf %'",
    )
    .execute(pool)
    .await
    .expect("prices");
    portfolio
}

#[tokio::test]
async fn thousand_position_valuation_stays_within_budget() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let portfolio = seed(&pool).await;
    let read = || async {
        resolved_portfolio_at(
            &pool,
            portfolio,
            "Temporal performance".to_string(),
            None,
            "fund".to_string(),
            None,
            None,
            "active".to_string(),
            valid("2026-01-04"),
            None,
        )
        .await
        .expect("resolve")
        .expect("node")
    };

    let node = read().await;
    assert_eq!(node.coverage, Coverage::Complete);
    assert_eq!(node.components.len(), 1000);

    let mut samples = Vec::with_capacity(3);
    for _ in 0..3 {
        let started = Instant::now();
        let node = read().await;
        samples.push(started.elapsed().as_millis());
        assert_eq!(node.components.len(), 1000);
    }
    samples.sort_unstable();
    let median = samples[1];
    println!("1,000-position valuation samples: {samples:?} ms; median {median} ms");
    assert!(median < 5_000, "median read took {median} ms");

    guard.cleanup().await;
}
