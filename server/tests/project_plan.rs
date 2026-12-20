use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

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
    let bytes = to_bytes(res.into_body(), 4 * 1024 * 1024).await.unwrap();
    assert_eq!(
        actual,
        status,
        "{method} {path} {}",
        String::from_utf8_lossy(&bytes)
    );
    (token, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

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

async fn plan_get(app: &Router, cookie: &str, project: &str, query: &str) -> Value {
    get(app, cookie, &format!("projects/{project}/plan{query}")).await
}

async fn plan_changes(
    app: &Router,
    cookie: &str,
    project: &str,
    key: &str,
    body: Value,
) -> (u16, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/projects/{project}/plan/changes"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .header("Idempotency-Key", key)
        .body(Body::from(body.to_string()))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let status = res.status().as_u16();
    let bytes = to_bytes(res.into_body(), 8 * 1024 * 1024).await.unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn create_record(
    app: &Router,
    cookie: &str,
    project: &str,
    view: &str,
    title: &str,
    data: Value,
) -> String {
    let (_, created) = call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/views/{view}/records"),
        json!({"title":title,"data":data}),
        200,
    )
    .await;
    created["record_id"].as_str().unwrap().to_string()
}

fn requirement_data(batch: &str, version: i32) -> Value {
    json!({
        "batch_ref": batch,
        "source": "合同",
        "effort_days": 3,
        "cost": 12000,
        "confirmed": true,
        "confirmation": "双方确认单",
        "req_version": version
    })
}

fn item_by_id<'a>(items: &'a [Value], id: &str) -> &'a Value {
    items
        .iter()
        .find(|item| item["id"] == id)
        .unwrap_or_else(|| panic!("plan item {id} missing"))
}

fn items_with_node<'a>(items: &'a [Value], record: &str, node: &str) -> Vec<&'a Value> {
    items
        .iter()
        .filter(|item| item["record_id"] == record && item["node_key"] == node)
        .collect()
}

struct Fixture {
    app: Router,
    owner: PgPool,
    admin: String,
    admin_id: String,
    project: String,
    template_id: String,
    editor: String,
    editor_id: String,
    viewer: String,
}

async fn fixture() -> Fixture {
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
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let code = format!("plan{suffix}");
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"计划测试租户","administrator":{"name":"计划管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let users = get(&app, &admin, "users").await;
    let admin_id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == "chen")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // One editor and one viewer account with a custom minimal role.
    let role_name = format!("计划成员{suffix}");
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
        .find(|role| role["name"] == role_name.as_str())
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
    let mut member_ids = Vec::new();
    let mut usernames = Vec::new();
    for label in ["ed", "vi"] {
        let username = format!("{label}{suffix}");
        call(
            &app,
            &admin,
            "POST",
            "users",
            json!({"username":username,"name":if label=="ed" {"计划编辑者"} else {"计划查看者"},"password":"Nexora-demo-42"}),
            200,
        )
        .await;
        let users = get(&app, &admin, "users").await;
        let id = users
            .as_array()
            .unwrap()
            .iter()
            .find(|user| user["username"] == username.as_str())
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            &app,
            &admin,
            "PUT",
            &format!("memberships/{id}/roles"),
            json!({"role_ids":[role_id]}),
            200,
        )
        .await;
        member_ids.push(id);
        usernames.push(username);
    }
    let editor_id = member_ids[0].clone();
    let viewer_id = member_ids[1].clone();
    let editor = login(&app, &code, &usernames[0]).await;
    let viewer = login(&app, &code, &usernames[1]).await;

    // Import the software development template with planning defaults.
    let templates = get(&app, &admin, "templates").await;
    let source_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = get(&app, &admin, &format!("templates/{source_id}")).await["draft"].clone();
    for node in draft["flows"][0]["nodes"].as_array_mut().unwrap() {
        match node["key"].as_str().unwrap_or_default() {
            "requirement_draft" => {
                node["plan_days"] = json!(2);
                node["plan_role"] = json!("editor");
            }
            "requirement_approve" => {
                node["plan_days"] = json!(1);
                node["plan_role"] = json!("owner");
            }
            _ => {}
        }
    }
    let template_name = format!("计划测试模板{suffix}");
    call(
        &app,
        &admin,
        "POST",
        "templates/import",
        json!({"name":template_name,"description":"项目计划测试","draft":draft}),
        200,
    )
    .await;
    let template_id = get(&app, &admin, "templates")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == template_name.as_str())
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
        json!({"name":format!("计划测试项目{suffix}"),"template_id":template_id}),
        200,
    )
    .await
    .1;
    let project = created["project_id"].as_str().unwrap().to_string();
    for (id, role) in [(&editor_id, "editor"), (&viewer_id, "viewer")] {
        call(
            &app,
            &admin,
            "POST",
            &format!("projects/{project}/members"),
            json!({"membership_id":id,"role":role}),
            200,
        )
        .await;
    }
    Fixture {
        app,
        owner,
        admin,
        admin_id,
        project,
        template_id,
        editor,
        editor_id,
        viewer,
    }
}

#[tokio::test]
async fn manual_plan_preview_baseline_and_permissions() {
    let f = fixture().await;
    let app = &f.app;
    let project = &f.project;
    let batch = create_record(
        app,
        &f.admin,
        project,
        "batches",
        "首批交付",
        json!({"batch_version":"B1"}),
    )
    .await;
    let a = create_record(
        app,
        &f.admin,
        project,
        "requirements",
        "需求 A · 月报汇总",
        requirement_data(&batch, 1),
    )
    .await;
    let b = create_record(
        app,
        &f.admin,
        project,
        "requirements",
        "需求 B · 按部门导出",
        requirement_data(&batch, 1),
    )
    .await;
    let before_snapshot: Value = sqlx::query_scalar("SELECT snapshot FROM projects WHERE id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let before_tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();

    let stage1 = Uuid::new_v4();
    let stage2 = Uuid::new_v4();
    let stage3 = Uuid::new_v4();
    let milestone = Uuid::new_v4();
    let body = json!({
        "revision":0,
        "reason":"首次排期",
        "changes":[
            {"op":"upsert_item","item":{"id":stage1,"item_type":"stage","title":"首批 · 需求与研发","planned_start":"2027-03-08","planned_end":"2027-04-15","owner_membership_id":f.admin_id}},
            {"op":"upsert_item","item":{"id":stage2,"item_type":"stage","title":"首批 · 上线与试运行","planned_start":"2027-04-16","planned_end":"2027-04-20","owner_membership_id":f.admin_id}},
            {"op":"upsert_item","item":{"id":stage3,"item_type":"stage","title":"首批 · 项目验收","planned_start":"2027-04-21","planned_end":"2027-04-30","owner_membership_id":f.admin_id}},
            {"op":"upsert_item","item":{"id":milestone,"item_type":"milestone","title":"合同签约","planned_start":"2027-03-01","planned_end":"2027-03-05","owner_membership_id":f.admin_id,"voucher_ref":"双方签署凭证"}},
            {"op":"include_scope","scope":{"stage_item_id":stage1,"record_id":a,"record_revision":1,"flow_key":"development","range_key":"requirement_iteration","required":true,"owner_membership_id":f.admin_id,"included_voucher":"需求范围确认"}},
            {"op":"include_scope","scope":{"stage_item_id":stage1,"record_id":b,"record_revision":1,"flow_key":"development","range_key":"requirement_iteration","required":true,"owner_membership_id":f.editor_id,"included_voucher":"需求范围确认"}}
        ]
    });
    let (status, created) = plan_changes(app, &f.admin, project, "seed-plan", body.clone()).await;
    assert_eq!(status, 200, "{created}");
    assert_eq!(created["revision"], 1);
    // Same idempotency key + same body replays the original response even
    // though the plan revision has since moved on.
    let (status, replay) = plan_changes(app, &f.admin, project, "seed-plan", body).await;
    assert_eq!(status, 200, "{replay}");
    assert_eq!(replay["revision"], 1);
    assert_eq!(replay["changed_ids"], created["changed_ids"]);
    let (status, _) = plan_changes(
        app,
        &f.admin,
        project,
        "seed-plan",
        json!({"revision":0,"changes":[{"op":"upsert_item","item":{"id":Uuid::new_v4(),"item_type":"stage","title":"冲突"}}]}),
    )
    .await;
    assert_eq!(status, 409);

    let overview = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(overview["revision"], 1);
    assert_eq!(overview["summary"]["stage_count"], 3);
    let items = overview["items"].as_array().unwrap();
    assert_eq!(items.len(), 6); // 3 stages + milestone + 2 record plans + 0 nodes
    let rec_a = items
        .iter()
        .find(|item| item["item_type"] == "record" && item["record_id"] == a.as_str())
        .unwrap();
    let rec_b = items
        .iter()
        .find(|item| item["item_type"] == "record" && item["record_id"] == b.as_str())
        .unwrap();
    let rec_a_id = rec_a["id"].as_str().unwrap().to_string();
    let rec_b_id = rec_b["id"].as_str().unwrap().to_string();
    let stage1_view = item_by_id(items, &stage1.to_string());
    assert_eq!(stage1_view["progress"]["text"], "0/2");
    assert_eq!(stage1_view["scopes"].as_array().unwrap().len(), 2);
    assert_eq!(stage1_view["batch_ref"], batch.as_str());

    // Preview does not write and derives owners/durations from the template.
    let preview = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/plan/preview"),
        json!({"record_item_id":rec_a_id,"start_date":"2027-03-08"}),
        200,
    )
    .await
    .1;
    assert_eq!(preview["items"].as_array().unwrap().len(), 2);
    let draft_preview = &preview["items"][0];
    assert_eq!(draft_preview["node_key"], "requirement_draft");
    assert_eq!(draft_preview["planned_start"], "2027-03-08");
    assert_eq!(draft_preview["planned_end"], "2027-03-09");
    assert_eq!(draft_preview["owner_membership_id"], f.editor_id.as_str());
    let approve_preview = &preview["items"][1];
    assert_eq!(approve_preview["planned_start"], "2027-03-10");
    assert_eq!(approve_preview["planned_end"], "2027-03-10");
    assert_eq!(approve_preview["owner_membership_id"], f.admin_id.as_str());
    assert_eq!(preview["conflicts"].as_array().unwrap().len(), 0);
    assert_eq!(
        plan_get(app, &f.admin, project, "?flat=true").await["revision"],
        1
    );

    // Working-day rules: National Day holiday is skipped; the 10 Oct adjusted
    // workday counts as a working day.
    let holiday = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/plan/preview"),
        json!({"flow_key":"development","range_key":"requirement_iteration","start_date":"2026-09-29"}),
        200,
    )
    .await
    .1;
    assert_eq!(holiday["items"][0]["planned_start"], "2026-09-29");
    assert_eq!(holiday["items"][0]["planned_end"], "2026-09-30");
    assert_eq!(holiday["items"][1]["planned_start"], "2026-10-08");
    assert_eq!(holiday["items"][1]["planned_end"], "2026-10-08");
    let adjusted = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/plan/preview"),
        json!({"flow_key":"development","range_key":"requirement_iteration","start_date":"2026-10-09"}),
        200,
    )
    .await
    .1;
    assert_eq!(adjusted["items"][0]["planned_start"], "2026-10-09");
    assert_eq!(adjusted["items"][0]["planned_end"], "2026-10-10");
    assert_eq!(adjusted["items"][1]["planned_start"], "2026-10-12");

    // Save A's schedule; B and A use the same template nodes independently.
    let (status, applied_a) = plan_changes(
        app,
        &f.admin,
        project,
        "schedule-a",
        json!({"revision":1,"changes":[{"op":"apply_schedule","item_id":rec_a_id,"schedule":{"start_date":"2027-03-08"}}]}),
    )
    .await;
    assert_eq!(status, 200, "{applied_a}");
    assert_eq!(applied_a["revision"], 2);
    let (status, applied_b) = plan_changes(
        app,
        &f.admin,
        project,
        "schedule-b",
        json!({"revision":2,"changes":[{"op":"apply_schedule","item_id":rec_b_id,"schedule":{"start_date":"2027-03-10"}}]}),
    )
    .await;
    assert_eq!(status, 200, "{applied_b}");
    assert_eq!(applied_b["revision"], 3);
    // Replay with the old revision is idempotent rather than a conflict.
    let (status, replay_b) = plan_changes(
        app,
        &f.admin,
        project,
        "schedule-b",
        json!({"revision":2,"changes":[{"op":"apply_schedule","item_id":rec_b_id,"schedule":{"start_date":"2027-03-10"}}]}),
    )
    .await;
    assert_eq!(status, 200, "{replay_b}");
    assert_eq!(replay_b["revision"], 3);
    // Same key, different payload conflicts.
    let (status, _) = plan_changes(
        app,
        &f.admin,
        project,
        "schedule-b",
        json!({"revision":3,"changes":[{"op":"upsert_item","item":{"id":rec_b_id,"title":"不同内容"}}]}),
    )
    .await;
    assert_eq!(status, 409);
    let (status, stale) = plan_changes(
        app,
        &f.admin,
        project,
        "stale-revision",
        json!({"revision":2,"changes":[{"op":"upsert_item","item":{"id":rec_b_id,"description":"过期版本"}}]}),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(stale["latest_revision"], 3);

    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let a_nodes = items_with_node(items, &a, "requirement_draft");
    assert_eq!(a_nodes.len(), 1);
    let a_draft = a_nodes[0];
    let a_approve = items_with_node(items, &a, "requirement_approve")[0];
    assert_eq!(a_draft["planned_start"], "2027-03-08");
    assert_eq!(a_draft["planned_end"], "2027-03-09");
    assert_eq!(a_approve["planned_start"], "2027-03-10");
    let b_approve_id = items_with_node(items, &b, "requirement_approve")[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let b_approve_start =
        items_with_node(items, &b, "requirement_approve")[0]["planned_start"].clone();
    assert_eq!(b_approve_start, "2027-03-12");

    // Move B's verification (approval node) to 19 April: A, the template and
    // existing tasks must stay unchanged; the risk locates the 4-day overflow.
    let (status, moved) = plan_changes(
        app,
        &f.admin,
        project,
        "move-b-verification",
        json!({"revision":3,"reason":"客户确认验证改期","changes":[{"op":"upsert_item","item":{"id":b_approve_id,"planned_start":"2027-04-19","planned_end":"2027-04-19","locked":true}}]}),
    )
    .await;
    assert_eq!(status, 200, "{moved}");
    assert_eq!(moved["revision"], 4);
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    assert_eq!(
        items_with_node(items, &a, "requirement_draft")[0]["planned_end"],
        "2027-03-09"
    );
    assert_eq!(
        items_with_node(items, &a, "requirement_approve")[0]["planned_start"],
        "2027-03-10"
    );
    let rec_b_view = items
        .iter()
        .find(|item| item["id"] == rec_b_id.as_str())
        .unwrap();
    assert_eq!(rec_b_view["forecast_end"], "2027-04-19");
    let risks = flat["risks"].as_array().unwrap();
    let beyond = risks
        .iter()
        .find(|risk| risk["kind"] == "beyond_stage")
        .expect("beyond_stage risk");
    assert_eq!(beyond["overflow_days"], 4);
    assert_eq!(beyond["downstream_date"], "2027-04-16");
    assert_eq!(
        beyond["message"],
        "超出研发阶段 4 个自然日，影响 4 月 16 日部署"
    );
    assert_eq!(beyond["record_id"], b.as_str());
    let stage_risk = items
        .iter()
        .find(|item| item["id"] == stage1.to_string().as_str())
        .unwrap();
    assert_eq!(stage_risk["state"], "at_risk");
    assert!(
        stage_risk["risk_kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind == "beyond_stage")
    );

    let after_snapshot: Value = sqlx::query_scalar("SELECT snapshot FROM projects WHERE id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(before_snapshot, after_snapshot);
    let after_tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(before_tasks, after_tasks);
    // The template draft keeps its defaults and was not touched by item edits.
    let template = get(app, &f.admin, &format!("templates/{}", f.template_id)).await;
    let draft_node = template["draft"]["flows"][0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["key"] == "requirement_draft")
        .unwrap();
    assert_eq!(draft_node["plan_days"], 2);
    assert_eq!(draft_node["plan_role"], "editor");

    // Filters on overview, children expansion, and record-specific reads.
    let filtered = plan_get(app, &f.admin, project, &format!("?owner={}", f.admin_id)).await;
    assert_eq!(filtered["items"].as_array().unwrap().len(), 4);
    let by_risk = plan_get(app, &f.admin, project, "?risk=beyond_stage").await;
    assert_eq!(by_risk["items"].as_array().unwrap().len(), 1);
    assert_eq!(by_risk["items"][0]["id"], stage1.to_string().as_str());
    let children = get(
        app,
        &f.admin,
        &format!("projects/{project}/plan/items/{}/children", stage1),
    )
    .await;
    assert_eq!(children["items"].as_array().unwrap().len(), 2);
    assert!(
        children["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["item_type"] == "record")
    );
    let record_children = get(
        app,
        &f.admin,
        &format!("projects/{project}/plan/items/{rec_a_id}/children"),
    )
    .await;
    assert_eq!(record_children["items"].as_array().unwrap().len(), 2);
    let by_record = plan_get(app, &f.admin, project, &format!("?flat=true&record={a}")).await;
    assert_eq!(by_record["items"].as_array().unwrap().len(), 3);

    // Editor can adjust a record plan (record update permission) but not the
    // overall plan, delivery scope or baseline.
    let (status, editor_edit) = plan_changes(
        app,
        &f.editor,
        project,
        "editor-edit-b",
        json!({"revision":4,"changes":[{"op":"upsert_item","item":{"id":b_approve_id,"description":"编辑者补充说明"}}]}),
    )
    .await;
    assert_eq!(status, 200, "{editor_edit}");
    assert_eq!(editor_edit["revision"], 5);
    let (status, _) = plan_changes(
        app,
        &f.editor,
        project,
        "editor-stage-forbidden",
        json!({"revision":5,"changes":[{"op":"upsert_item","item":{"id":stage2,"title":"不得修改"}}]}),
    )
    .await;
    assert_eq!(status, 403);
    let (status, _) = plan_changes(
        app,
        &f.editor,
        project,
        "editor-scope-forbidden",
        json!({"revision":5,"changes":[{"op":"remove_scope","scope_id":stage1_view["scopes"][0]["id"],"removal_reason":"越权"}]}),
    )
    .await;
    assert_eq!(status, 403);
    // Viewer can read but cannot edit a record plan.
    assert_eq!(plan_get(app, &f.viewer, project, "").await["revision"], 5);
    let (status, _) = plan_changes(
        app,
        &f.viewer,
        project,
        "viewer-edit-forbidden",
        json!({"revision":5,"changes":[{"op":"upsert_item","item":{"id":b_approve_id,"description":"查看者不得改"}}]}),
    )
    .await;
    assert_eq!(status, 403);
    call_h(
        app,
        &f.viewer,
        "POST",
        &format!("projects/{project}/plan/baselines"),
        json!({"revision":5,"reason":"越权基线"}),
        &[("Idempotency-Key", "viewer-baseline")],
        403,
    )
    .await;

    // Baseline checks and saves an immutable snapshot.
    let baseline = call_h(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/plan/baselines"),
        json!({"revision":5,"reason":"首批计划确认"}),
        &[("Idempotency-Key", "baseline-1")],
        200,
    )
    .await
    .1;
    assert_eq!(baseline["revision"], 6);
    assert_eq!(baseline["baseline_revision"], 6);
    assert_eq!(baseline["checks"]["ready"], true, "{baseline}");
    assert!(
        baseline["checks"]["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|risk| risk["kind"] == "beyond_stage")
    );
    // Baseline replay is idempotent.
    let replay = call_h(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/plan/baselines"),
        json!({"revision":5,"reason":"首批计划确认"}),
        &[("Idempotency-Key", "baseline-1")],
        200,
    )
    .await
    .1;
    assert_eq!(replay["revision"], 6);

    // After a baseline, changes need a reason; missing reason is rejected.
    let (status, _) = plan_changes(
        app,
        &f.admin,
        project,
        "baseline-no-reason",
        json!({"revision":6,"changes":[{"op":"upsert_item","item":{"id":b_approve_id,"expected_end":"2027-04-20"}}]}),
    )
    .await;
    assert_eq!(status, 422);
    let (status, changed) = plan_changes(
        app,
        &f.admin,
        project,
        "baseline-with-reason",
        json!({"revision":6,"reason":"客户批准验证延后一天","changes":[{"op":"upsert_item","item":{"id":b_approve_id,"expected_end":"2027-04-20"}}]}),
    )
    .await;
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["revision"], 7);
    let baseline2 = call_h(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/plan/baselines"),
        json!({"revision":7,"reason":"调整后重新确认"}),
        &[("Idempotency-Key", "baseline-2")],
        200,
    )
    .await
    .1;
    assert_eq!(baseline2["revision"], 8);
    let revisions = get(app, &f.admin, &format!("projects/{project}/plan/revisions")).await;
    assert_eq!(revisions["revision"], 8);
    assert_eq!(revisions["baseline_revision"], 8);
    assert_eq!(revisions["revisions"].as_array().unwrap().len(), 8);
    let latest = &revisions["revisions"][0];
    assert_eq!(latest["version"], 8);
    assert_eq!(latest["is_baseline"], true);
    assert_eq!(latest["kind"], "baseline");
    assert!(latest["snapshot"]["items"].as_array().unwrap().len() >= 10);
    let prior_change = revisions["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|revision| revision["version"] == 7)
        .unwrap();
    assert_eq!(prior_change["reason"], "客户批准验证延后一天");
    assert_eq!(prior_change["diff"]["summary"]["changed_items"], 1);
    assert!(prior_change["diff"]["changed_items"][0]["changes"]["expected_end"].is_object());

    // An explicit JSON null clears a nullable field while omitted fields stay
    // unchanged (double-option deserialization).
    let (status, cleared) = plan_changes(
        app,
        &f.admin,
        project,
        "clear-expected-end",
        json!({"revision":8,"reason":"清除手工预计日期，回到节点默认","changes":[{"op":"upsert_item","item":{"id":b_approve_id,"expected_end":null}}]}),
    )
    .await;
    assert_eq!(status, 200, "{cleared}");
    assert_eq!(cleared["revision"], 9);
    let flat_after_clear = plan_get(app, &f.admin, project, "?flat=true").await;
    let b_after_clear = flat_after_clear["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == b_approve_id.as_str())
        .unwrap();
    assert_eq!(b_after_clear["expected_end"], Value::Null);
    assert_eq!(b_after_clear["planned_end"], "2027-04-19");
    assert_eq!(b_after_clear["forecast_end"], "2027-04-19");

    // Cross-project isolation: another project never sees or accepts these items.
    let other = call(
        app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"另一个项目","template_id":f.template_id}),
        200,
    )
    .await
    .1["project_id"]
        .as_str()
        .unwrap()
        .to_string();
    let other_plan = plan_get(app, &f.admin, &other, "").await;
    assert_eq!(other_plan["revision"], 0);
    assert_eq!(other_plan["items"].as_array().unwrap().len(), 0);
    let (status, _) = plan_changes(
        app,
        &f.admin,
        &other,
        "cross-project",
        json!({"revision":0,"changes":[{"op":"upsert_item","item":{"id":rec_a_id,"title":"跨项目篡改"}}]}),
    )
    .await;
    assert_eq!(status, 404);

    // Archived projects are read-only.
    sqlx::query("UPDATE projects SET archived=true WHERE id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .execute(&f.owner)
        .await
        .unwrap();
    let archived = plan_get(app, &f.admin, project, "").await;
    assert_eq!(archived["archived"], true);
    let (status, _) = plan_changes(
        app,
        &f.admin,
        project,
        "archived-write",
        json!({"revision":9,"reason":"归档后不得修改","changes":[{"op":"upsert_item","item":{"id":b_approve_id,"description":"归档后"}}]}),
    )
    .await;
    assert_eq!(status, 403);
}

#[tokio::test]
async fn run_completion_rollup_return_cancel_and_old_versions() {
    let f = fixture().await;
    let app = &f.app;
    let project = &f.project;
    let batch = create_record(
        app,
        &f.admin,
        project,
        "batches",
        "首批交付",
        json!({"batch_version":"B1"}),
    )
    .await;
    let a = create_record(
        app,
        &f.admin,
        project,
        "requirements",
        "需求 A",
        requirement_data(&batch, 1),
    )
    .await;
    let b = create_record(
        app,
        &f.admin,
        project,
        "requirements",
        "需求 B",
        requirement_data(&batch, 1),
    )
    .await;
    let stage = Uuid::new_v4();
    let (status, seeded) = plan_changes(
        app,
        &f.admin,
        project,
        "completion-seed",
        json!({
            "revision":0,
            "changes":[
                {"op":"upsert_item","item":{"id":stage,"item_type":"stage","title":"首批 · 需求与研发","planned_start":"2027-03-08","planned_end":"2027-04-15","owner_membership_id":f.admin_id}},
                {"op":"include_scope","scope":{"stage_item_id":stage,"record_id":a,"flow_key":"development","range_key":"requirement_iteration","required":true}},
                {"op":"include_scope","scope":{"stage_item_id":stage,"record_id":b,"flow_key":"development","range_key":"requirement_iteration","required":true}}
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{seeded}");
    let overview = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = overview["items"].as_array().unwrap();
    let rec_a_id = items
        .iter()
        .find(|item| item["item_type"] == "record" && item["record_id"] == a.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rec_b_id = items
        .iter()
        .find(|item| item["item_type"] == "record" && item["record_id"] == b.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, sched_a) = plan_changes(
        app,
        &f.admin,
        project,
        "completion-sched-a",
        json!({"revision":1,"changes":[{"op":"apply_schedule","item_id":rec_a_id,"schedule":{"start_date":"2027-03-08"}}]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_a}");
    let (status, sched_b) = plan_changes(
        app,
        &f.admin,
        project,
        "completion-sched-b",
        json!({"revision":2,"changes":[{"op":"apply_schedule","item_id":rec_b_id,"schedule":{"start_date":"2027-03-10"}}]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_b}");

    // Explicit plan item with the wrong record is rejected atomically.
    let instances_before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow_instances WHERE project_id=$1")
            .bind(Uuid::parse_str(project).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let (_, wrong) = call_h(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/development/instances"),
        json!({"trigger_key":"manual_requirement_iteration","record_ids":[a],"plan_item_id":rec_b_id}),
        &[("Idempotency-Key", "wrong-plan")],
        409,
    )
    .await;
    assert!(wrong.is_object());
    let instances_after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow_instances WHERE project_id=$1")
            .bind(Uuid::parse_str(project).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(instances_before, instances_after);

    // Start A explicitly bound to its record plan item.
    let (_, started_a) = call_h(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/development/instances"),
        json!({"trigger_key":"manual_requirement_iteration","record_ids":[a],"plan_item_id":rec_a_id}),
        &[("Idempotency-Key", "start-a")],
        200,
    )
    .await;
    assert_eq!(started_a["range_key"], "requirement_iteration");
    let instance_a = started_a["instance_id"].as_str().unwrap().to_string();
    let task_draft = started_a["task_ids"][0].as_str().unwrap().to_string();
    let mut flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let rec_a_view = flat["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == rec_a_id.as_str())
        .unwrap()
        .clone();
    assert_eq!(rec_a_view["active_run"]["instance_id"], instance_a.as_str());
    assert_eq!(rec_a_view["active_run"]["link_kind"], "manual");
    assert_eq!(rec_a_view["active_run"]["input_revision"], 1);
    assert_eq!(rec_a_view["state"], "in_progress");
    assert_eq!(rec_a_view["done"], false);

    // Submit the draft, then approve the requirement review to finish the range.
    let rev: Value =
        get(app, &f.admin, &format!("projects/{project}/records/{a}")).await["revision"].clone();
    let (_, submitted) = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task_draft}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":a,"expected_record_revision":rev}),
        200,
    )
    .await;
    let task_approve = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let rev: Value =
        get(app, &f.admin, &format!("projects/{project}/records/{a}")).await["revision"].clone();
    let (_, approved) = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task_approve}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":a,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(approved["instance_status"], "completed");

    flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a_view = items
        .iter()
        .find(|item| item["id"] == rec_a_id.as_str())
        .unwrap();
    assert_eq!(rec_a_view["done"], true);
    assert_eq!(rec_a_view["state"], "done");
    assert!(rec_a_view["actual_start"].is_string());
    assert!(rec_a_view["actual_end"].is_string());
    let node_a_approve = items_with_node(items, &a, "requirement_approve")[0];
    assert_eq!(node_a_approve["done"], true);
    assert!(node_a_approve["actual_end"].is_string());
    let stage_view = items
        .iter()
        .find(|item| item["id"] == stage.to_string().as_str())
        .unwrap();
    assert_eq!(stage_view["progress"]["text"], "1/2");
    assert_eq!(stage_view["progress"]["completed"], 1);
    assert_eq!(stage_view["progress"]["total"], 2);
    assert_eq!(stage_view["done"], false);

    // Start B without a plan item: unique matching record plan auto-binds.
    let (_, started_b) = call_h(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/development/instances"),
        json!({"trigger_key":"manual_requirement_iteration","record_ids":[b]}),
        &[("Idempotency-Key", "start-b")],
        200,
    )
    .await;
    let instance_b = started_b["instance_id"].as_str().unwrap().to_string();
    let task_b_draft = started_b["task_ids"][0].as_str().unwrap().to_string();
    flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let rec_b_view = flat["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == rec_b_id.as_str())
        .unwrap();
    assert_eq!(rec_b_view["active_run"]["instance_id"], instance_b.as_str());
    assert_eq!(rec_b_view["active_run"]["link_kind"], "auto");
    assert_eq!(rec_b_view["active_run"]["input_revision"], 1);

    let rev_b: Value =
        get(app, &f.admin, &format!("projects/{project}/records/{b}")).await["revision"].clone();
    let (_, submitted_b) = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task_b_draft}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":b,"expected_record_revision":rev_b}),
        200,
    )
    .await;
    let task_b_approve = submitted_b["next_task_ids"][0]
        .as_str()
        .unwrap()
        .to_string();
    let rev_b: Value =
        get(app, &f.admin, &format!("projects/{project}/records/{b}")).await["revision"].clone();
    let (_, returned) = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task_b_approve}/actions"),
        json!({"action":"return","expected_task_version":1,"record_id":b,"expected_record_revision":rev_b,"target_node_key":"requirement_draft","reason":"测试发现缺陷，退回补充"}),
        200,
    )
    .await;
    let task_b_round2 = returned["next_task_ids"][0].as_str().unwrap().to_string();
    assert_eq!(returned["instance_status"], "running");
    flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_b_view = items
        .iter()
        .find(|item| item["id"] == rec_b_id.as_str())
        .unwrap();
    assert_eq!(rec_b_view["done"], false);
    assert_eq!(rec_b_view["state"], "in_progress");
    let stage_view = items
        .iter()
        .find(|item| item["id"] == stage.to_string().as_str())
        .unwrap();
    assert_eq!(stage_view["progress"]["text"], "1/2");
    // The returned approval run is no longer counted as done.
    let node_b_approve = items_with_node(items, &b, "requirement_approve")[0];
    assert_eq!(node_b_approve["done"], false);
    assert_eq!(node_b_approve["state"], "planned"); // returned run is not counted and no active run remains

    // Cancelling an instance leaves the delivery scope in the list and keeps
    // the progress denominator, without counting the cancelled attempt.
    let (_, _terminated) = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task_b_round2}/actions"),
        json!({"action":"terminate","expected_task_version":1}),
        200,
    )
    .await;
    flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_b_view = items
        .iter()
        .find(|item| item["id"] == rec_b_id.as_str())
        .unwrap();
    assert_eq!(rec_b_view["done"], false);
    assert_eq!(rec_b_view["active_run"]["instance_status"], "cancelled");
    let stage_view = items
        .iter()
        .find(|item| item["id"] == stage.to_string().as_str())
        .unwrap();
    assert_eq!(stage_view["progress"]["text"], "1/2");
    assert_eq!(stage_view["scopes"].as_array().unwrap().len(), 2);
    assert!(
        stage_view["scopes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|scope| scope["active"] == true)
    );

    // A normal record edit does not invalidate the completed run: plan version
    // stays at the started version.
    let rev_a: i32 =
        get(app, &f.admin, &format!("projects/{project}/records/{a}")).await["revision"]
            .as_i64()
            .unwrap() as i32;
    call(
        app,
        &f.admin,
        "PATCH",
        &format!("projects/{project}/records/{a}"),
        json!({"expected_revision":rev_a,"title":"需求 A · 月报汇总（补充说明）"}),
        200,
    )
    .await;
    let new_rev: i32 =
        get(app, &f.admin, &format!("projects/{project}/records/{a}")).await["revision"]
            .as_i64()
            .unwrap() as i32;
    assert!(new_rev > rev_a);
    flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let rec_a_view = flat["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == rec_a_id.as_str())
        .unwrap();
    assert_eq!(
        rec_a_view["done"], true,
        "ordinary write-back must not invalidate the plan version"
    );

    // Advancing the plan item to the new record version invalidates the old
    // completed run: it no longer counts and the stage drops to 0/2.
    let (status, reversion) = plan_changes(
        app,
        &f.admin,
        project,
        "advance-version",
        json!({"revision":3,"reason":"需求变更后重新排期","changes":[{"op":"upsert_item","item":{"id":rec_a_id,"record_revision":new_rev,"confirmed_version":new_rev.to_string()}}]}),
    )
    .await;
    assert_eq!(status, 200, "{reversion}");
    flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a_view = items
        .iter()
        .find(|item| item["id"] == rec_a_id.as_str())
        .unwrap();
    assert_eq!(rec_a_view["done"], false);
    assert_eq!(rec_a_view["record_revision"], new_rev);
    assert_eq!(rec_a_view["active_run"], Value::Null);
    assert!(
        rec_a_view["links"]
            .as_array()
            .unwrap()
            .iter()
            .all(|link| link["active"] == false)
    );
    let stage_view = items
        .iter()
        .find(|item| item["id"] == stage.to_string().as_str())
        .unwrap();
    assert_eq!(stage_view["progress"]["text"], "0/2");
    let scope_a = stage_view["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|scope| scope["record_id"] == a.as_str())
        .unwrap();
    assert_eq!(scope_a["record_revision"], new_rev);
}

#[tokio::test]
async fn auto_plan_rules_create_draft_for_new_records() {
    use chrono::{Datelike, FixedOffset, Utc};

    let f = fixture().await;
    let app = &f.app;
    let project = &f.project;
    let batch = create_record(
        app,
        &f.admin,
        project,
        "batches",
        "首批交付",
        json!({"batch_version":"B1"}),
    )
    .await;
    // Configure automatic planning for the requirement view.
    let (status, configured) = plan_changes(
        app,
        &f.admin,
        project,
        "auto-rule",
        json!({
            "revision":0,
            "changes":[{
                "op":"set_auto_plan",
                "auto_plan":[{
                    "view_key":"requirements",
                    "flow_key":"development",
                    "range_key":"requirement_iteration",
                    "start_rule":"next_working_day"
                }]
            }]
        }),
    )
    .await;
    assert_eq!(status, 200, "{configured}");
    assert_eq!(configured["revision"], 1);
    let overview = plan_get(app, &f.admin, project, "").await;
    assert_eq!(
        overview["auto_plan"][0]["view_key"], "requirements",
        "auto plan rules must be visible in overview"
    );

    // Invalid rules are rejected without modifying the existing rule.
    let (status, bad) = plan_changes(
        app,
        &f.admin,
        project,
        "auto-rule-bad",
        json!({
            "revision":1,
            "changes":[{
                "op":"set_auto_plan",
                "auto_plan":[{
                    "view_key":"requirements",
                    "flow_key":"development",
                    "range_key":"requirement_approval",
                    "start_rule":"next_working_day"
                }]
            }]
        }),
    )
    .await;
    assert_eq!(status, 422, "{bad}");

    // Creating a requirement now auto-creates a scheduled draft plan.
    let a = create_record(
        app,
        &f.admin,
        project,
        "requirements",
        "自动排期需求",
        requirement_data(&batch, 1),
    )
    .await;
    let flat = plan_get(app, &f.admin, project, &format!("?flat=true&record={a}")).await;
    assert_eq!(flat["revision"], 2);
    let items = flat["items"].as_array().unwrap();
    assert_eq!(items.len(), 3, "record plan + two scheduled nodes: {flat}");
    let record_item = items
        .iter()
        .find(|item| item["item_type"] == "record")
        .unwrap();
    assert_eq!(record_item["flow_key"], "development");
    assert_eq!(record_item["range_key"], "requirement_iteration");
    assert_eq!(record_item["state"], "planned");
    assert!(record_item["planned_start"].is_string());
    assert!(record_item["planned_end"].is_string());
    assert_eq!(record_item["active_run"], Value::Null);
    let nodes: Vec<&Value> = items
        .iter()
        .filter(|item| item["item_type"] == "node")
        .collect();
    assert_eq!(nodes.len(), 2);
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    let today = Utc::now().with_timezone(&offset).date_naive();
    for node in &nodes {
        assert!(
            node["planned_start"].is_string(),
            "auto plan must schedule nodes: {node}"
        );
        assert!(node["planned_end"].is_string());
        let start =
            chrono::NaiveDate::parse_from_str(node["planned_start"].as_str().unwrap(), "%Y-%m-%d")
                .unwrap();
        assert!(start > today, "next_working_day starts after creation day");
        assert!(!matches!(
            start.weekday(),
            chrono::Weekday::Sat | chrono::Weekday::Sun
        ));
    }
    let draft = nodes
        .iter()
        .find(|node| node["node_key"] == "requirement_draft")
        .unwrap();
    let approve = nodes
        .iter()
        .find(|node| node["node_key"] == "requirement_approve")
        .unwrap();
    assert!(
        approve["predecessor_ids"]
            .as_array()
            .unwrap()
            .contains(&draft["id"])
    );
    assert!(draft["planned_start"].as_str() <= approve["planned_start"].as_str());
    assert_eq!(draft["owner_membership_id"], f.editor_id.as_str());
    assert_eq!(approve["owner_membership_id"], f.admin_id.as_str());
    // The automatic draft creates an auditable revision and does not start a flow.
    let revisions = get(app, &f.admin, &format!("projects/{project}/plan/revisions")).await;
    assert_eq!(revisions["revisions"][0]["version"], 2);
    assert!(
        revisions["revisions"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("自动生成排期草稿")
    );
    assert_eq!(
        revisions["revisions"][0]["diff"]["summary"]["added_items"],
        3
    );
    let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(tasks, 0, "creating the draft plan must not start a flow");

    // Records in views without a rule stay in the existing behaviour.
    let task_record =
        create_record(app, &f.admin, project, "tasks", "无自动规则任务", json!({})).await;
    let task_plan = plan_get(
        app,
        &f.admin,
        project,
        &format!("?flat=true&record={task_record}"),
    )
    .await;
    assert_eq!(task_plan["items"].as_array().unwrap().len(), 0);
}
