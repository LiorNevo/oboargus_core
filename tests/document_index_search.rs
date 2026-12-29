//! Hybrid retrieval integration tests over a seeded corpus.

#[path = "document_index_common/mod.rs"]
mod common;

use std::sync::Arc;

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::common::tx_pool;
use obolargus_core::documents::embed::{FailingEmbeddingProvider, FakeEmbeddingProvider};
use obolargus_core::documents::jobs::enqueue_ingest;
use obolargus_core::documents::model::{SearchFilters, SearchRequest};
use obolargus_core::documents::rerank::FakeReranker;
use obolargus_core::documents::search::{query_log_count, search_documents};

async fn seed_corpus(
    pool: &sqlx::PgPool,
    recipient: &str,
    owner: &str,
) -> (uuid::Uuid, uuid::Uuid) {
    let (session_a, file_a) = common::seed_import(
        pool,
        recipient,
        owner,
        "distribution.txt",
        "text/plain",
        b"Distribution Statement\nBREP X paid a distribution of $12,345 on 2026-06-30.\n",
        "fund_distribution",
        Some("BREP X"),
        Some(2026),
        "complete",
    )
    .await;
    let (_, file_b) = common::seed_import(
        pool,
        recipient,
        owner,
        "valuation.txt",
        "text/plain",
        b"Valuation Report\nUnrealized value of the fund increased to $9,876.\n",
        "valuation_report",
        Some("OTHER"),
        Some(2026),
        "complete",
    )
    .await;
    enqueue_ingest(pool, owner, "import_file", file_a)
        .await
        .expect("enqueue a");
    enqueue_ingest(pool, owner, "import_file", file_b)
        .await
        .expect("enqueue b");
    (session_a, file_a)
}

#[tokio::test]
async fn hybrid_search_ranks_exact_terms_and_paraphrases_with_citations() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let (identity, recipient) = package::keygen();
    let owner = "owner-search";
    let (session_id, _file_id) = seed_corpus(&pool, &recipient, owner).await;
    let rt = common::fake_runtime(&identity, &recipient);
    common::drain_jobs(&pool, &rt, 20).await;

    let exact = search_documents(
        &pool,
        &rt,
        owner,
        SearchRequest {
            query: "$12,345".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters::default(),
        },
    )
    .await
    .expect("exact search");
    assert!(!exact.results.is_empty());
    let top = &exact.results[0];
    assert_eq!(top.title, "distribution.txt");
    assert_eq!(top.keyword_rank, Some(1));
    assert_eq!(top.citation.page, Some(1));
    assert!(top.citation.content_url.contains(&session_id.to_string()));
    assert_eq!(top.citation.page_url_suffix.as_deref(), Some("#page=1"));
    assert!(top.snippet.contains("12,345") || top.snippet.contains("Distribution"));
    assert_eq!(exact.diagnostics.fusion, "rrf");
    assert!(exact.diagnostics.keyword_candidates > 0);
    assert!(exact.diagnostics.semantic_candidates > 0);

    let paraphrase = search_documents(
        &pool,
        &rt,
        owner,
        SearchRequest {
            query: "What payouts were sent?".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters::default(),
        },
    )
    .await
    .expect("paraphrase");
    assert_eq!(paraphrase.results[0].title, "distribution.txt");
    assert_eq!(paraphrase.results[0].semantic_rank, Some(1));

    let filtered = search_documents(
        &pool,
        &rt,
        owner,
        SearchRequest {
            query: "fund".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters {
                fund_code: Some("BREP X".to_string()),
                tax_year: Some(2026),
                ..SearchFilters::default()
            },
        },
    )
    .await
    .expect("filtered");
    assert!(
        filtered
            .results
            .iter()
            .all(|row| row.fund_code.as_deref() == Some("BREP X"))
    );

    let other_owner = search_documents(
        &pool,
        &rt,
        "other-owner",
        SearchRequest {
            query: "$12,345".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters::default(),
        },
    )
    .await
    .expect("other owner");
    assert!(other_owner.results.is_empty());

    let no_match = search_documents(
        &pool,
        &rt,
        owner,
        SearchRequest {
            query: "zzzzunknown".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters {
                fund_code: Some("NOPE".to_string()),
                ..SearchFilters::default()
            },
        },
    )
    .await
    .expect("no match");
    assert!(no_match.results.is_empty());

    let invalid = search_documents(
        &pool,
        &rt,
        owner,
        SearchRequest {
            query: "   ".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters::default(),
        },
    )
    .await;
    assert!(invalid.is_err());
    assert!(query_log_count(&pool, owner).await.expect("logs") >= 4);
}

#[tokio::test]
async fn semantic_failure_degrades_to_keyword_and_rerank_applies() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let (identity, recipient) = package::keygen();
    let owner = "owner-degrade";
    seed_corpus(&pool, &recipient, owner).await;
    let rt = common::fake_runtime(&identity, &recipient);
    common::drain_jobs(&pool, &rt, 20).await;

    let degraded_runtime = common::runtime(
        Arc::new(FailingEmbeddingProvider),
        None,
        &identity,
        &recipient,
    );
    let degraded = search_documents(
        &pool,
        &degraded_runtime,
        owner,
        SearchRequest {
            query: "$12,345".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters::default(),
        },
    )
    .await
    .expect("degraded");
    assert_eq!(
        degraded.diagnostics.degraded.as_deref(),
        Some("semantic_unavailable")
    );
    assert!(!degraded.results.is_empty());
    assert!(degraded.results[0].keyword_rank.is_some());
    assert!(degraded.results[0].semantic_rank.is_none());

    let rerank_runtime = common::runtime(
        Arc::new(FakeEmbeddingProvider::new(1536)),
        Some(Arc::new(FakeReranker)),
        &identity,
        &recipient,
    );
    let reranked = search_documents(
        &pool,
        &rerank_runtime,
        owner,
        SearchRequest {
            query: "distribution BREP X 12,345".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters::default(),
        },
    )
    .await
    .expect("reranked");
    assert!(reranked.diagnostics.reranked);
    assert!(
        reranked
            .results
            .iter()
            .any(|row| row.rerank_score.is_some())
    );
}

#[tokio::test]
async fn performance_smoke_with_many_passages_stays_within_budget() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    // Seed 150 small documents (one chunk each) and check search remains fast.
    let (identity, recipient) = package::keygen();
    let owner = "owner-perf";
    let rt = common::fake_runtime(&identity, &recipient);
    let mut files = Vec::new();
    for index in 0..50 {
        let body = format!("Statement {index}\nBREP X paid distribution amount {index} in 2026.\n");
        let (_, file) = common::seed_import(
            &pool,
            &recipient,
            owner,
            &format!("perf-{index}.txt"),
            "text/plain",
            body.as_bytes(),
            "fund_distribution",
            Some("BREP X"),
            Some(2026),
            "complete",
        )
        .await;
        files.push(file);
    }
    for file in files {
        enqueue_ingest(&pool, owner, "import_file", file)
            .await
            .expect("enqueue");
    }
    common::drain_jobs(&pool, &rt, 100).await;
    let started = std::time::Instant::now();
    let response = search_documents(
        &pool,
        &rt,
        owner,
        SearchRequest {
            query: "distribution 77".to_string(),
            limit: 8,
            rerank: false,
            filters: SearchFilters::default(),
        },
    )
    .await
    .expect("search");
    assert!(!response.results.is_empty());
    assert!(
        started.elapsed().as_secs() < 2,
        "search should be fast in smoke test"
    );
}
