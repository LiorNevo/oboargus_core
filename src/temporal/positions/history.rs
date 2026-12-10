//! Append-only position history.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;

use crate::temporal::error::TemporalError;
use crate::temporal::instant::{KnownAt, ValidAt};

/// One resolved position version.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PositionAt {
    /// Portfolio id.
    pub portfolio_id: Uuid,
    /// Asset id.
    pub asset_id: Uuid,
    /// Quantity in force.
    pub quantity: Decimal,
    /// Effective instant.
    pub valid_at: DateTime<Utc>,
    /// Knowledge instant.
    pub known_at: DateTime<Utc>,
    /// Source of the quantity.
    pub source: String,
    /// Causing event, when the version came from the event stream.
    pub event_id: Option<Uuid>,
}

#[allow(clippy::too_many_arguments)]
/// Append one position version.
///
/// Imported snapshots pass `event_id = None`; the same
/// `(portfolio, asset, valid_at, known_at, source)` is idempotent.
pub async fn append_position_version(
    pool: &PgPool,
    portfolio_id: Uuid,
    asset_id: Uuid,
    valid_at: ValidAt,
    known_at: KnownAt,
    quantity: Decimal,
    source: &str,
    event_id: Option<Uuid>,
) -> Result<(), TemporalError> {
    if quantity < Decimal::ZERO {
        return Err(TemporalError::InvalidFactValue {
            fact_type: "position".to_string(),
            detail: "quantity must be non-negative".to_string(),
        });
    }
    if source.trim().is_empty() {
        return Err(TemporalError::invalid_time("position source is empty"));
    }
    sqlx::query(
        r#"
        INSERT INTO position_history
            (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
        ON CONFLICT (portfolio_id, asset_id, valid_at, known_at, source)
            WHERE event_id IS NULL
            DO NOTHING
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(portfolio_id)
    .bind(asset_id)
    .bind(valid_at.as_datetime())
    .bind(known_at.as_datetime())
    .bind(quantity)
    .bind(source)
    .bind(event_id)
    .execute(pool)
    .await?;
    Ok(())
}
