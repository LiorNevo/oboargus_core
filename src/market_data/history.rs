//! Read model for the Data Load page's history.
//!
//! Reads the `data_load_history` view, reconstructs a completed run's report
//! from its audit row, and reports range progress. History is read-only.
//!
//! Implements FR-028..FR-031 of `specs/022-market-data-load-ui/spec.md`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use chrono::{DateTime, NaiveDate, Utc};
use serde::Serialize;
use sqlx::FromRow;
use uuid::Uuid;

use crate::market_data::audit::{LoadRangeGroupRow, LoadRunRow, get_load_range_group};
use crate::market_data::data_domain::DataDomain;
use crate::market_data::error::MarketDataProviderError;
use crate::market_data::load::{
    IdentifierLoadReport, LoadIdentifierOutcome, RunStatus, notices_from_identifiers,
};
use crate::market_data::load_range::RangeLoadTotals;

/// Filters accepted by the history list.
#[derive(Debug, Clone, Default)]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct HistoryFilter {
    /// Inclusive lower bound on `started_at`.
    pub from: Option<NaiveDate>,
    /// Inclusive upper bound on `started_at` (whole UTC day).
    pub to: Option<NaiveDate>,
    /// Data domain.
    pub domain: Option<String>,
    /// Requested source, answering source, or source-change source.
    pub source: Option<String>,
    /// Derived status (`complete`, `partial`, `failed`, `running`,
    /// `cancelled`, `interrupted`, `incomplete`, `source_enabled`,
    /// `source_disabled`).
    pub status: Option<String>,
    /// `load_run`, `range_run`, `source_change`, or `run`.
    pub entry_type: Option<String>,
    /// Owner scope (`None` for legacy/dev reads).
    pub owner_id: Option<String>,
    /// Page size (`1..=200`).
    pub limit: i64,
    /// Offset.
    pub offset: i64,
}

/// One history entry shown in the list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct LoadHistoryEntry {
    /// Run id, range group id, or source-change id.
    pub entry_id: Uuid,
    /// `load_run`, `range_run`, or `source_change`.
    pub entry_type: String,
    /// Entry start.
    pub started_at: DateTime<Utc>,
    /// Entry end (`None` while running).
    pub ended_at: Option<DateTime<Utc>>,
    /// Data domain (null for source changes).
    pub data_domain: Option<String>,
    /// Requested source (null for source changes or Auto).
    pub requested_source: Option<String>,
    /// Distinct answering sources.
    pub answering_sources: Vec<String>,
    /// Identifiers as received.
    pub identifiers_requested_raw: i32,
    /// Duplicate entries.
    pub identifiers_duplicated: i32,
    /// Identifiers attempted.
    pub identifiers_attempted: i32,
    /// Loaded count.
    pub loaded: i32,
    /// No-op count.
    pub no_op: i32,
    /// Not-resolved count.
    pub not_resolved: i32,
    /// No-data count.
    pub no_data_for_date: i32,
    /// Calendar-closed count.
    pub calendar_closed: i32,
    /// Unsupported-scheme count.
    pub unsupported_scheme: i32,
    /// Rejected count.
    pub rejected: i32,
    /// Source-unavailable count.
    pub source_unavailable: i32,
    /// Rate-limited count.
    pub rate_limited: i32,
    /// Storage-failure count.
    pub storage_failure: i32,
    /// Assets created.
    pub assets_created: i32,
    /// Assets adopted.
    pub assets_adopted: i32,
    /// Derived status.
    pub status: String,
    /// Running longer than the staleness interval.
    pub stale: bool,
    /// Duration in milliseconds.
    pub duration_ms: Option<i64>,
    /// First date covered.
    pub date_from: Option<NaiveDate>,
    /// Last date covered.
    pub date_to: Option<NaiveDate>,
    /// Dates requested.
    pub dates_requested: i32,
    /// Dates completed.
    pub dates_completed: i32,
    /// Dates with at least one stored row.
    pub dates_with_loads: i32,
    /// Dates whose only outcome was a calendar closure.
    pub dates_fully_closed: i32,
    /// Window used by a range.
    pub range_concurrency: Option<i32>,
    /// Source-change source id.
    pub source_id: Option<String>,
    /// Source-change previous state.
    pub before_enabled: Option<bool>,
    /// Source-change new state.
    pub after_enabled: Option<bool>,
    /// Actor, when available.
    pub actor: Option<String>,
}

/// One page of history entries.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct LoadHistoryPage {
    /// Matching entries.
    pub entries: Vec<LoadHistoryEntry>,
    /// Total matching entries, independent of paging.
    pub total: i64,
    /// Page size used.
    pub limit: i64,
    /// Offset used.
    pub offset: i64,
}

/// A completed single-date detail.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct LoadDetail {
    /// The reconstructed execution report.
    pub report: IdentifierLoadReport,
}

/// A source-change detail.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct SourceChangeDetail {
    /// Source id.
    pub source_id: String,
    /// State before.
    pub before_enabled: bool,
    /// State after.
    pub after_enabled: bool,
    /// When it changed.
    pub changed_at: DateTime<Utc>,
    /// Actor, when available.
    pub actor: Option<String>,
    /// Optional operator note.
    pub reason: Option<String>,
}

/// One date in a range detail.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct DateRunDetail {
    /// The date.
    pub date: NaiveDate,
    /// That date's report.
    pub report: IdentifierLoadReport,
}

/// A range detail.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct RangeRunDetail {
    /// First date.
    pub from: NaiveDate,
    /// Last date.
    pub to: NaiveDate,
    /// Window used.
    pub concurrency: usize,
    /// Worst status.
    pub status: RunStatus,
    /// Dates requested.
    pub dates_requested: usize,
    /// Dates completed.
    pub dates_completed: usize,
    /// Dates with loads.
    pub dates_with_loads: usize,
    /// Dates with nothing stored.
    pub dates_with_nothing_stored: usize,
    /// Dates whose only outcome was a calendar closure.
    pub dates_fully_closed: usize,
    /// Summed counters.
    pub totals: RangeLoadTotals,
    /// Ascending date sections.
    pub dates: Vec<DateRunDetail>,
}

/// A range progress snapshot.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct RangeProgress {
    /// Group id.
    pub group_id: Uuid,
    /// `starting`, `running`, `complete`, `partial`, or `failed`.
    pub status: String,
    /// Dates requested (`None` before the first child exists).
    pub dates_requested: Option<usize>,
    /// Dates completed.
    pub dates_completed: usize,
    /// Completed dates whose status is failed.
    pub dates_failed: usize,
    /// Dates with loads.
    pub dates_with_loads: usize,
    /// Summed calendar-closed identifiers.
    pub calendar_closed: usize,
    /// Dates whose only outcome was a calendar closure.
    pub dates_fully_closed: usize,
    /// Earliest child start.
    pub started_at: Option<DateTime<Utc>>,
    /// Latest child transition (or now while starting).
    pub updated_at: DateTime<Utc>,
}

/// Full detail for one history entry.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct LoadHistoryDetail {
    /// Summary entry.
    pub entry: LoadHistoryEntry,
    /// Single-date detail.
    pub load: Option<LoadDetail>,
    /// Range detail.
    pub range: Option<RangeRunDetail>,
    /// Source-change detail.
    pub source_change: Option<SourceChangeDetail>,
}

#[derive(Debug, Clone, FromRow)]
struct HistoryRow {
    entry_id: Uuid,
    entry_type: String,
    started_at: DateTime<Utc>,
    heartbeat_at: DateTime<Utc>,
    ended_at: Option<DateTime<Utc>>,
    data_domain: Option<String>,
    requested_source: Option<String>,
    answering_sources: Vec<String>,
    identifiers_requested_raw: i32,
    identifiers_duplicated: i32,
    identifiers_attempted: i32,
    loaded: i32,
    no_op: i32,
    not_resolved: i32,
    no_data_for_date: i32,
    calendar_closed: i32,
    unsupported_scheme: i32,
    rejected: i32,
    source_unavailable: i32,
    rate_limited: i32,
    storage_failure: i32,
    assets_created: i32,
    assets_adopted: i32,
    status: String,
    duration_ms: Option<i64>,
    date_from: Option<NaiveDate>,
    date_to: Option<NaiveDate>,
    dates_requested: i32,
    dates_completed: i32,
    dates_with_loads: i32,
    dates_fully_closed: i32,
    range_concurrency: Option<i32>,
    source_id: Option<String>,
    before_enabled: Option<bool>,
    after_enabled: Option<bool>,
    actor: Option<String>,
}

type ChangeRow = (
    String,
    bool,
    bool,
    DateTime<Utc>,
    Option<String>,
    Option<String>,
);

type ProgressAggregate = (
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

const HISTORY_FROM: &str = " FROM data_load_history h \
    LEFT JOIN load_range_groups g ON g.id = h.entry_id AND h.entry_type = 'range_run'";

const HISTORY_SELECT: &str = "SELECT h.*, COALESCE(g.heartbeat_at, h.started_at) AS heartbeat_at";

const HISTORY_FILTER: &str = " WHERE ($1::date IS NULL OR h.started_at >= $1::date) \
    AND ($2::date IS NULL OR h.started_at < ($2::date + 1)) \
    AND ($3::text IS NULL OR h.data_domain = $3) \
    AND ($4::text IS NULL OR h.requested_source = $4 OR $4 = ANY(h.answering_sources) \
         OR (h.entry_type = 'source_change' AND h.source_id = $4)) \
    AND ($5::text IS NULL \
         OR ($5 = 'incomplete' AND h.status = 'running' AND COALESCE(g.heartbeat_at, h.started_at) < NOW() - ($7::double precision * INTERVAL '1 second')) \
         OR ($5 = 'running' AND h.status = 'running' AND COALESCE(g.heartbeat_at, h.started_at) >= NOW() - ($7::double precision * INTERVAL '1 second')) \
         OR ($5 NOT IN ('incomplete', 'running') AND h.status = $5)) \
    AND ($6::text IS NULL OR h.entry_type = $6 \
         OR ($6 = 'run' AND h.entry_type IN ('load_run', 'range_run'))) \
    AND ($10::text IS NULL OR h.owner_id = $10 \
         OR (h.entry_type = 'source_change' AND h.owner_id IS NULL))";

/// Lists history entries, newest first.
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub async fn list_history(
    pool: &sqlx::PgPool,
    filter: &HistoryFilter,
    stale_after_seconds: i64,
) -> Result<LoadHistoryPage, MarketDataProviderError> {
    let limit = filter.limit.clamp(1, 200);
    let offset = filter.offset.max(0);
    let sql = format!(
        "{HISTORY_SELECT}{HISTORY_FROM}{HISTORY_FILTER} ORDER BY h.started_at DESC, h.entry_id DESC LIMIT $8 OFFSET $9"
    );
    let rows: Vec<HistoryRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(filter.from)
        .bind(filter.to)
        .bind(&filter.domain)
        .bind(&filter.source)
        .bind(&filter.status)
        .bind(&filter.entry_type)
        .bind(stale_after_seconds)
        .bind(limit)
        .bind(offset)
        .bind(&filter.owner_id)
        .fetch_all(pool)
        .await
        .map_err(|e| MarketDataProviderError::Infrastructure(format!("list_history: {e}")))?;

    let count_sql = format!("SELECT COUNT(*){HISTORY_FROM}{HISTORY_FILTER}");
    let total: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(count_sql))
        .bind(filter.from)
        .bind(filter.to)
        .bind(&filter.domain)
        .bind(&filter.source)
        .bind(&filter.status)
        .bind(&filter.entry_type)
        .bind(stale_after_seconds)
        // The shared filter numbers the owner predicate `$10`; the count
        // query has no LIMIT/OFFSET, so keep the two placeholders bound.
        .bind(None::<i64>)
        .bind(None::<i64>)
        .bind(&filter.owner_id)
        .fetch_one(pool)
        .await
        .map_err(|e| MarketDataProviderError::Infrastructure(format!("count_history: {e}")))?;

    let now = Utc::now();
    let entries = rows
        .into_iter()
        .map(|row| row.into_entry(now, stale_after_seconds))
        .collect();
    Ok(LoadHistoryPage {
        entries,
        total,
        limit,
        offset,
    })
}

impl HistoryRow {
    fn into_entry(self, now: DateTime<Utc>, stale_after_seconds: i64) -> LoadHistoryEntry {
        let stale = self.ended_at.is_none()
            && self.heartbeat_at < now - chrono::Duration::seconds(stale_after_seconds);
        LoadHistoryEntry {
            entry_id: self.entry_id,
            entry_type: self.entry_type,
            started_at: self.started_at,
            ended_at: self.ended_at,
            data_domain: self.data_domain,
            requested_source: self.requested_source,
            answering_sources: self.answering_sources,
            identifiers_requested_raw: self.identifiers_requested_raw,
            identifiers_duplicated: self.identifiers_duplicated,
            identifiers_attempted: self.identifiers_attempted,
            loaded: self.loaded,
            no_op: self.no_op,
            not_resolved: self.not_resolved,
            no_data_for_date: self.no_data_for_date,
            calendar_closed: self.calendar_closed,
            unsupported_scheme: self.unsupported_scheme,
            rejected: self.rejected,
            source_unavailable: self.source_unavailable,
            rate_limited: self.rate_limited,
            storage_failure: self.storage_failure,
            assets_created: self.assets_created,
            assets_adopted: self.assets_adopted,
            status: self.status,
            stale,
            duration_ms: self.duration_ms,
            date_from: self.date_from,
            date_to: self.date_to,
            dates_requested: self.dates_requested,
            dates_completed: self.dates_completed,
            dates_with_loads: self.dates_with_loads,
            dates_fully_closed: self.dates_fully_closed,
            range_concurrency: self.range_concurrency,
            source_id: self.source_id,
            before_enabled: self.before_enabled,
            after_enabled: self.after_enabled,
            actor: self.actor,
        }
    }
}

/// Reads the summary entry for one id.
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub async fn get_history_entry(
    pool: &sqlx::PgPool,
    entry_id: Uuid,
    stale_after_seconds: i64,
) -> Result<LoadHistoryEntry, MarketDataProviderError> {
    get_history_entry_for_owner(pool, entry_id, stale_after_seconds, None).await
}

/// Reads one history entry, optionally scoped to an owner.
///
/// A cross-owner id is indistinguishable from an unknown id (`NotFound`).
///
/// Implements FR-006 / FR-018 of `specs/034-production-hardening/spec.md`.
pub async fn get_history_entry_for_owner(
    pool: &sqlx::PgPool,
    entry_id: Uuid,
    stale_after_seconds: i64,
    owner_id: Option<&str>,
) -> Result<LoadHistoryEntry, MarketDataProviderError> {
    let sql = format!(
        "{HISTORY_SELECT}{HISTORY_FROM} WHERE h.entry_id = $1 \
         AND ($2::text IS NULL OR h.owner_id = $2 \
              OR (h.entry_type = 'source_change' AND h.owner_id IS NULL))"
    );
    let row: Option<HistoryRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(entry_id)
        .bind(owner_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| MarketDataProviderError::Infrastructure(format!("get_history_entry: {e}")))?;
    row.map(|row| row.into_entry(Utc::now(), stale_after_seconds))
        .ok_or_else(|| MarketDataProviderError::NotFound(format!("history entry '{entry_id}'")))
}

/// Reads full detail for one entry.
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub async fn get_history_detail(
    pool: &sqlx::PgPool,
    entry_id: Uuid,
    stale_after_seconds: i64,
) -> Result<LoadHistoryDetail, MarketDataProviderError> {
    get_history_detail_for_owner(pool, entry_id, stale_after_seconds, None).await
}

/// Reads full detail for one entry, optionally scoped to an owner.
///
/// Implements FR-006 / FR-018 of `specs/034-production-hardening/spec.md`.
pub async fn get_history_detail_for_owner(
    pool: &sqlx::PgPool,
    entry_id: Uuid,
    stale_after_seconds: i64,
    owner_id: Option<&str>,
) -> Result<LoadHistoryDetail, MarketDataProviderError> {
    let entry = get_history_entry_for_owner(pool, entry_id, stale_after_seconds, owner_id).await?;
    match entry.entry_type.as_str() {
        "load_run" => {
            if entry.ended_at.is_none() {
                return Ok(LoadHistoryDetail {
                    entry,
                    load: None,
                    range: None,
                    source_change: None,
                });
            }
            let row = get_run_row(pool, entry_id).await?;
            let report = report_from_row(&row, &entry.status)?;
            Ok(LoadHistoryDetail {
                entry,
                load: Some(LoadDetail { report }),
                range: None,
                source_change: None,
            })
        }
        "range_run" => {
            let rows = get_group_rows(pool, entry_id).await?;
            let group = get_load_range_group(pool, entry_id).await.ok();
            let range = range_from_rows(&entry, rows, group.as_ref())?;
            Ok(LoadHistoryDetail {
                entry,
                load: None,
                range: Some(range),
                source_change: None,
            })
        }
        "source_change" => {
            let change = get_change(pool, entry_id).await?;
            Ok(LoadHistoryDetail {
                entry,
                load: None,
                range: None,
                source_change: Some(change),
            })
        }
        other => Err(MarketDataProviderError::NotFound(format!(
            "unsupported history entry type '{other}'"
        ))),
    }
}

async fn get_run_row(
    pool: &sqlx::PgPool,
    run_id: Uuid,
) -> Result<LoadRunRow, MarketDataProviderError> {
    crate::market_data::audit::get_load_run(pool, run_id).await
}

async fn get_group_rows(
    pool: &sqlx::PgPool,
    group_id: Uuid,
) -> Result<Vec<LoadRunRow>, MarketDataProviderError> {
    let rows: Vec<LoadRunRow> = sqlx::query_as(
        "SELECT id, started_at, ended_at, trigger, requested_source, \
         identifiers_requested_raw, identifiers_duplicated, identifiers_attempted, \
         loaded, no_op, not_resolved, no_data_for_date, calendar_closed, unsupported_scheme, \
         rejected, source_unavailable, rate_limited, storage_failure, \
         assets_created, assets_adopted, per_source_attempted, per_source_failed, \
         per_identifier, duration_ms, data_domain, as_of_date, range_group_id, \
         range_from, range_to, range_concurrency, answering_sources, owner_id, \
         terminal_status \
         FROM reference_data_load_runs WHERE range_group_id = $1 \
         ORDER BY as_of_date ASC, started_at ASC",
    )
    .bind(group_id)
    .fetch_all(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("get_group_rows: {e}")))?;
    Ok(rows)
}

async fn get_change(
    pool: &sqlx::PgPool,
    change_id: Uuid,
) -> Result<SourceChangeDetail, MarketDataProviderError> {
    let row: Option<ChangeRow> = sqlx::query_as(
        "SELECT source_id, before_enabled, after_enabled, changed_at, actor, reason \
         FROM data_source_state_changes WHERE id = $1",
    )
    .bind(change_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("get_change: {e}")))?;
    let (source_id, before_enabled, after_enabled, changed_at, actor, reason) = row
        .ok_or_else(|| MarketDataProviderError::NotFound(format!("source change '{change_id}'")))?;
    Ok(SourceChangeDetail {
        source_id,
        before_enabled,
        after_enabled,
        changed_at,
        actor,
        reason,
    })
}

fn report_from_row(
    row: &LoadRunRow,
    status: &str,
) -> Result<IdentifierLoadReport, MarketDataProviderError> {
    let identifiers: Vec<LoadIdentifierOutcome> =
        serde_json::from_value(row.per_identifier.clone()).map_err(|e| {
            MarketDataProviderError::Infrastructure(format!("decode per_identifier: {e}"))
        })?;
    let per_source_attempted: BTreeMap<String, usize> =
        serde_json::from_value(row.per_source_attempted.clone()).unwrap_or_default();
    let per_source_failed: BTreeMap<String, usize> =
        serde_json::from_value(row.per_source_failed.clone()).unwrap_or_default();
    let data_domain = row
        .data_domain
        .parse::<DataDomain>()
        .map_err(MarketDataProviderError::Validation)?;
    let notices = notices_from_identifiers(&identifiers);
    Ok(IdentifierLoadReport {
        report_version: 1,
        run_id: Some(row.id),
        notices,
        data_domain,
        as_of_date: row.as_of_date,
        requested_source: row.requested_source.clone(),
        status: status_from_str(status),
        identifiers_requested_raw: row.identifiers_requested_raw.max(0) as usize,
        identifiers_duplicated: row.identifiers_duplicated.max(0) as usize,
        identifiers_attempted: row.identifiers_attempted.max(0) as usize,
        loaded: row.loaded.max(0) as usize,
        no_op: row.no_op.max(0) as usize,
        not_resolved: row.not_resolved.max(0) as usize,
        no_data_for_date: row.no_data_for_date.max(0) as usize,
        calendar_closed: row.calendar_closed.max(0) as usize,
        unsupported_scheme: row.unsupported_scheme.max(0) as usize,
        rejected: row.rejected.max(0) as usize,
        source_unavailable: row.source_unavailable.max(0) as usize,
        rate_limited: row.rate_limited.max(0) as usize,
        storage_failure: row.storage_failure.max(0) as usize,
        assets_created: row.assets_created.max(0) as usize,
        assets_adopted: row.assets_adopted.max(0) as usize,
        per_source_attempted,
        per_source_failed,
        identifiers,
        started_at: row.started_at,
        ended_at: row.ended_at.unwrap_or_else(Utc::now),
        duration_ms: row.duration_ms.unwrap_or(0).max(0) as u64,
    })
}

fn range_from_rows(
    entry: &LoadHistoryEntry,
    rows: Vec<LoadRunRow>,
    group: Option<&LoadRangeGroupRow>,
) -> Result<RangeRunDetail, MarketDataProviderError> {
    let mut dates = Vec::with_capacity(rows.len());
    let mut totals = RangeLoadTotals::default();
    let mut dates_with_loads = 0usize;
    let mut dates_with_nothing_stored = 0usize;
    let mut dates_fully_closed = 0usize;
    for row in rows.into_iter().filter(|row| row.ended_at.is_some()) {
        let status = child_status(&row);
        let report = report_from_row(&row, status)?;
        totals.identifiers_attempted += report.identifiers_attempted;
        totals.loaded += report.loaded;
        totals.no_op += report.no_op;
        totals.not_resolved += report.not_resolved;
        totals.no_data_for_date += report.no_data_for_date;
        totals.calendar_closed += report.calendar_closed;
        totals.unsupported_scheme += report.unsupported_scheme;
        totals.rejected += report.rejected;
        totals.source_unavailable += report.source_unavailable;
        totals.rate_limited += report.rate_limited;
        totals.storage_failure += report.storage_failure;
        totals.assets_created += report.assets_created;
        totals.assets_adopted += report.assets_adopted;
        if report.loaded > 0 {
            dates_with_loads += 1;
        }
        if report.loaded == 0 && report.no_op == 0 {
            dates_with_nothing_stored += 1;
        }
        if report.calendar_closed > 0
            && report.identifiers_attempted == 0
            && report.not_resolved == 0
            && report.loaded == 0
            && report.no_op == 0
            && report.no_data_for_date == 0
            && report.rejected == 0
            && report.source_unavailable == 0
            && report.rate_limited == 0
            && report.storage_failure == 0
            && report.unsupported_scheme == 0
        {
            dates_fully_closed += 1;
        }
        let date = row
            .as_of_date
            .or(report.as_of_date)
            .unwrap_or(row.started_at.date_naive());
        dates.push(DateRunDetail { date, report });
    }
    let from = group
        .map(|group| group.from_date)
        .or(entry.date_from)
        .or_else(|| dates.first().map(|d| d.date))
        .ok_or_else(|| MarketDataProviderError::NotFound("range has no dates".into()))?;
    let to = group
        .map(|group| group.to_date)
        .or(entry.date_to)
        .or_else(|| dates.last().map(|d| d.date))
        .unwrap_or(from);
    let status = group
        .map(|group| group.status.as_str())
        .unwrap_or(entry.status.as_str());
    let dates_requested = group
        .map(|group| group.dates_requested.max(0) as usize)
        .unwrap_or(entry.dates_requested.max(0) as usize);
    let concurrency = group
        .map(|group| group.concurrency)
        .or(entry.range_concurrency)
        .unwrap_or(1)
        .max(1) as usize;
    Ok(RangeRunDetail {
        from,
        to,
        concurrency,
        status: status_from_str(status),
        dates_requested,
        dates_completed: entry.dates_completed.max(0) as usize,
        dates_with_loads,
        dates_with_nothing_stored,
        dates_fully_closed,
        totals,
        dates,
    })
}

fn child_status(row: &LoadRunRow) -> &'static str {
    if row.ended_at.is_none() {
        return "running";
    }
    match row.terminal_status.as_str() {
        "complete" => "complete",
        "partial" => "partial",
        "failed" => "failed",
        "interrupted" => "interrupted",
        "cancelled" => "cancelled",
        _ => {
            let failed =
                row.rejected + row.source_unavailable + row.rate_limited + row.storage_failure;
            if failed == 0 {
                "complete"
            } else if failed == row.identifiers_attempted {
                "failed"
            } else {
                "partial"
            }
        }
    }
}

fn status_from_str(status: &str) -> RunStatus {
    match status {
        "complete" => RunStatus::Complete,
        "partial" => RunStatus::Partial,
        "failed" => RunStatus::Failed,
        "cancelled" => RunStatus::Cancelled,
        "interrupted" => RunStatus::Interrupted,
        // Unknown/corrupt persisted state must not read as success.
        _ => RunStatus::Failed,
    }
}

/// Reads progress for a range group.
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub async fn range_progress(
    pool: &sqlx::PgPool,
    group_id: Uuid,
) -> Result<RangeProgress, MarketDataProviderError> {
    match range_progress_for_owner(pool, group_id, None, 7_200).await {
        Ok(progress) => Ok(progress),
        Err(MarketDataProviderError::NotFound(_)) => {
            // Legacy ungrouped ranges (and a client polling before the group
            // row exists) keep the old child-derived projection.
            legacy_progress(pool, group_id, None, true).await
        }
        Err(error) => Err(error),
    }
}

/// Legacy child-derived progress for pre-034 ranges.
async fn legacy_progress(
    pool: &sqlx::PgPool,
    group_id: Uuid,
    owner_id: Option<&str>,
    starting_when_empty: bool,
) -> Result<RangeProgress, MarketDataProviderError> {
    type Aggregate = (
        i64,
        i64,
        i64,
        i64,
        i64,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
        Option<NaiveDate>,
        Option<NaiveDate>,
    );
    let row: Aggregate = sqlx::query_as(
        "SELECT COUNT(*), \
                COUNT(*) FILTER (WHERE ended_at IS NOT NULL AND terminal_status <> 'interrupted'), \
                COUNT(*) FILTER (WHERE loaded > 0), \
                COALESCE(SUM(calendar_closed), 0), \
                COUNT(*) FILTER (WHERE calendar_closed > 0 \
                    AND identifiers_attempted = 0 AND not_resolved = 0 \
                    AND loaded = 0 AND no_op = 0 AND no_data_for_date = 0 \
                    AND rejected = 0 AND source_unavailable = 0 \
                    AND rate_limited = 0 AND storage_failure = 0 \
                    AND unsupported_scheme = 0), \
                MIN(started_at), MAX(COALESCE(ended_at, started_at)), \
                MIN(range_from), MAX(range_to) \
         FROM reference_data_load_runs WHERE range_group_id = $1 \
           AND ($2::text IS NULL OR owner_id = $2 OR owner_id IS NULL)",
    )
    .bind(group_id)
    .bind(owner_id)
    .fetch_one(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("legacy_progress: {e}")))?;
    let (
        total,
        completed,
        with_loads,
        calendar_closed,
        dates_fully_closed,
        started_at,
        updated_at,
        from,
        to,
    ) = row;
    if total == 0 {
        return if starting_when_empty {
            Ok(RangeProgress {
                group_id,
                status: "starting".to_string(),
                dates_requested: None,
                dates_completed: 0,
                dates_failed: 0,
                dates_with_loads: 0,
                calendar_closed: 0,
                dates_fully_closed: 0,
                started_at: None,
                updated_at: Utc::now(),
            })
        } else {
            Err(MarketDataProviderError::NotFound(format!(
                "range group '{group_id}' does not exist"
            )))
        };
    }

    type Child = (bool, i32, i32, i32, i32, i32);
    let children: Vec<Child> = sqlx::query_as(
        "SELECT (ended_at IS NOT NULL), rejected, source_unavailable, \
                rate_limited, storage_failure, identifiers_attempted \
         FROM reference_data_load_runs WHERE range_group_id = $1 \
           AND ($2::text IS NULL OR owner_id = $2 OR owner_id IS NULL)",
    )
    .bind(group_id)
    .bind(owner_id)
    .fetch_all(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("legacy_progress: {e}")))?;

    let mut dates_failed = 0usize;
    let mut running = false;
    let mut failed = false;
    let mut partial = false;
    for (ended, rejected, unavailable, limited, storage, attempted) in children {
        if !ended {
            running = true;
            continue;
        }
        let failures = rejected + unavailable + limited + storage;
        if failures > 0 && failures == attempted {
            failed = true;
            dates_failed += 1;
        } else if failures > 0 {
            partial = true;
        }
    }
    let status = if running {
        "running"
    } else if failed {
        "failed"
    } else if partial {
        "partial"
    } else {
        "complete"
    };
    let dates_requested = match (from, to) {
        (Some(from), Some(to)) => Some((to - from).num_days().max(0) as usize + 1),
        _ => Some(total as usize),
    };
    Ok(RangeProgress {
        group_id,
        status: status.to_string(),
        dates_requested,
        dates_completed: completed as usize,
        dates_failed,
        dates_with_loads: with_loads as usize,
        calendar_closed: calendar_closed.max(0) as usize,
        dates_fully_closed: dates_fully_closed.max(0) as usize,
        started_at,
        updated_at: updated_at.unwrap_or_else(Utc::now),
    })
}

/// Reads progress for a range group, scoped to an owner and applying the
/// stale cutoff before returning.
///
/// Implements FR-016..FR-020 of `specs/034-production-hardening/spec.md`.
pub async fn range_progress_for_owner(
    pool: &sqlx::PgPool,
    group_id: Uuid,
    owner_id: Option<&str>,
    stale_after_seconds: i64,
) -> Result<RangeProgress, MarketDataProviderError> {
    let Some(mut group) = load_group_for_owner(pool, group_id, owner_id).await? else {
        return legacy_progress(pool, group_id, owner_id, false).await;
    };

    if group.status == "running"
        && group.ended_at.is_none()
        && group.heartbeat_at < Utc::now() - chrono::Duration::seconds(stale_after_seconds.max(0))
    {
        sweep_stale_groups(pool, stale_after_seconds).await?;
        group = load_group_for_owner(pool, group_id, owner_id)
            .await?
            .ok_or_else(|| {
                MarketDataProviderError::NotFound(format!(
                    "range group '{group_id}' does not exist"
                ))
            })?;
    }

    let aggregate: ProgressAggregate = sqlx::query_as(
        "SELECT COUNT(*), \
                COUNT(*) FILTER (WHERE ended_at IS NOT NULL AND terminal_status <> 'interrupted'), \
                COUNT(*) FILTER (WHERE terminal_status = 'failed'), \
                COUNT(*) FILTER (WHERE ended_at IS NULL), \
                COUNT(*) FILTER (WHERE loaded > 0), \
                COALESCE(SUM(calendar_closed), 0), \
                COUNT(*) FILTER (WHERE calendar_closed > 0 \
                    AND identifiers_attempted = 0 AND not_resolved = 0 \
                    AND loaded = 0 AND no_op = 0 AND no_data_for_date = 0 \
                    AND rejected = 0 AND source_unavailable = 0 \
                    AND rate_limited = 0 AND storage_failure = 0 \
                    AND unsupported_scheme = 0), \
                MIN(started_at), MAX(COALESCE(ended_at, started_at)) \
         FROM reference_data_load_runs WHERE range_group_id = $1",
    )
    .bind(group_id)
    .fetch_one(pool)
    .await
    .map_err(|e| {
        MarketDataProviderError::Infrastructure(format!("range_progress aggregate: {e}"))
    })?;

    let (
        total,
        completed,
        failed,
        open,
        with_loads,
        calendar_closed,
        dates_fully_closed,
        first_started,
        last_transition,
    ) = aggregate;

    // An accepted stop with no child in flight can be finalized immediately;
    // the background task may already have exited (for example after a crash
    // marker was persisted by a previous process).
    if group.status == "running" && group.cancel_requested_at.is_some() && open == 0 {
        finalize_group_from_dates(pool, group_id).await?;
        group = load_group_for_owner(pool, group_id, owner_id)
            .await?
            .ok_or_else(|| {
                MarketDataProviderError::NotFound(format!(
                    "range group '{group_id}' does not exist"
                ))
            })?;
    }

    let status = if group.status != "running" {
        group.status.clone()
    } else if total == 0 {
        "starting".to_string()
    } else {
        "running".to_string()
    };

    Ok(RangeProgress {
        group_id,
        status,
        dates_requested: Some(group.dates_requested.max(0) as usize),
        dates_completed: completed as usize,
        dates_failed: failed as usize,
        dates_with_loads: with_loads as usize,
        calendar_closed: calendar_closed.max(0) as usize,
        dates_fully_closed: dates_fully_closed.max(0) as usize,
        started_at: Some(group.started_at).or(first_started),
        updated_at: group.ended_at.or(last_transition).unwrap_or_else(Utc::now),
    })
}

async fn load_group_for_owner(
    pool: &sqlx::PgPool,
    group_id: Uuid,
    owner_id: Option<&str>,
) -> Result<Option<LoadRangeGroupRow>, MarketDataProviderError> {
    let group = match get_load_range_group(pool, group_id).await {
        Ok(group) => group,
        Err(MarketDataProviderError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error),
    };
    if let Some(owner_id) = owner_id
        && group.owner_id != owner_id
    {
        return Ok(None);
    }
    Ok(Some(group))
}

/// Finalizes a group from its persisted child dates.
///
/// Used by the range task wrapper on every exit path: all dates persisted is
/// `complete`, an accepted stop with missing dates is `cancelled`, no
/// persisted date is `failed`, otherwise `partial`.
///
/// Implements FR-017 / FR-019 of `specs/034-production-hardening/spec.md`.
pub async fn finalize_group_from_dates(
    pool: &sqlx::PgPool,
    group_id: Uuid,
) -> Result<Option<String>, MarketDataProviderError> {
    let status: Option<String> = sqlx::query_scalar(
        "WITH agg AS (
            SELECT g.id,
                   g.dates_requested,
                   g.cancel_requested_at,
                   COUNT(c.id) FILTER (WHERE c.ended_at IS NOT NULL AND c.terminal_status <> 'interrupted') AS completed,
                   COUNT(c.id) FILTER (
                       WHERE c.ended_at IS NOT NULL
                         AND c.terminal_status IN ('failed', 'partial')
                   ) AS failed_dates
            FROM load_range_groups g
            LEFT JOIN reference_data_load_runs c ON c.range_group_id = g.id
            WHERE g.id = $1 AND g.ended_at IS NULL
            GROUP BY g.id
         )
         UPDATE load_range_groups g
         SET status = CASE
                 WHEN agg.completed >= agg.dates_requested THEN
                     CASE WHEN agg.failed_dates = 0 THEN 'complete' ELSE 'partial' END
                 WHEN agg.cancel_requested_at IS NOT NULL THEN 'cancelled'
                 WHEN agg.completed = 0 THEN 'failed'
                 ELSE 'partial'
             END,
             ended_at = NOW()
         FROM agg
         WHERE g.id = agg.id
         RETURNING g.status",
    )
    .bind(group_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        MarketDataProviderError::Infrastructure(format!("finalize_group_from_dates: {e}"))
    })?;
    Ok(status)
}

/// Finalizes open groups at startup: `complete` when every requested date
/// persisted, `cancelled` when a stop marker exists, otherwise `interrupted`.
///
/// Startup recovery only updates audit/group columns; it never touches
/// observations.
///
/// Implements FR-019 of `specs/034-production-hardening/spec.md`.
pub async fn finalize_open_groups(pool: &sqlx::PgPool) -> Result<u64, MarketDataProviderError> {
    let result = sqlx::query(
        "WITH agg AS (
            SELECT g.id,
                   g.dates_requested,
                   g.cancel_requested_at,
                   COUNT(c.id) FILTER (WHERE c.ended_at IS NOT NULL AND c.terminal_status <> 'interrupted') AS completed,
                   COUNT(c.id) FILTER (
                       WHERE c.ended_at IS NOT NULL
                         AND c.terminal_status IN ('failed', 'partial')
                   ) AS failed_dates
            FROM load_range_groups g
            LEFT JOIN reference_data_load_runs c ON c.range_group_id = g.id
            WHERE g.ended_at IS NULL
            GROUP BY g.id
         )
         UPDATE load_range_groups g
         SET status = CASE
                 WHEN agg.completed >= agg.dates_requested THEN
                     CASE WHEN agg.failed_dates = 0 THEN 'complete' ELSE 'partial' END
                 WHEN agg.cancel_requested_at IS NOT NULL THEN 'cancelled'
                 ELSE 'interrupted'
             END,
             ended_at = NOW()
         FROM agg
         WHERE g.id = agg.id AND g.ended_at IS NULL",
    )
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("finalize_open_groups: {e}")))?;
    Ok(result.rows_affected())
}

/// Records that a running range group is still making progress.
///
/// Implements FR-019 of `specs/034-production-hardening/spec.md`.
pub async fn touch_load_range_group(
    pool: &sqlx::PgPool,
    group_id: Uuid,
) -> Result<(), MarketDataProviderError> {
    sqlx::query(
        "UPDATE load_range_groups SET heartbeat_at = NOW()
         WHERE id = $1 AND ended_at IS NULL",
    )
    .bind(group_id)
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("touch_load_range_group: {e}")))?;
    Ok(())
}

/// Finalizes running groups older than the stale cutoff as `interrupted`
/// (or `complete`/`cancelled` from their persisted dates).
///
/// Implements FR-019 of `specs/034-production-hardening/spec.md`.
pub async fn sweep_stale_groups(
    pool: &sqlx::PgPool,
    stale_after_seconds: i64,
) -> Result<u64, MarketDataProviderError> {
    let result = sqlx::query(
        "WITH agg AS (
            SELECT g.id,
                   g.dates_requested,
                   g.cancel_requested_at,
                   COUNT(c.id) FILTER (WHERE c.ended_at IS NOT NULL AND c.terminal_status <> 'interrupted') AS completed,
                   COUNT(c.id) FILTER (
                       WHERE c.ended_at IS NOT NULL
                         AND c.terminal_status IN ('failed', 'partial')
                   ) AS failed_dates
            FROM load_range_groups g
            LEFT JOIN reference_data_load_runs c ON c.range_group_id = g.id
            WHERE g.ended_at IS NULL
              AND g.heartbeat_at < NOW() - ($1::double precision * INTERVAL '1 second')
            GROUP BY g.id
         )
         UPDATE load_range_groups g
         SET status = CASE
                 WHEN agg.completed >= agg.dates_requested THEN
                     CASE WHEN agg.failed_dates = 0 THEN 'complete' ELSE 'partial' END
                 WHEN agg.cancel_requested_at IS NOT NULL THEN 'cancelled'
                 ELSE 'interrupted'
             END,
             ended_at = NOW()
         FROM agg
         WHERE g.id = agg.id AND g.ended_at IS NULL",
    )
    .bind(stale_after_seconds.max(0))
    .execute(pool)
    .await
    .map_err(|e| MarketDataProviderError::Infrastructure(format!("sweep_stale_groups: {e}")))?;
    Ok(result.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 1, day, 12, 0, 0)
            .single()
            .expect("instant")
    }

    fn history_row() -> HistoryRow {
        HistoryRow {
            entry_id: Uuid::from_u128(1),
            entry_type: "load_run".to_string(),
            started_at: at(1),
            heartbeat_at: at(1),
            ended_at: Some(at(1)),
            data_domain: Some("market_data".to_string()),
            requested_source: Some("yahoo_finance".to_string()),
            answering_sources: vec!["yahoo_finance".to_string()],
            identifiers_requested_raw: 1,
            identifiers_duplicated: 0,
            identifiers_attempted: 1,
            loaded: 1,
            no_op: 0,
            not_resolved: 0,
            no_data_for_date: 0,
            calendar_closed: 0,
            unsupported_scheme: 0,
            rejected: 0,
            source_unavailable: 0,
            rate_limited: 0,
            storage_failure: 0,
            assets_created: 0,
            assets_adopted: 0,
            status: "complete".to_string(),
            duration_ms: Some(10),
            date_from: Some(NaiveDate::from_ymd_opt(2026, 1, 1).expect("date")),
            date_to: Some(NaiveDate::from_ymd_opt(2026, 1, 1).expect("date")),
            dates_requested: 1,
            dates_completed: 1,
            dates_with_loads: 1,
            dates_fully_closed: 0,
            range_concurrency: None,
            source_id: None,
            before_enabled: None,
            after_enabled: None,
            actor: None,
        }
    }

    fn load_row() -> LoadRunRow {
        LoadRunRow {
            id: Uuid::from_u128(2),
            started_at: at(1),
            ended_at: Some(at(1)),
            trigger: "test".to_string(),
            requested_source: None,
            identifiers_requested_raw: 1,
            identifiers_duplicated: 0,
            identifiers_attempted: 1,
            loaded: 1,
            no_op: 0,
            not_resolved: 0,
            no_data_for_date: 0,
            calendar_closed: 0,
            unsupported_scheme: 0,
            rejected: 0,
            source_unavailable: 0,
            rate_limited: 0,
            storage_failure: 0,
            assets_created: 0,
            assets_adopted: 0,
            per_source_attempted: serde_json::json!({"src": 1}),
            per_source_failed: serde_json::json!({}),
            per_identifier: serde_json::json!([]),
            duration_ms: Some(5),
            data_domain: "market_data".to_string(),
            as_of_date: Some(NaiveDate::from_ymd_opt(2026, 1, 1).expect("date")),
            range_group_id: None,
            range_from: None,
            range_to: None,
            range_concurrency: None,
            answering_sources: vec!["src".to_string()],
            owner_id: Some("dev-user".to_string()),
            terminal_status: String::new(),
        }
    }

    #[test]
    fn entries_mark_only_old_running_rows_as_stale() {
        let completed = history_row().into_entry(at(10), 60);
        assert!(!completed.stale);
        assert_eq!(completed.entry_type, "load_run");

        let mut running = history_row();
        running.ended_at = None;
        running.started_at = at(1);
        running.heartbeat_at = at(1);
        assert!(running.into_entry(at(10), 60).stale);

        let mut recent = history_row();
        recent.ended_at = None;
        recent.started_at = at(10);
        recent.heartbeat_at = at(10);
        assert!(!recent.into_entry(at(10), 60).stale);

        let mut heartbeated = history_row();
        heartbeated.ended_at = None;
        heartbeated.started_at = at(1);
        heartbeated.heartbeat_at = at(10);
        assert!(!heartbeated.into_entry(at(10), 60).stale);
    }

    #[test]
    fn status_labels_map_to_run_status() {
        assert_eq!(status_from_str("failed"), RunStatus::Failed);
        assert_eq!(status_from_str("partial"), RunStatus::Partial);
        assert_eq!(status_from_str("complete"), RunStatus::Complete);
        assert_eq!(status_from_str("cancelled"), RunStatus::Cancelled);
        assert_eq!(status_from_str("interrupted"), RunStatus::Interrupted);
        assert_eq!(status_from_str("anything-else"), RunStatus::Failed);
    }

    #[test]
    fn child_status_uses_failures_and_attempts() {
        let mut row = load_row();
        assert_eq!(child_status(&row), "complete");

        row.ended_at = None;
        assert_eq!(child_status(&row), "running");

        row.ended_at = Some(at(1));
        row.rejected = 1;
        row.identifiers_attempted = 2;
        assert_eq!(child_status(&row), "partial");

        row.identifiers_attempted = 1;
        assert_eq!(child_status(&row), "failed");
    }

    #[test]
    fn range_detail_aggregates_completed_children() {
        let mut entry = history_row().into_entry(at(10), 60);
        entry.entry_type = "range_run".to_string();
        entry.date_from = None;
        entry.date_to = None;
        entry.range_concurrency = Some(4);
        entry.dates_requested = 3;
        entry.dates_completed = 2;

        let mut loaded = load_row();
        loaded.as_of_date = Some(NaiveDate::from_ymd_opt(2026, 1, 2).expect("date"));
        let mut no_op = load_row();
        no_op.id = Uuid::from_u128(3);
        no_op.as_of_date = None;
        no_op.loaded = 0;
        no_op.no_op = 1;
        no_op.identifiers_attempted = 1;
        let mut nothing = load_row();
        nothing.id = Uuid::from_u128(4);
        nothing.loaded = 0;
        nothing.no_op = 0;
        nothing.no_data_for_date = 1;
        let mut running = load_row();
        running.id = Uuid::from_u128(5);
        running.ended_at = None;

        let detail = range_from_rows(&entry, vec![no_op, nothing, loaded, running], None)
            .expect("range detail");
        assert_eq!(
            detail.from,
            NaiveDate::from_ymd_opt(2026, 1, 1).expect("date")
        );
        assert_eq!(
            detail.to,
            NaiveDate::from_ymd_opt(2026, 1, 2).expect("date")
        );
        assert_eq!(detail.concurrency, 4);
        assert_eq!(detail.dates.len(), 3, "running children are omitted");
        assert_eq!(detail.dates_with_loads, 1);
        assert_eq!(detail.dates_with_nothing_stored, 1);
        assert_eq!(detail.totals.loaded, 1);
        assert_eq!(detail.totals.no_op, 1);
        assert_eq!(detail.totals.no_data_for_date, 1);
        assert_eq!(detail.dates_requested, 3);
        assert_eq!(detail.dates_completed, 2);
    }

    #[test]
    fn range_detail_rejects_an_empty_group() {
        let mut entry = history_row().into_entry(at(10), 60);
        entry.date_from = None;
        entry.date_to = None;
        let error = range_from_rows(&entry, Vec::new(), None).expect_err("empty");
        assert!(matches!(error, MarketDataProviderError::NotFound(_)));
    }

    #[test]
    fn range_detail_uses_entry_bounds_and_defaults() {
        let mut entry = history_row().into_entry(at(10), 60);
        entry.entry_type = "range_run".to_string();
        entry.date_from = Some(NaiveDate::from_ymd_opt(2026, 1, 1).expect("date"));
        entry.date_to = Some(NaiveDate::from_ymd_opt(2026, 1, 3).expect("date"));
        entry.range_concurrency = None;

        let mut row = load_row();
        row.as_of_date = None;
        row.started_at = at(2);
        row.ended_at = Some(at(2));
        row.duration_ms = None;
        row.rejected = 1;
        row.identifiers_attempted = 1;
        let detail = range_from_rows(&entry, vec![row], None).expect("range detail");
        assert_eq!(detail.concurrency, 1);
        assert_eq!(
            detail.from,
            NaiveDate::from_ymd_opt(2026, 1, 1).expect("date")
        );
        assert_eq!(
            detail.to,
            NaiveDate::from_ymd_opt(2026, 1, 3).expect("date")
        );
        assert_eq!(detail.dates.len(), 1);
        assert_eq!(
            detail.dates[0].date,
            NaiveDate::from_ymd_opt(2026, 1, 2).expect("date")
        );
    }

    #[test]
    fn report_from_row_validates_payloads() {
        let row = load_row();
        let report = report_from_row(&row, "partial").expect("report");
        assert_eq!(report.status, RunStatus::Partial);
        assert_eq!(report.run_id, Some(row.id));
        assert_eq!(report.per_source_attempted.get("src"), Some(&1));

        let mut invalid_identifier = load_row();
        invalid_identifier.per_identifier = serde_json::json!({"not": "an array"});
        assert!(matches!(
            report_from_row(&invalid_identifier, "complete").expect_err("decode"),
            MarketDataProviderError::Infrastructure(_)
        ));

        let mut invalid_domain = load_row();
        invalid_domain.data_domain = "not-a-domain".to_string();
        assert!(matches!(
            report_from_row(&invalid_domain, "complete").expect_err("domain"),
            MarketDataProviderError::Validation(_)
        ));

        let mut open = load_row();
        open.ended_at = None;
        open.duration_ms = None;
        let report = report_from_row(&open, "complete").expect("open report");
        assert_eq!(report.duration_ms, 0);
        assert!(report.ended_at >= row.started_at);
    }
}
