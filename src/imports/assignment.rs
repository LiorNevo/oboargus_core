//! Record scope classification and portfolio destination assignment.

use std::collections::{HashMap, HashSet};

use sqlx::PgPool;
use uuid::Uuid;

use crate::imports::error::{ImportError, ImportResult};
use crate::imports::session::ImportRecord;
use crate::portfolio_tree::entity::{PathSegment, PortfolioTarget, RecordAssignment};
use crate::portfolio_tree::list_portfolio_targets;

/// Scope for records that affect portfolio ownership/value.
pub const SCOPE_PORTFOLIO_REQUIRED: &str = "portfolio_required";
/// Scope for asset/market/reference records.
pub const SCOPE_ASSET_LEVEL: &str = "asset_level";
/// Scope for optional document/tax associations.
pub const SCOPE_DOCUMENT_OR_TAX: &str = "document_or_tax";

/// Classify a loaded record's portfolio scope.
pub fn record_scope(record_type: &str) -> &'static str {
    match record_type {
        "asset" | "asset_reference" | "market_price" | "market_data" | "price" | "quote"
        | "reference" => SCOPE_ASSET_LEVEL,
        "document"
        | "tax_document"
        | "tax_form"
        | "tax_line"
        | "tax_record"
        | "ptet_summary"
        | "k1_summary"
        | "composite_withholding"
        | "schedule_k1" => SCOPE_DOCUMENT_OR_TAX,
        // Fail closed: economic and unknown record types require a destination.
        _ => SCOPE_PORTFOLIO_REQUIRED,
    }
}

/// Whether this record type blocks commit without a destination.
pub fn requires_portfolio_destination(record_type: &str) -> bool {
    record_scope(record_type) == SCOPE_PORTFOLIO_REQUIRED
}

/// Mapping row loaded from `import_mappings`.
#[derive(Debug, Clone)]
pub struct MappingRow {
    /// Target entity type (`portfolio` or `asset`).
    pub target_type: String,
    /// Target entity id.
    pub target_id: Uuid,
    /// Optional allocation share.
    pub share: Option<rust_decimal::Decimal>,
}

/// Load all mappings for a session keyed by `(source_type, source_key)`.
pub async fn load_mappings(
    pool: &PgPool,
    session_id: Uuid,
) -> ImportResult<HashMap<(String, String), MappingRow>> {
    let rows: Vec<(String, String, String, Uuid, Option<rust_decimal::Decimal>)> = sqlx::query_as(
        "SELECT source_type, source_key, target_entity_type, target_entity_id, share
         FROM import_mappings WHERE session_id = $1",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(source_type, source_key, target_type, target_id, share)| {
            (
                (source_type, source_key),
                MappingRow {
                    target_type,
                    target_id,
                    share,
                },
            )
        })
        .collect())
}

/// Whether the owner has any tree metadata.
pub async fn owner_has_tree(pool: &PgPool, owner_id: &str) -> ImportResult<bool> {
    Ok(
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM portfolio_tree_nodes WHERE owner_id = $1)")
            .bind(owner_id)
            .fetch_one(pool)
            .await?,
    )
}

/// Validate that a portfolio target belongs to the owner.
///
/// When the owner has no tree metadata yet, legacy raw portfolios owned by the
/// owner remain valid so pre-tree imports continue to work.
pub async fn validate_portfolio_target(
    pool: &PgPool,
    owner_id: &str,
    portfolio_id: Uuid,
) -> ImportResult<()> {
    let has_tree = owner_has_tree(pool, owner_id).await?;
    let valid: bool = if has_tree {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM portfolio_tree_nodes
             WHERE portfolio_id = $1 AND owner_id = $2)",
        )
        .bind(portfolio_id)
        .bind(owner_id)
        .fetch_one(pool)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM portfolios
             WHERE id = $1 AND (created_by = $2 OR created_by = 'bx-wealth-primary'))",
        )
        .bind(portfolio_id)
        .bind(owner_id)
        .fetch_one(pool)
        .await?
    };
    if !valid {
        return Err(ImportError::Validation(
            "destination portfolio does not exist in the owner tree".to_string(),
        ));
    }
    Ok(())
}

/// List all portfolio targets for review; falls back to legacy allocation
/// targets when no unified tree has been bootstrapped yet.
pub async fn list_targets(pool: &PgPool, owner_id: &str) -> ImportResult<Vec<PortfolioTarget>> {
    let targets = list_portfolio_targets(pool, owner_id)
        .await
        .map_err(|error| ImportError::Validation(error.to_string()))?;
    if !targets.is_empty() {
        return Ok(targets);
    }
    let rows: Vec<(Uuid, String, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT a.portfolio_id, p.name, a.kind, a.parent_portfolio_id
           FROM portfolio_allocations a JOIN portfolios p ON p.id = a.portfolio_id
           WHERE a.owner_id = $1 ORDER BY a.kind, p.name"#,
    )
    .bind(owner_id)
    .fetch_all(pool)
    .await?;
    let names: HashMap<Uuid, String> = rows
        .iter()
        .map(|(id, name, _, _)| (*id, name.clone()))
        .collect();
    Ok(rows
        .into_iter()
        .map(|(portfolio_id, name, kind, parent_portfolio_id)| {
            let mut path = Vec::new();
            if let Some(parent_id) = parent_portfolio_id
                && let Some(parent_name) = names.get(&parent_id)
            {
                path.push(PathSegment {
                    portfolio_id: parent_id,
                    name: parent_name.clone(),
                });
            }
            path.push(PathSegment {
                portfolio_id,
                name: name.clone(),
            });
            PortfolioTarget {
                portfolio_id,
                name,
                node_kind: kind.clone(),
                kind,
                parent_portfolio_id,
                path,
            }
        })
        .collect())
}

/// Resolve the effective destination and build per-record assignments/blockers.
pub fn compute_assignments(
    records: &[ImportRecord],
    destination_portfolio_id: Option<Uuid>,
    mappings: &HashMap<(String, String), MappingRow>,
    targets: &[PortfolioTarget],
) -> (Vec<RecordAssignment>, Vec<String>) {
    let valid_ids: HashSet<Uuid> = targets.iter().map(|target| target.portfolio_id).collect();
    let target_by_id: HashMap<Uuid, &PortfolioTarget> = targets
        .iter()
        .map(|target| (target.portfolio_id, target))
        .collect();
    let mut assignments = Vec::with_capacity(records.len());
    let mut missing_required = 0usize;
    for record in records {
        if !matches!(record.status.as_str(), "staged" | "approved") {
            continue;
        }
        let scope = record_scope(&record.record_type);
        let mapping = mappings
            .get(&(record.record_type.clone(), record.natural_key.clone()))
            .or_else(|| mappings.get(&("record".to_string(), record.natural_key.clone())));
        let portfolio_mapping = mapping.filter(|row| row.target_type == "portfolio");
        let mut destination: Option<Uuid> = None;
        let mut source = "none";
        let mut share: Option<String> = None;
        let mut blocker: Option<String> = None;

        if let Some(mapping_row) = portfolio_mapping {
            if valid_ids.is_empty() || valid_ids.contains(&mapping_row.target_id) {
                destination = Some(mapping_row.target_id);
                source = "mapping";
                share = mapping_row.share.map(|value| value.normalize().to_string());
            } else {
                blocker = Some("invalid_destination".to_string());
            }
        } else if let Some(load_destination) = destination_portfolio_id {
            if valid_ids.is_empty() || valid_ids.contains(&load_destination) {
                destination = Some(load_destination);
                source = "load";
            } else {
                blocker = Some("invalid_destination".to_string());
            }
        }

        if scope == SCOPE_PORTFOLIO_REQUIRED && destination.is_none() && blocker.is_none() {
            blocker = Some("portfolio_destination_required".to_string());
            missing_required += 1;
        }
        let effective_path = destination
            .and_then(|id| target_by_id.get(&id))
            .map(|target| target.path.clone())
            .unwrap_or_default();
        assignments.push(RecordAssignment {
            record_id: record.id,
            record_type: record.record_type.clone(),
            scope: scope.to_string(),
            effective_destination_portfolio_id: destination,
            effective_path,
            assignment_source: source.to_string(),
            share,
            blocker,
        });
    }
    let mut blockers = Vec::new();
    if missing_required > 0 {
        blockers.push(format!(
            "{missing_required} portfolio-affecting record(s) have no destination portfolio"
        ));
    }
    (assignments, blockers)
}
