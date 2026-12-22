//! Unified tree read stays fast and bounded on a multi-portfolio fixture.

use std::time::{Duration, Instant};

use chrono::Utc;
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::{DomainId, PortfolioId};
use obolargus_core::portfolio_tree::{
    CreatePortfolioNode, create_portfolio_node, ensure_portfolio_tree, parse_valid, resolve_tree_at,
};
use obolargus_core::temporal::{FactInput, FactSubject, FactValue, KnownAt, write_fact};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

async fn seed_fixture(pool: &PgPool, owner: &str) -> Vec<Uuid> {
    let roots = ensure_portfolio_tree(pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let mut portfolios = Vec::new();
    for index in 0..20 {
        let child = create_portfolio_node(
            pool,
            owner,
            CreatePortfolioNode {
                parent_id: roots.nevo_family.as_uuid(),
                name: format!("Performance {index:02}"),
                purpose: None,
            },
        )
        .await
        .expect("portfolio");
        write_fact(
            pool,
            FactInput {
                subject: FactSubject::Portfolio(PortfolioId::from_uuid(child.portfolio_id)),
                fact_type: "portfolio_value".to_string(),
                valid_at: parse_valid(Some("2026-08-15")).expect("valid"),
                known_at: KnownAt::new("2026-08-16T00:00:00Z".parse().expect("instant"))
                    .expect("known"),
                source: format!("perf:value:{index}"),
                value: FactValue::Decimal {
                    value: Decimal::new(1000 + index as i64, 0),
                },
            },
        )
        .await
        .expect("value fact");
        portfolios.push(child.portfolio_id);
    }
    // 414 investment positions across the fixture (prices omitted: still
    // exercises the set-based holding/unpriced projection).
    let assets: Vec<Uuid> = (0..414).map(|_| Uuid::new_v4()).collect();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         SELECT unnest($1::uuid[]), 'stock', 'Perf Asset', 'USD'",
    )
    .bind(&assets)
    .execute(pool)
    .await
    .expect("assets");
    sqlx::query(
        r#"WITH series AS (
              SELECT generate_series(1, 414) AS n
           )
           INSERT INTO position_history
               (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
           SELECT gen_random_uuid(),
                  ($1::uuid[])[1 + ((n - 1) % 20)],
                  ($2::uuid[])[n],
                  '2026-08-14T00:00:00Z', '2026-08-15T00:00:00Z',
                  1, 'perf:position', NULL
           FROM series"#,
    )
    .bind(&portfolios)
    .bind(&assets)
    .execute(pool)
    .await
    .expect("positions");
    portfolios
}

#[tokio::test]
async fn tree_read_is_within_two_seconds_for_twenty_portfolios_and_414_positions() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-performance-owner";
    let portfolios = seed_fixture(&pool, owner).await;
    assert_eq!(portfolios.len(), 20);
    let position_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM position_history WHERE source = 'perf:position'")
            .fetch_one(&pool)
            .await
            .expect("position count");
    assert_eq!(position_count, 414);

    let started = Instant::now();
    let tree = resolve_tree_at(&pool, owner, parse_valid(Some("2026-08-15")).unwrap(), None)
        .await
        .expect("tree read");
    let elapsed = started.elapsed();
    assert_eq!(tree.roots.len(), 3);
    assert_eq!(tree.roots[0].children.len(), 20 + 7);
    assert!(
        elapsed < Duration::from_secs(2),
        "set-based tree read took {elapsed:?}"
    );
    guard.cleanup().await;
}
