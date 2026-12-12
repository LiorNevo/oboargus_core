-- 0028_load_range_heartbeat.sql
--
-- Long range loads can run for more than the stale cutoff. A heartbeat keeps
-- the maintenance sweep from marking an active group interrupted.

ALTER TABLE load_range_groups
    ADD COLUMN IF NOT EXISTS heartbeat_at TIMESTAMPTZ NOT NULL DEFAULT NOW();
