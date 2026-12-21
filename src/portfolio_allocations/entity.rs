//! Allocation constants, decimal parsing, and allocation targets.

use rust_decimal::Decimal;
use serde::Serialize;
use uuid::Uuid;

/// Source identity of the household holdings being allocated.
pub const SOURCE_TYPE: &str = "investment_breakdown";
/// Person the allocation belongs to.
pub const BENEFICIARY: &str = "Nadav";
/// Name of the person-level portfolio.
pub const PERSON_PORTFOLIO: &str = "Nadav";
/// Name of the first sub-portfolio.
pub const SUB_PORTFOLIO: &str = "Private Equity";
/// Default share of holdings and valuations (the `Ratio` column of the tab).
pub const HOLDINGS_SHARE: &str = "0.7";
/// Offset applied to the holdings share for realized distributions.
pub const REALIZED_OFFSET: &str = "0.2";
/// Resulting default realized share.
pub const REALIZED_SHARE: &str = "0.5";

/// A portfolio the owner can allocate to during import review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AllocationTarget {
    /// Portfolio id.
    pub portfolio_id: Uuid,
    /// Display name.
    pub name: String,
    /// `person` or `sub_portfolio`.
    pub kind: String,
    /// Parent portfolio, when the target is a sub-portfolio.
    pub parent_portfolio_id: Option<Uuid>,
}

/// Parse a decimal string, rejecting anything ambiguous.
pub fn decimal(value: &str) -> Result<Decimal, rust_decimal::Error> {
    use std::str::FromStr;
    Decimal::from_str(value.trim())
}
