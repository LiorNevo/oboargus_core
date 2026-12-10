-- 0026_temporal_positions.sql
--
-- Append-only position history for as-of quantity reads. Imported statement
-- snapshots use event_id = NULL and carry a source; event-derived versions
-- reference the causing event.

CREATE TABLE IF NOT EXISTS position_history (
    id            UUID NOT NULL,
    portfolio_id  UUID NOT NULL REFERENCES portfolios(id),
    asset_id      UUID NOT NULL REFERENCES assets(id),
    valid_at      TIMESTAMPTZ NOT NULL,
    known_at      TIMESTAMPTZ NOT NULL,
    quantity      NUMERIC(38,18) NOT NULL CHECK (quantity >= 0),
    source        TEXT NOT NULL CHECK (btrim(source) <> ''),
    event_id      UUID NULL REFERENCES events(id),
    PRIMARY KEY (portfolio_id, asset_id, valid_at, known_at, id)
);

CREATE INDEX IF NOT EXISTS position_history_as_of
    ON position_history (portfolio_id, asset_id, valid_at DESC, known_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS position_history_portfolio
    ON position_history (portfolio_id, valid_at DESC, known_at DESC, id DESC);

-- Imported snapshots are idempotent per source and instant.
CREATE UNIQUE INDEX IF NOT EXISTS position_history_snapshot_identity
    ON position_history (portfolio_id, asset_id, valid_at, known_at, source)
    WHERE event_id IS NULL;
