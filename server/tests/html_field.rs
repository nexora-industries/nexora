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
    call_h(app, cookie, method, path, body, &[], status).await
}

async fn call_h(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    headers: &[(&str, &str)],
    status: u16,
) -> (String, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie);
    for (key, value) in headers {
        request = request.header(*key, *value);
    }
    let res = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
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

async fn assert_html(
    app: &Router,
    cookie: &str,
    project: &str,
    record: &str,
    field: &str,
    revision: Option<i64>,
    reference: &Value,
    expected: &str,
) -> String {
    assert_eq!(reference["kind"], "html_file");
    assert!(reference["document_id"].is_string());
    assert!(reference["version_id"].is_string());
    assert!(
        reference["path"]
            .as_str()
            .is_some_and(|path| !path.is_empty())
    );
    let suffix = revision.map_or_else(String::new, |revision| format!("?revision={revision}"));
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!(
                    "/api/v1/projects/{project}/records/{record}/html/{field}{suffix}"
                ))
                .header(header::COOKIE, cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    let view: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(view["content"], expected);
    assert_eq!(view["document_id"], reference["document_id"]);
    assert_eq!(view["version_id"], reference["version_id"]);
    assert_eq!(view["path"], reference["path"]);
    assert_eq!(view["size"], expected.len());
    reference["version_id"].as_str().unwrap().to_owned()
}

fn view_mut<'a>(draft: &'a mut Value, key: &str) -> &'a mut Value {
    draft["views"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|view| view["key"] == key)
        .unwrap()
}

fn field_mut<'a>(view: &'a mut Value, key: &str) -> &'a mut Value {
    view["fields"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|field| field["key"] == key)
        .unwrap()
}

async fn setup(app: &Router) -> (String, Value) {
    let platform = login(app, "atlas", "lin", "Nexora-demo-42").await;
    let code = format!("html{}", &Uuid::new_v4().simple().to_string()[..10]);
    call(
        app,
        &platform,
        "POST",
        "tenants",
        json!({
            "code": code,
            "name": "HTML 字段测试租户",
            "administrator": {"name": "HTML 管理员", "username": "chen"}
        }),
        200,
    )
    .await;
    let admin = login(app, &code, "chen", "Nexora-demo-42").await;
    let templates = get(app, &admin, "templates").await;
    let activity = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let draft = get(app, &admin, &format!("templates/{activity}")).await["draft"].clone();
    (
        admin,
        json!({"template_id": activity, "draft": draft, "templates": templates}),
    )
}

#[tokio::test]
async fn html_field_config_record_validation_and_history() {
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
    let (admin, context) = setup(&app).await;
    let template_id = context["template_id"].as_str().unwrap().to_string();
    let mut draft = context["draft"].clone();

    // Built-in templates ship HTML fields with interactive preview enabled.
    let activity_view = context["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "活动筹备")
        .unwrap();
    assert!(activity_view["name"] == "活动筹备");
    let activity_detail = get(&app, &admin, &format!("templates/{template_id}")).await;
    let booth = activity_detail["draft"]["views"][0]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["key"] == "booth_guide")
        .unwrap();
    assert_eq!(booth["type"], "html");
    assert_eq!(booth["html_preview"], "interactive");
    let development = context["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let development_detail = get(&app, &admin, &format!("templates/{development}")).await;
    let prototype = development_detail["draft"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["key"] == "requirements")
        .unwrap()["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["key"] == "prototype_html")
        .unwrap();
    assert_eq!(prototype["type"], "html");
    assert_eq!(prototype["html_preview"], "interactive");

    // A view can carry several HTML fields with different preview modes and limits.
    {
        let activity = view_mut(&mut draft, "activity");
        let fields = activity["fields"].as_array_mut().unwrap();
        fields.push(json!({
            "key": "prototype_html",
            "name": "交互原型",
            "type": "html",
            "html_preview": "interactive",
            "validation": {"max_bytes": 4096}
        }));
        fields.push(json!({
            "key": "required_html",
            "name": "必填说明",
            "type": "html",
            "required": true,
            "validation": {"max_bytes": 16}
        }));
        fields.push(json!({
            "key": "optional_html",
            "name": "可选说明",
            "type": "html",
            "html_preview": "static",
            "default": "<p>默认</p>"
        }));
        activity["columns"]
            .as_array_mut()
            .unwrap()
            .push(json!("prototype_html"));
    }

    // Invalid HTML field definitions are rejected with field errors.
    let invalid = [
        ("text_preview", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "venue")["html_preview"] = json!("static");
            bad
        }),
        ("bad_preview", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "prototype_html")["html_preview"] =
                json!("dynamic");
            bad
        }),
        ("html_options", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "prototype_html")["options"] =
                json!(["选项"]);
            bad
        }),
        ("html_ref", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "prototype_html")["ref_view"] =
                json!("materials");
            bad
        }),
        ("zero_limit", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "prototype_html")["validation"] =
                json!({"max_bytes": 0});
            bad
        }),
        ("large_limit", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "prototype_html")["validation"] =
                json!({"max_bytes": 1_048_577});
            bad
        }),
        ("non_integer_limit", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "prototype_html")["validation"] =
                json!({"max_bytes": "100"});
            bad
        }),
        ("extra_validation", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "prototype_html")["validation"] =
                json!({"max_bytes": 100, "min_length": 1});
            bad
        }),
        ("blank_default", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "optional_html")["default"] = json!("  \n");
            bad
        }),
        ("large_default", {
            let mut bad = draft.clone();
            field_mut(view_mut(&mut bad, "activity"), "required_html")["default"] =
                json!("x".repeat(17));
            bad
        }),
    ];
    for (label, bad) in invalid {
        let suffix = Uuid::new_v4().simple().to_string();
        let (_, error) = call(
            &app,
            &admin,
            "POST",
            "templates/import",
            json!({"name": format!("bad-{label}-{}", &suffix[..8]), "draft": bad}),
            422,
        )
        .await;
        assert!(
            error["field_errors"]
                .as_array()
                .is_some_and(|items| !items.is_empty()),
            "expected field_errors for {label}: {error}"
        );
    }

    // Copy and import preserve the HTML preview and validation configuration.
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft": draft}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/copy"),
        Value::Null,
        200,
    )
    .await;
    let templates = get(&app, &admin, "templates").await;
    let copied_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"].as_str().unwrap().contains("副本"))
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let copied = get(&app, &admin, &format!("templates/{copied_id}")).await;
    let copied_field = copied["draft"]["views"][0]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["key"] == "prototype_html")
        .unwrap();
    assert_eq!(copied_field["type"], "html");
    assert_eq!(copied_field["html_preview"], "interactive");
    assert_eq!(copied_field["validation"]["max_bytes"], 4096);
    call(
        &app,
        &admin,
        "DELETE",
        &format!("templates/{copied_id}"),
        Value::Null,
        200,
    )
    .await;
    let imported_name = format!("HTML 导入模板 {}", Uuid::new_v4().simple());
    call(
        &app,
        &admin,
        "POST",
        "templates/import",
        json!({"name": imported_name, "description": "HTML 导入", "draft": draft}),
        200,
    )
    .await;
    let templates = get(&app, &admin, "templates").await;
    let imported = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == imported_name)
        .unwrap();
    let imported_detail = get(
        &app,
        &admin,
        &format!("templates/{}", imported["id"].as_str().unwrap()),
    )
    .await;
    let imported_field = imported_detail["draft"]["views"][0]["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["key"] == "prototype_html")
        .unwrap();
    assert_eq!(imported_field["html_preview"], "interactive");
    assert_eq!(imported_field["validation"]["max_bytes"], 4096);

    // Create a project bound to the saved template.
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name": "HTML 字段项目", "template_id": template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let source = "<div class=\"banner\" style='color: #123456'>\n  <p>中文 & \"引号\" &lt;标签&gt;</p>\n  <script>document.body.style.background='red'</script>\n</div>";

    // Missing required HTML is rejected on create.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title": "缺少必填 HTML", "data": {"prototype_html": "<p>草稿</p>"}}),
        422,
    )
    .await;
    let (_, created) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({
            "title": "HTML 原文往返",
            "body": "正文保持独立",
            "data": {
                "prototype_html": source,
                "required_html": "<b>ok</b>"
            }
        }),
        200,
    )
    .await;
    let record_id = created["record_id"].as_str().unwrap().to_string();
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    assert_eq!(detail["revision"], 1);
    let prototype_v1 = assert_html(
        &app,
        &admin,
        &project_id,
        &record_id,
        "prototype_html",
        None,
        &detail["data"]["prototype_html"],
        source,
    )
    .await;
    assert_html(
        &app,
        &admin,
        &project_id,
        &record_id,
        "required_html",
        None,
        &detail["data"]["required_html"],
        "<b>ok</b>",
    )
    .await;
    assert_html(
        &app,
        &admin,
        &project_id,
        &record_id,
        "optional_html",
        None,
        &detail["data"]["optional_html"],
        "<p>默认</p>",
    )
    .await;
    assert_eq!(detail["body"], "正文保持独立");
    let first = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}/revisions/1"),
    )
    .await;
    assert_eq!(
        assert_html(
            &app,
            &admin,
            &project_id,
            &record_id,
            "prototype_html",
            Some(1),
            &first["data"]["prototype_html"],
            source,
        )
        .await,
        prototype_v1,
    );

    // Omitting a key preserves it; updating another field still keeps the HTML source.
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{record_id}"),
        json!({"expected_revision": 1, "data": {"required_html": "x".repeat(16)}}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    assert_eq!(detail["revision"], 2);
    assert_eq!(
        assert_html(
            &app,
            &admin,
            &project_id,
            &record_id,
            "prototype_html",
            None,
            &detail["data"]["prototype_html"],
            source,
        )
        .await,
        prototype_v1,
        "未修改的 HTML 字段必须沿用同一个不可变版本",
    );
    assert_html(
        &app,
        &admin,
        &project_id,
        &record_id,
        "required_html",
        None,
        &detail["data"]["required_html"],
        &"x".repeat(16),
    )
    .await;
    assert_html(
        &app,
        &admin,
        &project_id,
        &record_id,
        "optional_html",
        None,
        &detail["data"]["optional_html"],
        "<p>默认</p>",
    )
    .await;

    // Explicit null clears an optional field.
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{record_id}"),
        json!({"expected_revision": 2, "data": {"optional_html": null}}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    assert_eq!(detail["revision"], 3);
    assert!(detail["data"].get("optional_html").is_none());

    // Required, type and UTF-8 byte limits are enforced without creating revisions.
    let invalid_writes = [
        json!({"required_html": "   \n"}),
        json!({"required_html": null}),
        json!({"required_html": 123}),
        json!({"required_html": "x".repeat(17)}),
        json!({"prototype_html": "x".repeat(4097)}),
    ];
    for data in invalid_writes {
        let (_, error) = call(
            &app,
            &admin,
            "PATCH",
            &format!("projects/{project_id}/records/{record_id}"),
            json!({"expected_revision": 3, "data": data}),
            422,
        )
        .await;
        assert!(
            error["field_errors"]
                .as_array()
                .is_some_and(|items| !items.is_empty()),
            "expected field_errors: {error}"
        );
    }
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    assert_eq!(detail["revision"], 3);
    assert_eq!(
        assert_html(
            &app,
            &admin,
            &project_id,
            &record_id,
            "prototype_html",
            None,
            &detail["data"]["prototype_html"],
            source,
        )
        .await,
        prototype_v1,
    );

    // Exact byte boundary succeeds and content is stored verbatim.
    let exact = "x".repeat(4096);
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{record_id}"),
        json!({"expected_revision": 3, "data": {"prototype_html": exact}}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    assert_eq!(detail["revision"], 4);
    let prototype_v4 = assert_html(
        &app,
        &admin,
        &project_id,
        &record_id,
        "prototype_html",
        None,
        &detail["data"]["prototype_html"],
        &exact,
    )
    .await;
    assert_ne!(prototype_v4, prototype_v1);

    // Stale revisions conflict and leave stored data unchanged.
    let (_, conflict) = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{record_id}"),
        json!({"expected_revision": 1, "data": {"prototype_html": "<p>过期</p>"}}),
        409,
    )
    .await;
    assert_eq!(conflict["current_revision"], 4);
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    assert_eq!(
        assert_html(
            &app,
            &admin,
            &project_id,
            &record_id,
            "prototype_html",
            None,
            &detail["data"]["prototype_html"],
            &exact,
        )
        .await,
        prototype_v4,
    );

    // History retains every full source version.
    let first = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}/revisions/1"),
    )
    .await;
    assert_eq!(
        assert_html(
            &app,
            &admin,
            &project_id,
            &record_id,
            "prototype_html",
            Some(1),
            &first["data"]["prototype_html"],
            source,
        )
        .await,
        prototype_v1,
    );
    assert_html(
        &app,
        &admin,
        &project_id,
        &record_id,
        "required_html",
        Some(1),
        &first["data"]["required_html"],
        "<b>ok</b>",
    )
    .await;
    let fourth = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}/revisions/4"),
    )
    .await;
    assert_eq!(
        assert_html(
            &app,
            &admin,
            &project_id,
            &record_id,
            "prototype_html",
            Some(4),
            &fourth["data"]["prototype_html"],
            &exact,
        )
        .await,
        prototype_v4,
    );
    let stored: Value = sqlx::query_scalar("SELECT data FROM records WHERE id=$1")
        .bind(Uuid::parse_str(&record_id).unwrap())
        .fetch_one(&owner)
        .await
        .unwrap();
    assert!(!stored.to_string().contains("document.body.style"));
    assert!(!stored.to_string().contains(&exact));
    let logs = get(&app, &admin, &format!("audit-logs?project={project_id}")).await;
    assert!(
        logs.as_array().unwrap().iter().any(|log| {
            log["action"] == "records.update"
                && log["target"].as_str().is_some_and(|target| {
                    target.contains("v2") && target.contains("html_fields=prototype_html")
                })
        }),
        "HTML field keys and revision should be audited: {logs}"
    );
    assert!(
        logs.as_array().unwrap().iter().all(|log| !log["target"]
            .as_str()
            .unwrap_or("")
            .contains("document.body.style")),
        "audit targets must not contain HTML source"
    );

    // Template upgrades preserve HTML configuration and detect byte-limit conflicts.
    let mut next = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    view_mut(&mut next, "activity")["fields"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "key": "upgrade_html",
            "name": "升级新增原型",
            "type": "html",
            "html_preview": "interactive",
            "validation": {"max_bytes": 64}
        }));
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft": next}),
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
    assert!(preview["blockers"].as_array().unwrap().is_empty());
    assert!(
        preview["changes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|change| change["path"] == "views.activity.fields.upgrade_html")
    );
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/upgrade"),
        json!({"version": 3}),
        200,
    )
    .await;
    let upgraded = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/activity"),
    )
    .await;
    let upgraded_field = upgraded["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["key"] == "upgrade_html")
        .unwrap();
    assert_eq!(upgraded_field["type"], "html");
    assert_eq!(upgraded_field["html_preview"], "interactive");
    assert_eq!(upgraded_field["validation"]["max_bytes"], 64);

    let mut shrink = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    field_mut(view_mut(&mut shrink, "activity"), "prototype_html")["validation"] =
        json!({"max_bytes": 4});
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft": shrink}),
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
    assert!(
        preview["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["path"] == "views.activity.fields.prototype_html"),
        "expected byte-limit upgrade blocker: {preview}"
    );
}

#[tokio::test]
async fn html_field_workflow_maps_and_results_share_validation() {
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
    let (admin, context) = setup(&app).await;
    let template_id = context["template_id"].as_str().unwrap().to_string();
    let mut draft = context["draft"].clone();
    {
        let materials = view_mut(&mut draft, "materials");
        materials["fields"].as_array_mut().unwrap().push(json!({
            "key": "guide_html",
            "name": "物料导览",
            "type": "html",
            "html_preview": "interactive",
            "validation": {"max_bytes": 24}
        }));
        let flow = &mut draft["flows"][0];
        let node = flow["nodes"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|node| node["key"] == "draft_list")
            .unwrap();
        node["maps"] = json!([{
            "view": "materials",
            "from_view": "activity",
            "ref_field": "activity",
            "title": "物料清单",
            "fields": {"guide_html": "$source.title"}
        }]);
    }

    // A map value over the HTML byte limit is rejected at template save.
    let mut too_small = draft.clone();
    field_mut(view_mut(&mut too_small, "materials"), "guide_html")["validation"] =
        json!({"max_bytes": 12});
    let (_, error) = call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft": too_small}),
        422,
    )
    .await;
    assert!(
        error["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"]
                .as_str()
                .is_some_and(|path| path.contains("maps[0].fields.guide_html"))),
        "expected map field error: {error}"
    );

    // A result writeback over the limit is rejected at template save.
    let mut bad_result = draft.clone();
    let range = bad_result["flows"][0]["ranges"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|range| range["key"] == "list_review")
        .unwrap();
    range["result"] = json!({
        "view": "materials",
        "field": "guide_html",
        "value": "x".repeat(25),
        "action": "approve"
    });
    let (_, error) = call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft": bad_result}),
        422,
    )
    .await;
    assert!(
        error["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["path"]
                .as_str()
                .is_some_and(|path| path.contains("result"))),
        "expected result field error: {error}"
    );

    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft": draft}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name": "HTML 流程项目", "template_id": template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Runtime map resolution validates the resolved HTML value as well.
    let (_, long_activity) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title": "年度供应商大会暨展位筹备总览", "data": {"prepare_materials": false}}),
        200,
    )
    .await;
    let long_id = long_activity["record_id"].as_str().unwrap().to_string();
    let (_, error) = call_h(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"trigger_key": "manual_prepare_materials", "record_ids": [long_id]}),
        &[("Idempotency-Key", "html-map-long")],
        422,
    )
    .await;
    assert!(
        error["field_errors"]
            .as_array()
            .is_some_and(|items| !items.is_empty()),
        "expected runtime HTML field error: {error}"
    );
    let instances: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow_instances WHERE project_id=$1")
            .bind(Uuid::parse_str(&project_id).unwrap())
            .fetch_one(&owner)
            .await
            .unwrap();
    assert_eq!(instances, 0);

    let (_, short_activity) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title": "短标题", "data": {"prepare_materials": false}}),
        200,
    )
    .await;
    let short_id = short_activity["record_id"].as_str().unwrap().to_string();
    call_h(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"trigger_key": "manual_prepare_materials", "record_ids": [short_id]}),
        &[("Idempotency-Key", "html-map-short")],
        200,
    )
    .await;
    let materials = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/materials/records"),
    )
    .await;
    let item = &materials["items"][0];
    let item_id = item["id"].as_str().unwrap();
    assert_html(
        &app,
        &admin,
        &project_id,
        item_id,
        "guide_html",
        None,
        &item["data"]["guide_html"],
        "短标题",
    )
    .await;
    assert_eq!(item["data"]["activity"], short_id);
}
