-- 每个仓库可配置的临时制品保留期。

ALTER TABLE repositories ADD COLUMN artifact_retention_days int NOT NULL DEFAULT 30
  CHECK(artifact_retention_days >= 1 AND artifact_retention_days <= 365);
