-- 0031_unified_portfolio_tree.sql
--
-- Unified owner-scoped portfolio tree metadata, import destination and
-- shared-interest source pointers, and optional document/tax portfolio links.
-- Additive and idempotent; existing portfolio ids and history are preserved.

CREATE TABLE IF NOT EXISTS portfolio_tree_nodes (
    portfolio_id   UUID PRIMARY KEY REFERENCES portfolios(id) ON DELETE CASCADE,
    owner_id       TEXT NOT NULL,
    node_kind      TEXT NOT NULL CHECK (node_kind IN ('root', 'starter', 'portfolio')),
    root_key       TEXT NULL CHECK (root_key IN ('nevo_family', 'ariela', 'nadav')),
    starter_key    TEXT NULL,
    sort_order     INTEGER NOT NULL DEFAULT 0,
    is_system      BOOLEAN NOT NULL DEFAULT FALSE,
    inception_date DATE NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CHECK ((node_kind = 'root') = (root_key IS NOT NULL)),
    CHECK ((node_kind = 'starter') = (starter_key IS NOT NULL)),
    CHECK (root_key IS NULL OR starter_key IS NULL)
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_portfolio_tree_root_key
    ON portfolio_tree_nodes (owner_id, root_key)
    WHERE root_key IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS uq_portfolio_tree_starter_key
    ON portfolio_tree_nodes (owner_id, starter_key)
    WHERE starter_key IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_portfolio_tree_owner
    ON portfolio_tree_nodes (owner_id, node_kind, sort_order);

CREATE UNIQUE INDEX IF NOT EXISTS uq_portfolios_parent_name
    ON portfolios (parent_id, lower(name))
    WHERE parent_id IS NOT NULL;

ALTER TABLE import_sessions
    ADD COLUMN IF NOT EXISTS destination_portfolio_id UUID NULL
    REFERENCES portfolios(id);
CREATE INDEX IF NOT EXISTS idx_import_sessions_destination
    ON import_sessions (destination_portfolio_id);

ALTER TABLE allocation_holdings
    ADD COLUMN IF NOT EXISTS source_portfolio_id UUID NULL
    REFERENCES portfolios(id);
CREATE INDEX IF NOT EXISTS idx_allocation_holdings_source
    ON allocation_holdings (owner_id, source_portfolio_id);

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'allocation_source_not_recipient'
    ) THEN
        ALTER TABLE allocation_holdings
            ADD CONSTRAINT allocation_source_not_recipient
            CHECK (source_portfolio_id IS NULL OR source_portfolio_id <> portfolio_id);
    END IF;
END $$;

ALTER TABLE import_documents
    ADD COLUMN IF NOT EXISTS portfolio_id UUID NULL
    REFERENCES portfolios(id);

ALTER TABLE bx_documents
    ADD COLUMN IF NOT EXISTS portfolio_id UUID NULL
    REFERENCES portfolios(id);

ALTER TABLE bx_tax_records
    ADD COLUMN IF NOT EXISTS portfolio_id UUID NULL
    REFERENCES portfolios(id);
