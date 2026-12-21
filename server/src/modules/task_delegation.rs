//! Explicit delegation of a human workflow task to a project-enabled agent.
//!
//! A delegation owns a run-local snapshot of the delegator's project directory.
//! The model must call the run-scoped `complete_task` MCP tool; terminal model
//! output alone never advances the workflow.

use super::agent::AgentDef;
use super::project::load;
use super::workflow::{TaskActionInput, delegation_task_context, perform_task_completion};
use super::*;
use axum::extract::Query;
use axum::http::{HeaderMap, StatusCode};
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use sqlx::PgPool;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(delegation_options))
        .routes(routes!(delegation_create))
        .routes(routes!(delegation_cancel))
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
pub(crate) struct DelegationView {
    pub id: Uuid,
    pub task_id: Uuid,
    pub agent_id: Uuid,
    pub agent_name: String,
    pub agent_run_id: Option<Uuid>,
    pub status: String,
    pub completion_action: String,
    pub instruction: String,
    pub result: Value,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

const DELEGATION_SELECT: &str = "SELECT d.id,d.task_id,d.agent_id,a.name agent_name,
       d.agent_run_id,d.status,d.completion_action,d.instruction,d.result,d.error,
       d.created_at,d.finished_at
     FROM task_delegations d JOIN agents a ON a.id=d.agent_id";

pub(crate) async fn latest_for_task(tx: &mut Tx, task_id: Uuid) -> Result<Option<DelegationView>> {
    Ok(sqlx::query_as(&format!(
        "{DELEGATION_SELECT} WHERE d.task_id=$1 ORDER BY d.created_at DESC,d.id DESC LIMIT 1"
    ))
    .bind(task_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn delegation_by_id(tx: &mut Tx, id: Uuid) -> Result<DelegationView> {
    Ok(
        sqlx::query_as(&format!("{DELEGATION_SELECT} WHERE d.id=$1"))
            .bind(id)
            .fetch_one(&mut **tx)
            .await?,
    )
}

async fn idempotent_existing(
    tx: &mut Tx,
    member: Uuid,
    task_id: Uuid,
    key: &str,
    request_hash: &str,
) -> Result<Option<DelegationView>> {
    let existing: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT id,request_hash FROM task_delegations
         WHERE delegated_by=$1 AND task_id=$2 AND idempotency_key=$3",
    )
    .bind(member)
    .bind(task_id)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((id, hash)) = existing else {
        return Ok(None);
    };
    if hash != request_hash {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "相同幂等键的委托内容不一致",
        ));
    }
    delegation_by_id(tx, id).await.map(Some)
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
struct DelegationAgentOption {
    id: Uuid,
    name: String,
    description: String,
    version: i32,
    binding_id: Uuid,
    binding_revision: i32,
    runnable: bool,
    required: Vec<String>,
    effective: Vec<String>,
    missing: Vec<String>,
    blockers: Vec<super::agent_access::AccessBlocker>,
}

#[derive(Serialize, ToSchema)]
struct DelegationOptions {
    can_delegate: bool,
    completion_action: String,
    task_version: i32,
    record_revision: i32,
    required_capabilities: Vec<String>,
    agents: Vec<DelegationAgentOption>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct DelegationOptionsQuery {
    record_id: Uuid,
}

#[utoipa::path(get,path="/projects/{id}/tasks/{task}/delegation-options",params(DelegationOptionsQuery),responses((status=200,body=DelegationOptions),(status=403),(status=404),(status=409)))]
async fn delegation_options(
    mut a: Auth,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    Query(query): Query<DelegationOptionsQuery>,
) -> Result<Json<DelegationOptions>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let context = delegation_task_context(
        &mut a.tx,
        &loaded,
        project_id,
        task_id,
        query.record_id,
        a.member,
        a.admin,
    )
    .await?;
    // 候选来自项目授权（purpose=delegation），并汇报与真实执行同一来源的
    // 能力解释与阻塞原因；不再从 project_agents 推导可用性。
    let views = super::agent_access::list_scope(
        &mut a.tx,
        super::agent_access::Scope::Project(project_id),
        Some("delegation"),
    )
    .await?;
    let member = a.member;
    let role = loaded.role.clone();
    let mut agents = Vec::new();
    for view in &views {
        if !super::agent_access::audience_allows(&view.audience, &role, member) {
            continue;
        }
        let missing: Vec<String> = context
            .required_capabilities
            .iter()
            .filter(|capability| !view.effective.contains(capability))
            .cloned()
            .collect();
        let mut blockers = view.blockers.clone();
        for capability in &missing {
            blockers.push(super::agent_access::AccessBlocker {
                code: "delegation_capability_missing".into(),
                message: "本次任务需要这项能力".into(),
                capability: Some(capability.clone()),
                resource_slot: None,
                remedy: Some("request_resource_grant".into()),
            });
        }
        agents.push(DelegationAgentOption {
            id: view.agent_id,
            name: view.agent_name.clone(),
            description: view.agent_description.clone(),
            version: view.agent_version.unwrap_or(0),
            binding_id: view.id,
            binding_revision: view.current_revision,
            runnable: view.runnable && missing.is_empty(),
            required: context.required_capabilities.clone(),
            effective: view.effective.clone(),
            missing,
            blockers,
        });
    }
    let can_delegate = agents.iter().any(|agent| agent.runnable);
    Ok(Json(DelegationOptions {
        can_delegate,
        completion_action: context.completion_action,
        task_version: context.task_version,
        record_revision: context.record_revision,
        required_capabilities: context.required_capabilities,
        agents,
    }))
}

#[derive(Deserialize, Serialize, ToSchema)]
struct DelegationInput {
    /// 旧入口的智能体标识；由服务端解析为当前项目授权。
    #[serde(default)]
    agent_id: Option<Uuid>,
    /// 明确选择项目授权；与 agent_id 至少提供一个。
    #[serde(default)]
    binding_id: Option<Uuid>,
    /// 预览时的授权修订，提交时再次核对。
    #[serde(default)]
    expected_binding_revision: Option<i32>,
    record_id: Uuid,
    expected_task_version: i32,
    expected_record_revision: i32,
    #[serde(default)]
    instruction: String,
    #[serde(default)]
    repository_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
struct DelegationCreated {
    request_id: Uuid,
    delegation: DelegationView,
}

fn runtime_toolbox() -> Vec<nexora_agent_protocol::ToolBinding> {
    use nexora_agent_protocol::{ToolBinding, ToolLocation, ToolPolicy};
    let local = |name: &str, read_only: bool| ToolBinding {
        name: name.into(),
        location: ToolLocation::Container,
        policy: ToolPolicy {
            read_only,
            requires_approval: false,
            max_calls: None,
        },
        config: None,
    };
    vec![
        local("bash", false),
        local("edit", false),
        local("write", false),
        local("read", true),
        local("task_list", true),
        local("task_output", true),
        local("task_stop", false),
    ]
}

const DELEGATION_SYSTEM_PROMPT: &str = "你是受委托办理流程任务的智能体。请直接完成当前任务，不要只提供建议。\n业务副作用使用已授权 MCP 工具；代码仓库使用 bash + Git，严格按任务包中的 clone_url、directory、base_commit 和 work_branch 克隆、修改、提交与推送，不得操作其他仓库或引用。运行时已配置凭据和提交审计钩子。\n工作空间来自委托人在当前项目的个人目录，只能访问本次授权内容，不得越权或编造执行结果。\n完成实际工作后，必须调用 mcp__nexora__complete_task：action 使用任务包给定的 completion_action，summary 说明成果和办理结果。只有工具返回 success=true，才能声明成果核验、草稿 PR 和流程推进均已成功。\n调用失败或条件不足时如实报告，不得伪造成功、要求他人代为提交，也不得操作其他任务。";

#[utoipa::path(post,path="/projects/{id}/tasks/{task}/delegations",request_body=DelegationInput,responses((status=202,body=DelegationCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn delegation_create(
    mut a: Auth,
    State(app): State<App>,
    Path((project_id, task_id)): Path<(Uuid, Uuid)>,
    headers: HeaderMap,
    Json(input): Json<DelegationInput>,
) -> Result<(StatusCode, Json<DelegationCreated>)> {
    a = a.require("projects").await?;
    if input.instruction.chars().count() > 4000 {
        return Err(Error::invalid("补充要求不能超过 4000 个字符"));
    }
    let idempotency_key = headers
        .get("Idempotency-Key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let request_hash = serde_json::to_string(&input).unwrap_or_default();
    if let Some(key) = idempotency_key.as_deref() {
        if let Some(delegation) =
            idempotent_existing(&mut a.tx, a.member, task_id, key, &request_hash).await?
        {
            let request_id = a.request_id();
            a.tx.commit().await?;
            return Ok((
                StatusCode::ACCEPTED,
                Json(DelegationCreated {
                    request_id,
                    delegation,
                }),
            ));
        }
    }
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.row.archived {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
        ));
    }
    // Serialize creation with other delegations and task completion. Besides
    // freezing a coherent task version, this lets a concurrent retry replay
    // the original result instead of surfacing a unique-index violation.
    sqlx::query("SELECT id FROM tasks WHERE id=$1 AND project_id=$2 FOR UPDATE")
        .bind(task_id)
        .bind(project_id)
        .fetch_optional(&mut *a.tx)
        .await?;
    if let Some(key) = idempotency_key.as_deref() {
        if let Some(delegation) =
            idempotent_existing(&mut a.tx, a.member, task_id, key, &request_hash).await?
        {
            let request_id = a.request_id();
            a.tx.commit().await?;
            return Ok((
                StatusCode::ACCEPTED,
                Json(DelegationCreated {
                    request_id,
                    delegation,
                }),
            ));
        }
    }
    let context = delegation_task_context(
        &mut a.tx,
        &loaded,
        project_id,
        task_id,
        input.record_id,
        a.member,
        a.admin,
    )
    .await?;
    if context.task_version != input.expected_task_version
        || context.record_revision != input.expected_record_revision
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "任务或记录已变化，请刷新后重试",
        ));
    }
    let active: Option<i64> = sqlx::query_scalar(
        "SELECT count(*) FROM task_delegations
         WHERE task_id=$1 AND status IN ('queued','running','waiting_action')",
    )
    .bind(task_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if active.unwrap_or(0) > 0 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "该任务已有进行中的委托",
        ));
    }
    if let Some(repository_id) = input.repository_id {
        let linked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project_repositories WHERE project_id=$1 AND repository_id=$2)",
        )
        .bind(project_id)
        .bind(repository_id)
        .fetch_one(&mut *a.tx)
        .await?;
        let access =
            super::repository::load_repo(&mut a.tx, a.member, a.admin, repository_id, false)
                .await?;
        if !linked || !access.is_some_and(|access| access.can_read()) {
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "无权使用该仓库",
            ));
        }
    }
    // 以项目授权（binding）为准解析本次委托的智能体、版本与可用能力。
    let requested_binding: Option<Uuid> = match input.binding_id {
        Some(binding) => Some(binding),
        None => match input.agent_id {
            Some(agent) => {
                sqlx::query_scalar(
                    "SELECT id FROM agent_bindings
                     WHERE tenant_id=current_tenant() AND scope_kind='project'
                       AND project_id=$1 AND agent_id=$2",
                )
                .bind(project_id)
                .bind(agent)
                .fetch_optional(&mut *a.tx)
                .await?
            }
            None => None,
        },
    };
    let Some(binding_id) = requested_binding else {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_not_authorized",
            "该智能体尚未在当前项目获得可委托的授权",
            json!({
                "blockers":[{"code":"binding_missing","remedy":"assign_agent_binding"}],
                "allowed_actions":["configure_agent_binding"]
            }),
        ));
    };
    let binding: Option<(String, i32, Uuid)> = sqlx::query_as(
        "SELECT status,current_revision,agent_id FROM agent_bindings
         WHERE id=$1 AND project_id=$2 AND scope_kind='project'
           AND tenant_id=current_tenant()",
    )
    .bind(binding_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((binding_status, binding_revision, agent_id)) = binding else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "项目授权不存在",
        ));
    };
    if binding_status != "active" {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "delegation_not_runnable",
            "项目授权当前不能用于新的委托",
            json!({"blockers":[{"code":format!("binding_{binding_status}"),"remedy":"resume_binding"}],
                   "binding_id":binding_id,"binding_revision":binding_revision}),
        ));
    }
    if let Some(expected) = input.expected_binding_revision
        && expected != binding_revision
    {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "授权已更新，请重新预览委托",
            json!({"binding_id":binding_id,"binding_revision":binding_revision,
                   "allowed_actions":["preview","retry"]}),
        ));
    }
    let revision_row: Option<(i32, Value)> = sqlx::query_as(
        "SELECT agent_version,audience FROM agent_binding_revisions
         WHERE binding_id=$1 AND revision=$2 AND revoked_at IS NULL",
    )
    .bind(binding_id)
    .bind(binding_revision)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((agent_version, audience)) = revision_row else {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "delegation_not_runnable",
            "授权修订不存在或已撤销",
            json!({"blockers":[{"code":"binding_revision_revoked"}],"binding_id":binding_id}),
        ));
    };
    if !super::agent_access::audience_allows(&audience, &loaded.role, a.member) {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前成员不在该授权允许调用的范围内",
        ));
    }
    let (effective, blocking) = super::agent_access::binding_revision_effective(
        &mut a.tx,
        binding_id,
        binding_revision,
        "delegation",
    )
    .await?;
    let mut blockers = blocking;
    for capability in &context.required_capabilities {
        if !effective.iter().any(|value| value == capability) {
            blockers.push(super::agent_access::AccessBlocker {
                code: "delegation_capability_missing".into(),
                message: "本次任务需要这项能力".into(),
                capability: Some(capability.clone()),
                resource_slot: None,
                remedy: Some("request_resource_grant".into()),
            });
        }
    }
    if !blockers.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "delegation_not_runnable",
            "当前授权不能满足本次任务要求",
            json!({
                "binding_id":binding_id,
                "binding_revision":binding_revision,
                "required":context.required_capabilities,
                "effective":effective,
                "blockers":blockers,
                "allowed_actions":["request_resource_grant","upgrade_binding"]
            }),
        ));
    }
    let agent: Option<(String, Value, bool)> = sqlx::query_as(
        "SELECT a.name,av.snapshot,(a.active AND a.status='active' AND av.status='published')
         FROM agents a JOIN agent_versions av ON av.agent_id=a.id AND av.version=$2
         WHERE a.id=$1",
    )
    .bind(agent_id)
    .bind(agent_version)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((agent_name, draft, agent_active)) = agent else {
        return Err(Error::invalid("智能体或授权版本不存在、已停用"));
    };
    if !agent_active {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "delegation_not_runnable",
            "智能体或其授权版本已停用",
            json!({"blockers":[{"code":"agent_version_not_published"}],
                   "binding_id":binding_id,"binding_revision":binding_revision}),
        ));
    }
    let def: AgentDef =
        serde_json::from_value(draft).map_err(|_| Error::invalid("智能体定义无法解析"))?;
    let mut granted_def = def.clone();
    let mut selected_grants = def.effective_repository_grants();
    if let Some(repository_id) = input.repository_id {
        let Some(grant) = selected_grants
            .iter()
            .find(|grant| grant.repository_id == repository_id)
            .cloned()
        else {
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "所选智能体未声明该仓库，不能借委托扩大权限",
            ));
        };
        selected_grants = vec![grant];
    }
    granted_def.repository_grants = selected_grants;
    granted_def.repositories = granted_def
        .repository_grants
        .iter()
        .map(|grant| grant.repository_id)
        .collect();
    let repository_grants = super::agent::freeze_repository_grants(
        &mut a.tx,
        a.member,
        a.admin,
        &granted_def,
        app.git_root(),
        &super::agent_runtime::agent_git_http_base(),
    )
    .await?;
    let Some(model_id) = def.model_id else {
        return Err(Error::invalid("智能体未选择模型"));
    };
    let model: Option<(String, bool)> = sqlx::query_as(
        "SELECT m.name,(m.active AND p.active) FROM models m
         JOIN providers p ON p.id=m.provider_id WHERE m.id=$1",
    )
    .bind(model_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((model_name, true)) = model else {
        return Err(Error::invalid("模型或供应商不存在、已停用"));
    };
    let actor_name = a.profile_name().to_owned();
    let root_id =
        super::workspace::ensure_delegation_user_root(&mut a.tx, project_id, a.member, &actor_name)
            .await?;
    let delegation_id = Uuid::new_v4();
    let mut snapshot = context.input_snapshot.clone();
    snapshot["completion_action"] = Value::String(context.completion_action.clone());
    snapshot["instruction"] = Value::String(input.instruction.trim().to_owned());
    snapshot["workspace"] = json!({
        "root_id": root_id,
        "owner": "delegator",
        "snapshot": "run_local",
    });
    if let Some(repository_id) = input.repository_id {
        snapshot["repository_id"] = Value::String(repository_id.to_string());
    }
    snapshot["repositories"] = repository_grants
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
        })
        .collect();
    sqlx::query(
        "INSERT INTO task_delegations(id,tenant_id,project_id,task_id,record_id,delegated_by,
           agent_id,agent_version,workspace_root_id,workspace_snapshot_id,completion_action,
           instruction,input_snapshot,expected_task_version,expected_record_revision,
           idempotency_key,request_hash)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$8::text,$9,$10,$11,$12,$13,$14,$15)",
    )
    .bind(delegation_id)
    .bind(project_id)
    .bind(task_id)
    .bind(input.record_id)
    .bind(a.member)
    .bind(agent_id)
    .bind(agent_version)
    .bind(root_id)
    .bind(&context.completion_action)
    .bind(input.instruction.trim())
    .bind(&snapshot)
    .bind(context.task_version)
    .bind(context.record_revision)
    .bind(idempotency_key.as_deref())
    .bind(&request_hash)
    .execute(&mut *a.tx)
    .await?;

    let system_prompt = if def.prompt.trim().is_empty() {
        DELEGATION_SYSTEM_PROMPT.to_owned()
    } else {
        format!(
            "{DELEGATION_SYSTEM_PROMPT}\n\n所选智能体要求：\n{}",
            def.prompt
        )
    };
    let mut mcp = super::agent_runtime::manager_mcp_server();
    mcp.required = true;
    mcp.enabled_tools = ["read_record", "complete_task"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let spec = nexora_agent_protocol::RunSpec {
        system_prompt,
        model: nexora_agent_protocol::ModelBinding {
            model_id,
            display_name: model_name,
        },
        environment: nexora_agent_protocol::EnvironmentBinding::WorkspaceSnapshot {
            snapshot_id: root_id.to_string(),
            workspace_name: Some("委托人项目目录".into()),
        },
        toolbox: runtime_toolbox(),
        mcp_servers: vec![mcp],
        context: nexora_agent_protocol::ContextPolicy {
            max_context_chars: 120_000,
            output_reserve_chars: 8_192,
        },
        limits: nexora_agent_protocol::RunLimits {
            max_tokens: def.limits.max_tokens.map(i64::from),
            max_cost: def.limits.max_cost,
        },
        output: nexora_agent_protocol::OutputSpec::default(),
    };
    let task_packet = serde_json::to_string_pretty(&snapshot).unwrap_or_default();
    let input_text = format!("当前任务包：\n{task_packet}\n\n请直接办理，完成后调用完成工具。");
    let agent_run_id = super::agent_runtime::create_task_delegation_run(
        &mut a.tx,
        delegation_id,
        &format!("委托 · {agent_name}"),
        a.member,
        &input_text,
        &spec,
        &json!({
            "records": [{"record_id":input.record_id,"revision":context.record_revision}],
            "task_id": task_id,
            "task_version": context.task_version,
            "agent_id": agent_id,
            "agent_version": agent_version.to_string(),
            "agent_name": agent_name,
            "repository_grants": repository_grants,
        }),
    )
    .await?;
    let effective_scope = json!({
        "scenario": "delegation",
        "task_id": task_id,
        "task_version": context.task_version,
        "completion_action": context.completion_action,
        "workspace_root_id": root_id,
        "required_capabilities": context.required_capabilities,
        "effective": effective,
        "binding_id": binding_id,
        "binding_revision": binding_revision,
    });
    sqlx::query(
        "UPDATE agent_runs SET scenario='delegation',agent_id=$2,agent_version=$3,project_id=$4,
           requested_by=$5,effective_scope=$6,binding_id=$7,binding_revision=$8 WHERE id=$1",
    )
    .bind(agent_run_id)
    .bind(agent_id)
    .bind(agent_version)
    .bind(project_id)
    .bind(a.member)
    .bind(&effective_scope)
    .bind(binding_id)
    .bind(binding_revision)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE agent_threads SET binding_id=$2,binding_revision=$3,kind='task'
         WHERE id=(SELECT thread_id FROM agent_runs WHERE id=$1)",
    )
    .bind(agent_run_id)
    .bind(binding_id)
    .bind(binding_revision)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE task_delegations SET agent_run_id=$1 WHERE id=$2")
        .bind(agent_run_id)
        .bind(delegation_id)
        .execute(&mut *a.tx)
        .await?;
    let delegation = delegation_by_id(&mut a.tx, delegation_id).await?;
    let request_id = a
        .finish_id(
            "tasks.delegate",
            format!("{project_id}/{task_id}/{delegation_id}"),
        )
        .await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(DelegationCreated {
            request_id,
            delegation,
        }),
    ))
}

#[utoipa::path(post,path="/projects/{id}/tasks/{task}/delegations/{delegation}/cancel",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn delegation_cancel(
    mut a: Auth,
    Path((project_id, task_id, delegation_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let owner: Option<Uuid> =
        sqlx::query_scalar("SELECT delegated_by FROM task_delegations WHERE id=$1 AND task_id=$2 AND project_id=$3 FOR UPDATE")
            .bind(delegation_id)
            .bind(task_id)
            .bind(project_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some(owner) = owner else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "委托不存在"));
    };
    if owner != a.member && !a.admin && !matches!(loaded.role.as_str(), "owner" | "editor") {
        return a.deny("tasks.delegation.cancel", delegation_id).await;
    }
    let runtime_run: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT agent_run_id FROM task_delegations WHERE id=$1")
            .bind(delegation_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    if let Some(run_id) = runtime_run.flatten() {
        super::agent_runtime::cancel_run(&mut a.tx, run_id).await?;
    }
    sqlx::query(
        "UPDATE task_delegations SET status='cancelled',error='委托人已取消',finished_at=now(),updated_at=now()
         WHERE id=$1 AND status IN ('queued','running','waiting_action')",
    )
    .bind(delegation_id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("tasks.delegation.cancel", delegation_id).await
}

/// Revalidates a delegation before every run-local workspace commit. Other
/// runtime origins keep their existing workspace authorization path.
pub(crate) async fn validate_workspace_write(
    tx: &mut Tx,
    run_id: Uuid,
    root_id: Uuid,
) -> std::result::Result<(), String> {
    let origin: Option<(String, Uuid)> = sqlx::query_as(
        "SELECT th.origin_kind,th.origin_id FROM agent_runs r
         JOIN agent_threads th ON th.id=r.thread_id WHERE r.id=$1",
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    let Some((kind, delegation_id)) = origin else {
        return Err("运行不存在".into());
    };
    if kind != "task_delegation" {
        return Ok(());
    }
    let valid: Option<bool> = sqlx::query_scalar(
        "SELECT d.status IN ('queued','running','waiting_action')
            AND d.workspace_root_id=$2 AND d.expected_task_version=t.version
            AND d.expected_record_revision=record.revision
            AND t.status IN ('pending','claimed') AND i.status='running'
            AND w.active AND w.owner_kind='user' AND w.owner_membership_id=d.delegated_by
            AND NOT p.archived AND a.active AND m.active
         FROM task_delegations d
         JOIN tasks t ON t.id=d.task_id
         JOIN flow_instances i ON i.id=t.instance_id
         JOIN records record ON record.id=d.record_id AND record.deleted_at IS NULL
         JOIN workspace_roots w ON w.id=d.workspace_root_id
         JOIN projects p ON p.id=d.project_id
         JOIN agents a ON a.id=d.agent_id
         JOIN memberships m ON m.id=d.delegated_by
         WHERE d.id=$1",
    )
    .bind(delegation_id)
    .bind(root_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    if valid == Some(true) {
        Ok(())
    } else {
        Err("委托状态、记录版本、工作空间归属或权限已变化，停止写回".into())
    }
}

/// Executes the only write-capable platform tool exposed to a delegation.
/// Project/task/version identifiers deliberately come from the frozen run,
/// never from model-controlled arguments.
pub(crate) async fn complete_from_tool(
    tx: &mut Tx,
    runtime_run_id: Option<Uuid>,
    args: &Value,
    git_root: &std::path::Path,
) -> std::result::Result<String, (String, String)> {
    let Some(runtime_run_id) = runtime_run_id else {
        return Err((
            "tool_not_allowed".into(),
            "complete_task 只能由委托运行调用".into(),
        ));
    };
    let action = args
        .get("action")
        .and_then(Value::as_str)
        .ok_or(("invalid_arguments".into(), "action 不能为空".into()))?;
    let summary = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or(("invalid_arguments".into(), "summary 不能为空".into()))?;
    if summary.chars().count() > 4000 {
        return Err(("invalid_arguments".into(), "summary 过长".into()));
    }
    let evidence = args
        .get("evidence")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if evidence.len() > 20 || evidence.iter().any(|item| !item.is_string()) {
        return Err((
            "invalid_arguments".into(),
            "evidence 必须是字符串数组".into(),
        ));
    }
    let row: Option<(Uuid, Uuid, Uuid, Uuid, Uuid, i32, i32, String, String, Option<Value>)> =
        sqlx::query_as(
            "SELECT d.id,d.project_id,d.task_id,d.record_id,d.delegated_by,
               d.expected_task_version,d.expected_record_revision,d.completion_action,d.status,d.result
             FROM task_delegations d JOIN agent_runs r ON r.id=d.agent_run_id
             WHERE d.agent_run_id=$1 FOR UPDATE OF d",
        )
        .bind(runtime_run_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(|error| ("tool_failed".into(), error.to_string()))?;
    let Some((
        id,
        project_id,
        task_id,
        record_id,
        member,
        task_version,
        record_revision,
        expected_action,
        status,
        old_result,
    )) = row
    else {
        return Err(("tool_not_allowed".into(), "该运行没有委托完成权限".into()));
    };
    if status == "succeeded" {
        return Ok(old_result
            .unwrap_or_else(|| json!({"success":true}))
            .to_string());
    }
    if !matches!(status.as_str(), "queued" | "running" | "waiting_action") {
        return Err(("conflict".into(), "委托已结束，不能重复完成".into()));
    }
    if action != expected_action {
        return Err((
            "invalid_arguments".into(),
            format!("该任务必须使用 action={expected_action}"),
        ));
    }
    let agent_active: bool = sqlx::query_scalar(
        "SELECT a.active FROM task_delegations d JOIN agents a ON a.id=d.agent_id WHERE d.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| ("tool_failed".into(), error.to_string()))?
    .unwrap_or(false);
    if !agent_active {
        return Err(("permission_revoked".into(), "智能体已停用".into()));
    }
    let root_id: Uuid =
        sqlx::query_scalar("SELECT workspace_root_id FROM task_delegations WHERE id=$1")
            .bind(id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|error| ("tool_failed".into(), error.to_string()))?;
    validate_workspace_write(tx, runtime_run_id, root_id)
        .await
        .map_err(|error| ("delegation_invalidated".into(), error))?;
    let input = TaskActionInput {
        action: action.to_owned(),
        expected_task_version: task_version,
        expected_record_revision: Some(record_revision),
        record_id: Some(record_id),
        target_node_key: None,
        reason: Some(summary.to_owned()),
        assignee_membership_id: None,
    };
    sqlx::query("SAVEPOINT task_delegation_complete")
        .execute(&mut **tx)
        .await
        .map_err(|error| ("tool_failed".into(), error.to_string()))?;
    let repository_results = match super::agent::finalize_repository_grants(
        tx,
        git_root,
        runtime_run_id,
    )
    .await
    {
        Ok(results) => results,
        Err(error) => {
            sqlx::query("ROLLBACK TO SAVEPOINT task_delegation_complete")
                .execute(&mut **tx)
                .await
                .map_err(|db| ("tool_failed".into(), db.to_string()))?;
            sqlx::query("UPDATE task_delegations SET status='waiting_action',error=$2,updated_at=now() WHERE id=$1")
                .bind(id)
                .bind(error.message())
                .execute(&mut **tx)
                .await
                .map_err(|db| ("tool_failed".into(), db.to_string()))?;
            return Err((error.code().into(), error.message().into()));
        }
    };
    let outcome = perform_task_completion(
        tx,
        project_id,
        task_id,
        member,
        false,
        Uuid::new_v4(),
        &input,
        Some(&format!("delegation:{id}")),
        git_root,
    )
    .await;
    let response = match outcome {
        Ok(response) => response,
        Err(error) => {
            sqlx::query("ROLLBACK TO SAVEPOINT task_delegation_complete")
                .execute(&mut **tx)
                .await
                .map_err(|db| ("tool_failed".into(), db.to_string()))?;
            sqlx::query("UPDATE task_delegations SET status='waiting_action',error=$2,updated_at=now() WHERE id=$1")
                .bind(id)
                .bind(error.message())
                .execute(&mut **tx)
                .await
                .map_err(|db| ("tool_failed".into(), db.to_string()))?;
            return Err((error.code().into(), error.message().into()));
        }
    };
    sqlx::query("RELEASE SAVEPOINT task_delegation_complete")
        .execute(&mut **tx)
        .await
        .map_err(|error| ("tool_failed".into(), error.to_string()))?;
    let result = json!({
        "success": true,
        "task_status": response.status,
        "action": action,
        "instance_status": response.instance_status,
        "current_node": response.current_node,
        "next_task_ids": response.next_task_ids,
        "request_id": response.request_id,
        "summary": summary,
        "evidence": evidence,
        "repositories": repository_results,
    });
    sqlx::query(
        "UPDATE task_delegations SET status='succeeded',result=$2,error=NULL,finished_at=now(),updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(&result)
    .execute(&mut **tx)
    .await
    .map_err(|error| ("tool_failed".into(), error.to_string()))?;
    sqlx::query(
        "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
         SELECT current_tenant(),m.id,u.username,'tasks.delegation.complete',$2,'success',$3
         FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(member)
    .bind(format!("{project_id}/{task_id}/{id}"))
    .bind(response.request_id)
    .execute(&mut **tx)
    .await
    .map_err(|error| ("tool_failed".into(), error.to_string()))?;
    Ok(result.to_string())
}

/// Reconciles runtime terminal states without ever inventing a submission.
pub(crate) async fn deliver(pool: &PgPool, tenant: Uuid) -> std::result::Result<usize, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    super::scope(&mut tx, tenant)
        .await
        .map_err(|error| error.message().to_owned())?;
    let rows: Vec<(Uuid, String, String, Option<Value>, Option<String>)> = sqlx::query_as(
        "SELECT d.id,d.status,rr.status,rr.result,rr.error_message
         FROM task_delegations d
         JOIN agent_runs rr ON rr.id=d.agent_run_id
         WHERE d.status IN ('queued','running','waiting_action')
           AND rr.tenant_id=$1 ORDER BY d.created_at,d.id",
    )
    .bind(tenant)
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let mut delivered = 0;
    for (id, delegation_status, runtime_status, _result, error) in rows {
        match runtime_status.as_str() {
            "starting" | "running" if delegation_status == "queued" => {
                sqlx::query("UPDATE task_delegations SET status='running',started_at=COALESCE(started_at,now()),updated_at=now() WHERE id=$1 AND status='queued'")
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| error.to_string())?;
                delivered += 1;
            }
            "completed" if delegation_status != "waiting_action" => {
                sqlx::query("UPDATE task_delegations SET status='waiting_action',error='智能体未成功调用 complete_task，流程尚未推进',updated_at=now() WHERE id=$1 AND status=$2")
                    .bind(id)
                    .bind(&delegation_status)
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| error.to_string())?;
                delivered += 1;
            }
            "failed" | "interrupted" | "cancelled" => {
                let message = error.unwrap_or_else(|| format!("智能体运行状态为 {runtime_status}"));
                sqlx::query("UPDATE task_delegations SET status=$2,error=$3,finished_at=now(),updated_at=now() WHERE id=$1 AND status=$4")
                    .bind(id)
                    .bind(if runtime_status == "cancelled" { "cancelled" } else { "failed" })
                    .bind(&message)
                    .bind(&delegation_status)
                    .execute(&mut *tx)
                    .await
                    .map_err(|error| error.to_string())?;
                delivered += 1;
            }
            _ => {}
        }
    }
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(delivered)
}
