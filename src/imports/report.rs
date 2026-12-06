//! Import commit and session report helpers.

use sqlx::PgPool;
use uuid::Uuid;

use crate::imports::canonical::CommitReport;
use crate::imports::error::{ImportError, ImportResult};

/// Load a commit report.
pub async fn get_commit(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> ImportResult<CommitReport> {
    let row: Option<(
        Uuid,
        Uuid,
        String,
        serde_json::Value,
        serde_json::Value,
        chrono::DateTime<chrono::Utc>,
    )> = sqlx::query_as(
        r#"SELECT id, session_id, status, counts, totals, committed_at
           FROM import_commits WHERE session_id = $1 AND owner_id = $2
           ORDER BY committed_at DESC LIMIT 1"#,
    )
    .bind(session_id)
    .bind(owner_id)
    .fetch_optional(pool)
    .await?;
    let Some((commit_id, session_id, status, counts, totals, committed_at)) = row else {
        return Err(ImportError::NotFound(format!(
            "commit for session {session_id}"
        )));
    };
    // Older rows stored only the record-type map under `counts`; accept both
    // shapes so historical commit reports stay readable.
    let counts = serde_json::from_value::<crate::imports::canonical::CommitCounts>(counts.clone())
        .unwrap_or_else(|_| crate::imports::canonical::CommitCounts {
            records: counts
                .as_object()
                .map(|object| {
                    object
                        .iter()
                        .filter_map(|(key, value)| value.as_u64().map(|value| (key.clone(), value)))
                        .collect()
                })
                .unwrap_or_default(),
            ..Default::default()
        });
    Ok(CommitReport {
        session_id,
        commit_id,
        status,
        counts,
        totals,
        committed_at,
    })
}
