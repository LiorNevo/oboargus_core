//! Runtime application of an encrypted migration package.

use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use serde::Serialize;
use sqlx::PgPool;

use crate::bin_helpers::run_migrations;
use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::id::BxId;
use crate::bx_wealth::migrations::package::{Manifest, read_encrypted, read_identity, sha256_hex};

/// Summary of an apply run.
#[derive(Debug, Clone, Serialize)]
pub struct ApplySummary {
    /// Package version.
    pub package_version: String,
    /// Files applied in this run.
    pub applied: usize,
    /// Files already applied.
    pub skipped: usize,
}

/// Apply a migration package.
pub async fn apply_package(
    pool: &PgPool,
    package_dir: &Path,
    identity_path: &Path,
) -> Result<ApplySummary, BxWealthError> {
    let manifest = Manifest::read_json(&package_dir.join("manifest.json"))?;
    let identity = Arc::new(read_identity(identity_path)?);
    run_migrations(pool)
        .await
        .map_err(|error| BxWealthError::StorageFailure(error.to_string()))?;
    let marker: Option<String> = sqlx::query_scalar(
        "SELECT version FROM bx_wealth_schema_marker ORDER BY applied_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    if marker.as_deref() != Some(manifest.schema_version.as_str()) {
        return Err(BxWealthError::SchemaMismatch {
            expected: manifest.schema_version.clone(),
            actual: marker.unwrap_or_else(|| "missing".to_string()),
        });
    }

    let migration_set_id =
        BxId::from_natural_key(&format!("migration-set:{}", manifest.package_version)).as_uuid();
    sqlx::query(
        r#"INSERT INTO bx_approved_datasets
              (id, owner_id, version, corpus_fingerprint, record_counts, totals,
               source_run_id, approved_at, approved_by)
           VALUES ($1, $2, $3, $4, $5, $6, NULL, $7, $8)
           ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(manifest.dataset_id)
    .bind(&manifest.owner_sentinel)
    .bind(manifest.dataset_version)
    .bind(&manifest.corpus_fingerprint)
    .bind(&manifest.counts)
    .bind(&manifest.totals)
    .bind(manifest.approved_at)
    .bind(&manifest.approved_by)
    .execute(pool)
    .await?;

    let manifest_json = serde_json::to_value(&manifest)?;
    sqlx::query(
        r#"INSERT INTO bx_migration_sets
              (id, owner_id, dataset_id, package_version, schema_version,
               corpus_fingerprint, status, manifest, generated_at)
           VALUES ($1, $2, $3, $4, $5, $6, 'generated', $7, $8)
           ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(migration_set_id)
    .bind(&manifest.owner_sentinel)
    .bind(manifest.dataset_id)
    .bind(&manifest.package_version)
    .bind(&manifest.schema_version)
    .bind(&manifest.corpus_fingerprint)
    .bind(&manifest_json)
    .bind(manifest.approved_at)
    .execute(pool)
    .await?;
    let mut applied = 0;
    let mut skipped = 0;
    for file in &manifest.files {
        if file.kind == "schema" {
            let path = package_dir.join(&file.path);
            let actual = crate::bx_wealth::migrations::package::sha256_file(&path)?;
            if actual != file.plaintext_sha256 {
                return Err(BxWealthError::ChecksumMismatch {
                    subject: file.path.clone(),
                    expected: file.plaintext_sha256.clone(),
                    actual,
                });
            }
            sqlx::query(
                "UPDATE bx_migration_files SET status = 'applied', applied_at = NOW()
                 WHERE migration_set_id = $1 AND ordinal = $2 AND kind = 'schema'",
            )
            .bind(migration_set_id)
            .bind(file.ordinal)
            .execute(pool)
            .await?;
            skipped += 1;
            continue;
        }
        let plaintext_sha = file.plaintext_sha256.clone();
        let ciphertext_sha = file.ciphertext_sha256.clone();
        let already: Option<(String, String)> = sqlx::query_as(
            "SELECT plaintext_sha256, ciphertext_sha256 FROM _bx_wealth_seed_migrations WHERE package_version = $1 AND file_path = $2",
        )
        .bind(&manifest.package_version)
        .bind(&file.path)
        .fetch_optional(pool)
        .await?;
        if let Some((existing_plain, existing_cipher)) = already {
            if existing_plain == plaintext_sha
                && ciphertext_sha.as_deref() == Some(existing_cipher.as_str())
            {
                skipped += 1;
                continue;
            }
            return Err(BxWealthError::ChecksumMismatch {
                subject: file.path.clone(),
                expected: plaintext_sha,
                actual: existing_plain,
            });
        }
        let path = package_dir.join(&file.path);
        let plaintext =
            read_encrypted(&path, &plaintext_sha, ciphertext_sha.as_deref(), &identity)?;
        let sql = String::from_utf8(plaintext.clone()).map_err(|error| {
            BxWealthError::PackageInvalid(format!("{} is not UTF-8: {error}", file.path))
        })?;
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO _bx_wealth_seed_migrations
                  (package_version, file_path, plaintext_sha256, ciphertext_sha256, migration_set_id)
               VALUES ($1, $2, $3, $4, $5)"#,
        )
        .bind(&manifest.package_version)
        .bind(&file.path)
        .bind(&plaintext_sha)
        .bind(ciphertext_sha.unwrap_or_default())
        .bind(migration_set_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        sqlx::query(
            "UPDATE bx_migration_files SET status = 'applied', applied_at = NOW()
             WHERE migration_set_id = $1 AND ordinal = $2 AND kind = $3",
        )
        .bind(migration_set_id)
        .bind(file.ordinal)
        .bind(&file.kind)
        .execute(pool)
        .await?;
        applied += 1;
    }

    crate::bx_wealth::temporal_backfill::project_bx_temporal(pool)
        .await
        .map_err(|error| BxWealthError::StorageFailure(error.to_string()))?;

    sqlx::query("UPDATE bx_migration_sets SET status = 'applied', applied_at = $2 WHERE id = $1")
        .bind(migration_set_id)
        .bind(Utc::now())
        .execute(pool)
        .await?;
    Ok(ApplySummary {
        package_version: manifest.package_version,
        applied,
        skipped,
    })
}

/// Verify a package without applying it.
pub fn verify_package_hashes(
    package_dir: &Path,
    identity_path: &Path,
) -> Result<usize, BxWealthError> {
    let manifest = Manifest::read_json(&package_dir.join("manifest.json"))?;
    let identity = read_identity(identity_path)?;
    let mut checked = 0;
    for file in &manifest.files {
        let path = package_dir.join(&file.path);
        if file.kind == "schema" {
            let actual = crate::bx_wealth::migrations::package::sha256_file(&path)?;
            if actual != file.plaintext_sha256 {
                return Err(BxWealthError::ChecksumMismatch {
                    subject: file.path.clone(),
                    expected: file.plaintext_sha256.clone(),
                    actual,
                });
            }
            checked += 1;
            continue;
        }
        let plaintext = read_encrypted(
            &path,
            &file.plaintext_sha256,
            file.ciphertext_sha256.as_deref(),
            &identity,
        )?;
        if sha256_hex(&plaintext) != file.plaintext_sha256 {
            return Err(BxWealthError::ChecksumMismatch {
                subject: file.path.clone(),
                expected: file.plaintext_sha256.clone(),
                actual: sha256_hex(&plaintext),
            });
        }
        checked += 1;
    }
    Ok(checked)
}
