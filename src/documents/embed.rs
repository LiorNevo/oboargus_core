//! Embedding provider contract and deterministic test provider.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::documents::error::{DocumentIndexError, DocumentIndexResult};

/// One embedding request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingRequest {
    /// Model identifier.
    pub model: String,
    /// Inputs to embed, in order.
    pub input: Vec<String>,
}

/// Provider response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddingResponse {
    /// Vectors matching request inputs.
    pub embeddings: Vec<Vec<f32>>,
}

/// Async embedding provider implemented by OmniRoute or a test fake.
#[async_trait]
pub trait EmbeddingProvider: Send + Sync {
    /// Embeds inputs with the given model.
    async fn embed(&self, model: &str, inputs: &[String]) -> DocumentIndexResult<Vec<Vec<f32>>>;
}

/// Deterministic embedding provider for tests and offline development.
#[derive(Debug, Clone)]
pub struct FakeEmbeddingProvider {
    /// Vector dimension.
    pub dimensions: usize,
}

impl FakeEmbeddingProvider {
    /// Creates a fake provider with the given dimensions.
    pub fn new(dimensions: usize) -> Self {
        Self { dimensions }
    }

    /// Compute one deterministic vector. Synonym groups share basis dimensions
    /// so paraphrase retrieval works in tests without a real model.
    pub fn vector_for(&self, text: &str) -> Vec<f32> {
        let mut vector = vec![0.0f32; self.dimensions.max(1)];
        let lower = text.to_lowercase();
        let groups: &[&[&str]] = &[
            &[
                "distribution",
                "distributions",
                "payout",
                "payouts",
                "dividend",
                "dividends",
            ],
            &["capital", "call", "calls", "contribution", "contributions"],
            &["valuation", "valuations", "value", "unrealized", "worth"],
            &["tax", "withholding", "k-1", "k1", "schedule"],
        ];
        for (index, group) in groups.iter().enumerate() {
            if index < vector.len() && group.iter().any(|term| lower.contains(term)) {
                vector[index] = 1.0;
            }
        }
        let tokens: Vec<&str> = lower
            .split(|c: char| !c.is_alphanumeric())
            .filter(|token| !token.is_empty())
            .collect();
        for token in tokens {
            let mut hasher = DefaultHasher::new();
            token.hash(&mut hasher);
            let bucket = 4 + (hasher.finish() as usize % (vector.len().saturating_sub(4).max(1)));
            if bucket < vector.len() {
                vector[bucket] += 1.0;
            }
        }
        let norm = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
        if norm > 0.0 {
            for value in &mut vector {
                *value /= norm;
            }
        } else if !vector.is_empty() {
            vector[0] = 1.0;
        }
        vector
    }
}

#[async_trait]
impl EmbeddingProvider for FakeEmbeddingProvider {
    async fn embed(&self, _model: &str, inputs: &[String]) -> DocumentIndexResult<Vec<Vec<f32>>> {
        Ok(inputs.iter().map(|input| self.vector_for(input)).collect())
    }
}

/// A provider that always fails, used to test degraded search paths.
#[derive(Debug, Clone, Default)]
pub struct FailingEmbeddingProvider;

#[async_trait]
impl EmbeddingProvider for FailingEmbeddingProvider {
    async fn embed(&self, _model: &str, _inputs: &[String]) -> DocumentIndexResult<Vec<Vec<f32>>> {
        Err(DocumentIndexError::ProviderUnavailable(
            "fake provider outage".to_string(),
        ))
    }
}

/// Shared provider handle.
pub type SharedEmbeddingProvider = Arc<dyn EmbeddingProvider>;
