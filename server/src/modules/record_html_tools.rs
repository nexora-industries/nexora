//! Run-bound MCP tools for HTML record fields. HTML content is read and written
//! through MCP; internal edit state is never materialised into an Agent Run.

use super::tool_service::ToolContext;
use super::*;
use serde_json::{Map, Value, json};

#[derive(FromRow)]
struct HtmlBinding {
    session_id: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    field_key: String,
    workspace_root_id: Uuid,
    file_path: String,
    base_revision: i32,
    last_saved_revision: i32,
    last_saved_content_hash: String,
}

type ToolResult<T> = std::result::Result<T, (String, String)>;

fn failed(error: impl std::fmt::Display) -> (String, String) {
    ("tool_failed".into(), error.to_string())
}

fn app_error(error: Error) -> (String, String) {
    (error.code().to_owned(), error.message().to_owned())
}

fn denied(message: &'static str) -> (String, String) {
    ("tool_not_allowed".into(), message.into())
}

fn conflict(message: &'static str) -> (String, String) {
    ("conflict".into(), message.into())
}

async fn binding(
    tx: &mut Tx,
    context: &ToolContext,
    args: &Value,
    for_update: bool,
) -> ToolResult<HtmlBinding> {
    let run_id = context
        .runtime_run_id
        .ok_or_else(|| denied("HTML 字段工具只能由绑定的工作空间智能体会话调用"))?;
    let record_id = args
        .get("record_id")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        .ok_or_else(|| ("invalid_arguments".into(), "需要合法的 record_id".into()))?;
    let field_key = args
        .get("field_key")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ("invalid_arguments".into(), "field_key 不能为空".into()))?;
    let sql = format!(
        "SELECT b.session_id,b.project_id,b.record_id,b.field_key,b.workspace_root_id,
           b.file_path,b.base_revision,b.last_saved_revision,b.last_saved_content_hash
         FROM agent_runtime_runs r
         JOIN agent_runtime_threads th ON th.id=r.thread_id
         JOIN record_html_edit_sessions b ON b.session_id=th.origin_id
         JOIN agent_workspace_sessions s ON s.id=b.session_id
         JOIN agent_workspaces w ON w.id=s.workspace_id
         JOIN workspace_roots wr ON wr.id=b.workspace_root_id
         WHERE r.id=$1 AND th.origin_kind='workspace_session' AND b.status='active'
           AND s.archived_at IS NULL AND w.status='active' AND wr.active
           AND b.record_id=$2 AND b.field_key=$3 {}",
        if for_update { "FOR UPDATE OF b" } else { "" }
    );
    let binding = sqlx::query_as::<_, HtmlBinding>(&sql)
        .bind(run_id)
        .bind(record_id)
        .bind(field_key)
        .fetch_optional(&mut **tx)
        .await
        .map_err(failed)?
        .ok_or_else(|| denied("该 Run 未绑定此记录字段，或编辑会话已不可用"))?;
    if context
        .project_id
        .is_some_and(|id| id != binding.project_id)
        || (!context.allowed_project_ids.is_empty()
            && !context.allowed_project_ids.contains(&binding.project_id))
    {
        return Err(denied("Token 无权访问该 HTML 编辑会话"));
    }
    Ok(binding)
}

async fn current_record(
    tx: &mut Tx,
    binding: &HtmlBinding,
    for_update: bool,
) -> ToolResult<(String, Value, i32)> {
    let sql = format!(
        "SELECT view_key,data,revision FROM records
         WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL {}",
        if for_update { "FOR UPDATE" } else { "" }
    );
    sqlx::query_as(&sql)
        .bind(binding.record_id)
        .bind(binding.project_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(failed)?
        .ok_or_else(|| ("not_found".into(), "记录不存在或已删除".into()))
}

async fn field_view(
    tx: &mut Tx,
    context: &ToolContext,
    binding: &HtmlBinding,
    view_key: &str,
    write: bool,
) -> ToolResult<super::template::ViewDef> {
    let loaded = super::project::load(tx, context.membership_id, false, binding.project_id)
        .await
        .map_err(app_error)?
        .ok_or_else(|| denied("发起人已无项目权限"))?;
    let view = super::project::view_for(&loaded.def, view_key)
        .cloned()
        .ok_or_else(|| ("not_found".into(), "记录视图不存在".into()))?;
    let field = view
        .fields
        .iter()
        .find(|field| field.key == binding.field_key && field.kind == "html" && !field.system)
        .ok_or_else(|| ("not_found".into(), "HTML 字段不存在".into()))?;
    if field.name.is_empty() {
        return Err(("not_found".into(), "HTML 字段不存在".into()));
    }
    if write && loaded.row.archived {
        return Err(denied("项目已归档，只读"));
    }
    let allowed = if write {
        super::record_service::editable(
            tx,
            &loaded,
            &view,
            binding.record_id,
            context.membership_id,
            false,
        )
        .await
        .map_err(app_error)?
    } else {
        super::project::has_action(&view, &loaded.role, "view")
    };
    if !allowed {
        return Err(denied(if write {
            "发起人已无修改该记录的权限"
        } else {
            "发起人已无查看该记录的权限"
        }));
    }
    Ok(view)
}

async fn read_field(tx: &mut Tx, context: &ToolContext, args: &Value) -> ToolResult<String> {
    let binding = binding(tx, context, args, false).await?;
    let (view_key, data, revision) = current_record(tx, &binding, false).await?;
    field_view(tx, context, &binding, &view_key, false).await?;
    let bytes = super::workspace::record_html_working_bytes(
        tx,
        binding.workspace_root_id,
        &binding.file_path,
    )
    .await
    .map_err(app_error)?;
    let working_hash = super::html_store::sha256(&bytes);
    let content = String::from_utf8(bytes).map_err(|_| {
        (
            "html_content_invalid".into(),
            "HTML 内容不是有效的 UTF-8 文本".into(),
        )
    })?;
    let value = data.get(&binding.field_key).cloned();
    let document = match value {
        None => Value::Null,
        Some(Value::String(_)) => json!({"legacy_inline": true}),
        Some(value) => {
            let reference = super::html_store::HtmlRef::from_value(&value)
                .ok_or_else(|| failed("HTML 文件引用无效"))?;
            let metadata: Option<(String, i64)> = sqlx::query_as(
                "SELECT v.sha256,v.size FROM record_html_documents d
                 JOIN record_html_document_versions v ON v.document_id=d.id AND v.tenant_id=d.tenant_id
                 WHERE d.tenant_id=current_tenant() AND d.project_id=$1 AND d.record_id=$2
                   AND d.field_key=$3 AND d.id=$4 AND v.id=$5 AND d.path=$6",
            )
            .bind(binding.project_id)
            .bind(binding.record_id)
            .bind(&binding.field_key)
            .bind(reference.document_id)
            .bind(reference.version_id)
            .bind(&reference.path)
            .fetch_optional(&mut **tx)
            .await
            .map_err(failed)?;
            let Some((sha256, size)) = metadata else {
                return Err(("html_content_missing".into(), "HTML 文件版本不存在".into()));
            };
            json!({
                "document_id": reference.document_id,
                "version_id": reference.version_id,
                "path": reference.path,
                "sha256": sha256,
                "size": size,
            })
        }
    };
    Ok(json!({
        "ok": true,
        "record_id": binding.record_id,
        "field_key": binding.field_key,
        "revision": revision,
        "base_revision": binding.base_revision,
        "last_saved_revision": binding.last_saved_revision,
        "stale": revision != binding.last_saved_revision,
        "content": content,
        "source_file_version": working_hash,
        "source_matches_last_save": working_hash == binding.last_saved_content_hash,
        "document": document,
        "instruction": "修改 content 后，通过 write_record_field 回传完整正文、revision 和 source_file_version；不要读取或写入工作空间文件。"
    })
    .to_string())
}

async fn write_field(tx: &mut Tx, context: &ToolContext, args: &Value) -> ToolResult<String> {
    let expected_revision = args
        .get("expected_revision")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            (
                "invalid_arguments".into(),
                "expected_revision 必须是正整数".into(),
            )
        })? as i32;
    let source_file_version = args
        .get("source_file_version")
        .and_then(Value::as_str)
        .filter(|value| value.len() == 64)
        .ok_or_else(|| {
            (
                "invalid_arguments".into(),
                "source_file_version 必须是读取到的内容 SHA-256".into(),
            )
        })?;
    let content = args.get("content").and_then(Value::as_str).ok_or_else(|| {
        (
            "invalid_arguments".into(),
            "content 必须是完整的 HTML 字符串".into(),
        )
    })?;
    // Lock the binding first, then the record. All saves in this session are
    // serialized and both compare-and-set checks happen inside one transaction.
    let binding = binding(tx, context, args, true).await?;
    let (view_key, data, revision) = current_record(tx, &binding, true).await?;
    let view = field_view(tx, context, &binding, &view_key, true).await?;
    if revision != expected_revision || revision != binding.last_saved_revision {
        return Err(conflict(
            "记录已被其他修改更新。请从记录页重新打开智能体编辑，不能用旧工作副本覆盖。",
        ));
    }
    let field = view
        .fields
        .iter()
        .find(|field| field.key == binding.field_key)
        .ok_or_else(|| ("not_found".into(), "HTML 字段不存在".into()))?;
    if content.len() > super::template::html_max_bytes(field) {
        return Err((
            "invalid_arguments".into(),
            format!(
                "HTML 内容超过 {} 字节上限",
                super::template::html_max_bytes(field)
            ),
        ));
    }
    let size = content.len();
    if content.trim().is_empty() && field.required {
        return Err((
            "invalid_arguments".into(),
            format!("{}为必填字段", field.name),
        ));
    }
    let mut data: Map<String, Value> = data.as_object().cloned().unwrap_or_default();
    if content.trim().is_empty() {
        data.remove(&binding.field_key);
    } else {
        data.insert(binding.field_key.clone(), Value::String(content.to_owned()));
    }
    let next_revision = super::record_service::Writer {
        project: binding.project_id,
        member: context.membership_id,
        run: context.runtime_run_id,
    }
    .update(
        tx,
        binding.record_id,
        expected_revision,
        &view,
        &mut data,
        Default::default(),
    )
    .await
    .map_err(app_error)?;
    let content_hash = super::workspace::update_record_html_working_copy(
        tx,
        binding.project_id,
        binding.workspace_root_id,
        &binding.file_path,
        source_file_version,
        content.as_bytes(),
        context.runtime_run_id,
    )
    .await
    .map_err(app_error)?;
    sqlx::query(
        "UPDATE record_html_edit_sessions SET last_saved_revision=$2,last_saved_content_hash=$3,
           status='active',updated_at=now() WHERE tenant_id=current_tenant() AND session_id=$1",
    )
    .bind(binding.session_id)
    .bind(next_revision)
    .bind(&content_hash)
    .execute(&mut **tx)
    .await
    .map_err(failed)?;
    Ok(json!({
        "ok": true,
        "record_id": binding.record_id,
        "field_key": binding.field_key,
        "revision": next_revision,
        "source_file_version": content_hash,
        "size": size,
        "reference": data.get(&binding.field_key).cloned().unwrap_or(Value::Null),
    })
    .to_string())
}

pub(super) async fn execute(
    tx: &mut Tx,
    context: &ToolContext,
    name: &str,
    args: &Value,
) -> ToolResult<String> {
    match name {
        "read_record_field" => read_field(tx, context, args).await,
        "write_record_field" => write_field(tx, context, args).await,
        _ => Err(("tool_unavailable".into(), "未知 HTML 字段工具".into())),
    }
}
