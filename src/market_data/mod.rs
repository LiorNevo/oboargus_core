//! Source-agnostic market data interface for obolargus.
//!
//! Implements US1..US5 of `specs/017-yahoo-data-source/spec.md`. The `provider`
//! module exposes the `MarketDataProvider` trait; `registry` is the
//! consumer-facing façade that walks configured providers; `refresh`,
//! `reconcile`, and `audit` are the operational entry points. `load` is the
//! batch reference-data load of spec 018, and `load_range` drives it once per
//! calendar day over a requested range.
//!
//! Writes go through the normalized `temporal::write_fact` /
//! `temporal::observations::append_observation` surface; market prices are
//! typed observations, never JSON payloads. Concrete providers live in
//! `obolargus_server::market_data_provider` to honor `obolargus_core`'s
//! dependency-light rule.

#![forbid(unsafe_code)]

pub mod audit;
pub mod calendar;
pub mod config;
pub mod data_domain;
pub mod data_sources;
pub mod error;
pub mod history;
pub mod history_load;
pub mod identifier_mapping;
pub mod identifier_search;
pub mod load;
pub mod load_range;
pub mod provider;
pub mod reconcile;
pub mod refresh;
pub mod registry;
pub mod source_state;
pub mod types;

pub use audit::{
    DataSourceRefreshCounters, ReconciliationAuditRow, RefreshRunRow, finish_refresh_run,
    record_reconciliation_audit, start_refresh_run,
};
pub use config::{DataSourceConfig, MarketDataConfig};
pub use data_domain::DataDomain;
pub use data_sources::{DataSourceRow, list_data_sources, upsert_data_source};
pub use error::MarketDataProviderError;
pub use load::{
    AssetCreation, CreationDecline, CurrencySource, DEFAULT_ASSET_CURRENCY, IdentifierLoadConfig,
    IdentifierLoadReport, LoadIdentifierOutcome, LoadOutcome, RunStatus, SourceNotice,
    StoredFactDetail, notices_from_identifiers, run_identifier_load,
};
pub use load_range::{
    DateLoadSummary, IdentifierRangeLoadConfig, IdentifierRangeLoadReport, MAX_CONCURRENCY,
    RangeLoadTotals, run_identifier_range_load,
};
pub use provider::{MarketDataProvider, SourceConnectionState, SourceConnectionStatus};
pub use reconcile::{ReconcileConfig, ReconcileSummary, ReconciliationPolicy, run_reconcile};
pub use refresh::{RefreshConfig, RefreshSummary, run_refresh};
pub use registry::{
    DataSourceRegistry, ProviderBudget, RegistrySnapshot, SourceCatalogEntry, SourceDescriptor,
    SourceSkip,
};
pub use source_state::{SourceStateChange, SourceStateChangeResult, set_source_enabled};
pub use types::{
    HistoricalRange, HistoricalRangeRequest, LatestBar, LatestBarRequest, PriceBar,
    TickerLookupHit, TickerLookupRequest, TickerLookupResult, TypedIdentifier,
};
