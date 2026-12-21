//! Protocol-independent platform tool execution shared by the internal Agent
//! Runtime Tool Gateway and the public MCP endpoint. Callers supply a
//! [`ToolContext`]; every handler re-checks the principal's live permissions
//! and then intersects them with the optional token resource scopes.

use super::*;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolExposure {
    /// Safe for user-issued MCP tokens and runtime tokens, subject to scopes.
    PublicRead,
    /// Ordinary record writes for explicitly project-scoped user tokens.
    /// Workflow Runs retain their frozen task and node authorization path.
    PublicWrite,
    /// Only a workflow task Run may discover and execute the tool.
    WorkflowRun,
    /// Only a workspace-session Run with an HTML binding may use the tool.
    HtmlSessionRun,
    /// Only workflow and delegation Runs may complete their own task.
    TaskCompletionRun,
}

pub(crate) struct ToolSpec {
    pub name: &'static str,
    /// Short Chinese label shown in the MCP tool catalog and token editor.
    pub title: &'static str,
    pub read_only: bool,
    pub exposure: ToolExposure,
}

/// Single source of truth for MCP discovery and source restrictions. Execution
/// still performs the same origin check; hiding a tool is never the permission
/// boundary by itself.
pub(crate) const TOOL_SPECS: &[ToolSpec] = &[
    ToolSpec {
        name: "read_record",
        title: "读取记录",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "read_record_field",
        title: "读取记录字段",
        read_only: true,
        exposure: ToolExposure::HtmlSessionRun,
    },
    ToolSpec {
        name: "list_knowledge_bases",
        title: "列出知识库",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "list_knowledge_documents",
        title: "列出知识文档",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "grop_knowledge",
        title: "跨文件搜索知识",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "download_knowledge_document",
        title: "下载知识文档",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "create_knowledge_document",
        title: "创建知识文档",
        read_only: false,
        exposure: ToolExposure::PublicWrite,
    },
    ToolSpec {
        name: "update_knowledge_document",
        title: "更新知识文档",
        read_only: false,
        exposure: ToolExposure::PublicWrite,
    },
    ToolSpec {
        name: "list_projects",
        title: "列出项目",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "search_records",
        title: "搜索记录",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "list_inbox",
        title: "查看待办",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "list_repositories",
        title: "列出仓库",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "list_pipeline_runs",
        title: "查看流水线",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "list_deployments",
        title: "查看部署",
        read_only: true,
        exposure: ToolExposure::PublicRead,
    },
    ToolSpec {
        name: "create_record",
        title: "新增记录",
        read_only: false,
        exposure: ToolExposure::PublicWrite,
    },
    ToolSpec {
        name: "update_record",
        title: "修改记录",
        read_only: false,
        exposure: ToolExposure::PublicWrite,
    },
    ToolSpec {
        name: "write_record_field",
        title: "写入记录字段",
        read_only: false,
        exposure: ToolExposure::HtmlSessionRun,
    },
    ToolSpec {
        name: "start_flow",
        title: "发起流程",
        read_only: false,
        exposure: ToolExposure::WorkflowRun,
    },
    ToolSpec {
        name: "write_workspace",
        title: "写入工作空间",
        read_only: false,
        exposure: ToolExposure::WorkflowRun,
    },
    ToolSpec {
        name: "manage_workspace",
        title: "管理工作空间",
        read_only: false,
        exposure: ToolExposure::WorkflowRun,
    },
    ToolSpec {
        name: "complete_task",
        title: "完成任务",
        read_only: false,
        exposure: ToolExposure::TaskCompletionRun,
    },
];

pub(crate) fn tool_spec(name: &str) -> Option<&'static ToolSpec> {
    TOOL_SPECS.iter().find(|spec| spec.name == name)
}

pub(crate) fn is_mcp_tool(name: &str) -> bool {
    tool_spec(name).is_some()
}

pub(crate) fn user_tool(name: &str) -> bool {
    tool_spec(name).is_some_and(|spec| {
        matches!(
            spec.exposure,
            ToolExposure::PublicRead | ToolExposure::PublicWrite
        )
    })
}

pub(crate) fn repository_tool(name: &str) -> bool {
    matches!(
        name,
        "list_repositories" | "list_pipeline_runs" | "list_deployments"
    )
}

pub(crate) fn default_runtime_tools() -> Vec<String> {
    TOOL_SPECS
        .iter()
        .filter(|spec| spec.exposure == ToolExposure::PublicRead && !repository_tool(spec.name))
        .map(|spec| spec.name.to_owned())
        .collect()
}

pub(crate) fn visible_to_origin(name: &str, origin: Option<&str>) -> bool {
    let Some(spec) = tool_spec(name) else {
        return false;
    };
    match spec.exposure {
        ToolExposure::PublicRead | ToolExposure::PublicWrite => true,
        ToolExposure::WorkflowRun => origin == Some("workflow_task"),
        ToolExposure::HtmlSessionRun => origin == Some("workspace_session"),
        ToolExposure::TaskCompletionRun => {
            matches!(origin, Some("workflow_task" | "task_delegation"))
        }
    }
}

pub(crate) struct ToolOutput {
    pub content: String,
    /// Ordinary record events run only after the MCP transaction and its
    /// invocation receipt have committed. Run-scoped writes keep their original
    /// workflow side effects and never use this channel.
    pub record_event: Option<super::workflow::RecordEvent>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ToolContext {
    pub membership_id: Uuid,
    pub admin: bool,
    /// Request ID used by shared domain side effects such as automatic plans.
    pub request_id: Option<Uuid>,
    /// Project context imposed by an Agent Run; MCP calls leave this empty and
    /// rely on the resource's own project membership check.
    pub project_id: Option<Uuid>,
    /// Runtime run identity used by run-scoped write tools.
    pub runtime_run_id: Option<Uuid>,
    /// Optional narrowing scopes from an MCP token. Empty means no extra
    /// narrowing beyond the principal's current permissions.
    pub allowed_project_ids: Vec<Uuid>,
    pub allowed_repository_ids: Vec<Uuid>,
    pub allowed_knowledge_base_ids: Vec<Uuid>,
}

#[derive(FromRow)]
struct PlatformRecordRow {
    id: Uuid,
    project_id: Uuid,
    title: String,
    view_key: String,
    status: String,
    body: String,
    data: Value,
    revision: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

pub(crate) async fn execute(
    tx: &mut Tx,
    context: &ToolContext,
    name: &str,
    args: &Value,
    git_root: &Path,
) -> std::result::Result<ToolOutput, (String, String)> {
    sqlx::query("SAVEPOINT platform_tool")
        .execute(&mut **tx)
        .await
        .map_err(|error| ("tool_failed".to_owned(), error.to_string()))?;
    let mut record_event = None;
    let outcome = match name {
        "read_record" => read_record(tx, context, args).await,
        "read_record_field" | "write_record_field" => {
            super::record_html_tools::execute(tx, context, name, args).await
        }
        "list_knowledge_bases" => list_knowledge_bases(tx, context).await,
        "list_knowledge_documents" => list_knowledge_documents(tx, context, args).await,
        "grop_knowledge" => grop_knowledge(tx, context, args).await,
        "download_knowledge_document" => download_knowledge_document(tx, context, args).await,
        "create_knowledge_document" => create_knowledge_document(tx, context, args).await,
        "update_knowledge_document" => update_knowledge_document(tx, context, args).await,
        "list_projects" => list_projects(tx, context, args).await,
        "search_records" => search_records(tx, context, args).await,
        "list_inbox" => list_inbox(tx, context, args).await,
        "list_repositories" => list_repositories(tx, context, args).await,
        "list_pipeline_runs" => list_pipeline_runs(tx, context, args).await,
        "list_deployments" => list_deployments(tx, context, args).await,
        "complete_task" => match runtime_origin_kind(tx, context.runtime_run_id)
            .await?
            .as_deref()
        {
            Some("workflow_task") => super::workflow::complete_agent_from_tool(
                tx,
                context.runtime_run_id.expect("checked origin"),
                args,
                git_root,
            )
            .await
            .map(|value| value.to_string())
            .map_err(workflow_tool_error),
            Some("task_delegation") => {
                super::task_delegation::complete_from_tool(
                    tx,
                    context.runtime_run_id,
                    args,
                    git_root,
                )
                .await
            }
            _ => Err((
                "tool_not_allowed".into(),
                "complete_task 只能由流程或委托运行调用".into(),
            )),
        },
        "create_record" | "update_record" => {
            match runtime_origin_kind(tx, context.runtime_run_id)
                .await?
                .as_deref()
            {
                Some("workflow_task") => super::workflow::execute_agent_tool(
                    tx,
                    context.runtime_run_id.expect("checked origin"),
                    name,
                    args,
                )
                .await
                .map(|value| value.to_string())
                .map_err(workflow_tool_error),
                None if name == "create_record" => match create_record(tx, context, args).await {
                    Ok((content, event)) => {
                        record_event = Some(event);
                        Ok(content)
                    }
                    Err(error) => Err(error),
                },
                None => match update_record(tx, context, args).await {
                    Ok((content, event)) => {
                        record_event = Some(event);
                        Ok(content)
                    }
                    Err(error) => Err(error),
                },
                _ => Err((
                    "tool_not_allowed".into(),
                    "普通记录写工具只能由外部 Token 或流程任务运行调用".into(),
                )),
            }
        }
        "start_flow" | "write_workspace" | "manage_workspace" => {
            if runtime_origin_kind(tx, context.runtime_run_id)
                .await?
                .as_deref()
                != Some("workflow_task")
            {
                Err((
                    "tool_not_allowed".into(),
                    "该写工具只能由对应流程任务的运行调用".into(),
                ))
            } else {
                super::workflow::execute_agent_tool(
                    tx,
                    context.runtime_run_id.expect("checked origin"),
                    name,
                    args,
                )
                .await
                .map(|value| value.to_string())
                .map_err(workflow_tool_error)
            }
        }
        _ => Err((
            "tool_unavailable".into(),
            "该平台工具尚未接入工具服务".into(),
        )),
    };
    match outcome {
        Ok(content) => {
            sqlx::query("RELEASE SAVEPOINT platform_tool")
                .execute(&mut **tx)
                .await
                .map_err(|error| ("tool_failed".to_owned(), error.to_string()))?;
            Ok(ToolOutput {
                content,
                record_event,
            })
        }
        Err(error) => {
            sqlx::query("ROLLBACK TO SAVEPOINT platform_tool")
                .execute(&mut **tx)
                .await
                .map_err(|db| ("tool_failed".to_owned(), db.to_string()))?;
            sqlx::query("RELEASE SAVEPOINT platform_tool")
                .execute(&mut **tx)
                .await
                .map_err(|db| ("tool_failed".to_owned(), db.to_string()))?;
            Err(error)
        }
    }
}

pub(super) async fn runtime_origin_kind(
    tx: &mut Tx,
    run_id: Option<Uuid>,
) -> std::result::Result<Option<String>, (String, String)> {
    let Some(run_id) = run_id else {
        return Ok(None);
    };
    sqlx::query_scalar(
        "SELECT th.origin_kind FROM agent_runs r
         JOIN agent_threads th ON th.id=r.thread_id WHERE r.id=$1",
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| ("tool_failed".to_owned(), error.to_string()))
}

fn workflow_tool_error(error: Error) -> (String, String) {
    (error.code().to_owned(), error.message().to_owned())
}

type RecordWriteResult =
    std::result::Result<(String, super::workflow::RecordEvent), (String, String)>;

fn require_external_write_scope(
    context: &ToolContext,
) -> std::result::Result<(), (String, String)> {
    if context.allowed_project_ids.is_empty() {
        return Err((
            "tool_not_allowed".into(),
            "记录写工具要求 Token 显式限定项目范围".into(),
        ));
    }
    Ok(())
}

async fn create_record(tx: &mut Tx, context: &ToolContext, args: &Value) -> RecordWriteResult {
    require_external_write_scope(context)?;
    let project_id = optional_uuid(args, "project_id")?.ok_or_else(|| {
        (
            "invalid_arguments".into(),
            "外部 Token 新增记录时必须提供 project_id".into(),
        )
    })?;
    if !project_in_scope(context, project_id) {
        return Err(("tool_not_allowed".into(), "Token 无权写入该项目".into()));
    }
    let view_key = args
        .get("view_key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ("invalid_arguments".into(), "view_key 不能为空".into()))?;
    let title = args
        .get("title")
        .and_then(Value::as_str)
        .ok_or_else(|| ("invalid_arguments".into(), "title 必须是字符串".into()))?;
    let body = args.get("body").and_then(Value::as_str).unwrap_or_default();
    let data = args
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let created = super::record::create_record_with_actor(
        tx,
        context.membership_id,
        context.admin,
        context.request_id.unwrap_or_else(Uuid::new_v4),
        project_id,
        view_key,
        title.to_owned(),
        body.to_owned(),
        data,
        None,
    )
    .await
    .map_err(workflow_tool_error)?;
    let content = json!({
        "ok": true,
        "record_id": created.record_id,
        "project_id": project_id,
        "view_key": view_key,
        "revision": 1
    })
    .to_string();
    Ok((content, created.event))
}

async fn update_record(tx: &mut Tx, context: &ToolContext, args: &Value) -> RecordWriteResult {
    require_external_write_scope(context)?;
    let record_id = optional_uuid(args, "record_id")?
        .ok_or_else(|| ("invalid_arguments".into(), "需要合法的 record_id".into()))?;
    let expected_revision = args
        .get("expected_revision")
        .and_then(Value::as_i64)
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| {
            (
                "invalid_arguments".into(),
                "expected_revision 必须是有效的正整数".into(),
            )
        })?;
    let project_id: Option<Uuid> =
        sqlx::query_scalar("SELECT project_id FROM records WHERE id=$1 AND deleted_at IS NULL")
            .bind(record_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|error| ("tool_failed".to_owned(), error.to_string()))?;
    let Some(project_id) = project_id else {
        return Err(("not_found".into(), "记录不存在或已删除".into()));
    };
    if !project_in_scope(context, project_id) {
        return Err(("tool_not_allowed".into(), "Token 无权写入该项目".into()));
    }
    let updated = super::record::update_record_with_actor(
        tx,
        context.membership_id,
        context.admin,
        project_id,
        record_id,
        super::record::RecordPatch {
            expected_revision,
            title: args.get("title").and_then(Value::as_str).map(str::to_owned),
            body: args.get("body").and_then(Value::as_str).map(str::to_owned),
            data: args.get("data").and_then(Value::as_object).cloned(),
            parent_id: None,
        },
    )
    .await
    .map_err(workflow_tool_error)?;
    let content = json!({
        "ok": true,
        "record_id": updated.record_id,
        "project_id": project_id,
        "revision": updated.revision
    })
    .to_string();
    Ok((content, updated.event))
}

async fn read_record(
    tx: &mut Tx,
    context: &ToolContext,
    args: &Value,
) -> std::result::Result<String, (String, String)> {
    let row = readable_record(tx, context, args).await?;
    Ok(json!({"ok":true,"record":{
        "id":row.id,"title":row.title,"view_key":row.view_key,"status":row.status,
        "body":row.body,"data":row.data,"revision":row.revision,
        "created_at":row.created_at,"updated_at":row.updated_at
    }})
    .to_string())
}

async fn readable_record(
    tx: &mut Tx,
    context: &ToolContext,
    args: &Value,
) -> std::result::Result<PlatformRecordRow, (String, String)> {
    let record_id = args
        .get("record_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or((
            "invalid_arguments".to_owned(),
            "需要合法的 record_id".to_owned(),
        ))?;
    let row: Option<PlatformRecordRow> = sqlx::query_as(
        "SELECT id,project_id,title,view_key,status,body,data,revision,created_at,updated_at
         FROM records WHERE id=$1 AND deleted_at IS NULL",
    )
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|error| ("tool_failed".to_owned(), error.to_string()))?;
    let Some(row) = row else {
        return Err(("not_found".into(), "记录不存在或已删除".into()));
    };
    if let Some(project) = context.project_id
        && project != row.project_id
    {
        return Err(("not_found".into(), "记录不存在或已删除".into()));
    }
    if !context.allowed_project_ids.is_empty()
        && !context.allowed_project_ids.contains(&row.project_id)
    {
        return Err(("tool_not_allowed".into(), "Token 无权访问该项目".into()));
    }
    let project = super::project::load(tx, context.membership_id, context.admin, row.project_id)
        .await
        .map_err(workflow_tool_error)?;
    if !project.is_some_and(|p| {
        super::project::view_for(&p.def, &row.view_key)
            .is_some_and(|v| super::project::has_action(v, &p.role, "view"))
    }) {
        return Err(("tool_not_allowed".into(), "发起人已无项目权限".into()));
    }
    Ok(row)
}

fn require_knowledge_write_scope(
    context: &ToolContext,
) -> std::result::Result<(), (String, String)> {
    if context.runtime_run_id.is_none() && context.allowed_knowledge_base_ids.is_empty() {
        return Err((
            "tool_not_allowed".into(),
            "知识写工具要求 Token 显式限定知识库范围".into(),
        ));
    }
    Ok(())
}

fn knowledge_base_argument(args: &Value) -> std::result::Result<Uuid, (String, String)> {
    optional_uuid(args, "knowledge_base_id")?.ok_or_else(|| {
        (
            "invalid_arguments".into(),
            "需要合法的 knowledge_base_id".into(),
        )
    })
}

fn required_string<'a>(
    args: &'a Value,
    name: &str,
) -> std::result::Result<&'a str, (String, String)> {
    args.get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| ("invalid_arguments".into(), format!("{name} 必须是字符串")))
}

fn optional_i32(args: &Value, name: &str) -> std::result::Result<Option<i32>, (String, String)> {
    args.get(name)
        .map(|value| {
            value
                .as_i64()
                .and_then(|number| i32::try_from(number).ok())
                .ok_or_else(|| ("invalid_arguments".into(), format!("{name} 必须是有效整数")))
        })
        .transpose()
}

async fn list_knowledge_bases(tx: &mut Tx, context: &ToolContext) -> ReadResult {
    let bases = super::knowledge::tool_base_list(
        tx,
        context.membership_id,
        context.admin,
        context.project_id,
        &context.allowed_project_ids,
        &context.allowed_knowledge_base_ids,
        context.runtime_run_id.is_some(),
    )
    .await
    .map_err(workflow_tool_error)?;
    Ok(json!({"ok":true,"knowledge_bases":bases}).to_string())
}

async fn list_knowledge_documents(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let base = knowledge_base_argument(args)?;
    let documents = super::knowledge::tool_document_list(
        tx,
        context.membership_id,
        context.admin,
        base,
        args.get("path_prefix").and_then(Value::as_str),
        context.project_id,
        &context.allowed_project_ids,
        &context.allowed_knowledge_base_ids,
        context.runtime_run_id.is_some(),
    )
    .await
    .map_err(workflow_tool_error)?;
    Ok(json!({"ok":true,"knowledge_base_id":base,"documents":documents}).to_string())
}

async fn grop_knowledge(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let base = knowledge_base_argument(args)?;
    let input: super::knowledge::GropInput = serde_json::from_value(args.clone())
        .map_err(|error| ("invalid_arguments".into(), format!("检索参数无效：{error}")))?;
    let result = super::knowledge::tool_grop(
        tx,
        context.membership_id,
        context.admin,
        base,
        &input,
        context.project_id,
        &context.allowed_project_ids,
        &context.allowed_knowledge_base_ids,
        context.runtime_run_id.is_some(),
    )
    .await
    .map_err(workflow_tool_error)?;
    Ok(json!({"ok":true,"knowledge_base_id":base,"result":result}).to_string())
}

async fn download_knowledge_document(
    tx: &mut Tx,
    context: &ToolContext,
    args: &Value,
) -> ReadResult {
    let base = knowledge_base_argument(args)?;
    let document = super::knowledge::tool_document_content(
        tx,
        context.membership_id,
        context.admin,
        base,
        required_string(args, "path")?,
        optional_i32(args, "version")?,
        optional_i32(args, "start_line")?,
        optional_i32(args, "end_line")?,
        context.project_id,
        &context.allowed_project_ids,
        &context.allowed_knowledge_base_ids,
        context.runtime_run_id.is_some(),
    )
    .await
    .map_err(workflow_tool_error)?;
    Ok(json!({"ok":true,"knowledge_base_id":base,"document":document}).to_string())
}

async fn create_knowledge_document(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    require_knowledge_write_scope(context)?;
    let base = knowledge_base_argument(args)?;
    if super::knowledge::tool_base(
        tx,
        context.membership_id,
        context.admin,
        base,
        true,
        context.project_id,
        &context.allowed_project_ids,
        &context.allowed_knowledge_base_ids,
        context.runtime_run_id.is_some(),
    )
    .await
    .map_err(workflow_tool_error)?
    .is_none()
    {
        return Err(("tool_not_allowed".into(), "无权写入该知识库".into()));
    }
    let write = super::knowledge::create_document_version(
        tx,
        base,
        required_string(args, "name")?,
        Some(required_string(args, "path")?),
        required_string(args, "content")?,
        context.membership_id,
        "mcp",
        context.runtime_run_id,
        args.get("change_summary")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )
    .await
    .map_err(workflow_tool_error)?;
    Ok(json!({"ok":true,"knowledge_base_id":base,"document":write}).to_string())
}

async fn update_knowledge_document(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    require_knowledge_write_scope(context)?;
    let base = knowledge_base_argument(args)?;
    if super::knowledge::tool_base(
        tx,
        context.membership_id,
        context.admin,
        base,
        true,
        context.project_id,
        &context.allowed_project_ids,
        &context.allowed_knowledge_base_ids,
        context.runtime_run_id.is_some(),
    )
    .await
    .map_err(workflow_tool_error)?
    .is_none()
    {
        return Err(("tool_not_allowed".into(), "无权写入该知识库".into()));
    }
    let path = required_string(args, "path")?;
    let expected_version = optional_i32(args, "expected_version")?.ok_or_else(|| {
        (
            "invalid_arguments".into(),
            "expected_version 必须是有效的正整数".into(),
        )
    })?;
    if expected_version < 1 {
        return Err((
            "invalid_arguments".into(),
            "expected_version 必须是有效的正整数".into(),
        ));
    }
    let document_id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM documents WHERE knowledge_base_id=$1 AND path=$2")
            .bind(base)
            .bind(path)
            .fetch_optional(&mut **tx)
            .await
            .map_err(|error| ("tool_failed".to_owned(), error.to_string()))?;
    let document_id = document_id.ok_or_else(|| ("not_found".into(), "知识文档不存在".into()))?;
    let write = super::knowledge::revise_document_version(
        tx,
        base,
        document_id,
        None,
        Some(expected_version),
        required_string(args, "content")?,
        context.membership_id,
        "mcp",
        context.runtime_run_id,
        args.get("change_summary")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )
    .await
    .map_err(workflow_tool_error)?;
    Ok(json!({"ok":true,"knowledge_base_id":base,"document":write}).to_string())
}

type ReadResult = std::result::Result<String, (String, String)>;
type RecordSearchRow = (
    Uuid,
    Uuid,
    String,
    String,
    String,
    String,
    i32,
    DateTime<Utc>,
);
type PipelineRunRow = (
    Uuid,
    String,
    i32,
    String,
    String,
    String,
    String,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);
type DeploymentRow = (
    Uuid,
    String,
    String,
    String,
    String,
    String,
    String,
    i32,
    Option<Uuid>,
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

fn read_db_error() -> (String, String) {
    ("tool_failed".into(), "读取业务数据失败".into())
}

fn read_limit(args: &Value, default: u64, maximum: u64) -> i64 {
    args.get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(default)
        .clamp(1, maximum) as i64
}

fn optional_uuid(args: &Value, name: &str) -> std::result::Result<Option<Uuid>, (String, String)> {
    args.get(name)
        .and_then(Value::as_str)
        .map(|value| {
            Uuid::parse_str(value)
                .map_err(|_| ("invalid_arguments".into(), format!("需要合法的 {name}")))
        })
        .transpose()
}

fn project_in_scope(context: &ToolContext, project_id: Uuid) -> bool {
    context.project_id.is_none_or(|id| id == project_id)
        && (context.allowed_project_ids.is_empty()
            || context.allowed_project_ids.contains(&project_id))
}

fn repository_in_scope(context: &ToolContext, repository_id: Uuid) -> bool {
    if context.runtime_run_id.is_some() {
        // A Run can only read repositories frozen into its input grants. Unlike
        // a user token, an empty runtime scope means no repository access.
        context.allowed_repository_ids.contains(&repository_id)
    } else {
        context.allowed_repository_ids.is_empty()
            || context.allowed_repository_ids.contains(&repository_id)
    }
}

async fn list_projects(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM projects ORDER BY updated_at DESC,id DESC LIMIT 500")
            .fetch_all(&mut **tx)
            .await
            .map_err(|_| read_db_error())?;
    let limit = read_limit(args, 50, 100);
    let mut projects = Vec::new();
    for id in ids {
        if !project_in_scope(context, id) {
            continue;
        }
        let Some(project) = super::project::load(tx, context.membership_id, false, id)
            .await
            .map_err(workflow_tool_error)?
        else {
            continue;
        };
        projects.push(json!({
            "id": project.row.id,
            "name": project.row.name,
            "description": project.row.description,
            "template_name": project.row.template_name,
            "template_version": project.row.template_version,
            "archived": project.row.archived,
            "role": project.role,
            "updated_at": project.row.updated_at,
        }));
        if projects.len() >= limit as usize {
            break;
        }
    }
    Ok(json!({"ok":true,"projects":projects}).to_string())
}

async fn search_records(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 200)
        .ok_or((
            "invalid_arguments".into(),
            "query 不能为空且不能超过 200 个字符".into(),
        ))?;
    let requested_project = optional_uuid(args, "project_id")?;
    if requested_project.is_some_and(|id| !project_in_scope(context, id)) {
        return Err(("tool_not_allowed".into(), "Token 无权访问该项目".into()));
    }
    let fixed_project = context.project_id.or(requested_project);
    let scoped = !context.allowed_project_ids.is_empty();
    let rows: Vec<RecordSearchRow> = sqlx::query_as(
        "SELECT id,project_id,title,view_key,status,left(body,300),revision,updated_at
         FROM records
         WHERE deleted_at IS NULL
           AND ($1::uuid IS NULL OR project_id=$1)
           AND (NOT $2::bool OR project_id=ANY($3))
           AND (title ILIKE '%' || $4 || '%' OR body ILIKE '%' || $4 || '%')
         ORDER BY updated_at DESC,id DESC LIMIT 200",
    )
    .bind(fixed_project)
    .bind(scoped)
    .bind(&context.allowed_project_ids)
    .bind(query)
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| read_db_error())?;
    let limit = read_limit(args, 20, 50);
    let mut records = Vec::new();
    for (id, project_id, title, view_key, status, snippet, revision, updated_at) in rows {
        let Some(project) = super::project::load(tx, context.membership_id, false, project_id)
            .await
            .map_err(workflow_tool_error)?
        else {
            continue;
        };
        if !super::project::view_for(&project.def, &view_key)
            .is_some_and(|view| super::project::has_action(view, &project.role, "view"))
        {
            continue;
        }
        records.push(json!({
            "id": id,
            "project_id": project_id,
            "project_name": project.row.name,
            "title": title,
            "view_key": view_key,
            "status": status,
            "snippet": snippet,
            "revision": revision,
            "updated_at": updated_at,
        }));
        if records.len() >= limit as usize {
            break;
        }
    }
    Ok(json!({"ok":true,"records":records}).to_string())
}

async fn list_inbox(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let requested_project = optional_uuid(args, "project_id")?;
    if requested_project.is_some_and(|id| !project_in_scope(context, id)) {
        return Err(("tool_not_allowed".into(), "Token 无权访问该项目".into()));
    }
    let filters = super::workflow::InboxFilters {
        project: context.project_id.or(requested_project),
        node: None,
        due_before: None,
    };
    let allowed =
        (!context.allowed_project_ids.is_empty()).then_some(context.allowed_project_ids.as_slice());
    let inbox = super::workflow::inbox_data(tx, context.membership_id, false, &filters, allowed)
        .await
        .map_err(workflow_tool_error)?;
    Ok(json!({"ok":true,"inbox":inbox}).to_string())
}

async fn readable_repository(
    tx: &mut Tx,
    context: &ToolContext,
    repository_id: Uuid,
) -> std::result::Result<super::repository::RepoAccess, (String, String)> {
    if !repository_in_scope(context, repository_id) {
        return Err(("tool_not_allowed".into(), "Token 无权访问该仓库".into()));
    }
    let access =
        super::repository::load_repo(tx, context.membership_id, false, repository_id, false)
            .await
            .map_err(workflow_tool_error)?
            .ok_or(("not_found".into(), "仓库不存在或不可读取".into()))?;
    if !access.can_read() {
        return Err(("not_found".into(), "仓库不存在或不可读取".into()));
    }
    Ok(access)
}

async fn list_repositories(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM repositories WHERE deleted_at IS NULL
         ORDER BY updated_at DESC,id DESC LIMIT 500",
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| read_db_error())?;
    let limit = read_limit(args, 50, 100);
    let mut repositories = Vec::new();
    for id in ids {
        if !repository_in_scope(context, id) {
            continue;
        }
        let Ok(access) = readable_repository(tx, context, id).await else {
            continue;
        };
        repositories.push(json!({
            "id": access.row.id,
            "namespace": access.row.namespace,
            "path": access.row.path,
            "name": access.row.name,
            "description": access.row.description,
            "visibility": access.row.visibility,
            "default_branch": access.row.default_branch,
            "archived": access.row.archived,
            "mirror_read_only": access.row.mirror_read_only,
            "role": access.role,
            "updated_at": access.row.updated_at,
        }));
        if repositories.len() >= limit as usize {
            break;
        }
    }
    Ok(json!({"ok":true,"repositories":repositories}).to_string())
}

async fn list_pipeline_runs(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let repository_id = optional_uuid(args, "repository_id")?.ok_or((
        "invalid_arguments".into(),
        "需要合法的 repository_id".into(),
    ))?;
    readable_repository(tx, context, repository_id).await?;
    let rows: Vec<PipelineRunRow> = sqlx::query_as(
        "SELECT id,pipeline_name,run_number,trigger_kind,branch,commit_oid,status,
           created_at,started_at,finished_at
         FROM pipeline_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY created_at DESC,id DESC LIMIT $2",
    )
    .bind(repository_id)
    .bind(read_limit(args, 50, 100))
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| read_db_error())?;
    let runs: Vec<Value> = rows
        .into_iter()
        .map(
            |(
                id,
                pipeline_name,
                run_number,
                trigger_kind,
                branch,
                commit_oid,
                status,
                created_at,
                started_at,
                finished_at,
            )| {
                json!({
                    "id":id,"pipeline_name":pipeline_name,"run_number":run_number,
                    "trigger_kind":trigger_kind,"branch":branch,"commit_oid":commit_oid,
                    "status":status,"created_at":created_at,"started_at":started_at,
                    "finished_at":finished_at
                })
            },
        )
        .collect();
    Ok(json!({"ok":true,"repository_id":repository_id,"runs":runs}).to_string())
}

async fn list_deployments(tx: &mut Tx, context: &ToolContext, args: &Value) -> ReadResult {
    let repository_id = optional_uuid(args, "repository_id")?.ok_or((
        "invalid_arguments".into(),
        "需要合法的 repository_id".into(),
    ))?;
    readable_repository(tx, context, repository_id).await?;
    let rows: Vec<DeploymentRow> = sqlx::query_as(
        "SELECT d.id,e.name,e.kind,d.artifact_digest,d.commit_oid,d.tag_name,d.status,
           d.sequence,d.rollback_of,d.created_at,d.approved_at,d.finished_at
         FROM deployments d JOIN deploy_environments e ON e.id=d.environment_id
         WHERE d.tenant_id=current_tenant() AND d.repository_id=$1
         ORDER BY d.created_at DESC,d.id DESC LIMIT $2",
    )
    .bind(repository_id)
    .bind(read_limit(args, 50, 100))
    .fetch_all(&mut **tx)
    .await
    .map_err(|_| read_db_error())?;
    let deployments: Vec<Value> = rows
        .into_iter()
        .map(
            |(
                id,
                environment,
                environment_kind,
                artifact_digest,
                commit_oid,
                tag_name,
                status,
                sequence,
                rollback_of,
                created_at,
                approved_at,
                finished_at,
            )| {
                json!({
                    "id":id,"environment":environment,"environment_kind":environment_kind,
                    "artifact_digest":artifact_digest,"commit_oid":commit_oid,"tag_name":tag_name,
                    "status":status,"sequence":sequence,"rollback_of":rollback_of,
                    "created_at":created_at,"approved_at":approved_at,"finished_at":finished_at
                })
            },
        )
        .collect();
    Ok(json!({"ok":true,"repository_id":repository_id,"deployments":deployments}).to_string())
}
