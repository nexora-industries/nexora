-- Save-event receipts for idempotent event-triggered flow starts.
CREATE TABLE event_receipts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  source_view text NOT NULL,
  event_id uuid NOT NULL,
  trigger_key text NOT NULL,
  record_id uuid NOT NULL,
  instance_id uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,project_id,trigger_key,event_id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,project_id,instance_id) REFERENCES flow_instances(tenant_id,project_id,id) ON DELETE SET NULL
);
CREATE INDEX event_receipts_record ON event_receipts(tenant_id,project_id,record_id);

ALTER TABLE event_receipts ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON event_receipts USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON event_receipts TO nexora_app;
