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

async fn public_get(app: &Router, path: &str, status: u16) -> Value {
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/{path}"))
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    assert_eq!(
        actual,
        status,
        "GET {path} {}",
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
async fn public_repository_code_endpoints_allow_anonymous_read() {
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
        std::env::temp_dir().join(format!("nexora-public-git-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1/git".to_owned(),
        "ssh://git@127.0.0.1:2222".to_owned(),
    );
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("public-{}", &Uuid::new_v4().simple().to_string()[..8]);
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
    let base = format!("public/repositories/atlas/{namespace}/{repo_path}");
    // 私有仓库匿名不可见。
    public_get(&app, &base, 404).await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/tags"),
        json!({"name":"v1","target":"main"}),
        200,
    )
    .await;
    sqlx::query("UPDATE tenants SET public_repositories=true WHERE code='atlas'")
        .execute(&owner)
        .await
        .unwrap();
    call(
        &app,
        &lin,
        "PATCH",
        &format!("repositories/{repo_id}"),
        json!({"visibility":"public"}),
        200,
    )
    .await;
    let meta = public_get(&app, &base, 200).await;
    assert_eq!(meta["namespace"], namespace);
    assert_eq!(meta["path"], repo_path);
    assert!(meta["clone_url"].as_str().unwrap().ends_with(".git"));
    let tree = public_get(&app, &format!("{base}/tree"), 200).await;
    assert!(
        tree["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["name"] == "README.md")
    );
    let file = public_get(&app, &format!("{base}/file?path=README.md"), 200).await;
    assert!(file["content"].as_str().unwrap().contains(&path));
    let search = public_get(&app, &format!("{base}/search?q={path}&mode=content"), 200).await;
    assert_eq!(search["mode"], "content");
    assert!(search["total"].as_u64().unwrap() > 0);
    assert!(
        search["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"] == "README.md")
    );
    let branches = public_get(&app, &format!("{base}/branches"), 200).await;
    assert!(
        branches
            .as_array()
            .unwrap()
            .iter()
            .any(|branch| branch["name"] == "main" && branch["default"] == true)
    );
    let tags = public_get(&app, &format!("{base}/tags"), 200).await;
    assert!(
        tags.as_array()
            .unwrap()
            .iter()
            .any(|tag| tag["name"] == "v1")
    );
    let commits = public_get(&app, &format!("{base}/commits"), 200).await;
    assert!(!commits.as_array().unwrap().is_empty());
    // 公开讨论。
    let discussion = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions"),
        json!({"title":"公开讨论","body":"讨论正文","category":"q-a"}),
        200,
    )
    .await;
    let discussion_number = discussion["number"].as_u64().unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{discussion_number}/posts"),
        json!({"body":"公开回复"}),
        200,
    )
    .await;
    let discussions = public_get(&app, &format!("{base}/discussions"), 200).await;
    assert!(
        discussions
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["number"] == discussion_number)
    );
    let discussion_detail = public_get(
        &app,
        &format!("{base}/discussions/{discussion_number}"),
        200,
    )
    .await;
    assert_eq!(discussion_detail["topic"]["title"], "公开讨论");
    assert_eq!(discussion_detail["posts"][0]["body"], "公开回复");
    // 公开议题。
    let issue = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/issues"),
        json!({"title":"公开议题","body":"公开正文"}),
        200,
    )
    .await;
    let issue_number = issue["number"].as_i64().unwrap();
    let issues = public_get(&app, &format!("{base}/issues"), 200).await;
    assert!(
        issues
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["number"] == issue_number)
    );
    let issue_detail = public_get(&app, &format!("{base}/issues/{issue_number}"), 200).await;
    assert_eq!(issue_detail["issue"]["title"], "公开议题");
    assert_eq!(issue_detail["body"], "公开正文");
    // 公开 Wiki。
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/wiki/guide"),
        json!({"title":"公开指南","body":"# 公共文档"}),
        200,
    )
    .await;
    let wiki = public_get(&app, &format!("{base}/wiki"), 200).await;
    assert!(
        wiki.as_array()
            .unwrap()
            .iter()
            .any(|item| item["slug"] == "guide")
    );
    let wiki_detail = public_get(&app, &format!("{base}/wiki/guide"), 200).await;
    assert_eq!(wiki_detail["title"], "公开指南");
    assert!(!wiki_detail["revisions"].as_array().unwrap().is_empty());
    // 公开合并请求。
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/branches"),
        json!({"name":"feature/public","from":"main"}),
        200,
    )
    .await;
    let pr = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/pulls"),
        json!({"title":"公开合并请求","source_branch":"feature/public","target_branch":"main"}),
        200,
    )
    .await;
    let pr_number = pr["number"].as_i64().unwrap();
    let pulls = public_get(&app, &format!("{base}/pulls"), 200).await;
    assert!(
        pulls
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["number"] == pr_number)
    );
    let pull_detail = public_get(&app, &format!("{base}/pulls/{pr_number}"), 200).await;
    assert_eq!(pull_detail["pull"]["title"], "公开合并请求");
    // 公开发行版与附件。
    let release = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/releases"),
        json!({"tag_name":"v1","name":"公开版本"}),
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
    let releases = public_get(&app, &format!("{base}/releases"), 200).await;
    assert!(
        releases
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == release_id)
    );
    let release_detail = public_get(&app, &format!("{base}/releases/{release_id}"), 200).await;
    assert_eq!(release_detail["release"]["name"], "公开版本");
    let asset_id = release_detail["assets"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let asset = public_get(
        &app,
        &format!("{base}/releases/{release_id}/assets/{asset_id}"),
        200,
    )
    .await;
    assert!(asset["assets"].is_null());
    // 私有/未知路径保持不可见。
    public_get(&app, "public/repositories/atlas/lin/not-exists", 404).await;
    let _ = std::fs::remove_dir_all(&git_root);
}
