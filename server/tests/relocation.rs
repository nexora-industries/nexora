use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::process::Command;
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

fn auth_url(clone_url: &str, token: &str) -> String {
    let rest = clone_url.strip_prefix("http://").unwrap();
    format!("http://token:{token}@{rest}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repository_rename_reserves_old_path_and_alias_resolves_clone() {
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
        std::env::temp_dir().join(format!("nexora-reloc-git-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!("nexora-reloc-work-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        format!("http://{addr}/git"),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let server = app.clone();
    tokio::spawn(async move {
        axum::serve(listener, server).await.unwrap();
    });
    let lin = login(&app, "atlas", "lin").await;
    let old_path = format!("rename-old-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let repo = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":old_path,"path":old_path,"initialize_readme":true}),
        200,
    )
    .await;
    let repo_id = repo["repository_id"].as_str().unwrap().to_owned();
    let old_full_name = repo["full_name"].as_str().unwrap().to_owned();
    let old_clone_url = repo["clone_url"].as_str().unwrap().to_owned();
    let (namespace, _) = old_full_name.split_once('/').unwrap();
    let new_path = format!("rename-new-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"rename"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let impact = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/rename-impact?namespace={namespace}&path={new_path}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(impact["path_available"], true);
    assert_eq!(impact["old_full_name"], old_full_name);
    assert_eq!(impact["new_full_name"], format!("{namespace}/{new_path}"));
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}"),
        json!({"path":new_path,"alias_retention_days":30}),
        200,
    )
    .await;
    let renamed = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(renamed["path"], new_path);
    assert!(
        renamed["clone_url"]
            .as_str()
            .unwrap()
            .ends_with(&format!("{new_path}.git"))
    );
    let aliases = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/path-aliases"),
        json!({}),
        200,
    )
    .await;
    let aliases = aliases.as_array().unwrap();
    assert_eq!(aliases.len(), 1);
    assert_eq!(aliases[0]["path"], old_path);
    // 保留期内旧路径不能分配给新仓库。
    call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":old_path,"path":old_path}),
        422,
    )
    .await;
    // 旧克隆地址在保留期内透明解析到新路径。
    let repo_dir = work.join("old-clone");
    let clone = Command::new("git")
        .args([
            "clone",
            &auth_url(&old_clone_url, &token),
            repo_dir.to_str().unwrap(),
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        clone.status.success(),
        "old alias clone failed: {}",
        String::from_utf8_lossy(&clone.stderr)
    );
    // 保留期结束后旧路径可重新使用。
    sqlx::query(
        "UPDATE repository_path_aliases SET expires_at=now()-interval '1 day'
         WHERE repository_id=$1",
    )
    .bind(Uuid::parse_str(&repo_id).unwrap())
    .execute(&owner)
    .await
    .unwrap();
    let reused = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":old_path,"path":old_path}),
        200,
    )
    .await;
    assert!(reused["repository_id"].is_string());
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
