use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::path::Path;
use std::process::{Command, Output};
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

fn run_git(cwd: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "测试作者")
        .env("GIT_AUTHOR_EMAIL", "author@example.test")
        .env("GIT_COMMITTER_NAME", "测试作者")
        .env("GIT_COMMITTER_EMAIL", "author@example.test")
        .output()
        .unwrap()
}

fn git_ok(cwd: &Path, args: &[&str]) -> Output {
    let output = run_git(cwd, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn auth_url(clone_url: &str, token: &str) -> String {
    let rest = clone_url.strip_prefix("http://").unwrap();
    format!("http://token:{token}@{rest}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn import_migrates_git_lfs_objects() {
    if !Command::new("git")
        .args(["lfs", "version"])
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return;
    }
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
        std::env::temp_dir().join(format!("nexora-import-lfs-git-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!(
        "nexora-import-lfs-work-{}",
        Uuid::new_v4().simple()
    ));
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
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let source_path = format!("lfs-source-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let source = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":source_path,"path":source_path,"initialize_readme":true}),
        200,
    )
    .await;
    let source_url = source["clone_url"].as_str().unwrap().to_owned();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"import-lfs-source"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let clone = work.join("source");
    git_ok(
        &work,
        &[
            "clone",
            &auth_url(&source_url, &token),
            clone.to_str().unwrap(),
        ],
    );
    git_ok(&clone, &["lfs", "install", "--local"]);
    git_ok(&clone, &["lfs", "track", "*.bin"]);
    let payload: Vec<u8> = (0..64 * 1024).map(|index| (index % 251) as u8).collect();
    std::fs::write(clone.join("asset.bin"), &payload).unwrap();
    git_ok(&clone, &["add", ".gitattributes", "asset.bin"]);
    git_ok(&clone, &["commit", "-m", "增加 LFS 对象"]);
    git_ok(&clone, &["push", "origin", "HEAD:refs/heads/lfs-feature"]);
    let import_path = format!("lfs-import-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories/imports",
        json!({
            "name":import_path,
            "path":import_path,
            "source_url":source_url,
            "source_token":token,
        }),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    nexora::worker::tick_imports_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let import = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/import"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(import["status"], "completed", "{import}");
    assert_eq!(import["progress"]["lfs_migrated"], true, "{import}");
    assert!(
        import["progress"]["lfs_objects"].as_i64().unwrap_or(0) > 0,
        "{import}"
    );
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM lfs_objects WHERE repository_id=$1::uuid")
            .bind(&repo_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert!(count > 0);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
