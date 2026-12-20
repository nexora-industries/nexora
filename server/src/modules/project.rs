use super::template::{ROLES, TemplateDef, ViewDef, html_max_bytes};
use super::*;
use axum::extract::Query;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::Value;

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
                let empty = if new_field.kind == "html" {
                    "btrim(COALESCE(data->>$3,''))=''"
                } else {
                    "COALESCE(data->>$3,'')=''"
                };
                let count: i64 = sqlx::query_scalar(&format!(
                    "SELECT count(*) FROM records
                     WHERE project_id=$1 AND view_key=$2 AND deleted_at IS NULL
                       AND {empty}",
                ))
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
                    path: path.clone(),
                    message: if new_field.required {
                        format!("字段「{}」设为必填", new_field.name)
                    } else {
                        format!("字段「{}」改为非必填", new_field.name)
                    },
                });
            }
            if field.kind == "html" {
                let old_limit = html_max_bytes(field);
                let new_limit = html_max_bytes(new_field);
                if old_limit != new_limit {
                    let count: i64 = sqlx::query_scalar(
                        "SELECT count(*) FROM records r
                         WHERE r.project_id=$1 AND r.view_key=$2 AND r.deleted_at IS NULL
                           AND (
                             (jsonb_typeof(r.data->$3)='string' AND octet_length(COALESCE(r.data->>$3,'')) > $4)
                             OR EXISTS(
                               SELECT 1 FROM record_html_documents d
                               JOIN record_html_document_versions v ON v.document_id=d.id AND v.tenant_id=d.tenant_id
                               WHERE d.tenant_id=r.tenant_id AND d.project_id=r.project_id AND d.record_id=r.id
                                 AND d.field_key=$3
                                 AND d.id::text=r.data->$3->>'document_id'
                                 AND v.id::text=r.data->$3->>'version_id' AND v.size>$4
                             )
                           )",
                    )
                    .bind(project_id)
                    .bind(&view.key)
                    .bind(&field.key)
                    .bind(new_limit as i64)
                    .fetch_one(&mut **tx)
                    .await?;
                    if count > 0 {
                        blockers.push(UpgradeBlocker {
                            path: path.clone(),
                            message: format!(
                                "字段「{}」字节上限调整为 {new_limit} 仍有 {count} 条记录超出",
                                new_field.name
                            ),
                            count,
                        });
                    } else {
                        changes.push(UpgradeChange {
                            path: path.clone(),
                            message: format!(
                                "字段「{}」字节上限改为 {new_limit} 字节",
                                new_field.name
                            ),
                        });
                    }
                }
            }
            if field.kind == "html"
                && field.html_preview.as_deref().unwrap_or("static")
                    != new_field.html_preview.as_deref().unwrap_or("static")
            {
                changes.push(UpgradeChange {
                    path,
                    message: format!(
                        "字段「{}」预览方式改为{}",
                        new_field.name,
                        if new_field.html_preview.as_deref() == Some("interactive") {
                            "交互预览"
                        } else {
                            "静态预览"
                        }
                    ),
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
    // Planning items keep their original snapshot and identifiers. Surface
    // unmapped flows/ranges/nodes now so the owner can relink them after the
    // upgrade instead of silently dropping scheduled work.
    #[allow(clippy::type_complexity)]
    let plan_items: Vec<(
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT item_type,title,flow_key,range_key,node_key FROM plan_items
             WHERE project_id=$1 AND removed_at IS NULL AND item_type IN ('record','node')
             ORDER BY sort_order,created_at",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    for (kind, title, flow_key, range_key, node_key) in plan_items {
        let Some(flow_key) = flow_key.as_deref() else {
            continue;
        };
        let path = format!("plan.{kind}.{title}");
        let Some(flow) = target.flows.iter().find(|flow| flow.key == flow_key) else {
            changes.push(UpgradeChange {
                path,
                message: format!("计划项「{title}」引用的流程无法匹配，升级后需重新关联"),
            });
            continue;
        };
        if let Some(range_key) = range_key.as_deref()
            && range_key != "full"
            && !flow.ranges.iter().any(|range| range.key == range_key)
        {
            changes.push(UpgradeChange {
                path,
                message: format!("计划项「{title}」的运行范围无法匹配，升级后需重新关联"),
            });
            continue;
        }
        if kind == "node"
            && !node_key
                .as_deref()
                .is_some_and(|key| flow.nodes.iter().any(|node| node.key == key))
        {
            changes.push(UpgradeChange {
                path,
                message: format!("计划项「{title}」的流程节点无法匹配，升级后需重新关联"),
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

pub(super) async fn archive_blockers(
    tx: &mut Tx,
    loaded: &Loaded,
    project_id: Uuid,
) -> Result<Vec<String>> {
    let mut blockers = Vec::new();
    for view in &loaded.def.views {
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
        "code_evidence" => {
            let Some(selected) = input.record_id else {
                return Err(Error::invalid("检查需要记录"));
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
            for message in
                super::evidence::hosted_code_evidence_blockers(&mut a.tx, id, selected).await?
            {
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
        })
        .collect();
    Ok(Json(list))
}

#[derive(Serialize, ToSchema)]
struct ViewDetail {
    layouts: Vec<super::template::ObjectLayout>,
    key: String,
    name: String,
    description: String,
    display: String,
    role: String,
    fields: Vec<super::template::FieldDef>,
    columns: Vec<String>,
    default_columns: Vec<String>,
    form: Vec<String>,
    preferences: Vec<String>,
    allowed_actions: Vec<String>,
    delete_scope: String,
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
        layouts: def.layouts.clone(),
        key: def.key.clone(),
        name: def.name.clone(),
        description: def.description.clone(),
        display: def.display.clone(),
        role: loaded.role.clone(),
        fields: def.fields.clone(),
        columns: def.columns.clone(),
        default_columns: def.default_columns.clone(),
        form: def.form.clone(),
        preferences,
        allowed_actions: allowed,
        delete_scope: delete_scope(def, &loaded.role),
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
