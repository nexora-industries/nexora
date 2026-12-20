-- 降本增效二期：投入预算对照与已验证收益去重。
-- Budgets scope cash spend (exclude imputed labor) unless explicitly included.
CREATE TABLE cost_budgets (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL,
  project_id uuid NOT NULL,
  name text NOT NULL CHECK(char_length(name) BETWEEN 1 AND 120),
  amount numeric(24,6) NOT NULL CHECK(amount > 0),
  currency text NOT NULL CHECK(char_length(currency)=3),
  category text CHECK(category IS NULL OR category IN ('labor','model','compute','storage','network','other')),
  include_labor boolean NOT NULL DEFAULT true,
  period_start date NOT NULL,
  period_end date NOT NULL,
  created_by uuid NOT NULL,
  updated_by uuid,
  created_at timestamptz NOT NULL DEFAULT now(),
  updated_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,id),
  CHECK(period_end >= period_start),
  FOREIGN KEY(tenant_id,project_id) REFERENCES projects(tenant_id,id) ON DELETE CASCADE,
  FOREIGN KEY(tenant_id,created_by) REFERENCES memberships(tenant_id,id),
  FOREIGN KEY(tenant_id,updated_by) REFERENCES memberships(tenant_id,id)
);
CREATE INDEX cost_budgets_project ON cost_budgets(tenant_id,project_id,period_start,period_end);

-- Same actual saving claimed by two improvement suggestions is kept, but
-- the verified total counts the evidence group only once.
ALTER TABLE cost_reviews ADD COLUMN savings_key text NOT NULL DEFAULT '';
CREATE INDEX cost_reviews_savings_group
  ON cost_reviews(tenant_id,project_id,savings_key) WHERE savings_key <> '';

ALTER TABLE cost_budgets ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON cost_budgets USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON cost_budgets TO nexora_app;
