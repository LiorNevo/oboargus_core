//! Synthetic end-to-end BX Wealth import and package generation.
//!
//! The real corpus is confidential and not committed. This test builds six
//! small PDFs whose text matches the parser fixtures, imports them, approves
//! the dataset, generates an encrypted package, and verifies every package
//! hash. It is database-gated like the other BX integration tests.

use std::fs;
use std::path::{Path, PathBuf};

use obolargus_core::bx_wealth::import::import_corpus;
use obolargus_core::bx_wealth::migrations::generate::generate_package;
use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::bx_wealth::migrations::runner::{apply_package, verify_package_hashes};
use obolargus_core::bx_wealth::migrations::verify::verify_dataset;
use obolargus_core::bx_wealth::staging::{approve_dataset, get_staged_dataset};
use sqlx::PgPool;

async fn pool() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    obolargus_core::bin_helpers::run_migrations(&pool)
        .await
        .ok()?;
    sqlx::query(
        "DELETE FROM portfolios WHERE id IN (SELECT portfolio_id FROM bx_wealth_portfolios)",
    )
    .execute(&pool)
    .await
    .ok()?;
    sqlx::query(
        "TRUNCATE bx_document_content, bx_document_links, bx_documents,
                  bx_valuation_snapshots, bx_investment_details,
                  bx_bx_equity_snapshots, bx_bx_equity_awards,
                  bx_bx_equity_vesting, bx_bx_equity_distributions,
                  bx_tax_line_items, bx_tax_records, bx_reconciliations,
                  bx_migration_files, bx_migration_sets,
                  bx_wealth_portfolios, bx_wealth_assets,
                  bx_approved_datasets, bx_funds, bx_staged_reconciliations,
                  bx_review_decisions, bx_exceptions, bx_staged_records,
                  bx_staged_documents, bx_staged_datasets,
                  bx_import_run_documents, bx_import_runs,
                  _bx_wealth_seed_migrations CASCADE",
    )
    .execute(&pool)
    .await
    .ok()?;
    sqlx::query(
        "DELETE FROM asset_identifiers
         WHERE upper(scheme) LIKE 'TICKER%' AND upper(value) = 'BX'",
    )
    .execute(&pool)
    .await
    .ok()?;
    Some(pool)
}

fn escape_pdf(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

fn write_pdf(path: &Path, lines: &[&str]) {
    let mut content = String::from("BT /F1 9 Tf 72 750 Td 12 TL\n");
    for line in lines {
        content.push_str(&format!("({}) Tj T*\n", escape_pdf(line)));
    }
    content.push_str("ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
        format!("<< /Length {} >>\nstream\n{}\nendstream", content.len(), content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{}\nendobj\n", index + 1, object).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f \n");
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    fs::write(path, pdf).unwrap();
}

fn synthetic_corpus(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("obolargus-bx-{name}-{stamp}"));
    fs::create_dir_all(&root).unwrap();
    write_pdf(
        &root.join("02-12-26 - Capital Call Due Feb 23, 2026.pdf"),
        &[
            "Capital CallFEBRUARY 12, 2026",
            "Due on February 23, 2026",
            "Real Estate BREP X Altus Affordable Housing Portfolio 8/13/2025 2025 Annual Period - - 220.46 220.46 - 220.46",
            "Total Amount Due By 2/23/2026 $14,094.10",
        ],
    );
    write_pdf(
        &root.join("02-25-26 BREP X - Distribution.pdf"),
        &[
            "FEBRUARY 25, 2026",
            "Blackstone Real Estate Holdings (Offshore) X-ESC L.P. Count Last Mile Logistics Portfolio 9.17 9.19 - - - 18.36 - - - (1.00) - 17.36",
        ],
    );
    write_pdf(
        &root.join("2026-09-30 - Portfolio - Investor Statement - Q3 2026.pdf"),
        &[
            "As of September 30, 2026",
            "Real Estate BREP X - - 49,922 49,922 968 - 48,954 65,700 - 65,700",
        ],
    );
    write_pdf(
        &root.join("2025_Schedule K-1_BCP VIII_Federal.pdf"),
        &[
            "Box 1 Ordinary business income (loss) 1,234",
            "Box 9a Net long-term capital gain (loss) 56",
            "Total distributive share 1,290",
        ],
    );
    write_pdf(
        &root.join("2026-10-01 - BX - Equity Statement.pdf"),
        &[
            "BX Equity Statement - As of October 1, 2026",
            "Total BX Units  3,808 1,259 (536) 723 2,282 267 2,549",
            "Value @ $120/share $273,840 $32,040 $305,880",
            "Common Units 2/17/2026  $ 1.49 218 - 162 380 1,474 1,854  $ 2,762.46",
        ],
    );
    write_pdf(
        &root.join("2026-03-31 - Portfolio - YTD Distribution Summary - Q1 2026.pdf"),
        &[
            "As of March 31, 2026",
            "BREP X 1 2 3 4 5 6 7 8 9 10 11 17.36",
        ],
    );
    fs::write(
        root.join("02-25-26 BREP X - Distribution - large.pdf"),
        vec![b'%'; 5 * 1024 * 1024],
    )
    .unwrap();
    root
}

#[tokio::test]
async fn synthetic_corpus_imports_approves_and_generates_a_verifiable_package() {
    let Some(pool) = pool().await else { return };
    let root = synthetic_corpus("synthetic");
    let (_, report) = obolargus_core::bx_wealth::organize::organize(&root, true).expect("organize");
    assert!(report.errors.is_empty());
    let owner = format!(
        "bx-synthetic-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let summary = import_corpus(&pool, &owner, &root)
        .await
        .expect("import synthetic corpus");
    let dataset = get_staged_dataset(&pool, summary.dataset_id)
        .await
        .expect("staged dataset");
    for record_type in [
        "capital_call",
        "contribution",
        "distribution",
        "valuation",
        "tax_record",
        "bx_equity_snapshot",
        "ytd_distribution",
    ] {
        assert!(
            dataset
                .record_counts
                .get(record_type)
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
                > 0,
            "missing {record_type}: {}",
            dataset.record_counts
        );
    }
    approve_dataset(&pool, dataset.id, &owner, None)
        .await
        .expect("approve synthetic dataset");

    let (identity, recipient) = package::keygen();
    let out = root.join("package");
    let manifest = generate_package(&pool, dataset.id, &out, &recipient, "synthetic-package")
        .await
        .expect("generate package");
    assert_eq!(manifest.documents.len(), 7);
    assert!(
        manifest
            .documents
            .iter()
            .any(|document| document.chunks.len() > 1),
        "the 5 MB document must be emitted in multiple chunks"
    );
    assert!(!manifest.files.is_empty());
    let identity_path = root.join("identity.txt");
    fs::write(&identity_path, &identity).unwrap();
    let checked = verify_package_hashes(&out.join("synthetic-package"), &identity_path)
        .expect("verify package");
    assert_eq!(checked, manifest.files.len());
    let first = apply_package(&pool, &out.join("synthetic-package"), &identity_path)
        .await
        .expect("apply package");
    assert_eq!(first.skipped, 1);
    assert!(first.applied > 0);
    let bx_identifier: Option<String> = sqlx::query_scalar(
        "SELECT value FROM asset_identifiers
         WHERE scheme = 'TICKER:XNYS' AND value = 'BX'",
    )
    .fetch_optional(&pool)
    .await
    .expect("BX identifier query");
    assert_eq!(bx_identifier.as_deref(), Some("BX"));
    let second = apply_package(&pool, &out.join("synthetic-package"), &identity_path)
        .await
        .expect("re-apply package");
    assert_eq!(second.applied, 0);
    assert_eq!(second.skipped, manifest.files.len());
    let summary = verify_dataset(
        &pool,
        dataset.id,
        Some(&out.join("synthetic-package")),
        Some(&identity_path),
    )
    .await
    .expect("verify dataset");
    assert_eq!(summary.documents, 7);
    assert_eq!(summary.funds, 15);
    assert_eq!(summary.portfolios, 22);
    let max_content: i64 =
        sqlx::query_scalar("SELECT MAX(octet_length(content))::bigint FROM bx_document_content")
            .fetch_one(&pool)
            .await
            .expect("document content length");
    assert_eq!(max_content, 5 * 1024 * 1024);
    fs::remove_dir_all(root).unwrap();
}
