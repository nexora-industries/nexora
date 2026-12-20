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
            task["node_key"] == node && (task["status"] == "pending" || task["status"] == "claimed")
        })
        .map(|task| {
            (
                task["id"].as_str().unwrap().to_string(),
                task["version"].as_i64().unwrap() as i32,
            )
        })
}

#[tokio::test]
async fn development_template_flow_is_present_and_runs() {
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
    let code = format!("dt{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"研发模板测试租户","administrator":{"name":"研发管理员","username":"chen"}}),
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
    let template_detail = get(&app, &admin, &format!("templates/{template_id}")).await;
    assert_eq!(
        template_detail["draft"]["flows"].as_array().unwrap().len(),
        1,
        "development template should have one main graph"
    );
    let main_flow = &template_detail["draft"]["flows"][0];
    for key in [
        "requirement_review",
        "change_approval",
        "rectification",
        "production_incident",
        "requirement_iteration",
        "requirement_delivery",
    ] {
        assert!(
            main_flow["ranges"]
                .as_array()
                .unwrap()
                .iter()
                .any(|range| range["key"] == key),
            "{key} should be a local range on the main graph"
        );
    }
    for key in [
        "requirement_review",
        "change_approval",
        "rectification",
        "production_incident",
    ] {
        assert!(
            main_flow["edges"]
                .as_array()
                .unwrap()
                .iter()
                .any(|edge| edge["kind"] == "return"),
            "{key} should support return"
        );
    }
    let requirements_view = template_detail["draft"]["views"]
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["key"] == "requirements")
        .unwrap();
    assert!(
        requirements_view["fields"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["key"] == "disposition")
    );
    for key in [
        "initiatives",
        "tenders",
        "bids",
        "designs",
        "code_reviews",
        "closures",
    ] {
        assert!(
            template_detail["draft"]["views"]
                .as_array()
                .unwrap()
                .iter()
                .any(|view| view["key"] == key),
            "{key} view should exist"
        );
    }
    let validation = call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/validate"),
        json!({}),
        200,
    )
    .await
    .1;
    assert_eq!(validation["valid"], true, "{validation}");
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"研发模板项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = get(&app, &admin, "projects").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let flows = get(&app, &admin, &format!("projects/{project_id}/flows")).await;
    let requirement_flow = flows
        .as_array()
        .unwrap()
        .iter()
        .find(|flow| flow["key"] == "requirement_review")
        .expect("development template should include requirement_review");
    assert_eq!(requirement_flow["input_view"], "requirements");
    assert!(
        requirement_flow["manual_trigger_keys"]
            .as_array()
            .unwrap()
            .contains(&json!("manual_requirement_review"))
    );
    for key in [
        "defect_fix",
        "change_approval",
        "rectification",
        "release_approval",
        "acceptance_sign",
        "production_incident",
        "project_initiation",
        "tender_review",
        "bid_review",
        "contract_review",
        "design_review",
        "code_review",
        "closure_review",
    ] {
        assert!(
            flows
                .as_array()
                .unwrap()
                .iter()
                .any(|flow| flow["key"] == key)
        );
    }
    let views = get(&app, &admin, &format!("projects/{project_id}/views")).await;
    assert_eq!(views.as_array().unwrap().len(), 22);
    assert!(
        views
            .as_array()
            .unwrap()
            .iter()
            .all(|view| view.get("extensions").is_none())
    );
    let requirements_view = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/requirements"),
    )
    .await;
    assert!(requirements_view.get("extensions").is_none());
    for path in [
        format!("projects/{project_id}/extensions/project_overview?view=milestones"),
        format!("projects/{project_id}/extensions/iteration_board?view=tasks"),
        format!("projects/{project_id}/extensions/verification_release?view=tests"),
        format!("projects/{project_id}/extensions/requirement_change?view=requirements"),
        format!("projects/{project_id}/extensions/batch_acceptance?view=acceptances"),
        format!("projects/{project_id}/extensions/contract_performance?view=contracts"),
    ] {
        call(&app, &admin, "GET", &path, Value::Null, 404).await;
    }
    let (_, requirement) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/requirements/records"),
        json!({"title":"支持批量导出","data":{"source":"客户"}}),
        200,
    )
    .await;
    let record_id = requirement["record_id"].as_str().unwrap().to_string();
    let stale = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/checks"),
        json!({"target":"release_approval","record_id":record_id}),
        422,
    )
    .await;
    assert_eq!(stale.1["message"], "未知的检查目标");
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/requirement_review/instances"),
        json!({"record_ids":[record_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let task_id = started["task_ids"][0].as_str().unwrap().to_string();
    assert_eq!(started["current_node"], "requirement_draft");
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":record_id,"expected_record_revision":revision}),
        200,
    )
    .await
    .1;
    assert_eq!(submitted["current_node"], "requirement_approve");
    let approve_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{record_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    // 去掉扩展校验后，需求审批不再要求提前登记费用、工期和确认凭证。
    let approved = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":record_id,"expected_record_revision":revision}),
        200,
    )
    .await
    .1;
    assert_eq!(approved["instance_status"], "completed");
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    assert_eq!(instance["status"], "completed");
    let (_, unreviewed) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/requirements/records"),
        json!({"title":"未评审需求","data":{"source":"客户"}}),
        200,
    )
    .await;
    let unreviewed_id = unreviewed["record_id"].as_str().unwrap().to_string();
    // 需求引用不再以需求是否通过评审作为前置校验。
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tasks/records"),
        json!({"title":"提前派发任务","data":{"requirement":unreviewed_id,"iteration":"S3"}}),
        200,
    )
    .await;
    // 交付不再要求批次和已签收验收单，取消也不再要求确认字段。
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{unreviewed_id}"),
        json!({"expected_revision":1,"data":{"disposition":"已交付"}}),
        200,
    )
    .await;
    let acceptance = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/acceptances/records"),
        json!({"title":"可写签收","data":{"batch":"B1","signed":true,"items":"验收项","remark":"客户确认"}}),
        200,
    )
    .await
    .1;
    let acceptance_id = acceptance["record_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{acceptance_id}"),
        json!({"expected_revision":1,"data":{"remark":"改写"}}),
        200,
    )
    .await;
    // 与扩展无关的付款触发字段仍由服务端维护。
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/payments/records"),
        json!({"title":"伪造付款","data":{"batch":"B9","node":"验收款","amount":1,
            "condition":"单条签收","triggered":true}}),
        422,
    )
    .await;
    let defect = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/defects/records"),
        json!({"title":"已关闭缺陷","data":{"build":"100","severity":"一般"}}),
        200,
    )
    .await
    .1;
    let defect_id = defect["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/defect_fix/instances"),
        json!({"record_ids":[defect_id]}),
        200,
    )
    .await
    .1;
    let defect_instance = started["instance_id"].as_str().unwrap().to_string();
    let fix_task = started["task_ids"][0].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{fix_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":defect_id,"expected_record_revision":1}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{defect_instance}"),
    )
    .await;
    let code_review_id = detail["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["view_key"] == "code_reviews")
        .expect("defect code review should be mapped")["record_id"]
        .as_str()
        .unwrap()
        .to_string();
    let test_id = detail["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["view_key"] == "tests")
        .expect("defect test case should be mapped")["record_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (code_draft_task, code_draft_version) =
        task_by_node(&app, &admin, &project_id, &defect_instance, "code_draft")
            .await
            .expect("code review task should start after fixing");
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{code_draft_task}/actions"),
        json!({"action":"submit","expected_task_version":code_draft_version,
            "record_id":code_review_id,"expected_record_revision":1}),
        200,
    )
    .await;
    let (test_case_task, test_case_version) = task_by_node(
        &app,
        &admin,
        &project_id,
        &defect_instance,
        "test_case_prepare",
    )
    .await
    .expect("test case task should start after fixing");
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{test_case_task}/actions"),
        json!({"action":"submit","expected_task_version":test_case_version,
            "record_id":test_id,"expected_record_revision":1}),
        200,
    )
    .await;
    sqlx::query("UPDATE records SET data=data||'{\"result\":\"通过\"}'::jsonb, revision=revision+1 WHERE id=$1")
        .bind(Uuid::parse_str(&code_review_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let code_review_revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{code_review_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let (code_approve_task, code_approve_version) =
        task_by_node(&app, &admin, &project_id, &defect_instance, "code_approve")
            .await
            .expect("code approval task should start");
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{code_approve_task}/actions"),
        json!({"action":"approve","expected_task_version":code_approve_version,
            "record_id":code_review_id,"expected_record_revision":code_review_revision}),
        200,
    )
    .await;
    let detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{defect_instance}"),
    )
    .await;
    let build_id = detail["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["view_key"] == "builds")
        .expect("defect build should be mapped")["record_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (build_task, build_version) =
        task_by_node(&app, &admin, &project_id, &defect_instance, "build_ready")
            .await
            .expect("build task should start after code approval and cases");
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{build_task}/actions"),
        json!({"action":"submit","expected_task_version":build_version,
            "record_id":build_id,"expected_record_revision":1}),
        200,
    )
    .await;
    let test_revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{test_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let (retest_task, retest_version) =
        task_by_node(&app, &admin, &project_id, &defect_instance, "test_retest")
            .await
            .expect("retest task should start");
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{retest_task}/actions"),
        json!({"action":"submit","expected_task_version":retest_version,
            "record_id":test_id,"expected_record_revision":test_revision}),
        200,
    )
    .await;
    let defect_revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{defect_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let (verify_task, verify_version) =
        task_by_node(&app, &admin, &project_id, &defect_instance, "verify_defect")
            .await
            .expect("defect verification task should start");
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{verify_task}/actions"),
        json!({"action":"approve","expected_task_version":verify_version,
            "record_id":defect_id,"expected_record_revision":defect_revision}),
        200,
    )
    .await;
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/defect_fix/instances"),
        json!({"record_ids":[defect_id]}),
        409,
    )
    .await
    .1;
    assert_eq!(blocked["message"], "已关闭缺陷不能重新派发");
    let work_order = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/work_orders/records"),
        json!({"title":"未关闭工单","data":{"environment":"生产","severity":"高"}}),
        200,
    )
    .await
    .1;
    let work_order_id = work_order["record_id"].as_str().unwrap().to_string();
    let preview = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/checks"),
        json!({"target":"archive"}),
        200,
    )
    .await
    .1;
    assert_eq!(preview["allowed"], false);
    assert!(
        preview["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["message"] == "仍有 1 条工单未关闭")
    );
    sqlx::query("UPDATE records SET status='approved' WHERE id=$1")
        .bind(Uuid::parse_str(&work_order_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    // The closure stage has its own approval gate and also blocks archive.
    let closure = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/closures/records"),
        json!({"title":"阶段结项","data":{"contract_checked":false,
            "acceptance_checked":false,"payment_checked":false,
            "warranty_checked":false,"work_order_checked":false,"summary":"复盘"}}),
        200,
    )
    .await
    .1;
    let closure_id = closure["record_id"].as_str().unwrap().to_string();
    let closure_preview = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/checks"),
        json!({"target":"archive"}),
        200,
    )
    .await
    .1;
    assert_eq!(closure_preview["allowed"], false);
    assert!(
        closure_preview["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["message"]
                .as_str()
                .unwrap_or("")
                .contains("结项申请"))
    );
    let closure_started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/closure_review/instances"),
        json!({"record_ids":[closure_id]}),
        200,
    )
    .await
    .1;
    let closure_draft_task = closure_started["task_ids"][0].as_str().unwrap().to_string();
    let closure_submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{closure_draft_task}/actions"),
        json!({"action":"submit","expected_task_version":1,
            "record_id":closure_id,"expected_record_revision":1}),
        200,
    )
    .await
    .1;
    let closure_approve_task = closure_submitted["next_task_ids"][0]
        .as_str()
        .unwrap()
        .to_string();
    let closure_revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{closure_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{closure_approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,
            "record_id":closure_id,"expected_record_revision":closure_revision}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "结项需核对合同义务")
    );
    sqlx::query(
        "UPDATE records
         SET data=data||'{\"contract_checked\":true,\"acceptance_checked\":true,
           \"payment_checked\":true,\"warranty_checked\":true,
           \"work_order_checked\":true}'::jsonb, revision=revision+1
         WHERE id=$1",
    )
    .bind(Uuid::parse_str(&closure_id).unwrap())
    .execute(&owner)
    .await
    .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{closure_approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,
            "record_id":closure_id,"expected_record_revision":closure_revision+1}),
        200,
    )
    .await;
    let preview = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/checks"),
        json!({"target":"archive"}),
        200,
    )
    .await
    .1;
    assert_eq!(preview["allowed"], true);
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}"),
        json!({"archived":true}),
        200,
    )
    .await;
    let logs = get(&app, &admin, &format!("audit-logs?project={project_id}")).await;
    assert!(!logs.as_array().unwrap().is_empty());
    assert!(logs.as_array().unwrap().iter().all(|log| {
        let target = log["target"].as_str().unwrap_or("");
        target == project_id
            || target.starts_with(&format!("{project_id}/"))
            || target.starts_with(&format!("{project_id} "))
    }));
}
