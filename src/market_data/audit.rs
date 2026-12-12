//! Persistence helpers for the market data audit tables.
//!
//! Implements FR-007 / FR-022 / FR-032 of `specs/017-yahoo-data-source/spec.md`.
//! The two audit tables are `data_source_refresh_runs` and
//! `fact_reconciliations` (defined in
//! `obolargus_core/migrations/0011_normalized_facts.sql`).

use std::collections::BTreeSet;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use uuid::Uuid;

use crate::domain::id::DomainId;
use crate::domain::id::{AssetId, DataSourceRefreshRunId, ReconciliationAuditId};
use crate::market_data::data_domain::DataDomain;
use crate::market_data::error::MarketDataProviderError;

/// One row in `data_source_refresh_runs`.
///
/// Read shape (the row's id is a domain-typed `DataSourceRefreshRunId`).
///
/// Implements FR-007 / FR-032 of spec 017.
#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, Deserialize)]
pub struct RefreshRunRow {
    /// Row id.
    pub id: Uuid,
    /// Run started at.
    pub started_at: DateTime<Utc>,
    /// Run ended at (`None` while in flight).
    pub ended_at: Option<DateTime<Utc>>,
    /// Trigger label: `"scheduler"`, `"api"`, `"cli"`, `"automation"`, or `"test"`.
    pub trigger: String,
    /// Total assets the run touched.
    ///
    /// The column is `INTEGER` (INT4) per the data model, so this is
    /// `i32` — not `i64`.
    pub assets_attempted: i32,
    /// Assets for which a new row was written.
    ///
    /// The column is `INTEGER` (INT4) per the data model.
    pub assets_refreshed: i32,
    /// Assets whose bar already matched the existing latest row.
    ///
    /// The column is `INTEGER` (INT4) per the data model.
    pub assets_no_op: i32,
    /// Assets with no supported identifier.
    ///
    /// The column is `INTEGER` (INT4) per the data model.
    pub assets_missing_identifier: i32,
    /// Assets where the source returned an error.
    ///
    /// The column is `INTEGER` (INT4) per the data model.
    pub assets_source_unavailable: i32,
    /// Per-source attempt counts (`{"yahoo_finance": 12, …}`).
    pub per_source_attempted: serde_json::Value,
    /// Per-source failure counts.
    pub per_source_failed: serde_json::Value,
    /// Wall-clock duration, in milliseconds (`None` while in flight).
    pub duration_ms: Option<i64>,
}

impl RefreshRunRow {
    /// Borrows the id as a typed `DataSourceRefreshRunId`.
    ///
    /// Implements FR-007 of spec 017.
    pub fn id(&self) -> DataSourceRefreshRunId {
        DataSourceRefreshRunId::from_uuid(self.id)
    }
}

/// Increment-only counters for a refresh run. Closed form: the four
/// non-overlapping outcome categories partition `assets_attempted`
/// (FR-032 + the SQL `CHECK`).
///
/// Implements FR-032 of spec 017.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DataSourceRefreshCounters {
    /// Refresh succeeded and a new row was written.
    pub refreshed: i64,
    /// Source bar matched the existing latest row (idempotent re-run).
    pub no_op: i64,
    /// Asset had no supported identifier for any enabled source.
    pub missing_identifier: i64,
    /// Source returned a typed retryable error.
    pub source_unavailable: i64,
}

impl DataSourceRefreshCounters {
    /// Total assets across all four outcome categories.
    ///
    /// Implements FR-032 of spec 017.
    pub fn total(&self) -> i64 {
        self.refreshed + self.no_op + self.missing_identifier + self.source_unavailable
    }
}

/// One row in `fact_reconciliations`.
///
/// Implements FR-019 of `specs/027-normalized-fact-model/spec.md`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, Deserialize)]
pub struct ReconciliationAuditRow {
    /// Row id.
    pub id: Uuid,
    /// Subject kind (`asset`, `issuer`, `portfolio`).
    pub subject_kind: String,
    /// Subject id.
    pub subject_id: Uuid,
    /// Fact type (e.g. `"market_price"`).
    pub fact_type: String,
    /// Valid instant the reconciliation applies to.
    pub valid_at: DateTime<Utc>,
    /// The chosen reference fact, when the fact is not an observation.
    pub chosen_fact_id: Option<Uuid>,
    /// The chosen observation, when the fact is an observation.
    pub chosen_observation_id: Option<Uuid>,
    /// `"primary_wins"` or `"first_non_empty"` (v1; `"majority"` deferred).
    pub policy: String,
    /// Ordered list of source ids.
    pub sources_tried: Vec<String>,
    /// Per-source answers or typed errors.
    pub per_source_answers: serde_json::Value,
    /// Audit timestamp.
    pub decided_at: DateTime<Utc>,
}

impl ReconciliationAuditRow {
    /// Borrows the id as a typed `ReconciliationAuditId`.
    ///
    /// Implements FR-022 of spec 017.
    pub fn id(&self) -> ReconciliationAuditId {
        ReconciliationAuditId::from_uuid(self.id)
    }

    /// Borrows the asset id as a typed `AssetId`.
    ///
    /// Implements FR-022 of spec 017.
    pub fn asset_id(&self) -> AssetId {
        AssetId::from_uuid(self.subject_id)
    }
}

/// Opens a new refresh-run audit row.
///
/// Returns the new row's id; the caller later calls
/// [`finish_refresh_run`] to set `ended_at` and the counters.
///
/// Implements FR-007 / FR-032 of spec 017.
pub async fn start_refresh_run(
    pool: &sqlx::PgPool,
    trigger: &str,
) -> Result<RefreshRunRow, MarketDataProviderError> {
    let id = Uuid::new_v4();
    let trigger_label = if trigger.is_empty() { "test" } else { trigger };
    sqlx::query(
        "INSERT INTO data_source_refresh_runs (id, started_at, trigger, assets_attempted, assets_refreshed, assets_no_op, assets_missing_identifier, assets_source_unavailable, per_source_attempted, per_source_failed)
         VALUES ($1, NOW(), $2, 0, 0, 0, 0, 0, '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(id)
    .bind(trigger_label)
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("start_refresh_run: {e}")))?;

    let row: RefreshRunRow = sqlx::query_as(
        "SELECT id, started_at, ended_at, trigger, assets_attempted, assets_refreshed, assets_no_op, assets_missing_identifier, assets_source_unavailable, per_source_attempted, per_source_failed, duration_ms \
         FROM data_source_refresh_runs WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("start_refresh_run read: {e}")))?;
    Ok(row)
}

/// Closes a refresh-run row that failed before its counters were final.
///
/// Implements FR-032 of spec 017.
pub async fn fail_refresh_run(
    pool: &sqlx::PgPool,
    run_id: Uuid,
) -> Result<(), MarketDataProviderError> {
    sqlx::query(
        "UPDATE data_source_refresh_runs
         SET ended_at = COALESCE(ended_at, NOW()),
             duration_ms = COALESCE(duration_ms, (EXTRACT(EPOCH FROM (NOW() - started_at)) * 1000)::bigint)
         WHERE id = $1",
    )
    .bind(run_id)
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("fail_refresh_run: {e}")))?;
    Ok(())
}

/// Updates an in-flight refresh-run row with the final counters.
///
/// Implements FR-032 of spec 017.
pub async fn finish_refresh_run(
    pool: &sqlx::PgPool,
    run_id: Uuid,
    counters: &DataSourceRefreshCounters,
    per_source_attempted: &serde_json::Value,
    per_source_failed: &serde_json::Value,
) -> Result<RefreshRunRow, MarketDataProviderError> {
    sqlx::query(
        "UPDATE data_source_refresh_runs
         SET ended_at = NOW(),
             assets_attempted = $2,
             assets_refreshed = $3,
             assets_no_op = $4,
             assets_missing_identifier = $5,
             assets_source_unavailable = $6,
             per_source_attempted = $7,
             per_source_failed = $8,
             duration_ms = (EXTRACT(EPOCH FROM (NOW() - started_at)) * 1000)::bigint
         WHERE id = $1",
    )
    .bind(run_id)
    // The counter columns are `INTEGER` (INT4) per the data model, so the
    // in-memory `i64` counters are narrowed on the way in.
    .bind(counters.total() as i32)
    .bind(counters.refreshed as i32)
    .bind(counters.no_op as i32)
    .bind(counters.missing_identifier as i32)
    .bind(counters.source_unavailable as i32)
    .bind(per_source_attempted)
    .bind(per_source_failed)
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("finish_refresh_run: {e}")))?;

    let row: RefreshRunRow = sqlx::query_as(
        "SELECT id, started_at, ended_at, trigger, assets_attempted, assets_refreshed, assets_no_op, assets_missing_identifier, assets_source_unavailable, per_source_attempted, per_source_failed, duration_ms \
         FROM data_source_refresh_runs WHERE id = $1",
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("finish_refresh_run read: {e}")))?;
    Ok(row)
}

/// One row in `reference_data_load_runs`.
///
/// Implements FR-008 of `specs/018-load-reference-data/spec.md`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, Deserialize)]
pub struct LoadRunRow {
    /// Row id.
    pub id: Uuid,
    /// Run started at.
    pub started_at: DateTime<Utc>,
    /// Run ended at (`None` while in flight).
    pub ended_at: Option<DateTime<Utc>>,
    /// Trigger label: `"cli"`, `"api"`, `"automation"`, or `"test"`.
    pub trigger: String,
    /// The caller's named preferred source id (`None` when unnamed).
    ///
    /// Preserved verbatim even when a different source actually answered
    /// (FR-013 of spec 018).
    pub requested_source: Option<String>,
    /// The identifiers as received, before de-duplication.
    pub identifiers_requested_raw: i32,
    /// The repeated entries in the request.
    pub identifiers_duplicated: i32,
    /// The unique identifiers that reached the fetch stage.
    pub identifiers_attempted: i32,
    /// A row was written.
    pub loaded: i32,
    /// The identical fact was already known.
    pub no_op: i32,
    /// No asset claims the identifier.
    pub not_resolved: i32,
    /// The source holds no value for that date.
    pub no_data_for_date: i32,
    /// The exchange calendar closed the date without a provider call.
    pub calendar_closed: i32,
    /// No enabled source claims the identifier's scheme.
    pub unsupported_scheme: i32,
    /// The source refused the request.
    pub rejected: i32,
    /// A transient or infrastructure failure.
    pub source_unavailable: i32,
    /// The source's budget was exhausted.
    pub rate_limited: i32,
    /// The store refused the write.
    pub storage_failure: i32,
    /// Assets created because the load could not resolve the identifier.
    ///
    /// A side-effect counter, not an outcome bucket (FR-016 of spec 018).
    pub assets_created: i32,
    /// Assets adopted after losing a concurrent creation race.
    ///
    /// A side-effect counter, not an outcome bucket (FR-016 of spec 018).
    pub assets_adopted: i32,
    /// Per-source attempt counts (`{"yahoo_finance": 3, …}`).
    pub per_source_attempted: serde_json::Value,
    /// Per-source failure counts.
    pub per_source_failed: serde_json::Value,
    /// The per-identifier outcome lines.
    pub per_identifier: serde_json::Value,
    /// Wall-clock duration, in milliseconds (`None` while in flight).
    pub duration_ms: Option<i64>,
    /// Data domain loaded by this run.
    pub data_domain: String,
    /// The date this run loaded (`None` for legacy rows).
    pub as_of_date: Option<NaiveDate>,
    /// Range group id (`None` for a single-date run).
    pub range_group_id: Option<Uuid>,
    /// First date of the range (`None` for a single-date run).
    pub range_from: Option<NaiveDate>,
    /// Last date of the range (`None` for a single-date run).
    pub range_to: Option<NaiveDate>,
    /// Window size used by the range (`None` for a single-date run).
    pub range_concurrency: Option<i32>,
    /// Distinct sources that answered, for list rendering.
    pub answering_sources: Vec<String>,
    /// Owner of the run (`None` for legacy rows).
    pub owner_id: Option<String>,
    /// Terminal status (`running`, `complete`, `partial`, `failed`,
    /// `interrupted`, `cancelled`).
    pub terminal_status: String,
}

/// Metadata written when a load run starts.
#[derive(Debug, Clone)]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct LoadRunContext {
    /// Data domain loaded by the run.
    pub data_domain: DataDomain,
    /// The single date loaded, when known at start time.
    pub as_of_date: Option<NaiveDate>,
    /// Range group id for a per-date range child.
    pub range_group_id: Option<Uuid>,
    /// First date of the range.
    pub range_from: Option<NaiveDate>,
    /// Last date of the range.
    pub range_to: Option<NaiveDate>,
    /// Window size used by the range.
    pub range_concurrency: Option<i32>,
    /// Owner of the run. Empty for legacy/dev callers without an identity.
    pub owner_id: String,
}

impl LoadRunContext {
    /// A plain market-data single-date context.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn market_data(as_of_date: Option<NaiveDate>) -> Self {
        Self {
            data_domain: DataDomain::MarketData,
            as_of_date,
            range_group_id: None,
            range_from: None,
            range_to: None,
            range_concurrency: None,
            owner_id: "dev-user".to_string(),
        }
    }

    /// Sets the owner recorded on the run.
    /// Implements FR-005 / FR-013 of `specs/034-production-hardening/spec.md`.
    pub fn with_owner(mut self, owner_id: impl Into<String>) -> Self {
        self.owner_id = owner_id.into();
        self
    }

    /// A market-data range child context.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn market_data_range(
        as_of_date: NaiveDate,
        group_id: Uuid,
        from: NaiveDate,
        to: NaiveDate,
        concurrency: i32,
    ) -> Self {
        Self::range(
            DataDomain::MarketData,
            as_of_date,
            group_id,
            from,
            to,
            concurrency,
        )
    }

    /// A range child context for any domain.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn range(
        data_domain: DataDomain,
        as_of_date: NaiveDate,
        group_id: Uuid,
        from: NaiveDate,
        to: NaiveDate,
        concurrency: i32,
    ) -> Self {
        Self {
            data_domain,
            as_of_date: Some(as_of_date),
            range_group_id: Some(group_id),
            range_from: Some(from),
            range_to: Some(to),
            range_concurrency: Some(concurrency),
            owner_id: "dev-user".to_string(),
        }
    }
}

/// The shared SELECT for a load-run row, including the 0010 columns.
const LOAD_RUN_SELECT: &str = "SELECT id, started_at, ended_at, trigger, requested_source, \
     identifiers_requested_raw, identifiers_duplicated, identifiers_attempted, \
     loaded, no_op, not_resolved, no_data_for_date, calendar_closed, unsupported_scheme, \
     rejected, source_unavailable, rate_limited, storage_failure, \
     assets_created, assets_adopted, per_source_attempted, per_source_failed, \
     per_identifier, duration_ms, data_domain, as_of_date, range_group_id, \
     range_from, range_to, range_concurrency, answering_sources, owner_id, \
     terminal_status \
     FROM reference_data_load_runs WHERE id = $1";

/// Opens a new load-run audit row.
///
/// Returns the new row; the caller later calls [`finish_load_run`] to set
/// `ended_at` and the counters.
///
/// Implements FR-008 of `specs/018-load-reference-data/spec.md`.
pub async fn start_load_run(
    pool: &sqlx::PgPool,
    trigger: &str,
    preferred_source: Option<&str>,
) -> Result<LoadRunRow, MarketDataProviderError> {
    start_load_run_with_context(
        pool,
        trigger,
        preferred_source,
        &LoadRunContext::market_data(None),
    )
    .await
}

/// Opens a new load-run audit row with domain and range metadata.
///
/// Implements FR-008 of spec 018 and FR-026/FR-028 of spec 022.
pub async fn start_load_run_with_context(
    pool: &sqlx::PgPool,
    trigger: &str,
    preferred_source: Option<&str>,
    context: &LoadRunContext,
) -> Result<LoadRunRow, MarketDataProviderError> {
    let id = Uuid::new_v4();
    let trigger_label = if trigger.is_empty() { "test" } else { trigger };
    sqlx::query(
        "INSERT INTO reference_data_load_runs (
            id, started_at, trigger, requested_source,
            identifiers_requested_raw, identifiers_duplicated, identifiers_attempted,
            loaded, no_op, not_resolved, no_data_for_date, unsupported_scheme,
            rejected, source_unavailable, rate_limited, storage_failure,
            per_source_attempted, per_source_failed, per_identifier,
            data_domain, as_of_date, range_group_id, range_from, range_to,
            range_concurrency, answering_sources, owner_id, terminal_status
         ) VALUES (
            $1, NOW(), $2, $3,
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            '{}'::jsonb, '{}'::jsonb, '[]'::jsonb,
            $4, $5, $6, $7, $8, $9, '{}'::text[], $10, 'running'
         )",
    )
    .bind(id)
    .bind(trigger_label)
    .bind(preferred_source)
    .bind(context.data_domain.as_str())
    .bind(context.as_of_date)
    .bind(context.range_group_id)
    .bind(context.range_from)
    .bind(context.range_to)
    .bind(context.range_concurrency)
    .bind((!context.owner_id.is_empty()).then_some(context.owner_id.as_str()))
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("start_load_run: {e}")))?;

    let row: LoadRunRow = sqlx::query_as(LOAD_RUN_SELECT)
        .bind(id)
        .fetch_one(pool)
        .await
        .map_err(|e| {
            MarketDataProviderError::Infrastructure(format!("start_load_run read: {e}"))
        })?;
    Ok(row)
}

/// Updates an in-flight load-run row with the final counters and lines.
///
/// `identifiers_requested_raw` and `identifiers_duplicated` are passed
/// separately: the raw count includes the repeated entries, and the unique
/// count (raw − duplicated) is what the partition `CHECK` constrains.
///
/// Implements FR-008 of `specs/018-load-reference-data/spec.md`.
#[allow(clippy::too_many_arguments)]
pub async fn finish_load_run(
    pool: &sqlx::PgPool,
    run_id: Uuid,
    identifiers_requested_raw: i32,
    identifiers_duplicated: i32,
    counters: &crate::market_data::load::DataSourceLoadCounters,
    per_source_attempted: &serde_json::Value,
    per_source_failed: &serde_json::Value,
    per_identifier: &serde_json::Value,
) -> Result<LoadRunRow, MarketDataProviderError> {
    let answering_sources: Vec<String> = per_identifier
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| line.get("source_id").and_then(|value| value.as_str()))
                .map(str::to_string)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        })
        .unwrap_or_default();

    sqlx::query(
        "UPDATE reference_data_load_runs \
         SET ended_at = NOW(), \
             identifiers_requested_raw = $2, \
             identifiers_duplicated = $3, \
             identifiers_attempted = $4, \
             loaded = $5, \
             no_op = $6, \
             not_resolved = $7, \
             no_data_for_date = $8, \
             unsupported_scheme = $9, \
             rejected = $10, \
             source_unavailable = $11, \
             rate_limited = $12, \
             storage_failure = $13, \
             assets_created = $14, \
             assets_adopted = $15, \
             per_source_attempted = $16, \
             per_source_failed = $17, \
             per_identifier = $18, \
             answering_sources = $19, \
             duration_ms = (EXTRACT(EPOCH FROM (NOW() - started_at)) * 1000)::bigint, \
             terminal_status = $20, \
             calendar_closed = $21 \
         WHERE id = $1",
    )
    .bind(run_id)
    .bind(identifiers_requested_raw)
    .bind(identifiers_duplicated)
    .bind(counters.total_attempted() as i32)
    .bind(counters.loaded as i32)
    .bind(counters.no_op as i32)
    .bind(counters.not_resolved as i32)
    .bind(counters.no_data_for_date as i32)
    .bind(counters.unsupported_scheme as i32)
    .bind(counters.rejected as i32)
    .bind(counters.source_unavailable as i32)
    .bind(counters.rate_limited as i32)
    .bind(counters.storage_failure as i32)
    .bind(counters.assets_created as i32)
    .bind(counters.assets_adopted as i32)
    .bind(per_source_attempted)
    .bind(per_source_failed)
    .bind(per_identifier)
    .bind(&answering_sources)
    .bind(terminal_status_for_counters(counters))
    .bind(counters.calendar_closed as i32)
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("finish_load_run: {e}")))?;

    let row: LoadRunRow = sqlx::query_as(LOAD_RUN_SELECT)
        .bind(run_id)
        .fetch_one(pool)
        .await
        .map_err(|e| {
            MarketDataProviderError::Infrastructure(format!("finish_load_run read: {e}"))
        })?;
    Ok(row)
}

/// Reads a load-run audit row by id.
///
/// Implements FR-008 of `specs/018-load-reference-data/spec.md`.
pub async fn get_load_run(
    pool: &sqlx::PgPool,
    run_id: Uuid,
) -> Result<LoadRunRow, MarketDataProviderError> {
    let row: Option<LoadRunRow> = sqlx::query_as(LOAD_RUN_SELECT)
        .bind(run_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| MarketDataProviderError::Infrastructure(format!("get_load_run: {e}")))?;

    match row {
        Some(row) => Ok(row),
        None => Err(MarketDataProviderError::NotFound(format!(
            "load run '{run_id}' does not exist"
        ))),
    }
}

/// Derives a child run's terminal status from its counters.
///
/// Implements FR-017 of `specs/034-production-hardening/spec.md`.
pub fn terminal_status_for_counters(
    counters: &crate::market_data::load::DataSourceLoadCounters,
) -> &'static str {
    let failed = counters.total_failed();
    if failed == 0 {
        "complete"
    } else if failed == counters.total_attempted() {
        "failed"
    } else {
        "partial"
    }
}

/// Closes an open child run as `failed` when the run ended on an error.
///
/// Implements FR-019 of `specs/034-production-hardening/spec.md`.
pub async fn fail_load_run(
    pool: &sqlx::PgPool,
    run_id: Uuid,
    terminal_status: &str,
) -> Result<(), MarketDataProviderError> {
    sqlx::query(
        "UPDATE reference_data_load_runs
         SET ended_at = COALESCE(ended_at, NOW()),
             terminal_status = $2,
             duration_ms = COALESCE(
                 duration_ms,
                 (EXTRACT(EPOCH FROM (NOW() - started_at)) * 1000)::bigint
             )
         WHERE id = $1",
    )
    .bind(run_id)
    .bind(terminal_status)
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("fail_load_run: {e}")))?;
    Ok(())
}

/// One row in `load_range_groups`.
///
/// Implements FR-015 / FR-016 of `specs/034-production-hardening/spec.md`.
#[derive(Debug, Clone, PartialEq, Eq, FromRow, Serialize, Deserialize)]
pub struct LoadRangeGroupRow {
    /// Group id returned to the client.
    pub id: Uuid,
    /// Owner the group belongs to.
    pub owner_id: String,
    /// Client idempotency key.
    pub client_group_id: Uuid,
    /// Inclusive first date.
    pub from_date: NaiveDate,
    /// Inclusive last date.
    pub to_date: NaiveDate,
    /// Window size.
    pub concurrency: i32,
    /// `running`, `complete`, `partial`, `failed`, `cancelled`, `interrupted`.
    pub status: String,
    /// Original inclusive day count (never rewritten).
    pub dates_requested: i32,
    /// Set before `stopped:true` is returned.
    pub cancel_requested_at: Option<DateTime<Utc>>,
    /// When the group started.
    pub started_at: DateTime<Utc>,
    /// Last progress heartbeat.
    pub heartbeat_at: DateTime<Utc>,
    /// When the group became terminal.
    pub ended_at: Option<DateTime<Utc>>,
    /// Row creation time.
    pub created_at: DateTime<Utc>,
}

const GROUP_SELECT: &str = "SELECT id, owner_id, client_group_id, from_date, \
    to_date, concurrency, status, dates_requested, cancel_requested_at, \
    started_at, heartbeat_at, ended_at, created_at FROM load_range_groups";

/// The outcome of registering a range group.
///
/// Implements FR-015 of `specs/034-production-hardening/spec.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupRegistration {
    /// A new group row was committed.
    Inserted(LoadRangeGroupRow),
    /// The `(owner_id, client_group_id)` key already exists.
    Conflict(Uuid),
}

/// Atomically registers a range group.
///
/// Implements FR-015 of `specs/034-production-hardening/spec.md`.
#[allow(clippy::too_many_arguments)]
pub async fn insert_load_range_group(
    pool: &sqlx::PgPool,
    owner_id: &str,
    client_group_id: Uuid,
    from_date: NaiveDate,
    to_date: NaiveDate,
    concurrency: i32,
    dates_requested: i32,
) -> Result<GroupRegistration, MarketDataProviderError> {
    let inserted: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO load_range_groups (
            owner_id, client_group_id, from_date, to_date, concurrency,
            status, dates_requested
         ) VALUES ($1, $2, $3, $4, $5, 'running', $6)
         ON CONFLICT (owner_id, client_group_id) DO NOTHING
         RETURNING id",
    )
    .bind(owner_id)
    .bind(client_group_id)
    .bind(from_date)
    .bind(to_date)
    .bind(concurrency)
    .bind(dates_requested)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        MarketDataProviderError::Infrastructure(format!("insert_load_range_group: {e}"))
    })?;

    let group_id = match inserted {
        Some(id) => id,
        None => {
            let existing: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM load_range_groups \
                 WHERE owner_id = $1 AND client_group_id = $2",
            )
            .bind(owner_id)
            .bind(client_group_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| {
                MarketDataProviderError::Infrastructure(format!("group conflict read: {e}"))
            })?;
            return match existing {
                Some(id) => Ok(GroupRegistration::Conflict(id)),
                None => Err(MarketDataProviderError::Infrastructure(
                    "group insert conflicted but no existing group was found".into(),
                )),
            };
        }
    };

    let row = get_load_range_group(pool, group_id).await?;
    Ok(GroupRegistration::Inserted(row))
}

/// Reads one range group by id.
///
/// Implements FR-015 of `specs/034-production-hardening/spec.md`.
pub async fn get_load_range_group(
    pool: &sqlx::PgPool,
    group_id: Uuid,
) -> Result<LoadRangeGroupRow, MarketDataProviderError> {
    let sql = format!("{GROUP_SELECT} WHERE id = $1");
    let row: Option<LoadRangeGroupRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(group_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| {
            MarketDataProviderError::Infrastructure(format!("get_load_range_group: {e}"))
        })?;
    row.ok_or_else(|| {
        MarketDataProviderError::NotFound(format!("range group '{group_id}' does not exist"))
    })
}

/// Closes every child run that is still open as `interrupted`.
///
/// Startup recovery only updates audit columns; it never creates, deletes,
/// or duplicates observations. Call this **after**
/// [`crate::market_data::history::finalize_open_groups`], so a group is not
/// credited with a date that was still open before recovery.
/// Returns the number of rows closed.
///
/// Implements FR-019 of `specs/034-production-hardening/spec.md`.
pub async fn finalize_open_child_runs(pool: &sqlx::PgPool) -> Result<u64, MarketDataProviderError> {
    let result = sqlx::query(
        "UPDATE reference_data_load_runs
         SET ended_at = NOW(),
             terminal_status = 'interrupted',
             duration_ms = (EXTRACT(EPOCH FROM (NOW() - started_at)) * 1000)::bigint
         WHERE ended_at IS NULL",
    )
    .execute(pool)
    .await
    .map_err(|e| {
        MarketDataProviderError::Infrastructure(format!("finalize_open_child_runs: {e}"))
    })?;
    Ok(result.rows_affected())
}

/// The payload of a reconciliation audit row.
///
/// Bundles the audited fields so the write helper keeps a small argument
/// list. Implements FR-022 of spec 017.
#[derive(Debug, Clone)]
/// Payload for recording a reconciliation audit row.
///
/// Implements FR-019 of `specs/027-normalized-fact-model/spec.md`.
pub struct ReconciliationAuditPayload {
    /// Subject kind.
    pub subject_kind: String,
    /// Subject id.
    pub subject_id: Uuid,
    /// Fact type (e.g. `"market_price"`).
    pub fact_type: String,
    /// Valid instant.
    pub valid_at: DateTime<Utc>,
    /// Chosen reference fact id, if any.
    pub chosen_fact_id: Option<Uuid>,
    /// Chosen observation id, if any.
    pub chosen_observation_id: Option<Uuid>,
    /// Policy label (`"primary_wins"`, `"first_non_empty"`).
    pub policy: String,
    /// Ordered list of source ids that were consulted.
    pub sources_tried: Vec<String>,
    /// Per-source answers or typed errors.
    pub per_source_answers: serde_json::Value,
}

/// Persists a reconciliation audit row.
///
/// Implements FR-019 of `specs/027-normalized-fact-model/spec.md`.
pub async fn record_reconciliation_audit(
    pool: &sqlx::PgPool,
    payload: ReconciliationAuditPayload,
) -> Result<ReconciliationAuditRow, MarketDataProviderError> {
    if payload.sources_tried.len() < 2 {
        return Err(MarketDataProviderError::Validation(
            "reconciliation requires at least 2 sources in sources_tried".into(),
        ));
    }
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO fact_reconciliations \
         (id, subject_kind, subject_id, fact_type, valid_at, chosen_fact_id, \
          chosen_observation_id, policy, sources_tried, per_source_answers, decided_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, NOW())",
    )
    .bind(id)
    .bind(&payload.subject_kind)
    .bind(payload.subject_id)
    .bind(&payload.fact_type)
    .bind(payload.valid_at)
    .bind(payload.chosen_fact_id)
    .bind(payload.chosen_observation_id)
    .bind(&payload.policy)
    .bind(&payload.sources_tried)
    .bind(&payload.per_source_answers)
    .execute(pool)
    .await
    .map_err(|e| {
        MarketDataProviderError::Infrastructure(format!("record_reconciliation_audit: {e}"))
    })?;

    let row: ReconciliationAuditRow = sqlx::query_as(
        "SELECT id, subject_kind, subject_id, fact_type, valid_at, chosen_fact_id, \
                chosen_observation_id, policy, sources_tried, per_source_answers, decided_at \
         FROM fact_reconciliations WHERE id = $1",
    )
    .bind(id)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        MarketDataProviderError::Infrastructure(format!("record_reconciliation_audit read: {e}"))
    })?;
    Ok(row)
}
