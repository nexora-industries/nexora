use super::project::{Loaded, actions, delete_scope, has_action, load, view_for};
use super::template::ValidationError;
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

/// Fields that are written by workflow completion (acceptance sign-off and
/// payment triggering). Generic record create/update must not be able to forge
/// them, otherwise approval, archive and payment gates can be skipped.
fn controlled_field(view: &super::template::ViewDef, key: &str) -> bool {
    match key {
        "signed" => view
            .extensions
            .iter()
            .any(|extension| extension == "batch_acceptance"),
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
async fn validate_data(
    tx: &mut Tx,
    project_id: Uuid,
    def: &super::template::TemplateDef,
    view: &super::template::ViewDef,
    role: &str,
    input: &Map<String, Value>,
    current: Option<&Map<String, Value>>,
    creating: bool,
) -> Result<Map<String, Value>> {
    let mut errors = Vec::new();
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
        if !super::template::type_ok(field, value) {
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
            } else if let Some(record_id) = record_id
                && view
                    .extensions
                    .iter()
                    .any(|extension| extension == "iteration_board")
            {
                let target_view_key = field.ref_view.as_deref().unwrap_or("");
                if def.views.iter().any(|candidate| {
                    candidate.key == target_view_key
                        && candidate
                            .extensions
                            .iter()
                            .any(|extension| extension == "requirement_change")
                }) {
                    let status: Option<String> = sqlx::query_scalar(
                        "SELECT status FROM records
                         WHERE id=$1 AND view_key=$2 AND project_id=$3 AND deleted_at IS NULL",
                    )
                    .bind(record_id)
                    .bind(target_view_key)
                    .bind(project_id)
                    .fetch_optional(&mut **tx)
                    .await?;
                    if status.as_deref() != Some("approved") {
                        errors.push(ValidationError {
                            path: field.key.clone(),
                            message: format!("{}引用的需求尚未通过评审", field.name),
                        });
                    }
                }
            }
        }
    }
    if view
        .extensions
        .iter()
        .any(|extension| extension == "requirement_change")
    {
        let disposition = data
            .get("disposition")
            .and_then(Value::as_str)
            .unwrap_or("");
        if matches!(disposition, "已纳入" | "已交付") {
            if data.get("effort_days").and_then(Value::as_f64).is_none() {
                errors.push(ValidationError {
                    path: "effort_days".into(),
                    message: "纳入批次的需求必须登记工期".into(),
                });
            }
            if data.get("cost").and_then(Value::as_f64).is_none() {
                errors.push(ValidationError {
                    path: "cost".into(),
                    message: "纳入批次的需求必须登记费用".into(),
                });
            }
            if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
                errors.push(ValidationError {
                    path: "confirmed".into(),
                    message: "纳入批次的需求必须完成双方确认".into(),
                });
            }
            if data
                .get("confirmation")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .is_empty()
            {
                errors.push(ValidationError {
                    path: "confirmation".into(),
                    message: "纳入批次的需求必须登记确认凭证".into(),
                });
            }
        }
        if disposition == "已取消" {
            if data
                .get("cancel_approval")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .is_empty()
            {
                errors.push(ValidationError {
                    path: "cancel_approval".into(),
                    message: "取消需求必须登记批准凭证".into(),
                });
            }
            if data.get("cancel_confirmed").and_then(Value::as_bool) != Some(true) {
                errors.push(ValidationError {
                    path: "cancel_confirmed".into(),
                    message: "取消需求必须确认".into(),
                });
            }
            if data.get("cancel_code_checked").and_then(Value::as_bool) != Some(true) {
                errors.push(ValidationError {
                    path: "cancel_code_checked".into(),
                    message: "取消需求必须核对已合并代码".into(),
                });
            }
            if data.get("cancel_switch_checked").and_then(Value::as_bool) != Some(true) {
                errors.push(ValidationError {
                    path: "cancel_switch_checked".into(),
                    message: "取消需求必须核对功能开关".into(),
                });
            }
            if data.get("cancel_shared_retained").and_then(Value::as_bool) != Some(true) {
                errors.push(ValidationError {
                    path: "cancel_shared_retained".into(),
                    message: "取消需求必须确认共用接口已保留".into(),
                });
            }
            if data
                .get("cancel_regression")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .is_empty()
            {
                errors.push(ValidationError {
                    path: "cancel_regression".into(),
                    message: "取消需求必须登记共用接口回归结果".into(),
                });
            }
        }
    }
    if view
        .extensions
        .iter()
        .any(|extension| extension == "requirement_change")
        && def
            .views
            .iter()
            .any(|candidate| candidate.key == "acceptances")
        && data.get("disposition").and_then(Value::as_str) == Some("已交付")
    {
        let batch = data
            .get("batch")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if batch.is_empty() {
            errors.push(ValidationError {
                path: "batch".into(),
                message: "已交付需求必须绑定批次".into(),
            });
        } else {
            let accepted: bool = sqlx::query_scalar(
                "SELECT EXISTS(
                   SELECT 1 FROM records
                   WHERE project_id=$1 AND view_key='acceptances' AND deleted_at IS NULL
                     AND data->>'batch'=$2
                     AND COALESCE((data->>'signed')::boolean,false)
                 )",
            )
            .bind(project_id)
            .bind(batch)
            .fetch_one(&mut **tx)
            .await?;
            if !accepted {
                errors.push(ValidationError {
                    path: "disposition".into(),
                    message: "已交付需求缺少已签收的验收单".into(),
                });
            }
        }
    }
    if !errors.is_empty() {
        return Err(field_errors(errors));
    }
    Ok(data)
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
    Path((project_id, key)): Path<(Uuid, String)>,
    Json(input): Json<RecordInput>,
) -> Result<Json<RecordMutation>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &key) else {
        return a
            .deny("records.create", &format!("{project_id}/{key}"))
            .await;
    };
    if !has_action(view, &loaded.role, "create") {
        return a
            .deny("records.create", &format!("{project_id}/{key}"))
            .await;
    }
    readonly(&loaded)?;
    validate_required_title(view, &input.title)?;
    let invalid = controlled_errors(view, &input.data, true);
    if !invalid.is_empty() {
        return Err(field_errors(invalid));
    }
    let data = validate_data(
        &mut a.tx,
        project_id,
        &loaded.def,
        view,
        &loaded.role,
        &input.data,
        None,
        true,
    )
    .await?;
    if let Some(parent) = input.parent_id {
        check_parent(&mut a.tx, project_id, &key, parent, None).await?;
    }
    let title = input.title.trim();
    if title.chars().count() > 200 {
        return Err(field_errors(vec![ValidationError {
            path: "title".into(),
            message: "标题不能超过 200 个字符".into(),
        }]));
    }
    let event_old = super::workflow::default_event_data(view);
    let event_new = super::workflow::event_data(&data, title, &input.body, "draft");
    let pool = a.pool.clone();
    let (tenant, member, admin) = (a.tenant, a.member, a.admin);
    let record_id: Uuid = sqlx::query_scalar(
        "INSERT INTO records(tenant_id,project_id,view_key,title,body,data,parent_id,created_by,updated_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$7) RETURNING id",
    )
    .bind(project_id)
    .bind(&key)
    .bind(title)
    .bind(&input.body)
    .bind(Value::Object(data))
    .bind(input.parent_id)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO record_revisions(tenant_id,project_id,record_id,revision,view_key,title,body,data,parent_id,status,created_by)
         SELECT tenant_id,project_id,id,revision,view_key,title,body,data,parent_id,status,created_by FROM records WHERE id=$1",
    )
    .bind(record_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE projects SET updated_at=now() WHERE id=$1")
        .bind(project_id)
        .execute(&mut *a.tx)
        .await?;
    super::workflow::attach_output(
        &mut a.tx,
        &loaded.def,
        &loaded,
        record_id,
        &key,
        a.member,
        a.admin,
    )
    .await?;
    let request_id = a
        .finish_id("records.create", format!("{project_id}/{record_id}"))
        .await?;
    let event = super::workflow::RecordEvent {
        event_id: Uuid::new_v4(),
        project_id,
        view_key: key,
        record_id,
        kind: "create".into(),
        old: event_old,
        new: event_new,
    };
    if super::workflow::process_record_event(&pool, tenant, member, admin, event)
        .await
        .is_err()
    {
        eprintln!("record create event processing failed");
    }
    Ok(Json(RecordMutation {
        request_id,
        record_id,
        revision: 1,
    }))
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
struct RecordPatch {
    expected_revision: i32,
    title: Option<String>,
    body: Option<String>,
    #[serde(default)]
    data: Option<Map<String, Value>>,
    #[serde(default)]
    parent_id: Option<Option<Uuid>>,
}

#[utoipa::path(operation_id = "record_patch", patch,path="/projects/{id}/records/{record}",request_body=RecordPatch,responses((status=200,body=RecordMutation),(status=403),(status=409),(status=422)))]
async fn patch(
    mut a: Auth,
    Path((project_id, record_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<RecordPatch>,
) -> Result<Json<RecordMutation>> {
    a = a.require("projects").await?;
    let Some((row, loaded)) =
        record_project(&mut a.tx, a.member, a.admin, project_id, record_id).await?
    else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    let Some(view) = view_for(&loaded.def, &row.view_key) else {
        return a.deny("records.update", &record_id.to_string()).await;
    };
    let flow_access = super::workflow::record_flow_access(
        &mut a.tx,
        &loaded.def,
        &loaded,
        record_id,
        &row.view_key,
        "update",
        a.member,
        a.admin,
    )
    .await?;
    let can_update = match flow_access {
        super::workflow::RecordFlowAccess::NotInFlow => has_action(view, &loaded.role, "update"),
        super::workflow::RecordFlowAccess::Allowed => true,
        super::workflow::RecordFlowAccess::Denied => false,
    };
    if !can_update {
        return a.deny("records.update", &record_id.to_string()).await;
    }
    readonly(&loaded)?;
    if view
        .extensions
        .iter()
        .any(|extension| extension == "batch_acceptance")
        && row.data.get("signed").and_then(Value::as_bool) == Some(true)
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "已签收验收单不可修改，请新建增补批次",
        ));
    }
    if input.expected_revision != row.revision {
        let current = summary(row, &loaded, a.member);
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
    if let Some(values) = &input.data {
        let invalid = controlled_errors(view, values, false);
        if !invalid.is_empty() {
            return Err(field_errors(invalid));
        }
    }
    let current_data = row.data.as_object().cloned().unwrap_or_default();
    let data = match &input.data {
        Some(values) => {
            validate_data(
                &mut a.tx,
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
                &mut a.tx,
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
    let event_old = super::workflow::event_data(&current_data, &row.title, &row.body, &row.status);
    let event_new = super::workflow::event_data(&data, &title, &new_body, &row.status);
    let pool = a.pool.clone();
    let (tenant, member, admin) = (a.tenant, a.member, a.admin);
    let parent_id = match input.parent_id {
        Some(parent) => {
            if let Some(parent) = parent {
                check_parent(
                    &mut a.tx,
                    project_id,
                    &row.view_key,
                    parent,
                    Some(record_id),
                )
                .await?;
            }
            parent
        }
        None => row.parent_id,
    };
    sqlx::query(
        "UPDATE records SET title=$1,body=$2,data=$3,parent_id=$4,revision=revision+1,updated_by=$5,updated_at=now()
         WHERE id=$6 AND project_id=$7",
    )
    .bind(title.trim())
    .bind(&new_body)
    .bind(Value::Object(data))
    .bind(parent_id)
    .bind(a.member)
    .bind(record_id)
    .bind(project_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO record_revisions(tenant_id,project_id,record_id,revision,view_key,title,body,data,parent_id,status,created_by)
         SELECT tenant_id,project_id,id,revision,view_key,title,body,data,parent_id,status,updated_by FROM records WHERE id=$1",
    )
    .bind(record_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE projects SET updated_at=now() WHERE id=$1")
        .bind(project_id)
        .execute(&mut *a.tx)
        .await?;
    let request_id = a
        .finish_id("records.update", format!("{project_id}/{record_id}"))
        .await?;
    let event = super::workflow::RecordEvent {
        event_id: Uuid::new_v4(),
        project_id,
        view_key: row.view_key.clone(),
        record_id,
        kind: "update".into(),
        old: event_old,
        new: event_new,
    };
    if super::workflow::process_record_event(&pool, tenant, member, admin, event)
        .await
        .is_err()
    {
        eprintln!("record update event processing failed");
    }
    Ok(Json(RecordMutation {
        request_id,
        record_id,
        revision: row.revision + 1,
    }))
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
    if view
        .extensions
        .iter()
        .any(|extension| extension == "batch_acceptance")
        && row.data.get("signed").and_then(Value::as_bool) == Some(true)
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "已签收验收单不可删除",
        ));
    }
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
    sqlx::query(
        "UPDATE records SET deleted_at=now(),updated_by=$1,updated_at=now() WHERE id=$2 AND project_id=$3",
    )
    .bind(a.member)
    .bind(record_id)
    .bind(project_id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("UPDATE projects SET updated_at=now() WHERE id=$1")
        .bind(project_id)
        .execute(&mut *a.tx)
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
