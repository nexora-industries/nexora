use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use futures_util::StreamExt;
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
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

fn sign(secret: &str, event_id: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(event_id.as_bytes());
    mac.update(b".");
    mac.update(body.as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

async fn send_event(
    app: &Router,
    tenant: &str,
    integration_id: &str,
    event_id: &str,
    signature: &str,
    body: &str,
    status: u16,
) -> Value {
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/integrations/{integration_id}/events"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-tenant", tenant)
        .header("x-event-id", event_id)
        .header("x-signature", signature)
        .body(Body::from(body.to_owned()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "POST event {event_id} {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

#[tokio::test]
async fn integration_events_verify_signature_dedupe_and_stream() {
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
    let code = format!("i{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"集成测试租户","administrator":{"name":"集成管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let secret = "0123456789abcdef-test-secret";
    let created = call(
        &app,
        &admin,
        "POST",
        "integrations",
        json!({"name":"外部支付通知","description":"接收支付完成事件","secret":secret}),
        200,
    )
    .await
    .1;
    let integration_id = created["integration_id"].as_str().unwrap().to_string();
    let integrations = call(&app, &admin, "GET", "integrations", Value::Null, 200)
        .await
        .1;
    assert_eq!(integrations[0]["name"], "外部支付通知");
    assert_eq!(integrations[0]["event_count"], 0);
    assert!(integrations[0].get("secret").is_none());

    let payload = r#"{"type":"customer.paid","amount":100}"#;
    let signature = sign(secret, "evt-1", payload);
    let received = send_event(
        &app,
        &code,
        &integration_id,
        "evt-1",
        &signature,
        payload,
        200,
    )
    .await;
    assert_eq!(received["received"], true);
    assert_eq!(received["duplicate"], false);
    // Delivering the same event id again is deduplicated.
    let duplicate = send_event(
        &app,
        &code,
        &integration_id,
        "evt-1",
        &signature,
        payload,
        200,
    )
    .await;
    assert_eq!(duplicate["duplicate"], true);
    // A tampered signature is rejected and does not create a receipt.
    let bad_signature = "0".repeat(64);
    send_event(
        &app,
        &code,
        &integration_id,
        "evt-2",
        &bad_signature,
        r#"{"type":"forged"}"#,
        401,
    )
    .await;

    let events = call(
        &app,
        &admin,
        "GET",
        &format!("integrations/{integration_id}/events"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["event_id"], "evt-1");
    assert_eq!(
        events[0]["payload"],
        json!({"type":"customer.paid","amount":100})
    );
    let integrations = call(&app, &admin, "GET", "integrations", Value::Null, 200)
        .await
        .1;
    assert_eq!(integrations[0]["event_count"], 1);

    // Resource jobs also feed the event stream through database triggers.
    let pool_created = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"事件资源池","kind":"docker","max_concurrent":1}),
        200,
    )
    .await
    .1;
    let pool_id = pool_created["pool_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{pool_id}/jobs"),
        json!({"kind":"shell","payload":{"cmd":"echo event"}}),
        200,
    )
    .await;

    let integration_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM integration_events WHERE event_id='evt-1'
         AND tenant_id=(SELECT id FROM tenants WHERE code=$1)",
    )
    .bind(&code)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(integration_count, 1);
    let stream_kinds: Vec<String> = sqlx::query_scalar(
        "SELECT kind FROM events WHERE tenant_id=(SELECT id FROM tenants WHERE code=$1) ORDER BY id",
    )
    .bind(&code)
    .fetch_all(&owner)
    .await
    .unwrap();
    assert_eq!(stream_kinds, vec!["integration", "job"]);

    // SSE replays from the requested cursor and returns event ids for resume.
    let request = Request::builder()
        .method("GET")
        .uri("/api/v1/events?after=0")
        .header(header::COOKIE, &admin)
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), 200);
    let mut stream = res.into_body().into_data_stream();
    let chunk = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("SSE should emit the first event")
        .expect("SSE stream should be open")
        .unwrap();
    let text = String::from_utf8_lossy(&chunk);
    assert!(text.contains("event: integration"), "{text}");
    assert!(text.contains("id: "), "{text}");
}
