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

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await.1
}

#[tokio::test]
async fn agent_run_job_enqueues_then_worker_resumes_after_runner_completes() {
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
    let app = nexora::app(pool, false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("aj{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"智能体工具任务测试","administrator":{"name":"工具任务管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"工具任务供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider_id = get(&app, &admin, "providers").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"工具任务模型","identifier":"job-model"}),
        200,
    )
    .await;
    let model_id = get(&app, &admin, "models").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let pool_created = call(
        &app,
        &admin,
        "POST",
        "resource-pools",
        json!({"name":"智能体工具池","kind":"docker","max_concurrent":1}),
        200,
    )
    .await
    .1;
    let resource_pool_id = pool_created["pool_id"].as_str().unwrap().to_string();
    let runner = call(
        &app,
        &admin,
        "POST",
        &format!("resource-pools/{resource_pool_id}/runners"),
        json!({"name":"智能体工具节点"}),
        200,
    )
    .await
    .1;
    let runner_id = runner["runner_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"工具任务助手"}),
        200,
    )
    .await;
    let agent_id = get(&app, &admin, "agents").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":{"model_id":model_id,"prompt":"提交执行任务",
            "tools":["run_job"],"knowledge_base_ids":[],"resource_pool_id":resource_pool_id,
            "job_payload":{"result":{"stdout":"agent-job-ok"}},
            "limits":{"max_tokens":100000,"max_cost":100.0,"currency":"CNY"},"output_schema":null}}),
        200,
    )
    .await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"].as_array_mut().unwrap().push(json!({
        "key":"agent_job_flow","name":"智能体执行任务流程","start":"agent_job_node",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{"key":"agent_job_node","name":"智能体执行任务","mode":"direct","terminal":true,
             "executor":{"type":"agent","agent":agent_id},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]}],
        "edges":[]
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"manual_agent_job","name":"手动发起智能体执行任务","type":"manual",
        "target_flow":"agent_job_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }));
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
        json!({"name":"工具任务项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, record) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"工具任务活动","data":{}}),
        200,
    )
    .await;
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/agent_job_flow/instances"),
        json!({"record_ids":[record["record_id"]],"inputs":{}}),
        200,
    )
    .await
    .1;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let jobs = get(
        &app,
        &admin,
        &format!("resource-pools/{resource_pool_id}/jobs"),
    )
    .await;
    let job = jobs
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["kind"] == "agent_tool")
        .unwrap();
    let job_id = job["id"].as_str().unwrap().to_string();
    assert_eq!(job["status"], "queued");
    let inbox = get(&app, &admin, "inbox").await;
    let waiting = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["task"]["flow_key"] == "agent_job_flow")
        .unwrap();
    assert_eq!(waiting["task"]["status"], "failed");
    assert_eq!(
        waiting["task"]["failure_reason"],
        format!("等待执行任务：{job_id}")
    );
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let runner_uuid = Uuid::parse_str(&runner_id).unwrap();
    let processed = nexora::runner::tick(&app_pool, tenant_id, runner_uuid)
        .await
        .unwrap();
    assert_eq!(processed, Some(Uuid::parse_str(&job_id).unwrap()));
    let report = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(report.resumed_agents, 1);
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    assert_eq!(instance["status"], "completed");
    let runs = get(&app, &admin, &format!("agents/{agent_id}/runs")).await;
    let completed = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["status"] == "completed")
        .expect("resumed agent run should complete");
    assert_eq!(completed["output"]["job_results"][0]["job_id"], job_id);
    assert_eq!(
        completed["output"]["job_results"][0]["result"],
        json!({"stdout":"agent-job-ok"})
    );
}
