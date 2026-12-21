//! docs/16 第 4、5 节的授权与版本验收：绑定、升级、暂停、撤销、资源授权、
//! 范围隔离与并发修订号。

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, header},
};
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

async fn request(
    app: &Router,
    cookie: Option<&str>,
    method: &str,
    path: &str,
    body: Value,
    expected: u16,
) -> Value {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 2 * 1024 * 1024)
        .await
        .unwrap();
    assert_eq!(
        status,
        expected,
        "{method} {path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn api(
    app: &Router,
    cookie: &str,
    method: &str,
    path: &str,
    body: Value,
    expected: u16,
) -> Value {
    request(
        app,
        Some(cookie),
        method,
        &format!("/api/v1/{path}"),
        body,
        expected,
    )
    .await
}

async fn login(app: &Router, tenant: &str, username: &str) -> String {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sessions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"tenant":tenant,"username":username,"password":"Nexora-demo-42"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status().as_u16(), 200);
    response.headers()[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn test_database() -> (PgPool, PgPool) {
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
    (pool, owner)
}

struct Fixture {
    app: Router,
    pool: PgPool,
    owner: PgPool,
    tenant_code: String,
    admin: String,
    tenant: Uuid,
    admin_member: Uuid,
    project: Uuid,
    agent: Uuid,
    version: i32,
}

/// Creates a fresh tenant, its administrator, a project and an agent with an
/// explicitly declared capability set. Each test owns its tenant so the
/// existing seed data can be shared.
async fn fixture() -> Fixture {
    let (pool, owner) = test_database().await;
    let app = nexora::app(pool.clone(), false);
    let platform = login(&app, "atlas", "lin").await;
    let code = format!("ub{}", &Uuid::new_v4().simple().to_string()[..10]);
    let username = "chen".to_owned();
    api(
        &app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code,"name":"统一授权测试","administrator":{"name":"授权管理员","username":username}}),
        200,
    )
    .await;
    let admin = login(&app, &code, &username).await;
    let templates = api(&app, &admin, "GET", "templates", Value::Null, 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "活动筹备")
        .expect("活动筹备模板")["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &app,
        &admin,
        "POST",
        "projects",
        json!({"name":"统一授权项目","template_id":template}),
        200,
    )
    .await;
    let project: Uuid = api(&app, &admin, "GET", "projects", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    api(
        &app,
        &admin,
        "POST",
        "agents",
        json!({"name":"研发工程师","description":"统一授权测试"}),
        200,
    )
    .await;
    let agent: Uuid = api(&app, &admin, "GET", "agents", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "研发工程师")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    api(
        &app,
        &admin,
        "PATCH",
        &format!("agents/{agent}"),
        json!({"definition":{
            "prompt":"你是研发工程师",
            "tools":[],
            "capabilities":["record.read","git.work_branch.write"]
        }}),
        200,
    )
    .await;
    let version = api(
        &app,
        &admin,
        "GET",
        &format!("agents/{agent}"),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    let (tenant, admin_member): (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.id,m.id FROM tenants t
         JOIN memberships m ON m.tenant_id=t.id
         JOIN users u ON u.id=m.user_id
         WHERE t.code=$1 AND u.username=$2",
    )
    .bind(&code)
    .bind(&username)
    .fetch_one(&owner)
    .await
    .unwrap();
    Fixture {
        app,
        pool,
        owner,
        tenant_code: code,
        admin,
        tenant,
        admin_member,
        project,
        agent,
        version,
    }
}

async fn create_repository(f: &Fixture) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO repositories(tenant_id,namespace,path,name,created_by,visibility)
         VALUES($1,'reports','api','reports-api',$2,'private') RETURNING id",
    )
    .bind(f.tenant)
    .bind(f.admin_member)
    .fetch_one(&f.owner)
    .await
    .unwrap()
}

fn binding_body(version: i32, purposes: &[&str], resources: Value, lock: i64) -> Value {
    json!({
        "expected_lock_version": lock,
        "agent_version": version,
        "purposes": purposes,
        "audience": {"project_roles":["owner","editor"]},
        "resources": resources,
        "limits": {"max_concurrent": 2},
        "reason": "承担需求实现和研发答疑"
    })
}

#[tokio::test]
async fn binding_preview_put_version_pin_pause_revoke_restore() {
    let f = fixture().await;
    let base = format!("projects/{}/agent-bindings", f.project);
    let repo = create_repository(&f).await;

    // 预览不写入，能准确报告：对话只读可用，委托缺少仓库写映射。
    let preview = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("{base}/preview"),
        json!({
            "agent_id": f.agent,
            "agent_version": f.version,
            "purposes": ["chat","delegation"],
            "resources": {},
            "expected_lock_version": 0
        }),
        200,
    )
    .await;
    assert_eq!(preview["changed"], true);
    assert_eq!(preview["binding_id"], Value::Null);
    assert_eq!(preview["runnable"], false);
    let blockers = preview["blockers"].as_array().unwrap();
    assert!(
        blockers
            .iter()
            .any(|blocker| blocker["code"] == "resource_mapping_missing"
                && blocker["capability"] == "git.work_branch.write"),
        "{blockers:?}"
    );
    assert_eq!(
        api(&f.app, &f.admin, "GET", &base, Value::Null, 200).await,
        json!([])
    );

    // 首次加入：expected_lock_version 必须为 0。
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        binding_body(f.version, &["chat", "delegation"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(created["revision"], 1);
    assert_eq!(created["lock_version"], 1);
    assert_eq!(created["changed"], true);

    // 同一待办/授权：按用途查看能力差异。
    let chat = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}?purpose=chat"),
        Value::Null,
        200,
    )
    .await;
    let chat = &chat[0];
    assert_eq!(chat["runnable"], true, "{chat}");
    assert_eq!(chat["effective"], json!(["record.read"]));
    let delegation = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}?purpose=delegation"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(delegation[0]["runnable"], false, "{delegation}");
    assert!(
        delegation[0]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "resource_mapping_missing")
    );

    // 幂等写入不产生新修订，也不移动 lock_version。
    let same = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        binding_body(f.version, &["chat", "delegation"], json!({}), 1),
        200,
    )
    .await;
    assert_eq!(same["revision"], 1);
    assert_eq!(same["lock_version"], 1);
    assert_eq!(same["changed"], false);

    // 过期修订返回 409，并带当前 lock_version 与可执行动作。
    let stale = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        binding_body(f.version, &["chat", "delegation"], json!({}), 0),
        409,
    )
    .await;
    assert_eq!(stale["lock_version"], 1);
    assert!(
        stale["allowed_actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "preview")
    );

    // 映射仓库写资源：产生新修订和待确认的资源授权。
    let mapped = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        binding_body(
            f.version,
            &["chat", "delegation", "workflow"],
            json!({"source":[{"type":"repository","id":repo,"access":"work_branch_write"}]}),
            1,
        ),
        200,
    )
    .await;
    assert_eq!(mapped["revision"], 2);
    assert_eq!(mapped["lock_version"], 2);
    let grants = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agent-bindings/{binding}/grants"),
        Value::Null,
        200,
    )
    .await;
    let grant = &grants["grants"][0];
    assert_eq!(grant["status"], "pending");
    assert_eq!(grant["resource_type"], "repository");
    assert_eq!(grant["resource_id"], repo.to_string());
    let grant_id = grant["id"].as_str().unwrap().to_owned();

    // 尚未授予：委托仍被阻塞，effective 只有不依赖资源的 record.read。
    let delegation = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}?purpose=delegation"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(delegation[0]["runnable"], false);
    assert!(
        delegation[0]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "resource_grant_missing"
                && blocker["resource_slot"] == "source")
    );
    assert_eq!(delegation[0]["effective"], json!(["record.read"]));

    // 资源管理员确认；随后同一预览不再缺项。
    let granted = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("agent-bindings/{binding}/grants/{grant_id}"),
        json!({"status":"granted","note":"仓库管理员确认工作分支写入"}),
        200,
    )
    .await;
    assert_eq!(granted["status"], "granted");
    assert_eq!(granted["granted_by"], f.admin_member.to_string());
    let delegation = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}?purpose=delegation"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(delegation[0]["runnable"], true, "{}", delegation[0]);
    assert!(
        delegation[0]["effective"]
            .as_array()
            .unwrap()
            .contains(&json!("git.work_branch.write"))
    );

    // 暂停只阻止新工作，不新增修订。
    let paused = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        json!({"expected_lock_version":2,"status":"paused"}),
        200,
    )
    .await;
    assert_eq!(paused["status"], "paused");
    assert_eq!(paused["revision"], 2);
    assert_eq!(paused["lock_version"], 3);
    let chat = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}?purpose=chat"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(chat[0]["runnable"], false);
    assert!(
        chat[0]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "binding_paused")
    );

    // 暂停后恢复。
    let resumed = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        json!({"expected_lock_version":3,"status":"active"}),
        200,
    )
    .await;
    assert_eq!(resumed["status"], "active");
    assert_eq!(resumed["lock_version"], 4);
    assert_eq!(resumed["revision"], 2);

    // 撤销作废当前修订；重新启用必须产生新修订。
    let revoked = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        json!({"expected_lock_version":4,"status":"revoked"}),
        200,
    )
    .await;
    assert_eq!(revoked["status"], "revoked");
    assert_eq!(revoked["lock_version"], 5);
    let after = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        json!({"expected_lock_version":5,"status":"active"}),
        200,
    )
    .await;
    assert_eq!(after["status"], "active");
    assert_eq!(after["revision"], 3);
    assert_eq!(after["lock_version"], 6);
    let revisions: Vec<(i32, Option<chrono::DateTime<chrono::Utc>>)> = sqlx::query_as(
        "SELECT revision,revoked_at FROM agent_binding_revisions
         WHERE binding_id=$1 ORDER BY revision",
    )
    .bind(binding)
    .fetch_all(&f.owner)
    .await
    .unwrap();
    assert_eq!(revisions.len(), 3);
    assert!(revisions[1].1.is_some(), "被撤销的修订必须保留失效时间");
    assert!(revisions[2].1.is_none(), "重新启用的新修订未撤销");

    // 授权只属于当前项目：另一个项目看不到也不能用同一条绑定。
    api(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"另一个项目","template_id":template_id(&f).await}),
        200,
    )
    .await;
    let projects = api(&f.app, &f.admin, "GET", "projects", Value::Null, 200).await;
    let other: Uuid = projects
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "另一个项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let other_bindings = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("projects/{other}/agent-bindings"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(other_bindings, json!([]));
}

async fn template_id(f: &Fixture) -> String {
    let templates = api(&f.app, &f.admin, "GET", "templates", Value::Null, 200).await;
    templates
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn binding_scope_permissions_and_tenant_isolation() {
    let f = fixture().await;
    let base = format!("projects/{}/agent-bindings", f.project);

    // 平台管理员（其他租户）也不能操作本项目：项目不可见返回 404。
    let platform = login(&f.app, "atlas", "lin").await;
    api(&f.app, &platform, "GET", &base, Value::Null, 404).await;
    api(
        &f.app,
        &platform,
        "POST",
        &format!("{base}/preview"),
        json!({"agent_id":f.agent,"agent_version":f.version}),
        404,
    )
    .await;

    // 新租户内再建一名普通成员，加入项目为 viewer。
    let member_username = format!("view{}", &Uuid::new_v4().simple().to_string()[..8]);
    api(
        &f.app,
        &f.admin,
        "POST",
        "users",
        json!({"name":"普通成员","username":member_username,"password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let member: Uuid = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
         WHERE m.tenant_id=$1 AND u.username=$2",
    )
    .bind(f.tenant)
    .bind(&member_username)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'viewer')",
    )
    .bind(f.tenant)
    .bind(f.project)
    .bind(member)
    .execute(&f.owner)
    .await
    .unwrap();
    let member_cookie = login(&f.app, &f.tenant_code, &member_username).await;

    // 成员可以看列表，但不能预览/写入项目授权。
    api(&f.app, &member_cookie, "GET", &base, Value::Null, 200).await;
    api(
        &f.app,
        &member_cookie,
        "POST",
        &format!("{base}/preview"),
        json!({"agent_id":f.agent,"agent_version":f.version}),
        403,
    )
    .await;
    api(
        &f.app,
        &member_cookie,
        "PUT",
        &format!("{base}/{}", f.agent),
        binding_body(f.version, &["chat"], json!({}), 0),
        403,
    )
    .await;
    // 租户级绑定仅租户管理员可用。
    api(
        &f.app,
        &member_cookie,
        "GET",
        "tenant/agent-bindings",
        Value::Null,
        403,
    )
    .await;

    // 个人范围绑定允许成员为自己加入已发布版本。
    let personal = api(
        &f.app,
        &member_cookie,
        "PUT",
        &format!("me/agent-bindings/{}", f.agent),
        binding_body(f.version, &["chat"], json!({}), 0),
        200,
    )
    .await;
    assert_eq!(personal["status"], "active");
    let mine = api(
        &f.app,
        &member_cookie,
        "GET",
        "me/agent-bindings",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(mine.as_array().unwrap().len(), 1);
    assert_eq!(mine[0]["agent_id"], f.agent.to_string());
    assert_eq!(mine[0]["scope_kind"], "personal");

    // 另一租户管理员读不到这里的绑定与资源授权。
    let code2 = format!("uc{}", &Uuid::new_v4().simple().to_string()[..10]);
    // 新建独立账号，避免向共享演示账号追加租户影响其他测试的登录分支。
    let username2 = format!("u2{}", &Uuid::new_v4().simple().to_string()[..8]);
    let platform = login(&f.app, "atlas", "lin").await;
    api(
        &f.app,
        &platform,
        "POST",
        "users",
        json!({"name":"另一个管理员","username":username2,"password":"Nexora-demo-42"}),
        200,
    )
    .await;
    api(
        &f.app,
        &platform,
        "POST",
        "tenants",
        json!({"code":code2,"name":"另一个租户","administrator":{"name":"另一个管理员","username":username2}}),
        200,
    )
    .await;
    let admin2 = login(&f.app, &code2, &username2).await;
    let other_binding = "agent-bindings/00000000-0000-0000-0000-000000000000/grants";
    api(&f.app, &admin2, "GET", other_binding, Value::Null, 404).await;
    api(
        &f.app,
        &admin2,
        "POST",
        &format!("{base}/preview"),
        json!({"agent_id":f.agent,"agent_version":f.version}),
        404,
    )
    .await;
}

#[tokio::test]
async fn binding_rejects_unpublished_version_and_stale_candidates() {
    let f = fixture().await;
    let base = format!("projects/{}/agent-bindings", f.project);

    // 直接写入一个 candidate 版本；只有已发布版本能被授权引用。
    let candidate = f.version + 100;
    let spec = json!({"prompt":"候选","tools":[],"capabilities":["record.read"]});
    sqlx::query(
        "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot,spec,content_hash,status)
         VALUES($1,$2,$3,$4,$4,'candidate-hash','candidate')",
    )
    .bind(f.tenant)
    .bind(f.agent)
    .bind(candidate)
    .bind(&spec)
    .execute(&f.owner)
    .await
    .unwrap();
    let rejected = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        binding_body(candidate, &["chat"], json!({}), 0),
        422,
    )
    .await;
    assert_eq!(rejected["code"], "agent_version_not_published");
    let preview = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("{base}/preview"),
        json!({"agent_id":f.agent,"agent_version":candidate}),
        422,
    )
    .await;
    assert_eq!(preview["code"], "agent_version_not_published");
    assert_eq!(
        api(&f.app, &f.admin, "GET", &base, Value::Null, 200).await,
        json!([])
    );

    // 缺少 expected_lock_version 的写入必须拒绝，不能绕过并发控制。
    let missing = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        json!({"agent_version":f.version,"purposes":["chat"]}),
        422,
    )
    .await;
    assert_eq!(missing["code"], "invalid_input");

    // 不存在版本被拒绝；候选版本仍不可作为授权依据。
    let missing = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/{}", f.agent),
        binding_body(9_999_999, &["chat"], json!({}), 0),
        422,
    )
    .await;
    assert_eq!(missing["code"], "invalid_input");
}

#[tokio::test]
async fn draft_revision_candidate_publish_and_discovery_visibility() {
    let f = fixture().await;
    let agent_path = format!("agents/{}", f.agent);

    // fixture 的 PATCH 直接发布了 v2；新流程的草稿修订从 1 开始。
    let before: i32 = sqlx::query_scalar("SELECT draft_revision FROM agents WHERE id=$1")
        .bind(f.agent)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(before, 1);

    // 过期修订让草稿保存返回 409，且不落库。
    let stale = api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("{agent_path}/draft"),
        json!({"expected_revision": 99, "definition": {"prompt": "不应写入", "tools": []}}),
        409,
    )
    .await;
    assert_eq!(stale["draft_revision"], 1);

    let saved = api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("{agent_path}/draft"),
        json!({
            "expected_revision": 1,
            "definition": {
                "prompt": "候选版本提示词",
                "tools": [],
                "capabilities": ["record.read"]
            }
        }),
        200,
    )
    .await;
    assert_eq!(saved["draft_revision"], 2);
    let versions_before: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_versions WHERE agent_id=$1")
            .bind(f.agent)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(versions_before, 2, "保存草稿不应产生新版本");

    // 草稿生成不可变候选；摘要稳定。
    let candidate = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("{agent_path}/versions"),
        json!({"expected_draft_revision": 2}),
        200,
    )
    .await;
    assert_eq!(candidate["status"], "candidate");
    let version = candidate["version"].as_i64().unwrap() as i32;
    assert_eq!(version, 3);
    let hash = candidate["content_hash"].as_str().unwrap().to_owned();
    // 同一草稿重复创建候选返回同一版本，不产生额外记录。
    let again = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("{agent_path}/versions"),
        json!({}),
        200,
    )
    .await;
    assert_eq!(again["version"], version);

    // 候选版本不可被授权引用。
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{}/agent-bindings/preview", f.project),
        json!({"agent_id":f.agent,"agent_version":version,"purposes":["chat"]}),
        422,
    )
    .await;

    // 摘要不一致不能发布。
    let mismatch = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("{agent_path}/versions/{version}/publish"),
        json!({"content_hash":"not-the-hash"}),
        409,
    )
    .await;
    assert_eq!(mismatch["code"], "content_hash_mismatch");

    let published = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("{agent_path}/versions/{version}/publish"),
        json!({"content_hash":hash,"test_receipt":{"passed":true,"isolated":true}}),
        200,
    )
    .await;
    assert_eq!(published["status"], "published");
    assert!(published["published_at"].is_string());
    let detail = api(&f.app, &f.admin, "GET", &agent_path, Value::Null, 200).await;
    assert_eq!(detail["version"], version);
    let receipt: Option<Value> = sqlx::query_scalar(
        "SELECT test_receipt FROM agent_versions WHERE agent_id=$1 AND version=$2",
    )
    .bind(f.agent)
    .bind(version)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(receipt.unwrap()["isolated"], true);

    // 发布后可被授权引用并开始通过预览。
    let preview = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{}/agent-bindings/preview", f.project),
        json!({"agent_id":f.agent,"agent_version":version,"purposes":["chat"]}),
        200,
    )
    .await;
    assert_eq!(preview["agent_version"], version);

    // 普通成员可以「发现」租户可见的智能体；改成 private 后则不可见。
    let username = format!("look{}", &Uuid::new_v4().simple().to_string()[..8]);
    api(
        &f.app,
        &f.admin,
        "POST",
        "users",
        json!({"name":"智能体库访客","username":username,"password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let member = login(&f.app, &f.tenant_code, &username).await;
    let visible = api(&f.app, &member, "GET", "agents", Value::Null, 200).await;
    assert!(
        visible
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value["id"] == f.agent.to_string())
    );
    // 无 definitions 权限的成员不能修改草稿。
    api(
        &f.app,
        &member,
        "PATCH",
        &format!("{agent_path}/draft"),
        json!({"expected_revision":2}),
        403,
    )
    .await;

    let hidden = api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("{agent_path}/draft"),
        json!({"expected_revision":2,"visibility":"private"}),
        200,
    )
    .await;
    assert_eq!(hidden["draft_revision"], 3);
    let visible = api(&f.app, &member, "GET", "agents", Value::Null, 200).await;
    assert!(
        !visible
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value["id"] == f.agent.to_string())
    );
}

#[tokio::test]
async fn project_agent_roles_require_capabilities_and_freeze_assignment_revision() {
    let f = fixture().await;
    // 给模板声明职责，并让第一个流程节点按职责选择执行者。
    let templates = api(&f.app, &f.admin, "GET", "templates", Value::Null, 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut draft = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("templates/{template}"),
        Value::Null,
        200,
    )
    .await["draft"]
        .clone();
    draft["agent_roles"] = json!([{"key":"developer","name":"研发工程师"}]);
    draft["flows"][0]["nodes"][0]["executor"] = json!({"type":"agent","role_key":"developer"});
    draft["flows"][0]["nodes"][0]["required_capabilities"] =
        json!(["record.read", "git.work_branch.write"]);
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("templates/{template}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"职责分配项目","template_id":template}),
        200,
    )
    .await;
    let project: Uuid = api(&f.app, &f.admin, "GET", "projects", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "职责分配项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let base = format!("projects/{project}");

    // 还没有项目授权：职责未分配，候选为空。
    let roles = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}/agent-roles"),
        Value::Null,
        200,
    )
    .await;
    let template_version = roles["template_version"].as_i64().unwrap();
    assert_eq!(roles["roles"][0]["role_key"], "developer");
    assert_eq!(
        roles["roles"][0]["required_capabilities"],
        json!(["git.work_branch.write", "record.read"])
    );
    assert_eq!(roles["roles"][0]["assignment"], Value::Null);
    assert!(
        roles["roles"][0]["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "role_unassigned")
    );

    // 加入项目并开放 workflow 用途；尚未映射仓库，能力只有 record.read。
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-bindings/{}", f.agent),
        binding_body(f.version, &["workflow"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();

    let candidates = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}/agent-roles"),
        Value::Null,
        200,
    )
    .await;
    let candidate = &candidates["roles"][0]["candidates"][0];
    assert_eq!(candidate["missing"], json!(["git.work_branch.write"]));
    assert_eq!(candidate["runnable"], false);

    // 能力不完整时不能把职责绑上去。
    let rejected = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-roles/developer"),
        json!({"binding_id":binding,"template_version":template_version,"expected_revision":0}),
        422,
    )
    .await;
    assert_eq!(rejected["code"], "role_not_runnable");
    assert!(
        rejected["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "role_capability_missing"
                && blocker["capability"] == "git.work_branch.write")
    );

    // 映射仓库并确认授权后，能力满足职责要求。
    let repo = create_repository(&f).await;
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-bindings/{}", f.agent),
        binding_body(
            f.version,
            &["workflow"],
            json!({"source":[{"type":"repository","id":repo,"access":"work_branch_write"}]}),
            1,
        ),
        200,
    )
    .await;
    let grants = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agent-bindings/{binding}/grants"),
        Value::Null,
        200,
    )
    .await;
    let grant = grants["grants"][0]["id"].as_str().unwrap().to_owned();
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("agent-bindings/{binding}/grants/{grant}"),
        json!({"status":"granted"}),
        200,
    )
    .await;
    let candidates = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}/agent-roles"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(candidates["roles"][0]["candidates"][0]["runnable"], true);

    // 不能把其他项目的授权分配给本项目职责。
    api(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"另一个职责项目","template_id":template}),
        200,
    )
    .await;
    let other_project = api(&f.app, &f.admin, "GET", "projects", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "另一个职责项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let other_binding = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{other_project}/agent-bindings/{}", f.agent),
        binding_body(
            f.version,
            &["workflow"],
            json!({"source":[{"type":"repository","id":repo,"access":"work_branch_write"}]}),
            0,
        ),
        200,
    )
    .await["binding_id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-roles/developer"),
        json!({"binding_id":other_binding,"expected_revision":0}),
        422,
    )
    .await;

    // 成功分配（首次 revision=0）。
    let assigned = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-roles/developer"),
        json!({"binding_id":binding,"template_version":template_version,"expected_revision":0,"reason":"研发工程师"}),
        200,
    )
    .await;
    assert_eq!(assigned["revision"], 1);
    let roles = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("{base}/agent-roles"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(
        roles["roles"][0]["assignment"]["binding_id"],
        binding.to_string()
    );
    assert_eq!(roles["roles"][0]["assignment"]["agent_version"], f.version);
    assert_eq!(roles["roles"][0]["revision"], 1);
    assert!(roles["roles"][0]["blockers"].as_array().unwrap().is_empty());

    // 过期职责修订 409；重新分配修订递增。
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-roles/developer"),
        json!({"binding_id":binding,"expected_revision":0}),
        409,
    )
    .await;
    let reassigned = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-roles/developer"),
        json!({"binding_id":binding,"expected_revision":1}),
        200,
    )
    .await;
    assert_eq!(reassigned["revision"], 2);

    // 不存在的职责 404；模板中引用不存在的职责在保存时被拒绝。
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("{base}/agent-roles/unknown"),
        json!({"binding_id":binding,"expected_revision":0}),
        404,
    )
    .await;
    let mut bad = draft.clone();
    bad["flows"][0]["nodes"][0]["executor"] = json!({"type":"agent","role_key":"ghost"});
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("templates/{template}/draft"),
        json!({"draft":bad}),
        422,
    )
    .await;
}

#[tokio::test]
async fn workflow_start_freezes_agent_role_assignment_and_keeps_old_instance_on_old_version() {
    let f = fixture().await;
    // 模型与定义（能力仅 record.read，避免依赖仓库资源）。
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"职责流程供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"职责流程模型","identifier":"role-flow-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"办理职责节点","tools":[],
            "capabilities":["record.read"],
            "limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let first_version: i32 = sqlx::query_scalar("SELECT version FROM agents WHERE id=$1")
        .bind(f.agent)
        .fetch_one(&f.owner)
        .await
        .unwrap();

    // 模板：职责声明 + 按 role_key 的节点 + 后置人工复核。
    let templates = api(&f.app, &f.admin, "GET", "templates", Value::Null, 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut draft = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("templates/{template}"),
        Value::Null,
        200,
    )
    .await["draft"]
        .clone();
    draft["agent_roles"] = json!([{"key":"developer","name":"研发工程师"}]);
    draft["flows"] = json!([{
        "key":"role_flow","name":"职责流程","start":"agent_work",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[
            {"key":"agent_work","name":"智能体办理","mode":"direct","terminal":false,
             "executor":{"type":"agent","role_key":"developer"},
             "required_capabilities":["record.read"],
             "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]},
            {"key":"human_review","name":"人工复核","mode":"direct","terminal":true,
             "executor":{"type":"role","role":"owner"},
             "views":[{"view":"activity","actions":["view","approve"],"scope":"input"}]}
        ],
        "edges":[{"from":"agent_work","to":"human_review","kind":"normal"}]
    }]);
    draft["triggers"] = json!([{
        "key":"manual_role","name":"手动发起职责流程","type":"manual",
        "target_flow":"role_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("templates/{template}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"职责流程项目","template_id":template}),
        200,
    )
    .await;
    let project: Uuid = api(&f.app, &f.admin, "GET", "projects", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "职责流程项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();

    // 没有分配职责时，启动流程返回待修复阻塞列表。
    let record = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/views/activity/records"),
        json!({"title":"职责流程活动","data":{}}),
        200,
    )
    .await["record_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let blocked = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/role_flow/instances"),
        json!({"record_ids":[record],"inputs":{}}),
        422,
    )
    .await;
    assert_eq!(blocked["code"], "agent_role_not_ready");
    assert!(
        blocked["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["code"] == "role_unassigned" && item["role_key"] == "developer")
    );

    // 建立授权并分配职责（revision 1）。
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{project}/agent-bindings/{}", f.agent),
        binding_body(first_version, &["workflow"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    let assigned = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{project}/agent-roles/developer"),
        json!({"binding_id":binding,"expected_revision":0}),
        200,
    )
    .await;
    assert_eq!(assigned["revision"], 1);

    // 启动实例：在一个事务中冻结职责 → 绑定修订 1 → 版本 first_version。
    let started = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/role_flow/instances"),
        json!({"record_ids":[record],"inputs":{}}),
        200,
    )
    .await;
    let instance: Uuid = started["instance_id"].as_str().unwrap().parse().unwrap();
    let task: Uuid = started["task_ids"][0].as_str().unwrap().parse().unwrap();
    let frozen: Vec<(String, Uuid, i32, i32)> = sqlx::query_as(
        "SELECT role_key,binding_id,binding_revision,assignment_no
         FROM instance_agent_roles WHERE instance_id=$1 ORDER BY role_key",
    )
    .bind(instance)
    .fetch_all(&f.owner)
    .await
    .unwrap();
    assert_eq!(frozen.len(), 1);
    assert_eq!(frozen[0].0, "developer");
    assert_eq!(frozen[0].1, binding);
    assert_eq!(frozen[0].2, 1);

    let run: Option<(String, Uuid, i32, i32, Uuid)> = sqlx::query_as(
        "SELECT scenario,binding_id,binding_revision,agent_version,agent_id FROM agent_runs
         WHERE thread_id=(SELECT id FROM agent_threads WHERE origin_kind='workflow_task' AND origin_id=$1)
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(task)
    .fetch_optional(&f.owner)
    .await
    .unwrap();
    let (scenario, run_binding, run_revision, run_version, run_agent) =
        run.expect("按职责的节点应已入队唯一运行");
    assert_eq!(scenario, "workflow");
    assert_eq!(run_binding, binding);
    assert_eq!(run_revision, 1);
    assert_eq!(run_version, first_version);
    assert_eq!(run_agent, f.agent);

    // 项目升级到另一个已发布版本（v2 ⇒ 绑定修订 2）。
    let old_version = 2;
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{project}/agent-bindings/{}", f.agent),
        binding_body(old_version, &["workflow"], json!({}), 1),
        200,
    )
    .await;

    // 已启动实例仍然冻结在修订 1 与 first_version。
    let (still_revision,): (i32,) = sqlx::query_as(
        "SELECT binding_revision FROM instance_agent_roles WHERE instance_id=$1 AND role_key='developer'",
    )
    .bind(instance)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(still_revision, 1);
    let old_run_version: i32 =
        sqlx::query_scalar("SELECT agent_version FROM agent_runs WHERE id=$1")
            .bind(
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT r.id FROM agent_runs r JOIN agent_threads th ON th.id=r.thread_id
                 WHERE th.origin_kind='workflow_task' AND th.origin_id=$1 LIMIT 1",
                )
                .bind(task)
                .fetch_one(&f.owner)
                .await
                .unwrap(),
            )
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(old_run_version, first_version);

    // 新实例使用新的绑定修订和版本。
    let started2 = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/role_flow/instances"),
        json!({"record_ids":[record],"inputs":{}}),
        200,
    )
    .await;
    let instance2: Uuid = started2["instance_id"].as_str().unwrap().parse().unwrap();
    let frozen2: (Uuid, i32) = sqlx::query_as(
        "SELECT binding_id,binding_revision FROM instance_agent_roles
         WHERE instance_id=$1 AND role_key='developer'",
    )
    .bind(instance2)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(frozen2.0, binding);
    assert_eq!(frozen2.1, 2);

    // 实例职责：展示冻结分配；后续修订只能追加新 assignment_no 并写明原因。
    let roles = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("flow-instances/{instance}/agent-roles"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(roles["roles"][0]["role_key"], "developer");
    assert_eq!(roles["roles"][0]["assignment_no"], 1);
    assert_eq!(roles["roles"][0]["binding_revision"], 1);
    let reassigned = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("flow-instances/{instance}/agent-roles/developer/reassign"),
        json!({"binding_id":binding,"expected_assignment_no":1,
            "reason":"原执行者请假，由同一授权继续"}),
        200,
    )
    .await;
    assert_eq!(reassigned["assignment_no"], 2);
    assert_eq!(reassigned["binding_revision"], 2);
    let roles = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("flow-instances/{instance}/agent-roles"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(roles["roles"].as_array().unwrap().len(), 1);
    assert_eq!(roles["roles"][0]["assignment_no"], 2);
    assert_eq!(roles["roles"][0]["binding_revision"], 2);
    // 过期 assignment_no 被 409 拒绝；旧 Run 仍冻结在 first_version。
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("flow-instances/{instance}/agent-roles/developer/reassign"),
        json!({"binding_id":binding,"expected_assignment_no":1,"reason":"过期写入"}),
        409,
    )
    .await;
    let still_old_version: i32 =
        sqlx::query_scalar("SELECT agent_version FROM agent_runs WHERE id=$1")
            .bind(
                sqlx::query_scalar::<_, Uuid>(
                    "SELECT r.id FROM agent_runs r JOIN agent_threads th ON th.id=r.thread_id
             WHERE th.origin_kind='workflow_task' AND th.origin_id=$1 LIMIT 1",
                )
                .bind(task)
                .fetch_one(&f.owner)
                .await
                .unwrap(),
            )
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(still_old_version, first_version);
}

#[tokio::test]
async fn delegation_options_and_create_use_binding_capabilities_and_pin_revision() {
    let f = fixture().await;
    // 委托需要已发布版本带模型；给 fixture 智能体补模型并发布新版本。
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"委托能力供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"委托能力模型","identifier":"deleg-cap-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"办理委托","tools":[],
            "capabilities":["record.read","git.work_branch.write"],
            "limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let version: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    // 模板：一个可由人办理、带必需能力的节点，委托时必须使用项目授权。
    let templates = api(&f.app, &f.admin, "GET", "templates", Value::Null, 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut draft = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("templates/{template}"),
        Value::Null,
        200,
    )
    .await["draft"]
        .clone();
    draft["agent_roles"] = json!([]);
    draft["flows"] = json!([{
        "key":"deleg_flow","name":"委托能力流程","start":"human",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{
            "key":"human","name":"人工办理","mode":"direct","terminal":true,
            "executor":{"type":"role","role":"editor"},
            "required_capabilities":["record.read","git.work_branch.write"],
            "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]
        }],
        "edges":[]
    }]);
    draft["triggers"] = json!([{
        "key":"manual_deleg","name":"手动发起委托流程","type":"manual",
        "target_flow":"deleg_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("templates/{template}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"委托能力项目","template_id":template}),
        200,
    )
    .await;
    let project: Uuid = api(&f.app, &f.admin, "GET", "projects", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "委托能力项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let record = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/views/activity/records"),
        json!({"title":"可委托活动","data":{}}),
        200,
    )
    .await["record_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let started = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/deleg_flow/instances"),
        json!({"record_ids":[record],"inputs":{}}),
        200,
    )
    .await;
    let task = started["task_ids"][0].as_str().unwrap().to_owned();
    let options_path =
        format!("projects/{project}/tasks/{task}/delegation-options?record_id={record}");

    // 没有项目授权：没有候选，也不能委托。
    let none = api(&f.app, &f.admin, "GET", &options_path, Value::Null, 200).await;
    assert_eq!(none["can_delegate"], false);
    assert_eq!(none["agents"], json!([]));
    assert_eq!(
        none["required_capabilities"],
        json!(["record.read", "git.work_branch.write"])
    );

    // 建立授权但未映射仓库：委托预览准确显示缺项，提交被 422 拒绝。
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{project}/agent-bindings/{}", f.agent),
        binding_body(version, &["delegation"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    let options = api(&f.app, &f.admin, "GET", &options_path, Value::Null, 200).await;
    let option = &options["agents"][0];
    assert_eq!(option["binding_id"], binding.to_string());
    assert_eq!(option["runnable"], false);
    assert_eq!(option["missing"], json!(["git.work_branch.write"]));
    assert!(
        option["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "resource_mapping_missing")
    );
    assert_eq!(options["can_delegate"], false);
    let rejected = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task}/delegations"),
        json!({"agent_id":f.agent,"record_id":record,
            "expected_task_version":options["task_version"],
            "expected_record_revision":options["record_revision"],
            "expected_binding_revision":1,"instruction":"请实现需求"}),
        422,
    )
    .await;
    assert_eq!(rejected["code"], "delegation_not_runnable");
    assert_eq!(rejected["effective"], json!(["record.read"]));

    // 补上仓库映射并确认资源授权后，预览与提交使用同一修订。
    let repo = create_repository(&f).await;
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{project}/agent-bindings/{}", f.agent),
        binding_body(
            version,
            &["delegation"],
            json!({"source":[{"type":"repository","id":repo,"access":"work_branch_write"}]}),
            1,
        ),
        200,
    )
    .await;
    let grants = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agent-bindings/{binding}/grants"),
        Value::Null,
        200,
    )
    .await;
    let grant = grants["grants"][0]["id"].as_str().unwrap().to_owned();
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("agent-bindings/{binding}/grants/{grant}"),
        json!({"status":"granted"}),
        200,
    )
    .await;
    let options = api(&f.app, &f.admin, "GET", &options_path, Value::Null, 200).await;
    assert_eq!(options["can_delegate"], true);
    assert_eq!(options["agents"][0]["runnable"], true);
    assert_eq!(options["agents"][0]["binding_revision"], 2);
    assert_eq!(options["agents"][0]["missing"], json!([]));

    // 过期 binding 修订：409，不产生执行。
    let stale = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task}/delegations"),
        json!({"binding_id":binding,"record_id":record,
            "expected_task_version":options["task_version"],
            "expected_record_revision":options["record_revision"],
            "expected_binding_revision":1,"instruction":"请实现需求"}),
        409,
    )
    .await;
    assert_eq!(stale["binding_revision"], 2);

    let created = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task}/delegations"),
        json!({"binding_id":binding,"record_id":record,
            "expected_task_version":options["task_version"],
            "expected_record_revision":options["record_revision"],
            "expected_binding_revision":2,"instruction":"请实现需求"}),
        202,
    )
    .await;
    let delegation: Uuid = created["delegation"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let run: (String, Uuid, i32, i32, Uuid) = sqlx::query_as(
        "SELECT scenario,binding_id,binding_revision,agent_version,agent_id FROM agent_runs
         WHERE thread_id IN (SELECT id FROM agent_threads
           WHERE origin_kind='task_delegation' AND origin_id=$1)
         ORDER BY created_at DESC LIMIT 1",
    )
    .bind(delegation)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(run.0, "delegation");
    assert_eq!(run.1, binding);
    assert_eq!(run.2, 2);
    assert_eq!(run.3, version);
    assert_eq!(run.4, f.agent);
    let thread: (Option<Uuid>, Option<i32>) = sqlx::query_as(
        "SELECT binding_id,binding_revision FROM agent_threads
         WHERE origin_kind='task_delegation' AND origin_id=$1",
    )
    .bind(delegation)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(thread.0, Some(binding));
    assert_eq!(thread.1, Some(2));

    // A06：委托人失去项目办理资格后，已受理的委托在领取时被作废。
    let editor_name = format!("deleg{}", &Uuid::new_v4().simple().to_string()[..8]);
    api(
        &f.app,
        &f.admin,
        "POST",
        "users",
        json!({"name":"委托办理人","username":editor_name,"password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let editor: Uuid = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
         WHERE m.tenant_id=$1 AND u.username=$2",
    )
    .bind(f.tenant)
    .bind(&editor_name)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/members"),
        json!({"membership_id":editor,"role":"editor"}),
        200,
    )
    .await;
    // 新成员默认没有任何角色。为该租户新建一个「协作成员」租户角色并授予
    // projects 菜单权限，使其在项目 editor 角色下可以办理与委托。
    let member_role: Uuid = sqlx::query_scalar(
        "INSERT INTO roles(tenant_id,name,scope) VALUES($1,'协作成员','tenant') RETURNING id",
    )
    .bind(f.tenant)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO membership_roles(tenant_id,membership_id,role_id)
         VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(f.tenant)
    .bind(editor)
    .bind(member_role)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO role_grants(tenant_id,role_id,permission)
         VALUES($1,$2,'projects') ON CONFLICT DO NOTHING",
    )
    .bind(f.tenant)
    .bind(member_role)
    .execute(&f.owner)
    .await
    .unwrap();
    let editor_cookie = login(&f.app, &f.tenant_code, &editor_name).await;
    let record2 = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/views/activity/records"),
        json!({"title":"第二项可委托活动","data":{}}),
        200,
    )
    .await["record_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let started2 = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/deleg_flow/instances"),
        json!({"record_ids":[record2],"inputs":{}}),
        200,
    )
    .await;
    let task2 = started2["task_ids"][0].as_str().unwrap().to_owned();
    let options2 = api(
        &f.app,
        &editor_cookie,
        "GET",
        &format!("projects/{project}/tasks/{task2}/delegation-options?record_id={record2}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(options2["can_delegate"], true);
    let created2 = api(
        &f.app,
        &editor_cookie,
        "POST",
        &format!("projects/{project}/tasks/{task2}/delegations"),
        json!({"binding_id":binding,"record_id":record2,
            "expected_task_version":options2["task_version"],
            "expected_record_revision":options2["record_revision"],
            "expected_binding_revision":2,"instruction":"由普通成员委托"}),
        202,
    )
    .await;
    let delegation2: Uuid = created2["delegation"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let run2: Option<Uuid> =
        sqlx::query_scalar("SELECT agent_run_id FROM task_delegations WHERE id=$1")
            .bind(delegation2)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let run2 = run2.unwrap();
    // 第一条（管理员发起的）委托先置为已结束，避免占用领取。
    let admin_run: Option<Uuid> =
        sqlx::query_scalar("SELECT agent_run_id FROM task_delegations WHERE id=$1")
            .bind(delegation)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let admin_run = admin_run.unwrap();
    sqlx::query("UPDATE agent_runs SET status='completed',finished_at=now() WHERE id=$1")
        .bind(admin_run)
        .execute(&f.owner)
        .await
        .unwrap();
    // 把委托人移出项目：已受理委托在领取时发现委托人已无办理权。
    api(
        &f.app,
        &f.admin,
        "DELETE",
        &format!("projects/{project}/members/{editor}"),
        Value::Null,
        200,
    )
    .await;
    let git_root =
        std::env::temp_dir().join(format!("nexora-delegator-{}", Uuid::new_v4().simple()));
    let _ = nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root).await;
    let (run2_status, run2_error): (String, Option<String>) =
        sqlx::query_as("SELECT status,error_code FROM agent_runs WHERE id=$1")
            .bind(run2)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(run2_status, "cancelled");
    assert_eq!(run2_error.as_deref(), Some("permission_revoked"));
    let delegation2_state: String =
        sqlx::query_scalar("SELECT status FROM task_delegations WHERE id=$1")
            .bind(delegation2)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(delegation2_state, "cancelled");
}

#[tokio::test]
async fn session_binding_pins_revision_and_blocks_after_pause_or_revoke() {
    let f = fixture().await;
    // 带模型的已发布版本。
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"会话绑定供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"会话绑定模型","identifier":"session-bind-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"会话绑定提示词 v3","tools":[],
            "capabilities":["record.read"],
            "limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let version: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        binding_body(version, &["chat"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    let workspace = api(
        &f.app,
        &f.admin,
        "POST",
        "agent-workspaces",
        json!({"name":"绑定会话空间"}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 会话创建时固定 binding 修订，并落到线程上。
    let session = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"绑定会话","binding_id":binding}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let fixed: (Option<Uuid>, Option<i32>) = sqlx::query_as(
        "SELECT binding_id,binding_revision FROM agent_workspace_sessions WHERE id=$1",
    )
    .bind(Uuid::parse_str(&session).unwrap())
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(fixed.0, Some(binding));
    assert_eq!(fixed.1, Some(1));
    let thread_fixed: (Option<Uuid>, Option<i32>, String) = sqlx::query_as(
        "SELECT th.binding_id,th.binding_revision,th.kind FROM agent_threads th
         WHERE th.origin_kind='workspace_session' AND th.origin_id=$1",
    )
    .bind(Uuid::parse_str(&session).unwrap())
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(thread_fixed.0, Some(binding));
    assert_eq!(thread_fixed.1, Some(1));
    assert_eq!(thread_fixed.2, "chat");

    // 发送消息产生唯一 Run：scenario=chat，带 agent、版本与 binding 修订。
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"你好，研发工程师"}),
        202,
    )
    .await;
    let run_id: Uuid = sent["run"]["id"].as_str().unwrap().parse().unwrap();
    let run: (String, Uuid, i32, Option<Uuid>, Option<i32>) = sqlx::query_as(
        "SELECT scenario,agent_id,agent_version,binding_id,binding_revision
         FROM agent_runs WHERE id=$1",
    )
    .bind(run_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(run.0, "chat");
    assert_eq!(run.1, f.agent);
    assert_eq!(run.2, version);
    assert_eq!(run.3, Some(binding));
    assert_eq!(run.4, Some(1));
    let spec: Value = sqlx::query_scalar("SELECT spec FROM agent_runs WHERE id=$1")
        .bind(run_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(spec["system_prompt"], "会话绑定提示词 v3");
    assert_eq!(spec["model"]["model_id"], model);
    assert_eq!(spec["limits"]["max_tokens"], 1000);
    assert_eq!(
        spec["mcp_servers"][0]["enabled_tools"],
        json!(["read_record"])
    );

    // 升级项目授权到 v4：旧会话仍用固定修订 1 与旧版本。
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"会话绑定提示词 v4","tools":[],
            "capabilities":["record.read"],"limits":{"max_tokens":2000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let upgraded: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    assert_eq!(upgraded, version + 1);
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        binding_body(upgraded, &["chat"], json!({}), 1),
        200,
    )
    .await;
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"第二条消息"}),
        202,
    )
    .await;
    let run2: Uuid = sent["run"]["id"].as_str().unwrap().parse().unwrap();
    let old_run_version: i32 =
        sqlx::query_scalar("SELECT agent_version FROM agent_runs WHERE id=$1")
            .bind(run2)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(old_run_version, version, "旧会话不得悄悄跟随升级");

    // 新会话使用新修订（2）与新版本。
    let session2 = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"升级后新会话","binding_id":binding}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sent2 = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session2}/messages"),
        json!({"content":"新会话使用新版本"}),
        202,
    )
    .await;
    let run3: Uuid = sent2["run"]["id"].as_str().unwrap().parse().unwrap();
    let new_run: (i32, Option<i32>) =
        sqlx::query_as("SELECT agent_version,binding_revision FROM agent_runs WHERE id=$1")
            .bind(run3)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(new_run.0, upgraded);
    assert_eq!(new_run.1, Some(2));

    // 暂停后：已有会话不能继续新对话，也不能新建绑定会话。
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        json!({"expected_lock_version":2,"status":"paused"}),
        200,
    )
    .await;
    let paused = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"暂停后继续"}),
        422,
    )
    .await;
    assert_eq!(paused["code"], "agent_binding_unavailable");
    let blocked = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"暂停后新会话","binding_id":binding}),
        422,
    )
    .await;
    assert_eq!(blocked["code"], "agent_binding_unavailable");
}

#[tokio::test]
async fn revocation_cancels_affected_runs_revokes_tokens_and_blocks_resume() {
    let f = fixture().await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"撤权测试供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"撤权测试模型","identifier":"revoke-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"撤权提示词","tools":[],
            "capabilities":["record.read"],
            "limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let version: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        binding_body(version, &["chat"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    let workspace = api(
        &f.app,
        &f.admin,
        "POST",
        "agent-workspaces",
        json!({"name":"撤权会话空间"}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"撤权会话","binding_id":binding}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"将被撤权的消息"}),
        202,
    )
    .await;
    let run: Uuid = sent["run"]["id"].as_str().unwrap().parse().unwrap();

    // 模拟已领取：运行中 + 该 attempt 的 MCP / Git 凭据。
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO mcp_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           allowed_tools,kind,run_id,attempt_no)
         VALUES($1,$2,'撤权测试','nxmcp_revoke',$3,ARRAY['read_record'],'runtime',$4,1)",
    )
    .bind(f.tenant)
    .bind(f.admin_member)
    .bind(Uuid::new_v4().as_bytes().to_vec())
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO repository_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           scopes,kind,run_id,attempt_no)
         VALUES($1,$2,'撤权测试','nxgit_revoke',$3,ARRAY['repo:read'],'runtime',$4,1)",
    )
    .bind(f.tenant)
    .bind(f.admin_member)
    .bind(Uuid::new_v4().as_bytes().to_vec())
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();

    // 撤销授权：同一事务内取消受影响运行并撤销其凭据。
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        json!({"expected_lock_version":1,"status":"revoked"}),
        200,
    )
    .await;
    let (status, cancel_requested): (String, bool) =
        sqlx::query_as("SELECT status,cancel_requested FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(status, "running");
    assert!(cancel_requested, "运行中的 Run 必须立即收到取消请求");
    let mcp_revoked: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT revoked_at FROM mcp_tokens WHERE run_id=$1 AND kind='runtime'")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert!(mcp_revoked.is_some(), "MCP 凭据必须立即撤销");
    let git_revoked: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT revoked_at FROM repository_tokens WHERE run_id=$1 AND kind='runtime'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert!(git_revoked.is_some(), "Git 凭据必须立即撤销");

    // 中断后的恢复同样被拒绝，旧凭据不能重新生效。
    sqlx::query("UPDATE agent_runs SET status='interrupted',cancel_requested=false WHERE id=$1")
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    let resumed = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-runtime/runs/{run}/resume"),
        Value::Null,
        403,
    )
    .await;
    assert_eq!(resumed["code"], "permission_revoked");

    // 即使有人把 Run 改回 queued，领取前复验也会作废它且不签发新尝试。
    sqlx::query(
        "UPDATE agent_runs SET status='queued',cancel_requested=false,error_code=NULL,
           error_message=NULL,finished_at=NULL WHERE id=$1",
    )
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    let git_root =
        std::env::temp_dir().join(format!("nexora-revoke-claim-{}", Uuid::new_v4().simple()));
    let _ = nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
        .await
        .unwrap();
    let after_claim: (String, Option<String>, i32) =
        sqlx::query_as("SELECT status,error_code,attempt FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(after_claim.0, "cancelled");
    assert_eq!(after_claim.1.as_deref(), Some("permission_revoked"));
    assert_eq!(after_claim.2, 1, "不得为被撤销的授权签发新 attempt");

    // 撤权后旧会话不能继续，也无法新建绑定会话。
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"撤权后继续"}),
        422,
    )
    .await;
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"撤权后新会话","binding_id":binding}),
        422,
    )
    .await;
}

#[tokio::test]
async fn preset_assistants_are_unified_agents_installable_by_project_binding() {
    let f = fixture().await;
    let agents = api(&f.app, &f.admin, "GET", "agents", Value::Null, 200).await;
    let presets: Vec<Value> = agents
        .as_array()
        .unwrap()
        .iter()
        .filter(|agent| agent["origin"] == "preset")
        .cloned()
        .collect();
    assert_eq!(presets.len(), 2, "租户首次使用会安装两份预置助手");
    let general = presets
        .iter()
        .find(|agent| {
            agent["name"]
                .as_str()
                .is_some_and(|name| name.contains("通用助手"))
        })
        .unwrap();
    let preset_id: Uuid = general["id"].as_str().unwrap().parse().unwrap();
    assert_eq!(general["active"], true);
    // 重复读取不会重复安装。
    let agents_again = api(&f.app, &f.admin, "GET", "agents", Value::Null, 200).await;
    assert_eq!(
        agents_again
            .as_array()
            .unwrap()
            .iter()
            .filter(|agent| agent["origin"] == "preset")
            .count(),
        2
    );

    // 预置版本没有固定模型：会话从租户可用模型解析。
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"预置助手供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"预置助手模型","identifier":"preset-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // 安装到项目必须产生显式项目授权（binding），默认没有写资源。
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{preset_id}", f.project),
        binding_body(1, &["chat"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    let workspace = api(
        &f.app,
        &f.admin,
        "POST",
        "agent-workspaces",
        json!({"name":"预置助手会话空间"}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"预置通用助手会话","binding_id":binding}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"你好，通用助手"}),
        202,
    )
    .await;
    let run: Uuid = sent["run"]["id"].as_str().unwrap().parse().unwrap();
    let (scenario, agent_id, agent_version, run_binding, revision): (
        String,
        Uuid,
        i32,
        Option<Uuid>,
        Option<i32>,
    ) = sqlx::query_as(
        "SELECT scenario,agent_id,agent_version,binding_id,binding_revision
         FROM agent_runs WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(scenario, "chat");
    assert_eq!(agent_id, preset_id);
    assert_eq!(agent_version, 1);
    assert_eq!(run_binding, Some(binding));
    assert_eq!(revision, Some(1));
    let spec: Value = sqlx::query_scalar("SELECT spec FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert!(
        spec["system_prompt"]
            .as_str()
            .unwrap()
            .contains("天枢的通用助手")
    );
    assert_eq!(spec["model"]["model_id"], model);
    assert_eq!(
        spec["mcp_servers"][0]["enabled_tools"],
        json!(["read_record"])
    );
}

#[tokio::test]
async fn agent_runs_api_lists_scenario_pins_and_restricts_content_by_source() {
    let f = fixture().await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"运行列表供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"运行列表模型","identifier":"run-list-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"运行记录提示词","tools":[],
            "capabilities":["record.read"],"limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let version: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        binding_body(version, &["chat"], json!({}), 0),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    let workspace = api(
        &f.app,
        &f.admin,
        "POST",
        "agent-workspaces",
        json!({"name":"运行可见性空间"}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions"),
        json!({"title":"运行可见性会话","binding_id":binding}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sent = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        json!({"content":"运行列表消息"}),
        202,
    )
    .await;
    let run: Uuid = sent["run"]["id"].as_str().unwrap().parse().unwrap();

    // 发起人（管理员）看到完整内容：spec / attempts / 绑定修订。
    let list = api(
        &f.app,
        &f.admin,
        "GET",
        "agent-runs?scenario=chat",
        Value::Null,
        200,
    )
    .await;
    let listed = list
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == run.to_string())
        .expect("运行列表应包含本次 chat 运行");
    assert_eq!(listed["scenario"], "chat");
    assert_eq!(listed["agent_id"], f.agent.to_string());
    assert_eq!(listed["agent_version"], version);
    assert_eq!(listed["binding_id"], binding.to_string());
    assert_eq!(listed["binding_revision"], 1);
    assert_eq!(listed["project_id"], f.project.to_string());
    let detail = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agent-runs/{run}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(detail["content_visibility"], "full");
    assert_eq!(detail["spec"]["system_prompt"], "运行记录提示词");
    assert!(detail["attempts"].is_array());

    // 项目成员（viewer）可看元数据，但看不到 spec / 输入快照 / attempt。
    let viewer_name = format!("runview{}", &Uuid::new_v4().simple().to_string()[..8]);
    api(
        &f.app,
        &f.admin,
        "POST",
        "users",
        json!({"name":"运行查看者","username":viewer_name,"password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let viewer_id: Uuid = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
         WHERE m.tenant_id=$1 AND u.username=$2",
    )
    .bind(f.tenant)
    .bind(&viewer_name)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'viewer')",
    )
    .bind(f.tenant)
    .bind(f.project)
    .bind(viewer_id)
    .execute(&f.owner)
    .await
    .unwrap();
    let viewer = login(&f.app, &f.tenant_code, &viewer_name).await;
    let viewer_list = api(&f.app, &viewer, "GET", "agent-runs", Value::Null, 200).await;
    assert!(
        viewer_list
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == run.to_string())
    );
    let viewer_detail = api(
        &f.app,
        &viewer,
        "GET",
        &format!("agent-runs/{run}"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(viewer_detail["content_visibility"], "metadata");
    assert_eq!(viewer_detail["spec"], Value::Null);
    assert_eq!(viewer_detail["attempts"], json!([]));
    // 项目成员不能取消他人的运行。
    api(
        &f.app,
        &viewer,
        "POST",
        &format!("agent-runs/{run}/cancel"),
        Value::Null,
        403,
    )
    .await;

    // 非项目成员看不到这次运行。
    let outsider_name = format!("runout{}", &Uuid::new_v4().simple().to_string()[..8]);
    api(
        &f.app,
        &f.admin,
        "POST",
        "users",
        json!({"name":"运行外成员","username":outsider_name,"password":"Nexora-demo-42"}),
        200,
    )
    .await;
    let outsider = login(&f.app, &f.tenant_code, &outsider_name).await;
    let outsider_list = api(&f.app, &outsider, "GET", "agent-runs", Value::Null, 200).await;
    assert!(
        !outsider_list
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == run.to_string())
    );
    api(
        &f.app,
        &outsider,
        "GET",
        &format!("agent-runs/{run}"),
        Value::Null,
        404,
    )
    .await;

    // 发起人可取消：queued → cancelled，并记录审计。
    api(
        &f.app,
        &f.admin,
        "POST",
        &format!("agent-runs/{run}/cancel"),
        Value::Null,
        200,
    )
    .await;
    let cancelled = api(
        &f.app,
        &f.admin,
        "GET",
        "agent-runs?status=cancelled",
        Value::Null,
        200,
    )
    .await;
    assert!(
        cancelled
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["id"] == run.to_string())
    );
}

#[tokio::test]
async fn binding_concurrency_limit_skips_full_slot_and_claims_after_release() {
    let f = fixture().await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"并发测试供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"并发测试模型","identifier":"conc-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"并发限制","tools":[],
            "capabilities":["record.read"],"limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let version: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;
    let created = api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{}/agent-bindings/{}", f.project, f.agent),
        json!({"expected_lock_version":0,"agent_version":version,"purposes":["chat"],
            "resources":{},"audience":{},"limits":{"max_concurrent":1}}),
        200,
    )
    .await;
    let binding: Uuid = created["binding_id"].as_str().unwrap().parse().unwrap();
    let workspace = api(
        &f.app,
        &f.admin,
        "POST",
        "agent-workspaces",
        json!({"name":"并发限制空间"}),
        200,
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let mut runs = Vec::new();
    for i in 0..2 {
        let session = api(
            &f.app,
            &f.admin,
            "POST",
            &format!("agent-workspaces/{workspace}/sessions"),
            json!({"title":format!("并发会话 {i}"),"binding_id":binding}),
            200,
        )
        .await["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let sent = api(
            &f.app,
            &f.admin,
            "POST",
            &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
            json!({"content":format!("并发消息 {i}")}),
            202,
        )
        .await;
        runs.push(Uuid::parse_str(sent["run"]["id"].as_str().unwrap()).unwrap());
    }
    // 模拟第一个 Run 已占用唯一并发名额。
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(runs[0])
        .execute(&f.owner)
        .await
        .unwrap();
    let git_root =
        std::env::temp_dir().join(format!("nexora-concurrency-{}", Uuid::new_v4().simple()));
    nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
        .await
        .unwrap();
    let (blocked_status, blocked_attempt): (String, i32) =
        sqlx::query_as("SELECT status,attempt FROM agent_runs WHERE id=$1")
            .bind(runs[1])
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(blocked_status, "queued", "满额时不能领取同授权的下一个 Run");
    assert_eq!(blocked_attempt, 0, "不得签发新的 attempt");

    // 释放名额后，下一次领取可以继续，不影响其他可运行任务。
    sqlx::query("UPDATE agent_runs SET status='completed',finished_at=now() WHERE id=$1")
        .bind(runs[0])
        .execute(&f.owner)
        .await
        .unwrap();
    let _ = nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root).await;
    let claimed_attempt: i32 = sqlx::query_scalar("SELECT attempt FROM agent_runs WHERE id=$1")
        .bind(runs[1])
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert!(claimed_attempt >= 1, "释放并发名额后应被领取");
    let _ = binding;
}

#[tokio::test]
async fn manual_takeover_stops_active_delegation_and_returns_task_to_claimed() {
    let f = fixture().await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "providers",
        json!({"name":"接管测试供应商","kind":"mock"}),
        200,
    )
    .await;
    let provider = api(&f.app, &f.admin, "GET", "providers", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "POST",
        "models",
        json!({"provider_id":provider,"name":"接管测试模型","identifier":"takeover-model"}),
        200,
    )
    .await;
    let model = api(&f.app, &f.admin, "GET", "models", Value::Null, 200).await[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    api(
        &f.app,
        &f.admin,
        "PATCH",
        &format!("agents/{}", f.agent),
        json!({"definition":{
            "model_id":model,"prompt":"接管测试","tools":[],
            "capabilities":["record.read"],
            "limits":{"max_tokens":1000,"max_cost":100.0,"currency":"CNY"}
        }}),
        200,
    )
    .await;
    let version: i32 = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("agents/{}", f.agent),
        Value::Null,
        200,
    )
    .await["version"]
        .as_i64()
        .unwrap() as i32;

    let templates = api(&f.app, &f.admin, "GET", "templates", Value::Null, 200).await;
    let template = templates
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "活动筹备")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut draft = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("templates/{template}"),
        Value::Null,
        200,
    )
    .await["draft"]
        .clone();
    draft["agent_roles"] = json!([]);
    draft["flows"] = json!([{
        "key":"take_flow","name":"接管流程","start":"human",
        "input":{"view":"activity","required":true,"multiple":false},
        "nodes":[{
            "key":"human","name":"人工办理","mode":"direct","terminal":true,
            "executor":{"type":"role","role":"owner"},
            "required_capabilities":["record.read"],
            "views":[{"view":"activity","actions":["view","submit"],"scope":"input"}]
        }],
        "edges":[]
    }]);
    draft["triggers"] = json!([{
        "key":"manual_take","name":"手动发起接管流程","type":"manual",
        "target_flow":"take_flow","enabled":true,"roles":["owner","editor"],"views":["activity"]
    }]);
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("templates/{template}/draft"),
        json!({"draft":draft}),
        200,
    )
    .await;
    api(
        &f.app,
        &f.admin,
        "POST",
        "projects",
        json!({"name":"接管测试项目","template_id":template}),
        200,
    )
    .await;
    let project: Uuid = api(&f.app, &f.admin, "GET", "projects", Value::Null, 200)
        .await
        .as_array()
        .unwrap()
        .iter()
        .find(|value| value["name"] == "接管测试项目")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let record = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/views/activity/records"),
        json!({"title":"接管活动","data":{}}),
        200,
    )
    .await["record_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let started = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/flows/take_flow/instances"),
        json!({"record_ids":[record],"inputs":{}}),
        200,
    )
    .await;
    let task = started["task_ids"][0].as_str().unwrap().to_owned();
    api(
        &f.app,
        &f.admin,
        "PUT",
        &format!("projects/{project}/agent-bindings/{}", f.agent),
        binding_body(version, &["delegation"], json!({}), 0),
        200,
    )
    .await;
    let options = api(
        &f.app,
        &f.admin,
        "GET",
        &format!("projects/{project}/tasks/{task}/delegation-options?record_id={record}"),
        Value::Null,
        200,
    )
    .await;
    let created = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task}/delegations"),
        json!({"agent_id":f.agent,"record_id":record,
            "expected_task_version":options["task_version"],
            "expected_record_revision":options["record_revision"],
            "instruction":"请实现需求"}),
        202,
    )
    .await;
    let delegation: Uuid = created["delegation"]["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let run: Option<Uuid> =
        sqlx::query_scalar("SELECT agent_run_id FROM task_delegations WHERE id=$1")
            .bind(delegation)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let run = run.unwrap();

    // 人工接管：不要求任务先失败，只要有进行中的委托即可。
    let taken = api(
        &f.app,
        &f.admin,
        "POST",
        &format!("projects/{project}/tasks/{task}/actions"),
        json!({"action":"takeover","expected_task_version":options["task_version"]}),
        200,
    )
    .await;
    assert_eq!(taken["status"], "claimed");
    let delegation_state: (String, Option<String>) =
        sqlx::query_as("SELECT status,error FROM task_delegations WHERE id=$1")
            .bind(delegation)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(delegation_state.0, "cancelled");
    assert_eq!(delegation_state.1.as_deref(), Some("人工接管"));
    let run_state: (String, bool) =
        sqlx::query_as("SELECT status,cancel_requested FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(run_state.0, "cancelled");
    assert!(run_state.1);
    // 接管没有推进流程：节点仍停在本人工节点，任务归接管人。
    let (task_state, assignee): (String, Option<Uuid>) =
        sqlx::query_as("SELECT status,assignee_membership_id FROM tasks WHERE id=$1")
            .bind(Uuid::parse_str(&task).unwrap())
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(task_state, "claimed");
    assert_eq!(assignee, Some(f.admin_member));
}
