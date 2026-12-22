//! Unified owner-scoped portfolio tree: bootstrap, temporal reads, and writes.

pub mod bootstrap;
pub mod entity;
pub mod error;
pub mod id;
pub mod read;
pub mod write;

pub use bootstrap::ensure_portfolio_tree;
pub use entity::{
    CreatePortfolioNode, PathSegment, PortfolioActivity, PortfolioAllocation, PortfolioDetail,
    PortfolioHolding, PortfolioNode, PortfolioTarget, PortfolioTreeResponse, PortfolioTreeRoots,
    PortfolioWriteResult, RecordAssignment, UpdatePortfolioNode,
};
pub use error::PortfolioTreeError;
pub use id::{RootKey, StarterKey};
pub use read::{
    parse_known, parse_valid, resolve_portfolio_at, resolve_portfolio_paths, resolve_tree_at,
};
pub use write::{create_portfolio_node, list_portfolio_targets, update_portfolio_node};
