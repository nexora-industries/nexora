use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::path::Path;
use tower::ServiceExt;
use uuid::Uuid;

const ZERO: &str = "0000000000000000000000000000000000000000";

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

async fn login(app: &Router) -> String {
    let request = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"tenant":"atlas","username":"lin","password":"Nexora-demo-42"}).to_string(),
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

fn bare_ok(bare: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(bare)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "bare git {args:?} failed: {}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

async fn insert_intent(
    owner: &PgPool,
    repository_id: Uuid,
    actor: Uuid,
    reference: &str,
    old_oid: &str,
    new_oid: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO ref_operations(tenant_id,repository_id,request_id,actor_membership_id,
           credential_kind,operation,status,ref_name,old_oid,new_oid,detail)
         SELECT tenant_id,id,$2,$3,'session','push','pending',$4,$5,$6,'{}'::jsonb
         FROM repositories WHERE id=$1 RETURNING id",
    )
    .bind(repository_id)
    .bind(Uuid::new_v4())
    .bind(actor)
    .bind(reference)
    .bind(old_oid)
    .bind(new_oid)
    .fetch_one(owner)
    .await
    .unwrap()
}

async fn operation_status(owner: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM ref_operations WHERE id=$1")
        .bind(id)
        .fetch_one(owner)
        .await
        .unwrap()
}

async fn event_count(owner: &PgPool, repository_id: Uuid, reference: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='push' AND payload->>'ref'=$2",
    )
    .bind(repository_id)
    .bind(reference)
    .fetch_one(owner)
    .await
    .unwrap()
}

async fn run_count(owner: &PgPool, repository_id: Uuid, branch: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM pipeline_runs WHERE repository_id=$1 AND branch=$2")
        .bind(repository_id)
        .bind(branch)
        .fetch_one(owner)
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ref_recovery_covers_interruptions_downstream_retries_and_unexpected_values() {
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
    let actor: Uuid = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
         WHERE m.tenant_id=$1 AND u.username='lin'",
    )
    .bind(tenant)
    .fetch_one(&owner)
    .await
    .unwrap();
    let git_root =
        std::env::temp_dir().join(format!("nexora-ref-recovery-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!(
        "nexora-ref-recovery-work-{}",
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
    let lin = login(&app).await;
    let path = format!("ref-recovery-{}", Uuid::new_v4().simple());
    let repository = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repository_id = Uuid::parse_str(repository["repository_id"].as_str().unwrap()).unwrap();
    let bare = git_root
        .join(tenant.to_string())
        .join(format!("{repository_id}.git"));
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"ref-recovery"}),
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
    git_ok(&work, &["clone", &authenticated, repo.to_str().unwrap()]);
    git_ok(&repo, &["config", "user.name", "恢复测试"]);
    git_ok(&repo, &["config", "user.email", "recovery@example.test"]);
    std::fs::write(repo.join("first.txt"), "first\n").unwrap();
    git_ok(&repo, &["add", "first.txt"]);
    git_ok(&repo, &["commit", "-m", "第一候选提交"]);
    let first = git_ok(&repo, &["rev-parse", "HEAD"]);
    git_ok(&repo, &["push", "origin", "HEAD:refs/heads/after"]);
    let pull = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repository_id}/pulls"),
        json!({"title":"推送恢复刷新 PR","source_branch":"after","target_branch":"main"}),
        200,
    )
    .await;
    let pull_id: Uuid =
        sqlx::query_scalar("SELECT id FROM pull_requests WHERE repository_id=$1 AND number=$2")
            .bind(repository_id)
            .bind(pull["number"].as_i64().unwrap() as i32)
            .fetch_one(&owner)
            .await
            .unwrap();
    std::fs::write(repo.join("second.txt"), "second\n").unwrap();
    git_ok(&repo, &["add", "second.txt"]);
    git_ok(&repo, &["commit", "-m", "第二候选提交"]);
    let second = git_ok(&repo, &["rev-parse", "HEAD"]);
    git_ok(&repo, &["push", "origin", "HEAD:refs/heads/storage"]);

    let yaml = r#"
name: recovery
on:
  push:
    branches: [after, event, build]
jobs:
  build:
    run: echo recovered
"#;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repository_id}/pipelines/recovery"),
        json!({"yaml":yaml}),
        200,
    )
    .await;

    let after_events_before = event_count(&owner, repository_id, "refs/heads/after").await;
    // 更新前中断：实际仍是旧值，只能落失败，不得生成成功事件或构建。
    let before = insert_intent(
        &owner,
        repository_id,
        actor,
        "refs/heads/before",
        ZERO,
        &first,
    )
    .await;
    // 更新后、结果提交前中断：恢复应刷新 PR、补事件并触发一次构建。
    bare_ok(&bare, &["update-ref", "refs/heads/after", &second, &first]);
    let after = insert_intent(
        &owner,
        repository_id,
        actor,
        "refs/heads/after",
        &first,
        &second,
    )
    .await;
    // 实际已是第三值：进入待核对，绝不反向改写。
    bare_ok(
        &bare,
        &["update-ref", "refs/heads/uncertain", &second, ZERO],
    );
    let uncertain = insert_intent(
        &owner,
        repository_id,
        actor,
        "refs/heads/uncertain",
        ZERO,
        &first,
    )
    .await;
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    assert_eq!(operation_status(&owner, before).await, "failed");
    assert_eq!(operation_status(&owner, after).await, "succeeded");
    assert_eq!(operation_status(&owner, uncertain).await, "uncertain");
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/before").await,
        0
    );
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/after").await,
        after_events_before + 1
    );
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/uncertain").await,
        0
    );
    assert_eq!(run_count(&owner, repository_id, "after").await, 1);
    assert_eq!(
        bare_ok(&bare, &["rev-parse", "refs/heads/uncertain"]),
        second
    );
    let (head, round_head): (String, String) = sqlx::query_as(
        "SELECT p.head_oid,(SELECT rr.head_oid FROM review_rounds rr
           WHERE rr.pull_request_id=p.id ORDER BY rr.round DESC LIMIT 1)
         FROM pull_requests p WHERE p.id=$1",
    )
    .bind(pull_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!((head, round_head), (second.clone(), second.clone()));

    // 重复恢复和重复完成不得重复事件或构建。
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/after").await,
        after_events_before + 1
    );
    assert_eq!(run_count(&owner, repository_id, "after").await, 1);

    // 事件发布前失败：事务回滚且保持 pending，撤销故障后可重试。
    bare_ok(&bare, &["update-ref", "refs/heads/event", &first, ZERO]);
    let event = insert_intent(
        &owner,
        repository_id,
        actor,
        "refs/heads/event",
        ZERO,
        &first,
    )
    .await;
    sqlx::raw_sql(
        "CREATE FUNCTION test_fail_recovery_event() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'injected event failure'; END $$;
         CREATE TRIGGER test_fail_recovery_event BEFORE INSERT ON repository_events
         FOR EACH ROW WHEN (NEW.kind='push' AND NEW.payload->>'ref'='refs/heads/event')
         EXECUTE FUNCTION test_fail_recovery_event()",
    )
    .execute(&owner)
    .await
    .unwrap();
    assert!(
        nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
            .await
            .is_err()
    );
    assert_eq!(operation_status(&owner, event).await, "pending");
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/event").await,
        0
    );
    assert_eq!(run_count(&owner, repository_id, "event").await, 0);
    sqlx::raw_sql(
        "DROP TRIGGER test_fail_recovery_event ON repository_events;
         DROP FUNCTION test_fail_recovery_event()",
    )
    .execute(&owner)
    .await
    .unwrap();
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    assert_eq!(operation_status(&owner, event).await, "succeeded");
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/event").await,
        1
    );
    assert_eq!(run_count(&owner, repository_id, "event").await, 1);

    // 构建触发失败同样可重试；事件与操作最终状态不会部分提交。
    bare_ok(&bare, &["update-ref", "refs/heads/build", &first, ZERO]);
    let build = insert_intent(
        &owner,
        repository_id,
        actor,
        "refs/heads/build",
        ZERO,
        &first,
    )
    .await;
    sqlx::raw_sql(
        "CREATE FUNCTION test_fail_recovery_build() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'injected build failure'; END $$;
         CREATE TRIGGER test_fail_recovery_build BEFORE INSERT ON pipeline_runs
         FOR EACH ROW WHEN (NEW.branch='build') EXECUTE FUNCTION test_fail_recovery_build()",
    )
    .execute(&owner)
    .await
    .unwrap();
    assert!(
        nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
            .await
            .is_err()
    );
    assert_eq!(operation_status(&owner, build).await, "pending");
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/build").await,
        0
    );
    assert_eq!(run_count(&owner, repository_id, "build").await, 0);
    sqlx::raw_sql(
        "DROP TRIGGER test_fail_recovery_build ON pipeline_runs;
         DROP FUNCTION test_fail_recovery_build()",
    )
    .execute(&owner)
    .await
    .unwrap();
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    assert_eq!(operation_status(&owner, build).await, "succeeded");
    assert_eq!(
        event_count(&owner, repository_id, "refs/heads/build").await,
        1
    );
    assert_eq!(run_count(&owner, repository_id, "build").await, 1);
    assert_eq!(
        bare_ok(&bare, &["rev-parse", "refs/heads/uncertain"]),
        second
    );

    // 初始化引用已写入、事件尚未落账时保持隔离；恢复后才解除归档。
    sqlx::raw_sql(
        "CREATE FUNCTION test_fail_initialize_event() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'injected initialize event failure'; END $$;
         CREATE TRIGGER test_fail_initialize_event BEFORE INSERT ON repository_events
         FOR EACH ROW WHEN (NEW.kind='repository.initialize')
         EXECUTE FUNCTION test_fail_initialize_event()",
    )
    .execute(&owner)
    .await
    .unwrap();
    let initialize_path = format!("initialize-recovery-{}", Uuid::new_v4().simple());
    call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":initialize_path,"path":initialize_path,"initialize_readme":true}),
        500,
    )
    .await;
    let initialize_repo: Uuid = sqlx::query_scalar("SELECT id FROM repositories WHERE path=$1")
        .bind(&initialize_path)
        .fetch_one(&owner)
        .await
        .unwrap();
    let initialize_op: Uuid = sqlx::query_scalar(
        "SELECT id FROM ref_operations
         WHERE repository_id=$1 AND operation='repository.initialize'",
    )
    .bind(initialize_repo)
    .fetch_one(&owner)
    .await
    .unwrap();
    let initialize_bare = git_root
        .join(tenant.to_string())
        .join(format!("{initialize_repo}.git"));
    assert!(bare_ok(&initialize_bare, &["rev-parse", "refs/heads/main"]).len() >= 40);
    assert_eq!(operation_status(&owner, initialize_op).await, "pending");
    let archived: bool = sqlx::query_scalar("SELECT archived FROM repositories WHERE id=$1")
        .bind(initialize_repo)
        .fetch_one(&owner)
        .await
        .unwrap();
    assert!(archived);
    let initialize_events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='repository.initialize'",
    )
    .bind(initialize_repo)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(initialize_events, 0);
    sqlx::raw_sql(
        "DROP TRIGGER test_fail_initialize_event ON repository_events;
         DROP FUNCTION test_fail_initialize_event()",
    )
    .execute(&owner)
    .await
    .unwrap();
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    assert_eq!(operation_status(&owner, initialize_op).await, "succeeded");
    let (archived, initialize_events): (bool, i64) = sqlx::query_as(
        "SELECT (SELECT archived FROM repositories WHERE id=$1),
                (SELECT count(*) FROM repository_events
                  WHERE repository_id=$1 AND kind='repository.initialize')",
    )
    .bind(initialize_repo)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(!archived);
    assert_eq!(initialize_events, 1);
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let events_after_repeat: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind='repository.initialize'",
    )
    .bind(initialize_repo)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(events_after_repeat, 1);
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
