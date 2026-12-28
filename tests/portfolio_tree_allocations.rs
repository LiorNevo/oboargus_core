//! Shared-interest allocation reads, temporal share changes, and edge cases.

use std::str::FromStr;

use chrono::{DateTime, Utc};
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::{AssetId, DomainId};
use obolargus_core::imports::error::ImportError;
use obolargus_core::imports::session::ImportRecord;
use obolargus_core::portfolio_allocations::apply_position_with_source;
use obolargus_core::portfolio_tree::{
    CreatePortfolioNode, PortfolioNode, create_portfolio_node, ensure_portfolio_tree, parse_valid,
    resolve_portfolio_at, resolve_tree_at,
};
use obolargus_core::temporal::{FactInput, FactSubject, FactValue, KnownAt, ValidAt, write_fact};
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

fn record(owner: &str, key: &str, total: &str, realized: &str) -> ImportRecord {
    ImportRecord {
        id: Uuid::new_v4(),
        session_id: Uuid::new_v4(),
        owner_id: owner.to_string(),
        document_id: None,
        record_type: "position".to_string(),
        natural_key: key.to_string(),
        adapter_id: "investment_breakdown".to_string(),
        adapter_version: "1.0.0".to_string(),
        payload: json!({
            "source": "investment_breakdown",
            "as_of_date": "2026-08-15",
            "business_unit": "Private Equity",
            "fund_code": "BXG",
            "investment_name": "Reference PE Fund",
            "investment_date": "2024-01-15",
            "capital_invested": "100000",
            "realized_total": realized,
            "unrealized_total": total,
        }),
        target_entity_type: None,
        target_entity_id: None,
        source_page: Some(1),
        status: "staged".to_string(),
        reason: None,
        created_at: Utc::now(),
    }
}

fn find_node<'a>(nodes: &'a [PortfolioNode], name: &str) -> Option<&'a PortfolioNode> {
    for node in nodes {
        if node.name == name {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, name) {
            return Some(found);
        }
    }
    None
}

async fn seed_position_value(
    pool: &PgPool,
    portfolio_id: Uuid,
    value: &str,
    valid_raw: &str,
    known_raw: &str,
) {
    let asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'Position asset', 'USD')",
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
    .bind(valid(valid_raw).as_datetime())
    .bind(known(known_raw).as_datetime())
    .execute(pool)
    .await
    .expect("position");
    write_fact(
        pool,
        FactInput {
            subject: FactSubject::Asset(AssetId::from_uuid(asset)),
            fact_type: "nav".to_string(),
            valid_at: valid(valid_raw),
            known_at: known(known_raw),
            source: "test:nav".to_string(),
            value: FactValue::Decimal { value: dec(value) },
        },
    )
    .await
    .expect("nav");
}

async fn seed_pair(pool: &PgPool, owner: &str) -> (Uuid, Uuid, Uuid) {
    let roots = ensure_portfolio_tree(pool, owner, false, Utc::now())
        .await
        .expect("bootstrap");
    let source = create_portfolio_node(
        pool,
        owner,
        CreatePortfolioNode {
            parent_id: roots.nevo_family.as_uuid(),
            name: "BX Fund".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("source")
    .portfolio_id;
    let recipient = create_portfolio_node(
        pool,
        owner,
        CreatePortfolioNode {
            parent_id: roots.nadav.as_uuid(),
            name: "Private Equity".to_string(),
            purpose: None,
        },
    )
    .await
    .expect("recipient")
    .portfolio_id;
    write_fact(
        pool,
        FactInput {
            subject: FactSubject::Portfolio(obolargus_core::domain::id::PortfolioId::from_uuid(
                source,
            )),
            fact_type: "portfolio_remaining_capital".to_string(),
            valid_at: valid("2026-08-15"),
            known_at: known("2026-08-16T00:00:00Z"),
            source: "test:household:remaining".to_string(),
            value: FactValue::Decimal {
                value: dec("100000"),
            },
        },
    )
    .await
    .expect("household remaining");
    (roots.nevo_family.as_uuid(), source, recipient)
}

#[tokio::test]
async fn reference_nadav_pe_share_and_temporal_share_changes_net_once() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-alloc-reference";
    let (_nevo, source, recipient) = seed_pair(&pool, owner).await;
    seed_position_value(
        &pool,
        source,
        "18537.9",
        "2026-08-15",
        "2026-08-16T00:00:00Z",
    )
    .await;
    let record = record(
        owner,
        "investment_breakdown:2026-08-15:bxg:reference",
        "61793",
        "5388.79",
    );
    let mut tx = pool.begin().await.expect("tx");
    apply_position_with_source(
        &mut tx,
        owner,
        source,
        recipient,
        &record,
        dec("0.7"),
        known("2026-08-16T00:00:00Z").as_datetime(),
        4,
    )
    .await
    .expect("allocation");
    tx.commit().await.expect("commit");

    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    assert_eq!(tree.roots.len(), 3);
    let nevo_node = find_node(&tree.roots, "Nevo Family").expect("Nevo");
    let source_node = find_node(&tree.roots, "BX Fund").expect("source");
    let nadav = find_node(&tree.roots, "Nadav").expect("Nadav");
    let pe = find_node(&tree.roots, "Private Equity").expect("PE");
    assert_eq!(source_node.value.as_deref(), Some("18537.9"));
    assert_eq!(
        source_node.remaining_invested_capital.as_deref(),
        Some("30000")
    );
    assert_eq!(nevo_node.value.as_deref(), Some("18537.9"));
    assert_eq!(nadav.value.as_deref(), Some("43255.1"));
    assert_eq!(pe.value.as_deref(), Some("43255.1"));
    assert_eq!(pe.allocations.len(), 1);
    let allocation = &pe.allocations[0];
    assert_eq!(allocation.source_portfolio_id, Some(source));
    assert_eq!(allocation.source_portfolio_name.as_deref(), Some("BX Fund"));
    assert_eq!(allocation.business_unit, "Private Equity");
    assert_eq!(allocation.fund_code, "BXG");
    assert_eq!(allocation.investment_name, "Reference PE Fund");
    assert_eq!(allocation.investment_date.as_deref(), Some("2024-01-15"));
    assert_eq!(allocation.call_date, "2026-08-15");
    assert_eq!(allocation.share, "0.7");
    assert_eq!(allocation.value.as_deref(), Some("43255.1"));
    assert_eq!(allocation.realized_value.as_deref(), Some("2694.395"));
    assert_eq!(
        allocation.remaining_invested_capital.as_deref(),
        Some("70000")
    );
    assert!(allocation.source.contains("investment_breakdown"));
    let total: Decimal = tree
        .roots
        .iter()
        .filter_map(|root| root.value.as_deref())
        .map(dec)
        .sum();
    assert_eq!(total, dec("61793"));
    assert_eq!(tree.value.as_deref(), Some("61793"));

    let detail = resolve_portfolio_at(&pool, owner, recipient, valid("2026-08-15"), None)
        .await
        .expect("detail");
    assert_eq!(detail.portfolio.portfolio_id, recipient);
    assert_eq!(detail.portfolio.value.as_deref(), Some("43255.1"));
    assert_eq!(
        detail.portfolio.allocations[0].holding_id,
        allocation.holding_id
    );
    // The source view shows its retained share, not gross plus the slice.
    let source_detail = resolve_portfolio_at(&pool, owner, source, valid("2026-08-15"), None)
        .await
        .expect("source detail");
    assert_eq!(source_detail.portfolio.value.as_deref(), Some("18537.9"));
    assert!(source_detail.portfolio.allocations.is_empty());

    // A later knowledge revision changes the share to half; earlier
    // known_as_of views keep the original 0.7 share and value.
    let holding_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM allocation_holdings WHERE owner_id = $1 AND portfolio_id = $2",
    )
    .bind(owner)
    .bind(recipient)
    .fetch_one(&pool)
    .await
    .expect("holding");
    sqlx::query(
        r#"INSERT INTO allocation_datapoints
              (id, owner_id, holding_id, portfolio_id, kind, effective_date,
               valid_at, known_at, household_amount, share, allocated_amount,
               currency, source_type, source_row, source_column, natural_key, source)
           VALUES (gen_random_uuid(), $1, $2, $3, 'valuation', '2026-08-15',
                   '2026-08-15T00:00:00Z', '2026-09-01T00:00:00Z', 61793, 0.5,
                   30896.5, 'USD', 'investment_breakdown', 5, 'unrealized_total',
                   'share-change:v2', 'investment_breakdown:share-change:v2')"#,
    )
    .bind(owner)
    .bind(holding_id)
    .bind(recipient)
    .execute(&pool)
    .await
    .expect("share revision");

    let latest = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("latest");
    let latest_source = find_node(&latest.roots, "BX Fund").expect("source");
    let latest_pe = find_node(&latest.roots, "Private Equity").expect("PE");
    // Allocation metadata changes; values remain the sum of positions.
    assert_eq!(latest_source.value.as_deref(), Some("18537.9"));
    assert_eq!(
        latest_source.remaining_invested_capital.as_deref(),
        Some("50000")
    );
    assert_eq!(latest_pe.value.as_deref(), Some("43255.1"));
    assert_eq!(latest_pe.allocations[0].share, "0.5");
    let total: Decimal = latest
        .roots
        .iter()
        .filter_map(|root| root.value.as_deref())
        .map(dec)
        .sum();
    assert_eq!(total, dec("61793"));

    let earlier = resolve_tree_at(
        &pool,
        owner,
        valid("2026-08-15"),
        Some(known("2026-08-20T00:00:00Z")),
    )
    .await
    .expect("earlier");
    let earlier_source = find_node(&earlier.roots, "BX Fund").expect("source");
    let earlier_pe = find_node(&earlier.roots, "Private Equity").expect("PE");
    assert_eq!(earlier_source.value.as_deref(), Some("18537.9"));
    assert_eq!(earlier_pe.value.as_deref(), Some("43255.1"));
    assert_eq!(earlier_pe.allocations[0].share, "0.7");

    // Unrelated owner sees none of these roots/values.
    let other = resolve_tree_at(&pool, "other-tree-owner", valid("2026-08-15"), None)
        .await
        .expect("other tree");
    assert!(other.roots.iter().all(|root| root.value.is_none()));
    guard.cleanup().await;
}

#[tokio::test]
async fn zero_full_share_and_invalid_source_edges_preserve_totals() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-alloc-edges";
    let (nevo, source, recipient) = seed_pair(&pool, owner).await;
    let full_record = record(
        owner,
        "investment_breakdown:2026-08-15:bxg:full",
        "61793",
        "5388.79",
    );
    // Invalid share, self-recipient, and foreign source are rejected.
    {
        let mut tx = pool.begin().await.expect("tx");
        assert!(matches!(
            apply_position_with_source(
                &mut tx,
                owner,
                source,
                recipient,
                &full_record,
                dec("1.5"),
                Utc::now(),
                4
            )
            .await,
            Err(ImportError::Validation(_))
        ));
        assert!(matches!(
            apply_position_with_source(
                &mut tx,
                owner,
                source,
                source,
                &full_record,
                dec("0.7"),
                Utc::now(),
                4
            )
            .await,
            Err(ImportError::Validation(_))
        ));
        let foreign = Uuid::new_v4();
        assert!(matches!(
            apply_position_with_source(
                &mut tx,
                owner,
                foreign,
                recipient,
                &full_record,
                dec("0.7"),
                Utc::now(),
                4
            )
            .await,
            Err(ImportError::Validation(_))
        ));
    }

    // Full share moves the whole value to the recipient with no negative
    // source value.
    let mut tx = pool.begin().await.expect("tx");
    apply_position_with_source(
        &mut tx,
        owner,
        source,
        recipient,
        &full_record,
        dec("1"),
        Utc::now(),
        4,
    )
    .await
    .expect("full allocation");
    tx.commit().await.expect("commit");
    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let source_node = find_node(&tree.roots, "BX Fund").expect("source");
    let pe = find_node(&tree.roots, "Private Equity").expect("PE");
    assert!(source_node.value.is_none());
    assert_eq!(pe.value.as_deref(), Some("61793"));
    assert_eq!(nevo, tree.roots[0].portfolio_id);
    let total: Decimal = tree
        .roots
        .iter()
        .filter_map(|root| root.value.as_deref())
        .map(dec)
        .sum();
    assert_eq!(total, dec("61793"));
    guard.cleanup().await;
}

#[tokio::test]
async fn zero_share_shift_is_clean_and_total_stays_household() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "tree-alloc-zero";
    let (nevo, source, recipient) = seed_pair(&pool, owner).await;
    seed_position_value(&pool, source, "61793", "2026-08-15", "2026-08-16T00:00:00Z").await;
    let zero_record = record(
        owner,
        "investment_breakdown:2026-08-15:bxg:zero",
        "61793",
        "5388.79",
    );
    let mut tx = pool.begin().await.expect("tx");
    apply_position_with_source(
        &mut tx,
        owner,
        source,
        recipient,
        &zero_record,
        dec("0"),
        Utc::now(),
        4,
    )
    .await
    .expect("zero allocation");
    tx.commit().await.expect("commit");
    let tree = resolve_tree_at(&pool, owner, valid("2026-08-15"), None)
        .await
        .expect("tree");
    let source_node = find_node(&tree.roots, "BX Fund").expect("source");
    let pe = find_node(&tree.roots, "Private Equity").expect("PE");
    assert_eq!(source_node.value.as_deref(), Some("61793"));
    assert_eq!(
        source_node.remaining_invested_capital.as_deref(),
        Some("100000")
    );
    assert_eq!(pe.value.as_deref(), Some("0"));
    let total: Decimal = tree
        .roots
        .iter()
        .filter_map(|root| root.value.as_deref())
        .map(dec)
        .sum();
    assert_eq!(total, dec("61793"));
    assert_eq!(nevo, tree.roots[0].portfolio_id);
    guard.cleanup().await;
}
