//! Wire and internal types for the unified portfolio tree.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::id::PortfolioId;

/// One segment of a root-to-node path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathSegment {
    /// Portfolio id.
    pub portfolio_id: Uuid,
    /// Portfolio display name.
    pub name: String,
}

/// Fixed root ids returned by bootstrap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioTreeRoots {
    /// Nevo Family root.
    pub nevo_family: PortfolioId,
    /// Ariela root.
    pub ariela: PortfolioId,
    /// Nadav root.
    pub nadav: PortfolioId,
}

/// Direct holding component of a portfolio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioHolding {
    /// Asset id.
    pub asset_id: Uuid,
    /// Asset display name.
    pub asset_name: String,
    /// Quantity.
    pub quantity: String,
    /// Quantity effective date.
    pub quantity_as_of: String,
    /// Winning price in the asset's native currency.
    pub price: String,
    /// Native currency of the asset/price.
    pub currency: String,
    /// Price kind (`market_price` or `nav`).
    pub price_source: String,
    /// Actual price source id.
    pub price_source_id: String,
    /// Price adjustment basis.
    pub price_adjustment: String,
    /// Price effective date.
    pub price_as_of: String,
    /// Price knowledge instant.
    pub price_known_at: String,
    /// Quantity multiplied by price.
    pub value: String,
}

/// A shared-interest entry received by a portfolio.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioAllocation {
    /// Allocation holding id.
    pub holding_id: Uuid,
    /// Source portfolio id.
    pub source_portfolio_id: Option<Uuid>,
    /// Source portfolio name.
    pub source_portfolio_name: Option<String>,
    /// Business unit.
    pub business_unit: String,
    /// Fund code.
    pub fund_code: String,
    /// Investment name.
    pub investment_name: String,
    /// Investment date.
    pub investment_date: Option<String>,
    /// Capital call date.
    pub call_date: String,
    /// Ownership share.
    pub share: String,
    /// Allocated valuation.
    pub value: Option<String>,
    /// Allocated realized amount.
    pub realized_value: Option<String>,
    /// Allocated remaining capital.
    pub remaining_invested_capital: Option<String>,
    /// Provenance source.
    pub source: String,
    /// Knowledge instant.
    pub known_at: String,
}

/// One resolved portfolio node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct PortfolioNode {
    /// Stable portfolio id.
    pub portfolio_id: Uuid,
    /// Display name.
    pub name: String,
    /// Derived display kind.
    pub node_kind: String,
    /// Root key when this is a root.
    pub root_key: Option<String>,
    /// Starter key when this is a starter.
    pub starter_key: Option<String>,
    /// Parent id.
    pub parent_id: Option<Uuid>,
    /// Root-to-node path.
    pub path: Vec<PathSegment>,
    /// BX strategy/classification.
    pub strategy: Option<String>,
    /// BX fund code/classification.
    pub fund_code: Option<String>,
    /// Status.
    pub status: String,
    /// Combined value or null.
    pub value: Option<String>,
    /// Value source label.
    pub value_source: Option<String>,
    /// Winning value effective instant.
    pub value_as_of: Option<String>,
    /// Winning value knowledge instant.
    pub known_at: Option<String>,
    /// Remaining invested capital.
    pub remaining_invested_capital: Option<String>,
    /// `complete`, `partial`, or `none`.
    pub coverage: String,
    /// Unpriced child/component ids.
    pub unpriced_children: Vec<Uuid>,
    /// Unpriced child/component names.
    pub unpriced_names: Vec<String>,
    /// Direct holdings.
    pub holdings: Vec<PortfolioHolding>,
    /// Received shared allocations.
    pub allocations: Vec<PortfolioAllocation>,
    /// Child portfolios.
    pub children: Vec<PortfolioNode>,
}

/// BX activity carried on a portfolio detail response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PortfolioActivity {
    /// Missing valuation periods.
    pub missing_periods: Vec<String>,
    /// Contribution rows.
    pub contributions: Vec<serde_json::Value>,
    /// Distribution rows.
    pub distributions: Vec<serde_json::Value>,
    /// Valuation rows.
    pub valuations: Vec<serde_json::Value>,
}

/// One portfolio detail response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortfolioDetail {
    /// Effective date/instant.
    pub as_of: String,
    /// Optional knowledge cutoff.
    pub known_as_of: Option<String>,
    /// Currency code.
    pub currency: String,
    /// Selected node with its descendant subtree.
    pub portfolio: PortfolioNode,
    /// Optional BX activity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<PortfolioActivity>,
}

/// Unified tree response with exactly three roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioTreeResponse {
    /// Effective date/instant.
    pub as_of: String,
    /// Optional knowledge cutoff.
    pub known_as_of: Option<String>,
    /// Currency code.
    pub currency: String,
    /// Aggregate coverage.
    pub coverage: String,
    /// Aggregate value.
    pub value: Option<String>,
    /// Roots in order Nevo Family, Ariela, Nadav.
    pub roots: Vec<PortfolioNode>,
}

/// Flattened portfolio target for review/widget pickers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioTarget {
    /// Portfolio id.
    pub portfolio_id: Uuid,
    /// Display name.
    pub name: String,
    /// Derived display kind.
    pub node_kind: String,
    /// Legacy allocation-target kind alias (same value as `node_kind`).
    pub kind: String,
    /// Parent id.
    pub parent_portfolio_id: Option<Uuid>,
    /// Root-to-node path.
    pub path: Vec<PathSegment>,
}

/// Per-record assignment projection for import review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordAssignment {
    /// Record id.
    pub record_id: Uuid,
    /// Record type.
    pub record_type: String,
    /// `portfolio_required`, `asset_level`, or `document_or_tax`.
    pub scope: String,
    /// Effective destination portfolio id.
    pub effective_destination_portfolio_id: Option<Uuid>,
    /// Effective destination path.
    pub effective_path: Vec<PathSegment>,
    /// `mapping`, `load`, or `none`.
    pub assignment_source: String,
    /// Share when allocated.
    pub share: Option<String>,
    /// Blocker code when unassigned/invalid.
    pub blocker: Option<String>,
}

/// Input for creating a child portfolio.
#[derive(Debug, Clone)]
pub struct CreatePortfolioNode {
    /// Existing parent portfolio in the caller's tree.
    pub parent_id: Uuid,
    /// Display name.
    pub name: String,
    /// Optional purpose.
    pub purpose: Option<String>,
}

/// Input for renaming or moving a portfolio.
#[derive(Debug, Clone, Default)]
pub struct UpdatePortfolioNode {
    /// New name.
    pub name: Option<String>,
    /// New purpose.
    pub purpose: Option<String>,
    /// New parent portfolio.
    pub parent_id: Option<Uuid>,
}

/// Result of a successful tree write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortfolioWriteResult {
    /// Portfolio id.
    pub portfolio_id: Uuid,
    /// Name.
    pub name: String,
    /// Purpose.
    pub purpose: String,
    /// Parent id.
    pub parent_id: Option<Uuid>,
    /// Root-to-node path.
    pub path: Vec<PathSegment>,
}
