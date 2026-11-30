-- Migration 0019: Morpheus agent workflow parity.
--
-- Implements specs/038-morpheus-opencode-parity/data-model.md.
-- Additive and idempotent. No existing column is removed or retyped.

CREATE TABLE IF NOT EXISTS morpheus_compactions (
    id                      UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    conversation_id         UUID NOT NULL REFERENCES morpheus_conversations(id) ON DELETE CASCADE,
    turn_id                 UUID NULL REFERENCES morpheus_turns(id) ON DELETE SET NULL,
    client_compaction_id    TEXT NULL,
    trigger                 TEXT NOT NULL,
    status                  TEXT NOT NULL DEFAULT 'queued',
    model                   TEXT NOT NULL,
    summary                 TEXT NULL,
    summary_bytes           INTEGER NOT NULL DEFAULT 0,
    boundary_seq            BIGINT NULL,
    covered_through_seq     BIGINT NULL,
    estimated_tokens_before INTEGER NULL,
    estimated_tokens_after  INTEGER NULL,
    provider_input_tokens   INTEGER NULL,
    provider_output_tokens  INTEGER NULL,
    error_code              TEXT NULL,
    error_message           TEXT NULL,
    started_at              TIMESTAMPTZ NULL,
    completed_at            TIMESTAMPTZ NULL,
    created_at              TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at              TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT morpheus_compactions_trigger
        CHECK (trigger IN ('automatic', 'manual', 'overflow')),
    CONSTRAINT morpheus_compactions_status
        CHECK (status IN ('queued', 'running', 'completed', 'failed', 'cancelled')),
    CONSTRAINT morpheus_compactions_model_non_empty CHECK (model <> ''),
    CONSTRAINT morpheus_compactions_client_id_non_empty
        CHECK (client_compaction_id IS NULL OR client_compaction_id <> ''),
    CONSTRAINT morpheus_compactions_summary_bytes_non_negative
        CHECK (summary_bytes >= 0),
    CONSTRAINT morpheus_compactions_boundary_positive
        CHECK (boundary_seq IS NULL OR boundary_seq > 0),
    CONSTRAINT morpheus_compactions_covered_positive
        CHECK (covered_through_seq IS NULL OR covered_through_seq > 0),
    CONSTRAINT morpheus_compactions_completed_summary
        CHECK (status <> 'completed' OR (summary IS NOT NULL AND summary <> '' AND boundary_seq IS NOT NULL)),
    CONSTRAINT morpheus_compactions_failed_code
        CHECK (status <> 'failed' OR error_code IS NOT NULL)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_compactions_active
    ON morpheus_compactions (conversation_id)
    WHERE status IN ('queued', 'running');
CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_compactions_client
    ON morpheus_compactions (conversation_id, client_compaction_id)
    WHERE client_compaction_id IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_compactions_boundary
    ON morpheus_compactions (conversation_id, boundary_seq)
    WHERE status = 'completed';
CREATE INDEX IF NOT EXISTS idx_morpheus_compactions_conversation_created
    ON morpheus_compactions (conversation_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_morpheus_compactions_conversation_status
    ON morpheus_compactions (conversation_id, status);
CREATE INDEX IF NOT EXISTS idx_morpheus_compactions_turn
    ON morpheus_compactions (turn_id);

CREATE TABLE IF NOT EXISTS morpheus_usage (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    conversation_id     UUID NOT NULL REFERENCES morpheus_conversations(id) ON DELETE CASCADE,
    turn_id             UUID NOT NULL REFERENCES morpheus_turns(id) ON DELETE CASCADE,
    message_id          UUID NOT NULL REFERENCES morpheus_messages(id) ON DELETE CASCADE,
    provider_call_index INTEGER NOT NULL,
    model               TEXT NOT NULL,
    input_tokens        INTEGER NOT NULL DEFAULT 0,
    cached_tokens       INTEGER NOT NULL DEFAULT 0,
    output_tokens       INTEGER NOT NULL DEFAULT 0,
    reasoning_tokens    INTEGER NOT NULL DEFAULT 0,
    total_tokens        INTEGER NOT NULL DEFAULT 0,
    raw                 JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT morpheus_usage_call_positive CHECK (provider_call_index > 0),
    CONSTRAINT morpheus_usage_model_non_empty CHECK (model <> ''),
    CONSTRAINT morpheus_usage_input_non_negative CHECK (input_tokens >= 0),
    CONSTRAINT morpheus_usage_cached_non_negative CHECK (cached_tokens >= 0),
    CONSTRAINT morpheus_usage_output_non_negative CHECK (output_tokens >= 0),
    CONSTRAINT morpheus_usage_reasoning_non_negative CHECK (reasoning_tokens >= 0),
    CONSTRAINT morpheus_usage_total_non_negative CHECK (total_tokens >= 0)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_usage_call
    ON morpheus_usage (turn_id, provider_call_index);
CREATE INDEX IF NOT EXISTS idx_morpheus_usage_conversation_created
    ON morpheus_usage (conversation_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_morpheus_usage_turn_created
    ON morpheus_usage (turn_id, created_at DESC);

CREATE TABLE IF NOT EXISTS morpheus_turn_skills (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    turn_id     UUID NOT NULL REFERENCES morpheus_turns(id) ON DELETE CASCADE,
    skill_name  TEXT NOT NULL,
    description TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    attached    BOOLEAN NOT NULL DEFAULT FALSE,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT morpheus_turn_skills_name_non_empty CHECK (skill_name <> ''),
    CONSTRAINT morpheus_turn_skills_description_non_empty CHECK (description <> ''),
    CONSTRAINT morpheus_turn_skills_fingerprint_non_empty CHECK (fingerprint <> '')
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_turn_skills_name
    ON morpheus_turn_skills (turn_id, skill_name);
CREATE INDEX IF NOT EXISTS idx_morpheus_turn_skills_turn
    ON morpheus_turn_skills (turn_id);

CREATE TABLE IF NOT EXISTS morpheus_skill_loads (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    turn_id             UUID NOT NULL REFERENCES morpheus_turns(id) ON DELETE CASCADE,
    provider_call_id    TEXT NOT NULL,
    skill_name          TEXT NOT NULL,
    fingerprint         TEXT NOT NULL,
    trigger             TEXT NOT NULL,
    status              TEXT NOT NULL DEFAULT 'requested',
    content             TEXT NULL,
    content_bytes       INTEGER NOT NULL DEFAULT 0,
    error_code          TEXT NULL,
    error_message       TEXT NULL,
    requested_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    responded_at        TIMESTAMPTZ NULL,
    completed_at        TIMESTAMPTZ NULL,
    expires_at          TIMESTAMPTZ NOT NULL,
    CONSTRAINT morpheus_skill_loads_trigger
        CHECK (trigger IN ('automatic', 'attached')),
    CONSTRAINT morpheus_skill_loads_status
        CHECK (status IN ('requested', 'loaded', 'failed', 'timed_out', 'unavailable')),
    CONSTRAINT morpheus_skill_loads_name_non_empty CHECK (skill_name <> ''),
    CONSTRAINT morpheus_skill_loads_fingerprint_non_empty CHECK (fingerprint <> ''),
    CONSTRAINT morpheus_skill_loads_content_bytes_non_negative CHECK (content_bytes >= 0),
    CONSTRAINT morpheus_skill_loads_requested_content
        CHECK (status <> 'requested' OR content IS NULL)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_skill_loads_provider
    ON morpheus_skill_loads (turn_id, provider_call_id);
CREATE INDEX IF NOT EXISTS idx_morpheus_skill_loads_turn_status
    ON morpheus_skill_loads (turn_id, status);
CREATE INDEX IF NOT EXISTS idx_morpheus_skill_loads_expiry
    ON morpheus_skill_loads (expires_at)
    WHERE status = 'requested';

ALTER TABLE morpheus_turns DROP CONSTRAINT IF EXISTS morpheus_turns_status;
ALTER TABLE morpheus_turns
    ADD CONSTRAINT morpheus_turns_status CHECK (
        status IN ('queued', 'running', 'awaiting_approval', 'awaiting_observation',
                   'awaiting_action_result', 'awaiting_skill', 'completed', 'stopped', 'failed')
    );

DROP INDEX IF EXISTS uq_morpheus_turns_active_conversation;
CREATE UNIQUE INDEX uq_morpheus_turns_active_conversation
    ON morpheus_turns (conversation_id)
    WHERE status IN ('running', 'awaiting_approval', 'awaiting_observation',
                     'awaiting_action_result', 'awaiting_skill');

ALTER TABLE morpheus_steps DROP CONSTRAINT IF EXISTS morpheus_steps_kind;
ALTER TABLE morpheus_steps
    ADD CONSTRAINT morpheus_steps_kind CHECK (
        kind IN ('reasoning', 'tool', 'ui_action', 'observation', 'answer',
                 'notice', 'surface', 'compaction', 'skill')
    );
