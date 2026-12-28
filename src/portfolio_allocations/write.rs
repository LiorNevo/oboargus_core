//! Write an allocation from a mapped `position` record.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use uuid::Uuid;

use crate::imports::error::{ImportError, ImportResult};
use crate::imports::session::ImportRecord;

use super::entity::{REALIZED_OFFSET, SOURCE_TYPE, decimal};

/// Turn one mapped investment-breakdown position into allocation rows.
///
/// Returns true when a new holding was written. Datapoints are idempotent by
/// natural key, so re-committing the same position adds nothing.
pub async fn apply_position(
    tx: &mut PgConnection,
    owner_id: &str,
    portfolio_id: Uuid,
    record: &ImportRecord,
    share: Decimal,
    known_at: DateTime<Utc>,
    source_row: i32,
) -> ImportResult<bool> {
    apply_position_inner(
        tx,
        owner_id,
        None,
        portfolio_id,
        record,
        share,
        known_at,
        source_row,
    )
    .await
}

/// Turn one mapped position into allocation rows with an explicit source.
#[allow(clippy::too_many_arguments)]
pub async fn apply_position_with_source(
    tx: &mut PgConnection,
    owner_id: &str,
    source_portfolio_id: Uuid,
    portfolio_id: Uuid,
    record: &ImportRecord,
    share: Decimal,
    known_at: DateTime<Utc>,
    source_row: i32,
) -> ImportResult<bool> {
    if source_portfolio_id == portfolio_id {
        return Err(ImportError::Validation(
            "allocation source and recipient must differ".to_string(),
        ));
    }
    apply_position_inner(
        tx,
        owner_id,
        Some(source_portfolio_id),
        portfolio_id,
        record,
        share,
        known_at,
        source_row,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn apply_position_inner(
    tx: &mut PgConnection,
    owner_id: &str,
    source_portfolio_id: Option<Uuid>,
    portfolio_id: Uuid,
    record: &ImportRecord,
    share: Decimal,
    known_at: DateTime<Utc>,
    source_row: i32,
) -> ImportResult<bool> {
    if !(Decimal::ZERO..=Decimal::ONE).contains(&share) {
        return Err(ImportError::Validation(format!(
            "allocation share {share} is outside 0..1"
        )));
    }
    if source_portfolio_id.is_some_and(|source_id| source_id == portfolio_id) {
        return Err(ImportError::Validation(
            "allocation source and recipient must differ".to_string(),
        ));
    }
    ensure_owner_portfolio(tx, owner_id, portfolio_id).await?;
    if let Some(source_id) = source_portfolio_id {
        ensure_owner_portfolio(tx, owner_id, source_id).await?;
    }
    let realized_share = if share.is_zero() {
        Decimal::ZERO
    } else {
        share - decimal(REALIZED_OFFSET).unwrap_or(Decimal::ZERO)
    };
    if realized_share < Decimal::ZERO {
        return Err(ImportError::Validation(format!(
            "realized share for {share} would be negative"
        )));
    }
    let payload = &record.payload;
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
    };
    let amount = |key: &str| -> ImportResult<Decimal> {
        decimal(text(key)).map_err(|error| ImportError::Validation(error.to_string()))
    };
    let effective_date = NaiveDate::parse_from_str(text("as_of_date"), "%Y-%m-%d")
        .map_err(|error| ImportError::Validation(format!("invalid as_of_date: {error}")))?;
    let investment_date = NaiveDate::parse_from_str(text("investment_date"), "%Y-%m-%d").ok();
    let household_invested = amount("capital_invested")?;
    let household_value = amount("unrealized_total")?;
    let household_realized = amount("realized_total")?;
    let natural_key = format!("allocation:{SOURCE_TYPE}:{}", record.natural_key);
    let valid_at = effective_date
        .and_hms_opt(0, 0, 0)
        .map(|value| value.and_utc())
        .ok_or_else(|| ImportError::Validation("invalid effective date".to_string()))?;

    let inserted = sqlx::query(
        r#"INSERT INTO allocation_holdings
              (id, owner_id, portfolio_id, source_portfolio_id, source_type, business_unit, fund_code,
               investment_name, investment_date, call_date,
               household_capital_invested, holdings_share, realized_share,
               source_row, natural_key, knowledge_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)
           ON CONFLICT (owner_id, natural_key) DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(portfolio_id)
    .bind(source_portfolio_id)
    .bind(SOURCE_TYPE)
    .bind(text("business_unit"))
    .bind(text("fund_code"))
    .bind(text("investment_name"))
    .bind(investment_date)
    .bind(effective_date)
    .bind(household_invested)
    .bind(share)
    .bind(realized_share)
    .bind(source_row)
    .bind(&natural_key)
    .bind(known_at)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let holding_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM allocation_holdings WHERE owner_id = $1 AND natural_key = $2",
    )
    .bind(owner_id)
    .bind(&natural_key)
    .fetch_one(&mut *tx)
    .await?;

    for (kind, household, used_share, column) in [
        (
            "valuation",
            household_value,
            share,
            Some("unrealized_total"),
        ),
        (
            "realized",
            household_realized,
            realized_share,
            Some("realized_total"),
        ),
    ] {
        write_datapoint(
            tx,
            owner_id,
            holding_id,
            portfolio_id,
            &record.natural_key,
            kind,
            effective_date,
            valid_at,
            known_at,
            household,
            used_share,
            source_row,
            column,
        )
        .await?;
    }
    upsert_allocation_position(
        tx,
        portfolio_id,
        record,
        effective_date,
        valid_at,
        known_at,
        household_value,
        share,
    )
    .await?;
    Ok(inserted > 0)
}

#[allow(clippy::too_many_arguments)]
async fn upsert_allocation_position(
    tx: &mut PgConnection,
    portfolio_id: Uuid,
    record: &ImportRecord,
    effective_date: NaiveDate,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
    household_value: Decimal,
    share: Decimal,
) -> ImportResult<()> {
    let payload = &record.payload;
    let text = |key: &str| {
        payload
            .get(key)
            .and_then(|value| value.as_str())
            .unwrap_or("")
    };
    let fund_code = text("fund_code");
    let investment_name = text("investment_name");
    let display_name = if investment_name.is_empty() {
        format!("{fund_code} position")
    } else {
        investment_name.to_string()
    };
    let asset_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!("obolargus:allocation-position:{portfolio_id}:{fund_code}:{investment_name}")
            .as_bytes(),
    );
    sqlx::query(
        "INSERT INTO assets (id, asset_type, display_name, currency)
         VALUES ($1, 'private_investment', $2, 'USD')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(asset_id)
    .bind(&display_name)
    .execute(&mut *tx)
    .await?;

    let allocated = household_value * share;
    let source = format!("{SOURCE_TYPE}:{}:valuation", record.natural_key);
    let content_hash = hex::encode(Sha256::digest(
        format!("{source}:{effective_date}:{allocated}").as_bytes(),
    ));
    let observation_id = Uuid::new_v5(
        &Uuid::NAMESPACE_URL,
        format!(
            "obolargus:allocation-observation:{asset_id}:{effective_date}:{source}:{allocated}"
        )
        .as_bytes(),
    );
    sqlx::query(
        r#"INSERT INTO market_observations
              (id, asset_id, kind, interval_seconds, valid_at, source, known_at,
               content_hash, close, adjclose, volume, currency, adjustment, retracted)
           VALUES ($1, $2, 'eod', 0, $3, $4, $5, $6, $7, $7, 0, 'USD', 'unadjusted', FALSE)
           ON CONFLICT DO NOTHING"#,
    )
    .bind(observation_id)
    .bind(asset_id)
    .bind(valid_at)
    .bind(&source)
    .bind(known_at)
    .bind(content_hash)
    .bind(allocated)
    .execute(&mut *tx)
    .await?;

    let position_source = format!("{source}:position");
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM position_history
            WHERE portfolio_id = $1 AND asset_id = $2 AND valid_at = $3
              AND source = $4 AND known_at = $5
        )",
    )
    .bind(portfolio_id)
    .bind(asset_id)
    .bind(valid_at)
    .bind(&position_source)
    .bind(known_at)
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        let position_history_id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!(
                "obolargus:allocation-position-history:{portfolio_id}:{asset_id}:{effective_date}:{known_at}"
            )
            .as_bytes(),
        );
        sqlx::query(
            r#"INSERT INTO position_history
                  (id, portfolio_id, asset_id, valid_at, known_at, quantity, source, event_id)
               VALUES ($1, $2, $3, $4, $5, 1, $6, NULL)"#,
        )
        .bind(position_history_id)
        .bind(portfolio_id)
        .bind(asset_id)
        .bind(valid_at)
        .bind(known_at)
        .bind(&position_source)
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO positions (portfolio_id, asset_id, quantity, as_of)
           VALUES ($1, $2, 1, $3)
           ON CONFLICT (portfolio_id, asset_id) DO UPDATE
           SET quantity = EXCLUDED.quantity,
               as_of = GREATEST(positions.as_of, EXCLUDED.as_of)"#,
    )
    .bind(portfolio_id)
    .bind(asset_id)
    .bind(valid_at)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn write_datapoint(
    tx: &mut PgConnection,
    owner_id: &str,
    holding_id: Uuid,
    portfolio_id: Uuid,
    position_key: &str,
    kind: &str,
    effective_date: NaiveDate,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
    household: Decimal,
    share: Decimal,
    source_row: i32,
    column: Option<&str>,
) -> ImportResult<()> {
    let allocated = household * share;
    let natural_key = format!("allocation:{position_key}:{kind}:{effective_date}");
    let source = format!("{SOURCE_TYPE}:{position_key}:{kind}");
    sqlx::query(
        r#"INSERT INTO allocation_datapoints
              (id, owner_id, holding_id, portfolio_id, kind, effective_date,
               valid_at, known_at, household_amount, share, allocated_amount,
               currency, source_type, source_row, source_column, natural_key, source)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 'USD', $12, $13, $14, $15, $16)
           ON CONFLICT (owner_id, natural_key) DO NOTHING"#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(holding_id)
    .bind(portfolio_id)
    .bind(kind)
    .bind(effective_date)
    .bind(valid_at)
    .bind(known_at)
    .bind(household)
    .bind(share)
    .bind(allocated)
    .bind(SOURCE_TYPE)
    .bind(source_row)
    .bind(column)
    .bind(&natural_key)
    .bind(&source)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn ensure_owner_portfolio(
    tx: &mut PgConnection,
    owner_id: &str,
    portfolio_id: Uuid,
) -> ImportResult<()> {
    let has_tree: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM portfolio_tree_nodes WHERE owner_id = $1)")
            .bind(owner_id)
            .fetch_one(&mut *tx)
            .await?;
    let valid: bool = if has_tree {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM portfolio_tree_nodes
             WHERE owner_id = $1 AND portfolio_id = $2)",
        )
        .bind(owner_id)
        .bind(portfolio_id)
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM portfolios
             WHERE id = $1 AND (created_by = $2 OR created_by = 'bx-wealth-primary'))",
        )
        .bind(portfolio_id)
        .bind(owner_id)
        .fetch_one(&mut *tx)
        .await?
    };
    if !valid {
        return Err(ImportError::Validation(
            "allocation portfolio does not exist in the owner tree".to_string(),
        ));
    }
    Ok(())
}
