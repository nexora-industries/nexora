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

async fn call_with(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
    headers: &[(&str, &str)],
) -> Value {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = builder.body(Body::from(body.to_string())).unwrap();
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

async fn call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
) -> Value {
    call_with(app, cookie, method, path, body, status, &[]).await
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
        std::env::temp_dir().join(format!("nexora-collab-test-{}", Uuid::new_v4().simple()));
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
    (app, owner, git_root, String::new())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issues_pull_request_review_and_merge() {
    let (app, _owner, git_root, _) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let chen = login(&app, "atlas", "chen").await;
    let work = std::env::temp_dir().join(format!("nexora-collab-work-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let path = format!("collab-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
        json!({"name": "collab"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let url = auth_url(clone_url, &token);
    let repo = work.join("repo");
    git_ok(&work, &["clone", &url, repo.to_str().unwrap()]);
    // 先在目标分支上准备 CODEOWNERS：代码负责人规则读取目标分支上的文件。
    git_ok(&repo, &["checkout", "-b", "chore/codeowners"]);
    std::fs::write(repo.join("CODEOWNERS"), "feature.txt @chen\n").unwrap();
    git_ok(&repo, &["add", "CODEOWNERS"]);
    git_ok(&repo, &["commit", "-m", "配置代码负责人"]);
    git_ok(&repo, &["push", "origin", "chore/codeowners"]);
    let codeowners_pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({
            "title":"配置代码负责人",
            "source_branch":"chore/codeowners",
            "target_branch":"main",
        }),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!(
            "repositories/{repo_id}/pulls/{}/merge",
            codeowners_pr["number"].as_i64().unwrap()
        ),
        json!({"method":"merge"}),
        200,
    )
    .await;
    git_ok(&repo, &["fetch", "origin"]);
    git_ok(&repo, &["checkout", "-b", "feature/demo", "origin/main"]);
    std::fs::write(repo.join("feature.txt"), "demo\n").unwrap();
    git_ok(&repo, &["add", "feature.txt"]);
    git_ok(&repo, &["commit", "-m", "实现演示功能"]);
    git_ok(&repo, &["push", "origin", "feature/demo"]);
    // 里程碑与议题。
    let milestone = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/milestones"),
        json!({"title": "v1.0", "description": "首个版本", "due_on": "2026-12-31"}),
        200,
    )
    .await;
    let milestone_id = milestone["milestone_id"].as_str().unwrap();
    let issue = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({
            "title":"混选未授权部门仍可导出",
            "body":"尝试复现",
            "kind":"bug",
            "labels":["权限","回归"],
            "assignee":"chen",
            "milestone_id":milestone_id,
            "source_path":"README.md",
            "source_line":1,
        }),
        200,
    )
    .await;
    assert_eq!(issue["number"], 1);
    let issue_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issues/1"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(issue_detail["assignee_username"], "chen");
    assert_eq!(issue_detail["milestone_title"], "v1.0");
    assert_eq!(issue_detail["labels"][0], "权限");
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues/1/comments"),
        json!({"body":"已定位到导出范围计算"}),
        200,
    )
    .await;
    let issue_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issues/1"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(issue_detail["comment_count"], 1);
    // 合并请求与幂等。
    let pr_body = json!({
        "title":"修复混选未授权部门仍可导出",
        "body":"Closes #1\n补充回归测试",
        "source_branch":"feature/demo",
        "target_branch":"main",
        "reviewers":["chen"],
    });
    let create_headers = [("Idempotency-Key", "create-pr-1")];
    let pr = call_with(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        pr_body.clone(),
        200,
        &create_headers,
    )
    .await;
    let pr_number = pr["number"].as_i64().unwrap();
    let replay = call_with(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        pr_body.clone(),
        200,
        &create_headers,
    )
    .await;
    assert_eq!(pr["request_id"], replay["request_id"]);
    assert_eq!(pr["number"], replay["number"]);
    call_with(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({"title":"different", "source_branch":"feature/demo", "target_branch":"main"}),
        409,
        &create_headers,
    )
    .await;
    // 要求 1 个批准与必需检查。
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
            "rules":[{"pattern":"main","rules":{
                "require_pr":true,
                "block_force":true,
                "block_delete":true,
                "required_approvals":1,
                "required_checks":["unit"],
                "require_codeowners":true,
                "allowed_merge_methods":["merge","squash","rebase"]
            }}]
        }),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/grants"),
        json!({"username":"chen","role":"developer","review_eligible":true}),
        200,
    )
    .await;
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{pr_number}"),
        json!({}),
        200,
    )
    .await;
    let head_oid = detail["head_oid"].as_str().unwrap().to_owned();
    let base_oid = detail["base_oid"].as_str().unwrap().to_owned();
    assert_eq!(detail["mergeable"], false);
    assert!(
        detail["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "required_approvals")
    );
    let diff = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{pr_number}/diff"),
        json!({}),
        200,
    )
    .await;
    assert!(!diff["diff"].as_str().unwrap_or("").is_empty());
    let file_path = diff["files"][0].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/files/view"),
        json!({"path":file_path,"viewed":true}),
        200,
    )
    .await;
    let diff_after_view = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{pr_number}/diff"),
        json!({}),
        200,
    )
    .await;
    assert!(
        diff_after_view["viewed"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == file_path.as_str())
    );
    // 无批准时合并被阻止。
    let merge_body = json!({
        "method":"merge",
        "expected_head_oid":head_oid,
        "expected_base_oid":base_oid,
        "delete_source_branch":true,
    });
    let blocked = call_with(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/merge"),
        merge_body.clone(),
        409,
        &[("Idempotency-Key", "merge-1")],
    )
    .await;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "required_approvals")
    );
    // 作者不能自评；具有评审资格的非作者可以要求修改，之后转为批准。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/reviews"),
        json!({"verdict":"approve"}),
        403,
    )
    .await;
    let changes = call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/reviews"),
        json!({"verdict":"request_changes","body":"请补充权限校验说明"}),
        200,
    )
    .await;
    assert_eq!(changes["approvals_count"], 0);
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{pr_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(detail["changes_requested"], true);
    let approved = call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/reviews"),
        json!({"verdict":"approve","body":"已复核"}),
        200,
    )
    .await;
    assert_eq!(approved["approvals_count"], 1);
    // 行级阻塞意见必须明确解决。
    let comment = call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/comments"),
        json!({
            "path":"feature.txt",
            "side":"new",
            "start_line":1,
            "end_line":1,
            "body":"这里需要更清晰的命名",
            "blocking":true,
        }),
        200,
    )
    .await;
    let comment_id = comment["comment_id"].as_str().unwrap();
    let blocked = call_with(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/merge"),
        merge_body.clone(),
        409,
        &[("Idempotency-Key", "merge-1")],
    )
    .await;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "unresolved_comments")
    );
    call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/comments/{comment_id}/resolve"),
        json!({"resolution_note":"已改名并复核"}),
        200,
    )
    .await;
    // 必需检查通过后可合并。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/checks"),
        json!({
            "name":"unit",
            "head_oid":head_oid,
            "status":"completed",
            "conclusion":"success",
            "source":"local-ci",
        }),
        200,
    )
    .await;
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{pr_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(
        detail["mergeable"], true,
        "blockers: {}",
        detail["blockers"]
    );
    let merged = call_with(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/merge"),
        merge_body.clone(),
        200,
        &[("Idempotency-Key", "merge-1")],
    )
    .await;
    assert_eq!(merged["state"], "merged");
    let replay = call_with(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{pr_number}/merge"),
        merge_body.clone(),
        200,
        &[("Idempotency-Key", "merge-1")],
    )
    .await;
    assert_eq!(merged["merged_oid"], replay["merged_oid"]);
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{pr_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(detail["state"], "merged");
    assert!(!detail["merged_oid"].is_null());
    let issue = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issues/1"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(issue["state"], "closed");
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
        !branches
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch["name"] == "feature/demo")
    );
    // 新提交使旧批准失效并产生新评审轮次。
    git_ok(&repo, &["checkout", "main"]);
    git_ok(&repo, &["pull", "--ff-only"]);
    git_ok(&repo, &["checkout", "-b", "feature/stale"]);
    std::fs::write(repo.join("stale.txt"), "one\n").unwrap();
    git_ok(&repo, &["add", "stale.txt"]);
    git_ok(&repo, &["commit", "-m", "第一版改动"]);
    git_ok(&repo, &["push", "origin", "feature/stale"]);
    let second = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({
            "title":"需要再次确认的改动",
            "source_branch":"feature/stale",
            "target_branch":"main",
            "reviewers":["chen"],
        }),
        200,
    )
    .await;
    let second_number = second["number"].as_i64().unwrap();
    let approved = call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repo_id}/pulls/{second_number}/reviews"),
        json!({"verdict":"approve"}),
        200,
    )
    .await;
    assert_eq!(approved["approvals_count"], 1);
    std::fs::write(repo.join("stale.txt"), "one\ntwo\n").unwrap();
    git_ok(&repo, &["add", "stale.txt"]);
    git_ok(&repo, &["commit", "-m", "补交变更"]);
    git_ok(&repo, &["push", "origin", "feature/stale"]);
    let stale_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{second_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(stale_detail["approvals_count"], 0);
    assert_eq!(stale_detail["rounds"].as_array().unwrap().len(), 2);
    assert!(
        stale_detail["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "required_approvals")
    );
    // 合并方式：Squash 推进目标分支，Rebase 将变基后的提交落到已前进的目标分支。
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
            "rules":[{"pattern":"main","rules":{
                "require_pr":true,
                "block_force":true,
                "block_delete":true,
                "allowed_merge_methods":["merge","squash","rebase"]
            }}]
        }),
        200,
    )
    .await;
    git_ok(&repo, &["fetch", "origin"]);
    git_ok(&repo, &["checkout", "-b", "feature/other", "origin/main"]);
    std::fs::write(repo.join("other.txt"), "other\n").unwrap();
    git_ok(&repo, &["add", "other.txt"]);
    git_ok(&repo, &["commit", "-m", "其他改动"]);
    git_ok(&repo, &["push", "origin", "feature/other"]);
    git_ok(&repo, &["checkout", "-b", "feature/rebase", "origin/main"]);
    std::fs::write(repo.join("rebase.txt"), "rebase\n").unwrap();
    git_ok(&repo, &["add", "rebase.txt"]);
    git_ok(&repo, &["commit", "-m", "变基改动"]);
    git_ok(&repo, &["push", "origin", "feature/rebase"]);
    let squash_pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({"title":"其他改动","source_branch":"feature/other","target_branch":"main"}),
        200,
    )
    .await;
    let rebase_pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({"title":"变基改动","source_branch":"feature/rebase","target_branch":"main"}),
        200,
    )
    .await;
    let squash_number = squash_pr["number"].as_i64().unwrap();
    let rebase_number = rebase_pr["number"].as_i64().unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{squash_number}/merge"),
        json!({"method":"squash"}),
        200,
    )
    .await;
    let rebase_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{rebase_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(rebase_detail["rounds"].as_array().unwrap().len(), 2);
    assert_eq!(
        rebase_detail["mergeable"], true,
        "{}",
        rebase_detail["blockers"]
    );
    let rebased = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{rebase_number}/merge"),
        json!({"method":"rebase"}),
        200,
    )
    .await;
    assert_eq!(rebased["state"], "merged");
    git_ok(&repo, &["fetch", "origin"]);
    let rebase_file = run_git(&repo, &["show", "origin/main:rebase.txt"]);
    assert!(rebase_file.status.success());
    // 草稿、关闭与重开。
    git_ok(&repo, &["checkout", "-b", "feature/draft", "origin/main"]);
    std::fs::write(repo.join("draft.txt"), "draft\n").unwrap();
    git_ok(&repo, &["add", "draft.txt"]);
    git_ok(&repo, &["commit", "-m", "草稿改动"]);
    git_ok(&repo, &["push", "origin", "feature/draft"]);
    let draft_pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({"title":"草稿改动","source_branch":"feature/draft","target_branch":"main","draft":true}),
        200,
    )
    .await;
    let draft_number = draft_pr["number"].as_i64().unwrap();
    let draft_blocked = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{draft_number}/merge"),
        json!({"method":"merge"}),
        409,
    )
    .await;
    assert!(
        draft_blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "draft")
    );
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}/pulls/{draft_number}"),
        json!({"draft":false}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{draft_number}/close"),
        json!({}),
        200,
    )
    .await;
    let closed = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{draft_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(closed["state"], "closed");
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{draft_number}/reopen"),
        json!({}),
        200,
    )
    .await;
    let reopened = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{draft_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(reopened["state"], "open");
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn issue_templates_can_be_managed_by_maintainers() {
    let (app, _owner, git_root, _) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("tpl-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let created_template = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issue-templates"),
        json!({
            "name":"缺陷模板",
            "kind":"bug",
            "title":"[缺陷] ",
            "body":"复现步骤：\n",
            "labels":["回归","待确认"]
        }),
        200,
    )
    .await;
    assert!(
        created_template["request_id"].is_string()
            || created_template["id"].is_string()
            || created_template.is_null()
    );
    let list = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issue-templates"),
        json!({}),
        200,
    )
    .await;
    let template = list
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "缺陷模板")
        .expect("模板应出现在列表中");
    let template_id = template["id"].as_str().unwrap().to_owned();
    assert_eq!(template["kind"], "bug");
    assert_eq!(template["labels"], json!(["回归", "待确认"]));
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}/issue-templates/{template_id}"),
        json!({"title":"[缺陷] 修复", "kind":"suggestion"}),
        200,
    )
    .await;
    let updated = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issue-templates"),
        json!({}),
        200,
    )
    .await;
    let updated_template = updated
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == template_id.as_str())
        .unwrap();
    assert_eq!(updated_template["title"], "[缺陷] 修复");
    assert_eq!(updated_template["kind"], "suggestion");
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{repo_id}/issue-templates/{template_id}"),
        json!({}),
        200,
    )
    .await;
    let after = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issue-templates"),
        json!({}),
        200,
    )
    .await;
    assert!(
        after
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != template_id.as_str())
    );
    let _ = std::fs::remove_dir_all(&git_root);
}
