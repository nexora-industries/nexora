CREATE TABLE backup_runs (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  status text NOT NULL CHECK(status IN ('success','failed')),
  location text NOT NULL DEFAULT '',
  note text NOT NULL DEFAULT '',
  started_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz NOT NULL DEFAULT now(),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now()
);

ALTER TABLE backup_runs ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON backup_runs USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON backup_runs TO nexora_app;
