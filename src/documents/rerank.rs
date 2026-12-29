//! Reranker contract and deterministic test implementations.

use async_trait::async_trait;

use crate::documents::error::DocumentIndexResult;

/// Async reranker run after rank fusion.
#[async_trait]
pub trait Reranker: Send + Sync {
    /// Returns one relevance score per passage, in input order.
    async fn rerank(
        &self,
        model: &str,
        query: &str,
        passages: &[String],
    ) -> DocumentIndexResult<Vec<f32>>;
}

/// Pass-through reranker used when no rerank model is configured.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopReranker;

#[async_trait]
impl Reranker for NoopReranker {
    async fn rerank(
        &self,
        _model: &str,
        _query: &str,
        passages: &[String],
    ) -> DocumentIndexResult<Vec<f32>> {
        Ok((0..passages.len())
            .map(|index| 1.0 - index as f32 * 1e-6)
            .collect())
    }
}

/// Deterministic lexical-overlap reranker for tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct FakeReranker;

#[async_trait]
impl Reranker for FakeReranker {
    async fn rerank(
        &self,
        _model: &str,
        query: &str,
        passages: &[String],
    ) -> DocumentIndexResult<Vec<f32>> {
        let terms = crate::documents::bm25::tokenize(query);
        Ok(passages
            .iter()
            .map(|passage| {
                let lower = passage.to_lowercase();
                let matched = terms
                    .iter()
                    .filter(|term| lower.contains(term.as_str()))
                    .count();
                matched as f32 / (terms.len().max(1) as f32)
            })
            .collect())
    }
}
