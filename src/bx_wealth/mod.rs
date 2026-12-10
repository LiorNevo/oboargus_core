//! BX Wealth corpus organization and portfolio import.
//!
//! This module is the shared home for corpus classification, extraction,
//! staging, reconciliation, and deterministic migration-package generation.
//! It is intentionally independent of the HTTP and UI layers.

pub mod classify;
pub mod corpus;
pub mod error;
pub mod extract;
pub mod fund_catalog;
pub mod id;
pub mod import;
pub mod manifest;
pub mod migrations;
pub mod organize;
pub mod parse;
pub mod reconcile;
pub mod report;
pub mod sql_literal;
pub mod staging;
pub mod temporal_backfill;
pub mod valuation;

pub use error::BxWealthError;
pub use fund_catalog::{FUNDS, FundDefinition, resolve_fund};
pub use id::{
    BX_WEALTH_NAMESPACE, BX_WEALTH_OWNER_SENTINEL, BxId, deterministic_id, normalize_natural_key,
};
