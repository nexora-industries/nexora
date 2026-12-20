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
) -> (String, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let actual = res.status();
    let token = res
        .headers()
        .get(header::SET_COOKIE)
        .map(|h| h.to_str().unwrap().split(';').next().unwrap().to_owned())
        .unwrap_or_else(|| res.headers()["x-request-id"].to_str().unwrap().to_owned());
    let bytes = to_bytes(res.into_body(), 4 * 1024 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    (token, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn login(app: &Router, tenant: &str, user: &str) -> String {
    call(
        app,
        "",
        "POST",
        "sessions",
        json!({"tenant":tenant,"username":user,"password":"Nexora-demo-42"}),
        200,
    )
    .await
    .0
}

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await.1
}

#[tokio::test]
async fn knowledge_bases_documents_versions_and_retrieval() {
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
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("k{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"知识测试租户","administrator":{"name":"知识管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let created = call(
        &app,
        &admin,
        "POST",
        "knowledge-bases",
        json!({"name":"产品知识库","description":"活动物料说明"}),
        200,
    )
    .await
    .1;
    let base_id = created["knowledge_base_id"].as_str().unwrap().to_string();
    let documents = get(
        &app,
        &admin,
        &format!("knowledge-bases/{base_id}/documents"),
    )
    .await;
    assert!(documents.as_array().unwrap().is_empty());

    let uploaded = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/documents"),
        json!({"name":"物料手册","content_type":"text/plain",
            "content":"活动物料包括展台、海报和礼品。\n展台需要提前两天到场。"}),
        200,
    )
    .await
    .1;
    assert_eq!(uploaded["version"], 1);
    assert!(uploaded["chunk_count"].as_i64().unwrap() >= 1);
    let document_id = uploaded["document_id"].as_str().unwrap().to_string();
    let documents = get(
        &app,
        &admin,
        &format!("knowledge-bases/{base_id}/documents"),
    )
    .await;
    assert_eq!(documents.as_array().unwrap().len(), 1);
    assert_eq!(documents[0]["name"], "物料手册");
    assert_eq!(documents[0]["status"], "indexed");
    assert!(documents[0]["chunk_count"].as_i64().unwrap() >= 1);

    let hits = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/query"),
        json!({"query":"展台"}),
        200,
    )
    .await
    .1;
    assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
    assert_eq!(hits["hits"][0]["document_name"], "物料手册");
    assert_eq!(hits["hits"][0]["document_version"], 1);
    assert!(
        hits["hits"][0]["content"]
            .as_str()
            .unwrap()
            .contains("展台")
    );
    assert!(hits["hits"][0]["position"].as_i64().unwrap() >= 0);

    // A new version replaces the retrievable content but keeps the old version snapshot.
    let versioned = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/documents/{document_id}/versions"),
        json!({"content":"新版物料手册：展台、灯光和宣传品。"}),
        200,
    )
    .await
    .1;
    assert_eq!(versioned["version"], 2);
    let versions = get(
        &app,
        &admin,
        &format!("knowledge-bases/{base_id}/documents/{document_id}/versions"),
    )
    .await;
    assert_eq!(versions.as_array().unwrap().len(), 2);
    assert_eq!(versions[0]["version"], 2);
    assert_eq!(versions[1]["version"], 1);
    let hits = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/query"),
        json!({"query":"灯光"}),
        200,
    )
    .await
    .1;
    assert_eq!(hits["hits"][0]["document_version"], 2);
    let old_hits = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/query"),
        json!({"query":"海报"}),
        200,
    )
    .await
    .1;
    assert!(old_hits["hits"].as_array().unwrap().is_empty());

    // A failed document can rebuild its current-version index independently.
    let document_uuid = Uuid::parse_str(&document_id).unwrap();
    sqlx::query("UPDATE documents SET status='failed' WHERE id=$1")
        .bind(document_uuid)
        .execute(&owner)
        .await
        .unwrap();
    sqlx::query("DELETE FROM chunks WHERE document_id=$1 AND document_version=2")
        .bind(document_uuid)
        .execute(&owner)
        .await
        .unwrap();
    let documents = get(
        &app,
        &admin,
        &format!("knowledge-bases/{base_id}/documents"),
    )
    .await;
    let failed = documents
        .as_array()
        .unwrap()
        .iter()
        .find(|document| document["id"] == document_id.as_str())
        .unwrap();
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["chunk_count"], 0);
    let reindexed = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/documents/{document_id}/reindex"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(reindexed["version"], 2);
    assert!(reindexed["chunk_count"].as_i64().unwrap() >= 1);
    let documents = get(
        &app,
        &admin,
        &format!("knowledge-bases/{base_id}/documents"),
    )
    .await;
    assert_eq!(documents[0]["status"], "indexed");
    assert!(documents[0]["chunk_count"].as_i64().unwrap() >= 1);
    let hits = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/query"),
        json!({"query":"灯光"}),
        200,
    )
    .await
    .1;
    assert_eq!(hits["hits"].as_array().unwrap().len(), 1);

    // Project-scoped knowledge bases are listed with the project and accept documents.
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"知识项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let scoped = call(
        &app,
        &admin,
        "POST",
        "knowledge-bases",
        json!({"name":"项目知识库","project_id":project_id}),
        200,
    )
    .await
    .1;
    let scoped_id = scoped["knowledge_base_id"].as_str().unwrap().to_string();
    let bases = get(&app, &admin, "knowledge-bases").await;
    let project_base = bases
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == scoped_id.as_str())
        .unwrap();
    assert_eq!(project_base["project_name"], "知识项目");
    call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{scoped_id}/documents"),
        json!({"name":"项目文档","content":"项目专属知识"}),
        200,
    )
    .await;
    let hits = call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{scoped_id}/query"),
        json!({"query":"专属"}),
        200,
    )
    .await
    .1;
    assert_eq!(hits["hits"].as_array().unwrap().len(), 1);
    // Empty query is rejected.
    call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{scoped_id}/query"),
        json!({"query":"  "}),
        422,
    )
    .await;
}

#[tokio::test]
async fn knowledge_base_grants_restrict_and_extend_access() {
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
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("kg{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"授权测试租户","administrator":{"name":"授权管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let created = call(
        &app,
        &admin,
        "POST",
        "knowledge-bases",
        json!({"name":"受限知识库","description":"仅授权成员可访问"}),
        200,
    )
    .await
    .1;
    let base_id = created["knowledge_base_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/documents"),
        json!({"name":"初始文档","content":"受限内容"}),
        200,
    )
    .await;

    let username = format!("k{}", &Uuid::new_v4().simple().to_string()[..10]);
    call(
        &app,
        &admin,
        "POST",
        "users",
        json!({"username":username,"name":"知识成员","password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let users = get(&app, &admin, "users").await;
    let worker_id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == username.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let role_name = format!("知识角色 {}", &Uuid::new_v4().simple().to_string()[..6]);
    call(
        &app,
        &admin,
        "POST",
        "roles",
        json!({"name":role_name,"scope":"tenant"}),
        200,
    )
    .await;
    let roles = get(&app, &admin, "roles").await;
    let role_id = roles
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["name"] == role_name.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","knowledge"]}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "PUT",
        &format!("memberships/{worker_id}/roles"),
        json!({"role_ids":[role_id]}),
        200,
    )
    .await;
    let worker = login(&app, &code, &username).await;
    let bases = get(&app, &worker, "knowledge-bases").await;
    assert!(
        !bases
            .as_array()
            .unwrap()
            .iter()
            .any(|base| base["id"] == base_id.as_str()),
        "unauthorized tenant knowledge base should not be listed"
    );
    call(
        &app,
        &worker,
        "GET",
        &format!("knowledge-bases/{base_id}/documents"),
        Value::Null,
        403,
    )
    .await;
    call(
        &app,
        &admin,
        "PUT",
        &format!("knowledge-bases/{base_id}/grants"),
        json!({"grants":[{"membership_id":worker_id,"access":"view"}]}),
        200,
    )
    .await;
    let bases = get(&app, &worker, "knowledge-bases").await;
    let visible = bases
        .as_array()
        .unwrap()
        .iter()
        .find(|base| base["id"] == base_id.as_str())
        .expect("granted base should be listed");
    assert_eq!(visible["can_edit"], false);
    call(
        &app,
        &worker,
        "GET",
        &format!("knowledge-bases/{base_id}/documents"),
        Value::Null,
        200,
    )
    .await;
    // View-only grant cannot write.
    call(
        &app,
        &worker,
        "POST",
        &format!("knowledge-bases/{base_id}/documents"),
        json!({"name":"无权限文档","content":"不应写入"}),
        403,
    )
    .await;
    call(
        &app,
        &admin,
        "PUT",
        &format!("knowledge-bases/{base_id}/grants"),
        json!({"grants":[{"membership_id":worker_id,"access":"edit"}]}),
        200,
    )
    .await;
    call(
        &app,
        &worker,
        "POST",
        &format!("knowledge-bases/{base_id}/documents"),
        json!({"name":"可写文档","content":"授权成员可以写入"}),
        200,
    )
    .await;
    let grants = get(&app, &admin, &format!("knowledge-bases/{base_id}/grants")).await;
    assert_eq!(grants["grants"][0]["access"], "edit");
    call(
        &app,
        &admin,
        "PUT",
        &format!("knowledge-bases/{base_id}/grants"),
        json!({"grants":[]}),
        200,
    )
    .await;
    call(
        &app,
        &worker,
        "GET",
        &format!("knowledge-bases/{base_id}/documents"),
        Value::Null,
        403,
    )
    .await;
}
