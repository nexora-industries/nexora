use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
    routing::post,
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

async fn call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
) -> (String, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let token = res
        .headers()
        .get(header::SET_COOKIE)
        .map(|h| h.to_str().unwrap().split(';').next().unwrap().to_owned())
        .unwrap_or_else(|| res.headers()["x-request-id"].to_str().unwrap().to_owned());
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    (token, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn login(app: &Router, tenant: &str, user: &str) -> String {
    call(
        app,
        "",
        "POST",
        "sessions",
        json!({"tenant":tenant,"username":user,"password":"Nexora-demo-42"}),
        200,
    )
    .await
    .0
}

async fn create_agent(app: &Router, cookie: &str, name: &str) -> String {
    call(app, cookie, "POST", "agents", json!({"name":name}), 200).await;
    let agents = call(app, cookie, "GET", "agents", Value::Null, 200).await.1;
    agents
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn agent_test_run_uses_real_provider_and_structured_output() {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let pool = nexora::connect(&url, None).await.unwrap();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("am{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"真实模型测试租户","administrator":{"name":"模型管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(|headers: HeaderMap, body: axum::Json<Value>| async move {
            if headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                != Some("Bearer agent-key")
            {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error":"unauthorized"})),
                );
            }
            if body["model"] != "real-model" {
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error":"model"})),
                );
            }
            (
                StatusCode::OK,
                axum::Json(json!({
                    "choices":[{"message":{"content":"{\"summary\":\"模型结果\"}"}}]
                })),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    unsafe {
        std::env::set_var("NEXORA_TEST_AGENT_KEY", "agent-key");
    }
    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"真实模型供应商","kind":"openai","base_url":format!("http://{address}/v1"),"credential_ref":"NEXORA_TEST_AGENT_KEY"}),
        200,
    )
    .await;
    let provider_id = call(&app, &admin, "GET", "providers", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"真实模型","identifier":"real-model"}),
        200,
    )
    .await;
    let model_id = call(&app, &admin, "GET", "models", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let plain = create_agent(&app, &admin, "真实模型文本助手").await;
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{plain}"),
        json!({"definition":{"model_id":model_id,"prompt":"返回摘要","tools":[],
            "knowledge_base_ids":[],"limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"},"output_schema":null}}),
        200,
    )
    .await;
    let structured = create_agent(&app, &admin, "真实模型结构化助手").await;
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{structured}"),
        json!({"definition":{"model_id":model_id,"prompt":"返回摘要","tools":[],
            "knowledge_base_ids":[],"limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"},
            "output_schema":{"type":"object","properties":{"summary":{"type":"string"}},"required":["summary"],"additionalProperties":false}}}),
        200,
    )
    .await;
    let result = call(
        &app,
        &admin,
        "POST",
        &format!("agents/{plain}/test-runs"),
        json!({"input":"请总结"}),
        200,
    )
    .await
    .1;
    assert_eq!(
        result["run"]["output"]["text"],
        "{\"summary\":\"模型结果\"}"
    );
    assert_eq!(result["run"]["output"]["model"], "真实模型");
    let result = call(
        &app,
        &admin,
        "POST",
        &format!("agents/{structured}/test-runs"),
        json!({"input":"请总结"}),
        200,
    )
    .await
    .1;
    assert_eq!(result["run"]["output"]["structured"]["summary"], "模型结果");
}
