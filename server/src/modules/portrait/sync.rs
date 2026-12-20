//! Incremental, idempotent projection of source records into portrait facts.
//! A failed projection rolls back `sync_seen`, leaving the last good facts intact.
use super::*;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, TimeZone, Utc};
use sqlx::FromRow;
use std::collections::HashMap;

fn shanghai() -> FixedOffset {
    FixedOffset::east_opt(8 * 3600).unwrap()
}

pub(super) fn beijing_today() -> NaiveDate {
    Utc::now().with_timezone(&shanghai()).date_naive()
}

pub(super) fn shift_months(date: NaiveDate, months: i32) -> NaiveDate {
    let index = date.year() * 12 + date.month0() as i32 + months;
    let year = index.div_euclid(12);
    let month = index.rem_euclid(12) as u32 + 1;
    NaiveDate::from_ymd_opt(year, month, 1).unwrap()
}

fn day_start(date: NaiveDate) -> DateTime<Utc> {
    shanghai()
        .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
        .single()
        .unwrap()
        .with_timezone(&Utc)
}

#[derive(FromRow)]
struct TaskSync {
    id: Uuid,
    project_id: Uuid,
    instance_id: Uuid,
    node_name: String,
    node_key: String,
    flow_key: String,
    template_name: String,
    status: String,
    assignee_membership_id: Option<Uuid>,
    due_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
    completed_by: Option<Uuid>,
    delegated: bool,
    planned: bool,
}

#[derive(FromRow, Clone)]
struct HistorySync {
    task_id: Uuid,
    new_assignee: Option<Uuid>,
    new_due: Option<DateTime<Utc>>,
    changed_at: DateTime<Utc>,
}

fn effective_task(
    task: &TaskSync,
    history: &[HistorySync],
) -> (Option<Uuid>, Option<DateTime<Utc>>, String) {
    if history.is_empty() {
        return (None, None, "历史责任与期限不明".into());
    }
    // A deadline that was actually reached before the next change is the first
    // possible cutoff. An extension entered after that point cannot rewrite it.
    let reached = history
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let due = item.new_due?;
            let next = history.get(index + 1).map(|h| h.changed_at);
            let valid = due >= item.changed_at
                && next.is_none_or(|next| due <= next)
                && task.completed_at.is_none_or(|completed| due <= completed);
            valid.then_some(due)
        })
        .min();
    let cutoff = match (task.completed_at, reached) {
        (Some(completed), Some(due)) => completed.min(due),
        (Some(completed), None) => completed,
        (None, Some(due)) => due,
        (None, None) => task.due_at.unwrap_or_else(Utc::now),
    };
    let effective = history.iter().rev().find(|item| item.changed_at <= cutoff);
    match effective {
        Some(item) => (
            item.new_assignee,
            item.new_due,
            if item.new_assignee.is_some() && item.new_due.is_some() {
                "完成与到期较早时点的有效责任人和期限".into()
            } else {
                "有效责任人或期限不明".into()
            },
        ),
        None => (None, None, "历史责任与期限不明".into()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn upsert_task_fact(
    tx: &mut Tx,
    task: &TaskSync,
    member: Option<Uuid>,
    event_at: DateTime<Utc>,
    fact_type: &str,
    title: &str,
    value: Option<i32>,
    basis: &str,
    metadata: Value,
    version: i32,
) -> std::result::Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO portrait_facts(tenant_id,membership_id,project_id,event_at,source_type,source_id,
           fact_type,subject_key,title,value,attribution_basis,metadata,rule_version,sync_seen,active,updated_at)
         VALUES(current_tenant(),$1,$2,$3,'task',$4,$5,COALESCE($1::text,'unassigned'),$6,$7,$8,$9,$10,true,true,now())
         ON CONFLICT(tenant_id,source_type,source_id,fact_type,subject_key) DO UPDATE SET
           membership_id=EXCLUDED.membership_id,project_id=EXCLUDED.project_id,event_at=EXCLUDED.event_at,
           title=EXCLUDED.title,value=EXCLUDED.value,attribution_basis=EXCLUDED.attribution_basis,
           metadata=EXCLUDED.metadata,rule_version=EXCLUDED.rule_version,sync_seen=true,active=true,updated_at=now()",
    )
    .bind(member)
    .bind(task.project_id)
    .bind(event_at)
    .bind(task.id.to_string())
    .bind(fact_type)
    .bind(title)
    .bind(value)
    .bind(basis)
    .bind(metadata)
    .bind(version)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn sync_tasks(
    tx: &mut Tx,
    start: DateTime<Utc>,
    version: i32,
) -> std::result::Result<usize, sqlx::Error> {
    let tasks: Vec<TaskSync> = sqlx::query_as(
        "SELECT t.id,t.project_id,t.instance_id,t.node_name,t.node_key,i.flow_key,p.template_name,t.status,t.assignee_membership_id,t.due_at,
           t.created_at,t.completed_at,t.completed_by,
           EXISTS(SELECT 1 FROM task_delegations d WHERE d.task_id=t.id) delegated,
           EXISTS(SELECT 1 FROM plan_run_links l WHERE l.instance_id=t.instance_id AND l.active) planned
         FROM tasks t
         JOIN flow_instances i ON i.id=t.instance_id
         JOIN projects p ON p.id=t.project_id
         WHERE (t.due_at IS NOT NULL OR EXISTS(SELECT 1 FROM portrait_task_history h WHERE h.task_id=t.id))
           AND (t.due_at>=$1 OR t.completed_at>=$1 OR t.updated_at>=$1
                OR EXISTS(SELECT 1 FROM portrait_task_history h WHERE h.task_id=t.id AND h.new_due_at>=$1))",
    )
    .bind(start)
    .fetch_all(&mut **tx)
    .await?;
    let history: Vec<HistorySync> = sqlx::query_as(
        "SELECT task_id,new_assignee_membership_id new_assignee,new_due_at new_due,changed_at
         FROM portrait_task_history ORDER BY task_id,changed_at,id",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut by_task: HashMap<Uuid, Vec<HistorySync>> = HashMap::new();
    for item in history {
        by_task.entry(item.task_id).or_default().push(item);
    }
    let mut count = 0;
    for task in tasks {
        if task.status != "cancelled" && (task.due_at.is_some() || by_task.contains_key(&task.id)) {
            let (member, due, basis) =
                effective_task(&task, by_task.get(&task.id).map_or(&[], Vec::as_slice));
            let event_at = due.or(task.due_at).unwrap_or(task.created_at);
            if event_at >= start {
                let value = match (member, due) {
                    (Some(_), Some(deadline)) => Some(
                        (task
                            .completed_at
                            .is_some_and(|completed| completed <= deadline))
                            as i32,
                    ),
                    _ => None,
                };
                let waiting: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM flow_waits w WHERE w.instance_id=$1
                       AND w.created_at<=$2 AND (w.status='waiting' OR w.released_at IS NULL OR w.released_at>$2))",
                )
                .bind(task.instance_id)
                .bind(event_at)
                .fetch_one(&mut **tx)
                .await
                .unwrap_or(false);
                upsert_task_fact(
                    tx,
                    &task,
                    member,
                    event_at,
                    "task_due",
                    &task.node_name,
                    value,
                    &basis,
                    json!({"task_id":task.id,"instance_id":task.instance_id,"due_at":due,
                        "completed_at":task.completed_at,"status":task.status,"waiting_external":waiting,
                        "current_assignee":task.assignee_membership_id,"data_gap":value.is_none(),
                        "comparison_key":format!("{}:{}:{}",task.template_name,task.flow_key,task.node_key)}),
                    version,
                )
                .await?;
                count += 1;
            }
        }
        if let Some(completed) = task.completed_at.filter(|completed| *completed >= start) {
            if !task.planned {
                upsert_task_fact(
                    tx,
                    &task,
                    if task.delegated { None } else { task.completed_by },
                    completed,
                    "task_completed",
                    &task.node_name,
                    if task.delegated { Some(0) } else { Some(1) },
                    if task.delegated { "智能体代办，单列且不计人工办理" } else { "无计划项目的实际完成人" },
                    json!({"task_id":task.id,"instance_id":task.instance_id,"agent_delegated":task.delegated,
                        "data_gap":!task.delegated && task.completed_by.is_none()}),
                    version,
                )
                .await?;
                count += 1;
            }
        }
    }
    Ok(count)
}

async fn sync_bulk(
    tx: &mut Tx,
    start: DateTime<Utc>,
    version: i32,
) -> std::result::Result<usize, sqlx::Error> {
    let mut count = 0;
    count += sqlx::query(
        "INSERT INTO portrait_facts(tenant_id,membership_id,project_id,event_at,source_type,source_id,
           fact_type,subject_key,title,value,attribution_basis,metadata,rule_version,sync_seen,active,updated_at)
         SELECT current_tenant(),p.owner_membership_id,s.project_id,i.completed_at,'plan_scope',s.id::text,
           'delivery',COALESCE(p.owner_membership_id::text,'unassigned'),r.title,1,
           CASE WHEN p.owner_membership_id IS NULL THEN '负责人待确认，仅计入团队合计'
                ELSE '有效交付清单及对应记录计划负责人' END,
           jsonb_build_object('scope_id',s.id,'record_id',s.record_id,'instance_id',i.id,
             'stage_item_id',s.stage_item_id,'record_item_id',s.record_item_id,'confirmed_version',s.confirmed_version,
             'data_gap',p.owner_membership_id IS NULL),$2,true,true,now()
         FROM plan_scope_items s
         JOIN plan_items p ON p.id=s.record_item_id AND p.project_id=s.project_id
         JOIN plan_run_links l ON l.item_id=p.id AND l.project_id=s.project_id AND l.active
         JOIN flow_instances i ON i.id=l.instance_id AND i.project_id=s.project_id AND i.status='completed'
         JOIN records r ON r.id=s.record_id AND r.project_id=s.project_id
         WHERE s.removed_at IS NULL AND s.required AND p.removed_at IS NULL
           AND l.input_revision=s.record_revision
           AND (s.flow_key IS NULL OR s.flow_key=i.flow_key)
           AND (s.range_key IS NULL OR s.range_key=i.range_key)
           AND i.completed_at>=$1
         ON CONFLICT(tenant_id,source_type,source_id,fact_type,subject_key) DO UPDATE SET
           membership_id=EXCLUDED.membership_id,event_at=EXCLUDED.event_at,title=EXCLUDED.title,value=EXCLUDED.value,
           attribution_basis=EXCLUDED.attribution_basis,metadata=EXCLUDED.metadata,rule_version=EXCLUDED.rule_version,
           sync_seen=true,active=true,updated_at=now()",
    )
    .bind(start)
    .bind(version)
    .execute(&mut **tx)
    .await?
    .rows_affected() as usize;

    // The first completed review round is one sample. Countersign is reduced to
    // the whole round; later resubmission never adds another denominator.
    count += sqlx::query(
        "WITH conclusions AS (
           SELECT i.id instance_id,i.project_id,i.flow_name,i.started_by,t.node_key,nr.round,
             bool_or(a.action='return') returned,min(a.created_at) first_action,max(a.created_at) concluded_at
           FROM task_actions a
           JOIN tasks t ON t.id=a.task_id
           JOIN flow_instances i ON i.id=t.instance_id
           JOIN node_runs nr ON nr.id=t.node_run_id
           WHERE a.action IN ('approve','return') AND nr.status IN ('completed','returned')
           GROUP BY i.id,i.project_id,i.flow_name,i.started_by,t.node_key,nr.round
         ), firsts AS (
           SELECT c.*,row_number() OVER(PARTITION BY instance_id,node_key ORDER BY round) rn
           FROM conclusions c
         ), attributed AS (
           SELECT f.*,COALESCE((SELECT a.actor_membership_id FROM task_actions a
             JOIN tasks t ON t.id=a.task_id
             WHERE t.instance_id=f.instance_id AND a.action='submit' AND a.target_node_key=f.node_key
               AND a.created_at<=f.first_action ORDER BY a.created_at DESC,a.id DESC LIMIT 1),f.started_by) submitter
           FROM firsts f WHERE rn=1
         )
         INSERT INTO portrait_facts(tenant_id,membership_id,project_id,event_at,source_type,source_id,
           fact_type,subject_key,title,value,attribution_basis,metadata,rule_version,sync_seen,active,updated_at)
         SELECT current_tenant(),submitter,project_id,concluded_at,'workflow_review',instance_id::text||':'||node_key,
           'first_review',COALESCE(submitter::text,'unassigned'),flow_name||' / '||node_key,
           CASE WHEN submitter IS NULL THEN NULL WHEN returned THEN 0 ELSE 1 END,
           '流程实例、提交节点与首轮最终结论',jsonb_build_object('instance_id',instance_id,'node_key',node_key,
             'round',round,'passed',NOT returned,'data_gap',submitter IS NULL,
             'comparison_key',project_id::text||':'||flow_name||':'||node_key),$2,true,true,now()
         FROM attributed WHERE concluded_at>=$1
         ON CONFLICT(tenant_id,source_type,source_id,fact_type,subject_key) DO UPDATE SET
           membership_id=EXCLUDED.membership_id,event_at=EXCLUDED.event_at,title=EXCLUDED.title,value=EXCLUDED.value,
           attribution_basis=EXCLUDED.attribution_basis,metadata=EXCLUDED.metadata,rule_version=EXCLUDED.rule_version,
           sync_seen=true,active=true,updated_at=now()",
    )
    .bind(start)
    .bind(version)
    .execute(&mut **tx)
    .await?
    .rows_affected() as usize;

    count += sqlx::query(
        "INSERT INTO portrait_facts(tenant_id,membership_id,project_id,event_at,source_type,source_id,
           fact_type,subject_key,title,value,attribution_basis,metadata,rule_version,sync_seen,active,updated_at)
         SELECT DISTINCT ON (t.instance_id,t.node_key,nr.round,a.actor_membership_id)
           current_tenant(),a.actor_membership_id,t.project_id,a.created_at,'workflow_review_action',a.id::text,
           'review_contribution',a.actor_membership_id::text,i.flow_name||' / '||t.node_name,1,
           '实际评审人同一轮只计一次',jsonb_build_object('instance_id',t.instance_id,'node_key',t.node_key,
             'round',nr.round,'verdict',a.action),$2,true,true,now()
         FROM task_actions a JOIN tasks t ON t.id=a.task_id JOIN flow_instances i ON i.id=t.instance_id
         JOIN node_runs nr ON nr.id=t.node_run_id
         WHERE a.action IN ('approve','return') AND a.created_at>=$1
         ORDER BY t.instance_id,t.node_key,nr.round,a.actor_membership_id,a.created_at,a.id
         ON CONFLICT(tenant_id,source_type,source_id,fact_type,subject_key) DO UPDATE SET
           event_at=EXCLUDED.event_at,title=EXCLUDED.title,value=EXCLUDED.value,metadata=EXCLUDED.metadata,
           rule_version=EXCLUDED.rule_version,sync_seen=true,active=true,updated_at=now()",
    )
    .bind(start)
    .bind(version)
    .execute(&mut **tx)
    .await?
    .rows_affected() as usize;

    count += sqlx::query(
        "INSERT INTO portrait_facts(tenant_id,membership_id,project_id,event_at,source_type,source_id,
           fact_type,subject_key,title,value,attribution_basis,metadata,rule_version,sync_seen,active,updated_at)
         SELECT current_tenant(),l.membership_id,l.project_id,
           (l.work_date::timestamp AT TIME ZONE 'Asia/Shanghai'),
           'labor',l.id::text,'labor',l.membership_id::text,
           CASE WHEN l.kind='rework' THEN '返工工时' ELSE '已确认工时' END,l.minutes,
           '最新已确认工时版本',jsonb_build_object('entry_id',l.id,'kind',l.kind,'minutes',l.minutes,
             'work_date',l.work_date,'rework_reason',l.rework_reason,'record_id',l.record_id,'task_id',l.task_id),
           $2,true,true,now()
         FROM cost_labor_entries l WHERE l.status='confirmed' AND l.work_date>=($1 AT TIME ZONE 'Asia/Shanghai')::date
         ON CONFLICT(tenant_id,source_type,source_id,fact_type,subject_key) DO UPDATE SET
           membership_id=EXCLUDED.membership_id,event_at=EXCLUDED.event_at,title=EXCLUDED.title,value=EXCLUDED.value,
           metadata=EXCLUDED.metadata,rule_version=EXCLUDED.rule_version,sync_seen=true,active=true,updated_at=now()",
    )
    .bind(start)
    .bind(version)
    .execute(&mut **tx)
    .await?
    .rows_affected() as usize;

    count += sqlx::query(
        "WITH first_reviews AS (
           SELECT DISTINCT ON (r.pull_request_id,r.reviewer_membership_id)
             r.id,r.pull_request_id,r.reviewer_membership_id,r.created_at,pr.repository_id,pr.title
           FROM pull_request_reviews r JOIN pull_requests pr ON pr.id=r.pull_request_id
           ORDER BY r.pull_request_id,r.reviewer_membership_id,r.created_at,r.id
         )
         INSERT INTO portrait_facts(tenant_id,membership_id,project_id,repository_id,event_at,source_type,source_id,
           fact_type,subject_key,title,value,attribution_basis,metadata,rule_version,sync_seen,active,updated_at)
         SELECT current_tenant(),r.reviewer_membership_id,
           (SELECT project_id FROM project_repositories prj WHERE prj.repository_id=r.repository_id AND prj.status='active' ORDER BY project_id LIMIT 1),
           r.repository_id,r.created_at,'git_review',r.id::text,'pr_response',r.reviewer_membership_id::text,r.title,
           GREATEST(0,EXTRACT(EPOCH FROM (r.created_at-q.created_at))),
           '收到 PR 邀请至首次正式评审',jsonb_build_object('review_id',r.id,'pull_request_id',r.pull_request_id,
             'requested_at',q.created_at,'reviewed_at',r.created_at),$2,true,true,now()
         FROM first_reviews r JOIN pull_request_reviewers q ON q.pull_request_id=r.pull_request_id
           AND q.membership_id=r.reviewer_membership_id AND q.created_at<=r.created_at
         WHERE r.created_at>=$1
         ON CONFLICT(tenant_id,source_type,source_id,fact_type,subject_key) DO UPDATE SET
           project_id=EXCLUDED.project_id,event_at=EXCLUDED.event_at,title=EXCLUDED.title,value=EXCLUDED.value,
           metadata=EXCLUDED.metadata,rule_version=EXCLUDED.rule_version,sync_seen=true,active=true,updated_at=now()",
    )
    .bind(start)
    .bind(version)
    .execute(&mut **tx)
    .await?
    .rows_affected() as usize;

    count += sqlx::query(
        "INSERT INTO portrait_facts(tenant_id,membership_id,project_id,event_at,source_type,source_id,
           fact_type,subject_key,title,value,attribution_basis,metadata,rule_version,sync_seen,active,updated_at)
         SELECT current_tenant(),d.delegated_by,d.project_id,COALESCE(d.finished_at,d.updated_at),
           'delegation',d.id::text,'delegation',d.delegated_by::text,'任务委托',
           CASE d.status WHEN 'succeeded' THEN 1 WHEN 'failed' THEN 0 ELSE NULL END,
           '委托人和委托终态',jsonb_build_object('delegation_id',d.id,'task_id',d.task_id,'record_id',d.record_id,
             'status',d.status,'agent_id',d.agent_id,'terminal',d.status IN ('succeeded','failed','cancelled')),
           $2,true,true,now()
         FROM task_delegations d WHERE COALESCE(d.finished_at,d.updated_at)>=$1
         ON CONFLICT(tenant_id,source_type,source_id,fact_type,subject_key) DO UPDATE SET
           event_at=EXCLUDED.event_at,value=EXCLUDED.value,metadata=EXCLUDED.metadata,
           rule_version=EXCLUDED.rule_version,sync_seen=true,active=true,updated_at=now()",
    )
    .bind(start)
    .bind(version)
    .execute(&mut **tx)
    .await?
    .rows_affected() as usize;
    Ok(count)
}

pub(crate) async fn process_tenant(pool: &sqlx::PgPool, tenant: Uuid) -> Result<usize> {
    let mut tx = pool.begin().await?;
    scope(&mut tx, tenant).await?;
    sqlx::query(
        "INSERT INTO portrait_tenant_settings(tenant_id) VALUES(current_tenant()) ON CONFLICT DO NOTHING",
    )
    .execute(&mut *tx)
    .await?;
    let enabled: bool = sqlx::query_scalar(
        "SELECT enabled FROM portrait_tenant_settings WHERE tenant_id=current_tenant()",
    )
    .fetch_one(&mut *tx)
    .await?;
    if !enabled {
        tx.commit().await?;
        return Ok(0);
    }
    let recent: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM portrait_sync_state WHERE tenant_id=current_tenant()
           AND last_attempt_at>now()-interval '15 minutes')",
    )
    .fetch_one(&mut *tx)
    .await?;
    if recent {
        tx.commit().await?;
        return Ok(0);
    }
    sqlx::query(
        "INSERT INTO portrait_sync_state(tenant_id,last_attempt_at) VALUES(current_tenant(),now())
         ON CONFLICT(tenant_id) DO UPDATE SET last_attempt_at=now()",
    )
    .execute(&mut *tx)
    .await?;
    let version: i32 = sqlx::query_scalar(
        "INSERT INTO portrait_rules(tenant_id,version,definition,created_by)
         SELECT current_tenant(),1,'{\"node_mappings\":{},\"job_targets\":{}}',id FROM memberships WHERE active ORDER BY id LIMIT 1
         ON CONFLICT(tenant_id,version) DO NOTHING RETURNING version",
    )
    .fetch_optional(&mut *tx)
    .await?
    .unwrap_or(1);
    let version: i32 = sqlx::query_scalar(
        "SELECT version FROM portrait_rules WHERE active ORDER BY version DESC LIMIT 1",
    )
    .fetch_one(&mut *tx)
    .await
    .unwrap_or(version);
    sqlx::query("UPDATE portrait_facts SET sync_seen=false")
        .execute(&mut *tx)
        .await?;
    let start = day_start(shift_months(beijing_today(), -5));
    let task_count = sync_tasks(&mut tx, start, version).await.map_err(|error| {
        tracing::error!("portrait task projection SQL failed: {error}");
        error
    })?;
    let bulk_count = sync_bulk(&mut tx, start, version).await.map_err(|error| {
        tracing::error!("portrait bulk projection SQL failed: {error}");
        error
    })?;
    let count = task_count + bulk_count;
    sqlx::query("UPDATE portrait_facts SET active=false,updated_at=now() WHERE NOT sync_seen")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE portrait_sync_state SET last_success_at=now(),last_error='',generation=generation+1,fact_count=$2
         WHERE tenant_id=current_tenant()",
    )
    // The first bind is reserved by existing deployments that used a source
    // watermark; keeping it explicit makes this statement easy to inspect.
    .bind(start)
    .bind(count as i64)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(count)
}

pub(crate) async fn process_tenant_guarded(pool: &sqlx::PgPool, tenant: Uuid) -> usize {
    match process_tenant(pool, tenant).await {
        Ok(count) => count,
        Err(error) => {
            tracing::error!(
                "portrait projection failed for tenant {tenant}: {}",
                error.message()
            );
            if let Ok(mut tx) = pool.begin().await {
                if scope(&mut tx, tenant).await.is_ok() {
                    let _ = sqlx::query(
                        "INSERT INTO portrait_sync_state(tenant_id,last_attempt_at,last_error)
                         VALUES(current_tenant(),now(),$1) ON CONFLICT(tenant_id) DO UPDATE SET
                           last_attempt_at=now(),last_error=$1",
                    )
                    .bind(error.message())
                    .execute(&mut *tx)
                    .await;
                    let _ = tx.commit().await;
                }
            }
            0
        }
    }
}
