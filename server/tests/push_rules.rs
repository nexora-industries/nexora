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

fn git(dir: &std::path::Path, args: &[&str], expect_success: bool) {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "测试作者")
        .env("GIT_AUTHOR_EMAIL", "author@example.test")
        .env("GIT_COMMITTER_NAME", "测试作者")
        .env("GIT_COMMITTER_EMAIL", "author@example.test")
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert_eq!(
        output.status.success(),
        expect_success,
        "git {:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn push_rules_require_signature_and_linear_history() {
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
        std::env::temp_dir().join(format!("nexora-pushrules-git-{}", Uuid::new_v4().simple()));
    let work =
        std::env::temp_dir().join(format!("nexora-pushrules-work-{}", Uuid::new_v4().simple()));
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
    let path = format!("pushrules-{}", &Uuid::new_v4().simple().to_string()[..8]);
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
    let clone_url = repo["clone_url"].as_str().unwrap().to_owned();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"push-rules"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let rules = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/rules"),
        json!({}),
        200,
    )
    .await;
    let version = rules["version"].as_i64().unwrap();
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/rules"),
        json!({
            "version":version,
            "rules":[
                {"pattern":"main","rules":{
                    "require_pr":true,
                    "block_force":true,
                    "block_delete":true
                }},
                {"pattern":"signed","rules":{"require_signatures":true}},
                {"pattern":"linear","rules":{"linear_history":true}}
            ]
        }),
        200,
    )
    .await;
    let rest = clone_url.strip_prefix("http://").unwrap();
    let repo_dir = work.join("repo");
    git(
        &work,
        &[
            "clone",
            &format!("http://token:{token}@{rest}"),
            repo_dir.to_str().unwrap(),
        ],
        true,
    );
    // 未签名提交被拒。
    git(
        &repo_dir,
        &["checkout", "-b", "signed", "origin/main"],
        true,
    );
    std::fs::write(repo_dir.join("signed.txt"), "unsigned\n").unwrap();
    git(&repo_dir, &["add", "signed.txt"], true);
    git(&repo_dir, &["commit", "-m", "unsigned"], true);
    git(&repo_dir, &["push", "origin", "signed"], false);
    // 含合并提交的历史被线性历史规则拒绝。
    git(
        &repo_dir,
        &["checkout", "-b", "linear", "origin/main"],
        true,
    );
    std::fs::write(repo_dir.join("linear.txt"), "linear\n").unwrap();
    git(&repo_dir, &["add", "linear.txt"], true);
    git(&repo_dir, &["commit", "-m", "linear"], true);
    git(&repo_dir, &["checkout", "-b", "side", "origin/main"], true);
    std::fs::write(repo_dir.join("side.txt"), "side\n").unwrap();
    git(&repo_dir, &["add", "side.txt"], true);
    git(&repo_dir, &["commit", "-m", "side"], true);
    git(&repo_dir, &["checkout", "linear"], true);
    git(
        &repo_dir,
        &["merge", "--no-ff", "side", "-m", "merge side"],
        true,
    );
    git(&repo_dir, &["push", "origin", "linear"], false);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
