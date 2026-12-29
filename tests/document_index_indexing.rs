//! Postgres integration tests for document indexing, dedupe, unreadable, and retry.

use std::sync::Arc;

use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::common::tx_pool;
use obolargus_core::documents::embed::{
    EmbeddingProvider, FailingEmbeddingProvider, FakeEmbeddingProvider,
};
use obolargus_core::documents::jobs::{
    enqueue_ingest, enqueue_reindex_source, process_next_job, retry_failed_jobs,
};
use obolargus_core::documents::model::{
    DocumentRuntime, RuntimeConfig, SearchFilters, SearchRequest,
};
use obolargus_core::documents::search::search_documents;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

fn runtime(
    provider: Arc<dyn EmbeddingProvider>,
    identity: &str,
    recipient: &str,
) -> DocumentRuntime {
    DocumentRuntime {
        embedder: provider,
        reranker: None,
        config: RuntimeConfig {
            embedding_model: "fake-embed".to_string(),
            embedding_dimensions: 1536,
            embedding_batch_size: 8,
            embedding_timeout_seconds: 10,
            rerank_model: String::new(),
            search_candidates: 50,
            rrf_k: 60,
            rerank_top: 20,
            storage_recipient: recipient.to_string(),
            storage_identity: identity.to_string(),
            search_key: "test-search-key".to_string(),
        },
    }
}

async fn seed_import(
    pool: &PgPool,
    recipient: &str,
    owner: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> (Uuid, Uuid) {
    let session_id = Uuid::new_v4();
    let file_id = Uuid::new_v4();
    let doc_id = Uuid::new_v4();
    let sha = hex::encode(Sha256::digest(bytes));
    sqlx::query(
        "INSERT INTO import_sessions (id, owner_id, kind, status, phase) VALUES ($1,$2,'upload','complete','committed')",
    )
    .bind(session_id)
    .bind(owner)
    .execute(pool)
    .await
    .expect("session");
    sqlx::query(
        r#"INSERT INTO import_files
           (id, session_id, owner_id, original_filename, display_filename, sha256, size_bytes,
            detected_mime_type, validated_mime_type, storage_key, status)
           VALUES ($1,$2,$3,$4,$4,$5,$6,$7,$7,$8,'stored')"#,
    )
    .bind(file_id)
    .bind(session_id)
    .bind(owner)
    .bind(filename)
    .bind(&sha)
    .bind(bytes.len() as i64)
    .bind(mime)
    .bind(format!("sha256:{sha}"))
    .execute(pool)
    .await
    .expect("file");
    let ciphertext = package::encrypt(bytes, recipient).expect("encrypt");
    sqlx::query(
        r#"INSERT INTO import_file_contents
           (id, file_id, ciphertext, encryption_format, plaintext_sha256, size_bytes)
           VALUES ($1,$2,$3,'age',$4,$5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(file_id)
    .bind(ciphertext)
    .bind(&sha)
    .bind(bytes.len() as i64)
    .execute(pool)
    .await
    .expect("content");
    sqlx::query(
        r#"INSERT INTO import_documents
           (id, session_id, file_id, document_family, document_date, tax_year, fund_code,
            jurisdiction, extraction_status, page_count, status)
           VALUES ($1,$2,$3,'fund_distribution','2026-06-30',2026,'BREP X','US','parsed',1,'approved')"#,
    )
    .bind(doc_id)
    .bind(session_id)
    .bind(file_id)
    .execute(pool)
    .await
    .expect("document");
    (session_id, file_id)
}

async fn drain_jobs(pool: &PgPool, runtime: &DocumentRuntime, limit: usize) {
    for _ in 0..limit {
        if !process_next_job(pool, runtime).await.expect("process job") {
            break;
        }
    }
}

#[tokio::test]
async fn committed_document_is_indexed_with_encrypted_passages_and_postings() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let (identity, recipient) = package::keygen();
    let owner = "owner-indexing";
    let (_, file_id) = seed_import(
        &pool,
        &recipient,
        owner,
        "statement.txt",
        "text/plain",
        b"Statement\nDistributions BREP X paid $12,345 in 2026.\n",
    )
    .await;
    let rt = runtime(
        Arc::new(FakeEmbeddingProvider::new(1536)),
        &identity,
        &recipient,
    );
    enqueue_ingest(&pool, owner, "import_file", file_id)
        .await
        .expect("enqueue");
    drain_jobs(&pool, &rt, 10).await;

    let row: (String, i32, Option<String>, Option<String>) = sqlx::query_as(
        "SELECT status, chunk_count, extraction_version, embedding_model FROM document_index_documents WHERE owner_id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("doc");
    assert_eq!(row.0, "indexed");
    assert!(row.1 > 0);
    assert!(row.2.is_some());
    assert_eq!(row.3.as_deref(), Some("fake-embed"));
    let chunks: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_chunks WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("chunks");
    assert_eq!(chunks, i64::from(row.1));
    let postings: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_postings WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("postings");
    let embeddings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_embeddings WHERE owner_id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("embeddings");
    assert!(postings > 0);
    assert_eq!(embeddings, chunks);
    let ciphertext: Vec<u8> = sqlx::query_scalar(
        "SELECT content_ciphertext FROM document_index_chunks WHERE owner_id=$1 LIMIT 1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("ciphertext");
    assert!(!ciphertext.windows(12).any(|w| w == b"Distribution"));
}

#[tokio::test]
async fn duplicate_content_reuses_index_entries_and_unreadable_does_not_block() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let (identity, recipient) = package::keygen();
    let owner = "owner-dedupe";
    let bytes = b"Heading\nDistribution detail for BREP X.\n";
    let (_, file1) = seed_import(&pool, &recipient, owner, "a.txt", "text/plain", bytes).await;
    let (_, file2) = seed_import(&pool, &recipient, owner, "copy.txt", "text/plain", bytes).await;
    let (_, empty) = seed_import(
        &pool,
        &recipient,
        owner,
        "scan.txt",
        "text/plain",
        b"  \n\t",
    )
    .await;
    let rt = runtime(
        Arc::new(FakeEmbeddingProvider::new(1536)),
        &identity,
        &recipient,
    );
    enqueue_ingest(&pool, owner, "import_file", file1)
        .await
        .expect("enqueue1");
    enqueue_ingest(&pool, owner, "import_file", file2)
        .await
        .expect("enqueue2");
    enqueue_ingest(&pool, owner, "import_file", empty)
        .await
        .expect("enqueue3");
    drain_jobs(&pool, &rt, 20).await;

    let docs: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("docs");
    assert_eq!(docs, 2);
    let sources: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_sources WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("sources");
    assert_eq!(sources, 3);
    let indexed: i64 = sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id=$1 AND status='indexed'")
        .bind(owner)
        .fetch_one(&pool)
        .await
        .expect("indexed");
    assert_eq!(indexed, 1);
    let unreadable: i64 = sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_documents WHERE owner_id=$1 AND status='unreadable'")
        .bind(owner)
        .fetch_one(&pool)
        .await
        .expect("unreadable");
    assert_eq!(unreadable, 1);
    let chunks_after_dup: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_chunks WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("chunks");
    assert!(chunks_after_dup > 0);
}

#[tokio::test]
async fn embedding_outage_falls_back_to_bm25_and_reindex_restores_vectors() {
    let Some((pool, _guard)) = tx_pool().await else {
        return;
    };
    let (identity, recipient) = package::keygen();
    let owner = "owner-fallback";
    let (_, file) = seed_import(
        &pool,
        &recipient,
        owner,
        "retry.txt",
        "text/plain",
        b"Distribution retry text BREP X",
    )
    .await;
    let bad = runtime(Arc::new(FailingEmbeddingProvider), &identity, &recipient);
    enqueue_ingest(&pool, owner, "import_file", file)
        .await
        .expect("enqueue");
    drain_jobs(&pool, &bad, 10).await;

    let status: (String, String) = sqlx::query_as(
        "SELECT d.status, j.status FROM document_index_documents d JOIN document_index_jobs j ON j.document_id=d.id WHERE d.owner_id=$1 LIMIT 1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("fallback status");
    assert_eq!(status, ("indexed".to_string(), "done".to_string()));
    let chunks: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_chunks WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("chunks");
    let postings: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_postings WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("postings");
    let embeddings: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_embeddings WHERE owner_id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("embeddings");
    let embedding_model: Option<String> = sqlx::query_scalar(
        "SELECT embedding_model FROM document_index_documents WHERE owner_id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("model");
    assert!(chunks > 0 && postings > 0);
    assert_eq!(embeddings, 0);
    assert!(embedding_model.is_none());

    // Search with the provider still down returns BM25 results and reports degradation.
    let degraded = search_documents(
        &pool,
        &bad,
        owner,
        SearchRequest {
            query: "Distribution retry BREP X".to_string(),
            limit: 5,
            rerank: true,
            filters: SearchFilters::default(),
        },
    )
    .await
    .expect("bm25 fallback search");
    assert_eq!(
        degraded.diagnostics.degraded.as_deref(),
        Some("semantic_unavailable")
    );
    assert!(!degraded.results.is_empty());
    assert!(degraded.results[0].keyword_rank.is_some());
    assert!(degraded.results[0].semantic_rank.is_none());

    // Reindexing with a healthy provider fills in embeddings without duplicates.
    let good = runtime(
        Arc::new(FakeEmbeddingProvider::new(1536)),
        &identity,
        &recipient,
    );
    enqueue_reindex_source(&pool, owner, "import_file", file)
        .await
        .expect("enqueue reindex");
    drain_jobs(&pool, &good, 10).await;
    let embeddings_after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_embeddings WHERE owner_id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("embeddings after");
    let chunks_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::int8 FROM document_index_chunks WHERE owner_id=$1")
            .bind(owner)
            .fetch_one(&pool)
            .await
            .expect("chunks after");
    assert_eq!(embeddings_after, chunks_after);
    let model_after: Option<String> = sqlx::query_scalar(
        "SELECT embedding_model FROM document_index_documents WHERE owner_id=$1",
    )
    .bind(owner)
    .fetch_one(&pool)
    .await
    .expect("model after");
    assert_eq!(model_after.as_deref(), Some("fake-embed"));
    // retry still returns zero (no failed jobs) and is idempotent.
    assert_eq!(
        retry_failed_jobs(&pool, owner, None).await.expect("retry"),
        0
    );
}
