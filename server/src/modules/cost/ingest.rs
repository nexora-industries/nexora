use super::*;
use std::collections::HashSet;

fn payload_hash(body: &Value) -> String {
    let text = serde_json::to_string(body).unwrap_or_default();
    let digest = Sha256::digest(text.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn normalize_detail(value: Option<&Value>) -> Result<Value> {
    match value {
        None | Some(Value::Null) => Ok(json!({})),
        Some(Value::Object(_)) => Ok(value.cloned().unwrap_or_else(|| json!({}))),
        _ => Err(bad("费用明细 detail 应为对象")),
    }
}

fn require_positive_amount(value: f64, message: &'static str) -> Result<f64> {
    if value < 0.0 {
        Err(bad(message))
    } else {
        Ok(round6(value))
    }
}

async fn check_project_record(tx: &mut Tx, project: Uuid, record_id: Option<Uuid>) -> Result<()> {
    if let Some(record_id) = record_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM records WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL)",
        )
        .bind(project)
        .bind(record_id)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "记录不存在"));
        }
    }
    Ok(())
}

async fn check_project_batch(tx: &mut Tx, project: Uuid, batch_id: Option<Uuid>) -> Result<()> {
    if let Some(batch_id) = batch_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM cost_batches WHERE project_id=$1 AND id=$2)",
        )
        .bind(project)
        .bind(batch_id)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "交付批次不存在",
            ));
        }
    }
    Ok(())
}

async fn check_project_instance(
    tx: &mut Tx,
    project: Uuid,
    instance_id: Option<Uuid>,
) -> Result<()> {
    if let Some(instance_id) = instance_id {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM flow_instances WHERE project_id=$1 AND id=$2)",
        )
        .bind(project)
        .bind(instance_id)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "流程实例不存在",
            ));
        }
    }
    Ok(())
}

async fn model_price_for(
    tx: &mut Tx,
    model_id: Uuid,
    at: DateTime<Utc>,
) -> Result<Option<(f64, f64, f64, String, Uuid, DateTime<Utc>)>> {
    Ok(sqlx::query_as(
        "SELECT input_price::float8,cache_hit_input_price::float8,output_price::float8,currency,
                id,effective_from
         FROM model_prices
         WHERE model_id=$1 AND effective_from<=$2
           AND (start_time IS NULL
             OR (start_time<=end_time
                 AND ($2 AT TIME ZONE 'Asia/Shanghai')::time>=start_time
                 AND ($2 AT TIME ZONE 'Asia/Shanghai')::time<end_time)
             OR (start_time>end_time
                 AND (($2 AT TIME ZONE 'Asia/Shanghai')::time>=start_time
                   OR ($2 AT TIME ZONE 'Asia/Shanghai')::time<end_time)))
           AND (weekdays::int & (1 << (EXTRACT(ISODOW FROM ($2 AT TIME ZONE 'Asia/Shanghai'))::int - 1))) <> 0
           AND (day_types::int & (
             CASE
               WHEN EXISTS(SELECT 1 FROM calendar_days h
                 WHERE h.date=($2 AT TIME ZONE 'Asia/Shanghai')::date AND h.day_type='holiday') THEN 4
               WHEN EXISTS(SELECT 1 FROM calendar_days h
                 WHERE h.date=($2 AT TIME ZONE 'Asia/Shanghai')::date AND h.day_type='workday') THEN 8
               WHEN EXTRACT(ISODOW FROM ($2 AT TIME ZONE 'Asia/Shanghai'))::int IN (6,7) THEN 2
               ELSE 1
             END
           )) <> 0
         ORDER BY effective_from DESC,(start_time IS NOT NULL) DESC,created_at DESC
         LIMIT 1",
    )
    .bind(model_id)
    .bind(at)
    .fetch_optional(&mut **tx)
    .await?)
}

fn model_amount(
    input: f64,
    cached: f64,
    output: f64,
    input_price: f64,
    cached_price: f64,
    output_price: f64,
) -> f64 {
    let cached = cached.clamp(0.0, input);
    round6(
        (input - cached) / 1_000_000.0 * input_price
            + cached / 1_000_000.0 * cached_price
            + output / 1_000_000.0 * output_price,
    )
}

async fn affected_projects_for_entry(tx: &mut Tx, project: Uuid) -> Result<()> {
    let _ = (tx, project);
    Ok(())
}

fn valid_status(value: &str) -> bool {
    matches!(
        value,
        "verified" | "usage" | "estimated" | "unreconciled" | "free"
    )
}

// ---------------------------------------------------------------------------
// Cost entry insert and import
// ---------------------------------------------------------------------------

pub(super) async fn insert_entry(
    tx: &mut Tx,
    project: Uuid,
    member: Uuid,
    body: &Value,
    single: bool,
) -> Result<Value> {
    let category = required_string(body, "category", "请选择费用类别")?;
    if !matches!(
        category.as_str(),
        "model" | "compute" | "storage" | "network" | "other"
    ) {
        return Err(bad(
            "费用类别应为 model、compute、storage、network 或 other",
        ));
    }
    let description = string_field(body, "description").unwrap_or_default();
    let source_system = string_field(body, "source_system").unwrap_or_else(|| {
        if single {
            "manual".into()
        } else {
            "import".into()
        }
    });
    if source_system.chars().count() > 80 {
        return Err(bad("来源系统名称过长"));
    }
    let source_line_id = string_field(body, "source_line_id");
    let currency =
        super::effective_currency(tx, project, body.get("currency").and_then(Value::as_str))
            .await?;
    let occurred_at =
        parse_datetime(body.get("occurred_at"), "发生时间格式不正确")?.unwrap_or_else(Utc::now);
    let service_start_at = parse_datetime(body.get("service_start_at"), "计费开始时间格式不正确")?;
    let service_end_at = parse_datetime(body.get("service_end_at"), "计费结束时间格式不正确")?;
    if let (Some(start), Some(end)) = (service_start_at, service_end_at)
        && end < start
    {
        return Err(bad("计费结束时间不能早于开始时间"));
    }
    let quantity = json_number(body.get("quantity"))?;
    if quantity.is_some_and(|value| value < 0.0) {
        return Err(bad("数量不能为负数"));
    }
    let unit = string_field(body, "unit").unwrap_or_else(|| match category.as_str() {
        "model" => "tokens".into(),
        "compute" | "storage" | "network" => "小时".into(),
        _ => "次".into(),
    });
    let unit_price = json_number(body.get("unit_price"))?;
    if unit_price.is_some_and(|value| value < 0.0) {
        return Err(bad("单价不能为负数"));
    }
    let mut detail = normalize_detail(body.get("detail"))?;
    if let Some(object) = detail.as_object_mut() {
        object.retain(|k, _| !k.starts_with("attribution"));
    }
    if category == "model" {
        for key in [
            "input_tokens",
            "cache_hit_input_tokens",
            "output_tokens",
            "model_id",
            "model_name",
            "purpose",
            "usage_source",
            "result_state",
            "run_id",
            "step_no",
            "call_id",
            "input_unit_price",
            "cache_hit_input_unit_price",
            "output_unit_price",
        ] {
            if let Some(value) = body.get(key) {
                detail[key] = value.clone();
            }
        }
        for key in ["input_tokens", "cache_hit_input_tokens", "output_tokens"] {
            if let Some(value) = detail.get(key).and_then(Value::as_f64)
                && (value < 0.0 || value.fract() != 0.0)
            {
                return Err(bad("token 数应为非负整数"));
            }
        }
        if let Some(cached) = detail["cache_hit_input_tokens"].as_f64()
            && let Some(input) = detail["input_tokens"].as_f64()
            && cached > input
        {
            return Err(bad("命中输入不能超过总输入"));
        }
    }
    let explicit_status = string_field(body, "status");
    let mut amount = json_number(body.get("amount"))?;
    let mut status = explicit_status.clone().unwrap_or_else(|| {
        if amount.is_some() {
            "estimated".into()
        } else {
            "unreconciled".into()
        }
    });
    if !valid_status(&status) {
        return Err(bad("费用确认状态不正确"));
    }
    if let Some(value) = amount {
        amount = Some(require_positive_amount(value, "费用金额不能为负数")?);
        if status == "free" && value != 0.0 {
            return Err(bad("已确认免费的费用金额必须为零"));
        }
    }
    if amount.is_none() && category == "model" && status != "free" {
        let model_id = uuid_field(&detail, "model_id")?;
        let mut prices: Option<(f64, f64, f64, String, Value)> = None;
        let manual = (
            detail.get("input_unit_price").and_then(Value::as_f64),
            detail
                .get("cache_hit_input_unit_price")
                .and_then(Value::as_f64),
            detail.get("output_unit_price").and_then(Value::as_f64),
        );
        if let (Some(input_price), Some(cached_price), Some(output_price)) = manual {
            prices = Some((
                input_price,
                cached_price,
                output_price,
                currency.clone(),
                json!({"input_unit_price":input_price,"cache_hit_input_unit_price":cached_price,
                       "output_unit_price":output_price,"price_source":"import_snapshot"}),
            ));
        } else if let Some(model_id) = model_id
            && let Some((
                input_price,
                cached_price,
                output_price,
                price_currency,
                price_id,
                effective_from,
            )) = model_price_for(tx, model_id, occurred_at).await?
        {
            prices = Some((
                input_price,
                cached_price,
                output_price,
                price_currency,
                json!({
                    "model_price_id":price_id,"model_price_effective_from":effective_from,
                    "input_unit_price":input_price,"cache_hit_input_unit_price":cached_price,
                    "output_unit_price":output_price,"price_source":"model_prices_at_occurrence"
                }),
            ));
        }
        if let Some((input_price, cached_price, output_price, price_currency, snapshot)) = prices {
            let input = detail["input_tokens"].as_f64().unwrap_or(0.0);
            let cached = detail["cache_hit_input_tokens"].as_f64().unwrap_or(0.0);
            let output = detail["output_tokens"].as_f64().unwrap_or(0.0);
            if input <= 0.0 && output <= 0.0 {
                return Err(bad("模型费用缺少有效 token 用量"));
            }
            amount = Some(model_amount(
                input,
                cached,
                output,
                input_price,
                cached_price,
                output_price,
            ));
            if body.get("currency").is_none() {
                detail["currency"] = json!(price_currency);
            }
            detail["pricing_snapshot"] = snapshot;
            if explicit_status.is_none() {
                status = if detail["usage_source"].as_str() == Some("estimated") {
                    "estimated".into()
                } else {
                    "usage".into()
                };
            }
        } else {
            detail["missing_price"] = json!(true);
            status = "unreconciled".into();
        }
    }
    if amount.is_none() && status == "free" {
        amount = Some(0.0);
    }
    if amount.is_none()
        && let (Some(qty), Some(price)) = (quantity, unit_price)
    {
        amount = Some(round6(qty * price));
        if explicit_status.is_none() {
            status = "estimated".into();
        }
    }
    if amount.is_none() && explicit_status.is_none() {
        status = "unreconciled".into();
    } else if amount.is_none() && explicit_status.is_some() && status != "free" {
        // A caller may explicitly import "待核对"; missing amount stays NULL
        // and never becomes an invented zero.
        status = "unreconciled".into();
    }
    let record_id = uuid_field(body, "record_id")?;
    let batch_id = uuid_field(body, "batch_id")?;
    let instance_id = uuid_field(body, "instance_id")?;
    check_project_record(tx, project, record_id).await?;
    check_project_batch(tx, project, batch_id).await?;
    check_project_instance(tx, project, instance_id).await?;
    let payload_hash_value = payload_hash(body);
    if let Some(line_id) = &source_line_id {
        let existing: Option<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
            "SELECT id,payload_hash,superseded_by_id FROM cost_entries WHERE tenant_id=current_tenant()
             AND source_system=$1 AND source_line_id=$2",
        )
        .bind(&source_system)
        .bind(line_id)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some((id, existing_hash, superseded_by)) = existing {
            if existing_hash == payload_hash_value && superseded_by.is_none() {
                return Ok(
                    json!({"inserted":false,"duplicate":true,"conflict":false,"entry_id":id}),
                );
            }
            if superseded_by.is_none() {
                sqlx::query(
                    "UPDATE cost_entries SET status='unreconciled',updated_at=now() WHERE id=$1",
                )
                .bind(id)
                .execute(&mut **tx)
                .await?;
                let conflict_id: Uuid = sqlx::query_scalar(
                    "INSERT INTO cost_ingest_conflicts(tenant_id,project_id,source_system,source_line_id,existing_entry_id,payload,payload_hash)
                     VALUES(current_tenant(),$1,$2,$3,$4,$5,$6) RETURNING id",
                )
                .bind(project)
                .bind(&source_system)
                .bind(line_id)
                .bind(id)
                .bind(body)
                .bind(&payload_hash_value)
                .fetch_one(&mut **tx)
                .await?;
                return Ok(json!({
                    "inserted":false,"duplicate":false,"conflict":true,"entry_id":id,"conflict_id":conflict_id,
                    "message":"同一来源行标识出现不同金额或用量，已进入待核对，不重复计费"
                }));
            }
        }
    }
    let replaces = uuid_field(body, "replaces_entry_id")?;
    if let Some(replaces) = replaces {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM cost_entries WHERE project_id=$1 AND id=$2 AND superseded_by_id IS NULL)",
        )
        .bind(project)
        .bind(replaces)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "被替代的费用行不存在或已替代",
            ));
        }
    }
    let detail_json = detail;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_entries(tenant_id,project_id,category,source_system,source_line_id,description,
           occurred_at,service_start_at,service_end_at,quantity,unit,unit_price,currency,amount,status,detail,
           record_id,batch_id,instance_id,task_id,node_key,round,supersedes_id,payload_hash,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9::numeric,$10,$11::numeric,$12,$13::numeric,$14,$15,
           $16,$17,$18,$19,$20,$21,$22,$23,$24) RETURNING id",
    )
    .bind(project)
    .bind(&category)
    .bind(&source_system)
    .bind(&source_line_id)
    .bind(&description)
    .bind(occurred_at)
    .bind(service_start_at)
    .bind(service_end_at)
    .bind(quantity.map(|value| value.to_string()))
    .bind(&unit)
    .bind(unit_price.map(|value| value.to_string()))
    .bind(&currency)
    .bind(amount.map(|value| value.to_string()))
    .bind(&status)
    .bind(&detail_json)
    .bind(record_id)
    .bind(batch_id)
    .bind(instance_id)
    .bind(uuid_field(body, "task_id")?)
    .bind(string_field(body, "node_key"))
    .bind(body.get("round").and_then(Value::as_i64).map(|value| value as i32))
    .bind(replaces)
    .bind(&payload_hash_value)
    .bind(member)
    .fetch_one(&mut **tx)
    .await?;
    if let Some(replaces) = replaces {
        sqlx::query("UPDATE cost_entries SET superseded_by_id=$2,updated_at=now() WHERE id=$1")
            .bind(replaces)
            .bind(id)
            .execute(&mut **tx)
            .await?;
    }
    Ok(json!({
        "inserted":true,"duplicate":false,"conflict":false,"entry_id":id,
        "category":category,"status":status,"amount":amount,"currency":currency,
        "missing_price":amount.is_none(),"single":single
    }))
}

// ---------------------------------------------------------------------------
// Shared cost allocation (largest remainder, stable tie-break by project id)
// ---------------------------------------------------------------------------

fn largest_remainder(total_m: i128, targets: &[(Uuid, i128)]) -> Vec<i128> {
    let sum_weight: i128 = targets.iter().map(|(_, weight)| *weight).sum();
    if sum_weight <= 0 || total_m < 0 {
        return vec![0; targets.len()];
    }
    let mut result = Vec::with_capacity(targets.len());
    let mut remainders: Vec<(i128, Uuid, usize)> = Vec::with_capacity(targets.len());
    let mut allocated = 0_i128;
    for (index, (target, weight)) in targets.iter().enumerate() {
        let numerator = total_m * *weight;
        let base = numerator / sum_weight;
        let remainder = numerator % sum_weight;
        result.push(base);
        allocated += base;
        remainders.push((remainder, *target, index));
    }
    let mut leftover = total_m - allocated;
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut cursor = 0;
    while leftover > 0 && !remainders.is_empty() {
        let (_, _, index) = remainders[cursor % remainders.len()];
        result[index] += 1;
        leftover -= 1;
        cursor += 1;
    }
    result
}

pub(super) async fn allocate_entry(
    tx: &mut Tx,
    project: Uuid,
    entry_id: Uuid,
    member: Uuid,
    body: &Value,
) -> Result<Value> {
    let entry: Option<(String, Option<f64>, String, bool, Option<Uuid>)> = sqlx::query_as(
        "SELECT currency,amount::float8,status,allocated,superseded_by_id FROM cost_entries
         WHERE tenant_id=current_tenant() AND project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(entry_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((currency, amount, status, allocated, superseded_by)) = entry else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "费用行不存在",
        ));
    };
    if superseded_by.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "entry_superseded",
            "该费用行已被更正版本替代",
        ));
    }
    if allocated {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "already_allocated",
            "该费用行已经分摊，不可重复分摊",
        ));
    }
    if status == "unreconciled" || amount.is_none() {
        return Err(bad("待核对或缺少金额的费用不能用于分摊"));
    }
    let total_m = micros(amount.unwrap()).ok_or_else(|| bad("金额格式不正确"))?;
    if total_m <= 0 {
        return Err(bad("待分摊的共享费用必须大于零"));
    }
    let items = body
        .get("allocations")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("请提供 allocations 目标数组"))?;
    if items.len() < 2 || items.len() > 100 {
        return Err(bad("共享费用至少分摊到两个目标，最多 100 个"));
    }
    let basis = string_field(body, "basis").unwrap_or_default();
    let rule_version = string_field(body, "rule_version").unwrap_or_else(|| "v1".into());
    if rule_version.chars().count() > 60 || basis.chars().count() > 400 {
        return Err(bad("分摊依据或规则版本过长"));
    }
    let mut targets: Vec<(Uuid, i128)> = Vec::new();
    let mut meta: Vec<(Option<Uuid>, Option<Uuid>)> = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        let target_project =
            uuid_field(item, "project_id")?.ok_or_else(|| bad("分摊目标缺少项目"))?;
        if !seen.insert(target_project) {
            return Err(bad("同一费用不能重复分摊到同一项目"));
        }
        let weight = json_number(item.get("weight"))?.ok_or_else(|| bad("分摊目标缺少权重"))?;
        if weight <= 0.0 {
            return Err(bad("分摊权重必须大于零"));
        }
        let weight_m = micros(weight).unwrap_or(0);
        if weight_m <= 0 {
            return Err(bad("分摊权重过小"));
        }
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id=$1 AND archived=false)",
        )
        .bind(target_project)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "分摊目标项目不存在",
            ));
        }
        let batch_id = uuid_field(item, "batch_id")?;
        let record_id = uuid_field(item, "record_id")?;
        check_project_batch(tx, target_project, batch_id).await?;
        check_project_record(tx, target_project, record_id).await?;
        targets.push((target_project, weight_m));
        meta.push((batch_id, record_id));
    }
    let amounts = largest_remainder(total_m, &targets);
    let mut rows = Vec::new();
    for (((target_project, weight_m), (batch_id, record_id)), share_m) in targets
        .into_iter()
        .zip(meta.into_iter())
        .zip(amounts.into_iter())
    {
        let share = amount_f64(share_m);
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO cost_allocations(tenant_id,entry_id,project_id,batch_id,record_id,weight,amount,currency,
               basis,rule_version,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5::numeric,$6::numeric,$7,$8,$9,$10) RETURNING id",
        )
        .bind(entry_id)
        .bind(target_project)
        .bind(batch_id)
        .bind(record_id)
        .bind(amount_f64(weight_m).to_string())
        .bind(share.to_string())
        .bind(&currency)
        .bind(&basis)
        .bind(&rule_version)
        .bind(member)
        .fetch_one(&mut **tx)
        .await?;
        rows.push(json!({
            "id":id,"project_id":target_project,"batch_id":batch_id,"record_id":record_id,
            "weight":amount_f64(weight_m),"amount":share,"currency":currency
        }));
    }
    sqlx::query("UPDATE cost_entries SET allocated=true,updated_at=now() WHERE id=$1")
        .bind(entry_id)
        .execute(&mut **tx)
        .await?;
    Ok(json!({
        "entry_id":entry_id,"src_currency":currency,"allocations":rows,
        "unallocated":0.0,"rule_version":rule_version,
        "note":"分摊金额采用最大余数法，尾差按稳定目标 ID 排序；项目视图只返回各自获权份额。"
    }))
}

fn amount_f64(value: i128) -> f64 {
    round6(value as f64 / 1_000_000.0)
}

fn micros(value: f64) -> Option<i128> {
    let scaled = value * 1_000_000.0;
    if scaled.is_finite() {
        Some(scaled.round() as i128)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Plan-derived delivery units and manual unit registration
// ---------------------------------------------------------------------------

pub(super) async fn sync_plan_units(
    tx: &mut Tx,
    loaded: &Loaded,
    batch_id: Uuid,
    version: Option<&str>,
) -> Result<Value> {
    let project = loaded.row.id;
    let stage: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT stage_item_id FROM cost_batches WHERE project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(batch_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(stage) = stage else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "交付批次不存在",
        ));
    };
    let Some(stage_id) = stage else {
        return Err(bad("该批次未关联计划阶段，无法从计划清单同步交付成果"));
    };
    // Only replace derived rows. Never overwrite manual or imported units.
    let batches = crate::modules::delivery::batches(tx, loaded).await?;
    let stage = batches.into_iter().find(|d| d.stage_id == stage_id);
    if stage.as_ref().is_some_and(|s| s.partial) {
        return Err(bad("当前只能查看部分交付项，无法同步整个批次"));
    }
    let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM plan_items WHERE project_id=$1 AND id=$2 AND removed_at IS NULL)").bind(project).bind(stage_id).fetch_one(&mut **tx).await?;
    if !exists || (stage.is_none() && sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM plan_scope_items WHERE project_id=$1 AND stage_item_id=$2 AND required AND removed_at IS NULL)").bind(project).bind(stage_id).fetch_one(&mut **tx).await?){
        return Err(bad("关联的计划阶段已移除或不可见"));
    }
    if let Some(expected) = version
        && stage.as_ref().is_none_or(|s| s.version_key != expected)
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "revision_conflict",
            "交付清单已变化，请刷新预览",
        ));
    }
    let items = stage.map(|s| s.items).unwrap_or_default();
    let records: Vec<Uuid> = items.iter().map(|item| item.record_id).collect();
    if records.iter().collect::<HashSet<_>>().len() != records.len() {
        return Err(bad("同一记录存在多个交付范围，请先核对清单"));
    }
    let conflict:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM cost_delivery_units WHERE project_id=$1 AND batch_id=$2 AND record_id=ANY($3) AND source<>'plan')").bind(project).bind(batch_id).bind(records).fetch_one(&mut **tx).await?;
    if conflict {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "unit_source_conflict",
            "计划成果与手工或导入记录冲突，请先核对",
        ));
    }
    let sync=sqlx::query_as::<_,(i64,i64)>(
        "WITH facts AS (
           SELECT u.*,i.status,i.created_at,i.completed_at actual_end
           FROM jsonb_to_recordset($3) AS u(record_id uuid,record_revision int,confirmed_version text,instance_id uuid,range_key text,completed bool)
           JOIN flow_instances i ON i.tenant_id=current_tenant() AND i.project_id=$1 AND i.id=u.instance_id
           WHERE (u.completed AND i.status='completed') OR i.status='running'
         ), changed AS (
           INSERT INTO cost_delivery_units(tenant_id,project_id,batch_id,record_id,instance_id,confirmed_version,
             record_revision,completion_scope,state,started_at,completed_at,first_pass,first_conclusion_at,source)
           SELECT current_tenant(),$1,$2,record_id,instance_id,confirmed_version,record_revision,COALESCE(range_key,''),
             CASE WHEN completed THEN 'completed' ELSE 'in_progress' END,created_at,actual_end,
             CASE WHEN completed THEN NOT EXISTS(SELECT FROM node_runs nr WHERE nr.instance_id=f.instance_id AND nr.status='returned') END,
             actual_end,'plan' FROM facts f
           ON CONFLICT(tenant_id,project_id,batch_id,record_id) DO UPDATE SET
             instance_id=EXCLUDED.instance_id,confirmed_version=EXCLUDED.confirmed_version,
             record_revision=EXCLUDED.record_revision,completion_scope=EXCLUDED.completion_scope,state=EXCLUDED.state,
             started_at=EXCLUDED.started_at,completed_at=EXCLUDED.completed_at,first_pass=EXCLUDED.first_pass,
             first_conclusion_at=EXCLUDED.first_conclusion_at,updated_at=now()
           WHERE cost_delivery_units.source='plan' RETURNING state
         ), retired AS (
           UPDATE cost_delivery_units c SET state='terminated',updated_at=now()
           WHERE c.project_id=$1 AND c.batch_id=$2 AND c.source='plan' AND c.state<>'terminated'
             AND NOT EXISTS (SELECT FROM facts WHERE record_id=c.record_id)
         )
         SELECT count(*) FILTER (WHERE state='completed'),count(*) FILTER (WHERE state='in_progress') FROM changed")
        .bind(project).bind(batch_id).bind(json!(items)).fetch_one(&mut **tx).await?;
    let total: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM cost_delivery_units WHERE project_id=$1 AND batch_id=$2",
    )
    .bind(project)
    .bind(batch_id)
    .fetch_one(&mut **tx)
    .await?;
    let units: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('id',id,'record_id',record_id,'instance_id',instance_id,
          'record_revision',record_revision,'state',state,'first_pass',first_pass) FROM cost_delivery_units WHERE project_id=$1 AND batch_id=$2 ORDER BY created_at",
    )
    .bind(project)
    .bind(batch_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(json!({
        "batch_id":batch_id,"completed_rows_affected":sync.0,"in_progress_rows_affected":sync.1,
        "total":total,"units":units,
        "note":"按计划有效实例、确认版本和范围去重；多次构建、会签和重跑不增加分母。"
    }))
}

pub(super) async fn add_delivery_unit(
    tx: &mut Tx,
    project: Uuid,
    batch_id: Uuid,
    body: &Value,
) -> Result<Value> {
    let batch: Option<(String, String)> = sqlx::query_as(
        "SELECT status,group_key FROM cost_batches WHERE project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(batch_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((_batch_status, batch_group)) = batch else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "交付批次不存在",
        ));
    };
    let record_id = uuid_field(body, "record_id")?;
    let instance_id = uuid_field(body, "instance_id")?;
    if let Some(record) = record_id {
        let conflict:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM cost_delivery_units WHERE project_id=$1 AND batch_id=$2 AND record_id=$3 AND source<>'manual')").bind(project).bind(batch_id).bind(record).fetch_one(&mut **tx).await?;
        if conflict {
            return Err(bad("不能覆盖计划同步或导入的成果"));
        }
    }
    if record_id.is_none() && instance_id.is_none() {
        return Err(bad("请至少关联一个主记录或流程实例"));
    }
    check_project_record(tx, project, record_id).await?;
    check_project_instance(tx, project, instance_id).await?;
    let state = string_field(body, "state").unwrap_or_else(|| "completed".into());
    if !matches!(state.as_str(), "completed" | "in_progress" | "terminated") {
        return Err(bad("交付成果状态不正确"));
    }
    let started_at = parse_datetime(body.get("started_at"), "开始时间格式不正确")?;
    let completed_at =
        parse_datetime(body.get("completed_at"), "完成时间格式不正确")?.or_else(|| {
            if state == "completed" {
                Some(Utc::now())
            } else {
                None
            }
        });
    if state == "completed" && completed_at.is_none() {
        return Err(bad("已完成成果需要完成时间"));
    }
    if let (Some(start), Some(end)) = (started_at, completed_at)
        && end < start
    {
        return Err(bad("完成时间不能早于开始时间"));
    }
    let first_pass = body.get("first_pass").and_then(Value::as_bool);
    let first_conclusion_at =
        parse_datetime(body.get("first_conclusion_at"), "首次结论时间格式不正确")?;
    let group_key = string_field(body, "group_key").unwrap_or_else(|| {
        if batch_group == "all" {
            "all".into()
        } else {
            batch_group.clone()
        }
    });
    let confirmed_version = string_field(body, "confirmed_version").unwrap_or_default();
    let completion_scope = string_field(body, "completion_scope").unwrap_or_default();
    let record_revision = body
        .get("record_revision")
        .and_then(Value::as_i64)
        .map(|value| value as i32);
    if let Some(record_id) = record_id {
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO cost_delivery_units(tenant_id,project_id,batch_id,record_id,instance_id,confirmed_version,
               record_revision,completion_scope,group_key,state,started_at,completed_at,first_pass,first_conclusion_at,source)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,'manual')
             ON CONFLICT(tenant_id,project_id,batch_id,record_id) DO UPDATE SET
               instance_id=EXCLUDED.instance_id,confirmed_version=EXCLUDED.confirmed_version,record_revision=EXCLUDED.record_revision,
               completion_scope=EXCLUDED.completion_scope,group_key=EXCLUDED.group_key,state=EXCLUDED.state,
               started_at=EXCLUDED.started_at,completed_at=EXCLUDED.completed_at,first_pass=EXCLUDED.first_pass,
               first_conclusion_at=EXCLUDED.first_conclusion_at,source='manual',updated_at=now() RETURNING id",
        )
        .bind(project)
        .bind(batch_id)
        .bind(record_id)
        .bind(instance_id)
        .bind(&confirmed_version)
        .bind(record_revision)
        .bind(&completion_scope)
        .bind(&group_key)
        .bind(&state)
        .bind(started_at)
        .bind(completed_at)
        .bind(first_pass)
        .bind(first_conclusion_at)
        .fetch_one(&mut **tx)
        .await?;
        return Ok(
            json!({"id":id,"batch_id":batch_id,"record_id":record_id,"state":state,"upserted":true}),
        );
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_delivery_units(tenant_id,project_id,batch_id,record_id,instance_id,confirmed_version,
           record_revision,completion_scope,group_key,state,started_at,completed_at,first_pass,first_conclusion_at,source)
         VALUES(current_tenant(),$1,$2,NULL,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,'manual') RETURNING id",
    )
    .bind(project)
    .bind(batch_id)
    .bind(instance_id)
    .bind(&confirmed_version)
    .bind(record_revision)
    .bind(&completion_scope)
    .bind(&group_key)
    .bind(&state)
    .bind(started_at)
    .bind(completed_at)
    .bind(first_pass)
    .bind(first_conclusion_at)
    .fetch_one(&mut **tx)
    .await?;
    Ok(json!({"id":id,"batch_id":batch_id,"record_id":Value::Null,"state":state,"upserted":true}))
}

// ---------------------------------------------------------------------------
// Time entry submit, import, confirm and correct
// ---------------------------------------------------------------------------

fn parse_time_fields(body: &Value) -> Result<(NaiveDate, i32, String, String, String, String)> {
    let work_date = parse_date(body.get("work_date"), "工作日期格式不正确")?
        .ok_or_else(|| bad("请填写工作日期"))?;
    let minutes = body
        .get("minutes")
        .and_then(Value::as_i64)
        .ok_or_else(|| bad("请填写实际分钟数"))?;
    if !(0..=1440).contains(&minutes) {
        return Err(bad("单条工时应在 0 到 1440 分钟之间"));
    }
    let kind = string_field(body, "kind").unwrap_or_else(|| "initial".into());
    if !matches!(
        kind.as_str(),
        "initial" | "review" | "rework" | "takeover" | "other"
    ) {
        return Err(bad("工时类型不正确"));
    }
    let role_key = string_field(body, "role_key").unwrap_or_else(|| "default".into());
    let role_name = string_field(body, "role_name").unwrap_or_else(|| role_key.clone());
    let rework_reason = string_field(body, "rework_reason").unwrap_or_default();
    if kind == "rework" && rework_reason.is_empty() {
        return Err(bad("返工工时需要填写返工原因"));
    }
    Ok((
        work_date,
        minutes as i32,
        kind,
        role_key,
        role_name,
        rework_reason,
    ))
}

pub(super) async fn insert_time_entry(
    tx: &mut Tx,
    project: Uuid,
    actor: Uuid,
    worker: Uuid,
    body: &Value,
    _importing: bool,
) -> Result<Value> {
    let (work_date, minutes, kind, role_key, role_name, rework_reason) = parse_time_fields(body)?;
    let mut instance_id = uuid_field(body, "instance_id")?;
    let task_id = uuid_field(body, "task_id")?;
    let mut record_id = uuid_field(body, "record_id")?;
    let batch_id = uuid_field(body, "batch_id")?;
    let mut node_key = string_field(body, "node_key");
    let mut round = body
        .get("round")
        .and_then(Value::as_i64)
        .map(|value| value as i32);
    if let Some(task) = task_id {
        let info: Option<(Uuid, String, Option<i32>, Option<Uuid>)> = sqlx::query_as(
            "SELECT t.instance_id,t.node_key,nr.round,
                    (SELECT ir.record_id FROM instance_records ir WHERE ir.instance_id=t.instance_id ORDER BY ir.created_at LIMIT 1)
             FROM tasks t LEFT JOIN node_runs nr ON nr.id=t.node_run_id
             WHERE t.project_id=$1 AND t.id=$2",
        )
        .bind(project)
        .bind(task)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((found_instance, found_node, found_round, found_record)) = info else {
            return Err(Error::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "关联任务不存在",
            ));
        };
        instance_id = instance_id.or(Some(found_instance));
        node_key = node_key.or(Some(found_node));
        round = round.or(found_round);
        record_id = record_id.or(found_record);
    }
    check_project_record(tx, project, record_id).await?;
    check_project_batch(tx, project, batch_id).await?;
    check_project_instance(tx, project, instance_id).await?;
    let worker_name: String =
        sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1 AND active")
            .bind(worker)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_default();
    let source_system = string_field(body, "source_system").unwrap_or_else(|| "manual".into());
    let external_id = string_field(body, "external_id");
    let notes = string_field(body, "notes").unwrap_or_default();
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_labor_entries(tenant_id,project_id,instance_id,task_id,record_id,batch_id,node_key,round,
           membership_id,worker_name,work_date,minutes,kind,rework_reason,role_key,role_name,status,source_system,
           external_id,notes,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20) RETURNING id",
    )
    .bind(project)
    .bind(instance_id)
    .bind(task_id)
    .bind(record_id)
    .bind(batch_id)
    .bind(&node_key)
    .bind(round)
    .bind(worker)
    .bind(&worker_name)
    .bind(work_date)
    .bind(minutes)
    .bind(&kind)
    .bind(&rework_reason)
    .bind(&role_key)
    .bind(&role_name)
    .bind("submitted")
    .bind(&source_system)
    .bind(&external_id)
    .bind(&notes)
    .bind(actor)
    .fetch_one(&mut **tx)
    .await
    .map_err(|error| {
        if error.as_database_error().is_some_and(|db| db.is_unique_violation()) {
            Error::new(StatusCode::CONFLICT, "duplicate_time", "该外部工时记录已导入")
        } else {
            error.into()
        }
    })?;
    Ok(json!({
        "id":id,"status":"submitted","minutes":minutes,"work_date":work_date,
        "needs_review":false,"inserted":true
    }))
}

pub(super) async fn import_time_entry(
    tx: &mut Tx,
    project: Uuid,
    actor: Uuid,
    body: &Value,
) -> Result<Value> {
    let source_system =
        string_field(body, "source_system").unwrap_or_else(|| "external_import".into());
    let external_id = string_field(body, "external_id");
    if let Some(external) = &external_id {
        let exists: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM cost_labor_entries WHERE tenant_id=current_tenant() AND source_system=$1 AND external_id=$2",
        )
        .bind(&source_system)
        .bind(external)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(id) = exists {
            return Ok(
                json!({"inserted":false,"duplicate":true,"needs_review":false,"existing_id":id}),
            );
        }
    }
    let worker = if let Some(member_id) = uuid_field(body, "membership_id")? {
        member_id
    } else if let Some(username) = string_field(body, "worker_username") {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id WHERE u.username=$1 AND m.active LIMIT 1",
        )
        .bind(&username)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| bad("未找到有效的工时成员"))?
    } else {
        actor
    };
    let (work_date, minutes, kind, role_key, role_name, rework_reason) = parse_time_fields(body)?;
    let candidates: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM cost_labor_entries WHERE tenant_id=current_tenant() AND project_id=$1 AND membership_id=$2
           AND work_date=$3 AND minutes=$4 AND kind=$5 AND role_key=$6 AND status IN ('submitted','confirmed')
         ORDER BY created_at",
    )
    .bind(project)
    .bind(worker)
    .bind(work_date)
    .bind(minutes)
    .bind(&kind)
    .bind(&role_key)
    .fetch_all(&mut **tx)
    .await?;
    let mut outcome = insert_time_entry(tx, project, actor, worker, &json!({
        "work_date":body.get("work_date"),"minutes":body.get("minutes"),"kind":body.get("kind"),
        "role_key":body.get("role_key"),"role_name":body.get("role_name"),"rework_reason":body.get("rework_reason"),
        "task_id":body.get("task_id"),"record_id":body.get("record_id"),"batch_id":body.get("batch_id"),
        "instance_id":body.get("instance_id"),"node_key":body.get("node_key"),"round":body.get("round"),
        "notes":body.get("notes"),"source_system":body.get("source_system").cloned().unwrap_or(json!(source_system)),
        "external_id":body.get("external_id").cloned().unwrap_or(Value::Null)
    }), true).await?;
    // Stable external ids and clean imports may be confirmed when explicitly
    // requested, but a suspected duplicate always stays in review.
    let suspected = external_id.is_none() || !candidates.is_empty();
    if body
        .get("confirm")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && !suspected
    {
        if let Some(id) = outcome["id"]
            .as_str()
            .and_then(|id| id.parse::<Uuid>().ok())
        {
            confirm_time(tx, project, id, actor).await?;
            outcome["status"] = json!("confirmed");
        }
    }
    outcome["needs_review"] = json!(suspected);
    outcome["duplicate_candidates"] = json!(candidates);
    outcome["source_system"] = json!(source_system);
    Ok(outcome)
}

pub(super) async fn confirm_time(
    tx: &mut Tx,
    project: Uuid,
    entry_id: Uuid,
    actor: Uuid,
) -> Result<Value> {
    let row: Option<(String, i32, Uuid)> = sqlx::query_as(
        "SELECT status,minutes,membership_id FROM cost_labor_entries WHERE project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(entry_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((status, minutes, worker)) = row else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "工时记录不存在",
        ));
    };
    if status == "superseded" || status == "rejected" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "time_closed",
            "该工时已替代或驳回，不能确认",
        ));
    }
    if status == "submitted" {
        sqlx::query(
            "UPDATE cost_labor_entries SET status='confirmed',confirmed_by=$2,confirmed_at=now(),updated_at=now()
             WHERE id=$1",
        )
        .bind(entry_id)
        .bind(actor)
        .execute(&mut **tx)
        .await?;
    }
    Ok(
        json!({"id":entry_id,"status":"confirmed","minutes":minutes,"membership_id":worker,"confirmed":true}),
    )
}

pub(super) async fn correct_time(
    tx: &mut Tx,
    project: Uuid,
    entry_id: Uuid,
    actor: Uuid,
    body: &Value,
) -> Result<Value> {
    let old: Option<(String, String, Option<String>, NaiveDate, i32, String, String, String, String, String, String, Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT status,source_system,external_id,work_date,minutes,kind,rework_reason,role_key,role_name,
                worker_name,notes,membership_id,correction_reason
         FROM cost_labor_entries WHERE project_id=$1 AND id=$2 FOR UPDATE",
    )
    .bind(project)
    .bind(entry_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((
        status,
        source_system,
        external_id,
        work_date,
        minutes,
        kind,
        rework_reason,
        role_key,
        role_name,
        worker_name,
        notes,
        membership_id,
        _,
    )) = old
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "工时记录不存在",
        ));
    };
    if status == "superseded" || status == "rejected" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "time_closed",
            "该工时已替代或驳回，不能再次更正",
        ));
    }
    let reason = required_string(body, "reason", "请填写更正原因")?;
    let new_minutes = body
        .get("minutes")
        .and_then(Value::as_i64)
        .map(|value| value as i32)
        .unwrap_or(minutes);
    if !(0..=1440).contains(&new_minutes) {
        return Err(bad("更正后的分钟数应在 0 到 1440 之间"));
    }
    let new_role = string_field(body, "role_key").unwrap_or(role_key);
    let new_role_name = string_field(body, "role_name").unwrap_or(role_name);
    let new_date = parse_date(body.get("work_date"), "工作日期格式不正确")?.unwrap_or(work_date);
    // Preserve the original row and its confirmed amount; only the latest
    // confirmed correction participates in sums.
    sqlx::query(
        "UPDATE cost_labor_entries SET status='superseded',confirmed_at=COALESCE(confirmed_at,now()),updated_at=now()
         WHERE id=$1",
    )
    .bind(entry_id)
    .execute(&mut **tx)
    .await?;
    let new_id: Uuid = sqlx::query_scalar(
        "INSERT INTO cost_labor_entries(tenant_id,project_id,instance_id,task_id,record_id,batch_id,node_key,round,
           membership_id,worker_name,work_date,minutes,kind,rework_reason,role_key,role_name,status,source_system,
           external_id,notes,supersedes_id,correction_reason,submitted_at,confirmed_by,confirmed_at,created_by)
         SELECT tenant_id,project_id,instance_id,task_id,record_id,batch_id,node_key,round,membership_id,worker_name,
           $2,$3,kind,rework_reason,$4,$5,'confirmed',source_system,NULL,$6,id,$7,now(),$8,now(),$8
         FROM cost_labor_entries WHERE id=$1 RETURNING id",
    )
    .bind(entry_id)
    .bind(new_date)
    .bind(new_minutes)
    .bind(&new_role)
    .bind(&new_role_name)
    .bind(&notes)
    .bind(&reason)
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?;
    // Keep the worker and source audit readable on the new version.
    Ok(json!({
        "id":new_id,"superseded_id":entry_id,"status":"confirmed","minutes":new_minutes,
        "work_date":new_date,"role_key":new_role,"role_name":new_role_name,"correction_reason":reason,
        "source_system":source_system
    }))
}

// ---------------------------------------------------------------------------
// Incremental ingestion from the unified runtime, legacy usage and resources
// ---------------------------------------------------------------------------

#[derive(FromRow)]
struct RuntimeUsageRow {
    call_id: Uuid,
    run_id: Option<Uuid>,
    status: String,
    usage: Value,
    cost: f64,
    currency: String,
    occurred_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    record_id: Option<Uuid>,
    project_id: Option<Uuid>,
    task_id: Option<Uuid>,
    instance_id: Option<Uuid>,
    node_key: Option<String>,
    round: Option<i32>,
    model_name: Option<String>,
    call_status: String,
    error_code: Option<String>,
    input_tokens: Option<i64>,
    cache_hit_input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    usage_cost: Option<f64>,
    origin_kind: String,
    business_module: Option<String>,
    business_ref: Option<String>,
}

async fn sync_runtime_usage(tx: &mut Tx, only_project: Option<Uuid>) -> Result<i64> {
    let rows: Vec<RuntimeUsageRow> = sqlx::query_as(
        "WITH source AS (
           SELECT mc.id AS call_id,mc.run_id,mc.status,mc.usage,
             COALESCE(u.cost,mc.cost)::float8 AS cost,COALESCE(u.currency,mc.currency) AS currency,
             mc.created_at AS occurred_at,mc.finished_at,th.origin_kind,
             COALESCE(u.project_id,
               CASE WHEN th.origin_kind='workflow_task' THEN t.project_id
                    WHEN th.origin_kind='workspace_session' THEN wr.project_id END) AS project_id,
             t.id AS task_id,t.instance_id,t.node_key,nr.round,
             (SELECT CASE WHEN count(*)=1 AND bool_and(r0.revision=ir.record_revision AND r0.deleted_at IS NULL)
                     THEN (array_agg(ir.record_id))[1] END
              FROM instance_records ir JOIN records r0 ON r0.id=ir.record_id AND r0.project_id=ir.project_id
              WHERE ir.instance_id=t.instance_id AND ir.project_id=COALESCE(u.project_id,t.project_id) AND ir.kind='input') AS record_id,
             COALESCE(th.title,r.spec->>'model',r.spec#>>'{spec,model}','unknown') AS model_name,
             mc.status AS call_status,mc.error_code,
             COALESCE((mc.usage->>'input_tokens')::bigint,u.input_tokens) AS input_tokens,
             COALESCE((mc.usage->>'cache_hit_input_tokens')::bigint,u.cache_hit_input_tokens) AS cache_hit_input_tokens,
             COALESCE((mc.usage->>'output_tokens')::bigint,u.output_tokens) AS output_tokens,
             u.cost::float8 AS usage_cost,NULL::text AS business_module,NULL::text AS business_ref
           FROM model_calls mc
           JOIN agent_runs r ON r.id=mc.run_id AND r.tenant_id=mc.tenant_id
           JOIN agent_threads th ON th.id=r.thread_id AND th.tenant_id=mc.tenant_id
           LEFT JOIN usage_entries u ON u.tenant_id=mc.tenant_id
             AND u.receipt_key='agent-runtime:'||mc.id::text
           LEFT JOIN tasks t ON th.origin_kind='workflow_task' AND t.tenant_id=mc.tenant_id AND t.id=th.origin_id
           LEFT JOIN node_runs nr ON nr.id=t.node_run_id AND nr.tenant_id=t.tenant_id
           LEFT JOIN agent_workspace_sessions s ON th.origin_kind='workspace_session'
             AND s.tenant_id=mc.tenant_id AND s.id=th.origin_id
           LEFT JOIN agent_workspaces aw ON aw.tenant_id=s.tenant_id AND aw.id=s.workspace_id
           LEFT JOIN workspace_roots wr ON wr.tenant_id=aw.tenant_id AND wr.id=aw.project_workspace_root_id
           WHERE NOT EXISTS (
             SELECT 1 FROM cost_entries ce
             WHERE ce.tenant_id=mc.tenant_id AND ce.source_system='agent_runtime'
               AND ce.source_line_id='model_call:'||mc.id::text
           )
           UNION ALL
           SELECT mc.id AS call_id,NULL::uuid AS run_id,mc.status,mc.usage,
             mc.cost::float8 AS cost,mc.currency,mc.created_at AS occurred_at,mc.finished_at,
             'business'::text AS origin_kind,NULL::uuid AS project_id,
             NULL::uuid AS task_id,NULL::uuid AS instance_id,NULL::text AS node_key,NULL::int AS round,
             NULL::uuid AS record_id,mc.business_module AS model_name,mc.status AS call_status,mc.error_code,
             (mc.usage->>'input_tokens')::bigint AS input_tokens,
             (mc.usage->>'cache_hit_input_tokens')::bigint AS cache_hit_input_tokens,
             (mc.usage->>'output_tokens')::bigint AS output_tokens,
             NULL::float8 AS usage_cost,mc.business_module AS business_module,mc.business_ref AS business_ref
           FROM model_calls mc
           WHERE mc.source='business' AND NOT EXISTS (
             SELECT 1 FROM cost_entries ce
             WHERE ce.tenant_id=mc.tenant_id AND ce.source_system='agent_runtime'
               AND ce.source_line_id='model_call:'||mc.id::text
           )
         )
         SELECT * FROM source
         WHERE (($1::uuid IS NULL AND project_id IS NULL) OR project_id=$1)",
    )
    .bind(only_project)
    .fetch_all(&mut **tx)
    .await?;
    let mut inserted = 0_i64;
    for row in rows {
        if row.call_status == "running" {
            continue;
        }
        let input = row.input_tokens.unwrap_or(0).max(0);
        let cached = row.cache_hit_input_tokens.unwrap_or(0).clamp(0, input);
        let output = row.output_tokens.unwrap_or(0).max(0);
        if input == 0 && output == 0 {
            continue;
        }
        let raw_amount = row.usage_cost.unwrap_or(row.cost);
        let amount = if raw_amount > 0.0 {
            Some(round6(raw_amount))
        } else {
            None
        };
        let status = if amount.is_none() {
            "unreconciled"
        } else if row.status == "completed" {
            "usage"
        } else {
            "estimated"
        };
        let detail = json!({
            "kind":"model","model_name":row.model_name.clone(),"input_tokens":input,
            "cache_hit_input_tokens":cached,"output_tokens":output,
            "usage_source":row.usage.get("usage_source").and_then(Value::as_str).unwrap_or("runtime_recorded"),
            "purpose":row.usage.get("purpose").and_then(Value::as_str).unwrap_or("main"),
            "result_state":if row.status=="failed" {"failed"} else {"pending"},
            "run_id":row.run_id,"call_id":row.call_id,"step_no":row.usage.get("step_no"),
            "model_call_status":row.status,"error_code":row.error_code,
            "missing_price":amount.is_none(),
            "source":if row.origin_kind=="business" {"business_model"} else {"agent_runtime"},
            "business_module":row.business_module,"business_ref":row.business_ref
        });
        let description = if row.origin_kind == "business" {
            format!(
                "业务模型调用 · {} · {}",
                row.model_name.as_deref().unwrap_or("unknown"),
                row.status
            )
        } else {
            format!(
                "智能体模型调用 · {} · {}",
                row.model_name.as_deref().unwrap_or("unknown"),
                row.status
            )
        };
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO cost_entries(tenant_id,project_id,category,source_system,source_line_id,description,
               occurred_at,quantity,unit,currency,amount,status,detail,task_id,instance_id,node_key,round,payload_hash,record_id)
             VALUES(current_tenant(),$1,'model','agent_runtime',$2,$3,$4,$5::numeric,'tokens',$6,$7::numeric,$8,$9,$10,$11,$12,$13,$14,$15)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(row.project_id)
        .bind(format!("model_call:{}", row.call_id))
        .bind(description)
        .bind(row.occurred_at)
        .bind((input + output).to_string())
        .bind(&row.currency)
        .bind(amount.map(|value| value.to_string()))
        .bind(status)
        .bind(detail)
        .bind(row.task_id)
        .bind(row.instance_id)
        .bind(&row.node_key)
        .bind(row.round)
        .bind(format!("runtime:{}:{}", row.call_id, row.status)).bind(row.record_id)
        .fetch_optional(&mut **tx)
        .await?;
        if id.is_some() {
            inserted += 1;
        }
    }
    // Legacy usage rows have no runtime call id. Keep them at their own line
    // identity and never add them to the runtime call sum.
    let legacy: Vec<(Uuid, Option<Uuid>, Option<String>, Option<Uuid>, DateTime<Utc>, i32, i32, i32, f64, String)> = sqlx::query_as(
        "SELECT u.id,u.project_id,u.receipt_key,
                u.model_id,u.created_at,u.input_tokens,u.cache_hit_input_tokens,u.output_tokens,u.cost::float8,u.currency
         FROM usage_entries u
         WHERE u.agent_run_id IS NOT NULL
           AND (u.receipt_key IS NULL OR u.receipt_key NOT LIKE 'agent-runtime:%')
           AND NOT EXISTS (
             SELECT 1 FROM cost_entries ce
             WHERE ce.tenant_id=u.tenant_id AND ce.source_system='usage_ledger'
               AND ce.source_line_id='usage:'||u.id::text
           )
           AND (($1::uuid IS NULL AND u.project_id IS NULL AND NOT EXISTS(
                  SELECT 1 FROM agent_runs ar WHERE ar.id=u.agent_run_id AND ar.project_id IS NOT NULL))
             OR COALESCE(u.project_id,(SELECT ar.project_id FROM agent_runs ar WHERE ar.id=u.agent_run_id))=$1)
         ORDER BY u.created_at,u.id",
    )
    .bind(only_project)
    .fetch_all(&mut **tx)
    .await?;
    for (id, project, receipt, model_id, created_at, input, cached, output, cost, currency) in
        legacy
    {
        let amount = if cost > 0.0 { Some(round6(cost)) } else { None };
        let status = if amount.is_some() {
            "usage"
        } else {
            "unreconciled"
        };
        let detail = json!({
            "kind":"model","model_id":model_id,"input_tokens":input.max(0),
            "cache_hit_input_tokens":cached.max(0).min(input.max(0)),"output_tokens":output.max(0),
            "usage_source":"legacy_usage","purpose":"main","result_state":"pending",
            "receipt_key":receipt,"missing_price":amount.is_none(),"source":"usage_ledger"
        });
        let inserted_id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO cost_entries(tenant_id,project_id,category,source_system,source_line_id,description,
               occurred_at,quantity,unit,currency,amount,status,detail,payload_hash)
             VALUES(current_tenant(),$1,'model','usage_ledger',$2,'旧版模型用量',$3,$4::numeric,'tokens',$5,$6::numeric,$7,$8,$9)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(project)
        .bind(format!("usage:{id}"))
        .bind(created_at)
        .bind((input.max(0) + output.max(0)).to_string())
        .bind(&currency)
        .bind(amount.map(|value| value.to_string()))
        .bind(status)
        .bind(detail)
        .bind(format!("legacy:{id}"))
        .fetch_optional(&mut **tx)
        .await?;
        if inserted_id.is_some() {
            inserted += 1;
        }
    }
    Ok(inserted)
}

async fn sync_resource_jobs(tx: &mut Tx, only_project: Option<Uuid>) -> Result<i64> {
    let rows: Vec<(Uuid, Option<Uuid>, Uuid, String, String, DateTime<Utc>, DateTime<Utc>, i32, Option<Uuid>, Option<String>, Option<f64>, Option<String>, Option<Uuid>, Option<i32>, DateTime<Utc>)> = sqlx::query_as(
        "SELECT j.id,j.project_id,j.pool_id,j.kind,j.status,j.started_at,j.completed_at,j.attempts,j.runner_id,
                p.name,r.price::float8,r.currency,r.id,r.version,j.created_at
         FROM jobs j JOIN resource_pools p ON p.id=j.pool_id
         LEFT JOIN LATERAL (
           SELECT cr.id,cr.price,cr.currency,cr.version FROM cost_rates cr
           WHERE cr.kind='resource' AND cr.rate_key=j.pool_id::text AND cr.effective_from<=j.started_at
             AND (cr.effective_to IS NULL OR cr.effective_to>j.started_at)
           ORDER BY cr.effective_from DESC,cr.version DESC LIMIT 1
         ) r ON true
         WHERE j.started_at IS NOT NULL AND j.completed_at IS NOT NULL
           AND NOT EXISTS (
             SELECT 1 FROM cost_entries ce
             WHERE ce.tenant_id=j.tenant_id AND ce.source_system='resource_job'
               AND ce.source_line_id='job:'||j.id::text
           )
           AND (($1::uuid IS NULL AND j.project_id IS NULL) OR j.project_id=$1)
         ORDER BY j.started_at,j.id",
    )
    .bind(only_project)
    .fetch_all(&mut **tx)
    .await?;
    let mut inserted = 0_i64;
    for (
        id,
        project,
        pool,
        kind,
        status,
        started,
        completed,
        attempts,
        runner,
        pool_name,
        price,
        currency,
        rate_id,
        rate_version,
        created_at,
    ) in rows
    {
        let seconds = (completed - started).num_seconds().max(0);
        let hours = round6(seconds as f64 / 3600.0);
        let amount = price.map(|price| round6(hours * price));
        let detail = json!({
            "kind":"compute","pool_id":pool,"pool_name":pool_name,"job_kind":kind,"job_status":status,
            "attempts":attempts,"runner_id":runner,"started_at":started,"finished_at":completed,
            "billable_seconds":seconds,"rate_id":rate_id,"rate_version":rate_version,
            "queue_seconds":(started - created_at).num_seconds().max(0),"missing_price":amount.is_none(),
            "source":"resource_job"
        });
        let inserted_id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO cost_entries(tenant_id,project_id,category,source_system,source_line_id,description,
               occurred_at,service_start_at,service_end_at,quantity,unit,currency,amount,status,detail,payload_hash)
             VALUES(current_tenant(),$1,'compute','resource_job',$2,$3,$4,$5,$6,$7::numeric,'小时',$8,$9::numeric,$10,$11,$12)
             ON CONFLICT DO NOTHING RETURNING id",
        )
        .bind(project)
        .bind(format!("job:{id}"))
        .bind(format!("资源作业 · {} · {kind}", pool_name.as_deref().unwrap_or("资源池")))
        .bind(completed)
        .bind(started)
        .bind(completed)
        .bind(hours.to_string())
        .bind(currency.as_deref().unwrap_or("CNY"))
        .bind(amount.map(|value| value.to_string()))
        .bind(if amount.is_some() { "usage" } else { "unreconciled" })
        .bind(detail)
        .bind(format!("job:{id}:{status}"))
        .fetch_optional(&mut **tx)
        .await?;
        if inserted_id.is_some() {
            inserted += 1;
        }
    }
    Ok(inserted)
}

async fn set_sync_state(
    tx: &mut Tx,
    project: Uuid,
    source: &str,
    result: &Result<i64>,
) -> Result<()> {
    let error = result
        .as_ref()
        .err()
        .map(|error| error.message().chars().take(500).collect::<String>())
        .unwrap_or_default();
    let succeeded = result.is_ok();
    sqlx::query(
        "INSERT INTO cost_sync_state(tenant_id,project_id,source,last_attempt_at,last_success_at,last_error,updated_at)
         VALUES(current_tenant(),$1,$2,now(),CASE WHEN $3 THEN now() END,$4,now())
         ON CONFLICT(tenant_id,source,project_id) DO UPDATE SET last_attempt_at=now(),
           last_success_at=CASE WHEN $3 THEN now() ELSE cost_sync_state.last_success_at END,
           last_error=$4,updated_at=now()",
    )
    .bind(project)
    .bind(source)
    .bind(succeeded)
    .bind(&error)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub(super) async fn sync_project(tx: &mut Tx, project: Uuid) -> Result<Value> {
    sqlx::query("SAVEPOINT cost_sync_runtime")
        .execute(&mut **tx)
        .await?;
    let runtime = sync_runtime_usage(tx, Some(project)).await;
    if runtime.is_err() {
        sqlx::query("ROLLBACK TO SAVEPOINT cost_sync_runtime")
            .execute(&mut **tx)
            .await?;
    }
    sqlx::query("RELEASE SAVEPOINT cost_sync_runtime")
        .execute(&mut **tx)
        .await?;
    set_sync_state(tx, project, "agent_runtime", &runtime).await?;
    sqlx::query("SAVEPOINT cost_sync_resources")
        .execute(&mut **tx)
        .await?;
    let resources = sync_resource_jobs(tx, Some(project)).await;
    if resources.is_err() {
        sqlx::query("ROLLBACK TO SAVEPOINT cost_sync_resources")
            .execute(&mut **tx)
            .await?;
    }
    sqlx::query("RELEASE SAVEPOINT cost_sync_resources")
        .execute(&mut **tx)
        .await?;
    set_sync_state(tx, project, "resource_job", &resources).await?;
    let runtime_count = *runtime.as_ref().unwrap_or(&0);
    let resource_count = *resources.as_ref().unwrap_or(&0);
    let state: Vec<(String, Option<DateTime<Utc>>, Option<DateTime<Utc>>, String)> = sqlx::query_as(
        "SELECT source,last_attempt_at,last_success_at,last_error FROM cost_sync_state WHERE project_id=$1 ORDER BY source",
    )
    .bind(project)
    .fetch_all(&mut **tx)
    .await?;
    let sources: Vec<Value> = state
        .into_iter()
        .map(|(source, attempt, success, error)| json!({
            "source":source,"last_attempt_at":attempt,"last_success_at":success,"last_error":error
        }))
        .collect();
    let mut errors = Vec::new();
    if let Err(error) = runtime {
        errors.push(error.message().to_string());
    }
    if let Err(error) = resources {
        errors.push(error.message().to_string());
    }
    Ok(json!({
        "project_id":project,"runtime_inserted":runtime_count,"resource_inserted":resource_count,
        "inserted":runtime_count+resource_count,"sources":sources,"errors":errors
    }))
}

pub(crate) async fn process_tenant(
    pool: &sqlx::PgPool,
    tenant: Uuid,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let projects: Vec<Uuid> = {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
            .bind(tenant.to_string())
            .execute(&mut *tx)
            .await?;
        let projects = sqlx::query_scalar("SELECT id FROM projects ORDER BY id")
            .fetch_all(&mut *tx)
            .await?;
        tx.commit().await?;
        projects
    };
    let mut inserted = 0_usize;
    let mut first_error: Option<Box<dyn std::error::Error>> = None;
    for project in projects {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
            .bind(tenant.to_string())
            .execute(&mut *tx)
            .await?;
        match sync_project(&mut tx, project).await {
            Ok(report) => {
                inserted += report["inserted"].as_i64().unwrap_or(0).max(0) as usize;
                tx.commit().await?;
            }
            Err(error) => {
                let _ = tx.rollback().await;
                if first_error.is_none() {
                    first_error = Some(Box::new(std::io::Error::other(format!(
                        "cost sync project {project}: {}",
                        error.message()
                    ))));
                }
            }
        }
    }
    // Tenant-level unassigned usage is visible only to cost administrators;
    // it is never guessed into a project from personal names or recent visits.
    {
        let mut tx = pool.begin().await?;
        sqlx::query("SELECT set_config('nexora.tenant_id',$1,true),pg_advisory_xact_lock_shared(824617289045617293)")
            .bind(tenant.to_string())
            .execute(&mut *tx)
            .await?;
        if let Ok(count) = sync_runtime_usage(&mut tx, None).await {
            inserted += count.max(0) as usize;
        }
        if let Ok(count) = sync_resource_jobs(&mut tx, None).await {
            inserted += count.max(0) as usize;
        }
        tx.commit().await?;
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    Ok(inserted)
}

// ---------------------------------------------------------------------------
// Resource utilization samples (never derived from spec ceilings alone)
// ---------------------------------------------------------------------------

pub(super) async fn insert_resource_samples(
    tx: &mut Tx,
    project: Uuid,
    member: Uuid,
    body: &Value,
) -> Result<Value> {
    let items = body
        .get("samples")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("请提供 samples 数组"))?;
    if items.is_empty() || items.len() > 500 {
        return Err(bad("一次可导入 1 到 500 条资源利用率采样"));
    }
    let mut inserted = 0_i64;
    let mut duplicates = 0_i64;
    for item in items {
        let resource_kind = string_field(item, "resource_kind").unwrap_or_else(|| "pool".into());
        if !matches!(
            resource_kind.as_str(),
            "pool" | "runner" | "container" | "agent_run" | "pipeline_task" | "deployment"
        ) {
            return Err(bad("资源类型不正确"));
        }
        let resource_ref = required_string(item, "resource_ref", "请填写资源标识")?;
        if resource_ref.chars().count() > 160 {
            return Err(bad("资源标识最多 160 个字符"));
        }
        let window_start = parse_datetime(item.get("window_start"), "采样窗口开始时间格式不正确")?
            .ok_or_else(|| bad("请填写采样窗口开始时间"))?;
        let window_end = parse_datetime(item.get("window_end"), "采样窗口结束时间格式不正确")?
            .ok_or_else(|| bad("请填写采样窗口结束时间"))?;
        if window_end <= window_start {
            return Err(bad("采样窗口结束时间必须晚于开始时间"));
        }
        let cpu_cores = json_number(item.get("cpu_cores"))?;
        let memory_gib = json_number(item.get("memory_gib"))?;
        let gpu_count = json_number(item.get("gpu_count"))?;
        for (label, value) in [
            ("CPU 规格", cpu_cores),
            ("内存规格", memory_gib),
            ("GPU 数量", gpu_count),
        ] {
            if value.is_some_and(|value| value < 0.0) {
                return Err(if label == "CPU 规格" {
                    bad("资源规格不能为负数")
                } else {
                    bad("资源规格不能为负数")
                });
            }
        }
        let cpu_utilization = json_number(item.get("cpu_utilization"))?;
        let memory_utilization = json_number(item.get("memory_utilization"))?;
        let gpu_utilization = json_number(item.get("gpu_utilization"))?;
        if cpu_utilization.is_none() && memory_utilization.is_none() && gpu_utilization.is_none() {
            return Err(bad("利用率采样至少需要 CPU、内存或 GPU 中的一项"));
        }
        for value in [cpu_utilization, memory_utilization, gpu_utilization]
            .into_iter()
            .flatten()
        {
            if !(0.0..=1.0).contains(&value) {
                return Err(bad("利用率应为 0 到 1 之间的小数"));
            }
        }
        let source = string_field(item, "source").unwrap_or_else(|| "reported".into());
        if source.chars().count() > 80 {
            return Err(bad("采样来源名称过长"));
        }
        let note = string_field(item, "note").unwrap_or_default();
        if note.chars().count() > 400 {
            return Err(bad("采样说明最多 400 个字符"));
        }
        let id: Option<Uuid> = sqlx::query_scalar(
            "INSERT INTO cost_resource_samples(tenant_id,project_id,resource_kind,resource_ref,
               window_start,window_end,cpu_cores,memory_gib,gpu_count,cpu_utilization,memory_utilization,
               gpu_utilization,source,note,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6::numeric,$7::numeric,$8::numeric,$9::numeric,$10::numeric,$11::numeric,$12,$13,$14)
             ON CONFLICT(tenant_id,project_id,resource_ref,window_start,window_end) DO NOTHING RETURNING id",
        )
        .bind(project)
        .bind(&resource_kind)
        .bind(&resource_ref)
        .bind(window_start)
        .bind(window_end)
        .bind(cpu_cores.map(|value| value.to_string()))
        .bind(memory_gib.map(|value| value.to_string()))
        .bind(gpu_count.map(|value| value.to_string()))
        .bind(cpu_utilization.map(|value| value.to_string()))
        .bind(memory_utilization.map(|value| value.to_string()))
        .bind(gpu_utilization.map(|value| value.to_string()))
        .bind(&source)
        .bind(&note)
        .bind(member)
        .fetch_optional(&mut **tx)
        .await?;
        if id.is_some() {
            inserted += 1;
        } else {
            duplicates += 1;
        }
    }
    Ok(json!({"inserted":inserted,"duplicates":duplicates,"total":items.len() as i64}))
}
