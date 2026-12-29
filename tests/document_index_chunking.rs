//! Extraction, chunking, and keyed BM25 term hashing tests.

use obolargus_core::documents::bm25::{postings_for_text, query_term_hashes, tokenize};
use obolargus_core::documents::chunk::chunk_document;
use obolargus_core::documents::error::DocumentIndexError;
use obolargus_core::documents::extract::{ExtractedPage, extract_document};

#[test]
fn tokenize_handles_currency_codes_and_punctuation() {
    let tokens = tokenize("Distribution: $1,234.56 — BREP-X (2026)");
    assert_eq!(tokens, vec!["distribution", "1234.56", "brep", "x", "2026"]);
}

#[test]
fn keyed_term_hashes_are_stable_and_key_dependent() {
    let a = query_term_hashes(b"key-a", "BREP X distribution").expect("hash");
    let b = query_term_hashes(b"key-a", "brep, x! distribution").expect("hash");
    let c = query_term_hashes(b"key-b", "BREP X distribution").expect("hash");
    assert_eq!(a, b);
    assert_ne!(a, c);
    let postings = postings_for_text(b"key-a", "Distributions", "BREP X paid").expect("postings");
    assert!(
        postings
            .iter()
            .any(|(hash, tf)| a.contains(hash) && *tf == 1)
    );
}

#[test]
fn extraction_marks_whitespace_unreadable() {
    let error = extract_document("empty.txt", "text/plain", b"   \n\t ").expect_err("unreadable");
    assert!(matches!(error, DocumentIndexError::Unreadable(_)));
}

#[test]
fn chunking_preserves_sections_pages_and_parent_context() {
    let long_line = "Distribution detail sentence about BREP X capital account. ".repeat(80);
    let pages = vec![
        ExtractedPage {
            page: 1,
            text: format!("# Statement\nIntro text.\n## Distributions\n{long_line}"),
        },
        ExtractedPage {
            page: 2,
            text: "## Capital Calls\nCapital call row 1 | 1000\n".to_string(),
        },
    ];
    let chunked = chunk_document("Statement.pdf", &pages);
    assert!(chunked.sections.len() >= 3);
    let distributions = chunked
        .sections
        .iter()
        .find(|section| section.section_path.contains("Distributions"))
        .expect("distributions section");
    assert_eq!(distributions.page_start, Some(1));
    assert!(distributions.chunks.len() >= 2);
    assert!(
        distributions
            .chunks
            .iter()
            .all(|chunk| chunk.text.chars().count() <= 3400)
    );
    assert!(
        distributions.chunks[0]
            .section_path
            .contains("Distributions")
    );
    assert!(distributions.chunks[0].char_start.is_some());
    let second = chunked
        .sections
        .iter()
        .find(|section| section.section_path.contains("Capital Calls"))
        .expect("capital section");
    assert_eq!(second.page_start, Some(2));
    assert!(
        second
            .chunks
            .iter()
            .all(|chunk| chunk.page_start == Some(2))
    );
    assert!(
        chunked
            .chunks()
            .iter()
            .all(|chunk| chunk.token_count > 0 && chunk.ordinal < 100)
    );
}
