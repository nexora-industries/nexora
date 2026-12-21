//! 智能体使用范围授权（docs/16 第 4、5、6、8 节）。
//!
//! 一个智能体通过 `agent_bindings` 获得个人、项目、租户或测试范围的授权；
//! 每个 `agent_binding_revisions` 引用恰好一个已发布版本。本模块提供范围的
//! 查询、加入/升级/暂停/撤销预览、写入与资源授权进度。运行服务在第 7 节
//! 的 `agent_execution` 中读取同一份绑定。

use super::*;
use axum::extract::Query;
use chrono::{DateTime, Utc};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub(crate) const PURPOSES: [&str; 4] = ["chat", "delegation", "workflow", "field_edit"];

/// 业务能力目录（模板、委托、授权解释与运行共用同一份名称）。
pub(crate) const KNOWN_CAPABILITIES: [&str; 10] = [
    CAP_RECORD_READ,
    CAP_RECORD_WRITE,
    CAP_KNOWLEDGE_READ,
    CAP_KNOWLEDGE_WRITE,
    CAP_WORKSPACE_READ,
    CAP_WORKSPACE_WRITE,
    CAP_GIT_READ,
    CAP_GIT_WORK_BRANCH_WRITE,
    CAP_FLOW_START,
    "field.edit",
];

/// 发布版本的不可变内容摘要。JSON 的键按字面量排序（serde_json 默认使用
/// BTreeMap），因此同一份 spec 在任何入口都得到相同摘要。
pub(crate) fn spec_hash(spec: &Value) -> String {
    Sha256::digest(serde_json::to_vec(spec).unwrap_or_default())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not_found", "对象不存在或无权访问")
}

fn forbidden() -> Error {
    Error::new(StatusCode::FORBIDDEN, "forbidden", "当前账号没有此权限")
}

fn conflict(code: &'static str, message: &'static str, detail: Value) -> Error {
    Error::detail(StatusCode::CONFLICT, code, message, detail)
}

fn invalid(message: &'static str) -> Error {
    Error::invalid(message)
}

// ---------------------------------------------------------------------------
// 能力目录：定义支持什么、场景允许什么、资源是否授予，全部来自同一份目录。
// ---------------------------------------------------------------------------

pub(crate) const CAP_RECORD_READ: &str = "record.read";
pub(crate) const CAP_RECORD_WRITE: &str = "record.write";
pub(crate) const CAP_KNOWLEDGE_READ: &str = "knowledge.read";
pub(crate) const CAP_KNOWLEDGE_WRITE: &str = "knowledge.write";
pub(crate) const CAP_WORKSPACE_READ: &str = "workspace.read";
pub(crate) const CAP_WORKSPACE_WRITE: &str = "workspace.write";
pub(crate) const CAP_GIT_READ: &str = "git.read";
pub(crate) const CAP_GIT_WORK_BRANCH_WRITE: &str = "git.work_branch.write";
pub(crate) const CAP_FLOW_START: &str = "flow.start";

/// 发布版本声明自己能做什么。显式 `capabilities` 优先；旧定义按工具与
/// 仓库访问声明推导出同一套业务能力，入口和实际运行都只读这份结果。
pub(crate) fn capabilities_from_spec(spec: &Value) -> Vec<String> {
    if let Some(items) = spec.get("capabilities").and_then(Value::as_array) {
        let explicit: BTreeSet<String> = items
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect();
        if !explicit.is_empty() {
            return explicit.into_iter().collect();
        }
    }
    let mut caps = BTreeSet::new();
    if let Some(tools) = spec.get("tools").and_then(Value::as_array) {
        for tool in tools.iter().filter_map(Value::as_str) {
            match tool {
                "read_record" => {
                    caps.insert(CAP_RECORD_READ.to_owned());
                }
                "create_record" | "update_record" => {
                    caps.insert(CAP_RECORD_WRITE.to_owned());
                }
                "list_knowledge_bases"
                | "list_knowledge_documents"
                | "grop_knowledge"
                | "download_knowledge_document" => {
                    caps.insert(CAP_KNOWLEDGE_READ.to_owned());
                }
                "create_knowledge_document" | "update_knowledge_document" => {
                    caps.insert(CAP_KNOWLEDGE_WRITE.to_owned());
                }
                "read_workspace" => {
                    caps.insert(CAP_WORKSPACE_READ.to_owned());
                }
                "write_workspace" | "manage_workspace" => {
                    caps.insert(CAP_WORKSPACE_WRITE.to_owned());
                }
                "start_flow" => {
                    caps.insert(CAP_FLOW_START.to_owned());
                }
                "write_repository" => {
                    caps.insert(CAP_GIT_WORK_BRANCH_WRITE.to_owned());
                }
                _ => {}
            }
        }
    }
    if let Some(grants) = spec.get("repository_grants").and_then(Value::as_array) {
        for grant in grants {
            let access = grant
                .get("access")
                .and_then(Value::as_str)
                .unwrap_or("read");
            if access == "read" {
                caps.insert(CAP_GIT_READ.to_owned());
            } else {
                caps.insert(CAP_GIT_WORK_BRANCH_WRITE.to_owned());
            }
        }
    } else if spec
        .get("repositories")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty())
    {
        caps.insert(CAP_GIT_READ.to_owned());
    }
    caps.into_iter().collect()
}

fn purpose_allows(purpose: &str, capability: &str) -> bool {
    match purpose {
        "chat" => matches!(
            capability,
            CAP_RECORD_READ | CAP_KNOWLEDGE_READ | CAP_WORKSPACE_READ | CAP_GIT_READ
        ),
        "delegation" | "workflow" => true,
        "field_edit" => capability.starts_with("field.") || capability == CAP_RECORD_READ,
        _ => false,
    }
}

fn capability_resource_type(capability: &str) -> Option<&'static str> {
    if capability.starts_with("knowledge.") {
        Some("knowledge_base")
    } else if capability.starts_with("git.") {
        Some("repository")
    } else if capability.starts_with("workspace.") {
        Some("workspace")
    } else {
        None
    }
}

fn capability_resource_slot(capability: &str) -> Option<&'static str> {
    if capability.starts_with("knowledge.") {
        Some("guide")
    } else if capability.starts_with("git.") {
        Some("source")
    } else if capability.starts_with("workspace.") {
        Some("workspace")
    } else {
        None
    }
}

fn resource_access_satisfies(capability: &str, access: &str) -> bool {
    match capability {
        CAP_KNOWLEDGE_READ => matches!(access, "read" | "view" | "write" | "edit" | "manage"),
        CAP_KNOWLEDGE_WRITE => matches!(access, "write" | "edit" | "manage"),
        CAP_GIT_READ => matches!(access, "read" | "view"),
        CAP_GIT_WORK_BRANCH_WRITE => matches!(access, "work_branch_write" | "write" | "manage"),
        CAP_WORKSPACE_READ => matches!(access, "read" | "write" | "manage"),
        CAP_WORKSPACE_WRITE => matches!(access, "write" | "manage"),
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// 视图结构
// ---------------------------------------------------------------------------

#[derive(Serialize, ToSchema, Clone)]
pub struct AccessBlocker {
    pub code: String,
    pub message: String,
    pub capability: Option<String>,
    pub resource_slot: Option<String>,
    pub remedy: Option<String>,
}

impl AccessBlocker {
    fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_owned(),
            message: message.to_owned(),
            capability: None,
            resource_slot: None,
            remedy: None,
        }
    }
    fn capability(code: &str, message: &str, capability: &str) -> Self {
        Self {
            code: code.to_owned(),
            message: message.to_owned(),
            capability: Some(capability.to_owned()),
            resource_slot: capability_resource_slot(capability).map(str::to_owned),
            remedy: None,
        }
    }
    fn with_slot(mut self, slot: Option<&str>, remedy: &str) -> Self {
        if let Some(slot) = slot {
            self.resource_slot = Some(slot.to_owned());
        }
        self.remedy = Some(remedy.to_owned());
        self
    }
}

#[derive(Serialize, ToSchema, Clone)]
pub struct BindingView {
    pub id: Uuid,
    pub agent_id: Uuid,
    pub agent_name: String,
    pub agent_description: String,
    pub agent_origin: String,
    pub agent_status: String,
    pub scope_kind: String,
    pub personal_member_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub status: String,
    pub current_revision: i32,
    pub next_revision: i32,
    pub lock_version: i64,
    pub agent_version: Option<i32>,
    pub agent_version_status: Option<String>,
    pub purposes: Vec<String>,
    pub audience: Value,
    pub resources: Value,
    pub limits: Value,
    pub reason: String,
    pub capabilities: Vec<String>,
    pub effective: Vec<String>,
    pub blockers: Vec<AccessBlocker>,
    pub runnable: bool,
    pub approved_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(FromRow, Clone)]
struct BindingRow {
    id: Uuid,
    agent_id: Uuid,
    agent_name: String,
    agent_description: String,
    agent_origin: String,
    agent_status: String,
    scope_kind: String,
    personal_member_id: Option<Uuid>,
    project_id: Option<Uuid>,
    status: String,
    current_revision: i32,
    lock_version: i64,
    updated_at: DateTime<Utc>,
    agent_version: Option<i32>,
    version_status: Option<String>,
    version_spec: Option<Value>,
    purposes: Option<Vec<String>>,
    audience: Option<Value>,
    resources: Option<Value>,
    limits: Option<Value>,
    reason: Option<String>,
    approved_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

const BINDING_SELECT: &str =
    "SELECT b.id,b.agent_id,a.name AS agent_name,a.description AS agent_description,
   a.origin AS agent_origin,a.status AS agent_status,b.scope_kind,b.personal_member_id,b.project_id,
   b.status,b.current_revision,b.lock_version,b.updated_at,
   r.agent_version,v.status AS version_status,v.spec AS version_spec,
   r.purposes,r.audience,r.resources,r.limits,r.reason,r.approved_at,r.revoked_at
 FROM agent_bindings b
 JOIN agents a ON a.tenant_id=b.tenant_id AND a.id=b.agent_id
 LEFT JOIN agent_binding_revisions r ON r.tenant_id=b.tenant_id AND r.binding_id=b.id
   AND r.revision=b.current_revision
 LEFT JOIN agent_versions v ON v.tenant_id=b.tenant_id AND v.agent_id=b.agent_id
   AND v.version=r.agent_version
 WHERE b.tenant_id=current_tenant()";

/// 调用成员是否在授权的可主动调用范围内。`audience` 为空表示范围成员都可调用；
/// 写了 `project_roles` / `members` 时分别按项目角色和成员匹配。
pub(crate) fn audience_allows(audience: &Value, role: &str, member: Uuid) -> bool {
    let roles_ok = audience
        .get("project_roles")
        .and_then(Value::as_array)
        .is_none_or(|roles| roles.iter().any(|value| value.as_str() == Some(role)));
    let members_ok = audience
        .get("members")
        .and_then(Value::as_array)
        .is_none_or(|members| {
            members
                .iter()
                .any(|value| value.as_str() == Some(member.to_string().as_str()))
        });
    roles_ok && members_ok
}

#[derive(FromRow, Clone, Serialize, ToSchema)]
pub struct BindingGrantView {
    pub id: Uuid,
    pub binding_id: Uuid,
    pub slot: String,
    pub resource_type: String,
    pub resource_id: Uuid,
    pub access: String,
    pub status: String,
    pub requested_by: Uuid,
    pub requested_at: DateTime<Utc>,
    pub granted_by: Option<Uuid>,
    pub granted_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub expires_at: Option<DateTime<Utc>>,
    pub note: String,
}

impl BindingGrantView {
    fn is_effective(&self, now: DateTime<Utc>) -> bool {
        self.status == "granted"
            && self.revoked_at.is_none()
            && self.expires_at.is_none_or(|expires| expires > now)
    }
}

#[derive(Clone)]
struct ResourceRef {
    slot: String,
    resource_type: String,
    resource_id: Uuid,
    access: String,
}

fn resource_refs(resources: &Value) -> Vec<ResourceRef> {
    let mut items = Vec::new();
    if let Some(map) = resources.as_object() {
        for (slot, entries) in map {
            if let Some(entries) = entries.as_array() {
                for entry in entries {
                    let Some(resource_type) = entry.get("type").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(resource_id) = entry
                        .get("id")
                        .and_then(Value::as_str)
                        .and_then(|value| Uuid::parse_str(value).ok())
                    else {
                        continue;
                    };
                    let access = entry
                        .get("access")
                        .and_then(Value::as_str)
                        .unwrap_or("read");
                    items.push(ResourceRef {
                        slot: slot.clone(),
                        resource_type: resource_type.to_owned(),
                        resource_id,
                        access: access.to_owned(),
                    });
                }
            }
        }
    }
    items
}

/// 计算某个场景下的可用能力与阻塞原因。
fn evaluate_access(
    declared: &[String],
    purposes: &[String],
    resources: &Value,
    grants: &[BindingGrantView],
    purpose: Option<&str>,
) -> (Vec<String>, Vec<AccessBlocker>) {
    let mut blockers = Vec::new();
    let active: Vec<&str> = match purpose {
        Some(purpose) => {
            if purposes.iter().any(|value| value == purpose) {
                vec![purpose]
            } else {
                blockers.push(
                    AccessBlocker::new("purpose_not_allowed", "本项目授权未开放这一使用场景")
                        .with_slot(None, "update_purposes"),
                );
                return (Vec::new(), blockers);
            }
        }
        None => purposes.iter().map(String::as_str).collect(),
    };
    let refs = resource_refs(resources);
    let now = Utc::now();
    let mut effective = BTreeSet::new();
    for capability in declared {
        if !active
            .iter()
            .any(|purpose| purpose_allows(purpose, capability))
        {
            continue;
        }
        let Some(resource_type) = capability_resource_type(capability) else {
            effective.insert(capability.clone());
            continue;
        };
        let candidates: Vec<&ResourceRef> = refs
            .iter()
            .filter(|item| {
                item.resource_type == resource_type
                    && resource_access_satisfies(capability, &item.access)
            })
            .collect();
        if candidates.is_empty() {
            blockers.push(
                AccessBlocker::capability(
                    "resource_mapping_missing",
                    "项目尚未为该能力映射资源",
                    capability,
                )
                .with_slot(capability_resource_slot(capability), "map_resource"),
            );
            continue;
        }
        let granted = candidates.iter().any(|item| {
            grants.iter().any(|grant| {
                grant.is_effective(now)
                    && grant.resource_type == item.resource_type
                    && grant.resource_id == item.resource_id
                    && grant.access == item.access
            })
        });
        if granted {
            effective.insert(capability.clone());
        } else {
            blockers.push(
                AccessBlocker::capability(
                    "resource_grant_missing",
                    "资源管理员尚未授予这项能力所需的资源",
                    capability,
                )
                .with_slot(Some(&candidates[0].slot), "request_resource_grant"),
            );
        }
    }
    (effective.into_iter().collect(), blockers)
}

/// 计算某条绑定修订在当前资源授权下的场景可用能力与阻塞原因。
/// 流程启动冻结职责、以及执行前复验都读取同一套能力解释。
pub(crate) async fn binding_revision_effective(
    tx: &mut Tx,
    binding_id: Uuid,
    revision: i32,
    purpose: &str,
) -> Result<(Vec<String>, Vec<AccessBlocker>)> {
    let row: Option<(Value, Vec<String>, Option<Value>)> = sqlx::query_as(
        "SELECT r.resources,r.purposes,
                (SELECT v.spec FROM agent_versions v
                 WHERE v.tenant_id=r.tenant_id AND v.agent_id=r.agent_id
                   AND v.version=r.agent_version)
         FROM agent_binding_revisions r
         WHERE r.binding_id=$1 AND r.revision=$2 AND r.tenant_id=current_tenant()",
    )
    .bind(binding_id)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((resources, purposes, spec)) = row else {
        let mut blocker = AccessBlocker::new("binding_revision_missing", "授权的当前修订不存在");
        blocker.remedy = Some("refresh_binding".to_owned());
        return Ok((Vec::new(), vec![blocker]));
    };
    let declared = spec
        .as_ref()
        .map(capabilities_from_spec)
        .unwrap_or_default();
    let grants: Vec<BindingGrantView> = sqlx::query_as(
        "SELECT id,binding_id,slot,resource_type,resource_id,access,status,requested_by,
                requested_at,granted_by,granted_at,revoked_at,expires_at,note
         FROM agent_binding_grants WHERE binding_id=$1",
    )
    .bind(binding_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(evaluate_access(
        &declared,
        &purposes,
        &resources,
        &grants,
        Some(purpose),
    ))
}

fn binding_state_blockers(row: &BindingRow) -> Vec<AccessBlocker> {
    let mut blockers = Vec::new();
    if row.agent_status == "disabled" {
        blockers.push(AccessBlocker::new("agent_disabled", "智能体已全局停用"));
    }
    match row.status.as_str() {
        "paused" => blockers.push(AccessBlocker::new("binding_paused", "项目已暂停新工作")),
        "revoked" => blockers.push(AccessBlocker::new("binding_revoked", "授权已撤销")),
        _ => {}
    }
    if row.current_revision == 0 {
        blockers.push(AccessBlocker::new(
            "binding_not_configured",
            "尚未配置授权版本",
        ));
    }
    if row.revoked_at.is_some() {
        blockers.push(AccessBlocker::new(
            "binding_revision_revoked",
            "当前授权修订已撤销",
        ));
    }
    if row.current_revision > 0 && row.version_status.as_deref() != Some("published") {
        blockers.push(AccessBlocker::new(
            "agent_version_not_published",
            "授权引用的智能体版本尚未发布或已撤销",
        ));
    }
    blockers
}

fn view_from_row(
    row: &BindingRow,
    grants: &[BindingGrantView],
    purpose: Option<&str>,
) -> BindingView {
    let declared = row
        .version_spec
        .as_ref()
        .map(capabilities_from_spec)
        .unwrap_or_default();
    let purposes = row.purposes.clone().unwrap_or_default();
    let resources = row.resources.clone().unwrap_or_else(|| json!({}));
    let mut blockers = binding_state_blockers(row);
    let (effective, access_blockers) =
        evaluate_access(&declared, &purposes, &resources, grants, purpose);
    blockers.extend(access_blockers);
    let runnable = blockers.is_empty();
    BindingView {
        id: row.id,
        agent_id: row.agent_id,
        agent_name: row.agent_name.clone(),
        agent_description: row.agent_description.clone(),
        agent_origin: row.agent_origin.clone(),
        agent_status: row.agent_status.clone(),
        scope_kind: row.scope_kind.clone(),
        personal_member_id: row.personal_member_id,
        project_id: row.project_id,
        status: row.status.clone(),
        current_revision: row.current_revision,
        next_revision: row.current_revision + 1,
        lock_version: row.lock_version,
        agent_version: row.agent_version,
        agent_version_status: row.version_status.clone(),
        purposes,
        audience: row.audience.clone().unwrap_or_else(|| json!({})),
        resources,
        limits: row.limits.clone().unwrap_or_else(|| json!({})),
        reason: row.reason.clone().unwrap_or_default(),
        capabilities: declared,
        effective,
        blockers,
        runnable,
        approved_at: row.approved_at,
        updated_at: row.updated_at,
    }
}

async fn grants_by_binding(tx: &mut Tx) -> Result<Vec<BindingGrantView>> {
    Ok(sqlx::query_as(
        "SELECT id,binding_id,slot,resource_type,resource_id,access,status,requested_by,
                requested_at,granted_by,granted_at,revoked_at,expires_at,note
         FROM agent_binding_grants WHERE tenant_id=current_tenant()
         ORDER BY requested_at,id",
    )
    .fetch_all(&mut **tx)
    .await?)
}

fn grants_for(grants: &[BindingGrantView], binding: Uuid) -> Vec<BindingGrantView> {
    grants
        .iter()
        .filter(|grant| grant.binding_id == binding)
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// 范围与鉴权
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub(crate) enum Scope {
    Personal(Uuid),
    Project(Uuid),
    Tenant,
}

impl Scope {
    fn kind(self) -> &'static str {
        match self {
            Scope::Personal(_) => "personal",
            Scope::Project(_) => "project",
            Scope::Tenant => "tenant",
        }
    }
    fn personal(self) -> Option<Uuid> {
        match self {
            Scope::Personal(member) => Some(member),
            _ => None,
        }
    }
    fn project(self) -> Option<Uuid> {
        match self {
            Scope::Project(project) => Some(project),
            _ => None,
        }
    }
}

/// 校验调用者在当前范围可读，并按 `manage` 要求校验管理权。
async fn authorize_scope(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    scope: Scope,
    manage: bool,
) -> Result<bool> {
    match scope {
        Scope::Personal(owner) => {
            if owner != member && !admin {
                return Err(not_found());
            }
            Ok(true)
        }
        Scope::Project(project) => {
            let loaded = super::project::load(tx, member, admin, project)
                .await?
                .ok_or_else(not_found)?;
            let can_manage = admin || loaded.role == "owner";
            if manage && !can_manage {
                return Err(forbidden());
            }
            Ok(can_manage)
        }
        Scope::Tenant => {
            if !admin {
                return Err(forbidden());
            }
            Ok(true)
        }
    }
}

#[derive(FromRow)]
struct BindingScopeRow {
    scope_kind: String,
    personal_member_id: Option<Uuid>,
    project_id: Option<Uuid>,
}

async fn binding_scope(tx: &mut Tx, binding: Uuid) -> Result<BindingScopeRow> {
    sqlx::query_as(
        "SELECT scope_kind,personal_member_id,project_id FROM agent_bindings
         WHERE id=$1 AND tenant_id=current_tenant()",
    )
    .bind(binding)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(not_found)
}

/// 读取一个绑定的范围并校验可读/可管理。
async fn authorize_binding(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    binding: Uuid,
    manage: bool,
) -> Result<BindingScopeRow> {
    let row = binding_scope(tx, binding).await?;
    let scope = match row.scope_kind.as_str() {
        "personal" => Scope::Personal(row.personal_member_id.unwrap_or(member)),
        "project" => Scope::Project(row.project_id.ok_or_else(not_found)?),
        "tenant" => Scope::Tenant,
        _ => Scope::Tenant,
    };
    let _ = authorize_scope(tx, member, admin, scope, manage).await?;
    Ok(row)
}

pub(crate) async fn list_scope(
    tx: &mut Tx,
    scope: Scope,
    purpose: Option<&str>,
) -> Result<Vec<BindingView>> {
    let rows: Vec<BindingRow> = sqlx::query_as(&format!(
        "{BINDING_SELECT} AND b.scope_kind=$1
         AND ($2::uuid IS NULL OR b.project_id=$2)
         AND ($3::uuid IS NULL OR b.personal_member_id=$3)
         ORDER BY a.name,b.id"
    ))
    .bind(scope.kind())
    .bind(scope.project())
    .bind(scope.personal())
    .fetch_all(&mut **tx)
    .await?;
    let grants = grants_by_binding(tx).await?;
    let mut views: Vec<BindingView> = rows
        .iter()
        .map(|row| view_from_row(row, &grants_for(&grants, row.id), purpose))
        .collect();
    if let Some(purpose) = purpose {
        views.retain(|view| view.purposes.iter().any(|value| value == purpose));
    }
    Ok(views)
}

// ---------------------------------------------------------------------------
// 写入校验
// ---------------------------------------------------------------------------

#[derive(Deserialize, ToSchema)]
pub struct BindingDraft {
    /// 预览新加入时指定智能体；`PUT` 时由路径给出。
    pub agent_id: Option<Uuid>,
    pub agent_version: Option<i32>,
    pub purposes: Option<Vec<String>>,
    pub audience: Option<Value>,
    pub resources: Option<Value>,
    pub limits: Option<Value>,
    pub status: Option<String>,
    pub expected_lock_version: Option<i64>,
    pub reason: Option<String>,
}

fn validate_purposes(values: &[String]) -> Result<Vec<String>> {
    if values.is_empty() {
        return Err(invalid("至少选择一个使用场景"));
    }
    let mut seen = BTreeSet::new();
    let mut result = Vec::new();
    for value in values {
        if !PURPOSES.contains(&value.as_str()) {
            return Err(invalid(
                "使用场景只能是 chat、delegation、workflow 或 field_edit",
            ));
        }
        if seen.insert(value.clone()) {
            result.push(value.clone());
        }
    }
    result.sort();
    Ok(result)
}

fn validate_audience(value: &Value) -> Result<()> {
    if !value.is_object() {
        return Err(invalid("可选成员应为对象"));
    }
    if let Some(roles) = value.get("project_roles") {
        let Some(roles) = roles.as_array() else {
            return Err(invalid("project_roles 应为数组"));
        };
        for role in roles {
            match role.as_str() {
                Some("owner" | "editor" | "viewer" | "guest") => {}
                _ => return Err(invalid("项目角色只能包含 owner、editor、viewer 或 guest")),
            }
        }
    }
    Ok(())
}

fn validate_resources(value: &Value) -> Result<()> {
    let Some(map) = value.as_object() else {
        return Err(invalid("资源映射应为对象"));
    };
    for (slot, entries) in map {
        if slot.trim().is_empty() || slot.chars().count() > 60 {
            return Err(invalid("资源用途标识无效"));
        }
        let Some(entries) = entries.as_array() else {
            return Err(invalid("资源用途应指向一组资源"));
        };
        for entry in entries {
            let Some(resource_type) = entry.get("type").and_then(Value::as_str) else {
                return Err(invalid("资源项缺少类型"));
            };
            if resource_type.is_empty() || resource_type.chars().count() > 60 {
                return Err(invalid("资源类型无效"));
            }
            let Some(id) = entry.get("id").and_then(Value::as_str) else {
                return Err(invalid("资源项缺少对象 ID"));
            };
            if Uuid::parse_str(id).is_err() {
                return Err(invalid("资源对象 ID 必须是 UUID"));
            }
            match entry.get("access").and_then(Value::as_str) {
                Some(access) if !access.is_empty() && access.chars().count() <= 40 => {}
                _ => return Err(invalid("资源项缺少访问级别")),
            }
        }
    }
    Ok(())
}

async fn validate_resources_exist(tx: &mut Tx, value: &Value) -> Result<()> {
    for item in resource_refs(value) {
        let exists = match item.resource_type.as_str() {
            "knowledge_base" => sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM knowledge_bases WHERE id=$1 AND tenant_id=current_tenant())",
            )
            .bind(item.resource_id)
            .fetch_one(&mut **tx)
            .await?,
            "repository" => sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM repositories WHERE id=$1 AND tenant_id=current_tenant()
                 AND deleted_at IS NULL)",
            )
            .bind(item.resource_id)
            .fetch_one(&mut **tx)
            .await?,
            _ => true,
        };
        if !exists {
            return Err(Error::detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "资源不存在或不属于当前租户",
                json!({"blockers":[{
                    "code":"resource_not_found",
                    "resource_type":item.resource_type,
                    "resource_slot":item.slot,
                    "resource_id":item.resource_id
                }]}),
            ));
        }
    }
    Ok(())
}

#[derive(FromRow)]
struct RevisionContent {
    revision: i32,
    agent_version: i32,
    purposes: Vec<String>,
    audience: Value,
    resources: Value,
    limits: Value,
    reason: String,
    revoked_at: Option<DateTime<Utc>>,
}

async fn load_revision(
    tx: &mut Tx,
    binding: Uuid,
    revision: i32,
) -> Result<Option<RevisionContent>> {
    Ok(sqlx::query_as(
        "SELECT revision,agent_version,purposes,audience,resources,limits,reason,revoked_at
         FROM agent_binding_revisions
         WHERE binding_id=$1 AND revision=$2 AND tenant_id=current_tenant()",
    )
    .bind(binding)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn latest_published_version(tx: &mut Tx, agent: Uuid) -> Result<Option<i32>> {
    Ok(sqlx::query_scalar(
        "SELECT version FROM agent_versions
         WHERE agent_id=$1 AND tenant_id=current_tenant() AND status='published'
         ORDER BY version DESC LIMIT 1",
    )
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn validate_agent_version(tx: &mut Tx, agent: Uuid, version: i32) -> Result<()> {
    let status: Option<String> = sqlx::query_scalar(
        "SELECT status FROM agent_versions WHERE agent_id=$1 AND version=$2
           AND tenant_id=current_tenant()",
    )
    .bind(agent)
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?;
    match status.as_deref() {
        Some("published") => Ok(()),
        Some(_) => Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_version_not_published",
            "所选智能体版本尚未发布或已撤销",
            json!({"blockers":[{"code":"agent_version_not_published","agent_version":version}]}),
        )),
        None => Err(invalid("所选智能体版本不存在")),
    }
}

struct AgentBrief {
    name: String,
    status: String,
    visibility: String,
    maintainer_id: Option<Uuid>,
}

async fn load_agent(tx: &mut Tx, agent: Uuid) -> Result<AgentBrief> {
    let row: Option<(String, String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT name,status,visibility,maintainer_id FROM agents
         WHERE id=$1 AND tenant_id=current_tenant()",
    )
    .bind(agent)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((name, status, visibility, maintainer_id)) = row else {
        return Err(not_found());
    };
    Ok(AgentBrief {
        name,
        status,
        visibility,
        maintainer_id,
    })
}

fn agent_discoverable(a: &Auth, brief: &AgentBrief) -> bool {
    if a.admin || brief.visibility != "private" || brief.maintainer_id == Some(a.member) {
        return true;
    }
    a.permissions
        .iter()
        .any(|permission| permission == "definitions")
}

#[derive(FromRow)]
struct BindingCore {
    id: Uuid,
    status: String,
    current_revision: i32,
    lock_version: i64,
}

async fn find_binding(tx: &mut Tx, scope: Scope, agent: Uuid) -> Result<Option<BindingCore>> {
    Ok(sqlx::query_as(
        "SELECT id,status,current_revision,lock_version FROM agent_bindings
         WHERE tenant_id=current_tenant() AND agent_id=$1 AND scope_kind=$2
           AND personal_member_id IS NOT DISTINCT FROM $3
           AND project_id IS NOT DISTINCT FROM $4
         FOR UPDATE",
    )
    .bind(agent)
    .bind(scope.kind())
    .bind(scope.personal())
    .bind(scope.project())
    .fetch_optional(&mut **tx)
    .await?)
}

struct Resolution {
    agent_name: String,
    agent_status: String,
    agent_version: i32,
    status: String,
    purposes: Vec<String>,
    audience: Value,
    resources: Value,
    limits: Value,
    reason: String,
    binding: Option<BindingCore>,
    current_revision: Option<RevisionContent>,
    changed: bool,
    changes: Vec<String>,
}

fn diff_field(changes: &mut Vec<String>, label: &str, before: &Value, after: &Value) {
    if before != after {
        changes.push(format!("{label} 已变更"));
    }
}

async fn resolve(
    tx: &mut Tx,
    scope: Scope,
    agent: Uuid,
    draft: &BindingDraft,
) -> Result<Resolution> {
    let brief = load_agent(tx, agent).await?;
    let binding = find_binding(tx, scope, agent).await?;
    let current = match &binding {
        Some(core) if core.current_revision > 0 => {
            load_revision(tx, core.id, core.current_revision).await?
        }
        _ => None,
    };
    let base_version = match draft.agent_version {
        Some(version) => version,
        None => match &current {
            Some(revision) => revision.agent_version,
            None => latest_published_version(tx, agent)
                .await?
                .ok_or_else(|| invalid("智能体还没有已发布版本"))?,
        },
    };
    validate_agent_version(tx, agent, base_version).await?;
    let purposes = validate_purposes(
        &draft
            .purposes
            .clone()
            .or_else(|| current.as_ref().map(|r| r.purposes.clone()))
            .unwrap_or_else(|| vec!["chat".to_owned()]),
    )?;
    let audience = draft
        .audience
        .clone()
        .or_else(|| current.as_ref().map(|r| r.audience.clone()))
        .unwrap_or_else(|| json!({}));
    validate_audience(&audience)?;
    let resources = draft
        .resources
        .clone()
        .or_else(|| current.as_ref().map(|r| r.resources.clone()))
        .unwrap_or_else(|| json!({}));
    validate_resources(&resources)?;
    validate_resources_exist(tx, &resources).await?;
    let limits = draft
        .limits
        .clone()
        .or_else(|| current.as_ref().map(|r| r.limits.clone()))
        .unwrap_or_else(|| json!({}));
    if !limits.is_object() {
        return Err(invalid("额度限制应为对象"));
    }
    if let Some(value) = limits.get("max_concurrent") {
        match value.as_i64() {
            Some(number) if (1..=100).contains(&number) => {}
            _ => return Err(invalid("最大并发应为 1 到 100 的整数")),
        }
    }
    let reason = draft
        .reason
        .clone()
        .or_else(|| current.as_ref().map(|r| r.reason.clone()))
        .unwrap_or_default();
    if reason.chars().count() > 500 {
        return Err(invalid("原因说明不能超过 500 个字符"));
    }
    let status = match draft.status.clone() {
        Some(status) => status,
        None => binding
            .as_ref()
            .map(|core| core.status.clone())
            .unwrap_or_else(|| "active".to_owned()),
    };
    if !matches!(status.as_str(), "active" | "paused" | "revoked") {
        return Err(invalid("授权状态只能是 active、paused 或 revoked"));
    }
    let mut changes = Vec::new();
    if let Some(revision) = &current {
        if revision.agent_version != base_version {
            changes.push(format!(
                "智能体版本 {} → {}",
                revision.agent_version, base_version
            ));
        }
        if revision.purposes != purposes {
            changes.push(format!(
                "使用场景 {} → {}",
                revision.purposes.join(","),
                purposes.join(",")
            ));
        }
        diff_field(&mut changes, "调用成员", &revision.audience, &audience);
        diff_field(&mut changes, "资源映射", &revision.resources, &resources);
        diff_field(&mut changes, "额度限制", &revision.limits, &limits);
        if revision.reason != reason {
            changes.push("授权原因已变更".to_owned());
        }
    } else {
        changes.push("新建授权修订".to_owned());
    }
    let content_changed = current.as_ref().is_none_or(|revision| {
        revision.agent_version != base_version
            || revision.purposes != purposes
            || revision.audience != audience
            || revision.resources != resources
            || revision.limits != limits
            || revision.reason != reason
    });
    let was_revoked = binding
        .as_ref()
        .is_some_and(|core| core.status == "revoked");
    let changed = match &binding {
        None => true,
        Some(core) => content_changed || was_revoked || core.status != status,
    };
    Ok(Resolution {
        agent_name: brief.name,
        agent_status: brief.status,
        agent_version: base_version,
        status,
        purposes,
        audience,
        resources,
        limits,
        reason,
        binding,
        current_revision: current,
        changed,
        changes,
    })
}

// ---------------------------------------------------------------------------
// 接口：范围绑定列表、预览和写入
// ---------------------------------------------------------------------------

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct BindingQuery {
    purpose: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct BindingPreview {
    pub binding_id: Option<Uuid>,
    pub agent_id: Uuid,
    pub agent_name: String,
    pub current_revision: i32,
    pub next_revision: i32,
    pub lock_version: i64,
    pub expected_lock_version: i64,
    pub agent_version: i32,
    pub status: String,
    pub purposes: Vec<String>,
    pub audience: Value,
    pub resources: Value,
    pub limits: Value,
    pub reason: String,
    pub capabilities: Vec<String>,
    pub effective: Vec<String>,
    pub blockers: Vec<AccessBlocker>,
    pub runnable: bool,
    pub changed: bool,
    pub changes: Vec<String>,
    pub state: Value,
}

#[derive(Serialize, ToSchema)]
pub struct BindingPutResult {
    pub request_id: Uuid,
    pub binding_id: Uuid,
    pub revision: i32,
    pub lock_version: i64,
    pub status: String,
    pub agent_version: i32,
    pub changed: bool,
}

async fn preview_result(tx: &mut Tx, agent: Uuid, resolved: &Resolution) -> Result<BindingPreview> {
    let spec: Option<Value> = sqlx::query_scalar(
        "SELECT spec FROM agent_versions WHERE agent_id=$1 AND version=$2
           AND tenant_id=current_tenant()",
    )
    .bind(agent)
    .bind(resolved.agent_version)
    .fetch_optional(&mut **tx)
    .await?;
    let declared = spec
        .as_ref()
        .map(capabilities_from_spec)
        .unwrap_or_default();
    let mut blockers = Vec::new();
    if resolved.agent_status == "disabled" {
        blockers.push(AccessBlocker::new("agent_disabled", "智能体已全局停用"));
    }
    if resolved.status == "paused" {
        blockers.push(AccessBlocker::new("binding_paused", "项目已暂停新工作"));
    }
    if resolved.status == "revoked" {
        blockers.push(AccessBlocker::new("binding_revoked", "授权已撤销"));
    }
    let grants = match &resolved.binding {
        Some(core) => grants_for(&grants_by_binding(tx).await?, core.id),
        None => Vec::new(),
    };
    let (effective, access_blockers) = evaluate_access(
        &declared,
        &resolved.purposes,
        &resolved.resources,
        &grants,
        None,
    );
    blockers.extend(access_blockers);
    let binding_id = resolved.binding.as_ref().map(|core| core.id);
    let current_revision = resolved
        .binding
        .as_ref()
        .map(|core| core.current_revision)
        .unwrap_or(0);
    let lock_version = resolved
        .binding
        .as_ref()
        .map(|core| core.lock_version)
        .unwrap_or(0);
    let next_revision = match &resolved.current_revision {
        Some(current)
            if resolved
                .binding
                .as_ref()
                .is_some_and(|core| core.status == "active")
                && resolved.status == "active"
                && current.revoked_at.is_none()
                && !resolved.changed =>
        {
            current.revision
        }
        _ => current_revision + 1,
    };
    let runnable = blockers.is_empty() && resolved.status == "active";
    let state = json!({
        "binding": resolved.binding.as_ref().map(|core| json!({
            "id": core.id, "status": core.status,
            "current_revision": core.current_revision, "lock_version": core.lock_version
        })),
        "next_revision": next_revision,
        "current_revision": current_revision,
    });
    Ok(BindingPreview {
        binding_id,
        agent_id: agent,
        agent_name: resolved.agent_name.clone(),
        current_revision,
        next_revision,
        lock_version,
        expected_lock_version: lock_version,
        agent_version: resolved.agent_version,
        status: resolved.status.clone(),
        purposes: resolved.purposes.clone(),
        audience: resolved.audience.clone(),
        resources: resolved.resources.clone(),
        limits: resolved.limits.clone(),
        reason: resolved.reason.clone(),
        capabilities: declared,
        effective,
        blockers,
        runnable,
        changed: resolved.changed,
        changes: resolved.changes.clone(),
        state,
    })
}

async fn sync_grants(
    tx: &mut Tx,
    binding: Uuid,
    resources: &Value,
    requested_by: Uuid,
) -> Result<()> {
    for item in resource_refs(resources) {
        sqlx::query(
            "INSERT INTO agent_binding_grants(tenant_id,binding_id,slot,resource_type,resource_id,
               access,status,requested_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,'pending',$6)
             ON CONFLICT(binding_id,resource_type,resource_id,access) DO UPDATE
               SET slot=EXCLUDED.slot,
                   status=CASE WHEN agent_binding_grants.status IN ('rejected','revoked')
                               THEN 'pending' ELSE agent_binding_grants.status END,
                   requested_at=CASE WHEN agent_binding_grants.status IN ('rejected','revoked')
                               THEN now() ELSE agent_binding_grants.requested_at END,
                   requested_by=CASE WHEN agent_binding_grants.status IN ('rejected','revoked')
                               THEN EXCLUDED.requested_by ELSE agent_binding_grants.requested_by END",
        )
        .bind(binding)
        .bind(&item.slot)
        .bind(&item.resource_type)
        .bind(item.resource_id)
        .bind(&item.access)
        .bind(requested_by)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// 预览加入、升级、暂停或撤销的影响。没有副作用。
async fn preview_scope(
    mut a: Auth,
    scope: Scope,
    input: BindingDraft,
) -> Result<Json<BindingPreview>> {
    authorize_scope(&mut a.tx, a.member, a.admin, scope, true).await?;
    let agent = input
        .agent_id
        .ok_or_else(|| invalid("预览加入时需要 agent_id"))?;
    let brief = load_agent(&mut a.tx, agent).await?;
    if !agent_discoverable(&a, &brief) {
        return Err(not_found());
    }
    let resolved = resolve(&mut a.tx, scope, agent, &input).await?;
    let preview = preview_result(&mut a.tx, agent, &resolved).await?;
    a.tx.commit().await?;
    Ok(Json(preview))
}

async fn put_scope(
    mut a: Auth,
    scope: Scope,
    agent: Uuid,
    input: BindingDraft,
) -> Result<Json<BindingPutResult>> {
    authorize_scope(&mut a.tx, a.member, a.admin, scope, true).await?;
    let brief = load_agent(&mut a.tx, agent).await?;
    if !agent_discoverable(&a, &brief) {
        return Err(not_found());
    }
    let resolved = resolve(&mut a.tx, scope, agent, &input).await?;
    let expected = input
        .expected_lock_version
        .ok_or_else(|| invalid("写入授权时必须提供 expected_lock_version"))?;
    let existing_lock = resolved
        .binding
        .as_ref()
        .map(|core| core.lock_version)
        .unwrap_or(0);
    if expected != existing_lock {
        let view = match &resolved.binding {
            Some(core) => {
                let rows: Vec<BindingRow> =
                    sqlx::query_as(&format!("{BINDING_SELECT} AND b.id=$1"))
                        .bind(core.id)
                        .fetch_all(&mut *a.tx)
                        .await?;
                let grants = grants_by_binding(&mut a.tx).await?;
                rows.first()
                    .map(|row| view_from_row(row, &grants_for(&grants, row.id), None))
            }
            None => None,
        };
        return Err(conflict(
            "conflict",
            "授权已被其他操作修改，请重新预览",
            json!({
                "code":"conflict",
                "lock_version": existing_lock,
                "binding": view.map(|view| json!(view)),
                "allowed_actions":["preview","retry"]
            }),
        ));
    }
    let mut created_binding = false;
    let binding_id = match &resolved.binding {
        Some(core) => core.id,
        None => {
            if resolved.status != "active" && resolved.status != "paused" {
                return Err(invalid("新授权只能以 active 或 paused 状态创建"));
            }
            created_binding = true;
            sqlx::query_scalar(
                "INSERT INTO agent_bindings(tenant_id,agent_id,scope_kind,personal_member_id,project_id,
                   status,current_revision,lock_version,created_by)
                 VALUES(current_tenant(),$1,$2,$3,$4,$5,0,0,$6) RETURNING id",
            )
            .bind(agent)
            .bind(scope.kind())
            .bind(scope.personal())
            .bind(scope.project())
            .bind(&resolved.status)
            .bind(a.member)
            .fetch_one(&mut *a.tx)
            .await?
        }
    };
    let current_revision = resolved
        .binding
        .as_ref()
        .map(|core| core.current_revision)
        .unwrap_or(0);
    let content_changed = resolved.current_revision.as_ref().is_none_or(|revision| {
        revision.agent_version != resolved.agent_version
            || revision.purposes != resolved.purposes
            || revision.audience != resolved.audience
            || revision.resources != resolved.resources
            || revision.limits != resolved.limits
            || revision.reason != resolved.reason
    });
    let was_revoked = resolved
        .binding
        .as_ref()
        .is_some_and(|core| core.status == "revoked");
    let was_paused = resolved
        .binding
        .as_ref()
        .is_some_and(|core| core.status == "paused");
    let needs_revision =
        created_binding || content_changed || (was_revoked && resolved.status == "active");
    let mut revision = current_revision;
    if needs_revision {
        revision = current_revision + 1;
        sqlx::query(
            "INSERT INTO agent_binding_revisions(tenant_id,binding_id,revision,agent_id,agent_version,
               purposes,audience,resources,limits,approved_by,reason)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        )
        .bind(binding_id)
        .bind(revision)
        .bind(agent)
        .bind(resolved.agent_version)
        .bind(&resolved.purposes)
        .bind(&resolved.audience)
        .bind(&resolved.resources)
        .bind(&resolved.limits)
        .bind(a.member)
        .bind(&resolved.reason)
        .execute(&mut *a.tx)
        .await?;
        if was_revoked {
            // 重新启用从新修订开始；旧修订保持已撤销。
        }
        sync_grants(&mut a.tx, binding_id, &resolved.resources, a.member).await?;
    }
    let status_changed = resolved
        .binding
        .as_ref()
        .is_some_and(|core| core.status != resolved.status);
    let revoked_now = resolved.status == "revoked"
        && resolved
            .binding
            .as_ref()
            .is_some_and(|core| core.status != "revoked");
    if revoked_now {
        sqlx::query(
            "UPDATE agent_binding_revisions SET revoked_at=now()
             WHERE binding_id=$1 AND revoked_at IS NULL",
        )
        .bind(binding_id)
        .execute(&mut *a.tx)
        .await?;
        // 撤权在同一事务里停止受影响的工作：排队/运行中的 Run 取消，按
        // attempt 签发的 MCP 与 Git 凭据立即撤销，未投递输入不再复活。
        let affected: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM agent_runs
             WHERE binding_id=$1 AND status IN ('queued','starting','running')
             ORDER BY id",
        )
        .bind(binding_id)
        .fetch_all(&mut *a.tx)
        .await?;
        for run_id in affected {
            super::agent_runtime::cancel_run(&mut a.tx, run_id).await?;
        }
    }
    let touch = needs_revision || status_changed || created_binding;
    let lock_version = if touch {
        existing_lock + 1
    } else {
        existing_lock
    };
    if touch || was_paused {
        sqlx::query(
            "UPDATE agent_bindings SET status=$2,current_revision=$3,lock_version=$4,updated_at=now()
             WHERE id=$1",
        )
        .bind(binding_id)
        .bind(&resolved.status)
        .bind(revision)
        .bind(lock_version)
        .execute(&mut *a.tx)
        .await?;
    }
    let request_id = a
        .finish_id(
            "agent_bindings.update",
            format!(
                "{binding_id} revision {revision} status {}",
                resolved.status
            ),
        )
        .await?;
    Ok(Json(BindingPutResult {
        request_id,
        binding_id,
        revision,
        lock_version,
        status: resolved.status,
        agent_version: resolved.agent_version,
        changed: touch,
    }))
}

// ---------------------------------------------------------------------------
// 接口：资源授权进度与决定
// ---------------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct GrantList {
    pub binding_id: Uuid,
    pub binding_status: String,
    pub current_revision: i32,
    pub grants: Vec<BindingGrantView>,
}

#[derive(Deserialize, ToSchema)]
pub struct GrantDecision {
    pub status: String,
    pub access: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub note: Option<String>,
}

async fn grant_list_for(mut a: Auth, binding: Uuid) -> Result<Json<GrantList>> {
    authorize_binding(&mut a.tx, a.member, a.admin, binding, false).await?;
    let (binding_status, revision): (String, i32) =
        sqlx::query_as("SELECT status,current_revision FROM agent_bindings WHERE id=$1")
            .bind(binding)
            .fetch_one(&mut *a.tx)
            .await?;
    let grants: Vec<BindingGrantView> = sqlx::query_as(
        "SELECT id,binding_id,slot,resource_type,resource_id,access,status,requested_by,
                requested_at,granted_by,granted_at,revoked_at,expires_at,note
         FROM agent_binding_grants WHERE binding_id=$1 ORDER BY requested_at,id",
    )
    .bind(binding)
    .fetch_all(&mut *a.tx)
    .await?;
    a.tx.commit().await?;
    Ok(Json(GrantList {
        binding_id: binding,
        binding_status,
        current_revision: revision,
        grants,
    }))
}

/// 资源所属模块的管理员资格：租户管理员，或资源自身的维护者。
async fn can_admin_resource(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    resource_type: &str,
    resource_id: Uuid,
) -> Result<bool> {
    if admin {
        return Ok(true);
    }
    match resource_type {
        "repository" => {
            let loaded = super::repository::load_repo(tx, member, false, resource_id, true).await?;
            Ok(loaded.is_some_and(|access| {
                access.role.as_deref().is_some_and(|role| {
                    crate::git::role_rank(role) >= crate::git::role_rank("admin")
                })
            }))
        }
        "knowledge_base" => {
            let edit: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                   SELECT 1 FROM knowledge_base_grants
                   WHERE knowledge_base_id=$1 AND membership_id=$2 AND access='edit'
                 ) OR EXISTS(
                   SELECT 1 FROM knowledge_bases
                   WHERE id=$1 AND created_by=$2
                 )",
            )
            .bind(resource_id)
            .bind(member)
            .fetch_one(&mut **tx)
            .await?;
            Ok(edit)
        }
        _ => Ok(false),
    }
}

#[utoipa::path(put,operation_id="agent_binding_grant_put",path="/agent-bindings/{binding}/grants/{grant}",params(("binding"=Uuid, Path),("grant"=Uuid, Path)),request_body=GrantDecision,responses((status=200,body=BindingGrantView),(status=403),(status=404),(status=409),(status=422)))]
async fn decide_grant(
    mut a: Auth,
    Path((binding, grant)): Path<(Uuid, Uuid)>,
    Json(input): Json<GrantDecision>,
) -> Result<Json<BindingGrantView>> {
    authorize_binding(&mut a.tx, a.member, a.admin, binding, false).await?;
    let row: Option<BindingGrantView> = sqlx::query_as(
        "SELECT id,binding_id,slot,resource_type,resource_id,access,status,requested_by,
                requested_at,granted_by,granted_at,revoked_at,expires_at,note
         FROM agent_binding_grants WHERE id=$1 AND binding_id=$2 FOR UPDATE",
    )
    .bind(grant)
    .bind(binding)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(row) = row else {
        return Err(not_found());
    };
    if !can_admin_resource(
        &mut a.tx,
        a.member,
        a.admin,
        &row.resource_type,
        row.resource_id,
    )
    .await?
    {
        return Err(forbidden());
    }
    if !matches!(input.status.as_str(), "granted" | "rejected" | "revoked") {
        return Err(invalid("授权决定只能是 granted、rejected 或 revoked"));
    }
    if input.status == "granted" && row.status == "revoked" {
        return Err(conflict(
            "conflict",
            "已撤销的资源授权需要重新申请后再确认",
            json!({"code":"conflict","grant":row.id,"allowed_actions":["reapply"]}),
        ));
    }
    let access = input.access.clone().unwrap_or_else(|| row.access.clone());
    if access.is_empty() || access.chars().count() > 40 {
        return Err(invalid("访问级别无效"));
    }
    if let Some(expires) = input.expires_at
        && expires <= Utc::now()
    {
        return Err(invalid("到期时间必须晚于当前时间"));
    }
    let note = input.note.unwrap_or_default();
    if note.chars().count() > 500 {
        return Err(invalid("说明不能超过 500 个字符"));
    }
    sqlx::query(
        "UPDATE agent_binding_grants
         SET status=$2,access=$3,expires_at=$4,note=$5,
             granted_by=CASE WHEN $2='granted' THEN $6 ELSE granted_by END,
             granted_at=CASE WHEN $2='granted' THEN now() ELSE granted_at END,
             revoked_at=CASE WHEN $2='revoked' THEN now() ELSE NULL END
         WHERE id=$1",
    )
    .bind(grant)
    .bind(&input.status)
    .bind(&access)
    .bind(input.expires_at)
    .bind(&note)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    let updated: BindingGrantView = sqlx::query_as(
        "SELECT id,binding_id,slot,resource_type,resource_id,access,status,requested_by,
                requested_at,granted_by,granted_at,revoked_at,expires_at,note
         FROM agent_binding_grants WHERE id=$1",
    )
    .bind(grant)
    .fetch_one(&mut *a.tx)
    .await?;
    let _ = a
        .finish(
            "agent_binding_grants.update",
            format!("{grant} {}", input.status),
        )
        .await?;
    Ok(Json(updated))
}

// ---------------------------------------------------------------------------
// 路由
// ---------------------------------------------------------------------------

pub(crate) fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(
            list_me_bindings,
            preview_me_binding,
            put_me_binding
        ))
        .routes(routes!(
            list_project_bindings,
            preview_project_binding,
            put_project_binding
        ))
        .routes(routes!(
            list_tenant_bindings,
            preview_tenant_binding,
            put_tenant_binding
        ))
        .routes(routes!(grant_list, decide_grant))
}

#[utoipa::path(get,operation_id="agent_bindings_me",path="/me/agent-bindings",params(BindingQuery),responses((status=200,body=[BindingView]),(status=403)))]
async fn list_me_bindings(
    mut a: Auth,
    Query(query): Query<BindingQuery>,
) -> Result<Json<Vec<BindingView>>> {
    let scope = Scope::Personal(a.member);
    let views = list_scope(&mut a.tx, scope, query.purpose.as_deref()).await?;
    a.tx.commit().await?;
    Ok(Json(views))
}

#[utoipa::path(post,operation_id="agent_bindings_me_preview",path="/me/agent-bindings/preview",request_body=BindingDraft,responses((status=200,body=BindingPreview),(status=403),(status=404),(status=409),(status=422)))]
async fn preview_me_binding(
    a: Auth,
    Json(input): Json<BindingDraft>,
) -> Result<Json<BindingPreview>> {
    let scope = Scope::Personal(a.member);
    preview_scope(a, scope, input).await
}

#[utoipa::path(put,operation_id="agent_bindings_me_put",path="/me/agent-bindings/{agent}",request_body=BindingDraft,responses((status=200,body=BindingPutResult),(status=403),(status=404),(status=409),(status=422)))]
async fn put_me_binding(
    a: Auth,
    Path(agent): Path<Uuid>,
    Json(input): Json<BindingDraft>,
) -> Result<Json<BindingPutResult>> {
    let scope = Scope::Personal(a.member);
    put_scope(a, scope, agent, input).await
}

#[utoipa::path(get,operation_id="agent_bindings_project",path="/projects/{project}/agent-bindings",params(("project"=Uuid, Path), BindingQuery),responses((status=200,body=[BindingView]),(status=403),(status=404)))]
async fn list_project_bindings(
    mut a: Auth,
    Path(project): Path<Uuid>,
    Query(query): Query<BindingQuery>,
) -> Result<Json<Vec<BindingView>>> {
    authorize_scope(&mut a.tx, a.member, a.admin, Scope::Project(project), false).await?;
    let views = list_scope(&mut a.tx, Scope::Project(project), query.purpose.as_deref()).await?;
    a.tx.commit().await?;
    Ok(Json(views))
}

#[utoipa::path(post,operation_id="agent_bindings_project_preview",path="/projects/{project}/agent-bindings/preview",params(("project"=Uuid, Path)),request_body=BindingDraft,responses((status=200,body=BindingPreview),(status=403),(status=404),(status=409),(status=422)))]
async fn preview_project_binding(
    a: Auth,
    Path(project): Path<Uuid>,
    Json(input): Json<BindingDraft>,
) -> Result<Json<BindingPreview>> {
    preview_scope(a, Scope::Project(project), input).await
}

#[utoipa::path(put,operation_id="agent_bindings_project_put",path="/projects/{project}/agent-bindings/{agent}",params(("project"=Uuid, Path),("agent"=Uuid, Path)),request_body=BindingDraft,responses((status=200,body=BindingPutResult),(status=403),(status=404),(status=409),(status=422)))]
async fn put_project_binding(
    a: Auth,
    Path((project, agent)): Path<(Uuid, Uuid)>,
    Json(input): Json<BindingDraft>,
) -> Result<Json<BindingPutResult>> {
    put_scope(a, Scope::Project(project), agent, input).await
}

#[utoipa::path(get,operation_id="agent_bindings_tenant",path="/tenant/agent-bindings",params(BindingQuery),responses((status=200,body=[BindingView]),(status=403)))]
async fn list_tenant_bindings(
    mut a: Auth,
    Query(query): Query<BindingQuery>,
) -> Result<Json<Vec<BindingView>>> {
    authorize_scope(&mut a.tx, a.member, a.admin, Scope::Tenant, false).await?;
    let views = list_scope(&mut a.tx, Scope::Tenant, query.purpose.as_deref()).await?;
    a.tx.commit().await?;
    Ok(Json(views))
}

#[utoipa::path(post,operation_id="agent_bindings_tenant_preview",path="/tenant/agent-bindings/preview",request_body=BindingDraft,responses((status=200,body=BindingPreview),(status=403),(status=404),(status=422)))]
async fn preview_tenant_binding(
    a: Auth,
    Json(input): Json<BindingDraft>,
) -> Result<Json<BindingPreview>> {
    preview_scope(a, Scope::Tenant, input).await
}

#[utoipa::path(put,operation_id="agent_bindings_tenant_put",path="/tenant/agent-bindings/{agent}",params(("agent"=Uuid, Path)),request_body=BindingDraft,responses((status=200,body=BindingPutResult),(status=403),(status=404),(status=409),(status=422)))]
async fn put_tenant_binding(
    a: Auth,
    Path(agent): Path<Uuid>,
    Json(input): Json<BindingDraft>,
) -> Result<Json<BindingPutResult>> {
    put_scope(a, Scope::Tenant, agent, input).await
}

#[utoipa::path(get,operation_id="agent_binding_grants",path="/agent-bindings/{binding}/grants",params(("binding"=Uuid, Path)),responses((status=200,body=GrantList),(status=403),(status=404)))]
async fn grant_list(a: Auth, Path(binding): Path<Uuid>) -> Result<Json<GrantList>> {
    grant_list_for(a, binding).await
}
