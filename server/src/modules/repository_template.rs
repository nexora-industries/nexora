use super::repository::{field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::{Path, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(repository_templates, repository_template_create))
        .routes(routes!(
            repository_template_update,
            repository_template_delete
        ))
}

#[derive(FromRow, Serialize, ToSchema)]
struct TemplateView {
    id: Uuid,
    name: String,
    description: String,
    source_repository_id: Uuid,
    source_repository_full_name: String,
    source_ref: String,
    active: bool,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

const TEMPLATE_SELECT: &str = "SELECT t.id,t.name,t.description,t.source_repository_id,
    (r.namespace || '/' || r.path) source_repository_full_name,t.source_ref,
    t.active,t.created_by,
    t.created_at,t.updated_at
    FROM repository_templates t
    JOIN repositories r ON r.id=t.source_repository_id AND r.tenant_id=t.tenant_id";

async fn readable_template(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    row: TemplateView,
) -> Result<Option<TemplateView>> {
    let Some(access) = load_repo(tx, member, admin, row.source_repository_id, false).await? else {
        return Ok(None);
    };
    if access.require_read().is_err() {
        return Ok(None);
    }
    Ok(Some(row))
}

#[utoipa::path(get,path="/repository-templates",responses((status=200,body=[TemplateView]),(status=403)))]
async fn repository_templates(mut a: Auth) -> Result<Json<Vec<TemplateView>>> {
    a = a.require("repositories").await?;
    let rows: Vec<TemplateView> = sqlx::query_as(&format!(
        "{TEMPLATE_SELECT} WHERE t.tenant_id=current_tenant()
         ORDER BY t.active DESC,t.name,t.id"
    ))
    .fetch_all(&mut *a.tx)
    .await?;
    let mut visible = Vec::new();
    for row in rows {
        if !row.active && !a.admin {
            continue;
        }
        if let Some(row) = readable_template(&mut a.tx, a.member, a.admin, row).await? {
            visible.push(row);
        }
    }
    Ok(Json(visible))
}

#[derive(Deserialize, ToSchema)]
struct TemplateInput {
    name: String,
    #[serde(default)]
    description: Option<String>,
    repository_id: Uuid,
    #[serde(default)]
    source_ref: Option<String>,
    #[serde(default)]
    active: Option<bool>,
}

#[derive(Serialize, ToSchema)]
struct TemplateCreated {
    request_id: Uuid,
    template_id: Uuid,
}

fn valid_template_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control)
}

async fn validate_template_fields(
    app: &App,
    tenant: Uuid,
    repository_id: Uuid,
    name: &str,
    description: &str,
    source_ref: &str,
) -> Result<(String, String, String)> {
    let name = name.trim();
    if !valid_template_name(name) {
        return Err(field_error(
            "name",
            "模板名称应为 1 到 80 个字符，且不能包含控制字符",
        ));
    }
    let description = description.trim();
    if description.chars().count() > 500 {
        return Err(field_error("description", "模板说明不能超过 500 个字符"));
    }
    let source_ref = source_ref.trim();
    if source_ref.chars().count() > 200 || source_ref.chars().any(char::is_control) {
        return Err(field_error("source_ref", "模板引用不合法"));
    }
    if !source_ref.is_empty() {
        let dir = git::repo_git_dir(app.git_root(), tenant, repository_id);
        git::resolve_commit(&dir, source_ref)
            .await
            .map_err(|_| field_error("source_ref", "模板引用不存在或不是可解析的提交"))?;
    }
    Ok((
        name.to_owned(),
        description.to_owned(),
        source_ref.to_owned(),
    ))
}

#[utoipa::path(post,path="/repository-templates",request_body=TemplateInput,responses((status=200,body=TemplateCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_template_create(
    mut a: Auth,
    State(app): State<App>,
    Json(input): Json<TemplateInput>,
) -> Result<Json<TemplateCreated>> {
    a = a.require("repositories").await?;
    if !a.admin {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有租户管理员可以维护仓库模板目录",
        ));
    }
    let Some(access) = load_repo(&mut a.tx, a.member, a.admin, input.repository_id, false).await?
    else {
        return Err(repo_not_found());
    };
    access.require_read()?;
    let description = input.description.unwrap_or_default();
    let (name, description, source_ref) = validate_template_fields(
        &app,
        access.row.tenant_id,
        input.repository_id,
        &input.name,
        &description,
        input.source_ref.as_deref().unwrap_or(""),
    )
    .await?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM repository_templates
         WHERE tenant_id=current_tenant() AND name=$1",
    )
    .bind(&name)
    .fetch_optional(&mut *a.tx)
    .await?;
    if existing.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "模板名称已存在",
        ));
    }
    let template_id: Uuid = sqlx::query_scalar(
        "INSERT INTO repository_templates(tenant_id,name,description,source_repository_id,
           source_ref,active,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(&name)
    .bind(&description)
    .bind(input.repository_id)
    .bind(&source_ref)
    .bind(input.active.unwrap_or(true))
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("repository_template.create", template_id)
        .await?;
    Ok(Json(TemplateCreated {
        request_id,
        template_id,
    }))
}

#[derive(Deserialize, ToSchema)]
struct TemplateUpdate {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    repository_id: Option<Uuid>,
    #[serde(default)]
    source_ref: Option<String>,
    #[serde(default)]
    active: Option<bool>,
}

#[utoipa::path(patch,path="/repository-templates/{id}",request_body=TemplateUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_template_update(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<TemplateUpdate>,
) -> Result<Json<Change>> {
    a = a.require("repositories").await?;
    if !a.admin {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有租户管理员可以维护仓库模板目录",
        ));
    }
    let row: Option<(String, String, Uuid, String, bool)> = sqlx::query_as(
        "SELECT name,description,source_repository_id,source_ref,active
         FROM repository_templates
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((name, description, repository_id, source_ref, active)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "仓库模板不存在",
        ));
    };
    let repository_id = input.repository_id.unwrap_or(repository_id);
    let Some(access) = load_repo(&mut a.tx, a.member, a.admin, repository_id, false).await? else {
        return Err(repo_not_found());
    };
    access.require_read()?;
    let (name, description, source_ref) = validate_template_fields(
        &app,
        access.row.tenant_id,
        repository_id,
        input.name.as_deref().unwrap_or(&name),
        input.description.as_deref().unwrap_or(&description),
        input.source_ref.as_deref().unwrap_or(&source_ref),
    )
    .await?;
    let duplicate: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM repository_templates
         WHERE tenant_id=current_tenant() AND name=$1 AND id<>$2",
    )
    .bind(&name)
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    if duplicate.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "模板名称已存在",
        ));
    }
    sqlx::query(
        "UPDATE repository_templates SET name=$2,description=$3,source_repository_id=$4,
           source_ref=$5,active=$6,updated_at=now()
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(id)
    .bind(&name)
    .bind(&description)
    .bind(repository_id)
    .bind(&source_ref)
    .bind(input.active.unwrap_or(active))
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository_template.update", id).await
}

#[utoipa::path(delete,path="/repository-templates/{id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn repository_template_delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("repositories").await?;
    if !a.admin {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有租户管理员可以维护仓库模板目录",
        ));
    }
    let removed =
        sqlx::query("DELETE FROM repository_templates WHERE tenant_id=current_tenant() AND id=$1")
            .bind(id)
            .execute(&mut *a.tx)
            .await?
            .rows_affected();
    if removed == 0 {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "仓库模板不存在",
        ));
    }
    a.finish("repository_template.delete", id).await
}
