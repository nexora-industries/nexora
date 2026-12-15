use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
    routing::post,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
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

fn token(secret: &str, tenant: &str, nonce: &str) -> String {
    let header = base64_json(&json!({"alg":"HS256","typ":"JWT"}));
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let payload = base64_json(&json!({
        "iss":"https://idp.example.test",
        "aud":"nexora",
        "exp":now + 3600,
        "sub":"chen",
        "email":"chen",
        "nonce":nonce,
        "nexora_tenant":tenant
    }));
    let signing = format!("{header}.{payload}");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(signing.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    format!("{signing}.{signature}")
}

#[tokio::test]
async fn oidc_authorization_code_exchange_and_nonce_verification() {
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
    let code = format!("oc{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"OIDC 授权码租户","administrator":{"name":"授权码管理员","username":"chen"}}),
        200,
    )
    .await;

    let secret = "oidc-code-test-secret";
    let issued_token = token(secret, &code, "nonce-1");
    let token_for_server = issued_token.clone();
    let token_app = Router::new().route(
        "/token",
        post(move || {
            let token = token_for_server.clone();
            async move { axum::Json(json!({"id_token":token})) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, token_app).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    unsafe {
        std::env::set_var("NEXORA_OIDC_ISSUER", "https://idp.example.test");
        std::env::set_var("NEXORA_OIDC_AUDIENCE", "nexora");
        std::env::set_var("NEXORA_OIDC_HS256_SECRET", secret);
        std::env::set_var(
            "NEXORA_OIDC_AUTH_ENDPOINT",
            "https://idp.example.test/authorize",
        );
        std::env::set_var(
            "NEXORA_OIDC_TOKEN_ENDPOINT",
            format!("http://{address}/token"),
        );
        std::env::set_var("NEXORA_OIDC_CLIENT_ID", "nexora-web");
        std::env::set_var(
            "NEXORA_OIDC_REDIRECT_URI",
            "http://127.0.0.1:5173/oidc/callback",
        );
    }
    let config = call(&app, "", "GET", "sessions/oidc/config", Value::Null, 200)
        .await
        .1;
    assert_eq!(config["enabled"], true);
    assert_eq!(config["client_id"], "nexora-web");
    assert_eq!(
        config["redirect_uri"],
        "http://127.0.0.1:5173/oidc/callback"
    );

    let (cookie, _) = call(
        &app,
        "",
        "POST",
        "sessions/oidc/callback",
        json!({"code":"code-1","code_verifier":"verifier-1","nonce":"nonce-1"}),
        200,
    )
    .await;
    let me = call(&app, &cookie, "GET", "me", Value::Null, 200).await.1;
    assert_eq!(me["username"], "chen");
    assert_eq!(me["code"], code);
    // The callback verifies the nonce carried in the ID token.
    call(
        &app,
        "",
        "POST",
        "sessions/oidc/callback",
        json!({"code":"code-1","code_verifier":"verifier-1","nonce":"wrong-nonce"}),
        401,
    )
    .await;
}
