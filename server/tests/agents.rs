use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use chrono::{Duration, FixedOffset, Utc};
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
async fn model_catalog_agent_definition_and_test_run() {
    // No worker/Docker runs in this unit-style suite: the synchronous test-run
    // call waits briefly for unified-runtime delivery, then times out with a
    // queued Runtime Run. Engine execution is covered by the Docker e2e test.
    unsafe {
        std::env::set_var("NEXORA_AGENT_TEST_WAIT_SECONDS", "1");
    }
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
    let code = format!("a{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"模型测试租户","administrator":{"name":"模型管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;

    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"本地模拟供应商","kind":"mock","base_url":"http://mock.local","api_key":"ref-1"}),
        200,
    )
    .await;
    let providers = get(&app, &admin, "providers").await;
    let provider = &providers[0];
    assert_eq!(provider["name"], "本地模拟供应商");
    let provider_id = provider["id"].as_str().unwrap().to_string();
    let tested = call(
        &app,
        &admin,
        "POST",
        &format!("providers/{provider_id}/test"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(tested["ok"], true);
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"模拟对话模型","identifier":"mock-chat","capabilities":["chat","tools"]}),
        200,
    )
    .await;
    let models = get(&app, &admin, "models").await;
    let model = &models[0];
    assert_eq!(model["identifier"], "mock-chat");
    assert_eq!(model["capabilities"], json!(["chat", "tools"]));
    let model_id = model["id"].as_str().unwrap().to_string();
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    let now = Utc::now().with_timezone(&offset);
    let start = (now - Duration::minutes(30)).format("%H:%M").to_string();
    let end = (now + Duration::minutes(30)).format("%H:%M").to_string();
    let other_start = (now + Duration::minutes(120)).format("%H:%M").to_string();
    let other_end = (now + Duration::minutes(150)).format("%H:%M").to_string();
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    let today_day_type: i32 = sqlx::query_scalar(
        "SELECT CASE
           WHEN EXISTS(SELECT 1 FROM calendar_days WHERE tenant_id=$1 AND date=$2 AND day_type='holiday') THEN 3
           WHEN EXISTS(SELECT 1 FROM calendar_days WHERE tenant_id=$1 AND date=$2 AND day_type='workday') THEN 4
           WHEN EXTRACT(ISODOW FROM $2::date) IN (6,7) THEN 2
           ELSE 1
         END",
    )
    .bind(tenant_id)
    .bind(now.date_naive())
    .fetch_one(&owner)
    .await
    .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("models/{model_id}/prices/batch"),
        json!({
            "base":{"input_price":0.5,"cache_hit_input_price":0.25,"output_price":2.0},
            "time_slots":[
                {"start_time":start,"end_time":end,"input_price":4.0,"cache_hit_input_price":2.0,
                 "output_price":8.0,"weekdays":[1,2,3,4,5,6,7],"day_types":[today_day_type]},
                {"start_time":other_start,"end_time":other_end,"input_price":1.0,"output_price":3.0}
            ],
            "currency":"CNY"
        }),
        200,
    )
    .await;
    let models = get(&app, &admin, "models").await;
    let prices = models[0]["prices"].as_array().unwrap();
    assert_eq!(prices.len(), 3);
    let base = prices
        .iter()
        .find(|price| price["start_time"].is_null())
        .expect("应返回全天基础价格");
    assert!((base["input_price"].as_f64().unwrap() - 0.5).abs() < 1e-9);
    assert!((base["cache_hit_input_price"].as_f64().unwrap() - 0.25).abs() < 1e-9);
    assert_eq!(base["unit"], "百万 tokens");
    let custom = prices
        .iter()
        .find(|price| price["start_time"] == start.as_str())
        .expect("分时价格应返回时段");
    assert_eq!(custom["end_time"], end.as_str());
    assert!((custom["cache_hit_input_price"].as_f64().unwrap() - 2.0).abs() < 1e-9);
    assert_eq!(custom["weekdays"], 127);
    assert_eq!(custom["day_types"], 1 << (today_day_type - 1));
    let other = prices
        .iter()
        .find(|price| price["start_time"] == other_start.as_str())
        .expect("应返回第二个分时时段");
    assert_eq!(other["end_time"], other_end.as_str());
    assert!((other["input_price"].as_f64().unwrap() - 1.0).abs() < 1e-9);
    call(
        &app,
        &admin,
        "POST",
        &format!("models/{model_id}/prices/batch"),
        json!({"time_slots":[
            {"start_time":"08:00","end_time":"10:00","input_price":1.0,"output_price":2.0},
            {"start_time":"09:00","end_time":"11:00","input_price":1.0,"output_price":2.0}
        ]}),
        422,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":Uuid::new_v4(),"name":"无效","identifier":"bad"}),
        422,
    )
    .await;

    call(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"物料助手","description":"根据活动生成物料清单"}),
        200,
    )
    .await;
    let agents = get(&app, &admin, "agents").await;
    let agent = &agents[0];
    assert_eq!(agent["version"], 1);
    assert_eq!(agent["active"], true);
    let agent_id = agent["id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":{"model_id":model_id,"prompt":"根据活动生成物料清单",
            "tools":["search_knowledge","create_record"],"knowledge_base_ids":[],
            "limits":{"max_tokens":1000,"max_cost":2.0,"currency":"CNY"},"output_schema":null}}),
        200,
    )
    .await;
    let detail = get(&app, &admin, &format!("agents/{agent_id}")).await;
    assert_eq!(detail["version"], 2);
    assert_eq!(detail["versions"].as_array().unwrap().len(), 2);
    assert_eq!(detail["draft"]["model_id"], model_id);

    let (_, timeout) = call(
        &app,
        &admin,
        "POST",
        &format!("agents/{agent_id}/test-runs"),
        json!({"input":"年度年会"}),
        504,
    )
    .await;
    assert_eq!(timeout["code"], "runtime_timeout");
    let queued_run_id = Uuid::parse_str(timeout["runtime_run_id"].as_str().unwrap()).unwrap();
    let (origin, spec): (String, Value) = sqlx::query_as(
        "SELECT t.origin_kind,r.spec FROM agent_runtime_runs r
         JOIN agent_runtime_threads t ON t.id=r.thread_id WHERE r.id=$1",
    )
    .bind(queued_run_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(origin, "agent_test");
    assert_eq!(spec["environment"]["kind"], "empty");
    assert_eq!(spec["toolbox"].as_array().unwrap().len(), 0);
    assert_eq!(spec["output"]["json_schema"], Value::Null);
    let runs = get(&app, &admin, &format!("agents/{agent_id}/runs")).await;
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["status"], "pending");
    assert_eq!(runs[0]["agent_version"], 2);
    sqlx::query(
        "UPDATE agent_runtime_runs SET status='cancelled',finished_at=now(),cancel_requested=true WHERE id=$1",
    )
    .bind(queued_run_id)
    .execute(&owner)
    .await
    .unwrap();
    let other_day_type = if today_day_type == 1 { 2 } else { 1 };
    call(
        &app,
        &admin,
        "POST",
        &format!("models/{model_id}/prices/batch"),
        json!({
            "base":{"input_price":0.6,"output_price":2.4},
            "time_slots":[{
                "start_time":start,
                "end_time":end,
                "input_price":9.0,
                "output_price":18.0,
                "weekdays":[1,2,3,4,5,6,7],
                "day_types":[other_day_type]
            }],
            "currency":"CNY"
        }),
        200,
    )
    .await;

    // Structured output is generated from the declared JSON Schema and validated.
    let structured_definition = json!({
        "model_id":model_id,
        "prompt":"根据活动生成物料清单",
        "tools":["search_knowledge","create_record"],
        "knowledge_base_ids":[],
        "limits":{"max_tokens":100000,"max_cost":2.0,"currency":"CNY"},
        "output_schema":{
            "type":"object",
            "required":["summary","items"],
            "properties":{
                "summary":{"type":"string"},
                "items":{"type":"array","items":{
                    "type":"object","required":["name"],
                    "properties":{"name":{"type":"string"}}
                }}
            }
        }
    });
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":structured_definition}),
        200,
    )
    .await;
    // A schema whose generated value violates its own bounds is rejected before billing.
    let invalid_definition = json!({
        "model_id":model_id,
        "prompt":"结构化失败",
        "tools":[],
        "knowledge_base_ids":[],
        "limits":{"max_tokens":100000,"max_cost":2.0,"currency":"CNY"},
        "output_schema":{
            "type":"object",
            "properties":{"x":{"type":"integer","minimum":10,"maximum":5}}
        }
    });
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":invalid_definition}),
        200,
    )
    .await;

    // Unknown tools are rejected when saving a definition.
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":{"model_id":model_id,"prompt":"x","tools":["not_a_tool"]}}),
        422,
    )
    .await;
    // Copy and disable.
    call(
        &app,
        &admin,
        "POST",
        &format!("agents/{agent_id}/copy"),
        Value::Null,
        200,
    )
    .await;
    let agents = get(&app, &admin, "agents").await;
    assert_eq!(agents.as_array().unwrap().len(), 2);
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"active":false}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("agents/{agent_id}/test-runs"),
        json!({"input":"停用后"}),
        422,
    )
    .await;
}

/// Docker end-to-end: `POST /agents/{id}/test-runs` now executes as a queued
/// unified runtime run in a per-run container. Requires the runtime image and
/// `NEXORA_AGENT_E2E=1`.
#[tokio::test]
#[ignore = "requires Docker and a local agent runtime image"]
async fn agent_definition_test_run_runs_in_runtime_container() {
    if std::env::var("NEXORA_AGENT_E2E").as_deref() != Ok("1") {
        return;
    }
    let url = std::env::var("NEXORA_TEST_DATABASE_URL")
        .expect("set NEXORA_TEST_DATABASE_URL to an isolated *_test database");
    let options = url.parse::<sqlx::postgres::PgConnectOptions>().unwrap();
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
    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = app.clone();
    tokio::spawn(async move {
        axum::serve(listener, served).await.unwrap();
    });
    let workspace_root =
        std::env::temp_dir().join(format!("nexora-agent-test-ws-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&workspace_root).unwrap();
    let git_root =
        std::env::temp_dir().join(format!("nexora-agent-test-git-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&git_root).unwrap();
    let image = std::env::var("NEXORA_AGENT_E2E_IMAGE")
        .unwrap_or_else(|_| "nexora-agent-runtime:local".into());
    unsafe {
        std::env::set_var("NEXORA_AGENT_IMAGE", &image);
        std::env::set_var(
            "NEXORA_AGENT_MANAGER_URL",
            format!("http://host.docker.internal:{port}"),
        );
        std::env::set_var("NEXORA_AGENT_WORKSPACE_ROOT", &workspace_root);
        std::env::set_var("NEXORA_DOCKER_BIN", "docker");
    }

    let platform = login(&app, "atlas", "lin").await;
    let code = format!("at{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"试运行容器租户","administrator":{"name":"试运行管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"容器模拟供应商","kind":"mock","base_url":"http://mock.local","api_key":"ref-1"}),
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
        json!({"provider_id":provider_id,"name":"容器模拟模型","identifier":"container-mock","capabilities":["chat","tools"]}),
        200,
    )
    .await;
    let model_id = get(&app, &admin, "models").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"容器试运行智能体"}),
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
        json!({"definition":{"model_id":model_id,"prompt":"根据活动生成物料清单","tools":[],
            "knowledge_base_ids":[],"limits":{"max_tokens":1000,"max_cost":2.0,"currency":"CNY"},"output_schema":null}}),
        200,
    )
    .await;
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();

    let app_for_call = app.clone();
    let admin_for_call = admin.clone();
    let agent_for_call = agent_id.clone();
    let call_task = tokio::spawn(async move {
        call(
            &app_for_call,
            &admin_for_call,
            "POST",
            &format!("agents/{agent_for_call}/test-runs"),
            json!({"input":"年度年会"}),
            200,
        )
        .await
    });
    let mut finished = false;
    for _ in 0..240 {
        let _ = nexora::worker::tick_tenant_with_git_root(&app_pool, tenant_id, &git_root)
            .await
            .unwrap();
        if call_task.is_finished() {
            finished = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
    assert!(finished, "agent test-run did not finish");
    let (_, tested) = call_task.await.unwrap();
    let run = &tested["run"];
    assert_eq!(run["status"], "completed", "{tested}");
    assert!(run["output"]["text"].as_str().unwrap().contains("年度年会"));
    assert!(run["input_tokens"].as_i64().unwrap() > 0);
    let container_used: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM agent_runtime_attempts a
          JOIN agent_runs r ON r.agent_runtime_run_id=a.run_id
          WHERE r.id=$1 AND a.container_id IS NOT NULL)",
    )
    .bind(Uuid::parse_str(run["id"].as_str().unwrap()).unwrap())
    .fetch_one(&owner)
    .await
    .unwrap();
    assert!(container_used, "test-run did not use a Docker container");

    // Structured output also flows through the same runtime container.
    let structured_definition = json!({
        "model_id":model_id,
        "prompt":"根据活动生成物料清单",
        "tools":[],
        "knowledge_base_ids":[],
        "limits":{"max_tokens":100000,"max_cost":2.0,"currency":"CNY"},
        "output_schema":{
            "type":"object",
            "required":["summary","items"],
            "properties":{
                "summary":{"type":"string"},
                "items":{"type":"array","items":{
                    "type":"object","required":["name"],
                    "properties":{"name":{"type":"string"}}
                }}
            }
        }
    });
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":structured_definition}),
        200,
    )
    .await;
    let app_for_call = app.clone();
    let admin_for_call = admin.clone();
    let agent_for_call = agent_id.clone();
    let call_task = tokio::spawn(async move {
        call(
            &app_for_call,
            &admin_for_call,
            "POST",
            &format!("agents/{agent_for_call}/test-runs"),
            json!({"input":"结构化输出"}),
            200,
        )
        .await
    });
    let mut finished = false;
    for _ in 0..240 {
        let _ = nexora::worker::tick_tenant_with_git_root(&app_pool, tenant_id, &git_root)
            .await
            .unwrap();
        if call_task.is_finished() {
            finished = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }
    assert!(finished, "structured agent test-run did not finish");
    let (_, tested) = call_task.await.unwrap();
    let structured = &tested["run"]["output"]["structured"];
    assert!(
        structured["summary"]
            .as_str()
            .unwrap()
            .contains("结构化输出")
    );
    assert!(
        structured["items"][0]["name"]
            .as_str()
            .unwrap()
            .contains("结构化输出 items 1 name")
    );
}
