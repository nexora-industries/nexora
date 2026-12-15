use super::agent::{AgentDef, mock_structured_draft, parse_model_json, validate_structured};
use super::project::{
    Loaded, acceptance_approval_blockers, change_approval_blockers, has_action, load,
    release_approval_blockers, requirement_approval_blockers, sign_acceptance_record,
    stage_approval_blockers, trigger_payment_nodes, view_for,
};
use super::template::{ACTIONS, ROLES, TemplateDef, ValidationError, ViewDef, key_ok};
use super::*;
use axum::extract::Query;
use axum::http::HeaderMap;
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{DateTime, Duration, Utc};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct FlowDef {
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

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct NodeDef {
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
    #[serde(default)]
    pub instructions: String,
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

pub fn validate_workflow(def: &TemplateDef) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut push = |path: String, message: String| {
        errors.push(ValidationError { path, message });
    };
    let view_keys: HashSet<&str> = def.views.iter().map(|v| v.key.as_str()).collect();
    let all_flow_keys: HashSet<&str> = def.flows.iter().map(|f| f.key.as_str()).collect();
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
                        if exec.agent.as_deref().unwrap_or("").trim().is_empty() {
                            push(format!("{nb}.executor.agent"), "请选择执行智能体".into());
                        }
                    }
                    other => push(
                        format!("{nb}.executor.type"),
                        format!("未知的执行者类型：{other}"),
                    ),
                },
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
                    None => push(format!("{eb}.subflow"), "子流程连线必须选择目标流程".into()),
                    Some(key) if !all_flow_keys.contains(key) => {
                        push(format!("{eb}.subflow"), format!("子流程不存在：{key}"))
                    }
                    Some(key) if key == flow.key => {
                        push(format!("{eb}.subflow"), "子流程不能指向当前流程".into())
                    }
                    Some(_) => {}
                }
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
        for node in &flow.nodes {
            let normal_edges: Vec<&EdgeDef> = flow
                .edges
                .iter()
                .filter(|e| e.from == node.key && e.kind != "return")
                .collect();
            if !node.terminal && normal_edges.is_empty() {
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
            while let Some(current) = queue.pop_front() {
                for edge in flow.edges.iter().filter(|e| e.from == current) {
                    if reachable.insert(edge.to.clone()) {
                        queue.push_back(edge.to.clone());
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
        if let Some(start_key) = &start
            && cycle(start_key, flow, &mut visiting, &mut visited)
        {
            push(format!("{base}.edges"), "普通连线不能形成循环".into());
        }
    }

    let mut subflow_targets: HashMap<&str, Vec<&str>> = HashMap::new();
    for flow in &def.flows {
        for edge in &flow.edges {
            if edge.kind == "subflow"
                && let Some(target) = edge.subflow.as_deref()
            {
                subflow_targets
                    .entry(flow.key.as_str())
                    .or_default()
                    .push(target);
            }
        }
    }
    fn flow_cycle(
        node: &str,
        map: &HashMap<&str, Vec<&str>>,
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
    for flow in &def.flows {
        if flow_cycle(
            &flow.key,
            &subflow_targets,
            &mut HashSet::new(),
            &mut HashSet::new(),
        ) {
            push("flows".into(), "子流程不能形成循环".into());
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
                    .and_then(|flow| flow.input.as_ref().map(|input| input.view.clone()))
            });
            if let Some(view) = view_key
                .as_deref()
                .and_then(|key| def.views.iter().find(|view| view.key == key))
            {
                validate_conditions(conditions, view, &format!("{base}.conditions"), &mut push);
            }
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

pub(super) fn trigger_event_matches(trigger: &TriggerDef, event_kind: &str) -> bool {
    match trigger.event.as_deref() {
        Some("create") => event_kind == "create",
        Some("update") => event_kind == "update",
        Some("save") | Some("any_save") | Some("any") | None => true,
        Some("field_change") => true,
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

fn trigger_record_ids(trigger: &TriggerDef, event_record: Uuid, flow: &FlowDef) -> Vec<Uuid> {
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
    if ids.is_empty() && flow.input.is_some() {
        ids.push(event_record);
    }
    ids.sort();
    ids.dedup();
    ids
}

#[derive(Clone)]
pub(super) struct RecordEvent {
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
        Some(&trigger.key),
        "event",
        record_ids,
        inputs,
        member,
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

pub(super) async fn process_record_event(
    pool: &PgPool,
    tenant: Uuid,
    member: Uuid,
    admin: bool,
    event: RecordEvent,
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
        let record_ids = trigger_record_ids(&trigger, event.record_id, &flow);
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
                eprintln!("event trigger {} could not start its flow", trigger.key);
            }
        }
    }
    run_agent_tasks(&mut tx, event.project_id, &loaded).await?;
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
    definition: Value,
    inputs: Value,
    status: String,
    current_node: Option<String>,
    current_round: i32,
    started_by: Uuid,
    trigger_key: Option<String>,
    trigger_type: String,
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

async fn reload_instance(tx: &mut Tx, instance: &mut InstanceRow) -> Result<()> {
    let row: Option<(String, Option<String>, Option<DateTime<Utc>>)> =
        sqlx::query_as("SELECT status,current_node,completed_at FROM flow_instances WHERE id=$1")
            .bind(instance.id)
            .fetch_optional(&mut **tx)
            .await?;
    if let Some((status, current_node, completed_at)) = row {
        instance.status = status;
        instance.current_node = current_node;
        instance.completed_at = completed_at;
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
    target_node_key: String,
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
    let allowed = node_of(&flow, &joined.task.node_key)
        .map(|node| task_allowed_actions(&joined.task, node, def, &flow, role, member, admin))
        .unwrap_or_default();
    let return_targets = flow
        .edges
        .iter()
        .filter(|edge| edge.from == joined.task.node_key && edge.kind == "return")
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
        node_key: joined.task.node_key.clone(),
        node_name: joined.task.node_name.clone(),
        mode: joined.task.mode.clone(),
        role: joined.task.role.clone(),
        assignee_membership_id: joined.task.assignee_membership_id,
        assignee: joined.assignee_name.clone(),
        status: joined.task.status.clone(),
        version: joined.task.version,
        due_at: joined.task.due_at,
        allowed_actions: allowed,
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
        "SELECT t.*,i.flow_key,i.flow_name,i.definition,m.name assignee_name,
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
    let revision: Option<i32> = sqlx::query_scalar(
        "UPDATE records SET status=$1,revision=revision+1,updated_by=$2,updated_at=now()
         WHERE id=$3 AND project_id=$4 AND deleted_at IS NULL RETURNING revision",
    )
    .bind(status)
    .bind(member)
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(revision) = revision else {
        return Err(Error::invalid("流程关联的记录不存在"));
    };
    sqlx::query(
        "INSERT INTO record_revisions(tenant_id,project_id,record_id,revision,view_key,title,body,data,parent_id,status,created_by)
         SELECT tenant_id,project_id,id,revision,view_key,title,body,data,parent_id,status,updated_by FROM records WHERE id=$1",
    )
    .bind(record_id)
    .execute(&mut **tx)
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
    Ok(revision)
}

fn flow_node_next(flow: &FlowDef, node: &NodeDef) -> Option<String> {
    if node.terminal {
        return None;
    }
    let outgoing: Vec<&EdgeDef> = flow
        .edges
        .iter()
        .filter(|e| e.from == node.key && e.kind != "return")
        .collect();
    outgoing
        .iter()
        .find(|e| e.kind == "normal")
        .or_else(|| outgoing.iter().find(|e| e.kind == "condition"))
        .or_else(|| outgoing.iter().find(|e| e.kind == "wait"))
        .or_else(|| outgoing.iter().find(|e| e.kind == "subflow"))
        .or_else(|| outgoing.iter().find(|e| e.kind == "default"))
        .map(|e| e.to.clone())
}

async fn flow_next_with_context(
    tx: &mut Tx,
    def: &TemplateDef,
    instance: &InstanceRow,
    flow: &FlowDef,
    node: &NodeDef,
) -> Result<Option<EdgeDef>> {
    if node.terminal {
        return Ok(None);
    }
    let edges: Vec<&EdgeDef> = flow
        .edges
        .iter()
        .filter(|edge| edge.from == node.key && edge.kind != "return")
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
) -> std::result::Result<Vec<Value>, String> {
    let flow = match flow_key {
        Some(key) => def
            .flows
            .iter()
            .find(|flow| flow.key == key)
            .ok_or_else(|| format!("流程不存在：{key}"))?,
        None => match def.flows.first() {
            Some(flow) => flow,
            None => return Ok(vec![]),
        },
    };
    let start = flow
        .start
        .clone()
        .or_else(|| flow.nodes.first().map(|n| n.key.clone()))
        .ok_or_else(|| "流程缺少起始节点".to_string())?;
    let mut steps = Vec::new();
    let mut visited = HashSet::new();
    let mut pending = vec![start];
    while let Some(key) = pending.pop() {
        if !visited.insert(key.clone()) {
            continue;
        }
        let Some(node) = node_of(flow, &key) else {
            continue;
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
        steps.push(json!({
            "node_key": node.key,
            "node_name": node.name,
            "mode": node.mode,
            "terminal": node.terminal,
            "join": node.join,
            "executor": executor,
            "views": views
        }));
        if node.terminal {
            continue;
        }
        let branches: Vec<&EdgeDef> = flow
            .edges
            .iter()
            .filter(|edge| edge.from == node.key && edge.kind == "parallel")
            .collect();
        for edge in branches.into_iter().rev() {
            pending.push(edge.to.clone());
        }
        if let Some(next) = flow_node_next(flow, node)
            && !flow
                .edges
                .iter()
                .any(|edge| edge.from == node.key && edge.kind == "parallel")
        {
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
        "SELECT t.*,i.flow_key,i.flow_name,i.definition,m.name assignee_name,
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
            "INSERT INTO instance_records(tenant_id,project_id,instance_id,record_id,record_revision,kind,node_key,round)
             SELECT current_tenant(),$1,$2,$3,$4,'output',$5,$6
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
        "SELECT t.*,i.flow_key,i.flow_name,i.definition,m.name assignee_name,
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
struct InboxFilters {
    project: Option<Uuid>,
    node: Option<String>,
    due_before: Option<DateTime<Utc>>,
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
struct InboxPage {
    pending: Vec<InboxEntry>,
    done: Vec<InboxEntry>,
}

#[derive(FromRow)]
struct DoneRow {
    #[sqlx(flatten)]
    task: TaskRow,
    flow_key: String,
    flow_name: String,
    definition: Value,
    assignee_name: Option<String>,
    last_action: String,
    acted_at: DateTime<Utc>,
    reason: Option<String>,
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

async fn inbox_data(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    filters: &InboxFilters,
) -> Result<InboxPage> {
    let projects = user_projects(tx, member, admin).await?;
    let definitions: HashMap<Uuid, TemplateDef> = projects
        .iter()
        .filter_map(|(id, (_, _, snapshot))| {
            serde_json::from_str::<TemplateDef>(snapshot)
                .ok()
                .map(|def| (*id, def))
        })
        .collect();
    let pending_rows: Vec<TaskJoined> = sqlx::query_as(
        "SELECT t.*,i.flow_key,i.flow_name,i.definition,m.name assignee_name,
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
        "SELECT t.*,i.flow_key,i.flow_name,i.definition,m.name assignee_name,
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
    Ok(InboxPage { pending, done })
}

#[utoipa::path(get,path="/inbox",params(InboxFilters),responses((status=200,body=InboxPage),(status=403)))]
async fn inbox(mut a: Auth, Query(filters): Query<InboxFilters>) -> Result<Json<InboxPage>> {
    a = a.require("inbox").await?;
    Ok(Json(
        inbox_data(&mut a.tx, a.member, a.admin, &filters).await?,
    ))
}

#[derive(Serialize, ToSchema)]
struct FlowOption {
    key: String,
    name: String,
    description: String,
    input_view: Option<String>,
    input_required: bool,
    input_multiple: bool,
    manual_trigger_keys: Vec<String>,
}

#[utoipa::path(get,path="/projects/{id}/flows",responses((status=200,body=[FlowOption]),(status=403)))]
async fn project_flows(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<FlowOption>>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let list = loaded
        .def
        .flows
        .iter()
        .map(|flow| {
            let can_see_input = flow.input.as_ref().is_none_or(|input| {
                view_for(&loaded.def, &input.view)
                    .is_some_and(|view| has_action(view, &loaded.role, "view"))
            });
            FlowOption {
                key: flow.key.clone(),
                name: flow.name.clone(),
                description: flow.description.clone(),
                input_view: flow.input.as_ref().map(|i| i.view.clone()),
                input_required: flow.input.as_ref().map(|i| i.required).unwrap_or(false),
                input_multiple: flow.input.as_ref().map(|i| i.multiple).unwrap_or(false),
                manual_trigger_keys: if can_see_input {
                    loaded
                        .def
                        .triggers
                        .iter()
                        .filter(|t| {
                            t.target_flow == flow.key
                                && t.kind == "manual"
                                && t.enabled
                                && role_can_start(t, &loaded.role, a.member)
                        })
                        .map(|t| t.key.clone())
                        .collect()
                } else {
                    vec![]
                },
            }
        })
        .collect();
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
struct StartInput {
    #[serde(default)]
    trigger_key: Option<String>,
    #[serde(default)]
    record_ids: Vec<Uuid>,
    #[serde(default)]
    inputs: Map<String, Value>,
}

#[derive(Serialize, ToSchema)]
struct InstanceMutation {
    request_id: Uuid,
    instance_id: Uuid,
    current_node: String,
    task_ids: Vec<Uuid>,
}

#[allow(clippy::too_many_arguments)]
async fn begin_instance(
    tx: &mut Tx,
    def: &TemplateDef,
    loaded: &Loaded,
    flow: &FlowDef,
    trigger_key: Option<&str>,
    trigger_type: &str,
    record_ids: &[Uuid],
    inputs: &Map<String, Value>,
    member: Uuid,
) -> Result<(Uuid, String, Vec<Uuid>)> {
    if loaded.row.archived {
        return Err(Error::detail(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
            json!({}),
        ));
    }
    if flow.key == "defect_fix" {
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
    if let Some(flow_input) = &flow.input {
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
        if flow.input.as_ref().is_none_or(|i| i.view != view_key) {
            return Err(Error::invalid("输入记录不属于流程输入视图"));
        }
    }
    let definition = serde_json::to_value(flow).unwrap();
    let instance_id: Uuid = sqlx::query_scalar(
        "INSERT INTO flow_instances(tenant_id,project_id,flow_key,flow_name,definition,inputs,started_by,trigger_key,trigger_type)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8) RETURNING id",
    )
    .bind(loaded.row.id)
    .bind(&flow.key)
    .bind(&flow.name)
    .bind(&definition)
    .bind(Value::Object(inputs.clone()))
    .bind(member)
    .bind(trigger_key)
    .bind(trigger_type)
    .fetch_one(&mut **tx)
    .await?;
    for record_id in &record_ids {
        sqlx::query(
            "INSERT INTO instance_records(tenant_id,project_id,instance_id,record_id,record_revision,kind,node_key,round)
             SELECT current_tenant(),$1,$2,r.id,r.revision,'input',NULL,1 FROM records r WHERE r.id=$3 AND r.project_id=$1",
        )
        .bind(loaded.row.id)
        .bind(instance_id)
        .bind(record_id)
        .execute(&mut **tx)
        .await?;
    }
    let start_key = flow
        .start
        .clone()
        .or_else(|| flow.nodes.first().map(|n| n.key.clone()))
        .ok_or_else(|| Error::invalid("流程缺少节点"))?;
    let node = node_of(flow, &start_key).ok_or_else(|| Error::invalid("流程起始节点不存在"))?;
    let (_node_run, task_ids) = start_node(tx, loaded.row.id, instance_id, node, 1).await?;
    sqlx::query(
        "UPDATE flow_instances SET current_node=$1,current_round=1,updated_at=now() WHERE id=$2",
    )
    .bind(&start_key)
    .bind(instance_id)
    .execute(&mut **tx)
    .await?;
    Ok((instance_id, start_key, task_ids))
}

#[utoipa::path(post,path="/projects/{id}/flows/{key}/instances",request_body=StartInput,responses((status=200,body=InstanceMutation),(status=403),(status=404),(status=422)))]
async fn start_instance(
    mut a: Auth,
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
    let Some(flow) = flow_of(&loaded.def, &key) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "流程不存在"));
    };
    let trigger = match &input.trigger_key {
        Some(trigger_key) => loaded
            .def
            .triggers
            .iter()
            .find(|t| t.key == *trigger_key && t.target_flow == key)
            .cloned(),
        None => loaded
            .def
            .triggers
            .iter()
            .find(|t| t.target_flow == key && t.kind == "manual" && t.enabled)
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
    if let Some(flow_input) = &flow.input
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
        let Some(flow_input) = &flow.input else {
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
        Some(&trigger.key),
        "manual",
        &input.record_ids,
        &input.inputs,
        a.member,
    )
    .await?;
    run_agent_tasks(&mut a.tx, project_id, &loaded).await?;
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
    status: String,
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
        "SELECT i.id,i.project_id,i.flow_key,i.flow_name,i.definition,i.inputs,i.status,i.current_node,
           i.current_round,i.started_by,i.trigger_key,i.trigger_type,i.created_at,i.updated_at,i.completed_at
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
        "SELECT t.*,i.flow_key,i.flow_name,i.definition,m.name assignee_name,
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
        status: instance.status,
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
        "SELECT id,project_id,flow_key,flow_name,definition,inputs,status,current_node,current_round,
           started_by,trigger_key,trigger_type,created_at,updated_at,completed_at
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
    run_agent_tasks(&mut a.tx, project_id, &loaded).await?;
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
struct TaskActionInput {
    action: String,
    expected_task_version: i32,
    #[serde(default)]
    expected_record_revision: Option<i32>,
    #[serde(default)]
    record_id: Option<Uuid>,
    #[serde(default)]
    target_node_key: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    assignee_membership_id: Option<Uuid>,
}

#[derive(Serialize, Deserialize, ToSchema)]
struct TaskActionResult {
    request_id: Uuid,
    task_id: Uuid,
    task_version: i32,
    status: String,
    instance_id: Uuid,
    instance_status: String,
    current_node: Option<String>,
    next_task_ids: Vec<Uuid>,
    record_ids: Vec<Uuid>,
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
        "SELECT id,project_id,flow_key,flow_name,definition,inputs,status,current_node,current_round,
           started_by,trigger_key,trigger_type,created_at,updated_at,completed_at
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
) -> Result<bool> {
    let mut predecessors: Vec<&str> = flow
        .edges
        .iter()
        .filter(|edge| edge.to == node_key && edge.kind != "return")
        .map(|edge| edge.from.as_str())
        .collect();
    predecessors.sort_unstable();
    predecessors.dedup();
    if predecessors.is_empty() {
        return Ok(true);
    }
    for predecessor in predecessors {
        let done: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM node_runs WHERE instance_id=$1 AND node_key=$2 AND status='completed')",
        )
        .bind(instance_id)
        .bind(predecessor)
        .fetch_one(&mut **tx)
        .await?;
        if !done {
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
    if target.join && !join_ready(tx, instance.id, flow, target_key).await? {
        return Ok(());
    }
    if node_run_exists(tx, instance.id, target_key, round).await? {
        return Ok(());
    }
    let (_, tasks) = start_node(tx, project_id, instance.id, target, round).await?;
    task_ids.extend(tasks);
    Ok(())
}

fn path_between(flow: &FlowDef, from: &str, to: &str) -> Vec<String> {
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
            if !seen.insert(edge.to.clone()) {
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
    let child_view = child_flow.input.as_ref().map(|input| input.view.as_str());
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
    let trigger_key = format!("subflow:{}", node.key);
    let mut child_ids = Vec::new();
    if matching.is_empty() {
        let (child_id, _, _) = begin_instance(
            tx,
            &loaded.def,
            loaded,
            child_flow,
            Some(&trigger_key),
            "subflow",
            &[],
            &Map::new(),
            actor,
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
                Some(&trigger_key),
                "subflow",
                &[record.record_id],
                &Map::new(),
                actor,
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
            "SELECT id,project_id,flow_key,flow_name,definition,inputs,status,current_node,
               current_round,started_by,trigger_key,trigger_type,created_at,updated_at,completed_at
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

type AgentChunk = (String, String, i32, i32);

async fn acquire_agent_slot(
    tx: &mut Tx,
    agent_id: Uuid,
    max_concurrent: Option<i32>,
) -> Result<bool> {
    let Some(limit) = max_concurrent else {
        return Ok(true);
    };
    // Queued or running model/tool jobs reserve a concurrency slot until they
    // finish; the advisory lock only serialises the in-transaction decision.
    let active: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs
         WHERE kind IN ('agent_model','agent_tool')
           AND status IN ('queued','leased','running')
           AND payload->>'agent_id'=$1",
    )
    .bind(agent_id.to_string())
    .fetch_one(&mut **tx)
    .await?;
    if active >= i64::from(limit) {
        return Ok(false);
    }
    for slot in 0..limit {
        let key = format!("agent-slot:{agent_id}:{slot}");
        let acquired: bool =
            sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))")
                .bind(&key)
                .fetch_one(&mut **tx)
                .await?;
        if acquired {
            return Ok(true);
        }
    }
    Ok(false)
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
    let run_id: Option<Uuid> = if let Some((agent_id, version, model_id)) = agent {
        sqlx::query_scalar(
            "INSERT INTO agent_runs(tenant_id,project_id,agent_id,agent_version,task_id,status,input,output,model_id,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4,'failed',$5,$6,$7,$8) RETURNING id",
        )
        .bind(project_id)
        .bind(agent_id)
        .bind(version)
        .bind(task.id)
        .bind(json!({"node_key":node.key,"instance_id":instance.id}))
        .bind(json!({"error":message,"draft":draft}))
        .bind(model_id)
        .bind(instance.started_by)
        .fetch_optional(&mut **tx)
        .await?
    } else {
        None
    };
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
        .bind(json!({"error":message,"agent_run_id":run_id}))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn execute_agent_task(
    tx: &mut Tx,
    project_id: Uuid,
    loaded: &Loaded,
    task: &TaskRow,
    instance: &mut InstanceRow,
    flow: &FlowDef,
    node: &NodeDef,
) -> Result<()> {
    let Some(agent_id) = agent_id_of(node) else {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            None,
            "节点未配置有效智能体",
            None,
        )
        .await?;
        return Ok(());
    };
    let fixed_version = node
        .executor
        .as_ref()
        .and_then(|executor| executor.agent_version);
    let agent_row: Option<(String, Value, i32, bool)> = if let Some(version) = fixed_version {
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
    let Some((agent_name, draft, agent_version, active)) = agent_row else {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            None,
            "智能体不存在",
            None,
        )
        .await?;
        return Ok(());
    };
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
    let model: Option<(String, String, bool, String, String, String, Value)> = sqlx::query_as(
        "SELECT m.name,m.identifier,(m.active AND p.active),p.kind,p.base_url,p.credential_ref,
           m.capabilities
         FROM models m JOIN providers p ON p.id=m.provider_id WHERE m.id=$1",
    )
    .bind(model_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((
        model_name,
        identifier,
        model_active,
        provider_kind,
        base_url,
        credential_ref,
        capabilities,
    )) = model
    else {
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
    if !acquire_agent_slot(tx, agent_id, def.limits.max_concurrent).await? {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, Some(model_id))),
            "智能体并发额度已满",
            None,
        )
        .await?;
        return Ok(());
    }

    let titles: Vec<String> = sqlx::query_scalar(
        "SELECT r.title FROM instance_records ir JOIN records r ON r.id=ir.record_id
         WHERE ir.instance_id=$1 AND r.deleted_at IS NULL ORDER BY ir.created_at,ir.id",
    )
    .bind(instance.id)
    .fetch_all(&mut **tx)
    .await?;
    let mut knowledge_refs: Vec<Value> = Vec::new();
    let mut knowledge_snippets: Vec<String> = Vec::new();
    if def.tools.iter().any(|tool| tool == "search_knowledge") && !def.knowledge_base_ids.is_empty()
    {
        let chunks: Vec<AgentChunk> = sqlx::query_as(
            "SELECT c.content,d.name,c.document_version,c.position
             FROM chunks c JOIN documents d ON d.id=c.document_id
             JOIN knowledge_bases kb ON kb.id=d.knowledge_base_id
             WHERE kb.id=ANY($1) AND d.status='indexed' AND c.document_version=d.version
               AND (kb.project_id IS NULL OR kb.project_id=$2)
             ORDER BY d.name,c.position LIMIT 200",
        )
        .bind(&def.knowledge_base_ids)
        .bind(project_id)
        .fetch_all(&mut **tx)
        .await?;
        let terms: Vec<String> = format!("{} {}", def.prompt, titles.join(" "))
            .to_lowercase()
            .split_whitespace()
            .filter(|term| term.chars().count() >= 2)
            .map(str::to_owned)
            .collect();
        let mut scored: Vec<(usize, &AgentChunk)> = chunks
            .iter()
            .filter_map(|chunk| {
                let lower = chunk.0.to_lowercase();
                let score = terms
                    .iter()
                    .filter(|term| lower.contains(term.as_str()))
                    .count();
                (score > 0).then_some((score, chunk))
            })
            .collect();
        scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        let selected: Vec<&AgentChunk> = if scored.is_empty() {
            chunks.iter().take(3).collect()
        } else {
            scored.into_iter().take(3).map(|(_, chunk)| chunk).collect()
        };
        for (content, document, version, position) in selected {
            knowledge_snippets.push(content.chars().take(300).collect());
            knowledge_refs.push(json!({
                "document":document,
                "version":version,
                "position":position
            }));
        }
    }
    let mut input_text = format!("输入记录：{}", titles.join("、"));
    if !def.prompt.trim().is_empty() {
        input_text.push_str(&format!("；提示词：{}", def.prompt));
    }
    let mut images = Vec::new();
    let supports_vision = capabilities
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item.as_str() == Some("vision")));
    if supports_vision && provider_kind != "mock" {
        let rows: Vec<(String, Vec<u8>)> = sqlx::query_as(
            "SELECT a.content_type,a.content FROM attachments a
             JOIN instance_records ir ON ir.record_id=a.record_id AND ir.project_id=a.project_id
             WHERE ir.instance_id=$1 AND a.content_type LIKE 'image/%' AND a.size <= 1000000
             ORDER BY a.created_at,a.id LIMIT 2",
        )
        .bind(instance.id)
        .fetch_all(&mut **tx)
        .await?;
        for (media_type, content) in rows {
            images.push(json!({
                "media_type":media_type,
                "data":STANDARD.encode(content)
            }));
        }
    }
    let mut output_text = format!("模拟智能体 {agent_name}（{identifier}）处理：{input_text}");
    if let Some(snippet) = knowledge_snippets.first() {
        output_text.push_str(&format!(
            "；参考知识：{}",
            snippet.chars().take(80).collect::<String>()
        ));
    }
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
            "超出智能体 token 限额",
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
    if provider_kind != "mock" {
        let existing: Option<(Uuid, String, Option<Value>, Option<String>)> = sqlx::query_as(
            "SELECT id,status,result,error FROM jobs
             WHERE kind='agent_model' AND payload->>'agent_task_id'=$1
             ORDER BY created_at DESC,id DESC LIMIT 1",
        )
        .bind(task.id.to_string())
        .fetch_optional(&mut **tx)
        .await?;
        match existing {
            Some((job_id, status, result, _)) if status == "completed" => {
                let text = result
                    .as_ref()
                    .and_then(|value| value.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if text.trim().is_empty() {
                    fail_agent_task(
                        tx,
                        project_id,
                        task,
                        instance,
                        node,
                        Some((agent_id, agent_version, Some(model_id))),
                        &format!("模型调用 {job_id} 缺少输出"),
                        None,
                    )
                    .await?;
                    return Ok(());
                }
                output_text = text.to_owned();
            }
            Some((job_id, status, _, _))
                if matches!(status.as_str(), "queued" | "leased" | "running") =>
            {
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("等待模型调用：{job_id}"),
                    None,
                )
                .await?;
                return Ok(());
            }
            Some((job_id, status, _, error)) => {
                let message = error.unwrap_or_else(|| format!("模型调用状态为 {status}"));
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("模型调用 {job_id} 失败：{message}"),
                    None,
                )
                .await?;
                return Ok(());
            }
            None => {
                let job_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO jobs(tenant_id,project_id,pool_id,kind,payload)
                     VALUES(current_tenant(),$1,NULL,'agent_model',$2) RETURNING id",
                )
                .bind(project_id)
                .bind(json!({
                    "agent_task_id":task.id,
                    "agent_id":agent_id,
                    "agent_version":agent_version,
                    "node_key":node.key,
                    "model_id":model_id,
                    "provider_kind":provider_kind,
                    "base_url":base_url,
                    "credential_ref":credential_ref,
                    "model":identifier,
                    "prompt":def.prompt,
                    "input":input_text,
                    "images":images,
                    "max_tokens":def.limits.max_tokens
                }))
                .fetch_one(&mut **tx)
                .await?;
                sqlx::query(
                    "INSERT INTO job_logs(tenant_id,job_id,message)
                     VALUES(current_tenant(),$1,'模型调用进入队列')",
                )
                .bind(job_id)
                .execute(&mut **tx)
                .await?;
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("等待模型调用：{job_id}"),
                    None,
                )
                .await?;
                return Ok(());
            }
        }
    }
    let input_tokens = (input_text.len() / 4 + 1) as i64;
    let output_tokens = (output_text.len() / 4 + 1) as i64;
    if let Some(max_tokens) = def.limits.max_tokens
        && input_tokens + output_tokens > i64::from(max_tokens)
    {
        fail_agent_task(
            tx,
            project_id,
            task,
            instance,
            node,
            Some((agent_id, agent_version, Some(model_id))),
            "超出智能体 token 限额",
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
    let structured = match def.output_schema.as_ref() {
        Some(schema) if provider_kind == "mock" => {
            match mock_structured_draft(schema, &format!("{agent_name} {input_text}")) {
                Ok(value) => Some(value),
                Err((error, draft)) => {
                    fail_agent_task(
                        tx,
                        project_id,
                        task,
                        instance,
                        node,
                        Some((agent_id, agent_version, Some(model_id))),
                        &format!("结构化输出无效：{error}"),
                        draft,
                    )
                    .await?;
                    return Ok(());
                }
            }
        }
        Some(schema) => {
            let Some(value) = parse_model_json(&output_text) else {
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    "结构化输出无效：模型响应不是合法 JSON",
                    Some(Value::String(output_text.clone())),
                )
                .await?;
                return Ok(());
            };
            if let Err(error) = validate_structured(schema, &value) {
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("结构化输出无效：{error}"),
                    Some(Value::String(output_text.clone())),
                )
                .await?;
                return Ok(());
            }
            Some(value)
        }
        None => None,
    };
    let output_tokens = ((output_text.len()
        + structured
            .as_ref()
            .map(|value| value.to_string().len())
            .unwrap_or(0))
        / 4
        + 1) as i64;
    let price: Option<(f64, f64, String)> = sqlx::query_as(
        "SELECT input_price::float8,output_price::float8,currency FROM model_prices
         WHERE model_id=$1 AND effective_from<=now()
         ORDER BY effective_from DESC,created_at DESC LIMIT 1",
    )
    .bind(model_id)
    .fetch_optional(&mut **tx)
    .await?;
    let (cost, currency) = match price {
        Some((input_price, output_price, currency)) => (
            (input_tokens as f64 / 1000.0) * input_price
                + (output_tokens as f64 / 1000.0) * output_price,
            currency,
        ),
        None => (0.0, "CNY".to_owned()),
    };

    let reads_records = def.tools.iter().any(|tool| tool == "read_record");
    let read_records: Vec<Value> = if reads_records {
        let rows: Vec<(Uuid, String, String, String)> = sqlx::query_as(
            "SELECT r.id,r.title,r.view_key,r.status FROM instance_records ir
             JOIN records r ON r.id=ir.record_id
             WHERE ir.instance_id=$1 AND r.deleted_at IS NULL ORDER BY ir.created_at,ir.id",
        )
        .bind(instance.id)
        .fetch_all(&mut **tx)
        .await?;
        rows.into_iter()
            .map(|(id, title, view_key, status)| {
                json!({"record_id":id,"title":title,"view_key":view_key,"status":status})
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut actions: Vec<String> = Vec::new();
    if reads_records {
        actions.push("read_record".to_owned());
    }
    let mut job_results: Vec<Value> = Vec::new();
    if def.tools.iter().any(|tool| tool == "run_job") {
        let existing: Option<(Uuid, String, Option<Value>, Option<String>)> = sqlx::query_as(
            "SELECT id,status,result,error FROM jobs
             WHERE kind='agent_tool' AND payload->>'agent_task_id'=$1
             ORDER BY created_at DESC,id DESC LIMIT 1",
        )
        .bind(task.id.to_string())
        .fetch_optional(&mut **tx)
        .await?;
        match existing {
            Some((job_id, status, result, _)) if status == "completed" => {
                actions.push(format!("run_job:{job_id}"));
                job_results.push(json!({"job_id":job_id,"result":result}));
            }
            Some((job_id, status, _, _))
                if matches!(status.as_str(), "queued" | "leased" | "running") =>
            {
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("等待执行任务：{job_id}"),
                    None,
                )
                .await?;
                return Ok(());
            }
            Some((job_id, status, _, error)) => {
                let message = error.unwrap_or_else(|| format!("执行任务状态为 {status}"));
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("执行任务 {job_id} 失败：{message}"),
                    None,
                )
                .await?;
                return Ok(());
            }
            None => {
                let Some(pool_id) = def.resource_pool_id else {
                    fail_agent_task(
                        tx,
                        project_id,
                        task,
                        instance,
                        node,
                        Some((agent_id, agent_version, Some(model_id))),
                        "智能体未配置执行资源池",
                        None,
                    )
                    .await?;
                    return Ok(());
                };
                let active: Option<bool> =
                    sqlx::query_scalar("SELECT active FROM resource_pools WHERE id=$1")
                        .bind(pool_id)
                        .fetch_optional(&mut **tx)
                        .await?;
                if active != Some(true) {
                    fail_agent_task(
                        tx,
                        project_id,
                        task,
                        instance,
                        node,
                        Some((agent_id, agent_version, Some(model_id))),
                        "执行资源池不存在或已停用",
                        None,
                    )
                    .await?;
                    return Ok(());
                }
                let mut job_payload = def
                    .job_payload
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                job_payload.insert("agent_task_id".into(), json!(task.id));
                job_payload.insert("agent_id".into(), json!(agent_id));
                job_payload.insert("agent_version".into(), json!(agent_version));
                job_payload.insert("node_key".into(), json!(node.key));
                job_payload.insert("prompt".into(), json!(def.prompt));
                job_payload.insert("records".into(), json!(titles));
                let job_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO jobs(tenant_id,project_id,pool_id,kind,payload)
                     VALUES(current_tenant(),$1,$2,'agent_tool',$3) RETURNING id",
                )
                .bind(project_id)
                .bind(pool_id)
                .bind(Value::Object(job_payload))
                .fetch_one(&mut **tx)
                .await?;
                sqlx::query(
                    "INSERT INTO job_logs(tenant_id,job_id,message)
                     VALUES(current_tenant(),$1,'智能体工具任务进入执行队列')",
                )
                .bind(job_id)
                .execute(&mut **tx)
                .await?;
                actions.push(format!("run_job_queued:{job_id}"));
                fail_agent_task(
                    tx,
                    project_id,
                    task,
                    instance,
                    node,
                    Some((agent_id, agent_version, Some(model_id))),
                    &format!("等待执行任务：{job_id}"),
                    None,
                )
                .await?;
                return Ok(());
            }
        }
    }
    let mut created_records: Vec<Uuid> = Vec::new();
    if def.tools.iter().any(|tool| tool == "create_record") {
        let mut seen = HashSet::new();
        for grant in &node.views {
            if !grant.actions.iter().any(|action| action == "create")
                || !seen.insert(grant.view.clone())
            {
                continue;
            }
            let Some(view) = view_for(&loaded.def, &grant.view) else {
                continue;
            };
            let title_source = titles
                .first()
                .cloned()
                .unwrap_or_else(|| agent_name.clone());
            let title = format!("{}清单", title_source.chars().take(150).collect::<String>());
            let mut data = Map::new();
            for field in view.fields.iter().filter(|field| !field.system) {
                if let Some(default) = &field.default {
                    data.insert(field.key.clone(), default.clone());
                }
            }
            let record_id: Uuid = sqlx::query_scalar(
                "INSERT INTO records(tenant_id,project_id,view_key,title,body,data,status,revision,created_by,updated_by)
                 VALUES(current_tenant(),$1,$2,$3,$4,$5,'draft',1,$6,$6) RETURNING id",
            )
            .bind(project_id)
            .bind(&view.key)
            .bind(&title)
            .bind(&output_text)
            .bind(Value::Object(data))
            .bind(instance.started_by)
            .fetch_one(&mut **tx)
            .await?;
            sqlx::query(
                "INSERT INTO record_revisions(tenant_id,project_id,record_id,revision,view_key,title,body,data,parent_id,status,created_by)
                 SELECT tenant_id,project_id,id,revision,view_key,title,body,data,parent_id,status,created_by FROM records WHERE id=$1",
            )
            .bind(record_id)
            .execute(&mut **tx)
            .await?;
            sqlx::query(
                "INSERT INTO instance_records(tenant_id,project_id,instance_id,record_id,record_revision,kind,node_key,round)
                 VALUES(current_tenant(),$1,$2,$3,1,'output',$4,$5)
                 ON CONFLICT DO NOTHING",
            )
            .bind(project_id)
            .bind(instance.id)
            .bind(record_id)
            .bind(&task.node_key)
            .bind(instance.current_round)
            .execute(&mut **tx)
            .await?;
            created_records.push(record_id);
            actions.push(format!("create_record:{}", view.key));
        }
    }
    let mut updated_records: Vec<Uuid> = Vec::new();
    if def.tools.iter().any(|tool| tool == "update_record") {
        let output_excerpt: String = output_text.chars().take(1000).collect();
        let records = instance_records(tx, project_id, instance.id).await?;
        let mut seen = HashSet::new();
        for grant in &node.views {
            if !grant.actions.iter().any(|action| action == "update")
                || !seen.insert(grant.view.clone())
                || view_for(&loaded.def, &grant.view).is_none()
            {
                continue;
            }
            for record in records
                .iter()
                .filter(|record| record.view_key == grant.view)
            {
                if grant.scope == "own" && record.created_by != instance.started_by {
                    continue;
                }
                let revision: Option<i32> = sqlx::query_scalar(
                    "UPDATE records SET body=CASE WHEN body='' THEN $1 ELSE body || E'\\n\\n' || $1 END,
                       revision=revision+1,updated_by=$2,updated_at=now()
                     WHERE id=$3 AND project_id=$4 AND deleted_at IS NULL RETURNING revision",
                )
                .bind(&output_excerpt)
                .bind(instance.started_by)
                .bind(record.record_id)
                .bind(project_id)
                .fetch_optional(&mut **tx)
                .await?;
                let Some(revision) = revision else {
                    continue;
                };
                sqlx::query(
                    "INSERT INTO record_revisions(tenant_id,project_id,record_id,revision,view_key,title,body,data,parent_id,status,created_by)
                     SELECT tenant_id,project_id,id,revision,view_key,title,body,data,parent_id,status,created_by FROM records WHERE id=$1",
                )
                .bind(record.record_id)
                .execute(&mut **tx)
                .await?;
                sqlx::query(
                    "UPDATE instance_records SET record_revision=$1
                     WHERE project_id=$2 AND instance_id=$3 AND record_id=$4",
                )
                .bind(revision)
                .bind(project_id)
                .bind(instance.id)
                .bind(record.record_id)
                .execute(&mut **tx)
                .await?;
                updated_records.push(record.record_id);
                actions.push(format!("update_record:{}", grant.view));
            }
        }
    }
    if def.tools.iter().any(|tool| tool == "start_flow") {
        let source_record = {
            let records = instance_records(tx, project_id, instance.id).await?;
            created_records
                .last()
                .copied()
                .or_else(|| records.first().map(|record| record.record_id))
        };
        let triggers = loaded.def.triggers.clone();
        for trigger in triggers {
            if trigger.kind != "agent"
                || !trigger.enabled
                || !trigger
                    .agents
                    .iter()
                    .any(|agent| agent == &agent_id.to_string())
                || trigger.target_flow == instance.flow_key
            {
                continue;
            }
            let Some(target_flow) = flow_of(&loaded.def, &trigger.target_flow).cloned() else {
                continue;
            };
            let record_ids =
                trigger_record_ids(&trigger, source_record.unwrap_or(Uuid::nil()), &target_flow);
            if target_flow
                .input
                .as_ref()
                .is_some_and(|input| input.required)
                && record_ids.is_empty()
            {
                continue;
            }
            let inputs = trigger
                .inputs
                .as_ref()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if begin_instance(
                tx,
                &loaded.def,
                loaded,
                &target_flow,
                Some(&trigger.key),
                "agent",
                &record_ids,
                &inputs,
                instance.started_by,
            )
            .await
            .is_ok()
            {
                actions.push(format!("start_flow:{}", trigger.target_flow));
            }
        }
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
        ""
    };
    let mut affected_records = Vec::new();
    if !completion_action.is_empty() {
        let records = instance_records(tx, project_id, instance.id).await?;
        for record in &records {
            let allowed = node.views.iter().any(|grant| {
                grant.view == record.view_key
                    && grant
                        .actions
                        .iter()
                        .any(|action| action == completion_action)
                    && match grant.scope.as_str() {
                        "own" => record.created_by == instance.started_by,
                        _ => true,
                    }
            });
            if allowed {
                let status = if completion_action == "approve" {
                    "approved"
                } else {
                    "submitted"
                };
                set_record_status(
                    tx,
                    project_id,
                    instance.id,
                    record.record_id,
                    status,
                    instance.started_by,
                )
                .await?;
                affected_records.push(record.record_id);
            }
        }
    }
    let run_id: Uuid = sqlx::query_scalar(
        "INSERT INTO agent_runs(tenant_id,project_id,agent_id,agent_version,task_id,status,input,output,model_id,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,'completed',$5,$6,$7,$8) RETURNING id",
    )
    .bind(project_id)
    .bind(agent_id)
    .bind(agent_version)
    .bind(task.id)
    .bind(json!({"prompt":def.prompt,"records":titles,"node_key":node.key}))
    .bind(json!({
        "text":output_text,
        "model":model_name,
        "agent":agent_name,
        "knowledge":knowledge_refs,
        "structured":structured,
        "actions":actions,
        "read_records":read_records,
        "job_results":job_results,
        "created_records":created_records,
        "updated_records":updated_records,
        "affected_records":affected_records
    }))
    .bind(model_id)
    .bind(instance.started_by)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO usage_entries(tenant_id,project_id,agent_run_id,model_id,input_tokens,output_tokens,cost,currency,receipt_key)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6::numeric,$7,$8)
         ON CONFLICT DO NOTHING",
    )
    .bind(project_id)
    .bind(run_id)
    .bind(model_id)
    .bind(input_tokens as i32)
    .bind(output_tokens as i32)
    .bind(format!("{cost:.6}"))
    .bind(&currency)
    .bind(format!("task:{}:{}", task.id, task.version))
    .execute(&mut **tx)
    .await?;
    let updated: Option<i32> = sqlx::query_scalar(
        "UPDATE tasks SET status='completed',version=version+1,updated_at=now(),
           completed_at=now(),completed_by=$1,action=$2
         WHERE id=$3 AND version=$4 AND status='pending' RETURNING version",
    )
    .bind(instance.started_by)
    .bind(if completion_action.is_empty() {
        "agent_complete"
    } else {
        completion_action
    })
    .bind(task.id)
    .bind(task.version)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(_version) = updated else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "智能体任务状态已变化",
        ));
    };
    let action_name = if completion_action.is_empty() {
        "agent_complete".to_owned()
    } else {
        format!("agent_{completion_action}")
    };
    sqlx::query(
        "INSERT INTO task_actions(tenant_id,project_id,instance_id,task_id,actor_membership_id,action,response)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)",
    )
    .bind(project_id)
    .bind(instance.id)
    .bind(task.id)
    .bind(instance.started_by)
    .bind(&action_name)
    .bind(json!({"agent_run_id":run_id,"records":created_records,"affected_records":affected_records}))
    .execute(&mut **tx)
    .await?;
    let _ = advance_node(
        tx,
        project_id,
        loaded,
        instance,
        flow,
        task.node_run_id,
        node,
        instance.started_by,
    )
    .await?;
    if instance.status == "completed" {
        notify_instance_completed(tx, project_id, instance.id).await?;
    }
    Ok(())
}

pub(super) async fn run_agent_tasks(tx: &mut Tx, project_id: Uuid, loaded: &Loaded) -> Result<()> {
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
                "SELECT id,project_id,flow_key,flow_name,definition,inputs,status,current_node,
                   current_round,started_by,trigger_key,trigger_type,created_at,updated_at,completed_at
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
            execute_agent_task(tx, project_id, loaded, &task, &mut instance, &flow, &node).await?;
            processed = true;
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
    let mut task_ids = Vec::new();
    let outgoing: Vec<&EdgeDef> = flow
        .edges
        .iter()
        .filter(|edge| edge.from == node.key && edge.kind != "return")
        .collect();
    if outgoing.iter().any(|edge| edge.kind == "parallel") {
        for edge in outgoing.iter().filter(|edge| edge.kind == "parallel") {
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
    } else if let Some(edge) = flow_next_with_context(tx, &loaded.def, instance, flow, node).await?
    {
        if edge.kind == "wait" {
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
    }
    refresh_instance_state(tx, instance).await?;
    if instance.status == "completed" {
        notify_instance_completed(tx, project_id, instance.id).await?;
    }
    Ok(task_ids)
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

#[utoipa::path(post,path="/projects/{id}/tasks/{task}/actions",request_body=TaskActionInput,responses((status=200,body=TaskActionResult),(status=403),(status=409),(status=422)))]
async fn task_action(
    mut a: Auth,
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
            if !can_operate(&task, &node, &role, a.member, a.admin) {
                if task.mode == "claim" && task.assignee_membership_id.is_none() {
                    return Err(Error::new(StatusCode::CONFLICT, "conflict", "请先认领任务"));
                }
                return a.deny("tasks.action", &task_id.to_string()).await;
            }
            let records = instance_records(&mut a.tx, project_id, instance.id).await?;
            let mut targets: Vec<InstanceRecordRow> = Vec::new();
            if let Some(record_id) = input.record_id {
                let Some(record) = records.iter().find(|r| r.record_id == record_id) else {
                    return Err(Error::invalid("记录不在此流程实例中"));
                };
                if !record_target_allowed(&node, &loaded.def, &role, record, action, a.member) {
                    return a.deny("tasks.action", &record_id.to_string()).await;
                }
                targets.push(record.clone());
            } else {
                for record in &records {
                    if record_target_allowed(&node, &loaded.def, &role, record, action, a.member) {
                        targets.push(record.clone());
                    }
                }
            }
            if targets.is_empty() {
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
                    let blockers =
                        release_approval_blockers(&mut a.tx, &loaded, project_id, record.record_id)
                            .await?;
                    if !blockers.is_empty() {
                        return Err(Error::detail(
                            StatusCode::CONFLICT,
                            "conflict",
                            "验证与发布放行条件未满足",
                            json!({"record_id":record.record_id,"blockers":blockers}),
                        ));
                    }
                    let blockers =
                        change_approval_blockers(&mut a.tx, &loaded, project_id, record.record_id)
                            .await?;
                    if !blockers.is_empty() {
                        return Err(Error::detail(
                            StatusCode::CONFLICT,
                            "conflict",
                            "变更审批条件未满足",
                            json!({"record_id":record.record_id,"blockers":blockers}),
                        ));
                    }
                    let blockers = requirement_approval_blockers(
                        &mut a.tx,
                        &loaded,
                        project_id,
                        record.record_id,
                    )
                    .await?;
                    if !blockers.is_empty() {
                        return Err(Error::detail(
                            StatusCode::CONFLICT,
                            "conflict",
                            "需求审批条件未满足",
                            json!({"record_id":record.record_id,"blockers":blockers}),
                        ));
                    }
                    let blockers = acceptance_approval_blockers(
                        &mut a.tx,
                        &loaded,
                        project_id,
                        record.record_id,
                    )
                    .await?;
                    if !blockers.is_empty() {
                        return Err(Error::detail(
                            StatusCode::CONFLICT,
                            "conflict",
                            "验收审批条件未满足",
                            json!({"record_id":record.record_id,"blockers":blockers}),
                        ));
                    }
                    let blockers = stage_approval_blockers(
                        &mut a.tx,
                        &loaded,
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
                    sign_acceptance_record(&mut a.tx, &loaded, project_id, record.record_id)
                        .await?;
                    trigger_payment_nodes(
                        &mut a.tx,
                        &loaded,
                        project_id,
                        record.record_id,
                        a.member,
                    )
                    .await?;
                }
            }
            if action == "return" {
                let target_key = input
                    .target_node_key
                    .clone()
                    .ok_or_else(|| Error::invalid("退回需要选择目标节点"))?;
                if node_of(&flow, &target_key).is_none() {
                    return Err(Error::invalid("退回目标节点不存在"));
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
                    &mut a.tx,
                    project_id,
                    instance.id,
                    record.record_id,
                    new_status,
                    a.member,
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
            .bind(a.member)
            .bind(action)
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
            response.status = "completed".into();
            if action == "return" {
                let target_key = input.target_node_key.clone().unwrap();
                sqlx::query(
                    "UPDATE tasks SET status='cancelled',version=version+1,updated_at=now()
                     WHERE node_run_id=$1 AND id<>$2 AND status IN ('pending','claimed')",
                )
                .bind(task.node_run_id)
                .bind(task_id)
                .execute(&mut *a.tx)
                .await?;
                sqlx::query(
                    "UPDATE node_runs SET status='returned',completed_at=now() WHERE id=$1 AND status='active'",
                )
                .bind(task.node_run_id)
                .execute(&mut *a.tx)
                .await?;
                let path = path_between(&flow, &target_key, &node.key);
                sqlx::query(
                    "UPDATE node_runs SET status='superseded'
                     WHERE instance_id=$1 AND node_key=ANY($2) AND status='completed'",
                )
                .bind(instance.id)
                .bind(&path)
                .execute(&mut *a.tx)
                .await?;
                let next_round = instance.current_round + 1;
                let target_node = node_of(&flow, &target_key).unwrap();
                let (_, next_ids) =
                    start_node(&mut a.tx, project_id, instance.id, target_node, next_round).await?;
                let active: Option<String> = sqlx::query_scalar(
                    "SELECT node_key FROM node_runs WHERE instance_id=$1 AND status='active'
                     ORDER BY created_at,id LIMIT 1",
                )
                .bind(instance.id)
                .fetch_optional(&mut *a.tx)
                .await?;
                let current = active.unwrap_or_else(|| target_key.clone());
                sqlx::query(
                    "UPDATE flow_instances SET current_node=$1,current_round=$2,updated_at=now() WHERE id=$3",
                )
                .bind(&current)
                .bind(next_round)
                .bind(instance.id)
                .execute(&mut *a.tx)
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
                    .fetch_one(&mut *a.tx)
                    .await?;
                    remaining == 0
                } else {
                    true
                };
                if should_advance {
                    let next_ids = advance_node(
                        &mut a.tx,
                        project_id,
                        &loaded,
                        &mut instance,
                        &flow,
                        task.node_run_id,
                        &node,
                        a.member,
                    )
                    .await?;
                    response.next_task_ids = next_ids;
                }
                response.current_node = instance.current_node.clone();
                response.instance_status = instance.status.clone();
            }
            run_agent_tasks(&mut a.tx, project_id, &loaded).await?;
            reload_instance(&mut a.tx, &mut instance).await?;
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
            a.finish_id("tasks.action", format!("{project_id}/{task_id} {action}"))
                .await?;
            Ok(Json(response))
        }
        "takeover" => {
            if task.status != "failed" {
                return Err(Error::invalid("只有失败任务可以人工接管"));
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
            let version: Option<i32> = sqlx::query_scalar(
                "UPDATE tasks SET status='claimed',assignee_membership_id=$1,version=version+1,updated_at=now()
                 WHERE id=$2 AND version=$3 AND status='failed' RETURNING version",
            )
            .bind(a.member)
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
            let requeued: Option<Uuid> = sqlx::query_scalar(
                "UPDATE jobs SET status='queued',attempts=0,error=NULL,lease_token=NULL,
                   lease_expires_at=NULL,started_at=NULL,completed_at=NULL,updated_at=now()
                 WHERE id=(
                   SELECT id FROM jobs
                   WHERE kind='agent_model' AND payload->>'agent_task_id'=$1 AND status='failed'
                   ORDER BY created_at DESC,id DESC LIMIT 1
                 ) AND status='failed' RETURNING id",
            )
            .bind(task_id.to_string())
            .fetch_optional(&mut *a.tx)
            .await?;
            if let Some(job_id) = requeued {
                sqlx::query(
                    "INSERT INTO job_logs(tenant_id,job_id,message)
                     VALUES(current_tenant(),$1,'任务重试：模型调用重新入队')",
                )
                .bind(job_id)
                .execute(&mut *a.tx)
                .await?;
            }
            run_agent_tasks(&mut a.tx, project_id, &loaded).await?;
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
    let Some(flow) = flow_of(&loaded.def, &key) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "流程不存在"));
    };
    let def = TemplateDef {
        views: loaded.def.views.clone(),
        flows: vec![flow.clone()],
        triggers: loaded.def.triggers.clone(),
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
    let inbox = inbox_data(&mut a.tx, a.member, a.admin, &filters).await?;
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
        }
    }

    fn test_view() -> ViewDef {
        ViewDef {
            key: "activity".into(),
            name: "活动".into(),
            description: String::new(),
            display: "list".into(),
            permissions: Default::default(),
            delete_scope: Default::default(),
            columns: vec![],
            default_columns: vec![],
            fields: vec![
                field("prepare_materials", "boolean", Some(Value::Bool(false))),
                field("budget", "number", None),
                field("note", "text", None),
                field("tags", "multiselect", None),
            ],
            extensions: Vec::new(),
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
    }

    #[test]
    fn event_input_mapping_collects_record_ids() {
        let flow = FlowDef {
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
        };
        let record = Uuid::new_v4();
        let trigger = TriggerDef {
            key: "t".into(),
            name: String::new(),
            kind: "event".into(),
            target_flow: "f".into(),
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
        assert_eq!(trigger_record_ids(&trigger, record, &flow), vec![record]);
        let mut no_inputs = trigger.clone();
        no_inputs.inputs = None;
        assert_eq!(trigger_record_ids(&no_inputs, record, &flow), vec![record]);
        let mut no_flow_input = flow.clone();
        no_flow_input.input = None;
        assert!(trigger_record_ids(&no_inputs, record, &no_flow_input).is_empty());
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
            process_record_event(&runtime, tenant, member, false, event.clone())
                .await
                .is_ok()
        );
        assert!(
            process_record_event(&runtime, tenant, member, false, event)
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
}
