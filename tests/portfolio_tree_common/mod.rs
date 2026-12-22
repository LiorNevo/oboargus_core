//! Shared builders and assertions for unified portfolio tree core tests.

#![allow(dead_code)]

use obolargus_core::portfolio_tree::PortfolioNode;
use serde_json::{Value, json};

/// Exact fixed root order.
pub const ROOT_NAMES: [&str; 3] = ["Nevo Family", "Ariela", "Nadav"];

/// Known Nevo Family starter names.
pub const NEVO_STARTERS: [&str; 7] = [
    "Savings & Pension",
    "BX Wealth",
    "Real Estate",
    "Cash",
    "Debts",
    "Lian",
    "Orian",
];

/// Lian's known account children.
pub const LIAN_ACCOUNTS: [&str; 4] = [
    "Schwab Lian",
    "Lian 529",
    "Lian IRA",
    "Lian Step",
];

/// Orian's known account children.
pub const ORIAN_ACCOUNTS: [&str; 3] = ["Schwab Orian", "Orian 529", "Orian Step"];

/// Find a node by display name in a resolved tree.
pub fn find_node<'a>(nodes: &'a [PortfolioNode], name: &str) -> Option<&'a PortfolioNode> {
    for node in nodes {
        if node.name == name {
            return Some(node);
        }
        if let Some(found) = find_node(&node.children, name) {
            return Some(found);
        }
    }
    None
}

/// Build a canonical investment-breakdown position payload for allocation tests.
pub fn position_payload(owner: &str, key: &str, total: &str, realized: &str) -> Value {
    json!({
        "owner": owner,
        "natural_key": key,
        "source": "investment_breakdown",
        "as_of_date": "2026-08-15",
        "business_unit": "Private Equity",
        "fund_code": "BXG",
        "investment_name": "Reference PE Fund",
        "investment_date": "2024-01-15",
        "capital_invested": "100000",
        "realized_total": realized,
        "unrealized_total": total,
    })
}
