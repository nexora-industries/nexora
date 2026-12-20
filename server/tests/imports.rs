use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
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

async fn branches(app: &Router, cookie: &str, repo_id: &str) -> Value {
    call(
        app,
        cookie,
        "GET",
        &format!("repositories/{repo_id}/branches"),
        json!({}),
        200,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repository_import_fetch_history_tags_and_retry() {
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
        std::env::temp_dir().join(format!("nexora-import-git-{}", Uuid::new_v4().simple()));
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
    let source_path = format!("src-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let source = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({
            "name": source_path,
            "path": source_path,
            "initialize_readme": true,
        }),
        200,
    )
    .await;
    let source_id = source["repository_id"].as_str().unwrap().to_owned();
    let source_url = source["clone_url"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/tags"),
        json!({"name":"v1","target":"main"}),
        200,
    )
    .await;
    let source_branches = branches(&app, &lin, &source_id).await;
    let source_main = source_branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "main")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name": "import-source"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let preflight = call(
        &app,
        &lin,
        "POST",
        "repositories/imports/preflight",
        json!({"source_url":source_url,"source_token":token}),
        200,
    )
    .await;
    assert_eq!(preflight["default_branch"], "main");
    assert_eq!(preflight["head_oid"], source_main);
    assert_eq!(preflight["branch_count"], 1);
    assert_eq!(preflight["tag_count"], 1);
    assert!(
        preflight["branches"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "main")
    );
    assert!(
        preflight["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item == "v1")
    );
    let import_path = format!("imp-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let created = call(
        &app,
        &lin,
        "POST",
        "repositories/imports",
        json!({
            "name": import_path,
            "path": import_path,
            "source_url": source_url,
            "source_token": token,
        }),
        200,
    )
    .await;
    let repo_id = created["repository_id"].as_str().unwrap().to_owned();
    let before = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(before["archived"], true);
    let queued = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/import"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(queued["status"], "queued");
    nexora::worker::tick_imports_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let completed = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/import"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(completed["status"], "completed", "{completed}");
    assert_eq!(completed["progress"]["branches"], 1);
    assert_eq!(completed["progress"]["tags"], 1);
    assert_eq!(completed["progress"]["lfs_migrated"], false);
    let after = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(after["archived"], false);
    let imported_branches = branches(&app, &lin, &repo_id).await;
    let imported_main = imported_branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "main")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(imported_main, source_main);
    let (operations, succeeded, events): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER (WHERE o.status='succeeded'),
           (SELECT count(*) FROM repository_events e
             WHERE e.repository_id=$1 AND e.kind='import.refs')
         FROM ref_operations o
         WHERE o.repository_id=$1 AND o.operation='import.refs'",
    )
    .bind(Uuid::parse_str(&repo_id).unwrap())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(operations > 0);
    assert_eq!(operations, succeeded);
    assert_eq!(operations, events);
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
            .any(|tag| tag["name"] == "v1")
    );
    // 引用已更新但业务事件失败时不得完成导入；重试先恢复旧意图，再补齐元数据。
    let recovery_path = format!(
        "imp-recovery-{}",
        &Uuid::new_v4().simple().to_string()[..10]
    );
    let recovery = call(
        &app,
        &lin,
        "POST",
        "repositories/imports",
        json!({
            "name":recovery_path,
            "path":recovery_path,
            "source_url":source_url,
            "source_token":token,
        }),
        200,
    )
    .await;
    let recovery_repo = Uuid::parse_str(recovery["repository_id"].as_str().unwrap()).unwrap();
    let recovery_import = recovery["import_id"].as_str().unwrap().to_owned();
    sqlx::raw_sql(
        "CREATE FUNCTION test_fail_import_ref_event() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN RAISE EXCEPTION 'injected import ref event failure'; END $$;
         CREATE TRIGGER test_fail_import_ref_event BEFORE INSERT ON repository_events
         FOR EACH ROW WHEN (NEW.kind='import.refs')
         EXECUTE FUNCTION test_fail_import_ref_event()",
    )
    .execute(&owner)
    .await
    .unwrap();
    nexora::worker::tick_imports_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let failed_recovery = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{recovery_repo}/import"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(failed_recovery["status"], "failed", "{failed_recovery}");
    let (pending, archived, ref_events): (i64, bool, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM ref_operations
                  WHERE repository_id=$1 AND operation='import.refs' AND status='pending'),
                (SELECT archived FROM repositories WHERE id=$1),
                (SELECT count(*) FROM repository_events
                  WHERE repository_id=$1 AND kind='import.refs')",
    )
    .bind(recovery_repo)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(pending > 0);
    assert!(archived);
    assert_eq!(ref_events, 0);
    let bare = git_root
        .join(tenant.to_string())
        .join(format!("{recovery_repo}.git"));
    let actual = std::process::Command::new("git")
        .arg("--git-dir")
        .arg(&bare)
        .args(["rev-parse", "refs/heads/main"])
        .output()
        .unwrap();
    assert!(actual.status.success(), "已写入的引用必须保留供恢复核对");
    assert_eq!(String::from_utf8_lossy(&actual.stdout).trim(), source_main);
    sqlx::raw_sql(
        "DROP TRIGGER test_fail_import_ref_event ON repository_events;
         DROP FUNCTION test_fail_import_ref_event()",
    )
    .execute(&owner)
    .await
    .unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{recovery_repo}/imports/{recovery_import}/retry"),
        json!({}),
        200,
    )
    .await;
    nexora::worker::tick_imports_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let recovered = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{recovery_repo}/import"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(recovered["status"], "completed", "{recovered}");
    let (archived, ref_events, completed_events): (bool, i64, i64) = sqlx::query_as(
        "SELECT (SELECT archived FROM repositories WHERE id=$1),
                (SELECT count(*) FROM repository_events
                  WHERE repository_id=$1 AND kind='import.refs'),
                (SELECT count(*) FROM repository_events
                  WHERE repository_id=$1 AND kind='import.completed')",
    )
    .bind(recovery_repo)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(!archived);
    assert_eq!(ref_events, 2, "主分支和标签各落账一次");
    assert_eq!(completed_events, 1);
    nexora::worker::recover_git_refs_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let events_after_repeat: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_events
         WHERE repository_id=$1 AND kind IN ('import.refs','import.completed')",
    )
    .bind(recovery_repo)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(events_after_repeat, 3);
    // 来源不可达时导入失败并保持隔离，可重试。
    let missing_path = format!("missing-{}", Uuid::new_v4().simple());
    let failed = call(
        &app,
        &lin,
        "POST",
        "repositories/imports",
        json!({
            "name": missing_path,
            "path": missing_path,
            "source_url": format!("http://{addr}/git/atlas/lin/not-exists.git"),
        }),
        200,
    )
    .await;
    let failed_id = failed["import_id"].as_str().unwrap().to_owned();
    let failed_repo = failed["repository_id"].as_str().unwrap().to_owned();
    nexora::worker::tick_imports_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let status = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{failed_repo}/import"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(status["status"], "failed", "{status}");
    assert!(!status["error"].as_str().unwrap_or("").is_empty());
    let isolated = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{failed_repo}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(isolated["archived"], true);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{failed_repo}/imports/{failed_id}/retry"),
        json!({}),
        200,
    )
    .await;
    let retried = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{failed_repo}/import"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(retried["status"], "queued");
    // 参数校验。
    call(
        &app,
        &lin,
        "POST",
        "repositories/imports",
        json!({
            "name":"bad-url",
            "path":"bad-url",
            "source_url":"ftp://example.test/repo.git",
        }),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        "repositories/imports",
        json!({
            "name":"bad-url",
            "path":"bad-url",
            "source_url":"https://user:password@example.test/repo.git",
        }),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
}
