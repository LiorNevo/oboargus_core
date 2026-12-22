//! Bootstrap exact roots/starters, daughters, and BX deterministic convergence.

use chrono::Utc;
use obolargus_core::bx_wealth::id::BxId;
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::DomainId;
use obolargus_core::portfolio_tree::{ensure_portfolio_tree, parse_valid, resolve_tree_at};
use sqlx::PgPool;
use uuid::Uuid;

async fn starter_keys(pool: &PgPool, owner: &str) -> Vec<String> {
    sqlx::query_scalar(
        "SELECT starter_key FROM portfolio_tree_nodes
         WHERE owner_id = $1 AND starter_key IS NOT NULL ORDER BY starter_key",
    )
    .bind(owner)
    .fetch_all(pool)
    .await
    .expect("starter keys")
}

#[tokio::test]
async fn bootstrap_seeds_exact_roots_starters_and_known_daughter_accounts() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-bootstrap-owner";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    assert_ne!(roots.nevo_family.as_uuid(), roots.ariela.as_uuid());
    assert_ne!(roots.ariela.as_uuid(), roots.nadav.as_uuid());
    let keys = starter_keys(&pool, owner).await;
    assert_eq!(
        keys,
        vec![
            "bx_wealth",
            "cash",
            "debts",
            "lian",
            "lian_529",
            "lian_ira",
            "lian_step",
            "orian",
            "orian_529",
            "orian_step",
            "real_estate",
            "savings_pension",
            "schwab_ariela",
            "schwab_lian",
            "schwab_nadav",
            "schwab_orian",
        ]
    );
    let tree = resolve_tree_at(&pool, owner, parse_valid(Some("2026-08-15")).unwrap(), None)
        .await
        .expect("tree");
    let nevo = &tree.roots[0];
    let names: Vec<&str> = nevo
        .children
        .iter()
        .map(|child| child.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "Savings & Pension",
            "BX Wealth",
            "Real Estate",
            "Cash",
            "Debts",
            "Lian",
            "Orian"
        ]
    );
    assert_eq!(tree.roots[1].children[0].name, "Schwab Ariela");
    assert_eq!(tree.roots[2].children[0].name, "Schwab Nadav");
    let before_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM portfolio_tree_nodes WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("count");
    let again = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("idempotent");
    assert_eq!(again.nevo_family, roots.nevo_family);
    let after_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM portfolio_tree_nodes WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(before_rows, after_rows);
    assert_eq!(after_rows, 19);
    guard.cleanup().await;
}

#[tokio::test]
async fn bx_seed_at_reserved_root_id_converges_on_one_bx_wealth_starter() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-bootstrap-bx";
    let reserved = BxId::from_natural_key("portfolio:root").as_uuid();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by)
         VALUES ($1, 'BX Wealth', 'bx', 'bx-wealth-primary')",
    )
    .bind(reserved)
    .execute(&pool)
    .await
    .expect("seed reserved portfolio");
    sqlx::query(
        "INSERT INTO bx_wealth_portfolios (portfolio_id, owner_id, node_kind, status)
         VALUES ($1, 'bx-wealth-primary', 'root', 'active')",
    )
    .bind(reserved)
    .execute(&pool)
    .await
    .expect("seed reserved bx row");
    let roots = ensure_portfolio_tree(&pool, owner, true, Utc::now())
        .await
        .expect("bootstrap");
    let tree = resolve_tree_at(&pool, owner, parse_valid(Some("2026-08-15")).unwrap(), None)
        .await
        .expect("tree");
    let bx_children: Vec<Uuid> = tree.roots[0]
        .children
        .iter()
        .filter(|child| child.name == "BX Wealth")
        .map(|child| child.portfolio_id)
        .collect();
    assert_eq!(bx_children, vec![reserved]);
    let tree_row: (Uuid, String) = sqlx::query_as(
        "SELECT portfolio_id, node_kind FROM portfolio_tree_nodes
         WHERE owner_id = $1 AND starter_key = 'bx_wealth'",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("starter row");
    assert_eq!(tree_row, (reserved, "starter".to_string()));
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM portfolio_tree_nodes WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("count");
    assert_eq!(count, 19);
    let roots_again = ensure_portfolio_tree(&pool, owner, true, Utc::now())
        .await
        .expect("repeat");
    assert_eq!(roots_again.nevo_family, roots.nevo_family);
    guard.cleanup().await;
}
