//! Domain models, search contracts, and runtime configuration.

use std::sync::Arc;

use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::documents::embed::SharedEmbeddingProvider;
use crate::documents::rerank::Reranker;

/// Extraction/chunker version stamp.
pub const EXTRACTION_VERSION: &str = "structure-v1";
/// Embedding schema version stamp.
pub const EMBEDDING_VERSION: &str = "1";
/// Canonical import-file source kind.
pub const SOURCE_KIND_IMPORT_FILE: &str = "import_file";
/// Canonical BX Wealth source kind.
pub const SOURCE_KIND_BX_DOCUMENT: &str = "bx_document";

/// Configuration for the document index runtime.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeConfig {
    /// Embedding model id.
    pub embedding_model: String,
    /// Embedding vector dimensions.
    pub embedding_dimensions: usize,
    /// Embedding batch size.
    pub embedding_batch_size: usize,
    /// Embedding HTTP timeout seconds.
    pub embedding_timeout_seconds: u64,
    /// Optional rerank model id.
    pub rerank_model: String,
    /// Candidate count per retrieval branch.
    pub search_candidates: usize,
    /// RRF constant.
    pub rrf_k: u32,
    /// Number of fused candidates sent to the reranker.
    pub rerank_top: usize,
    /// age recipient for encrypted stored passages.
    pub storage_recipient: String,
    /// age identity for decrypting source and passages.
    pub storage_identity: String,
    /// Optional explicit key for term/query hashing.
    pub search_key: String,
}

impl RuntimeConfig {
    /// True when storage encryption and embedding are configured.
    pub fn is_configured(&self) -> bool {
        !self.embedding_model.trim().is_empty()
            && !self.storage_recipient.trim().is_empty()
            && !self.storage_identity.trim().is_empty()
    }

    /// HMAC key derived from config or domain-separated storage identity.
    pub fn key_material(&self) -> Vec<u8> {
        if !self.search_key.trim().is_empty() {
            self.search_key.trim().as_bytes().to_vec()
        } else {
            use sha2::{Digest, Sha256};
            let mut hasher = Sha256::new();
            hasher.update(b"obolargus-document-index:");
            hasher.update(self.storage_identity.trim().as_bytes());
            hasher.finalize().to_vec()
        }
    }
}

/// Shared provider + config runtime assembled by the server/test fixture.
#[derive(Clone)]
pub struct DocumentRuntime {
    /// Embedding provider.
    pub embedder: SharedEmbeddingProvider,
    /// Optional reranker.
    pub reranker: Option<Arc<dyn Reranker>>,
    /// Runtime settings.
    pub config: RuntimeConfig,
}

/// Metadata filter for document search.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchFilters {
    /// Document family.
    pub document_family: Option<String>,
    /// Fund code.
    pub fund_code: Option<String>,
    /// Inclusive lower document date.
    pub date_from: Option<NaiveDate>,
    /// Inclusive upper document date.
    pub date_to: Option<NaiveDate>,
    /// Tax year.
    pub tax_year: Option<i32>,
    /// Source kind (`import_file` or `bx_document`).
    pub source_kind: Option<String>,
}

impl SearchFilters {
    /// Validate filter bounds and enum values.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(kind) = &self.source_kind
            && !matches!(
                kind.as_str(),
                SOURCE_KIND_IMPORT_FILE | SOURCE_KIND_BX_DOCUMENT
            )
        {
            return Err("source_kind must be import_file or bx_document".to_string());
        }
        if let (Some(from), Some(to)) = (self.date_from, self.date_to)
            && from > to
        {
            return Err("date_from must not be after date_to".to_string());
        }
        if let Some(family) = &self.document_family
            && family.chars().count() > 100
        {
            return Err("document_family is too long".to_string());
        }
        if let Some(code) = &self.fund_code
            && code.chars().count() > 100
        {
            return Err("fund_code is too long".to_string());
        }
        Ok(())
    }
}

/// Search request accepted by the core service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRequest {
    /// Natural language/query text.
    pub query: String,
    /// Maximum number of results.
    pub limit: usize,
    /// Whether to apply the optional reranker.
    pub rerank: bool,
    /// Metadata filters.
    pub filters: SearchFilters,
}

impl SearchRequest {
    /// Validate request bounds.
    pub fn validate(&self) -> Result<(), String> {
        let len = self.query.chars().count();
        if self.query.trim().is_empty() || len > 2000 {
            return Err("query must be 1-2000 characters".to_string());
        }
        if !crate::verified::valid_search_limit(self.limit as u64) {
            return Err("limit must be between 1 and 20".to_string());
        }
        self.filters.validate()
    }
}

/// Citation attached to a search result.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Citation {
    /// Document title.
    pub title: String,
    /// Cited page/section page.
    pub page: Option<i32>,
    /// Document family.
    pub document_family: Option<String>,
    /// Fund code.
    pub fund_code: Option<String>,
    /// Document date.
    pub document_date: Option<NaiveDate>,
    /// Owner-checked content URL.
    pub content_url: String,
    /// Page fragment suffix.
    pub page_url_suffix: Option<String>,
}

/// One ranked passage result.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResultItem {
    /// Passage id.
    pub chunk_id: Uuid,
    /// Canonical indexed document id.
    pub document_id: Uuid,
    /// Primary source kind.
    pub source_kind: String,
    /// Primary source id.
    pub source_id: Uuid,
    /// Document title.
    pub title: String,
    /// Family.
    pub document_family: Option<String>,
    /// Fund code.
    pub fund_code: Option<String>,
    /// Document date.
    pub document_date: Option<NaiveDate>,
    /// Tax year.
    pub tax_year: Option<i32>,
    /// Heading lineage.
    pub section_path: String,
    /// First page.
    pub page_start: Option<i32>,
    /// Last page.
    pub page_end: Option<i32>,
    /// Bounded decrypted excerpt.
    pub snippet: String,
    /// Structured citation.
    pub citation: Citation,
    /// Final score.
    pub score: f64,
    /// Keyword branch rank (1-based).
    pub keyword_rank: Option<usize>,
    /// Semantic branch rank (1-based).
    pub semantic_rank: Option<usize>,
    /// Fused score.
    pub fused_score: f64,
    /// Reranker score, when applied.
    pub rerank_score: Option<f64>,
}

/// Per-query retrieval diagnostics.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct SearchDiagnostics {
    /// Fusion strategy.
    pub fusion: String,
    /// RRF constant.
    pub rrf_k: u32,
    /// Keyword latency ms.
    pub keyword_ms: u64,
    /// Semantic latency ms.
    pub semantic_ms: u64,
    /// Rerank latency ms.
    pub rerank_ms: u64,
    /// Total latency ms.
    pub total_ms: u64,
    /// Keyword candidate count.
    pub keyword_candidates: usize,
    /// Semantic candidate count.
    pub semantic_candidates: usize,
    /// Whether rerank was applied.
    pub reranked: bool,
    /// Degradation marker.
    pub degraded: Option<String>,
}

/// Hybrid search response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SearchResponse {
    /// Original query.
    pub query: String,
    /// Ranked results.
    pub results: Vec<SearchResultItem>,
    /// Diagnostics.
    pub diagnostics: SearchDiagnostics,
}

/// Coverage counts for the index status endpoint.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexCoverage {
    /// Total canonical documents.
    pub documents: i64,
    /// Queued count.
    pub queued: i64,
    /// Processing count.
    pub processing: i64,
    /// Indexed count.
    pub indexed: i64,
    /// Unreadable count.
    pub unreadable: i64,
    /// Failed count.
    pub failed: i64,
    /// Total chunks.
    pub chunks: i64,
    /// Total embeddings.
    pub embeddings: i64,
}

/// Migration/reindex run summary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunSummary {
    /// Run id.
    pub id: Uuid,
    /// Run kind.
    pub kind: String,
    /// Run status.
    pub status: String,
    /// Counts JSON.
    pub counts: Value,
    /// Start time.
    pub started_at: DateTime<Utc>,
    /// End time.
    pub ended_at: Option<DateTime<Utc>>,
}

/// Per-document status row.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DocumentStatusItem {
    /// Document id.
    pub document_id: Uuid,
    /// Source kind.
    pub source_kind: Option<String>,
    /// Source id.
    pub source_id: Option<Uuid>,
    /// Title.
    pub title: String,
    /// Status.
    pub status: String,
    /// User-safe error.
    pub error: Option<String>,
    /// Job attempts.
    pub attempts: i32,
    /// Last update.
    pub updated_at: DateTime<Utc>,
}

/// Full status response.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IndexStatusResponse {
    /// Coverage.
    pub coverage: IndexCoverage,
    /// Active/recent migration run.
    pub migration: Option<RunSummary>,
    /// Per-document rows.
    pub documents: Vec<DocumentStatusItem>,
    /// Total matching documents.
    pub total: i64,
    /// Limit.
    pub limit: i64,
    /// Offset.
    pub offset: i64,
}

/// Source input used by extraction/indexing.
#[derive(Debug, Clone)]
pub struct SourceDocument {
    /// Source kind.
    pub source_kind: String,
    /// Source id.
    pub source_id: Uuid,
    /// Owner.
    pub owner_id: String,
    /// Display title.
    pub title: String,
    /// MIME type.
    pub mime_type: String,
    /// Plaintext content hash.
    pub content_sha256: String,
    /// Raw bytes.
    pub bytes: Vec<u8>,
    /// Metadata snapshot.
    pub document_family: Option<String>,
    /// Fund code.
    pub fund_code: Option<String>,
    /// Document date.
    pub document_date: Option<NaiveDate>,
    /// Tax year.
    pub tax_year: Option<i32>,
    /// Jurisdiction.
    pub jurisdiction: Option<String>,
    /// Page count.
    pub page_count: Option<i32>,
    /// Citation metadata JSON.
    pub source_metadata: Value,
}

/// A claimed indexing job.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct JobRow {
    /// Job id.
    pub id: Uuid,
    /// Owner.
    pub owner_id: String,
    /// Canonical doc id, when known.
    pub document_id: Option<Uuid>,
    /// Source kind.
    pub source_kind: Option<String>,
    /// Source id.
    pub source_id: Option<Uuid>,
    /// Kind.
    pub kind: String,
    /// Status.
    pub status: String,
    /// Attempts.
    pub attempts: i32,
    /// Max attempts.
    pub max_attempts: i32,
}

/// Citation source metadata stored by the indexer.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceMetadata {
    /// Import session id for import files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    /// Canonical filename.
    pub filename: String,
    /// MIME.
    pub mime_type: String,
}
