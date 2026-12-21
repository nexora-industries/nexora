//! End-to-end backend coverage for 降本增效.
//! Run with:
//!   NEXORA_TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/nexora_cost_test \
//!     cargo test --locked --test cost_efficiency -- --test-threads=1

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use chrono::NaiveDate;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

async fn raw_call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    headers: &[(&str, &str)],
) -> (u16, String, Value) {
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
    let status = res.status().as_u16();
    let token = res
        .headers()
        .get(header::SET_COOKIE)
        .map(|h| h.to_str().unwrap().split(';').next().unwrap().to_owned())
        .unwrap_or_default();
    let bytes = to_bytes(res.into_body(), 8 * 1024 * 1024).await.unwrap();
    (
        status,
        token,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

async fn call(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    expect: u16,
) -> (String, Value) {
    let (status, token, value) = raw_call(app, cookie, method, path, body, &[]).await;
    assert_eq!(
        status, expect,
        "{method} {path} expected {expect}, got {status}: {value}"
    );
    (token, value)
}

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await.1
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

struct Fixture {
    app: Router,
    pool: PgPool,
    owner: PgPool,
    admin: String,
    admin_id: String,
    tenant: String,
    project: String,
}

async fn fixture(prefix: &str) -> Fixture {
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
    let app = nexora::app(pool.clone(), false);
    let platform = login(&app, "atlas", "lin").await;
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let code = format!("{prefix}{suffix}");
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"降本测试租户","administrator":{"name":"成本管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    let me = get(&app, &admin, "me").await;
    let admin_id = me["membership_id"].as_str().unwrap().to_string();
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "软件研发")
        .expect("seeded development template")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, project) = call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"降本测试项目","template_id":template_id}),
        200,
    )
    .await;
    Fixture {
        app,
        pool,
        owner,
        admin,
        admin_id,
        tenant: code,
        project: project["project_id"].as_str().unwrap().to_string(),
    }
}

async fn create_record(app: &Router, cookie: &str, project: &str, title: &str) -> String {
    let (_, created) = call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/views/requirements/records"),
        json!({"title":title,"data":{}}),
        200,
    )
    .await;
    created["record_id"].as_str().unwrap().to_string()
}

async fn create_batch(
    app: &Router,
    cookie: &str,
    project: &str,
    name: &str,
    start: &str,
    end: &str,
) -> String {
    let (_, batch) = call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/costs/batches"),
        json!({"name":name,"started_at":start,"completed_at":end}),
        200,
    )
    .await;
    batch["id"].as_str().unwrap().to_string()
}

async fn add_unit(
    app: &Router,
    cookie: &str,
    project: &str,
    batch: &str,
    record: &str,
    start: &str,
    end: &str,
    first_pass: bool,
) {
    call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/costs/batches/{batch}/units"),
        json!({
            "record_id":record,"state":"completed","started_at":start,"completed_at":end,
            "first_pass":first_pass,"first_conclusion_at":end,"confirmed_version":"v1"
        }),
        200,
    )
    .await;
}

async fn add_cost_entry(app: &Router, cookie: &str, project: &str, body: Value) -> String {
    let (_, result) = call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/costs/entries"),
        body,
        200,
    )
    .await;
    assert_eq!(result["inserted"], true, "{result}");
    result["entry_id"].as_str().unwrap().to_string()
}

async fn submit_confirmed_time(
    app: &Router,
    cookie: &str,
    project: &str,
    batch: &str,
    record: Option<&str>,
    work_date: &str,
    minutes: i64,
    kind: &str,
    reason: &str,
) -> String {
    let mut body = json!({
        "work_date":work_date,"minutes":minutes,"kind":kind,"role_key":"developer","role_name":"开发",
        "batch_id":batch,"notes":"集成测试工时"
    });
    if kind == "rework" {
        body["rework_reason"] = json!(reason);
    }
    if let Some(record) = record {
        body["record_id"] = json!(record);
    }
    let (_, submitted) = call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/costs/time-entries"),
        body,
        200,
    )
    .await;
    let id = submitted["id"].as_str().unwrap().to_string();
    call(
        app,
        cookie,
        "POST",
        &format!("projects/{project}/costs/time-entries/{id}/confirm"),
        Value::Null,
        200,
    )
    .await;
    id
}

fn approx(actual: &Value, expected: f64) {
    let value = actual.as_f64().expect("numeric value");
    assert!(
        (value - expected).abs() < 0.01,
        "expected {expected}, got {value}"
    );
}

fn suggestion<'a>(items: &'a [Value], prefix: &str) -> &'a Value {
    items
        .iter()
        .find(|item| {
            item["signal_key"]
                .as_str()
                .is_some_and(|key| key.starts_with(prefix))
        })
        .unwrap_or_else(|| panic!("suggestion {prefix} missing in {items:?}"))
}

#[tokio::test]
async fn project_review_reproduces_cost_increase_and_rules() {
    let f = fixture("costreview").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;

    // Role rate effective before all work dates, and a configured unit basis.
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{}/labor-cost", f.admin_id),
        json!({"price":150,"currency":"CNY","unit":"小时","effective_from":"2025-12-01T00:00:00Z"}),
        200,
    )
    .await;
    call(
        app,
        admin,
        "PUT",
        &format!("projects/{project}/costs/settings"),
        json!({"delivery_unit":"需求","currency":"CNY","completion_scope":"effective_instance","revision":0}),
        200,
    )
    .await;

    let previous = create_batch(
        app,
        admin,
        project,
        "上一批",
        "2026-01-01T00:00:00Z",
        "2026-01-15T16:00:00Z",
    )
    .await;
    let current = create_batch(
        app,
        admin,
        project,
        "本批",
        "2026-01-16T00:00:00Z",
        "2026-01-31T16:00:00Z",
    )
    .await;

    let mut prev_records = Vec::new();
    for i in 0..18 {
        let record = create_record(app, admin, project, &format!("上一批需求 {}", i + 1)).await;
        add_unit(
            app,
            admin,
            project,
            &previous,
            &record,
            "2026-01-01T00:00:00Z",
            &format!("2026-01-05T{:02}:00:00Z", i % 5),
            i < 15,
        )
        .await;
        prev_records.push(record);
    }
    let mut cur_records = Vec::new();
    for i in 0..20 {
        let record = create_record(app, admin, project, &format!("本批需求 {}", i + 1)).await;
        add_unit(
            app,
            admin,
            project,
            &current,
            &record,
            "2026-01-16T00:00:00Z",
            &format!("2026-01-21T{:02}:00:00Z", 10 + i % 5),
            i < 12,
        )
        .await;
        cur_records.push(record);
    }

    // Previous: 100h labor (15,000), 2,000 model, 1,000 compute = 18,000.
    // Current: 120h labor (18,000), 3,200 model, 1,200 compute = 22,400.
    for i in 0..5 {
        submit_confirmed_time(
            app,
            admin,
            project,
            &previous,
            prev_records.get(i).map(String::as_str),
            "2026-01-10",
            if i == 0 { 660 } else { 1200 },
            "initial",
            "",
        )
        .await;
        submit_confirmed_time(
            app,
            admin,
            project,
            &current,
            cur_records.get(i).map(String::as_str),
            "2026-01-20",
            1080,
            "initial",
            "",
        )
        .await;
    }
    // Current rework: 30h, of which 18h over six records share one cause.
    submit_confirmed_time(
        app,
        admin,
        project,
        &previous,
        Some(&prev_records[0]),
        "2026-01-11",
        270,
        "rework",
        "缺少边界场景",
    )
    .await;
    submit_confirmed_time(
        app,
        admin,
        project,
        &previous,
        Some(&prev_records[1]),
        "2026-01-11",
        270,
        "rework",
        "缺少边界场景",
    )
    .await;
    for i in 0..6 {
        submit_confirmed_time(
            app,
            admin,
            project,
            &current,
            Some(&cur_records[i]),
            "2026-01-21",
            180,
            "rework",
            "缺少边界场景",
        )
        .await;
    }
    for i in 6..9 {
        submit_confirmed_time(
            app,
            admin,
            project,
            &current,
            Some(&cur_records[i]),
            "2026-01-22",
            240,
            "rework",
            "需求变更",
        )
        .await;
    }

    add_cost_entry(app, admin, project, json!({
        "category":"model","description":"上一批模型调用","occurred_at":"2026-01-12T12:00:00Z",
        "batch_id":previous,"currency":"CNY","amount":2000,"status":"usage","unit":"tokens",
        "detail":{"input_tokens":14400000,"cache_hit_input_tokens":2880000,"output_tokens":1000000,
            "model_name":"用例生成助手","usage_source":"actual","purpose":"main"}
    })).await;
    add_cost_entry(app, admin, project, json!({
        "category":"model","description":"本批模型调用","occurred_at":"2026-01-22T12:00:00Z",
        "batch_id":current,"currency":"CNY","amount":3200,"status":"usage","unit":"tokens",
        "detail":{"input_tokens":28000000,"cache_hit_input_tokens":2800000,"output_tokens":2000000,
            "model_name":"用例生成助手 v2","usage_source":"actual","purpose":"main"}
    })).await;
    add_cost_entry(app, admin, project, json!({
        "category":"compute","description":"上一批构建资源","occurred_at":"2026-01-12T12:00:00Z",
        "batch_id":previous,"currency":"CNY","amount":1000,"status":"usage","unit":"小时","quantity":50
    })).await;
    add_cost_entry(app, admin, project, json!({
        "category":"compute","description":"本批构建资源","occurred_at":"2026-01-22T12:00:00Z",
        "batch_id":current,"currency":"CNY","amount":1200,"status":"usage","unit":"小时","quantity":60
    })).await;

    let overview = get(
        app,
        admin,
        &format!(
            "projects/{project}/costs/overview?batch_id={current}&compare_batch_id={previous}"
        ),
    )
    .await;
    assert_eq!(overview["currency"], "CNY");
    assert_eq!(overview["period"]["kind"], "batch");
    assert_eq!(overview["metrics"]["delivered"], 20);
    assert_eq!(overview["metrics"]["previous_delivered"], 18);
    approx(&overview["metrics"]["total"], 22400.0);
    approx(&overview["metrics"]["previous_total"], 18000.0);
    approx(&overview["metrics"]["unit_cost"], 1120.0);
    approx(&overview["metrics"]["previous_unit_cost"], 1000.0);
    approx(&overview["metrics"]["unit_delta_pct"], 12.0);
    approx(&overview["metrics"]["first_pass_rate"], 0.60);
    approx(&overview["metrics"]["previous_first_pass_rate"], 0.833333);
    approx(&overview["metrics"]["rework_minutes"], 1800.0);

    let decomposition = &overview["decomposition"];
    assert_eq!(decomposition["comparable"], true, "{decomposition}");
    approx(&decomposition["total_delta"], 4400.0);
    approx(&decomposition["volume_effect"], 2000.0);
    approx(&decomposition["unit_effect"], 2400.0);
    let labor = decomposition["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "labor")
        .unwrap();
    approx(&labor["delta"], 3000.0);
    approx(&labor["volume_effect"], 1666.666654);
    approx(&labor["unit_effect"], 1333.333346);
    assert_eq!(
        overview["data_quality"]["complete"], true,
        "{}",
        overview["data_quality"]
    );

    let categories = overview["categories"].as_array().unwrap();
    let model = categories.iter().find(|row| row["key"] == "model").unwrap();
    approx(&model["amount"], 3200.0);
    approx(&model["unit_amount"], 160.0);
    approx(&model["unit_delta_pct"], 44.0);
    let labor_cat = categories.iter().find(|row| row["key"] == "labor").unwrap();
    approx(&labor_cat["amount"], 18000.0);
    approx(&labor_cat["unit_delta"], 66.666667);

    let suggestions = overview["suggestions"].as_array().unwrap();
    let rework = suggestion(suggestions, "rework:");
    assert_eq!(rework["evidence"]["reason"], "缺少边界场景");
    assert_eq!(rework["evidence"]["affected_records"], 6);
    assert_eq!(rework["evidence"]["current_rework_minutes"], 1080);
    approx(&rework["expected_benefit_min"], 4.0);
    approx(&rework["expected_benefit_max"], 7.0);
    let agent = suggestion(suggestions, "agent_input:");
    approx(&agent["evidence"]["previous_tokens_per_delivery"], 800000.0);
    approx(&agent["evidence"]["current_tokens_per_delivery"], 1400000.0);
    approx(&agent["evidence"]["current_cache_hit_rate"], 0.10);

    let breakdown = get(
        app,
        admin,
        &format!("projects/{project}/costs/breakdown?batch_id={current}&compare_batch_id={previous}&group_by=category"),
    )
    .await;
    assert!(
        breakdown["rows"].as_array().unwrap().len() >= 3,
        "{breakdown}"
    );
    let entries = get(
        app,
        admin,
        &format!("projects/{project}/costs/entries?batch_id={current}&limit=100"),
    )
    .await;
    assert!(
        entries["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["category"] == "model")
    );

    let batches = get(
        app,
        admin,
        &format!("projects/{project}/costs/batches?currency=CNY"),
    )
    .await;
    let current_row = batches["batches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == current.as_str())
        .unwrap();
    approx(&current_row["unit_cost"], 1120.0);
    approx(&current_row["delivery_cost"], 22400.0);
    assert_eq!(current_row["first_pass_total"], 20);
}

async fn with_headers(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    headers: &[(&str, &str)],
    expect: u16,
) -> Value {
    let (status, _, value) = raw_call(app, cookie, method, path, body, headers).await;
    assert_eq!(status, expect, "{method} {path} -> {status}: {value}");
    value
}

async fn second_project(f: &Fixture, name: &str) -> String {
    let templates = get(&f.app, &f.admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let (_, project) = call(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":name,"template_id":template_id}),
        200,
    )
    .await;
    project["project_id"].as_str().unwrap().to_string()
}

fn node_id_by_key<'a>(value: &'a Value, key: &str) -> &'a str {
    value["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["node_key"] == key)
        .unwrap_or_else(|| panic!("node {key} missing"))["id"]
        .as_str()
        .unwrap()
}

#[tokio::test]
async fn time_import_dedupe_and_correction_keep_only_confirmed_version() {
    let f = fixture("costtime").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{}/labor-cost", f.admin_id),
        json!({"price":150,"currency":"CNY","unit":"小时","effective_from":"2025-12-01T00:00:00Z"}),
        200,
    )
    .await;
    let batch = create_batch(
        app,
        admin,
        project,
        "工时校正批",
        "2026-01-01T00:00:00Z",
        "2026-01-31T16:00:00Z",
    )
    .await;
    let (_, manual) = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/time-entries"),
        json!({"work_date":"2026-01-12","minutes":120,"kind":"initial","role_key":"developer",
            "role_name":"开发","batch_id":batch,"notes":"手填 2 小时"}),
        200,
    )
    .await;
    let manual_id = manual["id"].as_str().unwrap().to_string();
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/time-entries/{manual_id}/confirm"),
        Value::Null,
        200,
    )
    .await;
    let import_body = json!({"entries":[{
        "external_id":"jira-worklog-1001","source_system":"jira","membership_id":f.admin_id,
        "work_date":"2026-01-12","minutes":120,"kind":"initial","role_key":"developer","role_name":"开发",
        "batch_id":batch,"notes":"导入同一条开发工时"
    }]});
    let imported = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/time-entries/import"),
        import_body.clone(),
        200,
    )
    .await
    .1;
    assert_eq!(imported["inserted"], 1);
    assert_eq!(imported["needs_review"], 1, "{imported}");
    assert_eq!(imported["results"][0]["needs_review"], true);
    assert!(
        imported["results"][0]["duplicate_candidates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|id| id == manual_id.as_str())
    );
    let duplicate = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/time-entries/import"),
        import_body,
        200,
    )
    .await
    .1;
    assert_eq!(duplicate["duplicates"], 1);
    let corrected = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/time-entries/{manual_id}/correct"),
        json!({"minutes":90,"reason":"核对任务记录后更正为 1.5 小时"}),
        200,
    )
    .await
    .1;
    assert_eq!(corrected["minutes"], 90);
    assert_eq!(corrected["status"], "confirmed");
    assert_eq!(corrected["superseded_id"], manual_id.as_str());

    let listed = get(
        app,
        admin,
        &format!("projects/{project}/costs/time-entries?batch_id={batch}&limit=100"),
    )
    .await;
    let rows = listed["entries"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|row| row["status"] == "superseded" && row["minutes"] == 120),
        "{listed}"
    );
    assert!(
        rows.iter()
            .any(|row| row["status"] == "submitted" && row["minutes"] == 120),
        "{listed}"
    );
    assert!(
        rows.iter()
            .any(|row| row["status"] == "confirmed" && row["minutes"] == 90),
        "{listed}"
    );

    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?batch_id={batch}"),
    )
    .await;
    approx(&overview["metrics"]["total"], 225.0);
    approx(&overview["categories"][0]["amount"], 225.0);
    assert_eq!(overview["data_quality"]["submitted_labor_count"], 1);
    assert_eq!(overview["metrics"]["labor_minutes"], 90);
}

#[tokio::test]
async fn allocation_returns_only_authorised_share_and_never_the_original_bill() {
    let f = fixture("costalloc").await;
    let app = &f.app;
    let admin = &f.admin;
    let project_a = &f.project;
    let project_b = second_project(&f, "分摊目标项目").await;
    let entry = add_cost_entry(app, admin, project_a, json!({
        "category":"other","source_system":"vendor","source_line_id":"shared-build-2026-02",
        "description":"双方共享的构建账单","occurred_at":"2026-02-10T08:00:00Z","currency":"CNY",
        "amount":120,"status":"verified","unit":"次","quantity":1
    })).await;
    let allocated = call(
        app,
        admin,
        "POST",
        &format!("projects/{project_a}/costs/entries/{entry}/allocate"),
        json!({"basis":"实测构建占用 3:1","rule_version":"v1","allocations":[
            {"project_id":project_a,"weight":3},{"project_id":project_b,"weight":1}
        ]}),
        200,
    )
    .await
    .1;
    let shares = allocated["allocations"].as_array().unwrap();
    approx(
        &shares
            .iter()
            .find(|row| row["project_id"] == project_a.as_str())
            .unwrap()["amount"],
        90.0,
    );
    approx(
        &shares
            .iter()
            .find(|row| row["project_id"] == project_b.as_str())
            .unwrap()["amount"],
        30.0,
    );
    assert_eq!(allocated["unallocated"], 0.0);

    let overview_a = get(
        app,
        admin,
        &format!("projects/{project_a}/costs/overview?from=2026-02-01&to=2026-02-28&currency=CNY"),
    )
    .await;
    approx(&overview_a["metrics"]["total"], 90.0);
    let overview_b = get(
        app,
        admin,
        &format!("projects/{project_b}/costs/overview?from=2026-02-01&to=2026-02-28&currency=CNY"),
    )
    .await;
    approx(&overview_b["metrics"]["total"], 30.0);
    let entries_a = get(
        app,
        admin,
        &format!("projects/{project_a}/costs/entries?from=2026-02-01&to=2026-02-28&currency=CNY"),
    )
    .await;
    let rows = entries_a["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{entries_a}");
    approx(&rows[0]["amount"], 90.0);
    assert_eq!(rows[0]["allocated_share"], true);
    assert!(rows[0]["unit_price"].is_null());
    assert!(rows[0]["detail"].as_object().unwrap().is_empty());
    let serialized = entries_a.to_string();
    assert!(
        !serialized.contains(&project_b),
        "the other project id leaked: {serialized}"
    );
    assert_eq!(rows[0]["currency"], "CNY");
    // The allocation cannot be applied a second time.
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project_a}/costs/entries/{entry}/allocate"),
        json!({"basis":"重复分摊","allocations":[
            {"project_id":project_a,"weight":1},{"project_id":project_b,"weight":1}
        ]}),
        409,
    )
    .await;
}

#[tokio::test]
async fn critical_path_simulation_reproduces_zero_two_and_three_hour_variants() {
    let f = fixture("costsim").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let key = "提测-2026-02-01";
    let first = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/timeline/nodes"),
        json!({"instance_key":key,"nodes":[
            {"node_key":"check","name":"必需检查","kind":"check","position":1,
             "earliest_start":"2026-02-01T01:00:00Z","started_at":"2026-02-01T01:00:00Z",
             "finished_at":"2026-02-01T07:00:00Z","reducible_minutes":240,"reducible_kind":"queue",
             "reduction_label":"消除 4 小时构建排队"},
            {"node_key":"review","name":"必需评审","kind":"review","position":2,
             "earliest_start":"2026-02-01T01:00:00Z","started_at":"2026-02-01T01:00:00Z",
             "finished_at":"2026-02-01T09:00:00Z","reducible_minutes":180,"reducible_kind":"response",
             "reduction_label":"评审响应提前 3 小时，后续复核历时不变"}
        ]}),
        200,
    )
    .await
    .1;
    let check_id = node_id_by_key(&first, "check").to_string();
    let review_id = node_id_by_key(&first, "review").to_string();
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/timeline/nodes"),
        json!({"instance_key":key,"node_key":"gate","name":"提测条件","kind":"gate","position":3,
            "depends_on":[check_id,review_id],"earliest_start":"2026-02-01T01:00:00Z",
            "started_at":"2026-02-01T09:00:00Z","finished_at":"2026-02-01T09:00:00Z","is_target":true}),
        200,
    )
    .await;
    let result = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/simulations"),
        json!({"instance_key":key}),
        200,
    )
    .await
    .1;
    assert_eq!(result["valid"], true, "{result}");
    assert_eq!(result["baseline_finish"], "2026-02-01T09:00:00Z");
    let variants = result["variants"].as_array().unwrap();
    let check_variant = variants
        .iter()
        .find(|v| v["node_id"] == check_id.as_str())
        .unwrap();
    assert_eq!(check_variant["advance_minutes"], 0);
    let review_variant = variants
        .iter()
        .find(|v| v["node_id"] == review_id.as_str())
        .unwrap();
    assert_eq!(review_variant["advance_minutes"], 120);
    let combined = variants
        .iter()
        .find(|v| {
            v["label"]
                .as_str()
                .is_some_and(|label| label.contains("同时调整") || label.contains("全部"))
        })
        .expect("combined variant");
    assert_eq!(combined["advance_minutes"], 180);
    assert_eq!(result["critical_node_names"].as_array().unwrap().len(), 2);

    // A node whose recorded start cannot be reproduced from visible
    // dependencies must not produce an advance estimate.
    let incomplete = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/timeline/nodes"),
        json!({"instance_key":"隐藏依赖","node_key":"gate","name":"提测条件","kind":"gate",
            "earliest_start":"2026-02-01T01:00:00Z","started_at":"2026-02-01T03:00:00Z",
            "finished_at":"2026-02-01T03:00:00Z","is_target":true}),
        200,
    )
    .await
    .1;
    assert_eq!(incomplete["nodes"][0]["node_key"], "gate");
    let invalid = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/simulations"),
        json!({"instance_key":"隐藏依赖"}),
        200,
    )
    .await
    .1;
    assert_eq!(invalid["valid"], false, "{invalid}");
    assert!(invalid["variants"].as_array().unwrap().is_empty());
    assert!(invalid["advance_minutes"].is_null());
}

#[tokio::test]
async fn carryover_is_adjusted_by_late_backfill_and_counts_one_delivered_unit() {
    let f = fixture("costcarry").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let record = create_record(app, admin, project, "跨批结转需求").await;
    let batch_a = create_batch(
        app,
        admin,
        project,
        "A 批",
        "2026-01-01T00:00:00Z",
        "2026-01-20T23:59:59Z",
    )
    .await;
    let batch_b = create_batch(
        app,
        admin,
        project,
        "B 批",
        "2026-01-21T00:00:00Z",
        "2026-02-15T23:59:59Z",
    )
    .await;
    add_unit(
        app,
        admin,
        project,
        &batch_b,
        &record,
        "2026-02-01T00:00:00Z",
        "2026-02-10T00:00:00Z",
        true,
    )
    .await;
    add_cost_entry(
        app,
        admin,
        project,
        json!({
            "category":"other","description":"A 批已发生投入","occurred_at":"2026-01-10T08:00:00Z",
            "batch_id":batch_a,"record_id":record,"currency":"CNY","amount":600,"status":"verified"
        }),
    )
    .await;
    add_cost_entry(
        app,
        admin,
        project,
        json!({
            "category":"other","description":"B 批追加投入","occurred_at":"2026-02-05T08:00:00Z",
            "batch_id":batch_b,"record_id":record,"currency":"CNY","amount":400,"status":"verified"
        }),
    )
    .await;
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/carryovers"),
        json!({"record_id":record,"from_batch_id":batch_a,"to_batch_id":batch_b,
            "transferred_at":"2026-01-18T00:00:00Z","cumulative_amount":600,"currency":"CNY",
            "voucher_ref":"结转单-001"}),
        200,
    )
    .await;
    // Until now B should see 600 carried in plus its own 400.
    let before = get(
        app,
        admin,
        &format!("projects/{project}/costs/batches?currency=CNY"),
    )
    .await;
    let b_before = before["batches"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["id"] == batch_b.as_str())
        .unwrap()
        .clone();
    approx(&b_before["delivery_cost"], 1000.0);
    approx(&b_before["unit_cost"], 1000.0);
    // A late invoice for work performed before the transfer (dated 2026-01-12)
    // recomputes the carry-over chain without duplicating the ledger.
    add_cost_entry(
        app,
        admin,
        project,
        json!({
            "category":"other","description":"A 批迟到补录","occurred_at":"2026-01-12T08:00:00Z",
            "batch_id":batch_a,"record_id":record,"currency":"CNY","amount":50,"status":"verified"
        }),
    )
    .await;
    let after = get(
        app,
        admin,
        &format!("projects/{project}/costs/batches?currency=CNY"),
    )
    .await;
    let rows = after["batches"].as_array().unwrap();
    let a = rows.iter().find(|b| b["id"] == batch_a.as_str()).unwrap();
    let b = rows.iter().find(|b| b["id"] == batch_b.as_str()).unwrap();
    approx(&a["attributed_amount"], 650.0);
    approx(&a["delivery_cost"], 0.0);
    approx(&b["attributed_amount"], 400.0);
    approx(&b["incoming_carryover"], 650.0);
    approx(&b["delivery_cost"], 1050.0);
    approx(&b["unit_cost"], 1050.0);
    assert_eq!(b["delivered"], 1);
    assert_eq!(b["first_pass_total"], 1);
}

#[tokio::test]
async fn verified_benefit_requires_complete_evidence_and_can_reopen_without_losing_history() {
    let f = fixture("costimprove").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let create_body = json!({
        "signal_key":"rework:test-signal","category":"rework","title":"补齐边界场景，减少返工",
        "summary":"本批 6 条需求返工 18 小时","evidence":{"affected_records":6,"minutes":1080},
        "assumptions":{"avoidable_ratio_max":0.5},"expected_benefit_min":4,"expected_benefit_max":7,
        "benefit_unit":"hours","benefit_currency":"CNY","effort":"增加 2 小时核对","risk":"可能遗漏",
        "scope":"下一批同类需求","owner_membership_id":f.admin_id,"review_date":"2026-04-01",
        "baseline_snapshot":{"rework_minutes":1080,"delivered":20},"stop_condition":"出现新遗漏即暂停",
        "idempotency_key":"improve-key-1"
    });
    let created = with_headers(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements"),
        create_body.clone(),
        &[("Idempotency-Key", "improve-key-1")],
        200,
    )
    .await;
    let id = created["improvement"]["id"].as_str().unwrap().to_string();
    assert_eq!(created["improvement"]["status"], "trial");
    assert_eq!(created["duplicate"], false);
    let repeated = with_headers(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements"),
        create_body.clone(),
        &[("Idempotency-Key", "improve-key-1")],
        200,
    )
    .await;
    assert_eq!(repeated["duplicate"], true);
    assert_eq!(repeated["improvement"]["id"], id.as_str());
    let mut same_signal = create_body.clone();
    same_signal["idempotency_key"] = json!("another-key");
    same_signal["evidence"] = json!({"affected_records":7});
    let deduped = with_headers(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements"),
        same_signal,
        &[("Idempotency-Key", "another-key")],
        200,
    )
    .await;
    assert_eq!(deduped["duplicate"], true);
    assert_eq!(deduped["improvement"]["id"], id.as_str());
    assert_eq!(deduped["improvement"]["evidence"]["affected_records"], 7);

    let invalid = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements/{id}/reviews"),
        json!({"conclusion":"verified","outcome":"retain","quality_passed":false,"data_complete":true,
            "comparison_available":true,"verified_amount":900,"period_start":"2026-01-01",
            "period_end":"2026-01-31","note":"质量观察未完成","current_snapshot":{}}),
        422,
    )
    .await;
    assert_eq!(invalid.1["code"], "invalid_input");
    let verified = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements/{id}/reviews"),
        json!({"conclusion":"verified","outcome":"retain","quality_passed":true,"data_complete":true,
            "comparison_available":false,"direct_evidence":true,"verified_amount":900,
            "period_start":"2026-01-01","period_end":"2026-01-31","note":"有直接证据",
            "current_snapshot":{"net_saved":900}}),
        200,
    )
    .await
    .1;
    assert_eq!(verified["status"], "ended");
    assert_eq!(verified["improvement"]["conclusion"], "verified");
    let detail = get(
        app,
        admin,
        &format!("projects/{project}/costs/improvements/{id}"),
    )
    .await;
    assert_eq!(detail["reviews"].as_array().unwrap().len(), 1);
    assert_eq!(detail["improvement"]["conclusion"], "verified");

    let reopened = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements/{id}/reopen"),
        json!({"reason":"迟到账单改变了净收益结论"}),
        200,
    )
    .await
    .1;
    assert_eq!(reopened["improvement"]["status"], "review");
    assert_eq!(reopened["improvement"]["conclusion"], "pending");
    let detail = get(
        app,
        admin,
        &format!("projects/{project}/costs/improvements/{id}"),
    )
    .await;
    let reviews = detail["reviews"].as_array().unwrap();
    assert_eq!(reviews.len(), 2, "{detail}");
    let previous = reviews
        .iter()
        .find(|review| review["conclusion"] == "verified")
        .expect("verified review preserved");
    approx(&previous["verified_amount"], 900.0);
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-01-01&to=2026-01-31"),
    )
    .await;
    approx(&overview["improvement_summary"]["verified_total"], 0.0);
}

#[tokio::test]
async fn resource_sync_is_incremental_and_uses_snapshot_rate() {
    let f = fixture("costsync").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let tenant: Uuid = sqlx::query_scalar("SELECT tenant_id FROM memberships WHERE id=$1::uuid")
        .bind(&f.admin_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    // Per-resource cost is configured from the resources page/API, not from
    // /costs/settings. Other resources keep their own independent cost.
    let created_pool = call(
        app,
        admin,
        "POST",
        "resource-pools",
        json!({"name":"同步测试池","kind":"docker","cost_price":25,"cost_currency":"CNY","cost_unit":"小时"}),
        200,
    )
    .await
    .1;
    let pool_id = created_pool["pool_id"].as_str().unwrap().to_string();
    let pool = Uuid::parse_str(&pool_id).unwrap();
    let job = Uuid::new_v4();
    let job_started = chrono::Utc::now();
    let job_day: NaiveDate =
        sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
            .fetch_one(&f.owner)
            .await
            .unwrap();
    sqlx::query("INSERT INTO jobs(id,tenant_id,project_id,pool_id,kind,status,created_at,started_at,completed_at,attempts)
        VALUES($1,$2,$3::uuid,$4,'image-build','completed',$5,$6,$7,1)")
        .bind(job)
        .bind(tenant)
        .bind(project)
        .bind(pool)
        .bind(job_started - chrono::Duration::hours(1))
        .bind(job_started)
        .bind(job_started + chrono::Duration::hours(2))
        .execute(&f.owner)
        .await
        .unwrap();
    let pools = get(app, admin, "resource-pools").await;
    let pool_row = pools
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == pool_id)
        .expect("created pool missing");
    approx(&pool_row["cost_price"], 25.0);
    assert_eq!(pool_row["cost_currency"], "CNY");
    assert_eq!(pool_row["cost_unit"], "小时");
    let first = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/sync"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(first["resource_inserted"], 1, "{first}");
    let second = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/sync"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(second["resource_inserted"], 0, "{second}");
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from={job_day}&to={job_day}&currency=CNY"),
    )
    .await;
    approx(&overview["metrics"]["total"], 50.0);
    let entries = get(
        app,
        admin,
        &format!("projects/{project}/costs/entries?from={job_day}&to={job_day}&currency=CNY"),
    )
    .await;
    let rows = entries["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{entries}");
    assert_eq!(rows[0]["source_system"], "resource_job");
    approx(&rows[0]["amount"], 50.0);
    assert_eq!(rows[0]["detail"]["queue_seconds"], 3600);
    assert_eq!(rows[0]["detail"]["billable_seconds"], 7200);
    let state = first["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["source"] == "resource_job")
        .unwrap();
    assert!(state["last_success_at"].is_string());
    assert_eq!(state["last_error"], "");
    // Updating the cost for this resource creates a new effective version and
    // does not rewrite the already captured job snapshot.
    call(
        app,
        admin,
        "PATCH",
        &format!("resource-pools/{pool_id}"),
        json!({"cost_price":30,"cost_currency":"CNY","cost_unit":"小时"}),
        200,
    )
    .await;
    let pools = get(app, admin, "resource-pools").await;
    let pool_row = pools
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == pool_id)
        .unwrap();
    approx(&pool_row["cost_price"], 30.0);
    let versions: (i64, i64) = sqlx::query_as(
        "SELECT count(*), count(*) FILTER (WHERE effective_to IS NOT NULL) FROM cost_rates
         WHERE kind='resource' AND rate_key=$1",
    )
    .bind(pool_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(versions, (2, 1));
    let overview_after = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from={job_day}&to={job_day}&currency=CNY"),
    )
    .await;
    approx(&overview_after["metrics"]["total"], 50.0);
}

#[tokio::test]
async fn runtime_sync_dedupes_model_receipts_and_keeps_failed_call_cost() {
    let f = fixture("costruntime").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let tenant_id: Uuid = sqlx::query_scalar("SELECT tenant_id FROM memberships WHERE id=$1::uuid")
        .bind(&f.admin_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let thread = Uuid::new_v4();
    let run = Uuid::new_v4();
    let call_ok = Uuid::new_v4();
    let call_failed = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,title,created_by)
                 VALUES($1,$2,'standalone',$3,'成本运行时测试',$4::uuid)",
    )
    .bind(thread)
    .bind(tenant_id)
    .bind(Uuid::new_v4())
    .bind(&f.admin_id)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_runs(id,tenant_id,thread_id,spec,status,created_by)
                 VALUES($1,$2,$3,'{\"model\":\"测试模型\"}'::jsonb,'completed',$4::uuid)",
    )
    .bind(run)
    .bind(tenant_id)
    .bind(thread)
    .bind(&f.admin_id)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query("INSERT INTO model_calls(id,tenant_id,run_id,step_no,client_request_id,status,
                 usage,cost,currency,created_at,finished_at)
                 VALUES($1,$2,$3,1,$4,'completed',
                   '{\"input_tokens\":1000000,\"cache_hit_input_tokens\":400000,\"output_tokens\":100000,\"usage_source\":\"actual\"}'::jsonb,
                   9.8,'CNY','2026-02-10T12:00:00Z','2026-02-10T12:00:02Z')")
        .bind(call_ok).bind(tenant_id).bind(run).bind(Uuid::new_v4())
        .execute(&f.owner).await.unwrap();
    sqlx::query(
        "INSERT INTO usage_entries(tenant_id,project_id,agent_run_id,input_tokens,
                 cache_hit_input_tokens,output_tokens,cost,currency,receipt_key)
                 VALUES($1,$2::uuid,$3,1000000,400000,100000,9.8,'CNY',$4)",
    )
    .bind(tenant_id)
    .bind(project)
    .bind(run)
    .bind(format!("agent-runtime:{call_ok}"))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query("INSERT INTO model_calls(id,tenant_id,run_id,step_no,client_request_id,status,
                 usage,cost,currency,created_at,finished_at,error_code)
                 VALUES($1,$2,$3,2,$4,'failed',
                   '{\"input_tokens\":200000,\"cache_hit_input_tokens\":0,\"output_tokens\":1000,\"usage_source\":\"estimated\"}'::jsonb,
                   2.0,'CNY','2026-02-10T12:05:00Z','2026-02-10T12:05:01Z','timeout')")
        .bind(call_failed).bind(tenant_id).bind(run).bind(Uuid::new_v4())
        .execute(&f.owner).await.unwrap();
    let first = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/sync"),
        Value::Null,
        200,
    )
    .await
    .1;
    // The completed call is attributed via its usage receipt. The failed
    // call has no usage row and therefore no project evidence: it must stay
    // at tenant level rather than being guessed into this project.
    assert_eq!(first["runtime_inserted"], 1, "{first}");
    let second = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/sync"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(second["runtime_inserted"], 0, "{second}");
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-02-10&to=2026-02-10&currency=CNY"),
    )
    .await;
    approx(&overview["metrics"]["total"], 9.8);
    approx(&overview["categories"][1]["amount"], 9.8);
    approx(&overview["metrics"]["model_input_tokens"], 1000000.0);
    let entries = get(
        app,
        admin,
        &format!("projects/{project}/costs/entries?from=2026-02-10&to=2026-02-10&currency=CNY"),
    )
    .await;
    let rows = entries["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    let ok = rows.iter().find(|row| row["status"] == "usage").unwrap();
    approx(&ok["amount"], 9.8);
    assert_eq!(ok["detail"]["call_id"], call_ok.to_string());

    let synced = nexora::worker::tick_cost_tenant(&f.pool, tenant_id)
        .await
        .unwrap();
    assert!(
        synced >= 1,
        "tenant-level failed call should be ingested at least once"
    );
    let tenant_overview = get(
        app,
        admin,
        "costs/overview?from=2026-02-10&to=2026-02-10&currency=CNY",
    )
    .await;
    approx(&tenant_overview["unallocated"]["amount"]["amount"], 2.0);
    assert_eq!(tenant_overview["unallocated"]["amount"]["count"], 1);
    assert_eq!(tenant_overview["unallocated"]["visible"], true);
    let unallocated_entry: (String, Option<String>, f64, Option<String>) = sqlx::query_as(
        "SELECT status,detail->>'result_state',amount::float8,detail->>'call_id'
         FROM cost_entries WHERE tenant_id=$1 AND project_id IS NULL AND detail->>'call_id'=$2",
    )
    .bind(tenant_id)
    .bind(call_failed.to_string())
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(unallocated_entry.0, "estimated");
    assert_eq!(unallocated_entry.1.as_deref(), Some("failed"));
    assert!((unallocated_entry.2 - 2.0).abs() < 0.0001);

    // 单次业务推理（model_calls.source='business'）进入同一成本账本，
    // 并在明细保留业务来源，不与任何 Agent Run 混淆。
    let business_call = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO model_calls(id,tenant_id,run_id,step_no,client_request_id,status,
           usage,cost,currency,source,business_module,business_ref,created_at,finished_at)
         VALUES($1,$2,NULL,0,$3,'completed',
           '{\"input_tokens\":1000,\"output_tokens\":200,\"usage_source\":\"actual\"}'::jsonb,
           1.25,'CNY','business','portrait','portrait:test',now(),now())",
    )
    .bind(business_call)
    .bind(tenant_id)
    .bind(Uuid::new_v4())
    .execute(&f.owner)
    .await
    .unwrap();
    let synced = nexora::worker::tick_cost_tenant(&f.pool, tenant_id)
        .await
        .unwrap();
    assert!(synced >= 1);
    let business_entry: (Option<Uuid>, Option<String>, f64, Option<String>) = sqlx::query_as(
        "SELECT project_id,detail->>'source',amount::float8,detail->>'business_module'
         FROM cost_entries WHERE tenant_id=$1 AND source_line_id=$2",
    )
    .bind(tenant_id)
    .bind(format!("model_call:{business_call}"))
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(business_entry.0, None);
    assert_eq!(business_entry.1.as_deref(), Some("business_model"));
    assert!((business_entry.2 - 1.25).abs() < 0.0001);
    assert_eq!(business_entry.3.as_deref(), Some("portrait"));
    // 重复同步幂等：同一调用只入账一次。
    nexora::worker::tick_cost_tenant(&f.pool, tenant_id)
        .await
        .unwrap();
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cost_entries WHERE tenant_id=$1 AND source_line_id=$2",
    )
    .bind(tenant_id)
    .bind(format!("model_call:{business_call}"))
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[tokio::test]
async fn cost_import_dedupes_same_receipt_and_flags_conflicting_amount() {
    let f = fixture("costconflict").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let item = json!({
        "category":"model","source_system":"gateway","source_line_id":"gw-call-001",
        "description":"网关模型调用回执","occurred_at":"2026-02-11T09:00:00Z","currency":"CNY",
        "status":"usage","amount":9.8,"unit":"tokens",
        "detail":{"input_tokens":1000000,"cache_hit_input_tokens":400000,"output_tokens":100000}
    });
    let first = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/entries/import"),
        json!({"entries":[item.clone()]}),
        200,
    )
    .await
    .1;
    assert_eq!(first["inserted"], 1, "{first}");
    let duplicate = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/entries/import"),
        json!({"entries":[item]}),
        200,
    )
    .await
    .1;
    assert_eq!(duplicate["duplicates"], 1, "{duplicate}");
    let mut conflicting = json!({
        "category":"model","source_system":"gateway","source_line_id":"gw-call-001",
        "description":"网关模型调用回执","occurred_at":"2026-02-11T09:00:00Z","currency":"CNY",
        "status":"usage","amount":12.0,"unit":"tokens",
        "detail":{"input_tokens":1000000,"cache_hit_input_tokens":400000,"output_tokens":100000}
    });
    conflicting["source_line_id"] = json!("gw-call-001");
    let conflict = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/entries/import"),
        json!({"entries":[conflicting]}),
        200,
    )
    .await
    .1;
    assert_eq!(conflict["conflicts"], 1, "{conflict}");
    assert_eq!(conflict["results"][0]["conflict"], true);
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-02-11&to=2026-02-11&currency=CNY"),
    )
    .await;
    approx(&overview["metrics"]["total"], 0.0);
    assert_eq!(overview["data_quality"]["unreconciled_count"], 1);
    assert_eq!(overview["data_quality"]["complete"], false);
}

#[tokio::test]
async fn cost_permissions_tenant_isolation_and_archived_read_only() {
    let f = fixture("costacl").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let role_name = format!("成本成员{suffix}");
    call(
        app,
        admin,
        "POST",
        "roles",
        json!({"name":role_name,"scope":"tenant"}),
        200,
    )
    .await;
    let role_id = get(app, admin, "roles")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["name"] == role_name.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","projects","cost"]}),
        200,
    )
    .await;
    let username = format!("member{suffix}");
    call(
        app,
        admin,
        "POST",
        "users",
        json!({"username":username,"name":"成本成员","password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let member_id = get(app, admin, "users")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == username.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{member_id}/roles"),
        json!({"role_ids":[role_id]}),
        200,
    )
    .await;
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/members"),
        json!({"membership_id":member_id,"role":"viewer"}),
        200,
    )
    .await;
    let member = login(app, &f.tenant, &username).await;
    let member_overview = get(app, &member, &format!("projects/{project}/costs/overview")).await;
    assert_eq!(member_overview["can_manage"], false);
    // A member without cost permission is denied, while the project owner
    // still sees the same project after the grant is revoked.
    call(
        app,
        admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","projects"]}),
        200,
    )
    .await;
    call(
        app,
        &member,
        "GET",
        &format!("projects/{project}/costs/overview"),
        Value::Null,
        403,
    )
    .await;
    call(
        app,
        &member,
        "GET",
        &format!("projects/{project}/costs/settings"),
        Value::Null,
        403,
    )
    .await;

    // A viewer with the analysis grant may submit their own time, but may
    // not create global costs, edit settings or allocate a shared bill.
    call(
        app,
        admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","projects","cost"]}),
        200,
    )
    .await;
    call(
        app,
        &member,
        "POST",
        &format!("projects/{project}/costs/time-entries"),
        json!({"work_date":"2026-01-12","minutes":30,"kind":"initial","role_key":"tester","role_name":"测试"}),
        200,
    )
    .await;
    call(
        app,
        &member,
        "POST",
        &format!("projects/{project}/costs/entries"),
        json!({"category":"other","description":"越权费用","amount":10,"status":"estimated"}),
        403,
    )
    .await;
    call(
        app,
        &member,
        "PUT",
        &format!("projects/{project}/costs/settings"),
        json!({"delivery_unit":"需求","currency":"CNY","revision":0}),
        403,
    )
    .await;
    let own = get(
        app,
        &member,
        &format!("projects/{project}/costs/time-entries"),
    )
    .await;
    assert_eq!(own["visibility"], "mine");
    assert_eq!(own["entries"].as_array().unwrap().len(), 1);
    let all = get(
        app,
        admin,
        &format!("projects/{project}/costs/time-entries"),
    )
    .await;
    assert_eq!(all["visibility"], "project");

    // Another tenant must not even learn that the project exists.
    let outsider = login(app, "pine", "zhou").await;
    call(
        app,
        &outsider,
        "GET",
        &format!("projects/{project}/costs/overview"),
        Value::Null,
        404,
    )
    .await;
    let portfolio = get(app, &outsider, "costs/overview").await;
    assert!(
        portfolio["projects"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != project.as_str())
    );

    // Archiving freezes analysis inputs for writes while preserving reads.
    sqlx::query("UPDATE projects SET archived=true WHERE id=$1::uuid")
        .bind(project)
        .execute(&f.owner)
        .await
        .unwrap();
    let archived = get(app, admin, &format!("projects/{project}/costs/overview")).await;
    assert_eq!(archived["archived"], true);
    assert_eq!(archived["can_manage"], false);
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/entries"),
        json!({"category":"other","description":"归档后写入","amount":10,"status":"estimated"}),
        409,
    )
    .await;
    call(
        app,
        admin,
        "PUT",
        &format!("projects/{project}/costs/settings"),
        json!({"delivery_unit":"需求","currency":"CNY","revision":0}),
        409,
    )
    .await;
}

async fn get_text(app: &Router, cookie: &str, path: &str) -> (u16, String, String) {
    let request = Request::builder()
        .method("GET")
        .uri(format!("/api/v1/{path}"))
        .header(header::COOKIE, cookie)
        .body(Body::empty())
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let disposition = response
        .headers()
        .get(header::CONTENT_DISPOSITION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        content_type,
        format!("{disposition}\n{}", String::from_utf8_lossy(&bytes)),
    )
}

#[tokio::test]
async fn budgets_only_report_usage_when_period_currency_and_category_match() {
    let f = fixture("costbudget").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{}/labor-cost", f.admin_id),
        json!({"price":150,"currency":"CNY","unit":"小时","effective_from":"2025-12-01T00:00:00Z"}),
        200,
    )
    .await;
    let batch = create_batch(
        app,
        admin,
        project,
        "三月批",
        "2026-03-01T00:00:00Z",
        "2026-03-31T15:00:00Z",
    )
    .await;
    let mut time = json!({
        "work_date":"2026-03-10","minutes":600,"kind":"initial","role_key":"budget-dev",
        "role_name":"开发","batch_id":batch
    });
    time["kind"] = json!("initial");
    let (_, submitted) = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/time-entries"),
        time,
        200,
    )
    .await;
    let tid = submitted["id"].as_str().unwrap().to_string();
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/time-entries/{tid}/confirm"),
        Value::Null,
        200,
    )
    .await;
    add_cost_entry(
        app,
        admin,
        project,
        json!({
            "category":"other","description":"三月外部费用","occurred_at":"2026-03-12T09:00:00Z",
            "batch_id":batch,"currency":"CNY","amount":600,"status":"verified"
        }),
    )
    .await;
    let cash = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/budgets"),
        json!({"name":"三月现金预算","amount":1000,"currency":"CNY","include_labor":false,
            "period_start":"2026-03-01","period_end":"2026-03-31"}),
        200,
    )
    .await
    .1;
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/budgets"),
        json!({"name":"美元预算","amount":500,"currency":"USD","include_labor":true,
            "period_start":"2026-03-01","period_end":"2026-03-31"}),
        200,
    )
    .await;
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/budgets"),
        json!({"name":"覆盖不足预算","amount":800,"currency":"CNY","include_labor":true,
            "period_start":"2026-03-15","period_end":"2026-03-31"}),
        200,
    )
    .await;

    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-03-01&to=2026-03-31&currency=CNY"),
    )
    .await;
    let budgets = overview["budgets"].as_array().unwrap();
    let cash_row = budgets
        .iter()
        .find(|row| row["name"] == "三月现金预算")
        .unwrap();
    assert_eq!(cash_row["applicable"], true, "{cash_row}");
    approx(&cash_row["used"], 600.0);
    approx(&cash_row["ratio_pct"], 60.0);
    approx(&cash_row["remaining"], 400.0);
    assert_eq!(cash_row["exceeded"], false);
    let usd = budgets
        .iter()
        .find(|row| row["name"] == "美元预算")
        .unwrap();
    assert_eq!(usd["applicable"], false);
    assert_eq!(usd["used"], Value::Null);
    assert_eq!(usd["ratio_pct"], Value::Null);
    assert!(usd["reason"].as_str().unwrap().contains("币种"));
    let partial = budgets
        .iter()
        .find(|row| row["name"] == "覆盖不足预算")
        .unwrap();
    assert_eq!(partial["applicable"], false);
    assert!(partial["reason"].as_str().unwrap().contains("期间"));
    assert_eq!(overview["budget_summary"]["applicable"], 1);
    assert_eq!(overview["budget_summary"]["exceeded"], 0);

    add_cost_entry(
        app,
        admin,
        project,
        json!({
            "category":"other","description":"三月外部补录","occurred_at":"2026-03-13T09:00:00Z",
            "batch_id":batch,"currency":"CNY","amount":500,"status":"verified"
        }),
    )
    .await;
    let exceeded = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?batch_id={batch}&currency=CNY"),
    )
    .await;
    let cash_row = exceeded["budgets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == "三月现金预算")
        .unwrap();
    approx(&cash_row["used"], 1100.0);
    approx(&cash_row["ratio_pct"], 110.0);
    approx(&cash_row["remaining"], -100.0);
    assert_eq!(cash_row["exceeded"], true);
    assert_eq!(exceeded["budget_summary"]["exceeded"], 1);

    let listed = get(app, admin, &format!("projects/{project}/costs/budgets")).await;
    assert_eq!(listed["budgets"].as_array().unwrap().len(), 3);
    let budget_id = cash["id"].as_str().unwrap();
    call(
        app,
        admin,
        "DELETE",
        &format!("projects/{project}/costs/budgets/{budget_id}"),
        Value::Null,
        200,
    )
    .await;
    let listed = get(app, admin, &format!("projects/{project}/costs/budgets")).await;
    assert_eq!(listed["budgets"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn cost_export_requires_export_permission_and_csv_contains_only_authorised_rows() {
    let f = fixture("costexport").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    add_cost_entry(app, admin, project, json!({
        "category":"model","description":"导出测试, 含逗号","occurred_at":"2026-03-10T08:00:00Z",
        "currency":"CNY","amount":123.45,"status":"verified","quantity":1000,"unit":"tokens"
    })).await;
    let (status, content_type, body) = get_text(
        app,
        admin,
        &format!("projects/{project}/costs/export?from=2026-03-01&to=2026-03-31&currency=CNY"),
    )
    .await;
    assert_eq!(status, 200);
    assert!(content_type.starts_with("text/csv"), "{content_type}");
    assert!(body.contains("attachment; filename=\"costs-"));
    assert!(body.contains("账单已核对"), "{body}");
    assert!(body.contains("\"导出测试, 含逗号\""), "{body}");
    assert!(body.contains("123.45"), "{body}");
    assert!(body.lines().count() >= 3, "{body}");

    // A member with cost visibility but no export grant cannot download.
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let role_name = format!("导出成员{suffix}");
    call(
        app,
        admin,
        "POST",
        "roles",
        json!({"name":role_name,"scope":"tenant"}),
        200,
    )
    .await;
    let role_id = get(app, admin, "roles")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["name"] == role_name.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","projects","cost"]}),
        200,
    )
    .await;
    let username = format!("export{suffix}");
    call(
        app,
        admin,
        "POST",
        "users",
        json!({"username":username,"name":"导出观察者","password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let member_id = get(app, admin, "users")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == username.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{member_id}/roles"),
        json!({"role_ids":[role_id]}),
        200,
    )
    .await;
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/members"),
        json!({"membership_id":member_id,"role":"viewer"}),
        200,
    )
    .await;
    let member = login(app, &f.tenant, &username).await;
    let (status, _, _) = get_text(
        app,
        &member,
        &format!("projects/{project}/costs/export?from=2026-03-01&to=2026-03-31&currency=CNY"),
    )
    .await;
    assert_eq!(status, 403);
    call(
        app,
        admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","projects","cost","cost.export"]}),
        200,
    )
    .await;
    let (status, content_type, _) = get_text(
        app,
        &member,
        &format!("projects/{project}/costs/export?from=2026-03-01&to=2026-03-31&currency=CNY"),
    )
    .await;
    assert_eq!(status, 200);
    assert!(content_type.starts_with("text/csv"));
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_logs WHERE action='cost.export' AND target=$1 AND result='success'",
    )
    .bind(format!("project:{project}"))
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(audit_count, 2);
}

#[tokio::test]
async fn overlapping_verified_savings_are_deduplicated_by_evidence_group() {
    let f = fixture("costoverlap").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let make_improvement = |index: usize, signal: &str| {
        json!({
            "signal_key":signal,"category":"rework","title":format!("重叠收益建议 {index}"),
            "summary":"同批返工节省","evidence":{"batch":"B2"},"assumptions":{},
            "expected_benefit_min":6,"expected_benefit_max":9,"benefit_unit":"currency",
            "benefit_currency":"CNY","effort":"核对","risk":"遗漏","scope":"下一批",
            "owner_membership_id":f.admin_id,"review_date":"2026-04-01",
            "baseline_snapshot":{"rework_minutes":1080},"stop_condition":"遗漏即停",
            "idempotency_key":format!("overlap-key-{index}")
        })
    };
    let mut ids = Vec::new();
    for index in 0..3 {
        let body = make_improvement(index, &format!("rework:overlap-{index}"));
        let created = with_headers(
            app,
            admin,
            "POST",
            &format!("projects/{project}/costs/improvements"),
            body,
            &[("Idempotency-Key", &format!("overlap-key-{index}"))],
            200,
        )
        .await;
        ids.push(created["improvement"]["id"].as_str().unwrap().to_string());
    }
    let key_for = |index: usize| {
        if index < 2 {
            "batch-b2-rework"
        } else {
            "batch-b3-rework"
        }
    };
    let amount_for = |index: usize| if index < 2 { 900.0 } else { 300.0 };
    for (index, id) in ids.iter().enumerate() {
        call(
            app,
            admin,
            "POST",
            &format!("projects/{project}/costs/improvements/{id}/reviews"),
            json!({"conclusion":"verified","outcome":"retain","quality_passed":true,"data_complete":true,
                "comparison_available":true,"verified_amount":amount_for(index),"savings_key":key_for(index),
                "note":"同一批节省的证据组","current_snapshot":{}}),
            200,
        )
        .await;
    }
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-01-01&to=2026-01-31"),
    )
    .await;
    approx(&overview["improvement_summary"]["verified_total"], 1200.0);
    let detail = get(
        app,
        admin,
        &format!("projects/{project}/costs/improvements/{}", ids[0]),
    )
    .await;
    assert_eq!(detail["reviews"][0]["savings_key"], "batch-b2-rework");
    // Reopening one claim leaves the remaining distinct evidence group counted.
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements/{}/reopen", ids[0]),
        json!({"reason":"迟到账单"}),
        200,
    )
    .await;
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-01-01&to=2026-01-31"),
    )
    .await;
    approx(&overview["improvement_summary"]["verified_total"], 1200.0);
}

#[tokio::test]
async fn trend_alert_requires_two_full_cycles_with_enough_samples_above_nonzero_baseline() {
    let f = fixture("costtrend").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let p1_end: NaiveDate =
        sqlx::query_scalar("SELECT ((now() AT TIME ZONE 'Asia/Shanghai')::date - 1)")
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let p1_start = p1_end - chrono::Duration::days(27);
    let p2_end = p1_start - chrono::Duration::days(1);
    let p2_start = p2_end - chrono::Duration::days(27);
    for (label, start, end, total) in [
        ("上一完整周期", p2_start, p2_end, 1200.0),
        ("最近完整周期", p1_start, p1_end, 1300.0),
    ] {
        let batch = create_batch(
            app,
            admin,
            project,
            label,
            &format!("{start}T00:00:00Z"),
            &format!("{end}T15:00:00Z"),
        )
        .await;
        for i in 0..10 {
            let record = create_record(app, admin, project, &format!("{label}需求 {i}")).await;
            add_unit(
                app,
                admin,
                project,
                &batch,
                &record,
                &format!("{start}T01:00:00Z"),
                &format!("{start}T04:00:00Z"),
                i < 8,
            )
            .await;
        }
        add_cost_entry(
            app,
            admin,
            project,
            json!({
                "category":"other","description":format!("{label}投入"),
                "occurred_at":format!("{start}T04:00:00Z"),"batch_id":batch,
                "currency":"CNY","amount":total,"status":"verified"
            }),
        )
        .await;
    }
    let saved = call(
        app,
        admin,
        "PUT",
        &format!("projects/{project}/costs/trend-baselines"),
        json!({"metric":"unit_cost","baseline":100,"threshold_pct":20,"min_samples":10,"currency":"CNY"}),
        200,
    )
    .await
    .1;
    assert_eq!(saved["currency"], "CNY");
    assert_eq!(saved["min_samples"], 10);
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?currency=CNY"),
    )
    .await;
    let alerts = overview["trend_alerts"].as_array().unwrap();
    let alert = alerts
        .iter()
        .find(|row| row["metric"] == "unit_cost")
        .unwrap();
    assert_eq!(alert["triggered"], true, "{alert}");
    assert_eq!(alert["periods"].as_array().unwrap().len(), 2);
    assert_eq!(alert["periods"][0]["samples"], 10);
    assert_eq!(alert["periods"][1]["samples"], 10);
    approx(&alert["periods"][0]["value"], 120.0);
    approx(&alert["periods"][1]["value"], 130.0);
    assert_eq!(alert["periods"][0]["complete"], true);
    assert_eq!(alert["periods"][1]["complete"], true);
    assert_eq!(overview["trend_alert_count"], 1);

    // Raising the pinned baseline removes the reminder immediately, but the
    // configured baseline is updated and remains visible for future cycles.
    let saved = call(
        app,
        admin,
        "PUT",
        &format!("projects/{project}/costs/trend-baselines"),
        json!({"metric":"unit_cost","baseline":200,"threshold_pct":20,"min_samples":10,"currency":"CNY"}),
        200,
    )
    .await
    .1;
    approx(&saved["baseline"], 200.0);
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?currency=CNY"),
    )
    .await;
    assert_eq!(overview["trend_alert_count"], 0);
    let alert = overview["trend_alerts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["metric"] == "unit_cost")
        .unwrap();
    assert_eq!(alert["triggered"], false);
    let listed = get(
        app,
        admin,
        &format!("projects/{project}/costs/trend-baselines"),
    )
    .await;
    assert_eq!(listed["baselines"].as_array().unwrap().len(), 1);
    call(
        app,
        admin,
        "PUT",
        &format!("projects/{project}/costs/trend-baselines"),
        json!({"metric":"unit_cost","baseline":0,"threshold_pct":20,"min_samples":10,"currency":"CNY"}),
        422,
    )
    .await;
}

#[tokio::test]
async fn derive_timeline_from_real_flow_restores_parallel_dependencies_and_supports_overrides() {
    let f = fixture("costderive").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let tenant_id: Uuid = sqlx::query_scalar("SELECT tenant_id FROM memberships WHERE id=$1::uuid")
        .bind(&f.admin_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let instance = Uuid::new_v4();
    let definition = json!({
        "key":"cost_derive","name":"派生测试","start":"draft","description":"并行检查与评审",
        "nodes":[
            {"key":"draft","name":"编写材料","mode":"direct","terminal":false},
            {"key":"check","name":"并行检查","mode":"direct","terminal":false},
            {"key":"review","name":"并行评审","mode":"direct","terminal":false},
            {"key":"gate","name":"汇合关口","mode":"direct","terminal":true}
        ],
        "edges":[
            {"from":"draft","to":"check","kind":"normal"},
            {"from":"draft","to":"review","kind":"normal"},
            {"from":"check","to":"gate","kind":"normal"},
            {"from":"review","to":"gate","kind":"normal"}
        ]
    });
    sqlx::query(
        "INSERT INTO flow_instances(id,tenant_id,project_id,flow_key,flow_name,definition,status,current_node,
           current_round,started_by,trigger_type,created_at,completed_at,range_key,exit_reached)
         VALUES($1,$2,$3::uuid,'cost_derive','派生测试',$4,'completed','gate',1,$5::uuid,'manual',
           '2026-04-01T01:00:00Z','2026-04-01T04:00:00Z','full',true)",
    )
    .bind(instance)
    .bind(tenant_id)
    .bind(project)
    .bind(definition)
    .bind(&f.admin_id)
    .execute(&f.owner)
    .await
    .unwrap();
    for (key, name, start, end) in [
        (
            "draft",
            "编写材料",
            "2026-04-01T01:00:00Z",
            "2026-04-01T02:00:00Z",
        ),
        (
            "check",
            "并行检查",
            "2026-04-01T02:00:00Z",
            "2026-04-01T03:00:00Z",
        ),
        (
            "review",
            "并行评审",
            "2026-04-01T02:00:00Z",
            "2026-04-01T04:00:00Z",
        ),
        (
            "gate",
            "汇合关口",
            "2026-04-01T04:00:00Z",
            "2026-04-01T04:00:00Z",
        ),
    ] {
        sqlx::query(
            "INSERT INTO node_runs(tenant_id,project_id,instance_id,node_key,node_name,round,status,created_at,completed_at)
             VALUES($1,$2::uuid,$3::uuid,$4,$5,1,'completed',$6::timestamptz,$7::timestamptz)",
        )
        .bind(tenant_id)
        .bind(project)
        .bind(instance)
        .bind(key)
        .bind(name)
        .bind(start)
        .bind(end)
        .execute(&f.owner)
        .await
        .unwrap();
    }
    let derived = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/timeline/derive"),
        json!({"instance_id":instance,"reductions":[
            {"node_key":"review","reducible_minutes":60,"reducible_kind":"response","reduction_label":"评审响应提前 1 小时"}
        ]}),
        200,
    )
    .await
    .1;
    assert_eq!(derived["valid"], true, "{derived}");
    assert_eq!(derived["node_count"], 4);
    let nodes = derived["nodes"].as_array().unwrap();
    let check = nodes
        .iter()
        .find(|node| node["node_key"] == "check")
        .unwrap();
    let review = nodes
        .iter()
        .find(|node| node["node_key"] == "review")
        .unwrap();
    let gate = nodes
        .iter()
        .find(|node| node["node_key"] == "gate")
        .unwrap();
    assert_eq!(
        check["depends_on"].as_array().unwrap().len(),
        1,
        "parallel branch depends on draft"
    );
    assert_eq!(review["depends_on"].as_array().unwrap().len(), 1);
    assert_eq!(
        gate["depends_on"].as_array().unwrap().len(),
        2,
        "join has both actual predecessors"
    );
    assert_eq!(gate["is_target"], true);
    assert_eq!(review["reducible_minutes"], 60);
    assert_eq!(derived["reducible_minutes"], 60);
    assert!(
        check["evidence_ref"]
            .as_str()
            .unwrap()
            .starts_with("flow_instance:")
    );

    let simulation = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/simulations"),
        json!({"instance_key":derived["instance_key"]}),
        200,
    )
    .await
    .1;
    assert_eq!(simulation["valid"], true, "{simulation}");
    assert_eq!(simulation["baseline_finish"], "2026-04-01T04:00:00Z");
    let variants = simulation["variants"].as_array().unwrap();
    assert!(
        variants
            .iter()
            .any(|variant| variant["advance_minutes"] == 60),
        "{variants:?}"
    );
    assert!(
        simulation["critical_node_names"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "并行评审")
    );

    // Re-deriving the same instance replaces its derived snapshot, not duplicates it.
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/timeline/derive"),
        json!({"instance_id":instance}),
        200,
    )
    .await;
    let again = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/simulations"),
        json!({"instance_key":derived["instance_key"]}),
        200,
    )
    .await
    .1;
    assert_eq!(again["valid"], true);
    assert!(
        again["variants"].as_array().unwrap().is_empty(),
        "without an explicit reduction no advance is claimed"
    );
}

#[tokio::test]
async fn reminder_feed_lists_assigned_improvements_due_for_review() {
    let f = fixture("costremind").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let created = with_headers(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements"),
        json!({
            "signal_key":"rework:reminder","category":"rework","title":"到期复查的改进项",
            "summary":"需在下一批复盘","evidence":{},"assumptions":{},
            "expected_benefit_min":4,"expected_benefit_max":7,"benefit_unit":"hours",
            "benefit_currency":"CNY","scope":"下一批","owner_membership_id":f.admin_id,
            "review_date":"2020-01-02","baseline_snapshot":{},"stop_condition":"出现遗漏即暂停",
            "idempotency_key":"reminder-improvement"
        }),
        &[("Idempotency-Key", "reminder-improvement")],
        200,
    )
    .await;
    let id = created["improvement"]["id"].as_str().unwrap();
    let reminders = get(app, admin, "costs/reminders").await;
    let rows = reminders["improvements"].as_array().unwrap();
    let row = rows
        .iter()
        .find(|item| item["id"] == id)
        .expect("assigned improvement missing");
    assert_eq!(row["project_id"], project.as_str());
    assert_eq!(row["due_state"], "overdue");
    assert_eq!(row["title"], "到期复查的改进项");
    assert_eq!(reminders["counts"]["overdue_reviews"], 1);
    assert!(reminders["counts"]["improvements"].as_i64().unwrap() >= 1);
}

#[tokio::test]
async fn resource_sampling_only_suggests_downsize_after_real_low_utilization_and_cost() {
    let f = fixture("costutil").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    add_cost_entry(
        app,
        admin,
        project,
        json!({
            "category":"compute","description":"采样资源费用","occurred_at":"2026-05-02T08:00:00Z",
            "currency":"CNY","amount":1000,"status":"usage","unit":"小时","quantity":10,
            "detail":{"pool_id":"pool-sample-1"}
        }),
    )
    .await;
    let samples = json!({"samples":[
        {"resource_kind":"pool","resource_ref":"pool-sample-1","window_start":"2026-05-01T00:00:00Z",
         "window_end":"2026-05-01T01:00:00Z","cpu_cores":8,"memory_gib":16,
         "cpu_utilization":0.10,"memory_utilization":0.20,"source":"prometheus"},
        {"resource_kind":"pool","resource_ref":"pool-sample-1","window_start":"2026-05-01T02:00:00Z",
         "window_end":"2026-05-01T03:00:00Z","cpu_cores":8,"memory_gib":16,
         "cpu_utilization":0.12,"memory_utilization":0.22,"source":"prometheus"}
    ]});
    let imported = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/resources/samples"),
        samples.clone(),
        200,
    )
    .await
    .1;
    assert_eq!(imported["inserted"], 2, "{imported}");
    let duplicate = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/resources/samples"),
        samples,
        200,
    )
    .await
    .1;
    assert_eq!(duplicate["duplicates"], 2);
    let util = get(app, admin, &format!("projects/{project}/costs/resources/utilization?from=2026-05-01&to=2026-05-03&currency=CNY")).await;
    let rows = util["resources"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{util}");
    let row = &rows[0];
    assert_eq!(row["sample_count"], 2);
    assert_eq!(row["observed_minutes"], 120);
    approx(&row["avg_cpu"], 0.11);
    approx(&row["avg_memory"], 0.21);
    assert_eq!(row["allocated_cpu"], 8.0);
    assert_eq!(row["underutilized"], true, "{row}");
    approx(&row["cost"], 1000.0);
    approx(&row["estimated_saving_min"], 200.0);
    approx(&row["estimated_saving_max"], 400.0);
    assert_eq!(util["underutilized_count"], 1);
    assert_eq!(util["sample_count"], 2);

    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-05-01&to=2026-05-03&currency=CNY"),
    )
    .await;
    assert!(
        overview["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["signal_key"]
                .as_str()
                .is_some_and(|key| key.starts_with("resource_sampling:"))
                && item["evidence"]["resource_ref"] == "pool-sample-1"),
        "{overview}"
    );
    let over = call(app, admin, "POST", &format!("projects/{project}/costs/resources/samples"), json!({"samples":[
        {"resource_ref":"pool-sample-1","window_start":"2026-05-02T00:00:00Z","window_end":"2026-05-02T01:00:00Z",
         "cpu_utilization":1.2}
    ]}), 422).await;
    assert_eq!(over.1["code"], "invalid_input");
}

#[tokio::test]
async fn model_prices_are_not_configured_again_in_cost_rates() {
    let f = fixture("costmodelprice").await;
    let app = &f.app;
    let admin = &f.admin;
    let rejected = call(
        app,
        admin,
        "POST",
        "costs/rates",
        json!({"kind":"model_input","rate_key":"any-model","name":"重复模型价","unit":"百万 tokens",
            "currency":"CNY","price":10,"effective_from":"2026-01-01T00:00:00Z"}),
        422,
    )
    .await
    .1;
    assert_eq!(rejected["code"], "use_model_pricing", "{rejected}");
    assert!(rejected["message"].as_str().unwrap().contains("模型价格"));
    let resource_rejected = call(
        app,
        admin,
        "POST",
        "costs/rates",
        json!({"kind":"resource","rate_key":"pool-any","name":"重复资源价","unit":"小时",
            "currency":"CNY","price":30,"effective_from":"2026-01-01T00:00:00Z"}),
        422,
    )
    .await
    .1;
    assert_eq!(
        resource_rejected["code"], "use_resource_pricing",
        "{resource_rejected}"
    );
    assert!(
        resource_rejected["message"]
            .as_str()
            .unwrap()
            .contains("资源与节点")
    );
    let labor_rejected = call(
        app,
        admin,
        "POST",
        "costs/rates",
        json!({"kind":"labor","rate_key":"developer","name":"重复人工价","unit":"小时",
            "currency":"CNY","price":150,"effective_from":"2026-01-01T00:00:00Z"}),
        422,
    )
    .await
    .1;
    assert_eq!(
        labor_rejected["code"], "use_user_management",
        "{labor_rejected}"
    );
    assert!(
        labor_rejected["message"]
            .as_str()
            .unwrap()
            .contains("用户管理")
    );
}

#[tokio::test]
async fn worker_dispatches_idempotent_cost_notifications_with_read_state() {
    let f = fixture("costnotify").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let tenant_id: Uuid = sqlx::query_scalar("SELECT tenant_id FROM memberships WHERE id=$1::uuid")
        .bind(&f.admin_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let created = with_headers(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/improvements"),
        json!({
            "signal_key":"rework:notify-me","category":"rework","title":"需要到期复盘的改进项",
            "summary":"测试周期提醒","evidence":{},"assumptions":{},
            "expected_benefit_min":4,"expected_benefit_max":7,"benefit_unit":"hours",
            "benefit_currency":"CNY","scope":"下一批","owner_membership_id":f.admin_id,
            "review_date":"2020-01-02","baseline_snapshot":{},"stop_condition":"出现遗漏即停",
            "idempotency_key":"notify-improvement"
        }),
        &[("Idempotency-Key", "notify-improvement")],
        200,
    )
    .await;
    let improvement_id = created["improvement"]["id"].as_str().unwrap();
    nexora::worker::tick_cost_tenant(&f.pool, tenant_id)
        .await
        .unwrap();
    let inbox = get(app, admin, "costs/notifications?limit=100").await;
    let notifications = inbox["notifications"].as_array().unwrap();
    let matched: Vec<&Value> = notifications
        .iter()
        .filter(|item| item["payload"]["improvement_id"] == improvement_id)
        .collect();
    assert_eq!(matched.len(), 1, "{inbox}");
    assert_eq!(matched[0]["kind"], "improvement_overdue");
    assert_eq!(matched[0]["project_id"], project.as_str());
    assert_eq!(
        matched[0]["payload"]["route"],
        format!("/projects/{project}/costs?tab=improvements")
    );
    assert!(inbox["unread_count"].as_i64().unwrap() >= 1);
    let notice_id = matched[0]["id"].as_str().unwrap();
    // A second worker scan merges the same cause rather than creating another item.
    nexora::worker::tick_cost_tenant(&f.pool, tenant_id)
        .await
        .unwrap();
    let again = get(app, admin, "costs/notifications?limit=100").await;
    assert_eq!(
        again["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["payload"]["improvement_id"] == improvement_id)
            .count(),
        1
    );
    let read = call(
        app,
        admin,
        "POST",
        &format!("costs/notifications/{notice_id}/read"),
        Value::Null,
        200,
    )
    .await
    .1;
    assert_eq!(read["read"], true);
    let after = get(app, admin, "costs/notifications?unread=true&limit=100").await;
    assert!(
        after["notifications"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| { item["payload"]["improvement_id"] != improvement_id })
    );
    let listed = get(app, admin, "costs/notifications?limit=100").await;
    let item = listed["notifications"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == notice_id)
        .unwrap();
    assert!(item["read_at"].is_string());
}

#[tokio::test]
async fn late_bill_replaces_estimate_without_double_counting_and_keeps_original() {
    let f = fixture("costbill").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    let estimate = add_cost_entry(
        app,
        admin,
        project,
        json!({
            "category":"compute","source_system":"cloud_portal","source_line_id":"estimate-001",
            "description":"按用量估算的算力","occurred_at":"2026-06-10T08:00:00Z",
            "currency":"CNY","amount":120,"status":"estimated","unit":"小时","quantity":10
        }),
    )
    .await;
    let snapshot = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-06-10&to=2026-06-10&currency=CNY"),
    )
    .await;
    approx(&snapshot["coverage"]["estimated_amount"], 120.0);
    approx(&snapshot["coverage"]["known_amount"], 0.0);
    assert_eq!(snapshot["data_quality"]["known_count"], 0);
    let categories = snapshot["categories"].as_array().unwrap();
    let compute = categories.iter().find(|c| c["key"] == "compute").unwrap();
    approx(&compute["estimated_amount"], 120.0);
    assert_eq!(
        categories.iter().find(|c| c["key"] == "labor").unwrap()["has_amount"],
        false
    );
    let bill = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/entries"),
        json!({
            "category":"compute","source_system":"cloud_bill","source_line_id":"bill-001",
            "description":"迟到的云账单","occurred_at":"2026-06-10T08:00:00Z",
            "currency":"CNY","amount":100,"status":"verified","unit":"小时","quantity":10,
            "replaces_entry_id":estimate
        }),
        200,
    )
    .await
    .1;
    assert_eq!(bill["inserted"], true);
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-06-10&to=2026-06-10&currency=CNY"),
    )
    .await;
    approx(&overview["metrics"]["total"], 100.0);
    let compute = overview["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "compute")
        .unwrap();
    approx(&compute["amount"], 100.0);
    let entries = get(
        app,
        admin,
        &format!("projects/{project}/costs/entries?from=2026-06-10&to=2026-06-10&currency=CNY"),
    )
    .await;
    let rows = entries["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "superseded estimate must not be summed");
    assert_eq!(rows[0]["status"], "verified");
    approx(&rows[0]["amount"], 100.0);
    let old_superseded: Option<Uuid> =
        sqlx::query_scalar("SELECT superseded_by_id FROM cost_entries WHERE id=$1::uuid")
            .bind(&estimate)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(
        old_superseded.unwrap().to_string(),
        bill["entry_id"].as_str().unwrap()
    );
    let old_amount: f64 =
        sqlx::query_scalar("SELECT amount::float8 FROM cost_entries WHERE id=$1::uuid")
            .bind(&estimate)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    approx(&json!(old_amount), 120.0);
    // Replaying the bill remains idempotent and never re-activates the estimate.
    let duplicate = call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/costs/entries"),
        json!({
            "category":"compute","source_system":"cloud_bill","source_line_id":"bill-001",
            "description":"迟到的云账单","occurred_at":"2026-06-10T08:00:00Z",
            "currency":"CNY","amount":100,"status":"verified","unit":"小时","quantity":10,
            "replaces_entry_id":estimate
        }),
        200,
    )
    .await
    .1;
    assert_eq!(duplicate["duplicate"], true);
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-06-10&to=2026-06-10&currency=CNY"),
    )
    .await;
    approx(&overview["metrics"]["total"], 100.0);
}

#[tokio::test]
async fn member_labor_costs_are_set_in_user_management_and_priced_per_member() {
    let f = fixture("costmember").await;
    let app = &f.app;
    let admin = &f.admin;
    let project = &f.project;
    // Admin's own labor cost: user management allows self, unlike role edits.
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{}/labor-cost", f.admin_id),
        json!({"price":150,"currency":"CNY","unit":"小时","effective_from":"2025-12-01T00:00:00Z"}),
        200,
    )
    .await;
    let suffix = &Uuid::new_v4().simple().to_string()[..8];
    let role_name = format!("成本成员{suffix}");
    call(
        app,
        admin,
        "POST",
        "roles",
        json!({"name":role_name,"scope":"tenant"}),
        200,
    )
    .await;
    let role_id = get(app, admin, "roles")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["name"] == role_name.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        admin,
        "PUT",
        &format!("roles/{role_id}/grants"),
        json!({"permissions":["home","projects","cost"]}),
        200,
    )
    .await;
    let username = format!("labor{suffix}");
    call(
        app,
        admin,
        "POST",
        "users",
        json!({"username":username,"name":"人工成本成员","password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let member_id = get(app, admin, "users")
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|user| user["username"] == username.as_str())
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{member_id}/roles"),
        json!({"role_ids":[role_id]}),
        200,
    )
    .await;
    call(
        app,
        admin,
        "POST",
        &format!("projects/{project}/members"),
        json!({"membership_id":member_id,"role":"viewer"}),
        200,
    )
    .await;
    call(
        app,
        admin,
        "PUT",
        &format!("memberships/{member_id}/labor-cost"),
        json!({"price":300,"currency":"CNY","unit":"小时","effective_from":"2025-12-01T00:00:00Z"}),
        200,
    )
    .await;
    let users = get(app, admin, "users").await;
    let admin_row = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == "chen")
        .unwrap();
    approx(&admin_row["labor_cost_price"], 150.0);
    let member_row = users
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["username"] == username.as_str())
        .unwrap();
    approx(&member_row["labor_cost_price"], 300.0);
    assert_eq!(member_row["labor_cost_currency"], "CNY");
    let member = login(app, &f.tenant, &username).await;
    for (cookie, minutes) in [(admin.as_str(), 60), (member.as_str(), 60)] {
        let (_, created) = call(
            app,
            cookie,
            "POST",
            &format!("projects/{project}/costs/time-entries"),
            json!({"work_date":"2026-02-01","minutes":minutes,"kind":"initial","role_key":"developer","role_name":"开发"}),
            200,
        )
        .await;
        let id = created["id"].as_str().unwrap();
        call(
            app,
            admin,
            "POST",
            &format!("projects/{project}/costs/time-entries/{id}/confirm"),
            Value::Null,
            200,
        )
        .await;
    }
    let overview = get(
        app,
        admin,
        &format!("projects/{project}/costs/overview?from=2026-02-01&to=2026-02-01&currency=CNY"),
    )
    .await;
    approx(&overview["categories"][0]["amount"], 450.0);
    let list = get(
        app,
        admin,
        &format!("projects/{project}/costs/time-entries?from=2026-02-01&to=2026-02-01"),
    )
    .await;
    let amounts: Vec<f64> = list["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["amount"].as_f64())
        .collect();
    assert!(
        amounts.iter().any(|value| (*value - 150.0).abs() < 0.001),
        "{amounts:?}"
    );
    assert!(
        amounts.iter().any(|value| (*value - 300.0).abs() < 0.001),
        "{amounts:?}"
    );
}

#[tokio::test]
async fn live_activity_attention_is_paginated_and_independent_of_report_dates() {
    let f = fixture("focus").await;
    let templates = get(&f.app, &f.admin, "templates").await;
    let activity = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "活动筹备")
        .unwrap();
    let (_, created) = call(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"活动核算","template_id":activity["id"]}),
        200,
    )
    .await;
    let project = created["project_id"].as_str().unwrap();
    let base = format!("projects/{project}/costs");
    let records = format!("projects/{project}/views/activity/records");
    for n in 0..135 {
        let data = if n == 0 {
            json!({"prepare_materials": true, "owner": f.admin_id, "start_date": "2026-12-26"})
        } else {
            json!({"prepare_materials": true})
        };
        call(
            &f.app,
            &f.admin,
            "POST",
            &records,
            json!({"title":format!("筹备活动 {n}"),"data":data}),
            200,
        )
        .await;
    }
    let overview = get(
        &f.app,
        &f.admin,
        &format!("{base}/overview?from=2025-01-01&to=2025-01-02"),
    )
    .await;
    assert_eq!(overview["settings"]["delivery_unit"], "物料清单");
    assert_eq!(overview["live"]["pending_count"], 135);
    assert_eq!(overview["live"]["waiting_count"], 0);
    assert_eq!(overview["live"]["missing_count"], 134);
    assert_eq!(overview["coverage"]["labor"], "not_reported");
    assert!(overview["coverage"]["total_amount"].is_null());
    assert!(overview["metrics"]["unit_cost"].is_null());
    let mut cursor = String::new();
    let mut ids = std::collections::HashSet::new();
    loop {
        let page = get(
            &f.app,
            &f.admin,
            &format!("{base}/attention/items?rule_key=tasks{cursor}"),
        )
        .await;
        assert_eq!(page["total"], 135);
        for item in page["items"].as_array().unwrap() {
            assert!(ids.insert(item["record_id"].as_str().unwrap().to_owned()));
        }
        let Some(next) = page["next_cursor"].as_str() else {
            break;
        };
        cursor = format!("&cursor={next}");
    }
    assert_eq!(ids.len(), 135);
    let nodes = get(&f.app, &f.admin, &format!("{base}/bottlenecks")).await;
    assert_eq!(nodes["pending_count"], 135);
    let batch = create_batch(
        &f.app,
        &f.admin,
        project,
        "无关联任务",
        "2025-01-01T00:00:00Z",
        "2025-01-03T00:00:00Z",
    )
    .await;
    let isolated = get(
        &f.app,
        &f.admin,
        &format!("{base}/bottlenecks?batch_id={batch}"),
    )
    .await;
    assert_eq!(isolated["pending_count"], 0);
    let missing = get(
        &f.app,
        &f.admin,
        &format!("{base}/attention/items?rule_key=activity_missing_fields"),
    )
    .await;
    assert_eq!(missing["total"], 134);
    assert_eq!(missing["pending_count"], 135);
}

#[tokio::test]
async fn model_attribution_rechecks_revision_and_keeps_project_amount() {
    let f = fixture("attr").await;
    let base = format!("projects/{}/costs", f.project);
    let record = create_record(&f.app, &f.admin, &f.project, "用途核实").await;
    let entry = add_cost_entry(
        &f.app,
        &f.admin,
        &f.project,
        json!({
            "category":"model","description":"未关联调用","occurred_at":"2026-01-02T03:00:00Z",
            "currency":"CNY","amount":0.245797,"status":"usage","detail":{"input_tokens":100}
        }),
    )
    .await;
    let url = format!("{base}/entries/{entry}/attribution");
    let summary = format!("{base}/overview?from=2026-01-01&to=2026-01-05");
    let before = get(&f.app, &f.admin, &summary).await;
    assert_eq!(before["coverage"]["unlinked_model_calls"], 1);
    approx(&before["coverage"]["known_amount"], 0.245797);
    let assign = json!({"mode":"record","record_id":record,"record_revision":1,"revision":0});
    call(&f.app, &f.admin, "PUT", &url, assign.clone(), 200).await;
    call(&f.app, &f.admin, "PUT", &url, assign, 409).await;
    let after = get(&f.app, &f.admin, &summary).await;
    assert_eq!(after["coverage"]["unlinked_model_calls"], 0);
    assert_eq!(before["metrics"]["total"], after["metrics"]["total"]);
    call(
        &f.app,
        &f.admin,
        "PUT",
        &url,
        json!({"mode":"unlinked","revision":1}),
        200,
    )
    .await;
    let undone = get(&f.app, &f.admin, &summary).await;
    assert_eq!(undone["coverage"], before["coverage"]);
}
