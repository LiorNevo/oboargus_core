-- 0034_document_index_pgvector.sql
--
-- Ensure the pgvector extension is installed and upgrade any document index
-- embeddings table created by an earlier deployment that did not have pgvector
-- available (the temporary DOUBLE PRECISION[] fallback) to the canonical
-- vector(1536) column.

CREATE EXTENSION IF NOT EXISTS vector;

DO $migration$
DECLARE
    column_type TEXT;
BEGIN
    SELECT format_type(a.atttypid, a.atttypmod)
      INTO column_type
      FROM pg_attribute a
      JOIN pg_class c ON c.oid = a.attrelid
      JOIN pg_namespace n ON n.oid = c.relnamespace
     WHERE c.relname = 'document_index_embeddings'
       AND a.attname = 'embedding'
       AND a.attnum > 0
       AND NOT a.attisdropped
       AND n.nspname = current_schema();

    IF column_type IS NOT NULL AND column_type <> 'vector(1536)' THEN
        EXECUTE 'ALTER TABLE document_index_embeddings
                 ALTER COLUMN embedding TYPE vector(1536)
                 USING embedding::vector';
    END IF;
END
$migration$;
