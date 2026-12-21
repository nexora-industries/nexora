-- 单次业务推理与智能体运行共用模型调用记录（docs/16 第 6.1 节）：
-- 两种来源互斥：智能体 Run 或业务模块对象引用。
ALTER TABLE model_calls ALTER COLUMN run_id DROP NOT NULL;
ALTER TABLE model_calls
  ADD COLUMN source text NOT NULL DEFAULT 'agent' CHECK (source IN ('agent','business')),
  ADD COLUMN business_module text,
  ADD COLUMN business_ref text;
ALTER TABLE model_calls ADD CONSTRAINT model_calls_source_target_check CHECK (
  (source='agent' AND run_id IS NOT NULL)
  OR (source='business' AND run_id IS NULL
      AND business_module IS NOT NULL AND business_ref IS NOT NULL)
);
CREATE INDEX model_calls_business
  ON model_calls(tenant_id,business_module,created_at DESC) WHERE source='business';
