-- 流水线任务可声明 JUnit XML 测试报告路径；每次尝试的解析结果存入 attempt.result。
ALTER TABLE pipeline_jobs
  ADD COLUMN IF NOT EXISTS reports jsonb NOT NULL DEFAULT '[]'::jsonb;
