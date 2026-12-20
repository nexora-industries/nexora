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

fn git_ok(cwd: &Path, args: &[&str]) {
    let output = run_git(cwd, args);
    assert!(
        output.status.success(),
        "git {:?} failed: {}\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn auth_url(clone_url: &str, token: &str) -> String {
    let rest = clone_url.strip_prefix("http://").unwrap();
    format!("http://token:{token}@{rest}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repository_stats_commit_pr_build_and_storage() {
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
        std::env::temp_dir().join(format!("nexora-stats-git-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!("nexora-stats-work-{}", Uuid::new_v4().simple()));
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
    let path = format!("stats-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let clone_url = created["clone_url"].as_str().unwrap().to_owned();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "stats"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let repo = work.join("repo");
    git_ok(
        &work,
        &[
            "clone",
            &auth_url(&clone_url, &token),
            repo.to_str().unwrap(),
        ],
    );
    git_ok(&repo, &["checkout", "-b", "feature/stats"]);
    std::fs::write(repo.join("stats.txt"), "stats\n").unwrap();
    git_ok(&repo, &["add", "stats.txt"]);
    git_ok(&repo, &["commit", "-m", "统计改动"]);
    git_ok(&repo, &["push", "origin", "feature/stats"]);
    let pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({
            "title":"统计改动",
            "source_branch":"feature/stats",
            "target_branch":"main",
        }),
        200,
    )
    .await;
    let number = pr["number"].as_u64().unwrap();
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{number}"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{number}/merge"),
        json!({
            "method":"merge",
            "expected_head_oid":detail["head_oid"],
            "expected_base_oid":detail["base_oid"],
            "delete_source_branch":false,
        }),
        200,
    )
    .await;
    let yaml = r#"
on:
  manual: true
jobs:
  build:
    run: |
      mkdir -p out
      echo "stats artifact" > out/report.txt
    artifacts:
      - out/report.txt
"#;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/pipelines/stats"),
        json!({"yaml": yaml}),
        200,
    )
    .await;
    let run = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipelines/stats/runs"),
        json!({}),
        200,
    )
    .await;
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    for _ in 0..20 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        let status = call(
            &app,
            &lin,
            "GET",
            &format!("repositories/{repo_id}/runs/{run_id}"),
            json!({}),
            200,
        )
        .await;
        if status["status"] == "success" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
    let stats = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/stats"),
        json!({}),
        200,
    )
    .await;
    assert!(stats["commit_total"].as_i64().unwrap() >= 3, "{stats}");
    assert!(stats["recent_commits_30d"].as_i64().unwrap() >= 3);
    assert_eq!(stats["commit_frequency"].as_array().unwrap().len(), 30);
    assert!(
        stats["contributors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|contributor| contributor["name"] == "测试作者")
    );
    assert_eq!(stats["pull_requests"]["total"], 1);
    assert_eq!(stats["pull_requests"]["merged"], 1);
    assert_eq!(stats["pull_requests"]["open"], 0);
    assert!(
        stats["pull_requests"]["avg_merge_seconds"]
            .as_f64()
            .unwrap()
            >= 0.0
    );
    assert_eq!(stats["builds"]["total"], 1);
    assert_eq!(stats["builds"]["success"], 1);
    assert_eq!(stats["builds"]["success_rate"], 100.0);
    assert!(stats["storage"]["git_bytes"].as_i64().unwrap() > 0);
    assert!(stats["storage"]["artifact_bytes"].as_i64().unwrap() > 0);
    assert!(stats["storage"]["total_bytes"].as_i64().unwrap() > 0);
    assert!(stats["storage"]["quota_bytes"].as_i64().unwrap() > 0);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
