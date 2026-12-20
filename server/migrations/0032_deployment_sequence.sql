-- 部署序号按环境递增，而不是按仓库递增。
ALTER TABLE deployments DROP CONSTRAINT deployments_tenant_id_repository_id_sequence_key;
ALTER TABLE deployments ADD CONSTRAINT deployments_environment_sequence_key
  UNIQUE(tenant_id,environment_id,sequence);
