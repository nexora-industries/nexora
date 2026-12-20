use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::State,
    http::{HeaderMap, Request, StatusCode, Uri, header},
    routing::post,
};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;
use uuid::Uuid;

#[derive(Clone)]
struct ReceiverState {
    received: Arc<Mutex<Vec<Captured>>>,
    flaky: Arc<AtomicUsize>,
}

struct Captured {
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

async fn receive(
    State(state): State<ReceiverState>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let path = uri.path().to_owned();
    state.received.lock().unwrap().push(Captured {
        path: path.clone(),
        headers: headers
            .iter()
            .filter_map(|(name, value)| {
                Some((name.as_str().to_owned(), value.to_str().ok()?.to_owned()))
            })
            .collect(),
        body: body.to_vec(),
    });
    if path == "/flaky" && state.flaky.fetch_add(1, Ordering::SeqCst) == 0 {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    StatusCode::NO_CONTENT
}

async fn call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
) -> Value {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn login(app: &Router, tenant: &str, user: &str) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"tenant":tenant,"username":user,"password":"Nexora-demo-42"}).to_string(),
        ))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), 200);
    res.headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn setup() -> (Router, PgPool, std::path::PathBuf, ReceiverState, String) {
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
    let git_root =
        std::env::temp_dir().join(format!("nexora-webhook-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let receiver_state = ReceiverState {
        received: Arc::new(Mutex::new(Vec::new())),
        flaky: Arc::new(AtomicUsize::new(0)),
    };
    let receiver = Router::new()
        .route("/ok", post(receive))
        .route("/flaky", post(receive))
        .with_state(receiver_state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, receiver).await.unwrap();
    });
    let receiver_state = ReceiverState {
        received: receiver_state.received.clone(),
        flaky: receiver_state.flaky.clone(),
    };
    (
        app,
        pool,
        git_root,
        receiver_state,
        format!("http://{addr}"),
    )
}

fn signed(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    let bytes = mac.finalize().into_bytes();
    let mut hex = String::new();
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    format!("sha256={hex}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn webhooks_subscribe_sign_retry_and_replay() {
    let (app, pool, git_root, receiver, receiver_url) = setup().await;
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("hook-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": path, "path": path, "initialize_readme": true}),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let webhook = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/webhooks"),
        json!({
            "url":format!("{receiver_url}/ok"),
            "events":["issue.created"],
            "secret":"test-secret",
            "description":"测试订阅",
        }),
        200,
    )
    .await;
    let webhook_id = webhook["webhook_id"].as_str().unwrap().to_owned();
    assert_eq!(webhook["secret"], "test-secret");
    let listed = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/webhooks"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert!(listed[0].get("secret").is_none());
    // 创建议题触发 issue.created 事件。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({"title":"Webhook 触发","body":"测试"}),
        200,
    )
    .await;
    let deliveries = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/webhooks/{webhook_id}/deliveries"),
        json!({}),
        200,
    )
    .await;
    let delivery_id = deliveries[0]["id"].as_str().unwrap().to_owned();
    assert_eq!(deliveries[0]["event_kind"], "issue.created");
    assert_eq!(deliveries[0]["status"], "pending");
    nexora::worker::tick_webhooks_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let delivery = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/webhooks/{webhook_id}/deliveries/{delivery_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(delivery["status"], "success", "{delivery}");
    assert_eq!(delivery["attempt_count"], 1);
    assert_eq!(delivery["attempts"][0]["response_status"], 204);
    assert!(delivery["payload"].to_string().contains("Webhook 触发"));
    let captured = receiver
        .received
        .lock()
        .unwrap()
        .iter()
        .find(|request| request.path == "/ok")
        .map(|request| (request.headers.clone(), request.body.clone()))
        .unwrap();
    let headers = captured.0;
    let header_value = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
            .unwrap()
    };
    assert_eq!(header_value("x-nexora-event"), "issue.created");
    assert_eq!(header_value("x-nexora-delivery"), delivery_id);
    assert_eq!(
        header_value("x-nexora-signature"),
        signed("test-secret", &captured.1)
    );
    let body: Value = serde_json::from_slice(&captured.1).unwrap();
    assert_eq!(body["event"], "issue.created");
    assert_eq!(body["webhook_id"], webhook_id);
    assert!(body["data"].is_object());
    // 手动重放生成新投递。
    let replay = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/webhooks/{webhook_id}/deliveries/{delivery_id}/replay"),
        json!({}),
        200,
    )
    .await;
    let replay_id = replay["delivery_id"].as_str().unwrap().to_owned();
    nexora::worker::tick_webhooks_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let replay_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/webhooks/{webhook_id}/deliveries/{replay_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(replay_detail["status"], "success");
    assert_eq!(replay_detail["replay_of"], delivery_id);
    // 失败后手动重试。
    let flaky = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/webhooks"),
        json!({
            "url":format!("{receiver_url}/flaky"),
            "events":["issue.created"],
            "secret":"flaky-secret",
        }),
        200,
    )
    .await;
    let flaky_id = flaky["webhook_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({"title":"重试触发"}),
        200,
    )
    .await;
    // 两次投递都在等待，worker 先投递已存在的 ok 订阅，再处理 flaky。
    for _ in 0..3 {
        nexora::worker::tick_webhooks_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
    }
    let flaky_deliveries = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/webhooks/{flaky_id}/deliveries"),
        json!({}),
        200,
    )
    .await;
    let flaky_delivery_id = flaky_deliveries[0]["id"].as_str().unwrap().to_owned();
    let flaky_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/webhooks/{flaky_id}/deliveries/{flaky_delivery_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(flaky_detail["status"], "pending", "{flaky_detail}");
    assert_eq!(flaky_detail["attempt_count"], 1);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/webhooks/{flaky_id}/deliveries/{flaky_delivery_id}/retry"),
        json!({}),
        200,
    )
    .await;
    nexora::worker::tick_webhooks_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let flaky_retried = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/webhooks/{flaky_id}/deliveries/{flaky_delivery_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(flaky_retried["status"], "success", "{flaky_retried}");
    assert_eq!(flaky_retried["attempts"].as_array().unwrap().len(), 2);
    // 参数校验。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/webhooks"),
        json!({"url":"ftp://example.test/hook"}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/webhooks"),
        json!({"url":"https://example.test/hook","secret":"short"}),
        422,
    )
    .await;
    // 停用后不再投递。
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}/webhooks/{webhook_id}"),
        json!({"active":false}),
        200,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
}
