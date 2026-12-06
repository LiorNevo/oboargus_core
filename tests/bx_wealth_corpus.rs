//! BX Wealth corpus inventory and organization tests.

#[path = "bx_wealth_common.rs"]
mod common;

use std::fs;
use std::path::{Path, PathBuf};

use obolargus_core::bx_wealth::classify::{DocumentFamily, classify_filename};
use obolargus_core::bx_wealth::corpus::inventory;
use obolargus_core::bx_wealth::manifest::Manifest;
use obolargus_core::bx_wealth::organize;

fn temp_corpus(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("obolargus-bx-{name}-{stamp}"));
    fs::create_dir_all(&root).unwrap();
    root
}

fn write_sample(root: &Path, filename: &str) {
    fs::write(root.join(filename), format!("sample {filename}")).unwrap();
}

#[test]
fn inventory_accounts_for_every_file() {
    let root = temp_corpus("inventory");
    write_sample(&root, "02-25-26 BREP X - Distribution_M21944143.pdf");
    write_sample(
        &root,
        "2025_Schedule K-1_Blackstone Family Investment Partnership IX - ESC LP.pdf",
    );
    write_sample(&root, "notes.txt");

    let files = inventory(&root).unwrap();
    assert_eq!(files.len(), 3);
    assert!(files.iter().all(|file| !file.sha256.is_empty()));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn organize_moves_and_restores() {
    let root = temp_corpus("organize");
    write_sample(&root, "02-25-26 BREP X - Distribution_M21944143.pdf");
    write_sample(&root, "notes.txt");

    let (manifest, report) = organize::organize(&root, true).unwrap();
    assert_eq!(report.discovered, 2);
    assert!(report.errors.is_empty());
    assert!(root.join("private-equity/distributions/2026").is_dir());
    assert!(root.join("unclassified").is_dir());
    assert!(root.join("index/documents.json").is_file());

    let restored = organize::restore(&root, &manifest).unwrap();
    assert!(restored.errors.is_empty());
    assert!(
        root.join("02-25-26 BREP X - Distribution_M21944143.pdf")
            .is_file()
    );
    assert!(root.join("notes.txt").is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_second_run_keeps_original_names_and_moves_nothing() {
    let root = temp_corpus("rerun");
    let original = "02-25-26 BREP X - Distribution_M21944143.pdf";
    write_sample(&root, original);
    let (first, _) = organize::organize(&root, true).unwrap();
    let first_entry = first
        .entries
        .iter()
        .find(|entry| entry.original_filename == original)
        .expect("first manifest entry")
        .clone();

    let (second, report) = organize::organize(&root, true).unwrap();
    assert_eq!(report.moved, 0);
    assert!(report.errors.is_empty());
    let second_entry = second
        .entries
        .iter()
        .find(|entry| entry.document_key == first_entry.document_key)
        .expect("same document key after re-run");
    assert_eq!(second_entry.original_filename, original);
    assert_eq!(
        second_entry.original_relative_path,
        first_entry.original_relative_path
    );
    assert_eq!(
        second_entry.organized_relative_path,
        first_entry.organized_relative_path
    );

    let restored = organize::restore(&root, &second).unwrap();
    assert!(restored.errors.is_empty());
    assert!(root.join(original).is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dry_run_changes_nothing() {
    let root = temp_corpus("dry-run");
    write_sample(&root, "02-25-26 BREP X - Distribution_M21944143.pdf");
    let (_, report) = organize::organize(&root, false).unwrap();
    assert_eq!(report.moved, 0);
    assert!(
        root.join("02-25-26 BREP X - Distribution_M21944143.pdf")
            .is_file()
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn classification_covers_the_corpus_families() {
    assert_eq!(
        classify_filename("2025_Schedule K-1_BCP VIII_Federal.pdf").family,
        DocumentFamily::ScheduleK1
    );
    assert_eq!(
        classify_filename("2023 K-1 Summary_Round1.xlsx").family,
        DocumentFamily::K1Summary
    );
    assert_eq!(
        classify_filename("2024 PTET Summary.xlsx").family,
        DocumentFamily::PtetSummary
    );
    assert_eq!(
        classify_filename("2023 Composite and Withholding Statement.pdf").family,
        DocumentFamily::CompositeWithholding
    );
    assert_eq!(
        classify_filename("2024 Carried Interest and Side-by-Side Combined Tax Estimates.pdf")
            .family,
        DocumentFamily::CarriedInterestTaxEstimate
    );
}

#[test]
fn real_corpus_is_accounted_for_when_configured() {
    let Some(root) = common::real_corpus() else {
        return;
    };
    let files = inventory(&root).unwrap();
    assert_eq!(files.len(), 319);
    let (_, report) = organize::organize(&root, false).unwrap();
    assert_eq!(report.discovered, 319);
    // The 30-second findability check is intentionally generous for local IO.
    let started = std::time::Instant::now();
    let manifest = Manifest::read_json(&root.join("index/documents.json")).unwrap();
    assert_eq!(manifest.entries.len(), 319);
    assert!(started.elapsed() < std::time::Duration::from_secs(30));
}

#[test]
fn unclassified_and_missing_corpus_are_reported_without_data_loss() {
    let root = temp_corpus("errors");
    write_sample(&root, "notes.txt");
    let (manifest, report) = organize::organize(&root, true).unwrap();
    assert_eq!(report.review, 1);
    assert_eq!(report.errors.len(), 0);
    let entry = manifest
        .entries
        .iter()
        .find(|document| document.original_filename == "notes.txt")
        .expect("notes entry");
    assert!(entry.organized_relative_path.starts_with("unclassified/"));
    assert!(root.join(&entry.organized_relative_path).is_file());
    fs::remove_dir_all(root).unwrap();

    let missing = std::env::temp_dir().join("obolargus-bx-does-not-exist");
    let error = inventory(&missing).unwrap_err();
    assert!(matches!(
        error,
        obolargus_core::bx_wealth::error::BxWealthError::CorpusUnavailable(_)
    ));
}

#[test]
fn document_index_supports_filename_lookup() {
    let root = temp_corpus("index-lookup");
    write_sample(
        &root,
        "02-12-26 - Capital Call Due Feb 23, 2026_M21944143.pdf",
    );
    let (_manifest, _report) = organize::organize(&root, true).unwrap();
    let index = fs::read_to_string(root.join("index/documents.json")).unwrap();
    assert!(index.contains("02-12-26 - Capital Call Due Feb 23, 2026_M21944143.pdf"));
    fs::remove_dir_all(root).unwrap();
}
