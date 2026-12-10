-- 0024_import_file_duplicate_of.sql
--
-- Point a suppressed duplicate upload at the stored upload that blocked it so
-- the review UI can name the blocking import session instead of printing a
-- bare file id in the reason text.

ALTER TABLE import_files
    ADD COLUMN IF NOT EXISTS duplicate_of UUID REFERENCES import_files(id);

CREATE INDEX IF NOT EXISTS idx_import_files_duplicate_of
    ON import_files(duplicate_of);

-- Backfill historical duplicate rows written before the column existed.
UPDATE import_files f
SET duplicate_of = b.id
FROM import_files b
WHERE f.duplicate_of IS NULL
  AND f.reason = 'duplicate of file ' || b.id::text;
