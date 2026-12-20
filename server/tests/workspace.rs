use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, header},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

async fn request(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
) -> (u16, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::COOKIE, cookie);
    if method != "GET" && method != "DELETE" {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let request = builder
        .body(if method == "GET" || method == "DELETE" {
            Body::empty()
        } else {
            Body::from(body.to_string())
        })
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), 1024 * 1024 * 8).await.unwrap();
    (status, headers, bytes.to_vec())
}

async fn call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    status: u16,
) -> Value {
    let (actual, _, bytes) = request(app, cookie, method, path, body).await;
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await
}

async fn bytes(app: &Router, cookie: &str, path: &str) -> Vec<u8> {
    let (status, _, content) = request(app, cookie, "GET", path, Value::Null).await;
    assert_eq!(
        status,
        200,
        "GET {path}: {}",
        String::from_utf8_lossy(&content)
    );
    content
}

async fn login(app: &Router, tenant: &str, user: &str) -> String {
    let (status, headers, _) = request(
        app,
        "",
        "POST",
        "sessions",
        json!({"tenant":tenant,"username":user,"password":"Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 200);
    headers
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

struct Setup {
    app: Router,
    owner: PgPool,
    code: String,
    tenant_id: Uuid,
    chen: String,
    zhou: String,
    chen_id: Uuid,
    zhou_id: Uuid,
    project_id: Uuid,
}

async fn setup() -> Setup {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let storage_root = std::env::temp_dir().join(format!(
        "nexora-workspace-storage-tests-{}",
        std::process::id()
    ));
    // All tests in this binary use distinct tenant UUIDs under one test root.
    unsafe { std::env::set_var("NEXORA_WORKSPACE_ROOT", &storage_root) };
    let pool = nexora::connect(&url, None).await.unwrap();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let app = nexora::app(pool.clone(), false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("ws{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"工作空间测试租户","administrator":{"name":"陈安","username":"chen"}}),
        200,
    )
    .await;
    let chen = login(&app, &code, "chen").await;
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let chen_id = get(&app, &chen, "me").await["membership_id"]
        .as_str()
        .unwrap()
        .to_string();
    let zhou_member_id: Uuid = sqlx::query_scalar(
        "INSERT INTO memberships(tenant_id,user_id,name)
         SELECT $1,id,'周宁' FROM users WHERE username='zhou'
         ON CONFLICT(tenant_id,user_id) DO UPDATE SET name=EXCLUDED.name
         RETURNING id",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO membership_roles(tenant_id,membership_id,role_id)
         SELECT $1,$2,id FROM roles WHERE tenant_id=$1 AND builtin
         ON CONFLICT DO NOTHING",
    )
    .bind(tenant_id)
    .bind(zhou_member_id)
    .execute(&owner)
    .await
    .unwrap();
    let zhou = login(&app, &code, "zhou").await;
    let templates = get(&app, &chen, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let created = call(
        &app,
        &chen,
        "POST",
        "projects",
        json!({"name":"工作空间项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id: Uuid = created["project_id"].as_str().unwrap().parse().unwrap();
    call(
        &app,
        &chen,
        "POST",
        &format!("projects/{project_id}/members"),
        json!({"membership_id":zhou_member_id,"role":"editor"}),
        200,
    )
    .await;
    Setup {
        app,
        owner,
        code,
        tenant_id,
        chen,
        zhou,
        chen_id: chen_id.parse().unwrap(),
        zhou_id: zhou_member_id,
        project_id,
    }
}

fn file_body(parent: Option<Uuid>, name: &str, content: &str) -> Value {
    json!({
        "parent_id": parent,
        "name": name,
        "content_type": "text/markdown",
        "data": STANDARD.encode(content.as_bytes()),
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_file_lifecycle_search_trash_and_record_snapshot() {
    let s = setup().await;
    let app = &s.app;
    let chen = &s.chen;
    let p = s.project_id;
    let overview = get(app, chen, &format!("projects/{p}/workspace")).await;
    assert!(overview["is_member"] == true);
    let root = overview["my_root_id"].as_str().unwrap().to_string();
    assert_eq!(overview["roots"].as_array().unwrap().len(), 1);

    // Nested folder creation and upload/edit with optimistic versions.
    let folder = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/folders"),
        json!({"name":"文稿"}),
        200,
    )
    .await;
    let folder_id = folder["entry"]["id"].as_str().unwrap().to_string();
    let created = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/files"),
        file_body(Some(folder_id.parse().unwrap()), "邀请函.md", "# 第一版\n"),
        200,
    )
    .await;
    let file_id = created["entry"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["version"], 1);
    assert_eq!(created["entry"]["path"], "文稿/邀请函.md");
    let updated = call(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/content"),
        json!({"data":STANDARD.encode("# 第二版\n".as_bytes()),"base_version":1}),
        200,
    )
    .await;
    assert_eq!(updated["version"], 2);
    let (status, _, body) = request(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/content"),
        json!({"data":STANDARD.encode("过期草稿".as_bytes()),"base_version":1}),
    )
    .await;
    assert_eq!(status, 409);
    let conflict: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(conflict["code"], "version_conflict");
    assert_eq!(conflict["current_version"], 2);
    let detail = get(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}"),
    )
    .await;
    assert_eq!(detail["entry"]["version"], 2);
    assert_eq!(detail["content"], "# 第二版\n");
    assert_eq!(detail["editable"], true);
    assert_eq!(detail["versions"].as_array().unwrap().len(), 2);
    assert_eq!(detail["versions"][0]["actor_kind"], "member");
    assert_eq!(detail["versions"][0]["actor_name"], "陈安");
    let v1 = bytes(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/versions/1/download"),
    )
    .await;
    assert_eq!(String::from_utf8(v1).unwrap(), "# 第一版\n");

    let restored = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/versions/1/restore"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(restored["version"], 3);
    let search = get(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{root}/search?q=%E9%82%80%E8%AF%B7"),
    )
    .await;
    assert_eq!(search[0]["path"], "文稿/邀请函.md");

    // Copy and move stay within one namespace and update descendant paths.
    let copied = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/copy"),
        json!({}),
        200,
    )
    .await;
    let copied_id = copied["entry"]["id"].as_str().unwrap().to_string();
    assert_eq!(copied["entry"]["path"], "文稿/邀请函 (2).md");
    let (tar_status, tar_headers, tar) = request(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/download"),
        json!({"entry_ids":[folder_id]}),
    )
    .await;
    assert_eq!(tar_status, 200, "{}", String::from_utf8_lossy(&tar));
    assert_eq!(tar_headers[header::CONTENT_TYPE], "application/x-tar");
    let tar_text = String::from_utf8_lossy(&tar);
    assert!(tar_text.contains("文稿/邀请函.md"));
    assert!(tar_text.contains("邀请函 (2).md"));
    let subfolder = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/folders"),
        json!({"parent_id":folder_id,"name":"已确认"}),
        200,
    )
    .await;
    let sub_id = subfolder["entry"]["id"].as_str().unwrap().to_string();
    let moved = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/move"),
        json!({"entry_ids":[file_id],"target_parent_id":sub_id}),
        200,
    )
    .await;
    assert_eq!(moved[0]["path"], "文稿/已确认/邀请函.md");

    // Adding to a record is a snapshot, independent from later file changes.
    let record = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/views/activity/records"),
        json!({"title":"春季展会","data":{}}),
        200,
    )
    .await;
    let record_id = record["record_id"].as_str().unwrap().to_string();
    let snapshot = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/add-to-record"),
        json!({"record_id":record_id,"version":3}),
        200,
    )
    .await;
    let attachment_id = snapshot["attachment_id"].as_str().unwrap().to_string();
    assert_eq!(snapshot["version"], 3);
    let snapshot_bytes = bytes(
        app,
        chen,
        &format!("projects/{p}/attachments/{attachment_id}"),
    )
    .await;
    assert_eq!(String::from_utf8(snapshot_bytes).unwrap(), "# 第一版\n");
    call(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/content"),
        json!({"data":STANDARD.encode("快照之后的新内容".as_bytes()),"base_version":3}),
        200,
    )
    .await;
    call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/trash"),
        json!({"entry_ids":[folder_id]}),
        200,
    )
    .await;
    let trash = get(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{root}/trash"),
    )
    .await;
    assert_eq!(trash["items"].as_array().unwrap().len(), 1);
    assert_eq!(trash["items"][0]["path"], "文稿");
    assert!(trash["items"][0]["affected_items"].as_i64().unwrap() >= 3);
    let restored = call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/trash/{folder_id}/restore"),
        json!({"name":"已恢复文稿"}),
        200,
    )
    .await;
    assert_eq!(restored["entry"]["path"], "已恢复文稿");
    let list = get(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{root}/entries"),
    )
    .await;
    assert!(
        list["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["name"] == "已恢复文稿")
    );

    // Permanent deletion is explicit and does not touch the record snapshot.
    let file_after = get(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}"),
    )
    .await;
    assert_eq!(file_after["content"], "快照之后的新内容");
    call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{root}/trash"),
        json!({"entry_ids":[file_id]}),
        200,
    )
    .await;
    let held = call(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/retention"),
        json!({"until":(chrono::Utc::now() + chrono::Duration::days(3)).to_rfc3339(),"reason":"审计保留"}),
        200,
    )
    .await;
    assert!(held["request_id"].is_string());
    call(
        app,
        chen,
        "DELETE",
        &format!("projects/{p}/workspace/roots/{root}/trash/{file_id}"),
        Value::Null,
        409,
    )
    .await;
    call(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/roots/{root}/entries/{file_id}/retention"),
        json!({"until":null}),
        200,
    )
    .await;
    call(
        app,
        chen,
        "DELETE",
        &format!("projects/{p}/workspace/roots/{root}/trash/{file_id}"),
        Value::Null,
        200,
    )
    .await;
    let after_delete: Value = get(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{root}/entries"),
    )
    .await;
    assert!(
        !after_delete["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["id"] == file_id)
    );
    let snapshot_bytes = bytes(
        app,
        chen,
        &format!("projects/{p}/attachments/{attachment_id}"),
    )
    .await;
    assert_eq!(String::from_utf8(snapshot_bytes).unwrap(), "# 第一版\n");
    let _ = copied_id;

    // Cross-root access is denied even for a tenant administrator when they
    // are not the member owner of that directory.
    let zhou_overview = get(app, &s.zhou, &format!("projects/{p}/workspace")).await;
    let zhou_root = zhou_overview["my_root_id"].as_str().unwrap();
    assert_ne!(zhou_root, root);
    call(
        app,
        &s.zhou,
        "GET",
        &format!("projects/{p}/workspace/roots/{root}"),
        Value::Null,
        403,
    )
    .await;
    call(
        app,
        chen,
        "GET",
        &format!("projects/{p}/workspace/roots/{zhou_root}"),
        Value::Null,
        403,
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_shared_agent_and_independent_agent_grants_are_scoped() {
    let s = setup().await;
    let app = &s.app;
    let chen = &s.chen;
    let zhou = &s.zhou;
    let p = s.project_id;
    let mine = get(app, chen, &format!("projects/{p}/workspace")).await;
    let chen_root = mine["my_root_id"].as_str().unwrap().to_string();
    call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/roots/{chen_root}/folders"),
        json!({"name":"资料"}),
        200,
    )
    .await;
    let folder_list = get(
        app,
        chen,
        &format!("projects/{p}/workspace/roots/{chen_root}/entries"),
    )
    .await;
    let folder_id = folder_list["entries"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Attached agent: defaults are independent; attach to self is direct.
    let attached = call(
        app,
        chen,
        "POST",
        "agents",
        json!({"name":"起草助手","owner_membership_id":s.chen_id}),
        200,
    )
    .await;
    let agents = get(app, chen, "agents").await;
    let draft_agent = agents
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "起草助手")
        .unwrap();
    let attached_id = draft_agent["id"].as_str().unwrap().to_string();
    assert_eq!(draft_agent["owner_membership_id"], s.chen_id.to_string());
    let _ = attached;

    let grant = call(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/shared-agents/{attached_id}/grant"),
        json!({"scope_entry_id":folder_id,"access":"read"}),
        200,
    )
    .await;
    assert_eq!(grant["scope_path"], "资料");
    assert_eq!(grant["access"], "read");
    let grant_id = grant["grant_id"].as_str().unwrap().to_string();
    let overview = get(app, chen, &format!("projects/{p}/workspace")).await;
    let shared = overview["shared_agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == attached_id.as_str())
        .unwrap();
    assert_eq!(shared["grants"][0]["scope_path"], "资料");
    // Another project editor cannot share somebody else's agent.
    call(
        app,
        zhou,
        "PUT",
        &format!("projects/{p}/workspace/shared-agents/{attached_id}/grant"),
        json!({"access":"write"}),
        403,
    )
    .await;
    call(
        app,
        chen,
        "DELETE",
        &format!("projects/{p}/workspace/shared-agents/{attached_id}/grants/{grant_id}"),
        Value::Null,
        200,
    )
    .await;

    // Independent agent directory: project owner enables it but does not get
    // implicit file access; the explicitly granted viewer can read only.
    let archived = call(app, chen, "POST", "agents", json!({"name":"归档助手"}), 200).await;
    let _ = archived;
    let agents = get(app, chen, "agents").await;
    let archived_id = agents
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == "归档助手")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        chen,
        "POST",
        &format!("projects/{p}/workspace/agents"),
        json!({"agent_id":archived_id}),
        200,
    )
    .await;
    call(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/agents/{archived_id}/grants"),
        json!({"membership_id":s.zhou_id,"access":"view"}),
        200,
    )
    .await;
    let settings = get(app, chen, &format!("projects/{p}/workspace/agents")).await;
    let agent_view = settings["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == archived_id.as_str())
        .unwrap();
    let agent_root = agent_view["root_id"].as_str().unwrap().to_string();
    let agent_uuid = Uuid::parse_str(&archived_id).unwrap();
    let agent_paths: Vec<(String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT kind,relative_path,project_id FROM workspace_roots
         WHERE owner_agent_id=$1 AND active ORDER BY kind",
    )
    .bind(agent_uuid)
    .fetch_all(&s.owner)
    .await
    .unwrap();
    assert_eq!(agent_paths.len(), 2);
    assert!(agent_paths.iter().any(|(kind, relative, project)| {
        kind == "agent_default"
            && project.is_none()
            && relative == &format!("{}/agents/{}/default", s.tenant_id, agent_uuid)
            && std::path::Path::new(&std::env::var("NEXORA_WORKSPACE_ROOT").unwrap())
                .join(relative)
                .is_dir()
    }));
    assert!(agent_paths.iter().any(|(kind, relative, project)| {
        kind == "agent_project"
            && *project == Some(p)
            && relative == &format!("{}/agents/{}/projects/{}", s.tenant_id, agent_uuid, p)
            && std::path::Path::new(&std::env::var("NEXORA_WORKSPACE_ROOT").unwrap())
                .join(relative)
                .is_dir()
    }));
    let zhou_view = get(app, zhou, &format!("projects/{p}/workspace")).await;
    assert!(
        zhou_view["roots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == agent_root.as_str() && r["access"] == "read")
    );
    assert_eq!(zhou_view["roots"].as_array().unwrap().len(), 2);
    assert_eq!(
        get(
            app,
            zhou,
            &format!("projects/{p}/workspace/roots/{agent_root}")
        )
        .await["access"],
        "read"
    );
    // The owner accounts for both the project and tenant, yet gets no files.
    call(
        app,
        chen,
        "GET",
        &format!("projects/{p}/workspace/roots/{agent_root}"),
        Value::Null,
        403,
    )
    .await;
    call(
        app,
        zhou,
        "POST",
        &format!("projects/{p}/workspace/roots/{agent_root}/folders"),
        json!({"name":"越权"}),
        403,
    )
    .await;
    // Upgrade to manager and verify organization works; then revoke.
    call(
        app,
        chen,
        "PUT",
        &format!("projects/{p}/workspace/agents/{archived_id}/grants"),
        json!({"membership_id":s.zhou_id,"access":"manage"}),
        200,
    )
    .await;
    call(
        app,
        zhou,
        "POST",
        &format!("projects/{p}/workspace/roots/{agent_root}/folders"),
        json!({"name":"归档"}),
        200,
    )
    .await;
    call(
        app,
        chen,
        "DELETE",
        &format!(
            "projects/{p}/workspace/agents/{archived_id}/grants/{}",
            s.zhou_id
        ),
        Value::Null,
        200,
    )
    .await;
    call(
        app,
        zhou,
        "GET",
        &format!("projects/{p}/workspace/roots/{agent_root}"),
        Value::Null,
        403,
    )
    .await;
    let zhou_after = get(app, zhou, &format!("projects/{p}/workspace")).await;
    assert!(
        zhou_after["roots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["id"] != agent_root.as_str())
    );
    // Non-owners cannot manage independent directory grants.
    call(
        app,
        zhou,
        "PUT",
        &format!("projects/{p}/workspace/agents/{archived_id}/grants"),
        json!({"membership_id":s.zhou_id,"access":"manage"}),
        403,
    )
    .await;
    let _ = (&s.code, s.tenant_id, s.owner);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn workspace_agent_ownership_requires_target_confirmation_and_unlink_reuses_directory() {
    let s = setup().await;
    let app = &s.app;
    let chen = &s.chen;
    let zhou = &s.zhou;
    let project = s.project_id;
    let name = format!("归属助手{}", &Uuid::new_v4().simple().to_string()[..6]);
    call(
        app,
        chen,
        "POST",
        "agents",
        json!({"name":name,"owner_membership_id":s.chen_id}),
        200,
    )
    .await;
    let agent = get(app, chen, "agents")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["name"] == name.as_str())
        .unwrap()
        .clone();
    let agent_id = agent["id"].as_str().unwrap().to_string();
    let chen_root = get(app, chen, &format!("projects/{project}/workspace")).await["my_root_id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        chen,
        "PUT",
        &format!("projects/{project}/workspace/shared-agents/{agent_id}/grant"),
        json!({"scope_entry_id":null,"access":"read"}),
        200,
    )
    .await;
    let impact = get(
        app,
        chen,
        &format!(
            "agents/{agent_id}/ownership-impact?owner_membership_id={}",
            s.zhou_id
        ),
    )
    .await;
    assert_eq!(impact["target_owner_name"], "周宁");
    assert!(
        impact["affected_projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["id"] == project.to_string())
    );

    // Changing to another member stays pending until that member confirms.
    let pending = call(
        app,
        chen,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"owner_membership_id":s.zhou_id}),
        200,
    )
    .await;
    assert_eq!(pending["ownership_status"], "pending_confirmation");
    let request_id = pending["ownership_request_id"]
        .as_str()
        .unwrap()
        .to_string();
    let detail = get(app, chen, &format!("agents/{agent_id}")).await;
    assert_eq!(detail["owner_membership_id"], s.chen_id.to_string());
    assert_eq!(detail["owner_name"], "陈安");
    let requests = get(app, zhou, "agent-ownership-requests").await;
    assert!(
        requests
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["id"] == request_id.as_str())
    );
    call(
        app,
        chen,
        "POST",
        &format!("agent-ownership-requests/{request_id}/confirm"),
        json!({}),
        403,
    )
    .await;
    call(
        app,
        zhou,
        "POST",
        &format!("agent-ownership-requests/{request_id}/confirm"),
        json!({}),
        200,
    )
    .await;
    let detail = get(app, chen, &format!("agents/{agent_id}")).await;
    assert_eq!(detail["owner_membership_id"], s.zhou_id.to_string());
    let chen_view = get(app, chen, &format!("projects/{project}/workspace")).await;
    assert!(
        chen_view["shared_agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["agent_id"] != agent_id.as_str())
    );
    let zhou_view = get(app, zhou, &format!("projects/{project}/workspace")).await;
    let shared = zhou_view["shared_agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == agent_id.as_str())
        .unwrap();
    assert_eq!(shared["grants"].as_array().unwrap().len(), 0);

    // Unlink (explicit JSON null) creates/reuses its own independent directory.
    let unlinked = call(
        app,
        zhou,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"owner_membership_id":null}),
        200,
    )
    .await;
    assert_eq!(unlinked["ownership_status"], "independent");
    let detail = get(app, chen, &format!("agents/{agent_id}")).await;
    assert!(detail["owner_membership_id"].is_null());
    let settings = get(app, chen, &format!("projects/{project}/workspace/agents")).await;
    let agent_view = settings["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == agent_id.as_str())
        .unwrap();
    let independent_root = agent_view["root_id"].as_str().unwrap().to_string();
    assert_ne!(independent_root, chen_root);
    // The previous shared grant was revoked by the ownership transition.
    call(
        app,
        zhou,
        "GET",
        &format!("projects/{project}/workspace/roots/{independent_root}"),
        Value::Null,
        403,
    )
    .await;

    // Attaching again keeps the old independent directory inactive; its
    // retention copy is not merged into the new target user's directory.
    call(
        app,
        chen,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"owner_membership_id":s.chen_id}),
        200,
    )
    .await;
    let detail = get(app, chen, &format!("agents/{agent_id}")).await;
    assert_eq!(detail["owner_membership_id"], s.chen_id.to_string());
    let inactive: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workspace_roots WHERE id=$1 AND active=false AND detached_at IS NOT NULL",
    )
    .bind(independent_root.parse::<Uuid>().unwrap())
    .fetch_one(&s.owner)
    .await
    .unwrap();
    assert_eq!(inactive, 1);
}
