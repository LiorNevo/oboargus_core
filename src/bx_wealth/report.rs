//! Import report and approval summaries.

use serde::{Deserialize, Serialize};

/// Overall import outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportOutcome {
    /// No problems found.
    Complete,
    /// Some documents imported; at least one exception or failure.
    Partial,
    /// Nothing usable was produced.
    Failed,
}

/// Counts shown in the import report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCounts {
    /// Files discovered.
    pub discovered: u64,
    /// Files classified.
    pub classified: u64,
    /// Files extracted.
    pub extracted: u64,
    /// Files imported into a staged dataset.
    pub imported: u64,
    /// Files skipped.
    pub skipped: u64,
    /// Duplicate files.
    pub duplicate: u64,
    /// Files that could not be classified.
    pub unclassified: u64,
    /// Files that could not be read.
    pub unreadable: u64,
    /// Files that failed.
    pub failed: u64,
    /// Files deferred.
    pub deferred: u64,
    /// Files excluded by the owner.
    pub excluded: u64,
    /// Economic/tax record counts by type.
    pub records: std::collections::BTreeMap<String, u64>,
    /// Tax record counts by year.
    pub tax_by_year: std::collections::BTreeMap<i32, u64>,
}

/// One import report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    /// Run id.
    pub run_id: uuid::Uuid,
    /// Dataset id, when one was produced.
    pub dataset_id: Option<uuid::Uuid>,
    /// Overall outcome.
    pub outcome: ImportOutcome,
    /// Counts by status and record type.
    pub counts: ImportCounts,
    /// Reconciliation exceptions.
    pub exceptions: Vec<ReportException>,
    /// Human-readable notes.
    pub notes: Vec<String>,
}

/// One report exception.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportException {
    /// Exception kind.
    pub kind: String,
    /// Blocking, warning, or info.
    pub severity: String,
    /// Document key, when applicable.
    pub document_key: Option<String>,
    /// Human-readable message.
    pub message: String,
    /// Structured context.
    pub details: serde_json::Value,
}

/// Approval summary shown before the final commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalSummary {
    /// Dataset id.
    pub dataset_id: uuid::Uuid,
    /// Dataset version.
    pub version: i32,
    /// Record counts by type.
    pub record_counts: std::collections::BTreeMap<String, u64>,
    /// Key totals.
    pub totals: serde_json::Value,
    /// Number of blocking exceptions.
    pub blocking_exceptions: u64,
    /// Number of deferred subjects.
    pub deferred: u64,
    /// Whether approval is currently allowed.
    pub can_approve: bool,
}

/// Canonical wire status for report, run-document, and staged-document values.
///
/// The report, run journal, and staging tables intentionally use slightly
/// different vocabularies. The API exposes this one vocabulary so clients never
/// have to know which table produced a row.
pub fn canonical_status(status: &str) -> &'static str {
    match status {
        "discovered" | "classified" | "extracted" | "imported" | "complete" => "imported",
        "partial" => "partial",
        "failed" => "failed",
        "skipped" | "duplicate" => "skipped",
        "unclassified" | "low_confidence" => "needs_review",
        "unreadable" => "unreadable",
        "exception" => "exception",
        "deferred" => "deferred",
        "excluded" => "excluded",
        "approved" => "approved",
        "staged" | "pending" => "staged",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_maps_to_a_stable_wire_value() {
        for (input, expected) in [
            ("imported", "imported"),
            ("complete", "imported"),
            ("unclassified", "needs_review"),
            ("low_confidence", "needs_review"),
            ("unreadable", "unreadable"),
            ("exception", "exception"),
            ("excluded", "excluded"),
            ("approved", "approved"),
            ("staged", "staged"),
            ("partial", "partial"),
            ("failed", "failed"),
        ] {
            assert_eq!(canonical_status(input), expected, "{input}");
        }
        assert_eq!(canonical_status("new-value"), "unknown");
    }
}
