//! Tree write invariants: sibling rules, root/cycle protections, moves, and locks.

use chrono::Utc;
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::DomainId;
use obolargus_core::portfolio_tree::{
    CreatePortfolioNode, PortfolioTreeError, UpdatePortfolioNode, create_portfolio_node,
    ensure_portfolio_tree, parse_valid, resolve_portfolio_at, update_portfolio_node,
};
use obolargus_core::temporal::{FactInput, FactSubject, FactValue, KnownAt, write_fact};
use rust_decimal::Decimal;
use uuid::Uuid;

fn known(raw: &str) -> KnownAt {
    KnownAt::new(raw.parse().expect("instant")).expect("known")
}

#[tokio::test]
async fn writes_trim_names_allow_branch_duplicates_and_reject_roots_and_cycles() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-writes-owner";
    let roots = ensure_portfolio_tree(&pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let nevo = roots.nevo_family.as_uuid();
    let ariela = roots.ariela.as_uuid();
    let nadav = roots.nadav.as_uuid();

    let created = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: nevo,
            name: "  Brokerage  ".to_string(),
            purpose: Some("  Taxable  ".to_string()),
        },
    )
    .await
    .expect("create under root");
    assert_eq!(created.name, "Brokerage");
    assert_eq!(created.purpose, "Taxable");
    assert_eq!(created.parent_id, Some(nevo));
    assert_eq!(created.path.len(), 2);

    // Sibling names are case-insensitively unique after trimming.
    assert!(matches!(
        create_portfolio_node(
            &pool,
            owner,
            CreatePortfolioNode {
                parent_id: nevo,
                name: " brokerage ".to_string(),
                purpose: None,
            },
        )
        .await,
        Err(PortfolioTreeError::Conflict(_))
    ));
    // Same name in a different branch is allowed.
    let other_branch = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: ariela,
            name: "Brokerage".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("branch duplicate allowed");
    assert_ne!(other_branch.portfolio_id, created.portfolio_id);
    assert_eq!(other_branch.path.len(), 2);

    // Whitespace-only names are rejected.
    assert!(matches!(
        create_portfolio_node(
            &pool,
            owner,
            CreatePortfolioNode {
                parent_id: nevo,
                name: "   ".to_string(),
                purpose: None,
            },
        )
        .await,
        Err(PortfolioTreeError::Validation(_))
    ));
    // Unknown/foreign parents are not found.
    assert!(matches!(
        create_portfolio_node(
            &pool,
            owner,
            CreatePortfolioNode {
                parent_id: Uuid::new_v4(),
                name: "Foreign".to_string(),
                purpose: None,
            },
        )
        .await,
        Err(PortfolioTreeError::NotFound(_))
    ));

    let renamed = update_portfolio_node(
        &pool,
        owner,
        created.portfolio_id,
        UpdatePortfolioNode {
            name: Some("  Brokerage Prime ".to_string()),
            ..Default::default()
        },
    )
    .await
    .expect("rename");
    assert_eq!(renamed.portfolio_id, created.portfolio_id);
    assert_eq!(renamed.name, "Brokerage Prime");

    // Root rename is forbidden.
    assert!(matches!(
        update_portfolio_node(
            &pool,
            owner,
            nevo,
            UpdatePortfolioNode {
                name: Some("New Root".to_string()),
                ..Default::default()
            },
        )
        .await,
        Err(PortfolioTreeError::Forbidden(_))
    ));
    assert!(matches!(
        update_portfolio_node(
            &pool,
            owner,
            ariela,
            UpdatePortfolioNode {
                parent_id: Some(nadav),
                ..Default::default()
            },
        )
        .await,
        Err(PortfolioTreeError::Forbidden(_))
    ));

    // Self-parenting and descendant cycles are rejected.
    assert!(matches!(
        update_portfolio_node(
            &pool,
            owner,
            created.portfolio_id,
            UpdatePortfolioNode {
                parent_id: Some(created.portfolio_id),
                ..Default::default()
            },
        )
        .await,
        Err(PortfolioTreeError::Validation(_))
    ));
    let grandchild = create_portfolio_node(
        &pool,
        owner,
        CreatePortfolioNode {
            parent_id: created.portfolio_id,
            name: "Nested".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("grandchild");
    assert!(matches!(
        update_portfolio_node(
            &pool,
            owner,
            created.portfolio_id,
            UpdatePortfolioNode {
                parent_id: Some(grandchild.portfolio_id),
                ..Default::default()
            },
        )
        .await,
        Err(PortfolioTreeError::Validation(_))
    ));

    // Moving across roots preserves identity and moves the position value.
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Nested asset', 'USD')",
    )
    .bind(asset)
    .execute(&pool)
    .await
    .expect("asset");
    sqlx::query(
        "INSERT INTO position_history
             (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
         VALUES ($1, $2, $3, '2026-08-15T00:00:00Z', '2026-08-16T00:00:00Z',
                 1, 'test:position', NULL)",
    )
    .bind(Uuid::new_v4())
    .bind(grandchild.portfolio_id)
    .bind(asset)
    .execute(&pool)
    .await
    .expect("position");
    write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Asset(obolargus_core::domain::id::AssetId::from_uuid(asset)),
            fact_type: "nav".to_string(),
            valid_at: parse_valid(Some("2026-08-15")).expect("valid"),
            known_at: known("2026-08-16T00:00:00Z"),
            source: "test:nav".to_string(),
            value: FactValue::Decimal {
                value: Decimal::new(2500, 0),
            },
        },
    )
    .await
    .expect("nav fact");
    let before = resolve_portfolio_at(
        &pool,
        owner,
        grandchild.portfolio_id,
        parse_valid(Some("2026-08-15")).unwrap(),
        None,
    )
    .await
    .expect("before detail");
    let moved = update_portfolio_node(
        &pool,
        owner,
        grandchild.portfolio_id,
        UpdatePortfolioNode {
            parent_id: Some(nadav),
            ..Default::default()
        },
    )
    .await
    .expect("move");
    assert_eq!(moved.portfolio_id, before.portfolio.portfolio_id);
    let after = resolve_portfolio_at(
        &pool,
        owner,
        grandchild.portfolio_id,
        parse_valid(Some("2026-08-15")).unwrap(),
        None,
    )
    .await
    .expect("after detail");
    assert_eq!(after.portfolio.portfolio_id, before.portfolio.portfolio_id);
    assert_eq!(after.portfolio.value.as_deref(), Some("2500"));
    assert_eq!(
        after
            .portfolio
            .path
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Nadav", "Nested"]
    );

    // Another owner cannot rename/move it.
    assert!(matches!(
        update_portfolio_node(
            &pool,
            "other-tree-writes",
            grandchild.portfolio_id,
            UpdatePortfolioNode {
                name: Some("Hijacked".to_string()),
                ..Default::default()
            },
        )
        .await,
        Err(PortfolioTreeError::NotFound(_))
    ));

    // Concurrent sibling creation under the advisory lock yields one winner.
    let owner_concurrent = "tree-writes-concurrent";
    let roots_c = ensure_portfolio_tree(&pool, owner_concurrent, false, Utc::now())
        .await
        .expect("bootstrap concurrent");
    let parent = roots_c.nevo_family.as_uuid();
    let (left, right) = tokio::join!(
        create_portfolio_node(
            &pool,
            owner_concurrent,
            CreatePortfolioNode {
                parent_id: parent,
                name: "Race".to_string(),
                purpose: None,
            },
        ),
        create_portfolio_node(
            &pool,
            owner_concurrent,
            CreatePortfolioNode {
                parent_id: parent,
                name: "Race".to_string(),
                purpose: None,
            },
        )
    );
    let results = [&left, &right];
    let successes = results.iter().filter(|result| result.is_ok()).count();
    assert_eq!(successes, 1, "exactly one concurrent create must win");
    let conflicts = results
        .iter()
        .filter(|result| matches!(result, Err(PortfolioTreeError::Conflict(_))))
        .count();
    assert_eq!(conflicts, 1);

    guard.cleanup().await;
}
