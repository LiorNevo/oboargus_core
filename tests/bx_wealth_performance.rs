//! Opt-in performance guard for the real BX Wealth corpus.
//!
//! Run with `BX_WEALTH_TEST_CORPUS="BX Wealth" BX_WEALTH_PERF=1`.
//! The normal suite skips it so coverage runs stay bounded.

use std::time::Instant;

use sqlx::PgPool;

async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    std::env::var_os("BX_WEALTH_TEST_CORPUS")?;
    std::env::var_os("BX_WEALTH_PERF")?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    Some(pool)
}

#[tokio::test]
async fn full_import_and_unchanged_rerun_stay_within_budget() {
    let Some(pool) = pool().await else { return };
    let corpus =
        std::path::PathBuf::from(std::env::var_os("BX_WEALTH_TEST_CORPUS").expect("corpus"));
    let owner = format!("bx-perf-{}", uuid::Uuid::new_v4());
    let started = Instant::now();
    let first = obolargus_core::bx_wealth::import::import_corpus(&pool, &owner, &corpus)
        .await
        .expect("full import");
    let full = started.elapsed();
    assert_eq!(first.counts.discovered, 319);
    assert!(full.as_secs() < 900, "full import took {}s", full.as_secs());

    let started = Instant::now();
    let second = obolargus_core::bx_wealth::import::import_corpus(&pool, &owner, &corpus)
        .await
        .expect("no-op import");
    let rerun = started.elapsed();
    assert_eq!(second.dataset_id, first.dataset_id);
    assert!(
        rerun.as_secs() < 5,
        "unchanged rerun took {}s",
        rerun.as_secs()
    );
}
