//! Corpus manifest and human-readable index writer.

use std::fs;
use std::path::Path;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::bx_wealth::corpus::{CorpusFile, corpus_fingerprint};
use crate::bx_wealth::error::BxWealthError;

/// One manifest row, one per source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEntry {
    /// Stable document identity.
    pub document_key: String,
    /// Exact source filename.
    pub original_filename: String,
    /// Original path relative to the corpus root.
    pub original_relative_path: String,
    /// Canonical path after organization.
    pub organized_relative_path: String,
    /// Canonical filename after organization.
    pub canonical_filename: String,
    /// SHA-256 content fingerprint.
    pub sha256: String,
    /// Size in bytes.
    pub size_bytes: u64,
    /// Detected MIME type.
    pub mime_type: String,
    /// Classified family, when known.
    pub document_family: Option<String>,
    /// Document date, when known.
    pub document_date: Option<NaiveDate>,
    /// Tax year, when known.
    pub tax_year: Option<i32>,
    /// Canonical fund code, when known.
    pub fund_code: Option<String>,
    /// Tax jurisdiction, when known.
    pub jurisdiction: Option<String>,
    /// Variant such as Federal, State, V1, V2, Round 1.
    pub variant: Option<String>,
    /// Rendition group for alternate formats.
    pub rendition_group: Option<String>,
    /// Parent document key, e.g. a Schedule A parent.
    pub parent_document_key: Option<String>,
    /// Organization/import status.
    pub status: String,
    /// Reason for a non-default status.
    pub reason: Option<String>,
}

/// The complete manifest for one corpus snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Manifest format version.
    pub format_version: u32,
    /// When the manifest was generated.
    pub generated_at: DateTime<Utc>,
    /// Corpus fingerprint.
    pub corpus_fingerprint: String,
    /// One entry per source file.
    pub entries: Vec<ManifestEntry>,
}

impl Manifest {
    /// Build an initial manifest from an inventory.
    pub fn from_inventory(files: &[CorpusFile]) -> Self {
        let entries = files
            .iter()
            .map(|file| ManifestEntry {
                document_key: file.document_key.clone(),
                original_filename: file.original_filename.clone(),
                original_relative_path: file.relative_path.clone(),
                organized_relative_path: file.relative_path.clone(),
                canonical_filename: file.original_filename.clone(),
                sha256: file.sha256.clone(),
                size_bytes: file.size_bytes,
                mime_type: file.mime_type.clone(),
                document_family: None,
                document_date: None,
                tax_year: None,
                fund_code: None,
                jurisdiction: None,
                variant: None,
                rendition_group: None,
                parent_document_key: None,
                status: "discovered".to_string(),
                reason: None,
            })
            .collect();
        Self {
            format_version: 1,
            generated_at: Utc::now(),
            corpus_fingerprint: corpus_fingerprint(files),
            entries,
        }
    }

    /// Write the manifest as JSON.
    pub fn write_json(&self, path: &Path) -> Result<(), BxWealthError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = serde_json::to_vec_pretty(self)?;
        fs::write(path, content)?;
        Ok(())
    }

    /// Read a manifest from JSON.
    pub fn read_json(path: &Path) -> Result<Self, BxWealthError> {
        let content = fs::read(path)?;
        Ok(serde_json::from_slice(&content)?)
    }

    /// Write a short human-readable guide at the corpus root.
    pub fn write_readme(&self, path: &Path) -> Result<(), BxWealthError> {
        let mut text = String::from(
            "# BX Wealth corpus\n\n\
             This folder is organized into a predictable document library. The\n\
             machine-readable manifest is `index/documents.json`; it preserves every\n\
             original filename, path, and content fingerprint.\n\n\
             ## Layout\n\n\
             - `private-equity/`: capital calls, distributions, statements, fund reports\n\
             - `blackstone-equity/`: BX equity statements and distribution summaries\n\
             - `tax/`: K-1s, PTET, withholding, and tax estimates\n\
             - `reference/`: elections, forecasts, and notices\n\
             - `unclassified/`: documents needing review\n\
             - `index/`: manifest and run reports\n\n\
             ## Index\n\n",
        );
        text.push_str(&format!(
            "- Files: {}\n- Generated: {}\n- Corpus fingerprint: `{}`\n\n",
            self.entries.len(),
            self.generated_at.to_rfc3339(),
            self.corpus_fingerprint
        ));
        text.push_str("| Original file | Organized path | Family | Fund | Date |\n");
        text.push_str("|---|---|---|---|---|\n");
        for entry in &self.entries {
            text.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                entry.original_filename.replace('|', "\\|"),
                entry.organized_relative_path.replace('|', "\\|"),
                entry.document_family.as_deref().unwrap_or(""),
                entry.fund_code.as_deref().unwrap_or(""),
                entry
                    .document_date
                    .map(|date| date.to_string())
                    .unwrap_or_default()
            ));
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_manifest_round_trips() {
        let manifest = Manifest {
            format_version: 1,
            generated_at: Utc::now(),
            corpus_fingerprint: "sha256:empty".to_string(),
            entries: Vec::new(),
        };
        let json = serde_json::to_string(&manifest).unwrap();
        let parsed: Manifest = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.entries.len(), 0);
    }
}
