use super::*;
use chrono::Duration;
use std::cmp::Ordering;

#[derive(Clone, Debug)]
pub(super) struct CostLine {
    pub id: Uuid,
    pub line_id: Option<Uuid>,
    pub category: String,
    pub status: String,
    pub occurred_at: Option<DateTime<Utc>>,
    pub work_date: Option<NaiveDate>,
    pub description: String,
    pub source_system: String,
    pub source_line_id: Option<String>,
    pub quantity: Option<f64>,
    pub unit: Option<String>,
    pub unit_price: Option<f64>,
    pub amount_m: Option<i128>,
    pub currency: String,
    pub batch_id: Option<Uuid>,
    pub record_id: Option<Uuid>,
    pub instance_id: Option<Uuid>,
    pub task_id: Option<Uuid>,
    pub node_key: Option<String>,
    pub round: Option<i32>,
    pub detail: Value,
    pub allocated_share: bool,
}

#[derive(Clone, FromRow)]
pub(super) struct UnitRow {
    pub id: Uuid,
    pub batch_id: Uuid,
    pub record_id: Option<Uuid>,
    pub instance_id: Option<Uuid>,
    pub confirmed_version: String,
    pub record_revision: Option<i32>,
    pub completion_scope: String,
    pub group_key: String,
    pub state: String,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub first_pass: Option<bool>,
    pub first_conclusion_at: Option<DateTime<Utc>>,
    pub source: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Clone, Debug, FromRow)]
pub(super) struct BatchRow {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub stage_item_id: Option<Uuid>,
    pub group_key: String,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub status: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Default, Clone, Debug)]
pub(super) struct Summary {
    pub total_m: i128,
    pub categories: BTreeMap<String, i128>,
    pub status_counts: BTreeMap<String, i64>,
    pub known_count: i64,
    pub unreconciled_count: i64,
    pub unreconciled_amount_m: i128,
    pub unpriced_count: i64,
    pub unpriced_labor_minutes: i64,
    pub labor_minutes: i64,
    pub rework_minutes: i64,
    pub model_input_tokens: i64,
    pub model_cached_tokens: i64,
    pub model_output_tokens: i64,
    pub model_call_count: i64,
    pub unlinked_model_calls: i64,
    pub estimated_m: i128,
    pub known_labor_count: i64,
    pending_categories: BTreeMap<String, &'static str>,
    estimated_categories: BTreeMap<String, i128>,
}

#[derive(Default, Clone, Debug)]
pub(super) struct DeliverySummary {
    pub completed: i64,
    pub in_progress: i64,
    pub terminated: i64,
    pub first_pass_true: i64,
    pub first_pass_false: i64,
    pub first_pass_unknown: i64,
    pub cycle_seconds: Vec<i64>,
    pub groups: BTreeMap<String, i64>,
}

impl DeliverySummary {
    fn first_pass_total(&self) -> i64 {
        self.first_pass_true + self.first_pass_false
    }
    fn first_pass_rate(&self) -> Option<f64> {
        if self.first_pass_total() > 0 {
            Some(round6(
                self.first_pass_true as f64 / self.first_pass_total() as f64,
            ))
        } else {
            None
        }
    }
    fn cycle_median_seconds(&self) -> Option<f64> {
        if self.cycle_seconds.is_empty() {
            None
        } else {
            Some(percentile(&self.cycle_seconds, 0.5))
        }
    }
    fn cycle_p90_seconds(&self) -> Option<f64> {
        if self.cycle_seconds.is_empty() {
            None
        } else {
            Some(percentile(&self.cycle_seconds, 0.9))
        }
    }
}

#[derive(Clone, Debug)]
struct ResolvedPeriod {
    from: NaiveDate,
    to: NaiveDate,
    prev_from: NaiveDate,
    prev_to: NaiveDate,
    batch: Option<BatchRow>,
    compare: Option<BatchRow>,
    label: String,
    comparison_label: String,
    kind: &'static str,
}

fn categories() -> Vec<(&'static str, &'static str)> {
    CATEGORY_LABELS.to_vec()
}

fn category_label(key: &str) -> &'static str {
    categories()
        .into_iter()
        .find(|(value, _)| *value == key)
        .map(|(_, label)| label)
        .unwrap_or("其他")
}

fn micros(value: f64) -> Option<i128> {
    let scaled = value * 1_000_000.0;
    if scaled.is_finite() {
        Some(scaled.round() as i128)
    } else {
        None
    }
}

fn amount_f64(value: i128) -> f64 {
    round6(value as f64 / 1_000_000.0)
}

fn amount_f64_opt(value: Option<i128>) -> Value {
    value
        .map(amount_f64)
        .map(Value::from)
        .unwrap_or(Value::Null)
}

fn percentile(values: &[i64], p: f64) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    if sorted.is_empty() {
        return 0.0;
    }
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index.min(sorted.len() - 1)] as f64
}

fn line_date(line: &CostLine) -> NaiveDate {
    line.work_date
        .or_else(|| line.occurred_at.map(shanghai_date))
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).unwrap())
}

fn line_in(line: &CostLine, from: NaiveDate, to: NaiveDate, batch: Option<Uuid>) -> bool {
    if let Some(batch) = batch {
        return line.batch_id == Some(batch);
    }
    let date = line_date(line);
    date >= from && date <= to
}

fn load_lines_sql(_project: Uuid, _currency: &str) -> (String, String) {
    let entries = "WITH project_entries AS (
        SELECT e.id AS entry_id,a.id AS allocation_id,e.category,e.status,e.source_system,
          e.source_line_id,e.description,e.occurred_at,e.quantity::float8 AS quantity,
          e.unit,a.id IS NULL AS direct_line,
          CASE WHEN a.id IS NULL THEN e.unit_price::float8 END AS unit_price,
          CASE WHEN a.id IS NULL THEN e.detail ELSE '{}'::jsonb END AS detail,
          CASE WHEN a.id IS NULL THEN e.amount::float8 ELSE a.amount::float8 END AS amount,
          e.currency,
          COALESCE(a.batch_id,e.batch_id) AS batch_id,
          COALESCE(a.record_id,e.record_id) AS record_id,
          e.instance_id,e.task_id,e.node_key,e.round AS round_no
        FROM cost_entries e
        JOIN cost_allocations a ON a.tenant_id=e.tenant_id AND a.entry_id=e.id AND a.project_id=$1
        WHERE e.superseded_by_id IS NULL AND e.currency=$2
        UNION ALL
        SELECT e.id,NULL,e.category,e.status,e.source_system,e.source_line_id,e.description,e.occurred_at,
          e.quantity::float8,e.unit,true,e.unit_price::float8,e.detail,e.amount::float8,e.currency,
          e.batch_id,e.record_id,e.instance_id,e.task_id,e.node_key,e.round
        FROM cost_entries e
        WHERE e.project_id=$1 AND e.superseded_by_id IS NULL AND e.currency=$2
          AND NOT EXISTS (SELECT 1 FROM cost_allocations a WHERE a.tenant_id=e.tenant_id AND a.entry_id=e.id)
      )
      SELECT entry_id AS id,allocation_id AS line_id,category,status,'entry' AS line_kind,
        NULL::date AS work_date,description,source_system,source_line_id,quantity,unit,unit_price,
        amount,currency,batch_id,record_id,instance_id,task_id,node_key,round_no,detail,
        (allocation_id IS NOT NULL) AS allocated_share,occurred_at
      FROM project_entries".to_owned();
    let labor = "SELECT l.id,NULL::uuid AS line_id,'labor'::text AS category,'labor_imputed'::text AS status,
        'labor'::text AS line_kind,l.work_date,
        COALESCE(NULLIF(l.role_name,''),l.role_key) || ' · ' ||
          CASE l.kind WHEN 'rework' THEN '返工' WHEN 'review' THEN '评审' WHEN 'takeover' THEN '人工接管'
            WHEN 'other' THEN '其他' ELSE '首次办理' END AS description,
        l.source_system,COALESCE(l.external_id,l.id::text) AS source_line_id,
        l.minutes::float8 AS quantity,'分钟'::text AS unit,r.price::float8 AS unit_price,
        CASE WHEN r.id IS NULL THEN NULL ELSE round(l.minutes::numeric*r.price/60,6)::float8 END AS amount,
        COALESCE(r.currency,$2) AS currency,l.batch_id,l.record_id,l.instance_id,NULL::uuid AS task_id,
        l.node_key,l.round AS round_no,
        l.detail || jsonb_build_object('work_kind',l.kind,'minutes',l.minutes,'role_key',l.role_key,
          'role_name',l.role_name,'rework_reason',l.rework_reason,'member_id',l.membership_id,
          'worker_name',l.worker_name,'rate_id',r.id,'rate_version',r.version,
          'correction_reason',l.correction_reason) AS detail,
        false AS allocated_share,
        (l.work_date::timestamp AT TIME ZONE 'Asia/Shanghai') AS occurred_at
      FROM cost_labor_entries l
      LEFT JOIN LATERAL (
        SELECT r.id,r.price,r.currency,r.version FROM cost_rates r
        WHERE r.kind='labor' AND (r.rate_key=l.membership_id::text OR r.rate_key=l.role_key) AND r.currency=$2
          AND r.effective_from <= (l.work_date::timestamp AT TIME ZONE 'Asia/Shanghai')
          AND (r.effective_to IS NULL OR r.effective_to > (l.work_date::timestamp AT TIME ZONE 'Asia/Shanghai'))
        ORDER BY (r.rate_key=l.membership_id::text) DESC,r.effective_from DESC,r.version DESC LIMIT 1
      ) r ON true
      WHERE l.project_id=$1 AND l.status='confirmed'".to_owned();
    // cost_labor_entries has no detail column; the expression above is patched
    // by the caller after selecting the common row shape.
    let labor = labor.replace("l.detail || jsonb_build_object(", "jsonb_build_object(");
    (entries, labor)
}

#[derive(FromRow)]
struct RawCostLine {
    id: Uuid,
    line_id: Option<Uuid>,
    category: String,
    status: String,
    line_kind: String,
    work_date: Option<NaiveDate>,
    description: String,
    source_system: String,
    source_line_id: Option<String>,
    quantity: Option<f64>,
    unit: Option<String>,
    unit_price: Option<f64>,
    amount: Option<f64>,
    currency: String,
    batch_id: Option<Uuid>,
    record_id: Option<Uuid>,
    instance_id: Option<Uuid>,
    task_id: Option<Uuid>,
    node_key: Option<String>,
    round_no: Option<i32>,
    detail: Value,
    allocated_share: bool,
    occurred_at: Option<DateTime<Utc>>,
}

fn convert_line(row: RawCostLine) -> CostLine {
    let mut detail = row.detail;
    if detail.is_null() {
        detail = json!({});
    }
    let work_date = if row.line_kind == "labor" {
        row.work_date
    } else {
        None
    };
    CostLine {
        id: row.id,
        line_id: row.line_id,
        category: row.category,
        status: row.status,
        occurred_at: row.occurred_at,
        work_date,
        description: row.description,
        source_system: row.source_system,
        source_line_id: row.source_line_id,
        quantity: row.quantity,
        unit: row.unit,
        unit_price: row.unit_price,
        amount_m: row.amount.and_then(micros),
        currency: row.currency,
        batch_id: row.batch_id,
        record_id: row.record_id,
        instance_id: row.instance_id,
        task_id: row.task_id,
        node_key: row.node_key,
        round: row.round_no,
        detail,
        allocated_share: row.allocated_share,
    }
}

pub(super) async fn load_lines(
    tx: &mut Tx,
    project: Uuid,
    currency: &str,
) -> Result<Vec<CostLine>> {
    let (entries_sql, labor_sql) = load_lines_sql(project, currency);
    let mut rows: Vec<RawCostLine> = sqlx::query_as(&entries_sql)
        .bind(project)
        .bind(currency)
        .fetch_all(&mut **tx)
        .await?;
    let labor: Vec<RawCostLine> = sqlx::query_as(&labor_sql)
        .bind(project)
        .bind(currency)
        .fetch_all(&mut **tx)
        .await?;
    rows.extend(labor);
    Ok(rows.into_iter().map(convert_line).collect())
}

fn summarize(lines: &[CostLine], from: NaiveDate, to: NaiveDate, batch: Option<Uuid>) -> Summary {
    let mut summary = Summary::default();
    for line in lines.iter().filter(|line| line_in(line, from, to, batch)) {
        let status_key = line.status.clone();
        if line.category == "labor" {
            summary.labor_minutes += line.quantity.unwrap_or(0.0).round() as i64;
            summary.known_labor_count += 1;
            if line.detail["work_kind"].as_str() == Some("rework") {
                summary.rework_minutes += line.quantity.unwrap_or(0.0).round() as i64;
            }
        }
        if line.category == "model" {
            summary.model_call_count += 1;
            if line.record_id.is_none()
                && !line.allocated_share
                && line.detail["attribution"] != "shared"
            {
                summary.unlinked_model_calls += 1;
            }
            summary.model_input_tokens += line.detail["input_tokens"].as_i64().unwrap_or(0);
            summary.model_cached_tokens +=
                line.detail["cache_hit_input_tokens"].as_i64().unwrap_or(0);
            summary.model_output_tokens += line.detail["output_tokens"].as_i64().unwrap_or(0);
        }
        if line.status == "unreconciled" {
            summary
                .pending_categories
                .insert(line.category.clone(), "unreconciled");
            summary.unreconciled_count += 1;
            if let Some(amount) = line.amount_m {
                summary.unreconciled_amount_m += amount;
            }
            *summary
                .status_counts
                .entry("unreconciled".into())
                .or_default() += 1;
            continue;
        }
        match line.amount_m {
            Some(amount) => {
                if line.status == "estimated" {
                    summary.estimated_m += amount;
                    *summary
                        .estimated_categories
                        .entry(line.category.clone())
                        .or_default() += amount;
                } else {
                    summary.known_count += 1;
                }
                summary.total_m += amount;
                *summary.categories.entry(line.category.clone()).or_default() += amount;
                *summary.status_counts.entry(status_key).or_default() += 1;
            }
            None => {
                summary
                    .pending_categories
                    .entry(line.category.clone())
                    .or_insert("unpriced");
                summary.unpriced_count += 1;
                if line.category == "labor" {
                    summary.unpriced_labor_minutes += line.quantity.unwrap_or(0.0).round() as i64;
                }
                *summary
                    .status_counts
                    .entry("missing_price".into())
                    .or_default() += 1;
            }
        }
    }
    summary
}

fn delivery_summary(
    units: &[UnitRow],
    from: NaiveDate,
    to: NaiveDate,
    batch: Option<Uuid>,
) -> DeliverySummary {
    let mut summary = DeliverySummary::default();
    let in_date = |value: Option<DateTime<Utc>>| {
        value.is_some_and(|value| {
            let date = shanghai_date(value);
            date >= from && date <= to
        })
    };
    for unit in units {
        let matches_batch = batch.is_some_and(|id| unit.batch_id == id);
        if batch.is_some() && !matches_batch {
            continue;
        }
        if unit.state == "in_progress" {
            let relevant = batch.is_some() || in_date(unit.started_at.or(Some(unit.created_at)));
            if relevant {
                summary.in_progress += 1;
            }
            continue;
        }
        if unit.state == "terminated" {
            if batch.is_some() || in_date(unit.completed_at.or(Some(unit.created_at))) {
                summary.terminated += 1;
            }
            continue;
        }
        let completion_matches = batch.is_some() || in_date(unit.completed_at);
        if completion_matches {
            summary.completed += 1;
            match unit.first_pass {
                Some(true) => summary.first_pass_true += 1,
                Some(false) => summary.first_pass_false += 1,
                None => summary.first_pass_unknown += 1,
            }
            if let (Some(start), Some(end)) = (unit.started_at, unit.completed_at) {
                if end >= start {
                    summary
                        .cycle_seconds
                        .push((end - start).num_seconds().max(0));
                }
            }
            *summary.groups.entry(unit.group_key.clone()).or_default() += 1;
        }
        // First-pass rate is dated by first conclusion, not by completion.
        if batch.is_none()
            && unit.first_pass.is_some()
            && in_date(unit.first_conclusion_at)
            && !completion_matches
        {
            // Include in the numerator/denominator even when the record only
            // completed after the period boundary.
            match unit.first_pass {
                Some(true) => summary.first_pass_true += 1,
                Some(false) => summary.first_pass_false += 1,
                None => {}
            }
        }
    }
    // Remove duplicate first-conclusion counting for units whose completion
    // was also in the period (the common path above already counted them).
    if batch.is_none() {
        // The earlier loop already included every completed unit in the
        // period. Reconstruct first-pass totals directly from conclusions.
        summary.first_pass_true = 0;
        summary.first_pass_false = 0;
        summary.first_pass_unknown = 0;
        for unit in units {
            if unit.state == "completed" && in_date(unit.first_conclusion_at.or(unit.completed_at))
            {
                match unit.first_pass {
                    Some(true) => summary.first_pass_true += 1,
                    Some(false) => summary.first_pass_false += 1,
                    None => summary.first_pass_unknown += 1,
                }
            }
        }
    }
    summary
}

async fn resolve_period(
    tx: &mut Tx,
    project: Uuid,
    query: &CostPeriodQuery,
    today: NaiveDate,
) -> Result<ResolvedPeriod> {
    let batch = if let Some(id) = query.batch_id {
        let row: Option<BatchRow> = sqlx::query_as(
            "SELECT id,name,description,stage_item_id,group_key,started_at,completed_at,status,created_at
             FROM cost_batches WHERE project_id=$1 AND id=$2",
        )
        .bind(project)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await?;
        Some(row.ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "交付批次不存在"))?)
    } else {
        None
    };
    if let Some(batch) = batch {
        let from = shanghai_date(batch.started_at);
        let to = batch.completed_at.map(shanghai_date).unwrap_or(today);
        let compare = if let Some(id) = query.compare_batch_id {
            if id == batch.id {
                return Err(bad("对照批次不能与当前批次相同"));
            }
            let row: Option<BatchRow> = sqlx::query_as(
                "SELECT id,name,description,stage_item_id,group_key,started_at,completed_at,status,created_at
                 FROM cost_batches WHERE project_id=$1 AND id=$2",
            )
            .bind(project)
            .bind(id)
            .fetch_optional(&mut **tx)
            .await?;
            Some(
                row.ok_or_else(|| {
                    Error::new(StatusCode::NOT_FOUND, "not_found", "对照批次不存在")
                })?,
            )
        } else {
            let row: Option<BatchRow> = sqlx::query_as(
                "SELECT id,name,description,stage_item_id,group_key,started_at,completed_at,status,created_at
                 FROM cost_batches WHERE project_id=$1 AND id<>$2
                   AND completed_at <= COALESCE($3,$4)
                 ORDER BY completed_at DESC NULLS LAST,started_at DESC LIMIT 1",
            )
            .bind(project)
            .bind(batch.id)
            .bind(batch.completed_at)
            .bind(&batch.started_at)
            .fetch_optional(&mut **tx)
            .await?;
            row
        };
        let prev_from = compare
            .as_ref()
            .map(|item| shanghai_date(item.started_at))
            .unwrap_or(to);
        let prev_to = compare
            .as_ref()
            .map(|item| item.completed_at.map(shanghai_date).unwrap_or(today))
            .unwrap_or_else(|| to.pred_opt().unwrap_or(to));
        return Ok(ResolvedPeriod {
            from,
            to,
            prev_from,
            prev_to,
            label: format!("{} · {} 至 {}", batch.name, from, to),
            comparison_label: compare
                .as_ref()
                .map(|item| item.name.clone())
                .unwrap_or_else(|| "无对照批次".into()),
            kind: "batch",
            batch: Some(batch),
            compare,
        });
    }
    let to = query.to.unwrap_or_else(|| today - Duration::days(1));
    let from = query.from.unwrap_or_else(|| to - Duration::days(27));
    if to < from {
        return Err(bad("结束日期不能早于开始日期"));
    }
    let prev_to = from.pred_opt().ok_or_else(|| bad("日期超出可比较范围"))?;
    let prev_from = prev_to - Duration::days(27);
    Ok(ResolvedPeriod {
        from,
        to,
        prev_from,
        prev_to,
        label: format!("{} 至 {}", from, to),
        comparison_label: format!("{} 至 {}", prev_from, prev_to),
        kind: "date",
        batch: None,
        compare: None,
    })
}

fn unit_group_costs(
    lines: &[CostLine],
    units: &[UnitRow],
    batch: Option<Uuid>,
) -> BTreeMap<String, i128> {
    let mut groups = BTreeMap::new();
    for unit in units {
        let Some(amount) = group_for_unit(lines, unit, batch) else {
            continue;
        };
        *groups.entry(unit.group_key.clone()).or_default() += amount;
    }
    groups
}

fn group_for_unit(lines: &[CostLine], _unit: &UnitRow, _batch: Option<Uuid>) -> Option<i128> {
    // Group-level split is only used when an explicit group fee is linked.
    let _ = lines;
    None
}

fn comparison_reasons(summary: &Summary, delivered: &DeliverySummary) -> Vec<String> {
    let mut reasons = Vec::new();
    if delivered.completed == 0 {
        reasons.push("尚无有效完成的交付成果".into());
    }
    if delivered.in_progress > 0 {
        reasons.push(format!(
            "仍有 {} 条在制项，最终单位成本尚未发布",
            delivered.in_progress
        ));
    }
    if summary.unreconciled_count > 0 {
        reasons.push(format!(
            "{} 条费用待核对，暂不比较节省结论",
            summary.unreconciled_count
        ));
    }
    if summary.unpriced_count > 0 {
        reasons.push(format!(
            "{} 条费用缺少价格或用量的有效依据",
            summary.unpriced_count
        ));
    }
    reasons
}

fn summary_categories(summary: &Summary) -> BTreeMap<String, i128> {
    summary.categories.clone()
}

fn dataset_json(
    summary: &Summary,
    delivered: &DeliverySummary,
    from: NaiveDate,
    to: NaiveDate,
) -> Value {
    let unit_cost = if delivered.completed > 0 {
        Some(amount_f64(summary.total_m) / delivered.completed as f64)
    } else {
        None
    };
    json!({
        "from":from,"to":to,
        "total":amount_f64(summary.total_m),
        "delivered":delivered.completed,
        "in_progress":delivered.in_progress,
        "terminated":delivered.terminated,
        "unit_cost":if delivered.in_progress>0 {Value::Null} else {unit_cost.map(|v| round6(v)).map(Value::from).unwrap_or(Value::Null)},
        "provisional_unit_cost":unit_cost.map(|v|round6(v)),
        "cycle_median_seconds":delivered.cycle_median_seconds().map(|v|round6(v)),
        "cycle_median_days":delivered.cycle_median_seconds().map(|seconds|round6(seconds/86400.0)),
        "cycle_p90_days":delivered.cycle_p90_seconds().map(|seconds|round6(seconds/86400.0)),
        "first_pass_rate":delivered.first_pass_rate(),
        "first_pass_passed":delivered.first_pass_true,
        "first_pass_total":delivered.first_pass_total(),
        "first_pass_unknown":delivered.first_pass_unknown,
        "status_counts":summary.status_counts,
        "data_complete":summary.unreconciled_count==0 && summary.unpriced_count==0,
    })
}

fn category_rows(
    summary: &Summary,
    prev: &Summary,
    delivered: &DeliverySummary,
    prev_delivered: &DeliverySummary,
) -> Vec<Value> {
    categories()
        .into_iter()
        .map(|(key, label)| {
            let amount = *summary.categories.get(key).unwrap_or(&0);
            let before = *prev.categories.get(key).unwrap_or(&0);
            let unit = if delivered.completed > 0 {
                Some(amount_f64(amount) / delivered.completed as f64)
            } else {
                None
            };
            let prev_unit = if prev_delivered.completed > 0 {
                Some(amount_f64(before) / prev_delivered.completed as f64)
            } else {
                None
            };
            json!({
                "key":key,"label":label,
                "has_amount":summary.categories.contains_key(key),
                "pending":summary.pending_categories.get(key),
                "estimated_amount":summary.estimated_categories.get(key).map(|m|amount_f64(*m)),
                "amount":amount_f64(amount),
                "previous_amount":amount_f64(before),
                "delta":amount_f64(amount-before),
                "unit_amount":unit.map(|value|round6(value)),
                "previous_unit_amount":prev_unit.map(|value|round6(value)),
                "unit_delta":match (unit,prev_unit) { (Some(c),Some(p))=>Some(round6(c-p)), _=>None },
                "unit_delta_pct":match (unit,prev_unit) { (Some(c),Some(p)) if p.abs()>0.000001=>Some(round6((c-p)/p*100.0)), _=>None },
            })
        })
        .collect()
}

fn decomposition_json(
    summary: &Summary,
    delivered: &DeliverySummary,
    prev: &Summary,
    prev_delivered: &DeliverySummary,
    currency: &str,
) -> Value {
    let mut reasons = comparison_reasons(summary, delivered);
    if prev_delivered.completed == 0 {
        reasons.push("缺少可比的上一期交付量".into());
    }
    if prev_delivered.in_progress > 0 || prev.unreconciled_count > 0 || prev.unpriced_count > 0 {
        reasons.push("上一期数据不完整，不能确认节省结论".into());
    }
    let comparable = reasons.is_empty();
    let base_total = amount_f64(prev.total_m);
    let cur_total = amount_f64(summary.total_m);
    let delta = round6(cur_total - base_total);
    let delta_units = delivered.completed - prev_delivered.completed;
    let _ = delta_units;
    let volume = if prev_delivered.completed > 0 {
        (delivered.completed - prev_delivered.completed) as f64
            * (base_total / prev_delivered.completed as f64)
    } else {
        0.0
    };
    let unit = round6(delta - round6(volume));
    let mut rows = Vec::new();
    let mut drivers = Vec::new();
    for (key, label) in categories() {
        let base = amount_f64(*prev.categories.get(key).unwrap_or(&0));
        let cur = amount_f64(*summary.categories.get(key).unwrap_or(&0));
        let cat_delta = round6(cur - base);
        let cat_volume = if prev_delivered.completed > 0 {
            (delivered.completed - prev_delivered.completed) as f64
                * (base / prev_delivered.completed as f64)
        } else {
            0.0
        };
        let cat_unit = round6(cat_delta - round6(cat_volume));
        let prev_unit = if prev_delivered.completed > 0 {
            base / prev_delivered.completed as f64
        } else {
            0.0
        };
        let cur_unit = if delivered.completed > 0 {
            cur / delivered.completed as f64
        } else {
            0.0
        };
        rows.push(json!({
            "key":key,"label":label,"delta":cat_delta,"volume_effect":round6(cat_volume),
            "unit_effect":cat_unit,"previous_unit":round6(prev_unit),"current_unit":round6(cur_unit),
            "unit_change":round6(cur_unit-prev_unit)
        }));
        if cat_delta.abs() > 0.000001 {
            drivers.push((cat_delta, label, cat_unit, prev_unit, cur_unit));
        }
    }
    drivers.sort_by(|a, b| b.0.abs().partial_cmp(&a.0.abs()).unwrap_or(Ordering::Equal));
    let top = drivers
        .first()
        .map(|(delta, label, _, _, _)| json!({"label":label,"delta":round6(*delta)}));
    let per_item_drivers: Vec<Value> = {
        let mut items: Vec<(f64, &str)> = rows
            .iter()
            .filter_map(|row| {
                let change = row["unit_change"].as_f64().unwrap_or(0.0);
                if change.abs() > 0.000001 {
                    Some((change, row["label"].as_str().unwrap_or("其他")))
                } else {
                    None
                }
            })
            .collect();
        items.sort_by(|a, b| b.0.abs().partial_cmp(&a.0.abs()).unwrap_or(Ordering::Equal));
        items
            .into_iter()
            .map(|(change, label)| json!({"label":label,"unit_change":round6(change)}))
            .collect()
    };
    json!({
        "comparable":comparable,"reasons":reasons,"currency":currency,
        "base_total":base_total,"current_total":cur_total,"total_delta":delta,
        "volume_effect":round6(volume),"unit_effect":unit,
        "base_units":prev_delivered.completed,"current_units":delivered.completed,
        "base_unit_cost":if prev_delivered.completed>0 {Some(round6(base_total/prev_delivered.completed as f64))} else {None},
        "current_unit_cost":if delivered.completed>0 {Some(round6(cur_total/delivered.completed as f64))} else {None},
        "categories":rows,
        "top_driver":top,
        "per_item_drivers":per_item_drivers,
        "weighted_mix":weighted_mix_json(summary, delivered, prev, prev_delivered, currency),
        "formula":"交付量变化 × 上批单位投入 + 本批交付量 × 单位投入变化"
    })
}

fn weighted_mix_json(
    summary: &Summary,
    delivered: &DeliverySummary,
    prev: &Summary,
    prev_delivered: &DeliverySummary,
    currency: &str,
) -> Value {
    let _ = (summary, prev, currency);
    // Group-level weights are attached to explicit delivery unit groups when
    // supplied by imports. Without group-level unit costs we do not invent a
    // weighted result.
    let total = delivered.completed;
    let prev_total = prev_delivered.completed;
    if total == 0 || prev_total == 0 || delivered.groups.len() < 2 {
        return json!({"available":false,"note":"缺少可比的难度/规模分组，未进行加权结构调整"});
    }
    let mut groups = Vec::new();
    for (key, cur_units) in &delivered.groups {
        let cur_units = *cur_units;
        if cur_units == 0 {
            continue;
        }
        let base_units: i64 = *prev_delivered.groups.get(key).unwrap_or(&0);
        groups.push(json!({"group":key,"current_units":cur_units,"base_units":base_units}));
    }
    json!({"available":false,"groups":groups,"note":"当前批次尚未提交各组单位成本，按原始总量核对"})
}

fn gaps_json(
    summary: &Summary,
    delivered: &DeliverySummary,
    submitted_labor_count: i64,
    submitted_labor_minutes: i64,
    currency: &str,
) -> Value {
    let mut gaps = Vec::new();
    let mut gap_codes = Vec::new();
    if summary.unreconciled_count > 0 {
        gap_codes.push("unreconciled");
        gaps.push(json!({
            "code":"unreconciled",
            "message":format!("{} 条费用待核对，未计入已知投入", summary.unreconciled_count),
            "count":summary.unreconciled_count,
            "amount":amount_f64(summary.unreconciled_amount_m)
        }));
    }
    if summary.unpriced_count > 0 {
        gap_codes.push("unpriced");
        gaps.push(json!({
            "code":"unpriced",
            "message":format!("{} 条费用缺少价格或用量，金额尚未计入", summary.unpriced_count),
            "count":summary.unpriced_count
        }));
    }
    if summary.unpriced_labor_minutes > 0 {
        gap_codes.push("unpriced_labor");
        gaps.push(json!({
            "code":"unpriced_labor",
            "message":format!("{} 分钟人工缺少生效时薪", summary.unpriced_labor_minutes),
            "minutes":summary.unpriced_labor_minutes
        }));
    }
    if submitted_labor_count > 0 {
        gap_codes.push("unconfirmed_labor");
        gaps.push(json!({
            "code":"unconfirmed_labor",
            "message":format!("{} 条工时待确认（{} 分钟）", submitted_labor_count, submitted_labor_minutes),
            "count":submitted_labor_count,
            "minutes":submitted_labor_minutes
        }));
    }
    if delivered.completed == 0 {
        gap_codes.push("no_delivery");
        gaps.push(
            json!({"code":"no_delivery","message":"尚无有效完成的交付成果，不能计算单位成本"}),
        );
    }
    if delivered.in_progress > 0 {
        gap_codes.push("in_progress");
        gaps.push(json!({
            "code":"in_progress",
            "message":format!("{} 条在制项单列，最终单位成本尚未发布", delivered.in_progress)
        }));
    }
    let known = summary.known_count;
    let estimated = summary
        .status_counts
        .get("estimated")
        .copied()
        .unwrap_or_default();
    if estimated > 0 {
        gap_codes.push("estimated");
        gaps.push(json!({"code":"estimated","count":estimated,
            "message":format!("{estimated} 条估算费用待核实，未计入已知投入")}));
    }
    if summary.known_labor_count == 0 && submitted_labor_count == 0 {
        gap_codes.push("missing_labor");
        gaps.push(json!({"code":"missing_labor","message":"尚未填报工时，人工投入未知"}));
    }
    let mut text = format!(
        "已核算 {known} 条费用，已知投入 {:.2} {currency}",
        amount_f64(summary.total_m - summary.estimated_m)
    );
    if estimated > 0 {
        text.push_str(&format!(
            "，另有估算 {:.2} {currency}",
            amount_f64(summary.estimated_m)
        ));
    }
    json!({
        "currency":currency,"known_count":known,"unreconciled_count":summary.unreconciled_count,
        "unpriced_count":summary.unpriced_count,"submitted_labor_count":submitted_labor_count,
        "submitted_labor_minutes":submitted_labor_minutes,"unpriced_labor_minutes":summary.unpriced_labor_minutes,
        "pending_amount":amount_f64(summary.unreconciled_amount_m),
        "complete":gap_codes.is_empty(),"gap_codes":gap_codes,"gaps":gaps,"gap_count":gaps.len() as i64,
        "text":text
    })
}

#[derive(FromRow)]
struct TrendBaselineRow {
    metric: String,
    node_key: String,
    baseline: f64,
    threshold_pct: f64,
    min_samples: i32,
}

fn trend_period_stats(
    baseline: &TrendBaselineRow,
    lines: &[CostLine],
    units: &[UnitRow],
    node_rows: &[(String, DateTime<Utc>, Option<DateTime<Utc>>)],
    from: NaiveDate,
    to: NaiveDate,
) -> Value {
    if baseline.metric == "unit_cost" {
        let summary = summarize(lines, from, to, None);
        let delivered = delivery_summary(units, from, to, None);
        let samples = delivered.completed;
        let value = if samples > 0 {
            Some(round6(amount_f64(summary.total_m) / samples as f64))
        } else {
            None
        };
        let complete = summary.unreconciled_count == 0 && summary.unpriced_count == 0;
        let threshold = baseline.baseline * (1.0 + baseline.threshold_pct / 100.0);
        let triggered = complete
            && samples >= baseline.min_samples as i64
            && value.is_some_and(|value| value >= threshold - 0.000001);
        json!({
            "from":from,"to":to,"value":value,"samples":samples,
            "complete":complete,"triggered":triggered,"threshold_value":round6(threshold)
        })
    } else {
        let mut seconds = Vec::new();
        for (node_key, created, completed) in node_rows {
            if !baseline.node_key.is_empty() && node_key != &baseline.node_key {
                continue;
            }
            let Some(completed) = completed else { continue };
            let date = shanghai_date(*completed);
            if date >= from && date <= to {
                seconds.push((*completed - *created).num_seconds().max(0));
            }
        }
        let samples = seconds.len() as i64;
        let value = if samples > 0 {
            Some(round6(percentile(&seconds, 0.5) / 60.0))
        } else {
            None
        };
        let threshold = baseline.baseline * (1.0 + baseline.threshold_pct / 100.0);
        let triggered = samples >= baseline.min_samples as i64
            && value.is_some_and(|value| value >= threshold - 0.000001);
        json!({
            "from":from,"to":to,"value":value,"samples":samples,
            "complete":samples>=baseline.min_samples as i64,"triggered":triggered,
            "threshold_value":round6(threshold)
        })
    }
}

async fn trend_alerts(
    tx: &mut Tx,
    project: Uuid,
    currency: &str,
    lines: &[CostLine],
    units: &[UnitRow],
) -> Result<Vec<Value>> {
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let p1_end = today - Duration::days(1);
    let p1_start = p1_end - Duration::days(27);
    let p2_end = p1_start - Duration::days(1);
    let p2_start = p2_end - Duration::days(27);
    let baselines: Vec<TrendBaselineRow> = sqlx::query_as(
        "SELECT metric,node_key,baseline::float8 AS baseline,threshold_pct::float8 AS threshold_pct,min_samples
         FROM cost_trend_baselines WHERE project_id=$1 AND currency=$2 ORDER BY metric,node_key",
    )
    .bind(project)
    .bind(currency)
    .fetch_all(&mut **tx)
    .await?;
    let node_rows: Vec<(String, DateTime<Utc>, Option<DateTime<Utc>>)> = if baselines
        .iter()
        .any(|item| item.metric == "wait_median")
    {
        sqlx::query_as(
            "SELECT node_key,created_at,completed_at FROM node_runs WHERE project_id=$1 AND completed_at IS NOT NULL",
        )
        .bind(project)
        .fetch_all(&mut **tx)
        .await?
    } else {
        Vec::new()
    };
    Ok(baselines
        .iter()
        .map(|baseline| {
            let p2 = trend_period_stats(baseline, lines, units, &node_rows, p2_start, p2_end);
            let p1 = trend_period_stats(baseline, lines, units, &node_rows, p1_start, p1_end);
            let triggered = p1["triggered"] == true && p2["triggered"] == true;
            let label = if baseline.metric == "unit_cost" {
                "单位交付投入".to_string()
            } else if baseline.node_key.is_empty() {
                "流程节点等待中位数".to_string()
            } else {
                format!("节点 {} 等待中位数", baseline.node_key)
            };
            json!({
                "metric":baseline.metric,"node_key":baseline.node_key,"label":label,
                "baseline":round6(baseline.baseline),"currency":currency,
                "threshold_pct":baseline.threshold_pct,"min_samples":baseline.min_samples,
                "triggered":triggered,"periods":[p2,p1],
                "message":if triggered {
                    format!("连续两个互不重叠的完整 28 天周期均高于基线 {:.0}% 以上，且各有至少 {} 个同类样本", baseline.threshold_pct, baseline.min_samples)
                } else {
                    format!("尚未满足连续两个完整周期、各不少于 {} 个同类样本且高于基线 {:.0}% 的提醒条件", baseline.min_samples, baseline.threshold_pct)
                }
            })
        })
        .collect())
}

#[derive(FromRow)]
struct BudgetRow {
    id: Uuid,
    name: String,
    amount: f64,
    currency: String,
    category: Option<String>,
    include_labor: bool,
    period_start: NaiveDate,
    period_end: NaiveDate,
}

async fn budget_rows(
    tx: &mut Tx,
    project: Uuid,
    currency: &str,
    period: &ResolvedPeriod,
    summary: &Summary,
) -> Result<Vec<Value>> {
    let rows: Vec<BudgetRow> = sqlx::query_as(
        "SELECT id,name,amount::float8 AS amount,currency,category,include_labor,period_start,period_end
         FROM cost_budgets WHERE project_id=$1 ORDER BY period_start DESC,created_at",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows
        .into_iter()
        .map(|budget| {
            let currency_match = budget.currency == currency;
            let covers_period = budget.period_start <= period.from && budget.period_end >= period.to;
            let category_matches = !(budget.category.as_deref() == Some("labor") && !budget.include_labor);
            let mut reasons = Vec::new();
            if !currency_match {
                reasons.push("预算币种与当前分析币种不匹配".to_string());
            }
            if !covers_period {
                reasons.push("预算期间未完整覆盖当前分析期间".to_string());
            }
            if !category_matches {
                reasons.push("该预算不含人工折算".to_string());
            }
            let applicable = reasons.is_empty();
            let used_m = if !applicable {
                None
            } else {
                Some(match budget.category.as_deref() {
                    Some(category) => *summary.categories.get(category).unwrap_or(&0),
                    None if budget.include_labor => summary.total_m,
                    None => summary.total_m - *summary.categories.get("labor").unwrap_or(&0),
                })
            };
            let amount_m = micros(budget.amount).unwrap_or(0);
            let exceeded = used_m.is_some_and(|used| used > amount_m);
            json!({
                "id":budget.id,"name":budget.name,"amount":round6(budget.amount),"currency":budget.currency,
                "category":budget.category,"include_labor":budget.include_labor,
                "period_start":budget.period_start,"period_end":budget.period_end,
                "currency_match":currency_match,"covers_period":covers_period,"applicable":applicable,
                "reason":reasons.join("；"),"used":used_m.map(amount_f64),
                "ratio_pct":used_m.map(|used|round6(amount_f64(used)/round6(budget.amount)*100.0)),
                "remaining":used_m.map(|used|amount_f64(amount_m-used)),
                "exceeded":exceeded,"data_complete":summary.unreconciled_count==0 && summary.unpriced_count==0
            })
        })
        .collect())
}

pub(super) async fn project_overview(
    tx: &mut Tx,
    project: Uuid,
    query: &CostPeriodQuery,
) -> Result<Value> {
    let currency = super::effective_currency(tx, project, query.currency.as_deref()).await?;
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let period = resolve_period(tx, project, query, today).await?;
    let lines = load_lines(tx, project, &currency).await?;
    let units = load_units(tx, project).await?;
    let summary = summarize(
        &lines,
        period.from,
        period.to,
        period.batch.as_ref().map(|b| b.id),
    );
    let prev_summary = summarize(
        &lines,
        period.prev_from,
        period.prev_to,
        period.compare.as_ref().map(|b| b.id),
    );
    let delivered = delivery_summary(
        &units,
        period.from,
        period.to,
        period.batch.as_ref().map(|b| b.id),
    );
    let prev_delivered = delivery_summary(
        &units,
        period.prev_from,
        period.prev_to,
        period.compare.as_ref().map(|b| b.id),
    );
    let (submitted_count, submitted_minutes): (i64, f64) = sqlx::query_as(
        "SELECT count(*),COALESCE(sum(minutes),0)::float8 FROM cost_labor_entries
         WHERE project_id=$1 AND status='submitted'
           AND ($2::date IS NULL OR work_date >= $2)
           AND ($3::date IS NULL OR work_date <= $3)
           AND ($4::uuid IS NULL OR batch_id=$4)",
    )
    .bind(project)
    .bind(if period.batch.is_some() {
        None
    } else {
        Some(period.from)
    })
    .bind(if period.batch.is_some() {
        None
    } else {
        Some(period.to)
    })
    .bind(period.batch.as_ref().map(|b| b.id))
    .fetch_one(&mut **tx)
    .await?;
    let quality = gaps_json(
        &summary,
        &delivered,
        submitted_count,
        submitted_minutes.round() as i64,
        &currency,
    );
    let categories = category_rows(&summary, &prev_summary, &delivered, &prev_delivered);
    let mut decomposition = decomposition_json(
        &summary,
        &delivered,
        &prev_summary,
        &prev_delivered,
        &currency,
    );
    let suggestions = suggestions_internal(
        tx,
        project,
        &currency,
        period.batch.as_ref().map(|b| b.id),
        period.compare.as_ref().map(|b| b.id),
        false,
        period.from,
        period.to,
        period.prev_from,
        period.prev_to,
        &lines,
        &units,
    )
    .await?;
    let suggestion_count = suggestions.len();
    let improvement_summary = improvement_summary(tx, project).await?;
    let budgets = budget_rows(tx, project, &currency, &period, &summary).await?;
    let trend_alerts = trend_alerts(tx, project, &currency, &lines, &units).await?;
    let trend_alert_count = trend_alerts
        .iter()
        .filter(|item| item["triggered"] == true)
        .count();
    let settings = project_settings_json(tx, project).await?;
    let pending_previous: bool = if let Some(b) = &period.compare {
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM cost_labor_entries WHERE project_id=$1 AND batch_id=$2 AND status='submitted')").bind(project).bind(b.id).fetch_one(&mut **tx).await?
    } else {
        false
    };
    let mut blocks = comparison_reasons(&summary, &delivered);
    match &period.batch {
        None => blocks.push("请按交付批次查看全程单位成本".into()),
        Some(b) if b.status != "closed" => blocks.push("当前批次尚未结束".into()),
        _ => {}
    }
    if summary.known_labor_count == 0 {
        blocks.push("尚无已确认工时".into());
    }
    if submitted_count > 0 {
        blocks.push("仍有工时待确认".into());
    }
    if summary.status_counts.contains_key("estimated") {
        blocks.push("仍有估算费用".into());
    }
    let unit_cost = blocks
        .is_empty()
        .then(|| round6(amount_f64(summary.total_m) / delivered.completed as f64));
    let comparable_previous = period
        .compare
        .as_ref()
        .zip(period.batch.as_ref())
        .is_some_and(|(p, c)| p.status == "closed" && p.group_key == c.group_key)
        && !pending_previous
        && prev_summary.known_labor_count > 0
        && !prev_summary.status_counts.contains_key("estimated")
        && comparison_reasons(&prev_summary, &prev_delivered).is_empty();
    let prev_unit_cost = comparable_previous
        .then(|| round6(amount_f64(prev_summary.total_m) / prev_delivered.completed as f64));
    if !blocks.is_empty() || !comparable_previous {
        decomposition["comparable"] = json!(false);
        let mut reasons = blocks.clone();
        if !comparable_previous {
            reasons.push("缺少同组、已结束且投入完整的对照批次".into());
        }
        decomposition["reasons"] = json!(reasons);
    }
    let known = summary.total_m - summary.estimated_m;
    let coverage = json!({
        "known_amount":amount_f64(known),"estimated_amount":amount_f64(summary.estimated_m),
        "labor":if submitted_count>0 {"pending"}else if summary.known_labor_count==0 {"not_reported"}else if summary.unpriced_labor_minutes>0 {"unpriced"}else{"confirmed"},
        "unlinked_model_calls":summary.unlinked_model_calls,
        "model_calls":summary.model_call_count,
        "has_units":units.iter().any(|u|query.batch_id.is_none_or(|id|id==u.batch_id)),
        "total_amount":unit_cost.map(|_|amount_f64(known))
    });
    let unit_delta = match (unit_cost, prev_unit_cost) {
        (Some(current), Some(previous)) => Some(round6(current - previous)),
        _ => None,
    };
    let unit_delta_pct = match (unit_cost, prev_unit_cost) {
        (Some(current), Some(previous)) if previous.abs() > 0.000001 => {
            Some(round6((current - previous) / previous * 100.0))
        }
        _ => None,
    };
    let period_json = json!({
        "kind":period.kind,"from":period.from,"to":period.to,"previous_from":period.prev_from,"previous_to":period.prev_to,
        "label":period.label,"comparison_label":period.comparison_label,
        "batch_id":period.batch.as_ref().map(|b|b.id),"batch_name":period.batch.as_ref().map(|b|b.name.clone()),
        "compare_batch_id":period.compare.as_ref().map(|b|b.id),
        "compare_batch_name":period.compare.as_ref().map(|b|b.name.clone()),
        "data_cutoff":Utc::now(),
    });
    let metrics = json!({
        "total":amount_f64(summary.total_m),
        "previous_total":amount_f64(prev_summary.total_m),
        "delta":amount_f64(summary.total_m-prev_summary.total_m),
        "delta_pct":if prev_summary.total_m!=0 {Some(round6((amount_f64(summary.total_m-prev_summary.total_m))/amount_f64(prev_summary.total_m)*100.0))} else {None},
        "delivered":delivered.completed,
        "previous_delivered":prev_delivered.completed,
        "in_progress":delivered.in_progress,
        "unit_cost":unit_cost,
        "previous_unit_cost":prev_unit_cost,
        "provisional_unit_cost":if delivered.completed>0 {Some(round6(amount_f64(summary.total_m)/delivered.completed as f64))} else {None},
        "unit_delta":unit_delta,
        "unit_delta_pct":unit_delta_pct,
        "final":unit_cost.is_some(),
        "cycle_median_days":delivered.cycle_median_seconds().map(|s|round6(s/86400.0)),
        "previous_cycle_median_days":prev_delivered.cycle_median_seconds().map(|s|round6(s/86400.0)),
        "cycle_p90_days":delivered.cycle_p90_seconds().map(|s|round6(s/86400.0)),
        "first_pass_rate":delivered.first_pass_rate(),
        "previous_first_pass_rate":prev_delivered.first_pass_rate(),
        "first_pass_passed":delivered.first_pass_true,
        "first_pass_total":delivered.first_pass_total(),
        "first_pass_unknown":delivered.first_pass_unknown,
        "terminated":delivered.terminated,
        "model_input_tokens":summary.model_input_tokens,
        "model_cached_input_tokens":summary.model_cached_tokens,
        "model_output_tokens":summary.model_output_tokens,
        "model_cache_hit_rate":if summary.model_input_tokens>0 {Some(round6(summary.model_cached_tokens as f64/summary.model_input_tokens as f64))} else {None},
        "model_call_count":summary.model_call_count,
        "rework_minutes":summary.rework_minutes,
        "labor_minutes":summary.labor_minutes,
    });
    Ok(json!({
        "generated_at":Utc::now(),"currency":currency,"settings":settings,
        "period":period_json,"metrics":metrics,"coverage":coverage,"publication":{"unit_cost_allowed":unit_cost.is_some(),"reasons":blocks},"categories":categories,
        "decomposition":decomposition,"data_quality":quality,
        "suggestions":suggestions.iter().take(3).collect::<Vec<_>>(),
        "suggestion_count":suggestion_count,"improvement_summary":improvement_summary,
        "current_dataset":dataset_json(&summary,&delivered,period.from,period.to),
        "previous_dataset":dataset_json(&prev_summary,&prev_delivered,period.prev_from,period.prev_to),
        "budgets":budgets,
        "budget_summary":{
            "total":budgets.len(),
            "applicable":budgets.iter().filter(|budget|budget["applicable"]==true).count(),
            "exceeded":budgets.iter().filter(|budget|budget["exceeded"]==true).count(),
        },
        "trend_alerts":trend_alerts,"trend_alert_count":trend_alert_count,
    }))
}

async fn load_units(tx: &mut Tx, project: Uuid) -> Result<Vec<UnitRow>> {
    Ok(sqlx::query_as(
        "SELECT id,batch_id,record_id,instance_id,confirmed_version,record_revision,completion_scope,
           group_key,state,started_at,completed_at,first_pass,first_conclusion_at,source,created_at
         FROM cost_delivery_units WHERE project_id=$1 ORDER BY completed_at NULLS LAST,created_at",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?)
}

async fn load_batches(tx: &mut Tx, project: Uuid) -> Result<Vec<BatchRow>> {
    Ok(sqlx::query_as(
        "SELECT id,name,description,stage_item_id,group_key,started_at,completed_at,status,created_at
         FROM cost_batches WHERE project_id=$1 ORDER BY started_at DESC,created_at DESC",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?)
}

async fn project_settings_json(tx: &mut Tx, project: Uuid) -> Result<Value> {
    let row: Option<(String, Option<String>, Option<String>, String, String, String, i32)> = sqlx::query_as(
        "SELECT delivery_unit,completion_flow_key,completion_range_key,completion_scope,currency,work_calendar,revision
         FROM cost_project_settings WHERE project_id=$1",
    )
    .bind(project)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match row {
        Some((unit, flow, range, scope, currency, calendar, revision)) => json!({
            "configured":true,"delivery_unit":unit,"completion_flow_key":flow,
            "completion_range_key":range,"completion_scope":scope,"currency":currency,
            "work_calendar":calendar,"revision":revision
        }),
        None => json!({
            "configured":false,"delivery_unit":"需求","completion_flow_key":Value::Null,
            "completion_range_key":Value::Null,"completion_scope":"effective_instance",
            "currency":"CNY","work_calendar":"Asia/Shanghai","revision":0
        }),
    })
}

async fn improvement_summary(tx: &mut Tx, project: Uuid) -> Result<Value> {
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "SELECT status,count(*) FROM cost_improvements WHERE project_id=$1 GROUP BY status",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    let mut counts = BTreeMap::new();
    for (status, count) in rows {
        counts.insert(status, count);
    }
    let verified: f64 = sqlx::query_scalar(
        "WITH claims AS (
           SELECT DISTINCT ON (COALESCE(NULLIF(r.savings_key,''),r.id::text))
             COALESCE(r.verified_amount,0) AS amount
           FROM cost_reviews r
           JOIN cost_improvements i ON i.tenant_id=r.tenant_id AND i.id=r.improvement_id
           WHERE i.project_id=$1 AND r.conclusion='verified' AND i.conclusion='verified'
           ORDER BY COALESCE(NULLIF(r.savings_key,''),r.id::text),r.reviewed_at DESC,r.id DESC
         )
         SELECT COALESCE(sum(amount),0)::float8 FROM claims",
    )
    .bind(project)
    .fetch_one(&mut **tx)
    .await?;
    Ok(json!({
        "pending":0,"trial":*counts.get("trial").unwrap_or(&0),
        "review":*counts.get("review").unwrap_or(&0),"ended":*counts.get("ended").unwrap_or(&0),
        "verified_total":round6(verified)
    }))
}

pub(super) async fn tenant_unallocated(
    tx: &mut Tx,
    currency: &str,
    query: &CostPeriodQuery,
) -> Result<Value> {
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let tod = query.to.unwrap_or_else(|| today - Duration::days(1));
    let from = query.from.unwrap_or_else(|| tod - Duration::days(27));
    let (amount, count): (f64, i64) = sqlx::query_as(
        "SELECT COALESCE(sum(e.amount),0)::float8,count(*) FROM cost_entries e
         WHERE e.project_id IS NULL AND e.currency=$1 AND e.superseded_by_id IS NULL
           AND e.occurred_at >= ($2::date::timestamp AT TIME ZONE 'Asia/Shanghai')
           AND e.occurred_at < (($3::date + 1)::timestamp AT TIME ZONE 'Asia/Shanghai')
           AND NOT EXISTS (SELECT 1 FROM cost_allocations a WHERE a.tenant_id=e.tenant_id AND a.entry_id=e.id)",
    )
    .bind(currency)
    .bind(from)
    .bind(tod)
    .fetch_one(&mut **tx)
    .await?;
    Ok(json!({"amount":round6(amount),"count":count,"from":from,"to":tod}))
}

// ---------------------------------------------------------------------------
// Breakdown and entry listing
// ---------------------------------------------------------------------------

fn line_visible(line: &CostLine, category: Option<&str>, status: Option<&str>) -> bool {
    if category.is_some_and(|value| value != "all" && value != line.category) {
        return false;
    }
    if let Some(status) = status.filter(|value| *value != "all")
        && line.status != status
    {
        return false;
    }
    true
}

fn line_json(line: &CostLine) -> Value {
    let quantity = line.quantity;
    let unit_price = line.unit_price;
    json!({
        "id":line.line_id.unwrap_or(line.id),"entry_id":line.id,
        "category":line.category,"category_label":category_label(&line.category),
        "status":line.status,"description":line.description,
        "source_system":line.source_system,"source_line_id":line.source_line_id,
        "date":line_date(line),"occurred_at":line.occurred_at,
        "quantity":quantity,"unit":line.unit,"unit_price":unit_price,
        "amount":line.amount_m.map(amount_f64),"currency":line.currency,
        "batch_id":line.batch_id,"record_id":line.record_id,"instance_id":line.instance_id,
        "task_id":line.task_id,"node_key":line.node_key,"round":line.round,
        "detail":line.detail,"allocated_share":line.allocated_share,
    })
}

pub(super) async fn breakdown(
    tx: &mut Tx,
    project: Uuid,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    currency: Option<&str>,
    group_by: &str,
    category: Option<&str>,
    status: Option<&str>,
) -> Result<Value> {
    let currency = super::effective_currency(tx, project, currency).await?;
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let query = CostPeriodQuery {
        from,
        to,
        batch_id,
        compare_batch_id: None,
        currency: Some(currency.clone()),
    };
    let period = resolve_period(tx, project, &query, today).await?;
    let lines = load_lines(tx, project, &currency).await?;
    let filtered: Vec<&CostLine> = lines
        .iter()
        .filter(|line| {
            line_in(
                line,
                period.from,
                period.to,
                period.batch.as_ref().map(|b| b.id),
            )
        })
        .filter(|line| line_visible(line, category, status))
        .collect();
    let batch_names: HashMap<Uuid, String> = load_batches(tx, project)
        .await?
        .into_iter()
        .map(|batch| (batch.id, batch.name))
        .collect();
    let mut groups: BTreeMap<String, Vec<&CostLine>> = BTreeMap::new();
    for line in &filtered {
        let key = match group_by {
            "category" => line.category.clone(),
            "batch" => line
                .batch_id
                .map(|id| {
                    batch_names
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| id.to_string())
                })
                .unwrap_or_else(|| "未分配到批次".into()),
            "record" => line
                .record_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "未关联记录".into()),
            "node" => line.node_key.clone().unwrap_or_else(|| "未关联节点".into()),
            "task" => line
                .task_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "未关联任务".into()),
            "call" => line.detail["call_id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| line.source_line_id.clone())
                .unwrap_or_else(|| line.id.to_string()),
            "billing_line" => line
                .source_line_id
                .clone()
                .unwrap_or_else(|| line.id.to_string()),
            "status" => line.status.clone(),
            "period" => line_date(line).format("%Y-%m").to_string(),
            _ => line.category.clone(),
        };
        groups.entry(key).or_default().push(line);
    }
    let mut rows: Vec<Value> = groups
        .into_iter()
        .map(|(key, lines)| {
            let total: i128 = lines
                .iter()
                .filter(|line| line.status != "unreconciled")
                .filter_map(|line| line.amount_m)
                .sum();
            let missing: i64 = lines.iter().filter(|line| line.amount_m.is_none() || line.status == "unreconciled").count() as i64;
            let quantity: f64 = lines.iter().filter_map(|line| line.quantity).sum();
            json!({
                "key":key,
                "label":match group_by {
                    "category" => category_label(&key),
                    "status" => match key.as_str() {"verified"=>"账单已核对","usage"=>"按用量计价","estimated"=>"估算","unreconciled"=>"待核对","free"=>"已确认免费","labor_imputed"=>"人工折算","missing_price"=>"缺价",_=>&key},
                    _ => key.as_str(),
                },
                "amount":amount_f64(total),"count":lines.len() as i64,"missing_count":missing,
                "quantity":round6(quantity),
                "status_counts":{
                    "verified":lines.iter().filter(|l|l.status=="verified").count(),
                    "usage":lines.iter().filter(|l|l.status=="usage").count(),
                    "estimated":lines.iter().filter(|l|l.status=="estimated").count(),
                    "unreconciled":lines.iter().filter(|l|l.status=="unreconciled").count(),
                    "free":lines.iter().filter(|l|l.status=="free").count(),
                    "labor_imputed":lines.iter().filter(|l|l.status=="labor_imputed").count(),
                },
                "details":lines.iter().map(|line|line_json(line)).collect::<Vec<_>>()
            })
        })
        .collect();
    rows.sort_by(|a, b| {
        b["amount"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&a["amount"].as_f64().unwrap_or(0.0))
            .unwrap_or(Ordering::Equal)
    });
    Ok(json!({
        "currency":currency,"period":{"from":period.from,"to":period.to,"kind":period.kind,"batch_id":period.batch.as_ref().map(|b|b.id)},
        "group_by":group_by,"rows":rows,
        "total":amount_f64(filtered.iter().filter(|line|line.status!="unreconciled").filter_map(|line|line.amount_m).sum()),
        "line_count":filtered.len() as i64
    }))
}

fn entry_sort_desc(a: &Value, b: &Value) -> Ordering {
    b["occurred_at"]
        .as_str()
        .unwrap_or("")
        .cmp(a["occurred_at"].as_str().unwrap_or(""))
}

pub(super) async fn entries(
    tx: &mut Tx,
    project: Uuid,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    currency: Option<&str>,
    category: Option<&str>,
    status: Option<&str>,
    record_id: Option<Uuid>,
    limit: i64,
) -> Result<Value> {
    let currency = super::effective_currency(tx, project, currency).await?;
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let query = CostPeriodQuery {
        from,
        to,
        batch_id,
        compare_batch_id: None,
        currency: Some(currency.clone()),
    };
    let period = resolve_period(tx, project, &query, today).await?;
    let lines = load_lines(tx, project, &currency).await?;
    let mut rows: Vec<Value> = lines
        .iter()
        .filter(|line| {
            line_in(
                line,
                period.from,
                period.to,
                period.batch.as_ref().map(|b| b.id),
            )
        })
        .filter(|line| line_visible(line, category, status))
        .filter(|line| record_id.is_none_or(|id| line.record_id == Some(id)))
        .map(line_json)
        .collect();
    rows.sort_by(entry_sort_desc);
    let total_rows = rows.len();
    rows.truncate(limit as usize);
    Ok(json!({"currency":currency,"total":total_rows,"entries":rows}))
}

// ---------------------------------------------------------------------------
// Batch list
// ---------------------------------------------------------------------------

pub(super) async fn batch_list(
    tx: &mut Tx,
    project: Uuid,
    currency: Option<&str>,
) -> Result<Value> {
    let currency = super::effective_currency(tx, project, currency).await?;
    let batches = load_batches(tx, project).await?;
    let lines = load_lines(tx, project, &currency).await?;
    let units = load_units(tx, project).await?;
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let carries: Vec<(Uuid, Uuid, Uuid, DateTime<Utc>, f64)> = sqlx::query_as(
        "SELECT record_id,from_batch_id,to_batch_id,transferred_at,cumulative_amount::float8
         FROM cost_carryovers WHERE project_id=$1 AND currency=$2 ORDER BY transferred_at,id",
    )
    .bind(project)
    .bind(&currency)
    .fetch_all(&mut **tx)
    .await?;
    let mut items = Vec::new();
    for batch in &batches {
        let to = batch.completed_at.map(shanghai_date).unwrap_or(today);
        let from = shanghai_date(batch.started_at);
        let summary = summarize(&lines, from, to, Some(batch.id));
        let delivered = delivery_summary(&units, from, to, Some(batch.id));
        // Recompute each carry-over's cumulative value from the latest
        // attributed lines. A backfilled or corrected cost in the source
        // batch therefore flows into later delivery cost without creating a
        // duplicate ledger row.
        let mut incoming_m = 0_i128;
        let mut outgoing_m = 0_i128;
        for (record_id, from_batch, to_batch, transferred_at, stored) in &carries {
            if *from_batch != batch.id && *to_batch != batch.id {
                continue;
            }
            let record_lines: Vec<&CostLine> = lines
                .iter()
                .filter(|line| line.record_id == Some(*record_id))
                .filter(|line| match line.occurred_at {
                    Some(at) => at <= *transferred_at,
                    None => line
                        .work_date
                        .is_some_and(|date| date <= shanghai_date(*transferred_at)),
                })
                .collect();
            let effective_m = if record_lines.is_empty() {
                micros(*stored).unwrap_or(0)
            } else {
                record_lines
                    .iter()
                    .filter(|line| line.status != "unreconciled")
                    .filter_map(|line| line.amount_m)
                    .sum()
            };
            if *to_batch == batch.id {
                incoming_m += effective_m;
            }
            if *from_batch == batch.id {
                outgoing_m += effective_m;
            }
        }
        let incoming = amount_f64(incoming_m);
        let outgoing = amount_f64(outgoing_m);
        let adjusted_m = summary.total_m + incoming_m - outgoing_m;
        let provisional = if delivered.completed > 0 {
            Some(round6(amount_f64(adjusted_m) / delivered.completed as f64))
        } else {
            None
        };
        let final_unit = if batch.status == "closed"
            && delivered.in_progress == 0
            && summary.unreconciled_count == 0
        {
            provisional
        } else {
            None
        };
        items.push(json!({
            "id":batch.id,"name":batch.name,"description":batch.description,"stage_item_id":batch.stage_item_id,
            "group_key":batch.group_key,"status":batch.status,"started_at":batch.started_at,"completed_at":batch.completed_at,
            "from":from,"to":to,"attributed_amount":amount_f64(summary.total_m),
            "incoming_carryover":round6(incoming),"outgoing_carryover":round6(outgoing),
            "delivery_cost":amount_f64(adjusted_m),"currency":currency,
            "delivered":delivered.completed,"in_progress":delivered.in_progress,"terminated":delivered.terminated,
            "unit_cost":final_unit,"provisional_unit_cost":provisional,
            "first_pass_rate":delivered.first_pass_rate(),"first_pass_passed":delivered.first_pass_true,
            "first_pass_total":delivered.first_pass_total(),
            "cycle_median_days":delivered.cycle_median_seconds().map(|s|round6(s/86400.0)),
            "data_complete":summary.unreconciled_count==0 && summary.unpriced_count==0,
            "unreconciled_count":summary.unreconciled_count,"unpriced_count":summary.unpriced_count,
        }));
    }
    Ok(json!({"currency":currency,"batches":items}))
}

// ---------------------------------------------------------------------------
// Time entry listing
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct TimeRow {
    id: Uuid,
    project_id: Uuid,
    membership_id: Uuid,
    worker_name: String,
    work_date: NaiveDate,
    minutes: i32,
    kind: String,
    rework_reason: String,
    role_key: String,
    role_name: String,
    status: String,
    source_system: String,
    external_id: Option<String>,
    notes: String,
    supersedes_id: Option<Uuid>,
    correction_reason: String,
    submitted_at: DateTime<Utc>,
    confirmed_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    task_id: Option<Uuid>,
    record_id: Option<Uuid>,
    batch_id: Option<Uuid>,
    node_key: Option<String>,
    round: Option<i32>,
    confirmed_by_name: Option<String>,
    batch_name: Option<String>,
    hourly_rate: Option<f64>,
    rate_currency: Option<String>,
}

fn time_json(row: &TimeRow, currency: &str, can_see_cost: bool) -> Value {
    let amount = if row.status == "confirmed" {
        row.hourly_rate
            .map(|rate| round6(row.minutes as f64 / 60.0 * rate))
    } else {
        None
    };
    json!({
        "id":row.id,"project_id":row.project_id,"membership_id":row.membership_id,"worker_name":row.worker_name,
        "work_date":row.work_date,"minutes":row.minutes,"kind":row.kind,"rework_reason":row.rework_reason,
        "role_key":row.role_key,"role_name":row.role_name,"status":row.status,"source_system":row.source_system,
        "external_id":row.external_id,"notes":row.notes,"supersedes_id":row.supersedes_id,
        "correction_reason":row.correction_reason,"submitted_at":row.submitted_at,"confirmed_at":row.confirmed_at,
        "created_at":row.created_at,"task_id":row.task_id,"record_id":row.record_id,"batch_id":row.batch_id,
        "node_key":row.node_key,"round":row.round,"confirmed_by_name":row.confirmed_by_name,"batch_name":row.batch_name,
        "hourly_rate":if can_see_cost {row.hourly_rate} else {None},
        "currency":row.rate_currency.clone().or_else(||Some(currency.to_owned())),
        "amount":if can_see_cost {amount} else {None},
        "priced":row.hourly_rate.is_some()
    })
}

pub(super) async fn time_entries(
    tx: &mut Tx,
    project: Uuid,
    member: Uuid,
    see_all: bool,
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
    batch_id: Option<Uuid>,
    status: Option<&str>,
    task_id: Option<Uuid>,
    limit: i64,
) -> Result<Value> {
    let currency = super::effective_currency(tx, project, None).await?;
    // The display currency is the project setting; rate selection still uses
    // the rate currency in the correlated subquery.
    let rows: Vec<TimeRow> = sqlx::query_as(
        "SELECT l.id,l.project_id,l.membership_id,COALESCE(NULLIF(l.worker_name,''),m.name) AS worker_name,
           l.work_date,l.minutes,l.kind,l.rework_reason,l.role_key,l.role_name,l.status,l.source_system,
           l.external_id,l.notes,l.supersedes_id,l.correction_reason,l.submitted_at,l.confirmed_at,l.created_at,
           l.task_id,l.record_id,l.batch_id,l.node_key,l.round,
           cm.name AS confirmed_by_name,b.name AS batch_name,
           r.price::float8 AS hourly_rate,r.currency AS rate_currency
         FROM cost_labor_entries l
         JOIN memberships m ON m.id=l.membership_id
         LEFT JOIN memberships cm ON cm.id=l.confirmed_by
         LEFT JOIN cost_batches b ON b.id=l.batch_id
         LEFT JOIN LATERAL (SELECT cr.price,cr.currency FROM cost_rates cr WHERE cr.kind='labor' AND (cr.rate_key=l.membership_id::text OR cr.rate_key=l.role_key)
            AND cr.currency=$2 AND cr.effective_from <= (l.work_date::timestamp AT TIME ZONE 'Asia/Shanghai')
            AND (cr.effective_to IS NULL OR cr.effective_to > (l.work_date::timestamp AT TIME ZONE 'Asia/Shanghai'))
            ORDER BY (cr.rate_key=l.membership_id::text) DESC,cr.effective_from DESC,cr.version DESC LIMIT 1) r ON true
         WHERE l.project_id=$1 AND ($3 OR l.membership_id=$4)
           AND ($5::date IS NULL OR l.work_date >= $5)
           AND ($6::date IS NULL OR l.work_date <= $6)
           AND ($7::uuid IS NULL OR l.batch_id=$7)
           AND ($8::text IS NULL OR l.status=$8)
           AND ($9::uuid IS NULL OR l.task_id=$9)
         ORDER BY l.work_date DESC,l.created_at DESC LIMIT $10",
    )
    .bind(project)
    .bind(&currency)
    .bind(see_all)
    .bind(member)
    .bind(from)
    .bind(to)
    .bind(batch_id)
    .bind(status.filter(|value| *value != "all"))
    .bind(task_id)
    .bind(limit)
    .fetch_all(&mut **tx)
    .await?;
    let entries: Vec<Value> = rows
        .iter()
        .map(|row| time_json(row, &currency, see_all))
        .collect();
    Ok(json!({
        "currency":currency,"visibility":if see_all {"project"} else {"mine"},
        "entries":entries,"total":entries.len()
    }))
}

pub(super) async fn improvement_summary_for_overview(tx: &mut Tx, project: Uuid) -> Result<Value> {
    improvement_summary(tx, project).await
}

// ---------------------------------------------------------------------------
// Improvements and reviews
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct ImprovementRow {
    id: Uuid,
    project_id: Uuid,
    signal_key: String,
    category: String,
    title: String,
    summary: String,
    evidence: Value,
    assumptions: Value,
    expected_benefit_min: Option<f64>,
    expected_benefit_max: Option<f64>,
    benefit_unit: String,
    benefit_currency: String,
    effort: String,
    risk: String,
    scope: String,
    owner_membership_id: Option<Uuid>,
    owner_name: Option<String>,
    review_date: Option<NaiveDate>,
    baseline_snapshot: Value,
    stop_condition: String,
    status: String,
    conclusion: String,
    outcome: String,
    target_record_id: Option<Uuid>,
    target_record_title: Option<String>,
    idempotency_key: String,
    created_by: Uuid,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    accepted_at: Option<DateTime<Utc>>,
}

fn improvement_json(row: &ImprovementRow) -> Value {
    json!({
        "id":row.id,"project_id":row.project_id,"signal_key":row.signal_key,"category":row.category,
        "title":row.title,"summary":row.summary,"evidence":row.evidence,"assumptions":row.assumptions,
        "expected_benefit_min":row.expected_benefit_min,"expected_benefit_max":row.expected_benefit_max,
        "benefit_unit":row.benefit_unit,"benefit_currency":row.benefit_currency,"effort":row.effort,
        "risk":row.risk,"scope":row.scope,"owner_membership_id":row.owner_membership_id,
        "owner_name":row.owner_name,"review_date":row.review_date,"baseline_snapshot":row.baseline_snapshot,
        "stop_condition":row.stop_condition,"status":row.status,"conclusion":row.conclusion,
        "outcome":row.outcome,"target_record_id":row.target_record_id,
        "target_record_title":row.target_record_title,"created_at":row.created_at,"updated_at":row.updated_at,
        "accepted_at":row.accepted_at,
    })
}

async fn load_improvement(
    tx: &mut Tx,
    project: Uuid,
    improvement_id: Uuid,
) -> Result<ImprovementRow> {
    sqlx::query_as(
        "SELECT i.id,i.project_id,i.signal_key,i.category,i.title,i.summary,i.evidence,i.assumptions,
           i.expected_benefit_min::float8 AS expected_benefit_min,
           i.expected_benefit_max::float8 AS expected_benefit_max,i.benefit_unit,i.benefit_currency,
           i.effort,i.risk,i.scope,i.owner_membership_id,om.name AS owner_name,i.review_date,
           i.baseline_snapshot,i.stop_condition,i.status,i.conclusion,i.outcome,i.target_record_id,
           r.title AS target_record_title,i.idempotency_key,i.created_by,i.created_at,i.updated_at,
           i.accepted_at
         FROM cost_improvements i
         LEFT JOIN memberships om ON om.id=i.owner_membership_id
         LEFT JOIN records r ON r.project_id=i.project_id AND r.id=i.target_record_id
         WHERE i.project_id=$1 AND i.id=$2",
    )
    .bind(project)
    .bind(improvement_id)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "改进项不存在"))
}

pub(super) async fn improvements(
    tx: &mut Tx,
    project: Uuid,
    improvement_id: Option<Uuid>,
    detail: bool,
) -> Result<Value> {
    if let Some(id) = improvement_id {
        let row = load_improvement(tx, project, id).await?;
        let reviews: Vec<Value> = sqlx::query_as::<_, (Uuid, DateTime<Utc>, Option<NaiveDate>, Option<NaiveDate>, String, String, String, String, Option<f64>, Value, Value, Value, String)>(
            "SELECT id,reviewed_at,period_start,period_end,conclusion,outcome,note,reviewed_by::text,
                    verified_amount::float8,baseline_snapshot,current_snapshot,scope_changes,savings_key
             FROM cost_reviews WHERE improvement_id=$1 ORDER BY reviewed_at DESC,id DESC",
        )
        .bind(id)
        .fetch_all(&mut **tx)
        .await?
        .into_iter()
        .map(|row| json!({
            "id":row.0,"reviewed_at":row.1,"period_start":row.2,"period_end":row.3,
            "conclusion":row.4,"outcome":row.5,"note":row.6,"reviewed_by":row.7,
            "verified_amount":row.8,"baseline_snapshot":row.9,"current_snapshot":row.10,
            "scope_changes":row.11,"savings_key":row.12
        }))
        .collect();
        return Ok(json!({"improvement":improvement_json(&row),"reviews":reviews}));
    }
    let rows: Vec<ImprovementRow> = sqlx::query_as(
        "SELECT i.id,i.project_id,i.signal_key,i.category,i.title,i.summary,i.evidence,i.assumptions,
           i.expected_benefit_min::float8 AS expected_benefit_min,
           i.expected_benefit_max::float8 AS expected_benefit_max,i.benefit_unit,i.benefit_currency,
           i.effort,i.risk,i.scope,i.owner_membership_id,om.name AS owner_name,i.review_date,
           i.baseline_snapshot,i.stop_condition,i.status,i.conclusion,i.outcome,i.target_record_id,
           r.title AS target_record_title,i.idempotency_key,i.created_by,i.created_at,i.updated_at,
           i.accepted_at
         FROM cost_improvements i
         LEFT JOIN memberships om ON om.id=i.owner_membership_id
         LEFT JOIN records r ON r.project_id=i.project_id AND r.id=i.target_record_id
         WHERE i.project_id=$1 ORDER BY i.updated_at DESC,i.id",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    let mut counts = serde_json::Map::new();
    for (key, _label) in [
        ("pending", "待确认"),
        ("trial", "试行中"),
        ("review", "待复盘"),
        ("ended", "已结束"),
    ] {
        counts.insert(key.to_string(), json!(0));
    }
    let mut list = Vec::new();
    for row in &rows {
        let next = counts.get(&row.status).and_then(Value::as_i64).unwrap_or(0) + 1;
        counts.insert(row.status.clone(), json!(next));
        let mut value = improvement_json(row);
        let review_count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM cost_reviews WHERE improvement_id=$1")
                .bind(row.id)
                .fetch_one(&mut **tx)
                .await?;
        value["review_count"] = json!(review_count);
        list.push(value);
    }
    if detail {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "改进项不存在",
        ));
    }
    Ok(json!({"improvements":list,"counts":counts}))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn adopt_improvement(
    tx: &mut Tx,
    project: Uuid,
    member: Uuid,
    idempotency: &str,
    body: &Value,
) -> Result<Value> {
    if let Some(existing) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM cost_improvements WHERE project_id=$1 AND idempotency_key=$2",
    )
    .bind(project)
    .bind(idempotency)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok(
            json!({"improvement":improvement_json(&load_improvement(tx, project, existing).await?),"duplicate":true}),
        );
    }
    let signal_key = required_string(body, "signal_key", "缺少建议依据标识")?;
    if let Some(existing) = sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM cost_improvements WHERE project_id=$1 AND signal_key=$2 AND status<>'ended' FOR UPDATE",
    )
    .bind(project)
    .bind(&signal_key)
    .fetch_optional(&mut **tx)
    .await?
    {
        // Same issue in trial/review: update the evidence, never create a
        // second improvement carrying the same assumed savings.
        if let Some(evidence) = body.get("evidence") {
            sqlx::query("UPDATE cost_improvements SET evidence=$2,updated_at=now() WHERE id=$1")
                .bind(existing)
                .bind(evidence)
                .execute(&mut **tx)
                .await?;
        }
        return Ok(json!({"improvement":improvement_json(&load_improvement(tx, project, existing).await?),"duplicate":true}));
    }
    let category = required_string(body, "category", "请选择建议类别")?;
    if !matches!(
        category.as_str(),
        "rework" | "review_wait" | "agent_input" | "resource" | "storage" | "external" | "other"
    ) {
        return Err(bad("建议类别不正确"));
    }
    let title = required_string(body, "title", "请填写改进项标题")?;
    if title.chars().count() > 200 {
        return Err(bad("标题最多 200 个字符"));
    }
    let summary = string_field(body, "summary").unwrap_or_default();
    let owner = uuid_field(body, "owner_membership_id")?;
    if let Some(owner) = owner {
        let active: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM memberships WHERE id=$1 AND active)")
                .bind(owner)
                .fetch_one(&mut **tx)
                .await?;
        if !active {
            return Err(bad("负责人不是当前租户的有效成员"));
        }
    }
    let target_record_id = uuid_field(body, "target_record_id")?;
    if let Some(record) = target_record_id {
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM records WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL)")
            .bind(project)
            .bind(record)
            .fetch_one(&mut **tx)
            .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "关联记录不存在",
            ));
        }
    }
    let review_date = parse_date(body.get("review_date"), "复查日期格式不正确")?;
    let benefit_unit = string_field(body, "benefit_unit").unwrap_or_else(|| "currency".into());
    if !matches!(
        benefit_unit.as_str(),
        "currency" | "hours" | "minutes" | "days"
    ) {
        return Err(bad("收益单位不正确"));
    }
    let benefit_currency =
        validate_currency(&string_field(body, "benefit_currency").unwrap_or_else(|| "CNY".into()))?;
    let e_min = json_number(body.get("expected_benefit_min"))?;
    let e_max = json_number(body.get("expected_benefit_max"))?;
    if e_min.is_some_and(|v| v < 0.0) || e_max.is_some_and(|v| v < 0.0) {
        return Err(bad("预期收益不能为负数"));
    }
    let baseline = body
        .get("baseline_snapshot")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_improvements(tenant_id,project_id,signal_key,category,title,summary,evidence,
           assumptions,expected_benefit_min,expected_benefit_max,benefit_unit,benefit_currency,effort,risk,
           scope,owner_membership_id,review_date,baseline_snapshot,stop_condition,target_record_id,
           idempotency_key,created_by,accepted_by,accepted_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,COALESCE($6,'{}'::jsonb),COALESCE($7,'{}'::jsonb),$8,$9,$10,$11,$12,$13,
           $14,$15,$16,$17,$18,$19,$20,$21,$21,now()) RETURNING id",
    )
    .bind(project)
    .bind(&signal_key)
    .bind(&category)
    .bind(&title)
    .bind(&summary)
    .bind(body.get("evidence").cloned().unwrap_or_else(|| json!({})))
    .bind(body.get("assumptions").cloned().unwrap_or_else(|| json!({})))
    .bind(e_min)
    .bind(e_max)
    .bind(&benefit_unit)
    .bind(&benefit_currency)
    .bind(string_field(body, "effort").unwrap_or_default())
    .bind(string_field(body, "risk").unwrap_or_default())
    .bind(string_field(body, "scope").unwrap_or_default())
    .bind(owner)
    .bind(review_date)
    .bind(&baseline)
    .bind(string_field(body, "stop_condition").unwrap_or_default())
    .bind(target_record_id)
    .bind(idempotency)
    .bind(member)
    .fetch_one(&mut **tx)
    .await?;
    Ok(
        json!({"improvement":improvement_json(&load_improvement(tx, project, id).await?),"duplicate":false}),
    )
}

fn bool_field(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn review_improvement(
    tx: &mut Tx,
    project: Uuid,
    improvement_id: Uuid,
    member: Uuid,
    body: &Value,
) -> Result<Value> {
    let row = load_improvement(tx, project, improvement_id).await?;
    if row.status == "ended" && row.conclusion == "verified" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "review_locked",
            "已验证的改进项如需调整结论，请先转回待复盘",
        ));
    }
    let conclusion = required_string(body, "conclusion", "请选择复盘结论")?;
    if !matches!(conclusion.as_str(), "verified" | "observation" | "pending") {
        return Err(bad("复盘结论不正确"));
    }
    let outcome = required_string(body, "outcome", "请选择保留、继续观察、撤回或结束")?;
    if !matches!(outcome.as_str(), "retain" | "continue" | "withdraw" | "end") {
        return Err(bad("复盘处置不正确"));
    }
    let quality_passed = bool_field(body, "quality_passed");
    let data_complete = bool_field(body, "data_complete");
    let comparison_available = bool_field(body, "comparison_available");
    let direct_evidence = bool_field(body, "direct_evidence");
    if conclusion == "verified"
        && !(quality_passed && data_complete && (comparison_available || direct_evidence))
    {
        return Err(bad(
            "确认收益需要质量通过、数据完整，并有同类对照或可单独核实的直接证据",
        ));
    }
    let period_start = parse_date(body.get("period_start"), "观察期开始日期格式不正确")?;
    let period_end = parse_date(body.get("period_end"), "观察期结束日期格式不正确")?;
    if period_start
        .zip(period_end)
        .is_some_and(|(start, end)| end < start)
    {
        return Err(bad("观察期结束日期不能早于开始日期"));
    }
    let current_snapshot = if let Some(value) = body
        .get("current_snapshot")
        .filter(|value| value.is_object())
    {
        value.clone()
    } else if let (Some(start), Some(end)) = (period_start, period_end) {
        let currency = effective_currency(tx, project, None).await?;
        let overview = project_overview(
            tx,
            project,
            &CostPeriodQuery {
                from: Some(start),
                to: Some(end),
                batch_id: None,
                compare_batch_id: None,
                currency: Some(currency),
            },
        )
        .await?;
        json!({
            "metrics":overview["metrics"],"categories":overview["categories"],
            "data_quality":overview["data_quality"],"period":overview["period"]
        })
    } else {
        json!({})
    };
    let baseline_snapshot = body
        .get("baseline_snapshot")
        .filter(|value| value.is_object())
        .cloned()
        .unwrap_or_else(|| row.baseline_snapshot.clone());
    let verified_amount = if conclusion == "verified" {
        json_number(body.get("verified_amount"))?
    } else {
        None
    };
    if conclusion == "verified" && verified_amount.is_none() {
        return Err(bad("确认收益时请填写经核实的金额或可量化净收益"));
    }
    let new_status =
        if conclusion == "verified" || matches!(outcome.as_str(), "retain" | "end" | "withdraw") {
            "ended"
        } else {
            "review"
        };
    let note = string_field(body, "note").unwrap_or_default();
    let savings_key = string_field(body, "savings_key").unwrap_or_default();
    if savings_key.chars().count() > 160 {
        return Err(bad("收益证据组标识最多 160 个字符"));
    }
    let review_id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_reviews(tenant_id,project_id,improvement_id,reviewed_by,period_start,period_end,
           baseline_snapshot,current_snapshot,scope_changes,version_changes,staffing_changes,data_gaps,
           quality_passed,data_complete,comparison_available,conclusion,outcome,note,verified_amount,verified_currency,savings_key)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,COALESCE($8,'[]'::jsonb),COALESCE($9,'[]'::jsonb),
           COALESCE($10,'[]'::jsonb),COALESCE($11,'[]'::jsonb),$12,$13,$14,$15,$16,$17,$18,$19,$20) RETURNING id",
    )
    .bind(project)
    .bind(improvement_id)
    .bind(member)
    .bind(period_start)
    .bind(period_end)
    .bind(&baseline_snapshot)
    .bind(&current_snapshot)
    .bind(body.get("scope_changes").cloned().unwrap_or_else(|| json!([])))
    .bind(body.get("version_changes").cloned().unwrap_or_else(|| json!([])))
    .bind(body.get("staffing_changes").cloned().unwrap_or_else(|| json!([])))
    .bind(body.get("data_gaps").cloned().unwrap_or_else(|| json!([])))
    .bind(quality_passed)
    .bind(data_complete)
    .bind(comparison_available)
    .bind(&conclusion)
    .bind(&outcome)
    .bind(&note)
    .bind(verified_amount)
    .bind(&row.benefit_currency)
    .bind(&savings_key)
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "UPDATE cost_improvements SET status=$2,conclusion=$3,outcome=$4,updated_at=now() WHERE id=$1",
    )
    .bind(improvement_id)
    .bind(new_status)
    .bind(&conclusion)
    .bind(&outcome)
    .execute(&mut **tx)
    .await?;
    Ok(json!({
        "id":review_id,"improvement_id":improvement_id,"conclusion":conclusion,"outcome":outcome,
        "status":new_status,"verified_amount":if conclusion=="verified" {verified_amount} else {None},
        "savings_key":savings_key,
        "improvement":improvement_json(&load_improvement(tx,project,improvement_id).await?)
    }))
}

pub(super) async fn reopen_improvement(
    tx: &mut Tx,
    project: Uuid,
    improvement_id: Uuid,
    _member: Uuid,
    body: &Value,
) -> Result<Value> {
    let row = load_improvement(tx, project, improvement_id).await?;
    if row.conclusion != "verified" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "not_verified",
            "只有已验证收益需要转回待复盘",
        ));
    }
    let reason = required_string(body, "reason", "请填写转回待复盘的原因")?;
    sqlx::query(
        "UPDATE cost_improvements SET status='review',conclusion='pending',outcome='',updated_at=now() WHERE id=$1",
    )
    .bind(improvement_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO cost_reviews(tenant_id,project_id,improvement_id,reviewed_by,conclusion,outcome,note,
           baseline_snapshot,current_snapshot,quality_passed,data_complete,comparison_available)
         VALUES(current_tenant(),$1,$2,$3,'pending','continue',$4,$5,'{}'::jsonb,false,false,false)",
    )
    .bind(project)
    .bind(improvement_id)
    .bind(row.created_by)
    .bind(format!("【转回待复盘】{reason}"))
    .bind(&row.baseline_snapshot)
    .execute(&mut **tx)
    .await?;
    Ok(
        json!({"improvement":improvement_json(&load_improvement(tx,project,improvement_id).await?),"reopened":true,"reason":reason}),
    )
}

// ---------------------------------------------------------------------------
// Derive a re-computable timeline from a real flow instance
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct FlowRunRow {
    id: Uuid,
    node_key: String,
    node_name: String,
    round: i32,
    created_at: DateTime<Utc>,
    completed_at: Option<DateTime<Utc>>,
    owner_membership_id: Option<Uuid>,
}

fn infer_timeline_kind(name: &str, definition_node: Option<&Value>) -> &'static str {
    if name.contains("评审")
        || name.contains("审批")
        || name.contains("复核")
        || definition_node.is_some_and(|node| node["mode"].as_str() == Some("countersign"))
    {
        "review"
    } else if name.contains("检查") || name.contains("测试") || name.contains("验证") {
        "check"
    } else if name.contains("构建") || name.contains("部署") {
        "build"
    } else if name.contains("等待") || name.contains("确认") {
        "wait"
    } else {
        "task"
    }
}

fn node_definition_map(definition: &Value) -> HashMap<String, Value> {
    definition["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|node| {
            node["key"]
                .as_str()
                .map(|key| (key.to_owned(), node.clone()))
        })
        .collect()
}

fn incoming_sources(definition: &Value) -> HashMap<String, Vec<String>> {
    let mut result: HashMap<String, Vec<String>> = HashMap::new();
    for edge in definition["edges"].as_array().into_iter().flatten() {
        let Some(to) = edge["to"].as_str() else {
            continue;
        };
        let Some(from) = edge["from"].as_str() else {
            continue;
        };
        if from == to {
            continue;
        }
        let targets = result.entry(to.to_owned()).or_default();
        if !targets.iter().any(|item| item == from) {
            targets.push(from.to_owned());
        }
    }
    result
}

pub(super) async fn derive_timeline(
    tx: &mut Tx,
    project: Uuid,
    member: Uuid,
    body: &Value,
) -> Result<Value> {
    let instance_id =
        uuid_field(body, "instance_id")?.ok_or_else(|| bad("请选择实际的流程实例"))?;
    let instance: Option<(Value, String, DateTime<Utc>, Option<DateTime<Utc>>)> = sqlx::query_as(
        "SELECT definition,status,created_at,completed_at FROM flow_instances
         WHERE project_id=$1 AND id=$2",
    )
    .bind(project)
    .bind(instance_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((definition, status, instance_created, completed_at)) = instance else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "流程实例不存在",
        ));
    };
    if status != "completed" || completed_at.is_none() {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "flow_not_completed",
            "只有已完成的流程实例才能按实际事件还原终点并模拟",
        ));
    }
    let runs: Vec<FlowRunRow> = sqlx::query_as(
        "SELECT nr.id,nr.node_key,nr.node_name,nr.round,nr.created_at,nr.completed_at,
                (SELECT t.assignee_membership_id FROM tasks t WHERE t.node_run_id=nr.id
                   AND t.assignee_membership_id IS NOT NULL ORDER BY t.created_at DESC LIMIT 1) AS owner_membership_id
         FROM node_runs nr
         WHERE nr.project_id=$1 AND nr.instance_id=$2
           AND nr.completed_at IS NOT NULL AND nr.status<>'superseded'
         ORDER BY nr.created_at,nr.id",
    )
    .bind(project)
    .bind(instance_id)
    .fetch_all(&mut **tx)
    .await?;
    if runs.is_empty() {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "no_timeline_evidence",
            "该实例没有已完成的节点轮次，无法还原并行时间线",
        ));
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for run in &runs {
        *counts.entry(run.node_key.clone()).or_default() += 1;
    }
    let keys: Vec<String> = runs
        .iter()
        .map(|run| {
            if counts.get(&run.node_key).copied().unwrap_or(0) > 1 {
                format!("{}#r{}", run.node_key, run.round)
            } else {
                run.node_key.clone()
            }
        })
        .collect();
    let ids: Vec<Uuid> = runs.iter().map(|_| Uuid::new_v4()).collect();
    let def_nodes = node_definition_map(&definition);
    let incoming = incoming_sources(&definition);
    let target_node_key = string_field(body, "target_node_key");
    let target_index = target_node_key
        .as_deref()
        .and_then(|wanted| {
            runs.iter()
                .enumerate()
                .filter(|(_, run)| run.node_key == wanted)
                .max_by_key(|(_, run)| run.completed_at)
                .map(|(index, _)| index)
        })
        .or_else(|| {
            runs.iter()
                .enumerate()
                .max_by_key(|(_, run)| run.completed_at)
                .map(|(index, _)| index)
        })
        .unwrap_or(0);
    type Override = (i64, String, String);
    let mut overrides: HashMap<String, Override> = HashMap::new();
    for item in body
        .get("reductions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(node_key) = string_field(item, "node_key") else {
            continue;
        };
        let minutes = item
            .get("reducible_minutes")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 525_600);
        let kind = string_field(item, "reducible_kind").unwrap_or_else(|| "other".into());
        if !matches!(kind.as_str(), "queue" | "response" | "other") {
            return Err(bad("可调整时间类型不正确"));
        }
        let label = string_field(item, "reduction_label").unwrap_or_default();
        overrides.insert(node_key, (minutes, kind, label));
    }
    let instance_key = format!("flow:{instance_id}");
    sqlx::query("DELETE FROM cost_timeline_nodes WHERE project_id=$1 AND instance_key=$2")
        .bind(project)
        .bind(&instance_key)
        .execute(&mut **tx)
        .await?;
    for (index, run) in runs.iter().enumerate() {
        let completed = run.completed_at.unwrap_or_else(Utc::now);
        let node_key = &keys[index];
        let mut depends_on = Vec::new();
        if let Some(sources) = incoming.get(&run.node_key) {
            for source in sources {
                let best = runs[..index]
                    .iter()
                    .enumerate()
                    .filter(|(_, candidate)| &candidate.node_key == source)
                    .filter(|(_, candidate)| {
                        candidate
                            .completed_at
                            .is_some_and(|done| done <= run.created_at)
                    })
                    .max_by_key(|(_, candidate)| (candidate.completed_at, candidate.created_at));
                if let Some((dep_index, _)) = best {
                    depends_on.push(ids[dep_index]);
                }
            }
        }
        let (reducible, reducible_kind, reduction_label) = overrides
            .get(&run.node_key)
            .or_else(|| overrides.get(node_key))
            .cloned()
            .unwrap_or((0, "other".into(), String::new()));
        let node_def = def_nodes.get(&run.node_key);
        sqlx::query(
            "INSERT INTO cost_timeline_nodes(id,tenant_id,project_id,instance_id,instance_key,node_key,
               name,kind,position,depends_on,earliest_start,started_at,finished_at,reducible_minutes,
               reducible_kind,reduction_label,is_target,required,owner_membership_id,evidence_ref,created_by)
             VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,true,$17,$18,$19)",
        )
        .bind(ids[index])
        .bind(project)
        .bind(instance_id)
        .bind(&instance_key)
        .bind(node_key)
        .bind(&run.node_name)
        .bind(infer_timeline_kind(&run.node_name, node_def))
        .bind(index as i32)
        .bind(&depends_on)
        .bind(instance_created)
        .bind(run.created_at)
        .bind(completed)
        .bind(reducible as i32)
        .bind(&reducible_kind)
        .bind(&reduction_label)
        .bind(index == target_index)
        .bind(run.owner_membership_id)
        .bind(format!("flow_instance:{instance_id}:node_run:{}", run.id))
        .bind(member)
        .execute(&mut **tx)
        .await?;
    }
    let nodes = timeline_nodes_for(tx, project, &instance_key).await?;
    let (valid, reason) = match simulate_nodes(&nodes, &HashMap::new(), true) {
        Ok(_) => (true, "已从实际节点轮次和定义依赖还原放行路径".to_string()),
        Err(reason) => (false, reason),
    };
    Ok(json!({
        "instance_key":instance_key,"instance_id":instance_id,
        "node_count":nodes.len(),"valid":valid,"reason":reason,
        "nodes":nodes.iter().map(timeline_node_json).collect::<Vec<_>>(),
        "reducible_minutes":nodes.iter().map(|node|node.reducible_minutes).sum::<i32>(),
        "note":"已按完成的流程实例派生并行节点；默认不设置可缩短时间，只有通过 reductions 明确给出调整项或等待证据时才提供提前量。无法还原则只显示实际时间线。"
    }))
}

// ---------------------------------------------------------------------------
// Timeline nodes and critical path simulation
// ---------------------------------------------------------------------------

#[derive(Clone, FromRow, Debug)]
struct TimelineNodeRow {
    id: Uuid,
    batch_id: Option<Uuid>,
    instance_id: Option<Uuid>,
    instance_key: String,
    node_key: String,
    name: String,
    kind: String,
    position: i32,
    depends_on: Vec<Uuid>,
    earliest_start: DateTime<Utc>,
    started_at: DateTime<Utc>,
    finished_at: DateTime<Utc>,
    reducible_minutes: i32,
    reducible_kind: String,
    reduction_label: String,
    is_target: bool,
    required: bool,
    owner_membership_id: Option<Uuid>,
    owner_name: Option<String>,
    evidence_ref: String,
}

async fn timeline_nodes_for(
    tx: &mut Tx,
    project: Uuid,
    instance_key: &str,
) -> Result<Vec<TimelineNodeRow>> {
    Ok(sqlx::query_as(
        "SELECT n.id,n.batch_id,n.instance_id,n.instance_key,n.node_key,n.name,n.kind,n.position,
                n.depends_on,n.earliest_start,n.started_at,n.finished_at,n.reducible_minutes,
                n.reducible_kind,n.reduction_label,n.is_target,n.required,n.owner_membership_id,
                m.name AS owner_name,n.evidence_ref
         FROM cost_timeline_nodes n
         LEFT JOIN memberships m ON m.id=n.owner_membership_id
         WHERE n.project_id=$1 AND n.instance_key=$2 ORDER BY n.position,n.node_key",
    )
    .bind(project)
    .bind(instance_key)
    .fetch_all(&mut **tx)
    .await?)
}

#[derive(Clone)]
struct SimulationOutcome {
    computed_start: HashMap<Uuid, DateTime<Utc>>,
    computed_finish: HashMap<Uuid, DateTime<Utc>>,
    target_finish: DateTime<Utc>,
    target_id: Uuid,
    critical_path: Vec<Uuid>,
}

fn add_seconds(value: DateTime<Utc>, seconds: i64) -> DateTime<Utc> {
    value + Duration::seconds(seconds)
}

fn simulate_nodes(
    nodes: &[TimelineNodeRow],
    adjustments: &HashMap<Uuid, i64>,
    strict: bool,
) -> std::result::Result<SimulationOutcome, String> {
    if nodes.is_empty() {
        return Err("该实例没有可用于模拟的时间线".into());
    }
    let mut by_id = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        if by_id.insert(node.id, index).is_some() {
            return Err("时间线存在重复节点".into());
        }
    }
    let n = nodes.len();
    let mut indegree = vec![0_usize; n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dependents_total = 0;
    for (index, node) in nodes.iter().enumerate() {
        let mut seen = HashSet::new();
        for dep in &node.depends_on {
            if *dep == node.id {
                return Err(format!("节点「{}」依赖自身", node.name));
            }
            let Some(&dep_index) = by_id.get(dep) else {
                return Err(format!(
                    "节点「{}」的必需前置不在当前实例，无法还原关键路径",
                    node.name
                ));
            };
            if seen.insert(*dep) {
                indegree[index] += 1;
                dependents[dep_index].push(index);
                dependents_total += 1;
            }
        }
    }
    let _ = dependents_total;
    let mut ready: Vec<usize> = (0..n).filter(|index| indegree[*index] == 0).collect();
    ready.sort_by_key(|index| (nodes[*index].position, nodes[*index].node_key.clone()));
    let mut order = Vec::with_capacity(n);
    let mut cursor = 0;
    while cursor < ready.len() {
        let index = ready[cursor];
        cursor += 1;
        order.push(index);
        let mut newly = Vec::new();
        for &next in &dependents[index] {
            indegree[next] -= 1;
            if indegree[next] == 0 {
                newly.push(next);
            }
        }
        if !newly.is_empty() {
            newly.sort_by_key(|index| (nodes[*index].position, nodes[*index].node_key.clone()));
            ready.extend(newly);
        }
    }
    if order.len() != n {
        return Err("时间线依赖存在环，无法还原关键路径".into());
    }
    let mut computed_start = HashMap::new();
    let mut computed_finish = HashMap::new();
    for index in order {
        let node = &nodes[index];
        let reduction = adjustments
            .get(&node.id)
            .copied()
            .unwrap_or(0)
            .clamp(0, node.reducible_minutes as i64)
            * 60;
        let duration = (node.finished_at - node.started_at).num_seconds().max(0);
        let mut start = node.earliest_start;
        for dep in &node.depends_on {
            if let Some(finish) = computed_finish.get(dep)
                && *finish > start
            {
                start = *finish;
            }
        }
        // The model may only be trusted when its forward pass reproduces the
        // recorded actual start of every node.
        if strict && (start - node.started_at).num_seconds().abs() > 1 {
            return Err(format!(
                "按现有依赖重算「{}」的开始时间为 {}，与记录的 {} 不一致；可能存在不可见依赖",
                node.name, start, node.started_at
            ));
        }
        let finish = add_seconds(start, duration - reduction);
        computed_start.insert(node.id, start);
        computed_finish.insert(node.id, finish);
    }
    let targets: Vec<&TimelineNodeRow> = nodes.iter().filter(|node| node.is_target).collect();
    let target_indices: Vec<usize> = if targets.is_empty() {
        nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| {
                !nodes
                    .iter()
                    .any(|candidate| candidate.depends_on.contains(&node.id))
            })
            .map(|(index, _)| index)
            .collect()
    } else {
        targets
            .iter()
            .filter_map(|node| by_id.get(&node.id).copied())
            .collect()
    };
    let target_index = target_indices
        .iter()
        .copied()
        .max_by_key(|index| {
            computed_finish
                .get(&nodes[*index].id)
                .copied()
                .unwrap_or(nodes[*index].finished_at)
        })
        .or_else(|| {
            (0..n).max_by_key(|index| {
                computed_finish
                    .get(&nodes[*index].id)
                    .copied()
                    .unwrap_or(nodes[*index].finished_at)
            })
        })
        .ok_or_else(|| "未找到模拟终点".to_string())?;
    let target_id = nodes[target_index].id;
    let target_finish = computed_finish
        .get(&target_id)
        .copied()
        .unwrap_or(nodes[target_index].finished_at);
    let mut critical_path = Vec::new();
    let mut current = Some(target_index);
    let mut seen = HashSet::new();
    while let Some(index) = current.take() {
        if !seen.insert(nodes[index].id) {
            break;
        }
        critical_path.push(nodes[index].id);
        let start = computed_start
            .get(&nodes[index].id)
            .copied()
            .unwrap_or(nodes[index].started_at);
        let next = nodes[index]
            .depends_on
            .iter()
            .filter_map(|dep| by_id.get(dep).copied())
            .filter(|dep_index| {
                computed_finish
                    .get(&nodes[*dep_index].id)
                    .copied()
                    .is_some_and(|finish| (finish - start).num_seconds().abs() <= 1)
            })
            .max_by_key(|dep_index| {
                computed_finish
                    .get(&nodes[*dep_index].id)
                    .copied()
                    .unwrap_or(nodes[*dep_index].finished_at)
            });
        current = next;
    }
    critical_path.reverse();
    Ok(SimulationOutcome {
        computed_start,
        computed_finish,
        target_finish,
        target_id,
        critical_path,
    })
}

fn timeline_node_json(node: &TimelineNodeRow) -> Value {
    json!({
        "id":node.id,"batch_id":node.batch_id,"instance_id":node.instance_id,"instance_key":node.instance_key,
        "node_key":node.node_key,"name":node.name,"kind":node.kind,"position":node.position,
        "depends_on":node.depends_on,"earliest_start":node.earliest_start,"started_at":node.started_at,
        "finished_at":node.finished_at,"reducible_minutes":node.reducible_minutes,
        "reducible_kind":node.reducible_kind,"reduction_label":node.reduction_label,
        "is_target":node.is_target,"required":node.required,"owner_membership_id":node.owner_membership_id,
        "owner_name":node.owner_name,"evidence_ref":node.evidence_ref,
    })
}

pub(super) async fn upsert_timeline_nodes(
    tx: &mut Tx,
    project: Uuid,
    member: Uuid,
    body: &Value,
) -> Result<Value> {
    let top_instance = string_field(body, "instance_key");
    let top_instance_id = uuid_field(body, "instance_id")?;
    let top_batch = uuid_field(body, "batch_id")?;
    let nodes = match body.get("nodes") {
        Some(Value::Array(items)) => items.clone(),
        _ => vec![body.clone()],
    };
    if nodes.is_empty() || nodes.len() > 500 {
        return Err(bad("一次可导入 1 到 500 个时间线节点"));
    }
    let mut touched = HashSet::new();
    let mut instance_keys = HashSet::new();
    for item in &nodes {
        let instance_key = string_field(item, "instance_key")
            .or_else(|| top_instance.clone())
            .ok_or_else(|| bad("请填写流程实例标识"))?;
        let node_key = required_string(item, "node_key", "请填写节点标识")?;
        let name = string_field(item, "name").unwrap_or_else(|| node_key.clone());
        let kind = string_field(item, "kind").unwrap_or_else(|| "task".into());
        if !matches!(
            kind.as_str(),
            "task" | "review" | "check" | "build" | "wait" | "gate"
        ) {
            return Err(bad("时间线节点类型不正确"));
        }
        let earliest_start = parse_datetime(item.get("earliest_start"), "前置满足时间格式不正确")?
            .or(parse_datetime(
                item.get("started_at"),
                "开始时间格式不正确",
            )?)
            .ok_or_else(|| bad("请填写节点开始时间"))?;
        let started_at = parse_datetime(item.get("started_at"), "开始时间格式不正确")?
            .ok_or_else(|| bad("请填写节点开始时间"))?;
        let finished_at = parse_datetime(item.get("finished_at"), "结束时间格式不正确")?
            .ok_or_else(|| bad("请填写节点结束时间"))?;
        if finished_at < started_at || started_at < earliest_start {
            return Err(bad("节点时间应满足：前置满足时间 ≤ 开始时间 ≤ 结束时间"));
        }
        let reducible_minutes = item
            .get("reducible_minutes")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if !(0..=525_600).contains(&reducible_minutes) {
            return Err(bad("可调整等待时间超出范围"));
        }
        let reducible_kind = string_field(item, "reducible_kind").unwrap_or_else(|| "other".into());
        if !matches!(reducible_kind.as_str(), "queue" | "response" | "other") {
            return Err(bad("可调整时间类型不正确"));
        }
        let position = item.get("position").and_then(Value::as_i64).unwrap_or(0) as i32;
        let reduction_label = string_field(item, "reduction_label").unwrap_or_default();
        let evidence_ref = string_field(item, "evidence_ref").unwrap_or_default();
        let is_target = bool_field(item, "is_target");
        let required = item
            .get("required")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let batch_id = uuid_field(item, "batch_id")?.or(top_batch);
        let instance_id = uuid_field(item, "instance_id")?.or(top_instance_id);
        let owner = uuid_field(item, "owner_membership_id")?;
        let deps: Vec<Uuid> = item
            .get("depends_on")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|value| {
                        value
                            .as_str()
                            .and_then(|text| text.parse::<Uuid>().ok())
                            .ok_or_else(|| bad("前置节点标识格式不正确"))
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .transpose()?
            .unwrap_or_default();
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO cost_timeline_nodes(tenant_id,project_id,batch_id,instance_id,instance_key,node_key,
               name,kind,position,depends_on,earliest_start,started_at,finished_at,reducible_minutes,reducible_kind,
               reduction_label,is_target,required,owner_membership_id,evidence_ref,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20)
             ON CONFLICT(tenant_id,project_id,instance_key,node_key) DO UPDATE SET
               batch_id=EXCLUDED.batch_id,instance_id=EXCLUDED.instance_id,name=EXCLUDED.name,kind=EXCLUDED.kind,
               position=EXCLUDED.position,depends_on=EXCLUDED.depends_on,earliest_start=EXCLUDED.earliest_start,
               started_at=EXCLUDED.started_at,finished_at=EXCLUDED.finished_at,reducible_minutes=EXCLUDED.reducible_minutes,
               reducible_kind=EXCLUDED.reducible_kind,reduction_label=EXCLUDED.reduction_label,is_target=EXCLUDED.is_target,
               required=EXCLUDED.required,owner_membership_id=EXCLUDED.owner_membership_id,evidence_ref=EXCLUDED.evidence_ref,
               updated_at=now() RETURNING id",
        )
        .bind(project)
        .bind(batch_id)
        .bind(instance_id)
        .bind(&instance_key)
        .bind(&node_key)
        .bind(&name)
        .bind(&kind)
        .bind(position)
        .bind(&deps)
        .bind(earliest_start)
        .bind(started_at)
        .bind(finished_at)
        .bind(reducible_minutes as i32)
        .bind(&reducible_kind)
        .bind(&reduction_label)
        .bind(is_target)
        .bind(required)
        .bind(owner)
        .bind(&evidence_ref)
        .bind(member)
        .fetch_one(&mut **tx)
        .await?;
        touched.insert(id);
        instance_keys.insert(instance_key);
    }
    for instance_key in &instance_keys {
        let all = timeline_nodes_for(tx, project, instance_key).await?;
        for node in &all {
            for dep in &node.depends_on {
                if !all.iter().any(|other| other.id == *dep) || *dep == node.id {
                    return Err(bad("节点依赖必须指向当前实例中的其他节点"));
                }
            }
        }
        let _ = simulate_nodes(
            &sqlx::query_as::<_, TimelineNodeRow>(
                "SELECT n.id,n.batch_id,n.instance_id,n.instance_key,n.node_key,n.name,n.kind,n.position,
                        n.depends_on,n.earliest_start,n.started_at,n.finished_at,n.reducible_minutes,
                        n.reducible_kind,n.reduction_label,n.is_target,n.required,n.owner_membership_id,
                        m.name AS owner_name,n.evidence_ref
                 FROM cost_timeline_nodes n LEFT JOIN memberships m ON m.id=n.owner_membership_id
                 WHERE n.project_id=$1 AND n.instance_key=$2 ORDER BY n.position,n.node_key",
            )
            .bind(project)
            .bind(instance_key)
            .fetch_all(&mut **tx)
            .await?,
            &HashMap::new(),
            true,
        );
    }
    let result: Vec<Value> = sqlx::query_as::<_, TimelineNodeRow>(
        "SELECT n.id,n.batch_id,n.instance_id,n.instance_key,n.node_key,n.name,n.kind,n.position,
                n.depends_on,n.earliest_start,n.started_at,n.finished_at,n.reducible_minutes,
                n.reducible_kind,n.reduction_label,n.is_target,n.required,n.owner_membership_id,
                m.name AS owner_name,n.evidence_ref
         FROM cost_timeline_nodes n LEFT JOIN memberships m ON m.id=n.owner_membership_id
         WHERE n.project_id=$1 AND n.id=ANY($2) ORDER BY n.instance_key,n.position,n.node_key",
    )
    .bind(project)
    .bind(touched.iter().copied().collect::<Vec<_>>())
    .fetch_all(&mut **tx)
    .await?
    .iter()
    .map(timeline_node_json)
    .collect();
    Ok(json!({"nodes":result,"instance_keys":instance_keys.into_iter().collect::<Vec<_>>()}))
}

fn variant_json(
    nodes: &[TimelineNodeRow],
    baseline: &SimulationOutcome,
    adjusted: &SimulationOutcome,
    label: impl Into<String>,
    node_id: Option<Uuid>,
    adjustments: &HashMap<Uuid, i64>,
) -> Value {
    let advance_seconds = (baseline.target_finish - adjusted.target_finish)
        .num_seconds()
        .max(0);
    json!({
        "label":label.into(),"node_id":node_id,
        "adjustments":adjustments.iter().map(|(id,minutes)|json!({"node_id":id,"reduce_minutes":minutes})).collect::<Vec<_>>(),
        "finish_at":adjusted.target_finish,"advance_minutes":advance_seconds/60,
        "advance_seconds":advance_seconds,
        "critical_path":adjusted.critical_path,
        "critical_node_names":adjusted.critical_path.iter().filter_map(|id|nodes.iter().find(|n|n.id==*id).map(|n|n.name.clone())).collect::<Vec<_>>()
    })
}

pub(super) async fn simulate(
    tx: &mut Tx,
    project: Uuid,
    instance_key: &str,
    body: &Value,
) -> Result<Value> {
    let nodes = timeline_nodes_for(tx, project, instance_key).await?;
    if nodes.is_empty() {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "该实例没有可用于模拟的时间线",
        ));
    }
    let empty = HashMap::new();
    let baseline = match simulate_nodes(&nodes, &empty, true) {
        Ok(value) => value,
        Err(reason) => {
            return Ok(json!({
                "valid":false,"instance_key":instance_key,"reason":reason,
                "advance_minutes":Value::Null,"variants":[],"nodes":nodes.iter().map(timeline_node_json).collect::<Vec<_>>(),
                "actual_finish":nodes.iter().filter(|n|n.is_target).map(|n|n.finished_at).max()
            }));
        }
    };
    let mut variants = Vec::new();
    let mut combined = HashMap::new();
    for node in &nodes {
        if node.reducible_minutes <= 0 {
            continue;
        }
        let mut adjustments = HashMap::new();
        adjustments.insert(node.id, node.reducible_minutes as i64);
        match simulate_nodes(&nodes, &adjustments, false) {
            Ok(adjusted) => {
                let label = if node.reduction_label.trim().is_empty() {
                    format!("缩短「{}」{} 分钟", node.name, node.reducible_minutes)
                } else {
                    node.reduction_label.clone()
                };
                variants.push(variant_json(
                    &nodes,
                    &baseline,
                    &adjusted,
                    label,
                    Some(node.id),
                    &adjustments,
                ));
            }
            Err(reason) => {
                variants.push(json!({"label":node.reduction_label,"node_id":node.id,"valid":false,"reason":reason,"advance_minutes":0}));
            }
        }
        combined.insert(node.id, node.reducible_minutes as i64);
    }
    if !combined.is_empty() {
        if let Ok(adjusted) = simulate_nodes(&nodes, &combined, false) {
            let label = if combined.len() == 1 {
                "单项调整".to_string()
            } else {
                "同时调整全部可缩短项".to_string()
            };
            variants.push(variant_json(
                &nodes, &baseline, &adjusted, label, None, &combined,
            ));
        }
    }
    let mut adjustments = HashMap::new();
    for item in body
        .get("adjustments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(id), Some(minutes)) = (
            uuid_field(item, "node_id")?,
            item.get("reduce_minutes").and_then(Value::as_i64),
        ) {
            if !nodes.iter().any(|node| node.id == id) {
                return Err(bad("调整项不属于当前流程实例"));
            }
            adjustments.insert(id, minutes.max(0));
        }
    }
    if !adjustments.is_empty() {
        match simulate_nodes(&nodes, &adjustments, false) {
            Ok(adjusted) => variants.push(variant_json(
                &nodes,
                &baseline,
                &adjusted,
                "自定义调整",
                None,
                &adjustments,
            )),
            Err(reason) => {
                return Err(Error::detail(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_simulation",
                    "无法重算该调整",
                    json!({"reason":reason}),
                ));
            }
        }
    }
    let actual_finish = nodes
        .iter()
        .filter(|node| node.is_target)
        .map(|node| node.finished_at)
        .max()
        .unwrap_or(baseline.target_finish);
    let baseline_value = variant_json(&nodes, &baseline, &baseline, "保持现状", None, &empty);
    Ok(json!({
        "valid":true,"instance_key":instance_key,"reason":"已按原事件重算并还原实际放行时刻",
        "actual_finish":actual_finish,"baseline_finish":baseline.target_finish,
        "baseline":baseline_value,
        "critical_path":baseline.critical_path,
        "critical_node_names":baseline.critical_path.iter().filter_map(|id|nodes.iter().find(|n|n.id==*id).map(|n|n.name.clone())).collect::<Vec<_>>(),
        "variants":variants,"max_advance_minutes":nodes.iter().filter(|n|n.reducible_minutes>0).map(|n|n.reducible_minutes as i64).sum::<i64>(),
        "nodes":nodes.iter().map(timeline_node_json).collect::<Vec<_>>(),
        "warning":"模拟值是给定条件下的上限；隐藏依赖、缺少关键事件或范围外发布窗口仍可能改变最早完成时间。"
    }))
}

pub(super) async fn timeline(
    tx: &mut Tx,
    project: Uuid,
    q: &BottleneckQuery,
    allowed: &[Uuid],
) -> Result<Value> {
    let instance_id = q.instance_id;
    let keys = timeline_instance_summaries(tx, project, q, allowed).await?;
    let instance_key = q
        .instance_key
        .as_deref()
        .filter(|k| keys.iter().any(|v| v["instance_key"] == *k));
    let instances: Vec<Value> = sqlx::query_as::<_, (Uuid, String, String, String, String, DateTime<Utc>, Option<DateTime<Utc>>)>(
        "SELECT id,flow_key,flow_name,range_key,status,created_at,completed_at
         FROM flow_instances WHERE project_id=$1 AND id=ANY($2)
           AND ($3::date IS NULL OR completed_at IS NULL OR (completed_at AT TIME ZONE 'Asia/Shanghai')::date >= $3)
           AND ($4::date IS NULL OR (created_at AT TIME ZONE 'Asia/Shanghai')::date <= $4)
           ORDER BY (id=$5) DESC,created_at DESC LIMIT 50",
    )
    .bind(project).bind(allowed).bind(q.from).bind(q.to).bind(instance_id)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|(id, flow_key, flow_name, range_key, status, created_at, completed_at)| json!({
        "id":id,"flow_key":flow_key,"flow_name":flow_name,"range_key":range_key,"status":status,
        "started_at":created_at,"completed_at":completed_at
    }))
    .collect();
    let selected = if let Some(id) = instance_id {
        instances
            .iter()
            .find(|item| item["id"] == json!(id))
            .cloned()
    } else {
        instances.first().cloned()
    };
    let mut items: Vec<Value> = Vec::new();
    if let Some(selected) = &selected {
        let Some(id) = selected["id"]
            .as_str()
            .and_then(|value| value.parse::<Uuid>().ok())
        else {
            return Ok(json!({"instances":instances,"selected":selected,"items":[]}));
        };
        let rows: Vec<(
            Uuid,
            String,
            String,
            i32,
            String,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
        )> = sqlx::query_as(
            "SELECT id,node_key,node_name,round,status,created_at,completed_at
             FROM node_runs WHERE project_id=$1 AND instance_id=$2 ORDER BY created_at,id",
        )
        .bind(project)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
        for (row_id, node_key, node_name, round, status, start, end) in rows {
            items.push(json!({
                "id":row_id,"kind":"node","label":node_name,"node_key":node_key,"round":round,
                "status":status,"start":start,"end":end,"description":format!("第 {} 轮节点", round)
            }));
        }
        let waits: Vec<(
            Uuid,
            String,
            String,
            String,
            String,
            Option<DateTime<Utc>>,
            String,
            DateTime<Utc>,
            Option<DateTime<Utc>>,
            Option<String>,
        )> = sqlx::query_as(
            "SELECT w.id,w.kind,w.description,w.from_node_key,w.target_node_key,w.due_at,w.status,
                    w.created_at,w.released_at,m.name
             FROM flow_waits w LEFT JOIN memberships m ON m.id=w.follower_membership_id
             WHERE w.project_id=$1 AND w.instance_id=$2 ORDER BY w.created_at,id",
        )
        .bind(project)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
        for (
            row_id,
            kind,
            description,
            from_node,
            target_node,
            due,
            status,
            start,
            end,
            follower,
        ) in waits
        {
            items.push(json!({
                "id":row_id,"kind":"wait","wait_kind":kind,"label":if description.is_empty(){"等待"}else{&description},
                "status":status,"start":start,"end":end,"due_at":due,"follower":follower,
                "from_node_key":from_node,"target_node_key":target_node,
                "description":format!("{} → {}",from_node,target_node)
            }));
        }
        let tasks: Vec<(Uuid, String, String, Option<String>, Option<Uuid>, String, DateTime<Utc>, Option<DateTime<Utc>>, Option<DateTime<Utc>>, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT t.id,t.node_key,t.node_name,t.mode,t.assignee_membership_id,t.status,t.created_at,t.completed_at,
                    t.due_at,(SELECT min(a.created_at) FROM task_actions a WHERE a.task_id=t.id AND a.action='claim') AS claimed_at
             FROM tasks t WHERE t.project_id=$1 AND t.instance_id=$2 ORDER BY t.created_at,t.id",
        )
        .bind(project)
        .bind(id)
        .fetch_all(&mut **tx)
        .await?;
        for (
            task_id,
            node_key,
            node_name,
            mode,
            assignee,
            status,
            created,
            completed,
            due,
            claimed,
        ) in tasks
        {
            let claim_end = claimed.or(completed);
            if let Some(end) = claim_end {
                if end > created {
                    items.push(json!({
                        "id":task_id,"kind":"claim_wait","label":format!("等待响应 · {node_name}"),
                        "status":if completed.is_some(){"completed"}else{"waiting"},
                        "start":created,"end":Some(end),"due_at":due,"node_key":node_key,
                        "kind_hint":mode,"assignee_membership_id":assignee,
                        "description":"任务可办至认领或首次有效处置"
                    }));
                }
            } else if status != "completed" {
                items.push(json!({
                    "id":task_id,"kind":"claim_wait","label":format!("待领取 · {node_name}"),
                    "status":"waiting","start":created,"end":Value::Null,"due_at":due,
                    "node_key":node_key,"assignee_membership_id":assignee,
                    "description":"尚未发生认领或处置事件"
                }));
            }
            if let Some(start) = claimed {
                items.push(json!({
                    "id":task_id,"kind":"active","label":format!("办理 · {node_name}"),
                    "status":status,"start":start,"end":completed,"due_at":due,
                    "node_key":node_key,"assignee_membership_id":assignee,
                    "description":"从认领至提交的实际办理"
                }));
            }
        }
    }
    if let Some(key) = instance_key {
        if let Ok(nodes) = timeline_nodes_for(tx, project, key).await {
            for node in nodes {
                items.push(json!({
                    "id":node.id,"kind":"timeline_node","label":node.name,"node_key":node.node_key,
                    "status":"actual","start":node.started_at,"end":node.finished_at,
                    "description":format!("{}；可调整 {} 分钟（{}）",node.kind,node.reducible_minutes,node.reducible_kind),
                    "evidence_ref":node.evidence_ref
                }));
            }
        }
    }
    items.sort_by(|a, b| {
        a["start"]
            .as_str()
            .unwrap_or("")
            .cmp(b["start"].as_str().unwrap_or(""))
    });
    Ok(
        json!({"instances":instances,"selected":selected,"items":items,
        "timeline_instances":keys}),
    )
}

async fn timeline_instance_summaries(
    tx: &mut Tx,
    project: Uuid,
    q: &BottleneckQuery,
    allowed: &[Uuid],
) -> Result<Vec<Value>> {
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT instance_key FROM cost_timeline_nodes WHERE project_id=$1 GROUP BY instance_key
         HAVING bool_and(instance_id IS NULL OR instance_id=ANY($2))
          AND ($3::uuid IS NULL OR bool_and(COALESCE(batch_id=$3,instance_id=ANY($2),false)))
          AND ($4::date IS NULL OR (max(finished_at) AT TIME ZONE 'Asia/Shanghai')::date >= $4)
          AND ($5::date IS NULL OR (min(started_at) AT TIME ZONE 'Asia/Shanghai')::date <= $5)
         ORDER BY instance_key",
    )
    .bind(project)
    .bind(allowed)
    .bind(q.batch_id)
    .bind(q.from)
    .bind(q.to)
    .fetch_all(&mut **tx)
    .await?;
    let mut result = Vec::new();
    for key in keys {
        let nodes = timeline_nodes_for(tx, project, &key).await?;
        let valid = simulate_nodes(&nodes, &HashMap::new(), true).is_ok();
        result.push(json!({
            "instance_key":key,"node_count":nodes.len(),"valid":valid,
            "has_reducible":nodes.iter().any(|n|n.reducible_minutes>0),
            "reducible_minutes":nodes.iter().filter(|n|n.reducible_minutes>0).map(|n|n.reducible_minutes).sum::<i32>()
        }));
    }
    Ok(result)
}

pub(super) async fn bottlenecks(
    tx: &mut Tx,
    project: Uuid,
    q: &BottleneckQuery,
    allowed: &[Uuid],
) -> Result<Value> {
    let rows: Vec<(String, String, DateTime<Utc>, Option<DateTime<Utc>>, String)> = sqlx::query_as(
        "SELECT nr.node_key,nr.node_name,nr.created_at,nr.completed_at,nr.status
         FROM node_runs nr JOIN flow_instances i ON i.id=nr.instance_id AND i.tenant_id=nr.tenant_id
         WHERE nr.project_id=$1 AND i.id=ANY($2)
           AND ($3::date IS NULL OR (nr.completed_at AT TIME ZONE 'Asia/Shanghai')::date >= $3)
           AND ($4::date IS NULL OR (nr.completed_at AT TIME ZONE 'Asia/Shanghai')::date <= $4)
           ORDER BY nr.node_key,nr.created_at",
    )
    .bind(project)
    .bind(allowed)
    .bind(q.from)
    .bind(q.to)
    .fetch_all(&mut **tx)
    .await?;
    let mut grouped: BTreeMap<String, (String, Vec<i64>, i64, i64)> = BTreeMap::new();
    for (key, name, start, end, status) in &rows {
        let Some(end) = end else { continue };
        let seconds = (*end - *start).num_seconds().max(0);
        let entry = grouped
            .entry(key.clone())
            .or_insert_with(|| (name.clone(), Vec::new(), 0, 0));
        entry.1.push(seconds);
        if status == "returned" {
            entry.2 += 1;
        }
        entry.3 += 1;
    }
    let timeline_keys = timeline_instance_summaries(tx, project, q, allowed).await?;
    let mut critical_counts: HashMap<Uuid, i64> = HashMap::new();
    for item in &timeline_keys {
        let Some(key) = item["instance_key"].as_str() else {
            continue;
        };
        let nodes = timeline_nodes_for(tx, project, key).await?;
        if let Ok(sim) = simulate_nodes(&nodes, &HashMap::new(), true) {
            for id in sim.critical_path {
                *critical_counts.entry(id).or_default() += 1;
            }
        }
    }
    let node_key_to_critical: HashMap<String, i64> = sqlx::query_as::<_, (String, Uuid)>(
        "SELECT node_key,id FROM cost_timeline_nodes WHERE project_id=$1",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .fold(HashMap::new(), |mut map, (key, id)| {
        *map.entry(key).or_insert(0) += *critical_counts.get(&id).unwrap_or(&0);
        map
    });
    let node_stats: Vec<Value> = grouped
        .into_iter()
        .map(|(key, (name, seconds, returned, total))| {
            json!({
                "node_key":key,"node_name":name,"sample_count":seconds.len(),
                "median_seconds":percentile(&seconds,0.5),"p90_seconds":percentile(&seconds,0.9),
                "median_days":round6(percentile(&seconds,0.5)/86400.0),
                "p90_days":round6(percentile(&seconds,0.9)/86400.0),
                "returned_count":returned,"first_pass_rate":if total>0 {Some(round6((total-returned) as f64/total as f64))} else {None},
                "critical_path_count":*node_key_to_critical.get(&key).unwrap_or(&0),
            })
        })
        .collect();
    let waits: Vec<Value> = sqlx::query_as::<_, (Uuid, Uuid, String, String, Option<DateTime<Utc>>, DateTime<Utc>, Option<DateTime<Utc>>, Option<String>, Option<String>)>(
        "SELECT w.id,w.instance_id,w.from_node_key,w.target_node_key,w.due_at,w.created_at,
                w.released_at,m.name,COALESCE(NULLIF(w.description,''),NULLIF(i.flow_name,''))
         FROM flow_waits w LEFT JOIN memberships m ON m.id=w.follower_membership_id
         LEFT JOIN flow_instances i ON i.id=w.instance_id
         WHERE w.project_id=$1 AND w.status='waiting' AND w.instance_id=ANY($2)
         ORDER BY w.due_at NULLS LAST,w.created_at LIMIT 100",
    )
    .bind(project)
    .bind(allowed)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|(id, instance_id, from_node, target_node, due, created, released, follower, flow_name)| {
        let now = Utc::now();
        json!({
            "id":id,"instance_id":instance_id,"flow_name":flow_name,"from_node_key":from_node,
            "target_node_key":target_node,"due_at":due,"created_at":created,"released_at":released,
            "follower":follower,"waiting_seconds":(now-created).num_seconds().max(0),
            "waiting_minutes":(now-created).num_seconds().max(0)/60,
            "overdue":due.is_some_and(|due|due<now)
        })
    })
    .collect();
    let tasks: Vec<(String, Option<DateTime<Utc>>, Option<DateTime<Utc>>, String)> = sqlx::query_as(
        "SELECT t.node_name,t.due_at,COALESCE(a.claimed_at,t.completed_at),t.status
         FROM tasks t LEFT JOIN LATERAL (SELECT min(created_at) AS claimed_at FROM task_actions WHERE task_id=t.id AND action='claim') a ON true
         WHERE t.project_id=$1 AND t.instance_id=ANY($2) AND t.status IN ('pending','claimed')
         ORDER BY t.due_at NULLS LAST,t.created_at LIMIT 100",
    )
    .bind(project).bind(allowed)
    .fetch_all(&mut **tx)
    .await?;
    let now = Utc::now();
    let in_flight_tasks: Vec<Value> = tasks
        .into_iter()
        .map(|(name, due, claimed, status)| {
            let wait_from = claimed.unwrap_or(due.unwrap_or(now));
            json!({
                "node_name":name,"status":status,"due_at":due,"claimed_at":claimed,
                "open_seconds":(now - claimed.unwrap_or(now)).num_seconds().max(0),
                "overdue":due.is_some_and(|due| due < now),
                "wait_from":wait_from
            })
        })
        .collect();
    let (pending_count,waiting_count):(i64,i64)=sqlx::query_as("SELECT
      (SELECT count(*) FROM tasks WHERE project_id=$1 AND instance_id=ANY($2) AND status IN ('pending','claimed')),
      (SELECT count(*) FROM flow_waits WHERE project_id=$1 AND instance_id=ANY($2) AND status='waiting')").bind(project).bind(allowed).fetch_one(&mut **tx).await?;
    Ok(json!({
        "nodes":node_stats,"waits":waits,"waiting_count":waiting_count,
        "tasks":in_flight_tasks,"pending_count":pending_count,
        "timeline_instances":timeline_keys,
        "note":"中位数和 P90 仅使用已完成事项；在途等待单列，不混入已完成周期分布。"
    }))
}

// ---------------------------------------------------------------------------
// Rule-based improvement suggestions
// ---------------------------------------------------------------------------

pub(super) async fn suggestions(
    tx: &mut Tx,
    project: Uuid,
    currency: &str,
    query: &CostPeriodQuery,
    include_disposed: bool,
) -> Result<Vec<Value>> {
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let period = resolve_period(tx, project, query, today).await?;
    let lines = load_lines(tx, project, currency).await?;
    let units = load_units(tx, project).await?;
    suggestions_internal(
        tx,
        project,
        currency,
        period.batch.as_ref().map(|batch| batch.id),
        period.compare.as_ref().map(|batch| batch.id),
        include_disposed,
        period.from,
        period.to,
        period.prev_from,
        period.prev_to,
        &lines,
        &units,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn suggestions_internal(
    tx: &mut Tx,
    project: Uuid,
    currency: &str,
    batch_id: Option<Uuid>,
    compare_batch_id: Option<Uuid>,
    include_disposed: bool,
    from: NaiveDate,
    to: NaiveDate,
    prev_from: NaiveDate,
    prev_to: NaiveDate,
    lines: &[CostLine],
    units: &[UnitRow],
) -> Result<Vec<Value>> {
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let summary = summarize(lines, from, to, batch_id);
    let prev_summary = summarize(lines, prev_from, prev_to, compare_batch_id);
    let delivered = delivery_summary(units, from, to, batch_id);
    let prev_delivered = delivery_summary(units, prev_from, prev_to, compare_batch_id);
    let cur_lines: Vec<&CostLine> = lines
        .iter()
        .filter(|line| line_in(line, from, to, batch_id))
        .collect();
    let prev_lines: Vec<&CostLine> = lines
        .iter()
        .filter(|line| line_in(line, prev_from, prev_to, compare_batch_id))
        .collect();
    let mut excluded: HashSet<String> = sqlx::query_as::<_, (String, Option<NaiveDate>)>(
        "SELECT signal_key,defer_until FROM cost_signal_dispositions WHERE project_id=$1 AND state IN ('deferred','rejected')",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .filter_map(|(key, defer_until)| {
        if defer_until.is_none_or(|date| date >= today) {
            Some(key)
        } else {
            None
        }
    })
    .collect();
    if !include_disposed {
        let active: Vec<String> = sqlx::query_scalar(
            "SELECT signal_key FROM cost_improvements WHERE project_id=$1 AND status<>'ended'",
        )
        .bind(project)
        .fetch_all(&mut **tx)
        .await?;
        excluded.extend(active);
    }
    let labor_minutes: i64 = cur_lines
        .iter()
        .filter(|line| line.category == "labor")
        .map(|line| line.quantity.unwrap_or(0.0))
        .sum::<f64>()
        .round() as i64;
    let labor_cost_m: i128 = cur_lines
        .iter()
        .filter(|line| line.category == "labor" && line.status != "unreconciled")
        .filter_map(|line| line.amount_m)
        .sum();
    let avg_hourly = if labor_minutes > 0 && labor_cost_m > 0 {
        Some(amount_f64(labor_cost_m) / (labor_minutes as f64 / 60.0))
    } else {
        None
    };
    let mut items: Vec<Value> = Vec::new();
    let has_comparison = prev_delivered.completed > 0;
    let basis = if has_comparison {
        format!(
            "与上期对照：{} → {}",
            prev_delivered.completed, delivered.completed
        )
    } else {
        "本期观察，未取得同类对照；结论仅用于核查".to_string()
    };

    // 1) Rework concentrated in a named cause.
    let mut rework_cur: BTreeMap<String, (i64, i128, HashSet<Uuid>, i64)> = BTreeMap::new();
    for line in &cur_lines {
        if line.category == "labor" && line.detail["work_kind"].as_str() == Some("rework") {
            let reason = line.detail["rework_reason"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let key = if reason.is_empty() {
                "未注明原因".to_string()
            } else {
                reason
            };
            let entry = rework_cur.entry(key).or_insert((0, 0, HashSet::new(), 0));
            entry.0 += line.quantity.unwrap_or(0.0).round() as i64;
            if let Some(amount) = line.amount_m {
                entry.1 += amount;
            }
            if let Some(record) = line.record_id {
                entry.2.insert(record);
            }
            entry.3 += 1;
        }
    }
    let mut rework_prev: BTreeMap<String, i64> = BTreeMap::new();
    for line in &prev_lines {
        if line.category == "labor" && line.detail["work_kind"].as_str() == Some("rework") {
            let reason = line.detail["rework_reason"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_string();
            let key = if reason.is_empty() {
                "未注明原因".to_string()
            } else {
                reason
            };
            *rework_prev.entry(key).or_default() += line.quantity.unwrap_or(0.0).round() as i64;
        }
    }
    for (reason, (minutes, cost_m, records, entries_count)) in rework_cur {
        if minutes < 30 {
            continue;
        }
        let avoidable_min = ((minutes as f64 / 3.0).round() as i64 - 120).max(0);
        let avoidable_max = ((minutes as f64 / 2.0).round() as i64 - 120).max(0);
        if avoidable_max <= 0 {
            continue;
        }
        let base_minutes = *rework_prev.get(&reason).unwrap_or(&0);
        let signal_key = format!("rework:{}", hash_short(&reason));
        let sample_count = records.len() as i64;
        let title = if reason == "未注明原因" {
            "先减少返工，要求返工时填写原因并补齐常见漏项".to_string()
        } else {
            format!("补齐「{reason}」相关核对，减少首次退回后的返工")
        };
        let summary_text = if base_minutes > 0 {
            format!(
                "本期 {} 条记录因「{}」返工 {} 分钟，较上期 {} 分钟；按可避免三分之一至一半、扣除新增核对 2 小时估算",
                sample_count, reason, minutes, base_minutes
            )
        } else {
            format!(
                "本期 {} 条记录因「{}」返工 {} 分钟；先核实原因，再决定是否在下一批试行",
                sample_count, reason, minutes
            )
        };
        let e_min = round6(avoidable_min as f64 / 60.0);
        let e_max = round6(avoidable_max as f64 / 60.0);
        let value_min = avg_hourly.map(|rate| round6(e_min * rate));
        let value_max = avg_hourly.map(|rate| round6(e_max * rate));
        let priority = value_max.unwrap_or(e_max);
        items.push(json!({
            "signal_key":signal_key,"category":"rework","title":title,"summary":summary_text,
            "sample_count":sample_count,"basis":basis,"scope":if batch_id.is_some(){"本批交付范围内的返工与记录"}else{"最近 28 个完整自然日"},
            "blocking":false,"priority_score":priority,
            "evidence":{
                "reason":reason,"current_rework_minutes":minutes,"base_rework_minutes":base_minutes,
                "current_rework_cost":amount_f64(cost_m),"affected_records":sample_count,
                "rework_entries":entries_count,"record_ids":records.into_iter().collect::<Vec<_>>()
            },
            "assumptions":{"avoidable_ratio_min":0.333333,"avoidable_ratio_max":0.5,"added_review_minutes":120,
                "average_hourly_rate":avg_hourly,"estimate_note":"假设下一批同类需求规模相同；仅给定原因下的估算"},
            "expected_benefit_min":e_min,"expected_benefit_max":e_max,"benefit_unit":"hours",
            "benefit_currency":currency,"estimated_value_min":value_min,"estimated_value_max":value_max,
            "effort":"评审前由产品列出允许、拒绝、混选场景，测试核对预期结果，约增加 2 小时核对",
            "risk":"可能增加准备时间；若遗漏未被发现，会带来新的返工",
            "review_metric":"下一批同类需求的单件总人工、首次通过率，以及上线后 14 天相关缺陷",
            "stop_condition":"新增核对时间超过节省工时，或出现新的遗漏与退回，暂停推广并复查"
        }));
    }

    // 2) Model input tokens per delivered unit surge without cache improvement.
    let cur_input: i64 = cur_lines
        .iter()
        .filter(|line| line.category == "model")
        .map(|line| line.detail["input_tokens"].as_i64().unwrap_or(0))
        .sum();
    let cur_cached: i64 = cur_lines
        .iter()
        .filter(|line| line.category == "model")
        .map(|line| line.detail["cache_hit_input_tokens"].as_i64().unwrap_or(0))
        .sum();
    let cur_model_m: i128 = cur_lines
        .iter()
        .filter(|line| line.category == "model")
        .filter_map(|line| line.amount_m)
        .sum();
    let prev_input: i64 = prev_lines
        .iter()
        .filter(|line| line.category == "model")
        .map(|line| line.detail["input_tokens"].as_i64().unwrap_or(0))
        .sum();
    let prev_cached: i64 = prev_lines
        .iter()
        .filter(|line| line.category == "model")
        .map(|line| line.detail["cache_hit_input_tokens"].as_i64().unwrap_or(0))
        .sum();
    let cur_model_calls = cur_lines
        .iter()
        .filter(|line| line.category == "model")
        .count() as i64;
    if delivered.completed > 0 && prev_delivered.completed > 0 && prev_input > 0 && cur_input > 0 {
        let cur_per = cur_input as f64 / delivered.completed as f64;
        let prev_per = prev_input as f64 / prev_delivered.completed as f64;
        let cur_hit = if cur_input > 0 {
            cur_cached as f64 / cur_input as f64
        } else {
            0.0
        };
        let prev_hit = if prev_input > 0 {
            prev_cached as f64 / prev_input as f64
        } else {
            0.0
        };
        if prev_per > 0.0 && cur_per > prev_per * 1.2 {
            let extra_tokens = (cur_per - prev_per) * delivered.completed as f64;
            let price_per_token = if cur_input > 0 {
                amount_f64(cur_model_m) / cur_input as f64
            } else {
                0.0
            };
            let extra_amount = extra_tokens * price_per_token;
            let e_min = round6(extra_amount * 0.25);
            let e_max = round6(extra_amount * 0.5);
            items.push(json!({
                "signal_key":"agent_input:all","category":"agent_input",
                "title":"限制无关资料和重复读取，试验精简智能体输入",
                "summary":format!("每条{}的模型输入从 {} 增至 {} tokens（约 +{:.0}%），缓存命中率由 {:.1}% 变为 {:.1}%；先核实附件重复、工具输出和模型版本变化。",
                    if batch_id.is_some(){"交付需求"}else{"交付成果"},prev_per.round(),cur_per.round(),(cur_per/prev_per-1.0)*100.0,prev_hit*100.0,cur_hit*100.0),
                "sample_count":cur_model_calls,"basis":basis,"scope":"同一批同类任务与模型版本；先对照调用明细",
                "blocking":false,"priority_score":e_max,
                "evidence":{"current_input_tokens":cur_input,"previous_input_tokens":prev_input,
                    "current_tokens_per_delivery":round6(cur_per),"previous_tokens_per_delivery":round6(prev_per),
                    "current_cache_hit_rate":round6(cur_hit),"previous_cache_hit_rate":round6(prev_hit),
                    "model_call_count":cur_model_calls,"current_model_cost":amount_f64(cur_model_m),
                    "delivered":delivered.completed},
                "assumptions":{"reducible_input_ratio_min":0.25,"reducible_input_ratio_max":0.5,
                    "price_basis":"当前模型费 ÷ 输入 tokens，仅供估算；须按真实计费项核对"},
                "expected_benefit_min":e_min,"expected_benefit_max":e_max,"benefit_unit":"currency",
                "benefit_currency":currency,"estimated_value_min":e_min,"estimated_value_max":e_max,
                "effort":"对同一组需求对照整份资料与相关章节，记录遗漏用例和人工修订分钟数，约一个试验周期",
                "risk":"上下文裁剪可能遗漏必要信息；须保留复杂任务的升级路径并观察遗漏率",
                "review_metric":"每个采纳结果的总投入、遗漏用例数、人工修订时间与首次通过率",
                "stop_condition":"遗漏率上升或每个采纳结果的总投入未下降，停止推广"
            }));
        }
    }

    // 3) Failed, replaced or unwritten model calls.
    let failed_lines: Vec<&CostLine> = cur_lines
        .iter()
        .filter(|line| line.category == "model")
        .filter(|line| {
            matches!(
                line.detail["result_state"].as_str(),
                Some("failed" | "replaced" | "unwritten" | "not_adopted")
            )
        })
        .copied()
        .collect();
    let failed_cost_m: i128 = failed_lines.iter().filter_map(|line| line.amount_m).sum();
    let failed_tokens: i64 = failed_lines
        .iter()
        .map(|line| {
            line.detail["input_tokens"].as_i64().unwrap_or(0)
                + line.detail["output_tokens"].as_i64().unwrap_or(0)
        })
        .sum();
    if !failed_lines.is_empty() && (failed_lines.len() >= 2 || failed_cost_m > 0) {
        let e_min = round6(amount_f64(failed_cost_m) * 0.3);
        let e_max = round6(amount_f64(failed_cost_m) * 0.6);
        items.push(json!({
            "signal_key":"model_failure","category":"agent_input",
            "title":"核对失败重试与人工接管前的调用，调用前校验输入并及时止损",
            "summary":format!("本期有 {} 次失败、被替代或未写回的模型调用，已知消耗 {:.2} {}，涉及 {} tokens。", failed_lines.len(), amount_f64(failed_cost_m), currency, failed_tokens),
            "sample_count":failed_lines.len() as i64,"basis":basis,"scope":"当前范围内失败的模型调用",
            "blocking":false,"priority_score":e_max,
            "evidence":{"failed_calls":failed_lines.len(),"failed_cost":amount_f64(failed_cost_m),"failed_tokens":failed_tokens},
            "assumptions":{"recoverable_ratio_min":0.3,"recoverable_ratio_max":0.6},
            "expected_benefit_min":e_min,"expected_benefit_max":e_max,"benefit_unit":"currency",
            "benefit_currency":currency,"estimated_value_min":e_min,"estimated_value_max":e_max,
            "effort":"调用前校验输入，确定性错误及时交人，结果不明先查回执",
            "risk":"过早升级人工可能增加复核工作量；需观察最终交付成功率与重复写入",
            "review_metric":"最终交付成功率、重复写入次数、人工接管负担",
            "stop_condition":"接管负担上升或重复调用未下降时重新评估"
        }));
    }

    // 4) Storage or network cost growth with a baseline.
    if prev_summary.total_m > 0 {
        let cur_storage: i128 = *summary.categories.get("storage").unwrap_or(&0)
            + *summary.categories.get("network").unwrap_or(&0);
        let prev_storage: i128 = *prev_summary.categories.get("storage").unwrap_or(&0)
            + *prev_summary.categories.get("network").unwrap_or(&0);
        if prev_storage > 0 && cur_storage as f64 > prev_storage as f64 * 1.2 {
            let e_min = round6(amount_f64(cur_storage) * 0.2);
            let e_max = round6(amount_f64(cur_storage) * 0.4);
            items.push(json!({
                "signal_key":"storage_growth","category":"storage",
                "title":"核对存储与计费流量的增长来源，先预览到期和可清理容量",
                "summary":format!("存储与网络费用从上期 {:.2} 增至本期 {:.2} {}；先区分重复临时产物、正式发行和保留策略保护的内容。",
                    amount_f64(prev_storage),amount_f64(cur_storage),currency),
                "sample_count":cur_lines.iter().filter(|line|matches!(line.category.as_str(),"storage"|"network")).count() as i64,
                "basis":basis,"scope":"当前范围内存储、流量与缓存",
                "blocking":false,"priority_score":e_max,
                "evidence":{"current_amount":amount_f64(cur_storage),"previous_amount":amount_f64(prev_storage),
                    "current_lines":cur_lines.iter().filter(|line|matches!(line.category.as_str(),"storage"|"network")).map(|line|line_json(line)).collect::<Vec<_>>()},
                "assumptions":{"releasable_ratio_min":0.2,"releasable_ratio_max":0.4},
                "expected_benefit_min":e_min,"expected_benefit_max":e_max,"benefit_unit":"currency",
                "benefit_currency":currency,"estimated_value_min":e_min,"estimated_value_max":e_max,
                "effort":"维护者核对到期范围与保留策略，再确认后续清理或保留策略变更",
                "risk":"清理可能影响恢复能力、重新构建代价和审计留存",
                "review_metric":"可释放容量、恢复演练结果与下一账期实际账单变化",
                "stop_condition":"账单未降低或恢复验证未通过，停止清理并回退策略"
            }));
        }
    }

    // 4b) Actual resource utilization samples justify a downsize trial;
    // spec ceilings or available capacity are never treated as idle.
    let resource_rows =
        resource_utilization_rows(tx, project, currency, from, to, &cur_lines).await?;
    for row in resource_rows {
        if row["underutilized"] != true || row["observed_enough"] != true {
            continue;
        }
        let resource_ref = row["resource_ref"].as_str().unwrap_or("").to_owned();
        let cost = row["cost"].as_f64().unwrap_or(0.0);
        if cost <= 0.0 {
            continue;
        }
        let avg_cpu = row["avg_cpu"].as_f64().unwrap_or(0.0);
        let avg_memory = row["avg_memory"].as_f64();
        let e_min = row["estimated_saving_min"].as_f64().unwrap_or(0.0);
        let e_max = row["estimated_saving_max"].as_f64().unwrap_or(0.0);
        let signal_key = format!("resource_sampling:{}", hash_short(&resource_ref));
        items.push(json!({
            "signal_key":signal_key,"category":"resource",
            "title":format!("资源 {resource_ref} 采样长期低利用，先按采样试调规格"),
            "summary":format!("资源 {} 的 {} 个采样窗口累计 {} 分钟，平均 CPU {:.0}%{}；同期已知计算费用 {} {}。先按峰谷采样试调规格并观察超时、内存不足与账单，不直接扩容或缩编。",
                resource_ref,row["sample_count"],row["observed_minutes"],avg_cpu*100.0,
                avg_memory.map(|v|format!("、平均内存 {:.0}%",v*100.0)).unwrap_or_default(),
                cost,currency),
            "sample_count":row["sample_count"],"basis":"实际资源利用率采样与同期已知费用对照",
            "scope":format!("资源 {} 的采样窗口；结果不用于个人排名，也不单凭规格上限判断空闲",resource_ref),
            "blocking":false,"priority_score":e_max,
            "evidence":{
                "resource_ref":resource_ref,"resource_kind":row["resource_kind"],
                "sample_count":row["sample_count"],"observed_minutes":row["observed_minutes"],
                "avg_cpu":row["avg_cpu"],"p90_cpu":row["p90_cpu"],"avg_memory":row["avg_memory"],
                "p90_memory":row["p90_memory"],"allocated_cpu":row["allocated_cpu"],
                "allocated_memory_gib":row["allocated_memory_gib"],"cost":cost
            },
            "assumptions":{"downsize_ratio_min":0.2,"downsize_ratio_max":0.4,
                "requires_sampling_validation":true,"note":"账单下降需在样本验证和下一账期核对后才能确认"},
            "expected_benefit_min":e_min,"expected_benefit_max":e_max,"benefit_unit":"currency",
            "benefit_currency":currency,"estimated_value_min":e_min,"estimated_value_max":e_max,
            "effort":"先按峰谷采样试调规格，保留回退，再对比超时、内存不足与下一账期账单",
            "risk":"规格下调可能造成峰值时段超时或内存不足；未采样不等于空闲",
            "review_metric":"关键等待、超时与内存不足次数、资源利用率分布、下一账期实际账单",
            "stop_condition":"出现超时或内存不足，或账单未下降，停止试调并回退"
        }));
    }

    // 5) Critical-path wait simulations from explicit, re-computable nodes.
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT instance_key FROM cost_timeline_nodes n WHERE project_id=$1 GROUP BY instance_key
         HAVING ($2::uuid IS NULL AND (max(finished_at) AT TIME ZONE 'Asia/Shanghai')::date >= $3
             AND (min(started_at) AT TIME ZONE 'Asia/Shanghai')::date <= $4)
             OR ($2::uuid IS NOT NULL AND bool_and(COALESCE(batch_id=$2,
                instance_id IN (SELECT u.instance_id FROM cost_delivery_units u WHERE u.batch_id=$2 AND u.project_id=$1),false)))
         ORDER BY instance_key",
    )
    .bind(project)
    .bind(batch_id)
    .bind(from)
    .bind(to)
    .fetch_all(&mut **tx)
    .await?;
    for key in keys {
        let nodes = timeline_nodes_for(tx, project, &key).await?;
        let baseline = match simulate_nodes(&nodes, &HashMap::new(), true) {
            Ok(value) => value,
            Err(_) => continue,
        };
        for node in nodes.iter().filter(|node| node.reducible_minutes > 0) {
            let mut adjustments = HashMap::new();
            adjustments.insert(node.id, node.reducible_minutes as i64);
            let Ok(adjusted) = simulate_nodes(&nodes, &adjustments, false) else {
                continue;
            };
            let advance_seconds = (baseline.target_finish - adjusted.target_finish)
                .num_seconds()
                .max(0);
            if advance_seconds < 60 {
                continue;
            }
            let advance_minutes = advance_seconds / 60;
            let category = if node.reducible_kind == "response" || node.kind == "review" {
                "review_wait"
            } else if node.kind == "wait" {
                "external"
            } else {
                "resource"
            };
            let signal_key = format!("wait:{}:{}", hash_short(&key), hash_short(&node.node_key));
            let e_hours = round6(advance_minutes as f64 / 60.0);
            let estimated = avg_hourly.map(|rate| round6(e_hours * rate));
            let title = if node.reduction_label.trim().is_empty() {
                format!("先核查「{}」等待对交付的影响", node.name)
            } else {
                node.reduction_label.clone()
            };
            let basis_text =
                "按原节点依赖和事件重算：保持其他依赖不变，单项调整后的最早放行时间".to_string();
            items.push(json!({
                "signal_key":signal_key,"category":category,"title":title,
                "summary":format!("实例 {} 的终止关口预计可由 {} 提前至 {}，最多提前 {} 分钟。{}",
                    key,baseline.target_finish,adjusted.target_finish,advance_minutes,
                    if category=="review_wait" {"先查看同批其他提测记录，再判断是否试行轮值或提前准备。"} else {"先确认等待是否真的位于关键路径，再决定错峰或扩容。"}),
                "sample_count":1,"basis":basis_text,"scope":format!("单个流程实例 {}；不能据此直接建议长期扩容或缩编",key),
                "blocking":true,"priority_score":estimated.unwrap_or(e_hours),
                "evidence":{"instance_key":key,"node_id":node.id,"node_key":node.node_key,"node_name":node.name,
                    "current_finish":baseline.target_finish,"simulated_finish":adjusted.target_finish,
                    "advance_minutes":advance_minutes,"reducible_minutes":node.reducible_minutes,
                    "reducible_kind":node.reducible_kind,"critical_path":adjusted.critical_path,
                    "critical_path_names":adjusted.critical_path.iter().filter_map(|id|nodes.iter().find(|n|n.id==*id).map(|n|n.name.clone())).collect::<Vec<_>>()},
                "assumptions":{"only_single_instance":true,"other_dependencies_unchanged":true,
                    "simulation_is_upper_bound":true},
                "expected_benefit_min":e_hours,"expected_benefit_max":e_hours,"benefit_unit":"hours",
                "benefit_currency":currency,"estimated_value_min":estimated,"estimated_value_max":estimated,
                "effort":if category=="review_wait"{"梳理评审响应分布与资格人，先试行轮值或提前取出材料"}else{"先错峰或按实际采样试调，不直接扩容"},
                "risk":"单次事件可能受外部窗口影响；模拟仅为给定条件下的上限",
                "review_metric":"同类实例最早提测时间、关键路径等待中位数、超时与退回率",
                "stop_condition":"调整未改变关键路径或引入新的等待/质量问题，停止推广"
            }));
        }
    }

    items.retain(|item| {
        !item["signal_key"]
            .as_str()
            .is_some_and(|key| excluded.contains(key))
    });
    items.sort_by(|a, b| {
        let blocking = (b["blocking"].as_bool().unwrap_or(false) as i64)
            .cmp(&(a["blocking"].as_bool().unwrap_or(false) as i64));
        if blocking != Ordering::Equal {
            return blocking;
        }
        b["priority_score"]
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&a["priority_score"].as_f64().unwrap_or(0.0))
            .unwrap_or(Ordering::Equal)
            .then_with(|| {
                a["signal_key"]
                    .as_str()
                    .unwrap_or("")
                    .cmp(b["signal_key"].as_str().unwrap_or(""))
            })
    });
    Ok(items)
}

// ---------------------------------------------------------------------------
// Lightweight reminder feed for the portfolio page / inbox consumers
// ---------------------------------------------------------------------------

pub(super) async fn reminders(tx: &mut Tx, member: Uuid, admin_like: bool) -> Result<Value> {
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let improvements: Vec<(
        Uuid,
        Uuid,
        String,
        String,
        String,
        Option<NaiveDate>,
        Option<String>,
    )> = sqlx::query_as(
        "SELECT i.id,i.project_id,p.name,i.title,i.status,i.review_date,om.name
         FROM cost_improvements i
         JOIN projects p ON p.id=i.project_id
         LEFT JOIN memberships om ON om.id=i.owner_membership_id
         WHERE i.status IN ('trial','review')
           AND ($2::bool OR i.owner_membership_id=$1
             OR (i.owner_membership_id IS NULL AND EXISTS(
               SELECT 1 FROM project_members pm WHERE pm.project_id=i.project_id
                 AND pm.membership_id=$1 AND pm.role='owner')))
         ORDER BY i.review_date NULLS LAST,i.updated_at DESC LIMIT 50",
    )
    .bind(member)
    .bind(admin_like)
    .fetch_all(&mut **tx)
    .await?;
    let improvement_rows: Vec<Value> = improvements
        .into_iter()
        .map(|(id, project_id, project_name, title, status, review_date, owner_name)| {
            let due_state = match review_date {
                Some(date) if date < today => "overdue",
                Some(date) if date <= today + Duration::days(7) => "due_soon",
                Some(_) => "upcoming",
                None => "unscheduled",
            };
            json!({
                "id":id,"project_id":project_id,"project_name":project_name,"title":title,
                "status":status,"review_date":review_date,"owner_name":owner_name,"due_state":due_state
            })
        })
        .collect();
    let waits: Vec<(Uuid, Uuid, String, String, String, String, String, Option<DateTime<Utc>>, Option<String>, bool)> = sqlx::query_as(
        "SELECT w.id,w.project_id,p.name,w.from_node_key,w.target_node_key,w.kind,COALESCE(w.description,''),
                w.due_at,m.name,w.due_at<now()
         FROM flow_waits w JOIN projects p ON p.id=w.project_id
         LEFT JOIN memberships m ON m.id=w.follower_membership_id
         WHERE w.status='waiting' AND w.due_at IS NOT NULL AND w.due_at<=now()+interval '24 hours'
           AND ($2::bool OR EXISTS(SELECT 1 FROM project_members pm WHERE pm.project_id=p.id AND pm.membership_id=$1))
         ORDER BY w.due_at,w.id LIMIT 50",
    )
    .bind(member)
    .bind(admin_like)
    .fetch_all(&mut **tx)
    .await?;
    let wait_rows: Vec<Value> = waits
        .into_iter()
        .map(
            |(
                id,
                project_id,
                project_name,
                from_node,
                target_node,
                kind,
                description,
                due_at,
                follower,
                overdue,
            )| {
                json!({
                    "id":id,"project_id":project_id,"project_name":project_name,
                    "from_node_key":from_node,"target_node_key":target_node,"kind":kind,
                    "description":description,"due_at":due_at,"follower":follower,"overdue":overdue
                })
            },
        )
        .collect();
    let overdue_reviews = improvement_rows
        .iter()
        .filter(|item| item["due_state"] == "overdue")
        .count();
    let due_soon_reviews = improvement_rows
        .iter()
        .filter(|item| item["due_state"] == "due_soon")
        .count();
    Ok(json!({
        "generated_at":Utc::now(),
        "improvements":improvement_rows,"waits":wait_rows,
        "counts":{
            "improvements":improvement_rows.len(),
            "overdue_reviews":overdue_reviews,"due_soon_reviews":due_soon_reviews,
            "overdue_waits":wait_rows.iter().filter(|item|item["overdue"]==true).count(),
            "waits":wait_rows.len()
        }
    }))
}

// ---------------------------------------------------------------------------
// Resource utilization sampling and downsize signal
// ---------------------------------------------------------------------------

#[derive(FromRow, Clone)]
struct ResourceSampleRow {
    resource_kind: String,
    resource_ref: String,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    cpu_cores: Option<f64>,
    memory_gib: Option<f64>,
    gpu_count: Option<f64>,
    cpu_utilization: Option<f64>,
    memory_utilization: Option<f64>,
    gpu_utilization: Option<f64>,
}

fn percentile_f64(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

async fn resource_utilization_rows(
    tx: &mut Tx,
    project: Uuid,
    currency: &str,
    from: NaiveDate,
    to: NaiveDate,
    lines: &[&CostLine],
) -> Result<Vec<Value>> {
    let samples: Vec<ResourceSampleRow> = sqlx::query_as(
        "SELECT resource_kind,resource_ref,window_start,window_end,
                cpu_cores::float8 AS cpu_cores,memory_gib::float8 AS memory_gib,gpu_count::float8 AS gpu_count,
                cpu_utilization::float8 AS cpu_utilization,memory_utilization::float8 AS memory_utilization,
                gpu_utilization::float8 AS gpu_utilization
         FROM cost_resource_samples WHERE project_id=$1 ORDER BY resource_ref,window_start",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    let mut groups: BTreeMap<String, Vec<ResourceSampleRow>> = BTreeMap::new();
    for sample in samples {
        let start = shanghai_date(sample.window_start);
        let end = shanghai_date(sample.window_end);
        if end < from || start > to {
            continue;
        }
        groups
            .entry(sample.resource_ref.clone())
            .or_default()
            .push(sample);
    }
    let mut rows = Vec::new();
    for (resource_ref, samples) in groups {
        let cpu: Vec<f64> = samples
            .iter()
            .filter_map(|sample| sample.cpu_utilization)
            .collect();
        let memory: Vec<f64> = samples
            .iter()
            .filter_map(|sample| sample.memory_utilization)
            .collect();
        let gpu: Vec<f64> = samples
            .iter()
            .filter_map(|sample| sample.gpu_utilization)
            .collect();
        let avg = |values: &[f64]| {
            if values.is_empty() {
                None
            } else {
                Some(round6(values.iter().sum::<f64>() / values.len() as f64))
            }
        };
        let observed_minutes: i64 = samples
            .iter()
            .map(|sample| {
                (sample.window_end - sample.window_start)
                    .num_seconds()
                    .max(0)
                    / 60
            })
            .sum();
        let cost_m: i128 = lines
            .iter()
            .filter(|line| line.category == "compute")
            .filter(|line| {
                line.occurred_at.is_some_and(|at| {
                    let date = shanghai_date(at);
                    date >= from && date <= to
                })
            })
            .filter(|line| {
                ["pool_id", "resource_ref", "resource_id"]
                    .iter()
                    .any(|key| line.detail[*key].as_str() == Some(resource_ref.as_str()))
            })
            .filter_map(|line| line.amount_m)
            .sum();
        let avg_cpu = avg(&cpu);
        let avg_memory = avg(&memory);
        let observed = samples.len() >= 2 && observed_minutes >= 60;
        let underutilized = observed
            && avg_cpu.is_some_and(|value| value < 0.30)
            && avg_memory.is_none_or(|value| value < 0.40);
        let allocated_cpu = samples
            .iter()
            .filter_map(|sample| sample.cpu_cores)
            .fold(None, |acc: Option<f64>, value| {
                Some(acc.map_or(value, |old| old.max(value)))
            });
        let allocated_memory = samples
            .iter()
            .filter_map(|sample| sample.memory_gib)
            .fold(None, |acc: Option<f64>, value| {
                Some(acc.map_or(value, |old| old.max(value)))
            });
        let recommendation = if underutilized {
            "采样窗口显示长期低利用：按峰谷采样试调规格并观察超时/内存不足，再比较账单，不直接扩容或缩编。"
        } else if !observed {
            "采样不足：至少需要两个窗口、累计 60 分钟及可用指标后才能判断低利用。"
        } else {
            "当前采样未见持续低利用；仍需结合峰值依赖、超时和实际账单判断。"
        };
        rows.push(json!({
            "resource_ref":resource_ref,"resource_kind":samples[0].resource_kind,
            "sample_count":samples.len() as i64,"observed_minutes":observed_minutes,
            "avg_cpu":avg_cpu,"p90_cpu":if cpu.is_empty(){Value::Null}else{json!(round6(percentile_f64(&cpu,0.9)))},
            "avg_memory":avg_memory,"p90_memory":if memory.is_empty(){Value::Null}else{json!(round6(percentile_f64(&memory,0.9)))},
            "avg_gpu":avg(&gpu),"p90_gpu":if gpu.is_empty(){Value::Null}else{json!(round6(percentile_f64(&gpu,0.9)))},
            "allocated_cpu":allocated_cpu,"allocated_memory_gib":allocated_memory,
            "cost":amount_f64(cost_m),"currency":currency,
            "underutilized":underutilized,"observed_enough":observed,
            "recommendation":recommendation,
            "estimated_saving_min":if underutilized && cost_m>0 {Some(round6(amount_f64(cost_m)*0.2))}else{None},
            "estimated_saving_max":if underutilized && cost_m>0 {Some(round6(amount_f64(cost_m)*0.4))}else{None},
            "note":"利用率只基于导入的实际采样；规格上限或可用容量不直接解释为空闲。"
        }));
    }
    rows.sort_by(|a, b| {
        b["underutilized"]
            .as_bool()
            .unwrap_or(false)
            .cmp(&a["underutilized"].as_bool().unwrap_or(false))
            .then_with(|| {
                b["cost"]
                    .as_f64()
                    .unwrap_or(0.0)
                    .partial_cmp(&a["cost"].as_f64().unwrap_or(0.0))
                    .unwrap_or(Ordering::Equal)
            })
    });
    Ok(rows)
}

pub(super) async fn resource_utilization(
    tx: &mut Tx,
    project: Uuid,
    query: &CostPeriodQuery,
) -> Result<Value> {
    let currency = super::effective_currency(tx, project, query.currency.as_deref()).await?;
    let today: NaiveDate = sqlx::query_scalar("SELECT (now() AT TIME ZONE 'Asia/Shanghai')::date")
        .fetch_one(&mut **tx)
        .await?;
    let period = resolve_period(tx, project, query, today).await?;
    let lines = load_lines(tx, project, &currency).await?;
    let refs: Vec<&CostLine> = lines.iter().collect();
    let rows =
        resource_utilization_rows(tx, project, &currency, period.from, period.to, &refs).await?;
    let sample_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM cost_resource_samples WHERE project_id=$1")
            .bind(project)
            .fetch_one(&mut **tx)
            .await?;
    let underutilized_count = rows
        .iter()
        .filter(|row| row["underutilized"] == true)
        .count();
    Ok(json!({
        "currency":currency,"from":period.from,"to":period.to,"sample_count":sample_count,
        "underutilized_count":underutilized_count,"resources":rows,
        "note":"规格上限只说明可用容量；判断空闲必须使用利用率采样和计费依据。"
    }))
}
