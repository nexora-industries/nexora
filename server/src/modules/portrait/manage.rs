//! Portrait administration, verification cases, improvement goals and notifications.
use super::*;
use chrono::Days;
use serde_json::json;
use std::time::Duration as StdDuration;

#[derive(Serialize, ToSchema, FromRow)]
pub(super) struct ScopeView {
    id: Uuid,
    viewer_membership_id: Uuid,
    viewer_name: String,
    subject_membership_id: Option<Uuid>,
    subject_name: Option<String>,
    project_id: Option<Uuid>,
    project_name: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct PortraitScopeInput {
    viewer_membership_id: Uuid,
    subject_membership_id: Option<Uuid>,
    project_id: Option<Uuid>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct ScopesInput {
    scopes: Vec<PortraitScopeInput>,
}

#[derive(Serialize, ToSchema, FromRow)]
pub(super) struct RuleVersion {
    version: i32,
    definition: Value,
    active: bool,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct PortraitRulesView {
    enabled: bool,
    ai_enabled: bool,
    min_samples: i32,
    versions: Vec<RuleVersion>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct PortraitRulesInput {
    enabled: bool,
    ai_enabled: bool,
    min_samples: i32,
    definition: Value,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CaseInput {
    metric_key: String,
    period_from: NaiveDate,
    period_to: NaiveDate,
    project_id: Option<Uuid>,
    fact_id: Option<Uuid>,
    explanation: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct CasePatch {
    status: String,
    resolution: String,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct GoalInput {
    suggestion_id: Option<Uuid>,
    metric_key: String,
    title: String,
    action: String,
    target_value: Option<f64>,
    review_date: NaiveDate,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct GoalPatch {
    target_value: Option<f64>,
    review_date: Option<NaiveDate>,
    status: Option<String>,
    review_note: Option<String>,
}

#[derive(Deserialize, ToSchema)]
pub(super) struct AttributesInput {
    department: String,
    job_title: String,
    manager_membership_id: Option<Uuid>,
    effective_from: NaiveDate,
    effective_to: Option<NaiveDate>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct PortraitMutation {
    request_id: Uuid,
    id: Uuid,
}

#[derive(Serialize, ToSchema, FromRow)]
pub(super) struct PortraitNotification {
    id: Uuid,
    kind: String,
    title: String,
    body: String,
    payload: Value,
    read_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct PortraitNotificationList {
    unread_count: i64,
    notifications: Vec<PortraitNotification>,
}

fn text(value: &str, min: usize, max: usize, message: &'static str) -> Result<String> {
    let value = value.trim();
    if value.chars().count() < min || value.chars().count() > max {
        Err(Error::invalid(message))
    } else {
        Ok(value.to_owned())
    }
}

fn require_permission(a: &mut Auth, permission: &str) -> bool {
    tenant_admin(a) || a.permissions.iter().any(|item| item == permission)
}

#[utoipa::path(get,path="/portraits/rules",responses((status=200,body=PortraitRulesView),(status=403)))]
pub(super) async fn get_rules(mut a: Auth) -> Result<Json<PortraitRulesView>> {
    a = a.require("portraits").await?;
    if !tenant_admin(&mut a) {
        ensure_enabled(&mut a).await?;
    }
    let settings: Option<(bool, bool, i32)> = sqlx::query_as(
        "SELECT enabled,ai_enabled,min_samples FROM portrait_tenant_settings WHERE tenant_id=current_tenant()",
    )
    .fetch_optional(&mut *a.tx)
    .await?;
    let versions: Vec<RuleVersion> = sqlx::query_as(
        "SELECT version,definition,active,created_at FROM portrait_rules ORDER BY version DESC LIMIT 30",
    )
    .fetch_all(&mut *a.tx)
    .await?;
    let (enabled, ai_enabled, min_samples) = settings.unwrap_or((true, false, 5));
    Ok(Json(PortraitRulesView {
        enabled,
        ai_enabled,
        min_samples,
        versions,
    }))
}

#[utoipa::path(put,path="/portraits/rules",request_body=PortraitRulesInput,responses((status=200,body=Change),(status=403),(status=422)))]
pub(super) async fn put_rules(
    mut a: Auth,
    Json(input): Json<PortraitRulesInput>,
) -> Result<Json<Change>> {
    a = a.require("portraits").await?;
    if !require_permission(&mut a, "portraits.rules") {
        return a.deny("portraits.rules", "rules").await;
    }
    if !(1..=100).contains(&input.min_samples) {
        return Err(Error::invalid("最小样本量应为 1 到 100"));
    }
    let definition = input.definition;
    if !definition.is_object() || definition.to_string().len() > 100_000 {
        return Err(Error::invalid("规则定义应为不超过 100 KB 的 JSON 对象"));
    }
    if definition
        .get("node_mappings")
        .is_some_and(|value| !value.is_object())
        || definition
            .get("job_targets")
            .is_some_and(|value| !value.is_object())
    {
        return Err(Error::invalid("节点映射和岗位目标应为 JSON 对象"));
    }
    let version: i32 = sqlx::query_scalar("SELECT COALESCE(max(version),0)+1 FROM portrait_rules")
        .fetch_one(&mut *a.tx)
        .await?;
    sqlx::query("UPDATE portrait_rules SET active=false WHERE active")
        .execute(&mut *a.tx)
        .await?;
    sqlx::query(
        "INSERT INTO portrait_rules(tenant_id,version,definition,active,created_by)
         VALUES(current_tenant(),$1,$2,true,$3)",
    )
    .bind(version)
    .bind(definition)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO portrait_tenant_settings(tenant_id,enabled,ai_enabled,min_samples,updated_by,updated_at)
         VALUES(current_tenant(),$1,$2,$3,$4,now()) ON CONFLICT(tenant_id) DO UPDATE SET
           enabled=EXCLUDED.enabled,ai_enabled=EXCLUDED.ai_enabled,min_samples=EXCLUDED.min_samples,
           updated_by=EXCLUDED.updated_by,updated_at=now()",
    )
    .bind(input.enabled)
    .bind(input.ai_enabled)
    .bind(input.min_samples)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish("portraits.rules", version).await
}

#[utoipa::path(get,path="/portraits/scopes",responses((status=200,body=[ScopeView]),(status=403)))]
pub(super) async fn get_scopes(mut a: Auth) -> Result<Json<Vec<ScopeView>>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let admin = tenant_admin(&mut a);
    if !admin && !a.permissions.iter().any(|item| item == "portraits.team") {
        return a.deny("portraits.scopes", "scopes").await;
    }
    Ok(Json(sqlx::query_as(
        "SELECT s.id,s.viewer_membership_id,v.name viewer_name,s.subject_membership_id,m.name subject_name,
           s.project_id,p.name project_name,s.created_at
         FROM portrait_scopes s JOIN memberships v ON v.id=s.viewer_membership_id
         LEFT JOIN memberships m ON m.id=s.subject_membership_id
         LEFT JOIN projects p ON p.id=s.project_id
         WHERE $1 OR s.viewer_membership_id=$2 ORDER BY v.name,m.name,p.name,s.id",
    )
    .bind(admin)
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?))
}

#[utoipa::path(put,path="/portraits/scopes",request_body=ScopesInput,responses((status=200,body=Change),(status=403),(status=422)))]
pub(super) async fn put_scopes(
    mut a: Auth,
    Json(input): Json<ScopesInput>,
) -> Result<Json<Change>> {
    a = a.require("portraits").await?;
    if !tenant_admin(&mut a) {
        return a.deny("portraits.scopes", "scopes").await;
    }
    if input.scopes.len() > 2000 {
        return Err(Error::invalid("一次最多维护 2000 条授权范围"));
    }
    for scope in &input.scopes {
        if (scope.subject_membership_id.is_none()) == (scope.project_id.is_none()) {
            return Err(Error::invalid("每条范围必须且只能指定成员或项目"));
        }
        let valid: bool = if let Some(subject) = scope.subject_membership_id {
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE id=$1)")
                .bind(subject)
                .fetch_one(&mut *a.tx)
                .await?
        } else {
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE id=$1)")
                .bind(scope.project_id.unwrap())
                .fetch_one(&mut *a.tx)
                .await?
        };
        let viewer: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE id=$1)")
                .bind(scope.viewer_membership_id)
                .fetch_one(&mut *a.tx)
                .await?;
        if !valid || !viewer {
            return Err(Error::invalid("授权成员或项目不存在"));
        }
    }
    sqlx::query("DELETE FROM portrait_scopes")
        .execute(&mut *a.tx)
        .await?;
    for scope in &input.scopes {
        sqlx::query(
            "INSERT INTO portrait_scopes(tenant_id,viewer_membership_id,subject_membership_id,project_id,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4) ON CONFLICT DO NOTHING",
        )
        .bind(scope.viewer_membership_id)
        .bind(scope.subject_membership_id)
        .bind(scope.project_id)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
    }
    a.finish("portraits.scopes", input.scopes.len()).await
}

#[utoipa::path(put,path="/portraits/members/{id}/attributes",request_body=AttributesInput,responses((status=200,body=PortraitMutation),(status=403),(status=422)))]
pub(super) async fn put_attributes(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<AttributesInput>,
) -> Result<Json<PortraitMutation>> {
    a = a.require("portraits").await?;
    if !tenant_admin(&mut a) {
        return a.deny("portraits.attributes", id).await;
    }
    authorize_member(&mut a, id, input.effective_from).await?;
    if input
        .effective_to
        .is_some_and(|to| to < input.effective_from)
    {
        return Err(Error::invalid("属性生效日期应首尾有序"));
    }
    if input.department.chars().count() > 100 || input.job_title.chars().count() > 100 {
        return Err(Error::invalid("部门和岗位均不能超过 100 字"));
    }
    if let Some(manager) = input.manager_membership_id {
        let exists: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE id=$1)")
                .bind(manager)
                .fetch_one(&mut *a.tx)
                .await?;
        if !exists || manager == id {
            return Err(Error::invalid("汇报关系成员不正确"));
        }
    }
    let overlap: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM portrait_member_attributes WHERE membership_id=$1
           AND effective_from<=COALESCE($3,'9999-12-31'::date)
           AND (effective_to IS NULL OR effective_to>=$2))",
    )
    .bind(id)
    .bind(input.effective_from)
    .bind(input.effective_to)
    .fetch_one(&mut *a.tx)
    .await?;
    if overlap {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "attribute_overlap",
            "同一成员的属性生效区间不能重叠",
        ));
    }
    let attribute_id: Uuid = sqlx::query_scalar(
        "INSERT INTO portrait_member_attributes(tenant_id,membership_id,department,job_title,
           manager_membership_id,effective_from,effective_to,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(id)
    .bind(input.department.trim())
    .bind(input.job_title.trim())
    .bind(input.manager_membership_id)
    .bind(input.effective_from)
    .bind(input.effective_to)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("portraits.attributes", id).await?;
    Ok(Json(PortraitMutation {
        request_id,
        id: attribute_id,
    }))
}

async fn metric_snapshot(
    a: &mut Auth,
    target: Uuid,
    from: NaiveDate,
    to: NaiveDate,
    project: Option<Uuid>,
    key: &str,
) -> Result<Value> {
    let query = PortraitQuery {
        from: Some(from),
        to: Some(to),
        project_id: project,
        ..Default::default()
    };
    let period = period(&query)?;
    let current = facts_for(a, target, from, to, project, false).await?;
    let previous = facts_for(
        a,
        target,
        period.previous_from,
        period.previous_to,
        project,
        false,
    )
    .await?;
    let (samples, version) = settings(a).await?;
    let disputed = disputed(a, target, period).await?;
    let metrics = calc::calculate(&current, &previous, samples, &disputed, version, None);
    Ok(calc::metric(&metrics, key)
        .map(|metric| json!(metric))
        .unwrap_or(Value::Null))
}

#[utoipa::path(post,path="/portraits/cases",request_body=CaseInput,responses((status=200,body=PortraitMutation),(status=403),(status=422)))]
pub(super) async fn create_case(
    mut a: Auth,
    Json(input): Json<CaseInput>,
) -> Result<Json<PortraitMutation>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let explanation = text(&input.explanation, 2, 2000, "核实说明应为 2 到 2000 字")?;
    evidence_kinds(&input.metric_key)?;
    if input.period_to < input.period_from || (input.period_to - input.period_from).num_days() > 400
    {
        return Err(Error::invalid("核实统计日期不正确"));
    }
    let member = a.member;
    let before = metric_snapshot(
        &mut a,
        member,
        input.period_from,
        input.period_to,
        input.project_id,
        &input.metric_key,
    )
    .await?;
    if let Some(fact_id) = input.fact_id {
        let projects = visible_projects(&mut a, member).await?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM portrait_facts WHERE id=$1 AND membership_id=$2 AND project_id=ANY($3))",
        )
        .bind(fact_id)
        .bind(a.member)
        .bind(projects)
        .fetch_one(&mut *a.tx)
        .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "证据不存在或不在可见范围内",
            ));
        }
    }
    let case_id: Uuid = sqlx::query_scalar(
        "INSERT INTO portrait_cases(tenant_id,membership_id,metric_key,period_from,period_to,project_id,fact_id,
           explanation,before_result) VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8) RETURNING id",
    )
    .bind(a.member)
    .bind(&input.metric_key)
    .bind(input.period_from)
    .bind(input.period_to)
    .bind(input.project_id)
    .bind(input.fact_id)
    .bind(explanation)
    .bind(before)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("portrait.case.create", case_id).await?;
    Ok(Json(PortraitMutation {
        request_id,
        id: case_id,
    }))
}

#[utoipa::path(patch,path="/portraits/cases/{id}",request_body=CasePatch,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
pub(super) async fn patch_case(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<CasePatch>,
) -> Result<Json<Change>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    if !require_permission(&mut a, "portraits.cases") {
        return a.deny("portraits.cases", id).await;
    }
    if !matches!(input.status.as_str(), "pending" | "resolved" | "rejected") {
        return Err(Error::invalid("核实状态不正确"));
    }
    let resolution = text(&input.resolution, 2, 2000, "处理理由应为 2 到 2000 字")?;
    let row: Option<(Uuid, String, NaiveDate, NaiveDate, Option<Uuid>)> = sqlx::query_as(
        "SELECT membership_id,metric_key,period_from,period_to,project_id FROM portrait_cases WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((target, key, from, to, project)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "核实单不存在",
        ));
    };
    authorize_member(&mut a, target, to).await?;
    let after = if input.status == "pending" {
        Value::Null
    } else {
        metric_snapshot(&mut a, target, from, to, project, &key).await?
    };
    sqlx::query(
        "UPDATE portrait_cases SET status=$2,resolution=$3,handled_by=$4,handled_at=now(),after_result=$5,updated_at=now()
         WHERE id=$1",
    )
    .bind(id)
    .bind(&input.status)
    .bind(&resolution)
    .bind(a.member)
    .bind(after)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO portrait_notifications(tenant_id,membership_id,kind,dedupe_key,title,body,payload)
         VALUES(current_tenant(),$1,'case_updated',$2,'画像核实进度已更新',$3,$4)
         ON CONFLICT(tenant_id,membership_id,dedupe_key) DO UPDATE SET title=EXCLUDED.title,
           body=EXCLUDED.body,payload=EXCLUDED.payload,read_at=NULL,created_at=now()",
    )
    .bind(target)
    .bind(format!("case:{id}:{}", input.status))
    .bind(if input.status == "resolved" { "核实单已处理，请查看前后结果" } else if input.status == "rejected" { "核实单未确认数据错误，请查看处理理由" } else { "核实单已重新打开" })
    .bind(json!({"case_id":id,"status":input.status,"resolution":resolution}))
    .execute(&mut *a.tx)
    .await?;
    a.finish("portrait.case.patch", id).await
}

#[utoipa::path(post,path="/portraits/goals",request_body=GoalInput,responses((status=200,body=PortraitMutation),(status=403),(status=422)))]
pub(super) async fn create_goal(
    mut a: Auth,
    Json(input): Json<GoalInput>,
) -> Result<Json<PortraitMutation>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let title = text(&input.title, 2, 120, "改进项标题应为 2 到 120 字")?;
    let action = text(&input.action, 2, 2000, "改进行动应为 2 到 2000 字")?;
    evidence_kinds(&input.metric_key)?;
    if input.target_value.is_some_and(|value| !value.is_finite()) {
        return Err(Error::invalid("目标值不正确"));
    }
    let suggestion: Option<(NaiveDate, NaiveDate, Option<f64>)> =
        if let Some(id) = input.suggestion_id {
            sqlx::query_as(
                "SELECT period_from,period_to,baseline_value::float8 FROM portrait_suggestions
             WHERE id=$1 AND membership_id=$2 AND metric_key=$3",
            )
            .bind(id)
            .bind(a.member)
            .bind(&input.metric_key)
            .fetch_optional(&mut *a.tx)
            .await?
        } else {
            None
        };
    if input.suggestion_id.is_some() && suggestion.is_none() {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "建议不存在或不属于本人",
        ));
    }
    let (from, to, baseline) = if let Some(value) = suggestion {
        value
    } else {
        let to = sync::beijing_today().pred_opt().unwrap();
        (to - Days::new(27), to, None)
    };
    let member = a.member;
    let snapshot = metric_snapshot(&mut a, member, from, to, None, &input.metric_key).await?;
    let baseline = baseline.or_else(|| snapshot.get("value").and_then(Value::as_f64));
    let goal_id: Uuid = sqlx::query_scalar(
        "INSERT INTO portrait_goals(tenant_id,membership_id,suggestion_id,metric_key,title,action,
           baseline_from,baseline_to,baseline_value,target_value,review_date)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10) RETURNING id",
    )
    .bind(a.member)
    .bind(input.suggestion_id)
    .bind(&input.metric_key)
    .bind(title)
    .bind(action)
    .bind(from)
    .bind(to)
    .bind(baseline)
    .bind(input.target_value)
    .bind(input.review_date)
    .fetch_one(&mut *a.tx)
    .await?;
    if let Some(suggestion) = input.suggestion_id {
        sqlx::query(
            "UPDATE portrait_suggestions SET status='adopted',updated_at=now() WHERE id=$1",
        )
        .bind(suggestion)
        .execute(&mut *a.tx)
        .await?;
    }
    let request_id = a.finish_id("portrait.goal.create", goal_id).await?;
    Ok(Json(PortraitMutation {
        request_id,
        id: goal_id,
    }))
}

#[utoipa::path(patch,path="/portraits/goals/{id}",request_body=GoalPatch,responses((status=200,body=PortraitMutation),(status=403),(status=404),(status=422)))]
pub(super) async fn patch_goal(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<GoalPatch>,
) -> Result<Json<PortraitMutation>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let row: Option<(String, NaiveDate, NaiveDate, NaiveDate)> = sqlx::query_as(
        "SELECT metric_key,baseline_from,baseline_to,review_date FROM portrait_goals WHERE id=$1 AND membership_id=$2 FOR UPDATE",
    )
    .bind(id)
    .bind(a.member)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((key, baseline_from, baseline_to, old_review)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "改进项不存在",
        ));
    };
    if let Some(status) = &input.status {
        if !matches!(status.as_str(), "active" | "completed" | "cancelled") {
            return Err(Error::invalid("改进项状态不正确"));
        }
    }
    if input.target_value.is_some_and(|value| !value.is_finite()) {
        return Err(Error::invalid("目标值不正确"));
    }
    let review_date = input.review_date.unwrap_or(old_review);
    let status = input.status.as_deref().unwrap_or("active");
    let current_value = if status == "completed" {
        let days = (baseline_to - baseline_from).num_days() as u64 + 1;
        let from = review_date - Days::new(days);
        let member = a.member;
        let snapshot = metric_snapshot(&mut a, member, from, review_date, None, &key).await?;
        snapshot.get("value").and_then(Value::as_f64)
    } else {
        None
    };
    sqlx::query(
        "UPDATE portrait_goals SET target_value=COALESCE($2,target_value),review_date=$3,status=$4,
           review_note=COALESCE($5,review_note),current_value=COALESCE($6,current_value),updated_at=now(),
           completed_at=CASE WHEN $4='completed' THEN now() ELSE NULL END WHERE id=$1",
    )
    .bind(id)
    .bind(input.target_value)
    .bind(review_date)
    .bind(status)
    .bind(input.review_note.as_deref())
    .bind(current_value)
    .execute(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("portrait.goal.patch", id).await?;
    Ok(Json(PortraitMutation { request_id, id }))
}

#[utoipa::path(get,path="/portraits/notifications",responses((status=200,body=PortraitNotificationList),(status=403),(status=404)))]
pub(super) async fn notifications(mut a: Auth) -> Result<Json<PortraitNotificationList>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let notifications: Vec<PortraitNotification> = sqlx::query_as(
        "SELECT id,kind,title,body,payload,read_at,created_at FROM portrait_notifications
         WHERE membership_id=$1 ORDER BY created_at DESC LIMIT 200",
    )
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    let unread_count = notifications
        .iter()
        .filter(|item| item.read_at.is_none())
        .count() as i64;
    Ok(Json(PortraitNotificationList {
        unread_count,
        notifications,
    }))
}

#[utoipa::path(post,path="/portraits/notifications/{id}/read",responses((status=200,body=Change),(status=403),(status=404)))]
pub(super) async fn read_notification(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    a = a.require("portraits").await?;
    ensure_enabled(&mut a).await?;
    let updated = sqlx::query("UPDATE portrait_notifications SET read_at=COALESCE(read_at,now()) WHERE id=$1 AND membership_id=$2")
        .bind(id)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "提醒不存在"));
    }
    a.finish("portrait.notification.read", id).await
}

pub(super) async fn refresh_rule_suggestions(
    a: &mut Auth,
    target: Uuid,
    period: Period,
    facts: &[Fact],
    metrics: &[calc::Metric],
) -> Result<()> {
    for metric in metrics {
        if metric.disputed {
            continue;
        }
        let (title, summary, target_value) = match metric.key.as_str() {
            "efficiency" if metric.trend_allowed && metric.change_pp.is_some_and(|change| change < 0.0) => (
                "按时完成率下降，建议核对到期任务",
                format!("同类任务按时完成率下降 {:.2} 个百分点。先区分外部等待与可提前检查的事项。", metric.change_pp.unwrap_or(0.0)),
                metric.previous_value,
            ),
            "quality" if metric.trend_allowed && metric.change_pp.is_some_and(|change| change < 0.0) => (
                "首次通过率下降，建议复盘退回原因",
                format!("同类事项首次通过率变化 {:.2} 个百分点。退回后重提未重复计数，请按首次结论核对证据。", metric.change_pp.unwrap_or(0.0)),
                metric.previous_value,
            ),
            "ai" if metric.sample_count >= 5 && metric.value.is_some_and(|value| value < 80.0) => (
                "委托成功率偏低，建议检查任务输入",
                "仅统计成功与失败终态；取消和执行中未进入分母。可从失败委托的输入与验证步骤开始复盘。".into(),
                Some(80.0),
            ),
            _ => continue,
        };
        sqlx::query(
            "INSERT INTO portrait_suggestions(tenant_id,membership_id,metric_key,period_from,period_to,kind,
               title,summary,evidence_ids,baseline_value,suggested_target)
             VALUES(current_tenant(),$1,$2,$3,$4,'rule',$5,$6,$7,$8,$9)
             ON CONFLICT(tenant_id,membership_id,metric_key,period_from,period_to,kind) DO UPDATE SET
               title=EXCLUDED.title,summary=EXCLUDED.summary,evidence_ids=EXCLUDED.evidence_ids,
               baseline_value=EXCLUDED.baseline_value,suggested_target=EXCLUDED.suggested_target,updated_at=now()",
        )
        .bind(target)
        .bind(&metric.key)
        .bind(period.from)
        .bind(period.to)
        .bind(title)
        .bind(summary)
        .bind(calc::evidence_ids(facts, &metric.key))
        .bind(metric.value)
        .bind(target_value)
        .execute(&mut *a.tx)
        .await?;
    }
    Ok(())
}

fn ai_numbers(text: &str) -> Vec<f64> {
    let mut values = vec![];
    let mut current = String::new();
    for character in text.chars() {
        if character.is_ascii_digit() || (character == '.' && !current.is_empty()) {
            current.push(character);
        } else {
            if !current.is_empty() {
                if let Ok(value) = current.parse::<f64>() {
                    values.push(value);
                }
                current.clear();
            }
        }
    }
    if !current.is_empty() {
        if let Ok(value) = current.parse::<f64>() {
            values.push(value);
        }
    }
    values
}

fn validated_ai_items(
    value: Value,
    portrait: &PersonalPortrait,
    evidence: &HashMap<String, Vec<Uuid>>,
) -> Vec<(String, String, String, Vec<Uuid>, Option<f64>, Option<f64>)> {
    let allowed_numbers: Vec<f64> = portrait
        .metrics
        .iter()
        .flat_map(|metric| {
            [
                metric.value,
                metric.previous_value,
                metric.change,
                metric.change_pp,
                Some(metric.numerator),
                metric.denominator,
                Some(metric.sample_count as f64),
                Some(metric.previous_numerator),
                metric.previous_denominator,
            ]
        })
        .flatten()
        .filter(|value| value.is_finite())
        .collect();
    value
        .get("suggestions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .take(6)
        .filter_map(|item| {
            let key = item.get("metric_key")?.as_str()?.to_owned();
            let metric = portrait.metrics.iter().find(|metric| metric.key == key)?;
            if metric.disputed || metric.sample_count < portrait.min_samples {
                return None;
            }
            let title = text(item.get("title")?.as_str()?, 2, 120, "").ok()?;
            let summary = text(item.get("summary")?.as_str()?, 2, 1200, "").ok()?;
            let baseline = item.get("baseline_value").and_then(Value::as_f64);
            if baseline.is_some_and(|value| {
                metric
                    .value
                    .is_none_or(|expected| (value - expected).abs() > 0.011)
            }) {
                return None;
            }
            let target = item.get("suggested_target").and_then(Value::as_f64);
            if target.is_some_and(|value| {
                !value.is_finite() || (metric.unit == "%" && !(0.0..=100.0).contains(&value))
            }) {
                return None;
            }
            let ids: Vec<Uuid> = match item.get("evidence_ids") {
                Some(Value::Array(items)) => items
                    .iter()
                    .filter_map(|item| item.as_str()?.parse::<Uuid>().ok())
                    .collect(),
                _ => evidence.get(&key).cloned().unwrap_or_default(),
            };
            let permitted = evidence.get(&key).cloned().unwrap_or_default();
            if ids.iter().any(|id| !permitted.contains(id)) {
                return None;
            }
            let mut numeric_allowed = allowed_numbers.clone();
            if let Some(target) = target {
                numeric_allowed.push(target);
            }
            if ai_numbers(&format!("{title} {summary}"))
                .into_iter()
                .any(|number| {
                    !numeric_allowed
                        .iter()
                        .any(|allowed| (number - allowed).abs() <= 0.011)
                })
            {
                return None;
            }
            Some((key, title, summary, ids, baseline.or(metric.value), target))
        })
        .take(3)
        .collect()
}

/// AI receives only approved numeric metrics, broad gap counts and opaque fact
/// identifiers. Every returned number and citation is checked before storage;
/// any failure leaves the already-computed rule results in place.
pub(super) async fn apply_ai_diagnostics(a: &mut Auth, portrait: &mut PersonalPortrait) {
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT ai_enabled FROM portrait_tenant_settings WHERE tenant_id=current_tenant() AND enabled",
    )
    .fetch_optional(&mut *a.tx)
    .await
    .unwrap_or(None);
    if enabled != Some(true) {
        return;
    }
    portrait.ai_enabled = true;
    portrait.ai_status = "unavailable".into();
    let facts = match facts_for(
        a,
        portrait.member.id,
        portrait.period.from,
        portrait.period.to,
        None,
        false,
    )
    .await
    {
        Ok(facts) => facts,
        Err(_) => return,
    };
    let mut evidence = HashMap::new();
    for metric in &portrait.metrics {
        evidence.insert(metric.key.clone(), calc::evidence_ids(&facts, &metric.key));
    }
    let sanitized: Vec<Value> = portrait.metrics.iter().filter(|metric| {
        !metric.disputed && metric.sample_count >= portrait.min_samples && metric.value.is_some()
    }).map(|metric| json!({
        "key":metric.key,"value":metric.value,"unit":metric.unit,"numerator":metric.numerator,
        "denominator":metric.denominator,"previous_value":metric.previous_value,"change_pp":metric.change_pp,
        "sample_count":metric.sample_count,"gap_count":metric.gaps.len(),"evidence_ids":evidence.get(&metric.key)
    })).collect();
    if sanitized.is_empty() {
        portrait.ai_status = "insufficient_samples".into();
        return;
    }
    let provider: Option<(String, String, String, String)> = sqlx::query_as(
        "SELECT p.kind,p.base_url,p.api_key,m.identifier FROM models m JOIN providers p ON p.id=m.provider_id
         WHERE m.active AND p.active ORDER BY p.created_at,m.created_at LIMIT 1",
    )
    .fetch_optional(&mut *a.tx)
    .await
    .unwrap_or(None);
    let Some((kind, base_url, api_key, model)) = provider else {
        return;
    };
    let prompt = json!({
        "period_days":portrait.period.days,"metrics":sanitized,
        "instruction":"仅依据这些脱敏指标整理优势、待核实事项和可执行建议。不得推断个人责任，不得创造数字。"
    });
    let generated = if kind == "mock" {
        let items: Vec<Value> = portrait.metrics.iter().filter(|metric| {
            !metric.disputed && metric.sample_count >= portrait.min_samples && metric.value.is_some()
        }).filter_map(|metric| {
            let change = metric.change_pp.unwrap_or(0.0);
            Some(json!({"metric_key":metric.key,"title":if change < 0.0 {"建议核对下降指标的证据"} else {"保持当前有效工作方式"},
                "summary":if change < 0.0 {format!("本期同类指标变化 {:.2} 个百分点，请结合证据核实原因。",change)}
                    else {"本期样本已达到规则要求，建议保持现有检查方式并在复盘日复核。".into()},
                "evidence_ids":evidence.get(&metric.key),"baseline_value":metric.value,
                "suggested_target":if metric.unit=="%" {metric.previous_value} else {None}}))
        }).take(3).collect();
        Some(json!({"suggestions":items}))
    } else {
        let base = base_url.trim().trim_end_matches('/');
        if base.is_empty() || !(base.starts_with("https://") || base.starts_with("http://")) {
            return;
        }
        let url = if kind == "azure" {
            base.to_owned()
        } else {
            format!("{base}/chat/completions")
        };
        let client = match reqwest::Client::builder()
            .timeout(StdDuration::from_secs(8))
            .build()
        {
            Ok(client) => client,
            Err(_) => return,
        };
        let mut request = client.post(url).json(&json!({
            "model":model,"temperature":0,"messages":[
                {"role":"system","content":"只返回 JSON 对象 suggestions，最多 3 项。每项含 metric_key、title、summary、evidence_ids、baseline_value、suggested_target；正文不要包含证据 UUID。"},
                {"role":"user","content":prompt.to_string()}
            ]
        }));
        if !api_key.trim().is_empty() {
            request = if kind == "azure" {
                request.header("api-key", api_key)
            } else {
                request.bearer_auth(api_key)
            };
        }
        let response = match request.send().await {
            Ok(response) if response.status().is_success() => response,
            _ => return,
        };
        let body: Value = match response.json().await {
            Ok(body) => body,
            Err(_) => return,
        };
        let content = body
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|items| items.first())
            .and_then(|item| item.get("message"))
            .and_then(|message| message.get("content"));
        match content {
            Some(Value::Object(_)) => content.cloned(),
            Some(Value::String(content)) => {
                let stripped = content
                    .trim()
                    .trim_start_matches("```json")
                    .trim_start_matches("```")
                    .trim_end_matches("```")
                    .trim();
                serde_json::from_str(stripped).ok()
            }
            _ => None,
        }
    };
    let Some(generated) = generated else {
        return;
    };
    let items = validated_ai_items(generated, portrait, &evidence);
    if items.is_empty() {
        portrait.ai_status = "fallback".into();
        return;
    }
    let mut stored = 0;
    for (key, title, summary, ids, baseline, target) in items {
        let result = sqlx::query(
            "INSERT INTO portrait_suggestions(tenant_id,membership_id,metric_key,period_from,period_to,kind,
               title,summary,evidence_ids,baseline_value,suggested_target)
             VALUES(current_tenant(),$1,$2,$3,$4,'ai',$5,$6,$7,$8,$9)
             ON CONFLICT(tenant_id,membership_id,metric_key,period_from,period_to,kind) DO UPDATE SET
               title=EXCLUDED.title,summary=EXCLUDED.summary,evidence_ids=EXCLUDED.evidence_ids,
               baseline_value=EXCLUDED.baseline_value,suggested_target=EXCLUDED.suggested_target,updated_at=now()",
        )
        .bind(portrait.member.id)
        .bind(&key)
        .bind(portrait.period.from)
        .bind(portrait.period.to)
        .bind(title)
        .bind(summary)
        .bind(ids)
        .bind(baseline)
        .bind(target)
        .execute(&mut *a.tx)
        .await;
        if result.is_ok() {
            stored += 1;
        }
    }
    if stored > 0 {
        portrait.ai_status = "ready".into();
        if let Ok(suggestions) = load_suggestions(a, portrait.member.id, portrait.period).await {
            portrait.suggestions = suggestions;
        }
    } else {
        portrait.ai_status = "fallback".into();
    }
}

pub(crate) async fn dispatch_tenant(pool: &sqlx::PgPool, tenant: Uuid) -> Result<usize> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    let enabled: Option<bool> = sqlx::query_scalar(
        "SELECT enabled FROM portrait_tenant_settings WHERE tenant_id=current_tenant()",
    )
    .fetch_optional(&mut *tx)
    .await?;
    if enabled == Some(false) {
        tx.commit().await?;
        return Ok(0);
    }
    let today = sync::beijing_today();
    let count = sqlx::query(
        "INSERT INTO portrait_notifications(tenant_id,membership_id,kind,dedupe_key,title,body,payload)
         SELECT tenant_id,membership_id,CASE WHEN review_date<$1 THEN 'goal_overdue' ELSE 'goal_due' END,
           'goal:'||id::text||':'||$1::text,
           CASE WHEN review_date<$1 THEN '改进项复盘已逾期' ELSE '改进项已到复盘日' END,
           title||'：'||action,jsonb_build_object('goal_id',id,'metric_key',metric_key,'review_date',review_date)
         FROM portrait_goals WHERE status='active' AND review_date<=$1
         ON CONFLICT(tenant_id,membership_id,dedupe_key) DO NOTHING",
    )
    .bind(today)
    .execute(&mut *tx)
    .await?
    .rows_affected() as usize;
    tx.commit().await?;
    Ok(count)
}
