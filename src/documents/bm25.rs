//! BM25 term normalization, keyed term hashing, and PostgreSQL scoring.

use std::collections::HashMap;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use sqlx::PgPool;
use uuid::Uuid;

use crate::documents::error::{DocumentIndexError, DocumentIndexResult};
use crate::documents::model::SearchFilters;

type HmacSha256 = Hmac<Sha256>;

/// Tokenize text for BM25: lowercase alphanumeric words, preserving decimal
/// points and removing thousands separators inside numbers.
pub fn tokenize(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut index = 0usize;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_alphanumeric() || ch == '_' {
            for lower in ch.to_lowercase() {
                current.push(lower);
            }
            index += 1;
        } else if ch == '.'
            && !current.is_empty()
            && chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_digit())
        {
            current.push('.');
            index += 1;
        } else if ch == ','
            && !current.is_empty()
            && current
                .chars()
                .last()
                .is_some_and(|prev| prev.is_ascii_digit())
            && chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_digit())
        {
            // Skip numeric thousands separators: "$1,234.56" -> "1234.56".
            index += 1;
        } else {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            index += 1;
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

/// Compute HMAC-SHA256 for a normalized term.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> DocumentIndexResult<Vec<u8>> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|error| DocumentIndexError::Encryption(error.to_string()))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}

/// Stable keyed hash of one normalized term.
pub fn term_hash(key: &[u8], term: &str) -> DocumentIndexResult<Vec<u8>> {
    hmac_sha256(key, term.as_bytes())
}

/// Deduplicated keyed hashes for a query.
pub fn query_term_hashes(key: &[u8], query: &str) -> DocumentIndexResult<Vec<Vec<u8>>> {
    let mut seen = std::collections::HashSet::new();
    let mut hashes = Vec::new();
    for token in tokenize(query) {
        if seen.insert(token.clone()) {
            hashes.push(term_hash(key, &token)?);
        }
    }
    Ok(hashes)
}

/// Terms with frequencies for a chunk, including its heading lineage prefix.
pub fn postings_for_text(
    key: &[u8],
    section_path: &str,
    text: &str,
) -> DocumentIndexResult<Vec<(Vec<u8>, i32)>> {
    let tokens = tokenize(&format!("{section_path} {text}"));
    let mut counts: HashMap<Vec<u8>, i32> = HashMap::new();
    for token in tokens {
        let hash = term_hash(key, &token)?;
        *counts.entry(hash).or_insert(0) += 1;
    }
    let mut postings: Vec<(Vec<u8>, i32)> = counts.into_iter().collect();
    postings.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(postings)
}

/// Hashed query for query-log storage.
pub fn query_hash(key: &[u8], query: &str) -> DocumentIndexResult<String> {
    Ok(hex::encode(hmac_sha256(key, query.trim().as_bytes())?))
}

/// One keyword retrieval candidate.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KeywordCandidate {
    /// Chunk id.
    pub chunk_id: Uuid,
    /// BM25 score.
    pub score: f64,
}

/// Run owner/filter-scoped BM25 scoring in PostgreSQL.
pub async fn keyword_candidates(
    pool: &PgPool,
    owner_ids: &[String],
    key: &[u8],
    query: &str,
    filters: &SearchFilters,
    limit: usize,
) -> DocumentIndexResult<Vec<KeywordCandidate>> {
    let hashes = query_term_hashes(key, query)?;
    if hashes.is_empty() {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(limit.max(1)).unwrap_or(50);
    let rows = sqlx::query_as::<_, KeywordCandidate>(
        r#"
        WITH corpus AS (
            SELECT
                GREATEST(COUNT(*), 1)::float8 AS n,
                GREATEST(COALESCE(AVG(token_count), 1.0), 1.0)::float8 AS avgdl
            FROM document_index_chunks
            WHERE owner_id = ANY($1::text[])
        )
        SELECT
            c.id AS chunk_id,
            COALESCE(SUM(
                LN(
                    GREATEST(
                        (SELECT n FROM corpus) -
                        (SELECT COUNT(*) FROM document_index_postings p2
                         WHERE p2.owner_id = ANY($1::text[]) AND p2.term_hash = p.term_hash) + 0.5,
                        0.0
                    ) /
                    ((SELECT COUNT(*) FROM document_index_postings p2
                      WHERE p2.owner_id = ANY($1::text[]) AND p2.term_hash = p.term_hash) + 0.5)
                    + 1.0
                )
                * (p.tf::float8 * 2.2) /
                  (p.tf::float8 + 1.2 * (0.25 + 0.75 * c.token_count::float8 / (SELECT avgdl FROM corpus)))
            ), 0.0)::float8 AS score
        FROM document_index_chunks c
        JOIN document_index_documents d ON d.id = c.document_id
        JOIN document_index_postings p ON p.chunk_id = c.id AND p.owner_id = c.owner_id
        WHERE c.owner_id = ANY($1::text[])
          AND p.term_hash = ANY($2::bytea[])
          AND ($4::text IS NULL OR d.document_family = $4)
          AND ($5::text IS NULL OR d.fund_code = $5)
          AND ($6::date IS NULL OR d.document_date >= $6)
          AND ($7::date IS NULL OR d.document_date <= $7)
          AND ($8::int IS NULL OR d.tax_year = $8)
          AND ($9::text IS NULL OR EXISTS (
              SELECT 1 FROM document_index_sources s
              WHERE s.document_id = d.id
                AND s.owner_id = c.owner_id
                AND s.source_kind = $9
          ))
        GROUP BY c.id
        ORDER BY score DESC, c.id
        LIMIT $3
        "#,
    )
    .bind(owner_ids)
    .bind(&hashes)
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
