-- Subflow edges start child instances for associated records and wait for them.
CREATE TABLE flow_subflows (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  parent_instance_id uuid NOT NULL,
  parent_node_key text NOT NULL,
  parent_target_node_key text NOT NULL,
  parent_round int NOT NULL,
  child_instance_id uuid NOT NULL,
  status text NOT NULL DEFAULT 'running' CHECK(status IN ('running','completed','cancelled')),
  created_at timestamptz NOT NULL DEFAULT now(),
  completed_at timestamptz,
  UNIQUE(child_instance_id),
  FOREIGN KEY(tenant_id,project_id,parent_instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,child_instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE CASCADE
);
CREATE INDEX flow_subflows_parent ON flow_subflows(parent_instance_id,status);
CREATE INDEX flow_subflows_child ON flow_subflows(child_instance_id);

ALTER TABLE flow_subflows ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON flow_subflows USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON flow_subflows TO nexora_app;
