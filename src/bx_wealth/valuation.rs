//! BX Wealth portfolio valuation at a selected instant.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

use crate::bx_wealth::id::BxId;
use crate::temporal::error::TemporalError;
use crate::temporal::instant::{KnownAt, ValidAt};
use crate::temporal::positions::{Coverage, ResolvedPortfolio, resolved_portfolio_at};

#[derive(Debug, Clone, FromRow)]
struct BxPortfolioRow {
    id: Uuid,
    name: String,
    parent_id: Option<Uuid>,
    node_kind: String,
    strategy: Option<String>,
    fund_code: Option<String>,
    status: String,
    inception_date: Option<NaiveDate>,
}

async fn load_rows(pool: &PgPool, owner_id: &str) -> Result<Vec<BxPortfolioRow>, TemporalError> {
    Ok(sqlx::query_as(
        r#"
        SELECT p.id, p.name, p.parent_id, w.node_kind, w.strategy,
               f.short_code AS fund_code, w.status, w.inception_date
        FROM portfolios p
        JOIN bx_wealth_portfolios w ON w.portfolio_id = p.id
        LEFT JOIN bx_funds f ON f.id = w.fund_id
        WHERE w.owner_id = $1
        ORDER BY w.sort_order, p.name
        "#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?)
}

fn depth(id: Uuid, rows: &[BxPortfolioRow], seen: &mut std::collections::HashSet<Uuid>) -> usize {
    if !seen.insert(id) {
        return 0;
    }
    let parent = rows
        .iter()
        .find(|row| row.id == id)
        .and_then(|row| row.parent_id);
    parent
        .map(|parent| 1 + depth(parent, rows, seen))
        .unwrap_or(0)
}

fn aggregate(row: &BxPortfolioRow, children: Vec<ResolvedPortfolio>) -> ResolvedPortfolio {
    let mut unpacked = Vec::new();
    let mut unpriced_children = Vec::new();
    let mut unpriced_names = Vec::new();
    let mut total = Decimal::ZERO;
    let mut has_value = false;
    let mut partial = false;
    let mut value_as_of: Option<DateTime<Utc>> = None;
    let mut known_at: Option<DateTime<Utc>> = None;

    for child in children {
        if let Some(value) = child.value {
            total += value;
            has_value = true;
        } else {
            unpriced_children.push(child.portfolio_id);
            unpriced_names.push(child.name.clone());
        }
        unpriced_children.extend(child.unpriced_children.iter().copied());
        unpriced_names.extend(child.unpriced_names.iter().cloned());
        if child.coverage != Coverage::Complete {
            partial = true;
        }
        if let Some(at) = child.value_as_of {
            value_as_of = Some(value_as_of.map_or(at, |current| current.max(at)));
        }
        if let Some(at) = child.known_at {
            known_at = Some(known_at.map_or(at, |current| current.max(at)));
        }
        unpacked.push(child);
    }

    ResolvedPortfolio {
        portfolio_id: row.id,
        name: row.name.clone(),
        parent_id: row.parent_id,
        node_kind: row.node_kind.clone(),
        strategy: row.strategy.clone(),
        fund_code: row.fund_code.clone(),
        status: row.status.clone(),
        value: has_value.then_some(total),
        value_source: Some("aggregate".to_string()),
        value_as_of,
        known_at,
        remaining_capital: None,
        coverage: if !has_value {
            Coverage::None
        } else if partial || !unpriced_children.is_empty() {
            Coverage::Partial
        } else {
            Coverage::Complete
        },
        unpriced_children,
        unpriced_names,
        components: Vec::new(),
        children: unpacked,
    }
}

/// Resolve person-portfolio allocation trees at `(valid_at, known_at)`.
///
/// These trees are separate from the BX Wealth root: allocation values are
/// shares of household holdings, so they must never be aggregated into the
/// household total.
pub async fn allocation_trees_at(
    pool: &PgPool,
    owner_id: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Vec<ResolvedPortfolio>, TemporalError> {
    let rows: Vec<BxPortfolioRow> = sqlx::query_as(
        r#"SELECT p.id, p.name, p.parent_id, a.kind AS node_kind,
                  NULL::text AS strategy, NULL::text AS fund_code,
                  'active'::text AS status, a.knowledge_at::date AS inception_date
           FROM portfolio_allocations a JOIN portfolios p ON p.id = a.portfolio_id
           WHERE a.owner_id = $1 ORDER BY a.kind, p.name"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    let cutoff = known_at.map(|at| at.as_datetime());
    let valid_value = valid_at.as_datetime();
    let mut subs: Vec<ResolvedPortfolio> = Vec::new();
    for row in rows.iter().filter(|row| row.node_kind == "sub_portfolio") {
        let (value, known, value_as_of): (
            Option<Decimal>,
            Option<DateTime<Utc>>,
            Option<DateTime<Utc>>,
        ) = sqlx::query_as(
            r#"SELECT SUM(latest.allocated_amount), MAX(latest.known_at), MAX(latest.valid_at)
               FROM (
                 SELECT DISTINCT ON (holding_id) allocated_amount, known_at, valid_at
                 FROM allocation_datapoints
                 WHERE owner_id = $1 AND portfolio_id = $2 AND kind = 'valuation'
                   AND valid_at <= $3 AND ($4::timestamptz IS NULL OR known_at <= $4)
                 ORDER BY holding_id, effective_date DESC, known_at DESC, id DESC
               ) latest"#,
        )
        .bind(owner_id)
        .bind(row.id)
        .bind(valid_value)
        .bind(cutoff)
        .fetch_one(pool)
        .await?;
        let remaining: Option<Decimal> = sqlx::query_scalar(
            "SELECT SUM(household_capital_invested * holdings_share)
             FROM allocation_holdings WHERE owner_id = $1 AND portfolio_id = $2",
        )
        .bind(owner_id)
        .bind(row.id)
        .fetch_one(pool)
        .await?;
        subs.push(ResolvedPortfolio {
            portfolio_id: row.id,
            name: row.name.clone(),
            parent_id: row.parent_id,
            node_kind: row.node_kind.clone(),
            strategy: None,
            fund_code: None,
            status: row.status.clone(),
            value,
            value_source: value.map(|_| "allocation".to_string()),
            value_as_of,
            known_at: known,
            remaining_capital: remaining,
            coverage: if value.is_some() {
                Coverage::Complete
            } else {
                Coverage::None
            },
            unpriced_children: Vec::new(),
            unpriced_names: Vec::new(),
            components: Vec::new(),
            children: Vec::new(),
        });
    }
    let mut trees = Vec::new();
    for row in rows.iter().filter(|row| row.parent_id.is_none()) {
        let children: Vec<ResolvedPortfolio> = subs
            .iter()
            .filter(|sub| sub.parent_id == Some(row.id))
            .cloned()
            .collect();
        trees.push(aggregate(row, children));
    }
    Ok(trees)
}

/// Sums of allocated valuation and remaining capital per fund.
///
/// Uses the same latest-per-holding resolution as [`allocation_trees_at`].
pub async fn allocation_fund_totals_at(
    pool: &PgPool,
    owner_id: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<HashMap<String, (Option<Decimal>, Decimal)>, TemporalError> {
    let cutoff = known_at.map(|at| at.as_datetime());
    let valid_value = valid_at.as_datetime();
    let rows: Vec<(String, Option<Decimal>, Option<Decimal>)> = sqlx::query_as(
        r#"SELECT h.fund_code,
                  SUM(latest.allocated_amount),
                  SUM(h.household_capital_invested * h.holdings_share)
           FROM allocation_holdings h
           LEFT JOIN LATERAL (
             SELECT d.allocated_amount
             FROM allocation_datapoints d
             WHERE d.owner_id = h.owner_id AND d.holding_id = h.id
               AND d.kind = 'valuation'
               AND d.valid_at <= $2
               AND ($3::timestamptz IS NULL OR d.known_at <= $3)
             ORDER BY d.effective_date DESC, d.known_at DESC, d.id DESC
             LIMIT 1
           ) latest ON TRUE
           WHERE h.owner_id = $1
           GROUP BY h.fund_code"#,
    )
    .bind(owner_id)
    .bind(valid_value)
    .bind(cutoff)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(fund_code, value, remaining)| {
            (fund_code, (value, remaining.unwrap_or(Decimal::ZERO)))
        })
        .collect())
}

fn recompute_aggregate(node: &mut ResolvedPortfolio) {
    let mut total = Decimal::ZERO;
    let mut has_value = false;
    let mut partial = false;
    let mut value_as_of: Option<DateTime<Utc>> = None;
    let mut known_at: Option<DateTime<Utc>> = None;
    let mut unpriced_children = Vec::new();
    let mut unpriced_names = Vec::new();
    for child in &node.children {
        if let Some(value) = child.value {
            total += value;
            has_value = true;
        } else {
            unpriced_children.push(child.portfolio_id);
            unpriced_names.push(child.name.clone());
        }
        unpriced_children.extend(child.unpriced_children.iter().copied());
        unpriced_names.extend(child.unpriced_names.iter().cloned());
        if child.coverage != Coverage::Complete {
            partial = true;
        }
        if let Some(at) = child.value_as_of {
            value_as_of = Some(value_as_of.map_or(at, |current| current.max(at)));
        }
        if let Some(at) = child.known_at {
            known_at = Some(known_at.map_or(at, |current| current.max(at)));
        }
    }
    node.value = has_value.then_some(total);
    node.value_source = Some("aggregate".to_string());
    node.value_as_of = value_as_of;
    node.known_at = known_at;
    node.coverage = if !has_value {
        Coverage::None
    } else if partial || !unpriced_children.is_empty() {
        Coverage::Partial
    } else {
        Coverage::Complete
    };
    node.unpriced_children = unpriced_children;
    node.unpriced_names = unpriced_names;
    node.components = Vec::new();
}

fn subtract_fund_allocations(
    node: &mut ResolvedPortfolio,
    allocation_by_fund: &HashMap<String, (Option<Decimal>, Decimal)>,
) {
    if node.children.is_empty() {
        if let Some(fund_code) = &node.fund_code
            && let Some((allocated, remaining)) = allocation_by_fund.get(fund_code)
        {
            if let (Some(value), Some(allocated_value)) = (node.value, allocated) {
                node.value = Some(value - *allocated_value);
            }
            if let Some(capital) = node.remaining_capital {
                node.remaining_capital = Some(capital - *remaining);
            }
        }
        return;
    }
    for child in &mut node.children {
        subtract_fund_allocations(child, allocation_by_fund);
    }
    recompute_aggregate(node);
}

/// Build the top-level `BX Wealth Holdings` tree.
///
/// The existing BX Wealth root becomes the `Lior` person portfolio, with the
/// person's fund values reduced by the amount allocated to Nadav/other person
/// roots. The allocation roots are attached as the remaining children of the
/// synthetic top root so the children sum to the household total.
pub fn combine_holdings_tree(
    mut household: ResolvedPortfolio,
    mut allocation_roots: Vec<ResolvedPortfolio>,
    allocation_by_fund: &HashMap<String, (Option<Decimal>, Decimal)>,
) -> ResolvedPortfolio {
    let top_id = BxId::from_natural_key("portfolio:holding:bx-wealth-holdings").as_uuid();
    subtract_fund_allocations(&mut household, allocation_by_fund);
    household.name = "Lior".to_string();
    household.node_kind = "person".to_string();
    household.parent_id = Some(top_id);
    for allocation in &mut allocation_roots {
        allocation.parent_id = Some(top_id);
    }
    let mut children = Vec::with_capacity(1 + allocation_roots.len());
    children.push(household);
    children.extend(allocation_roots);
    let mut top = ResolvedPortfolio {
        portfolio_id: top_id,
        name: "BX Wealth Holdings".to_string(),
        parent_id: None,
        node_kind: "holding".to_string(),
        strategy: None,
        fund_code: None,
        status: "active".to_string(),
        value: None,
        value_source: Some("aggregate".to_string()),
        value_as_of: None,
        known_at: None,
        remaining_capital: None,
        coverage: Coverage::None,
        unpriced_children: Vec::new(),
        unpriced_names: Vec::new(),
        components: Vec::new(),
        children,
    };
    recompute_aggregate(&mut top);
    top
}

/// Resolve the BX Wealth hierarchy at `(valid_at, known_at)`.
///
/// Nodes with a known inception after the selected date are omitted. Nodes with
/// unknown inception remain visible and may be unvalued.
pub async fn bx_wealth_tree_at(
    pool: &PgPool,
    owner_id: &str,
    valid_at: ValidAt,
    known_at: Option<KnownAt>,
) -> Result<Option<ResolvedPortfolio>, TemporalError> {
    let rows = load_rows(pool, owner_id).await?;
    let as_of_date = valid_at.as_datetime().date_naive();
    let mut included: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.inception_date.is_none_or(|date| date <= as_of_date))
        .map(|(index, _)| index)
        .collect();
    if included.is_empty() {
        return Ok(None);
    }

    let ids: std::collections::HashSet<Uuid> =
        included.iter().map(|index| rows[*index].id).collect();
    let mut by_parent: HashMap<Option<Uuid>, Vec<usize>> = HashMap::new();
    for index in &included {
        let row = &rows[*index];
        if let Some(parent) = row.parent_id
            && !ids.contains(&parent)
        {
            continue;
        }
        by_parent.entry(row.parent_id).or_default().push(*index);
    }
    included.retain(|index| {
        let row = &rows[*index];
        row.parent_id.is_none() || row.parent_id.is_some_and(|parent| ids.contains(&parent))
    });

    let mut depths = HashMap::new();
    for index in &included {
        let mut seen = std::collections::HashSet::new();
        depths.insert(rows[*index].id, depth(rows[*index].id, &rows, &mut seen));
    }
    included
        .sort_by_key(|index| std::cmp::Reverse(depths.get(&rows[*index].id).copied().unwrap_or(0)));

    let mut built: HashMap<Uuid, ResolvedPortfolio> = HashMap::new();
    for index in included {
        let row = &rows[index];
        let child_ids: Vec<Uuid> = by_parent
            .get(&Some(row.id))
            .into_iter()
            .flatten()
            .map(|child| rows[*child].id)
            .filter(|id| built.contains_key(id))
            .collect();
        let node = if child_ids.is_empty() {
            resolved_portfolio_at(
                pool,
                row.id,
                row.name.clone(),
                row.parent_id,
                row.node_kind.clone(),
                row.strategy.clone(),
                row.fund_code.clone(),
                row.status.clone(),
                valid_at,
                known_at,
            )
            .await?
        } else {
            let children: Vec<ResolvedPortfolio> =
                child_ids.iter().filter_map(|id| built.remove(id)).collect();
            Some(aggregate(row, children))
        };
        if let Some(node) = node {
            built.insert(row.id, node);
        }
    }

    let root = rows
        .iter()
        .find(|row| row.parent_id.is_none() && built.contains_key(&row.id))
        .and_then(|row| built.remove(&row.id));
    Ok(root)
}
