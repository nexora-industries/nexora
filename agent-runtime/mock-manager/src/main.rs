//! Contract mock manager for agent-runtime protocol v1.
//!
//! This is a development aid, not production code. It keeps a single run in
//! memory, implements the manager side of the internal HTTP protocol and
//! serves scripted model streams so the standalone agent can be exercised
//! end-to-end without PostgreSQL, Docker or a provider API key.

mod state;

use axum::{
    Json, Router,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::Utc;
use nexora_agent_protocol::*;
use serde_json::json;
use state::{MockState, Script, default_state, err};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

struct AppState {
    inner: Mutex<MockState>,
}

struct ApiError(StatusCode, ProtocolError);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorResponse {
            protocol_version: PROTOCOL_VERSION,
            error: self.1,
            request_id: None,
        };
        (self.0, Json(body)).into_response()
    }
}

fn api_err(status: StatusCode, code: &str, message: &str) -> ApiError {
    ApiError(status, err(code, message))
}

fn authorize(app: &AppState, headers: &HeaderMap, run_id: Uuid) -> Result<(), ApiError> {
    let expected = app.inner.lock().unwrap().token.clone();
    let got = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if got.is_empty() || got != expected {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "missing or invalid run token",
        ));
    }
    if run_id != app.inner.lock().unwrap().run_id {
        return Err(api_err(
            StatusCode::NOT_FOUND,
            "run_not_found",
            "unknown run",
        ));
    }
    Ok(())
}

fn check_version(version: u32) -> Result<(), ApiError> {
    if check_protocol_version(version) {
        Ok(())
    } else {
        Err(api_err(
            StatusCode::PRECONDITION_FAILED,
            "unsupported_protocol_version",
            "only protocol version 1 is supported",
        ))
    }
}

fn check_attempt(expected: u32, got: u32) -> Result<(), ApiError> {
    if expected == got {
        Ok(())
    } else {
        Err(api_err(
            StatusCode::CONFLICT,
            "attempt_stale",
            "this token belongs to another attempt",
        ))
    }
}

async fn health(State(app): State<Arc<AppState>>) -> impl IntoResponse {
    let s = app.inner.lock().unwrap();
    Json(json!({
        "ok": true,
        "run_id": s.run_id,
        "thread_id": s.thread_id,
        "attempt": s.attempt,
        "state": s.state,
    }))
}

async fn bootstrap(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<BootstrapRequest>,
) -> Result<Json<BootstrapResponse>, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    Ok(Json(s.bootstrap()))
}

async fn events(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<EventBatchRequest>,
) -> Result<Json<EventBatchResponse>, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let mut s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    let assignments = s
        .append_events(&request.events)
        .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    let response = EventBatchResponse {
        protocol_version: PROTOCOL_VERSION,
        ack_seq: s.ack_seq,
        thread_event_seq: s.event_seq,
        assignments,
        control: s.control(),
    };
    Ok(Json(response))
}

async fn heartbeat(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<HeartbeatRequest>,
) -> Result<Json<HeartbeatResponse>, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    Ok(Json(HeartbeatResponse {
        protocol_version: PROTOCOL_VERSION,
        server_time: Utc::now(),
        control: s.control(),
    }))
}

async fn accept_inputs(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<AcceptInputsRequest>,
) -> Result<Json<AcceptInputsResponse>, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let mut s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    Ok(Json(AcceptInputsResponse {
        protocol_version: PROTOCOL_VERSION,
        messages: s.accept_inputs(&request.input_ids),
    }))
}

async fn model_calls(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<ModelRequest>,
) -> Result<Response, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let mut s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    let body = s
        .model_stream(&request)
        .map_err(|e| ApiError(StatusCode::CONFLICT, e))?;
    Ok(Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream; charset=utf-8")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from(body))
        .unwrap())
}

async fn tool_calls(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<ToolCallRequest>,
) -> Result<Json<ToolCallResponse>, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let mut s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    let response = s
        .tool_call(&request)
        .map_err(|e| ApiError(StatusCode::FORBIDDEN, e))?;
    Ok(Json(response))
}

async fn workspace_commit(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<WorkspaceCommitRequest>,
) -> Result<Json<WorkspaceCommitResponse>, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let mut s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    let response = s
        .commit(&request)
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e))?;
    Ok(Json(response))
}

async fn finish(
    State(app): State<Arc<AppState>>,
    Path(run_id): Path<Uuid>,
    headers: HeaderMap,
    Json(request): Json<FinishRequest>,
) -> Result<Json<FinishResponse>, ApiError> {
    authorize(&app, &headers, run_id)?;
    check_version(request.protocol_version)?;
    let mut s = app.inner.lock().unwrap();
    check_attempt(s.attempt, request.attempt)?;
    let response = s.finish(request);
    Ok(Json(response))
}

/// Development-only snapshot for tests and debugging. Not part of the
/// protocol contract and not something a real manager needs.
async fn debug_state(
    State(app): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let expected = app.inner.lock().unwrap().token.clone();
    let got = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if got != expected {
        return Err(api_err(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "missing or invalid run token",
        ));
    }
    let s = app.inner.lock().unwrap();
    Ok(Json(json!({
        "state": s.state,
        "ack_seq": s.ack_seq,
        "event_seq": s.event_seq,
        "message_seq": s.message_seq,
        "messages": s.messages,
        "events": s.events,
        "files": s.files,
        "finish": s.finish,
        "steps": s.steps,
    })))
}

fn router(app: Arc<AppState>) -> Router {
    let base = format!("{INTERNAL_PATH_PREFIX}/{{run_id}}");
    Router::new()
        .route("/health", get(health))
        .route("/debug/state", get(debug_state))
        .route(&format!("{base}/bootstrap"), post(bootstrap))
        .route(&format!("{base}/events"), post(events))
        .route(&format!("{base}/heartbeat"), post(heartbeat))
        .route(&format!("{base}/accept-inputs"), post(accept_inputs))
        .route(&format!("{base}/model-calls"), post(model_calls))
        .route(&format!("{base}/tool-calls"), post(tool_calls))
        .route(&format!("{base}/workspace/commit"), post(workspace_commit))
        .route(&format!("{base}/finish"), post(finish))
        .with_state(app)
}

fn parse_script(value: &str) -> Script {
    match value {
        "patch" => Script::Patch,
        "text" => Script::Text,
        _ => Script::List,
    }
}

#[tokio::main]
async fn main() {
    let mut port: u16 = std::env::var("NEXORA_MOCK_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4100);
    let mut token =
        std::env::var("NEXORA_MOCK_TOKEN").unwrap_or_else(|_| state::MOCK_TOKEN.to_string());
    let mut script =
        parse_script(&std::env::var("NEXORA_MOCK_SCRIPT").unwrap_or_else(|_| "list".into()));
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--port" => {
                port = args
                    .next()
                    .and_then(|v| v.parse().ok())
                    .expect("--port needs a number")
            }
            "--token" => token = args.next().expect("--token needs a value"),
            "--script" => {
                script = parse_script(&args.next().expect("--script needs list|patch|text"))
            }
            "--help" => {
                println!(
                    "nexora-agent-mock-manager [--port 4100] [--token TOKEN] [--script list|patch|text]"
                );
                return;
            }
            other => panic!("unknown argument: {other}"),
        }
    }
    let mut s = default_state(script);
    s.token = token.clone();
    let run_id = s.run_id;
    let app = Arc::new(AppState {
        inner: Mutex::new(s),
    });
    let listen = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&listen)
        .await
        .expect("bind mock manager");
    println!(
        "{}",
        json!({
            "manager_url": format!("http://{listen}"),
            "run_id": run_id,
            "attempt": 1,
            "token": token,
            "script": format!("{script:?}").to_lowercase(),
            "protocol_version": PROTOCOL_VERSION,
        })
    );
    axum::serve(listener, router(app))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .expect("mock manager server");
}
