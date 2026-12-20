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
    let git_root = std::env::temp_dir().join(format!("nexora-doc-git-{}", Uuid::new_v4().simple()));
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
async fn discussions_accept_convert_and_wiki_revisions() {
    let (app, _pool, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("doc-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    // 讨论：发帖、回复、采纳、置顶与转议题。
    let topic = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions"),
        json!({
            "title":"如何配置部署",
            "body":"部署环境如何设置审批？",
            "category":"q-a",
        }),
        200,
    )
    .await;
    let number = topic["number"].as_u64().unwrap();
    let reply = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/posts"),
        json!({"body":"在环境里设置审批人数即可。"}),
        200,
    )
    .await;
    let post_id = reply["post_id"].as_str().unwrap().to_owned();
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/discussions/{number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(detail["posts"].as_array().unwrap().len(), 1);
    assert_eq!(detail["posts"][0]["accepted"], false);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/accept"),
        json!({"post_id":post_id}),
        200,
    )
    .await;
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/pin"),
        json!({"pinned":true}),
        200,
    )
    .await;
    let detail = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/discussions/{number}"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(detail["pinned"], true);
    assert_eq!(detail["accepted_post_id"], post_id);
    assert_eq!(detail["posts"][0]["accepted"], true);
    let list = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/discussions?category=q-a"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["reply_count"], 1);
    let converted = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/to-issue"),
        json!({}),
        200,
    )
    .await;
    let issue_number = converted["issue_number"].as_u64().unwrap();
    let issue = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/issues/{issue_number}"),
        json!({}),
        200,
    )
    .await;
    assert!(issue["body"].as_str().unwrap().contains("采纳答案"));
    assert!(issue["body"].as_str().unwrap().contains("来自讨论"));
    let again = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/to-issue"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(again["issue_id"], converted["issue_id"]);
    // Wiki：页面、固定版本与历史回退。
    let branches = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/branches"),
        json!({}),
        200,
    )
    .await;
    let main_oid = branches
        .as_array()
        .unwrap()
        .iter()
        .find(|branch| branch["name"] == "main")
        .unwrap()["oid"]
        .as_str()
        .unwrap()
        .to_owned();
    let page = call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/wiki/guide"),
        json!({
            "title":"使用指南",
            "body":"# 第一版",
            "source_commit_oid":main_oid,
        }),
        200,
    )
    .await;
    assert_eq!(page["version"], 1);
    let page = call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/wiki/guide"),
        json!({"title":"使用指南","body":"# 第二版"}),
        200,
    )
    .await;
    assert_eq!(page["version"], 2);
    let revisions = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/wiki/guide/revisions"),
        json!({}),
        200,
    )
    .await;
    let revisions = revisions.as_array().unwrap();
    assert_eq!(revisions.len(), 2);
    assert_eq!(revisions[0]["version"], 2);
    assert_eq!(revisions[1]["source_commit_oid"], main_oid);
    let first = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/wiki/guide/revisions/1"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(first["body"], "# 第一版");
    let reverted = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/wiki/guide/revert"),
        json!({"version":1}),
        200,
    )
    .await;
    assert_eq!(reverted["version"], 3);
    let current = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/wiki/guide"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(current["version"], 3);
    assert_eq!(current["body"], "# 第一版");
    let pages = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/wiki"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(pages.as_array().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&git_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wiki_page_can_sync_to_knowledge_center_with_source_version() {
    let (app, _pool, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("ksync-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/wiki/runbook"),
        json!({"title":"发布手册","body":"第一版发布步骤"}),
        200,
    )
    .await;
    let base = call(
        &app,
        &lin,
        "POST",
        "knowledge-bases",
        json!({"name": format!("wiki-{}", &Uuid::new_v4().simple().to_string()[..8])}),
        200,
    )
    .await;
    let knowledge_base_id = base["knowledge_base_id"].as_str().unwrap().to_owned();
    let first = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/wiki/runbook/sync-knowledge"),
        json!({"knowledge_base_id": knowledge_base_id}),
        200,
    )
    .await;
    assert_eq!(first["version"], 1);
    assert_eq!(first["source_version"], 1);
    assert!(first["document_id"].is_string());
    call(
        &app,
        &lin,
        "PUT",
        &format!("repositories/{repo_id}/wiki/runbook"),
        json!({"title":"发布手册","body":"第二版发布步骤"}),
        200,
    )
    .await;
    let second = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/wiki/runbook/sync-knowledge"),
        json!({"knowledge_base_id": knowledge_base_id}),
        200,
    )
    .await;
    assert_eq!(second["version"], 2);
    assert_eq!(second["source_version"], 2);
    assert_eq!(second["document_id"], first["document_id"]);
    let links = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/wiki/runbook/knowledge-links"),
        json!({}),
        200,
    )
    .await;
    let link = links
        .as_array()
        .unwrap()
        .first()
        .expect("应记录知识库同步关联");
    assert_eq!(link["source_version"], 2);
    assert_eq!(link["document_version"], 2);
    let _ = std::fs::remove_dir_all(&git_root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discussion_can_sync_replies_to_knowledge_center() {
    let (app, _pool, git_root) = setup().await;
    let lin = login(&app, "atlas", "lin").await;
    let path = format!("dsync-{}", &Uuid::new_v4().simple().to_string()[..10]);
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
    let topic = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions"),
        json!({"title":"部署排障","body":"部署失败如何定位？","category":"q-a"}),
        200,
    )
    .await;
    let number = topic["number"].as_u64().unwrap();
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/posts"),
        json!({"body":"先看部署容器日志。"}),
        200,
    )
    .await;
    let base = call(
        &app,
        &lin,
        "POST",
        "knowledge-bases",
        json!({"name": format!("discussion-{}", &Uuid::new_v4().simple().to_string()[..8])}),
        200,
    )
    .await;
    let knowledge_base_id = base["knowledge_base_id"].as_str().unwrap().to_owned();
    let first = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/sync-knowledge"),
        json!({"knowledge_base_id": knowledge_base_id}),
        200,
    )
    .await;
    assert_eq!(first["source_post_count"], 1);
    assert_eq!(first["version"], 1);
    call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/posts"),
        json!({"body":"再看环境变量。"}),
        200,
    )
    .await;
    let second = call(
        &app,
        &lin,
        "POST",
        &format!("repositories/{repo_id}/discussions/{number}/sync-knowledge"),
        json!({"knowledge_base_id": knowledge_base_id}),
        200,
    )
    .await;
    assert_eq!(second["source_post_count"], 2);
    assert_eq!(second["version"], 2);
    assert_eq!(second["document_id"], first["document_id"]);
    let links = call(
        &app,
        &lin,
        "GET",
        &format!("repositories/{repo_id}/discussions/{number}/knowledge-links"),
        json!({}),
        200,
    )
    .await;
    let link = links
        .as_array()
        .unwrap()
        .first()
        .expect("应记录讨论知识库同步关联");
    assert_eq!(link["source_post_count"], 2);
    assert_eq!(link["document_version"], 2);
    let _ = std::fs::remove_dir_all(&git_root);
}
