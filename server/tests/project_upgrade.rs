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
    let bytes = to_bytes(res.into_body(), 2 * 1024 * 1024).await.unwrap();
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
async fn project_template_upgrade_previews_conflicts_and_applies_version() {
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
    let code = format!("up{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"升级测试租户","administrator":{"name":"升级管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let source_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let draft = get(&app, &admin, &format!("templates/{source_id}")).await["draft"].clone();
    let name = format!("升级测试模板{}", &code[..6]);
    call(
        &app,
        &admin,
        "POST",
        "templates/import",
        json!({"name":name,"description":"项目升级测试","draft":draft.clone()}),
        200,
    )
    .await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == name)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/publish"),
        Value::Null,
        200,
    )
    .await;
    let created = call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"升级测试项目","template_id":template_id}),
        200,
    )
    .await
    .1;
    let project_id = created["project_id"].as_str().unwrap().to_string();
    let record = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"升级测试活动","data":{"venue":"主会场"}}),
        200,
    )
    .await
    .1;
    assert!(record.get("record_id").is_some());

    let mut version_two = draft;
    let activity = version_two["views"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|view| view["key"] == "activity")
        .unwrap();
    activity["fields"].as_array_mut().unwrap().push(json!({
        "key":"priority","name":"优先级","type":"text"
    }));
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":version_two}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/publish"),
        Value::Null,
        200,
    )
    .await;
    let preview = get(&app, &admin, &format!("projects/{project_id}/upgrade")).await;
    assert_eq!(preview["available"], true);
    assert_eq!(preview["target_version"], 2);
    assert_eq!(preview["blockers"].as_array().unwrap().len(), 0);
    assert!(
        preview["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|change| change["path"] == "views.activity.fields.priority")
    );
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/upgrade"),
        json!({"version":2}),
        200,
    )
    .await;
    let project = get(&app, &admin, &format!("projects/{project_id}")).await;
    assert_eq!(project["template_version"], 2);

    let mut version_three =
        get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    let activity = version_three["views"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|view| view["key"] == "activity")
        .unwrap();
    activity["fields"]
        .as_array_mut()
        .unwrap()
        .retain(|field| field["key"] != "venue");
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":version_three}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/publish"),
        Value::Null,
        200,
    )
    .await;
    let preview = get(&app, &admin, &format!("projects/{project_id}/upgrade")).await;
    assert_eq!(preview["available"], true);
    assert_eq!(preview["target_version"], 3);
    assert!(
        preview["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["path"] == "views.activity.fields.venue")
    );
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/upgrade"),
        json!({"version":3}),
        409,
    )
    .await;
    let project = get(&app, &admin, &format!("projects/{project_id}")).await;
    assert_eq!(project["template_version"], 2);
}
