//! User portraits: permission-filtered facts, shared metrics and traceable evidence.
use super::*;
use axum::extract::Query;
use chrono::{DateTime, Days, FixedOffset, NaiveDate, TimeZone, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use std::collections::{HashMap, HashSet};
use utoipa::IntoParams;

mod calc;
mod manage;
mod sync;

pub(crate) use manage::dispatch_tenant;
pub(crate) use sync::process_tenant_guarded;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(overview))
        .routes(routes!(my_portrait))
        .routes(routes!(member_portrait))
        .routes(routes!(evidence))
        .routes(routes!(manage::create_case, manage::patch_case))
        .routes(routes!(manage::create_goal, manage::patch_goal))
        .routes(routes!(manage::get_rules, manage::put_rules))
        .routes(routes!(manage::get_scopes, manage::put_scopes))
        .routes(routes!(manage::put_attributes))
        .routes(routes!(manage::notifications, manage::read_notification))
}

#[derive(Deserialize, IntoParams, Default, Clone)]
#[into_params(parameter_in = Query)]
struct PortraitQuery {
    /// 起始自然日（含），默认最近 28 个完整自然日
    from: Option<NaiveDate>,
    /// 结束自然日（含）
    to: Option<NaiveDate>,
    project_id: Option<Uuid>,
    member_id: Option<Uuid>,
    include_inactive: Option<bool>,
    department: Option<String>,
    job_title: Option<String>,
    page: Option<i64>,
    page_size: Option<i64>,
}

#[derive(Serialize, ToSchema, Clone, Copy)]
struct Period {
    from: NaiveDate,
    to: NaiveDate,
    previous_from: NaiveDate,
    previous_to: NaiveDate,
    days: i64,
}

fn shanghai() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).unwrap()
}

fn day_start(date: NaiveDate) -> DateTime<Utc> {
    shanghai()
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .single()
        .unwrap()
        .with_timezone(&Utc)
}

fn event_date(value: DateTime<Utc>) -> NaiveDate {
    value.with_timezone(&shanghai()).date_naive()
}

fn period(query: &PortraitQuery) -> Result<Period> {
    let to = query
        .to
        .unwrap_or_else(|| sync::beijing_today().pred_opt().unwrap());
    let from = query.from.unwrap_or_else(|| to - Days::new(27));
    let days = (to - from).num_days() + 1;
    if days <= 0 || days > 400 {
        return Err(Error::invalid("统计日期应首尾有序，且不超过 400 天"));
    }
    Ok(Period {
        from,
        to,
        previous_from: from - Days::new(days as u64),
        previous_to: from.pred_opt().unwrap(),
        days,
    })
}

#[derive(FromRow)]
pub(super) struct Fact {
    pub id: Uuid,
    pub membership_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub repository_id: Option<Uuid>,
    pub event_at: DateTime<Utc>,
    pub source_type: String,
    pub source_id: String,
    pub fact_type: String,
    pub title: String,
    pub value: Option<f64>,
    pub attribution_basis: String,
    pub metadata: Value,
    pub active: bool,
}

const FACT_SELECT: &str =
    "SELECT id,membership_id,project_id,repository_id,event_at,source_type,source_id,
  fact_type,title,value::float8 value,attribution_basis,metadata,active FROM portrait_facts";

#[derive(Serialize, ToSchema, Clone, FromRow)]
struct MemberInfo {
    id: Uuid,
    name: String,
    active: bool,
    department: String,
    job_title: String,
}

#[derive(Serialize, ToSchema, Clone)]
struct PortraitProject {
    id: Uuid,
    name: String,
    template_name: String,
}

#[derive(Serialize, ToSchema, Clone)]
struct DeliveryResult {
    fact_id: Uuid,
    title: String,
    completed_at: DateTime<Utc>,
    project_id: Option<Uuid>,
    record_id: Option<Uuid>,
    attribution_basis: String,
}

#[derive(Serialize, ToSchema, Clone, FromRow)]
struct SuggestionView {
    id: Uuid,
    metric_key: String,
    kind: String,
    title: String,
    summary: String,
    #[schema(value_type=Vec<String>)]
    evidence_ids: Vec<Uuid>,
    baseline_value: Option<f64>,
    suggested_target: Option<f64>,
    status: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, Clone, FromRow)]
struct CaseView {
    id: Uuid,
    membership_id: Uuid,
    metric_key: String,
    period_from: NaiveDate,
    period_to: NaiveDate,
    project_id: Option<Uuid>,
    fact_id: Option<Uuid>,
    explanation: String,
    status: String,
    resolution: String,
    handled_by: Option<Uuid>,
    handled_at: Option<DateTime<Utc>>,
    before_result: Value,
    after_result: Value,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, Clone, FromRow)]
struct GoalView {
    id: Uuid,
    membership_id: Uuid,
    suggestion_id: Option<Uuid>,
    metric_key: String,
    title: String,
    action: String,
    baseline_from: NaiveDate,
    baseline_to: NaiveDate,
    baseline_value: Option<f64>,
    target_value: Option<f64>,
    current_value: Option<f64>,
    review_date: NaiveDate,
    status: String,
    review_note: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct PersonalPortrait {
    member: MemberInfo,
    projects: Vec<PortraitProject>,
    period: Period,
    metrics: Vec<calc::Metric>,
    trends: Vec<calc::TrendPoint>,
    deliveries: Vec<DeliveryResult>,
    suggestions: Vec<SuggestionView>,
    cases: Vec<CaseView>,
    goals: Vec<GoalView>,
    is_self: bool,
    limited: bool,
    rule_version: String,
    min_samples: i64,
    data_cutoff: Option<DateTime<Utc>>,
    sync_error: String,
    ai_enabled: bool,
    ai_status: String,
    job_targets: Value,
}

#[derive(Serialize, ToSchema, Clone)]
struct MemberSummary {
    #[serde(flatten)]
    member: MemberInfo,
    has_data: bool,
    delivery: f64,
    on_time_rate: Option<f64>,
    on_time_numerator: f64,
    on_time_denominator: f64,
    first_pass_rate: Option<f64>,
    first_pass_numerator: f64,
    first_pass_denominator: f64,
    gap_count: i64,
    metrics: Vec<calc::Metric>,
}

#[derive(Serialize, ToSchema, Clone)]
struct ManagementInsight {
    #[serde(flatten)]
    member: MemberInfo,
    metric_key: String,
    metric_label: String,
    value: Option<f64>,
    unit: String,
    numerator: f64,
    denominator: Option<f64>,
    sample_count: i64,
    change_pp: Option<f64>,
    detail: String,
}

impl ManagementInsight {
    fn from_metric(member: &MemberInfo, metric: &calc::Metric, detail: String) -> Self {
        Self {
            member: member.clone(),
            metric_key: metric.key.clone(),
            metric_label: metric.label.clone(),
            value: metric.value,
            unit: metric.unit.clone(),
            numerator: metric.numerator,
            denominator: metric.denominator,
            sample_count: metric.sample_count,
            change_pp: None,
            detail,
        }
    }

    fn no_records(member: &MemberInfo) -> Self {
        Self {
            member: member.clone(),
            metric_key: "records".into(),
            metric_label: "工作记录".into(),
            value: None,
            unit: String::new(),
            numerator: 0.0,
            denominator: None,
            sample_count: 0,
            change_pp: None,
            detail: "本期暂无已归属的工作记录，请确认项目参与、任务归属或数据同步范围".into(),
        }
    }
}

#[derive(Serialize, ToSchema, Default)]
struct ManagementFocus {
    strengths: Vec<ManagementInsight>,
    support: Vec<ManagementInsight>,
    data_attention: Vec<ManagementInsight>,
}

#[derive(Serialize, ToSchema)]
struct HeatCell {
    date: NaiveDate,
    membership_id: Uuid,
    member_name: String,
    due_count: i64,
    on_time_count: i64,
    late_count: i64,
    waiting_count: i64,
}

#[derive(Serialize, ToSchema)]
struct TeamMetrics {
    member_count: i64,
    data_member_count: i64,
    delivery: f64,
    unassigned_delivery: i64,
    on_time_rate: Option<f64>,
    on_time_numerator: f64,
    on_time_denominator: f64,
    first_pass_rate: Option<f64>,
    first_pass_numerator: f64,
    first_pass_denominator: f64,
}

#[derive(Serialize, ToSchema)]
struct Overview {
    period: Period,
    metrics: TeamMetrics,
    dimensions: Vec<calc::Metric>,
    job_targets: Value,
    min_samples: i64,
    management: ManagementFocus,
    heatmap: Vec<HeatCell>,
    members: Vec<MemberSummary>,
    projects: Vec<PortraitProject>,
    departments: Vec<String>,
    job_titles: Vec<String>,
    total: i64,
    page: i64,
    page_size: i64,
    total_pages: i64,
    limited: bool,
    data_cutoff: Option<DateTime<Utc>>,
    sync_error: String,
}

#[derive(Serialize, ToSchema)]
struct EvidenceItem {
    fact_id: Uuid,
    event_at: DateTime<Utc>,
    source_type: String,
    source_id: String,
    fact_type: String,
    title: String,
    value: Option<f64>,
    included: bool,
    reason: String,
    attribution_basis: String,
    project_id: Option<Uuid>,
    repository_id: Option<Uuid>,
    source_url: Option<String>,
    metadata: Value,
}

#[derive(Serialize, ToSchema)]
struct EvidencePage {
    member: MemberInfo,
    metric_key: String,
    formula: String,
    period: Period,
    items: Vec<EvidenceItem>,
    included_count: i64,
    excluded_count: i64,
    total: i64,
    page: i64,
    page_size: i64,
    total_pages: i64,
}

fn tenant_admin(a: &mut Auth) -> bool {
    a.admin
        || a.permissions
            .iter()
            .any(|permission| permission == "portraits.admin")
}

async fn ensure_enabled(a: &mut Auth) -> Result<()> {
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT enabled FROM portrait_tenant_settings WHERE tenant_id=current_tenant()",
    )
    .fetch_optional(&mut *a.tx)
    .await?;
    if enabled == Some(false) {
        Err(Error::new(
            StatusCode::NOT_FOUND,
            "portrait_disabled",
            "用户画像功能已停用",
        ))
    } else {
        Ok(())
    }
}

async fn settings(a: &mut Auth) -> Result<(i64, i32)> {
    let min_samples: Option<i32> = sqlx::query_scalar(
        "SELECT min_samples FROM portrait_tenant_settings WHERE tenant_id=current_tenant()",
    )
    .fetch_optional(&mut *a.tx)
    .await?;
    let version: Option<i32> = sqlx::query_scalar(
        "SELECT version FROM portrait_rules WHERE active ORDER BY version DESC LIMIT 1",
    )
    .fetch_optional(&mut *a.tx)
    .await?;
    Ok((min_samples.unwrap_or(5) as i64, version.unwrap_or(1)))
}

async fn sync_status(a: &mut Auth) -> Result<(Option<DateTime<Utc>>, String)> {
    let row: Option<(Option<DateTime<Utc>>, String)> = sqlx::query_as(
        "SELECT last_success_at,last_error FROM portrait_sync_state WHERE tenant_id=current_tenant()",
    )
    .fetch_optional(&mut *a.tx)
    .await?;
    Ok(row
        .map(|row| (row.0, row.1))
        .unwrap_or((None, String::new())))
}

async fn member_info(a: &mut Auth, target: Uuid, at: NaiveDate) -> Result<Option<MemberInfo>> {
    Ok(sqlx::query_as(
        "SELECT m.id,m.name,m.active,COALESCE(attr.department,'') department,COALESCE(attr.job_title,'') job_title
         FROM memberships m
         LEFT JOIN LATERAL (
           SELECT department,job_title FROM portrait_member_attributes pa
           WHERE pa.membership_id=m.id AND pa.effective_from<=$2
             AND (pa.effective_to IS NULL OR pa.effective_to>=$2)
           ORDER BY pa.effective_from DESC,pa.created_at DESC LIMIT 1
         ) attr ON true WHERE m.id=$1",
    )
    .bind(target)
    .bind(at)
    .fetch_optional(&mut *a.tx)
    .await?)
}

async fn visible_projects(a: &mut Auth, target: Uuid) -> Result<Vec<Uuid>> {
    let projects: Vec<Uuid> = if tenant_admin(a) {
        sqlx::query_scalar("SELECT id FROM projects ORDER BY id")
            .fetch_all(&mut *a.tx)
            .await?
    } else if target == a.member {
        sqlx::query_scalar(
            "SELECT project_id FROM project_members WHERE membership_id=$1 ORDER BY project_id",
        )
        .bind(target)
        .fetch_all(&mut *a.tx)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT DISTINCT p.id FROM projects p
             JOIN project_members own ON own.project_id=p.id AND own.membership_id=$2
             JOIN portrait_scopes s ON s.viewer_membership_id=$2
               AND (s.subject_membership_id=$1 OR s.project_id=p.id)
             LEFT JOIN project_members subject ON subject.project_id=p.id AND subject.membership_id=$1
             WHERE s.subject_membership_id=$1 OR (s.project_id=p.id AND subject.membership_id IS NOT NULL)
             ORDER BY p.id",
        )
        .bind(target)
        .bind(a.member)
        .fetch_all(&mut *a.tx)
        .await?
    };
    Ok(projects)
}

async fn authorize_member(a: &mut Auth, target: Uuid, at: NaiveDate) -> Result<MemberInfo> {
    let member = member_info(a, target, at)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "成员不存在"))?;
    if !tenant_admin(a) && target != a.member {
        let allowed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM portrait_scopes s
               WHERE s.viewer_membership_id=$2 AND s.subject_membership_id=$1
               UNION
               SELECT 1 FROM portrait_scopes s
               JOIN project_members subject ON subject.project_id=s.project_id AND subject.membership_id=$1
               JOIN project_members own ON own.project_id=s.project_id AND own.membership_id=$2
               WHERE s.viewer_membership_id=$2)",
        )
        .bind(target)
        .bind(a.member)
        .fetch_one(&mut *a.tx)
        .await?;
        if !allowed {
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "没有查看该成员画像的授权范围",
            ));
        }
    }
    Ok(member)
}

async fn facts_for(
    a: &mut Auth,
    target: Uuid,
    from: NaiveDate,
    to: NaiveDate,
    project: Option<Uuid>,
    include_inactive: bool,
) -> Result<Vec<Fact>> {
    let projects = visible_projects(a, target).await?;
    if let Some(project) = project {
        if !projects.contains(&project) {
            return Err(Error::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "该项目不在画像授权范围内",
            ));
        }
    }
    if projects.is_empty() {
        return Ok(vec![]);
    }
    let sql = format!(
        "{FACT_SELECT} WHERE membership_id=$1 AND project_id=ANY($2)
           AND event_at>=$3 AND event_at<$4
           AND ($5::uuid IS NULL OR project_id=$5) AND ($6 OR active)
         ORDER BY event_at DESC,id DESC"
    );
    Ok(sqlx::query_as(&sql)
        .bind(target)
        .bind(projects)
        .bind(day_start(from))
        .bind(day_start(to + Days::new(1)))
        .bind(project)
        .bind(include_inactive)
        .fetch_all(&mut *a.tx)
        .await?)
}

async fn disputed(a: &mut Auth, target: Uuid, period: Period) -> Result<HashSet<String>> {
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT metric_key FROM portrait_cases WHERE membership_id=$1 AND status='pending'
           AND period_from<=$3 AND period_to>=$2",
    )
    .bind(target)
    .bind(period.from)
    .bind(period.to)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(keys.into_iter().collect())
}

async fn project_views(a: &mut Auth, projects: Vec<Uuid>) -> Result<Vec<PortraitProject>> {
    if projects.is_empty() {
        return Ok(vec![]);
    }
    #[derive(FromRow)]
    struct Row {
        id: Uuid,
        name: String,
        template_name: String,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT id,name,template_name FROM projects WHERE id=ANY($1) ORDER BY name,id",
    )
    .bind(projects)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| PortraitProject {
            id: row.id,
            name: row.name,
            template_name: row.template_name,
        })
        .collect())
}

async fn load_suggestions(
    a: &mut Auth,
    target: Uuid,
    period: Period,
) -> Result<Vec<SuggestionView>> {
    Ok(sqlx::query_as(
        "SELECT id,metric_key,kind,title,summary,evidence_ids,baseline_value::float8 baseline_value,
           suggested_target::float8 suggested_target,status,created_at
         FROM portrait_suggestions ps WHERE ps.membership_id=$1 AND ps.period_from=$2 AND ps.period_to=$3
           AND ps.status<>'dismissed'
           AND NOT EXISTS(SELECT 1 FROM portrait_cases pc WHERE pc.membership_id=ps.membership_id
             AND pc.metric_key=ps.metric_key AND pc.status='pending'
             AND pc.period_from<=ps.period_to AND pc.period_to>=ps.period_from)
         ORDER BY ps.created_at DESC,ps.id",
    )
    .bind(target)
    .bind(period.from)
    .bind(period.to)
    .fetch_all(&mut *a.tx)
    .await?)
}

async fn load_cases(a: &mut Auth, target: Uuid) -> Result<Vec<CaseView>> {
    Ok(sqlx::query_as(
        "SELECT id,membership_id,metric_key,period_from,period_to,project_id,fact_id,explanation,status,
           resolution,handled_by,handled_at,before_result,after_result,created_at,updated_at
         FROM portrait_cases WHERE membership_id=$1 ORDER BY created_at DESC LIMIT 100",
    )
    .bind(target)
    .fetch_all(&mut *a.tx)
    .await?)
}

async fn load_goals(a: &mut Auth, target: Uuid) -> Result<Vec<GoalView>> {
    Ok(sqlx::query_as(
        "SELECT id,membership_id,suggestion_id,metric_key,title,action,baseline_from,baseline_to,
           baseline_value::float8 baseline_value,target_value::float8 target_value,current_value::float8 current_value,
           review_date,status,review_note,created_at,updated_at,completed_at
         FROM portrait_goals WHERE membership_id=$1 ORDER BY review_date,created_at DESC LIMIT 100",
    )
    .bind(target)
    .fetch_all(&mut *a.tx)
    .await?)
}

fn median_number(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|left, right| left.total_cmp(right));
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 0 {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}

async fn peer_facts(
    a: &mut Auth,
    peer: Uuid,
    projects: &[Uuid],
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<Fact>> {
    let sql = format!(
        "{FACT_SELECT} WHERE membership_id=$1 AND project_id=ANY($2)
      AND event_at>=$3 AND event_at<$4 AND active"
    );
    Ok(sqlx::query_as::<_, Fact>(&sql)
        .bind(peer)
        .bind(projects)
        .bind(day_start(from))
        .bind(day_start(to + Days::new(1)))
        .fetch_all(&mut *a.tx)
        .await?)
}

async fn apply_peer_medians(
    a: &mut Auth,
    target: Uuid,
    project: Option<Uuid>,
    period: Period,
    target_facts: &[Fact],
    metrics: &mut [calc::Metric],
    min_samples: i64,
    version: i32,
) -> Result<()> {
    let Some(member) = member_info(a, target, period.to).await? else {
        return Ok(());
    };
    if member.job_title.is_empty() {
        return Ok(());
    }
    // Anonymous comparisons are meaningful only for the same observable task
    // categories as the target. Metrics without those target categories remain
    // hidden instead of silently comparing unrelated work.
    let comparison_keys = |fact_type: &str| {
        target_facts
            .iter()
            .filter(|fact| fact.active && fact.fact_type == fact_type)
            .filter_map(calc::comparison_key)
            .collect::<HashSet<String>>()
    };
    let due_keys = comparison_keys("task_due");
    let review_keys = comparison_keys("first_review");
    let members: Vec<Uuid> = sqlx::query_scalar(
        "SELECT m.id FROM memberships m JOIN LATERAL (
           SELECT job_title FROM portrait_member_attributes pa
           WHERE pa.membership_id=m.id AND pa.effective_from<=$2
             AND (pa.effective_to IS NULL OR pa.effective_to>=$2)
           ORDER BY pa.effective_from DESC,pa.created_at DESC LIMIT 1
         ) attr ON true
         WHERE m.active AND attr.job_title=$1
           AND ($3::uuid IS NULL OR EXISTS(SELECT 1 FROM project_members pm WHERE pm.membership_id=m.id AND pm.project_id=$3))
         ORDER BY m.id",
    )
    .bind(&member.job_title)
    .bind(period.to)
    .bind(project)
    .fetch_all(&mut *a.tx)
    .await?;
    if members.len() < 10 {
        return Ok(());
    }
    let mut values: HashMap<String, Vec<f64>> = HashMap::new();
    let mut valid_peers = 0_i64;
    for peer in members.iter().copied().filter(|peer| *peer != target) {
        let projects: Vec<Uuid> = sqlx::query_scalar(
            "SELECT project_id FROM project_members WHERE membership_id=$1 AND ($2::uuid IS NULL OR project_id=$2)",
        )
        .bind(peer)
        .bind(project)
        .fetch_all(&mut *a.tx)
        .await?;
        if projects.is_empty() {
            continue;
        }
        let current = peer_facts(a, peer, &projects, period.from, period.to).await?;
        if current.is_empty() {
            continue;
        }
        valid_peers += 1;
        let previous =
            peer_facts(a, peer, &projects, period.previous_from, period.previous_to).await?;
        let comparable = |facts: &[Fact]| {
            facts
                .iter()
                .filter(|fact| match fact.fact_type.as_str() {
                    "task_due" => {
                        calc::comparison_key(fact).is_some_and(|key| due_keys.contains(&key))
                    }
                    "first_review" => {
                        calc::comparison_key(fact).is_some_and(|key| review_keys.contains(&key))
                    }
                    _ => true,
                })
                .map(clone_fact)
                .collect::<Vec<Fact>>()
        };
        let current = comparable(&current);
        let previous = comparable(&previous);
        let peer_metrics = calc::calculate(
            &current,
            &previous,
            min_samples,
            &HashSet::new(),
            version,
            None,
        );
        for metric in peer_metrics {
            if let Some(value) = metric.value {
                values.entry(metric.key).or_default().push(value);
            }
        }
    }
    if valid_peers < 10 {
        return Ok(());
    }
    for metric in metrics {
        let Some(peer_values) = values.get(&metric.key) else {
            continue;
        };
        if peer_values.len() < 10 {
            continue;
        }
        metric.peer_count = Some(peer_values.len() as i64);
        metric.peer_median = median_number(peer_values.clone());
    }
    Ok(())
}

async fn personal_data(
    a: &mut Auth,
    target: Uuid,
    query: PortraitQuery,
) -> Result<PersonalPortrait> {
    let period = period(&query)?;
    let member = authorize_member(a, target, period.to).await?;
    let (min_samples, version) = settings(a).await?;
    let current = facts_for(a, target, period.from, period.to, query.project_id, false).await?;
    let previous = facts_for(
        a,
        target,
        period.previous_from,
        period.previous_to,
        query.project_id,
        false,
    )
    .await?;
    let disputed = disputed(a, target, period).await?;
    let (data_cutoff, sync_error) = sync_status(a).await?;
    let mut metrics = calc::calculate(
        &current,
        &previous,
        min_samples,
        &disputed,
        version,
        data_cutoff,
    );
    apply_peer_medians(
        a,
        target,
        query.project_id,
        period,
        &current,
        &mut metrics,
        min_samples,
        version,
    )
    .await?;
    manage::refresh_rule_suggestions(a, target, period, &current, &metrics).await?;

    let current_month = sync::shift_months(sync::beijing_today(), 0);
    let trend_start = sync::shift_months(current_month, -6);
    let trend_end = current_month.pred_opt().unwrap();
    let trend_facts = facts_for(a, target, trend_start, trend_end, query.project_id, false).await?;
    let mut trends = vec![];
    for offset in 0..6 {
        let month = sync::shift_months(trend_start, offset);
        let end = calc::month_last(month);
        let facts: Vec<Fact> = trend_facts
            .iter()
            .filter(|fact| {
                let date = event_date(fact.event_at);
                date >= month && date <= end
            })
            .map(clone_fact)
            .collect();
        trends.push(calc::trend_point(month, &facts));
    }

    let mut deliveries: Vec<DeliveryResult> = current
        .iter()
        .filter(|fact| fact.active && fact.fact_type == "delivery")
        .map(|fact| DeliveryResult {
            fact_id: fact.id,
            title: fact.title.clone(),
            completed_at: fact.event_at,
            project_id: fact.project_id,
            record_id: fact
                .metadata
                .get("record_id")
                .and_then(Value::as_str)
                .and_then(|id| id.parse().ok()),
            attribution_basis: fact.attribution_basis.clone(),
        })
        .collect();
    deliveries.sort_by(|left, right| right.completed_at.cmp(&left.completed_at));
    deliveries.truncate(8);
    let project_ids = visible_projects(a, target).await?;
    let projects = project_views(a, project_ids).await?;
    let suggestions = load_suggestions(a, target, period).await?;
    let cases = load_cases(a, target).await?;
    let goals = load_goals(a, target).await?;
    let job_targets: Value = sqlx::query_scalar(
        "SELECT COALESCE(definition->'job_targets'->$1,'{}'::jsonb) FROM portrait_rules WHERE active LIMIT 1",
    )
    .bind(&member.job_title)
    .fetch_optional(&mut *a.tx)
    .await?
    .unwrap_or_else(|| json!({}));
    Ok(PersonalPortrait {
        member,
        projects,
        period,
        metrics,
        trends,
        deliveries,
        suggestions,
        cases,
        goals,
        is_self: target == a.member,
        limited: !tenant_admin(a) && target != a.member,
        rule_version: format!("v{version}"),
        min_samples,
        data_cutoff,
        sync_error,
        ai_enabled: false,
        ai_status: "disabled".into(),
        job_targets,
    })
}

fn clone_fact(fact: &Fact) -> Fact {
    Fact {
        id: fact.id,
        membership_id: fact.membership_id,
        project_id: fact.project_id,
        repository_id: fact.repository_id,
        event_at: fact.event_at,
        source_type: fact.source_type.clone(),
        source_id: fact.source_id.clone(),
        fact_type: fact.fact_type.clone(),
        title: fact.title.clone(),
        value: fact.value,
        attribution_basis: fact.attribution_basis.clone(),
        metadata: fact.metadata.clone(),
        active: fact.active,
    }
}

#[utoipa::path(get,path="/portraits/me",params(PortraitQuery),responses((status=200,body=PersonalPortrait),(status=403),(status=422)))]
async fn my_portrait(
    mut a: Auth,
    Query(query): Query<PortraitQuery>,
) -> Result<Json<PersonalPortrait>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let target = a.member;
    let mut result = personal_data(&mut a, target, query).await?;
    manage::apply_ai_diagnostics(&mut a, &mut result).await;
    a.finish_audit("portrait.view.me", target).await?;
    Ok(Json(result))
}

#[utoipa::path(get,path="/portraits/members/{id}",params(PortraitQuery),responses((status=200,body=PersonalPortrait),(status=403),(status=404),(status=422)))]
async fn member_portrait(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<PortraitQuery>,
) -> Result<Json<PersonalPortrait>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let mut result = personal_data(&mut a, id, query).await?;
    manage::apply_ai_diagnostics(&mut a, &mut result).await;
    a.finish_audit("portrait.view.member", id).await?;
    Ok(Json(result))
}

async fn overview_members(
    a: &mut Auth,
    query: &PortraitQuery,
    at: NaiveDate,
) -> Result<Vec<MemberInfo>> {
    let admin = tenant_admin(a);
    Ok(sqlx::query_as(
        "SELECT m.id,m.name,m.active,COALESCE(attr.department,'') department,COALESCE(attr.job_title,'') job_title
         FROM memberships m
         LEFT JOIN LATERAL (
           SELECT department,job_title FROM portrait_member_attributes pa
           WHERE pa.membership_id=m.id AND pa.effective_from<=$4
             AND (pa.effective_to IS NULL OR pa.effective_to>=$4)
           ORDER BY pa.effective_from DESC,pa.created_at DESC LIMIT 1
         ) attr ON true
         WHERE ($1 OR EXISTS(
             SELECT 1 FROM portrait_scopes s
             LEFT JOIN project_members subject ON subject.project_id=s.project_id AND subject.membership_id=m.id
             WHERE s.viewer_membership_id=$2 AND (s.subject_membership_id=m.id OR subject.membership_id IS NOT NULL)
               AND EXISTS(SELECT 1 FROM project_members own WHERE own.membership_id=$2
                 AND (own.project_id=s.project_id OR s.subject_membership_id=m.id))
           ))
           AND ($3 OR m.active)
           AND ($5::uuid IS NULL OR EXISTS(SELECT 1 FROM project_members pm WHERE pm.membership_id=m.id AND pm.project_id=$5))
           AND ($6::text IS NULL OR COALESCE(attr.department,'')=$6)
           AND ($7::text IS NULL OR COALESCE(attr.job_title,'')=$7)
         ORDER BY m.active DESC,m.name,m.id",
    )
    .bind(admin)
    .bind(a.member)
    .bind(query.include_inactive.unwrap_or(false))
    .bind(at)
    .bind(query.project_id)
    .bind(query.department.as_deref().filter(|value| !value.is_empty()))
    .bind(query.job_title.as_deref().filter(|value| !value.is_empty()))
    .fetch_all(&mut *a.tx)
    .await?)
}

async fn overview_projects(a: &mut Auth) -> Result<Vec<PortraitProject>> {
    let ids: Vec<Uuid> = if tenant_admin(a) {
        sqlx::query_scalar("SELECT id FROM projects ORDER BY id")
            .fetch_all(&mut *a.tx)
            .await?
    } else {
        sqlx::query_scalar(
            "SELECT DISTINCT own.project_id FROM project_members own
             JOIN portrait_scopes s ON s.viewer_membership_id=$1
               AND (s.project_id=own.project_id OR s.subject_membership_id IS NOT NULL)
             WHERE own.membership_id=$1 ORDER BY own.project_id",
        )
        .bind(a.member)
        .fetch_all(&mut *a.tx)
        .await?
    };
    project_views(a, ids).await
}

fn management_focus(
    summaries: &[MemberSummary],
    min_samples: i64,
    job_targets: &Value,
) -> ManagementFocus {
    let mut focus = ManagementFocus::default();
    for summary in summaries {
        if !summary.has_data {
            focus
                .data_attention
                .push(ManagementInsight::no_records(&summary.member));
        }
        for metric in &summary.metrics {
            let mut attention = Vec::new();
            if metric.disputed {
                attention.push("该维度正在核实，暂停突出与待支持判断".to_owned());
            }
            attention.extend(
                metric
                    .gaps
                    .iter()
                    .filter(|gap| gap.as_str() != "未使用")
                    .cloned(),
            );
            if matches!(metric.key.as_str(), "efficiency" | "quality")
                && metric.value.is_some()
                && metric.sample_count < min_samples
            {
                attention.push(format!(
                    "当前 {} 个样本，达到 {} 个后再判断表现",
                    metric.sample_count, min_samples
                ));
            }
            if !attention.is_empty() {
                focus.data_attention.push(ManagementInsight::from_metric(
                    &summary.member,
                    metric,
                    attention.join("；"),
                ));
                continue;
            }
            let Some(value) = metric.value else {
                continue;
            };
            if metric.sample_count < min_samples {
                continue;
            }
            let insight = |detail| ManagementInsight::from_metric(&summary.member, metric, detail);
            match metric.key.as_str() {
                "efficiency" if value >= 90.0 => focus
                    .strengths
                    .push(insight(format!("按时完成率 {value}%，达到 90% 的突出规则"))),
                "efficiency" if value < 70.0 => focus.support.push(insight(format!(
                    "按时完成率 {value}%，低于 70%；请先核对任务期限与外部等待，再确定支持方式"
                ))),
                "quality" if value >= 90.0 => focus
                    .strengths
                    .push(insight(format!("一次通过率 {value}%，达到 90% 的突出规则"))),
                "quality" if value < 75.0 => focus.support.push(insight(format!(
                    "一次通过率 {value}%，低于 75%；建议结合首次退回记录定位支持点"
                ))),
                "delivery" | "collaboration" => {
                    let Some(target) = job_targets
                        .get(&metric.key)
                        .and_then(Value::as_f64)
                        .filter(|target| *target > 0.0)
                    else {
                        continue;
                    };
                    if value >= target {
                        focus.strengths.push(insight(format!(
                            "当前 {value}{}，达到岗位目标 {target}{}",
                            metric.unit, metric.unit
                        )));
                    } else {
                        focus.support.push(insight(format!(
                            "当前 {value}{}，岗位目标 {target}{}；请结合项目阶段核对目标适用性",
                            metric.unit, metric.unit
                        )));
                    }
                }
                _ => {}
            }
        }
        let growth_disputed = summary
            .metrics
            .iter()
            .find(|metric| metric.key == "growth")
            .is_some_and(|metric| metric.disputed);
        if !growth_disputed {
            for (key, label) in [
                ("efficiency", "同类任务按时率"),
                ("quality", "同类任务一次通过率"),
            ] {
                let Some(metric) = summary.metrics.iter().find(|metric| metric.key == key) else {
                    continue;
                };
                if metric.disputed || !metric.trend_allowed || !metric.gaps.is_empty() {
                    continue;
                }
                let Some(change) = metric.change_pp else {
                    continue;
                };
                if change < 5.0 && change > -5.0 {
                    continue;
                }
                let mut insight = ManagementInsight::from_metric(
                    &summary.member,
                    metric,
                    format!(
                        "{label}较前期{} {change} 个百分点",
                        if change > 0.0 { "提升" } else { "下降" }
                    ),
                );
                insight.metric_key = "growth".into();
                insight.metric_label = format!("成长 · {label}");
                insight.value = None;
                insight.unit = String::new();
                insight.change_pp = Some(change);
                if change >= 5.0 {
                    focus.strengths.push(insight);
                } else {
                    focus.support.push(insight);
                }
            }
        }
    }
    focus
}

#[utoipa::path(operation_id="portrait_overview",get,path="/portraits/overview",params(PortraitQuery),responses((status=200,body=Overview),(status=403),(status=422)))]
async fn overview(mut a: Auth, Query(query): Query<PortraitQuery>) -> Result<Json<Overview>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    if !tenant_admin(&mut a)
        && !a
            .permissions
            .iter()
            .any(|permission| permission == "portraits.team")
    {
        return a.deny("portraits.team", "overview").await;
    }
    let period = period(&query)?;
    let mut members = overview_members(&mut a, &query, period.to).await?;
    if let Some(member) = query.member_id {
        members.retain(|item| item.id == member);
    }
    let (min_samples, version) = settings(&mut a).await?;
    let (data_cutoff, sync_error) = sync_status(&mut a).await?;
    let mut summaries = vec![];
    let mut all_current = vec![];
    let mut all_previous = vec![];
    let mut heat: HashMap<(NaiveDate, Uuid), HeatCell> = HashMap::new();
    let mut totals = TeamMetrics {
        member_count: members.len() as i64,
        data_member_count: 0,
        delivery: 0.0,
        unassigned_delivery: 0,
        on_time_rate: None,
        on_time_numerator: 0.0,
        on_time_denominator: 0.0,
        first_pass_rate: None,
        first_pass_numerator: 0.0,
        first_pass_denominator: 0.0,
    };
    for member in &members {
        let current = facts_for(
            &mut a,
            member.id,
            period.from,
            period.to,
            query.project_id,
            false,
        )
        .await?;
        let previous = facts_for(
            &mut a,
            member.id,
            period.previous_from,
            period.previous_to,
            query.project_id,
            false,
        )
        .await?;
        let disputed = disputed(&mut a, member.id, period).await?;
        all_current.extend(current.iter().map(clone_fact));
        all_previous.extend(previous.iter().map(clone_fact));
        let metrics = calc::calculate(
            &current,
            &previous,
            min_samples,
            &disputed,
            version,
            data_cutoff,
        );
        let delivery = metrics
            .iter()
            .find(|metric| metric.key == "delivery")
            .unwrap();
        let efficiency = metrics
            .iter()
            .find(|metric| metric.key == "efficiency")
            .unwrap();
        let quality = metrics
            .iter()
            .find(|metric| metric.key == "quality")
            .unwrap();
        let has_data = current.iter().any(|fact| fact.active);
        if has_data {
            totals.data_member_count += 1;
        }
        totals.delivery += delivery.value.unwrap_or(0.0);
        totals.on_time_numerator += efficiency.numerator;
        totals.on_time_denominator += efficiency.denominator.unwrap_or(0.0);
        totals.first_pass_numerator += quality.numerator;
        totals.first_pass_denominator += quality.denominator.unwrap_or(0.0);
        for fact in current
            .iter()
            .filter(|fact| fact.fact_type == "task_due" && fact.value.is_some())
        {
            let key = (event_date(fact.event_at), member.id);
            let cell = heat.entry(key).or_insert_with(|| HeatCell {
                date: key.0,
                membership_id: member.id,
                member_name: member.name.clone(),
                due_count: 0,
                on_time_count: 0,
                late_count: 0,
                waiting_count: 0,
            });
            cell.due_count += 1;
            if fact.value == Some(1.0) {
                cell.on_time_count += 1;
            } else {
                cell.late_count += 1;
            }
            if fact
                .metadata
                .get("waiting_external")
                .and_then(Value::as_bool)
                == Some(true)
            {
                cell.waiting_count += 1;
            }
        }
        let gap_count = metrics.iter().map(|metric| metric.gaps.len() as i64).sum();
        summaries.push(MemberSummary {
            member: member.clone(),
            has_data,
            delivery: delivery.value.unwrap_or(0.0),
            on_time_rate: efficiency.value,
            on_time_numerator: efficiency.numerator,
            on_time_denominator: efficiency.denominator.unwrap_or(0.0),
            first_pass_rate: quality.value,
            first_pass_numerator: quality.numerator,
            first_pass_denominator: quality.denominator.unwrap_or(0.0),
            gap_count,
            metrics,
        });
    }
    // Unknown delivery ownership remains visible in the team total, never in a
    // person's numerator. Restrict it to the same authorized project set.
    let projects = overview_projects(&mut a).await?;
    let project_ids: Vec<Uuid> = projects.iter().map(|project| project.id).collect();
    if !project_ids.is_empty() && query.member_id.is_none() {
        let unassigned: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM portrait_facts WHERE active AND fact_type='delivery' AND membership_id IS NULL
               AND project_id=ANY($1) AND event_at>=$2 AND event_at<$3 AND ($4::uuid IS NULL OR project_id=$4)",
        )
        .bind(&project_ids)
        .bind(day_start(period.from))
        .bind(day_start(period.to + Days::new(1)))
        .bind(query.project_id)
        .fetch_one(&mut *a.tx)
        .await?;
        totals.unassigned_delivery = unassigned;
        totals.delivery += unassigned as f64;
    }
    totals.on_time_rate = (totals.on_time_denominator > 0.0)
        .then(|| (totals.on_time_numerator * 10000.0 / totals.on_time_denominator).round() / 100.0);
    totals.first_pass_rate = (totals.first_pass_denominator > 0.0).then(|| {
        (totals.first_pass_numerator * 10000.0 / totals.first_pass_denominator).round() / 100.0
    });
    let mut dimensions = calc::calculate(
        &all_current,
        &all_previous,
        min_samples,
        &HashSet::new(),
        version,
        data_cutoff,
    );
    if let Some(delivery) = dimensions
        .iter_mut()
        .find(|metric| metric.key == "delivery")
    {
        delivery.value = (totals.delivery > 0.0).then_some(totals.delivery);
        delivery.sample_count = totals.delivery as i64;
        if totals.unassigned_delivery > 0 {
            delivery.gaps.push(format!(
                "{} 项成果待确认归属，仅计入团队合计",
                totals.unassigned_delivery
            ));
        }
    }
    let job_targets: Value = if let Some(job) =
        query.job_title.as_deref().filter(|value| !value.is_empty())
    {
        sqlx::query_scalar(
            "SELECT COALESCE(definition->'job_targets'->$1,'{}'::jsonb) FROM portrait_rules WHERE active LIMIT 1",
        )
        .bind(job)
        .fetch_optional(&mut *a.tx)
        .await?
        .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };
    let management = management_focus(&summaries, min_samples, &job_targets);
    let total = summaries.len() as i64;
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(30).clamp(1, 100);
    let total_pages = ((total + page_size - 1) / page_size).max(1);
    let start = ((page - 1) * page_size) as usize;
    let mut departments: Vec<String> = summaries
        .iter()
        .map(|summary| summary.member.department.clone())
        .filter(|value| !value.is_empty())
        .collect();
    departments.sort();
    departments.dedup();
    let mut job_titles: Vec<String> = summaries
        .iter()
        .map(|summary| summary.member.job_title.clone())
        .filter(|value| !value.is_empty())
        .collect();
    job_titles.sort();
    job_titles.dedup();
    let members = summaries
        .into_iter()
        .skip(start)
        .take(page_size as usize)
        .collect();
    let mut heatmap: Vec<HeatCell> = heat.into_values().collect();
    heatmap.sort_by_key(|cell| (cell.date, cell.member_name.clone(), cell.membership_id));
    let result = Overview {
        period,
        metrics: totals,
        dimensions,
        job_targets,
        min_samples,
        management,
        heatmap,
        members,
        projects,
        departments,
        job_titles,
        total,
        page,
        page_size,
        total_pages,
        limited: !tenant_admin(&mut a),
        data_cutoff,
        sync_error,
    };
    a.finish_audit("portrait.view.overview", period.to.to_string())
        .await?;
    Ok(Json(result))
}

fn evidence_kinds(key: &str) -> Result<&'static [&'static str]> {
    match key {
        "delivery" => Ok(&["delivery", "task_completed"]),
        "efficiency" | "on_time" => Ok(&["task_due"]),
        "quality" | "first_pass" => Ok(&["first_review"]),
        "rework" => Ok(&["labor"]),
        "collaboration" => Ok(&["review_contribution"]),
        "pr_response" => Ok(&["pr_response"]),
        "ai" => Ok(&["delegation"]),
        "growth" => Ok(&["task_due", "first_review"]),
        _ => Err(Error::new(StatusCode::NOT_FOUND, "not_found", "指标不存在")),
    }
}

fn source_url(fact: &Fact) -> Option<String> {
    match fact.source_type.as_str() {
        "plan_scope" => Some(format!(
            "/projects/{}/records/{}",
            fact.project_id?,
            fact.metadata.get("record_id")?.as_str()?
        )),
        "git_review" => Some(format!("/repositories/{}?tab=pulls", fact.repository_id?)),
        "task" | "workflow_review" | "workflow_review_action" | "labor" | "delegation" => {
            Some(format!("/projects/{}", fact.project_id?))
        }
        _ => None,
    }
}

#[utoipa::path(get,path="/portraits/members/{id}/metrics/{key}/evidence",params(PortraitQuery),responses((status=200,body=EvidencePage),(status=403),(status=404)))]
async fn evidence(
    mut a: Auth,
    Path((id, key)): Path<(Uuid, String)>,
    Query(query): Query<PortraitQuery>,
) -> Result<Json<EvidencePage>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let period = period(&query)?;
    let member = authorize_member(&mut a, id, period.to).await?;
    let kinds = evidence_kinds(&key)?;
    let facts = facts_for(&mut a, id, period.from, period.to, query.project_id, true).await?;
    let mut items: Vec<EvidenceItem> = facts
        .into_iter()
        .filter(|fact| kinds.contains(&fact.fact_type.as_str()))
        .map(|fact| {
            let terminal = if fact.fact_type == "delegation" {
                matches!(
                    fact.metadata.get("status").and_then(Value::as_str),
                    Some("succeeded" | "failed")
                )
            } else {
                true
            };
            let agent = fact
                .metadata
                .get("agent_delegated")
                .and_then(Value::as_bool)
                == Some(true);
            let included = fact.active && fact.value.is_some() && terminal && !agent;
            let reason = if !fact.active {
                "来源已撤销或不再符合有效实例条件，未计入".into()
            } else if agent {
                "智能体代办单列，不计人工办理".into()
            } else if !terminal {
                "取消、排队或执行中，不进入成功率分母".into()
            } else if fact.value.is_none() {
                fact.attribution_basis.clone()
            } else if fact.fact_type == "task_completed" {
                "无计划项目已办任务，单列".into()
            } else if fact
                .metadata
                .get("waiting_external")
                .and_then(Value::as_bool)
                == Some(true)
            {
                "计入指标；存在等待记录，不自动认定个人责任".into()
            } else {
                "符合当前规则，已计入".into()
            };
            let url = source_url(&fact);
            EvidenceItem {
                fact_id: fact.id,
                event_at: fact.event_at,
                source_type: fact.source_type,
                source_id: fact.source_id,
                fact_type: fact.fact_type,
                title: fact.title,
                value: fact.value,
                included,
                reason,
                attribution_basis: fact.attribution_basis,
                project_id: fact.project_id,
                repository_id: fact.repository_id,
                source_url: url,
                metadata: fact.metadata,
            }
        })
        .collect();
    items.sort_by(|left, right| right.event_at.cmp(&left.event_at));
    let included_count = items.iter().filter(|item| item.included).count() as i64;
    let excluded_count = items.len() as i64 - included_count;
    let total = items.len() as i64;
    let page = query.page.unwrap_or(1).max(1);
    let page_size = query.page_size.unwrap_or(30).clamp(1, 100);
    let total_pages = ((total + page_size - 1) / page_size).max(1);
    let start = ((page - 1) * page_size) as usize;
    let items = items
        .into_iter()
        .skip(start)
        .take(page_size as usize)
        .collect();
    let formula = match key.as_str() {
        "delivery" => "有效交付按完成日计一次；协办、评审和智能体代办另列",
        "efficiency" | "on_time" => "截止时已完成数 ÷ 到期有效任务数",
        "quality" | "first_pass" => "首次通过数 ÷ 首次评审总数",
        "rework" => "已确认返工分钟 ÷ 已确认总分钟",
        "collaboration" => "实际完成的评审轮次，同人同轮只计一次",
        "pr_response" => "收到 PR 邀请至首次正式评审的中位时长",
        "ai" => "成功数 ÷（成功与失败数）",
        _ => "同类任务的前后等长周期百分点变化",
    }
    .to_owned();
    let result = EvidencePage {
        member,
        metric_key: key.clone(),
        formula,
        period,
        items,
        included_count,
        excluded_count,
        total,
        page,
        page_size,
        total_pages,
    };
    a.finish_audit("portrait.view.evidence", format!("{id}:{key}"))
        .await?;
    Ok(Json(result))
}

#[cfg(test)]
mod management_tests {
    use super::*;

    fn metric(key: &str, value: f64, samples: i64) -> calc::Metric {
        let percentage = matches!(key, "efficiency" | "quality");
        calc::Metric {
            key: key.into(),
            label: key.into(),
            value: Some(value),
            unit: if percentage { "%" } else { "项" }.into(),
            numerator: if percentage {
                value * samples as f64 / 100.0
            } else {
                value
            },
            denominator: percentage.then_some(samples as f64),
            sample_count: samples,
            previous_value: None,
            previous_numerator: 0.0,
            previous_denominator: None,
            change: None,
            change_pp: None,
            trend_allowed: false,
            disputed: false,
            formula: String::new(),
            gaps: vec![],
            details: json!({}),
            rule_version: "v1".into(),
            updated_at: None,
            peer_median: None,
            peer_count: None,
        }
    }

    fn summary(name: &str, metrics: Vec<calc::Metric>) -> MemberSummary {
        MemberSummary {
            member: MemberInfo {
                id: Uuid::new_v4(),
                name: name.into(),
                active: true,
                department: "研发部".into(),
                job_title: "后端工程师".into(),
            },
            has_data: true,
            delivery: 0.0,
            on_time_rate: None,
            on_time_numerator: 0.0,
            on_time_denominator: 0.0,
            first_pass_rate: None,
            first_pass_numerator: 0.0,
            first_pass_denominator: 0.0,
            gap_count: 0,
            metrics,
        }
    }

    #[test]
    fn focus_separates_strength_support_insufficient_samples_and_disputes() {
        let mut disputed = metric("efficiency", 100.0, 8);
        disputed.disputed = true;
        let focus = management_focus(
            &[
                summary("高效成员", vec![metric("efficiency", 96.0, 6)]),
                summary("低样本成员", vec![metric("quality", 60.0, 4)]),
                summary("待支持成员", vec![metric("efficiency", 65.0, 6)]),
                summary("核实中成员", vec![disputed]),
            ],
            5,
            &json!({}),
        );
        assert_eq!(focus.strengths.len(), 1);
        assert_eq!(focus.strengths[0].member.name, "高效成员");
        assert_eq!(focus.support.len(), 1);
        assert_eq!(focus.support[0].member.name, "待支持成员");
        assert_eq!(focus.data_attention.len(), 2);
        assert!(focus.data_attention.iter().any(|item| {
            item.member.name == "低样本成员" && item.detail.contains("达到 5 个后再判断")
        }));
        assert!(focus.data_attention.iter().any(|item| {
            item.member.name == "核实中成员" && item.detail.contains("暂停突出与待支持判断")
        }));
    }
}
