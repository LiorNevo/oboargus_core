//! Monthly market-observation partition tests (US4).
//!
//! Database-gated through the shared `tx_pool` fixture. Partition tables are
//! created once in the test database and intentionally not dropped; every
//! assertion is idempotent across reruns.

use chrono::NaiveDate;
use obolargus_core::common::{seed_temporal_fixture, temporal_ids, tx_pool};
use obolargus_core::domain::id::{AssetId, DomainId};
use obolargus_core::temporal::observations::{
    NewMarketObservation, append_observation, ensure_market_observation_partitions,
    ensure_month_partition, ensure_month_partitions,
};
use obolargus_core::temporal::{Adjustment, KnownAt, ValidAt};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).expect("date")
}

async fn partition_exists(pool: &PgPool, name: &str) -> bool {
    let found: Option<String> = sqlx::query_scalar("SELECT to_regclass($1)::text")
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("partition lookup");
    found.is_some()
}

fn observation(valid_at: NaiveDate, known_at: NaiveDate) -> NewMarketObservation {
    NewMarketObservation {
        asset_id: AssetId::from_uuid(temporal_ids::ASSET),
        kind: "eod".to_string(),
        interval_seconds: 0,
        valid_at: ValidAt::midnight_utc(valid_at),
        known_at: KnownAt::midnight_utc(known_at),
        source: "partition-test".to_string(),
        open: Some(Decimal::from(100)),
        high: Some(Decimal::from(101)),
        low: Some(Decimal::from(99)),
        close: Some(Decimal::from(100)),
        adjclose: None,
        price: None,
        volume: Some(Decimal::from(1000)),
        currency: "USD".to_string(),
        adjustment: Adjustment::Unadjusted,
        sequence: None,
    }
}

#[tokio::test]
async fn month_partition_is_created_once_and_receives_rows() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    seed_temporal_fixture(&pool).await;

    ensure_month_partition(&pool, 2035, 7)
        .await
        .expect("create partition");
    assert!(partition_exists(&pool, "market_observations_2035_07").await);

    // Rerunning is a no-op, not a duplicate.
    ensure_month_partition(&pool, 2035, 7)
        .await
        .expect("rerun partition creation");
    let partitions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_inherits \
         WHERE inhrelid = to_regclass('market_observations_2035_07')",
    )
    .fetch_one(&pool)
    .await
    .expect("partition count");
    assert_eq!(partitions, 1);

    let row = append_observation(&pool, observation(date(2035, 7, 15), date(2035, 7, 16)))
        .await
        .expect("append observation");
    let table: String = sqlx::query_scalar(
        "SELECT tableoid::regclass::text FROM market_observations WHERE id = $1",
    )
    .bind(row.id)
    .fetch_one(&pool)
    .await
    .expect("table oid");
    assert_eq!(table, "market_observations_2035_07");

    guard.cleanup().await;
}

#[tokio::test]
async fn range_helper_covers_every_month_and_year_rollover() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };

    ensure_month_partitions(&pool, date(2036, 11, 15), date(2037, 2, 2))
        .await
        .expect("create range partitions");
    for name in [
        "market_observations_2036_11",
        "market_observations_2036_12",
        "market_observations_2037_01",
        "market_observations_2037_02",
    ] {
        assert!(partition_exists(&pool, name).await, "missing {name}");
    }
    // The backwards-compatible wrapper behaves the same and is idempotent.
    ensure_market_observation_partitions(&pool, date(2036, 11, 15), date(2037, 2, 2))
        .await
        .expect("rerun range partitions");

    let reversed = ensure_month_partitions(&pool, date(2037, 2, 1), date(2037, 1, 1)).await;
    assert!(reversed.is_err(), "a reversed range must be rejected");

    guard.cleanup().await;
}

#[tokio::test]
async fn rows_already_in_the_default_partition_move_into_a_new_month() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    seed_temporal_fixture(&pool).await;

    // A row written before its month had a partition lands in DEFAULT. A
    // previous run may have left the partition behind, so clear it first.
    sqlx::query("DROP TABLE IF EXISTS market_observations_2042_04")
        .execute(&pool)
        .await
        .expect("reset partition");
    let when = date(2042, 4, 15);
    let row = append_observation(&pool, observation(when, when))
        .await
        .expect("append observation");
    let table: String = sqlx::query_scalar(
        "SELECT tableoid::regclass::text FROM market_observations WHERE id = $1",
    )
    .bind(row.id)
    .fetch_one(&pool)
    .await
    .expect("table oid");
    assert_eq!(table, "market_observations_default");

    ensure_month_partition(&pool, 2042, 4)
        .await
        .expect("create partition over default rows");

    let moved: String = sqlx::query_scalar(
        "SELECT tableoid::regclass::text FROM market_observations WHERE id = $1",
    )
    .bind(row.id)
    .fetch_one(&pool)
    .await
    .expect("moved row");
    assert_eq!(moved, "market_observations_2042_04");

    guard.cleanup().await;
}

#[tokio::test]
async fn a_row_committed_while_creating_the_partition_is_preserved() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };
    seed_temporal_fixture(&pool).await;

    sqlx::query("DROP TABLE IF EXISTS market_observations_2044_04")
        .execute(&pool)
        .await
        .expect("reset partition");

    let id = Uuid::new_v4();
    let valid_at = ValidAt::midnight_utc(date(2044, 4, 15)).as_datetime();
    let known_at = KnownAt::midnight_utc(date(2044, 4, 16)).as_datetime();

    // Keep the insert uncommitted while the partition creator starts. The
    // creator must take the parent lock before copying DEFAULT, otherwise
    // this row is either lost or the partition creation fails.
    let mut insert = pool.begin().await.expect("insert transaction");
    sqlx::query(
        "INSERT INTO market_observations
             (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
              content_hash, close, currency, adjustment)
         VALUES ($1, $2, 'eod', 0, $3, 'partition-race', $4, 'race', 100,
                 'USD', 'unadjusted')",
    )
    .bind(id)
    .bind(temporal_ids::ASSET)
    .bind(valid_at)
    .bind(known_at)
    .execute(&mut *insert)
    .await
    .expect("insert into default");

    let creator_pool = pool.clone();
    let creator = tokio::spawn(async move { ensure_month_partition(&creator_pool, 2044, 4).await });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    insert.commit().await.expect("commit insert");

    creator
        .await
        .expect("join partition creator")
        .expect("create partition over the committed row");

    let table: String = sqlx::query_scalar(
        "SELECT tableoid::regclass::text FROM market_observations WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&pool)
    .await
    .expect("row lookup");
    assert_eq!(table, "market_observations_2044_04");

    guard.cleanup().await;
}

#[tokio::test]
async fn concurrent_creation_across_months_does_not_deadlock() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };

    let attempts = (1..=4).map(|month| {
        let pool = pool.clone();
        async move { ensure_month_partition(&pool, 2043, month).await }
    });
    let results = futures::future::join_all(attempts).await;
    assert!(
        results.iter().all(Result::is_ok),
        "every month must be creatable concurrently: {results:?}"
    );

    guard.cleanup().await;
}

#[tokio::test]
async fn concurrent_creation_serializes_on_the_advisory_lock() {
    let Some((pool, guard)) = tx_pool().await else {
        return;
    };

    let attempts = (0..8).map(|_| {
        let pool = pool.clone();
        async move { ensure_month_partition(&pool, 2038, 3).await }
    });
    let results = futures::future::join_all(attempts).await;
    assert!(
        results.iter().all(Result::is_ok),
        "every concurrent creator must succeed: {results:?}"
    );
    assert!(partition_exists(&pool, "market_observations_2038_03").await);

    let invalid = ensure_month_partition(&pool, 2038, 13).await;
    assert!(invalid.is_err(), "month 13 must be rejected");

    guard.cleanup().await;
}
