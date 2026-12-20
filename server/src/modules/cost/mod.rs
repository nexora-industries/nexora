//! 降本增效：成本口径、工时与费率、交付批次、流程瓶颈、改进建议与复盘。
//!
//! Every amount is stored in PostgreSQL `numeric`; calculations that need
//! deterministic money use integer micro-units. Project reads always resolve
//! access before aggregating so cross-project allocations never reveal the
//! original bill or another project's share.
use super::project::{Loaded, load as load_project};
use super::*;
use axum::extract::{Path as AxumPath, Query};
use axum::http::HeaderMap;
use axum::response::IntoResponse;
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::collections::{BTreeMap, HashMap, HashSet};
use utoipa::IntoParams;

mod analysis;
mod attention;
mod ingest;
mod notify;

pub(crate) use ingest::process_tenant;
pub(crate) use notify::dispatch_tenant;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(global_overview))
        .routes(routes!(cost_reminders))
        .routes(routes!(cost_notifications))
        .routes(routes!(read_cost_notification))
        .routes(routes!(read_all_cost_notifications))
        .routes(routes!(rates, create_rate))
        .routes(routes!(get_settings, put_settings))
        .routes(routes!(budgets, create_budget))
        .routes(routes!(delete_budget))
        .routes(routes!(trend_baselines, upsert_trend_baseline))
        .routes(routes!(export_costs))
        .routes(routes!(project_overview))
        .routes(routes!(attention::items))
        .routes(routes!(attention::attribute))
        .routes(routes!(breakdown))
        .routes(routes!(entries, create_entry))
        .routes(routes!(resource_utilization))
        .routes(routes!(import_resource_samples))
        .routes(routes!(import_entries))
        .routes(routes!(allocate_entry))
        .routes(routes!(batches, create_batch))
        .routes(routes!(patch_batch))
        .routes(routes!(sync_batch))
        .routes(routes!(add_unit))
        .routes(routes!(carryover))
        .routes(routes!(time_entries, submit_time))
        .routes(routes!(import_time))
        .routes(routes!(confirm_time))
        .routes(routes!(correct_time))
        .routes(routes!(suggestions))
        .routes(routes!(disposition))
        .routes(routes!(improvements, create_improvement))
        .routes(routes!(improvement_detail))
        .routes(routes!(review_improvement))
        .routes(routes!(reopen_improvement))
        .routes(routes!(bottlenecks))
        .routes(routes!(timeline))
        .routes(routes!(import_timeline_node))
        .routes(routes!(derive_timeline))
        .routes(routes!(simulate))
        .routes(routes!(sync_project))
}

const CATEGORY_LABELS: [(&str, &str); 6] = [
    ("labor", "人工折算"),
    ("model", "智能体模型"),
    ("compute", "计算与执行"),
    ("storage", "存储"),
    ("network", "网络"),
    ("other", "其他费用"),
];

#[derive(Deserialize, Clone, Debug, IntoParams, Default)]
#[into_params(parameter_in = Query)]
pub(super) struct CostPeriodQuery {
    /// 起始自然日（含），留空为最近 28 个完整自然日
    from: Option<NaiveDate>,
    /// 结束自然日（含）
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    compare_batch_id: Option<Uuid>,
    currency: Option<String>,
}

#[derive(Deserialize, Clone, Debug, IntoParams, Default)]
#[into_params(parameter_in = Query)]
struct BreakdownQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    compare_batch_id: Option<Uuid>,
    currency: Option<String>,
    group_by: Option<String>,
    category: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize, Clone, Debug, IntoParams, Default)]
#[into_params(parameter_in = Query)]
struct EntryQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    currency: Option<String>,
    category: Option<String>,
    status: Option<String>,
    record_id: Option<Uuid>,
    limit: Option<i64>,
}

#[derive(Deserialize, Clone, Debug, IntoParams, Default)]
#[into_params(parameter_in = Query)]
struct TimeQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    status: Option<String>,
    mine: Option<bool>,
    task_id: Option<Uuid>,
    limit: Option<i64>,
}

#[derive(Deserialize, Clone, Debug, IntoParams, Default)]
#[into_params(parameter_in = Query)]
struct BottleneckQuery {
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    instance_id: Option<Uuid>,
    instance_key: Option<String>,
}

#[derive(Clone, Debug, FromRow)]
struct ProjectCost {
    id: Uuid,
    name: String,
    template_name: String,
    archived: bool,
    role: String,
}

fn has_perm(a: &Auth, permission: &str) -> bool {
    a.permissions.iter().any(|item| item == permission)
}

fn can_manage(a: &Auth, loaded: &Loaded) -> bool {
    has_perm(a, "cost.manage") || loaded.role == "owner"
}

fn require_manage(a: &Auth, loaded: &Loaded) -> Result<()> {
    if can_manage(a, loaded) {
        Ok(())
    } else {
        Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "需要项目负责人或成本管理员权限",
        ))
    }
}

fn require_archived_writable(loaded: &Loaded) -> Result<()> {
    if loaded.row.archived {
        Err(Error::new(
            StatusCode::CONFLICT,
            "project_archived",
            "项目已归档，降本增效数据只读",
        ))
    } else {
        Ok(())
    }
}

async fn load_for_cost(a: &mut Auth, id: Uuid) -> Result<Loaded> {
    let tenant_scope = a.admin || has_perm(a, "cost.manage");
    load_project(&mut a.tx, a.member, tenant_scope, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))
}

fn bad(message: &'static str) -> Error {
    Error::invalid(message)
}

fn currency_of(input: Option<&str>, fallback: &str) -> Result<String> {
    let value = input.unwrap_or(fallback).trim().to_uppercase();
    if value.len() != 3 || !value.chars().all(|c| c.is_ascii_uppercase()) {
        return Err(bad("币种应为三个大写字母"));
    }
    Ok(value)
}

fn uuid_field(value: &Value, key: &str) -> Result<Option<Uuid>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if id.is_empty() => Ok(None),
        Some(Value::String(id)) => id
            .parse::<Uuid>()
            .map(Some)
            .map_err(|_| bad("标识格式不正确")),
        _ => Err(bad("标识格式不正确")),
    }
}

fn string_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn required_string(value: &Value, key: &str, message: &'static str) -> Result<String> {
    string_field(value, key).ok_or_else(|| bad(message))
}

fn clamped_limit(value: Option<i64>, default: i64, max: i64) -> i64 {
    value.unwrap_or(default).clamp(1, max)
}

fn json_number(value: Option<&Value>) -> Result<Option<f64>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_f64()
            .filter(|value| value.is_finite())
            .map(Some)
            .ok_or_else(|| bad("金额或数量格式不正确")),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(Value::String(text)) => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(Some)
            .ok_or_else(|| bad("金额或数量格式不正确")),
        _ => Err(bad("金额或数量格式不正确")),
    }
}

fn parse_datetime(value: Option<&Value>, message: &'static str) -> Result<Option<DateTime<Utc>>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(Value::String(text)) => DateTime::parse_from_rfc3339(text.trim())
            .map(|value| Some(value.with_timezone(&Utc)))
            .map_err(|_| bad(message)),
        _ => Err(bad(message)),
    }
}

fn parse_date(value: Option<&Value>, message: &'static str) -> Result<Option<NaiveDate>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.trim().is_empty() => Ok(None),
        Some(Value::String(text)) => NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
            .map(Some)
            .map_err(|_| bad(message)),
        _ => Err(bad(message)),
    }
}

fn round6(value: f64) -> f64 {
    (value * 1_000_000.0).round() / 1_000_000.0
}

fn shanghai_date(value: DateTime<Utc>) -> NaiveDate {
    let offset = FixedOffset::east_opt(8 * 3600).unwrap();
    value.with_timezone(&offset).date_naive()
}

fn hash_short(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digest
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn idempotency_key(headers: &HeaderMap, body: &Value) -> Result<String> {
    if let Some(value) = headers.get("idempotency-key")
        && let Ok(text) = value.to_str()
        && !text.trim().is_empty()
    {
        return Ok(text.trim().chars().take(160).collect());
    }
    if let Some(value) = string_field(body, "idempotency_key") {
        return Ok(value.chars().take(160).collect());
    }
    Err(bad("请提供 Idempotency-Key，避免重复提交"))
}

fn validate_currency(value: &str) -> Result<String> {
    let value = value.trim().to_uppercase();
    if value.len() == 3 && value.chars().all(|c| c.is_ascii_uppercase()) {
        Ok(value)
    } else {
        Err(bad("币种应为三个大写字母"))
    }
}

async fn project_settings_row(
    tx: &mut Tx,
    project_id: Uuid,
) -> Result<
    Option<(
        String,
        Option<String>,
        Option<String>,
        String,
        String,
        String,
        i32,
    )>,
> {
    Ok(sqlx::query_as(
        "SELECT delivery_unit,completion_flow_key,completion_range_key,completion_scope,currency,work_calendar,revision
         FROM cost_project_settings WHERE project_id=$1",
    )
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn effective_currency(
    tx: &mut Tx,
    project_id: Uuid,
    requested: Option<&str>,
) -> Result<String> {
    if let Some(value) = requested.filter(|value| !value.trim().is_empty()) {
        return validate_currency(value);
    }
    let stored: Option<String> =
        sqlx::query_scalar("SELECT currency FROM cost_project_settings WHERE project_id=$1")
            .bind(project_id)
            .fetch_optional(&mut **tx)
            .await?
            .flatten();
    Ok(stored.unwrap_or_else(|| "CNY".to_owned()))
}

fn project_fields(loaded: &Loaded) -> (String, String, bool, String) {
    (
        loaded.row.name.clone(),
        loaded.row.template_name.clone(),
        loaded.row.archived,
        loaded.role.clone(),
    )
}

// ---------------------------------------------------------------------------
// Portfolio overview and rates
// ---------------------------------------------------------------------------

#[utoipa::path(operation_id = "cost_overview", get, path = "/costs/overview", params(CostPeriodQuery),
    responses((status=200, body=Value), (status=403)))]
async fn global_overview(mut a: Auth, Query(query): Query<CostPeriodQuery>) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let tenant_scope = a.admin || has_perm(&a, "cost.manage");
    let rows: Vec<ProjectCost> = sqlx::query_as(
        "SELECT p.id,p.name,p.template_name,p.archived,
           COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) AS role
         FROM projects p LEFT JOIN project_members pm
           ON pm.project_id=p.id AND pm.membership_id=$1
         WHERE COALESCE(pm.role, CASE WHEN $2 THEN 'owner' END) IS NOT NULL
         ORDER BY p.updated_at DESC,p.id",
    )
    .bind(a.member)
    .bind(tenant_scope)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut projects = Vec::new();
    let mut total = 0.0_f64;
    let mut previous_total = 0.0_f64;
    let mut delivered = 0_i64;
    let mut previous_delivered = 0_i64;
    let mut category_totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut currency_used = String::new();
    let mut first_period = Value::Null;
    let mut alerts = Vec::new();
    let mut pending_total = 0.0_f64;
    let mut gap_total = 0_i64;
    for row in rows {
        let overview = analysis::project_overview(&mut a.tx, row.id, &query).await?;
        currency_used = overview["currency"].as_str().unwrap_or("CNY").to_owned();
        if first_period.is_null() {
            first_period = overview["period"].clone();
        }
        let metrics = &overview["metrics"];
        let amount = metrics["total"].as_f64().unwrap_or(0.0);
        let previous = metrics["previous_total"].as_f64().unwrap_or(0.0);
        total += amount;
        previous_total += previous;
        delivered += metrics["delivered"].as_i64().unwrap_or(0);
        previous_delivered += metrics["previous_delivered"].as_i64().unwrap_or(0);
        let gaps = overview["data_quality"]["gap_count"].as_i64().unwrap_or(0);
        gap_total += gaps;
        pending_total += overview["data_quality"]["pending_amount"]
            .as_f64()
            .unwrap_or(0.0);
        for category in overview["categories"].as_array().into_iter().flatten() {
            let key = category["key"].as_str().unwrap_or("other").to_owned();
            *category_totals.entry(key).or_default() += category["amount"].as_f64().unwrap_or(0.0);
        }
        let suggestion_count = overview["suggestions"].as_array().map_or(0, Vec::len) as i64;
        let project_name = row.name.clone();
        let item = json!({
            "id":row.id,
            "name":row.name,
            "template_name":row.template_name,
            "archived":row.archived,
            "role":row.role,
            "total":amount,
            "previous_total":previous,
            "delta":round6(amount-previous),
            "delta_pct":pct(amount,previous),
            "delivered":metrics["delivered"],
            "previous_delivered":metrics["previous_delivered"],
            "unit_cost":metrics["unit_cost"],
            "previous_unit_cost":metrics["previous_unit_cost"],
            "unit_delta_pct":metrics["unit_delta_pct"],
            "in_progress":metrics["in_progress"],
            "data_quality":overview["data_quality"].clone(),
            "gap_count":gaps,
            "suggestion_count":suggestion_count,
            "improvement_summary":overview["improvement_summary"].clone(),
        });
        projects.push(item);
        // "投入增长最多" first, then delivery risk.
        if !row.archived && amount > previous && (amount - previous) > 0.0 {
            alerts.push(json!({
                "project_id":row.id,
                "project_name":project_name,
                "kind":"cost_growth",
                "message":format!("投入比上期增加 {:.0}", amount-previous)
            }));
        }
    }
    projects.sort_by(|a, b| {
        b["delta"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&a["delta"].as_f64().unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let (unallocated_visible, unallocated) = if has_perm(&a, "cost.manage") {
        let amount = analysis::tenant_unallocated(&mut a.tx, &currency_used, &query).await?;
        (true, amount)
    } else {
        (false, Value::Null)
    };
    let categories: Vec<Value> = CATEGORY_LABELS
        .iter()
        .map(|(key, label)| json!({"key":key,"label":label,"amount":round6(*category_totals.get(*key).unwrap_or(&0.0))}))
        .collect();
    Ok(Json(json!({
        "generated_at":Utc::now(),
        "currency":if currency_used.is_empty(){"CNY"}else{&currency_used},
        "period":first_period,
        "project_count":projects.len(),
        "total":round6(total),
        "previous_total":round6(previous_total),
        "delta":round6(total-previous_total),
        "delta_pct":pct(total,previous_total),
        "delivered":delivered,
        "previous_delivered":previous_delivered,
        "unit_cost":if delivered>0 {Some(round6(total/delivered as f64))} else {None},
        "previous_unit_cost":if previous_delivered>0 {Some(round6(previous_total/previous_delivered as f64))} else {None},
        "categories":categories,
        "projects":projects,
        "alerts":alerts,
        "data_quality":{"gap_count":gap_total,"pending_amount":round6(pending_total),"complete":gap_total==0},
        "unallocated":{"visible":unallocated_visible,"amount":unallocated},
    })))
}

fn pct(current: f64, previous: f64) -> Option<f64> {
    if previous.abs() < 0.000001 {
        None
    } else {
        Some(round6((current - previous) / previous * 100.0))
    }
}

#[utoipa::path(operation_id = "cost_reminders", get, path = "/costs/reminders",
    responses((status=200, body=Value), (status=403)))]
async fn cost_reminders(mut a: Auth) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let admin_like = a.admin || has_perm(&a, "cost.manage");
    let value = analysis::reminders(&mut a.tx, a.member, admin_like).await?;
    Ok(Json(value))
}

#[derive(Deserialize, Clone, Debug, IntoParams, Default)]
#[into_params(parameter_in = Query)]
struct CostNotificationQuery {
    unread: Option<bool>,
    limit: Option<i64>,
}

#[utoipa::path(operation_id = "cost_notifications", get, path = "/costs/notifications",
    params(CostNotificationQuery), responses((status=200, body=Value), (status=403)))]
async fn cost_notifications(
    mut a: Auth,
    Query(query): Query<CostNotificationQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let limit = clamped_limit(query.limit, 100, 500);
    let value = notify::list_notifications(&mut a.tx, a.member, query.unread, limit).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "cost_notification_read", post,
    path = "/costs/notifications/{id}/read",
    responses((status=200, body=Value), (status=403), (status=404)))]
async fn read_cost_notification(mut a: Auth, AxumPath(id): AxumPath<Uuid>) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let updated: Option<Uuid> = sqlx::query_scalar(
        "UPDATE cost_notifications SET read_at=COALESCE(read_at,now()),updated_at=now()
         WHERE membership_id=$1 AND id=$2 RETURNING id",
    )
    .bind(a.member)
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    if updated.is_none() {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "通知不存在"));
    }
    a.finish_audit("cost.notification.read", id).await?;
    Ok(Json(json!({"id":id,"read":true})))
}

#[utoipa::path(operation_id = "cost_notification_read_all", post,
    path = "/costs/notifications/read-all",
    responses((status=200, body=Value), (status=403)))]
async fn read_all_cost_notifications(mut a: Auth) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let updated = sqlx::query(
        "UPDATE cost_notifications SET read_at=COALESCE(read_at,now()),updated_at=now()
         WHERE membership_id=$1 AND read_at IS NULL",
    )
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    let member = a.member;
    a.finish_audit("cost.notification.read_all", member).await?;
    Ok(Json(json!({"updated":updated})))
}

#[derive(Serialize, FromRow)]
struct RateRow {
    id: Uuid,
    kind: String,
    rate_key: String,
    name: String,
    unit: String,
    currency: String,
    price: f64,
    effective_from: DateTime<Utc>,
    effective_to: Option<DateTime<Utc>>,
    version: i32,
    note: String,
    created_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "cost_rates", get, path = "/costs/rates",
    responses((status=200, body=Value), (status=403)))]
async fn rates(mut a: Auth) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let rows: Vec<RateRow> = sqlx::query_as(
        "SELECT id,kind,rate_key,name,unit,currency,price::float8 AS price,effective_from,effective_to,
                version,note,created_at
         FROM cost_rates ORDER BY kind,rate_key,currency,effective_from DESC,version DESC",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    let rates: Vec<Value> = rows
        .into_iter()
        .map(|row| json!({
            "id":row.id,"kind":row.kind,"rate_key":row.rate_key,"name":row.name,"unit":row.unit,
            "currency":row.currency,"price":row.price,"effective_from":row.effective_from,
            "effective_to":row.effective_to,"version":row.version,"note":row.note,"created_at":row.created_at
        }))
        .collect();
    Ok(Json(json!({"rates":rates})))
}

#[utoipa::path(operation_id = "cost_rate_create", post, path = "/costs/rates", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=422)))]
async fn create_rate(mut a: Auth, Json(body): Json<Value>) -> Result<Json<Value>> {
    a = a.require("cost").await?.require("cost.manage").await?;
    let kind = required_string(&body, "kind", "请选择费率类型")?;
    if kind.starts_with("model_") {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "use_model_pricing",
            "模型计价请在「智能体中心 → 模型管理 → 模型价格」中维护",
        ));
    }
    if kind == "resource" {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "use_resource_pricing",
            "资源成本请在「资源与节点」中为每个资源池单独设置",
        ));
    }
    if kind == "labor" {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "use_user_management",
            "人工成本请在「用户管理」中为每位成员单独设置",
        ));
    }
    let kind = match kind.as_str() {
        "storage" | "network" => kind,
        _ => return Err(bad("该费率类型不在成本配置中维护")),
    };
    let rate_key = required_string(&body, "rate_key", "请填写费率对象")?;
    let name = required_string(&body, "name", "请填写费率名称")?;
    let unit = string_field(&body, "unit").unwrap_or_else(|| match kind.as_str() {
        "labor" => "小时".into(),
        "model_input" | "model_cached_input" | "model_output" => "百万 tokens".into(),
        "resource" => "小时".into(),
        _ => "GB·小时".into(),
    });
    let currency = validate_currency(&required_string(&body, "currency", "请填写币种")?)?;
    let price = json_number(body.get("price"))?.ok_or_else(|| bad("请填写单价"))?;
    if price < 0.0 {
        return Err(bad("单价不能为负数"));
    }
    let effective_from =
        parse_datetime(body.get("effective_from"), "生效时间格式不正确")?.unwrap_or_else(Utc::now);
    let effective_to = parse_datetime(body.get("effective_to"), "失效时间格式不正确")?;
    if effective_to.is_some_and(|to| to <= effective_from) {
        return Err(bad("失效时间必须晚于生效时间"));
    }
    let overlap: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cost_rates WHERE kind=$1 AND rate_key=$2 AND currency=$3
           AND effective_from < COALESCE($5, 'infinity'::timestamptz)
           AND COALESCE(effective_to, 'infinity'::timestamptz) > $4",
    )
    .bind(&kind)
    .bind(&rate_key)
    .bind(&currency)
    .bind(effective_from)
    .bind(effective_to)
    .fetch_one(&mut *a.tx)
    .await?;
    if overlap > 0 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "rate_overlap",
            "同一对象和币种的费率生效区间重叠，请先结束旧版本",
        ));
    }
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version),0)+1 FROM cost_rates WHERE kind=$1 AND rate_key=$2 AND currency=$3",
    )
    .bind(&kind)
    .bind(&rate_key)
    .bind(&currency)
    .fetch_one(&mut *a.tx)
    .await?;
    let note = string_field(&body, "note").unwrap_or_default();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_rates(tenant_id,kind,rate_key,name,unit,currency,price,effective_from,effective_to,version,note,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
    )
    .bind(&kind)
    .bind(&rate_key)
    .bind(&name)
    .bind(&unit)
    .bind(&currency)
    .bind(round6(price))
    .bind(effective_from)
    .bind(effective_to)
    .bind(version)
    .bind(&note)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish_audit("cost.rate.create", format!("rate:{id}"))
        .await?;
    Ok(Json(json!({"id":id,"version":version})))
}

// ---------------------------------------------------------------------------
// Project settings
// ---------------------------------------------------------------------------

#[utoipa::path(operation_id = "cost_settings", get, path = "/projects/{id}/costs/settings",
    responses((status=200, body=Value), (status=404)))]
async fn get_settings(mut a: Auth, AxumPath(project): AxumPath<Uuid>) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    let row = project_settings_row(&mut a.tx, project).await?;
    let value = if let Some((unit, flow, range, scope, currency, calendar, revision)) = row {
        json!({
            "configured":true,"delivery_unit":unit,"completion_flow_key":flow,
            "completion_range_key":range,"completion_scope":scope,"currency":currency,
            "work_calendar":calendar,"hours_source":"reported","revision":revision
        })
    } else {
        json!({
            "configured":false,"delivery_unit":"需求","completion_flow_key":Value::Null,
            "completion_range_key":Value::Null,"completion_scope":"effective_instance",
            "currency":"CNY","work_calendar":"Asia/Shanghai","hours_source":"reported","revision":0
        })
    };
    let mut value = value;
    value["project_id"] = json!(project);
    attention::recommend(&loaded, &mut value);
    let visible = attention::readable_views(&mut a, project).await?;
    value["views"] = json!(
        loaded
            .def
            .views
            .iter()
            .filter(|v| visible.contains(&v.key))
            .map(|v| json!({"key":v.key,"name":v.name}))
            .collect::<Vec<_>>()
    );
    value["project_name"] = json!(loaded.row.name);
    value["archived"] = json!(loaded.row.archived);
    value["role"] = json!(loaded.role);
    value["can_manage"] = json!(can_manage(&a, &loaded) && !loaded.row.archived);
    Ok(Json(value))
}

#[utoipa::path(operation_id = "cost_settings_update", put, path = "/projects/{id}/costs/settings", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=409), (status=422)))]
async fn put_settings(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let unit = required_string(&body, "delivery_unit", "请填写交付单位")?;
    if unit.chars().count() > 24 {
        return Err(bad("交付单位最多 24 个字符"));
    }
    let currency = validate_currency(&required_string(&body, "currency", "请填写币种")?)?;
    let flow = string_field(&body, "completion_flow_key");
    let range = string_field(&body, "completion_range_key");
    if let Some(key) = &flow {
        let flow = loaded
            .def
            .flows
            .iter()
            .find(|f| f.key == *key)
            .ok_or_else(|| bad("请选择当前项目的流程"))?;
        if range
            .as_ref()
            .is_some_and(|k| k != "full" && !flow.ranges.iter().any(|r| r.key == *k))
        {
            return Err(bad("请选择当前流程的有效范围"));
        }
    } else if range.is_some() {
        return Err(bad("请先选择流程"));
    }
    let scope =
        string_field(&body, "completion_scope").unwrap_or_else(|| "effective_instance".into());
    if !matches!(
        scope.as_str(),
        "effective_instance" | "record_instance" | "manual"
    ) {
        return Err(bad("完成条件范围不正确"));
    }
    let expected = body.get("revision").and_then(Value::as_i64).unwrap_or(0);
    let current: Option<i32> = sqlx::query_scalar(
        "SELECT revision FROM cost_project_settings WHERE project_id=$1 FOR UPDATE",
    )
    .bind(project)
    .fetch_optional(&mut *a.tx)
    .await?
    .flatten();
    let actual = current.unwrap_or(0) as i64;
    if actual != expected {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "revision_conflict",
            "设置已被其他请求更新，请刷新后重试",
            json!({"revision":actual}),
        ));
    }
    let revision = actual as i32 + 1;
    sqlx::query(
        "INSERT INTO cost_project_settings(tenant_id,project_id,delivery_unit,completion_flow_key,
           completion_range_key,completion_scope,currency,revision,updated_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8)
         ON CONFLICT(tenant_id,project_id) DO UPDATE SET delivery_unit=EXCLUDED.delivery_unit,
           completion_flow_key=EXCLUDED.completion_flow_key,completion_range_key=EXCLUDED.completion_range_key,
           completion_scope=EXCLUDED.completion_scope,currency=EXCLUDED.currency,
           revision=EXCLUDED.revision,updated_by=EXCLUDED.updated_by,updated_at=now()",
    )
    .bind(project)
    .bind(&unit)
    .bind(&flow)
    .bind(&range)
    .bind(&scope)
    .bind(&currency)
    .bind(revision)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish_audit("cost.settings.update", format!("project:{project}"))
        .await?;
    Ok(Json(
        json!({"project_id":project,"revision":revision,"currency":currency,"configured":true}),
    ))
}

#[derive(Serialize, FromRow)]
struct BudgetView {
    id: Uuid,
    name: String,
    amount: f64,
    currency: String,
    category: Option<String>,
    include_labor: bool,
    period_start: NaiveDate,
    period_end: NaiveDate,
    created_at: DateTime<Utc>,
}

#[utoipa::path(operation_id = "project_cost_budgets", get, path = "/projects/{id}/costs/budgets",
    responses((status=200, body=Value), (status=404)))]
async fn budgets(mut a: Auth, AxumPath(project): AxumPath<Uuid>) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let rows: Vec<BudgetView> = sqlx::query_as(
        "SELECT id,name,amount::float8 AS amount,currency,category,include_labor,period_start,period_end,created_at
         FROM cost_budgets WHERE project_id=$1 ORDER BY period_start DESC,created_at",
    )
    .bind(project)
    .fetch_all(&mut *a.tx)
    .await?;
    let rows: Vec<Value> = rows
        .into_iter()
        .map(|budget| json!({
            "id":budget.id,"name":budget.name,"amount":budget.amount,"currency":budget.currency,
            "category":budget.category,"include_labor":budget.include_labor,
            "period_start":budget.period_start,"period_end":budget.period_end,"created_at":budget.created_at
        }))
        .collect();
    Ok(Json(json!({"budgets":rows})))
}

#[utoipa::path(operation_id = "project_cost_budget_create", post, path = "/projects/{id}/costs/budgets",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=409), (status=422)))]
async fn create_budget(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let name = required_string(&body, "name", "请填写预算名称")?;
    if name.chars().count() > 120 {
        return Err(bad("预算名称最多 120 个字符"));
    }
    let amount = json_number(body.get("amount"))?.ok_or_else(|| bad("请填写预算金额"))?;
    if amount <= 0.0 {
        return Err(bad("预算金额必须大于零"));
    }
    let currency = validate_currency(&required_string(&body, "currency", "请填写预算币种")?)?;
    let category = string_field(&body, "category");
    if let Some(value) = category.as_deref()
        && !matches!(
            value,
            "labor" | "model" | "compute" | "storage" | "network" | "other"
        )
    {
        return Err(bad("预算费用类别不正确"));
    }
    let include_labor = body
        .get("include_labor")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if category.as_deref() == Some("labor") && !include_labor {
        return Err(bad("人工类别预算不能同时排除人工折算"));
    }
    let period_start = parse_date(body.get("period_start"), "预算开始日期格式不正确")?
        .ok_or_else(|| bad("请填写预算开始日期"))?;
    let period_end = parse_date(body.get("period_end"), "预算结束日期格式不正确")?
        .ok_or_else(|| bad("请填写预算结束日期"))?;
    if period_end < period_start {
        return Err(bad("预算结束日期不能早于开始日期"));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_budgets(tenant_id,project_id,name,amount,currency,category,include_labor,
           period_start,period_end,created_by)
         VALUES(current_tenant(),$1,$2,$3::numeric,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(project)
    .bind(&name)
    .bind(round6(amount).to_string())
    .bind(&currency)
    .bind(&category)
    .bind(include_labor)
    .bind(period_start)
    .bind(period_end)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish_audit("cost.budget.create", format!("budget:{id}"))
        .await?;
    Ok(Json(
        json!({"id":id,"project_id":project,"name":name,"amount":round6(amount),"currency":currency,"include_labor":include_labor}),
    ))
}

#[utoipa::path(operation_id = "project_cost_budget_delete", delete,
    path = "/projects/{id}/costs/budgets/{budget_id}",
    responses((status=200, body=Value), (status=403), (status=404)))]
async fn delete_budget(
    mut a: Auth,
    AxumPath((project, budget_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let deleted: Option<Uuid> =
        sqlx::query_scalar("DELETE FROM cost_budgets WHERE project_id=$1 AND id=$2 RETURNING id")
            .bind(project)
            .bind(budget_id)
            .fetch_optional(&mut *a.tx)
            .await?;
    if deleted.is_none() {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "预算不存在"));
    }
    a.finish_audit("cost.budget.delete", format!("budget:{budget_id}"))
        .await?;
    Ok(Json(json!({"deleted":true,"id":budget_id})))
}

fn csv_cell(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_owned()
    }
}

fn export_status_label(status: &str) -> &'static str {
    match status {
        "verified" => "账单已核对",
        "usage" => "按用量计价",
        "estimated" => "估算",
        "unreconciled" => "待核对",
        "free" => "已确认免费",
        "labor_imputed" => "人工折算",
        _ => "未知",
    }
}

#[utoipa::path(operation_id = "project_cost_export", get, path = "/projects/{id}/costs/export",
    params(("id"=Uuid, Path,), CostPeriodQuery),
    responses((status=200, description="CSV 文件"), (status=403), (status=404)))]
async fn export_costs(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<CostPeriodQuery>,
) -> Result<axum::response::Response> {
    a = a.require("cost").await?.require("cost.export").await?;
    load_for_cost(&mut a, project).await?;
    let value = analysis::entries(
        &mut a.tx,
        project,
        query.from,
        query.to,
        query.batch_id,
        query.currency.as_deref(),
        None,
        None,
        None,
        i64::MAX / 2,
    )
    .await?;
    let currency = value["currency"].as_str().unwrap_or("CNY").to_owned();
    let rows = value["entries"].as_array().cloned().unwrap_or_default();
    let mut csv = String::from(
        "\u{feff}日期,类别,状态,说明,数量,单位,单价,金额,币种,发生时间,来源系统,来源单号,分摊份额,记录,实例,节点,批次\n",
    );
    for row in &rows {
        let fields = [
            row["date"].as_str().unwrap_or("").to_owned(),
            row["category_label"].as_str().unwrap_or("").to_owned(),
            export_status_label(row["status"].as_str().unwrap_or("")).to_owned(),
            row["description"].as_str().unwrap_or("").to_owned(),
            row["quantity"]
                .as_f64()
                .map(|value| value.to_string())
                .unwrap_or_default(),
            row["unit"].as_str().unwrap_or("").to_owned(),
            row["unit_price"]
                .as_f64()
                .map(|value| value.to_string())
                .unwrap_or_default(),
            row["amount"]
                .as_f64()
                .map(|value| value.to_string())
                .unwrap_or_default(),
            row["currency"].as_str().unwrap_or(&currency).to_owned(),
            row["occurred_at"].as_str().unwrap_or("").to_owned(),
            row["source_system"].as_str().unwrap_or("").to_owned(),
            row["source_line_id"].as_str().unwrap_or("").to_owned(),
            if row["allocated_share"] == true {
                "是".into()
            } else {
                "否".into()
            },
            row["record_id"].as_str().unwrap_or("").to_owned(),
            row["instance_id"].as_str().unwrap_or("").to_owned(),
            row["node_key"].as_str().unwrap_or("").to_owned(),
            row["batch_id"].as_str().unwrap_or("").to_owned(),
        ];
        csv.push_str(
            &fields
                .iter()
                .map(|field| csv_cell(field))
                .collect::<Vec<_>>()
                .join(","),
        );
        csv.push('\n');
    }
    a.finish_audit("cost.export", format!("project:{project}"))
        .await?;
    let disposition = format!("attachment; filename=\"costs-{project}.csv\"");
    let mut response = csv.into_response();
    response.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    response.headers_mut().insert(
        axum::http::header::CONTENT_DISPOSITION,
        axum::http::HeaderValue::from_str(&disposition).map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "导出文件名生成失败",
            )
        })?,
    );
    Ok(response)
}

#[utoipa::path(operation_id = "project_cost_trend_baselines", get,
    path = "/projects/{id}/costs/trend-baselines",
    responses((status=200, body=Value), (status=404)))]
async fn trend_baselines(mut a: Auth, AxumPath(project): AxumPath<Uuid>) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let rows: Vec<(String, String, String, f64, f64, i32, DateTime<Utc>)> = sqlx::query_as(
        "SELECT metric,node_key,currency,baseline::float8,threshold_pct::float8,min_samples,updated_at
         FROM cost_trend_baselines WHERE project_id=$1 ORDER BY metric,node_key,currency",
    )
    .bind(project)
    .fetch_all(&mut *a.tx)
    .await?;
    let rows: Vec<Value> = rows
        .into_iter()
        .map(
            |(metric, node_key, currency, baseline, threshold_pct, min_samples, updated_at)| {
                json!({
                    "metric":metric,"node_key":node_key,"currency":currency,"baseline":baseline,
                    "threshold_pct":threshold_pct,"min_samples":min_samples,"updated_at":updated_at
                })
            },
        )
        .collect();
    Ok(Json(json!({"baselines":rows})))
}

#[utoipa::path(operation_id = "project_cost_trend_baseline_upsert", put,
    path = "/projects/{id}/costs/trend-baselines", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=422)))]
async fn upsert_trend_baseline(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let metric = required_string(&body, "metric", "请选择趋势指标")?;
    if !matches!(metric.as_str(), "unit_cost" | "wait_median") {
        return Err(bad("趋势指标应为 unit_cost 或 wait_median"));
    }
    let node_key = string_field(&body, "node_key").unwrap_or_default();
    if node_key.chars().count() > 160 {
        return Err(bad("趋势节点标识过长"));
    }
    let currency = effective_currency(
        &mut a.tx,
        project,
        body.get("currency").and_then(Value::as_str),
    )
    .await?;
    let baseline = json_number(body.get("baseline"))?.ok_or_else(|| bad("请填写非零趋势基线"))?;
    if baseline <= 0.0 {
        return Err(bad("趋势提醒要求事先选定非零基线"));
    }
    let threshold_pct = json_number(body.get("threshold_pct"))?.unwrap_or(20.0);
    if !(0.0..=1000.0).contains(&threshold_pct) || threshold_pct <= 0.0 {
        return Err(bad("趋势阈值应在 0 到 1000 之间且大于零"));
    }
    let min_samples = body
        .get("min_samples")
        .and_then(Value::as_i64)
        .unwrap_or(10);
    if !(2..=10000).contains(&min_samples) {
        return Err(bad("最小样本量应在 2 到 10000 之间"));
    }
    let row: (String, String, String, f64, f64, i32, DateTime<Utc>) = sqlx::query_as(
        "INSERT INTO cost_trend_baselines(tenant_id,project_id,metric,node_key,currency,baseline,
           threshold_pct,min_samples,created_by,updated_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5::numeric,$6::numeric,$7,$8,$8)
         ON CONFLICT(tenant_id,project_id,metric,node_key,currency) DO UPDATE SET
           baseline=EXCLUDED.baseline,threshold_pct=EXCLUDED.threshold_pct,min_samples=EXCLUDED.min_samples,
           updated_by=EXCLUDED.updated_by,updated_at=now()
         RETURNING metric,node_key,currency,baseline::float8,threshold_pct::float8,min_samples,updated_at",
    )
    .bind(project)
    .bind(&metric)
    .bind(&node_key)
    .bind(&currency)
    .bind(round6(baseline).to_string())
    .bind(round6(threshold_pct).to_string())
    .bind(min_samples as i32)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish_audit("cost.trend_baseline.upsert", format!("project:{project}"))
        .await?;
    Ok(Json(json!({
        "metric":row.0,"node_key":row.1,"currency":row.2,"baseline":row.3,
        "threshold_pct":row.4,"min_samples":row.5,"updated_at":row.6
    })))
}

// ---------------------------------------------------------------------------
// Analysis read endpoints
// ---------------------------------------------------------------------------

#[utoipa::path(operation_id = "project_cost_overview", get, path = "/projects/{id}/costs/overview",
    params(("id"=Uuid, Path,), CostPeriodQuery), responses((status=200, body=Value), (status=404)))]
async fn project_overview(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<CostPeriodQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    let mut overview = analysis::project_overview(&mut a.tx, project, &query).await?;
    attention::recommend(&loaded, &mut overview["settings"]);
    let mut live = attention::live(
        &mut a,
        &loaded,
        &attention::AttentionQuery {
            batch_id: query.batch_id,
            ..Default::default()
        },
    )
    .await?;
    live.as_object_mut().unwrap().remove("items");
    overview["live"] = live;
    overview["project_id"] = json!(project);
    overview["project_name"] = json!(loaded.row.name);
    overview["archived"] = json!(loaded.row.archived);
    overview["role"] = json!(loaded.role);
    overview["can_manage"] = json!(can_manage(&a, &loaded) && !loaded.row.archived);
    Ok(Json(overview))
}

#[utoipa::path(operation_id = "project_cost_breakdown", get, path = "/projects/{id}/costs/breakdown",
    params(("id"=Uuid, Path,), BreakdownQuery), responses((status=200, body=Value), (status=404)))]
async fn breakdown(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<BreakdownQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let group_by = query.group_by.clone().unwrap_or_else(|| "category".into());
    if !matches!(
        group_by.as_str(),
        "category"
            | "batch"
            | "record"
            | "node"
            | "task"
            | "call"
            | "billing_line"
            | "status"
            | "period"
    ) {
        return Err(bad("不支持该下钻维度"));
    }
    let value = analysis::breakdown(
        &mut a.tx,
        project,
        query.from,
        query.to,
        query.batch_id,
        query.currency.as_deref(),
        &group_by,
        query.category.as_deref(),
        query.status.as_deref(),
    )
    .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_entries", get, path = "/projects/{id}/costs/entries",
    params(("id"=Uuid, Path,), EntryQuery), responses((status=200, body=Value), (status=404)))]
async fn entries(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<EntryQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let value = analysis::entries(
        &mut a.tx,
        project,
        query.from,
        query.to,
        query.batch_id,
        query.currency.as_deref(),
        query.category.as_deref(),
        query.status.as_deref(),
        query.record_id,
        clamped_limit(query.limit, 200, 1000),
    )
    .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_entry_create", post, path = "/projects/{id}/costs/entries",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=409), (status=422)))]
async fn create_entry(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let result = ingest::insert_entry(&mut a.tx, project, a.member, &body, true).await?;
    a.finish_audit("cost.entry.create", format!("project:{project}"))
        .await?;
    Ok(Json(result))
}

#[utoipa::path(operation_id = "project_cost_resource_utilization", get,
    path = "/projects/{id}/costs/resources/utilization", params(("id"=Uuid, Path,), CostPeriodQuery),
    responses((status=200, body=Value), (status=404)))]
async fn resource_utilization(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<CostPeriodQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let value = analysis::resource_utilization(&mut a.tx, project, &query).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_resource_samples_import", post,
    path = "/projects/{id}/costs/resources/samples", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=422)))]
async fn import_resource_samples(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let value = ingest::insert_resource_samples(&mut a.tx, project, a.member, &body).await?;
    a.finish_audit("cost.resource_samples.import", format!("project:{project}"))
        .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_entries_import", post, path = "/projects/{id}/costs/entries/import",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=422)))]
async fn import_entries(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let items = body
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("请提供 entries 数组"))?;
    if items.is_empty() || items.len() > 500 {
        return Err(bad("一次可导入 1 到 500 条费用"));
    }
    let mut inserted = 0_i64;
    let mut duplicates = 0_i64;
    let mut conflicts = 0_i64;
    let mut results = Vec::new();
    for item in items {
        let outcome = ingest::insert_entry(&mut a.tx, project, a.member, item, false).await?;
        if outcome["inserted"].as_bool().unwrap_or(false) {
            inserted += 1;
        } else if outcome["conflict"].as_bool().unwrap_or(false) {
            conflicts += 1;
        } else {
            duplicates += 1;
        }
        results.push(outcome);
    }
    a.finish_audit("cost.entry.import", format!("project:{project}"))
        .await?;
    Ok(Json(json!({
        "inserted":inserted,"duplicates":duplicates,"conflicts":conflicts,"results":results
    })))
}

#[utoipa::path(operation_id = "project_cost_allocate", post, path = "/projects/{id}/costs/entries/{entry_id}/allocate",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=409), (status=422)))]
async fn allocate_entry(
    mut a: Auth,
    AxumPath((project, entry_id)): AxumPath<(Uuid, Uuid)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?.require("cost.manage").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_archived_writable(&loaded)?;
    let result = ingest::allocate_entry(&mut a.tx, project, entry_id, a.member, &body).await?;
    a.finish_audit("cost.entry.allocate", format!("entry:{entry_id}"))
        .await?;
    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// Batches, delivery units and carryovers
// ---------------------------------------------------------------------------

#[utoipa::path(operation_id = "project_cost_batches", get, path = "/projects/{id}/costs/batches",
    params(("id"=Uuid, Path,), CostPeriodQuery), responses((status=200, body=Value), (status=404)))]
async fn batches(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<CostPeriodQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let value = analysis::batch_list(&mut a.tx, project, query.currency.as_deref()).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_batch_create", post, path = "/projects/{id}/costs/batches",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=422)))]
async fn create_batch(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let name = required_string(&body, "name", "请填写批次名称")?;
    let description = string_field(&body, "description").unwrap_or_default();
    let stage_item_id = uuid_field(&body, "stage_item_id")?;
    let group_key = string_field(&body, "group_key").unwrap_or_else(|| "all".into());
    let started_at =
        parse_datetime(body.get("started_at"), "批次开始时间格式不正确")?.unwrap_or_else(Utc::now);
    let completed_at = parse_datetime(body.get("completed_at"), "批次完成时间格式不正确")?;
    if completed_at.is_some_and(|end| end < started_at) {
        return Err(bad("结束时间不能早于批次开始时间"));
    }
    let status = if completed_at.is_some() {
        "closed"
    } else {
        "open"
    };
    if let Some(stage) = stage_item_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM plan_items WHERE project_id=$1 AND id=$2 AND item_type='stage' AND removed_at IS NULL)",
        )
        .bind(project)
        .bind(stage)
        .fetch_one(&mut *a.tx)
        .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "计划阶段不存在",
            ));
        }
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_batches(tenant_id,project_id,name,description,stage_item_id,group_key,started_at,completed_at,status,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(project)
    .bind(&name)
    .bind(&description)
    .bind(stage_item_id)
    .bind(&group_key)
    .bind(started_at)
    .bind(completed_at)
    .bind(status)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish_audit("cost.batch.create", format!("batch:{id}"))
        .await?;
    Ok(Json(
        json!({"id":id,"project_id":project,"name":name,"status":status,"started_at":started_at,"completed_at":completed_at}),
    ))
}

#[utoipa::path(operation_id = "project_cost_batch_update", patch, path = "/projects/{id}/costs/batches/{batch_id}",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=404), (status=422)))]
async fn patch_batch(
    mut a: Auth,
    AxumPath((project, batch_id)): AxumPath<(Uuid, Uuid)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let row: Option<(String, String, Option<DateTime<Utc>>, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT name,description,completed_at,status,stage_item_id FROM cost_batches WHERE project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(batch_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((name, description, mut completed_at, status, stage_item_id)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "交付批次不存在",
        ));
    };
    let name = string_field(&body, "name").unwrap_or(name);
    let description = string_field(&body, "description").unwrap_or(description);
    if body.get("completed_at").is_some() {
        completed_at = parse_datetime(body.get("completed_at"), "批次完成时间格式不正确")?;
    }
    let stage_item_id = if let Some(stage) = uuid_field(&body, "stage_item_id")? {
        if stage_item_id.is_some() || status != "open" {
            return Err(bad("仅未绑定阶段的进行中批次可关联计划"));
        }
        a = a.require("projects").await?;
        let business = load_project(&mut a.tx, a.member, a.admin, project)
            .await?
            .ok_or_else(|| bad("无权查看交付清单"))?;
        if !crate::modules::delivery::batches(&mut a.tx, &business)
            .await?
            .iter()
            .any(|s| s.stage_id == stage && !s.partial)
        {
            return Err(bad("阶段不存在或清单不完整"));
        }
        let occupied: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM cost_delivery_units WHERE project_id=$1 AND batch_id=$2)",
        )
        .bind(project)
        .bind(batch_id)
        .fetch_one(&mut *a.tx)
        .await?;
        if occupied {
            return Err(bad("已有登记成果，请另建批次关联计划"));
        }
        Some(stage)
    } else {
        stage_item_id
    };
    let status = match string_field(&body, "action")
        .or_else(|| string_field(&body, "status"))
        .as_deref()
    {
        Some("close") | Some("closed") => "closed",
        Some("reopen") | Some("open") => "open",
        _ => status.as_str(),
    };
    if status == "closed" && completed_at.is_none() {
        return Err(bad("关闭批次前请确认完成时间"));
    }
    if status == "closed" {
        let blocked:bool=sqlx::query_scalar("SELECT $3<started_at OR EXISTS(SELECT FROM cost_delivery_units WHERE batch_id=$2 AND state='in_progress') FROM cost_batches WHERE project_id=$1 AND id=$2").bind(project).bind(batch_id).bind(completed_at).fetch_one(&mut *a.tx).await?;
        if blocked {
            return Err(bad("请核对结束时间并处理在制成果"));
        }
    }
    if status == "open" {
        completed_at = None;
    }
    sqlx::query(
        "UPDATE cost_batches SET name=$2,description=$3,completed_at=$4,status=$5,stage_item_id=$7,updated_at=now()
         WHERE project_id=$1 AND id=$6",
    )
    .bind(project)
    .bind(&name)
    .bind(&description)
    .bind(completed_at)
    .bind(status)
    .bind(batch_id).bind(stage_item_id)
    .execute(&mut *a.tx)
    .await?;
    a.finish_audit("cost.batch.update", format!("batch:{batch_id}"))
        .await?;
    Ok(Json(
        json!({"id":batch_id,"project_id":project,"name":name,"description":description,"completed_at":completed_at,"status":status,"stage_item_id":stage_item_id}),
    ))
}

#[utoipa::path(operation_id = "project_cost_batch_sync", post, path = "/projects/{id}/costs/batches/{batch_id}/sync",
    responses((status=200, body=Value), (status=403), (status=404), (status=422)))]
async fn sync_batch(
    headers: HeaderMap,
    mut a: Auth,
    AxumPath((project, batch_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    a = a.require("projects").await?;
    let business = load_project(&mut a.tx, a.member, a.admin, project)
        .await?
        .ok_or_else(|| bad("无权查看交付清单"))?;
    let version = headers
        .get("if-match")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim_matches('"'));
    let value = ingest::sync_plan_units(&mut a.tx, &business, batch_id, version).await?;
    a.finish_audit("cost.batch.sync", format!("batch:{batch_id}"))
        .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_unit_add", post, path = "/projects/{id}/costs/batches/{batch_id}/units",
    request_body=Value, responses((status=200, body=Value), (status=409), (status=422)))]
async fn add_unit(
    mut a: Auth,
    AxumPath((project, batch_id)): AxumPath<(Uuid, Uuid)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    if let Some(record) = uuid_field(&body, "record_id")? {
        let views = attention::readable_views(&mut a, project).await?;
        let revision:Option<i32>=sqlx::query_scalar("SELECT revision FROM records WHERE id=$1 AND project_id=$2 AND deleted_at IS NULL AND view_key=ANY($3) FOR SHARE").bind(record).bind(project).bind(views).fetch_optional(&mut *a.tx).await?;
        let revision = revision.ok_or_else(|| bad("记录不存在或不可见"))?;
        if body
            .get("record_revision")
            .and_then(Value::as_i64)
            .is_some_and(|v| v != i64::from(revision))
        {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "revision_conflict",
                "记录已更新，请刷新后重新确认",
            ));
        }
    }
    let result = ingest::add_delivery_unit(&mut a.tx, project, batch_id, &body).await?;
    a.finish_audit("cost.unit.add", format!("batch:{batch_id}"))
        .await?;
    Ok(Json(result))
}

#[utoipa::path(operation_id = "project_cost_carryover", post, path = "/projects/{id}/costs/carryovers",
    request_body=Value, responses((status=200, body=Value), (status=409), (status=422)))]
async fn carryover(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let record_id = uuid_field(&body, "record_id")?.ok_or_else(|| bad("请选择结转记录"))?;
    let from_batch_id = uuid_field(&body, "from_batch_id")?.ok_or_else(|| bad("请选择转出批次"))?;
    let to_batch_id = uuid_field(&body, "to_batch_id")?.ok_or_else(|| bad("请选择转入批次"))?;
    if from_batch_id == to_batch_id {
        return Err(bad("转出与转入批次不能相同"));
    }
    let transferred_at =
        parse_datetime(body.get("transferred_at"), "结转时间格式不正确")?.unwrap_or_else(Utc::now);
    let voucher_ref = required_string(&body, "voucher_ref", "请填写结转凭证")?;
    let currency = validate_currency(&required_string(&body, "currency", "请填写币种")?)?;
    let cumulative_amount = json_number(body.get("cumulative_amount"))?
        .ok_or_else(|| bad("请填写截至转出时的累计投入"))?;
    if cumulative_amount < 0.0 || from_batch_id == to_batch_id {
        return Err(bad("累计投入不能为负数"));
    }
    let record_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM records WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL)",
    )
    .bind(project)
    .bind(record_id)
    .fetch_one(&mut *a.tx)
    .await?;
    if !record_exists {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "记录不存在"));
    }
    for batch in [from_batch_id, to_batch_id] {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM cost_batches WHERE project_id=$1 AND id=$2)",
        )
        .bind(project)
        .bind(batch)
        .fetch_one(&mut *a.tx)
        .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "交付批次不存在",
            ));
        }
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_carryovers(tenant_id,project_id,record_id,from_batch_id,to_batch_id,
           transferred_at,cumulative_amount,currency,voucher_ref,approved_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(project)
    .bind(record_id)
    .bind(from_batch_id)
    .bind(to_batch_id)
    .bind(transferred_at)
    .bind(round6(cumulative_amount))
    .bind(&currency)
    .bind(&voucher_ref)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish_audit("cost.carryover.create", format!("record:{record_id}"))
        .await?;
    Ok(Json(
        json!({"id":id,"record_id":record_id,"from_batch_id":from_batch_id,"to_batch_id":to_batch_id,"cumulative_amount":round6(cumulative_amount),"currency":currency}),
    ))
}

// ---------------------------------------------------------------------------
// Time entries
// ---------------------------------------------------------------------------

#[utoipa::path(operation_id = "project_cost_time", get, path = "/projects/{id}/costs/time-entries",
    params(("id"=Uuid, Path,), TimeQuery), responses((status=200, body=Value), (status=404)))]
async fn time_entries(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<TimeQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    let see_all = can_manage(&a, &loaded);
    let value = analysis::time_entries(
        &mut a.tx,
        project,
        a.member,
        see_all && !query.mine.unwrap_or(false),
        query.from,
        query.to,
        query.batch_id,
        query.status.as_deref(),
        query.task_id,
        clamped_limit(query.limit, 200, 1000),
    )
    .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_time_submit", post, path = "/projects/{id}/costs/time-entries",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=422)))]
async fn submit_time(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_archived_writable(&loaded)?;
    let result =
        ingest::insert_time_entry(&mut a.tx, project, a.member, a.member, &body, false).await?;
    a.finish_audit("cost.time.submit", format!("project:{project}"))
        .await?;
    Ok(Json(result))
}

#[utoipa::path(operation_id = "project_cost_time_import", post, path = "/projects/{id}/costs/time-entries/import",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=422)))]
async fn import_time(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let items = body
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("请提供 entries 数组"))?;
    if items.is_empty() || items.len() > 500 {
        return Err(bad("一次可导入 1 到 500 条工时"));
    }
    let mut inserted = 0_i64;
    let mut duplicates = 0_i64;
    let mut needs_review = 0_i64;
    let mut results = Vec::new();
    for item in items {
        let outcome = ingest::import_time_entry(&mut a.tx, project, a.member, item).await?;
        if outcome["inserted"].as_bool().unwrap_or(false) {
            inserted += 1;
            if outcome["needs_review"].as_bool().unwrap_or(false) {
                needs_review += 1;
            }
        } else {
            duplicates += 1;
        }
        results.push(outcome);
    }
    a.finish_audit("cost.time.import", format!("project:{project}"))
        .await?;
    Ok(Json(
        json!({"inserted":inserted,"duplicates":duplicates,"needs_review":needs_review,"results":results}),
    ))
}

#[utoipa::path(operation_id = "project_cost_time_confirm", post, path = "/projects/{id}/costs/time-entries/{entry_id}/confirm",
    responses((status=200, body=Value), (status=403), (status=404), (status=409)))]
async fn confirm_time(
    mut a: Auth,
    AxumPath((project, entry_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let value = ingest::confirm_time(&mut a.tx, project, entry_id, a.member).await?;
    a.finish_audit("cost.time.confirm", format!("time:{entry_id}"))
        .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_time_correct", post, path = "/projects/{id}/costs/time-entries/{entry_id}/correct",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=404), (status=409), (status=422)))]
async fn correct_time(
    mut a: Auth,
    AxumPath((project, entry_id)): AxumPath<(Uuid, Uuid)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let value = ingest::correct_time(&mut a.tx, project, entry_id, a.member, &body).await?;
    a.finish_audit("cost.time.correct", format!("time:{entry_id}"))
        .await?;
    Ok(Json(value))
}

// ---------------------------------------------------------------------------
// Suggestions, improvements and reviews
// ---------------------------------------------------------------------------

#[utoipa::path(operation_id = "project_cost_suggestions", get, path = "/projects/{id}/costs/suggestions",
    params(("id"=Uuid, Path,), CostPeriodQuery), responses((status=200, body=Value), (status=404)))]
async fn suggestions(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<CostPeriodQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let currency = effective_currency(&mut a.tx, project, query.currency.as_deref()).await?;
    let items = analysis::suggestions(&mut a.tx, project, &currency, &query, false).await?;
    Ok(Json(json!({"currency":currency,"suggestions":items})))
}

#[utoipa::path(operation_id = "project_cost_suggestion_disposition", post,
    path = "/projects/{id}/costs/suggestions/{signal_key}/disposition", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=422)))]
async fn disposition(
    mut a: Auth,
    AxumPath((project, signal_key)): AxumPath<(Uuid, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    let state = required_string(&body, "state", "请选择暂缓或原因不符")?;
    if !matches!(state.as_str(), "deferred" | "rejected") {
        return Err(bad("处置状态不正确"));
    }
    let reason = string_field(&body, "reason").unwrap_or_default();
    let defer_until = parse_date(body.get("defer_until"), "暂缓日期格式不正确")?;
    sqlx::query(
        "INSERT INTO cost_signal_dispositions(tenant_id,project_id,signal_key,state,reason,defer_until,updated_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)
         ON CONFLICT(tenant_id,project_id,signal_key) DO UPDATE SET state=EXCLUDED.state,reason=EXCLUDED.reason,
           defer_until=EXCLUDED.defer_until,updated_by=EXCLUDED.updated_by,updated_at=now()",
    )
    .bind(project)
    .bind(&signal_key)
    .bind(&state)
    .bind(&reason)
    .bind(defer_until)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish_audit(
        "cost.suggestion.disposition",
        format!("signal:{signal_key}"),
    )
    .await?;
    Ok(Json(
        json!({"signal_key":signal_key,"state":state,"defer_until":defer_until}),
    ))
}

#[utoipa::path(operation_id = "project_cost_improvements", get, path = "/projects/{id}/costs/improvements",
    params(("id"=Uuid, Path,)), responses((status=200, body=Value), (status=404)))]
async fn improvements(mut a: Auth, AxumPath(project): AxumPath<Uuid>) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let value = analysis::improvements(&mut a.tx, project, None, false).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_improvement_create", post, path = "/projects/{id}/costs/improvements",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=409), (status=422)))]
async fn create_improvement(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let key = idempotency_key(&headers, &body)?;
    let value = analysis::adopt_improvement(&mut a.tx, project, a.member, &key, &body).await?;
    a.finish_audit("cost.improvement.create", format!("project:{project}"))
        .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_improvement", get, path = "/projects/{id}/costs/improvements/{improvement_id}",
    params(("id"=Uuid, Path,), ("improvement_id"=Uuid, Path,)),
    responses((status=200, body=Value), (status=404)))]
async fn improvement_detail(
    mut a: Auth,
    AxumPath((project, improvement_id)): AxumPath<(Uuid, Uuid)>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let value = analysis::improvements(&mut a.tx, project, Some(improvement_id), true).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_improvement_review", post,
    path = "/projects/{id}/costs/improvements/{improvement_id}/reviews", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=404), (status=409), (status=422)))]
async fn review_improvement(
    mut a: Auth,
    AxumPath((project, improvement_id)): AxumPath<(Uuid, Uuid)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let value =
        analysis::review_improvement(&mut a.tx, project, improvement_id, a.member, &body).await?;
    a.finish_audit(
        "cost.improvement.review",
        format!("improvement:{improvement_id}"),
    )
    .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_improvement_reopen", post,
    path = "/projects/{id}/costs/improvements/{improvement_id}/reopen", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=404), (status=409), (status=422)))]
async fn reopen_improvement(
    mut a: Auth,
    AxumPath((project, improvement_id)): AxumPath<(Uuid, Uuid)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let value =
        analysis::reopen_improvement(&mut a.tx, project, improvement_id, a.member, &body).await?;
    a.finish_audit(
        "cost.improvement.reopen",
        format!("improvement:{improvement_id}"),
    )
    .await?;
    Ok(Json(value))
}

// ---------------------------------------------------------------------------
// Bottleneck analysis, timeline and critical-path simulation
// ---------------------------------------------------------------------------

#[utoipa::path(operation_id = "project_cost_bottlenecks", get, path = "/projects/{id}/costs/bottlenecks",
    params(("id"=Uuid, Path,), BottleneckQuery), responses((status=200, body=Value), (status=404)))]
async fn bottlenecks(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<BottleneckQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let instances = attention::instances(&mut a, project, query.batch_id).await?;
    let value = analysis::bottlenecks(&mut a.tx, project, &query, &instances).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_timeline", get, path = "/projects/{id}/costs/timeline",
    params(("id"=Uuid, Path,), BottleneckQuery), responses((status=200, body=Value), (status=404)))]
async fn timeline(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Query(query): Query<BottleneckQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let instances = attention::instances(&mut a, project, query.batch_id).await?;
    let value = analysis::timeline(&mut a.tx, project, &query, &instances).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_timeline_import", post, path = "/projects/{id}/costs/timeline/nodes",
    request_body=Value, responses((status=200, body=Value), (status=403), (status=422)))]
async fn import_timeline_node(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let value = analysis::upsert_timeline_nodes(&mut a.tx, project, a.member, &body).await?;
    a.finish_audit("cost.timeline.import", format!("project:{project}"))
        .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_timeline_derive", post,
    path = "/projects/{id}/costs/timeline/derive", request_body=Value,
    responses((status=200, body=Value), (status=403), (status=404), (status=422)))]
async fn derive_timeline(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_archived_writable(&loaded)?;
    let value = analysis::derive_timeline(&mut a.tx, project, a.member, &body).await?;
    a.finish_audit("cost.timeline.derive", format!("project:{project}"))
        .await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_simulate", post, path = "/projects/{id}/costs/simulations",
    request_body=Value, responses((status=200, body=Value), (status=404), (status=422)))]
async fn simulate(
    mut a: Auth,
    AxumPath(project): AxumPath<Uuid>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    load_for_cost(&mut a, project).await?;
    let instance_key = required_string(&body, "instance_key", "请选择要模拟的流程实例")?;
    let value = analysis::simulate(&mut a.tx, project, &instance_key, &body).await?;
    Ok(Json(value))
}

#[utoipa::path(operation_id = "project_cost_sync", post, path = "/projects/{id}/costs/sync",
    responses((status=200, body=Value), (status=403), (status=404)))]
async fn sync_project(mut a: Auth, AxumPath(project): AxumPath<Uuid>) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let result = ingest::sync_project(&mut a.tx, project).await?;
    a.finish_audit("cost.sync", format!("project:{project}"))
        .await?;
    Ok(Json(result))
}
