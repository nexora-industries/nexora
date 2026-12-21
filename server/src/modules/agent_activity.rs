//! 统一运行记录 API（docs/16 第 7.2、8 节）。
//!
//! 运行列表与详情共用来源鉴权：发起人可读自己的运行内容；项目成员只看
//! 运行元数据与已交付成果；对话正文、spec 与输入快照只对发起人/管理员展示。

use super::*;
use axum::extract::Query;
use chrono::{DateTime, Utc};

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AgentRunQuery {
    project_id: Option<Uuid>,
    agent_id: Option<Uuid>,
    scenario: Option<String>,
    status: Option<String>,
    limit: Option<i64>,
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
pub struct AgentRunView {
    pub id: Uuid,
    pub thread_id: Uuid,
    pub scenario: String,
    pub agent_id: Option<Uuid>,
    pub agent_name: Option<String>,
    pub agent_version: Option<i32>,
    pub project_id: Option<Uuid>,
    pub binding_id: Option<Uuid>,
    pub binding_revision: Option<i32>,
    pub status: String,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub requested_by: Option<Uuid>,
    pub created_at: DateTime<Utc>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cost: f64,
    pub currency: String,
    pub title: String,
    pub has_result: bool,
}

const RUN_VIEW_SELECT: &str = "SELECT r.id,r.thread_id,r.scenario,r.agent_id,a.name AS agent_name,
   r.agent_version,r.project_id,r.binding_id,r.binding_revision,r.status,r.error_code,
   r.error_message,r.requested_by,r.created_at,r.started_at,r.finished_at,
   COALESCE((SELECT SUM(u.input_tokens)::bigint FROM usage_entries u WHERE u.agent_run_id=r.id),0)::bigint input_tokens,
   COALESCE((SELECT SUM(u.output_tokens)::bigint FROM usage_entries u WHERE u.agent_run_id=r.id),0)::bigint output_tokens,
   COALESCE((SELECT SUM(u.cost)::float8 FROM usage_entries u WHERE u.agent_run_id=r.id),0) cost,
   COALESCE((SELECT u.currency FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),'CNY') currency,
   COALESCE((SELECT th.title FROM agent_threads th WHERE th.id=r.thread_id),'') title,
   (r.result IS NOT NULL) has_result
 FROM agent_runs r
 LEFT JOIN agents a ON a.id=r.agent_id AND a.tenant_id=r.tenant_id";

#[utoipa::path(get,operation_id="agent_runs_list",path="/agent-runs",params(AgentRunQuery),
  responses((status=200,body=[AgentRunView]),(status=403)))]
async fn runs_list(
    mut a: Auth,
    Query(query): Query<AgentRunQuery>,
) -> Result<Json<Vec<AgentRunView>>> {
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let rows: Vec<AgentRunView> = sqlx::query_as(&format!(
        "{RUN_VIEW_SELECT}
         WHERE ($1::bool OR r.requested_by=$2 OR r.project_id IN
                 (SELECT project_id FROM project_members WHERE membership_id=$2))
           AND ($3::uuid IS NULL OR r.project_id=$3)
           AND ($4::uuid IS NULL OR r.agent_id=$4)
           AND ($5::text IS NULL OR r.scenario=$5)
           AND ($6::text IS NULL OR r.status=$6)
         ORDER BY r.created_at DESC,r.id DESC LIMIT $7"
    ))
    .bind(a.admin)
    .bind(a.member)
    .bind(query.project_id)
    .bind(query.agent_id)
    .bind(query.scenario.as_deref())
    .bind(query.status.as_deref())
    .bind(limit)
    .fetch_all(&mut *a.tx)
    .await?;
    a.tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
pub struct RunAttemptView {
    pub attempt_no: i32,
    pub state: String,
    pub lease_expires_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
pub struct RunModelCallView {
    pub id: Uuid,
    pub step_no: i32,
    pub status: String,
    pub usage: Value,
    pub cost: f64,
    pub currency: String,
    pub error_code: Option<String>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
pub struct RunToolReceiptView {
    pub call_id: String,
    pub step_no: i32,
    pub name: String,
    pub status: String,
    pub error_code: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub struct AgentRunDetail {
    pub run: AgentRunView,
    /// requester / admin 可读对话正文、spec 与输入快照；project 仅元数据与成果。
    pub content_visibility: String,
    pub spec: Option<Value>,
    pub input_versions: Option<Value>,
    pub effective_scope: Option<Value>,
    pub result: Option<Value>,
    pub attempts: Vec<RunAttemptView>,
    pub model_calls: Vec<RunModelCallView>,
    pub tool_receipts: Vec<RunToolReceiptView>,
}

#[derive(sqlx::FromRow)]
struct RunContentRow {
    spec: Value,
    input_versions: Value,
    effective_scope: Value,
    result: Option<Value>,
    requested_by: Option<Uuid>,
}

#[utoipa::path(get,operation_id="agent_run_detail",path="/agent-runs/{run}",
  params(("run"=Uuid, Path)),
  responses((status=200,body=AgentRunDetail),(status=403),(status=404)))]
async fn run_detail(mut a: Auth, Path(run_id): Path<Uuid>) -> Result<Json<AgentRunDetail>> {
    let row: Option<RunContentRow> = sqlx::query_as(
        "SELECT spec,input_versions,effective_scope,result,requested_by FROM agent_runs WHERE id=$1",
    )
    .bind(run_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(RunContentRow {
        spec,
        input_versions,
        effective_scope,
        result,
        requested_by,
    }) = row
    else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "运行不存在"));
    };
    let run: Option<AgentRunView> = sqlx::query_as(&format!("{RUN_VIEW_SELECT} WHERE r.id=$1"))
        .bind(run_id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some(run) = run else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "运行不存在"));
    };
    let requester = requested_by == Some(a.member);
    let project_visible = match run.project_id {
        Some(project) => super::project::load(&mut a.tx, a.member, a.admin, project)
            .await?
            .is_some(),
        None => false,
    };
    if !(a.admin || requester || project_visible) {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "运行不存在"));
    }
    let content_visible = a.admin || requester;
    let attempts: Vec<RunAttemptView> = if content_visible {
        sqlx::query_as(
            "SELECT attempt_no,state,lease_expires_at,started_at,finished_at,error_code,error_message
             FROM agent_attempts WHERE run_id=$1 ORDER BY attempt_no",
        )
        .bind(run_id)
        .fetch_all(&mut *a.tx)
        .await?
    } else {
        Vec::new()
    };
    let model_calls: Vec<RunModelCallView> = if content_visible {
        sqlx::query_as(
            "SELECT id,step_no,status,usage,cost::float8,currency,error_code,created_at,finished_at
             FROM model_calls WHERE run_id=$1 ORDER BY created_at,id",
        )
        .bind(run_id)
        .fetch_all(&mut *a.tx)
        .await?
    } else {
        Vec::new()
    };
    let tool_receipts: Vec<RunToolReceiptView> = if content_visible {
        sqlx::query_as(
            "SELECT call_id,step_no,name,status,error_code,created_at,updated_at
             FROM tool_receipts WHERE run_id=$1 ORDER BY created_at,call_id",
        )
        .bind(run_id)
        .fetch_all(&mut *a.tx)
        .await?
    } else {
        Vec::new()
    };
    a.tx.commit().await?;
    Ok(Json(AgentRunDetail {
        run,
        content_visibility: if content_visible {
            "full".to_owned()
        } else {
            "metadata".to_owned()
        },
        spec: content_visible.then_some(spec),
        input_versions: content_visible.then_some(input_versions),
        effective_scope: Some(effective_scope),
        result,
        attempts,
        model_calls,
        tool_receipts,
    }))
}

#[utoipa::path(post,operation_id="agent_run_cancel",path="/agent-runs/{run}/cancel",
  params(("run"=Uuid, Path)),
  responses((status=200,body=Change),(status=403),(status=404)))]
async fn run_cancel(mut a: Auth, Path(run_id): Path<Uuid>) -> Result<Json<Change>> {
    let row: Option<(Option<Uuid>, Option<Uuid>)> =
        sqlx::query_as("SELECT requested_by,project_id FROM agent_runs WHERE id=$1")
            .bind(run_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((requested_by, project_id)) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "运行不存在"));
    };
    let mut allowed = a.admin || requested_by == Some(a.member);
    if !allowed
        && let Some(project) = project_id
        && let Some(loaded) = super::project::load(&mut a.tx, a.member, a.admin, project).await?
        && loaded.role == "owner"
    {
        allowed = true;
    }
    if !allowed {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号不能取消这次运行",
        ));
    }
    super::agent_runtime::cancel_run(&mut a.tx, run_id).await?;
    a.finish("agent_runs.cancel", run_id.to_string()).await
}

pub(crate) fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(runs_list))
        .routes(routes!(run_detail))
        .routes(routes!(run_cancel))
}
