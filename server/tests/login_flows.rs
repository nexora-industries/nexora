use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

async fn send(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, Option<String>, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let status = res.status().as_u16();
    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap().to_owned());
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 4).await.unwrap();
    (
        status,
        cookie,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn login(app: &Router, body: Value) -> (u16, Option<String>, Value) {
    send(app, "", "POST", "sessions", body).await
}

async fn get(app: &Router, cookie: &str, path: &str) -> (u16, Value) {
    let (status, _, body) = send(app, cookie, "GET", path, Value::Null).await;
    (status, body)
}

#[tokio::test]
async fn login_without_tenant_and_globally_unique_username() {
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

    // 只填账号和密码即可登录；账号大小写不影响认证。
    let (status, cookie, _) = login(
        &app,
        json!({"username": "zhou", "password": "Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 200);
    let (_, me) = get(&app, cookie.as_deref().unwrap(), "me").await;
    assert_eq!(me["username"], "zhou");
    assert_eq!(me["code"], "pine");
    let (status, _, _) = login(
        &app,
        json!({"username": "ZHOU", "password": "Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 200);

    let (status, _, _) = login(
        &app,
        json!({"username": "zhou", "password": "wrong-password"}),
    )
    .await;
    assert_eq!(status, 401);
    let (status, _, _) = login(
        &app,
        json!({"username": "nobody-here", "password": "Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 401);

    // 同一账号关联多个租户时，密码校验通过后再选择要进入的租户。
    let (status, cookie, body) = login(
        &app,
        json!({"username": "chen", "password": "Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "tenant_required");
    assert!(cookie.is_none());
    let codes: Vec<&str> = body["tenants"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tenant| tenant["code"].as_str())
        .collect();
    assert!(
        codes.contains(&"atlas") && codes.contains(&"pine"),
        "{codes:?}"
    );
    assert!(codes.len() >= 2);
    let (status, pine, _) = login(
        &app,
        json!({"username": "chen", "password": "Nexora-demo-42", "tenant": "pine"}),
    )
    .await;
    assert_eq!(status, 200);
    let (_, pine_me) = get(&app, pine.as_deref().unwrap(), "me").await;
    assert_eq!(pine_me["code"], "pine");
    let (status, atlas, _) = login(
        &app,
        json!({"username": "chen", "password": "Nexora-demo-42", "tenant": "atlas"}),
    )
    .await;
    assert_eq!(status, 200);
    let (_, atlas_me) = get(&app, atlas.as_deref().unwrap(), "me").await;
    assert_eq!(atlas_me["code"], "atlas");
    assert_ne!(atlas_me["membership_id"], pine_me["membership_id"]);

    let (_, lin, _) = login(
        &app,
        json!({"username": "lin", "password": "Nexora-demo-42"}),
    )
    .await;
    let lin = lin.unwrap();
    let suffix = Uuid::new_v4().simple().to_string();
    let username = format!("g{}", &suffix[..16]);
    let code = format!("t{}", &suffix[16..24]);

    let (status, _, body) = send(
        &app,
        &lin,
        "POST",
        "users",
        json!({"username": username, "name": "全局账号", "password": "Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 200, "{body}");

    let (status, new_cookie, _) = login(
        &app,
        json!({"username": username, "password": "Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 200);
    let (_, me) = get(&app, new_cookie.as_deref().unwrap(), "me").await;
    assert_eq!(me["username"], username);
    assert_eq!(me["code"], "atlas");

    // 在其他租户新建同名账号也必须被拒绝，大小写变体同样视为重名。
    for duplicate in [username.clone(), username.to_uppercase()] {
        let (status, _, body) = send(
            &app,
            &lin,
            "POST",
            "tenants",
            json!({
                "code": code,
                "name": "重名租户",
                "administrator": {
                    "username": duplicate,
                    "name": "重名管理员",
                    "password": "Nexora-demo-42"
                }
            }),
        )
        .await;
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["code"], "username_taken");
    }

    // 关联已有账号（同一全局账号加入另一个租户）仍然可行。
    let (status, _, body) = send(
        &app,
        &lin,
        "POST",
        "tenants",
        json!({
            "code": code,
            "name": "关联租户",
            "administrator": {"username": username, "name": "关联管理员"}
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, _, body) = login(
        &app,
        json!({"username": username, "password": "Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["code"], "tenant_required");
    assert!(
        body["tenants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tenant| tenant["code"] == code)
    );
    let (status, selected, _) = login(
        &app,
        json!({"username": username, "password": "Nexora-demo-42", "tenant": code}),
    )
    .await;
    assert_eq!(status, 200);
    let (_, me) = get(&app, selected.as_deref().unwrap(), "me").await;
    assert_eq!(me["code"], code);
    assert_eq!(me["admin"], true);
}
