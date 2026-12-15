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
    for key in [
        "requirement_review",
        "change_approval",
        "rectification",
        "production_incident",
    ] {
        let flow = template_detail["draft"]["flows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|flow| flow["key"] == key)
            .unwrap();
        assert!(
            flow["edges"]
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
    let milestones = views
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["key"] == "milestones")
        .expect("development template should include milestones");
    assert!(
        milestones["extensions"]
            .as_array()
            .unwrap()
            .contains(&json!("project_overview"))
    );
    let overview = get(
        &app,
        &admin,
        &format!("projects/{project_id}/extensions/project_overview?view=milestones"),
    )
    .await;
    assert_eq!(overview["view_key"], "milestones");
    assert!(
        overview["views"]
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["key"] == "milestones")
    );
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tasks/records"),
        json!({"title":"迭代任务","data":{"iteration":"S1"}}),
        200,
    )
    .await;
    let board = get(
        &app,
        &admin,
        &format!("projects/{project_id}/extensions/iteration_board?view=tasks"),
    )
    .await;
    assert_eq!(board["view_key"], "tasks");
    assert_eq!(board["can_update"], true);
    assert!(board["columns"].as_array().unwrap().iter().any(|column| {
        column["name"] == "S1"
            && column["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|record| record["title"] == "迭代任务")
    }));
    let cycle_a = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tasks/records"),
        json!({"title":"循环任务A","data":{"iteration":"S2"}}),
        200,
    )
    .await
    .1;
    let cycle_b = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tasks/records"),
        json!({"title":"循环任务B","data":{"iteration":"S2"}}),
        200,
    )
    .await
    .1;
    let cycle_a_id = cycle_a["record_id"].as_str().unwrap().to_string();
    let cycle_b_id = cycle_b["record_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{cycle_a_id}/links"),
        json!({"to_record_id":cycle_b_id,"kind":"depends"}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/records/{cycle_b_id}/links"),
        json!({"to_record_id":cycle_a_id,"kind":"depends"}),
        200,
    )
    .await;
    let board = get(
        &app,
        &admin,
        &format!("projects/{project_id}/extensions/iteration_board?view=tasks"),
    )
    .await;
    assert!(
        board["cycles"]
            .as_array()
            .unwrap()
            .contains(&json!(["循环任务A", "循环任务B"]))
    );
    let unreviewed = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/requirements/records"),
        json!({"title":"未评审需求","data":{"source":"客户"}}),
        200,
    )
    .await
    .1;
    let unreviewed_id = unreviewed["record_id"].as_str().unwrap().to_string();
    let early = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tasks/records"),
        json!({"title":"提前派发任务","data":{"requirement":unreviewed_id,"iteration":"S3"}}),
        422,
    )
    .await
    .1;
    assert!(
        early["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| error["message"] == "对应需求引用的需求尚未通过评审")
    );
    sqlx::query("UPDATE records SET status='approved' WHERE id=$1")
        .bind(Uuid::parse_str(&unreviewed_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tasks/records"),
        json!({"title":"提前派发任务","data":{"requirement":unreviewed_id,"iteration":"S3"}}),
        200,
    )
    .await;
    for (view, title, data) in [
        (
            "tests",
            "回归用例",
            json!({"build":"100","environment":"测试","result":"通过"}),
        ),
        (
            "defects",
            "阻塞缺陷",
            json!({"build":"100","severity":"阻塞"}),
        ),
        (
            "releases",
            "发布申请",
            json!({"build":"100","environment":"生产","approved":true}),
        ),
    ] {
        call(
            &app,
            &admin,
            "POST",
            &format!("projects/{project_id}/views/{view}/records"),
            json!({"title":title,"data":data}),
            200,
        )
        .await;
    }
    let verification = get(
        &app,
        &admin,
        &format!("projects/{project_id}/extensions/verification_release?view=tests"),
    )
    .await;
    let build = verification["builds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|build| build["build"] == "100")
        .expect("build 100 should be summarized");
    assert_eq!(build["total_tests"], 1);
    assert_eq!(build["passed"], 1);
    assert_eq!(build["blocking_defects"], 1);
    assert_eq!(build["release_count"], 1);
    assert_eq!(build["approved_release"], true);
    assert_eq!(build["allowed"], false);
    assert!(
        build["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "阻塞缺陷 1")
    );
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
    sqlx::query("UPDATE records SET data = data - 'cost' WHERE id=$1")
        .bind(Uuid::parse_str(&record_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":record_id,"expected_record_revision":revision}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "需求未登记费用")
    );
    sqlx::query("UPDATE records SET data = data || '{\"cost\":100}'::jsonb WHERE id=$1")
        .bind(Uuid::parse_str(&record_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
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
    let created = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/requirements/records"),
        json!({"title":"扩展需求","data":{"effort_days":2,"cost":100,"confirmed":true,"confirmation":"附件A"}}),
        200,
    )
    .await
    .1;
    let extension_record = created["record_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{extension_record}"),
        json!({"expected_revision":1,"data":{"effort_days":3,"cost":100,"confirmed":true,"confirmation":"附件A"}}),
        200,
    )
    .await;
    let report = get(
        &app,
        &admin,
        &format!("projects/{project_id}/extensions/requirement_change?view=requirements"),
    )
    .await;
    let item = report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["title"] == "扩展需求")
        .expect("requirement should be listed");
    assert_eq!(item["confirmed"], true);
    assert_eq!(item["confirmation"], "附件A");
    assert_eq!(item["cost"].as_f64(), Some(100.0));
    assert!(
        item["changed_fields"]
            .as_array()
            .unwrap()
            .contains(&json!("effort_days"))
    );
    let release_rows = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/releases/records"),
    )
    .await;
    let release_id = release_rows["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["title"] == "发布申请")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let first_acceptance = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/acceptances/records"),
        json!({"title":"首批验收","data":{"batch":"B1","signed":false,"release":release_id,
            "items":"月报汇总","leftovers":"无","recheck_date":"2026-01-01","remark":"客户确认"}}),
        200,
    )
    .await
    .1;
    // Signed is system-maintained: simulate a previously completed approval.
    sqlx::query("UPDATE records SET data=data||'{\"signed\":true}'::jsonb WHERE id=$1")
        .bind(Uuid::parse_str(first_acceptance["record_id"].as_str().unwrap()).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    // Generic record creation must not forge the workflow-maintained sign-off.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/acceptances/records"),
        json!({"title":"伪造签收","data":{"batch":"B9","signed":true}}),
        422,
    )
    .await;
    let batches = get(
        &app,
        &admin,
        &format!("projects/{project_id}/extensions/batch_acceptance?view=acceptances"),
    )
    .await;
    let batch = batches["batches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|batch| batch["batch"] == "B1")
        .expect("batch B1 should be summarized");
    assert_eq!(batch["total"], 1);
    assert_eq!(batch["signed"], 1);
    assert_eq!(batch["items"][0]["release_title"], "发布申请");
    assert_eq!(batch["items"][0]["items"], "月报汇总");
    let acceptance = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/acceptances/records"),
        json!({"title":"第二批验收","data":{"batch":"B2","signed":false,
            "items":"部门导出","leftovers":"无","recheck_date":"2026-02-01"}}),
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
        json!({"expected_revision":1,"data":{"signed":true}}),
        422,
    )
    .await;
    // Payment triggering is likewise server-maintained.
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
    let plan = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/payments/records"),
        json!({"title":"B2 验收付款","data":{"batch":"B2","node":"验收款","amount":100,
            "condition":"全批签收","triggered":false}}),
        200,
    )
    .await
    .1;
    let plan_id = plan["record_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{plan_id}"),
        json!({"expected_revision":1,"data":{"triggered":true}}),
        422,
    )
    .await;
    let pending_acceptance = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/acceptances/records"),
        json!({"title":"第二批待签","data":{"batch":"B2","signed":false,"items":"部门导出回执",
            "leftovers":"","recheck_date":"","remark":"客户确认"}}),
        200,
    )
    .await
    .1;
    let pending_acceptance_id = pending_acceptance["record_id"]
        .as_str()
        .unwrap()
        .to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/acceptance_sign/instances"),
        json!({"record_ids":[acceptance_id]}),
        200,
    )
    .await
    .1;
    let acceptance_task = started["task_ids"][0].as_str().unwrap().to_string();
    sqlx::query(
        "UPDATE records
         SET data = (data || '{\"leftovers\":\"部门导出文件名缺月份\"}'::jsonb) - 'recheck_date' - 'remark'
         WHERE id=$1",
    )
    .bind(Uuid::parse_str(&acceptance_id).unwrap())
    .execute(&owner)
    .await
    .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{acceptance_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":acceptance_id,"expected_record_revision":1}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "附条件签收缺少复验日期")
    );
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "附条件签收缺少书面依据")
    );
    sqlx::query(
        "UPDATE records
         SET data = data || '{\"leftovers\":\"\",\"recheck_date\":\"2026-02-01\",\"remark\":\"客户确认\"}'::jsonb
         WHERE id=$1",
    )
    .bind(Uuid::parse_str(&acceptance_id).unwrap())
    .execute(&owner)
    .await
    .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{acceptance_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":acceptance_id,"expected_record_revision":1}),
        200,
    )
    .await;
    let signed = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{acceptance_id}"),
    )
    .await;
    assert_eq!(signed["data"]["signed"], true);
    let signed_revision = signed["revision"].as_i64().unwrap();
    let blocked = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{acceptance_id}"),
        json!({"expected_revision":signed_revision,"data":{"remark":"改写"}}),
        409,
    )
    .await
    .1;
    assert_eq!(blocked["message"], "已签收验收单不可修改，请新建增补批次");
    let blocked = call(
        &app,
        &admin,
        "DELETE",
        &format!("projects/{project_id}/records/{acceptance_id}"),
        Value::Null,
        409,
    )
    .await
    .1;
    assert_eq!(blocked["message"], "已签收验收单不可删除");
    let plans = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/payments/records"),
    )
    .await;
    let plan = plans["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == plan_id.as_str())
        .unwrap();
    assert_eq!(plan["data"]["triggered"], false);
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/acceptance_sign/instances"),
        json!({"record_ids":[pending_acceptance_id]}),
        200,
    )
    .await
    .1;
    let pending_task = started["task_ids"][0].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{pending_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":pending_acceptance_id,"expected_record_revision":1}),
        200,
    )
    .await;
    let plans = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/payments/records"),
    )
    .await;
    let plan = plans["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == plan_id.as_str())
        .unwrap();
    assert_eq!(plan["data"]["triggered"], true);
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{plan_id}"),
        json!({"expected_revision":2,"data":{"settled":true}}),
        200,
    )
    .await;
    let cancel_attempt = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{unreviewed_id}"),
        json!({"expected_revision":1,"data":{"disposition":"已取消"}}),
        422,
    )
    .await
    .1;
    assert!(
        cancel_attempt["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| error["message"] == "取消需求必须登记批准凭证")
    );
    assert!(
        cancel_attempt["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| error["message"] == "取消需求必须确认")
    );
    assert!(
        cancel_attempt["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| error["message"] == "取消需求必须核对已合并代码")
    );
    assert!(
        cancel_attempt["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| error["message"] == "取消需求必须登记共用接口回归结果")
    );
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{unreviewed_id}"),
        json!({"expected_revision":1,"data":{"disposition":"已取消",
            "cancel_approval":"审批邮件","cancel_confirmed":true,
            "cancel_code_checked":true,"cancel_switch_checked":true,
            "cancel_shared_retained":true,"cancel_regression":"R2 回归通过"}}),
        200,
    )
    .await;
    let early_delivery = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{unreviewed_id}"),
        json!({"expected_revision":2,"data":{"disposition":"已交付"}}),
        422,
    )
    .await
    .1;
    assert!(
        early_delivery["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| error["message"] == "已交付需求必须绑定批次")
    );
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{unreviewed_id}"),
        json!({"expected_revision":2,"data":{"batch":"B2","disposition":"已交付",
            "effort_days":2,"cost":100,"confirmed":true,"confirmation":"客户确认"}}),
        200,
    )
    .await;
    let release = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/releases/records"),
        json!({"title":"待审批发布","data":{"build":"100","environment":"生产","approved":false}}),
        200,
    )
    .await
    .1;
    let release_record_id = release["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/release_approval/instances"),
        json!({"record_ids":[release_record_id]}),
        200,
    )
    .await
    .1;
    let check_task = started["task_ids"][0].as_str().unwrap().to_string();
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{check_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":release_record_id,"expected_record_revision":1}),
        200,
    )
    .await
    .1;
    let approve_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{release_record_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":release_record_id,"expected_record_revision":revision}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "阻塞缺陷 1")
    );
    let first_change = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/changes/records"),
        json!({"title":"首个变更","data":{"baseline":"R2 第1版","requirement":record_id,"confirmed":true,"confirmation":"合同附件A"}}),
        200,
    )
    .await
    .1;
    let first_change_id = first_change["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/change_approval/instances"),
        json!({"record_ids":[first_change_id]}),
        200,
    )
    .await
    .1;
    let draft_task = started["task_ids"][0].as_str().unwrap().to_string();
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":first_change_id,"expected_record_revision":1}),
        200,
    )
    .await
    .1;
    let approve_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{first_change_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":first_change_id,"expected_record_revision":revision}),
        200,
    )
    .await;
    let second_change = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/changes/records"),
        json!({"title":"同版并发变更","data":{"baseline":"R2 第1版","requirement":record_id,"confirmed":true,"confirmation":"合同附件A"}}),
        200,
    )
    .await
    .1;
    let second_change_id = second_change["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/change_approval/instances"),
        json!({"record_ids":[second_change_id]}),
        200,
    )
    .await
    .1;
    let draft_task = started["task_ids"][0].as_str().unwrap().to_string();
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{draft_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":second_change_id,"expected_record_revision":1}),
        200,
    )
    .await
    .1;
    let approve_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{second_change_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":second_change_id,"expected_record_revision":revision}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "同一基线与需求已有 1 个已批准变更")
    );
    sqlx::query("UPDATE records SET data = data - 'confirmed' - 'confirmation' WHERE id=$1")
        .bind(Uuid::parse_str(&second_change_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":second_change_id,"expected_record_revision":revision}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "变更未经双方确认")
    );
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "变更缺少确认凭证")
    );
    sqlx::query("UPDATE records SET status='approved' WHERE id=$1")
        .bind(Uuid::parse_str(&release_id).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tests/records"),
        json!({"title":"构建 50 测试","data":{"build":"50","environment":"测试","result":"通过"}}),
        200,
    )
    .await;
    let old_release = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/releases/records"),
        json!({"title":"旧构建发布","data":{"build":"50","environment":"生产","approved":false}}),
        200,
    )
    .await
    .1;
    let old_release_id = old_release["record_id"].as_str().unwrap().to_string();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/release_approval/instances"),
        json!({"record_ids":[old_release_id]}),
        200,
    )
    .await
    .1;
    let check_task = started["task_ids"][0].as_str().unwrap().to_string();
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{check_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":old_release_id,"expected_record_revision":1}),
        200,
    )
    .await
    .1;
    let approve_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{old_release_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let blocked = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":old_release_id,"expected_record_revision":revision}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "目标环境 生产 已有更新构建 100 获批")
    );
    let accepted_release = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/releases/records"),
        json!({"title":"客户确认发布","data":{"build":"200","environment":"生产","approved":false}}),
        200,
    )
    .await
    .1;
    let accepted_release_id = accepted_release["record_id"].as_str().unwrap().to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/tests/records"),
        json!({"title":"构建 200 测试","data":{"build":"200","environment":"测试","result":"通过"}}),
        200,
    )
    .await;
    let customer_acceptance = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/acceptances/records"),
        json!({"title":"客户验收","data":{"batch":"B3","signed":false,"items":"回归",
            "leftovers":"","recheck_date":"","remark":"客户签字","release":accepted_release_id}}),
        200,
    )
    .await
    .1;
    sqlx::query("UPDATE records SET data=data||'{\"signed\":true}'::jsonb WHERE id=$1")
        .bind(Uuid::parse_str(customer_acceptance["record_id"].as_str().unwrap()).unwrap())
        .execute(&owner)
        .await
        .unwrap();
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/release_approval/instances"),
        json!({"record_ids":[accepted_release_id]}),
        200,
    )
    .await
    .1;
    let check_task = started["task_ids"][0].as_str().unwrap().to_string();
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{check_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":accepted_release_id,"expected_record_revision":1}),
        200,
    )
    .await
    .1;
    let approve_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{accepted_release_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let approved = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{approve_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":accepted_release_id,"expected_record_revision":revision}),
        200,
    )
    .await
    .1;
    assert_eq!(approved["instance_status"], "completed");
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
    let fix_task = started["task_ids"][0].as_str().unwrap().to_string();
    let submitted = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{fix_task}/actions"),
        json!({"action":"submit","expected_task_version":1,"record_id":defect_id,"expected_record_revision":1}),
        200,
    )
    .await
    .1;
    let verify_task = submitted["next_task_ids"][0].as_str().unwrap().to_string();
    let revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{defect_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{verify_task}/actions"),
        json!({"action":"approve","expected_task_version":1,"record_id":defect_id,"expected_record_revision":revision}),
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
    let contract_record = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/views/contracts/records"),
        json!({"title":"主合同","data":{"amount":1000,"receivable":800,"received":500,
            "stage":"履行中","obligations":"尾款未收","due_date":"2026-12-31","voucher":"发票1",
            "handover":"客户已接收","warranty_until":"2099-12-31"}}),
        200,
    )
    .await
    .1;
    let contract_record_id = contract_record["record_id"].as_str().unwrap().to_string();
    let contracts = get(
        &app,
        &admin,
        &format!("projects/{project_id}/extensions/contract_performance?view=contracts"),
    )
    .await;
    assert_eq!(contracts["total_amount"].as_f64(), Some(1000.0));
    assert_eq!(contracts["total_receivable"].as_f64(), Some(800.0));
    assert_eq!(contracts["total_received"].as_f64(), Some(500.0));
    assert_eq!(contracts["total_outstanding"].as_f64(), Some(300.0));
    let contract = contracts["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["title"] == "主合同")
        .expect("contract should be listed");
    assert_eq!(contract["outstanding"].as_f64(), Some(300.0));
    assert_eq!(contract["obligations"], "尾款未收");
    assert_eq!(contract["voucher"], "发票1");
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
            .any(|blocker| blocker["message"] == "合同「主合同」尚未完成履约")
    );
    let blocked = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}"),
        json!({"archived":true}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "合同「主合同」尚未完成履约")
    );
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{contract_record_id}"),
        json!({"expected_revision":1,"data":{"amount":1000,"receivable":800,"received":800,
            "stage":"完成","obligations":"","due_date":"2026-12-31","voucher":"发票1"}}),
        200,
    )
    .await;
    let blocked = call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}"),
        json!({"archived":true}),
        409,
    )
    .await
    .1;
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker == "合同「主合同」质保未到期")
    );
    call(
        &app,
        &admin,
        "PATCH",
        &format!("projects/{project_id}/records/{contract_record_id}"),
        json!({"expected_revision":2,"data":{"warranty_until":null}}),
        200,
    )
    .await;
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
