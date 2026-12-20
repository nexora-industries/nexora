use super::plan::*;
use super::project::{Loaded, has_action, view_for};
use super::workflow::FULL_RANGE;
use super::workflow::effective_range;
use super::workflow::flow_of;
use super::*;
use chrono::{NaiveDate, Utc};
use std::collections::{HashMap, HashSet};

const BLOCKER_KINDS: [&str; 7] = [
    "missing_date",
    "missing_owner",
    "dependency_cycle",
    "dependency_conflict",
    "dependency_missing",
    "needs_relink",
    "missing_record",
];
const RISK_PRIORITY: [&str; 14] = [
    "overdue",
    "beyond_stage",
    "dependency_cycle",
    "dependency_conflict",
    "dependency_missing",
    "stale_run",
    "needs_relink",
    "missing_record",
    "missing_date",
    "missing_owner",
    "tentative",
    "run_ambiguity",
    "at_risk",
    "unscheduled",
];

pub(super) fn is_blocker_kind(kind: &str) -> bool {
    BLOCKER_KINDS.contains(&kind)
}

#[derive(Default, Clone, Debug)]
pub(super) struct PlanFilter {
    pub batch: Option<Uuid>,
    pub owner: Option<Uuid>,
    pub risk: Option<String>,
    pub record: Option<Uuid>,
    pub q: Option<String>,
}

impl PlanFilter {
    fn active(&self) -> bool {
        self.batch.is_some()
            || self.owner.is_some()
            || self.risk.as_deref().is_some_and(risky_filter)
            || self.record.is_some()
            || self.q.as_deref().is_some_and(|q| !q.trim().is_empty())
    }
}

fn risky_filter(value: &str) -> bool {
    !matches!(value.trim(), "" | "all" | "false" | "0")
}

fn risk_matches(kinds: &[String], state: &str, filter: &str) -> bool {
    let filter = filter.trim();
    if !risky_filter(filter) {
        return true;
    }
    match filter {
        "true" | "1" | "any" => !kinds.is_empty(),
        "blocker" | "blockers" => kinds.iter().any(|kind| is_blocker_kind(kind)),
        "at_risk" | "warning" | "warnings" => {
            kinds.iter().any(|kind| {
                !is_blocker_kind(kind)
                    && matches!(
                        kind.as_str(),
                        "overdue"
                            | "beyond_stage"
                            | "stale_run"
                            | "tentative"
                            | "run_ambiguity"
                            | "dependency_pending"
                    )
            }) || state == "at_risk"
        }
        other => kinds.iter().any(|kind| kind == other) || state == other,
    }
}

pub(super) struct BuiltPlan {
    pub views: Vec<PlanItemView>,
    pub index: HashMap<Uuid, usize>,
    pub risks: Vec<PlanRisk>,
    pub summary: PlanSummary,
    pub visibility: PlanVisibility,
    pub children: HashMap<Uuid, Vec<Uuid>>,
    pub roots: Vec<Uuid>,
    pub hidden_children: HashMap<Uuid, i64>,
    pub hidden_required_by_stage: HashMap<Uuid, i64>,
}

#[derive(Clone, Default)]
struct Fact {
    done: bool,
    state: String,
    effective_link: Option<usize>,
    stale: bool,
    in_progress: bool,
    actual_start: Option<chrono::DateTime<Utc>>,
    actual_end: Option<chrono::DateTime<Utc>>,
    forecast_end: Option<NaiveDate>,
    progress: Option<PlanProgress>,
    record_items: Vec<Uuid>,
}

fn empty_progress(mode: &str, text: &str) -> PlanProgress {
    PlanProgress {
        mode: mode.to_owned(),
        completed: 0,
        total: 0,
        partial: false,
        text: text.to_owned(),
    }
}

fn find_parent_record<'a>(
    item: &ItemRow,
    items_by_id: &'a HashMap<Uuid, &'a ItemRow>,
) -> Option<&'a ItemRow> {
    let mut parent = item.parent_id;
    while let Some(pid) = parent {
        let p = items_by_id.get(&pid)?;
        if p.item_type == "record" {
            return Some(p);
        }
        parent = p.parent_id;
    }
    None
}

fn ancestor_stage(item: &ItemRow, items_by_id: &HashMap<Uuid, &ItemRow>) -> Option<Uuid> {
    let mut parent = item.parent_id;
    while let Some(pid) = parent {
        let p = items_by_id.get(&pid)?;
        if p.item_type == "stage" {
            return Some(p.id);
        }
        parent = p.parent_id;
    }
    None
}

fn target_revision(item: &ItemRow, items_by_id: &HashMap<Uuid, &ItemRow>) -> Option<i32> {
    item.record_revision
        .or_else(|| find_parent_record(item, items_by_id).and_then(|p| p.record_revision))
}

fn target_flow_range<'a>(
    item: &'a ItemRow,
    items_by_id: &'a HashMap<Uuid, &'a ItemRow>,
) -> (Option<&'a str>, Option<&'a str>) {
    if item.flow_key.is_some() || item.range_key.is_some() || item.item_type != "node" {
        return (item.flow_key.as_deref(), item.range_key.as_deref());
    }
    match find_parent_record(item, items_by_id) {
        Some(parent) => (parent.flow_key.as_deref(), parent.range_key.as_deref()),
        None => (None, None),
    }
}

fn link_matches(item: &ItemRow, link: &LinkRow, items_by_id: &HashMap<Uuid, &ItemRow>) -> bool {
    let (flow, range) = target_flow_range(item, items_by_id);
    if flow.is_some_and(|flow| flow != link.instance_flow_key) {
        return false;
    }
    if range.is_some_and(|range| range != link.instance_range_key) {
        return false;
    }
    if let Some(revision) = target_revision(item, items_by_id)
        && link.input_revision != Some(revision)
    {
        return false;
    }
    true
}

fn effective_link_for(
    item: &ItemRow,
    items_by_id: &HashMap<Uuid, &ItemRow>,
    children_all: &HashMap<Uuid, Vec<Uuid>>,
    active_by_item: &HashMap<Uuid, usize>,
    links: &[LinkRow],
) -> (Option<usize>, Option<&'static str>, bool) {
    if let Some(idx) = active_by_item.get(&item.id) {
        return (Some(*idx), Some("self"), false);
    }
    if item.item_type == "record" {
        let mut found: Vec<usize> = children_all
            .get(&item.id)
            .into_iter()
            .flatten()
            .filter_map(|cid| active_by_item.get(cid).copied())
            .collect();
        found.sort_by_key(|idx| links[*idx].linked_at);
        found.dedup();
        if let Some(idx) = found.last() {
            let mut ambiguous = false;
            if let Some(first) = found.first() {
                ambiguous = found
                    .iter()
                    .any(|pos| links[*first].instance_id != links[*pos].instance_id);
            }
            return (Some(*idx), Some("child"), ambiguous);
        }
    }
    if item.item_type == "node" {
        let mut parent = item.parent_id;
        while let Some(pid) = parent {
            if let Some(idx) = active_by_item.get(&pid) {
                return (Some(*idx), Some("parent"), false);
            }
            parent = items_by_id.get(&pid).and_then(|p| p.parent_id);
        }
    }
    (None, None, false)
}

fn item_visible(
    id: Uuid,
    items_by_id: &HashMap<Uuid, &ItemRow>,
    base: &HashMap<Uuid, bool>,
    memo: &mut HashMap<Uuid, bool>,
) -> bool {
    if let Some(value) = memo.get(&id) {
        return *value;
    }
    let value = base.get(&id).copied().unwrap_or(false)
        && items_by_id
            .get(&id)
            .and_then(|item| item.parent_id)
            .is_none_or(|parent| item_visible(parent, items_by_id, base, memo));
    memo.insert(id, value);
    value
}

fn has_cycle_from(start: Uuid, items_by_id: &HashMap<Uuid, &ItemRow>, stack: &[Uuid]) -> bool {
    let Some(item) = items_by_id.get(&start) else {
        return false;
    };
    for pred in &item.predecessor_ids {
        if *pred == start || stack.contains(pred) {
            return true;
        }
        let mut next = stack.to_vec();
        next.push(*pred);
        if items_by_id.contains_key(pred) && has_cycle_from(*pred, items_by_id, &next) {
            return true;
        }
    }
    false
}

fn cycle_members(items_by_id: &HashMap<Uuid, &ItemRow>) -> HashSet<Uuid> {
    let mut out = HashSet::new();
    for id in items_by_id.keys() {
        if has_cycle_from(*id, items_by_id, &[]) {
            out.insert(*id);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn make_risk(
    item: &ItemRow,
    stage_id: Option<Uuid>,
    kind: &str,
    severity: &str,
    message: String,
    date: Option<NaiveDate>,
    overflow_days: Option<i64>,
    downstream_date: Option<NaiveDate>,
    predecessor_id: Option<Uuid>,
) -> PlanRisk {
    PlanRisk {
        kind: kind.to_owned(),
        severity: severity.to_owned(),
        item_id: item.id,
        item_type: item.item_type.clone(),
        item_title: item.title.clone(),
        record_id: item.record_id,
        stage_id,
        message,
        date,
        overflow_days,
        downstream_date,
        predecessor_id,
    }
}

fn has_any_date(
    item: &ItemRow,
    children: Option<&Vec<Uuid>>,
    items_by_id: &HashMap<Uuid, &ItemRow>,
) -> bool {
    if item.planned_start.is_some()
        || item.planned_end.is_some()
        || item.expected_end.is_some()
        || item.locked
    {
        return true;
    }
    if item.item_type == "record"
        && let Some(children) = children
    {
        return children.iter().any(|cid| {
            items_by_id.get(cid).is_some_and(|child| {
                child.planned_start.is_some()
                    || child.planned_end.is_some()
                    || child.expected_end.is_some()
            })
        });
    }
    false
}

fn effective_start(
    item: &ItemRow,
    children: Option<&Vec<Uuid>>,
    items_by_id: &HashMap<Uuid, &ItemRow>,
) -> Option<NaiveDate> {
    if item.planned_start.is_some() {
        return item.planned_start;
    }
    if item.item_type == "record" {
        return children.and_then(|children| {
            children
                .iter()
                .filter_map(|cid| items_by_id.get(cid).and_then(|child| child.planned_start))
                .min()
        });
    }
    None
}

fn aggregate_sort(mut kinds: Vec<String>) -> Vec<String> {
    kinds.sort_by_key(|kind| {
        RISK_PRIORITY
            .iter()
            .position(|item| item == kind)
            .unwrap_or(RISK_PRIORITY.len())
    });
    kinds.dedup();
    kinds
}

fn tag_item(
    item: &ItemRow,
    data: &LoadedPlanData,
    loaded: &Loaded,
    edit_map: &HashMap<Uuid, bool>,
    views: &HashMap<Uuid, PlanItemView>,
) -> PlanItemView {
    let (flow_name, range_name, node_name) = resolve_flow_names(
        loaded,
        item.flow_key.as_deref(),
        item.range_key.as_deref(),
        item.node_key.as_deref(),
    );
    let record = item.record_id.and_then(|id| data.records.get(&id));
    let record_visible = record.is_some_and(|record| record.deleted_at.is_none());
    let owner = item
        .owner_membership_id
        .and_then(|id| data.members.get(&id));
    let owner_valid = valid_owner(&data.members, item.owner_membership_id);
    let batch_title = item
        .batch_ref
        .and_then(|id| data.records.get(&id))
        .map(|record| record.title.clone());
    let predecessor_titles: Vec<String> = item
        .predecessor_ids
        .iter()
        .filter_map(|id| views.get(id).map(|view| view.title.clone()))
        .collect();
    let can_edit = !loaded.row.archived
        && if matches!(item.item_type.as_str(), "stage" | "milestone") {
            loaded.role == "owner"
        } else {
            match item.record_id {
                Some(id) => edit_map.get(&id).copied().unwrap_or(false),
                None => loaded.role == "owner",
            }
        };
    PlanItemView {
        id: item.id,
        parent_id: item.parent_id,
        item_type: item.item_type.clone(),
        title: item.title.clone(),
        description: item.description.clone(),
        batch_ref: item.batch_ref,
        batch_title,
        record_id: item.record_id,
        record_title: record
            .filter(|_| record_visible)
            .map(|record| record.title.clone()),
        record_view_key: record
            .filter(|_| record_visible)
            .map(|record| record.view_key.clone()),
        record_revision: item.record_revision,
        confirmed_version: item.confirmed_version.clone(),
        flow_key: item.flow_key.clone(),
        flow_name,
        range_key: item.range_key.clone(),
        range_name,
        node_key: item.node_key.clone(),
        node_name: node_name.or_else(|| (item.item_type == "node").then(|| item.title.clone())),
        planned_start: item.planned_start,
        planned_end: item.planned_end,
        expected_end: item.expected_end,
        forecast_end: None,
        plan_days: item.plan_days,
        owner_membership_id: item.owner_membership_id,
        owner_name: owner.map(|member| member.name.clone()),
        owner_valid,
        locked: item.locked,
        tentative: item.tentative,
        voucher_ref: item.voucher_ref.clone(),
        completion_basis: item.completion_basis.clone(),
        sort_order: item.sort_order,
        predecessor_ids: item.predecessor_ids.clone(),
        predecessor_titles,
        state: String::new(),
        done: false,
        risk: None,
        risk_kinds: vec![],
        has_blocker: false,
        risks: vec![],
        progress: empty_progress("none", ""),
        actual_start: None,
        actual_end: None,
        children_count: 0,
        can_edit,
        active_run: None,
        links: vec![],
        scopes: vec![],
        work_calendar: TIMEZONE_LABEL.to_owned(),
    }
}

fn link_view(link: &LinkRow, effective: bool, stale: bool) -> PlanRunLinkView {
    PlanRunLinkView {
        id: link.id,
        item_id: link.item_id,
        instance_id: link.instance_id,
        input_revision: link.input_revision,
        active: link.active,
        link_kind: link.link_kind.clone(),
        linked_at: link.linked_at,
        linked_by: link.linked_by,
        linked_by_name: link.linked_by_name.clone(),
        replaces_link_id: link.replaces_link_id,
        match_note: link.match_note.clone(),
        effective,
        stale,
        instance_status: link.instance_status.clone(),
        instance_flow_key: link.instance_flow_key.clone(),
        instance_range_key: link.instance_range_key.clone(),
        started_at: link.instance_created_at,
        completed_at: link.instance_completed_at,
        exit_reached: link.exit_reached,
    }
}

pub(super) fn build_plan_views(
    loaded: &Loaded,
    today: NaiveDate,
    data: &LoadedPlanData,
    edit_map: &HashMap<Uuid, bool>,
) -> BuiltPlan {
    let items_by_id: HashMap<Uuid, &ItemRow> =
        data.items.iter().map(|item| (item.id, item)).collect();
    let mut children_all: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut roots_all = Vec::new();
    for item in &data.items {
        match item.parent_id {
            Some(parent) => children_all.entry(parent).or_default().push(item.id),
            None => roots_all.push(item.id),
        }
    }

    // Active links, at most one per item by database constraint.
    let mut active_by_item: HashMap<Uuid, usize> = HashMap::new();
    for (idx, link) in data.links.iter().enumerate() {
        if link.active {
            active_by_item.insert(link.item_id, idx);
        }
    }

    // Record visibility follows record view grants. Owners can still see a
    // broken reference so they can repair it, but never a record view they are
    // not granted.
    let mut record_visible: HashMap<Uuid, bool> = HashMap::new();
    for (id, record) in &data.records {
        let visible = if record.deleted_at.is_some() {
            false
        } else {
            view_for(&loaded.def, &record.view_key)
                .is_some_and(|view| has_action(view, &loaded.role, "view"))
        };
        record_visible.insert(*id, visible);
    }
    let mut base_visible = HashMap::new();
    for item in &data.items {
        let visible = match item.record_id {
            Some(id) => record_visible.get(&id).copied().unwrap_or(false),
            None => true,
        };
        base_visible.insert(item.id, visible);
    }
    let mut visible_memo = HashMap::new();
    let mut visible: HashMap<Uuid, bool> = HashMap::new();
    for item in &data.items {
        let value = item_visible(item.id, &items_by_id, &base_visible, &mut visible_memo);
        visible.insert(item.id, value);
    }
    let hidden_items = data.items.iter().filter(|item| !visible[&item.id]).count() as i64;

    // Scope visibility and hidden required counts.
    let mut hidden_required_by_stage: HashMap<Uuid, i64> = HashMap::new();
    let mut hidden_required_scopes = 0i64;
    let mut scope_visible: HashMap<Uuid, bool> = HashMap::new();
    for scope in &data.scopes {
        let stage_visible = visible.get(&scope.stage_item_id).copied().unwrap_or(false);
        let rec_visible = record_visible
            .get(&scope.record_id)
            .copied()
            .unwrap_or(false);
        let is_visible = scope.removed_at.is_none() && stage_visible && rec_visible;
        scope_visible.insert(scope.id, is_visible);
        if scope.removed_at.is_none() && scope.required && !is_visible {
            hidden_required_scopes += 1;
            *hidden_required_by_stage
                .entry(scope.stage_item_id)
                .or_default() += 1;
        }
    }

    let mut facts: HashMap<Uuid, Fact> = HashMap::new();
    let mut own_risks: HashMap<Uuid, Vec<PlanRisk>> = HashMap::new();

    // Pass 1: node runs, records and milestone vouchers.
    for item in &data.items {
        if !visible[&item.id] {
            continue;
        }
        let mut fact = Fact::default();
        let (link_idx, _, ambiguous) = effective_link_for(
            item,
            &items_by_id,
            &children_all,
            &active_by_item,
            &data.links,
        );
        fact.effective_link = link_idx;
        let stale = ambiguous
            || link_idx.is_some_and(|idx| !link_matches(item, &data.links[idx], &items_by_id));
        fact.stale = stale;
        if ambiguous {
            own_risks.entry(item.id).or_default().push(make_risk(
                item,
                ancestor_stage(item, &items_by_id),
                "run_ambiguity",
                "warning",
                "存在多个有效运行关联，无法确定当前有效实例，请人工绑定".into(),
                None,
                None,
                None,
                None,
            ));
        }
        match item.item_type.as_str() {
            "node" => {
                if let Some(idx) = link_idx {
                    let link = &data.links[idx];
                    if let Some(run) = data
                        .node_runs
                        .get(&(link.instance_id, item.node_key.clone().unwrap_or_default()))
                    {
                        fact.actual_start = Some(run.created_at);
                        fact.done = run.status == "completed"
                            && link.instance_status != "cancelled"
                            && !stale;
                        fact.actual_end = if run.status == "completed" {
                            run.completed_at
                        } else {
                            None
                        };
                        fact.in_progress = run.status == "active"
                            && matches!(link.instance_status.as_str(), "running" | "blocked");
                    }
                }
                fact.forecast_end = item.expected_end.or(item.planned_end);
            }
            "record" => {
                if let Some(idx) = link_idx {
                    let link = &data.links[idx];
                    fact.actual_start = Some(link.instance_created_at);
                    fact.actual_end = link.instance_completed_at;
                    fact.done = link.instance_status == "completed"
                        && (link.instance_range_key == FULL_RANGE || link.exit_reached)
                        && !stale;
                    fact.in_progress = link.instance_status == "running" && !stale;
                }
            }
            "milestone" => {
                fact.done = !item.voucher_ref.trim().is_empty();
            }
            _ => {}
        }
        facts.insert(item.id, fact);
    }

    // Record forecast and node progress.
    for item in &data.items {
        if !visible[&item.id] || item.item_type != "record" {
            continue;
        }
        let child_ids = children_all.get(&item.id).cloned().unwrap_or_default();
        let node_children: Vec<Uuid> = child_ids
            .into_iter()
            .filter(|cid| {
                items_by_id
                    .get(cid)
                    .is_some_and(|child| child.item_type == "node")
            })
            .collect();
        let child_max = node_children
            .iter()
            .filter_map(|cid| facts.get(cid).and_then(|fact| fact.forecast_end))
            .max();
        let forecast = [item.expected_end, item.planned_end, child_max]
            .into_iter()
            .flatten()
            .max();
        let nodes_done = node_children
            .iter()
            .filter(|cid| facts.get(cid).is_some_and(|fact| fact.done))
            .count() as i32;
        let total = node_children.len() as i32;
        let fact = facts.get_mut(&item.id).expect("record fact");
        fact.forecast_end = forecast;
        fact.record_items = node_children.clone();
        let done = fact.done;
        let text = if done {
            "已完成".to_owned()
        } else if total > 0 {
            format!("{nodes_done}/{total} 节点完成")
        } else if fact.in_progress {
            "进行中".to_owned()
        } else if fact.stale {
            "运行版本已过期".to_owned()
        } else if forecast.is_some() {
            "待开始".to_owned()
        } else {
            "待排期".to_owned()
        };
        let mode = if total > 0 { "nodes" } else { "single" };
        fact.progress = Some(PlanProgress {
            mode: mode.to_owned(),
            completed: if total > 0 {
                nodes_done
            } else {
                i32::from(done)
            },
            total: if total > 0 { total } else { 1 },
            partial: false,
            text,
        });
    }

    // Node progress.
    for item in &data.items {
        if !visible[&item.id] || item.item_type != "node" {
            continue;
        }
        let fact = facts.get(&item.id).expect("node fact");
        let done = fact.done;
        let stale = fact.stale;
        let in_progress = fact.in_progress;
        let forecast = fact.forecast_end;
        let text = if done {
            "已完成".to_owned()
        } else if in_progress {
            "进行中".to_owned()
        } else if stale {
            "运行版本已过期".to_owned()
        } else if item.tentative {
            "待定".to_owned()
        } else if item.planned_start.is_none() || item.planned_end.is_none() {
            "待排期".to_owned()
        } else if forecast.is_some_and(|date| date < today) {
            "已逾期".to_owned()
        } else {
            "已排期".to_owned()
        };
        let fact = facts.get_mut(&item.id).expect("node fact");
        fact.progress = Some(PlanProgress {
            mode: "single".to_owned(),
            completed: i32::from(done),
            total: 1,
            partial: false,
            text,
        });
    }

    // Milestone progress.
    for item in &data.items {
        if !visible[&item.id] || item.item_type != "milestone" {
            continue;
        }
        let fact = facts.get_mut(&item.id).expect("milestone fact");
        fact.forecast_end = [item.expected_end, item.planned_end]
            .into_iter()
            .flatten()
            .max();
        let done = fact.done;
        fact.progress = Some(PlanProgress {
            mode: "milestone".to_owned(),
            completed: i32::from(done),
            total: 1,
            partial: false,
            text: if done {
                "已登记凭证".into()
            } else {
                "待登记凭证".into()
            },
        });
    }

    // Pass 2: stage scopes.
    let mut record_item_by_stage_record: HashMap<(Uuid, Uuid), Uuid> = HashMap::new();
    for item in &data.items {
        if item.item_type == "record"
            && visible[&item.id]
            && let (Some(stage), Some(record)) = (item.parent_id, item.record_id)
        {
            record_item_by_stage_record
                .entry((stage, record))
                .or_insert(item.id);
        }
    }
    let mut scope_complete: HashMap<Uuid, bool> = HashMap::new();
    let mut stage_progress_raw: HashMap<Uuid, (i32, i32, i32, i32, i32, i32)> = HashMap::new();
    for item in &data.items {
        if !visible[&item.id] || item.item_type != "stage" {
            continue;
        }
        let stage_scopes: Vec<&ScopeRow> = data
            .scopes
            .iter()
            .filter(|scope| scope.stage_item_id == item.id && scope.removed_at.is_none())
            .collect();
        let hidden_required = hidden_required_by_stage.get(&item.id).copied().unwrap_or(0) as i32;
        let mut required_total = 0i32;
        let mut required_done = 0i32;
        let mut optional_total = 0i32;
        let mut optional_done = 0i32;
        let mut active_visible = 0i32;
        let mut actual_start: Option<chrono::DateTime<Utc>> = None;
        let mut forecast_candidates: Vec<NaiveDate> = vec![];
        for scope in &stage_scopes {
            if !scope_visible.get(&scope.id).copied().unwrap_or(false) {
                continue;
            }
            active_visible += 1;
            let record_item_id = scope
                .record_item_id
                .filter(|id| visible.get(id).copied().unwrap_or(false))
                .or_else(|| {
                    record_item_by_stage_record
                        .get(&(item.id, scope.record_id))
                        .copied()
                });
            let mut completed = false;
            if let Some(rid) = record_item_id
                && let Some(record_item) = items_by_id.get(&rid)
                && let Some(fact) = facts.get(&rid)
            {
                if let Some(start) = fact.actual_start {
                    actual_start = Some(actual_start.map_or(start, |current| current.min(start)));
                }
                let range_ok = match fact.effective_link {
                    Some(idx) => {
                        let link = &data.links[idx];
                        scope
                            .flow_key
                            .as_ref()
                            .is_none_or(|flow| *flow == link.instance_flow_key)
                            && scope
                                .range_key
                                .as_ref()
                                .is_none_or(|range| *range == link.instance_range_key)
                    }
                    None => scope.flow_key.is_none() && scope.range_key.is_none(),
                };
                completed = fact.done
                    && record_item.record_revision == Some(scope.record_revision)
                    && range_ok;
            }
            scope_complete.insert(scope.id, completed);
            if !completed
                && let Some(rid) = record_item_id
                && let Some(end) = facts.get(&rid).and_then(|fact| fact.forecast_end)
            {
                forecast_candidates.push(end);
            }
            if scope.required {
                required_total += 1;
                if completed {
                    required_done += 1;
                }
            } else {
                optional_total += 1;
                if completed {
                    optional_done += 1;
                }
            }
        }
        let done = hidden_required == 0 && required_total > 0 && required_done == required_total;
        let forecast = [
            item.expected_end,
            item.planned_end,
            forecast_candidates.into_iter().max(),
        ]
        .into_iter()
        .flatten()
        .max();
        let mut actual_end = None;
        if done {
            actual_end = stage_scopes
                .iter()
                .filter_map(|scope| {
                    if !scope_visible.get(&scope.id).copied().unwrap_or(false) {
                        return None;
                    }
                    let rid = scope
                        .record_item_id
                        .filter(|id| visible.get(id).copied().unwrap_or(false))
                        .or_else(|| {
                            record_item_by_stage_record
                                .get(&(item.id, scope.record_id))
                                .copied()
                        })?;
                    facts.get(&rid).and_then(|fact| fact.actual_end)
                })
                .max();
        }
        let fact = facts.get_mut(&item.id).expect("stage fact");
        fact.done = done;
        fact.forecast_end = forecast;
        fact.actual_start = actual_start;
        fact.actual_end = actual_end;
        let partial = hidden_required > 0;
        let text = if required_total == 0 {
            if active_visible == 0 && !partial {
                "未纳入记录".to_owned()
            } else {
                "未纳入必需记录".to_owned()
            }
        } else {
            format!("{required_done}/{required_total}")
        };
        let text = if partial {
            format!("{text}（另有 {hidden_required} 项必需记录不可见）")
        } else {
            text
        };
        fact.progress = Some(PlanProgress {
            mode: "scopes".to_owned(),
            completed: required_done,
            total: required_total,
            partial,
            text,
        });
        stage_progress_raw.insert(
            item.id,
            (
                required_total,
                required_done,
                optional_total,
                optional_done,
                hidden_required,
                active_visible,
            ),
        );
    }

    // Pass 3: risk checks.
    let cycles = cycle_members(&items_by_id);
    let root_downstream: Vec<&ItemRow> = roots_all
        .iter()
        .filter_map(|id| items_by_id.get(id).copied())
        .filter(|item| !matches!(item.item_type.as_str(), "record"))
        .collect();
    for item in &data.items {
        if !visible[&item.id] {
            continue;
        }
        let stage_id = ancestor_stage(item, &items_by_id);
        let parent_stage = stage_id.and_then(|id| items_by_id.get(&id).copied());
        let children = children_all.get(&item.id);
        let fact = facts.get(&item.id).expect("fact exists");
        let done = fact.done;
        let forecast = fact.forecast_end;
        let mut push = |kind: &str,
                        severity: &str,
                        message: String,
                        date: Option<NaiveDate>,
                        overflow_days: Option<i64>,
                        downstream_date: Option<NaiveDate>,
                        predecessor_id: Option<Uuid>| {
            own_risks.entry(item.id).or_default().push(make_risk(
                item,
                stage_id,
                kind,
                severity,
                message,
                date,
                overflow_days,
                downstream_date,
                predecessor_id,
            ));
        };

        // Missing or deleted main record.
        let missing_record = item.record_id.is_some_and(|id| {
            data.records
                .get(&id)
                .is_none_or(|record| record.deleted_at.is_some())
        });
        if missing_record {
            push(
                "missing_record",
                "blocker",
                "关联记录不存在或已删除，请重新关联".into(),
                None,
                None,
                None,
                None,
            );
        }

        // Template mapping after an upgrade.
        if item.item_type == "node" {
            let flow_ok = item
                .flow_key
                .as_deref()
                .and_then(|key| flow_of(&loaded.def, key))
                .is_some();
            let mut mapped = flow_ok && item.node_key.is_some();
            if mapped
                && let Some(flow) = item
                    .flow_key
                    .as_deref()
                    .and_then(|key| flow_of(&loaded.def, key))
            {
                mapped = item
                    .node_key
                    .as_deref()
                    .is_some_and(|key| flow.nodes.iter().any(|node| node.key == key));
                if mapped
                    && let Some(range_key) = item.range_key.as_deref()
                    && range_key != FULL_RANGE
                {
                    mapped = effective_range(flow, range_key)
                        .map(|range| range.allows_node(item.node_key.as_deref().unwrap_or("")))
                        .unwrap_or(false);
                }
            }
            if !mapped {
                push(
                    "needs_relink",
                    "blocker",
                    "模板升级后流程节点无法匹配，请重新关联".into(),
                    None,
                    None,
                    None,
                    None,
                );
            }
        } else if item.item_type == "record"
            && let Some(flow_key) = item.flow_key.as_deref()
        {
            let mapped = flow_of(&loaded.def, flow_key).is_some_and(|flow| {
                item.range_key
                    .as_deref()
                    .is_none_or(|range| range == FULL_RANGE || effective_range(flow, range).is_ok())
            });
            if !mapped {
                push(
                    "needs_relink",
                    "blocker",
                    "模板升级后流程范围无法匹配，请重新关联".into(),
                    None,
                    None,
                    None,
                    None,
                );
            }
        }

        // Missing dates.
        if !done {
            let missing_message = match item.item_type.as_str() {
                "node" => {
                    let start_missing = item.planned_start.is_none();
                    let end_missing = item.planned_end.is_none();
                    if start_missing && end_missing {
                        Some("待排期：未填写计划开始和结束日期".to_owned())
                    } else if start_missing {
                        Some("待排期：缺少计划开始日期".to_owned())
                    } else if end_missing {
                        Some("待排期：缺少计划结束日期".to_owned())
                    } else {
                        None
                    }
                }
                "record" => {
                    let has_children = children.is_some_and(|list| !list.is_empty());
                    if has_children {
                        None
                    } else if item.planned_start.is_none() && item.planned_end.is_none() {
                        Some("待排期：未填写计划起止日期".to_owned())
                    } else if item.planned_start.is_none() {
                        Some("待排期：缺少计划开始日期".to_owned())
                    } else if item.planned_end.is_none() {
                        Some("待排期：缺少计划结束日期".to_owned())
                    } else {
                        None
                    }
                }
                "stage" => {
                    if item.planned_start.is_none() && item.planned_end.is_none() {
                        Some("待补计划起止日期".to_owned())
                    } else if item.planned_start.is_none() {
                        Some("待补计划开始日期".to_owned())
                    } else if item.planned_end.is_none() {
                        Some("待补计划结束日期".to_owned())
                    } else {
                        None
                    }
                }
                "milestone" => {
                    if item.planned_start.is_none() && item.planned_end.is_none() {
                        Some("待补里程碑起止日期".to_owned())
                    } else if item.planned_start.is_none() {
                        Some("待补里程碑开始日期".to_owned())
                    } else if item.planned_end.is_none() {
                        Some("待补里程碑结束日期".to_owned())
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(message) = missing_message {
                push("missing_date", "blocker", message, None, None, None, None);
            }
        }

        // Missing or invalid owner.
        if !done
            && has_any_date(item, children, &items_by_id)
            && !valid_owner(&data.members, item.owner_membership_id)
        {
            let message = if item.owner_membership_id.is_none() {
                "未指定负责人（需为有效项目成员）".to_owned()
            } else {
                "负责人已失效（需为有效项目成员）".to_owned()
            };
            push("missing_owner", "blocker", message, None, None, None, None);
        }

        // Stale linked run.
        if fact.stale {
            push(
                "stale_run",
                "warning",
                "当前有效运行基于旧版本或不同流程范围，不计入完成，请重新排期或绑定".into(),
                None,
                None,
                None,
                None,
            );
        }
        if item.tentative {
            push(
                "tentative",
                "warning",
                "条件分支尚未确定，暂列为待定".into(),
                None,
                None,
                None,
                None,
            );
        }

        // Overdue. A deadline is overdue only from the day after it passed.
        if !done {
            let (deadline, message): (Option<NaiveDate>, Option<String>) = match item
                .item_type
                .as_str()
            {
                "stage" => {
                    let required_total = stage_progress_raw.get(&item.id).map(|v| v.0).unwrap_or(0);
                    let required_done = stage_progress_raw.get(&item.id).map(|v| v.1).unwrap_or(0);
                    let remaining = (required_total - required_done).max(0);
                    (
                        item.planned_end,
                        item.planned_end.filter(|date| *date < today).map(|date| {
                            format!(
                                "阶段已超过计划结束日 {}，尚有 {remaining} 项必需记录未完成",
                                chinese_date(date)
                            )
                        }),
                    )
                }
                "record" | "milestone" => (
                    forecast,
                    forecast.filter(|date| *date < today).map(|date| {
                        format!(
                            "预计结束日 {} 已逾期 {} 天",
                            chinese_date(date),
                            (today - date).num_days()
                        )
                    }),
                ),
                "node" => (
                    forecast,
                    forecast.filter(|date| *date < today).map(|date| {
                        format!(
                            "计划结束日 {} 已逾期 {} 天",
                            chinese_date(date),
                            (today - date).num_days()
                        )
                    }),
                ),
                _ => (None, None),
            };
            if let Some(message) = message {
                push("overdue", "warning", message, deadline, None, None, None);
            }
        }

        // Forecast beyond the stage deadline and its downstream commitment.
        let beyond_target = item.item_type == "record"
            || (item.item_type == "node"
                && item
                    .parent_id
                    .and_then(|pid| items_by_id.get(&pid))
                    .is_some_and(|parent| parent.item_type == "stage"));
        if beyond_target
            && !done
            && let Some(stage) = parent_stage
            && let Some(stage_end) = stage.planned_end
            && let Some(end) = forecast
            && end > stage_end
        {
            let days = (end - stage_end).num_days();
            let stage_anchor = stage.planned_start.unwrap_or(stage_end);
            let next_stage = root_downstream
                .iter()
                .copied()
                .filter(|candidate| {
                    candidate.id != stage.id
                        && candidate
                            .planned_start
                            .is_some_and(|start| start > stage_anchor)
                })
                .min_by_key(|candidate| candidate.planned_start);
            let stage_label = if stage.title.contains("研发") {
                "研发阶段".to_owned()
            } else if stage.title.contains("验收") {
                "验收阶段".to_owned()
            } else if stage.title.contains("上线") {
                "上线阶段".to_owned()
            } else {
                format!("「{}」", stage.title)
            };
            let downstream_date = next_stage.and_then(|next| next.planned_start);
            let downstream_label = match next_stage {
                Some(next) => {
                    let kind = if next.title.contains("上线") || next.title.contains("部署") {
                        "部署".to_owned()
                    } else {
                        next.title.clone()
                    };
                    format!(
                        "{}{}",
                        chinese_date(next.planned_start.unwrap_or(stage_end)),
                        kind
                    )
                }
                None => "后续交付".to_owned(),
            };
            push(
                "beyond_stage",
                "warning",
                format!("超出{stage_label} {days} 个自然日，影响 {downstream_label}"),
                Some(end),
                Some(days),
                downstream_date,
                None,
            );
        }

        // Dependency cycles and direct conflicts.
        if cycles.contains(&item.id) {
            push(
                "dependency_cycle",
                "blocker",
                "前置项存在循环依赖，请调整前置关系".into(),
                None,
                None,
                None,
                None,
            );
        } else {
            let item_start = effective_start(item, children, &items_by_id);
            let mut seen = HashSet::new();
            for pred_id in &item.predecessor_ids {
                if !seen.insert(*pred_id) {
                    continue;
                }
                let Some(pred) = items_by_id.get(pred_id).copied() else {
                    push(
                        "dependency_missing",
                        "blocker",
                        "前置项已移除或不存在".into(),
                        None,
                        None,
                        None,
                        Some(*pred_id),
                    );
                    continue;
                };
                if !visible.get(pred_id).copied().unwrap_or(false) {
                    push(
                        "dependency_missing",
                        "blocker",
                        "前置项不可见或不可用".into(),
                        None,
                        None,
                        None,
                        Some(*pred_id),
                    );
                    continue;
                }
                let pred_end = facts
                    .get(pred_id)
                    .and_then(|fact| fact.forecast_end)
                    .or(pred.planned_end);
                if let (Some(start), Some(pred_end)) = (item_start, pred_end)
                    && start <= pred_end
                {
                    push(
                        "dependency_conflict",
                        "blocker",
                        format!(
                            "前置项「{}」计划于 {} 结束，本项从 {} 开始，应在其后的首个工作日开始",
                            pred.title,
                            chinese_date(pred_end),
                            chinese_date(start)
                        ),
                        Some(pred_end),
                        None,
                        None,
                        Some(*pred_id),
                    );
                }
            }
        }
    }

    // Roll risk kinds up the hierarchy. Risks stay attached to the source item
    // so clicking one can locate the exact node and record; stages and records
    // expose an aggregated badge without duplicating the list.
    let mut agg: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for (item_id, risks) in &own_risks {
        for risk in risks {
            agg.entry(*item_id).or_default().insert(risk.kind.clone());
        }
    }
    for item in &data.items {
        if !visible[&item.id] {
            continue;
        }
        let kinds: Vec<String> = agg
            .get(&item.id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        for kind in kinds {
            let mut parent = item.parent_id;
            let mut guard = 0;
            while let Some(pid) = parent {
                if let Some(p) = items_by_id.get(&pid) {
                    agg.entry(pid).or_default().insert(kind.clone());
                    parent = p.parent_id;
                } else {
                    break;
                }
                guard += 1;
                if guard > 16 {
                    break;
                }
            }
        }
    }

    // Final states: non-stage items first so a stage can inspect the already
    // resolved state of its record plans.
    for phase in 0..2 {
        for item in &data.items {
            if !visible[&item.id] {
                continue;
            }
            if (item.item_type == "stage") != (phase == 1) {
                continue;
            }
            let fact = facts.get(&item.id).expect("fact exists");
            let own_kinds: HashSet<String> = own_risks
                .get(&item.id)
                .into_iter()
                .flatten()
                .map(|risk| risk.kind.clone())
                .collect();
            let all_kinds = agg.get(&item.id).cloned().unwrap_or_default();
            let state = if fact.done {
                if item.item_type == "stage" {
                    "condition_met".to_owned()
                } else {
                    "done".to_owned()
                }
            } else {
                match item.item_type.as_str() {
                    "stage" => {
                        let (required_total, required_done, _, _, hidden_req, _) =
                            stage_progress_raw
                                .get(&item.id)
                                .copied()
                                .unwrap_or((0, 0, 0, 0, 0, 0));
                        if item.planned_end.is_some_and(|date| date < today) {
                            "overdue".to_owned()
                        } else if all_kinds.contains("overdue")
                            || all_kinds.contains("beyond_stage")
                        {
                            "at_risk".to_owned()
                        } else if own_kinds.contains("missing_date") {
                            "unscheduled".to_owned()
                        } else if required_total > 0 && required_done > 0 {
                            "in_progress".to_owned()
                        } else if required_total > 0 && hidden_req == 0 {
                            let any_unscheduled = data.items.iter().any(|child| {
                                child.item_type == "record"
                                    && child.parent_id == Some(item.id)
                                    && visible.get(&child.id).copied().unwrap_or(false)
                                    && facts
                                        .get(&child.id)
                                        .is_some_and(|fact| fact.state == "unscheduled")
                            });
                            if any_unscheduled {
                                "unscheduled".to_owned()
                            } else if all_kinds.iter().any(|kind| {
                                matches!(
                                    kind.as_str(),
                                    "needs_relink"
                                        | "stale_run"
                                        | "dependency_cycle"
                                        | "dependency_conflict"
                                        | "dependency_missing"
                                        | "missing_record"
                                )
                            }) {
                                "at_risk".to_owned()
                            } else {
                                "planned".to_owned()
                            }
                        } else if required_total > 0
                            || item.planned_start.is_some()
                            || item.planned_end.is_some()
                        {
                            "planned".to_owned()
                        } else {
                            "unscheduled".to_owned()
                        }
                    }
                    "record" => {
                        if own_kinds.contains("overdue") {
                            "overdue".to_owned()
                        } else if own_kinds.iter().any(|kind| {
                            matches!(
                                kind.as_str(),
                                "beyond_stage"
                                    | "stale_run"
                                    | "dependency_cycle"
                                    | "dependency_conflict"
                                    | "dependency_missing"
                                    | "needs_relink"
                                    | "missing_record"
                            )
                        }) || all_kinds.contains("overdue")
                        {
                            "at_risk".to_owned()
                        } else if fact.in_progress {
                            "in_progress".to_owned()
                        } else if item.tentative {
                            "tentative".to_owned()
                        } else if own_kinds.contains("missing_date")
                            || (item.planned_start.is_none()
                                && item.planned_end.is_none()
                                && fact.record_items.iter().all(|cid| {
                                    facts
                                        .get(cid)
                                        .is_some_and(|fact| fact.forecast_end.is_none())
                                }))
                        {
                            "unscheduled".to_owned()
                        } else {
                            "planned".to_owned()
                        }
                    }
                    "node" => {
                        if own_kinds.contains("overdue") {
                            "overdue".to_owned()
                        } else if own_kinds.iter().any(|kind| {
                            matches!(
                                kind.as_str(),
                                "stale_run"
                                    | "dependency_cycle"
                                    | "dependency_conflict"
                                    | "dependency_missing"
                                    | "needs_relink"
                                    | "missing_record"
                            )
                        }) {
                            "at_risk".to_owned()
                        } else if fact.in_progress {
                            "in_progress".to_owned()
                        } else if item.tentative {
                            "tentative".to_owned()
                        } else if own_kinds.contains("missing_date") {
                            "unscheduled".to_owned()
                        } else {
                            "planned".to_owned()
                        }
                    }
                    "milestone" => {
                        if own_kinds.contains("overdue") {
                            "overdue".to_owned()
                        } else if item.tentative {
                            "tentative".to_owned()
                        } else if own_kinds.contains("missing_date") {
                            "unscheduled".to_owned()
                        } else {
                            "planned".to_owned()
                        }
                    }
                    _ => "planned".to_owned(),
                }
            };
            facts.get_mut(&item.id).expect("fact exists").state = state;
        }
    }

    // Build the visible children map for expansion/filtering.
    let mut children: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
    let mut roots: Vec<Uuid> = Vec::new();
    let mut hidden_children: HashMap<Uuid, i64> = HashMap::new();
    for item in &data.items {
        match item.parent_id {
            Some(parent) => {
                if visible[&item.id] {
                    children.entry(parent).or_default().push(item.id);
                } else if visible.get(&parent).copied().unwrap_or(false) {
                    *hidden_children.entry(parent).or_default() += 1;
                }
            }
            None => {
                if visible[&item.id] {
                    roots.push(item.id);
                }
            }
        }
    }
    for list in children.values_mut() {
        list.sort_by_key(|id| {
            let item = items_by_id[id];
            (item.sort_order, item.created_at, item.id)
        });
    }
    let mut visible_items: Vec<&ItemRow> =
        data.items.iter().filter(|item| visible[&item.id]).collect();
    visible_items.sort_by_key(|item| (item.sort_order, item.created_at, item.id));

    let mut views_map: HashMap<Uuid, PlanItemView> = HashMap::new();
    for item in &visible_items {
        views_map.insert(item.id, tag_item(item, data, loaded, edit_map, &views_map));
    }
    for item in &visible_items {
        let titles: Vec<String> = views_map
            .get(&item.id)
            .map(|view| {
                view.predecessor_ids
                    .iter()
                    .filter_map(|pred| views_map.get(pred).map(|item| item.title.clone()))
                    .collect()
            })
            .unwrap_or_default();
        if let Some(view) = views_map.get_mut(&item.id) {
            view.predecessor_titles = titles;
        }
    }

    // Populate actuals, progress, risks, links, scopes and state.
    for item in &visible_items {
        let mut view = views_map.get(&item.id).expect("view exists").clone();
        let fact = facts.get(&item.id).expect("fact exists");
        let item_children = children.get(&item.id).cloned().unwrap_or_default();
        view.children_count = item_children.len() as i64;
        view.state = fact.state.clone();
        view.done = fact.done;
        view.forecast_end = fact.forecast_end;
        view.actual_start = fact.actual_start;
        view.actual_end = fact.actual_end;
        view.progress = fact
            .progress
            .clone()
            .unwrap_or_else(|| empty_progress("none", ""));
        view.risks = own_risks.get(&item.id).cloned().unwrap_or_default();
        let mut kinds: Vec<String> = agg
            .get(&item.id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .collect();
        kinds = aggregate_sort(kinds);
        view.risk = kinds.first().cloned();
        view.has_blocker = kinds.iter().any(|kind| is_blocker_kind(kind));
        view.risk_kinds = kinds;

        let mut views_for_links: Vec<PlanRunLinkView> = data
            .links
            .iter()
            .filter(|link| link.item_id == item.id)
            .map(|link| link_view(link, false, !link_matches(item, link, &items_by_id)))
            .collect();
        for link in &mut views_for_links {
            link.effective = Some(link.id) == fact.effective_link.map(|idx| data.links[idx].id);
            if link.effective {
                link.stale = fact.stale;
            }
        }
        views_for_links.sort_by_key(|link| std::cmp::Reverse(link.linked_at));
        view.links = views_for_links;
        view.active_run = fact
            .effective_link
            .map(|idx| link_view(&data.links[idx], true, fact.stale));

        if item.item_type == "stage" {
            let stage_scopes: Vec<PlanScopeView> = data
                .scopes
                .iter()
                .filter(|scope| scope.stage_item_id == item.id)
                .filter_map(|scope| {
                    let record = data.records.get(&scope.record_id)?;
                    if !record_visible
                        .get(&scope.record_id)
                        .copied()
                        .unwrap_or(false)
                    {
                        return None;
                    }
                    let record_item = scope
                        .record_item_id
                        .and_then(|id| views_map.get(&id))
                        .or_else(|| {
                            record_item_by_stage_record
                                .get(&(item.id, scope.record_id))
                                .and_then(|id| views_map.get(id))
                        });
                    let completed = scope_complete.get(&scope.id).copied().unwrap_or(false);
                    let state = if completed {
                        "done".to_owned()
                    } else {
                        record_item
                            .map(|ri| ri.state.clone())
                            .unwrap_or_else(|| "unscheduled".to_owned())
                    };
                    let (flow_name, range_name, _) = resolve_flow_names(
                        loaded,
                        scope.flow_key.as_deref(),
                        scope.range_key.as_deref(),
                        None,
                    );
                    Some(PlanScopeView {
                        id: scope.id,
                        stage_item_id: scope.stage_item_id,
                        record_id: scope.record_id,
                        record_title: scope
                            .revision_title
                            .clone()
                            .unwrap_or_else(|| record.title.clone()),
                        record_view_key: record.view_key.clone(),
                        record_revision: scope.record_revision,
                        confirmed_version: scope.confirmed_version.clone(),
                        required: scope.required,
                        flow_key: scope.flow_key.clone(),
                        flow_name,
                        range_key: scope.range_key.clone(),
                        range_name,
                        batch_ref: scope.batch_ref,
                        record_item_id: record_item.map(|ri| ri.id).or(scope.record_item_id),
                        record_item_title: record_item.map(|ri| ri.title.clone()),
                        active: scope.removed_at.is_none(),
                        included_voucher: scope.included_voucher.clone(),
                        included_by_name: scope.included_by_name.clone(),
                        included_at: scope.included_at,
                        removed_at: scope.removed_at,
                        removed_by_name: scope.removed_by_name.clone(),
                        removal_reason: scope.removal_reason.clone(),
                        removal_voucher: scope.removal_voucher.clone(),
                        completed,
                        state,
                        forecast_end: record_item.and_then(|ri| ri.forecast_end),
                    })
                })
                .collect();
            view.scopes = stage_scopes;
        }
        views_map.insert(item.id, view);
    }

    let mut views: Vec<PlanItemView> = visible_items
        .iter()
        .map(|item| views_map.get(&item.id).expect("view exists").clone())
        .collect();
    // A stable depth-first order is intuitive for flat consumers; roots keep
    // their sort_order and children keep their own sort_order.
    let roots_sorted: Vec<Uuid> = roots.clone();
    let mut ordered = Vec::new();
    let mut visited = HashSet::new();
    fn push_tree(
        id: Uuid,
        children: &HashMap<Uuid, Vec<Uuid>>,
        views: &HashMap<Uuid, PlanItemView>,
        out: &mut Vec<PlanItemView>,
        visited: &mut HashSet<Uuid>,
    ) {
        if !visited.insert(id) {
            return;
        }
        if let Some(view) = views.get(&id) {
            out.push(view.clone());
        }
        if let Some(kids) = children.get(&id) {
            for kid in kids {
                push_tree(*kid, children, views, out, visited);
            }
        }
    }
    for root in &roots_sorted {
        push_tree(*root, &children, &views_map, &mut ordered, &mut visited);
    }
    for view in &views {
        if visited.insert(view.id) {
            ordered.push(view.clone());
        }
    }
    views = ordered;

    // Flat risk list ordered by item display order, then risk definition order.
    let mut risks: Vec<PlanRisk> = Vec::new();
    let mut risk_seen: HashSet<(Uuid, String, Option<Uuid>)> = HashSet::new();
    for view in &views {
        for risk in &view.risks {
            let key = (risk.item_id, risk.kind.clone(), risk.predecessor_id);
            if risk_seen.insert(key) {
                risks.push(risk.clone());
            }
        }
    }

    let blocker_count = risks
        .iter()
        .filter(|risk| is_blocker_kind(&risk.kind))
        .count() as i64;
    let warning_count = risks.len() as i64 - blocker_count;
    let overdue_count = risks.iter().filter(|risk| risk.kind == "overdue").count() as i64;
    let at_risk_count = risks
        .iter()
        .filter(|risk| {
            matches!(
                risk.kind.as_str(),
                "beyond_stage" | "stale_run" | "run_ambiguity" | "tentative"
            )
        })
        .count() as i64;
    let condition_met_stages = views
        .iter()
        .filter(|view| view.item_type == "stage" && view.done)
        .count() as i64;
    let stage_count = views
        .iter()
        .filter(|view| view.item_type == "stage")
        .count() as i64;
    let done_items = views.iter().filter(|view| view.done).count() as i64;
    let scheduled_items = views
        .iter()
        .filter(|view| {
            !matches!(view.state.as_str(), "unscheduled" | "tentative")
                && (view.planned_start.is_some() || view.done || view.actual_start.is_some())
        })
        .count() as i64;
    let unscheduled_items = views
        .iter()
        .filter(|view| view.state == "unscheduled")
        .count() as i64;
    let summary = PlanSummary {
        total_items: views.len() as i64,
        root_items: roots.len() as i64,
        done_items,
        stage_count,
        condition_met_stages,
        scheduled_items,
        unscheduled_items,
        risk_count: risks.len() as i64,
        blocker_count,
        warning_count,
        overdue_count,
        at_risk_count,
        changes_since_baseline: data
            .plan
            .baseline_revision
            .map(|base| (data.plan.revision - base).max(0) as i64)
            .unwrap_or(0),
        baseline_revision: data.plan.baseline_revision,
    };
    let partial = hidden_items > 0 || hidden_required_scopes > 0;
    let visibility = PlanVisibility {
        partial,
        hidden_items,
        hidden_required_scopes,
        note: if partial {
            "部分交付记录不可见，汇总与风险仅按当前可见范围统计".into()
        } else {
            String::new()
        },
    };
    let index = views
        .iter()
        .enumerate()
        .map(|(idx, view)| (view.id, idx))
        .collect();
    BuiltPlan {
        views,
        index,
        risks,
        summary,
        visibility,
        children,
        roots,
        hidden_children,
        hidden_required_by_stage,
    }
}

fn direct_match(view: &PlanItemView, filter: &PlanFilter) -> bool {
    if let Some(batch) = filter.batch
        && view.batch_ref != Some(batch)
    {
        return false;
    }
    if let Some(owner) = filter.owner
        && view.owner_membership_id != Some(owner)
    {
        return false;
    }
    if let Some(record) = filter.record
        && view.record_id != Some(record)
    {
        return false;
    }
    if let Some(risk) = filter.risk.as_deref()
        && risky_filter(risk)
        && !risk_matches(&view.risk_kinds, &view.state, risk)
    {
        return false;
    }
    if let Some(q) = filter.q.as_deref() {
        let needle = q.trim().to_lowercase();
        if !needle.is_empty() {
            let haystack = format!(
                "{} {} {} {}",
                view.title,
                view.record_title.clone().unwrap_or_default(),
                view.node_name.clone().unwrap_or_default(),
                view.predecessor_titles.join(" ")
            )
            .to_lowercase();
            if !haystack.contains(&needle) {
                return false;
            }
        }
    }
    true
}

fn subtree_matches(
    id: Uuid,
    built: &BuiltPlan,
    filter: &PlanFilter,
    memo: &mut HashMap<Uuid, bool>,
) -> bool {
    if let Some(value) = memo.get(&id) {
        return *value;
    }
    let direct = built
        .index
        .get(&id)
        .is_some_and(|idx| direct_match(&built.views[*idx], filter));
    let descendant = built.children.get(&id).is_some_and(|kids| {
        kids.iter()
            .any(|kid| subtree_matches(*kid, built, filter, memo))
    });
    let value = direct || descendant;
    memo.insert(id, value);
    value
}

fn collect_subtree(id: Uuid, built: &BuiltPlan, out: &mut HashSet<Uuid>) {
    if !out.insert(id) {
        return;
    }
    if let Some(kids) = built.children.get(&id) {
        for kid in kids {
            collect_subtree(*kid, built, out);
        }
    }
}

fn risk_list_for_ids(
    risks: &[PlanRisk],
    ids: &HashSet<Uuid>,
    filter: &PlanFilter,
) -> Vec<PlanRisk> {
    risks
        .iter()
        .filter(|risk| ids.contains(&risk.item_id))
        .filter(|risk| {
            filter
                .risk
                .as_deref()
                .filter(|value| risky_filter(value))
                .is_none_or(|value| risk_matches(std::slice::from_ref(&risk.kind), "", value))
        })
        .cloned()
        .collect()
}

/// Overview rows + filtered risks. In overview mode only roots (or records
/// under matched roots) are returned; `flat=true` returns matching items at
/// any depth.
pub(super) fn filter_overview(
    built: &BuiltPlan,
    filter: &PlanFilter,
    flat: bool,
) -> (Vec<PlanItemView>, Vec<PlanRisk>) {
    if flat {
        let matched: Vec<PlanItemView> = built
            .views
            .iter()
            .filter(|view| direct_match(view, filter))
            .cloned()
            .collect();
        let matched_ids: HashSet<Uuid> = matched.iter().map(|view| view.id).collect();
        let risks = risk_list_for_ids(&built.risks, &matched_ids, filter);
        return (matched, risks);
    }
    let mut memo = HashMap::new();
    let candidates: Vec<Uuid> = if filter.active() {
        built
            .roots
            .iter()
            .copied()
            .filter(|id| subtree_matches(*id, built, filter, &mut memo))
            .collect()
    } else {
        built.roots.clone()
    };
    let mut related: HashSet<Uuid> = HashSet::new();
    for id in &candidates {
        collect_subtree(*id, built, &mut related);
    }
    let items: Vec<PlanItemView> = candidates
        .iter()
        .filter_map(|id| built.index.get(id).map(|idx| built.views[*idx].clone()))
        .collect();
    let risks = risk_list_for_ids(&built.risks, &related, filter);
    (items, risks)
}

/// Children of one stage/record item, with optional filters. Risks and
/// visibility notes are scoped to the parent so a partial branch does not make
/// an unrelated branch look hidden.
pub(super) fn filter_children(
    built: &BuiltPlan,
    parent_id: Uuid,
    filter: &PlanFilter,
) -> (Vec<PlanItemView>, Vec<PlanRisk>, PlanVisibility) {
    let all_children: Vec<Uuid> = built.children.get(&parent_id).cloned().unwrap_or_default();
    let mut memo = HashMap::new();
    let chosen: Vec<Uuid> = if filter.active() {
        all_children
            .iter()
            .copied()
            .filter(|id| subtree_matches(*id, built, filter, &mut memo))
            .collect()
    } else {
        all_children
    };
    let mut related: HashSet<Uuid> = HashSet::new();
    for id in &chosen {
        collect_subtree(*id, built, &mut related);
    }
    let items: Vec<PlanItemView> = chosen
        .iter()
        .filter_map(|id| built.index.get(id).map(|idx| built.views[*idx].clone()))
        .collect();
    let risks = risk_list_for_ids(&built.risks, &related, filter);
    let hidden_items = built.hidden_children.get(&parent_id).copied().unwrap_or(0)
        + related
            .iter()
            .map(|id| built.hidden_children.get(id).copied().unwrap_or(0))
            .sum::<i64>();
    let hidden_required = built
        .hidden_required_by_stage
        .get(&parent_id)
        .copied()
        .unwrap_or(0);
    let partial = hidden_items > 0 || hidden_required > 0;
    let visibility = PlanVisibility {
        partial,
        hidden_items,
        hidden_required_scopes: hidden_required,
        note: if partial {
            "部分交付记录不可见，汇总与风险仅按当前可见范围统计".into()
        } else {
            String::new()
        },
    };
    (items, risks, visibility)
}
