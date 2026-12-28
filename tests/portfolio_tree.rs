//! Unified portfolio tree: bootstrap, writes, reads, and allocation netting.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::{DomainId, PortfolioId};
use obolargus_core::imports::session::ImportRecord;
use obolargus_core::portfolio_allocations::apply_position_with_source;
use obolargus_core::portfolio_tree::{
    CreatePortfolioNode, UpdatePortfolioNode, create_portfolio_node, ensure_portfolio_tree,
    parse_valid, resolve_portfolio_at, resolve_tree_at, update_portfolio_node,
};
use obolargus_core::temporal::{FactInput, FactSubject, FactValue, KnownAt, ValidAt};
use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

fn valid(raw: &str) -> ValidAt {
    parse_valid(Some(raw)).expect("valid")
}

fn known(raw: &str) -> KnownAt {
    KnownAt::new(raw.parse::<DateTime<Utc>>().expect("instant")).expect("known")
}

fn dec(raw: &str) -> Decimal {
    Decimal::from_str(raw).expect("decimal")
}

fn find_node<'a>(
    roots: &'a [obolargus_core::portfolio_tree::PortfolioNode],
    name: &str,
) -> Option<&'a obolargus_core::portfolio_tree::PortfolioNode> {
    for root in roots {
        if root.name == name {
            return Some(root);
        }
        if let Some(found) = find_node(&root.children, name) {
            return Some(found);
        }
    }
    None
}

async fn seed_position_value(
    pool: &PgPool,
    portfolio_id: Uuid,
    value: &str,
    valid_date: &str,
    known_at: &str,
) {
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Test asset', 'USD')",
    )
    .bind(asset)
    .execute(pool)
    .await
    .expect("asset");
    sqlx::query(
        "INSERT INTO position_history
             (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
         VALUES ($1, $2, $3, $4, $5, 1, 'test:position', NULL)",
    )
    .bind(Uuid::new_v4())
    .bind(portfolio_id)
    .bind(asset)
    .bind(valid(valid_date).as_datetime())
    .bind(known(known_at).as_datetime())
    .execute(pool)
    .await
    .expect("position");
    obolargus_core::temporal::write_fact(
        pool,
        FactInput {
            subject: FactSubject::Asset(obolargus_core::domain::id::AssetId::from_uuid(asset)),
            fact_type: "nav".to_string(),
            valid_at: valid(valid_date),
            known_at: known(known_at),
            source: "test:nav".to_string(),
            value: FactValue::Decimal { value: dec(value) },
        },
    )
    .await
    .expect("nav");
}

#[tokio::test]
async fn bootstrap_creates_three_roots_starters_and_daughters_idempotently() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-owner-bootstrap";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    assert_ne!(roots.nevo_family.as_uuid(), roots.ariela.as_uuid());

    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let names: Vec<_> = tree.roots.iter().map(|root| root.name.as_str()).collect();
    assert_eq!(names, vec!["Nevo Family", "Ariela", "Nadav"]);
    let nevo = &tree.roots[0];
    let child_names: Vec<&str> = nevo.children.iter().map(|c| c.name.as_str()).collect();
    for expected in [
        "Savings & Pension",
        "BX Wealth",
        "Real Estate",
        "Cash",
        "Debts",
        "Lian",
        "Orian",
    ] {
        assert!(child_names.contains(&expected), "missing {expected}");
    }
    let lian = nevo.children.iter().find(|c| c.name == "Lian").unwrap();
    let lian_children: Vec<&str> = lian.children.iter().map(|c| c.name.as_str()).collect();
    for expected in ["Schwab Lian", "Lian 529", "Lian IRA", "Lian Step"] {
        assert!(
            lian_children.contains(&expected),
            "missing Lian child {expected}"
        );
    }
    let orian = nevo.children.iter().find(|c| c.name == "Orian").unwrap();
    let orian_children: Vec<&str> = orian.children.iter().map(|c| c.name.as_str()).collect();
    for expected in ["Schwab Orian", "Orian 529", "Orian Step"] {
        assert!(
            orian_children.contains(&expected),
            "missing Orian child {expected}"
        );
    }
    let ariela = &tree.roots[1];
    assert!(ariela.children.iter().any(|c| c.name == "Schwab Ariela"));
    let nadav = &tree.roots[2];
    assert!(nadav.children.iter().any(|c| c.name == "Schwab Nadav"));

    let again = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("idempotent");
    assert_eq!(roots.nevo_family, again.nevo_family);
    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM portfolio_tree_nodes WHERE owner_id = $1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .unwrap();
    let tree_again = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let target_count: usize = tree_again.roots.iter().map(count_nodes).sum();
    assert_eq!(count as usize, target_count);
    guard.cleanup().await;
}

fn count_nodes(node: &obolargus_core::portfolio_tree::PortfolioNode) -> usize {
    1 + node.children.iter().map(count_nodes).sum::<usize>()
}

#[tokio::test]
async fn bootstrap_adopts_legacy_bx_and_nadav_portfolios_without_losing_ids() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-owner-adopt";
    let bx_root = obolargus_core::bx_wealth::id::BxId::from_natural_key("portfolio:root").as_uuid();
    let bx_fund = Uuid::new_v4();
    let nadav_id = Uuid::new_v4();
    let pe_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by) VALUES ($1, 'BX Root', 'bx', 'bx-wealth-primary')",
    )
    .bind(bx_root)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO bx_wealth_portfolios (portfolio_id, owner_id, node_kind) VALUES ($1, 'bx-wealth-primary', 'root')",
    )
    .bind(bx_root)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by, parent_id) VALUES ($1, 'BREP X', 'fund', 'bx-wealth-primary', $2)",
    )
    .bind(bx_fund)
    .bind(bx_root)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO bx_wealth_portfolios (portfolio_id, owner_id, node_kind, strategy) VALUES ($1, 'bx-wealth-primary', 'strategy', 'real_estate')",
    )
    .bind(bx_fund)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by) VALUES ($1, 'Nadav', 'allocation', $2)",
    )
    .bind(nadav_id)
    .bind(owner)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by, parent_id) VALUES ($1, 'Private Equity', 'allocation', $2, $3)",
    )
    .bind(pe_id)
    .bind(owner)
    .bind(nadav_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO portfolio_allocations (portfolio_id, owner_id, beneficiary, kind, parent_portfolio_id, source_type, natural_key, knowledge_at)
         VALUES ($1, $2, 'Nadav', 'person', NULL, 'investment_breakdown', 'nadav:person:Nadav', NOW()),
                ($3, $2, 'Nadav', 'sub_portfolio', $1, 'investment_breakdown', 'nadav:sub:Private Equity', NOW())",
    )
    .bind(nadav_id)
    .bind(owner)
    .bind(pe_id)
    .execute(&pool)
    .await
    .unwrap();

    let roots = ensure_portfolio_tree(&pool, owner, true, Utc::now())
        .await
        .expect("adopt");
    assert_eq!(roots.nadav.as_uuid(), nadav_id);
    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let nevo = &tree.roots[0];
    let bx = find_node(&tree.roots, "BX Wealth").expect("bx");
    assert_eq!(bx.portfolio_id, bx_root);
    let fund = find_node(&tree.roots, "BREP X").expect("fund");
    assert_eq!(fund.portfolio_id, bx_fund);
    assert_eq!(fund.parent_id, Some(bx_root));
    assert!(
        nevo.children
            .iter()
            .any(|child| child.name == "BX Wealth" && child.portfolio_id == bx_root)
    );
    let nadav = find_node(&tree.roots, "Nadav").expect("nadav root");
    assert_eq!(nadav.portfolio_id, nadav_id);
    assert!(
        nadav
            .children
            .iter()
            .any(|child| child.name == "Private Equity" && child.portfolio_id == pe_id)
    );
    guard.cleanup().await;
}

#[tokio::test]
async fn writes_enforce_roots_siblings_cycles_and_preserve_identity() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-owner-writes";
    ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let ariela = tree.roots.iter().find(|r| r.name == "Ariela").unwrap();
    let nevo = tree.roots.iter().find(|r| r.name == "Nevo Family").unwrap();
    let created = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: ariela.portfolio_id,
            name: "Ariela Brokerage".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("create");
    let duplicate = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: ariela.portfolio_id,
            name: "ariela brokerage".to_string(),
            purpose: None,
        },
    )
    .await;
    assert!(duplicate.is_err());
    let renamed = update_portfolio_node(
        &pool,
        owner,
        created.portfolio_id,
        UpdatePortfolioNode {
            name: Some("Ariela Brokerage 2".to_string()),
            ..Default::default()
        },
    )
    .await
    .expect("rename");
    assert_eq!(renamed.portfolio_id, created.portfolio_id);
    assert_eq!(renamed.name, "Ariela Brokerage 2");
    let moved = update_portfolio_node(
        &pool,
        owner,
        created.portfolio_id,
        UpdatePortfolioNode {
            parent_id: Some(nevo.portfolio_id),
            ..Default::default()
        },
    )
    .await
    .expect("move");
    assert_eq!(moved.portfolio_id, created.portfolio_id);
    assert_eq!(moved.parent_id, Some(nevo.portfolio_id));
    let self_move = update_portfolio_node(
        &pool,
        owner,
        created.portfolio_id,
        UpdatePortfolioNode {
            parent_id: Some(created.portfolio_id),
            ..Default::default()
        },
    )
    .await;
    assert!(self_move.is_err());
    let root_move = update_portfolio_node(
        &pool,
        owner,
        ariela.portfolio_id,
        UpdatePortfolioNode {
            name: Some("Nope".to_string()),
            ..Default::default()
        },
    )
    .await;
    assert!(root_move.is_err());
    let detail = resolve_portfolio_at(
        &pool,
        owner,
        created.portfolio_id,
        valid("2026-08-15"),
        None,
    )
    .await
    .expect("detail");
    assert_eq!(detail.portfolio.portfolio_id, created.portfolio_id);
    assert_eq!(detail.portfolio.parent_id, Some(nevo.portfolio_id));
    guard.cleanup().await;
}

#[tokio::test]
async fn positions_and_nav_facts_resolve_into_holdings() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-owner-positions";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let ariela = roots.ariela.as_uuid();
    let child = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: ariela,
            name: "Brokerage".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("child")
    .portfolio_id;
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Example Stock', 'USD')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .expect("asset");
    sqlx::query(
        "INSERT INTO position_history
            (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
         VALUES ($1, $2, $3, $4, $5, 10, 'import:test', NULL)",
    )
    .bind(Uuid::new_v4())
    .bind(child)
    .bind(asset)
    .bind(known("2026-01-01T00:00:00Z").as_datetime())
    .bind(known("2026-01-02T00:00:00Z").as_datetime())
    .execute(&pool)
    .await
    .expect("position");
    obolargus_core::temporal::write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Asset(obolargus_core::domain::id::AssetId::from_uuid(asset)),
            fact_type: "nav".to_string(),
            valid_at: valid("2026-01-01"),
            known_at: known("2026-01-02T00:00:00Z"),
            source: "test:nav".to_string(),
            value: FactValue::Decimal { value: dec("12.5") },
        },
    )
    .await
    .expect("nav");

    let detail = resolve_portfolio_at(&pool, owner, child, valid("2026-01-05"), None)
        .await
        .expect("detail");
    assert_eq!(detail.portfolio.value.as_deref(), Some("125"));
    assert_eq!(detail.portfolio.holdings.len(), 1);
    assert_eq!(detail.portfolio.holdings[0].asset_name, "Example Stock");
    assert_eq!(detail.portfolio.holdings[0].quantity, "10");
    assert_eq!(detail.portfolio.holdings[0].price, "12.5");
    guard.cleanup().await;
}

#[tokio::test]
async fn shared_allocation_nets_source_and_adds_to_recipient() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-owner-alloc";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let bx = find_node(&tree.roots, "BX Wealth")
        .expect("bx")
        .portfolio_id;
    let nadav = roots.nadav.as_uuid();
    let source = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: bx,
            name: "Source Fund".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("source")
    .portfolio_id;
    let recipient = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: nadav,
            name: "Private Equity".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("recipient")
    .portfolio_id;

    seed_position_value(&pool, source, "300", "2026-01-01", "2026-02-01T00:00:00Z").await;
    obolargus_core::temporal::write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Portfolio(PortfolioId::from_uuid(source)),
            fact_type: "portfolio_remaining_capital".to_string(),
            valid_at: valid("2026-01-01"),
            known_at: known("2026-02-01T00:00:00Z"),
            source: "bx:valuation:seed".to_string(),
            value: FactValue::Decimal { value: dec("1000") },
        },
    )
    .await
    .expect("remaining fact");

    let record = ImportRecord {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        owner_id: owner.to_string(),
        document_id: None,
        record_type: "position".to_string(),
        natural_key: "investment_breakdown:2026-01-01:fund:asset".to_string(),
        adapter_id: "investment_breakdown".to_string(),
        adapter_version: "1.0.0".to_string(),
        payload: json!({
            "source": "investment_breakdown",
            "as_of_date": "2026-01-01",
            "business_unit": "Private Equity",
            "fund_code": "BXG",
            "investment_name": "Asset One",
            "investment_date": "2025-01-01",
            "currency": "USD",
            "capital_invested": "1000",
            "return_of_capital": "0",
            "realized_gain_loss": "200",
            "carry_and_incentive_fees": "0",
            "realized_total": "200",
            "remaining_investment": "1000",
            "unrealized_gain_loss": "0",
            "unrealized_carry": "0",
            "unrealized_total": "1000"
        }),
        target_entity_type: None,
        target_entity_id: None,
        source_page: Some(1),
        status: "staged".to_string(),
        reason: None,
        created_at: known("2026-02-01T00:00:00Z").as_datetime(),
    };
    let mut tx = pool.begin().await.unwrap();
    apply_position_with_source(
        &mut tx,
        owner,
        source,
        recipient,
        &record,
        dec("0.7"),
        known("2026-02-01T00:00:00Z").as_datetime(),
        4,
    )
    .await
    .expect("allocation");
    tx.commit().await.unwrap();

    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let source_node = find_node(&tree.roots, "Source Fund").unwrap();
    assert_eq!(source_node.value.as_deref(), Some("300"));
    assert_eq!(
        source_node.remaining_invested_capital.as_deref(),
        Some("300")
    );
    let recipient_node = find_node(&tree.roots, "Private Equity").unwrap();
    assert_eq!(recipient_node.value.as_deref(), Some("700"));
    assert_eq!(recipient_node.allocations.len(), 1);
    assert_eq!(recipient_node.allocations[0].share, "0.7");
    assert_eq!(recipient_node.allocations[0].value.as_deref(), Some("700"));
    assert_eq!(
        recipient_node.allocations[0].realized_value.as_deref(),
        Some("100")
    );
    let total: Decimal = tree
        .roots
        .iter()
        .filter_map(|root| root.value.as_deref())
        .map(|value| Decimal::from_str(value).unwrap())
        .sum();
    assert_eq!(total, dec("1000"));
    guard.cleanup().await;
}
