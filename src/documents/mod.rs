//! Document RAG indexing, hybrid search, lifecycle jobs, and evaluation (spec 050).

pub mod bm25;
pub mod chunk;
pub mod embed;
pub mod error;
pub mod eval;
pub mod extract;
pub mod index;
pub mod jobs;
pub mod migration;
pub mod model;
pub mod rerank;
pub mod search;
