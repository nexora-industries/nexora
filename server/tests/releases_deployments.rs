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

async fn raw_request(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Vec<u8>,
    status: u16,
) -> Vec<u8> {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::COOKIE, cookie)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(body))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(actual, status, "{method} {path}");
    bytes.to_vec()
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

async fn setup() -> (
    Router,
    PgPool,
    PgPool,
    std::path::PathBuf,
    std::path::PathBuf,
) {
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
        std::env::temp_dir().join(format!("nexora-release-git-{}", Uuid::new_v4().simple()));
    let work =
        std::env::temp_dir().join(format!("nexora-release-work-{}", Uuid::new_v4().simple()));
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
    (app, pool, owner, work, git_root)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn releases_environments_and_deployments() {
    let (app, _pool, owner, work, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("rel-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let clone_url = created["clone_url"].as_str().unwrap();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "release"}),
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
            &auth_url(clone_url, &token),
            repo.to_str().unwrap(),
        ],
    );
    git_ok(&repo, &["checkout", "-b", "feature/release"]);
    std::fs::write(repo.join("feature.txt"), "feature\n").unwrap();
    git_ok(&repo, &["add", "feature.txt"]);
    git_ok(&repo, &["commit", "-m", "准备发行版"]);
    git_ok(&repo, &["push", "origin", "feature/release"]);
    let pull = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({"title":"准备发行版","source_branch":"feature/release","target_branch":"main"}),
        200,
    )
    .await;
    let number = pull["number"].as_u64().unwrap();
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
    git_ok(&repo, &["fetch", "origin"]);
    git_ok(&repo, &["checkout", "main"]);
    git_ok(&repo, &["reset", "--hard", "origin/main"]);
    let main_oid = git_ok(&repo, &["rev-parse", "main"]);
    git_ok(&repo, &["tag", "v1.0"]);
    git_ok(&repo, &["push", "origin", "v1.0"]);
    // 从标签建立草稿、上传附件并发布。
    let release = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases"),
        json!({
            "tag_name":"v1.0",
            "name":"1.0 发行版",
            "body":"首个发行版",
            "prerelease":false,
        }),
        200,
    )
    .await;
    let release_id = release["release_id"].as_str().unwrap().to_owned();
    assert_eq!(release["status"], "draft");
    raw_request(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/releases/{release_id}/assets?name=notes.txt"),
        b"hello release".to_vec(),
        200,
    )
    .await;
    let published = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases/{release_id}/publish"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(published["status"], "published");
    let release_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/releases/{release_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(release_detail["status"], "published");
    assert!(
        release_detail["changelog"]
            .as_str()
            .unwrap_or("")
            .contains("准备发行版"),
        "{release_detail}"
    );
    let assets = release_detail["assets"].as_array().unwrap();
    assert!(assets.iter().any(|asset| asset["name"] == "notes.txt"));
    assert!(
        assets
            .iter()
            .any(|asset| asset["name"].as_str().unwrap_or("").ends_with(".tar.gz"))
    );
    let note_id = assets
        .iter()
        .find(|asset| asset["name"] == "notes.txt")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let note = raw_request(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/releases/{release_id}/assets/{note_id}"),
        Vec::new(),
        200,
    )
    .await;
    assert_eq!(String::from_utf8_lossy(&note), "hello release");
    let archive_id = assets
        .iter()
        .find(|asset| asset["name"].as_str().unwrap_or("").ends_with(".tar.gz"))
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let archive = raw_request(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/releases/{release_id}/assets/{archive_id}"),
        Vec::new(),
        200,
    )
    .await;
    assert_eq!(&archive[..2], &[0x1f, 0x8b]);
    // 发布后标签锁定，已发布发行版不可修改或覆盖。
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{repo_id}/tags?name=v1.0"),
        json!({}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}/releases/{release_id}"),
        json!({"name":"修改"}),
        409,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases"),
        json!({"tag_name":"v1.0","name":"重复"}),
        409,
    )
    .await;
    // 直接从提交创建并发布另一版本。
    let next = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases"),
        json!({
            "tag_name":"v1.1",
            "name":"1.1 发行版",
            "target_commit_oid":main_oid,
            "draft":false,
        }),
        200,
    )
    .await;
    assert_eq!(next["status"], "published");
    let next_id = next["release_id"].as_str().unwrap().to_owned();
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
            .any(|tag| tag["name"] == "v1.1")
    );
    // 撤回保留记录。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases/{release_id}/withdraw"),
        json!({}),
        200,
    )
    .await;
    let withdrawn = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/releases/{release_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(withdrawn["status"], "withdrawn");
    // 环境、变量与部署审批。
    let staging = call(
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
    let staging_id = staging["environment_id"].as_str().unwrap().to_owned();
    let development = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/environments"),
        json!({"name":"development","kind":"development","required_approvals":0}),
        200,
    )
    .await;
    let development_id = development["environment_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/environments/{staging_id}/variables"),
        json!({"variables":[
            {"key":"API_URL","value":"https://staging.example.test"},
            {"key":"TOKEN","value":"top-secret","secret":true},
        ]}),
        200,
    )
    .await;
    let variables = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/environments/{staging_id}/variables"),
        json!({}),
        200,
    )
    .await;
    let vars = variables.as_array().unwrap();
    assert!(vars.iter().any(|variable| variable["key"] == "API_URL"
        && variable["value"] == "https://staging.example.test"));
    let secret = vars
        .iter()
        .find(|variable| variable["key"] == "TOKEN")
        .unwrap();
    assert_eq!(secret["secret"], true);
    assert!(secret["value"].is_null());
    // 已撤回发行版不能部署。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments"),
        json!({"environment":"staging","release_id":release_id}),
        409,
    )
    .await;
    let deployment = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments"),
        json!({"environment":"staging","release_id":next_id}),
        200,
    )
    .await;
    let deployment_id = deployment["deployment_id"].as_str().unwrap().to_owned();
    assert_eq!(deployment["status"], "pending_approval");
    assert_eq!(deployment["sequence"], 1);
    let deployment_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/deployments/{deployment_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(deployment_detail["environment_name"], "staging");
    assert_eq!(deployment_detail["approvals_required"], 1);
    assert_eq!(deployment_detail["artifact_digest"], main_oid);
    let approved = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments/{deployment_id}/approve"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(approved["status"], "pending_execution");
    assert_eq!(approved["approvals_count"], 1);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments/{deployment_id}/approve"),
        json!({}),
        409,
    )
    .await;
    let immediate = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments"),
        json!({"environment":"development","release_id":next_id}),
        200,
    )
    .await;
    assert_eq!(immediate["status"], "pending_execution");
    let deployed_events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='deployment.deployed'",
    )
    .bind(Uuid::parse_str(&repo_id).unwrap())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(deployed_events, 0, "未执行的部署不得产生正式部署事件");
    // 后续仅验证回退数据结构，直接构造一条历史成功部署作为测试前提。
    sqlx::query("UPDATE deployments SET status='success',finished_at=now() WHERE id=$1")
        .bind(Uuid::parse_str(&deployment_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    // 回退创建新的待审批部署，保留历史记录。
    let rollback = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments/{deployment_id}/rollback"),
        json!({}),
        200,
    )
    .await;
    let rollback_id = rollback["deployment_id"].as_str().unwrap().to_owned();
    assert_eq!(rollback["status"], "pending_approval");
    assert_eq!(rollback["sequence"], 2);
    let rollback_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/deployments/{rollback_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(rollback_detail["rollback_of"], deployment_id);
    let deployments = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/deployments?environment=staging"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(deployments.as_array().unwrap().len(), 2);
    let _ = development_id;
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deployment_executor_runs_container_task() {
    let image_ready = Command::new("docker")
        .args(["image", "inspect", "alpine:latest"])
        .output()
        .is_ok_and(|output| output.status.success());
    if !image_ready {
        return;
    }
    let (app, pool, _owner, work, git_root) = setup().await;
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("deploy-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let commits = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/commits"),
        json!({}),
        200,
    )
    .await;
    let commit_oid = commits[0]["oid"].as_str().unwrap().to_owned();
    let environment = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/environments"),
        json!({
            "name":"development-container",
            "kind":"development",
            "required_approvals":0,
            "deploy_image":"alpine:latest",
            "deploy_command":"echo deploy-executed:$TOKEN",
            "deploy_timeout_seconds":30,
        }),
        200,
    )
    .await;
    let environment_id = environment["environment_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/environments/{environment_id}/variables"),
        json!({"variables":[{"key":"TOKEN","value":"deploy-secret","secret":true}]}),
        200,
    )
    .await;
    // 留空密钥值时应保留原密钥。
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/environments/{environment_id}/variables"),
        json!({"variables":[{"key":"TOKEN","value":"","secret":true}]}),
        200,
    )
    .await;
    let deployment = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments"),
        json!({
            "environment":"development-container",
            "commit_oid":commit_oid,
        }),
        200,
    )
    .await;
    assert_eq!(deployment["status"], "pending_execution");
    let deployment_id = deployment["deployment_id"].as_str().unwrap().to_owned();
    nexora::worker::tick_deployments_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/deployments/{deployment_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(detail["status"], "success", "{detail}");
    assert!(
        detail["logs"]
            .as_str()
            .unwrap_or("")
            .contains("deploy-executed:[已脱敏]"),
        "{detail}"
    );
    assert!(
        !detail["logs"]
            .as_str()
            .unwrap_or("")
            .contains("deploy-secret"),
        "部署日志不得泄露环境密钥：{detail}"
    );
    let environment_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/environments/{environment_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(environment_detail["deploy_image"], "alpine:latest");
    assert_eq!(environment_detail["deploy_timeout_seconds"], 30);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deployment_timeouts_block_stale_leases_receipts_and_retries() {
    let (app, pool, owner, work, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&owner)
        .await
        .unwrap();
    let path = format!("timeout-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let repo_uuid = Uuid::parse_str(&repo_id).unwrap();
    let commits = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/commits"),
        json!({}),
        200,
    )
    .await;
    let commit_oid = commits[0]["oid"].as_str().unwrap().to_owned();
    let resource_pool = call(
        &app,
        &lin,
        "POST",
        "resource-pools",
        json!({"name":"deployment-timeout-pool","kind":"docker","max_concurrent":2}),
        200,
    )
    .await;
    let resource_pool_id = resource_pool["pool_id"].as_str().unwrap();
    let runner = call(
        &app,
        &lin,
        "POST",
        &format!("resource-pools/{resource_pool_id}/runners"),
        json!({"name":"deployment-timeout-runner"}),
        200,
    )
    .await;
    let runner_id = Uuid::parse_str(runner["runner_id"].as_str().unwrap()).unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/environments"),
        json!({
            "name":"timeout-development",
            "kind":"development",
            "required_approvals":0,
            "deploy_image":"alpine:latest",
            "deploy_command":"echo must-not-be-attested",
            "deploy_timeout_seconds":2,
            "deploy_pool":"deployment-timeout-pool"
        }),
        200,
    )
    .await;

    let queued = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments"),
        json!({"environment":"timeout-development","commit_oid":commit_oid}),
        200,
    )
    .await;
    let queued_id = Uuid::parse_str(queued["deployment_id"].as_str().unwrap()).unwrap();
    nexora::worker::tick_deployments_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let (queued_status, queued_job_id): (String, Uuid) =
        sqlx::query_as("SELECT status,execution_job_id FROM deployments WHERE id=$1")
            .bind(queued_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(queued_status, "failure");
    let queued_job_status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id=$1")
        .bind(queued_job_id)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(queued_job_status, "cancelled");
    assert!(
        nexora::runner::lease(&pool, tenant, runner_id)
            .await
            .unwrap()
            .is_none(),
        "排队超时后不得再领取部署任务"
    );
    call(
        &app,
        &lin,
        "POST",
        &format!("jobs/{queued_job_id}/lease"),
        json!({"runner_id":runner_id}),
        409,
    )
    .await;

    let running = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/deployments"),
        json!({"environment":"timeout-development","commit_oid":commit_oid}),
        200,
    )
    .await;
    let running_id = Uuid::parse_str(running["deployment_id"].as_str().unwrap()).unwrap();
    let worker_pool = pool.clone();
    let worker_root = git_root.clone();
    let worker = tokio::spawn(async move {
        nexora::worker::tick_deployments_tenant(&worker_pool, tenant, &worker_root)
            .await
            .map_err(|error| error.to_string())
    });
    let mut running_job_id = None;
    for _ in 0..100 {
        running_job_id = sqlx::query_scalar(
            "SELECT execution_job_id FROM deployments WHERE id=$1 AND execution_job_id IS NOT NULL",
        )
        .bind(running_id)
        .fetch_optional(&owner)
        .await
        .unwrap();
        if running_job_id.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let running_job_id = running_job_id.expect("deployment execution job should be created");
    let leased = nexora::runner::lease(&pool, tenant, runner_id)
        .await
        .unwrap()
        .expect("active deployment job should be leased");
    assert_eq!(leased.id, running_job_id);
    worker.await.unwrap().unwrap();
    let (running_status, job_status): (String, String) = sqlx::query_as(
        "SELECT d.status,j.status FROM deployments d JOIN jobs j ON j.id=d.execution_job_id
         WHERE d.id=$1",
    )
    .bind(running_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(running_status, "uncertain");
    assert_eq!(job_status, "uncertain");
    let late_receipt = nexora::runner::complete(
        &pool,
        tenant,
        runner_id,
        running_job_id,
        leased.lease_token,
        json!({"adapter":"docker","exit_code":0}),
    )
    .await
    .unwrap();
    assert!(!late_receipt, "待核对部署不得接受迟到成功回执");
    call(
        &app,
        &lin,
        "POST",
        &format!("jobs/{running_job_id}/retry?confirmed_no_execution=true"),
        Value::Null,
        409,
    )
    .await;
    let deployed_events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='deployment.deployed'",
    )
    .bind(repo_uuid)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(deployed_events, 0);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

async fn wait_execution_job(owner: &PgPool, deployment_id: Uuid) -> Uuid {
    for _ in 0..150 {
        if let Some(id) = sqlx::query_scalar::<_, Uuid>(
            "SELECT execution_job_id FROM deployments WHERE id=$1 AND execution_job_id IS NOT NULL",
        )
        .bind(deployment_id)
        .fetch_optional(owner)
        .await
        .unwrap()
        {
            return id;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("deployment execution job should be created")
}

async fn create_runner_deployment(
    app: &Router,
    owner: &PgPool,
    cookie: &str,
    name: &str,
    timeout_seconds: i32,
) -> (Uuid, Uuid, Uuid, Uuid) {
    let path = format!("{name}-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let created = call(
        app,
        cookie,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repository_id = Uuid::parse_str(created["repository_id"].as_str().unwrap()).unwrap();
    let commits = call(
        app,
        cookie,
        "GET",
        &format!("repositories/{repository_id}/commits"),
        json!({}),
        200,
    )
    .await;
    let commit_oid = commits[0]["oid"].as_str().unwrap();
    let pool_name = format!("{name}-pool");
    let resource_pool = call(
        app,
        cookie,
        "POST",
        "resource-pools",
        json!({"name":pool_name,"kind":"docker","max_concurrent":2}),
        200,
    )
    .await;
    let pool_id = resource_pool["pool_id"].as_str().unwrap();
    let runner = call(
        app,
        cookie,
        "POST",
        &format!("resource-pools/{pool_id}/runners"),
        json!({"name":format!("{name}-runner")}),
        200,
    )
    .await;
    let runner_id = Uuid::parse_str(runner["runner_id"].as_str().unwrap()).unwrap();
    let environment = format!("{name}-environment");
    call(
        app,
        cookie,
        "POST",
        &format!("repositories/{repository_id}/environments"),
        json!({
            "name":environment,"kind":"development","required_approvals":0,
            "deploy_image":"alpine:latest","deploy_command":"exit 23",
            "deploy_timeout_seconds":timeout_seconds,"deploy_pool":pool_name
        }),
        200,
    )
    .await;
    let deployment = call(
        app,
        cookie,
        "POST",
        &format!("repositories/{repository_id}/deployments"),
        json!({"environment":environment,"commit_oid":commit_oid}),
        200,
    )
    .await;
    let deployment_id = Uuid::parse_str(deployment["deployment_id"].as_str().unwrap()).unwrap();
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_id FROM repositories WHERE id=$1")
        .bind(repository_id)
        .fetch_one(owner)
        .await
        .unwrap();
    (tenant, repository_id, runner_id, deployment_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deployment_nonzero_receipt_is_failure_without_formal_success_event() {
    let (app, pool, owner, work, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let (tenant, repository_id, runner_id, deployment_id) =
        create_runner_deployment(&app, &owner, &lin, "nonzero-deploy", 30).await;
    let worker_pool = pool.clone();
    let worker_root = git_root.clone();
    let worker = tokio::spawn(async move {
        nexora::worker::tick_deployments_tenant(&worker_pool, tenant, &worker_root)
            .await
            .map_err(|error| error.to_string())
    });
    let job_id = wait_execution_job(&owner, deployment_id).await;
    let leased = nexora::runner::lease(&pool, tenant, runner_id)
        .await
        .unwrap()
        .expect("deployment job should be leased");
    assert!(
        nexora::runner::complete(
            &pool,
            tenant,
            runner_id,
            job_id,
            leased.lease_token,
            json!({"adapter":"simulate","simulated":true,"exit_code":0}),
        )
        .await
        .is_err(),
        "统一完成入口也必须拒绝模拟回执"
    );
    let receipt = nexora::runner::attest_result(
        &leased,
        runner_id,
        json!({"adapter":"docker","exit_code":23,"stderr":"deliberate deployment failure"}),
    )
    .unwrap();
    assert!(
        nexora::runner::complete(
            &pool,
            tenant,
            runner_id,
            job_id,
            leased.lease_token,
            receipt,
        )
        .await
        .unwrap()
    );
    worker.await.unwrap().unwrap();
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repository_id}/deployments/{deployment_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(detail["status"], "failure", "{detail}");
    assert!(
        detail["logs"].as_str().unwrap_or("").contains("23"),
        "{detail}"
    );
    let receipt: Value =
        sqlx::query_scalar("SELECT execution_receipt FROM deployments WHERE id=$1")
            .bind(deployment_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(receipt["exit_code"], 23);
    assert_eq!(receipt["job_id"], json!(job_id));
    let (failed, deployed): (i64, i64) = sqlx::query_as(
        "SELECT count(*) FILTER(WHERE kind='deployment.failed'),
           count(*) FILTER(WHERE kind='deployment.deployed')
         FROM repository_events WHERE repository_id=$1",
    )
    .bind(repository_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!((failed, deployed), (1, 0));
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deployment_worker_restart_reuses_job_and_accepts_current_receipt_once() {
    let (app, pool, owner, work, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let (tenant, repository_id, runner_id, deployment_id) =
        create_runner_deployment(&app, &owner, &lin, "restart-deploy", 30).await;
    let worker_pool = pool.clone();
    let worker_root = git_root.clone();
    let first_worker = tokio::spawn(async move {
        nexora::worker::tick_deployments_tenant(&worker_pool, tenant, &worker_root)
            .await
            .map_err(|error| error.to_string())
    });
    let original_job_id = wait_execution_job(&owner, deployment_id).await;
    let leased = nexora::runner::lease(&pool, tenant, runner_id)
        .await
        .unwrap()
        .expect("deployment job should be leased before restart");
    first_worker.abort();
    assert!(first_worker.await.unwrap_err().is_cancelled());

    let worker_pool = pool.clone();
    let worker_root = git_root.clone();
    let restarted = tokio::spawn(async move {
        nexora::worker::tick_deployments_tenant(&worker_pool, tenant, &worker_root)
            .await
            .map_err(|error| error.to_string())
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    let (current_job_id, attempt): (Uuid, i32) =
        sqlx::query_as("SELECT execution_job_id,execution_attempt FROM deployments WHERE id=$1")
            .bind(deployment_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(current_job_id, original_job_id, "重启不得创建新的执行任务");
    assert_eq!(attempt, leased.attempt, "重启不得增加部署尝试号");
    let jobs: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE id=$1")
        .bind(original_job_id)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(jobs, 1);
    let receipt = nexora::runner::attest_result(
        &leased,
        runner_id,
        json!({"adapter":"docker","exit_code":0,"stdout":"verified after restart"}),
    )
    .unwrap();
    assert!(
        nexora::runner::complete(
            &pool,
            tenant,
            runner_id,
            original_job_id,
            leased.lease_token,
            receipt,
        )
        .await
        .unwrap()
    );
    restarted.await.unwrap().unwrap();
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repository_id}/deployments/{deployment_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(detail["status"], "success", "{detail}");
    let deployed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='deployment.deployed'",
    )
    .bind(repository_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(deployed, 1, "同一有效回执只能产生一次正式成功事件");
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deployment_timeout_and_concurrent_lease_cannot_revive_expired_job() {
    let (app, pool, owner, work, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let (tenant, repository_id, runner_id, deployment_id) =
        create_runner_deployment(&app, &owner, &lin, "timeout-race", 1).await;
    let worker_pool = pool.clone();
    let worker_root = git_root.clone();
    let first_worker = tokio::spawn(async move {
        nexora::worker::tick_deployments_tenant(&worker_pool, tenant, &worker_root)
            .await
            .map_err(|error| error.to_string())
    });
    let job_id = wait_execution_job(&owner, deployment_id).await;
    first_worker.abort();
    assert!(first_worker.await.unwrap_err().is_cancelled());
    sqlx::query("UPDATE jobs SET created_at=now()-interval '2 seconds' WHERE id=$1")
        .bind(job_id)
        .execute(&owner)
        .await
        .unwrap();

    let lease_pool = pool.clone();
    let worker_pool = pool.clone();
    let worker_root = git_root.clone();
    let (leased, worker_result) = tokio::join!(
        async move { nexora::runner::lease(&lease_pool, tenant, runner_id).await },
        async move { nexora::worker::tick_deployments_tenant(&worker_pool, tenant, &worker_root).await }
    );
    assert!(leased.unwrap().is_none(), "到期任务不得在超时同时被领取");
    worker_result.unwrap();
    let (deployment_status, job_status): (String, String) = sqlx::query_as(
        "SELECT d.status,j.status FROM deployments d JOIN jobs j ON j.id=d.execution_job_id
         WHERE d.id=$1",
    )
    .bind(deployment_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(
        (deployment_status, job_status),
        ("failure".to_owned(), "cancelled".to_owned())
    );
    let deployed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='deployment.deployed'",
    )
    .bind(repository_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(deployed, 0);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
