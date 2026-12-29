-- 0033_document_index.sql
--
-- Derived, owner-scoped document RAG index. All tables are rebuildable from
-- canonical import/BX Wealth documents (specs/050-document-rag-hybrid-search).

CREATE TABLE IF NOT EXISTS document_index_documents (
    id                 UUID PRIMARY KEY,
    owner_id           TEXT NOT NULL,
    content_sha256     TEXT NOT NULL,
    title              TEXT NOT NULL,
    mime_type          TEXT NOT NULL,
    document_family    TEXT NULL,
    fund_code          TEXT NULL,
    document_date      DATE NULL,
    tax_year           INTEGER NULL,
    jurisdiction       TEXT NULL,
    page_count         INTEGER NULL,
    status             TEXT NOT NULL CHECK (status IN (
        'queued', 'processing', 'indexed', 'unreadable', 'failed'
    )),
    error              TEXT NULL,
    extraction_version TEXT NOT NULL,
    embedding_model    TEXT NULL,
    embedding_version  TEXT NULL,
    chunk_count        INTEGER NOT NULL DEFAULT 0 CHECK (chunk_count >= 0),
    indexed_at         TIMESTAMPTZ NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, content_sha256)
);
CREATE INDEX IF NOT EXISTS idx_document_index_documents_owner_status
    ON document_index_documents(owner_id, status);
CREATE INDEX IF NOT EXISTS idx_document_index_documents_owner_family
    ON document_index_documents(owner_id, document_family);
CREATE INDEX IF NOT EXISTS idx_document_index_documents_owner_date
    ON document_index_documents(owner_id, document_date);
CREATE INDEX IF NOT EXISTS idx_document_index_documents_status
    ON document_index_documents(status);

CREATE TABLE IF NOT EXISTS document_index_sources (
    source_kind     TEXT NOT NULL CHECK (source_kind IN ('import_file', 'bx_document')),
    source_id       UUID NOT NULL,
    owner_id        TEXT NOT NULL,
    document_id     UUID NOT NULL REFERENCES document_index_documents(id) ON DELETE CASCADE,
    source_metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    is_primary      BOOLEAN NOT NULL DEFAULT FALSE,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (source_kind, source_id),
    UNIQUE (document_id, source_kind, source_id)
);
CREATE INDEX IF NOT EXISTS idx_document_index_sources_owner
    ON document_index_sources(owner_id);
CREATE INDEX IF NOT EXISTS idx_document_index_sources_document
    ON document_index_sources(document_id);

CREATE TABLE IF NOT EXISTS document_index_sections (
    id                 UUID PRIMARY KEY,
    document_id        UUID NOT NULL REFERENCES document_index_documents(id) ON DELETE CASCADE,
    ordinal            INTEGER NOT NULL,
    section_path       TEXT NOT NULL,
    page_start         INTEGER NULL,
    page_end           INTEGER NULL,
    char_start         INTEGER NULL,
    char_end           INTEGER NULL,
    token_count        INTEGER NOT NULL CHECK (token_count >= 0),
    content_ciphertext BYTEA NOT NULL,
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (document_id, ordinal)
);

CREATE TABLE IF NOT EXISTS document_index_chunks (
    id                 UUID PRIMARY KEY,
    document_id        UUID NOT NULL REFERENCES document_index_documents(id) ON DELETE CASCADE,
    section_id         UUID NOT NULL REFERENCES document_index_sections(id) ON DELETE CASCADE,
    owner_id           TEXT NOT NULL,
    ordinal            INTEGER NOT NULL,
    section_path       TEXT NOT NULL,
    page_start         INTEGER NULL,
    page_end           INTEGER NULL,
    char_start         INTEGER NULL,
    char_end           INTEGER NULL,
    content_ciphertext BYTEA NOT NULL,
    content_sha256     TEXT NOT NULL,
    token_count        INTEGER NOT NULL CHECK (token_count >= 0),
    created_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (document_id, ordinal),
    UNIQUE (document_id, section_id, ordinal)
);
CREATE INDEX IF NOT EXISTS idx_document_index_chunks_owner
    ON document_index_chunks(owner_id);
CREATE INDEX IF NOT EXISTS idx_document_index_chunks_document
    ON document_index_chunks(document_id);
CREATE INDEX IF NOT EXISTS idx_document_index_chunks_section
    ON document_index_chunks(section_id);

-- Use pgvector when the extension is available; otherwise fall back to a
-- float8[] column evaluated in the application for environments without the
-- extension installed. Production deployments are expected to install pgvector.
DO $migration$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_available_extensions WHERE name = 'vector') THEN
        CREATE EXTENSION IF NOT EXISTS vector;
        EXECUTE $ddl$
            CREATE TABLE IF NOT EXISTS document_index_embeddings (
                chunk_id          UUID PRIMARY KEY REFERENCES document_index_chunks(id) ON DELETE CASCADE,
                document_id       UUID NOT NULL REFERENCES document_index_documents(id) ON DELETE CASCADE,
                owner_id          TEXT NOT NULL,
                embedding         vector(1536) NOT NULL,
                embedding_model   TEXT NOT NULL,
                embedding_version TEXT NOT NULL,
                created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )
        $ddl$;
    ELSE
        EXECUTE $ddl$
            CREATE TABLE IF NOT EXISTS document_index_embeddings (
                chunk_id          UUID PRIMARY KEY REFERENCES document_index_chunks(id) ON DELETE CASCADE,
                document_id       UUID NOT NULL REFERENCES document_index_documents(id) ON DELETE CASCADE,
                owner_id          TEXT NOT NULL,
                embedding         DOUBLE PRECISION[] NOT NULL,
                embedding_model   TEXT NOT NULL,
                embedding_version TEXT NOT NULL,
                created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW()
            )
        $ddl$;
    END IF;
END $migration$;
CREATE INDEX IF NOT EXISTS idx_document_index_embeddings_owner
    ON document_index_embeddings(owner_id);
CREATE INDEX IF NOT EXISTS idx_document_index_embeddings_document
    ON document_index_embeddings(document_id);

CREATE TABLE IF NOT EXISTS document_index_postings (
    owner_id   TEXT NOT NULL,
    chunk_id   UUID NOT NULL REFERENCES document_index_chunks(id) ON DELETE CASCADE,
    term_hash  BYTEA NOT NULL,
    tf         INTEGER NOT NULL CHECK (tf > 0),
    PRIMARY KEY (term_hash, chunk_id)
);
CREATE INDEX IF NOT EXISTS idx_document_index_postings_owner_term
    ON document_index_postings(owner_id, term_hash);
CREATE INDEX IF NOT EXISTS idx_document_index_postings_chunk
    ON document_index_postings(chunk_id);

CREATE TABLE IF NOT EXISTS document_index_jobs (
    id            UUID PRIMARY KEY,
    owner_id      TEXT NOT NULL,
    document_id   UUID NULL REFERENCES document_index_documents(id) ON DELETE CASCADE,
    source_kind   TEXT NULL CHECK (source_kind IS NULL OR source_kind IN ('import_file', 'bx_document')),
    source_id     UUID NULL,
    kind          TEXT NOT NULL CHECK (kind IN ('ingest', 'reindex', 'delete_cleanup')),
    status        TEXT NOT NULL CHECK (status IN ('queued', 'running', 'done', 'failed')),
    attempts      INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    max_attempts  INTEGER NOT NULL DEFAULT 3 CHECK (max_attempts > 0),
    lease_until   TIMESTAMPTZ NULL,
    error         TEXT NULL,
    created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_document_index_jobs_claim
    ON document_index_jobs(status, lease_until);
CREATE INDEX IF NOT EXISTS idx_document_index_jobs_owner
    ON document_index_jobs(owner_id, status);
CREATE UNIQUE INDEX IF NOT EXISTS uq_document_index_jobs_active_source
    ON document_index_jobs(kind, source_kind, source_id)
    WHERE status IN ('queued', 'running') AND source_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS uq_document_index_jobs_active_document
    ON document_index_jobs(kind, document_id)
    WHERE status IN ('queued', 'running') AND kind = 'reindex' AND document_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS document_index_runs (
    id                 UUID PRIMARY KEY,
    kind               TEXT NOT NULL CHECK (kind IN ('upgrade_migration', 'manual_reindex')),
    status             TEXT NOT NULL CHECK (status IN ('running', 'completed', 'partial', 'failed')),
    feature_version    TEXT NOT NULL,
    extraction_version TEXT NOT NULL,
    counts             JSONB NOT NULL DEFAULT '{}'::jsonb,
    cursor             JSONB NULL,
    started_at         TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    ended_at           TIMESTAMPTZ NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS uq_document_index_runs_one_running_migration
    ON document_index_runs(kind)
    WHERE status = 'running' AND kind = 'upgrade_migration';

CREATE TABLE IF NOT EXISTS document_index_query_logs (
    id              UUID PRIMARY KEY,
    owner_id        TEXT NOT NULL,
    query_hash      TEXT NOT NULL,
    keyword_ms      INTEGER NULL,
    semantic_ms     INTEGER NULL,
    rerank_ms       INTEGER NULL,
    total_ms        INTEGER NULL,
    keyword_count   INTEGER NOT NULL DEFAULT 0,
    semantic_count  INTEGER NOT NULL DEFAULT 0,
    fused_count     INTEGER NOT NULL DEFAULT 0,
    rerank_count    INTEGER NOT NULL DEFAULT 0,
    degraded        TEXT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_document_index_query_logs_owner
    ON document_index_query_logs(owner_id, created_at DESC);
