use super::template::{ROLES, TemplateDef, ViewDef};
use super::*;
use axum::extract::Query;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

pub(super) fn parse(snapshot: &Value) -> Result<TemplateDef> {
    serde_json::from_value(snapshot.clone()).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "项目模板快照无法解析",
        )
    })
}

pub(super) fn has_action(view: &ViewDef, role: &str, action: &str) -> bool {
    view.permissions
        .get(role)
        .is_some_and(|actions| actions.iter().any(|a| a == action))
}

pub(super) fn actions(view: &ViewDef, role: &str) -> Vec<String> {
    view.permissions.get(role).cloned().unwrap_or_default()
}

pub(super) fn delete_scope(view: &ViewDef, role: &str) -> String {
    view.delete_scope
        .get(role)
        .cloned()
        .unwrap_or_else(|| "none".into())
}

pub(super) fn view_for<'a>(def: &'a TemplateDef, key: &str) -> Option<&'a ViewDef> {
    def.views.iter().find(|v| v.key == key)
}

#[derive(FromRow, Clone)]
pub(super) struct ProjectRow {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub template_id: Option<Uuid>,
    pub template_name: String,
    pub template_version: i32,
    pub snapshot: Value,
    pub archived: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub(super) struct Loaded {
    pub row: ProjectRow,
    pub role: String,
    pub def: TemplateDef,
}

/// Loads a project the authenticated member can access. Tenant administrators
/// act as owners of tenant projects; ordinary members need a project membership.
pub(super) async fn load(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    id: Uuid,
) -> Result<Option<Loaded>> {
    let row: Option<ProjectRow> = sqlx::query_as(
        "SELECT p.id,p.name,p.description,p.template_id,p.template_name,p.template_version,p.snapshot,
           p.archived,p.created_at,p.updated_at
         FROM projects p WHERE p.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let role: Option<String> = sqlx::query_scalar(
        "SELECT COALESCE(pm.role, CASE WHEN $3 THEN 'owner' END)
         FROM projects p LEFT JOIN project_members pm
           ON pm.project_id=p.id AND pm.membership_id=$2
         WHERE p.id=$1",
    )
    .bind(id)
    .bind(member)
    .bind(admin)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    let Some(role) = role else {
        return Ok(None);
    };
    let def = parse(&row.snapshot)?;
    Ok(Some(Loaded { row, role, def }))
}

fn label<'a>(value: &'a str, message: &'static str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 80 {
        return Err(Error::invalid(message));
    }
    Ok(value)
}

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, create))
        .routes(routes!(detail, patch))
        .routes(routes!(members, add_member))
        .routes(routes!(edit_member, remove_member))
        .routes(routes!(views))
        .routes(routes!(view))
        .routes(routes!(preferences))
        .routes(routes!(upgrade_preview, upgrade))
        .routes(routes!(extension_overview))
        .routes(routes!(iteration_board))
        .routes(routes!(verification_release))
        .routes(routes!(requirement_change))
        .routes(routes!(batch_acceptance))
        .routes(routes!(contract_performance))
        .routes(routes!(check))
}

#[derive(Serialize, ToSchema, FromRow)]
struct ProjectSummary {
    id: Uuid,
    name: String,
    description: String,
    template_name: String,
    template_version: i32,
    archived: bool,
    role: String,
    member_count: i64,
    record_count: i64,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct ProjectFilters {
    q: Option<String>,
    archived: Option<bool>,
}

#[utoipa::path(operation_id = "project_list", get,path="/projects",params(ProjectFilters),responses((status=200,body=[ProjectSummary]),(status=403)))]
async fn list(mut a: Auth, Query(f): Query<ProjectFilters>) -> Result<Json<Vec<ProjectSummary>>> {
    a = a.require("projects").await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT p.id,p.name,p.description,p.template_name,p.template_version,p.archived,
               COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) role,
               (SELECT count(*) FROM project_members m WHERE m.project_id=p.id) member_count,
               (SELECT count(*) FROM records r WHERE r.project_id=p.id AND r.deleted_at IS NULL) record_count,
               p.updated_at
             FROM projects p LEFT JOIN project_members pm
               ON pm.project_id=p.id AND pm.membership_id=$1
             WHERE COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) IS NOT NULL
               AND ($3::text IS NULL OR p.name ILIKE '%'||$3||'%' OR p.description ILIKE '%'||$3||'%')
               AND ($4::bool IS NULL OR p.archived=$4)
             ORDER BY p.updated_at DESC,p.id",
        )
        .bind(a.member)
        .bind(a.admin)
        .bind(f.q.as_deref().map(str::trim).filter(|q| !q.is_empty()))
        .bind(f.archived)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct ProjectInput {
    name: String,
    #[serde(default)]
    description: String,
    template_id: Uuid,
}

#[derive(Serialize, ToSchema)]
struct ProjectMutation {
    request_id: Uuid,
    project_id: Uuid,
}

#[utoipa::path(operation_id = "project_create", post,path="/projects",request_body=ProjectInput,responses((status=200,body=ProjectMutation),(status=403),(status=404),(status=422)))]
async fn create(mut a: Auth, Json(input): Json<ProjectInput>) -> Result<Json<ProjectMutation>> {
    a = a.require("projects").await?;
    let name = label(&input.name, "项目名称应为 1 到 80 个字符")?;
    type TemplateSnapshot = (String, i32, Value, Option<Value>, Option<i32>, bool);
    let template: Option<TemplateSnapshot> = sqlx::query_as(
        "SELECT name,version,draft,published,published_version,publish_enabled FROM templates WHERE id=$1",
    )
    .bind(input.template_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((template_name, version, draft, published, published_version, publish_enabled)) =
        template
    else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模板不存在"));
    };
    let (snapshot, used_version) = if publish_enabled {
        let Some(published) = published else {
            return Err(Error::invalid("模板尚未发布"));
        };
        (published, published_version.unwrap_or(version))
    } else {
        (draft, version)
    };
    let def = parse(&snapshot)?;
    if def.views.is_empty() {
        return Err(Error::invalid("模板缺少视图，不能创建项目"));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO projects(tenant_id,name,description,template_id,template_name,template_version,snapshot,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(name)
    .bind(input.description.trim())
    .bind(input.template_id)
    .bind(&template_name)
    .bind(used_version)
    .bind(&snapshot)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role) VALUES(current_tenant(),$1,$2,'owner')",
    )
    .bind(id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id(
            "projects.create",
            format!("{id} template={}", input.template_id),
        )
        .await?;
    Ok(Json(ProjectMutation {
        request_id,
        project_id: id,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct ProjectDetail {
    id: Uuid,
    name: String,
    description: String,
    template_id: Option<Uuid>,
    template_name: String,
    template_version: i32,
    archived: bool,
    role: String,
    member_count: i64,
    record_count: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "project_detail", get,path="/projects/{id}",responses((status=200,body=ProjectDetail),(status=403)))]
async fn detail(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<ProjectDetail>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let record_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM records WHERE project_id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let member_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM project_members WHERE project_id=$1")
            .bind(id)
            .fetch_one(&mut *a.tx)
            .await?;
    Ok(Json(ProjectDetail {
        id: loaded.row.id,
        name: loaded.row.name,
        description: loaded.row.description,
        template_id: loaded.row.template_id,
        template_name: loaded.row.template_name,
        template_version: loaded.row.template_version,
        archived: loaded.row.archived,
        role: loaded.role,
        member_count,
        record_count,
        created_at: loaded.row.created_at,
        updated_at: loaded.row.updated_at,
    }))
}

#[derive(Deserialize, ToSchema)]
struct ProjectPatch {
    name: Option<String>,
    description: Option<String>,
    archived: Option<bool>,
}

#[utoipa::path(operation_id = "project_patch", patch,path="/projects/{id}",request_body=ProjectPatch,responses((status=200,body=Change),(status=403),(status=422)))]
async fn patch(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<ProjectPatch>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.role != "owner" {
        return a.deny("projects.manage", &id.to_string()).await;
    }
    let archived = input.archived.unwrap_or(loaded.row.archived);
    if archived && !loaded.row.archived {
        let blockers = archive_blockers(&mut a.tx, &loaded, id).await?;
        if !blockers.is_empty() {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "conflict",
                "项目结项条件未满足",
                json!({"blockers":blockers}),
            ));
        }
    }
    let name = match input.name {
        Some(value) => label(&value, "项目名称应为 1 到 80 个字符")?.to_string(),
        None => loaded.row.name,
    };
    let description = input
        .description
        .map(|v| v.trim().to_string())
        .unwrap_or(loaded.row.description);
    sqlx::query(
        "UPDATE projects SET name=$1,description=$2,archived=$3,updated_at=now() WHERE id=$4",
    )
    .bind(&name)
    .bind(&description)
    .bind(archived)
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish(
        if archived {
            "projects.archive"
        } else {
            "projects.update"
        },
        id,
    )
    .await
}

#[derive(Serialize, ToSchema)]
struct UpgradeChange {
    path: String,
    message: String,
}

#[derive(Serialize, ToSchema)]
struct UpgradeBlocker {
    path: String,
    message: String,
    count: i64,
}

#[derive(Serialize, ToSchema)]
struct UpgradePreview {
    available: bool,
    current_version: i32,
    target_version: Option<i32>,
    template_name: String,
    changes: Vec<UpgradeChange>,
    blockers: Vec<UpgradeBlocker>,
}

#[derive(Deserialize, ToSchema)]
struct UpgradeInput {
    version: i32,
}

async fn upgrade_target(
    tx: &mut Tx,
    project: &ProjectRow,
) -> Result<Option<(String, i32, TemplateDef)>> {
    let Some(template_id) = project.template_id else {
        return Ok(None);
    };
    let row: Option<(String, Option<i32>)> =
        sqlx::query_as("SELECT name,published_version FROM templates WHERE id=$1")
            .bind(template_id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some((template_name, Some(version))) = row else {
        return Ok(None);
    };
    if version <= project.template_version {
        return Ok(None);
    }
    let snapshot: Option<Value> = sqlx::query_scalar(
        "SELECT snapshot FROM template_versions WHERE template_id=$1 AND version=$2",
    )
    .bind(template_id)
    .bind(version)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(snapshot) = snapshot else {
        return Ok(None);
    };
    Ok(Some((template_name, version, parse(&snapshot)?)))
}

async fn upgrade_plan(
    tx: &mut Tx,
    project_id: Uuid,
    current: &TemplateDef,
    target: &TemplateDef,
) -> Result<(Vec<UpgradeChange>, Vec<UpgradeBlocker>)> {
    let mut changes = Vec::new();
    let mut blockers = Vec::new();
    for view in &target.views {
        if !current.views.iter().any(|old| old.key == view.key) {
            changes.push(UpgradeChange {
                path: format!("views.{}", view.key),
                message: format!("新增视图「{}」", view.name),
            });
        }
    }
    for view in &current.views {
        let Some(new_view) = target.views.iter().find(|new| new.key == view.key) else {
            let count: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM records WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL",
            )
            .bind(project_id)
            .bind(&view.key)
            .fetch_one(&mut **tx)
            .await?;
            if count > 0 {
                blockers.push(UpgradeBlocker {
                    path: format!("views.{}", view.key),
                    message: format!("移除视图「{}」仍有 {count} 条记录", view.name),
                    count,
                });
            } else {
                changes.push(UpgradeChange {
                    path: format!("views.{}", view.key),
                    message: format!("移除视图「{}」", view.name),
                });
            }
            continue;
        };
        for field in view.fields.iter().filter(|field| !field.system) {
            let path = format!("views.{}.fields.{}", view.key, field.key);
            let Some(new_field) = new_view.fields.iter().find(|new| new.key == field.key) else {
                let count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM records
                     WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL AND data ? $3",
                )
                .bind(project_id)
                .bind(&view.key)
                .bind(&field.key)
                .fetch_one(&mut **tx)
                .await?;
                if count > 0 {
                    blockers.push(UpgradeBlocker {
                        path: path.clone(),
                        message: format!("移除字段「{}」仍有 {count} 条记录包含数据", field.name),
                        count,
                    });
                } else {
                    changes.push(UpgradeChange {
                        path,
                        message: format!("移除字段「{}」", field.name),
                    });
                }
                continue;
            };
            if field.kind != new_field.kind {
                let count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM records
                     WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL AND data ? $3",
                )
                .bind(project_id)
                .bind(&view.key)
                .bind(&field.key)
                .fetch_one(&mut **tx)
                .await?;
                if count > 0 {
                    blockers.push(UpgradeBlocker {
                        path,
                        message: format!(
                            "字段「{}」类型从 {} 改为 {}，仍有 {count} 条记录包含数据",
                            field.name, field.kind, new_field.kind
                        ),
                        count,
                    });
                } else {
                    changes.push(UpgradeChange {
                        path,
                        message: format!("字段「{}」类型改为 {}", field.name, new_field.kind),
                    });
                }
                continue;
            }
            if new_field.required && !field.required {
                let count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM records
                     WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL
                       AND COALESCE(data->>$3,'')=''",
                )
                .bind(project_id)
                .bind(&view.key)
                .bind(&field.key)
                .fetch_one(&mut **tx)
                .await?;
                if count > 0 {
                    blockers.push(UpgradeBlocker {
                        path: path.clone(),
                        message: format!("字段「{}」设为必填仍有 {count} 条记录为空", field.name),
                        count,
                    });
                }
            }
            if field.name != new_field.name {
                changes.push(UpgradeChange {
                    path: path.clone(),
                    message: format!("字段改名「{}」→「{}」", field.name, new_field.name),
                });
            }
            if field.required != new_field.required {
                changes.push(UpgradeChange {
                    path,
                    message: if new_field.required {
                        format!("字段「{}」设为必填", new_field.name)
                    } else {
                        format!("字段「{}」改为非必填", new_field.name)
                    },
                });
            }
        }
        for field in new_view.fields.iter().filter(|field| !field.system) {
            if view.fields.iter().any(|old| old.key == field.key) {
                continue;
            }
            let path = format!("views.{}.fields.{}", new_view.key, field.key);
            if field.required && field.default.is_none() {
                let count: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM records WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL",
                )
                .bind(project_id)
                .bind(&view.key)
                .fetch_one(&mut **tx)
                .await?;
                if count > 0 {
                    blockers.push(UpgradeBlocker {
                        path,
                        message: format!(
                            "新增必填字段「{}」但现有 {count} 条记录缺少默认值",
                            field.name
                        ),
                        count,
                    });
                    continue;
                }
            }
            changes.push(UpgradeChange {
                path,
                message: format!("新增字段「{}」", field.name),
            });
        }
    }
    Ok((changes, blockers))
}

#[utoipa::path(get,path="/projects/{id}/upgrade",responses((status=200,body=UpgradePreview),(status=403),(status=404)))]
async fn upgrade_preview(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<UpgradePreview>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let target = upgrade_target(&mut a.tx, &loaded.row).await?;
    let (available, target_version, template_name, changes, blockers) = match target {
        Some((template_name, version, target_def)) => {
            let (changes, blockers) = upgrade_plan(&mut a.tx, id, &loaded.def, &target_def).await?;
            (true, Some(version), template_name, changes, blockers)
        }
        None => {
            let name = loaded.row.template_name.clone();
            (false, None, name, Vec::new(), Vec::new())
        }
    };
    a.finish_id("projects.upgrade.preview", id).await?;
    Ok(Json(UpgradePreview {
        available,
        current_version: loaded.row.template_version,
        target_version,
        template_name,
        changes,
        blockers,
    }))
}

#[utoipa::path(post,path="/projects/{id}/upgrade",request_body=UpgradeInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn upgrade(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<UpgradeInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.role != "owner" {
        return a.deny("projects.upgrade", &id.to_string()).await;
    }
    let Some((template_name, version, target_def)) = upgrade_target(&mut a.tx, &loaded.row).await?
    else {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "没有可升级的已发布模板版本",
        ));
    };
    if input.version != version {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "模板已发布新版本，请重新预览",
        ));
    }
    let (_, blockers) = upgrade_plan(&mut a.tx, id, &loaded.def, &target_def).await?;
    if !blockers.is_empty() {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "模板升级存在数据冲突",
            json!({"blockers":blockers}),
        ));
    }
    sqlx::query(
        "UPDATE projects SET template_name=$1,template_version=$2,snapshot=$3,updated_at=now() WHERE id=$4",
    )
    .bind(&template_name)
    .bind(version)
    .bind(serde_json::to_value(&target_def).unwrap())
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("projects.upgrade", id).await
}

#[derive(Deserialize)]
struct ExtensionQuery {
    view: String,
}

#[derive(Serialize, ToSchema)]
struct OverviewView {
    key: String,
    name: String,
    records: i64,
}

#[derive(Serialize, ToSchema)]
struct ProjectOverview {
    view_key: String,
    generated_at: DateTime<Utc>,
    views: Vec<OverviewView>,
    pending_tasks: i64,
    failed_tasks: i64,
    overdue_tasks: i64,
    active_instances: i64,
    waiting_items: i64,
}

#[utoipa::path(get,path="/projects/{id}/extensions/project_overview",params(("view"=String,Query)),responses((status=200,body=ProjectOverview),(status=403),(status=404)))]
async fn extension_overview(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<ExtensionQuery>,
) -> Result<Json<ProjectOverview>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &query.view) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "视图不存在"));
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "project_overview")
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "视图未绑定项目概览扩展",
        ));
    }
    if !has_action(view, &loaded.role, "view") {
        return a
            .deny("projects.extensions.project_overview", &id.to_string())
            .await;
    }
    let mut views = Vec::new();
    for item in &loaded.def.views {
        if !has_action(item, &loaded.role, "view") {
            continue;
        }
        let records: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM records WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL",
        )
        .bind(id)
        .bind(&item.key)
        .fetch_one(&mut *a.tx)
        .await?;
        views.push(OverviewView {
            key: item.key.clone(),
            name: item.name.clone(),
            records,
        });
    }
    let pending_tasks: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1 AND status='pending'")
            .bind(id)
            .fetch_one(&mut *a.tx)
            .await?;
    let failed_tasks: i64 =
        sqlx::query_scalar("SELECT count(*) FROM tasks WHERE project_id=$1 AND status='failed'")
            .bind(id)
            .fetch_one(&mut *a.tx)
            .await?;
    let overdue_tasks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM tasks
         WHERE project_id=$1 AND status IN ('pending','claimed') AND due_at IS NOT NULL AND due_at < now()",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let active_instances: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow_instances WHERE project_id=$1 AND status='running'",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let waiting_items: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow_waits WHERE project_id=$1 AND status='waiting'",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish_id("projects.extensions.project_overview", id)
        .await?;
    Ok(Json(ProjectOverview {
        view_key: view.key.clone(),
        generated_at: Utc::now(),
        views,
        pending_tasks,
        failed_tasks,
        overdue_tasks,
        active_instances,
        waiting_items,
    }))
}

#[derive(Serialize, ToSchema)]
struct IterationCard {
    id: Uuid,
    title: String,
    status: String,
    revision: i32,
    iteration: String,
    data: Value,
}

#[derive(Serialize, ToSchema)]
struct IterationColumn {
    name: String,
    records: Vec<IterationCard>,
}

#[derive(Serialize, ToSchema)]
struct IterationBoard {
    view_key: String,
    generated_at: DateTime<Utc>,
    can_update: bool,
    columns: Vec<IterationColumn>,
    cycles: Vec<Vec<String>>,
}

#[utoipa::path(get,path="/projects/{id}/extensions/iteration_board",params(("view"=String,Query)),responses((status=200,body=IterationBoard),(status=403),(status=404)))]
async fn iteration_board(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<ExtensionQuery>,
) -> Result<Json<IterationBoard>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &query.view) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "视图不存在"));
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "iteration_board")
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "视图未绑定迭代看板扩展",
        ));
    }
    if !has_action(view, &loaded.role, "view") {
        return a
            .deny("projects.extensions.iteration_board", &id.to_string())
            .await;
    }
    let rows: Vec<(Uuid, String, String, i32, Value)> = sqlx::query_as(
        "SELECT id,title,status,revision,data FROM records
         WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL
         ORDER BY updated_at DESC,id DESC LIMIT 200",
    )
    .bind(id)
    .bind(&view.key)
    .fetch_all(&mut *a.tx)
    .await?;
    let record_ids: Vec<Uuid> = rows.iter().map(|row| row.0).collect();
    let mut columns: Vec<IterationColumn> = Vec::new();
    let mut titles: HashMap<Uuid, String> = HashMap::new();
    for (record_id, title, status, revision, data) in rows {
        titles.insert(record_id, title.clone());
        let iteration = data
            .get("iteration")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("未排期")
            .to_owned();
        let card = IterationCard {
            id: record_id,
            title,
            status,
            revision,
            iteration: iteration.clone(),
            data,
        };
        match columns.iter_mut().find(|column| column.name == iteration) {
            Some(column) => column.records.push(card),
            None => columns.push(IterationColumn {
                name: iteration,
                records: vec![card],
            }),
        }
    }
    let dependency_edges: Vec<(Uuid, Uuid)> = sqlx::query_as(
        "SELECT from_record_id,to_record_id FROM record_links
         WHERE project_id=$1 AND kind='depends'
           AND from_record_id=ANY($2) AND to_record_id=ANY($2)",
    )
    .bind(id)
    .bind(&record_ids)
    .fetch_all(&mut *a.tx)
    .await?;
    let cycles = find_cycles(&record_ids, &dependency_edges, &titles);
    columns.sort_by(|left, right| {
        let left_unscheduled = left.name == "未排期";
        let right_unscheduled = right.name == "未排期";
        left_unscheduled
            .cmp(&right_unscheduled)
            .then_with(|| left.name.cmp(&right.name))
    });
    let can_update = has_action(view, &loaded.role, "update");
    let view_key = view.key.clone();
    a.finish_id("projects.extensions.iteration_board", id)
        .await?;
    Ok(Json(IterationBoard {
        view_key,
        generated_at: Utc::now(),
        can_update,
        columns,
        cycles,
    }))
}

fn find_cycles(
    ids: &[Uuid],
    edges: &[(Uuid, Uuid)],
    titles: &HashMap<Uuid, String>,
) -> Vec<Vec<String>> {
    let mut adjacency: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    for (from, to) in edges {
        adjacency.entry(*from).or_default().push(*to);
    }
    fn visit(
        node: Uuid,
        adjacency: &HashMap<Uuid, Vec<Uuid>>,
        state: &mut HashMap<Uuid, u8>,
        stack: &mut Vec<Uuid>,
        cycles: &mut Vec<Vec<String>>,
        titles: &HashMap<Uuid, String>,
    ) {
        state.insert(node, 1);
        stack.push(node);
        if let Some(nexts) = adjacency.get(&node) {
            for next in nexts {
                match state.get(next).copied().unwrap_or(0) {
                    0 => visit(*next, adjacency, state, stack, cycles, titles),
                    1 => {
                        if let Some(start) = stack.iter().position(|item| item == next) {
                            let mut cycle: Vec<String> = stack[start..]
                                .iter()
                                .map(|id| titles.get(id).cloned().unwrap_or_else(|| id.to_string()))
                                .collect();
                            cycle.sort();
                            if !cycles.iter().any(|existing| existing == &cycle) {
                                cycles.push(cycle);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        state.insert(node, 2);
        stack.pop();
    }
    let mut state = HashMap::new();
    let mut stack = Vec::new();
    let mut cycles = Vec::new();
    for id in ids {
        if state.get(id).copied().unwrap_or(0) == 0 {
            visit(*id, &adjacency, &mut state, &mut stack, &mut cycles, titles);
        }
    }
    cycles.sort();
    cycles
}

#[derive(Default)]
struct BuildStats {
    total_tests: i64,
    passed: i64,
    failed: i64,
    blocked: i64,
    total_defects: i64,
    blocking_defects: i64,
    release_count: i64,
    approved_release: bool,
    rollback: bool,
}

#[derive(Serialize, ToSchema)]
struct VerificationBuild {
    build: String,
    total_tests: i64,
    passed: i64,
    failed: i64,
    blocked: i64,
    pending: i64,
    total_defects: i64,
    blocking_defects: i64,
    release_count: i64,
    approved_release: bool,
    rollback: bool,
    allowed: bool,
    blockers: Vec<String>,
}

#[derive(Serialize, ToSchema)]
struct VerificationRelease {
    id: Uuid,
    title: String,
    status: String,
    build: String,
    environment: String,
    approved: bool,
    rollback: String,
}

#[derive(Serialize, ToSchema)]
struct VerificationReleaseView {
    view_key: String,
    generated_at: DateTime<Utc>,
    builds: Vec<VerificationBuild>,
    releases: Vec<VerificationRelease>,
}

#[utoipa::path(get,path="/projects/{id}/extensions/verification_release",params(("view"=String,Query)),responses((status=200,body=VerificationReleaseView),(status=403),(status=404)))]
async fn verification_release(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<ExtensionQuery>,
) -> Result<Json<VerificationReleaseView>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &query.view) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "视图不存在"));
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "verification_release")
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "视图未绑定验证与发布扩展",
        ));
    }
    if !has_action(view, &loaded.role, "view") {
        return a
            .deny("projects.extensions.verification_release", &id.to_string())
            .await;
    }
    let visible = |key: &str| {
        loaded
            .def
            .views
            .iter()
            .any(|item| item.key == key && has_action(item, &loaded.role, "view"))
    };
    let mut builds: BTreeMap<String, BuildStats> = BTreeMap::new();
    let mut releases = Vec::new();
    if visible("tests") {
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT data FROM records WHERE project_id=$1 AND view_key='tests' AND deleted_at IS NULL",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?;
        for data in rows {
            let build = data
                .get("build")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("未指定构建")
                .to_owned();
            let stats = builds.entry(build).or_default();
            stats.total_tests += 1;
            match data.get("result").and_then(Value::as_str) {
                Some("通过") => stats.passed += 1,
                Some("失败") => stats.failed += 1,
                Some("阻塞") => stats.blocked += 1,
                _ => {}
            }
        }
    }
    if visible("defects") {
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT data FROM records WHERE project_id=$1 AND view_key='defects' AND deleted_at IS NULL",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?;
        for data in rows {
            let build = data
                .get("build")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("未指定构建")
                .to_owned();
            let stats = builds.entry(build).or_default();
            stats.total_defects += 1;
            if data.get("severity").and_then(Value::as_str) == Some("阻塞") {
                stats.blocking_defects += 1;
            }
        }
    }
    if visible("releases") {
        let rows: Vec<(Uuid, String, String, Value)> = sqlx::query_as(
            "SELECT id,title,status,data FROM records
             WHERE project_id=$1 AND view_key='releases' AND deleted_at IS NULL
             ORDER BY updated_at DESC,id DESC",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?;
        for (release_id, title, status, data) in rows {
            let build = data
                .get("build")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or("未指定构建")
                .to_owned();
            let environment = data
                .get("environment")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let approved = data
                .get("approved")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let rollback = data
                .get("rollback")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let stats = builds.entry(build.clone()).or_default();
            stats.release_count += 1;
            stats.approved_release |= approved;
            stats.rollback |= !rollback.trim().is_empty();
            releases.push(VerificationRelease {
                id: release_id,
                title,
                status,
                build,
                environment,
                approved,
                rollback,
            });
        }
    }
    let builds = builds
        .into_iter()
        .map(|(build, stats)| {
            let pending = stats.total_tests - stats.passed - stats.failed - stats.blocked;
            let mut blockers = Vec::new();
            if stats.total_tests == 0 {
                blockers.push("缺少测试用例".to_owned());
            }
            if stats.failed > 0 {
                blockers.push(format!("失败用例 {}", stats.failed));
            }
            if stats.blocked > 0 {
                blockers.push(format!("阻塞用例 {}", stats.blocked));
            }
            if pending > 0 {
                blockers.push(format!("未通过用例 {pending}"));
            }
            if stats.blocking_defects > 0 {
                blockers.push(format!("阻塞缺陷 {}", stats.blocking_defects));
            }
            if stats.release_count == 0 {
                blockers.push("尚未登记发布申请".to_owned());
            } else if !stats.approved_release {
                blockers.push("发布申请未批准".to_owned());
            }
            if stats.rollback {
                blockers.push("存在回退记录".to_owned());
            }
            VerificationBuild {
                build,
                total_tests: stats.total_tests,
                passed: stats.passed,
                failed: stats.failed,
                blocked: stats.blocked,
                pending,
                total_defects: stats.total_defects,
                blocking_defects: stats.blocking_defects,
                release_count: stats.release_count,
                approved_release: stats.approved_release,
                rollback: stats.rollback,
                allowed: blockers.is_empty(),
                blockers,
            }
        })
        .collect();
    let view_key = view.key.clone();
    a.finish_id("projects.extensions.verification_release", id)
        .await?;
    Ok(Json(VerificationReleaseView {
        view_key,
        generated_at: Utc::now(),
        builds,
        releases,
    }))
}

pub(super) async fn release_approval_blockers(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<String>> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT view_key,data FROM records
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((view_key, data)) = row else {
        return Ok(Vec::new());
    };
    let Some(view) = view_for(&loaded.def, &view_key) else {
        return Ok(Vec::new());
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "verification_release")
    {
        return Ok(Vec::new());
    }
    let build = data
        .get("build")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("");
    if build.is_empty() {
        return Ok(vec!["发布申请缺少构建标识".to_owned()]);
    }
    let mut blockers = Vec::new();
    let environment = data
        .get("environment")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !environment.is_empty()
        && let Ok(current_build) = build.parse::<i64>()
    {
        let approved: Vec<(Uuid, Value)> = sqlx::query_as(
            "SELECT id,data FROM records
             WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL
               AND status='approved' AND data->>'environment'=$3",
        )
        .bind(project_id)
        .bind(&view_key)
        .bind(environment)
        .fetch_all(&mut **tx)
        .await?;
        for (other_id, other_data) in approved {
            if other_id == record_id {
                continue;
            }
            let Some(other_build) = other_data
                .get("build")
                .and_then(Value::as_str)
                .and_then(|value| value.trim().parse::<i64>().ok())
            else {
                continue;
            };
            if other_build > current_build {
                blockers.push(format!(
                    "目标环境 {environment} 已有更新构建 {other_build} 获批"
                ));
                break;
            }
        }
    }
    let tests: Vec<Value> = sqlx::query_scalar(
        "SELECT data FROM records
         WHERE project_id=$1 AND view_key='tests' AND deleted_at IS NULL AND data->>'build'=$2",
    )
    .bind(project_id)
    .bind(build)
    .fetch_all(&mut **tx)
    .await?;
    let mut passed = 0;
    let mut failed = 0;
    let mut blocked = 0;
    for data in &tests {
        match data.get("result").and_then(Value::as_str) {
            Some("通过") => passed += 1,
            Some("失败") => failed += 1,
            Some("阻塞") => blocked += 1,
            _ => {}
        }
    }
    let total = tests.len() as i64;
    let pending = total - passed - failed - blocked;
    let blocking_defects: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM records
         WHERE project_id=$1 AND view_key='defects' AND deleted_at IS NULL
           AND data->>'build'=$2 AND data->>'severity'='阻塞'",
    )
    .bind(project_id)
    .bind(build)
    .fetch_one(&mut **tx)
    .await?;
    let rollback: bool = sqlx::query_scalar(
        "SELECT EXISTS(
           SELECT 1 FROM records
           WHERE project_id=$1 AND view_key='releases' AND deleted_at IS NULL
             AND data->>'build'=$2 AND COALESCE(data->>'rollback','')<>''
         )",
    )
    .bind(project_id)
    .bind(build)
    .fetch_one(&mut **tx)
    .await?;
    if total == 0 {
        blockers.push("缺少测试用例".to_owned());
    }
    if failed > 0 {
        blockers.push(format!("失败用例 {failed}"));
    }
    if blocked > 0 {
        blockers.push(format!("阻塞用例 {blocked}"));
    }
    if pending > 0 {
        blockers.push(format!("未通过用例 {pending}"));
    }
    if blocking_defects > 0 {
        blockers.push(format!("阻塞缺陷 {blocking_defects}"));
    }
    if environment == "生产" {
        let accepted: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM records
               WHERE project_id=$1 AND view_key='acceptances' AND deleted_at IS NULL
                 AND data->>'release'=$2
                 AND COALESCE((data->>'signed')::boolean,false)
             )",
        )
        .bind(project_id)
        .bind(record_id.to_string())
        .fetch_one(&mut **tx)
        .await?;
        if !accepted {
            blockers.push("缺少已签收的客户验收单".to_owned());
        }
    }
    if rollback {
        blockers.push("存在回退记录".to_owned());
    }
    Ok(blockers)
}

pub(super) async fn change_approval_blockers(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<String>> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT view_key,data FROM records
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((view_key, data)) = row else {
        return Ok(Vec::new());
    };
    let Some(view) = view_for(&loaded.def, &view_key) else {
        return Ok(Vec::new());
    };
    let has_baseline = view.fields.iter().any(|field| field.key == "baseline");
    let has_requirement = view.fields.iter().any(|field| field.key == "requirement");
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "requirement_change")
        || !has_baseline
        || !has_requirement
    {
        return Ok(Vec::new());
    }
    let baseline = data
        .get("baseline")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let requirement = data
        .get("requirement")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let mut blockers = Vec::new();
    if baseline.is_empty() || requirement.is_empty() {
        blockers.push("变更单缺少基线或需求引用".to_owned());
    } else {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM records
             WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL AND id<>$3
               AND data->>'baseline'=$4 AND data->>'requirement'=$5 AND status='approved'",
        )
        .bind(project_id)
        .bind(&view_key)
        .bind(record_id)
        .bind(baseline)
        .bind(requirement)
        .fetch_one(&mut **tx)
        .await?;
        if count > 0 {
            blockers.push(format!("同一基线与需求已有 {count} 个已批准变更"));
        }
    }
    if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
        blockers.push("变更未经双方确认".to_owned());
    }
    if data
        .get("confirmation")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        blockers.push("变更缺少确认凭证".to_owned());
    }
    Ok(blockers)
}

pub(super) async fn requirement_approval_blockers(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<String>> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT view_key,data FROM records
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((view_key, data)) = row else {
        return Ok(Vec::new());
    };
    let Some(view) = view_for(&loaded.def, &view_key) else {
        return Ok(Vec::new());
    };
    let has_fields = ["source", "effort_days", "cost", "confirmed", "confirmation"]
        .iter()
        .all(|key| view.fields.iter().any(|field| field.key == *key));
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "requirement_change")
        || !has_fields
    {
        return Ok(Vec::new());
    }
    let mut blockers = Vec::new();
    if data
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        blockers.push("需求未登记来源".to_owned());
    }
    if data.get("effort_days").and_then(Value::as_f64).is_none() {
        blockers.push("需求未登记工期".to_owned());
    }
    if data.get("cost").and_then(Value::as_f64).is_none() {
        blockers.push("需求未登记费用".to_owned());
    }
    if data.get("confirmed").and_then(Value::as_bool) != Some(true) {
        blockers.push("需求未经双方确认".to_owned());
    }
    if data
        .get("confirmation")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        blockers.push("需求缺少确认凭证".to_owned());
    }
    Ok(blockers)
}

pub(super) async fn acceptance_approval_blockers(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<String>> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT view_key,data FROM records
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((view_key, data)) = row else {
        return Ok(Vec::new());
    };
    let Some(view) = view_for(&loaded.def, &view_key) else {
        return Ok(Vec::new());
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "batch_acceptance")
    {
        return Ok(Vec::new());
    }
    let text = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let mut blockers = Vec::new();
    if text("items").is_empty() {
        blockers.push("验收单缺少验收项".to_owned());
    }
    if !text("leftovers").is_empty() {
        if text("recheck_date").is_empty() {
            blockers.push("附条件签收缺少复验日期".to_owned());
        }
        if text("remark").is_empty() {
            blockers.push("附条件签收缺少书面依据".to_owned());
        }
    } else if text("remark").is_empty() {
        blockers.push("验收缺少客户确认凭证".to_owned());
    }
    Ok(blockers)
}

/// Approval gates for the later software-development stages. The template
/// holds the data, but the workflow must not let a stage be approved while its
/// required stage result/evidence is still missing.
pub(super) async fn stage_approval_blockers(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
    node_key: &str,
) -> Result<Vec<String>> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT view_key,data FROM records
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((view_key, data)) = row else {
        return Ok(Vec::new());
    };
    if view_for(&loaded.def, &view_key).is_none() {
        return Ok(Vec::new());
    }
    let text = |key: &str| {
        data.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let checked = |key: &str| data.get(key).and_then(Value::as_bool) == Some(true);
    let mut blockers = Vec::new();
    match view_key.as_str() {
        "initiatives" => {
            if text("decision") != "通过" {
                blockers.push("立项决定需为通过".to_owned());
            }
        }
        "tenders" => {
            if text("final_terms").is_empty() {
                blockers.push("招标需确认最终条款清单".to_owned());
            }
            if text("responses").is_empty() {
                blockers.push("招标需登记逐条响应与偏差".to_owned());
            }
        }
        "bids" => {
            if text("receipt").is_empty() {
                blockers.push("投标需保存递交回执".to_owned());
            }
            if !matches!(text("result").as_str(), "中标" | "未中标" | "废标") {
                blockers.push("投标需登记定标结果".to_owned());
            }
        }
        "designs" => {
            if text("result") != "通过" {
                blockers.push("设计评审结论需为通过".to_owned());
            }
        }
        "code_reviews" => {
            if text("result") != "通过" {
                blockers.push("代码评审结论需为通过".to_owned());
            }
        }
        "closures" => {
            if !checked("contract_checked") {
                blockers.push("结项需核对合同义务".to_owned());
            }
            if !checked("acceptance_checked") {
                blockers.push("结项需核对验收签收".to_owned());
            }
            if !checked("payment_checked") {
                blockers.push("结项需核对款项结清".to_owned());
            }
            if !checked("warranty_checked") {
                blockers.push("结项需核对质保义务".to_owned());
            }
            if !checked("work_order_checked") {
                blockers.push("结项需核对生产工单关闭".to_owned());
            }
            if text("summary").is_empty() {
                blockers.push("结项需填写结项说明".to_owned());
            }
        }
        "contracts" if node_key == "contract_delivery" => {
            if !matches!(text("stage").as_str(), "已签署" | "履行中" | "完成") {
                blockers.push("合同尚未签署".to_owned());
            }
            if text("signed_date").is_empty() {
                blockers.push("合同需登记签署日期".to_owned());
            }
            if text("payment_terms").is_empty() {
                blockers.push("合同需登记付款节点".to_owned());
            }
        }
        _ => {}
    }
    Ok(blockers)
}

pub(super) async fn trigger_payment_nodes(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
    member: Uuid,
) -> Result<()> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT view_key,data FROM records
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((view_key, data)) = row else {
        return Ok(());
    };
    let Some(view) = view_for(&loaded.def, &view_key) else {
        return Ok(());
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "batch_acceptance")
    {
        return Ok(());
    }
    let batch = data
        .get("batch")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if batch.is_empty() {
        return Ok(());
    }
    let all_signed: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(
           SELECT 1 FROM records
           WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL
             AND data->>'batch'=$3
             AND NOT COALESCE((data->>'signed')::boolean,false)
         )",
    )
    .bind(project_id)
    .bind(&view_key)
    .bind(batch)
    .fetch_one(&mut **tx)
    .await?;
    let plans: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id,data FROM records
         WHERE project_id=$1 AND view_key='payments' AND deleted_at IS NULL
           AND data->>'batch'=$2
           AND NOT COALESCE((data->>'triggered')::boolean,false)",
    )
    .bind(project_id)
    .bind(batch)
    .fetch_all(&mut **tx)
    .await?;
    for (plan_id, plan) in plans {
        let condition = plan.get("condition").and_then(Value::as_str).unwrap_or("");
        let satisfied = match condition {
            "单条签收" => true,
            "全批签收" => all_signed,
            _ => false,
        };
        if !satisfied {
            continue;
        }
        let revision: Option<i32> = sqlx::query_scalar(
            "UPDATE records
             SET data=data || jsonb_build_object('triggered',true,'triggered_at',to_char(now(),'YYYY-MM-DD')),
               revision=revision+1,updated_by=$2,updated_at=now()
             WHERE id=$1 AND project_id=$3 AND deleted_at IS NULL RETURNING revision",
        )
        .bind(plan_id)
        .bind(member)
        .bind(project_id)
        .fetch_optional(&mut **tx)
        .await?;
        if revision.is_some() {
            sqlx::query(
                "INSERT INTO record_revisions(tenant_id,project_id,record_id,revision,view_key,title,body,data,parent_id,status,created_by)
                 SELECT tenant_id,project_id,id,revision,view_key,title,body,data,parent_id,status,updated_by FROM records WHERE id=$1",
            )
            .bind(plan_id)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

pub(super) async fn sign_acceptance_record(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<()> {
    let row: Option<String> = sqlx::query_scalar(
        "SELECT view_key FROM records
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(view_key) = row else {
        return Ok(());
    };
    let Some(view) = view_for(&loaded.def, &view_key) else {
        return Ok(());
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "batch_acceptance")
    {
        return Ok(());
    }
    sqlx::query(
        "UPDATE records SET data=data||jsonb_build_object('signed',true)
         WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn archive_blockers(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
) -> Result<Vec<String>> {
    let mut blockers = Vec::new();
    for view in &loaded.def.views {
        if view
            .extensions
            .iter()
            .any(|extension| extension == "batch_acceptance")
        {
            let unsigned: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM records
                 WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL
                   AND NOT COALESCE((data->>'signed')::boolean,false)",
            )
            .bind(project_id)
            .bind(&view.key)
            .fetch_one(&mut **tx)
            .await?;
            if unsigned > 0 {
                blockers.push(format!("验收单仍有 {unsigned} 条未签收"));
            }
        }
        if view.key == "closures" {
            let rows: Vec<(String, String, Value)> = sqlx::query_as(
                "SELECT title,status,data FROM records
                 WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL",
            )
            .bind(project_id)
            .bind(&view.key)
            .fetch_all(&mut **tx)
            .await?;
            for (title, status, data) in rows {
                if status != "approved" {
                    blockers.push(format!("结项申请「{title}」尚未获批"));
                    continue;
                }
                for (field, message) in [
                    ("contract_checked", "合同义务未核对"),
                    ("acceptance_checked", "验收未签收"),
                    ("payment_checked", "款项未结清"),
                    ("warranty_checked", "质保义务未核对"),
                    ("work_order_checked", "生产工单未关闭"),
                ] {
                    if data.get(field).and_then(Value::as_bool) != Some(true) {
                        blockers.push(format!("结项申请「{title}」{message}"));
                    }
                }
            }
        }
        if view
            .extensions
            .iter()
            .any(|extension| extension == "contract_performance")
        {
            let rows: Vec<(String, Value)> = sqlx::query_as(
                "SELECT title,data FROM records
                 WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL",
            )
            .bind(project_id)
            .bind(&view.key)
            .fetch_all(&mut **tx)
            .await?;
            for (title, data) in rows {
                if data.get("stage").and_then(Value::as_str) != Some("完成") {
                    blockers.push(format!("合同「{title}」尚未完成履约"));
                }
                if data
                    .get("obligations")
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty())
                {
                    blockers.push(format!("合同「{title}」仍有未履行项"));
                }
                if data
                    .get("handover")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .is_empty()
                {
                    blockers.push(format!("合同「{title}」尚未完成移交"));
                }
                let receivable = data
                    .get("receivable")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                let received = data.get("received").and_then(Value::as_f64).unwrap_or(0.0);
                if received + 0.000_001 < receivable {
                    blockers.push(format!("合同「{title}」款项未结清"));
                }
                if let Some(until) = data
                    .get("warranty_until")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    && let Ok(date) = NaiveDate::parse_from_str(until, "%Y-%m-%d")
                    && date > Utc::now().date_naive()
                {
                    blockers.push(format!("合同「{title}」质保未到期"));
                }
            }
        }
    }
    let unsettled: Vec<String> = sqlx::query_scalar(
        "SELECT title FROM records
         WHERE project_id=$1 AND view_key='payments' AND deleted_at IS NULL
           AND COALESCE((data->>'triggered')::boolean,false)
           AND NOT COALESCE((data->>'settled')::boolean,false)",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    for title in unsettled {
        blockers.push(format!("付款计划「{title}」尚未核销"));
    }
    if loaded
        .def
        .views
        .iter()
        .any(|view| view.key == "work_orders")
    {
        let open_work_orders: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM records
             WHERE project_id=$1 AND view_key='work_orders' AND deleted_at IS NULL
               AND status<>'approved'",
        )
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
        if open_work_orders > 0 {
            blockers.push(format!("仍有 {open_work_orders} 条工单未关闭"));
        }
    }
    Ok(blockers)
}

#[derive(Serialize, ToSchema, Clone)]
struct ImpactLink {
    id: Uuid,
    title: String,
    view_key: String,
    kind: String,
}

type LinkRow = (Uuid, Uuid, String, Uuid, String, String);

async fn project_links(
    tx: &mut Tx,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, Vec<ImpactLink>>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let links: Vec<LinkRow> = sqlx::query_as(
        "SELECT l.from_record_id,l.to_record_id,l.kind,o.id,o.title,o.view_key
         FROM record_links l
         JOIN records o ON o.id = CASE
           WHEN l.from_record_id=ANY($2) THEN l.to_record_id
           ELSE l.from_record_id
         END
         WHERE l.project_id=$1
           AND (l.from_record_id=ANY($2) OR l.to_record_id=ANY($2))",
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    let mut links_by_record: HashMap<Uuid, Vec<ImpactLink>> = HashMap::new();
    for (from, to, kind, other_id, title, view_key) in links {
        let link = ImpactLink {
            id: other_id,
            title,
            view_key,
            kind,
        };
        if ids.contains(&from) {
            links_by_record.entry(from).or_default().push(ImpactLink {
                id: link.id,
                title: link.title.clone(),
                view_key: link.view_key.clone(),
                kind: link.kind.clone(),
            });
        }
        if ids.contains(&to) {
            links_by_record.entry(to).or_default().push(link);
        }
    }
    Ok(links_by_record)
}

#[derive(Serialize, ToSchema)]
struct RequirementChangeItem {
    id: Uuid,
    title: String,
    status: String,
    revision: i32,
    previous_revision: Option<i32>,
    changed_fields: Vec<String>,
    effort_days: Option<Value>,
    cost: Option<Value>,
    confirmed: bool,
    confirmation: String,
    links: Vec<ImpactLink>,
}

#[derive(Serialize, ToSchema)]
struct RequirementChangeView {
    view_key: String,
    generated_at: DateTime<Utc>,
    items: Vec<RequirementChangeItem>,
}

type RequirementRow = (Uuid, String, String, i32, Value, Option<i32>, Option<Value>);

#[utoipa::path(get,path="/projects/{id}/extensions/requirement_change",params(("view"=String,Query)),responses((status=200,body=RequirementChangeView),(status=403),(status=404)))]
async fn requirement_change(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<ExtensionQuery>,
) -> Result<Json<RequirementChangeView>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &query.view) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "视图不存在"));
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "requirement_change")
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "视图未绑定需求与变更扩展",
        ));
    }
    if !has_action(view, &loaded.role, "view") {
        return a
            .deny("projects.extensions.requirement_change", &id.to_string())
            .await;
    }
    let rows: Vec<RequirementRow> = sqlx::query_as(
        "SELECT r.id,r.title,r.status,r.revision,r.data,v.revision,v.data
         FROM records r
         LEFT JOIN LATERAL (
           SELECT revision,data FROM record_revisions
           WHERE record_id=r.id AND revision<r.revision
           ORDER BY revision DESC LIMIT 1
         ) v ON true
         WHERE r.project_id=$1 AND r.view_key=$2 AND r.deleted_at IS NULL
         ORDER BY r.updated_at DESC,r.id DESC LIMIT 200",
    )
    .bind(id)
    .bind(&view.key)
    .fetch_all(&mut *a.tx)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|row| row.0).collect();
    let mut links_by_record = project_links(&mut a.tx, id, &ids).await?;
    let mut items = Vec::new();
    for (record_id, title, status, revision, data, previous_revision, previous_data) in rows {
        let current = data.as_object();
        let previous = previous_data.as_ref().and_then(Value::as_object);
        let mut changed_fields = Vec::new();
        if let (Some(current), Some(previous)) = (current, previous) {
            for (key, value) in current {
                if previous.get(key) != Some(value) {
                    changed_fields.push(key.clone());
                }
            }
            for key in previous.keys() {
                if !current.contains_key(key) {
                    changed_fields.push(key.clone());
                }
            }
            changed_fields.sort();
            changed_fields.dedup();
        }
        items.push(RequirementChangeItem {
            id: record_id,
            title,
            status,
            revision,
            previous_revision,
            changed_fields,
            effort_days: data
                .get("effort_days")
                .cloned()
                .filter(|value| !value.is_null()),
            cost: data.get("cost").cloned().filter(|value| !value.is_null()),
            confirmed: data
                .get("confirmed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            confirmation: data
                .get("confirmation")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            links: links_by_record.remove(&record_id).unwrap_or_default(),
        });
    }
    let view_key = view.key.clone();
    a.finish_id("projects.extensions.requirement_change", id)
        .await?;
    Ok(Json(RequirementChangeView {
        view_key,
        generated_at: Utc::now(),
        items,
    }))
}

#[derive(Serialize, ToSchema)]
struct BatchAcceptanceItem {
    id: Uuid,
    title: String,
    status: String,
    revision: i32,
    signed: bool,
    release_id: Option<Uuid>,
    release_title: Option<String>,
    items: String,
    leftovers: String,
    recheck_date: String,
    recheck_overdue: bool,
    remark: String,
    links: Vec<ImpactLink>,
}

#[derive(Serialize, ToSchema)]
struct BatchAcceptanceBatch {
    batch: String,
    total: i64,
    signed: i64,
    items: Vec<BatchAcceptanceItem>,
}

#[derive(Serialize, ToSchema)]
struct BatchAcceptanceView {
    view_key: String,
    generated_at: DateTime<Utc>,
    batches: Vec<BatchAcceptanceBatch>,
}

type AcceptanceRow = (
    Uuid,
    String,
    String,
    i32,
    Value,
    Option<Uuid>,
    Option<String>,
);

#[utoipa::path(get,path="/projects/{id}/extensions/batch_acceptance",params(("view"=String,Query)),responses((status=200,body=BatchAcceptanceView),(status=403),(status=404)))]
async fn batch_acceptance(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<ExtensionQuery>,
) -> Result<Json<BatchAcceptanceView>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &query.view) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "视图不存在"));
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "batch_acceptance")
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "视图未绑定批次与验收扩展",
        ));
    }
    if !has_action(view, &loaded.role, "view") {
        return a
            .deny("projects.extensions.batch_acceptance", &id.to_string())
            .await;
    }
    let rows: Vec<AcceptanceRow> = sqlx::query_as(
        "SELECT r.id,r.title,r.status,r.revision,r.data,rel.id,rel.title
         FROM records r
         LEFT JOIN records rel ON rel.id=NULLIF(r.data->>'release','')::uuid AND rel.project_id=r.project_id
         WHERE r.project_id=$1 AND r.view_key=$2 AND r.deleted_at IS NULL
         ORDER BY r.updated_at DESC,r.id DESC",
    )
    .bind(id)
    .bind(&view.key)
    .fetch_all(&mut *a.tx)
    .await?;
    let ids: Vec<Uuid> = rows.iter().map(|row| row.0).collect();
    let links_by_record = project_links(&mut a.tx, id, &ids).await?;
    let mut grouped: BTreeMap<String, Vec<BatchAcceptanceItem>> = BTreeMap::new();
    for (record_id, title, status, revision, data, release_id, release_title) in rows {
        let batch = data
            .get("batch")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or("未分批")
            .to_owned();
        let recheck_date = data
            .get("recheck_date")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let recheck_overdue = NaiveDate::parse_from_str(&recheck_date, "%Y-%m-%d")
            .ok()
            .is_some_and(|date| date < Utc::now().date_naive());
        let item = BatchAcceptanceItem {
            id: record_id,
            title,
            status,
            revision,
            signed: data.get("signed").and_then(Value::as_bool).unwrap_or(false),
            release_id,
            release_title,
            items: data
                .get("items")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            leftovers: data
                .get("leftovers")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            recheck_date,
            recheck_overdue,
            remark: data
                .get("remark")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            links: links_by_record.get(&record_id).cloned().unwrap_or_default(),
        };
        grouped.entry(batch).or_default().push(item);
    }
    let batches = grouped
        .into_iter()
        .map(|(batch, items)| {
            let signed = items.iter().filter(|item| item.signed).count() as i64;
            BatchAcceptanceBatch {
                batch,
                total: items.len() as i64,
                signed,
                items,
            }
        })
        .collect();
    let view_key = view.key.clone();
    a.finish_id("projects.extensions.batch_acceptance", id)
        .await?;
    Ok(Json(BatchAcceptanceView {
        view_key,
        generated_at: Utc::now(),
        batches,
    }))
}

#[derive(Serialize, ToSchema)]
struct ContractPerformanceItem {
    id: Uuid,
    title: String,
    status: String,
    revision: i32,
    stage: String,
    amount: Option<f64>,
    receivable: Option<f64>,
    received: Option<f64>,
    outstanding: Option<f64>,
    signed_date: String,
    warranty_until: String,
    handover: String,
    obligations: String,
    due_date: String,
    owner: Option<String>,
    voucher: String,
}

#[derive(Serialize, ToSchema)]
struct ContractPerformanceView {
    view_key: String,
    generated_at: DateTime<Utc>,
    total_amount: f64,
    total_receivable: f64,
    total_received: f64,
    total_outstanding: f64,
    items: Vec<ContractPerformanceItem>,
}

type ContractRow = (Uuid, String, String, i32, Value, Option<String>);

fn value_text(data: &Value, key: &str) -> String {
    data.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

#[utoipa::path(get,path="/projects/{id}/extensions/contract_performance",params(("view"=String,Query)),responses((status=200,body=ContractPerformanceView),(status=403),(status=404)))]
async fn contract_performance(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<ExtensionQuery>,
) -> Result<Json<ContractPerformanceView>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(view) = view_for(&loaded.def, &query.view) else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "视图不存在"));
    };
    if !view
        .extensions
        .iter()
        .any(|extension| extension == "contract_performance")
    {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "视图未绑定合同履约扩展",
        ));
    }
    if !has_action(view, &loaded.role, "view") {
        return a
            .deny("projects.extensions.contract_performance", &id.to_string())
            .await;
    }
    let rows: Vec<ContractRow> = sqlx::query_as(
        "SELECT r.id,r.title,r.status,r.revision,r.data,m.name
         FROM records r
         LEFT JOIN memberships m ON m.id=NULLIF(r.data->>'owner','')::uuid
         WHERE r.project_id=$1 AND r.view_key=$2 AND r.deleted_at IS NULL
         ORDER BY r.updated_at DESC,r.id DESC",
    )
    .bind(id)
    .bind(&view.key)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut total_amount = 0.0;
    let mut total_receivable = 0.0;
    let mut total_received = 0.0;
    let mut items = Vec::new();
    for (record_id, title, status, revision, data, owner) in rows {
        let amount = data.get("amount").and_then(Value::as_f64);
        let receivable = data.get("receivable").and_then(Value::as_f64);
        let received = data.get("received").and_then(Value::as_f64);
        let outstanding = match (receivable, received) {
            (Some(receivable), Some(received)) => Some(receivable - received),
            _ => None,
        };
        total_amount += amount.unwrap_or(0.0);
        total_receivable += receivable.unwrap_or(0.0);
        total_received += received.unwrap_or(0.0);
        items.push(ContractPerformanceItem {
            id: record_id,
            title,
            status,
            revision,
            stage: value_text(&data, "stage"),
            amount,
            receivable,
            received,
            outstanding,
            signed_date: value_text(&data, "signed_date"),
            warranty_until: value_text(&data, "warranty_until"),
            handover: value_text(&data, "handover"),
            obligations: value_text(&data, "obligations"),
            due_date: value_text(&data, "due_date"),
            owner,
            voucher: value_text(&data, "voucher"),
        });
    }
    let view_key = view.key.clone();
    a.finish_id("projects.extensions.contract_performance", id)
        .await?;
    Ok(Json(ContractPerformanceView {
        view_key,
        generated_at: Utc::now(),
        total_amount,
        total_receivable,
        total_received,
        total_outstanding: total_receivable - total_received,
        items,
    }))
}

#[derive(Deserialize, ToSchema)]
struct CheckInput {
    target: String,
    record_id: Option<Uuid>,
    expected_revision: Option<i32>,
}

#[derive(Serialize, ToSchema)]
struct CheckBlocker {
    code: String,
    message: String,
    object_type: String,
    object_id: Uuid,
    owner: Option<Uuid>,
    due_at: Option<DateTime<Utc>>,
    link: String,
}

#[derive(Serialize, ToSchema)]
struct CheckResult {
    allowed: bool,
    target: String,
    record_id: Option<Uuid>,
    record_revision: Option<i32>,
    blockers: Vec<CheckBlocker>,
}

fn blocker_meta(data: &Value) -> (Option<Uuid>, Option<DateTime<Utc>>) {
    let owner = data
        .get("owner")
        .and_then(Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok());
    let due = ["due_date", "due"]
        .iter()
        .find_map(|key| {
            data.get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
        .and_then(|value| {
            if let Ok(date) = NaiveDate::parse_from_str(value, "%Y-%m-%d") {
                date.and_hms_opt(23, 59, 59)
                    .map(|time| DateTime::from_naive_utc_and_offset(time, Utc))
            } else {
                DateTime::parse_from_rfc3339(value)
                    .ok()
                    .map(|time| time.with_timezone(&Utc))
            }
        });
    (owner, due)
}

#[utoipa::path(post,path="/projects/{id}/checks",request_body=CheckInput,responses((status=200,body=CheckResult),(status=403),(status=404),(status=422)))]
async fn check(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<CheckInput>,
) -> Result<Json<CheckResult>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let target = input.target.trim().to_owned();
    let mut blockers = Vec::new();
    let mut record_id = None;
    let mut record_revision = None;
    let mut object_type = "project".to_owned();
    let mut object_id = id;
    let mut link = format!("/projects/{id}");
    match target.as_str() {
        "archive" => {
            for message in archive_blockers(&mut a.tx, &loaded, id).await? {
                blockers.push(CheckBlocker {
                    code: "archive_blocked".to_owned(),
                    message,
                    object_type: object_type.clone(),
                    object_id,
                    owner: None,
                    due_at: None,
                    link: link.clone(),
                });
            }
        }
        "release_approval" | "change_approval" | "requirement_approval" | "acceptance_approval" => {
            let Some(selected) = input.record_id else {
                return Err(Error::invalid("审批检查需要记录"));
            };
            record_id = Some(selected);
            object_type = "record".to_owned();
            object_id = selected;
            let row: Option<(String, i32, Value)> = sqlx::query_as(
                "SELECT view_key,revision,data FROM records
                 WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
            )
            .bind(id)
            .bind(selected)
            .fetch_optional(&mut *a.tx)
            .await?;
            let Some((view_key, revision, data)) = row else {
                return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "记录不存在"));
            };
            let Some(view) = view_for(&loaded.def, &view_key) else {
                return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "视图不存在"));
            };
            if !has_action(view, &loaded.role, "view") {
                return a.deny("projects.check", &id.to_string()).await;
            }
            record_revision = Some(revision);
            link = format!("/projects/{id}/views/{view_key}/records/{selected}");
            let (owner, due_at) = blocker_meta(&data);
            let applicable = match target.as_str() {
                "release_approval" => view
                    .extensions
                    .iter()
                    .any(|extension| extension == "verification_release"),
                "change_approval" => {
                    view.fields.iter().any(|field| field.key == "baseline")
                        && view.fields.iter().any(|field| field.key == "requirement")
                }
                "requirement_approval" => {
                    view.extensions
                        .iter()
                        .any(|extension| extension == "requirement_change")
                        && view.fields.iter().any(|field| field.key == "source")
                }
                "acceptance_approval" => view
                    .extensions
                    .iter()
                    .any(|extension| extension == "batch_acceptance"),
                _ => false,
            };
            if !applicable {
                return Err(Error::invalid("检查目标与视图不匹配"));
            }
            if let Some(expected) = input.expected_revision
                && expected != revision
            {
                blockers.push(CheckBlocker {
                    code: "version_mismatch".to_owned(),
                    message: "记录版本已变化，请刷新后重试".to_owned(),
                    object_type: object_type.clone(),
                    object_id,
                    owner,
                    due_at,
                    link: link.clone(),
                });
            }
            let messages = match target.as_str() {
                "release_approval" => {
                    release_approval_blockers(&mut a.tx, &loaded, id, selected).await?
                }
                "change_approval" => {
                    change_approval_blockers(&mut a.tx, &loaded, id, selected).await?
                }
                "requirement_approval" => {
                    requirement_approval_blockers(&mut a.tx, &loaded, id, selected).await?
                }
                _ => acceptance_approval_blockers(&mut a.tx, &loaded, id, selected).await?,
            };
            for message in messages {
                blockers.push(CheckBlocker {
                    code: format!("{target}_blocked"),
                    message,
                    object_type: object_type.clone(),
                    object_id,
                    owner,
                    due_at,
                    link: link.clone(),
                });
            }
        }
        _ => return Err(Error::invalid("未知的检查目标")),
    }
    let allowed = blockers.is_empty();
    Ok(Json(CheckResult {
        allowed,
        target,
        record_id,
        record_revision,
        blockers,
    }))
}

#[derive(Serialize, ToSchema, FromRow)]
struct ProjectMember {
    id: Uuid,
    name: String,
    username: String,
    role: String,
}

#[utoipa::path(operation_id = "project_members", get,path="/projects/{id}/members",responses((status=200,body=[ProjectMember]),(status=403)))]
async fn members(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<ProjectMember>>> {
    a = a.require("projects").await?;
    load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    Ok(Json(
        sqlx::query_as(
            "SELECT m.id,m.name,u.username,pm.role FROM project_members pm
             JOIN memberships m ON m.id=pm.membership_id JOIN users u ON u.id=m.user_id
             WHERE pm.project_id=$1 ORDER BY pm.role,m.name",
        )
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct MemberInput {
    membership_id: Uuid,
    role: String,
}

fn role_ok(role: &str) -> Result<()> {
    if ROLES.contains(&role) {
        Ok(())
    } else {
        Err(Error::invalid("项目角色只能是所有者、编辑者、查看者或访客"))
    }
}

#[utoipa::path(operation_id = "project_add_member", post,path="/projects/{id}/members",request_body=MemberInput,responses((status=200,body=Change),(status=403),(status=422)))]
async fn add_member(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<MemberInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.role != "owner" {
        return a.deny("projects.members", &id.to_string()).await;
    }
    role_ok(&input.role)?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM memberships WHERE id=$1 AND active)")
            .bind(input.membership_id)
            .fetch_one(&mut *a.tx)
            .await?;
    if !exists {
        return Err(Error::invalid("未找到该项目成员"));
    }
    sqlx::query(
        "INSERT INTO project_members(tenant_id,project_id,membership_id,role)
         VALUES(current_tenant(),$1,$2,$3)
         ON CONFLICT(tenant_id,project_id,membership_id) DO UPDATE SET role=EXCLUDED.role",
    )
    .bind(id)
    .bind(input.membership_id)
    .bind(&input.role)
    .execute(&mut *a.tx)
    .await?;
    a.finish(
        "projects.members.add",
        format!("{id} {} {}", input.membership_id, input.role),
    )
    .await
}

#[derive(Deserialize, ToSchema)]
struct ProjectRoleInput {
    role: String,
}

#[utoipa::path(operation_id = "project_edit_member", patch,path="/projects/{id}/members/{member}",request_body=ProjectRoleInput,responses((status=200,body=Change),(status=403),(status=422)))]
async fn edit_member(
    mut a: Auth,
    Path((id, member_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<ProjectRoleInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.role != "owner" {
        return a.deny("projects.members", &id.to_string()).await;
    }
    role_ok(&input.role)?;
    let owners: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM project_members WHERE project_id=$1 AND role='owner'",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT role FROM project_members WHERE project_id=$1 AND membership_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(member_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(current) = current else {
        return Err(Error::invalid("未找到该项目成员"));
    };
    if current == "owner" && input.role != "owner" && owners <= 1 {
        return Err(Error::invalid("项目至少需要保留一名所有者"));
    }
    sqlx::query("UPDATE project_members SET role=$1 WHERE project_id=$2 AND membership_id=$3")
        .bind(&input.role)
        .bind(id)
        .bind(member_id)
        .execute(&mut *a.tx)
        .await?;
    a.finish(
        "projects.members.update",
        format!("{id} {member_id} {}", input.role),
    )
    .await
}

#[utoipa::path(operation_id = "project_remove_member", delete,path="/projects/{id}/members/{member}",responses((status=200,body=Change),(status=403),(status=422)))]
async fn remove_member(
    mut a: Auth,
    Path((id, member_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    if loaded.role != "owner" {
        return a.deny("projects.members", &id.to_string()).await;
    }
    let owners: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM project_members WHERE project_id=$1 AND role='owner'",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let current: Option<String> = sqlx::query_scalar(
        "SELECT role FROM project_members WHERE project_id=$1 AND membership_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(member_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(current) = current else {
        return Err(Error::invalid("未找到该项目成员"));
    };
    if current == "owner" && owners <= 1 {
        return Err(Error::invalid("项目至少需要保留一名所有者"));
    }
    sqlx::query("DELETE FROM project_members WHERE project_id=$1 AND membership_id=$2")
        .bind(id)
        .bind(member_id)
        .execute(&mut *a.tx)
        .await?;
    a.finish("projects.members.remove", format!("{id} {member_id}"))
        .await
}

#[derive(Serialize, ToSchema)]
struct ViewSummary {
    key: String,
    name: String,
    description: String,
    display: String,
    allowed_actions: Vec<String>,
    extensions: Vec<String>,
}

#[utoipa::path(operation_id = "project_views", get,path="/projects/{id}/views",responses((status=200,body=[ViewSummary]),(status=403)))]
async fn views(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<ViewSummary>>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let list = loaded
        .def
        .views
        .iter()
        .filter(|v| has_action(v, &loaded.role, "view"))
        .map(|v| ViewSummary {
            key: v.key.clone(),
            name: v.name.clone(),
            description: v.description.clone(),
            display: v.display.clone(),
            allowed_actions: actions(v, &loaded.role),
            extensions: v.extensions.clone(),
        })
        .collect();
    Ok(Json(list))
}

#[derive(Serialize, ToSchema)]
struct ViewDetail {
    key: String,
    name: String,
    description: String,
    display: String,
    role: String,
    fields: Vec<super::template::FieldDef>,
    columns: Vec<String>,
    default_columns: Vec<String>,
    preferences: Vec<String>,
    allowed_actions: Vec<String>,
    delete_scope: String,
    extensions: Vec<String>,
}

#[utoipa::path(operation_id = "project_view", get,path="/projects/{id}/views/{key}",responses((status=200,body=ViewDetail),(status=403)))]
async fn view(mut a: Auth, Path((id, key)): Path<(Uuid, String)>) -> Result<Json<ViewDetail>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(def) = view_for(&loaded.def, &key) else {
        return a.deny("views.read", &format!("{id}/{key}")).await;
    };
    if !has_action(def, &loaded.role, "view") {
        return a.deny("views.read", &format!("{id}/{key}")).await;
    }
    let saved: Option<Vec<String>> = sqlx::query_scalar(
        "SELECT columns FROM view_preferences WHERE project_id=$1 AND membership_id=$2 AND view_key=$3",
    )
    .bind(id)
    .bind(a.member)
    .bind(&key)
    .fetch_optional(&mut *a.tx)
    .await?;
    let preferences = match saved {
        Some(columns) => {
            let valid: Vec<String> = columns
                .into_iter()
                .filter(|c| def.columns.contains(c))
                .collect();
            if valid.is_empty() {
                def.default_columns.clone()
            } else {
                valid
            }
        }
        None => def.default_columns.clone(),
    };
    let mut allowed = actions(def, &loaded.role);
    if delete_scope(def, &loaded.role) != "none" {
        allowed.push("delete".into());
    }
    Ok(Json(ViewDetail {
        key: def.key.clone(),
        name: def.name.clone(),
        description: def.description.clone(),
        display: def.display.clone(),
        role: loaded.role.clone(),
        fields: def.fields.clone(),
        columns: def.columns.clone(),
        default_columns: def.default_columns.clone(),
        preferences,
        allowed_actions: allowed,
        delete_scope: delete_scope(def, &loaded.role),
        extensions: def.extensions.clone(),
    }))
}

#[derive(Deserialize, ToSchema)]
struct PreferenceInput {
    columns: Vec<String>,
}

#[utoipa::path(operation_id = "project_preferences", put,path="/projects/{id}/views/{key}/preferences",request_body=PreferenceInput,responses((status=200,body=Change),(status=403),(status=422)))]
async fn preferences(
    mut a: Auth,
    Path((id, key)): Path<(Uuid, String)>,
    Json(input): Json<PreferenceInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let Some(def) = view_for(&loaded.def, &key) else {
        return a.deny("views.read", &format!("{id}/{key}")).await;
    };
    if !has_action(def, &loaded.role, "view") {
        return a.deny("views.read", &format!("{id}/{key}")).await;
    }
    if input.columns.iter().any(|c| !def.columns.contains(c)) {
        return Err(Error::invalid("列只能从当前视图的可选列中选择"));
    }
    let saved = if input.columns.is_empty() {
        def.default_columns.clone()
    } else {
        input.columns.clone()
    };
    sqlx::query(
        "INSERT INTO view_preferences(tenant_id,project_id,membership_id,view_key,columns,updated_at)
         VALUES(current_tenant(),$1,$2,$3,$4,now())
         ON CONFLICT(tenant_id,project_id,membership_id,view_key)
         DO UPDATE SET columns=EXCLUDED.columns,updated_at=now()",
    )
    .bind(id)
    .bind(a.member)
    .bind(&key)
    .bind(&saved)
    .execute(&mut *a.tx)
    .await?;
    a.finish("views.preferences", format!("{id}/{key}")).await
}
