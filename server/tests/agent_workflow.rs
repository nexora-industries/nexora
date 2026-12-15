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
async fn agent_node_reads_knowledge_creates_records_and_starts_authorized_flow() {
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
    let code = format!("ag{}", Uuid::new_v4().simple());
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"智能体流程测试","administrator":{"name":"管理员","username":"chen"}}),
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
        "providers",
        json!({"name":"模拟供应商","kind":"mock","base_url":"http://mock.local","credential_ref":"ref"}),
        200,
    )
    .await;
    let provider_id = get(&app, &admin, "providers").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"模拟模型","identifier":"mock-agent"}),
        200,
    )
    .await;
    let model_id = get(&app, &admin, "models").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("models/{model_id}/prices"),
        json!({"input_price":0.002,"output_price":0.006}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "knowledge-bases",
        json!({"name":"活动知识库","description":"活动物料"}),
        200,
    )
    .await;
    let base_id = get(&app, &admin, "knowledge-bases").await[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        &app,
        &admin,
        "POST",
        &format!("knowledge-bases/{base_id}/documents"),
        json!({"name":"物料手册","content":"活动需要准备展台、海报和礼品。展台需提前两天安装。"}),
        200,
    )
    .await;

    async fn agent(
        app: &Router,
        admin: &str,
        name: &str,
        model: &str,
        base: &str,
        cost: f64,
    ) -> String {
        call(
            app,
            admin,
            "POST",
            "agents",
            json!({"name":name,"description":"流程节点智能体"}),
            200,
        )
        .await;
        let id = get(app, admin, "agents")
            .await
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["name"] == name)
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        call(
            app,
            admin,
            "PATCH",
            &format!("agents/{id}"),
            json!({"definition":{"model_id":model,"prompt":"根据活动生成物料清单",
                "tools":["search_knowledge","create_record","start_flow"],
                "knowledge_base_ids":[base],"limits":{"max_tokens":100000,"max_cost":cost,"currency":"CNY"},
                "output_schema":null}}),
            200,
        )
        .await;
        id
    }
    let agent_id = agent(&app, &admin, "物料助手", &model_id, &base_id, 100.0).await;
    let budget_agent = agent(&app, &admin, "预算不足助手", &model_id, &base_id, 0.0).await;
    let schema_agent = agent(&app, &admin, "结构校验助手", &model_id, &base_id, 100.0).await;
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{schema_agent}"),
        json!({"definition":{
            "model_id":model_id,
            "prompt":"生成结构化输出",
            "tools":[],
            "knowledge_base_ids":[],
            "limits":{"max_tokens":100000,"max_cost":100.0,"currency":"CNY"},
            "output_schema":{"type":"object","properties":{"x":{"type":"integer","minimum":10,"maximum":5}}}
        }}),
        200,
    )
    .await;

    let mut draft = get(&app, &admin, &format!("templates/{template_id}")).await["draft"].clone();
    draft["flows"].as_array_mut().unwrap().push(json!({
        "key":"agent_flow","name":"智能体物料流程","start":"agent_draft",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[
            {"key":"agent_draft","name":"智能体生成清单","mode":"direct","terminal":false,
             "executor":{"type":"agent","agent":agent_id},
             "views":[
               {"view":"activity","actions":["view"],"scope":"input"},
               {"view":"materials","actions":["create","submit"],"scope":"input"}
             ]},
            {"key":"review","name":"审核清单","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"materials","actions":["view","approve"],"scope":"input"}]}
        ],
        "edges":[{"from":"agent_draft","to":"review","kind":"normal"}]
    }));
    draft["flows"].as_array_mut().unwrap().push(json!({
        "key":"followup_flow","name":"智能体发起的跟进流程","start":"followup_review",
        "input":{"view":"materials","required":true,"multiple":false},
        "nodes":[{"key":"followup_review","name":"跟进审核","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"materials","actions":["view","approve"],"scope":"input"}]}],
        "edges":[]
    }));
    draft["flows"].as_array_mut().unwrap().push(json!({
        "key":"budget_flow","name":"预算不足流程","start":"budget_agent",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{"key":"budget_agent","name":"预算不足智能体","mode":"direct","terminal":true,
             "executor":{"type":"agent","agent":budget_agent},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]}],
        "edges":[]
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"manual_agent_flow","name":"手动发起智能体流程","type":"manual",
        "target_flow":"agent_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"agent_followup","name":"智能体发起跟进","type":"agent",
        "target_flow":"followup_flow","enabled":true,"agents":[agent_id],
        "inputs":{"materials":["$event.record_id"]}
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"manual_budget_flow","name":"手动发起预算流程","type":"manual",
        "target_flow":"budget_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }));
    draft["flows"].as_array_mut().unwrap().push(json!({
        "key":"schema_flow","name":"结构校验流程","start":"schema_node",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{"key":"schema_node","name":"结构校验节点","mode":"direct","terminal":true,
             "executor":{"type":"agent","agent":schema_agent},
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]}],
        "edges":[]
    }));
    draft["triggers"].as_array_mut().unwrap().push(json!({
        "key":"manual_schema_flow","name":"手动发起结构流程","type":"manual",
        "target_flow":"schema_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }));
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
        json!({"name":"智能体项目","template_id":template_id}),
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
        json!({"title":"年度活动","data":{}}),
        200,
    )
    .await;
    let activity_id = activity["record_id"].as_str().unwrap().to_string();

    // Starting the flow runs the agent node synchronously, creates a materials record,
    // submits it, advances to the review task, and starts the authorized follow-up flow.
    let started = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/agent_flow/instances"),
        json!({"record_ids":[activity_id],"inputs":{}}),
        200,
    )
    .await
    .1;
    let instance_id = started["instance_id"].as_str().unwrap().to_string();
    let instance = get(
        &app,
        &admin,
        &format!("projects/{project_id}/instances/{instance_id}"),
    )
    .await;
    assert_eq!(instance["status"], "running");
    assert_eq!(instance["current_node"], "review");
    let materials = get(
        &app,
        &admin,
        &format!("projects/{project_id}/views/materials/records"),
    )
    .await;
    let material = materials["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|record| record["title"] == "年度活动清单")
        .expect("agent should create a materials record");
    assert_eq!(material["status"], "submitted");
    let material_id = material["id"].as_str().unwrap().to_string();

    let runs = get(&app, &admin, &format!("agents/{agent_id}/runs")).await;
    let run = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["status"] == "completed")
        .unwrap();
    assert_eq!(run["project_id"], project_id);
    assert!(run["cost"].as_f64().unwrap() > 0.0);
    let actions = run["output"]["actions"].as_array().unwrap();
    assert!(actions.contains(&json!("create_record:materials")));
    assert!(actions.contains(&json!("start_flow:followup_flow")));
    assert!(!run["output"]["knowledge"].as_array().unwrap().is_empty());

    let inbox = get(&app, &admin, "inbox").await;
    let pending = inbox["pending"].as_array().unwrap();
    assert!(pending.iter().any(|entry| {
        entry["task"]["flow_key"] == "agent_flow" && entry["task"]["node_key"] == "review"
    }));
    let followup = pending
        .iter()
        .find(|entry| entry["task"]["flow_key"] == "followup_flow")
        .expect("authorized agent trigger should start followup_flow");
    assert_eq!(followup["task"]["node_key"], "followup_review");
    let followup_instance = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            followup["task"]["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(
        followup_instance["inputs"],
        json!({"materials":["$event.record_id"]})
    );
    assert!(
        followup_instance["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|record| record["record_id"] == material_id.as_str())
    );

    // Budget failure leaves a visible failed task with a reason, and a person can take it over.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/budget_flow/instances"),
        json!({"record_ids":[activity_id],"inputs":{}}),
        200,
    )
    .await;
    let inbox = get(&app, &admin, "inbox").await;
    let failed = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["task"]["flow_key"] == "budget_flow")
        .expect("failed budget task should be visible");
    assert_eq!(failed["task"]["status"], "failed");
    assert_eq!(failed["task"]["failure_reason"], "智能体预算不足");
    assert!(
        failed["task"]["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("takeover"))
    );
    assert!(
        failed["task"]["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("transfer"))
    );
    assert!(
        failed["task"]["allowed_actions"]
            .as_array()
            .unwrap()
            .contains(&json!("terminate"))
    );
    let task_id = failed["task"]["id"].as_str().unwrap().to_string();
    let task_version = failed["task"]["version"].as_i64().unwrap();
    let taken = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({"action":"takeover","expected_task_version":task_version}),
        200,
    )
    .await
    .1;
    assert_eq!(taken["status"], "claimed");
    let activity_detail = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{activity_id}"),
    )
    .await;
    let activity_revision = activity_detail["revision"].as_i64().unwrap();
    let completed = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{task_id}/actions"),
        json!({
            "action":"submit",
            "expected_task_version":taken["task_version"],
            "record_id":activity_id,
            "expected_record_revision":activity_revision
        }),
        200,
    )
    .await
    .1;
    assert_eq!(completed["instance_status"], "completed");

    // Invalid structured output keeps the draft, fails the task and does not advance the node.
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/flows/schema_flow/instances"),
        json!({"record_ids":[activity_id],"inputs":{}}),
        200,
    )
    .await;
    let inbox = get(&app, &admin, "inbox").await;
    let schema_failed = inbox["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["task"]["flow_key"] == "schema_flow")
        .expect("structured-output failure should leave a failed task");
    assert_eq!(schema_failed["task"]["status"], "failed");
    assert!(
        schema_failed["task"]["failure_reason"]
            .as_str()
            .unwrap()
            .starts_with("结构化输出无效")
    );
    let schema_instance = get(
        &app,
        &admin,
        &format!(
            "projects/{project_id}/instances/{}",
            schema_failed["task"]["instance_id"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(schema_instance["status"], "running");
    assert_eq!(schema_instance["current_node"], "schema_node");
    let runs = get(&app, &admin, &format!("agents/{schema_agent}/runs")).await;
    let failed_run = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["status"] == "failed")
        .expect("invalid structured output should record a failed run");
    assert_eq!(failed_run["output"]["draft"], json!({"x":10}));
    // A failed agent task can be reassigned to a person and completed manually.
    let members = get(&app, &admin, "member-options").await;
    let admin_membership = members
        .as_array()
        .unwrap()
        .iter()
        .find(|member| member["username"] == "chen")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let schema_task = schema_failed["task"]["id"].as_str().unwrap().to_string();
    let transferred = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{schema_task}/actions"),
        json!({
            "action":"transfer",
            "expected_task_version":schema_failed["task"]["version"],
            "assignee_membership_id":admin_membership
        }),
        200,
    )
    .await
    .1;
    assert_eq!(transferred["status"], "claimed");
    let activity_revision = get(
        &app,
        &admin,
        &format!("projects/{project_id}/records/{activity_id}"),
    )
    .await["revision"]
        .as_i64()
        .unwrap();
    let schema_completed = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{project_id}/tasks/{schema_task}/actions"),
        json!({
            "action":"submit",
            "expected_task_version":transferred["task_version"],
            "record_id":activity_id,
            "expected_record_revision":activity_revision
        }),
        200,
    )
    .await
    .1;
    assert_eq!(schema_completed["instance_status"], "completed");

    // Publishing fixes the current agent version; later edits do not change published nodes.
    let agent_version = get(&app, &admin, &format!("agents/{agent_id}")).await["version"]
        .as_i64()
        .unwrap();
    call(
        &app,
        &admin,
        "POST",
        &format!("templates/{template_id}/publish"),
        Value::Null,
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent_id}"),
        json!({"definition":{
            "model_id":model_id,
            "prompt":"更新后的提示词",
            "tools":["search_knowledge","create_record","start_flow"],
            "knowledge_base_ids":[base_id],
            "limits":{"max_tokens":100000,"max_cost":100.0,"currency":"CNY"},
            "output_schema":null
        }}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"发布快照项目","template_id":template_id}),
        200,
    )
    .await;
    let published_project = get(&app, &admin, "projects")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|project| project["name"] == "发布快照项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, published_activity) = call(
        &app,
        &admin,
        "POST",
        &format!("projects/{published_project}/views/activity/records"),
        json!({"title":"发布活动","data":{}}),
        200,
    )
    .await;
    call(
        &app,
        &admin,
        "POST",
        &format!("projects/{published_project}/flows/agent_flow/instances"),
        json!({"record_ids":[published_activity["record_id"]],"inputs":{}}),
        200,
    )
    .await;
    let runs = get(&app, &admin, &format!("agents/{agent_id}/runs")).await;
    let published_run = runs
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["project_id"] == published_project.as_str())
        .expect("published project should run the fixed agent version");
    assert_eq!(published_run["agent_version"], agent_version);
}
