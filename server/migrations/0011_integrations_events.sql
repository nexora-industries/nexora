CREATE TABLE integrations (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  name text NOT NULL,
  description text NOT NULL DEFAULT '',
  project_id uuid,
  secret text NOT NULL,
  active boolean NOT NULL DEFAULT true,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,name),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE SET NULL
);

CREATE TABLE integration_events (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  integration_id uuid NOT NULL,
  event_id text NOT NULL,
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  status text NOT NULL DEFAULT 'received',
  response jsonb,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,integration_id,event_id),
  FOREIGN KEY(tenant_id,integration_id) REFERENCES integrations(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE events (
  id bigserial PRIMARY KEY,
  tenant_id uuid NOT NULL,
  project_id uuid,
  kind text NOT NULL,
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  created_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX events_tenant_id ON events(tenant_id,id);

CREATE OR REPLACE FUNCTION emit_flow_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO events(tenant_id,project_id,kind,payload)
  VALUES(NEW.tenant_id,NEW.project_id,'flow',jsonb_build_object(
    'operation',TG_OP,'instance_id',NEW.id,'flow_key',NEW.flow_key,'flow_name',NEW.flow_name,
    'status',NEW.status,'current_node',NEW.current_node));
  RETURN NEW;
END $$;

CREATE TRIGGER events_flow_insert AFTER INSERT ON flow_instances
  FOR EACH ROW EXECUTE FUNCTION emit_flow_event();
CREATE TRIGGER events_flow_update AFTER UPDATE OF status,current_node ON flow_instances
  FOR EACH ROW EXECUTE FUNCTION emit_flow_event();

CREATE OR REPLACE FUNCTION emit_task_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO events(tenant_id,project_id,kind,payload)
  VALUES(NEW.tenant_id,NEW.project_id,'task',jsonb_build_object(
    'operation',TG_OP,'task_id',NEW.id,'instance_id',NEW.instance_id,'node_key',NEW.node_key,
    'status',NEW.status,'mode',NEW.mode,'assignee_membership_id',NEW.assignee_membership_id,
    'version',NEW.version));
  RETURN NEW;
END $$;

CREATE TRIGGER events_task_insert AFTER INSERT ON tasks
  FOR EACH ROW EXECUTE FUNCTION emit_task_event();
CREATE TRIGGER events_task_update AFTER UPDATE OF status,assignee_membership_id,version ON tasks
  FOR EACH ROW EXECUTE FUNCTION emit_task_event();

CREATE OR REPLACE FUNCTION emit_job_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO events(tenant_id,project_id,kind,payload)
  VALUES(NEW.tenant_id,NEW.project_id,'job',jsonb_build_object(
    'operation',TG_OP,'job_id',NEW.id,'pool_id',NEW.pool_id,'runner_id',NEW.runner_id,
    'status',NEW.status,'attempts',NEW.attempts,'kind',NEW.kind));
  RETURN NEW;
END $$;

CREATE TRIGGER events_job_insert AFTER INSERT ON jobs
  FOR EACH ROW EXECUTE FUNCTION emit_job_event();
CREATE TRIGGER events_job_update AFTER UPDATE OF status,runner_id,attempts ON jobs
  FOR EACH ROW EXECUTE FUNCTION emit_job_event();

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['integrations','integration_events','events'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON integrations,integration_events,events TO nexora_app;
GRANT USAGE,SELECT ON SEQUENCE events_id_seq TO nexora_app;
