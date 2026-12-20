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

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let output = run_git(cwd, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn auth_url(clone_url: &str, token: &str) -> String {
    let rest = clone_url.strip_prefix("http://").unwrap();
    format!("http://token:{token}@{rest}")
}

async fn setup() -> (Router, PgPool, std::path::PathBuf, std::path::PathBuf) {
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
        std::env::temp_dir().join(format!("nexora-fork-git-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!("nexora-fork-work-{}", Uuid::new_v4().simple()));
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
    (app, pool, work, git_root)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fork_sync_visibility_access_and_cross_repository_pull() {
    let (app, _pool, work, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let chen = login(&app, "atlas", "chen").await;
    let path = format!("forktest-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({
            "name": path,
            "path": path,
            "visibility": "tenant",
            "initialize_readme": true,
        }),
        200,
    )
    .await;
    let source_id = created["repository_id"].as_str().unwrap().to_owned();
    let source_url = created["clone_url"].as_str().unwrap().to_owned();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "fork-test"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let source_repo = work.join("source");
    git_ok(
        &work,
        &[
            "clone",
            &auth_url(&source_url, &token),
            source_repo.to_str().unwrap(),
        ],
    );
    // 建立派生仓库。
    let fork_path = format!("{path}-fork");
    let fork = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/forks"),
        json!({
            "name":fork_path,
            "path":fork_path,
            "visibility":"tenant",
        }),
        200,
    )
    .await;
    let fork_id = fork["repository_id"].as_str().unwrap().to_owned();
    let fork_url = fork["clone_url"].as_str().unwrap().to_owned();
    assert_eq!(fork["fork_source_repository_id"], source_id);
    let fork_summary = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{fork_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(fork_summary["fork_source_repository_id"], source_id);
    assert_eq!(fork_summary["visibility"], "tenant");
    // 派生库不能扩大可见范围。
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{fork_id}"),
        json!({"visibility":"public"}),
        422,
    )
    .await;
    // 上游主分支前进。
    git_ok(&source_repo, &["checkout", "-b", "feature/source"]);
    std::fs::write(source_repo.join("source.txt"), "source\n").unwrap();
    git_ok(&source_repo, &["add", "source.txt"]);
    git_ok(&source_repo, &["commit", "-m", "上游修改"]);
    git_ok(&source_repo, &["push", "origin", "feature/source"]);
    let source_pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/pulls"),
        json!({
            "title":"上游修改",
            "source_branch":"feature/source",
            "target_branch":"main",
        }),
        200,
    )
    .await;
    let source_pr_number = source_pr["number"].as_u64().unwrap();
    let source_pr_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{source_id}/pulls/{source_pr_number}"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/pulls/{source_pr_number}/merge"),
        json!({
            "method":"merge",
            "expected_head_oid":source_pr_detail["head_oid"],
            "expected_base_oid":source_pr_detail["base_oid"],
            "delete_source_branch":false,
        }),
        200,
    )
    .await;
    // 派生库落后者比较与同步。
    let status = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{fork_id}/fork"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(status["is_fork"], true);
    assert_eq!(status["source_repository_id"], source_id);
    assert!(status["behind"].as_i64().unwrap() >= 1, "{status}");
    let synced = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{fork_id}/sync-upstream"),
        json!({}),
        200,
    )
    .await;
    assert!(
        synced["updated_branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch == "main")
    );
    let status = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{fork_id}/fork"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(status["behind"], 0, "{status}");
    // 从派生库向上游发起跨仓库合并请求。
    let fork_repo = work.join("fork");
    git_ok(
        &work,
        &[
            "clone",
            &auth_url(&fork_url, &token),
            fork_repo.to_str().unwrap(),
        ],
    );
    git_ok(&fork_repo, &["checkout", "-b", "fork-feature"]);
    std::fs::write(fork_repo.join("fork.txt"), "fork\n").unwrap();
    git_ok(&fork_repo, &["add", "fork.txt"]);
    git_ok(&fork_repo, &["commit", "-m", "派生库修改"]);
    git_ok(&fork_repo, &["push", "origin", "fork-feature"]);
    let cross_pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/pulls"),
        json!({
            "title":"来自派生库",
            "source_repository_id":fork_id,
            "source_branch":"fork-feature",
            "target_branch":"main",
        }),
        200,
    )
    .await;
    let cross_number = cross_pr["number"].as_u64().unwrap();
    let cross_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{source_id}/pulls/{cross_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(cross_detail["source_repository_id"], fork_id);
    assert_eq!(
        cross_detail["head_oid"],
        git_ok(&fork_repo, &["rev-parse", "HEAD"])
    );
    let merged = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/pulls/{cross_number}/merge"),
        json!({
            "method":"merge",
            "expected_head_oid":cross_detail["head_oid"],
            "expected_base_oid":cross_detail["base_oid"],
            "delete_source_branch":false,
        }),
        200,
    )
    .await;
    assert_eq!(merged["state"], "merged");
    git_ok(&source_repo, &["fetch", "origin"]);
    let log = git_ok(&source_repo, &["log", "--oneline", "origin/main"]);
    assert!(log.contains("派生库修改"), "{log}");
    // 上游收紧可见范围时派生库同步收紧。
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{source_id}"),
        json!({"visibility":"private"}),
        200,
    )
    .await;
    let clamped = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{fork_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(clamped["visibility"], "private");
    // 仅拥有派生库授权但仍无上游读取权时不可访问。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{fork_id}/grants"),
        json!({"username":"chen","role":"reader"}),
        200,
    )
    .await;
    call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{fork_id}"),
        json!({}),
        404,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/grants"),
        json!({"username":"chen","role":"reader"}),
        200,
    )
    .await;
    call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{fork_id}"),
        json!({}),
        200,
    )
    .await;
    let grants = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{source_id}/grants"),
        json!({}),
        200,
    )
    .await;
    let chen_source_grant = grants
        .as_array()
        .unwrap()
        .iter()
        .find(|grant| grant["username"] == "chen")
        .unwrap()["membership_id"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{source_id}/grants/{chen_source_grant}"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{fork_id}"),
        json!({}),
        404,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
