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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repository_template_catalog_manage_and_validation() {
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
        std::env::temp_dir().join(format!("nexora-template-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("template-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let repo = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repo_id = repo["repository_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        "repository-templates",
        json!({"name":"坏引用","repository_id":repo_id,"source_ref":"does-not-exist"}),
        422,
    )
    .await;
    let template_name = format!("模板-{path}");
    let created = call(
        &app,
        &lin,
        "POST",
        "repository-templates",
        json!({
            "name":template_name,
            "description":"带 README 的初始模板",
            "repository_id":repo_id,
            "source_ref":"main",
        }),
        200,
    )
    .await;
    let template_id = created["template_id"].as_str().unwrap().to_owned();
    let templates = call(&app, &lin, "GET", "repository-templates", json!({}), 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == template_id)
        .unwrap();
    assert_eq!(template["name"], template_name);
    assert_eq!(template["active"], true);
    assert!(
        template["source_repository_full_name"]
            .as_str()
            .unwrap()
            .contains(&path)
    );
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repository-templates/{template_id}"),
        json!({"description":"更新说明","active":false}),
        200,
    )
    .await;
    let templates = call(&app, &lin, "GET", "repository-templates", json!({}), 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == template_id)
        .unwrap();
    assert_eq!(template["active"], false);
    assert_eq!(template["description"], "更新说明");
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repository-templates/{template_id}"),
        json!({}),
        200,
    )
    .await;
    let templates = call(&app, &lin, "GET", "repository-templates", json!({}), 200).await;
    assert!(
        !templates
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == template_id)
    );
    let _ = std::fs::remove_dir_all(&git_root);
}
