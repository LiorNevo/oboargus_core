//! Transactional commit of an approved import session.

use std::collections::{HashMap, HashSet};

use chrono::{NaiveDate, Utc};
use sha2::Digest;
use sqlx::PgPool;
use uuid::Uuid;

use crate::imports::canonical::{CommitCounts, CommitReport};
use crate::imports::error::{ImportError, ImportResult};
use crate::imports::session::{ImportRecord, get_session};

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

    // Re-read and revalidate the authoritative state inside the transaction.
    let destination: Option<Uuid> = sqlx::query_scalar(
        "SELECT destination_portfolio_id FROM import_sessions
         WHERE id = $1 AND owner_id = $2 FOR UPDATE",
    )
    .bind(session_id)
    .bind(owner_id)
    .fetch_one(&mut *tx)
    .await?;
    let blocking: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM import_exceptions
         WHERE session_id = $1 AND status = 'open' AND severity = 'blocking'",
    )
    .bind(session_id)
    .fetch_one(&mut *tx)
    .await?;
    if blocking > 0 {
        return Err(ImportError::Validation(format!(
            "{blocking} blocking exception(s) remain"
        )));
    }
    let records: Vec<ImportRecord> = sqlx::query_as(
        r#"SELECT id, session_id, owner_id, document_id, record_type, natural_key,
                  adapter_id, adapter_version, payload, target_entity_type,
                  target_entity_id, source_page, status, reason, created_at
           FROM import_records WHERE session_id = $1
           ORDER BY record_type, natural_key"#,
    )
    .bind(session_id)
    .fetch_all(&mut *tx)
    .await?;
    let mapping_rows_raw: Vec<(String, String, String, Uuid, Option<rust_decimal::Decimal>)> =
        sqlx::query_as(
            "SELECT source_type, source_key, target_entity_type, target_entity_id, share
         FROM import_mappings WHERE session_id = $1",
        )
        .bind(session_id)
        .fetch_all(&mut *tx)
        .await?;
    let mappings: HashMap<(String, String), (String, Uuid, Option<rust_decimal::Decimal>)> =
        mapping_rows_raw
            .into_iter()
            .map(|(source_type, source_key, target_type, target_id, share)| {
                ((source_type, source_key), (target_type, target_id, share))
            })
            .collect();
    let assignment_mappings: HashMap<(String, String), crate::imports::assignment::MappingRow> =
        mappings
            .iter()
            .map(|(key, (target_type, target_id, share))| {
                (
                    key.clone(),
                    crate::imports::assignment::MappingRow {
                        target_type: target_type.clone(),
                        target_id: *target_id,
                        share: *share,
                    },
                )
            })
            .collect();
    let excluded_documents: HashSet<Uuid> = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM import_documents WHERE session_id = $1 AND status = 'excluded'",
    )
    .bind(session_id)
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let tree_ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT portfolio_id FROM portfolio_tree_nodes WHERE owner_id = $1")
            .bind(owner_id)
            .fetch_all(&mut *tx)
            .await?;
    let has_tree = !tree_ids.is_empty();
    let assignment_targets: Vec<crate::portfolio_tree::PortfolioTarget> = tree_ids
        .into_iter()
        .map(|portfolio_id| crate::portfolio_tree::PortfolioTarget {
            portfolio_id,
            name: String::new(),
            node_kind: String::new(),
            kind: String::new(),
            parent_portfolio_id: None,
            path: Vec::new(),
        })
        .collect();
    let enforce_destinations = destination.is_some() || has_tree;
    if enforce_destinations {
        let active_records: Vec<ImportRecord> = records
            .iter()
            .filter(|record| {
                record
                    .document_id
                    .is_none_or(|id| !excluded_documents.contains(&id))
            })
            .cloned()
            .collect();
        let (_, blockers) = crate::imports::assignment::compute_assignments(
            &active_records,
            destination,
            &assignment_mappings,
            &assignment_targets,
        );
        if !blockers.is_empty() {
            return Err(ImportError::Validation(blockers.join("; ")));
        }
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
        let scope = crate::imports::assignment::record_scope(&record.record_type);
        let mapped_portfolio = mapped.filter(|(kind, id, _)| {
            kind == "portfolio"
                && (!enforce_destinations
                    || assignment_targets
                        .iter()
                        .any(|target| target.portfolio_id == *id))
        });
        let effective_destination = mapped_portfolio.map(|(_, id, _)| *id).or(destination);
        let explicit_target = record
            .target_entity_id
            .zip(record.target_entity_type.clone())
            .or_else(|| mapped.map(|(kind, id, _)| (*id, kind.clone())));
        let target = explicit_target.or_else(|| {
            if scope == crate::imports::assignment::SCOPE_PORTFOLIO_REQUIRED {
                effective_destination.map(|id| (id, "portfolio".to_string()))
            } else {
                None
            }
        });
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
            let written = if let Some(source_id) = destination
                && source_id != target_id
                && share > rust_decimal::Decimal::ZERO
            {
                crate::portfolio_allocations::apply_position_with_source(
                    &mut tx,
                    owner_id,
                    source_id,
                    target_id,
                    &record,
                    share,
                    Utc::now(),
                    source_row,
                )
                .await?
            } else {
                crate::portfolio_allocations::apply_position(
                    &mut tx,
                    owner_id,
                    target_id,
                    &record,
                    share,
                    Utc::now(),
                    source_row,
                )
                .await?
            };
            if written {
                counts.created += 1;
            }
        }
        let committed_target = if scope == crate::imports::assignment::SCOPE_PORTFOLIO_REQUIRED {
            match effective_destination {
                Some(id) => (Some(id), Some("portfolio".to_string())),
                None => (None, None),
            }
        } else {
            (target_id, target_type.clone())
        };
        if let Some(destination) = committed_target.0
            && scope == crate::imports::assignment::SCOPE_DOCUMENT_OR_TAX
            && let Some(document_id) = record.document_id
        {
            sqlx::query(
                "UPDATE import_documents SET portfolio_id = $2
                 WHERE id = $1 AND portfolio_id IS NULL",
            )
            .bind(document_id)
            .bind(destination)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query(
            r#"UPDATE import_records
               SET status = 'committed', target_entity_id = $2,
                   target_entity_type = $3,
                   reason = CASE WHEN $2 IS NULL THEN 'no destination mapping' ELSE NULL END
               WHERE id = $1"#,
        )
        .bind(record.id)
        .bind(committed_target.0)
        .bind(committed_target.1.as_deref())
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
    if let Err(error) =
        crate::documents::jobs::enqueue_import_session(pool, owner_id, session_id).await
    {
        tracing::warn!(%error, session_id = %session_id, "could not enqueue committed imports for indexing");
    }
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
    let source = format!("import:{}:{}", record.record_type, record.natural_key);
    let content_hash = hex::encode(sha2::Sha256::digest(
        format!("{value}:{valid_at}").as_bytes(),
    ));
    let fact_id = Uuid::new_v4();
    let (stored_id, inserted): (Uuid, bool) = sqlx::query_as(
        r#"INSERT INTO temporal_facts
               (id, asset_id, portfolio_id, fact_type, valid_at, known_at,
                source, content_hash)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT (subject_kind, subject_id, fact_type, valid_at, known_at, source)
           DO UPDATE SET content_hash = EXCLUDED.content_hash
           RETURNING id, (xmax = 0)"#,
    )
    .bind(fact_id)
    .bind((target_type == "asset").then_some(target_id))
    .bind((target_type == "portfolio").then_some(target_id))
    .bind(fact_type)
    .bind(valid_at)
    .bind(valid_at)
    .bind(&source)
    .bind(&content_hash)
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO fact_text_values (fact_id, value) VALUES ($1, $2)
         ON CONFLICT (fact_id) DO UPDATE SET value = EXCLUDED.value",
    )
    .bind(stored_id)
    .bind(&value)
    .execute(&mut *tx)
    .await?;
    Ok(inserted)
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
    if let Err(error) =
        crate::documents::index::remove_session_sources(pool, owner_id, session_id).await
    {
        tracing::warn!(%error, session_id = %session_id, "could not remove discarded session from document index");
    }
    Ok(())
}
