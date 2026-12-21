use super::project::load;
use super::*;
use axum::extract::Query;
use chrono::{DateTime, NaiveTime, Timelike, Utc};
use serde_json::{Map, Value, json};

pub const TOOLS: [&str; 13] = [
    "list_knowledge_bases",
    "list_knowledge_documents",
    "grop_knowledge",
    "download_knowledge_document",
    "create_knowledge_document",
    "update_knowledge_document",
    "read_record",
    "create_record",
    "update_record",
    "start_flow",
    "read_workspace",
    "write_workspace",
    "manage_workspace",
];

fn default_repository_access() -> String {
    "read".to_owned()
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub struct RepositoryGrant {
    pub repository_id: Uuid,
    #[serde(default = "default_repository_access")]
    pub access: String,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub work_branch: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(crate) struct RuntimeRepositoryGrant {
    pub repository_id: Uuid,
    pub name: String,
    pub clone_url: String,
    pub access: String,
    pub base_ref: String,
    pub base_commit: Option<String>,
    pub work_branch: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
pub struct AgentDef {
    #[serde(default)]
    pub model_id: Option<Uuid>,
    #[serde(default)]
    pub prompt: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub knowledge_base_ids: Vec<Uuid>,
    #[serde(default)]
    pub repositories: Vec<Uuid>,
    /// Per-repository runtime access. Legacy repositories/base/work fields are
    /// still accepted and normalized for existing definitions.
    #[serde(default)]
    pub repository_grants: Vec<RepositoryGrant>,
    #[serde(default)]
    pub repository_paths: Vec<String>,
    #[serde(default)]
    pub repository_search_queries: Vec<String>,
    #[serde(default)]
    pub repository_base_ref: Option<String>,
    #[serde(default)]
    pub repository_work_branch: Option<String>,
    #[serde(default)]
    pub limits: AgentLimits,
    #[serde(default)]
    pub output_schema: Option<Value>,
    /// 发布版本声明的业务能力；旧定义未声明时由工具与仓库访问推导。
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug, Default)]
pub struct AgentLimits {
    #[serde(default)]
    pub max_tokens: Option<i32>,
    #[serde(default)]
    pub max_cost: Option<f64>,
    #[serde(default)]
    pub currency: Option<String>,
    #[serde(default)]
    pub max_concurrent: Option<i32>,
}

/// Actual MCP tools exposed to a workflow run. Repository access deliberately
/// stays outside MCP: the runtime receives a scoped Git credential instead.
pub(super) fn workflow_mcp_tools(def: &AgentDef) -> Vec<String> {
    let mut tools: Vec<String> = def
        .tools
        .iter()
        .filter(|name| super::tool_service::is_mcp_tool(name))
        .cloned()
        .collect();
    tools.dedup();
    tools.push("complete_task".into());
    tools
}

impl AgentDef {
    pub(crate) fn effective_repository_grants(&self) -> Vec<RepositoryGrant> {
        if !self.repository_grants.is_empty() {
            return self.repository_grants.clone();
        }
        let legacy_write = self.tools.iter().any(|tool| tool == "write_repository");
        self.repositories
            .iter()
            .map(|repository_id| RepositoryGrant {
                repository_id: *repository_id,
                access: if legacy_write { "write" } else { "read" }.to_owned(),
                base_ref: self.repository_base_ref.clone(),
                work_branch: self.repository_work_branch.clone(),
            })
            .collect()
    }
}

/// Freeze the current authorization, clone addresses and base commits into a
/// Run. Only public repository metadata is returned; credentials are issued
/// later, when a concrete runtime attempt is claimed.
pub(crate) async fn freeze_repository_grants(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    def: &AgentDef,
    git_root: &std::path::Path,
    git_base: &str,
) -> Result<Vec<RuntimeRepositoryGrant>> {
    let mut frozen = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for grant in def.effective_repository_grants() {
        if !seen.insert(grant.repository_id) {
            return Err(Error::invalid("智能体仓库授权不能重复"));
        }
        if !matches!(grant.access.as_str(), "read" | "write") {
            return Err(Error::invalid("仓库访问级别只能是 read 或 write"));
        }
        let Some(access) =
            super::repository::load_repo(tx, member, admin, grant.repository_id, false).await?
        else {
            return Err(Error::invalid("智能体仓库不存在或当前用户无权访问"));
        };
        access.require_read()?;
        let work_branch = grant
            .work_branch
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        if grant.access == "write" {
            access.require_role("developer")?;
            access.require_writable()?;
            let branch = work_branch
                .as_deref()
                .ok_or_else(|| Error::invalid("可写仓库必须指定工作分支"))?;
            if !crate::git::valid_branch_name(branch) {
                return Err(Error::invalid("智能体工作分支名称不合法"));
            }
        }
        let base_ref = grant
            .base_ref
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&access.row.default_branch)
            .to_owned();
        if work_branch.as_deref() == Some(base_ref.as_str()) {
            return Err(Error::invalid("智能体工作分支不能与基线分支相同"));
        }
        let dir = crate::git::repo_git_dir(git_root, access.row.tenant_id, grant.repository_id);
        let base_commit = match crate::git::resolve_commit(&dir, &base_ref).await {
            Ok(commit) => Some(commit),
            Err(_) if grant.access == "read" => None,
            Err(_) => {
                return Err(Error::detail(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_input",
                    "仓库基线不存在，不能授权写入空仓库",
                    json!({"repository":access.row.path,"base_ref":base_ref}),
                ));
            }
        };
        let row = &access.row;
        frozen.push(RuntimeRepositoryGrant {
            repository_id: grant.repository_id,
            name: format!("{}/{}", row.namespace, row.path),
            clone_url: format!(
                "{}/{}/{}/{}.git",
                git_base.trim_end_matches('/'),
                row.tenant_code,
                row.namespace,
                row.path
            ),
            access: grant.access,
            base_ref,
            base_commit,
            work_branch,
        });
    }
    Ok(frozen)
}

pub(crate) fn repository_toolbox() -> Vec<nexora_agent_protocol::ToolBinding> {
    use nexora_agent_protocol::{ToolBinding, ToolLocation, ToolPolicy};
    [
        "bash",
        "read",
        "write",
        "edit",
        "task_list",
        "task_output",
        "task_stop",
    ]
    .into_iter()
    .map(|name| ToolBinding {
        name: name.into(),
        location: ToolLocation::Container,
        policy: ToolPolicy {
            read_only: matches!(name, "read" | "task_list" | "task_output"),
            requires_approval: false,
            max_calls: None,
        },
        config: None,
    })
    .collect()
}

fn frozen_string(input: &Value, key: &str) -> Result<String> {
    input
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "运行缺少固定的仓库审计元数据",
            )
        })
}

/// Verify the server-side work refs and create draft PRs before a task is
/// allowed to advance. The model cannot select repositories, refs or commits.
pub(crate) async fn finalize_repository_grants(
    tx: &mut Tx,
    git_root: &std::path::Path,
    run_id: Uuid,
) -> Result<Vec<Value>> {
    let run: Option<(Value, Uuid, String, bool)> = sqlx::query_as(
        "SELECT input_versions,created_by,status,cancel_requested FROM agent_runs WHERE id=$1 FOR UPDATE",
    )
    .bind(run_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((input, member, status, cancelled)) = run else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "运行不存在"));
    };
    let grants: Vec<RuntimeRepositoryGrant> = input
        .get("repository_grants")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(|_| Error::invalid("运行中的仓库授权无效"))?
        .unwrap_or_default();
    if grants.is_empty() {
        return Ok(Vec::new());
    }
    if status != "running" || cancelled {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "运行已结束或已取消",
        ));
    }
    let agent_id = Uuid::parse_str(&frozen_string(&input, "agent_id")?)
        .map_err(|_| Error::invalid("运行中的智能体标识无效"))?;
    let task_id = Uuid::parse_str(&frozen_string(&input, "task_id")?)
        .map_err(|_| Error::invalid("运行中的任务标识无效"))?;
    let agent_version = frozen_string(&input, "agent_version")?;
    let agent_name = input
        .get("agent_name")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("智能体");
    let admin = super::knowledge::member_is_admin(tx, member).await?;
    let mut results = Vec::new();
    for grant in grants.into_iter().filter(|grant| grant.access == "write") {
        let Some(access) =
            super::repository::load_repo(tx, member, admin, grant.repository_id, false).await?
        else {
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                "permission_revoked",
                "仓库权限已收回",
            ));
        };
        access.require_role("developer")?;
        access.require_writable()?;
        let work_branch = grant
            .work_branch
            .as_deref()
            .filter(|branch| crate::git::valid_branch_name(branch))
            .ok_or_else(|| Error::invalid("运行缺少合法工作分支"))?;
        let base = grant
            .base_commit
            .as_deref()
            .ok_or_else(|| Error::invalid("可写仓库缺少固定基线"))?;
        let dir = crate::git::repo_git_dir(git_root, access.row.tenant_id, grant.repository_id);
        if crate::git::resolve_commit(&dir, &grant.base_ref)
            .await
            .as_deref()
            != Ok(base)
        {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "仓库基线已变化，停止完成",
            ));
        }
        let Ok(head) = crate::git::resolve_commit(&dir, work_branch).await else {
            continue;
        };
        if head == base {
            continue;
        }
        if crate::git::git_maybe(&dir, &["merge-base", "--is-ancestor", base, &head])
            .await
            .map_err(|_| Error::invalid("无法核验智能体提交历史"))?
            .is_none()
        {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "工作分支不是固定基线的后代",
            ));
        }
        let range = format!("{base}..{head}");
        let commits = crate::git::git_text(&dir, &["rev-list", "--reverse", &range])
            .await
            .map_err(|_| Error::invalid("无法读取智能体提交"))?;
        let expected = [
            format!("Nexora-Agent-Id: {agent_id}"),
            format!("Nexora-Agent-Version: {agent_version}"),
            format!("Nexora-Task-Id: {task_id}"),
            format!("Nexora-Run-Id: {run_id}"),
        ];
        for commit in commits.lines().filter(|commit| !commit.is_empty()) {
            let message = crate::git::git_text(&dir, &["show", "-s", "--format=%B", commit])
                .await
                .map_err(|_| Error::invalid("无法读取智能体提交说明"))?;
            if expected
                .iter()
                .any(|line| !message.lines().any(|actual| actual.trim() == line))
            {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "conflict",
                    "工作分支包含不属于本 Run 的提交",
                ));
            }
        }
        let title = format!("{agent_name}：智能体代码变更");
        let body =
            format!("由智能体完成任务 {task_id} 产生；运行 {run_id}，智能体版本 {agent_version}。");
        let (pull_request_id, number) = super::pull::create_agent_draft(
            tx,
            git_root,
            access.row.tenant_id,
            grant.repository_id,
            member,
            work_branch,
            &grant.base_ref,
            base,
            &head,
            &title,
            &body,
            agent_id,
            run_id,
            task_id,
        )
        .await?;
        results.push(json!({
            "repository_id": grant.repository_id,
            "repository": grant.name,
            "branch": work_branch,
            "commit_oid": head,
            "pull_request_id": pull_request_id,
            "number": number,
        }));
    }
    Ok(results)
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
        .routes(routes!(providers, provider_create))
        .routes(routes!(provider_update, provider_delete))
        .routes(routes!(provider_test))
        .routes(routes!(models, model_create))
        .routes(routes!(model_update, model_delete))
        .routes(routes!(model_price_create))
        .routes(routes!(model_price_batch))
        .routes(routes!(model_price_delete))
        .routes(routes!(agents, agent_create))
        .routes(routes!(agent_detail, agent_update))
        .routes(routes!(agent_ownership_impact))
        .routes(routes!(ownership_requests))
        .routes(routes!(confirm_ownership))
        .routes(routes!(reject_ownership))
        .routes(routes!(agent_copy))
        .routes(routes!(agent_test))
        .routes(routes!(agent_runs))
        .routes(routes!(project_agent_run))
}

#[derive(Serialize, ToSchema, FromRow)]
struct Provider {
    id: Uuid,
    name: String,
    kind: String,
    base_url: String,
    api_key: String,
    active: bool,
    model_count: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/providers",responses((status=200,body=[Provider]),(status=403)))]
async fn providers(mut a: Auth) -> Result<Json<Vec<Provider>>> {
    a = a.require("models").await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT p.id,p.name,p.kind,p.base_url,p.api_key,p.active,
               (SELECT count(*) FROM models m WHERE m.provider_id=p.id) model_count,
               p.created_at,p.updated_at
             FROM providers p ORDER BY p.name",
        )
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct ProviderInput {
    name: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

fn provider_kind(kind: &str) -> Result<&str> {
    if ["mock", "openai", "azure", "custom"].contains(&kind) {
        Ok(kind)
    } else {
        Err(Error::invalid(
            "供应商类型只能是模拟、OpenAI、Azure 或自定义",
        ))
    }
}

fn price_time(value: Option<&str>, message: &'static str) -> Result<Option<NaiveTime>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    NaiveTime::parse_from_str(value, "%H:%M")
        .or_else(|_| NaiveTime::parse_from_str(value, "%H:%M:%S"))
        .map(Some)
        .map_err(|_| Error::invalid(message))
}

fn price_amount(
    input_price: f64,
    cache_hit_input_price: Option<f64>,
    output_price: f64,
) -> Result<(f64, f64, f64)> {
    let cache_hit_input_price = cache_hit_input_price.unwrap_or(input_price);
    if !input_price.is_finite()
        || !cache_hit_input_price.is_finite()
        || !output_price.is_finite()
        || input_price < 0.0
        || cache_hit_input_price < 0.0
        || output_price < 0.0
    {
        return Err(Error::invalid("价格必须是非负有限数值"));
    }
    Ok((cache_hit_input_price, input_price, output_price))
}

fn price_weekdays(weekdays: Option<Vec<u8>>) -> Result<i16> {
    let Some(weekdays) = weekdays else {
        return Ok(127);
    };
    if weekdays.is_empty() {
        return Err(Error::invalid("至少选择一个适用星期"));
    }
    let mut mask = 0i16;
    for day in weekdays {
        if !(1..=7).contains(&day) {
            return Err(Error::invalid("适用星期应为 1 到 7（周一至周日）"));
        }
        mask |= 1 << (day - 1);
    }
    Ok(mask)
}

fn price_day_types(day_types: Option<Vec<u8>>) -> Result<i16> {
    let Some(day_types) = day_types else {
        return Ok(15);
    };
    if day_types.is_empty() {
        return Err(Error::invalid("至少选择一个日期类型"));
    }
    let mut mask = 0i16;
    for day_type in day_types {
        if !(1..=4).contains(&day_type) {
            return Err(Error::invalid(
                "日期类型应为 1 到 4（普通工作日、周末、法定节假日、调休上班日）",
            ));
        }
        mask |= 1 << (day_type - 1);
    }
    Ok(mask)
}

fn price_currency(currency: Option<String>) -> Result<String> {
    let currency = currency
        .unwrap_or_else(|| "CNY".into())
        .trim()
        .to_uppercase();
    if currency.is_empty() || currency.len() > 8 {
        return Err(Error::invalid("币种应为 1 到 8 个字符"));
    }
    Ok(currency)
}

fn price_slots_overlap(first: (NaiveTime, NaiveTime), second: (NaiveTime, NaiveTime)) -> bool {
    fn segments((start, end): (NaiveTime, NaiveTime)) -> Vec<(u32, u32)> {
        let start = start.hour() * 60 + start.minute();
        let end = end.hour() * 60 + end.minute();
        if start < end {
            vec![(start, end)]
        } else {
            vec![(start, 1440), (0, end)]
        }
    }
    let first = segments(first);
    let second = segments(second);
    first
        .iter()
        .any(|(a0, a1)| second.iter().any(|(b0, b1)| a0 < b1 && b0 < a1))
}

struct PriceRowInput {
    cache_hit_input_price: f64,
    input_price: f64,
    output_price: f64,
    currency: String,
    effective_from: Option<DateTime<Utc>>,
    start_time: Option<NaiveTime>,
    end_time: Option<NaiveTime>,
    weekdays: i16,
    day_types: i16,
}

async fn insert_price(tx: &mut Tx, model_id: Uuid, price: PriceRowInput) -> Result<Uuid> {
    Ok(sqlx::query_scalar(
        "INSERT INTO model_prices(tenant_id,model_id,unit,input_price,cache_hit_input_price,
           output_price,currency,effective_from,start_time,end_time,weekdays,day_types)
         VALUES(current_tenant(),$1,$2,$3::numeric,$4::numeric,$5::numeric,$6,
           COALESCE($7,now()),$8::time,$9::time,$10,$11) RETURNING id",
    )
    .bind(model_id)
    .bind(super::model::PRICE_UNIT)
    .bind(format!("{:.6}", price.input_price))
    .bind(format!("{:.6}", price.cache_hit_input_price))
    .bind(format!("{:.6}", price.output_price))
    .bind(&price.currency)
    .bind(price.effective_from)
    .bind(
        price
            .start_time
            .map(|time| time.format("%H:%M:%S").to_string()),
    )
    .bind(
        price
            .end_time
            .map(|time| time.format("%H:%M:%S").to_string()),
    )
    .bind(price.weekdays)
    .bind(price.day_types)
    .fetch_one(&mut **tx)
    .await?)
}

#[utoipa::path(post,path="/providers",request_body=ProviderInput,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn provider_create(mut a: Auth, Json(input): Json<ProviderInput>) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let name = label(&input.name, "供应商名称应为 1 到 80 个字符")?;
    let kind = provider_kind(input.kind.as_deref().unwrap_or("mock"))?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO providers(tenant_id,name,kind,base_url,api_key)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(name)
    .bind(kind)
    .bind(input.base_url.as_deref().unwrap_or("").trim())
    .bind(input.api_key.as_deref().unwrap_or("").trim())
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("providers.create", id).await
}

async fn has_active_model_runs(tx: &mut Tx, model_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(
           SELECT 1 FROM agent_runs
           WHERE status IN ('queued','starting','running')
             AND spec->'model'->>'model_id'=$1
         )",
    )
    .bind(model_id.to_string())
    .fetch_one(&mut **tx)
    .await?)
}

#[utoipa::path(delete,path="/providers/{id}",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn provider_delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM providers WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "供应商不存在",
        ));
    }
    let has_active_runs: bool = sqlx::query_scalar(
        "SELECT EXISTS(
           SELECT 1 FROM agent_runs r
           JOIN models m ON m.id::text=r.spec->'model'->>'model_id'
           WHERE m.provider_id=$1 AND r.status IN ('queued','starting','running')
         )",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    if has_active_runs {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "active_runs",
            "该供应商下的模型仍有运行中的任务，请等待完成或取消后再删除供应商",
        ));
    }
    sqlx::query("DELETE FROM providers WHERE id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    a.finish("providers.delete", id).await
}

#[derive(Deserialize, ToSchema)]
struct ProviderPatch {
    name: Option<String>,
    kind: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    active: Option<bool>,
}

#[utoipa::path(patch,path="/providers/{id}",request_body=ProviderPatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn provider_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<ProviderPatch>,
) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let row: Option<(String, String, String, String, bool)> =
        sqlx::query_as("SELECT name,kind,base_url,api_key,active FROM providers WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((name, kind, base_url, api_key, active)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "供应商不存在",
        ));
    };
    let name = match input.name {
        Some(value) => label(&value, "供应商名称应为 1 到 80 个字符")?.to_owned(),
        None => name,
    };
    let kind = match input.kind {
        Some(value) => provider_kind(&value)?.to_owned(),
        None => kind,
    };
    sqlx::query(
        "UPDATE providers SET name=$1,kind=$2,base_url=$3,api_key=$4,active=$5,updated_at=now() WHERE id=$6",
    )
    .bind(&name)
    .bind(&kind)
    .bind(input.base_url.map(|v| v.trim().to_owned()).unwrap_or(base_url))
    .bind(
        input
            .api_key
            .map(|v| v.trim().to_owned())
            .unwrap_or(api_key),
    )
    .bind(input.active.unwrap_or(active))
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("providers.update", id).await
}

#[derive(Serialize, ToSchema)]
struct TestResult {
    request_id: Uuid,
    ok: bool,
    message: String,
}

#[utoipa::path(post,path="/providers/{id}/test",responses((status=200,body=TestResult),(status=403),(status=404)))]
async fn provider_test(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<TestResult>> {
    a = a.require("models").await?;
    let row: Option<(String, String, String, bool)> =
        sqlx::query_as("SELECT kind,base_url,api_key,active FROM providers WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((kind, base_url, api_key, active)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "供应商不存在",
        ));
    };
    let (request_id, member, tenant, pool) = a.commit_external().await?;
    let (ok, message) = if !active {
        (false, "供应商已停用".to_owned())
    } else {
        match super::model::test_provider(&kind, &base_url, &api_key).await {
            Ok(message) => (true, message),
            Err(message) => (false, message),
        }
    };
    super::audit_result(
        &pool,
        tenant,
        member,
        "providers.test",
        &id.to_string(),
        if ok { "success" } else { "denied" },
        request_id,
    )
    .await?;
    Ok(Json(TestResult {
        request_id,
        ok,
        message,
    }))
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
struct ModelPriceRow {
    id: Uuid,
    unit: String,
    input_price: f64,
    cache_hit_input_price: f64,
    output_price: f64,
    currency: String,
    start_time: Option<String>,
    end_time: Option<String>,
    weekdays: i16,
    day_types: i16,
    effective_from: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct ModelSummary {
    id: Uuid,
    provider_id: Uuid,
    provider_name: String,
    name: String,
    identifier: String,
    capabilities: Value,
    active: bool,
    prices: Vec<ModelPriceRow>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

type ModelRowTuple = (
    Uuid,
    Uuid,
    String,
    String,
    String,
    Value,
    bool,
    DateTime<Utc>,
    DateTime<Utc>,
);

async fn prices_for(tx: &mut Tx, model_id: Uuid) -> Result<Vec<ModelPriceRow>> {
    Ok(sqlx::query_as(
        "SELECT id,unit,input_price::float8 input_price,
           cache_hit_input_price::float8 cache_hit_input_price,
           output_price::float8 output_price,currency,
           to_char(start_time,'HH24:MI') start_time,
           to_char(end_time,'HH24:MI') end_time,weekdays,day_types,effective_from
         FROM model_prices WHERE model_id=$1 ORDER BY effective_from DESC,created_at DESC",
    )
    .bind(model_id)
    .fetch_all(&mut **tx)
    .await?)
}

#[utoipa::path(get,path="/models",responses((status=200,body=[ModelSummary]),(status=403)))]
async fn models(mut a: Auth) -> Result<Json<Vec<ModelSummary>>> {
    a = a.require("models").await?;
    let rows: Vec<ModelRowTuple> = sqlx::query_as(
        "SELECT m.id,m.provider_id,p.name provider_name,m.name,m.identifier,m.capabilities,
               m.active,m.created_at,m.updated_at
             FROM models m JOIN providers p ON p.id=m.provider_id ORDER BY p.name,m.name",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    let mut list = Vec::new();
    for (
        id,
        provider_id,
        provider_name,
        name,
        identifier,
        capabilities,
        active,
        created_at,
        updated_at,
    ) in rows
    {
        let prices = prices_for(&mut a.tx, id).await?;
        list.push(ModelSummary {
            id,
            provider_id,
            provider_name: provider_name.clone(),
            name,
            identifier,
            capabilities,
            active,
            prices,
            created_at,
            updated_at,
        });
    }
    Ok(Json(list))
}

#[derive(Deserialize, ToSchema)]
struct ModelInput {
    provider_id: Uuid,
    name: String,
    identifier: String,
    #[serde(default)]
    capabilities: Vec<String>,
}

#[utoipa::path(post,path="/models",request_body=ModelInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn model_create(mut a: Auth, Json(input): Json<ModelInput>) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let name = label(&input.name, "模型名称应为 1 到 80 个字符")?;
    let identifier = label(&input.identifier, "模型标识应为 1 到 80 个字符")?;
    let provider: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM providers WHERE id=$1)")
        .bind(input.provider_id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !provider {
        return Err(Error::invalid("供应商不存在"));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO models(tenant_id,provider_id,name,identifier,capabilities)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(input.provider_id)
    .bind(name)
    .bind(identifier)
    .bind(
        serde_json::to_value(
            input
                .capabilities
                .iter()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>(),
        )
        .unwrap(),
    )
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("models.create", id).await
}

#[derive(Deserialize, ToSchema)]
struct ModelPatch {
    name: Option<String>,
    identifier: Option<String>,
    capabilities: Option<Vec<String>>,
    active: Option<bool>,
}

#[utoipa::path(patch,path="/models/{id}",request_body=ModelPatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn model_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<ModelPatch>,
) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let row: Option<(String, String, Value, bool)> =
        sqlx::query_as("SELECT name,identifier,capabilities,active FROM models WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((name, identifier, capabilities, active)) = row else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模型不存在"));
    };
    let name = match input.name {
        Some(value) => label(&value, "模型名称应为 1 到 80 个字符")?.to_owned(),
        None => name,
    };
    let identifier = match input.identifier {
        Some(value) => label(&value, "模型标识应为 1 到 80 个字符")?.to_owned(),
        None => identifier,
    };
    let capabilities = match input.capabilities {
        Some(list) => serde_json::to_value(
            list.into_iter()
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .collect::<Vec<_>>(),
        )
        .unwrap(),
        None => capabilities,
    };
    sqlx::query(
        "UPDATE models SET name=$1,identifier=$2,capabilities=$3,active=$4,updated_at=now() WHERE id=$5",
    )
    .bind(&name)
    .bind(&identifier)
    .bind(capabilities)
    .bind(input.active.unwrap_or(active))
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("models.update", id).await
}

#[utoipa::path(delete,path="/models/{id}",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn model_delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM models WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模型不存在"));
    }
    if has_active_model_runs(&mut a.tx, id).await? {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "active_runs",
            "该模型仍有运行中的任务，请等待完成或取消后再删除模型",
        ));
    }
    sqlx::query("DELETE FROM models WHERE id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    a.finish("models.delete", id).await
}

#[derive(Deserialize, ToSchema)]
struct PriceInput {
    /// 每百万 tokens 的输入单价（缓存未命中）。
    input_price: f64,
    /// 每百万 tokens 的输入单价（缓存命中）；留空时与缓存未命中价格相同。
    #[serde(default)]
    cache_hit_input_price: Option<f64>,
    /// 每百万 tokens 的输出单价。
    output_price: f64,
    /// 每日开始时间（HH:MM，北京时间）；与结束时间同时填写，留空表示全天。
    #[serde(default)]
    start_time: Option<String>,
    /// 每日结束时间（HH:MM，北京时间）；支持跨零点。
    #[serde(default)]
    end_time: Option<String>,
    /// 适用星期，1 到 7 分别代表周一至周日；留空表示每天。
    #[serde(default)]
    weekdays: Option<Vec<u8>>,
    /// 适用日期类型，1=普通工作日、2=周末、3=法定节假日、4=调休上班日；留空表示全部。
    #[serde(default)]
    day_types: Option<Vec<u8>>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    effective_from: Option<DateTime<Utc>>,
}

#[utoipa::path(post,path="/models/{id}/prices",request_body=PriceInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn model_price_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<PriceInput>,
) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM models WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模型不存在"));
    }
    let (cache_hit_input_price, input_price, output_price) = price_amount(
        input.input_price,
        input.cache_hit_input_price,
        input.output_price,
    )?;
    let start_time = price_time(input.start_time.as_deref(), "开始时间格式应为 HH:MM")?;
    let end_time = price_time(input.end_time.as_deref(), "结束时间格式应为 HH:MM")?;
    if start_time.is_some() != end_time.is_some() {
        return Err(Error::invalid("分时价格需同时填写开始时间和结束时间"));
    }
    if start_time.is_some() && start_time == end_time {
        return Err(Error::invalid("开始时间和结束时间不能相同"));
    }
    let currency = price_currency(input.currency)?;
    let weekdays = price_weekdays(input.weekdays)?;
    let day_types = price_day_types(input.day_types)?;
    let price_id = insert_price(
        &mut a.tx,
        id,
        PriceRowInput {
            cache_hit_input_price,
            input_price,
            output_price,
            currency,
            effective_from: input.effective_from,
            start_time,
            end_time,
            weekdays,
            day_types,
        },
    )
    .await?;
    a.finish("models.price", price_id).await
}

#[derive(Deserialize, ToSchema)]
struct PriceAmountInput {
    input_price: f64,
    #[serde(default)]
    cache_hit_input_price: Option<f64>,
    output_price: f64,
}

#[derive(Deserialize, ToSchema)]
struct PriceSlotInput {
    /// 每日开始时间（HH:MM，北京时间）。
    start_time: String,
    /// 每日结束时间（HH:MM，北京时间）；支持跨零点。
    end_time: String,
    input_price: f64,
    #[serde(default)]
    cache_hit_input_price: Option<f64>,
    output_price: f64,
    /// 适用星期，1 到 7 分别代表周一至周日；留空表示每天。
    #[serde(default)]
    weekdays: Option<Vec<u8>>,
    /// 适用日期类型，1=普通工作日、2=周末、3=法定节假日、4=调休上班日；留空表示全部。
    #[serde(default)]
    day_types: Option<Vec<u8>>,
}

#[derive(Deserialize, ToSchema)]
struct PriceBatchInput {
    /// 全天基础价格；与分时时段至少填写一项。
    #[serde(default)]
    base: Option<PriceAmountInput>,
    /// 可同时配置多个不重叠的每日分时时段，时段价格优先于全天价格。
    #[serde(default)]
    time_slots: Vec<PriceSlotInput>,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    effective_from: Option<DateTime<Utc>>,
}

#[utoipa::path(post,path="/models/{id}/prices/batch",request_body=PriceBatchInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn model_price_batch(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<PriceBatchInput>,
) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM models WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "模型不存在"));
    }
    let currency = price_currency(input.currency)?;
    let mut rows = Vec::new();
    if let Some(base) = input.base {
        let (cache_hit_input_price, input_price, output_price) = price_amount(
            base.input_price,
            base.cache_hit_input_price,
            base.output_price,
        )?;
        rows.push(PriceRowInput {
            cache_hit_input_price,
            input_price,
            output_price,
            currency: currency.clone(),
            effective_from: input.effective_from,
            start_time: None,
            end_time: None,
            weekdays: 127,
            day_types: 15,
        });
    }
    let mut windows = Vec::new();
    for slot in input.time_slots {
        let start_time = price_time(Some(&slot.start_time), "开始时间格式应为 HH:MM")?
            .ok_or_else(|| Error::invalid("分时价格需填写开始时间"))?;
        let end_time = price_time(Some(&slot.end_time), "结束时间格式应为 HH:MM")?
            .ok_or_else(|| Error::invalid("分时价格需填写结束时间"))?;
        if start_time == end_time {
            return Err(Error::invalid("开始时间和结束时间不能相同"));
        }
        let window = (start_time, end_time);
        if windows
            .iter()
            .any(|existing| price_slots_overlap(*existing, window))
        {
            return Err(Error::invalid("分时时段不能重叠"));
        }
        let (cache_hit_input_price, input_price, output_price) = price_amount(
            slot.input_price,
            slot.cache_hit_input_price,
            slot.output_price,
        )?;
        let weekdays = price_weekdays(slot.weekdays)?;
        let day_types = price_day_types(slot.day_types)?;
        windows.push(window);
        rows.push(PriceRowInput {
            cache_hit_input_price,
            input_price,
            output_price,
            currency: currency.clone(),
            effective_from: input.effective_from,
            start_time: Some(start_time),
            end_time: Some(end_time),
            weekdays,
            day_types,
        });
    }
    if rows.is_empty() {
        return Err(Error::invalid("至少填写全天价格或一个分时时段"));
    }
    for price in rows {
        insert_price(&mut a.tx, id, price).await?;
    }
    a.finish("models.price", id).await
}

#[utoipa::path(delete,path="/models/{id}/prices/{price_id}",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn model_price_delete(
    mut a: Auth,
    Path((id, price_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM model_prices WHERE id=$1 AND model_id=$2)")
            .bind(price_id)
            .bind(id)
            .fetch_one(&mut *a.tx)
            .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "价格版本不存在",
        ));
    }
    if has_active_model_runs(&mut a.tx, id).await? {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "active_runs",
            "该模型仍有运行中的任务，请等待完成或取消后再删除价格版本",
        ));
    }
    sqlx::query("DELETE FROM model_prices WHERE id=$1 AND model_id=$2")
        .bind(price_id)
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    a.finish("models.price.delete", price_id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct AgentSummary {
    id: Uuid,
    name: String,
    description: String,
    version: i32,
    active: bool,
    origin: String,
    model_id: Option<Uuid>,
    model_name: Option<String>,
    owner_membership_id: Option<Uuid>,
    owner_name: Option<String>,
    run_count: i64,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/agents",responses((status=200,body=[AgentSummary]),(status=403)))]
async fn agents(mut a: Auth) -> Result<Json<Vec<AgentSummary>>> {
    super::agent_presets::ensure_presets(&mut a.tx).await?;
    // 智能体库向所有租户成员发现可见智能体；维护者权限决定能否编辑。
    // 带 definitions 权限的旧管理页仍可看到全部（含私有草稿）。
    let can_see_all = a.admin
        || a.permissions
            .iter()
            .any(|permission| permission == "definitions");
    let rows: Vec<AgentSummary> = sqlx::query_as(
        "SELECT a.id,a.name,a.description,a.version,a.active,a.origin,a.owner_membership_id,
           (SELECT m.name FROM memberships m WHERE m.id=a.owner_membership_id) owner_name,
           nullif(a.draft->>'model_id','')::uuid model_id,
           (SELECT m.name FROM models m WHERE m.id=nullif(a.draft->>'model_id','')::uuid) model_name,
           (SELECT count(*) FROM agent_runs r WHERE r.agent_id=a.id) run_count,
           a.updated_at
         FROM agents a
         WHERE $1 OR a.visibility IN ('tenant','public') OR a.maintainer_id=$2
         ORDER BY a.name",
    )
    .bind(can_see_all)
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    // 首次安装预置助手的写入必须提交，不能随只读事务回滚。
    a.tx.commit().await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct AgentInput {
    name: String,
    #[serde(default)]
    description: String,
    /// Optional member this agent is attached to. New agents default to
    /// independent; attaching to another member still needs that member's
    /// confirmation after creation.
    #[serde(default)]
    owner_membership_id: Option<Uuid>,
}

#[utoipa::path(post,path="/agents",request_body=AgentInput,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn agent_create(mut a: Auth, Json(input): Json<AgentInput>) -> Result<Json<Change>> {
    a = a.require("definitions").await?;
    let name = label(&input.name, "智能体名称应为 1 到 80 个字符")?;
    let draft = AgentDef::default();
    let mut owner_after_create = None;
    if let Some(owner_id) = input.owner_membership_id {
        let active: Option<bool> = sqlx::query_scalar("SELECT active FROM memberships WHERE id=$1")
            .bind(owner_id)
            .fetch_optional(&mut *a.tx)
            .await?;
        if active != Some(true) {
            return Err(Error::invalid("所选归属用户不存在或已停用"));
        }
        if owner_id == a.member {
            owner_after_create = Some(owner_id);
        }
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO agents(tenant_id,name,description,draft,owner_membership_id)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(name)
    .bind(input.description.trim())
    .bind(serde_json::to_value(&draft).unwrap())
    .bind(owner_after_create)
    .fetch_one(&mut *a.tx)
    .await?;
    let spec = serde_json::to_value(&draft).unwrap();
    let hash = super::agent_access::spec_hash(&spec);
    let member = a.member;
    sqlx::query(
        "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot,spec,content_hash,
           status,published_by,published_at)
         VALUES(current_tenant(),$1,1,$2,$2,$3,'published',$4,now())",
    )
    .bind(id)
    .bind(&spec)
    .bind(hash)
    .bind(member)
    .execute(&mut *a.tx)
    .await?;
    if let Some(owner_id) = input.owner_membership_id
        && owner_id != a.member
    {
        create_ownership_request(&mut a.tx, id, None, owner_id, a.member).await?;
    }
    a.finish("agents.create", id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct AgentVersionMeta {
    version: i32,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct AgentDetail {
    id: Uuid,
    name: String,
    description: String,
    draft: Value,
    version: i32,
    active: bool,
    owner_membership_id: Option<Uuid>,
    owner_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    versions: Vec<AgentVersionMeta>,
}

type AgentDetailRow = (
    String,
    String,
    Value,
    i32,
    bool,
    Option<Uuid>,
    Option<String>,
    DateTime<Utc>,
    DateTime<Utc>,
);

#[utoipa::path(get,path="/agents/{id}",responses((status=200,body=AgentDetail),(status=403),(status=404)))]
async fn agent_detail(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<AgentDetail>> {
    a = a.require("definitions").await?;
    let row: Option<AgentDetailRow> = sqlx::query_as(
        "SELECT a.name,a.description,a.draft,a.version,a.active,a.owner_membership_id,
               (SELECT m.name FROM memberships m WHERE m.id=a.owner_membership_id) owner_name,
               a.created_at,a.updated_at FROM agents a WHERE a.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((
        name,
        description,
        draft,
        version,
        active,
        owner_membership_id,
        owner_name,
        created_at,
        updated_at,
    )) = row
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    };
    let versions: Vec<AgentVersionMeta> = sqlx::query_as(
        "SELECT version,created_at FROM agent_versions WHERE agent_id=$1 ORDER BY version DESC",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(AgentDetail {
        id,
        name,
        description,
        draft,
        version,
        active,
        owner_membership_id,
        owner_name,
        created_at,
        updated_at,
        versions,
    }))
}

pub(super) async fn validate_agent_def(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    def: &AgentDef,
) -> Result<()> {
    if let Some(model_id) = def.model_id {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM models WHERE id=$1)")
            .bind(model_id)
            .fetch_one(&mut **tx)
            .await?;
        if !exists {
            return Err(Error::invalid("所选模型不存在"));
        }
    }
    for tool in &def.tools {
        if !TOOLS.contains(&tool.as_str()) {
            return Err(Error::invalid("智能体包含未知工具"));
        }
    }
    for base in &def.knowledge_base_ids {
        if !super::knowledge::can_access_base(tx, member, admin, *base, false).await? {
            return Err(Error::invalid("所选知识库不存在或无权访问"));
        }
    }
    let repository_grants = def.effective_repository_grants();
    if repository_grants.len() > 20 {
        return Err(Error::invalid("允许访问的仓库最多 20 个"));
    }
    let mut seen_repositories = std::collections::HashSet::new();
    for grant in &repository_grants {
        if !seen_repositories.insert(grant.repository_id) {
            return Err(Error::invalid("允许访问的仓库不能重复"));
        }
        if !matches!(grant.access.as_str(), "read" | "write") {
            return Err(Error::invalid("仓库访问级别只能是 read 或 write"));
        }
        let Some(access) =
            super::repository::load_repo(tx, member, admin, grant.repository_id, false).await?
        else {
            return Err(Error::invalid("所选仓库不存在或无权访问"));
        };
        access.require_read()?;
        if grant.access == "write" {
            access.require_role("developer")?;
            access.require_writable()?;
            let branch = grant
                .work_branch
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| Error::invalid("可写仓库必须指定工作分支"))?;
            if !crate::git::valid_branch_name(branch) {
                return Err(Error::invalid("智能体工作分支名称不合法"));
            }
            if grant.base_ref.as_deref().map(str::trim) == Some(branch) {
                return Err(Error::invalid("工作分支不能与基线分支相同"));
            }
        }
        if let Some(reference) = grant.base_ref.as_deref() {
            let reference = reference.trim();
            if reference.chars().count() > 200 || reference.chars().any(char::is_control) {
                return Err(Error::invalid("仓库基线引用不合法"));
            }
        }
    }
    if def.repository_paths.len() > 20 {
        return Err(Error::invalid("指定读取的文件路径最多 20 个"));
    }
    for path in &def.repository_paths {
        let path = path.trim();
        if !path.is_empty() {
            super::repository::valid_file_path(path)?;
        }
    }
    if def.repository_search_queries.len() > 5 {
        return Err(Error::invalid("指定搜索内容最多 5 条"));
    }
    for query in &def.repository_search_queries {
        let query = query.trim();
        if query.is_empty() || query.chars().count() > 200 || query.chars().any(char::is_control) {
            return Err(Error::invalid("搜索内容应为 1 到 200 个字符"));
        }
    }
    if let Some(reference) = def.repository_base_ref.as_deref() {
        let reference = reference.trim();
        if reference.chars().count() > 200 || reference.chars().any(char::is_control) {
            return Err(Error::invalid("仓库基线引用不合法"));
        }
    }
    if let Some(branch) = def.repository_work_branch.as_deref() {
        let branch = branch.trim();
        if !branch.is_empty() && !crate::git::valid_branch_name(branch) {
            return Err(Error::invalid("智能体工作分支名称不合法"));
        }
    }
    if def.limits.max_tokens.is_some_and(|v| v <= 0) {
        return Err(Error::invalid("运行总 Token 预算必须大于 0"));
    }
    if def
        .limits
        .max_cost
        .is_some_and(|v| !v.is_finite() || v < 0.0)
    {
        return Err(Error::invalid("预算必须是非负有限数值"));
    }
    if def
        .limits
        .max_concurrent
        .is_some_and(|v| !(1..=50).contains(&v))
    {
        return Err(Error::invalid("最大并发应为 1 到 50"));
    }
    Ok(())
}

#[derive(Serialize, ToSchema, Clone, FromRow)]
struct OwnershipProject {
    id: Uuid,
    name: String,
}

#[derive(Serialize, ToSchema, Clone, FromRow)]
struct OwnershipRunningTask {
    id: Uuid,
    project_id: Uuid,
    node_name: String,
    status: String,
}

#[derive(Serialize, ToSchema, Clone)]
struct OwnershipImpact {
    agent_id: Uuid,
    current_owner_membership_id: Option<Uuid>,
    target_owner_membership_id: Option<Uuid>,
    target_owner_name: Option<String>,
    affected_projects: Vec<OwnershipProject>,
    running_tasks: Vec<OwnershipRunningTask>,
}

async fn ownership_impact_data(
    tx: &mut Tx,
    agent_id: Uuid,
    target_owner: Option<Uuid>,
) -> Result<OwnershipImpact> {
    let current: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT owner_membership_id FROM agents WHERE id=$1")
            .bind(agent_id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some(current_owner_membership_id) = current else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    };
    let target_owner_name = if let Some(target) = target_owner {
        let name: Option<String> =
            sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1 AND active")
                .bind(target)
                .fetch_optional(&mut **tx)
                .await?;
        if name.is_none() {
            return Err(Error::invalid("目标归属用户不存在或已停用"));
        }
        name
    } else {
        None
    };
    let running_tasks: Vec<OwnershipRunningTask> = sqlx::query_as(
        "SELECT t.id,t.project_id,t.node_name,t.status
         FROM tasks t JOIN flow_instances i ON i.id=t.instance_id
         WHERE i.status='running' AND t.status IN ('pending','claimed','failed')
           AND EXISTS (
             SELECT 1 FROM jsonb_array_elements(COALESCE(i.definition->'nodes','[]'::jsonb)) n
             WHERE n->>'key'=t.node_key AND n->'executor'->>'agent'=$1::text
           )
         ORDER BY t.created_at,t.id",
    )
    .bind(agent_id)
    .fetch_all(&mut **tx)
    .await?;
    let affected_projects: Vec<OwnershipProject> = sqlx::query_as(
        "SELECT p.id,p.name FROM projects p
         WHERE EXISTS(SELECT 1 FROM project_agents pa WHERE pa.project_id=p.id AND pa.agent_id=$1)
            OR EXISTS(SELECT 1 FROM workspace_roots r WHERE r.project_id=p.id AND r.owner_agent_id=$1)
            OR p.id IN (SELECT t.project_id FROM tasks t
                        WHERE EXISTS (
                          SELECT 1 FROM flow_instances i, jsonb_array_elements(COALESCE(i.definition->'nodes','[]'::jsonb)) n
                          WHERE i.id=t.instance_id AND i.status='running' AND n->>'key'=t.node_key
                            AND n->'executor'->>'agent'=$1::text
                        ))
         ORDER BY p.name,p.id",
    )
    .bind(agent_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(OwnershipImpact {
        agent_id,
        current_owner_membership_id,
        target_owner_membership_id: target_owner,
        target_owner_name,
        affected_projects,
        running_tasks,
    })
}

async fn create_ownership_request(
    tx: &mut Tx,
    agent_id: Uuid,
    from_membership_id: Option<Uuid>,
    to_membership_id: Uuid,
    requested_by: Uuid,
) -> Result<Uuid> {
    let impact = ownership_impact_data(tx, agent_id, Some(to_membership_id)).await?;
    sqlx::query(
        "UPDATE agent_ownership_requests SET status='cancelled',resolved_at=now()
         WHERE agent_id=$1 AND status='pending'",
    )
    .bind(agent_id)
    .execute(&mut **tx)
    .await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO agent_ownership_requests(tenant_id,agent_id,from_membership_id,
           to_membership_id,requested_by,affected_projects,running_tasks)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(agent_id)
    .bind(from_membership_id)
    .bind(to_membership_id)
    .bind(requested_by)
    .bind(serde_json::to_value(&impact.affected_projects).unwrap_or(Value::Null))
    .bind(serde_json::to_value(&impact.running_tasks).unwrap_or(Value::Null))
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

async fn apply_agent_ownership(tx: &mut Tx, agent_id: Uuid, owner: Option<Uuid>) -> Result<()> {
    let old: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT owner_membership_id FROM agents WHERE id=$1 FOR UPDATE")
            .bind(agent_id)
            .fetch_optional(&mut **tx)
            .await?;
    let Some(old_owner) = old else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    };
    if let Some(target) = owner {
        let active: Option<bool> = sqlx::query_scalar("SELECT active FROM memberships WHERE id=$1")
            .bind(target)
            .fetch_optional(&mut **tx)
            .await?;
        if active != Some(true) {
            return Err(Error::invalid("目标归属用户不存在或已停用"));
        }
    }
    sqlx::query("UPDATE agents SET owner_membership_id=$1,updated_at=now() WHERE id=$2")
        .bind(owner)
        .bind(agent_id)
        .execute(&mut **tx)
        .await?;
    super::workspace::ownership_changed(tx, agent_id, old_owner, owner).await?;
    Ok(())
}

fn deserialize_owner_patch<'de, D>(
    deserializer: D,
) -> std::result::Result<Option<Option<Uuid>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    // With a plain nested Option, serde collapses `null` into the same value
    // as an omitted field. A present `null` means "make independent"; an
    // omitted field leaves the current owner untouched.
    Option::<Uuid>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, ToSchema)]
struct AgentPatch {
    name: Option<String>,
    description: Option<String>,
    definition: Option<AgentDef>,
    active: Option<bool>,
    /// `null` makes the agent independent; omitted keeps the current owner.
    #[serde(default, deserialize_with = "deserialize_owner_patch")]
    owner_membership_id: Option<Option<Uuid>>,
}

#[derive(Serialize, ToSchema)]
struct AgentPatchResult {
    request_id: Uuid,
    ownership_request_id: Option<Uuid>,
    ownership_status: String,
}

#[utoipa::path(patch,operation_id="agent_update",path="/agents/{id}",request_body=AgentPatch,responses((status=200,body=AgentPatchResult),(status=403),(status=404),(status=422)))]
async fn agent_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<AgentPatch>,
) -> Result<Json<AgentPatchResult>> {
    a = a.require("definitions").await?;
    let row: Option<(String, String, Value, i32, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT name,description,draft,version,active,owner_membership_id FROM agents WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((name, description, draft, version, active, current_owner)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    };
    let name = match input.name {
        Some(value) => label(&value, "智能体名称应为 1 到 80 个字符")?.to_owned(),
        None => name,
    };
    let description = input
        .description
        .map(|v| v.trim().to_owned())
        .unwrap_or(description);
    let active = input.active.unwrap_or(active);
    let requested_owner = input.owner_membership_id;
    let desired_owner = requested_owner.unwrap_or(current_owner);
    let needs_confirmation = desired_owner != current_owner
        && desired_owner.is_some()
        && desired_owner != Some(a.member);
    if let Some(target) = desired_owner
        && Some(target) != current_owner
    {
        let active: Option<bool> = sqlx::query_scalar("SELECT active FROM memberships WHERE id=$1")
            .bind(target)
            .fetch_optional(&mut *a.tx)
            .await?;
        if active != Some(true) {
            return Err(Error::invalid("目标归属用户不存在或已停用"));
        }
    }
    if let Some(def) = &input.definition {
        validate_agent_def(&mut a.tx, a.member, a.admin, def).await?;
        let _ = version;
        let new_version: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(version),0)::int+1 FROM agent_versions WHERE agent_id=$1",
        )
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
        sqlx::query(
            "UPDATE agents SET name=$1,description=$2,draft=$3,version=$4,active=$5,
               status=CASE WHEN $5 THEN 'active' ELSE 'disabled' END,updated_at=now() WHERE id=$6",
        )
        .bind(&name)
        .bind(&description)
        .bind(serde_json::to_value(def).unwrap())
        .bind(new_version)
        .bind(active)
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
        let spec = serde_json::to_value(def).unwrap();
        let hash = super::agent_access::spec_hash(&spec);
        let member = a.member;
        sqlx::query(
            "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot,spec,content_hash,
               status,published_by,published_at)
             VALUES(current_tenant(),$1,$2,$3,$3,$4,'published',$5,now())",
        )
        .bind(id)
        .bind(new_version)
        .bind(&spec)
        .bind(hash)
        .bind(member)
        .execute(&mut *a.tx)
        .await?;
    } else {
        let _ = draft;
        sqlx::query(
            "UPDATE agents SET name=$1,description=$2,active=$3,
               status=CASE WHEN $3 THEN 'active' ELSE 'disabled' END,updated_at=now() WHERE id=$4",
        )
        .bind(&name)
        .bind(&description)
        .bind(active)
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    }
    let mut ownership_request_id = None;
    let ownership_status = if desired_owner == current_owner {
        if current_owner.is_some() {
            "attached"
        } else {
            "independent"
        }
        .to_owned()
    } else if needs_confirmation {
        ownership_request_id = Some(
            create_ownership_request(
                &mut a.tx,
                id,
                current_owner,
                desired_owner.expect("checked above"),
                a.member,
            )
            .await?,
        );
        "pending_confirmation".to_owned()
    } else {
        apply_agent_ownership(&mut a.tx, id, desired_owner).await?;
        if desired_owner.is_some() {
            "attached"
        } else {
            "independent"
        }
        .to_owned()
    };
    let request_id = a.finish_id("agents.update", id).await?;
    Ok(Json(AgentPatchResult {
        request_id,
        ownership_request_id,
        ownership_status,
    }))
}

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
struct OwnershipImpactQuery {
    owner_membership_id: Option<Uuid>,
}

#[utoipa::path(operation_id="agent_ownership_impact",get,path="/agents/{id}/ownership-impact",params(OwnershipImpactQuery),responses((status=200,body=OwnershipImpact),(status=403),(status=404)))]
async fn agent_ownership_impact(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<OwnershipImpactQuery>,
) -> Result<Json<OwnershipImpact>> {
    a = a.require("definitions").await?;
    let target = query.owner_membership_id;
    let impact = ownership_impact_data(&mut a.tx, id, target).await?;
    Ok(Json(impact))
}

#[derive(Serialize, ToSchema, FromRow)]
struct OwnershipRequestView {
    id: Uuid,
    agent_id: Uuid,
    agent_name: String,
    from_membership_id: Option<Uuid>,
    from_name: Option<String>,
    to_membership_id: Uuid,
    to_name: Option<String>,
    requested_by: Uuid,
    requested_by_name: Option<String>,
    status: String,
    affected_projects: Value,
    running_tasks: Value,
    created_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
}

#[utoipa::path(operation_id="agent_ownership_requests",get,path="/agent-ownership-requests",responses((status=200,body=[OwnershipRequestView])))]
async fn ownership_requests(mut a: Auth) -> Result<Json<Vec<OwnershipRequestView>>> {
    let rows: Vec<OwnershipRequestView> = sqlx::query_as(
        "SELECT r.id,r.agent_id,a.name agent_name,r.from_membership_id, fm.name from_name,
           r.to_membership_id,tm.name to_name,r.requested_by,rm.name requested_by_name,
           r.status,r.affected_projects,r.running_tasks,r.created_at,r.resolved_at
         FROM agent_ownership_requests r
         JOIN agents a ON a.id=r.agent_id
         LEFT JOIN memberships fm ON fm.id=r.from_membership_id
         JOIN memberships tm ON tm.id=r.to_membership_id
         LEFT JOIN memberships rm ON rm.id=r.requested_by
         WHERE r.to_membership_id=$1 AND r.status='pending'
         ORDER BY r.created_at DESC,r.id",
    )
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(operation_id="agent_ownership_confirm",post,path="/agent-ownership-requests/{id}/confirm",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn confirm_ownership(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let request: Option<(Uuid, Option<Uuid>, Uuid, String)> = sqlx::query_as(
        "SELECT agent_id,from_membership_id,to_membership_id,status
         FROM agent_ownership_requests WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((agent_id, from, to, status)) = request else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "归属确认请求不存在",
        ));
    };
    if to != a.member {
        return a.deny("agents.ownership.confirm", id.to_string()).await;
    }
    if status != "pending" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "归属确认请求已处理",
        ));
    }
    let current: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT owner_membership_id FROM agents WHERE id=$1 FOR UPDATE")
            .bind(agent_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some(current) = current else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    };
    if current != from {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "智能体归属已变化，请重新发起确认",
        ));
    }
    apply_agent_ownership(&mut a.tx, agent_id, Some(to)).await?;
    sqlx::query(
        "UPDATE agent_ownership_requests SET status='confirmed',resolved_at=now() WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("agents.ownership.confirm", format!("{agent_id} -> {to}"))
        .await
}

#[utoipa::path(operation_id="agent_ownership_reject",post,path="/agent-ownership-requests/{id}/reject",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn reject_ownership(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let request: Option<(Uuid, String)> = sqlx::query_as(
        "SELECT to_membership_id,status FROM agent_ownership_requests WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((to, status)) = request else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "归属确认请求不存在",
        ));
    };
    if to != a.member {
        return a.deny("agents.ownership.reject", id.to_string()).await;
    }
    if status != "pending" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "归属确认请求已处理",
        ));
    }
    sqlx::query(
        "UPDATE agent_ownership_requests SET status='rejected',resolved_at=now() WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("agents.ownership.reject", id).await
}

#[utoipa::path(post,path="/agents/{id}/copy",responses((status=200,body=Change),(status=403),(status=404)))]
async fn agent_copy(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("definitions").await?;
    let source: Option<(String, String, Value)> =
        sqlx::query_as("SELECT name,description,draft FROM agents WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((name, description, draft)) = source else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    };
    let mut new_name = format!("{name}（副本）");
    let existing: Option<Uuid> = sqlx::query_scalar(
        "INSERT INTO agents(tenant_id,name,description,draft)
         SELECT current_tenant(),$1,$2,$3 WHERE NOT EXISTS(SELECT FROM agents WHERE name=$1) RETURNING id",
    )
    .bind(&new_name)
    .bind(&description)
    .bind(&draft)
    .fetch_optional(&mut *a.tx)
    .await?;
    let new_id = match existing {
        Some(new_id) => new_id,
        None => {
            new_name = format!(
                "{name}（副本 {}）",
                &Uuid::new_v4().simple().to_string()[..6]
            );
            sqlx::query_scalar(
                "INSERT INTO agents(tenant_id,name,description,draft) VALUES(current_tenant(),$1,$2,$3) RETURNING id",
            )
            .bind(&new_name)
            .bind(&description)
            .bind(&draft)
            .fetch_one(&mut *a.tx)
            .await?
        }
    };
    let hash = super::agent_access::spec_hash(&draft);
    let member = a.member;
    sqlx::query(
        "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot,spec,content_hash,
           status,published_by,published_at)
         VALUES(current_tenant(),$1,1,$2,$2,$3,'published',$4,now())",
    )
    .bind(new_id)
    .bind(&draft)
    .bind(hash)
    .bind(member)
    .execute(&mut *a.tx)
    .await?;
    a.finish("agents.copy", format!("{new_id} from {id}")).await
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
struct AgentRunSummary {
    id: Uuid,
    agent_id: Uuid,
    agent_name: String,
    agent_version: i32,
    project_id: Option<Uuid>,
    task_id: Option<Uuid>,
    status: String,
    input: Value,
    output: Value,
    model_name: Option<String>,
    created_at: DateTime<Utc>,
    input_tokens: i64,
    output_tokens: i64,
    cost: f64,
    currency: String,
}

const AGENT_RUN_SELECT: &str = "SELECT r.id,r.agent_id,a.name AS agent_name,r.agent_version,
   r.project_id,
   (SELECT CASE th.origin_kind
       WHEN 'workflow_task' THEN th.origin_id
       WHEN 'task_delegation' THEN (SELECT d.task_id FROM task_delegations d WHERE d.id=th.origin_id)
       ELSE NULL END
    FROM agent_threads th WHERE th.id=r.thread_id) AS task_id,
   r.status,
   jsonb_build_object('prompt', COALESCE(r.spec->>'system_prompt','')) AS input,
   CASE WHEN r.result IS NULL THEN '{}'::jsonb
        ELSE r.result || jsonb_build_object('text',
             COALESCE(r.result->>'output_text', r.result->>'text', ''))
   END AS output,
   COALESCE(r.spec->'model'->>'display_name',
     (SELECT m.name FROM models m WHERE m.id::text=r.spec->'model'->>'model_id')) AS model_name,
   r.created_at,
   COALESCE((SELECT SUM(u.input_tokens)::bigint FROM usage_entries u WHERE u.agent_run_id=r.id),0)::bigint input_tokens,
   COALESCE((SELECT SUM(u.output_tokens)::bigint FROM usage_entries u WHERE u.agent_run_id=r.id),0)::bigint output_tokens,
   COALESCE((SELECT SUM(u.cost)::float8 FROM usage_entries u WHERE u.agent_run_id=r.id),0) cost,
   COALESCE((SELECT u.currency FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),'CNY') currency
 FROM agent_runs r JOIN agents a ON a.id=r.agent_id AND a.tenant_id=r.tenant_id";

async fn run_by_id(
    tx: &mut Tx,
    id: Uuid,
    project_id: Option<Uuid>,
) -> Result<Option<AgentRunSummary>> {
    Ok(sqlx::query_as(&format!(
        "{AGENT_RUN_SELECT} WHERE r.id=$1 AND ($2::uuid IS NULL OR r.project_id=$2)"
    ))
    .bind(id)
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?)
}

#[derive(Deserialize, ToSchema)]
struct TestRunInput {
    #[serde(default)]
    input: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct TestRunResult {
    request_id: Uuid,
    run: AgentRunSummary,
}

#[utoipa::path(post,path="/agents/{id}/test-runs",request_body=TestRunInput,responses((status=200,body=TestRunResult),(status=403),(status=404),(status=422)))]
async fn agent_test(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<TestRunInput>,
) -> Result<Json<TestRunResult>> {
    a = a.require("definitions").await?;
    let row: Option<(String, Value, i32, bool)> =
        sqlx::query_as("SELECT name,draft,version,active FROM agents WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((agent_name, draft, version, active)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    };
    if !active {
        return Err(Error::invalid("智能体已停用"));
    }
    let def: AgentDef = serde_json::from_value(draft).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "智能体定义无法解析",
        )
    })?;
    let Some(model_id) = def.model_id else {
        return Err(Error::invalid("请先为智能体选择模型"));
    };
    let model: Option<(String, bool)> = sqlx::query_as(
        "SELECT m.name,(m.active AND p.active)
         FROM models m JOIN providers p ON p.id=m.provider_id WHERE m.id=$1",
    )
    .bind(model_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((model_name, model_active)) = model else {
        return Err(Error::invalid("所选模型不存在"));
    };
    if !model_active {
        return Err(Error::invalid("模型或其供应商已停用"));
    }

    let input_text = input.input.unwrap_or_default();
    // Test runs are ordinary unified runtime runs: queued by the manager,
    // scheduled by the worker and executed inside a per-run Docker container.
    // They keep the same model gateway, budget accounting and run history as
    // workspace sessions and workflow agent nodes.
    let mut mcp = super::agent_runtime::manager_mcp_server();
    mcp.enabled_tools = def
        .tools
        .iter()
        .filter(|name| super::tool_service::is_mcp_tool(name))
        .cloned()
        .collect();
    let has_mcp_tools = !mcp.enabled_tools.is_empty();
    let spec = nexora_agent_protocol::RunSpec {
        system_prompt: def.prompt.clone(),
        model: nexora_agent_protocol::ModelBinding {
            model_id,
            display_name: model_name.clone(),
        },
        environment: nexora_agent_protocol::EnvironmentBinding::Empty,
        toolbox: vec![],
        mcp_servers: if has_mcp_tools { vec![mcp] } else { vec![] },
        context: nexora_agent_protocol::ContextPolicy {
            max_context_chars: (input_text.chars().count() as u32 + 20_000)
                .clamp(60_000, 1_000_000),
            output_reserve_chars: 8_192,
        },
        limits: nexora_agent_protocol::RunLimits {
            max_tokens: def.limits.max_tokens.map(i64::from),
            max_cost: def.limits.max_cost,
        },
        output: nexora_agent_protocol::OutputSpec {
            json_schema: def.output_schema.clone(),
        },
    };

    let agent_run_id = super::agent_runtime::create_origin_run(
        &mut a.tx,
        "agent_test",
        Uuid::new_v4(),
        &format!("智能体测试 · {agent_name}"),
        a.member,
        &input_text,
        &spec,
        &json!({"knowledge_base_ids":def.knowledge_base_ids}),
    )
    .await?;
    let effective_scope = json!({
        "scenario": "test",
        "agent_id": id,
        "agent_version": version,
        "capabilities": super::agent_access::capabilities_from_spec(
            &serde_json::to_value(&def).unwrap_or_default()
        ),
        "tool_policy": "isolated_test",
    });
    sqlx::query(
        "UPDATE agent_runs SET scenario='test',agent_id=$2,agent_version=$3,requested_by=$4,
           effective_scope=$5 WHERE id=$1",
    )
    .bind(agent_run_id)
    .bind(id)
    .bind(version)
    .bind(a.member)
    .bind(&effective_scope)
    .execute(&mut *a.tx)
    .await?;

    let request_id = a.request_id();
    let member = a.member;
    let tenant = a.tenant;
    let pool = a.pool.clone();
    a.commit_external().await?;

    // The worker claims the queued runtime run and delivers its terminal
    // outcome back into the existing agent_runs history row. Wait for that
    // delivery so the public test-run endpoint keeps its response shape.
    let timeout = std::env::var("NEXORA_AGENT_TEST_WAIT_SECONDS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(180)
        .clamp(1, 900);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(timeout);
    let run = loop {
        let mut tx = pool.begin().await?;
        super::scope(&mut tx, tenant).await?;
        let status: Option<String> =
            sqlx::query_scalar("SELECT status FROM agent_runs WHERE id=$1")
                .bind(agent_run_id)
                .fetch_optional(&mut *tx)
                .await?;
        match status.as_deref() {
            Some("completed") | Some("failed") | Some("cancelled") | Some("interrupted") => {
                let run = run_by_id(&mut tx, agent_run_id, None)
                    .await?
                    .ok_or_else(|| {
                        Error::new(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "internal_error",
                            "运行记录不存在",
                        )
                    })?;
                tx.commit().await?;
                break run;
            }
            None => {
                return Err(Error::new(
                    StatusCode::NOT_FOUND,
                    "not_found",
                    "运行记录不存在",
                ));
            }
            _ => {}
        }
        tx.commit().await?;
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::detail(
                StatusCode::GATEWAY_TIMEOUT,
                "runtime_timeout",
                "智能体测试等待运行超时",
                json!({"run_id": agent_run_id, "runtime_run_id": agent_run_id}),
            ));
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };

    super::audit_result(
        &pool,
        tenant,
        member,
        "agents.test",
        &agent_run_id.to_string(),
        if run.status == "completed" {
            "success"
        } else {
            "failed"
        },
        request_id,
    )
    .await?;
    Ok(Json(TestRunResult { request_id, run }))
}

#[utoipa::path(get,path="/agents/{id}/runs",responses((status=200,body=[AgentRunSummary]),(status=403),(status=404)))]
async fn agent_runs(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<AgentRunSummary>>> {
    a = a.require("definitions").await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT FROM agents WHERE id=$1)")
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
    if !exists {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "智能体不存在",
        ));
    }
    Ok(Json(
        sqlx::query_as(&format!(
            "{AGENT_RUN_SELECT} WHERE r.agent_id=$1 ORDER BY r.created_at DESC LIMIT 100"
        ))
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[utoipa::path(get,path="/projects/{id}/agent-runs/{run}",responses((status=200,body=AgentRunSummary),(status=403),(status=404)))]
async fn project_agent_run(
    mut a: Auth,
    Path((project_id, run_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<AgentRunSummary>> {
    a = a.require("projects").await?;
    load(&mut a.tx, a.member, a.admin, project_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))?;
    let run = run_by_id(&mut a.tx, run_id, Some(project_id))
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "运行记录不存在"))?;
    Ok(Json(run))
}

fn schema_type(schema: &Value) -> Option<String> {
    match schema.get("type") {
        Some(Value::String(t)) => Some(t.clone()),
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .find(|t| *t != "null")
            .map(str::to_owned)
            .or_else(|| types.iter().find_map(Value::as_str).map(str::to_owned)),
        _ => {
            if schema.get("properties").is_some() {
                Some("object".to_owned())
            } else if schema.get("items").is_some() {
                Some("array".to_owned())
            } else {
                None
            }
        }
    }
}

fn generate_structured(
    schema: &Value,
    hint: &str,
    depth: usize,
) -> std::result::Result<Value, String> {
    if depth > 8 {
        return Err("结构嵌套过深".to_owned());
    }
    if let Some(constant) = schema.get("const") {
        return Ok(constant.clone());
    }
    if let Some(Value::Array(values)) = schema.get("enum") {
        return values
            .first()
            .cloned()
            .ok_or_else(|| "枚举不能为空".to_owned());
    }
    match schema {
        Value::Bool(true) => return Ok(Value::Null),
        Value::Bool(false) => return Err("结构定义不允许任何值".to_owned()),
        _ => {}
    }
    match schema_type(schema).as_deref() {
        Some("object") => {
            let properties = schema
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if let Some(Value::Array(required)) = schema.get("required") {
                for key in required.iter().filter_map(Value::as_str) {
                    if !properties.contains_key(key) {
                        return Err(format!("缺少必填属性 {key} 的结构定义"));
                    }
                }
            }
            let mut object = Map::new();
            for (key, property_schema) in properties {
                let value =
                    generate_structured(&property_schema, &format!("{hint} {key}"), depth + 1)?;
                object.insert(key, value);
            }
            Ok(Value::Object(object))
        }
        Some("array") => match schema.get("items") {
            Some(Value::Array(tuple)) => {
                let mut items = Vec::new();
                for (index, item_schema) in tuple.iter().enumerate() {
                    items.push(generate_structured(
                        item_schema,
                        &format!("{hint} {}", index + 1),
                        depth + 1,
                    )?);
                }
                Ok(Value::Array(items))
            }
            Some(item_schema) => {
                let min = schema.get("minItems").and_then(Value::as_u64).unwrap_or(1);
                let max = schema.get("maxItems").and_then(Value::as_u64);
                let count = min.clamp(1, 5).min(max.unwrap_or(5)) as usize;
                let mut items = Vec::new();
                for index in 0..count {
                    items.push(generate_structured(
                        item_schema,
                        &format!("{hint} {}", index + 1),
                        depth + 1,
                    )?);
                }
                Ok(Value::Array(items))
            }
            None => {
                if schema
                    .get("minItems")
                    .and_then(Value::as_u64)
                    .is_some_and(|min| min > 0)
                {
                    Err("数组缺少元素结构定义".to_owned())
                } else {
                    Ok(Value::Array(vec![]))
                }
            }
        },
        Some("string") => Ok(Value::String(hint.to_owned())),
        Some("integer") => {
            let value = schema.get("minimum").and_then(Value::as_i64).unwrap_or(0);
            Ok(json!(value))
        }
        Some("number") => {
            let value = schema.get("minimum").and_then(Value::as_f64).unwrap_or(0.0);
            Ok(json!(value))
        }
        Some("boolean") => Ok(Value::Bool(false)),
        Some("null") => Ok(Value::Null),
        Some(other) => Err(format!("不支持的结构类型 {other}")),
        None => Ok(Value::Null),
    }
}

fn type_matches(expected: &str, value: &Value) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn validate_structured_at(
    schema: &Value,
    value: &Value,
    path: &str,
    depth: usize,
) -> std::result::Result<(), String> {
    if depth > 16 {
        return Err(format!("{path} 结构嵌套过深"));
    }
    match schema {
        Value::Bool(true) => return Ok(()),
        Value::Bool(false) => return Err(format!("{path} 不允许任何值")),
        _ => {}
    }
    if let Some(constant) = schema.get("const")
        && value != constant
    {
        return Err(format!("{path} 不等于固定值"));
    }
    if let Some(Value::Array(options)) = schema.get("enum")
        && !options.contains(value)
    {
        return Err(format!("{path} 不在允许的枚举中"));
    }
    let expected_types: Vec<String> = match schema.get("type") {
        Some(Value::String(t)) => vec![t.clone()],
        Some(Value::Array(types)) => types
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => schema_type(schema).into_iter().collect(),
    };
    if !expected_types.is_empty()
        && !expected_types
            .iter()
            .any(|expected| type_matches(expected, value))
    {
        return Err(format!("{path} 类型应为 {}", expected_types.join(" 或 ")));
    }
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(required)) = schema.get("required") {
                for key in required.iter().filter_map(Value::as_str) {
                    if !map.contains_key(key) {
                        return Err(format!("缺少必填字段 {key}"));
                    }
                }
            }
            if let Some(properties) = schema.get("properties").and_then(Value::as_object) {
                for (key, property_schema) in properties {
                    if let Some(property_value) = map.get(key) {
                        validate_structured_at(
                            property_schema,
                            property_value,
                            &format!("{path}.{key}"),
                            depth + 1,
                        )?;
                    }
                }
            }
            if schema.get("additionalProperties") == Some(&Value::Bool(false)) {
                let allowed = schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let Some(extra) = map.keys().find(|key| !allowed.contains_key(*key)) {
                    return Err(format!("{path}.{extra} 不是允许的字段"));
                }
            }
            if let Some(min) = schema.get("minProperties").and_then(Value::as_u64)
                && map.len() < min as usize
            {
                return Err(format!("{path} 字段过少"));
            }
            if let Some(max) = schema.get("maxProperties").and_then(Value::as_u64)
                && map.len() > max as usize
            {
                return Err(format!("{path} 字段过多"));
            }
        }
        Value::Array(items) => {
            if let Some(min) = schema.get("minItems").and_then(Value::as_u64)
                && items.len() < min as usize
            {
                return Err(format!("{path} 元素过少"));
            }
            if let Some(max) = schema.get("maxItems").and_then(Value::as_u64)
                && items.len() > max as usize
            {
                return Err(format!("{path} 元素过多"));
            }
            if let Some(Value::Array(tuple)) = schema.get("items") {
                for (index, (item_schema, item_value)) in tuple.iter().zip(items.iter()).enumerate()
                {
                    validate_structured_at(
                        item_schema,
                        item_value,
                        &format!("{path}[{index}]"),
                        depth + 1,
                    )?;
                }
            } else if let Some(item_schema) = schema.get("items") {
                for (index, item_value) in items.iter().enumerate() {
                    validate_structured_at(
                        item_schema,
                        item_value,
                        &format!("{path}[{index}]"),
                        depth + 1,
                    )?;
                }
            }
        }
        Value::String(text) => {
            if let Some(min) = schema.get("minLength").and_then(Value::as_u64)
                && text.chars().count() < min as usize
            {
                return Err(format!("{path} 长度不足"));
            }
            if let Some(max) = schema.get("maxLength").and_then(Value::as_u64)
                && text.chars().count() > max as usize
            {
                return Err(format!("{path} 长度超出"));
            }
        }
        Value::Number(number) => {
            if let Some(min) = schema.get("minimum").and_then(Value::as_f64)
                && number.as_f64().is_some_and(|value| value < min)
            {
                return Err(format!("{path} 小于最小值"));
            }
            if let Some(max) = schema.get("maximum").and_then(Value::as_f64)
                && number.as_f64().is_some_and(|value| value > max)
            {
                return Err(format!("{path} 大于最大值"));
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn validate_structured(
    schema: &Value,
    value: &Value,
) -> std::result::Result<(), String> {
    validate_structured_at(schema, value, "$", 0)
}

pub(super) fn mock_structured(schema: &Value, hint: &str) -> std::result::Result<Value, String> {
    mock_structured_draft(schema, hint).map_err(|(error, _draft)| error)
}

pub(super) fn mock_structured_draft(
    schema: &Value,
    hint: &str,
) -> std::result::Result<Value, (String, Option<Value>)> {
    let value = generate_structured(schema, hint, 0).map_err(|error| (error, None))?;
    match validate_structured(schema, &value) {
        Ok(()) => Ok(value),
        Err(error) => Err((error, Some(value))),
    }
}
