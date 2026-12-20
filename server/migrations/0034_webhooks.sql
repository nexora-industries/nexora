-- 仓库 Webhook 订阅、签名投递、重试与重放记录。

CREATE TABLE repository_webhooks (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  url text NOT NULL,
  secret_encrypted bytea NOT NULL,
  events text[] NOT NULL DEFAULT '{}',
  active boolean NOT NULL DEFAULT true,
  description text NOT NULL DEFAULT '',
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  deleted_at timestamptz,
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX repository_webhooks_repo ON repository_webhooks(tenant_id,repository_id,created_at);

CREATE TABLE webhook_deliveries (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  webhook_id uuid NOT NULL,
  event_id uuid,
  event_key text NOT NULL,
  event_kind text NOT NULL,
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  status text NOT NULL DEFAULT 'pending'
    CHECK(status IN ('pending','processing','success','failure')),
  attempts int NOT NULL DEFAULT 0,
  max_attempts int NOT NULL DEFAULT 5,
  next_attempt_at timestamptz NOT NULL DEFAULT now(),
  processing_started_at timestamptz,
  last_status_code int,
  last_error text,
  delivered_at timestamptz,
  replay_of uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,webhook_id) REFERENCES repository_webhooks(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,event_id) REFERENCES repository_events(tenant_id,id) ON DELETE SET NULL
);
CREATE INDEX webhook_deliveries_pending ON webhook_deliveries(tenant_id,next_attempt_at)
  WHERE status='pending';
CREATE INDEX webhook_deliveries_webhook ON webhook_deliveries(tenant_id,webhook_id,created_at DESC);
CREATE UNIQUE INDEX webhook_deliveries_original
  ON webhook_deliveries(tenant_id,webhook_id,event_id)
  WHERE replay_of IS NULL AND event_id IS NOT NULL;

CREATE TABLE webhook_delivery_attempts (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  delivery_id uuid NOT NULL,
  attempt int NOT NULL CHECK(attempt > 0),
  status text NOT NULL CHECK(status IN ('success','failure')),
  response_status int,
  error text,
  duration_ms int,
  started_at timestamptz NOT NULL DEFAULT now(),
  finished_at timestamptz,
  UNIQUE(tenant_id,delivery_id,attempt),
  FOREIGN KEY(tenant_id,delivery_id) REFERENCES webhook_deliveries(tenant_id,id) ON DELETE CASCADE
);

CREATE OR REPLACE FUNCTION enqueue_repository_webhooks() RETURNS trigger AS $$
BEGIN
  INSERT INTO webhook_deliveries(tenant_id,repository_id,webhook_id,event_id,event_key,
    event_kind,payload,status,next_attempt_at)
  SELECT NEW.tenant_id,NEW.repository_id,w.id,NEW.id,NEW.event_key,NEW.kind,NEW.payload,
    'pending',now()
  FROM repository_webhooks w
  WHERE w.tenant_id=NEW.tenant_id AND w.repository_id=NEW.repository_id
    AND w.active AND w.deleted_at IS NULL
    AND (cardinality(w.events)=0 OR '*' = ANY(w.events) OR NEW.kind = ANY(w.events));
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER repository_events_webhooks
  AFTER INSERT ON repository_events
  FOR EACH ROW EXECUTE FUNCTION enqueue_repository_webhooks();

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['repository_webhooks','webhook_deliveries','webhook_delivery_attempts'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_webhooks,webhook_deliveries,webhook_delivery_attempts
  TO nexora_app;
