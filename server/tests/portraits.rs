//! End-to-end coverage for user portraits.
//! Run with an isolated database whose name ends in `_test`.
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use chrono::{DateTime, Duration, Utc};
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
) -> (u16, String, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookie)
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status().as_u16();
    let token = response
        .headers()
        .get(header::SET_COOKIE)
        .map(|value| {
            value
                .to_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .to_owned()
        })
        .unwrap_or_default();
    let bytes = to_bytes(response.into_body(), 8 * 1024 * 1024)
        .await
        .unwrap();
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
    expected: u16,
) -> Value {
    let (status, _, value) = raw_call(app, cookie, method, path, body).await;
    assert_eq!(status, expected, "{method} {path}: {value}");
    value
}

async fn login(app: &Router, tenant: &str, username: &str) -> String {
    let (status, token, value) = raw_call(
        app,
        "",
        "POST",
        "sessions",
        json!({"tenant":tenant,"username":username,"password":"Nexora-demo-42"}),
    )
    .await;
    assert_eq!(status, 200, "login {tenant}/{username}: {value}");
    token
}

async fn get(app: &Router, cookie: &str, path: &str) -> Value {
    call(app, cookie, "GET", path, Value::Null, 200).await
}

struct Fixture {
    app: Router,
    pool: PgPool,
    owner: PgPool,
    admin: String,
    member: String,
    manager: String,
    tenant_id: Uuid,
    admin_id: Uuid,
    member_id: Uuid,
    manager_id: Uuid,
    project_id: Uuid,
}

async fn add_role(pool: &PgPool, tenant: Uuid, member: Uuid, name: &str, permissions: &[&str]) {
    let role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles(tenant_id,name,scope) VALUES($1,$2,'tenant') RETURNING id",
    )
    .bind(tenant)
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap();
    for permission in permissions {
        sqlx::query("INSERT INTO role_grants(tenant_id,role_id,permission) VALUES($1,$2,$3)")
            .bind(tenant)
            .bind(role)
            .bind(permission)
            .execute(pool)
            .await
            .unwrap();
    }
    sqlx::query("INSERT INTO membership_roles(tenant_id,membership_id,role_id) VALUES($1,$2,$3)")
        .bind(tenant)
        .bind(member)
        .bind(role)
        .execute(pool)
        .await
        .unwrap();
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
    let app = nexora::app(pool.clone(), false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("pt{}", &Uuid::new_v4().simple().to_string()[..12]);
    call(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"画像测试租户","administrator":{"name":"画像管理员","username":"chen"}}),
        200,
    )
    .await;
    let admin = login(&app, &code, "chen").await;
    for (username, name) in [("zhou", "普通成员"), ("lin", "范围经理")] {
        call(
            &app,
            &admin,
            "POST",
            "users",
            json!({"username":username,"name":name}),
            200,
        )
        .await;
    }
    let me = get(&app, &admin, "me").await;
    let tenant_id = Uuid::parse_str(me["tenant_id"].as_str().unwrap()).unwrap();
    let admin_id = Uuid::parse_str(me["membership_id"].as_str().unwrap()).unwrap();
    let member_id = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.tenant_id=$1 AND u.username='zhou'",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    let manager_id = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.tenant_id=$1 AND u.username='lin'",
    )
    .bind(tenant_id)
    .fetch_one(&owner)
    .await
    .unwrap();
    add_role(
        &owner,
        tenant_id,
        member_id,
        "画像成员",
        &["home", "inbox", "portraits"],
    )
    .await;
    add_role(
        &owner,
        tenant_id,
        manager_id,
        "画像经理",
        &["home", "inbox", "portraits", "portraits.team"],
    )
    .await;
    let templates = get(&app, &admin, "templates").await;
    let template_id = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["name"] == "软件研发")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let project = call(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"画像研发项目","template_id":template_id}),
        200,
    )
    .await;
    let project_id = Uuid::parse_str(project["project_id"].as_str().unwrap()).unwrap();
    for member in [member_id, manager_id] {
        sqlx::query(
            "INSERT INTO project_members(tenant_id,project_id,membership_id,role) VALUES($1,$2,$3,'editor')",
        )
        .bind(tenant_id)
        .bind(project_id)
        .bind(member)
        .execute(&owner)
        .await
        .unwrap();
    }
    let member = login(&app, &code, "zhou").await;
    let manager = login(&app, &code, "lin").await;
    Fixture {
        app,
        pool,
        owner,
        admin,
        member,
        manager,
        tenant_id,
        admin_id,
        member_id,
        manager_id,
        project_id,
    }
}

async fn add_due_task(
    fx: &Fixture,
    assignee: Uuid,
    due: DateTime<Utc>,
    completed: Option<DateTime<Utc>>,
) -> Uuid {
    let instance: Uuid = sqlx::query_scalar(
        "INSERT INTO flow_instances(tenant_id,project_id,flow_key,flow_name,definition,status,current_node,started_by,completed_at)
         VALUES($1,$2,'development','研发流程','{}','completed','review',$3,$4) RETURNING id",
    )
    .bind(fx.tenant_id)
    .bind(fx.project_id)
    .bind(fx.admin_id)
    .bind(completed)
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    let node: Uuid = sqlx::query_scalar(
        "INSERT INTO node_runs(tenant_id,project_id,instance_id,node_key,node_name,round,status,completed_at)
         VALUES($1,$2,$3,'build','构建任务',1,'completed',$4) RETURNING id",
    )
    .bind(fx.tenant_id)
    .bind(fx.project_id)
    .bind(instance)
    .bind(completed)
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    let created = due - Duration::days(2);
    let task: Uuid = sqlx::query_scalar(
        "INSERT INTO tasks(tenant_id,project_id,instance_id,node_run_id,node_key,node_name,mode,assignee_membership_id,status,due_at,created_at,completed_at,completed_by)
         VALUES($1,$2,$3,$4,'build','构建任务','direct',$5,$6,$7,$8,$9,$5) RETURNING id",
    )
    .bind(fx.tenant_id)
    .bind(fx.project_id)
    .bind(instance)
    .bind(node)
    .bind(assignee)
    .bind(if completed.is_some() { "completed" } else { "pending" })
    .bind(due)
    .bind(created)
    .bind(completed)
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    sqlx::query("UPDATE portrait_task_history SET changed_at=$2 WHERE task_id=$1")
        .bind(task)
        .bind(created)
        .execute(&fx.owner)
        .await
        .unwrap();
    task
}

async fn add_review_rounds(fx: &Fixture) {
    let instance: Uuid = sqlx::query_scalar(
        "INSERT INTO flow_instances(tenant_id,project_id,flow_key,flow_name,definition,status,current_node,started_by)
         VALUES($1,$2,'review','评审流程','{}','completed','approve',$3) RETURNING id",
    )
    .bind(fx.tenant_id)
    .bind(fx.project_id)
    .bind(fx.member_id)
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    for (round, action, days) in [(1, "return", 3), (2, "approve", 2)] {
        let at = Utc::now() - Duration::days(days);
        let node: Uuid = sqlx::query_scalar(
            "INSERT INTO node_runs(tenant_id,project_id,instance_id,node_key,node_name,round,status,completed_at)
             VALUES($1,$2,$3,'approve','成果评审',$4,$5,$6) RETURNING id",
        )
        .bind(fx.tenant_id)
        .bind(fx.project_id)
        .bind(instance)
        .bind(round)
        .bind(if action == "return" { "returned" } else { "completed" })
        .bind(at)
        .fetch_one(&fx.owner)
        .await
        .unwrap();
        let task: Uuid = sqlx::query_scalar(
            "INSERT INTO tasks(tenant_id,project_id,instance_id,node_run_id,node_key,node_name,mode,assignee_membership_id,status,completed_at,completed_by)
             VALUES($1,$2,$3,$4,'approve','成果评审','direct',$5,'completed',$6,$5) RETURNING id",
        )
        .bind(fx.tenant_id)
        .bind(fx.project_id)
        .bind(instance)
        .bind(node)
        .bind(fx.admin_id)
        .bind(at)
        .fetch_one(&fx.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO task_actions(tenant_id,project_id,instance_id,task_id,actor_membership_id,action,created_at)
             VALUES($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(fx.tenant_id)
        .bind(fx.project_id)
        .bind(instance)
        .bind(task)
        .bind(fx.admin_id)
        .bind(action)
        .bind(at)
        .execute(&fx.owner)
        .await
        .unwrap();
    }
}

async fn sync(fx: &Fixture) {
    sqlx::query(
        "UPDATE portrait_sync_state SET last_attempt_at=now()-interval '16 minutes' WHERE tenant_id=$1",
    )
    .bind(fx.tenant_id)
    .execute(&fx.owner)
    .await
    .unwrap();
    nexora::worker::tick_tenant(&fx.pool, fx.tenant_id)
        .await
        .unwrap();
}

fn metric<'a>(portrait: &'a Value, key: &str) -> &'a Value {
    portrait["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["key"] == key)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn portrait_metrics_history_security_cases_goals_and_notifications() {
    let _ = tracing_subscriber::fmt().with_test_writer().try_init();
    let fx = fixture().await;
    let mut overdue_task = None;
    for index in 0..10 {
        let due = Utc::now() - Duration::days(20 - index);
        let completed = if index < 8 {
            Some(due - Duration::hours(2))
        } else if index == 8 {
            Some(due + Duration::hours(2))
        } else {
            None
        };
        let task = add_due_task(&fx, fx.member_id, due, completed).await;
        if index == 9 {
            overdue_task = Some(task);
        }
    }
    add_review_rounds(&fx).await;
    sync(&fx).await;

    let portrait = get(&fx.app, &fx.member, "portraits/me").await;
    assert_eq!(
        portrait["sync_error"], "",
        "portrait projection must succeed"
    );
    assert_eq!(metric(&portrait, "efficiency")["value"], 80.0);
    assert_eq!(metric(&portrait, "efficiency")["numerator"], 8.0);
    assert_eq!(metric(&portrait, "efficiency")["denominator"], 10.0);
    assert_eq!(metric(&portrait, "quality")["value"], 0.0);
    assert_eq!(metric(&portrait, "quality")["denominator"], 1.0);
    assert_eq!(metric(&portrait, "delivery")["value"], Value::Null);
    assert!(metric(&portrait, "efficiency")["peer_median"].is_null());

    let first_reviews: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM portrait_facts WHERE tenant_id=$1 AND fact_type='first_review'",
    )
    .bind(fx.tenant_id)
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    assert_eq!(first_reviews, 1, "resubmission must not add a denominator");
    let before: i64 = sqlx::query_scalar("SELECT count(*) FROM portrait_facts WHERE tenant_id=$1")
        .bind(fx.tenant_id)
        .fetch_one(&fx.owner)
        .await
        .unwrap();
    sync(&fx).await;
    let after: i64 = sqlx::query_scalar("SELECT count(*) FROM portrait_facts WHERE tenant_id=$1")
        .bind(fx.tenant_id)
        .fetch_one(&fx.owner)
        .await
        .unwrap();
    assert_eq!(before, after, "repeated sync must be idempotent");

    let overview = get(&fx.app, &fx.admin, "portraits/overview").await;
    assert_eq!(overview["metrics"]["on_time_numerator"], 8.0);
    assert_eq!(overview["metrics"]["on_time_denominator"], 10.0);
    assert_eq!(overview["min_samples"], 5);
    let measured = overview["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(fx.member_id))
        .unwrap();
    assert_eq!(measured["metrics"].as_array().unwrap().len(), 6);
    assert!(
        overview["management"]["data_attention"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == json!(fx.member_id)
                && item["metric_key"] == "quality"
                && item["detail"].as_str().unwrap().contains("样本")),
        "low first-pass samples must be a data reminder, not a performance verdict"
    );
    assert!(
        overview["management"]["support"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["id"] != json!(fx.member_id)),
        "insufficient samples must not enter the support list"
    );
    let empty = overview["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == json!(fx.manager_id))
        .unwrap();
    assert_eq!(
        empty["has_data"], false,
        "members without records stay visible"
    );
    let evidence = get(
        &fx.app,
        &fx.member,
        &format!(
            "portraits/members/{}/metrics/efficiency/evidence",
            fx.member_id
        ),
    )
    .await;
    assert_eq!(evidence["included_count"], 10);
    assert_eq!(evidence["excluded_count"], 0);

    // The overdue task is transferred and extended only after its original deadline.
    sqlx::query(
        "UPDATE tasks SET assignee_membership_id=$2,due_at=now()+interval '5 days' WHERE id=$1",
    )
    .bind(overdue_task.unwrap())
    .bind(fx.admin_id)
    .execute(&fx.owner)
    .await
    .unwrap();
    sync(&fx).await;
    let original: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM portrait_facts WHERE tenant_id=$1 AND source_type='task' AND source_id=$2
           AND fact_type='task_due' AND membership_id=$3 AND value=0",
    )
    .bind(fx.tenant_id)
    .bind(overdue_task.unwrap().to_string())
    .bind(fx.member_id)
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    assert_eq!(
        original, 1,
        "late transfer cannot rewrite original ownership"
    );

    call(
        &fx.app,
        &fx.member,
        "GET",
        "portraits/overview",
        Value::Null,
        403,
    )
    .await;
    call(
        &fx.app,
        &fx.member,
        "GET",
        &format!("portraits/members/{}", fx.admin_id),
        Value::Null,
        403,
    )
    .await;
    call(
        &fx.app,
        &fx.member,
        "GET",
        &format!(
            "portraits/members/{}/metrics/efficiency/evidence",
            fx.admin_id
        ),
        Value::Null,
        403,
    )
    .await;
    let atlas_member: Uuid = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id JOIN tenants t ON t.id=m.tenant_id
         WHERE t.code='atlas' AND u.username='lin'",
    )
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    call(
        &fx.app,
        &fx.member,
        "GET",
        &format!("portraits/members/{atlas_member}"),
        Value::Null,
        404,
    )
    .await;

    call(
        &fx.app,
        &fx.admin,
        "PUT",
        "portraits/scopes",
        json!({"scopes":[{"viewer_membership_id":fx.manager_id,"subject_membership_id":fx.member_id}]}),
        200,
    )
    .await;
    get(
        &fx.app,
        &fx.manager,
        &format!("portraits/members/{}", fx.member_id),
    )
    .await;
    call(
        &fx.app,
        &fx.admin,
        "PUT",
        "portraits/scopes",
        json!({"scopes":[]}),
        200,
    )
    .await;
    call(
        &fx.app,
        &fx.manager,
        "GET",
        &format!("portraits/members/{}", fx.member_id),
        Value::Null,
        403,
    )
    .await;

    for member in [fx.member_id, fx.manager_id] {
        call(
            &fx.app,
            &fx.admin,
            "PUT",
            &format!("portraits/members/{member}/attributes"),
            json!({"department":"研发部","job_title":"后端工程师","effective_from":"2020-01-01"}),
            200,
        )
        .await;
    }
    let definition = json!({"node_mappings":{},"job_targets":{"后端工程师":{"efficiency":90,"quality":95,"delivery":10,"collaboration":4}}});
    call(
        &fx.app,
        &fx.admin,
        "PUT",
        "portraits/rules",
        json!({"enabled":true,"ai_enabled":false,"min_samples":5,"definition":definition}),
        200,
    )
    .await;
    let configured = get(&fx.app, &fx.member, "portraits/me").await;
    assert_eq!(configured["job_targets"]["efficiency"], 90.0);
    assert!(
        metric(&configured, "efficiency")["peer_median"].is_null(),
        "fewer than ten valid peers stay hidden"
    );

    // Ten active peers with valid facts, rather than merely ten job-title rows,
    // unlock anonymous medians. Their raw values have a median of 50%.
    let peer_run = Uuid::new_v4().simple().to_string();
    for index in 0..10 {
        let username = format!("peer{index}{}", &peer_run[..10]);
        let user_id: Uuid = sqlx::query_scalar(
            "INSERT INTO users(username,password_hash) VALUES($1,'not-used') RETURNING id",
        )
        .bind(&username)
        .fetch_one(&fx.owner)
        .await
        .unwrap();
        let peer_id: Uuid = sqlx::query_scalar(
            "INSERT INTO memberships(tenant_id,user_id,name) VALUES($1,$2,$3) RETURNING id",
        )
        .bind(fx.tenant_id)
        .bind(user_id)
        .bind(format!("同岗成员 {index}"))
        .fetch_one(&fx.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO project_members(tenant_id,project_id,membership_id,role) VALUES($1,$2,$3,'editor')",
        )
        .bind(fx.tenant_id)
        .bind(fx.project_id)
        .bind(peer_id)
        .execute(&fx.owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO portrait_member_attributes(tenant_id,membership_id,department,job_title,effective_from,created_by)
             VALUES($1,$2,'研发部','后端工程师','2020-01-01',$3)",
        )
        .bind(fx.tenant_id)
        .bind(peer_id)
        .bind(fx.admin_id)
        .execute(&fx.owner)
        .await
        .unwrap();
        let source = format!("peer:{}:{}", peer_run, index);
        let on_time = if index < 5 { 1.0 } else { 0.0 };
        sqlx::query(
            "INSERT INTO portrait_facts(tenant_id,membership_id,project_id,event_at,source_type,source_id,fact_type,subject_key,title,value,attribution_basis,metadata)
             SELECT $1,$2,$3,now()-interval '1 day','task',source,kind,source||':'||kind,'同岗测试事实',value,'集成测试直接事实',metadata
             FROM (VALUES
               ($4::text,'task_due',$5::numeric,jsonb_build_object('comparison_key','软件研发:development:build')),
               ($4::text,'delivery',1::numeric,'{}'::jsonb),
               ($4::text,'first_review',1::numeric,jsonb_build_object('comparison_key',$6::text)),
               ($4::text,'review_contribution',1::numeric,'{}'::jsonb)
             ) facts(source,kind,value,metadata)",
        )
        .bind(fx.tenant_id)
        .bind(peer_id)
        .bind(fx.project_id)
        .bind(&source)
        .bind(on_time)
        .bind(format!("{}:评审流程:approve", fx.project_id))
        .execute(&fx.owner)
        .await
        .unwrap();
    }
    let with_peers = get(&fx.app, &fx.member, "portraits/me").await;
    assert_eq!(metric(&with_peers, "efficiency")["peer_count"], 10);
    assert_eq!(metric(&with_peers, "efficiency")["peer_median"], 50.0);
    assert_eq!(metric(&with_peers, "delivery")["peer_median"], 1.0);
    assert_eq!(metric(&with_peers, "quality")["peer_median"], 100.0);
    let team_job = get(
        &fx.app,
        &fx.admin,
        "portraits/overview?job_title=%E5%90%8E%E7%AB%AF%E5%B7%A5%E7%A8%8B%E5%B8%88&page_size=50",
    )
    .await;
    assert_eq!(team_job["metrics"]["member_count"], 12);
    assert_eq!(team_job["job_targets"]["efficiency"], 90.0);
    assert_eq!(team_job["dimensions"].as_array().unwrap().len(), 6);
    let team_efficiency = team_job["dimensions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["key"] == "efficiency")
        .unwrap();
    assert_eq!(team_efficiency["numerator"], 13.0);
    assert_eq!(team_efficiency["denominator"], 20.0);
    assert_eq!(team_efficiency["value"], 65.0);

    sqlx::query(
        "UPDATE portrait_facts SET metadata=jsonb_set(metadata,'{comparison_key}','\"其他任务类型\"')
         WHERE tenant_id=$1 AND source_id=$2 AND fact_type='task_due'",
    )
    .bind(fx.tenant_id)
    .bind(format!("peer:{}:0", peer_run))
    .execute(&fx.owner)
    .await
    .unwrap();
    let mismatched_peer = get(&fx.app, &fx.member, "portraits/me").await;
    assert!(
        metric(&mismatched_peer, "efficiency")["peer_median"].is_null(),
        "ten job matches but only nine same-category values stay hidden"
    );
    assert!(metric(&mismatched_peer, "efficiency")["peer_count"].is_null());
    assert_eq!(metric(&mismatched_peer, "quality")["peer_count"], 10);

    let period = configured["period"].clone();
    sqlx::query(
        "INSERT INTO portrait_suggestions(tenant_id,membership_id,metric_key,period_from,period_to,kind,title,summary)
         VALUES($1,$2,'efficiency',$3::date,$4::date,'rule','既有自动建议','争议期间应暂停展示')",
    )
    .bind(fx.tenant_id)
    .bind(fx.member_id)
    .bind(period["from"].as_str().unwrap())
    .bind(period["to"].as_str().unwrap())
    .execute(&fx.owner)
    .await
    .unwrap();
    let case = call(
        &fx.app,
        &fx.member,
        "POST",
        "portraits/cases",
        json!({"metric_key":"efficiency","period_from":period["from"],"period_to":period["to"],"explanation":"请核对两项逾期任务的外部等待记录"}),
        200,
    )
    .await;
    let disputed = get(&fx.app, &fx.member, "portraits/me").await;
    assert_eq!(metric(&disputed, "efficiency")["disputed"], true);
    assert!(
        disputed["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item["metric_key"] != "efficiency"),
        "pending verification pauses existing and new automatic conclusions"
    );
    call(
        &fx.app,
        &fx.admin,
        "PATCH",
        &format!("portraits/cases/{}", case["id"].as_str().unwrap()),
        json!({"status":"resolved","resolution":"已核对原始任务，保留统计并补充等待说明"}),
        200,
    )
    .await;
    let resolved = get(&fx.app, &fx.member, "portraits/me").await;
    assert_eq!(metric(&resolved, "efficiency")["disputed"], false);
    assert!(
        resolved["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["metric_key"] == "efficiency")
    );

    let today = Utc::now().date_naive();
    let goal = call(
        &fx.app,
        &fx.member,
        "POST",
        "portraits/goals",
        json!({"metric_key":"efficiency","title":"提高到时完成率","action":"每天检查未来三天到期任务","target_value":90,"review_date":today}),
        200,
    )
    .await;
    sync(&fx).await;
    let notifications = get(&fx.app, &fx.member, "portraits/notifications").await;
    assert!(notifications["unread_count"].as_i64().unwrap() >= 2);
    let notification_id = notifications["notifications"][0]["id"].as_str().unwrap();
    call(
        &fx.app,
        &fx.member,
        "POST",
        &format!("portraits/notifications/{notification_id}/read"),
        Value::Null,
        200,
    )
    .await;

    call(
        &fx.app,
        &fx.admin,
        "POST",
        "providers",
        json!({"name":"画像模拟模型供应商","kind":"mock"}),
        200,
    )
    .await;
    let providers = get(&fx.app, &fx.admin, "providers").await;
    let provider_id = providers[0]["id"].as_str().unwrap();
    call(
        &fx.app,
        &fx.admin,
        "POST",
        "models",
        json!({"provider_id":provider_id,"name":"画像诊断模型","identifier":"portrait-mock"}),
        200,
    )
    .await;
    let rules = get(&fx.app, &fx.admin, "portraits/rules").await;
    let current_definition = rules["versions"][0]["definition"].clone();
    call(
        &fx.app,
        &fx.admin,
        "PUT",
        "portraits/rules",
        json!({"enabled":true,"ai_enabled":true,"min_samples":5,"definition":current_definition}),
        200,
    )
    .await;
    let ai_portrait = get(&fx.app, &fx.member, "portraits/me").await;
    assert_eq!(ai_portrait["ai_enabled"], true);
    assert_eq!(ai_portrait["ai_status"], "ready");
    assert!(
        ai_portrait["suggestions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "ai" && item["metric_key"] == "efficiency"),
        "validated mock AI suggestions are stored alongside rule suggestions"
    );
    // 单次业务推理记入统一 model_calls：source=business、画像模块 + 对象引用，
    // 并生成带业务回执的用量记录（不产生 Agent Run）。
    let business: Vec<(String, Option<String>, String, String, f64)> = sqlx::query_as(
        "SELECT source,business_module,business_ref,status,cost::float8 FROM model_calls
         WHERE tenant_id=$1 AND source='business' ORDER BY created_at DESC LIMIT 1",
    )
    .bind(fx.tenant_id)
    .fetch_all(&fx.owner)
    .await
    .unwrap();
    assert_eq!(business.len(), 1, "画像诊断应产生一条业务模型调用");
    assert_eq!(business[0].0, "business");
    assert_eq!(business[0].1.as_deref(), Some("portrait"));
    assert!(business[0].2.starts_with("portrait:"));
    assert_eq!(business[0].3, "completed");
    assert!(business[0].4 >= 0.0);
    let receipt: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM usage_entries u JOIN model_calls mc
           ON u.receipt_key='business:'||mc.id::text
         WHERE mc.tenant_id=$1 AND mc.source='business'",
    )
    .bind(fx.tenant_id)
    .fetch_one(&fx.owner)
    .await
    .unwrap();
    assert_eq!(receipt, 1, "业务模型调用按调用 ID 唯一入账");

    let rules = get(&fx.app, &fx.admin, "portraits/rules").await;
    let current_definition = rules["versions"][0]["definition"].clone();
    call(
        &fx.app,
        &fx.admin,
        "PUT",
        "portraits/rules",
        json!({"enabled":false,"ai_enabled":false,"min_samples":5,"definition":current_definition}),
        200,
    )
    .await;
    call(&fx.app, &fx.member, "GET", "portraits/me", Value::Null, 404).await;
    call(
        &fx.app,
        &fx.member,
        "GET",
        "portraits/notifications",
        Value::Null,
        404,
    )
    .await;
    call(
        &fx.app,
        &fx.member,
        "POST",
        &format!("portraits/notifications/{notification_id}/read"),
        Value::Null,
        404,
    )
    .await;
    call(
        &fx.app,
        &fx.member,
        "PATCH",
        &format!("portraits/goals/{}", goal["id"].as_str().unwrap()),
        json!({"status":"completed"}),
        404,
    )
    .await;
    call(
        &fx.app,
        &fx.admin,
        "PATCH",
        &format!("portraits/cases/{}", case["id"].as_str().unwrap()),
        json!({"status":"resolved","resolution":"停用后不应允许处理"}),
        404,
    )
    .await;
    let disabled_rules = get(&fx.app, &fx.admin, "portraits/rules").await;
    assert_eq!(
        disabled_rules["enabled"], false,
        "admins can still reopen a disabled feature"
    );
}
