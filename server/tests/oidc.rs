use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::time::{SystemTime, UNIX_EPOCH};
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

fn base64_json(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(serde_json::to_vec(value).unwrap())
}

fn token(secret: &str, tenant: &str, audience: &str, exp_offset: i64) -> String {
    let header = base64_json(&json!({"alg":"HS256","typ":"JWT"}));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let payload = base64_json(&json!({
        "iss":"https://idp.example.test",
        "aud":audience,
        "exp":now + exp_offset,
        "sub":"chen",
        "email":"chen",
        "nexora_tenant":tenant
    }));
    let signing = format!("{header}.{payload}");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signing.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{signing}.{signature}")
}

#[tokio::test]
async fn oidc_id_token_verification_and_session_exchange() {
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
    let code = format!("oi{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"OIDC 测试租户","administrator":{"name":"OIDC 管理员","username":"chen"}}),
        200,
    )
    .await;
    let secret = "oidc-test-secret";
    unsafe {
        std::env::set_var("NEXORA_OIDC_ISSUER", "https://idp.example.test");
        std::env::set_var("NEXORA_OIDC_AUDIENCE", "nexora");
        std::env::set_var("NEXORA_OIDC_HS256_SECRET", secret);
    }
    let valid = token(secret, &code, "nexora", 3600);
    let (cookie, _) = call(
        &app,
        "",
        "POST",
        "sessions/oidc",
        json!({"id_token":valid}),
        200,
    )
    .await;
    let me = call(&app, &cookie, "GET", "me", Value::Null, 200).await.1;
    assert_eq!(me["username"], "chen");
    assert_eq!(me["code"], code);

    let wrong_audience = token(secret, &code, "other-audience", 3600);
    call(
        &app,
        "",
        "POST",
        "sessions/oidc",
        json!({"id_token":wrong_audience}),
        401,
    )
    .await;
    let expired = token(secret, &code, "nexora", -10);
    call(
        &app,
        "",
        "POST",
        "sessions/oidc",
        json!({"id_token":expired}),
        401,
    )
    .await;
    let wrong_secret = token("another-secret", &code, "nexora", 3600);
    call(
        &app,
        "",
        "POST",
        "sessions/oidc",
        json!({"id_token":wrong_secret}),
        401,
    )
    .await;
}
