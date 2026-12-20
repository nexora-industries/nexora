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

async fn record_revision(app: &Router, cookie: &str, project: &str, record: &str) -> i64 {
    get(app, cookie, &format!("projects/{project}/records/{record}")).await["revision"]
        .as_i64()
        .unwrap()
}

async fn development_project(app: &Router, admin: &str, template_id: &str, name: &str) -> String {
    call(
        app,
        admin,
        "POST",
        "projects",
        json!({"name":name,"template_id":template_id}),
        200,
    )
    .await;
    get(app, admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn same_graph_range_exit_and_shared_review_node() {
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
    let code = format!("rg{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"范围测试租户","administrator":{"name":"范围管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|template| template["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let project_id = development_project(&app, &admin, &template_id, "范围项目").await;

    // The same requirement record runs through the same review node. In
    // requirement_iteration approval is the exit; in requirement_delivery it
    // continues into design.
    let (_, requirement) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/requirements/records"),
        json!({"title":"支持批量导出","data":{"source":"客户","effort_days":2,"cost":100,
            "confirmed":true,"confirmation":"合同附件A"}}),
        200,
    )
    .await;
    let record_id = requirement["record_id"].as_str().unwrap().to_string();

    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/requirement_iteration/instances"),
        json!({"record_ids":[record_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    assert_eq!(started["range_key"], "requirement_iteration");
    assert_eq!(started["current_node"], "requirement_draft");
    let mut revision = record_revision(&app, &admin, &project_id, &record_id).await;
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", started["task_ids"][0].as_str().unwrap()),
        json!({"action":"submit","expected_task_version":1,"record_id":record_id,"expected_record_revision":revision}),
        200,
    )
    .await
    .1;
    assert_eq!(submitted["current_node"], "requirement_approve");
    revision = record_revision(&app, &admin, &project_id, &record_id).await;
    let approved = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", submitted["next_task_ids"][0].as_str().unwrap()),
        json!({"action":"approve","expected_task_version":1,"record_id":record_id,"expected_record_revision":revision}),
        200,
    )
    .await
    .1;
    assert_eq!(approved["instance_status"], "completed");
    assert!(approved["next_task_ids"].as_array().unwrap().is_empty());
    let iteration = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            started["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(iteration["status"], "completed");
    assert_eq!(iteration["current_node"], Value::Null);

    let delivery = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/requirement_delivery/instances"),
        json!({"record_ids":[record_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    assert_eq!(delivery["range_key"], "requirement_delivery");
    revision = record_revision(&app, &admin, &project_id, &record_id).await;
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", delivery["task_ids"][0].as_str().unwrap()),
        json!({"action":"submit","expected_task_version":1,"record_id":record_id,"expected_record_revision":revision}),
        200,
    )
    .await
    .1;
    revision = record_revision(&app, &admin, &project_id, &record_id).await;
    let approved = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{}/actions", submitted["next_task_ids"][0].as_str().unwrap()),
        json!({"action":"approve","expected_task_version":1,"record_id":record_id,"expected_record_revision":revision}),
        200,
    )
    .await
    .1;
    assert_eq!(approved["instance_status"], "running");
    assert_eq!(approved["current_node"], "design_draft");
    assert_eq!(approved["next_task_ids"].as_array().unwrap().len(), 1);

    // Entering design_draft creates a draft design record linked to the
    // requirement. Approving design then creates task and test-case records
    // for the parallel branches from the same requirement map.
    let delivery_instance = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            delivery["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    let design_record = delivery_instance["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["view_key"] == "designs")
        .expect("design record should be mapped from the requirement")
        .clone();
    assert_eq!(
        get(
            &app,
            &admin,
            &format!(
                "projects/{project_id}/records/{}",
                design_record["record_id"].as_str().unwrap()
            ),
        )
        .await["data"]["requirement"],
        record_id
    );
    let design_id = design_record["record_id"].as_str().unwrap().to_string();
    let design_revision = record_revision(&app, &admin, &project_id, &design_id).await;
    let design_submitted = call(
        &app,
        &admin,
        "POST",
        &format!(
            "projects/{project_id}/tasks/{}/actions",
            approved["next_task_ids"][0].as_str().unwrap()
        ),
        json!({"action":"submit","expected_task_version":1,
            "record_id":design_id,"expected_record_revision":design_revision}),
        200,
    )
    .await
    .1;
    let design_approve_task = design_submitted["next_task_ids"][0]
        .as_str()
        .unwrap()
        .to_string();
    sqlx::query("UPDATE records SET data=data||'{\"result\":\"通过\"}'::jsonb, revision=revision+1 WHERE id=$1")
        .bind(Uuid::parse_str(&design_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let design_revision = record_revision(&app, &admin, &project_id, &design_id).await;
    let design_approved = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{design_approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,
            "record_id":design_id,"expected_record_revision":design_revision}),
        200,
    )
    .await
    .1;
    assert_eq!(
        design_approved["next_task_ids"].as_array().unwrap().len(),
        2
    );
    let delivery_instance = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            delivery["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    for view in ["tasks", "tests"] {
        assert!(
            delivery_instance["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|record| record["view_key"] == view),
            "design approval should map a {view} record"
        );
    }

    // Simulation uses the same boundary: the iteration stops at the review
    // exit, while the delivery range continues into design and verification.
    let (_, iteration_steps) = call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/simulate"),
        json!({"flow_key":"development","range_key":"requirement_iteration",
            "record":{"title":"样例","data":{"source":"客户","cost":100}}}),
        200,
    )
    .await;
    assert_eq!(iteration_steps["range_key"], "requirement_iteration");
    assert_eq!(iteration_steps["range_name"], "需求迭代");
    assert_eq!(iteration_steps["entry_node"], "requirement_draft");
    assert!(
        iteration_steps["exits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|exit| exit["node"] == "requirement_approve" && exit["action"] == "approve")
    );
    let iteration_keys: Vec<&str> = iteration_steps["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["node_key"].as_str().unwrap())
        .collect();
    assert_eq!(
        iteration_keys,
        vec!["requirement_draft", "requirement_approve"]
    );
    let (_, delivery_steps) = call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/simulate"),
        json!({"flow_key":"development","range_key":"requirement_delivery",
            "record":{"title":"样例","data":{"source":"客户","cost":100}}}),
        200,
    )
    .await;
    let delivery_keys: Vec<&str> = delivery_steps["steps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|step| step["node_key"].as_str().unwrap())
        .collect();
    assert!(delivery_keys.contains(&"design_draft"));
    assert!(delivery_keys.contains(&"requirement_verify"));
}

#[tokio::test]
async fn local_range_requires_its_input_and_does_not_dispatch_outside_tasks() {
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
    let code = format!("rl{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"范围边界租户","administrator":{"name":"边界管理员","username":"chen"}}),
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
        json!({"name":"边界项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // A list review cannot start without the required input record.
    let (_, missing) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/list_review/instances"),
        json!({"record_ids":[],"inputs":{}}),
        422,
    )
    .await;
    assert_eq!(missing["code"], "invalid_input");

    let (_, activity) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"年度活动"}),
        200,
    )
    .await;
    let activity_id = activity["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/list_review/instances"),
        json!({"record_ids":[activity_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    // The local range starts at prepare_list, not at the main graph start.
    assert_eq!(started["current_node"], "prepare_list");
    assert_eq!(started["range_key"], "list_review");
    let instance = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            started["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    let nodes: Vec<&str> = instance["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|node| node["node_key"].as_str().unwrap())
        .collect();
    assert_eq!(nodes, vec!["prepare_list"]);
    // Submitting before a materials list exists is rejected by the node's
    // record grant instead of silently skipping the review.
    let task_id = started["task_ids"][0].as_str().unwrap().to_string();
    let claimed = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({"action":"claim","expected_task_version":1}),
        200,
    )
    .await
    .1;
    let revision = record_revision(&app, &admin, &project_id, &activity_id).await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({"action":"submit","expected_task_version":claimed["task_version"],"record_id":activity_id,"expected_record_revision":revision}),
        403,
    )
    .await;
}

#[tokio::test]
async fn range_preconditions_and_result_mapping_are_enforced() {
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
    let code = format!("rp{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"范围前置条件租户","administrator":{"name":"前置管理员","username":"chen"}}),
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
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    let range = draft["flows"][0]["ranges"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|range| range["key"] == "list_review")
        .unwrap();
    range["preconditions"] = json!({"field":"prepare_materials","op":"eq","value":true});
    range["result"] = json!({"view":"materials","field":"remark","value":"复核通过"});
    // Keep the manual review as the only active task for this record so the
    // newly created materials record attaches to the review instance.
    for trigger in draft["triggers"].as_array_mut().unwrap() {
        if trigger["key"] == "start_material_preparation" {
            trigger["enabled"] = json!(false);
        }
    }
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
        json!({"name":"前置条件项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let (_, unprepared) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"未准备物料活动","data":{"prepare_materials":false}}),
        200,
    )
    .await;
    let unprepared_id = unprepared["record_id"].as_str().unwrap().to_string();
    let (_, blocked) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/list_review/instances"),
        json!({"record_ids":[unprepared_id],"inputs":{}}),
        422,
    )
    .await;
    assert_eq!(blocked["code"], "precondition_not_met");

    let (_, activity) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"已准备物料活动","data":{"prepare_materials":true}}),
        200,
    )
    .await;
    let activity_id = activity["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/list_review/instances"),
        json!({"record_ids":[activity_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    let prepare_task = started["task_ids"][0].as_str().unwrap().to_string();
    let claimed = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task}/actions"),
        json!({"action":"claim","expected_task_version":1}),
        200,
    )
    .await
    .1;
    let (_, material) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"复核物料","data":{"remark":"待复核","activity":activity_id}}),
        200,
    )
    .await;
    let material_id = material["record_id"].as_str().unwrap().to_string();
    let material_rev = record_revision(&app, &admin, &project_id, &material_id).await;
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prepare_task}/actions"),
        json!({"action":"submit","expected_task_version":claimed["task_version"],
            "record_id":material_id,"expected_record_revision":material_rev}),
        200,
    )
    .await
    .1;
    let material_rev = record_revision(&app, &admin, &project_id, &material_id).await;
    let approved = call(
        &app,
        &admin,
        "POST",
        &format!(
            "projects/{project_id}/tasks/{}/actions",
            submitted["next_task_ids"][0].as_str().unwrap()
        ),
        json!({"action":"approve","expected_task_version":1,
            "record_id":material_id,"expected_record_revision":material_rev}),
        200,
    )
    .await
    .1;
    assert_eq!(approved["instance_status"], "completed");
    let material = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{material_id}"),
    )
    .await;
    assert_eq!(material["data"]["remark"], "复核通过");
}

#[tokio::test]
async fn cancelled_called_range_pauses_the_caller_instead_of_advancing() {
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
    let code = format!("rc{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"取消子范围租户","administrator":{"name":"取消管理员","username":"chen"}}),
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
    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"] = json!([{
        "key":"parent_demo","name":"父流程","start":"prep",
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
            {"key":"sub_approve","name":"子范围审批","mode":"direct","terminal":false,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"materials","actions":["view","approve"],"scope":"input"}]}
        ],
        "edges":[
            {"from":"prep","to":"after","kind":"subflow","subflow":"parent_demo",
             "subflow_range":"sub_demo","label":"物料审批"}
        ],
        "ranges":[{
            "key":"sub_demo","name":"物料审批","input":{"view":"materials","required":true,"multiple":false},
            "start":"sub_approve","node_keys":["sub_approve"],
            "exits":[{"node":"sub_approve","action":"approve"}]
        }]
    }]);
    draft["triggers"] = json!([{
        "key":"parent_manual","name":"发起父流程","type":"manual",
        "target_flow":"parent_demo","range_key":"full","enabled":true,
        "roles":["owner","editor"],"views":["activity"]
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
        json!({"name":"取消子范围项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, activity) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/activity/records"),
        json!({"title":"父活动"}),
        200,
    )
    .await;
    let activity_id = activity["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/parent_demo/instances"),
        json!({"record_ids":[activity_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    let parent_instance = started["instance_id"].as_str().unwrap().to_string();
    let (_, material) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/materials/records"),
        json!({"title":"父流程物料","data":{"activity":activity_id}}),
        200,
    )
    .await;
    let material_id = material["record_id"].as_str().unwrap().to_string();
    let prep_task = started["task_ids"][0].as_str().unwrap().to_string();
    let rev = record_revision(&app, &admin, &project_id, &activity_id).await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{prep_task}/actions"),
        json!({"action":"submit","expected_task_version":1,
            "record_id":activity_id,"expected_record_revision":rev}),
        200,
    )
    .await;
    let inbox = get(&app, &admin, "inbox").await;
    let child = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["task"]["project_id"] == project_id.as_str()
                && entry["task"]["range_key"] == "sub_demo"
        })
        .expect("called range task should exist")
        .clone();
    let child_task = child["task"]["id"].as_str().unwrap().to_string();
    let child_version = child["task"]["version"].as_i64().unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{child_task}/actions"),
        json!({"action":"terminate","expected_task_version":child_version}),
        200,
    )
    .await;
    let parent = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{parent_instance}"),
    )
    .await;
    assert_eq!(parent["status"], "blocked");
    assert!(
        parent["blocked_reason"]
            .as_str()
            .unwrap()
            .contains("已取消")
    );
    assert!(
        parent["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|task| task["node_key"] != "after")
    );
    assert!(
        parent["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .all(|node| node["node_key"] != "after")
    );
    assert!(!material_id.is_empty());

    // The same call edge can be configured to terminate the caller or retry
    // the called range once (补办).
    for (policy, expected_status) in [("cancel", "cancelled"), ("retry", "running")] {
        let mut detail = get(&app, &admin, &format!("templates/{template_id}")).await;
        for edge in detail["draft"]["flows"][0]["edges"].as_array_mut().unwrap() {
            if edge["from"] == "prep" && edge["to"] == "after" {
                edge["on_cancel"] = json!(policy);
            }
        }
        call(
            &app,
            &admin,
            "PUT",
            &format!("templates/{template_id}/draft"),
            json!({"draft":detail["draft"]}),
            200,
        )
        .await;
        call(
            &app,
            &admin,
            "POST",
            "projects",
            json!({"name":format!("取消策略项目-{policy}"),"template_id":template_id}),
            200,
        )
        .await;
        let policy_project = get(&app, &admin, "projects").await[0]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let (_, policy_activity) = call(
            &app,
            &admin,
            "POST",
            &format!("projects/{policy_project}/views/activity/records"),
            json!({"title":format!("活动-{policy}")}),
            200,
        )
        .await;
        let policy_activity_id = policy_activity["record_id"].as_str().unwrap().to_string();
        let policy_started = call(
            &app,
            &admin,
            "POST",
            &format!("projects/{policy_project}/flows/parent_demo/instances"),
            json!({"record_ids":[policy_activity_id],"inputs":{}}),
            200,
        )
        .await
        .1;
        let policy_parent = policy_started["instance_id"].as_str().unwrap().to_string();
        call(
            &app,
            &admin,
            "POST",
            &format!("projects/{policy_project}/views/materials/records"),
            json!({"title":format!("物料-{policy}"),"data":{"activity":policy_activity_id}}),
            200,
        )
        .await;
        let policy_prep = policy_started["task_ids"][0].as_str().unwrap().to_string();
        let rev = record_revision(&app, &admin, &policy_project, &policy_activity_id).await;
        call(
            &app,
            &admin,
            "POST",
            &format!("projects/{policy_project}/tasks/{policy_prep}/actions"),
            json!({"action":"submit","expected_task_version":1,
                "record_id":policy_activity_id,"expected_record_revision":rev}),
            200,
        )
        .await;
        let inbox = get(&app, &admin, "inbox").await;
        let policy_child = inbox["pending"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| {
                entry["task"]["project_id"] == policy_project.as_str()
                    && entry["task"]["range_key"] == "sub_demo"
            })
            .expect("called range task should exist")
            .clone();
        let policy_child_task = policy_child["task"]["id"].as_str().unwrap().to_string();
        let policy_child_version = policy_child["task"]["version"].as_i64().unwrap();
        call(
            &app,
            &admin,
            "POST",
            &format!("projects/{policy_project}/tasks/{policy_child_task}/actions"),
            json!({"action":"terminate","expected_task_version":policy_child_version}),
            200,
        )
        .await;
        let parent = get(
            &app,
            &admin,
            &format!("projects/{policy_project}/instances/{policy_parent}"),
        )
        .await;
        assert_eq!(
            parent["status"], expected_status,
            "policy {policy} should leave parent {expected_status}"
        );
        assert!(
            parent["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|node| node["node_key"] != "after")
        );
        if policy == "retry" {
            let inbox = get(&app, &admin, "inbox").await;
            assert!(
                inbox["pending"].as_array().unwrap().iter().any(|entry| {
                    entry["task"]["project_id"] == policy_project.as_str()
                        && entry["task"]["range_key"] == "sub_demo"
                }),
                "retry should start a replacement called range"
            );
        }
    }
}
