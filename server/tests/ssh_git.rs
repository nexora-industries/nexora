use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::path::{Path, PathBuf};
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

fn run_git(cwd: &Path, args: &[&str], ssh_key: &Path) -> Output {
    let ssh_command = format!(
        "ssh -i {} -o IdentitiesOnly=yes -o BatchMode=yes -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o GlobalKnownHostsFile=/dev/null -o LogLevel=ERROR",
        ssh_key.display()
    );
    Command::new("git")
        .current_dir(cwd)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_SSH_COMMAND", ssh_command)
        .env("GIT_AUTHOR_NAME", "测试作者")
        .env("GIT_AUTHOR_EMAIL", "author@example.test")
        .env("GIT_COMMITTER_NAME", "测试作者")
        .env("GIT_COMMITTER_EMAIL", "author@example.test")
        .output()
        .unwrap()
}

fn git_ok(cwd: &Path, args: &[&str], ssh_key: &Path) -> Output {
    let output = run_git(cwd, args, ssh_key);
    assert!(
        output.status.success(),
        "git {:?} failed: {}\n{}",
        args,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn make_key(dir: &Path) -> PathBuf {
    let path = dir.join("client_key");
    let status = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(status.success(), "ssh-keygen failed");
    path
}

async fn add_ssh_key(app: &Router, cookie: &str, key_path: &Path, name: &str) {
    let public_key = std::fs::read_to_string(key_path.with_extension("pub")).unwrap();
    call(
        app,
        cookie,
        "POST",
        "ssh-keys",
        json!({"name": name, "public_key": public_key.trim()}),
        200,
    )
    .await;
}

async fn setup() -> (Router, PathBuf, PathBuf, String, u16) {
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
    let work = std::env::temp_dir().join(format!("nexora-ssh-test-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let git_root = work.join("git");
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
    let ssh_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ssh_port = ssh_listener.local_addr().unwrap().port();
    let ssh_pool = pool.clone();
    let ssh_root = git_root.clone();
    tokio::spawn(async move {
        nexora::git_ssh::serve_listener(ssh_pool, ssh_root, ssh_listener, None)
            .await
            .unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    (app, work, git_root, addr.to_string(), ssh_port)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ssh_clone_push_rules_and_revocation() {
    let (app, work, git_root, _addr, ssh_port) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let chen = login(&app, "atlas", "chen").await;
    let path = format!("ssh-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let ssh_url = format!("ssh://git@127.0.0.1:{ssh_port}/atlas/lin/{path}.git");
    let lin_key = make_key(&work);
    add_ssh_key(&app, &lin, &lin_key, "lin ssh").await;
    let repo_dir = work.join("repo");
    git_ok(
        &work,
        &["clone", &ssh_url, repo_dir.to_str().unwrap()],
        &lin_key,
    );
    let readme = std::fs::read_to_string(repo_dir.join("README.md")).unwrap();
    assert!(readme.contains(&path));
    // 推送工作分支成功。
    std::fs::write(repo_dir.join("feature.txt"), "hello\n").unwrap();
    git_ok(&repo_dir, &["checkout", "-b", "feature/ssh"], &lin_key);
    git_ok(&repo_dir, &["add", "feature.txt"], &lin_key);
    git_ok(&repo_dir, &["commit", "-m", "SSH 功能文件"], &lin_key);
    git_ok(&repo_dir, &["push", "origin", "feature/ssh"], &lin_key);
    let branches = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/branches"),
        json!({}),
        200,
    )
    .await;
    assert!(
        branches
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch["name"] == "feature/ssh")
    );
    // 受保护的主分支拒绝直接推送。
    git_ok(&repo_dir, &["checkout", "main"], &lin_key);
    std::fs::write(repo_dir.join("direct.txt"), "blocked\n").unwrap();
    git_ok(&repo_dir, &["add", "direct.txt"], &lin_key);
    git_ok(&repo_dir, &["commit", "-m", "直接修改主分支"], &lin_key);
    let rejected = run_git(&repo_dir, &["push", "origin", "main"], &lin_key);
    assert!(
        !rejected.status.success(),
        "main should be protected over SSH"
    );
    // 标签推送。
    git_ok(&repo_dir, &["tag", "v1.0.0"], &lin_key);
    git_ok(&repo_dir, &["push", "origin", "v1.0.0"], &lin_key);
    let tags = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/tags"),
        json!({}),
        200,
    )
    .await;
    assert!(
        tags.as_array()
            .unwrap()
            .iter()
            .any(|tag| tag["name"] == "v1.0.0")
    );
    let events = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/events"),
        json!({}),
        200,
    )
    .await;
    assert!(events.as_array().unwrap().iter().any(|event| {
        event["kind"] == "push" && event["payload"]["ref"] == "refs/heads/feature/ssh"
    }));
    // 同一仓库也可用 HTTPS 令牌交叉克隆并检出 SSH 推送的分支。
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "cross"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let clone_url = created["clone_url"].as_str().unwrap();
    let rest = clone_url.strip_prefix("http://").unwrap();
    let http_url = format!("http://token:{token}@{rest}");
    let http_dir = work.join("http-cross");
    git_ok(
        &work,
        &["clone", &http_url, http_dir.to_str().unwrap()],
        &lin_key,
    );
    git_ok(&http_dir, &["checkout", "feature/ssh"], &lin_key);
    assert!(http_dir.join("feature.txt").exists());
    // chen 未获授权前不能克隆。
    let chen_key_dir = work.join("chen-key-dir");
    std::fs::create_dir_all(&chen_key_dir).unwrap();
    let chen_key = make_key(&chen_key_dir);
    add_ssh_key(&app, &chen, &chen_key, "chen ssh").await;
    let chen_dir = work.join("chen");
    let denied = run_git(
        &work,
        &["clone", &ssh_url, chen_dir.to_str().unwrap()],
        &chen_key,
    );
    assert!(!denied.status.success(), "unauthorized key must not clone");
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/grants"),
        json!({"username": "chen", "role": "reader"}),
        200,
    )
    .await;
    let chen_dir = work.join("chen-after-grant");
    git_ok(
        &work,
        &["clone", &ssh_url, chen_dir.to_str().unwrap()],
        &chen_key,
    );
    std::fs::write(chen_dir.join("readonly.txt"), "x\n").unwrap();
    git_ok(&chen_dir, &["checkout", "-b", "reader-branch"], &chen_key);
    git_ok(&chen_dir, &["add", "readonly.txt"], &chen_key);
    git_ok(&chen_dir, &["commit", "-m", "读者提交"], &chen_key);
    let reader_push = run_git(&chen_dir, &["push", "origin", "reader-branch"], &chen_key);
    assert!(!reader_push.status.success(), "reader must not push");
    // 撤销 SSH 公钥后不能再克隆。
    let keys = call(&app, &lin, "GET", "ssh-keys", json!({}), 200).await;
    let key_id = keys
        .as_array()
        .unwrap()
        .iter()
        .find(|key| key["name"] == "lin ssh")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        &app,
        &lin,
        "DELETE",
        &format!("ssh-keys/{key_id}"),
        json!({}),
        200,
    )
    .await;
    let revoked_dir = work.join("revoked");
    let revoked = run_git(
        &work,
        &["clone", &ssh_url, revoked_dir.to_str().unwrap()],
        &lin_key,
    );
    assert!(!revoked.status.success(), "revoked SSH key must not clone");
    // 非 Git 命令被拒绝。
    let arbitrary = Command::new("ssh")
        .args([
            "-i",
            chen_key.to_str().unwrap(),
            "-p",
            &ssh_port.to_string(),
            "-o",
            "IdentitiesOnly=yes",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=no",
            "-o",
            "UserKnownHostsFile=/dev/null",
            "-o",
            "GlobalKnownHostsFile=/dev/null",
            "-o",
            "LogLevel=ERROR",
            "git@127.0.0.1",
            "ls -la",
        ])
        .output()
        .unwrap();
    assert!(!arbitrary.status.success());
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
