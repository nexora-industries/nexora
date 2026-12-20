-- 模型价格按日历日期类型选择适用范围，替代原来的“排除法定节假日”开关。
-- 日期类型：1=普通工作日，2=周末，3=法定节假日，4=调休上班日。
ALTER TABLE model_prices
  ADD COLUMN day_types smallint NOT NULL DEFAULT 15 CHECK (day_types BETWEEN 1 AND 15);

UPDATE model_prices
SET day_types = CASE WHEN exclude_holidays THEN 11 ELSE 15 END;

ALTER TABLE model_prices DROP COLUMN exclude_holidays;
