use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, StatusCode, header},
    routing::post,
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;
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
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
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

#[tokio::test]
#[ignore = "requires Docker and a local agent runtime image"]
async fn agent_node_model_runtime_e2e() {
    if std::env::var("NEXORA_AGENT_E2E").as_deref() != Ok("1") {
        return;
    }
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<PgConnectOptions>().unwrap();
    assert!(
        matches!(options.get_host(), "127.0.0.1" | "localhost" | "postgres")
            && options.get_database().unwrap().ends_with("_test")
    );
    let pool = nexora::connect(&url, None).await.unwrap();
    let app_pool = pool.clone();
    let owner = PgPool::connect(&url).await.unwrap();
    sqlx::raw_sql(include_str!("../seed.sql"))
        .execute(&owner)
        .await
        .unwrap();
    let manager_listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let manager_port = manager_listener.local_addr().unwrap().port();
    let git_root =
        std::env::temp_dir().join(format!("nexora-agent-node-git-{}", Uuid::new_v4().simple()));
    let git_base = format!("http://host.docker.internal:{manager_port}/git");
    let app = nexora::app_with_git(
        pool,
        false,
        git_root.clone(),
        git_base.clone(),
        "ssh://git@127.0.0.1:2222".into(),
    );
    let served_app = app.clone();
    tokio::spawn(async move {
        axum::serve(manager_listener, served_app).await.unwrap();
    });
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("an{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"节点模型测试租户","administrator":{"name":"节点模型管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let path = format!(
        "agent-runtime-{}",
        &Uuid::new_v4().simple().to_string()[..8]
    );
    let repository = call(
        &app,
        &admin,
        "POST",
        "repositories",
        json!({"name":path,"path":path,"initialize_readme":true}),
        200,
    )
    .await
    .1;
    let repository_id = repository["repository_id"].as_str().unwrap().to_owned();
    let clone_url = repository["clone_url"].as_str().unwrap().to_owned();
    let directory = format!(".nexora/repositories/{repository_id}");
    let git_command = format!(
        "set -e\ngit clone '{clone_url}' '{directory}'\ncd '{directory}'\ngit checkout -b agent/task origin/main\nprintf 'verified by container\\n' > agent-result.txt\ngit add agent-result.txt\ngit commit -m '完成容器 Git 验证'\ngit log -1 --format=%B\ngit push origin agent/task"
    );
    let fail = Arc::new(AtomicBool::new(false));
    let fail_for_server = fail.clone();
    let model_calls = Arc::new(AtomicUsize::new(0));
    let model_calls_for_server = model_calls.clone();
    let mock = Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap| {
            let fail = fail_for_server.clone();
            let model_calls = model_calls_for_server.clone();
            let git_command = git_command.clone();
            async move {
                if fail.load(Ordering::Relaxed) {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        [(header::CONTENT_TYPE, "application/json")],
                        json!({"error":"model failed"}).to_string(),
                    );
                }
                if headers
                    .get(header::AUTHORIZATION)
                    .and_then(|value| value.to_str().ok())
                    == Some("Bearer node-key")
                {
                    let call = model_calls.fetch_add(1, Ordering::Relaxed);
                    let chunk = if call == 0 {
                        json!({
                            "choices":[{
                                "delta":{
                                    "content":null,
                                    "tool_calls":[{
                                        "index":0,
                                        "id":"commit-repository-work",
                                        "type":"function",
                                        "function":{
                                            "name":"bash",
                                            "arguments":json!({"command":git_command}).to_string()
                                        }
                                    }]
                                },
                                "finish_reason":"tool_calls"
                            }]
                        })
                    } else if call == 1 {
                        json!({
                            "choices":[{
                                "delta":{
                                    "content":null,
                                    "tool_calls":[{
                                        "index":0,
                                        "id":"complete-node-task",
                                        "type":"function",
                                        "function":{
                                            "name":"mcp__nexora__complete_task",
                                            "arguments":"{\"action\":\"submit\",\"summary\":\"节点模型已通过 MCP 办理\",\"evidence\":[]}"
                                        }
                                    }]
                                },
                                "finish_reason":"tool_calls"
                            }]
                        })
                    } else {
                        json!({"choices":[{"delta":{"content":"节点模型结果"},"finish_reason":"stop"}]})
                    };
                    (
                        StatusCode::OK,
                        [(header::CONTENT_TYPE, "text/event-stream")],
                        format!("data: {chunk}\n\ndata: [DONE]\n\n"),
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        [(header::CONTENT_TYPE, "application/json")],
                        json!({"error":"unauthorized"}).to_string(),
                    )
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, mock).await.unwrap();
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"节点模型供应商","kind":"openai","base_url":format!("http://{address}/v1"),"api_key":"node-key"}),
        200,
    )
    .await;
    let provider_id = call(&app, &admin, "GET", "providers", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"节点模型","identifier":"node-model"}),
        200,
    )
    .await;
    let model_id = call(&app, &admin, "GET", "models", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"节点模型助手"}),
        200,
    )
    .await;
    let agent_id = call(&app, &admin, "GET", "agents", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":{"model_id":model_id,"prompt":"处理活动","tools":[],
            "knowledge_base_ids":[],"repositories":[repository_id],
            "repository_grants":[{"repository_id":repository_id,"access":"write","base_ref":"main","work_branch":"agent/task"}],
            "limits":{"max_tokens":10000,"max_cost":100.0,"currency":"CNY"},"output_schema":null}}),
        200,
    )
    .await;
    let templates = call(&app, &admin, "GET", "templates", Value::Null, 200)
        .await
        .1;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = call(
        &app,
        &admin,
        "GET",
        &format!("templates/{template_id}"),
        Value::Null,
        200,
    )
    .await
    .1["draft"]
        .clone();
    draft["flows"] = json!([{
        "key":"agent_model_flow","name":"智能体模型调用流程","start":"agent_model_node",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{"key":"agent_model_node","name":"智能体模型调用","mode":"direct","terminal":true,
             "executor":{"type":"agent","agent":agent_id},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]}],
        "edges":[]
    }]);
    draft["triggers"] = json!([{
        "key":"manual_agent_model","name":"手动发起智能体模型调用","type":"manual",
        "target_flow":"agent_model_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"节点模型项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = call(&app, &admin, "GET", "projects", Value::Null, 200)
        .await
        .1[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let linked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/repositories"),
        json!({"repository_id":repository_id,"target_branch":"main"}),
        200,
    )
    .await
    .1;
    assert_eq!(linked["status"], "active");
    let workspace_root =
        std::env::temp_dir().join(format!("nexora-wf-ws-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&workspace_root).unwrap();
    let image = std::env::var("NEXORA_AGENT_E2E_IMAGE")
        .unwrap_or_else(|_| "nexora-agent-runtime:local".into());
    unsafe {
        std::env::set_var("NEXORA_AGENT_IMAGE", &image);
        std::env::set_var(
            "NEXORA_AGENT_MANAGER_URL",
            format!("http://host.docker.internal:{manager_port}"),
        );
        std::env::set_var("NEXORA_AGENT_WORKSPACE_ROOT", &workspace_root);
        std::env::set_var("NEXORA_AGENT_GIT_HTTP_BASE", &git_base);
        std::env::set_var(
            "NEXORA_GIT_RUNTIME_HELPER",
            concat!(env!("CARGO_MANIFEST_DIR"), "/target/debug/nexora-api"),
        );
        std::env::set_var("NEXORA_DOCKER_BIN", "docker");
    }
    let record = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"节点模型活动","data":{}}),
        200,
    )
    .await
    .1;
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/agent_model_flow/instances"),
        json!({"record_ids":[record["record_id"]],"inputs":{}}),
        200,
    )
    .await
    .1;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let task_id = Uuid::parse_str(started["task_ids"][0].as_str().unwrap()).unwrap();
    let runtime_run: Uuid = sqlx::query_scalar(
        "SELECT r.id FROM agent_runtime_runs r
         JOIN agent_runtime_threads t ON t.id=r.thread_id
         WHERE t.origin_kind='workflow_task' AND t.origin_id=$1",
    )
    .bind(task_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let before = call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/instances/{instance_id}"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(before["status"], "running");
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let mut after = Value::Null;
    let mut runtime_state = String::new();
    for _ in 0..60 {
        let _ = nexora::worker::tick_tenant_with_git_root(&app_pool, tenant_id, &git_root)
            .await
            .unwrap();
        after = call(
            &app,
            &admin,
            "GET",
            &format!("projects/{project_id}/instances/{instance_id}"),
            Value::Null,
            200,
        )
        .await
        .1;
        runtime_state = sqlx::query_scalar("SELECT status FROM agent_runtime_runs WHERE id=$1")
            .bind(runtime_run)
            .fetch_one(&owner)
            .await
            .unwrap();
        if after["status"] == "completed" && runtime_state == "completed" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    assert_eq!(after["status"], "completed");
    assert_eq!(runtime_state, "completed");
    let runs = call(
        &app,
        &admin,
        "GET",
        &format!("agents/{agent_id}/runs"),
        Value::Null,
        200,
    )
    .await
    .1;
    let completed = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["status"] == "completed")
        .expect("resumed agent run should complete");
    assert!(
        completed["output"]["text"]
            .as_str()
            .unwrap()
            .contains("节点模型已通过 MCP 办理")
    );
    assert_eq!(model_calls.load(Ordering::Relaxed), 3);

    let repository_uuid = Uuid::parse_str(&repository_id).unwrap();
    let bare = git_root
        .join(tenant_id.to_string())
        .join(format!("{repository_id}.git"));
    let git_output = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .arg("--git-dir")
            .arg(&bare)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    assert_eq!(
        git_output(&["show", "agent/task:agent-result.txt"]),
        "verified by container\n"
    );
    let message = git_output(&["show", "-s", "--format=%B", "agent/task"]);
    assert!(message.contains(&format!("Nexora-Run-Id: {runtime_run}")));
    let (draft, head_oid): (bool, String) = sqlx::query_as(
        "SELECT draft,head_oid FROM pull_requests
         WHERE repository_id=$1 AND source_branch='agent/task' AND target_branch='main'",
    )
    .bind(repository_uuid)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(draft);
    assert_eq!(head_oid, git_output(&["rev-parse", "agent/task"]).trim());
    let active_tokens: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_tokens
         WHERE kind='runtime' AND run_id=$1 AND revoked_at IS NULL",
    )
    .bind(runtime_run)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(active_tokens, 0);
}
