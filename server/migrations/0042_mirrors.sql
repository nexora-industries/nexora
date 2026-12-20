-- 仓库镜像配置与拉取镜像本地只读标记。

ALTER TABLE repositories ADD COLUMN mirror_read_only boolean NOT NULL DEFAULT false;

CREATE TABLE repository_mirrors (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  direction text NOT NULL CHECK(direction IN ('pull','push')),
  url text NOT NULL,
  token_encrypted bytea,
  branches text[] NOT NULL DEFAULT '{}',
  include_tags boolean NOT NULL DEFAULT true,
  interval_seconds int NOT NULL DEFAULT 300 CHECK(interval_seconds >= 0 AND interval_seconds <= 604800),
  enabled boolean NOT NULL DEFAULT true,
  status text NOT NULL DEFAULT 'idle'
    CHECK(status IN ('idle','syncing','error','paused')),
  last_error text NOT NULL DEFAULT '',
  last_sync_at timestamptz,
  next_sync_at timestamptz NOT NULL DEFAULT now(),
  last_oid text,
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX repository_mirrors_repo ON repository_mirrors(tenant_id,repository_id,created_at);
CREATE INDEX repository_mirrors_due ON repository_mirrors(tenant_id,next_sync_at)
  WHERE enabled AND status IN ('idle','error');

DO $$ BEGIN
  ALTER TABLE repository_mirrors ENABLE ROW LEVEL SECURITY;
  CREATE POLICY tenant ON repository_mirrors
    USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON repository_mirrors TO nexora_app;
