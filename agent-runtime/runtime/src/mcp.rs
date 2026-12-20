//! Minimal Model Context Protocol (MCP) client for the standalone runtime.
//!
//! The runtime acts as an MCP client, mirroring Codex's MCP integration:
//! servers are explicitly configured in the frozen RunSpec, can be reached
//! over stdio (spawned child process) or Streamable HTTP, discover their
//! tools with `tools/list`, and are called through `tools/call`.
//!
//! Model-visible tool names are qualified as `mcp__<server>__<tool>` and
//! sanitized to `[A-Za-z0-9_-]` (the same scheme and limit Codex uses).
//! Only tools are supported in v1 — MCP resources, prompts, sampling and
//! roots are deliberately out of scope.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex as StdMutex},
    time::Duration,
};

use futures_util::StreamExt;
use nexora_agent_protocol::{McpServerConfig, McpTransport, ToolDescriptor};
use reqwest::{
    StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    time::Instant,
};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const MCP_TOOL_PREFIX: &str = "mcp__";
const MAX_TOOL_NAME_LEN: usize = 64;
const DEFAULT_STARTUP_TIMEOUT_MS: u64 = 10_000;
const DEFAULT_TOOL_TIMEOUT_MS: u64 = 60_000;
const MAX_TOOL_PAGES: usize = 50;
const MAX_RESULT_CHARS: usize = 32_000;
const MAX_STDERR_TAIL: usize = 8_192;

/// Container credentials / routing variables that must never be forwarded to
/// an MCP server child process, even if the manager lists them explicitly.
const PROTECTED_ENV: [&str; 8] = [
    "NEXORA_RUNTIME_TOKEN",
    "NEXORA_MANAGER_URL",
    "NEXORA_RUN_ID",
    "NEXORA_ATTEMPT",
    "NEXORA_WORKSPACE_DIR",
    "NEXORA_AGENT_GIT_TOKEN",
    "NEXORA_AGENT_GIT_REPOSITORIES",
    "NEXORA_AGENT_GIT_METADATA",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpError {
    pub code: String,
    pub message: String,
}

impl McpError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for McpError {}

/// One MCP tool exposed to the model under its qualified name.
#[derive(Clone, Debug)]
pub struct McpTool {
    /// Model-visible name, e.g. `mcp__github__search_issues`.
    pub qualified_name: String,
    /// Raw server name from `McpServerConfig.name`.
    pub server: String,
    /// Raw tool name reported by the MCP server.
    pub name: String,
    pub description: String,
    pub parameters: Value,
    /// From the MCP `annotations.readOnlyHint`. Used only for crash-resume
    /// decisions (a read-only tool may be retried; others are `uncertain`).
    pub read_only: bool,
}

impl McpTool {
    pub fn descriptor(&self) -> ToolDescriptor {
        ToolDescriptor {
            name: self.qualified_name.clone(),
            description: self.description.clone(),
            parameters: self.parameters.clone(),
        }
    }
}

/// The MCP `CallToolResult` shape the runtime cares about.
#[derive(Clone, Debug)]
pub struct McpCallResult {
    pub content: Vec<Value>,
    pub structured_content: Option<Value>,
    pub is_error: bool,
}

/// Convert an MCP tool result into the NEXORA tool-message convention:
/// a JSON object string plus the success flag / error code for events.
pub fn format_call_result(result: &McpCallResult) -> (bool, String, Option<String>) {
    if result.is_error {
        let message = result_text(result);
        let body = json!({
            "ok": false,
            "code": "mcp_tool_error",
            "error": message,
            "content": result.content,
        });
        (
            false,
            truncate_result(&body.to_string()),
            Some("mcp_tool_error".to_owned()),
        )
    } else {
        let mut body = json!({"ok": true, "content": result.content});
        if let Some(structured) = &result.structured_content {
            body["structured_content"] = structured.clone();
        }
        (true, truncate_result(&body.to_string()), None)
    }
}

fn result_text(result: &McpCallResult) -> String {
    let text: Vec<&str> = result
        .content
        .iter()
        .filter_map(|block| {
            (block.get("type").and_then(Value::as_str) == Some("text"))
                .then(|| block.get("text").and_then(Value::as_str))
                .flatten()
        })
        .collect();
    if text.is_empty() {
        serde_json::to_string(&result.content).unwrap_or_else(|_| "MCP 工具返回错误".to_owned())
    } else {
        text.join("\n")
    }
}

fn truncate_result(text: &str) -> String {
    let total = text.chars().count();
    if total <= MAX_RESULT_CHARS {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(MAX_RESULT_CHARS).collect();
    out.push_str(&format!(
        "\n…[MCP 工具结果过长已截断：原 {total} 字符，仅保留前 {MAX_RESULT_CHARS} 字符]…"
    ));
    out
}

/// Active MCP connections plus the tools discovered from them.
#[derive(Default)]
pub struct McpRegistry {
    connections: Vec<Connection>,
    pub tools: Vec<McpTool>,
    /// `instructions` returned by each server's `initialize` response.
    pub instructions: Vec<(String, String)>,
    /// Non-fatal startup failures (for `notice` events).
    pub warnings: Vec<String>,
}

impl McpRegistry {
    pub fn tool(&self, qualified_name: &str) -> Option<&McpTool> {
        self.tools
            .iter()
            .find(|tool| tool.qualified_name == qualified_name)
    }

    pub async fn call_tool(
        &mut self,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpCallResult, McpError> {
        self.call_tool_with_idempotency(server, tool, arguments, None)
            .await
    }

    pub async fn call_tool_with_idempotency(
        &mut self,
        server: &str,
        tool: &str,
        arguments: Value,
        idempotency_key: Option<&str>,
    ) -> Result<McpCallResult, McpError> {
        let Some(connection) = self
            .connections
            .iter_mut()
            .find(|connection| connection.server == server)
        else {
            return Err(McpError::new(
                "mcp_server_unavailable",
                format!("MCP 服务器 {server} 未连接"),
            ));
        };
        let timeout = connection.tool_timeout;
        let mut params = json!({"name": tool, "arguments": arguments});
        if let Some(key) = idempotency_key {
            params["_meta"] = json!({"nexora": {"idempotency_key": key}});
        }
        let result = connection.request("tools/call", params, timeout).await?;
        parse_call_result(result)
    }
}

/// Connect to every enabled MCP server, in order, and discover its tools.
///
/// A required server that fails aborts the whole connection attempt (the Run
/// fails); a non-required failure becomes a warning and the Run continues.
/// `reserved_tool_names` are the name(s) already used by the Run's built-in
/// toolbox, so MCP names never shadow them.
pub async fn connect_all(
    configs: &[McpServerConfig],
    workspace: &Path,
    reserved_tool_names: &[String],
) -> Result<McpRegistry, McpError> {
    let mut registry = McpRegistry::default();
    let mut taken: BTreeSet<String> = reserved_tool_names.iter().cloned().collect();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for config in configs {
        if !config.enabled {
            continue;
        }
        if config.name.trim().is_empty() {
            return Err(McpError::new(
                "invalid_mcp_server",
                "MCP 服务器名称不能为空",
            ));
        }
        if !seen.insert(config.name.clone()) {
            return Err(McpError::new(
                "invalid_mcp_server",
                format!("MCP 服务器名称重复：{}", config.name),
            ));
        }
        match connect_one(config, workspace).await {
            Ok((connection, raw_tools, instructions)) => {
                for raw in filter_tools(config, raw_tools) {
                    let qualified_name = qualified_tool_name(&config.name, &raw.name, &taken);
                    taken.insert(qualified_name.clone());
                    let description = if raw.description.trim().is_empty() {
                        format!("MCP 工具 {}（来自服务器 {}）", raw.name, config.name)
                    } else {
                        format!("[MCP 服务器 {}] {}", config.name, raw.description)
                    };
                    registry.tools.push(McpTool {
                        qualified_name,
                        server: config.name.clone(),
                        name: raw.name,
                        description,
                        parameters: raw.parameters,
                        read_only: raw.read_only,
                    });
                }
                if let Some(text) = instructions
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty())
                {
                    registry.instructions.push((config.name.clone(), text));
                }
                registry.connections.push(connection);
            }
            Err(error) => {
                if config.required {
                    return Err(McpError::new(
                        "mcp_server_failed",
                        format!(
                            "必需的 MCP 服务器 {} 启动失败：{}",
                            config.name, error.message
                        ),
                    ));
                }
                registry.warnings.push(format!(
                    "MCP 服务器 {} 不可用，已跳过：{}",
                    config.name, error.message
                ));
            }
        }
    }
    Ok(registry)
}

struct RawTool {
    name: String,
    description: String,
    parameters: Value,
    read_only: bool,
}

fn filter_tools(config: &McpServerConfig, tools: Vec<RawTool>) -> Vec<RawTool> {
    tools
        .into_iter()
        .filter(|tool| {
            let allowed = config.enabled_tools.is_empty()
                || config.enabled_tools.iter().any(|name| name == &tool.name);
            let denied = config.disabled_tools.iter().any(|name| name == &tool.name);
            allowed && !denied
        })
        .collect()
}

fn sanitize_part(raw: &str) -> String {
    let mut value: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if value.is_empty() {
        value.push('_');
    }
    value
}

fn short_hash(server: &str, tool: &str, salt: u32) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"nexora-mcp-tool:");
    hasher.update(server.as_bytes());
    hasher.update([0]);
    hasher.update(tool.as_bytes());
    hasher.update([0]);
    hasher.update(salt.to_le_bytes());
    let digest = hasher.finalize();
    digest[..4]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Codex-compatible model-visible name: `mcp__<server>__<tool>`, sanitized
/// to `[A-Za-z0-9_-]`, at most 64 bytes. Collisions and over-long names get
/// a deterministic hash suffix (with a salt counter if that also collides).
pub fn qualified_tool_name(server: &str, tool: &str, taken: &BTreeSet<String>) -> String {
    let base = format!(
        "{MCP_TOOL_PREFIX}{}__{}",
        sanitize_part(server),
        sanitize_part(tool)
    );
    if base.len() <= MAX_TOOL_NAME_LEN && !taken.contains(&base) {
        return base;
    }
    for salt in 0u32..1_000 {
        let hash = short_hash(server, tool, salt);
        let suffix = format!("_{hash}");
        let keep = MAX_TOOL_NAME_LEN.saturating_sub(suffix.len());
        let mut candidate = base.clone();
        candidate.truncate(keep);
        candidate.push_str(&suffix);
        if !taken.contains(&candidate) {
            return candidate;
        }
    }
    // Statistically unreachable; keep the contract total by adding a counter.
    let mut candidate = base;
    candidate.truncate(MAX_TOOL_NAME_LEN.saturating_sub(6));
    candidate.push_str("_limit");
    candidate
}

struct Handshake {
    instructions: Option<String>,
}

struct Connection {
    server: String,
    startup_timeout: Duration,
    tool_timeout: Duration,
    transport: Transport,
}

enum Transport {
    Stdio(StdioTransport),
    Http(HttpTransport),
}

impl Connection {
    async fn request_once(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        match &mut self.transport {
            Transport::Stdio(transport) => transport.request(method, params, timeout).await,
            Transport::Http(transport) => transport.request(method, params, timeout).await,
        }
    }

    async fn notify_once(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        match &mut self.transport {
            Transport::Stdio(transport) => transport.notify(method, params).await,
            Transport::Http(transport) => transport.notify(method, params).await,
        }
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        match self.request_once(method, params.clone(), timeout).await {
            Err(error) if error.code == "mcp_session_expired" => {
                // Streamable HTTP sessions can expire; re-run the handshake
                // once and retry the original request.
                self.handshake().await?;
                self.request_once(method, params, timeout).await
            }
            other => other,
        }
    }

    async fn handshake(&mut self) -> Result<Handshake, McpError> {
        if let Transport::Http(transport) = &mut self.transport {
            transport.reset_session();
        }
        let result = self
            .request_once(
                "initialize",
                json!({
                    "protocolVersion": MCP_PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": "nexora-agent-runtime",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                }),
                self.startup_timeout,
            )
            .await?;
        let protocol_version = result
            .get("protocolVersion")
            .and_then(Value::as_str)
            .unwrap_or(MCP_PROTOCOL_VERSION)
            .to_owned();
        if let Transport::Http(transport) = &mut self.transport {
            transport.protocol_version = Some(protocol_version);
        }
        let instructions = result
            .get("instructions")
            .and_then(Value::as_str)
            .map(str::to_owned);
        self.notify_once("notifications/initialized", json!({}))
            .await?;
        Ok(Handshake { instructions })
    }

    async fn list_tools(&mut self) -> Result<Vec<RawTool>, McpError> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen_cursors: BTreeSet<String> = BTreeSet::new();
        for _ in 0..MAX_TOOL_PAGES {
            let params = match &cursor {
                Some(cursor) => json!({"cursor": cursor}),
                None => json!({}),
            };
            let page = self
                .request_once("tools/list", params, self.startup_timeout)
                .await?;
            let Some(items) = page.get("tools").and_then(Value::as_array) else {
                return Err(McpError::new(
                    "mcp_protocol_error",
                    format!(
                        "MCP 服务器 {} 的 tools/list 响应缺少 tools 数组",
                        self.server
                    ),
                ));
            };
            for item in items {
                let Some(name) = item.get("name").and_then(Value::as_str) else {
                    continue;
                };
                if name.is_empty() {
                    continue;
                }
                let description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let parameters = item
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"}));
                let read_only = item
                    .get("annotations")
                    .and_then(|annotations| annotations.get("readOnlyHint"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                tools.push(RawTool {
                    name: name.to_owned(),
                    description,
                    parameters,
                    read_only,
                });
            }
            let next = page
                .get("nextCursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty())
                .map(str::to_owned);
            match next {
                None => return Ok(tools),
                Some(next) if !seen_cursors.insert(next.clone()) => {
                    return Err(McpError::new(
                        "mcp_protocol_error",
                        format!("MCP 服务器 {} 的 tools/list 游标重复", self.server),
                    ));
                }
                Some(next) => cursor = Some(next),
            }
        }
        Err(McpError::new(
            "mcp_protocol_error",
            format!("MCP 服务器 {} 的 tools/list 分页过多", self.server),
        ))
    }
}

async fn connect_one(
    config: &McpServerConfig,
    workspace: &Path,
) -> Result<(Connection, Vec<RawTool>, Option<String>), McpError> {
    let startup_timeout = Duration::from_millis(
        config
            .startup_timeout_ms
            .unwrap_or(DEFAULT_STARTUP_TIMEOUT_MS)
            .max(1),
    );
    let tool_timeout = Duration::from_millis(
        config
            .tool_timeout_ms
            .unwrap_or(DEFAULT_TOOL_TIMEOUT_MS)
            .max(1),
    );
    let transport = match &config.transport {
        McpTransport::Stdio {
            command,
            args,
            env,
            env_vars,
            cwd,
        } => Transport::Stdio(
            StdioTransport::spawn(command, args, env, env_vars, cwd.as_deref(), workspace).await?,
        ),
        McpTransport::StreamableHttp {
            url,
            bearer_token_env_var,
            http_headers,
            env_http_headers,
        } => Transport::Http(HttpTransport::new(
            url,
            bearer_token_env_var.as_deref(),
            http_headers,
            env_http_headers,
        )?),
    };
    let mut connection = Connection {
        server: config.name.clone(),
        startup_timeout,
        tool_timeout,
        transport,
    };
    let handshake = connection.handshake().await?;
    let tools = connection.list_tools().await?;
    Ok((connection, tools, handshake.instructions))
}

fn parse_call_result(result: Value) -> Result<McpCallResult, McpError> {
    let is_error = result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let content = match result.get("content") {
        Some(Value::Array(items)) => items.clone(),
        Some(Value::String(text)) => vec![json!({"type": "text", "text": text})],
        _ => Vec::new(),
    };
    let structured_content = result.get("structuredContent").cloned();
    Ok(McpCallResult {
        content,
        structured_content,
        is_error,
    })
}

fn extract_response(value: &Value, id: u64) -> Option<Value> {
    match value {
        Value::Array(items) => items.iter().find_map(|item| extract_response(item, id)),
        Value::Object(_) => {
            (value.get("id").and_then(Value::as_u64) == Some(id)).then(|| value.clone())
        }
        _ => None,
    }
}

fn jrpc_result(envelope: Value) -> Result<Value, McpError> {
    if let Some(error) = envelope.get("error") {
        let code = error
            .get("code")
            .and_then(Value::as_i64)
            .unwrap_or_default();
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("未知 JSON-RPC 错误");
        return Err(McpError::new(
            "mcp_error",
            format!("MCP JSON-RPC 错误 {code}: {message}"),
        ));
    }
    Ok(envelope.get("result").cloned().unwrap_or(Value::Null))
}

struct StdioTransport {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr_tail: Arc<StdMutex<String>>,
    next_id: u64,
    dead: bool,
}

impl StdioTransport {
    async fn spawn(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
        env_vars: &[String],
        cwd: Option<&str>,
        workspace: &Path,
    ) -> Result<Self, McpError> {
        let mut process = Command::new(command);
        process
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Start from an empty environment: only the basic runtime variables
        // plus explicitly configured/passed-through names reach the server.
        process.env_clear();
        for name in ["PATH", "HOME", "LANG", "LC_ALL", "TMPDIR"] {
            if let Ok(value) = std::env::var(name) {
                process.env(name, value);
            }
        }
        process.env("LANG", "C.UTF-8").env("TMPDIR", "/tmp");
        for (name, value) in env {
            if !is_protected_env(name) {
                process.env(name, value);
            }
        }
        for name in env_vars {
            if is_protected_env(name) {
                continue;
            }
            if let Ok(value) = std::env::var(name) {
                process.env(name, value);
            }
        }
        let directory: PathBuf = match cwd {
            Some(value) if Path::new(value).is_absolute() => PathBuf::from(value),
            Some(value) => workspace.join(value),
            None => workspace.to_path_buf(),
        };
        process.current_dir(&directory);
        let mut child = process.spawn().map_err(|error| {
            McpError::new(
                "mcp_server_start_failed",
                format!("无法启动 MCP 服务器进程 {command}: {error}"),
            )
        })?;
        let stdin = child.stdin.take().ok_or_else(|| {
            McpError::new("mcp_server_start_failed", "MCP 服务器进程没有 stdin 管道")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            McpError::new("mcp_server_start_failed", "MCP 服务器进程没有 stdout 管道")
        })?;
        let stderr = child.stderr.take();
        let stderr_tail = Arc::new(StdMutex::new(String::new()));
        if let Some(mut stderr) = stderr {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                loop {
                    match stderr.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => {
                            let text = String::from_utf8_lossy(&buffer[..read]);
                            if let Ok(mut tail) = tail.lock() {
                                tail.push_str(&text);
                                if tail.len() > MAX_STDERR_TAIL {
                                    let mut cut = tail.len() - MAX_STDERR_TAIL;
                                    while !tail.is_char_boundary(cut) {
                                        cut += 1;
                                    }
                                    tail.drain(..cut);
                                }
                            }
                        }
                    }
                }
            });
        }
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            stderr_tail,
            next_id: 1,
            dead: false,
        })
    }

    fn stderr_suffix(&self) -> String {
        let mut text = match self.stderr_tail.lock() {
            Ok(tail) => tail.trim().to_owned(),
            Err(_) => String::new(),
        };
        if text.is_empty() {
            return String::new();
        }
        if text.chars().count() > 500 {
            text = text.chars().rev().take(500).collect::<String>();
            text = text.chars().rev().collect();
        }
        format!("；stderr: {text}")
    }

    fn mark_dead(&mut self) {
        if !self.dead {
            self.dead = true;
            let _ = self.child.start_kill();
        }
    }

    fn error(&self, code: &str, message: impl AsRef<str>) -> McpError {
        McpError::new(
            code,
            format!("{}{}", message.as_ref(), self.stderr_suffix()),
        )
    }

    async fn write_message(&mut self, message: &Value) -> Result<(), McpError> {
        let mut data = serde_json::to_vec(message)
            .map_err(|error| McpError::new("mcp_protocol_error", error.to_string()))?;
        data.push(b'\n');
        if let Err(error) = self.stdin.write_all(&data).await {
            self.mark_dead();
            return Err(self.error("mcp_server_exited", format!("写入 MCP 服务器失败：{error}")));
        }
        if let Err(error) = self.stdin.flush().await {
            self.mark_dead();
            return Err(self.error("mcp_server_exited", format!("写入 MCP 服务器失败：{error}")));
        }
        Ok(())
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        if self.dead {
            return Err(self.error("mcp_server_exited", "MCP 服务器连接已失效"));
        }
        let id = self.next_id;
        self.next_id += 1;
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))
        .await?;
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.mark_dead();
                return Err(self.error(
                    "mcp_timeout",
                    format!("MCP 服务器响应 {method} 超时（{} ms）", timeout.as_millis()),
                ));
            }
            let mut line = String::new();
            match tokio::time::timeout(remaining, self.stdout.read_line(&mut line)).await {
                Err(_) => {
                    self.mark_dead();
                    return Err(self.error(
                        "mcp_timeout",
                        format!("MCP 服务器响应 {method} 超时（{} ms）", timeout.as_millis()),
                    ));
                }
                Ok(Err(error)) => {
                    self.mark_dead();
                    return Err(self.error(
                        "mcp_server_exited",
                        format!("读取 MCP 服务器响应失败：{error}"),
                    ));
                }
                Ok(Ok(0)) => {
                    self.mark_dead();
                    return Err(self.error("mcp_server_exited", "MCP 服务器在响应前退出"));
                }
                Ok(Ok(_)) => {}
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                // Some servers print log lines to stdout; skip unparsable lines.
                continue;
            };
            if value.get("id").and_then(Value::as_u64) == Some(id) {
                return jrpc_result(value);
            }
            if value.get("method").is_some() && value.get("id").is_some() {
                // Server-initiated request (sampling / roots / ping ...): this
                // client advertises no such capabilities; answer "not found"
                // so the server is not left waiting.
                let reply = json!({
                    "jsonrpc": "2.0",
                    "id": value.get("id").cloned().unwrap_or(Value::Null),
                    "error": {"code": -32601, "message": "method not supported by nexora-agent-runtime"},
                });
                let _ = self.write_message(&reply).await;
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        if self.dead {
            return Err(self.error("mcp_server_exited", "MCP 服务器连接已失效"));
        }
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        }))
        .await
    }
}

impl Drop for StdioTransport {
    fn drop(&mut self) {
        // `kill_on_drop` already handles the normal path; an explicit
        // start_kill keeps the intent obvious and does not block async drop.
        let _ = self.child.start_kill();
    }
}

struct HttpTransport {
    url: String,
    http: reqwest::Client,
    headers: HeaderMap,
    session_id: Option<String>,
    protocol_version: Option<String>,
    next_id: u64,
}

impl HttpTransport {
    fn new(
        url: &str,
        bearer_token_env_var: Option<&str>,
        http_headers: &BTreeMap<String, String>,
        env_http_headers: &BTreeMap<String, String>,
    ) -> Result<Self, McpError> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(McpError::new(
                "invalid_mcp_server",
                format!("MCP HTTP 地址必须是 http(s) URL：{url}"),
            ));
        }
        let mut headers = HeaderMap::new();
        for (name, value) in http_headers {
            insert_header(&mut headers, name, value)?;
        }
        for (name, variable) in env_http_headers {
            let Some(value) = std::env::var(variable)
                .ok()
                .filter(|value| !value.is_empty())
            else {
                return Err(McpError::new(
                    "invalid_mcp_server",
                    format!("MCP HTTP 头 {name} 引用的环境变量 {variable} 未设置"),
                ));
            };
            insert_header(&mut headers, name, &value)?;
        }
        if let Some(variable) = bearer_token_env_var {
            let Some(token) = std::env::var(variable)
                .ok()
                .filter(|value| !value.is_empty())
            else {
                return Err(McpError::new(
                    "invalid_mcp_server",
                    format!("MCP Bearer Token 环境变量 {variable} 未设置"),
                ));
            };
            let value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                McpError::new(
                    "invalid_mcp_server",
                    "MCP Bearer Token 不是有效的 HTTP 头值",
                )
            })?;
            headers.insert(AUTHORIZATION, value);
        }
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| {
                McpError::new(
                    "mcp_server_start_failed",
                    format!("无法创建 MCP HTTP 客户端：{error}"),
                )
            })?;
        Ok(Self {
            url: url.to_owned(),
            http,
            headers,
            session_id: None,
            protocol_version: None,
            next_id: 1,
        })
    }

    fn reset_session(&mut self) {
        self.session_id = None;
        self.protocol_version = None;
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<(), McpError> {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": params});
        self.post(&message, None, DEFAULT_TOOL_TIMEOUT_MS).await?;
        Ok(())
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let envelope = self
            .post(&message, Some(id), timeout_ms)
            .await?
            .ok_or_else(|| {
                McpError::new(
                    "mcp_protocol_error",
                    format!("MCP HTTP 服务器没有为 {method} 返回响应"),
                )
            })?;
        jrpc_result(envelope)
    }

    /// POST one JSON-RPC message. For a request (`expected_id = Some`),
    /// returns the matching response envelope (from JSON or SSE). For a
    /// notification, returns `None` after a 2xx/202 response.
    async fn post(
        &mut self,
        message: &Value,
        expected_id: Option<u64>,
        timeout_ms: u64,
    ) -> Result<Option<Value>, McpError> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(1));
        let mut builder = self
            .http
            .post(&self.url)
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .json(message);
        for (name, value) in &self.headers {
            builder = builder.header(name, value);
        }
        if let Some(session) = &self.session_id {
            builder = builder.header("mcp-session-id", session);
        }
        if let Some(version) = &self.protocol_version {
            builder = builder.header("mcp-protocol-version", version);
        }
        let response = match tokio::time::timeout_at(deadline, builder.send()).await {
            Err(_) => {
                return Err(McpError::new(
                    "mcp_timeout",
                    format!("MCP HTTP 请求超时（{timeout_ms} ms）"),
                ));
            }
            Ok(Err(error)) => {
                return Err(McpError::new(
                    "mcp_http_error",
                    format!("MCP HTTP 请求失败：{error}"),
                ));
            }
            Ok(Ok(response)) => response,
        };
        let status = response.status();
        let had_session = self.session_id.is_some();
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
        {
            self.session_id = Some(session.to_owned());
        }
        if status == StatusCode::NOT_FOUND && had_session && expected_id.is_some() {
            return Err(McpError::new("mcp_session_expired", "MCP HTTP 会话已过期"));
        }
        if status.is_client_error() || status.is_server_error() {
            let text = match tokio::time::timeout_at(deadline, response.text()).await {
                Ok(Ok(text)) => text,
                _ => String::new(),
            };
            return Err(McpError::new(
                "mcp_http_error",
                format!(
                    "MCP HTTP {}: {}",
                    status.as_u16(),
                    text.chars().take(500).collect::<String>()
                ),
            ));
        }
        if expected_id.is_none() || status == StatusCode::ACCEPTED {
            return Ok(None);
        }
        let content_type = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.starts_with("text/event-stream") {
            let envelope =
                read_sse_response(response, expected_id.expect("checked"), deadline).await?;
            return Ok(Some(envelope));
        }
        let text = match tokio::time::timeout_at(deadline, response.text()).await {
            Err(_) => {
                return Err(McpError::new(
                    "mcp_timeout",
                    format!("MCP HTTP 响应体超时（{timeout_ms} ms）"),
                ));
            }
            Ok(Err(error)) => {
                return Err(McpError::new(
                    "mcp_http_error",
                    format!("读取 MCP HTTP 响应失败：{error}"),
                ));
            }
            Ok(Ok(text)) => text,
        };
        if text.trim().is_empty() {
            return Ok(None);
        }
        let value: Value = serde_json::from_str(&text).map_err(|error| {
            McpError::new(
                "mcp_protocol_error",
                format!("MCP HTTP 响应不是有效 JSON：{error}"),
            )
        })?;
        let wanted = expected_id.expect("checked");
        if let Some(found) = extract_response(&value, wanted) {
            return Ok(Some(found));
        }
        // A JSON response might be just the JSON-RPC message with an id that
        // was stringified, or a batch without our id. Report a clear error.
        Err(McpError::new(
            "mcp_protocol_error",
            format!("MCP HTTP 响应中没有 id={wanted} 的消息"),
        ))
    }
}

fn insert_header(headers: &mut HeaderMap, name: &str, value: &str) -> Result<(), McpError> {
    let name = HeaderName::from_bytes(name.as_bytes())
        .map_err(|_| McpError::new("invalid_mcp_server", format!("MCP HTTP 头名称无效：{name}")))?;
    let value = HeaderValue::from_str(value)
        .map_err(|_| McpError::new("invalid_mcp_server", format!("MCP HTTP 头 {name} 的值无效")))?;
    headers.insert(name, value);
    Ok(())
}

async fn read_sse_response(
    response: reqwest::Response,
    expected_id: u64,
    deadline: Instant,
) -> Result<Value, McpError> {
    let mut stream = response.bytes_stream();
    let mut buffer: Vec<u8> = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    let handle_event = |data_lines: &mut Vec<String>| -> Option<Value> {
        if data_lines.is_empty() {
            return None;
        }
        let data = data_lines.join("\n");
        data_lines.clear();
        let Ok(value) = serde_json::from_str::<Value>(&data) else {
            return None;
        };
        extract_response(&value, expected_id)
    };
    loop {
        let next = match tokio::time::timeout_at(deadline, stream.next()).await {
            Err(_) => {
                return Err(McpError::new("mcp_timeout", "读取 MCP SSE 响应超时"));
            }
            Ok(next) => next,
        };
        let Some(chunk) = next else {
            break;
        };
        let chunk = chunk.map_err(|error| {
            McpError::new("mcp_http_error", format!("读取 MCP SSE 响应失败：{error}"))
        })?;
        buffer.extend_from_slice(&chunk);
        while let Some(position) = buffer.iter().position(|byte| *byte == b'\n') {
            let line_bytes: Vec<u8> = buffer.drain(..=position).collect();
            let mut slice = &line_bytes[..line_bytes.len() - 1];
            if slice.last() == Some(&b'\r') {
                slice = &slice[..slice.len() - 1];
            }
            let line = String::from_utf8_lossy(slice);
            if line.is_empty() {
                if let Some(envelope) = handle_event(&mut data_lines) {
                    return Ok(envelope);
                }
                continue;
            }
            if let Some(rest) = line.strip_prefix("data:") {
                data_lines.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
            }
        }
    }
    if let Some(envelope) = handle_event(&mut data_lines) {
        return Ok(envelope);
    }
    Err(McpError::new(
        "mcp_stream_incomplete",
        format!("MCP SSE 流在收到 id={expected_id} 的响应前结束"),
    ))
}

fn is_protected_env(name: &str) -> bool {
    PROTECTED_ENV.iter().any(|protected| protected == &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn qualified_names_are_sanitized_and_attributed() {
        let name = qualified_tool_name("Git Hub", "search/issues", &BTreeSet::new());
        assert_eq!(name, "mcp__Git_Hub__search_issues");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
    }

    #[test]
    fn qualified_names_dedupe_collisions_and_limit_length() {
        let mut names = taken(&["read", "bash"]);
        let first = qualified_tool_name("server", "echo", &names);
        names.insert(first.clone());
        let second = qualified_tool_name("server", "echo", &names);
        assert_ne!(first, second);
        assert!(second.len() <= MAX_TOOL_NAME_LEN);
        assert!(second.starts_with("mcp__server__echo"));
        let long = qualified_tool_name(&"s".repeat(80), &"t".repeat(80), &names);
        assert!(long.len() <= MAX_TOOL_NAME_LEN);
        assert!(
            long.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        );
        // Deterministic across calls.
        assert_eq!(
            qualified_tool_name(&"s".repeat(80), &"t".repeat(80), &names),
            long
        );
    }

    #[test]
    fn enabled_disabled_filters_apply_in_order() {
        let raw = || -> Vec<RawTool> {
            ["echo", "write", "delete"]
                .into_iter()
                .map(|name| RawTool {
                    name: name.into(),
                    description: String::new(),
                    parameters: json!({"type": "object"}),
                    read_only: false,
                })
                .collect()
        };
        let config = McpServerConfig {
            name: "s".into(),
            transport: McpTransport::Stdio {
                command: "true".into(),
                args: vec![],
                env: BTreeMap::new(),
                env_vars: vec![],
                cwd: None,
            },
            enabled: true,
            required: false,
            startup_timeout_ms: None,
            tool_timeout_ms: None,
            enabled_tools: vec!["echo".into(), "write".into()],
            disabled_tools: vec!["write".into()],
        };
        let names: Vec<String> = filter_tools(&config, raw())
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        assert_eq!(names, vec!["echo"]);
    }

    #[test]
    fn formats_call_results_for_the_model() {
        let ok = McpCallResult {
            content: vec![json!({"type": "text", "text": "hello"})],
            structured_content: Some(json!({"n": 1})),
            is_error: false,
        };
        let (success, content, code) = format_call_result(&ok);
        assert!(success);
        assert!(code.is_none());
        let parsed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["ok"], true);
        assert_eq!(parsed["content"][0]["text"], "hello");
        assert_eq!(parsed["structured_content"]["n"], 1);

        let failed = McpCallResult {
            content: vec![json!({"type": "text", "text": "boom"})],
            structured_content: None,
            is_error: true,
        };
        let (success, content, code) = format_call_result(&failed);
        assert!(!success);
        assert_eq!(code.as_deref(), Some("mcp_tool_error"));
        let parsed: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(parsed["ok"], false);
        assert_eq!(parsed["error"], "boom");
    }
}
