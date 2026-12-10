-- 0027_bx_temporal_projection.sql
--
-- BX valuation history is projected into the temporal model. BX tables remain
-- current projections and document provenance; temporal facts/positions hold
-- the append-only history.

ALTER TABLE bx_wealth_portfolios
    ADD COLUMN IF NOT EXISTS inception_date DATE NULL;

ALTER TABLE bx_bx_equity_snapshots
    ADD COLUMN IF NOT EXISTS knowledge_at TIMESTAMPTZ NULL;

UPDATE bx_bx_equity_snapshots s
SET knowledge_at = d.approved_at
FROM bx_approved_datasets d
WHERE s.dataset_id = d.id AND s.knowledge_at IS NULL;

ALTER TABLE bx_bx_equity_snapshots
    ALTER COLUMN knowledge_at SET NOT NULL;

CREATE TABLE IF NOT EXISTS temporal_backfills (
    name         TEXT PRIMARY KEY,
    completed_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
