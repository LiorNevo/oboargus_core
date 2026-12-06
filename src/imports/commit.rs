//! Transactional commit of an approved import session.

use std::collections::HashSet;

use chrono::Utc;
use sqlx::PgPool;
use uuid::Uuid;

use crate::imports::canonical::{CommitCounts, CommitReport};
use crate::imports::error::{ImportError, ImportResult};
use crate::imports::session::{get_session, list_documents, list_exceptions, list_records};

/// Commit approved and staged records for a session.
pub async fn commit_session(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> ImportResult<CommitReport> {
    let session = get_session(pool, owner_id, session_id).await?;
    if !matches!(session.status.as_str(), "review" | "partial") {
        return Err(ImportError::Conflict(format!(
            "session {session_id} is not ready to commit"
        )));
    }
    let exceptions = list_exceptions(pool, session_id).await?;
    let blocking = exceptions
        .iter()
        .filter(|exception| exception.status == "open" && exception.severity == "blocking")
        .count();
    if blocking > 0 {
        return Err(ImportError::Validation(format!(
            "{blocking} blocking exception(s) remain"
        )));
    }
    let records = list_records(pool, session_id).await?;
    let excluded_documents: HashSet<Uuid> = list_documents(pool, session_id)
        .await?
        .into_iter()
        .filter(|document| document.status == "excluded")
        .map(|document| document.id)
        .collect();
    let mut counts = CommitCounts::default();
    let commit_id = Uuid::new_v4();
    let mut tx = pool.begin().await?;
    // Claim the session inside the same transaction as the writes so two
    // concurrent commits cannot both apply the staged records.
    let claimed = sqlx::query(
        "UPDATE import_sessions SET status = 'committing', phase = 'commit'
         WHERE id = $1 AND owner_id = $2 AND status IN ('review', 'partial')",
    )
    .bind(session_id)
    .bind(owner_id)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if claimed == 0 {
        return Err(ImportError::Conflict(format!(
            "session {session_id} is not ready to commit"
        )));
    }
    for record in records {
        if record
            .document_id
            .is_some_and(|id| excluded_documents.contains(&id))
        {
            sqlx::query(
                "UPDATE import_records SET status = 'excluded', reason = 'source document excluded'
                 WHERE id = $1",
            )
            .bind(record.id)
            .execute(&mut *tx)
            .await?;
            counts.skipped += 1;
            continue;
        }
        if !matches!(record.status.as_str(), "staged" | "approved") {
            counts.skipped += 1;
            continue;
        }
        let target_id = record.target_entity_id.unwrap_or(record.id);
        sqlx::query(
            r#"UPDATE import_records
               SET status = 'committed', target_entity_id = $2,
                   target_entity_type = COALESCE(target_entity_type, 'import_record')
               WHERE id = $1"#,
        )
        .bind(record.id)
        .bind(target_id)
        .execute(&mut *tx)
        .await?;
        *counts
            .records
            .entry(record.record_type.clone())
            .or_insert(0) += 1;
    }
    let counts_value = serde_json::to_value(&counts)?;
    let committed_at = Utc::now();
    sqlx::query(
        r#"INSERT INTO import_commits
              (id, session_id, owner_id, adapter_id, adapter_version, counts,
               totals, exception_count, status, committed_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'committed', $9)"#,
    )
    .bind(commit_id)
    .bind(session_id)
    .bind(owner_id)
    .bind(session.adapter_id.as_deref().unwrap_or("unknown"))
    .bind(session.adapter_version.as_deref().unwrap_or("unknown"))
    .bind(&counts_value)
    .bind(&session.totals)
    .bind(blocking as i32)
    .bind(committed_at)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        r#"UPDATE import_sessions
           SET status = 'complete', phase = 'committed', counts = $2,
               ended_at = NOW()
           WHERE id = $1"#,
    )
    .bind(session_id)
    .bind(&counts_value)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(CommitReport {
        session_id,
        commit_id,
        status: "committed".to_string(),
        counts,
        totals: session.totals,
        committed_at,
    })
}

/// Discard a session without deleting its audit trail.
pub async fn discard_session(pool: &PgPool, owner_id: &str, session_id: Uuid) -> ImportResult<()> {
    let changed = sqlx::query(
        "UPDATE import_sessions SET status = 'discarded', phase = 'discarded', ended_at = NOW()
         WHERE id = $1 AND owner_id = $2 AND status IN ('created', 'review', 'partial', 'failed')",
    )
    .bind(session_id)
    .bind(owner_id)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(ImportError::Conflict(format!(
            "session {session_id} cannot be discarded"
        )));
    }
    Ok(())
}
