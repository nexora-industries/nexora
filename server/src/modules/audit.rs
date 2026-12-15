use super::*;
use axum::extract::Query;
use chrono::{DateTime, Utc};
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(logs))
}

#[derive(FromRow, Serialize, ToSchema)]
struct Log {
    id: Uuid,
    tenant_id: Uuid,
    membership_id: Option<Uuid>,
    actor: String,
    action: String,
    target: String,
    request_id: Uuid,
    result: String,
    created_at: DateTime<Utc>,
}
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
struct Filters {
    actor: Option<String>,
    action: Option<String>,
    result: Option<String>,
    from: Option<DateTime<Utc>>,
    until: Option<DateTime<Utc>>,
    project: Option<Uuid>,
    offset: Option<u32>,
}

#[utoipa::path(get,path="/audit-logs",params(Filters),responses((status=200,body=[Log]),(status=403)))]
async fn logs(auth: Auth, Query(f): Query<Filters>) -> Result<Json<Vec<Log>>> {
    let mut a = auth.require("audit").await?;
    Ok(Json(sqlx::query_as("SELECT * FROM audit_logs WHERE ($1::text IS NULL OR actor=$1) AND ($2::text IS NULL OR action=$2)
      AND ($3::text IS NULL OR result=$3) AND ($4::timestamptz IS NULL OR created_at >=$4) AND ($5::timestamptz IS NULL OR created_at<$5)
      AND ($6::text IS NULL OR target=$6 OR target LIKE $6 || '/%' OR target LIKE $6 || ' %')
      ORDER BY created_at DESC,id DESC LIMIT 50 OFFSET $7")
      .bind(f.actor).bind(f.action).bind(f.result).bind(f.from).bind(f.until).bind(f.project.map(|id| id.to_string())).bind(i64::from(f.offset.unwrap_or(0))).fetch_all(&mut *a.tx).await?))
}
