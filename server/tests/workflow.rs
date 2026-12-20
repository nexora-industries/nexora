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
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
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

async fn revision(app: &Router, cookie: &str, project: &str, record: &str) -> i32 {
    let row = get(app, cookie, &format!("projects/{project}/records/{record}")).await;
    row["revision"].as_i64().unwrap() as i32
}

#[tokio::test]
async fn manual_flow_claim_return_approve_and_idempotency() {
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
    let code = format!("w{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"流程测试租户","administrator":{"name":"流程管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    // Updating a flow's triggers replaces only that flow's rules.
    let template_detail = get(&app, &admin, &format!("templates/{template_id}")).await;
    let triggers = template_detail["draft"]["triggers"].clone();
    assert_eq!(triggers.as_array().unwrap().len(), 3);
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft/flows/prepare_materials/triggers"),
        json!({"triggers":triggers}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"流程项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let flows = get(&app, &admin, &format!("projects/{project_id}/flows")).await;
    let prepare = flows
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["key"] == "prepare_materials")
        .unwrap();
    assert_eq!(
        prepare["manual_trigger_keys"],
        json!(["manual_prepare_materials"])
    );
    assert_eq!(prepare["input_view"], "activity");

    let (_, activity) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"年终活动","data":{"prepare_materials":false}}),
        200,
    )
    .await;
    let activity_id = activity["record_id"].as_str().unwrap().to_string();

    // Start the manual flow with the activity input record.
    let (_, started) = call_h(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"record_ids":[activity_id]}),
        &[("Idempotency-Key", "start-1")],
        200,
    )
    .await;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    assert_eq!(started["current_node"], "draft_list");
    let draft_task = started["task_ids"][0].as_str().unwrap().to_string();

    let inbox = get(&app, &admin, "inbox").await;
    let entry = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["task"]["id"] == draft_task.as_str())
        .unwrap();
    assert_eq!(entry["task"]["flow_key"], "prepare_materials");
    assert_eq!(entry["task"]["node_key"], "draft_list");
    assert!(
        entry["task"]["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("submit"))
    );
    let dashboard = get(&app, &admin, "dashboard").await;
    assert!(dashboard["pending_count"].as_u64().unwrap() >= 1);
    assert!(
        dashboard["recent_projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "流程项目")
    );

    // The draft node may create and update materials, but only view the activity.
    let (_, material) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"展台","data":{"quantity":2,"activity":activity_id}}),
        200,
    )
    .await;
    let material_id = material["record_id"].as_str().unwrap().to_string();
    let material_detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_id}/detail"),
    )
    .await;
    assert!(
        material_detail["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["node_key"] == "draft_list"
                && task["allowed_actions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("submit")))
    );
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{activity_id}"),
        json!({"expected_revision":1,"title":"流程中修改活动"}),
        403,
    )
    .await;
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{material_id}"),
        json!({"expected_revision":1,"title":"展台物料","data":{"quantity":3}}),
        200,
    )
    .await;
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    let material_row = instance["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["record_id"] == material_id.as_str())
        .unwrap();
    assert_eq!(material_row["kind"], "output");
    assert_eq!(material_row["node_key"], "draft_list");

    // Submit the draft task with an idempotency key.
    let material_rev = revision(&app, &admin, &project_id, &material_id).await;
    let submit_body = json!({
        "action":"submit",
        "expected_task_version":1,
        "record_id":material_id,
        "expected_record_revision":material_rev
    });
    let (_, submitted) = call_h(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        submit_body.clone(),
        &[("Idempotency-Key", "draft-submit-1")],
        200,
    )
    .await;
    assert_eq!(submitted["status"], "completed");
    assert_eq!(submitted["current_node"], "prepare_list");
    assert_eq!(submitted["next_task_ids"].as_array().unwrap().len(), 1);
    let prepare_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    // Replaying the same request returns the original result.
    let (_, replay) = call_h(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        submit_body.clone(),
        &[("Idempotency-Key", "draft-submit-1")],
        200,
    )
    .await;
    assert_eq!(replay, submitted);
    // Same key with a different payload conflicts.
    call_h(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        json!({"action":"submit","expected_task_version":99}),
        &[("Idempotency-Key", "draft-submit-1")],
        409,
    )
    .await;

    // Claim the prepare task; the second claim conflicts.
    let (_, claimed) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task}/actions"),
        json!({"action":"claim","expected_task_version":1}),
        200,
    )
    .await;
    assert_eq!(claimed["status"], "claimed");
    assert_eq!(claimed["task_version"], 2);
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task}/actions"),
        json!({"action":"claim","expected_task_version":2}),
        409,
    )
    .await;

    let material_rev = revision(&app, &admin, &project_id, &material_id).await;
    let (_, prepared) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task}/actions"),
        json!({"action":"submit","expected_task_version":2,"record_id":material_id,"expected_record_revision":material_rev}),
        200,
    )
    .await;
    assert_eq!(prepared["current_node"], "review_list");
    let review_task = prepared["next_task_ids"][0].as_str().unwrap().to_string();

    // The reviewer returns the list to prepare_list with a reason.
    let material_rev = revision(&app, &admin, &project_id, &material_id).await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{review_task}/actions"),
        json!({"action":"return","expected_task_version":1,"target_node_key":"prepare_list","reason":""}),
        422,
    )
    .await;
    let (_, returned) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{review_task}/actions"),
        json!({"action":"return","expected_task_version":1,"record_id":material_id,"expected_record_revision":material_rev,"target_node_key":"prepare_list","reason":"请补充到场时间"}),
        200,
    )
    .await;
    assert_eq!(returned["current_node"], "prepare_list");
    assert_eq!(returned["next_task_ids"].as_array().unwrap().len(), 1);
    let prepare_task2 = returned["next_task_ids"][0].as_str().unwrap().to_string();
    let material = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_id}"),
    )
    .await;
    assert_eq!(material["status"], "returned");
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    assert_eq!(instance["current_round"], 2);

    // Re-claim, resubmit and approve.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task2}/actions"),
        json!({"action":"claim","expected_task_version":1}),
        200,
    )
    .await;
    let material_rev = revision(&app, &admin, &project_id, &material_id).await;
    let (_, prepared2) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task2}/actions"),
        json!({"action":"submit","expected_task_version":2,"record_id":material_id,"expected_record_revision":material_rev}),
        200,
    )
    .await;
    let review_task2 = prepared2["next_task_ids"][0].as_str().unwrap().to_string();
    let material_rev = revision(&app, &admin, &project_id, &material_id).await;
    let (_, approved) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{review_task2}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":material_id,"expected_record_revision":material_rev}),
        200,
    )
    .await;
    assert_eq!(approved["instance_status"], "completed");
    assert_eq!(approved["current_node"], Value::Null);
    assert!(approved["next_task_ids"].as_array().unwrap().is_empty());
    let material = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_id}"),
    )
    .await;
    assert_eq!(material["status"], "approved");
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    assert_eq!(instance["status"], "completed");
    assert!(instance["completed_at"].is_string());
    assert_eq!(instance["actions"].as_array().unwrap().len(), 7);

    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_id}/detail"),
    )
    .await;
    assert!(detail["tasks"].as_array().unwrap().is_empty());
    let inbox = get(&app, &admin, "inbox").await;
    assert!(
        inbox["pending"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["task"]["instance_id"] != instance_id.as_str())
    );
    assert!(
        inbox["done"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["task"]["instance_id"] == instance_id.as_str())
    );

    // A second project cannot use another project's record as flow input.
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"第二流程项目","template_id":template_id}),
        200,
    )
    .await;
    let second_id = get(&app, &admin, "projects")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "第二流程项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{second_id}/flows/prepare_materials/instances"),
        json!({"record_ids":[activity_id]}),
        422,
    )
    .await;
}

#[tokio::test]
async fn save_event_starts_flow_once_and_conditions_gate_it() {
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
    let code = format!("e{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"事件测试租户","administrator":{"name":"事件管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"事件项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    async fn pending_count(app: &Router, cookie: &str, project: &str) -> usize {
        get(app, cookie, "inbox").await["pending"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["task"]["project_id"] == project)
            .count()
    }

    let (_, first) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"不推行","data":{"prepare_materials":false}}),
        200,
    )
    .await;
    let first_id = first["record_id"].as_str().unwrap().to_string();
    assert_eq!(pending_count(&app, &admin, &project_id).await, 0);

    let (_, second) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"需推行的活动","data":{"prepare_materials":true}}),
        200,
    )
    .await;
    let second_id = second["record_id"].as_str().unwrap().to_string();
    assert_eq!(pending_count(&app, &admin, &project_id).await, 1);
    let inbox = get(&app, &admin, "inbox").await;
    let task = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["task"]["project_id"] == project_id.as_str())
        .unwrap();
    assert_eq!(task["task"]["flow_key"], "prepare_materials");
    assert_eq!(task["task"]["node_key"], "draft_list");

    // A title-only save does not match the changed-from-false-to-true condition.
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{first_id}"),
        json!({"expected_revision":1,"title":"只改标题"}),
        200,
    )
    .await;
    assert_eq!(pending_count(&app, &admin, &project_id).await, 1);

    // Changing prepare_materials from false to true starts one more instance.
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{first_id}"),
        json!({"expected_revision":2,"data":{"prepare_materials":true}}),
        200,
    )
    .await;
    assert_eq!(pending_count(&app, &admin, &project_id).await, 2);

    // Creating a record with the default value already true also counts as a change.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"新建即需推行","data":{"prepare_materials":true}}),
        200,
    )
    .await;
    assert_eq!(pending_count(&app, &admin, &project_id).await, 3);
    let _ = second_id;
    assert_eq!(pending_count(&app, &admin, &project_id).await, 3);

    // A failed save does not start a flow.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"无效记录","data":{"prepare_materials":true,"budget":"很多"}}),
        422,
    )
    .await;
    assert_eq!(pending_count(&app, &admin, &project_id).await, 3);
    let inbox = get(&app, &admin, "inbox").await;
    let instance_ids: Vec<&str> = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["task"]["project_id"] == project_id.as_str())
        .map(|entry| entry["task"]["instance_id"].as_str().unwrap())
        .collect();
    assert_eq!(
        instance_ids
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len(),
        3
    );
}

#[tokio::test]
async fn condition_edges_pick_the_matching_path_or_default() {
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
    let code = format!("c{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"条件测试租户","administrator":{"name":"条件管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"] = json!([{
        "key":"branch_demo",
        "name":"条件分支",
        "start":"choose",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[
            {"key":"choose","name":"选择","mode":"direct","terminal":false,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]},
            {"key":"high","name":"高预算","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","approve"],"scope":"input"}]},
            {"key":"low","name":"低预算","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","approve"],"scope":"input"}]}
        ],
        "edges":[
            {"from":"choose","to":"high","kind":"condition","label":"高预算",
             "condition":{"field":"budget","op":"range","min":100,"max":200}},
            {"from":"choose","to":"low","kind":"default","label":"其他"}
        ]
    }]);
    draft["triggers"] = json!([{
        "key":"branch_manual","name":"手动发起条件分支","type":"manual",
        "target_flow":"branch_demo","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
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
        json!({"name":"条件项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    async fn branch_for(app: &Router, admin: &str, project: &str, budget: i64) -> Value {
        let (_, record) = call(
            app,
            admin,
            "POST",
            &format!("projects/{project}/views/activity/records"),
            json!({"title":format!("预算{budget}"),"data":{"budget":budget}}),
            200,
        )
        .await;
        let record_id = record["record_id"].as_str().unwrap().to_string();
        let (_, started) = call(
            app,
            admin,
            "POST",
            &format!("projects/{project}/flows/branch_demo/instances"),
            json!({"trigger_key":"branch_manual","record_ids":[record_id]}),
            200,
        )
        .await;
        let task_id = started["task_ids"][0].as_str().unwrap().to_string();
        let (_, submitted) = call(
            app,
            admin,
            "POST",
            &format!("projects/{project}/tasks/{task_id}/actions"),
            json!({"action":"submit","expected_task_version":1,"record_id":record_id,"expected_record_revision":1}),
            200,
        )
        .await;
        let record = get(
            app,
            admin,
            &format!("projects/{project}/records/{record_id}"),
        )
        .await;
        assert_eq!(record["status"], "submitted");
        submitted
    }

    let high = branch_for(&app, &admin, &project_id, 150).await;
    assert_eq!(high["current_node"], "high");
    let low = branch_for(&app, &admin, &project_id, 50).await;
    assert_eq!(low["current_node"], "low");

    // A template flow with an unreachable node is rejected.
    let mut invalid = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    let flows = invalid["flows"].as_array_mut().unwrap();
    let branch = flows
        .iter_mut()
        .find(|f| f["key"] == "branch_demo")
        .unwrap();
    branch["nodes"].as_array_mut().unwrap().push(json!({
        "key":"orphan","name":"孤立节点","mode":"direct","terminal":true,
        "executor":{"type":"role","role":"owner"},
        "views":[{"view":"activity","actions":["view"],"scope":"all"}]
    }));
    let (_, error) = call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft"),
        json!({"draft":invalid}),
        422,
    )
    .await;
    assert!(
        error["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["message"] == "节点不可达")
    );
}

#[tokio::test]
async fn parallel_branches_join_and_return_only_redo_the_target_branch() {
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
    let code = format!("p{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"并行测试租户","administrator":{"name":"并行管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"] = json!([{
        "key":"parallel_demo",
        "name":"并行汇合",
        "start":"fork",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[
            {"key":"fork","name":"分发","mode":"direct","terminal":false,"join":false,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]},
            {"key":"branch_a","name":"分支甲","mode":"direct","terminal":false,"join":false,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]},
            {"key":"branch_b","name":"分支乙","mode":"direct","terminal":false,"join":false,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]},
            {"key":"join","name":"汇合","mode":"direct","terminal":true,"join":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","return","approve"],"scope":"input"}]}
        ],
        "edges":[
            {"from":"fork","to":"branch_a","kind":"parallel"},
            {"from":"fork","to":"branch_b","kind":"parallel"},
            {"from":"branch_a","to":"join","kind":"normal"},
            {"from":"branch_b","to":"join","kind":"normal"},
            {"from":"join","to":"branch_a","kind":"return"}
        ]
    }]);
    draft["triggers"] = json!([{
        "key":"parallel_manual","name":"手动发起并行流程","type":"manual",
        "target_flow":"parallel_demo","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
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
        json!({"name":"并行项目","template_id":template_id}),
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
        json!({"title":"并行活动"}),
        200,
    )
    .await;
    let record_id = record["record_id"].as_str().unwrap().to_string();
    let (_, started) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/parallel_demo/instances"),
        json!({"trigger_key":"parallel_manual","record_ids":[record_id]}),
        200,
    )
    .await;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let fork_task = started["task_ids"][0].as_str().unwrap().to_string();

    async fn task_by_node(
        app: &Router,
        cookie: &str,
        project: &str,
        instance: &str,
        node: &str,
    ) -> Option<(String, i32)> {
        let detail = get(
            app,
            cookie,
            &format!("projects/{project}/instances/{instance}"),
        )
        .await;
        detail["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|task| {
                task["node_key"] == node
                    && (task["status"] == "pending" || task["status"] == "claimed")
            })
            .map(|task| {
                (
                    task["id"].as_str().unwrap().to_string(),
                    task["version"].as_i64().unwrap() as i32,
                )
            })
    }

    let rev = revision(&app, &admin, &project_id, &record_id).await;
    let (_, forked) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{fork_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":record_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(forked["next_task_ids"].as_array().unwrap().len(), 2);
    let task_a = task_by_node(&app, &admin, &project_id, &instance_id, "branch_a")
        .await
        .unwrap();
    let task_b = task_by_node(&app, &admin, &project_id, &instance_id, "branch_b")
        .await
        .unwrap();
    assert!(
        task_by_node(&app, &admin, &project_id, &instance_id, "join")
            .await
            .is_none()
    );

    // Completing one branch must wait for the other bank before the join starts.
    let rev = revision(&app, &admin, &project_id, &record_id).await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", task_a.0),
        json!({"action":"submit","expected_task_version":task_a.1,"record_id":record_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert!(
        task_by_node(&app, &admin, &project_id, &instance_id, "join")
            .await
            .is_none()
    );
    assert!(
        task_by_node(&app, &admin, &project_id, &instance_id, "branch_b")
            .await
            .is_some()
    );

    let rev = revision(&app, &admin, &project_id, &record_id).await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", task_b.0),
        json!({"action":"submit","expected_task_version":task_b.1,"record_id":record_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    let join_task = task_by_node(&app, &admin, &project_id, &instance_id, "join")
        .await
        .expect("join should start after both branches complete");

    // Returning the join to branch A redoes only branch A.
    let rev = revision(&app, &admin, &project_id, &record_id).await;
    let (_, returned) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", join_task.0),
        json!({"action":"return","expected_task_version":join_task.1,"record_id":record_id,
               "expected_record_revision":rev,"target_node_key":"branch_a","reason":"请补充分支甲"}),
        200,
    )
    .await;
    assert_eq!(returned["next_task_ids"].as_array().unwrap().len(), 1);
    let task_a2 = task_by_node(&app, &admin, &project_id, &instance_id, "branch_a")
        .await
        .unwrap();
    assert!(
        task_by_node(&app, &admin, &project_id, &instance_id, "branch_b")
            .await
            .is_none()
    );
    assert!(
        task_by_node(&app, &admin, &project_id, &instance_id, "join")
            .await
            .is_none()
    );

    let rev = revision(&app, &admin, &project_id, &record_id).await;
    let (_, joined) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", task_a2.0),
        json!({"action":"submit","expected_task_version":task_a2.1,"record_id":record_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(joined["next_task_ids"].as_array().unwrap().len(), 1);
    let join_task2 = task_by_node(&app, &admin, &project_id, &instance_id, "join")
        .await
        .unwrap();
    let rev = revision(&app, &admin, &project_id, &record_id).await;
    let (_, approved) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", join_task2.0),
        json!({"action":"approve","expected_task_version":join_task2.1,"record_id":record_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(approved["instance_status"], "completed");
    let record = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await;
    assert_eq!(record["status"], "approved");
}

#[tokio::test]
async fn wait_edges_pause_and_resume_the_branch() {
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
    let code = format!("v{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"等待测试租户","administrator":{"name":"等待管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"] = json!([{
        "key":"wait_demo",
        "name":"凭证等待",
        "start":"draft",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[
            {"key":"draft","name":"提交准备","mode":"direct","terminal":false,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]},
            {"key":"review","name":"凭证复核","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","approve"],"scope":"input"}]}
        ],
        "edges":[
            {"from":"draft","to":"review","kind":"wait","label":"等待凭证",
             "wait":{"kind":"credential","description":"等待合同凭证","due_hours":2}}
        ]
    }]);
    draft["triggers"] = json!([{
        "key":"wait_manual","name":"手动发起等待流程","type":"manual",
        "target_flow":"wait_demo","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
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
        json!({"name":"等待项目","template_id":template_id}),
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
        json!({"title":"等待活动"}),
        200,
    )
    .await;
    let record_id = record["record_id"].as_str().unwrap().to_string();
    let (_, started) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/wait_demo/instances"),
        json!({"trigger_key":"wait_manual","record_ids":[record_id]}),
        200,
    )
    .await;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let draft_task = started["task_ids"][0].as_str().unwrap().to_string();
    let rev = revision(&app, &admin, &project_id, &record_id).await;
    let (_, waiting) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":record_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert!(waiting["next_task_ids"].as_array().unwrap().is_empty());
    assert_eq!(waiting["current_node"], "review");
    assert_eq!(waiting["instance_status"], "running");

    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    let wait = &instance["waits"][0];
    assert_eq!(wait["status"], "waiting");
    assert_eq!(wait["target_node_key"], "review");
    assert_eq!(wait["can_release"], true);
    let wait_id = wait["id"].as_str().unwrap().to_string();
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}/detail"),
    )
    .await;
    assert_eq!(detail["waits"].as_array().unwrap().len(), 1);
    assert!(
        instance["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["node_key"] != "review"
                || task["status"] == "completed"
                || task["status"] == "cancelled")
    );

    let (_, released) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/instances/{instance_id}/waits/{wait_id}/release"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(released["status"], "released");
    assert_eq!(released["task_ids"].as_array().unwrap().len(), 1);
    let review_task = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    let review = review_task["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["node_key"] == "review" && task["status"] == "pending")
        .unwrap()
        .clone();
    let rev = revision(&app, &admin, &project_id, &record_id).await;
    let (_, approved) = call(
        &app,
        &admin,
        "POST",
        &format!(
            "projects/{project_id}/tasks/{}/actions",
            review["id"].as_str().unwrap()
        ),
        json!({"action":"approve","expected_task_version":review["version"],"record_id":record_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(approved["instance_status"], "completed");
    // Releasing the same wait twice conflicts.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/instances/{instance_id}/waits/{wait_id}/release"),
        Value::Null,
        409,
    )
    .await;
}

#[tokio::test]
async fn subflow_edge_waits_for_child_and_resumes_parent() {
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
    let code = format!("s{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"子流程测试租户","administrator":{"name":"子流程管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"] = json!([{
        "key":"parent_demo",
        "name":"父流程",
        "start":"prep",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[
            {"key":"prep","name":"准备物料","mode":"direct","terminal":false,
             "executor":{"type":"role","role":"owner"},
             "views":[
                {"view":"activity","actions":["view","submit"],"scope":"input"},
                {"view":"materials","actions":["view","create","submit"],"scope":"input"}
             ]},
            {"key":"after","name":"子流程完成","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","approve"],"scope":"input"}]},
            {"key":"sub_approve","name":"子流程审批","mode":"direct","terminal":false,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"materials","actions":["view","approve"],"scope":"input"}]}
        ],
        "edges":[
            {"from":"prep","to":"after","kind":"subflow","subflow":"parent_demo","subflow_range":"sub_demo","label":"物料审批"}
        ],
        "ranges":[{
            "key":"sub_demo","name":"物料审批子流程",
            "input":{"view":"materials","required":true,"multiple":false},
            "start":"sub_approve","node_keys":["sub_approve"],
            "exits":[{"node":"sub_approve","action":"approve"}]
        }]
    }]);
    draft["triggers"] = json!([{
        "key":"parent_manual","name":"手动发起父流程","type":"manual",
        "target_flow":"parent_demo","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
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
        json!({"name":"子流程项目","template_id":template_id}),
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
        json!({"title":"子流程活动"}),
        200,
    )
    .await;
    let activity_id = record["record_id"].as_str().unwrap().to_string();
    let (_, started) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/parent_demo/instances"),
        json!({"trigger_key":"parent_manual","record_ids":[activity_id]}),
        200,
    )
    .await;
    let parent_instance = started["instance_id"].as_str().unwrap().to_string();
    // The active prep task may create associated materials before the subflow edge.
    let (_, material) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"子流程物料"}),
        200,
    )
    .await;
    let material_id = material["record_id"].as_str().unwrap().to_string();
    let prep_task = started["task_ids"][0].as_str().unwrap().to_string();
    let rev = revision(&app, &admin, &project_id, &activity_id).await;
    let (_, paused) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prep_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":activity_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(paused["instance_status"], "running");
    assert_eq!(paused["current_node"], "after");
    assert!(paused["next_task_ids"].as_array().unwrap().is_empty());

    // The child instance runs the subflow task for the associated material.
    let inbox = get(&app, &admin, "inbox").await;
    let child_entry = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["task"]["project_id"] == project_id.as_str()
                && entry["task"]["flow_key"] == "parent_demo"
                && entry["task"]["range_key"] == "sub_demo"
        })
        .expect("child subflow task should be pending")
        .clone();
    let child_instance = child_entry["task"]["instance_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_ne!(child_instance, parent_instance);
    let child_task = child_entry["task"]["id"].as_str().unwrap().to_string();
    let child_version = child_entry["task"]["version"].as_i64().unwrap() as i32;
    let rev = revision(&app, &admin, &project_id, &material_id).await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{child_task}/actions"),
        json!({"action":"approve","expected_task_version":child_version,"record_id":material_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    let child = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{child_instance}"),
    )
    .await;
    assert_eq!(child["status"], "completed");

    // The parent resumes at the edge target only after the child completes.
    let parent = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{parent_instance}"),
    )
    .await;
    assert_eq!(parent["status"], "running");
    assert_eq!(parent["current_node"], "after");
    let after_task = parent["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["node_key"] == "after" && task["status"] == "pending")
        .expect("parent should have a task after the child completes")
        .clone();
    let rev = revision(&app, &admin, &project_id, &activity_id).await;
    let (_, finished) = call(
        &app,
        &admin,
        "POST",
        &format!(
            "projects/{project_id}/tasks/{}/actions",
            after_task["id"].as_str().unwrap()
        ),
        json!({"action":"approve","expected_task_version":after_task["version"],"record_id":activity_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    assert_eq!(finished["instance_status"], "completed");
}

#[tokio::test]
async fn terminate_task_cancels_instance_and_frees_the_record() {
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
    let code = format!("x{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"终止测试租户","administrator":{"name":"终止管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"终止项目","template_id":template_id}),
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
        json!({"title":"终止活动","data":{"prepare_materials":false}}),
        200,
    )
    .await;
    let record_id = record["record_id"].as_str().unwrap().to_string();
    let (_, started) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"trigger_key":"manual_prepare_materials","record_ids":[record_id]}),
        200,
    )
    .await;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let task_id = started["task_ids"][0].as_str().unwrap().to_string();
    let (_, terminated) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({"action":"terminate","expected_task_version":1}),
        200,
    )
    .await;
    assert_eq!(terminated["instance_status"], "cancelled");
    assert_eq!(terminated["status"], "cancelled");
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    assert_eq!(instance["status"], "cancelled");
    assert!(
        instance["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["status"] == "cancelled")
    );
    let inbox = get(&app, &admin, "inbox").await;
    assert!(
        inbox["pending"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["task"]["instance_id"] != instance_id.as_str())
    );
    // The record is no longer governed by a running flow.
    let (_, edited) = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{record_id}"),
        json!({"expected_revision":1,"title":"终止后修改"}),
        200,
    )
    .await;
    assert_eq!(edited["revision"], 2);
    // The cancelled task cannot be submitted anymore.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({"action":"submit","expected_task_version":2}),
        409,
    )
    .await;
}

#[tokio::test]
async fn manual_trigger_conditions_and_members_gate_start() {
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
    let code = format!("m{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"手动触发租户","administrator":{"name":"手动管理员","username":"chen"}}),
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
    let users = get(&app, &admin, "users").await;
    let admin_member = users
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == "chen")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let detail = get(&app, &admin, &format!("templates/{template_id}")).await;
    let mut manual = detail["draft"]["triggers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|trigger| trigger["key"] == "manual_prepare_materials")
        .unwrap()
        .clone();
    // Only this specific member can start, and only records with
    // prepare_materials=true are eligible.
    manual["roles"] = json!([]);
    manual["members"] = json!([admin_member]);
    manual["conditions"] = json!({
        "all": [{"field":"prepare_materials","op":"unknown"}]
    });
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft/flows/prepare_materials/triggers"),
        json!({"triggers":[manual.clone()]}),
        422,
    )
    .await;
    manual["conditions"] = json!({
        "all": [{"field":"prepare_materials","op":"equals","value":true}]
    });
    call(
        &app,
        &admin,
        "PUT",
        &format!("templates/{template_id}/draft/flows/prepare_materials/triggers"),
        json!({"triggers":[manual]}),
        200,
    )
    .await;
    let preview = call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/trigger-preview"),
        json!({"trigger_key":"manual_prepare_materials","new":{"prepare_materials":false}}),
        200,
    )
    .await
    .1;
    assert_eq!(preview["matched"], false);
    assert!(
        preview["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker.as_str().unwrap_or("").contains("条件未满足"))
    );
    let preview = call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/trigger-preview"),
        json!({"trigger_key":"manual_prepare_materials","new":{"prepare_materials":true}}),
        200,
    )
    .await
    .1;
    assert_eq!(preview["matched"], true);
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"条件项目","template_id":template_id}),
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
        json!({"title":"未准备","data":{"prepare_materials":false}}),
        200,
    )
    .await
    .1;
    let record_id = record["record_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"trigger_key":"manual_prepare_materials","record_ids":[record_id]}),
        422,
    )
    .await;
    let ready = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"已准备","data":{"prepare_materials":true}}),
        200,
    )
    .await
    .1;
    let ready_id = ready["record_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"trigger_key":"manual_prepare_materials","record_ids":[ready_id]}),
        200,
    )
    .await;
}

#[tokio::test]
async fn member_disable_requires_handover_and_reassigns_tasks() {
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
    let code = format!("h{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"移交测试租户","administrator":{"name":"移交管理员","username":"chen"}}),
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
        json!({"name":"移交项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let username = format!("h{}", &Uuid::new_v4().simple().to_string()[..10]);
    call(
        &app,
        &admin,
        "POST",
        "users",
        json!({"username":username,"name":"待停用成员","password":"Nexora-demo-42"}),
        200,
    )
    .await;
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
    let worker_id = users
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == username.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let role_name = format!("移交角色 {}", &Uuid::new_v4().simple().to_string()[..6]);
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
    call(
        &app,
        &admin,
        "PUT",
        &format!("memberships/{worker_id}/roles"),
        json!({"role_ids":[role_id]}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/members"),
        json!({"membership_id":worker_id,"role":"editor"}),
        200,
    )
    .await;
    let worker = login(&app, &code, &username).await;
    let activity = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"移交活动","data":{"prepare_materials":false}}),
        200,
    )
    .await
    .1;
    let activity_id = activity["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"record_ids":[activity_id]}),
        200,
    )
    .await
    .1;
    let draft_task = started["task_ids"][0].as_str().unwrap().to_string();
    let material = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"移交物料","data":{"quantity":1,"activity":activity_id}}),
        200,
    )
    .await
    .1;
    let material_id = material["record_id"].as_str().unwrap().to_string();
    let material_rev = revision(&app, &admin, &project_id, &material_id).await;
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        json!({"action":"submit","expected_task_version":1,
            "record_id":material_id,"expected_record_revision":material_rev}),
        200,
    )
    .await
    .1;
    let prepare_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    call(
        &app,
        &worker,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task}/actions"),
        json!({"action":"claim","expected_task_version":1}),
        200,
    )
    .await;
    let view = get(&app, &admin, &format!("memberships/{worker_id}/handover")).await;
    let project = view["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["project_id"] == project_id.as_str())
        .expect("claimed task should be listed for handover");
    assert!(
        project["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|task| task["id"] == prepare_task.as_str())
    );
    assert!(
        project["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|candidate| candidate["id"] == admin_id.as_str())
    );
    // Disabling with pending tasks is refused until they are handed over.
    call(
        &app,
        &admin,
        "PATCH",
        &format!("memberships/{worker_id}"),
        json!({"name":"待停用成员","active":false}),
        409,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("memberships/{worker_id}/handover"),
        json!({"assignments":[{"project_id":project_id,"membership_id":admin_id}]}),
        200,
    )
    .await;
    let after = get(&app, &admin, &format!("memberships/{worker_id}/handover")).await;
    assert!(after["projects"].as_array().unwrap().is_empty());
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_id}/detail"),
    )
    .await;
    let moved = detail["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|task| task["id"] == prepare_task.as_str())
        .expect("handed-over task should still be visible");
    assert_eq!(moved["assignee_membership_id"], json!(admin_id));
    call(
        &app,
        &admin,
        "PATCH",
        &format!("memberships/{worker_id}"),
        json!({"name":"待停用成员","active":false}),
        200,
    )
    .await;
}

#[tokio::test]
async fn api_restart_keeps_session_and_continues_pending_flow() {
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
    let code = format!("r{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"重启测试租户","administrator":{"name":"重启管理员","username":"chen"}}),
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
        json!({"name":"重启项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let activity = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"重启活动","data":{"prepare_materials":false}}),
        200,
    )
    .await
    .1;
    let activity_id = activity["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/prepare_materials/instances"),
        json!({"record_ids":[activity_id]}),
        200,
    )
    .await
    .1;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let draft_task = started["task_ids"][0].as_str().unwrap().to_string();
    let material = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"重启物料","data":{"quantity":1,"activity":activity_id}}),
        200,
    )
    .await
    .1;
    let material_id = material["record_id"].as_str().unwrap().to_string();
    let material_rev = revision(&app, &admin, &project_id, &material_id).await;

    // Simulate an API process restart: the old router/pool is dropped and a
    // fresh router is created from a new connection pool.
    drop(app);
    let pool = nexora::connect(&url, None).await.unwrap();
    let app = nexora::app(pool, false);
    let me = get(&app, &admin, "me").await;
    assert_eq!(me["username"], "chen");
    assert_eq!(
        get(&app, &admin, "projects").await[0]["id"],
        project_id.as_str()
    );
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        json!({"action":"submit","expected_task_version":1,
            "record_id":material_id,"expected_record_revision":material_rev}),
        200,
    )
    .await
    .1;
    assert_eq!(submitted["current_node"], "prepare_list");
    assert_eq!(submitted["next_task_ids"].as_array().unwrap().len(), 1);
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    assert_eq!(instance["status"], "running");
    assert_eq!(instance["current_node"], "prepare_list");
}
