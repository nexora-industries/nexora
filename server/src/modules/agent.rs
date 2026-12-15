use super::project::load;
use super::*;
use chrono::{DateTime, Utc};
use serde_json::{Map, Value, json};

pub const TOOLS: [&str; 7] = [
    "search_knowledge",
    "read_record",
    "create_record",
    "update_record",
    "submit_task",
    "start_flow",
    "run_job",
];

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
    pub resource_pool_id: Option<Uuid>,
    #[serde(default)]
    pub job_payload: Option<Value>,
    #[serde(default)]
    pub limits: AgentLimits,
    #[serde(default)]
    pub output_schema: Option<Value>,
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
        .routes(routes!(provider_update))
        .routes(routes!(provider_test))
        .routes(routes!(models, model_create))
        .routes(routes!(model_update))
        .routes(routes!(model_price_create))
        .routes(routes!(agents, agent_create))
        .routes(routes!(agent_detail, agent_update))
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
    credential_ref: String,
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
            "SELECT p.id,p.name,p.kind,p.base_url,p.credential_ref,p.active,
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
    credential_ref: Option<String>,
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

#[utoipa::path(post,path="/providers",request_body=ProviderInput,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn provider_create(mut a: Auth, Json(input): Json<ProviderInput>) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let name = label(&input.name, "供应商名称应为 1 到 80 个字符")?;
    let kind = provider_kind(input.kind.as_deref().unwrap_or("mock"))?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO providers(tenant_id,name,kind,base_url,credential_ref)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(name)
    .bind(kind)
    .bind(input.base_url.as_deref().unwrap_or("").trim())
    .bind(input.credential_ref.as_deref().unwrap_or("").trim())
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("providers.create", id).await
}

#[derive(Deserialize, ToSchema)]
struct ProviderPatch {
    name: Option<String>,
    kind: Option<String>,
    base_url: Option<String>,
    credential_ref: Option<String>,
    active: Option<bool>,
}

#[utoipa::path(patch,path="/providers/{id}",request_body=ProviderPatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn provider_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<ProviderPatch>,
) -> Result<Json<Change>> {
    a = a.require("models").await?;
    let row: Option<(String, String, String, String, bool)> = sqlx::query_as(
        "SELECT name,kind,base_url,credential_ref,active FROM providers WHERE id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((name, kind, base_url, credential_ref, active)) = row else {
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
        "UPDATE providers SET name=$1,kind=$2,base_url=$3,credential_ref=$4,active=$5,updated_at=now() WHERE id=$6",
    )
    .bind(&name)
    .bind(&kind)
    .bind(input.base_url.map(|v| v.trim().to_owned()).unwrap_or(base_url))
    .bind(
        input
            .credential_ref
            .map(|v| v.trim().to_owned())
            .unwrap_or(credential_ref),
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
        sqlx::query_as("SELECT kind,base_url,credential_ref,active FROM providers WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((kind, base_url, credential_ref, active)) = row else {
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
        match super::model::test_provider(&kind, &base_url, &credential_ref).await {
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
    output_price: f64,
    currency: String,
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
        "SELECT id,unit,input_price::float8 input_price,output_price::float8 output_price,
           currency,effective_from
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

#[derive(Deserialize, ToSchema)]
struct PriceInput {
    #[serde(default)]
    unit: Option<String>,
    input_price: f64,
    output_price: f64,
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
    if !input.input_price.is_finite()
        || !input.output_price.is_finite()
        || input.input_price < 0.0
        || input.output_price < 0.0
    {
        return Err(Error::invalid("价格必须是非负有限数值"));
    }
    let unit = input.unit.unwrap_or_else(|| "千 tokens".into());
    let unit = unit.trim();
    if unit.is_empty() || unit.chars().count() > 40 {
        return Err(Error::invalid("计价单位应为 1 到 40 个字符"));
    }
    let currency = input
        .currency
        .unwrap_or_else(|| "CNY".into())
        .trim()
        .to_uppercase();
    if currency.is_empty() || currency.len() > 8 {
        return Err(Error::invalid("币种应为 1 到 8 个字符"));
    }
    let price_id: Uuid = sqlx::query_scalar(
        "INSERT INTO model_prices(tenant_id,model_id,unit,input_price,output_price,currency,effective_from)
         VALUES(current_tenant(),$1,$2,$3::numeric,$4::numeric,$5,COALESCE($6,now())) RETURNING id",
    )
    .bind(id)
    .bind(unit)
    .bind(format!("{:.6}", input.input_price))
    .bind(format!("{:.6}", input.output_price))
    .bind(&currency)
    .bind(input.effective_from)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("models.price", price_id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct AgentSummary {
    id: Uuid,
    name: String,
    description: String,
    version: i32,
    active: bool,
    model_id: Option<Uuid>,
    model_name: Option<String>,
    run_count: i64,
    updated_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/agents",responses((status=200,body=[AgentSummary]),(status=403)))]
async fn agents(mut a: Auth) -> Result<Json<Vec<AgentSummary>>> {
    a = a.require("definitions").await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT a.id,a.name,a.description,a.version,a.active,
               nullif(a.draft->>'model_id','')::uuid model_id,
               (SELECT m.name FROM models m WHERE m.id=nullif(a.draft->>'model_id','')::uuid) model_name,
               (SELECT count(*) FROM agent_runs r WHERE r.agent_id=a.id) run_count,
               a.updated_at
             FROM agents a ORDER BY a.name",
        )
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct AgentInput {
    name: String,
    #[serde(default)]
    description: String,
}

#[utoipa::path(post,path="/agents",request_body=AgentInput,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn agent_create(mut a: Auth, Json(input): Json<AgentInput>) -> Result<Json<Change>> {
    a = a.require("definitions").await?;
    let name = label(&input.name, "智能体名称应为 1 到 80 个字符")?;
    let draft = AgentDef::default();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO agents(tenant_id,name,description,draft) VALUES(current_tenant(),$1,$2,$3) RETURNING id",
    )
    .bind(name)
    .bind(input.description.trim())
    .bind(serde_json::to_value(&draft).unwrap())
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot)
         VALUES(current_tenant(),$1,1,$2)",
    )
    .bind(id)
    .bind(serde_json::to_value(&draft).unwrap())
    .execute(&mut *a.tx)
    .await?;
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
    DateTime<Utc>,
    DateTime<Utc>,
);

#[utoipa::path(get,path="/agents/{id}",responses((status=200,body=AgentDetail),(status=403),(status=404)))]
async fn agent_detail(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<AgentDetail>> {
    a = a.require("definitions").await?;
    let row: Option<AgentDetailRow> =
        sqlx::query_as(
            "SELECT name,description,draft,version,active,created_at,updated_at FROM agents WHERE id=$1",
        )
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    let Some((name, description, draft, version, active, created_at, updated_at)) = row else {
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
        created_at,
        updated_at,
        versions,
    }))
}

async fn validate_agent_def(tx: &mut Tx, def: &AgentDef) -> Result<()> {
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
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT FROM knowledge_bases WHERE id=$1)")
                .bind(base)
                .fetch_one(&mut **tx)
                .await?;
        if !exists {
            return Err(Error::invalid("所选知识库不存在"));
        }
    }
    if let Some(pool_id) = def.resource_pool_id {
        let active: Option<bool> =
            sqlx::query_scalar("SELECT active FROM resource_pools WHERE id=$1")
                .bind(pool_id)
                .fetch_optional(&mut **tx)
                .await?;
        if active != Some(true) {
            return Err(Error::invalid("所选执行资源池不存在或已停用"));
        }
    } else if def.tools.iter().any(|tool| tool == "run_job") {
        return Err(Error::invalid("使用执行任务工具时需选择资源池"));
    }
    if def
        .job_payload
        .as_ref()
        .is_some_and(|payload| !payload.is_object())
    {
        return Err(Error::invalid("执行任务参数必须是 JSON 对象"));
    }
    if def.limits.max_tokens.is_some_and(|v| v <= 0) {
        return Err(Error::invalid("最大输出 token 必须大于 0"));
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

#[derive(Deserialize, ToSchema)]
struct AgentPatch {
    name: Option<String>,
    description: Option<String>,
    definition: Option<AgentDef>,
    active: Option<bool>,
}

#[utoipa::path(patch,path="/agents/{id}",request_body=AgentPatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn agent_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<AgentPatch>,
) -> Result<Json<Change>> {
    a = a.require("definitions").await?;
    let row: Option<(String, String, Value, i32, bool)> =
        sqlx::query_as("SELECT name,description,draft,version,active FROM agents WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some((name, description, draft, version, active)) = row else {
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
    if let Some(def) = &input.definition {
        validate_agent_def(&mut a.tx, def).await?;
        let new_version = version + 1;
        sqlx::query(
            "UPDATE agents SET name=$1,description=$2,draft=$3,version=$4,active=$5,updated_at=now() WHERE id=$6",
        )
        .bind(&name)
        .bind(&description)
        .bind(serde_json::to_value(def).unwrap())
        .bind(new_version)
        .bind(active)
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
        sqlx::query(
            "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot)
             VALUES(current_tenant(),$1,$2,$3)",
        )
        .bind(id)
        .bind(new_version)
        .bind(serde_json::to_value(def).unwrap())
        .execute(&mut *a.tx)
        .await?;
    } else {
        let _ = draft;
        sqlx::query(
            "UPDATE agents SET name=$1,description=$2,active=$3,updated_at=now() WHERE id=$4",
        )
        .bind(&name)
        .bind(&description)
        .bind(active)
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    }
    a.finish("agents.update", id).await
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
    sqlx::query(
        "INSERT INTO agent_versions(tenant_id,agent_id,version,snapshot)
         VALUES(current_tenant(),$1,1,$2)",
    )
    .bind(new_id)
    .bind(&draft)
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

async fn run_by_id(
    tx: &mut Tx,
    id: Uuid,
    project_id: Option<Uuid>,
) -> Result<Option<AgentRunSummary>> {
    Ok(sqlx::query_as(
        "SELECT r.id,r.agent_id,a.name agent_name,r.agent_version,r.project_id,r.task_id,r.status,
           r.input,r.output,(SELECT m.name FROM models m WHERE m.id=r.model_id) model_name,r.created_at,
           COALESCE((SELECT u.input_tokens FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),0)::bigint input_tokens,
           COALESCE((SELECT u.output_tokens FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),0)::bigint output_tokens,
           COALESCE((SELECT u.cost::float8 FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),0) cost,
           COALESCE((SELECT u.currency FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),'CNY') currency
         FROM agent_runs r JOIN agents a ON a.id=r.agent_id
         WHERE r.id=$1 AND ($2::uuid IS NULL OR r.project_id=$2)",
    )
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
    let model: Option<(String, String, bool, String, String, String)> = sqlx::query_as(
        "SELECT m.name,m.identifier,(m.active AND p.active),p.kind,p.base_url,p.credential_ref
         FROM models m JOIN providers p ON p.id=m.provider_id WHERE m.id=$1",
    )
    .bind(model_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((model_name, identifier, model_active, provider_kind, base_url, credential_ref)) =
        model
    else {
        return Err(Error::invalid("所选模型不存在"));
    };
    if !model_active {
        return Err(Error::invalid("模型或其供应商已停用"));
    }
    if provider_kind != "mock" {
        let input_text = input.input.unwrap_or_default();
        let (request_id, member, tenant, pool) = a.commit_external().await?;
        let output_text = match super::model::complete_chat(
            &provider_kind,
            &base_url,
            &credential_ref,
            &identifier,
            &def.prompt,
            &input_text,
            &[],
            def.limits.max_tokens,
        )
        .await
        {
            Ok(text) => text,
            Err(reason) => {
                super::audit_result(
                    &pool,
                    tenant,
                    member,
                    "agents.test",
                    &id.to_string(),
                    "denied",
                    request_id,
                )
                .await?;
                return Err(Error::detail(
                    StatusCode::BAD_GATEWAY,
                    "model_error",
                    "模型调用失败",
                    json!({"reason":reason}),
                ));
            }
        };
        let structured = match def.output_schema.as_ref() {
            Some(schema) => {
                let Some(value) = parse_model_json(&output_text) else {
                    super::audit_result(
                        &pool,
                        tenant,
                        member,
                        "agents.test",
                        &id.to_string(),
                        "denied",
                        request_id,
                    )
                    .await?;
                    return Err(Error::detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_input",
                        "结构化输出无效",
                        json!({"reason":"模型响应不是合法 JSON"}),
                    ));
                };
                if let Err(reason) = validate_structured(schema, &value) {
                    super::audit_result(
                        &pool,
                        tenant,
                        member,
                        "agents.test",
                        &id.to_string(),
                        "denied",
                        request_id,
                    )
                    .await?;
                    return Err(Error::detail(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "invalid_input",
                        "结构化输出无效",
                        json!({"reason":reason}),
                    ));
                }
                Some(value)
            }
            None => None,
        };
        let input_tokens = ((def.prompt.len() + input_text.len()) / 4 + 1) as i64;
        let output_tokens = ((output_text.len()
            + structured
                .as_ref()
                .map(|value| value.to_string().len())
                .unwrap_or(0))
            / 4
            + 1) as i64;
        let mut tx = pool.begin().await?;
        super::scope(&mut tx, tenant).await?;
        let price: Option<(f64, f64, String)> = sqlx::query_as(
            "SELECT input_price::float8,output_price::float8,currency FROM model_prices
             WHERE model_id=$1 AND effective_from<=now()
             ORDER BY effective_from DESC,created_at DESC LIMIT 1",
        )
        .bind(model_id)
        .fetch_optional(&mut *tx)
        .await?;
        let (cost, currency) = match price {
            Some((input_price, output_price, currency)) => (
                (input_tokens as f64 / 1000.0) * input_price
                    + (output_tokens as f64 / 1000.0) * output_price,
                currency,
            ),
            None => (0.0, "CNY".to_owned()),
        };
        let run_id: Uuid = sqlx::query_scalar(
            "INSERT INTO agent_runs(tenant_id,agent_id,agent_version,status,input,output,model_id,created_by)
             VALUES(current_tenant(),$1,$2,'completed',$3,$4,$5,$6) RETURNING id",
        )
        .bind(id)
        .bind(version)
        .bind(json!({"input":input_text,"prompt":def.prompt}))
        .bind(json!({"text":output_text,"model":model_name,"agent":agent_name,"actions":[],"structured":structured}))
        .bind(model_id)
        .bind(member)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(
            "INSERT INTO usage_entries(tenant_id,agent_run_id,model_id,input_tokens,output_tokens,cost,currency,receipt_key)
             VALUES(current_tenant(),$1,$2,$3,$4,$5::numeric,$6,$7)",
        )
        .bind(run_id)
        .bind(model_id)
        .bind(input_tokens as i32)
        .bind(output_tokens as i32)
        .bind(format!("{cost:.6}"))
        .bind(&currency)
        .bind(format!("test-run:{run_id}"))
        .execute(&mut *tx)
        .await?;
        let run = run_by_id(&mut tx, run_id, None).await?.ok_or_else(|| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "运行记录创建失败",
            )
        })?;
        tx.commit().await?;
        super::audit_result(
            &pool,
            tenant,
            member,
            "agents.test",
            &run_id.to_string(),
            "success",
            request_id,
        )
        .await?;
        return Ok(Json(TestRunResult { request_id, run }));
    }
    let input_text = input.input.unwrap_or_default();
    let prompt_excerpt: String = def.prompt.chars().take(80).collect();
    let output_text = if prompt_excerpt.trim().is_empty() {
        format!("模拟模型 {identifier} 收到：{input_text}")
    } else {
        format!("模拟模型 {identifier} 按提示词「{prompt_excerpt}」处理：{input_text}")
    };
    let structured = match def.output_schema.as_ref() {
        Some(schema) => match mock_structured(schema, &format!("{agent_name} {input_text}")) {
            Ok(value) => Some(value),
            Err(error) => {
                return Err(Error::detail(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_input",
                    "结构化输出无效",
                    json!({"reason":error}),
                ));
            }
        },
        None => None,
    };
    let input_tokens = ((def.prompt.len() + input_text.len()) / 4 + 1) as i64;
    let output_tokens = ((output_text.len()
        + structured
            .as_ref()
            .map(|value| value.to_string().len())
            .unwrap_or(0))
        / 4
        + 1) as i64;
    let price: Option<(f64, f64, String)> = sqlx::query_as(
        "SELECT input_price::float8,output_price::float8,currency FROM model_prices
         WHERE model_id=$1 AND effective_from<=now()
         ORDER BY effective_from DESC,created_at DESC LIMIT 1",
    )
    .bind(model_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let (cost, currency) = match price {
        Some((input_price, output_price, currency)) => (
            (input_tokens as f64 / 1000.0) * input_price
                + (output_tokens as f64 / 1000.0) * output_price,
            currency,
        ),
        None => (0.0, "CNY".to_owned()),
    };
    let run_id: Uuid = sqlx::query_scalar(
        "INSERT INTO agent_runs(tenant_id,agent_id,agent_version,status,input,output,model_id,created_by)
         VALUES(current_tenant(),$1,$2,'completed',$3,$4,$5,$6) RETURNING id",
    )
    .bind(id)
    .bind(version)
    .bind(json!({"input":input_text,"prompt":def.prompt}))
    .bind(json!({"text":output_text,"model":model_name,"agent":agent_name,"actions":[],"structured":structured}))
    .bind(model_id)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO usage_entries(tenant_id,agent_run_id,model_id,input_tokens,output_tokens,cost,currency,receipt_key)
         VALUES(current_tenant(),$1,$2,$3,$4,$5::numeric,$6,$7)",
    )
    .bind(run_id)
    .bind(model_id)
    .bind(input_tokens as i32)
    .bind(output_tokens as i32)
    .bind(format!("{cost:.6}"))
    .bind(&currency)
    .bind(format!("test-run:{run_id}"))
    .execute(&mut *a.tx)
    .await?;
    let run = run_by_id(&mut a.tx, run_id, None).await?.ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "运行记录创建失败",
        )
    })?;
    let request_id = a.finish_id("agents.test", run_id).await?;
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
        sqlx::query_as(
            "SELECT r.id,r.agent_id,a.name agent_name,r.agent_version,r.project_id,r.task_id,r.status,
               r.input,r.output,(SELECT m.name FROM models m WHERE m.id=r.model_id) model_name,r.created_at,
               COALESCE((SELECT u.input_tokens FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),0)::bigint input_tokens,
               COALESCE((SELECT u.output_tokens FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),0)::bigint output_tokens,
               COALESCE((SELECT u.cost::float8 FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),0) cost,
               COALESCE((SELECT u.currency FROM usage_entries u WHERE u.agent_run_id=r.id ORDER BY u.created_at LIMIT 1),'CNY') currency
             FROM agent_runs r JOIN agents a ON a.id=r.agent_id
             WHERE r.agent_id=$1 ORDER BY r.created_at DESC LIMIT 100",
        )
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

pub(super) fn parse_model_json(text: &str) -> Option<Value> {
    let trimmed = text.trim();
    let trimmed = trimmed.strip_prefix("```json").unwrap_or(trimmed);
    let trimmed = trimmed.strip_prefix("```").unwrap_or(trimmed);
    let trimmed = trimmed.strip_suffix("```").unwrap_or(trimmed).trim();
    serde_json::from_str(trimmed).ok()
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
