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

fn create_branch_commit(repo: &std::path::Path, branch: &str, file: &str) {
    let fetch = Command::new("git")
        .current_dir(repo)
        .args(["fetch", "origin"])
        .output()
        .unwrap();
    assert!(
        fetch.status.success(),
        "{}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    let checkout = Command::new("git")
        .current_dir(repo)
        .args(["checkout", "-b", branch, "origin/main"])
        .output()
        .unwrap();
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );
    if let Some(parent) = repo.join(file).parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(repo.join(file), format!("{branch}\n")).unwrap();
    for args in [
        vec!["add", file],
        vec!["commit", "-m", branch],
        vec!["push", "origin", branch],
    ] {
        let output = Command::new("git")
            .current_dir(repo)
            .args(args)
            .env("GIT_AUTHOR_NAME", "测试作者")
            .env("GIT_AUTHOR_EMAIL", "author@example.test")
            .env("GIT_COMMITTER_NAME", "测试作者")
            .env("GIT_COMMITTER_EMAIL", "author@example.test")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

async fn create_pr(
    app: &Router,
    cookie: &str,
    repo_id: &str,
    repo_dir: &std::path::Path,
    branch: &str,
) -> (i32, String) {
    create_branch_commit(repo_dir, branch, &format!("{branch}.txt"));
    let pr = call(
        app,
        cookie,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({
            "title":format!("自动合并 {branch}"),
            "source_branch":branch,
            "target_branch":"main",
        }),
        200,
    )
    .await;
    (
        pr["number"].as_i64().unwrap() as i32,
        pr["number"].to_string(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn auto_merge_merges_ready_pr_and_waits_when_blocked() {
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
        std::env::temp_dir().join(format!("nexora-automerge-git-{}", Uuid::new_v4().simple()));
    let work =
        std::env::temp_dir().join(format!("nexora-automerge-work-{}", Uuid::new_v4().simple()));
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
        .fetch_one(&owner)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("automerge-{}", &Uuid::new_v4().simple().to_string()[..8]);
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
        json!({"name":"auto-merge"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let repo_dir = work.join("repo");
    let rest = clone_url.strip_prefix("http://").unwrap();
    let clone = Command::new("git")
        .args([
            "clone",
            &format!("http://token:{token}@{rest}"),
            repo_dir.to_str().unwrap(),
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        clone.status.success(),
        "{}",
        String::from_utf8_lossy(&clone.stderr)
    );
    let (_number, number) = create_pr(&app, &lin, &repo_id, &repo_dir, "feature/auto").await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{number}/auto-merge"),
        json!({"enabled":true,"method":"merge"}),
        200,
    )
    .await;
    nexora::worker::tick_auto_merge_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let merged = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(merged["state"], "merged", "{merged}");
    assert_eq!(merged["auto_merge"], false);
    assert_eq!(merged["auto_merge_error"], "");
    // 启用后若已有阻塞项（这里要求 1 个批准），保持自动合并并记录原因。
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
                "allowed_merge_methods":["merge","squash","rebase"]
            }}]
        }),
        200,
    )
    .await;
    let (_blocked_number, blocked_number) =
        create_pr(&app, &lin, &repo_id, &repo_dir, "feature/auto-blocked").await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{blocked_number}/auto-merge"),
        json!({"enabled":true,"method":"merge"}),
        200,
    )
    .await;
    nexora::worker::tick_auto_merge_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let blocked = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{blocked_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(blocked["state"], "open");
    assert_eq!(blocked["auto_merge"], true);
    assert!(
        !blocked["auto_merge_error"]
            .as_str()
            .unwrap_or("")
            .is_empty(),
        "{blocked}"
    );
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{blocked_number}/auto-merge"),
        json!({"enabled":false}),
        200,
    )
    .await;
    let disabled = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{blocked_number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(disabled["auto_merge"], false);
    assert_eq!(disabled["auto_merge_error"], "");

    // Git update-ref 和业务提交已成功，但最终成功落账被故障注入阻止：
    // 操作必须保持 pending，并由恢复流程补齐下游，且不能重复合并或建事件。
    let rules = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/rules"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/rules"),
        json!({"version":rules["version"],"rules":[]}),
        200,
    )
    .await;
    let (recovery_number, recovery_number_text) =
        create_pr(&app, &lin, &repo_id, &repo_dir, "feature/recovery").await;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION test_fail_merge_finalization() RETURNS trigger
         LANGUAGE plpgsql AS $$ BEGIN
           IF NEW.operation='merge' AND NEW.status='succeeded' THEN
             RAISE EXCEPTION 'injected merge finalization failure';
           END IF;
           RETURN NEW;
         END $$;
         CREATE TRIGGER test_fail_merge_finalization BEFORE UPDATE ON ref_operations
         FOR EACH ROW EXECUTE FUNCTION test_fail_merge_finalization()",
    )
    .execute(&owner)
    .await
    .unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{recovery_number_text}/merge"),
        json!({"method":"merge"}),
        200,
    )
    .await;
    let pending: (String, i64) = sqlx::query_as(
        "SELECT p.state,count(o.id) FROM pull_requests p
         JOIN ref_operations o ON o.tenant_id=p.tenant_id AND o.repository_id=p.repository_id
           AND o.operation='merge' AND o.status='pending'
           AND o.detail->>'pull_request_number'=$2::text
         WHERE p.repository_id=$1 AND p.number=$2
         GROUP BY p.state",
    )
    .bind(Uuid::parse_str(&repo_id).unwrap())
    .bind(recovery_number)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(pending, ("merged".to_owned(), 1));
    sqlx::raw_sql(
        "DROP TRIGGER test_fail_merge_finalization ON ref_operations;
         DROP FUNCTION test_fail_merge_finalization()",
    )
    .execute(&owner)
    .await
    .unwrap();
    nexora::worker::tick_auto_merge_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let recovered = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{recovery_number_text}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(recovered["state"], "merged", "{recovered}");
    let merged_oid = recovered["merged_oid"].as_str().unwrap().to_owned();
    let event_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='pull_request.merged'
           AND payload->>'number'=$2::text",
    )
    .bind(Uuid::parse_str(&repo_id).unwrap())
    .bind(recovery_number)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(event_count, 1, "恢复不得重复生成合并事件");
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls/{recovery_number_text}/merge"),
        json!({"method":"merge"}),
        409,
    )
    .await;
    let after_repeated = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/pulls/{recovery_number_text}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(after_repeated["merged_oid"], merged_oid);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
