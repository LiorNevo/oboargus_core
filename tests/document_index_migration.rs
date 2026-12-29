//! Upgrade migration, lifecycle cleanup, and atomic reindex tests.

#[path = "document_index_common/mod.rs"]
mod common;

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::common::tx_pool;
use obolargus_core::documents::index::reconcile_sources;
use obolargus_core::documents::jobs::enqueue_ingest;
use obolargus_core::documents::migration::{
    ensure_upgrade_migration, latest_run_summary, refresh_runs, reindex, scan_upgrade_migration,
};
use obolargus_core::imports::storage::delete_upload;
use sqlx::PgPool;

#[tokio::test]
async fn upgrade_migration_enqueues_committed_documents_and_resumes_without_duplicates() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let extension: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'vector')")
            .fetch_one(&pool)
            .await
            .expect("vector extension");
    assert!(extension, "migration must install pgvector");
    let embedding_type: String = sqlx::query_scalar(
        "SELECT format_type(a.atttypid, a.atttypmod)
         FROM pg_attribute a JOIN pg_class c ON c.oid = a.attrelid
         WHERE c.relname = 'document_index_embeddings'
           AND a.attname = 'embedding' AND a.attnum > 0 AND NOT a.attisdropped",
    )
    .fetch_one(&pool)
    .await
    .expect("embedding column type");
    assert_eq!(embedding_type, "vector(1536)");
    let (identity, recipient) = package::keygen();
    let rt = common::fake_runtime(&identity, &recipient);
    let (_, file_a) = common::seed_import(
        &pool,
        &recipient,
        "owner-migrate",
        "a.txt",
        "text/plain",
        b"Statement A\nCapital call contribution 100 in 2026.",
        "capital_call",
        Some("FUND A"),
        Some(2026),
        "complete",
    )
    .await;
    let (_, file_b) = common::seed_import(
        &pool,
        &recipient,
        "owner-migrate",
        "b.txt",
        "text/plain",
        b"Statement B\nDistribution payout 200 in 2026.",
        "fund_distribution",
        Some("FUND A"),
        Some(2026),
        "complete",
    )
    .await;
    // A discarded session must not be migrated.
    let (_, discarded) = common::seed_import(
        &pool,
        &recipient,
        "owner-migrate",
        "discarded.txt",
        "text/plain",
        b"Discarded statement",
        "capital_call",
        None,
        None,
        "discarded",
    )
    .await;
    // Approved BX document must also be migrated.
    let bx_doc = common::seed_bx(
        &pool,
        "owner-migrate",
        "bx.txt",
        b"BX statement\nValuation report 300.",
        "fund_financial_statements",
        Some("FUND A"),
    )
    .await;

    let run_id = ensure_upgrade_migration(&pool)
        .await
        .expect("ensure migration")
        .expect("new run");
    let queued = scan_upgrade_migration(&pool, run_id).await.expect("scan");
    assert_eq!(queued, 3);

    // Simulate an interrupted lease on one job; it must be reclaimed.
    sqlx::query(
        "UPDATE document_index_jobs SET status='running', lease_until=NOW() - INTERVAL '5 minutes' WHERE source_id=$1",
    )
    .bind(file_a)
    .execute(&pool)
    .await
    .expect("expire lease");
    common::drain_jobs(&pool, &rt, 50).await;
    refresh_runs(&pool).await.expect("refresh");
    let run = latest_run_summary(&pool)
        .await
        .expect("run")
        .expect("some run");
    assert_eq!(run.status, "completed");
    assert_eq!(run.counts["indexed"].as_i64(), Some(3));

    let indexed: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id='owner-migrate' AND status='indexed'",
    )
    .fetch_one(&pool)
    .await
    .expect("indexed");
    assert_eq!(indexed, 3);
    let discarded_indexed: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_sources WHERE source_id=$1")
            .bind(discarded)
            .fetch_one(&pool)
            .await
            .expect("discarded sources");
    assert_eq!(discarded_indexed, 0);
    let bx_sources: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_sources WHERE source_id=$1")
            .bind(bx_doc)
            .fetch_one(&pool)
            .await
            .expect("bx source");
    assert_eq!(bx_sources, 1);

    // Restart: completed run is not enqueued again.
    assert!(
        ensure_upgrade_migration(&pool)
            .await
            .expect("ensure again")
            .is_none()
    );

    // Reindex single source replaces chunks atomically with no duplicates.
    let chunks_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_chunks WHERE document_id=(SELECT document_id FROM document_index_sources WHERE source_id=$1)",
    )
    .bind(file_b)
    .fetch_one(&pool)
    .await
    .expect("chunks before");
    let (_, requeued, _) = reindex(
        &pool,
        "owner-migrate",
        Some("import_file"),
        Some(file_b),
        false,
        false,
    )
    .await
    .expect("reindex");
    assert_eq!(requeued, 1);
    common::drain_jobs(&pool, &rt, 10).await;
    let chunks_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_chunks WHERE document_id=(SELECT document_id FROM document_index_sources WHERE source_id=$1)",
    )
    .bind(file_b)
    .fetch_one(&pool)
    .await
    .expect("chunks after");
    assert_eq!(chunks_before, chunks_after);
}

#[tokio::test]
async fn delete_exclude_and_reconciliation_remove_index_visibility() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let (identity, recipient) = package::keygen();
    let rt = common::fake_runtime(&identity, &recipient);
    let (_, file) = common::seed_import(
        &pool,
        &recipient,
        "owner-life",
        "life.txt",
        "text/plain",
        b"Statement\nUnique lifecycle phrase 555.",
        "fund_distribution",
        Some("FUND L"),
        Some(2026),
        "complete",
    )
    .await;
    enqueue_ingest(&pool, "owner-life", "import_file", file)
        .await
        .expect("enqueue");
    common::drain_jobs(&pool, &rt, 10).await;
    let docs_before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id='owner-life'",
    )
    .fetch_one(&pool)
    .await
    .expect("docs before");
    assert_eq!(docs_before, 1);

    delete_upload(&pool, "owner-life", file)
        .await
        .expect("delete upload");
    let sources_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_sources WHERE owner_id='owner-life'",
    )
    .fetch_one(&pool)
    .await
    .expect("sources after");
    let docs_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id='owner-life'",
    )
    .fetch_one(&pool)
    .await
    .expect("docs after");
    assert_eq!(sources_after, 0);
    assert_eq!(docs_after, 0);

    // Excluded document source is removed by reconciliation.
    let (_, file2) = common::seed_import(
        &pool,
        &recipient,
        "owner-life",
        "life2.txt",
        "text/plain",
        b"Statement\nExcluded lifecycle phrase 666.",
        "fund_distribution",
        Some("FUND L"),
        Some(2026),
        "complete",
    )
    .await;
    enqueue_ingest(&pool, "owner-life", "import_file", file2)
        .await
        .expect("enqueue2");
    common::drain_jobs(&pool, &rt, 10).await;
    sqlx::query("UPDATE import_documents SET status='excluded' WHERE file_id=$1")
        .bind(file2)
        .execute(&pool)
        .await
        .expect("exclude");
    let removed = reconcile_sources(&pool).await.expect("reconcile");
    assert!(removed >= 1);
    let docs_after_exclude: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id='owner-life'",
    )
    .fetch_one(&pool)
    .await
    .expect("docs after exclude");
    assert_eq!(docs_after_exclude, 0);
}

async fn _unused(_pool: &PgPool) {}
