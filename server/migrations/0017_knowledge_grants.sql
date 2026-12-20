-- Tenant knowledge bases remember their creator and can grant per-member access.
ALTER TABLE knowledge_bases
  ADD COLUMN created_by uuid REFERENCES memberships(id) ON DELETE SET NULL;

CREATE TABLE knowledge_base_grants (
  tenant_id uuid NOT NULL,
  knowledge_base_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  access text NOT NULL CHECK(access IN ('view','edit')),
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,knowledge_base_id,membership_id),
  FOREIGN KEY(tenant_id,knowledge_base_id) REFERENCES knowledge_bases(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX knowledge_base_grants_member
  ON knowledge_base_grants(tenant_id,membership_id);

ALTER TABLE knowledge_base_grants ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON knowledge_base_grants
  USING (tenant_id=current_tenant())
  WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON knowledge_base_grants TO nexora_app;
