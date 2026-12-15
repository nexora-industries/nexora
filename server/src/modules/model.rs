use serde_json::{Value, json};
use std::env;
use std::time::Duration;

fn credential(reference: &str) -> Result<Option<String>, String> {
    let reference = reference.trim();
    if reference.is_empty() {
        return Ok(None);
    }
    match env::var(reference) {
        Ok(value) if !value.trim().is_empty() => Ok(Some(value)),
        _ => Err(format!("凭据引用 {reference} 未配置为环境变量")),
    }
}

pub(super) async fn test_provider(
    kind: &str,
    base_url: &str,
    credential_ref: &str,
) -> Result<String, String> {
    if kind == "mock" {
        return Ok("模拟供应商连接正常".into());
    }
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("外部服务地址为空".into());
    }
    let credential = credential(credential_ref)?;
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

fn chat_body(
    model: &str,
    prompt: &str,
    input: &str,
    images: &[(String, String)],
    max_tokens: Option<i32>,
) -> Value {
    let content = if images.is_empty() {
        json!(input)
    } else {
        let mut parts = vec![json!({"type":"text","text":input})];
        for (media_type, data) in images {
            parts.push(json!({
                "type":"image_url",
                "image_url":{"url":format!("data:{media_type};base64,{data}")}
            }));
        }
        json!(parts)
    };
    let mut body = json!({
        "model":model,
        "messages":[
            {"role":"system","content":prompt},
            {"role":"user","content":content}
        ]
    });
    if let Some(max_tokens) = max_tokens.filter(|value| *value > 0) {
        body["max_tokens"] = json!(max_tokens);
    }
    body
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn complete_chat(
    kind: &str,
    base_url: &str,
    credential_ref: &str,
    model: &str,
    prompt: &str,
    input: &str,
    images: &[(String, String)],
    max_tokens: Option<i32>,
) -> Result<String, String> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("外部服务地址为空".into());
    }
    let credential = credential(credential_ref)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|_| "无法创建 HTTP 客户端".to_owned())?;
    let url = if kind == "azure" {
        base.to_owned()
    } else {
        format!("{base}/chat/completions")
    };
    let body = chat_body(model, prompt, input, images, max_tokens);
    let mut request = client.post(url).json(&body);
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
        .map_err(|error| format!("模型请求失败：{error}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("模型服务返回 HTTP {}", status.as_u16()));
    }
    let payload: Value = response
        .json()
        .await
        .map_err(|_| "模型响应格式无效".to_owned())?;
    payload
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| "模型响应缺少内容".into())
}

#[cfg(test)]
mod tests {
    use super::chat_body;
    use serde_json::json;

    #[test]
    fn chat_body_adds_vision_parts_when_images_exist() {
        let body = chat_body(
            "vision-model",
            "请描述图片",
            "查看附件",
            &[("image/png".to_owned(), "aW1n".to_owned())],
            Some(64),
        );
        assert_eq!(body["max_tokens"], 64);
        assert_eq!(body["messages"][1]["content"][0]["type"], "text");
        assert_eq!(
            body["messages"][1]["content"][1],
            json!({
                "type":"image_url",
                "image_url":{"url":"data:image/png;base64,aW1n"}
            })
        );
    }
}
