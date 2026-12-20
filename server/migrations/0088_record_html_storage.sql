-- HTML field bodies and their Agent working copies live outside the database.
-- The database stores only immutable version metadata and structured references.
CREATE TABLE record_html_documents (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  field_key text NOT NULL,
  path text NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  UNIQUE(tenant_id,project_id,record_id,field_key),
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE
);

CREATE TABLE record_html_document_versions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  document_id uuid NOT NULL,
  storage_key text NOT NULL UNIQUE,
  sha256 text NOT NULL,
  size bigint NOT NULL CHECK(size >= 0),
  source_run_id uuid,
  created_by uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,document_id) REFERENCES record_html_documents(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX record_html_versions_document ON record_html_document_versions(document_id,created_at DESC,id);

CREATE TABLE record_html_edit_sessions (
  tenant_id uuid NOT NULL,
  session_id uuid NOT NULL,
  project_id uuid NOT NULL,
  record_id uuid NOT NULL,
  field_key text NOT NULL,
  workspace_root_id uuid NOT NULL,
  file_path text NOT NULL,
  base_revision integer NOT NULL CHECK(base_revision > 0),
  last_saved_revision integer NOT NULL CHECK(last_saved_revision > 0),
  last_saved_content_hash text NOT NULL,
  status text NOT NULL DEFAULT 'active' CHECK(status IN ('active','conflict','closed')),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,session_id),
  UNIQUE(tenant_id,project_id,record_id,session_id),
  FOREIGN KEY(tenant_id,session_id) REFERENCES agent_workspace_sessions(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,record_id) REFERENCES records(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,workspace_root_id) REFERENCES workspace_roots(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX record_html_edit_sessions_record ON record_html_edit_sessions(project_id,record_id,field_key,status,created_at DESC);

ALTER TABLE workspace_versions
  ALTER COLUMN content DROP NOT NULL,
  ADD COLUMN storage_key text;
ALTER TABLE workspace_versions DROP CONSTRAINT workspace_versions_check;
ALTER TABLE workspace_versions
  ADD CONSTRAINT workspace_versions_size_check CHECK(
    size >= 0 AND (
      (content IS NOT NULL AND storage_key IS NULL AND size=octet_length(content))
      OR (content IS NULL AND storage_key IS NOT NULL)
    )
  );
CREATE UNIQUE INDEX workspace_versions_storage_key ON workspace_versions(storage_key)
  WHERE storage_key IS NOT NULL;

-- Runtime retries use a new token per attempt. Keep receipts stable across
-- attempts by also scoping them to the Run while retaining legacy token scope.
ALTER TABLE mcp_tool_invocations ADD COLUMN run_id uuid;
CREATE UNIQUE INDEX mcp_tool_invocations_runtime_key
  ON mcp_tool_invocations(tenant_id,run_id,idempotency_key)
  WHERE run_id IS NOT NULL;
ALTER TABLE mcp_tool_invocations
  ADD CONSTRAINT mcp_tool_invocations_run_fk FOREIGN KEY(tenant_id,run_id)
  REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE;

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['record_html_documents','record_html_document_versions','record_html_edit_sessions'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY', t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())', t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON record_html_documents,record_html_document_versions,record_html_edit_sessions TO nexora_app;
