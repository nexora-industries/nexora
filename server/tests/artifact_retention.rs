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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn artifact_retention_setting_and_worker_cleanup() {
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
        std::env::temp_dir().join(format!("nexora-artifact-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("artifacts-{}", &Uuid::new_v4().simple().to_string()[..8]);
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
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}"),
        json!({"artifact_retention_days":7}),
        200,
    )
    .await;
    let updated = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(updated["artifact_retention_days"], 7);
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&owner)
        .await
        .unwrap();
    let membership: Uuid = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
         WHERE m.tenant_id=$1 AND u.username='lin'",
    )
    .bind(tenant)
    .fetch_one(&owner)
    .await
    .unwrap();
    let repo_uuid = Uuid::parse_str(&repo_id).unwrap();
    let definition: Uuid = sqlx::query_scalar(
        "INSERT INTO pipeline_definitions(id,tenant_id,repository_id,name,version,yaml,
           parsed,enabled,created_by)
         VALUES($1,$2,$3,'artifact-flow',1,'','{}'::jsonb,true,$4) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(repo_uuid)
    .bind(membership)
    .fetch_one(&owner)
    .await
    .unwrap();
    let run: Uuid = sqlx::query_scalar(
        "INSERT INTO pipeline_runs(id,tenant_id,repository_id,pipeline_name,definition_id,
           definition_version,run_number,trigger_kind,ref,branch,commit_oid,status,yaml,created_by)
         VALUES($1,$2,$3,'artifact-flow',$4,1,1,'manual','','main','0000000000000000000000000000000000000000','success','',$5)
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(repo_uuid)
    .bind(definition)
    .bind(membership)
    .fetch_one(&owner)
    .await
    .unwrap();
    let job: Uuid = sqlx::query_scalar(
        "INSERT INTO pipeline_jobs(id,tenant_id,repository_id,run_id,name,status)
         VALUES($1,$2,$3,$4,'build','success') RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(repo_uuid)
    .bind(run)
    .fetch_one(&owner)
    .await
    .unwrap();
    let expired_id = Uuid::new_v4();
    let retained_id = Uuid::new_v4();
    let expired_path = format!("artifacts/{tenant}/{repo}/old.txt");
    let retained_path = format!("artifacts/{tenant}/{repo}/retained.txt");
    for (id, relative) in [(&expired_id, &expired_path), (&retained_id, &retained_path)] {
        let full = git_root.join(relative);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(&full, "artifact").unwrap();
        sqlx::query(
            "INSERT INTO pipeline_artifacts(id,tenant_id,repository_id,run_id,job_id,
               name,path,size,sha256,storage_path,expires_at)
             VALUES($1,$2,$3,$4,$5,'a.txt','a.txt',8,
               '0000000000000000000000000000000000000000000000000000000000000000',$6,
               now()-interval '1 day')",
        )
        .bind(id)
        .bind(tenant)
        .bind(repo_uuid)
        .bind(run)
        .bind(job)
        .bind(relative)
        .execute(&owner)
        .await
        .unwrap();
    }
    // 被包版本引用的过期制品应保留。
    let package: Uuid = sqlx::query_scalar(
        "INSERT INTO packages(id,tenant_id,repository_id,kind,name,created_by)
         VALUES($1,$2,$3,'npm','retained-pkg',$4) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(repo_uuid)
    .bind(membership)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO package_versions(id,tenant_id,repository_id,package_id,version,
           source_artifact_id,source_run_id,source_commit_oid,file_name,size,sha256,
           storage_path,created_by)
         VALUES($1,$2,$3,$4,'1.0.0',$5,$6,
           '0000000000000000000000000000000000000000','a.txt',8,
           '0000000000000000000000000000000000000000000000000000000000000000',
           'packages/retained',$7)",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(repo_uuid)
    .bind(package)
    .bind(retained_id)
    .bind(run)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    nexora::worker::tick_artifacts_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let expired_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pipeline_artifacts WHERE id=$1")
            .bind(expired_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    let retained_left: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pipeline_artifacts WHERE id=$1")
            .bind(retained_id)
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(expired_left, 0);
    assert_eq!(retained_left, 1);
    assert!(!git_root.join(&expired_path).exists());
    assert!(git_root.join(&retained_path).exists());
    let _ = std::fs::remove_dir_all(&git_root);
}
