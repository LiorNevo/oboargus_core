//! Opt-in performance guard for the real BX Wealth corpus.
//!
//! Run with `BX_WEALTH_TEST_CORPUS="BX Wealth" BX_WEALTH_PERF=1`.
//! The normal suite skips it so coverage runs stay bounded.

use std::path::{Path, PathBuf};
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

fn temporary_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "bx-perf-{name}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

async fn cleanup(pool: &PgPool) {
    sqlx::query(
        "TRUNCATE bx_document_content, bx_document_links, bx_documents,
                  bx_distribution_withholdings, bx_distributions, bx_contributions,
                  bx_capital_calls, bx_valuation_snapshots, bx_investment_details,
                  bx_bx_equity_snapshots, bx_bx_equity_awards,
                  bx_bx_equity_vesting, bx_bx_equity_distributions,
                  bx_tax_line_items, bx_tax_records, bx_reconciliations,
                  bx_commitments, bx_forecasts, bx_exceptions,
                  bx_review_decisions, bx_staged_reconciliations,
                  bx_staged_records, bx_staged_documents, bx_staged_datasets,
                  bx_migration_files, bx_migration_sets, bx_import_run_documents,
                  bx_import_runs, _bx_wealth_seed_migrations CASCADE",
    )
    .execute(pool)
    .await
    .expect("truncate final data");
    sqlx::query(
        "DELETE FROM portfolios WHERE id IN (SELECT portfolio_id FROM bx_wealth_portfolios)",
    )
    .execute(pool)
    .await
    .expect("delete final portfolios");
    sqlx::query(
        "TRUNCATE bx_wealth_portfolios, bx_wealth_assets,
                  bx_approved_datasets, bx_funds CASCADE",
    )
    .execute(pool)
    .await
    .expect("truncate reference data");
}

fn copy_file(source: &Path, root: &Path, name: &str, unique: bool) {
    let target = root.join(name);
    std::fs::copy(source, &target).expect("copy corpus file");
    if unique {
        use std::io::Write as _;
        writeln!(
            std::fs::OpenOptions::new()
                .append(true)
                .open(&target)
                .expect("open copy"),
            "%perf-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        )
        .expect("stamp copy");
    }
}

fn first_corpus_file(root: &Path, needle: &str) -> PathBuf {
    let entries = std::fs::read_dir(root).expect("corpus root");
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.contains(needle) {
            return entry.path();
        }
    }
    panic!("no corpus file matching {needle}");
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
        rerun.as_secs() < 15,
        "unchanged rerun took {}s",
        rerun.as_secs()
    );
}

#[tokio::test]
async fn incremental_generation_and_apply_stay_within_budget() {
    let Some(pool) = pool().await else { return };
    let corpus =
        std::path::PathBuf::from(std::env::var_os("BX_WEALTH_TEST_CORPUS").expect("corpus"));
    let distribution = first_corpus_file(&corpus, "distribution");
    let capital_call = first_corpus_file(&corpus, "capital call");
    let root = temporary_dir("incremental");
    let packages = temporary_dir("packages");
    copy_file(
        &capital_call,
        &root,
        "02-12-26 - Capital Call Due Feb 23, 2026_M21944143.pdf",
        false,
    );
    copy_file(
        &distribution,
        &root,
        "09-01-26 - BREP X - Other - Distribution.pdf",
        true,
    );
    cleanup(&pool).await;
    let owner = format!("bx-perf-incremental-{}", uuid::Uuid::new_v4());

    let started = Instant::now();
    let first = obolargus_core::bx_wealth::import::import_corpus(&pool, &owner, &root)
        .await
        .expect("incremental base import");
    assert!(first.counts.discovered >= 2);
    assert!(
        started.elapsed().as_secs() < 120,
        "incremental base import took {}s",
        started.elapsed().as_secs()
    );

    copy_file(
        &distribution,
        &root,
        "10-01-26 - BREP X - Other - Distribution.pdf",
        true,
    );
    let started = Instant::now();
    let second = obolargus_core::bx_wealth::import::import_corpus(&pool, &owner, &root)
        .await
        .expect("incremental add import");
    assert_ne!(second.dataset_id, first.dataset_id);
    assert!(
        started.elapsed().as_secs() < 120,
        "incremental add import took {}s",
        started.elapsed().as_secs()
    );

    let overrides: Vec<String> = sqlx::query_scalar(
        "SELECT natural_key FROM bx_staged_records
         WHERE dataset_id = $1 AND record_type = 'reconciliation'
           AND payload->>'status' = 'exception'",
    )
    .bind(second.dataset_id)
    .fetch_all(&pool)
    .await
    .expect("reconciliation keys");
    obolargus_core::bx_wealth::staging::approve_dataset_with_overrides(
        &pool,
        second.dataset_id,
        "perf",
        None,
        &overrides,
    )
    .await
    .expect("approve incremental dataset");
    let (identity, recipient) = obolargus_core::bx_wealth::migrations::package::keygen();
    let identity_path = packages.join("identity.agekey");
    std::fs::write(&identity_path, identity).unwrap();

    let started = Instant::now();
    let manifest = obolargus_core::bx_wealth::migrations::generate::generate_package(
        &pool,
        second.dataset_id,
        &packages,
        &recipient,
        "bxw-perf",
    )
    .await
    .expect("generate package");
    assert!(!manifest.documents.is_empty());
    assert!(
        started.elapsed().as_secs() < 120,
        "package generation took {}s",
        started.elapsed().as_secs()
    );

    cleanup(&pool).await;
    let started = Instant::now();
    let applied = obolargus_core::bx_wealth::migrations::runner::apply_package(
        &pool,
        &packages.join("bxw-perf"),
        &identity_path,
    )
    .await
    .expect("apply package");
    assert!(applied.applied > 0);
    assert!(
        started.elapsed().as_secs() < 120,
        "package apply took {}s",
        started.elapsed().as_secs()
    );

    cleanup(&pool).await;
    std::fs::remove_dir_all(root).unwrap();
    std::fs::remove_dir_all(packages).unwrap();
}
