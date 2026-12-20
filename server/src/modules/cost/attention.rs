//! Operational work is live. It must not disappear when the reporting dates change.
use super::*;
use crate::modules::project::{has_action, view_for};

pub(super) fn recommend(loaded: &Loaded, settings: &mut Value) {
    let flows = &loaded.def.flows;
    settings["flows"] = json!(flows.iter().map(|f|json!({
        "key":f.key, "name":f.name, "ranges":f.ranges.iter().map(|r|json!({"key":r.key,"name":r.name})).collect::<Vec<_>>()
    })).collect::<Vec<_>>());
    if settings["configured"] != false {
        return;
    }
    let (unit, flow, range) = if activity_template(loaded) {
        ("物料清单", Some("prepare_materials"), None)
    } else if view_for(&loaded.def, "requirements").is_some()
        && flows.iter().any(|f| {
            f.key == "development" && f.ranges.iter().any(|r| r.key == "requirement_delivery")
        })
    {
        ("需求", Some("development"), Some("requirement_delivery"))
    } else {
        ("成果", None, None)
    };
    settings["delivery_unit"] = json!(unit);
    settings["completion_flow_key"] = json!(flow);
    settings["completion_range_key"] = json!(range);
}

fn activity_template(loaded: &Loaded) -> bool {
    view_for(&loaded.def, "activity").is_some_and(|v| {
        [("owner", "member"), ("start_date", "date")]
            .iter()
            .all(|(key, kind)| v.fields.iter().any(|f| f.key == *key && f.kind == *kind))
    }) && loaded
        .def
        .flows
        .iter()
        .any(|f| f.key == "prepare_materials" && f.nodes.iter().any(|n| n.key == "review_list"))
}

// Cost managers may have a tenant-wide ledger grant without membership in this project.
pub(super) async fn readable_views(a: &mut Auth, project: Uuid) -> Result<Vec<String>> {
    if !has_perm(a, "projects") {
        return Ok(vec![]);
    }
    let Some(loaded) = load_project(&mut a.tx, a.member, a.admin, project).await? else {
        return Ok(vec![]);
    };
    Ok(loaded
        .def
        .views
        .iter()
        .filter(|v| has_action(v, &loaded.role, "view"))
        .map(|v| v.key.clone())
        .collect())
}

pub(super) async fn instances(
    a: &mut Auth,
    project: Uuid,
    batch: Option<Uuid>,
) -> Result<Vec<Uuid>> {
    let views = readable_views(a, project).await?;
    if views.is_empty() {
        return Ok(vec![]);
    }
    Ok(sqlx::query_scalar(
        "SELECT i.id FROM flow_instances i WHERE i.project_id=$1
         AND ($2::uuid IS NULL OR EXISTS (SELECT FROM cost_delivery_units u WHERE u.project_id=$1 AND u.batch_id=$2 AND u.instance_id=i.id))
         AND NOT EXISTS (SELECT FROM instance_records ir JOIN records r ON r.id=ir.record_id
           WHERE ir.instance_id=i.id AND (r.deleted_at IS NOT NULL OR NOT(r.view_key=ANY($3))))")
        .bind(project).bind(batch).bind(views).fetch_all(&mut *a.tx).await?)
}

#[derive(Deserialize, IntoParams, Default)]
#[into_params(parameter_in=Query)]
pub(super) struct AttentionQuery {
    pub batch_id: Option<Uuid>,
    pub rule_key: Option<String>,
    pub cursor: Option<Uuid>,
}

#[utoipa::path(operation_id="project_cost_attention",get,path="/projects/{id}/costs/attention/items",
 params(("id"=Uuid,Path,),AttentionQuery),responses((status=200,body=Value),(status=403)))]
pub(super) async fn items(
    mut a: Auth,
    AxumPath(id): AxumPath<Uuid>,
    Query(query): Query<AttentionQuery>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, id).await?;
    Ok(Json(live(&mut a, &loaded, &query).await?))
}

pub(super) async fn live(a: &mut Auth, loaded: &Loaded, q: &AttentionQuery) -> Result<Value> {
    let project = loaded.row.id;
    let ids = instances(a, project, q.batch_id).await?;
    let rule = q.rule_key.as_deref().unwrap_or("tasks");
    if !matches!(rule, "tasks" | "activity_missing_fields" | "waits") {
        return Err(bad("不支持的问题类型"));
    }
    // Count before pagination. Distinct activity records and task rows have different denominators.
    let mut result:Value=sqlx::query_scalar(
        "WITH active AS (
          SELECT t.id,t.instance_id,t.node_name,t.status,t.mode,t.role,t.created_at,t.due_at,
            m.name assignee,n.round,
            CASE WHEN t.due_at<now() THEN 0 WHEN t.due_at<=now()+interval '24 hours' THEN 1 ELSE 2 END priority
          FROM tasks t JOIN node_runs n ON n.id=t.node_run_id
          LEFT JOIN memberships m ON m.id=t.assignee_membership_id
          WHERE t.project_id=$1 AND t.instance_id=ANY($2) AND t.status IN ('pending','claimed')
         ), missing AS (
          SELECT r.id,r.id record_id,r.title,r.view_key,
            NULLIF(btrim(r.data->>'owner'),'') IS NULL missing_owner,
            NULLIF(btrim(r.data->>'start_date'),'') IS NULL missing_date
          FROM records r WHERE $3 AND r.project_id=$1 AND r.view_key='activity' AND r.deleted_at IS NULL
          AND (NULLIF(btrim(r.data->>'owner'),'') IS NULL OR NULLIF(btrim(r.data->>'start_date'),'') IS NULL)
          AND EXISTS(SELECT FROM instance_records ir JOIN flow_instances i ON i.id=ir.instance_id
            WHERE ir.record_id=r.id AND ir.kind='input' AND i.id=ANY($2) AND i.flow_key='prepare_materials' AND i.status='running')
         ), waits AS (
          SELECT w.id,w.instance_id,w.from_node_key,w.target_node_key,w.due_at,w.created_at,
            m.name assignee, i.flow_name node_name,
            CASE WHEN w.due_at<now() THEN 0 WHEN w.due_at<=now()+interval '24 hours' THEN 1 ELSE 2 END priority
          FROM flow_waits w JOIN flow_instances i ON i.id=w.instance_id
          LEFT JOIN memberships m ON m.id=w.follower_membership_id
          WHERE w.project_id=$1 AND w.instance_id=ANY($2) AND w.status='waiting'
         ), combined AS (
          SELECT id,priority,due_at,created_at,instance_id,to_jsonb(t) item FROM active t WHERE $4='tasks'
          UNION ALL SELECT id,2,NULL,NULL,NULL,to_jsonb(r) FROM missing r WHERE $4='activity_missing_fields'
          UNION ALL SELECT id,priority,due_at,created_at,instance_id,to_jsonb(w) FROM waits w WHERE $4='waits'
         ), ordered AS (
          SELECT *,row_number() OVER(ORDER BY priority,due_at,created_at,id) seq FROM combined
         ), page AS (
          SELECT * FROM ordered WHERE seq>COALESCE((SELECT seq FROM ordered WHERE id=$5),0) ORDER BY seq LIMIT 25
         )
         SELECT jsonb_build_object(
          'pending_count',(SELECT count(*) FROM active),
          'unclaimed_count',(SELECT count(*) FROM active WHERE mode='claim' AND status='pending'),
          'claimed_count',(SELECT count(*) FROM active WHERE status='claimed'),
          'overdue_count',(SELECT count(*) FROM active WHERE priority=0),
          'due_soon_count',(SELECT count(*) FROM active WHERE priority=1),
          'waiting_count',(SELECT count(*) FROM waits),
          'urgent_waits',(SELECT count(*) FROM waits WHERE priority<2),
          'missing_count',(SELECT count(*) FROM missing),
          'total',(SELECT count(*) FROM combined),
          'next_cursor', (SELECT id FROM page WHERE seq<(SELECT count(*) FROM combined) AND seq=(SELECT max(seq) FROM page)),
          'items',COALESCE((SELECT jsonb_agg(p.item||COALESCE(ref.data,'{}'::jsonb) ORDER BY p.seq)
             FROM page p LEFT JOIN LATERAL (
               SELECT jsonb_build_object('record_id',r.id,'title',r.title,'view_key',r.view_key) data
               FROM instance_records ir JOIN records r ON r.id=ir.record_id
               WHERE ir.instance_id=p.instance_id ORDER BY ir.kind, ir.created_at, r.id LIMIT 1
             ) ref ON true),'[]'::jsonb))")
        .bind(project).bind(&ids).bind(activity_template(loaded)).bind(rule).bind(q.cursor)
        .fetch_one(&mut *a.tx).await?;
    result["as_of"] = json!(Utc::now());
    Ok(result)
}

// A direct project charge can be linked to a record without duplicating the receipt.
// Allocations always use the separate allocation workflow.
#[utoipa::path(operation_id="project_cost_attribution",put,
    path="/projects/{id}/costs/entries/{entry_id}/attribution",request_body=Value,
    responses((status=200,body=Value),(status=403),(status=404),(status=409),(status=422)))]
pub(super) async fn attribute(
    mut a: Auth,
    AxumPath((project, entry)): AxumPath<(Uuid, Uuid)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>> {
    a = a.require("cost").await?;
    let loaded = load_for_cost(&mut a, project).await?;
    require_manage(&a, &loaded)?;
    require_archived_writable(&loaded)?;
    let mode = required_string(&body, "mode", "请选择费用归属")?;
    let record = uuid_field(&body, "record_id")?;
    if !matches!(mode.as_str(), "record" | "shared" | "unlinked")
        || (mode == "record") != record.is_some()
    {
        return Err(bad("归属类型与记录不匹配"));
    }
    let views = readable_views(&mut a, project).await?;
    let (previous, detail): (Option<Uuid>, Value) = sqlx::query_as(
        "SELECT e.record_id,e.detail FROM cost_entries e
         WHERE e.project_id=$1 AND e.id=$2 AND e.category='model' AND e.superseded_by_id IS NULL
           AND NOT e.allocated AND NOT EXISTS(SELECT FROM cost_allocations a WHERE a.entry_id=e.id)
         FOR UPDATE",
    )
    .bind(project)
    .bind(entry)
    .fetch_optional(&mut *a.tx)
    .await?
    .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "未找到可调整的直接费用"))?;
    let revision = detail["attribution_revision"].as_u64().unwrap_or_default();
    if body["revision"].as_u64() != Some(revision) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "revision_conflict",
            "归属已变更，请刷新费用明细",
        ));
    }
    let mut target_revision = None;
    for id in [previous, record].into_iter().flatten() {
        let current:i32=sqlx::query_scalar("SELECT revision FROM records WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL AND view_key=ANY($3) FOR SHARE")
            .bind(project).bind(id).bind(&views).fetch_optional(&mut *a.tx).await?.ok_or_else(||bad("关联记录不存在或不可见"))?;
        if Some(id) == record {
            if body["record_revision"].as_i64() != Some(i64::from(current)) {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "revision_conflict",
                    "记录版本已更新，请重新选择",
                ));
            }
            target_revision = Some(current);
        }
    }
    let change = json!({"attribution":mode,"attribution_revision":revision+1,"attribution_record_revision":target_revision});
    sqlx::query("UPDATE cost_entries SET record_id=$3,detail=detail||$4,updated_at=now() WHERE project_id=$1 AND id=$2")
        .bind(project).bind(entry).bind(record).bind(&change).execute(&mut *a.tx).await?;
    a.finish_audit(
        "cost.entry.attribute",
        format!(
            "entry:{entry} {previous:?} -> {mode} {record:?} v{}",
            revision + 1
        ),
    )
    .await?;
    Ok(Json(change))
}
