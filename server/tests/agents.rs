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
async fn model_catalog_agent_definition_and_test_run() {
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
        json!({"name":"本地模拟供应商","kind":"mock","base_url":"http://mock.local","credential_ref":"ref-1"}),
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
    call(
        &app,
        &admin,
        "POST",
        &format!("models/{model_id}/prices"),
        json!({"unit":"千 tokens","input_price":0.002,"output_price":0.006,"currency":"CNY"}),
        200,
    )
    .await;
    let models = get(&app, &admin, "models").await;
    assert_eq!(models[0]["prices"].as_array().unwrap().len(), 1);
    assert!((models[0]["prices"][0]["input_price"].as_f64().unwrap() - 0.002).abs() < 1e-9);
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

    let tested = call(
        &app,
        &admin,
        "POST",
        &format!("agents/{agent_id}/test-runs"),
        json!({"input":"年度年会"}),
        200,
    )
    .await
    .1;
    let run = &tested["run"];
    assert_eq!(run["status"], "completed");
    assert!(run["output"]["text"].as_str().unwrap().contains("年度年会"));
    assert!(run["input_tokens"].as_i64().unwrap() > 0);
    assert!(run["cost"].as_f64().unwrap() > 0.0);
    let runs = get(&app, &admin, &format!("agents/{agent_id}/runs")).await;
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["agent_version"], 2);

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
    let tested = call(
        &app,
        &admin,
        "POST",
        &format!("agents/{agent_id}/test-runs"),
        json!({"input":"结构化输出"}),
        200,
    )
    .await
    .1;
    let structured = &tested["run"]["output"]["structured"];
    assert!(
        structured["summary"]
            .as_str()
            .unwrap()
            .contains("结构化输出")
    );
    assert!(!structured["items"].as_array().unwrap().is_empty());
    assert!(
        structured["items"][0]["name"]
            .as_str()
            .unwrap()
            .contains("结构化输出 items 1 name")
    );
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
    call(
        &app,
        &admin,
        "POST",
        &format!("agents/{agent_id}/test-runs"),
        json!({"input":"无效结构"}),
        422,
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
