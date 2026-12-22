//! Staged review decisions, mappings, and preview aggregation.

use sqlx::PgPool;
use uuid::Uuid;

use crate::imports::error::{ImportError, ImportResult};
use crate::imports::session::{
    ImportDocument, ImportException, ImportFile, ImportRecord, ImportSession, get_session,
    list_documents, list_exceptions, list_files, list_records,
};

/// Full staged preview.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportPreview {
    pub session: ImportSession,
    pub files: Vec<ImportFile>,
    pub documents: Vec<ImportDocument>,
    pub records: Vec<ImportRecord>,
    pub exceptions: Vec<ImportException>,
    pub record_counts: std::collections::BTreeMap<String, u64>,
    pub can_commit: bool,
    /// Destination portfolio chosen for the load.
    pub destination_portfolio_id: Option<Uuid>,
    /// Portfolios available as destinations during review.
    pub portfolios: Vec<crate::portfolio_tree::PortfolioTarget>,
    /// Per-record destination assignment projection.
    pub record_assignments: Vec<crate::portfolio_tree::RecordAssignment>,
    /// Reasons commit is currently blocked.
    pub commit_blockers: Vec<String>,
}

/// Load a complete preview.
pub async fn preview(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> ImportResult<ImportPreview> {
    let session = get_session(pool, owner_id, session_id).await?;
    let files = list_files(pool, owner_id, session_id).await?;
    let documents = list_documents(pool, session_id).await?;
    let records = list_records(pool, session_id).await?;
    let exceptions = list_exceptions(pool, session_id).await?;
    let mut record_counts = std::collections::BTreeMap::new();
    for record in &records {
        *record_counts.entry(record.record_type.clone()).or_insert(0) += 1;
    }
    let blocking = exceptions
        .iter()
        .any(|exception| exception.status == "open" && exception.severity == "blocking");
    let portals = crate::imports::assignment::list_targets(pool, owner_id).await?;
    let mappings = crate::imports::assignment::load_mappings(pool, session_id).await?;
    let excluded_docs: std::collections::HashSet<Uuid> = documents
        .iter()
        .filter(|document| document.status == "excluded")
        .map(|document| document.id)
        .collect();
    let active_records: Vec<ImportRecord> = records
        .iter()
        .filter(|record| {
            record
                .document_id
                .is_none_or(|id| !excluded_docs.contains(&id))
        })
        .cloned()
        .collect();
    let (record_assignments, commit_blockers) = crate::imports::assignment::compute_assignments(
        &active_records,
        session.destination_portfolio_id,
        &mappings,
        &portals,
    );
    let tree_exists = crate::imports::assignment::owner_has_tree(pool, owner_id).await?;
    let blockers_enforced = tree_exists || session.destination_portfolio_id.is_some();
    let blocked_by_destination = blockers_enforced && !commit_blockers.is_empty();
    Ok(ImportPreview {
        can_commit: !blocking
            && !blocked_by_destination
            && !records.is_empty()
            && matches!(session.status.as_str(), "review" | "partial"),
        destination_portfolio_id: session.destination_portfolio_id,
        session,
        files,
        documents,
        records,
        exceptions,
        record_counts,
        portfolios: portals,
        record_assignments,
        commit_blockers,
    })
}

/// Set a record decision.
pub async fn decide_record(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
    record_id: Uuid,
    decision: &str,
    reason: &str,
) -> ImportResult<()> {
    let status = decision_status(decision)?;
    if reason.trim().is_empty() {
        return Err(ImportError::Validation("reason is required".to_string()));
    }
    let changed = sqlx::query(
        r#"UPDATE import_records SET status = $3, reason = $4
           WHERE id = $1 AND session_id = $2 AND owner_id = $5"#,
    )
    .bind(record_id)
    .bind(session_id)
    .bind(status)
    .bind(reason)
    .bind(owner_id)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(ImportError::NotFound(format!("record {record_id}")));
    }
    Ok(())
}

/// Approve every staged record in a session.
///
/// Records the owner already excluded or deferred are left untouched.
pub async fn approve_all_records(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
    reason: &str,
) -> ImportResult<u64> {
    if reason.trim().is_empty() {
        return Err(ImportError::Validation("reason is required".to_string()));
    }
    require_session_owner(pool, owner_id, session_id).await?;
    let changed = sqlx::query(
        "UPDATE import_records SET status = 'approved', reason = $3
         WHERE session_id = $1 AND owner_id = $2 AND status = 'staged'",
    )
    .bind(session_id)
    .bind(owner_id)
    .bind(reason)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(changed)
}

/// Set a document decision.
pub async fn decide_document(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
    document_id: Uuid,
    decision: &str,
    reason: &str,
) -> ImportResult<()> {
    let status = decision_status(decision)?;
    if reason.trim().is_empty() {
        return Err(ImportError::Validation("reason is required".to_string()));
    }
    require_session_owner(pool, owner_id, session_id).await?;
    let changed = sqlx::query(
        "UPDATE import_documents SET status = $3, reason = $4
         WHERE id = $1 AND session_id = $2",
    )
    .bind(document_id)
    .bind(session_id)
    .bind(status)
    .bind(reason)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(ImportError::NotFound(format!("document {document_id}")));
    }
    Ok(())
}

/// Save one mapping.
#[allow(clippy::too_many_arguments)]
pub async fn save_mapping(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
    source_type: &str,
    source_key: &str,
    target_entity_type: &str,
    target_entity_id: Uuid,
    share: Option<rust_decimal::Decimal>,
) -> ImportResult<()> {
    require_session_owner(pool, owner_id, session_id).await?;
    if !matches!(target_entity_type, "asset" | "portfolio") {
        return Err(ImportError::Validation(
            "target_entity_type must be asset or portfolio".to_string(),
        ));
    }
    let exists: bool = match target_entity_type {
        "asset" => {
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM assets WHERE id = $1)")
                .bind(target_entity_id)
                .fetch_one(pool)
                .await?
        }
        "portfolio" => {
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM portfolios WHERE id = $1)")
                .bind(target_entity_id)
                .fetch_one(pool)
                .await?
        }
        _ => false,
    };
    if !exists {
        return Err(ImportError::Validation(format!(
            "target {target_entity_type} {target_entity_id} does not exist"
        )));
    }
    if target_entity_type == "portfolio" {
        crate::imports::assignment::validate_portfolio_target(pool, owner_id, target_entity_id)
            .await?;
    }
    if let Some(share) = share
        && !(rust_decimal::Decimal::ZERO..=rust_decimal::Decimal::ONE).contains(&share)
    {
        return Err(ImportError::Validation(format!(
            "allocation share {share} is outside 0..1"
        )));
    }
    sqlx::query(
        r#"INSERT INTO import_mappings
              (id, session_id, source_type, source_key, target_entity_type,
               target_entity_id, share, confidence, confirmed_by, confirmed_at)
           VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8, NOW())
           ON CONFLICT (session_id, source_type, source_key) DO UPDATE
           SET target_entity_type = EXCLUDED.target_entity_type,
               target_entity_id = EXCLUDED.target_entity_id,
               share = EXCLUDED.share,
               confidence = 1, confirmed_by = EXCLUDED.confirmed_by,
               confirmed_at = NOW()"#,
    )
    .bind(Uuid::new_v4())
    .bind(session_id)
    .bind(source_type)
    .bind(source_key)
    .bind(target_entity_type)
    .bind(target_entity_id)
    .bind(share)
    .bind(owner_id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn require_session_owner(
    pool: &PgPool,
    owner_id: &str,
    session_id: Uuid,
) -> ImportResult<()> {
    let found: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM import_sessions WHERE id = $1 AND owner_id = $2")
            .bind(session_id)
            .bind(owner_id)
            .fetch_optional(pool)
            .await?;
    found
        .map(|_| ())
        .ok_or_else(|| ImportError::NotFound(format!("import session {session_id}")))
}

fn decision_status(decision: &str) -> ImportResult<&'static str> {
    match decision {
        "approve" => Ok("approved"),
        "exclude" => Ok("excluded"),
        "defer" => Ok("deferred"),
        _ => Err(ImportError::Validation(
            "decision must be approve, exclude, or defer".to_string(),
        )),
    }
}
