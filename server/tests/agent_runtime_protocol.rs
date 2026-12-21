use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, Request, header},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgConnectOptions};
use tower::ServiceExt;
use uuid::Uuid;

fn sha256_hex(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    format!("{:x}", hasher.finalize())
}

async fn call_internal(
    app: &Router,
    token: Option<&str>,
    path: &str,
    body: Value,
) -> (u16, HeaderMap, Vec<u8>) {
    let mut builder = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let res = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = res.status().as_u16();
    let headers = res.headers().clone();
    let bytes = to_bytes(res.into_body(), 2 * 1024 * 1024).await.unwrap();
    (status, headers, bytes.to_vec())
}

struct Fixture {
    pool: PgPool,
    owner: PgPool,
    app: Router,
    tenant: Uuid,
    member: Uuid,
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
    let (tenant, member): (Uuid, Uuid) = sqlx::query_as(
        "SELECT t.id,m.id FROM tenants t
         JOIN memberships m ON m.tenant_id=t.id
         JOIN users u ON u.id=m.user_id
         WHERE t.code='atlas' AND u.username='lin' LIMIT 1",
    )
    .fetch_one(&owner)
    .await
    .unwrap();
    let git_root = std::env::temp_dir().join(format!("nexora-art-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&git_root).unwrap();
    let app = nexora::app_with_git(
        pool.clone(),
        false,
        git_root,
        "http://127.0.0.1:3000/git".into(),
        "ssh://git@127.0.0.1:2222".into(),
    );
    Fixture {
        pool,
        owner,
        app,
        tenant,
        member,
    }
}

fn spec(model_id: Uuid) -> Value {
    json!({
        "system_prompt": "请检查当前工作空间。",
        "model": {"model_id": model_id, "display_name": "模拟模型"},
        "environment": {"kind": "workspace_snapshot", "snapshot_id": "snapshot-test", "workspace_name": "test"},
        "toolbox": [{
            "name": "list_files", "location": "container",
            "policy": {"read_only": true, "requires_approval": false, "max_calls": null},
            "config": null
        }],
        "context": {"max_context_chars": 20000, "output_reserve_chars": 2000},
        "limits": {"max_tokens": null, "max_cost": null},
        "output": {"json_schema": null}
    })
}

async fn insert_run(f: &Fixture, model_id: Uuid, token: &str) -> (Uuid, Uuid) {
    let thread = Uuid::new_v4();
    let run = Uuid::new_v4();
    let message = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,title,created_by)
         VALUES($1,$2,'test',$3,'协议测试',$4)",
    )
    .bind(thread)
    .bind(f.tenant)
    .bind(Uuid::new_v4())
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_runtime_messages(id,tenant_id,thread_id,seq,role,content,status)
         VALUES($1,$2,$3,1,'user','请检查当前工作空间。','complete')",
    )
    .bind(message)
    .bind(f.tenant)
    .bind(thread)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query("UPDATE agent_threads SET message_seq=1 WHERE id=$1")
        .bind(thread)
        .execute(&f.owner)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO agent_runs(id,tenant_id,thread_id,trigger_message_id,spec,spec_hash,status,attempt,created_by,started_at)
         VALUES($1,$2,$3,$4,$5,'test','running',1,$6,now())",
    )
    .bind(run)
    .bind(f.tenant)
    .bind(thread)
    .bind(message)
    .bind(spec(model_id))
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_attempts(tenant_id,run_id,attempt_no,token_hash,ack_seq,state,lease_expires_at,heartbeat_at)
         VALUES($1,$2,1,$3,0,'running',now()+interval '10 minutes',now())",
    )
    .bind(f.tenant)
    .bind(run)
    .bind(sha256_hex(token))
    .execute(&f.owner)
    .await
    .unwrap();
    (run, thread)
}

fn bootstrap_path(run: Uuid) -> String {
    format!("/internal/agent-runtime/v1/runs/{run}/bootstrap")
}

#[tokio::test]
async fn runtime_manager_protocol_bootstraps_events_and_finishes() {
    let f = fixture().await;
    let token = format!("token-{}", Uuid::new_v4());
    let (run, thread) = insert_run(&f, Uuid::new_v4(), &token).await;
    let boot = json!({"protocol_version":1,"attempt":1});

    let (status, _, bytes) =
        call_internal(&f.app, Some(&token), &bootstrap_path(run), boot.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["protocol_version"], 1);
    assert_eq!(body["run"]["state"], "running");
    assert_eq!(
        body["thread"]["messages"][0]["content"],
        "请检查当前工作空间。"
    );
    assert_eq!(body["thread"]["messages"][0]["seq"], 1);
    assert_eq!(body["tools"][0]["name"], "list_files");
    assert!(body["lease"]["heartbeat_interval_ms"].as_u64().unwrap() > 0);

    let (status, _, bytes) =
        call_internal(&f.app, Some("wrong"), &bootstrap_path(run), boot.clone()).await;
    assert_eq!(status, 401);
    let error: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(error["error"]["code"], "invalid_token");

    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &bootstrap_path(run),
        json!({"protocol_version":2,"attempt":1}),
    )
    .await;
    assert_eq!(status, 412);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["error"]["code"],
        "unsupported_protocol_version"
    );

    let (status, _, _) = call_internal(
        &f.app,
        Some(&token),
        &bootstrap_path(run),
        json!({"protocol_version":1,"attempt":2}),
    )
    .await;
    assert_eq!(status, 409);

    let assistant = Uuid::new_v4();
    let batch = json!({
        "protocol_version": 1,
        "attempt": 1,
        "events": [
            {"client_seq": 1, "event": {"type": "message_created", "payload": {"message": {
                "id": assistant, "seq": null, "role": "assistant", "content": "",
                "status": "streaming", "tool_calls": [], "tool_call_id": null,
                "name": null, "created_at": "2026-12-18T00:00:00Z"
            }}}},
            {"client_seq": 2, "event": {"type": "message_delta", "payload": {"message_id": assistant, "delta": "hello"}}},
            {"client_seq": 3, "event": {"type": "message_completed", "payload": {"message": {
                "id": assistant, "seq": null, "role": "assistant", "content": "hello",
                "status": "complete", "tool_calls": [], "tool_call_id": null,
                "name": null, "created_at": "2026-12-18T00:00:00Z"
            }}}},
            {"client_seq": 4, "event": {"type": "step_completed", "payload": {
                "step_no": 1, "assistant_message_id": assistant,
                "model_call_id": Uuid::new_v4(),
                "context": {"summary_before_seq": 0, "included_messages": 1,
                    "used_chars": 100, "budget_chars": 20000}
            }}}
        ]
    });
    let events_path = format!("/internal/agent-runtime/v1/runs/{run}/events");
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &events_path, batch.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["ack_seq"], 4);
    assert_eq!(response["thread_event_seq"], 4);
    assert_eq!(
        response["assignments"][0]["message_id"],
        assistant.to_string()
    );
    assert_eq!(response["assignments"][0]["seq"], 2);
    assert_eq!(response["control"]["state"], "running");

    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_runtime_events WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(count, 4);

    let (status, _, bytes) = call_internal(&f.app, Some(&token), &events_path, batch).await;
    assert_eq!(status, 200);
    let retried: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(retried["ack_seq"], 4);
    assert_eq!(retried["assignments"][0]["seq"], 2);
    let count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_runtime_events WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(count, 4, "retried events must not duplicate");
    let content: String =
        sqlx::query_scalar("SELECT content FROM agent_runtime_messages WHERE id=$1")
            .bind(assistant)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(content, "hello");

    let gap = json!({"protocol_version":1,"attempt":1,"events":[
        {"client_seq":6,"event":{"type":"notice","payload":{"text":"x"}}}
    ]});
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &events_path, gap).await;
    assert_eq!(status, 409);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["error"]["code"],
        "event_sequence_gap"
    );

    let heartbeat_path = format!("/internal/agent-runtime/v1/runs/{run}/heartbeat");
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &heartbeat_path,
        json!({"protocol_version":1,"attempt":1}),
    )
    .await;
    assert_eq!(status, 200);
    let heartbeat: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(heartbeat["control"]["state"], "running");

    let finish_path = format!("/internal/agent-runtime/v1/runs/{run}/finish");
    let finish = json!({"protocol_version":1,"attempt":1,"outcome":"completed","result":{"output_text":"done","structured":null}});
    let (status, _, bytes) =
        call_internal(&f.app, Some(&token), &finish_path, finish.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["state"],
        "completed"
    );
    let state: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(state, "completed");
    let event_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_runtime_events WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(event_count, 5);

    let (status, _, _) = call_internal(&f.app, Some(&token), &finish_path, finish).await;
    assert_eq!(status, 200, "finish must be idempotent");
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &events_path,
        json!({"protocol_version":1,"attempt":1,"events":[]}),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["error"]["code"],
        "run_terminal"
    );
}

#[tokio::test]
async fn runtime_manager_model_gateway_streams_mock_and_replays_idempotently() {
    let f = fixture().await;
    let provider = Uuid::new_v4();
    let model = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO providers(id,tenant_id,name,kind,base_url,api_key,active)
         VALUES($1,$2,$3,'mock','','',true)",
    )
    .bind(provider)
    .bind(f.tenant)
    .bind(format!("runtime-mock-{provider}"))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO models(id,tenant_id,provider_id,name,identifier,active)
         VALUES($1,$2,$3,$4,$5,true)",
    )
    .bind(model)
    .bind(f.tenant)
    .bind(provider)
    .bind(format!("runtime-mock-model-{model}"))
    .bind("runtime-mock")
    .execute(&f.owner)
    .await
    .unwrap();
    let token = format!("token-{}", Uuid::new_v4());
    let (run, _thread) = insert_run(&f, model, &token).await;
    let client_request_id = Uuid::new_v4();
    let request = json!({
        "protocol_version": 1,
        "attempt": 1,
        "client_request_id": client_request_id,
        "step_no": 1,
        "messages": [{"role": "user", "content": "hi", "tool_calls": [], "tool_call_id": null}],
        "tools": [{"name": "list_files", "description": "list", "parameters": {
            "type": "object", "properties": {"path": {"type": "string"}}
        }}]
    });
    let path = format!("/internal/agent-runtime/v1/runs/{run}/model-calls");
    let (status, headers, bytes) =
        call_internal(&f.app, Some(&token), &path, request.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    assert!(
        headers
            .get(header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );
    let body = String::from_utf8(bytes).unwrap();
    assert!(body.contains("\"type\":\"started\""));
    assert!(body.contains("\"type\":\"tool_call_delta\""));
    assert!(body.contains("list_files"));
    assert!(body.contains("\"type\":\"finished\""));

    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE run_id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(calls, 1);
    let usage_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM usage_entries WHERE agent_run_id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(usage_count, 1);
    let stored: Value = sqlx::query_scalar("SELECT response FROM model_calls WHERE run_id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert!(stored.as_array().is_some_and(|events| !events.is_empty()));

    let (status, _, replay) = call_internal(&f.app, Some(&token), &path, request).await;
    assert_eq!(status, 200);
    assert_eq!(body, String::from_utf8(replay).unwrap());
    let calls: i64 = sqlx::query_scalar("SELECT count(*) FROM model_calls WHERE run_id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(
        calls, 1,
        "idempotent replay must not create a second model call"
    );
    let usage_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM usage_entries WHERE agent_run_id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(usage_count, 1);

    let next = json!({
        "protocol_version": 1,
        "attempt": 1,
        "client_request_id": Uuid::new_v4(),
        "step_no": 2,
        "messages": [
            {"role": "user", "content": "hi", "tool_calls": [], "tool_call_id": null},
            {"role": "tool", "content": "[]", "tool_calls": [], "tool_call_id": "call_mock_list"}
        ],
        "tools": []
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, next).await;
    assert_eq!(status, 200);
    let body = String::from_utf8(bytes).unwrap();
    assert!(body.contains("\"type\":\"text_delta\""));
    assert!(body.contains("\"finish_reason\":\"stop\""));
}

#[tokio::test]
async fn runtime_manager_bootstrap_returns_cumulative_checkpoint() {
    let f = fixture().await;
    let token = format!("token-{}", Uuid::new_v4());
    let (run, _thread) = insert_run(&f, Uuid::new_v4(), &token).await;
    sqlx::query(
        "INSERT INTO agent_runtime_steps(tenant_id,run_id,step_no,assistant_message_id,model_call_id,context_manifest)
         VALUES($1,$2,3,$3,$4,'{}'::jsonb)",
    )
    .bind(f.tenant)
    .bind(run)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tool_receipts(tenant_id,run_id,call_id,step_no,attempt_no,name,status,content)
         VALUES($1,$2,'done-call',3,1,'echo','completed',$3)",
    )
    .bind(f.tenant)
    .bind(run)
    .bind("{\"ok\":true}")
    .execute(&f.owner)
    .await
    .unwrap();
    let commit_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_runtime_workspace_commits(tenant_id,run_id,commit_id,applied,request,response,tool_call_id)
         VALUES($1,$2,$3,true,'{}'::jsonb,$4,'done-call')",
    )
    .bind(f.tenant)
    .bind(run)
    .bind(commit_id)
    .bind(json!({
        "protocol_version": 1, "commit_id": commit_id, "applied": true, "results": []
    }))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tool_receipts(tenant_id,run_id,call_id,step_no,attempt_no,name,status)
         VALUES($1,$2,'open-call',3,1,'write_workspace','uncertain')",
    )
    .bind(f.tenant)
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    let path = format!("/internal/agent-runtime/v1/runs/{run}/bootstrap");
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &path,
        json!({"protocol_version":1,"attempt":1}),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    let checkpoint = &body["checkpoint"];
    assert_eq!(checkpoint["steps_used"], 1);
    assert_eq!(checkpoint["next_step_no"], 3);
    assert_eq!(checkpoint["tool_calls_used"], 2);
    assert_eq!(checkpoint["start_seq"], 1);
    assert!(checkpoint["elapsed_ms"].is_u64());
    let receipts = checkpoint["tool_calls"].as_array().unwrap();
    let done = receipts
        .iter()
        .find(|receipt| receipt["call_id"] == "done-call")
        .unwrap();
    assert_eq!(done["status"], "completed");
    assert_eq!(done["content"], "{\"ok\":true}");
    assert_eq!(done["workspace_commit"]["applied"], true);
    let open = receipts
        .iter()
        .find(|receipt| receipt["call_id"] == "open-call")
        .unwrap();
    assert_eq!(open["status"], "uncertain");
}

#[tokio::test]
async fn runtime_manager_tool_gateway_accepts_started_reservation_without_double_execution() {
    let f = fixture().await;
    let token = format!("token-{}", Uuid::new_v4());
    let (run, _thread) = insert_run(&f, Uuid::new_v4(), &token).await;
    let mut run_spec = spec(Uuid::new_v4());
    run_spec["toolbox"].as_array_mut().unwrap().push(json!({
        "name": "echo", "location": "manager",
        "policy": {"read_only": true, "requires_approval": false, "max_calls": null},
        "config": null
    }));
    sqlx::query("UPDATE agent_runs SET spec=$1 WHERE id=$2")
        .bind(run_spec)
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    let events_path = format!("/internal/agent-runtime/v1/runs/{run}/events");
    let started = json!({
        "protocol_version": 1, "attempt": 1,
        "events": [{"client_seq": 1, "event": {"type": "tool_started", "payload": {
            "tool_call_id": "echo-started", "name": "echo", "location": "manager"
        }}}]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &events_path, started).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let tool_path = format!("/internal/agent-runtime/v1/runs/{run}/tool-calls");
    let request = json!({
        "protocol_version": 1, "attempt": 1, "call_id": "echo-started",
        "name": "echo", "arguments": {"text": "hi"}, "step_no": 1
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &tool_path, request.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["success"], true);
    assert!(response["content"].as_str().unwrap().contains("hi"));
    let row: (String, String) = sqlx::query_as(
        "SELECT status,args_hash FROM tool_receipts WHERE run_id=$1 AND call_id='echo-started'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(row.0, "completed");
    assert!(!row.1.is_empty());
    let (status, _, replay) = call_internal(&f.app, Some(&token), &tool_path, request).await;
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&replay).unwrap(),
        response,
        "same call id must replay the saved receipt"
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tool_receipts WHERE run_id=$1 AND call_id='echo-started'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

async fn login_seed(app: &Router) -> String {
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/v1/sessions")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"tenant":"atlas","username":"lin","password":"Nexora-demo-42"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status().as_u16(), 200);
    res.headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned()
}

async fn call_public(
    app: &Router,
    cookie: Option<&str>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Vec<u8>) {
    let mut builder = Request::builder()
        .method(method)
        .uri(format!("/api/v1/{path}"));
    if let Some(cookie) = cookie {
        builder = builder.header(header::COOKIE, cookie);
    }
    if body.is_some() {
        builder = builder.header(header::CONTENT_TYPE, "application/json");
    }
    let request = builder
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap();
    let res = app.clone().oneshot(request).await.unwrap();
    let status = res.status().as_u16();
    let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
    (status, bytes.to_vec())
}

#[tokio::test]
async fn runtime_manager_public_snapshot_cancel_and_resume() {
    let f = fixture().await;
    let token = format!("token-{}", Uuid::new_v4());
    let (run, _thread) = insert_run(&f, Uuid::new_v4(), &token).await;
    let cookie = login_seed(&f.app).await;

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "GET",
        &format!("agent-runtime/runs/{run}"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let snapshot: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot["run"]["state"], "running");
    assert_eq!(
        snapshot["thread"]["messages"][0]["content"],
        "请检查当前工作空间。"
    );
    assert!(snapshot["thread"]["event_seq"].is_i64());

    let (status, _) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-runtime/runs/{run}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let cancel: bool = sqlx::query_scalar("SELECT cancel_requested FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert!(cancel);

    sqlx::query(
        "UPDATE agent_runs SET status='interrupted',finished_at=now(),cancel_requested=false WHERE id=$1",
    )
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO tool_receipts(tenant_id,run_id,call_id,attempt_no,name,status)
         VALUES($1,$2,'started-before-resume',1,'write_workspace','started')",
    )
    .bind(f.tenant)
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-runtime/runs/{run}/resume"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let state: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(state, "queued");
    let tool_status: String = sqlx::query_scalar(
        "SELECT status FROM tool_receipts WHERE run_id=$1 AND call_id='started-before-resume'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(
        tool_status, "uncertain",
        "resume must not silently forget a tool call that was running"
    );

    let (status, _) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-runtime/runs/{run}/resume"),
        None,
    )
    .await;
    assert_eq!(status, 409, "an already queued run cannot be resumed twice");

    // A graceful manual stop is resumable through the same checkpoint path.
    sqlx::query(
        "UPDATE agent_runs SET status='cancelled',cancel_requested=true,finished_at=now() WHERE id=$1",
    )
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-runtime/runs/{run}/resume"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let (state, cancel_requested): (String, bool) =
        sqlx::query_as("SELECT status,cancel_requested FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(state, "queued");
    assert!(!cancel_requested);
}

#[tokio::test]
async fn runtime_manager_task_events_listing_and_stop() {
    let f = fixture().await;
    let token = format!("token-{}", Uuid::new_v4());
    let (run, _thread) = insert_run(&f, Uuid::new_v4(), &token).await;
    let cookie = login_seed(&f.app).await;
    let task = Uuid::new_v4();
    let events_path = format!("/internal/agent-runtime/v1/runs/{run}/events");
    let batch = json!({
        "protocol_version":1,"attempt":1,"events":[
            {"client_seq":1,"event":{"type":"task_started","payload":{
                "task_id":task,"tool_call_id":"call_bash_1","command":"sleep 30","workdir":"",
                "mode":"async","pid":123}}},
            {"client_seq":2,"event":{"type":"task_output","payload":{"task_id":task,"delta":"started\n"}}}
        ]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &events_path, batch).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["ack_seq"], 2);
    assert_eq!(response["control"]["cancel_task_ids"], json!([]));

    let tasks_path = format!("agent-runtime/runs/{run}/tasks");
    let (status, bytes) = call_public(&f.app, Some(&cookie), "GET", &tasks_path, None).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let list: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list["tasks"][0]["task_id"], task.to_string());
    assert_eq!(list["tasks"][0]["state"], "running");
    assert_eq!(list["tasks"][0]["mode"], "async");
    assert_eq!(list["tasks"][0]["command"], "sleep 30");
    assert_eq!(list["tasks"][0]["output"], "started\n");

    // 前端停止请求经 control.cancel_task_ids 在下一次心跳下发。
    let stop_path = format!("agent-runtime/runs/{run}/tasks/{task}/stop");
    let (status, bytes) = call_public(&f.app, Some(&cookie), "POST", &stop_path, None).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &format!("/internal/agent-runtime/v1/runs/{run}/heartbeat"),
        json!({"protocol_version":1,"attempt":1}),
    )
    .await;
    assert_eq!(status, 200);
    let heartbeat: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        heartbeat["control"]["cancel_task_ids"],
        json!([task.to_string()])
    );

    // 容器上报终态后不再下发停止，重复停止返回 409。
    let finished = json!({"protocol_version":1,"attempt":1,"events":[
        {"client_seq":3,"event":{"type":"task_finished","payload":{
            "task_id":task,"tool_call_id":"call_bash_1","state":"cancelled",
            "exit_code":null,"duration_ms":812}}}
    ]});
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &events_path, finished).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["control"]["cancel_task_ids"], json!([]));
    let (status, _) = call_public(&f.app, Some(&cookie), "POST", &stop_path, None).await;
    assert_eq!(status, 409, "terminal tasks cannot be stopped again");

    let (status, bytes) = call_public(&f.app, Some(&cookie), "GET", &tasks_path, None).await;
    assert_eq!(status, 200);
    let list: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(list["tasks"][0]["state"], "cancelled");
    assert_eq!(list["tasks"][0]["exit_code"], Value::Null);
    assert_eq!(list["tasks"][0]["duration_ms"], 812);

    // Run 结束时仍 running 的任务被兜底标为 interrupted。
    let lingering = Uuid::new_v4();
    let batch = json!({"protocol_version":1,"attempt":1,"events":[
        {"client_seq":4,"event":{"type":"task_started","payload":{
            "task_id":lingering,"tool_call_id":"call_bash_2","command":"sleep 60",
            "workdir":"","mode":"sync","pid":124}}}
    ]});
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &events_path, batch).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &format!("/internal/agent-runtime/v1/runs/{run}/finish"),
        json!({"protocol_version":1,"attempt":1,"outcome":"completed",
               "result":{"output_text":"done","structured":null}}),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let state: String =
        sqlx::query_scalar("SELECT state FROM agent_runtime_tasks WHERE run_id=$1 AND task_id=$2")
            .bind(run)
            .bind(lingering)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(state, "interrupted");
}

#[allow(dead_code)]
async fn insert_queued_run(f: &Fixture, model_id: Uuid) -> (Uuid, Uuid) {
    let thread = Uuid::new_v4();
    let run = Uuid::new_v4();
    let message = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_threads(id,tenant_id,origin_kind,origin_id,title,created_by,message_seq)
         VALUES($1,$2,'test',$3,'调度测试',$4,1)",
    )
    .bind(thread)
    .bind(f.tenant)
    .bind(Uuid::new_v4())
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_runtime_messages(id,tenant_id,thread_id,seq,role,content,status)
         VALUES($1,$2,$3,1,'user','请检查当前工作空间。','complete')",
    )
    .bind(message)
    .bind(f.tenant)
    .bind(thread)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_runs(id,tenant_id,thread_id,trigger_message_id,spec,spec_hash,status,attempt,created_by)
         VALUES($1,$2,$3,$4,$5,'test','queued',0,$6)",
    )
    .bind(run)
    .bind(f.tenant)
    .bind(thread)
    .bind(message)
    .bind(spec(model_id))
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    (run, thread)
}

/// 以租户管理员身份取一份可用的个人 chat 授权（平台预置通用助手）。
async fn insert_chat_binding(f: &Fixture) -> Uuid {
    let cookie = login_seed(&f.app).await;
    let (status, bytes) = call_public(&f.app, Some(&cookie), "GET", "agents", None).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let agents: Value = serde_json::from_slice(&bytes).unwrap();
    let agent = agents
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| {
            agent["name"]
                .as_str()
                .is_some_and(|name| name.contains("通用助手"))
        })
        .or_else(|| agents.as_array().unwrap().first())
        .expect("至少有一个预置智能体");
    let agent_id = agent["id"].as_str().unwrap();
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "GET",
        "me/agent-bindings?purpose=chat",
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let existing: Value = serde_json::from_slice(&bytes).unwrap();
    if let Some(binding) = existing
        .as_array()
        .and_then(|list| list.iter().find(|binding| binding["agent_id"] == agent_id))
    {
        return Uuid::parse_str(binding["id"].as_str().unwrap()).unwrap();
    }
    let body = json!({
        "expected_lock_version":0,"agent_version":1,"purposes":["chat"],
        "audience":{},"resources":{},"limits":{},
        "reason":"协议测试对话"
    });
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "PUT",
        &format!("me/agent-bindings/{agent_id}"),
        Some(body),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let created: Value = serde_json::from_slice(&bytes).unwrap();
    Uuid::parse_str(created["binding_id"].as_str().unwrap()).unwrap()
}

async fn insert_mock_model(f: &Fixture) -> Uuid {
    let provider = Uuid::new_v4();
    let model = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO providers(id,tenant_id,name,kind,base_url,api_key,active)
         VALUES($1,$2,$3,'mock','','',true)",
    )
    .bind(provider)
    .bind(f.tenant)
    .bind(format!("scheduler-mock-provider-{provider}"))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO models(id,tenant_id,provider_id,name,identifier,active)
         VALUES($1,$2,$3,$4,$5,true)",
    )
    .bind(model)
    .bind(f.tenant)
    .bind(provider)
    .bind(format!("scheduler-mock-model-{model}"))
    .bind("scheduler-mock")
    .execute(&f.owner)
    .await
    .unwrap();
    model
}

async fn seed_workspace_file(f: &Fixture, root: Uuid, name: &str, content: &[u8]) -> Uuid {
    let parent: Uuid =
        sqlx::query_scalar("SELECT id FROM workspace_entries WHERE root_id=$1 AND is_root=true")
            .bind(root)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    let project: Uuid = sqlx::query_scalar("SELECT project_id FROM workspace_roots WHERE id=$1")
        .bind(root)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let entry = Uuid::new_v4();
    let sha = sha256_hex_bytes(content);
    sqlx::query(
        "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,parent_id,kind,name,path,content_type,size)
         VALUES($1,$2,$3,$4,$5,'file',$6,$6,'text/plain',$7)",
    )
    .bind(entry)
    .bind(f.tenant)
    .bind(project)
    .bind(root)
    .bind(parent)
    .bind(name)
    .bind(content.len() as i64)
    .execute(&f.owner)
    .await
    .unwrap();
    let version = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO workspace_versions(id,tenant_id,project_id,root_id,entry_id,version,content,size,
           sha256,content_type,actor_kind,actor_id,actor_name)
         VALUES($1,$2,$3,$4,$5,1,$6,$7,$8,'text/plain','member',$9,'测试成员')",
    )
    .bind(version)
    .bind(f.tenant)
    .bind(project)
    .bind(root)
    .bind(entry)
    .bind(content)
    .bind(content.len() as i64)
    .bind(&sha)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query("UPDATE workspace_entries SET current_version_id=$1 WHERE id=$2")
        .bind(version)
        .bind(entry)
        .execute(&f.owner)
        .await
        .unwrap();
    entry
}

/// Real Docker integration: claim a queued run, start the agent runtime
/// container against this manager, let the agent call the mock model gateway
/// and list_files, and observe the run become completed.
///
/// Requires a local image named by NEXORA_AGENT_E2E_IMAGE (default
/// nexora-agent-runtime:local) and Docker. Excluded from normal CI by ignore.
#[tokio::test]
#[ignore = "requires Docker and a local agent runtime image"]
async fn runtime_manager_scheduler_runs_agent_container() {
    if std::env::var("NEXORA_AGENT_E2E").as_deref() != Ok("1") {
        return;
    }
    let f = fixture().await;
    let model = insert_mock_model(&f).await;
    let (project, root) = insert_workspace_root(&f).await;
    seed_workspace_file(&f, root, "hello.txt", b"hello from snapshot\n").await;
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(id,tenant_id,name,source_kind,root_path,source_label,created_by,project_workspace_root_id)
         VALUES($1,$2,'项目 · 我的工作空间','managed','','项目测试',$3,$1)",
    )
    .bind(root)
    .bind(f.tenant)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES($1,$2,$3,'admin',$3)",
    )
    .bind(f.tenant)
    .bind(root)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let binding = insert_chat_binding(&f).await;
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,binding_id,binding_revision)
         VALUES($1,$2,$3,'新会话',$4,$5,$6,$7)",
    )
    .bind(session)
    .bind(f.tenant)
    .bind(root)
    .bind(model)
    .bind(f.member)
    .bind(binding)
    .bind(1)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE agent_runs SET status='cancelled',finished_at=now()
         WHERE status IN ('queued','starting','running')",
    )
    .execute(&f.owner)
    .await
    .unwrap();

    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = f.app.clone();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let workspace_root =
        std::env::temp_dir().join(format!("nexora-art-ws-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&workspace_root).unwrap();
    let git_root = std::env::temp_dir().join(format!("nexora-art-git-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&git_root).unwrap();
    let image = std::env::var("NEXORA_AGENT_E2E_IMAGE")
        .unwrap_or_else(|_| "nexora-agent-runtime:local".into());
    // SAFETY: this ignored test is intended to be run with --test-threads=1;
    // these are the worker's runtime configuration, not secrets.
    unsafe {
        std::env::set_var("NEXORA_AGENT_IMAGE", &image);
        std::env::set_var(
            "NEXORA_AGENT_MANAGER_URL",
            format!("http://host.docker.internal:{}", address.port()),
        );
        std::env::set_var("NEXORA_AGENT_WORKSPACE_ROOT", &workspace_root);
        std::env::set_var("NEXORA_DOCKER_BIN", "docker");
    }

    let cookie = login_seed(&f.app).await;
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{root}/sessions/{session}/messages"),
        Some(json!({"content":"查看项目工作空间并汇报","client_id":"e2e-runtime-1"})),
    )
    .await;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let sent: Value = serde_json::from_slice(&bytes).unwrap();
    let run = Uuid::parse_str(sent["run"]["id"].as_str().unwrap()).unwrap();
    let thread: Uuid = sqlx::query_scalar("SELECT thread_id FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();

    let pool = f.owner.clone();
    let mut state = String::new();
    for attempt in 0..40 {
        nexora::worker::tick_tenant_with_git_root(&pool, f.tenant, &git_root)
            .await
            .unwrap();
        state = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
        if state == "completed" || state == "failed" || state == "cancelled" {
            break;
        }
        if attempt > 2 && state == "running" {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }
    let error: Option<String> = sqlx::query_scalar(
        "SELECT error_code || ': ' || COALESCE(error_message,'') FROM agent_runs WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .ok()
    .flatten();
    assert_eq!(
        state, "completed",
        "runtime run did not complete; error={error:?}"
    );
    let final_content: Option<String> = sqlx::query_scalar(
        "SELECT content FROM agent_runtime_messages WHERE thread_id=$1 AND role='assistant' ORDER BY seq DESC LIMIT 1",
    )
    .bind(thread)
    .fetch_optional(&f.owner)
    .await
    .unwrap();
    assert!(
        final_content
            .as_deref()
            .is_some_and(|text| text.contains("模拟模型")),
        "unexpected final content: {final_content:?}"
    );
    let message_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_runtime_messages WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert!(
        message_count >= 4,
        "expected user, assistant, tool and final assistant messages"
    );
    let tool_content: Option<String> = sqlx::query_scalar(
        "SELECT content FROM agent_runtime_messages WHERE thread_id=$1 AND role='tool' ORDER BY seq LIMIT 1",
    )
    .bind(thread)
    .fetch_optional(&f.owner)
    .await
    .unwrap();
    assert!(
        tool_content
            .as_deref()
            .is_some_and(|text| text.contains("hello.txt")),
        "the container did not see the materialised workspace snapshot: {tool_content:?}"
    );
}

async fn insert_workspace_root(f: &Fixture) -> (Uuid, Uuid) {
    let project = Uuid::new_v4();
    let root = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects(id,tenant_id,name,template_name,template_version,snapshot,created_by)
         VALUES($1,$2,'Runtime 工作空间测试','runtime-test',1,$4,$3)",
    )
    .bind(project)
    .bind(f.tenant)
    .bind(f.member)
    .bind(json!({"views":[{"key":"activity","name":"活动","permissions":{"owner":["view"]}}]}))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspace_roots(
           id,tenant_id,project_id,kind,owner_kind,owner_membership_id,relative_path)
         VALUES($1,$2,$3,'user_project','user',$4,$5)",
    )
    .bind(root)
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .bind(format!(
        "{}/users/{}/projects/{}",
        f.tenant, f.member, project
    ))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspace_entries(id,tenant_id,project_id,root_id,is_root,kind,name,path)
         VALUES($1,$2,$3,$4,true,'folder','','')",
    )
    .bind(Uuid::new_v4())
    .bind(f.tenant)
    .bind(project)
    .bind(root)
    .execute(&f.owner)
    .await
    .unwrap();
    (project, root)
}

async fn insert_input_workspace_session(f: &Fixture) -> (Uuid, Uuid) {
    let (project, workspace) = insert_workspace_root(f).await;
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(id,tenant_id,name,source_kind,root_path,source_label,created_by,project_workspace_root_id)
         VALUES($1,$2,'输入队列测试','managed','','输入队列测试',$3,$1)",
    )
    .bind(workspace)
    .bind(f.tenant)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES($1,$2,$3,'admin',$3)",
    )
    .bind(f.tenant)
    .bind(workspace)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let model = insert_mock_model(f).await;
    let binding = insert_chat_binding(&f).await;
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,binding_id,binding_revision)
         VALUES($1,$2,$3,'输入队列测试',$4,$5,$6,$7)",
    )
    .bind(session)
    .bind(f.tenant)
    .bind(workspace)
    .bind(model)
    .bind(f.member)
    .bind(binding)
    .bind(1)
    .execute(&f.owner)
    .await
    .unwrap();
    (workspace, session)
}

async fn send_input_message(
    app: &Router,
    cookie: &str,
    workspace: Uuid,
    session: Uuid,
    content: &str,
    client_id: &str,
    delivery: &str,
) -> Value {
    let (status, bytes) = call_public(
        app,
        Some(cookie),
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        Some(json!({"content":content,"client_id":client_id,"delivery":delivery})),
    )
    .await;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    serde_json::from_slice(&bytes).unwrap()
}

async fn make_run_running(f: &Fixture, run: Uuid, attempt: i32, token: &str) {
    sqlx::query(
        "UPDATE agent_runs SET status='running',attempt=$2,started_at=now(),finished_at=NULL,
         cancel_requested=false WHERE id=$1",
    )
    .bind(run)
    .bind(attempt)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_attempts(tenant_id,run_id,attempt_no,token_hash,ack_seq,state,lease_expires_at,heartbeat_at)
         VALUES($1,$2,$3,$4,0,'running',now()+interval '10 minutes',now())",
    )
    .bind(f.tenant)
    .bind(run)
    .bind(attempt)
    .bind(sha256_hex(token))
    .execute(&f.owner)
    .await
    .unwrap();
}

fn sha256_hex_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

#[tokio::test]
async fn runtime_manager_workspace_commit_cas_and_idempotency() {
    let f = fixture().await;
    let (_project, root) = insert_workspace_root(&f).await;
    let token = format!("token-{}", Uuid::new_v4());
    let (run, _thread) = insert_run(&f, Uuid::new_v4(), &token).await;
    let mut run_spec = spec(Uuid::new_v4());
    run_spec["environment"]["snapshot_id"] = json!(root.to_string());
    sqlx::query("UPDATE agent_runs SET spec=$1 WHERE id=$2")
        .bind(run_spec)
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    let path = format!("/internal/agent-runtime/v1/runs/{run}/workspace/commit");
    let commit_id = Uuid::new_v4();
    let create = json!({
        "protocol_version": 1, "attempt": 1, "commit_id": commit_id,
        "changes": [{
            "path": "notes/new.md", "action": "upsert", "base_version": null,
            "content": "hello runtime\n", "content_type": "text/plain"
        }]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, create.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], true);
    let version = response["results"][0]["version"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(version, sha256_hex_bytes(b"hello runtime\n"));
    assert_eq!(response["results"][0]["status"], "applied");

    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workspace_versions v JOIN workspace_entries e ON e.id=v.entry_id
         WHERE e.root_id=$1 AND e.path='notes/new.md'",
    )
    .bind(root)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(count, 1);

    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, create).await;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), response);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM workspace_versions v JOIN workspace_entries e ON e.id=v.entry_id
         WHERE e.root_id=$1 AND e.path='notes/new.md'",
    )
    .bind(root)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(count, 1, "same commit_id must not create a second version");

    let conflict = json!({
        "protocol_version": 1, "attempt": 1, "commit_id": Uuid::new_v4(),
        "changes": [{
            "path": "notes/new.md", "action": "upsert", "base_version": "not-current",
            "content": "overwrite", "content_type": "text/plain"
        }]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, conflict).await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], false);
    assert_eq!(response["results"][0]["status"], "conflict");
    let content: Vec<u8> = sqlx::query_scalar(
        "SELECT v.content FROM workspace_versions v JOIN workspace_entries e ON e.id=v.entry_id
         WHERE e.root_id=$1 AND e.path='notes/new.md' ORDER BY v.version DESC LIMIT 1",
    )
    .bind(root)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(content, b"hello runtime\n");

    let update = json!({
        "protocol_version": 1, "attempt": 1, "commit_id": Uuid::new_v4(),
        "changes": [{
            "path": "notes/new.md", "action": "upsert", "base_version": version,
            "content": "hello v2\n", "content_type": "text/plain"
        }]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, update).await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], true);
    let version2 = response["results"][0]["version"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(version2, sha256_hex_bytes(b"hello v2\n"));

    // Bound HTML working copies use external immutable storage on both the
    // initial commit and a subsequent CAS update, never workspace_versions.content.
    let html_path = format!(".agent/record-html/{}/content.html", Uuid::new_v4());
    let html_create = json!({
        "protocol_version": 1, "attempt": 1, "commit_id": Uuid::new_v4(),
        "changes": [{"path": html_path, "action": "upsert", "base_version": null,
            "content": "<p>agent v1</p>", "content_type": "text/html"}]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, html_create).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], true);
    let html_version = response["results"][0]["version"]
        .as_str()
        .unwrap()
        .to_owned();
    let (content, storage): (Option<Vec<u8>>, Option<String>) = sqlx::query_as(
        "SELECT v.content,v.storage_key FROM workspace_versions v
         JOIN workspace_entries e ON e.id=v.entry_id WHERE e.root_id=$1 AND e.path=$2",
    )
    .bind(root)
    .bind(&html_path)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert!(content.is_none());
    assert!(storage.is_some());
    let html_update = json!({
        "protocol_version": 1, "attempt": 1, "commit_id": Uuid::new_v4(),
        "changes": [{"path": html_path, "action": "upsert", "base_version": html_version,
            "content": "<p>agent v2</p>", "content_type": "text/html"}]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, html_update).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["applied"],
        true
    );

    let delete = json!({
        "protocol_version": 1, "attempt": 1, "commit_id": Uuid::new_v4(),
        "changes": [{"path": "notes/new.md", "action": "delete", "base_version": version2}]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, delete).await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], true);
    let trashed: Option<chrono::DateTime<chrono::Utc>> = sqlx::query_scalar(
        "SELECT trashed_at FROM workspace_entries WHERE root_id=$1 AND path='notes/new.md'",
    )
    .bind(root)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert!(trashed.is_some());
}

#[tokio::test]
async fn agent_workspace_message_send_uses_runtime_run_for_project_sessions() {
    let f = fixture().await;
    let (project, root) = insert_workspace_root(&f).await;
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(id,tenant_id,name,source_kind,root_path,source_label,created_by,project_workspace_root_id)
         VALUES($1,$2,'项目 · 我的工作空间','managed','','项目测试',$3,$1)",
    )
    .bind(root)
    .bind(f.tenant)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES($1,$2,$3,'admin',$3)",
    )
    .bind(f.tenant)
    .bind(root)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let model = insert_mock_model(&f).await;
    let binding = insert_chat_binding(&f).await;
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,binding_id,binding_revision)
         VALUES($1,$2,$3,'新会话',$4,$5,$6,$7)",
    )
    .bind(session)
    .bind(f.tenant)
    .bind(root)
    .bind(model)
    .bind(f.member)
    .bind(binding)
    .bind(1)
    .execute(&f.owner)
    .await
    .unwrap();

    let cookie = login_seed(&f.app).await;
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{root}/sessions/{session}/messages"),
        Some(json!({"content":"请看看项目工作空间","client_id":"runtime-bridge-1"})),
    )
    .await;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let sent: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(sent["message"]["role"], "user");
    assert_eq!(sent["run"]["status"], "queued");
    let run = Uuid::parse_str(sent["run"]["id"].as_str().unwrap()).unwrap();

    let (thread_id, run_status, spec): (Uuid, String, Value) =
        sqlx::query_as("SELECT r.thread_id,r.status,r.spec FROM agent_runs r WHERE r.id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(run_status, "queued");
    assert_eq!(spec["environment"]["snapshot_id"], root.to_string());
    assert!(spec["toolbox"].as_array().unwrap().len() >= 7);
    let tool_names: Vec<&str> = spec["toolbox"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|binding| binding["name"].as_str())
        .collect();
    for expected in [
        "bash",
        "edit",
        "write",
        "read",
        "task_list",
        "task_output",
        "task_stop",
    ] {
        assert!(tool_names.contains(&expected), "missing tool {expected}");
    }
    // Platform read tools now come from the manager's own MCP server: the
    // RunSpec names it (URL + env-var reference, never the token itself).
    let mcp_servers = spec["mcp_servers"].as_array().unwrap();
    assert_eq!(mcp_servers.len(), 1);
    assert_eq!(mcp_servers[0]["name"], "nexora");
    assert_eq!(mcp_servers[0]["transport"]["kind"], "streamable_http");
    assert_eq!(
        mcp_servers[0]["transport"]["bearer_token_env_var"],
        "NEXORA_MCP_TOKEN"
    );
    assert!(
        mcp_servers[0]["transport"]["url"]
            .as_str()
            .unwrap()
            .ends_with("/mcp")
    );
    assert_eq!(mcp_servers[0]["required"], false);
    let origin: String = sqlx::query_scalar("SELECT origin_kind FROM agent_threads WHERE id=$1")
        .bind(thread_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(origin, "workspace_session");

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "GET",
        &format!("agent-workspaces/{root}/sessions/{session}"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let snapshot: Value = serde_json::from_slice(&bytes).unwrap();
    let snapshot_messages = snapshot["messages"].as_array().unwrap();
    assert_eq!(
        snapshot_messages.last().unwrap()["content"],
        "请看看项目工作空间"
    );
    assert_eq!(snapshot["session"]["active_run"]["id"], sent["run"]["id"]);
    assert_eq!(snapshot["session"]["active_run"]["status"], "queued");
    assert_eq!(snapshot["cursor"], snapshot["session"]["event_seq"]);

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{root}/sessions/{session}/messages"),
        Some(json!({"content":"再来一条","client_id":"runtime-bridge-2"})),
    )
    .await;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let queued: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(queued["message"].is_null());
    assert_eq!(queued["input"]["mode"], "queue");
    assert_eq!(queued["input"]["status"], "queued");
    assert_eq!(queued["run"]["status"], "queued");
    assert_ne!(queued["run"]["id"], sent["run"]["id"]);
    let queued_run = Uuid::parse_str(queued["run"]["id"].as_str().unwrap()).unwrap();
    let future_messages: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runtime_messages WHERE thread_id=$1 AND content='再来一条'",
    )
    .bind(thread_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(future_messages, 0, "queued content must stay in the inbox");

    let (status, _) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspace-runs/{run}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let cancelled: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(cancelled, "cancelled");
    let queued_status: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(queued_run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(
        queued_status, "queued",
        "stopping one run preserves later input"
    );

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{root}/sessions/{session}/messages"),
        Some(json!({"content":"取消后重新发送","client_id":"runtime-bridge-1"})),
    )
    .await;
    assert_eq!(
        status,
        202,
        "idempotent client_id must replay: {}",
        String::from_utf8_lossy(&bytes)
    );
    let replay: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(replay["run"]["id"], sent["run"]["id"]);

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspace-runs/{run}/resume"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let resumed: (String, bool) =
        sqlx::query_as("SELECT status,cancel_requested FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(resumed.0, "queued");
    assert!(!resumed.1);
}

#[tokio::test]
async fn agent_workspace_inputs_materialize_only_on_accept_and_requeue_finish_races() {
    let f = fixture().await;
    let (workspace, session) = insert_input_workspace_session(&f).await;
    let cookie = login_seed(&f.app).await;
    let initial = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "初始任务",
        "input-initial",
        "auto",
    )
    .await;
    let run = Uuid::parse_str(initial["run"]["id"].as_str().unwrap()).unwrap();
    let queued = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "排队后提升",
        "input-promote",
        "queue",
    )
    .await;
    let promoted_input = Uuid::parse_str(queued["input"]["id"].as_str().unwrap()).unwrap();
    let empty_run = Uuid::parse_str(queued["run"]["id"].as_str().unwrap()).unwrap();
    let token = format!("input-token-{}", Uuid::new_v4());
    make_run_running(&f, run, 1, &token).await;
    let thread: Uuid = sqlx::query_scalar("SELECT thread_id FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();

    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &bootstrap_path(run),
        json!({"protocol_version":1,"attempt":1}),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let boot: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(boot["thread"]["messages"].as_array().unwrap().len(), 1);
    assert_eq!(boot["thread"]["messages"][0]["content"], "初始任务");

    let first = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "立即输入一",
        "input-steer-1",
        "steer",
    )
    .await;
    let second = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "立即输入二",
        "input-steer-2",
        "steer",
    )
    .await;
    let first_id = Uuid::parse_str(first["input"]["id"].as_str().unwrap()).unwrap();
    let second_id = Uuid::parse_str(second["input"]["id"].as_str().unwrap()).unwrap();
    let heartbeat_path = format!("/internal/agent-runtime/v1/runs/{run}/heartbeat");
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &heartbeat_path,
        json!({"protocol_version":1,"attempt":1}),
    )
    .await;
    assert_eq!(status, 200);
    let heartbeat: Value = serde_json::from_slice(&bytes).unwrap();
    let offered = heartbeat["control"]["pending_inputs"].as_array().unwrap();
    assert_eq!(offered.len(), 2);
    assert_eq!(offered[0]["input_id"], first_id.to_string());
    assert_eq!(offered[1]["input_id"], second_id.to_string());
    let before_accept: i64 =
        sqlx::query_scalar("SELECT count(*) FROM agent_runtime_messages WHERE thread_id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(before_accept, 1);

    let accept_path = format!("/internal/agent-runtime/v1/runs/{run}/accept-inputs");
    let accept_body = json!({
        "protocol_version":1,"attempt":1,"input_ids":[second_id,first_id]
    });
    let (status, _, bytes) =
        call_internal(&f.app, Some(&token), &accept_path, accept_body.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let accepted: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(accepted["messages"][0]["content"], "立即输入一");
    assert_eq!(accepted["messages"][1]["content"], "立即输入二");
    assert_eq!(accepted["messages"][0]["seq"], 2);
    assert_eq!(accepted["messages"][1]["seq"], 3);
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &accept_path, accept_body).await;
    assert_eq!(status, 200);
    let replay: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        replay, accepted,
        "accept retry must replay the same assignments"
    );

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspace-inputs/{promoted_input}/steer"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let promoted: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(promoted["status"], "pending");
    assert_eq!(promoted["target_run_id"], run.to_string());
    let old_run: (String, Option<Uuid>) =
        sqlx::query_as("SELECT status,trigger_input_id FROM agent_runs WHERE id=$1")
            .bind(empty_run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(old_run.0, "cancelled");
    assert_eq!(old_run.1, None);
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &accept_path,
        json!({"protocol_version":1,"attempt":1,"input_ids":[promoted_input]}),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let promoted_message: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(promoted_message["messages"][0]["content"], "排队后提升");
    assert_eq!(promoted_message["messages"][0]["seq"], 4);

    let cancelled = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "取消一个已下发提议",
        "input-cancel-offer",
        "steer",
    )
    .await;
    let cancelled_id = Uuid::parse_str(cancelled["input"]["id"].as_str().unwrap()).unwrap();
    let (status, _) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspace-inputs/{cancelled_id}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &accept_path,
        json!({"protocol_version":1,"attempt":1,"input_ids":[cancelled_id]}),
    )
    .await;
    assert_eq!(status, 200, "cancelled offers are safe to forget");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["messages"],
        json!([])
    );

    let racing = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "完成竞态后另起一轮",
        "input-finish-race",
        "steer",
    )
    .await;
    let racing_id = Uuid::parse_str(racing["input"]["id"].as_str().unwrap()).unwrap();
    let finish_path = format!("/internal/agent-runtime/v1/runs/{run}/finish");
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &finish_path,
        json!({"protocol_version":1,"attempt":1,"outcome":"completed","result":{"output_text":"done","structured":null}}),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let (mode, input_status, target, message_id): (String, String, Uuid, Option<Uuid>) =
        sqlx::query_as(
            "SELECT mode,status,target_run_id,message_id FROM agent_runtime_inputs WHERE id=$1",
        )
        .bind(racing_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(mode, "queue");
    assert_eq!(input_status, "queued");
    assert_ne!(target, run);
    assert!(message_id.is_none());
    let queued_status: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(target)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(queued_status, "queued");
    let paused: bool =
        sqlx::query_scalar("SELECT input_queue_paused FROM agent_threads WHERE id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert!(!paused, "successful completion continues the queue");
    let messages: Vec<String> = sqlx::query_scalar(
        "SELECT content FROM agent_runtime_messages WHERE thread_id=$1 AND role='user' ORDER BY seq",
    )
    .bind(thread)
    .fetch_all(&f.owner)
    .await
    .unwrap();
    assert_eq!(
        messages,
        vec!["初始任务", "立即输入一", "立即输入二", "排队后提升"]
    );
}

#[tokio::test]
async fn agent_workspace_input_failures_pause_and_explicitly_resume() {
    let f = fixture().await;
    let (workspace, session) = insert_input_workspace_session(&f).await;
    let cookie = login_seed(&f.app).await;
    let initial = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "会失败的任务",
        "failed-initial",
        "auto",
    )
    .await;
    let run = Uuid::parse_str(initial["run"]["id"].as_str().unwrap()).unwrap();
    let token = format!("failed-input-token-{}", Uuid::new_v4());
    make_run_running(&f, run, 1, &token).await;
    let queued = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "失败后等待",
        "failed-queued",
        "queue",
    )
    .await;
    let steering = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "失败时也回队",
        "failed-steering",
        "steer",
    )
    .await;
    let steering_id = Uuid::parse_str(steering["input"]["id"].as_str().unwrap()).unwrap();
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &format!("/internal/agent-runtime/v1/runs/{run}/finish"),
        json!({"protocol_version":1,"attempt":1,"outcome":"failed","result":null,"error":{"code":"test_failed","message":"test"}}),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let thread: Uuid = sqlx::query_scalar("SELECT thread_id FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    let paused: bool =
        sqlx::query_scalar("SELECT input_queue_paused FROM agent_threads WHERE id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert!(paused);
    let requeued: (String, String) =
        sqlx::query_as("SELECT mode,status FROM agent_runtime_inputs WHERE id=$1")
            .bind(steering_id)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(requeued, ("queue".into(), "queued".into()));
    let queued_run = Uuid::parse_str(queued["run"]["id"].as_str().unwrap()).unwrap();
    let queued_status: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(queued_run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(queued_status, "queued");
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/input-queue/resume"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let paused: bool =
        sqlx::query_scalar("SELECT input_queue_paused FROM agent_threads WHERE id=$1")
            .bind(thread)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert!(!paused);

    let (workspace2, session2) = insert_input_workspace_session(&f).await;
    let initial2 = send_input_message(
        &f.app,
        &cookie,
        workspace2,
        session2,
        "可恢复任务",
        "cancel-initial",
        "auto",
    )
    .await;
    let run2 = Uuid::parse_str(initial2["run"]["id"].as_str().unwrap()).unwrap();
    let token2 = format!("cancel-input-token-{}", Uuid::new_v4());
    make_run_running(&f, run2, 1, &token2).await;
    let _ = send_input_message(
        &f.app,
        &cookie,
        workspace2,
        session2,
        "停止后保留",
        "cancel-queued",
        "queue",
    )
    .await;
    let (status, _) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspace-runs/{run2}/cancel"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let (status, _, _) = call_internal(
        &f.app,
        Some(&token2),
        &format!("/internal/agent-runtime/v1/runs/{run2}/finish"),
        json!({"protocol_version":1,"attempt":1,"outcome":"cancelled","result":null,"error":null}),
    )
    .await;
    assert_eq!(status, 200);
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspace-runs/{run2}/resume"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let resumed: (String, bool) = sqlx::query_as(
        "SELECT r.status,t.input_queue_paused FROM agent_runs r
         JOIN agent_threads t ON t.id=r.thread_id WHERE r.id=$1",
    )
    .bind(run2)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(resumed.0, "queued");
    assert!(!resumed.1);

    let (status, _) = call_public(
        &f.app,
        Some(&cookie),
        "DELETE",
        &format!("agent-workspaces/{workspace2}/sessions/{session2}"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{workspace2}/sessions/{session2}/input-queue/resume"),
        None,
    )
    .await;
    assert_eq!(
        status,
        409,
        "archived sessions cannot restart input delivery: {}",
        String::from_utf8_lossy(&bytes)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap()["code"],
        "session_archived"
    );
}

#[tokio::test]
async fn runtime_manager_tool_gateway_checks_toolbox_and_is_idempotent() {
    let f = fixture().await;
    let token = format!("token-{}", Uuid::new_v4());
    let (run, _thread) = insert_run(&f, Uuid::new_v4(), &token).await;
    let mut run_spec = spec(Uuid::new_v4());
    run_spec["toolbox"].as_array_mut().unwrap().push(json!({
        "name": "echo", "location": "manager",
        "policy": {"read_only": true, "requires_approval": false, "max_calls": null},
        "config": null
    }));
    sqlx::query("UPDATE agent_runs SET spec=$1 WHERE id=$2")
        .bind(run_spec)
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    let path = format!("/internal/agent-runtime/v1/runs/{run}/tool-calls");
    let request = json!({
        "protocol_version": 1, "attempt": 1, "call_id": "echo-1",
        "name": "echo", "arguments": {"text": "hi"}, "step_no": 1
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, request.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["success"], true);
    assert!(response["content"].as_str().unwrap().contains("hi"));
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tool_receipts WHERE run_id=$1 AND call_id='echo-1'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(count, 1);

    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, request).await;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), response);
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tool_receipts WHERE run_id=$1 AND call_id='echo-1'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(count, 1, "same call_id must not insert a second tool call");

    let local = json!({
        "protocol_version": 1, "attempt": 1, "call_id": "local-1",
        "name": "list_files", "arguments": {"path": ""}, "step_no": 1
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, local).await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["success"], false);
    assert_eq!(response["error_code"], "tool_location_mismatch");

    let unknown = json!({
        "protocol_version": 1, "attempt": 1, "call_id": "unknown-1",
        "name": "nope", "arguments": {}, "step_no": 1
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, unknown).await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["success"], false);
    assert_eq!(response["error_code"], "tool_not_allowed");
}

#[tokio::test]
async fn runtime_manager_platform_read_tools_use_workspace_project_context() {
    let f = fixture().await;
    let (project, root) = insert_workspace_root(&f).await;
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES($1,$2,$3,'owner')",
    )
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(id,tenant_id,name,source_kind,root_path,source_label,created_by,project_workspace_root_id)
         VALUES($1,$2,'项目 · 我的工作空间','managed','','项目测试',$3,$1)",
    )
    .bind(root)
    .bind(f.tenant)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES($1,$2,$3,'admin',$3)",
    )
    .bind(f.tenant)
    .bind(root)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let model = insert_mock_model(&f).await;
    let binding = insert_chat_binding(&f).await;
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,binding_id,binding_revision)
         VALUES($1,$2,$3,'新会话',$4,$5,$6,$7)",
    )
    .bind(session)
    .bind(f.tenant)
    .bind(root)
    .bind(model)
    .bind(f.member)
    .bind(binding)
    .bind(1)
    .execute(&f.owner)
    .await
    .unwrap();

    let record = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO records(id,tenant_id,project_id,view_key,title,body,data,created_by,updated_by)
         VALUES($1,$2,$3,'activity','运行时记录','记录正文','{\"prio\":\"high\"}'::jsonb,$4,$4)",
    )
    .bind(record)
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let base = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO knowledge_bases(id,tenant_id,project_id,name,created_by)
         VALUES($1,$2,$3,'运行时知识库',$4)",
    )
    .bind(base)
    .bind(f.tenant)
    .bind(project)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let cookie = login_seed(&f.app).await;
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("knowledge-bases/{base}/documents"),
        Some(json!({"name":"运行时文档","path":"runtime/guide.md","content":"运行时知识检索命中"})),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));

    let token = format!("platform-token-{}", Uuid::new_v4());
    let (run, thread) = insert_run(&f, model, &token).await;
    sqlx::query(
        "UPDATE agent_threads SET origin_kind='workspace_session',origin_id=$1 WHERE id=$2",
    )
    .bind(session)
    .bind(thread)
    .execute(&f.owner)
    .await
    .unwrap();
    let mut run_spec = spec(model);
    for name in ["read_record", "grop_knowledge"] {
        run_spec["toolbox"].as_array_mut().unwrap().push(json!({
            "name": name, "location": "manager",
            "policy": {"read_only": true, "requires_approval": false, "max_calls": null},
            "config": null
        }));
    }
    sqlx::query("UPDATE agent_runs SET spec=$1,input_versions=$2 WHERE id=$3")
        .bind(&run_spec)
        .bind(json!({"knowledge_base_ids":[base]}))
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    let path = format!("/internal/agent-runtime/v1/runs/{run}/tool-calls");

    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &path,
        json!({
            "protocol_version":1,"attempt":1,"call_id":"read-record-1","name":"read_record",
            "arguments":{"record_id":record},"step_no":1
        }),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["success"], true, "{response}");
    assert!(response["content"].as_str().unwrap().contains("运行时记录"));

    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &path,
        json!({
            "protocol_version":1,"attempt":1,"call_id":"search-knowledge-1","name":"grop_knowledge",
            "arguments":{"knowledge_base_id":base,"query":"运行时知识"},"step_no":1
        }),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["success"], true, "{response}");
    let content = response["content"].as_str().unwrap();
    assert!(content.contains("运行时知识检索命中"), "{content}");

    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        &path,
        json!({
            "protocol_version":1,"attempt":1,"call_id":"read-repo-1","name":"read_repository_file",
            "arguments":{"repository_id":Uuid::new_v4(),"path":"README.md"},"step_no":1
        }),
    )
    .await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["success"], false);
    assert_eq!(response["error_code"], "tool_not_allowed");
}

#[tokio::test]
async fn runtime_standalone_workspace_uses_container_snapshot_and_commit() {
    let f = fixture().await;
    let workspace = Uuid::new_v4();
    let root = std::env::temp_dir().join(format!("nexora-standalone-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("hello.txt"), "hello before").unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(id,tenant_id,name,source_kind,root_path,source_label,created_by)
         VALUES($1,$2,'独立工作空间','managed',$3,'测试目录',$4)",
    )
    .bind(workspace)
    .bind(f.tenant)
    .bind(root.to_string_lossy().as_ref())
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES($1,$2,$3,'admin',$3)",
    )
    .bind(f.tenant)
    .bind(workspace)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let model = insert_mock_model(&f).await;
    let binding = insert_chat_binding(&f).await;
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,binding_id,binding_revision)
         VALUES($1,$2,$3,'独立工作空间会话',$4,$5,$6,$7)",
    )
    .bind(session)
    .bind(f.tenant)
    .bind(workspace)
    .bind(model)
    .bind(f.member)
    .bind(binding)
    .bind(1)
    .execute(&f.owner)
    .await
    .unwrap();

    // The public message entry point must freeze the standalone workspace as
    // an opaque run-local snapshot and put ALL file tools inside the container.
    let cookie = login_seed(&f.app).await;
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        Some(json!({"content":"修改工作空间","client_id":"standalone-runtime-1"})),
    )
    .await;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let sent: Value = serde_json::from_slice(&bytes).unwrap();
    let run = Uuid::parse_str(sent["run"]["id"].as_str().unwrap()).unwrap();
    let (thread, spec): (Uuid, Value) =
        sqlx::query_as("SELECT thread_id,spec FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(
        spec["environment"]["snapshot_id"],
        format!("agent-workspace:{workspace}")
    );
    assert_eq!(spec["environment"]["workspace_name"], "独立工作空间");
    let toolbox = spec["toolbox"].as_array().unwrap();
    for name in ["bash", "edit", "write", "read"] {
        let binding = toolbox
            .iter()
            .find(|binding| binding["name"] == name)
            .unwrap_or_else(|| panic!("missing toolbox binding {name}"));
        assert_eq!(binding["location"], "container", "{name}");
    }
    let manager_tools: Vec<&str> = toolbox
        .iter()
        .filter(|binding| binding["location"] == "manager")
        .filter_map(|binding| binding["name"].as_str())
        .collect();
    // Human-in-the-loop questions stay in the manager; every filesystem tool
    // must still be bound to the opaque container snapshot above.
    assert_eq!(manager_tools, ["ask_user", "get_answer"]);
    let mcp_servers = spec["mcp_servers"].as_array().unwrap();
    assert_eq!(mcp_servers.len(), 1);
    assert_eq!(mcp_servers[0]["name"], "nexora");
    assert_eq!(mcp_servers[0]["transport"]["kind"], "streamable_http");

    // Turn the queued run into a running attempt with a known token so the
    // container-facing commit endpoint can be exercised without Docker.
    let token = format!("standalone-token-{}", Uuid::new_v4());
    sqlx::query(
        "INSERT INTO agent_attempts(tenant_id,run_id,attempt_no,token_hash,ack_seq,state,
           lease_expires_at,heartbeat_at)
         VALUES($1,$2,1,$3,0,'running',now()+interval '10 minutes',now())",
    )
    .bind(f.tenant)
    .bind(run)
    .bind(sha256_hex(&token))
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query("UPDATE agent_runs SET status='running',attempt=1,started_at=now() WHERE id=$1")
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();

    let path = format!("/internal/agent-runtime/v1/runs/{run}/workspace/commit");
    let create_id = Uuid::new_v4();
    let create = json!({
        "protocol_version":1,"attempt":1,"commit_id":create_id,
        "changes":[{"path":"notes/new.txt","action":"upsert","base_version":null,
                    "content":"hello runtime","content_type":"text/plain"}]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, create.clone()).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], true, "{response}");
    assert_eq!(response["results"][0]["status"], "applied");
    assert_eq!(
        response["results"][0]["version"],
        sha256_hex("hello runtime")
    );
    assert_eq!(
        std::fs::read_to_string(root.join("notes/new.txt")).unwrap(),
        "hello runtime"
    );
    let changes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_workspace_changes WHERE run_id=$1 AND path='notes/new.txt' AND action='create'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(changes, 1);

    // Replaying the same commit_id returns the same receipt and never
    // duplicates the change record.
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, create).await;
    assert_eq!(status, 200);
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), response);
    let changes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_workspace_changes WHERE run_id=$1 AND path='notes/new.txt'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(changes, 1);

    // A stale base_version is a conflict and must not touch the host file.
    let stale = json!({
        "protocol_version":1,"attempt":1,"commit_id":Uuid::new_v4(),
        "changes":[{"path":"hello.txt","action":"upsert","base_version":"not-current",
                    "content":"wrong","content_type":"text/plain"}]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, stale).await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], false);
    assert_eq!(response["results"][0]["status"], "conflict");
    assert_eq!(
        std::fs::read_to_string(root.join("hello.txt")).unwrap(),
        "hello before"
    );

    // The current content sha is the CAS version for standalone workspaces.
    let update = json!({
        "protocol_version":1,"attempt":1,"commit_id":Uuid::new_v4(),
        "changes":[{"path":"hello.txt","action":"upsert","base_version":sha256_hex("hello before"),
                    "content":"hello after","content_type":"text/plain"}]
    });
    let (status, _, bytes) = call_internal(&f.app, Some(&token), &path, update).await;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(response["applied"], true, "{response}");
    assert_eq!(response["results"][0]["version"], sha256_hex("hello after"));
    assert_eq!(
        std::fs::read_to_string(root.join("hello.txt")).unwrap(),
        "hello after"
    );
    let events: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runtime_events WHERE thread_id=$1 AND type='workspace.changed'",
    )
    .bind(thread)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert!(events >= 2);
}

/// End-to-end: a standalone (managed) workspace is snapshotted into the
/// per-run container, the mock model calls the container-local `bash` tool,
/// and the host directory is never mounted. Requires Docker + the runtime
/// image and `NEXORA_AGENT_E2E=1`.
#[tokio::test]
#[ignore = "requires Docker and a local agent runtime image"]
async fn runtime_standalone_workspace_snapshot_runs_in_container() {
    if std::env::var("NEXORA_AGENT_E2E").as_deref() != Ok("1") {
        return;
    }
    let f = fixture().await;
    let workspace = Uuid::new_v4();
    let root =
        std::env::temp_dir().join(format!("nexora-standalone-e2e-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("hello.txt"), "hello from host").unwrap();
    sqlx::query(
        "INSERT INTO agent_workspaces(id,tenant_id,name,source_kind,root_path,source_label,created_by)
         VALUES($1,$2,'独立 e2e 工作空间','managed',$3,'e2e 目录',$4)",
    )
    .bind(workspace)
    .bind(f.tenant)
    .bind(root.to_string_lossy().as_ref())
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO agent_workspace_members(tenant_id,workspace_id,membership_id,role,created_by)
         VALUES($1,$2,$3,'admin',$3)",
    )
    .bind(f.tenant)
    .bind(workspace)
    .bind(f.member)
    .execute(&f.owner)
    .await
    .unwrap();
    let model = insert_mock_model(&f).await;
    let binding = insert_chat_binding(&f).await;
    let session = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO agent_workspace_sessions(id,tenant_id,workspace_id,title,model_id,created_by,binding_id,binding_revision)
         VALUES($1,$2,$3,'独立容器会话',$4,$5,$6,$7)",
    )
    .bind(session)
    .bind(f.tenant)
    .bind(workspace)
    .bind(model)
    .bind(f.member)
    .bind(binding)
    .bind(1)
    .execute(&f.owner)
    .await
    .unwrap();

    let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let served = f.app.clone();
    tokio::spawn(async move {
        axum::serve(listener, served).await.unwrap();
    });
    let workspace_root = std::env::temp_dir().join(format!(
        "nexora-standalone-e2e-ws-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&workspace_root).unwrap();
    let git_root = std::env::temp_dir().join(format!(
        "nexora-standalone-e2e-git-{}",
        Uuid::new_v4().simple()
    ));
    std::fs::create_dir_all(&git_root).unwrap();
    let image = std::env::var("NEXORA_AGENT_E2E_IMAGE")
        .unwrap_or_else(|_| "nexora-agent-runtime:local".into());
    unsafe {
        std::env::set_var("NEXORA_AGENT_IMAGE", &image);
        std::env::set_var(
            "NEXORA_AGENT_MANAGER_URL",
            format!("http://host.docker.internal:{port}"),
        );
        std::env::set_var("NEXORA_AGENT_WORKSPACE_ROOT", &workspace_root);
        std::env::set_var("NEXORA_DOCKER_BIN", "docker");
    }

    let cookie = login_seed(&f.app).await;
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        Some(json!({"content":"列出当前工作空间文件","client_id":"standalone-e2e-1"})),
    )
    .await;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let sent: Value = serde_json::from_slice(&bytes).unwrap();
    let run = Uuid::parse_str(sent["run"]["id"].as_str().unwrap()).unwrap();
    let thread: Uuid = sqlx::query_scalar("SELECT thread_id FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();

    let pool = f.owner.clone();
    let mut state = String::new();
    for attempt in 0..60 {
        nexora::worker::tick_tenant_with_git_root(&pool, f.tenant, &git_root)
            .await
            .unwrap();
        state = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
        if state == "completed" || state == "failed" || state == "cancelled" {
            break;
        }
        if attempt > 2 && state == "running" {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
    }
    let error: Option<String> = sqlx::query_scalar(
        "SELECT error_code || ': ' || COALESCE(error_message,'') FROM agent_runs WHERE id=$1",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .ok()
    .flatten();
    assert_eq!(state, "completed", "run did not complete; error={error:?}");
    let tool_content: Option<String> = sqlx::query_scalar(
        "SELECT content FROM agent_runtime_messages WHERE thread_id=$1 AND role='tool' ORDER BY seq LIMIT 1",
    )
    .bind(thread)
    .fetch_optional(&f.owner)
    .await
    .unwrap();
    assert!(
        tool_content
            .as_deref()
            .is_some_and(|text| text.contains("hello.txt")),
        "container bash did not see the standalone snapshot: {tool_content:?}"
    );
    let (task_state, task_exit_code, task_output): (String, Option<i32>, String) =
        sqlx::query_as("SELECT state,exit_code,output FROM agent_runtime_tasks WHERE run_id=$1")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(task_state, "succeeded");
    assert_eq!(task_exit_code, Some(0));
    assert!(
        task_output.contains("hello.txt"),
        "task events did not persist the bash output: {task_output:?}"
    );
    // The authoritative host directory was snapshotted, never bind-mounted.
    assert_eq!(
        std::fs::read_to_string(root.join("hello.txt")).unwrap(),
        "hello from host"
    );
    let leftover: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_attempts WHERE run_id=$1 AND container_id IS NOT NULL",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(leftover, 1);

    let container_id: String = sqlx::query_scalar(
        "SELECT container_id FROM agent_attempts WHERE run_id=$1 AND container_id IS NOT NULL",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    let (pool_state, expires_live): (String, bool) = sqlx::query_as(
        "SELECT state,idle_expires_at > now() FROM agent_runtime_warm_containers WHERE container_id=$1",
    )
    .bind(&container_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(pool_state, "idle");
    assert!(expires_live);
    let running = std::process::Command::new("docker")
        .args(["inspect", "--format", "{{.State.Running}}", &container_id])
        .output()
        .unwrap();
    assert!(
        running.status.success() && String::from_utf8_lossy(&running.stdout).trim() == "true",
        "finished warm container must still be running"
    );

    // Plant a stale file inside the slot; the next materialisation must clear it.
    let workspace_path: String = sqlx::query_scalar(
        "SELECT workspace_path FROM agent_runtime_warm_containers WHERE container_id=$1",
    )
    .bind(&container_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    let stale = std::path::PathBuf::from(&workspace_path).join("stale-from-previous-run.txt");
    std::fs::write(&stale, "stale").unwrap();

    // A second run must reuse the same warm container instead of creating one.
    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/messages"),
        Some(json!({"content":"再次列出当前工作空间文件","client_id":"standalone-e2e-2"})),
    )
    .await;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&bytes));
    let sent: Value = serde_json::from_slice(&bytes).unwrap();
    let run2 = Uuid::parse_str(sent["run"]["id"].as_str().unwrap()).unwrap();
    let mut state2 = String::new();
    for attempt in 0..80 {
        nexora::worker::tick_tenant_with_git_root(&pool, f.tenant, &git_root)
            .await
            .unwrap();
        state2 = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
            .bind(run2)
            .fetch_one(&f.owner)
            .await
            .unwrap();
        if state2 == "completed" || state2 == "failed" || state2 == "cancelled" {
            break;
        }
        if attempt > 2 && state2 == "running" {
            tokio::time::sleep(std::time::Duration::from_millis(800)).await;
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        }
    }
    assert_eq!(state2, "completed", "second run did not complete");
    let container2: String = sqlx::query_scalar(
        "SELECT container_id FROM agent_attempts WHERE run_id=$1 AND container_id IS NOT NULL",
    )
    .bind(run2)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(
        container2, container_id,
        "second run must reuse the warm container"
    );
    assert!(!stale.exists(), "warm slot must be reset before reuse");
    let uses: i64 = sqlx::query_scalar("SELECT count(*) FROM agent_attempts WHERE container_id=$1")
        .bind(&container_id)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(uses, 2, "one warm container should serve both runs");

    // Expire the idle lease and let the worker sweep it.
    sqlx::query(
        "UPDATE agent_runtime_warm_containers SET idle_expires_at=now()-interval '1 second' WHERE container_id=$1",
    )
    .bind(&container_id)
    .execute(&f.owner)
    .await
    .unwrap();
    nexora::worker::tick_tenant_with_git_root(&pool, f.tenant, &git_root)
        .await
        .unwrap();
    let warm_left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runtime_warm_containers WHERE container_id=$1",
    )
    .bind(&container_id)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(warm_left, 0);
    let removed = std::process::Command::new("docker")
        .args(["inspect", &container_id])
        .output()
        .unwrap();
    assert!(
        !removed.status.success(),
        "expired warm container must be removed"
    );

    // The per-tenant cache cap keeps only the most recently used idle rows.
    for _ in 0..6 {
        let fake = format!("fake-warm-{}", Uuid::new_v4());
        sqlx::query(
            "INSERT INTO agent_runtime_warm_containers(tenant_id,container_id,container_name,slot,
               workspace_path,state,image_digest,created_at,assigned_at,last_used_at,reusable_at,idle_expires_at)
             VALUES($1,$2,$3,$4,$5,'idle','fake',now(),now(),now(),now(),now()+interval '10 minutes')",
        )
        .bind(f.tenant)
        .bind(&fake)
        .bind(&fake)
        .bind(&fake)
        .bind(format!("/tmp/{fake}"))
        .execute(&f.owner)
        .await
        .unwrap();
    }
    nexora::worker::tick_tenant_with_git_root(&pool, f.tenant, &git_root)
        .await
        .unwrap();
    let remaining: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runtime_warm_containers WHERE tenant_id=$1 AND state='idle'",
    )
    .bind(f.tenant)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(
        remaining, 4,
        "warm cache cap must keep only the newest four"
    );
    sqlx::query(
        "DELETE FROM agent_runtime_warm_containers WHERE tenant_id=$1 AND container_id LIKE 'fake-warm-%'",
    )
    .bind(f.tenant)
    .execute(&f.owner)
    .await
    .unwrap();
}

/// Process env guard for tests that exercise the scheduler with a stub
/// Docker binary. Tests using it must run with `--test-threads=1`.
struct TestEnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl TestEnvGuard {
    fn set(values: &[(&'static str, std::ffi::OsString)]) -> Self {
        let mut saved = Vec::new();
        for (key, value) in values {
            saved.push((*key, std::env::var_os(key)));
            // SAFETY: DB-backed runtime tests run with --test-threads=1.
            unsafe { std::env::set_var(key, value) };
        }
        Self { saved }
    }
}

impl Drop for TestEnvGuard {
    fn drop(&mut self) {
        for (key, value) in &self.saved {
            // SAFETY: DB-backed runtime tests run with --test-threads=1.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

#[tokio::test]
async fn runtime_scheduler_materializes_one_queued_input_and_pauses_on_interruption() {
    use std::os::unix::fs::PermissionsExt;

    let f = fixture().await;
    let (workspace, session) = insert_input_workspace_session(&f).await;
    let cookie = login_seed(&f.app).await;
    let initial = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "调度初始任务",
        "schedule-initial",
        "auto",
    )
    .await;
    let initial_run = Uuid::parse_str(initial["run"]["id"].as_str().unwrap()).unwrap();
    let second = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "调度输入二",
        "schedule-second",
        "queue",
    )
    .await;
    let third = send_input_message(
        &f.app,
        &cookie,
        workspace,
        session,
        "调度输入三",
        "schedule-third",
        "queue",
    )
    .await;
    let run2 = Uuid::parse_str(second["run"]["id"].as_str().unwrap()).unwrap();
    let run3 = Uuid::parse_str(third["run"]["id"].as_str().unwrap()).unwrap();
    let input2 = Uuid::parse_str(second["input"]["id"].as_str().unwrap()).unwrap();
    let input3 = Uuid::parse_str(third["input"]["id"].as_str().unwrap()).unwrap();
    let thread: Uuid = sqlx::query_scalar("SELECT thread_id FROM agent_runs WHERE id=$1")
        .bind(run2)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE agent_runs SET status='cancelled',finished_at=now()
         WHERE tenant_id=$1 AND status IN ('queued','starting','running') AND id<>$2 AND id<>$3",
    )
    .bind(f.tenant)
    .bind(run2)
    .bind(run3)
    .execute(&f.owner)
    .await
    .unwrap();
    assert_ne!(initial_run, run2);
    sqlx::query("DELETE FROM agent_runtime_warm_containers WHERE tenant_id=$1")
        .bind(f.tenant)
        .execute(&f.owner)
        .await
        .unwrap();

    let scratch = std::env::temp_dir().join(format!("nexora-input-schedule-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&scratch).unwrap();
    let fake_docker = scratch.join("docker");
    std::fs::write(
        &fake_docker,
        "#!/bin/sh\ncase \"$1\" in\n  run) printf 'fake-input-scheduler-container\\n' ;;\n  inspect) printf 'true\\n' ;;\nesac\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let workspace_root = scratch.join("workspaces");
    let log_root = scratch.join("runtime-logs");
    let git_root = scratch.join("git");
    std::fs::create_dir_all(&workspace_root).unwrap();
    std::fs::create_dir_all(&log_root).unwrap();
    std::fs::create_dir_all(&git_root).unwrap();
    let _env = TestEnvGuard::set(&[
        ("NEXORA_DOCKER_BIN", fake_docker.into_os_string()),
        (
            "NEXORA_AGENT_WORKSPACE_ROOT",
            workspace_root.into_os_string(),
        ),
        ("NEXORA_AGENT_LOG_ROOT", log_root.into_os_string()),
    ]);

    sqlx::query("UPDATE agent_threads SET input_queue_paused=true WHERE id=$1")
        .bind(thread)
        .execute(&f.owner)
        .await
        .unwrap();
    nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
        .await
        .unwrap();
    let paused_states: Vec<String> =
        sqlx::query_scalar("SELECT status FROM agent_runs WHERE id IN ($1,$2) ORDER BY created_at")
            .bind(run2)
            .bind(run3)
            .fetch_all(&f.owner)
            .await
            .unwrap();
    assert_eq!(paused_states, vec!["queued", "queued"]);

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspaces/{workspace}/sessions/{session}/input-queue/resume"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let (left, right) = tokio::join!(
        nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root),
        nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
    );
    left.unwrap();
    right.unwrap();
    let states: Vec<String> =
        sqlx::query_scalar("SELECT status FROM agent_runs WHERE id IN ($1,$2) ORDER BY created_at")
            .bind(run2)
            .bind(run3)
            .fetch_all(&f.owner)
            .await
            .unwrap();
    assert_eq!(states, vec!["running", "queued"]);
    let executing: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runs WHERE thread_id=$1 AND status IN ('starting','running')",
    )
    .bind(thread)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(executing, 1, "concurrent schedulers cannot start two runs");
    let delivered: (String, Option<Uuid>) =
        sqlx::query_as("SELECT status,message_id FROM agent_runtime_inputs WHERE id=$1")
            .bind(input2)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(delivered.0, "delivered");
    assert!(delivered.1.is_some());
    let trigger: Option<Uuid> =
        sqlx::query_scalar("SELECT trigger_message_id FROM agent_runs WHERE id=$1")
            .bind(run2)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(trigger, delivered.1);
    let third_delivery: (String, Option<Uuid>) =
        sqlx::query_as("SELECT status,message_id FROM agent_runtime_inputs WHERE id=$1")
            .bind(input3)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert_eq!(third_delivery, ("queued".into(), None));
    let future_message: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM agent_runtime_messages WHERE thread_id=$1 AND content='调度输入三'",
    )
    .bind(thread)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(future_message, 0);

    sqlx::query(
        "UPDATE agent_attempts SET lease_expires_at=now()-interval '1 minute'
         WHERE run_id=$1 AND attempt_no=1",
    )
    .bind(run2)
    .execute(&f.owner)
    .await
    .unwrap();
    nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
        .await
        .unwrap();
    let interrupted: (String, bool) = sqlx::query_as(
        "SELECT r.status,t.input_queue_paused FROM agent_runs r
         JOIN agent_threads t ON t.id=r.thread_id WHERE r.id=$1",
    )
    .bind(run2)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(interrupted.0, "interrupted");
    assert!(interrupted.1);
    let third_status: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(run3)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(third_status, "queued", "interruption pauses later inputs");

    let (status, bytes) = call_public(
        &f.app,
        Some(&cookie),
        "POST",
        &format!("agent-workspace-runs/{run2}/resume"),
        None,
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
        .await
        .unwrap();
    let resumed: (String, i32, bool) = sqlx::query_as(
        "SELECT r.status,r.attempt,t.input_queue_paused FROM agent_runs r
         JOIN agent_threads t ON t.id=r.thread_id WHERE r.id=$1",
    )
    .bind(run2)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(resumed.0, "running");
    assert_eq!(resumed.1, 2);
    assert!(!resumed.2);
    let _ = std::fs::remove_dir_all(&scratch);
}

/// The manager starts the container with a run-scoped MCP token and the
/// RunSpec points the runtime at the manager's own /mcp server. This test
/// uses a stub Docker binary so it runs without a daemon: the stub records
/// the `docker exec -e ...` arguments (including NEXORA_MCP_TOKEN) and lets
/// the scheduler take the attempt to `running`.
#[tokio::test]
async fn runtime_manager_injects_run_scoped_mcp_token_when_starting_container() {
    use std::os::unix::fs::PermissionsExt;

    let f = fixture().await;
    let model = insert_mock_model(&f).await;
    let (run, _thread) = insert_queued_run(&f, model).await;

    let mut run_spec = spec(model);
    run_spec["mcp_servers"] = json!([{
        "name": "nexora",
        "transport": {
            "kind": "streamable_http",
            "url": "http://host.docker.internal:3000/mcp",
            "bearer_token_env_var": "NEXORA_MCP_TOKEN",
            "http_headers": {},
            "env_http_headers": {}
        },
        "enabled": true,
        "required": false,
        "startup_timeout_ms": null,
        "tool_timeout_ms": null,
        "enabled_tools": ["read_record", "grop_knowledge"],
        "disabled_tools": []
    }]);
    sqlx::query("UPDATE agent_runs SET spec=$1 WHERE id=$2")
        .bind(&run_spec)
        .bind(run)
        .execute(&f.owner)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE agent_runs SET status='cancelled',finished_at=now()
         WHERE tenant_id=$1 AND status IN ('queued','starting','running') AND id<>$2",
    )
    .bind(f.tenant)
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    sqlx::query("DELETE FROM agent_runtime_warm_containers WHERE tenant_id=$1")
        .bind(f.tenant)
        .execute(&f.owner)
        .await
        .unwrap();

    let scratch =
        std::env::temp_dir().join(format!("nexora-runtime-mcp-{}", Uuid::new_v4().simple()));
    std::fs::create_dir_all(&scratch).unwrap();
    let docker_log = scratch.join("docker.log");
    let fake_docker = scratch.join("docker");
    std::fs::write(
        &fake_docker,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$NEXORA_FAKE_DOCKER_LOG\"\ncase \"$1\" in\n  run) printf 'fake-runtime-mcp-container\\n' ;;\n  inspect) printf 'true\\n' ;;\nesac\nexit 0\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake_docker, std::fs::Permissions::from_mode(0o755)).unwrap();
    let workspace_root = scratch.join("workspaces");
    std::fs::create_dir_all(&workspace_root).unwrap();
    let log_root = scratch.join("runtime-logs");
    std::fs::create_dir_all(&log_root).unwrap();
    let git_root = scratch.join("git");
    std::fs::create_dir_all(&git_root).unwrap();

    let _env = TestEnvGuard::set(&[
        ("NEXORA_DOCKER_BIN", fake_docker.into_os_string()),
        (
            "NEXORA_AGENT_WORKSPACE_ROOT",
            workspace_root.into_os_string(),
        ),
        ("NEXORA_AGENT_LOG_ROOT", log_root.clone().into_os_string()),
        (
            "NEXORA_FAKE_DOCKER_LOG",
            docker_log.clone().into_os_string(),
        ),
    ]);

    nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
        .await
        .unwrap();

    let state: String = sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
        .bind(run)
        .fetch_one(&f.owner)
        .await
        .unwrap();
    assert_eq!(state, "running");

    let (kind, attempt_no, allowed_tools, expires_at, revoked_at, hash): (
        String,
        i32,
        Vec<String>,
        Option<chrono::DateTime<chrono::Utc>>,
        Option<chrono::DateTime<chrono::Utc>>,
        Vec<u8>,
    ) = sqlx::query_as(
        "SELECT kind,attempt_no,allowed_tools,expires_at,revoked_at,token_hash
         FROM mcp_tokens WHERE run_id=$1 AND kind='runtime'",
    )
    .bind(run)
    .fetch_one(&f.owner)
    .await
    .unwrap();
    assert_eq!(kind, "runtime");
    assert_eq!(attempt_no, 1);
    assert!(expires_at.is_some());
    assert!(revoked_at.is_none());
    assert_eq!(allowed_tools.len(), 2);
    for expected in ["read_record", "grop_knowledge"] {
        assert!(allowed_tools.contains(&expected.to_string()));
    }

    let log_text = std::fs::read_to_string(&docker_log).unwrap();
    let tenant_log_path = log_root.join(f.tenant.to_string());
    assert!(tenant_log_path.is_dir());
    assert!(log_text.contains(&format!(
        "{}:/var/log/nexora-agent-runtime:rw",
        tenant_log_path.display()
    )));
    assert!(log_text.contains("NEXORA_LOG_DIR=/var/log/nexora-agent-runtime"));
    let token = log_text
        .split_whitespace()
        .find_map(|part| part.strip_prefix("NEXORA_MCP_TOKEN="))
        .expect("docker exec receives the scoped MCP token")
        .to_owned();
    assert!(token.starts_with("nxmcp_"));
    assert_eq!(hash, Sha256::digest(token.as_bytes()).to_vec());

    // The injected credential works against the manager's public MCP endpoint.
    let (status, _, bytes) = call_internal(
        &f.app,
        Some(&token),
        "/mcp",
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}),
    )
    .await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let list: Value = serde_json::from_slice(&bytes).unwrap();
    let names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for expected in ["read_record", "grop_knowledge"] {
        assert!(names.contains(&expected), "missing {expected}");
    }
    assert!(!names.contains(&"read_repository_file"));
    let cookie = login_seed(&f.app).await;
    let (status, bytes) = call_public(&f.app, Some(&cookie), "GET", "mcp-tokens", None).await;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let listed: Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        listed.as_array().unwrap().iter().all(|token| !token["name"]
            .as_str()
            .unwrap_or_default()
            .starts_with("agent-runtime:")),
        "runtime-issued MCP tokens must stay out of the user token list"
    );

    // Reaping an expired attempt revokes its runtime MCP token immediately.
    sqlx::query(
        "UPDATE agent_attempts SET lease_expires_at=now()-interval '1 minute'
         WHERE run_id=$1 AND attempt_no=1",
    )
    .bind(run)
    .execute(&f.owner)
    .await
    .unwrap();
    nexora::worker::tick_tenant_with_git_root(&f.pool, f.tenant, &git_root)
        .await
        .unwrap();
    let revoked: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT revoked_at FROM mcp_tokens WHERE run_id=$1 AND kind='runtime'")
            .bind(run)
            .fetch_one(&f.owner)
            .await
            .unwrap();
    assert!(
        revoked.is_some(),
        "runtime MCP token must be revoked when the attempt is reaped"
    );
    let _ = std::fs::remove_dir_all(&scratch);
}
