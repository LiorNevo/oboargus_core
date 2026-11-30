-- Migration 0018: Morpheus interactive answer surfaces.
--
-- Implements specs/037-morpheus-ui-surfaces/data-model.md.
-- Additive and idempotent. No existing column is removed or retyped.

ALTER TABLE morpheus_messages
    ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'text';
ALTER TABLE morpheus_messages
    ADD COLUMN IF NOT EXISTS metadata JSONB NOT NULL DEFAULT '{}'::jsonb;

ALTER TABLE morpheus_messages DROP CONSTRAINT IF EXISTS morpheus_messages_kind;
ALTER TABLE morpheus_messages
    ADD CONSTRAINT morpheus_messages_kind CHECK (kind IN ('text', 'surface_action'));

CREATE TABLE IF NOT EXISTS morpheus_surfaces (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    conversation_id     UUID NOT NULL REFERENCES morpheus_conversations(id) ON DELETE CASCADE,
    message_id          UUID NOT NULL REFERENCES morpheus_messages(id) ON DELETE CASCADE,
    turn_id             UUID NOT NULL REFERENCES morpheus_turns(id) ON DELETE CASCADE,
    updated_by_turn_id  UUID NULL REFERENCES morpheus_turns(id) ON DELETE SET NULL,
    catalog_version     TEXT NOT NULL,
    catalog_fingerprint TEXT NOT NULL,
    title               TEXT NOT NULL,
    position            INTEGER NOT NULL DEFAULT 0,
    provider_key        TEXT NULL,
    status              TEXT NOT NULL DEFAULT 'complete',
    current_revision    INTEGER NOT NULL DEFAULT 1,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    withdrawn_at        TIMESTAMPTZ NULL,
    CONSTRAINT morpheus_surfaces_title_length CHECK (char_length(title) BETWEEN 1 AND 120),
    CONSTRAINT morpheus_surfaces_catalog_non_empty CHECK (catalog_version <> '' AND catalog_fingerprint <> ''),
    CONSTRAINT morpheus_surfaces_position_non_negative CHECK (position >= 0),
    CONSTRAINT morpheus_surfaces_key_length CHECK (provider_key IS NULL OR char_length(provider_key) BETWEEN 1 AND 40),
    CONSTRAINT morpheus_surfaces_status CHECK (status IN ('streaming', 'complete', 'withdrawn', 'failed')),
    CONSTRAINT morpheus_surfaces_revision_positive CHECK (current_revision > 0)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_surfaces_message_position
    ON morpheus_surfaces (message_id, position);
CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_surfaces_turn_key
    ON morpheus_surfaces (turn_id, provider_key)
    WHERE provider_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_morpheus_surfaces_conversation
    ON morpheus_surfaces (conversation_id, created_at);
CREATE INDEX IF NOT EXISTS idx_morpheus_surfaces_turn_position
    ON morpheus_surfaces (turn_id, position);
CREATE INDEX IF NOT EXISTS idx_morpheus_surfaces_message_position
    ON morpheus_surfaces (message_id, position);

CREATE TABLE IF NOT EXISTS morpheus_surface_revisions (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    surface_id          UUID NOT NULL REFERENCES morpheus_surfaces(id) ON DELETE CASCADE,
    revision            INTEGER NOT NULL,
    components          JSONB NOT NULL,
    data                JSONB NOT NULL DEFAULT '{}'::jsonb,
    component_count     INTEGER NOT NULL,
    data_bytes          INTEGER NOT NULL DEFAULT 0,
    created_by_turn_id  UUID NULL REFERENCES morpheus_turns(id) ON DELETE SET NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT morpheus_surface_revisions_revision_positive CHECK (revision > 0),
    CONSTRAINT morpheus_surface_revisions_component_count_positive CHECK (component_count > 0),
    CONSTRAINT morpheus_surface_revisions_data_bytes_non_negative CHECK (data_bytes >= 0)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_surface_revisions_revision
    ON morpheus_surface_revisions (surface_id, revision);
CREATE INDEX IF NOT EXISTS idx_morpheus_surface_revisions_latest
    ON morpheus_surface_revisions (surface_id, revision DESC);

CREATE TABLE IF NOT EXISTS morpheus_surface_actions (
    id                  UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    surface_id          UUID NOT NULL REFERENCES morpheus_surfaces(id) ON DELETE CASCADE,
    surface_revision    INTEGER NOT NULL,
    conversation_id     UUID NOT NULL REFERENCES morpheus_conversations(id) ON DELETE CASCADE,
    message_id          UUID NOT NULL REFERENCES morpheus_messages(id) ON DELETE CASCADE,
    turn_id             UUID NULL REFERENCES morpheus_turns(id) ON DELETE SET NULL,
    component_id        TEXT NOT NULL,
    action_name         TEXT NOT NULL,
    mode                TEXT NOT NULL DEFAULT 'action',
    values              JSONB NOT NULL DEFAULT '{}'::jsonb,
    values_summary      TEXT NOT NULL DEFAULT '',
    status              TEXT NOT NULL DEFAULT 'accepted',
    error_code          TEXT NULL,
    error_message       TEXT NULL,
    client_action_id    TEXT NOT NULL,
    created_at          TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at        TIMESTAMPTZ NULL,
    CONSTRAINT morpheus_surface_actions_revision_positive CHECK (surface_revision > 0),
    CONSTRAINT morpheus_surface_actions_component_non_empty CHECK (component_id <> ''),
    CONSTRAINT morpheus_surface_actions_name_non_empty CHECK (action_name <> ''),
    CONSTRAINT morpheus_surface_actions_mode CHECK (mode IN ('action', 'continue')),
    CONSTRAINT morpheus_surface_actions_status CHECK (
        status IN ('accepted', 'completed', 'rejected', 'stale', 'failed')
    ),
    CONSTRAINT morpheus_surface_actions_summary_length CHECK (char_length(values_summary) <= 500),
    CONSTRAINT morpheus_surface_actions_client_id_non_empty CHECK (client_action_id <> '')
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_surface_actions_client
    ON morpheus_surface_actions (conversation_id, client_action_id);
CREATE UNIQUE INDEX IF NOT EXISTS uq_morpheus_surface_actions_message
    ON morpheus_surface_actions (message_id);
CREATE INDEX IF NOT EXISTS idx_morpheus_surface_actions_surface
    ON morpheus_surface_actions (surface_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_morpheus_surface_actions_turn
    ON morpheus_surface_actions (turn_id);
CREATE INDEX IF NOT EXISTS idx_morpheus_surface_actions_conversation
    ON morpheus_surface_actions (conversation_id, created_at);

ALTER TABLE morpheus_tool_calls
    ADD COLUMN IF NOT EXISTS kind TEXT NOT NULL DEFAULT 'workspace';
ALTER TABLE morpheus_tool_calls
    ADD COLUMN IF NOT EXISTS surface_id UUID NULL REFERENCES morpheus_surfaces(id) ON DELETE SET NULL;

ALTER TABLE morpheus_tool_calls DROP CONSTRAINT IF EXISTS morpheus_tool_calls_kind;
ALTER TABLE morpheus_tool_calls
    ADD CONSTRAINT morpheus_tool_calls_kind CHECK (
        kind IN ('workspace', 'surface_render', 'surface_describe', 'surface_remove')
    );

ALTER TABLE morpheus_steps DROP CONSTRAINT IF EXISTS morpheus_steps_kind;
ALTER TABLE morpheus_steps
    ADD CONSTRAINT morpheus_steps_kind CHECK (
        kind IN ('reasoning', 'tool', 'ui_action', 'observation', 'answer', 'notice', 'surface')
    );
