//! Verification for applied datasets and migration packages.

use std::path::Path;

use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::migrations::runner::verify_package_hashes;

/// Counts produced by a verification pass.
#[derive(Debug, Clone, Serialize)]
pub struct VerifySummary {
    /// Package files checked.
    pub package_files: usize,
    /// Documents in the dataset.
    pub documents: i64,
    /// Funds.
    pub funds: i64,
    /// Portfolio nodes.
    pub portfolios: i64,
    /// Contributions.
    pub contributions: i64,
    /// Distributions.
    pub distributions: i64,
    /// Valuation snapshots.
    pub valuations: i64,
}

/// Verify a package's hashes and, when a dataset id is supplied, its database
/// rows and document content.
pub async fn verify_dataset(
    pool: &PgPool,
    dataset_id: Uuid,
    package_dir: Option<&Path>,
    identity_path: Option<&Path>,
) -> Result<VerifySummary, BxWealthError> {
    let package_files = match (package_dir, identity_path) {
        (Some(package), Some(identity)) => verify_package_hashes(package, identity)?,
        _ => 0,
    };
    let documents: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bx_documents WHERE dataset_id = $1")
            .bind(dataset_id)
            .fetch_one(pool)
            .await?;
    let funds: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bx_funds")
        .fetch_one(pool)
        .await?;
    let portfolios: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bx_wealth_portfolios")
        .fetch_one(pool)
        .await?;
    let contributions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bx_contributions WHERE dataset_id = $1")
            .bind(dataset_id)
            .fetch_one(pool)
            .await?;
    let distributions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bx_distributions WHERE dataset_id = $1")
            .bind(dataset_id)
            .fetch_one(pool)
            .await?;
    let valuations: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM bx_valuation_snapshots WHERE dataset_id = $1")
            .bind(dataset_id)
            .fetch_one(pool)
            .await?;

    let content_rows: Vec<(Uuid, String, Vec<u8>)> = sqlx::query_as(
        "SELECT d.id, d.sha256, c.content
         FROM bx_documents d JOIN bx_document_content c ON c.document_id = d.id
         WHERE d.dataset_id = $1",
    )
    .bind(dataset_id)
    .fetch_all(pool)
    .await?;
    for (id, expected, content) in content_rows {
        let actual = hex::encode(Sha256::digest(&content));
        if actual != expected {
            return Err(BxWealthError::ChecksumMismatch {
                subject: format!("document {id}"),
                expected,
                actual,
            });
        }
    }

    Ok(VerifySummary {
        package_files,
        documents,
        funds,
        portfolios,
        contributions,
        distributions,
        valuations,
    })
}
