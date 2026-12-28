//! Unified tree read tests: paths, aggregation, holdings, coverage, time travel.

use chrono::{DateTime, Utc};
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::{AssetId, DomainId};
use obolargus_core::portfolio_tree::{
    CreatePortfolioNode, PortfolioNode, PortfolioTreeError, create_portfolio_node,
    ensure_portfolio_tree, parse_valid, resolve_portfolio_at, resolve_tree_at,
};
use obolargus_core::temporal::{FactInput, FactSubject, FactValue, KnownAt, ValidAt, write_fact};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

fn valid(raw: &str) -> ValidAt {
    parse_valid(Some(raw)).expect("valid")
}

fn known(raw: &str) -> KnownAt {
    KnownAt::new(raw.parse::<DateTime<Utc>>().expect("instant")).expect("known")
}

fn find<'a>(nodes: &'a [PortfolioNode], name: &str) -> Option<&'a PortfolioNode> {
    for node in nodes {
        if node.name == name {
            return Some(node);
        }
        if let Some(found) = find(&node.children, name) {
            return Some(found);
        }
    }
    None
}

async fn write_portfolio_value(pool: &PgPool, id: Uuid, value: &str) {
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Brokerage asset', 'USD')",
    )
    .bind(asset)
    .execute(pool)
    .await
    .expect("asset");
    sqlx::query(
        "INSERT INTO position_history
             (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
         VALUES ($1, $2, $3, '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z',
                 1, 'test:position', NULL)",
    )
    .bind(Uuid::new_v4())
    .bind(id)
    .bind(asset)
    .execute(pool)
    .await
    .expect("position");
    write_fact(
        pool,
        FactInput {
            subject: FactSubject::Asset(AssetId::from_uuid(asset)),
            fact_type: "nav".to_string(),
            valid_at: valid("2026-01-01"),
            known_at: known("2026-02-01T00:00:00Z"),
            source: "test:read".to_string(),
            value: FactValue::Decimal {
                value: value.parse::<Decimal>().expect("decimal"),
            },
        },
    )
    .await
    .expect("value fact");
}

#[tokio::test]
async fn rounded_position_values_sum_to_displayed_portfolio_totals() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-read-rounding";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let parent = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: roots.ariela.as_uuid(),
            name: "Parent".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("parent")
    .portfolio_id;
    let child = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: parent,
            name: "Leaf".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("child")
    .portfolio_id;

    for (portfolio_id, value) in [(parent, "10.005"), (child, "10.005"), (child, "10.005")] {
        let asset = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO assets (id, asset_type, display_name, currency)
             VALUES ($1, 'stock', 'Fractional asset', 'USD')",
        )
        .bind(asset)
        .execute(&pool)
        .await
        .expect("asset");
        sqlx::query(
            "INSERT INTO position_history
                 (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
             VALUES ($1, $2, $3, '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z',
                     1, 'test:position', NULL)",
        )
        .bind(Uuid::new_v4())
        .bind(portfolio_id)
        .bind(asset)
        .execute(&pool)
        .await
        .expect("position");
        write_fact(
            &pool,
            FactInput {
                subject: FactSubject::Asset(AssetId::from_uuid(asset)),
                fact_type: "nav".to_string(),
                valid_at: valid("2026-01-01"),
                known_at: known("2026-01-02T00:00:00Z"),
                source: "test:nav".to_string(),
                value: FactValue::Decimal {
                    value: value.parse::<Decimal>().expect("decimal"),
                },
            },
        )
        .await
        .expect("nav");
    }

    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let parent_node = find(&tree.roots, "Parent").expect("parent node");
    let child_node = find(&tree.roots, "Leaf").expect("leaf node");
    assert_eq!(parent_node.holdings[0].value, "10.01");
    assert_eq!(parent_node.value.as_deref(), Some("30.03"));
    assert_eq!(child_node.holdings.len(), 2);
    assert_eq!(child_node.value.as_deref(), Some("20.02"));
    let child_sum: Decimal = child_node
        .holdings
        .iter()
        .map(|item| item.value.parse::<Decimal>().expect("decimal"))
        .sum();
    assert_eq!(child_sum.to_string(), "20.02");
    assert!(child_node.holdings.iter().all(|item| item.value == "10.01"));
    guard.cleanup().await;
}

#[tokio::test]
async fn native_currency_positions_convert_to_reporting_currency() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-read-currency";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let child = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: roots.ariela.as_uuid(),
            name: "Multi currency".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("child")
    .portfolio_id;

    let fx = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'fx_rate', 'USD/ILS', 'ILS')",
    )
    .bind(fx)
    .execute(&pool)
    .await
    .expect("fx asset");
    sqlx::query(
        "INSERT INTO market_observations
             (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
              content_hash, close, currency, adjustment)
         VALUES (gen_random_uuid(), $1, 'eod', 0, '2026-12-26T00:00:00Z',
                 'test:fx', '2026-12-27T00:00:00Z', 'fx', 3.2824, 'ILS', 'unadjusted')",
    )
    .bind(fx)
    .execute(&pool)
    .await
    .expect("fx price");

    for (currency, price) in [("ILS", "134818.81"), ("USD", "100")] {
        let asset = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO assets (id, asset_type, display_name, currency)
             VALUES ($1, 'cash', $2, $3)",
        )
        .bind(asset)
        .bind(format!("{currency} holding"))
        .bind(currency)
        .execute(&pool)
        .await
        .expect("asset");
        sqlx::query(
            "INSERT INTO position_history
                 (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
             VALUES ($1, $2, $3, '2026-12-26T00:00:00Z', '2026-12-27T00:00:00Z',
                     1, 'test:position', NULL)",
        )
        .bind(Uuid::new_v4())
        .bind(child)
        .bind(asset)
        .execute(&pool)
        .await
        .expect("position");
        sqlx::query(
            "INSERT INTO market_observations
                 (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
                  content_hash, close, currency, adjustment)
             VALUES (gen_random_uuid(), $1, 'eod', 0, '2026-12-26T00:00:00Z',
                     'test:price', '2026-12-27T00:00:00Z', $2, $3, $4, 'unadjusted')",
        )
        .bind(asset)
        .bind(format!("price-{currency}"))
        .bind(price.parse::<Decimal>().expect("decimal"))
        .bind(currency)
        .execute(&pool)
        .await
        .expect("price");
    }

    let tree = resolve_tree_at(&pool, owner, valid("2026-12-27"), None)
        .await
        .expect("tree");
    let node = find(&tree.roots, "Multi currency").expect("node");
    assert_eq!(node.value.as_deref(), Some("41173.24"));
    let ils = node
        .holdings
        .iter()
        .find(|holding| holding.currency == "ILS")
        .expect("ILS holding");
    assert_eq!(ils.price, "134818.81");
    assert_eq!(ils.value, "41073.24");
    let usd = node
        .holdings
        .iter()
        .find(|holding| holding.currency == "USD")
        .expect("USD holding");
    assert_eq!(usd.value, "100");
    guard.cleanup().await;
}

#[tokio::test]
async fn read_resolves_three_roots_paths_aggregation_holdings_and_coverage() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-read-owner";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let nevo = roots.nevo_family.as_uuid();
    let ariela = roots.ariela.as_uuid();

    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    assert_eq!(tree.roots.len(), 3);
    let root_names: Vec<&str> = tree.roots.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(root_names, vec!["Nevo Family", "Ariela", "Nadav"]);
    for (root, key) in tree.roots.iter().zip(["nevo_family", "ariela", "nadav"]) {
        assert_eq!(root.node_kind, "root");
        assert_eq!(root.root_key.as_deref(), Some(key));
        assert_eq!(root.path.len(), 1);
    }
    let lian = find(&tree.roots, "Lian").expect("Lian");
    assert_eq!(
        lian.path
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Nevo Family", "Lian"]
    );
    for child in ["Schwab Lian", "Lian 529", "Lian IRA", "Lian Step"] {
        let node = find(&lian.children, child).unwrap_or_else(|| panic!("missing {child}"));
        assert_eq!(
            node.path
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Nevo Family", "Lian", child]
        );
    }
    let orian = find(&tree.roots, "Orian").expect("Orian");
    for child in ["Schwab Orian", "Orian 529", "Orian Step"] {
        let node = find(&orian.children, child).unwrap_or_else(|| panic!("missing {child}"));
        assert_eq!(node.path.len(), 3);
    }
    for starter in [
        "Savings & Pension",
        "BX Wealth",
        "Real Estate",
        "Cash",
        "Debts",
    ] {
        assert!(find(&tree.roots, starter).is_some(), "missing {starter}");
    }

    let brokerage = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: ariela,
            name: "Brokerage".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("brokerage");
    let unvalued = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: ariela,
            name: "Unvalued".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("unvalued");
    write_portfolio_value(&pool, brokerage.portfolio_id, "100").await;

    let position_child = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: nevo,
            name: "Position Account".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("position child");
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Example Holding', 'USD')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .expect("asset");
    sqlx::query(
        "INSERT INTO position_history
             (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
         VALUES ($1, $2, $3, '2026-01-01T00:00:00Z', '2026-01-02T00:00:00Z',
                 10, 'test:position', NULL)",
    )
    .bind(Uuid::new_v4())
    .bind(position_child.portfolio_id)
    .bind(asset)
    .execute(&pool)
    .await
    .expect("position");
    write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Asset(AssetId::from_uuid(asset)),
            fact_type: "nav".to_string(),
            valid_at: valid("2026-01-01"),
            known_at: known("2026-01-02T00:00:00Z"),
            source: "test:nav".to_string(),
            value: FactValue::Decimal {
                value: Decimal::new(125, 1),
            },
        },
    )
    .await
    .expect("nav");

    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree with data");
    let ariela_node = find(&tree.roots, "Ariela").expect("Ariela");
    assert_eq!(ariela_node.value.as_deref(), Some("100"));
    assert_eq!(ariela_node.coverage, "partial");
    assert!(
        ariela_node
            .unpriced_children
            .contains(&unvalued.portfolio_id)
    );
    assert!(ariela_node.unpriced_names.contains(&"Unvalued".to_string()));
    let brokerage_node = find(&tree.roots, "Brokerage").expect("Brokerage");
    assert_eq!(brokerage_node.value.as_deref(), Some("100"));
    assert_eq!(brokerage_node.coverage, "complete");
    assert_eq!(brokerage_node.value_source.as_deref(), Some("nav"));

    let position_node = find(&tree.roots, "Position Account").expect("position node");
    assert_eq!(position_node.value.as_deref(), Some("125"));
    assert_eq!(position_node.coverage, "complete");
    assert_eq!(position_node.holdings.len(), 1);
    let holding = &position_node.holdings[0];
    assert_eq!(holding.asset_id, asset);
    assert_eq!(holding.asset_name, "Example Holding");
    assert_eq!(holding.quantity, "10");
    assert_eq!(holding.price, "12.5");
    assert_eq!(holding.value, "125");
    assert_eq!(holding.price_source, "nav");
    assert_eq!(holding.price_source_id, "test:nav");

    let detail = resolve_portfolio_at(
        &pool,
        owner,
        position_child.portfolio_id,
        valid("2026-08-15"),
        None,
    )
    .await
    .expect("detail");
    assert_eq!(
        detail
            .portfolio
            .path
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Nevo Family", "Position Account"]
    );
    assert_eq!(detail.portfolio.holdings.len(), 1);
    assert!(matches!(
        resolve_portfolio_at(
            &pool,
            "other-read-owner",
            position_child.portfolio_id,
            valid("2026-08-15"),
            None
        )
        .await,
        Err(PortfolioTreeError::NotFound(_))
    ));

    // Known-as-of excludes later knowledge; as-of before value excludes value.
    let known_early = resolve_tree_at(
        &pool,
        owner,
        valid("2026-08-15"),
        Some(known("2026-01-15T00:00:00Z")),
    )
    .await
    .expect("early known");
    assert!(
        find(&known_early.roots, "Brokerage")
            .unwrap()
            .value
            .is_none()
    );
    let before = resolve_tree_at(&pool, owner, valid("2025-12-31"), None)
        .await
        .expect("before");
    assert!(find(&before.roots, "Brokerage").unwrap().value.is_none());

    // Explicit inception hides a node until its date.
    sqlx::query(
        "UPDATE portfolio_tree_nodes SET inception_date = '2027-01-01'
         WHERE portfolio_id = $1",
    )
    .bind(brokerage.portfolio_id)
    .execute(&pool)
    .await
    .expect("inception");
    let hidden = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("hidden tree");
    assert!(find(&hidden.roots, "Brokerage").is_none());
    let visible = resolve_tree_at(&pool, owner, valid("2027-06-01"), None)
        .await
        .expect("visible tree");
    assert!(find(&visible.roots, "Brokerage").is_some());

    guard.cleanup().await;
}
