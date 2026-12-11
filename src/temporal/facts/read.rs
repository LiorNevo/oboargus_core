//! Bitemporal fact reads for the normalized model.
//!
//! Scalar facts resolve from `temporal_facts` plus the typed payload table.
//! Market prices resolve from `market_observations` directly. Every read uses
//! the shared latest-`known_at` rule; retracted winners become "no value".

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use sqlx::{AssertSqlSafe, FromRow, PgPool};
use uuid::Uuid;

use crate::domain::id::DomainId;
use crate::temporal::catalog::{StorageKind, fact_type as catalog_fact_type};
use crate::temporal::error::TemporalError;
use crate::temporal::facts::value::FactValue;
use crate::temporal::facts::{FactCoverage, FactPoint, FactSeriesPage, FactSubject};
use crate::temporal::instant::{KnownAt, TemporalWindow, ValidAt};
use crate::temporal::observations::{Observation, observation_range};

#[derive(Debug, FromRow)]
pub(crate) struct FactRow {
    pub id: Uuid,
    pub subject_kind: String,
    pub subject_id: Uuid,
    pub fact_type: String,
    pub valid_at: DateTime<Utc>,
    pub known_at: DateTime<Utc>,
    pub source: String,
    pub retracted: bool,
    pub retraction_reason: Option<String>,
    pub content_hash: String,
}

const FACT_COLUMNS: &str = "id, subject_kind, subject_id, fact_type, valid_at, known_at, \
     source, retracted, retraction_reason, content_hash";

/// Verifies the subject row exists before a read returns an empty result.
async fn ensure_subject_exists(pool: &PgPool, subject: FactSubject) -> Result<(), TemporalError> {
    let table = match subject.kind() {
        crate::temporal::catalog::SubjectKind::Asset => "assets",
        crate::temporal::catalog::SubjectKind::Issuer => "issuers",
        crate::temporal::catalog::SubjectKind::Portfolio => "portfolios",
    };
    let exists: bool = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT EXISTS (SELECT 1 FROM {table} WHERE id = $1)"
    )))
    .bind(subject.id())
    .fetch_one(pool)
    .await?;
    if exists {
        Ok(())
    } else {
        Err(TemporalError::UnknownSubject {
            subject: subject.subject_name().to_string(),
            id: subject.id().to_string(),
        })
    }
}

/// The value in force at `valid_at` under the latest knowledge.
pub async fn fact_at(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
) -> Result<Option<FactPoint>, TemporalError> {
    fact_at_with_source(pool, subject, fact_type, valid_at, None).await
}

/// The value in force at `valid_at`, optionally pinned to one source.
///
/// Without a pin, market prices use the configured source precedence; scalar
/// facts resolve across sources by transaction time.
pub async fn fact_at_with_source(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
    source: Option<&str>,
) -> Result<Option<FactPoint>, TemporalError> {
    ensure_subject_exists(pool, subject).await?;
    let def = catalog_fact_type(fact_type).ok_or_else(|| TemporalError::UnknownFactType {
        fact_type: fact_type.to_string(),
    })?;
    if def.storage_kind == StorageKind::MarketObservation {
        return market_price_at(
            pool,
            subject,
            def.observation_kind,
            def.interval_seconds,
            valid_at,
            None,
            source,
        )
        .await;
    }
    resolve_one(pool, subject, fact_type, valid_at, None, source).await
}

/// The value as believed at `known_at` about `valid_at`.
pub async fn fact_as_known(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
    known_at: KnownAt,
) -> Result<Option<FactPoint>, TemporalError> {
    fact_as_known_with_source(pool, subject, fact_type, valid_at, known_at, None).await
}

/// The value as believed at `known_at`, optionally pinned to one source.
pub async fn fact_as_known_with_source(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
    known_at: KnownAt,
    source: Option<&str>,
) -> Result<Option<FactPoint>, TemporalError> {
    ensure_subject_exists(pool, subject).await?;
    let def = catalog_fact_type(fact_type).ok_or_else(|| TemporalError::UnknownFactType {
        fact_type: fact_type.to_string(),
    })?;
    if def.storage_kind == StorageKind::MarketObservation {
        return market_price_at(
            pool,
            subject,
            def.observation_kind,
            def.interval_seconds,
            valid_at,
            Some(known_at),
            source,
        )
        .await;
    }
    resolve_one(pool, subject, fact_type, valid_at, Some(known_at), source).await
}

/// Every revision of one fact, newest knowledge first.
///
/// Retractions are returned here; this is the only fact read that surfaces
/// them.
pub async fn fact_history(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
) -> Result<Vec<FactPoint>, TemporalError> {
    ensure_subject_exists(pool, subject).await?;
    let def = catalog_fact_type(fact_type).ok_or_else(|| TemporalError::UnknownFactType {
        fact_type: fact_type.to_string(),
    })?;
    if def.storage_kind == StorageKind::MarketObservation {
        return market_price_history(
            pool,
            subject,
            def.observation_kind,
            def.interval_seconds,
            valid_at,
        )
        .await;
    }

    let rows: Vec<FactRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {FACT_COLUMNS} FROM temporal_facts \
         WHERE subject_kind = $1 AND subject_id = $2 AND fact_type = $3 AND valid_at = $4 \
         ORDER BY known_at DESC, id DESC"
    )))
    .bind(subject.kind().as_str())
    .bind(subject.id())
    .bind(fact_type)
    .bind(valid_at.as_datetime())
    .fetch_all(pool)
    .await?;

    let points = rows_to_points(pool, rows, def.storage_kind).await?;
    Ok(points)
}

/// The resolved series over a window, optionally as known at `known_at`.
pub async fn fact_series(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    window: TemporalWindow,
    known_at: Option<KnownAt>,
) -> Result<Vec<FactPoint>, TemporalError> {
    fact_series_with_source(pool, subject, fact_type, window, known_at, None).await
}

/// The resolved series over a window, optionally pinned to one source.
pub async fn fact_series_with_source(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    window: TemporalWindow,
    known_at: Option<KnownAt>,
    source: Option<&str>,
) -> Result<Vec<FactPoint>, TemporalError> {
    let page = fact_series_page_with_source(
        pool, subject, fact_type, window, known_at, None, 20_000, source,
    )
    .await?;
    Ok(page.points)
}

/// A paginated resolved series.
pub async fn fact_series_page(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    window: TemporalWindow,
    known_at: Option<KnownAt>,
    after: Option<ValidAt>,
    limit: u32,
) -> Result<FactSeriesPage, TemporalError> {
    fact_series_page_with_source(
        pool, subject, fact_type, window, known_at, after, limit, None,
    )
    .await
}

/// A paginated resolved series, optionally pinned to one source.
#[allow(clippy::too_many_arguments)]
pub async fn fact_series_page_with_source(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    window: TemporalWindow,
    known_at: Option<KnownAt>,
    after: Option<ValidAt>,
    limit: u32,
    source: Option<&str>,
) -> Result<FactSeriesPage, TemporalError> {
    ensure_subject_exists(pool, subject).await?;
    let def = catalog_fact_type(fact_type).ok_or_else(|| TemporalError::UnknownFactType {
        fact_type: fact_type.to_string(),
    })?;
    if def.storage_kind == StorageKind::MarketObservation {
        return market_price_series_page(
            pool,
            subject,
            def.observation_kind,
            def.interval_seconds,
            window,
            known_at,
            after,
            limit,
            source,
        )
        .await;
    }

    let bounded = limit.clamp(1, 20_000) as i64;
    let fetch = bounded + 1;
    let rows: Vec<FactRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT * FROM ( \
            SELECT DISTINCT ON (valid_at) {FACT_COLUMNS} FROM temporal_facts \
            WHERE subject_kind = $1 AND subject_id = $2 AND fact_type = $3 \
              AND valid_at >= $4 AND valid_at < $5 \
              AND ($6::timestamptz IS NULL OR known_at <= $6) \
              AND ($7::text IS NULL OR source = $7) \
            ORDER BY valid_at, known_at DESC, id DESC \
         ) resolved \
         WHERE NOT retracted \
           AND ($8::timestamptz IS NULL OR valid_at > $8) \
         ORDER BY valid_at ASC \
         LIMIT $9"
    )))
    .bind(subject.kind().as_str())
    .bind(subject.id())
    .bind(fact_type)
    .bind(window.from.as_datetime())
    .bind(window.to.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .bind(source)
    .bind(after.map(|instant| instant.as_datetime()))
    .bind(fetch)
    .fetch_all(pool)
    .await?;

    let has_more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > bounded;
    let rows: Vec<FactRow> = rows.into_iter().take(bounded as usize).collect();
    let points = rows_to_points(pool, rows, def.storage_kind).await?;
    Ok(FactSeriesPage { points, has_more })
}

/// Coverage for every fact type about one subject.
pub async fn fact_coverage(
    pool: &PgPool,
    subject: FactSubject,
) -> Result<Vec<FactCoverage>, TemporalError> {
    ensure_subject_exists(pool, subject).await?;
    let rows: Vec<FactCoverageRow> = sqlx::query_as(
        r#"
        SELECT fact_type,
               MIN(valid_at) AS first_valid_at,
               MAX(valid_at) AS last_valid_at,
               MIN(known_at) AS first_known_at,
               MAX(known_at) AS last_known_at,
               COUNT(*) AS revisions
        FROM temporal_facts
        WHERE subject_kind = $1 AND subject_id = $2
        GROUP BY fact_type
        ORDER BY fact_type
        "#,
    )
    .bind(subject.kind().as_str())
    .bind(subject.id())
    .fetch_all(pool)
    .await?;

    Ok(rows
        .into_iter()
        .map(|row| FactCoverage {
            fact_type: row.fact_type,
            first_valid_at: row.first_valid_at,
            last_valid_at: row.last_valid_at,
            first_known_at: row.first_known_at,
            last_known_at: row.last_known_at,
            revisions: row.revisions,
        })
        .collect())
}

#[derive(Debug, FromRow)]
struct FactCoverageRow {
    fact_type: String,
    first_valid_at: Option<DateTime<Utc>>,
    last_valid_at: Option<DateTime<Utc>>,
    first_known_at: Option<DateTime<Utc>>,
    last_known_at: Option<DateTime<Utc>>,
    revisions: i64,
}

async fn resolve_one(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
    source: Option<&str>,
) -> Result<Option<FactPoint>, TemporalError> {
    let row: Option<FactRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {FACT_COLUMNS} FROM temporal_facts \
         WHERE subject_kind = $1 AND subject_id = $2 AND fact_type = $3 AND valid_at <= $4 \
           AND ($5::timestamptz IS NULL OR known_at <= $5) \
           AND ($6::text IS NULL OR source = $6) \
         ORDER BY valid_at DESC, known_at DESC, id DESC LIMIT 1"
    )))
    .bind(subject.kind().as_str())
    .bind(subject.id())
    .bind(fact_type)
    .bind(valid_at.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .bind(source)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) => {
            let point = row_to_point(pool, row).await?;
            if point.retracted {
                Ok(None)
            } else {
                Ok(Some(point))
            }
        }
        None => Ok(None),
    }
}

fn point_from_row(row: FactRow, value: Option<FactValue>) -> Result<FactPoint, TemporalError> {
    let def = catalog_fact_type(&row.fact_type).ok_or_else(|| TemporalError::UnknownFactType {
        fact_type: row.fact_type.clone(),
    })?;
    let subject = FactSubject::from_parts(&row.subject_kind, row.subject_id)?;

    Ok(FactPoint {
        id: row.id,
        subject,
        fact_type: row.fact_type,
        schema_version: def.schema_version,
        valid_at: ValidAt::new(row.valid_at)?,
        known_at: KnownAt::new(row.known_at)?,
        value,
        source: row.source,
        retracted: row.retracted,
        retraction_reason: row.retraction_reason,
        content_hash: row.content_hash,
    })
}

/// Build points for a batch of rows with one payload query per storage kind.
///
/// A scalar series issues: one subject check, one envelope query, and one
/// payload query — independent of the number of points.
async fn rows_to_points(
    pool: &PgPool,
    rows: Vec<FactRow>,
    storage: StorageKind,
) -> Result<Vec<FactPoint>, TemporalError> {
    let ids: Vec<Uuid> = rows
        .iter()
        .filter(|row| !row.retracted)
        .map(|row| row.id)
        .collect();
    let mut values = load_values(pool, &ids, storage).await?;

    rows.into_iter()
        .map(|row| {
            let value = if row.retracted {
                None
            } else {
                Some(
                    values
                        .remove(&row.id)
                        .ok_or(TemporalError::MissingPayload { fact_id: row.id })?,
                )
            };
            point_from_row(row, value)
        })
        .collect()
}

/// Load every payload for `ids` in one statement.
async fn load_values(
    pool: &PgPool,
    ids: &[Uuid],
    storage: StorageKind,
) -> Result<HashMap<Uuid, FactValue>, TemporalError> {
    let mut values = HashMap::with_capacity(ids.len());
    if ids.is_empty() {
        return Ok(values);
    }
    match storage {
        StorageKind::Text => {
            let rows: Vec<(Uuid, String)> = sqlx::query_as(
                "SELECT fact_id, value FROM fact_text_values WHERE fact_id = ANY($1)",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            values.extend(
                rows.into_iter()
                    .map(|(id, value)| (id, FactValue::Text { value })),
            );
        }
        StorageKind::Decimal => {
            let rows: Vec<(Uuid, rust_decimal::Decimal)> = sqlx::query_as(
                "SELECT fact_id, value FROM fact_decimal_values WHERE fact_id = ANY($1)",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            values.extend(
                rows.into_iter()
                    .map(|(id, value)| (id, FactValue::Decimal { value })),
            );
        }
        StorageKind::Integer => {
            let rows: Vec<(Uuid, i64)> = sqlx::query_as(
                "SELECT fact_id, value FROM fact_integer_values WHERE fact_id = ANY($1)",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            values.extend(
                rows.into_iter()
                    .map(|(id, value)| (id, FactValue::Integer { value })),
            );
        }
        StorageKind::Boolean => {
            let rows: Vec<(Uuid, bool)> = sqlx::query_as(
                "SELECT fact_id, value FROM fact_boolean_values WHERE fact_id = ANY($1)",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            values.extend(
                rows.into_iter()
                    .map(|(id, value)| (id, FactValue::Boolean { value })),
            );
        }
        StorageKind::Date => {
            let rows: Vec<(Uuid, chrono::NaiveDate)> = sqlx::query_as(
                "SELECT fact_id, value FROM fact_date_values WHERE fact_id = ANY($1)",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            values.extend(
                rows.into_iter()
                    .map(|(id, value)| (id, FactValue::Date { value })),
            );
        }
        StorageKind::Timestamp => {
            let rows: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
                "SELECT fact_id, value FROM fact_timestamp_values WHERE fact_id = ANY($1)",
            )
            .bind(ids)
            .fetch_all(pool)
            .await?;
            values.extend(
                rows.into_iter()
                    .map(|(id, value)| (id, FactValue::Timestamp { value })),
            );
        }
        StorageKind::MarketObservation => {
            return Err(TemporalError::InvalidFactValue {
                fact_type: "market_price".to_string(),
                detail: "market observations are not stored in temporal_facts".to_string(),
            });
        }
    }
    Ok(values)
}

async fn row_to_point(pool: &PgPool, row: FactRow) -> Result<FactPoint, TemporalError> {
    let def = catalog_fact_type(&row.fact_type).ok_or_else(|| TemporalError::UnknownFactType {
        fact_type: row.fact_type.clone(),
    })?;
    let value = if row.retracted {
        None
    } else {
        Some(load_value(pool, row.id, def.storage_kind).await?)
    };
    point_from_row(row, value)
}

async fn load_value(
    pool: &PgPool,
    fact_id: Uuid,
    storage: StorageKind,
) -> Result<FactValue, TemporalError> {
    let missing = || TemporalError::MissingPayload { fact_id };
    match storage {
        StorageKind::Text => {
            let value: Option<String> =
                sqlx::query_scalar("SELECT value FROM fact_text_values WHERE fact_id = $1")
                    .bind(fact_id)
                    .fetch_optional(pool)
                    .await?;
            Ok(FactValue::Text {
                value: value.ok_or_else(missing)?,
            })
        }
        StorageKind::Decimal => {
            let value: Option<rust_decimal::Decimal> =
                sqlx::query_scalar("SELECT value FROM fact_decimal_values WHERE fact_id = $1")
                    .bind(fact_id)
                    .fetch_optional(pool)
                    .await?;
            Ok(FactValue::Decimal {
                value: value.ok_or_else(missing)?,
            })
        }
        StorageKind::Integer => {
            let value: Option<i64> =
                sqlx::query_scalar("SELECT value FROM fact_integer_values WHERE fact_id = $1")
                    .bind(fact_id)
                    .fetch_optional(pool)
                    .await?;
            Ok(FactValue::Integer {
                value: value.ok_or_else(missing)?,
            })
        }
        StorageKind::Boolean => {
            let value: Option<bool> =
                sqlx::query_scalar("SELECT value FROM fact_boolean_values WHERE fact_id = $1")
                    .bind(fact_id)
                    .fetch_optional(pool)
                    .await?;
            Ok(FactValue::Boolean {
                value: value.ok_or_else(missing)?,
            })
        }
        StorageKind::Date => {
            let value: Option<chrono::NaiveDate> =
                sqlx::query_scalar("SELECT value FROM fact_date_values WHERE fact_id = $1")
                    .bind(fact_id)
                    .fetch_optional(pool)
                    .await?;
            Ok(FactValue::Date {
                value: value.ok_or_else(missing)?,
            })
        }
        StorageKind::Timestamp => {
            let value: Option<DateTime<Utc>> =
                sqlx::query_scalar("SELECT value FROM fact_timestamp_values WHERE fact_id = $1")
                    .bind(fact_id)
                    .fetch_optional(pool)
                    .await?;
            Ok(FactValue::Timestamp {
                value: value.ok_or_else(missing)?,
            })
        }
        StorageKind::MarketObservation => Err(TemporalError::InvalidFactValue {
            fact_type: "market_price".to_string(),
            detail: "market observations are not stored in temporal_facts".to_string(),
        }),
    }
}

/// Loads one fact point by envelope id.
pub async fn fact_point_by_id(pool: &PgPool, id: Uuid) -> Result<Option<FactPoint>, TemporalError> {
    let row: Option<FactRow> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT {FACT_COLUMNS} FROM temporal_facts WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    match row {
        Some(row) => Ok(Some(row_to_point(pool, row).await?)),
        None => Ok(None),
    }
}

// ---------------------------------------------------------------------------
// Market-price facade over market_observations.
// ---------------------------------------------------------------------------

async fn market_price_at(
    pool: &PgPool,
    subject: FactSubject,
    kind: Option<&str>,
    interval_seconds: Option<i32>,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
    source: Option<&str>,
) -> Result<Option<FactPoint>, TemporalError> {
    let FactSubject::Asset(asset_id) = subject else {
        return Err(TemporalError::InvalidSubject {
            subject: "market_price is only defined for assets".to_string(),
        });
    };
    let kind = kind.unwrap_or("eod");
    let interval = interval_seconds.unwrap_or(0);

    // Precedence when several sources report the same valid instant:
    // configured priority (`data_sources.priority`, lower wins), then source
    // id, then the latest transaction time. A caller-supplied source pin
    // bypasses the policy.
    let row: Option<Observation> = sqlx::query_as(
        r#"
        SELECT o.* FROM market_observations o
        LEFT JOIN data_sources ds ON ds.source_id = o.source
        WHERE o.asset_id = $1 AND o.kind = $2 AND o.interval_seconds = $3
          AND o.valid_at <= $4
          AND ($5::timestamptz IS NULL OR o.known_at <= $5)
          AND ($6::text IS NULL OR o.source = $6)
        ORDER BY o.valid_at DESC,
                 COALESCE(ds.priority, 2147483647) ASC,
                 o.source ASC,
                 o.known_at DESC,
                 o.id DESC
        LIMIT 1
        "#,
    )
    .bind(asset_id.as_uuid())
    .bind(kind)
    .bind(interval)
    .bind(valid_at.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .bind(source)
    .fetch_optional(pool)
    .await?;

    match row {
        Some(row) if !row.retracted => Ok(Some(row.to_fact_point()?)),
        _ => Ok(None),
    }
}

async fn market_price_history(
    pool: &PgPool,
    subject: FactSubject,
    kind: Option<&str>,
    interval_seconds: Option<i32>,
    valid_at: ValidAt,
) -> Result<Vec<FactPoint>, TemporalError> {
    let FactSubject::Asset(asset_id) = subject else {
        return Err(TemporalError::InvalidSubject {
            subject: "market_price is only defined for assets".to_string(),
        });
    };
    let kind = kind.unwrap_or("eod");
    let interval = interval_seconds.unwrap_or(0);

    let rows: Vec<Observation> = sqlx::query_as(
        r#"
        SELECT * FROM market_observations
        WHERE asset_id = $1 AND kind = $2 AND interval_seconds = $3 AND valid_at = $4
        ORDER BY known_at DESC, id DESC
        "#,
    )
    .bind(asset_id.as_uuid())
    .bind(kind)
    .bind(interval)
    .bind(valid_at.as_datetime())
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(|row| row.to_fact_point()).collect()
}

#[allow(clippy::too_many_arguments)]
async fn market_price_series_page(
    pool: &PgPool,
    subject: FactSubject,
    kind: Option<&str>,
    interval_seconds: Option<i32>,
    window: TemporalWindow,
    known_at: Option<KnownAt>,
    after: Option<ValidAt>,
    limit: u32,
    source: Option<&str>,
) -> Result<FactSeriesPage, TemporalError> {
    let FactSubject::Asset(asset_id) = subject else {
        return Err(TemporalError::InvalidSubject {
            subject: "market_price is only defined for assets".to_string(),
        });
    };
    let kind = kind.unwrap_or("eod");
    let interval = interval_seconds.unwrap_or(0);
    let bounded = limit.clamp(1, 20_000) as i64;
    let fetch = bounded + 1;

    // A market-price series must not mix sources or adjustment bases. Pick
    // one scope for the whole page: the highest-priority source with data in
    // the window and the adjustment basis of its latest belief. A source pin
    // narrows the scope to that source.
    let Some((scope_source, scope_adjustment)) =
        market_price_scope(pool, asset_id, kind, interval, window, known_at, source).await?
    else {
        return Ok(FactSeriesPage {
            points: Vec::new(),
            has_more: false,
        });
    };

    let rows: Vec<Observation> = sqlx::query_as(
        r#"
        SELECT * FROM (
            SELECT DISTINCT ON (valid_at) *
            FROM market_observations
            WHERE asset_id = $1 AND kind = $2 AND interval_seconds = $3
              AND valid_at >= $4 AND valid_at < $5
              AND ($6::timestamptz IS NULL OR known_at <= $6)
              AND source = $7 AND adjustment = $8
            ORDER BY valid_at, known_at DESC, id DESC
        ) resolved
        WHERE NOT retracted
          AND ($9::timestamptz IS NULL OR valid_at > $9)
        ORDER BY valid_at ASC
        LIMIT $10
        "#,
    )
    .bind(asset_id.as_uuid())
    .bind(kind)
    .bind(interval)
    .bind(window.from.as_datetime())
    .bind(window.to.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .bind(&scope_source)
    .bind(&scope_adjustment)
    .bind(after.map(|instant| instant.as_datetime()))
    .bind(fetch)
    .fetch_all(pool)
    .await?;

    let has_more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > bounded;
    let rows: Vec<Observation> = rows.into_iter().take(bounded as usize).collect();
    let points = rows
        .into_iter()
        .map(|row| row.to_fact_point())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(FactSeriesPage { points, has_more })
}

/// Selects the single `(source, adjustment)` scope for a market-price series.
///
/// Order: configured priority (`data_sources.priority`, lower wins), then
/// source id, then latest transaction time. Retractions participate in the
/// selection so a primary source's retraction is not silently replaced by a
/// lower-priority source's value.
async fn market_price_scope(
    pool: &PgPool,
    asset_id: crate::domain::id::AssetId,
    kind: &str,
    interval_seconds: i32,
    window: TemporalWindow,
    known_at: Option<KnownAt>,
    source: Option<&str>,
) -> Result<Option<(String, String)>, TemporalError> {
    let row: Option<(String, String)> = sqlx::query_as(
        r#"
        SELECT o.source, o.adjustment
        FROM market_observations o
        LEFT JOIN data_sources ds ON ds.source_id = o.source
        WHERE o.asset_id = $1 AND o.kind = $2 AND o.interval_seconds = $3
          AND o.valid_at >= $4 AND o.valid_at < $5
          AND ($6::timestamptz IS NULL OR o.known_at <= $6)
          AND ($7::text IS NULL OR o.source = $7)
        ORDER BY COALESCE(ds.priority, 2147483647) ASC,
                 o.source ASC,
                 o.known_at DESC,
                 o.id DESC
        LIMIT 1
        "#,
    )
    .bind(asset_id.as_uuid())
    .bind(kind)
    .bind(interval_seconds)
    .bind(window.from.as_datetime())
    .bind(window.to.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .bind(source)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// Observation series for a specific source, used by the observation API.
pub async fn observation_series(
    pool: &PgPool,
    subject: FactSubject,
    source: &str,
    window: TemporalWindow,
    known_at: Option<KnownAt>,
) -> Result<Vec<FactPoint>, TemporalError> {
    ensure_subject_exists(pool, subject).await?;
    let FactSubject::Asset(asset_id) = subject else {
        return Err(TemporalError::InvalidSubject {
            subject: "market observations are only defined for assets".to_string(),
        });
    };
    let rows = observation_range(pool, asset_id, "eod", 0, source, window, known_at).await?;
    rows.into_iter().map(|row| row.to_fact_point()).collect()
}
