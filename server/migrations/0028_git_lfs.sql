-- Git LFS 对象元数据与文件锁。对象内容保存在隔离的 LFS 存储目录，
-- 每次访问都按签名凭证、当前租户、仓库角色和凭据状态复验。

CREATE TABLE lfs_objects (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  oid text NOT NULL CHECK(oid ~ '^[0-9a-f]{64}$'),
  size bigint NOT NULL CHECK(size >= 0),
  created_by uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,oid),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id)
);

CREATE TABLE lfs_locks (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  repository_id uuid NOT NULL,
  path text NOT NULL,
  ref_name text NOT NULL DEFAULT '',
  owner_membership_id uuid NOT NULL,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,repository_id,path),
  UNIQUE(tenant_id,id),
  FOREIGN KEY(tenant_id,repository_id) REFERENCES repositories(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,owner_membership_id) REFERENCES memberships(tenant_id,id)
);

CREATE INDEX lfs_objects_repo ON lfs_objects(tenant_id,repository_id);
CREATE INDEX lfs_locks_repo ON lfs_locks(tenant_id,repository_id,created_at);

DO $$ DECLARE t text; BEGIN
  FOREACH t IN ARRAY ARRAY['lfs_objects','lfs_locks'] LOOP
    EXECUTE format('ALTER TABLE %I ENABLE ROW LEVEL SECURITY',t);
    EXECUTE format('CREATE POLICY tenant ON %I USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant())',t);
  END LOOP;
END $$;

GRANT SELECT,INSERT,UPDATE,DELETE ON lfs_objects,lfs_locks TO nexora_app;
