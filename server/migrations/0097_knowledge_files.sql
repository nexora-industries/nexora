-- Knowledge Markdown bodies live in immutable files. The code migration in
-- knowledge_store.rs backfills every current and historical version, verifies
-- the references, and then drops the legacy inline body columns and chunks.
ALTER TABLE documents
  ADD COLUMN path text,
  ADD COLUMN current_version_id uuid,
  ADD COLUMN sha256 text,
  ADD COLUMN size bigint,
  ADD COLUMN line_count integer;

ALTER TABLE document_versions
  ADD COLUMN storage_key text,
  ADD COLUMN sha256 text,
  ADD COLUMN size bigint,
  ADD COLUMN line_count integer,
  ADD COLUMN source text NOT NULL DEFAULT 'migration',
  ADD COLUMN source_run_id uuid,
  ADD COLUMN created_by uuid,
  ADD COLUMN change_summary text NOT NULL DEFAULT '';

CREATE UNIQUE INDEX document_versions_storage_key
  ON document_versions(storage_key) WHERE storage_key IS NOT NULL;
CREATE UNIQUE INDEX documents_base_path
  ON documents(tenant_id,knowledge_base_id,path) WHERE path IS NOT NULL;
CREATE INDEX document_versions_document
  ON document_versions(tenant_id,document_id,version DESC);
