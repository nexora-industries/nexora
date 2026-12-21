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

async fn login(app: &Router, tenant: &str, user: &str, password: &str) -> String {
    call(
        app,
        "",
        "POST",
        "sessions",
        json!({"tenant":tenant,"username":user,"password":password}),
        200,
    )
    .await
    .0
}

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await.1
}

async fn raw(app: &Router, cookie: &str, path: &str, status: u16) -> Vec<u8> {
    let request = Request::builder()
        .uri(format!("/api/v1/{path}"))
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    assert_eq!(res.status(), status);
    to_bytes(res.into_body(), 1024 * 1024)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn templates_projects_records_and_permissions() {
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

    let platform = login(&app, "atlas", "lin", "Nexora-demo-42").await;
    let code = format!("t{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"模板测试租户","administrator":{"name":"模板管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen", "Nexora-demo-42").await;

    // Default templates are provisioned once for a tenant.
    let templates = get(&app, &admin, "templates").await;
    let list = templates.as_array().unwrap();
    assert_eq!(list.len(), 4);
    let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert!(
        names.contains(&"通用协作")
            && names.contains(&"活动筹备")
            && names.contains(&"软件研发")
            && names.contains(&"简单研发")
    );
    let simple = list.iter().find(|t| t["name"] == "简单研发").unwrap();
    let simple_id = simple["id"].as_str().unwrap();
    let detail = get(&app, &admin, &format!("templates/{simple_id}")).await;
    let views = detail["draft"]["views"].as_array().unwrap();
    let names: Vec<_> = views.iter().map(|v| v["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["需求", "开发", "测试"]);
    assert!(views[0]["fields"].as_array().unwrap().iter().any(|field| {
        field["key"] == "prototype_html"
            && field["type"] == "html"
            && field["html_preview"] == "interactive"
    }));
    let activity = list.iter().find(|t| t["name"] == "活动筹备").unwrap();
    let template_id = activity["id"].as_str().unwrap().to_string();
    let detail = get(&app, &admin, &format!("templates/{template_id}")).await;
    assert_eq!(detail["draft"]["views"].as_array().unwrap().len(), 2);

    // Removing a system field is rejected.
    let mut broken = detail["draft"].clone();
    broken["views"][0]["fields"] = json!(
        broken["views"][0]["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["key"] != "title")
            .cloned()
            .collect::<Vec<_>>()
    );
    let (_, error) = call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":broken}),
        422,
    )
    .await;
    assert!(
        error["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["message"].as_str().unwrap().contains("title"))
    );

    // Form configuration may only reference custom fields in this view.
    let mut broken_form = detail["draft"].clone();
    broken_form["views"][0]["form"] = json!(["no_such_field"]);
    let (_, error) = call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":broken_form}),
        422,
    )
    .await;
    assert!(
        error["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["message"].as_str().unwrap().contains("表单字段"))
    );

    // Hide the activity view from viewers; materials stay visible.
    let mut draft = detail["draft"].clone();
    draft["views"][0]["permissions"]["viewer"] = json!([]);
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    let validated = call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/validate"),
        json!({"draft":draft}),
        200,
    )
    .await
    .1;
    assert_eq!(validated["valid"], true);

    // Copy and delete a template from the selectable list.
    call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/copy"),
        Value::Null,
        200,
    )
    .await;
    let after_copy = get(&app, &admin, "templates").await;
    assert_eq!(after_copy.as_array().unwrap().len(), list.len() + 1);
    let copied = after_copy
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"].as_str().unwrap().contains("副本"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "DELETE",
        &format!("templates/{copied}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(
        get(&app, &admin, "templates")
            .await
            .as_array()
            .unwrap()
            .len(),
        list.len()
    );

    // Create a project with a fixed template snapshot.
    let project_name = format!("活动项目 {}", Uuid::new_v4().simple());
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":project_name,"description":"验收项目","template_id":template_id}),
        200,
    )
    .await;
    let projects = get(&app, &admin, "projects").await;
    assert_eq!(projects.as_array().unwrap().len(), 1);
    let project = &projects[0];
    assert_eq!(project["role"], "owner");
    assert_eq!(project["template_name"], "活动筹备");
    let project_id = project["id"].as_str().unwrap().to_string();
    let views = get(&app, &admin, &format!("projects/{project_id}/views")).await;
    let keys: Vec<&str> = views
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, vec!["activity", "materials"]);
    let view = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/activity"),
    )
    .await;
    assert!(
        view["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["key"] == "prepare_materials")
    );
    assert!(view["fields"].as_array().unwrap().len() >= 17);

    // Record creation applies defaults and validates field types.
    let (_, record) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"年会","body":"方案","data":{"prepare_materials":false,"start_date":"2026-01-01"}}),
        200,
    )
    .await;
    let activity_record = record["record_id"].as_str().unwrap().to_string();
    assert_eq!(record["revision"], 1);
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"错误预算","data":{"budget":"很多"}}),
        422,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"未知字段","data":{"missing":1}}),
        422,
    )
    .await;
    let (_, material) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"展台","data":{"category":"展台","activity":activity_record}}),
        200,
    )
    .await;
    let material_record = material["record_id"].as_str().unwrap().to_string();

    // List search, cursor pagination and view preferences.
    let list = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/materials/records"),
    )
    .await;
    assert_eq!(list["total"], 1);
    let list = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/activity/records?limit=1&sort=title"),
    )
    .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert!(list["next_cursor"].is_null() || list["next_cursor"].is_string());
    call(
        &app,
        &admin,
        "PUT",
        &format!("projects/{project_id}/views/materials/preferences"),
        json!({"columns":["title","quantity"]}),
        200,
    )
    .await;
    let view = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/materials"),
    )
    .await;
    assert_eq!(view["preferences"], json!(["title", "quantity"]));
    call(
        &app,
        &admin,
        "PUT",
        &format!("projects/{project_id}/views/materials/preferences"),
        json!({"columns":["title","not_a_field"]}),
        422,
    )
    .await;

    // Editing versions records and conflicts.
    let (_, conflict) = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{activity_record}"),
        json!({"expected_revision":99,"title":"新标题"}),
        409,
    )
    .await;
    assert_eq!(conflict["current_revision"], 1);
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{activity_record}"),
        json!({"expected_revision":1,"title":"新标题","data":{"venue":"大厅"}}),
        200,
    )
    .await;
    let history = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{activity_record}/history"),
    )
    .await;
    assert_eq!(history.as_array().unwrap().len(), 2);
    let first = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{activity_record}/revisions/1"),
    )
    .await;
    assert_eq!(first["title"], "年会");
    assert_eq!(first["data"]["prepare_materials"], false);

    // Links, comments and attachments.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{material_record}/links"),
        json!({"to_record_id":activity_record,"kind":"related"}),
        200,
    )
    .await;
    let links = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_record}/links"),
    )
    .await;
    assert_eq!(links.as_array().unwrap().len(), 1);
    assert_eq!(links[0]["title"], "新标题");
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{material_record}/links"),
        json!({"to_record_id":activity_record,"kind":"depends","to_revision":1}),
        200,
    )
    .await;
    let links = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_record}/links"),
    )
    .await;
    assert!(
        links
            .as_array()
            .unwrap()
            .iter()
            .any(|link| link["to_revision"] == 1 && link["title"] == "年会")
    );
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{activity_record}/links"),
        json!({"to_record_id":material_record,"kind":"depends"}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{activity_record}/comments"),
        json!({"body":"请补充数量"}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{activity_record}/attachments"),
        json!({"name":"方案.txt","content_type":"text/plain","data":"aGVsbG8="}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{activity_record}/detail"),
    )
    .await;
    assert_eq!(detail["comments"].as_array().unwrap().len(), 1);
    assert_eq!(detail["attachments"].as_array().unwrap().len(), 1);
    assert_eq!(detail["history"].as_array().unwrap().len(), 2);
    let attachment_id = detail["attachments"][0]["id"].as_str().unwrap().to_string();
    assert_eq!(
        raw(
            &app,
            &admin,
            &format!("projects/{project_id}/attachments/{attachment_id}"),
            200
        )
        .await,
        b"hello"
    );
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{activity_record}/attachments"),
        json!({"name":"方案.txt","content_type":"text/plain","data":"aGVsbG8y"}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{activity_record}/detail"),
    )
    .await;
    let attachments = detail["attachments"].as_array().unwrap();
    assert_eq!(attachments.len(), 2);
    let mut versions: Vec<i64> = attachments
        .iter()
        .map(|attachment| attachment["version"].as_i64().unwrap())
        .collect();
    versions.sort();
    assert_eq!(versions, vec![1, 2]);

    // A viewer role with only the materials view.
    let username = format!("v{}", &Uuid::new_v4().simple().to_string()[..12]);
    call(
        &app,
        &admin,
        "POST",
        "users",
        json!({"username":username,"name":"访客","password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let users = get(&app, &admin, "users").await;
    let member = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == username.as_str())
        .unwrap();
    let member_id = member["id"].as_str().unwrap().to_string();
    let role_name = format!("参与 {}", &Uuid::new_v4().simple().to_string()[..8]);
    call(
        &app,
        &admin,
        "POST",
        "roles",
        json!({"name":role_name,"scope":"tenant"}),
        200,
    )
    .await;
    let roles = get(&app, &admin, "roles").await;
    let role_id = roles
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == role_name.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","projects"]}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "PUT",
        &format!("memberships/{member_id}/roles"),
        json!({"role_ids":[role_id]}),
        200,
    )
    .await;
    let viewer = login(&app, &code, &username, "Nexora-demo-42").await;
    assert_eq!(
        get(&app, &viewer, "projects")
            .await
            .as_array()
            .unwrap()
            .len(),
        0
    );
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/members"),
        json!({"membership_id":member_id,"role":"viewer"}),
        200,
    )
    .await;
    assert_eq!(
        get(&app, &viewer, "projects")
            .await
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let viewer_views = get(&app, &viewer, &format!("projects/{project_id}/views")).await;
    let keys: Vec<&str> = viewer_views
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, vec!["materials"]);
    call(
        &app,
        &viewer,
        "GET",
        &format!("projects/{project_id}/views/activity"),
        Value::Null,
        403,
    )
    .await;
    call(
        &app,
        &viewer,
        "GET",
        &format!("projects/{project_id}/views/activity/records"),
        Value::Null,
        403,
    )
    .await;
    call(
        &app,
        &viewer,
        "GET",
        &format!("projects/{project_id}/records/{activity_record}"),
        Value::Null,
        403,
    )
    .await;
    call(
        &app,
        &viewer,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"访客新增"}),
        403,
    )
    .await;
    call(
        &app,
        &viewer,
        "GET",
        &format!("projects/{project_id}/records/{material_record}"),
        Value::Null,
        200,
    )
    .await;
    // The material record links to a record in the hidden activity view. A
    // viewer must not see that target's title/version through links.
    let viewer_links = get(
        &app,
        &viewer,
        &format!("projects/{project_id}/records/{material_record}/links"),
    )
    .await;
    assert!(
        viewer_links.as_array().unwrap().is_empty(),
        "links to views the user cannot read must be filtered: {viewer_links}"
    );
    let admin_links = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_record}/links"),
    )
    .await;
    assert!(
        admin_links
            .as_array()
            .unwrap()
            .iter()
            .any(|link| link["record_id"] == activity_record.as_str())
    );
    // Per-user preferences do not leak between members.
    let viewer_view = get(
        &app,
        &viewer,
        &format!("projects/{project_id}/views/materials"),
    )
    .await;
    assert_ne!(viewer_view["preferences"], json!(["title", "quantity"]));

    // References cannot cross project boundaries.
    let other_project = format!("隔离项目 {}", Uuid::new_v4().simple());
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":other_project,"template_id":template_id}),
        200,
    )
    .await;
    let other_id = get(&app, &admin, "projects")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == other_project.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{other_id}/views/materials/records"),
        json!({"title":"越界引用","data":{"activity":activity_record}}),
        422,
    )
    .await;

    // Archived projects are read-only.
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}"),
        json!({"archived":true}),
        200,
    )
    .await;
    let (_, blocked) = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{activity_record}"),
        json!({"expected_revision":2,"title":"归档后修改"}),
        403,
    )
    .await;
    assert_eq!(blocked["code"], "forbidden");
    call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/views/activity/records"),
        Value::Null,
        200,
    )
    .await;

    // Deleting a template keeps the snapshot used by existing projects.
    call(
        &app,
        &admin,
        "DELETE",
        &format!("templates/{template_id}"),
        Value::Null,
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "GET",
        &format!("projects/{project_id}/views/activity"),
        Value::Null,
        200,
    )
    .await;
}
