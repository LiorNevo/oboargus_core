//! Retention pruning passes: validation and idempotent empty-database runs.

use sqlx::PgPool;

async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    sqlx::query(
        "TRUNCATE automation_audit_events, automation_runs, morpheus_conversations CASCADE",
    )
    .execute(&pool)
    .await
    .ok()?;
    Some(pool)
}

#[tokio::test]
async fn retention_passes_validate_windows_and_are_idempotent() {
    let Some(pool) = pool().await else { return };
    assert!(
        obolargus_core::automation::runtime::retention::prune(&pool, 0, 90)
            .await
            .is_err()
    );
    assert!(
        obolargus_core::automation::runtime::retention::prune(&pool, 30, 0)
            .await
            .is_err()
    );
    let first = obolargus_core::automation::runtime::retention::prune(&pool, 30, 90)
        .await
        .expect("automation retention");
    assert_eq!(first.runs_deleted, 0);
    assert_eq!(first.audit_events_deleted, 0);
    let second = obolargus_core::automation::runtime::retention::prune(&pool, 30, 90)
        .await
        .expect("automation retention rerun");
    assert_eq!(second, first);

    assert!(
        obolargus_core::morpheus::retention::prune(&pool, 0)
            .await
            .is_err()
    );
    let first = obolargus_core::morpheus::retention::prune(&pool, 30)
        .await
        .expect("morpheus retention");
    assert_eq!(first.conversations_deleted, 0);
    let second = obolargus_core::morpheus::retention::prune(&pool, 30)
        .await
        .expect("morpheus retention rerun");
    assert_eq!(second, first);
}
