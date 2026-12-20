use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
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

async fn pypi_get(app: &Router, path: &str, token: Option<&str>, status: u16) -> Vec<u8> {
    let mut builder = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/{path}"))
        .header(header::HOST, "npm.example.test");
    if let Some(token) = token {
        builder = builder.header(
            header::AUTHORIZATION,
            format!("Basic {}", STANDARD.encode(format!("token:{token}"))),
        );
    }
    let res = app
        .clone()
        .oneshot(builder.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(
        actual,
        status,
        "GET {path} {}",
        String::from_utf8_lossy(&bytes)
    );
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cargo_sparse_index_config_and_download() {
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
    let git_root = std::env::temp_dir().join(format!("nexora-npm-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("npm-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let full_name = repo["full_name"].as_str().unwrap();
    let (namespace, repo_path) = full_name.split_once('/').unwrap();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"npm"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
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
        "INSERT INTO pipeline_definitions(id,tenant_id,repository_id,name,version,yaml,parsed,enabled,created_by)
         VALUES($1,$2,$3,'npm-flow',1,'','{}'::jsonb,true,$4) RETURNING id",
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
         VALUES($1,$2,$3,'npm-flow',$4,1,1,'manual','','main','0000000000000000000000000000000000000000','success','',$5)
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
    let artifact: Uuid = sqlx::query_scalar(
        "INSERT INTO pipeline_artifacts(id,tenant_id,repository_id,run_id,job_id,name,path,
           size,sha256,storage_path)
         VALUES($1,$2,$3,$4,$5,'demo.tgz','demo.tgz',9,
           '0000000000000000000000000000000000000000000000000000000000000000','artifacts/demo')
         RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(repo_uuid)
    .bind(run)
    .bind(job)
    .fetch_one(&owner)
    .await
    .unwrap();
    let package: Uuid = sqlx::query_scalar(
        "INSERT INTO packages(id,tenant_id,repository_id,kind,name,created_by)
         VALUES($1,$2,$3,'cargo','demo-pkg',$4) RETURNING id",
    )
    .bind(Uuid::new_v4())
    .bind(tenant)
    .bind(repo_uuid)
    .bind(membership)
    .fetch_one(&owner)
    .await
    .unwrap();
    let version: Uuid = Uuid::new_v4();
    let storage_path = format!("packages/{tenant}/{repo_id}/{package}/{version}/demo.tgz");
    let package_file = git_root.join(&storage_path);
    std::fs::create_dir_all(package_file.parent().unwrap()).unwrap();
    std::fs::write(&package_file, b"tarball-data").unwrap();
    sqlx::query(
        "INSERT INTO package_versions(id,tenant_id,repository_id,package_id,version,
           source_artifact_id,source_run_id,source_commit_oid,file_name,size,sha256,
           storage_path,created_by)
         VALUES($1,$2,$3,$4,'1.0.0',$5,$6,
           '0000000000000000000000000000000000000000','demo.tgz',12,
           '0000000000000000000000000000000000000000000000000000000000000000',$7,$8)",
    )
    .bind(version)
    .bind(tenant)
    .bind(repo_uuid)
    .bind(package)
    .bind(artifact)
    .bind(run)
    .bind(&storage_path)
    .bind(membership)
    .execute(&owner)
    .await
    .unwrap();
    let config_path = format!("packages/cargo/atlas/{namespace}/{repo_path}/config.json");
    let config = pypi_get(&app, &config_path, Some(&token), 200).await;
    let config: Value = serde_json::from_slice(&config).unwrap();
    assert!(
        config["dl"]
            .as_str()
            .unwrap()
            .contains("/packages/cargo/atlas/"),
        "{config}"
    );
    let index_path = format!("packages/cargo/atlas/{namespace}/{repo_path}/de/mo/demo-pkg");
    let index = pypi_get(&app, &index_path, Some(&token), 200).await;
    let index = String::from_utf8(index).unwrap();
    let line: Value = serde_json::from_str(index.lines().next().unwrap()).unwrap();
    assert_eq!(line["name"], "demo-pkg");
    assert_eq!(line["vers"], "1.0.0");
    assert_eq!(line["yanked"], false);
    assert_eq!(line["cksum"], "0".repeat(64));
    let download_path =
        format!("packages/cargo/atlas/{namespace}/{repo_path}/crates/demo-pkg/1.0.0/download");
    let bytes = pypi_get(&app, &download_path, Some(&token), 200).await;
    assert_eq!(bytes, b"tarball-data");
    // 私有仓库匿名请求被拒绝。
    let _denied = pypi_get(&app, &config_path, None, 401).await;
    // 撤回后索引标记 yanked，下载返回 410。
    sqlx::query("UPDATE package_versions SET withdrawn_at=now() WHERE id=$1")
        .bind(version)
        .execute(&owner)
        .await
        .unwrap();
    let index = pypi_get(&app, &index_path, Some(&token), 200).await;
    let index = String::from_utf8(index).unwrap();
    let line: Value = serde_json::from_str(index.lines().next().unwrap()).unwrap();
    assert_eq!(line["yanked"], true);
    pypi_get(&app, &download_path, Some(&token), 410).await;
    let _ = std::fs::remove_dir_all(&git_root);
}
