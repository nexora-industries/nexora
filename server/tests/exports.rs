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
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 16).await.unwrap();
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
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 32).await.unwrap();
    assert_eq!(actual, status);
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
async fn repository_export_contains_git_issues_wiki_and_release() {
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
        std::env::temp_dir().join(format!("nexora-export-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("exp-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let repo = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name": path, "path": path, "initialize_readme": true}),
        200,
    )
    .await;
    let repo_id = repo["repository_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({"title":"导出议题","body":"导出测试"}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/wiki/guide"),
        json!({"title":"指南","body":"# 导出指南"}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/tags"),
        json!({"name":"v1","target":"main"}),
        200,
    )
    .await;
    let release = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases"),
        json!({"tag_name":"v1","name":"1.0"}),
        200,
    )
    .await;
    let release_id = release["release_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases/{release_id}/publish"),
        json!({}),
        200,
    )
    .await;
    let export = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/exports"),
        json!({"include":{"git":true,"lfs":true,"issues":true,"pull_requests":true,"wiki":true,"releases":true}}),
        200,
    )
    .await;
    let export_id = export["export_id"].as_str().unwrap().to_owned();
    let queued = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/exports/{export_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(queued["status"], "queued");
    nexora::worker::tick_exports_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let completed = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/exports/{export_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(completed["status"], "completed", "{completed}");
    assert!(completed["size"].as_i64().unwrap() > 0);
    assert_eq!(completed["sha256"].as_str().unwrap().len(), 64);
    assert_eq!(completed["archive_available"], true);
    let archive = raw_get(
        &app,
        &lin,
        &format!("repositories/{repo_id}/exports/{export_id}/download"),
        200,
    )
    .await;
    assert_eq!(&archive[..2], &[0x1f, 0x8b]);
    let work = std::env::temp_dir().join(format!("nexora-export-out-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&work).unwrap();
    let archive_file = work.join("export.tar.gz");
    std::fs::write(&archive_file, &archive).unwrap();
    let listing = Command::new("tar")
        .args(["-tzf", archive_file.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(listing.status.success());
    let names = String::from_utf8_lossy(&listing.stdout);
    assert!(names.contains("manifest.json"));
    assert!(names.contains("git/repository.bundle"));
    assert!(names.contains("data/issues.json"));
    assert!(names.contains("data/wiki.json"));
    assert!(names.contains("data/releases.json"));
    let extract = work.join("extract");
    std::fs::create_dir_all(&extract).unwrap();
    let unpacked = Command::new("tar")
        .args([
            "-xzf",
            archive_file.to_str().unwrap(),
            "-C",
            extract.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(unpacked.status.success());
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(extract.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["format"], "nexora-repository-export/1");
    assert_eq!(manifest["repository"]["id"], repo_id);
    assert_eq!(manifest["counts"]["git_bundle"], true);
    assert_eq!(manifest["counts"]["issues"], 1);
    assert_eq!(manifest["counts"]["wiki_pages"], 1);
    assert_eq!(manifest["counts"]["releases"], 1);
    assert!(manifest["files"].as_array().unwrap().len() >= 6);
    assert!(extract.join("data/repository.json").exists());
    // 导出范围校验。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/exports"),
        json!({"include":{"unknown":true}}),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/exports"),
        json!({"include":{"git":"yes"}}),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
