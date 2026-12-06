//! Real-corpus import integration test.
//!
//! Gated on both `TEST_DATABASE_URL` and `BX_WEALTH_TEST_CORPUS`; skips as a
//! passing no-op otherwise. The test truncates the BX Wealth tables, runs the
//! import twice, and proves the 22-node hierarchy, key totals, and no-op rerun.

use sqlx::PgPool;

use obolargus_core::bx_wealth::import::import_corpus;
use obolargus_core::bx_wealth::staging::get_staged_dataset;

async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    std::env::var_os("BX_WEALTH_TEST_CORPUS")?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    sqlx::query(
        "DELETE FROM portfolios WHERE id IN (SELECT portfolio_id FROM bx_wealth_portfolios)",
    )
    .execute(&pool)
    .await
    .ok()?;
    sqlx::query(
        "TRUNCATE bx_document_content, bx_document_links, bx_documents,
                  bx_valuation_snapshots, bx_investment_details,
                  bx_bx_equity_snapshots, bx_bx_equity_awards,
                  bx_bx_equity_vesting, bx_bx_equity_distributions,
                  bx_tax_line_items, bx_tax_records, bx_reconciliations,
                  bx_migration_files, bx_migration_sets,
                  bx_wealth_portfolios, bx_wealth_assets,
                  bx_approved_datasets, bx_funds, bx_staged_reconciliations,
                  bx_review_decisions, bx_exceptions, bx_staged_records,
                  bx_staged_documents, bx_staged_datasets,
                  bx_import_run_documents, bx_import_runs CASCADE",
    )
    .execute(&pool)
    .await
    .ok()?;
    Some(pool)
}

#[tokio::test]
async fn real_corpus_import_builds_twenty_two_nodes_and_is_idempotent() {
    let Some(pool) = pool().await else {
        return;
    };
    let corpus = std::env::var_os("BX_WEALTH_TEST_CORPUS")
        .map(std::path::PathBuf::from)
        .expect("corpus");
    let owner = format!("bx-wealth-test-{}", uuid::Uuid::new_v4());

    let first = import_corpus(&pool, &owner, &corpus)
        .await
        .expect("first import");
    assert_eq!(first.counts.discovered, 319);
    let dataset = get_staged_dataset(&pool, first.dataset_id)
        .await
        .expect("dataset");
    assert_eq!(dataset.record_counts["portfolio_node"], 22);
    assert_eq!(dataset.record_counts["fund"], 15);
    assert!(
        dataset.totals["private_equity_unrealized_value"]
            .as_str()
            .unwrap_or_default()
            .starts_with("280720")
    );
    assert!(
        dataset.totals["capital_call_2026_02_23"]
            .as_str()
            .unwrap_or_default()
            .starts_with("14094.1")
    );

    let second = import_corpus(&pool, &owner, &corpus)
        .await
        .expect("second import");
    assert_eq!(second.dataset_id, first.dataset_id);
    assert_eq!(second.outcome, first.outcome);
    let versions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bx_staged_datasets WHERE owner_id = $1")
            .bind(&owner)
            .fetch_one(&pool)
            .await
            .expect("version count");
    assert_eq!(versions, 1);
}
