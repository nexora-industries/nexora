//! 智能体库：草稿修订、不可变候选版本与发布（docs/16 第 4.1、5、8 节）。
//!
//! 维护者编辑草稿（带 `expected_revision`），由草稿生成不可变候选版本；
//! 候选摘要固定，发布时核对摘要后才成为任何项目授权可引用的已发布版本。

use super::agent::AgentDef;
use super::*;
use chrono::{DateTime, Utc};
use serde_json::json;

fn not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not_found", "智能体不存在")
}

fn forbidden() -> Error {
    Error::new(StatusCode::FORBIDDEN, "forbidden", "当前账号没有此权限")
}

fn invalid(message: &'static str) -> Error {
    Error::invalid(message)
}

async fn can_edit(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    definitions: bool,
    agent: Uuid,
) -> Result<bool> {
    if admin || definitions {
        return Ok(true);
    }
    let maintainer: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT maintainer_id FROM agents WHERE id=$1")
            .bind(agent)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(maintainer.flatten() == Some(member))
}

#[derive(Serialize, ToSchema)]
pub struct DraftChanged {
    pub request_id: Uuid,
    pub agent_id: Uuid,
    pub draft_revision: i32,
}

#[derive(Deserialize, ToSchema)]
pub struct DraftUpdate {
    /// 草稿修订号；与当前值不符返回 409，避免并发覆盖。
    pub expected_revision: i32,
    pub name: Option<String>,
    pub description: Option<String>,
    pub visibility: Option<String>,
    pub maintainer_id: Option<Uuid>,
    pub definition: Option<AgentDef>,
}

#[utoipa::path(patch,operation_id="agent_draft_update",path="/agents/{agent}/draft",
  params(("agent"=Uuid, Path)),request_body=DraftUpdate,
  responses((status=200,body=DraftChanged),(status=403),(status=404),(status=409),(status=422)))]
async fn draft_update(
    mut a: Auth,
    Path(agent): Path<Uuid>,
    Json(input): Json<DraftUpdate>,
) -> Result<Json<DraftChanged>> {
    let definitions = a.permissions.iter().any(|value| value == "definitions");
    if !can_edit(&mut a.tx, a.member, a.admin, definitions, agent).await? {
        return Err(forbidden());
    }
    let row: Option<(String, String, Value, i32, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT name,description,draft,draft_revision,visibility,maintainer_id
         FROM agents WHERE id=$1 FOR UPDATE",
    )
    .bind(agent)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((name, description, draft, draft_revision, visibility, maintainer_id)) = row else {
        return Err(not_found());
    };
    if input.expected_revision != draft_revision {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "草稿已被其他操作修改，请重新读取后再保存",
            json!({
                "code":"conflict",
                "draft_revision": draft_revision,
                "allowed_actions":["reload","retry"]
            }),
        ));
    }
    let name = match input.name {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() || value.chars().count() > 80 {
                return Err(invalid("智能体名称应为 1 到 80 个字符"));
            }
            value.to_owned()
        }
        None => name,
    };
    let description = input
        .description
        .map(|value| value.trim().to_owned())
        .unwrap_or(description);
    let visibility = match input.visibility {
        Some(value) => {
            if !matches!(value.as_str(), "private" | "tenant" | "public") {
                return Err(invalid("可见范围只能是 private、tenant 或 public"));
            }
            value
        }
        None => visibility,
    };
    let maintainer_id = match input.maintainer_id {
        Some(target) => {
            let active: Option<bool> =
                sqlx::query_scalar("SELECT active FROM memberships WHERE id=$1")
                    .bind(target)
                    .fetch_optional(&mut *a.tx)
                    .await?;
            if active != Some(true) {
                return Err(invalid("维护者不存在或已停用"));
            }
            Some(target)
        }
        None => maintainer_id,
    };
    let draft = match input.definition {
        Some(def) => {
            super::agent::validate_agent_def(&mut a.tx, a.member, a.admin, &def).await?;
            serde_json::to_value(&def).unwrap_or_else(|_| json!({}))
        }
        None => draft,
    };
    let next = draft_revision + 1;
    sqlx::query(
        "UPDATE agents SET name=$1,description=$2,draft=$3,visibility=$4,maintainer_id=$5,
           draft_revision=$6,updated_at=now() WHERE id=$7",
    )
    .bind(&name)
    .bind(&description)
    .bind(&draft)
    .bind(&visibility)
    .bind(maintainer_id)
    .bind(next)
    .bind(agent)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("agents.draft.update", format!("{agent} r{next}"))
        .await?;
    Ok(Json(DraftChanged {
        request_id,
        agent_id: agent,
        draft_revision: next,
    }))
}

#[derive(Serialize, ToSchema)]
pub struct AgentVersionView {
    pub request_id: Uuid,
    pub agent_id: Uuid,
    pub version: i32,
    pub status: String,
    pub content_hash: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Deserialize, ToSchema, Default)]
pub struct CandidateCreate {
    /// 可选的草稿修订号校验；不正确时拒绝生成候选。
    pub expected_draft_revision: Option<i32>,
    /// 可选直接给出候选内容；缺省使用当前草稿。
    pub spec: Option<AgentDef>,
}

#[utoipa::path(post,operation_id="agent_version_create",path="/agents/{agent}/versions",
  params(("agent"=Uuid, Path)),request_body=CandidateCreate,
  responses((status=200,body=AgentVersionView),(status=403),(status=404),(status=409),(status=422)))]
async fn candidate_create(
    mut a: Auth,
    Path(agent): Path<Uuid>,
    Json(input): Json<CandidateCreate>,
) -> Result<Json<AgentVersionView>> {
    let definitions = a.permissions.iter().any(|value| value == "definitions");
    if !can_edit(&mut a.tx, a.member, a.admin, definitions, agent).await? {
        return Err(forbidden());
    }
    let row: Option<(Value, i32, String)> =
        sqlx::query_as("SELECT draft,draft_revision,status FROM agents WHERE id=$1 FOR UPDATE")
            .bind(agent)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((draft, draft_revision, status)) = row else {
        return Err(not_found());
    };
    if status == "disabled" {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_disabled",
            "智能体已停用，不能创建候选版本",
            json!({"blockers":[{"code":"agent_disabled","remedy":"enable_agent"}]}),
        ));
    }
    if input
        .expected_draft_revision
        .is_some_and(|expected| expected != draft_revision)
    {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "conflict",
            "草稿已被其他操作修改，请重新读取后再创建候选",
            json!({"code":"conflict","draft_revision":draft_revision}),
        ));
    }
    let def: AgentDef = match input.spec {
        Some(def) => def,
        None => serde_json::from_value(draft).map_err(|_| invalid("智能体草稿无法解析"))?,
    };
    super::agent::validate_agent_def(&mut a.tx, a.member, a.admin, &def).await?;
    let spec = serde_json::to_value(&def).unwrap_or_else(|_| json!({}));
    let hash = super::agent_access::spec_hash(&spec);
    // 同一内容只保留一个待发布候选，重复提交返回已存在的候选。
    let existing: Option<(i32, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT version,status,created_at FROM agent_versions
         WHERE agent_id=$1 AND content_hash=$2 AND status='candidate'
         ORDER BY version DESC LIMIT 1",
    )
    .bind(agent)
    .bind(&hash)
    .fetch_optional(&mut *a.tx)
    .await?;
    if let Some((version, status, created_at)) = existing {
        let request_id = a.request_id();
        a.tx.commit().await?;
        return Ok(Json(AgentVersionView {
            request_id,
            agent_id: agent,
            version,
            status,
            content_hash: hash,
            created_at,
        }));
    }
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(version),0)::int+1 FROM agent_versions WHERE agent_id=$1",
    )
    .bind(agent)
    .fetch_one(&mut *a.tx)
    .await?;
    let created_at: DateTime<Utc> = sqlx::query_scalar(
        "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot,spec,content_hash,status)
         VALUES(current_tenant(),$1,$2,$3,$3,$4,'candidate') RETURNING created_at",
    )
    .bind(agent)
    .bind(version)
    .bind(&spec)
    .bind(&hash)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("agents.version.candidate", format!("{agent} v{version}"))
        .await?;
    Ok(Json(AgentVersionView {
        request_id,
        agent_id: agent,
        version,
        status: "candidate".to_owned(),
        content_hash: hash,
        created_at,
    }))
}

#[derive(Deserialize, ToSchema, Default)]
pub struct VersionPublish {
    /// 发布时核对候选内容摘要；不一致返回 409。
    pub content_hash: Option<String>,
    /// 隔离试运行回执（由试运行服务生成）；只作为发布依据，不作为正式任务证据。
    pub test_receipt: Option<Value>,
}

#[derive(sqlx::FromRow)]
struct VersionState {
    status: String,
    content_hash: String,
    published_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
pub struct VersionPublished {
    pub request_id: Uuid,
    pub agent_id: Uuid,
    pub version: i32,
    pub status: String,
    pub content_hash: String,
    pub published_at: Option<DateTime<Utc>>,
}

#[utoipa::path(post,operation_id="agent_version_publish",path="/agents/{agent}/versions/{version}/publish",
  params(("agent"=Uuid, Path),("version"=i32, Path)),request_body=VersionPublish,
  responses((status=200,body=VersionPublished),(status=403),(status=404),(status=409),(status=422)))]
async fn version_publish(
    mut a: Auth,
    Path((agent, version)): Path<(Uuid, i32)>,
    Json(input): Json<VersionPublish>,
) -> Result<Json<VersionPublished>> {
    let definitions = a.permissions.iter().any(|value| value == "definitions");
    if !can_edit(&mut a.tx, a.member, a.admin, definitions, agent).await? {
        return Err(forbidden());
    }
    let row: Option<VersionState> = sqlx::query_as(
        "SELECT status,content_hash,published_at FROM agent_versions
         WHERE agent_id=$1 AND version=$2 FOR UPDATE",
    )
    .bind(agent)
    .bind(version)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(VersionState {
        status,
        content_hash,
        published_at: _,
    }) = row
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体版本不存在",
        ));
    };
    if input
        .content_hash
        .as_deref()
        .is_some_and(|expected| expected != content_hash)
    {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "content_hash_mismatch",
            "候选版本内容摘要不一致，请重新创建候选后再发布",
            json!({
                "code":"content_hash_mismatch",
                "content_hash": content_hash,
                "allowed_actions":["create_candidate"]
            }),
        ));
    }
    if status == "revoked" {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "agent_version_revoked",
            "已撤销的版本不能再次发布",
            json!({"blockers":[{"code":"agent_version_revoked"}]}),
        ));
    }
    if status == "candidate" {
        sqlx::query(
            "UPDATE agent_versions SET status='published',published_by=$3,published_at=now(),
               test_receipt=COALESCE($4,test_receipt)
             WHERE agent_id=$1 AND version=$2",
        )
        .bind(agent)
        .bind(version)
        .bind(a.member)
        .bind(input.test_receipt)
        .execute(&mut *a.tx)
        .await?;
        sqlx::query(
            "UPDATE agents SET version=$2,updated_at=now()
             WHERE id=$1 AND version < $2",
        )
        .bind(agent)
        .bind(version)
        .execute(&mut *a.tx)
        .await?;
    }
    let state: VersionState = sqlx::query_as(
        "SELECT status,content_hash,published_at FROM agent_versions WHERE agent_id=$1 AND version=$2",
    )
    .bind(agent)
    .bind(version)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("agents.version.publish", format!("{agent} v{version}"))
        .await?;
    Ok(Json(VersionPublished {
        request_id,
        agent_id: agent,
        version,
        status: state.status,
        content_hash: state.content_hash,
        published_at: state.published_at,
    }))
}

pub(crate) fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(draft_update))
        .routes(routes!(candidate_create))
        .routes(routes!(version_publish))
}
