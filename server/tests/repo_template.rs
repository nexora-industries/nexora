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
async fn repository_template_copies_tree_without_history() {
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
        std::env::temp_dir().join(format!("nexora-template-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let source_path = format!("tmplsrc-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let source = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({
            "name":source_path,
            "path":source_path,
            "initialize_readme":true,
            "initialize_gitignore":"target/\n",
        }),
        200,
    )
    .await;
    let source_id = source["repository_id"].as_str().unwrap().to_owned();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{source_id}/tags"),
        json!({"name":"v1","target":"main"}),
        200,
    )
    .await;
    let target_path = format!("tmpltgt-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let target = call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({
            "name":target_path,
            "path":target_path,
            "template_repository_id":source_id,
            "template_ref":"v1",
        }),
        200,
    )
    .await;
    let target_id = target["repository_id"].as_str().unwrap().to_owned();
    for repository in [&source_id, &target_id] {
        let (status, events): (String, i64) = sqlx::query_as(
            "SELECT o.status,(SELECT count(*) FROM repository_events e
               WHERE e.repository_id=o.repository_id AND e.kind='repository.initialize'
                 AND e.payload->>'operation_id'=o.id::text)
             FROM ref_operations o
             WHERE o.repository_id=$1 AND o.operation='repository.initialize'",
        )
        .bind(Uuid::parse_str(repository).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
        assert_eq!(status, "succeeded");
        assert_eq!(events, 1);
    }
    let readme = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{target_id}/file?ref=main&path=README.md"),
        json!({}),
        200,
    )
    .await;
    assert!(readme["content"].as_str().unwrap().contains(&source_path));
    let ignore = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{target_id}/file?ref=main&path=.gitignore"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(ignore["content"], "target/\n");
    let commits = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{target_id}/commits?ref=main"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(commits.as_array().unwrap().len(), 1);
    assert!(commits[0]["parents"].as_array().unwrap().is_empty());
    // 模板和初始化文件不能同时使用。
    let bad_path = format!("tmplbad-{}", &Uuid::new_v4().simple().to_string()[..8]);
    call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({
            "name":bad_path,
            "path":bad_path,
            "template_repository_id":source_id,
            "initialize_readme":true,
        }),
        422,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        "repositories",
        json!({
            "name":bad_path,
            "path":bad_path,
            "template_repository_id":source_id,
            "template_ref":"missing",
        }),
        422,
    )
    .await;
    let _ = std::fs::remove_dir_all(&git_root);
}
