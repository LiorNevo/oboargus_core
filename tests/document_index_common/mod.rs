//! Shared database fixture helpers for document-index integration tests.
#![allow(dead_code)]

use std::sync::Arc;

use chrono::NaiveDate;
use obolargus_core::bx_wealth::migrations::package;
use obolargus_core::documents::embed::{EmbeddingProvider, FakeEmbeddingProvider};
use obolargus_core::documents::jobs::process_next_job;
use obolargus_core::documents::model::{DocumentRuntime, RuntimeConfig};
use obolargus_core::documents::rerank::Reranker;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

pub fn runtime(
    provider: Arc<dyn EmbeddingProvider>,
    reranker: Option<Arc<dyn Reranker>>,
    identity: &str,
    recipient: &str,
) -> DocumentRuntime {
    let rerank_model = if reranker.is_some() {
        "fake-rerank".to_string()
    } else {
        String::new()
    };
    DocumentRuntime {
        embedder: provider,
        reranker,
        config: RuntimeConfig {
            embedding_model: "fake-embed".to_string(),
            embedding_dimensions: 1536,
            embedding_batch_size: 8,
            embedding_timeout_seconds: 10,
            rerank_model,
            search_candidates: 50,
            rrf_k: 60,
            rerank_top: 20,
            storage_recipient: recipient.to_string(),
            storage_identity: identity.to_string(),
            search_key: "test-search-key".to_string(),
        },
    }
}

pub fn fake_runtime(identity: &str, recipient: &str) -> DocumentRuntime {
    runtime(
        Arc::new(FakeEmbeddingProvider::new(1536)),
        None,
        identity,
        recipient,
    )
}

#[allow(clippy::too_many_arguments)]
pub async fn seed_import(
    pool: &PgPool,
    recipient: &str,
    owner: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
    family: &str,
    fund: Option<&str>,
    tax_year: Option<i32>,
    session_status: &str,
) -> (Uuid, Uuid) {
    let session_id = Uuid::new_v4();
    let file_id = Uuid::new_v4();
    let doc_id = Uuid::new_v4();
    let sha = hex::encode(Sha256::digest(bytes));
    sqlx::query(
        "INSERT INTO import_sessions (id, owner_id, kind, status, phase) VALUES ($1,$2,'upload',$3,$3)",
    )
    .bind(session_id)
    .bind(owner)
    .bind(session_status)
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
           VALUES ($1,$2,$3,$4,$5,$6,$7,'US','parsed',1,'approved')"#,
    )
    .bind(doc_id)
    .bind(session_id)
    .bind(file_id)
    .bind(family)
    .bind(NaiveDate::from_ymd_opt(2026, 6, 30).expect("date"))
    .bind(tax_year)
    .bind(fund)
    .execute(pool)
    .await
    .expect("document");
    (session_id, file_id)
}

pub async fn seed_bx(
    pool: &PgPool,
    owner: &str,
    filename: &str,
    bytes: &[u8],
    family: &str,
    fund_code: Option<&str>,
) -> Uuid {
    let dataset_id = Uuid::new_v4();
    let fund_id = Uuid::new_v4();
    let doc_id = Uuid::new_v4();
    let sha = hex::encode(Sha256::digest(bytes));
    sqlx::query(
        r#"INSERT INTO bx_approved_datasets
           (id, owner_id, version, corpus_fingerprint, approved_at, approved_by)
           VALUES ($1,$2,1,'fp',NOW(),'test')"#,
    )
    .bind(dataset_id)
    .bind(owner)
    .execute(pool)
    .await
    .expect("dataset");
    if let Some(code) = fund_code {
        sqlx::query(
            r#"INSERT INTO bx_funds (id, owner_id, short_code, legal_name, strategy)
               VALUES ($1,$2,$3,$3,'private_equity')"#,
        )
        .bind(fund_id)
        .bind(owner)
        .bind(code)
        .execute(pool)
        .await
        .expect("fund");
    }
    sqlx::query(
        r#"INSERT INTO bx_documents
           (id, owner_id, dataset_id, document_key, report_key, revision,
            original_filename, canonical_filename, original_relative_path,
            organized_relative_path, sha256, size_bytes, mime_type, document_family,
            document_date, tax_year, fund_id, jurisdiction, page_count)
           VALUES ($1,$2,$3,$4,$4,1,$5,$5,$5,$5,$6,$7,'text/plain',$8,
                   '2026-06-30',2026,$9,'US',1)"#,
    )
    .bind(doc_id)
    .bind(owner)
    .bind(dataset_id)
    .bind(filename)
    .bind(filename)
    .bind(&sha)
    .bind(bytes.len() as i64)
    .bind(family)
    .bind(fund_code.map(|_| fund_id))
    .execute(pool)
    .await
    .expect("bx doc");
    sqlx::query(
        r#"INSERT INTO bx_document_content (document_id, content, sha256, size_bytes, mime_type)
           VALUES ($1,$2,$3,$4,'text/plain')"#,
    )
    .bind(doc_id)
    .bind(bytes)
    .bind(&sha)
    .bind(bytes.len() as i64)
    .execute(pool)
    .await
    .expect("bx content");
    doc_id
}

pub async fn drain_jobs(pool: &PgPool, runtime: &DocumentRuntime, limit: usize) {
    for _ in 0..limit {
        if !process_next_job(pool, runtime).await.expect("process job") {
            break;
        }
    }
}
