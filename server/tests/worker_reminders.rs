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
async fn worker_emits_overdue_task_reminders_once() {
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
    let code = format!("wr{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"提醒测试租户","administrator":{"name":"提醒管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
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
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"提醒项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let record = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"提醒活动","data":{"prepare_materials":false}}),
        200,
    )
    .await
    .1;
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"record_ids":[record["record_id"]]}),
        200,
    )
    .await
    .1;
    let task_id = started["task_ids"][0].as_str().unwrap().to_string();
    let tenant_id: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code=$1")
        .bind(&code)
        .fetch_one(&owner)
        .await
        .unwrap();
    sqlx::query("UPDATE tasks SET due_at=now() - interval '1 hour' WHERE id=$1")
        .bind(Uuid::parse_str(&task_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let report = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(report.reminders, 1);
    let reminders: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM events WHERE tenant_id=$1 AND kind='reminder'
           AND payload->>'reminder'='task_overdue' AND payload->>'task_id'=$2",
    )
    .bind(tenant_id)
    .bind(&task_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(reminders, 1);
    let templates = get(&app, &admin, "templates").await;
    let development_template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"验收提醒项目","template_id":development_template}),
        200,
    )
    .await;
    let projects = get(&app, &admin, "projects").await;
    let acceptance_project = projects
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["name"] == "验收提醒项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let acceptance = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{acceptance_project}/views/acceptances/records"),
        json!({"title":"条件验收","data":{"batch":"B1","signed":false,"items":"验收项",
            "leftovers":"问题","recheck_date":"2020-01-01","remark":"书面依据"}}),
        200,
    )
    .await
    .1;
    let acceptance_id = acceptance["record_id"].as_str().unwrap().to_string();
    // Signed is system-maintained: simulate a previously completed approval.
    sqlx::query("UPDATE records SET data=data||'{\"signed\":true}'::jsonb WHERE id=$1")
        .bind(Uuid::parse_str(&acceptance_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let second = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(second.reminders, 1);
    let recheck_reminders: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM events WHERE tenant_id=$1 AND kind='reminder'
           AND payload->>'reminder'='recheck_overdue' AND payload->>'record_id'=$2",
    )
    .bind(tenant_id)
    .bind(&acceptance_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    assert_eq!(recheck_reminders, 1);
    let third = nexora::worker::tick_tenant(&app_pool, tenant_id)
        .await
        .unwrap();
    assert_eq!(third.reminders, 0);
}
