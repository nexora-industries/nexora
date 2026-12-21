use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, header},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    owner: PgPool,
    app: Router,
    tenant: Uuid,
    member: Uuid,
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
    let (tenant, member): (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.id,m.id FROM tenants t
         JOIN memberships m ON m.tenant_id=t.id
         JOIN users u ON u.id=m.user_id
         WHERE t.code='atlas' AND u.username='lin' LIMIT 1",
    )
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query("DELETE FROM mcp_tokens WHERE tenant_id=$1 AND membership_id=$2")
        .bind(tenant)
        .bind(member)
        .execute(&owner)
        .await
        .unwrap();
    let git_root = std::env::temp_dir().join(format!("nexora-mcp-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&git_root).unwrap();
    let app = nexora::app_with_git(
        pool,
        false,
        git_root,
        "http://127.0.0.1:3000/git".into(),
        "ssh://git@127.0.0.1:2222".into(),
    );
    Fixture {
        owner,
        app,
        tenant,
        member,
    }
}

async fn login(app: &Router) -> String {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sessions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"tenant":"atlas","username":"lin","password":"Nexora-demo-42"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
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

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    bearer: Option<&str>,
    body: Option<Value>,
) -> (u16, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder().method(method).uri(path);
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if let Some(token) = bearer {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let request = builder
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, headers, bytes.to_vec())
}

async fn create_token(f: &Fixture, cookie: &str, input: Value) -> Value {
    let (status, _, bytes) = call(
        &f.app,
        "POST",
        "/api/v1/mcp-tokens",
        Some(cookie),
        None,
        Some(input),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

async fn mcp(f: &Fixture, token: Option<&str>, body: Value) -> (u16, HeaderMap, Value) {
    let (status, headers, bytes) = call(&f.app, "POST", "/mcp", None, token, Some(body)).await;
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, headers, value)
}

async fn mcp_tool(f: &Fixture, token: &str, id: i64, name: &str, arguments: Value) -> Value {
    let (_, _, response) = mcp(
        f,
        Some(token),
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
            "name":name,"arguments":arguments
        }}),
    )
    .await;
    response
}

async fn mcp_tool_keyed(
    f: &Fixture,
    token: &str,
    id: i64,
    name: &str,
    arguments: Value,
    key: &str,
) -> Value {
    let (_, _, response) = mcp(
        f,
        Some(token),
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
            "name":name,"arguments":arguments,
            "_meta":{"nexora":{"idempotency_key":key}}
        }}),
    )
    .await;
    response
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

#[tokio::test]
async fn mcp_tool_catalog_matches_protocol_discovery() {
    let f = fixture().await;
    let cookie = login(&f.app).await;

    let (status, _, _) = call(&f.app, "GET", "/api/v1/mcp-tools", None, None, None).await;
    assert_eq!(
        status, 401,
        "anonymous callers must not read the tool catalog"
    );

    let (status, _, bytes) = call(
        &f.app,
        "GET",
        "/api/v1/mcp-tools",
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let catalog: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(!catalog.is_empty());
    let mut names: Vec<&str> = catalog
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let total = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), total, "catalog tool names must be unique");
    for tool in &catalog {
        assert!(
            tool["title"]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "{tool}"
        );
        assert!(
            tool["description"]
                .as_str()
                .is_some_and(|value| !value.is_empty()),
            "{tool}"
        );
        assert!(tool["read_only"].is_boolean(), "{tool}");
        assert_eq!(
            tool["grantable"].as_bool(),
            Some(tool["source"] == "user_token"),
            "{tool}"
        );
        assert_eq!(tool["input_schema"]["type"], "object", "{tool}");
    }
    let grantable: Vec<&str> = catalog
        .iter()
        .filter(|tool| tool["grantable"].as_bool() == Some(true))
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(grantable.contains(&"grop_knowledge"));
    assert!(grantable.contains(&"update_knowledge_document"));
    assert!(!grantable.contains(&"start_flow"));
    assert!(names.contains(&"start_flow"));
    assert!(names.contains(&"complete_task"));

    let read_only_grantable: Vec<&str> = catalog
        .iter()
        .filter(|tool| tool["grantable"].as_bool() == Some(true))
        .filter(|tool| tool["read_only"].as_bool() == Some(true))
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let created = create_token(
        &f,
        &cookie,
        json!({"name": "工具目录验收", "allowed_tools": read_only_grantable}),
    )
    .await;
    let token = created["token"].as_str().unwrap();
    let (_, _, response) = mcp(
        &f,
        Some(token),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    let listed = response["result"]["tools"].as_array().unwrap();
    let discovered: Vec<&str> = listed
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(discovered, read_only_grantable);
    for found in listed {
        let entry = catalog
            .iter()
            .find(|tool| tool["name"] == found["name"])
            .expect("tools/list must stay in the catalog");
        assert_eq!(entry["description"], found["description"]);
        assert_eq!(entry["input_schema"], found["inputSchema"]);
        assert_eq!(entry["read_only"], found["annotations"]["readOnlyHint"]);
    }
}

#[tokio::test]
async fn mcp_token_lifecycle_and_protocol() {
    let f = fixture().await;
    let cookie = login(&f.app).await;

    let (status, _, bytes) = call(
        &f.app,
        "GET",
        "/api/v1/mcp-tokens",
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let before: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert!(before.is_empty());

    let (status, _, _) = call(
        &f.app,
        "POST",
        "/api/v1/mcp-tokens",
        Some(&cookie),
        None,
        Some(json!({"name":"越权写工具","allowed_tools":["start_flow"]})),
    )
    .await;
    assert_eq!(
        status, 422,
        "user tokens must not acquire run-scoped write tools"
    );

    let created = create_token(
        &f,
        &cookie,
        json!({
            "name": "测试 MCP 客户端",
            "allowed_tools": ["read_record", "list_knowledge_bases"]
        }),
    )
    .await;
    let token = created["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("nxmcp_"));
    let id = created["id"].as_str().unwrap();
    assert!(token.starts_with(created["token_prefix"].as_str().unwrap()));
    // Simulate a stale allow-list entry for a tool that does not exist. It
    // must not become visible or callable.
    sqlx::query("UPDATE mcp_tokens SET allowed_tools=array_append(allowed_tools,'read_repository_file') WHERE id=$1")
        .bind(Uuid::parse_str(id).unwrap())
        .execute(&f.owner)
        .await
        .unwrap();

    let (status, _, bytes) = call(
        &f.app,
        "GET",
        "/api/v1/mcp-tokens",
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200);
    let listed: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].get("token").is_none());
    assert_eq!(listed[0]["token_prefix"], created["token_prefix"]);

    // Missing bearer token is rejected before JSON-RPC parsing.
    let (status, headers, _) = mcp(
        &f,
        None,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
    )
    .await;
    assert_eq!(status, 401);
    assert!(headers.get(header::WWW_AUTHENTICATE).is_some());

    let (status, _, value) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(value["jsonrpc"], "2.0");
    assert!(value["result"]["protocolVersion"].is_string());
    assert_eq!(
        value["result"]["capabilities"]["tools"]["listChanged"],
        false
    );

    let (status, _, value) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    )
    .await;
    assert_eq!(status, 202);
    assert_eq!(value, Value::Null);

    let (status, _, value) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(value["result"], json!({}));

    let (status, _, value) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    )
    .await;
    assert_eq!(status, 200);
    let names: Vec<&str> = value["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names, vec!["read_record", "list_knowledge_bases"]);

    let (status, _, value) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
            "name":"read_repository_file","arguments":{"repository_id":Uuid::new_v4(),"path":"README.md"}
        }}),
    )
    .await;
    assert_eq!(status, 200);
    assert!(
        value["error"].is_object(),
        "removed repository tools must stay unavailable even on legacy tokens"
    );

    let (status, _, value) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":5,"method":"no_such_method"}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(value["error"]["code"], -32601);

    let (status, _, bytes) = call(
        &f.app,
        "POST",
        &format!("/api/v1/mcp-tokens/{id}/rotate"),
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let rotated: Value = serde_json::from_slice(&bytes).unwrap();
    let new_token = rotated["token"].as_str().unwrap();
    assert_ne!(new_token, token);
    let (status, _, _) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":6,"method":"ping"}),
    )
    .await;
    assert_eq!(
        status, 401,
        "rotated token must immediately reject the old token"
    );
    let (status, _, _) = mcp(
        &f,
        Some(new_token),
        json!({"jsonrpc":"2.0","id":7,"method":"ping"}),
    )
    .await;
    assert_eq!(status, 200);

    let (status, _, bytes) = call(
        &f.app,
        "DELETE",
        &format!("/api/v1/mcp-tokens/{id}"),
        Some(&cookie),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let (status, _, _) = mcp(
        &f,
        Some(new_token),
        json!({"jsonrpc":"2.0","id":8,"method":"ping"}),
    )
    .await;
    assert_eq!(status, 401, "revoked token must be rejected");
}

#[tokio::test]
async fn mcp_read_record_respects_membership_and_token_scope() {
    let f = fixture().await;
    let cookie = login(&f.app).await;
    let project = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects(id,tenant_id,name,template_name,template_version,snapshot,created_by)
         VALUES($1,$2,'MCP 项目','mcp-test',1,$4,$3)",
    )
    .bind(project)
    .bind(f.tenant)
    .bind(f.member)
    .bind(json!({"views":[{"key":"activity","name":"活动","permissions":{"owner":["view"]}}]}))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let record = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO records(id,tenant_id,project_id,view_key,title,body,data,created_by,updated_by)
         VALUES($1,$2,$3,'activity','MCP 记录','记录正文','{\"prio\":\"high\"}'::jsonb,$4,$4)",
    )
    .bind(record)
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let created = create_token(
        &f,
        &cookie,
        json!({"name":"读取记录","allowed_tools":["read_record"]}),
    )
    .await;
    let token = created["token"].as_str().unwrap();
    let token_id = created["id"].as_str().unwrap();
    let body = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
        "name":"read_record","arguments":{"record_id":record}
    }});
    let (status, _, value) = mcp(&f, Some(token), body.clone()).await;
    assert_eq!(status, 200);
    assert_eq!(value["result"]["isError"], false, "{value}");
    assert!(
        value["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("MCP 记录")
    );
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mcp_tool_invocations
         WHERE token_id=$1 AND tool_name='read_record' AND status='completed'
           AND idempotency_key LIKE 'call_%' AND request_id IS NOT NULL",
    )
    .bind(Uuid::parse_str(token_id).unwrap())
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(
        receipts, 1,
        "unkeyed reads still need an invocation receipt"
    );
    let audits: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs
         WHERE target=$1 AND action='mcp.tool.read_record' AND result='success'",
    )
    .bind(token_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(audits, 1);

    // The same request with an idempotency key records exactly one receipt and
    // replays the saved result on retry.
    let mut keyed = body.clone();
    keyed["id"] = json!(2);
    let (_, headers, bytes) = call(
        &f.app,
        "POST",
        "/mcp",
        None,
        Some(token),
        Some(keyed.clone()),
    )
    .await;
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["result"],
        value["result"]
    );
    let _ = headers;
    let (status, _, bytes) = call(
        &f.app,
        "POST",
        "/mcp",
        None,
        Some(token),
        Some(
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"read_record","arguments":{"record_id":record},
                "_meta":{"nexora":{"idempotency_key":"read-record-1"}}
            }}),
        ),
    )
    .await;
    assert_eq!(status, 200);
    let first: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(first["result"]["isError"], false);
    let (_, _, bytes) = call(
        &f.app,
        "POST",
        "/mcp",
        None,
        Some(token),
        Some(
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                "name":"read_record","arguments":{"record_id":record},
                "_meta":{"nexora":{"idempotency_key":"read-record-1"}}
            }}),
        ),
    )
    .await;
    let replay: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(first["result"], replay["result"]);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mcp_tool_invocations WHERE idempotency_key='read-record-1'",
    )
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(count, 1);

    sqlx::query(
        "UPDATE project_members SET role='viewer' WHERE project_id=$1 AND membership_id=$2",
    )
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let (_, _, denied) = mcp(&f, Some(token), body.clone()).await;
    assert_eq!(denied["result"]["isError"], true, "{denied}");
    keyed["params"]["_meta"] = json!({"nexora":{"idempotency_key":"read-record-1"}});
    let (_, _, denied_replay) = mcp(&f, Some(token), keyed).await;
    assert_eq!(denied_replay["result"]["isError"], true, "{denied_replay}");
    sqlx::query("UPDATE project_members SET role='owner' WHERE project_id=$1 AND membership_id=$2")
        .bind(project)
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();

    // A second accessible project is a valid token scope; a record in the
    // unlisted first project must then be rejected.
    let other = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects(id,tenant_id,name,template_name,template_version,snapshot,created_by)
         VALUES($1,$2,'另一个项目','mcp-test',1,'{}'::jsonb,$3)",
    )
    .bind(other)
    .bind(f.tenant)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(other)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let scoped = create_token(
        &f,
        &cookie,
        json!({"name":"限定项目","allowed_tools":["read_record"],"project_ids":[other]}),
    )
    .await;
    let (status, _, value) = mcp(
        &f,
        Some(scoped["token"].as_str().unwrap()),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{
            "name":"read_record","arguments":{"record_id":record}
        }}),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(value["result"]["isError"], true);
    assert!(
        value["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("tool_not_allowed")
    );

    let project_tools = create_token(
        &f,
        &cookie,
        json!({
            "name":"项目只读工具",
            "allowed_tools":["list_projects","search_records","list_inbox"],
            "project_ids":[project]
        }),
    )
    .await;
    let project_token = project_tools["token"].as_str().unwrap();
    let (_, _, listed) = mcp(
        &f,
        Some(project_token),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/list"}),
    )
    .await;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names, vec!["list_projects", "search_records", "list_inbox"]);
    assert!(
        listed["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == true)
    );

    let projects = mcp_tool(&f, project_token, 6, "list_projects", json!({})).await;
    let projects = tool_payload(&projects, false);
    assert_eq!(projects["projects"].as_array().unwrap().len(), 1);
    assert_eq!(projects["projects"][0]["id"], json!(project));

    let records = mcp_tool(
        &f,
        project_token,
        7,
        "search_records",
        json!({"query":"MCP 记录","project_id":project}),
    )
    .await;
    let records = tool_payload(&records, false);
    assert_eq!(records["records"].as_array().unwrap().len(), 1);
    assert_eq!(records["records"][0]["id"], json!(record));

    let denied_project = mcp_tool(
        &f,
        project_token,
        8,
        "search_records",
        json!({"query":"MCP","project_id":other}),
    )
    .await;
    assert_eq!(
        tool_payload(&denied_project, true)["code"],
        "tool_not_allowed"
    );

    let inbox = mcp_tool(&f, project_token, 9, "list_inbox", json!({})).await;
    assert_eq!(tool_payload(&inbox, false)["ok"], true);
}

#[tokio::test]
async fn mcp_record_writes_require_scope_permission_revision_and_idempotency() {
    let f = fixture().await;
    let cookie = login(&f.app).await;
    let project = Uuid::new_v4();
    let snapshot = json!({
        "views":[{
            "key":"activity",
            "name":"活动",
            "permissions":{"owner":["view","create","update"],"viewer":["view"]},
            "fields":[
                {"key":"title","name":"标题","type":"text","system":true,"required":true},
                {"key":"priority","name":"优先级","type":"text","required":true,"default":"normal"}
            ]
        }]
    });
    sqlx::query(
        "INSERT INTO projects(id,tenant_id,name,template_name,template_version,snapshot,created_by)
         VALUES($1,$2,'MCP 写入项目','mcp-test',1,$4,$3)",
    )
    .bind(project)
    .bind(f.tenant)
    .bind(f.member)
    .bind(&snapshot)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();

    let (status, _, bytes) = call(
        &f.app,
        "POST",
        "/api/v1/mcp-tokens",
        Some(&cookie),
        None,
        Some(json!({"name":"缺少写范围","allowed_tools":["create_record"]})),
    )
    .await;
    assert_eq!(status, 422, "{}", String::from_utf8_lossy(&bytes));

    let created_token = create_token(
        &f,
        &cookie,
        json!({
            "name":"普通记录写入",
            "allowed_tools":["create_record","update_record"],
            "project_ids":[project]
        }),
    )
    .await;
    let token = created_token["token"].as_str().unwrap();
    let token_id = Uuid::parse_str(created_token["id"].as_str().unwrap()).unwrap();
    let (_, _, listed) = mcp(
        &f,
        Some(token),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    let tools = listed["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(names, vec!["create_record", "update_record"]);
    assert!(
        tools
            .iter()
            .all(|tool| tool["annotations"]["readOnlyHint"] == false)
    );

    for (id, name, arguments) in [
        (2, "start_flow", json!({"trigger_key":"anything"})),
        (3, "complete_task", json!({"output":{}})),
    ] {
        let denied = mcp_tool_keyed(&f, token, id, name, arguments, "run-tool-denied").await;
        assert_eq!(denied["error"]["code"], -32602, "{denied}");
    }

    let create_args = json!({
        "project_id":project,
        "view_key":"activity",
        "title":"  MCP 写入记录  ",
        "body":"初始正文",
        "data":{"priority":"high"}
    });
    let missing_key = mcp_tool(&f, token, 4, "create_record", create_args.clone()).await;
    assert_eq!(missing_key["error"]["code"], -32602, "{missing_key}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM records WHERE project_id=$1")
        .bind(project)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(count, 0);

    let first_response = mcp_tool_keyed(
        &f,
        token,
        5,
        "create_record",
        create_args.clone(),
        "create-1",
    )
    .await;
    let first = tool_payload(&first_response, false);
    assert_eq!(first["ok"], true);
    assert_eq!(first["project_id"], json!(project));
    assert_eq!(first["view_key"], "activity");
    assert_eq!(first["revision"], 1);
    let record_id = Uuid::parse_str(first["record_id"].as_str().unwrap()).unwrap();
    let replay_response = mcp_tool_keyed(
        &f,
        token,
        5,
        "create_record",
        create_args.clone(),
        "create-1",
    )
    .await;
    assert_eq!(first_response["result"], replay_response["result"]);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM records WHERE project_id=$1")
        .bind(project)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(count, 1, "幂等重放不能重复创建记录");
    let receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mcp_tool_invocations
         WHERE token_id=$1 AND idempotency_key='create-1' AND status='completed'",
    )
    .bind(token_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(receipts, 1);

    let different = mcp_tool_keyed(
        &f,
        token,
        6,
        "create_record",
        json!({"project_id":project,"view_key":"activity","title":"不同参数"}),
        "create-1",
    )
    .await;
    assert_eq!(different["error"]["code"], -32602, "{different}");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM records WHERE project_id=$1")
        .bind(project)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(count, 1);

    let updated_response = mcp_tool_keyed(
        &f,
        token,
        7,
        "update_record",
        json!({
            "record_id":record_id,
            "expected_revision":1,
            "title":"MCP 已修改",
            "body":"更新正文",
            "data":{"priority":"urgent"}
        }),
        "update-1",
    )
    .await;
    let updated = tool_payload(&updated_response, false);
    assert_eq!(updated["record_id"], json!(record_id));
    assert_eq!(updated["project_id"], json!(project));
    assert_eq!(updated["revision"], 2);
    let (title, body, priority, revision): (String, String, String, i32) =
        sqlx::query_as("SELECT title,body,data->>'priority',revision FROM records WHERE id=$1")
            .bind(record_id)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(
        (title.as_str(), body.as_str(), priority.as_str(), revision),
        ("MCP 已修改", "更新正文", "urgent", 2)
    );
    let revisions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM record_revisions WHERE record_id=$1")
            .bind(record_id)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(revisions, 2);

    let stale = mcp_tool_keyed(
        &f,
        token,
        8,
        "update_record",
        json!({"record_id":record_id,"expected_revision":1,"title":"不应覆盖"}),
        "update-stale",
    )
    .await;
    assert_eq!(tool_payload(&stale, true)["code"], "conflict");
    let (title, revision): (String, i32) =
        sqlx::query_as("SELECT title,revision FROM records WHERE id=$1")
            .bind(record_id)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!((title.as_str(), revision), ("MCP 已修改", 2));

    let other = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects(id,tenant_id,name,template_name,template_version,snapshot,created_by)
         VALUES($1,$2,'Token 范围外项目','mcp-test',1,$4,$3)",
    )
    .bind(other)
    .bind(f.tenant)
    .bind(f.member)
    .bind(&snapshot)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(other)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let out_of_scope = mcp_tool_keyed(
        &f,
        token,
        9,
        "create_record",
        json!({"project_id":other,"view_key":"activity","title":"越范围"}),
        "create-out-of-scope",
    )
    .await;
    assert_eq!(
        tool_payload(&out_of_scope, true)["code"],
        "tool_not_allowed"
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM records WHERE project_id=$1")
        .bind(other)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(count, 0);

    sqlx::query(
        "UPDATE project_members SET role='viewer' WHERE project_id=$1 AND membership_id=$2",
    )
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let viewer_create = mcp_tool_keyed(
        &f,
        token,
        10,
        "create_record",
        json!({"project_id":project,"view_key":"activity","title":"只读角色"}),
        "create-viewer",
    )
    .await;
    assert_eq!(tool_payload(&viewer_create, true)["code"], "forbidden");
    let viewer_update = mcp_tool_keyed(
        &f,
        token,
        11,
        "update_record",
        json!({"record_id":record_id,"expected_revision":2,"title":"只读角色修改"}),
        "update-viewer",
    )
    .await;
    assert_eq!(tool_payload(&viewer_update, true)["code"], "forbidden");

    sqlx::query("UPDATE project_members SET role='owner' WHERE project_id=$1 AND membership_id=$2")
        .bind(project)
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();
    sqlx::query("UPDATE projects SET archived=true WHERE id=$1")
        .bind(project)
        .execute(&f.owner)
        .await
        .unwrap();
    let archived_create = mcp_tool_keyed(
        &f,
        token,
        12,
        "create_record",
        json!({"project_id":project,"view_key":"activity","title":"归档新增"}),
        "create-archived",
    )
    .await;
    assert_eq!(tool_payload(&archived_create, true)["code"], "forbidden");
    let archived_update = mcp_tool_keyed(
        &f,
        token,
        13,
        "update_record",
        json!({"record_id":record_id,"expected_revision":2,"title":"归档修改"}),
        "update-archived",
    )
    .await;
    assert_eq!(tool_payload(&archived_update, true)["code"], "forbidden");
    let (title, revision): (String, i32) =
        sqlx::query_as("SELECT title,revision FROM records WHERE id=$1")
            .bind(record_id)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!((title.as_str(), revision), ("MCP 已修改", 2));
}

async fn insert_repository(f: &Fixture, path: &str, readable: bool) -> Uuid {
    let repository = Uuid::new_v4();
    let path = format!("{path}-{}", Uuid::new_v4().simple());
    sqlx::query(
        "INSERT INTO repositories(id,tenant_id,namespace,path,name,visibility,created_by)
         VALUES($1,$2,'mcp',$3,$3,'private',$4)",
    )
    .bind(repository)
    .bind(f.tenant)
    .bind(path)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    if readable {
        sqlx::query(
            "INSERT INTO repository_grants(tenant_id,repository_id,membership_id,role,created_by)
             VALUES($1,$2,$3,'reader',$3)",
        )
        .bind(f.tenant)
        .bind(repository)
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();
    }
    repository
}

#[tokio::test]
async fn mcp_repository_pipeline_and_deployment_reads_stay_scoped_and_sanitized() {
    let f = fixture().await;
    let cookie = login(&f.app).await;
    let repository = insert_repository(&f, "readable", true).await;
    let inaccessible = insert_repository(&f, "inaccessible", false).await;
    let definition = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pipeline_definitions(id,tenant_id,repository_id,name,version,yaml,parsed,created_by)
         VALUES($1,$2,$3,'build',1,'steps: []','{}'::jsonb,$4)",
    )
    .bind(definition)
    .bind(f.tenant)
    .bind(repository)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let pipeline = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO pipeline_runs(id,tenant_id,repository_id,pipeline_name,definition_id,
           definition_version,run_number,trigger_kind,branch,commit_oid,status,yaml,created_by)
         VALUES($1,$2,$3,'build',$4,1,1,'manual','main',
           '0123456789012345678901234567890123456789','success','steps: []',$5)",
    )
    .bind(pipeline)
    .bind(f.tenant)
    .bind(repository)
    .bind(definition)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let environment = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO deploy_environments(id,tenant_id,repository_id,name,kind,created_by)
         VALUES($1,$2,$3,'生产','production',$4)",
    )
    .bind(environment)
    .bind(f.tenant)
    .bind(repository)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO environment_variables(tenant_id,environment_id,key,value)
         VALUES($1,$2,'API_TOKEN','TOP_SECRET_VALUE')",
    )
    .bind(f.tenant)
    .bind(environment)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO deployments(id,tenant_id,repository_id,environment_id,artifact_digest,
           commit_oid,tag_name,config,status,sequence,requested_by)
         VALUES($1,$2,$3,$4,'sha256:artifact',
           '0123456789012345678901234567890123456789','v1.0.0',
           '{\"secret\":\"TOP_SECRET_VALUE\",\"logs\":\"PRIVATE_LOG\"}'::jsonb,'success',1,$5)",
    )
    .bind(Uuid::new_v4())
    .bind(f.tenant)
    .bind(repository)
    .bind(environment)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();

    let created = create_token(
        &f,
        &cookie,
        json!({
            "name":"交付只读",
            "allowed_tools":["list_repositories","list_pipeline_runs","list_deployments"],
            "repository_ids":[repository]
        }),
    )
    .await;
    let token = created["token"].as_str().unwrap();
    let repositories = mcp_tool(&f, token, 1, "list_repositories", json!({})).await;
    let repositories = tool_payload(&repositories, false);
    assert_eq!(repositories["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(repositories["repositories"][0]["id"], json!(repository));

    let runs = mcp_tool(
        &f,
        token,
        2,
        "list_pipeline_runs",
        json!({"repository_id":repository}),
    )
    .await;
    let runs = tool_payload(&runs, false);
    assert_eq!(runs["runs"][0]["id"], json!(pipeline));

    let deployments = mcp_tool(
        &f,
        token,
        3,
        "list_deployments",
        json!({"repository_id":repository}),
    )
    .await;
    let deployment_text = deployments["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let deployments = tool_payload(&deployments, false);
    assert_eq!(deployments["deployments"].as_array().unwrap().len(), 1);
    assert!(deployments["deployments"][0].get("config").is_none());
    assert!(deployments["deployments"][0].get("logs").is_none());
    assert!(!deployment_text.contains("TOP_SECRET_VALUE"));
    assert!(!deployment_text.contains("PRIVATE_LOG"));

    let denied = mcp_tool(
        &f,
        token,
        4,
        "list_pipeline_runs",
        json!({"repository_id":inaccessible}),
    )
    .await;
    assert_eq!(tool_payload(&denied, true)["code"], "tool_not_allowed");
}

#[tokio::test]
async fn runtime_repository_tools_require_frozen_repository_scope() {
    let f = fixture().await;
    let repository = insert_repository(&f, "runtime", true).await;
    let thread = Uuid::new_v4();
    let run = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,created_by)
         VALUES($1,$2,'workflow_task',$3,$4)",
    )
    .bind(thread)
    .bind(f.tenant)
    .bind(Uuid::new_v4())
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_runs(id,tenant_id,thread_id,spec,created_by)
         VALUES($1,$2,$3,'{}'::jsonb,$4)",
    )
    .bind(run)
    .bind(f.tenant)
    .bind(thread)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let token = format!("nxmcp_test_{}", Uuid::new_v4().simple());
    let token_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO mcp_tokens(id,tenant_id,membership_id,name,token_prefix,token_hash,
           allowed_tools,kind,run_id,attempt_no)
         VALUES($1,$2,$3,'运行时仓库测试','nxmcp_test',$4,
           ARRAY['list_repositories','list_pipeline_runs','list_deployments'],'runtime',$5,1)",
    )
    .bind(token_id)
    .bind(f.tenant)
    .bind(f.member)
    .bind(Sha256::digest(token.as_bytes()).to_vec())
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();

    let (_, _, listed) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
    )
    .await;
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 0);
    let denied = mcp_tool(&f, &token, 2, "list_repositories", json!({})).await;
    assert!(denied["error"].is_object(), "{denied}");

    sqlx::query("UPDATE mcp_tokens SET repository_ids=$2 WHERE id=$1")
        .bind(token_id)
        .bind(vec![repository])
        .execute(&f.owner)
        .await
        .unwrap();
    let (_, _, listed) = mcp(
        &f,
        Some(&token),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
    )
    .await;
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 3);
    let allowed = mcp_tool(&f, &token, 4, "list_repositories", json!({})).await;
    let allowed = tool_payload(&allowed, false);
    assert_eq!(allowed["repositories"].as_array().unwrap().len(), 1);
    assert_eq!(allowed["repositories"][0]["id"], json!(repository));
}

#[tokio::test]
async fn mcp_knowledge_files_cross_file_grop_download_and_cas_writes() {
    let f = fixture().await;
    let cookie = login(&f.app).await;
    let (status, _, bytes) = call(
        &f.app,
        "POST",
        "/api/v1/knowledge-bases",
        Some(&cookie),
        None,
        Some(json!({"name":"MCP 文件知识库"})),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let created_base: Value = serde_json::from_slice(&bytes).unwrap();
    let base = created_base["knowledge_base_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let (status, _, _) = call(
        &f.app,
        "POST",
        "/api/v1/mcp-tokens",
        Some(&cookie),
        None,
        Some(json!({"name":"缺少知识写范围","allowed_tools":["create_knowledge_document"]})),
    )
    .await;
    assert_eq!(
        status, 422,
        "knowledge writes require an explicit base scope"
    );

    let created = create_token(
        &f,
        &cookie,
        json!({
            "name":"知识文件工具",
            "allowed_tools":[
                "list_knowledge_bases","list_knowledge_documents","grop_knowledge",
                "download_knowledge_document","create_knowledge_document","update_knowledge_document"
            ],
            "knowledge_base_ids":[base]
        }),
    )
    .await;
    let token = created["token"].as_str().unwrap();
    let bases = mcp_tool(&f, token, 1, "list_knowledge_bases", json!({})).await;
    let bases = tool_payload(&bases, false);
    assert!(
        bases["knowledge_bases"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == base.as_str())
    );

    let first = mcp_tool_keyed(
        &f,
        token,
        2,
        "create_knowledge_document",
        json!({"knowledge_base_id":base,"name":"部署指南","path":"guides/deploy.md",
            "content":"# 部署\n先冻结版本。\n共同检索标记。"}),
        "knowledge-create-deploy",
    )
    .await;
    let first = tool_payload(&first, false);
    assert_eq!(first["document"]["version"], 1);
    assert_eq!(first["document"]["path"], "guides/deploy.md");
    let replay = mcp_tool_keyed(
        &f,
        token,
        3,
        "create_knowledge_document",
        json!({"knowledge_base_id":base,"name":"部署指南","path":"guides/deploy.md",
            "content":"# 部署\n先冻结版本。\n共同检索标记。"}),
        "knowledge-create-deploy",
    )
    .await;
    assert_eq!(tool_payload(&replay, false), first);

    let second = mcp_tool_keyed(
        &f,
        token,
        4,
        "create_knowledge_document",
        json!({"knowledge_base_id":base,"name":"回退手册","path":"runbooks/rollback.md",
            "content":"# 回退\n共同检索标记。\n选择历史制品。"}),
        "knowledge-create-rollback",
    )
    .await;
    assert_eq!(tool_payload(&second, false)["document"]["version"], 1);
    let documents = mcp_tool(
        &f,
        token,
        5,
        "list_knowledge_documents",
        json!({"knowledge_base_id":base}),
    )
    .await;
    let documents = tool_payload(&documents, false);
    assert_eq!(documents["documents"].as_array().unwrap().len(), 2);
    assert!(documents.get("storage_key").is_none());

    let found = mcp_tool(
        &f,
        token,
        6,
        "grop_knowledge",
        json!({"knowledge_base_id":base,"query":"共同检索标记","context_lines":1}),
    )
    .await;
    let found = tool_payload(&found, false);
    let hits = found["result"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2);
    assert!(
        hits.iter()
            .any(|hit| hit["path"] == "guides/deploy.md" && hit["line"] == 3)
    );
    assert!(
        hits.iter()
            .any(|hit| hit["path"] == "runbooks/rollback.md" && hit["line"] == 2)
    );
    assert!(
        hits.iter()
            .all(|hit| !hit["before"].as_array().unwrap().is_empty())
    );

    let downloaded = mcp_tool(
        &f,
        token,
        7,
        "download_knowledge_document",
        json!({"knowledge_base_id":base,"path":"guides/deploy.md"}),
    )
    .await;
    let downloaded = tool_payload(&downloaded, false);
    assert!(
        downloaded["document"]["content"]
            .as_str()
            .unwrap()
            .contains("先冻结版本")
    );
    assert_eq!(downloaded["document"]["version"], 1);

    let updated = mcp_tool_keyed(
        &f,
        token,
        8,
        "update_knowledge_document",
        json!({"knowledge_base_id":base,"path":"guides/deploy.md","expected_version":1,
            "content":"# 部署\n新版本只追加历史。\n共同检索标记。","change_summary":"MCP 更新"}),
        "knowledge-update-deploy",
    )
    .await;
    let updated = tool_payload(&updated, false);
    assert_eq!(updated["document"]["version"], 2);
    let update_replay = mcp_tool_keyed(
        &f,
        token,
        9,
        "update_knowledge_document",
        json!({"knowledge_base_id":base,"path":"guides/deploy.md","expected_version":1,
            "content":"# 部署\n新版本只追加历史。\n共同检索标记。","change_summary":"MCP 更新"}),
        "knowledge-update-deploy",
    )
    .await;
    assert_eq!(tool_payload(&update_replay, false), updated);

    let stale = mcp_tool_keyed(
        &f,
        token,
        10,
        "update_knowledge_document",
        json!({"knowledge_base_id":base,"path":"guides/deploy.md","expected_version":1,
            "content":"过期正文"}),
        "knowledge-update-stale",
    )
    .await;
    assert_eq!(tool_payload(&stale, true)["code"], "version_conflict");
    let historical = mcp_tool(
        &f,
        token,
        11,
        "download_knowledge_document",
        json!({"knowledge_base_id":base,"path":"guides/deploy.md","version":1}),
    )
    .await;
    let historical = tool_payload(&historical, false);
    assert!(
        historical["document"]["content"]
            .as_str()
            .unwrap()
            .contains("先冻结版本")
    );
    assert_eq!(historical["document"]["current_version"], 2);

    let (status, _, bytes) = call(
        &f.app,
        "POST",
        "/api/v1/knowledge-bases",
        Some(&cookie),
        None,
        Some(json!({"name":"范围外知识库"})),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let other_base: Value = serde_json::from_slice(&bytes).unwrap();
    let denied = mcp_tool_keyed(
        &f,
        token,
        12,
        "create_knowledge_document",
        json!({"knowledge_base_id":other_base["knowledge_base_id"],"name":"越权",
            "path":"denied.md","content":"不能创建"}),
        "knowledge-create-denied",
    )
    .await;
    assert_eq!(tool_payload(&denied, true)["code"], "tool_not_allowed");
}
