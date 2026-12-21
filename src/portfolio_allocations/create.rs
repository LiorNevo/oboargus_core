//! Ensure the person portfolio and its first sub-portfolio exist.

use chrono::{DateTime, Utc};
use sqlx::PgPool;
use uuid::Uuid;

use crate::domain::id::DomainId;
use crate::domain::portfolio::{NewPortfolio, create_portfolio};
use crate::imports::error::{ImportError, ImportResult};

use super::entity::{AllocationTarget, BENEFICIARY, PERSON_PORTFOLIO, SOURCE_TYPE, SUB_PORTFOLIO};

fn natural_key(kind: &str, name: &str) -> String {
    format!("nadav:{kind}:{name}")
}

/// Return the existing allocation portfolios, creating them once if absent.
pub async fn ensure_portfolios(
    pool: &PgPool,
    owner_id: &str,
    known_at: DateTime<Utc>,
) -> ImportResult<()> {
    let person_key = natural_key("person", PERSON_PORTFOLIO);
    let sub_key = natural_key("sub_portfolio", SUB_PORTFOLIO);
    let existing: Vec<(String, Uuid)> = sqlx::query_as(
        "SELECT natural_key, portfolio_id FROM portfolio_allocations
         WHERE owner_id = $1 AND natural_key = ANY($2)",
    )
    .bind(owner_id)
    .bind(vec![person_key.clone(), sub_key.clone()])
    .fetch_all(pool)
    .await?;
    let person = existing
        .iter()
        .find(|(key, _)| key == &person_key)
        .map(|(_, id)| *id);
    let sub = existing
        .iter()
        .find(|(key, _)| key == &sub_key)
        .map(|(_, id)| *id);
    if person.is_some() && sub.is_some() {
        return Ok(());
    }
    let person_id = match person {
        Some(id) => id,
        None => create_person(pool, owner_id).await?,
    };
    let sub_id = match sub {
        Some(id) => id,
        None => create_portfolio(
            pool,
            NewPortfolio {
                name: SUB_PORTFOLIO.to_string(),
                purpose: format!("{BENEFICIARY} {SOURCE_TYPE} allocation"),
                created_by: owner_id.to_string(),
                parent_id: Some(crate::domain::id::PortfolioId::from_uuid(person_id)),
            },
        )
        .await
        .map_err(|error| ImportError::Validation(error.to_string()))?
        .id()
        .as_uuid(),
    };
    classify(
        pool,
        owner_id,
        person_id,
        None,
        "person",
        &person_key,
        known_at,
    )
    .await?;
    classify(
        pool,
        owner_id,
        sub_id,
        Some(person_id),
        "sub_portfolio",
        &sub_key,
        known_at,
    )
    .await?;
    Ok(())
}

/// List the portfolios the owner can allocate to.
pub async fn list_targets(pool: &PgPool, owner_id: &str) -> ImportResult<Vec<AllocationTarget>> {
    let rows: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT a.portfolio_id, p.name, a.kind, a.parent_portfolio_id
           FROM portfolio_allocations a JOIN portfolios p ON p.id = a.portfolio_id
           WHERE a.owner_id = $1 ORDER BY a.kind, p.name"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(portfolio_id, name, kind, parent_portfolio_id)| AllocationTarget {
                portfolio_id,
                name,
                kind,
                parent_portfolio_id,
            },
        )
        .collect())
}

async fn create_person(pool: &PgPool, owner_id: &str) -> ImportResult<Uuid> {
    let portfolio = create_portfolio(
        pool,
        NewPortfolio {
            name: PERSON_PORTFOLIO.to_string(),
            purpose: format!("Allocation to {BENEFICIARY}"),
            created_by: owner_id.to_string(),
            parent_id: None,
        },
    )
    .await
    .map_err(|error| ImportError::Validation(error.to_string()))?;
    Ok(portfolio.id().as_uuid())
}

#[allow(clippy::too_many_arguments)]
async fn classify(
    pool: &PgPool,
    owner_id: &str,
    portfolio_id: Uuid,
    parent: Option<Uuid>,
    kind: &str,
    key: &str,
    known_at: DateTime<Utc>,
) -> ImportResult<()> {
    sqlx::query(
        r#"INSERT INTO portfolio_allocations
              (portfolio_id, owner_id, beneficiary, kind, parent_portfolio_id,
               source_type, natural_key, knowledge_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (portfolio_id) DO NOTHING"#,
    )
    .bind(portfolio_id)
    .bind(owner_id)
    .bind(BENEFICIARY)
    .bind(kind)
    .bind(parent)
    .bind(SOURCE_TYPE)
    .bind(key)
    .bind(known_at)
    .execute(pool)
    .await?;
    Ok(())
}
