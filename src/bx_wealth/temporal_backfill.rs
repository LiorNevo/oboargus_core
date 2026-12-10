//! Project BX statement snapshots into the temporal fact model.
//!
//! The BX tables are the current document projection and provenance. The
//! append-only temporal records are the history used by time-travel reads.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::domain::id::{AssetId, DomainId, PortfolioId};
use crate::temporal::error::TemporalError;
use crate::temporal::facts::{FactInput, FactSubject, FactValue, write_fact_outcome};
use crate::temporal::instant::{KnownAt, ValidAt};
use crate::temporal::positions::append_position_version;

const MARKER: &str = "bx-wealth-temporal-v1";

#[derive(Debug, FromRow)]
struct FundSnapshot {
    portfolio_id: Uuid,
    as_of_date: NaiveDate,
    total_unrealized_value: Decimal,
    total_remaining_invested_capital: Decimal,
    knowledge_at: DateTime<Utc>,
    natural_key: String,
}

#[derive(Debug, FromRow)]
struct EquitySnapshot {
    portfolio_id: Uuid,
    as_of_date: NaiveDate,
    total_awards_settled: Decimal,
    value_per_unit: Decimal,
    knowledge_at: DateTime<Utc>,
    natural_key: String,
}

fn midnight(date: NaiveDate) -> Result<ValidAt, TemporalError> {
    let instant = date
        .and_hms_opt(0, 0, 0)
        .ok_or_else(|| TemporalError::invalid_time(format!("invalid date {date}")))?;
    ValidAt::new(instant.and_utc())
}

fn known(instant: DateTime<Utc>) -> Result<KnownAt, TemporalError> {
    KnownAt::new(instant)
}

async fn write_decimal(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
    known_at: KnownAt,
    source: String,
    value: Decimal,
) -> Result<(), TemporalError> {
    let _ = write_fact_outcome(
        pool,
        FactInput {
            subject,
            fact_type: fact_type.to_string(),
            valid_at,
            known_at,
            source,
            value: FactValue::Decimal { value },
        },
    )
    .await?;
    Ok(())
}

async fn bx_units_asset(pool: &PgPool) -> Result<Option<Uuid>, TemporalError> {
    Ok(sqlx::query_scalar(
        "SELECT asset_id FROM bx_wealth_assets WHERE asset_kind = 'bx_units' LIMIT 1",
    )
    .fetch_optional(pool)
    .await?)
}

/// Project every existing BX valuation/equity snapshot into temporal records.
///
/// Idempotent: the same source, valid instant, and known instant do not create
/// a second fact; the partial unique index makes snapshot positions idempotent.
pub async fn project_bx_temporal(pool: &PgPool) -> Result<usize, TemporalError> {
    let fund_snapshots: Vec<FundSnapshot> = sqlx::query_as(
        r#"
        SELECT portfolio_id, as_of_date, total_unrealized_value,
               total_remaining_invested_capital, knowledge_at, natural_key
        FROM bx_valuation_snapshots
        ORDER BY as_of_date
        "#,
    )
    .fetch_all(pool)
    .await?;
    let equity_snapshots: Vec<EquitySnapshot> = sqlx::query_as(
        r#"
        SELECT portfolio_id, as_of_date, total_awards_settled, value_per_unit,
               knowledge_at, natural_key
        FROM bx_bx_equity_snapshots
        ORDER BY as_of_date
        "#,
    )
    .fetch_all(pool)
    .await?;

    let mut written = 0usize;
    for snapshot in fund_snapshots {
        let subject = FactSubject::Portfolio(PortfolioId::from_uuid(snapshot.portfolio_id));
        let valid_at = midnight(snapshot.as_of_date)?;
        let known_at = known(snapshot.knowledge_at)?;
        write_decimal(
            pool,
            subject,
            "portfolio_value",
            valid_at,
            known_at,
            format!("bx:valuation:{}", snapshot.natural_key),
            snapshot.total_unrealized_value,
        )
        .await?;
        write_decimal(
            pool,
            subject,
            "portfolio_remaining_capital",
            valid_at,
            known_at,
            format!("bx:valuation:{}:remaining", snapshot.natural_key),
            snapshot.total_remaining_invested_capital,
        )
        .await?;
        written += 2;
    }

    if let Some(asset_id) = bx_units_asset(pool).await? {
        for snapshot in equity_snapshots {
            let valid_at = midnight(snapshot.as_of_date)?;
            let known_at = known(snapshot.knowledge_at)?;
            write_decimal(
                pool,
                FactSubject::Asset(AssetId::from_uuid(asset_id)),
                "nav",
                valid_at,
                known_at,
                format!("bx:equity:{}", snapshot.natural_key),
                snapshot.value_per_unit,
            )
            .await?;
            append_position_version(
                pool,
                snapshot.portfolio_id,
                asset_id,
                valid_at,
                known_at,
                snapshot.total_awards_settled,
                &format!("bx:equity:{}", snapshot.natural_key),
                None,
            )
            .await?;
            sqlx::query(
                r#"
                INSERT INTO positions (portfolio_id, asset_id, quantity, as_of)
                VALUES ($1, $2, $3, $4)
                ON CONFLICT (portfolio_id, asset_id) DO UPDATE
                SET quantity = EXCLUDED.quantity,
                    as_of = GREATEST(positions.as_of, EXCLUDED.as_of)
                "#,
            )
            .bind(snapshot.portfolio_id)
            .bind(asset_id)
            .bind(snapshot.total_awards_settled)
            .bind(valid_at.as_datetime())
            .execute(pool)
            .await?;
            written += 2;
        }
    }
    Ok(written)
}

/// Run the one-time existing-data projection when BX snapshots are present.
pub async fn ensure_backfill(pool: &PgPool) -> Result<(), TemporalError> {
    let done: Option<String> =
        sqlx::query_scalar("SELECT name FROM temporal_backfills WHERE name = $1")
            .bind(MARKER)
            .fetch_optional(pool)
            .await?;
    if done.is_some() {
        return Ok(());
    }
    let has_data: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM bx_valuation_snapshots)
             OR EXISTS (SELECT 1 FROM bx_bx_equity_snapshots)",
    )
    .fetch_one(pool)
    .await?;
    if !has_data {
        return Ok(());
    }
    project_bx_temporal(pool).await?;
    sqlx::query("INSERT INTO temporal_backfills (name) VALUES ($1) ON CONFLICT DO NOTHING")
        .bind(MARKER)
        .execute(pool)
        .await?;
    Ok(())
}
