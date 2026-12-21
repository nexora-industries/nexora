//! 单次业务推理的统一模型网关（docs/16 第 2.3、6.1 节）。
//!
//! 业务代码只给出业务来源与输入；模型调用记录、用量与费用统一写入
//! `model_calls`（source='business' + 业务模块/对象引用）。没有自主工具循环的
//! 固定推理直接走这里，不创建 Agent Run，也不进入智能体运行列表。

use super::*;
use serde_json::json;
use std::time::Duration as StdDuration;

pub(crate) struct BusinessCall<'a> {
    pub module: &'a str,
    pub reference: &'a str,
    pub model_id: Uuid,
    pub system_prompt: &'a str,
    pub user_prompt: &'a str,
    /// mock 供应商的确定性返回；真实供应商忽略。
    pub mock_reply: Option<Value>,
    pub timeout_secs: u64,
}

pub(crate) struct BusinessInference {
    pub content: Value,
}

impl BusinessInference {
    pub fn json(&self) -> Option<Value> {
        match &self.content {
            Value::Object(_) | Value::Array(_) => Some(self.content.clone()),
            Value::String(text) => {
                let stripped = text
                    .trim()
                    .trim_start_matches("```json")
                    .trim_start_matches("```")
                    .trim_end_matches("```")
                    .trim();
                serde_json::from_str(stripped).ok()
            }
            _ => None,
        }
    }
}

fn estimate_tokens(text: &str) -> i64 {
    (text.chars().count() / 4 + 1) as i64
}

/// 执行一次固定业务推理。模型或供应商停用时返回 `Ok(None)`，调用方走规则回退；
/// 无论成功失败，`model_calls` 都会留下这条业务来源的调用记录。
pub(crate) async fn infer_business_model(
    tx: &mut Tx,
    call: BusinessCall<'_>,
) -> Result<Option<BusinessInference>> {
    let provider: Option<(String, String, String, String, bool)> = sqlx::query_as(
        "SELECT p.kind,p.base_url,p.api_key,m.identifier,(m.active AND p.active)
         FROM models m JOIN providers p ON p.id=m.provider_id WHERE m.id=$1",
    )
    .bind(call.model_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((kind, base_url, api_key, identifier, active)) = provider else {
        return Ok(None);
    };
    let call_id = Uuid::new_v4();
    let client_request_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO model_calls(id,tenant_id,run_id,step_no,client_request_id,status,
           source,business_module,business_ref)
         VALUES($1,current_tenant(),NULL,0,$2,'running','business',$3,$4)",
    )
    .bind(call_id)
    .bind(client_request_id)
    .bind(call.module)
    .bind(call.reference)
    .execute(&mut **tx)
    .await?;
    if !active {
        sqlx::query(
            "UPDATE model_calls SET status='failed',error_code='model_unavailable',
               error_message='模型或供应商已停用',finished_at=now() WHERE id=$1",
        )
        .bind(call_id)
        .execute(&mut **tx)
        .await?;
        return Ok(None);
    }
    let (content, usage, error): (Option<Value>, Value, Option<(String, String)>) = if kind
        == "mock"
    {
        let content = call.mock_reply.clone().unwrap_or_else(|| json!({}));
        let text = content.to_string();
        let input = estimate_tokens(call.system_prompt) + estimate_tokens(call.user_prompt);
        let output = estimate_tokens(&text);
        (
            Some(content),
            json!({
                "input_tokens": input,
                "cache_hit_input_tokens": 0,
                "output_tokens": output,
                "usage_source": "estimated"
            }),
            None,
        )
    } else {
        let base = base_url.trim().trim_end_matches('/');
        if base.is_empty() || !(base.starts_with("https://") || base.starts_with("http://")) {
            (
                None,
                json!({}),
                Some(("invalid_provider".into(), "供应商地址无效".into())),
            )
        } else {
            let url = if kind == "azure" {
                base.to_owned()
            } else {
                format!("{base}/chat/completions")
            };
            let client = match reqwest::Client::builder()
                .timeout(StdDuration::from_secs(call.timeout_secs.clamp(1, 60)))
                .build()
            {
                Ok(client) => client,
                Err(_) => {
                    return Ok(None);
                }
            };
            let mut request = client.post(url).json(&json!({
                "model":identifier,"temperature":0,
                "messages":[
                    {"role":"system","content":call.system_prompt},
                    {"role":"user","content":call.user_prompt}
                ]
            }));
            if !api_key.trim().is_empty() {
                request = if kind == "azure" {
                    request.header("api-key", api_key)
                } else {
                    request.bearer_auth(api_key)
                };
            }
            match request.send().await {
                Ok(response) if response.status().is_success() => {
                    match response.json::<Value>().await {
                        Ok(body) => {
                            let content = body
                                .get("choices")
                                .and_then(Value::as_array)
                                .and_then(|items| items.first())
                                .and_then(|item| item.get("message"))
                                .and_then(|message| message.get("content"))
                                .cloned();
                            let usage = body.get("usage").cloned().unwrap_or(Value::Null);
                            let input = usage
                                .get("prompt_tokens")
                                .and_then(Value::as_i64)
                                .or_else(|| usage.get("input_tokens").and_then(Value::as_i64));
                            let output = usage
                                .get("completion_tokens")
                                .and_then(Value::as_i64)
                                .or_else(|| usage.get("output_tokens").and_then(Value::as_i64));
                            let cached = usage
                                .get("prompt_tokens_details")
                                .and_then(|detail| detail.get("cached_tokens"))
                                .and_then(Value::as_i64)
                                .or_else(|| {
                                    usage.get("cache_hit_input_tokens").and_then(Value::as_i64)
                                })
                                .unwrap_or(0);
                            let input_tokens = input.unwrap_or_else(|| {
                                estimate_tokens(call.system_prompt)
                                    + estimate_tokens(call.user_prompt)
                            });
                            let output_tokens = output.unwrap_or(0);
                            match content {
                                Some(content) => (
                                    Some(content),
                                    json!({
                                        "input_tokens": input_tokens,
                                        "cache_hit_input_tokens": cached,
                                        "output_tokens": output_tokens,
                                        "usage_source": if usage.is_object() {"actual"} else {"estimated"}
                                    }),
                                    None,
                                ),
                                None => (
                                    None,
                                    json!({}),
                                    Some(("empty_response".into(), "模型响应缺少内容".into())),
                                ),
                            }
                        }
                        Err(error) => (
                            None,
                            json!({}),
                            Some(("invalid_response".into(), error.to_string())),
                        ),
                    }
                }
                Ok(response) => (
                    None,
                    json!({}),
                    Some((
                        "provider_error".into(),
                        format!("供应商响应状态 {}", response.status().as_u16()),
                    )),
                ),
                Err(error) => (
                    None,
                    json!({}),
                    Some(("provider_error".into(), error.to_string())),
                ),
            }
        }
    };
    if let Some((code, message)) = &error {
        sqlx::query(
            "UPDATE model_calls SET status='failed',error_code=$2,error_message=$3,
               finished_at=now() WHERE id=$1",
        )
        .bind(call_id)
        .bind(code)
        .bind(message.chars().take(500).collect::<String>())
        .execute(&mut **tx)
        .await?;
        return Ok(None);
    }
    let Some(content) = content else {
        return Ok(None);
    };
    let input_tokens = usage
        .get("input_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let cached_tokens = usage
        .get("cache_hit_input_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output_tokens = usage
        .get("output_tokens")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let price = super::model::current_price(&mut *tx, call.model_id)
        .await
        .unwrap_or_default();
    let (cost, currency) = match price {
        Some((input_price, cache_price, output_price, currency)) => (
            super::model::usage_cost(
                input_tokens,
                cached_tokens,
                output_tokens,
                input_price,
                cache_price,
                output_price,
            ),
            currency,
        ),
        None => (0.0, "CNY".to_owned()),
    };
    sqlx::query(
        "UPDATE model_calls SET status='completed',response=$2,usage=$3,cost=$4,
           currency=$5,finished_at=now() WHERE id=$1",
    )
    .bind(call_id)
    .bind(&content)
    .bind(&usage)
    .bind(cost)
    .bind(&currency)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO usage_entries(tenant_id,project_id,agent_run_id,model_id,
           input_tokens,cache_hit_input_tokens,output_tokens,cost,currency,receipt_key)
         VALUES(current_tenant(),NULL,NULL,$1,$2,$3,$4,$5::numeric,$6,$7)
         ON CONFLICT DO NOTHING",
    )
    .bind(call.model_id)
    .bind(input_tokens as i32)
    .bind(cached_tokens as i32)
    .bind(output_tokens as i32)
    .bind(format!("{cost:.6}"))
    .bind(&currency)
    .bind(format!("business:{call_id}"))
    .execute(&mut **tx)
    .await?;
    Ok(Some(BusinessInference { content }))
}
