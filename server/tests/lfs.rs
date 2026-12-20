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

async fn setup() -> (Router, PgPool, std::path::PathBuf, String) {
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
        std::env::temp_dir().join(format!("nexora-lfs-test-{}", Uuid::new_v4().simple()));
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
    (app, owner, git_root, lin)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lfs_push_clone_and_locks() {
    let (app, owner, git_root, lin) = setup().await;
    let work = std::env::temp_dir().join(format!("nexora-lfs-work-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let path = format!("lfs-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "lfs"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let url = auth_url(created["clone_url"].as_str().unwrap(), &token);
    let repo = work.join("repo");
    git_ok(&work, &["clone", &url, repo.to_str().unwrap()]);
    git_ok(&repo, &["lfs", "install", "--local"]);
    git_ok(&repo, &["lfs", "track", "*.bin"]);
    let payload: Vec<u8> = (0..512 * 1024).map(|index| (index % 251) as u8).collect();
    std::fs::write(repo.join("asset.bin"), &payload).unwrap();
    git_ok(&repo, &["add", ".gitattributes", "asset.bin"]);
    git_ok(&repo, &["commit", "-m", "增加 LFS 对象"]);
    git_ok(&repo, &["push", "origin", "HEAD:refs/heads/lfs-test"]);
    // 另一个克隆通过 LFS Batch API 下载并还原对象。
    let clone = work.join("clone");
    git_ok(&work, &["clone", &url, clone.to_str().unwrap()]);
    git_ok(&clone, &["lfs", "install", "--local"]);
    git_ok(&clone, &["checkout", "lfs-test"]);
    let downloaded = std::fs::read(clone.join("asset.bin")).unwrap();
    assert_eq!(downloaded.len(), payload.len(), "LFS 下载内容长度不一致");
    assert!(downloaded == payload, "LFS 下载内容与上传内容不一致");
    // 文件锁：加锁、查询、解锁。
    let locked = run_git(&clone, &["lfs", "lock", "asset.bin"]);
    assert!(
        locked.status.success(),
        "lock failed: {}",
        String::from_utf8_lossy(&locked.stderr)
    );
    let locks = run_git(&clone, &["lfs", "locks"]);
    assert!(
        String::from_utf8_lossy(&locks.stdout).contains("asset.bin"),
        "locks: {}",
        String::from_utf8_lossy(&locks.stdout)
    );
    let unlocked = run_git(&clone, &["lfs", "unlock", "asset.bin"]);
    assert!(
        unlocked.status.success(),
        "unlock failed: {}",
        String::from_utf8_lossy(&unlocked.stderr)
    );
    let locks_after = run_git(&clone, &["lfs", "locks"]);
    assert!(!String::from_utf8_lossy(&locks_after.stdout).contains("asset.bin"));
    // 仓库对象元数据应存在，且仓库摘要中的冲突/权限由同一访问令牌控制。
    let objects: i64 =
        sqlx::query_scalar("SELECT count(*) FROM lfs_objects WHERE repository_id=$1::uuid")
            .bind(&repo_id)
            .fetch_one(&owner)
            .await
            .unwrap_or(-1);
    assert_eq!(objects, 1);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
