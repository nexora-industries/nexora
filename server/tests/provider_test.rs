use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
    routing::get,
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

#[tokio::test]
async fn provider_connection_test_checks_http_endpoint_and_credentials() {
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
    let code = format!("pt{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"供应商连接测试租户","administrator":{"name":"供应商管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let mock = Router::new().route(
        "/v1/models",
        get(|headers: HeaderMap| async move {
            if headers
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                == Some("Bearer test-key")
            {
                (StatusCode::OK, axum::Json(json!({"data":[]})))
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error":"unauthorized"})),
                )
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    unsafe {
        std::env::set_var("NEXORA_TEST_PROVIDER_KEY", "test-key");
        std::env::set_var("NEXORA_TEST_PROVIDER_WRONG", "wrong-key");
    }
    for (name, reference) in [
        ("有效连接", "NEXORA_TEST_PROVIDER_KEY"),
        ("错误凭据", "NEXORA_TEST_PROVIDER_WRONG"),
        ("缺失凭据", "NEXORA_TEST_PROVIDER_MISSING"),
    ] {
        call(
            &app,
            &admin,
            "POST",
            "providers",
            json!({"name":name,"kind":"openai","base_url":format!("http://{address}/v1"),"credential_ref":reference}),
            200,
        )
        .await;
    }
    let providers = call(&app, &admin, "GET", "providers", Value::Null, 200)
        .await
        .1;
    let valid = providers
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["name"] == "有效连接")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let wrong = providers
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["name"] == "错误凭据")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let missing = providers
        .as_array()
        .unwrap()
        .iter()
        .find(|provider| provider["name"] == "缺失凭据")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let result = call(
        &app,
        &admin,
        "POST",
        &format!("providers/{valid}/test"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(result["ok"], true);
    assert!(result["message"].as_str().unwrap().contains("连接正常"));
    let result = call(
        &app,
        &admin,
        "POST",
        &format!("providers/{wrong}/test"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(result["ok"], false);
    assert!(result["message"].as_str().unwrap().contains("凭据被拒绝"));
    let result = call(
        &app,
        &admin,
        "POST",
        &format!("providers/{missing}/test"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(result["ok"], false);
    assert!(result["message"].as_str().unwrap().contains("未配置"));
}
