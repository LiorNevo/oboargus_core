//! Idempotent bootstrap and legacy adoption for the unified portfolio tree.

use std::collections::HashMap;

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

use crate::bx_wealth::BX_WEALTH_OWNER_SENTINEL;
use crate::bx_wealth::id::BxId;
use crate::domain::id::{DomainId, PortfolioId};
use crate::portfolio_tree::entity::PortfolioTreeRoots;
use crate::portfolio_tree::error::PortfolioTreeError;
use crate::portfolio_tree::id::{RootKey, StarterKey, root_uuid, starter_uuid};

/// Ensure the owner's fixed roots, starter portfolios, and legacy adoptions.
///
/// The operation is idempotent, acquires a per-owner advisory transaction lock,
/// and never rewrites existing portfolio ids, values, or history.
pub async fn ensure_portfolio_tree(
    pool: &PgPool,
    owner_id: &str,
    adopt_bx_sentinel: bool,
    _known_at: DateTime<Utc>,
) -> Result<PortfolioTreeRoots, PortfolioTreeError> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("portfolio-tree:{owner_id}"))
        .execute(&mut *tx)
        .await?;

    let mut roots: HashMap<RootKey, Uuid> = HashMap::new();
    for root in RootKey::all() {
        let id = ensure_root(&mut tx, owner_id, root).await?;
        roots.insert(root, id);
    }
    let nevo_root = *roots
        .get(&RootKey::NevoFamily)
        .ok_or_else(|| PortfolioTreeError::Conflict("missing Nevo Family root".to_string()))?;
    let nadav_root = *roots
        .get(&RootKey::Nadav)
        .ok_or_else(|| PortfolioTreeError::Conflict("missing Nadav root".to_string()))?;
    let ariela_root = *roots
        .get(&RootKey::Ariela)
        .ok_or_else(|| PortfolioTreeError::Conflict("missing Ariela root".to_string()))?;

    let mut starters: HashMap<StarterKey, Uuid> = HashMap::new();
    for starter in StarterKey::all() {
        let parent_id = if let Some(parent) = starter.parent_starter() {
            *starters.get(&parent).ok_or_else(|| {
                PortfolioTreeError::Conflict(format!("missing parent starter for {starter:?}"))
            })?
        } else {
            match starter.root() {
                RootKey::NevoFamily => nevo_root,
                RootKey::Ariela => ariela_root,
                RootKey::Nadav => nadav_root,
            }
        };
        let id = ensure_starter(&mut tx, owner_id, starter, parent_id, adopt_bx_sentinel).await?;
        starters.insert(starter, id);
    }
    let bx_starter = *starters
        .get(&StarterKey::BxWealth)
        .ok_or_else(|| PortfolioTreeError::Conflict("missing BX Wealth starter".to_string()))?;

    // Adopt existing BX portfolio rows for the primary/local sentinel owner.
    if adopt_bx_sentinel {
        let bx_rows: Vec<(Uuid, Option<NaiveDate>)> = sqlx::query_as(
            "SELECT portfolio_id, inception_date FROM bx_wealth_portfolios
             WHERE owner_id = $1",
        )
        .bind(BX_WEALTH_OWNER_SENTINEL)
        .fetch_all(&mut *tx)
        .await?;
        for (portfolio_id, inception_date) in bx_rows {
            if portfolio_id == bx_starter {
                continue;
            }
            if !portfolio_exists(&mut tx, portfolio_id).await? {
                continue;
            }
            sqlx::query(
                "INSERT INTO portfolio_tree_nodes
                    (portfolio_id, owner_id, node_kind, sort_order, is_system, inception_date)
                 VALUES ($1, $2, 'portfolio', 0, FALSE, $3)
                 ON CONFLICT (portfolio_id) DO NOTHING",
            )
            .bind(portfolio_id)
            .bind(owner_id)
            .bind(inception_date)
            .execute(&mut *tx)
            .await?;
        }
    }

    // Adopt legacy allocation portfolios (Nadav's Private Equity etc.).
    let allocation_rows: Vec<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT portfolio_id, kind, parent_portfolio_id
         FROM portfolio_allocations WHERE owner_id = $1",
    )
    .bind(owner_id)
    .fetch_all(&mut *tx)
    .await?;
    for (portfolio_id, kind, parent_portfolio_id) in allocation_rows {
        if portfolio_id == nadav_root {
            continue;
        }
        let parent_id = if kind == "person" {
            nevo_root
        } else {
            parent_portfolio_id.unwrap_or(nadav_root)
        };
        if portfolio_exists(&mut tx, portfolio_id).await? {
            sqlx::query("UPDATE portfolios SET parent_id = COALESCE(parent_id, $2) WHERE id = $1")
                .bind(portfolio_id)
                .bind(parent_id)
                .execute(&mut *tx)
                .await?;
            sqlx::query(
                "INSERT INTO portfolio_tree_nodes
                    (portfolio_id, owner_id, node_kind, sort_order, is_system)
                 VALUES ($1, $2, 'portfolio', 0, FALSE)
                 ON CONFLICT (portfolio_id) DO NOTHING",
            )
            .bind(portfolio_id)
            .bind(owner_id)
            .execute(&mut *tx)
            .await?;
        }
    }

    // Adopt any other existing portfolios owned by this owner (or BX sentinel).
    let orphan_rows: Vec<Uuid> = if adopt_bx_sentinel {
        sqlx::query_scalar(
            "SELECT p.id FROM portfolios p
             LEFT JOIN portfolio_tree_nodes t ON t.portfolio_id = p.id
             WHERE t.portfolio_id IS NULL
               AND (p.created_by = $1 OR p.created_by = $2)",
        )
        .bind(owner_id)
        .bind(BX_WEALTH_OWNER_SENTINEL)
        .fetch_all(&mut *tx)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT p.id FROM portfolios p
             LEFT JOIN portfolio_tree_nodes t ON t.portfolio_id = p.id
             WHERE t.portfolio_id IS NULL AND p.created_by = $1",
        )
        .bind(owner_id)
        .fetch_all(&mut *tx)
        .await?
    };
    for portfolio_id in orphan_rows {
        let parent_id =
            sqlx::query_scalar::<_, Option<Uuid>>("SELECT parent_id FROM portfolios WHERE id = $1")
                .bind(portfolio_id)
                .fetch_optional(&mut *tx)
                .await?
                .flatten()
                .unwrap_or(nevo_root);
        sqlx::query("UPDATE portfolios SET parent_id = $2 WHERE id = $1 AND parent_id IS NULL")
            .bind(portfolio_id)
            .bind(parent_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO portfolio_tree_nodes
                (portfolio_id, owner_id, node_kind, sort_order, is_system)
             VALUES ($1, $2, 'portfolio', 0, FALSE)
             ON CONFLICT (portfolio_id) DO NOTHING",
        )
        .bind(portfolio_id)
        .bind(owner_id)
        .execute(&mut *tx)
        .await?;
    }

    backfill_allocation_sources(&mut tx, owner_id, bx_starter).await?;
    if adopt_bx_sentinel {
        backfill_bx_links(&mut tx, bx_starter).await?;
    }

    tx.commit().await?;
    Ok(PortfolioTreeRoots {
        nevo_family: PortfolioId::from_uuid(nevo_root),
        ariela: PortfolioId::from_uuid(ariela_root),
        nadav: PortfolioId::from_uuid(nadav_root),
    })
}

async fn portfolio_exists(conn: &mut PgConnection, id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM portfolios WHERE id = $1)")
        .bind(id)
        .fetch_one(conn)
        .await
}

async fn ensure_root(
    conn: &mut PgConnection,
    owner_id: &str,
    root: RootKey,
) -> Result<Uuid, PortfolioTreeError> {
    if let Some(id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT portfolio_id FROM portfolio_tree_nodes
         WHERE owner_id = $1 AND root_key = $2",
    )
    .bind(owner_id)
    .bind(root.as_str())
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(id);
    }

    let existing: Option<Uuid> = if root == RootKey::Nadav {
        sqlx::query_scalar(
            "SELECT portfolio_id FROM portfolio_allocations
             WHERE owner_id = $1 AND kind = 'person'
             ORDER BY created_at ASC LIMIT 1",
        )
        .bind(owner_id)
        .fetch_optional(&mut *conn)
        .await?
        .or(sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM portfolios
             WHERE lower(name) = lower($1) AND parent_id IS NULL AND created_by = $2
             ORDER BY created_at ASC LIMIT 1",
        )
        .bind(root.display_name())
        .bind(owner_id)
        .fetch_optional(&mut *conn)
        .await?)
    } else {
        sqlx::query_scalar(
            "SELECT id FROM portfolios
             WHERE lower(name) = lower($1) AND parent_id IS NULL AND created_by = $2
             ORDER BY created_at ASC LIMIT 1",
        )
        .bind(root.display_name())
        .bind(owner_id)
        .fetch_optional(&mut *conn)
        .await?
    };

    let id = existing.unwrap_or_else(|| root_uuid(owner_id, root));
    if portfolio_exists(&mut *conn, id).await? {
        sqlx::query("UPDATE portfolios SET name = $2, parent_id = NULL WHERE id = $1")
            .bind(id)
            .bind(root.display_name())
            .execute(&mut *conn)
            .await?;
    } else {
        sqlx::query(
            "INSERT INTO portfolios (id, name, purpose, created_by, parent_id)
             VALUES ($1, $2, $3, $4, NULL)",
        )
        .bind(id)
        .bind(root.display_name())
        .bind(format!("{} ownership root", root.display_name()))
        .bind(owner_id)
        .execute(&mut *conn)
        .await?;
    }

    sqlx::query(
        "INSERT INTO portfolio_tree_nodes
            (portfolio_id, owner_id, node_kind, root_key, sort_order, is_system)
         VALUES ($1, $2, 'root', $3, $4, TRUE)
         ON CONFLICT (portfolio_id) DO UPDATE
         SET owner_id = EXCLUDED.owner_id,
             node_kind = 'root',
             root_key = EXCLUDED.root_key,
             starter_key = NULL,
             sort_order = EXCLUDED.sort_order,
             is_system = TRUE",
    )
    .bind(id)
    .bind(owner_id)
    .bind(root.as_str())
    .bind(root.sort_order())
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

async fn ensure_starter(
    conn: &mut PgConnection,
    owner_id: &str,
    starter: StarterKey,
    parent_id: Uuid,
    adopt_bx_sentinel: bool,
) -> Result<Uuid, PortfolioTreeError> {
    if let Some(id) = sqlx::query_scalar::<_, Uuid>(
        "SELECT portfolio_id FROM portfolio_tree_nodes
         WHERE owner_id = $1 AND starter_key = $2",
    )
    .bind(owner_id)
    .bind(starter.as_str())
    .fetch_optional(&mut *conn)
    .await?
    {
        return Ok(id);
    }

    let mut adopted_bx_root = false;
    let existing: Option<Uuid> = if starter == StarterKey::BxWealth && adopt_bx_sentinel {
        let bx_root: Option<Uuid> = sqlx::query_scalar(
            "SELECT portfolio_id FROM bx_wealth_portfolios
             WHERE owner_id = $1 AND node_kind = 'root' LIMIT 1",
        )
        .bind(BX_WEALTH_OWNER_SENTINEL)
        .fetch_optional(&mut *conn)
        .await?;
        adopted_bx_root = bx_root.is_some();
        bx_root.or(sqlx::query_scalar::<_, Uuid>(
            "SELECT id FROM portfolios
             WHERE parent_id = $1 AND lower(name) = lower($2) LIMIT 1",
        )
        .bind(parent_id)
        .bind(starter.display_name())
        .fetch_optional(&mut *conn)
        .await?)
    } else {
        sqlx::query_scalar(
            "SELECT id FROM portfolios
             WHERE parent_id = $1 AND lower(name) = lower($2) LIMIT 1",
        )
        .bind(parent_id)
        .bind(starter.display_name())
        .fetch_optional(&mut *conn)
        .await?
    };

    let id = if let Some(id) = existing {
        id
    } else if starter == StarterKey::BxWealth && adopt_bx_sentinel {
        BxId::from_natural_key("portfolio:root").as_uuid()
    } else {
        starter_uuid(owner_id, starter)
    };

    let exists = portfolio_exists(&mut *conn, id).await?;
    if exists {
        let set_name = starter == StarterKey::BxWealth || adopted_bx_root;
        if set_name {
            sqlx::query("UPDATE portfolios SET name = $2, parent_id = $3 WHERE id = $1")
                .bind(id)
                .bind(starter.display_name())
                .bind(parent_id)
                .execute(&mut *conn)
                .await?;
        } else {
            sqlx::query("UPDATE portfolios SET parent_id = COALESCE(parent_id, $2) WHERE id = $1")
                .bind(id)
                .bind(parent_id)
                .execute(&mut *conn)
                .await?;
        }
    } else {
        sqlx::query(
            "INSERT INTO portfolios (id, name, purpose, created_by, parent_id)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(starter.display_name())
        .bind(format!("{} portfolio", starter.display_name()))
        .bind(owner_id)
        .bind(parent_id)
        .execute(&mut *conn)
        .await?;
    }

    sqlx::query(
        "INSERT INTO portfolio_tree_nodes
            (portfolio_id, owner_id, node_kind, starter_key, sort_order, is_system)
         VALUES ($1, $2, 'starter', $3, $4, TRUE)
         ON CONFLICT (portfolio_id) DO UPDATE
         SET owner_id = EXCLUDED.owner_id,
             node_kind = 'starter',
             root_key = NULL,
             starter_key = EXCLUDED.starter_key,
             sort_order = EXCLUDED.sort_order,
             is_system = TRUE",
    )
    .bind(id)
    .bind(owner_id)
    .bind(starter.as_str())
    .bind(starter.sort_order())
    .execute(&mut *conn)
    .await?;
    Ok(id)
}

async fn backfill_allocation_sources(
    conn: &mut PgConnection,
    owner_id: &str,
    bx_starter: Uuid,
) -> Result<(), PortfolioTreeError> {
    let holdings: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT id, fund_code FROM allocation_holdings
         WHERE owner_id = $1 AND source_portfolio_id IS NULL",
    )
    .bind(owner_id)
    .fetch_all(&mut *conn)
    .await?;
    for (holding_id, fund_code) in holdings {
        let fund_owner: Option<Uuid> = if fund_code.trim().is_empty() {
            None
        } else {
            sqlx::query_scalar(
                "SELECT w.portfolio_id FROM bx_wealth_portfolios w
                 JOIN bx_funds f ON f.id = w.fund_id
                 WHERE w.owner_id = $1 AND f.short_code = $2 LIMIT 1",
            )
            .bind(BX_WEALTH_OWNER_SENTINEL)
            .bind(&fund_code)
            .fetch_optional(&mut *conn)
            .await?
        };
        let source = fund_owner.unwrap_or(bx_starter);
        sqlx::query("UPDATE allocation_holdings SET source_portfolio_id = $2 WHERE id = $1")
            .bind(holding_id)
            .bind(source)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

async fn backfill_bx_links(
    conn: &mut PgConnection,
    bx_starter: Uuid,
) -> Result<(), PortfolioTreeError> {
    sqlx::query(
        "UPDATE bx_documents d
         SET portfolio_id = COALESCE(
             (SELECT w.portfolio_id FROM bx_wealth_portfolios w
              WHERE w.fund_id = d.fund_id AND w.owner_id = d.owner_id LIMIT 1),
             $2
         )
         WHERE d.owner_id = $1 AND d.portfolio_id IS NULL",
    )
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .bind(bx_starter)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE bx_tax_records r
         SET portfolio_id = COALESCE(
             (SELECT w.portfolio_id FROM bx_wealth_portfolios w
              WHERE w.fund_id = r.fund_id AND w.owner_id = r.owner_id LIMIT 1),
             $2
         )
         WHERE r.owner_id = $1 AND r.portfolio_id IS NULL",
    )
    .bind(BX_WEALTH_OWNER_SENTINEL)
    .bind(bx_starter)
    .execute(&mut *conn)
    .await?;
    Ok(())
}
