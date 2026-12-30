//! Parallel BM25 + semantic retrieval, RRF fusion, reranking, and citations.

use std::collections::HashMap;
use std::time::Instant;

use chrono::{DateTime, NaiveDate, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::documents::bm25::{keyword_candidates, query_hash};
use crate::documents::error::{DocumentIndexError, DocumentIndexResult};
use crate::documents::index::{decrypt_content, vector_literal};
use crate::documents::model::{
    Citation, DocumentRuntime, SOURCE_KIND_BX_DOCUMENT, SOURCE_KIND_IMPORT_FILE, SearchDiagnostics,
    SearchFilters, SearchRequest, SearchResponse, SearchResultItem,
};

/// Internal chunk detail row used to build citations/snippets.
struct ChunkDetail {
    document_id: Uuid,
    section_path: String,
    page_start: Option<i32>,
    page_end: Option<i32>,
    ciphertext: Vec<u8>,
    title: String,
    document_family: Option<String>,
    fund_code: Option<String>,
    document_date: Option<NaiveDate>,
    tax_year: Option<i32>,
    source_kind: Option<String>,
    source_id: Option<Uuid>,
    source_metadata: Option<serde_json::Value>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct SemanticCandidate {
    chunk_id: Uuid,
    score: f64,
}

async fn semantic_candidates(
    pool: &PgPool,
    runtime: &DocumentRuntime,
    owner_ids: &[String],
    query: &str,
    filters: &SearchFilters,
    limit: usize,
) -> DocumentIndexResult<Vec<SemanticCandidate>> {
    let vectors = runtime
        .embedder
        .embed(&runtime.config.embedding_model, &[query.to_string()])
        .await?;
    let Some(vector) = vectors.into_iter().next() else {
        return Err(DocumentIndexError::ProviderBadResponse(
            "embedding provider returned no vector".to_string(),
        ));
    };
    let limit = i64::try_from(limit.max(1)).unwrap_or(50);
    let vector_literal = vector_literal(&vector);
    let rows = sqlx::query_as::<_, SemanticCandidate>(
        r#"
        SELECT
            c.id AS chunk_id,
            (1.0 - (e.embedding <=> $2::vector))::float8 AS score
        FROM document_index_chunks c
        JOIN document_index_documents d ON d.id = c.document_id
        JOIN document_index_embeddings e ON e.chunk_id = c.id
        WHERE c.owner_id = ANY($1::text[])
          AND e.owner_id = ANY($1::text[])
          AND e.embedding_model = $3
          AND ($5::text IS NULL OR d.document_family = $5)
          AND ($6::text IS NULL OR d.fund_code = $6)
          AND ($7::date IS NULL OR d.document_date >= $7)
          AND ($8::date IS NULL OR d.document_date <= $8)
          AND ($9::int IS NULL OR d.tax_year = $9)
          AND ($10::text IS NULL OR EXISTS (
              SELECT 1 FROM document_index_sources s
              WHERE s.document_id = d.id
                AND s.owner_id = c.owner_id
                AND s.source_kind = $10
          ))
        ORDER BY e.embedding <=> $2::vector ASC, c.id
        LIMIT $4
        "#,
    )
    .bind(owner_ids)
    .bind(vector_literal)
    .bind(runtime.config.embedding_model.trim())
    .bind(limit)
    .bind(filters.document_family.as_deref())
    .bind(filters.fund_code.as_deref())
    .bind(filters.date_from)
    .bind(filters.date_to)
    .bind(filters.tax_year)
    .bind(filters.source_kind.as_deref())
    .fetch_all(pool)
    .await?;
    Ok(rows)
}

async fn load_chunk_details(
    pool: &PgPool,
    owner_ids: &[String],
    ids: &[Uuid],
) -> DocumentIndexResult<HashMap<Uuid, ChunkDetail>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        r#"
        SELECT c.id AS chunk_id, c.document_id, c.section_path, c.page_start, c.page_end,
               c.content_ciphertext, d.title, d.document_family, d.fund_code,
               d.document_date, d.tax_year,
               s.source_kind, s.source_id, s.source_metadata
        FROM document_index_chunks c
        JOIN document_index_documents d ON d.id = c.document_id AND d.owner_id = c.owner_id
        LEFT JOIN LATERAL (
            SELECT source_kind, source_id, source_metadata
            FROM document_index_sources
            WHERE document_id = d.id AND owner_id = d.owner_id
            ORDER BY is_primary DESC, created_at ASC LIMIT 1
        ) s ON TRUE
        WHERE c.owner_id = ANY($1::text[]) AND c.id = ANY($2)
        "#,
    )
    .bind(owner_ids)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    let mut map = HashMap::new();
    for row in rows {
        let chunk_id: Uuid = row.get("chunk_id");
        map.insert(
            chunk_id,
            ChunkDetail {
                document_id: row.get("document_id"),
                section_path: row.get("section_path"),
                page_start: row.get("page_start"),
                page_end: row.get("page_end"),
                ciphertext: row.get("content_ciphertext"),
                title: row.get("title"),
                document_family: row.get("document_family"),
                fund_code: row.get("fund_code"),
                document_date: row.get("document_date"),
                tax_year: row.get("tax_year"),
                source_kind: row.get("source_kind"),
                source_id: row.get("source_id"),
                source_metadata: row.get("source_metadata"),
            },
        );
    }
    Ok(map)
}

fn content_url(source_kind: &str, source_id: Uuid, metadata: Option<&serde_json::Value>) -> String {
    if let Some(url) = metadata
        .and_then(|value| value.get("content_url"))
        .and_then(|value| value.as_str())
        .filter(|url| !url.is_empty())
    {
        return url.to_string();
    }
    if source_kind == SOURCE_KIND_BX_DOCUMENT {
        format!("/api/bx-wealth/documents/{source_id}/content")
    } else {
        let session_id = metadata
            .and_then(|value| value.get("session_id"))
            .and_then(|value| value.as_str())
            .unwrap_or_default();
        format!("/api/imports/{session_id}/files/{source_id}/content")
    }
}

fn bounded_snippet(text: &str, max_chars: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        return text.to_string();
    }
    let mut snippet: String = chars.into_iter().take(max_chars).collect();
    snippet.push('…');
    snippet
}

/// Write one retrieval diagnostic row (hashed query only).
pub async fn insert_query_log(
    pool: &PgPool,
    owner_id: &str,
    key: &[u8],
    query: &str,
    diagnostics: &SearchDiagnostics,
) -> DocumentIndexResult<()> {
    let hash = query_hash(key, query)?;
    sqlx::query(
        r#"
        INSERT INTO document_index_query_logs (
            id, owner_id, query_hash, keyword_ms, semantic_ms, rerank_ms,
            total_ms, keyword_count, semantic_count, fused_count, rerank_count,
            degraded
        ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)
        "#,
    )
    .bind(Uuid::new_v4())
    .bind(owner_id)
    .bind(hash)
    .bind(i32::try_from(diagnostics.keyword_ms).unwrap_or(i32::MAX))
    .bind(i32::try_from(diagnostics.semantic_ms).unwrap_or(i32::MAX))
    .bind(i32::try_from(diagnostics.rerank_ms).unwrap_or(i32::MAX))
    .bind(i32::try_from(diagnostics.total_ms).unwrap_or(i32::MAX))
    .bind(i32::try_from(diagnostics.keyword_candidates).unwrap_or(i32::MAX))
    .bind(i32::try_from(diagnostics.semantic_candidates).unwrap_or(i32::MAX))
    .bind(0i32)
    .bind(if diagnostics.reranked { 1i32 } else { 0i32 })
    .bind(diagnostics.degraded.as_deref())
    .execute(pool)
    .await?;
    Ok(())
}

/// Run hybrid retrieval for one owner and return fused, cited passages.
pub async fn search_documents(
    pool: &PgPool,
    runtime: &DocumentRuntime,
    owner_id: &str,
    request: SearchRequest,
) -> DocumentIndexResult<SearchResponse> {
    search_documents_for_owners(pool, runtime, &[owner_id.to_string()], owner_id, request).await
}

/// Run hybrid retrieval across one or more owner scopes (for example the
/// primary owner's actor scope plus the BX Wealth final-data scope).
pub async fn search_documents_for_owners(
    pool: &PgPool,
    runtime: &DocumentRuntime,
    owner_ids: &[String],
    log_owner_id: &str,
    request: SearchRequest,
) -> DocumentIndexResult<SearchResponse> {
    if !runtime.config.is_configured() {
        return Err(DocumentIndexError::NotConfigured(
            "embedding model and storage encryption are required".to_string(),
        ));
    }
    request.validate().map_err(DocumentIndexError::Validation)?;
    let total_start = Instant::now();
    let key = runtime.config.key_material();
    let candidates_limit = runtime.config.search_candidates.max(request.limit);
    let trimmed = request.query.trim().to_string();

    let keyword_future = async {
        let start = Instant::now();
        let result = keyword_candidates(
            pool,
            owner_ids,
            &key,
            &trimmed,
            &request.filters,
            candidates_limit,
        )
        .await;
        (result, start.elapsed().as_millis() as u64)
    };
    let semantic_future = async {
        let start = Instant::now();
        let result = if runtime.config.rerank_model.trim().is_empty()
            && request.filters.document_family.is_some()
        {
            // Keep the semantic branch independent of rerank settings.
            semantic_candidates(
                pool,
                runtime,
                owner_ids,
                &trimmed,
                &request.filters,
                candidates_limit,
            )
            .await
        } else {
            semantic_candidates(
                pool,
                runtime,
                owner_ids,
                &trimmed,
                &request.filters,
                candidates_limit,
            )
            .await
        };
        (result, start.elapsed().as_millis() as u64)
    };
    let ((keyword_result, keyword_ms), (semantic_result, semantic_ms)) =
        tokio::join!(keyword_future, semantic_future);

    let keyword = keyword_result?;
    let mut degraded = None;
    let semantic = match semantic_result {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(%error, "semantic retrieval failed; serving keyword-only results");
            degraded = Some("semantic_unavailable".to_string());
            Vec::new()
        }
    };

    let keyword_count = keyword.len();
    let semantic_count = semantic.len();
    let rrf_k = runtime.config.rrf_k.max(1) as f64;
    let mut fused: HashMap<Uuid, (Option<usize>, Option<usize>, f64)> = HashMap::new();
    for (index, candidate) in keyword.iter().enumerate() {
        let _ = candidate.score;
        let rank = index + 1;
        let entry = fused.entry(candidate.chunk_id).or_insert((None, None, 0.0));
        entry.0 = Some(rank);
        entry.2 += 1.0 / (rrf_k + rank as f64);
    }
    for (index, candidate) in semantic.iter().enumerate() {
        let _ = candidate.score;
        let rank = index + 1;
        let entry = fused.entry(candidate.chunk_id).or_insert((None, None, 0.0));
        entry.1 = Some(rank);
        entry.2 += 1.0 / (rrf_k + rank as f64);
    }
    let mut ordered: Vec<(Uuid, Option<usize>, Option<usize>, f64)> = fused
        .into_iter()
        .map(|(id, (keyword_rank, semantic_rank, score))| (id, keyword_rank, semantic_rank, score))
        .collect();
    ordered.sort_by(|a, b| {
        b.3.partial_cmp(&a.3)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    let rerank_top = runtime.config.rerank_top.max(1).min(ordered.len());
    let need_details = ordered
        .len()
        .min(rerank_top.max(request.limit))
        .max(ordered.len().min(request.limit));
    let detail_ids: Vec<Uuid> = ordered
        .iter()
        .take(need_details)
        .map(|entry| entry.0)
        .collect();
    let details = load_chunk_details(pool, owner_ids, &detail_ids).await?;

    let render = |chunk_id: Uuid,
                  keyword_rank: Option<usize>,
                  semantic_rank: Option<usize>,
                  fused_score: f64,
                  rerank_score: Option<f64>|
     -> Option<SearchResultItem> {
        let detail = details.get(&chunk_id)?;
        let plaintext =
            decrypt_content(&detail.ciphertext, &runtime.config.storage_identity).ok()?;
        let source_kind = detail
            .source_kind
            .clone()
            .unwrap_or_else(|| SOURCE_KIND_IMPORT_FILE.to_string());
        let source_id = detail.source_id?;
        let url = content_url(&source_kind, source_id, detail.source_metadata.as_ref());
        let page = detail.page_start;
        let citation = Citation {
            title: detail.title.clone(),
            page,
            document_family: detail.document_family.clone(),
            fund_code: detail.fund_code.clone(),
            document_date: detail.document_date,
            content_url: url,
            page_url_suffix: page.map(|page| format!("#page={page}")),
        };
        Some(SearchResultItem {
            chunk_id,
            document_id: detail.document_id,
            source_kind,
            source_id,
            title: detail.title.clone(),
            document_family: detail.document_family.clone(),
            fund_code: detail.fund_code.clone(),
            document_date: detail.document_date,
            tax_year: detail.tax_year,
            section_path: detail.section_path.clone(),
            page_start: detail.page_start,
            page_end: detail.page_end,
            snippet: bounded_snippet(&plaintext, 400),
            citation,
            score: rerank_score.unwrap_or(fused_score),
            keyword_rank,
            semantic_rank,
            fused_score,
            rerank_score,
        })
    };

    let mut rerank_ms = 0u64;
    let mut reranked = false;
    let mut _rerank_count = 0usize;
    let mut final_rows: Vec<SearchResultItem> = Vec::new();
    let rerank_enabled = request.rerank
        && !runtime.config.rerank_model.trim().is_empty()
        && runtime.reranker.is_some();
    if rerank_enabled && !ordered.is_empty() {
        let top = &ordered[..rerank_top];
        let passages: Vec<String> = top
            .iter()
            .filter_map(|(id, _, _, _)| {
                details.get(id).and_then(|detail| {
                    decrypt_content(&detail.ciphertext, &runtime.config.storage_identity).ok()
                })
            })
            .collect();
        if passages.len() == top.len() {
            let start = Instant::now();
            if let Some(reranker) = runtime.reranker.as_ref() {
                match reranker
                    .rerank(&runtime.config.rerank_model, &trimmed, &passages)
                    .await
                {
                    Ok(scores) if scores.len() == top.len() => {
                        rerank_ms = start.elapsed().as_millis() as u64;
                        reranked = true;
                        _rerank_count = top.len();
                        let mut reranked_rows: Vec<SearchResultItem> = top
                            .iter()
                            .zip(scores)
                            .filter_map(|((id, kr, sr, fused_score), score)| {
                                render(*id, *kr, *sr, *fused_score, Some(score as f64))
                            })
                            .collect();
                        reranked_rows.sort_by(|a, b| {
                            b.score
                                .partial_cmp(&a.score)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        });
                        final_rows.extend(reranked_rows);
                    }
                    Ok(_) => {
                        degraded = Some("rerank_bad_response".to_string());
                    }
                    Err(error) => {
                        tracing::warn!(%error, "rerank failed; keeping fused order");
                        degraded = Some("rerank_unavailable".to_string());
                    }
                }
            }
        }
    }
    if final_rows.is_empty() {
        final_rows = ordered
            .iter()
            .filter_map(|(id, kr, sr, fused_score)| render(*id, *kr, *sr, *fused_score, None))
            .collect();
    } else if ordered.len() > rerank_top {
        for (id, kr, sr, fused_score) in ordered.iter().skip(rerank_top) {
            if let Some(row) = render(*id, *kr, *sr, *fused_score, None) {
                final_rows.push(row);
            }
        }
    }
    final_rows.truncate(request.limit);
    let total_ms = total_start.elapsed().as_millis() as u64;
    let diagnostics = SearchDiagnostics {
        fusion: "rrf".to_string(),
        rrf_k: runtime.config.rrf_k,
        keyword_ms,
        semantic_ms,
        rerank_ms,
        total_ms,
        keyword_candidates: keyword_count,
        semantic_candidates: semantic_count,
        reranked,
        degraded: degraded.clone(),
    };
    if let Err(error) = insert_query_log(pool, log_owner_id, &key, &trimmed, &diagnostics).await {
        tracing::warn!(%error, "could not persist document query diagnostic");
    }
    Ok(SearchResponse {
        query: request.query,
        results: final_rows,
        diagnostics,
    })
}

/// Build a coverage-independent query log record count helper for tests.
pub async fn query_log_count(pool: &PgPool, owner_id: &str) -> DocumentIndexResult<i64> {
    Ok(sqlx::query_scalar(
        "SELECT COUNT(*)::int8 FROM document_index_query_logs WHERE owner_id = $1",
    )
    .bind(owner_id)
    .fetch_one(pool)
    .await?)
}

/// Timestamp helper retained for diagnostic queries.
pub fn _utc_now() -> DateTime<Utc> {
    Utc::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_urls_and_snippet_bounds_cover_all_shapes() {
        let id = Uuid::new_v4();
        let explicit = serde_json::json!({ "content_url": "/explicit" });
        assert_eq!(content_url("bx_document", id, Some(&explicit)), "/explicit");
        assert_eq!(
            content_url(SOURCE_KIND_BX_DOCUMENT, id, None),
            format!("/api/bx-wealth/documents/{id}/content")
        );
        let metadata = serde_json::json!({ "session_id": "session-1" });
        assert_eq!(
            content_url(SOURCE_KIND_IMPORT_FILE, id, Some(&metadata)),
            format!("/api/imports/session-1/files/{id}/content")
        );
        assert_eq!(bounded_snippet("short", 10), "short");
        assert_eq!(bounded_snippet("abcdef", 3), "abc…");
    }
}
