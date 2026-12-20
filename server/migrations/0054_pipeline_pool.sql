-- 流水线任务可指定资源池，Worker 领取时按资源池并发上限控制并应用池配额默认值。
ALTER TABLE pipeline_jobs
  ADD COLUMN IF NOT EXISTS pool_id uuid;
ALTER TABLE pipeline_jobs
  ADD CONSTRAINT pipeline_jobs_pool_fk
  FOREIGN KEY(tenant_id,pool_id) REFERENCES resource_pools(tenant_id,id)
  ON DELETE SET NULL (pool_id);
