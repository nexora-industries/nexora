//! Frozen inputs for one run. The manager creates this once and the
//! container only reads it: a run never sees later definition/prompt edits.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use uuid::Uuid;

/// Where a tool implementation lives. `Container` tools run inside the
/// per-run sandbox and touch only `/workspace`; `Manager` tools execute
/// behind the Tool Gateway with the initiator's current permissions.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ToolLocation {
    Container,
    Manager,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
pub struct ToolPolicy {
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub requires_approval: bool,
    #[serde(default)]
    pub max_calls: Option<u32>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ToolBinding {
    pub name: String,
    pub location: ToolLocation,
    #[serde(default)]
    pub policy: ToolPolicy,
    /// Tool-specific configuration. Empty for the first-party file tools.
    #[serde(default)]
    pub config: Option<Value>,
}

/// The workspace is always a run-local copy, never a host directory bind.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EnvironmentBinding {
    WorkspaceSnapshot {
        snapshot_id: String,
        #[serde(default)]
        workspace_name: Option<String>,
    },
    Empty,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ModelBinding {
    pub model_id: Uuid,
    pub display_name: String,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ContextPolicy {
    /// Character budget used by the runtime's context estimator. The
    /// protocol deliberately says chars, not tokens: the first estimator is
    /// the same length/4 heuristic the current runner uses.
    pub max_context_chars: u32,
    pub output_reserve_chars: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct RunLimits {
    /// Optional total token budget explicitly configured by the caller.
    #[serde(default)]
    pub max_tokens: Option<i64>,
    /// Optional cost budget explicitly configured by the caller.
    #[serde(default)]
    pub max_cost: Option<f64>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
pub struct OutputSpec {
    /// `null` means a plain text final answer. With a schema, the runtime
    /// parses the final answer as JSON and validates it before finishing.
    #[serde(default)]
    pub json_schema: Option<Value>,
}

/// How the container reaches an external MCP server. This mirrors Codex's
/// `mcp_servers` configuration: either spawn a local process (stdio) or talk
/// to a Streamable HTTP endpoint.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpTransport {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        /// Literal environment variables for the child process. Do not put
        /// long-lived secrets here: RunSpec is persisted by the manager.
        #[serde(default)]
        env: BTreeMap<String, String>,
        /// Names of variables to copy from the container environment. The
        /// runtime token and manager credentials are never copied.
        #[serde(default)]
        env_vars: Vec<String>,
        /// Working directory. Relative paths are resolved against the run's
        /// workspace; defaults to the workspace root.
        #[serde(default)]
        cwd: Option<String>,
    },
    StreamableHttp {
        url: String,
        /// Name of a container environment variable holding a bearer token.
        #[serde(default)]
        bearer_token_env_var: Option<String>,
        #[serde(default)]
        http_headers: BTreeMap<String, String>,
        /// Header name -> container environment variable name.
        #[serde(default)]
        env_http_headers: BTreeMap<String, String>,
    },
}

fn default_true() -> bool {
    true
}

/// One external MCP server made available to a Run. The list is frozen with
/// the RunSpec and is the upper bound of what the runtime may start: no
/// default, workspace-local or environment-discovered server is used.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct McpServerConfig {
    /// Stable server name. It is used to qualify model-visible tool names as
    /// `mcp__<server>__<tool>` (sanitized to `[A-Za-z0-9_-]`).
    pub name: String,
    pub transport: McpTransport,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// A required server that fails to start/tools/list fails the Run. A
    /// non-required failure is reported as a Notice and the Run continues.
    #[serde(default)]
    pub required: bool,
    /// Defaults to 10_000 ms (same default as Codex's startup_timeout_sec).
    #[serde(default)]
    pub startup_timeout_ms: Option<u64>,
    /// Defaults to 60_000 ms (same default as Codex's tool_timeout_sec).
    #[serde(default)]
    pub tool_timeout_ms: Option<u64>,
    /// Optional allow-list of raw MCP tool names. Empty means all tools.
    #[serde(default)]
    pub enabled_tools: Vec<String>,
    /// Deny-list applied after `enabled_tools`.
    #[serde(default)]
    pub disabled_tools: Vec<String>,
}

/// A frozen, manager-validated description of what this run may do.
/// It is an upper bound, not a grant: manager tools re-authorize the
/// initiator on every call.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct RunSpec {
    /// Caller-supplied system instructions. The runtime prepends its fixed
    /// safety/tool rules and appends environment instructions separately.
    pub system_prompt: String,
    pub model: ModelBinding,
    pub environment: EnvironmentBinding,
    #[serde(default)]
    pub toolbox: Vec<ToolBinding>,
    /// External MCP servers whose tools the runtime may discover and call.
    /// Tools are discovered with `tools/list` at Run start; the manager does
    /// not need to enumerate them in `toolbox`.
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    pub context: ContextPolicy,
    pub limits: RunLimits,
    #[serde(default)]
    pub output: OutputSpec,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        Self {
            max_context_chars: 60_000,
            output_reserve_chars: 8_192,
        }
    }
}
