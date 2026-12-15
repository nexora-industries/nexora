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
async fn agent_reads_and_updates_records_under_node_grants() {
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
    let code = format!("at{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"工具测试租户","administrator":{"name":"工具管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    call(
        &app,
        &admin,
        "POST",
        "providers",
        json!({"name":"工具供应商","kind":"mock"}),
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
        json!({"provider_id":provider_id,"name":"工具模型","identifier":"tool-model"}),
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
        json!({"name":"记录工具助手","description":"读取并更新输入记录"}),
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
        json!({"definition":{"model_id":model_id,"prompt":"整理并更新记录",
            "tools":["read_record","update_record"],"knowledge_base_ids":[],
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
        "key":"agent_update","name":"智能体更新记录流程","start":"agent_update_node",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{"key":"agent_update_node","name":"智能体更新记录","mode":"direct","terminal":true,
             "executor":{"type":"agent","agent":agent_id},
             "views":[{"view":"activity","actions":["view","update","submit"],"scope":"input"}]}],
        "edges":[]
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"manual_agent_update","name":"手动发起智能体更新","type":"manual",
        "target_flow":"agent_update","enabled":true,"roles":["owner","editor"],"views":["activity"]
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
        json!({"name":"工具项目","template_id":template_id}),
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
        json!({"title":"年度活动","body":"原始说明","data":{}}),
        200,
    )
    .await;
    let record_id = record["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/agent_update/instances"),
        json!({"record_ids":[record_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    let instance = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            started["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(instance["status"], "completed");
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    let body = detail["body"].as_str().unwrap();
    assert!(body.starts_with("原始说明"));
    assert!(body.contains("模拟智能体"));
    assert!(detail["revision"].as_i64().unwrap() >= 2);
    assert_eq!(detail["status"], "submitted");
    let runs = get(&app, &admin, &format!("agents/{agent_id}/runs")).await;
    let run = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["status"] == "completed")
        .unwrap();
    assert!(
        run["output"]["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("read_record"))
    );
    assert!(
        run["output"]["actions"]
            .as_array()
            .unwrap()
            .contains(&json!("update_record:activity"))
    );
    assert_eq!(run["output"]["read_records"][0]["record_id"], record_id);
    assert_eq!(run["output"]["updated_records"][0], record_id);
}
