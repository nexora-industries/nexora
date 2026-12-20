-- 模型价格统一以“百万 tokens”计价；既有按千 tokens 记录的单价换算为等价的百万 tokens 单价。
ALTER TABLE model_prices ALTER COLUMN unit SET DEFAULT '百万 tokens';

UPDATE model_prices
SET input_price = CASE WHEN unit = '百万 tokens' THEN input_price ELSE input_price * 1000 END,
    output_price = CASE WHEN unit = '百万 tokens' THEN output_price ELSE output_price * 1000 END,
    unit = '百万 tokens';
