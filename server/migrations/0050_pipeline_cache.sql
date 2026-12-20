-- 流水线任务可声明缓存键与缓存路径；Worker 仅对默认分支任务恢复和保存缓存。
ALTER TABLE pipeline_jobs
  ADD COLUMN IF NOT EXISTS cache jsonb NOT NULL DEFAULT '{}'::jsonb;
