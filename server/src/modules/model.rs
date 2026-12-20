use std::time::Duration;
use uuid::Uuid;

pub const PRICE_UNIT: &str = "百万 tokens";

pub(super) fn usage_cost(
    input_tokens: i64,
    cache_hit_input_tokens: i64,
    output_tokens: i64,
    input_price: f64,
    cache_hit_input_price: f64,
    output_price: f64,
) -> f64 {
    let cached = cache_hit_input_tokens.clamp(0, input_tokens);
    let uncached = input_tokens - cached;
    (uncached as f64 / 1_000_000.0) * input_price
        + (cached as f64 / 1_000_000.0) * cache_hit_input_price
        + (output_tokens as f64 / 1_000_000.0) * output_price
}

pub(super) async fn current_price(
    conn: &mut sqlx::PgConnection,
    model_id: Uuid,
) -> Result<Option<(f64, f64, f64, String)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT input_price::float8,cache_hit_input_price::float8,output_price::float8,currency
         FROM model_prices
         WHERE model_id=$1 AND effective_from<=now()
           AND (start_time IS NULL
             OR (start_time<=end_time
                 AND (now() AT TIME ZONE 'Asia/Shanghai')::time>=start_time
                 AND (now() AT TIME ZONE 'Asia/Shanghai')::time<end_time)
             OR (start_time>end_time
                 AND ((now() AT TIME ZONE 'Asia/Shanghai')::time>=start_time
                   OR (now() AT TIME ZONE 'Asia/Shanghai')::time<end_time)))
           AND (weekdays::int & (1 << (EXTRACT(ISODOW FROM (now() AT TIME ZONE 'Asia/Shanghai'))::int - 1))) <> 0
           AND (day_types::int & (
             CASE
               WHEN EXISTS(SELECT 1 FROM calendar_days h
                 WHERE h.date=(now() AT TIME ZONE 'Asia/Shanghai')::date
                   AND h.day_type='holiday') THEN 4
               WHEN EXISTS(SELECT 1 FROM calendar_days h
                 WHERE h.date=(now() AT TIME ZONE 'Asia/Shanghai')::date
                   AND h.day_type='workday') THEN 8
               WHEN EXTRACT(ISODOW FROM (now() AT TIME ZONE 'Asia/Shanghai'))::int IN (6,7) THEN 2
               ELSE 1
             END
           )) <> 0
         ORDER BY effective_from DESC,(start_time IS NOT NULL) DESC,created_at DESC
         LIMIT 1",
    )
    .bind(model_id)
    .fetch_optional(conn)
    .await
}

fn credential(api_key: &str) -> Option<String> {
    let api_key = api_key.trim();
    if api_key.is_empty() {
        None
    } else {
        Some(api_key.to_owned())
    }
}

pub(super) async fn test_provider(
    kind: &str,
    base_url: &str,
    api_key: &str,
) -> Result<String, String> {
    if kind == "mock" {
        return Ok("模拟供应商连接正常".into());
    }
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("外部服务地址为空".into());
    }
    let credential = credential(api_key);
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|_| "无法创建 HTTP 客户端".to_owned())?;
    let url = if kind == "azure" {
        base.to_owned()
    } else {
        format!("{base}/models")
    };
    let mut request = client.get(url);
    if let Some(value) = credential {
        request = if kind == "azure" {
            request.header("api-key", value)
        } else {
            request.bearer_auth(value)
        };
    }
    let response = request
        .send()
        .await
        .map_err(|error| format!("连接失败：{error}"))?;
    let status = response.status();
    if status.is_success() {
        Ok(format!("连接正常（HTTP {}）", status.as_u16()))
    } else if status == reqwest::StatusCode::UNAUTHORIZED
        || status == reqwest::StatusCode::FORBIDDEN
    {
        Err(format!("凭据被拒绝（HTTP {}）", status.as_u16()))
    } else {
        Err(format!("服务返回 HTTP {}", status.as_u16()))
    }
}

#[cfg(test)]
mod tests {
    use super::usage_cost;

    #[test]
    fn usage_cost_is_per_million_tokens() {
        assert!((usage_cost(1_000_000, 0, 500_000, 2.0, 0.5, 8.0) - 6.0).abs() < 1e-9);
        assert!((usage_cost(1_000_000, 400_000, 0, 2.0, 0.5, 8.0) - 1.4).abs() < 1e-9);
    }
}
