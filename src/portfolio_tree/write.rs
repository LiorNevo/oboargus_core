//! Owner-scoped portfolio tree writes and target listing.

use std::collections::HashMap;

use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::domain::id::new_uuid;
use crate::portfolio_tree::entity::{
    CreatePortfolioNode, PathSegment, PortfolioTarget, PortfolioWriteResult, UpdatePortfolioNode,
};
use crate::portfolio_tree::error::PortfolioTreeError;

/// Reject empty names and validate a new/renamed portfolio.
fn validate_name(name: &str) -> Result<String, PortfolioTreeError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(PortfolioTreeError::Validation(
            "portfolio name is required".to_string(),
        ));
    }
    if trimmed.chars().count() > 200 {
        return Err(PortfolioTreeError::Validation(
            "portfolio name is too long".to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

async fn sibling_name_exists(
    conn: &mut PgConnection,
    owner_id: &str,
    parent_id: Uuid,
    name: &str,
    exclude_id: Option<Uuid>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM portfolios p
            JOIN portfolio_tree_nodes t ON t.portfolio_id = p.id
            WHERE t.owner_id = $1 AND p.parent_id = $2
              AND lower(p.name) = lower($3)
              AND ($4::uuid IS NULL OR p.id <> $4)
        )",
    )
    .bind(owner_id)
    .bind(parent_id)
    .bind(name)
    .bind(exclude_id)
    .fetch_one(conn)
    .await
}

async fn path_for(
    conn: &mut PgConnection,
    portfolio_id: Uuid,
) -> Result<Vec<PathSegment>, sqlx::Error> {
    let rows: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "WITH RECURSIVE ancestors AS (
            SELECT id, name, parent_id FROM portfolios WHERE id = $1
            UNION ALL
            SELECT p.id, p.name, p.parent_id
            FROM portfolios p JOIN ancestors a ON p.id = a.parent_id
        )
        SELECT id, name, parent_id FROM ancestors",
    )
    .bind(portfolio_id)
    .fetch_all(conn)
    .await?;
    let mut map: HashMap<Uuid, (String, Option<Uuid>)> = rows
        .into_iter()
        .map(|(id, name, parent)| (id, (name, parent)))
        .collect();
    let mut path = Vec::new();
    let mut cursor = Some(portfolio_id);
    while let Some(id) = cursor {
        if let Some((name, parent)) = map.remove(&id) {
            path.push(PathSegment {
                portfolio_id: id,
                name,
            });
            cursor = parent;
        } else {
            break;
        }
    }
    path.reverse();
    Ok(path)
}

/// Create a child portfolio under an existing node in the owner's tree.
pub async fn create_portfolio_node(
    pool: &PgPool,
    owner_id: &str,
    input: CreatePortfolioNode,
) -> Result<PortfolioWriteResult, PortfolioTreeError> {
    let name = validate_name(&input.name)?;
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("portfolio-tree:{owner_id}"))
        .execute(&mut *tx)
        .await?;

    let parent_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM portfolio_tree_nodes t
            WHERE t.portfolio_id = $1 AND t.owner_id = $2
        )",
    )
    .bind(input.parent_id)
    .bind(owner_id)
    .fetch_one(&mut *tx)
    .await?;
    if !parent_exists {
        return Err(PortfolioTreeError::NotFound(
            "parent portfolio not found in owner tree".to_string(),
        ));
    }
    if sibling_name_exists(&mut tx, owner_id, input.parent_id, &name, None).await? {
        return Err(PortfolioTreeError::Conflict(
            "a sibling portfolio with this name already exists".to_string(),
        ));
    }

    let id = new_uuid();
    let purpose = input
        .purpose
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| format!("{name} portfolio"));
    sqlx::query(
        "INSERT INTO portfolios (id, name, purpose, created_by, parent_id)
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(&name)
    .bind(&purpose)
    .bind(owner_id)
    .bind(input.parent_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO portfolio_tree_nodes
            (portfolio_id, owner_id, node_kind, sort_order, is_system)
         VALUES ($1, $2, 'portfolio', 0, FALSE)",
    )
    .bind(id)
    .bind(owner_id)
    .execute(&mut *tx)
    .await?;
    let path = path_for(&mut tx, id).await?;
    tx.commit().await?;
    Ok(PortfolioWriteResult {
        portfolio_id: id,
        name,
        purpose,
        parent_id: Some(input.parent_id),
        path,
    })
}

/// Rename or move an existing non-root portfolio in the owner's tree.
pub async fn update_portfolio_node(
    pool: &PgPool,
    owner_id: &str,
    portfolio_id: Uuid,
    patch: UpdatePortfolioNode,
) -> Result<PortfolioWriteResult, PortfolioTreeError> {
    if patch.name.is_none() && patch.purpose.is_none() && patch.parent_id.is_none() {
        return Err(PortfolioTreeError::Validation(
            "at least one of name, purpose, or parent_id is required".to_string(),
        ));
    }
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("portfolio-tree:{owner_id}"))
        .execute(&mut *tx)
        .await?;

    let current: Option<(String, String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT t.node_kind, p.name, p.purpose, p.parent_id
         FROM portfolio_tree_nodes t JOIN portfolios p ON p.id = t.portfolio_id
         WHERE t.portfolio_id = $1 AND t.owner_id = $2",
    )
    .bind(portfolio_id)
    .bind(owner_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((node_kind, current_name, current_purpose, current_parent)) = current else {
        return Err(PortfolioTreeError::NotFound(
            "portfolio not found in owner tree".to_string(),
        ));
    };
    if node_kind == "root" {
        return Err(PortfolioTreeError::Forbidden(
            "root portfolios cannot be renamed or moved".to_string(),
        ));
    }

    let name = match patch.name {
        Some(value) => validate_name(&value)?,
        None => current_name.clone(),
    };
    let purpose = patch
        .purpose
        .map(|value| value.trim().to_string())
        .unwrap_or(current_purpose.clone());
    let parent_id = patch.parent_id.or(current_parent);
    let Some(parent_id) = parent_id else {
        return Err(PortfolioTreeError::Validation(
            "portfolio must have a parent".to_string(),
        ));
    };

    if parent_id == portfolio_id {
        return Err(PortfolioTreeError::Validation(
            "a portfolio cannot be its own parent".to_string(),
        ));
    }
    let parent_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(
            SELECT 1 FROM portfolio_tree_nodes
            WHERE portfolio_id = $1 AND owner_id = $2
        )",
    )
    .bind(parent_id)
    .bind(owner_id)
    .fetch_one(&mut *tx)
    .await?;
    if !parent_exists {
        return Err(PortfolioTreeError::NotFound(
            "parent portfolio not found in owner tree".to_string(),
        ));
    }
    let creates_cycle: bool = sqlx::query_scalar(
        "WITH RECURSIVE descendants AS (
            SELECT id FROM portfolios WHERE id = $1
            UNION ALL
            SELECT p.id FROM portfolios p JOIN descendants d ON p.parent_id = d.id
        )
        SELECT EXISTS(SELECT 1 FROM descendants WHERE id = $2)",
    )
    .bind(portfolio_id)
    .bind(parent_id)
    .fetch_one(&mut *tx)
    .await?;
    if creates_cycle {
        return Err(PortfolioTreeError::Validation(
            "cannot move a portfolio under itself or its descendant".to_string(),
        ));
    }
    if sibling_name_exists(&mut tx, owner_id, parent_id, &name, Some(portfolio_id)).await? {
        return Err(PortfolioTreeError::Conflict(
            "a sibling portfolio with this name already exists".to_string(),
        ));
    }

    sqlx::query("UPDATE portfolios SET name = $2, purpose = $3, parent_id = $4 WHERE id = $1")
        .bind(portfolio_id)
        .bind(&name)
        .bind(&purpose)
        .bind(parent_id)
        .execute(&mut *tx)
        .await?;
    let path = path_for(&mut tx, portfolio_id).await?;
    tx.commit().await?;
    Ok(PortfolioWriteResult {
        portfolio_id,
        name,
        purpose,
        parent_id: Some(parent_id),
        path,
    })
}

/// Flatten every node in the owner's tree with full path, ordered by path/name.
pub async fn list_portfolio_targets(
    pool: &PgPool,
    owner_id: &str,
) -> Result<Vec<PortfolioTarget>, PortfolioTreeError> {
    #[derive(sqlx::FromRow)]
    struct TargetRow {
        portfolio_id: Uuid,
        name: String,
        parent_id: Option<Uuid>,
        derived_kind: String,
    }
    let rows: Vec<TargetRow> = sqlx::query_as(
        "SELECT p.id AS portfolio_id, p.name, p.parent_id,
                CASE
                  WHEN t.node_kind = 'root' THEN 'root'
                  WHEN t.node_kind = 'starter' THEN 'starter'
                  WHEN b.node_kind IN ('strategy', 'fund', 'corporate_equity')
                       THEN b.node_kind
                  WHEN pa.kind = 'sub_portfolio' THEN 'sub_portfolio'
                  ELSE 'portfolio'
                END AS derived_kind
         FROM portfolio_tree_nodes t
         JOIN portfolios p ON p.id = t.portfolio_id
         LEFT JOIN bx_wealth_portfolios b ON b.portfolio_id = t.portfolio_id
         LEFT JOIN portfolio_allocations pa ON pa.portfolio_id = t.portfolio_id
         WHERE t.owner_id = $1
         ORDER BY p.name, p.id",
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;

    let by_id: HashMap<Uuid, (String, Option<Uuid>)> = rows
        .iter()
        .map(|row| (row.portfolio_id, (row.name.clone(), row.parent_id)))
        .collect();
    let mut targets = Vec::with_capacity(rows.len());
    for row in rows {
        let mut path = Vec::new();
        let mut cursor = Some(row.portfolio_id);
        let mut guard = 0;
        while let Some(id) = cursor {
            guard += 1;
            if guard > 10_000 {
                break;
            }
            if let Some((name, parent)) = by_id.get(&id) {
                path.push(PathSegment {
                    portfolio_id: id,
                    name: name.clone(),
                });
                cursor = *parent;
            } else {
                break;
            }
        }
        path.reverse();
        targets.push(PortfolioTarget {
            portfolio_id: row.portfolio_id,
            name: row.name,
            node_kind: row.derived_kind.clone(),
            kind: row.derived_kind,
            parent_portfolio_id: row.parent_id,
            path,
        });
    }
    targets.sort_by(|a, b| {
        let ap: Vec<String> = a.path.iter().map(|s| s.name.clone()).collect();
        let bp: Vec<String> = b.path.iter().map(|s| s.name.clone()).collect();
        ap.cmp(&bp).then(a.portfolio_id.cmp(&b.portfolio_id))
    });
    Ok(targets)
}
