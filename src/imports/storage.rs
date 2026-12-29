//! Owner-scoped content-addressed upload storage.

use chrono::Utc;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::bx_wealth::migrations::package;
use crate::imports::detect::{UploadLimits, validate_upload};
use crate::imports::error::{ImportError, ImportResult};

/// Runtime storage configuration.
#[derive(Debug, Clone, Default)]
pub struct StorageConfig {
    /// age recipient public key.
    pub recipient: String,
    /// age identity secret key.
    pub identity: String,
    /// Allowed MIME types.
    pub allowed_mime_types: Vec<String>,
    /// Upload limits.
    pub limits: UploadLimits,
}

impl StorageConfig {
    /// Whether encryption credentials are configured.
    pub fn is_configured(&self) -> bool {
        !self.recipient.trim().is_empty() && !self.identity.trim().is_empty()
    }

    /// Require encryption credentials.
    pub fn require_configured(&self) -> ImportResult<()> {
        if self.is_configured() {
            Ok(())
        } else {
            Err(ImportError::NotConfigured(
                "IMPORT_AGE_RECIPIENT and IMPORT_AGE_IDENTITY_FILE must be configured",
            ))
        }
    }
}

/// Result of storing an upload.
#[derive(Debug, Clone)]
pub struct StoredUpload {
    /// File id.
    pub file_id: Uuid,
    /// Plaintext SHA-256.
    pub sha256: String,
    /// Size in bytes.
    pub size_bytes: i64,
    /// Validated MIME type.
    pub mime_type: String,
    /// File status.
    pub status: String,
    /// Duplicate file id, when the content already existed.
    pub duplicate_of: Option<Uuid>,
}

/// Store one uploaded file.
pub async fn store_upload(
    pool: &PgPool,
    config: &StorageConfig,
    owner_id: &str,
    session_id: Uuid,
    filename: &str,
    declared_mime: Option<&str>,
    bytes: &[u8],
) -> ImportResult<StoredUpload> {
    config.require_configured()?;
    let mime = validate_upload(
        filename,
        declared_mime,
        bytes,
        &config.allowed_mime_types,
        config.limits,
    )?;
    let sha256 = hex::encode(Sha256::digest(bytes));
    // The (session_id, sha256) constraint makes a retry inside the same
    // session a duplicate, not an insert error.
    let same_session: Option<(Uuid, String, i64)> = sqlx::query_as(
        "SELECT id, validated_mime_type, size_bytes FROM import_files
         WHERE session_id = $1 AND sha256 = $2",
    )
    .bind(session_id)
    .bind(&sha256)
    .fetch_optional(pool)
    .await?;
    if let Some((file_id, mime, size_bytes)) = same_session {
        return Ok(StoredUpload {
            file_id,
            sha256,
            size_bytes,
            mime_type: mime,
            status: "duplicate".to_string(),
            duplicate_of: Some(file_id),
        });
    }
    let duplicate: Option<Uuid> = sqlx::query_scalar(
        "SELECT f.id FROM import_files f
         JOIN import_sessions s ON s.id = f.session_id
         WHERE f.owner_id = $1 AND f.sha256 = $2 AND f.deleted_at IS NULL
           AND s.status NOT IN ('discarded', 'failed')
           AND f.status NOT IN ('duplicate', 'failed', 'unsupported', 'deleted')
         ORDER BY f.created_at LIMIT 1",
    )
    .bind(owner_id)
    .bind(&sha256)
    .fetch_optional(pool)
    .await?;
    let file_id = Uuid::new_v4();
    let storage_key = format!("sha256:{sha256}");
    let display = display_filename(filename);
    let status = if duplicate.is_some() {
        "duplicate"
    } else {
        "stored"
    };
    let reason = duplicate.map(|id| format!("duplicate of file {id}"));
    let mut tx = pool.begin().await?;
    sqlx::query(
        r#"INSERT INTO import_files
              (id, session_id, owner_id, original_filename, display_filename,
               sha256, size_bytes, detected_mime_type, validated_mime_type,
               storage_key, status, reason, duplicate_of)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $8, $9, $10, $11, $12)"#,
    )
    .bind(file_id)
    .bind(session_id)
    .bind(owner_id)
    .bind(filename)
    .bind(&display)
    .bind(&sha256)
    .bind(bytes.len() as i64)
    .bind(&mime)
    .bind(&storage_key)
    .bind(status)
    .bind(&reason)
    .bind(duplicate)
    .execute(&mut *tx)
    .await?;
    if duplicate.is_none() {
        let ciphertext = package::encrypt(bytes, &config.recipient)
            .map_err(|error| ImportError::Encryption(error.to_string()))?;
        sqlx::query(
            r#"INSERT INTO import_file_contents
                  (id, file_id, ciphertext, encryption_format,
                   plaintext_sha256, size_bytes)
               VALUES ($1, $2, $3, 'age', $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(file_id)
        .bind(ciphertext)
        .bind(&sha256)
        .bind(bytes.len() as i64)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(StoredUpload {
        file_id,
        sha256,
        size_bytes: bytes.len() as i64,
        mime_type: mime,
        status: status.to_string(),
        duplicate_of: duplicate,
    })
}

/// Read and decrypt one stored file.
pub async fn read_upload(
    pool: &PgPool,
    config: &StorageConfig,
    owner_id: &str,
    file_id: Uuid,
) -> ImportResult<Vec<u8>> {
    config.require_configured()?;
    let row: Option<(Vec<u8>, Option<chrono::DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT c.ciphertext, f.deleted_at
           FROM import_files f
           JOIN import_file_contents c ON c.file_id = f.id
           WHERE f.id = $1 AND f.owner_id = $2"#,
    )
    .bind(file_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?;
    let Some((ciphertext, deleted_at)) = row else {
        return Err(ImportError::NotFound(format!("uploaded file {file_id}")));
    };
    if deleted_at.is_some() {
        return Err(ImportError::NotFound(format!("uploaded file {file_id}")));
    }
    package::decrypt(&ciphertext, &config.identity)
        .map_err(|error| ImportError::Encryption(error.to_string()))
}

/// Audit an owner-initiated file deletion.
pub async fn delete_upload(pool: &PgPool, owner_id: &str, file_id: Uuid) -> ImportResult<()> {
    let changed = sqlx::query(
        "UPDATE import_files SET status = 'deleted', deleted_at = NOW()
         WHERE id = $1 AND owner_id = $2 AND deleted_at IS NULL",
    )
    .bind(file_id)
    .bind(owner_id)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(ImportError::NotFound(format!("uploaded file {file_id}")));
    }
    crate::documents::index::remove_source_mapping(
        pool,
        owner_id,
        crate::documents::model::SOURCE_KIND_IMPORT_FILE,
        file_id,
    )
    .await
    .map_err(|error| ImportError::Storage(error.to_string()))?;
    Ok(())
}

/// Mask long digit runs (account numbers) in a filename for display.
pub fn display_filename(filename: &str) -> String {
    let chars: Vec<char> = filename.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if chars[index].is_ascii_digit() {
            let start = index;
            while index < chars.len() && chars[index].is_ascii_digit() {
                index += 1;
            }
            if index - start >= 5 {
                out.push_str("[account]");
            } else {
                out.extend(&chars[start..index]);
            }
        } else {
            out.push(chars[index]);
            index += 1;
        }
    }
    out
}
