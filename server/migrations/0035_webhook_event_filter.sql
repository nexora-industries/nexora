-- Webhook 配置与手工操作事件不触发订阅，避免自触发噪声。
CREATE OR REPLACE FUNCTION enqueue_repository_webhooks() RETURNS trigger AS $$
BEGIN
  IF NEW.kind LIKE 'webhook.%' THEN
    RETURN NEW;
  END IF;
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
