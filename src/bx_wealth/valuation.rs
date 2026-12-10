//! BX Wealth portfolio valuation at a selected instant.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{FromRow, PgPool};
use uuid::Uuid;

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
