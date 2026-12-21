use super::agent::AgentDef;
use super::evidence::snapshot_flow_code_policies;
use super::project::{Loaded, has_action, load, view_for};
use super::template::{
    ACTIONS, ROLES, TemplateDef, ValidationError, ViewDef, field_value_error, key_ok,
};
use super::*;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path as FsPath;

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct FlowDef {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reusable: bool,
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub start: Option<String>,
    #[serde(default)]
    pub input: Option<FlowInput>,
    #[serde(default)]
    pub nodes: Vec<NodeDef>,
    #[serde(default)]
    pub edges: Vec<EdgeDef>,
    #[serde(default)]
    pub ranges: Vec<FlowRange>,
}

/// A named local run over the same main graph. `full` is implicit and always
/// covers every node from the main start to its terminal nodes.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct FlowRange {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input: Option<FlowInput>,
    pub start: String,
    #[serde(default)]
    pub node_keys: Vec<String>,
    #[serde(default)]
    pub exits: Vec<FlowExit>,
    #[serde(default)]
    pub preconditions: Option<Value>,
    #[serde(default)]
    pub result: Option<Value>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct FlowExit {
    pub node: String,
    pub action: String,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct FlowInput {
    pub view: String,
    #[serde(default)]
    pub multiple: bool,
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_true() -> bool {
    true
}

/// Declarative mapping used when a node becomes active: for every instance
/// record of `from_view`, select an existing target record whose record field
/// references it, or create a draft target record with that reference.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct RecordMap {
    pub view: String,
    pub from_view: String,
    pub ref_field: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub fields: std::collections::BTreeMap<String, Value>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct NodeDef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<super::policy::Evidence>,
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub x: f64,
    #[serde(default)]
    pub y: f64,
    #[serde(default)]
    pub views: Vec<NodeViewGrant>,
    #[serde(default)]
    pub executor: Option<Executor>,
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(default)]
    pub terminal: bool,
    #[serde(default)]
    pub join: bool,
    #[serde(default)]
    pub due_hours: Option<i32>,
    /// Optional default planning duration in working days. Independent from
    /// `due_hours`, which keeps its task-deadline meaning.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_days: Option<i32>,
    /// Optional responsibility role used as the default plan owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_role: Option<String>,
    #[serde(default)]
    pub instructions: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maps: Vec<RecordMap>,
    /// 节点必须由具备这些业务能力的项目授权承担（docs/16 4.2）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_capabilities: Vec<String>,
    /// 交付约定，例如 `{"action":"submit","evidence":"code_change_or_no_change_reason"}`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Value>,
    /// 阻塞时的处理方式；`manual_takeover` 表示停止自动执行并交回人工。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_blocked: Option<String>,
}

fn default_mode() -> String {
    "direct".into()
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct NodeViewGrant {
    pub view: String,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default = "default_scope")]
    pub scope: String,
}

fn default_scope() -> String {
    "all".into()
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct Executor {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub role: Option<String>,
    #[serde(default)]
    pub membership_id: Option<Uuid>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub agent_version: Option<i32>,
    /// 模板局部职责标识；项目把该职责分配给一个项目授权，运行时解析。
    #[serde(default)]
    pub role_key: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct EdgeDef {
    pub from: String,
    pub to: String,
    #[serde(default = "default_edge_kind")]
    pub kind: String,
    #[serde(default)]
    pub condition: Option<Value>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub wait: Option<WaitSpec>,
    #[serde(default)]
    pub subflow: Option<String>,
    /// For a same-graph call, the local range to run. Cross-flow legacy calls
    /// leave this empty.
    #[serde(default)]
    pub subflow_range: Option<String>,
    /// What the caller does when a called instance is cancelled:
    /// `block` (default, wait for manual handling), `retry` (补办) or
    /// `cancel` (terminate the caller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_cancel: Option<String>,
}

fn default_edge_kind() -> String {
    "normal".into()
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct WaitSpec {
    #[serde(default = "default_wait_kind")]
    pub kind: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub follower_membership_id: Option<Uuid>,
    #[serde(default)]
    pub due_hours: Option<i32>,
}

fn default_wait_kind() -> String {
    "external".into()
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct TriggerDef {
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub target_flow: String,
    /// `full` or a declared local range key on the main graph.
    #[serde(default = "default_range_key")]
    pub range_key: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub members: Vec<Uuid>,
    #[serde(default)]
    pub views: Vec<String>,
    #[serde(default)]
    pub agents: Vec<String>,
    #[serde(default)]
    pub source_view: Option<String>,
    #[serde(default)]
    pub event: Option<String>,
    #[serde(default)]
    pub conditions: Option<Value>,
    #[serde(default)]
    pub inputs: Option<Value>,
}

fn default_range_key() -> String {
    "full".into()
}

pub const FULL_RANGE: &str = "full";

/// Resolved execution boundary for an instance. For the full range terminal
/// nodes end a branch; for a local range an explicit node+action pair does.
#[derive(Clone, Debug)]
pub struct EffectiveRange {
    pub key: String,
    pub name: String,
    pub input: Option<FlowInput>,
    pub start: String,
    pub nodes: HashSet<String>,
    pub exits: Vec<FlowExit>,
    pub preconditions: Option<Value>,
    pub result: Option<Value>,
    pub full: bool,
}

impl EffectiveRange {
    pub fn allows_node(&self, key: &str) -> bool {
        self.full || self.nodes.contains(key)
    }

    pub fn is_exit(&self, node: &NodeDef, action: &str) -> bool {
        if self.full {
            return node.terminal;
        }
        self.exits
            .iter()
            .any(|exit| exit.node == node.key && exit.action == action)
    }
}

pub fn effective_range(flow: &FlowDef, range_key: &str) -> Result<EffectiveRange> {
    let key = if range_key.trim().is_empty() {
        FULL_RANGE
    } else {
        range_key.trim()
    };
    if key == FULL_RANGE {
        let start = flow
            .start
            .clone()
            .or_else(|| flow.nodes.first().map(|node| node.key.clone()))
            .ok_or_else(|| Error::invalid("流程缺少起始节点"))?;
        return Ok(EffectiveRange {
            key: FULL_RANGE.into(),
            name: "全程".into(),
            input: flow.input.clone(),
            start,
            nodes: flow.nodes.iter().map(|node| node.key.clone()).collect(),
            exits: flow
                .nodes
                .iter()
                .filter(|node| node.terminal)
                .map(|node| FlowExit {
                    node: node.key.clone(),
                    action: "*".into(),
                })
                .collect(),
            preconditions: None,
            result: None,
            full: true,
        });
    }
    let range = flow
        .ranges
        .iter()
        .find(|range| range.key == key)
        .ok_or_else(|| Error::invalid("运行范围不存在"))?;
    Ok(EffectiveRange {
        key: range.key.clone(),
        name: range.name.clone(),
        input: range.input.clone(),
        start: range.start.clone(),
        nodes: range.node_keys.iter().cloned().collect(),
        exits: range.exits.clone(),
        preconditions: range.preconditions.clone(),
        result: range.result.clone(),
        full: false,
    })
}

fn valid_key(value: &str) -> bool {
    key_ok(value)
}

fn validate_condition(
    condition: &Value,
    view: &ViewDef,
    path: &str,
    push: &mut impl FnMut(String, String),
) {
    let Some(object) = condition.as_object() else {
        push(path.into(), "条件必须是对象".into());
        return;
    };
    let Some(field) = object.get("field").and_then(Value::as_str) else {
        push(path.into(), "条件缺少字段".into());
        return;
    };
    if !matches!(field, "title" | "body" | "status")
        && !view.fields.iter().any(|item| item.key == field)
    {
        push(format!("{path}.field"), format!("条件字段不存在：{field}"));
    }
    let op = object.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "eq" | "equals" | "contains" => {
            if object.get("value").is_none() && object.get("to").is_none() {
                push(format!("{path}.value"), "条件缺少比较值".into());
            }
        }
        "range" => {
            if object.get("min").is_none() && object.get("max").is_none() {
                push(format!("{path}.min"), "范围条件缺少上下界".into());
            }
        }
        "changed_from_to" => {
            if object.get("from").is_none() && object.get("to").is_none() {
                push(format!("{path}.from"), "变化条件缺少前后值".into());
            }
        }
        "changed" => {}
        "in" => {
            if !object.get("values").is_some_and(Value::is_array) {
                push(format!("{path}.values"), "包含条件需要值数组".into());
            }
        }
        _ => push(format!("{path}.op"), format!("不支持的条件操作：{op}")),
    }
}

fn validate_conditions(
    conditions: &Value,
    view: &ViewDef,
    path: &str,
    push: &mut impl FnMut(String, String),
) {
    if conditions.is_null() {
        return;
    }
    let Some(object) = conditions.as_object() else {
        push(path.into(), "条件组必须是对象".into());
        return;
    };
    if object.contains_key("all") || object.contains_key("any") {
        for key in ["all", "any"] {
            if let Some(value) = object.get(key) {
                let Some(items) = value.as_array() else {
                    push(format!("{path}.{key}"), "条件组必须是数组".into());
                    continue;
                };
                for (index, item) in items.iter().enumerate() {
                    validate_condition(item, view, &format!("{path}.{key}[{index}]"), push);
                }
            }
        }
    } else if !object.is_empty() {
        validate_condition(conditions, view, path, push);
    }
}

fn validate_ranges(flow: &FlowDef, base: &str, push: &mut impl FnMut(String, String)) {
    let mut keys = HashSet::from(["full".to_owned()]);
    for (ri, range) in flow.ranges.iter().enumerate() {
        let rb = format!("{base}.ranges[{ri}]");
        if !valid_key(&range.key) {
            push(
                format!("{rb}.key"),
                "运行范围标识需以小写字母开头，仅含小写字母、数字和下划线".into(),
            );
        }
        if range.key == "full" || !keys.insert(range.key.clone()) {
            push(
                format!("{rb}.key"),
                "运行范围标识重复或使用了保留键 full".into(),
            );
        }
        if range.name.trim().is_empty() {
            push(format!("{rb}.name"), "运行范围名称不能为空".into());
        }
        if let Some(input) = &range.input
            && !flow
                .nodes
                .iter()
                .any(|node| node.views.iter().any(|grant| grant.view == input.view))
        {
            push(
                format!("{rb}.input.view"),
                format!("局部范围输入视图未被任何节点授权：{}", input.view),
            );
        }
        let node_keys: HashSet<&str> = range.node_keys.iter().map(String::as_str).collect();
        if range.node_keys.is_empty() {
            push(format!("{rb}.node_keys"), "运行范围至少需要一个节点".into());
        }
        let mut seen = HashSet::new();
        for key in &range.node_keys {
            if !seen.insert(key.as_str()) {
                push(format!("{rb}.node_keys"), format!("范围内节点重复：{key}"));
            }
            if !flow.nodes.iter().any(|node| node.key == *key) {
                push(
                    format!("{rb}.node_keys"),
                    format!("范围内节点不存在：{key}"),
                );
            }
        }
        if !flow.nodes.iter().any(|node| node.key == range.start) {
            push(format!("{rb}.start"), "入口节点不存在".into());
        } else if !node_keys.contains(range.start.as_str()) {
            push(format!("{rb}.start"), "入口节点必须在范围内".into());
        }
        if range.exits.is_empty() {
            push(format!("{rb}.exits"), "局部范围至少需要一个出口".into());
        }
        let mut exit_seen = HashSet::new();
        for (ei, exit) in range.exits.iter().enumerate() {
            let eb = format!("{rb}.exits[{ei}]");
            if !node_keys.contains(exit.node.as_str()) {
                push(
                    format!("{eb}.node"),
                    format!("出口节点不在范围内：{}", exit.node),
                );
            }
            let Some(node) = flow.nodes.iter().find(|node| node.key == exit.node) else {
                push(
                    format!("{eb}.node"),
                    format!("出口节点不存在：{}", exit.node),
                );
                continue;
            };
            if !ACTIONS.contains(&exit.action.as_str())
                || !matches!(exit.action.as_str(), "submit" | "approve")
            {
                push(
                    format!("{eb}.action"),
                    "出口完成动作只能是提交或通过".into(),
                );
            }
            if !node
                .views
                .iter()
                .any(|grant| grant.actions.contains(&exit.action))
            {
                push(
                    format!("{eb}.action"),
                    format!("节点 {} 未授权完成动作 {}", exit.node, exit.action),
                );
            }
            if !exit_seen.insert((exit.node.clone(), exit.action.clone())) {
                push(eb.clone(), "出口重复".into());
            }
        }
        // Every declared node must be reachable from the range start using the
        // configured edges (including explicit returns) that stay in range.
        let mut reachable = HashSet::new();
        let mut queue = VecDeque::new();
        if node_keys.contains(range.start.as_str()) {
            reachable.insert(range.start.as_str());
            queue.push_back(range.start.as_str());
        }
        while let Some(current) = queue.pop_front() {
            for edge in flow.edges.iter().filter(|edge| edge.from == current) {
                if node_keys.contains(edge.to.as_str()) && reachable.insert(edge.to.as_str()) {
                    queue.push_back(edge.to.as_str());
                }
            }
        }
        for key in &range.node_keys {
            if !reachable.contains(key.as_str()) {
                push(
                    format!("{rb}.node_keys"),
                    format!("范围内节点不可达：{key}"),
                );
            }
        }
        for exit in &range.exits {
            if !reachable.contains(exit.node.as_str()) {
                push(format!("{rb}.exits"), format!("出口不可达：{}", exit.node));
            }
        }
        // A local run must not cut a required parallel branch or leave a join
        // waiting for a dependency that it deliberately excluded.
        for node in flow
            .nodes
            .iter()
            .filter(|node| node_keys.contains(node.key.as_str()))
        {
            let has_continuing_action = node
                .views
                .iter()
                .flat_map(|grant| grant.actions.iter())
                .filter(|action| matches!(action.as_str(), "submit" | "approve"))
                .any(|action| {
                    !range
                        .exits
                        .iter()
                        .any(|exit| exit.node == node.key && exit.action == *action)
                });
            if !has_continuing_action {
                continue;
            }
            for edge in flow
                .edges
                .iter()
                .filter(|edge| edge.from == node.key && edge.kind == "parallel")
            {
                if !node_keys.contains(edge.to.as_str()) {
                    push(
                        format!("{rb}.node_keys"),
                        format!("并行分支被截断：{} → {}", node.key, edge.to),
                    );
                }
            }
            if node.join {
                for edge in flow
                    .edges
                    .iter()
                    .filter(|edge| edge.to == node.key && edge.kind != "return")
                {
                    if !node_keys.contains(edge.from.as_str()) {
                        push(
                            format!("{rb}.node_keys"),
                            format!("汇合依赖不在范围内：{} → {}", edge.from, node.key),
                        );
                    }
                }
            }
        }
        // A continuing action that is not an exit must stay inside the range;
        // otherwise a local run would silently leak into nodes it does not own.
        for node in flow
            .nodes
            .iter()
            .filter(|node| node_keys.contains(node.key.as_str()))
        {
            let continuing: Vec<&String> = node
                .views
                .iter()
                .flat_map(|grant| grant.actions.iter())
                .filter(|action| matches!(action.as_str(), "submit" | "approve"))
                .collect();
            for action in continuing {
                let is_exit = range
                    .exits
                    .iter()
                    .any(|exit| exit.node == node.key && exit.action == *action);
                if is_exit {
                    continue;
                }
                let in_range_next = flow.edges.iter().any(|edge| {
                    edge.from == node.key
                        && edge.kind != "return"
                        && edge.to != node.key
                        && node_keys.contains(edge.to.as_str())
                });
                if !in_range_next {
                    push(
                        format!("{rb}.node_keys"),
                        format!(
                            "节点 {} 的动作 {} 未声明出口，且范围内没有合法后继",
                            node.key, action
                        ),
                    );
                }
            }
        }
    }
}

fn validate_range_io(
    def: &TemplateDef,
    flow: &FlowDef,
    base: &str,
    push: &mut impl FnMut(String, String),
) {
    for (ri, range) in flow.ranges.iter().enumerate() {
        let rb = format!("{base}.ranges[{ri}]");
        if let Some(preconditions) = range.preconditions.as_ref()
            && !preconditions.is_null()
            && !preconditions.as_object().is_some_and(Map::is_empty)
        {
            let view = range
                .input
                .as_ref()
                .and_then(|input| def.views.iter().find(|view| view.key == input.view));
            match view {
                Some(view) => {
                    validate_conditions(preconditions, view, &format!("{rb}.preconditions"), push)
                }
                None => push(
                    format!("{rb}.preconditions"),
                    "运行范围的前置条件需要有效的输入视图".into(),
                ),
            }
        }
        let Some(result) = range.result.as_ref() else {
            continue;
        };
        if result.is_null() {
            continue;
        }
        let updates: Vec<&Value> = match result {
            Value::Array(items) => items.iter().collect(),
            Value::Object(map) => match map.get("updates") {
                Some(Value::Array(items)) => items.iter().collect(),
                Some(_) => {
                    push(
                        format!("{rb}.result.updates"),
                        "结果写回映射的 updates 必须是数组".into(),
                    );
                    continue;
                }
                None => vec![result],
            },
            _ => {
                push(
                    format!("{rb}.result"),
                    "结果写回映射必须是对象或数组".into(),
                );
                continue;
            }
        };
        for (ui, update) in updates.iter().enumerate() {
            let ub = format!("{rb}.result[{ui}]");
            let Some(map) = update.as_object() else {
                push(ub.clone(), "结果写回项必须是对象".into());
                continue;
            };
            if let Some(action) = map.get("action").and_then(Value::as_str)
                && !matches!(action, "submit" | "approve")
            {
                push(
                    format!("{ub}.action"),
                    "结果写回动作只能是提交或通过".into(),
                );
            }
            let Some(view_key) = map.get("view").and_then(Value::as_str) else {
                push(format!("{ub}.view"), "结果写回项缺少视图".into());
                continue;
            };
            let Some(view) = def.views.iter().find(|view| view.key == view_key) else {
                push(
                    format!("{ub}.view"),
                    format!("结果写回视图不存在：{view_key}"),
                );
                continue;
            };
            let writable = flow
                .nodes
                .iter()
                .filter(|node| range.node_keys.contains(&node.key))
                .any(|node| {
                    node.views.iter().any(|grant| {
                        grant.view == view_key && grant.actions.iter().any(|a| a == "update")
                    })
                });
            if !writable {
                push(
                    format!("{ub}.view"),
                    format!("结果写回视图未被范围内节点授权修改：{view_key}"),
                );
            }
            let Some(field_key) = map.get("field").and_then(Value::as_str) else {
                push(format!("{ub}.field"), "结果写回项缺少字段".into());
                continue;
            };
            let Some(field) = view
                .fields
                .iter()
                .find(|field| field.key == field_key && !field.system)
            else {
                push(
                    format!("{ub}.field"),
                    format!("结果写回只能写入自定义字段：{field_key}"),
                );
                continue;
            };
            let Some(value) = map.get("value") else {
                push(format!("{ub}.value"), "结果写回项缺少值".into());
                continue;
            };
            if let Some(message) = field_value_error(field, value) {
                push(format!("{ub}.value"), message);
            }
            if let Some(record_id) = map.get("record_id").and_then(Value::as_str)
                && Uuid::parse_str(record_id).is_err()
            {
                push(format!("{ub}.record_id"), "结果写回记录标识无效".into());
            }
        }
    }
}

pub fn validate_workflow(def: &TemplateDef) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut push = |path: String, message: String| {
        errors.push(ValidationError { path, message });
    };
    let view_keys: HashSet<&str> = def.views.iter().map(|v| v.key.as_str()).collect();
    let all_flow_keys: HashSet<&str> = def.flows.iter().map(|f| f.key.as_str()).collect();
    let mut agent_role_keys: HashSet<String> = HashSet::new();
    for (ri, role) in def.agent_roles.iter().enumerate() {
        let rb = format!("agent_roles[{ri}]");
        if !valid_key(&role.key) {
            push(
                format!("{rb}.key"),
                "职责标识需以小写字母开头，仅含小写字母、数字和下划线".into(),
            );
        }
        if !agent_role_keys.insert(role.key.clone()) {
            push(format!("{rb}.key"), "职责标识重复".into());
        }
        if role.name.trim().is_empty() {
            push(format!("{rb}.name"), "职责名称不能为空".into());
        }
    }
    if def
        .flows
        .iter()
        .enumerate()
        .any(|(i, f)| f.reusable != (i > 0))
    {
        push(
            "flows".into(),
            "模板首项应为主流程，后续流程必须声明为可复用子流程".into(),
        );
    }
    let mut flow_keys = HashSet::new();
    for (fi, flow) in def.flows.iter().enumerate() {
        let base = format!("flows[{fi}]");
        if !valid_key(&flow.key) {
            push(
                format!("{base}.key"),
                "流程标识需以小写字母开头，仅含小写字母、数字和下划线".into(),
            );
        }
        if !flow_keys.insert(flow.key.clone()) {
            push(format!("{base}.key"), "流程标识重复".into());
        }
        if flow.name.trim().is_empty() {
            push(format!("{base}.name"), "流程名称不能为空".into());
        }
        let mut node_keys = HashSet::new();
        for (ni, node) in flow.nodes.iter().enumerate() {
            let nb = format!("{base}.nodes[{ni}]");
            if !valid_key(&node.key) {
                push(
                    format!("{nb}.key"),
                    "节点标识需以小写字母开头，仅含小写字母、数字和下划线".into(),
                );
            }
            if !node_keys.insert(node.key.clone()) {
                push(format!("{nb}.key"), "节点标识重复".into());
            }
            if node.name.trim().is_empty() {
                push(format!("{nb}.name"), "节点名称不能为空".into());
            }
            if node.views.is_empty() {
                push(format!("{nb}.views"), "节点必须至少选择一个视图".into());
            }
            for (gi, grant) in node.views.iter().enumerate() {
                let gb = format!("{nb}.views[{gi}]");
                if !view_keys.contains(grant.view.as_str()) {
                    push(format!("{gb}.view"), format!("视图不存在：{}", grant.view));
                }
                if grant.actions.is_empty() {
                    push(format!("{gb}.actions"), "每个视图至少要选择一项权限".into());
                }
                for action in &grant.actions {
                    if !ACTIONS.contains(&action.as_str()) {
                        push(
                            format!("{gb}.actions"),
                            format!("未知的节点视图权限：{action}"),
                        );
                    }
                }
                if !["all", "input", "own"].contains(&grant.scope.as_str()) {
                    push(
                        format!("{gb}.scope"),
                        "记录范围只能是全部、流程关联或本人创建".into(),
                    );
                }
            }
            match &node.executor {
                None => push(format!("{nb}.executor"), "节点缺少执行者".into()),
                Some(exec) => match exec.kind.as_str() {
                    "role" => {
                        let role = exec.role.as_deref().unwrap_or("");
                        if !ROLES.contains(&role) {
                            push(format!("{nb}.executor.role"), "执行角色无效".into());
                        }
                    }
                    "person" => {
                        if exec.membership_id.is_none() {
                            push(
                                format!("{nb}.executor.membership_id"),
                                "请选择执行人员".into(),
                            );
                        }
                    }
                    "agent" => {
                        let agent = exec.agent.as_deref().unwrap_or("").trim();
                        let role_key = exec.role_key.as_deref().unwrap_or("").trim();
                        if agent.is_empty() && role_key.is_empty() {
                            push(
                                format!("{nb}.executor.agent"),
                                "请选择执行智能体，或声明模板职责".into(),
                            );
                        }
                        if !role_key.is_empty() && !agent_role_keys.contains(role_key) {
                            push(
                                format!("{nb}.executor.role_key"),
                                format!("职责不存在：{role_key}"),
                            );
                        }
                    }
                    other => push(
                        format!("{nb}.executor.type"),
                        format!("未知的执行者类型：{other}"),
                    ),
                },
            }
            for (ci, capability) in node.required_capabilities.iter().enumerate() {
                if !super::agent_access::KNOWN_CAPABILITIES.contains(&capability.as_str()) {
                    push(
                        format!("{nb}.required_capabilities[{ci}]"),
                        format!("未知能力：{capability}"),
                    );
                }
            }
            if !["direct", "claim", "countersign"].contains(&node.mode.as_str()) {
                push(format!("{nb}.mode"), "办理方式无效".into());
            }
            if node.mode != "direct" && node.executor.as_ref().is_some_and(|e| e.kind != "role") {
                push(format!("{nb}.mode"), "认领和会签只适用于角色执行者".into());
            }
            if let Some(hours) = node.due_hours
                && hours <= 0
            {
                push(format!("{nb}.due_hours"), "期限小时数必须大于 0".into());
            }
            if let Some(days) = node.plan_days
                && !(1..=365).contains(&days)
            {
                push(
                    format!("{nb}.plan_days"),
                    "计划默认工期必须是 1 到 365 个工作日".into(),
                );
            }
            if let Some(role) = node.plan_role.as_deref()
                && !ROLES.contains(&role)
            {
                push(format!("{nb}.plan_role"), "计划责任角色无效".into());
            }
            for (mi, map) in node.maps.iter().enumerate() {
                let mb = format!("{nb}.maps[{mi}]");
                if !view_keys.contains(map.view.as_str()) {
                    push(
                        format!("{mb}.view"),
                        format!("映射目标视图不存在：{}", map.view),
                    );
                }
                if !view_keys.contains(map.from_view.as_str()) {
                    push(
                        format!("{mb}.from_view"),
                        format!("映射来源视图不存在：{}", map.from_view),
                    );
                }
                if map.view == map.from_view {
                    push(
                        format!("{mb}.view"),
                        "映射目标视图不能与来源视图相同".into(),
                    );
                }
                if let Some(view) = def.views.iter().find(|view| view.key == map.view) {
                    match view.fields.iter().find(|field| field.key == map.ref_field) {
                        Some(field)
                            if field.kind == "record"
                                && field.ref_view.as_deref() == Some(map.from_view.as_str()) => {}
                        Some(_) => push(
                            format!("{mb}.ref_field"),
                            format!(
                                "映射引用字段 {} 必须是引用来源视图 {} 的记录字段",
                                map.ref_field, map.from_view
                            ),
                        ),
                        None => push(
                            format!("{mb}.ref_field"),
                            format!("映射引用字段不存在：{}", map.ref_field),
                        ),
                    }
                    for (key, value) in &map.fields {
                        if *key == map.ref_field {
                            push(
                                format!("{mb}.fields.{key}"),
                                "映射字段不能覆盖引用字段".into(),
                            );
                            continue;
                        }
                        match view.fields.iter().find(|field| field.key == *key) {
                            Some(field) if !field.system => {
                                if let Some(message) = field_value_error(field, value) {
                                    push(format!("{mb}.fields.{key}"), message);
                                }
                            }
                            Some(_) => push(
                                format!("{mb}.fields.{key}"),
                                "映射只能设置自定义字段".into(),
                            ),
                            None => push(
                                format!("{mb}.fields.{key}"),
                                format!("映射字段不存在：{key}"),
                            ),
                        }
                    }
                }
                if !node.views.iter().any(|grant| {
                    grant.view == map.view && grant.actions.iter().any(|action| action == "create")
                }) {
                    push(
                        format!("{mb}.view"),
                        format!("节点没有视图 {} 的新增权限，不能自动映射记录", map.view),
                    );
                }
            }
        }
        if flow.nodes.is_empty() {
            push(format!("{base}.nodes"), "流程至少需要一个节点".into());
        }
        let start = flow
            .start
            .clone()
            .or_else(|| flow.nodes.first().map(|n| n.key.clone()));
        match &start {
            Some(key) if node_keys.contains(key) => {}
            Some(_) => push(format!("{base}.start"), "流程起始节点不存在".into()),
            None => {}
        }
        if let Some(input) = &flow.input
            && !view_keys.contains(input.view.as_str())
        {
            push(format!("{base}.input.view"), "流程输入视图不存在".into());
        }
        let mut has_edge = false;
        let mut seen_edges = HashSet::new();
        for (ei, edge) in flow.edges.iter().enumerate() {
            let eb = format!("{base}.edges[{ei}]");
            if !node_keys.contains(&edge.from) {
                push(
                    format!("{eb}.from"),
                    format!("连线起点不存在：{}", edge.from),
                );
            }
            if !node_keys.contains(&edge.to) {
                push(format!("{eb}.to"), format!("连线终点不存在：{}", edge.to));
            }
            if ![
                "normal",
                "default",
                "return",
                "condition",
                "parallel",
                "wait",
                "subflow",
            ]
            .contains(&edge.kind.as_str())
            {
                push(
                    format!("{eb}.kind"),
                    "连线类型只能是普通、默认、退回、条件、并行、等待或子流程".into(),
                );
            }
            if edge.kind == "condition" && edge.condition.is_none() {
                push(format!("{eb}.condition"), "条件连线必须配置条件".into());
            }
            if edge.kind == "wait" && edge.wait.is_none() {
                push(format!("{eb}.wait"), "等待连线必须配置等待说明".into());
            }
            if edge.kind == "subflow" {
                match edge.subflow.as_deref() {
                    None => push(
                        format!("{eb}.subflow"),
                        "子流程连线必须选择目标流程或局部范围".into(),
                    ),
                    Some(key) if !all_flow_keys.contains(key) => {
                        push(format!("{eb}.subflow"), format!("子流程不存在：{key}"))
                    }
                    Some(key) if key == flow.key => match edge.subflow_range.as_deref() {
                        None => push(
                            format!("{eb}.subflow_range"),
                            "调用本图局部范围时需要指定范围".into(),
                        ),
                        Some(range_key)
                            if range_key == flow.key
                                || !flow.ranges.iter().any(|range| range.key == range_key) =>
                        {
                            push(
                                format!("{eb}.subflow_range"),
                                format!("局部范围不存在：{range_key}"),
                            )
                        }
                        Some(_) => {}
                    },
                    Some(_) => {
                        if let Some(range_key) = &edge.subflow_range {
                            push(
                                format!("{eb}.subflow_range"),
                                format!("跨流程调用不能指定局部范围：{range_key}"),
                            );
                        }
                    }
                }
            }
            if let Some(policy) = edge.on_cancel.as_deref()
                && !["block", "retry", "cancel"].contains(&policy)
            {
                push(
                    format!("{eb}.on_cancel"),
                    "取消处理策略只能是阻塞、补办或终止".into(),
                );
            }
            if let Some(wait) = &edge.wait {
                if !["person", "credential", "external", "subtask"].contains(&wait.kind.as_str()) {
                    push(
                        format!("{eb}.wait.kind"),
                        "等待类型只能是人员、凭证、外部依赖或子任务".into(),
                    );
                }
                if wait.kind == "person" && wait.follower_membership_id.is_none() {
                    push(
                        format!("{eb}.wait.follower_membership_id"),
                        "等待人员需要指定跟进人".into(),
                    );
                }
                if wait.due_hours.is_some_and(|hours| hours <= 0) {
                    push(
                        format!("{eb}.wait.due_hours"),
                        "预计解除时间必须大于 0 小时".into(),
                    );
                }
            }
            if edge.from == edge.to {
                push(format!("{eb}.to"), "连线不能指向自身".into());
            }
            if !seen_edges.insert((edge.from.clone(), edge.to.clone(), edge.kind.clone())) {
                push(eb, "存在重复连线".into());
            }
            has_edge = true;
        }
        let range_exit_nodes: HashSet<&str> = flow
            .ranges
            .iter()
            .flat_map(|range| range.exits.iter().map(|exit| exit.node.as_str()))
            .collect();
        for node in &flow.nodes {
            let normal_edges: Vec<&EdgeDef> = flow
                .edges
                .iter()
                .filter(|e| e.from == node.key && e.kind != "return")
                .collect();
            if !node.terminal
                && normal_edges.is_empty()
                && !range_exit_nodes.contains(node.key.as_str())
            {
                push(
                    format!("{base}.nodes.{}", node.key),
                    "非终止节点缺少出口分支".into(),
                );
            }
            if node.terminal && !normal_edges.is_empty() {
                push(
                    format!("{base}.nodes.{}", node.key),
                    "终止节点不能配置普通出口".into(),
                );
            }
            let has_parallel = normal_edges.iter().any(|e| e.kind == "parallel");
            if has_parallel && normal_edges.iter().any(|e| e.kind != "parallel") {
                push(
                    format!("{base}.nodes.{}", node.key),
                    "并行连线不能与普通、条件或默认连线混用".into(),
                );
            }
            if !has_parallel
                && normal_edges.len() > 1
                && !normal_edges.iter().any(|e| e.kind == "default")
            {
                push(
                    format!("{base}.nodes.{}", node.key),
                    "多出口节点需要配置默认去向".into(),
                );
            }
            if !has_parallel
                && normal_edges.iter().any(|e| e.kind == "condition")
                && !normal_edges.iter().any(|e| e.kind == "default")
            {
                push(
                    format!("{base}.nodes.{}", node.key),
                    "条件分支需要配置默认去向".into(),
                );
            }
            if node.join
                && !flow
                    .edges
                    .iter()
                    .any(|e| e.to == node.key && e.kind != "return")
            {
                push(
                    format!("{base}.nodes.{}", node.key),
                    "汇合节点缺少入线".into(),
                );
            }
        }
        if !has_edge && flow.nodes.len() > 1 {
            push(format!("{base}.edges"), "多节点流程缺少连线".into());
        }
        if let Some(start_key) = &start {
            let mut reachable = HashSet::new();
            let mut queue = VecDeque::new();
            if node_keys.contains(start_key) {
                reachable.insert(start_key.clone());
                queue.push_back(start_key.clone());
            }
            // Local ranges are explicit alternative entries into the same graph.
            for range in &flow.ranges {
                if node_keys.contains(&range.start) && reachable.insert(range.start.clone()) {
                    queue.push_back(range.start.clone());
                }
            }
            while let Some(current) = queue.pop_front() {
                for edge in flow.edges.iter().filter(|e| e.from == current) {
                    if reachable.insert(edge.to.clone()) {
                        queue.push_back(edge.to.clone());
                    }
                    if let Some(range_key) = &edge.subflow_range
                        && let Some(range) =
                            flow.ranges.iter().find(|range| range.key == *range_key)
                        && reachable.insert(range.start.clone())
                    {
                        queue.push_back(range.start.clone());
                    }
                }
            }
            for node in &flow.nodes {
                if !reachable.contains(&node.key) {
                    push(format!("{base}.nodes.{}", node.key), "节点不可达".into());
                }
            }
        }
        // Non-return edges must not form a cycle.
        let mut visiting = HashSet::new();
        let mut visited = HashSet::new();
        fn cycle(
            key: &str,
            flow: &FlowDef,
            visiting: &mut HashSet<String>,
            visited: &mut HashSet<String>,
        ) -> bool {
            if visiting.contains(key) {
                return true;
            }
            if visited.contains(key) {
                return false;
            }
            visiting.insert(key.to_owned());
            for edge in flow
                .edges
                .iter()
                .filter(|e| e.from == key && e.kind != "return")
            {
                if cycle(&edge.to, flow, visiting, visited) {
                    return true;
                }
            }
            visiting.remove(key);
            visited.insert(key.to_owned());
            false
        }
        let mut has_cycle = false;
        for node in &flow.nodes {
            if cycle(&node.key, flow, &mut visiting, &mut visited) {
                has_cycle = true;
                break;
            }
        }
        if has_cycle {
            push(format!("{base}.edges"), "普通连线不能形成循环".into());
        }
        validate_ranges(flow, &base, &mut push);
        validate_range_io(def, flow, &base, &mut push);
    }

    // Build the call graph over (flow, range) pairs so a local range can call
    // another range on the same graph without being mistaken for recursion.
    let mut subflow_targets: HashMap<String, Vec<String>> = HashMap::new();
    for flow in &def.flows {
        let mut scopes: Vec<Option<&str>> = vec![None];
        scopes.extend(flow.ranges.iter().map(|range| Some(range.key.as_str())));
        for scope in scopes {
            let source_nodes: Option<HashSet<&str>> = scope.map(|key| {
                flow.ranges
                    .iter()
                    .find(|range| range.key == key)
                    .map(|range| range.node_keys.iter().map(String::as_str).collect())
                    .unwrap_or_default()
            });
            let source = format!("{}#{}", flow.key, scope.unwrap_or(FULL_RANGE));
            for edge in &flow.edges {
                if edge.kind != "subflow"
                    || source_nodes
                        .as_ref()
                        .is_some_and(|nodes| !nodes.contains(edge.from.as_str()))
                {
                    continue;
                }
                let Some(target) = edge.subflow.as_deref() else {
                    continue;
                };
                let target_key = if target == flow.key {
                    format!(
                        "{}#{}",
                        target,
                        edge.subflow_range.as_deref().unwrap_or(FULL_RANGE)
                    )
                } else {
                    format!("{target}#{}", FULL_RANGE)
                };
                subflow_targets
                    .entry(source.clone())
                    .or_default()
                    .push(target_key);
            }
            // An agent node whose definition is allowed to use start_flow can
            // trigger any agent rule that names it. Include those edges in the
            // same call graph so cross-range recursion is rejected statically.
            let agent_ids: HashSet<&str> = flow
                .nodes
                .iter()
                .filter(|node| {
                    source_nodes
                        .as_ref()
                        .is_none_or(|nodes| nodes.contains(node.key.as_str()))
                })
                .filter_map(|node| {
                    node.executor.as_ref().and_then(|executor| {
                        (executor.kind == "agent")
                            .then_some(executor.agent.as_deref())
                            .flatten()
                    })
                })
                .collect();
            if !agent_ids.is_empty() {
                for trigger in &def.triggers {
                    if trigger.kind != "agent" || !trigger.enabled {
                        continue;
                    }
                    if !trigger
                        .agents
                        .iter()
                        .any(|agent| agent_ids.contains(agent.as_str()))
                    {
                        continue;
                    }
                    let target_key = format!("{}#{}", trigger.target_flow, trigger.range_key);
                    subflow_targets
                        .entry(source.clone())
                        .or_default()
                        .push(target_key);
                }
            }
        }
    }
    fn flow_cycle(
        node: &str,
        map: &HashMap<String, Vec<String>>,
        visiting: &mut HashSet<String>,
        visited: &mut HashSet<String>,
    ) -> bool {
        if visiting.contains(node) {
            return true;
        }
        if visited.contains(node) {
            return false;
        }
        visiting.insert(node.to_owned());
        if let Some(targets) = map.get(node) {
            for target in targets {
                if flow_cycle(target, map, visiting, visited) {
                    return true;
                }
            }
        }
        visiting.remove(node);
        visited.insert(node.to_owned());
        false
    }
    let mut calls: Vec<String> = subflow_targets.keys().cloned().collect();
    calls.sort();
    for call in calls {
        if flow_cycle(
            &call,
            &subflow_targets,
            &mut HashSet::new(),
            &mut HashSet::new(),
        ) {
            push(
                "flows".into(),
                "子流程、局部范围或智能体触发不能形成循环".into(),
            );
            break;
        }
    }

    let mut trigger_keys = HashSet::new();
    for (ti, trigger) in def.triggers.iter().enumerate() {
        let base = format!("triggers[{ti}]");
        if !valid_key(&trigger.key) {
            push(
                format!("{base}.key"),
                "触发规则标识需以小写字母开头，仅含小写字母、数字和下划线".into(),
            );
        }
        if !trigger_keys.insert(trigger.key.clone()) {
            push(format!("{base}.key"), "触发规则标识重复".into());
        }
        if !flow_keys.contains(&trigger.target_flow) {
            push(
                format!("{base}.target_flow"),
                format!("目标流程不存在：{}", trigger.target_flow),
            );
        } else if let Some(flow) = def
            .flows
            .iter()
            .find(|flow| flow.key == trigger.target_flow)
            && trigger.range_key != FULL_RANGE
            && !flow
                .ranges
                .iter()
                .any(|range| range.key == trigger.range_key)
        {
            push(
                format!("{base}.range_key"),
                format!("运行范围不存在：{}", trigger.range_key),
            );
        }
        match trigger.kind.as_str() {
            "manual" => {
                if trigger.roles.is_empty() && trigger.members.is_empty() {
                    push(
                        format!("{base}.roles"),
                        "手动触发需要配置可发起角色或人员".into(),
                    );
                }
                for role in &trigger.roles {
                    if !ROLES.contains(&role.as_str()) {
                        push(format!("{base}.roles"), format!("未知角色：{role}"));
                    }
                }
                for view in &trigger.views {
                    if !view_keys.contains(view.as_str()) {
                        push(format!("{base}.views"), format!("入口视图不存在：{view}"));
                    }
                }
            }
            "agent" => {
                if trigger.agents.is_empty() {
                    push(format!("{base}.agents"), "智能体触发需要指定智能体".into());
                }
            }
            "event" => {
                if trigger
                    .source_view
                    .as_deref()
                    .is_none_or(|v| !view_keys.contains(v))
                {
                    push(format!("{base}.source_view"), "事件来源视图不存在".into());
                }
                if trigger.event.as_deref().is_none_or(|e| e.trim().is_empty()) {
                    push(format!("{base}.event"), "请选择事件类型".into());
                }
                if trigger.event.as_deref() == Some("field_change")
                    && !trigger
                        .conditions
                        .as_ref()
                        .is_some_and(condition_has_change)
                {
                    push(
                        format!("{base}.event"),
                        "指定字段变化需要配置 changed 或 changed_from_to 条件".into(),
                    );
                }
            }
            other => push(format!("{base}.type"), format!("未知触发方式：{other}")),
        }
        if let Some(conditions) = &trigger.conditions
            && !conditions.is_null()
        {
            let view_key = trigger.source_view.clone().or_else(|| {
                def.flows
                    .iter()
                    .find(|flow| flow.key == trigger.target_flow)
                    .and_then(|flow| {
                        if trigger.range_key == FULL_RANGE {
                            flow.input.as_ref()
                        } else {
                            flow.ranges
                                .iter()
                                .find(|range| range.key == trigger.range_key)
                                .and_then(|range| range.input.as_ref())
                                .or(flow.input.as_ref())
                        }
                        .map(|input| input.view.clone())
                    })
            });
            if let Some(view) = view_key
                .as_deref()
                .and_then(|key| def.views.iter().find(|view| view.key == key))
            {
                validate_conditions(conditions, view, &format!("{base}.conditions"), &mut push);
            }
        }
    }
    // Static check for event-trigger recursion: a flow started by an event
    // must not be able to write records back into a view whose save event
    // triggers another flow, eventually looping back to the same view.
    let mut event_writes: HashMap<String, Vec<String>> = HashMap::new();
    for trigger in &def.triggers {
        if trigger.kind != "event" || !trigger.enabled {
            continue;
        }
        let Some(source) = trigger.source_view.as_deref() else {
            continue;
        };
        let Some(flow) = def
            .flows
            .iter()
            .find(|flow| flow.key == trigger.target_flow)
        else {
            continue;
        };
        let range_nodes: Option<HashSet<&str>> = if trigger.range_key == FULL_RANGE {
            None
        } else {
            flow.ranges
                .iter()
                .find(|range| range.key == trigger.range_key)
                .map(|range| range.node_keys.iter().map(String::as_str).collect())
        };
        for node in &flow.nodes {
            if range_nodes
                .as_ref()
                .is_some_and(|nodes| !nodes.contains(node.key.as_str()))
            {
                continue;
            }
            for grant in &node.views {
                if grant
                    .actions
                    .iter()
                    .any(|action| action == "create" || action == "update")
                {
                    event_writes
                        .entry(source.to_owned())
                        .or_default()
                        .push(grant.view.clone());
                }
            }
        }
    }
    let mut reported = HashSet::new();
    for (index, trigger) in def.triggers.iter().enumerate() {
        if trigger.kind != "event" || !trigger.enabled {
            continue;
        }
        let Some(source) = trigger.source_view.as_deref() else {
            continue;
        };
        if !reported.insert(source.to_owned()) {
            continue;
        }
        let mut stack = event_writes.get(source).cloned().unwrap_or_default();
        let mut visited = HashSet::new();
        let mut recursive = false;
        while let Some(view) = stack.pop() {
            if view == source {
                recursive = true;
                break;
            }
            if !visited.insert(view.clone()) {
                continue;
            }
            if let Some(next) = event_writes.get(&view) {
                stack.extend(next.iter().cloned());
            }
        }
        if recursive {
            push(
                format!("triggers[{index}]"),
                format!("事件触发存在递归风险：流程可写回触发来源视图 {source}"),
            );
        }
    }
    errors
}

pub(super) fn default_event_data(view: &ViewDef) -> Map<String, Value> {
    let mut map = Map::new();
    for field in &view.fields {
        if !field.system
            && let Some(default) = &field.default
        {
            map.insert(field.key.clone(), default.clone());
        }
    }
    map.insert("title".into(), Value::String(String::new()));
    map.insert("body".into(), Value::String(String::new()));
    map.insert("status".into(), Value::String("draft".into()));
    map
}

pub(super) fn event_data(
    data: &Map<String, Value>,
    title: &str,
    body: &str,
    status: &str,
) -> Map<String, Value> {
    let mut map = data.clone();
    map.insert("title".into(), Value::String(title.into()));
    map.insert("body".into(), Value::String(body.into()));
    map.insert("status".into(), Value::String(status.into()));
    map
}

fn field_value(map: &Map<String, Value>, view: &ViewDef, key: &str) -> Value {
    if let Some(value) = map.get(key) {
        return value.clone();
    }
    view.fields
        .iter()
        .find(|field| field.key == key)
        .and_then(|field| field.default.clone())
        .unwrap_or(Value::Null)
}

fn range_matches(value: &Value, min: Option<&Value>, max: Option<&Value>) -> bool {
    if min.is_none() && max.is_none() {
        return false;
    }
    if let Some(number) = value.as_f64() {
        return min.is_none_or(|m| m.as_f64().is_none_or(|m| number >= m))
            && max.is_none_or(|m| m.as_f64().is_none_or(|m| number <= m));
    }
    if let Some(text) = value.as_str() {
        return min.is_none_or(|m| m.as_str().is_none_or(|m| text >= m))
            && max.is_none_or(|m| m.as_str().is_none_or(|m| text <= m));
    }
    false
}

fn condition_matches(
    condition: &Value,
    view: &ViewDef,
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> bool {
    let Some(object) = condition.as_object() else {
        return false;
    };
    let Some(field) = object.get("field").and_then(Value::as_str) else {
        return false;
    };
    let old_value = field_value(old, view, field);
    let new_value = field_value(new, view, field);
    match object.get("op").and_then(Value::as_str).unwrap_or("") {
        "eq" | "equals" => object
            .get("value")
            .or_else(|| object.get("to"))
            .is_some_and(|target| target == &new_value),
        "contains" => {
            let Some(target) = object.get("value").or_else(|| object.get("to")) else {
                return false;
            };
            match &new_value {
                Value::String(text) => target
                    .as_str()
                    .is_some_and(|needle| !needle.is_empty() && text.contains(needle)),
                Value::Array(items) => items.iter().any(|item| item == target),
                _ => false,
            }
        }
        "range" => range_matches(&new_value, object.get("min"), object.get("max")),
        "changed_from_to" => {
            if old_value == new_value {
                return false;
            }
            let from_ok = object.get("from").is_none_or(|from| from == &old_value);
            let to_ok = object.get("to").is_none_or(|to| to == &new_value);
            from_ok && to_ok
        }
        "changed" => old_value != new_value,
        "in" => object
            .get("values")
            .and_then(Value::as_array)
            .is_some_and(|values| values.iter().any(|value| value == &new_value)),
        _ => false,
    }
}

pub(super) fn evaluate_conditions(
    conditions: Option<&Value>,
    view: &ViewDef,
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> bool {
    let Some(conditions) = conditions else {
        return true;
    };
    if conditions.is_null() {
        return true;
    }
    if let Some(object) = conditions.as_object() {
        if object.is_empty() {
            return true;
        }
        if object.contains_key("all") || object.contains_key("any") {
            let all_ok = object
                .get("all")
                .and_then(Value::as_array)
                .is_none_or(|items| {
                    items
                        .iter()
                        .all(|item| condition_matches(item, view, old, new))
                });
            let any_ok = object
                .get("any")
                .and_then(Value::as_array)
                .is_none_or(|items| {
                    items
                        .iter()
                        .any(|item| condition_matches(item, view, old, new))
                });
            return all_ok && any_ok;
        }
    }
    condition_matches(conditions, view, old, new)
}

fn condition_has_change(condition: &Value) -> bool {
    let Some(object) = condition.as_object() else {
        return false;
    };
    if object
        .get("op")
        .and_then(Value::as_str)
        .is_some_and(|op| matches!(op, "changed" | "changed_from_to"))
    {
        return true;
    }
    ["all", "any"].iter().any(|key| {
        object
            .get(*key)
            .and_then(Value::as_array)
            .is_some_and(|items| items.iter().any(condition_has_change))
    })
}

pub(super) fn trigger_event_matches(trigger: &TriggerDef, event_kind: &str) -> bool {
    match trigger.event.as_deref() {
        Some("create") => event_kind == "create",
        Some("update") => event_kind == "update",
        Some("save") | Some("any_save") | Some("any") | None => true,
        Some("field_change") => trigger
            .conditions
            .as_ref()
            .is_some_and(condition_has_change),
        Some(_) => false,
    }
}

fn describe_condition(condition: &Value) -> String {
    let field = condition
        .get("field")
        .and_then(Value::as_str)
        .unwrap_or("?");
    let op = condition.get("op").and_then(Value::as_str).unwrap_or("?");
    format!("{field} {op}")
}

/// Explains which conditions of a trigger did not match, for the template
/// designer's preview. Empty means the conditions match.
pub(super) fn unmet_conditions(
    conditions: Option<&Value>,
    view: &ViewDef,
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> Vec<String> {
    let Some(conditions) = conditions else {
        return Vec::new();
    };
    if conditions.is_null() {
        return Vec::new();
    }
    let Some(object) = conditions.as_object() else {
        return vec!["条件组不是对象".into()];
    };
    if object.is_empty() {
        return Vec::new();
    }
    let mut unmet = Vec::new();
    if object.contains_key("all") || object.contains_key("any") {
        if let Some(items) = object.get("all").and_then(Value::as_array) {
            for item in items {
                if !condition_matches(item, view, old, new) {
                    unmet.push(format!("条件未满足：{}", describe_condition(item)));
                }
            }
        }
        if let Some(items) = object.get("any").and_then(Value::as_array)
            && !items.is_empty()
            && !items
                .iter()
                .any(|item| condition_matches(item, view, old, new))
        {
            let described: Vec<String> = items.iter().map(describe_condition).collect();
            unmet.push(format!("任一满足的条件均未满足：{}", described.join("、")));
        }
    } else if !condition_matches(conditions, view, old, new) {
        unmet.push(format!("条件未满足：{}", describe_condition(conditions)));
    }
    unmet
}

fn trigger_matches_event(
    trigger: &TriggerDef,
    view: &ViewDef,
    event_kind: &str,
    old: &Map<String, Value>,
    new: &Map<String, Value>,
) -> bool {
    if trigger.kind != "event" || !trigger.enabled {
        return false;
    }
    trigger_event_matches(trigger, event_kind)
        && evaluate_conditions(trigger.conditions.as_ref(), view, old, new)
}

fn collect_input_value(value: &Value, event_record: Uuid, ids: &mut Vec<Uuid>) {
    if let Some(text) = value.as_str() {
        if text == "$event.record_id" {
            ids.push(event_record);
        } else if let Ok(id) = Uuid::parse_str(text) {
            ids.push(id);
        }
    }
}

fn trigger_record_ids(
    trigger: &TriggerDef,
    event_record: Uuid,
    flow: &FlowDef,
    range_key: &str,
) -> Vec<Uuid> {
    let mut ids = Vec::new();
    if let Some(Value::Object(map)) = trigger.inputs.as_ref() {
        for value in map.values() {
            match value {
                Value::Array(items) => {
                    for item in items {
                        collect_input_value(item, event_record, &mut ids);
                    }
                }
                other => collect_input_value(other, event_record, &mut ids),
            }
        }
    }
    let range_input = if range_key == FULL_RANGE {
        flow.input.as_ref()
    } else {
        flow.ranges
            .iter()
            .find(|range| range.key == range_key)
            .and_then(|range| range.input.as_ref())
            .or(flow.input.as_ref())
    };
    if ids.is_empty() && range_input.is_some() {
        ids.push(event_record);
    }
    ids.sort();
    ids.dedup();
    ids
}

#[derive(Clone)]
pub(crate) struct RecordEvent {
    pub event_id: Uuid,
    pub project_id: Uuid,
    pub view_key: String,
    pub record_id: Uuid,
    pub kind: String,
    pub old: Map<String, Value>,
    pub new: Map<String, Value>,
}

#[allow(clippy::too_many_arguments)]
async fn apply_event_trigger(
    tx: &mut Tx,
    loaded: &Loaded,
    flow: &FlowDef,
    trigger: &TriggerDef,
    record_ids: &[Uuid],
    inputs: &Map<String, Value>,
    member: Uuid,
    event: &RecordEvent,
) -> Result<()> {
    let receipt: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO event_receipts(tenant_id,project_id,source_view,event_id,trigger_key,record_id)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)
         ON CONFLICT(tenant_id,project_id,trigger_key,event_id) DO NOTHING RETURNING id",
    )
    .bind(event.project_id)
    .bind(&event.view_key)
    .bind(event.event_id)
    .bind(&trigger.key)
    .bind(event.record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(receipt) = receipt else {
        return Ok(());
    };
    let (instance_id, _node, _tasks) = begin_instance(
        tx,
        &loaded.def,
        loaded,
        flow,
        &trigger.range_key,
        Some(&trigger.key),
        "event",
        record_ids,
        inputs,
        member,
        None,
    )
    .await?;
    sqlx::query("UPDATE event_receipts SET instance_id=$1 WHERE id=$2")
        .bind(instance_id)
        .bind(receipt)
        .execute(&mut **tx)
        .await?;
    sqlx::query(
        "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
         VALUES(current_tenant(),$1,'system','flows.start.event',$2,'success',$3)",
    )
    .bind(member)
    .bind(format!(
        "{}/{} flow={} trigger={}",
        event.project_id, instance_id, flow.key, trigger.key
    ))
    .bind(event.event_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(crate) async fn process_record_event(
    pool: &PgPool,
    tenant: Uuid,
    member: Uuid,
    admin: bool,
    event: RecordEvent,
    git_root: &FsPath,
) -> Result<()> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    lock(&mut tx, tenant).await?;
    let Some(loaded) = load(&mut tx, member, admin, event.project_id).await? else {
        tx.commit().await?;
        return Ok(());
    };
    if loaded.row.archived {
        tx.commit().await?;
        return Ok(());
    }
    let Some(view) = view_for(&loaded.def, &event.view_key).cloned() else {
        tx.commit().await?;
        return Ok(());
    };
    let triggers = loaded.def.triggers.clone();
    for trigger in triggers {
        if trigger.kind != "event"
            || trigger.source_view.as_deref() != Some(event.view_key.as_str())
            || !trigger_matches_event(&trigger, &view, &event.kind, &event.old, &event.new)
        {
            continue;
        }
        let Some(flow) = flow_of(&loaded.def, &trigger.target_flow).cloned() else {
            continue;
        };
        let record_ids = trigger_record_ids(&trigger, event.record_id, &flow, &trigger.range_key);
        let inputs = trigger
            .inputs
            .as_ref()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        sqlx::query("SAVEPOINT event_trigger")
            .execute(&mut *tx)
            .await?;
        let result = apply_event_trigger(
            &mut tx,
            &loaded,
            &flow,
            &trigger,
            &record_ids,
            &inputs,
            member,
            &event,
        )
        .await;
        match result {
            Ok(()) => {
                sqlx::query("RELEASE SAVEPOINT event_trigger")
                    .execute(&mut *tx)
                    .await?;
            }
            Err(_) => {
                sqlx::query("ROLLBACK TO SAVEPOINT event_trigger")
                    .execute(&mut *tx)
                    .await?;
                sqlx::query("RELEASE SAVEPOINT event_trigger")
                    .execute(&mut *tx)
                    .await?;
                tracing::error!("event trigger {} could not start its flow", trigger.key);
            }
        }
    }
    run_agent_tasks(&mut tx, event.project_id, &loaded, git_root).await?;
    tx.commit().await?;
    Ok(())
}

pub fn node_of<'a>(flow: &'a FlowDef, key: &str) -> Option<&'a NodeDef> {
    flow.nodes.iter().find(|n| n.key == key)
}

pub(super) fn flow_of<'a>(def: &'a TemplateDef, key: &str) -> Option<&'a FlowDef> {
    def.flows.iter().find(|f| f.key == key)
}

fn executor_allows(exec: &Executor, role: &str, member: Uuid, _admin: bool) -> bool {
    match exec.kind.as_str() {
        "role" => exec
            .role
            .as_deref()
            .is_some_and(|r| r == role || role == "owner"),
        "person" => exec.membership_id == Some(member),
        _ => false,
    }
}

fn claim_allowed(task: &TaskRow, node: &NodeDef, role: &str, member: Uuid, admin: bool) -> bool {
    task.mode == "claim"
        && task.status == "pending"
        && task.assignee_membership_id.is_none()
        && node
            .executor
            .as_ref()
            .is_some_and(|e| executor_allows(e, role, member, admin))
}

fn can_operate(task: &TaskRow, node: &NodeDef, role: &str, member: Uuid, admin: bool) -> bool {
    if !matches!(task.status.as_str(), "pending" | "claimed") {
        return false;
    }
    if task.mode == "claim" {
        return task.assignee_membership_id == Some(member);
    }
    if let Some(assignee) = task.assignee_membership_id {
        return assignee == member;
    }
    node.executor
        .as_ref()
        .is_some_and(|e| executor_allows(e, role, member, admin))
}

fn task_allowed_actions(
    task: &TaskRow,
    node: &NodeDef,
    def: &TemplateDef,
    flow: &FlowDef,
    role: &str,
    member: Uuid,
    admin: bool,
) -> Vec<String> {
    if task.status == "failed" {
        return if matches!(role, "owner" | "editor") {
            vec![
                "takeover".into(),
                "transfer".into(),
                "retry".into(),
                "terminate".into(),
            ]
        } else if task.assignee_membership_id == Some(member) {
            vec!["takeover".into(), "retry".into()]
        } else {
            vec![]
        };
    }
    if !matches!(task.status.as_str(), "pending" | "claimed") {
        return vec![];
    }
    if claim_allowed(task, node, role, member, admin) {
        return vec!["claim".into()];
    }
    if !can_operate(task, node, role, member, admin) {
        return vec![];
    }
    let mut allowed = Vec::new();
    for action in ["submit", "return", "approve"] {
        let node_allows = node.views.iter().any(|grant| {
            grant.actions.iter().any(|a| a == action)
                && view_for(def, &grant.view).is_some_and(|view| has_action(view, role, action))
        });
        if !node_allows {
            continue;
        }
        if action == "return"
            && !flow
                .edges
                .iter()
                .any(|edge| edge.from == node.key && edge.kind == "return")
        {
            continue;
        }
        allowed.push(action.to_string());
    }
    if can_operate(task, node, role, member, admin) {
        allowed.push("transfer".into());
        if matches!(role, "owner" | "editor") {
            allowed.push("terminate".into());
        }
    }
    allowed
}

#[derive(FromRow, Clone)]
pub(super) struct TaskRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub instance_id: Uuid,
    pub node_run_id: Uuid,
    pub node_key: String,
    pub node_name: String,
    pub mode: String,
    pub role: Option<String>,
    pub assignee_membership_id: Option<Uuid>,
    pub status: String,
    pub version: i32,
    pub due_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, Clone)]
struct TaskJoined {
    #[sqlx(flatten)]
    task: TaskRow,
    flow_key: String,
    flow_name: String,
    range_key: String,
    definition: Value,
    assignee_name: Option<String>,
    failure_reason: Option<String>,
}

#[derive(FromRow, Clone)]
struct InstanceRow {
    id: Uuid,
    project_id: Uuid,
    flow_key: String,
    flow_name: String,
    range_key: String,
    range_name: Option<String>,
    definition: Value,
    inputs: Value,
    status: String,
    current_node: Option<String>,
    current_round: i32,
    started_by: Uuid,
    trigger_key: Option<String>,
    trigger_type: String,
    exit_reached: bool,
    blocked_reason: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
}

fn flow_from_instance(instance: &InstanceRow) -> Result<FlowDef> {
    serde_json::from_value(instance.definition.clone()).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "流程实例定义无法解析",
        )
    })
}

type InstanceStateRow = (
    String,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<String>,
    bool,
);

async fn reload_instance(tx: &mut Tx, instance: &mut InstanceRow) -> Result<()> {
    let row: Option<InstanceStateRow> = sqlx::query_as(
        "SELECT status,current_node,completed_at,blocked_reason,exit_reached
         FROM flow_instances WHERE id=$1",
    )
    .bind(instance.id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((status, current_node, completed_at, blocked_reason, exit_reached)) = row {
        instance.status = status;
        instance.current_node = current_node;
        instance.completed_at = completed_at;
        instance.blocked_reason = blocked_reason;
        instance.exit_reached = exit_reached;
    }
    Ok(())
}

#[derive(Serialize, ToSchema, Clone)]
pub(super) struct TaskView {
    pub id: Uuid,
    pub instance_id: Uuid,
    pub project_id: Uuid,
    pub flow_key: String,
    pub flow_name: String,
    pub range_key: String,
    pub range_name: String,
    pub node_key: String,
    pub node_name: String,
    pub mode: String,
    pub role: Option<String>,
    pub assignee_membership_id: Option<Uuid>,
    pub assignee: Option<String>,
    pub status: String,
    pub version: i32,
    pub due_at: Option<DateTime<Utc>>,
    pub allowed_actions: Vec<String>,
    pub can_delegate: bool,
    pub latest_delegation: Option<super::task_delegation::DelegationView>,
    pub return_targets: Vec<TaskTarget>,
    pub failure_reason: Option<String>,
}

#[derive(Serialize, ToSchema, Clone)]
pub(super) struct TaskTarget {
    pub key: String,
    pub name: String,
}

#[derive(FromRow)]
struct WaitRow {
    id: Uuid,
    instance_id: Uuid,
    flow_name: String,
    from_node_key: String,
    pub(crate) target_node_key: String,
    kind: String,
    description: String,
    follower_membership_id: Option<Uuid>,
    follower: Option<String>,
    due_at: Option<DateTime<Utc>>,
    overdue: bool,
    status: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, Clone)]
pub(super) struct WaitView {
    pub id: Uuid,
    pub instance_id: Uuid,
    pub flow_name: String,
    pub from_node_key: String,
    pub target_node_key: String,
    pub kind: String,
    pub description: String,
    pub follower_membership_id: Option<Uuid>,
    pub follower: Option<String>,
    pub due_at: Option<DateTime<Utc>>,
    pub overdue: bool,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub can_release: bool,
}

fn wait_view(row: WaitRow, role: &str, member: Uuid, admin: bool) -> WaitView {
    let can_release = row.status == "waiting"
        && (admin
            || row.follower_membership_id == Some(member)
            || matches!(role, "owner" | "editor"));
    WaitView {
        id: row.id,
        instance_id: row.instance_id,
        flow_name: row.flow_name,
        from_node_key: row.from_node_key,
        target_node_key: row.target_node_key,
        kind: row.kind,
        description: row.description,
        follower_membership_id: row.follower_membership_id,
        follower: row.follower,
        due_at: row.due_at,
        overdue: row.overdue,
        status: row.status,
        created_at: row.created_at,
        can_release,
    }
}

async fn instance_wait_rows(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
) -> Result<Vec<WaitRow>> {
    Ok(sqlx::query_as(
        "SELECT w.id,w.instance_id,i.flow_name,w.from_node_key,w.target_node_key,w.kind,w.description,
           w.follower_membership_id,m.name follower,w.due_at,
           (w.due_at IS NOT NULL AND w.due_at<now()) overdue,w.status,w.created_at
         FROM flow_waits w
         JOIN flow_instances i ON i.id=w.instance_id
         LEFT JOIN memberships m ON m.id=w.follower_membership_id
         WHERE w.project_id=$1 AND w.instance_id=$2 AND w.status='waiting'
         ORDER BY w.created_at,w.id",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_all(&mut **tx)
    .await?)
}

pub(super) async fn waits_for_record(
    tx: &mut Tx,
    project_id: Uuid,
    record_id: Uuid,
    role: &str,
    member: Uuid,
    admin: bool,
) -> Result<Vec<WaitView>> {
    let rows: Vec<WaitRow> = sqlx::query_as(
        "SELECT w.id,w.instance_id,i.flow_name,w.from_node_key,w.target_node_key,w.kind,w.description,
           w.follower_membership_id,m.name follower,w.due_at,
           (w.due_at IS NOT NULL AND w.due_at<now()) overdue,w.status,w.created_at
         FROM flow_waits w
         JOIN flow_instances i ON i.id=w.instance_id
         LEFT JOIN memberships m ON m.id=w.follower_membership_id
         JOIN instance_records ir ON ir.instance_id=w.instance_id AND ir.record_id=$2
         WHERE w.project_id=$1 AND w.status='waiting'
         ORDER BY w.created_at,w.id",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| wait_view(row, role, member, admin))
        .collect())
}

fn task_view(
    def: &TemplateDef,
    joined: &TaskJoined,
    role: &str,
    member: Uuid,
    admin: bool,
) -> Result<TaskView> {
    let flow: FlowDef = serde_json::from_value(joined.definition.clone()).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "流程实例定义无法解析",
        )
    })?;
    let range = effective_range(&flow, &joined.range_key)?;
    let allowed = node_of(&flow, &joined.task.node_key)
        .map(|node| task_allowed_actions(&joined.task, node, def, &flow, role, member, admin))
        .unwrap_or_default();
    let return_targets = flow
        .edges
        .iter()
        .filter(|edge| edge.from == joined.task.node_key && edge.kind == "return")
        .filter(|edge| range.allows_node(&edge.to))
        .filter_map(|edge| {
            node_of(&flow, &edge.to).map(|node| TaskTarget {
                key: node.key.clone(),
                name: node.name.clone(),
            })
        })
        .collect();
    Ok(TaskView {
        id: joined.task.id,
        instance_id: joined.task.instance_id,
        project_id: joined.task.project_id,
        flow_key: joined.flow_key.clone(),
        flow_name: joined.flow_name.clone(),
        range_key: joined.range_key.clone(),
        range_name: range.name,
        node_key: joined.task.node_key.clone(),
        node_name: joined.task.node_name.clone(),
        mode: joined.task.mode.clone(),
        role: joined.task.role.clone(),
        assignee_membership_id: joined.task.assignee_membership_id,
        assignee: joined.assignee_name.clone(),
        status: joined.task.status.clone(),
        version: joined.task.version,
        due_at: joined.task.due_at,
        can_delegate: allowed
            .iter()
            .any(|action| matches!(action.as_str(), "submit" | "approve")),
        allowed_actions: allowed,
        latest_delegation: None,
        return_targets,
        failure_reason: joined.failure_reason.clone(),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn tasks_for_record(
    tx: &mut Tx,
    def: &TemplateDef,
    project_id: Uuid,
    record_id: Uuid,
    record_view: &str,
    record_created_by: Uuid,
    role: &str,
    member: Uuid,
    admin: bool,
) -> Result<Vec<TaskView>> {
    let rows: Vec<TaskJoined> = sqlx::query_as(
        "SELECT t.*,i.flow_key,i.flow_name,i.range_key,i.definition,m.name assignee_name,
           (SELECT ta.reason FROM task_actions ta WHERE ta.task_id=t.id AND ta.action='agent_failed'
            ORDER BY ta.created_at DESC LIMIT 1) failure_reason
         FROM tasks t
         JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
         JOIN node_runs nr ON nr.id=t.node_run_id AND nr.status='active'
         JOIN instance_records ir ON ir.instance_id=i.id AND ir.record_id=$2
         LEFT JOIN memberships m ON m.id=t.assignee_membership_id
         WHERE t.project_id=$1 AND i.project_id=$1 AND ir.project_id=$1
           AND t.status IN ('pending','claimed','failed')",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut tasks = Vec::new();
    for row in &rows {
        let mut task = task_view(def, row, role, member, admin)?;
        if row.task.status != "failed"
            && let Ok(flow) = serde_json::from_value::<FlowDef>(row.definition.clone())
            && let Some(node) = node_of(&flow, &row.task.node_key)
        {
            task.allowed_actions.retain(|action| {
                // Claim/transfer/terminate/takeover/retry are task-management
                // actions, not record actions, so they are not bound by the
                // node record-grant action list (which stays view/create/
                // update/submit/return/approve). Only record actions are
                // intersected with the record view grants.
                if !matches!(action.as_str(), "submit" | "return" | "approve") {
                    return true;
                }
                record_grant_allowed(
                    node,
                    def,
                    role,
                    record_view,
                    record_created_by,
                    action,
                    member,
                )
            });
        }
        task.can_delegate = task
            .allowed_actions
            .iter()
            .any(|action| matches!(action.as_str(), "submit" | "approve"));
        task.latest_delegation = super::task_delegation::latest_for_task(tx, task.id).await?;
        tasks.push(task);
    }
    Ok(tasks)
}

#[derive(FromRow, Clone)]
struct InstanceRecordRow {
    record_id: Uuid,
    view_key: String,
    revision: i32,
    created_by: Uuid,
}

async fn instance_records(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
) -> Result<Vec<InstanceRecordRow>> {
    Ok(sqlx::query_as(
        "SELECT r.id record_id,r.view_key,r.title,r.revision,r.created_by,r.status
         FROM instance_records ir
         JOIN records r ON r.id=ir.record_id AND r.tenant_id=ir.tenant_id
         WHERE ir.project_id=$1 AND ir.instance_id=$2 AND r.deleted_at IS NULL
         ORDER BY ir.created_at,ir.id",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_all(&mut **tx)
    .await?)
}

fn record_target_allowed(
    node: &NodeDef,
    def: &TemplateDef,
    role: &str,
    record: &InstanceRecordRow,
    action: &str,
    member: Uuid,
) -> bool {
    record_grant_allowed(
        node,
        def,
        role,
        &record.view_key,
        record.created_by,
        action,
        member,
    )
}

fn record_grant_allowed(
    node: &NodeDef,
    def: &TemplateDef,
    role: &str,
    view_key: &str,
    created_by: Uuid,
    action: &str,
    member: Uuid,
) -> bool {
    node.views.iter().any(|grant| {
        grant.view == view_key
            && grant.actions.iter().any(|a| a == action)
            && view_for(def, &grant.view).is_some_and(|view| has_action(view, role, action))
            && match grant.scope.as_str() {
                "own" => created_by == member,
                "all" | "input" => true,
                _ => false,
            }
    })
}

async fn set_record_status(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
    record_id: Uuid,
    status: &str,
    member: Uuid,
) -> Result<i32> {
    let revision = super::record_service::Writer {
        project: project_id,
        member,
        run: None,
    }
    .status(tx, record_id, status)
    .await?;
    sqlx::query(
        "UPDATE instance_records SET record_revision=$1 WHERE project_id=$2 AND instance_id=$3 AND record_id=$4",
    )
    .bind(revision)
    .bind(project_id)
    .bind(instance_id)
    .bind(record_id)
    .execute(&mut **tx)
    .await?;
    // Workflow-owned status transitions advance the frozen baseline atomically.
    // Out-of-band edits do not pass through here and therefore invalidate evidence.
    sqlx::query(
        "UPDATE flow_code_policies
         SET record_revisions=jsonb_set(record_revisions,ARRAY[$3::text],to_jsonb($4::int),true)
         WHERE tenant_id=current_tenant() AND project_id=$1 AND instance_id=$2",
    )
    .bind(project_id)
    .bind(instance_id)
    .bind(record_id.to_string())
    .bind(revision)
    .execute(&mut **tx)
    .await?;
    Ok(revision)
}

async fn flow_next_with_context(
    tx: &mut Tx,
    def: &TemplateDef,
    instance: &InstanceRow,
    flow: &FlowDef,
    node: &NodeDef,
    range: &EffectiveRange,
) -> Result<Option<EdgeDef>> {
    if node.terminal {
        return Ok(None);
    }
    let edges: Vec<&EdgeDef> = flow
        .edges
        .iter()
        .filter(|edge| {
            edge.from == node.key && edge.kind != "return" && range.allows_node(edge.to.as_str())
        })
        .collect();
    if edges.is_empty() {
        return Ok(None);
    }
    let mut old_map = Map::new();
    let mut new_map = Map::new();
    let mut view: Option<ViewDef> = None;
    if edges.iter().any(|edge| edge.kind == "condition") {
        let row: Option<(String, String, String, Value, String)> = sqlx::query_as(
            "SELECT r.view_key,r.title,r.body,r.data,r.status
             FROM instance_records ir JOIN records r ON r.id=ir.record_id
             WHERE ir.instance_id=$1 AND r.deleted_at IS NULL
             ORDER BY (ir.kind='input') DESC,ir.created_at,ir.id LIMIT 1",
        )
        .bind(instance.id)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some((view_key, title, body, data, status)) = row {
            let data = data.as_object().cloned().unwrap_or_default();
            new_map = event_data(&data, &title, &body, &status);
            old_map = new_map.clone();
            view = view_for(def, &view_key).cloned();
        }
    }
    let mut fallback: Option<EdgeDef> = None;
    for edge in edges {
        match edge.kind.as_str() {
            "condition" => {
                if let Some(view) = &view
                    && evaluate_conditions(edge.condition.as_ref(), view, &old_map, &new_map)
                {
                    return Ok(Some(edge.clone()));
                }
            }
            "normal" | "wait" | "subflow" => return Ok(Some(edge.clone())),
            "default" if fallback.is_none() => {
                fallback = Some(edge.clone());
            }
            _ => {}
        }
    }
    Ok(fallback)
}

pub fn simulate_steps(
    def: &TemplateDef,
    flow_key: Option<&str>,
    range_key: Option<&str>,
    sample: Option<&Value>,
) -> std::result::Result<Vec<Value>, String> {
    let (flow, implied_range) = match flow_key {
        Some(key) => {
            let flow = def
                .flows
                .iter()
                .find(|flow| flow.key == key)
                .ok_or_else(|| format!("流程不存在：{key}"))?;
            (flow, None)
        }
        None => match def.flows.first() {
            Some(flow) => (flow, None),
            None => return Ok(vec![]),
        },
    };
    let range_key = range_key
        .map(str::to_owned)
        .or(implied_range)
        .unwrap_or_else(|| FULL_RANGE.to_owned());
    let range =
        effective_range(flow, &range_key).map_err(|_| format!("运行范围不存在：{range_key}"))?;
    let start = range.start.clone();
    let sample_view = range
        .input
        .as_ref()
        .and_then(|input| view_for(def, &input.view))
        .or_else(|| def.views.first());
    let (old_map, new_map) = match sample_view {
        Some(view) => {
            let mut data = Map::new();
            let mut title = String::new();
            let mut body = String::new();
            let mut status = "draft".to_owned();
            if let Some(object) = sample.and_then(Value::as_object) {
                title = object
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                body = object
                    .get("body")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if let Some(value) = object.get("status").and_then(Value::as_str) {
                    status = value.to_owned();
                }
                if let Some(map) = object.get("data").and_then(Value::as_object) {
                    data = map.clone();
                } else {
                    for (key, value) in object {
                        if !matches!(key.as_str(), "title" | "body" | "status" | "data") {
                            data.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            let old = default_event_data(view);
            let new = event_data(&data, &title, &body, &status);
            (old, new)
        }
        None => (Map::new(), Map::new()),
    };
    let mut steps = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = vec![start];
    while let Some(key) = pending.pop() {
        if !range.allows_node(&key) || !visited.insert(key.clone()) {
            continue;
        }
        let Some(node) = node_of(flow, &key) else {
            continue;
        };
        let exit_actions: Vec<String> = if range.full {
            Vec::new()
        } else {
            range
                .exits
                .iter()
                .filter(|exit| exit.node == node.key)
                .map(|exit| exit.action.clone())
                .collect()
        };
        let is_exit = if range.full {
            node.terminal
        } else {
            !exit_actions.is_empty()
        };
        let executor = match &node.executor {
            Some(exec) if exec.kind == "role" => {
                format!("角色：{}", exec.role.as_deref().unwrap_or(""))
            }
            Some(exec) if exec.kind == "person" => format!(
                "人员：{}",
                exec.membership_id
                    .map(|id| id.to_string())
                    .unwrap_or_default()
            ),
            Some(exec) if exec.kind == "agent" => {
                format!("智能体：{}", exec.agent.as_deref().unwrap_or(""))
            }
            Some(exec) => exec.kind.clone(),
            None => "未配置".into(),
        };
        let views: Vec<Value> = node
            .views
            .iter()
            .map(|grant| {
                json!({
                    "view": grant.view,
                    "actions": grant.actions,
                    "scope": grant.scope
                })
            })
            .collect();
        let mut actions: Vec<String> = Vec::new();
        for grant in &node.views {
            for action in &grant.actions {
                if !actions.contains(action) {
                    actions.push(action.clone());
                }
            }
        }
        steps.push(json!({
            "node_key": node.key,
            "node_name": node.name,
            "mode": node.mode,
            "terminal": node.terminal,
            "is_exit": is_exit,
            "exit_actions": exit_actions,
            "range_key": range.key,
            "join": node.join,
            "executor": executor,
            "actions": actions,
            "views": views
        }));
        if is_exit {
            continue;
        }
        let branches: Vec<&EdgeDef> = flow
            .edges
            .iter()
            .filter(|edge| {
                edge.from == node.key
                    && edge.kind == "parallel"
                    && range.allows_node(edge.to.as_str())
            })
            .collect();
        if !branches.is_empty() {
            for edge in branches.iter().rev() {
                pending.push(edge.to.clone());
            }
            continue;
        }
        let mut fallback = None;
        let mut next = None;
        for edge in flow
            .edges
            .iter()
            .filter(|edge| edge.from == node.key && edge.kind != "return")
        {
            if !range.allows_node(edge.to.as_str()) {
                continue;
            }
            match edge.kind.as_str() {
                "condition" => {
                    if let Some(view) = sample_view
                        && evaluate_conditions(edge.condition.as_ref(), view, &old_map, &new_map)
                    {
                        next = Some(edge.to.clone());
                        break;
                    }
                }
                "normal" | "wait" | "subflow" => {
                    next = Some(edge.to.clone());
                    break;
                }
                "default" if fallback.is_none() => fallback = Some(edge.to.clone()),
                _ => {}
            }
        }
        if let Some(next) = next.or(fallback) {
            pending.push(next);
        }
    }
    Ok(steps)
}

#[allow(clippy::too_many_arguments)]
async fn insert_task(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
    node_run_id: Uuid,
    node: &NodeDef,
    mode: &str,
    role: Option<&str>,
    assignee: Option<Uuid>,
) -> Result<Uuid> {
    let due = node
        .due_hours
        .map(|hours| Utc::now() + Duration::hours(i64::from(hours)));
    Ok(sqlx::query_scalar(
        "INSERT INTO tasks(tenant_id,project_id,instance_id,node_run_id,node_key,node_name,mode,role,assignee_membership_id,due_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(project_id)
    .bind(instance_id)
    .bind(node_run_id)
    .bind(&node.key)
    .bind(&node.name)
    .bind(mode)
    .bind(role)
    .bind(assignee)
    .bind(due)
    .fetch_one(&mut **tx)
    .await?)
}

fn resolve_map_value(value: &Value, source_id: Uuid, revision: i32, title: &str) -> Value {
    match value {
        Value::String(text) => Value::String(
            text.replace("$source.id", &source_id.to_string())
                .replace("$source.revision", &revision.to_string())
                .replace("$source.title", title),
        ),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| resolve_map_value(item, source_id, revision, title))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| {
                    (
                        key.clone(),
                        resolve_map_value(item, source_id, revision, title),
                    )
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn apply_node_maps(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
    node: &NodeDef,
    def: &TemplateDef,
    role: &str,
    starter: Uuid,
    round: i32,
) -> Result<()> {
    for map in &node.maps {
        let Some(view) = view_for(def, &map.view) else {
            continue;
        };
        if !has_action(view, role, "create")
            || !node.views.iter().any(|grant| {
                grant.view == map.view && grant.actions.iter().any(|action| action == "create")
            })
        {
            continue;
        }
        let sources: Vec<(Uuid, String, i32)> = sqlx::query_as(
            "SELECT r.id,r.title,r.revision FROM instance_records ir
             JOIN records r ON r.id=ir.record_id
             WHERE ir.instance_id=$1 AND ir.project_id=$2 AND r.view_key=$3
               AND r.deleted_at IS NULL
             ORDER BY ir.created_at,ir.id",
        )
        .bind(instance_id)
        .bind(project_id)
        .bind(&map.from_view)
        .fetch_all(&mut **tx)
        .await?;
        for (source_id, source_title, source_revision) in sources {
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT FROM instance_records ir
                 JOIN records r ON r.id=ir.record_id
                 WHERE ir.instance_id=$1 AND ir.project_id=$2 AND r.view_key=$3
                   AND r.deleted_at IS NULL AND r.data->>$4 = $5)",
            )
            .bind(instance_id)
            .bind(project_id)
            .bind(&map.view)
            .bind(&map.ref_field)
            .bind(source_id.to_string())
            .fetch_one(&mut **tx)
            .await?;
            if exists {
                continue;
            }
            let mut data = Map::new();
            for field in view.fields.iter().filter(|field| !field.system) {
                if let Some(default) = &field.default {
                    data.insert(field.key.clone(), default.clone());
                }
            }
            for (key, value) in &map.fields {
                data.insert(
                    key.clone(),
                    resolve_map_value(value, source_id, source_revision, &source_title),
                );
            }
            data.insert(map.ref_field.clone(), Value::String(source_id.to_string()));
            for (key, value) in &data {
                if let Some(field) = view
                    .fields
                    .iter()
                    .find(|field| field.key == *key && !field.system)
                    && let Some(message) = field_value_error(field, value)
                {
                    return Err(Error::detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_input",
                        "节点映射写入字段校验失败",
                        json!({ "field_errors": [{ "path": key, "message": message }] }),
                    ));
                }
            }
            let title = if map.title.trim().is_empty() {
                source_title.clone()
            } else if map.title.contains("{title}") {
                map.title.replace("{title}", &source_title)
            } else {
                format!("{} · {}", map.title.trim(), source_title)
            };
            let title: String = title.chars().take(200).collect();
            let record_id = super::record_service::Writer {
                project: project_id,
                member: starter,
                run: None,
            }
            .create(tx, view, &title, "", &mut data, None)
            .await?;
            sqlx::query(
                "INSERT INTO instance_records(tenant_id,project_id,instance_id,record_id,record_revision,start_revision,kind,node_key,round)
                 VALUES(current_tenant(),$1,$2,$3,1,1,'output',$4,$5)
                 ON CONFLICT DO NOTHING",
            )
            .bind(project_id)
            .bind(instance_id)
            .bind(record_id)
            .bind(&node.key)
            .bind(round)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn start_node(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
    node: &NodeDef,
    round: i32,
) -> Result<(Uuid, Vec<Uuid>)> {
    let node_run_id: Uuid = sqlx::query_scalar(
        "INSERT INTO node_runs(tenant_id,project_id,instance_id,node_key,node_name,round)
         VALUES(current_tenant(),$1,$2,$3,$4,$5) RETURNING id",
    )
    .bind(project_id)
    .bind(instance_id)
    .bind(&node.key)
    .bind(&node.name)
    .bind(round)
    .fetch_one(&mut **tx)
    .await?;
    if !node.maps.is_empty() {
        let snapshot: Option<Value> =
            sqlx::query_scalar("SELECT snapshot FROM projects WHERE id=$1")
                .bind(project_id)
                .fetch_optional(&mut **tx)
                .await?;
        if let Some(snapshot) = snapshot {
            let def: TemplateDef = serde_json::from_value(snapshot).map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "项目模板快照无法解析",
                )
            })?;
            let starter: Option<Uuid> = sqlx::query_scalar(
                "SELECT started_by FROM flow_instances WHERE id=$1 AND project_id=$2",
            )
            .bind(instance_id)
            .bind(project_id)
            .fetch_optional(&mut **tx)
            .await?;
            if let Some(starter) = starter {
                let role: Option<String> = sqlx::query_scalar(
                    "SELECT role FROM project_members WHERE project_id=$1 AND membership_id=$2",
                )
                .bind(project_id)
                .bind(starter)
                .fetch_optional(&mut **tx)
                .await?;
                if let Some(role) = role {
                    apply_node_maps(
                        tx,
                        project_id,
                        instance_id,
                        node,
                        &def,
                        &role,
                        starter,
                        round,
                    )
                    .await?;
                }
            }
        }
    }
    let executor = node
        .executor
        .as_ref()
        .ok_or_else(|| Error::invalid("节点缺少执行者"))?;
    let members: Vec<(Uuid, String)> =
        sqlx::query_as("SELECT membership_id,role FROM project_members WHERE project_id=$1")
            .bind(project_id)
            .fetch_all(&mut **tx)
            .await?;
    let mut ids = Vec::new();
    match executor.kind.as_str() {
        "role" => {
            let role = executor
                .role
                .as_deref()
                .ok_or_else(|| Error::invalid("节点缺少执行角色"))?;
            let eligible: Vec<Uuid> = members
                .iter()
                .filter(|(_, r)| r == role || r == "owner")
                .map(|(id, _)| *id)
                .collect();
            if eligible.is_empty() {
                return Err(Error::invalid("节点没有可用的执行者"));
            }
            match node.mode.as_str() {
                "countersign" => {
                    for member in eligible {
                        ids.push(
                            insert_task(
                                tx,
                                project_id,
                                instance_id,
                                node_run_id,
                                node,
                                "countersign",
                                Some(role),
                                Some(member),
                            )
                            .await?,
                        );
                    }
                }
                mode => {
                    ids.push(
                        insert_task(
                            tx,
                            project_id,
                            instance_id,
                            node_run_id,
                            node,
                            mode,
                            Some(role),
                            None,
                        )
                        .await?,
                    );
                }
            }
        }
        "person" => {
            let member = executor
                .membership_id
                .ok_or_else(|| Error::invalid("节点缺少执行人员"))?;
            if !members.iter().any(|(id, _)| *id == member) {
                return Err(Error::invalid("节点指定人员不在项目中"));
            }
            ids.push(
                insert_task(
                    tx,
                    project_id,
                    instance_id,
                    node_run_id,
                    node,
                    &node.mode,
                    None,
                    Some(member),
                )
                .await?,
            );
        }
        "agent" => {
            ids.push(
                insert_task(
                    tx,
                    project_id,
                    instance_id,
                    node_run_id,
                    node,
                    "direct",
                    None,
                    None,
                )
                .await?,
            );
        }
        _ => return Err(Error::invalid("未知的执行者类型")),
    }
    Ok((node_run_id, ids))
}

pub(super) fn role_can_start(trigger: &TriggerDef, role: &str, member: Uuid) -> bool {
    trigger.roles.iter().any(|r| r == role) || trigger.members.contains(&member)
}

pub(super) async fn attach_output(
    tx: &mut Tx,
    def: &TemplateDef,
    loaded: &Loaded,
    record_id: Uuid,
    view_key: &str,
    member: Uuid,
    admin: bool,
) -> Result<()> {
    let rows: Vec<TaskJoined> = sqlx::query_as(
        "SELECT t.*,i.flow_key,i.flow_name,i.range_key,i.definition,m.name assignee_name,
           (SELECT ta.reason FROM task_actions ta WHERE ta.task_id=t.id AND ta.action='agent_failed'
            ORDER BY ta.created_at DESC LIMIT 1) failure_reason
         FROM tasks t
         JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
         JOIN node_runs nr ON nr.id=t.node_run_id AND nr.status='active'
         LEFT JOIN memberships m ON m.id=t.assignee_membership_id
         WHERE i.project_id=$1 AND t.status IN ('pending','claimed')",
    )
    .bind(loaded.row.id)
    .fetch_all(&mut **tx)
    .await?;
    let mut matches = Vec::new();
    for row in &rows {
        let flow: FlowDef = match serde_json::from_value(row.definition.clone()) {
            Ok(flow) => flow,
            Err(_) => continue,
        };
        let Some(node) = node_of(&flow, &row.task.node_key) else {
            continue;
        };
        if !can_operate(&row.task, node, &loaded.role, member, admin) {
            continue;
        }
        let allows = node.views.iter().any(|grant| {
            grant.view == view_key
                && grant.actions.iter().any(|a| a == "create")
                && view_for(def, view_key)
                    .is_some_and(|view| has_action(view, &loaded.role, "create"))
        });
        if allows {
            matches.push(row.task.clone());
        }
    }
    if matches.len() == 1 {
        let task = &matches[0];
        let revision: i32 = sqlx::query_scalar("SELECT revision FROM records WHERE id=$1")
            .bind(record_id)
            .fetch_one(&mut **tx)
            .await?;
        sqlx::query(
            "INSERT INTO instance_records(tenant_id,project_id,instance_id,record_id,record_revision,start_revision,kind,node_key,round)
             SELECT current_tenant(),$1,$2,$3,$4,$4,'output',$5,$6
             WHERE NOT EXISTS(SELECT FROM instance_records WHERE instance_id=$2 AND record_id=$3)
             ON CONFLICT DO NOTHING",
        )
        .bind(loaded.row.id)
        .bind(task.instance_id)
        .bind(record_id)
        .bind(revision)
        .bind(&task.node_key)
        .bind(
            sqlx::query_scalar::<_, i32>("SELECT current_round FROM flow_instances WHERE id=$1")
                .bind(task.instance_id)
                .fetch_one(&mut **tx)
                .await?,
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum RecordFlowAccess {
    NotInFlow,
    Allowed,
    Denied,
}

pub(super) async fn record_in_active_flow(
    tx: &mut Tx,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM flow_instances i JOIN instance_records ir ON ir.instance_id=i.id
          WHERE i.project_id=$1 AND i.status='running' AND ir.record_id=$2)",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_one(&mut **tx)
    .await?)
}

/// Batch equivalent of `record_flow_access`, used by project-plan views. It
/// performs two queries regardless of the number of records and deliberately
/// reuses the same task, node, role and view grant rules.
pub(super) async fn record_flow_access_batch(
    tx: &mut Tx,
    def: &TemplateDef,
    loaded: &Loaded,
    view_keys: &HashMap<Uuid, String>,
    action: &str,
    member: Uuid,
    admin: bool,
) -> Result<HashMap<Uuid, RecordFlowAccess>> {
    let record_ids: Vec<Uuid> = view_keys.keys().copied().collect();
    let mut result: HashMap<Uuid, RecordFlowAccess> = record_ids
        .iter()
        .map(|id| (*id, RecordFlowAccess::NotInFlow))
        .collect();
    if record_ids.is_empty() {
        return Ok(result);
    }
    let active: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT ir.record_id FROM flow_instances i
         JOIN instance_records ir ON ir.instance_id=i.id
         WHERE i.project_id=$1 AND i.status='running' AND ir.record_id=ANY($2)",
    )
    .bind(loaded.row.id)
    .bind(&record_ids)
    .fetch_all(&mut **tx)
    .await?;
    for id in active {
        result.insert(id, RecordFlowAccess::Denied);
    }
    #[derive(FromRow)]
    struct RecordTaskJoined {
        record_id: Uuid,
        #[sqlx(flatten)]
        joined: TaskJoined,
    }
    let rows: Vec<RecordTaskJoined> = sqlx::query_as(
        "SELECT ir.record_id,t.*,i.flow_key,i.flow_name,i.range_key,i.definition,m.name assignee_name,
           (SELECT ta.reason FROM task_actions ta WHERE ta.task_id=t.id AND ta.action='agent_failed'
            ORDER BY ta.created_at DESC LIMIT 1) failure_reason
         FROM tasks t
         JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
         JOIN node_runs nr ON nr.id=t.node_run_id AND nr.status='active'
         JOIN instance_records ir ON ir.instance_id=i.id AND ir.record_id=ANY($2)
         LEFT JOIN memberships m ON m.id=t.assignee_membership_id
         WHERE t.project_id=$1 AND t.status IN ('pending','claimed')",
    )
    .bind(loaded.row.id)
    .bind(&record_ids)
    .fetch_all(&mut **tx)
    .await?;
    for row in rows {
        let Some(view_key) = view_keys.get(&row.record_id) else {
            continue;
        };
        let joined = row.joined;
        let Ok(flow) = serde_json::from_value::<FlowDef>(joined.definition.clone()) else {
            continue;
        };
        let Some(node) = node_of(&flow, &joined.task.node_key) else {
            continue;
        };
        if !can_operate(&joined.task, node, &loaded.role, member, admin) {
            continue;
        }
        let allow = node.views.iter().any(|grant| {
            grant.view == *view_key
                && grant.actions.iter().any(|a| a == action)
                && view_for(def, view_key)
                    .is_some_and(|view| has_action(view, &loaded.role, action))
        });
        if allow {
            result.insert(row.record_id, RecordFlowAccess::Allowed);
        }
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn record_flow_access(
    tx: &mut Tx,
    def: &TemplateDef,
    loaded: &Loaded,
    record_id: Uuid,
    view_key: &str,
    action: &str,
    member: Uuid,
    admin: bool,
) -> Result<RecordFlowAccess> {
    let active = record_in_active_flow(tx, loaded.row.id, record_id).await?;
    if !active {
        return Ok(RecordFlowAccess::NotInFlow);
    }
    let rows: Vec<TaskJoined> = sqlx::query_as(
        "SELECT t.*,i.flow_key,i.flow_name,i.range_key,i.definition,m.name assignee_name,
           (SELECT ta.reason FROM task_actions ta WHERE ta.task_id=t.id AND ta.action='agent_failed'
            ORDER BY ta.created_at DESC LIMIT 1) failure_reason
         FROM tasks t
         JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
         JOIN node_runs nr ON nr.id=t.node_run_id AND nr.status='active'
         JOIN instance_records ir ON ir.instance_id=i.id AND ir.record_id=$2
         LEFT JOIN memberships m ON m.id=t.assignee_membership_id
         WHERE t.project_id=$1 AND t.status IN ('pending','claimed')",
    )
    .bind(loaded.row.id)
    .bind(record_id)
    .fetch_all(&mut **tx)
    .await?;
    for row in &rows {
        let Ok(flow) = serde_json::from_value::<FlowDef>(row.definition.clone()) else {
            continue;
        };
        let Some(node) = node_of(&flow, &row.task.node_key) else {
            continue;
        };
        if !can_operate(&row.task, node, &loaded.role, member, admin) {
            continue;
        }
        let allow = node.views.iter().any(|grant| {
            grant.view == view_key
                && grant.actions.iter().any(|a| a == action)
                && view_for(def, view_key)
                    .is_some_and(|view| has_action(view, &loaded.role, action))
        });
        if allow {
            return Ok(RecordFlowAccess::Allowed);
        }
    }
    Ok(RecordFlowAccess::Denied)
}

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(inbox))
        .routes(routes!(project_flows))
        .routes(routes!(start_instance))
        .routes(routes!(instance_detail))
        .routes(routes!(release_wait))
        .routes(routes!(task_action))
        .routes(routes!(flow_check))
        .routes(routes!(update_triggers))
        .routes(routes!(dashboard))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub(super) struct InboxFilters {
    pub project: Option<Uuid>,
    pub node: Option<String>,
    pub due_before: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, Clone)]
struct InboxEntry {
    task: TaskView,
    project_name: String,
    record_id: Option<Uuid>,
    record_title: Option<String>,
    record_status: Option<String>,
    last_action: Option<String>,
    acted_at: Option<DateTime<Utc>>,
    note: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct InboxPage {
    pending: Vec<InboxEntry>,
    done: Vec<InboxEntry>,
    repository_notifications: Vec<crate::modules::notification::NotificationView>,
    repository_unread: i64,
}

#[derive(FromRow)]
struct DoneRow {
    #[sqlx(flatten)]
    task: TaskRow,
    flow_key: String,
    flow_name: String,
    range_key: String,
    definition: Value,
    assignee_name: Option<String>,
    last_action: String,
    acted_at: DateTime<Utc>,
    pub(crate) reason: Option<String>,
}

async fn user_projects(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
) -> Result<HashMap<Uuid, (String, String, String)>> {
    let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        "SELECT p.id,p.name,
           COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) role,
           p.snapshot::text
         FROM projects p LEFT JOIN project_members pm
           ON pm.project_id=p.id AND pm.membership_id=$1
         WHERE COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) IS NOT NULL",
    )
    .bind(member)
    .bind(admin)
    .fetch_all(&mut **tx)
    .await?;
    let mut map = HashMap::new();
    for (id, name, role, snapshot) in rows {
        map.insert(id, (name, role, snapshot));
    }
    Ok(map)
}

pub(super) async fn inbox_data(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    filters: &InboxFilters,
    allowed_projects: Option<&[Uuid]>,
) -> Result<InboxPage> {
    let mut projects = user_projects(tx, member, admin).await?;
    if let Some(allowed) = allowed_projects {
        projects.retain(|id, _| allowed.contains(id));
    }
    let definitions: HashMap<Uuid, TemplateDef> = projects
        .iter()
        .filter_map(|(id, (_, _, snapshot))| {
            serde_json::from_str::<TemplateDef>(snapshot)
                .ok()
                .map(|def| (*id, def))
        })
        .collect();
    let pending_rows: Vec<TaskJoined> = sqlx::query_as(
        "SELECT t.*,i.flow_key,i.flow_name,i.range_key,i.definition,m.name assignee_name,
           (SELECT ta.reason FROM task_actions ta WHERE ta.task_id=t.id AND ta.action='agent_failed'
            ORDER BY ta.created_at DESC LIMIT 1) failure_reason
         FROM tasks t
         JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
         JOIN node_runs nr ON nr.id=t.node_run_id AND nr.status='active'
         LEFT JOIN memberships m ON m.id=t.assignee_membership_id
         WHERE t.status IN ('pending','claimed','failed')
         ORDER BY t.due_at NULLS LAST,t.created_at,t.id",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut pending = Vec::new();
    for row in &pending_rows {
        if filters.project.is_some_and(|p| p != row.task.project_id) {
            continue;
        }
        if filters
            .node
            .as_deref()
            .is_some_and(|n| !row.task.node_key.contains(n))
        {
            continue;
        }
        if let Some(due) = filters.due_before
            && row.task.due_at.is_some_and(|d| d >= due)
        {
            continue;
        }
        let Some((project_name, role, _)) = projects.get(&row.task.project_id) else {
            continue;
        };
        let Some(def) = definitions.get(&row.task.project_id) else {
            continue;
        };
        let Ok(flow) = serde_json::from_value::<FlowDef>(row.definition.clone()) else {
            continue;
        };
        let Some(node) = node_of(&flow, &row.task.node_key) else {
            continue;
        };
        let visible = claim_allowed(&row.task, node, role, member, admin)
            || can_operate(&row.task, node, role, member, admin)
            || (row.task.status == "failed"
                && (matches!(role.as_str(), "owner" | "editor")
                    || row.task.assignee_membership_id == Some(member)));
        if !visible {
            continue;
        }
        let mut task = task_view(def, row, role, member, admin)?;
        if row.task.mode != "countersign" && row.task.assignee_membership_id.is_none() {
            task.assignee = None;
        }
        let primary: Option<(Uuid, String, String)> = sqlx::query_as(
            "SELECT r.id,r.title,r.status FROM instance_records ir
             JOIN records r ON r.id=ir.record_id
             WHERE ir.instance_id=$1 AND r.deleted_at IS NULL
             ORDER BY ir.created_at,ir.id LIMIT 1",
        )
        .bind(task.instance_id)
        .fetch_optional(&mut **tx)
        .await?;
        pending.push(InboxEntry {
            task,
            project_name: project_name.clone(),
            record_id: primary.as_ref().map(|p| p.0),
            record_title: primary.as_ref().map(|p| p.1.clone()),
            record_status: primary.as_ref().map(|p| p.2.clone()),
            last_action: None,
            acted_at: None,
            note: None,
        });
    }

    let done_rows: Vec<DoneRow> = sqlx::query_as(
        "SELECT t.*,i.flow_key,i.flow_name,i.range_key,i.definition,m.name assignee_name,
           (SELECT ta.reason FROM task_actions ta WHERE ta.task_id=t.id AND ta.action='agent_failed'
            ORDER BY ta.created_at DESC LIMIT 1) failure_reason,
           ta.action last_action,ta.created_at acted_at,ta.reason
         FROM task_actions ta
         JOIN tasks t ON t.id=ta.task_id
         JOIN flow_instances i ON i.id=ta.instance_id
         LEFT JOIN memberships m ON m.id=t.assignee_membership_id
         WHERE ta.tenant_id=current_tenant() AND ta.actor_membership_id=$1
         ORDER BY ta.created_at DESC LIMIT 50",
    )
    .bind(member)
    .fetch_all(&mut **tx)
    .await?;
    let mut done = Vec::new();
    for row in &done_rows {
        if filters.project.is_some_and(|p| p != row.task.project_id) {
            continue;
        }
        if filters
            .node
            .as_deref()
            .is_some_and(|n| !row.task.node_key.contains(n))
        {
            continue;
        }
        let Some((project_name, role, _)) = projects.get(&row.task.project_id) else {
            continue;
        };
        let Some(def) = definitions.get(&row.task.project_id) else {
            continue;
        };
        let joined = TaskJoined {
            task: row.task.clone(),
            flow_key: row.flow_key.clone(),
            flow_name: row.flow_name.clone(),
            range_key: row.range_key.clone(),
            definition: row.definition.clone(),
            assignee_name: row.assignee_name.clone(),
            failure_reason: None,
        };
        let mut task = task_view(def, &joined, role, member, admin)?;
        task.allowed_actions = vec![];
        let primary: Option<(Uuid, String, String)> = sqlx::query_as(
            "SELECT r.id,r.title,r.status FROM instance_records ir
             JOIN records r ON r.id=ir.record_id
             WHERE ir.instance_id=$1 AND r.deleted_at IS NULL
             ORDER BY ir.created_at,ir.id LIMIT 1",
        )
        .bind(task.instance_id)
        .fetch_optional(&mut **tx)
        .await?;
        done.push(InboxEntry {
            task,
            project_name: project_name.clone(),
            record_id: primary.as_ref().map(|p| p.0),
            record_title: primary.as_ref().map(|p| p.1.clone()),
            record_status: primary.as_ref().map(|p| p.2.clone()),
            last_action: Some(row.last_action.clone()),
            acted_at: Some(row.acted_at),
            note: row.reason.clone(),
        });
    }
    let repository_notifications =
        crate::modules::notification::list_notifications(tx, member, None, None, 50).await?;
    let repository_unread = crate::modules::notification::unread_notifications(tx, member).await?;
    Ok(InboxPage {
        pending,
        done,
        repository_notifications,
        repository_unread,
    })
}

#[utoipa::path(get,path="/inbox",params(InboxFilters),responses((status=200,body=InboxPage),(status=403)))]
async fn inbox(mut a: Auth, Query(filters): Query<InboxFilters>) -> Result<Json<InboxPage>> {
    a = a.require("inbox").await?;
    Ok(Json(
        inbox_data(&mut a.tx, a.member, a.admin, &filters, None).await?,
    ))
}

type RangeOptionSpec<'a> = (
    &'a str,
    &'a str,
    String,
    String,
    bool,
    Option<&'a FlowInput>,
);

#[derive(Serialize, ToSchema)]
struct FlowOption {
    /// Start path key: the main flow key for `full`, otherwise the range key.
    key: String,
    main_flow_key: String,
    range_key: String,
    name: String,
    description: String,
    input_view: Option<String>,
    input_required: bool,
    input_multiple: bool,
    start_node: String,
    start_node_name: String,
    exits: Vec<FlowExit>,
    preconditions: Option<Value>,
    result: Option<Value>,
    is_full: bool,
    manual_trigger_keys: Vec<String>,
}

#[utoipa::path(get,path="/projects/{id}/flows",responses((status=200,body=[FlowOption]),(status=403)))]
async fn project_flows(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<FlowOption>>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let mut list = Vec::new();
    for flow in &loaded.def.flows {
        let mut options: Vec<RangeOptionSpec> = vec![(
            &flow.key,
            FULL_RANGE,
            flow.name.clone(),
            flow.description.clone(),
            true,
            flow.input.as_ref(),
        )];
        for range in &flow.ranges {
            options.push((
                &range.key,
                &range.key,
                range.name.clone(),
                range.description.clone(),
                false,
                range.input.as_ref().or(flow.input.as_ref()),
            ));
        }
        for (key, range_key, name, description, is_full, input) in options {
            let range = match effective_range(flow, range_key) {
                Ok(range) => range,
                Err(_) => continue,
            };
            let can_see_input = input.is_none_or(|input| {
                view_for(&loaded.def, &input.view)
                    .is_some_and(|view| has_action(view, &loaded.role, "view"))
            });
            list.push(FlowOption {
                key: key.to_owned(),
                main_flow_key: flow.key.clone(),
                range_key: range_key.to_owned(),
                name,
                description,
                input_view: input.map(|input| input.view.clone()),
                input_required: input.map(|input| input.required).unwrap_or(false),
                input_multiple: input.map(|input| input.multiple).unwrap_or(false),
                start_node: range.start.clone(),
                start_node_name: node_of(flow, &range.start)
                    .map(|node| node.name.clone())
                    .unwrap_or_else(|| range.start.clone()),
                exits: range.exits.clone(),
                preconditions: range.preconditions.clone(),
                result: range.result.clone(),
                is_full,
                manual_trigger_keys: if can_see_input {
                    loaded
                        .def
                        .triggers
                        .iter()
                        .filter(|t| {
                            t.target_flow == flow.key
                                && t.range_key == range_key
                                && t.kind == "manual"
                                && t.enabled
                                && role_can_start(t, &loaded.role, a.member)
                        })
                        .map(|t| t.key.clone())
                        .collect()
                } else {
                    vec![]
                },
            });
        }
    }
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
struct StartInput {
    #[serde(default)]
    trigger_key: Option<String>,
    /// Optional local range on the main graph; defaults to the trigger's
    /// range, then to `full`.
    #[serde(default)]
    range_key: Option<String>,
    #[serde(default)]
    record_ids: Vec<Uuid>,
    #[serde(default)]
    inputs: Map<String, Value>,
    /// Optional project plan item to associate with this run in the same
    /// transaction. The item's project, main record, version and range are
    /// validated by the plan module.
    #[serde(default)]
    plan_item_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
struct InstanceMutation {
    request_id: Uuid,
    instance_id: Uuid,
    range_key: String,
    current_node: String,
    task_ids: Vec<Uuid>,
}

#[allow(clippy::too_many_arguments)]
async fn begin_instance(
    tx: &mut Tx,
    def: &TemplateDef,
    loaded: &Loaded,
    flow: &FlowDef,
    range_key: &str,
    trigger_key: Option<&str>,
    trigger_type: &str,
    record_ids: &[Uuid],
    inputs: &Map<String, Value>,
    member: Uuid,
    plan_item_id: Option<Uuid>,
) -> Result<(Uuid, String, Vec<Uuid>)> {
    if loaded.row.archived {
        return Err(Error::detail(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
            json!({}),
        ));
    }
    let range = effective_range(flow, range_key)?;
    if flow.key == "defect_fix" || range.key == "defect_fix" {
        for record_id in record_ids {
            let status: Option<String> = sqlx::query_scalar(
                "SELECT status FROM records
                 WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
            )
            .bind(record_id)
            .bind(loaded.row.id)
            .fetch_optional(&mut **tx)
            .await?;
            if status.as_deref() == Some("approved") {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "conflict",
                    "已关闭缺陷不能重新派发",
                ));
            }
        }
    }
    let original_len = record_ids.len();
    let mut record_ids = record_ids.to_vec();
    record_ids.sort();
    record_ids.dedup();
    if record_ids.len() != original_len {
        return Err(Error::invalid("输入记录不能重复"));
    }
    if let Some(flow_input) = &range.input {
        let Some(view) = view_for(def, &flow_input.view) else {
            return Err(Error::invalid("流程输入视图不存在"));
        };
        if !has_action(view, &loaded.role, "view") {
            return Err(Error::detail(
                StatusCode::FORBIDDEN,
                "forbidden",
                "没有流程输入视图的查看权限",
                json!({}),
            ));
        }
        if !flow_input.multiple && record_ids.len() > 1 {
            return Err(Error::invalid("该流程一次只能传入一条记录"));
        }
        if flow_input.required && record_ids.is_empty() {
            return Err(Error::invalid("请选择发起流程的记录"));
        }
    } else if !record_ids.is_empty() {
        return Err(Error::invalid("该流程不接受输入记录"));
    }
    for record_id in &record_ids {
        let row: Option<(String, i32)> = sqlx::query_as(
            "SELECT view_key,revision FROM records WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
        )
        .bind(record_id)
        .bind(loaded.row.id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((view_key, _)) = row else {
            return Err(Error::invalid("输入记录不存在"));
        };
        if range.input.as_ref().is_none_or(|i| i.view != view_key) {
            return Err(Error::invalid("输入记录不属于流程输入视图"));
        }
    }
    if let Some(preconditions) = range.preconditions.as_ref()
        && !preconditions.is_null()
        && !preconditions.as_object().is_some_and(Map::is_empty)
    {
        let Some(input) = range.input.as_ref() else {
            return Err(Error::invalid("运行范围配置了前置条件但没有输入视图"));
        };
        if record_ids.is_empty() {
            return Err(Error::invalid("运行范围的前置条件需要输入记录"));
        }
        let Some(view) = view_for(def, &input.view) else {
            return Err(Error::invalid("流程输入视图不存在"));
        };
        for record_id in &record_ids {
            let row: Option<(Value, String, String, String)> = sqlx::query_as(
                "SELECT data,title,body,status FROM records
                 WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
            )
            .bind(record_id)
            .bind(loaded.row.id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some((data, title, body, status)) = row else {
                return Err(Error::invalid("输入记录不存在"));
            };
            let map = data.as_object().cloned().unwrap_or_default();
            let current = event_data(&map, &title, &body, &status);
            if !evaluate_conditions(Some(preconditions), view, &current, &current) {
                return Err(Error::detail(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "precondition_not_met",
                    "运行范围的前置条件未满足",
                    json!({ "record_id": record_id, "range_key": range.key }),
                ));
            }
        }
    }
    let role_assignments = resolve_role_assignments(tx, loaded, flow, &range).await?;
    let definition = super::policy::freeze(flow, def);
    let instance_id: Uuid = sqlx::query_scalar(
        "INSERT INTO flow_instances(tenant_id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,started_by,trigger_key,trigger_type)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id",
    )
    .bind(loaded.row.id)
    .bind(&flow.key)
    .bind(&flow.name)
    .bind(&range.key)
    .bind(&range.name)
    .bind(&definition)
    .bind(Value::Object(inputs.clone()))
    .bind(member)
    .bind(trigger_key)
    .bind(trigger_type)
    .fetch_one(&mut **tx)
    .await?;
    for assignment in &role_assignments {
        sqlx::query(
            "INSERT INTO instance_agent_roles(tenant_id,instance_id,role_key,assignment_no,
               binding_id,binding_revision,reason,assigned_by)
             VALUES(current_tenant(),$1,$2,1,$3,$4,'流程启动冻结',$5)
             ON CONFLICT(instance_id,role_key,assignment_no) DO NOTHING",
        )
        .bind(instance_id)
        .bind(&assignment.role_key)
        .bind(assignment.binding_id)
        .bind(assignment.binding_revision)
        .bind(member)
        .execute(&mut **tx)
        .await?;
    }
    for record_id in &record_ids {
        sqlx::query(
            "INSERT INTO instance_records(tenant_id,project_id,instance_id,record_id,record_revision,start_revision,kind,node_key,round)
             SELECT current_tenant(),$1,$2,r.id,r.revision,r.revision,'input',NULL,1 FROM records r WHERE r.id=$3 AND r.project_id=$1",
        )
        .bind(loaded.row.id)
        .bind(instance_id)
        .bind(record_id)
        .execute(&mut **tx)
        .await?;
    }
    snapshot_flow_code_policies(tx, loaded.row.id, instance_id, &record_ids).await?;
    let start_key = range.start.clone();
    let node = node_of(flow, &start_key).ok_or_else(|| Error::invalid("流程起始节点不存在"))?;
    if !range.allows_node(&start_key) {
        return Err(Error::invalid("局部范围入口不在范围内"));
    }
    let (_node_run, task_ids) = start_node(tx, loaded.row.id, instance_id, node, 1).await?;
    sqlx::query(
        "UPDATE flow_instances SET current_node=$1,current_round=1,updated_at=now() WHERE id=$2",
    )
    .bind(&start_key)
    .bind(instance_id)
    .execute(&mut **tx)
    .await?;
    if let Some(item_id) = plan_item_id {
        super::plan::bind_started_run(tx, loaded, instance_id, item_id, member).await?;
    } else if !matches!(trigger_type, "subflow") {
        let _ = super::plan::auto_bind_started_run(
            tx,
            loaded,
            instance_id,
            &flow.key,
            &range.key,
            &record_ids,
            member,
        )
        .await;
    }
    Ok((instance_id, start_key, task_ids))
}

#[utoipa::path(post,path="/projects/{id}/flows/{key}/instances",request_body=StartInput,responses((status=200,body=InstanceMutation),(status=403),(status=404),(status=422)))]
async fn start_instance(
    mut a: Auth,
    State(app): State<App>,
    Path((project_id, key)): Path<(Uuid, String)>,
    Json(input): Json<StartInput>,
) -> Result<Json<InstanceMutation>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.row.archived {
        return Err(Error::detail(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
            json!({}),
        ));
    }
    // The path key may be the main flow key or, for convenience, one of its
    // local range keys.
    let (flow, path_range) = match flow_of(&loaded.def, &key) {
        Some(flow) => (flow, None),
        None => {
            let found = loaded.def.flows.iter().find_map(|flow| {
                flow.ranges
                    .iter()
                    .any(|range| range.key == key)
                    .then_some((flow, Some(key.clone())))
            });
            let Some(found) = found else {
                return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "流程不存在"));
            };
            found
        }
    };
    let requested_range = input.range_key.clone().or(path_range);
    let trigger = match &input.trigger_key {
        Some(trigger_key) => loaded
            .def
            .triggers
            .iter()
            .find(|t| {
                t.key == *trigger_key
                    && t.target_flow == flow.key
                    && requested_range
                        .as_deref()
                        .is_none_or(|range| t.range_key == range)
            })
            .cloned(),
        None => loaded
            .def
            .triggers
            .iter()
            .find(|t| {
                t.target_flow == flow.key
                    && t.kind == "manual"
                    && t.enabled
                    && requested_range
                        .as_deref()
                        .is_none_or(|range| t.range_key == range)
            })
            .cloned(),
    };
    let Some(trigger) = trigger else {
        return a.deny("flows.start", &format!("{project_id}/{key}")).await;
    };
    if trigger.kind != "manual" || !trigger.enabled {
        return a.deny("flows.start", &format!("{project_id}/{key}")).await;
    }
    if !role_can_start(&trigger, &loaded.role, a.member) {
        return a.deny("flows.start", &format!("{project_id}/{key}")).await;
    }
    let range_key = requested_range.unwrap_or_else(|| trigger.range_key.clone());
    let range = effective_range(flow, &range_key)?;
    if let Some(flow_input) = &range.input
        && !trigger.views.is_empty()
        && !trigger.views.contains(&flow_input.view)
    {
        return a.deny("flows.start", &format!("{project_id}/{key}")).await;
    }
    // Manual triggers may restrict which records can start the flow. The
    // current record values are evaluated as both sides of the condition, so
    // value predicates (equals/contains/range/in) work while change predicates
    // correctly evaluate to false.
    let has_conditions = trigger.conditions.as_ref().is_some_and(|conditions| {
        !conditions.is_null() && !conditions.as_object().is_some_and(Map::is_empty)
    });
    if has_conditions {
        let Some(flow_input) = &range.input else {
            return Err(Error::invalid("记录条件需要流程配置输入视图"));
        };
        let Some(view) = view_for(&loaded.def, &flow_input.view) else {
            return Err(Error::invalid("流程输入视图不存在"));
        };
        if input.record_ids.is_empty() {
            return Err(Error::invalid("请选择满足记录条件的记录"));
        }
        for record_id in &input.record_ids {
            let row: Option<(Value, String, String, String)> = sqlx::query_as(
                "SELECT data,title,body,status FROM records
                 WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
            )
            .bind(record_id)
            .bind(project_id)
            .fetch_optional(&mut *a.tx)
            .await?;
            let Some((data, title, body, status)) = row else {
                return Err(Error::invalid("输入记录不存在"));
            };
            let map = data.as_object().cloned().unwrap_or_default();
            let current = event_data(&map, &title, &body, &status);
            if !evaluate_conditions(trigger.conditions.as_ref(), view, &current, &current) {
                return Err(Error::detail(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "condition_not_met",
                    "记录不满足发起条件",
                    json!({ "record_id": record_id }),
                ));
            }
        }
    }
    let (instance_id, start_key, task_ids) = begin_instance(
        &mut a.tx,
        &loaded.def,
        &loaded,
        flow,
        &range_key,
        Some(&trigger.key),
        "manual",
        &input.record_ids,
        &input.inputs,
        a.member,
        input.plan_item_id,
    )
    .await?;
    run_agent_tasks(&mut a.tx, project_id, &loaded, app.git_root()).await?;
    let latest: Option<(String, Option<String>)> =
        sqlx::query_as("SELECT status,current_node FROM flow_instances WHERE id=$1")
            .bind(instance_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let current_node = latest
        .and_then(|(_, node)| node)
        .unwrap_or_else(|| start_key.clone());
    let request_id = a
        .finish_id(
            "flows.start",
            format!("{project_id}/{instance_id} flow={key}"),
        )
        .await?;
    Ok(Json(InstanceMutation {
        request_id,
        instance_id,
        range_key,
        current_node,
        task_ids,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct InstanceRecordView {
    record_id: Uuid,
    title: String,
    view_key: String,
    status: String,
    revision: i32,
    kind: String,
    node_key: Option<String>,
    round: i32,
}

#[derive(Serialize, ToSchema, FromRow)]
struct NodeRunView {
    node_key: String,
    node_name: String,
    round: i32,
    status: String,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct ActionView {
    task_id: Uuid,
    action: String,
    target_node_key: Option<String>,
    reason: Option<String>,
    actor: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct InstanceDetail {
    id: Uuid,
    flow_key: String,
    flow_name: String,
    range_key: String,
    range_name: String,
    status: String,
    blocked_reason: Option<String>,
    current_node: Option<String>,
    current_node_name: Option<String>,
    current_round: i32,
    trigger_key: Option<String>,
    trigger_type: String,
    inputs: Value,
    started_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
    records: Vec<InstanceRecordView>,
    nodes: Vec<NodeRunView>,
    tasks: Vec<TaskView>,
    waits: Vec<WaitView>,
    actions: Vec<ActionView>,
}

#[utoipa::path(get,path="/projects/{id}/instances/{instance}",responses((status=200,body=InstanceDetail),(status=403),(status=404)))]
async fn instance_detail(
    mut a: Auth,
    Path((project_id, instance_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<InstanceDetail>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let instance: Option<InstanceRow> = sqlx::query_as(
        "SELECT i.id,i.project_id,i.flow_key,i.flow_name,i.range_key,i.range_name,i.definition,i.inputs,i.status,i.current_node,
           i.current_round,i.started_by,i.trigger_key,i.trigger_type,i.exit_reached,i.blocked_reason,i.created_at,i.updated_at,i.completed_at
         FROM flow_instances i WHERE i.id=$1 AND i.project_id=$2",
    )
    .bind(instance_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(instance) = instance else {
        return a.deny("flows.read", &instance_id.to_string()).await;
    };
    let started_by: String = sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
        .bind(instance.started_by)
        .fetch_one(&mut *a.tx)
        .await?;
    let flow = flow_from_instance(&instance)?;
    let current_node_name = instance
        .current_node
        .as_deref()
        .and_then(|key| node_of(&flow, key))
        .map(|n| n.name.clone());
    let records: Vec<InstanceRecordView> = sqlx::query_as(
        "SELECT r.id record_id,r.title,r.view_key,r.status,r.revision,ir.kind,ir.node_key,ir.round
         FROM instance_records ir JOIN records r ON r.id=ir.record_id
         WHERE ir.project_id=$1 AND ir.instance_id=$2 ORDER BY ir.created_at,ir.id",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let nodes: Vec<NodeRunView> = sqlx::query_as(
        "SELECT node_key,node_name,round,status,created_at,completed_at FROM node_runs
         WHERE project_id=$1 AND instance_id=$2 ORDER BY created_at,id",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let task_rows: Vec<TaskJoined> = sqlx::query_as(
        "SELECT t.*,i.flow_key,i.flow_name,i.range_key,i.definition,m.name assignee_name,
           (SELECT ta.reason FROM task_actions ta WHERE ta.task_id=t.id AND ta.action='agent_failed'
            ORDER BY ta.created_at DESC LIMIT 1) failure_reason
         FROM tasks t JOIN flow_instances i ON i.id=t.instance_id
         LEFT JOIN memberships m ON m.id=t.assignee_membership_id
         WHERE t.project_id=$1 AND t.instance_id=$2 ORDER BY t.created_at,t.id",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut tasks = Vec::new();
    for task_row in &task_rows {
        tasks.push(task_view(
            &loaded.def,
            task_row,
            &loaded.role,
            a.member,
            a.admin,
        )?);
    }
    let action_rows: Vec<ActionView> = sqlx::query_as(
        "SELECT ta.task_id,ta.action,ta.target_node_key,ta.reason,m.name actor,ta.created_at
         FROM task_actions ta JOIN memberships m ON m.id=ta.actor_membership_id
         WHERE ta.project_id=$1 AND ta.instance_id=$2 ORDER BY ta.created_at DESC,ta.id DESC LIMIT 100",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let waits = instance_wait_rows(&mut a.tx, project_id, instance_id)
        .await?
        .into_iter()
        .map(|row| wait_view(row, &loaded.role, a.member, a.admin))
        .collect();
    Ok(Json(InstanceDetail {
        id: instance.id,
        flow_key: instance.flow_key,
        flow_name: instance.flow_name,
        range_key: instance.range_key.clone(),
        range_name: instance
            .range_name
            .clone()
            .unwrap_or_else(|| "全程".to_owned()),
        status: instance.status,
        blocked_reason: instance.blocked_reason,
        current_node: instance.current_node,
        current_node_name,
        current_round: instance.current_round,
        trigger_key: instance.trigger_key,
        trigger_type: instance.trigger_type,
        inputs: instance.inputs,
        started_by,
        created_at: instance.created_at,
        updated_at: instance.updated_at,
        completed_at: instance.completed_at,
        records,
        nodes,
        tasks,
        waits,
        actions: action_rows,
    }))
}

#[derive(Serialize, ToSchema)]
struct WaitReleaseResult {
    request_id: Uuid,
    wait_id: Uuid,
    status: String,
    instance_id: Uuid,
    instance_status: String,
    current_node: Option<String>,
    task_ids: Vec<Uuid>,
}

#[utoipa::path(post,path="/projects/{id}/instances/{instance}/waits/{wait}/release",responses((status=200,body=WaitReleaseResult),(status=403),(status=409)))]
async fn release_wait(
    mut a: Auth,
    State(app): State<App>,
    Path((project_id, instance_id, wait_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<WaitReleaseResult>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let row: Option<(String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT target_node_key,status,follower_membership_id FROM flow_waits
         WHERE id=$1 AND instance_id=$2 AND project_id=$3 FOR UPDATE",
    )
    .bind(wait_id)
    .bind(instance_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((target_key, status, follower)) = row else {
        return a.deny("flows.wait", &wait_id.to_string()).await;
    };
    if status != "waiting" {
        return Err(Error::new(StatusCode::CONFLICT, "conflict", "等待项已处理"));
    }
    let allowed =
        a.admin || follower == Some(a.member) || matches!(loaded.role.as_str(), "owner" | "editor");
    if !allowed {
        return a.deny("flows.wait", &wait_id.to_string()).await;
    }
    let instance: Option<InstanceRow> = sqlx::query_as(
        "SELECT id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,status,current_node,current_round,
           started_by,trigger_key,trigger_type,exit_reached,blocked_reason,created_at,updated_at,completed_at
         FROM flow_instances WHERE id=$1 AND project_id=$2",
    )
    .bind(instance_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(mut instance) = instance else {
        return a.deny("flows.wait", &wait_id.to_string()).await;
    };
    if instance.status != "running" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "流程实例已结束",
        ));
    }
    let flow = flow_from_instance(&instance)?;
    if node_of(&flow, &target_key).is_none() {
        return Err(Error::invalid("等待目标节点不存在"));
    }
    sqlx::query(
        "UPDATE flow_waits SET status='released',released_by=$1,released_at=now(),updated_at=now()
         WHERE id=$2",
    )
    .bind(a.member)
    .bind(wait_id)
    .execute(&mut *a.tx)
    .await?;
    let mut task_ids = Vec::new();
    start_branch(
        &mut a.tx,
        project_id,
        &instance,
        &flow,
        &target_key,
        instance.current_round,
        &mut task_ids,
    )
    .await?;
    refresh_instance_state(&mut a.tx, &mut instance).await?;
    if instance.status == "completed" {
        notify_instance_completed(&mut a.tx, project_id, instance.id).await?;
    }
    run_agent_tasks(&mut a.tx, project_id, &loaded, app.git_root()).await?;
    reload_instance(&mut a.tx, &mut instance).await?;
    let request_id = a
        .finish_id(
            "flows.wait.release",
            format!("{project_id}/{instance_id}/{wait_id}"),
        )
        .await?;
    Ok(Json(WaitReleaseResult {
        request_id,
        wait_id,
        status: "released".into(),
        instance_id,
        instance_status: instance.status.clone(),
        current_node: instance.current_node.clone(),
        task_ids,
    }))
}

#[derive(Deserialize, Serialize, ToSchema)]
pub(crate) struct TaskActionInput {
    pub(crate) action: String,
    pub(crate) expected_task_version: i32,
    #[serde(default)]
    pub(crate) expected_record_revision: Option<i32>,
    #[serde(default)]
    pub(crate) record_id: Option<Uuid>,
    #[serde(default)]
    pub(crate) target_node_key: Option<String>,
    #[serde(default)]
    pub(crate) reason: Option<String>,
    #[serde(default)]
    pub(crate) assignee_membership_id: Option<Uuid>,
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct TaskActionResult {
    pub(crate) request_id: Uuid,
    pub(crate) task_id: Uuid,
    pub(crate) task_version: i32,
    pub(crate) status: String,
    pub(crate) instance_id: Uuid,
    pub(crate) instance_status: String,
    pub(crate) current_node: Option<String>,
    pub(crate) next_task_ids: Vec<Uuid>,
    pub(crate) record_ids: Vec<Uuid>,
}

pub(crate) struct DelegationTaskContext {
    pub task_version: i32,
    pub record_revision: i32,
    pub completion_action: String,
    pub input_snapshot: Value,
    pub required_capabilities: Vec<String>,
}

pub(crate) async fn delegation_task_context(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    task_id: Uuid,
    record_id: Uuid,
    member: Uuid,
    admin: bool,
) -> Result<DelegationTaskContext> {
    let Some((task, instance)) = load_task(tx, project_id, task_id).await? else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "任务不存在"));
    };
    if instance.status != "running" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "流程实例已结束",
        ));
    }
    let flow = flow_from_instance(&instance)?;
    let node = node_of(&flow, &task.node_key)
        .cloned()
        .ok_or_else(|| Error::invalid("任务节点不存在"))?;
    if !can_operate(&task, &node, &loaded.role, member, admin) {
        if task.mode == "claim" && task.assignee_membership_id.is_none() {
            return Err(Error::new(StatusCode::CONFLICT, "conflict", "请先认领任务"));
        }
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号不能办理该任务",
        ));
    }
    let records = instance_records(tx, project_id, instance.id).await?;
    let record = records
        .iter()
        .find(|record| record.record_id == record_id)
        .ok_or_else(|| Error::invalid("记录不在此流程实例中"))?;
    let allowed = ["approve", "submit"]
        .into_iter()
        .filter(|action| {
            task_allowed_actions(
                &task,
                &node,
                &loaded.def,
                &flow,
                &loaded.role,
                member,
                admin,
            )
            .iter()
            .any(|allowed| allowed == action)
                && record_target_allowed(&node, &loaded.def, &loaded.role, record, action, member)
        })
        .collect::<Vec<_>>();
    let Some(completion_action) = allowed.first().copied() else {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "当前任务没有可委托的提交或审核动作",
        ));
    };
    let detail: Option<(String, String, Value)> = sqlx::query_as(
        "SELECT title,body,data FROM records WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
    )
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    let (title, body, data) = detail.ok_or_else(|| Error::invalid("记录不存在或已删除"))?;
    Ok(DelegationTaskContext {
        task_version: task.version,
        record_revision: record.revision,
        completion_action: completion_action.to_owned(),
        required_capabilities: node.required_capabilities.clone(),
        input_snapshot: json!({
            "project_id": project_id,
            "task_id": task_id,
            "instance_id": instance.id,
            "flow": {"key": instance.flow_key, "name": instance.flow_name},
            "range": {"key": instance.range_key, "name": instance.range_name},
            "node": {
                "key": node.key,
                "name": node.name,
                "description": node.description,
                "instructions": node.instructions,
            },
            "record": {
                "id": record_id,
                "view_key": record.view_key,
                "title": title,
                "body": body,
                "data": data,
                "revision": record.revision,
            },
        }),
    })
}

async fn load_task(
    tx: &mut Tx,
    project_id: Uuid,
    task_id: Uuid,
) -> Result<Option<(TaskRow, InstanceRow)>> {
    let task: Option<TaskRow> = sqlx::query_as("SELECT * FROM tasks WHERE id=$1 AND project_id=$2")
        .bind(task_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
    let Some(task) = task else {
        return Ok(None);
    };
    let instance: Option<InstanceRow> = sqlx::query_as(
        "SELECT id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,status,current_node,current_round,
           started_by,trigger_key,trigger_type,exit_reached,blocked_reason,created_at,updated_at,completed_at
         FROM flow_instances WHERE id=$1 AND project_id=$2",
    )
    .bind(task.instance_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(instance.map(|i| (task, i)))
}

async fn complete_instance(tx: &mut Tx, instance_id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE flow_instances SET status='completed',current_node=NULL,completed_at=now(),updated_at=now() WHERE id=$1",
    )
    .bind(instance_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn cancel_instance_tree(tx: &mut Tx, project_id: Uuid, root: Uuid) -> Result<()> {
    let mut queue = VecDeque::from([root]);
    while let Some(instance_id) = queue.pop_front() {
        let children: Vec<Uuid> = sqlx::query_scalar(
            "SELECT child_instance_id FROM flow_subflows
             WHERE project_id=$1 AND parent_instance_id=$2 AND status='running'",
        )
        .bind(project_id)
        .bind(instance_id)
        .fetch_all(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE flow_subflows SET status='cancelled',completed_at=now()
             WHERE project_id=$1 AND parent_instance_id=$2 AND status='running'",
        )
        .bind(project_id)
        .bind(instance_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE flow_instances SET status='cancelled',current_node=NULL,
               completed_at=COALESCE(completed_at,now()),updated_at=now()
             WHERE id=$1 AND project_id=$2 AND status='running'",
        )
        .bind(instance_id)
        .bind(project_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE tasks SET status='cancelled',version=version+1,updated_at=now()
             WHERE project_id=$1 AND instance_id=$2 AND status IN ('pending','claimed','failed')",
        )
        .bind(project_id)
        .bind(instance_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE node_runs SET status='cancelled',completed_at=now()
             WHERE project_id=$1 AND instance_id=$2 AND status='active'",
        )
        .bind(project_id)
        .bind(instance_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE flow_waits SET status='cancelled',updated_at=now()
             WHERE project_id=$1 AND instance_id=$2 AND status='waiting'",
        )
        .bind(project_id)
        .bind(instance_id)
        .execute(&mut **tx)
        .await?;
        for child in children {
            queue.push_back(child);
        }
    }
    Ok(())
}

async fn node_run_exists(
    tx: &mut Tx,
    instance_id: Uuid,
    node_key: &str,
    round: i32,
) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM node_runs WHERE instance_id=$1 AND node_key=$2 AND round=$3
          AND status IN ('active','completed','returned','superseded'))",
    )
    .bind(instance_id)
    .bind(node_key)
    .bind(round)
    .fetch_one(&mut **tx)
    .await?)
}

async fn join_ready(
    tx: &mut Tx,
    instance_id: Uuid,
    flow: &FlowDef,
    node_key: &str,
    range: &EffectiveRange,
) -> Result<bool> {
    let mut predecessors: Vec<&str> = flow
        .edges
        .iter()
        .filter(|edge| {
            edge.to == node_key && edge.kind != "return" && range.allows_node(edge.from.as_str())
        })
        .map(|edge| edge.from.as_str())
        .collect();
    predecessors.sort_unstable();
    predecessors.dedup();
    if predecessors.is_empty() {
        return Ok(true);
    }
    for predecessor in predecessors {
        // Only the latest run counts. A return supersedes the affected path
        // and starts a fresh run, while untouched parallel branches keep their
        // latest completed run and are reused.
        let status: Option<String> = sqlx::query_scalar(
            "SELECT status FROM node_runs WHERE instance_id=$1 AND node_key=$2
             ORDER BY created_at DESC,id DESC LIMIT 1",
        )
        .bind(instance_id)
        .bind(predecessor)
        .fetch_optional(&mut **tx)
        .await?;
        if status.as_deref() != Some("completed") {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn start_branch(
    tx: &mut Tx,
    project_id: Uuid,
    instance: &InstanceRow,
    flow: &FlowDef,
    target_key: &str,
    round: i32,
    task_ids: &mut Vec<Uuid>,
) -> Result<()> {
    let Some(target) = node_of(flow, target_key) else {
        return Ok(());
    };
    let range = effective_range(flow, &instance.range_key)?;
    if !range.allows_node(target_key) {
        return Ok(());
    }
    if target.join && !join_ready(tx, instance.id, flow, target_key, &range).await? {
        return Ok(());
    }
    if node_run_exists(tx, instance.id, target_key, round).await? {
        return Ok(());
    }
    let (_, tasks) = start_node(tx, project_id, instance.id, target, round).await?;
    task_ids.extend(tasks);
    Ok(())
}

fn path_between(flow: &FlowDef, from: &str, to: &str, range: &EffectiveRange) -> Vec<String> {
    if from == to {
        return vec![from.to_owned()];
    }
    let mut parents: HashMap<String, String> = HashMap::new();
    let mut seen: HashSet<String> = HashSet::from([from.to_owned()]);
    let mut queue = VecDeque::from([from.to_owned()]);
    while let Some(current) = queue.pop_front() {
        for edge in flow
            .edges
            .iter()
            .filter(|edge| edge.from == current && edge.kind != "return")
        {
            if !range.allows_node(edge.to.as_str()) || !seen.insert(edge.to.clone()) {
                continue;
            }
            parents.insert(edge.to.clone(), current.clone());
            if edge.to == to {
                let mut path = vec![to.to_owned()];
                let mut cursor = to.to_owned();
                while let Some(parent) = parents.get(&cursor) {
                    path.push(parent.clone());
                    cursor = parent.clone();
                }
                path.reverse();
                return path;
            }
            queue.push_back(edge.to.clone());
        }
    }
    vec![from.to_owned(), to.to_owned()]
}

async fn refresh_instance_state(tx: &mut Tx, instance: &mut InstanceRow) -> Result<()> {
    let active: Option<String> = sqlx::query_scalar(
        "SELECT node_key FROM node_runs WHERE instance_id=$1 AND status='active'
         ORDER BY created_at,id LIMIT 1",
    )
    .bind(instance.id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(active) = active {
        sqlx::query("UPDATE flow_instances SET current_node=$1,updated_at=now() WHERE id=$2")
            .bind(&active)
            .bind(instance.id)
            .execute(&mut **tx)
            .await?;
        instance.current_node = Some(active);
        instance.status = "running".into();
        return Ok(());
    }
    let waiting: Option<String> = sqlx::query_scalar(
        "SELECT target_node_key FROM flow_waits WHERE instance_id=$1 AND status='waiting'
         ORDER BY created_at,id LIMIT 1",
    )
    .bind(instance.id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(target) = waiting {
        sqlx::query("UPDATE flow_instances SET current_node=$1,updated_at=now() WHERE id=$2")
            .bind(&target)
            .bind(instance.id)
            .execute(&mut **tx)
            .await?;
        instance.current_node = Some(target);
        instance.status = "running".into();
        return Ok(());
    }
    let subflow_target: Option<String> = sqlx::query_scalar(
        "SELECT parent_target_node_key FROM flow_subflows
         WHERE parent_instance_id=$1 AND status='running'
         ORDER BY created_at,id LIMIT 1",
    )
    .bind(instance.id)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some(target) = subflow_target {
        sqlx::query("UPDATE flow_instances SET current_node=$1,updated_at=now() WHERE id=$2")
            .bind(&target)
            .bind(instance.id)
            .execute(&mut **tx)
            .await?;
        instance.current_node = Some(target);
        instance.status = "running".into();
        return Ok(());
    }
    // No runnable node, wait or subflow remains. A local range may only finish
    // when one of its declared exits was reached; an exhausted branch without
    // an exit must stay visible as blocked instead of looking successful.
    let flow = flow_from_instance(instance)?;
    let range = effective_range(&flow, &instance.range_key)?;
    let reason = instance.blocked_reason.clone().or_else(|| {
        if range.full || instance.exit_reached {
            None
        } else {
            Some("范围内已无待办，但没有命中声明的出口".to_owned())
        }
    });
    if let Some(reason) = reason {
        sqlx::query(
            "UPDATE flow_instances SET status='blocked',blocked_reason=$1,current_node=NULL,updated_at=now() WHERE id=$2",
        )
        .bind(&reason)
        .bind(instance.id)
        .execute(&mut **tx)
        .await?;
        instance.status = "blocked".into();
        instance.blocked_reason = Some(reason);
        instance.current_node = None;
        return Ok(());
    }
    complete_instance(tx, instance.id).await?;
    instance.status = "completed".into();
    instance.current_node = None;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn create_wait(
    tx: &mut Tx,
    project_id: Uuid,
    instance: &InstanceRow,
    node: &NodeDef,
    edge: &EdgeDef,
    actor: Uuid,
) -> Result<()> {
    let spec = edge
        .wait
        .as_ref()
        .ok_or_else(|| Error::invalid("等待连线缺少等待说明"))?;
    let due = spec
        .due_hours
        .map(|hours| Utc::now() + Duration::hours(i64::from(hours)));
    sqlx::query(
        "INSERT INTO flow_waits(tenant_id,project_id,instance_id,from_node_key,target_node_key,
           kind,description,follower_membership_id,due_at,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9)",
    )
    .bind(project_id)
    .bind(instance.id)
    .bind(&node.key)
    .bind(&edge.to)
    .bind(&spec.kind)
    .bind(&spec.description)
    .bind(spec.follower_membership_id)
    .bind(due)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

/// Walks the recorded call chain (flow_subflows) and reports whether calling
/// the target flow/range would revisit an active ancestor.
async fn lineage_contains(
    tx: &mut Tx,
    instance_id: Uuid,
    target_flow: &str,
    target_range: &str,
) -> Result<bool> {
    let mut current = Some(instance_id);
    let mut seen = HashSet::new();
    while let Some(id) = current {
        if !seen.insert(id) {
            return Ok(true);
        }
        let pair: Option<(String, String)> =
            sqlx::query_as("SELECT flow_key,range_key FROM flow_instances WHERE id=$1")
                .bind(id)
                .fetch_optional(&mut **tx)
                .await?;
        let Some((flow_key, range_key)) = pair else {
            break;
        };
        if flow_key == target_flow && range_key == target_range {
            return Ok(true);
        }
        current = sqlx::query_scalar(
            "SELECT parent_instance_id FROM flow_subflows WHERE child_instance_id=$1 LIMIT 1",
        )
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
async fn start_subflow(
    tx: &mut Tx,
    project_id: Uuid,
    loaded: &Loaded,
    instance: &InstanceRow,
    node: &NodeDef,
    edge: &EdgeDef,
    actor: Uuid,
) -> Result<()> {
    let child_key = edge
        .subflow
        .as_deref()
        .ok_or_else(|| Error::invalid("子流程连线缺少目标流程"))?;
    let Some(child_flow) = flow_of(&loaded.def, child_key) else {
        return Err(Error::invalid("子流程不存在"));
    };
    let records = instance_records(tx, project_id, instance.id).await?;
    let child_range_key = edge
        .subflow_range
        .clone()
        .unwrap_or_else(|| FULL_RANGE.to_owned());
    let child_range = effective_range(child_flow, &child_range_key)?;
    let child_view = child_range.input.as_ref().map(|input| input.view.as_str());
    let matching: Vec<&InstanceRecordRow> = match child_view {
        Some(view) => records
            .iter()
            .filter(|record| record.view_key == view)
            .collect(),
        None => vec![],
    };
    if child_view.is_some() && matching.is_empty() {
        return Err(Error::invalid("子流程没有匹配的关联记录"));
    }
    if lineage_contains(tx, instance.id, child_flow.key.as_str(), &child_range_key).await? {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "recursive_call",
            "调用链已包含该流程范围，不能递归调用",
            json!({ "flow_key": child_flow.key, "range_key": child_range_key }),
        ));
    }
    let trigger_key = format!("subflow:{}", node.key);
    let mut child_ids = Vec::new();
    if matching.is_empty() {
        let (child_id, _, _) = begin_instance(
            tx,
            &loaded.def,
            loaded,
            child_flow,
            &child_range_key,
            Some(&trigger_key),
            "subflow",
            &[],
            &Map::new(),
            actor,
            None,
        )
        .await?;
        child_ids.push(child_id);
    } else {
        for record in matching {
            let (child_id, _, _) = begin_instance(
                tx,
                &loaded.def,
                loaded,
                child_flow,
                &child_range_key,
                Some(&trigger_key),
                "subflow",
                &[record.record_id],
                &Map::new(),
                actor,
                None,
            )
            .await?;
            child_ids.push(child_id);
        }
    }
    for child_id in child_ids {
        sqlx::query(
            "INSERT INTO flow_subflows(tenant_id,project_id,parent_instance_id,parent_node_key,
               parent_target_node_key,parent_round,child_instance_id)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)",
        )
        .bind(project_id)
        .bind(instance.id)
        .bind(&node.key)
        .bind(&edge.to)
        .bind(instance.current_round)
        .bind(child_id)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn notify_instance_completed(
    tx: &mut Tx,
    project_id: Uuid,
    completed_instance: Uuid,
) -> Result<()> {
    let mut queue = VecDeque::from([completed_instance]);
    while let Some(child_id) = queue.pop_front() {
        let child_status: Option<String> =
            sqlx::query_scalar("SELECT status FROM flow_instances WHERE id=$1 AND project_id=$2")
                .bind(child_id)
                .bind(project_id)
                .fetch_optional(&mut **tx)
                .await?;
        match child_status.as_deref() {
            Some("completed") => {}
            Some("cancelled") => {
                // A cancelled child is never a successful receipt. The caller
                // applies the policy configured on the calling edge.
                let parent: Option<(Uuid, String, String)> = sqlx::query_as(
                    "UPDATE flow_subflows SET status='cancelled',completed_at=now()
                     WHERE child_instance_id=$1 AND status='running'
                     RETURNING parent_instance_id,parent_node_key,parent_target_node_key",
                )
                .bind(child_id)
                .fetch_optional(&mut **tx)
                .await?;
                if let Some((parent_id, parent_node, target)) = parent {
                    let parent_instance: Option<InstanceRow> = sqlx::query_as(
                        "SELECT id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,status,current_node,
                           current_round,started_by,trigger_key,trigger_type,exit_reached,blocked_reason,created_at,updated_at,completed_at
                         FROM flow_instances WHERE id=$1 AND project_id=$2",
                    )
                    .bind(parent_id)
                    .bind(project_id)
                    .fetch_optional(&mut **tx)
                    .await?;
                    if let Some(mut parent_instance) = parent_instance
                        && parent_instance.status == "running"
                    {
                        let flow = flow_from_instance(&parent_instance).ok();
                        let edge = flow.as_ref().and_then(|flow| {
                            flow.edges
                                .iter()
                                .find(|edge| {
                                    edge.from == parent_node
                                        && edge.to == target
                                        && edge.kind == "subflow"
                                })
                                .cloned()
                        });
                        let policy = edge
                            .as_ref()
                            .and_then(|edge| edge.on_cancel.as_deref())
                            .unwrap_or("block");
                        match policy {
                            "cancel" => {
                                cancel_instance_tree(tx, project_id, parent_id).await?;
                                queue.push_back(parent_id);
                            }
                            "retry" => {
                                let cancelled_count: i64 = sqlx::query_scalar(
                                    "SELECT count(*) FROM flow_subflows
                                     WHERE parent_instance_id=$1 AND parent_node_key=$2
                                       AND parent_target_node_key=$3 AND status='cancelled'",
                                )
                                .bind(parent_id)
                                .bind(&parent_node)
                                .bind(&target)
                                .fetch_one(&mut **tx)
                                .await?;
                                let mut started = false;
                                if cancelled_count < 3
                                    && let Some(child_instance) = sqlx::query_as::<_, InstanceRow>(
                                        "SELECT id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,status,current_node,
                                           current_round,started_by,trigger_key,trigger_type,exit_reached,blocked_reason,created_at,updated_at,completed_at
                                         FROM flow_instances WHERE id=$1 AND project_id=$2",
                                    )
                                    .bind(child_id)
                                    .bind(project_id)
                                    .fetch_optional(&mut **tx)
                                    .await?
                                    && let Some(loaded) =
                                        load(tx, parent_instance.started_by, true, project_id)
                                            .await?
                                {
                                    let child_flow = flow_from_instance(&child_instance);
                                    let child_inputs: Vec<Uuid> = sqlx::query_scalar(
                                        "SELECT record_id FROM instance_records
                                         WHERE instance_id=$1 AND project_id=$2 AND kind='input'
                                         ORDER BY created_at,id",
                                    )
                                    .bind(child_id)
                                    .bind(project_id)
                                    .fetch_all(&mut **tx)
                                    .await?;
                                    if let Ok(child_flow) = child_flow
                                        && !lineage_contains(
                                            tx,
                                            parent_id,
                                            &child_instance.flow_key,
                                            &child_instance.range_key,
                                        )
                                        .await?
                                    {
                                        let inputs = child_instance
                                            .inputs
                                            .as_object()
                                            .cloned()
                                            .unwrap_or_default();
                                        if let Ok((new_child, _, _)) = begin_instance(
                                            tx,
                                            &loaded.def,
                                            &loaded,
                                            &child_flow,
                                            &child_instance.range_key,
                                            Some(&format!("subflow:{}", parent_node)),
                                            "subflow",
                                            &child_inputs,
                                            &inputs,
                                            parent_instance.started_by,
                                            None,
                                        )
                                        .await
                                        {
                                            sqlx::query(
                                                "INSERT INTO flow_subflows(tenant_id,project_id,parent_instance_id,
                                                   parent_node_key,parent_target_node_key,parent_round,child_instance_id)
                                                 VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)",
                                            )
                                            .bind(project_id)
                                            .bind(parent_id)
                                            .bind(&parent_node)
                                            .bind(&target)
                                            .bind(parent_instance.current_round)
                                            .bind(new_child)
                                            .execute(&mut **tx)
                                            .await?;
                                            started = true;
                                        }
                                    }
                                }
                                if started {
                                    refresh_instance_state(tx, &mut parent_instance).await?;
                                } else {
                                    sqlx::query(
                                        "UPDATE flow_instances SET blocked_reason=$1,updated_at=now()
                                         WHERE id=$2 AND blocked_reason IS NULL",
                                    )
                                    .bind("被调用的局部实例已取消，补办未能成功，调用方需人工处理")
                                    .bind(parent_id)
                                    .execute(&mut **tx)
                                    .await?;
                                    parent_instance.blocked_reason = Some(
                                        "被调用的局部实例已取消，补办未能成功，调用方需人工处理"
                                            .into(),
                                    );
                                    refresh_instance_state(tx, &mut parent_instance).await?;
                                }
                            }
                            _ => {
                                sqlx::query(
                                    "UPDATE flow_instances SET blocked_reason=$1,updated_at=now()
                                     WHERE id=$2 AND blocked_reason IS NULL",
                                )
                                .bind("被调用的局部实例已取消，调用方需补办、改派或终止")
                                .bind(parent_id)
                                .execute(&mut **tx)
                                .await?;
                                parent_instance.blocked_reason =
                                    Some("被调用的局部实例已取消，调用方需补办、改派或终止".into());
                                refresh_instance_state(tx, &mut parent_instance).await?;
                            }
                        }
                    }
                }
                continue;
            }
            _ => continue,
        }
        let parent: Option<(Uuid, String, String)> = sqlx::query_as(
            "UPDATE flow_subflows SET status='completed',completed_at=now()
             WHERE child_instance_id=$1 AND status='running'
             RETURNING parent_instance_id,parent_node_key,parent_target_node_key",
        )
        .bind(child_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((parent_id, parent_node, target)) = parent else {
            continue;
        };
        let remaining: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM flow_subflows
             WHERE parent_instance_id=$1 AND parent_node_key=$2 AND parent_target_node_key=$3
               AND status='running'",
        )
        .bind(parent_id)
        .bind(&parent_node)
        .bind(&target)
        .fetch_one(&mut **tx)
        .await?;
        if remaining > 0 {
            continue;
        }
        let parent_instance: Option<InstanceRow> = sqlx::query_as(
            "SELECT id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,status,current_node,
               current_round,started_by,trigger_key,trigger_type,exit_reached,blocked_reason,created_at,updated_at,completed_at
             FROM flow_instances WHERE id=$1 AND project_id=$2",
        )
        .bind(parent_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some(mut parent_instance) = parent_instance else {
            continue;
        };
        if parent_instance.status != "running" {
            continue;
        }
        if parent_instance.blocked_reason.is_some() {
            // One of the called instances failed or was cancelled; do not
            // advance the caller as if every required result arrived.
            refresh_instance_state(tx, &mut parent_instance).await?;
            continue;
        }
        let Ok(flow) = flow_from_instance(&parent_instance) else {
            continue;
        };
        if node_of(&flow, &target).is_none() {
            continue;
        }
        let mut task_ids = Vec::new();
        start_branch(
            tx,
            project_id,
            &parent_instance,
            &flow,
            &target,
            parent_instance.current_round,
            &mut task_ids,
        )
        .await?;
        refresh_instance_state(tx, &mut parent_instance).await?;
        if parent_instance.status == "completed" {
            queue.push_back(parent_instance.id);
        }
    }
    Ok(())
}

fn agent_id_of(node: &NodeDef) -> Option<Uuid> {
    node.executor.as_ref().and_then(|executor| {
        if executor.kind == "agent" {
            executor
                .agent
                .as_deref()
                .and_then(|value| Uuid::parse_str(value).ok())
        } else {
            None
        }
    })
}

struct ResolvedNodeAgent {
    agent_id: Uuid,
    agent_version: i32,
    agent_name: String,
    definition: Value,
    active: bool,
    binding_id: Option<Uuid>,
    binding_revision: Option<i32>,
}

/// 解析节点执行者：角色节点只能读启动时冻结的实例职责分配；旧节点按
/// executor.agent/agent_version 解析。两者都返回实际使用的版本与定义。
async fn resolve_node_agent(
    tx: &mut Tx,
    instance_id: Uuid,
    node: &NodeDef,
) -> Result<Option<ResolvedNodeAgent>> {
    let Some(executor) = node.executor.as_ref() else {
        return Ok(None);
    };
    if executor.kind != "agent" {
        return Ok(None);
    }
    let (agent_id, pinned, binding_id, binding_revision) = if let Some(role_key) = executor
        .role_key
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let row: Option<(Uuid, i32, Uuid, i32)> = sqlx::query_as(
            "SELECT iar.binding_id,iar.binding_revision,br.agent_id,br.agent_version
                 FROM instance_agent_roles iar
                 JOIN agent_binding_revisions br
                   ON br.tenant_id=iar.tenant_id AND br.binding_id=iar.binding_id
                  AND br.revision=iar.binding_revision
                 WHERE iar.instance_id=$1 AND iar.role_key=$2
                 ORDER BY iar.assignment_no DESC LIMIT 1",
        )
        .bind(instance_id)
        .bind(role_key)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((binding_id, binding_revision, agent_id, agent_version)) = row else {
            return Ok(None);
        };
        (
            agent_id,
            Some(agent_version),
            Some(binding_id),
            Some(binding_revision),
        )
    } else {
        let Some(agent_id) = agent_id_of(node) else {
            return Ok(None);
        };
        (agent_id, executor.agent_version, None, None)
    };
    let agent_row: Option<(String, Value, i32, bool)> = if let Some(version) = pinned {
        sqlx::query_as(
            "SELECT a.name,av.snapshot,av.version,a.active FROM agents a
             JOIN agent_versions av ON av.agent_id=a.id AND av.version=$2 WHERE a.id=$1",
        )
        .bind(agent_id)
        .bind(version)
        .fetch_optional(&mut **tx)
        .await?
    } else {
        sqlx::query_as("SELECT name,draft,version,active FROM agents WHERE id=$1")
            .bind(agent_id)
            .fetch_optional(&mut **tx)
            .await?
    };
    let Some((agent_name, definition, agent_version, active)) = agent_row else {
        return Ok(None);
    };
    Ok(Some(ResolvedNodeAgent {
        agent_id,
        agent_version,
        agent_name,
        definition,
        active,
        binding_id,
        binding_revision,
    }))
}

#[derive(Clone)]
struct FrozenRoleAssignment {
    role_key: String,
    binding_id: Uuid,
    binding_revision: i32,
}

/// 按本次启动范围收集 role_key 自动节点并核对项目职责分配。
async fn resolve_role_assignments(
    tx: &mut Tx,
    loaded: &Loaded,
    flow: &FlowDef,
    range: &EffectiveRange,
) -> Result<Vec<FrozenRoleAssignment>> {
    let mut roles: std::collections::BTreeMap<String, std::collections::BTreeSet<String>> =
        std::collections::BTreeMap::new();
    for node in &flow.nodes {
        if !range.allows_node(&node.key) {
            continue;
        }
        let Some(executor) = node.executor.as_ref() else {
            continue;
        };
        if executor.kind != "agent" {
            continue;
        }
        if let Some(role_key) = executor
            .role_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            let required = roles.entry(role_key.to_owned()).or_default();
            for capability in &node.required_capabilities {
                required.insert(capability.clone());
            }
        }
    }
    let mut resolved = Vec::new();
    let mut blockers = Vec::new();
    for (role_key, required) in roles {
        let assignment: Option<(Option<Uuid>,)> = sqlx::query_as(
            "SELECT binding_id FROM project_agent_roles WHERE project_id=$1 AND role_key=$2",
        )
        .bind(loaded.row.id)
        .bind(&role_key)
        .fetch_optional(&mut **tx)
        .await?;
        let binding_id = match assignment.and_then(|(binding,)| binding) {
            Some(binding) => binding,
            None => {
                blockers.push(json!({
                    "code":"role_unassigned","role_key":role_key,"remedy":"assign_role"
                }));
                continue;
            }
        };
        let binding: Option<(String, i32)> = sqlx::query_as(
            "SELECT status,current_revision FROM agent_bindings
             WHERE id=$1 AND tenant_id=current_tenant()",
        )
        .bind(binding_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((status, revision)) = binding else {
            blockers.push(json!({
                "code":"binding_missing","role_key":role_key,"binding_id":binding_id,
                "remedy":"assign_role"
            }));
            continue;
        };
        if status != "active" {
            blockers.push(json!({
                "code":format!("binding_{status}"),"role_key":role_key,"binding_id":binding_id,
                "remedy":"resume_binding"
            }));
            continue;
        }
        if revision == 0 {
            blockers.push(json!({
                "code":"binding_not_configured","role_key":role_key,"binding_id":binding_id,
                "remedy":"configure_binding"
            }));
            continue;
        }
        let purpose: bool = sqlx::query_scalar(
            "SELECT purposes @> ARRAY['workflow']::text[] FROM agent_binding_revisions
             WHERE binding_id=$1 AND revision=$2",
        )
        .bind(binding_id)
        .bind(revision)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(false);
        if !purpose {
            blockers.push(json!({
                "code":"purpose_not_allowed","role_key":role_key,"binding_id":binding_id,
                "remedy":"enable_workflow_purpose"
            }));
            continue;
        }
        let (effective, access_blockers) =
            super::agent_access::binding_revision_effective(tx, binding_id, revision, "workflow")
                .await?;
        let mut capability_blocked = false;
        for capability in &required {
            if !effective.iter().any(|value| value == capability) {
                capability_blocked = true;
                blockers.push(json!({
                    "code":"role_capability_missing","role_key":role_key,
                    "binding_id":binding_id,"capability":capability,
                    "remedy":"upgrade_or_reassign"
                }));
            }
        }
        if capability_blocked {
            let _ = access_blockers;
            continue;
        }
        resolved.push(FrozenRoleAssignment {
            role_key,
            binding_id,
            binding_revision: revision,
        });
    }
    if !blockers.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_role_not_ready",
            "流程职责尚未配置完成，不能启动",
            json!({
                "blockers":blockers,
                "allowed_actions":["configure_agent_roles"]
            }),
        ));
    }
    Ok(resolved)
}

/// Checks whether any record revision captured as agent input has since moved
/// or the record was deleted. Payload is `{"input_versions":[{record_id,revision}]}`.
async fn input_versions_changed(tx: &mut Tx, project_id: Uuid, payload: &Value) -> Result<bool> {
    let Some(input) = payload.get("input_versions") else {
        return Ok(false);
    };
    let items = match input {
        Value::Array(items) => Some(items),
        Value::Object(_) => input.get("records").and_then(Value::as_array),
        _ => None,
    };
    let Some(items) = items else {
        return Ok(false);
    };
    for item in items {
        let Some(record_id) = item
            .get("record_id")
            .and_then(Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok())
        else {
            continue;
        };
        let Some(revision) = item.get("revision").and_then(Value::as_i64) else {
            continue;
        };
        let current: Option<i32> = sqlx::query_scalar(
            "SELECT revision FROM records
             WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
        )
        .bind(record_id)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        if current != Some(revision as i32) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Server-derived identity and frozen baselines for an explicit workflow MCP
/// call. Model arguments never select the task, project, agent or principal.
struct WorkflowAgentToolContext {
    run_id: Uuid,
    input_versions: Value,
    loaded: Loaded,
    task: TaskRow,
    instance: InstanceRow,
    node: NodeDef,
    agent_id: Uuid,
    agent_name: String,
    capabilities: Vec<String>,
}

fn workflow_tool_enabled(def: &AgentDef, name: &str) -> bool {
    name == "complete_task" || def.tools.iter().any(|tool| tool == name)
}

async fn workflow_agent_tool_context(
    tx: &mut Tx,
    runtime_run_id: Uuid,
    tool_name: &str,
) -> Result<WorkflowAgentToolContext> {
    let run: Option<(Uuid, String, Value, Uuid, Option<Uuid>, Option<i32>)> = sqlx::query_as(
        "SELECT r.id,r.status,r.input_versions,r.created_by,r.agent_id,r.agent_version
         FROM agent_runs r JOIN agent_threads th ON th.id=r.thread_id
         WHERE r.id=$1 AND th.origin_kind='workflow_task'",
    )
    .bind(runtime_run_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((run_id, run_status, input_versions, member, run_agent_id, run_agent_version)) = run
    else {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "tool_not_allowed",
            "该运行没有流程任务工具权限",
        ));
    };
    if run_status != "running" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "运行已结束，不能再执行任务工具",
        ));
    }
    let expected_task_version = input_versions
        .get("task_version")
        .and_then(Value::as_i64)
        .ok_or_else(|| Error::new(StatusCode::CONFLICT, "conflict", "运行缺少固定任务版本"))?
        as i32;
    let task_id: Uuid = sqlx::query_scalar(
        "SELECT th.origin_id FROM agent_threads th
         JOIN agent_runs r ON r.thread_id=th.id
         WHERE r.id=$1 AND th.origin_kind='workflow_task'",
    )
    .bind(run_id)
    .fetch_one(&mut **tx)
    .await?;
    let task: TaskRow = sqlx::query_as("SELECT * FROM tasks WHERE id=$1 FOR UPDATE")
        .bind(task_id)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "任务不存在"))?;
    if task.status != "pending"
        || task.assignee_membership_id.is_some()
        || task.version != expected_task_version
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "任务状态、负责人或固定版本已变化",
        ));
    }
    let project_id = task.project_id;
    let admin = super::knowledge::member_is_admin(tx, member).await?;
    let loaded = load(tx, member, admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::FORBIDDEN, "forbidden", "发起人已无项目权限"))?;
    if loaded.row.archived {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
        ));
    }
    let instance: InstanceRow = sqlx::query_as(
        "SELECT id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,status,current_node,
           current_round,started_by,trigger_key,trigger_type,exit_reached,blocked_reason,created_at,updated_at,completed_at
         FROM flow_instances WHERE id=$1 AND project_id=$2",
    )
    .bind(task.instance_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "流程实例不存在"))?;
    if instance.status != "running" || instance.started_by != member {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "permission_revoked",
            "流程状态或发起身份已变化",
        ));
    }
    if input_versions_changed(tx, project_id, &json!({"input_versions":input_versions})).await? {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "输入记录版本已变化，请重新运行智能体",
        ));
    }
    let flow = flow_from_instance(&instance)?;
    let node = node_of(&flow, &task.node_key)
        .cloned()
        .ok_or_else(|| Error::invalid("任务节点不存在"))?;
    // 已启动 Run 的 tool 上下文必须使用 Run 自己冻结的智能体版本；
    // 实例职责被重新分配只影响之后的任务，不回写正在执行的 Run。
    let (agent_id, agent_name, definition, active) =
        if let (Some(agent_id), Some(agent_version)) = (run_agent_id, run_agent_version) {
            let row: Option<(String, Value, bool)> = sqlx::query_as(
                "SELECT a.name,av.snapshot,
                        (a.active AND a.status='active' AND av.status='published')
                 FROM agents a JOIN agent_versions av ON av.agent_id=a.id AND av.version=$2
                 WHERE a.id=$1",
            )
            .bind(agent_id)
            .bind(agent_version)
            .fetch_optional(&mut **tx)
            .await?;
            let Some((name, definition, active)) = row else {
                return Err(Error::invalid("运行引用的智能体版本不存在"));
            };
            (agent_id, name, definition, active)
        } else {
            let resolved = resolve_node_agent(tx, instance.id, &node)
                .await?
                .ok_or_else(|| Error::invalid("节点未配置智能体或职责尚未分配"))?;
            (
                resolved.agent_id,
                resolved.agent_name,
                resolved.definition,
                resolved.active,
            )
        };
    if !active {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "permission_revoked",
            "智能体已停用",
        ));
    }
    let def: AgentDef =
        serde_json::from_value(definition).map_err(|_| Error::invalid("智能体定义无法解析"))?;
    if !workflow_tool_enabled(&def, tool_name) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "tool_not_allowed",
            "该智能体未获此工具授权",
        ));
    }
    let capabilities = super::agent_access::capabilities_from_spec(
        &serde_json::to_value(&def).unwrap_or_default(),
    );
    Ok(WorkflowAgentToolContext {
        run_id,
        input_versions,
        loaded,
        task,
        instance,
        node,
        agent_id,
        agent_name,
        capabilities,
    })
}

#[allow(clippy::too_many_arguments)]
async fn fail_agent_task(
    tx: &mut Tx,
    project_id: Uuid,
    task: &TaskRow,
    instance: &InstanceRow,
    node: &NodeDef,
    agent: Option<(Uuid, i32, Option<Uuid>)>,
    message: &str,
    draft: Option<Value>,
) -> Result<()> {
    // 未成功入队（无固定执行者、模型不可用、输入过期等）时不产生正式
    // 运行记录，也不消耗模型调用；阻塞原因写入任务动作，页面可据
    // task_actions 的 agent_run_id 缺省说明“未启动”并给出修复入口。
    let changed = sqlx::query(
        "UPDATE tasks SET status='failed',version=version+1,updated_at=now(),action='agent_failed'
         WHERE id=$1 AND version=$2 AND status='pending'",
    )
    .bind(task.id)
    .bind(task.version)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if changed > 0 {
        sqlx::query(
            "INSERT INTO task_actions(tenant_id,project_id,instance_id,task_id,actor_membership_id,action,reason,response)
             VALUES(current_tenant(),$1,$2,$3,$4,'agent_failed',$5,$6)",
        )
        .bind(project_id)
        .bind(instance.id)
        .bind(task.id)
        .bind(instance.started_by)
        .bind(message)
        .bind(json!({
            "error": message,
            "draft": draft,
            "node_key": node.key,
            "agent": agent.map(|(agent_id, agent_version, _)| json!({
                "agent_id": agent_id,
                "agent_version": agent_version
            })),
        }))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn audit_agent_tool(
    tx: &mut Tx,
    context: &WorkflowAgentToolContext,
    name: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
         SELECT current_tenant(),m.id,u.username,$2,$3,'success',$4
         FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(context.instance.started_by)
    .bind(format!("agent.mcp.{name}"))
    .bind(format!("{}/{}", context.task.project_id, context.task.id))
    .bind(context.run_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn agent_create_record(
    tx: &mut Tx,
    context: &WorkflowAgentToolContext,
    args: &Value,
) -> Result<Value> {
    let view_key = args
        .get("view_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::invalid("view_key 不能为空"))?;
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::invalid("记录标题不能为空"))?;
    if title.chars().count() > 200 {
        return Err(Error::invalid("记录标题不能超过 200 个字符"));
    }
    let view =
        view_for(&context.loaded.def, view_key).ok_or_else(|| Error::invalid("项目视图不存在"))?;
    if !context.node.views.iter().any(|grant| {
        grant.view == view_key && grant.actions.iter().any(|action| action == "create")
    }) || !has_action(view, &context.loaded.role, "create")
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前节点不允许新增该视图记录",
        ));
    }
    let input = args
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut data = super::record::validate_data(
        tx,
        context.task.project_id,
        &context.loaded.def,
        view,
        &context.loaded.role,
        &input,
        None,
        true,
    )
    .await?;
    let body = args.get("body").and_then(Value::as_str).unwrap_or("");
    let record_id = super::record_service::Writer {
        project: context.task.project_id,
        member: context.instance.started_by,
        run: Some(context.run_id),
    }
    .create(tx, view, title, body, &mut data, None)
    .await?;
    sqlx::query(
        "INSERT INTO instance_records(tenant_id,project_id,instance_id,record_id,record_revision,start_revision,kind,node_key,round)
         VALUES(current_tenant(),$1,$2,$3,1,1,'output',$4,$5) ON CONFLICT DO NOTHING",
    )
    .bind(context.task.project_id)
    .bind(context.instance.id)
    .bind(record_id)
    .bind(&context.task.node_key)
    .bind(context.instance.current_round)
    .execute(&mut **tx)
    .await?;
    Ok(json!({"record_id":record_id,"revision":1,"view_key":view_key}))
}

async fn agent_update_record(
    tx: &mut Tx,
    context: &WorkflowAgentToolContext,
    args: &Value,
) -> Result<Value> {
    let record_id = args
        .get("record_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| Error::invalid("需要合法的 record_id"))?;
    let expected_revision =
        args.get("expected_revision")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::invalid("expected_revision 不能为空"))? as i32;
    let records = instance_records(tx, context.task.project_id, context.instance.id).await?;
    let record = records
        .iter()
        .find(|record| record.record_id == record_id)
        .ok_or_else(|| Error::invalid("记录不在当前流程实例中"))?;
    if !record_grant_allowed(
        &context.node,
        &context.loaded.def,
        &context.loaded.role,
        &record.view_key,
        record.created_by,
        "update",
        context.instance.started_by,
    ) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前节点不允许修改该记录",
        ));
    }
    let current: Option<(String, String, Value, i32)> = sqlx::query_as(
        "SELECT title,body,data,revision FROM records
         WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL FOR UPDATE",
    )
    .bind(record_id)
    .bind(context.task.project_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((old_title, old_body, old_data, revision)) = current else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "记录不存在或已删除",
        ));
    };
    if revision != expected_revision {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "记录版本已变化，拒绝覆盖",
        ));
    }
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or(&old_title);
    if title.is_empty() || title.chars().count() > 200 {
        return Err(Error::invalid("记录标题应为 1 到 200 个字符"));
    }
    let body = args
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or(&old_body);
    let view = view_for(&context.loaded.def, &record.view_key)
        .ok_or_else(|| Error::invalid("记录视图不存在"))?;
    let input = args
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut data = super::record::validate_data(
        tx,
        context.task.project_id,
        &context.loaded.def,
        view,
        &context.loaded.role,
        &input,
        old_data.as_object(),
        false,
    )
    .await?;
    let next_revision = super::record_service::Writer {
        project: context.task.project_id,
        member: context.instance.started_by,
        run: Some(context.run_id),
    }
    .update(
        tx,
        record_id,
        expected_revision,
        view,
        &mut data,
        super::record_service::Edit {
            title: Some(title),
            body: Some(body),
            parent: None,
        },
    )
    .await?;
    sqlx::query(
        "UPDATE instance_records SET record_revision=$1 WHERE project_id=$2 AND instance_id=$3 AND record_id=$4",
    )
    .bind(next_revision)
    .bind(context.task.project_id)
    .bind(context.instance.id)
    .bind(record_id)
    .execute(&mut **tx)
    .await?;
    let mut inputs = context.input_versions.clone();
    if let Some(items) = inputs.get_mut("records").and_then(Value::as_array_mut) {
        for item in items.iter_mut().filter(|item| {
            item.get("record_id").and_then(Value::as_str) == Some(record_id.to_string().as_str())
        }) {
            item["revision"] = json!(next_revision);
        }
    }
    sqlx::query("UPDATE agent_runs SET input_versions=$2,updated_at=now() WHERE id=$1")
        .bind(context.run_id)
        .bind(inputs)
        .execute(&mut **tx)
        .await?;
    Ok(json!({"record_id":record_id,"revision":next_revision}))
}

async fn agent_start_flow(
    tx: &mut Tx,
    context: &WorkflowAgentToolContext,
    args: &Value,
) -> Result<Value> {
    // 流程发起权单独授予：承担节点执行不等于可以启动其他流程。
    if !context
        .capabilities
        .iter()
        .any(|capability| capability == "flow.start")
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "flow_start_not_allowed",
            "当前智能体版本没有流程发起能力（flow.start）",
        ));
    }
    let trigger_key = args
        .get("trigger_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::invalid("trigger_key 不能为空"))?;
    // 目标触发器声明允许的来源：按显式 agent 列表或来源节点职责（role_key）。
    // 两者任一命中即可；都为空时不允许使用。
    let source_role = context
        .node
        .executor
        .as_ref()
        .and_then(|executor| executor.role_key.as_deref())
        .map(str::trim)
        .filter(|role| !role.is_empty());
    let trigger = context
        .loaded
        .def
        .triggers
        .iter()
        .find(|trigger| {
            if trigger.key != trigger_key || trigger.kind != "agent" || !trigger.enabled {
                return false;
            }
            let agent_allowed = trigger
                .agents
                .iter()
                .any(|agent| agent == &context.agent_id.to_string());
            let role_allowed =
                source_role.is_some_and(|role| trigger.roles.iter().any(|allowed| allowed == role));
            agent_allowed || role_allowed
        })
        .cloned()
        .ok_or_else(|| {
            Error::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "智能体无权使用该流程触发器",
            )
        })?;
    if trigger.target_flow == context.instance.flow_key
        && trigger.range_key == context.instance.range_key
    {
        return Err(Error::invalid("不能通过当前触发器递归启动同一流程范围"));
    }
    let target_flow = flow_of(&context.loaded.def, &trigger.target_flow)
        .cloned()
        .ok_or_else(|| Error::invalid("目标流程不存在"))?;
    let target_range = effective_range(&target_flow, &trigger.range_key)?;
    let record_ids: Vec<Uuid> = args
        .get("record_ids")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|value| {
            value
                .as_str()
                .and_then(|value| Uuid::parse_str(value).ok())
                .ok_or_else(|| Error::invalid("record_ids 必须包含合法 UUID"))
        })
        .collect::<Result<_>>()?;
    if target_range
        .input
        .as_ref()
        .is_some_and(|input| input.required)
        && record_ids.is_empty()
    {
        return Err(Error::invalid("目标流程需要输入记录"));
    }
    let available = instance_records(tx, context.task.project_id, context.instance.id).await?;
    if record_ids
        .iter()
        .any(|id| !available.iter().any(|record| record.record_id == *id))
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "输入记录不属于当前流程实例",
        ));
    }
    // 触发器的 views 声明允许的来源记录范围；为空表示不限制。
    if !trigger.views.is_empty()
        && record_ids.iter().any(|id| {
            !available.iter().any(|record| {
                record.record_id == *id && trigger.views.iter().any(|view| view == &record.view_key)
            })
        })
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "输入记录不在触发器的来源范围内",
        ));
    }
    if lineage_contains(
        tx,
        context.instance.id,
        &target_flow.key,
        &trigger.range_key,
    )
    .await?
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "检测到流程递归，停止发起",
        ));
    }
    let inputs = args
        .get("inputs")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let (child_id, start_key, task_ids) = begin_instance(
        tx,
        &context.loaded.def,
        &context.loaded,
        &target_flow,
        &trigger.range_key,
        Some(&trigger.key),
        "agent",
        &record_ids,
        &inputs,
        context.instance.started_by,
        None,
    )
    .await?;
    sqlx::query(
        "INSERT INTO flow_subflows(tenant_id,project_id,parent_instance_id,parent_node_key,
           parent_target_node_key,parent_round,child_instance_id,status,completed_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,'completed',now())
         ON CONFLICT (child_instance_id) DO NOTHING",
    )
    .bind(context.task.project_id)
    .bind(context.instance.id)
    .bind(&context.node.key)
    .bind(format!("agent:{}", trigger.range_key))
    .bind(context.instance.current_round)
    .bind(child_id)
    .execute(&mut **tx)
    .await?;
    Ok(
        json!({"instance_id":child_id,"range_key":trigger.range_key,"current_node":start_key,"task_ids":task_ids}),
    )
}

pub(crate) async fn complete_agent_from_tool(
    tx: &mut Tx,
    runtime_run_id: Uuid,
    args: &Value,
    git_root: &FsPath,
) -> Result<Value> {
    let context = workflow_agent_tool_context(tx, runtime_run_id, "complete_task").await?;
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| Error::invalid("action 不能为空"))?;
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::invalid("summary 不能为空"))?;
    if summary.chars().count() > 4000 {
        return Err(Error::invalid("summary 过长"));
    }
    let evidence = args
        .get("evidence")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if evidence.len() > 20 || evidence.iter().any(|item| !item.is_string()) {
        return Err(Error::invalid("evidence 必须是字符串数组"));
    }
    let expected_action = if context
        .node
        .views
        .iter()
        .any(|grant| grant.actions.iter().any(|action| action == "approve"))
    {
        "approve"
    } else if context
        .node
        .views
        .iter()
        .any(|grant| grant.actions.iter().any(|action| action == "submit"))
    {
        "submit"
    } else {
        "complete"
    };
    if action != expected_action {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "完成动作与节点要求不一致",
            json!({"expected_action":expected_action,"actual_action":action}),
        ));
    }
    let repository_results =
        super::agent::finalize_repository_grants(tx, git_root, runtime_run_id).await?;
    let input = TaskActionInput {
        action: if action == "complete" {
            "agent_complete"
        } else {
            action
        }
        .to_owned(),
        expected_task_version: context.task.version,
        expected_record_revision: None,
        record_id: None,
        target_node_key: None,
        reason: Some(summary.to_owned()),
        assignee_membership_id: None,
    };
    let request_id = Uuid::new_v4();
    let response = perform_task_completion_inner(
        tx,
        context.task.project_id,
        context.task.id,
        context.instance.started_by,
        false,
        request_id,
        &input,
        Some(&format!("agent:{runtime_run_id}")),
        git_root,
        Some(runtime_run_id),
    )
    .await?;
    let result = json!({
        "success":true,
        "task_status":response.status,
        "action":action,
        "instance_status":response.instance_status,
        "current_node":response.current_node,
        "next_task_ids":response.next_task_ids,
        "record_ids":response.record_ids,
        "request_id":response.request_id,
        "summary":summary,
        "evidence":evidence,
        "repositories":repository_results,
    });
    // 结果写入同一条运行记录（运行状态仍由模型计算结束后决定，
    // 业务办结分别由任务/执行记录展示）。
    sqlx::query("UPDATE agent_runs SET result=COALESCE(result,'{}'::jsonb) || $2,updated_at=now() WHERE id=$1")
        .bind(runtime_run_id)
        .bind(json!({"completion":result,"summary":summary,"evidence":evidence}))
        .execute(&mut **tx)
        .await?;
    audit_agent_tool(tx, &context, "complete_task").await?;
    Ok(result)
}

pub(crate) async fn execute_agent_tool(
    tx: &mut Tx,
    runtime_run_id: Uuid,
    name: &str,
    args: &Value,
) -> Result<Value> {
    let context = workflow_agent_tool_context(tx, runtime_run_id, name).await?;
    let result = match name {
        "create_record" => agent_create_record(tx, &context, args).await?,
        "update_record" => agent_update_record(tx, &context, args).await?,
        "start_flow" => agent_start_flow(tx, &context, args).await?,
        "write_workspace" | "manage_workspace" => {
            let operations = args
                .get("operations")
                .and_then(Value::as_array)
                .ok_or_else(|| Error::invalid("operations 必须是数组"))?;
            let changes = super::workspace::apply_agent_workspace_tool(
                tx,
                context.task.project_id,
                context.task.id,
                context.task.version,
                context.agent_id,
                &context.agent_name,
                context.run_id,
                operations,
            )
            .await?;
            json!({"changes":changes})
        }
        _ => {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "tool_unavailable",
                "工具不存在",
            ));
        }
    };
    audit_agent_tool(tx, &context, name).await?;
    Ok(result)
}

#[derive(sqlx::FromRow)]
struct WorkflowRuntimeRunRow {
    id: Uuid,
    status: String,
    result: Option<Value>,
    error_code: Option<String>,
    error_message: Option<String>,
    input_versions: Value,
}

#[allow(clippy::too_many_arguments)]
async fn execute_agent_task(
    tx: &mut Tx,
    project_id: Uuid,
    _loaded: &Loaded,
    task: &TaskRow,
    instance: &mut InstanceRow,
    _flow: &FlowDef,
    node: &NodeDef,
    git_root: &FsPath,
) -> Result<()> {
    let resolved = match resolve_node_agent(tx, instance.id, node).await? {
        Some(resolved) => resolved,
        None => {
            fail_agent_task(
                tx,
                project_id,
                task,
                instance,
                node,
                None,
                "节点未配置有效智能体或职责尚未分配",
                None,
            )
            .await?;
            return Ok(());
        }
    };
    let agent_id = resolved.agent_id;
    let agent_version = resolved.agent_version;
    let agent_name = resolved.agent_name;
    let draft = resolved.definition;
    let active = resolved.active;
    let binding_id = resolved.binding_id;
    let binding_revision = resolved.binding_revision;
    if !active {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, None)),
            "智能体已停用",
            None,
        )
        .await?;
        return Ok(());
    }
    let def: AgentDef = match serde_json::from_value(draft) {
        Ok(def) => def,
        Err(_) => {
            fail_agent_task(
                tx,
                project_id,
                task,
                instance,
                node,
                Some((agent_id, agent_version, None)),
                "智能体定义无法解析",
                None,
            )
            .await?;
            return Ok(());
        }
    };
    let Some(model_id) = def.model_id else {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, None)),
            "智能体未选择模型",
            None,
        )
        .await?;
        return Ok(());
    };
    let model: Option<(String, bool)> = sqlx::query_as(
        "SELECT m.name,(m.active AND p.active)
         FROM models m JOIN providers p ON p.id=m.provider_id WHERE m.id=$1",
    )
    .bind(model_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((model_name, model_active)) = model else {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, Some(model_id))),
            "模型不存在",
            None,
        )
        .await?;
        return Ok(());
    };
    if !model_active {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, Some(model_id))),
            "模型或供应商已停用",
            None,
        )
        .await?;
        return Ok(());
    }
    // Pin the agent's effective workspace directory and input versions before
    // any content is exposed to the model. State/permission changes after this
    // point are checked again before write-back.
    let workspace_context = super::workspace::prepare_agent_task(
        tx,
        project_id,
        task.id,
        task.version,
        instance.id,
        instance.started_by,
        agent_id,
        agent_version,
        &agent_name,
        &def,
    )
    .await?;

    let record_rows: Vec<(Uuid, String, String, String, Value, i32, i32)> = sqlx::query_as(
        "SELECT ir.record_id,r.view_key,
           COALESCE(rv.title,r.title),COALESCE(rv.body,r.body),COALESCE(rv.data,r.data),
           ir.record_revision,r.revision
         FROM instance_records ir
         JOIN records r ON r.id=ir.record_id AND r.project_id=ir.project_id
         LEFT JOIN record_revisions rv
           ON rv.project_id=r.project_id AND rv.record_id=r.id
          AND rv.revision=ir.record_revision
         WHERE ir.instance_id=$1 AND r.deleted_at IS NULL
         ORDER BY ir.created_at,ir.id",
    )
    .bind(instance.id)
    .fetch_all(&mut **tx)
    .await?;
    // Agent input only includes records whose view the node grants view access.
    let readable: Vec<(Uuid, String, String, String, Value, i32, i32)> = record_rows
        .into_iter()
        .filter(|(_, view_key, _, _, _, _, _)| {
            node.views.iter().any(|grant| {
                grant.view == *view_key && grant.actions.iter().any(|action| action == "view")
            })
        })
        .collect();
    let titles: Vec<String> = readable.iter().map(|row| row.2.clone()).collect();
    let record_ids: Vec<Uuid> = readable.iter().map(|row| row.0).collect();
    let input_versions: Vec<Value> = readable
        .iter()
        .map(|row| json!({"record_id":row.0,"revision":row.5}))
        .collect();
    if let Some(row) = readable.iter().find(|row| row.5 != row.6) {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, Some(model_id))),
            &format!("输入记录版本已变化：{}", row.2),
            None,
        )
        .await?;
        return Ok(());
    }
    let mut record_context: Vec<String> = Vec::new();
    for (_, view_key, title, body, data, _, _) in &readable {
        let mut text = format!("《{title}》({view_key})");
        if !body.trim().is_empty() {
            text.push_str(&format!(
                " 正文：{}",
                body.chars().take(800).collect::<String>()
            ));
        }
        if let Some(map) = data.as_object()
            && !map.is_empty()
        {
            text.push_str(&format!(
                " 字段：{}",
                Value::Object(map.clone())
                    .to_string()
                    .chars()
                    .take(800)
                    .collect::<String>()
            ));
        }
        record_context.push(text);
    }
    if !record_ids.is_empty() {
        let comments: Vec<(String, String, String)> = sqlx::query_as(
            "SELECT r.title,m.name,c.body FROM comments c
             JOIN records r ON r.id=c.record_id
             JOIN memberships m ON m.id=c.author_id
             WHERE c.project_id=$1 AND c.record_id=ANY($2)
             ORDER BY c.created_at DESC,c.id DESC LIMIT 20",
        )
        .bind(project_id)
        .bind(&record_ids)
        .fetch_all(&mut **tx)
        .await?;
        for (title, author, body) in comments {
            record_context.push(format!(
                "意见《{title}》{author}：{}",
                body.chars().take(300).collect::<String>()
            ));
        }
        let attachments: Vec<(String, String, i32, String, i32, Vec<u8>)> = sqlx::query_as(
            "SELECT r.title,a.name,a.version,a.content_type,a.size,a.content
             FROM attachments a JOIN records r ON r.id=a.record_id
             WHERE a.project_id=$1 AND a.record_id=ANY($2)
             ORDER BY a.created_at,a.id LIMIT 20",
        )
        .bind(project_id)
        .bind(&record_ids)
        .fetch_all(&mut **tx)
        .await?;
        for (title, name, version, content_type, _size, content) in attachments {
            let mut text = format!("附件《{title}》{name} v{version}");
            if content_type.starts_with("text/") || content_type == "application/json" {
                let body = String::from_utf8_lossy(&content);
                text.push_str(&format!("：{}", body.chars().take(800).collect::<String>()));
            }
            record_context.push(text);
        }
    }
    let admin = super::knowledge::member_is_admin(tx, instance.started_by).await?;
    let repository_grants = super::agent::freeze_repository_grants(
        tx,
        instance.started_by,
        admin,
        &def,
        git_root,
        &super::agent_runtime::agent_git_http_base(),
    )
    .await?;
    let repository_context: Vec<String> = repository_grants
        .iter()
        .map(|grant| {
            json!({
                "repository_id": grant.repository_id,
                "name": grant.name,
                "clone_url": grant.clone_url,
                "directory": format!(".nexora/repositories/{}", grant.repository_id),
                "access": grant.access,
                "base_ref": grant.base_ref,
                "base_commit": grant.base_commit,
                "work_branch": grant.work_branch,
            })
            .to_string()
        })
        .collect();
    let mut input_text = format!("输入记录：{}", titles.join("、"));
    if !record_context.is_empty() {
        input_text.push_str(&format!("；记录详情：{}", record_context.join("；")));
    }
    if !repository_context.is_empty() {
        input_text.push_str(&format!("；代码库：{}", repository_context.join("；")));
    }
    if let Some(context) = &workspace_context {
        if let Some(prompt) = &context.prompt {
            input_text.push_str(&format!("；工作空间：{prompt}"));
        }
    }
    if !def.prompt.trim().is_empty() {
        input_text.push_str(&format!("；提示词：{}", def.prompt));
    }
    let completion_action = if node
        .views
        .iter()
        .any(|grant| grant.actions.iter().any(|action| action == "approve"))
    {
        "approve"
    } else if node
        .views
        .iter()
        .any(|grant| grant.actions.iter().any(|action| action == "submit"))
    {
        "submit"
    } else {
        "complete"
    };
    input_text.push_str(&format!(
        "；办理要求：直接完成实际工作，不要把 JSON 或普通文本当作执行指令。业务副作用使用已授权的 MCP 工具；代码仓库使用 bash 和 Git，按给定 clone_url 克隆到指定 directory，基于 base_commit 工作。可写仓库只提交并推送给定 work_branch，禁止改写或推送其他引用；运行时已配置凭据和提交审计钩子。完成成果后必须调用 mcp__nexora__complete_task，action={completion_action}，summary 说明实际结果；只有工具返回 success=true 才表示成果核验、草稿 PR 和流程推进均已成功"
    ));
    // Budget and token limits are checked before dispatching an external model
    // call; failures after the call are too late to avoid spending the budget.
    let input_tokens_estimate = (input_text.len() / 4 + 1) as i64;
    if let Some(max_tokens) = def.limits.max_tokens
        && input_tokens_estimate > i64::from(max_tokens)
    {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, Some(model_id))),
            "超出智能体运行总 Token 预算",
            None,
        )
        .await?;
        return Ok(());
    }
    if let Some(max_cost) = def.limits.max_cost {
        let spent: f64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(u.cost),0)::float8 FROM usage_entries u
             JOIN agent_runs r ON r.id=u.agent_run_id WHERE r.agent_id=$1",
        )
        .bind(agent_id)
        .fetch_one(&mut **tx)
        .await?;
        if spent >= max_cost {
            fail_agent_task(
                tx,
                project_id,
                task,
                instance,
                node,
                Some((agent_id, agent_version, Some(model_id))),
                "智能体预算不足",
                None,
            )
            .await?;
            return Ok(());
        }
    }
    {
        let runtime_run: Option<WorkflowRuntimeRunRow> = sqlx::query_as(
            "SELECT r.id,r.status,r.result,r.error_code,r.error_message,r.input_versions
             FROM agent_runs r
             JOIN agent_threads t ON t.id=r.thread_id
             WHERE t.origin_kind='workflow_task' AND t.origin_id=$1
             ORDER BY r.created_at DESC,r.id DESC LIMIT 1",
        )
        .bind(task.id)
        .fetch_optional(&mut **tx)
        .await?;
        match runtime_run {
            Some(run) if run.status == "completed" => {
                let text = run
                    .result
                    .as_ref()
                    .and_then(|value| value.get("output_text"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if input_versions_changed(
                    tx,
                    project_id,
                    &json!({"input_versions": run.input_versions}),
                )
                .await?
                {
                    fail_agent_task(
                        tx,
                        project_id,
                        task,
                        instance,
                        node,
                        Some((agent_id, agent_version, Some(model_id))),
                        "输入记录版本已变化",
                        Some(Value::String(text)),
                    )
                    .await?;
                    return Ok(());
                }
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    "模型运行已结束，但未调用 MCP complete_task，流程未推进",
                    Some(Value::String(text)),
                )
                .await?;
                return Ok(());
            }
            Some(run) if matches!(run.status.as_str(), "queued" | "starting" | "running") => {
                // Keep the task pending and its frozen version valid while the
                // runtime executes MCP tools. A terminal run without an explicit
                // complete_task call is failed by the branch above.
                return Ok(());
            }
            Some(run) => {
                let message = run
                    .error_message
                    .or(run.error_code)
                    .unwrap_or_else(|| format!("模型调用状态为 {}", run.status));
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("模型调用 {} 失败：{message}", run.id),
                    None,
                )
                .await?;
                return Ok(());
            }
            None => {
                let mut mcp = super::agent_runtime::manager_mcp_server();
                mcp.required = true;
                mcp.enabled_tools = super::agent::workflow_mcp_tools(&def);
                let spec = nexora_agent_protocol::RunSpec {
                    system_prompt: format!(
                        "你是流程节点的执行智能体。直接完成实际工作，不要只提供建议。业务副作用通过显式 MCP 工具执行；代码读取、修改、提交和推送使用 bash + Git，严格遵守任务包中的逐仓库基线与工作分支。完成后必须调用 mcp__nexora__complete_task，普通文本或 JSON 输出不会推进流程。\n\n{}",
                        def.prompt
                    ),
                    model: nexora_agent_protocol::ModelBinding {
                        model_id,
                        display_name: model_name.clone(),
                    },
                    environment: nexora_agent_protocol::EnvironmentBinding::Empty,
                    toolbox: if repository_grants.is_empty() {
                        vec![]
                    } else {
                        super::agent::repository_toolbox()
                    },
                    mcp_servers: vec![mcp],
                    context: nexora_agent_protocol::ContextPolicy {
                        max_context_chars: (input_text.chars().count() as u32 + 20_000)
                            .clamp(60_000, 1_000_000),
                        output_reserve_chars: 8_192,
                    },
                    limits: nexora_agent_protocol::RunLimits {
                        max_tokens: def.limits.max_tokens.map(i64::from),
                        max_cost: def.limits.max_cost,
                    },
                    output: nexora_agent_protocol::OutputSpec {
                        json_schema: def.output_schema.clone(),
                    },
                };
                let run_id = super::agent_runtime::create_workflow_run(
                    tx,
                    task.id,
                    &node.name,
                    instance.started_by,
                    &input_text,
                    &spec,
                    &json!({
                        "task_version":task.version,
                        "task_id":task.id,
                        "agent_id":agent_id,
                        "agent_version":agent_version.to_string(),
                        "agent_name":agent_name,
                        "records":input_versions,
                        "repository_grants":repository_grants,
                        "knowledge_base_ids":def.knowledge_base_ids,
                    }),
                )
                .await?;
                let effective_scope = json!({
                    "scenario": "workflow",
                    "task_id": task.id,
                    "task_version": task.version,
                    "node_key": node.key,
                    "capabilities": super::agent_access::capabilities_from_spec(
                        &serde_json::to_value(&def).unwrap_or_default()
                    ),
                    "records": input_versions,
                });
                sqlx::query(
                    "UPDATE agent_runs SET scenario='workflow',agent_id=$2,agent_version=$3,
                       project_id=$4,requested_by=$5,effective_scope=$6,
                       binding_id=$7,binding_revision=$8 WHERE id=$1",
                )
                .bind(run_id)
                .bind(agent_id)
                .bind(agent_version)
                .bind(project_id)
                .bind(instance.started_by)
                .bind(&effective_scope)
                .bind(binding_id)
                .bind(binding_revision)
                .execute(&mut **tx)
                .await?;
                sqlx::query(
                    "UPDATE agent_threads SET binding_id=$2,binding_revision=$3,
                       kind='task' WHERE id=(SELECT thread_id FROM agent_runs WHERE id=$1)",
                )
                .bind(run_id)
                .bind(binding_id)
                .bind(binding_revision)
                .execute(&mut **tx)
                .await?;
                // The runtime now owns the pending task until it either calls
                // complete_task or reaches a terminal state.
                return Ok(());
            }
        }
    }
}

pub(super) async fn run_agent_tasks(
    tx: &mut Tx,
    project_id: Uuid,
    loaded: &Loaded,
    git_root: &FsPath,
) -> Result<()> {
    for _ in 0..50 {
        let pending: Vec<(Uuid, Uuid)> = sqlx::query_as(
            "SELECT t.id,t.instance_id FROM tasks t
             JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
             JOIN node_runs nr ON nr.id=t.node_run_id AND nr.status='active'
             WHERE t.project_id=$1 AND t.status='pending' AND t.assignee_membership_id IS NULL
             ORDER BY t.created_at,t.id",
        )
        .bind(project_id)
        .fetch_all(&mut **tx)
        .await?;
        let mut processed = false;
        for (task_id, instance_id) in pending {
            let task: Option<TaskRow> = sqlx::query_as(
                "SELECT * FROM tasks WHERE id=$1 AND status='pending'
                       AND assignee_membership_id IS NULL",
            )
            .bind(task_id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(task) = task else {
                continue;
            };
            let instance: Option<InstanceRow> = sqlx::query_as(
                "SELECT id,project_id,flow_key,flow_name,range_key,range_name,definition,inputs,status,current_node,
                   current_round,started_by,trigger_key,trigger_type,exit_reached,blocked_reason,created_at,updated_at,completed_at
                 FROM flow_instances WHERE id=$1 AND project_id=$2 AND status='running'",
            )
            .bind(instance_id)
            .bind(project_id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(mut instance) = instance else {
                continue;
            };
            let Ok(flow) = flow_from_instance(&instance) else {
                continue;
            };
            let Some(node) = node_of(&flow, &task.node_key).cloned() else {
                continue;
            };
            if !node
                .executor
                .as_ref()
                .is_some_and(|executor| executor.kind == "agent")
            {
                continue;
            }
            execute_agent_task(
                tx,
                project_id,
                loaded,
                &task,
                &mut instance,
                &flow,
                &node,
                git_root,
            )
            .await?;
            let changed: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM tasks WHERE id=$1
                               AND (status<>'pending' OR version<>$2))",
            )
            .bind(task_id)
            .bind(task.version)
            .fetch_one(&mut **tx)
            .await?;
            processed |= changed;
        }
        if !processed {
            break;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn advance_node(
    tx: &mut Tx,
    project_id: Uuid,
    loaded: &Loaded,
    instance: &mut InstanceRow,
    flow: &FlowDef,
    node_run_id: Uuid,
    node: &NodeDef,
    action: &str,
    actor: Uuid,
) -> Result<Vec<Uuid>> {
    let updated = sqlx::query(
        "UPDATE node_runs SET status='completed',completed_at=now() WHERE id=$1 AND status='active'",
    )
    .bind(node_run_id)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Ok(vec![]);
    }
    let range = effective_range(flow, &instance.range_key)?;
    let mut task_ids = Vec::new();
    if range.is_exit(node, action) {
        // A range exit ends only this branch; parallel siblings keep running.
        sqlx::query("UPDATE flow_instances SET exit_reached=true,updated_at=now() WHERE id=$1")
            .bind(instance.id)
            .execute(&mut **tx)
            .await?;
        instance.exit_reached = true;
        apply_range_result(tx, project_id, loaded, flow, instance, &range, action).await?;
    } else {
        let outgoing: Vec<&EdgeDef> = flow
            .edges
            .iter()
            .filter(|edge| edge.from == node.key && edge.kind != "return")
            .collect();
        if outgoing.iter().any(|edge| edge.kind == "parallel") {
            for edge in outgoing.iter().filter(|edge| edge.kind == "parallel") {
                if !range.allows_node(&edge.to) {
                    mark_blocked(tx, instance, &format!("并行分支越过运行范围：{}", edge.to))
                        .await?;
                    continue;
                }
                start_branch(
                    tx,
                    project_id,
                    instance,
                    flow,
                    &edge.to,
                    instance.current_round,
                    &mut task_ids,
                )
                .await?;
            }
        } else if let Some(edge) =
            flow_next_with_context(tx, &loaded.def, instance, flow, node, &range).await?
        {
            if !range.allows_node(&edge.to) {
                mark_blocked(
                    tx,
                    instance,
                    &format!("节点 {} 的下一节点 {} 不在运行范围内", node.key, edge.to),
                )
                .await?;
            } else if edge.kind == "wait" {
                create_wait(tx, project_id, instance, node, &edge, actor).await?;
            } else if edge.kind == "subflow" {
                start_subflow(tx, project_id, loaded, instance, node, &edge, actor).await?;
            } else {
                start_branch(
                    tx,
                    project_id,
                    instance,
                    flow,
                    &edge.to,
                    instance.current_round,
                    &mut task_ids,
                )
                .await?;
            }
        } else if !node.terminal {
            mark_blocked(
                tx,
                instance,
                &format!("节点 {} 没有可用的后继路径", node.key),
            )
            .await?;
        }
    }
    refresh_instance_state(tx, instance).await?;
    if instance.status == "completed" {
        notify_instance_completed(tx, project_id, instance.id).await?;
    }
    Ok(task_ids)
}

async fn mark_blocked(tx: &mut Tx, instance: &mut InstanceRow, reason: &str) -> Result<()> {
    sqlx::query("UPDATE flow_instances SET blocked_reason=$1,updated_at=now() WHERE id=$2")
        .bind(reason)
        .bind(instance.id)
        .execute(&mut **tx)
        .await?;
    instance.blocked_reason = Some(reason.to_owned());
    Ok(())
}

/// Applies the declared result mapping of a local range after its exit action
/// succeeds. A mapping is either one object or an array of objects with
/// `view`, `field` and `value` (an optional `record_id` narrows the target).
async fn apply_range_result(
    tx: &mut Tx,
    project_id: Uuid,
    loaded: &Loaded,
    flow: &FlowDef,
    instance: &InstanceRow,
    range: &EffectiveRange,
    action: &str,
) -> Result<()> {
    let Some(result) = range.result.as_ref() else {
        return Ok(());
    };
    if result.is_null() {
        return Ok(());
    }
    let updates: Vec<Value> = match result {
        Value::Array(items) => items.clone(),
        Value::Object(map) => match map.get("updates") {
            Some(Value::Array(items)) => items.clone(),
            Some(_) => return Err(Error::invalid("结果写回映射的 updates 必须是数组")),
            None => vec![result.clone()],
        },
        _ => return Err(Error::invalid("结果写回映射必须是对象或数组")),
    };
    for update in updates {
        let Some(map) = update.as_object() else {
            return Err(Error::invalid("结果写回项必须是对象"));
        };
        if let Some(expected) = map.get("action").and_then(Value::as_str)
            && expected != action
        {
            continue;
        }
        let Some(view_key) = map.get("view").and_then(Value::as_str) else {
            return Err(Error::invalid("结果写回项缺少视图"));
        };
        let Some(field_key) = map.get("field").and_then(Value::as_str) else {
            return Err(Error::invalid("结果写回项缺少字段"));
        };
        let Some(value) = map.get("value") else {
            return Err(Error::invalid("结果写回项缺少值"));
        };
        let Some(view) = loaded.def.views.iter().find(|view| view.key == view_key) else {
            return Err(Error::invalid("结果写回视图不存在"));
        };
        if !flow
            .nodes
            .iter()
            .filter(|node| range.nodes.contains(&node.key))
            .any(|node| {
                node.views.iter().any(|grant| {
                    grant.view == view_key && grant.actions.iter().any(|a| a == "update")
                })
            })
        {
            return Err(Error::invalid("结果写回视图未被范围内节点授权修改"));
        }
        let Some(field) = view
            .fields
            .iter()
            .find(|field| field.key == field_key && !field.system)
        else {
            return Err(Error::invalid("结果写回只能写入自定义字段"));
        };
        if let Some(message) = field_value_error(field, value) {
            return Err(Error::detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "结果写回字段校验失败",
                json!({ "field_errors": [{ "path": field_key, "message": message }] }),
            ));
        }
        let target_id = match map.get("record_id").and_then(Value::as_str) {
            Some(text) => {
                Some(Uuid::parse_str(text).map_err(|_| Error::invalid("结果写回记录标识无效"))?)
            }
            None => None,
        };
        let rows: Vec<Uuid> = sqlx::query_scalar(
            "SELECT ir.record_id FROM instance_records ir
             JOIN records r ON r.id=ir.record_id
             WHERE ir.instance_id=$1 AND ir.project_id=$2 AND r.view_key=$3
               AND r.deleted_at IS NULL
               AND ($4::uuid IS NULL OR ir.record_id=$4)
             ORDER BY ir.created_at,ir.id",
        )
        .bind(instance.id)
        .bind(project_id)
        .bind(view_key)
        .bind(target_id)
        .fetch_all(&mut **tx)
        .await?;
        for record_id in rows {
            let current: Option<(Value, i32)> = sqlx::query_as(
                "SELECT data,revision FROM records
                 WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL FOR UPDATE",
            )
            .bind(record_id)
            .bind(project_id)
            .fetch_optional(&mut **tx)
            .await?;
            let Some((current, expected)) = current else {
                continue;
            };
            let mut data = current.as_object().cloned().unwrap_or_default();
            data.insert(field_key.to_owned(), value.clone());
            let revision = super::record_service::Writer {
                project: project_id,
                member: instance.started_by,
                run: None,
            }
            .update(tx, record_id, expected, view, &mut data, Default::default())
            .await?;
            sqlx::query(
                "UPDATE instance_records SET record_revision=$1
                 WHERE project_id=$2 AND instance_id=$3 AND record_id=$4",
            )
            .bind(revision)
            .bind(project_id)
            .bind(instance.id)
            .bind(record_id)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn record_action(
    tx: &mut Tx,
    instance: &InstanceRow,
    task_id: Uuid,
    member: Uuid,
    input: &TaskActionInput,
    input_json: &str,
    idempotency_key: Option<&str>,
    response: &TaskActionResult,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO task_actions(tenant_id,project_id,instance_id,task_id,actor_membership_id,action,
           target_node_key,reason,idempotency_key,request_hash,response)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(instance.project_id)
    .bind(instance.id)
    .bind(task_id)
    .bind(member)
    .bind(&input.action)
    .bind(&input.target_node_key)
    .bind(&input.reason)
    .bind(idempotency_key)
    .bind(input_json)
    .bind(serde_json::to_value(response).unwrap())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn perform_task_completion(
    tx: &mut Tx,
    project_id: Uuid,
    task_id: Uuid,
    member: Uuid,
    admin: bool,
    request_id: Uuid,
    input: &TaskActionInput,
    idempotency_key: Option<&str>,
    git_root: &FsPath,
) -> Result<TaskActionResult> {
    perform_task_completion_inner(
        tx,
        project_id,
        task_id,
        member,
        admin,
        request_id,
        input,
        idempotency_key,
        git_root,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn perform_task_completion_inner(
    tx: &mut Tx,
    project_id: Uuid,
    task_id: Uuid,
    member: Uuid,
    admin: bool,
    request_id: Uuid,
    input: &TaskActionInput,
    idempotency_key: Option<&str>,
    git_root: &FsPath,
    agent_run_id: Option<Uuid>,
) -> Result<TaskActionResult> {
    let loaded = load(tx, member, admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.row.archived {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
        ));
    }
    let Some((task, mut instance)) = load_task(tx, project_id, task_id).await? else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "任务不存在"));
    };
    if instance.status != "running" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "流程实例已结束",
        ));
    }
    if task.version != input.expected_task_version {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "任务已被处理或版本已变化",
            json!({ "current_task_version": task.version, "task_status": task.status }),
        ));
    }
    let flow = flow_from_instance(&instance)?;
    let node = node_of(&flow, &task.node_key)
        .cloned()
        .ok_or_else(|| Error::invalid("任务节点不存在"))?;
    let role = loaded.role.clone();
    let action = input.action.as_str();
    if !matches!(action, "submit" | "return" | "approve")
        && !(action == "agent_complete" && agent_run_id.is_some())
    {
        return Err(Error::invalid("不是任务完成动作"));
    }
    let input_json = serde_json::to_string(input).unwrap_or_default();
    let mut response = TaskActionResult {
        request_id,
        task_id,
        task_version: task.version,
        status: task.status.clone(),
        instance_id: instance.id,
        instance_status: instance.status.clone(),
        current_node: instance.current_node.clone(),
        next_task_ids: vec![],
        record_ids: vec![],
    };

    let agent_allowed = agent_run_id.is_some()
        && task.assignee_membership_id.is_none()
        && node
            .executor
            .as_ref()
            .is_some_and(|executor| executor.kind == "agent");
    if !agent_allowed && !can_operate(&task, &node, &role, member, admin) {
        if task.mode == "claim" && task.assignee_membership_id.is_none() {
            return Err(Error::new(StatusCode::CONFLICT, "conflict", "请先认领任务"));
        }
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号没有此权限",
        ));
    }
    let records = instance_records(tx, project_id, instance.id).await?;
    let mut targets: Vec<InstanceRecordRow> = Vec::new();
    if let Some(record_id) = input.record_id {
        let Some(record) = records.iter().find(|r| r.record_id == record_id) else {
            return Err(Error::invalid("记录不在此流程实例中"));
        };
        if !record_target_allowed(&node, &loaded.def, &role, record, action, member) {
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "当前账号没有此权限",
            ));
        }
        targets.push(record.clone());
    } else {
        for record in &records {
            if record_target_allowed(&node, &loaded.def, &role, record, action, member) {
                targets.push(record.clone());
            }
        }
    }
    if targets.is_empty() && action != "agent_complete" {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "当前任务没有可操作的记录",
            json!({ "blockers": [{"message":"当前节点或视图权限不允许该操作"}] }),
        ));
    }
    if let Some(expected) = input.expected_record_revision {
        if targets.len() != 1 {
            return Err(Error::invalid("存在多条记录时请指定记录标识"));
        }
        if targets[0].revision != expected {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "conflict",
                "记录版本已变化，请对比后重试",
                json!({ "current_revision": targets[0].revision }),
            ));
        }
    }
    if action == "approve" {
        for record in &targets {
            let blockers = super::policy::approval_blockers(
                tx,
                &instance.definition,
                project_id,
                record.record_id,
                &task.node_key,
            )
            .await?;
            if !blockers.is_empty() {
                return Err(Error::detail(
                    StatusCode::CONFLICT,
                    "conflict",
                    "阶段审批条件未满足",
                    json!({"record_id":record.record_id,"blockers":blockers}),
                ));
            }
        }
    }
    let blockers =
        super::policy::evidence_blockers(tx, &node, action, project_id, instance.id).await?;
    if !blockers.is_empty() {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "hosted_evidence_blocked",
            "托管代码证据未满足，未创建下游任务",
            json!({"instance_id":instance.id,"node_key":task.node_key,"blockers":blockers}),
        ));
    }
    if action == "return" {
        let target_key = input
            .target_node_key
            .clone()
            .ok_or_else(|| Error::invalid("退回需要选择目标节点"))?;
        let range = effective_range(&flow, &instance.range_key)?;
        if node_of(&flow, &target_key).is_none() {
            return Err(Error::invalid("退回目标节点不存在"));
        }
        if !range.allows_node(&target_key) {
            return Err(Error::detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "out_of_range",
                "退回目标不在当前运行范围内",
                json!({ "target_node_key": target_key, "range_key": range.key }),
            ));
        }
        if !flow
            .edges
            .iter()
            .any(|e| e.from == node.key && e.to == target_key && e.kind == "return")
        {
            return Err(Error::invalid("当前节点不能退回到该目标"));
        }
        if input.reason.as_deref().unwrap_or("").trim().is_empty() {
            return Err(Error::invalid("退回需要填写原因"));
        }
        response.current_node = Some(target_key.clone());
    }
    let new_status = match action {
        "approve" => "approved",
        "return" => "returned",
        _ => "submitted",
    };
    let mut record_ids = Vec::new();
    for record in &targets {
        set_record_status(
            tx,
            project_id,
            instance.id,
            record.record_id,
            new_status,
            member,
        )
        .await?;
        record_ids.push(record.record_id);
    }
    response.record_ids = record_ids;
    let version: Option<i32> = sqlx::query_scalar(
        "UPDATE tasks SET status='completed',version=version+1,updated_at=now(),
           completed_at=now(),completed_by=$1,action=$2
         WHERE id=$3 AND version=$4 AND status IN ('pending','claimed')
         RETURNING version",
    )
    .bind(member)
    .bind(action)
    .bind(task_id)
    .bind(task.version)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(version) = version else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "任务已被处理或版本已变化",
        ));
    };
    response.task_version = version;
    response.status = "completed".into();
    if action == "return" {
        let target_key = input.target_node_key.clone().unwrap();
        sqlx::query(
            "UPDATE tasks SET status='cancelled',version=version+1,updated_at=now()
             WHERE node_run_id=$1 AND id<>$2 AND status IN ('pending','claimed')",
        )
        .bind(task.node_run_id)
        .bind(task_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE node_runs SET status='returned',completed_at=now() WHERE id=$1 AND status='active'",
        )
        .bind(task.node_run_id)
        .execute(&mut **tx)
        .await?;
        let range = effective_range(&flow, &instance.range_key)?;
        let path = path_between(&flow, &target_key, &node.key, &range);
        sqlx::query(
            "UPDATE node_runs SET status='superseded'
             WHERE instance_id=$1 AND node_key=ANY($2) AND status='completed'",
        )
        .bind(instance.id)
        .bind(&path)
        .execute(&mut **tx)
        .await?;
        let next_round = instance.current_round + 1;
        let target_node = node_of(&flow, &target_key).unwrap();
        let (_, next_ids) =
            start_node(tx, project_id, instance.id, target_node, next_round).await?;
        let active: Option<String> = sqlx::query_scalar(
            "SELECT node_key FROM node_runs WHERE instance_id=$1 AND status='active'
             ORDER BY created_at,id LIMIT 1",
        )
        .bind(instance.id)
        .fetch_optional(&mut **tx)
        .await?;
        let current = active.unwrap_or_else(|| target_key.clone());
        sqlx::query(
            "UPDATE flow_instances SET current_node=$1,current_round=$2,updated_at=now() WHERE id=$3",
        )
        .bind(&current)
        .bind(next_round)
        .bind(instance.id)
        .execute(&mut **tx)
        .await?;
        instance.current_node = Some(current.clone());
        instance.current_round = next_round;
        response.current_node = Some(current);
        response.next_task_ids = next_ids;
        response.instance_status = "running".into();
    } else {
        let should_advance = if task.mode == "countersign" {
            let remaining: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM tasks WHERE node_run_id=$1 AND status IN ('pending','claimed')",
            )
            .bind(task.node_run_id)
            .fetch_one(&mut **tx)
            .await?;
            remaining == 0
        } else {
            true
        };
        if should_advance {
            let next_ids = advance_node(
                tx,
                project_id,
                &loaded,
                &mut instance,
                &flow,
                task.node_run_id,
                &node,
                action,
                member,
            )
            .await?;
            response.next_task_ids = next_ids;
        }
        response.current_node = instance.current_node.clone();
        response.instance_status = instance.status.clone();
    }
    run_agent_tasks(tx, project_id, &loaded, git_root).await?;
    reload_instance(tx, &mut instance).await?;
    response.current_node = instance.current_node.clone();
    response.instance_status = instance.status.clone();
    record_action(
        tx,
        &instance,
        task_id,
        member,
        input,
        &input_json,
        idempotency_key,
        &response,
    )
    .await?;
    Ok(response)
}

#[utoipa::path(post,path="/projects/{id}/tasks/{task}/actions",request_body=TaskActionInput,responses((status=200,body=TaskActionResult),(status=403),(status=409),(status=422)))]
async fn task_action(
    mut a: Auth,
    State(app): State<App>,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<TaskActionInput>,
) -> Result<Json<TaskActionResult>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.row.archived {
        return Err(Error::detail(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
            json!({}),
        ));
    }
    let Some((task, mut instance)) = load_task(&mut a.tx, project_id, task_id).await? else {
        return a.deny("tasks.action", &task_id.to_string()).await;
    };
    if instance.status != "running" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "流程实例已结束",
        ));
    }
    let flow = flow_from_instance(&instance)?;
    let node = node_of(&flow, &task.node_key)
        .cloned()
        .ok_or_else(|| Error::invalid("任务节点不存在"))?;
    let role = loaded.role.clone();
    let idempotency_key = headers
        .get("Idempotency-Key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    let input_json = serde_json::to_string(&input).unwrap_or_default();
    if let Some(key) = &idempotency_key {
        let existing: Option<(String, Option<Value>)> = sqlx::query_as(
            "SELECT request_hash,response FROM task_actions
             WHERE tenant_id=current_tenant() AND actor_membership_id=$1 AND task_id=$2 AND idempotency_key=$3",
        )
        .bind(a.member)
        .bind(task_id)
        .bind(key)
        .fetch_optional(&mut *a.tx)
        .await?;
        if let Some((hash, response)) = existing {
            if hash != input_json {
                return Err(Error::detail(
                    StatusCode::CONFLICT,
                    "conflict",
                    "相同幂等键的请求内容不一致",
                    json!({}),
                ));
            }
            let result: TaskActionResult = serde_json::from_value(response.unwrap_or(Value::Null))
                .map_err(|_| {
                    Error::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "internal_error",
                        "任务操作结果无法解析",
                    )
                })?;
            return Ok(Json(result));
        }
    }
    if task.version != input.expected_task_version {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "任务已被处理或版本已变化",
            json!({ "current_task_version": task.version, "task_status": task.status }),
        ));
    }
    let request_id = a.request_id();
    let mut response = TaskActionResult {
        request_id,
        task_id,
        task_version: task.version,
        status: task.status.clone(),
        instance_id: instance.id,
        instance_status: instance.status.clone(),
        current_node: instance.current_node.clone(),
        next_task_ids: vec![],
        record_ids: vec![],
    };

    match input.action.as_str() {
        "claim" => {
            if input.expected_record_revision.is_some()
                || input.record_id.is_some()
                || input.target_node_key.is_some()
            {
                return Err(Error::invalid("认领操作不接受这些参数"));
            }
            if !claim_allowed(&task, &node, &role, a.member, a.admin) {
                if task.mode != "claim" {
                    return Err(Error::invalid("该任务不支持认领"));
                }
                if task.assignee_membership_id.is_some() {
                    return Err(Error::new(StatusCode::CONFLICT, "conflict", "任务已被认领"));
                }
                return a.deny("tasks.action", &task_id.to_string()).await;
            }
            let version: Option<i32> = sqlx::query_scalar(
                "UPDATE tasks SET status='claimed',assignee_membership_id=$1,version=version+1,updated_at=now()
                 WHERE id=$2 AND version=$3 AND status='pending' AND assignee_membership_id IS NULL
                 RETURNING version",
            )
            .bind(a.member)
            .bind(task_id)
            .bind(task.version)
            .fetch_optional(&mut *a.tx)
            .await?;
            let Some(version) = version else {
                return Err(Error::new(StatusCode::CONFLICT, "conflict", "任务已被认领"));
            };
            response.task_version = version;
            response.status = "claimed".into();
            record_action(
                &mut a.tx,
                &instance,
                task_id,
                a.member,
                &input,
                &input_json,
                idempotency_key.as_deref(),
                &response,
            )
            .await?;
            a.finish_id("tasks.claim", format!("{project_id}/{task_id}"))
                .await?;
            Ok(Json(response))
        }
        "transfer" => {
            let Some(target) = input.assignee_membership_id else {
                return Err(Error::invalid("请选择转交对象"));
            };
            let operator = can_operate(&task, &node, &role, a.member, a.admin)
                || claim_allowed(&task, &node, &role, a.member, a.admin)
                || (task.status == "failed" && matches!(role.as_str(), "owner" | "editor"));
            if !operator {
                return a.deny("tasks.action", &task_id.to_string()).await;
            }
            let target_role: Option<String> = sqlx::query_scalar(
                "SELECT role FROM project_members WHERE project_id=$1 AND membership_id=$2",
            )
            .bind(project_id)
            .bind(target)
            .fetch_optional(&mut *a.tx)
            .await?;
            let Some(target_role) = target_role else {
                return Err(Error::invalid("转交对象不是项目成员"));
            };
            if let Some(required) = &task.role
                && target_role != *required
                && target_role != "owner"
            {
                return Err(Error::invalid("转交对象的项目角色不满足节点要求"));
            }
            let version: Option<i32> = sqlx::query_scalar(
                "UPDATE tasks SET assignee_membership_id=$1,
                   status=CASE WHEN mode='claim' OR status='failed' THEN 'claimed' ELSE status END,
                   version=version+1,updated_at=now()
                 WHERE id=$2 AND version=$3 AND status IN ('pending','claimed','failed') RETURNING version",
            )
            .bind(target)
            .bind(task_id)
            .bind(task.version)
            .fetch_optional(&mut *a.tx)
            .await?;
            let Some(version) = version else {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "conflict",
                    "任务已被处理或版本已变化",
                ));
            };
            response.task_version = version;
            response.status = if task.mode == "claim" || task.status == "failed" {
                "claimed".into()
            } else {
                task.status.clone()
            };
            record_action(
                &mut a.tx,
                &instance,
                task_id,
                a.member,
                &input,
                &input_json,
                idempotency_key.as_deref(),
                &response,
            )
            .await?;
            a.finish_id(
                "tasks.transfer",
                format!("{project_id}/{task_id}->{target}"),
            )
            .await?;
            Ok(Json(response))
        }
        action @ ("submit" | "return" | "approve") => {
            let request_id = a.request_id();
            let response = perform_task_completion(
                &mut a.tx,
                project_id,
                task_id,
                a.member,
                a.admin,
                request_id,
                &input,
                idempotency_key.as_deref(),
                app.git_root(),
            )
            .await?;
            a.finish_id("tasks.action", format!("{project_id}/{task_id} {action}"))
                .await?;
            Ok(Json(response))
        }
        "takeover" => {
            // 人工接管：失败任务，或仍有进行中委托（queued/running/waiting_action）
            // 的任务。接管先收回原执行的写入资格，再交回本人办理；
            // 已推送的分支、已提交的文件版本与副作用记录保持不变。
            let active_delegation: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM task_delegations
                 WHERE task_id=$1 AND status IN ('queued','running','waiting_action'))",
            )
            .bind(task_id)
            .fetch_one(&mut *a.tx)
            .await?;
            if task.status != "failed" && !active_delegation {
                return Err(Error::invalid(
                    "只有失败任务或仍有进行中委托的任务可以人工接管",
                ));
            }
            if !matches!(role.as_str(), "owner" | "editor") {
                return a.deny("tasks.action", &task_id.to_string()).await;
            }
            if input.record_id.is_some()
                || input.expected_record_revision.is_some()
                || input.target_node_key.is_some()
            {
                return Err(Error::invalid("接管操作不接受这些参数"));
            }
            if active_delegation {
                let active_runs: Vec<Option<Uuid>> = sqlx::query_scalar(
                    "SELECT agent_run_id FROM task_delegations
                     WHERE task_id=$1 AND status IN ('queued','running','waiting_action')
                     FOR UPDATE",
                )
                .bind(task_id)
                .fetch_all(&mut *a.tx)
                .await?;
                for run_id in active_runs.into_iter().flatten() {
                    super::agent_runtime::cancel_run(&mut a.tx, run_id).await?;
                }
                sqlx::query(
                    "UPDATE task_delegations SET status='cancelled',error='人工接管',
                       finished_at=now(),updated_at=now()
                     WHERE task_id=$1 AND status IN ('queued','running','waiting_action')",
                )
                .bind(task_id)
                .execute(&mut *a.tx)
                .await?;
            }
            let from_status = task.status.clone();
            let version: Option<i32> = sqlx::query_scalar(
                "UPDATE tasks SET status='claimed',assignee_membership_id=$1,version=version+1,updated_at=now(),
                   action=NULL,completed_at=NULL,completed_by=NULL
                 WHERE id=$2 AND version=$3 AND status=$4 RETURNING version",
            )
            .bind(a.member)
            .bind(task_id)
            .bind(task.version)
            .bind(&from_status)
            .fetch_optional(&mut *a.tx)
            .await?;
            let Some(version) = version else {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "conflict",
                    "任务已被处理或版本已变化",
                ));
            };
            response.task_version = version;
            response.status = "claimed".into();
            record_action(
                &mut a.tx,
                &instance,
                task_id,
                a.member,
                &input,
                &input_json,
                idempotency_key.as_deref(),
                &response,
            )
            .await?;
            a.finish_id("tasks.takeover", format!("{project_id}/{task_id}"))
                .await?;
            Ok(Json(response))
        }
        "retry" => {
            if task.status != "failed" {
                return Err(Error::invalid("只有失败任务可以重试"));
            }
            if !matches!(role.as_str(), "owner" | "editor") {
                return a.deny("tasks.action", &task_id.to_string()).await;
            }
            if input.record_id.is_some()
                || input.expected_record_revision.is_some()
                || input.target_node_key.is_some()
            {
                return Err(Error::invalid("重试操作不接受这些参数"));
            }
            let version: Option<i32> = sqlx::query_scalar(
                "UPDATE tasks SET status='pending',assignee_membership_id=NULL,version=version+1,
                   completed_at=NULL,completed_by=NULL,action=NULL,updated_at=now()
                 WHERE id=$1 AND version=$2 AND status='failed' RETURNING version",
            )
            .bind(task_id)
            .bind(task.version)
            .fetch_optional(&mut *a.tx)
            .await?;
            let Some(mut version) = version else {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "conflict",
                    "任务已被处理或版本已变化",
                ));
            };
            // An explicit retry starts a new workspace attempt with a fresh
            // authorization and input snapshot. Automatic model-call resume
            // does not come through this branch and keeps its frozen snapshot.
            sqlx::query("DELETE FROM workspace_task_bindings WHERE task_id=$1")
                .bind(task_id)
                .execute(&mut *a.tx)
                .await?;
            run_agent_tasks(&mut a.tx, project_id, &loaded, app.git_root()).await?;
            let final_task: Option<(String, i32)> =
                sqlx::query_as("SELECT status,version FROM tasks WHERE id=$1")
                    .bind(task_id)
                    .fetch_optional(&mut *a.tx)
                    .await?;
            if let Some((status, latest_version)) = final_task {
                response.status = status;
                version = latest_version;
            }
            reload_instance(&mut a.tx, &mut instance).await?;
            response.task_version = version;
            response.current_node = instance.current_node.clone();
            response.instance_status = instance.status.clone();
            record_action(
                &mut a.tx,
                &instance,
                task_id,
                a.member,
                &input,
                &input_json,
                idempotency_key.as_deref(),
                &response,
            )
            .await?;
            a.finish_id("tasks.retry", format!("{project_id}/{task_id}"))
                .await?;
            Ok(Json(response))
        }
        "terminate" => {
            if !(can_operate(&task, &node, &role, a.member, a.admin)
                || (task.status == "failed" && matches!(role.as_str(), "owner" | "editor")))
                || !matches!(role.as_str(), "owner" | "editor")
            {
                return a.deny("tasks.action", &task_id.to_string()).await;
            }
            if input.record_id.is_some()
                || input.expected_record_revision.is_some()
                || input.target_node_key.is_some()
            {
                return Err(Error::invalid("终止操作不接受这些参数"));
            }
            cancel_instance_tree(&mut a.tx, project_id, instance.id).await?;
            notify_instance_completed(&mut a.tx, project_id, instance.id).await?;
            response.task_version = task.version + 1;
            response.status = "cancelled".into();
            response.instance_status = "cancelled".into();
            response.current_node = None;
            response.next_task_ids = Vec::new();
            response.record_ids = Vec::new();
            record_action(
                &mut a.tx,
                &instance,
                task_id,
                a.member,
                &input,
                &input_json,
                idempotency_key.as_deref(),
                &response,
            )
            .await?;
            a.finish_id("tasks.terminate", format!("{project_id}/{task_id}"))
                .await?;
            Ok(Json(response))
        }
        _ => Err(Error::invalid("未知的任务操作")),
    }
}

#[derive(Serialize, ToSchema)]
struct CheckResult {
    allowed: bool,
    blockers: Vec<ValidationError>,
}

#[utoipa::path(post,path="/projects/{id}/flows/{key}/check",responses((status=200,body=CheckResult),(status=403),(status=404)))]
async fn flow_check(
    mut a: Auth,
    Path((project_id, key)): Path<(Uuid, String)>,
) -> Result<Json<CheckResult>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(flow) = flow_of(&loaded.def, &key).or_else(|| {
        loaded
            .def
            .flows
            .iter()
            .find(|flow| flow.ranges.iter().any(|range| range.key == key))
    }) else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "流程或运行范围不存在",
        ));
    };
    let def = TemplateDef {
        views: loaded.def.views.clone(),
        flows: vec![flow.clone()],
        triggers: loaded.def.triggers.clone(),
        agent_roles: Vec::new(),
    };
    let blockers: Vec<ValidationError> = validate_workflow(&def)
        .into_iter()
        .filter(|e| !e.path.starts_with("triggers"))
        .collect();
    Ok(Json(CheckResult {
        allowed: blockers.is_empty(),
        blockers,
    }))
}

#[derive(Deserialize, ToSchema)]
struct TriggersInput {
    triggers: Vec<TriggerDef>,
}

#[utoipa::path(put,path="/templates/{id}/draft/flows/{key}/triggers",request_body=TriggersInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn update_triggers(
    mut a: Auth,
    Path((template_id, key)): Path<(Uuid, String)>,
    Json(input): Json<TriggersInput>,
) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let row: Option<Value> = sqlx::query_scalar("SELECT draft FROM templates WHERE id=$1")
        .bind(template_id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some(draft) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    };
    let mut def: TemplateDef = serde_json::from_value(draft).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "模板定义无法解析",
        )
    })?;
    if flow_of(&def, &key).is_none() {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "流程不存在"));
    }
    let mut triggers: Vec<TriggerDef> = def
        .triggers
        .into_iter()
        .filter(|t| t.target_flow != key)
        .collect();
    for mut trigger in input.triggers {
        trigger.target_flow = key.clone();
        triggers.push(trigger);
    }
    def.triggers = triggers;
    let errors = super::template::validate_template(&def);
    if !errors.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "触发规则校验失败",
            super::template::error_detail(&errors),
        ));
    }
    sqlx::query("UPDATE templates SET draft=$1,version=version+1,updated_at=now() WHERE id=$2")
        .bind(serde_json::to_value(&def).unwrap())
        .bind(template_id)
        .execute(&mut *a.tx)
        .await?;
    a.finish("templates.triggers", format!("{template_id}/{key}"))
        .await
}

#[derive(Serialize, ToSchema, FromRow)]
struct DashboardProject {
    id: Uuid,
    name: String,
    template_name: String,
    role: String,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct Dashboard {
    pending_count: usize,
    overdue_count: usize,
    running_flows: i64,
    recent_projects: Vec<DashboardProject>,
    pending_tasks: Vec<InboxEntry>,
    due_tasks: Vec<InboxEntry>,
    anomalous_flows: Vec<Value>,
    agent_anomalies: Vec<Value>,
}

#[utoipa::path(get,path="/dashboard",responses((status=200,body=Dashboard),(status=403)))]
async fn dashboard(mut a: Auth) -> Result<Json<Dashboard>> {
    a = a.require("home").await?;
    let filters = InboxFilters {
        project: None,
        node: None,
        due_before: None,
    };
    let inbox = inbox_data(&mut a.tx, a.member, a.admin, &filters, None).await?;
    let now = Utc::now();
    let overdue = inbox
        .pending
        .iter()
        .filter(|entry| entry.task.due_at.is_some_and(|due| due < now))
        .count();
    let due_tasks: Vec<InboxEntry> = inbox
        .pending
        .iter()
        .filter(|entry| {
            entry
                .task
                .due_at
                .is_some_and(|due| due <= now + Duration::days(3))
        })
        .cloned()
        .collect();
    let agent_anomalies: Vec<Value> = inbox
        .pending
        .iter()
        .filter(|entry| entry.task.status == "failed")
        .take(6)
        .map(|entry| {
            json!({
                "task_id": entry.task.id,
                "instance_id": entry.task.instance_id,
                "project_id": entry.task.project_id,
                "project": entry.project_name,
                "flow_name": entry.task.flow_name,
                "node_key": entry.task.node_key,
                "node_name": entry.task.node_name,
                "reason": entry.task.failure_reason,
            })
        })
        .collect();
    let recent_projects: Vec<DashboardProject> = sqlx::query_as(
        "SELECT p.id,p.name,p.template_name,
           COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) role,p.updated_at
         FROM projects p LEFT JOIN project_members pm ON pm.project_id=p.id AND pm.membership_id=$1
         WHERE COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) IS NOT NULL AND NOT p.archived
         ORDER BY p.updated_at DESC LIMIT 5",
    )
    .bind(a.member)
    .bind(a.admin)
    .fetch_all(&mut *a.tx)
    .await?;
    let running_flows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow_instances i
         WHERE i.status='running' AND (
           EXISTS(SELECT FROM project_members pm WHERE pm.project_id=i.project_id AND pm.membership_id=$1)
           OR $2)",
    )
    .bind(a.member)
    .bind(a.admin)
    .fetch_one(&mut *a.tx)
    .await?;
    let anomalies: Vec<(Uuid, Uuid, String, String, Option<String>)> = sqlx::query_as(
        "SELECT i.id,p.id,p.name,i.flow_name,i.current_node FROM flow_instances i
         JOIN projects p ON p.id=i.project_id
         WHERE i.status='running'
           AND (EXISTS(SELECT FROM project_members pm WHERE pm.project_id=i.project_id AND pm.membership_id=$1) OR $2)
           AND NOT EXISTS(
             SELECT FROM tasks t JOIN node_runs nr ON nr.id=t.node_run_id
             WHERE t.instance_id=i.id AND nr.status='active' AND t.status IN ('pending','claimed'))
         LIMIT 10",
    )
    .bind(a.member)
    .bind(a.admin)
    .fetch_all(&mut *a.tx)
    .await?;
    let anomalous_flows = anomalies
        .into_iter()
        .map(|(id, project_id, project, flow_name, node)| {
            json!({"instance_id":id,"project_id":project_id,"project":project,"flow_name":flow_name,"current_node":node})
        })
        .collect();
    let pending_count = inbox.pending.len();
    Ok(Json(Dashboard {
        pending_count,
        overdue_count: overdue,
        running_flows,
        recent_projects,
        pending_tasks: inbox.pending.into_iter().take(6).collect(),
        due_tasks: due_tasks.into_iter().take(6).collect(),
        anomalous_flows,
        agent_anomalies,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::template::FieldDef;

    #[test]
    fn builtin_templates_use_one_valid_main_graph() {
        for (name, json) in [
            (
                "通用协作",
                include_str!("../../../contracts/templates/collab.json"),
            ),
            (
                "活动筹备",
                include_str!("../../../contracts/templates/activity.json"),
            ),
            (
                "软件研发",
                include_str!("../../../contracts/templates/development.json"),
            ),
            (
                "简单研发",
                include_str!("../../../contracts/templates/simple-development.json"),
            ),
        ] {
            let def: TemplateDef = serde_json::from_str(json).unwrap();
            assert_eq!(def.flows.len(), 1, "{name} 应只有一个主流程");
            let errors = crate::modules::template::validate_template(&def);
            assert!(errors.is_empty(), "{name} 模板校验失败：{errors:?}");
        }
    }

    #[test]
    fn agent_trigger_cycle_is_rejected_across_ranges() {
        let def = TemplateDef {
            views: vec![test_view()],
            flows: vec![FlowDef {
                reusable: false,
                key: "agent_loop".into(),
                name: "智能体循环".into(),
                description: String::new(),
                start: Some("agent_node".into()),
                input: Some(FlowInput {
                    view: "activity".into(),
                    multiple: false,
                    required: true,
                }),
                nodes: vec![NodeDef {
                    evidence: None,
                    key: "agent_node".into(),
                    name: "智能体节点".into(),
                    description: String::new(),
                    x: 0.0,
                    y: 0.0,
                    views: vec![NodeViewGrant {
                        view: "activity".into(),
                        actions: vec!["view".into(), "submit".into()],
                        scope: "input".into(),
                    }],
                    executor: Some(Executor {
                        kind: "agent".into(),
                        role: None,
                        membership_id: None,
                        agent: Some("a1".into()),
                        agent_version: None,
                        role_key: None,
                    }),
                    mode: "direct".into(),
                    terminal: true,
                    join: false,
                    due_hours: None,
                    plan_days: None,
                    plan_role: None,
                    instructions: String::new(),
                    maps: vec![],
                    required_capabilities: Vec::new(),
                    delivery: None,
                    on_blocked: None,
                }],
                edges: vec![],
                ranges: vec![],
            }],
            triggers: vec![TriggerDef {
                key: "agent_again".into(),
                name: "智能体再次触发".into(),
                kind: "agent".into(),
                target_flow: "agent_loop".into(),
                range_key: "full".into(),
                enabled: true,
                roles: vec![],
                members: vec![],
                views: vec![],
                agents: vec!["a1".into()],
                source_view: None,
                event: None,
                conditions: None,
                inputs: None,
            }],
            agent_roles: Vec::new(),
        };
        let errors = validate_workflow(&def);
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("智能体触发不能形成循环")),
            "expected agent trigger recursion to be rejected: {errors:?}"
        );
    }

    #[test]
    fn new_template_starts_with_one_valid_main_flow() {
        let view = crate::modules::template::default_view();
        let def = TemplateDef {
            views: vec![view.clone()],
            flows: vec![crate::modules::template::default_flow(&view.key)],
            triggers: vec![],
            agent_roles: Vec::new(),
        };
        assert_eq!(def.flows.len(), 1);
        assert_eq!(def.flows[0].key, "main");
        let errors = crate::modules::template::validate_template(&def);
        assert!(errors.is_empty(), "新模板默认主图校验失败：{errors:?}");
    }

    #[test]
    fn development_ranges_share_the_main_graph() {
        let def: TemplateDef = serde_json::from_str(include_str!(
            "../../../contracts/templates/development.json"
        ))
        .unwrap();
        let flow = &def.flows[0];
        let iteration = match effective_range(flow, "requirement_iteration") {
            Ok(range) => range,
            Err(_) => panic!("需求迭代范围应存在"),
        };
        assert_eq!(iteration.start, "requirement_draft");
        assert!(iteration.is_exit(node_of(flow, "requirement_approve").unwrap(), "approve"));
        assert!(iteration.allows_node("requirement_draft"));
        assert!(!iteration.allows_node("design_draft"));
        let delivery = match effective_range(flow, "requirement_delivery") {
            Ok(range) => range,
            Err(_) => panic!("需求开发测试闭环范围应存在"),
        };
        let approve = node_of(flow, "requirement_approve").unwrap();
        assert!(!delivery.is_exit(approve, "approve"));
        assert!(delivery.allows_node("design_draft"));
        assert!(delivery.is_exit(node_of(flow, "requirement_verify").unwrap(), "approve"));
        assert_eq!(
            flow.ranges
                .iter()
                .filter(|range| range.key == "requirement_iteration")
                .count(),
            1
        );
    }

    fn field(key: &str, kind: &str, default: Option<Value>) -> FieldDef {
        FieldDef {
            key: key.into(),
            name: key.into(),
            kind: kind.into(),
            system: false,
            required: false,
            default,
            options: if kind == "multiselect" {
                vec!["紧急".into(), "跟进".into()]
            } else {
                vec![]
            },
            ref_view: None,
            validation: None,
            html_preview: None,
        }
    }

    fn test_view() -> ViewDef {
        ViewDef {
            layouts: vec![],
            approval_rules: None,
            key: "activity".into(),
            name: "活动".into(),
            description: String::new(),
            display: "list".into(),
            permissions: Default::default(),
            delete_scope: Default::default(),
            columns: vec![],
            default_columns: vec![],
            form: Vec::new(),
            fields: vec![
                field("prepare_materials", "boolean", Some(Value::Bool(false))),
                field("budget", "number", None),
                field("note", "text", None),
                field("tags", "multiselect", None),
            ],
        }
    }

    #[test]
    fn conditions_use_field_defaults_and_all_any() {
        let view = test_view();
        let old = default_event_data(&view);
        let mut new = old.clone();
        new.insert("prepare_materials".into(), json!(true));
        new.insert("budget".into(), json!(150));
        new.insert("note".into(), json!("需要展台和物料"));
        new.insert("tags".into(), json!(["紧急"]));
        assert!(evaluate_conditions(
            Some(
                &json!({"all":[{"field":"prepare_materials","op":"changed_from_to","from":false,"to":true}]})
            ),
            &view,
            &old,
            &new
        ));
        assert!(!evaluate_conditions(
            Some(
                &json!({"all":[{"field":"prepare_materials","op":"changed_from_to","from":false,"to":true}]})
            ),
            &view,
            &old,
            &old
        ));
        assert!(evaluate_conditions(
            Some(&json!({"any":[
                {"field":"budget","op":"range","min":100,"max":200},
                {"field":"note","op":"equals","value":"x"}
            ]})),
            &view,
            &old,
            &new
        ));
        assert!(evaluate_conditions(
            Some(&json!({"field":"note","op":"contains","value":"物料"})),
            &view,
            &old,
            &new
        ));
        assert!(evaluate_conditions(
            Some(&json!({"field":"tags","op":"contains","value":"紧急"})),
            &view,
            &old,
            &new
        ));
        assert!(evaluate_conditions(
            Some(&json!({"field":"budget","op":"equals","value":150})),
            &view,
            &old,
            &new
        ));
        assert!(!evaluate_conditions(
            Some(&json!({"field":"budget","op":"range","min":200})),
            &view,
            &old,
            &new
        ));
        assert!(evaluate_conditions(None, &view, &old, &new));
        assert!(evaluate_conditions(Some(&json!({})), &view, &old, &new));
    }

    #[test]
    fn event_triggers_respect_type_and_enabled() {
        let view = test_view();
        let old = default_event_data(&view);
        let mut new = old.clone();
        new.insert("prepare_materials".into(), json!(true));
        let trigger = TriggerDef {
            key: "start".into(),
            name: "start".into(),
            kind: "event".into(),
            target_flow: "prepare_materials".into(),
            range_key: "full".into(),
            enabled: true,
            roles: vec![],
            members: vec![],
            views: vec![],
            agents: vec![],
            source_view: Some("activity".into()),
            event: Some("save".into()),
            conditions: Some(
                json!({"all":[{"field":"prepare_materials","op":"changed_from_to","from":false,"to":true}]}),
            ),
            inputs: Some(json!({"activities":["$event.record_id"]})),
        };
        assert!(trigger_matches_event(&trigger, &view, "create", &old, &new));
        assert!(trigger_matches_event(&trigger, &view, "update", &old, &new));
        assert!(!trigger_matches_event(
            &trigger, &view, "create", &old, &old
        ));
        let mut disabled = trigger.clone();
        disabled.enabled = false;
        assert!(!trigger_matches_event(
            &disabled, &view, "create", &old, &new
        ));
        let mut only_update = trigger.clone();
        only_update.event = Some("update".into());
        assert!(!trigger_matches_event(
            &only_update,
            &view,
            "create",
            &old,
            &new
        ));
        assert!(trigger_matches_event(
            &only_update,
            &view,
            "update",
            &old,
            &new
        ));
        let mut field_change = trigger.clone();
        field_change.event = Some("field_change".into());
        assert!(trigger_matches_event(
            &field_change,
            &view,
            "update",
            &old,
            &new
        ));
        field_change.conditions =
            Some(json!({"field":"prepare_materials","op":"equals","value":true}));
        assert!(!trigger_matches_event(
            &field_change,
            &view,
            "update",
            &old,
            &new
        ));
        field_change.conditions = None;
        assert!(!trigger_matches_event(
            &field_change,
            &view,
            "update",
            &old,
            &new
        ));
    }

    #[test]
    fn event_input_mapping_collects_record_ids() {
        let flow = FlowDef {
            reusable: false,
            key: "f".into(),
            name: "f".into(),
            description: String::new(),
            start: None,
            input: Some(FlowInput {
                view: "activity".into(),
                multiple: false,
                required: true,
            }),
            nodes: vec![],
            edges: vec![],
            ranges: vec![],
        };
        let record = Uuid::new_v4();
        let trigger = TriggerDef {
            key: "t".into(),
            name: String::new(),
            kind: "event".into(),
            target_flow: "f".into(),
            range_key: "full".into(),
            enabled: true,
            roles: vec![],
            members: vec![],
            views: vec![],
            agents: vec![],
            source_view: Some("activity".into()),
            event: Some("save".into()),
            conditions: None,
            inputs: Some(json!({"activities":["$event.record_id"]})),
        };
        assert_eq!(
            trigger_record_ids(&trigger, record, &flow, "full"),
            vec![record]
        );
        let mut no_inputs = trigger.clone();
        no_inputs.inputs = None;
        assert_eq!(
            trigger_record_ids(&no_inputs, record, &flow, "full"),
            vec![record]
        );
        let mut no_flow_input = flow.clone();
        no_flow_input.input = None;
        assert!(trigger_record_ids(&no_inputs, record, &no_flow_input, "full").is_empty());
    }

    #[tokio::test]
    async fn duplicate_record_event_starts_only_one_instance() {
        let Ok(url) = std::env::var("NEXORA_TEST_DATABASE_URL") else {
            return;
        };
        let owner = PgPool::connect(&url).await.unwrap();
        let runtime = crate::connect(&url, None).await.unwrap();
        sqlx::raw_sql(include_str!("../../seed.sql"))
            .execute(&owner)
            .await
            .unwrap();
        let tenant: Uuid = sqlx::query_scalar("SELECT id FROM tenants WHERE code='atlas'")
            .fetch_one(&owner)
            .await
            .unwrap();
        let member: Uuid = sqlx::query_scalar(
            "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
             JOIN tenants t ON t.id=m.tenant_id WHERE t.code='atlas' AND u.username='lin'",
        )
        .fetch_one(&owner)
        .await
        .unwrap();
        let draft = json!({
            "views": [{
                "key": "activity",
                "name": "活动",
                "permissions": {"owner": ["view"]},
                "fields": []
            }],
            "flows": [{
                "key": "dedup_flow",
                "name": "去重流程",
                "input": {"view": "activity", "required": true, "multiple": false},
                "nodes": [{
                    "key": "only",
                    "name": "唯一节点",
                    "mode": "direct",
                    "terminal": true,
                    "executor": {"type": "role", "role": "owner"},
                    "views": [{"view": "activity", "actions": ["view"], "scope": "input"}]
                }],
                "edges": []
            }],
            "triggers": [{
                "key": "dedup_trigger",
                "type": "event",
                "target_flow": "dedup_flow",
                "enabled": true,
                "source_view": "activity",
                "event": "save",
                "inputs": {"activities": ["$event.record_id"]}
            }]
        });
        let template_id: Uuid = sqlx::query_scalar(
            "INSERT INTO templates(tenant_id,name,description,draft) VALUES($1,$2,'',$3) RETURNING id",
        )
        .bind(tenant)
        .bind(format!("去重模板{}", Uuid::new_v4().simple()))
        .bind(&draft)
        .fetch_one(&owner)
        .await
        .unwrap();
        let project_id: Uuid = sqlx::query_scalar(
            "INSERT INTO projects(tenant_id,name,description,template_id,template_name,template_version,snapshot,created_by)
             VALUES($1,$2,'',$3,'去重模板',1,$4,$5) RETURNING id",
        )
        .bind(tenant)
        .bind(format!("去重项目{}", Uuid::new_v4().simple()))
        .bind(template_id)
        .bind(&draft)
        .bind(member)
        .fetch_one(&owner)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
             VALUES($1,$2,$3,'owner')",
        )
        .bind(tenant)
        .bind(project_id)
        .bind(member)
        .execute(&owner)
        .await
        .unwrap();
        let record_id: Uuid = sqlx::query_scalar(
            "INSERT INTO records(tenant_id,project_id,view_key,title,body,data,status,revision,created_by,updated_by)
             VALUES($1,$2,'activity','投票','',$3,'draft',1,$4,$4) RETURNING id",
        )
        .bind(tenant)
        .bind(project_id)
        .bind(json!({}))
        .bind(member)
        .fetch_one(&owner)
        .await
        .unwrap();
        let event = RecordEvent {
            event_id: Uuid::new_v4(),
            project_id,
            view_key: "activity".into(),
            record_id,
            kind: "create".into(),
            old: Map::new(),
            new: Map::new(),
        };
        assert!(
            process_record_event(
                &runtime,
                tenant,
                member,
                false,
                event.clone(),
                &std::env::temp_dir(),
            )
            .await
            .is_ok()
        );
        assert!(
            process_record_event(
                &runtime,
                tenant,
                member,
                false,
                event,
                &std::env::temp_dir(),
            )
            .await
            .is_ok()
        );
        let instances: i64 =
            sqlx::query_scalar("SELECT count(*) FROM flow_instances WHERE project_id=$1")
                .bind(project_id)
                .fetch_one(&owner)
                .await
                .unwrap();
        assert_eq!(instances, 1);
        let receipts: i64 =
            sqlx::query_scalar("SELECT count(*) FROM event_receipts WHERE project_id=$1")
                .bind(project_id)
                .fetch_one(&owner)
                .await
                .unwrap();
        assert_eq!(receipts, 1);
        let tasks: i64 = sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1")
            .bind(project_id)
            .fetch_one(&owner)
            .await
            .unwrap();
        assert_eq!(tasks, 1);
    }

    #[test]
    fn simulation_previews_sample_condition_path_and_actions() {
        let node = |key: &str, name: &str, terminal: bool, actions: Vec<&str>| NodeDef {
            evidence: None,
            key: key.into(),
            name: name.into(),
            description: String::new(),
            x: 0.0,
            y: 0.0,
            views: vec![NodeViewGrant {
                view: "activity".into(),
                actions: actions.into_iter().map(str::to_owned).collect(),
                scope: "input".into(),
            }],
            executor: Some(Executor {
                kind: "role".into(),
                role: Some("owner".into()),
                membership_id: None,
                agent: None,
                agent_version: None,
                role_key: None,
            }),
            mode: "direct".into(),
            terminal,
            join: false,
            due_hours: None,
            plan_days: None,
            plan_role: None,
            instructions: String::new(),
            maps: vec![],
            required_capabilities: Vec::new(),
            delivery: None,
            on_blocked: None,
        };
        let def = TemplateDef {
            views: vec![test_view()],
            flows: vec![FlowDef {
                reusable: false,
                key: "sample_flow".into(),
                name: "样例流程".into(),
                description: String::new(),
                start: Some("start".into()),
                input: Some(FlowInput {
                    view: "activity".into(),
                    multiple: false,
                    required: true,
                }),
                nodes: vec![
                    node("start", "开始", false, vec!["view", "submit"]),
                    node("yes", "通过", true, vec!["view", "approve"]),
                    node("no", "默认", true, vec!["view"]),
                ],
                ranges: vec![],
                edges: vec![
                    EdgeDef {
                        from: "start".into(),
                        to: "yes".into(),
                        kind: "condition".into(),
                        condition: Some(json!({
                            "field": "prepare_materials",
                            "op": "equals",
                            "value": true
                        })),
                        label: String::new(),
                        wait: None,
                        subflow: None,
                        subflow_range: None,
                        on_cancel: None,
                    },
                    EdgeDef {
                        from: "start".into(),
                        to: "no".into(),
                        kind: "default".into(),
                        condition: None,
                        label: String::new(),
                        wait: None,
                        subflow: None,
                        subflow_range: None,
                        on_cancel: None,
                    },
                ],
            }],
            triggers: vec![],
            agent_roles: Vec::new(),
        };
        let steps = simulate_steps(
            &def,
            None,
            None,
            Some(&json!({"title":"样例","data":{"prepare_materials":true}})),
        )
        .unwrap();
        let keys: Vec<&str> = steps
            .iter()
            .map(|step| step["node_key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, vec!["start", "yes"]);
        assert!(
            steps[0]["actions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|action| action == "submit")
        );
        let steps = simulate_steps(
            &def,
            None,
            None,
            Some(&json!({"data":{"prepare_materials":false}})),
        )
        .unwrap();
        let keys: Vec<&str> = steps
            .iter()
            .map(|step| step["node_key"].as_str().unwrap())
            .collect();
        assert_eq!(keys, vec!["start", "no"]);
    }

    #[test]
    fn event_trigger_recursion_is_rejected() {
        let def = TemplateDef {
            views: vec![test_view()],
            flows: vec![FlowDef {
                reusable: false,
                key: "recursive_flow".into(),
                name: "递归流程".into(),
                description: String::new(),
                start: Some("write".into()),
                input: Some(FlowInput {
                    view: "activity".into(),
                    multiple: false,
                    required: true,
                }),
                nodes: vec![NodeDef {
                    evidence: None,
                    key: "write".into(),
                    name: "写回活动".into(),
                    description: String::new(),
                    x: 0.0,
                    y: 0.0,
                    views: vec![NodeViewGrant {
                        view: "activity".into(),
                        actions: vec!["view".into(), "update".into()],
                        scope: "all".into(),
                    }],
                    executor: Some(Executor {
                        kind: "role".into(),
                        role: Some("owner".into()),
                        membership_id: None,
                        agent: None,
                        agent_version: None,
                        role_key: None,
                    }),
                    mode: "direct".into(),
                    terminal: true,
                    join: false,
                    due_hours: None,
                    plan_days: None,
                    plan_role: None,
                    instructions: String::new(),
                    maps: vec![],
                    required_capabilities: Vec::new(),
                    delivery: None,
                    on_blocked: None,
                }],
                edges: vec![],
                ranges: vec![],
            }],
            triggers: vec![TriggerDef {
                key: "recursive_event".into(),
                name: "递归事件".into(),
                kind: "event".into(),
                target_flow: "recursive_flow".into(),
                range_key: "full".into(),
                enabled: true,
                roles: vec![],
                members: vec![],
                views: vec![],
                agents: vec![],
                source_view: Some("activity".into()),
                event: Some("save".into()),
                conditions: None,
                inputs: None,
            }],
            agent_roles: Vec::new(),
        };
        let errors = validate_workflow(&def);
        assert!(
            errors
                .iter()
                .any(|error| error.message.contains("递归风险")),
            "expected recursion check to reject the event trigger"
        );
    }
}
