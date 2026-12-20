-- 模型价格支持自定义每日分时时段，按北京时间匹配；时间为空表示全天。
ALTER TABLE model_prices ADD COLUMN start_time time;
ALTER TABLE model_prices ADD COLUMN end_time time;
ALTER TABLE model_prices ADD CONSTRAINT model_price_time_window
  CHECK ((start_time IS NULL) = (end_time IS NULL));
ALTER TABLE model_prices ADD CONSTRAINT model_price_time_window_distinct
  CHECK (start_time IS NULL OR start_time <> end_time);
