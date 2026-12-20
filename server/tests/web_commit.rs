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
async fn web_file_commit_update_delete_empty_init_and_protected_branch() {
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
        std::env::temp_dir().join(format!("nexora-webcommit-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("webcommit-{}", &Uuid::new_v4().simple().to_string()[..8]);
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
        &format!("repositories/{repo_id}/branches"),
        json!({"name":"feature/web","from":"main"}),
        200,
    )
    .await;
    let first = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/file"),
        json!({
            "branch":"feature/web",
            "path":"docs/hello.txt",
            "content":"hello",
            "message":"添加文件",
        }),
        200,
    )
    .await;
    let first_oid = first["commit_oid"].as_str().unwrap().to_owned();
    let file = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/file?ref=feature/web&path=docs/hello.txt"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(file["content"], "hello");
    let second = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/file"),
        json!({
            "branch":"feature/web",
            "path":"docs/hello.txt",
            "content":"aGVsbG8gYmFzZTY0",
            "encoding":"base64",
            "message":"更新文件",
            "expected_oid":first_oid,
        }),
        200,
    )
    .await;
    let second_oid = second["commit_oid"].as_str().unwrap().to_owned();
    let updated = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/file?ref=feature/web&path=docs/hello.txt"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(updated["content"], "hello base64");
    // 过期基准提交冲突。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/file"),
        json!({
            "branch":"feature/web",
            "path":"docs/hello.txt",
            "content":"stale",
            "message":"过期提交",
            "expected_oid":first_oid,
        }),
        409,
    )
    .await;
    // 删除文件。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/file"),
        json!({
            "branch":"feature/web",
            "path":"docs/hello.txt",
            "message":"删除文件",
            "expected_oid":second_oid,
            "delete":true,
        }),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/file?ref=feature/web&path=docs/hello.txt"),
        json!({}),
        422,
    )
    .await;
    // 受保护主分支禁止网页直接提交。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/file"),
        json!({
            "branch":"main",
            "path":"blocked.txt",
            "content":"blocked",
            "message":"直接提交主分支",
        }),
        409,
    )
    .await;
    // 空仓库允许首次在默认分支创建文件，随后受保护规则生效。
    let empty_path = format!("empty-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let empty = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":empty_path,"path":empty_path}),
        200,
    )
    .await;
    let empty_id = empty["repository_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{empty_id}/file"),
        json!({
            "branch":"main",
            "path":"README.md",
            "content":"# 初始化\n",
            "message":"初始化默认分支",
        }),
        200,
    )
    .await;
    let init = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{empty_id}/file?ref=main&path=README.md"),
        json!({}),
        200,
    )
    .await;
    assert!(init["content"].as_str().unwrap().contains("初始化"));
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{empty_id}/file"),
        json!({
            "branch":"main",
            "path":"second.txt",
            "content":"blocked",
            "message":"受保护后再次直接提交",
        }),
        409,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
}
