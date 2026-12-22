-- Migration 0030: durable audit of MCP tool invocations (spec 046).
--
-- One row per `tools/call`, inserted as `started` before execution and
-- updated to `success` or `error` after execution. No argument or result
-- payloads are stored. Additive and idempotent.

CREATE TABLE IF NOT EXISTS mcp_tool_invocations (
    id           UUID        PRIMARY KEY DEFAULT gen_random_uuid(),
    actor_id     TEXT        NOT NULL,
    owner_id     TEXT        NOT NULL,
    tool_name    TEXT        NOT NULL,
    outcome      TEXT        NOT NULL DEFAULT 'started',
    error_code   TEXT        NULL,
    duration_ms  BIGINT      NULL,
    invoked_at   TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    completed_at TIMESTAMPTZ NULL,

    CONSTRAINT mcp_tool_invocations_tool_name_non_empty
        CHECK (tool_name <> ''),
    CONSTRAINT mcp_tool_invocations_outcome_valid
        CHECK (outcome IN ('started', 'success', 'error')),
    CONSTRAINT mcp_tool_invocations_duration_non_negative
        CHECK (duration_ms IS NULL OR duration_ms >= 0)
);

CREATE INDEX IF NOT EXISTS idx_mcp_tool_invocations_owner_invoked
    ON mcp_tool_invocations (owner_id, invoked_at DESC);

CREATE INDEX IF NOT EXISTS idx_mcp_tool_invocations_tool_invoked
    ON mcp_tool_invocations (tool_name, invoked_at DESC);
