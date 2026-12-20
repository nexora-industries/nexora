-- 模型价格支持缓存命中的输入单价、适用星期与法定节假日排除；并记录缓存命中的输入 token。
ALTER TABLE model_prices
  ADD COLUMN cache_hit_input_price numeric(18,6) NOT NULL DEFAULT 0 CHECK (cache_hit_input_price >= 0),
  ADD COLUMN weekdays smallint NOT NULL DEFAULT 127 CHECK (weekdays BETWEEN 0 AND 127),
  ADD COLUMN exclude_holidays boolean NOT NULL DEFAULT false;

UPDATE model_prices SET cache_hit_input_price = input_price;

CREATE TABLE price_holidays (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  tenant_id uuid NOT NULL REFERENCES tenants,
  date date NOT NULL,
  name text NOT NULL DEFAULT '',
  created_at timestamptz NOT NULL DEFAULT now(),
  UNIQUE(tenant_id,date)
);

ALTER TABLE price_holidays ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant ON price_holidays
  USING (tenant_id=current_tenant()) WITH CHECK (tenant_id=current_tenant());
GRANT SELECT,INSERT,UPDATE,DELETE ON price_holidays TO nexora_app;

ALTER TABLE usage_entries
  ADD COLUMN cache_hit_input_tokens int NOT NULL DEFAULT 0 CHECK (cache_hit_input_tokens >= 0);
