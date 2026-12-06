//! Corpus organization: canonical tree planning, manifest updates, and
//! checksum-verified moves/restores.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Datelike;
use serde::{Deserialize, Serialize};

use crate::bx_wealth::classify::{Classification, DocumentFamily, classify_file};
use crate::bx_wealth::corpus::{CorpusFile, hash_file, inventory};
use crate::bx_wealth::error::BxWealthError;
use crate::bx_wealth::manifest::Manifest;

/// One planned file placement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placement {
    /// Stable document identity.
    pub document_key: String,
    /// Original relative path.
    pub original_relative_path: String,
    /// New relative path.
    pub organized_relative_path: String,
    /// Canonical filename.
    pub canonical_filename: String,
    /// Classified family.
    pub family: DocumentFamily,
    /// Fund code, when resolved.
    pub fund_code: Option<String>,
    /// Document date, when resolved.
    pub document_date: Option<chrono::NaiveDate>,
    /// Tax year, when resolved.
    pub tax_year: Option<i32>,
    /// Tax jurisdiction, when applicable.
    pub jurisdiction: Option<String>,
    /// Classification reason, when review is needed.
    pub reason: Option<String>,
}

/// Organization run summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrganizeReport {
    /// Number of files discovered.
    pub discovered: usize,
    /// Number planned.
    pub planned: usize,
    /// Number moved.
    pub moved: usize,
    /// Number of already-canonical files skipped.
    pub skipped: usize,
    /// Number of files needing review.
    pub review: usize,
    /// Human-readable errors.
    pub errors: Vec<String>,
}

/// Build the placement plan for a corpus.
pub fn plan(files: &[CorpusFile]) -> Vec<Placement> {
    let mut used_names: HashSet<String> = HashSet::new();
    files
        .iter()
        .map(|file| {
            let classification = classify_file(file);
            let mut placement = placement_for(file, &classification);
            let mut candidate = placement.organized_relative_path.clone();
            let mut suffix = 1;
            while used_names.contains(&candidate) {
                let path = Path::new(&placement.organized_relative_path);
                let stem = path
                    .file_stem()
                    .map(|value| value.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "document".to_string());
                let extension = path
                    .extension()
                    .map(|value| format!(".{}", value.to_string_lossy()))
                    .unwrap_or_default();
                candidate = path
                    .with_file_name(format!("{stem} - {suffix}{extension}"))
                    .to_string_lossy()
                    .into_owned();
                suffix += 1;
            }
            used_names.insert(candidate.clone());
            placement.organized_relative_path = candidate.clone();
            placement.canonical_filename = Path::new(&candidate)
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            placement
        })
        .collect()
}

/// Prior manifest identity keyed by the path the file currently occupies.
///
/// Returns `organized_relative_path -> (document_key, original_filename,
/// original_relative_path, sha256)`.
fn prior_originals(path: &Path) -> HashMap<String, (String, String, String, String)> {
    let Ok(manifest) = Manifest::read_json(path) else {
        return HashMap::new();
    };
    manifest
        .entries
        .into_iter()
        .map(|entry| {
            (
                entry.organized_relative_path,
                (
                    entry.document_key,
                    entry.original_filename,
                    entry.original_relative_path,
                    entry.sha256,
                ),
            )
        })
        .collect()
}

/// Organize the corpus. When `apply` is false only the manifest is written.
pub fn organize(root: &Path, apply: bool) -> Result<(Manifest, OrganizeReport), BxWealthError> {
    let files = inventory(root)?;
    let index_dir = root.join("index");
    // A second organize run must not forget the pre-organization names: the
    // manifest is the only record of where a file came from and restore reads
    // it. Preserve the prior identity for files that are still at the path the
    // prior manifest recorded and whose content has not changed.
    let prior_originals = prior_originals(&index_dir.join("documents.json"));
    let file_by_path: HashMap<&str, &CorpusFile> = files
        .iter()
        .map(|file| (file.relative_path.as_str(), file))
        .collect();
    let mut placements = plan(&files);
    for placement in &mut placements {
        if let Some((document_key, _, _, sha256)) =
            prior_originals.get(placement.original_relative_path.as_str())
            && file_by_path
                .get(placement.original_relative_path.as_str())
                .is_some_and(|file| file.sha256 == *sha256)
        {
            placement.document_key = document_key.clone();
        }
    }
    let placements_by_key: HashMap<&str, &Placement> = placements
        .iter()
        .map(|placement| (placement.document_key.as_str(), placement))
        .collect();
    let mut manifest = Manifest::from_inventory(&files);
    for entry in &mut manifest.entries {
        let current_path = entry.original_relative_path.clone();
        if let Some((document_key, original_filename, original_relative_path, sha256)) =
            prior_originals.get(current_path.as_str())
            && *sha256 == entry.sha256
        {
            entry.document_key = document_key.clone();
            entry.original_filename = original_filename.clone();
            entry.original_relative_path = original_relative_path.clone();
        }
        if let Some(placement) = placements_by_key.get(entry.document_key.as_str()) {
            entry.organized_relative_path = placement.organized_relative_path.clone();
            entry.canonical_filename = placement.canonical_filename.clone();
            entry.document_family = Some(placement.family.as_str().to_string());
            entry.fund_code = placement.fund_code.clone();
            entry.document_date = placement.document_date;
            entry.tax_year = placement.tax_year;
            entry.jurisdiction = placement.jurisdiction.clone();
            entry.status = if placement.reason.is_some() {
                "review".to_string()
            } else {
                "classified".to_string()
            };
            entry.reason = placement.reason.clone();
        }
    }
    fs::create_dir_all(&index_dir)?;
    manifest.write_json(&index_dir.join("documents.json"))?;
    manifest.write_readme(&root.join("README.md"))?;

    let mut report = OrganizeReport {
        discovered: files.len(),
        planned: placements.len(),
        review: placements.iter().filter(|p| p.reason.is_some()).count(),
        ..OrganizeReport::default()
    };
    if !apply {
        return Ok((manifest, report));
    }

    for placement in &placements {
        let source = root.join(&placement.original_relative_path);
        let target = root.join(&placement.organized_relative_path);
        if source == target {
            report.skipped += 1;
            continue;
        }
        if target.exists() {
            report.errors.push(format!(
                "target already exists: {}",
                placement.organized_relative_path
            ));
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let source_hash = hash_file(&source)?;
        match fs::rename(&source, &target) {
            Ok(()) => {
                let target_hash = hash_file(&target)?;
                if source_hash != target_hash {
                    let _ = fs::rename(&target, &source);
                    report.errors.push(format!(
                        "checksum mismatch while moving {}; move reverted",
                        placement.original_relative_path
                    ));
                } else {
                    report.moved += 1;
                }
            }
            Err(error) => report.errors.push(format!(
                "could not move {}: {error}",
                placement.original_relative_path
            )),
        }
    }
    Ok((manifest, report))
}

/// Restore every organized file to its original path using the manifest.
pub fn restore(root: &Path, manifest: &Manifest) -> Result<OrganizeReport, BxWealthError> {
    let mut report = OrganizeReport::default();
    for entry in &manifest.entries {
        let source = root.join(&entry.organized_relative_path);
        let target = root.join(&entry.original_relative_path);
        if !source.exists() {
            report.errors.push(format!(
                "organized file missing: {}",
                entry.organized_relative_path
            ));
            continue;
        }
        if source == target {
            report.skipped += 1;
            continue;
        }
        if target.exists() {
            report.errors.push(format!(
                "original path already exists: {}",
                entry.original_relative_path
            ));
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let source_hash = hash_file(&source)?;
        match fs::rename(&source, &target) {
            Ok(()) => {
                let target_hash = hash_file(&target)?;
                if source_hash != target_hash {
                    let _ = fs::rename(&target, &source);
                    report.errors.push(format!(
                        "checksum mismatch while restoring {}; move reverted",
                        entry.organized_relative_path
                    ));
                } else {
                    report.moved += 1;
                }
            }
            Err(error) => report.errors.push(format!(
                "could not restore {}: {error}",
                entry.original_relative_path
            )),
        }
    }
    Ok(report)
}

fn placement_for(file: &CorpusFile, classification: &Classification) -> Placement {
    let date = classification
        .document_date
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| {
            classification
                .tax_year
                .map(|year| year.to_string())
                .unwrap_or_else(|| "undated".to_string())
        });
    let year = classification
        .document_date
        .map(|date| date.year().to_string())
        .or_else(|| classification.tax_year.map(|year| year.to_string()))
        .unwrap_or_else(|| "unknown".to_string());
    let fund = classification
        .fund_code
        .clone()
        .unwrap_or_else(|| scope_for_family(classification.family).to_string());
    let mut type_label = family_label(classification.family).to_string();
    if let Some(jurisdiction) = classification.jurisdiction.as_deref() {
        let label = match jurisdiction {
            "federal" => "Federal",
            "state" => "State",
            _ => "Unknown jurisdiction",
        };
        type_label = format!("{type_label} - {label}");
    }
    let canonical = format!(
        "{} - {} - {}.{}",
        date,
        sanitize(&fund),
        sanitize(&type_label),
        extension(&file.original_filename)
    );
    let folder = folder_for(classification, &year, &fund);
    let organized = format!("{folder}/{canonical}");
    Placement {
        document_key: file.document_key.clone(),
        original_relative_path: file.relative_path.clone(),
        organized_relative_path: organized,
        canonical_filename: canonical,
        family: classification.family,
        fund_code: classification.fund_code.clone(),
        document_date: classification.document_date,
        tax_year: classification.tax_year,
        jurisdiction: classification.jurisdiction.clone(),
        reason: classification.reason.clone(),
    }
}

fn scope_for_family(family: DocumentFamily) -> &'static str {
    if family.is_tax() {
        "Portfolio"
    } else if matches!(
        family,
        DocumentFamily::BxEquityStatement | DocumentFamily::BxDistributionsAccountSummary
    ) {
        "BX"
    } else {
        "Multi-fund"
    }
}

fn family_label(family: DocumentFamily) -> &'static str {
    match family {
        DocumentFamily::ScheduleK1 => "Schedule K-1",
        DocumentFamily::FundDistribution => "Distribution",
        DocumentFamily::FundFinancialStatements => "Financial Statements and Auditor Report",
        DocumentFamily::CapitalCall => "Capital Call",
        DocumentFamily::BxDistributionsAccountSummary => "Distributions Account Summary",
        DocumentFamily::YtdDistribution => "YTD Distribution Summary",
        DocumentFamily::BxEquityStatement => "Equity Statement",
        DocumentFamily::CapitalCallScheduleA => "Capital Call Schedule A",
        DocumentFamily::InvestorStatement => "Investor Statement",
        DocumentFamily::CarriedInterestTaxEstimate => {
            "Carried Interest and Side-by-Side Tax Estimate"
        }
        DocumentFamily::CompositeWithholding => "Composite and Withholding Statement",
        DocumentFamily::K1Summary => "K-1 Summary",
        DocumentFamily::PtetSummary => "PTET Summary",
        DocumentFamily::SideBySideElection => "Side-by-Side Election",
        DocumentFamily::GpElectionCommunication => "GP Election Communication",
        DocumentFamily::TaxResidencyNotice => "Tax Residency Notice",
        DocumentFamily::Unclassified => "Unclassified",
    }
}

fn folder_for(classification: &Classification, year: &str, fund: &str) -> String {
    match classification.family {
        DocumentFamily::CapitalCall => {
            format!("private-equity/capital-calls/{year}/notices")
        }
        DocumentFamily::CapitalCallScheduleA => {
            format!("private-equity/capital-calls/{year}/schedule-a")
        }
        DocumentFamily::FundDistribution => format!("private-equity/distributions/{year}"),
        DocumentFamily::YtdDistribution => {
            format!("private-equity/ytd-distribution-summaries/{year}")
        }
        DocumentFamily::InvestorStatement => {
            format!("private-equity/investor-statements/{year}")
        }
        DocumentFamily::FundFinancialStatements => {
            format!("private-equity/fund-reports/{}/{year}", sanitize(fund))
        }
        DocumentFamily::BxEquityStatement => {
            format!("blackstone-equity/equity-statements/{year}")
        }
        DocumentFamily::BxDistributionsAccountSummary => {
            format!("blackstone-equity/distribution-summaries/{year}")
        }
        DocumentFamily::ScheduleK1 => {
            let jurisdiction = classification.jurisdiction.as_deref().unwrap_or("unknown");
            format!("tax/schedule-k-1/{year}/{}/{jurisdiction}", sanitize(fund))
        }
        DocumentFamily::K1Summary => format!("tax/k-1-summaries/{year}"),
        DocumentFamily::PtetSummary => format!("tax/ptet/{year}"),
        DocumentFamily::CompositeWithholding => format!("tax/withholding/{year}"),
        DocumentFamily::CarriedInterestTaxEstimate => {
            format!("tax/carried-interest-estimates/{year}")
        }
        DocumentFamily::SideBySideElection | DocumentFamily::GpElectionCommunication => {
            format!("reference/elections/{year}")
        }
        DocumentFamily::TaxResidencyNotice => format!("reference/notices/{year}"),
        DocumentFamily::Unclassified => "unclassified".to_string(),
    }
}

fn sanitize(value: &str) -> String {
    value
        .chars()
        .map(|character| match character {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            other => other,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches('-')
        .to_string()
}

fn extension(filename: &str) -> String {
    Path::new(filename)
        .extension()
        .map(|value| value.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_else(|| "bin".to_string())
}

/// Convenience helper for tests and callers that only need the plan.
pub fn planned_paths(root: &Path) -> Result<Vec<Placement>, BxWealthError> {
    Ok(plan(&inventory(root)?))
}

/// Return a path relative to the corpus root.
pub fn relative(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root).unwrap_or(path).to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_names_are_stable() {
        let file = CorpusFile {
            original_filename: "02-25-26 BREP X - Distribution_M21944143.pdf".to_string(),
            relative_path: "02-25-26 BREP X - Distribution_M21944143.pdf".to_string(),
            size_bytes: 1,
            sha256: "abc".to_string(),
            mime_type: "application/pdf".to_string(),
            document_key: "sha256:abc:02-25-26".to_string(),
        };
        let placement = placement_for(&file, &classify_file(&file));
        assert_eq!(
            placement.organized_relative_path,
            "private-equity/distributions/2026/2026-02-25 - BREP X - Distribution.pdf"
        );
    }

    #[test]
    fn unclassified_files_go_to_review() {
        let file = CorpusFile {
            original_filename: "notes.pdf".to_string(),
            relative_path: "notes.pdf".to_string(),
            size_bytes: 1,
            sha256: "abc".to_string(),
            mime_type: "application/pdf".to_string(),
            document_key: "sha256:abc:notes.pdf".to_string(),
        };
        let placement = placement_for(&file, &classify_file(&file));
        assert!(
            placement
                .organized_relative_path
                .starts_with("unclassified/")
        );
    }
}
