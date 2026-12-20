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

async fn raw_get(app: &Router, cookie: &str, path: &str, status: u16) -> Vec<u8> {
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/{path}"))
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(actual, status);
    bytes.to_vec()
}

async fn raw_get_token(app: &Router, token: &str, path: &str, status: u16) -> Vec<u8> {
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(actual, status, "{}", String::from_utf8_lossy(&bytes));
    bytes.to_vec()
}

async fn raw_head_token(app: &Router, token: &str, path: &str, status: u16) {
    let request = Request::builder()
        .method("HEAD")
        .uri(format!("/api/v1/{path}"))
        .header(header::AUTHORIZATION, format!("Bearer {token}"))
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), status);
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

async fn setup() -> (Router, PgPool, std::path::PathBuf) {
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
        std::env::temp_dir().join(format!("nexora-package-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    (app, pool, git_root)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn packages_publish_provenance_immutability_deprecate_withdraw() {
    let (app, pool, git_root) = setup().await;
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"oci-test","scopes":["repo:read"]}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("pkg-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let yaml = r#"
on:
  manual: true
jobs:
  build:
    run: |
      mkdir -p out
      echo "package-binary" > out/pkg.tar
    artifacts:
      - out/pkg.tar
"#;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/pipelines/pkg"),
        json!({"yaml": yaml}),
        200,
    )
    .await;
    let run = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pipelines/pkg/runs"),
        json!({}),
        200,
    )
    .await;
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    for _ in 0..20 {
        nexora::worker::tick_pipelines_tenant(&pool, tenant, &git_root)
            .await
            .unwrap();
        let detail = call(
            &app,
            &lin,
            "GET",
            &format!("repositories/{repo_id}/runs/{run_id}"),
            json!({}),
            200,
        )
        .await;
        if detail["status"] == "success" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    }
    let run_detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/runs/{run_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(run_detail["status"], "success", "{run_detail}");
    let artifact_id = run_detail["artifacts"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let commit_oid = run_detail["commit_oid"].as_str().unwrap().to_owned();
    // 从一次构建制品发布 npm 包版本。
    let published = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"npm",
            "name":"@atlas/ui",
            "version":"1.0.0",
            "description":"界面组件包",
            "manifest":{"name":"@atlas/ui","dependencies":{}},
            "artifact_id":artifact_id,
        }),
        200,
    )
    .await;
    let package_id = published["package_id"].as_str().unwrap().to_owned();
    let version_id = published["version_id"].as_str().unwrap().to_owned();
    let list = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/packages?kind=npm"),
        json!({}),
        200,
    )
    .await;
    let summary = list.as_array().unwrap().first().unwrap();
    assert_eq!(summary["name"], "@atlas/ui");
    assert_eq!(summary["latest_version"], "1.0.0");
    assert_eq!(summary["version_count"], 1);
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/packages/{package_id}"),
        json!({}),
        200,
    )
    .await;
    let version = &detail["versions"][0];
    assert_eq!(version["version"], "1.0.0");
    assert_eq!(version["status"], "active");
    assert_eq!(version["source_run_id"], run_id);
    assert_eq!(version["source_commit_oid"], commit_oid);
    assert_eq!(version["source_artifact_id"], artifact_id);
    assert_eq!(version["manifest"]["name"], "@atlas/ui");
    let bytes = raw_get(
        &app,
        &lin,
        &format!("repositories/{repo_id}/packages/{package_id}/versions/{version_id}/download"),
        200,
    )
    .await;
    assert_eq!(String::from_utf8_lossy(&bytes).trim(), "package-binary");
    // 版本不可覆盖。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"npm",
            "name":"@atlas/ui",
            "version":"1.0.0",
            "artifact_id":artifact_id,
        }),
        409,
    )
    .await;
    let second = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"npm",
            "name":"@atlas/ui",
            "version":"1.0.1",
            "artifact_id":artifact_id,
        }),
        200,
    )
    .await;
    assert_eq!(second["package_id"], package_id);
    let second_version = second["version_id"].as_str().unwrap().to_owned();
    // 弃用保留可下载。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages/{package_id}/versions/{version_id}/deprecate"),
        json!({"message":"请升级到 1.0.1"}),
        200,
    )
    .await;
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/packages/{package_id}"),
        json!({}),
        200,
    )
    .await;
    let deprecated = detail["versions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|version| version["version"] == "1.0.0")
        .unwrap();
    assert_eq!(deprecated["status"], "deprecated");
    assert_eq!(deprecated["deprecation_message"], "请升级到 1.0.1");
    let bytes = raw_get(
        &app,
        &lin,
        &format!("repositories/{repo_id}/packages/{package_id}/versions/{version_id}/download"),
        200,
    )
    .await;
    assert_eq!(String::from_utf8_lossy(&bytes).trim(), "package-binary");
    // 撤回保留记录且下载返回 410。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages/{package_id}/versions/{second_version}/withdraw"),
        json!({}),
        200,
    )
    .await;
    raw_get(
        &app,
        &lin,
        &format!("repositories/{repo_id}/packages/{package_id}/versions/{second_version}/download"),
        410,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"npm",
            "name":"@atlas/ui",
            "version":"1.0.1",
            "artifact_id":artifact_id,
        }),
        409,
    )
    .await;
    let list = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/packages"),
        json!({}),
        200,
    )
    .await;
    let summary = list.as_array().unwrap().first().unwrap();
    assert_eq!(summary["version_count"], 2);
    assert_eq!(summary["withdrawn_count"], 1);
    assert_eq!(summary["deprecated_count"], 1);
    // 容器镜像与通用包类型，及基础校验。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"container",
            "name":"atlas/service",
            "version":"v1",
            "artifact_id":artifact_id,
        }),
        200,
    )
    .await;
    let oci_base = format!("packages/oci/atlas/lin/{path}/v2/atlas/service");
    let tags = raw_get_token(&app, &token, &format!("{oci_base}/tags/list"), 200).await;
    let tags: Value = serde_json::from_slice(&tags).unwrap();
    assert!(
        tags["tags"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tag| tag == "v1"),
        "{tags}"
    );
    raw_head_token(&app, &token, &format!("{oci_base}/manifests/v1"), 200).await;
    let manifest = raw_get_token(&app, &token, &format!("{oci_base}/manifests/v1"), 200).await;
    let manifest: Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(manifest["schemaVersion"], 2);
    let layer_digest = manifest["layers"][0]["digest"].as_str().unwrap().to_owned();
    let layer = raw_get_token(
        &app,
        &token,
        &format!("{oci_base}/blobs/{}", layer_digest.replace(':', "%3A")),
        200,
    )
    .await;
    assert!(!layer.is_empty());
    let config_digest = manifest["config"]["digest"].as_str().unwrap().to_owned();
    let config = raw_get_token(
        &app,
        &token,
        &format!("{oci_base}/blobs/{}", config_digest.replace(':', "%3A")),
        200,
    )
    .await;
    let config: Value = serde_json::from_slice(&config).unwrap();
    assert_eq!(config["architecture"], "amd64");
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"unsupported",
            "name":"x",
            "version":"1",
            "artifact_id":artifact_id,
        }),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"npm",
            "name":"@atlas/ui",
            "version":"bad version",
            "artifact_id":artifact_id,
        }),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/packages"),
        json!({
            "kind":"npm",
            "name":"@atlas/missing",
            "version":"1.0.0",
            "artifact_id":Uuid::new_v4(),
        }),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
}
