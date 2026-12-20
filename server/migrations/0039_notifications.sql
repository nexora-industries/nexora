-- 仓库订阅与收件箱通知。

CREATE TABLE repository_subscriptions (
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  PRIMARY KEY(tenant_id,repository_id,membership_id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);

CREATE TABLE repository_notifications (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  membership_id uuid NOT NULL,
  kind text NOT NULL,
  title text NOT NULL,
  body text NOT NULL DEFAULT '',
  payload jsonb NOT NULL DEFAULT '{}'::jsonb,
  read_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,membership_id) REFERENCES memberships(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX repository_notifications_member
  ON repository_notifications(tenant_id,membership_id,read_at,created_at DESC);

CREATE OR REPLACE FUNCTION notify_repository_subscribers() RETURNS trigger AS $$
BEGIN
  IF NEW.kind LIKE 'webhook.%' OR NEW.kind LIKE 'security.%' THEN
    RETURN NEW;
  END IF;
  INSERT INTO repository_notifications(tenant_id,repository_id,membership_id,kind,title,body,payload)
  SELECT NEW.tenant_id,NEW.repository_id,s.membership_id,'repository_update',
    '仓库更新：'||NEW.kind,'',NEW.payload
  FROM repository_subscriptions s
  WHERE s.tenant_id=NEW.tenant_id AND s.repository_id=NEW.repository_id
    AND (NEW.actor_membership_id IS NULL OR s.membership_id<>NEW.actor_membership_id);
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER repository_events_notifications
  AFTER INSERT ON repository_events
  FOR EACH ROW EXECUTE FUNCTION notify_repository_subscribers();

CREATE OR REPLACE FUNCTION notify_review_requested() RETURNS trigger AS $$
BEGIN
  INSERT INTO repository_notifications(tenant_id,repository_id,membership_id,kind,title,body,payload)
  SELECT NEW.tenant_id,NEW.repository_id,NEW.membership_id,'review_requested',
    '评审邀请：'||pr.title,'',jsonb_build_object('pull_request_id',pr.id,'number',pr.number)
  FROM pull_requests pr
  WHERE pr.tenant_id=NEW.tenant_id AND pr.id=NEW.pull_request_id
    AND NEW.membership_id<>NEW.requested_by;
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER pull_request_reviewers_notifications
  AFTER INSERT ON pull_request_reviewers
  FOR EACH ROW EXECUTE FUNCTION notify_review_requested();

CREATE OR REPLACE FUNCTION notify_check_failed() RETURNS trigger AS $$
BEGIN
  IF NEW.status='completed' AND NEW.conclusion IN ('failure','timed_out') THEN
    INSERT INTO repository_notifications(tenant_id,repository_id,membership_id,kind,title,body,payload)
    SELECT DISTINCT NEW.tenant_id,NEW.repository_id,pr.author_membership_id,'check_failed',
      '检查失败：'||NEW.name,'',
      jsonb_build_object('check_run_id',NEW.id,'name',NEW.name,'head_oid',NEW.head_oid,
        'conclusion',NEW.conclusion,'pull_request_number',pr.number)
    FROM pull_requests pr
    WHERE pr.tenant_id=NEW.tenant_id AND pr.repository_id=NEW.repository_id
      AND pr.head_oid=NEW.head_oid AND pr.state='open';
  END IF;
  RETURN NEW;
END;
$$ LANGUAGE plpgsql;

CREATE TRIGGER check_runs_notifications
  AFTER INSERT ON check_runs
  FOR EACH ROW EXECUTE FUNCTION notify_check_failed();

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['repository_subscriptions','repository_notifications'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_subscriptions,repository_notifications
  TO nexora_app;
