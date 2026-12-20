//! A delivery is the required scope of a plan stage. Plan progress, sign-off
//! and cost accounting all consume the same effective instance and revision.
use super::{project::Loaded, *};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

pub(super) fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(deliveries))
        .routes(routes!(accept))
}

#[derive(Serialize, Deserialize, ToSchema)]
pub(crate) struct Deliverable {
    pub record_id: Uuid,
    pub record_revision: i32,
    pub confirmed_version: String,
    pub title: String,
    pub object_key: String,
    pub scope_id: Uuid,
    pub range_key: Option<String>,
    pub instance_id: Option<Uuid>,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub completed: bool,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct Delivery {
    pub stage_id: Uuid,
    pub title: String,
    pub plan_revision: i32,
    pub items: Vec<Deliverable>,
    pub partial: bool,
    pub version_key: String,
    pub ready: bool,
}

#[derive(Serialize, ToSchema, FromRow)]
struct Acceptance {
    stage_id: Uuid,
    plan_revision: i32,
    version_key: String,
    voucher: String,
    accepted_at: DateTime<Utc>,
    accepted_by: Uuid,
    #[schema(value_type=Vec<Deliverable>)]
    snapshot: Value,
}

#[derive(Serialize, ToSchema)]
struct DeliveryOverview {
    deliveries: Vec<Delivery>,
    history: Vec<Acceptance>,
    can_accept: bool,
}

#[derive(Deserialize, ToSchema)]
struct DeliveryAcceptanceInput {
    version_key: String,
    voucher: String,
}

pub(crate) async fn batches(tx: &mut Tx, loaded: &Loaded) -> Result<Vec<Delivery>> {
    let Some(plan) = plan::get_plan(tx, loaded.row.id).await? else {
        return Ok(vec![]);
    };
    let revision = plan.revision;
    let data = plan::load_plan_data(tx, loaded, plan).await?;
    let built =
        plan_view::build_plan_views(loaded, plan::beijing_today(), &data, &Default::default());
    let mut deliveries = vec![];
    for stage in built.views.iter().filter(|v| v.item_type == "stage") {
        let partial = built.hidden_required_by_stage.contains_key(&stage.id);
        let mut items = vec![];
        for scope in stage.scopes.iter().filter(|s| s.active && s.required) {
            let item = scope
                .record_item_id
                .and_then(|id| built.index.get(&id))
                .and_then(|idx| built.views.get(*idx));
            let run = item.and_then(|i| i.active_run.as_ref()).filter(|r| {
                !r.stale
                    && r.active
                    && r.input_revision == Some(scope.record_revision)
                    && scope
                        .flow_key
                        .as_ref()
                        .is_none_or(|f| *f == r.instance_flow_key)
                    && scope
                        .range_key
                        .as_ref()
                        .is_none_or(|k| *k == r.instance_range_key)
            });
            items.push(Deliverable {
                record_id: scope.record_id,
                record_revision: scope.record_revision,
                confirmed_version: scope.confirmed_version.clone(),
                title: scope.record_title.clone(),
                object_key: scope.record_view_key.clone(),
                scope_id: scope.id,
                range_key: scope.range_key.clone(),
                instance_id: run.map(|r| r.instance_id),
                started_at: run.map(|r| r.started_at),
                completed_at: run.and_then(|r| r.completed_at),
                completed: scope.completed && run.is_some_and(|r| r.completed_at.is_some()),
            });
        }
        if items.is_empty() && !partial {
            continue;
        }
        items.sort_by_key(|item| item.scope_id);
        let version_key = format!("{:x}", Sha256::digest(json!([stage.id, items]).to_string()));
        let ready = !partial && !items.is_empty() && items.iter().all(|i| i.completed);
        deliveries.push(Delivery {
            stage_id: stage.id,
            title: stage.title.clone(),
            plan_revision: revision,
            items,
            partial,
            version_key,
            ready,
        });
    }
    Ok(deliveries)
}

async fn load(a: &mut Auth, id: Uuid) -> Result<Loaded> {
    project::load(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "项目不存在"))
}

#[utoipa::path(get,path="/projects/{id}/deliveries",responses((status=200,body=DeliveryOverview),(status=403)))]
async fn deliveries(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<DeliveryOverview>> {
    a = a.require("projects").await?;
    let loaded = load(&mut a, id).await?;
    let deliveries = batches(&mut a.tx, &loaded).await?;
    let owner = loaded.role == "owner";
    let mut history: Vec<Acceptance> = if owner {
        sqlx::query_as("SELECT stage_id,plan_revision,version_key,voucher,accepted_by,accepted_at,snapshot FROM delivery_acceptances WHERE project_id=$1 ORDER BY accepted_at DESC").bind(id).fetch_all(&mut *a.tx).await?
    } else {
        vec![]
    };
    history.retain(|h| {
        h.snapshot.as_array().is_some_and(|items| {
            items.iter().all(|item| {
                item["object_key"]
                    .as_str()
                    .and_then(|key| project::view_for(&loaded.def, key))
                    .is_some_and(|v| project::has_action(v, &loaded.role, "view"))
            })
        })
    });
    Ok(Json(DeliveryOverview {
        deliveries,
        history,
        can_accept: owner && !loaded.row.archived,
    }))
}

#[utoipa::path(post,path="/projects/{id}/deliveries/{stage_id}/acceptances",request_body=DeliveryAcceptanceInput,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn accept(
    mut a: Auth,
    Path((id, stage_id)): Path<(Uuid, Uuid)>,
    Json(input): Json<DeliveryAcceptanceInput>,
) -> Result<Json<Change>> {
    a = a.require("projects").await?;
    sqlx::query("SELECT id FROM projects WHERE id=$1 FOR SHARE")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    let loaded = load(&mut a, id).await?;
    if loaded.role != "owner" || loaded.row.archived {
        return a.deny("delivery.accept", stage_id).await;
    }
    let voucher = input.voucher.trim();
    if voucher.is_empty() || voucher.chars().count() > 500 {
        return Err(Error::invalid("请填写 1 到 500 字的签收凭证"));
    }
    sqlx::query("SELECT id FROM project_plans WHERE project_id=$1 FOR UPDATE")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    let delivery = batches(&mut a.tx, &loaded)
        .await?
        .into_iter()
        .find(|d| d.stage_id == stage_id)
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "交付阶段不存在"))?;
    if !delivery.ready || delivery.version_key != input.version_key {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "delivery_changed",
            "交付范围已变化或仍有未完成的必需项，请刷新",
        ));
    }
    let inserted=sqlx::query("INSERT INTO delivery_acceptances(tenant_id,project_id,stage_id,plan_revision,version_key,snapshot,voucher,accepted_by)
     VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING")
     .bind(id).bind(stage_id).bind(delivery.plan_revision).bind(delivery.version_key).bind(json!(delivery.items)).bind(voucher).bind(a.member)
     .execute(&mut *a.tx).await?;
    if inserted.rows_affected() == 0 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "already_accepted",
            "本版交付已登记签收",
        ));
    }
    a.finish("delivery.accept", stage_id.to_string()).await
}
