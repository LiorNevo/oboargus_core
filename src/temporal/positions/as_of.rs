//! As-of position and valuation reads.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::domain::id::{DomainId, PortfolioId};
use crate::temporal::error::TemporalError;
use crate::temporal::facts::read::{fact_as_known, fact_at};
use crate::temporal::facts::{FactSubject, FactValue};
use crate::temporal::instant::{KnownAt, ValidAt};
use crate::temporal::positions::history::PositionAt;

/// Completeness of a portfolio total.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coverage {
    /// Every included component has a value.
    Complete,
    /// One or more included components are unpriced.
    Partial,
    /// No component has a value.
    None,
}

impl Coverage {
    /// Wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::None => "none",
        }
    }
}

/// The winning price datapoint for an asset.
#[derive(Debug, Clone)]
pub struct AssetPrice {
    /// Price value.
    pub price: Decimal,
    /// `market_price` or `nav`.
    pub source_kind: String,
    /// Reporting source.
    pub source: String,
    /// Adjustment basis (`adjusted`, `unadjusted`, or `none`).
    pub adjustment: String,
    /// Effective instant.
    pub valid_at: DateTime<Utc>,
    /// Knowledge instant.
    pub known_at: DateTime<Utc>,
}

/// One priced component of a position-derived valuation.
#[derive(Debug, Clone)]
pub struct ValuationComponent {
    /// Asset id.
    pub asset_id: Uuid,
    /// Quantity.
    pub quantity: Decimal,
    /// Effective date of the quantity.
    pub quantity_as_of: NaiveDate,
    /// Price used.
    pub price: Decimal,
    /// Price source kind (`market_price` or `nav`).
    pub price_source: String,
    /// Actual reporting source id.
    pub price_source_id: String,
    /// Adjustment basis of the price.
    pub price_adjustment: String,
    /// Effective date of the price.
    pub price_as_of: NaiveDate,
    /// Knowledge instant of the price.
    pub price_known_at: DateTime<Utc>,
    /// Quantity multiplied by price.
    pub value: Decimal,
}

/// A resolved portfolio value.
#[derive(Debug, Clone)]
pub struct ResolvedPortfolio {
    /// Portfolio id.
    pub portfolio_id: Uuid,
    /// Name.
    pub name: String,
    /// Parent portfolio.
    pub parent_id: Option<Uuid>,
    /// Node kind.
    pub node_kind: String,
    /// Strategy.
    pub strategy: Option<String>,
    /// Fund code.
    pub fund_code: Option<String>,
    /// Status.
    pub status: String,
    /// Value in force, or `None` when unpriced.
    pub value: Option<Decimal>,
    /// Value source.
    pub value_source: Option<String>,
    /// Effective instant of the winning value.
    pub value_as_of: Option<DateTime<Utc>>,
    /// Knowledge instant of the winning value.
    pub known_at: Option<DateTime<Utc>>,
    /// Remaining invested capital, when reported.
    pub remaining_capital: Option<Decimal>,
    /// Coverage.
    pub coverage: Coverage,
    /// Unvalued direct children.
    pub unpriced_children: Vec<Uuid>,
    /// Display names parallel to `unpriced_children`.
    pub unpriced_names: Vec<String>,
    /// Position components.
    pub components: Vec<ValuationComponent>,
    /// Children.
    pub children: Vec<ResolvedPortfolio>,
}

#[derive(Debug, Clone, FromRow)]
struct PositionRow {
    portfolio_id: Uuid,
    asset_id: Uuid,
    quantity: Decimal,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
    source: String,
    event_id: Option<Uuid>,
}

impl From<PositionRow> for PositionAt {
    fn from(row: PositionRow) -> Self {
        Self {
            portfolio_id: row.portfolio_id,
            asset_id: row.asset_id,
            quantity: row.quantity,
            valid_at: row.valid_at,
            known_at: row.known_at,
            source: row.source,
            event_id: row.event_id,
        }
    }
}

#[derive(Debug, Clone, FromRow)]
struct PriceRow {
    price: Decimal,
    source_kind: String,
    source: String,
    adjustment: String,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
}

/// Latest position version for one asset.
pub async fn position_at(
    pool: &PgPool,
    portfolio_id: Uuid,
    asset_id: Uuid,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Option<PositionAt>, TemporalError> {
    let row: Option<PositionRow> = sqlx::query_as(
        r#"
        SELECT portfolio_id, asset_id, quantity, valid_at, known_at, source, event_id
        FROM position_history
        WHERE portfolio_id = $1 AND asset_id = $2 AND valid_at <= $3
          AND ($4::timestamptz IS NULL OR known_at <= $4)
        ORDER BY valid_at DESC, known_at DESC, id DESC
        LIMIT 1
        "#,
    )
    .bind(portfolio_id)
    .bind(asset_id)
    .bind(valid_at.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .fetch_optional(pool)
    .await?;
    Ok(row.map(PositionAt::from))
}

/// All latest position versions in a portfolio.
pub async fn positions_at(
    pool: &PgPool,
    portfolio_id: Uuid,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Vec<PositionAt>, TemporalError> {
    let rows: Vec<PositionRow> = sqlx::query_as(
        r#"
        SELECT DISTINCT ON (asset_id)
               portfolio_id, asset_id, quantity, valid_at, known_at, source, event_id
        FROM position_history
        WHERE portfolio_id = $1 AND valid_at <= $2
          AND ($3::timestamptz IS NULL OR known_at <= $3)
        ORDER BY asset_id, valid_at DESC, known_at DESC, id DESC
        "#,
    )
    .bind(portfolio_id)
    .bind(valid_at.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(PositionAt::from).collect())
}

/// Latest price from the union of `nav` facts and `market_price` observations.
pub async fn asset_price_at(
    pool: &PgPool,
    asset_id: Uuid,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Option<AssetPrice>, TemporalError> {
    let row: Option<PriceRow> = sqlx::query_as(
        r#"
        SELECT p.price, p.source_kind, p.source, p.adjustment, p.valid_at, p.known_at
        FROM (
            SELECT v.value AS price, 'nav' AS source_kind, f.source,
                   'none' AS adjustment, f.valid_at, f.known_at, f.id
            FROM temporal_facts f
            JOIN fact_decimal_values v ON v.fact_id = f.id
            WHERE f.subject_kind = 'asset' AND f.subject_id = $1
              AND f.fact_type = 'nav' AND NOT f.retracted
              AND f.valid_at <= $2
              AND ($3::timestamptz IS NULL OR f.known_at <= $3)
            UNION ALL
            SELECT COALESCE(o.close, o.price) AS price, 'market_price' AS source_kind,
                   o.source, o.adjustment, o.valid_at, o.known_at, o.id
            FROM market_observations o
            WHERE o.asset_id = $1 AND o.kind = 'eod' AND o.interval_seconds = 0
              AND NOT o.retracted AND COALESCE(o.close, o.price) IS NOT NULL
              AND o.valid_at <= $2
              AND ($3::timestamptz IS NULL OR o.known_at <= $3)
        ) p
        LEFT JOIN data_sources ds ON ds.source_id = p.source
        ORDER BY p.valid_at DESC,
                 CASE p.source_kind WHEN 'market_price' THEN 0 ELSE 1 END,
                 COALESCE(ds.priority, 2147483647) ASC,
                 p.source ASC,
                 p.known_at DESC,
                 p.id DESC
        LIMIT 1
        "#,
    )
    .bind(asset_id)
    .bind(valid_at.as_datetime())
    .bind(known_at.map(|instant| instant.as_datetime()))
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| AssetPrice {
        price: row.price,
        source_kind: row.source_kind,
        source: row.source,
        adjustment: row.adjustment,
        valid_at: row.valid_at,
        known_at: row.known_at,
    }))
}

async fn decimal_fact(
    pool: &PgPool,
    subject: FactSubject,
    fact_type: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Option<(Decimal, DateTime<Utc>, DateTime<Utc>, String)>, TemporalError> {
    let point = match known_at {
        Some(known_at) => fact_as_known(pool, subject, fact_type, valid_at, known_at).await?,
        None => fact_at(pool, subject, fact_type, valid_at).await?,
    };
    let Some(point) = point else {
        return Ok(None);
    };
    let Some(FactValue::Decimal { value }) = point.value else {
        return Ok(None);
    };
    Ok(Some((
        value,
        point.valid_at.as_datetime(),
        point.known_at.as_datetime(),
        point.source,
    )))
}

/// Latest direct statement value for a portfolio.
pub async fn portfolio_value_at(
    pool: &PgPool,
    portfolio_id: Uuid,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Option<(Decimal, DateTime<Utc>, DateTime<Utc>, String)>, TemporalError> {
    decimal_fact(
        pool,
        FactSubject::Portfolio(PortfolioId::from_uuid(portfolio_id)),
        "portfolio_value",
        valid_at,
        known_at,
    )
    .await
}

/// Latest reported remaining capital for a portfolio.
pub async fn portfolio_remaining_capital_at(
    pool: &PgPool,
    portfolio_id: Uuid,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Option<Decimal>, TemporalError> {
    Ok(decimal_fact(
        pool,
        FactSubject::Portfolio(PortfolioId::from_uuid(portfolio_id)),
        "portfolio_remaining_capital",
        valid_at,
        known_at,
    )
    .await?
    .map(|(value, _, _, _)| value))
}

#[allow(clippy::too_many_arguments)]
/// Resolve a portfolio's value at an instant.
pub async fn resolved_portfolio_at(
    pool: &PgPool,
    portfolio_id: Uuid,
    name: String,
    parent_id: Option<Uuid>,
    node_kind: String,
    strategy: Option<String>,
    fund_code: Option<String>,
    status: String,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Option<ResolvedPortfolio>, TemporalError> {
    let mut node = ResolvedPortfolio {
        portfolio_id,
        name,
        parent_id,
        node_kind,
        strategy,
        fund_code,
        status,
        value: None,
        value_source: None,
        value_as_of: None,
        known_at: None,
        remaining_capital: None,
        coverage: Coverage::None,
        unpriced_children: Vec::new(),
        unpriced_names: Vec::new(),
        components: Vec::new(),
        children: Vec::new(),
    };

    if let Some((value, value_at, known, source)) =
        portfolio_value_at(pool, portfolio_id, valid_at, known_at).await?
    {
        node.value = Some(value);
        node.value_source = Some(if source.contains("bx:valuation") {
            "valuation".to_string()
        } else {
            source
        });
        node.value_as_of = Some(value_at);
        node.known_at = Some(known);
        node.remaining_capital =
            portfolio_remaining_capital_at(pool, portfolio_id, valid_at, known_at).await?;
        node.coverage = Coverage::Complete;
        return Ok(Some(node));
    }

    let positions = positions_at(pool, portfolio_id, valid_at, known_at).await?;
    if positions.is_empty() {
        return Ok(Some(node));
    }
    for position in positions {
        match asset_price_at(pool, position.asset_id, valid_at, known_at).await? {
            Some(price) => {
                let value = position.quantity * price.price;
                node.components.push(ValuationComponent {
                    asset_id: position.asset_id,
                    quantity: position.quantity,
                    quantity_as_of: position.valid_at.date_naive(),
                    price: price.price,
                    price_source: price.source_kind.clone(),
                    price_source_id: price.source.clone(),
                    price_adjustment: price.adjustment.clone(),
                    price_as_of: price.valid_at.date_naive(),
                    price_known_at: price.known_at,
                    value,
                });
            }
            None => {
                node.unpriced_children.push(position.asset_id);
                node.unpriced_names.push(
                    sqlx::query_scalar("SELECT display_name FROM assets WHERE id = $1")
                        .bind(position.asset_id)
                        .fetch_optional(pool)
                        .await?
                        .unwrap_or_else(|| position.asset_id.to_string()),
                );
            }
        }
    }
    if node.components.is_empty() {
        node.coverage = Coverage::None;
        return Ok(Some(node));
    }
    let total: Decimal = node
        .components
        .iter()
        .map(|component| component.value)
        .sum();
    node.value = Some(total);
    node.coverage = if node.unpriced_children.is_empty() {
        Coverage::Complete
    } else {
        Coverage::Partial
    };
    node.value_source = Some(if node.components.len() == 1 {
        node.components[0].price_source.clone()
    } else {
        "position".to_string()
    });
    node.value_as_of = node
        .components
        .iter()
        .map(|component| {
            component
                .price_as_of
                .and_hms_opt(0, 0, 0)
                .map(|value| value.and_utc())
        })
        .max()
        .flatten();
    node.known_at = node
        .components
        .iter()
        .map(|component| component.price_known_at)
        .max();
    Ok(Some(node))
}

/// Map of resolved nodes by portfolio id, useful for tree assembly.
pub fn index_nodes(nodes: Vec<ResolvedPortfolio>) -> HashMap<Uuid, ResolvedPortfolio> {
    nodes
        .into_iter()
        .map(|node| (node.portfolio_id, node))
        .collect()
}
