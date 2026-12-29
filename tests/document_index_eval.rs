//! Retrieval evaluation metrics and labeled fixture regression test.

use std::collections::HashSet;

use obolargus_core::documents::eval::{evaluate, mrr_at_k, ndcg_at_k, recall_at_k};
use serde_json::Value;
use uuid::Uuid;

fn parse_ids(value: &Value) -> Vec<Uuid> {
    value
        .as_array()
        .expect("array")
        .iter()
        .map(|item| item.as_str().expect("uuid").parse().expect("uuid"))
        .collect()
}

fn relevant_set(value: &Value) -> HashSet<Uuid> {
    parse_ids(value).into_iter().collect()
}

#[test]
fn metrics_cover_hits_bounds_and_empty_cases() {
    let a: Uuid = "11111111-1111-1111-1111-111111111111"
        .parse()
        .expect("uuid");
    let b: Uuid = "22222222-2222-2222-2222-222222222222"
        .parse()
        .expect("uuid");
    let relevant: HashSet<Uuid> = [a].into_iter().collect();
    assert_eq!(recall_at_k(&[b, a], &relevant, 1), 0.0);
    assert_eq!(recall_at_k(&[b, a], &relevant, 2), 1.0);
    assert_eq!(mrr_at_k(&[b, a], &relevant, 2), 0.5);
    assert!(ndcg_at_k(&[b, a], &relevant, 10) > 0.0);
    assert_eq!(recall_at_k(&[], &HashSet::new(), 10), 0.0);
    assert_eq!(evaluate(&[], &[], 5).queries, 0);
}

#[test]
fn labeled_fixture_demonstrates_hybrid_and_rerank_gains() {
    let raw = include_str!("fixtures/document_rag_eval.json");
    let fixture: Value = serde_json::from_str(raw).expect("fixture json");
    let queries = fixture["queries"].as_array().expect("queries");
    let configs = ["keyword_only", "semantic_only", "hybrid", "hybrid_rerank"];
    let mut metrics = std::collections::HashMap::new();
    for config in configs {
        let mut results = Vec::new();
        let mut labels = Vec::new();
        for query in queries {
            let ranked: Vec<Uuid> = parse_ids(&query["configurations"][config]);
            results.push(ranked);
            labels.push(relevant_set(&query["relevant"]));
        }
        metrics.insert(config, evaluate(&results, &labels, 5));
    }
    let keyword = &metrics["keyword_only"];
    let semantic = &metrics["semantic_only"];
    let hybrid = &metrics["hybrid"];
    let rerank = &metrics["hybrid_rerank"];
    assert!(
        hybrid.recall_at_k >= keyword.recall_at_k + 0.15,
        "hybrid recall {:.3} vs keyword {:.3}",
        hybrid.recall_at_k,
        keyword.recall_at_k
    );
    assert!(hybrid.recall_at_k >= semantic.recall_at_k + 0.15);
    assert!(hybrid.recall_at_k >= keyword.recall_at_k);
    assert!(hybrid.recall_at_k >= semantic.recall_at_k);
    assert!(
        rerank.ndcg_at_10 >= hybrid.ndcg_at_10 + 0.10,
        "rerank ndcg {:.3} vs hybrid {:.3}",
        rerank.ndcg_at_10,
        hybrid.ndcg_at_10
    );
    // Exact identifier/monetary queries return the relevant passage in top 3.
    let exact = &queries[0];
    let keyword_ids = parse_ids(&exact["configurations"]["hybrid_rerank"]);
    let relevant = relevant_set(&exact["relevant"]);
    assert!(keyword_ids.iter().take(3).any(|id| relevant.contains(id)));
}
