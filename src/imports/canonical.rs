//! Canonical records shared by every import adapter.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One source-neutral staged record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CanonicalRecord {
    /// Canonical record type, such as `transaction`, `position`, `tax_form`.
    pub record_type: String,
    /// Stable natural key within the owner scope.
    pub natural_key: String,
    /// Adapter-specific detail.
    pub payload: serde_json::Value,
    /// Target entity type after mapping.
    pub target_entity_type: Option<String>,
    /// Target entity id after mapping.
    pub target_entity_id: Option<Uuid>,
    /// Source page, when available.
    pub source_page: Option<i32>,
}

impl CanonicalRecord {
    /// Build a canonical record.
    pub fn new(
        record_type: impl Into<String>,
        natural_key: impl Into<String>,
        payload: serde_json::Value,
    ) -> Self {
        Self {
            record_type: record_type.into(),
            natural_key: natural_key.into(),
            payload,
            target_entity_type: None,
            target_entity_id: None,
            source_page: None,
        }
    }
}

/// Staged record status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordStatus {
    Staged,
    Approved,
    Excluded,
    Deferred,
    Committed,
    Failed,
}

impl RecordStatus {
    /// Wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Staged => "staged",
            Self::Approved => "approved",
            Self::Excluded => "excluded",
            Self::Deferred => "deferred",
            Self::Committed => "committed",
            Self::Failed => "failed",
        }
    }
}

/// One import issue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportIssue {
    /// Issue kind.
    pub kind: String,
    /// `blocking`, `warning`, or `info`.
    pub severity: String,
    /// Human-readable message.
    pub message: String,
    /// Structured context.
    pub details: serde_json::Value,
}

/// Suggested source-to-domain mapping.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappingSuggestion {
    /// Source type, such as `account`.
    pub source_type: String,
    /// Source key.
    pub source_key: String,
    /// Target entity type.
    pub target_entity_type: String,
    /// Target entity id.
    pub target_entity_id: Uuid,
    /// Confidence 0-100.
    pub confidence: u8,
}

/// Commit counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitCounts {
    /// Created or committed records by canonical type.
    pub records: std::collections::BTreeMap<String, u64>,
    /// Newly created target entities.
    pub created: u64,
    /// Updated target entities.
    pub updated: u64,
    /// Skipped records.
    pub skipped: u64,
}

/// Commit result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitReport {
    /// Session id.
    pub session_id: Uuid,
    /// Commit id.
    pub commit_id: Uuid,
    /// Status.
    pub status: String,
    /// Counts.
    pub counts: CommitCounts,
    /// Totals.
    pub totals: serde_json::Value,
    /// Timestamp.
    pub committed_at: chrono::DateTime<chrono::Utc>,
}
