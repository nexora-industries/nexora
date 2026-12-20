use super::repository::{RepoAccess, field_error, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::{Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::path::Path as FsPath;
use std::process::Stdio;
use std::time::Duration;
use tokio::process::Command;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(environments, environment_create))
        .routes(routes!(environment_get, environment_update))
        .routes(routes!(
            environment_variables_get,
            environment_variables_put
        ))
        .routes(routes!(deployments, deployment_create))
        .routes(routes!(deployment_get))
        .routes(routes!(deployment_approve))
        .routes(routes!(deployment_cancel))
        .routes(routes!(deployment_rollback))
}

fn rank(access: &RepoAccess) -> u8 {
    access.role.as_deref().map(git::role_rank).unwrap_or(0)
}

async fn record_event(
    tx: &mut Tx,
    repo_id: Uuid,
    kind: &str,
    actor: Uuid,
    payload: Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,actor_membership_id,payload)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)",
    )
    .bind(repo_id)
    .bind(format!("{kind}:{}", Uuid::new_v4()))
    .bind(kind)
    .bind(actor)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

fn validate_kind(kind: &str) -> Result<&str> {
    if matches!(kind, "development" | "testing" | "staging" | "production") {
        Ok(kind)
    } else {
        Err(field_error("kind", "环境类型只能是开发、测试、预发或生产"))
    }
}

fn valid_environment_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 80
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

#[derive(FromRow)]
struct EnvironmentRow {
    id: Uuid,
    name: String,
    description: String,
    kind: String,
    required_approvals: i32,
    sequence: i32,
    deploy_image: String,
    deploy_command: String,
    deploy_timeout_seconds: i32,
    deploy_pool: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct ApproverView {
    membership_id: Uuid,
    name: String,
    username: String,
}

#[derive(Serialize, ToSchema)]
struct EnvironmentView {
    id: Uuid,
    name: String,
    description: String,
    kind: String,
    required_approvals: i32,
    sequence: i32,
    deploy_image: String,
    deploy_command: String,
    deploy_timeout_seconds: i32,
    deploy_pool: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    approvers: Vec<ApproverView>,
}

const ENV_SELECT: &str = "SELECT id,name,description,kind,required_approvals,sequence,
    deploy_image,deploy_command,deploy_timeout_seconds,deploy_pool,created_by,created_at,updated_at
    FROM deploy_environments";

async fn load_environment(
    tx: &mut Tx,
    repo_id: Uuid,
    environment_id: Uuid,
) -> Result<Option<EnvironmentRow>> {
    Ok(sqlx::query_as(&format!(
        "{ENV_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2"
    ))
    .bind(repo_id)
    .bind(environment_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn approvers_of(tx: &mut Tx, environment_id: Uuid) -> Result<Vec<ApproverView>> {
    Ok(sqlx::query_as(
        "SELECT a.membership_id,m.name,u.username
         FROM environment_approvers a JOIN memberships m ON m.id=a.membership_id
         JOIN users u ON u.id=m.user_id
         WHERE a.tenant_id=current_tenant() AND a.environment_id=$1
         ORDER BY u.username",
    )
    .bind(environment_id)
    .fetch_all(&mut **tx)
    .await?)
}

async fn environment_view(tx: &mut Tx, row: EnvironmentRow) -> Result<EnvironmentView> {
    let approvers = approvers_of(tx, row.id).await?;
    Ok(EnvironmentView {
        id: row.id,
        name: row.name,
        description: row.description,
        kind: row.kind,
        required_approvals: row.required_approvals,
        sequence: row.sequence,
        deploy_image: row.deploy_image,
        deploy_command: row.deploy_command,
        deploy_timeout_seconds: row.deploy_timeout_seconds,
        deploy_pool: row.deploy_pool,
        created_by: row.created_by,
        created_at: row.created_at,
        updated_at: row.updated_at,
        approvers,
    })
}

async fn resolve_members(tx: &mut Tx, values: &[String], field: &str) -> Result<Vec<Uuid>> {
    if values.len() > 50 {
        return Err(field_error(field, "审批人数量不能超过 50"));
    }
    let mut members = Vec::new();
    for value in values {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        let id: Option<Uuid> = if let Ok(uuid) = Uuid::parse_str(value) {
            sqlx::query_scalar("SELECT id FROM memberships WHERE id=$1 AND active")
                .bind(uuid)
                .fetch_optional(&mut **tx)
                .await?
        } else {
            sqlx::query_scalar(
                "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
                 WHERE u.username=$1 AND m.active",
            )
            .bind(value)
            .fetch_optional(&mut **tx)
            .await?
        };
        let Some(id) = id else {
            return Err(field_error(field, "审批人不存在或已停用"));
        };
        if !members.contains(&id) {
            members.push(id);
        }
    }
    Ok(members)
}

async fn replace_approvers(tx: &mut Tx, environment_id: Uuid, members: &[Uuid]) -> Result<()> {
    sqlx::query(
        "DELETE FROM environment_approvers
         WHERE tenant_id=current_tenant() AND environment_id=$1",
    )
    .bind(environment_id)
    .execute(&mut **tx)
    .await?;
    for member in members {
        sqlx::query(
            "INSERT INTO environment_approvers(tenant_id,environment_id,membership_id)
             VALUES(current_tenant(),$1,$2) ON CONFLICT DO NOTHING",
        )
        .bind(environment_id)
        .bind(member)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[utoipa::path(get,path="/repositories/{id}/environments",responses((status=200,body=[EnvironmentView]),(status=403),(status=404)))]
async fn environments(a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<EnvironmentView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let rows: Vec<EnvironmentRow> = sqlx::query_as(&format!(
        "{ENV_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY name"
    ))
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let mut views = Vec::new();
    for row in rows {
        views.push(environment_view(&mut tx, row).await?);
    }
    Ok(Json(views))
}

fn validate_deploy_pool(value: &str) -> Result<String> {
    let value = value.trim();
    if value.chars().count() > 100 || value.chars().any(char::is_control) {
        return Err(field_error("deploy_pool", "部署资源池名称不合法"));
    }
    Ok(value.to_owned())
}

fn validate_deploy_executor(
    image: &str,
    command: &str,
    timeout_seconds: i32,
) -> Result<(String, String, i32)> {
    let image = image.trim();
    let command = command.trim();
    if image.is_empty() != command.is_empty() {
        return Err(field_error(
            if image.is_empty() {
                "deploy_image"
            } else {
                "deploy_command"
            },
            "部署镜像与部署命令必须同时填写",
        ));
    }
    if !image.is_empty()
        && (image.chars().count() > 200
            || image.starts_with('-')
            || image.chars().any(|c| c.is_whitespace() || c == '\0'))
    {
        return Err(field_error("deploy_image", "部署镜像名称不合法"));
    }
    if command.chars().count() > 20_000 {
        return Err(field_error("deploy_command", "部署命令过长"));
    }
    if !(1..=86_400).contains(&timeout_seconds) {
        return Err(field_error(
            "deploy_timeout_seconds",
            "部署超时应在 1 到 86400 秒之间",
        ));
    }
    Ok((image.to_owned(), command.to_owned(), timeout_seconds))
}

#[derive(Deserialize, ToSchema)]
struct EnvironmentInput {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    required_approvals: Option<i32>,
    #[serde(default)]
    approvers: Option<Vec<String>>,
    #[serde(default)]
    deploy_image: Option<String>,
    #[serde(default)]
    deploy_command: Option<String>,
    #[serde(default)]
    deploy_timeout_seconds: Option<i32>,
    #[serde(default)]
    deploy_pool: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct EnvironmentCreated {
    request_id: Uuid,
    environment_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/environments",request_body=EnvironmentInput,responses((status=200,body=EnvironmentCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn environment_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<EnvironmentInput>,
) -> Result<Json<EnvironmentCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let name = input.name.trim();
    if !valid_environment_name(name) {
        return Err(field_error(
            "name",
            "环境名称应为 1 到 80 个字符，只能包含字母、数字、短横线、下划线和点",
        ));
    }
    let kind = validate_kind(input.kind.as_deref().unwrap_or("testing"))?;
    let description = input.description.unwrap_or_default();
    if description.chars().count() > 500 {
        return Err(field_error("description", "环境说明不能超过 500 个字符"));
    }
    let required_approvals = input.required_approvals.unwrap_or(0);
    if !(0..=10).contains(&required_approvals) {
        return Err(field_error(
            "required_approvals",
            "审批人数应在 0 到 10 之间",
        ));
    }
    let (deploy_image, deploy_command, deploy_timeout_seconds) = validate_deploy_executor(
        input.deploy_image.as_deref().unwrap_or(""),
        input.deploy_command.as_deref().unwrap_or(""),
        input.deploy_timeout_seconds.unwrap_or(300),
    )?;
    let deploy_pool = validate_deploy_pool(input.deploy_pool.as_deref().unwrap_or(""))?;
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM deploy_environments
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2",
    )
    .bind(id)
    .bind(name)
    .fetch_optional(&mut *a.tx)
    .await?;
    if existing.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "环境名称已存在",
        ));
    }
    let approvers = resolve_members(
        &mut a.tx,
        input.approvers.as_deref().unwrap_or(&[]),
        "approvers",
    )
    .await?;
    let environment_id: Uuid = sqlx::query_scalar(
        "INSERT INTO deploy_environments(tenant_id,repository_id,name,description,kind,
           required_approvals,deploy_image,deploy_command,deploy_timeout_seconds,deploy_pool,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id",
    )
    .bind(id)
    .bind(name)
    .bind(description.trim())
    .bind(kind)
    .bind(required_approvals)
    .bind(&deploy_image)
    .bind(&deploy_command)
    .bind(deploy_timeout_seconds)
    .bind(&deploy_pool)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    replace_approvers(&mut a.tx, environment_id, &approvers).await?;
    record_event(
        &mut a.tx,
        id,
        "environment.created",
        a.member,
        json!({"environment_id":environment_id,"name":name,"kind":kind}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.environment.create", environment_id)
        .await?;
    Ok(Json(EnvironmentCreated {
        request_id,
        environment_id,
    }))
}

#[utoipa::path(get,path="/repositories/{id}/environments/{environment_id}",responses((status=200,body=EnvironmentView),(status=403),(status=404)))]
async fn environment_get(
    a: Auth,
    Path((id, environment_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<EnvironmentView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_environment(&mut tx, id, environment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "环境不存在"))?;
    Ok(Json(environment_view(&mut tx, row).await?))
}

#[derive(Deserialize, ToSchema)]
struct EnvironmentUpdate {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    required_approvals: Option<i32>,
    #[serde(default)]
    approvers: Option<Vec<String>>,
    #[serde(default)]
    deploy_image: Option<String>,
    #[serde(default)]
    deploy_command: Option<String>,
    #[serde(default)]
    deploy_timeout_seconds: Option<i32>,
    #[serde(default)]
    deploy_pool: Option<String>,
}

#[utoipa::path(patch,path="/repositories/{id}/environments/{environment_id}",request_body=EnvironmentUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn environment_update(
    mut a: Auth,
    Path((id, environment_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<EnvironmentUpdate>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row = load_environment(&mut a.tx, id, environment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "环境不存在"))?;
    let name = match input.name {
        Some(value) => {
            let value = value.trim();
            if !valid_environment_name(value) {
                return Err(field_error("name", "环境名称不合法"));
            }
            value.to_owned()
        }
        None => row.name,
    };
    let description = input.description.unwrap_or(row.description);
    if description.chars().count() > 500 {
        return Err(field_error("description", "环境说明不能超过 500 个字符"));
    }
    let kind = match input.kind.as_deref() {
        Some(value) => validate_kind(value.trim())?.to_owned(),
        None => row.kind,
    };
    let required_approvals = input.required_approvals.unwrap_or(row.required_approvals);
    if !(0..=10).contains(&required_approvals) {
        return Err(field_error(
            "required_approvals",
            "审批人数应在 0 到 10 之间",
        ));
    }
    let (deploy_image, deploy_command, deploy_timeout_seconds) = validate_deploy_executor(
        input.deploy_image.as_deref().unwrap_or(&row.deploy_image),
        input
            .deploy_command
            .as_deref()
            .unwrap_or(&row.deploy_command),
        input
            .deploy_timeout_seconds
            .unwrap_or(row.deploy_timeout_seconds),
    )?;
    let deploy_pool =
        validate_deploy_pool(input.deploy_pool.as_deref().unwrap_or(&row.deploy_pool))?;
    let duplicate: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM deploy_environments
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2 AND id<>$3",
    )
    .bind(id)
    .bind(&name)
    .bind(environment_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    if duplicate.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "环境名称已存在",
        ));
    }
    sqlx::query(
        "UPDATE deploy_environments SET name=$3,description=$4,kind=$5,
           required_approvals=$6,deploy_image=$7,deploy_command=$8,
           deploy_timeout_seconds=$9,deploy_pool=$10,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(environment_id)
    .bind(&name)
    .bind(&description)
    .bind(&kind)
    .bind(required_approvals)
    .bind(&deploy_image)
    .bind(&deploy_command)
    .bind(deploy_timeout_seconds)
    .bind(&deploy_pool)
    .execute(&mut *a.tx)
    .await?;
    if let Some(values) = input.approvers {
        let approvers = resolve_members(&mut a.tx, &values, "approvers").await?;
        replace_approvers(&mut a.tx, environment_id, &approvers).await?;
    }
    a.finish("repository.environment.update", environment_id)
        .await
}

pub(crate) fn secret_key(app: &App) -> Result<String> {
    secret_key_at(app.git_root())
}

pub(crate) fn secret_key_at(git_root: &std::path::Path) -> Result<String> {
    if let Ok(value) = std::env::var("NEXORA_ENV_SECRET_KEY")
        && !value.is_empty()
    {
        return Ok(value);
    }
    let path = git_root.join(".env-secret");
    if let Ok(bytes) = std::fs::read(&path)
        && bytes.len() >= 32
    {
        return Ok(String::from_utf8_lossy(&bytes).trim().to_owned());
    }
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法生成环境密钥",
        )
    })?;
    let mut key = String::new();
    for byte in bytes {
        key.push_str(&format!("{byte:02x}"));
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    std::fs::write(&path, key.as_bytes()).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法保存环境密钥",
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(key)
}

#[derive(Serialize, ToSchema, FromRow)]
struct VariableView {
    key: String,
    secret: bool,
    value: Option<String>,
}

#[utoipa::path(get,path="/repositories/{id}/environments/{environment_id}/variables",responses((status=200,body=[VariableView]),(status=403),(status=404)))]
async fn environment_variables_get(
    a: Auth,
    Path((id, environment_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Vec<VariableView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let env = load_environment(&mut tx, id, environment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "环境不存在"))?;
    let _ = env;
    let rows: Vec<(String, bool, String)> = sqlx::query_as(
        "SELECT key,secret,value FROM environment_variables
         WHERE tenant_id=current_tenant() AND environment_id=$1 ORDER BY key",
    )
    .bind(environment_id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|(key, secret, value)| VariableView {
                key,
                secret,
                value: if secret { None } else { Some(value) },
            })
            .collect(),
    ))
}

fn valid_variable_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().count() <= 100
        && key
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[derive(Deserialize, ToSchema)]
struct VariableInput {
    key: String,
    #[serde(default)]
    value: String,
    #[serde(default)]
    secret: Option<bool>,
}

#[derive(Deserialize, ToSchema)]
struct VariablesInput {
    variables: Vec<VariableInput>,
}

#[utoipa::path(put,path="/repositories/{id}/environments/{environment_id}/variables",request_body=VariablesInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn environment_variables_put(
    mut a: Auth,
    State(app): State<App>,
    Path((id, environment_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<VariablesInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    load_environment(&mut a.tx, id, environment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "环境不存在"))?;
    if input.variables.len() > 200 {
        return Err(field_error("variables", "环境变量数量不能超过 200"));
    }
    let key = secret_key(&app)?;
    let mut seen = std::collections::HashSet::new();
    for variable in &input.variables {
        let name = variable.key.trim();
        if !valid_variable_key(name) {
            return Err(field_error("key", "环境变量名称不合法"));
        }
        if !seen.insert(name.to_owned()) {
            return Err(field_error("key", "环境变量名称不能重复"));
        }
        if variable.value.chars().count() > 10_000 {
            return Err(field_error("value", "环境变量值过长"));
        }
    }
    let existing_secrets: std::collections::HashMap<String, Vec<u8>> =
        sqlx::query_as::<_, (String, Option<Vec<u8>>)>(
            "SELECT key,encrypted_value FROM environment_variables
         WHERE tenant_id=current_tenant() AND environment_id=$1 AND secret",
        )
        .bind(environment_id)
        .fetch_all(&mut *a.tx)
        .await?
        .into_iter()
        .filter_map(|(key, encrypted)| encrypted.map(|value| (key, value)))
        .collect();
    sqlx::query(
        "DELETE FROM environment_variables
         WHERE tenant_id=current_tenant() AND environment_id=$1",
    )
    .bind(environment_id)
    .execute(&mut *a.tx)
    .await?;
    for variable in &input.variables {
        let secret = variable.secret.unwrap_or(false);
        if secret {
            if variable.value.is_empty() {
                let Some(encrypted) = existing_secrets.get(variable.key.trim()) else {
                    return Err(field_error("value", "新增密钥时不能留空"));
                };
                sqlx::query(
                    "INSERT INTO environment_variables(tenant_id,environment_id,key,value,secret,encrypted_value)
                     VALUES(current_tenant(),$1,$2,'',true,$3)",
                )
                .bind(environment_id)
                .bind(variable.key.trim())
                .bind(encrypted)
                .execute(&mut *a.tx)
                .await?;
            } else {
                sqlx::query(
                    "INSERT INTO environment_variables(tenant_id,environment_id,key,value,secret,encrypted_value)
                     VALUES(current_tenant(),$1,$2,'',true,pgp_sym_encrypt($3,$4))",
                )
                .bind(environment_id)
                .bind(variable.key.trim())
                .bind(&variable.value)
                .bind(&key)
                .execute(&mut *a.tx)
                .await?;
            }
        } else {
            sqlx::query(
                "INSERT INTO environment_variables(tenant_id,environment_id,key,value,secret)
                 VALUES(current_tenant(),$1,$2,$3,false)",
            )
            .bind(environment_id)
            .bind(variable.key.trim())
            .bind(&variable.value)
            .execute(&mut *a.tx)
            .await?;
        }
    }
    record_event(
        &mut a.tx,
        id,
        "environment.variables_updated",
        a.member,
        json!({"environment_id":environment_id,"count":input.variables.len()}),
    )
    .await?;
    a.finish("repository.environment.variables", environment_id)
        .await
}

#[derive(FromRow)]
struct DeploymentRow {
    id: Uuid,
    environment_id: Uuid,
    release_id: Option<Uuid>,
    artifact_id: Option<Uuid>,
    artifact_digest: String,
    commit_oid: String,
    tag_name: String,
    config: Value,
    status: String,
    logs: String,
    sequence: i32,
    requested_by: Uuid,
    rollback_of: Option<Uuid>,
    created_at: DateTime<Utc>,
    approved_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct DeploymentApprovalView {
    membership_id: Uuid,
    name: String,
    username: String,
    approved_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct DeploymentView {
    id: Uuid,
    environment_id: Uuid,
    environment_name: String,
    environment_kind: String,
    release_id: Option<Uuid>,
    artifact_id: Option<Uuid>,
    artifact_digest: String,
    commit_oid: String,
    tag_name: String,
    config: Value,
    status: String,
    logs: String,
    sequence: i32,
    requested_by: Uuid,
    requested_by_name: String,
    rollback_of: Option<Uuid>,
    approvals_required: i32,
    approvals: Vec<DeploymentApprovalView>,
    created_at: DateTime<Utc>,
    approved_at: Option<DateTime<Utc>>,
    finished_at: Option<DateTime<Utc>>,
    updated_at: DateTime<Utc>,
}

async fn deployment_view(tx: &mut Tx, row: DeploymentRow) -> Result<DeploymentView> {
    let (environment_name, environment_kind, required_approvals): (String, String, i32) =
        sqlx::query_as(
            "SELECT name,kind,required_approvals FROM deploy_environments
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(row.environment_id)
        .fetch_one(&mut **tx)
        .await?;
    let requested_by_name: String = sqlx::query_scalar(
        "SELECT name FROM memberships WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(row.requested_by)
    .fetch_one(&mut **tx)
    .await?;
    let approvals: Vec<DeploymentApprovalView> = sqlx::query_as(
        "SELECT a.membership_id,m.name,u.username,a.approved_at
         FROM deployment_approvals a JOIN memberships m ON m.id=a.membership_id
         JOIN users u ON u.id=m.user_id
         WHERE a.tenant_id=current_tenant() AND a.deployment_id=$1
         ORDER BY a.approved_at,m.name",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(DeploymentView {
        id: row.id,
        environment_id: row.environment_id,
        environment_name,
        environment_kind,
        release_id: row.release_id,
        artifact_id: row.artifact_id,
        artifact_digest: row.artifact_digest,
        commit_oid: row.commit_oid,
        tag_name: row.tag_name,
        config: row.config,
        status: row.status,
        logs: row.logs,
        sequence: row.sequence,
        requested_by: row.requested_by,
        requested_by_name,
        rollback_of: row.rollback_of,
        approvals_required: required_approvals,
        approvals,
        created_at: row.created_at,
        approved_at: row.approved_at,
        finished_at: row.finished_at,
        updated_at: row.updated_at,
    })
}

const DEPLOYMENT_SELECT: &str = "SELECT id,environment_id,release_id,artifact_id,
    artifact_digest,commit_oid,tag_name,config,status,logs,sequence,requested_by,rollback_of,
    created_at,approved_at,finished_at,updated_at FROM deployments";

async fn load_deployment(
    tx: &mut Tx,
    repo_id: Uuid,
    deployment_id: Uuid,
) -> Result<Option<DeploymentRow>> {
    Ok(sqlx::query_as(&format!(
        "{DEPLOYMENT_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2"
    ))
    .bind(repo_id)
    .bind(deployment_id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[derive(Deserialize, IntoParams)]
struct DeploymentFilters {
    #[serde(default)]
    environment: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[utoipa::path(get,path="/repositories/{id}/deployments",params(DeploymentFilters),responses((status=200,body=[DeploymentView]),(status=403),(status=404)))]
async fn deployments(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<DeploymentFilters>,
) -> Result<Json<Vec<DeploymentView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<DeploymentRow> = sqlx::query_as(
        "SELECT d.id,d.environment_id,d.release_id,d.artifact_id,
           d.artifact_digest,d.commit_oid,d.tag_name,d.config,d.status,d.logs,d.sequence,
           d.requested_by,d.rollback_of,d.created_at,d.approved_at,d.finished_at,d.updated_at
         FROM deployments d JOIN deploy_environments e ON e.id=d.environment_id
         WHERE d.tenant_id=current_tenant() AND d.repository_id=$1
           AND ($2::text IS NULL OR e.name=$2 OR e.id::text=$2)
           AND ($3::text IS NULL OR d.status=$3)
         ORDER BY d.created_at DESC,d.id DESC LIMIT $4",
    )
    .bind(id)
    .bind(filters.environment.as_deref())
    .bind(filters.status.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    let mut views = Vec::new();
    for row in rows {
        views.push(deployment_view(&mut tx, row).await?);
    }
    Ok(Json(views))
}

#[derive(Deserialize, ToSchema)]
struct DeploymentInput {
    environment: String,
    #[serde(default)]
    release_id: Option<Uuid>,
    #[serde(default)]
    artifact_id: Option<Uuid>,
    #[serde(default)]
    commit_oid: Option<String>,
    #[serde(default)]
    tag_name: Option<String>,
    #[serde(default)]
    config: Option<Value>,
}

#[derive(Serialize, ToSchema)]
struct DeploymentCreated {
    request_id: Uuid,
    deployment_id: Uuid,
    sequence: i32,
    status: String,
}

struct DeploymentPlan {
    environment: EnvironmentRow,
    release_id: Option<Uuid>,
    artifact_id: Option<Uuid>,
    artifact_digest: String,
    commit_oid: String,
    tag_name: String,
    config: Value,
}

async fn resolve_plan(
    app: &App,
    tx: &mut Tx,
    access: &RepoAccess,
    input: &DeploymentInput,
) -> Result<DeploymentPlan> {
    let environment = sqlx::query_as::<_, EnvironmentRow>(&format!(
        "{ENV_SELECT} WHERE tenant_id=current_tenant() AND repository_id=$1 AND name=$2"
    ))
    .bind(access.row.id)
    .bind(input.environment.trim())
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| field_error("environment", "部署环境不存在"))?;
    if input.release_id.is_none() && input.artifact_id.is_none() && input.commit_oid.is_none() {
        return Err(field_error("commit_oid", "请选择发行版、制品或目标提交"));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, access.row.id);
    let mut release_id = input.release_id;
    let artifact_id = input.artifact_id;
    let mut artifact_digest = String::new();
    let mut commit_oid = String::new();
    let mut tag_name = input.tag_name.clone().unwrap_or_default();
    if let Some(artifact) = artifact_id {
        let info: Option<(String, Option<DateTime<Utc>>, String)> = sqlx::query_as(
            "SELECT a.sha256,a.expires_at,p.commit_oid
             FROM pipeline_artifacts a JOIN pipeline_runs p ON p.id=a.run_id
             WHERE a.tenant_id=current_tenant() AND a.repository_id=$1 AND a.id=$2",
        )
        .bind(access.row.id)
        .bind(artifact)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((sha256, expires_at, run_commit)) = info else {
            return Err(field_error("artifact_id", "制品不存在"));
        };
        if expires_at.is_some_and(|value| value <= Utc::now()) {
            return Err(field_error("artifact_id", "制品已过保留期"));
        }
        artifact_digest = sha256;
        commit_oid = run_commit;
    }
    if let Some(release) = release_id {
        let info: Option<(String, String, bool, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT tag_name,target_commit_oid,draft,withdrawn_at FROM releases
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(access.row.id)
        .bind(release)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((release_tag, target, draft, withdrawn_at)) = info else {
            return Err(field_error("release_id", "发行版不存在"));
        };
        if draft || withdrawn_at.is_some() {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "只能部署已发布且未撤回的发行版",
            ));
        }
        if commit_oid.is_empty() {
            commit_oid = target.clone();
        }
        if artifact_digest.is_empty() {
            artifact_digest = target;
        }
        if tag_name.is_empty() {
            tag_name = release_tag;
        }
    } else if artifact_id.is_none() {
        let commit = input
            .commit_oid
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| field_error("commit_oid", "目标提交不能为空"))?;
        if !git::valid_oid(commit) {
            return Err(field_error("commit_oid", "目标提交标识不合法"));
        }
        commit_oid = git::resolve_commit(&dir, commit)
            .await
            .map_err(|_| field_error("commit_oid", "目标提交不存在"))?;
        artifact_digest = commit_oid.clone();
    } else {
        release_id = None;
    }
    if !tag_name.is_empty() && !git::valid_branch_name(&tag_name) {
        return Err(field_error("tag_name", "标签名称不合法"));
    }
    let config = input.config.clone().unwrap_or_else(|| json!({}));
    if !config.is_object() {
        return Err(field_error("config", "部署配置必须是 JSON 对象"));
    }
    if config.to_string().chars().count() > 20_000 {
        return Err(field_error("config", "部署配置过大"));
    }
    Ok(DeploymentPlan {
        environment,
        release_id,
        artifact_id,
        artifact_digest,
        commit_oid,
        tag_name,
        config,
    })
}

#[utoipa::path(post,path="/repositories/{id}/deployments",request_body=DeploymentInput,responses((status=200,body=DeploymentCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn deployment_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<DeploymentInput>,
) -> Result<Json<DeploymentCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    if access.row.archived {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库已归档，停止写入",
        ));
    }
    let plan = resolve_plan(&app, &mut a.tx, &access, &input).await?;
    let sequence: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(sequence),0)+1 FROM deployments
         WHERE tenant_id=current_tenant() AND environment_id=$1",
    )
    .bind(plan.environment.id)
    .fetch_one(&mut *a.tx)
    .await?;
    let immediate = plan.environment.required_approvals == 0;
    let status = if immediate {
        "pending_execution"
    } else {
        "pending_approval"
    };
    let finished = false;
    let deployment_id: Uuid = sqlx::query_scalar(
        "INSERT INTO deployments(tenant_id,repository_id,environment_id,release_id,
           artifact_id,artifact_digest,commit_oid,tag_name,config,status,sequence,
           requested_by,approved_at,finished_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,
           CASE WHEN $12 THEN now() ELSE NULL END,
           CASE WHEN $13 THEN now() ELSE NULL END)
         RETURNING id",
    )
    .bind(id)
    .bind(plan.environment.id)
    .bind(plan.release_id)
    .bind(plan.artifact_id)
    .bind(&plan.artifact_digest)
    .bind(&plan.commit_oid)
    .bind(&plan.tag_name)
    .bind(&plan.config)
    .bind(status)
    .bind(sequence)
    .bind(a.member)
    .bind(immediate)
    .bind(finished)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "deployment.created",
        a.member,
        json!({
            "deployment_id":deployment_id,
            "environment":plan.environment.name,
            "artifact_digest":plan.artifact_digest,
            "commit_oid":plan.commit_oid,
            "sequence":sequence,
        }),
    )
    .await?;
    if immediate {
        record_event(
            &mut a.tx,
            id,
            "deployment.queued",
            a.member,
            json!({"deployment_id":deployment_id,"environment":plan.environment.name}),
        )
        .await?;
    } else {
        crate::modules::notification::notify_deployment_approval(
            &mut a.tx,
            id,
            plan.environment.id,
            deployment_id,
            &format!("部署审批：{}", plan.environment.name),
            &format!("部署 #{sequence} 等待审批"),
            a.member,
        )
        .await?;
    }
    let request_id = a
        .finish_id("repository.deployment.create", deployment_id)
        .await?;
    Ok(Json(DeploymentCreated {
        request_id,
        deployment_id,
        sequence,
        status: status.to_owned(),
    }))
}

#[utoipa::path(get,path="/repositories/{id}/deployments/{deployment_id}",responses((status=200,body=DeploymentView),(status=403),(status=404)))]
async fn deployment_get(
    a: Auth,
    Path((id, deployment_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DeploymentView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_deployment(&mut tx, id, deployment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "部署记录不存在"))?;
    Ok(Json(deployment_view(&mut tx, row).await?))
}

async fn can_approve_environment(
    tx: &mut Tx,
    access: &RepoAccess,
    environment_id: Uuid,
    member: Uuid,
) -> Result<bool> {
    if access.row.admin_override || rank(access) >= git::role_rank("maintainer") {
        return Ok(true);
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM environment_approvers
         WHERE tenant_id=current_tenant() AND environment_id=$1 AND membership_id=$2)",
    )
    .bind(environment_id)
    .bind(member)
    .fetch_one(&mut **tx)
    .await?;
    Ok(exists)
}

#[derive(Serialize, ToSchema)]
struct DeploymentApproved {
    request_id: Uuid,
    status: String,
    approvals_count: i64,
    required_approvals: i32,
}

#[utoipa::path(post,path="/repositories/{id}/deployments/{deployment_id}/approve",responses((status=200,body=DeploymentApproved),(status=403),(status=404),(status=409)))]
async fn deployment_approve(
    mut a: Auth,
    Path((id, deployment_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DeploymentApproved>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_deployment(&mut a.tx, id, deployment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "部署记录不存在"))?;
    if row.status != "pending_approval" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "部署记录不在等待批准状态",
        ));
    }
    if !can_approve_environment(&mut a.tx, &access, row.environment_id, a.member).await? {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号无权批准该环境的部署",
        ));
    }
    let inserted = sqlx::query(
        "INSERT INTO deployment_approvals(tenant_id,deployment_id,membership_id)
         VALUES(current_tenant(),$1,$2) ON CONFLICT DO NOTHING",
    )
    .bind(deployment_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "当前账号已批准过该部署",
        ));
    }
    let environment = load_environment(&mut a.tx, id, row.environment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "环境不存在"))?;
    let approvals_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM deployment_approvals
         WHERE tenant_id=current_tenant() AND deployment_id=$1",
    )
    .bind(deployment_id)
    .fetch_one(&mut *a.tx)
    .await?;
    let deployed = approvals_count >= i64::from(environment.required_approvals);
    let status = if deployed {
        "pending_execution"
    } else {
        "pending_approval"
    };
    if deployed {
        sqlx::query(
            "UPDATE deployments SET status=$3,approved_at=now(),
               finished_at=CASE WHEN $4 THEN now() ELSE NULL END,updated_at=now()
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(id)
        .bind(deployment_id)
        .bind(status)
        .bind(false)
        .execute(&mut *a.tx)
        .await?;
    }
    record_event(
        &mut a.tx,
        id,
        if deployed {
            "deployment.queued"
        } else {
            "deployment.approved"
        },
        a.member,
        json!({
            "deployment_id":deployment_id,
            "environment":environment.name,
            "approvals_count":approvals_count,
        }),
    )
    .await?;
    let request_id = a
        .finish_id("repository.deployment.approve", deployment_id)
        .await?;
    Ok(Json(DeploymentApproved {
        request_id,
        status: status.to_owned(),
        approvals_count,
        required_approvals: environment.required_approvals,
    }))
}

#[utoipa::path(post,path="/repositories/{id}/deployments/{deployment_id}/cancel",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn deployment_cancel(
    mut a: Auth,
    Path((id, deployment_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_deployment(&mut a.tx, id, deployment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "部署记录不存在"))?;
    if !matches!(
        row.status.as_str(),
        "pending_approval" | "pending_execution"
    ) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "只有等待批准或等待执行的部署可以取消",
        ));
    }
    if row.requested_by != a.member
        && !(access.row.admin_override || rank(&access) >= git::role_rank("maintainer"))
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有发起人或维护者可以取消部署",
        ));
    }
    sqlx::query(
        "UPDATE deployments SET status='cancelled',finished_at=now(),updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(deployment_id)
    .execute(&mut *a.tx)
    .await?;
    super::jobs::cancel_deployment(&mut a.tx, deployment_id).await?;
    record_event(
        &mut a.tx,
        id,
        "deployment.cancelled",
        a.member,
        json!({"deployment_id":deployment_id}),
    )
    .await?;
    a.finish("repository.deployment.cancel", deployment_id)
        .await
}

#[utoipa::path(post,path="/repositories/{id}/deployments/{deployment_id}/rollback",responses((status=200,body=DeploymentCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn deployment_rollback(
    mut a: Auth,
    Path((id, deployment_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<DeploymentCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let source = load_deployment(&mut a.tx, id, deployment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "部署记录不存在"))?;
    if source.status != "success" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "只能回退到已成功的历史部署",
        ));
    }
    let environment = load_environment(&mut a.tx, id, source.environment_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "环境不存在"))?;
    let sequence: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(sequence),0)+1 FROM deployments
         WHERE tenant_id=current_tenant() AND environment_id=$1",
    )
    .bind(environment.id)
    .fetch_one(&mut *a.tx)
    .await?;
    let immediate = environment.required_approvals == 0;
    let status = if immediate {
        "pending_execution"
    } else {
        "pending_approval"
    };
    let finished = false;
    let new_id: Uuid = sqlx::query_scalar(
        "INSERT INTO deployments(tenant_id,repository_id,environment_id,release_id,
           artifact_id,artifact_digest,commit_oid,tag_name,config,status,sequence,
           requested_by,rollback_of,approved_at,finished_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,
           CASE WHEN $13 THEN now() ELSE NULL END,
           CASE WHEN $14 THEN now() ELSE NULL END)
         RETURNING id",
    )
    .bind(id)
    .bind(environment.id)
    .bind(source.release_id)
    .bind(source.artifact_id)
    .bind(&source.artifact_digest)
    .bind(&source.commit_oid)
    .bind(&source.tag_name)
    .bind(&source.config)
    .bind(status)
    .bind(sequence)
    .bind(a.member)
    .bind(deployment_id)
    .bind(immediate)
    .bind(finished)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "deployment.rollback_requested",
        a.member,
        json!({
            "deployment_id":new_id,
            "rollback_of":deployment_id,
            "environment":environment.name,
            "artifact_digest":source.artifact_digest,
        }),
    )
    .await?;
    if !immediate {
        crate::modules::notification::notify_deployment_approval(
            &mut a.tx,
            id,
            environment.id,
            new_id,
            &format!("部署回退审批：{}", environment.name),
            &format!("回退部署 #{sequence} 等待审批"),
            a.member,
        )
        .await?;
    }
    let request_id = a
        .finish_id("repository.deployment.rollback", new_id)
        .await?;
    Ok(Json(DeploymentCreated {
        request_id,
        deployment_id: new_id,
        sequence,
        status: status.to_owned(),
    }))
}

#[derive(FromRow)]
struct DeployExecJob {
    id: Uuid,
    repository_id: Uuid,
    environment_id: Uuid,
    release_id: Option<Uuid>,
    artifact_id: Option<Uuid>,
    artifact_digest: String,
    commit_oid: String,
    tag_name: String,
    config: Value,
    sequence: i32,
    requested_by: Uuid,
    environment_name: String,
    deploy_image: String,
    deploy_command: String,
    deploy_timeout_seconds: i32,
    deploy_pool: String,
    execution_attempt: i32,
    execution_job_id: Option<Uuid>,
}

fn redact_deploy_logs(mut logs: String, variables: &[(String, String)]) -> String {
    for (_, value) in variables.iter().filter(|(_, value)| !value.is_empty()) {
        logs = logs.replace(value, "[已脱敏]");
    }
    logs
}

fn truncate_deploy_logs(mut logs: String) -> String {
    const LIMIT: usize = 500_000;
    if logs.chars().count() > LIMIT {
        logs = logs.chars().take(LIMIT).collect::<String>();
        logs.push_str("\n…（日志已截断）");
    }
    logs
}

async fn run_deployment_runner(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
    job: &DeployExecJob,
    variables: &[(String, String)],
    artifact: Option<&(String, String)>,
) -> (Option<bool>, String) {
    let mut logs = String::new();
    let workspace = crate::execution_root_dir()
        .join("deployments")
        .join(tenant.to_string())
        .join(job.id.to_string());
    if let Err(error) = std::fs::create_dir_all(&workspace) {
        return (Some(false), format!("无法创建部署工作目录：{error}\n"));
    }
    if let Some((storage_path, name)) = artifact {
        let changed =
            tokio::fs::copy(git_root.join(storage_path), workspace.join("artifact")).await;
        if let Err(error) = changed {
            return (Some(false), format!("无法准备部署制品 {name}：{error}\n"));
        }
        logs.push_str(&format!("挂载制品：{name}\n"));
    }
    let mut tx = match pool.begin().await {
        Ok(tx) => tx,
        Err(error) => return (Some(false), format!("无法连接部署资源池：{error}\n")),
    };
    if super::scope(&mut tx, tenant).await.is_err() {
        return (Some(false), "无法设置租户上下文".to_owned());
    }
    let pool_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM resource_pools
         WHERE tenant_id=current_tenant() AND active
           AND (name=$1 OR id::text=$1) AND kind='docker'
         LIMIT 1",
    )
    .bind(job.deploy_pool.trim())
    .fetch_optional(&mut *tx)
    .await
    .unwrap_or(None);
    if tx.commit().await.is_err() {
        return (Some(false), "无法提交部署资源池查询".to_owned());
    }
    let Some(pool_id) = pool_id else {
        return (Some(false), "部署资源池不存在或未启用".to_owned());
    };
    let mut envs = serde_json::Map::new();
    for (key, value) in variables {
        envs.insert(key.clone(), Value::String(value.clone()));
    }
    let metadata = [
        ("NEXORA_DEPLOY_ID", job.id.to_string()),
        ("NEXORA_DEPLOY_REPOSITORY", job.repository_id.to_string()),
        ("NEXORA_DEPLOY_ENVIRONMENT", job.environment_name.clone()),
        (
            "NEXORA_DEPLOY_RELEASE",
            job.release_id.map(|id| id.to_string()).unwrap_or_default(),
        ),
        ("NEXORA_DEPLOY_ARTIFACT_DIGEST", job.artifact_digest.clone()),
        ("NEXORA_DEPLOY_COMMIT", job.commit_oid.clone()),
        ("NEXORA_DEPLOY_TAG", job.tag_name.clone()),
        ("NEXORA_DEPLOY_SEQUENCE", job.sequence.to_string()),
        ("NEXORA_DEPLOY_CONFIG", job.config.to_string()),
    ];
    for (key, value) in metadata {
        envs.insert(key.to_owned(), Value::String(value));
    }
    if artifact.is_some() {
        envs.insert(
            "NEXORA_DEPLOY_ARTIFACT".to_owned(),
            Value::String("/deploy/artifact".to_owned()),
        );
    }
    let workspace = std::fs::canonicalize(&workspace)
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|_| workspace.to_string_lossy().into_owned());
    let payload = json!({
        "image": job.deploy_image,
        "cmd": job.deploy_command,
        "workspace": workspace,
        "workspace_target": "/deploy",
        "env": envs,
        "timeout_seconds": job.deploy_timeout_seconds.clamp(1, 86_400),
        "deployment_id": job.id,
        "deployment_attempt": job.execution_attempt,
        "environment_sequence": job.sequence,
        "commit_oid": job.commit_oid,
    });
    let runner_job_id = if let Some(existing) = job.execution_job_id {
        existing
    } else {
        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(error) => return (Some(false), format!("无法创建部署任务：{error}\n")),
        };
        if super::scope(&mut tx, tenant).await.is_err() {
            return (Some(false), "无法设置租户上下文".to_owned());
        }
        let runner_job_id: Uuid =
            match super::jobs::enqueue(&mut tx, None, pool_id, "deployment", &payload, 3).await {
                Ok(value) => value,
                Err(error) => return (Some(false), format!("无法进入部署执行队列：{error}\n")),
            };
        let linked = sqlx::query(
            "UPDATE deployments SET execution_job_id=$3,updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1 AND status='running'
               AND execution_attempt=$2 AND execution_job_id IS NULL",
        )
        .bind(job.id)
        .bind(job.execution_attempt)
        .bind(runner_job_id)
        .execute(&mut *tx)
        .await;
        if !linked.is_ok_and(|result| result.rows_affected() == 1) {
            return (None, "部署尝试已变化，停止创建重复执行任务".to_owned());
        }
        if tx.commit().await.is_err() {
            return (Some(false), "无法提交部署任务".to_owned());
        }
        runner_job_id
    };
    let timeout = Duration::from_secs(job.deploy_timeout_seconds.clamp(1, 86_400) as u64);
    loop {
        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(error) => return (Some(false), format!("{logs}无法查询部署任务：{error}\n")),
        };
        if super::scope(&mut tx, tenant).await.is_err() {
            return (Some(false), format!("{logs}无法设置租户上下文\n"));
        }
        let row: Option<(String, Option<Value>, Option<String>, i32, DateTime<Utc>)> =
            sqlx::query_as(
                "SELECT status,result,error,attempts,created_at FROM jobs
             WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(runner_job_id)
            .fetch_optional(&mut *tx)
            .await
            .ok()
            .flatten();
        let _ = tx.commit().await;
        let Some((status, result, error, attempts, created_at)) = row else {
            return (Some(false), format!("{logs}部署任务不存在\n"));
        };
        match status.as_str() {
            "completed" => {
                let result = result.unwrap_or_else(|| json!({}));
                if result.get("simulated").and_then(Value::as_bool) == Some(true) {
                    return (
                        Some(false),
                        truncate_deploy_logs(format!("{logs}模拟回执不能作为正式部署结果\n")),
                    );
                }
                let Some(exit_code) = result.get("exit_code").and_then(Value::as_i64) else {
                    return (
                        Some(false),
                        truncate_deploy_logs(format!("{logs}部署回执缺少退出码\n")),
                    );
                };
                let identity_valid = result
                    .get("adapter")
                    .and_then(Value::as_str)
                    .is_some_and(|adapter| !adapter.trim().is_empty() && adapter != "simulate")
                    && result.get("runner_id").and_then(Value::as_str).is_some()
                    && result.get("job_id").and_then(Value::as_str)
                        == Some(runner_job_id.to_string()).as_deref()
                    && result.get("attempt").and_then(Value::as_i64) == Some(i64::from(attempts))
                    && result.get("deployment_id").and_then(Value::as_str)
                        == Some(job.id.to_string()).as_deref()
                    && result.get("deployment_attempt").and_then(Value::as_i64)
                        == Some(i64::from(job.execution_attempt))
                    && result.get("environment_sequence").and_then(Value::as_i64)
                        == Some(i64::from(job.sequence))
                    && result.get("commit_oid").and_then(Value::as_str)
                        == Some(job.commit_oid.as_str());
                if !identity_valid {
                    return (
                        Some(false),
                        truncate_deploy_logs(format!(
                            "{logs}部署回执的执行节点、尝试号、环境序号或目标版本不匹配\n"
                        )),
                    );
                }
                let stdout = result.get("stdout").and_then(Value::as_str).unwrap_or("");
                let stderr = result.get("stderr").and_then(Value::as_str).unwrap_or("");
                let mut text = format!("{logs}{stdout}{stderr}");
                if exit_code != 0 {
                    if !text.ends_with('\n') {
                        text.push('\n');
                    }
                    text.push_str(&format!("部署容器退出状态：{exit_code}\n"));
                }
                let _ = std::fs::remove_dir_all(
                    crate::execution_root_dir()
                        .join("deployments")
                        .join(tenant.to_string())
                        .join(job.id.to_string()),
                );
                return (Some(exit_code == 0), truncate_deploy_logs(text));
            }
            "failed" | "cancelled" | "uncertain" => {
                let message = error.unwrap_or_else(|| format!("执行节点返回状态 {status}"));
                let _ = std::fs::remove_dir_all(
                    crate::execution_root_dir()
                        .join("deployments")
                        .join(tenant.to_string())
                        .join(job.id.to_string()),
                );
                return (
                    (status != "uncertain").then_some(false),
                    truncate_deploy_logs(format!("{logs}{message}\n")),
                );
            }
            _ => {}
        }
        let elapsed = Utc::now()
            .signed_duration_since(created_at)
            .to_std()
            .unwrap_or_default();
        if elapsed >= timeout {
            let mut timeout_tx = match pool.begin().await {
                Ok(tx) => tx,
                Err(error) => return (None, format!("{logs}超时取消无法开启事务：{error}\n")),
            };
            if super::scope(&mut timeout_tx, tenant).await.is_err() {
                return (None, format!("{logs}超时取消无法设置租户上下文\n"));
            }
            let queued = status == "queued";
            let message = if queued {
                "部署排队等待执行节点超时"
            } else {
                "部署执行超时，目标状态待核对"
            };
            let affected = super::jobs::timeout(&mut timeout_tx, runner_job_id, queued, message)
                .await
                .unwrap_or(0);
            if affected != 1 {
                return (
                    None,
                    truncate_deploy_logs(format!("{logs}部署状态已变化，等待核对执行结果\n")),
                );
            }
            if timeout_tx.commit().await.is_err() {
                return (None, format!("{logs}部署超时状态提交失败\n"));
            }
            if status == "queued" {
                return (
                    Some(false),
                    truncate_deploy_logs(format!("{logs}等待执行节点超时，排队任务已取消\n")),
                );
            }
            return (
                None,
                truncate_deploy_logs(format!("{logs}部署执行超时，目标状态待核对\n")),
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

async fn run_deployment(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
    job: &DeployExecJob,
    variables: &[(String, String)],
    artifact: Option<&(String, String)>,
) -> (Option<bool>, String) {
    if !job.deploy_pool.trim().is_empty() {
        return run_deployment_runner(pool, tenant, git_root, job, variables, artifact).await;
    }
    if std::env::var("NEXORA_ENV").is_ok_and(|value| value == "production") {
        return (
            Some(false),
            "生产部署必须配置受信执行资源池，禁止 Worker 直接执行".to_owned(),
        );
    }
    let container = format!("nexora-deploy-{}", job.id.simple());
    let mut command = Command::new("docker");
    command
        .args(["run", "--rm", "--name"])
        .arg(&container)
        .arg("--pids-limit")
        .arg("256");
    let mut logs = String::new();
    if let Some((storage_path, name)) = artifact {
        let host_path = git_root.join(storage_path);
        if !host_path.exists() {
            return (Some(false), format!("部署制品文件不存在：{name}\n"));
        }
        let host_path = std::fs::canonicalize(&host_path).unwrap_or(host_path);
        command
            .arg("--volume")
            .arg(format!("{}:/deploy/artifact:ro", host_path.display()))
            .arg("--workdir")
            .arg("/deploy")
            .arg("--env")
            .arg("NEXORA_DEPLOY_ARTIFACT=/deploy/artifact");
        logs.push_str(&format!("挂载制品：{name}\n"));
    }
    for (key, value) in variables {
        command.arg("--env").arg(format!("{key}={value}"));
    }
    let metadata = [
        ("NEXORA_DEPLOY_ID", job.id.to_string()),
        ("NEXORA_DEPLOY_REPOSITORY", job.repository_id.to_string()),
        ("NEXORA_DEPLOY_ENVIRONMENT", job.environment_name.clone()),
        (
            "NEXORA_DEPLOY_RELEASE",
            job.release_id.map(|id| id.to_string()).unwrap_or_default(),
        ),
        ("NEXORA_DEPLOY_ARTIFACT_DIGEST", job.artifact_digest.clone()),
        ("NEXORA_DEPLOY_COMMIT", job.commit_oid.clone()),
        ("NEXORA_DEPLOY_TAG", job.tag_name.clone()),
        ("NEXORA_DEPLOY_SEQUENCE", job.sequence.to_string()),
        ("NEXORA_DEPLOY_CONFIG", job.config.to_string()),
    ];
    for (key, value) in metadata {
        command.arg("--env").arg(format!("{key}={value}"));
    }
    command
        .arg("--")
        .arg(job.deploy_image.trim())
        .arg("sh")
        .arg("-c")
        .arg(&job.deploy_command)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) => return (Some(false), format!("无法启动部署容器：{error}\n")),
    };
    let timeout = Duration::from_secs(job.deploy_timeout_seconds.clamp(1, 86_400) as u64);
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            logs.push_str(&String::from_utf8_lossy(&output.stdout));
            logs.push_str(&String::from_utf8_lossy(&output.stderr));
            let success = output.status.success();
            if !success && !logs.ends_with('\n') {
                logs.push('\n');
            }
            if !success {
                logs.push_str(&format!(
                    "部署容器退出状态：{}\n",
                    output.status.code().unwrap_or(-1)
                ));
            }
            (Some(success), truncate_deploy_logs(logs))
        }
        Ok(Err(error)) => (
            Some(false),
            truncate_deploy_logs(format!("{logs}等待部署容器失败：{error}\n")),
        ),
        Err(_) => {
            let _ = Command::new("docker")
                .args(["rm", "-f", &container])
                .status()
                .await;
            (
                Some(false),
                truncate_deploy_logs(format!("{logs}部署执行超时\n")),
            )
        }
    }
}

/// Worker 处理已批准且配置了受信容器任务的部署。
pub(crate) async fn process_deployments(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let mut processed = 0;
    while processed < 4 {
        let mut tx = pool.begin().await?;
        super::scope(&mut tx, tenant)
            .await
            .map_err(|_| std::io::Error::other("无法设置租户上下文"))?;
        let job: Option<DeployExecJob> = sqlx::query_as(
            "SELECT d.id,d.repository_id,d.environment_id,d.release_id,d.artifact_id,
               d.artifact_digest,d.commit_oid,d.tag_name,d.config,d.sequence,
               d.requested_by,e.name environment_name,e.deploy_image,e.deploy_command,
               e.deploy_timeout_seconds,e.deploy_pool,d.execution_attempt,d.execution_job_id
             FROM deployments d
             JOIN deploy_environments e ON e.id=d.environment_id AND e.tenant_id=d.tenant_id
             WHERE d.tenant_id=current_tenant() AND d.status IN ('pending_execution','running')
               AND e.deploy_image<>'' AND e.deploy_command<>''
             ORDER BY d.created_at,d.id
             LIMIT 1 FOR UPDATE OF d SKIP LOCKED",
        )
        .fetch_optional(&mut *tx)
        .await?;
        let Some(mut job) = job else {
            tx.commit().await?;
            break;
        };
        job.execution_attempt = sqlx::query_scalar(
            "UPDATE deployments SET status='running',
               execution_attempt=execution_attempt+CASE WHEN status='pending_execution' THEN 1 ELSE 0 END,
               logs=CASE WHEN status='pending_execution' THEN '开始执行部署' ELSE logs END
             WHERE tenant_id=current_tenant() AND id=$1 AND status IN ('pending_execution','running')
             RETURNING execution_attempt",
        )
        .bind(job.id)
        .fetch_one(&mut *tx)
        .await?;
        let variables: Vec<(String, String)> = if job.deploy_pool.trim().is_empty() {
            let key = secret_key_at(git_root).map_err(|_| "无法读取部署密钥")?;
            sqlx::query_as(
                "SELECT key,
                   CASE WHEN secret THEN pgp_sym_decrypt(encrypted_value,$2) ELSE value END
                 FROM environment_variables
                 WHERE tenant_id=current_tenant() AND environment_id=$1
                 ORDER BY key",
            )
            .bind(job.environment_id)
            .bind(&key)
            .fetch_all(&mut *tx)
            .await?
        } else {
            Vec::new()
        };
        let artifact: Option<(String, String)> = if let Some(artifact_id) = job.artifact_id {
            sqlx::query_as(
                "SELECT storage_path,name FROM pipeline_artifacts
                 WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(artifact_id)
            .fetch_optional(&mut *tx)
            .await?
        } else {
            None
        };
        tx.commit().await?;
        let (success, logs) =
            run_deployment(pool, tenant, git_root, &job, &variables, artifact.as_ref()).await;
        let logs = redact_deploy_logs(logs, &variables);
        let mut tx = pool.begin().await?;
        super::scope(&mut tx, tenant)
            .await
            .map_err(|_| std::io::Error::other("无法设置租户上下文"))?;
        let status = match success {
            Some(true) => "success",
            Some(false) => "failure",
            None => "uncertain",
        };
        let finalized = sqlx::query(
            "UPDATE deployments SET status=$2,logs=$3,
               execution_receipt=(SELECT result FROM jobs WHERE jobs.id=deployments.execution_job_id),
               finished_at=CASE WHEN $2='uncertain' THEN NULL ELSE now() END,updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1 AND status='running'
               AND execution_attempt=$4",
        )
        .bind(job.id)
        .bind(status)
        .bind(&logs)
        .bind(job.execution_attempt)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        if finalized == 1 {
            record_event(
                &mut tx,
                job.repository_id,
                match success {
                    Some(true) => "deployment.deployed",
                    Some(false) => "deployment.failed",
                    None => "deployment.uncertain",
                },
                job.requested_by,
                json!({
                    "deployment_id":job.id,
                    "environment":job.environment_name,
                    "artifact_digest":job.artifact_digest,
                    "commit_oid":job.commit_oid,
                    "attempt":job.execution_attempt,
                }),
            )
            .await
            .map_err(|_| std::io::Error::other("无法记录部署事件"))?;
        }
        tx.commit().await?;
        processed += 1;
    }
    Ok(processed)
}
