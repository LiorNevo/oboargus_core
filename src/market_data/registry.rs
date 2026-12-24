//! `DataSourceRegistry` — the consumer-facing façade over configured providers.
//!
//! Implements FR-001 / FR-002 / FR-003 / FR-004 / FR-005 / FR-006 / FR-007
//! of `specs/017-yahoo-data-source/spec.md`. The registry holds
//! `Box<dyn MarketDataProvider + Send + Sync>` trait objects and walks them
//! in `(priority ASC, source_id ASC)` order, applying the failover policy
//! (Transient / RateLimited fall over; the rest are final).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::market_data::data_domain::DataDomain;
use crate::market_data::error::MarketDataProviderError;
use crate::market_data::provider::{
    MarketDataProvider, SourceConnectionState, SourceConnectionStatus,
};
use crate::market_data::types::{
    HistoricalRange, HistoricalRangeRequest, LatestBar, LatestBarRequest, TickerLookupHit,
    TickerLookupRequest, TickerLookupResult,
};

/// The default global and per-provider concurrent call limit.
///
/// Implements FR-014 of `specs/034-production-hardening/spec.md`.
pub const DEFAULT_PROVIDER_MAX_CONCURRENCY: usize = 4;

/// The default maximum provider attempts per identifier/date.
///
/// Implements FR-014 of `specs/034-production-hardening/spec.md`.
pub const DEFAULT_PROVIDER_MAX_ATTEMPTS: u32 = 3;

/// The default exponential backoff cap.
///
/// Implements FR-014 of `specs/034-production-hardening/spec.md`.
pub const DEFAULT_PROVIDER_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// The largest provider `Retry-After` the budget honors.
///
/// Implements FR-014 of `specs/034-production-hardening/spec.md`.
pub const RETRY_AFTER_CAP: Duration = Duration::from_secs(60);

/// Shared provider call budget: a global and per-provider semaphore plus a
/// bounded retry/backoff policy.
///
/// One budget is shared by every snapshot of a registry, so concurrent range,
/// single-date, history, and search callers draw from the same limits.
///
/// Implements FR-014 of `specs/034-production-hardening/spec.md`.
pub struct ProviderBudget {
    global: Arc<Semaphore>,
    per_provider: Mutex<HashMap<String, Arc<Semaphore>>>,
    max_concurrency: usize,
    per_provider_concurrency: usize,
    max_attempts: u32,
    max_backoff: Duration,
    base_backoff: Duration,
}

impl std::fmt::Debug for ProviderBudget {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProviderBudget")
            .field("max_concurrency", &self.max_concurrency)
            .field("max_attempts", &self.max_attempts)
            .field("max_backoff", &self.max_backoff)
            .finish()
    }
}

impl Default for ProviderBudget {
    fn default() -> Self {
        Self::new(
            DEFAULT_PROVIDER_MAX_CONCURRENCY,
            DEFAULT_PROVIDER_MAX_ATTEMPTS,
            DEFAULT_PROVIDER_MAX_BACKOFF,
        )
    }
}

impl ProviderBudget {
    /// Builds a budget. Zero values are clamped to one so a bad config cannot
    /// deadlock the registry.
    ///
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn new(max_concurrency: usize, max_attempts: u32, max_backoff: Duration) -> Self {
        let max_concurrency = max_concurrency.max(1);
        let max_attempts = max_attempts.max(1);
        let max_backoff = if max_backoff.is_zero() {
            Duration::from_millis(1)
        } else {
            max_backoff
        };
        let base_backoff = (max_backoff / 4).max(Duration::from_millis(1));
        Self {
            global: Arc::new(Semaphore::new(max_concurrency)),
            per_provider: Mutex::new(HashMap::new()),
            max_concurrency,
            per_provider_concurrency: max_concurrency,
            max_attempts,
            max_backoff,
            base_backoff,
        }
    }

    /// Overrides the per-provider concurrency independently of the global
    /// limit.
    ///
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn with_provider_concurrency(mut self, per_provider_concurrency: usize) -> Self {
        self.per_provider_concurrency = per_provider_concurrency.max(1);
        self
    }

    /// Overrides the exponential base delay. Tests use a short base.
    ///
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn with_base_backoff(mut self, base_backoff: Duration) -> Self {
        self.base_backoff = base_backoff.max(Duration::from_millis(1));
        self
    }

    /// The configured global/per-provider concurrency.
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn max_concurrency(&self) -> usize {
        self.max_concurrency
    }

    /// The configured attempt cap (including the first attempt).
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// Runs one provider call under the budget, retrying transient and
    /// rate-limited failures within the attempt cap.
    ///
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub async fn run<F, Fut, T>(
        &self,
        source_id: &str,
        mut call: F,
    ) -> Result<T, MarketDataProviderError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, MarketDataProviderError>>,
    {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let permits = self.acquire(source_id).await?;
            let outcome = call().await;
            drop(permits);
            match outcome {
                Ok(value) => return Ok(value),
                Err(error) if error.should_fallover() && attempt < self.max_attempts => {
                    let delay = self.retry_delay(&error, attempt);
                    tracing::warn!(
                        source_id,
                        attempt,
                        delay_ms = delay.as_millis(),
                        error = %error,
                        "provider call failed; retrying within budget"
                    );
                    tokio::time::sleep(delay).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// The delay before the next attempt: provider `Retry-After` up to the
    /// 60-second cap, otherwise exponential backoff up to the configured cap.
    ///
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn retry_delay(&self, error: &MarketDataProviderError, completed_attempt: u32) -> Duration {
        match error {
            MarketDataProviderError::RateLimited {
                retry_after: Some(retry_after),
                ..
            } => (*retry_after).min(RETRY_AFTER_CAP),
            _ => self.backoff(completed_attempt),
        }
    }

    /// Exponential backoff for the completed attempt number.
    fn backoff(&self, attempt: u32) -> Duration {
        let exponent = attempt.saturating_sub(1).min(16);
        let factor = 1u32 << exponent;
        self.base_backoff
            .saturating_mul(factor)
            .min(self.max_backoff)
    }

    /// Acquires the global permit, then this provider's permit.
    async fn acquire(
        &self,
        source_id: &str,
    ) -> Result<(OwnedSemaphorePermit, OwnedSemaphorePermit), MarketDataProviderError> {
        let global = Arc::clone(&self.global)
            .acquire_owned()
            .await
            .map_err(|_| {
                MarketDataProviderError::Infrastructure(
                    "provider budget global semaphore closed".into(),
                )
            })?;
        let provider_semaphore = {
            let mut providers = self
                .per_provider
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Arc::clone(
                providers
                    .entry(source_id.to_string())
                    .or_insert_with(|| Arc::new(Semaphore::new(self.per_provider_concurrency))),
            )
        };
        let provider = provider_semaphore.acquire_owned().await.map_err(|_| {
            MarketDataProviderError::Infrastructure(format!(
                "provider budget semaphore for '{source_id}' closed"
            ))
        })?;
        Ok((global, provider))
    }
}

/// Lightweight, serializable description of one configured source.
///
/// Returned by [`DataSourceRegistry::enumerate_sources`] (FR-002).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct SourceDescriptor {
    /// Stable id (e.g. `"yahoo_finance"`).
    pub source_id: String,
    /// Human-readable name.
    pub display_name: String,
    /// Enabled flag at the time of enumeration.
    pub enabled: bool,
    /// Numeric priority (lower = tried first).
    pub priority: i32,
    /// Identifier schemes this source can answer.
    pub supported_schemes: Vec<String>,
    /// Data domains this source can serve.
    pub supported_data_domains: Vec<String>,
    /// Safe OAuth connection metadata for OAuth-backed sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<SourceConnectionStatus>,
}

/// Rich catalog entry for the Data Load page.
///
/// Adds the domain-specific selectability and the operator-facing reason a
/// source cannot be chosen. The runtime enabled flag is authoritative.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct SourceCatalogEntry {
    /// Stable id.
    pub source_id: String,
    /// Human-readable name.
    pub display_name: String,
    /// Runtime enabled state (not the deployment configuration).
    pub enabled: bool,
    /// Numeric priority (lower = tried first).
    pub priority: i32,
    /// Identifier schemes this source can answer.
    pub supported_schemes: Vec<String>,
    /// Data domains this source can serve.
    pub supported_data_domains: Vec<String>,
    /// Whether the source can be chosen for the requested domain.
    pub selectable_for_domain: bool,
    /// Why the source is not selectable, when it is not.
    pub unavailable_reason: Option<String>,
    /// Safe OAuth connection metadata for OAuth-backed sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<SourceConnectionStatus>,
}

/// One source's answer (or typed failure) during an identifier search.
///
/// Unlike [`SourceFailure`], this keeps successful answers and every failing
/// source, so the Data Load search can disclose partial failure instead of
/// silently dropping it.
///
/// Implements FR-026 / FR-027 of `specs/026-identifier-search/spec.md`.
#[derive(Debug, Clone)]
pub struct SourceLookupOutcome {
    /// The stable configured id.
    pub source_id: String,
    /// Operator-facing label.
    pub display_name: String,
    /// Numeric priority (lower = tried first).
    pub priority: i32,
    /// The source's answer or its typed error.
    pub result: Result<TickerLookupResult, MarketDataProviderError>,
}

/// One source's failure during a registry walk.
///
/// The orchestrator records these in `data_source_refresh_runs.per_source_failed`
/// so the audit names the source that failed (FR-032).
///
/// Implements FR-007 / FR-032 of spec 017.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFailure {
    /// The stable id of the source that failed.
    pub source_id: String,
    /// The typed error it returned.
    pub error: MarketDataProviderError,
}

/// One source skipped during a registry walk because its OAuth connection
/// was not ready. Safe/non-secret only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
/// Implements FR-010..FR-019 / FR-035..FR-037 of `specs/049-charles-schwab-data-source/spec.md`.
pub struct SourceSkip {
    /// Stable source id.
    pub source_id: String,
    /// Operator-facing display name.
    pub display_name: String,
    /// Why the source was skipped.
    pub state: SourceConnectionState,
    /// Safe message explaining the reconnect requirement.
    pub message: String,
}

/// The outcome of a registry walk.
///
/// Carries the answer (when a source produced one), the typed error that
/// ended the walk (when it did not), every source that failed along the
/// way, and every not-ready OAuth source skipped without contact.
///
/// Implements FR-005 / FR-007 / FR-032 of spec 017.
#[derive(Debug, Clone)]
pub struct WalkOutcome {
    /// The answer, when a source produced one.
    pub bar: Option<LatestBar>,
    /// The typed error that ended the walk, when it produced no answer.
    pub error: Option<MarketDataProviderError>,
    /// Every source that failed during the walk, in the order consulted.
    pub failures: Vec<SourceFailure>,
    /// Not-ready OAuth sources skipped before any upstream call.
    pub skipped: Vec<SourceSkip>,
}

/// One exact-symbol match produced by a lookup walk.
///
/// Implements FR-014 of `specs/018-load-reference-data/spec.md`.
#[derive(Debug, Clone, PartialEq)]
pub struct TickerLookupMatch {
    /// The source that returned the hit.
    pub source_id: String,
    /// The hit whose symbol matched the query exactly.
    pub hit: TickerLookupHit,
}

/// The outcome of a ticker-lookup walk.
///
/// `matches` carries every exact-symbol hit the first answering source
/// produced — zero (nothing recognized the symbol), one (unambiguous), or
/// several (the caller must refuse to guess).
///
/// Implements FR-014 of `specs/018-load-reference-data/spec.md`.
#[derive(Debug, Clone)]
pub struct TickerLookupWalk {
    /// Exact-symbol matches, in the answering source's order.
    pub matches: Vec<TickerLookupMatch>,
    /// The typed error that ended the walk, when it produced no match.
    pub error: Option<MarketDataProviderError>,
    /// Every source that failed during the walk, in the order consulted.
    pub failures: Vec<SourceFailure>,
    /// Not-ready OAuth sources skipped before any upstream call.
    pub skipped: Vec<SourceSkip>,
}

/// The outcome of a ranged registry walk.
///
/// Mirrors [`WalkOutcome`] for historical-range requests, so the caller can
/// tell "no enabled source supports this scheme" apart from "a source was
/// tried and failed".
///
/// Implements FR-009 of `specs/018-load-reference-data/spec.md`.
#[derive(Debug, Clone)]
pub struct RangeWalkOutcome {
    /// The answer, when a source produced one.
    pub range: Option<HistoricalRange>,
    /// The typed error that ended the walk, when it produced no answer.
    pub error: Option<MarketDataProviderError>,
    /// Every source that failed during the walk, in the order consulted.
    pub failures: Vec<SourceFailure>,
    /// Not-ready OAuth sources skipped before any upstream call.
    pub skipped: Vec<SourceSkip>,
}

/// Source-agnostic façade. Constructed at startup with one trait object per
/// configured source. Consumers call the registry, not individual providers.
///
/// Implements US3 of spec 017 and the runtime source control of spec 022.
pub struct DataSourceRegistry {
    /// Every configured provider, sorted by `source_id ASC`.
    all: Vec<Arc<dyn MarketDataProvider + Send + Sync>>,
    /// Runtime enabled state. The database is the authority when persisted;
    /// this lock holds the in-process projection.
    state: RwLock<RegistryState>,
    /// Shared provider concurrency/retry budget.
    budget: Arc<ProviderBudget>,
}

/// The mutable runtime projection of source enablement.
struct RegistryState {
    /// Enabled providers in `(priority ASC, source_id ASC)` order.
    enabled: Vec<Arc<dyn MarketDataProvider + Send + Sync>>,
    /// Enabled source ids, for membership checks.
    enabled_ids: BTreeSet<String>,
}

/// An immutable view of the enabled providers for one request.
///
/// A load takes one snapshot at entry; enabling/disabling a source after that
/// cannot change the run already in flight.
#[derive(Clone)]
/// Implements FR-026 / FR-028..FR-031 of spec 022.
pub struct RegistrySnapshot {
    providers: Vec<Arc<dyn MarketDataProvider + Send + Sync>>,
    configured_ids: BTreeSet<String>,
    budget: Arc<ProviderBudget>,
}

impl RegistrySnapshot {
    /// The shared provider budget this snapshot draws from.
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn provider_budget(&self) -> Arc<ProviderBudget> {
        Arc::clone(&self.budget)
    }

    /// Whether the id belongs to any configured source (enabled or not).
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn is_configured(&self, source_id: &str) -> bool {
        self.configured_ids.contains(source_id)
    }

    /// Enabled source ids in `(priority ASC, source_id ASC)` walking order.
    ///
    /// Consumers that need to apply a policy over "every source's answer"
    /// must use this order, not the alphabetical order of the answer map.
    ///
    /// Implements FR-020 of spec 017.
    pub fn source_ids_in_walk_order(&self) -> Vec<String> {
        self.providers
            .iter()
            .map(|provider| provider.source_id().to_string())
            .collect()
    }
}

impl DataSourceRegistry {
    /// Construct from a vec of providers. Validates unique `source_id`
    /// (FR-003); fails fast on duplicates with a typed error.
    ///
    /// Every provider is kept for enumeration and future enablement. The
    /// initial enabled set comes from each provider's `enabled()` (the
    /// deployment default); a database-backed builder overrides it.
    pub fn new(
        providers: Vec<Arc<dyn MarketDataProvider + Send + Sync>>,
    ) -> Result<Self, MarketDataProviderError> {
        Self::new_with_budget(providers, ProviderBudget::default())
    }

    /// Construct with an explicit provider budget.
    ///
    /// Implements FR-014 of `specs/034-production-hardening/spec.md`.
    pub fn new_with_budget(
        providers: Vec<Arc<dyn MarketDataProvider + Send + Sync>>,
        budget: ProviderBudget,
    ) -> Result<Self, MarketDataProviderError> {
        let mut ids_seen = BTreeSet::new();
        for p in &providers {
            if !ids_seen.insert(p.source_id().to_string()) {
                return Err(MarketDataProviderError::Validation(format!(
                    "duplicate source_id '{}'",
                    p.source_id()
                )));
            }
        }
        let mut all = providers;
        all.sort_by(|a, b| a.source_id().cmp(b.source_id()));

        let mut enabled: Vec<Arc<dyn MarketDataProvider + Send + Sync>> =
            all.iter().filter(|p| p.enabled()).cloned().collect();
        sort_by_priority(&mut enabled);
        let enabled_ids = enabled
            .iter()
            .map(|p| p.source_id().to_string())
            .collect::<BTreeSet<_>>();

        Ok(Self {
            all,
            state: RwLock::new(RegistryState {
                enabled,
                enabled_ids,
            }),
            budget: Arc::new(budget),
        })
    }

    fn read_state(&self) -> RwLockReadGuard<'_, RegistryState> {
        self.state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write_state(&self) -> RwLockWriteGuard<'_, RegistryState> {
        self.state
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Take an immutable snapshot of the enabled providers.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn snapshot(&self) -> RegistrySnapshot {
        RegistrySnapshot {
            providers: self.read_state().enabled.clone(),
            configured_ids: self.all.iter().map(|p| p.source_id().to_string()).collect(),
            budget: Arc::clone(&self.budget),
        }
    }

    /// Enable or disable an already-configured source at runtime.
    ///
    /// This only updates the in-process projection; the caller persists the
    /// change first. An unknown id is a typed validation error.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn set_enabled(
        &self,
        source_id: &str,
        enabled: bool,
    ) -> Result<(), MarketDataProviderError> {
        let provider = self
            .all
            .iter()
            .find(|p| p.source_id() == source_id)
            .cloned()
            .ok_or_else(|| {
                MarketDataProviderError::Validation(format!("unknown source '{source_id}'"))
            })?;

        let mut state = self.write_state();
        if enabled {
            if state.enabled_ids.insert(source_id.to_string()) {
                state.enabled.push(provider);
                sort_by_priority(&mut state.enabled);
            }
        } else if state.enabled_ids.remove(source_id) {
            state.enabled.retain(|p| p.source_id() != source_id);
        }
        Ok(())
    }

    /// List every configured source with runtime state and domain metadata.
    ///
    /// `domain` controls `selectable_for_domain`; when absent, the field
    /// equals `enabled`.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn catalog(&self, domain: Option<DataDomain>) -> Vec<SourceCatalogEntry> {
        let state = self.read_state();
        let mut entries: Vec<SourceCatalogEntry> = self
            .all
            .iter()
            .map(|p| {
                let is_enabled = state.enabled_ids.contains(p.source_id());
                let domains = p.supported_data_domains();
                let selectable = is_enabled
                    && domain.is_none_or(|d| domains.iter().any(|value| value == d.as_str()));
                let unavailable_reason = if !is_enabled {
                    Some("Source is disabled".to_string())
                } else if !selectable {
                    Some("Source cannot serve this domain".to_string())
                } else {
                    None
                };
                SourceCatalogEntry {
                    source_id: p.source_id().to_string(),
                    display_name: p.display_name().to_string(),
                    enabled: is_enabled,
                    priority: p.priority(),
                    supported_schemes: p.supported_schemes().to_vec(),
                    supported_data_domains: domains,
                    selectable_for_domain: selectable,
                    unavailable_reason,
                    connection: p.connection_status(),
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.source_id.cmp(&b.source_id))
        });
        entries
    }

    /// List every configured source, enabled or not, in `source_id ASC`
    /// order (FR-002). Disabled sources appear with `enabled: false`.
    pub fn enumerate_sources(&self) -> Vec<SourceDescriptor> {
        let state = self.read_state();
        self.all
            .iter()
            .map(|p| SourceDescriptor {
                source_id: p.source_id().to_string(),
                display_name: p.display_name().to_string(),
                enabled: state.enabled_ids.contains(p.source_id()),
                priority: p.priority(),
                supported_schemes: p.supported_schemes().to_vec(),
                supported_data_domains: p.supported_data_domains(),
                connection: p.connection_status(),
            })
            .collect()
    }

    /// Returns the count of enabled sources.
    ///
    /// Implements FR-002 of spec 017 (reconciliation requires >= 2).
    pub fn enabled_count(&self) -> usize {
        self.read_state().enabled.len()
    }

    /// "First success" walk. Walks enabled providers in
    /// `(priority, source_id)` order; calls the first one whose
    /// `supported_schemes` contains the request's scheme; on
    /// `Transient` / `RateLimited` falls over; on `NotFound` /
    /// `InvalidInput` / `Unsupported` / `Unauthorized` /
    /// `Infrastructure` returns immediately.
    ///
    /// Implements FR-005 of spec 017.
    pub async fn get_latest_bar(
        &self,
        request: LatestBarRequest,
    ) -> Result<LatestBar, MarketDataProviderError> {
        self.snapshot().get_latest_bar(request).await
    }

    /// The "first success" walk, plus the per-source failures it encountered.
    ///
    /// Implements FR-005 / FR-007 / FR-032 of spec 017.
    pub async fn walk_latest_bar(&self, request: LatestBarRequest) -> WalkOutcome {
        self.snapshot().walk_latest_bar(request).await
    }

    /// Same walking policy as `get_latest_bar`, for `get_historical_range`.
    ///
    /// Implements FR-005 of spec 017.
    pub async fn get_historical_range(
        &self,
        request: HistoricalRangeRequest,
    ) -> Result<HistoricalRange, MarketDataProviderError> {
        self.snapshot().get_historical_range(request).await
    }

    /// The ranged "first success" walk, plus the per-source failures.
    ///
    /// Implements FR-009 of spec 018.
    pub async fn walk_historical_range(
        &self,
        request: HistoricalRangeRequest,
        preferred_source: Option<&str>,
    ) -> RangeWalkOutcome {
        self.snapshot()
            .walk_historical_range(request, preferred_source)
            .await
    }

    /// The ticker-lookup walk used by asset creation.
    ///
    /// Implements FR-014 of spec 018.
    pub async fn walk_ticker_lookup_exact(
        &self,
        query: &str,
        scheme: &str,
        preferred_source: Option<&str>,
    ) -> TickerLookupWalk {
        self.snapshot()
            .walk_ticker_lookup_exact(query, scheme, preferred_source)
            .await
    }

    /// "Every enabled source's answer" for latest bars.
    ///
    /// Implements FR-006 of spec 017.
    pub async fn every_source_latest_bar(
        &self,
        request: LatestBarRequest,
    ) -> BTreeMap<String, Result<LatestBar, MarketDataProviderError>> {
        self.snapshot().every_source_latest_bar(request).await
    }

    /// "Every enabled source's answer" for ticker lookup.
    ///
    /// Implements FR-006 / FR-012 of spec 017.
    pub async fn every_source_lookup_ticker(
        &self,
        request: TickerLookupRequest,
    ) -> BTreeMap<String, Result<TickerLookupResult, MarketDataProviderError>> {
        self.snapshot().every_source_lookup_ticker(request).await
    }

    /// Detailed "every source's answer" lookup plus skipped not-ready sources.
    /// Implements FR-010..FR-019 / FR-035..FR-037 of `specs/049-charles-schwab-data-source/spec.md`.
    pub async fn every_source_lookup_ticker_detailed(
        &self,
        request: TickerLookupRequest,
    ) -> (
        BTreeMap<String, Result<TickerLookupResult, MarketDataProviderError>>,
        Vec<SourceSkip>,
    ) {
        self.snapshot()
            .every_source_lookup_ticker_detailed(request)
            .await
    }
}

impl RegistrySnapshot {
    /// "First success" walk over this snapshot.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub async fn get_latest_bar(
        &self,
        request: LatestBarRequest,
    ) -> Result<LatestBar, MarketDataProviderError> {
        let outcome = self.walk_latest_bar(request).await;
        match (outcome.bar, outcome.error) {
            (Some(bar), _) => Ok(bar),
            (None, Some(error)) => Err(error),
            (None, None) => Err(MarketDataProviderError::Infrastructure(
                "registry walked all enabled candidates without a final answer".into(),
            )),
        }
    }

    /// The "first success" walk over this snapshot, with failures/skips.
    /// Implements FR-026 / FR-028..FR-031 of spec 022 and FR-033 of spec 049.
    pub async fn walk_latest_bar(&self, request: LatestBarRequest) -> WalkOutcome {
        let candidates = self.candidates_for(&request.identifier.scheme);
        if candidates.is_empty() {
            return WalkOutcome {
                bar: None,
                error: Some(MarketDataProviderError::NotFound(format!(
                    "no enabled source supports scheme '{}'",
                    request.identifier.scheme
                ))),
                failures: Vec::new(),
                skipped: Vec::new(),
            };
        }
        let mut last_retryable: Option<MarketDataProviderError> = None;
        let mut failures: Vec<SourceFailure> = Vec::new();
        let mut skipped: Vec<SourceSkip> = Vec::new();
        for provider in &candidates {
            if let Some(skip) = connection_skip(provider.as_ref(), None) {
                skipped.push(skip);
                continue;
            }
            match self
                .budget
                .run(provider.source_id(), || {
                    provider.get_latest_bar(request.clone())
                })
                .await
            {
                Ok(bar) => {
                    return WalkOutcome {
                        bar: Some(bar),
                        error: None,
                        failures,
                        skipped,
                    };
                }
                Err(e) if e.should_fallover() => {
                    tracing::warn!(
                        source_id = provider.source_id(),
                        error = %e,
                        "provider returned retryable error; falling over"
                    );
                    failures.push(SourceFailure {
                        source_id: provider.source_id().to_string(),
                        error: e.clone(),
                    });
                    last_retryable = Some(e);
                }
                Err(e) => {
                    tracing::info!(
                        source_id = provider.source_id(),
                        error = %e,
                        "provider returned final error; not falling over"
                    );
                    failures.push(SourceFailure {
                        source_id: provider.source_id().to_string(),
                        error: e.clone(),
                    });
                    return WalkOutcome {
                        bar: None,
                        error: Some(e),
                        failures,
                        skipped,
                    };
                }
            }
        }
        WalkOutcome {
            bar: None,
            error: Some(last_retryable.unwrap_or_else(|| skip_error(&skipped))),
            failures,
            skipped,
        }
    }

    /// Same walking policy as `get_latest_bar`, for `get_historical_range`.
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub async fn get_historical_range(
        &self,
        request: HistoricalRangeRequest,
    ) -> Result<HistoricalRange, MarketDataProviderError> {
        let candidates = self.candidates_for(&request.identifier.scheme);
        if candidates.is_empty() {
            return Err(MarketDataProviderError::NotFound(format!(
                "no enabled source supports scheme '{}'",
                request.identifier.scheme
            )));
        }
        let mut last_retryable: Option<MarketDataProviderError> = None;
        let mut skipped: Vec<SourceSkip> = Vec::new();
        for provider in &candidates {
            if let Some(skip) = connection_skip(provider.as_ref(), None) {
                skipped.push(skip);
                continue;
            }
            match self
                .budget
                .run(provider.source_id(), || {
                    provider.get_historical_range(request.clone())
                })
                .await
            {
                Ok(range) => return Ok(range),
                Err(e) if e.should_fallover() => {
                    last_retryable = Some(e);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_retryable.unwrap_or_else(|| skip_error(&skipped)))
    }

    /// The ranged "first success" walk over this snapshot.
    /// Implements FR-026 / FR-028..FR-031 of spec 022 and FR-033 of spec 049.
    pub async fn walk_historical_range(
        &self,
        request: HistoricalRangeRequest,
        preferred_source: Option<&str>,
    ) -> RangeWalkOutcome {
        let mut candidates = self.candidates_for(&request.identifier.scheme);
        if candidates.is_empty() {
            return RangeWalkOutcome {
                range: None,
                error: Some(MarketDataProviderError::NotFound(format!(
                    "no enabled source supports scheme '{}'",
                    request.identifier.scheme
                ))),
                failures: Vec::new(),
                skipped: Vec::new(),
            };
        }
        if let Some(preferred) = preferred_source {
            move_to_front(&mut candidates, preferred);
        }

        let mut last_retryable: Option<MarketDataProviderError> = None;
        let mut failures: Vec<SourceFailure> = Vec::new();
        let mut skipped: Vec<SourceSkip> = Vec::new();
        for provider in &candidates {
            if let Some(skip) = connection_skip(provider.as_ref(), preferred_source) {
                skipped.push(skip);
                continue;
            }
            match self
                .budget
                .run(provider.source_id(), || {
                    provider.get_historical_range(request.clone())
                })
                .await
            {
                Ok(range) => {
                    return RangeWalkOutcome {
                        range: Some(range),
                        error: None,
                        failures,
                        skipped,
                    };
                }
                Err(e) if e.should_fallover() => {
                    tracing::warn!(
                        source_id = provider.source_id(),
                        error = %e,
                        "provider returned retryable error; falling over"
                    );
                    failures.push(SourceFailure {
                        source_id: provider.source_id().to_string(),
                        error: e.clone(),
                    });
                    last_retryable = Some(e);
                }
                Err(e) => {
                    tracing::info!(
                        source_id = provider.source_id(),
                        error = %e,
                        "provider returned final error; not falling over"
                    );
                    failures.push(SourceFailure {
                        source_id: provider.source_id().to_string(),
                        error: e.clone(),
                    });
                    return RangeWalkOutcome {
                        range: None,
                        error: Some(e),
                        failures,
                        skipped,
                    };
                }
            }
        }
        RangeWalkOutcome {
            range: None,
            error: Some(last_retryable.unwrap_or_else(|| skip_error(&skipped))),
            failures,
            skipped,
        }
    }

    /// The ticker-lookup walk over this snapshot.
    /// Implements FR-026 / FR-028..FR-031 of spec 022 and FR-033 of spec 049.
    pub async fn walk_ticker_lookup_exact(
        &self,
        query: &str,
        scheme: &str,
        preferred_source: Option<&str>,
    ) -> TickerLookupWalk {
        let mut candidates = self.candidates_for(scheme);
        if candidates.is_empty() {
            return TickerLookupWalk {
                matches: Vec::new(),
                error: Some(MarketDataProviderError::NotFound(format!(
                    "no enabled source supports scheme '{scheme}'"
                ))),
                failures: Vec::new(),
                skipped: Vec::new(),
            };
        }
        if let Some(preferred) = preferred_source {
            move_to_front(&mut candidates, preferred);
        }

        let mut failures: Vec<SourceFailure> = Vec::new();
        let mut skipped: Vec<SourceSkip> = Vec::new();
        let mut last_retryable: Option<MarketDataProviderError> = None;
        for provider in &candidates {
            if let Some(skip) = connection_skip(provider.as_ref(), preferred_source) {
                skipped.push(skip);
                continue;
            }
            let request = TickerLookupRequest {
                query: query.to_string(),
            };
            match self
                .budget
                .run(provider.source_id(), || {
                    provider.lookup_ticker(request.clone())
                })
                .await
            {
                Ok(result) => {
                    let matches: Vec<TickerLookupMatch> = result
                        .hits
                        .into_iter()
                        .filter(|hit| hit.symbol.eq_ignore_ascii_case(query))
                        .map(|hit| TickerLookupMatch {
                            source_id: provider.source_id().to_string(),
                            hit,
                        })
                        .collect();
                    if !matches.is_empty() {
                        return TickerLookupWalk {
                            matches,
                            error: None,
                            failures,
                            skipped,
                        };
                    }
                }
                Err(e) if e.should_fallover() => {
                    failures.push(SourceFailure {
                        source_id: provider.source_id().to_string(),
                        error: e.clone(),
                    });
                    last_retryable = Some(e);
                }
                Err(e) => {
                    failures.push(SourceFailure {
                        source_id: provider.source_id().to_string(),
                        error: e.clone(),
                    });
                    return TickerLookupWalk {
                        matches: Vec::new(),
                        error: Some(e),
                        failures,
                        skipped,
                    };
                }
            }
        }

        TickerLookupWalk {
            matches: Vec::new(),
            error: Some(last_retryable.unwrap_or_else(|| {
                if skipped.is_empty() {
                    MarketDataProviderError::NotFound(format!(
                        "no enabled source recognizes symbol '{query}'"
                    ))
                } else {
                    skip_error(&skipped)
                }
            })),
            failures,
            skipped,
        }
    }
}

impl RegistrySnapshot {
    /// "Every enabled source's answer" for latest bars.
    /// Implements FR-010..FR-019 / FR-035..FR-037 of `specs/049-charles-schwab-data-source/spec.md`.
    pub async fn every_source_latest_bar(
        &self,
        request: LatestBarRequest,
    ) -> BTreeMap<String, Result<LatestBar, MarketDataProviderError>> {
        let mut out = BTreeMap::new();
        for provider in &self.providers {
            let outcome = self
                .budget
                .run(provider.source_id(), || {
                    provider.get_latest_bar(request.clone())
                })
                .await;
            out.insert(provider.source_id().to_string(), outcome);
        }
        out
    }

    /// "Every enabled source's answer" for ticker lookup plus skipped
    /// not-ready OAuth sources (no upstream contact for skipped sources).
    /// Implements FR-010..FR-019 / FR-035..FR-037 of `specs/049-charles-schwab-data-source/spec.md`.
    pub async fn every_source_lookup_ticker_detailed(
        &self,
        request: TickerLookupRequest,
    ) -> (
        BTreeMap<String, Result<TickerLookupResult, MarketDataProviderError>>,
        Vec<SourceSkip>,
    ) {
        let mut out = BTreeMap::new();
        let mut skipped = Vec::new();
        for provider in &self.providers {
            if let Some(skip) = connection_skip(provider.as_ref(), None) {
                skipped.push(skip);
                continue;
            }
            let outcome = self
                .budget
                .run(provider.source_id(), || {
                    provider.lookup_ticker(request.clone())
                })
                .await;
            out.insert(provider.source_id().to_string(), outcome);
        }
        (out, skipped)
    }

    /// "Every enabled source's answer" for ticker lookup.
    /// Implements FR-010..FR-019 / FR-035..FR-037 of `specs/049-charles-schwab-data-source/spec.md`.
    pub async fn every_source_lookup_ticker(
        &self,
        request: TickerLookupRequest,
    ) -> BTreeMap<String, Result<TickerLookupResult, MarketDataProviderError>> {
        self.every_source_lookup_ticker_detailed(request).await.0
    }

    /// Enabled providers that can serve `domain` and answer a free-text
    /// ticker lookup.
    ///
    /// Implements FR-003 of `specs/026-identifier-search/spec.md`.
    pub fn search_providers(
        &self,
        domain: &DataDomain,
    ) -> Vec<Arc<dyn MarketDataProvider + Send + Sync>> {
        self.providers
            .iter()
            .filter(|provider| {
                provider
                    .supported_data_domains()
                    .iter()
                    .any(|value| value == domain.as_str())
                    && supports_ticker_lookup(provider.supported_schemes())
            })
            .cloned()
            .collect()
    }

    /// Asks every eligible source for a free-text ticker/name lookup
    /// concurrently, keeping each typed outcome.
    ///
    /// Implements FR-003 / FR-026 / FR-028 of
    /// `specs/026-identifier-search/spec.md`.
    pub async fn search_ticker_lookup(
        &self,
        query: &str,
        domain: &DataDomain,
    ) -> Vec<SourceLookupOutcome> {
        let providers = self.search_providers(domain);
        let query = query.to_string();
        let budget = Arc::clone(&self.budget);
        let futures = providers.iter().map(|provider| {
            let query = query.clone();
            let budget = Arc::clone(&budget);
            async move {
                let result = budget
                    .run(provider.source_id(), || {
                        provider.lookup_ticker(TickerLookupRequest {
                            query: query.clone(),
                        })
                    })
                    .await;
                SourceLookupOutcome {
                    source_id: provider.source_id().to_string(),
                    display_name: provider.display_name().to_string(),
                    priority: provider.priority(),
                    result,
                }
            }
        });
        futures::future::join_all(futures).await
    }

    /// Filters the snapshot to providers whose `supported_schemes` contains
    /// `scheme` (with `TICKER:*` matching any `TICKER:XXX`).
    /// Implements FR-026 / FR-028..FR-031 of spec 022.
    pub fn candidates_for(&self, scheme: &str) -> Vec<Arc<dyn MarketDataProvider + Send + Sync>> {
        self.providers
            .iter()
            .filter(|p| scheme_matches(p.supported_schemes(), scheme))
            .cloned()
            .collect()
    }
}

/// Returns a skip record when a non-explicit provider is not ready.
fn connection_skip(
    provider: &(dyn MarketDataProvider + Send + Sync),
    explicit_source: Option<&str>,
) -> Option<SourceSkip> {
    if explicit_source == Some(provider.source_id()) {
        return None;
    }
    let status = provider.connection_status()?;
    if status.is_ready() {
        return None;
    }
    let message = status.message.unwrap_or_else(|| match status.state {
        SourceConnectionState::NotConnected => {
            "Authorization required; connect this source to continue.".to_string()
        }
        SourceConnectionState::ReconnectRequired => {
            "Reconnection required; authorize this source again to continue.".to_string()
        }
        SourceConnectionState::Connected => String::new(),
    });
    Some(SourceSkip {
        source_id: provider.source_id().to_string(),
        display_name: provider.display_name().to_string(),
        state: status.state,
        message,
    })
}

/// Typed error used when every eligible candidate was skipped for auth.
fn skip_error(skipped: &[SourceSkip]) -> MarketDataProviderError {
    if let Some(first) = skipped.first() {
        return MarketDataProviderError::Unauthorized(format!(
            "{} was skipped: {}",
            first.display_name, first.message
        ));
    }
    MarketDataProviderError::Infrastructure(
        "registry walked all enabled candidates without a final answer".into(),
    )
}

fn sort_by_priority(providers: &mut [Arc<dyn MarketDataProvider + Send + Sync>]) {
    providers.sort_by(|a, b| {
        a.priority()
            .cmp(&b.priority())
            .then_with(|| a.source_id().cmp(b.source_id()))
    });
}

/// Moves the named source to the front of the candidate list.
///
/// A preferred source that is not among the candidates (disabled, or unable
/// to answer this scheme) is simply not present — the order is unchanged.
///
/// Implements FR-013 of `specs/018-load-reference-data/spec.md`.
fn move_to_front(
    candidates: &mut Vec<Arc<dyn MarketDataProvider + Send + Sync>>,
    preferred_source: &str,
) {
    if let Some(index) = candidates
        .iter()
        .position(|provider| provider.source_id() == preferred_source)
    {
        let preferred = candidates.remove(index);
        candidates.insert(0, preferred);
    }
}

/// Whether a source declares it can answer free-text ticker lookups.
fn supports_ticker_lookup(supported: &[String]) -> bool {
    supported
        .iter()
        .any(|scheme| matches!(scheme.as_str(), "TICKER" | "TICKER:*" | "*"))
}

fn scheme_matches(supported: &[String], scheme: &str) -> bool {
    for s in supported {
        if s == scheme {
            return true;
        }
        if let Some(prefix) = s.strip_suffix(":*")
            && scheme.starts_with(prefix)
            && scheme.contains(':')
        {
            return true;
        }
        if s == "*" {
            return true;
        }
    }
    false
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::market_data::config::DataSourceConfig;
    use async_trait::async_trait;
    use chrono::Utc;
    use std::collections::HashMap;
    use std::sync::Mutex;

    use crate::market_data::error::MarketDataProviderError;
    use crate::market_data::types::{
        HistoricalRange, LatestBar, LatestBarRequest, PriceBar, TickerLookupHit,
        TickerLookupResult, TypedIdentifier,
    };

    /// A `MockMarketDataProvider` driven by per-method response maps.
    ///
    /// Implements the trait contract of FR-001 of spec 017; used to
    /// exercise the registry's failover behavior offline.
    pub struct MockMarketDataProvider {
        pub id: String,
        pub display: String,
        pub schemes: Vec<String>,
        pub priority: i32,
        pub enabled: bool,
        pub latest: HashMap<String, Result<LatestBar, MarketDataProviderError>>,
        /// Per-key responses for `get_historical_range`.
        pub historical: HashMap<String, Result<HistoricalRange, MarketDataProviderError>>,
        /// Per-query responses for `lookup_ticker`.
        pub lookup: HashMap<String, Result<TickerLookupResult, MarketDataProviderError>>,
    }

    impl MockMarketDataProvider {
        /// Constructs a mock provider with the given identity.
        ///
        /// Implements FR-001 of spec 017.
        pub fn new(id: &str, schemes: &[&str], priority: i32) -> Self {
            Self {
                id: id.to_string(),
                display: id.to_string(),
                schemes: schemes.iter().map(|s| s.to_string()).collect(),
                priority,
                enabled: true,
                latest: HashMap::new(),
                historical: HashMap::new(),
                lookup: HashMap::new(),
            }
        }
    }

    #[async_trait]
    impl MarketDataProvider for MockMarketDataProvider {
        fn source_id(&self) -> &str {
            &self.id
        }
        fn display_name(&self) -> &str {
            &self.display
        }
        fn supported_schemes(&self) -> &[String] {
            &self.schemes
        }
        fn enabled(&self) -> bool {
            self.enabled
        }
        fn priority(&self) -> i32 {
            self.priority
        }

        async fn get_latest_bar(
            &self,
            request: LatestBarRequest,
        ) -> Result<LatestBar, MarketDataProviderError> {
            let key = format!("{}:{}", request.identifier.scheme, request.identifier.value);
            match self.latest.get(&key) {
                Some(r) => match r {
                    Ok(bar) => Ok(bar.clone()),
                    Err(e) => Err(e.clone()),
                },
                None => Err(MarketDataProviderError::NotFound(format!(
                    "mock {key} not configured"
                ))),
            }
        }

        async fn get_historical_range(
            &self,
            request: crate::market_data::types::HistoricalRangeRequest,
        ) -> Result<HistoricalRange, MarketDataProviderError> {
            let key = format!("{}:{}", request.identifier.scheme, request.identifier.value);
            match self.historical.get(&key) {
                Some(r) => match r {
                    Ok(range) => Ok(range.clone()),
                    Err(e) => Err(e.clone()),
                },
                None => Err(MarketDataProviderError::Unsupported(
                    "mock: historical_range not implemented".into(),
                )),
            }
        }

        async fn lookup_ticker(
            &self,
            request: TickerLookupRequest,
        ) -> Result<TickerLookupResult, MarketDataProviderError> {
            match self.lookup.get(&request.query) {
                Some(r) => match r {
                    Ok(result) => Ok(result.clone()),
                    Err(e) => Err(e.clone()),
                },
                None => Err(MarketDataProviderError::Unsupported(
                    "mock: lookup not implemented".into(),
                )),
            }
        }
    }

    fn make_bar(source: &str) -> LatestBar {
        use chrono::NaiveDate;
        use rust_decimal::Decimal;
        LatestBar {
            bar: PriceBar {
                as_of_date: NaiveDate::from_ymd_opt(2026, 1, 2).expect("date"),
                open: Decimal::new(100, 0),
                high: Decimal::new(101, 0),
                low: Decimal::new(99, 0),
                close: Decimal::new(100, 0),
                adjclose: Decimal::new(100, 0),
                volume: 1_000_000,
            },
            knowledge_date: NaiveDate::from_ymd_opt(2026, 1, 2).expect("date"),
            source_id: source.to_string(),
        }
    }

    #[test]
    fn registry_new_rejects_duplicate_source_id() {
        let a: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("a", &["TICKER"], 10));
        let b: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("a", &["TICKER"], 20));
        let result = DataSourceRegistry::new(vec![a, b]);
        assert!(matches!(
            result,
            Err(MarketDataProviderError::Validation(ref msg)) if msg.contains("duplicate")
        ));
    }

    #[test]
    fn enumerate_lists_by_source_id_asc() {
        let a: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("beta", &["TICKER"], 30));
        let b: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("alpha", &["ISIN"], 10));
        let registry = DataSourceRegistry::new(vec![a, b]).expect("registry");
        let sources = registry.enumerate_sources();
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].source_id, "alpha");
        assert_eq!(sources[1].source_id, "beta");
    }

    #[tokio::test]
    async fn get_latest_bar_walks_in_priority_order() {
        let mut a = MockMarketDataProvider::new("a_low_priority", &["TICKER"], 20);
        a.latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("a_low_priority")));
        let mut b = MockMarketDataProvider::new("b_high_priority", &["TICKER"], 10);
        b.latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("b_high_priority")));
        let a_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(a);
        let b_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(b);
        let registry = DataSourceRegistry::new(vec![a_arc, b_arc]).expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let bar = registry.get_latest_bar(request).await.expect("bar");
        assert_eq!(bar.source_id, "b_high_priority");
    }

    #[tokio::test]
    async fn transient_error_falls_over_to_next_provider() {
        let mut a = MockMarketDataProvider::new("a_transient", &["TICKER"], 10);
        a.latest.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient(
                "upstream timeout".into(),
            )),
        );
        let mut b = MockMarketDataProvider::new("b_ok", &["TICKER"], 20);
        b.latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("b_ok")));
        let a_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(a);
        let b_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(b);
        let registry = DataSourceRegistry::new(vec![a_arc, b_arc]).expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let bar = registry.get_latest_bar(request).await.expect("bar");
        assert_eq!(bar.source_id, "b_ok");
    }

    #[tokio::test]
    async fn not_found_is_final_no_fallover() {
        let mut a = MockMarketDataProvider::new("a_nf", &["TICKER"], 10);
        a.latest.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::NotFound("AAPL not in a".into())),
        );
        let mut b = MockMarketDataProvider::new("b_ok", &["TICKER"], 20);
        b.latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("b_ok")));
        let a_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(a);
        let b_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(b);
        let registry = DataSourceRegistry::new(vec![a_arc, b_arc]).expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let err = registry.get_latest_bar(request).await.expect_err("err");
        assert!(matches!(err, MarketDataProviderError::NotFound(_)));
    }

    #[tokio::test]
    async fn no_source_supports_scheme_returns_not_found() {
        let a: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("a", &["ISIN"], 10));
        let registry = DataSourceRegistry::new(vec![a]).expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let err = registry.get_latest_bar(request).await.expect_err("err");
        assert!(
            matches!(err, MarketDataProviderError::NotFound(ref msg) if msg.contains("no enabled source"))
        );
    }

    #[tokio::test]
    async fn every_source_returns_per_source_map() {
        let mut a = MockMarketDataProvider::new("a", &["TICKER"], 10);
        a.latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("a")));
        let mut b = MockMarketDataProvider::new("b", &["TICKER"], 20);
        b.latest.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::NotFound("not in b".into())),
        );
        let a_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(a);
        let b_arc: Arc<dyn MarketDataProvider + Send + Sync> = Arc::new(b);
        let registry = DataSourceRegistry::new(vec![a_arc, b_arc]).expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let map = registry.every_source_latest_bar(request).await;
        assert_eq!(map.len(), 2);
        assert!(map["a"].is_ok());
        assert!(map["b"].is_err());
    }

    #[test]
    fn scheme_matches_handles_wildcards() {
        assert!(scheme_matches(&["TICKER".to_string()], "TICKER"));
        assert!(!scheme_matches(&["TICKER".to_string()], "ISIN"));
        assert!(scheme_matches(&["TICKER:*".to_string()], "TICKER:XNAS"));
        assert!(!scheme_matches(&["TICKER:*".to_string()], "TICKER"));
        assert!(scheme_matches(&["*".to_string()], "anything"));
    }

    /// Builds a registry with a single source that answers `TICKER`.
    ///
    /// Shared with the `refresh` module's identifier-picker tests.
    pub(crate) fn registry_with_ticker_source() -> DataSourceRegistry {
        let provider: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("mock", &["TICKER"], 10));
        DataSourceRegistry::new(vec![provider]).expect("registry")
    }

    // ---------- enabled_count / disabled-source filtering ----------

    /// `enabled_count` counts only the enabled providers; disabled ones stay
    /// in `enumerate_sources` (FR-002 / FR-004).
    #[test]
    fn enabled_count_counts_only_enabled_sources() {
        let mut enabled = MockMarketDataProvider::new("a_enabled", &["TICKER"], 10);
        enabled.enabled = true;
        let mut disabled = MockMarketDataProvider::new("b_disabled", &["TICKER"], 20);
        disabled.enabled = false;
        let registry = DataSourceRegistry::new(vec![
            Arc::new(enabled) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(disabled) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        assert_eq!(registry.enabled_count(), 1);
        // The disabled source is still enumerated, flagged as disabled.
        let sources = registry.enumerate_sources();
        assert_eq!(sources.len(), 2);
        assert!(!sources[1].enabled, "the disabled source must be flagged");
    }

    /// A disabled provider is skipped by the walk even when it is the only
    /// one that could answer the request (FR-004).
    #[tokio::test]
    async fn disabled_sources_are_not_walked() {
        let mut disabled = MockMarketDataProvider::new("only", &["TICKER"], 10);
        disabled.enabled = false;
        disabled
            .latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("only")));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(disabled) as Arc<dyn MarketDataProvider + Send + Sync>
        ])
        .expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let err = registry.get_latest_bar(request).await.expect_err("err");
        assert!(
            matches!(err, MarketDataProviderError::NotFound(ref msg) if msg.contains("no enabled source")),
            "got: {err:?}"
        );
    }

    // ---------- walk_latest_bar failure bookkeeping ----------

    /// A retryable error is recorded in `failures` and the walk continues to
    /// the next candidate (FR-005 / FR-007).
    #[tokio::test]
    async fn walk_latest_bar_records_retryable_failures() {
        let mut a = MockMarketDataProvider::new("a_retryable", &["TICKER"], 10);
        a.latest.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient("boom".into())),
        );
        let mut b = MockMarketDataProvider::new("b_ok", &["TICKER"], 20);
        b.latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("b_ok")));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let outcome = registry.walk_latest_bar(request).await;
        assert!(outcome.bar.is_some(), "the walk should have produced a bar");
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].source_id, "a_retryable");
        assert!(outcome.error.is_none());
    }

    /// A final (non-retryable) error ends the walk and is recorded in
    /// `failures` with the typed error (FR-005 / FR-007).
    #[tokio::test]
    async fn walk_latest_bar_records_final_failure() {
        let mut a = MockMarketDataProvider::new("a_final", &["TICKER"], 10);
        a.latest.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Unauthorized("no key".into())),
        );
        let mut b = MockMarketDataProvider::new("b_ok", &["TICKER"], 20);
        b.latest
            .insert("TICKER:AAPL".to_string(), Ok(make_bar("b_ok")));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let outcome = registry.walk_latest_bar(request).await;
        assert!(outcome.bar.is_none(), "a final error must stop the walk");
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].source_id, "a_final");
        assert!(matches!(
            outcome.error,
            Some(MarketDataProviderError::Unauthorized(_))
        ));
    }

    /// When every enabled candidate returns a retryable error, the walk
    /// surfaces the LAST retryable error and keeps every failure (FR-005).
    #[tokio::test]
    async fn walk_latest_bar_surfaces_last_retryable_error() {
        let mut a = MockMarketDataProvider::new("a_first", &["TICKER"], 10);
        a.latest.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient("first".into())),
        );
        let mut b = MockMarketDataProvider::new("b_last", &["TICKER"], 20);
        b.latest.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::RateLimited {
                msg: "budget exhausted".into(),
                retry_after: None,
            }),
        );
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let request = LatestBarRequest::now(TypedIdentifier::new("TICKER", "AAPL"));
        let outcome = registry.walk_latest_bar(request).await;
        assert!(outcome.bar.is_none());
        assert_eq!(outcome.failures.len(), 2);
        assert!(matches!(
            outcome.error,
            Some(MarketDataProviderError::RateLimited { .. })
        ));
    }

    // ---------- get_historical_range ----------

    /// The historical walk returns the first successful candidate's range.
    #[tokio::test]
    async fn get_historical_range_returns_first_success() {
        let mut a = MockMarketDataProvider::new("a_ok", &["TICKER"], 10);
        a.historical
            .insert("TICKER:AAPL".to_string(), Ok(make_range("a_ok", 2)));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>
        ])
        .expect("registry");
        let range = registry
            .get_historical_range(historical_request())
            .await
            .expect("range");
        assert_eq!(range.source_id, "a_ok");
        assert_eq!(range.bars.len(), 2);
    }

    /// No enabled source supports the scheme → `NotFound` (FR-005).
    #[tokio::test]
    async fn get_historical_range_without_candidates_returns_not_found() {
        let a: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("a", &["ISIN"], 10));
        let registry = DataSourceRegistry::new(vec![a]).expect("registry");
        let err = registry
            .get_historical_range(historical_request())
            .await
            .expect_err("err");
        assert!(
            matches!(err, MarketDataProviderError::NotFound(ref msg) if msg.contains("no enabled source")),
            "got: {err:?}"
        );
    }

    /// A retryable error falls over to the next candidate (FR-005).
    #[tokio::test]
    async fn get_historical_range_falls_over_on_retryable_error() {
        let mut a = MockMarketDataProvider::new("a_retryable", &["TICKER"], 10);
        a.historical.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient("boom".into())),
        );
        let mut b = MockMarketDataProvider::new("b_ok", &["TICKER"], 20);
        b.historical
            .insert("TICKER:AAPL".to_string(), Ok(make_range("b_ok", 1)));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let range = registry
            .get_historical_range(historical_request())
            .await
            .expect("range");
        assert_eq!(range.source_id, "b_ok");
    }

    /// A final error ends the historical walk immediately (FR-005).
    #[tokio::test]
    async fn get_historical_range_final_error_stops_the_walk() {
        let mut a = MockMarketDataProvider::new("a_final", &["TICKER"], 10);
        a.historical.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::InvalidInput("bad range".into())),
        );
        let mut b = MockMarketDataProvider::new("b_ok", &["TICKER"], 20);
        b.historical
            .insert("TICKER:AAPL".to_string(), Ok(make_range("b_ok", 1)));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let err = registry
            .get_historical_range(historical_request())
            .await
            .expect_err("err");
        assert!(matches!(err, MarketDataProviderError::InvalidInput(_)));
    }

    /// Every candidate retryable → the last retryable error is surfaced.
    #[tokio::test]
    async fn get_historical_range_surfaces_last_retryable_error() {
        let mut a = MockMarketDataProvider::new("a_first", &["TICKER"], 10);
        a.historical.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient("first".into())),
        );
        let mut b = MockMarketDataProvider::new("b_last", &["TICKER"], 20);
        b.historical.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient("last".into())),
        );
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let err = registry
            .get_historical_range(historical_request())
            .await
            .expect_err("err");
        assert!(
            matches!(err, MarketDataProviderError::Transient(ref msg) if msg == "last"),
            "got: {err:?}"
        );
    }

    // ---------- walk_historical_range ----------

    /// The ranged walk consults the named preferred source first, and the
    /// fail-over continues over the remaining sources (FR-013).
    #[tokio::test]
    async fn walk_historical_range_consults_the_preferred_source_first() {
        let mut preferred = MockMarketDataProvider::new("preferred", &["TICKER"], 20);
        preferred
            .historical
            .insert("TICKER:AAPL".to_string(), Ok(make_range("preferred", 1)));
        let mut normal = MockMarketDataProvider::new("normal", &["TICKER"], 10);
        normal
            .historical
            .insert("TICKER:AAPL".to_string(), Ok(make_range("normal", 1)));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(normal) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(preferred) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");

        let outcome = registry
            .walk_historical_range(historical_request(), Some("preferred"))
            .await;
        assert_eq!(
            outcome.range.expect("range").source_id,
            "preferred",
            "the named source must be consulted first"
        );
    }

    /// A preferred source that cannot answer is fell over, and the failure
    /// stays in the manifest (FR-013).
    #[tokio::test]
    async fn walk_historical_range_falls_over_from_the_preferred_source() {
        let mut preferred = MockMarketDataProvider::new("preferred", &["TICKER"], 20);
        preferred.historical.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient("boom".into())),
        );
        let mut normal = MockMarketDataProvider::new("normal", &["TICKER"], 10);
        normal
            .historical
            .insert("TICKER:AAPL".to_string(), Ok(make_range("normal", 1)));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(normal) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(preferred) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");

        let outcome = registry
            .walk_historical_range(historical_request(), Some("preferred"))
            .await;
        assert_eq!(outcome.range.expect("range").source_id, "normal");
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].source_id, "preferred");
    }

    /// An empty candidate set is signalled by exactly one contract:
    /// `range: None`, a `NotFound` error and an empty failure list.
    #[tokio::test]
    async fn walk_historical_range_without_candidates_reports_the_empty_contract() {
        let a: Arc<dyn MarketDataProvider + Send + Sync> =
            Arc::new(MockMarketDataProvider::new("a", &["ISIN"], 10));
        let registry = DataSourceRegistry::new(vec![a]).expect("registry");
        let outcome = registry
            .walk_historical_range(historical_request(), None)
            .await;
        assert!(outcome.range.is_none());
        assert!(outcome.failures.is_empty());
        assert!(matches!(
            outcome.error,
            Some(MarketDataProviderError::NotFound(ref msg)) if msg.contains("no enabled source")
        ));
    }

    /// The ranged walk records the failing source in its manifest.
    #[tokio::test]
    async fn walk_historical_range_records_the_failing_source() {
        let mut failing = MockMarketDataProvider::new("failing", &["TICKER"], 10);
        failing.historical.insert(
            "TICKER:AAPL".to_string(),
            Err(MarketDataProviderError::Transient("boom".into())),
        );
        let mut ok = MockMarketDataProvider::new("ok", &["TICKER"], 20);
        ok.historical
            .insert("TICKER:AAPL".to_string(), Ok(make_range("ok", 1)));
        let registry = DataSourceRegistry::new(vec![
            Arc::new(failing) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(ok) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let outcome = registry
            .walk_historical_range(historical_request(), None)
            .await;
        assert_eq!(outcome.range.expect("range").source_id, "ok");
        assert_eq!(outcome.failures.len(), 1);
        assert_eq!(outcome.failures[0].source_id, "failing");
    }

    // ---------- every_source_lookup_ticker ----------

    /// The lookup map carries every enabled source's answer, including the
    /// failures (FR-006 / FR-012).
    #[tokio::test]
    async fn every_source_lookup_ticker_returns_per_source_map() {
        let mut a = MockMarketDataProvider::new("a", &["TICKER"], 10);
        a.lookup.insert(
            "MSFT".to_string(),
            Ok(TickerLookupResult {
                hits: vec![make_hit("MSFT", 0.9)],
                source_id: "a".to_string(),
            }),
        );
        let mut b = MockMarketDataProvider::new("b", &["TICKER"], 20);
        b.lookup.insert(
            "MSFT".to_string(),
            Err(MarketDataProviderError::NotFound("no hit".into())),
        );
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");
        let map = registry
            .every_source_lookup_ticker(TickerLookupRequest {
                query: "MSFT".to_string(),
            })
            .await;
        assert_eq!(map.len(), 2);
        assert_eq!(map["a"].as_ref().expect("a").hits.len(), 1);
        assert!(map["b"].is_err());
    }

    // ---------- walk_ticker_lookup_exact ----------

    /// Only exact-symbol hits come back, and the walk stops at the first
    /// source that has one.
    #[tokio::test]
    async fn exact_lookup_ignores_fuzzy_hits_and_stops_at_the_first_match() {
        let mut a = MockMarketDataProvider::new("a", &["TICKER"], 10);
        a.lookup.insert(
            "QQQM".to_string(),
            Ok(TickerLookupResult {
                hits: vec![make_hit("QQQ", 0.99)],
                source_id: "a".to_string(),
            }),
        );
        let mut b = MockMarketDataProvider::new("b", &["TICKER"], 20);
        b.lookup.insert(
            "QQQM".to_string(),
            Ok(TickerLookupResult {
                hits: vec![make_hit("QQQM", 0.5)],
                source_id: "b".to_string(),
            }),
        );
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");

        let walk = registry
            .walk_ticker_lookup_exact("QQQM", "TICKER", None)
            .await;
        assert_eq!(walk.matches.len(), 1);
        assert_eq!(walk.matches[0].source_id, "b");
        assert_eq!(walk.matches[0].hit.symbol, "QQQM");
        assert!(walk.failures.is_empty());
    }

    /// The named preferred source is consulted first.
    #[tokio::test]
    async fn exact_lookup_honours_the_preferred_source() {
        let mut a = MockMarketDataProvider::new("a", &["TICKER"], 10);
        a.lookup.insert(
            "AAPL".to_string(),
            Ok(TickerLookupResult {
                hits: vec![make_hit("AAPL", 0.9)],
                source_id: "a".to_string(),
            }),
        );
        let mut b = MockMarketDataProvider::new("b", &["TICKER"], 20);
        b.lookup.insert(
            "AAPL".to_string(),
            Ok(TickerLookupResult {
                hits: vec![make_hit("AAPL", 0.9)],
                source_id: "b".to_string(),
            }),
        );
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>,
            Arc::new(b) as Arc<dyn MarketDataProvider + Send + Sync>,
        ])
        .expect("registry");

        let walk = registry
            .walk_ticker_lookup_exact("AAPL", "TICKER", Some("b"))
            .await;
        assert_eq!(walk.matches.len(), 1);
        assert_eq!(walk.matches[0].source_id, "b");
    }

    /// No exact hit and no failures is an authoritative "not recognized".
    #[tokio::test]
    async fn exact_lookup_without_a_match_reports_not_found() {
        let mut a = MockMarketDataProvider::new("a", &["TICKER"], 10);
        a.lookup.insert(
            "QQQM".to_string(),
            Ok(TickerLookupResult {
                hits: vec![make_hit("QQQ", 0.99)],
                source_id: "a".to_string(),
            }),
        );
        let registry = DataSourceRegistry::new(vec![
            Arc::new(a) as Arc<dyn MarketDataProvider + Send + Sync>
        ])
        .expect("registry");

        let walk = registry
            .walk_ticker_lookup_exact("QQQM", "TICKER", None)
            .await;
        assert!(walk.matches.is_empty());
        assert!(walk.failures.is_empty());
        assert!(matches!(
            walk.error,
            Some(MarketDataProviderError::NotFound(_))
        ));
    }

    /// A scheme with no candidate source is signalled without contacting
    /// anything.
    #[tokio::test]
    async fn exact_lookup_without_a_candidate_is_not_found() {
        let provider = MockMarketDataProvider::new("a", &["TICKER"], 10);
        let registry = DataSourceRegistry::new(vec![
            Arc::new(provider) as Arc<dyn MarketDataProvider + Send + Sync>
        ])
        .expect("registry");

        let walk = registry
            .walk_ticker_lookup_exact("US0378331005", "ISIN", None)
            .await;
        assert!(walk.matches.is_empty());
        assert!(walk.failures.is_empty());
        assert!(matches!(
            walk.error,
            Some(MarketDataProviderError::NotFound(_))
        ));
    }

    // ---------- fixtures ----------

    /// A historical request for `TICKER:AAPL` over a fixed date window.
    fn historical_request() -> crate::market_data::types::HistoricalRangeRequest {
        crate::market_data::types::HistoricalRangeRequest {
            identifier: TypedIdentifier::new("TICKER", "AAPL"),
            from: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).expect("date"),
            to: chrono::NaiveDate::from_ymd_opt(2026, 1, 31).expect("date"),
        }
    }

    /// A historical range with `bars` synthetic bars.
    fn make_range(source: &str, bars: usize) -> HistoricalRange {
        use chrono::NaiveDate;
        use rust_decimal::Decimal;
        HistoricalRange {
            bars: (0..bars)
                .map(|i| PriceBar {
                    as_of_date: NaiveDate::from_ymd_opt(2026, 1, 2).expect("date")
                        + chrono::Duration::days(i as i64),
                    open: Decimal::new(100, 0),
                    high: Decimal::new(101, 0),
                    low: Decimal::new(99, 0),
                    close: Decimal::new(100, 0),
                    adjclose: Decimal::new(100, 0),
                    volume: 1_000_000,
                })
                .collect(),
            knowledge_date: NaiveDate::from_ymd_opt(2026, 1, 2).expect("date"),
            source_id: source.to_string(),
        }
    }

    /// A single ticker-lookup hit.
    fn make_hit(symbol: &str, relevance: f64) -> TickerLookupHit {
        TickerLookupHit {
            symbol: symbol.to_string(),
            short_name: Some("Short".to_string()),
            long_name: Some("Long Name".to_string()),
            quote_type: Some("EQUITY".to_string()),
            exchange: Some("NMS".to_string()),
            currency: None,
            schemes: vec![("ISIN".to_string(), "US0378331005".to_string())],
            relevance: Some(relevance),
        }
    }

    // Suppress unused-import warning when #[cfg(test)] is dormant
    #[allow(dead_code)]
    fn _unused(_m: &Mutex<()>, _cfg: &DataSourceConfig, _u: &Utc) {}
}
