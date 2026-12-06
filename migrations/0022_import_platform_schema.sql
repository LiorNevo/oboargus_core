-- 0022_import_platform_schema.sql
--
-- Shared runtime import platform. BX Wealth is the first adapter; Charles
-- Schwab, TD Bank, W-2, and later sources use the same tables.

CREATE TABLE IF NOT EXISTS import_adapters (
    id              TEXT PRIMARY KEY,
    display_name    TEXT NOT NULL,
    version         TEXT NOT NULL,
    supported_formats JSONB NOT NULL DEFAULT '[]'::jsonb,
    capabilities    JSONB NOT NULL DEFAULT '{}'::jsonb,
    detection_rules JSONB NOT NULL DEFAULT '{}'::jsonb,
    status          TEXT NOT NULL DEFAULT 'active'
                    CHECK (status IN ('active', 'disabled', 'superseded')),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS import_sessions (
    id              UUID PRIMARY KEY,
    owner_id        TEXT NOT NULL,
    adapter_id      TEXT NULL REFERENCES import_adapters(id),
    adapter_version TEXT NULL,
    kind            TEXT NOT NULL CHECK (kind IN ('upload', 'watched_folder')),
    status          TEXT NOT NULL CHECK (status IN (
        'created', 'uploading', 'detecting', 'parsing', 'review',
        'committing', 'complete', 'partial', 'failed', 'discarded'
    )),
    phase           TEXT NOT NULL,
    inputs          JSONB NOT NULL DEFAULT '{}'::jsonb,
    counts          JSONB NOT NULL DEFAULT '{}'::jsonb,
    totals          JSONB NOT NULL DEFAULT '{}'::jsonb,
    error           TEXT NULL,
    started_at      TIMESTAMPTZ NULL,
    ended_at        TIMESTAMPTZ NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_import_sessions_owner_created
    ON import_sessions(owner_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_import_sessions_status
    ON import_sessions(owner_id, status);

CREATE TABLE IF NOT EXISTS import_files (
    id                  UUID PRIMARY KEY,
    session_id          UUID NOT NULL REFERENCES import_sessions(id) ON DELETE CASCADE,
    owner_id            TEXT NOT NULL,
    original_filename   TEXT NOT NULL,
    display_filename    TEXT NOT NULL,
    sha256              TEXT NOT NULL,
    size_bytes          BIGINT NOT NULL CHECK (size_bytes > 0),
    detected_mime_type  TEXT NOT NULL,
    validated_mime_type TEXT NOT NULL,
    storage_key         TEXT NOT NULL,
    detected_adapter_id TEXT NULL,
    detection_confidence NUMERIC(5,4) NULL CHECK (
        detection_confidence IS NULL OR
        (detection_confidence >= 0 AND detection_confidence <= 1)
    ),
    status              TEXT NOT NULL CHECK (status IN (
        'uploaded', 'stored', 'detected', 'parsed', 'unsupported',
        'duplicate', 'failed', 'excluded', 'deleted'
    )),
    reason              TEXT NULL,
    deleted_at          TIMESTAMPTZ NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (session_id, sha256)
);
CREATE INDEX IF NOT EXISTS idx_import_files_owner_sha
    ON import_files(owner_id, sha256);

CREATE TABLE IF NOT EXISTS import_file_contents (
    id                  UUID PRIMARY KEY,
    file_id             UUID NOT NULL UNIQUE REFERENCES import_files(id) ON DELETE CASCADE,
    ciphertext          BYTEA NOT NULL,
    encryption_format   TEXT NOT NULL DEFAULT 'age',
    plaintext_sha256    TEXT NOT NULL,
    size_bytes          BIGINT NOT NULL CHECK (size_bytes > 0),
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS import_documents (
    id                  UUID PRIMARY KEY,
    session_id          UUID NOT NULL REFERENCES import_sessions(id) ON DELETE CASCADE,
    file_id             UUID NOT NULL REFERENCES import_files(id) ON DELETE CASCADE,
    document_family     TEXT NOT NULL,
    document_date       DATE NULL,
    period_start        DATE NULL,
    period_end          DATE NULL,
    tax_year            INTEGER NULL,
    fund_code           TEXT NULL,
    jurisdiction        TEXT NULL,
    extraction_status   TEXT NOT NULL CHECK (extraction_status IN (
        'pending', 'parsed', 'unreadable', 'low_confidence'
    )),
    page_count          INTEGER NULL CHECK (page_count IS NULL OR page_count >= 0),
    status              TEXT NOT NULL CHECK (status IN (
        'staged', 'approved', 'excluded', 'deferred', 'failed'
    )),
    reason              TEXT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_import_documents_session
    ON import_documents(session_id);

CREATE TABLE IF NOT EXISTS import_records (
    id                  UUID PRIMARY KEY,
    session_id          UUID NOT NULL REFERENCES import_sessions(id) ON DELETE CASCADE,
    owner_id            TEXT NOT NULL,
    document_id         UUID NULL REFERENCES import_documents(id) ON DELETE CASCADE,
    record_type         TEXT NOT NULL,
    natural_key         TEXT NOT NULL,
    adapter_id          TEXT NOT NULL,
    adapter_version     TEXT NOT NULL,
    payload             JSONB NOT NULL,
    target_entity_type  TEXT NULL,
    target_entity_id    UUID NULL,
    source_page         INTEGER NULL,
    status              TEXT NOT NULL CHECK (status IN (
        'staged', 'approved', 'excluded', 'deferred', 'committed', 'failed'
    )),
    reason              TEXT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (owner_id, record_type, natural_key)
);
CREATE INDEX IF NOT EXISTS idx_import_records_session_type
    ON import_records(session_id, record_type);
CREATE INDEX IF NOT EXISTS idx_import_records_owner_status
    ON import_records(owner_id, status);

CREATE TABLE IF NOT EXISTS import_exceptions (
    id                  UUID PRIMARY KEY,
    session_id          UUID NOT NULL REFERENCES import_sessions(id) ON DELETE CASCADE,
    file_id             UUID NULL REFERENCES import_files(id) ON DELETE CASCADE,
    document_id         UUID NULL REFERENCES import_documents(id) ON DELETE CASCADE,
    record_id           UUID NULL REFERENCES import_records(id) ON DELETE CASCADE,
    kind                TEXT NOT NULL,
    severity            TEXT NOT NULL CHECK (severity IN ('blocking', 'warning', 'info')),
    message             TEXT NOT NULL,
    details             JSONB NOT NULL DEFAULT '{}'::jsonb,
    status              TEXT NOT NULL DEFAULT 'open'
                        CHECK (status IN ('open', 'resolved', 'overridden', 'dismissed')),
    resolution          TEXT NULL,
    resolved_at         TIMESTAMPTZ NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_import_exceptions_session_status
    ON import_exceptions(session_id, status);

CREATE TABLE IF NOT EXISTS import_mappings (
    id                  UUID PRIMARY KEY,
    session_id          UUID NOT NULL REFERENCES import_sessions(id) ON DELETE CASCADE,
    source_type         TEXT NOT NULL,
    source_key          TEXT NOT NULL,
    target_entity_type  TEXT NOT NULL,
    target_entity_id    UUID NOT NULL,
    confidence          NUMERIC(5,4) NULL CHECK (
        confidence IS NULL OR (confidence >= 0 AND confidence <= 1)
    ),
    confirmed_by        TEXT NULL,
    confirmed_at        TIMESTAMPTZ NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (session_id, source_type, source_key)
);

CREATE TABLE IF NOT EXISTS import_commits (
    id                  UUID PRIMARY KEY,
    session_id          UUID NOT NULL REFERENCES import_sessions(id) ON DELETE CASCADE,
    owner_id            TEXT NOT NULL,
    adapter_id          TEXT NOT NULL,
    adapter_version     TEXT NOT NULL,
    counts              JSONB NOT NULL DEFAULT '{}'::jsonb,
    totals              JSONB NOT NULL DEFAULT '{}'::jsonb,
    exception_count     INTEGER NOT NULL DEFAULT 0,
    status              TEXT NOT NULL CHECK (status IN ('committed', 'failed', 'discarded')),
    error               TEXT NULL,
    committed_at        TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS idx_import_commits_session
    ON import_commits(session_id);
