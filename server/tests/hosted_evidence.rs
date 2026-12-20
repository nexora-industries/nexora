use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::path::Path;
use tokio::process::Command;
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
    let response = app.clone().oneshot(request).await.unwrap();
    let actual = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await
}

async fn login(app: &Router, tenant: &str, username: &str) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"tenant":tenant,"username":username,"password":"Nexora-demo-42"}).to_string(),
        ))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 200);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn task_by_node(
    app: &Router,
    cookie: &str,
    project: &str,
    instance: &str,
    node: &str,
) -> Option<(String, i32)> {
    let detail = get(
        app,
        cookie,
        &format!("projects/{project}/instances/{instance}"),
    )
    .await;
    detail["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| {
            task["node_key"] == node
                && matches!(task["status"].as_str(), Some("pending" | "claimed"))
        })
        .map(|task| {
            (
                task["id"].as_str().unwrap().to_owned(),
                task["version"].as_i64().unwrap() as i32,
            )
        })
}

#[tokio::test]
async fn formal_code_approval_requires_every_frozen_repository_and_live_link() {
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
        std::env::temp_dir().join(format!("nexora-evidence-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool,
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let platform = login(&app, "atlas", "lin").await;
    let tenant_code = format!("he{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":tenant_code,"name":"托管证据测试租户","administrator":{"name":"管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &tenant_code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let project = call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"托管证据门禁项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = project["project_id"].as_str().unwrap().to_owned();
    let mut repositories = Vec::new();
    for index in 0..2 {
        let path = format!("evidence-{index}-{}", Uuid::new_v4().simple());
        let repository = call(
            &app,
            &admin,
            "POST",
            "repositories",
            json!({"name":path,"path":path,"initialize_readme":false}),
            200,
        )
        .await;
        let repository_id = repository["repository_id"].as_str().unwrap().to_owned();
        call(
            &app,
            &admin,
            "POST",
            &format!("projects/{project_id}/repositories"),
            json!({"repository_id":repository_id,"target_branch":"main","require_hosted_evidence":true}),
            200,
        )
        .await;
        repositories.push(repository_id);
    }
    let defect = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/defects/records"),
        json!({"title":"缺少代码证据的缺陷","data":{"build":"100","severity":"一般"}}),
        200,
    )
    .await;
    let defect_id = defect["record_id"].as_str().unwrap().to_owned();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/defect_fix/instances"),
        json!({"record_ids":[defect_id]}),
        200,
    )
    .await;
    let instance_id = started["instance_id"].as_str().unwrap().to_owned();
    let fix_task = started["task_ids"][0].as_str().unwrap().to_owned();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{fix_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":defect_id,"expected_record_revision":1}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    let record_for_view = |view: &str| {
        detail["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["view_key"] == view)
            .unwrap()["record_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let review_id = record_for_view("code_reviews");
    let test_id = record_for_view("tests");
    for (node, record_id) in [("code_draft", &review_id), ("test_case_prepare", &test_id)] {
        let (task_id, version) = task_by_node(&app, &admin, &project_id, &instance_id, node)
            .await
            .unwrap();
        call(
            &app,
            &admin,
            "POST",
            &format!("projects/{project_id}/tasks/{task_id}/actions"),
            json!({"action":"submit","expected_task_version":version,"record_id":record_id,"expected_record_revision":1}),
            200,
        )
        .await;
    }
    sqlx::query("UPDATE records SET data=data||'{\"result\":\"通过\"}'::jsonb,revision=revision+1 WHERE id=$1")
        .bind(Uuid::parse_str(&review_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let (approval_task, approval_version) =
        task_by_node(&app, &admin, &project_id, &instance_id, "code_approve")
            .await
            .unwrap();
    let review_revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{review_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approval_task}/actions"),
        json!({"action":"approve","expected_task_version":approval_version,"record_id":review_id,"expected_record_revision":review_revision}),
        409,
    )
    .await;
    assert_eq!(blocked["code"], "hosted_evidence_blocked", "{blocked}");
    let blockers = blocked["blockers"].as_array().unwrap();
    assert_eq!(
        blockers.len(),
        2,
        "两个冻结的必需仓库都必须有证据：{blocked}"
    );
    assert!(
        task_by_node(&app, &admin, &project_id, &instance_id, "build_ready")
            .await
            .is_none()
    );

    call(
        &app,
        &admin,
        "DELETE",
        &format!("projects/{project_id}/repositories/{}", repositories[0]),
        Value::Null,
        200,
    )
    .await;
    let unlinked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approval_task}/actions"),
        json!({"action":"approve","expected_task_version":approval_version,"record_id":review_id,"expected_record_revision":review_revision}),
        409,
    )
    .await;
    assert!(
        unlinked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| { blocker.as_str().unwrap_or("").contains("必需关联已解除") })
    );
    assert!(
        task_by_node(&app, &admin, &project_id, &instance_id, "build_ready")
            .await
            .is_none()
    );
    let snapshots: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow_code_policies WHERE instance_id=$1")
            .bind(Uuid::parse_str(&instance_id).unwrap())
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(snapshots, 2);
    let _ = std::fs::remove_dir_all(&git_root);
}

fn git_ok(cwd: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

async fn link_code(
    app: &Router,
    cookie: &str,
    project_id: &str,
    record_id: &str,
    repository_id: &str,
    kind: &str,
    reference: &str,
) {
    call(
        app,
        cookie,
        "POST",
        &format!("projects/{project_id}/records/{record_id}/code-links"),
        json!({"repository_id":repository_id,"kind":kind,"reference":reference}),
        200,
    )
    .await;
}

fn has_blocker(response: &Value, text: &str) -> bool {
    response["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|blocker| blocker.as_str().unwrap_or("").contains(text))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn complete_hosted_evidence_chain_blocks_stale_versions_and_expired_artifacts() {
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
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&owner)
        .await
        .unwrap();
    let git_root = std::env::temp_dir().join(format!(
        "nexora-evidence-full-git-{}",
        Uuid::new_v4().simple()
    ));
    let work = std::env::temp_dir().join(format!(
        "nexora-evidence-full-work-{}",
        Uuid::new_v4().simple()
    ));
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
    let templates = get(&app, &lin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let project = call(
        &app,
        &lin,
        "POST",
        "projects",
        json!({"name":"完整托管证据链","template_id":template_id}),
        200,
    )
    .await;
    let project_id = project["project_id"].as_str().unwrap().to_owned();
    let path = format!("evidence-full-{}", Uuid::new_v4().simple());
    let repository = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repository_id = repository["repository_id"].as_str().unwrap().to_owned();
    let repository_uuid = Uuid::parse_str(&repository_id).unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/grants"),
        json!({"username":"chen","role":"maintainer"}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/repositories"),
        json!({"repository_id":repository_id,"target_branch":"main","require_hosted_evidence":true}),
        200,
    )
    .await;
    let rules = get(&app, &lin, &format!("repositories/{repository_id}/rules")).await;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repository_id}/rules"),
        json!({"version":rules["version"],"rules":[{"pattern":"main","rules":{
            "require_pr":true,"block_force":true,"block_delete":true,
            "required_approvals":1,"required_checks":["ci"],
            "allowed_merge_methods":["merge"]
        }}]}),
        200,
    )
    .await;
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"evidence-full"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let clone_url = repository["clone_url"].as_str().unwrap();
    let authenticated = format!(
        "http://token:{token}@{}",
        clone_url.strip_prefix("http://").unwrap()
    );
    let repo = work.join("repo");
    let clone = Command::new("git")
        .args(["clone", &authenticated, repo.to_str().unwrap()])
        .output()
        .await
        .unwrap();
    assert!(
        clone.status.success(),
        "{}",
        String::from_utf8_lossy(&clone.stderr)
    );

    // 一个目标分支错误的 PR 不能替代 main 上的证据。
    git_ok(&repo, &["checkout", "-b", "develop", "main"]);
    git_ok(&repo, &["push", "origin", "develop"]);
    git_ok(&repo, &["checkout", "-b", "feature/wrong-target"]);
    std::fs::write(repo.join("wrong.txt"), "wrong target\n").unwrap();
    git_ok(&repo, &["add", "wrong.txt"]);
    git_ok(&repo, &["commit", "-m", "错误目标分支"]);
    git_ok(&repo, &["push", "origin", "feature/wrong-target"]);
    let wrong_pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/pulls"),
        json!({"title":"错误目标分支","source_branch":"feature/wrong-target","target_branch":"develop"}),
        200,
    )
    .await;
    let wrong_number = wrong_pr["number"].as_i64().unwrap().to_string();

    git_ok(&repo, &["checkout", "-b", "feature/evidence", "main"]);
    std::fs::write(repo.join("evidence.txt"), "first\n").unwrap();
    git_ok(&repo, &["add", "evidence.txt"]);
    git_ok(&repo, &["commit", "-m", "托管证据第一版"]);
    git_ok(&repo, &["push", "origin", "feature/evidence"]);
    let pull = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/pulls"),
        json!({"title":"完整托管证据","source_branch":"feature/evidence","target_branch":"main"}),
        200,
    )
    .await;
    let number = pull["number"].as_i64().unwrap();
    let number_text = number.to_string();
    let first_head = git_ok(&repo, &["rev-parse", "HEAD"]);

    let defect = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/views/defects/records"),
        json!({"title":"完整证据链缺陷","data":{"build":"200","severity":"一般"}}),
        200,
    )
    .await;
    let defect_id = defect["record_id"].as_str().unwrap().to_owned();
    let started = call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/flows/defect_fix/instances"),
        json!({"record_ids":[defect_id]}),
        200,
    )
    .await;
    let instance_id = started["instance_id"].as_str().unwrap().to_owned();
    let fix_task = started["task_ids"][0].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("projects/{project_id}/tasks/{fix_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":defect_id,"expected_record_revision":1}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &lin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    let record_for_view = |view: &str| {
        detail["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|record| record["view_key"] == view)
            .unwrap()["record_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let review_id = record_for_view("code_reviews");
    let test_id = record_for_view("tests");
    for (node, record_id) in [("code_draft", &review_id), ("test_case_prepare", &test_id)] {
        let (task_id, version) = task_by_node(&app, &lin, &project_id, &instance_id, node)
            .await
            .unwrap();
        call(
            &app,
            &lin,
            "POST",
            &format!("projects/{project_id}/tasks/{task_id}/actions"),
            json!({"action":"submit","expected_task_version":version,"record_id":record_id,"expected_record_revision":1}),
            200,
        )
        .await;
    }
    sqlx::query("UPDATE records SET data=data||'{\"result\":\"通过\"}'::jsonb,revision=revision+1 WHERE id=$1")
        .bind(Uuid::parse_str(&review_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let (approval_task, approval_version) =
        task_by_node(&app, &lin, &project_id, &instance_id, "code_approve")
            .await
            .unwrap();
    let review_revision = get(
        &app,
        &lin,
        &format!("projects/{project_id}/records/{review_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let approval_path = format!("projects/{project_id}/tasks/{approval_task}/actions");
    let approval_body = json!({"action":"approve","expected_task_version":approval_version,"record_id":review_id,"expected_record_revision":review_revision});

    let missing = call(
        &app,
        &lin,
        "POST",
        &approval_path,
        approval_body.clone(),
        409,
    )
    .await;
    assert!(has_blocker(&missing, "缺少目标分支 main"), "{missing}");
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "build_ready")
            .await
            .is_none()
    );

    link_code(
        &app,
        &lin,
        &project_id,
        &defect_id,
        &repository_id,
        "pull_request",
        &wrong_number,
    )
    .await;
    let wrong_target = call(
        &app,
        &lin,
        "POST",
        &approval_path,
        approval_body.clone(),
        409,
    )
    .await;
    assert!(
        has_blocker(&wrong_target, "缺少目标分支 main"),
        "{wrong_target}"
    );
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "build_ready")
            .await
            .is_none()
    );

    link_code(
        &app,
        &lin,
        &project_id,
        &defect_id,
        &repository_id,
        "pull_request",
        &number_text,
    )
    .await;
    let unapproved = call(
        &app,
        &lin,
        "POST",
        &approval_path,
        approval_body.clone(),
        409,
    )
    .await;
    assert!(has_blocker(&unapproved, "独立批准"), "{unapproved}");
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "build_ready")
            .await
            .is_none()
    );

    call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repository_id}/pulls/{number}/reviews"),
        json!({"verdict":"approve","body":"第一版批准"}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/checks"),
        json!({"name":"ci","head_oid":first_head,"status":"completed","conclusion":"success","source":"test"}),
        200,
    )
    .await;

    // 评审后追加提交使关联和上一轮批准同时失效。
    std::fs::write(repo.join("evidence.txt"), "first\nsecond\n").unwrap();
    git_ok(&repo, &["add", "evidence.txt"]);
    git_ok(&repo, &["commit", "-m", "评审后追加提交"]);
    git_ok(&repo, &["push", "origin", "feature/evidence"]);
    let current = get(
        &app,
        &lin,
        &format!("repositories/{repository_id}/pulls/{number}"),
    )
    .await;
    let second_head = current["head_oid"].as_str().unwrap().to_owned();
    assert_ne!(first_head, second_head);
    let stale = call(
        &app,
        &lin,
        "POST",
        &approval_path,
        approval_body.clone(),
        409,
    )
    .await;
    assert!(has_blocker(&stale, "关联提交已过期"), "{stale}");
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "build_ready")
            .await
            .is_none()
    );

    link_code(
        &app,
        &lin,
        &project_id,
        &defect_id,
        &repository_id,
        "pull_request",
        &number_text,
    )
    .await;
    call(
        &app,
        &chen,
        "POST",
        &format!("repositories/{repository_id}/pulls/{number}/reviews"),
        json!({"verdict":"approve","body":"当前提交批准"}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/checks"),
        json!({"name":"ci","head_oid":second_head,"status":"completed","conclusion":"success","source":"test"}),
        200,
    )
    .await;
    call(&app, &lin, "POST", &approval_path, approval_body, 200).await;
    let (build_task, build_version) =
        task_by_node(&app, &lin, &project_id, &instance_id, "build_ready")
            .await
            .expect("有效评审证据应允许进入构建提测");
    let detail = get(
        &app,
        &lin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    let build_record_id = detail["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["view_key"] == "builds")
        .unwrap()["record_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let build_path = format!("projects/{project_id}/tasks/{build_task}/actions");
    let build_body = json!({"action":"submit","expected_task_version":build_version,"record_id":build_record_id,"expected_record_revision":1});

    let not_merged = call(&app, &lin, "POST", &build_path, build_body.clone(), 409).await;
    assert!(has_blocker(&not_merged, "已合并"), "{not_merged}");
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "test_retest")
            .await
            .is_none()
    );

    let merged = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/pulls/{number}/merge"),
        json!({"method":"merge"}),
        200,
    )
    .await;
    let merged_oid = merged["merged_oid"].as_str().unwrap().to_owned();
    let no_build = call(&app, &lin, "POST", &build_path, build_body.clone(), 409).await;
    assert!(has_blocker(&no_build, "成功构建"), "{no_build}");
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "test_retest")
            .await
            .is_none()
    );

    let yaml = r#"
name: delivery
on:
  manual: true
jobs:
  package:
    script: |
      mkdir -p out
      echo verified > out/delivery.txt
    artifacts:
      - out/delivery.txt
"#;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repository_id}/pipelines/delivery"),
        json!({"yaml":yaml}),
        200,
    )
    .await;
    let run = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/pipelines/delivery/runs"),
        json!({"ref":"main","commit_oid":merged_oid}),
        200,
    )
    .await;
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    let mut run_detail = Value::Null;
    for _ in 0..40 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        run_detail = get(
            &app,
            &lin,
            &format!("repositories/{repository_id}/runs/{run_id}"),
        )
        .await;
        if run_detail["status"] == "success" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(run_detail["status"], "success", "{run_detail}");
    assert_eq!(run_detail["commit_oid"], merged_oid);
    let artifact_id = run_detail["artifacts"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        !run_detail["artifacts"][0]["sha256"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );
    link_code(
        &app,
        &lin,
        &project_id,
        &defect_id,
        &repository_id,
        "build",
        &run_id,
    )
    .await;

    sqlx::query("UPDATE pipeline_artifacts SET expires_at=now()-interval '1 second' WHERE id=$1")
        .bind(Uuid::parse_str(&artifact_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let expired = call(&app, &lin, "POST", &build_path, build_body.clone(), 409).await;
    assert!(has_blocker(&expired, "有效制品摘要"), "{expired}");
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "test_retest")
            .await
            .is_none()
    );

    sqlx::query("UPDATE pipeline_artifacts SET expires_at=NULL WHERE id=$1")
        .bind(Uuid::parse_str(&artifact_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    call(&app, &lin, "POST", &build_path, build_body, 200).await;
    assert!(
        task_by_node(&app, &lin, &project_id, &instance_id, "test_retest")
            .await
            .is_some(),
        "完整且有效的证据链应创建复测任务"
    );
    let success_runs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pipeline_runs WHERE repository_id=$1 AND status='success'",
    )
    .bind(repository_uuid)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(success_runs, 1, "失败预检不得创建额外构建");
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
