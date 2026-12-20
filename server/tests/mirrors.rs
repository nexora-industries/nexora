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

fn auth_url(clone_url: &str, token: &str) -> String {
    let rest = clone_url.strip_prefix("http://").unwrap();
    format!("http://token:{token}@{rest}")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pull_mirror_read_only_sync_and_push_mirror() {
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
        std::env::temp_dir().join(format!("nexora-mirror-git-{}", Uuid::new_v4().simple()));
    let work = std::env::temp_dir().join(format!("nexora-mirror-work-{}", Uuid::new_v4().simple()));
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
        .fetch_one(&pool)
        .await
        .unwrap();
    let lin = login(&app, "atlas", "lin").await;
    let source_path = format!("msrc-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let source = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":source_path,"path":source_path,"initialize_readme":true}),
        200,
    )
    .await;
    let source_id = source["repository_id"].as_str().unwrap().to_owned();
    let source_url = source["clone_url"].as_str().unwrap().to_owned();
    let target_path = format!("mtgt-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let target = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":target_path,"path":target_path,"initialize_readme":true}),
        200,
    )
    .await;
    let target_id = target["repository_id"].as_str().unwrap().to_owned();
    let target_url = target["clone_url"].as_str().unwrap().to_owned();
    let token = call(
        &app,
        &lin,
        "POST",
        "repository-tokens",
        json!({"name":"mirror"}),
        200,
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let source_branches = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{source_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let source_main = source_branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "main")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/branches"),
        json!({"name":"mirror","target":"main"}),
        200,
    )
    .await;
    // 拉取镜像：目标仓库初始主分支被上游覆盖，且本地只读。
    let mirror = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{target_id}/mirrors"),
        json!({
            "direction":"pull",
            "url":source_url,
            "token":token,
            "branches":["main"],
            "include_tags":true,
            "interval_seconds":0,
        }),
        200,
    )
    .await;
    let mirror_id = mirror["mirror_id"].as_str().unwrap().to_owned();
    let read_only = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{target_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(read_only["mirror_read_only"], true);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{target_id}/branches"),
        json!({"name":"local-change","target":"main"}),
        409,
    )
    .await;
    nexora::worker::tick_mirrors_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let mirrored = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{target_id}/mirrors"),
        json!({}),
        200,
    )
    .await;
    let status = mirrored
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == mirror_id)
        .unwrap();
    assert_eq!(status["status"], "idle", "{status}");
    assert_eq!(status["last_oid"], source_main);
    let target_branches = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{target_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let target_main = target_branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "main")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(target_main, source_main);
    let (operations, succeeded, events): (i64, i64, i64) = sqlx::query_as(
        "SELECT count(*),count(*) FILTER (WHERE o.status='succeeded'),
           (SELECT count(*) FROM repository_events e
             WHERE e.repository_id=$1 AND e.kind='mirror.pull')
         FROM ref_operations o
         WHERE o.repository_id=$1 AND o.operation='mirror.pull'",
    )
    .bind(Uuid::parse_str(&target_id).unwrap())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(operations > 0);
    assert_eq!(operations, succeeded);
    assert_eq!(operations, events);
    // 本地 Git 推送被镜像只读拦截。
    let target_repo = work.join("target");
    let clone = Command::new("git")
        .args([
            "clone",
            &auth_url(&target_url, &token),
            target_repo.to_str().unwrap(),
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        clone.status.success(),
        "{}",
        String::from_utf8_lossy(&clone.stderr)
    );
    let commit = Command::new("git")
        .current_dir(&target_repo)
        .args(["checkout", "-b", "local-change"])
        .output()
        .unwrap();
    assert!(commit.status.success());
    std::fs::write(target_repo.join("local.txt"), "local\n").unwrap();
    for args in [
        vec!["add", "local.txt"],
        vec!["commit", "-m", "local change"],
        vec!["push", "origin", "local-change"],
    ] {
        let is_push = args[0] == "push";
        let output = Command::new("git")
            .current_dir(&target_repo)
            .args(args)
            .env("GIT_AUTHOR_NAME", "测试作者")
            .env("GIT_AUTHOR_EMAIL", "author@example.test")
            .env("GIT_COMMITTER_NAME", "测试作者")
            .env("GIT_COMMITTER_EMAIL", "author@example.test")
            .output()
            .unwrap();
        if is_push {
            assert!(!output.status.success(), "mirror push should be rejected");
        } else {
            assert!(output.status.success());
        }
    }
    // 推送镜像：把上游主分支写到下游仓库。
    let downstream_path = format!("mdst-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let downstream = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({"name":downstream_path,"path":downstream_path,"initialize_readme":true}),
        200,
    )
    .await;
    let downstream_id = downstream["repository_id"].as_str().unwrap().to_owned();
    let downstream_url = downstream["clone_url"].as_str().unwrap().to_owned();
    let push_mirror = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/mirrors"),
        json!({
            "direction":"push",
            "url":downstream_url,
            "token":token,
            "branches":["mirror"],
            "include_tags":true,
            "interval_seconds":0,
        }),
        200,
    )
    .await;
    let push_mirror_id = push_mirror["mirror_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/mirrors/{push_mirror_id}/sync"),
        json!({}),
        200,
    )
    .await;
    nexora::worker::tick_mirrors_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let downstream_branches = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{downstream_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let downstream_mirror = downstream_branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "mirror")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(downstream_mirror, source_main);
    // 删除拉取镜像后恢复本地写入。
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{target_id}/mirrors/{mirror_id}"),
        json!({}),
        200,
    )
    .await;
    let writable = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{target_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(writable["mirror_read_only"], false);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{target_id}/branches"),
        json!({"name":"local-change","target":"main"}),
        200,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
    let _ = std::fs::remove_dir_all(&work);
}
