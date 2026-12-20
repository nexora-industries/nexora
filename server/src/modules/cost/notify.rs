//! 降本增效周期性提醒的幂等投递。Worker 每次轮询执行，读状态不会被重扫覆盖。
use super::*;
use sqlx::PgPool;

async fn dispatch_project_actions(tx: &mut Tx, tenant: Uuid) -> Result<usize> {
    let _ = tenant;
    let improvements = sqlx::query(
        "WITH due AS (
           SELECT i.id,i.project_id,i.title,i.review_date,i.owner_membership_id,i.status,
                  CASE WHEN i.review_date < (now() AT TIME ZONE 'Asia/Shanghai')::date
                       THEN 'improvement_overdue' ELSE 'improvement_due' END AS kind,
                  p.name AS project_name,
                  CASE WHEN i.review_date < (now() AT TIME ZONE 'Asia/Shanghai')::date
                       THEN '逾期复盘' ELSE '即将到期复盘' END AS label
           FROM cost_improvements i JOIN projects p ON p.id=i.project_id
           WHERE i.status IN ('trial','review') AND i.review_date IS NOT NULL
             AND i.review_date <= (now() AT TIME ZONE 'Asia/Shanghai')::date + 7
             AND p.archived=false
         ),
         recipients AS (
           SELECT * FROM due WHERE owner_membership_id IS NOT NULL
           UNION
           SELECT d.* FROM due d
           JOIN project_members pm ON pm.project_id=d.project_id AND pm.role='owner'
           WHERE d.owner_membership_id IS NULL
         )
         INSERT INTO cost_notifications(tenant_id,membership_id,project_id,kind,dedupe_key,title,body,payload)
         SELECT current_tenant(),r.owner_membership_id,r.project_id,r.kind,
           'improvement_due:'||r.id::text,
           r.label||'：'||r.title,
           '项目「'||r.project_name||'」的改进项状态为 '||r.status||'，约定 '||r.review_date::text||' 前复盘。',
           jsonb_build_object('route','/projects/'||r.project_id::text||'/costs?tab=improvements',
             'project_id',r.project_id,'improvement_id',r.id)
         FROM recipients r
         JOIN memberships m ON m.id=r.owner_membership_id AND m.active
         ON CONFLICT(tenant_id,membership_id,dedupe_key) DO UPDATE SET
           kind=EXCLUDED.kind,title=EXCLUDED.title,body=EXCLUDED.body,payload=EXCLUDED.payload,updated_at=now()",
    )
    .execute(&mut **tx)
    .await?
    .rows_affected();
    let waits = sqlx::query(
        "WITH due AS (
           SELECT w.id,w.project_id,w.from_node_key,w.target_node_key,w.kind,w.description,w.due_at,
                  w.follower_membership_id,w.created_at,p.name AS project_name,
                  CASE WHEN w.due_at < now() THEN 'wait_overdue' ELSE 'wait_due' END AS notice_kind,
                  CASE WHEN w.due_at < now() THEN '关键等待已逾期' ELSE '关键等待即将到期' END AS label
           FROM flow_waits w JOIN projects p ON p.id=w.project_id
           WHERE w.status='waiting' AND w.due_at IS NOT NULL
             AND w.due_at <= now()+interval '24 hours' AND p.archived=false
         ),
         recipients AS (
           SELECT * FROM due WHERE follower_membership_id IS NOT NULL
           UNION
           SELECT d.* FROM due d JOIN project_members pm ON pm.project_id=d.project_id AND pm.role='owner'
           WHERE d.follower_membership_id IS NULL
         )
         INSERT INTO cost_notifications(tenant_id,membership_id,project_id,kind,dedupe_key,title,body,payload)
         SELECT current_tenant(),r.follower_membership_id,r.project_id,r.notice_kind,
           'wait_due:'||r.id::text,
           r.label||'：'||r.from_node_key||' → '||r.target_node_key,
           '项目「'||r.project_name||'」的'||COALESCE(NULLIF(r.description,''),r.kind)||'等待约定 '
             ||to_char(r.due_at AT TIME ZONE 'Asia/Shanghai','MM-DD HH24:MI')||'（北京时间）到期。',
           jsonb_build_object('route','/projects/'||r.project_id::text||'/costs?tab=bottlenecks',
             'project_id',r.project_id,'wait_id',r.id)
         FROM recipients r
         JOIN memberships m ON m.id=r.follower_membership_id AND m.active
         ON CONFLICT(tenant_id,membership_id,dedupe_key) DO UPDATE SET
           kind=EXCLUDED.kind,title=EXCLUDED.title,body=EXCLUDED.body,payload=EXCLUDED.payload,updated_at=now()",
    )
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok((improvements + waits) as usize)
}

async fn dispatch_trend_alerts(tx: &mut Tx, tenant: Uuid) -> Result<usize> {
    let _ = tenant;
    let projects: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT b.project_id FROM cost_trend_baselines b
         JOIN projects p ON p.id=b.project_id WHERE p.archived=false",
    )
    .fetch_all(&mut **tx)
    .await?;
    let mut count = 0_usize;
    for project in projects {
        let overview =
            super::analysis::project_overview(tx, project, &super::CostPeriodQuery::default())
                .await?;
        if overview["trend_alert_count"].as_i64().unwrap_or(0) == 0 {
            continue;
        }
        let project_name: Option<String> =
            sqlx::query_scalar("SELECT name FROM projects WHERE id=$1")
                .bind(project)
                .fetch_optional(&mut **tx)
                .await?;
        let project_name = project_name.as_deref().unwrap_or("项目");
        for alert in overview["trend_alerts"].as_array().into_iter().flatten() {
            if alert["triggered"] != true {
                continue;
            }
            let metric = alert["metric"].as_str().unwrap_or("");
            let node_key = alert["node_key"].as_str().unwrap_or("");
            let currency = alert["currency"].as_str().unwrap_or("CNY");
            let periods = alert["periods"].as_array();
            let period_end = periods
                .and_then(|items| items.get(1))
                .and_then(|item| item["to"].as_str())
                .unwrap_or("");
            let label = alert["label"].as_str().unwrap_or("趋势提醒");
            let message = alert["message"].as_str().unwrap_or("");
            let dedupe = format!("trend_alert:{metric}:{node_key}:{currency}:{period_end}");
            let payload = json!({
                "route":format!("/projects/{project}/costs"),
                "project_id":project,
                "metric":metric,"node_key":node_key,"period_end":period_end
            });
            count += sqlx::query(
                "INSERT INTO cost_notifications(tenant_id,membership_id,project_id,kind,dedupe_key,title,body,payload)
                 SELECT current_tenant(),pm.membership_id,$1,'trend_alert',$2,$3,$4,$5
                 FROM project_members pm JOIN memberships m ON m.id=pm.membership_id AND m.active
                 JOIN projects p ON p.id=pm.project_id AND p.archived=false
                 WHERE pm.project_id=$1 AND pm.role='owner'
                 ON CONFLICT(tenant_id,membership_id,dedupe_key) DO UPDATE SET
                   title=EXCLUDED.title,body=EXCLUDED.body,payload=EXCLUDED.payload,updated_at=now()",
            )
            .bind(project)
            .bind(&dedupe)
            .bind(format!("趋势提醒：{project_name} · {label}"))
            .bind(message)
            .bind(payload)
            .execute(&mut **tx)
            .await?
            .rows_affected() as usize;
        }
    }
    Ok(count)
}

/// 逐租户扫描到期复盘、关键等待与已触发的趋势提醒。幂等合并，可重复调用。
async fn dispatch_tenant_inner(pool: &PgPool, tenant: Uuid) -> Result<usize> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
        .bind(tenant.to_string())
        .execute(&mut *tx)
        .await?;
    let mut count = dispatch_project_actions(&mut tx, tenant).await?;
    count += dispatch_trend_alerts(&mut tx, tenant).await?;
    tx.commit().await?;
    Ok(count)
}

pub(crate) async fn dispatch_tenant(
    pool: &PgPool,
    tenant: Uuid,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    dispatch_tenant_inner(pool, tenant).await.map_err(|error| {
        Box::new(std::io::Error::other(error.message())) as Box<dyn std::error::Error>
    })
}

pub(super) async fn list_notifications(
    tx: &mut Tx,
    member: Uuid,
    unread: Option<bool>,
    limit: i64,
) -> Result<Value> {
    let rows: Vec<(
        Uuid,
        Uuid,
        String,
        String,
        String,
        String,
        Value,
        Option<DateTime<Utc>>,
        DateTime<Utc>,
    )> = sqlx::query_as(
        "SELECT n.id,n.project_id,p.name,n.kind,n.title,n.body,n.payload,n.read_at,n.created_at
         FROM cost_notifications n JOIN projects p ON p.id=n.project_id
         WHERE n.membership_id=$1 AND ($2::bool IS NOT TRUE OR n.read_at IS NULL)
         ORDER BY n.created_at DESC,n.id DESC LIMIT $3",
    )
    .bind(member)
    .bind(unread)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    let unread_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cost_notifications WHERE membership_id=$1 AND read_at IS NULL",
    )
    .bind(member)
    .fetch_one(&mut **tx)
    .await?;
    let notifications: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "id":row.0,"project_id":row.1,"project_name":row.2,"kind":row.3,"title":row.4,
                "body":row.5,"payload":row.6,"read_at":row.7,"created_at":row.8
            })
        })
        .collect();
    Ok(json!({"unread_count":unread_count,"notifications":notifications}))
}
