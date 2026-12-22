//! Allocation of a share of a household holding to a person portfolio.
//!
//! See `specs/045-nadav-portfolio-allocation/data-model.md`.

pub mod create;
pub mod entity;
pub mod write;

pub use create::{ensure_portfolios, list_targets};
pub use entity::{
    AllocationTarget, BENEFICIARY, HOLDINGS_SHARE, PERSON_PORTFOLIO, REALIZED_OFFSET,
    REALIZED_SHARE, SOURCE_TYPE, SUB_PORTFOLIO,
};
pub use write::{apply_position, apply_position_with_source};
