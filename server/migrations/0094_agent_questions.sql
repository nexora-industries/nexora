-- User questions raised by agent tools. Blocking/non-blocking is runtime behavior;
-- one durable question per tool call makes retries and interrupted Runs idempotent.
CREATE TABLE agent_runtime_questions (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  run_id uuid NOT NULL,
  call_id text NOT NULL,
  question text NOT NULL,
  options jsonb NOT NULL DEFAULT '[]'::jsonb,
  status text NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','answered','cancelled')),
  answer text,
  created_at timestamptz NOT NULL DEFAULT now(),
  answered_at timestamptz,
  UNIQUE(run_id,call_id),
  FOREIGN KEY(tenant_id,run_id) REFERENCES agent_runtime_runs(tenant_id,id) ON DELETE CASCADE
);
CREATE INDEX agent_runtime_questions_run ON agent_runtime_questions(run_id,created_at);

ALTER TABLE agent_runtime_questions ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON agent_runtime_questions
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON agent_runtime_questions TO nexora_app;
