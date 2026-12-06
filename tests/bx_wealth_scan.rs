//! Scan-only BX Wealth import test.

use std::fs;

use sqlx::PgPool;

use obolargus_core::bx_wealth::import::scan_corpus;

async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    Some(pool)
}

#[tokio::test]
async fn scan_only_classifies_without_staging_records() {
    let Some(pool) = pool().await else { return };
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("obolargus-bx-scan-{stamp}"));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("02-25-26 BREP X - Distribution_M21944143.pdf"),
        b"sample",
    )
    .unwrap();
    fs::write(root.join("notes.txt"), b"sample").unwrap();
    let owner = format!("bx-scan-{stamp}");
    let summary = scan_corpus(&pool, &owner, &root).await.unwrap();
    assert_eq!(summary.discovered, 2);
    assert_eq!(summary.classified, 1);
    assert_eq!(summary.unclassified, 1);
    let statuses: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM bx_import_run_documents WHERE run_id = $1 AND status = 'classified'",
    )
    .bind(summary.run_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(statuses, 1);
    let staged: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM bx_staged_records WHERE dataset_id IN
             (SELECT id FROM bx_staged_datasets WHERE owner_id = $1)",
    )
    .bind(&owner)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(staged, 0);
    fs::remove_dir_all(root).unwrap();
}
