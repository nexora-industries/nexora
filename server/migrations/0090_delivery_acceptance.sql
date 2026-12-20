-- Append-only project sign-off. The plan remains the source of scope.
CREATE TABLE delivery_acceptances (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  stage_id uuid NOT NULL,
  plan_revision integer NOT NULL,
  version_key text NOT NULL,
  snapshot jsonb NOT NULL,
  voucher text NOT NULL CHECK (char_length(trim(voucher)) BETWEEN 1 AND 500),
  accepted_by uuid NOT NULL,
  accepted_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE (tenant_id,project_id,stage_id,version_key),
  FOREIGN KEY (tenant_id,project_id,stage_id) REFERENCES plan_items(tenant_id,project_id,id),
  FOREIGN KEY (tenant_id,accepted_by) REFERENCES memberships(tenant_id,id)
);
ALTER TABLE delivery_acceptances ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON delivery_acceptances USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT ON delivery_acceptances TO nexora_app;
