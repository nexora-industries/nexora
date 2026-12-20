//! HTTP client for the manager-side agent runtime protocol v1.
//!
//! This crate deliberately has no database, sqlx, business-module or Docker
//! dependency: the container is a protocol client only.

use std::time::Duration;

use nexora_agent_protocol::*;
use reqwest::StatusCode;
use uuid::Uuid;

#[derive(Debug, Clone)]
pub enum ClientError {
    Transport(String),
    Api { code: String, message: String },
    Protocol(String),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::Transport(s) => write!(f, "manager transport error: {s}"),
            ClientError::Api { code, message } => write!(f, "manager error {code}: {message}"),
            ClientError::Protocol(s) => write!(f, "protocol error: {s}"),
        }
    }
}

impl std::error::Error for ClientError {}

type CResult<T> = std::result::Result<T, ClientError>;

pub struct Client {
    http: reqwest::Client,
    base: String,
    token: String,
    run_id: Uuid,
    attempt: u32,
    next_client_seq: u64,
}

impl Client {
    pub fn new(manager_url: &str, run_id: Uuid, attempt: u32, token: &str) -> CResult<Self> {
        let base = format!(
            "{}/internal/agent-runtime/v1/runs/{}",
            manager_url.trim_end_matches('/'),
            run_id
        );
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        Ok(Self {
            http,
            base,
            token: token.to_owned(),
            run_id,
            attempt,
            next_client_seq: 1,
        })
    }

    pub fn run_id(&self) -> Uuid {
        self.run_id
    }

    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    fn request(&self, path: &str) -> reqwest::RequestBuilder {
        self.http
            .post(format!("{}{}", self.base, path))
            .bearer_auth(&self.token)
            .header("x-nexora-protocol", PROTOCOL_VERSION.to_string())
    }

    async fn get_json<T: serde::de::DeserializeOwned>(&self, path: &str) -> CResult<T> {
        let response = self
            .http
            .get(format!("{}{}", self.base, path))
            .bearer_auth(&self.token)
            .header("x-nexora-protocol", PROTOCOL_VERSION.to_string())
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        if status.is_success() {
            serde_json::from_str(&text).map_err(|e| {
                ClientError::Protocol(format!("cannot decode response for {path}: {e}"))
            })
        } else {
            Err(api_error(status, &text))
        }
    }

    async fn json_response<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        body: &impl serde::Serialize,
        timeout: Duration,
    ) -> CResult<T> {
        let response = self
            .request(path)
            .json(body)
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        if status.is_success() {
            serde_json::from_str(&text).map_err(|e| {
                ClientError::Protocol(format!("cannot decode response for {path}: {e}"))
            })
        } else {
            Err(api_error(status, &text))
        }
    }

    pub async fn bootstrap(&self) -> CResult<BootstrapResponse> {
        let mut last = None;
        for attempt in 0..8 {
            match self
                .json_response::<BootstrapResponse>(
                    "/bootstrap",
                    &BootstrapRequest {
                        protocol_version: PROTOCOL_VERSION,
                        attempt: self.attempt,
                    },
                    Duration::from_secs(30),
                )
                .await
            {
                Ok(response) => {
                    if !check_protocol_version(response.protocol_version) {
                        return Err(ClientError::Protocol(
                            "manager returned a different protocol version".into(),
                        ));
                    }
                    return Ok(response);
                }
                Err(ClientError::Transport(_)) if attempt < 7 => {
                    last = Some(attempt);
                    tokio::time::sleep(Duration::from_millis(100 * (1 << attempt))).await;
                }
                Err(error) => return Err(error),
            }
        }
        let _ = last;
        Err(ClientError::Transport("bootstrap retries exhausted".into()))
    }

    /// Upload a batch. The caller provides event bodies only; this method
    /// owns the contiguous attempt-local client_seq values and retries the
    /// exact same batch until it is acked or an error is fatal.
    pub async fn send_events(&mut self, events: Vec<RuntimeEvent>) -> CResult<EventBatchResponse> {
        if events.is_empty() {
            return Err(ClientError::Protocol("empty event batch".into()));
        }
        let start = self.next_client_seq;
        let body_events: Vec<AgentEvent> = events
            .into_iter()
            .enumerate()
            .map(|(index, event)| AgentEvent {
                client_seq: start + index as u64,
                event,
            })
            .collect();
        let last = start + body_events.len() as u64 - 1;
        let body = EventBatchRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: self.attempt,
            events: body_events,
        };
        let mut tries = 0u32;
        loop {
            match self
                .request("/events")
                .json(&body)
                .timeout(Duration::from_secs(30))
                .send()
                .await
            {
                Ok(response) => {
                    let status = response.status();
                    let text = response.text().await.unwrap_or_default();
                    if status.is_success() {
                        let parsed: EventBatchResponse =
                            serde_json::from_str(&text).map_err(|e| {
                                ClientError::Protocol(format!("events ack decode: {e}"))
                            })?;
                        if parsed.ack_seq < last {
                            return Err(ClientError::Protocol(format!(
                                "events ack {} is behind sent {}",
                                parsed.ack_seq, last
                            )));
                        }
                        if parsed.ack_seq > last {
                            return Err(ClientError::Protocol(format!(
                                "events ack {} is ahead of sent {}",
                                parsed.ack_seq, last
                            )));
                        }
                        self.next_client_seq = parsed.ack_seq + 1;
                        return Ok(parsed);
                    }
                    let error = api_error(status, &text);
                    if !status.is_server_error() && status != StatusCode::TOO_MANY_REQUESTS {
                        return Err(error);
                    }
                    if tries >= 3 {
                        return Err(error);
                    }
                }
                Err(error) => {
                    if tries >= 3 {
                        return Err(ClientError::Transport(error.to_string()));
                    }
                }
            }
            tries += 1;
            tokio::time::sleep(Duration::from_millis(150 * (1u64 << tries))).await;
        }
    }

    pub async fn heartbeat(&self) -> CResult<HeartbeatResponse> {
        self.json_response(
            "/heartbeat",
            &HeartbeatRequest {
                protocol_version: PROTOCOL_VERSION,
                attempt: self.attempt,
            },
            Duration::from_secs(15),
        )
        .await
    }

    pub async fn accept_inputs(&self, input_ids: Vec<Uuid>) -> CResult<AcceptInputsResponse> {
        let body = AcceptInputsRequest {
            protocol_version: PROTOCOL_VERSION,
            attempt: self.attempt,
            input_ids,
        };
        let mut tries = 0u32;
        loop {
            match self
                .json_response::<AcceptInputsResponse>(
                    "/accept-inputs",
                    &body,
                    Duration::from_secs(15),
                )
                .await
            {
                Ok(response) => return Ok(response),
                Err(ClientError::Transport(_)) if tries < 3 => {
                    tries += 1;
                    tokio::time::sleep(Duration::from_millis(100 * (1 << tries))).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    pub async fn model_stream(&self, request: &ModelRequest) -> CResult<reqwest::Response> {
        let response = self
            .request("/model-calls")
            .header("accept", "text/event-stream")
            .json(request)
            .send()
            .await
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        let status = response.status();
        if !status.is_success() {
            let text = response.text().await.unwrap_or_default();
            return Err(api_error(status, &text));
        }
        Ok(response)
    }

    pub async fn tool_call(&self, request: &ToolCallRequest) -> CResult<ToolCallResponse> {
        self.json_response("/tool-calls", request, Duration::from_secs(60))
            .await
    }

    pub async fn question(&self, question_id: Uuid) -> CResult<serde_json::Value> {
        self.get_json(&format!("/questions/{question_id}")).await
    }

    pub async fn commit(
        &self,
        request: &WorkspaceCommitRequest,
    ) -> CResult<WorkspaceCommitResponse> {
        self.json_response("/workspace/commit", request, Duration::from_secs(60))
            .await
    }

    pub async fn finish(&self, request: &FinishRequest) -> CResult<FinishResponse> {
        self.json_response("/finish", request, Duration::from_secs(30))
            .await
    }
}

fn api_error(status: StatusCode, text: &str) -> ClientError {
    if let Ok(error) = serde_json::from_str::<ErrorResponse>(text) {
        return ClientError::Api {
            code: error.error.code,
            message: error.error.message,
        };
    }
    ClientError::Api {
        code: format!("http_{}", status.as_u16()),
        message: text.chars().take(500).collect(),
    }
}
