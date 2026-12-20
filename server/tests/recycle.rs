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

async fn create_repo(app: &Router, cookie: &str) -> (String, String) {
    let path = format!("recycle-{}", &Uuid::new_v4().simple().to_string()[..10]);
    let repo = call(
        app,
        cookie,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    (
        repo["repository_id"].as_str().unwrap().to_owned(),
        repo["full_name"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recycle_bin_retention_hold_purge_restore_and_worker_cleanup() {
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
        std::env::temp_dir().join(format!("nexora-recycle-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_by_code('atlas')")
        .fetch_one(&pool)
        .await
        .unwrap();
    let (repo_id, full_name) = create_repo(&app, &lin).await;
    let hold = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/retention-holds"),
        json!({"kind":"signoff","reference":"sign-off-1","reason":"验收留档"}),
        200,
    )
    .await;
    let hold_id = hold["hold_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{repo_id}"),
        json!({"confirm":full_name,"retention_days":30}),
        200,
    )
    .await;
    let trash = call(&app, &lin, "GET", "repositories/trash", json!({}), 200).await;
    let item = trash
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == repo_id)
        .unwrap();
    assert_eq!(item["deleted"], true);
    assert!(item["purge_after"].is_string());
    let blocked = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/purge"),
        json!({"confirm":full_name}),
        409,
    )
    .await;
    assert_eq!(blocked["blockers"][0]["key"], "retention_hold");
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/retention-holds/{hold_id}/release"),
        json!({}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/purge"),
        json!({"confirm":full_name}),
        200,
    )
    .await;
    assert!(
        !git_root
            .join(tenant.to_string())
            .join(format!("{repo_id}.git"))
            .exists()
    );
    let gone: i64 = sqlx::query_scalar("SELECT count(*) FROM repositories WHERE id=$1")
        .bind(Uuid::parse_str(&repo_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(gone, 0);
    // 恢复期限内可恢复，恢复后清理字段被清空。
    let (restore_id, restore_name) = create_repo(&app, &lin).await;
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{restore_id}"),
        json!({"confirm":restore_name}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{restore_id}/restore"),
        json!({}),
        200,
    )
    .await;
    let restored = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{restore_id}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(restored["deleted"], false);
    assert!(restored["purge_after"].is_null());
    // 过了恢复期的仓库由 worker 自动清理。
    let (expired_id, expired_name) = create_repo(&app, &lin).await;
    call(
        &app,
        &lin,
        "DELETE",
        &format!("repositories/{expired_id}"),
        json!({"confirm":expired_name,"retention_days":1}),
        200,
    )
    .await;
    sqlx::query("UPDATE repositories SET purge_after=now()-interval '1 day' WHERE id=$1")
        .bind(Uuid::parse_str(&expired_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    nexora::worker::tick_trash_tenant(&pool, tenant, &git_root)
        .await
        .unwrap();
    let gone: i64 = sqlx::query_scalar("SELECT count(*) FROM repositories WHERE id=$1")
        .bind(Uuid::parse_str(&expired_id).unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(gone, 0);
    assert!(
        !git_root
            .join(tenant.to_string())
            .join(format!("{expired_id}.git"))
            .exists()
    );
    let _ = std::fs::remove_dir_all(&git_root);
}
