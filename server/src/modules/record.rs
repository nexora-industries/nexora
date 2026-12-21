use super::project::{Loaded, actions, delete_scope, has_action, load, view_for};
use super::template::{ValidationError, html_max_bytes};
use super::*;
use axum::body::Body;
use axum::extract::Query;
use axum::http::header;
use axum::response::Response;
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(detail, patch, delete))
        .routes(routes!(history))
        .routes(routes!(revision))
        .routes(routes!(html_content))
        .routes(routes!(html_agent_session))
        .routes(routes!(links, add_link))
        .routes(routes!(remove_link))
        .routes(routes!(add_comment))
        .routes(routes!(remove_comment))
        .routes(routes!(record_detail))
        .routes(routes!(add_attachment))
        .routes(routes!(download_attachment, remove_attachment))
}

const SELECT: &str =
    "SELECT r.id,r.view_key,r.title,r.body,r.data,r.parent_id,pr.title parent_title,
    r.status,r.revision,r.created_by created_by_id,
    cu.name created_by,uu.name updated_by,r.created_at,r.updated_at
  FROM records r
  JOIN memberships cu ON cu.id=r.created_by
  JOIN memberships uu ON uu.id=r.updated_by
  LEFT JOIN records pr ON pr.id=r.parent_id";

#[derive(FromRow)]
struct RecordRow {
    id: Uuid,
    view_key: String,
    title: String,
    body: String,
    data: Value,
    parent_id: Option<Uuid>,
    parent_title: Option<String>,
    status: String,
    revision: i32,
    created_by_id: Uuid,
    created_by: String,
    updated_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, Clone)]
struct RecordSummary {
    id: Uuid,
    view_key: String,
    title: String,
    body: String,
    data: Value,
    parent_id: Option<Uuid>,
    parent_title: Option<String>,
    status: String,
    revision: i32,
    created_by: String,
    updated_by: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    allowed_actions: Vec<String>,
}

fn record_actions(
    view: &super::template::ViewDef,
    role: &str,
    archived: bool,
    created_by: Uuid,
    member: Uuid,
) -> Vec<String> {
    if archived {
        return vec!["view".into()];
    }
    let mut allowed: Vec<String> = actions(view, role)
        .into_iter()
        .filter(|a| !matches!(a.as_str(), "create" | "submit" | "return" | "approve"))
        .collect();
    match delete_scope(view, role).as_str() {
        "all" => allowed.push("delete".into()),
        "own" if created_by == member => allowed.push("delete".into()),
        _ => {}
    }
    allowed
}

fn summary(row: RecordRow, loaded: &Loaded, member: Uuid) -> RecordSummary {
    let view = view_for(&loaded.def, &row.view_key);
    let allowed = match view {
        Some(view) => record_actions(
            view,
            &loaded.role,
            loaded.row.archived,
            row.created_by_id,
            member,
        ),
        None => vec![],
    };
    RecordSummary {
        id: row.id,
        view_key: row.view_key,
        title: row.title,
        body: row.body,
        data: row.data,
        parent_id: row.parent_id,
        parent_title: row.parent_title,
        status: row.status,
        revision: row.revision,
        created_by: row.created_by,
        updated_by: row.updated_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
        allowed_actions: allowed,
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct RecordFilters {
    cursor: Option<String>,
    limit: Option<i64>,
    q: Option<String>,
    status: Option<String>,
    sort: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct RecordPage {
    items: Vec<RecordSummary>,
    next_cursor: Option<String>,
    total: i64,
}

#[derive(Serialize, Deserialize)]
struct Cursor {
    s: String,
    v: String,
    i: Uuid,
}

fn decode_cursor(raw: &str) -> Result<Cursor> {
    URL_SAFE_NO_PAD
        .decode(raw)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| Error::invalid("分页游标无效"))
}

fn encode_cursor(row: &RecordSummary, sort: &str) -> Result<String> {
    let value = match sort {
        "title" => row.title.clone(),
        "created" => row.created_at.to_rfc3339(),
        _ => row.updated_at.to_rfc3339(),
    };
    let cursor = Cursor {
        s: sort.into(),
        v: value,
        i: row.id,
    };
    let bytes = serde_json::to_vec(&cursor).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "游标编码失败",
        )
    })?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

async fn page(
    tx: &mut Tx,
    project_id: Uuid,
    view_key: &str,
    f: &RecordFilters,
) -> Result<(Vec<RecordRow>, i64)> {
    let sort = match f.sort.as_deref() {
        None | Some("updated") => "updated",
        Some("title") => "title",
        Some("created") => "created",
        Some(_) => return Err(Error::invalid("不支持的排序方式")),
    };
    let limit = f.limit.unwrap_or(20).clamp(1, 100);
    let q = f.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let status = f.status.as_deref().filter(|s| !s.is_empty());
    let cursor = match &f.cursor {
        Some(raw) => {
            let cursor = decode_cursor(raw)?;
            if cursor.s != sort {
                return Err(Error::invalid("分页游标与排序方式不匹配"));
            }
            Some(cursor)
        }
        None => None,
    };
    let filter = "r.deleted_at IS NULL AND r.project_id=$7 AND r.view_key=$1
        AND ($2::text IS NULL OR r.title ILIKE '%'||$2||'%' OR r.body ILIKE '%'||$2||'%')
        AND ($3::text IS NULL OR r.status=$3)";
    let rows: Vec<RecordRow> = match sort {
        "title" => {
            let sql = format!(
                "{SELECT} WHERE {filter} AND ($4::text IS NULL OR (lower(r.title),r.id) < (lower($4),$5))
                 ORDER BY lower(r.title),r.id LIMIT $6"
            );
            sqlx::query_as(&sql)
                .bind(view_key)
                .bind(q)
                .bind(status)
                .bind(cursor.as_ref().map(|c| c.v.as_str()))
                .bind(cursor.as_ref().map(|c| c.i))
                .bind(limit)
                .bind(project_id)
                .fetch_all(&mut **tx)
                .await?
        }
        _ => {
            let (column, order) = if sort == "created" {
                ("r.created_at", "r.created_at DESC,r.id DESC")
            } else {
                ("r.updated_at", "r.updated_at DESC,r.id DESC")
            };
            let at: Option<DateTime<Utc>> = match &cursor {
                Some(cursor) => Some(
                    cursor
                        .v
                        .parse()
                        .map_err(|_| Error::invalid("分页游标无效"))?,
                ),
                None => None,
            };
            let sql = format!(
                "{SELECT} WHERE {filter} AND ($4::timestamptz IS NULL OR ({column},r.id) < ($4,$5))
                 ORDER BY {order} LIMIT $6"
            );
            sqlx::query_as(&sql)
                .bind(view_key)
                .bind(q)
                .bind(status)
                .bind(at)
                .bind(cursor.as_ref().map(|c| c.i))
                .bind(limit)
                .bind(project_id)
                .fetch_all(&mut **tx)
                .await?
        }
    };
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM records r WHERE r.deleted_at IS NULL AND r.project_id=$3 AND r.view_key=$1
         AND ($2::text IS NULL OR r.title ILIKE '%'||$2||'%' OR r.body ILIKE '%'||$2||'%')
         AND ($4::text IS NULL OR r.status=$4)"
    )
    .bind(view_key)
    .bind(q)
    .bind(project_id)
    .bind(status)
    .fetch_one(&mut **tx)
    .await?;
    Ok((rows, total))
}

#[utoipa::path(operation_id = "record_list", get,path="/projects/{id}/views/{key}/records",params(RecordFilters),responses((status=200,body=RecordPage),(status=403)))]
async fn list(
    mut a: Auth,
    Path((id, key)): Path<(Uuid, String)>,
    Query(f): Query<RecordFilters>,
) -> Result<Json<RecordPage>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &key) else {
        return a.deny("views.read", &format!("{id}/{key}")).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("views.read", &format!("{id}/{key}")).await;
    }
    let (rows, total) = page(&mut a.tx, id, &key, &f).await?;
    let sort = f.sort.as_deref().unwrap_or("updated");
    let member = a.member;
    let limit = f.limit.unwrap_or(20).clamp(1, 100);
    let summaries: Vec<RecordSummary> = rows
        .into_iter()
        .map(|row| summary(row, &loaded, member))
        .collect();
    let next_cursor = if summaries.len() as i64 == limit {
        summaries
            .last()
            .map(|last| encode_cursor(last, sort))
            .transpose()?
    } else {
        None
    };
    Ok(Json(RecordPage {
        items: summaries,
        next_cursor,
        total,
    }))
}

async fn record_project(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<(RecordRow, Loaded)>> {
    let Some(loaded) = load(tx, member, admin, project_id).await? else {
        return Ok(None);
    };
    let row: Option<RecordRow> = sqlx::query_as(&format!(
        "{SELECT} WHERE r.id=$1 AND r.project_id=$2 AND r.deleted_at IS NULL"
    ))
    .bind(record_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row.map(|row| (row, loaded)))
}

fn field_errors(errors: Vec<ValidationError>) -> Error {
    Error::detail(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_input",
        "记录字段校验失败",
        json!({ "field_errors": errors }),
    )
}

/// Audit suffix for HTML custom fields. The audit log records field keys and
/// the resulting revision, never the source content.
fn html_audit_suffix(
    view: &super::template::ViewDef,
    data: &Map<String, Value>,
    revision: i32,
) -> String {
    let keys: Vec<&str> = view
        .fields
        .iter()
        .filter(|field| !field.system && field.kind == "html" && data.contains_key(&field.key))
        .map(|field| field.key.as_str())
        .collect();
    if keys.is_empty() {
        String::new()
    } else {
        format!(" v{revision} html_fields={}", keys.join(","))
    }
}

fn readonly(loaded: &Loaded) -> Result<()> {
    if loaded.row.archived {
        return Err(Error::detail(
            StatusCode::FORBIDDEN,
            "forbidden",
            "项目已归档，只读",
            json!({}),
        ));
    }
    Ok(())
}

/// Fields that are written by workflow completion (payment triggering).
/// Generic record create/update must not be able to forge them, otherwise
/// payment gates can be skipped.
fn controlled_field(view: &super::template::ViewDef, key: &str) -> bool {
    match key {
        "triggered" | "triggered_at" => view.key == "payments",
        _ => false,
    }
}

fn controlled_errors(
    view: &super::template::ViewDef,
    input: &Map<String, Value>,
    creating: bool,
) -> Vec<ValidationError> {
    input
        .iter()
        .filter_map(|(key, value)| {
            if !controlled_field(view, key) {
                return None;
            }
            // Creating a record may initialise the flag to false/null; any
            // attempt to complete it, and every later write, is rejected.
            let initial = creating && (value.is_null() || value.as_bool() == Some(false));
            if initial {
                None
            } else {
                Some(ValidationError {
                    path: key.clone(),
                    message: "该字段由流程维护，不能通过记录接口写入".into(),
                })
            }
        })
        .collect()
}

/// Validates custom field values against the view definition and fills defaults.
#[allow(clippy::too_many_arguments)]
pub(super) async fn validate_data(
    tx: &mut Tx,
    project_id: Uuid,
    def: &super::template::TemplateDef,
    view: &super::template::ViewDef,
    role: &str,
    input: &Map<String, Value>,
    current: Option<&Map<String, Value>>,
    creating: bool,
) -> Result<Map<String, Value>> {
    let mut errors = controlled_errors(view, input, creating);
    let mut data = current.cloned().unwrap_or_default();
    for key in input.keys() {
        match view.fields.iter().find(|f| &f.key == key) {
            None => errors.push(ValidationError {
                path: key.clone(),
                message: "字段不在当前视图定义中".into(),
            }),
            Some(field) if field.system => errors.push(ValidationError {
                path: key.clone(),
                message: "系统字段不能通过自定义数据写入".into(),
            }),
            Some(_) => {}
        }
    }
    for (key, value) in input {
        if value.is_null() {
            data.remove(key);
        } else {
            data.insert(key.clone(), value.clone());
        }
    }
    for field in view.fields.iter().filter(|f| !f.system) {
        if creating
            && !data.contains_key(&field.key)
            && let Some(default) = &field.default
        {
            data.insert(field.key.clone(), default.clone());
        }
        if field.kind == "html"
            && data
                .get(&field.key)
                .and_then(Value::as_str)
                .is_some_and(|text| text.trim().is_empty())
        {
            // Blank HTML is empty even when it contains only whitespace. Only
            // non-empty content is stored verbatim.
            data.remove(&field.key);
        }
        let value = data.get(&field.key);
        let missing = match value {
            None | Some(Value::Null) => true,
            Some(v) if matches!(v.as_str(), Some("")) && field.kind == "member" => true,
            _ => false,
        };
        if missing {
            if field.required {
                errors.push(ValidationError {
                    path: field.key.clone(),
                    message: format!("{}为必填字段", field.name),
                });
            }
            continue;
        }
        let value = value.unwrap();
        if field.kind == "html" {
            if super::html_store::HtmlRef::from_value(value).is_some() {
                continue;
            }
            let Some(text) = value.as_str() else {
                errors.push(ValidationError {
                    path: field.key.clone(),
                    message: format!("{}的值必须是 HTML 文本或文件引用", field.name),
                });
                continue;
            };
            let max = html_max_bytes(field);
            if text.len() > max {
                errors.push(ValidationError {
                    path: field.key.clone(),
                    message: format!("{}的 HTML 内容超过 {} 字节上限", field.name, max),
                });
                continue;
            }
        } else if !super::template::type_ok(field, value) {
            errors.push(ValidationError {
                path: field.key.clone(),
                message: format!("{}的值与字段类型或选项不一致", field.name),
            });
            continue;
        }
        if field.kind == "member"
            && let Some(member) = value.as_str()
        {
            let member_id: Option<Uuid> = member.parse().ok();
            let exists: bool = match member_id {
                Some(member_id) => {
                    sqlx::query_scalar(
                        "SELECT EXISTS(SELECT FROM memberships WHERE id=$1 AND active)",
                    )
                    .bind(member_id)
                    .fetch_one(&mut **tx)
                    .await?
                }
                None => false,
            };
            if !exists {
                errors.push(ValidationError {
                    path: field.key.clone(),
                    message: format!("{}选择的成员不存在", field.name),
                });
            }
        }
        if field.kind == "record"
            && let Some(record) = value.as_str()
        {
            let record_id: Option<Uuid> = record.parse().ok();
            let ok: bool = match record_id {
                Some(record_id) => {
                    let target_view = field.ref_view.as_deref().unwrap_or("");
                    sqlx::query_scalar(
                        "SELECT EXISTS(SELECT FROM records WHERE id=$1 AND view_key=$2 AND project_id=$3 AND deleted_at IS NULL)",
                    )
                    .bind(record_id)
                    .bind(target_view)
                    .bind(project_id)
                    .fetch_one(&mut **tx)
                    .await?
                }
                None => false,
            };
            if !ok {
                errors.push(ValidationError {
                    path: field.key.clone(),
                    message: format!("{}引用的记录不存在", field.name),
                });
            } else if !view_for(def, field.ref_view.as_deref().unwrap_or(""))
                .is_some_and(|target| has_action(target, role, "view"))
            {
                errors.push(ValidationError {
                    path: field.key.clone(),
                    message: format!("{}引用的记录所在视图无权查看", field.name),
                });
            }
        }
    }
    if !errors.is_empty() {
        return Err(field_errors(errors));
    }
    Ok(data)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn externalize_html_data(
    tx: &mut Tx,
    tenant: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    view: &super::template::ViewDef,
    data: &mut Map<String, Value>,
    actor: Option<Uuid>,
    run_id: Option<Uuid>,
) -> Result<()> {
    for field in view.fields.iter().filter(|field| field.kind == "html") {
        let Some(value) = data.get(&field.key).cloned() else {
            continue;
        };
        if let Some(text) = value.as_str() {
            if text.trim().is_empty() {
                data.remove(&field.key);
                continue;
            }
            let reference = super::html_store::save_record_version(
                tx,
                tenant,
                project_id,
                record_id,
                &field.key,
                text.as_bytes(),
                actor,
                run_id,
            )
            .await?;
            data.insert(field.key.clone(), reference.into_value());
            continue;
        }
        let reference = super::html_store::HtmlRef::from_value(&value)
            .ok_or_else(|| Error::invalid("HTML 字段必须是文本或有效的文件引用"))?;
        let expected_path = format!("record-html/{record_id}/{}.html", field.key);
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM record_html_documents d
               JOIN record_html_document_versions v ON v.document_id=d.id AND v.tenant_id=d.tenant_id
               WHERE d.tenant_id=$1 AND d.project_id=$2 AND d.record_id=$3 AND d.field_key=$4
                 AND d.id=$5 AND v.id=$6 AND d.path=$7
             )",
        )
        .bind(tenant)
        .bind(project_id)
        .bind(record_id)
        .bind(&field.key)
        .bind(reference.document_id)
        .bind(reference.version_id)
        .bind(&expected_path)
        .fetch_one(&mut **tx)
        .await?;
        if !valid || reference.path != expected_path {
            return Err(Error::invalid("HTML 文件引用不属于当前记录字段"));
        }
    }
    Ok(())
}

pub(super) fn without_inline_html(
    view: &super::template::ViewDef,
    data: &Map<String, Value>,
) -> Map<String, Value> {
    let mut output = data.clone();
    for field in view.fields.iter().filter(|field| field.kind == "html") {
        if output.get(&field.key).is_some_and(Value::is_string) {
            output.remove(&field.key);
        }
    }
    output
}

fn validate_required_title(view: &super::template::ViewDef, title: &str) -> Result<()> {
    let required = view
        .fields
        .iter()
        .find(|f| f.key == "title")
        .is_some_and(|f| f.required);
    if required && title.trim().is_empty() {
        return Err(field_errors(vec![ValidationError {
            path: "title".into(),
            message: "标题为必填字段".into(),
        }]));
    }
    Ok(())
}

async fn check_parent(
    tx: &mut Tx,
    project_id: Uuid,
    view_key: &str,
    parent_id: Uuid,
    self_id: Option<Uuid>,
) -> Result<()> {
    if Some(parent_id) == self_id {
        return Err(Error::invalid("父级记录不能是自身"));
    }
    let parent: Option<String> = sqlx::query_scalar(
        "SELECT view_key FROM records WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
    )
    .bind(parent_id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(parent_view) = parent else {
        return Err(Error::invalid("父级记录不存在"));
    };
    if parent_view != view_key {
        return Err(Error::invalid("父级记录必须属于当前视图"));
    }
    let mut cursor = Some(parent_id);
    let mut hops = 0;
    while let Some(current) = cursor {
        if Some(current) == self_id {
            return Err(Error::invalid("父级关系不能形成循环引用"));
        }
        hops += 1;
        if hops > 100 {
            return Err(Error::invalid("记录层级过深"));
        }
        cursor = sqlx::query_scalar("SELECT parent_id FROM records WHERE id=$1 AND project_id=$2")
            .bind(current)
            .bind(project_id)
            .fetch_one(&mut **tx)
            .await?;
    }
    Ok(())
}

#[derive(Deserialize, ToSchema)]
struct RecordInput {
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    data: Map<String, Value>,
    parent_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
struct RecordMutation {
    request_id: Uuid,
    record_id: Uuid,
    revision: i32,
}

#[utoipa::path(operation_id = "record_create", post,path="/projects/{id}/views/{key}/records",request_body=RecordInput,responses((status=200,body=RecordMutation),(status=403),(status=422)))]
async fn create(
    mut a: Auth,
    axum::extract::State(app): axum::extract::State<App>,
    Path((project_id, key)): Path<(Uuid, String)>,
    Json(input): Json<RecordInput>,
) -> Result<Json<RecordMutation>> {
    a = a.require("projects").await?;
    let created = create_record_core(
        &mut a,
        project_id,
        &key,
        input.title,
        input.body,
        input.data,
        input.parent_id,
    )
    .await?;
    let pool = a.pool.clone();
    let (tenant, member, admin) = (a.tenant, a.member, a.admin);
    let request_id = a
        .finish_id(
            "records.create",
            format!("{project_id}/{}{}", created.record_id, created.audit_suffix),
        )
        .await?;
    if super::workflow::process_record_event(
        &pool,
        tenant,
        member,
        admin,
        created.event,
        app.git_root(),
    )
    .await
    .is_err()
    {
        tracing::error!("record create event processing failed");
    }
    Ok(Json(RecordMutation {
        request_id,
        record_id: created.record_id,
        revision: 1,
    }))
}

pub(crate) struct RecordCreated {
    pub(crate) record_id: Uuid,
    pub(crate) audit_suffix: String,
    pub(crate) event: super::workflow::RecordEvent,
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_record_core(
    a: &mut Auth,
    project_id: Uuid,
    key: &str,
    title: String,
    body: String,
    data: Map<String, Value>,
    parent_id: Option<Uuid>,
) -> Result<RecordCreated> {
    let request_id = a.request_id();
    create_record_with_actor(
        &mut a.tx, a.member, a.admin, request_id, project_id, key, title, body, data, parent_id,
    )
    .await
}

/// Shared transactional implementation for browser, repository-issue and MCP
/// record creation. The caller owns the transaction, audit and post-commit
/// event processing so all entry points retain their original semantics.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_record_with_actor(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    request_id: Uuid,
    project_id: Uuid,
    key: &str,
    title: String,
    body: String,
    data: Map<String, Value>,
    parent_id: Option<Uuid>,
) -> Result<RecordCreated> {
    let loaded = load(tx, member, admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, key) else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "项目视图不存在",
        ));
    };
    if !has_action(view, &loaded.role, "create") {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前项目角色不能在该视图创建记录",
        ));
    }
    readonly(&loaded)?;
    validate_required_title(view, &title)?;
    let mut data = validate_data(
        tx,
        project_id,
        &loaded.def,
        view,
        &loaded.role,
        &data,
        None,
        true,
    )
    .await?;
    if let Some(parent) = parent_id {
        check_parent(tx, project_id, key, parent, None).await?;
    }
    let title = title.trim();
    if title.chars().count() > 200 {
        return Err(field_errors(vec![ValidationError {
            path: "title".into(),
            message: "标题不能超过 200 个字符".into(),
        }]));
    }
    let event_old = super::workflow::default_event_data(view);
    let record_id = record_service::Writer {
        project: project_id,
        member,
        run: None,
    }
    .create(tx, view, title, &body, &mut data, parent_id)
    .await?;
    let audit_suffix = html_audit_suffix(view, &data, 1);
    let event_new = super::workflow::event_data(&data, title, &body, "draft");
    // Optional project-configured automatic planning for this record view.
    // Runs in a savepoint so a planning problem never blocks record creation.
    super::plan::auto_plan_new_record(tx, &loaded, member, request_id, record_id, key).await;
    super::workflow::attach_output(tx, &loaded.def, &loaded, record_id, key, member, admin).await?;
    let event = super::workflow::RecordEvent {
        event_id: Uuid::new_v4(),
        project_id,
        view_key: key.to_owned(),
        record_id,
        kind: "create".into(),
        old: event_old,
        new: event_new,
    };
    Ok(RecordCreated {
        record_id,
        audit_suffix,
        event,
    })
}

#[utoipa::path(operation_id = "record_detail", get,path="/projects/{id}/records/{record}",responses((status=200,body=RecordSummary),(status=403),(status=404)))]
async fn detail(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RecordSummary>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.read", &record_id.to_string()).await;
    }
    let member = a.member;
    Ok(Json(summary(row, &loaded, member)))
}

#[derive(Deserialize, ToSchema)]
pub(crate) struct RecordPatch {
    pub(crate) expected_revision: i32,
    pub(crate) title: Option<String>,
    pub(crate) body: Option<String>,
    #[serde(default)]
    pub(crate) data: Option<Map<String, Value>>,
    #[serde(default)]
    pub(crate) parent_id: Option<Option<Uuid>>,
}

pub(crate) struct RecordUpdated {
    pub(crate) record_id: Uuid,
    pub(crate) revision: i32,
    pub(crate) audit_suffix: String,
    pub(crate) event: super::workflow::RecordEvent,
}

#[utoipa::path(operation_id = "record_patch", patch,path="/projects/{id}/records/{record}",request_body=RecordPatch,responses((status=200,body=RecordMutation),(status=403),(status=409),(status=422)))]
async fn patch(
    mut a: Auth,
    axum::extract::State(app): axum::extract::State<App>,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<RecordPatch>,
) -> Result<Json<RecordMutation>> {
    a = a.require("projects").await?;
    let updated =
        match update_record_with_actor(&mut a.tx, a.member, a.admin, project_id, record_id, input)
            .await
        {
            Err(error) if record_update_denied(&error) => {
                return a.deny("records.update", &record_id.to_string()).await;
            }
            outcome => outcome?,
        };
    let pool = a.pool.clone();
    let (tenant, member, admin) = (a.tenant, a.member, a.admin);
    let request_id = a
        .finish_id(
            "records.update",
            format!("{project_id}/{record_id}{}", updated.audit_suffix),
        )
        .await?;
    if super::workflow::process_record_event(
        &pool,
        tenant,
        member,
        admin,
        updated.event,
        app.git_root(),
    )
    .await
    .is_err()
    {
        tracing::error!("record update event processing failed");
    }
    Ok(Json(RecordMutation {
        request_id,
        record_id: updated.record_id,
        revision: updated.revision,
    }))
}

fn update_access_denied() -> Error {
    Error::new(StatusCode::FORBIDDEN, "forbidden", "当前账号没有此权限")
}

fn record_update_denied(error: &Error) -> bool {
    error.0 == StatusCode::FORBIDDEN && error.1 == "forbidden" && error.2 == "当前账号没有此权限"
}

/// Shared transactional implementation for browser and MCP record updates.
/// Callers perform their own audit and process the returned event after commit.
pub(crate) async fn update_record_with_actor(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    project_id: Uuid,
    record_id: Uuid,
    input: RecordPatch,
) -> Result<RecordUpdated> {
    let Some((row, loaded)) = record_project(tx, member, admin, project_id, record_id).await?
    else {
        return Err(update_access_denied());
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return Err(update_access_denied());
    };
    if !record_service::editable(tx, &loaded, view, record_id, member, admin).await? {
        return Err(update_access_denied());
    }
    readonly(&loaded)?;
    if input.expected_revision != row.revision {
        let current = summary(row, &loaded, member);
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "记录版本已变化，请对比后重试",
            json!({ "current_revision": current.revision, "current": current }),
        ));
    }
    let title = input.title.unwrap_or_else(|| row.title.clone());
    validate_required_title(view, &title)?;
    if title.trim().chars().count() > 200 {
        return Err(field_errors(vec![ValidationError {
            path: "title".into(),
            message: "标题不能超过 200 个字符".into(),
        }]));
    }
    let current_data = row.data.as_object().cloned().unwrap_or_default();
    let mut data = match &input.data {
        Some(values) => {
            validate_data(
                tx,
                project_id,
                &loaded.def,
                view,
                &loaded.role,
                values,
                Some(&current_data),
                false,
            )
            .await?
        }
        None => {
            validate_data(
                tx,
                project_id,
                &loaded.def,
                view,
                &loaded.role,
                &Map::new(),
                Some(&current_data),
                false,
            )
            .await?
        }
    };
    let new_body = input.body.unwrap_or_else(|| row.body.clone());
    let parent_id = match input.parent_id {
        Some(parent) => {
            if let Some(parent) = parent {
                check_parent(tx, project_id, &row.view_key, parent, Some(record_id)).await?;
            }
            parent
        }
        None => row.parent_id,
    };
    let revision = record_service::Writer {
        project: project_id,
        member,
        run: None,
    }
    .update(
        tx,
        record_id,
        input.expected_revision,
        view,
        &mut data,
        record_service::Edit {
            title: Some(title.trim()),
            body: Some(&new_body),
            parent: Some(parent_id),
        },
    )
    .await?;
    let audit_suffix = html_audit_suffix(view, &data, revision);
    let event_old = super::workflow::event_data(&current_data, &row.title, &row.body, &row.status);
    let event_new = super::workflow::event_data(&data, &title, &new_body, &row.status);
    let event = super::workflow::RecordEvent {
        event_id: Uuid::new_v4(),
        project_id,
        view_key: row.view_key.clone(),
        record_id,
        kind: "update".into(),
        old: event_old,
        new: event_new,
    };
    Ok(RecordUpdated {
        record_id,
        revision,
        audit_suffix,
        event,
    })
}

#[utoipa::path(operation_id = "record_delete", delete,path="/projects/{id}/records/{record}",responses((status=200,body=Change),(status=403)))]
async fn delete(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.delete", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.delete", &record_id.to_string()).await;
    };
    let allowed = match delete_scope(view, &loaded.role).as_str() {
        "all" => true,
        "own" => row.created_by_id == a.member,
        _ => false,
    };
    if !allowed {
        return a.deny("records.delete", &record_id.to_string()).await;
    }
    readonly(&loaded)?;
    let linked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM records WHERE parent_id=$1 AND deleted_at IS NULL)",
    )
    .bind(record_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if linked {
        return Err(Error::invalid("存在子记录，不能删除父级记录"));
    }
    if super::workflow::record_in_active_flow(&mut a.tx, project_id, record_id).await? {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "记录正在流程中，不能删除",
            json!({}),
        ));
    }
    record_service::Writer {
        project: project_id,
        member: a.member,
        run: None,
    }
    .delete(&mut a.tx, record_id)
    .await?;
    a.finish("records.delete", format!("{project_id}/{record_id}"))
        .await
}

#[derive(Serialize, ToSchema, FromRow)]
struct RevisionMeta {
    revision: i32,
    title: String,
    status: String,
    created_by: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "record_history", get,path="/projects/{id}/records/{record}/history",responses((status=200,body=[RevisionMeta]),(status=403)))]
async fn history(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Vec<RevisionMeta>>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.read", &record_id.to_string()).await;
    }
    Ok(Json(
        sqlx::query_as(
            "SELECT v.revision,v.title,v.status,m.name created_by,v.created_at FROM record_revisions v
             JOIN memberships m ON m.id=v.created_by
             WHERE v.record_id=$1 AND v.project_id=$2 ORDER BY v.revision DESC",
        )
        .bind(record_id)
        .bind(project_id)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Serialize, ToSchema, FromRow)]
struct Revision {
    revision: i32,
    title: String,
    body: String,
    data: Value,
    parent_id: Option<Uuid>,
    status: String,
    created_by: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "record_revision", get,path="/projects/{id}/records/{record}/revisions/{revision}",responses((status=200,body=Revision),(status=403)))]
async fn revision(
    mut a: Auth,
    Path((project_id, record_id, number)): Path<(Uuid, Uuid, i32)>,
) -> Result<Json<Revision>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.read", &record_id.to_string()).await;
    }
    let found: Option<Revision> = sqlx::query_as(
        "SELECT v.revision,v.title,v.body,v.data,v.parent_id,v.status,m.name created_by,v.created_at
         FROM record_revisions v JOIN memberships m ON m.id=v.created_by
         WHERE v.record_id=$1 AND v.project_id=$2 AND v.revision=$3",
    )
    .bind(record_id)
    .bind(project_id)
    .bind(number)
    .fetch_optional(&mut *a.tx)
    .await?;
    found
        .map(Json)
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "记录版本不存在"))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct HtmlContentQuery {
    revision: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct HtmlContentView {
    record_id: Uuid,
    field_key: String,
    revision: i32,
    document_id: Option<Uuid>,
    version_id: Option<Uuid>,
    path: Option<String>,
    sha256: String,
    size: i64,
    content: String,
}

async fn html_value_bytes(
    tx: &mut Tx,
    project_id: Uuid,
    record_id: Uuid,
    field_key: &str,
    value: Option<&Value>,
) -> Result<(Option<super::html_store::HtmlRef>, Vec<u8>, String, i64)> {
    let Some(value) = value else {
        let bytes = Vec::new();
        return Ok((None, bytes, super::html_store::sha256(&[]), 0));
    };
    let (reference, bytes, expected_sha, expected_size) = if let Some(text) = value.as_str() {
        // Compatibility for installations that have not run the owner migration
        // yet. New writes never take this branch.
        (
            None,
            text.as_bytes().to_vec(),
            super::html_store::sha256(text.as_bytes()),
            text.len() as i64,
        )
    } else {
        let reference = super::html_store::HtmlRef::from_value(value)
            .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "HTML 文件引用无效"))?;
        let metadata: Option<(String, String, i64)> = sqlx::query_as(
            "SELECT v.storage_key,v.sha256,v.size FROM record_html_documents d
             JOIN record_html_document_versions v ON v.document_id=d.id AND v.tenant_id=d.tenant_id
             WHERE d.tenant_id=current_tenant() AND d.project_id=$1 AND d.record_id=$2
               AND d.field_key=$3 AND d.id=$4 AND v.id=$5 AND d.path=$6",
        )
        .bind(project_id)
        .bind(record_id)
        .bind(field_key)
        .bind(reference.document_id)
        .bind(reference.version_id)
        .bind(&reference.path)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((storage_key, sha256, size)) = metadata else {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "HTML 文件版本不存在",
            ));
        };
        let bytes = super::html_store::read(&storage_key).await?;
        (Some(reference), bytes, sha256, size)
    };
    if bytes.len() as i64 != expected_size || super::html_store::sha256(&bytes) != expected_sha {
        return Err(Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "html_content_corrupt",
            "HTML 文件校验失败",
        ));
    }
    Ok((reference, bytes, expected_sha, expected_size))
}

#[utoipa::path(operation_id="record_html_content",get,path="/projects/{id}/records/{record}/html/{fieldKey}",params(("id"=Uuid,Path),("record"=Uuid,Path),("fieldKey"=String,Path),HtmlContentQuery),responses((status=200,body=HtmlContentView),(status=403),(status=404)))]
async fn html_content(
    mut a: Auth,
    Path((project_id, record_id, field_key)): Path<(Uuid, Uuid, String)>,
    Query(query): Query<HtmlContentQuery>,
) -> Result<Json<HtmlContentView>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.read", record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.read", record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.read", record_id.to_string()).await;
    }
    if !view
        .fields
        .iter()
        .any(|field| field.key == field_key && field.kind == "html" && !field.system)
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "HTML 字段不存在",
        ));
    }
    let (number, data) = if let Some(number) = query.revision {
        let data: Value = sqlx::query_scalar(
            "SELECT data FROM record_revisions WHERE tenant_id=current_tenant()
             AND project_id=$1 AND record_id=$2 AND revision=$3",
        )
        .bind(project_id)
        .bind(record_id)
        .bind(number)
        .fetch_optional(&mut *a.tx)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "记录版本不存在"))?;
        (number, data)
    } else {
        (row.revision, row.data.clone())
    };
    let value = data.get(&field_key).cloned();
    let (reference, bytes, expected_sha, expected_size) =
        html_value_bytes(&mut a.tx, project_id, record_id, &field_key, value.as_ref()).await?;
    let content = String::from_utf8(bytes).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "html_content_corrupt",
            "HTML 文件不是有效的 UTF-8 文本",
        )
    })?;
    Ok(Json(HtmlContentView {
        record_id,
        field_key,
        revision: number,
        document_id: reference.as_ref().map(|value| value.document_id),
        version_id: reference.as_ref().map(|value| value.version_id),
        path: reference.map(|value| value.path),
        sha256: expected_sha,
        size: expected_size,
        content,
    }))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct HtmlAgentSessionQuery {
    /// 必填：支持字段编辑的项目授权。
    binding_id: Uuid,
}

#[utoipa::path(operation_id="record_html_agent_session",post,path="/projects/{id}/records/{record}/html/{fieldKey}/agent-session",params(("id"=Uuid,Path),("record"=Uuid,Path),("fieldKey"=String,Path), HtmlAgentSessionQuery),responses((status=200,body=super::agent_workspace::RecordHtmlSessionView),(status=403),(status=404),(status=409),(status=422)))]
async fn html_agent_session(
    mut a: Auth,
    Path((project_id, record_id, field_key)): Path<(Uuid, Uuid, String)>,
    Query(query): Query<HtmlAgentSessionQuery>,
) -> Result<Json<super::agent_workspace::RecordHtmlSessionView>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.update", record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.update", record_id.to_string()).await;
    };
    let Some(field) = view
        .fields
        .iter()
        .find(|field| field.key == field_key && field.kind == "html" && !field.system)
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "HTML 字段不存在",
        ));
    };
    let can_update =
        record_service::editable(&mut a.tx, &loaded, view, record_id, a.member, a.admin).await?;
    if !can_update {
        return a.deny("records.update", record_id.to_string()).await;
    }
    readonly(&loaded)?;
    let (_, bytes, _, _) = html_value_bytes(
        &mut a.tx,
        project_id,
        record_id,
        &field_key,
        row.data.get(&field_key),
    )
    .await?;
    let session = super::agent_workspace::create_record_html_session(
        &mut a,
        project_id,
        record_id,
        &field_key,
        &field.name,
        &row.title,
        row.revision,
        &bytes,
        query.binding_id,
    )
    .await?;
    a.finish_audit(
        "records.html.agent_session.create",
        format!(
            "{project_id}/{record_id}/{field_key}/{}",
            session.session_id
        ),
    )
    .await?;
    Ok(Json(session))
}

#[derive(Serialize, ToSchema, FromRow)]
struct LinkView {
    id: Uuid,
    kind: String,
    direction: String,
    record_id: Uuid,
    title: String,
    view_key: String,
    to_revision: Option<i32>,
    created_at: DateTime<Utc>,
}

async fn link_rows(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<LinkView>> {
    let mut rows: Vec<LinkView> = sqlx::query_as(
        "SELECT l.id,l.kind,
           CASE WHEN l.from_record_id=$1 THEN 'out' ELSE 'in' END direction,
           CASE WHEN l.from_record_id=$1 THEN l.to_record_id ELSE l.from_record_id END record_id,
           CASE WHEN l.from_record_id=$1 AND l.to_revision IS NOT NULL THEN
             COALESCE((SELECT rv.title FROM record_revisions rv
               WHERE rv.project_id=l.project_id AND rv.record_id=other.id AND rv.revision=l.to_revision),
               other.title,'')
           ELSE COALESCE(other.title,'') END title,
           CASE WHEN l.from_record_id=$1 AND l.to_revision IS NOT NULL THEN
             COALESCE((SELECT rv.view_key FROM record_revisions rv
               WHERE rv.project_id=l.project_id AND rv.record_id=other.id AND rv.revision=l.to_revision),
               other.view_key,'')
           ELSE COALESCE(other.view_key,'') END view_key,
           l.to_revision,l.created_at
         FROM record_links l LEFT JOIN records other
           ON other.id = CASE WHEN l.from_record_id=$1 THEN l.to_record_id ELSE l.from_record_id END
         WHERE l.project_id=$2 AND (l.from_record_id=$1 OR l.to_record_id=$1)
         ORDER BY l.created_at,l.id",
    )
    .bind(record_id)
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    // A link may cross views. Only expose targets whose view the current user
    // is allowed to read, otherwise titles/revisions leak through links.
    rows.retain(|link| {
        view_for(&loaded.def, &link.view_key)
            .is_some_and(|view| has_action(view, &loaded.role, "view"))
    });
    Ok(rows)
}

#[utoipa::path(operation_id = "record_links", get,path="/projects/{id}/records/{record}/links",responses((status=200,body=[LinkView]),(status=403)))]
async fn links(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Vec<LinkView>>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.read", &record_id.to_string()).await;
    }
    Ok(Json(
        link_rows(&mut a.tx, &loaded, project_id, record_id).await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct LinkInput {
    to_record_id: Uuid,
    #[serde(default = "default_kind")]
    kind: String,
    #[serde(default)]
    to_revision: Option<i32>,
}

fn default_kind() -> String {
    "related".into()
}

#[utoipa::path(operation_id = "record_add_link", post,path="/projects/{id}/records/{record}/links",request_body=LinkInput,responses((status=200,body=Change),(status=403),(status=422)))]
async fn add_link(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<LinkInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "update") {
        return a.deny("records.update", &record_id.to_string()).await;
    }
    readonly(&loaded)?;
    if input.to_record_id == record_id {
        return Err(Error::invalid("不能把记录关联到自身"));
    }
    let target: Option<String> = sqlx::query_scalar(
        "SELECT view_key FROM records WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL",
    )
    .bind(input.to_record_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(target_view) = target else {
        return Err(Error::invalid("关联的记录不存在"));
    };
    if !view_for(&loaded.def, &target_view)
        .is_some_and(|view| has_action(view, &loaded.role, "view"))
    {
        return a
            .deny("records.link", &input.to_record_id.to_string())
            .await;
    }
    let kind = input.kind.trim();
    if kind.is_empty() || kind.chars().count() > 40 {
        return Err(Error::invalid("关联类型应为 1 到 40 个字符"));
    }
    if let Some(revision) = input.to_revision {
        if revision < 1 {
            return Err(Error::invalid("关联版本必须为正整数"));
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM record_revisions
             WHERE project_id=$1 AND record_id=$2 AND revision=$3)",
        )
        .bind(project_id)
        .bind(input.to_record_id)
        .bind(revision)
        .fetch_one(&mut *a.tx)
        .await?;
        if !exists {
            return Err(Error::invalid("关联的记录版本不存在"));
        }
    }
    sqlx::query(
        "INSERT INTO record_links(tenant_id,project_id,from_record_id,to_record_id,kind,to_revision,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)
         ON CONFLICT(tenant_id,project_id,from_record_id,to_record_id,kind) DO NOTHING",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(input.to_record_id)
    .bind(kind)
    .bind(input.to_revision)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish(
        "records.link",
        format!("{project_id}/{record_id}->{}", input.to_record_id),
    )
    .await
}

#[utoipa::path(operation_id = "record_remove_link", delete,path="/projects/{id}/records/{record}/links/{link}",responses((status=200,body=Change),(status=403)))]
async fn remove_link(
    mut a: Auth,
    Path((project_id, record_id, link_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "update") {
        return a.deny("records.update", &record_id.to_string()).await;
    }
    readonly(&loaded)?;
    let affected = sqlx::query(
        "DELETE FROM record_links WHERE id=$1 AND project_id=$2 AND (from_record_id=$3 OR to_record_id=$3)",
    )
    .bind(link_id)
    .bind(project_id)
    .bind(record_id)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if affected == 0 {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "关联不存在"));
    }
    a.finish(
        "records.unlink",
        format!("{project_id}/{record_id}/{link_id}"),
    )
    .await
}

#[derive(Serialize, ToSchema, FromRow)]
struct CommentView {
    id: Uuid,
    body: String,
    author: String,
    created_at: DateTime<Utc>,
}

async fn comment_rows(tx: &mut Tx, project_id: Uuid, record_id: Uuid) -> Result<Vec<CommentView>> {
    Ok(sqlx::query_as(
        "SELECT c.id,c.body,m.name author,c.created_at FROM comments c
         JOIN memberships m ON m.id=c.author_id
         WHERE c.project_id=$1 AND c.record_id=$2 ORDER BY c.created_at,c.id",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_all(&mut **tx)
    .await?)
}

#[derive(Deserialize, ToSchema)]
struct CommentInput {
    body: String,
}

#[utoipa::path(operation_id = "record_add_comment", post,path="/projects/{id}/records/{record}/comments",request_body=CommentInput,responses((status=200,body=Change),(status=403),(status=422)))]
async fn add_comment(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<CommentInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.comment", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.comment", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.comment", &record_id.to_string()).await;
    }
    readonly(&loaded)?;
    let body = input.body.trim();
    if body.is_empty() || body.chars().count() > 4000 {
        return Err(Error::invalid("评论应为 1 到 4000 个字符"));
    }
    sqlx::query(
        "INSERT INTO comments(tenant_id,project_id,record_id,author_id,body)
         VALUES(current_tenant(),$1,$2,$3,$4)",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(a.member)
    .bind(body)
    .execute(&mut *a.tx)
    .await?;
    a.finish("records.comment", format!("{project_id}/{record_id}"))
        .await
}

#[utoipa::path(operation_id = "record_remove_comment", delete,path="/projects/{id}/records/{record}/comments/{comment}",responses((status=200,body=Change),(status=403)))]
async fn remove_comment(
    mut a: Auth,
    Path((project_id, record_id, comment_id)): Path<(Uuid, Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.comment", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.comment", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.comment", &record_id.to_string()).await;
    }
    readonly(&loaded)?;
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM comments WHERE id=$1 AND project_id=$2 AND record_id=$3
          AND (author_id=$4 OR $5))",
    )
    .bind(comment_id)
    .bind(project_id)
    .bind(record_id)
    .bind(a.member)
    .bind(loaded.role == "owner")
    .fetch_one(&mut *a.tx)
    .await?;
    if !allowed {
        return a.deny("records.comment", &record_id.to_string()).await;
    }
    sqlx::query("DELETE FROM comments WHERE id=$1 AND project_id=$2")
        .bind(comment_id)
        .bind(project_id)
        .execute(&mut *a.tx)
        .await?;
    a.finish(
        "records.comment.remove",
        format!("{project_id}/{record_id}/{comment_id}"),
    )
    .await
}

async fn attachment_permission(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    project_id: Uuid,
    record_id: Uuid,
    write: bool,
) -> Result<Option<(RecordRow, Loaded)>> {
    let Some((row, loaded)) = record_project(tx, member, admin, project_id, record_id).await?
    else {
        return Ok(None);
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return Ok(None);
    };
    let needed = if write { "update" } else { "view" };
    if !has_action(view, &loaded.role, needed) {
        return Ok(None);
    }
    Ok(Some((row, loaded)))
}

#[derive(Deserialize, ToSchema)]
struct AttachmentInput {
    name: String,
    content_type: String,
    /// Base64 encoded file content.
    data: String,
}

#[utoipa::path(operation_id = "record_add_attachment", post,path="/projects/{id}/records/{record}/attachments",request_body=AttachmentInput,responses((status=200,body=Change),(status=403),(status=422)))]
async fn add_attachment(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<AttachmentInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let Some((_row, loaded)) =
        attachment_permission(&mut a.tx, a.member, a.admin, project_id, record_id, true).await?
    else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    readonly(&loaded)?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 200 {
        return Err(Error::invalid("附件名称应为 1 到 200 个字符"));
    }
    let content_type = input.content_type.trim();
    if content_type.is_empty() {
        return Err(Error::invalid("附件类型不能为空"));
    }
    let encoded = input.data.trim();
    let content = STANDARD
        .decode(encoded)
        .or_else(|_| URL_SAFE_NO_PAD.decode(encoded))
        .map_err(|_| Error::invalid("附件内容编码无效"))?;
    if content.is_empty() {
        return Err(Error::invalid("附件内容不能为空"));
    }
    if content.len() > 5 * 1024 * 1024 {
        return Err(Error::invalid("附件不能超过 5MB"));
    }
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version),0)+1 FROM attachments
         WHERE project_id=$1 AND record_id=$2 AND name=$3",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(name)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO attachments(tenant_id,project_id,record_id,name,content_type,size,content,uploaded_by,version)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(name)
    .bind(content_type)
    .bind(content.len() as i32)
    .bind(&content)
    .bind(a.member)
    .bind(version)
    .execute(&mut *a.tx)
    .await?;
    a.finish("records.attach", format!("{project_id}/{record_id}"))
        .await
}

#[derive(FromRow)]
struct AttachmentRow {
    name: String,
    content_type: String,
    content: Vec<u8>,
    record_id: Uuid,
}

fn content_disposition(name: &str) -> String {
    let mut encoded = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename*=UTF-8''{encoded}")
}

#[utoipa::path(operation_id = "record_download_attachment", get,path="/projects/{id}/attachments/{attachment}",responses((status=200),(status=403)))]
async fn download_attachment(
    mut a: Auth,
    Path((project_id, attachment_id)): Path<(Uuid, Uuid)>,
) -> Result<Response> {
    a = a.require("projects").await?;
    let row: Option<AttachmentRow> = sqlx::query_as(
        "SELECT a.name,a.content_type,a.content,a.record_id FROM attachments a
         WHERE a.id=$1 AND a.project_id=$2",
    )
    .bind(attachment_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(attachment) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "附件不存在"));
    };
    if attachment_permission(
        &mut a.tx,
        a.member,
        a.admin,
        project_id,
        attachment.record_id,
        false,
    )
    .await?
    .is_none()
    {
        return a.deny("records.read", &attachment_id.to_string()).await;
    }
    Response::builder()
        .header(header::CONTENT_TYPE, attachment.content_type)
        .header(
            header::CONTENT_DISPOSITION,
            content_disposition(&attachment.name),
        )
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(attachment.content))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "附件读取失败",
            )
        })
}

#[utoipa::path(operation_id = "record_remove_attachment", delete,path="/projects/{id}/attachments/{attachment}",responses((status=200,body=Change),(status=403)))]
async fn remove_attachment(
    mut a: Auth,
    Path((project_id, attachment_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let row: Option<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT record_id,uploaded_by FROM attachments WHERE id=$1 AND project_id=$2",
    )
    .bind(attachment_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((record_id, uploaded_by)) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "附件不存在"));
    };
    let Some((_row, loaded)) =
        attachment_permission(&mut a.tx, a.member, a.admin, project_id, record_id, true).await?
    else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    readonly(&loaded)?;
    if uploaded_by != a.member && loaded.role != "owner" {
        return a.deny("records.update", &record_id.to_string()).await;
    }
    sqlx::query("DELETE FROM attachments WHERE id=$1 AND project_id=$2")
        .bind(attachment_id)
        .bind(project_id)
        .execute(&mut *a.tx)
        .await?;
    a.finish(
        "records.detach",
        format!("{project_id}/{record_id}/{attachment_id}"),
    )
    .await
}

/// Detail payload assembled by the record detail page. Comments, attachments
/// and links are returned together to keep the page consistent.
#[derive(Serialize, ToSchema)]
struct RecordDetail {
    record: RecordSummary,
    parent: Option<RecordParent>,
    links: Vec<LinkView>,
    comments: Vec<CommentView>,
    attachments: Vec<AttachmentMeta>,
    history: Vec<RevisionMeta>,
    tasks: Vec<super::workflow::TaskView>,
    waits: Vec<super::workflow::WaitView>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct RecordParent {
    id: Uuid,
    title: String,
    view_key: String,
}

#[derive(Serialize, ToSchema, FromRow)]
struct AttachmentMeta {
    id: Uuid,
    name: String,
    version: i32,
    content_type: String,
    size: i32,
    uploaded_by: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "record_record_detail", get,path="/projects/{id}/records/{record}/detail",responses((status=200,body=RecordDetail),(status=403)))]
async fn record_detail(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<RecordDetail>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.read", &record_id.to_string()).await;
    };
    if !has_action(view, &loaded.role, "view") {
        return a.deny("records.read", &record_id.to_string()).await;
    }
    let member = a.member;
    let parent = sqlx::query_as(
        "SELECT p.id,p.title,p.view_key FROM records p WHERE p.id=$1 AND p.project_id=$2 AND p.deleted_at IS NULL",
    )
    .bind(row.parent_id)
    .bind(project_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let links = link_rows(&mut a.tx, &loaded, project_id, record_id).await?;
    let comments = comment_rows(&mut a.tx, project_id, record_id).await?;
    let attachments: Vec<AttachmentMeta> = sqlx::query_as(
        "SELECT a.id,a.name,a.version,a.content_type,a.size,m.name uploaded_by,a.created_at FROM attachments a
         JOIN memberships m ON m.id=a.uploaded_by
         WHERE a.project_id=$1 AND a.record_id=$2 ORDER BY a.created_at,a.id",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let history: Vec<RevisionMeta> = sqlx::query_as(
        "SELECT v.revision,v.title,v.status,m.name created_by,v.created_at FROM record_revisions v
         JOIN memberships m ON m.id=v.created_by
         WHERE v.record_id=$1 AND v.project_id=$2 ORDER BY v.revision DESC",
    )
    .bind(record_id)
    .bind(project_id)
    .fetch_all(&mut *a.tx)
    .await?;
    let tasks = super::workflow::tasks_for_record(
        &mut a.tx,
        &loaded.def,
        project_id,
        record_id,
        &row.view_key,
        row.created_by_id,
        &loaded.role,
        a.member,
        a.admin,
    )
    .await?;
    let waits = super::workflow::waits_for_record(
        &mut a.tx,
        project_id,
        record_id,
        &loaded.role,
        a.member,
        a.admin,
    )
    .await?;
    Ok(Json(RecordDetail {
        record: summary(row, &loaded, member),
        parent,
        links,
        comments,
        attachments,
        history,
        tasks,
        waits,
    }))
}
