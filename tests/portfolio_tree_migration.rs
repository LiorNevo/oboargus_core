//! Legacy BX/Nadav portfolio adoption, link backfill, and value parity.

use std::str::FromStr;

use chrono::Utc;
use obolargus_core::bx_wealth::id::BX_WEALTH_OWNER_SENTINEL;
use obolargus_core::common::tx_pool;
use obolargus_core::domain::id::{DomainId, PortfolioId};
use obolargus_core::portfolio_tree::{
    ensure_portfolio_tree, parse_valid, resolve_portfolio_at, resolve_tree_at,
};
use obolargus_core::temporal::positions::portfolio_value_at;
use obolargus_core::temporal::{FactInput, FactSubject, FactValue, KnownAt, write_fact};
use rust_decimal::Decimal;
use uuid::Uuid;

fn dec(raw: &str) -> Decimal {
    Decimal::from_str(raw).expect("decimal")
}

fn known(raw: &str) -> KnownAt {
    KnownAt::new(raw.parse().expect("instant")).expect("known")
}

fn find_id(node: &obolargus_core::portfolio_tree::PortfolioNode, name: &str) -> Option<Uuid> {
    if node.name == name {
        return Some(node.portfolio_id);
    }
    node.children.iter().find_map(|child| find_id(child, name))
}

#[tokio::test]
async fn adopts_legacy_bx_and_nadav_without_losing_ids_values_or_links() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    let owner = "owner-tree-migration";
    let dataset = Uuid::new_v4();
    let fund_uuid = Uuid::new_v4();
    let bx_root = Uuid::new_v4();
    let fund_portfolio = Uuid::new_v4();
    let nadav_id = Uuid::new_v4();
    let pe_id = Uuid::new_v4();
    let account_id = Uuid::new_v4();
    let doc_id = Uuid::new_v4();
    let tax_id = Uuid::new_v4();

    sqlx::query(
        "INSERT INTO bx_approved_datasets
             (id, owner_id, version, corpus_fingerprint, approved_at, approved_by)
         VALUES ($1, $2, 1, 'migration-fixture', '2026-11-01T00:00:00Z', 'test')",
    )
    .bind(dataset)
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .execute(&pool)
    .await
    .expect("dataset");
    sqlx::query(
        "INSERT INTO bx_funds (id, owner_id, short_code, legal_name, strategy)
         VALUES ($1, $2, 'BREP X', 'Blackstone Real Estate Partners X', 'real_estate')",
    )
    .bind(fund_uuid)
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .execute(&pool)
    .await
    .expect("fund");
    for (id, name, parent) in [
        (bx_root, "Legacy BX Root", None),
        (fund_portfolio, "BREP X", Some(bx_root)),
    ] {
        sqlx::query(
            "INSERT INTO portfolios (id, name, purpose, created_by, parent_id)
             VALUES ($1, $2, $2, 'legacy-bx', $3)",
        )
        .bind(id)
        .bind(name)
        .bind(parent)
        .execute(&pool)
        .await
        .expect("bx portfolio");
    }
    sqlx::query(
        "INSERT INTO bx_wealth_portfolios (portfolio_id, owner_id, node_kind)
         VALUES ($1, $2, 'root')",
    )
    .bind(bx_root)
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .execute(&pool)
    .await
    .expect("bx root row");
    sqlx::query(
        "INSERT INTO bx_wealth_portfolios
             (portfolio_id, owner_id, node_kind, strategy, fund_id)
         VALUES ($1, $2, 'fund', 'real_estate', $3)",
    )
    .bind(fund_portfolio)
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .bind(fund_uuid)
    .execute(&pool)
    .await
    .expect("bx fund row");
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by)
         VALUES ($1, 'Nadav', 'allocation', $2), ($3, 'Other Account', 'account', $2)",
    )
    .bind(nadav_id)
    .bind(owner)
    .bind(account_id)
    .execute(&pool)
    .await
    .expect("nadav/account portfolios");
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by, parent_id)
         VALUES ($1, 'Private Equity', 'allocation', $2, $3)",
    )
    .bind(pe_id)
    .bind(owner)
    .bind(nadav_id)
    .execute(&pool)
    .await
    .expect("pe portfolio");
    sqlx::query(
        "INSERT INTO portfolio_allocations
             (portfolio_id, owner_id, beneficiary, kind, parent_portfolio_id,
              source_type, natural_key, knowledge_at)
         VALUES ($1, $2, 'Nadav', 'person', NULL, 'investment_breakdown',
                 'nadav:person:Nadav', NOW()),
                ($3, $2, 'Nadav', 'sub_portfolio', $1, 'investment_breakdown',
                 'nadav:sub:Private Equity', NOW())",
    )
    .bind(nadav_id)
    .bind(owner)
    .bind(pe_id)
    .execute(&pool)
    .await
    .expect("legacy allocations");
    write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Portfolio(PortfolioId::from_uuid(fund_portfolio)),
            fact_type: "portfolio_value".to_string(),
            valid_at: parse_valid(Some("2026-08-15")).expect("valid"),
            known_at: known("2026-08-16T00:00:00Z"),
            source: "bx:valuation:legacy".to_string(),
            value: FactValue::Decimal {
                value: dec("65700.25"),
            },
        },
    )
    .await
    .expect("legacy value");
    let fund_asset = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'stock', 'BREP X position', 'USD')",
    )
    .bind(fund_asset)
    .execute(&pool)
    .await
    .expect("fund asset");
    sqlx::query(
        "INSERT INTO position_history
             (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
         VALUES ($1, $2, $3, '2026-08-15T00:00:00Z', '2026-08-16T00:00:00Z',
                 1, 'test:position', NULL)",
    )
    .bind(Uuid::new_v4())
    .bind(fund_portfolio)
    .bind(fund_asset)
    .execute(&pool)
    .await
    .expect("fund position");
    write_fact(
        &pool,
        FactInput {
            subject: FactSubject::Asset(obolargus_core::domain::id::AssetId::from_uuid(fund_asset)),
            fact_type: "nav".to_string(),
            valid_at: parse_valid(Some("2026-08-15")).expect("valid"),
            known_at: known("2026-08-16T00:00:00Z"),
            source: "test:nav".to_string(),
            value: FactValue::Decimal {
                value: dec("65700.25"),
            },
        },
    )
    .await
    .expect("fund nav");
    let pre_value = portfolio_value_at(
        &pool,
        fund_portfolio,
        parse_valid(Some("2026-08-15")).expect("valid"),
        None,
    )
    .await
    .expect("pre value query")
    .expect("pre value")
    .0;
    assert_eq!(pre_value, dec("65700.25"));
    sqlx::query(
        "INSERT INTO allocation_holdings
             (id, owner_id, portfolio_id, source_type, business_unit, fund_code,
              investment_name, investment_date, call_date, household_capital_invested,
              holdings_share, realized_share, source_row, natural_key, knowledge_at)
         VALUES ($1, $2, $3, 'investment_breakdown', 'Private Equity', 'BREP X',
                 'Legacy Holding', '2024-01-15', '2026-08-15', 1000, 0.7, 0.5, 4,
                 'legacy:holding:1', '2026-08-16T00:00:00Z')",
    )
    .bind(Uuid::new_v4())
    .bind(owner)
    .bind(pe_id)
    .execute(&pool)
    .await
    .expect("legacy allocation holding");
    sqlx::query(
        "INSERT INTO bx_documents
             (id, owner_id, dataset_id, document_key, report_key, original_filename,
              canonical_filename, original_relative_path, organized_relative_path,
              sha256, size_bytes, mime_type, document_family, document_date,
              fund_id, page_count)
         VALUES ($1, $2, $3, 'doc', 'report', 'doc.pdf', 'doc.pdf', 'doc.pdf',
                 'doc.pdf', 'sha', 10, 'application/pdf', 'capital_call',
                 '2026-08-15', $4, 1)",
    )
    .bind(doc_id)
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .bind(dataset)
    .bind(fund_uuid)
    .execute(&pool)
    .await
    .expect("legacy document");
    sqlx::query(
        "INSERT INTO bx_tax_records
             (id, dataset_id, owner_id, tax_year, fund_id, document_type,
              jurisdiction, form_type, key_totals, source_document_id,
              source_page, natural_key)
         VALUES ($1, $2, $3, 2025, $4, 'schedule_k1', 'federal', 'K-1',
                 '{}', $5, 1, 'legacy:tax:1')",
    )
    .bind(tax_id)
    .bind(dataset)
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .bind(fund_uuid)
    .bind(doc_id)
    .execute(&pool)
    .await
    .expect("legacy tax");

    let roots = ensure_portfolio_tree(&pool, owner, true, Utc::now())
        .await
        .expect("bootstrap");
    assert_eq!(roots.nadav.as_uuid(), nadav_id);
    let tree = resolve_tree_at(&pool, owner, parse_valid(Some("2026-08-15")).unwrap(), None)
        .await
        .expect("tree");
    let names: Vec<&str> = tree.roots.iter().map(|root| root.name.as_str()).collect();
    assert_eq!(names, vec!["Nevo Family", "Ariela", "Nadav"]);
    let nevo = &tree.roots[0];
    let bx_wealth = nevo
        .children
        .iter()
        .find(|child| child.name == "BX Wealth")
        .expect("adopted starter");
    assert_eq!(bx_wealth.portfolio_id, bx_root);
    assert_eq!(find_id(bx_wealth, "BREP X"), Some(fund_portfolio));
    let nadav = &tree.roots[2];
    assert_eq!(nadav.portfolio_id, nadav_id);
    assert_eq!(find_id(nadav, "Private Equity"), Some(pe_id));
    assert_eq!(find_id(nevo, "Other Account"), Some(account_id));

    let detail = resolve_portfolio_at(
        &pool,
        owner,
        fund_portfolio,
        parse_valid(Some("2026-08-15")).unwrap(),
        None,
    )
    .await
    .expect("fund detail");
    assert_eq!(detail.portfolio.portfolio_id, fund_portfolio);
    let post_value = Decimal::from_str(detail.portfolio.value.as_deref().unwrap()).expect("value");
    assert!((post_value - pre_value).abs() <= dec("0.01"));
    assert_eq!(post_value, dec("65700.25"));
    assert_eq!(
        detail
            .portfolio
            .path
            .iter()
            .map(|s| s.name.as_str())
            .collect::<Vec<_>>(),
        vec!["Nevo Family", "BX Wealth", "BREP X"]
    );

    let source: Option<Uuid> = sqlx::query_scalar(
        "SELECT source_portfolio_id FROM allocation_holdings WHERE owner_id = $1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("holding source");
    assert_eq!(source, Some(fund_portfolio));
    let doc_portfolio: Option<Uuid> =
        sqlx::query_scalar("SELECT portfolio_id FROM bx_documents WHERE id = $1")
            .bind(doc_id)
            .fetch_one(&pool)
            .await
            .expect("doc link");
    assert_eq!(doc_portfolio, Some(fund_portfolio));
    let tax_portfolio: Option<Uuid> =
        sqlx::query_scalar("SELECT portfolio_id FROM bx_tax_records WHERE id = $1")
            .bind(tax_id)
            .fetch_one(&pool)
            .await
            .expect("tax link");
    assert_eq!(tax_portfolio, Some(fund_portfolio));

    let orphan_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM portfolios p
         LEFT JOIN portfolio_tree_nodes t ON t.portfolio_id = p.id
         WHERE t.portfolio_id IS NULL
           AND p.created_by IN ($1, $2)",
    )
    .bind(owner)
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .fetch_one(&pool)
    .await
    .expect("orphans");
    assert_eq!(orphan_count, 0);
    let before_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT portfolio_id FROM portfolio_tree_nodes WHERE owner_id = $1 ORDER BY portfolio_id",
    )
    .bind(owner)
    .fetch_all(&pool)
    .await
    .expect("tree ids");
    let roots_again = ensure_portfolio_tree(&pool, owner, true, Utc::now())
        .await
        .expect("repeat bootstrap");
    assert_eq!(roots_again.nadav.as_uuid(), nadav_id);
    let after_ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT portfolio_id FROM portfolio_tree_nodes WHERE owner_id = $1 ORDER BY portfolio_id",
    )
    .bind(owner)
    .fetch_all(&pool)
    .await
    .expect("tree ids");
    assert_eq!(before_ids, after_ids);
    let bx_wealth_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM portfolio_tree_nodes
         WHERE owner_id = $1 AND starter_key = 'bx_wealth'",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("bx count");
    assert_eq!(bx_wealth_count, 1);
    guard.cleanup().await;
}
