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
    method: &str,
    path: &str,
    body: Value,
    headers: &[(&str, &str)],
    expected: u16,
) -> Value {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    for (key, value) in headers {
        builder = builder.header(*key, *value);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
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
        method,
        &format!("/api/v1/{path}"),
        body,
        &[],
        expected,
    )
    .await
}

async fn login(app: &Router, tenant: &str, username: &str) -> String {
    let builder = Request::builder()
        .method("POST")
        .uri("/api/v1/sessions")
        .header(header::CONTENT_TYPE, "application/json");
    let body = json!({"tenant":tenant,"username":username,"password":"Nexora-demo-42"});
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn create_agent(app: &Router, admin: &str) -> String {
    api(
        app,
        admin,
        "POST",
        "providers",
        json!({"name":"委托测试供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(app, admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        app,
        admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"委托测试模型","identifier":"delegation-model"}),
        200,
    )
    .await;
    let model = api(app, admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        app,
        admin,
        "POST",
        "agents",
        json!({"name":"委托办理助手"}),
        200,
    )
    .await;
    let agent = api(app, admin, "GET", "agents", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["name"] == "委托办理助手")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        app,
        admin,
        "PATCH",
        &format!("agents/{agent}"),
        json!({"definition":{"model_id":model,"prompt":"办理当前事项","tools":[],
            "knowledge_base_ids":[],"limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"},
            "output_schema":null}}),
        200,
    )
    .await;
    agent
}

async fn runtime_run(owner: &PgPool, delegation: &str) -> Uuid {
    sqlx::query_scalar("SELECT agent_run_id FROM task_delegations WHERE id=$1")
        .bind(Uuid::parse_str(delegation).unwrap())
        .fetch_one(owner)
        .await
        .unwrap()
}

async fn delegation_token(
    owner: &PgPool,
    tenant: Uuid,
    member: Uuid,
    project: Uuid,
    run: Uuid,
) -> String {
    let token = format!("nxmcp_test_{}", Uuid::new_v4().simple());
    let hash = Sha256::digest(token.as_bytes()).to_vec();
    sqlx::query(
        "INSERT INTO mcp_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           allowed_tools,project_ids,kind,run_id,attempt_no)
         VALUES($1,$2,'委托测试',$3,$4,$5,$6,'runtime',$7,1)",
    )
    .bind(tenant)
    .bind(member)
    .bind("nxmcp_test")
    .bind(hash)
    .bind(vec!["complete_task".to_owned()])
    .bind(vec![project])
    .bind(run)
    .execute(owner)
    .await
    .unwrap();
    token
}

async fn mcp_complete(app: &Router, token: &str, action: &str, expected_error: bool) -> Value {
    let response = request(
        app,
        None,
        "POST",
        "/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{
            "name":"complete_task","arguments":{"action":action,"summary":"智能体已办理并保存成果","evidence":[]},
            "_meta":{"nexora":{"idempotency_key":format!("delegation-{}",Uuid::new_v4().simple())}}
        }}),
        &[("Authorization", &format!("Bearer {token}"))],
        200,
    )
    .await;
    let result = &response["result"];
    assert_eq!(
        result["isError"].as_bool().unwrap(),
        expected_error,
        "{response}"
    );
    let text = result["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn git_local(dir: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "委托智能体")
        .env("GIT_AUTHOR_EMAIL", "agent@example.test")
        .env("GIT_COMMITTER_NAME", "委托智能体")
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
async fn delegation_requires_tool_and_reuses_task_completion() {
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let storage_root = std::env::temp_dir().join(format!(
        "nexora-delegation-storage-{}",
        Uuid::new_v4().simple()
    ));
    // This binary contains one test and must not write into development data.
    unsafe { std::env::set_var("NEXORA_WORKSPACE_ROOT", &storage_root) };
    let pool = nexora::connect(&url, None).await.unwrap();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let git_root = std::env::temp_dir().join(format!(
        "nexora-task-delegation-git-{}",
        Uuid::new_v4().simple()
    ));
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root.clone(),
        "http://127.0.0.1:3000/git".into(),
        "ssh://git@127.0.0.1:2222".into(),
    );
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("td{}", Uuid::new_v4().simple());
    api(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"委托测试租户","administrator":{"name":"委托管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let agent = create_agent(&app, &admin).await;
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
    api(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"委托测试项目","template_id":template}),
        200,
    )
    .await;
    let project = api(&app, &admin, "GET", "projects", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // 委托只从项目授权（purpose=delegation）解析执行者、版本与能力。
    let agent_version = api(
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
        json!({"expected_lock_version":0,"agent_version":agent_version,
            "purposes":["delegation"],"resources":{},"audience":{}}),
        200,
    )
    .await["binding_id"]
        .as_str()
        .unwrap()
        .to_owned();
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
         VALUES($1,$2,$3,true,$4) ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(Uuid::parse_str(&project).unwrap())
    .bind(Uuid::parse_str(&agent).unwrap())
    .bind(member)
    .execute(&owner)
    .await
    .unwrap();
    let activity = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/views/activity/records"),
        json!({"title":"委托活动","data":{"prepare_materials":false}}),
        200,
    )
    .await;
    let activity_id = activity["record_id"].as_str().unwrap().to_owned();
    let started = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/flows/prepare_materials/instances"),
        json!({"record_ids":[activity_id]}),
        200,
    )
    .await;
    let task = started["task_ids"][0].as_str().unwrap().to_owned();
    let material = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/views/materials/records"),
        json!({"title":"委托物料","data":{"quantity":2,"activity":activity_id}}),
        200,
    )
    .await;
    let material_id = material["record_id"].as_str().unwrap().to_owned();

    let options = api(
        &app,
        &admin,
        "GET",
        &format!("projects/{project}/tasks/{task}/delegation-options?record_id={material_id}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(options["completion_action"], "submit");
    assert_eq!(options["agents"][0]["id"], agent);
    let created = request(
        &app,
        Some(&admin),
        "POST",
        &format!("/api/v1/projects/{project}/tasks/{task}/delegations"),
        json!({"agent_id":agent,"record_id":material_id,
            "expected_task_version":options["task_version"],
            "expected_record_revision":options["record_revision"],"instruction":"直接办理"}),
        &[("Idempotency-Key", "delegate-complete-1")],
        202,
    )
    .await;
    let delegation = created["delegation"]["id"].as_str().unwrap().to_owned();
    assert_eq!(created["delegation"]["status"], "queued");
    let replayed = request(
        &app,
        Some(&admin),
        "POST",
        &format!("/api/v1/projects/{project}/tasks/{task}/delegations"),
        json!({"agent_id":agent,"record_id":material_id,
            "expected_task_version":options["task_version"],
            "expected_record_revision":options["record_revision"],"instruction":"直接办理"}),
        &[("Idempotency-Key", "delegate-complete-1")],
        202,
    )
    .await;
    assert_eq!(replayed["delegation"]["id"], delegation);
    let (root, root_owner, owner_kind, relative, spec): (Uuid, Uuid, String, String, Value) =
        sqlx::query_as(
            "SELECT d.workspace_root_id,w.owner_membership_id,w.owner_kind,w.relative_path,rr.spec
         FROM task_delegations d
         JOIN workspace_roots w ON w.id=d.workspace_root_id
         JOIN agent_runs rr ON rr.id=d.agent_run_id
         WHERE d.id=$1",
        )
        .bind(Uuid::parse_str(&delegation).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(root_owner, member);
    assert_eq!(owner_kind, "user");
    assert_eq!(
        relative,
        format!("{tenant}/users/{member}/projects/{project}")
    );
    assert!(storage_root.join(relative).is_dir());
    assert_eq!(spec["environment"]["snapshot_id"], root.to_string());
    assert_eq!(spec["mcp_servers"][0]["required"], true);
    let run = runtime_run(&owner, &delegation).await;
    let token = delegation_token(
        &owner,
        tenant,
        member,
        Uuid::parse_str(&project).unwrap(),
        run,
    )
    .await;
    let wrong = mcp_complete(&app, &token, "approve", true).await;
    assert_eq!(wrong["code"], "invalid_arguments");
    let pending: String = sqlx::query_scalar("SELECT status FROM tasks WHERE id=$1")
        .bind(Uuid::parse_str(&task).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(pending, "pending");
    let completed = mcp_complete(&app, &token, "submit", false).await;
    assert_eq!(completed["success"], true);
    assert_eq!(completed["task_status"], "completed");
    assert_eq!(completed["current_node"], "prepare_list");
    let replay = mcp_complete(&app, &token, "submit", false).await;
    assert_eq!(replay["request_id"], completed["request_id"]);
    let status: String = sqlx::query_scalar("SELECT status FROM task_delegations WHERE id=$1")
        .bind(Uuid::parse_str(&delegation).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(status, "succeeded");

    // A terminal model response without the completion tool remains pending.
    let next_task = completed["next_task_ids"][0].as_str().unwrap().to_owned();
    api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/tasks/{next_task}/actions"),
        json!({"action":"claim","expected_task_version":1}),
        200,
    )
    .await;
    let options2 = api(
        &app,
        &admin,
        "GET",
        &format!("projects/{project}/tasks/{next_task}/delegation-options?record_id={material_id}"),
        Value::Null,
        200,
    )
    .await;
    let create_path = format!("/api/v1/projects/{project}/tasks/{next_task}/delegations");
    let create_input = json!({"agent_id":agent,"record_id":material_id,
        "expected_task_version":options2["task_version"],
        "expected_record_revision":options2["record_revision"],"instruction":"只回复，不提交"});
    let (created2, concurrent) = tokio::join!(
        request(
            &app,
            Some(&admin),
            "POST",
            &create_path,
            create_input.clone(),
            &[("Idempotency-Key", "delegate-concurrent-1")],
            202,
        ),
        request(
            &app,
            Some(&admin),
            "POST",
            &create_path,
            create_input,
            &[("Idempotency-Key", "delegate-concurrent-1")],
            202,
        )
    );
    let delegation2 = created2["delegation"]["id"].as_str().unwrap().to_owned();
    assert_eq!(concurrent["delegation"]["id"], delegation2);
    let run2 = runtime_run(&owner, &delegation2).await;
    sqlx::query("UPDATE agent_runs SET status='completed',result='{\"output_text\":\"已办理\"}',finished_at=now(),updated_at=now() WHERE id=$1")
        .bind(run2)
        .execute(&owner)
        .await
        .unwrap();
    nexora::worker::tick_tenant_with_git_root(&pool, tenant, &git_root)
        .await
        .unwrap();
    let waiting: String = sqlx::query_scalar("SELECT status FROM task_delegations WHERE id=$1")
        .bind(Uuid::parse_str(&delegation2).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(waiting, "waiting_action");
    let task_status: String = sqlx::query_scalar("SELECT status FROM tasks WHERE id=$1")
        .bind(Uuid::parse_str(&next_task).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(task_status, "claimed");
    api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/tasks/{next_task}/delegations/{delegation2}/cancel"),
        Value::Null,
        200,
    )
    .await;
    let cancelled: String = sqlx::query_scalar("SELECT status FROM task_delegations WHERE id=$1")
        .bind(Uuid::parse_str(&delegation2).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert_eq!(cancelled, "cancelled");
    api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/tasks/{next_task}/actions"),
        json!({"action":"submit","record_id":material_id,
            "expected_task_version":options2["task_version"],
            "expected_record_revision":options2["record_revision"]}),
        200,
    )
    .await;

    // A writable delegation must produce an audited work branch before the
    // completion tool may advance the flow and create its draft PR.
    let path = format!(
        "delegation-git-{}",
        &Uuid::new_v4().simple().to_string()[..8]
    );
    let repository = api(
        &app,
        &admin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await;
    let repository_id = Uuid::parse_str(repository["repository_id"].as_str().unwrap()).unwrap();
    let linked = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/repositories"),
        json!({"repository_id":repository_id,"target_branch":"main"}),
        200,
    )
    .await;
    assert_eq!(linked["status"], "active");
    let detail = api(
        &app,
        &admin,
        "GET",
        &format!("agents/{agent}"),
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
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent}"),
        json!({"definition":definition}),
        200,
    )
    .await;
    // 新定义版本要升级项目授权，并补齐仓库写资源映射与资源管理员确认。
    let new_version = api(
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
    api(
        &app,
        &admin,
        "PUT",
        &format!("projects/{project}/agent-bindings/{agent}"),
        json!({"expected_lock_version":1,"agent_version":new_version,
            "purposes":["delegation"],
            "resources":{"source":[{"type":"repository","id":repository_id,"access":"work_branch_write"}]},
            "audience":{}}),
        200,
    )
    .await;
    let grants = api(
        &app,
        &admin,
        "GET",
        &format!("agent-bindings/{binding}/grants"),
        Value::Null,
        200,
    )
    .await;
    let grant_id = grants["grants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|grant| grant["resource_id"] == json!(repository_id))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "PUT",
        &format!("agent-bindings/{binding}/grants/{grant_id}"),
        json!({"status":"granted"}),
        200,
    )
    .await;

    let activity = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/views/activity/records"),
        json!({"title":"委托代码活动","data":{"prepare_materials":false}}),
        200,
    )
    .await;
    let activity_id = activity["record_id"].as_str().unwrap().to_owned();
    let started = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/flows/prepare_materials/instances"),
        json!({"record_ids":[activity_id]}),
        200,
    )
    .await;
    let git_task = started["task_ids"][0].as_str().unwrap().to_owned();
    let material = api(
        &app,
        &admin,
        "POST",
        &format!("projects/{project}/views/materials/records"),
        json!({"title":"委托代码物料","data":{"quantity":1,"activity":activity_id}}),
        200,
    )
    .await;
    let material_id = material["record_id"].as_str().unwrap().to_owned();
    let options = api(
        &app,
        &admin,
        "GET",
        &format!("projects/{project}/tasks/{git_task}/delegation-options?record_id={material_id}"),
        Value::Null,
        200,
    )
    .await;
    let created = request(
        &app,
        Some(&admin),
        "POST",
        &format!("/api/v1/projects/{project}/tasks/{git_task}/delegations"),
        json!({"agent_id":agent,"record_id":material_id,"repository_id":repository_id,
            "expected_task_version":options["task_version"],
            "expected_record_revision":options["record_revision"],"instruction":"完成代码变更"}),
        &[("Idempotency-Key", "delegate-git-complete-1")],
        202,
    )
    .await;
    let delegation = created["delegation"]["id"].as_str().unwrap().to_owned();
    let run = runtime_run(&owner, &delegation).await;
    let versions: Value = sqlx::query_scalar("SELECT input_versions FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&owner)
        .await
        .unwrap();
    let base = versions["repository_grants"][0]["base_commit"]
        .as_str()
        .unwrap()
        .to_owned();
    let agent_version = versions["agent_version"].as_str().unwrap();
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(run)
        .execute(&owner)
        .await
        .unwrap();

    let bare = git_root
        .join(tenant.to_string())
        .join(format!("{repository_id}.git"));
    let work = git_root.join("delegation-test-work");
    git_local(
        &git_root,
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    );
    git_local(&work, &["checkout", "-b", "agent/task", "origin/main"]);
    std::fs::write(work.join("delegated-result.txt"), "verified\n").unwrap();
    git_local(&work, &["add", "delegated-result.txt"]);
    let message = format!(
        "办理委托任务\n\nNexora-Agent-Id: {agent}\nNexora-Agent-Version: {agent_version}\nNexora-Task-Id: {git_task}\nNexora-Run-Id: {run}"
    );
    git_local(&work, &["commit", "-m", &message]);
    let head = git_local(&work, &["rev-parse", "HEAD"]);
    git_local(
        &git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "fetch",
            work.to_str().unwrap(),
            "agent/task",
        ],
    );
    git_local(
        &git_root,
        &[
            "--git-dir",
            bare.to_str().unwrap(),
            "update-ref",
            "refs/heads/agent/task",
            &head,
        ],
    );

    let token = delegation_token(
        &owner,
        tenant,
        member,
        Uuid::parse_str(&project).unwrap(),
        run,
    )
    .await;
    let completed = mcp_complete(&app, &token, "submit", false).await;
    assert_eq!(completed["success"], true);
    assert_eq!(completed["task_status"], "completed");
    assert_eq!(
        completed["repositories"][0]["repository_id"],
        json!(repository_id)
    );
    assert_eq!(completed["repositories"][0]["commit_oid"], json!(head));
    assert!(completed["repositories"][0]["pull_request_id"].is_string());
    let (draft, source_branch, target_branch, base_oid, head_oid): (
        bool,
        String,
        String,
        String,
        String,
    ) = sqlx::query_as(
        "SELECT draft,source_branch,target_branch,base_oid,head_oid FROM pull_requests
         WHERE repository_id=$1 AND source_branch='agent/task'",
    )
    .bind(repository_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(draft);
    assert_eq!(source_branch, "agent/task");
    assert_eq!(target_branch, "main");
    assert_eq!(base_oid, base);
    assert_eq!(head_oid, head);
}
