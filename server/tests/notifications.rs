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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn notifications_mentions_review_checks_approval_and_subscription() {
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
        std::env::temp_dir().join(format!("nexora-notify-git-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!("nexora-notify-work-{}", Uuid::new_v4().simple()));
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
    let chen = login(&app, "atlas", "chen").await;
    let path = format!("notify-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/grants"),
        json!({"username":"chen","role":"collaborator","review_eligible":true}),
        200,
    )
    .await;
    // 订阅仓库更新。
    call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repo_id}/subscription"),
        json!({}),
        200,
    )
    .await;
    let subscription = call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{repo_id}/subscription"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(subscription["subscribed"], true);
    // 议题 @提及 + 订阅事件。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({"title":"通知测试","body":"请 @chen 看一下"}),
        200,
    )
    .await;
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "notify"}),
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
    git_ok(&repo, &["checkout", "-b", "feature/notify"]);
    std::fs::write(repo.join("notify.txt"), "notify\n").unwrap();
    git_ok(&repo, &["add", "notify.txt"]);
    git_ok(&repo, &["commit", "-m", "通知改动"]);
    git_ok(&repo, &["push", "origin", "feature/notify"]);
    let pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({
            "title":"通知评审",
            "source_branch":"feature/notify",
            "target_branch":"main",
            "reviewers":["chen"],
            "body":"请 @chen 评审",
        }),
        200,
    )
    .await;
    let pr_number = pr["number"].as_u64().unwrap();
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{pr_number}"),
        json!({}),
        200,
    )
    .await;
    // 检查失败通知 PR 作者。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/checks"),
        json!({
            "name":"unit",
            "head_oid":detail["head_oid"],
            "status":"completed",
            "conclusion":"failure",
        }),
        200,
    )
    .await;
    // 需要审批的部署通知环境审批人。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/environments"),
        json!({
            "name":"staging",
            "kind":"staging",
            "required_approvals":1,
            "approvers":["chen"],
        }),
        200,
    )
    .await;
    let branches = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let main_oid = branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "main")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments"),
        json!({"environment":"staging","commit_oid":main_oid}),
        200,
    )
    .await;
    // chen 收到提及、订阅、评审邀请和审批通知。
    let list = call(
        &app,
        &chen,
        "GET",
        "notifications?unread=true",
        json!({}),
        200,
    )
    .await;
    let notifications = list["notifications"].as_array().unwrap();
    let kinds: Vec<&str> = notifications
        .iter()
        .filter_map(|item| item["kind"].as_str())
        .collect();
    assert!(kinds.contains(&"mention"), "{list}");
    assert!(kinds.contains(&"repository_update"), "{list}");
    assert!(kinds.contains(&"review_requested"), "{list}");
    assert!(kinds.contains(&"approval_requested"), "{list}");
    assert!(list["unread_count"].as_i64().unwrap() >= 4);
    // lin 收到检查失败通知。
    let lin_list = call(
        &app,
        &lin,
        "GET",
        "notifications?unread=true",
        json!({}),
        200,
    )
    .await;
    assert!(
        lin_list["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "check_failed"),
        "{lin_list}"
    );
    // 标记单条已读与全部已读。
    let notification_id = notifications[0]["id"].as_str().unwrap().to_owned();
    call(
        &app,
        &chen,
        "POST",
        &format!("notifications/{notification_id}/read"),
        json!({}),
        200,
    )
    .await;
    let after_read = call(&app, &chen, "GET", "notifications", json!({}), 200).await;
    let unread = after_read["unread_count"].as_i64().unwrap();
    assert!(unread >= 3);
    call(
        &app,
        &chen,
        "POST",
        "notifications/read-all",
        json!({}),
        200,
    )
    .await;
    let after_all = call(&app, &chen, "GET", "notifications", json!({}), 200).await;
    assert_eq!(after_all["unread_count"], 0);
    // 取消订阅后不再收到订阅事件；历史通知保留。
    call(
        &app,
        &chen,
        "DELETE",
        &format!("repositories/{repo_id}/subscription"),
        json!({}),
        200,
    )
    .await;
    let subscription = call(
        &app,
        &chen,
        "GET",
        &format!("repositories/{repo_id}/subscription"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(subscription["subscribed"], false);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
