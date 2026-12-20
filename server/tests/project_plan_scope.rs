//! Independent backend integration tests for plan scope changes, carry-over,
//! template-upgrade mapping and manual flow binding.
//!
//! Run against the dedicated database:
//!   NEXORA_TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/nexora_plan_scope_test \
//!     cargo test --locked --test project_plan_scope -- --test-threads=1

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
    let bytes = to_bytes(res.into_body(), 8 * 1024 * 1024).await.unwrap();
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

async fn plan_baseline(
    app: &Router,
    cookie: &str,
    project: &str,
    key: &str,
    body: Value,
) -> (u16, Value) {
    let request = Request::builder()
        .method("POST")
        .uri(format!("/api/v1/projects/{project}/plan/baselines"))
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

fn has_item<'a>(items: &'a [Value], id: &str) -> Option<&'a Value> {
    items.iter().find(|item| item["id"] == id)
}

fn record_plan<'a>(items: &'a [Value], record: &str, parent: Option<&str>) -> &'a Value {
    items
        .iter()
        .find(|item| {
            item["item_type"] == "record"
                && item["record_id"] == record
                && match parent {
                    Some(parent) => item["parent_id"] == parent,
                    None => item["parent_id"].is_null(),
                }
        })
        .unwrap_or_else(|| panic!("record plan for {record} under {parent:?} missing"))
}

fn scopes_of<'a>(stage: &'a Value, record: &str) -> Vec<&'a Value> {
    stage["scopes"]
        .as_array()
        .map(|scopes| {
            scopes
                .iter()
                .filter(|scope| scope["record_id"] == record)
                .collect()
        })
        .unwrap_or_default()
}

#[allow(clippy::needless_lifetimes)]
fn active_scope<'a>(stage: &'a Value, record: &str) -> &'a Value {
    scopes_of(stage, record)
        .into_iter()
        .find(|scope| scope["active"] == true)
        .unwrap_or_else(|| panic!("no active scope for {record}"))
}

fn revision_at(revisions: &Value, version: i64) -> &Value {
    revisions["revisions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|revision| revision["version"] == version)
        .unwrap_or_else(|| panic!("revision {version} missing"))
}

async fn record_revision(app: &Router, cookie: &str, project: &str, record: &str) -> i64 {
    get(app, cookie, &format!("projects/{project}/records/{record}")).await["revision"]
        .as_i64()
        .unwrap()
}

/// Start a development manual flow instance and return the response body.
#[allow(clippy::too_many_arguments)]
async fn start_flow(
    app: &Router,
    cookie: &str,
    project: &str,
    trigger: &str,
    record: &str,
    plan_item_id: Option<&str>,
    key: &str,
    status: u16,
) -> Value {
    let mut body = json!({"trigger_key": trigger, "record_ids":[record]});
    if let Some(id) = plan_item_id {
        body["plan_item_id"] = json!(id);
    }
    call_h(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/flows/development/instances"),
        body,
        &[("Idempotency-Key", key)],
        status,
    )
    .await
    .1
}

/// Start a requirement_iteration run (optionally explicitly bound) and drive
/// its draft -> approve nodes to completion.
async fn complete_iteration(
    app: &Router,
    cookie: &str,
    project: &str,
    record: &str,
    plan_item_id: Option<&str>,
    key: &str,
) -> Value {
    let start_key = format!("{key}-start");
    let started = start_flow(
        app,
        cookie,
        project,
        "manual_requirement_iteration",
        record,
        plan_item_id,
        &start_key,
        200,
    )
    .await;
    let task_draft = started["task_ids"][0].as_str().unwrap().to_string();
    let rev = record_revision(app, cookie, project, record).await;
    let (_, submitted) = call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/tasks/{task_draft}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":record,"expected_record_revision":rev}),
        200,
    )
    .await;
    let task_approve = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let rev = record_revision(app, cookie, project, record).await;
    let (_, approved) = call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/tasks/{task_approve}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":record,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(approved["instance_status"], "completed", "{approved}");
    approved
}

#[allow(dead_code)]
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

/// Insert a stage with dates and an owner and return the change JSON.
fn new_stage(id: &Uuid, title: &str, start: &str, end: &str, owner: &str) -> Value {
    json!({
        "op": "upsert_item",
        "item": {
            "id": id,
            "item_type": "stage",
            "title": title,
            "planned_start": start,
            "planned_end": end,
            "owner_membership_id": owner
        }
    })
}

fn include_scope(stage: &Uuid, record: &str, owner: &str) -> Value {
    json!({
        "op": "include_scope",
        "scope": {
            "stage_item_id": stage,
            "record_id": record,
            "record_revision": 1,
            "flow_key": "development",
            "range_key": "requirement_iteration",
            "required": true,
            "owner_membership_id": owner,
            "included_voucher": "需求范围确认"
        }
    })
}

fn schedule(record_item_id: &str, start: &str) -> Value {
    json!({
        "op": "apply_schedule",
        "item_id": record_item_id,
        "schedule": {"start_date": start}
    })
}

fn rename_flow_node(draft: &mut Value, old_key: &str, new_key: &str, new_name: &str) {
    let flow = &mut draft["flows"][0];
    for node in flow["nodes"].as_array_mut().unwrap() {
        if node["key"].as_str() == Some(old_key) {
            node["key"] = json!(new_key);
            node["name"] = json!(new_name);
        }
    }
    for edge in flow["edges"].as_array_mut().unwrap() {
        if edge["from"].as_str() == Some(old_key) {
            edge["from"] = json!(new_key);
        }
        if edge["to"].as_str() == Some(old_key) {
            edge["to"] = json!(new_key);
        }
    }
    for range in flow["ranges"].as_array_mut().unwrap() {
        if range["start"].as_str() == Some(old_key) {
            range["start"] = json!(new_key);
        }
        if let Some(keys) = range["node_keys"].as_array_mut() {
            for key in keys {
                if key.as_str() == Some(old_key) {
                    *key = json!(new_key);
                }
            }
        }
        if let Some(exits) = range["exits"].as_array_mut() {
            for exit in exits {
                if exit["node"].as_str() == Some(old_key) {
                    exit["node"] = json!(new_key);
                }
            }
        }
    }
}

fn node_item<'a>(items: &'a [Value], record: &str, node_key: &str) -> &'a Value {
    items
        .iter()
        .find(|item| item["record_id"] == record && item["node_key"] == node_key)
        .unwrap_or_else(|| panic!("node item {node_key} for {record} missing"))
}

// ---------------------------------------------------------------------------
// 1. Delivery scope removal after a baseline: audit trail, progress, diff.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delivery_scope_removal_baseline_and_audit() {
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

    let stage1 = Uuid::new_v4();
    let stage2 = Uuid::new_v4();
    let s1id = stage1.to_string();
    let s2id = stage2.to_string();
    let (status, seeded) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-seed",
        json!({
            "revision": 0,
            "reason": "首次排期",
            "changes": [
                new_stage(&stage1, "首批 · 需求与研发", "2027-03-08", "2027-04-15", &f.admin_id),
                new_stage(&stage2, "首批 · 上线与试运行", "2027-04-16", "2027-04-20", &f.admin_id),
                include_scope(&stage1, &a, &f.admin_id),
                include_scope(&stage1, &b, &f.admin_id)
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{seeded}");

    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 1);
    let items = flat["items"].as_array().unwrap();
    let s1 = item_by_id(items, &s1id);
    assert_eq!(s1["progress"]["text"], "0/2");
    assert_eq!(s1["progress"]["total"], 2);
    assert_eq!(s1["batch_ref"], batch.as_str());
    let rec_a_id = record_plan(items, &a, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rec_b_id = record_plan(items, &b, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let scope_b_id = active_scope(s1, &b)["id"].as_str().unwrap().to_string();
    let scope_a_id = active_scope(s1, &a)["id"].as_str().unwrap().to_string();

    // Schedule both so every item has dates and an owner before confirmation.
    let (status, sched_a) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-sched-a",
        json!({"revision":1,"changes":[schedule(&rec_a_id, "2027-03-08")]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_a}");
    let (status, sched_b) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-sched-b",
        json!({"revision":2,"changes":[schedule(&rec_b_id, "2027-03-10")]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_b}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let rec_b_node_ids: Vec<String> = flat["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["parent_id"] == rec_b_id.as_str())
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect();
    assert!(
        !rec_b_node_ids.is_empty(),
        "B record plan should have nodes"
    );

    // Baseline: now that dates/owners exist, the checks should be clean and
    // force should not be required.
    let (status, baseline) = plan_baseline(
        app,
        &f.admin,
        project,
        "scope-baseline",
        json!({"revision":3,"reason":"首批计划确认"}),
    )
    .await;
    assert_eq!(status, 200, "{baseline}");
    assert_eq!(baseline["revision"], 4);
    assert_eq!(baseline["baseline_revision"], 4);
    assert_eq!(baseline["checks"]["ready"], true, "{baseline}");
    assert!(
        baseline["checks"]["blockers"]
            .as_array()
            .unwrap()
            .is_empty(),
        "{baseline}"
    );

    // After a baseline an edit without a reason is rejected...
    let (status, no_reason) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-edit-no-reason",
        json!({"revision":4,"changes":[{"op":"upsert_item","item":{"id":stage2,"description":"补充上线说明"}}]}),
    )
    .await;
    assert_eq!(status, 422, "{no_reason}");
    assert_eq!(no_reason["code"], "invalid_input");

    // ...and accepted once a reason is supplied.
    let (status, edited) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-edit-reason",
        json!({
            "revision": 4,
            "reason": "客户确认上线说明",
            "changes": [{"op":"upsert_item","item":{"id":stage2,"description":"补充上线说明"}}]
        }),
    )
    .await;
    assert_eq!(status, 200, "{edited}");
    assert_eq!(edited["revision"], 5);

    // Removing a scope without reason or baseline voucher is rejected.
    let (status, no_reason_remove) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-remove-no-reason",
        json!({"revision":5,"changes":[{"op":"remove_scope","scope_id":scope_b_id}]}),
    )
    .await;
    assert_eq!(status, 422, "{no_reason_remove}");
    assert_eq!(no_reason_remove["code"], "invalid_input");

    let (status, no_voucher) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-remove-no-voucher",
        json!({
            "revision": 5,
            "reason": "客户调整交付范围",
            "changes": [{"op":"remove_scope","scope_id":scope_b_id,"removal_reason":"客户调整交付范围"}]
        }),
    )
    .await;
    assert_eq!(status, 422, "{no_voucher}");
    assert_eq!(no_voucher["code"], "invalid_input");
    // Failed attempts must not advance the revision.
    assert_eq!(plan_get(app, &f.admin, project, "").await["revision"], 5);

    let remove_reason = "客户调整交付范围";
    let remove_voucher = "变更单 CHG-2027-001";
    let (status, removed) = plan_changes(
        app,
        &f.admin,
        project,
        "scope-remove-with-voucher",
        json!({
            "revision": 5,
            "reason": remove_reason,
            "changes": [{
                "op": "remove_scope",
                "scope_id": scope_b_id,
                "removal_reason": remove_reason,
                "removal_voucher": remove_voucher
            }]
        }),
    )
    .await;
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["revision"], 6);

    // The removed record plan and its nodes disappear from flat items.
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 6);
    assert_eq!(flat["baseline_revision"], 4);
    let items = flat["items"].as_array().unwrap();
    assert!(
        items.iter().all(|item| item["record_id"] != b.as_str()),
        "removed record plan and its nodes must not remain in flat items"
    );
    assert!(has_item(items, &rec_b_id).is_none());
    for node_id in &rec_b_node_ids {
        assert!(
            has_item(items, node_id).is_none(),
            "node {node_id} still listed"
        );
    }

    // The stage keeps the inactive scope for audit; the denominator drops.
    let s1 = item_by_id(items, &s1id);
    assert_eq!(s1["progress"]["text"], "0/1");
    assert_eq!(s1["progress"]["completed"], 0);
    assert_eq!(s1["progress"]["total"], 1);
    let b_scopes = scopes_of(s1, &b);
    assert_eq!(
        b_scopes.len(),
        1,
        "inactive scope should remain on the stage"
    );
    let removed_scope = b_scopes[0];
    assert_eq!(removed_scope["id"], scope_b_id.as_str());
    assert_eq!(removed_scope["active"], false);
    assert_eq!(removed_scope["required"], true);
    assert_eq!(removed_scope["removal_reason"], remove_reason);
    assert_eq!(removed_scope["removal_voucher"], remove_voucher);
    assert_eq!(removed_scope["record_item_id"], rec_b_id.as_str());
    assert!(
        removed_scope["removed_at"].is_string(),
        "removed_at should be set: {removed_scope}"
    );
    assert_eq!(removed_scope["completed"], false);

    // Only A's scope is active now.
    let a_scopes = scopes_of(s1, &a);
    assert_eq!(a_scopes.len(), 1);
    assert_eq!(a_scopes[0]["id"], scope_a_id.as_str());
    assert_eq!(a_scopes[0]["active"], true);
    let active_count = s1["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|scope| scope["active"] == true)
        .count();
    assert_eq!(active_count, 1);

    // The baseline snapshot keeps the removed scope/item; later diffs record
    // the change and removal.
    let revisions = get(app, &f.admin, &format!("projects/{project}/plan/revisions")).await;
    assert_eq!(revisions["baseline_revision"], 4);
    let baseline_rev = revision_at(&revisions, 4);
    assert_eq!(baseline_rev["kind"], "baseline");
    assert_eq!(baseline_rev["is_baseline"], true);
    let baseline_snapshot = &baseline_rev["snapshot"];
    let baseline_scopes = baseline_snapshot["scopes"].as_array().unwrap();
    let baseline_scope_b = baseline_scopes
        .iter()
        .find(|scope| scope["id"] == scope_b_id.as_str())
        .expect("baseline snapshot should contain the removed scope");
    assert_eq!(baseline_scope_b["stage_item_id"], s1id.as_str());
    assert!(baseline_scope_b["removed_at"].is_null());
    let baseline_items = baseline_snapshot["items"].as_array().unwrap();
    let baseline_item_b = baseline_items
        .iter()
        .find(|item| item["id"] == rec_b_id.as_str())
        .expect("baseline snapshot should contain the removed record plan");
    assert_eq!(baseline_item_b["item_type"], "record");
    assert_eq!(baseline_item_b["parent_id"], s1id.as_str());
    assert_eq!(baseline_item_b["record_id"], b.as_str());

    // v5 diff records the description change; v6 diff records the removal and
    // the scope deactivation.
    let edit_diff = &revision_at(&revisions, 5)["diff"];
    assert!(
        edit_diff["changed_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == s2id.as_str() && item["changes"]["description"].is_object()),
        "{edit_diff}"
    );
    let remove_diff = &revision_at(&revisions, 6)["diff"];
    assert!(
        remove_diff["removed_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == rec_b_id.as_str()),
        "removed record plan missing from diff: {remove_diff}"
    );
    for node_id in &rec_b_node_ids {
        assert!(
            remove_diff["removed_items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == node_id.as_str()),
            "removed node {node_id} missing from diff: {remove_diff}"
        );
    }
    let changed_scope_b = remove_diff["changed_scopes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|scope| scope["id"] == scope_b_id.as_str())
        .expect("changed scope should appear in diff");
    assert!(
        changed_scope_b["changes"]["removed_at"]["after"].is_string(),
        "{changed_scope_b}"
    );
    assert_eq!(
        changed_scope_b["changes"]["removal_voucher"]["after"],
        remove_voucher
    );

    // The current snapshot from the latest revision no longer contains the
    // removed record plan (it only remains in the baseline).
    let latest = revision_at(&revisions, 6);
    assert!(
        latest["snapshot"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != rec_b_id.as_str())
    );
}

// ---------------------------------------------------------------------------
// 2a. Carry a scope to another stage after a baseline, then add a new record.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn carry_scope_between_stages_preserves_baseline_and_progress() {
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

    let stage1 = Uuid::new_v4();
    let stage2 = Uuid::new_v4();
    let s1id = stage1.to_string();
    let s2id = stage2.to_string();
    let (status, seeded) = plan_changes(
        app,
        &f.admin,
        project,
        "carry-seed",
        json!({
            "revision": 0,
            "reason": "首次排期",
            "changes": [
                new_stage(&stage1, "首批 · 需求与研发", "2027-03-08", "2027-04-15", &f.admin_id),
                new_stage(&stage2, "第二批 · 上线与试运行", "2027-04-16", "2027-04-20", &f.admin_id),
                include_scope(&stage1, &a, &f.admin_id),
                include_scope(&stage1, &b, &f.admin_id)
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{seeded}");

    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 1);
    let items = flat["items"].as_array().unwrap();
    let rec_a_id = record_plan(items, &a, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rec_b_id = record_plan(items, &b, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rec_b_title = record_plan(items, &b, Some(&s1id))["title"]
        .as_str()
        .unwrap()
        .to_string();
    let scope_b_id = active_scope(item_by_id(items, &s1id), &b)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let rec_b_node_ids: Vec<String> = items
        .iter()
        .filter(|item| item["parent_id"] == rec_b_id.as_str())
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect();

    let (status, sched_a) = plan_changes(
        app,
        &f.admin,
        project,
        "carry-sched-a",
        json!({"revision":1,"changes":[schedule(&rec_a_id, "2027-03-08")]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_a}");
    let (status, sched_b) = plan_changes(
        app,
        &f.admin,
        project,
        "carry-sched-b",
        json!({"revision":2,"changes":[schedule(&rec_b_id, "2027-03-10")]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_b}");

    let (status, baseline) = plan_baseline(
        app,
        &f.admin,
        project,
        "carry-baseline",
        json!({"revision":3,"reason":"首批计划确认"}),
    )
    .await;
    assert_eq!(status, 200, "{baseline}");
    assert_eq!(baseline["revision"], 4);
    assert_eq!(baseline["baseline_revision"], 4);
    assert_eq!(baseline["checks"]["ready"], true, "{baseline}");

    // Complete both A and B under S1: progress becomes 2/2.
    let approved_a =
        complete_iteration(app, &f.admin, project, &a, Some(&rec_a_id), "carry-a").await;
    assert_eq!(approved_a["instance_status"], "completed");
    let approved_b =
        complete_iteration(app, &f.admin, project, &b, Some(&rec_b_id), "carry-b").await;
    assert_eq!(approved_b["instance_status"], "completed");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let s1 = item_by_id(items, &s1id);
    assert_eq!(s1["progress"]["text"], "2/2");
    assert_eq!(s1["progress"]["completed"], 2);
    assert_eq!(s1["progress"]["total"], 2);
    assert_eq!(s1["done"], true);
    assert_eq!(record_plan(items, &a, Some(&s1id))["done"], true);
    assert_eq!(record_plan(items, &b, Some(&s1id))["done"], true);

    // Carry after baseline without a voucher fails.
    let (status, no_reason) = plan_changes(
        app,
        &f.admin,
        project,
        "carry-no-reason",
        json!({
            "revision": 4,
            "changes": [{"op":"carry_scope","scope_id":scope_b_id,"target_stage_id":stage2}]
        }),
    )
    .await;
    assert_eq!(status, 422, "{no_reason}");
    assert_eq!(no_reason["code"], "invalid_input");

    let carry_reason = "客户批准结转至第二批";
    let (status, no_voucher) = plan_changes(
        app,
        &f.admin,
        project,
        "carry-no-voucher",
        json!({
            "revision": 4,
            "reason": carry_reason,
            "changes": [{
                "op": "carry_scope",
                "scope_id": scope_b_id,
                "target_stage_id": stage2,
                "reason": carry_reason
            }]
        }),
    )
    .await;
    assert_eq!(status, 422, "{no_voucher}");
    assert_eq!(no_voucher["code"], "invalid_input");
    assert_eq!(plan_get(app, &f.admin, project, "").await["revision"], 4);

    let carry_voucher = "变更单 BC-2027-001";
    let (status, carried) = plan_changes(
        app,
        &f.admin,
        project,
        "carry-with-voucher",
        json!({
            "revision": 4,
            "reason": carry_reason,
            "changes": [{
                "op": "carry_scope",
                "scope_id": scope_b_id,
                "target_stage_id": stage2,
                "reason": carry_reason,
                "removal_voucher": carry_voucher
            }]
        }),
    )
    .await;
    assert_eq!(status, 200, "{carried}");
    assert_eq!(carried["revision"], 5);

    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 5);
    let items = flat["items"].as_array().unwrap();
    let s1 = item_by_id(items, &s1id);
    let s2 = item_by_id(items, &s2id);

    // S1 keeps only A active (1/1) and retains the inactive B scope for audit.
    assert_eq!(s1["progress"]["text"], "1/1");
    assert_eq!(s1["progress"]["completed"], 1);
    assert_eq!(s1["progress"]["total"], 1);
    assert_eq!(s1["done"], true);
    let s1_b_scopes = scopes_of(s1, &b);
    assert_eq!(s1_b_scopes.len(), 1);
    let old_scope = s1_b_scopes[0];
    assert_eq!(old_scope["id"], scope_b_id.as_str());
    assert_eq!(old_scope["active"], false);
    assert_eq!(old_scope["removal_reason"], carry_reason);
    assert_eq!(old_scope["removal_voucher"], carry_voucher);
    assert_eq!(old_scope["record_item_id"], rec_b_id.as_str());
    assert!(old_scope["removed_at"].is_string());
    assert_eq!(s1_b_scopes.len(), 1);
    let s1_active: Vec<&Value> = s1["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|scope| scope["active"] == true)
        .collect();
    assert_eq!(s1_active.len(), 1);
    assert_eq!(s1_active[0]["record_id"], a.as_str());

    // S2 now has B active (0/1) with a brand new unscheduled record plan.
    assert_eq!(s2["progress"]["text"], "0/1");
    assert_eq!(s2["progress"]["total"], 1);
    let s2_b_scope = active_scope(s2, &b);
    assert_eq!(s2_b_scope["record_revision"], 1);
    let new_rec_b_id = s2_b_scope["record_item_id"].as_str().unwrap().to_string();
    assert_ne!(
        new_rec_b_id, rec_b_id,
        "carry should create a new record plan id"
    );
    let new_rec_b = item_by_id(items, &new_rec_b_id);
    assert_eq!(new_rec_b["item_type"], "record");
    assert_eq!(new_rec_b["parent_id"], s2id.as_str());
    assert_eq!(new_rec_b["record_id"], b.as_str());
    assert_eq!(new_rec_b["record_revision"], 1);
    assert_eq!(new_rec_b["title"], rec_b_title.as_str());
    assert!(new_rec_b["planned_start"].is_null());
    assert!(new_rec_b["planned_end"].is_null());
    assert_eq!(new_rec_b["done"], false);
    assert_eq!(new_rec_b["state"], "unscheduled");
    assert!(new_rec_b["active_run"].is_null());
    assert!(new_rec_b["links"].as_array().unwrap().is_empty());

    // The old record plan and nodes are gone from flat items.
    assert!(has_item(items, &rec_b_id).is_none());
    for node_id in &rec_b_node_ids {
        assert!(
            has_item(items, node_id).is_none(),
            "old node {node_id} still listed"
        );
    }

    // Original baseline still shows B under S1 with its scope active.
    let revisions = get(app, &f.admin, &format!("projects/{project}/plan/revisions")).await;
    assert_eq!(revisions["revision"], 5);
    assert_eq!(revisions["baseline_revision"], 4);
    let baseline_rev = revision_at(&revisions, 4);
    assert_eq!(baseline_rev["kind"], "baseline");
    let baseline_snapshot = &baseline_rev["snapshot"];
    let baseline_item_b = baseline_snapshot["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == rec_b_id.as_str())
        .expect("baseline snapshot should keep B under S1");
    assert_eq!(baseline_item_b["parent_id"], s1id.as_str());
    assert_eq!(baseline_item_b["record_id"], b.as_str());
    let baseline_scope_b = baseline_snapshot["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|scope| scope["id"] == scope_b_id.as_str())
        .expect("baseline snapshot should keep the original B scope");
    assert_eq!(baseline_scope_b["stage_item_id"], s1id.as_str());
    assert!(baseline_scope_b["removed_at"].is_null());
    assert!(
        baseline_snapshot["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != new_rec_b_id.as_str())
    );

    // Carry diff: old item removed, new item added, old scope changed and new
    // scope added.
    let carry_rev = revision_at(&revisions, 5);
    let carry_diff = &carry_rev["diff"];
    assert!(
        carry_diff["removed_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == rec_b_id.as_str()),
        "{carry_diff}"
    );
    for node_id in &rec_b_node_ids {
        assert!(
            carry_diff["removed_items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["id"] == node_id.as_str()),
            "{carry_diff}"
        );
    }
    assert!(
        carry_diff["added_items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == new_rec_b_id.as_str()),
        "{carry_diff}"
    );
    assert!(
        carry_diff["changed_scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope["id"] == scope_b_id.as_str()),
        "{carry_diff}"
    );
    assert!(
        carry_diff["added_scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope["id"] == s2_b_scope["id"].as_str().unwrap()),
        "{carry_diff}"
    );

    // Adding a new record C to S2 must not alter S1's progress or its scopes.
    let s1_scopes_before = s1["scopes"].clone();
    let s1_progress_before = s1["progress"].clone();
    let c = create_record(
        app,
        &f.admin,
        project,
        "requirements",
        "需求 C · 新增报表",
        requirement_data(&batch, 1),
    )
    .await;
    let (status, added_c) = plan_changes(
        app,
        &f.admin,
        project,
        "carry-add-c",
        json!({
            "revision": 5,
            "reason": "新增需求 C 至第二批",
            "changes": [include_scope(&stage2, &c, &f.admin_id)]
        }),
    )
    .await;
    assert_eq!(status, 200, "{added_c}");
    assert_eq!(added_c["revision"], 6);

    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 6);
    let items = flat["items"].as_array().unwrap();
    let s1_after = item_by_id(items, &s1id);
    assert_eq!(s1_after["progress"], s1_progress_before);
    assert_eq!(s1_after["progress"]["text"], "1/1");
    assert_eq!(s1_after["scopes"], s1_scopes_before);
    let s2_after = item_by_id(items, &s2id);
    assert_eq!(s2_after["progress"]["text"], "0/2");
    assert_eq!(s2_after["progress"]["total"], 2);
    let s2_active: Vec<&Value> = s2_after["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|scope| scope["active"] == true)
        .collect();
    assert_eq!(s2_active.len(), 2);
    let c_item = record_plan(items, &c, Some(&s2id));
    assert_eq!(c_item["done"], false);
    assert!(c_item["active_run"].is_null());
    // The record added to S2 did not add any direct child under S1: only A's
    // record plan remains active there.
    assert_eq!(
        items
            .iter()
            .filter(|item| item["parent_id"] == s1id.as_str())
            .count(),
        1
    );
}

// ---------------------------------------------------------------------------
// 2b. Re-including a newer record revision replaces the active scope and
//     resets progress from a completed old version.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn include_scope_new_record_revision_replaces_active_scope_and_resets_progress() {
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

    let stage1 = Uuid::new_v4();
    let s1id = stage1.to_string();
    let (status, seeded) = plan_changes(
        app,
        &f.admin,
        project,
        "reincl-seed",
        json!({
            "revision": 0,
            "reason": "首次排期",
            "changes": [
                new_stage(&stage1, "首批 · 需求与研发", "2027-03-08", "2027-04-15", &f.admin_id),
                include_scope(&stage1, &a, &f.admin_id)
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{seeded}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a_id = record_plan(items, &a, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let old_scope_id = active_scope(item_by_id(items, &s1id), &a)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, sched_a) = plan_changes(
        app,
        &f.admin,
        project,
        "reincl-sched-a",
        json!({"revision":1,"changes":[schedule(&rec_a_id, "2027-03-08")]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_a}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let old_node_ids: Vec<String> = items
        .iter()
        .filter(|item| item["parent_id"] == rec_a_id.as_str())
        .map(|item| item["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(old_node_ids.len(), 2);

    let (status, baseline) = plan_baseline(
        app,
        &f.admin,
        project,
        "reincl-baseline",
        json!({"revision":2,"reason":"首批计划确认"}),
    )
    .await;
    assert_eq!(status, 200, "{baseline}");
    assert_eq!(baseline["revision"], 3);
    assert_eq!(baseline["baseline_revision"], 3);
    assert_eq!(baseline["checks"]["ready"], true, "{baseline}");

    // Complete the old record revision so it counts as done.
    let approved =
        complete_iteration(app, &f.admin, project, &a, Some(&rec_a_id), "reincl-a").await;
    assert_eq!(approved["instance_status"], "completed");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let s1 = item_by_id(items, &s1id);
    assert_eq!(s1["progress"]["text"], "1/1");
    assert_eq!(s1["progress"]["completed"], 1);
    let rec_a = item_by_id(items, &rec_a_id);
    assert_eq!(rec_a["done"], true);
    let old_run_instance = rec_a["active_run"]["instance_id"]
        .as_str()
        .unwrap()
        .to_string();

    let deliveries_path = format!("projects/{project}/deliveries");
    let overview = get(app, &f.admin, &deliveries_path).await;
    let batch_view = &overview["deliveries"][0];
    assert_eq!(batch_view["ready"], true, "{overview}");
    assert_eq!(batch_view["items"][0]["instance_id"], old_run_instance);
    let acceptance_path = format!("{deliveries_path}/{stage1}/acceptances");
    let signoff = json!({"voucher":"确认单 A01","version_key":batch_view["version_key"]});
    call(
        app,
        &f.editor,
        "POST",
        &acceptance_path,
        signoff.clone(),
        403,
    )
    .await;
    call(
        app,
        &f.admin,
        "POST",
        &acceptance_path,
        signoff.clone(),
        200,
    )
    .await;
    call(
        app,
        &f.admin,
        "POST",
        &acceptance_path,
        signoff.clone(),
        409,
    )
    .await;
    let costs = format!("projects/{project}/costs/batches");
    let (_, cost) = call(
        app,
        &f.admin,
        "POST",
        &costs,
        json!({"name":"首批核算","stage_item_id":stage1}),
        200,
    )
    .await;
    let sync_path = format!("{costs}/{}/sync", cost["id"].as_str().unwrap());
    let (_, synced) = call(app, &f.admin, "POST", &sync_path, json!({}), 200).await;
    assert_eq!(synced["units"][0]["state"], "completed", "{synced}");
    assert_eq!(synced["units"][0]["instance_id"], old_run_instance);

    // Advance the record, then re-include the same record in the same stage at
    // the newer revision.
    let rev_before_patch = record_revision(app, &f.admin, project, &a).await;
    let (_, _) = call(
        app,
        &f.admin,
        "PATCH",
        &format!("projects/{project}/records/{a}"),
        json!({"expected_revision": rev_before_patch, "title":"需求 A · 月报汇总（变更后）"}),
        200,
    )
    .await;
    let new_revision = record_revision(app, &f.admin, project, &a).await;
    assert!(new_revision > rev_before_patch);
    assert!(new_revision > 1);
    assert_eq!(
        plan_get(app, &f.admin, project, "").await["revision"],
        3,
        "record PATCH must not change the plan revision"
    );

    // A newer draft does not rename the previously confirmed deliverable.
    let still_confirmed = get(app, &f.admin, &deliveries_path).await;
    assert_eq!(
        still_confirmed["deliveries"][0]["items"][0]["title"],
        "需求 A · 月报汇总"
    );
    assert_eq!(
        still_confirmed["history"][0]["snapshot"][0]["title"],
        "需求 A · 月报汇总"
    );
    let (status, reincluded) = plan_changes(
        app,
        &f.admin,
        project,
        "reincl-new-version",
        json!({
            "revision": 3,
            "reason": "需求变更后重新纳入新版本",
            "changes": [{
                "op": "include_scope",
                "scope": {
                    "stage_item_id": stage1,
                    "record_id": a,
                    "record_revision": new_revision,
                    "flow_key": "development",
                    "range_key": "requirement_iteration",
                    "required": true,
                    "owner_membership_id": f.admin_id,
                    "included_voucher": "变更单 CHG-2027-002"
                }
            }]
        }),
    )
    .await;
    assert_eq!(status, 200, "{reincluded}");
    assert_eq!(reincluded["revision"], 4);

    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 4);
    let items = flat["items"].as_array().unwrap();
    let s1 = item_by_id(items, &s1id);

    // Only one active scope; the old one is retained inactive for audit.
    let a_scopes = scopes_of(s1, &a);
    assert_eq!(
        a_scopes.len(),
        2,
        "old scope should be kept inactive: {a_scopes:?}"
    );
    let active: Vec<&&Value> = a_scopes
        .iter()
        .filter(|scope| scope["active"] == true)
        .collect();
    assert_eq!(active.len(), 1);
    let active = active[0];
    let inactive: Vec<&&Value> = a_scopes
        .iter()
        .filter(|scope| scope["active"] == false)
        .collect();
    assert_eq!(inactive.len(), 1);
    let inactive = inactive[0];
    assert_eq!(inactive["id"], old_scope_id.as_str());
    assert_eq!(inactive["record_revision"], 1);
    assert!(inactive["removed_at"].is_string());
    assert!(
        inactive["removal_reason"]
            .as_str()
            .unwrap()
            .contains(&format!("重新纳入记录版本 v{new_revision}")),
        "{inactive}"
    );
    assert_eq!(inactive["removal_voucher"], "变更单 CHG-2027-002");
    assert_eq!(inactive["record_item_id"], rec_a_id.as_str());

    assert_eq!(active["record_revision"], new_revision);
    assert_eq!(active["record_item_id"], rec_a_id.as_str());
    assert_ne!(active["id"], old_scope_id.as_str());
    assert!(active["removed_at"].is_null());

    // The same record plan item now points at the newer revision; the old
    // completed run no longer counts and progress resets to 0/1.
    let rec_a = item_by_id(items, &rec_a_id);
    assert_eq!(rec_a["record_revision"], new_revision);
    assert_eq!(rec_a["done"], false);
    assert!(rec_a["active_run"].is_null());
    assert!(
        rec_a["links"]
            .as_array()
            .unwrap()
            .iter()
            .all(|link| link["active"] == false),
        "old run link must be inactive after the version advance: {rec_a}"
    );
    assert_eq!(
        rec_a["links"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|link| link["instance_id"] == old_run_instance.as_str())
            .count(),
        1
    );
    assert_eq!(s1["progress"]["text"], "0/1");
    assert_eq!(s1["progress"]["completed"], 0);
    assert_eq!(s1["progress"]["total"], 1);
    let fresh = get(app, &f.admin, &deliveries_path).await;
    assert_eq!(fresh["deliveries"][0]["ready"], false);
    assert_eq!(
        fresh["history"][0]["snapshot"][0]["instance_id"],
        old_run_instance
    );
    call(app, &f.admin, "POST", &acceptance_path, signoff, 409).await;
    let (_, synced) = call(app, &f.admin, "POST", &sync_path, json!({}), 200).await;
    assert_eq!(synced["units"][0]["state"], "terminated", "{synced}");
    // Node children carry the new record revision too.
    for node_id in &old_node_ids {
        let node = item_by_id(items, node_id);
        assert_eq!(node["record_revision"], new_revision, "{node}");
    }

    // Baseline retains the old version; the change diff shows replacement.
    let revisions = get(app, &f.admin, &format!("projects/{project}/plan/revisions")).await;
    assert_eq!(revisions["revision"], 4);
    assert_eq!(revisions["baseline_revision"], 3);
    let baseline_snapshot = &revision_at(&revisions, 3)["snapshot"];
    let baseline_scope = baseline_snapshot["scopes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|scope| scope["id"] == old_scope_id.as_str())
        .expect("baseline snapshot should show the old scope");
    assert_eq!(baseline_scope["record_revision"], 1);
    assert!(baseline_scope["removed_at"].is_null());
    let baseline_item = baseline_snapshot["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == rec_a_id.as_str())
        .expect("baseline snapshot should show the old record plan");
    assert_eq!(baseline_item["record_revision"], 1);

    let change_diff = &revision_at(&revisions, 4)["diff"];
    let changed_item = change_diff["changed_items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == rec_a_id.as_str())
        .expect("record item should be in changed_items");
    assert_eq!(changed_item["changes"]["record_revision"]["before"], 1);
    assert_eq!(
        changed_item["changes"]["record_revision"]["after"],
        new_revision
    );
    assert!(
        change_diff["added_scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope["id"] == active["id"].as_str().unwrap()),
        "{change_diff}"
    );
    assert!(
        change_diff["changed_scopes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|scope| scope["id"] == old_scope_id.as_str()),
        "{change_diff}"
    );
}

// ---------------------------------------------------------------------------
// 3. Template upgrade invalidates a renamed node and blocks a normal baseline.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn template_upgrade_keeps_old_node_and_blocks_baseline_until_relinked() {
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

    let stage1 = Uuid::new_v4();
    let s1id = stage1.to_string();
    let (status, seeded) = plan_changes(
        app,
        &f.admin,
        project,
        "upgrade-seed",
        json!({
            "revision": 0,
            "reason": "首次排期",
            "changes": [
                new_stage(&stage1, "首批 · 需求与研发", "2027-03-08", "2027-04-15", &f.admin_id),
                include_scope(&stage1, &a, &f.admin_id)
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{seeded}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a_id = record_plan(items, &a, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Plan A with the requirement_iteration range (draft + approve nodes).
    let (status, sched_a) = plan_changes(
        app,
        &f.admin,
        project,
        "upgrade-sched-a",
        json!({"revision":1,"changes":[schedule(&rec_a_id, "2027-03-08")]}),
    )
    .await;
    assert_eq!(status, 200, "{sched_a}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["template_version"], 1);
    assert_eq!(flat["current_template_version"], 1);
    assert_eq!(flat["template_upgraded"], false);
    let items = flat["items"].as_array().unwrap();
    let old_draft = node_item(items, &a, "requirement_draft");
    let old_approve = node_item(items, &a, "requirement_approve");
    let old_draft_id = old_draft["id"].as_str().unwrap().to_string();
    let old_approve_id = old_approve["id"].as_str().unwrap().to_string();
    let old_approve_title = old_approve["title"].as_str().unwrap().to_string();
    assert_eq!(old_approve_title, "需求评审");
    assert_eq!(old_approve["flow_key"], "development");
    assert_eq!(old_approve["range_key"], "requirement_iteration");
    assert_eq!(old_approve["done"], false);

    // Publish version 2 where the used approval node is renamed everywhere.
    let mut draft =
        get(app, &f.admin, &format!("templates/{}", f.template_id)).await["draft"].clone();
    rename_flow_node(
        &mut draft,
        "requirement_approve",
        "requirement_approve_v2",
        "需求评审（新版）",
    );
    call(
        app,
        &f.admin,
        "PUT",
        &format!("templates/{}/draft", f.template_id),
        json!({"draft":draft}),
        200,
    )
    .await;
    call(
        app,
        &f.admin,
        "POST",
        &format!("templates/{}/publish", f.template_id),
        Value::Null,
        200,
    )
    .await;

    // Upgrade preview shows no blockers and the upgrade applies.
    let preview = get(app, &f.admin, &format!("projects/{project}/upgrade")).await;
    assert_eq!(preview["available"], true, "{preview}");
    assert_eq!(preview["target_version"], 2);
    assert_eq!(preview["current_version"], 1);
    assert!(
        preview["blockers"].as_array().unwrap().is_empty(),
        "flow-only template change should not block project upgrade: {preview}"
    );
    let (_, upgraded) = call(
        app,
        &f.admin,
        "POST",
        &format!("projects/{project}/upgrade"),
        json!({"version":2}),
        200,
    )
    .await;
    assert!(upgraded.is_object());

    // The plan flags the upgraded template and keeps the old item/title, but
    // the renamed node now needs relinking.
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["template_version"], 1);
    assert_eq!(flat["current_template_version"], 2);
    assert_eq!(flat["template_upgraded"], true, "{flat}");
    assert_eq!(flat["revision"], 2);
    let items = flat["items"].as_array().unwrap();
    let upgraded_approve = item_by_id(items, &old_approve_id);
    assert_eq!(upgraded_approve["item_type"], "node");
    assert_eq!(upgraded_approve["node_key"], "requirement_approve");
    assert_eq!(upgraded_approve["title"], old_approve_title.as_str());
    assert_eq!(upgraded_approve["flow_key"], "development");
    assert_eq!(upgraded_approve["range_key"], "requirement_iteration");
    assert_eq!(upgraded_approve["has_blocker"], true, "{upgraded_approve}");
    assert!(
        upgraded_approve["risk_kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind == "needs_relink"),
        "{upgraded_approve}"
    );
    let relink_risk = upgraded_approve["risks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|risk| risk["kind"] == "needs_relink")
        .expect("needs_relink risk on the old node");
    assert_eq!(relink_risk["severity"], "blocker");
    assert!(
        relink_risk["message"]
            .as_str()
            .unwrap()
            .contains("重新关联"),
        "{relink_risk}"
    );

    // Unchanged nodes and the record plan remain mapped.
    let upgraded_draft = item_by_id(items, &old_draft_id);
    assert_eq!(upgraded_draft["node_key"], "requirement_draft");
    assert_eq!(upgraded_draft["title"], "编写需求");
    assert!(
        !upgraded_draft["risk_kinds"]
            .as_array()
            .unwrap()
            .iter()
            .any(|kind| kind == "needs_relink")
    );
    let rec_a = item_by_id(items, &rec_a_id);
    // risk_kinds aggregates child risks, so the record item inherits the
    // needs_relink blocker from its renamed child node. The record plan itself
    // still maps to the unchanged flow/range and owns no needs_relink risk.
    assert!(
        !rec_a["risks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|risk| risk["kind"] == "needs_relink"),
        "{rec_a}"
    );
    // The plan exposes the new template node, old key is gone.
    let template_nodes = flat["template"]["flows"][0]["nodes"].as_array().unwrap();
    assert!(
        template_nodes
            .iter()
            .any(|node| node["key"] == "requirement_approve_v2")
    );
    assert!(
        template_nodes
            .iter()
            .all(|node| node["key"] != "requirement_approve")
    );
    assert_eq!(flat["template"]["current_version"], 2);

    // A plain baseline is rejected with plan_incomplete because of needs_relink.
    let (status, rejected) = plan_baseline(
        app,
        &f.admin,
        project,
        "upgrade-baseline",
        json!({"revision":2,"reason":"升级后重新确认"}),
    )
    .await;
    assert_eq!(status, 409, "{rejected}");
    assert_eq!(rejected["code"], "plan_incomplete");
    assert_eq!(rejected["checks"]["ready"], false);
    assert_eq!(rejected["revision"], 2);
    let blockers = rejected["checks"]["blockers"].as_array().unwrap();
    let relink_blocker = blockers
        .iter()
        .find(|risk| risk["kind"] == "needs_relink")
        .expect("needs_relink blocker in baseline checks");
    assert_eq!(relink_blocker["severity"], "blocker");
    assert_eq!(relink_blocker["item_id"], old_approve_id.as_str());
    assert_eq!(
        plan_get(app, &f.admin, project, "").await["baseline_revision"],
        Value::Null
    );

    // Forcing the baseline records the known blocker instead of hiding it.
    let (status, forced) = plan_baseline(
        app,
        &f.admin,
        project,
        "upgrade-baseline-force",
        json!({"revision":2,"reason":"确认升级后待重新关联项","force":true}),
    )
    .await;
    assert_eq!(status, 200, "{forced}");
    assert_eq!(forced["revision"], 3);
    assert_eq!(forced["baseline_revision"], 3);
    assert_eq!(forced["checks"]["ready"], false);
    assert!(
        forced["checks"]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|risk| risk["kind"] == "needs_relink")
    );
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["baseline_revision"], 3);
    assert_eq!(flat["template_upgraded"], false);
    // Old item/title is still retained after the forced baseline.
    let items = flat["items"].as_array().unwrap();
    let upgraded_approve = item_by_id(items, &old_approve_id);
    assert_eq!(upgraded_approve["title"], old_approve_title.as_str());
    assert_eq!(upgraded_approve["has_blocker"], true);
}

// ---------------------------------------------------------------------------
// 4. Ambiguous auto-binding, explicit binding and stale plan item revision.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn auto_binding_ambiguity_explicit_binding_and_stale_revision() {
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
        "需求 A · 双计划项",
        requirement_data(&batch, 1),
    )
    .await;

    let item1 = Uuid::new_v4();
    let item2 = Uuid::new_v4();
    let item1_id = item1.to_string();
    let item2_id = item2.to_string();
    let (status, seeded) = plan_changes(
        app,
        &f.admin,
        project,
        "amb-seed",
        json!({
            "revision": 0,
            "reason": "同一需求建立两条计划",
            "changes": [
                {"op":"upsert_item","item":{
                    "id": item1,
                    "item_type": "record",
                    "title": "需求 A · 计划一",
                    "record_id": a,
                    "record_revision": 1,
                    "flow_key": "development",
                    "range_key": "requirement_iteration",
                    "owner_membership_id": f.admin_id,
                    "planned_start": "2027-03-08",
                    "planned_end": "2027-03-09"
                }},
                {"op":"upsert_item","item":{
                    "id": item2,
                    "item_type": "record",
                    "title": "需求 A · 计划二",
                    "record_id": a,
                    "record_revision": 1,
                    "flow_key": "development",
                    "range_key": "requirement_iteration",
                    "owner_membership_id": f.admin_id,
                    "planned_start": "2027-03-11",
                    "planned_end": "2027-03-12"
                }}
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{seeded}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 1);
    let items = flat["items"].as_array().unwrap();
    let root_records: Vec<&Value> = items
        .iter()
        .filter(|item| {
            item["item_type"] == "record"
                && item["record_id"] == a.as_str()
                && item["parent_id"].is_null()
        })
        .collect();
    assert_eq!(root_records.len(), 2, "{items:?}");
    for id in [&item1_id, &item2_id] {
        let item = item_by_id(items, id);
        assert_eq!(item["flow_key"], "development");
        assert_eq!(item["range_key"], "requirement_iteration");
        assert_eq!(item["record_revision"], 1);
        assert!(item["active_run"].is_null());
        assert!(item["links"].as_array().unwrap().is_empty());
    }

    // Starting the flow without plan_item_id must not guess between the two
    // identical candidates: neither item gets a run link.
    let started_ambiguous = start_flow(
        app,
        &f.admin,
        project,
        "manual_requirement_iteration",
        &a,
        None,
        "amb-start-1",
        200,
    )
    .await;
    let instance1 = started_ambiguous["instance_id"]
        .as_str()
        .unwrap()
        .to_string();
    let links_for_instance1: i64 =
        sqlx::query_scalar("SELECT count(*) FROM plan_run_links WHERE instance_id=$1")
            .bind(Uuid::parse_str(&instance1).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(
        links_for_instance1, 0,
        "ambiguous start must not auto-bind either candidate"
    );
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    for id in [&item1_id, &item2_id] {
        let item = item_by_id(items, id);
        assert!(item["active_run"].is_null(), "{item}");
        assert!(item["links"].as_array().unwrap().is_empty(), "{item}");
    }

    // An explicit plan_item_id binds only the selected item; the other one
    // remains unbound even though the first instance still has no link.
    let started_explicit = start_flow(
        app,
        &f.admin,
        project,
        "manual_requirement_iteration",
        &a,
        Some(&item1_id),
        "amb-start-2",
        200,
    )
    .await;
    let instance2 = started_explicit["instance_id"]
        .as_str()
        .unwrap()
        .to_string();
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let bound = item_by_id(items, &item1_id);
    assert_eq!(bound["active_run"]["instance_id"], instance2.as_str());
    assert_eq!(bound["active_run"]["link_kind"], "manual");
    assert_eq!(bound["active_run"]["input_revision"], 1);
    let bound_links = bound["links"].as_array().unwrap();
    assert_eq!(bound_links.len(), 1);
    assert_eq!(bound_links[0]["instance_id"], instance2.as_str());
    assert_eq!(bound_links[0]["active"], true);
    // Only the explicitly selected item is bound; the ambiguous instance is
    // still not linked to anything.
    let unbound = item_by_id(items, &item2_id);
    assert!(unbound["active_run"].is_null(), "{unbound}");
    assert!(unbound["links"].as_array().unwrap().is_empty(), "{unbound}");
    let links_for_ambiguous: i64 =
        sqlx::query_scalar("SELECT count(*) FROM plan_run_links WHERE instance_id=$1")
            .bind(Uuid::parse_str(&instance1).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(links_for_ambiguous, 0);

    // Editing the record advances its revision. Starting with an explicit plan
    // item still pinned to the old revision must fail 409 and create nothing.
    let rev_before = record_revision(app, &f.admin, project, &a).await;
    assert_eq!(rev_before, 1);
    let (_, _) = call(
        app,
        &f.admin,
        "PATCH",
        &format!("projects/{project}/records/{a}"),
        json!({"expected_revision": rev_before, "title":"需求 A · 双计划项（补充说明）"}),
        200,
    )
    .await;
    let rev_after = record_revision(app, &f.admin, project, &a).await;
    assert!(rev_after > rev_before);
    let instances_before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow_instances WHERE project_id=$1")
            .bind(Uuid::parse_str(project).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let tasks_before: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let stale = start_flow(
        app,
        &f.admin,
        project,
        "manual_requirement_iteration",
        &a,
        Some(&item2_id),
        "amb-start-stale",
        409,
    )
    .await;
    assert_eq!(stale["code"], "plan_version_conflict", "{stale}");
    assert_eq!(stale["expected_revision"], 1);
    assert_eq!(stale["current_revision"], rev_after);
    let instances_after: i64 =
        sqlx::query_scalar("SELECT count(*) FROM flow_instances WHERE project_id=$1")
            .bind(Uuid::parse_str(project).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(
        instances_before, instances_after,
        "stale plan item start must roll back the flow instance"
    );
    let tasks_after: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1")
        .bind(Uuid::parse_str(project).unwrap())
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(
        tasks_before, tasks_after,
        "stale start must not leave tasks behind"
    );
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let unbound = item_by_id(items, &item2_id);
    assert!(unbound["active_run"].is_null(), "{unbound}");
    assert!(unbound["links"].as_array().unwrap().is_empty(), "{unbound}");
}

// ---------------------------------------------------------------------------
// 5. bind_run validation, unbind history, and replacement of an active link.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn bind_run_rejections_unbind_history_and_run_replacement() {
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
        "需求 A · 运行绑定",
        requirement_data(&batch, 1),
    )
    .await;
    let b = create_record(
        app,
        &f.admin,
        project,
        "requirements",
        "需求 B · 运行绑定",
        requirement_data(&batch, 1),
    )
    .await;

    let stage1 = Uuid::new_v4();
    let s1id = stage1.to_string();
    let (status, seeded) = plan_changes(
        app,
        &f.admin,
        project,
        "bind-seed",
        json!({
            "revision": 0,
            "reason": "首次排期",
            "changes": [
                new_stage(&stage1, "首批 · 需求与研发", "2027-03-08", "2027-04-15", &f.admin_id),
                include_scope(&stage1, &a, &f.admin_id),
                include_scope(&stage1, &b, &f.admin_id)
            ]
        }),
    )
    .await;
    assert_eq!(status, 200, "{seeded}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a_id = record_plan(items, &a, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _rec_b_id = record_plan(items, &b, Some(&s1id))["id"]
        .as_str()
        .unwrap()
        .to_string();

    // First explicit run: link1 becomes the active manual link.
    let started1 = start_flow(
        app,
        &f.admin,
        project,
        "manual_requirement_iteration",
        &a,
        Some(&rec_a_id),
        "bind-run-1",
        200,
    )
    .await;
    let instance1 = started1["instance_id"].as_str().unwrap().to_string();
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a = item_by_id(items, &rec_a_id);
    assert_eq!(rec_a["active_run"]["instance_id"], instance1.as_str());
    assert_eq!(rec_a["active_run"]["link_kind"], "manual");
    let link1_id = rec_a["active_run"]["id"].as_str().unwrap().to_string();

    // Second explicit run replaces the active link: old link stays in history
    // but is inactive and is referenced by replaces_link_id.
    let started2 = start_flow(
        app,
        &f.admin,
        project,
        "manual_requirement_iteration",
        &a,
        Some(&rec_a_id),
        "bind-run-2",
        200,
    )
    .await;
    let instance2 = started2["instance_id"].as_str().unwrap().to_string();
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a = item_by_id(items, &rec_a_id);
    let links = rec_a["links"].as_array().unwrap();
    assert_eq!(links.len(), 2, "{rec_a}");
    let old_link = links
        .iter()
        .find(|link| link["id"] == link1_id.as_str())
        .expect("old link should be preserved");
    assert_eq!(old_link["active"], false);
    assert_eq!(old_link["instance_id"], instance1.as_str());
    let new_link = links
        .iter()
        .find(|link| link["active"] == true)
        .expect("new active link");
    assert_eq!(new_link["instance_id"], instance2.as_str());
    assert_eq!(new_link["link_kind"], "manual");
    assert_eq!(new_link["replaces_link_id"], link1_id.as_str());
    assert_eq!(rec_a["active_run"]["id"], new_link["id"]);
    assert_eq!(rec_a["active_run"]["instance_id"], instance2.as_str());
    let link2_id = new_link["id"].as_str().unwrap().to_string();

    // Unbinding by link id turns the active link into history without deleting it.
    let (status, unbound) = plan_changes(
        app,
        &f.admin,
        project,
        "bind-unbind",
        json!({
            "revision": 1,
            "changes": [{"op":"unbind_run","link_id": link2_id}]
        }),
    )
    .await;
    assert_eq!(status, 200, "{unbound}");
    assert_eq!(unbound["revision"], 2);
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    let items = flat["items"].as_array().unwrap();
    let rec_a = item_by_id(items, &rec_a_id);
    assert!(rec_a["active_run"].is_null(), "{rec_a}");
    let links = rec_a["links"].as_array().unwrap();
    assert_eq!(links.len(), 2);
    assert!(
        links.iter().all(|link| link["active"] == false),
        "both links should be inactive after unbind: {rec_a}"
    );
    assert!(links.iter().any(|link| link["id"] == link1_id.as_str()));
    assert!(links.iter().any(|link| link["id"] == link2_id.as_str()));
    assert_eq!(
        links.iter().filter(|link| link["active"] == true).count(),
        0
    );

    // A flow of a different range cannot be bound to the requirement_iteration item.
    let started_review = start_flow(
        app,
        &f.admin,
        project,
        "manual_requirement_review",
        &a,
        None,
        "bind-run-review",
        200,
    )
    .await;
    let instance_review = started_review["instance_id"].as_str().unwrap().to_string();
    assert_eq!(started_review["range_key"], "requirement_review");
    let (status, mismatch) = plan_changes(
        app,
        &f.admin,
        project,
        "bind-range-mismatch",
        json!({
            "revision": 2,
            "changes": [{"op":"bind_run","item_id":rec_a_id,"instance_id":instance_review}]
        }),
    )
    .await;
    assert_eq!(status, 422, "{mismatch}");
    assert_eq!(mismatch["code"], "range_mismatch", "{mismatch}");
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 2, "failed bind must not advance revision");
    let items = flat["items"].as_array().unwrap();
    let rec_a = item_by_id(items, &rec_a_id);
    assert!(rec_a["active_run"].is_null());
    assert_eq!(
        rec_a["links"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|link| link["active"] == true)
            .count(),
        0
    );

    // Advance the record: an instance started at the new revision cannot be
    // bound to a plan item still pinned to the old revision.
    let rev_before = record_revision(app, &f.admin, project, &a).await;
    let (_, _) = call(
        app,
        &f.admin,
        "PATCH",
        &format!("projects/{project}/records/{a}"),
        json!({"expected_revision": rev_before, "title":"需求 A · 运行绑定（变更）"}),
        200,
    )
    .await;
    let rev_after = record_revision(app, &f.admin, project, &a).await;
    assert!(rev_after > rev_before);
    let started_new_rev = start_flow(
        app,
        &f.admin,
        project,
        "manual_requirement_iteration",
        &a,
        None,
        "bind-run-new-rev",
        200,
    )
    .await;
    let instance_new_rev = started_new_rev["instance_id"].as_str().unwrap().to_string();
    let (status, version_conflict) = plan_changes(
        app,
        &f.admin,
        project,
        "bind-version-mismatch",
        json!({
            "revision": 2,
            "changes": [{"op":"bind_run","item_id":rec_a_id,"instance_id":instance_new_rev}]
        }),
    )
    .await;
    assert_eq!(status, 409, "{version_conflict}");
    assert_eq!(
        version_conflict["code"], "run_version_conflict",
        "{version_conflict}"
    );
    assert_eq!(version_conflict["expected_revision"], 1);
    assert_eq!(version_conflict["input_revision"], rev_after);
    let flat = plan_get(app, &f.admin, project, "?flat=true").await;
    assert_eq!(flat["revision"], 2, "failed bind must not advance revision");
    let items = flat["items"].as_array().unwrap();
    let rec_a = item_by_id(items, &rec_a_id);
    assert!(rec_a["active_run"].is_null());
    assert_eq!(rec_a["links"].as_array().unwrap().len(), 2);
    assert!(
        rec_a["links"]
            .as_array()
            .unwrap()
            .iter()
            .all(|link| link["active"] == false)
    );
    // The unrelated unbound instance from the ambiguous start has no link either.
    let count_links: i64 =
        sqlx::query_scalar("SELECT count(*) FROM plan_run_links WHERE project_id=$1")
            .bind(Uuid::parse_str(project).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(count_links, 2, "only the two historical links should exist");
}
