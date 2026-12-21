use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    app: Router,
    owner: PgPool,
    tenant: Uuid,
    member: Uuid,
    project: Uuid,
    record: Uuid,
    admin: String,
    html_root: std::path::PathBuf,
    initial_version: Uuid,
    field_binding: Uuid,
}

async fn request(
    app: &Router,
    cookie: Option<&str>,
    bearer: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
    expected: u16,
) -> (String, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if let Some(bearer) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {bearer}"));
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let cookie = response
        .headers()
        .get(header::SET_COOKIE)
        .map(|value| {
            value
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned()
        })
        .unwrap_or_default();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    (
        cookie,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn api(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    expected: u16,
) -> Value {
    request(
        app,
        Some(cookie),
        None,
        method,
        &format!("/api/v1/{path}"),
        body,
        expected,
    )
    .await
    .1
}

async fn login(app: &Router, tenant: &str, username: &str) -> String {
    request(
        app,
        None,
        None,
        "POST",
        "/api/v1/sessions",
        json!({"tenant":tenant,"username":username,"password":"Nexora-demo-42"}),
        200,
    )
    .await
    .0
}

fn uuid(value: &Value) -> Uuid {
    Uuid::parse_str(value.as_str().unwrap()).unwrap()
}

async fn fixture() -> Fixture {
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
    let html_root = std::env::temp_dir().join(format!(
        "nexora-record-html-agent-{}",
        Uuid::new_v4().simple()
    ));
    // SAFETY: this integration test binary contains one database test and uses
    // a unique directory; no other test in this process reads this setting.
    unsafe { std::env::set_var("NEXORA_HTML_ROOT", &html_root) };
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("rha{}", &Uuid::new_v4().simple().to_string()[..12]);
    api(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"HTML 智能体测试租户","administrator":{"name":"HTML 管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    api(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"HTML 测试供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&app, &admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"HTML 测试模型","identifier":"record-html-model"}),
        200,
    )
    .await;
    let templates = api(&app, &admin, "GET", "templates", Value::Null, 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut draft = api(
        &app,
        &admin,
        "GET",
        &format!("templates/{template}"),
        Value::Null,
        200,
    )
    .await["draft"]
        .clone();
    let activity = draft["views"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|view| view["key"] == "activity")
        .unwrap();
    activity["fields"].as_array_mut().unwrap().extend([
        json!({"key":"prototype_html","name":"交互原型","type":"html","validation":{"max_bytes":4096}}),
        json!({"key":"required_html","name":"必填说明","type":"html","required":true,"validation":{"max_bytes":64}}),
    ]);
    api(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    api(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"HTML 智能体项目","template_id":template}),
        200,
    )
    .await;
    let project = uuid(&api(&app, &admin, "GET", "projects", Value::Null, 200).await[0]["id"]);
    let created = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/views/activity/records"),
        json!({"title":"智能体编辑 HTML","data":{
            "prototype_html":"<main><h1>原始版本</h1></main>",
            "required_html":"<p>必填原文</p>"
        }}),
        200,
    )
    .await;
    let record = uuid(&created["record_id"]);
    let detail = api(
        &app,
        &admin,
        "GET",
        &format!("projects/{project}/records/{record}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(detail["data"]["prototype_html"]["kind"], "html_file");
    let initial_version = uuid(&detail["data"]["prototype_html"]["version_id"]);
    // 字段编辑会话必须绑定一个 field_edit 授权。
    let model = api(&app, &admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"HTML 字段助手"}),
        200,
    )
    .await;
    let agent = api(&app, &admin, "GET", "agents", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "HTML 字段助手")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent}"),
        json!({"definition":{
            "model_id":model,"prompt":"","tools":[],"capabilities":["record.read"]
        }}),
        200,
    )
    .await;
    let version = api(
        &app,
        &admin,
        "GET",
        &format!("agents/{agent}"),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap();
    let binding = api(
        &app,
        &admin,
        "PUT",
        &format!("projects/{project}/agent-bindings/{agent}"),
        json!({"expected_lock_version":0,"agent_version":version,
            "purposes":["field_edit","chat"],"resources":{},"audience":{}}),
        200,
    )
    .await;
    let field_binding = uuid(&binding["binding_id"]);
    let (tenant, member): (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.id,m.id FROM tenants t JOIN memberships m ON m.tenant_id=t.id
         JOIN users u ON u.id=m.user_id WHERE t.code=$1 AND u.username='chen'",
    )
    .bind(&code)
    .fetch_one(&owner)
    .await
    .unwrap();
    Fixture {
        app,
        owner,
        tenant,
        member,
        project,
        record,
        admin,
        html_root,
        initial_version,
        field_binding,
    }
}

async fn create_session(f: &Fixture, record: Uuid, field: &str) -> Value {
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!(
            "projects/{}/records/{record}/html/{field}/agent-session?binding_id={}",
            f.project, f.field_binding
        ),
        Value::Null,
        200,
    )
    .await
}

async fn mark_attempt(f: &Fixture, run: Uuid, attempt: i32) {
    sqlx::query("UPDATE agent_runs SET status='running',attempt=$2,started_at=now() WHERE id=$1")
        .bind(run)
        .bind(attempt)
        .execute(&f.owner)
        .await
        .unwrap();
}

async fn runtime_token(f: &Fixture, run: Uuid, attempt: i32, tools: Vec<&str>) -> String {
    let token = format!("nxmcp_test_{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO mcp_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           allowed_tools,project_ids,kind,run_id,attempt_no)
         VALUES($1,$2,'HTML 字段运行测试',$3,$4,$5,$6,'runtime',$7,$8)",
    )
    .bind(f.tenant)
    .bind(f.member)
    .bind("nxmcp_test")
    .bind(Sha256::digest(token.as_bytes()).to_vec())
    .bind(tools.into_iter().map(str::to_owned).collect::<Vec<_>>())
    .bind(vec![f.project])
    .bind(run)
    .bind(attempt)
    .execute(&f.owner)
    .await
    .unwrap();
    token
}

async fn mcp_raw(
    f: &Fixture,
    token: &str,
    id: i64,
    name: &str,
    arguments: Value,
    key: Option<&str>,
) -> Value {
    let mut params = json!({"name":name,"arguments":arguments});
    if let Some(key) = key {
        params["_meta"] = json!({"nexora":{"idempotency_key":key}});
    }
    request(
        &f.app,
        None,
        Some(token),
        "POST",
        "/mcp",
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":params}),
        200,
    )
    .await
    .1
}

fn tool_payload(response: &Value, expected_error: bool) -> Value {
    let result = &response["result"];
    assert_eq!(
        result["isError"].as_bool().unwrap(),
        expected_error,
        "{response}"
    );
    serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
}

async fn read_field(f: &Fixture, token: &str, id: i64, record: Uuid, field: &str) -> Value {
    let response = mcp_raw(
        f,
        token,
        id,
        "read_record_field",
        json!({"record_id":record,"field_key":field}),
        None,
    )
    .await;
    tool_payload(&response, false)
}

async fn html_content(f: &Fixture, record: Uuid, field: &str, revision: Option<i32>) -> Value {
    let suffix = revision.map_or_else(String::new, |revision| format!("?revision={revision}"));
    api(
        &f.app,
        &f.admin,
        "GET",
        &format!(
            "projects/{}/records/{record}/html/{field}{suffix}",
            f.project
        ),
        Value::Null,
        200,
    )
    .await
}

#[tokio::test]
async fn html_agent_session_saves_files_with_conflicts_scopes_and_replays() {
    let f = fixture().await;
    let source = "<main><h1>原始版本</h1></main>";
    let old_storage: String =
        sqlx::query_scalar("SELECT storage_key FROM record_html_document_versions WHERE id=$1")
            .bind(f.initial_version)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let old_file = f.html_root.join(old_storage);
    assert_eq!(std::fs::read_to_string(&old_file).unwrap(), source);

    let session = create_session(&f, f.record, "prototype_html").await;
    let workspace = uuid(&session["workspace_id"]);
    let session_id = uuid(&session["session_id"]);
    let path = session["file_path"].as_str().unwrap();
    assert_eq!(session["revision"], 1);
    assert!(session.get("run_id").is_none());
    let initial = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agent-workspaces/{workspace}/sessions/{session_id}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(initial["messages"].as_array().unwrap().len(), 0);
    let initial_runs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runs r
         JOIN agent_threads th ON th.id=r.thread_id
         WHERE th.origin_id=$1 AND th.origin_kind='workspace_session'",
    )
    .bind(session_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(initial_runs, 0);

    // Only a message sent by the user starts the first Run.
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session_id}/messages"),
        json!({"content":"请读取当前 HTML 工作副本并协助编辑。"}),
        202,
    )
    .await;
    let run = uuid(&sent["run"]["id"]);
    assert_eq!(
        path,
        format!(".agent/record-html/{session_id}/content.html")
    );
    let spec: Value = sqlx::query_scalar("SELECT spec FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(spec["mcp_servers"][0]["required"], true);
    let mut tools: Vec<&str> = spec["mcp_servers"][0]["enabled_tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    tools.sort_unstable();
    assert_eq!(tools, vec!["read_record_field", "write_record_field"]);
    let prompt = spec["system_prompt"].as_str().unwrap();
    assert!(!prompt.contains(path));
    assert!(prompt.contains("content"));
    assert!(!prompt.contains("read/bash"));

    let external_versions: Vec<(Option<Vec<u8>>, Option<String>)> = sqlx::query_as(
        "SELECT v.content,v.storage_key FROM workspace_versions v
         JOIN workspace_entries e ON e.id=v.entry_id
         JOIN record_html_edit_sessions b ON b.workspace_root_id=e.root_id
         WHERE b.session_id=$1 AND e.path=$2",
    )
    .bind(session_id)
    .bind(path)
    .fetch_all(&f.owner)
    .await
    .unwrap();
    assert_eq!(external_versions.len(), 1);
    assert!(external_versions[0].0.is_none());
    assert!(external_versions[0].1.is_some());

    mark_attempt(&f, run, 1).await;
    let token = runtime_token(&f, run, 1, vec!["read_record_field", "write_record_field"]).await;
    let metadata = read_field(&f, &token, 1, f.record, "prototype_html").await;
    assert_eq!(metadata["revision"], 1);
    assert_eq!(metadata["stale"], false);
    assert_eq!(metadata["content"], source);
    assert!(metadata.get("path").is_none());
    assert_eq!(
        metadata["source_file_version"],
        format!("{:x}", Sha256::digest(source.as_bytes()))
    );
    assert_eq!(
        metadata["document"]["version_id"],
        f.initial_version.to_string()
    );

    let other = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{}/views/activity/records", f.project),
        json!({"title":"其他记录","data":{"prototype_html":"<p>其他</p>","required_html":"<p>必填</p>"}}),
        200,
    )
    .await;
    for (id, args) in [
        (
            2,
            json!({"record_id":uuid(&other["record_id"]),"field_key":"prototype_html"}),
        ),
        (3, json!({"record_id":f.record,"field_key":"required_html"})),
    ] {
        let denied = mcp_raw(&f, &token, id, "read_record_field", args, None).await;
        assert_eq!(tool_payload(&denied, true)["code"], "tool_not_allowed");
    }

    let edited = "<main><h1>智能体第一版</h1><p>正文通过 MCP 保存</p></main>";
    let wrong_hash = mcp_raw(
        &f,
        &token,
        4,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html","content":edited,"expected_revision":1,
            "source_file_version":"0000000000000000000000000000000000000000000000000000000000000000"}),
        Some("html-wrong-hash"),
    )
    .await;
    assert_eq!(tool_payload(&wrong_hash, true)["code"], "conflict");
    assert_eq!(
        html_content(&f, f.record, "prototype_html", None).await["content"],
        source
    );

    let first_save = mcp_raw(
        &f,
        &token,
        5,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html","content":edited,"expected_revision":1,
            "source_file_version":metadata["source_file_version"]}),
        Some("html-save-1"),
    )
    .await;
    let first_result = tool_payload(&first_save, false);
    assert_eq!(first_result["revision"], 2);
    let second_version = uuid(&first_result["reference"]["version_id"]);
    assert_ne!(second_version, f.initial_version);
    assert_eq!(
        html_content(&f, f.record, "prototype_html", None).await["content"],
        edited
    );
    assert_eq!(
        html_content(&f, f.record, "prototype_html", Some(1)).await["content"],
        source
    );
    assert_eq!(std::fs::read_to_string(&old_file).unwrap(), source);

    // A new attempt token replays the Run-scoped receipt without another save.
    mark_attempt(&f, run, 2).await;
    let retry_token =
        runtime_token(&f, run, 2, vec!["read_record_field", "write_record_field"]).await;
    let replay = mcp_raw(
        &f,
        &retry_token,
        6,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html","content":edited,"expected_revision":1,
            "source_file_version":metadata["source_file_version"]}),
        Some("html-save-1"),
    )
    .await;
    assert_eq!(replay["result"], first_save["result"]);
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mcp_tool_invocations WHERE run_id=$1 AND idempotency_key='html-save-1'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(receipts, 1);
    assert_eq!(
        html_content(&f, f.record, "prototype_html", None).await["revision"],
        2
    );

    // The same session can make another save after refreshing both versions.
    let metadata = read_field(&f, &retry_token, 7, f.record, "prototype_html").await;
    assert_eq!(metadata["revision"], 2);
    assert_eq!(metadata["content"], edited);
    assert_eq!(metadata["source_matches_last_save"], true);
    let second_edit = "<main><h1>智能体第二版</h1></main>";
    let second_save = mcp_raw(
        &f,
        &retry_token,
        8,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html","content":second_edit,"expected_revision":2,
            "source_file_version":metadata["source_file_version"]}),
        Some("html-save-2"),
    )
    .await;
    let second_result = tool_payload(&second_save, false);
    assert_eq!(second_result["revision"], 3);
    let second_hash = second_result["source_file_version"].as_str().unwrap();

    // A normal record edit moves the baseline and makes this session stale.
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("projects/{}/records/{}", f.project, f.record),
        json!({"expected_revision":3,"title":"外部修改后的标题"}),
        200,
    )
    .await;
    let stale_read = read_field(&f, &retry_token, 9, f.record, "prototype_html").await;
    assert_eq!(stale_read["revision"], 4);
    assert_eq!(stale_read["stale"], true);
    let stale_write = mcp_raw(
        &f,
        &retry_token,
        10,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html","content":second_edit,"expected_revision":3,
            "source_file_version":second_hash}),
        Some("html-stale-write"),
    )
    .await;
    assert_eq!(tool_payload(&stale_write, true)["code"], "conflict");
    assert_eq!(
        html_content(&f, f.record, "prototype_html", None).await["content"],
        second_edit
    );
    assert_eq!(
        html_content(&f, f.record, "prototype_html", Some(2)).await["content"],
        edited
    );

    // Required-field validation also applies to Agent saves.
    let required = create_session(&f, f.record, "required_html").await;
    let required_workspace = uuid(&required["workspace_id"]);
    let required_session = uuid(&required["session_id"]);
    let required_sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{required_workspace}/sessions/{required_session}/messages"),
        json!({"content":"请协助编辑必填 HTML 字段。"}),
        202,
    )
    .await;
    let required_run = uuid(&required_sent["run"]["id"]);
    mark_attempt(&f, required_run, 1).await;
    let required_token = runtime_token(
        &f,
        required_run,
        1,
        vec!["read_record_field", "write_record_field"],
    )
    .await;
    let required_read = read_field(&f, &required_token, 11, f.record, "required_html").await;
    assert_eq!(required_read["content"], "<p>必填原文</p>");
    let required_write = mcp_raw(
        &f,
        &required_token,
        12,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"required_html","content":" \n","expected_revision":4,
            "source_file_version":required_read["source_file_version"]}),
        Some("html-required-write"),
    )
    .await;
    assert_eq!(
        tool_payload(&required_write, true)["code"],
        "invalid_arguments"
    );
    assert_eq!(
        html_content(&f, f.record, "required_html", None).await["content"],
        "<p>必填原文</p>"
    );

    // Membership authentication, live project membership, project archival and
    // session archival are checked independently on every call.
    sqlx::query("UPDATE memberships SET active=false WHERE id=$1")
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();
    request(
        &f.app,
        None,
        Some(&retry_token),
        "POST",
        "/mcp",
        json!({"jsonrpc":"2.0","id":12,"method":"tools/call","params":{
            "name":"read_record_field","arguments":{"record_id":f.record,"field_key":"prototype_html"}
        }}),
        401,
    )
    .await;
    sqlx::query("UPDATE memberships SET active=true WHERE id=$1")
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();
    sqlx::query("DELETE FROM project_members WHERE project_id=$1 AND membership_id=$2")
        .bind(f.project)
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();
    let revoked = mcp_raw(
        &f,
        &retry_token,
        13,
        "read_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html"}),
        None,
    )
    .await;
    assert_eq!(tool_payload(&revoked, true)["code"], "tool_not_allowed");
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role) VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(f.project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();

    sqlx::query("UPDATE projects SET archived=true WHERE id=$1")
        .bind(f.project)
        .execute(&f.owner)
        .await
        .unwrap();
    let archived_project = mcp_raw(
        &f,
        &retry_token,
        14,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html","content":second_edit,"expected_revision":4,
            "source_file_version":second_hash}),
        Some("html-archived-project"),
    )
    .await;
    assert_eq!(
        tool_payload(&archived_project, true)["code"],
        "tool_not_allowed"
    );
    sqlx::query("UPDATE projects SET archived=false WHERE id=$1")
        .bind(f.project)
        .execute(&f.owner)
        .await
        .unwrap();

    api(
        &f.app,
        &f.admin,
        "DELETE",
        &format!("agent-workspaces/{workspace}/sessions/{session_id}"),
        Value::Null,
        200,
    )
    .await;
    // Archiving cancels the run and revokes its token before tool dispatch.
    let (_, revoked) = request(
        &f.app, None, Some(&retry_token), "POST", "/mcp",
        json!({"jsonrpc":"2.0","id":15,"method":"tools/call","params":{
            "name":"read_record_field","arguments":{"record_id":f.record,"field_key":"prototype_html"}
        }}), 401,
    ).await;
    assert_eq!(revoked["error"], "invalid_token");

    // Ordinary workspace Runs neither advertise nor gain the field write tool.
    let ordinary = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"普通工作空间会话","binding_id":f.field_binding}),
        200,
    )
    .await;
    let ordinary_session = uuid(&ordinary["id"]);
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{ordinary_session}/messages"),
        json!({"content":"读取项目记录"}),
        202,
    )
    .await;
    let ordinary_run = uuid(&sent["run"]["id"]);
    let ordinary_spec: Value = sqlx::query_scalar("SELECT spec FROM agent_runs WHERE id=$1")
        .bind(ordinary_run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let mut ordinary_tools: Vec<&str> = ordinary_spec["mcp_servers"][0]["enabled_tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    ordinary_tools.sort_unstable();
    assert_eq!(ordinary_tools, vec!["read_record"]);
    mark_attempt(&f, ordinary_run, 1).await;
    let ordinary_token = runtime_token(&f, ordinary_run, 1, vec!["write_record_field"]).await;
    let unbound = mcp_raw(
        &f,
        &ordinary_token,
        16,
        "write_record_field",
        json!({"record_id":f.record,"field_key":"prototype_html","content":second_edit,"expected_revision":4,
            "source_file_version":second_hash}),
        Some("html-unbound-session"),
    )
    .await;
    assert_eq!(tool_payload(&unbound, true)["code"], "tool_not_allowed");
    // ---- 字段编辑绑定：使用项目授权（purpose=field_edit）并固定修订 ----
    let models = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await;
    let model = models[0]["id"].as_str().unwrap().to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "agents",
        json!({"name":"字段编辑助手"}),
        200,
    )
    .await;
    let agent = api(&f.app, &f.admin, "GET", "agents", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "字段编辑助手")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{agent}"),
        json!({"definition":{
            "model_id":model,"prompt":"字段编辑专业要求","tools":[],
            "capabilities":["record.read"]
        }}),
        200,
    )
    .await;
    let version = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{agent}"),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap();
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{agent}", f.project),
        json!({"expected_lock_version":0,"agent_version":version,
            "purposes":["field_edit"],"resources":{},"audience":{}}),
        200,
    )
    .await;
    let binding = created["binding_id"].as_str().unwrap().to_owned();
    let html_session = api(
        &f.app,
        &f.admin,
        "POST",
        &format!(
            "projects/{}/records/{}/html/prototype_html/agent-session?binding_id={binding}",
            f.project, f.record
        ),
        Value::Null,
        200,
    )
    .await;
    let field_session = uuid(&html_session["session_id"]);
    let field_workspace = uuid(&html_session["workspace_id"]);
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{field_workspace}/sessions/{field_session}/messages"),
        json!({"content":"绑定字段编辑"}),
        202,
    )
    .await;
    let field_run = uuid(&sent["run"]["id"]);
    let field_spec: Value = sqlx::query_scalar("SELECT spec FROM agent_runs WHERE id=$1")
        .bind(field_run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let (scenario, agent_id, binding_id, binding_revision): (
        String,
        Uuid,
        Option<Uuid>,
        Option<i32>,
    ) = sqlx::query_as(
        "SELECT scenario,agent_id,binding_id,binding_revision FROM agent_runs WHERE id=$1",
    )
    .bind(field_run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(scenario, "field_edit");
    assert_eq!(agent_id.to_string(), agent);
    assert_eq!(binding_id.unwrap().to_string(), binding);
    assert_eq!(binding_revision, Some(1));
    assert_eq!(field_spec["environment"]["kind"], "empty");
    assert_eq!(field_spec["toolbox"].as_array().unwrap().len(), 0);
    let prompt = field_spec["system_prompt"].as_str().unwrap();
    assert!(prompt.contains("字段编辑专业要求"));
    assert!(prompt.contains("read_record_field"));
    let mut field_tools: Vec<&str> = field_spec["mcp_servers"][0]["enabled_tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    field_tools.sort_unstable();
    assert_eq!(field_tools, vec!["read_record_field", "write_record_field"]);
}
