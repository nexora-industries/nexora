use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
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
    let bytes = to_bytes(res.into_body(), 2 * 1024 * 1024).await.unwrap();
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

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await.1
}

#[tokio::test]
async fn template_import_validates_fields_and_prevents_duplicates() {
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
    let code = format!("ti{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"导入测试租户","administrator":{"name":"导入管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let source_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let draft = get(&app, &admin, &format!("templates/{source_id}")).await["draft"].clone();
    let imported = call(
        &app,
        &admin,
        "POST",
        "templates/import",
        json!({"name":"导入的活动模板","description":"从活动筹备复制","draft":draft.clone()}),
        200,
    )
    .await
    .1;
    assert!(imported.get("request_id").is_some());
    let templates = get(&app, &admin, "templates").await;
    let imported_template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "导入的活动模板")
        .expect("imported template should be listed");
    assert_eq!(
        imported_template["view_count"],
        templates
            .as_array()
            .unwrap()
            .iter()
            .find(|template| template["id"] == source_id.as_str())
            .unwrap()["view_count"]
    );

    // Removing a system field from an imported view is rejected.
    let mut invalid = draft.clone();
    invalid["views"][0]["fields"]
        .as_array_mut()
        .unwrap()
        .retain(|field| field["key"] != "title");
    call(
        &app,
        &admin,
        "POST",
        "templates/import",
        json!({"name":"缺少系统字段的模板","draft":invalid}),
        422,
    )
    .await;
    // Duplicate template names are rejected.
    call(
        &app,
        &admin,
        "POST",
        "templates/import",
        json!({"name":"导入的活动模板","draft":draft}),
        409,
    )
    .await;
}
