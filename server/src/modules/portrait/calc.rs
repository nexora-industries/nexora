//! Shared metric calculations used by overview, personal, trends and goals.
use super::Fact;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(super) struct Metric {
    pub key: String,
    pub label: String,
    pub value: Option<f64>,
    pub unit: String,
    pub numerator: f64,
    pub denominator: Option<f64>,
    pub sample_count: i64,
    pub previous_value: Option<f64>,
    pub previous_numerator: f64,
    pub previous_denominator: Option<f64>,
    pub change: Option<f64>,
    pub change_pp: Option<f64>,
    pub trend_allowed: bool,
    pub disputed: bool,
    pub formula: String,
    pub gaps: Vec<String>,
    pub details: Value,
    pub rule_version: String,
    pub updated_at: Option<DateTime<Utc>>,
    pub peer_median: Option<f64>,
    pub peer_count: Option<i64>,
}

#[derive(Serialize, ToSchema, Clone)]
pub(super) struct TrendPoint {
    pub month: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    pub complete: bool,
    pub delivery: i64,
    pub on_time_rate: Option<f64>,
    pub on_time_samples: i64,
    pub first_pass_rate: Option<f64>,
    pub first_pass_samples: i64,
    pub rework_rate: Option<f64>,
    pub ai_success_rate: Option<f64>,
    pub ai_samples: i64,
}

fn percent(numerator: f64, denominator: f64) -> Option<f64> {
    (denominator > 0.0).then(|| (numerator * 10000.0 / denominator).round() / 100.0)
}

fn count<'a>(facts: &'a [Fact], kind: &str) -> Vec<&'a Fact> {
    facts
        .iter()
        .filter(|fact| fact.active && fact.fact_type == kind)
        .collect()
}

fn numeric(fact: &Fact) -> Option<f64> {
    fact.value.filter(|value| value.is_finite())
}

fn sum(values: impl Iterator<Item = f64>) -> f64 {
    values.sum::<f64>()
}

pub(super) fn comparison_key(fact: &Fact) -> Option<String> {
    fact.metadata
        .get("comparison_key")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            (fact.fact_type == "first_review").then(|| {
                format!(
                    "{}:{}:{}",
                    fact.project_id.map(|id| id.to_string()).unwrap_or_default(),
                    fact.metadata
                        .get("flow_name")
                        .and_then(Value::as_str)
                        .unwrap_or(""),
                    fact.metadata
                        .get("node_key")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                )
            })
        })
}

fn comparable_rates(current: &[&Fact], previous: &[&Fact]) -> (Option<f64>, Option<f64>, i64, i64) {
    let current_keys: HashSet<String> = current
        .iter()
        .filter_map(|fact| comparison_key(fact))
        .collect();
    let previous_keys: HashSet<String> = previous
        .iter()
        .filter_map(|fact| comparison_key(fact))
        .collect();
    let shared: HashSet<String> = current_keys.intersection(&previous_keys).cloned().collect();
    if shared.is_empty() {
        return (None, None, 0, 0);
    }
    let select = |facts: &[&Fact]| -> (f64, f64) {
        let values: Vec<f64> = facts
            .iter()
            .filter(|fact| comparison_key(fact).is_some_and(|key| shared.contains(&key)))
            .filter_map(|fact| numeric(fact))
            .collect();
        (sum(values.iter().copied()), values.len() as f64)
    };
    let (cn, cd) = select(current);
    let (pn, pd) = select(previous);
    (percent(cn, cd), percent(pn, pd), cd as i64, pd as i64)
}

fn base_metric(
    key: &str,
    label: &str,
    unit: &str,
    formula: &str,
    numerator: f64,
    denominator: Option<f64>,
    previous_numerator: f64,
    previous_denominator: Option<f64>,
    min_samples: i64,
    disputed: bool,
    version: i32,
    updated_at: Option<DateTime<Utc>>,
) -> Metric {
    let value = denominator
        .and_then(|denominator| percent(numerator, denominator))
        .or(match unit {
            "项" | "次" | "分钟" => Some(numerator),
            _ => None,
        });
    let previous_value = previous_denominator
        .and_then(|denominator| percent(previous_numerator, denominator))
        .or(match unit {
            "项" | "次" | "分钟" => Some(previous_numerator),
            _ => None,
        });
    let sample_count = denominator.unwrap_or(numerator) as i64;
    let previous_samples = previous_denominator.unwrap_or(previous_numerator) as i64;
    let comparable = sample_count >= min_samples && previous_samples >= min_samples;
    Metric {
        key: key.into(),
        label: label.into(),
        value,
        unit: unit.into(),
        numerator,
        denominator,
        sample_count,
        previous_value,
        previous_numerator,
        previous_denominator,
        change: value
            .zip(previous_value)
            .map(|(current, previous)| current - previous),
        change_pp: if unit == "%" && comparable {
            value
                .zip(previous_value)
                .map(|(current, previous)| current - previous)
        } else {
            None
        },
        trend_allowed: comparable,
        disputed,
        formula: formula.into(),
        gaps: vec![],
        details: json!({}),
        rule_version: format!("v{version}"),
        updated_at,
        peer_median: None,
        peer_count: None,
    }
}

pub(super) fn calculate(
    current: &[Fact],
    previous: &[Fact],
    min_samples: i64,
    disputed: &HashSet<String>,
    version: i32,
    updated_at: Option<DateTime<Utc>>,
) -> Vec<Metric> {
    let delivery = count(current, "delivery");
    let previous_delivery = count(previous, "delivery");
    let delivered = sum(delivery.iter().filter_map(|fact| numeric(fact)));
    let previous_delivered = sum(previous_delivery.iter().filter_map(|fact| numeric(fact)));
    let mut output = base_metric(
        "delivery",
        "工作产出",
        "项",
        "按完成日统计有效交付项；同阶段同清单项只计一次",
        delivered,
        None,
        previous_delivered,
        None,
        min_samples,
        disputed.contains("delivery"),
        version,
        updated_at,
    );
    output.sample_count = delivered as i64;
    output.value = (!delivery.is_empty()).then_some(delivered);
    output.previous_value = (!previous_delivery.is_empty()).then_some(previous_delivered);
    output.change = output
        .value
        .zip(output.previous_value)
        .map(|(current, previous)| current - previous);
    output.trend_allowed = false;
    output.change_pp = None;
    let unknown_delivery = delivery
        .iter()
        .filter(|fact| fact.membership_id.is_none())
        .count();
    if unknown_delivery > 0 {
        output.gaps.push(format!(
            "{unknown_delivery} 项成果待确认归属，仅计入团队合计"
        ));
    }
    let unplanned = count(current, "task_completed");
    output.details = json!({"unplanned_completed":unplanned.iter().filter(|fact| numeric(fact)==Some(1.0)).count(),
        "agent_completed":unplanned.iter().filter(|fact| fact.metadata.get("agent_delegated").and_then(Value::as_bool)==Some(true)).count()});

    let due = count(current, "task_due");
    let previous_due = count(previous, "task_due");
    let due_values: Vec<f64> = due.iter().filter_map(|fact| numeric(fact)).collect();
    let previous_due_values: Vec<f64> = previous_due
        .iter()
        .filter_map(|fact| numeric(fact))
        .collect();
    let on_time = sum(due_values.iter().copied());
    let previous_on_time = sum(previous_due_values.iter().copied());
    let mut efficiency = base_metric(
        "efficiency",
        "工作效率",
        "%",
        "截止时已完成数 ÷ 本期到期有效任务数；逾期未完进入分母",
        on_time,
        Some(due_values.len() as f64),
        previous_on_time,
        Some(previous_due_values.len() as f64),
        min_samples,
        disputed.contains("efficiency") || disputed.contains("on_time"),
        version,
        updated_at,
    );
    let unknown_due = due.len() - due_values.len();
    if unknown_due > 0 {
        efficiency.gaps.push(format!(
            "{unknown_due} 项历史责任或期限不明，未计入个人比例"
        ));
    }
    let (cc, pc, cs, ps) = comparable_rates(&due, &previous_due);
    efficiency.change_pp = cc.zip(pc).map(|(current, previous)| current - previous);
    efficiency.trend_allowed = cs >= min_samples && ps >= min_samples;
    efficiency.details = json!({"late":due_values.iter().filter(|value| **value==0.0).count(),
        "waiting_external":due.iter().filter(|fact| fact.metadata.get("waiting_external").and_then(Value::as_bool)==Some(true)).count(),
        "comparable_current":cc,"comparable_previous":pc,"comparable_samples":[cs,ps]});

    let reviews = count(current, "first_review");
    let previous_reviews = count(previous, "first_review");
    let review_values: Vec<f64> = reviews.iter().filter_map(|fact| numeric(fact)).collect();
    let previous_review_values: Vec<f64> = previous_reviews
        .iter()
        .filter_map(|fact| numeric(fact))
        .collect();
    let passed = sum(review_values.iter().copied());
    let previous_passed = sum(previous_review_values.iter().copied());
    let mut quality = base_metric(
        "quality",
        "工作质量",
        "%",
        "首次通过数 ÷ 首次评审总数；退回后重提不增加分母",
        passed,
        Some(review_values.len() as f64),
        previous_passed,
        Some(previous_review_values.len() as f64),
        min_samples,
        disputed.contains("quality") || disputed.contains("first_pass"),
        version,
        updated_at,
    );
    let unknown_review = reviews.len() - review_values.len();
    if unknown_review > 0 {
        quality
            .gaps
            .push(format!("{unknown_review} 项首次评审归属不明，未计入"));
    }
    let (cc, pc, cs, ps) = comparable_rates(&reviews, &previous_reviews);
    quality.change_pp = cc.zip(pc).map(|(current, previous)| current - previous);
    quality.trend_allowed = cs >= min_samples && ps >= min_samples;
    let labor = count(current, "labor");
    let previous_labor = count(previous, "labor");
    let labor_minutes = sum(labor.iter().filter_map(|fact| numeric(fact)));
    let previous_labor_minutes = sum(previous_labor.iter().filter_map(|fact| numeric(fact)));
    let rework = sum(labor
        .iter()
        .filter(|fact| fact.metadata.get("kind").and_then(Value::as_str) == Some("rework"))
        .filter_map(|fact| numeric(fact)));
    let previous_rework = sum(previous_labor
        .iter()
        .filter(|fact| fact.metadata.get("kind").and_then(Value::as_str) == Some("rework"))
        .filter_map(|fact| numeric(fact)));
    quality.details = json!({"rework_minutes":rework,"labor_minutes":labor_minutes,
        "rework_rate":percent(rework,labor_minutes),"previous_rework_rate":percent(previous_rework,previous_labor_minutes),
        "comparable_current":cc,"comparable_previous":pc,"comparable_samples":[cs,ps]});

    let contributions = count(current, "review_contribution");
    let previous_contributions = count(previous, "review_contribution");
    let mut collaboration = base_metric(
        "collaboration",
        "协作贡献",
        "次",
        "按实际评审人统计已办评审轮次，同人同轮只计一次",
        contributions.len() as f64,
        None,
        previous_contributions.len() as f64,
        None,
        min_samples,
        disputed.contains("collaboration"),
        version,
        updated_at,
    );
    collaboration.sample_count = contributions.len() as i64;
    collaboration.value = (!contributions.is_empty()).then_some(contributions.len() as f64);
    collaboration.previous_value =
        (!previous_contributions.is_empty()).then_some(previous_contributions.len() as f64);
    collaboration.change = collaboration
        .value
        .zip(collaboration.previous_value)
        .map(|(current, previous)| current - previous);
    collaboration.trend_allowed = false;
    collaboration.change_pp = None;
    let responses: Vec<f64> = count(current, "pr_response")
        .iter()
        .filter_map(|fact| numeric(fact))
        .collect();
    collaboration.details = json!({"pr_response_median_minutes":median_minutes(&responses),"pr_response_samples":responses.len()});

    let mut growth = base_metric(
        "growth",
        "个人成长",
        "",
        "仅比较同类任务；任一期样本不足时只列事实",
        0.0,
        None,
        0.0,
        None,
        min_samples,
        disputed.contains("growth"),
        version,
        updated_at,
    );
    growth.value = None;
    growth.previous_value = None;
    growth.change = None;
    growth.sample_count = efficiency.sample_count + quality.sample_count;
    growth.trend_allowed = efficiency.trend_allowed || quality.trend_allowed;
    growth.details = json!({"on_time_change_pp":efficiency.change_pp,"first_pass_change_pp":quality.change_pp,
        "sample_threshold":min_samples,"note":"百分点变化不代表个人责任归因"});

    let delegations = count(current, "delegation");
    let previous_delegations = count(previous, "delegation");
    let delegation_values: Vec<f64> = delegations
        .iter()
        .filter_map(|fact| numeric(fact))
        .collect();
    let previous_delegation_values: Vec<f64> = previous_delegations
        .iter()
        .filter_map(|fact| numeric(fact))
        .collect();
    let succeeded = sum(delegation_values.iter().copied());
    let previous_succeeded = sum(previous_delegation_values.iter().copied());
    let mut ai = base_metric(
        "ai",
        "AI 应用",
        "%",
        "成功委托数 ÷（成功与失败委托数）；取消和执行中单列",
        succeeded,
        Some(delegation_values.len() as f64),
        previous_succeeded,
        Some(previous_delegation_values.len() as f64),
        min_samples,
        disputed.contains("ai"),
        version,
        updated_at,
    );
    if delegations.is_empty() {
        ai.gaps.push("未使用".into());
    }
    ai.details = json!({"cancelled":delegations.iter().filter(|fact| fact.metadata.get("status").and_then(Value::as_str)==Some("cancelled")).count(),
        "running":delegations.iter().filter(|fact| matches!(fact.metadata.get("status").and_then(Value::as_str),Some("queued"|"running"|"waiting_action"))).count()});
    vec![output, efficiency, quality, collaboration, growth, ai]
}

fn median_minutes(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let mut values = values.to_vec();
    values.sort_by(|a, b| a.total_cmp(b));
    let middle = values.len() / 2;
    let seconds = if values.len() % 2 == 0 {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    };
    Some((seconds / 60.0 * 100.0).round() / 100.0)
}

pub(super) fn metric<'a>(metrics: &'a [Metric], key: &str) -> Option<&'a Metric> {
    let normalized = match key {
        "on_time" => "efficiency",
        "first_pass" | "rework" => "quality",
        "pr_response" => "collaboration",
        other => other,
    };
    metrics.iter().find(|metric| metric.key == normalized)
}

pub(super) fn month_last(start: NaiveDate) -> NaiveDate {
    super::sync::shift_months(start, 1).pred_opt().unwrap()
}

pub(super) fn trend_point(month: NaiveDate, facts: &[Fact]) -> TrendPoint {
    let metrics = calculate(facts, &[], 5, &HashSet::new(), 1, None);
    let delivery = metrics.iter().find(|item| item.key == "delivery").unwrap();
    let efficiency = metrics
        .iter()
        .find(|item| item.key == "efficiency")
        .unwrap();
    let quality = metrics.iter().find(|item| item.key == "quality").unwrap();
    let ai = metrics.iter().find(|item| item.key == "ai").unwrap();
    TrendPoint {
        month: month.format("%Y-%m").to_string(),
        from: month,
        to: month_last(month),
        complete: true,
        delivery: delivery.value.unwrap_or(0.0) as i64,
        on_time_rate: efficiency.value,
        on_time_samples: efficiency.sample_count,
        first_pass_rate: quality.value,
        first_pass_samples: quality.sample_count,
        rework_rate: quality.details.get("rework_rate").and_then(Value::as_f64),
        ai_success_rate: ai.value,
        ai_samples: ai.sample_count,
    }
}

pub(super) fn evidence_ids(facts: &[Fact], key: &str) -> Vec<Uuid> {
    let kinds: &[&str] = match key {
        "delivery" => &["delivery"],
        "efficiency" => &["task_due"],
        "quality" => &["first_review"],
        "collaboration" => &["review_contribution", "pr_response"],
        "ai" => &["delegation"],
        _ => &[],
    };
    facts
        .iter()
        .filter(|fact| kinds.contains(&fact.fact_type.as_str()))
        .filter(|fact| numeric(fact) == Some(0.0))
        .take(20)
        .map(|fact| fact.id)
        .collect()
}
