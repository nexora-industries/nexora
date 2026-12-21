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

struct Fixture {
    app: Router,
    pool: PgPool,
    owner: PgPool,
    tenant: Uuid,
    member: Uuid,
    project: Uuid,
    agent: Uuid,
    git_root: std::path::PathBuf,
    admin: String,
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
    let git_root =
        std::env::temp_dir().join(format!("nexora-workflow-mcp-{}", Uuid::new_v4().simple()));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1:3000/git".into(),
        "ssh://git@127.0.0.1:2222".into(),
    );
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("wm{}", Uuid::new_v4().simple());
    api(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"流程 MCP 测试租户","administrator":{"name":"流程管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    api(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"流程 MCP 供应商","kind":"mock"}),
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
        json!({"provider_id":provider,"name":"流程 MCP 模型","identifier":"workflow-mcp-model"}),
        200,
    )
    .await;
    let model = api(&app, &admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"流程 MCP 助手"}),
        200,
    )
    .await;
    let agent = api(&app, &admin, "GET", "agents", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["name"] == "流程 MCP 助手")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent}"),
        json!({"definition":{"model_id":model,"prompt":"直接办理并通过 MCP 提交",
            "tools":["update_record","create_record"],"knowledge_base_ids":[],
            "limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"},"output_schema":null}}),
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
    draft["flows"] = json!([{
        "key":"mcp_flow","name":"MCP 显式办理流程","start":"agent_work",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[
            {"key":"agent_work","name":"智能体办理","mode":"direct","terminal":false,
             "executor":{"type":"agent","agent":agent},
             "views":[{"view":"activity","actions":["view","create","update","submit"],"scope":"input"}]},
            {"key":"human_review","name":"人工复核","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","approve"],"scope":"input"}]}
        ],
        "edges":[{"from":"agent_work","to":"human_review","kind":"normal"}]
    }]);
    draft["triggers"] = json!([{
        "key":"manual_mcp","name":"手动发起 MCP 流程","type":"manual",
        "target_flow":"mcp_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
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
        json!({"name":"流程 MCP 项目","template_id":template}),
        200,
    )
    .await;
    let project = Uuid::parse_str(
        api(&app, &admin, "GET", "projects", Value::Null, 200).await[0]["id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let (tenant, member): (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.id,m.id FROM tenants t JOIN memberships m ON m.tenant_id=t.id
         JOIN users u ON u.id=m.user_id WHERE t.code=$1 AND u.username='chen'",
    )
    .bind(&code)
    .fetch_one(&owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_agents(tenant_id,project_id,agent_id,enabled,added_by)
         VALUES($1,$2,$3,true,$4)",
    )
    .bind(tenant)
    .bind(project)
    .bind(Uuid::parse_str(&agent).unwrap())
    .bind(member)
    .execute(&owner)
    .await
    .unwrap();
    Fixture {
        app,
        pool,
        owner,
        tenant,
        member,
        project,
        agent: Uuid::parse_str(&agent).unwrap(),
        git_root,
        admin,
    }
}

struct Started {
    record: Uuid,
    task: Uuid,
    instance: Uuid,
    run: Uuid,
}

async fn start_instance(f: &Fixture, title: &str) -> Started {
    let record = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{}/views/activity/records", f.project),
        json!({"title":title,"data":{}}),
        200,
    )
    .await;
    let record = Uuid::parse_str(record["record_id"].as_str().unwrap()).unwrap();
    let started = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{}/flows/mcp_flow/instances", f.project),
        json!({"record_ids":[record],"inputs":{}}),
        200,
    )
    .await;
    let task = Uuid::parse_str(started["task_ids"][0].as_str().unwrap()).unwrap();
    let instance = Uuid::parse_str(started["instance_id"].as_str().unwrap()).unwrap();
    let run = sqlx::query_scalar(
        "SELECT r.id FROM agent_runs r
         JOIN agent_threads th ON th.id=r.thread_id
         WHERE th.origin_kind='workflow_task' AND th.origin_id=$1
         ORDER BY r.created_at DESC,r.id DESC LIMIT 1",
    )
    .bind(task)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    Started {
        record,
        task,
        instance,
        run,
    }
}

async fn runtime_token(f: &Fixture, run: Uuid, tools: Vec<&str>) -> String {
    let token = format!("nxmcp_test_{}", Uuid::new_v4().simple());
    let hash = Sha256::digest(token.as_bytes()).to_vec();
    sqlx::query(
        "INSERT INTO mcp_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           allowed_tools,project_ids,kind,run_id,attempt_no)
         VALUES($1,$2,'流程运行测试',$3,$4,$5,$6,'runtime',$7,1)",
    )
    .bind(f.tenant)
    .bind(f.member)
    .bind("nxmcp_test")
    .bind(hash)
    .bind(tools.into_iter().map(str::to_owned).collect::<Vec<_>>())
    .bind(vec![f.project])
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    token
}

async fn mcp(f: &Fixture, token: &str, id: i64, name: &str, arguments: Value) -> Value {
    request(
        &f.app,
        None,
        Some(token),
        "POST",
        "/mcp",
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{
            "name":name,"arguments":arguments,
            "_meta":{"nexora":{"idempotency_key":format!("workflow-mcp-{id}")}}
        }}),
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
    let text = result["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or_else(|_| json!({"text":text}))
}

async fn task_state(owner: &PgPool, task: Uuid) -> (String, i32) {
    sqlx::query_as("SELECT status,version FROM tasks WHERE id=$1")
        .bind(task)
        .fetch_one(owner)
        .await
        .unwrap()
}

#[tokio::test]
async fn workflow_side_effects_require_explicit_mcp_calls() {
    let f = fixture().await;
    let started = start_instance(&f, "MCP 原始活动").await;
    assert_eq!(task_state(&f.owner, started.task).await.0, "pending");
    let (status, spec, versions): (String, Value, Value) =
        sqlx::query_as("SELECT status,spec,input_versions FROM agent_runs WHERE id=$1")
            .bind(started.run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(status, "queued");
    let mut tools: Vec<String> = spec["mcp_servers"][0]["enabled_tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    tools.sort();
    assert_eq!(
        tools,
        vec!["complete_task", "create_record", "update_record"]
    );
    assert_eq!(versions["task_version"], json!(1));
    assert_eq!(versions["records"][0]["record_id"], json!(started.record));
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(started.run)
        .execute(&f.owner)
        .await
        .unwrap();
    let token = runtime_token(
        &f,
        started.run,
        vec!["update_record", "create_record", "complete_task"],
    )
    .await;

    let wrong_action = mcp(
        &f,
        &token,
        1,
        "complete_task",
        json!({"action":"approve","summary":"错误动作"}),
    )
    .await;
    tool_payload(&wrong_action, true);
    assert_eq!(task_state(&f.owner, started.task).await.0, "pending");

    let stale = mcp(
        &f,
        &token,
        2,
        "update_record",
        json!({"record_id":started.record,"expected_revision":99,"title":"不应覆盖"}),
    )
    .await;
    tool_payload(&stale, true);
    let title: String = sqlx::query_scalar("SELECT title FROM records WHERE id=$1")
        .bind(started.record)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(title, "MCP 原始活动");

    // Runtime credentials stop working as soon as the principal is disabled.
    sqlx::query("UPDATE memberships SET active=false WHERE id=$1")
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();
    request(
        &f.app,
        None,
        Some(&token),
        "POST",
        "/mcp",
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
            "name":"update_record","arguments":{
                "record_id":started.record,"expected_revision":1,"title":"不应写入"
            }
        }}),
        401,
    )
    .await;
    sqlx::query("UPDATE memberships SET active=true WHERE id=$1")
        .bind(f.member)
        .execute(&f.owner)
        .await
        .unwrap();

    let missing_key = request(
        &f.app,
        None,
        Some(&token),
        "POST",
        "/mcp",
        json!({"jsonrpc":"2.0","id":30,"method":"tools/call","params":{
            "name":"update_record","arguments":{
                "record_id":started.record,"expected_revision":1,"title":"缺少幂等键"
            }
        }}),
        200,
    )
    .await
    .1;
    assert_eq!(missing_key["error"]["code"], -32602);
    assert!(
        missing_key["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Idempotency-Key")
    );

    let updated = mcp(
        &f,
        &token,
        4,
        "update_record",
        json!({"record_id":started.record,"expected_revision":1,"title":"MCP 已修改"}),
    )
    .await;
    assert_eq!(tool_payload(&updated, false)["revision"], json!(2));
    let frozen_revision: i64 = sqlx::query_scalar(
        "SELECT (input_versions->'records'->0->>'revision')::bigint
         FROM agent_runs WHERE id=$1",
    )
    .bind(started.run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(frozen_revision, 2, "合法更新必须同步本运行的记录基线");

    let created = mcp(
        &f,
        &token,
        5,
        "create_record",
        json!({"view_key":"activity","title":"MCP 新增成果","body":"由显式工具创建","data":{}}),
    )
    .await;
    let created_id = tool_payload(&created, false)["record_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let created_title: String = sqlx::query_scalar("SELECT title FROM records WHERE id=$1")
        .bind(Uuid::parse_str(&created_id).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(created_title, "MCP 新增成果");

    sqlx::query("UPDATE tasks SET version=version+1 WHERE id=$1")
        .bind(started.task)
        .execute(&f.owner)
        .await
        .unwrap();
    let stale_task = mcp(
        &f,
        &token,
        6,
        "complete_task",
        json!({"action":"submit","summary":"固定任务版本已变化"}),
    )
    .await;
    tool_payload(&stale_task, true);
    sqlx::query("UPDATE tasks SET version=version-1 WHERE id=$1")
        .bind(started.task)
        .execute(&f.owner)
        .await
        .unwrap();

    let completed = mcp(
        &f,
        &token,
        7,
        "complete_task",
        json!({"action":"submit","summary":"记录已修改并新增成果，提交人工复核","evidence":[created_id]}),
    )
    .await;
    let completion = tool_payload(&completed, false);
    assert_eq!(completion["success"], json!(true));
    assert_eq!(completion["task_status"], json!("completed"));
    assert_eq!(completion["current_node"], json!("human_review"));
    assert_eq!(task_state(&f.owner, started.task).await.0, "completed");
    let record_status: String = sqlx::query_scalar("SELECT status FROM records WHERE id=$1")
        .bind(started.record)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(record_status, "submitted");
    let (instance_status, current_node): (String, Option<String>) =
        sqlx::query_as("SELECT status,current_node FROM flow_instances WHERE id=$1")
            .bind(started.instance)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(instance_status, "running");
    assert_eq!(current_node.as_deref(), Some("human_review"));
    let next_tasks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tasks WHERE instance_id=$1 AND node_key='human_review' AND status='pending'",
    )
    .bind(started.instance)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(next_tasks, 1);

    let duplicate = mcp(
        &f,
        &token,
        8,
        "complete_task",
        json!({"action":"submit","summary":"不得重复推进"}),
    )
    .await;
    tool_payload(&duplicate, true);

    // Run-scoped tools cannot be attached to a normal user token at all.
    api(
        &f.app,
        &f.admin,
        "POST",
        "mcp-tokens",
        json!({"name":"普通用户令牌","allowed_tools":["complete_task"]}),
        422,
    )
    .await;

    // An allowed_tools omission is enforced before entering the tool service.
    let limited = runtime_token(&f, started.run, vec!["complete_task"]).await;
    let denied = mcp(
        &f,
        &limited,
        10,
        "update_record",
        json!({"record_id":started.record,"expected_revision":2,"title":"越权修改"}),
    )
    .await;
    assert!(denied["error"].is_object(), "{denied}");
}

#[tokio::test]
async fn terminal_text_and_forged_json_never_advance_workflow() {
    let f = fixture().await;
    for (title, output) in [
        ("普通文本活动", "工作已完成".to_owned()),
        (
            "伪造 JSON 活动",
            json!({
                "created_records":[{"view_key":"activity","title":"伪造记录","data":{}}],
                "updated_records":[{"record_id":Uuid::nil(),"title":"伪造修改"}],
                "workspace_operations":[{"op":"write","path":" forged.txt ","content":"bad"}],
                "actions":["submit","create_record"]
            })
            .to_string(),
        ),
    ] {
        let started = start_instance(&f, title).await;
        sqlx::query(
            "UPDATE agent_runs SET status='completed',finished_at=now(),result=$2 WHERE id=$1",
        )
        .bind(started.run)
        .bind(json!({"output_text":output,"structured":{"action":"submit"}}))
        .execute(&f.owner)
        .await
        .unwrap();
        nexora::worker::tick_tenant(&f.pool, f.tenant)
            .await
            .unwrap();
        assert_eq!(task_state(&f.owner, started.task).await.0, "failed");
        let (status, current_node): (String, Option<String>) =
            sqlx::query_as("SELECT status,current_node FROM flow_instances WHERE id=$1")
                .bind(started.instance)
                .fetch_one(&f.owner)
                .await
                .unwrap();
        assert_eq!(status, "running");
        assert_eq!(current_node.as_deref(), Some("agent_work"));
        let (record_title, record_status, revision): (String, String, i32) =
            sqlx::query_as("SELECT title,status,revision FROM records WHERE id=$1")
                .bind(started.record)
                .fetch_one(&f.owner)
                .await
                .unwrap();
        assert_eq!(record_title, title);
        assert_eq!(record_status, "draft");
        assert_eq!(revision, 1);
    }
    let forged_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM records WHERE project_id=$1 AND title='伪造记录'")
            .bind(f.project)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(forged_count, 0);
}

fn git_local(dir: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "流程智能体")
        .env("GIT_AUTHOR_EMAIL", "agent@example.test")
        .env("GIT_COMMITTER_NAME", "流程智能体")
        .env("GIT_COMMITTER_EMAIL", "agent@example.test")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
async fn workflow_git_changes_are_verified_before_completion() {
    let f = fixture().await;
    let path = format!("agent-git-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let repository = api(
        &f.app,
        &f.admin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repository_id = Uuid::parse_str(repository["repository_id"].as_str().unwrap()).unwrap();
    let linked = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{}/repositories", f.project),
        json!({"repository_id":repository_id,"target_branch":"main"}),
        200,
    )
    .await;
    assert_eq!(linked["status"], "active");

    let detail = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await;
    let mut definition = detail["draft"].clone();
    definition["repositories"] = json!([repository_id]);
    definition["repository_grants"] = json!([{
        "repository_id":repository_id,
        "access":"write",
        "base_ref":"main",
        "work_branch":"agent/task"
    }]);
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":definition}),
        200,
    )
    .await;

    // A writable grant without changes completes normally and creates no PR.
    let empty = start_instance(&f, "无代码变更活动").await;
    let (spec, versions): (Value, Value) =
        sqlx::query_as("SELECT spec,input_versions FROM agent_runs WHERE id=$1")
            .bind(empty.run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(
        versions["repository_grants"][0]["repository_id"],
        json!(repository_id)
    );
    assert!(versions["repository_grants"][0]["base_commit"].is_string());
    let tools: Vec<&str> = spec["toolbox"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for expected in ["bash", "read", "write", "edit"] {
        assert!(tools.contains(&expected));
    }
    assert!(spec["system_prompt"].as_str().unwrap().contains("bash"));
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(empty.run)
        .execute(&f.owner)
        .await
        .unwrap();
    let empty_token = runtime_token(&f, empty.run, vec!["complete_task"]).await;
    let empty_completion = mcp(
        &f,
        &empty_token,
        20,
        "complete_task",
        json!({"action":"submit","summary":"无需修改代码"}),
    )
    .await;
    let empty_result = tool_payload(&empty_completion, false);
    assert_eq!(empty_result["repositories"], json!([]));
    assert_eq!(task_state(&f.owner, empty.task).await.0, "completed");

    // The second run pushes an audited work branch. A moved baseline and an
    // unaudited foreign commit must each block completion without side effects.
    let started = start_instance(&f, "需要代码变更活动").await;
    let versions: Value = sqlx::query_scalar("SELECT input_versions FROM agent_runs WHERE id=$1")
        .bind(started.run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let base = versions["repository_grants"][0]["base_commit"]
        .as_str()
        .unwrap()
        .to_owned();
    let agent_version = versions["agent_version"]
        .as_str()
        .unwrap()
        .parse::<i64>()
        .unwrap();
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(started.run)
        .execute(&f.owner)
        .await
        .unwrap();
    let token = runtime_token(&f, started.run, vec!["complete_task"]).await;

    let bare = f
        .git_root
        .join(f.tenant.to_string())
        .join(format!("{repository_id}.git"));
    let work = f.git_root.join("workflow-test-work");
    git_local(
        &f.git_root,
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    );
    git_local(&work, &["checkout", "-b", "agent/task", "origin/main"]);
    std::fs::write(work.join("agent-result.txt"), "verified\n").unwrap();
    git_local(&work, &["add", "agent-result.txt"]);
    let message = format!(
        "实现当前任务\n\nNexora-Agent-Id: {}\nNexora-Agent-Version: {agent_version}\nNexora-Task-Id: {}\nNexora-Run-Id: {}",
        f.agent, started.task, started.run
    );
    git_local(&work, &["commit", "-m", &message]);
    let valid_head = git_local(&work, &["rev-parse", "HEAD"]);
    git_local(
        &f.git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "fetch",
            work.to_str().unwrap(),
            "agent/task",
        ],
    );
    git_local(
        &f.git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "refs/heads/agent/task",
            &valid_head,
        ],
    );

    git_local(
        &f.git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "refs/heads/main",
            &valid_head,
            &base,
        ],
    );
    let moved = mcp(
        &f,
        &token,
        21,
        "complete_task",
        json!({"action":"submit","summary":"基线变化不得完成"}),
    )
    .await;
    assert_eq!(tool_payload(&moved, true)["code"], "conflict");
    assert_eq!(task_state(&f.owner, started.task).await.0, "pending");
    let pulls: i64 =
        sqlx::query_scalar("SELECT count(*) FROM pull_requests WHERE repository_id=$1")
            .bind(repository_id)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(pulls, 0);
    git_local(
        &f.git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "refs/heads/main",
            &base,
            &valid_head,
        ],
    );

    std::fs::write(work.join("foreign.txt"), "foreign\n").unwrap();
    git_local(&work, &["add", "foreign.txt"]);
    git_local(&work, &["commit", "-m", "缺少当前 Run 审计信息"]);
    let foreign_head = git_local(&work, &["rev-parse", "HEAD"]);
    git_local(
        &f.git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "fetch",
            work.to_str().unwrap(),
            "agent/task",
        ],
    );
    git_local(
        &f.git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "refs/heads/agent/task",
            &foreign_head,
        ],
    );
    let foreign = mcp(
        &f,
        &token,
        22,
        "complete_task",
        json!({"action":"submit","summary":"外部提交不得完成"}),
    )
    .await;
    assert_eq!(tool_payload(&foreign, true)["code"], "conflict");
    assert_eq!(task_state(&f.owner, started.task).await.0, "pending");
    git_local(
        &f.git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "refs/heads/agent/task",
            &valid_head,
            &foreign_head,
        ],
    );

    let completed = mcp(
        &f,
        &token,
        23,
        "complete_task",
        json!({"action":"submit","summary":"代码已提交并推送"}),
    )
    .await;
    let completion = tool_payload(&completed, false);
    assert_eq!(
        completion["repositories"][0]["repository_id"],
        json!(repository_id)
    );
    assert_eq!(
        completion["repositories"][0]["commit_oid"],
        json!(valid_head)
    );
    assert_eq!(task_state(&f.owner, started.task).await.0, "completed");
    let (draft, source, target, head): (bool, String, String, String) = sqlx::query_as(
        "SELECT draft,source_branch,target_branch,head_oid FROM pull_requests WHERE repository_id=$1",
    )
    .bind(repository_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert!(draft);
    assert_eq!(source, "agent/task");
    assert_eq!(target, "main");
    assert_eq!(head, valid_head);
}

#[tokio::test]
async fn agent_trigger_requires_flow_start_capability() {
    let f = fixture().await;
    let detail = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await;
    let mut definition = detail["draft"].clone();
    definition["tools"] = json!(["start_flow", "update_record", "create_record"]);
    definition["capabilities"] = json!(["record.read"]);
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":definition}),
        200,
    )
    .await;
    let started = start_instance(&f, "流程发起能力活动").await;
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(started.run)
        .execute(&f.owner)
        .await
        .unwrap();
    let token = runtime_token(
        &f,
        started.run,
        vec![
            "start_flow",
            "update_record",
            "create_record",
            "complete_task",
        ],
    )
    .await;
    // 版本未声明 flow.start：即使触发器允许该智能体，也不能发起流程。
    let denied = mcp(
        &f,
        &token,
        21,
        "start_flow",
        json!({"trigger_key":"agent_chain","record_ids":[started.record],"inputs":{}}),
    )
    .await;
    assert!(denied["result"]["isError"].as_bool().unwrap(), "{denied}");
    let payload = tool_payload(&denied, true);
    assert_eq!(payload["code"], "flow_start_not_allowed");

    // 发布带 flow.start 能力与 start_flow 工具的新版本后，能力门通过；
    // 递归启动同一流程范围仍被单独的循环限制拦住。
    let detail = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await;
    let mut definition = detail["draft"].clone();
    definition["tools"] = json!(["start_flow", "update_record", "create_record"]);
    definition["capabilities"] = json!(["flow.start", "record.read"]);
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":definition}),
        200,
    )
    .await;
    // 以项目快照补齐目标触发器（模板校验会拒绝自引用触发，因此这里直接写
    // 项目快照，验证能力门通过后的递归限制仍独立生效）。
    let mut snapshot: Value = sqlx::query_scalar("SELECT snapshot FROM projects WHERE id=$1")
        .bind(f.project)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    snapshot["triggers"].as_array_mut().unwrap().push(json!({
        "key":"agent_chain","name":"智能体发起 MCP 流程","type":"agent",
        "target_flow":"mcp_flow","enabled":true,"agents":[f.agent.to_string()],
        "views":["activity"]
    }));
    sqlx::query("UPDATE projects SET snapshot=$2 WHERE id=$1")
        .bind(f.project)
        .bind(&snapshot)
        .execute(&f.owner)
        .await
        .unwrap();
    let started2 = start_instance(&f, "流程发起能力活动二").await;
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(started2.run)
        .execute(&f.owner)
        .await
        .unwrap();
    let token2 = runtime_token(
        &f,
        started2.run,
        vec![
            "start_flow",
            "update_record",
            "create_record",
            "complete_task",
        ],
    )
    .await;
    let recursed = mcp(
        &f,
        &token2,
        22,
        "start_flow",
        json!({"trigger_key":"agent_chain","record_ids":[started2.record],"inputs":{}}),
    )
    .await;
    assert!(
        recursed["result"]["isError"].as_bool().unwrap(),
        "{recursed}"
    );
    let payload = tool_payload(&recursed, true);
    assert_ne!(payload["code"], "flow_start_not_allowed");
    assert!(
        payload["error"]
            .as_str()
            .is_some_and(|text| text.contains("递归")),
        "{payload}"
    );

    // 触发器的 views 声明允许的来源记录范围：activity 记录不在 ["other_view"] 内。
    // 另复制一份目标流程，避免与当前实例同流程的递归前置检查先命中。
    let mut copied = snapshot["flows"][0].clone();
    copied["key"] = json!("mcp_chain_target");
    copied["name"] = json!("智能体发起目标流程");
    snapshot["flows"].as_array_mut().unwrap().push(copied);
    snapshot["triggers"].as_array_mut().unwrap().push(json!({
        "key":"agent_chain_other","name":"来源范围受限触发","type":"agent",
        "target_flow":"mcp_chain_target","enabled":true,"agents":[f.agent.to_string()],
        "views":["other_view"]
    }));
    sqlx::query("UPDATE projects SET snapshot=$2 WHERE id=$1")
        .bind(f.project)
        .bind(&snapshot)
        .execute(&f.owner)
        .await
        .unwrap();
    let outside = mcp(
        &f,
        &token2,
        23,
        "start_flow",
        json!({"trigger_key":"agent_chain_other","record_ids":[started2.record],"inputs":{}}),
    )
    .await;
    assert!(outside["result"]["isError"].as_bool().unwrap(), "{outside}");
    let payload = tool_payload(&outside, true);
    assert!(
        payload["error"]
            .as_str()
            .is_some_and(|text| text.contains("来源范围")),
        "{payload}"
    );
}
