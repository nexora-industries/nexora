-- Background worker needs the active tenant list; the function only exposes tenant ids.
CREATE FUNCTION worker_tenant_ids() RETURNS SETOF uuid LANGUAGE sql SECURITY DEFINER SET search_path=pg_catalog,public AS $$
  SELECT id FROM tenants WHERE active
$$;
REVOKE ALL ON FUNCTION worker_tenant_ids() FROM PUBLIC;
GRANT EXECUTE ON FUNCTION worker_tenant_ids() TO nexora_app;

CREATE OR REPLACE FUNCTION emit_runner_event() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
  INSERT INTO events(tenant_id,kind,payload)
  VALUES(NEW.tenant_id,'runner',jsonb_build_object(
    'runner_id',NEW.id,'pool_id',NEW.pool_id,'status',NEW.status,
    'last_heartbeat_at',NEW.last_heartbeat_at));
  RETURN NEW;
END $$;

CREATE TRIGGER events_runner_status AFTER UPDATE OF status ON runners
  FOR EACH ROW WHEN (OLD.status IS DISTINCT FROM NEW.status)
  EXECUTE FUNCTION emit_runner_event();
