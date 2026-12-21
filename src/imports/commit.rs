//! Transactional commit of an approved import session.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDate, Utc};
use sha2::Digest;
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
    let mappings: HashMap<(String, String), (String, Uuid, Option<rust_decimal::Decimal>)> =
        sqlx::query_as(
            "SELECT source_type, source_key, target_entity_type, target_entity_id, share
             FROM import_mappings WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(
            |(source_type, source_key, target_type, target_id, share): (
                String,
                String,
                String,
                Uuid,
                Option<rust_decimal::Decimal>,
            )| { ((source_type, source_key), (target_type, target_id, share)) },
        )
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
        let mapped = mappings
            .get(&(record.record_type.clone(), record.natural_key.clone()))
            .or_else(|| mappings.get(&("record".to_string(), record.natural_key.clone())));
        let target = record
            .target_entity_id
            .zip(record.target_entity_type.clone())
            .or_else(|| mapped.map(|(kind, id, _)| (*id, kind.clone())));
        let (target_id, target_type) = match target {
            Some((id, kind)) => (Some(id), Some(kind)),
            None => (None, None),
        };
        if let (Some(id), Some(kind)) = (target_id, target_type.as_deref()) {
            if !matches!(kind, "asset" | "portfolio") {
                return Err(ImportError::Validation(format!(
                    "unsupported import target {kind}"
                )));
            }
            if write_reference_fact(&mut tx, &record, kind, id).await? {
                counts.created += 1;
            }
        }
        if record.record_type == "position"
            && let Some((kind, target_id, Some(share))) =
                mapped.map(|(kind, id, share)| (kind.clone(), *id, *share))
            && kind == "portfolio"
        {
            let source_row = i32::try_from(counts.records.len() + 2).unwrap_or(2);
            if crate::portfolio_allocations::apply_position(
                &mut tx,
                owner_id,
                target_id,
                &record,
                share,
                Utc::now(),
                source_row,
            )
            .await?
            {
                counts.created += 1;
            }
        }
        sqlx::query(
            r#"UPDATE import_records
               SET status = 'committed', target_entity_id = $2,
                   target_entity_type = $3,
                   reason = CASE WHEN $2 IS NULL THEN 'no destination mapping' ELSE NULL END
               WHERE id = $1"#,
        )
        .bind(record.id)
        .bind(target_id)
        .bind(target_type.as_deref())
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

/// Write one mapped canonical record into the shared domain as a temporal
/// fact. Returns true when a fact was written.
async fn write_reference_fact(
    tx: &mut sqlx::PgConnection,
    record: &crate::imports::session::ImportRecord,
    target_type: &str,
    target_id: Uuid,
) -> ImportResult<bool> {
    let as_of = record_date(&record.payload);
    let valid_at = as_of
        .and_hms_opt(0, 0, 0)
        .map(|value| value.and_utc())
        .unwrap_or_else(Utc::now);
    let known_at = Utc::now();
    let fact_type = "import.record";
    sqlx::query(
        "INSERT INTO fact_types
             (fact_type, display_name, description, storage_kind, aggregation)
         VALUES ($1, 'Imported record', 'Canonical record committed from a document import',
                 'text', 'none')
         ON CONFLICT (fact_type) DO NOTHING",
    )
    .bind(fact_type)
    .execute(&mut *tx)
    .await?;
    for subject in ["asset", "portfolio"] {
        sqlx::query(
            "INSERT INTO fact_type_subjects (fact_type, subject_kind)
             VALUES ($1, $2) ON CONFLICT DO NOTHING",
        )
        .bind(fact_type)
        .bind(subject)
        .execute(&mut *tx)
        .await?;
    }
    let value = serde_json::to_string(&serde_json::json!({
        "adapter_id": record.adapter_id,
        "adapter_version": record.adapter_version,
        "record_type": record.record_type,
        "natural_key": record.natural_key,
        "payload": record.payload,
    }))?;
    let source = format!("import:{}", record.id);
    let content_hash = hex::encode(sha2::Sha256::digest(
        format!("{value}:{valid_at}").as_bytes(),
    ));
    let fact_id = Uuid::new_v4();
    let inserted: Uuid = sqlx::query_scalar(
        r#"INSERT INTO temporal_facts
               (id, asset_id, portfolio_id, fact_type, valid_at, known_at,
                source, content_hash)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (subject_kind, subject_id, fact_type, valid_at, known_at, source)
           DO UPDATE SET content_hash = EXCLUDED.content_hash
           RETURNING id"#,
    )
    .bind(fact_id)
    .bind((target_type == "asset").then_some(target_id))
    .bind((target_type == "portfolio").then_some(target_id))
    .bind(fact_type)
    .bind(valid_at)
    .bind(known_at)
    .bind(&source)
    .bind(&content_hash)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO fact_text_values (fact_id, value) VALUES ($1, $2)
         ON CONFLICT (fact_id) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(inserted)
    .bind(&value)
    .execute(&mut *tx)
    .await?;
    Ok(true)
}

fn record_date(payload: &serde_json::Value) -> NaiveDate {
    for key in ["effective_date", "as_of_date", "document_date", "date"] {
        if let Some(value) = payload.get(key).and_then(|value| value.as_str())
            && let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d")
        {
            return date;
        }
    }
    Utc::now().date_naive()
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
