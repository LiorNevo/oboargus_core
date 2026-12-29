//! Pure retrieval evaluation metrics (Recall@k, MRR@k, nDCG@10).

use std::collections::HashSet;

use uuid::Uuid;

/// Recall at `k`: fraction of relevant ids present in the top k results.
pub fn recall_at_k(ranked: &[Uuid], relevant: &HashSet<Uuid>, k: usize) -> f64 {
    if relevant.is_empty() || k == 0 {
        return 0.0;
    }
    let hits = ranked
        .iter()
        .take(k)
        .filter(|id| relevant.contains(id))
        .count();
    hits as f64 / relevant.len() as f64
}

/// Reciprocal rank at `k`: 1-based rank of the first relevant result.
pub fn mrr_at_k(ranked: &[Uuid], relevant: &HashSet<Uuid>, k: usize) -> f64 {
    for (index, id) in ranked.iter().take(k).enumerate() {
        if relevant.contains(id) {
            return 1.0 / (index + 1) as f64;
        }
    }
    0.0
}

/// nDCG with binary relevance at `k`.
pub fn ndcg_at_k(ranked: &[Uuid], relevant: &HashSet<Uuid>, k: usize) -> f64 {
    if relevant.is_empty() || k == 0 {
        return 0.0;
    }
    let mut dcg = 0.0f64;
    for (index, id) in ranked.iter().take(k).enumerate() {
        if relevant.contains(id) {
            dcg += 1.0 / ((index + 2) as f64).log2();
        }
    }
    let ideal_hits = relevant.len().min(k);
    let mut idcg = 0.0f64;
    for index in 0..ideal_hits {
        idcg += 1.0 / ((index + 2) as f64).log2();
    }
    if idcg == 0.0 { 0.0 } else { dcg / idcg }
}

/// Aggregate metrics over a query set.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EvalMetrics {
    /// Mean Recall@k.
    pub recall_at_k: f64,
    /// Mean MRR@k.
    pub mrr_at_k: f64,
    /// Mean nDCG@10.
    pub ndcg_at_10: f64,
    /// Number of queries evaluated.
    pub queries: usize,
}

/// Evaluate one configuration over labelled queries.
pub fn evaluate(run_results: &[Vec<Uuid>], labels: &[HashSet<Uuid>], k: usize) -> EvalMetrics {
    let count = run_results.len().min(labels.len());
    if count == 0 {
        return EvalMetrics::default();
    }
    let mut recall = 0.0;
    let mut mrr = 0.0;
    let mut ndcg = 0.0;
    for index in 0..count {
        let ranked = &run_results[index];
        let relevant = &labels[index];
        recall += recall_at_k(ranked, relevant, k);
        mrr += mrr_at_k(ranked, relevant, k);
        ndcg += ndcg_at_k(ranked, relevant, 10);
    }
    EvalMetrics {
        recall_at_k: recall / count as f64,
        mrr_at_k: mrr / count as f64,
        ndcg_at_10: ndcg / count as f64,
        queries: count,
    }
}
