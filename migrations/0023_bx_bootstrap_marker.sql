-- 0023_bx_bootstrap_marker.sql
--
-- Explicitly identifies the one-time historical BX Wealth bootstrap dataset.
-- Generic runtime imports never use bx_approved_datasets.

ALTER TABLE bx_approved_datasets
    ADD COLUMN IF NOT EXISTS dataset_kind TEXT NOT NULL DEFAULT 'bootstrap';

DO $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM pg_constraint
        WHERE conname = 'bx_approved_datasets_dataset_kind_check'
    ) THEN
        ALTER TABLE bx_approved_datasets
            ADD CONSTRAINT bx_approved_datasets_dataset_kind_check
            CHECK (dataset_kind = 'bootstrap');
    END IF;
END $$;
