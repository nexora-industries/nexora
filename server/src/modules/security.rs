use super::repository::{field_error, git_internal, load_repo, repo_not_found};
use super::*;
use crate::git;
use axum::extract::{Query, State};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(security_alerts, security_alert_create))
        .routes(routes!(security_alert_get, security_alert_update))
        .routes(routes!(security_summary))
        .routes(routes!(security_scan))
}

fn sha256_hex(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    digit_hex(&digest)
}

fn digit_hex(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        hex.push_str(&format!("{byte:02x}"));
    }
    hex
}

fn valid_kind(kind: &str) -> bool {
    matches!(kind, "secret" | "dependency" | "code")
}

fn valid_severity(severity: &str) -> bool {
    matches!(severity, "low" | "medium" | "high" | "critical")
}

fn aggregate_fingerprint(
    kind: &str,
    rule_id: &str,
    path: &str,
    line: Option<i32>,
    title: &str,
) -> String {
    sha256_hex(&format!(
        "{kind}|{rule_id}|{path}|{}|{title}",
        line.map(|line| line.to_string()).unwrap_or_default()
    ))
}

async fn resolve_member(tx: &mut Tx, value: Option<&str>) -> Result<Option<Uuid>> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let id: Option<Uuid> = if let Ok(uuid) = Uuid::parse_str(value) {
        sqlx::query_scalar(
            "SELECT id FROM memberships WHERE tenant_id=current_tenant() AND id=$1 AND active",
        )
        .bind(uuid)
        .fetch_optional(&mut **tx)
        .await?
    } else {
        sqlx::query_scalar(
            "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
             WHERE m.tenant_id=current_tenant() AND u.username=$1 AND m.active",
        )
        .bind(value)
        .fetch_optional(&mut **tx)
        .await?
    };
    let Some(id) = id else {
        return Err(field_error("assignee", "负责人不存在或已停用"));
    };
    Ok(Some(id))
}

async fn validate_pull_request(tx: &mut Tx, repo_id: Uuid, pull_request_id: Uuid) -> Result<()> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM pull_requests
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2)",
    )
    .bind(repo_id)
    .bind(pull_request_id)
    .fetch_one(&mut **tx)
    .await?;
    if !exists {
        return Err(field_error(
            "linked_pull_request_id",
            "关联的合并请求不存在",
        ));
    }
    Ok(())
}

async fn record_event(
    tx: &mut Tx,
    repo_id: Uuid,
    kind: &str,
    actor: Option<Uuid>,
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

#[derive(FromRow)]
struct AlertRow {
    severity: String,
    state: String,
    assignee_membership_id: Option<Uuid>,
    linked_pull_request_id: Option<Uuid>,
    resolved_at: Option<DateTime<Utc>>,
    resolved_by: Option<Uuid>,
    waiver_reason: String,
    waiver_expires_at: Option<DateTime<Utc>>,
    waived_by: Option<Uuid>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct AlertView {
    id: Uuid,
    repository_id: Uuid,
    kind: String,
    severity: String,
    title: String,
    description: String,
    rule_id: String,
    path: String,
    line: Option<i32>,
    commit_oid: String,
    fingerprint: String,
    state: String,
    assignee_membership_id: Option<Uuid>,
    assignee_name: Option<String>,
    assignee_username: Option<String>,
    linked_pull_request_id: Option<Uuid>,
    linked_pull_request_number: Option<i32>,
    source: String,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    resolved_at: Option<DateTime<Utc>>,
    resolved_by: Option<Uuid>,
    waiver_reason: String,
    waiver_expires_at: Option<DateTime<Utc>>,
    waived_by: Option<Uuid>,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

const ALERT_VIEW_SELECT: &str = "SELECT a.id,a.repository_id,a.kind,a.severity,a.title,
    a.description,a.rule_id,a.path,a.line,a.commit_oid,a.fingerprint,a.state,
    a.assignee_membership_id,m.name assignee_name,u.username assignee_username,
    a.linked_pull_request_id,p.number linked_pull_request_number,a.source,
    a.first_seen_at,a.last_seen_at,a.resolved_at,a.resolved_by,a.waiver_reason,
    a.waiver_expires_at,a.waived_by,a.created_by,a.created_at,a.updated_at
    FROM security_alerts a
    LEFT JOIN memberships m ON m.id=a.assignee_membership_id
    LEFT JOIN users u ON u.id=m.user_id
    LEFT JOIN pull_requests p ON p.id=a.linked_pull_request_id";

async fn load_alert(tx: &mut Tx, repo_id: Uuid, alert_id: Uuid) -> Result<Option<AlertRow>> {
    Ok(sqlx::query_as(
        "SELECT severity,state,assignee_membership_id,linked_pull_request_id,
           resolved_at,resolved_by,waiver_reason,waiver_expires_at,waived_by
         FROM security_alerts
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(repo_id)
    .bind(alert_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn alert_view(tx: &mut Tx, repo_id: Uuid, alert_id: Uuid) -> Result<AlertView> {
    sqlx::query_as(&format!(
        "{ALERT_VIEW_SELECT}
         WHERE a.tenant_id=current_tenant() AND a.repository_id=$1 AND a.id=$2"
    ))
    .bind(repo_id)
    .bind(alert_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(Error::from)
}

#[derive(Deserialize, IntoParams)]
struct AlertFilters {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[utoipa::path(get,path="/repositories/{id}/security/alerts",params(AlertFilters),responses((status=200,body=[AlertView]),(status=403),(status=404)))]
async fn security_alerts(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<AlertFilters>,
) -> Result<Json<Vec<AlertView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    sqlx::query(
        "UPDATE security_alerts SET state='open',waiver_reason='',waiver_expires_at=NULL,
           waived_by=NULL,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND state='dismissed'
           AND waiver_expires_at IS NOT NULL AND waiver_expires_at<=now()",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<AlertView> = sqlx::query_as(&format!(
        "{ALERT_VIEW_SELECT}
         WHERE a.tenant_id=current_tenant() AND a.repository_id=$1
           AND ($2::text IS NULL OR a.kind=$2)
           AND ($3::text IS NULL OR a.severity=$3)
           AND ($4::text IS NULL OR a.state=$4)
         ORDER BY a.state,a.severity DESC,a.updated_at DESC LIMIT $5"
    ))
    .bind(id)
    .bind(filters.kind.as_deref())
    .bind(filters.severity.as_deref())
    .bind(filters.state.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct AlertInput {
    kind: String,
    severity: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    rule_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    line: Option<i32>,
    #[serde(default)]
    commit_oid: Option<String>,
    #[serde(default)]
    fingerprint: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    linked_pull_request_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
struct AlertCreated {
    request_id: Uuid,
    alert_id: Uuid,
    state: String,
    fingerprint: String,
}

#[allow(clippy::too_many_arguments)]
async fn upsert_alert(
    tx: &mut Tx,
    repo_id: Uuid,
    kind: &str,
    severity: &str,
    title: &str,
    description: &str,
    rule_id: &str,
    path: &str,
    line: Option<i32>,
    commit_oid: &str,
    fingerprint: &str,
    source: &str,
    actor: Option<Uuid>,
) -> Result<(Uuid, bool)> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM security_alerts
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND kind=$2 AND fingerprint=$3",
    )
    .bind(repo_id)
    .bind(kind)
    .bind(fingerprint)
    .fetch_optional(&mut **tx)
    .await?;
    let created = existing.is_none();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO security_alerts(tenant_id,repository_id,kind,severity,title,
           description,rule_id,path,line,commit_oid,fingerprint,state,source,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'open',$11,$12)
         ON CONFLICT(tenant_id,repository_id,kind,fingerprint) DO UPDATE
           SET severity=EXCLUDED.severity,title=EXCLUDED.title,
               description=EXCLUDED.description,rule_id=EXCLUDED.rule_id,
               path=EXCLUDED.path,line=EXCLUDED.line,commit_oid=EXCLUDED.commit_oid,
               state=CASE WHEN security_alerts.state='resolved' THEN 'open'
                          WHEN security_alerts.state='dismissed'
                               AND security_alerts.waiver_expires_at IS NOT NULL
                               AND security_alerts.waiver_expires_at<=now() THEN 'open'
                          ELSE security_alerts.state END,
               resolved_at=CASE WHEN security_alerts.state='resolved' THEN NULL
                                ELSE security_alerts.resolved_at END,
               resolved_by=CASE WHEN security_alerts.state='resolved' THEN NULL
                                ELSE security_alerts.resolved_by END,
               last_seen_at=now(),updated_at=now()
         RETURNING id",
    )
    .bind(repo_id)
    .bind(kind)
    .bind(severity)
    .bind(title)
    .bind(description)
    .bind(rule_id)
    .bind(path)
    .bind(line)
    .bind(commit_oid)
    .bind(fingerprint)
    .bind(source)
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?;
    if created {
        record_event(
            tx,
            repo_id,
            "security.alert.created",
            actor,
            json!({
                "alert_id":id,
                "kind":kind,
                "severity":severity,
                "title":title,
                "fingerprint":fingerprint,
            }),
        )
        .await?;
    }
    Ok((id, created))
}

#[utoipa::path(post,path="/repositories/{id}/security/alerts",request_body=AlertInput,responses((status=200,body=AlertCreated),(status=403),(status=404),(status=422)))]
async fn security_alert_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<AlertInput>,
) -> Result<Json<AlertCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let kind = input.kind.trim();
    if !valid_kind(kind) {
        return Err(field_error(
            "kind",
            "告警类型只能是 secret、dependency 或 code",
        ));
    }
    let severity = input.severity.trim();
    if !valid_severity(severity) {
        return Err(field_error("severity", "严重级别不合法"));
    }
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(field_error("title", "告警标题应为 1 到 200 个字符"));
    }
    let description = input.description.unwrap_or_default();
    if description.chars().count() > 2000 {
        return Err(field_error("description", "告警说明不能超过 2000 个字符"));
    }
    let rule_id = input.rule_id.unwrap_or_default();
    if rule_id.chars().count() > 100 {
        return Err(field_error("rule_id", "规则标识过长"));
    }
    let path = input.path.unwrap_or_default();
    if path.chars().count() > 500 {
        return Err(field_error("path", "文件路径过长"));
    }
    if input.line.is_some_and(|line| line <= 0) {
        return Err(field_error("line", "行号必须为正数"));
    }
    let commit_oid = input.commit_oid.unwrap_or_default();
    if !commit_oid.is_empty() && !git::valid_oid(&commit_oid) {
        return Err(field_error("commit_oid", "提交标识不合法"));
    }
    let fingerprint = match input.fingerprint {
        Some(value) if !value.trim().is_empty() => {
            let value = value.trim();
            if value.chars().count() > 200 {
                return Err(field_error("fingerprint", "告警指纹过长"));
            }
            value.to_owned()
        }
        _ => aggregate_fingerprint(kind, &rule_id, &path, input.line, title),
    };
    let assignee = resolve_member(&mut a.tx, input.assignee.as_deref()).await?;
    if let Some(pull_request_id) = input.linked_pull_request_id {
        validate_pull_request(&mut a.tx, id, pull_request_id).await?;
    }
    let (alert_id, _) = upsert_alert(
        &mut a.tx,
        id,
        kind,
        severity,
        title,
        &description,
        &rule_id,
        &path,
        input.line,
        &commit_oid,
        &fingerprint,
        "manual",
        Some(a.member),
    )
    .await?;
    if let Some(assignee) = assignee {
        sqlx::query(
            "UPDATE security_alerts SET assignee_membership_id=$2,updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(alert_id)
        .bind(assignee)
        .execute(&mut *a.tx)
        .await?;
    }
    if let Some(pull_request_id) = input.linked_pull_request_id {
        sqlx::query(
            "UPDATE security_alerts SET linked_pull_request_id=$2,updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(alert_id)
        .bind(pull_request_id)
        .execute(&mut *a.tx)
        .await?;
    }
    let state: String = sqlx::query_scalar(
        "SELECT state FROM security_alerts WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(alert_id)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a
        .finish_id("repository.security.alert_create", alert_id)
        .await?;
    Ok(Json(AlertCreated {
        request_id,
        alert_id,
        state,
        fingerprint,
    }))
}

#[utoipa::path(get,path="/repositories/{id}/security/alerts/{alert_id}",responses((status=200,body=AlertView),(status=403),(status=404)))]
async fn security_alert_get(
    a: Auth,
    Path((id, alert_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<AlertView>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    load_alert(&mut tx, id, alert_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "安全告警不存在"))?;
    Ok(Json(alert_view(&mut tx, id, alert_id).await?))
}

#[derive(Deserialize, ToSchema)]
struct AlertUpdate {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    severity: Option<String>,
    #[serde(default)]
    assignee: Option<String>,
    #[serde(default)]
    linked_pull_request_id: Option<Uuid>,
    #[serde(default)]
    waiver_reason: Option<String>,
    #[serde(default)]
    waiver_expires_at: Option<DateTime<Utc>>,
}

#[utoipa::path(patch,path="/repositories/{id}/security/alerts/{alert_id}",request_body=AlertUpdate,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn security_alert_update(
    mut a: Auth,
    Path((id, alert_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<AlertUpdate>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row = load_alert(&mut a.tx, id, alert_id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "安全告警不存在"))?;
    let state = input.state.unwrap_or_else(|| row.state.clone());
    if !matches!(state.as_str(), "open" | "resolved" | "dismissed") {
        return Err(field_error("state", "告警状态不合法"));
    }
    let severity = input.severity.unwrap_or_else(|| row.severity.clone());
    if !valid_severity(&severity) {
        return Err(field_error("severity", "严重级别不合法"));
    }
    let assignee = match input.assignee {
        Some(value) => resolve_member(&mut a.tx, Some(&value)).await?,
        None => row.assignee_membership_id,
    };
    let linked_pull_request_id = match input.linked_pull_request_id {
        Some(pull_request_id) => {
            validate_pull_request(&mut a.tx, id, pull_request_id).await?;
            Some(pull_request_id)
        }
        None => row.linked_pull_request_id,
    };
    let (resolved_at, resolved_by, waiver_reason, waiver_expires_at, waived_by) =
        match state.as_str() {
            "resolved" => (
                row.resolved_at.or(Some(Utc::now())),
                row.resolved_by.or(Some(a.member)),
                row.waiver_reason,
                row.waiver_expires_at,
                row.waived_by,
            ),
            "dismissed" => {
                let reason = input
                    .waiver_reason
                    .unwrap_or_else(|| row.waiver_reason.clone());
                let reason = reason.trim();
                if reason.is_empty() || reason.chars().count() > 1000 {
                    return Err(field_error("waiver_reason", "豁免必须填写理由"));
                }
                let expires = input.waiver_expires_at.or(row.waiver_expires_at);
                let Some(expires) = expires else {
                    return Err(field_error("waiver_expires_at", "豁免必须设置到期时间"));
                };
                if expires <= Utc::now() {
                    return Err(field_error(
                        "waiver_expires_at",
                        "豁免到期时间必须晚于当前时间",
                    ));
                }
                (None, None, reason.to_owned(), Some(expires), Some(a.member))
            }
            _ => (None, None, String::new(), None, None),
        };
    sqlx::query(
        "UPDATE security_alerts SET state=$2,severity=$3,assignee_membership_id=$4,
           linked_pull_request_id=$5,resolved_at=$6,resolved_by=$7,waiver_reason=$8,
           waiver_expires_at=$9,waived_by=$10,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$11",
    )
    .bind(id)
    .bind(&state)
    .bind(&severity)
    .bind(assignee)
    .bind(linked_pull_request_id)
    .bind(resolved_at)
    .bind(resolved_by)
    .bind(&waiver_reason)
    .bind(waiver_expires_at)
    .bind(waived_by)
    .bind(alert_id)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "security.alert.updated",
        Some(a.member),
        json!({
            "alert_id":alert_id,
            "state":state,
            "severity":severity,
            "assignee_membership_id":assignee,
            "linked_pull_request_id":linked_pull_request_id,
        }),
    )
    .await?;
    a.finish("repository.security.alert_update", alert_id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct ScanView {
    id: Uuid,
    kind: String,
    commit_oid: String,
    status: String,
    findings_count: i32,
    new_alerts: i32,
    summary: Value,
    created_by: Option<Uuid>,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct SecuritySummary {
    open_total: i64,
    open_secret: i64,
    open_dependency: i64,
    open_code: i64,
    high_or_critical_open: i64,
    resolved: i64,
    dismissed: i64,
    latest_scan: Option<ScanView>,
}

#[utoipa::path(get,path="/repositories/{id}/security/summary",responses((status=200,body=SecuritySummary),(status=403),(status=404)))]
async fn security_summary(a: Auth, Path(id): Path<Uuid>) -> Result<Json<SecuritySummary>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    sqlx::query(
        "UPDATE security_alerts SET state='open',waiver_reason='',waiver_expires_at=NULL,
           waived_by=NULL,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND state='dismissed'
           AND waiver_expires_at IS NOT NULL AND waiver_expires_at<=now()",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    #[derive(FromRow)]
    struct Counts {
        open_total: i64,
        open_secret: i64,
        open_dependency: i64,
        open_code: i64,
        high_or_critical_open: i64,
        resolved: i64,
        dismissed: i64,
    }
    let counts: Counts = sqlx::query_as(
        "SELECT
           count(*) FILTER (WHERE state='open') open_total,
           count(*) FILTER (WHERE state='open' AND kind='secret') open_secret,
           count(*) FILTER (WHERE state='open' AND kind='dependency') open_dependency,
           count(*) FILTER (WHERE state='open' AND kind='code') open_code,
           count(*) FILTER (WHERE state='open' AND severity IN ('high','critical')) high_or_critical_open,
           count(*) FILTER (WHERE state='resolved') resolved,
           count(*) FILTER (WHERE state='dismissed') dismissed
         FROM security_alerts
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let latest_scan: Option<ScanView> = sqlx::query_as(
        "SELECT id,kind,commit_oid,status,findings_count,new_alerts,summary,
           created_by,created_at,finished_at
         FROM security_scan_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY created_at DESC,id DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?;
    Ok(Json(SecuritySummary {
        open_total: counts.open_total,
        open_secret: counts.open_secret,
        open_dependency: counts.open_dependency,
        open_code: counts.open_code,
        high_or_critical_open: counts.high_or_critical_open,
        resolved: counts.resolved,
        dismissed: counts.dismissed,
        latest_scan,
    }))
}

#[derive(Deserialize, ToSchema)]
struct FindingInput {
    severity: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    rule_id: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    line: Option<i32>,
    #[serde(default)]
    commit_oid: Option<String>,
    #[serde(default)]
    fingerprint: Option<String>,
}

#[derive(Deserialize, ToSchema)]
struct ScanInput {
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    commit_oid: Option<String>,
    #[serde(default)]
    findings: Option<Vec<FindingInput>>,
}

#[derive(Serialize, ToSchema)]
struct ScanStarted {
    request_id: Uuid,
    scan_id: Uuid,
    kind: String,
    commit_oid: String,
    findings_count: i32,
    new_alerts: i32,
}

struct SecretFinding {
    rule: String,
    severity: &'static str,
    title: String,
}

fn contains_prefixed_key(line: &str, prefix: &str, minimum: usize) -> bool {
    let bytes = line.as_bytes();
    let prefix = prefix.as_bytes();
    if bytes.len() < prefix.len() + minimum {
        return false;
    }
    for index in 0..=bytes.len() - prefix.len() - minimum {
        if bytes[index..index + prefix.len()].eq_ignore_ascii_case(prefix) {
            let rest = &bytes[index + prefix.len()..];
            let run = rest
                .iter()
                .take_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                .count();
            if run >= minimum {
                return true;
            }
        }
    }
    false
}

fn scan_secret_line(line: &str) -> Vec<SecretFinding> {
    let mut findings = Vec::new();
    if line.contains("-----BEGIN") && line.contains("PRIVATE KEY-----") {
        findings.push(SecretFinding {
            rule: "private-key".to_owned(),
            severity: "critical",
            title: "疑似私钥泄露".to_owned(),
        });
    }
    if contains_prefixed_key(line, "AKIA", 16) {
        findings.push(SecretFinding {
            rule: "aws-access-key".to_owned(),
            severity: "high",
            title: "疑似 AWS 访问密钥泄露".to_owned(),
        });
    }
    if contains_prefixed_key(line, "ghp_", 36) || contains_prefixed_key(line, "github_pat_", 20) {
        findings.push(SecretFinding {
            rule: "github-token".to_owned(),
            severity: "high",
            title: "疑似 GitHub 令牌泄露".to_owned(),
        });
    }
    if contains_prefixed_key(line, "xoxb-", 10) || contains_prefixed_key(line, "xoxp-", 10) {
        findings.push(SecretFinding {
            rule: "slack-token".to_owned(),
            severity: "high",
            title: "疑似 Slack 令牌泄露".to_owned(),
        });
    }
    if !findings.is_empty() {
        return findings;
    }
    let lower = line.to_ascii_lowercase();
    for marker in [
        "password",
        "passwd",
        "secret",
        "api_key",
        "apikey",
        "access_key",
        "token",
    ] {
        if let Some(position) = lower.find(marker) {
            let after = &line[position + marker.len()..];
            if let Some(separator) = after.find(['=', ':']) {
                let value = after[separator + 1..]
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'');
                if value.chars().count() >= 8
                    && !value.contains("${")
                    && !value.starts_with('<')
                    && !value.to_ascii_lowercase().contains("example")
                    && !value.to_ascii_lowercase().contains("changeme")
                    && !value.to_ascii_lowercase().contains("your_")
                {
                    findings.push(SecretFinding {
                        rule: "hardcoded-credential".to_owned(),
                        severity: "high",
                        title: "疑似硬编码凭据".to_owned(),
                    });
                    break;
                }
            }
        }
    }
    findings
}

#[utoipa::path(post,path="/repositories/{id}/security/scans",request_body=ScanInput,responses((status=200,body=ScanStarted),(status=403),(status=404),(status=422)))]
async fn security_scan(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<ScanInput>,
) -> Result<Json<ScanStarted>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let kind = input
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("secret");
    if !valid_kind(kind) {
        return Err(field_error(
            "kind",
            "扫描类型只能是 secret、dependency 或 code",
        ));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let commit_oid = match input
        .commit_oid
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(oid) => {
            if !git::valid_oid(oid) {
                return Err(field_error("commit_oid", "提交标识不合法"));
            }
            git::resolve_commit(&dir, oid)
                .await
                .map_err(|_| field_error("commit_oid", "提交不存在"))?
        }
        None => git::resolve_commit(&dir, &access.row.default_branch)
            .await
            .map_err(|_| field_error("commit_oid", "默认分支没有可扫描的提交"))?,
    };
    let mut findings_count = 0_i32;
    let mut new_alerts = 0_i32;
    let mut summary = json!({});
    if let Some(findings) = input.findings {
        if findings.len() > 1000 {
            return Err(field_error("findings", "单次扫描结果不能超过 1000 条"));
        }
        for finding in findings {
            let severity = finding.severity.trim();
            if !valid_severity(severity) {
                return Err(field_error("severity", "严重级别不合法"));
            }
            let title = finding.title.trim();
            if title.is_empty() || title.chars().count() > 200 {
                return Err(field_error("title", "告警标题应为 1 到 200 个字符"));
            }
            let rule_id = finding.rule_id.unwrap_or_default();
            let path = finding.path.unwrap_or_default();
            let line = finding.line;
            if line.is_some_and(|line| line <= 0) {
                return Err(field_error("line", "行号必须为正数"));
            }
            let fingerprint = finding
                .fingerprint
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| aggregate_fingerprint(kind, &rule_id, &path, line, title));
            let finding_commit = finding
                .commit_oid
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| commit_oid.clone());
            let (_, created) = upsert_alert(
                &mut a.tx,
                id,
                kind,
                severity,
                title,
                finding.description.as_deref().unwrap_or(""),
                &rule_id,
                &path,
                line,
                &finding_commit,
                &fingerprint,
                "scan",
                Some(a.member),
            )
            .await?;
            findings_count += 1;
            if created {
                new_alerts += 1;
            }
        }
        summary = json!({"provided": findings_count});
    } else if kind == "secret" {
        let files_text = git::git_text(&dir, &["ls-tree", "-r", "--name-only", &commit_oid])
            .await
            .map_err(|_| git_internal())?;
        let files: Vec<&str> = files_text
            .lines()
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .take(5000)
            .collect();
        let mut files_scanned = 0_i32;
        for path in &files {
            let output = git::git(&dir, &["show", &format!("{commit_oid}:{path}")], None, &[])
                .await
                .map_err(|_| git_internal())?;
            if !output.status.success() || output.stdout.len() > 256 * 1024 {
                continue;
            }
            if output.stdout.contains(&0) {
                continue;
            }
            files_scanned += 1;
            let text = String::from_utf8_lossy(&output.stdout);
            for (index, line) in text.lines().enumerate() {
                let line_number = (index + 1) as i32;
                for finding in scan_secret_line(line) {
                    let fingerprint =
                        sha256_hex(&format!("secret|{}|{}|{}", finding.rule, path, line_number));
                    let (_, created) = upsert_alert(
                        &mut a.tx,
                        id,
                        "secret",
                        finding.severity,
                        &finding.title,
                        "检测到疑似敏感信息，请移除并轮换凭据。",
                        &finding.rule,
                        path,
                        Some(line_number),
                        &commit_oid,
                        &fingerprint,
                        "scan",
                        Some(a.member),
                    )
                    .await?;
                    findings_count += 1;
                    if created {
                        new_alerts += 1;
                    }
                }
            }
        }
        summary = json!({"files_scanned": files_scanned});
    } else {
        return Err(field_error("findings", "该扫描类型需要提供扫描结果"));
    }
    let scan_id: Uuid = sqlx::query_scalar(
        "INSERT INTO security_scan_runs(tenant_id,repository_id,kind,commit_oid,status,
           findings_count,new_alerts,summary,created_by,finished_at)
         VALUES(current_tenant(),$1,$2,$3,'completed',$4,$5,$6,$7,now()) RETURNING id",
    )
    .bind(id)
    .bind(kind)
    .bind(&commit_oid)
    .bind(findings_count)
    .bind(new_alerts)
    .bind(&summary)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "security.scan.completed",
        Some(a.member),
        json!({
            "scan_id":scan_id,
            "kind":kind,
            "commit_oid":commit_oid,
            "findings_count":findings_count,
            "new_alerts":new_alerts,
        }),
    )
    .await?;
    let request_id = a.finish_id("repository.security.scan", scan_id).await?;
    Ok(Json(ScanStarted {
        request_id,
        scan_id,
        kind: kind.to_owned(),
        commit_oid,
        findings_count,
        new_alerts,
    }))
}
