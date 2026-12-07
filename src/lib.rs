//! obolargus-core: shared financial domain library.
//!
//! This crate is the shared dependency target of
//! [`obolargus-server`](https://github.com/LiorNevo/obolargus-server) and
//! [`obolargus-cli`](https://github.com/LiorNevo/obolargus-cli). It owns the
//! domain model, bitemporal facts, market-data load/calendars, document
//! imports, the automation engine, BX Wealth corpus handling, the Morpheus
//! agent domain, and the data-dictionary projection. Design notes live in
//! `specs/architecture/entity-framework.md`.

/// Precise decimal parsing for monetary values (no floating point).
pub mod automation;
pub mod data_dictionary;

/// The high-level financial domain model (see `specs/015-database-uml-domains/spec.md`).
pub mod domain;

/// BX Wealth corpus organization and portfolio import (spec 040).
pub mod bx_wealth;

/// Generic multi-source document import platform.
pub mod imports;

/// Source-agnostic market data interface (see `specs/017-yahoo-data-source/spec.md`).
pub mod market_data;

/// Morpheus agent chat domain (see `specs/032-morpheus-agent-chat/spec.md`).
pub mod morpheus;

/// Bitemporal market data and the intraday time model.
///
/// See `specs/021-bitemporal-market-data/spec.md`. Additive to [`domain`]:
/// the per-entity `domain::*` functions keep their signatures and behavior.
pub mod temporal;

/// Helpers shared by the binary entrypoints in `src/bin/`.
///
/// Extracted from `db_cleanup.rs`, `init_test_db.rs`, and
/// `check_empty.rs` so that the helper logic is unit-tested and so
/// that `cargo-llvm-cov` credits the binaries' code paths against
/// the report when the binaries are invoked. See the module docs
/// for details.
pub mod bin_helpers;

// Test-only shared fixture. Each per-entity unit test file under
// `src/domain/<x>/tests.rs` includes this module locally via
// `#[path = "..."] mod common;`, which is the standard cargo pattern
// for sharing test code across files in a single crate. Each
// `#[path = "..."]` inclusion is treated by rustc as a separate
// module declaration, and `clippy::duplicate_mod` flags that as
// duplication. We allow the lint here because the duplication is
// deliberate: each test file is its own compilation unit, and the
// fixture's runtime cost is negligible.
//
// The module is `pub` so that external integration tests under
// `tests/` can reach it via `obolargus_core::common::*`. Integration
// tests are separate crates, so they cannot see `#[cfg(test)]` items;
// most helpers are therefore compiled in release too. Treat this
// module as test-support-only: production code must not use it.
#[allow(clippy::duplicate_mod)]
pub mod common;

/// Curated imports for consumers of the core domain API.
///
/// This is additive: the module paths remain the stable public surface, and
/// new code should prefer this prelude for the high-traffic types.
pub mod prelude {
    pub use crate::VERSION;
    pub use crate::automation::error::AutomationError;
    pub use crate::automation::flow::FlowDocument;
    pub use crate::bx_wealth::error::BxWealthError;
    pub use crate::data_dictionary::error::DataDictionaryError;
    pub use crate::domain::DomainError;
    pub use crate::domain::asset::Asset;
    pub use crate::domain::event::Event;
    pub use crate::domain::id::{
        AssetId, EventId, IdentifierId, IssuerId, PortfolioId, ReferenceDataId, RuleId,
    };
    pub use crate::domain::issuer::Issuer;
    pub use crate::domain::portfolio::Portfolio;
    pub use crate::domain::position::Position;
    pub use crate::domain::rule::Rule;
    pub use crate::imports::error::ImportError;
    pub use crate::market_data::{
        DataDomain, DataSourceRegistry, MarketDataProvider, MarketDataProviderError,
    };
    pub use crate::morpheus::error::MorpheusError;
    pub use crate::temporal::error::TemporalError;
}

/// The crate version, taken from `Cargo.toml` at compile time.
///
/// Kept as a stable constant so generated documentation and health checks
/// report the exact runtime version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// No re-export needed: each test target (lib test + each integration
// test binary under `tests/`) sees the `common` module via its own
// `#[path = "..."] mod common;` inclusion. The per-entity unit
// tests under `src/domain/<x>/tests.rs` and the integration test
// `tests/seed.rs` each declare `mod common;` locally, which is the
// standard cargo pattern. We accept the `clippy::duplicate_mod`
// warning at the `pub mod common;` declaration below because the
// duplication is by design.
