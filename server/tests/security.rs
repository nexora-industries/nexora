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
    let git_root = std::env::temp_dir().join(format!("nexora-sec-git-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!("nexora-sec-work-{}", Uuid::new_v4().simple()));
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
    (app, owner, work, git_root)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn security_scan_alerts_waiver_and_public_gate() {
    let (app, owner, work, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("sec-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
        json!({"name": "security"}),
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
    git_ok(&repo, &["checkout", "-b", "feature/security"]);
    std::fs::write(
        repo.join("config.env"),
        "AWS_ACCESS_KEY_ID=AKIAABCDEFGHIJKLMNOP\n",
    )
    .unwrap();
    git_ok(&repo, &["add", "config.env"]);
    git_ok(&repo, &["commit", "-m", "添加示例配置"]);
    git_ok(&repo, &["push", "origin", "feature/security"]);
    let commit_oid = git_ok(&repo, &["rev-parse", "HEAD"]);
    // 扫描指定提交，检测疑似凭据。
    let scan = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/security/scans"),
        json!({"kind":"secret","commit_oid":commit_oid}),
        200,
    )
    .await;
    assert!(scan["findings_count"].as_i64().unwrap() >= 1, "{scan}");
    assert!(scan["new_alerts"].as_i64().unwrap() >= 1, "{scan}");
    let second_scan = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/security/scans"),
        json!({"kind":"secret","commit_oid":commit_oid}),
        200,
    )
    .await;
    assert_eq!(second_scan["new_alerts"], 0);
    let alerts = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/security/alerts?kind=secret"),
        json!({}),
        200,
    )
    .await;
    let secret_alert = alerts
        .as_array()
        .unwrap()
        .iter()
        .find(|alert| alert["path"] == "config.env")
        .expect("secret alert");
    let secret_alert_id = secret_alert["id"].as_str().unwrap().to_owned();
    assert_eq!(secret_alert["state"], "open");
    assert_eq!(secret_alert["source"], "scan");
    assert_eq!(secret_alert["line"], 1);
    let summary = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/security/summary"),
        json!({}),
        200,
    )
    .await;
    assert!(summary["open_secret"].as_i64().unwrap() >= 1, "{summary}");
    assert!(summary["latest_scan"].is_object());
    // 存在未处理敏感信息时不能公开仓库。
    sqlx::query("UPDATE tenants SET public_repositories=true WHERE code='atlas'")
        .execute(&owner)
        .await
        .unwrap();
    let blocked = call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}"),
        json!({"visibility":"public"}),
        422,
    )
    .await;
    assert!(
        blocked["field_errors"]["visibility"]
            .as_str()
            .unwrap_or("")
            .contains("敏感信息")
    );
    let review = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/publication-review"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(review["ready"], false);
    assert!(review["open_secret_alerts"].as_i64().unwrap() >= 1);
    assert_eq!(review["issues"].as_i64().unwrap(), 0);
    // 指派、修复与依赖告警。
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}/security/alerts/{secret_alert_id}"),
        json!({"assignee":"chen","state":"resolved"}),
        200,
    )
    .await;
    let resolved = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/security/alerts/{secret_alert_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(resolved["state"], "resolved");
    assert_eq!(resolved["assignee_username"], "chen");
    assert!(resolved["resolved_at"].is_string());
    let ready = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/publication-review"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(ready["ready"], true, "{ready}");
    assert_eq!(ready["open_secret_alerts"], 0);
    let dependency = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/security/alerts"),
        json!({
            "kind":"dependency",
            "severity":"high",
            "title":"依赖版本存在已知漏洞",
            "rule_id":"CVE-TEST-0001",
            "path":"Cargo.lock",
            "line":10,
        }),
        200,
    )
    .await;
    let dependency_id = dependency["alert_id"].as_str().unwrap().to_owned();
    let duplicate = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/security/alerts"),
        json!({
            "kind":"dependency",
            "severity":"high",
            "title":"依赖版本存在已知漏洞",
            "rule_id":"CVE-TEST-0001",
            "path":"Cargo.lock",
            "line":10,
        }),
        200,
    )
    .await;
    assert_eq!(duplicate["alert_id"], dependency_id);
    // 豁免必须有理由和未来到期时间。
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}/security/alerts/{dependency_id}"),
        json!({"state":"dismissed"}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}/security/alerts/{dependency_id}"),
        json!({
            "state":"dismissed",
            "waiver_reason":"已确认不影响当前部署",
            "waiver_expires_at":"2030-01-01T00:00:00Z",
        }),
        200,
    )
    .await;
    let dismissed = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/security/alerts/{dependency_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(dismissed["state"], "dismissed");
    assert!(dismissed["waiver_expires_at"].is_string());
    // 外部扫描结果上报。
    let code_scan = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/security/scans"),
        json!({
            "kind":"code",
            "findings":[{
                "severity":"medium",
                "title":"不安全反序列化",
                "rule_id":"CODE-001",
                "path":"src/main.rs",
                "line":42,
            }],
        }),
        200,
    )
    .await;
    assert_eq!(code_scan["new_alerts"], 1);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/security/scans"),
        json!({"kind":"dependency"}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/security/scans"),
        json!({"kind":"invalid"}),
        422,
    )
    .await;
    // 恢复租户公开仓库策略，避免影响后续测试。
    sqlx::query("UPDATE tenants SET public_repositories=false WHERE code='atlas'")
        .execute(&owner)
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
