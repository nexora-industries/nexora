-- Fork 上游关系与最近同步提交。

ALTER TABLE repositories
  ADD COLUMN fork_source_repository_id uuid,
  ADD COLUMN fork_source_commit_oid text,
  ADD COLUMN fork_synced_at timestamptz,
  ADD CONSTRAINT repositories_fork_source_fk
    FOREIGN KEY(tenant_id,fork_source_repository_id)
    REFERENCES repositories(tenant_id,id)
    ON DELETE SET NULL (fork_source_repository_id);

CREATE INDEX repositories_fork_source
  ON repositories(tenant_id,fork_source_repository_id)
  WHERE fork_source_repository_id IS NOT NULL;
