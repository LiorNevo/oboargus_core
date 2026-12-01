-- Secret runtime inputs are kept apart from ordinary run inputs.
--
-- Ordinary inputs are safe to project through the run API, logs, and audit
-- views. Secret inputs are merged only into the in-memory execution context;
-- they are never part of `automation_runs.inputs`.

ALTER TABLE automation_runs
    ADD COLUMN IF NOT EXISTS secret_inputs JSONB NOT NULL DEFAULT '{}'::jsonb;
