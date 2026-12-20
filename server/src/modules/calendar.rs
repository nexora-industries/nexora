use super::*;
use axum::extract::Query;
use chrono::{Datelike, NaiveDate};
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new().routes(routes!(calendar))
}

#[derive(Serialize, ToSchema, FromRow)]
struct CalendarEntry {
    date: String,
    name: String,
    day_type: String,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in=Query)]
struct CalendarFilters {
    /// 月份，格式为 YYYY-MM。
    month: String,
}

#[utoipa::path(get,path="/calendar",params(CalendarFilters),responses((status=200,body=[CalendarEntry]),(status=403),(status=422)))]
async fn calendar(
    mut a: Auth,
    Query(f): Query<CalendarFilters>,
) -> Result<Json<Vec<CalendarEntry>>> {
    a = a.require("calendar").await?;
    let start = NaiveDate::parse_from_str(&format!("{}-01", f.month.trim()), "%Y-%m-%d")
        .map_err(|_| Error::invalid("月份格式应为 YYYY-MM"))?;
    let (next_year, next_month) = if start.month() == 12 {
        (start.year() + 1, 1)
    } else {
        (start.year(), start.month() + 1)
    };
    let end = NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .ok_or_else(|| Error::invalid("月份超出有效范围"))?;
    Ok(Json(
        sqlx::query_as(
            "SELECT date::text date,name,day_type FROM calendar_days
             WHERE date>=$1 AND date<$2 ORDER BY date",
        )
        .bind(start)
        .bind(end)
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}
