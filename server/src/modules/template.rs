use super::*;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

pub const ROLES: [&str; 4] = ["owner", "editor", "viewer", "guest"];
pub const ACTIONS: [&str; 6] = ["view", "create", "update", "submit", "return", "approve"];
pub const FIELD_TYPES: [&str; 10] = [
    "text",
    "html",
    "number",
    "date",
    "boolean",
    "select",
    "multiselect",
    "member",
    "record",
    "list",
];
/// HTML custom fields store a single UTF-8 document and are always rendered in
/// an isolated preview. Static preview is the default; interactive preview
/// must be opted in by the template designer.
pub const HTML_PREVIEW_MODES: [&str; 2] = ["static", "interactive"];
/// Largest HTML source accepted for a single field, in UTF-8 bytes.
pub const MAX_HTML_BYTES: usize = 1024 * 1024;
pub const DISPLAYS: [&str; 3] = ["list", "grid", "tree"];

/// Every view must contain these system fields. Presence is enforced separately
/// from whether a field is required from the user.
pub const SYSTEM_FIELDS: [(&str, &str, &str); 17] = [
    ("title", "标题", "text"),
    ("body", "正文", "text"),
    ("status", "状态", "text"),
    ("links", "关联记录列表", "list"),
    ("attachments", "附件列表", "list"),
    ("comments", "评论列表", "list"),
    ("current_flow", "当前流程", "text"),
    ("current_node", "当前流程节点", "text"),
    ("assignee", "处理人", "member"),
    ("created_by", "创建人", "member"),
    ("created_at", "创建时间", "date"),
    ("updated_by", "最后编辑人", "member"),
    ("updated_at", "最后编辑时间", "date"),
    ("version", "记录版本", "number"),
    ("parent", "父级记录", "record"),
    ("project", "所属项目", "text"),
    ("tenant", "所属租户", "text"),
];

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct FieldDef {
    pub key: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    #[schema(default = false)]
    pub system: bool,
    #[serde(default)]
    #[schema(default = false)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, rename = "ref_view", skip_serializing_if = "Option::is_none")]
    pub ref_view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub validation: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub html_preview: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct ObjectLayout {
    pub name: String,
    pub display: String,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub create_form: Vec<String>,
    #[serde(default)]
    pub edit_form: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct ApprovalRule {
    pub field: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub one_of: Vec<Value>,
}

/// The legacy view key remains the durable object identifier. Layouts may
/// change independently without changing record keys, ACLs or flow bindings.
#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct ViewDef {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layouts: Vec<ObjectLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_rules: Option<Vec<ApprovalRule>>,
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_display")]
    #[schema(default = "list")]
    pub display: String,
    #[serde(default)]
    pub permissions: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub delete_scope: BTreeMap<String, String>,
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub default_columns: Vec<String>,
    /// Ordered custom fields shown in the create/edit form. Empty means all
    /// custom fields (legacy templates keep working unchanged).
    #[serde(default)]
    pub form: Vec<String>,
    #[serde(default)]
    pub fields: Vec<FieldDef>,
}

fn default_display() -> String {
    "list".into()
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
pub struct TemplateDef {
    #[serde(default)]
    pub views: Vec<ViewDef>,
    #[serde(default)]
    pub flows: Vec<super::workflow::FlowDef>,
    #[serde(default)]
    pub triggers: Vec<super::workflow::TriggerDef>,
    /// 模板声明的智能体职责；只写职责与要求，不绑定具体智能体、版本或仓库。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_roles: Vec<AgentRoleDef>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct AgentRoleDef {
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub struct ValidationError {
    pub path: String,
    pub message: String,
}

pub(super) fn key_ok(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 40
        && value.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

pub fn type_ok(field: &FieldDef, value: &Value) -> bool {
    match field.kind.as_str() {
        "text" | "date" | "html" => value.is_string(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "select" => value
            .as_str()
            .is_some_and(|v| field.options.iter().any(|o| o == v)),
        "multiselect" => value.as_array().is_some_and(|items| {
            items.iter().all(|v| {
                v.as_str()
                    .is_some_and(|s| field.options.iter().any(|o| o == s))
            })
        }),
        "member" | "record" => value.is_string() || value.is_null(),
        _ => true,
    }
}

/// The effective UTF-8 byte limit for an HTML field. Invalid values are
/// rejected by `validate_template`; clamping keeps runtime writes safe even if
/// a definition bypassed template validation.
pub fn html_max_bytes(field: &FieldDef) -> usize {
    field
        .validation
        .as_ref()
        .and_then(|validation| validation.get("max_bytes"))
        .and_then(Value::as_u64)
        .map(|value| value.min(MAX_HTML_BYTES as u64) as usize)
        .unwrap_or(MAX_HTML_BYTES)
}

/// Validates a value that is about to be written to a custom field. HTML
/// values must be non-blank strings within the configured byte limit. The
/// caller decides how to surface the returned Chinese reason.
pub fn field_value_error(field: &FieldDef, value: &Value) -> Option<String> {
    if field.kind == "html" {
        let Some(text) = value.as_str() else {
            return Some(format!("字段「{}」的值必须是 HTML 文本", field.name));
        };
        if text.trim().is_empty() {
            return Some(format!("字段「{}」的 HTML 内容不能为空白", field.name));
        }
        let max = html_max_bytes(field);
        if text.len() > max {
            return Some(format!(
                "字段「{}」的 HTML 内容超过 {max} 字节上限",
                field.name
            ));
        }
        return None;
    }
    (!type_ok(field, value)).then(|| format!("字段「{}」的值与字段类型或选项不一致", field.name))
}

pub fn system_fields() -> Vec<FieldDef> {
    SYSTEM_FIELDS
        .iter()
        .map(|(key, name, kind)| FieldDef {
            key: (*key).into(),
            name: (*name).into(),
            kind: (*kind).into(),
            system: true,
            required: *key == "title",
            default: None,
            options: vec![],
            ref_view: None,
            validation: None,
            html_preview: None,
        })
        .collect()
}

pub fn default_permissions() -> BTreeMap<String, Vec<String>> {
    BTreeMap::from([
        (
            "owner".into(),
            ACTIONS.iter().map(|a| (*a).to_string()).collect(),
        ),
        (
            "editor".into(),
            vec![
                "view".into(),
                "create".into(),
                "update".into(),
                "submit".into(),
                "return".into(),
            ],
        ),
        ("viewer".into(), vec!["view".into()]),
        ("guest".into(), vec!["view".into()]),
    ])
}

pub fn default_delete_scope() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("owner".into(), "all".into()),
        ("editor".into(), "own".into()),
        ("viewer".into(), "none".into()),
        ("guest".into(), "none".into()),
    ])
}

pub fn default_view() -> ViewDef {
    ViewDef {
        layouts: vec![],
        approval_rules: Some(vec![]),
        key: "general".into(),
        name: "默认视图".into(),
        description: String::new(),
        display: "list".into(),
        permissions: default_permissions(),
        delete_scope: default_delete_scope(),
        columns: vec!["title".into(), "status".into(), "updated_at".into()],
        default_columns: vec!["title".into(), "status".into()],
        form: Vec::new(),
        fields: system_fields(),
    }
}

/// A new template starts with one editable main graph. The placeholder node is
/// valid so the template can be saved and bound immediately; designers replace
/// it with their real graph.
pub fn default_flow(view_key: &str) -> super::workflow::FlowDef {
    use super::workflow::{Executor, FlowDef, NodeDef, NodeViewGrant};
    FlowDef {
        reusable: false,
        key: "main".into(),
        name: "主流程".into(),
        description: String::new(),
        start: Some("handle_task".into()),
        input: None,
        nodes: vec![NodeDef {
            evidence: None,
            key: "handle_task".into(),
            name: "办理任务".into(),
            description: String::new(),
            x: 160.0,
            y: 120.0,
            views: vec![NodeViewGrant {
                view: view_key.into(),
                actions: vec!["view".into(), "submit".into(), "approve".into()],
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
    }
}

pub fn validate_template(def: &TemplateDef) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    let mut push = |path: String, message: String| {
        errors.push(ValidationError { path, message });
    };
    if def.views.is_empty() {
        push("views".into(), "模板至少需要一个视图".into());
    }
    let mut view_keys = HashSet::new();
    for (vi, view) in def.views.iter().enumerate() {
        let base = format!("views[{vi}]");
        if !key_ok(&view.key) {
            push(
                format!("{base}.key"),
                "视图标识需以小写字母开头，仅含小写字母、数字和下划线".into(),
            );
        }
        if !view_keys.insert(view.key.clone()) {
            push(format!("{base}.key"), "视图标识重复".into());
        }
        if view.name.trim().is_empty() || view.name.chars().count() > 40 {
            push(format!("{base}.name"), "视图名称应为 1 到 40 个字符".into());
        }
        if !DISPLAYS.contains(&view.display.as_str()) {
            push(
                format!("{base}.display"),
                "默认展示方式只能是列表、网格或树形".into(),
            );
        }
        for (role, actions) in &view.permissions {
            if !ROLES.contains(&role.as_str()) {
                push(format!("{base}.permissions"), format!("未知角色 {role}"));
            }
            for action in actions {
                if !ACTIONS.contains(&action.as_str()) {
                    push(
                        format!("{base}.permissions.{role}"),
                        format!("未知操作 {action}"),
                    );
                }
            }
        }
        for (role, scope) in &view.delete_scope {
            if !ROLES.contains(&role.as_str()) {
                push(format!("{base}.delete_scope"), format!("未知角色 {role}"));
            }
            if !["all", "own", "none"].contains(&scope.as_str()) {
                push(
                    format!("{base}.delete_scope.{role}"),
                    "删除范围只能是全部、本人或禁止".into(),
                );
            }
        }
        let mut field_keys = HashSet::new();
        for (fi, field) in view.fields.iter().enumerate() {
            let fb = format!("{base}.fields[{fi}]");
            if !key_ok(&field.key) {
                push(
                    format!("{fb}.key"),
                    "字段标识需以小写字母开头，仅含小写字母、数字和下划线".into(),
                );
            }
            if !field_keys.insert(field.key.clone()) {
                push(format!("{fb}.key"), "字段标识重复".into());
            }
            if field.name.trim().is_empty() || field.name.chars().count() > 40 {
                push(format!("{fb}.name"), "字段名称应为 1 到 40 个字符".into());
            }
            if !FIELD_TYPES.contains(&field.kind.as_str()) {
                push(format!("{fb}.type"), format!("未知字段类型 {}", field.kind));
            }
            let is_html = field.kind == "html";
            if !is_html && field.html_preview.is_some() {
                push(
                    format!("{fb}.html_preview"),
                    "只有 HTML 字段可以配置预览方式".into(),
                );
            }
            if is_html {
                if let Some(mode) = field.html_preview.as_deref()
                    && !HTML_PREVIEW_MODES.contains(&mode)
                {
                    push(
                        format!("{fb}.html_preview"),
                        "HTML 预览方式只能是静态预览或交互预览".into(),
                    );
                }
                if !field.options.is_empty() {
                    push(format!("{fb}.options"), "HTML 字段不支持选项配置".into());
                }
                if field.ref_view.is_some() {
                    push(format!("{fb}.ref_view"), "HTML 字段不支持引用配置".into());
                }
                if let Some(validation) = &field.validation {
                    match validation.as_object() {
                        Some(map) => {
                            for key in map.keys() {
                                if key != "max_bytes" {
                                    push(
                                        format!("{fb}.validation.{key}"),
                                        format!("HTML 字段不支持校验项 {key}"),
                                    );
                                }
                            }
                            if let Some(max) = map.get("max_bytes")
                                && !max.as_u64().is_some_and(|value| {
                                    value > 0 && value <= MAX_HTML_BYTES as u64
                                })
                            {
                                push(
                                    format!("{fb}.validation.max_bytes"),
                                    format!(
                                        "HTML 字段的字节上限必须是 1 到 {MAX_HTML_BYTES} 的整数"
                                    ),
                                );
                            }
                        }
                        None => push(
                            format!("{fb}.validation"),
                            "HTML 字段的校验配置必须是对象".into(),
                        ),
                    }
                }
            }
            if matches!(field.kind.as_str(), "select" | "multiselect") {
                if field.options.is_empty() {
                    push(format!("{fb}.options"), "单选和多选字段需要配置选项".into());
                }
                let unique: HashSet<&String> = field.options.iter().collect();
                if unique.len() != field.options.len() {
                    push(format!("{fb}.options"), "选项不能重复".into());
                }
            }
            if field.kind == "record"
                && !(field.system && field.key == "parent")
                && !field
                    .ref_view
                    .as_deref()
                    .is_some_and(|r| def.views.iter().any(|v| v.key == r))
            {
                push(
                    format!("{fb}.ref_view"),
                    "记录引用字段需要指定有效视图".into(),
                );
            }
            if let Some(default) = &field.default
                && !type_ok(field, default)
            {
                push(
                    format!("{fb}.default"),
                    "默认值与字段类型或选项不一致".into(),
                );
            } else if let Some(default) = &field.default
                && let Some(message) = field_value_error(field, default)
            {
                push(format!("{fb}.default"), message);
            }
        }
        let system_set: HashSet<&str> = SYSTEM_FIELDS.iter().map(|s| s.0).collect();
        for (skey, _, skind) in SYSTEM_FIELDS {
            match view.fields.iter().find(|f| f.key == skey) {
                None => push(format!("{base}.fields"), format!("缺少系统字段 {skey}")),
                Some(field) => {
                    if !field.system {
                        push(
                            format!("{base}.fields.{skey}"),
                            "系统字段不能移除或转为自定义字段".into(),
                        );
                    }
                    if field.kind != skind {
                        push(
                            format!("{base}.fields.{skey}.type"),
                            format!("系统字段 {skey} 的类型必须为 {skind}"),
                        );
                    }
                }
            }
        }
        for field in &view.fields {
            if field.system && !system_set.contains(field.key.as_str()) {
                push(
                    format!("{base}.fields.{}", field.key),
                    "未知系统字段，请使用自定义字段".into(),
                );
            }
        }
        let mut names = HashSet::new();
        for layout in &view.layouts {
            if layout.name.trim().is_empty()
                || layout.name.chars().count() > 40
                || !names.insert(layout.name.trim())
                || !DISPLAYS.contains(&layout.display.as_str())
            {
                push(
                    format!("{base}.layouts"),
                    "布局名称无效、重复或展示方式无效".into(),
                );
            }
            for (fields, columns) in [
                (&layout.columns, true),
                (&layout.create_form, false),
                (&layout.edit_form, false),
            ] {
                let mut seen = HashSet::new();
                for field in fields {
                    if !seen.insert(field)
                        || !(if columns {
                            view.columns.contains(field)
                        } else {
                            view.fields.iter().any(|f| !f.system && f.key == *field)
                        })
                    {
                        push(
                            format!("{base}.layouts"),
                            format!("布局字段无效或重复 {field}"),
                        );
                    }
                }
            }
            for field in view
                .fields
                .iter()
                .filter(|f| !f.system && f.required && f.default.is_none())
            {
                if !layout.create_form.is_empty() && !layout.create_form.contains(&field.key) {
                    push(
                        format!("{base}.layouts"),
                        format!("新建表单缺少必填字段 {}", field.name),
                    );
                }
            }
        }
        for rule in view.approval_rules.iter().flatten() {
            let valid = view.fields.iter().any(|f| {
                !f.system && f.key == rule.field && rule.one_of.iter().all(|v| type_ok(f, v))
            });
            if !valid
                || rule.message.trim().is_empty()
                || rule.node.as_ref().is_some_and(|key| {
                    !def.flows
                        .iter()
                        .any(|flow| flow.nodes.iter().any(|n| n.key == *key))
                })
            {
                push(
                    format!("{base}.approval_rules"),
                    format!("审批规则引用的字段、值、提示或节点无效 {}", rule.field),
                );
            }
        }
        let mut seen_columns = HashSet::new();
        for column in &view.columns {
            if !seen_columns.insert(column) {
                push(format!("{base}.columns"), format!("可选列重复：{column}"));
            }
            match view.fields.iter().find(|f| &f.key == column) {
                None => push(
                    format!("{base}.columns"),
                    format!("可选列只能引用本视图字段：{column}"),
                ),
                Some(f) if f.kind == "list" => push(
                    format!("{base}.columns"),
                    format!("列表字段不能作为可选列：{column}"),
                ),
                Some(_) => {}
            }
        }
        let mut seen_default = HashSet::new();
        for column in &view.default_columns {
            if !seen_default.insert(column) {
                push(
                    format!("{base}.default_columns"),
                    format!("默认列重复：{column}"),
                );
            }
            if !seen_columns.contains(column) {
                push(
                    format!("{base}.default_columns"),
                    format!("默认列必须来自可选列：{column}"),
                );
            }
        }
        let mut seen_form = HashSet::new();
        for field_key in &view.form {
            if !seen_form.insert(field_key) {
                push(format!("{base}.form"), format!("表单字段重复：{field_key}"));
            }
            match view.fields.iter().find(|field| &field.key == field_key) {
                None => push(
                    format!("{base}.form"),
                    format!("表单字段只能引用本视图字段：{field_key}"),
                ),
                Some(field) if field.system => push(
                    format!("{base}.form"),
                    format!("系统字段由平台展示，表单只配置自定义字段：{field_key}"),
                ),
                Some(_) => {}
            }
        }
        if !view.form.is_empty() {
            for field in &view.fields {
                if !field.system
                    && field.required
                    && field.default.is_none()
                    && !view.form.contains(&field.key)
                {
                    push(
                        format!("{base}.form"),
                        format!("必填字段未配置默认值时必须出现在表单中：{}", field.key),
                    );
                }
            }
        }
    }
    errors.extend(super::workflow::validate_workflow(def));
    errors
}

pub fn error_detail(errors: &[ValidationError]) -> Value {
    json!({ "field_errors": errors })
}

fn label<'a>(value: &'a str, message: &'static str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 60 {
        return Err(Error::invalid(message));
    }
    Ok(value)
}

fn draft_of(text: &str) -> Result<TemplateDef> {
    serde_json::from_str(text).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "内置模板定义无法解析",
        )
    })
}

const DEFAULTS: [(&str, &str, &str); 4] = [
    (
        "通用协作",
        "通用任务与文档协作模板。",
        include_str!("../../../contracts/templates/collab.json"),
    ),
    (
        "活动筹备",
        "活动方案与物料准备，保存方案后可自动发起物料清单流程。",
        include_str!("../../../contracts/templates/activity.json"),
    ),
    (
        "软件研发",
        "从需求、变更、开发、测试到发布和验收的研发模板。",
        include_str!("../../../contracts/templates/development.json"),
    ),
    (
        "简单研发",
        "需求支持 HTML 交互原型。评审通过后生成开发记录，提测后生成测试记录，支持退回、复测和验收。",
        include_str!("../../../contracts/templates/simple-development.json"),
    ),
];

async fn seeded(tx: &mut Tx) -> Result<()> {
    let ready: bool =
        sqlx::query_scalar("SELECT templates_seeded FROM tenants WHERE id=current_tenant()")
            .fetch_one(&mut **tx)
            .await?;
    if !ready {
        for (name, description, json) in DEFAULTS {
            let draft = serde_json::to_value(draft_of(json)?).unwrap();
            sqlx::query(
                "INSERT INTO templates(tenant_id,name,description,draft) VALUES(current_tenant(),$1,$2,$3)
                 ON CONFLICT (tenant_id,name) DO NOTHING",
            )
            .bind(name)
            .bind(description)
            .bind(draft)
            .execute(&mut **tx)
            .await?;
        }
        sqlx::query("UPDATE tenants SET templates_seeded=true WHERE id=current_tenant()")
            .execute(&mut **tx)
            .await?;
    }
    // Earlier installations seeded the example templates without flows. An
    // untouched version-1 example can safely pick up the newer definition.
    for (name, _, json) in DEFAULTS {
        let def = draft_of(json)?;
        if def.flows.is_empty() && def.triggers.is_empty() {
            continue;
        }
        let stored: Option<(Uuid, i32, Value, Option<i32>)> = sqlx::query_as(
            "SELECT id,version,draft,published_version FROM templates WHERE name=$1",
        )
        .bind(name)
        .fetch_optional(&mut **tx)
        .await?;
        let default_triggers = def.triggers.len();
        if let Some((id, version, draft, published_version)) = stored {
            let stored_flows = draft
                .get("flows")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let stored_flows_empty = stored_flows == 0;
            let stored_triggers = draft
                .get("triggers")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            let stored_views = draft
                .get("views")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let missing_html_field = def.views.iter().any(|view| {
                let stored_fields = stored_views
                    .iter()
                    .find(|stored| {
                        stored.get("key").and_then(Value::as_str) == Some(view.key.as_str())
                    })
                    .and_then(|stored| stored.get("fields"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                view.fields
                    .iter()
                    .filter(|field| !field.system && field.kind == "html")
                    .any(|field| {
                        !stored_fields.iter().any(|stored| {
                            stored.get("key").and_then(Value::as_str) == Some(field.key.as_str())
                                && stored.get("type").and_then(Value::as_str) == Some("html")
                        })
                    })
            });
            let has_children = draft["flows"]
                .as_array()
                .is_some_and(|flows| flows.iter().any(|f| f["reusable"] == true));
            let legacy_multi_flow = stored_flows > 1 && def.flows.len() == 1 && !has_children;
            if legacy_multi_flow {
                // The old built-in examples used one flow per stage. Promote an
                // untouched legacy example to the single-main-graph format as a
                // new version; existing project snapshots keep their old version.
                let new_draft = serde_json::to_value(&def).unwrap();
                let new_version = version + 1;
                let was_published = published_version.is_some();
                sqlx::query(
                    "UPDATE templates SET draft=$1,version=$2,
                       published=CASE WHEN published_version IS NOT NULL THEN $1 ELSE published END,
                       published_version=CASE WHEN published_version IS NOT NULL THEN $2 ELSE published_version END,
                       updated_at=now()
                     WHERE id=$3",
                )
                .bind(&new_draft)
                .bind(new_version)
                .bind(id)
                .execute(&mut **tx)
                .await?;
                if was_published {
                    sqlx::query(
                        "INSERT INTO template_versions(tenant_id,template_id,version,snapshot,published_at)
                         SELECT tenant_id,id,version,draft,now() FROM templates WHERE id=$1
                         ON CONFLICT(template_id,version) DO UPDATE
                           SET snapshot=EXCLUDED.snapshot,published_at=now()",
                    )
                    .bind(id)
                    .execute(&mut **tx)
                    .await?;
                }
            } else if version == 1
                && !has_children
                && (stored_flows_empty || stored_triggers < default_triggers || missing_html_field)
            {
                sqlx::query(
                    "UPDATE templates SET draft=$1,updated_at=now() WHERE name=$2 AND version=1",
                )
                .bind(serde_json::to_value(&def).unwrap())
                .bind(name)
                .execute(&mut **tx)
                .await?;
            }
        }
    }
    Ok(())
}

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(update, delete))
        .routes(routes!(copy))
        .routes(routes!(import_template))
        .routes(routes!(detail))
        .routes(routes!(save_draft))
        .routes(routes!(validate))
        .routes(routes!(simulate))
        .routes(routes!(trigger_preview))
        .routes(routes!(publish))
}

#[derive(FromRow, Serialize, ToSchema)]
struct TemplateSummary {
    id: Uuid,
    name: String,
    description: String,
    version: i32,
    publish_enabled: bool,
    published_version: Option<i32>,
    view_count: i32,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "template_list", get,path="/templates",responses((status=200,body=[TemplateSummary]),(status=403)))]
async fn list(mut a: Auth) -> Result<Json<Vec<TemplateSummary>>> {
    a = a.require("templates").await?;
    seeded(&mut a.tx).await?;
    let rows: Vec<TemplateSummary> = sqlx::query_as(
        "SELECT id,name,description,version,publish_enabled,published_version,
         jsonb_array_length(draft->'views') view_count,updated_at
         FROM templates ORDER BY name",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    // Seeding on first read is a write; commit it so the templates persist.
    a.tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct TemplateInput {
    name: String,
    #[serde(default)]
    description: String,
}

#[utoipa::path(operation_id = "template_create", post,path="/templates",request_body=TemplateInput,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn create(mut a: Auth, Json(input): Json<TemplateInput>) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let name = label(&input.name, "模板名称应为 1 到 60 个字符")?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM templates WHERE name=$1)")
        .bind(name)
        .fetch_one(&mut *a.tx)
        .await?;
    if exists {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "模板名称已存在",
        ));
    }
    let view = default_view();
    let draft = TemplateDef {
        views: vec![view.clone()],
        flows: vec![default_flow(&view.key)],
        triggers: Vec::new(),
        agent_roles: Vec::new(),
    };
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO templates(tenant_id,name,description,draft) VALUES(current_tenant(),$1,$2,$3) RETURNING id",
    )
    .bind(name)
    .bind(input.description.trim())
    .bind(serde_json::to_value(&draft).unwrap())
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("templates.create", id).await
}

#[derive(Deserialize, ToSchema)]
struct TemplatePatch {
    name: Option<String>,
    description: Option<String>,
    publish_enabled: Option<bool>,
}

#[utoipa::path(operation_id = "template_update", patch,path="/templates/{id}",request_body=TemplatePatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<TemplatePatch>,
) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let row: Option<(String, String, bool, bool)> = sqlx::query_as(
        "SELECT name,description,publish_enabled,published IS NOT NULL FROM templates WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((old_name, old_description, old_enabled, has_published)) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    };
    let name = match input.name {
        Some(value) => label(&value, "模板名称应为 1 到 60 个字符")?.to_string(),
        None => old_name.clone(),
    };
    let description = input
        .description
        .map(|v| v.trim().to_string())
        .unwrap_or(old_description);
    if name != old_name {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM templates WHERE name=$1)")
            .bind(&name)
            .fetch_one(&mut *a.tx)
            .await?;
        if exists {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "模板名称已存在",
            ));
        }
    }
    let enabled = input.publish_enabled.unwrap_or(old_enabled);
    if enabled && !has_published {
        return Err(Error::invalid("请先发布模板再启用发布管理"));
    }
    sqlx::query(
        "UPDATE templates SET name=$1,description=$2,publish_enabled=$3,updated_at=now() WHERE id=$4",
    )
    .bind(&name)
    .bind(&description)
    .bind(enabled)
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("templates.update", id).await
}

#[utoipa::path(operation_id = "template_delete", delete,path="/templates/{id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let affected = sqlx::query("DELETE FROM templates WHERE id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?
        .rows_affected();
    if affected == 0 {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    }
    a.finish("templates.delete", id).await
}

#[utoipa::path(operation_id = "template_copy", post,path="/templates/{id}/copy",responses((status=200,body=Change),(status=403),(status=404)))]
async fn copy(mut a: Auth, Path(source_id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let source: Option<(String, String, Value)> =
        sqlx::query_as("SELECT name,description,draft FROM templates WHERE id=$1")
            .bind(source_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((name, description, draft)) = source else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    };
    let def: TemplateDef = serde_json::from_value(draft.clone()).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "模板定义无法解析",
        )
    })?;
    let errors = validate_template(&def);
    if !errors.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "模板定义校验失败，不能复制",
            error_detail(&errors),
        ));
    }
    let mut new_name = format!("{name}（副本）");
    let clone: Uuid = sqlx::query_scalar(
        "INSERT INTO templates(tenant_id,name,description,draft)
         SELECT current_tenant(),$1,$2,$3 WHERE NOT EXISTS(SELECT FROM templates WHERE name=$1)
         RETURNING id",
    )
    .bind(&new_name)
    .bind(&description)
    .bind(&draft)
    .fetch_optional(&mut *a.tx)
    .await?
    .unwrap_or_else(Uuid::nil);
    let id = if clone.is_nil() {
        new_name = format!(
            "{name}（副本 {}）",
            &Uuid::new_v4().simple().to_string()[..6]
        );
        sqlx::query_scalar(
            "INSERT INTO templates(tenant_id,name,description,draft) VALUES(current_tenant(),$1,$2,$3) RETURNING id",
        )
        .bind(&new_name)
        .bind(&description)
        .bind(&draft)
        .fetch_one(&mut *a.tx)
        .await?
    } else {
        clone
    };
    a.finish("templates.copy", format!("{id} from {source_id}"))
        .await
}

#[derive(Deserialize, ToSchema)]
struct TemplateImport {
    name: String,
    #[serde(default)]
    description: String,
    draft: TemplateDef,
}

#[utoipa::path(operation_id = "template_import", post,path="/templates/import",request_body=TemplateImport,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn import_template(mut a: Auth, Json(input): Json<TemplateImport>) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let name = label(&input.name, "模板名称应为 1 到 60 个字符")?;
    let errors = validate_template(&input.draft);
    if !errors.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "模板定义校验失败，不能导入",
            error_detail(&errors),
        ));
    }
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM templates WHERE name=$1)")
        .bind(name)
        .fetch_one(&mut *a.tx)
        .await?;
    if exists {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "模板名称已存在",
        ));
    }
    let draft = serde_json::to_value(&input.draft).unwrap();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO templates(tenant_id,name,description,draft) VALUES(current_tenant(),$1,$2,$3) RETURNING id",
    )
    .bind(name)
    .bind(input.description.trim())
    .bind(draft)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("templates.import", id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct TemplateDetail {
    id: Uuid,
    name: String,
    description: String,
    version: i32,
    publish_enabled: bool,
    published_version: Option<i32>,
    #[schema(value_type = TemplateDef)]
    draft: Value,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "template_detail", get,path="/templates/{id}",responses((status=200,body=TemplateDetail),(status=403),(status=404)))]
async fn detail(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<TemplateDetail>> {
    a = a.require("templates").await?;
    let row: Option<TemplateDetail> = sqlx::query_as(
        "SELECT id,name,description,version,publish_enabled,published_version,draft,updated_at
         FROM templates WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    row.map(Json)
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"))
}

#[derive(Deserialize, ToSchema)]
struct DraftInput {
    draft: TemplateDef,
}

#[utoipa::path(operation_id = "template_save_draft", put,path="/templates/{id}/draft",request_body=DraftInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn save_draft(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<DraftInput>,
) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let errors = validate_template(&input.draft);
    if !errors.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "模板定义校验失败",
            error_detail(&errors),
        ));
    }
    let affected = sqlx::query("UPDATE templates SET draft=$1,version=version+1 WHERE id=$2")
        .bind(serde_json::to_value(&input.draft).unwrap())
        .bind(id)
        .execute(&mut *a.tx)
        .await?
        .rows_affected();
    if affected == 0 {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    }
    a.finish("templates.save", id).await
}

#[derive(Deserialize, ToSchema, Default)]
struct ValidateInput {
    draft: Option<TemplateDef>,
}

#[derive(Serialize, ToSchema)]
struct ValidateResult {
    valid: bool,
    errors: Vec<ValidationError>,
}

#[utoipa::path(operation_id = "template_validate", post,path="/templates/{id}/validate",request_body=ValidateInput,responses((status=200,body=ValidateResult),(status=403),(status=404)))]
async fn validate(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<ValidateInput>,
) -> Result<Json<ValidateResult>> {
    a = a.require("templates").await?;
    let draft = match input.draft {
        Some(draft) => draft,
        None => {
            let stored: Option<Value> =
                sqlx::query_scalar("SELECT draft FROM templates WHERE id=$1")
                    .bind(id)
                    .fetch_optional(&mut *a.tx)
                    .await?;
            let Some(stored) = stored else {
                return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
            };
            serde_json::from_value(stored).map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "模板定义无法解析",
                )
            })?
        }
    };
    let errors = validate_template(&draft);
    Ok(Json(ValidateResult {
        valid: errors.is_empty(),
        errors,
    }))
}

#[derive(Deserialize, ToSchema, Default)]
struct SimulateInput {
    #[serde(default)]
    record: Option<Value>,
    #[serde(default)]
    flow_key: Option<String>,
    #[serde(default)]
    range_key: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct SimulateResult {
    steps: Vec<Value>,
    outputs: Vec<Value>,
    warnings: Vec<String>,
    range_key: String,
    range_name: String,
    entry_node: String,
    entry_node_name: String,
    exits: Vec<super::workflow::FlowExit>,
    writeback: Option<Value>,
}

#[utoipa::path(operation_id = "template_simulate", post,path="/templates/{id}/simulate",request_body=SimulateInput,responses((status=200,body=SimulateResult),(status=403),(status=404)))]
async fn simulate(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<SimulateInput>,
) -> Result<Json<SimulateResult>> {
    a = a.require("templates").await?;
    let draft: Option<Value> = sqlx::query_scalar("SELECT draft FROM templates WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some(draft) = draft else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    };
    let def: TemplateDef = serde_json::from_value(draft).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "模板定义无法解析",
        )
    })?;
    let mut warnings = Vec::new();
    if def.flows.is_empty() {
        warnings.push("模板尚未配置流程，模拟不会产生步骤".into());
    }
    if input.record.is_none() {
        warnings.push("未提供样例记录，条件按字段默认值求值".into());
    }
    let steps = match super::workflow::simulate_steps(
        &def,
        input.flow_key.as_deref(),
        input.range_key.as_deref(),
        input.record.as_ref(),
    ) {
        Ok(steps) => steps,
        Err(message) => {
            warnings.push(message);
            vec![]
        }
    };
    let outputs: Vec<Value> = steps
        .iter()
        .filter(|step| step.get("is_exit").and_then(Value::as_bool) == Some(true))
        .cloned()
        .collect();
    let flow = input
        .flow_key
        .as_deref()
        .and_then(|key| def.flows.iter().find(|flow| flow.key == key))
        .or_else(|| def.flows.first());
    let range_key = input
        .range_key
        .clone()
        .unwrap_or_else(|| super::workflow::FULL_RANGE.to_owned());
    let range = flow.and_then(|flow| super::workflow::effective_range(flow, &range_key).ok());
    let entry_node = range
        .as_ref()
        .map(|range| range.start.clone())
        .unwrap_or_default();
    let entry_node_name = flow
        .and_then(|flow| flow.nodes.iter().find(|node| node.key == entry_node))
        .map(|node| node.name.clone())
        .unwrap_or_else(|| entry_node.clone());
    let range_name = range
        .as_ref()
        .map(|range| range.name.clone())
        .unwrap_or_default();
    let exits = range
        .as_ref()
        .map(|range| range.exits.clone())
        .unwrap_or_default();
    let writeback = range.and_then(|range| range.result.clone());
    Ok(Json(SimulateResult {
        steps,
        outputs,
        warnings,
        range_key,
        range_name,
        entry_node,
        entry_node_name,
        exits,
        writeback,
    }))
}

#[derive(Deserialize, ToSchema)]
struct TriggerPreviewInput {
    trigger_key: String,
    #[serde(default)]
    old: Option<Value>,
    #[serde(default)]
    new: Option<Value>,
    #[serde(default)]
    event: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct TriggerPreviewResult {
    trigger_key: String,
    trigger_type: String,
    target_flow: String,
    range_key: String,
    range_name: String,
    entry_node: String,
    entry_node_name: String,
    exits: Vec<super::workflow::FlowExit>,
    view_key: Option<String>,
    enabled: bool,
    matched: bool,
    event_matched: bool,
    conditions_matched: bool,
    blockers: Vec<String>,
    inputs: Option<Value>,
}

#[utoipa::path(operation_id = "template_trigger_preview", post,path="/templates/{id}/trigger-preview",request_body=TriggerPreviewInput,responses((status=200,body=TriggerPreviewResult),(status=403),(status=404),(status=422)))]
async fn trigger_preview(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<TriggerPreviewInput>,
) -> Result<Json<TriggerPreviewResult>> {
    a = a.require("templates").await?;
    let draft: Option<Value> = sqlx::query_scalar("SELECT draft FROM templates WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some(draft) = draft else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    };
    let def: TemplateDef = serde_json::from_value(draft).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "模板定义无法解析",
        )
    })?;
    let Some(trigger) = def
        .triggers
        .iter()
        .find(|trigger| trigger.key == input.trigger_key)
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "触发规则不存在",
        ));
    };
    let target_flow = def
        .flows
        .iter()
        .find(|flow| flow.key == trigger.target_flow);
    let range = target_flow
        .and_then(|flow| super::workflow::effective_range(flow, &trigger.range_key).ok());
    let range_name = range
        .as_ref()
        .map(|range| range.name.clone())
        .unwrap_or_default();
    let entry_node = range
        .as_ref()
        .map(|range| range.start.clone())
        .unwrap_or_default();
    let entry_node_name = target_flow
        .and_then(|flow| flow.nodes.iter().find(|node| node.key == entry_node))
        .map(|node| node.name.clone())
        .unwrap_or_else(|| entry_node.clone());
    let exits = range
        .as_ref()
        .map(|range| range.exits.clone())
        .unwrap_or_default();
    let view_key = trigger
        .source_view
        .clone()
        .or_else(|| {
            def.flows
                .iter()
                .find(|flow| flow.key == trigger.target_flow)
                .and_then(|flow| {
                    let input = if trigger.range_key == super::workflow::FULL_RANGE {
                        flow.input.as_ref()
                    } else {
                        flow.ranges
                            .iter()
                            .find(|range| range.key == trigger.range_key)
                            .and_then(|range| range.input.as_ref())
                            .or(flow.input.as_ref())
                    };
                    input.map(|flow_input| flow_input.view.clone())
                })
        })
        .or_else(|| trigger.views.first().cloned());
    let Some(view_key) = view_key else {
        return Err(Error::invalid("触发规则未配置可预览的视图"));
    };
    let Some(view) = def.views.iter().find(|view| view.key == view_key) else {
        return Err(Error::invalid("触发规则引用的视图不存在"));
    };
    let old: Map<String, Value> = input
        .old
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let new: Map<String, Value> = input
        .new
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let event_kind = input.event.as_deref().unwrap_or("update");
    let event_matched =
        trigger.kind != "event" || super::workflow::trigger_event_matches(trigger, event_kind);
    let conditions_matched =
        super::workflow::evaluate_conditions(trigger.conditions.as_ref(), view, &old, &new);
    let mut blockers = Vec::new();
    if range.is_none() {
        blockers.push("绑定的运行范围不存在".to_owned());
    }
    if !trigger.enabled {
        blockers.push("规则未启用".to_owned());
    }
    if !event_matched {
        blockers.push(format!(
            "事件类型不匹配：规则为 {}，样例为 {}",
            trigger.event.as_deref().unwrap_or("任意保存"),
            event_kind
        ));
    }
    if !conditions_matched {
        blockers.extend(super::workflow::unmet_conditions(
            trigger.conditions.as_ref(),
            view,
            &old,
            &new,
        ));
    }
    Ok(Json(TriggerPreviewResult {
        trigger_key: trigger.key.clone(),
        trigger_type: trigger.kind.clone(),
        target_flow: trigger.target_flow.clone(),
        range_key: trigger.range_key.clone(),
        range_name,
        entry_node,
        entry_node_name,
        exits,
        view_key: Some(view_key),
        enabled: trigger.enabled,
        matched: trigger.enabled && event_matched && conditions_matched,
        event_matched,
        conditions_matched,
        blockers,
        inputs: trigger.inputs.clone(),
    }))
}

#[utoipa::path(operation_id = "template_publish", post,path="/templates/{id}/publish",responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn publish(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("templates").await?;
    let row: Option<(Value, i32)> =
        sqlx::query_as("SELECT draft,version FROM templates WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((draft, version)) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    };
    let mut def: TemplateDef = serde_json::from_value(draft.clone()).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "模板定义无法解析",
        )
    })?;
    let errors = validate_template(&def);
    if !errors.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "模板定义校验失败，不能发布",
            error_detail(&errors),
        ));
    }
    for flow in &mut def.flows {
        for node in &mut flow.nodes {
            if let Some(executor) = node.executor.as_mut()
                && executor.kind == "agent"
            {
                let Some(agent_id) = executor
                    .agent
                    .as_deref()
                    .and_then(|value| Uuid::parse_str(value).ok())
                else {
                    return Err(Error::invalid("智能体节点未选择有效智能体"));
                };
                let version: Option<i32> =
                    sqlx::query_scalar("SELECT version FROM agents WHERE id=$1")
                        .bind(agent_id)
                        .fetch_optional(&mut *a.tx)
                        .await?;
                let Some(version) = version else {
                    return Err(Error::invalid("智能体节点引用的智能体不存在"));
                };
                executor.agent_version = Some(version);
            }
        }
    }
    let draft = serde_json::to_value(&def).unwrap();
    sqlx::query(
        "INSERT INTO template_versions(tenant_id,template_id,version,snapshot)
         VALUES(current_tenant(),$1,$2,$3)
         ON CONFLICT(template_id,version) DO UPDATE SET snapshot=EXCLUDED.snapshot,published_at=now()",
    )
    .bind(id)
    .bind(version)
    .bind(&draft)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE templates SET published=$1,published_version=$2,publish_enabled=true,updated_at=now() WHERE id=$3",
    )
    .bind(&draft)
    .bind(version)
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("templates.publish", id).await
}

#[cfg(test)]
mod object_tests {
    use super::*;
    #[test]
    fn layout_and_subflow_validation() {
        let mut def: TemplateDef = serde_json::from_str(DEFAULTS[2].2).unwrap();
        let mut child = default_flow(&def.views[0].key);
        child.reusable = true;
        child.key = "follow_up".into();
        def.flows.push(child);
        def.views[0].layouts.push(ObjectLayout {
            name: "交付范围".into(),
            display: "grid".into(),
            columns: vec![],
            create_form: vec![],
            edit_form: vec![],
        });
        let errors = validate_template(&def);
        assert!(errors.is_empty(), "{errors:?}");
        let fields = def.views[0].fields.len();
        let mut copy: TemplateDef = serde_json::from_value(json!(def)).unwrap();
        assert_eq!(copy.views[0].fields.len(), fields);
        copy.views[0].layouts[0]
            .columns
            .push("missing_column".into());
        assert!(
            validate_template(&copy)
                .iter()
                .any(|e| e.path.ends_with(".layouts"))
        );
        copy.flows[1].reusable = false;
        assert!(validate_template(&copy).iter().any(|e| e.path == "flows"));
    }
}
