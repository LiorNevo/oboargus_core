//! Set-based temporal resolution for the unified portfolio tree.

use std::collections::{HashMap, HashSet};
use std::str::FromStr;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::portfolio_tree::entity::{
    PathSegment, PortfolioActivity, PortfolioAllocation, PortfolioDetail, PortfolioHolding,
    PortfolioNode, PortfolioTreeResponse,
};
use crate::portfolio_tree::error::PortfolioTreeError;
use crate::portfolio_tree::id::RootKey;
use crate::temporal::error::TemporalError;
use crate::temporal::instant::{KnownAt, ValidAt};
use crate::temporal::positions::Coverage;

/// Parse an effective date or RFC 3339 instant; date means end of day UTC.
pub fn parse_valid(raw: Option<&str>) -> Result<ValidAt, TemporalError> {
    let Some(raw) = raw else {
        let date = Utc::now().date_naive();
        let instant = date
            .and_hms_micro_opt(23, 59, 59, 999_999)
            .ok_or_else(|| TemporalError::invalid_time("invalid current date"))?;
        return ValidAt::new(instant.and_utc());
    };
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        let instant = date
            .and_hms_micro_opt(23, 59, 59, 999_999)
            .ok_or_else(|| TemporalError::invalid_time(format!("invalid date {raw}")))?;
        return ValidAt::new(instant.and_utc());
    }
    let instant = raw
        .parse::<DateTime<Utc>>()
        .map_err(|error| TemporalError::invalid_time(format!("{raw}: {error}")))?;
    ValidAt::new(instant)
}

/// Parse an optional knowledge cutoff date or RFC 3339 instant.
pub fn parse_known(raw: Option<&str>) -> Result<Option<KnownAt>, TemporalError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if let Ok(date) = NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        let instant = date
            .and_hms_micro_opt(23, 59, 59, 999_999)
            .ok_or_else(|| TemporalError::invalid_time(format!("invalid date {raw}")))?;
        return Ok(Some(KnownAt::new(instant.and_utc())?));
    }
    let instant = raw
        .parse::<DateTime<Utc>>()
        .map_err(|error| TemporalError::invalid_time(format!("{raw}: {error}")))?;
    Ok(Some(KnownAt::new(instant)?))
}

#[derive(Clone, FromRow)]
struct NodeRow {
    portfolio_id: Uuid,
    name: String,
    parent_id: Option<Uuid>,
    node_kind: String,
    root_key: Option<String>,
    starter_key: Option<String>,
    sort_order: i32,
    inception_date: Option<NaiveDate>,
    bx_node_kind: Option<String>,
    strategy: Option<String>,
    status: String,
    fund_code: Option<String>,
    allocation_kind: Option<String>,
}

impl NodeRow {
    fn derived_kind(&self) -> String {
        if self.node_kind == "root" {
            return "root".to_string();
        }
        if self.node_kind == "starter" {
            return "starter".to_string();
        }
        if let Some(kind) = &self.bx_node_kind
            && matches!(kind.as_str(), "strategy" | "fund" | "corporate_equity")
        {
            return kind.clone();
        }
        if self.allocation_kind.as_deref() == Some("sub_portfolio") {
            return "sub_portfolio".to_string();
        }
        "portfolio".to_string()
    }
}

#[derive(Clone, FromRow)]
struct FactRow {
    subject_id: Uuid,
    value: Decimal,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
    source: String,
}

#[derive(Clone, FromRow)]
struct RemainingRow {
    subject_id: Uuid,
    value: Decimal,
}

#[derive(Clone, FromRow)]
struct PositionRow {
    portfolio_id: Uuid,
    asset_id: Uuid,
    quantity: Decimal,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
}

#[derive(Clone, FromRow)]
struct PriceRow {
    asset_id: Uuid,
    price: Decimal,
    source_kind: String,
    source: String,
    adjustment: String,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
}

#[derive(Clone, FromRow)]
struct AllocationHoldingRow {
    id: Uuid,
    portfolio_id: Uuid,
    source_portfolio_id: Option<Uuid>,
    business_unit: String,
    fund_code: String,
    investment_name: String,
    investment_date: Option<NaiveDate>,
    call_date: NaiveDate,
    household_capital_invested: Decimal,
    holdings_share: Decimal,
    source_type: String,
    knowledge_at: DateTime<Utc>,
}

#[derive(Clone, FromRow)]
struct AllocationDatapointRow {
    holding_id: Uuid,
    kind: String,
    allocated_amount: Decimal,
    share: Decimal,
    valid_at: DateTime<Utc>,
    known_at: DateTime<Utc>,
    source: String,
}

#[derive(Clone)]
struct DirectValue {
    value: Option<Decimal>,
    source: String,
    value_at: Option<DateTime<Utc>>,
    known_at: Option<DateTime<Utc>>,
    remaining: Option<Decimal>,
    holdings: Vec<PortfolioHolding>,
    unpriced_ids: Vec<Uuid>,
    unpriced_names: Vec<String>,
    coverage: Coverage,
}

#[derive(Clone, Default)]
struct AllocAgg {
    value: Option<Decimal>,
    remaining: Option<Decimal>,
    value_at: Option<DateTime<Utc>>,
    known_at: Option<DateTime<Utc>>,
    holding_ids: Vec<Uuid>,
    names: Vec<String>,
}

#[derive(Clone)]
struct WorkingNode {
    row: NodeRow,
    node_kind: String,
    value: Option<Decimal>,
    value_source: Option<String>,
    value_at: Option<DateTime<Utc>>,
    known_at: Option<DateTime<Utc>>,
    remaining: Option<Decimal>,
    coverage: Coverage,
    unpriced_ids: Vec<Uuid>,
    unpriced_names: Vec<String>,
    holdings: Vec<PortfolioHolding>,
    allocations: Vec<PortfolioAllocation>,
    children: Vec<WorkingNode>,
}

struct TreeData {
    rows: Vec<NodeRow>,
    children: HashMap<Option<Uuid>, Vec<usize>>,
    direct: HashMap<Uuid, DirectValue>,
    remaining: HashMap<Uuid, Decimal>,
    alloc_recipient: HashMap<Uuid, AllocAgg>,
    alloc_source: HashMap<Uuid, AllocAgg>,
    allocations: HashMap<Uuid, Vec<PortfolioAllocation>>,
    as_of_date: NaiveDate,
}

fn max_dt(current: Option<DateTime<Utc>>, next: Option<DateTime<Utc>>) -> Option<DateTime<Utc>> {
    match (current, next) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

impl TreeData {
    fn build_node(&self, index: usize) -> Option<WorkingNode> {
        let row = self.rows.get(index)?.clone();
        let is_system = row.node_kind == "root" || row.node_kind == "starter";
        if !is_system
            && let Some(inception) = row.inception_date
            && inception > self.as_of_date
        {
            return None;
        }

        let children: Vec<WorkingNode> = self
            .children
            .get(&Some(row.portfolio_id))
            .into_iter()
            .flatten()
            .filter_map(|child_index| self.build_node(*child_index))
            .collect();

        let direct = self.direct.get(&row.portfolio_id).cloned();
        let mut value = direct.as_ref().and_then(|item| item.value);
        let mut value_source = direct
            .as_ref()
            .filter(|item| item.value.is_some())
            .map(|item| item.source.clone());
        let mut value_at = direct
            .as_ref()
            .filter(|item| item.value.is_some())
            .and_then(|item| item.value_at);
        let mut known_at = direct
            .as_ref()
            .filter(|item| item.value.is_some())
            .and_then(|item| item.known_at);
        let mut remaining = direct
            .as_ref()
            .and_then(|item| item.remaining)
            .or_else(|| self.remaining.get(&row.portfolio_id).copied());
        let mut partial = direct
            .as_ref()
            .is_some_and(|item| item.coverage == Coverage::Partial);
        let mut unpriced_ids = direct
            .as_ref()
            .map(|item| item.unpriced_ids.clone())
            .unwrap_or_default();
        let mut unpriced_names = direct
            .as_ref()
            .map(|item| item.unpriced_names.clone())
            .unwrap_or_default();
        let holdings = direct
            .as_ref()
            .map(|item| item.holdings.clone())
            .unwrap_or_default();

        let mut child_total = Decimal::ZERO;
        let mut any_child_value = false;
        for child in &children {
            if let Some(child_value) = child.value {
                child_total += child_value;
                any_child_value = true;
            } else {
                unpriced_ids.push(child.row.portfolio_id);
                unpriced_names.push(child.row.name.clone());
            }
            unpriced_ids.extend(child.unpriced_ids.iter().copied());
            unpriced_names.extend(child.unpriced_names.iter().cloned());
            if child.coverage != Coverage::Complete {
                partial = true;
            }
            value_at = max_dt(value_at, child.value_at);
            known_at = max_dt(known_at, child.known_at);
        }
        if !children.is_empty() && any_child_value {
            let total = value.unwrap_or(Decimal::ZERO) + child_total;
            value = Some(total);
            value_source = Some("aggregate".to_string());
        } else if !children.is_empty() && value.is_none() {
            // All descendants are unvalued; coverage stays none.
        }

        // Shared-interest netting: subtract allocations from the source.
        if let Some(source_alloc) = self.alloc_source.get(&row.portfolio_id) {
            if let Some(allocated) = source_alloc.value {
                match value {
                    Some(current) => {
                        let net = current - allocated;
                        if net < Decimal::ZERO {
                            value = Some(Decimal::ZERO);
                            partial = true;
                            unpriced_ids.extend(source_alloc.holding_ids.iter().copied());
                            unpriced_names.extend(source_alloc.names.iter().cloned());
                        } else {
                            value = Some(net);
                        }
                    }
                    None => {
                        partial = true;
                        unpriced_ids.extend(source_alloc.holding_ids.iter().copied());
                        unpriced_names.extend(source_alloc.names.iter().cloned());
                    }
                }
            }
            if let Some(allocated_remaining) = source_alloc.remaining
                && let Some(current) = remaining
            {
                let net = current - allocated_remaining;
                remaining = Some(net.max(Decimal::ZERO));
            }
        }

        // Shared-interest netting: add allocations to the recipient.
        if let Some(recipient) = self.alloc_recipient.get(&row.portfolio_id) {
            if let Some(allocated) = recipient.value {
                match value {
                    Some(current) => {
                        value = Some(current + allocated);
                        value_source = Some(if value_source.is_some() {
                            "aggregate".to_string()
                        } else {
                            "allocation".to_string()
                        });
                    }
                    None => {
                        value = Some(allocated);
                        value_source = Some("allocation".to_string());
                    }
                }
                value_at = max_dt(value_at, recipient.value_at);
                known_at = max_dt(known_at, recipient.known_at);
            }
            if let Some(allocated_remaining) = recipient.remaining {
                remaining = Some(remaining.unwrap_or(Decimal::ZERO) + allocated_remaining);
            }
        }

        let coverage = if value.is_none() {
            Coverage::None
        } else if partial || !unpriced_names.is_empty() {
            Coverage::Partial
        } else {
            Coverage::Complete
        };

        Some(WorkingNode {
            node_kind: row.derived_kind(),
            row,
            value,
            value_source,
            value_at,
            known_at,
            remaining,
            coverage,
            unpriced_ids,
            unpriced_names,
            holdings,
            allocations: self
                .allocations
                .get(&self.rows[index].portfolio_id)
                .cloned()
                .unwrap_or_default(),
            children,
        })
    }
}

fn decimal_string(value: Decimal) -> String {
    value.normalize().to_string()
}

fn finalize(node: WorkingNode, parent_path: &mut Vec<PathSegment>) -> PortfolioNode {
    parent_path.push(PathSegment {
        portfolio_id: node.row.portfolio_id,
        name: node.row.name.clone(),
    });
    let path = parent_path.clone();
    let children = node
        .children
        .into_iter()
        .map(|child| finalize(child, parent_path))
        .collect();
    parent_path.pop();
    PortfolioNode {
        portfolio_id: node.row.portfolio_id,
        name: node.row.name,
        node_kind: node.node_kind,
        root_key: node.row.root_key,
        starter_key: node.row.starter_key,
        parent_id: node.row.parent_id,
        path,
        strategy: node.row.strategy,
        fund_code: node.row.fund_code,
        status: node.row.status,
        value: node.value.map(decimal_string),
        value_source: node.value_source,
        value_as_of: node.value_at.map(|at| at.to_rfc3339()),
        known_at: node.known_at.map(|at| at.to_rfc3339()),
        remaining_invested_capital: node.remaining.map(decimal_string),
        coverage: node.coverage.as_str().to_string(),
        unpriced_children: node.unpriced_ids,
        unpriced_names: node.unpriced_names,
        holdings: node.holdings,
        allocations: node.allocations,
        children,
    }
}

async fn load_tree_data(
    pool: &PgPool,
    owner_id: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<TreeData, PortfolioTreeError> {
    let rows: Vec<NodeRow> = sqlx::query_as(
        r#"SELECT p.id AS portfolio_id, p.name, p.parent_id,
                  t.node_kind, t.root_key, t.starter_key, t.sort_order,
                  COALESCE(t.inception_date, b.inception_date) AS inception_date,
                  b.node_kind AS bx_node_kind, b.strategy,
                  COALESCE(b.status, 'active') AS status,
                  f.short_code AS fund_code,
                  pa.kind AS allocation_kind
           FROM portfolio_tree_nodes t
           JOIN portfolios p ON p.id = t.portfolio_id
           LEFT JOIN bx_wealth_portfolios b ON b.portfolio_id = t.portfolio_id
           LEFT JOIN bx_funds f ON f.id = b.fund_id
           LEFT JOIN portfolio_allocations pa ON pa.portfolio_id = t.portfolio_id
           WHERE t.owner_id = $1"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;

    let ids: Vec<Uuid> = rows.iter().map(|row| row.portfolio_id).collect();
    let valid_ts = valid_at.as_datetime();
    let known_ts = known_at.map(|at| at.as_datetime());

    let facts: Vec<FactRow> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            r#"SELECT DISTINCT ON (f.subject_id)
                      f.subject_id, v.value, f.valid_at, f.known_at, f.source
               FROM temporal_facts f
               JOIN fact_decimal_values v ON v.fact_id = f.id
               WHERE f.subject_kind = 'portfolio' AND f.fact_type = 'portfolio_value'
                 AND NOT f.retracted AND f.valid_at <= $2
                 AND ($3::timestamptz IS NULL OR f.known_at <= $3)
                 AND f.subject_id = ANY($1)
               ORDER BY f.subject_id, f.valid_at DESC, f.known_at DESC, f.id DESC"#,
        )
        .bind(&ids)
        .bind(valid_ts)
        .bind(known_ts)
        .fetch_all(pool)
        .await?
    };

    let remaining_rows: Vec<RemainingRow> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            r#"SELECT DISTINCT ON (f.subject_id) f.subject_id, v.value
               FROM temporal_facts f
               JOIN fact_decimal_values v ON v.fact_id = f.id
               WHERE f.subject_kind = 'portfolio'
                 AND f.fact_type = 'portfolio_remaining_capital'
                 AND NOT f.retracted AND f.valid_at <= $2
                 AND ($3::timestamptz IS NULL OR f.known_at <= $3)
                 AND f.subject_id = ANY($1)
               ORDER BY f.subject_id, f.valid_at DESC, f.known_at DESC, f.id DESC"#,
        )
        .bind(&ids)
        .bind(valid_ts)
        .bind(known_ts)
        .fetch_all(pool)
        .await?
    };

    let positions: Vec<PositionRow> = if ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            r#"SELECT DISTINCT ON (portfolio_id, asset_id)
                      portfolio_id, asset_id, quantity, valid_at, known_at
               FROM position_history
               WHERE portfolio_id = ANY($1) AND valid_at <= $2
                 AND ($3::timestamptz IS NULL OR known_at <= $3)
               ORDER BY portfolio_id, asset_id, valid_at DESC, known_at DESC, id DESC"#,
        )
        .bind(&ids)
        .bind(valid_ts)
        .bind(known_ts)
        .fetch_all(pool)
        .await?
    };

    let asset_ids: Vec<Uuid> = positions.iter().map(|position| position.asset_id).collect();
    let asset_names: HashMap<Uuid, String> = if asset_ids.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, (Uuid, String)>(
            "SELECT id, display_name FROM assets WHERE id = ANY($1)",
        )
        .bind(&asset_ids)
        .fetch_all(pool)
        .await?
        .into_iter()
        .collect()
    };

    let prices: HashMap<Uuid, PriceRow> = if asset_ids.is_empty() {
        HashMap::new()
    } else {
        sqlx::query_as::<_, PriceRow>(
            r#"SELECT DISTINCT ON (asset_id)
                      asset_id, price, source_kind, source, adjustment, valid_at, known_at
               FROM (
                 SELECT f.subject_id AS asset_id, v.value AS price, 'nav' AS source_kind,
                        f.source, 'none' AS adjustment, f.valid_at, f.known_at, f.id
                 FROM temporal_facts f
                 JOIN fact_decimal_values v ON v.fact_id = f.id
                 WHERE f.subject_kind = 'asset' AND f.fact_type = 'nav'
                   AND NOT f.retracted AND f.valid_at <= $2
                   AND ($3::timestamptz IS NULL OR f.known_at <= $3)
                   AND f.subject_id = ANY($1)
                 UNION ALL
                 SELECT o.asset_id, COALESCE(o.close, o.price) AS price,
                        'market_price' AS source_kind, o.source, o.adjustment,
                        o.valid_at, o.known_at, o.id
                 FROM market_observations o
                 WHERE o.kind = 'eod' AND o.interval_seconds = 0
                   AND NOT o.retracted AND COALESCE(o.close, o.price) IS NOT NULL
                   AND o.valid_at <= $2
                   AND ($3::timestamptz IS NULL OR o.known_at <= $3)
                   AND o.asset_id = ANY($1)
               ) p
               ORDER BY asset_id, valid_at DESC,
                        CASE source_kind WHEN 'market_price' THEN 0 ELSE 1 END,
                        source ASC, known_at DESC, id DESC"#,
        )
        .bind(&asset_ids)
        .bind(valid_ts)
        .bind(known_ts)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|row| (row.asset_id, row))
        .collect()
    };

    let mut direct: HashMap<Uuid, DirectValue> = HashMap::new();
    for fact in &facts {
        let source = if fact.source.contains("bx:valuation") {
            "valuation".to_string()
        } else {
            fact.source.clone()
        };
        direct.insert(
            fact.subject_id,
            DirectValue {
                value: Some(fact.value),
                source,
                value_at: Some(fact.valid_at),
                known_at: Some(fact.known_at),
                remaining: None,
                holdings: Vec::new(),
                unpriced_ids: Vec::new(),
                unpriced_names: Vec::new(),
                coverage: Coverage::Complete,
            },
        );
    }
    let remaining_map: HashMap<Uuid, Decimal> = remaining_rows
        .into_iter()
        .map(|row| (row.subject_id, row.value))
        .collect();

    let mut positions_by_portfolio: HashMap<Uuid, Vec<PositionRow>> = HashMap::new();
    for position in positions {
        positions_by_portfolio
            .entry(position.portfolio_id)
            .or_default()
            .push(position);
    }
    for (portfolio_id, portfolio_positions) in positions_by_portfolio {
        if direct.contains_key(&portfolio_id) {
            continue;
        }
        let mut holdings = Vec::new();
        let mut unpriced_ids = Vec::new();
        let mut unpriced_names = Vec::new();
        let mut total = Decimal::ZERO;
        let mut value_at: Option<DateTime<Utc>> = None;
        let mut known_at: Option<DateTime<Utc>> = None;
        for position in portfolio_positions {
            match prices.get(&position.asset_id) {
                Some(price) => {
                    let value = position.quantity * price.price;
                    total += value;
                    value_at = max_dt(value_at, Some(price.valid_at));
                    known_at = max_dt(known_at, Some(price.known_at));
                    holdings.push(PortfolioHolding {
                        asset_id: position.asset_id,
                        asset_name: asset_names
                            .get(&position.asset_id)
                            .cloned()
                            .unwrap_or_else(|| position.asset_id.to_string()),
                        quantity: decimal_string(position.quantity),
                        quantity_as_of: position.valid_at.date_naive().to_string(),
                        price: decimal_string(price.price),
                        price_source: price.source_kind.clone(),
                        price_source_id: price.source.clone(),
                        price_adjustment: price.adjustment.clone(),
                        price_as_of: price.valid_at.date_naive().to_string(),
                        price_known_at: price.known_at.to_rfc3339(),
                        value: decimal_string(value),
                    });
                }
                None => {
                    value_at = max_dt(value_at, Some(position.valid_at));
                    known_at = max_dt(known_at, Some(position.known_at));
                    unpriced_ids.push(position.asset_id);
                    unpriced_names.push(
                        asset_names
                            .get(&position.asset_id)
                            .cloned()
                            .unwrap_or_else(|| position.asset_id.to_string()),
                    );
                }
            }
        }
        let coverage = if holdings.is_empty() {
            Coverage::None
        } else if unpriced_ids.is_empty() {
            Coverage::Complete
        } else {
            Coverage::Partial
        };
        let source = if holdings.is_empty() {
            "position".to_string()
        } else if holdings.len() == 1 {
            holdings[0].price_source.clone()
        } else {
            "position".to_string()
        };
        let value = if holdings.is_empty() {
            None
        } else {
            Some(total)
        };
        direct.insert(
            portfolio_id,
            DirectValue {
                value,
                source,
                value_at,
                known_at,
                remaining: None,
                holdings,
                unpriced_ids,
                unpriced_names,
                coverage,
            },
        );
    }
    for (id, value) in &remaining_map {
        if let Some(item) = direct.get_mut(id) {
            item.remaining = Some(*value);
        }
    }

    // Allocation holdings/datapoints at the selected date.
    let allocation_rows: Vec<AllocationHoldingRow> = sqlx::query_as(
        r#"SELECT id, portfolio_id, source_portfolio_id, business_unit, fund_code,
                  investment_name, investment_date, call_date,
                  household_capital_invested, holdings_share, source_type, knowledge_at
           FROM allocation_holdings WHERE owner_id = $1"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    let holding_ids: Vec<Uuid> = allocation_rows.iter().map(|row| row.id).collect();
    let datapoints: Vec<AllocationDatapointRow> = if holding_ids.is_empty() {
        Vec::new()
    } else {
        sqlx::query_as(
            r#"SELECT DISTINCT ON (holding_id, kind)
                      holding_id, kind, allocated_amount, share, valid_at, known_at, source
               FROM allocation_datapoints
               WHERE owner_id = $1 AND holding_id = ANY($2)
                 AND valid_at <= $3
                 AND ($4::timestamptz IS NULL OR known_at <= $4)
               ORDER BY holding_id, kind, effective_date DESC, known_at DESC, id DESC"#,
        )
        .bind(owner_id)
        .bind(&holding_ids)
        .bind(valid_ts)
        .bind(known_ts)
        .fetch_all(pool)
        .await?
    };
    let mut datapoints_by_holding: HashMap<Uuid, Vec<AllocationDatapointRow>> = HashMap::new();
    for point in datapoints {
        datapoints_by_holding
            .entry(point.holding_id)
            .or_default()
            .push(point);
    }

    let names: HashMap<Uuid, String> = rows
        .iter()
        .map(|row| (row.portfolio_id, row.name.clone()))
        .collect();
    let mut alloc_recipient: HashMap<Uuid, AllocAgg> = HashMap::new();
    let mut alloc_source: HashMap<Uuid, AllocAgg> = HashMap::new();
    let mut allocations: HashMap<Uuid, Vec<PortfolioAllocation>> = HashMap::new();
    for holding in allocation_rows {
        let points = datapoints_by_holding
            .get(&holding.id)
            .cloned()
            .unwrap_or_default();
        let valuation = points.iter().find(|point| point.kind == "valuation");
        let realized = points.iter().find(|point| point.kind == "realized");
        let effective_share = valuation
            .map(|point| point.share)
            .or_else(|| realized.map(|point| point.share))
            .unwrap_or(holding.holdings_share);
        let remaining = holding.household_capital_invested * effective_share;
        let recipient = alloc_recipient.entry(holding.portfolio_id).or_default();
        if let Some(point) = valuation {
            recipient.value =
                Some(recipient.value.unwrap_or(Decimal::ZERO) + point.allocated_amount);
            recipient.value_at = max_dt(recipient.value_at, Some(point.valid_at));
            recipient.known_at = max_dt(recipient.known_at, Some(point.known_at));
        }
        recipient.remaining = Some(recipient.remaining.unwrap_or(Decimal::ZERO) + remaining);
        if let Some(source_id) = holding.source_portfolio_id
            && source_id != holding.portfolio_id
        {
            let source = alloc_source.entry(source_id).or_default();
            if let Some(point) = valuation {
                source.value = Some(source.value.unwrap_or(Decimal::ZERO) + point.allocated_amount);
            }
            source.remaining = Some(source.remaining.unwrap_or(Decimal::ZERO) + remaining);
            source.holding_ids.push(holding.id);
            source.names.push(holding.investment_name.clone());
        }
        let known_at = valuation
            .map(|point| point.known_at)
            .or_else(|| realized.map(|point| point.known_at))
            .unwrap_or(holding.knowledge_at);
        let entry = PortfolioAllocation {
            holding_id: holding.id,
            source_portfolio_id: holding.source_portfolio_id,
            source_portfolio_name: holding
                .source_portfolio_id
                .and_then(|id| names.get(&id).cloned()),
            business_unit: holding.business_unit,
            fund_code: holding.fund_code,
            investment_name: holding.investment_name,
            investment_date: holding.investment_date.map(|date| date.to_string()),
            call_date: holding.call_date.to_string(),
            share: decimal_string(effective_share),
            value: valuation.map(|point| decimal_string(point.allocated_amount)),
            realized_value: realized.map(|point| decimal_string(point.allocated_amount)),
            remaining_invested_capital: Some(decimal_string(remaining)),
            source: valuation
                .map(|point| point.source.clone())
                .unwrap_or(holding.source_type),
            known_at: known_at.to_rfc3339(),
        };
        allocations
            .entry(holding.portfolio_id)
            .or_default()
            .push(entry);
    }

    let mut children: HashMap<Option<Uuid>, Vec<usize>> = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        children.entry(row.parent_id).or_default().push(index);
    }
    for indices in children.values_mut() {
        indices.sort_by(|left, right| {
            let l = &rows[*left];
            let r = &rows[*right];
            l.sort_order
                .cmp(&r.sort_order)
                .then_with(|| l.name.cmp(&r.name))
                .then_with(|| l.portfolio_id.cmp(&r.portfolio_id))
        });
    }

    Ok(TreeData {
        rows,
        children,
        direct,
        remaining: remaining_map,
        alloc_recipient,
        alloc_source,
        allocations,
        as_of_date: valid_at.as_datetime().date_naive(),
    })
}

async fn resolved_root_nodes(
    pool: &PgPool,
    owner_id: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<(TreeData, Vec<PortfolioNode>), PortfolioTreeError> {
    let data = load_tree_data(pool, owner_id, valid_at, known_at).await?;
    let mut root_indices: Vec<usize> = data
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.node_kind == "root")
        .map(|(index, _)| index)
        .collect();
    root_indices.sort_by_key(|index| {
        let row = &data.rows[*index];
        RootKey::parse(row.root_key.as_deref().unwrap_or(""))
            .map(RootKey::sort_order)
            .unwrap_or(999)
    });
    let mut roots = Vec::new();
    for index in root_indices {
        if let Some(working) = data.build_node(index) {
            let mut path = Vec::new();
            roots.push(finalize(working, &mut path));
        }
    }
    Ok((data, roots))
}

/// Resolve the unified tree at a valid instant with an optional knowledge cutoff.
pub async fn resolve_tree_at(
    pool: &PgPool,
    owner_id: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<PortfolioTreeResponse, PortfolioTreeError> {
    let (_, roots) = resolved_root_nodes(pool, owner_id, valid_at, known_at).await?;
    let mut total = Decimal::ZERO;
    let mut has_value = false;
    let partial = roots.iter().any(|root| root.coverage != "complete");
    for root in &roots {
        if let Some(raw) = &root.value
            && let Ok(value) = Decimal::from_str(raw)
        {
            total += value;
            has_value = true;
        }
    }
    let coverage = if !has_value {
        "none"
    } else if partial {
        "partial"
    } else {
        "complete"
    };
    Ok(PortfolioTreeResponse {
        as_of: valid_at.as_datetime().to_rfc3339(),
        known_as_of: known_at.map(|at| at.as_datetime().to_rfc3339()),
        currency: "USD".to_string(),
        coverage: coverage.to_string(),
        value: has_value.then(|| decimal_string(total)),
        roots,
    })
}

fn find_node(node: &PortfolioNode, id: Uuid) -> Option<PortfolioNode> {
    if node.portfolio_id == id {
        return Some(node.clone());
    }
    node.children.iter().find_map(|child| find_node(child, id))
}

/// Resolve one portfolio node and its descendant subtree at a date.
pub async fn resolve_portfolio_at(
    pool: &PgPool,
    owner_id: &str,
    portfolio_id: Uuid,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<PortfolioDetail, PortfolioTreeError> {
    let (_, roots) = resolved_root_nodes(pool, owner_id, valid_at, known_at).await?;
    let node = roots
        .iter()
        .find_map(|root| find_node(root, portfolio_id))
        .ok_or_else(|| {
            PortfolioTreeError::NotFound("portfolio not found in tree at selected date".to_string())
        })?;
    let has_bx: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM bx_wealth_portfolios WHERE portfolio_id = $1)",
    )
    .bind(portfolio_id)
    .fetch_one(pool)
    .await?;
    let activity = if has_bx {
        Some(load_bx_activity(pool, portfolio_id, valid_at, known_at).await?)
    } else {
        None
    };
    Ok(PortfolioDetail {
        as_of: valid_at.as_datetime().to_rfc3339(),
        known_as_of: known_at.map(|at| at.as_datetime().to_rfc3339()),
        currency: "USD".to_string(),
        portfolio: node,
        activity,
    })
}

async fn load_bx_activity(
    pool: &PgPool,
    portfolio_id: Uuid,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<PortfolioActivity, sqlx::Error> {
    let as_of_date = valid_at.as_datetime().date_naive();
    let known_value = known_at.map(|at| at.as_datetime());
    let contributions: Vec<serde_json::Value> = sqlx::query_as::<
        _,
        (
            Uuid,
            NaiveDate,
            String,
            String,
            Option<NaiveDate>,
            Option<String>,
            String,
            Uuid,
            i32,
        ),
    >(
        r#"SELECT id, effective_date, amount::text, amount_type,
                  investment_date, election_period, investment_name,
                  source_document_id, source_page
           FROM bx_contributions
           WHERE portfolio_id = $1 AND effective_date <= $2
             AND ($3::timestamptz IS NULL OR knowledge_at <= $3)
           ORDER BY effective_date"#,
    )
    .bind(portfolio_id)
    .bind(as_of_date)
    .bind(known_value)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(
        |(
            id,
            date,
            amount,
            amount_type,
            investment_date,
            election_period,
            investment_name,
            doc,
            page,
        )| {
            serde_json::json!({
                "id": id, "effective_date": date, "amount": amount,
                "amount_type": amount_type, "investment_date": investment_date,
                "election_period": election_period, "investment_name": investment_name,
                "source_document_id": doc, "source_page": page,
            })
        },
    )
    .collect();

    let distributions: Vec<serde_json::Value> = sqlx::query_as::<
        _,
        (
            Uuid,
            NaiveDate,
            String,
            String,
            String,
            String,
            String,
            Uuid,
            i32,
        ),
    >(
        r#"SELECT id, effective_date, total_net_distribution::text,
                  return_of_capital::text, gain_on_investment::text,
                  current_income::text, investment_name,
                  source_document_id, source_page
           FROM bx_distributions
           WHERE portfolio_id = $1 AND effective_date <= $2
             AND ($3::timestamptz IS NULL OR knowledge_at <= $3)
           ORDER BY effective_date"#,
    )
    .bind(portfolio_id)
    .bind(as_of_date)
    .bind(known_value)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(
        |(id, date, net, roc, gain, income, investment_name, doc, page)| {
            serde_json::json!({
                "id": id, "effective_date": date, "total_net_distribution": net,
                "return_of_capital": roc, "gain_on_investment": gain,
                "current_income": income, "investment_name": investment_name,
                "source_document_id": doc, "source_page": page,
            })
        },
    )
    .collect();

    let valuation_rows: Vec<(NaiveDate, String, String, Uuid, i32)> = sqlx::query_as(
        r#"SELECT as_of_date, total_unrealized_value::text,
                  total_remaining_invested_capital::text,
                  source_document_id, source_page
           FROM bx_valuation_snapshots
           WHERE portfolio_id = $1 AND as_of_date <= $2
             AND ($3::timestamptz IS NULL OR knowledge_at <= $3)
           ORDER BY as_of_date"#,
    )
    .bind(portfolio_id)
    .bind(as_of_date)
    .bind(known_value)
    .fetch_all(pool)
    .await?;
    let valuation_dates: Vec<NaiveDate> = valuation_rows.iter().map(|row| row.0).collect();
    let valuations = valuation_rows
        .into_iter()
        .map(|(date, value, remaining, doc, page)| {
            serde_json::json!({
                "as_of_date": date, "total_unrealized_value": value,
                "total_remaining_invested_capital": remaining,
                "source_document_id": doc, "source_page": page,
            })
        })
        .collect();
    let missing_periods = missing_quarters(&valuation_dates, as_of_date);
    Ok(PortfolioActivity {
        missing_periods,
        contributions,
        distributions,
        valuations,
    })
}

fn quarter_end(year: i32, month: u32) -> NaiveDate {
    let (year, month, day) = match month {
        1..=3 => (year, 3, 31),
        4..=6 => (year, 6, 30),
        7..=9 => (year, 9, 30),
        _ => (year, 12, 31),
    };
    NaiveDate::from_ymd_opt(year, month, day)
        .or_else(|| NaiveDate::from_ymd_opt(year, 12, 31))
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap_or_default())
}

fn missing_quarters(dates: &[NaiveDate], as_of: NaiveDate) -> Vec<String> {
    let Some(first) = dates.first().copied() else {
        return Vec::new();
    };
    let mut present = HashSet::new();
    for date in dates {
        present.insert(*date);
    }
    let mut cursor = quarter_end(first.year(), first.month());
    let mut missing = Vec::new();
    while cursor <= as_of {
        if !present.contains(&cursor) {
            missing.push(cursor.to_string());
        }
        let (year, month) = if cursor.month() == 3 {
            (cursor.year(), 6)
        } else if cursor.month() == 6 {
            (cursor.year(), 9)
        } else if cursor.month() == 9 {
            (cursor.year(), 12)
        } else {
            (cursor.year() + 1, 3)
        };
        cursor = quarter_end(year, month);
    }
    missing
}

/// Resolve root-to-node paths for owned portfolio ids in one query.
pub async fn resolve_portfolio_paths(
    pool: &PgPool,
    owner_id: &str,
    portfolio_ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<PathSegment>>, PortfolioTreeError> {
    if portfolio_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, Uuid, String, Option<Uuid>)> = sqlx::query_as(
        r#"WITH RECURSIVE ancestors AS (
              SELECT t.portfolio_id AS leaf_id, p.id, p.name, p.parent_id
              FROM portfolio_tree_nodes t
              JOIN portfolios p ON p.id = t.portfolio_id
              WHERE t.owner_id = $1 AND t.portfolio_id = ANY($2)
              UNION ALL
              SELECT a.leaf_id, p.id, p.name, p.parent_id
              FROM portfolios p
              JOIN ancestors a ON p.id = a.parent_id
           )
           SELECT leaf_id, id, name, parent_id FROM ancestors"#,
    )
    .bind(owner_id)
    .bind(portfolio_ids)
    .fetch_all(pool)
    .await?;
    let mut by_leaf: HashMap<Uuid, HashMap<Uuid, (String, Option<Uuid>)>> = HashMap::new();
    for (leaf_id, id, name, parent_id) in rows {
        by_leaf
            .entry(leaf_id)
            .or_default()
            .insert(id, (name, parent_id));
    }
    let mut paths = HashMap::new();
    for (leaf_id, nodes) in by_leaf {
        let mut path = Vec::new();
        let mut cursor = Some(leaf_id);
        let mut guard = 0usize;
        while let Some(id) = cursor {
            guard += 1;
            if guard > 10_000 {
                break;
            }
            let Some((name, parent)) = nodes.get(&id) else {
                break;
            };
            path.push(PathSegment {
                portfolio_id: id,
                name: name.clone(),
            });
            cursor = *parent;
        }
        path.reverse();
        if !path.is_empty() {
            paths.insert(leaf_id, path);
        }
    }
    Ok(paths)
}
