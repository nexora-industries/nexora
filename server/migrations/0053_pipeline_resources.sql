-- 流水线任务可声明 CPU 与内存资源上限，镜像任务会传给容器运行时。
ALTER TABLE pipeline_jobs
  ADD COLUMN IF NOT EXISTS resources jsonb NOT NULL DEFAULT '{}'::jsonb;
