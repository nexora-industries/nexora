//! 模板职责 → 项目授权（docs/16 第 4.2、8 节）。
//!
//! 模板只声明职责要求；项目把职责分配给一条项目授权。分配前检查该授权的
//! 当前版本能否覆盖职责下所有节点的必需能力。

use super::agent_access::{AccessBlocker, BindingView, Scope, list_scope};
use super::template::TemplateDef;
use super::*;
use chrono::{DateTime, Utc};
use serde_json::json;
use std::collections::BTreeSet;

fn not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not_found", "对象不存在或无权访问")
}

fn forbidden() -> Error {
    Error::new(StatusCode::FORBIDDEN, "forbidden", "当前账号没有此权限")
}

#[derive(Serialize, ToSchema, Clone)]
pub struct RoleNodeRef {
    pub flow_key: String,
    pub flow_name: String,
    pub node_key: String,
    pub node_name: String,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct RoleAssignment {
    pub binding_id: Uuid,
    pub role_revision: i64,
    pub binding_revision: i32,
    pub agent_id: Uuid,
    pub agent_name: String,
    pub agent_version: Option<i32>,
    pub status: String,
    pub assigned_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct RoleCandidate {
    pub binding_id: Uuid,
    pub agent_id: Uuid,
    pub agent_name: String,
    pub agent_version: Option<i32>,
    pub status: String,
    pub missing: Vec<String>,
    pub runnable: bool,
    pub blockers: Vec<AccessBlocker>,
}

#[derive(sqlx::FromRow)]
struct RoleAssignmentRow {
    role_key: String,
    binding_id: Option<Uuid>,
    revision: i64,
    assigned_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct ProjectAgentRoleView {
    pub role_key: String,
    pub name: String,
    pub description: String,
    pub required_capabilities: Vec<String>,
    pub nodes: Vec<RoleNodeRef>,
    pub assignment: Option<RoleAssignment>,
    pub candidates: Vec<RoleCandidate>,
    pub blockers: Vec<AccessBlocker>,
    pub revision: i64,
}

#[derive(Serialize, ToSchema)]
pub struct ProjectAgentRoles {
    pub project_id: Uuid,
    pub template_version: i32,
    pub roles: Vec<ProjectAgentRoleView>,
}

fn requirements(def: &TemplateDef, role: &str) -> (Vec<String>, Vec<RoleNodeRef>) {
    let mut caps = BTreeSet::new();
    let mut nodes = Vec::new();
    for flow in &def.flows {
        for node in &flow.nodes {
            if node
                .executor
                .as_ref()
                .and_then(|executor| executor.role_key.as_deref())
                == Some(role)
            {
                for capability in &node.required_capabilities {
                    caps.insert(capability.clone());
                }
                nodes.push(RoleNodeRef {
                    flow_key: flow.key.clone(),
                    flow_name: flow.name.clone(),
                    node_key: node.key.clone(),
                    node_name: node.name.clone(),
                });
            }
        }
    }
    (caps.into_iter().collect(), nodes)
}

fn missing_caps(required: &[String], effective: &[String]) -> Vec<String> {
    required
        .iter()
        .filter(|capability| !effective.iter().any(|value| value == *capability))
        .cloned()
        .collect()
}

fn blocker(
    code: &str,
    message: &str,
    capability: Option<&str>,
    remedy: Option<&str>,
) -> AccessBlocker {
    AccessBlocker {
        code: code.to_owned(),
        message: message.to_owned(),
        capability: capability.map(str::to_owned),
        resource_slot: None,
        remedy: remedy.map(str::to_owned),
    }
}

async fn build(tx: &mut Tx, project: Uuid, def: &TemplateDef) -> Result<Vec<ProjectAgentRoleView>> {
    let all = list_scope(tx, Scope::Project(project), None).await?;
    let workflow: Vec<&BindingView> = all
        .iter()
        .filter(|view| view.purposes.iter().any(|purpose| purpose == "workflow"))
        .collect();
    let rows: Vec<RoleAssignmentRow> = sqlx::query_as(
        "SELECT role_key,binding_id,revision,assigned_at FROM project_agent_roles
         WHERE project_id=$1",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    let mut views = Vec::new();
    for role in &def.agent_roles {
        let (required, nodes) = requirements(def, &role.key);
        let row = rows.iter().find(|row| row.role_key == role.key);
        let assignment_view = row
            .and_then(|row| row.binding_id)
            .and_then(|binding| all.iter().find(|view| view.id == binding));
        let assignment = row.zip(assignment_view).map(|(row, view)| RoleAssignment {
            binding_id: row.binding_id.unwrap_or(view.id),
            role_revision: row.revision,
            binding_revision: view.current_revision,
            agent_id: view.agent_id,
            agent_name: view.agent_name.clone(),
            agent_version: view.agent_version,
            status: view.status.clone(),
            assigned_at: row.assigned_at,
        });
        let candidates: Vec<RoleCandidate> = workflow
            .iter()
            .map(|view| {
                let missing = missing_caps(&required, &view.effective);
                RoleCandidate {
                    binding_id: view.id,
                    agent_id: view.agent_id,
                    agent_name: view.agent_name.clone(),
                    agent_version: view.agent_version,
                    status: view.status.clone(),
                    missing: missing.clone(),
                    runnable: view.runnable && missing.is_empty(),
                    blockers: view.blockers.clone(),
                }
            })
            .collect();
        let mut blockers = Vec::new();
        match (&row, &assignment_view) {
            (None, _) => {
                blockers.push(blocker(
                    "role_unassigned",
                    "职责尚未分配给项目智能体",
                    None,
                    Some("assign_role"),
                ));
            }
            (Some(_), None) => {
                blockers.push(blocker(
                    "binding_missing",
                    "职责引用的项目授权已不存在",
                    None,
                    Some("assign_role"),
                ));
            }
            (Some(_), Some(view)) => {
                for missing in missing_caps(&required, &view.effective) {
                    blockers.push(blocker(
                        "role_capability_missing",
                        "当前授权未能覆盖该职责需要的能力",
                        Some(&missing),
                        Some("upgrade_or_reassign"),
                    ));
                }
                blockers.extend(view.blockers.clone());
            }
        }
        views.push(ProjectAgentRoleView {
            role_key: role.key.clone(),
            name: role.name.clone(),
            description: role.description.clone(),
            required_capabilities: required,
            nodes,
            assignment,
            candidates,
            blockers,
            revision: row.map(|row| row.revision).unwrap_or(0),
        });
    }
    Ok(views)
}

#[utoipa::path(get,operation_id="project_agent_roles",path="/projects/{project}/agent-roles",
  params(("project"=Uuid, Path)),
  responses((status=200,body=ProjectAgentRoles),(status=403),(status=404)))]
async fn roles_list(mut a: Auth, Path(project): Path<Uuid>) -> Result<Json<ProjectAgentRoles>> {
    let loaded = super::project::load(&mut a.tx, a.member, a.admin, project)
        .await?
        .ok_or_else(not_found)?;
    let roles = build(&mut a.tx, project, &loaded.def).await?;
    let template_version = loaded.row.template_version;
    a.tx.commit().await?;
    Ok(Json(ProjectAgentRoles {
        project_id: project,
        template_version,
        roles,
    }))
}

#[derive(Deserialize, ToSchema)]
pub struct RoleAssignInput {
    pub binding_id: Uuid,
    /// 提交的模板版本必须与项目当前模板版本一致。
    #[serde(default)]
    pub template_version: Option<i32>,
    /// 预期职责修订号；首次分配为 0。
    #[serde(default)]
    pub expected_revision: i64,
    #[serde(default)]
    pub reason: String,
}

#[derive(Serialize, ToSchema)]
pub struct RoleAssigned {
    pub request_id: Uuid,
    pub role_key: String,
    pub binding_id: Uuid,
    pub revision: i64,
    pub template_version: i32,
}

#[utoipa::path(put,operation_id="project_agent_role_assign",path="/projects/{project}/agent-roles/{role}",
  params(("project"=Uuid, Path),("role"=String, Path)),request_body=RoleAssignInput,
  responses((status=200,body=RoleAssigned),(status=403),(status=404),(status=409),(status=422)))]
async fn role_assign(
    mut a: Auth,
    Path((project, role_key)): Path<(Uuid, String)>,
    Json(input): Json<RoleAssignInput>,
) -> Result<Json<RoleAssigned>> {
    let loaded = super::project::load(&mut a.tx, a.member, a.admin, project)
        .await?
        .ok_or_else(not_found)?;
    if !(a.admin || loaded.role == "owner") {
        return Err(forbidden());
    }
    if !loaded
        .def
        .agent_roles
        .iter()
        .any(|role| role.key == role_key)
    {
        return Err(not_found());
    }
    if input
        .template_version
        .is_some_and(|version| version != loaded.row.template_version)
    {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "项目模板版本已变化，请重新读取职责要求",
            json!({"code":"conflict","template_version":loaded.row.template_version}),
        ));
    }
    let current: Option<(Option<Uuid>, i64)> = sqlx::query_as(
        "SELECT binding_id,revision FROM project_agent_roles
         WHERE project_id=$1 AND role_key=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(&role_key)
    .fetch_optional(&mut *a.tx)
    .await?;
    let current_revision = current.as_ref().map(|(_, revision)| *revision).unwrap_or(0);
    if input.expected_revision != current_revision {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "职责分配已被其他操作修改，请重新读取",
            json!({"code":"conflict","revision":current_revision}),
        ));
    }
    let views = list_scope(&mut a.tx, Scope::Project(project), None).await?;
    let Some(view) = views.iter().find(|view| view.id == input.binding_id) else {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "只能把职责分配给同项目的授权",
            json!({"blockers":[{"code":"binding_not_in_project"}]}),
        ));
    };
    let (required, _) = requirements(&loaded.def, &role_key);
    let mut blockers = Vec::new();
    if !view.purposes.iter().any(|purpose| purpose == "workflow") {
        blockers.push(blocker(
            "purpose_not_allowed",
            "该授权未开放流程执行用途",
            None,
            Some("enable_workflow_purpose"),
        ));
    }
    for missing in missing_caps(&required, &view.effective) {
        blockers.push(blocker(
            "role_capability_missing",
            "该授权的当前版本不能覆盖职责要求",
            Some(&missing),
            Some("upgrade_or_reassign"),
        ));
    }
    // 只把与职责必需能力相关的阻塞计入；绑定声明但本职责用不到的能力暂缺
    // 资源映射，不应阻止这份职责的分配。
    blockers.extend(
        view.blockers
            .iter()
            .filter(|blocker| {
                blocker
                    .capability
                    .as_deref()
                    .is_none_or(|capability| required.iter().any(|value| value == capability))
            })
            .cloned(),
    );
    if !blockers.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "role_not_runnable",
            "所选项目授权当前不能承担这一职责",
            json!({"blockers":blockers,"binding":{"id":view.id,"agent_version":view.agent_version}}),
        ));
    }
    let template_version_id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM template_versions WHERE template_id=$1 AND version=$2")
            .bind(loaded.row.template_id)
            .bind(loaded.row.template_version)
            .fetch_optional(&mut *a.tx)
            .await?;
    let revision = current_revision + 1;
    sqlx::query(
        "INSERT INTO project_agent_roles(tenant_id,project_id,template_version_id,role_key,
           binding_id,revision,assigned_by,assigned_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,now())
         ON CONFLICT(project_id,role_key) DO UPDATE SET
           binding_id=EXCLUDED.binding_id,template_version_id=EXCLUDED.template_version_id,
           revision=project_agent_roles.revision+1,assigned_by=EXCLUDED.assigned_by,
           assigned_at=now(),updated_at=now()",
    )
    .bind(project)
    .bind(template_version_id)
    .bind(&role_key)
    .bind(input.binding_id)
    .bind(revision)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    let reason = input.reason.trim();
    let request_id = a
        .finish_id(
            "projects.agent_role.assign",
            format!("{project}/{role_key} {} {reason}", input.binding_id),
        )
        .await?;
    Ok(Json(RoleAssigned {
        request_id,
        role_key,
        binding_id: input.binding_id,
        revision,
        template_version: loaded.row.template_version,
    }))
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
pub struct InstanceAgentRoleView {
    pub role_key: String,
    pub assignment_no: i32,
    pub binding_id: Uuid,
    pub binding_revision: i32,
    pub agent_id: Uuid,
    pub agent_name: String,
    pub agent_version: i32,
    pub reason: String,
    pub assigned_by: Option<Uuid>,
    pub assigned_at: Option<DateTime<Utc>>,
    pub binding_status: String,
}

#[derive(Serialize, ToSchema)]
pub struct InstanceAgentRoles {
    pub instance_id: Uuid,
    pub project_id: Uuid,
    pub status: String,
    pub roles: Vec<InstanceAgentRoleView>,
}

#[utoipa::path(get,operation_id="flow_instance_agent_roles",
  path="/flow-instances/{instance}/agent-roles",params(("instance"=Uuid, Path)),
  responses((status=200,body=InstanceAgentRoles),(status=403),(status=404)))]
async fn instance_roles(
    mut a: Auth,
    Path(instance): Path<Uuid>,
) -> Result<Json<InstanceAgentRoles>> {
    let row: Option<(Uuid, String)> =
        sqlx::query_as("SELECT project_id,status FROM flow_instances WHERE id=$1")
            .bind(instance)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((project, status)) = row else {
        return Err(not_found());
    };
    super::project::load(&mut a.tx, a.member, a.admin, project)
        .await?
        .ok_or_else(not_found)?;
    let roles: Vec<InstanceAgentRoleView> = sqlx::query_as(
        "SELECT iar.role_key,iar.assignment_no,iar.binding_id,iar.binding_revision,
                br.agent_id,a.name AS agent_name,br.agent_version,iar.reason,iar.assigned_by,
                iar.assigned_at,b.status AS binding_status
         FROM instance_agent_roles iar
         JOIN agent_binding_revisions br ON br.tenant_id=iar.tenant_id
           AND br.binding_id=iar.binding_id AND br.revision=iar.binding_revision
         JOIN agents a ON a.id=br.agent_id AND a.tenant_id=br.tenant_id
         JOIN agent_bindings b ON b.id=iar.binding_id AND b.tenant_id=iar.tenant_id
         WHERE iar.instance_id=$1
           AND iar.assignment_no=(SELECT max(x.assignment_no) FROM instance_agent_roles x
             WHERE x.instance_id=iar.instance_id AND x.role_key=iar.role_key)
         ORDER BY iar.role_key",
    )
    .bind(instance)
    .fetch_all(&mut *a.tx)
    .await?;
    a.tx.commit().await?;
    Ok(Json(InstanceAgentRoles {
        instance_id: instance,
        project_id: project,
        status,
        roles,
    }))
}

/// 从实例冻结的流程定义读取职责是否被引用及其节点必需能力。
fn instance_role_requirements(definition: &Value, role_key: &str) -> (bool, Vec<String>) {
    let mut found = false;
    let mut capabilities = Vec::new();
    if let Some(nodes) = definition.get("nodes").and_then(Value::as_array) {
        for node in nodes {
            if node
                .get("executor")
                .and_then(|executor| executor.get("role_key"))
                .and_then(Value::as_str)
                == Some(role_key)
            {
                found = true;
                if let Some(items) = node.get("required_capabilities").and_then(Value::as_array) {
                    for capability in items.iter().filter_map(Value::as_str) {
                        if !capabilities.iter().any(|value| value == capability) {
                            capabilities.push(capability.to_owned());
                        }
                    }
                }
            }
        }
    }
    (found, capabilities)
}

#[derive(Deserialize, ToSchema)]
pub struct InstanceRoleReassign {
    pub binding_id: Uuid,
    #[serde(default)]
    pub expected_assignment_no: i32,
    #[serde(default)]
    pub reason: String,
}

#[derive(Serialize, ToSchema)]
pub struct InstanceRoleReassigned {
    pub request_id: Uuid,
    pub instance_id: Uuid,
    pub role_key: String,
    pub assignment_no: i32,
    pub binding_id: Uuid,
    pub binding_revision: i32,
    pub agent_version: i32,
}

#[utoipa::path(post,operation_id="flow_instance_agent_role_reassign",
  path="/flow-instances/{instance}/agent-roles/{role}/reassign",
  params(("instance"=Uuid, Path),("role"=String, Path)),request_body=InstanceRoleReassign,
  responses((status=200,body=InstanceRoleReassigned),(status=403),(status=404),(status=409),(status=422)))]
async fn instance_reassign(
    mut a: Auth,
    Path((instance, role_key)): Path<(Uuid, String)>,
    Json(input): Json<InstanceRoleReassign>,
) -> Result<Json<InstanceRoleReassigned>> {
    let row: Option<(Uuid, String, Value)> =
        sqlx::query_as("SELECT project_id,status,definition FROM flow_instances WHERE id=$1")
            .bind(instance)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((project, status, definition)) = row else {
        return Err(not_found());
    };
    let loaded = super::project::load(&mut a.tx, a.member, a.admin, project)
        .await?
        .ok_or_else(not_found)?;
    if !(a.admin || loaded.role == "owner") {
        return Err(forbidden());
    }
    if status != "running" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "流程实例已结束，不能再重新分配职责",
        ));
    }
    let reason = input.reason.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err(Error::invalid("重新分配职责必须写明原因，最多 500 个字符"));
    }
    let (exists, required) = instance_role_requirements(&definition, &role_key);
    if !exists {
        return Err(not_found());
    }
    let current: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(assignment_no),0) FROM instance_agent_roles
         WHERE instance_id=$1 AND role_key=$2",
    )
    .bind(instance)
    .bind(&role_key)
    .fetch_one(&mut *a.tx)
    .await?;
    if current != input.expected_assignment_no {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "职责分配已被其他操作修改，请重新读取",
            json!({"code":"conflict","assignment_no":current}),
        ));
    }
    let views = list_scope(&mut a.tx, Scope::Project(project), None).await?;
    let Some(view) = views.iter().find(|view| view.id == input.binding_id) else {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "只能把职责重新分配给同项目的授权",
            json!({"blockers":[{"code":"binding_not_in_project"}]}),
        ));
    };
    let mut blockers = Vec::new();
    if !view.purposes.iter().any(|purpose| purpose == "workflow") {
        blockers.push(blocker(
            "purpose_not_allowed",
            "该授权未开放流程执行用途",
            None,
            Some("enable_workflow_purpose"),
        ));
    }
    for missing in missing_caps(&required, &view.effective) {
        blockers.push(blocker(
            "role_capability_missing",
            "该授权的当前版本不能覆盖职责要求",
            Some(&missing),
            Some("upgrade_or_reassign"),
        ));
    }
    blockers.extend(
        view.blockers
            .iter()
            .filter(|blocker| {
                blocker
                    .capability
                    .as_deref()
                    .is_none_or(|capability| required.iter().any(|value| value == capability))
            })
            .cloned(),
    );
    if !blockers.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "role_not_runnable",
            "所选项目授权当前不能承担这一职责",
            json!({"blockers":blockers,"binding":{"id":view.id,"agent_version":view.agent_version}}),
        ));
    }
    let assignment_no = current + 1;
    sqlx::query(
        "INSERT INTO instance_agent_roles(tenant_id,instance_id,role_key,assignment_no,
           binding_id,binding_revision,reason,assigned_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(instance)
    .bind(&role_key)
    .bind(assignment_no)
    .bind(input.binding_id)
    .bind(view.current_revision)
    .bind(reason)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id(
            "flow_instances.agent_role.reassign",
            format!(
                "{instance}/{role_key} a{assignment_no} {}",
                input.binding_id
            ),
        )
        .await?;
    Ok(Json(InstanceRoleReassigned {
        request_id,
        instance_id: instance,
        role_key,
        assignment_no,
        binding_id: input.binding_id,
        binding_revision: view.current_revision,
        agent_version: view.agent_version.unwrap_or(0),
    }))
}

pub(crate) fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(roles_list))
        .routes(routes!(role_assign))
        .routes(routes!(instance_roles))
        .routes(routes!(instance_reassign))
}
