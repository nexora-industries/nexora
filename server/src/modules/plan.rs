use super::plan_view::{
    PlanFilter, build_plan_views, filter_children, filter_overview, is_blocker_kind,
};
use super::project::{Loaded, has_action, load as load_project, view_for};
use super::workflow::{
    FULL_RANGE, FlowDef, NodeDef, RecordFlowAccess, effective_range, flow_of,
    record_flow_access_batch,
};
use super::*;
use axum::extract::{Path as AxumPath, Query};
use axum::http::HeaderMap;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::collections::{HashMap, HashSet};
use utoipa::IntoParams;

pub(super) const TIMEZONE_LABEL: &str = "Asia/Shanghai";
const ITEM_COLUMNS: &str = "i.id,i.parent_id,i.item_type,i.title,i.description,i.batch_ref,i.record_id,i.record_revision,i.confirmed_version,i.flow_key,i.range_key,i.node_key,i.planned_start,i.planned_end,i.expected_end,i.plan_days,i.owner_membership_id,i.predecessor_ids,i.locked,i.tentative,i.voucher_ref,i.completion_basis,i.sort_order,i.created_by,i.created_at,i.updated_at,i.removed_at,i.removed_by,i.removal_reason,i.removed_voucher";
const SCOPE_COLUMNS: &str = "s.id,s.stage_item_id,s.record_id,s.record_revision,s.confirmed_version,s.required,s.flow_key,s.range_key,s.batch_ref,s.record_item_id,s.included_voucher,s.included_by,s.included_at,s.removed_at,s.removed_by,s.removal_reason,s.removal_voucher";

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(overview))
        .routes(routes!(children))
        .routes(routes!(preview))
        .routes(routes!(changes))
        .routes(routes!(baselines))
        .routes(routes!(revisions))
}

// ---------------------------------------------------------------------------
// Response and request models
// ---------------------------------------------------------------------------

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanProgress {
    pub mode: String,
    pub completed: i32,
    pub total: i32,
    pub partial: bool,
    pub text: String,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanScopeView {
    pub id: Uuid,
    pub stage_item_id: Uuid,
    pub record_id: Uuid,
    pub record_title: String,
    pub record_view_key: String,
    pub record_revision: i32,
    pub confirmed_version: String,
    pub required: bool,
    pub flow_key: Option<String>,
    pub flow_name: Option<String>,
    pub range_key: Option<String>,
    pub range_name: Option<String>,
    pub batch_ref: Option<Uuid>,
    pub record_item_id: Option<Uuid>,
    pub record_item_title: Option<String>,
    pub active: bool,
    pub included_voucher: String,
    pub included_by_name: String,
    pub included_at: DateTime<Utc>,
    pub removed_at: Option<DateTime<Utc>>,
    pub removed_by_name: Option<String>,
    pub removal_reason: String,
    pub removal_voucher: String,
    pub completed: bool,
    pub state: String,
    pub forecast_end: Option<NaiveDate>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanRunLinkView {
    pub id: Uuid,
    pub item_id: Uuid,
    pub instance_id: Uuid,
    pub input_revision: Option<i32>,
    pub active: bool,
    pub link_kind: String,
    pub linked_at: DateTime<Utc>,
    pub linked_by: Uuid,
    pub linked_by_name: String,
    pub replaces_link_id: Option<Uuid>,
    pub match_note: String,
    pub effective: bool,
    pub stale: bool,
    pub instance_status: String,
    pub instance_flow_key: String,
    pub instance_range_key: String,
    pub started_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
    pub exit_reached: bool,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(super) struct PlanRisk {
    pub kind: String,
    pub severity: String,
    pub item_id: Uuid,
    pub item_type: String,
    pub item_title: String,
    pub record_id: Option<Uuid>,
    pub stage_id: Option<Uuid>,
    pub message: String,
    pub date: Option<NaiveDate>,
    pub overflow_days: Option<i64>,
    pub downstream_date: Option<NaiveDate>,
    pub predecessor_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanItemView {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub item_type: String,
    pub title: String,
    pub description: String,
    pub batch_ref: Option<Uuid>,
    pub batch_title: Option<String>,
    pub record_id: Option<Uuid>,
    pub record_title: Option<String>,
    pub record_view_key: Option<String>,
    pub record_revision: Option<i32>,
    pub confirmed_version: Option<String>,
    pub flow_key: Option<String>,
    pub flow_name: Option<String>,
    pub range_key: Option<String>,
    pub range_name: Option<String>,
    pub node_key: Option<String>,
    pub node_name: Option<String>,
    pub planned_start: Option<NaiveDate>,
    pub planned_end: Option<NaiveDate>,
    pub expected_end: Option<NaiveDate>,
    pub forecast_end: Option<NaiveDate>,
    pub plan_days: Option<i32>,
    pub owner_membership_id: Option<Uuid>,
    pub owner_name: Option<String>,
    pub owner_valid: bool,
    pub locked: bool,
    pub tentative: bool,
    pub voucher_ref: String,
    pub completion_basis: String,
    pub sort_order: i32,
    pub predecessor_ids: Vec<Uuid>,
    pub predecessor_titles: Vec<String>,
    pub state: String,
    pub done: bool,
    pub risk: Option<String>,
    pub risk_kinds: Vec<String>,
    pub has_blocker: bool,
    pub risks: Vec<PlanRisk>,
    pub progress: PlanProgress,
    pub actual_start: Option<DateTime<Utc>>,
    pub actual_end: Option<DateTime<Utc>>,
    pub children_count: i64,
    pub can_edit: bool,
    pub active_run: Option<PlanRunLinkView>,
    pub links: Vec<PlanRunLinkView>,
    pub scopes: Vec<PlanScopeView>,
    pub work_calendar: String,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanSummary {
    pub total_items: i64,
    pub root_items: i64,
    pub done_items: i64,
    pub stage_count: i64,
    pub condition_met_stages: i64,
    pub scheduled_items: i64,
    pub unscheduled_items: i64,
    pub risk_count: i64,
    pub blocker_count: i64,
    pub warning_count: i64,
    pub overdue_count: i64,
    pub at_risk_count: i64,
    pub changes_since_baseline: i64,
    pub baseline_revision: Option<i32>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanVisibility {
    pub partial: bool,
    pub hidden_items: i64,
    pub hidden_required_scopes: i64,
    pub note: String,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanNodeInfo {
    pub key: String,
    pub name: String,
    pub description: String,
    pub plan_days: Option<i32>,
    pub plan_role: Option<String>,
    pub terminal: bool,
    pub join: bool,
    pub plan_role_candidates: Vec<PlanMemberOption>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanRangeInfo {
    pub key: String,
    pub name: String,
    pub is_full: bool,
    pub start: String,
    pub node_keys: Vec<String>,
    /// Input record view required by the range, when configured.
    pub input_view: Option<String>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanEdgeInfo {
    pub from: String,
    pub to: String,
    pub kind: String,
    pub label: String,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanFlowInfo {
    pub key: String,
    pub name: String,
    pub description: String,
    pub start: String,
    pub nodes: Vec<PlanNodeInfo>,
    pub ranges: Vec<PlanRangeInfo>,
    pub edges: Vec<PlanEdgeInfo>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanTemplateInfo {
    pub current_version: i32,
    pub flows: Vec<PlanFlowInfo>,
    pub record_views: Vec<PlanViewOption>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanViewOption {
    pub key: String,
    pub name: String,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanMemberOption {
    pub id: Uuid,
    pub name: String,
    pub username: String,
    pub role: String,
    pub active: bool,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanRecordOption {
    pub id: Uuid,
    pub title: String,
    pub view_key: String,
    pub view_name: String,
    pub revision: i32,
    pub status: String,
    pub confirmed_version: String,
    pub batch_ref: Option<Uuid>,
    pub owner_membership_id: Option<Uuid>,
    pub planned_date: Option<NaiveDate>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Deserialize, Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanAutoRule {
    pub view_key: String,
    pub flow_key: String,
    pub range_key: String,
    /// `next_working_day` (default) or `creation_day`.
    #[serde(default = "default_auto_start_rule")]
    pub start_rule: String,
}

fn default_auto_start_rule() -> String {
    "next_working_day".to_owned()
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanOverview {
    pub project_id: Uuid,
    pub project_name: String,
    pub archived: bool,
    pub role: String,
    pub can_manage: bool,
    pub revision: i32,
    pub baseline_revision: Option<i32>,
    pub plan_updated_at: DateTime<Utc>,
    pub template_version: i32,
    pub current_template_version: i32,
    pub template_upgraded: bool,
    pub timezone: String,
    pub today: NaiveDate,
    pub generated_at: DateTime<Utc>,
    pub flat: bool,
    pub summary: PlanSummary,
    pub items: Vec<PlanItemView>,
    pub risks: Vec<PlanRisk>,
    pub visibility: PlanVisibility,
    pub template: PlanTemplateInfo,
    pub auto_plan: Vec<PlanAutoRule>,
    pub members: Vec<PlanMemberOption>,
    pub batches: Vec<PlanRecordOption>,
    pub record_options: Vec<PlanRecordOption>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanChildren {
    pub item_id: Uuid,
    pub revision: i32,
    pub baseline_revision: Option<i32>,
    pub items: Vec<PlanItemView>,
    pub risks: Vec<PlanRisk>,
    pub visibility: PlanVisibility,
}

#[derive(Deserialize, IntoParams, Default, Clone)]
#[into_params(parameter_in = Query)]
pub(super) struct PlanQuery {
    batch: Option<Uuid>,
    owner: Option<Uuid>,
    risk: Option<String>,
    record: Option<Uuid>,
    q: Option<String>,
    flat: Option<bool>,
}

#[derive(Deserialize, IntoParams, Default, Clone)]
#[into_params(parameter_in = Query)]
pub(super) struct PlanChildrenQuery {
    batch: Option<Uuid>,
    owner: Option<Uuid>,
    risk: Option<String>,
    record: Option<Uuid>,
    q: Option<String>,
}

impl PlanQuery {
    fn filter(&self) -> PlanFilter {
        PlanFilter {
            batch: self.batch,
            owner: self.owner,
            risk: self.risk.clone(),
            record: self.record,
            q: self.q.clone(),
        }
    }
}
impl PlanChildrenQuery {
    fn filter(&self) -> PlanFilter {
        PlanFilter {
            batch: self.batch,
            owner: self.owner,
            risk: self.risk.clone(),
            record: self.record,
            q: self.q.clone(),
        }
    }
}

#[derive(Deserialize, Serialize, ToSchema, Clone, Debug, Default)]
pub(super) struct PreviewOverride {
    #[serde(default)]
    pub item_id: Option<Uuid>,
    pub node_key: String,
    #[serde(default)]
    pub planned_start: Option<NaiveDate>,
    #[serde(default)]
    pub planned_end: Option<NaiveDate>,
    #[serde(default)]
    pub locked: Option<bool>,
    #[serde(default)]
    pub plan_days: Option<i32>,
    #[serde(default)]
    pub owner_membership_id: Option<Uuid>,
}

#[derive(Deserialize, Serialize, ToSchema, Clone, Debug, Default)]
pub(super) struct PreviewInput {
    #[serde(default)]
    pub flow_key: Option<String>,
    #[serde(default)]
    pub range_key: Option<String>,
    #[serde(default)]
    pub start_date: Option<NaiveDate>,
    #[serde(default)]
    pub node_keys: Option<Vec<String>>,
    #[serde(default)]
    pub overrides: Vec<PreviewOverride>,
    #[serde(default)]
    pub record_item_id: Option<Uuid>,
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    #[serde(default)]
    pub record_id: Option<Uuid>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PreviewItem {
    pub node_key: String,
    pub node_name: String,
    pub item_id: Option<Uuid>,
    pub plan_days: Option<i32>,
    pub planned_start: Option<NaiveDate>,
    pub planned_end: Option<NaiveDate>,
    pub owner_membership_id: Option<Uuid>,
    pub owner_name: Option<String>,
    pub tentative: bool,
    pub locked: bool,
    pub actual: bool,
    pub is_new: bool,
    pub changed: bool,
    pub source: String,
    pub predecessors: Vec<String>,
    pub existing_planned_start: Option<NaiveDate>,
    pub existing_planned_end: Option<NaiveDate>,
    pub warnings: Vec<String>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PreviewAffected {
    pub node_key: String,
    pub item_id: Option<Uuid>,
    pub before_start: Option<NaiveDate>,
    pub before_end: Option<NaiveDate>,
    pub after_start: Option<NaiveDate>,
    pub after_end: Option<NaiveDate>,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PreviewConflict {
    pub node_key: Option<String>,
    pub kind: String,
    pub message: String,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PreviewResult {
    pub flow_key: String,
    pub flow_name: String,
    pub range_key: String,
    pub range_name: String,
    pub start_date: NaiveDate,
    pub record_item_id: Option<Uuid>,
    pub items: Vec<PreviewItem>,
    pub affected: Vec<PreviewAffected>,
    pub conflicts: Vec<PreviewConflict>,
}

#[derive(Deserialize, Serialize, ToSchema, Clone, Debug, Default)]
pub(super) struct ScopeInput {
    #[serde(default)]
    pub stage_item_id: Option<Uuid>,
    #[serde(default)]
    pub record_id: Option<Uuid>,
    #[serde(default)]
    pub record_revision: Option<i32>,
    #[serde(default)]
    pub confirmed_version: Option<String>,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(default)]
    pub flow_key: Option<String>,
    #[serde(default)]
    pub range_key: Option<String>,
    #[serde(default)]
    pub record_item_id: Option<Uuid>,
    #[serde(default)]
    pub included_voucher: Option<String>,
    #[serde(default)]
    pub owner_membership_id: Option<Uuid>,
    #[serde(default)]
    pub planned_start: Option<NaiveDate>,
    #[serde(default)]
    pub planned_end: Option<NaiveDate>,
    #[serde(default)]
    pub title: Option<String>,
}

/// Distinguishes an omitted field (keep current value) from an explicit JSON
/// `null` (clear the value) for updatable nullable plan fields.
fn deserialize_double_option<'de, D, T>(
    deserializer: D,
) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize, Serialize, ToSchema, Clone, Debug, Default)]
pub(super) struct PlanItemInput {
    #[serde(default)]
    pub id: Option<Uuid>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub parent_id: Option<Option<Uuid>>,
    #[serde(default)]
    pub item_type: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub batch_ref: Option<Option<Uuid>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub record_id: Option<Option<Uuid>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub record_revision: Option<Option<i32>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub confirmed_version: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub flow_key: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub range_key: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub node_key: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub planned_start: Option<Option<NaiveDate>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub planned_end: Option<Option<NaiveDate>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub expected_end: Option<Option<NaiveDate>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub plan_days: Option<Option<i32>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub owner_membership_id: Option<Option<Uuid>>,
    #[serde(default)]
    pub predecessor_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    pub locked: Option<bool>,
    #[serde(default)]
    pub tentative: Option<bool>,
    #[serde(default)]
    pub voucher_ref: Option<String>,
    #[serde(default)]
    pub completion_basis: Option<String>,
    #[serde(default)]
    pub sort_order: Option<i32>,
}
#[derive(Deserialize, Serialize, ToSchema, Clone, Debug, Default)]
pub(super) struct PlanChange {
    pub op: String,
    #[serde(default)]
    pub item: Option<PlanItemInput>,
    #[serde(default)]
    pub item_id: Option<Uuid>,
    #[serde(default)]
    pub scope: Option<ScopeInput>,
    #[serde(default)]
    pub scopes: Vec<ScopeInput>,
    #[serde(default)]
    pub stage_item_id: Option<Uuid>,
    #[serde(default)]
    pub scope_id: Option<Uuid>,
    #[serde(default)]
    pub target_stage_id: Option<Uuid>,
    #[serde(default)]
    pub instance_id: Option<Uuid>,
    #[serde(default)]
    pub link_id: Option<Uuid>,
    #[serde(default)]
    pub schedule: Option<PreviewInput>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub voucher: Option<String>,
    #[serde(default)]
    pub removal_reason: Option<String>,
    #[serde(default)]
    pub removal_voucher: Option<String>,
    #[serde(default)]
    pub copy_dates: Option<bool>,
    #[serde(default)]
    pub record_revision: Option<i32>,
    #[serde(default)]
    pub auto_plan: Option<Vec<PlanAutoRule>>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Deserialize, Serialize, ToSchema, Clone, Debug, Default)]
pub(super) struct ChangesInput {
    pub revision: i32,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub idempotency_key: Option<String>,
    #[serde(default)]
    pub changes: Vec<PlanChange>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(super) struct PlanItemRef {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub item_type: String,
    pub title: String,
    pub node_key: Option<String>,
    pub record_id: Option<Uuid>,
    pub record_revision: Option<i32>,
    pub flow_key: Option<String>,
    pub range_key: Option<String>,
    pub planned_start: Option<NaiveDate>,
    pub planned_end: Option<NaiveDate>,
    pub owner_membership_id: Option<Uuid>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(super) struct PlanChangeResponse {
    pub revision: i32,
    pub changed_ids: Vec<Uuid>,
    pub removed_ids: Vec<Uuid>,
    pub items: Vec<PlanItemRef>,
    pub link_id: Option<Uuid>,
}

#[derive(Deserialize, Serialize, ToSchema, Clone, Debug, Default)]
pub(super) struct BaselineInput {
    pub revision: i32,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub force: bool,
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(super) struct PlanChecks {
    pub ready: bool,
    pub partial: bool,
    pub blockers: Vec<PlanRisk>,
    pub warnings: Vec<PlanRisk>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Debug)]
pub(super) struct BaselineResponse {
    pub revision: i32,
    pub baseline_revision: i32,
    pub checks: PlanChecks,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanRevisionView {
    pub version: i32,
    pub kind: String,
    pub is_baseline: bool,
    pub reason: String,
    pub actor_membership_id: Uuid,
    pub actor: String,
    pub created_at: DateTime<Utc>,
    pub request_id: Uuid,
    pub snapshot: Value,
    pub diff: Value,
    pub visibility: PlanVisibility,
    pub current: bool,
}

#[derive(Serialize, ToSchema, Clone, Debug)]
pub(super) struct PlanRevisionList {
    pub project_id: Uuid,
    pub revision: i32,
    pub baseline_revision: Option<i32>,
    pub revisions: Vec<PlanRevisionView>,
}

// ---------------------------------------------------------------------------
// Internal row models
// ---------------------------------------------------------------------------

#[derive(FromRow, Clone, Debug)]
pub(super) struct PlanRow {
    pub template_version: i32,
    pub revision: i32,
    pub baseline_revision: Option<i32>,
    pub updated_at: DateTime<Utc>,
}

#[derive(FromRow, Clone, Debug, Serialize)]
pub(super) struct ItemRow {
    pub id: Uuid,
    pub parent_id: Option<Uuid>,
    pub item_type: String,
    pub title: String,
    pub description: String,
    pub batch_ref: Option<Uuid>,
    pub record_id: Option<Uuid>,
    pub record_revision: Option<i32>,
    pub confirmed_version: Option<String>,
    pub flow_key: Option<String>,
    pub range_key: Option<String>,
    pub node_key: Option<String>,
    pub planned_start: Option<NaiveDate>,
    pub planned_end: Option<NaiveDate>,
    pub expected_end: Option<NaiveDate>,
    pub plan_days: Option<i32>,
    pub owner_membership_id: Option<Uuid>,
    pub predecessor_ids: Vec<Uuid>,
    pub locked: bool,
    pub tentative: bool,
    pub voucher_ref: String,
    pub completion_basis: String,
    pub sort_order: i32,
    pub created_by: Uuid,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub removed_at: Option<DateTime<Utc>>,
    pub removed_by: Option<Uuid>,
    pub removal_reason: String,
    pub removed_voucher: String,
}

#[derive(FromRow, Clone, Debug, Serialize)]
pub(super) struct ScopeRow {
    pub id: Uuid,
    pub stage_item_id: Uuid,
    pub record_id: Uuid,
    pub record_revision: i32,
    #[sqlx(default)]
    pub revision_title: Option<String>,
    pub confirmed_version: String,
    pub required: bool,
    pub flow_key: Option<String>,
    pub range_key: Option<String>,
    pub batch_ref: Option<Uuid>,
    pub record_item_id: Option<Uuid>,
    pub included_voucher: String,
    pub included_by: Uuid,
    pub included_at: DateTime<Utc>,
    pub removed_at: Option<DateTime<Utc>>,
    pub removed_by: Option<Uuid>,
    pub removal_reason: String,
    pub removal_voucher: String,
    #[sqlx(default)]
    pub included_by_name: String,
    #[sqlx(default)]
    pub removed_by_name: Option<String>,
}

#[derive(FromRow, Clone, Debug)]
pub(super) struct LinkRow {
    pub id: Uuid,
    pub item_id: Uuid,
    pub instance_id: Uuid,
    pub input_revision: Option<i32>,
    pub linked_by: Uuid,
    pub linked_at: DateTime<Utc>,
    pub link_kind: String,
    pub active: bool,
    pub replaces_link_id: Option<Uuid>,
    pub match_note: String,
    pub linked_by_name: String,
    pub instance_flow_key: String,
    pub instance_range_key: String,
    pub instance_status: String,
    pub exit_reached: bool,
    pub instance_created_at: DateTime<Utc>,
    pub instance_completed_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, Clone, Debug)]
pub(super) struct NodeRunRow {
    pub instance_id: Uuid,
    pub node_key: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(FromRow, Clone, Debug)]
pub(super) struct RecordMeta {
    pub id: Uuid,
    pub view_key: String,
    pub title: String,
    pub revision: i32,
    pub status: String,
    pub data: Value,
    pub deleted_at: Option<DateTime<Utc>>,
    pub updated_at: DateTime<Utc>,
}

#[derive(FromRow, Clone, Debug)]
pub(super) struct MemberRow {
    pub id: Uuid,
    pub name: String,
    pub username: String,
    pub active: bool,
    pub role: String,
}

#[derive(FromRow, Clone, Debug)]
pub(super) struct RevisionRow {
    pub version: i32,
    pub kind: String,
    pub snapshot: Value,
    pub diff: Value,
    pub reason: String,
    pub actor_membership_id: Uuid,
    pub actor: String,
    pub created_at: DateTime<Utc>,
    pub request_id: Uuid,
}

// ---------------------------------------------------------------------------
// Small shared helpers
// ---------------------------------------------------------------------------

pub(super) fn beijing_today() -> NaiveDate {
    let offset = FixedOffset::east_opt(8 * 3600).expect("valid offset");
    Utc::now().with_timezone(&offset).date_naive()
}

pub(super) fn chinese_date(date: NaiveDate) -> String {
    format!("{} 月 {} 日", date.month(), date.day())
}

fn request_hash<T: Serialize>(prefix: &str, value: &T) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| Error::invalid("请求内容无法序列化"))?;
    let mut digest = Sha256::new();
    digest.update(prefix.as_bytes());
    digest.update(b":");
    digest.update(bytes);
    let digest = digest.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    Ok(out)
}

fn header_key(headers: &HeaderMap, body_key: Option<&str>) -> Result<String> {
    let value = headers
        .get("Idempotency-Key")
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            body_key
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        });
    let Some(value) = value else {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "idempotency_key_required",
            "写入计划需要 Idempotency-Key 请求头",
            json!({"field_errors":[{"path":"Idempotency-Key","message":"缺少幂等键"}]}),
        ));
    };
    if value.chars().count() > 200 {
        return Err(Error::invalid("Idempotency-Key 不能超过 200 个字符"));
    }
    Ok(value)
}

fn forbidden() -> Error {
    Error::new(StatusCode::FORBIDDEN, "forbidden", "当前账号没有此权限")
}

fn not_found(msg: &'static str) -> Error {
    Error::new(StatusCode::NOT_FOUND, "not_found", msg)
}

fn archived_error() -> Error {
    Error::detail(
        StatusCode::FORBIDDEN,
        "forbidden",
        "项目已归档，只读",
        json!({}),
    )
}

fn validate_title(value: &str, field: &'static str) -> Result<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 120 {
        return Err(Error::invalid(field));
    }
    Ok(value.to_owned())
}

fn data_text(data: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = data.get(*key) {
            if let Some(text) = value.as_str() {
                if !text.trim().is_empty() {
                    return Some(text.trim().to_owned());
                }
            } else if value.is_number() {
                return Some(value.to_string());
            }
        }
    }
    None
}

pub(super) fn confirmed_version(data: &Value, revision: i32) -> String {
    data_text(data, &["req_version", "batch_version", "version"])
        .unwrap_or_else(|| revision.to_string())
}

fn data_date(data: &Value, keys: &[&str]) -> Option<NaiveDate> {
    for key in keys {
        if let Some(text) = data.get(*key).and_then(Value::as_str)
            && let Ok(date) = NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d")
        {
            return Some(date);
        }
    }
    None
}

fn data_uuid(data: &Value, keys: &[&str]) -> Option<Uuid> {
    for key in keys {
        if let Some(text) = data.get(*key).and_then(Value::as_str)
            && let Ok(id) = Uuid::parse_str(text.trim())
        {
            return Some(id);
        }
    }
    None
}

pub(super) fn valid_owner(members: &HashMap<Uuid, MemberRow>, owner: Option<Uuid>) -> bool {
    owner.is_some_and(|id| {
        members
            .get(&id)
            .is_some_and(|member| member.active && !member.role.is_empty())
    })
}

fn default_record_owner(data: &Value, members: &HashMap<Uuid, MemberRow>) -> Option<Uuid> {
    data_uuid(data, &["owner", "assignee"]).filter(|id| valid_owner(members, Some(*id)))
}

fn record_defaults(
    data: &Value,
    members: &HashMap<Uuid, MemberRow>,
) -> (Option<Uuid>, Option<NaiveDate>, Option<NaiveDate>) {
    let owner = default_record_owner(data, members);
    let end = data_date(data, &["due", "due_date", "planned_date", "planned_end"]);
    let start = data_date(data, &["planned_start", "start_date"]);
    (owner, start, end)
}

fn default_scope_for_view(loaded: &Loaded, view_key: &str) -> Option<(String, String)> {
    let flow = loaded.def.flows.first()?;
    let matching: Vec<&super::workflow::FlowRange> = flow
        .ranges
        .iter()
        .filter(|range| {
            range
                .input
                .as_ref()
                .is_some_and(|input| input.view == view_key)
        })
        .collect();
    if matching.is_empty() {
        if flow
            .input
            .as_ref()
            .is_some_and(|input| input.view == view_key)
        {
            return Some((flow.key.clone(), FULL_RANGE.to_owned()));
        }
        return None;
    }
    let chosen = matching
        .iter()
        .find(|range| {
            range.name.contains("闭环")
                || range.name.contains("交付")
                || range.name.contains("验收")
                || range.key.contains("delivery")
        })
        .or_else(|| matching.first())?;
    Some((flow.key.clone(), chosen.key.clone()))
}

pub(super) fn resolve_flow_names(
    loaded: &Loaded,
    flow_key: Option<&str>,
    range_key: Option<&str>,
    node_key: Option<&str>,
) -> (Option<String>, Option<String>, Option<String>) {
    let Some(flow) = flow_key.and_then(|key| flow_of(&loaded.def, key)) else {
        return (None, None, None);
    };
    let flow_name = Some(flow.name.clone());
    let range_name = range_key.and_then(|key| {
        if key == FULL_RANGE {
            Some("全程".to_owned())
        } else {
            flow.ranges
                .iter()
                .find(|range| range.key == key)
                .map(|range| range.name.clone())
        }
    });
    let node_name = node_key.and_then(|key| {
        flow.nodes
            .iter()
            .find(|node| node.key == key)
            .map(|node| node.name.clone())
    });
    (flow_name, range_name, node_name)
}

// ---------------------------------------------------------------------------
// Working calendar (Asia/Shanghai, tenant override + reference holidays)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(super) struct WorkCalendar {
    days: HashMap<NaiveDate, bool>,
}

impl WorkCalendar {
    pub fn is_workday(&self, date: NaiveDate) -> bool {
        if let Some(value) = self.days.get(&date) {
            return *value;
        }
        !matches!(date.weekday(), chrono::Weekday::Sat | chrono::Weekday::Sun)
    }

    pub fn align_on_or_after(&self, date: NaiveDate) -> NaiveDate {
        let mut current = date;
        let mut guard = 0;
        while !self.is_workday(current) {
            current += chrono::Duration::days(1);
            guard += 1;
            if guard > 4000 {
                break;
            }
        }
        current
    }

    pub fn next_workday(&self, date: NaiveDate) -> NaiveDate {
        self.align_on_or_after(date + chrono::Duration::days(1))
    }

    /// Both start and end count towards the duration; non-working start dates
    /// move to the first following working day.
    pub fn add_working_days(&self, start: NaiveDate, days: i32) -> NaiveDate {
        let mut current = self.align_on_or_after(start);
        let mut counted = 1;
        let mut guard = 0;
        while counted < days.max(1) {
            current = self.next_workday(current);
            counted += 1;
            guard += 1;
            if guard > 20000 {
                break;
            }
        }
        current
    }
}

async fn load_calendar(tx: &mut Tx) -> Result<WorkCalendar> {
    let tenant: Vec<(NaiveDate, String)> =
        sqlx::query_as("SELECT date,day_type FROM calendar_days ORDER BY date")
            .fetch_all(&mut **tx)
            .await?;
    let reference: Vec<(NaiveDate, String)> =
        sqlx::query_as("SELECT date,day_type FROM calendar_reference ORDER BY date")
            .fetch_all(&mut **tx)
            .await?;
    let mut days = HashMap::new();
    for (date, kind) in reference {
        days.insert(date, kind == "workday");
    }
    for (date, kind) in tenant {
        days.insert(date, kind == "workday");
    }
    Ok(WorkCalendar { days })
}

fn parse_flow<'a>(loaded: &'a Loaded, flow_key: &str) -> Result<&'a FlowDef> {
    flow_of(&loaded.def, flow_key).ok_or_else(|| Error::invalid("流程不存在"))
}

fn effective_node_order(
    flow: &FlowDef,
    range: &super::workflow::EffectiveRange,
    requested: Option<&[String]>,
) -> Result<Vec<String>> {
    let selected: HashSet<&str> = match requested {
        Some(keys) => {
            if keys.is_empty() {
                return Err(Error::invalid("请至少选择一个关键节点"));
            }
            for key in keys {
                if !range.allows_node(key) {
                    return Err(Error::invalid("所选节点不在运行范围内"));
                }
                if !flow.nodes.iter().any(|node| node.key == *key) {
                    return Err(Error::invalid("所选流程节点不存在"));
                }
            }
            keys.iter().map(String::as_str).collect()
        }
        None => range.nodes.iter().map(String::as_str).collect(),
    };
    Ok(flow
        .nodes
        .iter()
        .filter(|node| selected.contains(node.key.as_str()))
        .map(|node| node.key.clone())
        .collect())
}

// ---------------------------------------------------------------------------
// Data loading
// ---------------------------------------------------------------------------

async fn ensure_plan(tx: &mut Tx, loaded: &Loaded, member: Uuid) -> Result<PlanRow> {
    sqlx::query(
        "INSERT INTO project_plans(tenant_id,project_id,template_version,created_by)
         VALUES(current_tenant(),$1,$2,$3)
         ON CONFLICT(tenant_id,project_id) DO NOTHING",
    )
    .bind(loaded.row.id)
    .bind(loaded.row.template_version)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    sqlx::query_as::<_, PlanRow>(
        "SELECT template_version,revision,baseline_revision,updated_at
         FROM project_plans WHERE project_id=$1",
    )
    .bind(loaded.row.id)
    .fetch_one(&mut **tx)
    .await
    .map_err(Into::into)
}

async fn lock_plan(tx: &mut Tx, loaded: &Loaded, member: Uuid) -> Result<PlanRow> {
    ensure_plan(tx, loaded, member).await?;
    sqlx::query_as::<_, PlanRow>(
        "SELECT template_version,revision,baseline_revision,updated_at
         FROM project_plans WHERE project_id=$1 FOR UPDATE",
    )
    .bind(loaded.row.id)
    .fetch_one(&mut **tx)
    .await
    .map_err(Into::into)
}

pub(super) async fn get_plan(tx: &mut Tx, project_id: Uuid) -> Result<Option<PlanRow>> {
    Ok(sqlx::query_as::<_, PlanRow>(
        "SELECT template_version,revision,baseline_revision,updated_at
         FROM project_plans WHERE project_id=$1",
    )
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn load_auto_plan(tx: &mut Tx, project_id: Uuid) -> Result<Vec<PlanAutoRule>> {
    let value: Option<Value> =
        sqlx::query_scalar("SELECT auto_plan FROM project_plans WHERE project_id=$1")
            .bind(project_id)
            .fetch_optional(&mut **tx)
            .await?;
    Ok(value
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default())
}

async fn fetch_item(tx: &mut Tx, project_id: Uuid, id: Uuid) -> Result<Option<ItemRow>> {
    Ok(sqlx::query_as::<_, ItemRow>(&format!(
        "SELECT {ITEM_COLUMNS} FROM plan_items i WHERE i.project_id=$1 AND i.id=$2"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn load_active_items(tx: &mut Tx, project_id: Uuid) -> Result<Vec<ItemRow>> {
    Ok(sqlx::query_as::<_, ItemRow>(&format!(
        "SELECT {ITEM_COLUMNS} FROM plan_items i
         WHERE i.project_id=$1 AND i.removed_at IS NULL
         ORDER BY i.sort_order,i.created_at,i.id"
    ))
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?)
}

async fn load_scopes(tx: &mut Tx, project_id: Uuid) -> Result<Vec<ScopeRow>> {
    Ok(sqlx::query_as::<_, ScopeRow>(&format!(
        "SELECT {SCOPE_COLUMNS},
           COALESCE(mi.name,'') included_by_name,
           mr.name removed_by_name,
           rev.title revision_title
         FROM plan_scope_items s
         LEFT JOIN record_revisions rev ON rev.tenant_id=s.tenant_id AND rev.project_id=s.project_id
           AND rev.record_id=s.record_id AND rev.revision=s.record_revision
         LEFT JOIN memberships mi ON mi.id=s.included_by
         LEFT JOIN memberships mr ON mr.id=s.removed_by
         WHERE s.project_id=$1
         ORDER BY s.included_at,s.id"
    ))
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?)
}

async fn load_links(tx: &mut Tx, project_id: Uuid) -> Result<Vec<LinkRow>> {
    Ok(sqlx::query_as::<_, LinkRow>(
        "SELECT l.id,l.item_id,l.instance_id,l.input_revision,l.linked_by,l.linked_at,
           l.link_kind,l.active,l.replaces_link_id,l.match_note,
           COALESCE(m.name,'') linked_by_name,
           i.flow_key instance_flow_key,i.range_key instance_range_key,i.status instance_status,
           i.exit_reached,i.created_at instance_created_at,i.completed_at instance_completed_at
         FROM plan_run_links l
         JOIN flow_instances i ON i.id=l.instance_id AND i.project_id=l.project_id
         LEFT JOIN memberships m ON m.id=l.linked_by
         WHERE l.project_id=$1
         ORDER BY l.linked_at,l.id",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?)
}

async fn load_members(
    tx: &mut Tx,
    project_id: Uuid,
    owner_ids: &[Uuid],
) -> Result<HashMap<Uuid, MemberRow>> {
    let mut members: HashMap<Uuid, MemberRow> = sqlx::query_as::<_, MemberRow>(
        "SELECT m.id,m.name,u.username,m.active,pm.role
         FROM project_members pm
         JOIN memberships m ON m.id=pm.membership_id
         JOIN users u ON u.id=m.user_id
         WHERE pm.project_id=$1
         ORDER BY pm.role,m.name",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|row| (row.id, row))
    .collect();
    let missing: Vec<Uuid> = owner_ids
        .iter()
        .copied()
        .filter(|id| !members.contains_key(id))
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !missing.is_empty() {
        let rows: Vec<MemberRow> = sqlx::query_as(
            "SELECT m.id,m.name,u.username,m.active,''::text role
             FROM memberships m JOIN users u ON u.id=m.user_id
             WHERE m.id=ANY($1)",
        )
        .bind(&missing)
        .fetch_all(&mut **tx)
        .await?;
        for row in rows {
            members.insert(row.id, row);
        }
    }
    Ok(members)
}

async fn load_records(
    tx: &mut Tx,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, RecordMeta>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<RecordMeta> = sqlx::query_as(
        "SELECT id,view_key,title,revision,status,data,deleted_at,updated_at
         FROM records WHERE project_id=$1 AND id=ANY($2)",
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row)).collect())
}

/// Loads everything needed to render plan actuals and risks. Removed plan
/// items are intentionally excluded; scopes and run links keep their history.
pub(super) struct LoadedPlanData {
    pub plan: PlanRow,
    pub items: Vec<ItemRow>,
    pub scopes: Vec<ScopeRow>,
    pub links: Vec<LinkRow>,
    pub node_runs: HashMap<(Uuid, String), NodeRunRow>,
    pub records: HashMap<Uuid, RecordMeta>,
    pub members: HashMap<Uuid, MemberRow>,
}

pub(super) async fn load_plan_data(
    tx: &mut Tx,
    loaded: &Loaded,
    plan: PlanRow,
) -> Result<LoadedPlanData> {
    let project_id = loaded.row.id;
    let items = load_active_items(tx, project_id).await?;
    let scopes = load_scopes(tx, project_id).await?;
    let links = load_links(tx, project_id).await?;
    let mut record_ids: HashSet<Uuid> = HashSet::new();
    for item in &items {
        if let Some(id) = item.record_id {
            record_ids.insert(id);
        }
        if let Some(id) = item.batch_ref {
            record_ids.insert(id);
        }
    }
    for scope in &scopes {
        record_ids.insert(scope.record_id);
        if let Some(id) = scope.batch_ref {
            record_ids.insert(id);
        }
    }
    let record_ids: Vec<Uuid> = record_ids.into_iter().collect();
    let records = load_records(tx, project_id, &record_ids).await?;
    let owner_ids: Vec<Uuid> = items
        .iter()
        .filter_map(|item| item.owner_membership_id)
        .collect();
    let members = load_members(tx, project_id, &owner_ids).await?;
    let mut node_runs = HashMap::new();
    let instance_ids: Vec<Uuid> = links.iter().map(|link| link.instance_id).collect();
    if !instance_ids.is_empty() {
        let rows: Vec<NodeRunRow> = sqlx::query_as(
            "SELECT instance_id,node_key,status,created_at,completed_at
             FROM node_runs WHERE instance_id=ANY($1)
             ORDER BY round DESC,created_at DESC,id DESC",
        )
        .bind(&instance_ids)
        .fetch_all(&mut **tx)
        .await?;
        for row in rows {
            node_runs
                .entry((row.instance_id, row.node_key.clone()))
                .or_insert(row);
        }
    }
    Ok(LoadedPlanData {
        plan,
        items,
        scopes,
        links,
        node_runs,
        records,
        members,
    })
}

/// Mirrors `record::patch` authorization: active flow tasks may allow an
/// update even when the generic role grant would not, and may deny it too.
async fn record_editable(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    record_id: Uuid,
) -> Result<bool> {
    let row: Option<(String, bool)> = sqlx::query_as(
        "SELECT view_key,(deleted_at IS NULL) FROM records WHERE id=$1 AND project_id=$2",
    )
    .bind(record_id)
    .bind(loaded.row.id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((view_key, alive)) = row else {
        return Ok(false);
    };
    if !alive {
        return Ok(false);
    }
    let Some(view) = view_for(&loaded.def, &view_key) else {
        return Ok(false);
    };
    super::record_service::editable(tx, loaded, view, record_id, member, admin).await
}

async fn can_edit_item(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    item: &ItemRow,
) -> Result<bool> {
    match item.record_id {
        Some(record_id) => record_editable(tx, loaded, member, admin, record_id).await,
        None => Ok(loaded.role == "owner"),
    }
}

// ---------------------------------------------------------------------------
// Preview and schedule calculation
// ---------------------------------------------------------------------------

struct PreviewContext {
    items: Vec<ItemRow>,
    records: HashMap<Uuid, RecordMeta>,
    members: HashMap<Uuid, MemberRow>,
    active_link_items: HashSet<Uuid>,
    calendar: WorkCalendar,
}

async fn load_preview_context(tx: &mut Tx, loaded: &Loaded) -> Result<PreviewContext> {
    let project_id = loaded.row.id;
    let items = load_active_items(tx, project_id).await?;
    let owner_ids: Vec<Uuid> = items
        .iter()
        .filter_map(|item| item.owner_membership_id)
        .collect();
    let members = load_members(tx, project_id, &owner_ids).await?;
    let rows: Vec<RecordMeta> = sqlx::query_as(
        "SELECT id,view_key,title,revision,status,data,deleted_at,updated_at
         FROM records WHERE project_id=$1 AND deleted_at IS NULL
         ORDER BY updated_at DESC,id DESC",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let records = rows.into_iter().map(|row| (row.id, row)).collect();
    let active_link_items: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT item_id FROM plan_run_links WHERE project_id=$1 AND active",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let calendar = load_calendar(tx).await?;
    Ok(PreviewContext {
        items,
        records,
        members,
        active_link_items: active_link_items.into_iter().collect(),
        calendar,
    })
}

fn role_label(role: &str) -> &str {
    match role {
        "owner" => "所有者",
        "editor" => "编辑者",
        "viewer" => "查看者",
        "guest" => "访客",
        other => other,
    }
}

fn active_project_members(ctx: &PreviewContext, role: Option<&str>) -> Vec<Uuid> {
    let mut out: Vec<Uuid> = ctx
        .members
        .values()
        .filter(|member| {
            member.active && !member.role.is_empty() && role.is_none_or(|role| member.role == role)
        })
        .map(|member| member.id)
        .collect();
    out.sort();
    out
}

fn default_node_owner(node: &NodeDef, ctx: &PreviewContext) -> (Option<Uuid>, Option<String>) {
    if let Some(role) = node.plan_role.as_deref() {
        let candidates = active_project_members(ctx, Some(role));
        return match candidates.len() {
            0 => (
                None,
                Some(format!(
                    "计划责任角色「{}」没有有效项目成员",
                    role_label(role)
                )),
            ),
            1 => (Some(candidates[0]), None),
            count => (
                None,
                Some(format!(
                    "计划责任角色「{}」有 {count} 位候选成员，请选择负责人",
                    role_label(role)
                )),
            ),
        };
    }
    if let Some(executor) = &node.executor {
        match executor.kind.as_str() {
            "person" => {
                if let Some(id) = executor.membership_id
                    && valid_owner(&ctx.members, Some(id))
                {
                    return (Some(id), None);
                }
            }
            "role" => {
                if let Some(role) = executor.role.as_deref() {
                    let candidates = active_project_members(ctx, Some(role));
                    return match candidates.len() {
                        0 => (None, None),
                        1 => (Some(candidates[0]), None),
                        count => (
                            None,
                            Some(format!(
                                "执行角色「{}」有 {count} 位候选成员，请选择负责人",
                                role_label(role)
                            )),
                        ),
                    };
                }
            }
            _ => {}
        }
    }
    (None, None)
}

#[derive(Clone)]
struct ScheduledNode {
    start: Option<NaiveDate>,
    end: Option<NaiveDate>,
    tentative: bool,
    locked: bool,
    actual: bool,
    days: Option<i32>,
    owner: Option<Uuid>,
    source: String,
    warnings: Vec<String>,
}

fn next_workday_date(calendar: &WorkCalendar, date: NaiveDate) -> NaiveDate {
    calendar.next_workday(date)
}

fn compute_preview(
    loaded: &Loaded,
    ctx: &PreviewContext,
    input: &PreviewInput,
) -> Result<PreviewResult> {
    let mut conflict_list: Vec<PreviewConflict> = Vec::new();
    let mut parent_item: Option<&ItemRow> = None;
    let mut context_parent_id: Option<Uuid> = None;
    if let Some(id) = input.record_item_id {
        let item = ctx
            .items
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| not_found("计划项不存在或已移除"))?;
        if item.item_type != "record" {
            return Err(Error::invalid("仅记录计划可以按记录计划预览排期"));
        }
        if let Some(record_id) = item.record_id {
            let visible = ctx.records.get(&record_id).is_some_and(|record| {
                view_for(&loaded.def, &record.view_key)
                    .is_some_and(|view| has_action(view, &loaded.role, "view"))
            });
            if !visible {
                return Err(not_found("记录计划不存在或不可见"));
            }
        }
        parent_item = Some(item);
        context_parent_id = Some(id);
    } else if let Some(id) = input.parent_id {
        let item = ctx
            .items
            .iter()
            .find(|item| item.id == id)
            .ok_or_else(|| not_found("计划项不存在或已移除"))?;
        if !matches!(item.item_type.as_str(), "stage" | "record") {
            return Err(Error::invalid("只能为阶段或记录计划预览节点排期"));
        }
        if item.item_type == "record"
            && let Some(record_id) = item.record_id
        {
            let visible = ctx.records.get(&record_id).is_some_and(|record| {
                view_for(&loaded.def, &record.view_key)
                    .is_some_and(|view| has_action(view, &loaded.role, "view"))
            });
            if !visible {
                return Err(not_found("记录计划不存在或不可见"));
            }
        }
        parent_item = Some(item);
        context_parent_id = Some(id);
    }

    if let Some(record_id) = input.record_id
        && parent_item.is_none()
    {
        let visible = ctx.records.get(&record_id).is_some_and(|record| {
            view_for(&loaded.def, &record.view_key)
                .is_some_and(|view| has_action(view, &loaded.role, "view"))
        });
        if !visible {
            return Err(not_found("记录不存在或不可见"));
        }
    }

    let flow_key = input
        .flow_key
        .clone()
        .or_else(|| parent_item.and_then(|item| item.flow_key.clone()))
        .or_else(|| (loaded.def.flows.len() == 1).then(|| loaded.def.flows[0].key.clone()))
        .ok_or_else(|| Error::invalid("请选择计划使用的流程"))?;
    let flow = parse_flow(loaded, &flow_key)?;
    let flow_name = flow.name.clone();
    let range_key = input
        .range_key
        .clone()
        .or_else(|| parent_item.and_then(|item| item.range_key.clone()))
        .unwrap_or_else(|| FULL_RANGE.to_owned());
    let range = effective_range(flow, &range_key)?;
    let range_name = range.name.clone();

    if parent_item.is_none()
        && let Some(record_id) = input.record_id
        && let Some(found) = ctx.items.iter().find(|item| {
            item.item_type == "record"
                && item.record_id == Some(record_id)
                && item.flow_key.as_deref() == Some(flow_key.as_str())
                && item.range_key.as_deref() == Some(range_key.as_str())
        })
    {
        parent_item = Some(found);
        context_parent_id = Some(found.id);
    }

    let existing_nodes: HashMap<String, ItemRow> = context_parent_id
        .map(|parent_id| {
            ctx.items
                .iter()
                .filter(|item| item.parent_id == Some(parent_id) && item.item_type == "node")
                .filter_map(|item| {
                    item.node_key
                        .as_ref()
                        .map(|key| (key.clone(), item.clone()))
                })
                .collect()
        })
        .unwrap_or_default();
    let existing_start = parent_item.and_then(|item| item.planned_start).or_else(|| {
        existing_nodes
            .values()
            .filter_map(|item| item.planned_start)
            .min()
    });
    let start_date = input
        .start_date
        .or(existing_start)
        .ok_or_else(|| Error::invalid("请选择计划起始日"))?;

    // A started or locked node is never silently rescheduled.
    let parent_has_active_link =
        context_parent_id.is_some_and(|id| ctx.active_link_items.contains(&id));
    let parent_visible = parent_item.is_none_or(|item| {
        item.record_id.is_none_or(|record_id| {
            ctx.records.get(&record_id).is_some_and(|record| {
                view_for(&loaded.def, &record.view_key)
                    .is_some_and(|view| has_action(view, &loaded.role, "view"))
            })
        })
    });
    if !parent_visible {
        return Err(not_found("计划项不可见"));
    }

    let selected_keys = effective_node_order(flow, &range, input.node_keys.as_deref())?;
    let selected_set: HashSet<&str> = selected_keys.iter().map(String::as_str).collect();
    let node_by_key: HashMap<&str, &NodeDef> = flow
        .nodes
        .iter()
        .map(|node| (node.key.as_str(), node))
        .collect();

    let overrides: HashMap<String, &PreviewOverride> = input
        .overrides
        .iter()
        .map(|item| (item.node_key.clone(), item))
        .collect();

    // Deterministic DAG (return edges are ignored; conditional branches begin
    // as tentative until the scheduler sets dates for them).
    let mut dets: HashMap<String, Vec<String>> = HashMap::new();
    let mut conds: HashMap<String, Vec<String>> = HashMap::new();
    for edge in &flow.edges {
        if edge.kind == "return"
            || edge.from == edge.to
            || !selected_set.contains(edge.from.as_str())
            || !selected_set.contains(edge.to.as_str())
        {
            continue;
        }
        if edge.kind == "condition" {
            conds
                .entry(edge.to.clone())
                .or_default()
                .push(edge.from.clone());
        } else {
            dets.entry(edge.to.clone())
                .or_default()
                .push(edge.from.clone());
        }
    }
    let order_index: HashMap<&str, usize> = flow
        .nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| (node.key.as_str(), idx))
        .collect();
    for list in dets.values_mut().chain(conds.values_mut()) {
        list.sort_by_key(|key| order_index.get(key.as_str()).copied().unwrap_or(usize::MAX));
        list.dedup();
    }

    let mut indegree: HashMap<String, usize> = selected_keys
        .iter()
        .map(|key| {
            (
                key.clone(),
                dets.get(key).map_or(0, |list| {
                    list.iter()
                        .filter(|pred| selected_set.contains(pred.as_str()))
                        .count()
                }),
            )
        })
        .collect();
    let mut adjacency: HashMap<String, Vec<String>> = HashMap::new();
    for (to, preds) in &dets {
        for pred in preds {
            if selected_set.contains(pred.as_str()) {
                adjacency.entry(pred.clone()).or_default().push(to.clone());
            }
        }
    }
    let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    for key in &selected_keys {
        if indegree.get(key).copied().unwrap_or(0) == 0 {
            queue.push_back(key.clone());
        }
    }
    let mut topo: Vec<String> = Vec::new();
    while let Some(key) = queue.pop_front() {
        topo.push(key.clone());
        if let Some(targets) = adjacency.get(&key) {
            for target in targets {
                if let Some(value) = indegree.get_mut(target) {
                    *value = value.saturating_sub(1);
                    if *value == 0 {
                        queue.push_back(target.clone());
                    }
                }
            }
        }
    }

    let mut computed: HashMap<String, ScheduledNode> = HashMap::new();
    let mut preview_items: Vec<PreviewItem> = Vec::new();
    let mut owner_conflicts: Vec<PreviewConflict> = Vec::new();

    for key in &topo {
        let Some(node) = node_by_key.get(key.as_str()).copied() else {
            continue;
        };
        let existing = existing_nodes.get(key);
        let override_item = overrides.get(key).copied();
        let mut warnings: Vec<String> = Vec::new();

        let mut days = override_item
            .and_then(|item| item.plan_days)
            .or_else(|| existing.and_then(|item| item.plan_days))
            .or(node.plan_days);
        if let Some(value) = days
            && !(1..=365).contains(&value)
        {
            warnings.push("默认工期必须是 1 到 365 个工作日".into());
            days = None;
        }
        if let Some(value) = override_item.and_then(|item| item.plan_days)
            && !(1..=365).contains(&value)
        {
            conflict_list.push(PreviewConflict {
                node_key: Some(key.clone()),
                kind: "invalid_duration".into(),
                message: "默认工期必须是 1 到 365 个工作日".into(),
            });
        }

        let existing_actual = existing
            .is_some_and(|item| ctx.active_link_items.contains(&item.id) || parent_has_active_link);
        let existing_locked = existing.is_some_and(|item| item.locked);
        let unlock_requested = override_item.and_then(|item| item.locked) == Some(false);
        let immutable_lock = existing_locked && !unlock_requested;
        let override_dates = override_item
            .is_some_and(|item| item.planned_start.is_some() || item.planned_end.is_some());
        let immutable = existing_actual || immutable_lock;

        // Owner selection: explicit override > existing > template default.
        let owner = if let Some(value) = override_item.and_then(|item| item.owner_membership_id) {
            if !valid_owner(&ctx.members, Some(value)) {
                let message = "所选负责人不是有效项目成员".to_owned();
                warnings.push(message.clone());
                owner_conflicts.push(PreviewConflict {
                    node_key: Some(key.clone()),
                    kind: "invalid_owner".into(),
                    message,
                });
            }
            Some(value)
        } else if let Some(value) = existing.and_then(|item| item.owner_membership_id) {
            Some(value)
        } else {
            let (value, warning) = default_node_owner(node, ctx);
            if let Some(warning) = warning {
                warnings.push(warning);
            }
            value
        };

        let preds = dets.get(key).cloned().unwrap_or_default();
        let cond_preds = conds.get(key).cloned().unwrap_or_default();

        let scheduled: ScheduledNode;
        if immutable {
            if override_dates {
                warnings.push("已锁定或已开始的节点保留原计划日期".into());
            }
            let start = existing.and_then(|item| item.planned_start);
            let end = existing.and_then(|item| item.planned_end);
            scheduled = ScheduledNode {
                start,
                end,
                tentative: existing
                    .is_some_and(|item| item.tentative && item.planned_start.is_none()),
                locked: existing.is_some_and(|item| item.locked)
                    || !existing_actual && override_item.and_then(|item| item.locked) == Some(true),
                actual: existing_actual,
                days,
                owner,
                source: if existing_actual { "actual" } else { "locked" }.into(),
                warnings,
            };
        } else if override_dates {
            let mut start = override_item.and_then(|item| item.planned_start);
            let mut end = override_item.and_then(|item| item.planned_end);
            if start.is_none() && end.is_some() {
                // Compute the earliest start from deterministic predecessors.
                let pred_ends: Option<Vec<NaiveDate>> = if preds.is_empty() {
                    Some(vec![])
                } else {
                    preds
                        .iter()
                        .map(|pred| computed.get(pred).and_then(|value| value.end))
                        .collect()
                };
                match pred_ends {
                    Some(ends) if ends.is_empty() => {
                        start = Some(ctx.calendar.align_on_or_after(start_date))
                    }
                    Some(ends) => {
                        if let Some(max_end) = ends.into_iter().max() {
                            start = Some(next_workday_date(&ctx.calendar, max_end));
                        }
                    }
                    None => {}
                }
            }
            if start.is_some() && end.is_none() {
                end = days.map(|value| ctx.calendar.add_working_days(start.unwrap(), value));
            }
            if let (Some(start_date), Some(end_date)) = (start, end)
                && end_date < start_date
            {
                conflict_list.push(PreviewConflict {
                    node_key: Some(key.clone()),
                    kind: "invalid_date_range".into(),
                    message: format!("「{}」的结束日期早于开始日期", node.name),
                });
            }
            scheduled = ScheduledNode {
                start,
                end,
                tentative: false,
                locked: override_item.and_then(|item| item.locked).unwrap_or(false),
                actual: false,
                days,
                owner,
                source: "override".into(),
                warnings,
            };
        } else if override_item.and_then(|item| item.locked) == Some(true)
            && existing
                .is_some_and(|item| item.planned_start.is_some() || item.planned_end.is_some())
        {
            let start = existing.and_then(|item| item.planned_start);
            let end = existing.and_then(|item| item.planned_end);
            scheduled = ScheduledNode {
                start,
                end,
                tentative: false,
                locked: true,
                actual: false,
                days,
                owner,
                source: "locked".into(),
                warnings,
            };
        } else {
            let cond_only = preds.is_empty() && !cond_preds.is_empty();
            let pred_tentative = preds
                .iter()
                .any(|pred| computed.get(pred).is_some_and(|value| value.tentative));
            let pred_missing = preds
                .iter()
                .any(|pred| computed.get(pred).is_none_or(|value| value.end.is_none()));
            if cond_only {
                warnings.push("条件分支尚未确定，设置日期后可排期".into());
                scheduled = ScheduledNode {
                    start: None,
                    end: None,
                    tentative: true,
                    locked: false,
                    actual: false,
                    days,
                    owner,
                    source: "tentative".into(),
                    warnings,
                };
            } else if pred_tentative {
                warnings.push("前置节点仍为待定，当前节点暂待定".into());
                scheduled = ScheduledNode {
                    start: None,
                    end: None,
                    tentative: true,
                    locked: false,
                    actual: false,
                    days,
                    owner,
                    source: "tentative".into(),
                    warnings,
                };
            } else if pred_missing {
                warnings.push("前置节点尚未排期".into());
                scheduled = ScheduledNode {
                    start: None,
                    end: None,
                    tentative: false,
                    locked: false,
                    actual: false,
                    days,
                    owner,
                    source: "pending".into(),
                    warnings,
                };
            } else if let Some(value) = days {
                let start = if preds.is_empty() {
                    ctx.calendar.align_on_or_after(start_date)
                } else {
                    let max_end = preds
                        .iter()
                        .filter_map(|pred| computed.get(pred).and_then(|value| value.end))
                        .max()
                        .expect("pred ends present");
                    next_workday_date(&ctx.calendar, max_end)
                };
                let end = ctx.calendar.add_working_days(start, value);
                scheduled = ScheduledNode {
                    start: Some(start),
                    end: Some(end),
                    tentative: false,
                    locked: false,
                    actual: false,
                    days,
                    owner,
                    source: "auto".into(),
                    warnings,
                };
            } else {
                warnings.push("节点未设置默认工期，待补充日期".into());
                scheduled = ScheduledNode {
                    start: None,
                    end: None,
                    tentative: false,
                    locked: false,
                    actual: false,
                    days: None,
                    owner,
                    source: "pending".into(),
                    warnings,
                };
            }
        }

        let changed = match existing {
            None => true,
            Some(item) => {
                scheduled.start != item.planned_start
                    || scheduled.end != item.planned_end
                    || scheduled.tentative != item.tentative
                    || scheduled.locked != item.locked
                    || scheduled.owner != item.owner_membership_id
                    || scheduled.days != item.plan_days
            }
        };
        let owner_name = scheduled
            .owner
            .and_then(|id| ctx.members.get(&id))
            .map(|member| member.name.clone());
        preview_items.push(PreviewItem {
            node_key: key.clone(),
            node_name: node.name.clone(),
            item_id: existing.map(|item| item.id),
            plan_days: scheduled.days,
            planned_start: scheduled.start,
            planned_end: scheduled.end,
            owner_membership_id: scheduled.owner,
            owner_name,
            tentative: scheduled.tentative,
            locked: scheduled.locked,
            actual: scheduled.actual,
            is_new: existing.is_none(),
            changed,
            source: scheduled.source.clone(),
            predecessors: preds.clone(),
            existing_planned_start: existing.and_then(|item| item.planned_start),
            existing_planned_end: existing.and_then(|item| item.planned_end),
            warnings: scheduled.warnings.clone(),
        });
        computed.insert(key.clone(), scheduled);
    }

    // Nodes left out of the topological order are part of a dependency cycle.
    for key in &selected_keys {
        if computed.contains_key(key) {
            continue;
        }
        let Some(node) = node_by_key.get(key.as_str()).copied() else {
            continue;
        };
        let existing = existing_nodes.get(key);
        let owner = existing
            .and_then(|item| item.owner_membership_id)
            .or_else(|| default_node_owner(node, ctx).0);
        let start = existing.and_then(|item| item.planned_start);
        let end = existing.and_then(|item| item.planned_end);
        let locked = existing.is_some_and(|item| item.locked);
        let actual = existing
            .is_some_and(|item| ctx.active_link_items.contains(&item.id) || parent_has_active_link);
        conflict_list.push(PreviewConflict {
            node_key: Some(key.clone()),
            kind: "dependency_cycle".into(),
            message: format!("「{}」所在连线存在循环依赖，无法自动排期", node.name),
        });
        let thing = ScheduledNode {
            start,
            end,
            tentative: start.is_none(),
            locked,
            actual,
            days: existing.and_then(|item| item.plan_days).or(node.plan_days),
            owner,
            source: "cycle".into(),
            warnings: vec!["前置关系存在循环依赖".into()],
        };
        preview_items.push(PreviewItem {
            node_key: key.clone(),
            node_name: node.name.clone(),
            item_id: existing.map(|item| item.id),
            plan_days: thing.days,
            planned_start: thing.start,
            planned_end: thing.end,
            owner_membership_id: thing.owner,
            owner_name: thing
                .owner
                .and_then(|id| ctx.members.get(&id))
                .map(|member| member.name.clone()),
            tentative: thing.tentative,
            locked: thing.locked,
            actual: thing.actual,
            is_new: existing.is_none(),
            changed: true,
            source: thing.source.clone(),
            predecessors: dets.get(key).cloned().unwrap_or_default(),
            existing_planned_start: existing.and_then(|item| item.planned_start),
            existing_planned_end: existing.and_then(|item| item.planned_end),
            warnings: thing.warnings.clone(),
        });
        computed.insert(key.clone(), thing);
    }
    // Keep the template order stable regardless of DAG traversal.
    preview_items.sort_by_key(|item| {
        order_index
            .get(item.node_key.as_str())
            .copied()
            .unwrap_or(usize::MAX)
    });

    conflict_list.extend(owner_conflicts);
    let affected: Vec<PreviewAffected> = preview_items
        .iter()
        .filter(|item| item.changed && item.item_id.is_some())
        .map(|item| PreviewAffected {
            node_key: item.node_key.clone(),
            item_id: item.item_id,
            before_start: item.existing_planned_start,
            before_end: item.existing_planned_end,
            after_start: item.planned_start,
            after_end: item.planned_end,
        })
        .collect();
    Ok(PreviewResult {
        flow_key,
        flow_name,
        range_key,
        range_name,
        start_date,
        record_item_id: parent_item
            .filter(|item| item.item_type == "record")
            .map(|item| item.id)
            .or(input.record_item_id),
        items: preview_items,
        affected,
        conflicts: conflict_list,
    })
}
fn dependencies_have_cycle(id: Uuid, all: &HashMap<Uuid, Vec<Uuid>>) -> bool {
    fn walk(
        start: Uuid,
        current: Uuid,
        all: &HashMap<Uuid, Vec<Uuid>>,
        stack: &mut Vec<Uuid>,
    ) -> bool {
        let Some(preds) = all.get(&current) else {
            return false;
        };
        for pred in preds {
            if *pred == start || stack.contains(pred) {
                return true;
            }
            stack.push(*pred);
            if walk(start, *pred, all, stack) {
                return true;
            }
            stack.pop();
        }
        false
    }
    walk(id, id, all, &mut Vec::new())
}

// ---------------------------------------------------------------------------
// Snapshots and diffs
// ---------------------------------------------------------------------------

fn strip_volatile(mut value: Value) -> Value {
    if let Some(map) = value.as_object_mut() {
        for key in [
            "created_at",
            "updated_at",
            "created_by",
            "included_by_name",
            "removed_by_name",
        ] {
            map.remove(key);
        }
    }
    value
}

async fn plan_snapshot(tx: &mut Tx, project_id: Uuid, template_version: i32) -> Result<Value> {
    let items = load_active_items(tx, project_id).await?;
    let scopes = load_scopes(tx, project_id).await?;
    let auto_plan = load_auto_plan(tx, project_id).await?;
    let item_values: Vec<Value> = items
        .iter()
        .map(|item| serde_json::to_value(item).unwrap_or(Value::Null))
        .map(strip_volatile)
        .collect();
    let scope_values: Vec<Value> = scopes
        .iter()
        .map(|scope| serde_json::to_value(scope).unwrap_or(Value::Null))
        .map(strip_volatile)
        .collect();
    Ok(json!({
        "template_version": template_version,
        "auto_plan": auto_plan,
        "items": item_values,
        "scopes": scope_values,
    }))
}

fn diff_entities(prev: &[Value], next: &[Value]) -> (Vec<Value>, Vec<Value>, Vec<Value>) {
    let prev_map: HashMap<&str, &Value> = prev
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str).map(|id| (id, item)))
        .collect();
    let next_map: HashMap<&str, &Value> = next
        .iter()
        .filter_map(|item| item.get("id").and_then(Value::as_str).map(|id| (id, item)))
        .collect();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut changed = Vec::new();
    for (id, item) in &next_map {
        match prev_map.get(id) {
            None => added.push((*item).clone()),
            Some(old) => {
                let before = old.as_object().cloned().unwrap_or_default();
                let after = item.as_object().cloned().unwrap_or_default();
                let mut changes = serde_json::Map::new();
                let mut keys: HashSet<&String> = before.keys().collect();
                keys.extend(after.keys());
                let mut keys: Vec<&String> = keys.into_iter().collect();
                keys.sort();
                for key in keys {
                    let a = before.get(key).cloned().unwrap_or(Value::Null);
                    let b = after.get(key).cloned().unwrap_or(Value::Null);
                    if a != b {
                        changes.insert(key.clone(), json!({"before": a, "after": b}));
                    }
                }
                if !changes.is_empty() {
                    changed.push(json!({
                        "id": id,
                        "title": item.get("title").cloned().unwrap_or(Value::Null),
                        "record_id": item
                            .get("record_id")
                            .cloned()
                            .or_else(|| old.get("record_id").cloned())
                            .unwrap_or(Value::Null),
                        "changes": changes,
                    }));
                }
            }
        }
    }
    for (id, item) in &prev_map {
        if !next_map.contains_key(id) {
            removed.push((*item).clone());
        }
    }
    added.sort_by_key(|item| {
        item.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    });
    removed.sort_by_key(|item| {
        item.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    });
    changed.sort_by_key(|item| {
        item.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    });
    (added, removed, changed)
}

fn snapshot_diff(prev: Option<&Value>, next: &Value) -> Value {
    let empty = Vec::new();
    let prev_items = prev
        .and_then(|value| value.get("items"))
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let next_items = next
        .get("items")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let prev_scopes = prev
        .and_then(|value| value.get("scopes"))
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let next_scopes = next
        .get("scopes")
        .and_then(Value::as_array)
        .unwrap_or(&empty);
    let (added_items, removed_items, changed_items) = diff_entities(prev_items, next_items);
    let (added_scopes, removed_scopes, changed_scopes) = diff_entities(prev_scopes, next_scopes);
    let count = |items: &[Value]| items.len() as i64;
    json!({
        "added_items": added_items,
        "removed_items": removed_items,
        "changed_items": changed_items,
        "added_scopes": added_scopes,
        "removed_scopes": removed_scopes,
        "changed_scopes": changed_scopes,
        "summary": {
            "added_items": count(&added_items),
            "removed_items": count(&removed_items),
            "changed_items": count(&changed_items),
            "added_scopes": count(&added_scopes),
            "removed_scopes": count(&removed_scopes),
            "changed_scopes": count(&changed_scopes),
        }
    })
}

/// Remove record-backed rows the current member cannot see from a historical
/// snapshot and its diff. This prevents history from leaking restricted views.
async fn filter_snapshot_for_member(
    tx: &mut Tx,
    loaded: &Loaded,
    snapshot: Value,
    diff: Value,
) -> Result<(Value, Value, PlanVisibility)> {
    let mut all: HashMap<String, Value> = HashMap::new();
    for key in ["items", "scopes"] {
        if let Some(rows) = snapshot.get(key).and_then(Value::as_array) {
            for row in rows {
                if let Some(id) = row.get("id").and_then(Value::as_str) {
                    all.entry(id.to_owned()).or_insert(row.clone());
                }
            }
        }
    }
    let mut record_id_set: HashSet<Uuid> = all
        .values()
        .filter_map(|row| {
            row.get("record_id")
                .and_then(Value::as_str)
                .and_then(|text| Uuid::parse_str(text).ok())
        })
        .collect();
    if let Some(obj) = diff.as_object() {
        for key in [
            "added_items",
            "removed_items",
            "changed_items",
            "added_scopes",
            "removed_scopes",
            "changed_scopes",
        ] {
            if let Some(rows) = obj.get(key).and_then(Value::as_array) {
                for row in rows {
                    if let Some(id) = row
                        .get("record_id")
                        .and_then(Value::as_str)
                        .and_then(|text| Uuid::parse_str(text).ok())
                    {
                        record_id_set.insert(id);
                    }
                }
            }
        }
    }
    let record_ids: Vec<Uuid> = record_id_set.into_iter().collect();
    let mut record_visible: HashMap<Uuid, bool> = HashMap::new();
    if !record_ids.is_empty() {
        let rows: Vec<(Uuid, String, bool, bool)> = sqlx::query_as(
            "SELECT id,view_key,(deleted_at IS NULL),created_at IS NOT NULL FROM records
             WHERE project_id=$1 AND id=ANY($2)",
        )
        .bind(loaded.row.id)
        .bind(&record_ids)
        .fetch_all(&mut **tx)
        .await?;
        for (id, view_key, alive, _) in rows {
            let visible = alive
                && view_for(&loaded.def, &view_key)
                    .is_some_and(|view| has_action(view, &loaded.role, "view"));
            record_visible.insert(id, visible);
        }
    }
    let visible_record = |row: &Value| -> bool {
        match row
            .get("record_id")
            .and_then(Value::as_str)
            .and_then(|text| Uuid::parse_str(text).ok())
        {
            Some(id) => record_visible.get(&id).copied().unwrap_or(false),
            None => true,
        }
    };
    // Maintain parent chains so a hidden record also hides its node rows even
    // if they predated the copied record_id field.
    let mut hidden_parents: HashSet<String> = HashSet::new();
    for row in all.values() {
        if !visible_record(row)
            && let Some(id) = row.get("id").and_then(Value::as_str)
        {
            hidden_parents.insert(id.to_owned());
        }
    }
    let row_visible = |row: &Value| -> bool {
        if !visible_record(row) {
            return false;
        }
        row.get("parent_id")
            .and_then(Value::as_str)
            .is_none_or(|parent| !hidden_parents.contains(parent))
    };
    let mut hidden_items = 0i64;
    let mut hidden_required = 0i64;
    let mut cleaned = snapshot.clone();
    if let Some(obj) = cleaned.as_object_mut() {
        if let Some(items) = obj.get("items").and_then(Value::as_array).cloned() {
            let kept: Vec<Value> = items
                .into_iter()
                .filter(|row| {
                    let show = row_visible(row);
                    if !show {
                        hidden_items += 1;
                    }
                    show
                })
                .collect();
            obj.insert("items".into(), Value::Array(kept));
        }
        if let Some(scopes) = obj.get("scopes").and_then(Value::as_array).cloned() {
            let kept: Vec<Value> = scopes
                .into_iter()
                .filter(|row| {
                    let show = row_visible(row);
                    if !show
                        && row.get("removed_at").is_none_or(Value::is_null)
                        && row.get("required").and_then(Value::as_bool) == Some(true)
                    {
                        hidden_required += 1;
                    }
                    show
                })
                .collect();
            obj.insert("scopes".into(), Value::Array(kept));
        }
    }
    let filter_diff_list = |value: Option<&Value>| -> Vec<Value> {
        value
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| {
                match row
                    .get("record_id")
                    .and_then(Value::as_str)
                    .and_then(|text| Uuid::parse_str(text).ok())
                {
                    Some(id) => record_visible.get(&id).copied().unwrap_or(false),
                    None => true,
                }
            })
            .cloned()
            .collect()
    };
    let mut cleaned_diff = diff.clone();
    if let Some(obj) = cleaned_diff.as_object_mut() {
        for key in [
            "added_items",
            "removed_items",
            "changed_items",
            "added_scopes",
            "removed_scopes",
            "changed_scopes",
        ] {
            let list = filter_diff_list(obj.get(key));
            obj.insert(key.into(), Value::Array(list));
        }
        let counts: Vec<(&'static str, usize)> = [
            "added_items",
            "removed_items",
            "changed_items",
            "added_scopes",
            "removed_scopes",
            "changed_scopes",
        ]
        .into_iter()
        .map(|key| {
            (
                key,
                obj.get(key).and_then(Value::as_array).map_or(0, Vec::len),
            )
        })
        .collect();
        if let Some(summary) = obj.get_mut("summary").and_then(Value::as_object_mut) {
            for (key, count) in counts {
                summary.insert(key.into(), json!(count));
            }
        }
    }
    let partial = hidden_items > 0 || hidden_required > 0;
    Ok((
        cleaned,
        cleaned_diff,
        PlanVisibility {
            partial,
            hidden_items,
            hidden_required_scopes: hidden_required,
            note: if partial {
                "部分交付记录不可见，历史版本仅按当前可见范围展示".into()
            } else {
                String::new()
            },
        },
    ))
}

// ---------------------------------------------------------------------------
// Options for the project plan UI
// ---------------------------------------------------------------------------

async fn load_plan_options(
    tx: &mut Tx,
    loaded: &Loaded,
    members: &HashMap<Uuid, MemberRow>,
) -> Result<(
    PlanTemplateInfo,
    Vec<PlanMemberOption>,
    Vec<PlanRecordOption>,
    Vec<PlanRecordOption>,
)> {
    let ready_members: Vec<PlanMemberOption> = {
        let mut list: Vec<PlanMemberOption> = members
            .values()
            .filter(|member| !member.role.is_empty())
            .map(|member| PlanMemberOption {
                id: member.id,
                name: member.name.clone(),
                username: member.username.clone(),
                role: member.role.clone(),
                active: member.active,
            })
            .collect();
        list.sort_by(|a, b| a.role.cmp(&b.role).then_with(|| a.name.cmp(&b.name)));
        list
    };
    let role_for_node = |node: &NodeDef| -> Option<String> {
        node.plan_role.clone().or_else(|| {
            node.executor.as_ref().and_then(|executor| {
                (executor.kind == "role")
                    .then(|| executor.role.clone())
                    .flatten()
            })
        })
    };
    let mut flows = Vec::new();
    for flow in &loaded.def.flows {
        let start = flow
            .start
            .clone()
            .or_else(|| flow.nodes.first().map(|node| node.key.clone()))
            .unwrap_or_default();
        let nodes: Vec<PlanNodeInfo> = flow
            .nodes
            .iter()
            .map(|node| {
                let role = role_for_node(node);
                PlanNodeInfo {
                    key: node.key.clone(),
                    name: node.name.clone(),
                    description: node.description.clone(),
                    plan_days: node.plan_days,
                    plan_role: node.plan_role.clone(),
                    terminal: node.terminal,
                    join: node.join,
                    plan_role_candidates: role
                        .as_deref()
                        .map(|role| {
                            ready_members
                                .iter()
                                .filter(|member| member.active && member.role == role)
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default(),
                }
            })
            .collect();
        let mut ranges = vec![PlanRangeInfo {
            key: FULL_RANGE.to_owned(),
            name: "全程".to_owned(),
            is_full: true,
            start: start.clone(),
            node_keys: flow.nodes.iter().map(|node| node.key.clone()).collect(),
            input_view: flow.input.as_ref().map(|input| input.view.clone()),
        }];
        for range in &flow.ranges {
            ranges.push(PlanRangeInfo {
                key: range.key.clone(),
                name: range.name.clone(),
                is_full: false,
                start: range.start.clone(),
                node_keys: range.node_keys.clone(),
                input_view: range
                    .input
                    .as_ref()
                    .or(flow.input.as_ref())
                    .map(|input| input.view.clone()),
            });
        }
        let edges = flow
            .edges
            .iter()
            .map(|edge| PlanEdgeInfo {
                from: edge.from.clone(),
                to: edge.to.clone(),
                kind: edge.kind.clone(),
                label: edge.label.clone(),
            })
            .collect();
        flows.push(PlanFlowInfo {
            key: flow.key.clone(),
            name: flow.name.clone(),
            description: flow.description.clone(),
            start,
            nodes,
            ranges,
            edges,
        });
    }
    let record_views: Vec<PlanViewOption> = loaded
        .def
        .views
        .iter()
        .filter(|view| has_action(view, &loaded.role, "view"))
        .map(|view| PlanViewOption {
            key: view.key.clone(),
            name: view.name.clone(),
        })
        .collect();
    let template = PlanTemplateInfo {
        current_version: loaded.row.template_version,
        flows,
        record_views,
    };
    let rows: Vec<RecordMeta> = sqlx::query_as(
        "SELECT id,view_key,title,revision,status,data,deleted_at,updated_at
         FROM records WHERE project_id=$1 AND deleted_at IS NULL
         ORDER BY updated_at DESC,id DESC LIMIT 500",
    )
    .bind(loaded.row.id)
    .fetch_all(&mut **tx)
    .await?;
    let mut options: Vec<PlanRecordOption> = Vec::new();
    for row in rows {
        let Some(view) = view_for(&loaded.def, &row.view_key) else {
            continue;
        };
        if !has_action(view, &loaded.role, "view") {
            continue;
        }
        let (owner, _, end) = record_defaults(&row.data, members);
        options.push(PlanRecordOption {
            id: row.id,
            title: row.title,
            view_key: row.view_key.clone(),
            view_name: view.name.clone(),
            revision: row.revision,
            status: row.status,
            confirmed_version: confirmed_version(&row.data, row.revision),
            batch_ref: data_uuid(&row.data, &["batch_ref"]),
            owner_membership_id: owner,
            planned_date: end,
            updated_at: row.updated_at,
        });
    }
    let mut batches: Vec<PlanRecordOption> = options
        .iter()
        .filter(|option| option.view_key == "batches" || option.view_name.contains("批次"))
        .cloned()
        .collect();
    if batches.is_empty() {
        let referenced: HashSet<Uuid> = options
            .iter()
            .filter_map(|option| option.batch_ref)
            .collect();
        batches = options
            .iter()
            .filter(|option| referenced.contains(&option.id))
            .cloned()
            .collect();
    }
    Ok((template, ready_members, batches, options))
}

// ---------------------------------------------------------------------------
// Read handlers
// ---------------------------------------------------------------------------

#[utoipa::path(get,path="/projects/{id}/plan",params(("id"=Uuid, Path), PlanQuery),responses((status=200,body=PlanOverview),(status=403),(status=404)))]
async fn overview(
    mut a: Auth,
    AxumPath(id): AxumPath<Uuid>,
    Query(query): Query<PlanQuery>,
) -> Result<Json<PlanOverview>> {
    a = a.require("projects").await?;
    let loaded = load_project(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| not_found("项目不存在"))?;
    let plan = ensure_plan(&mut a.tx, &loaded, a.member).await?;
    let data = load_plan_data(&mut a.tx, &loaded, plan.clone()).await?;
    let edit_map = build_edit_map(&mut a.tx, &loaded, a.member, a.admin, &data.items).await?;
    let today = beijing_today();
    let built = build_plan_views(&loaded, today, &data, &edit_map);
    let flat = query.flat.unwrap_or(false);
    let (items, risks) = filter_overview(&built, &query.filter(), flat);
    let (template, members, batches, record_options) =
        load_plan_options(&mut a.tx, &loaded, &data.members).await?;
    let auto_plan = load_auto_plan(&mut a.tx, id).await?;
    let response = PlanOverview {
        project_id: loaded.row.id,
        project_name: loaded.row.name.clone(),
        archived: loaded.row.archived,
        role: loaded.role.clone(),
        can_manage: loaded.role == "owner" && !loaded.row.archived,
        revision: plan.revision,
        baseline_revision: plan.baseline_revision,
        plan_updated_at: plan.updated_at,
        template_version: plan.template_version,
        current_template_version: loaded.row.template_version,
        template_upgraded: plan.template_version != loaded.row.template_version,
        timezone: TIMEZONE_LABEL.to_owned(),
        today,
        generated_at: Utc::now(),
        flat,
        summary: built.summary.clone(),
        items,
        risks,
        visibility: built.visibility.clone(),
        template,
        auto_plan,
        members,
        batches,
        record_options,
    };
    a.tx.commit().await?;
    Ok(Json(response))
}

#[utoipa::path(get,path="/projects/{id}/plan/items/{item_id}/children",params(("id"=Uuid, Path), ("item_id"=Uuid, Path), PlanChildrenQuery),responses((status=200,body=PlanChildren),(status=403),(status=404)))]
async fn children(
    mut a: Auth,
    AxumPath((id, item_id)): AxumPath<(Uuid, Uuid)>,
    Query(query): Query<PlanChildrenQuery>,
) -> Result<Json<PlanChildren>> {
    a = a.require("projects").await?;
    let loaded = load_project(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| not_found("项目不存在"))?;
    let Some(plan) = get_plan(&mut a.tx, id).await? else {
        return Err(not_found("计划项不存在或不可见"));
    };
    let data = load_plan_data(&mut a.tx, &loaded, plan.clone()).await?;
    let edit_map = build_edit_map(&mut a.tx, &loaded, a.member, a.admin, &data.items).await?;
    let today = beijing_today();
    let built = build_plan_views(&loaded, today, &data, &edit_map);
    if !built.index.contains_key(&item_id) {
        return Err(not_found("计划项不存在或不可见"));
    }
    let (items, risks, visibility) = filter_children(&built, item_id, &query.filter());
    Ok(Json(PlanChildren {
        item_id,
        revision: plan.revision,
        baseline_revision: plan.baseline_revision,
        items,
        risks,
        visibility,
    }))
}

#[utoipa::path(post,path="/projects/{id}/plan/preview",params(("id"=Uuid, Path)),request_body=PreviewInput,responses((status=200,body=PreviewResult),(status=403),(status=404),(status=422)))]
async fn preview(
    mut a: Auth,
    AxumPath(id): AxumPath<Uuid>,
    Json(input): Json<PreviewInput>,
) -> Result<Json<PreviewResult>> {
    a = a.require("projects").await?;
    let loaded = load_project(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| not_found("项目不存在"))?;
    let ctx = load_preview_context(&mut a.tx, &loaded).await?;
    let result = compute_preview(&loaded, &ctx, &input)?;
    Ok(Json(result))
}

// ---------------------------------------------------------------------------
// Revision history and baseline confirmation
// ---------------------------------------------------------------------------

#[utoipa::path(get,path="/projects/{id}/plan/revisions",params(("id"=Uuid, Path)),responses((status=200,body=PlanRevisionList),(status=403),(status=404)))]
async fn revisions(mut a: Auth, AxumPath(id): AxumPath<Uuid>) -> Result<Json<PlanRevisionList>> {
    a = a.require("projects").await?;
    let loaded = load_project(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| not_found("项目不存在"))?;
    let Some(plan) = get_plan(&mut a.tx, id).await? else {
        return Ok(Json(PlanRevisionList {
            project_id: id,
            revision: 0,
            baseline_revision: None,
            revisions: vec![],
        }));
    };
    let rows: Vec<RevisionRow> = sqlx::query_as(
        "SELECT r.version,r.kind,r.snapshot,r.diff,r.reason,r.actor_membership_id,
           COALESCE(m.name,'') actor,r.created_at,r.request_id
         FROM plan_revisions r
         LEFT JOIN memberships m ON m.id=r.actor_membership_id
         WHERE r.project_id=$1 ORDER BY r.version DESC",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut revisions = Vec::new();
    for row in rows {
        let (snapshot, diff, visibility) =
            filter_snapshot_for_member(&mut a.tx, &loaded, row.snapshot, row.diff).await?;
        revisions.push(PlanRevisionView {
            version: row.version,
            kind: row.kind.clone(),
            is_baseline: row.kind == "baseline" || plan.baseline_revision == Some(row.version),
            reason: row.reason,
            actor_membership_id: row.actor_membership_id,
            actor: row.actor,
            created_at: row.created_at,
            request_id: row.request_id,
            snapshot,
            diff,
            visibility,
            current: row.version == plan.revision,
        });
    }
    Ok(Json(PlanRevisionList {
        project_id: id,
        revision: plan.revision,
        baseline_revision: plan.baseline_revision,
        revisions,
    }))
}

#[utoipa::path(post,path="/projects/{id}/plan/baselines",params(("id"=Uuid, Path)),request_body=BaselineInput,responses((status=200,body=BaselineResponse),(status=403),(status=404),(status=409),(status=422)))]
async fn baselines(
    mut a: Auth,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
    Json(input): Json<BaselineInput>,
) -> Result<Json<BaselineResponse>> {
    a = a.require("projects").await?;
    let loaded = load_project(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| not_found("项目不存在"))?;
    if loaded.row.archived {
        return Err(archived_error());
    }
    if loaded.role != "owner" {
        return Err(forbidden());
    }
    let key = header_key(&headers, input.idempotency_key.as_deref())?;
    let hash = request_hash("plan.baseline", &input)?;
    let plan = lock_plan(&mut a.tx, &loaded, a.member).await?;
    let replay: Option<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT actor_membership_id,request_hash,response FROM plan_revisions
         WHERE project_id=$1 AND idempotency_key=$2",
    )
    .bind(id)
    .bind(&key)
    .fetch_optional(&mut *a.tx)
    .await?;
    if let Some((actor, stored_hash, response)) = replay {
        if stored_hash == hash && actor == a.member {
            let response: BaselineResponse = serde_json::from_value(response).map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "幂等响应无法解析",
                )
            })?;
            a.tx.commit().await?;
            return Ok(Json(response));
        }
        return Err(Error::new(
            StatusCode::CONFLICT,
            "idempotency_conflict",
            "幂等键已用于不同的请求",
        ));
    }
    if input.revision != plan.revision {
        return Err(revision_conflict(&plan));
    }
    let data = load_plan_data(&mut a.tx, &loaded, plan.clone()).await?;
    let edit_map = build_edit_map(&mut a.tx, &loaded, a.member, a.admin, &data.items).await?;
    let today = beijing_today();
    let built = build_plan_views(&loaded, today, &data, &edit_map);
    let blockers: Vec<PlanRisk> = built
        .risks
        .iter()
        .filter(|risk| is_blocker_kind(&risk.kind))
        .cloned()
        .collect();
    let warnings: Vec<PlanRisk> = built
        .risks
        .iter()
        .filter(|risk| !is_blocker_kind(&risk.kind))
        .cloned()
        .collect();
    let partial = built.visibility.partial;
    let checks = PlanChecks {
        ready: blockers.is_empty() && !partial,
        partial,
        blockers,
        warnings,
    };
    if !checks.ready && !input.force {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "plan_incomplete",
            "计划检查未通过，请先完善计划或确认忽略后重试",
            json!({"checks": checks, "revision": plan.revision}),
        ));
    }
    let previous: Option<Value> = sqlx::query_scalar(
        "SELECT snapshot FROM plan_revisions WHERE project_id=$1 ORDER BY version DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let next_revision = plan.revision + 1;
    let snapshot = plan_snapshot(&mut a.tx, id, loaded.row.template_version).await?;
    let diff = snapshot_diff(previous.as_ref(), &snapshot);
    let reason = input.reason.trim();
    let reason = if reason.is_empty() {
        "确认计划基线"
    } else {
        reason
    };
    let response = BaselineResponse {
        revision: next_revision,
        baseline_revision: next_revision,
        checks: checks.clone(),
    };
    sqlx::query(
        "UPDATE project_plans SET template_version=$1,revision=$2,baseline_revision=$2,updated_at=now()
         WHERE project_id=$3",
    )
    .bind(loaded.row.template_version)
    .bind(next_revision)
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO plan_revisions(tenant_id,project_id,version,kind,snapshot,diff,reason,
           actor_membership_id,request_id,idempotency_key,request_hash,response)
         VALUES(current_tenant(),$1,$2,'baseline',$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(id)
    .bind(next_revision)
    .bind(&snapshot)
    .bind(&diff)
    .bind(reason)
    .bind(a.member)
    .bind(a.request_id())
    .bind(&key)
    .bind(&hash)
    .bind(serde_json::to_value(&response).unwrap_or(Value::Null))
    .execute(&mut *a.tx)
    .await?;
    a.finish_id("plans.baseline", format!("{id} v{next_revision}"))
        .await?;
    Ok(Json(response))
}

fn revision_conflict(plan: &PlanRow) -> Error {
    Error::detail(
        StatusCode::CONFLICT,
        "revision_conflict",
        "计划已被更新，请刷新后重试",
        json!({"revision": plan.revision, "latest_revision": plan.revision, "baseline_revision": plan.baseline_revision}),
    )
}

async fn build_edit_map(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    items: &[ItemRow],
) -> Result<HashMap<Uuid, bool>> {
    let record_ids: Vec<Uuid> = items
        .iter()
        .filter_map(|item| item.record_id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if record_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(Uuid, String, bool)> = sqlx::query_as(
        "SELECT id,view_key,(deleted_at IS NULL) FROM records
         WHERE project_id=$1 AND id=ANY($2)",
    )
    .bind(loaded.row.id)
    .bind(&record_ids)
    .fetch_all(&mut **tx)
    .await?;
    let mut map = HashMap::new();
    let mut view_keys = HashMap::new();
    for (record_id, view_key, alive) in rows {
        map.insert(record_id, false);
        if alive && view_for(&loaded.def, &view_key).is_some() {
            view_keys.insert(record_id, view_key);
        }
    }
    let access =
        record_flow_access_batch(tx, &loaded.def, loaded, &view_keys, "update", member, admin)
            .await?;
    for (record_id, view_key) in view_keys {
        let editable = super::record_service::edit_granted(
            access
                .get(&record_id)
                .copied()
                .unwrap_or(RecordFlowAccess::Denied),
            view_for(&loaded.def, &view_key),
            &loaded.role,
        );
        map.insert(record_id, editable);
    }
    Ok(map)
}
// ---------------------------------------------------------------------------
// Plan change operations
// ---------------------------------------------------------------------------

#[derive(Default)]
struct OpResult {
    changed: Vec<Uuid>,
    removed: Vec<Uuid>,
    items: Vec<Uuid>,
    link_id: Option<Uuid>,
}

impl OpResult {
    fn merge(&mut self, other: OpResult) {
        self.changed.extend(other.changed);
        self.removed.extend(other.removed);
        self.items.extend(other.items);
        if other.link_id.is_some() {
            self.link_id = other.link_id;
        }
    }
}

fn item_ref(item: &ItemRow) -> PlanItemRef {
    PlanItemRef {
        id: item.id,
        parent_id: item.parent_id,
        item_type: item.item_type.clone(),
        title: item.title.clone(),
        node_key: item.node_key.clone(),
        record_id: item.record_id,
        record_revision: item.record_revision,
        flow_key: item.flow_key.clone(),
        range_key: item.range_key.clone(),
        planned_start: item.planned_start,
        planned_end: item.planned_end,
        owner_membership_id: item.owner_membership_id,
    }
}

async fn load_one_record(
    tx: &mut Tx,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Option<RecordMeta>> {
    Ok(sqlx::query_as::<_, RecordMeta>(
        "SELECT id,view_key,title,revision,status,data,deleted_at,updated_at
         FROM records WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL",
    )
    .bind(project_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn load_revision_fields(
    tx: &mut Tx,
    project_id: Uuid,
    record_id: Uuid,
    revision: i32,
) -> Result<Option<(String, Value)>> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT title,data FROM record_revisions WHERE project_id=$1 AND record_id=$2 AND revision=$3",
    )
    .bind(project_id)
    .bind(record_id)
    .bind(revision)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(row)
}

async fn soft_remove_tree(
    tx: &mut Tx,
    project_id: Uuid,
    root_id: Uuid,
    member: Uuid,
    reason: &str,
    voucher: &str,
) -> Result<Vec<Uuid>> {
    let removed: Vec<Uuid> = sqlx::query_scalar(
        "WITH RECURSIVE tree AS (
           SELECT id FROM plan_items WHERE project_id=$1 AND id=$2
           UNION ALL
           SELECT child.id FROM plan_items child JOIN tree ON child.parent_id=tree.id
             AND child.project_id=$1
         )
         UPDATE plan_items SET removed_at=now(),removed_by=$3,removal_reason=$4,removed_voucher=$5,
           updated_at=now()
         WHERE project_id=$1 AND id IN (SELECT id FROM tree) AND removed_at IS NULL
         RETURNING id",
    )
    .bind(project_id)
    .bind(root_id)
    .bind(member)
    .bind(reason)
    .bind(voucher)
    .fetch_all(&mut **tx)
    .await?;
    Ok(removed)
}

async fn deactivate_links_for_tree(
    tx: &mut Tx,
    project_id: Uuid,
    root_id: Uuid,
) -> Result<Vec<Uuid>> {
    let link_ids: Vec<Uuid> = sqlx::query_scalar(
        "WITH RECURSIVE tree AS (
           SELECT id FROM plan_items WHERE project_id=$1 AND id=$2
           UNION ALL
           SELECT child.id FROM plan_items child JOIN tree ON child.parent_id=tree.id
             AND child.project_id=$1
         )
         UPDATE plan_run_links SET active=false
         WHERE project_id=$1 AND item_id IN (SELECT id FROM tree) AND active
         RETURNING id",
    )
    .bind(project_id)
    .bind(root_id)
    .fetch_all(&mut **tx)
    .await?;
    Ok(link_ids)
}

async fn has_active_link(tx: &mut Tx, project_id: Uuid, item_id: Uuid) -> Result<bool> {
    Ok(sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM plan_run_links WHERE project_id=$1 AND item_id=$2 AND active)",
    )
    .bind(project_id)
    .bind(item_id)
    .fetch_one(&mut **tx)
    .await?)
}

async fn default_owner_for_node_row(
    tx: &mut Tx,
    loaded: &Loaded,
    flow_key: &str,
    node_key: &str,
) -> Result<Option<Uuid>> {
    let Some(flow) = flow_of(&loaded.def, flow_key) else {
        return Ok(None);
    };
    let Some(node) = flow.nodes.iter().find(|node| node.key == node_key) else {
        return Ok(None);
    };
    let members = load_members(tx, loaded.row.id, &[]).await?;
    let ctx = PreviewContext {
        items: vec![],
        records: HashMap::new(),
        members,
        active_link_items: HashSet::new(),
        calendar: WorkCalendar::default(),
    };
    Ok(default_node_owner(node, &ctx).0)
}

async fn upsert_item_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    input: &PlanItemInput,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    let existing = match input.id {
        Some(id) => fetch_item(tx, project_id, id)
            .await?
            .filter(|item| item.removed_at.is_none()),
        None => None,
    };
    if let Some(requested_id) = input.id
        && existing.is_none()
    {
        let elsewhere: bool =
            sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM plan_items WHERE id=$1)")
                .bind(requested_id)
                .fetch_one(&mut **tx)
                .await?;
        if elsewhere {
            return Err(not_found("计划项不存在或已移除"));
        }
    }
    if input.id.is_some() && existing.is_none() && input.item_type.is_none() {
        return Err(Error::invalid("计划项不存在或已移除"));
    }
    let id = existing
        .as_ref()
        .map(|item| item.id)
        .or(input.id)
        .unwrap_or_else(Uuid::new_v4);
    let item_type = input
        .item_type
        .clone()
        .or_else(|| existing.as_ref().map(|item| item.item_type.clone()))
        .ok_or_else(|| Error::invalid("缺少计划项类型"))?;
    if !matches!(
        item_type.as_str(),
        "stage" | "milestone" | "record" | "node"
    ) {
        return Err(Error::invalid("计划项类型无效"));
    }
    if let Some(item) = &existing {
        if item.item_type != item_type {
            return Err(Error::invalid("不能修改计划项类型"));
        }
        if !can_edit_item(tx, loaded, member, admin, item).await? {
            return Err(forbidden());
        }
    }

    // Parent and hierarchy constraints.
    let parent_id = match input.parent_id {
        Some(value) => value,
        None => existing.as_ref().and_then(|item| item.parent_id),
    };
    let parent = match parent_id {
        Some(pid) => Some(
            fetch_item(tx, project_id, pid)
                .await?
                .filter(|item| item.removed_at.is_none())
                .ok_or_else(|| Error::invalid("父计划项不存在或已移除"))?,
        ),
        None => None,
    };
    if let Some(item) = &existing
        && parent_id != item.parent_id
    {
        match item.item_type.as_str() {
            "stage" => return Err(Error::invalid("阶段不能调整父项")),
            "node" => return Err(Error::invalid("节点计划项不能直接调整父项")),
            "record" => {
                let active_scopes: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM plan_scope_items
                     WHERE project_id=$1 AND record_item_id=$2 AND removed_at IS NULL",
                )
                .bind(project_id)
                .bind(item.id)
                .fetch_one(&mut **tx)
                .await?;
                if active_scopes > 0 {
                    return Err(Error::invalid(
                        "已纳入交付清单的记录不能直接移动，请使用结转或先移出",
                    ));
                }
            }
            _ => {}
        }
    }
    if let Some(parent) = &parent {
        let allowed = match item_type.as_str() {
            "stage" => false,
            "milestone" => parent.item_type == "stage",
            "record" => parent.item_type == "stage",
            "node" => matches!(parent.item_type.as_str(), "stage" | "record"),
            _ => false,
        };
        if !allowed {
            return Err(Error::invalid("父计划项类型不匹配"));
        }
    }
    let mut cursor = parent_id;
    let mut guard = 0;
    while let Some(pid) = cursor {
        if pid == id {
            return Err(Error::invalid("父项不能形成循环"));
        }
        cursor = fetch_item(tx, project_id, pid)
            .await?
            .and_then(|item| item.parent_id);
        guard += 1;
        if guard > 32 {
            return Err(Error::invalid("计划项层级过深"));
        }
    }

    // Main record and revision.
    let mut record_id = match input.record_id {
        Some(value) => value,
        None => existing.as_ref().and_then(|item| item.record_id),
    };
    if let Some(parent) = &parent
        && item_type == "node"
        && parent.item_type == "record"
    {
        if record_id.is_some_and(|rid| Some(rid) != parent.record_id) {
            return Err(Error::invalid("节点必须沿用记录计划的主记录"));
        }
        record_id = parent.record_id;
    }
    if let Some(item) = &existing
        && item.record_id.is_some()
        && item.record_id != record_id
    {
        return Err(Error::invalid("不能更换计划项关联的主记录"));
    }
    if item_type == "record" && record_id.is_none() {
        return Err(Error::invalid("记录计划必须关联主记录"));
    }
    let current_record = match record_id {
        Some(rid) => Some(
            load_one_record(tx, project_id, rid)
                .await?
                .ok_or_else(|| Error::invalid("关联记录不存在或已删除"))?,
        ),
        None => None,
    };
    let mut record_revision: Option<i32> = match &input.record_revision {
        Some(value) => *value,
        None => existing
            .as_ref()
            .and_then(|item| item.record_revision)
            .or_else(|| {
                parent
                    .as_ref()
                    .filter(|p| p.item_type == "record")
                    .and_then(|p| p.record_revision)
            })
            .or_else(|| current_record.as_ref().map(|record| record.revision)),
    };
    let mut revision_fields: Option<(String, Value)> = None;
    if let (Some(record), Some(revision)) = (&current_record, record_revision) {
        if revision <= 0 {
            return Err(Error::invalid("记录版本无效"));
        }
        if revision == record.revision {
            revision_fields = Some((record.title.clone(), record.data.clone()));
        } else {
            let Some(fields) = load_revision_fields(tx, project_id, record.id, revision).await?
            else {
                return Err(Error::invalid("记录版本不存在"));
            };
            revision_fields = Some(fields);
        }
    } else if record_id.is_some() {
        // Node under a record plan inherits its parent's revision.
        if let Some(parent) = &parent
            && parent.item_type == "record"
        {
            record_revision = parent.record_revision;
        }
        if record_revision.is_none()
            && let Some(record) = &current_record
        {
            record_revision = Some(record.revision);
        }
        if let (Some(record), Some(revision)) = (&current_record, record_revision)
            && revision == record.revision
        {
            revision_fields = Some((record.title.clone(), record.data.clone()));
        }
    }
    if record_id.is_some() && record_revision.is_none() {
        record_revision = current_record.as_ref().map(|record| record.revision);
    }

    // Permission for new record-backed items.
    if existing.is_none() {
        let permission_record = if matches!(item_type.as_str(), "stage" | "milestone") {
            None
        } else {
            record_id
        };
        let allowed = if let Some(rid) = permission_record {
            record_editable(tx, loaded, member, admin, rid).await?
        } else {
            loaded.role == "owner"
        };
        if !allowed {
            return Err(forbidden());
        }
    }

    // Flow and range mapping.
    let mut flow_key = match &input.flow_key {
        Some(value) => value.clone(),
        None => existing.as_ref().and_then(|item| item.flow_key.clone()),
    };
    let mut range_key = match &input.range_key {
        Some(value) => value.clone(),
        None => existing.as_ref().and_then(|item| item.range_key.clone()),
    };
    if let Some(parent) = &parent
        && parent.item_type == "record"
    {
        if flow_key.is_none() {
            flow_key = parent.flow_key.clone();
        }
        if range_key.is_none() {
            range_key = parent.range_key.clone();
        }
    }
    if item_type == "record"
        && flow_key.is_none()
        && range_key.is_none()
        && existing.is_none()
        && let Some(record) = &current_record
        && let Some((flow, range)) = default_scope_for_view(loaded, &record.view_key)
    {
        flow_key = Some(flow);
        range_key = Some(range);
    }
    if flow_key.is_none() && range_key.is_some() {
        return Err(Error::invalid("选择运行范围前需要先选择流程"));
    }
    let flow_changed = existing
        .as_ref()
        .map(|item| item.flow_key != flow_key || item.range_key != range_key)
        .unwrap_or(true);
    let node_key = if item_type == "node" {
        match &input.node_key {
            Some(value) => value.clone(),
            None => existing.as_ref().and_then(|item| item.node_key.clone()),
        }
    } else {
        None
    };
    let node_changed = existing
        .as_ref()
        .map(|item| item.node_key != node_key)
        .unwrap_or(true);
    if item_type == "node" && node_key.is_none() {
        return Err(Error::invalid("流程节点计划必须指定节点"));
    }
    if let Some(fk) = flow_key.as_deref() {
        match flow_of(&loaded.def, fk) {
            Some(flow) => {
                if let Some(rk) = range_key.as_deref()
                    && effective_range(flow, rk).is_err()
                    && (existing.is_none() || flow_changed)
                {
                    return Err(Error::invalid("运行范围不存在"));
                }
                if item_type == "node" && (existing.is_none() || flow_changed || node_changed) {
                    let Some(key) = node_key.as_deref() else {
                        return Err(Error::invalid("流程节点计划必须指定节点"));
                    };
                    let Some(node) = flow.nodes.iter().find(|node| node.key == key) else {
                        return Err(Error::invalid("流程节点不存在"));
                    };
                    let _ = node;
                    if let Some(rk) = range_key.as_deref()
                        && let Ok(range) = effective_range(flow, rk)
                        && !range.allows_node(key)
                    {
                        return Err(Error::invalid("所选节点不在运行范围内"));
                    }
                }
            }
            None => {
                if existing.is_none() || flow_changed || node_changed {
                    return Err(Error::invalid("流程不存在"));
                }
            }
        }
    } else if item_type == "node" {
        return Err(Error::invalid("流程节点计划必须选择流程"));
    } else if existing.is_none() && item_type == "record" && flow_key.is_some() {
        return Err(Error::invalid("流程不存在"));
    }

    // Batch reference.
    let mut batch_ref = match &input.batch_ref {
        Some(value) => *value,
        None => existing.as_ref().and_then(|item| item.batch_ref),
    };
    if batch_ref.is_none() {
        if let Some(parent) = &parent
            && parent.item_type == "stage"
        {
            batch_ref = parent.batch_ref;
        }
        if batch_ref.is_none()
            && let Some(record) = &current_record
        {
            batch_ref = data_uuid(&record.data, &["batch_ref"]);
        }
    }
    if let Some(batch) = batch_ref {
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM records WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL)",
        )
        .bind(project_id)
        .bind(batch)
        .fetch_one(&mut **tx)
        .await?;
        if !exists {
            return Err(Error::invalid("交付批次记录不存在"));
        }
    }

    // Dates and defaults.
    let mut planned_start = match &input.planned_start {
        Some(value) => *value,
        None => existing.as_ref().and_then(|item| item.planned_start),
    };
    let mut planned_end = match &input.planned_end {
        Some(value) => *value,
        None => existing.as_ref().and_then(|item| item.planned_end),
    };
    if existing.is_none()
        && item_type == "record"
        && let Some((_, data)) = &revision_fields
    {
        if planned_start.is_none() {
            planned_start = data_date(data, &["planned_start", "start_date"]);
        }
        if planned_end.is_none() && input.planned_end.is_none() {
            planned_end = data_date(data, &["due", "due_date", "planned_date"]);
        }
    }
    if let (Some(start), Some(end)) = (planned_start, planned_end)
        && end < start
    {
        return Err(Error::invalid("计划结束日期不能早于开始日期"));
    }
    let expected_end = match &input.expected_end {
        Some(value) => *value,
        None => existing.as_ref().and_then(|item| item.expected_end),
    };
    if let (Some(expected), Some(start)) = (expected_end, planned_start)
        && expected < start
    {
        return Err(Error::invalid("预计结束日期不能早于计划开始日期"));
    }

    // Duration.
    let mut plan_days = match &input.plan_days {
        Some(value) => *value,
        None => existing.as_ref().and_then(|item| item.plan_days),
    };
    if existing.is_none()
        && plan_days.is_none()
        && item_type == "node"
        && let Some(fk) = flow_key.as_deref()
        && let Some(flow) = flow_of(&loaded.def, fk)
        && let Some(node) = flow
            .nodes
            .iter()
            .find(|node| node.key == node_key.clone().unwrap_or_default())
    {
        plan_days = node.plan_days;
    }
    if let Some(days) = plan_days
        && !(1..=365).contains(&days)
    {
        return Err(Error::invalid("计划工期必须是 1 到 365 个工作日"));
    }

    // Owner.
    let members = load_members(tx, project_id, &[]).await?;
    let mut owner = match &input.owner_membership_id {
        Some(value) => *value,
        None => existing.as_ref().and_then(|item| item.owner_membership_id),
    };
    if existing.is_none() && owner.is_none() {
        match item_type.as_str() {
            "record" => {
                if let Some((_, data)) = &revision_fields {
                    owner = default_record_owner(data, &members);
                }
            }
            "node" => {
                if let (Some(fk), Some(key)) = (flow_key.as_deref(), node_key.as_deref()) {
                    owner = default_owner_for_node_row(tx, loaded, fk, key).await?;
                }
            }
            _ => {}
        }
    }
    if owner.is_some() && !valid_owner(&members, owner) {
        return Err(Error::invalid("负责人须为有效项目成员"));
    }

    // Predecessors.
    let mut predecessors = input
        .predecessor_ids
        .clone()
        .or_else(|| existing.as_ref().map(|item| item.predecessor_ids.clone()))
        .unwrap_or_default();
    predecessors.sort();
    predecessors.dedup();
    if predecessors.contains(&id) {
        return Err(Error::invalid("前置项不能是计划项自身"));
    }
    let all_items = load_active_items(tx, project_id).await?;
    let all_map: HashMap<Uuid, &ItemRow> = all_items.iter().map(|item| (item.id, item)).collect();
    for pred in &predecessors {
        if !all_map.contains_key(pred) {
            return Err(Error::invalid("前置项不存在或已移除"));
        }
    }
    let mut dependency_map: HashMap<Uuid, Vec<Uuid>> = all_items
        .iter()
        .map(|item| (item.id, item.predecessor_ids.clone()))
        .collect();
    dependency_map.insert(id, predecessors.clone());
    if dependencies_have_cycle(id, &dependency_map) {
        return Err(Error::invalid("前置项存在循环依赖"));
    }

    // Title and textual fields.
    let derived_title = match item_type.as_str() {
        "record" => revision_fields.as_ref().map(|(title, _)| title.clone()),
        "node" => flow_key
            .as_deref()
            .and_then(|fk| flow_of(&loaded.def, fk))
            .and_then(|flow| {
                flow.nodes
                    .iter()
                    .find(|node| node.key == node_key.clone().unwrap_or_default())
                    .map(|node| node.name.clone())
            }),
        _ => None,
    };
    let title = match &input.title {
        Some(value) => validate_title(value, "计划项标题应为 1 到 120 个字符")?,
        None => {
            let value = existing
                .as_ref()
                .map(|item| item.title.clone())
                .or(derived_title)
                .unwrap_or_default();
            validate_title(&value, "计划项标题应为 1 到 120 个字符")?
        }
    };
    let description = input
        .description
        .clone()
        .or_else(|| existing.as_ref().map(|item| item.description.clone()))
        .unwrap_or_default();
    let confirmed_version = match &input.confirmed_version {
        Some(value) => value.clone(),
        None => existing
            .as_ref()
            .and_then(|item| item.confirmed_version.clone())
            .or_else(|| {
                revision_fields
                    .as_ref()
                    .map(|(_, data)| confirmed_version(data, record_revision.unwrap_or(1)))
            })
            .or_else(|| {
                parent
                    .as_ref()
                    .filter(|p| p.item_type == "record")
                    .and_then(|p| p.confirmed_version.clone())
            }),
    };
    let voucher_ref = input
        .voucher_ref
        .clone()
        .or_else(|| existing.as_ref().map(|item| item.voucher_ref.clone()))
        .unwrap_or_default()
        .trim()
        .chars()
        .take(500)
        .collect::<String>();
    let completion_basis = input
        .completion_basis
        .clone()
        .or_else(|| existing.as_ref().map(|item| item.completion_basis.clone()))
        .unwrap_or_default()
        .trim()
        .chars()
        .take(1000)
        .collect::<String>();
    let locked = input
        .locked
        .or_else(|| existing.as_ref().map(|item| item.locked))
        .unwrap_or(false);
    let tentative = input
        .tentative
        .or_else(|| existing.as_ref().map(|item| item.tentative))
        .unwrap_or(false);
    let sort_order = input
        .sort_order
        .or_else(|| existing.as_ref().map(|item| item.sort_order))
        .unwrap_or_else(|| {
            all_items
                .iter()
                .filter(|item| item.parent_id == parent_id)
                .map(|item| item.sort_order)
                .max()
                .unwrap_or(-1)
                + 1
        });

    if existing.is_some() {
        sqlx::query(
            "UPDATE plan_items SET parent_id=$1,title=$2,description=$3,batch_ref=$4,record_id=$5,
               record_revision=$6,confirmed_version=$7,flow_key=$8,range_key=$9,node_key=$10,
               planned_start=$11,planned_end=$12,expected_end=$13,plan_days=$14,
               owner_membership_id=$15,predecessor_ids=$16,locked=$17,tentative=$18,
               voucher_ref=$19,completion_basis=$20,sort_order=$21,updated_at=now()
             WHERE project_id=$22 AND id=$23",
        )
        .bind(parent_id)
        .bind(&title)
        .bind(&description)
        .bind(batch_ref)
        .bind(record_id)
        .bind(record_revision)
        .bind(&confirmed_version)
        .bind(&flow_key)
        .bind(&range_key)
        .bind(&node_key)
        .bind(planned_start)
        .bind(planned_end)
        .bind(expected_end)
        .bind(plan_days)
        .bind(owner)
        .bind(&predecessors)
        .bind(locked)
        .bind(tentative)
        .bind(&voucher_ref)
        .bind(&completion_basis)
        .bind(sort_order)
        .bind(project_id)
        .bind(id)
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO plan_items(id,tenant_id,project_id,parent_id,item_type,title,description,
               batch_ref,record_id,record_revision,confirmed_version,flow_key,range_key,node_key,
               planned_start,planned_end,expected_end,plan_days,owner_membership_id,predecessor_ids,
               locked,tentative,voucher_ref,completion_basis,sort_order,created_by)
             VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,
               $18,$19,$20,$21,$22,$23,$24,$25)",
        )
        .bind(id)
        .bind(project_id)
        .bind(parent_id)
        .bind(&item_type)
        .bind(&title)
        .bind(&description)
        .bind(batch_ref)
        .bind(record_id)
        .bind(record_revision)
        .bind(&confirmed_version)
        .bind(&flow_key)
        .bind(&range_key)
        .bind(&node_key)
        .bind(planned_start)
        .bind(planned_end)
        .bind(expected_end)
        .bind(plan_days)
        .bind(owner)
        .bind(&predecessors)
        .bind(locked)
        .bind(tentative)
        .bind(&voucher_ref)
        .bind(&completion_basis)
        .bind(sort_order)
        .bind(member)
        .execute(&mut **tx)
        .await?;
    }

    let mut result = OpResult {
        changed: vec![id],
        removed: vec![],
        items: vec![id],
        link_id: None,
    };
    if let Some(existing) = &existing
        && existing.record_revision != record_revision
        && existing.item_type == "record"
    {
        let link_ids = deactivate_links_for_tree(tx, project_id, id).await?;
        sqlx::query(
            "UPDATE plan_scope_items SET record_revision=$1,confirmed_version=COALESCE($2,'')
             WHERE project_id=$3 AND record_item_id=$4 AND removed_at IS NULL",
        )
        .bind(record_revision.unwrap_or(1))
        .bind(&confirmed_version)
        .bind(project_id)
        .bind(id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "UPDATE plan_items SET record_revision=$1,confirmed_version=COALESCE($2,''),updated_at=now()
             WHERE project_id=$3 AND parent_id=$4 AND item_type='node' AND removed_at IS NULL",
        )
        .bind(record_revision.unwrap_or(1))
        .bind(&confirmed_version)
        .bind(project_id)
        .bind(id)
        .execute(&mut **tx)
        .await?;
        result.changed.extend(link_ids);
    }
    Ok(result)
}

async fn remove_item_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    item_id: Uuid,
    reason: &str,
    voucher: &str,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    let item = fetch_item(tx, project_id, item_id)
        .await?
        .filter(|item| item.removed_at.is_none())
        .ok_or_else(|| not_found("计划项不存在或已移除"))?;
    let allowed = if matches!(item.item_type.as_str(), "stage" | "milestone") {
        loaded.role == "owner"
    } else if item.record_id.is_some() {
        can_edit_item(tx, loaded, member, admin, &item).await?
    } else {
        loaded.role == "owner"
    };
    if !allowed {
        return Err(forbidden());
    }
    let reason = if reason.trim().is_empty() {
        "移出计划项"
    } else {
        reason.trim()
    };
    // Remove scopes that point at this item (or its record item) first.
    let scope_ids: Vec<Uuid> = if item.item_type == "stage" {
        sqlx::query_scalar(
            "UPDATE plan_scope_items SET removed_at=now(),removed_by=$2,removal_reason=$3,
               removal_voucher=$4
             WHERE project_id=$1 AND stage_item_id=$5 AND removed_at IS NULL RETURNING id",
        )
        .bind(project_id)
        .bind(member)
        .bind(reason)
        .bind(voucher)
        .bind(item.id)
        .fetch_all(&mut **tx)
        .await?
    } else if item.item_type == "record" {
        sqlx::query_scalar(
            "UPDATE plan_scope_items SET removed_at=now(),removed_by=$2,removal_reason=$3,
               removal_voucher=$4
             WHERE project_id=$1 AND record_item_id=$5 AND removed_at IS NULL RETURNING id",
        )
        .bind(project_id)
        .bind(member)
        .bind(reason)
        .bind(voucher)
        .bind(item.id)
        .fetch_all(&mut **tx)
        .await?
    } else {
        vec![]
    };
    let removed = soft_remove_tree(tx, project_id, item.id, member, reason, voucher).await?;
    let mut changed = vec![item.id];
    changed.extend(scope_ids);
    Ok(OpResult {
        changed,
        removed,
        items: vec![],
        link_id: None,
    })
}
// --- Delivery scope operations ---------------------------------------------

async fn fetch_scope(tx: &mut Tx, project_id: Uuid, id: Uuid) -> Result<Option<ScopeRow>> {
    Ok(sqlx::query_as::<_, ScopeRow>(&format!(
        "SELECT {SCOPE_COLUMNS},
           COALESCE(mi.name,'') included_by_name,
           mr.name removed_by_name,
           rev.title revision_title
         FROM plan_scope_items s
         LEFT JOIN record_revisions rev ON rev.tenant_id=s.tenant_id AND rev.project_id=s.project_id
           AND rev.record_id=s.record_id AND rev.revision=s.record_revision
         LEFT JOIN memberships mi ON mi.id=s.included_by
         LEFT JOIN memberships mr ON mr.id=s.removed_by
         WHERE s.project_id=$1 AND s.id=$2"
    ))
    .bind(project_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn require_stage(tx: &mut Tx, project_id: Uuid, stage_id: Uuid) -> Result<ItemRow> {
    fetch_item(tx, project_id, stage_id)
        .await?
        .filter(|item| item.removed_at.is_none() && item.item_type == "stage")
        .ok_or_else(|| Error::invalid("交付阶段不存在或已移除"))
}

fn normalize_scope_flow_range(
    loaded: &Loaded,
    record_view_key: &str,
    provided_flow: Option<String>,
    provided_range: Option<String>,
    item: Option<&ItemRow>,
) -> Result<(Option<String>, Option<String>)> {
    let mut flow_key = provided_flow.or_else(|| item.and_then(|i| i.flow_key.clone()));
    let mut range_key = provided_range.or_else(|| item.and_then(|i| i.range_key.clone()));
    if flow_key.is_none()
        && range_key.is_none()
        && let Some((flow, range)) = default_scope_for_view(loaded, record_view_key)
    {
        flow_key = Some(flow);
        range_key = Some(range);
    }
    if flow_key.is_none() && range_key.is_some() {
        if loaded.def.flows.len() == 1 {
            flow_key = Some(loaded.def.flows[0].key.clone());
        } else {
            return Err(Error::invalid("选择完成范围前需要先选择流程"));
        }
    }
    if flow_key.is_some() && range_key.is_none() {
        range_key = Some(FULL_RANGE.to_owned());
    }
    if let Some(flow_key) = flow_key.as_deref() {
        let flow = flow_of(&loaded.def, flow_key).ok_or_else(|| Error::invalid("流程不存在"))?;
        if let Some(range_key) = range_key.as_deref() {
            effective_range(flow, range_key)?;
        }
    }
    Ok((flow_key, range_key))
}

#[allow(clippy::too_many_arguments)]
async fn update_record_item_scope_fields(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    item: &ItemRow,
    _record_id: Uuid,
    revision: i32,
    confirmed: &str,
    flow_key: Option<&str>,
    range_key: Option<&str>,
    scope: &ScopeInput,
    stage: &ItemRow,
    data: &Value,
) -> Result<(bool, Vec<Uuid>)> {
    let project_id = loaded.row.id;
    let mut changed = false;
    let mut link_ids = Vec::new();
    let active = has_active_link(tx, project_id, item.id).await?;
    let range_changes = (flow_key.is_some() && flow_key != item.flow_key.as_deref())
        || (range_key.is_some() && range_key != item.range_key.as_deref());
    if range_changes && active {
        return Err(Error::detail(
            StatusCode::CONFLICT,
            "run_conflict",
            "记录计划已有有效运行，不能更换完成范围；请先解除绑定或重新发起",
            json!({"item_id": item.id}),
        ));
    }
    let members = load_members(tx, project_id, &[]).await?;
    let owner = match scope.owner_membership_id {
        Some(value) => {
            if !valid_owner(&members, Some(value)) {
                return Err(Error::invalid("负责人须为有效项目成员"));
            }
            Some(value)
        }
        None => item.owner_membership_id,
    };
    let mut start = scope.planned_start.or(item.planned_start);
    let mut end = scope.planned_end.or(item.planned_end);
    if item.plan_days.is_none() {
        let (_, default_start, default_end) = record_defaults(data, &members);
        if start.is_none() && scope.planned_start.is_none() {
            start = default_start;
        }
        if end.is_none() && scope.planned_end.is_none() {
            end = default_end;
        }
    }
    if let (Some(s), Some(e)) = (start, end)
        && e < s
    {
        return Err(Error::invalid("计划结束日期不能早于开始日期"));
    }
    let deletion = scope.record_revision.is_some_and(|rev| rev != revision);
    let _ = deletion;
    let new_flow = flow_key
        .map(str::to_owned)
        .or_else(|| item.flow_key.clone());
    let new_range = range_key
        .map(str::to_owned)
        .or_else(|| item.range_key.clone());
    let new_batch = item.batch_ref.or(stage.batch_ref);
    if item.record_revision != Some(revision)
        || item.confirmed_version.as_deref() != Some(confirmed)
        || item.flow_key != new_flow
        || item.range_key != new_range
        || item.owner_membership_id != owner
        || item.planned_start != start
        || item.planned_end != end
        || item.batch_ref != new_batch
    {
        if item.record_revision != Some(revision) {
            link_ids = deactivate_links_for_tree(tx, project_id, item.id).await?;
            sqlx::query(
                "UPDATE plan_items SET record_revision=$1,confirmed_version=$2,updated_at=now()
                 WHERE project_id=$3 AND parent_id=$4 AND item_type='node' AND removed_at IS NULL",
            )
            .bind(revision)
            .bind(confirmed)
            .bind(project_id)
            .bind(item.id)
            .execute(&mut **tx)
            .await?;
        }
        sqlx::query(
            "UPDATE plan_items SET record_revision=$1,confirmed_version=$2,flow_key=$3,range_key=$4,
               owner_membership_id=$5,planned_start=$6,planned_end=$7,batch_ref=$8,updated_at=now()
             WHERE project_id=$9 AND id=$10",
        )
        .bind(revision)
        .bind(confirmed)
        .bind(&new_flow)
        .bind(&new_range)
        .bind(owner)
        .bind(start)
        .bind(end)
        .bind(new_batch)
        .bind(project_id)
        .bind(item.id)
        .execute(&mut **tx)
        .await?;
        changed = true;
    }
    let _ = member;
    Ok((changed, link_ids))
}

async fn include_scope_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    scope: &ScopeInput,
    stage_override: Option<Uuid>,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    if loaded.role != "owner" {
        return Err(forbidden());
    }
    let stage_id = scope
        .stage_item_id
        .or(stage_override)
        .ok_or_else(|| Error::invalid("请选择交付阶段"))?;
    let mut stage = require_stage(tx, project_id, stage_id).await?;
    let record_id = scope
        .record_id
        .ok_or_else(|| Error::invalid("请选择要纳入的交付记录"))?;
    let current = load_one_record(tx, project_id, record_id)
        .await?
        .ok_or_else(|| Error::invalid("交付记录不存在或已删除"))?;
    let target_revision = scope.record_revision.unwrap_or(current.revision);
    let (record_title, data) = if target_revision == current.revision {
        (current.title.clone(), current.data.clone())
    } else {
        load_revision_fields(tx, project_id, record_id, target_revision)
            .await?
            .ok_or_else(|| Error::invalid("交付记录版本不存在"))?
    };
    if stage.batch_ref.is_none()
        && let Some(batch) = data_uuid(&data, &["batch_ref"])
    {
        sqlx::query(
            "UPDATE plan_items SET batch_ref=$1,updated_at=now() WHERE project_id=$2 AND id=$3",
        )
        .bind(batch)
        .bind(project_id)
        .bind(stage.id)
        .execute(&mut **tx)
        .await?;
        stage.batch_ref = Some(batch);
    }
    let confirmed = scope
        .confirmed_version
        .clone()
        .unwrap_or_else(|| confirmed_version(&data, target_revision));
    let required = scope.required.unwrap_or(true);
    let existing_scope: Option<ScopeRow> = sqlx::query_as::<_, ScopeRow>(&format!(
        "SELECT {SCOPE_COLUMNS},
           COALESCE(mi.name,'') included_by_name,
           mr.name removed_by_name,
           rev.title revision_title
         FROM plan_scope_items s
         LEFT JOIN record_revisions rev ON rev.tenant_id=s.tenant_id AND rev.project_id=s.project_id
           AND rev.record_id=s.record_id AND rev.revision=s.record_revision
         LEFT JOIN memberships mi ON mi.id=s.included_by
         LEFT JOIN memberships mr ON mr.id=s.removed_by
         WHERE s.project_id=$1 AND s.stage_item_id=$2 AND s.record_id=$3 AND s.removed_at IS NULL
         LIMIT 1"
    ))
    .bind(project_id)
    .bind(stage_id)
    .bind(record_id)
    .fetch_optional(&mut **tx)
    .await?;

    let mut record_item: Option<ItemRow> = None;
    if let Some(id) = scope.record_item_id {
        let item = fetch_item(tx, project_id, id)
            .await?
            .filter(|item| item.removed_at.is_none())
            .ok_or_else(|| Error::invalid("关联记录计划不存在或已移除"))?;
        if item.item_type != "record" || item.record_id != Some(record_id) {
            return Err(Error::invalid("关联记录计划与交付记录不一致"));
        }
        record_item = Some(item);
    } else if let Some(existing) = &existing_scope
        && let Some(id) = existing.record_item_id
    {
        record_item = fetch_item(tx, project_id, id)
            .await?
            .filter(|item| item.removed_at.is_none());
    }
    if record_item.is_none() {
        record_item = sqlx::query_as::<_, ItemRow>(&format!(
            "SELECT {ITEM_COLUMNS} FROM plan_items i
             WHERE i.project_id=$1 AND i.parent_id=$2 AND i.item_type='record'
               AND i.record_id=$3 AND i.removed_at IS NULL
             ORDER BY i.created_at,i.id LIMIT 1"
        ))
        .bind(project_id)
        .bind(stage_id)
        .bind(record_id)
        .fetch_optional(&mut **tx)
        .await?;
    }

    let (flow_key, range_key) = normalize_scope_flow_range(
        loaded,
        &current.view_key,
        scope.flow_key.clone(),
        scope.range_key.clone(),
        record_item.as_ref(),
    )?;

    let members = load_members(tx, project_id, &[]).await?;
    if let Some(owner) = scope.owner_membership_id
        && !valid_owner(&members, Some(owner))
    {
        return Err(Error::invalid("负责人须为有效项目成员"));
    }
    let (default_owner, default_start, default_end) = record_defaults(&data, &members);
    let owner = scope.owner_membership_id.or(default_owner);
    let planned_start = scope.planned_start.or(default_start);
    let planned_end = scope.planned_end.or(default_end);
    if let (Some(start), Some(end)) = (planned_start, planned_end)
        && end < start
    {
        return Err(Error::invalid("计划结束日期不能早于开始日期"));
    }

    let mut changed = Vec::new();
    let mut removed = Vec::new();
    let mut items = Vec::new();
    let mut link_ids = Vec::new();
    let mut replaced_scope: Option<Uuid> = None;

    let record_item_id = if let Some(item) = record_item.clone() {
        let (item_changed, links) = update_record_item_scope_fields(
            tx,
            loaded,
            member,
            &item,
            record_id,
            target_revision,
            &confirmed,
            flow_key.as_deref(),
            range_key.as_deref(),
            scope,
            &stage,
            &data,
        )
        .await?;
        link_ids.extend(links);
        if item_changed {
            changed.push(item.id);
        }
        items.push(item.id);
        item.id
    } else {
        let item_id = Uuid::new_v4();
        let siblings: i32 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(sort_order),-1)+1 FROM plan_items
             WHERE project_id=$1 AND parent_id=$2 AND removed_at IS NULL",
        )
        .bind(project_id)
        .bind(stage_id)
        .fetch_one(&mut **tx)
        .await?;
        let title = scope
            .title
            .clone()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or(record_title);
        let title = title.trim().chars().take(120).collect::<String>();
        let batch_ref = stage.batch_ref.or_else(|| data_uuid(&data, &["batch_ref"]));
        sqlx::query(
            "INSERT INTO plan_items(id,tenant_id,project_id,parent_id,item_type,title,batch_ref,
               record_id,record_revision,confirmed_version,flow_key,range_key,planned_start,
               planned_end,owner_membership_id,sort_order,created_by)
             VALUES($1,current_tenant(),$2,$3,'record',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)",
        )
        .bind(item_id)
        .bind(project_id)
        .bind(stage_id)
        .bind(&title)
        .bind(batch_ref)
        .bind(record_id)
        .bind(target_revision)
        .bind(&confirmed)
        .bind(&flow_key)
        .bind(&range_key)
        .bind(planned_start)
        .bind(planned_end)
        .bind(owner)
        .bind(siblings)
        .bind(member)
        .execute(&mut **tx)
        .await?;
        changed.push(item_id);
        items.push(item_id);
        item_id
    };

    if let Some(existing) = existing_scope {
        if existing.record_revision != target_revision {
            // Same stage + record has exactly one active confirmed version.
            sqlx::query(
                "UPDATE plan_scope_items SET removed_at=now(),removed_by=$1,
                   removal_reason=$2,removal_voucher=$3
                 WHERE project_id=$4 AND id=$5",
            )
            .bind(member)
            .bind(format!("重新纳入记录版本 v{target_revision}"))
            .bind(scope.included_voucher.clone().unwrap_or_default())
            .bind(project_id)
            .bind(existing.id)
            .execute(&mut **tx)
            .await?;
            replaced_scope = Some(existing.id);
            changed.push(existing.id);
            let new_scope = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO plan_scope_items(id,tenant_id,project_id,stage_item_id,record_id,
                   record_revision,confirmed_version,required,flow_key,range_key,batch_ref,
                   record_item_id,included_voucher,included_by)
                 VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
            )
            .bind(new_scope)
            .bind(project_id)
            .bind(stage_id)
            .bind(record_id)
            .bind(target_revision)
            .bind(&confirmed)
            .bind(required)
            .bind(&flow_key)
            .bind(&range_key)
            .bind(stage.batch_ref)
            .bind(record_item_id)
            .bind(scope.included_voucher.clone().unwrap_or_default())
            .bind(member)
            .execute(&mut **tx)
            .await?;
            changed.push(new_scope);
        } else {
            sqlx::query(
                "UPDATE plan_scope_items SET record_revision=$1,confirmed_version=$2,required=$3,
                   flow_key=$4,range_key=$5,batch_ref=COALESCE(batch_ref,$6),
                   record_item_id=$7,
                   included_voucher=CASE WHEN $8<>'' THEN $8 ELSE included_voucher END
                 WHERE project_id=$9 AND id=$10 AND removed_at IS NULL",
            )
            .bind(target_revision)
            .bind(&confirmed)
            .bind(required)
            .bind(&flow_key)
            .bind(&range_key)
            .bind(stage.batch_ref)
            .bind(record_item_id)
            .bind(scope.included_voucher.clone().unwrap_or_default())
            .bind(project_id)
            .bind(existing.id)
            .execute(&mut **tx)
            .await?;
            changed.push(existing.id);
        }
    } else {
        let scope_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO plan_scope_items(id,tenant_id,project_id,stage_item_id,record_id,
               record_revision,confirmed_version,required,flow_key,range_key,batch_ref,
               record_item_id,included_voucher,included_by)
             VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
        )
        .bind(scope_id)
        .bind(project_id)
        .bind(stage_id)
        .bind(record_id)
        .bind(target_revision)
        .bind(&confirmed)
        .bind(required)
        .bind(&flow_key)
        .bind(&range_key)
        .bind(stage.batch_ref)
        .bind(record_item_id)
        .bind(scope.included_voucher.clone().unwrap_or_default())
        .bind(member)
        .execute(&mut **tx)
        .await?;
        changed.push(scope_id);
    }
    changed.extend(link_ids);
    if let Some(old) = replaced_scope {
        removed.push(old);
    }
    Ok(OpResult {
        changed,
        removed,
        items,
        link_id: None,
    })
}

async fn update_scope_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    scope_id: Uuid,
    input: &ScopeInput,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    if loaded.role != "owner" {
        return Err(forbidden());
    }
    let scope = fetch_scope(tx, project_id, scope_id)
        .await?
        .filter(|scope| scope.removed_at.is_none())
        .ok_or_else(|| not_found("交付清单项不存在或已移出"))?;
    if let Some(revision) = input.record_revision
        && revision != scope.record_revision
    {
        return Err(Error::invalid("修改记录版本请重新纳入该记录"));
    }
    let _stage = require_stage(tx, project_id, scope.stage_item_id).await?;
    let current_record = load_one_record(tx, project_id, scope.record_id)
        .await?
        .ok_or_else(|| Error::invalid("交付记录不存在或已删除"))?;
    let record_item = match input.record_item_id.or(scope.record_item_id) {
        Some(id) => Some(
            fetch_item(tx, project_id, id)
                .await?
                .filter(|item| item.removed_at.is_none())
                .ok_or_else(|| Error::invalid("关联记录计划不存在或已移除"))?,
        ),
        None => None,
    };
    if let Some(item) = &record_item
        && (item.item_type != "record" || item.record_id != Some(scope.record_id))
    {
        return Err(Error::invalid("关联记录计划与交付记录不一致"));
    }
    let (flow_key, range_key) = normalize_scope_flow_range(
        loaded,
        &current_record.view_key,
        input.flow_key.clone(),
        input.range_key.clone(),
        record_item.as_ref(),
    )?;
    let want_flow = input.flow_key.clone().or_else(|| scope.flow_key.clone());
    let want_range = input.range_key.clone().or_else(|| scope.range_key.clone());
    let final_flow = want_flow.or(flow_key);
    let final_range = want_range.or(range_key);
    if let Some(item) = record_item.clone() {
        let active = has_active_link(tx, project_id, item.id).await?;
        let range_changed = (final_flow.is_some() && final_flow != item.flow_key)
            || (final_range.is_some() && final_range != item.range_key);
        if active && range_changed {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "run_conflict",
                "记录计划已有有效运行，不能更换完成范围；请先解除绑定",
                json!({"item_id": item.id}),
            ));
        }
        if range_changed {
            sqlx::query(
                "UPDATE plan_items SET flow_key=COALESCE($1,flow_key),range_key=COALESCE($2,range_key),
                   updated_at=now() WHERE project_id=$3 AND id=$4",
            )
            .bind(&final_flow)
            .bind(&final_range)
            .bind(project_id)
            .bind(item.id)
            .execute(&mut **tx)
            .await?;
        }
    } else if let Some((f, r)) = default_scope_for_view(loaded, &current_record.view_key) {
        let _ = (f, r);
    }
    let required = input.required.unwrap_or(scope.required);
    let confirmed = input
        .confirmed_version
        .clone()
        .unwrap_or(scope.confirmed_version);
    let record_item_id = input.record_item_id.or(scope.record_item_id);
    let voucher = input
        .included_voucher
        .clone()
        .unwrap_or(scope.included_voucher.clone());
    sqlx::query(
        "UPDATE plan_scope_items SET required=$1,confirmed_version=$2,flow_key=COALESCE($3,flow_key),
           range_key=COALESCE($4,range_key),record_item_id=$5,included_voucher=$6
         WHERE project_id=$7 AND id=$8 AND removed_at IS NULL",
    )
    .bind(required)
    .bind(&confirmed)
    .bind(&final_flow)
    .bind(&final_range)
    .bind(record_item_id)
    .bind(&voucher)
    .bind(project_id)
    .bind(scope_id)
    .execute(&mut **tx)
    .await?;
    let item_ids: Vec<Uuid> = record_item.iter().map(|item| item.id).collect();
    let mut changed = vec![scope_id];
    changed.extend(item_ids.iter().copied());
    let _ = member;
    Ok(OpResult {
        changed,
        removed: vec![],
        items: item_ids,
        link_id: None,
    })
}

async fn remove_scope_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    scope_id: Uuid,
    reason: &str,
    voucher: &str,
    baseline_exists: bool,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    if loaded.role != "owner" {
        return Err(forbidden());
    }
    if reason.trim().is_empty() {
        return Err(Error::invalid("移出交付清单须填写调整原因"));
    }
    if baseline_exists && voucher.trim().is_empty() {
        return Err(Error::invalid("调整已确认计划须填写变更凭证"));
    }
    let scope = fetch_scope(tx, project_id, scope_id)
        .await?
        .filter(|scope| scope.removed_at.is_none())
        .ok_or_else(|| not_found("交付清单项不存在或已移出"))?;
    let _stage = require_stage(tx, project_id, scope.stage_item_id).await?;
    sqlx::query(
        "UPDATE plan_scope_items SET removed_at=now(),removed_by=$1,removal_reason=$2,
           removal_voucher=$3
         WHERE project_id=$4 AND id=$5 AND removed_at IS NULL",
    )
    .bind(member)
    .bind(reason.trim())
    .bind(voucher.trim())
    .bind(project_id)
    .bind(scope_id)
    .execute(&mut **tx)
    .await?;
    let mut removed = Vec::new();
    let mut changed = vec![scope_id];
    let mut items = Vec::new();
    if let Some(record_item_id) = scope.record_item_id {
        let others: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM plan_scope_items
             WHERE project_id=$1 AND record_item_id=$2 AND removed_at IS NULL AND id<>$3",
        )
        .bind(project_id)
        .bind(record_item_id)
        .bind(scope_id)
        .fetch_one(&mut **tx)
        .await?;
        if others == 0 {
            let ids = soft_remove_tree(
                tx,
                project_id,
                record_item_id,
                member,
                reason.trim(),
                voucher.trim(),
            )
            .await?;
            changed.extend(ids.iter().copied());
            removed.extend(ids);
            items.push(record_item_id);
        }
    }
    Ok(OpResult {
        changed,
        removed,
        items,
        link_id: None,
    })
}

#[allow(clippy::too_many_arguments)]
async fn carry_scope_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    scope_id: Uuid,
    target_stage_id: Uuid,
    reason: &str,
    voucher: &str,
    copy_dates: bool,
    revision_override: Option<i32>,
    baseline_exists: bool,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    if loaded.role != "owner" {
        return Err(forbidden());
    }
    if reason.trim().is_empty() {
        return Err(Error::invalid("结转须填写调整原因"));
    }
    if baseline_exists && voucher.trim().is_empty() {
        return Err(Error::invalid("调整已确认的交付范围须填写变更凭证"));
    }
    let scope = fetch_scope(tx, project_id, scope_id)
        .await?
        .filter(|scope| scope.removed_at.is_none())
        .ok_or_else(|| not_found("交付清单项不存在或已移出"))?;
    let source_stage = require_stage(tx, project_id, scope.stage_item_id).await?;
    let target_stage = require_stage(tx, project_id, target_stage_id).await?;
    if source_stage.id == target_stage.id {
        return Err(Error::invalid("结转目标阶段不能与当前阶段相同"));
    }
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM plan_scope_items
         WHERE project_id=$1 AND stage_item_id=$2 AND record_id=$3 AND removed_at IS NULL)",
    )
    .bind(project_id)
    .bind(target_stage_id)
    .bind(scope.record_id)
    .fetch_one(&mut **tx)
    .await?;
    if exists {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "目标阶段已纳入该记录",
        ));
    }
    let current = load_one_record(tx, project_id, scope.record_id)
        .await?
        .ok_or_else(|| Error::invalid("交付记录不存在或已删除"))?;
    let target_revision = revision_override.unwrap_or(scope.record_revision);
    let (record_title, data) = if target_revision == current.revision {
        (current.title.clone(), current.data.clone())
    } else {
        load_revision_fields(tx, project_id, scope.record_id, target_revision)
            .await?
            .ok_or_else(|| Error::invalid("交付记录版本不存在"))?
    };
    let old_item = match scope.record_item_id {
        Some(id) => fetch_item(tx, project_id, id)
            .await?
            .filter(|item| item.removed_at.is_none()),
        None => None,
    };
    let members = load_members(tx, project_id, &[]).await?;
    let title = old_item
        .as_ref()
        .map(|item| item.title.clone())
        .unwrap_or(record_title);
    let (default_owner, _, _) = record_defaults(&data, &members);
    let owner = old_item
        .as_ref()
        .and_then(|item| item.owner_membership_id)
        .filter(|id| valid_owner(&members, Some(*id)))
        .or(default_owner);
    let flow_key = scope
        .flow_key
        .clone()
        .or_else(|| old_item.as_ref().and_then(|i| i.flow_key.clone()));
    let range_key = scope
        .range_key
        .clone()
        .or_else(|| old_item.as_ref().and_then(|i| i.range_key.clone()));
    let (planned_start, planned_end, expected_end, plan_days, locked) = if copy_dates {
        let item = old_item.as_ref();
        (
            item.and_then(|i| i.planned_start),
            item.and_then(|i| i.planned_end),
            item.and_then(|i| i.expected_end),
            item.and_then(|i| i.plan_days),
            item.is_some_and(|i| i.locked),
        )
    } else {
        (
            None,
            None,
            None,
            old_item.as_ref().and_then(|i| i.plan_days),
            false,
        )
    };
    let confirmed = if target_revision == scope.record_revision {
        scope.confirmed_version.clone()
    } else {
        confirmed_version(&data, target_revision)
    };
    // Mark the source scope and its record plan as removed, preserving the
    // original baseline and audit values.
    sqlx::query(
        "UPDATE plan_scope_items SET removed_at=now(),removed_by=$1,removal_reason=$2,
           removal_voucher=$3
         WHERE project_id=$4 AND id=$5 AND removed_at IS NULL",
    )
    .bind(member)
    .bind(reason.trim())
    .bind(voucher.trim())
    .bind(project_id)
    .bind(scope_id)
    .execute(&mut **tx)
    .await?;
    let mut changed = vec![scope_id];
    let mut removed = Vec::new();
    let mut old_item_removed = false;
    if let Some(old) = &old_item {
        let others: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM plan_scope_items
             WHERE project_id=$1 AND record_item_id=$2 AND removed_at IS NULL AND id<>$3",
        )
        .bind(project_id)
        .bind(old.id)
        .bind(scope_id)
        .fetch_one(&mut **tx)
        .await?;
        if others == 0 {
            let ids = soft_remove_tree(
                tx,
                project_id,
                old.id,
                member,
                reason.trim(),
                voucher.trim(),
            )
            .await?;
            changed.extend(ids.iter().copied());
            removed.extend(ids);
            old_item_removed = true;
        }
    }
    let new_item_id = Uuid::new_v4();
    let siblings: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sort_order),-1)+1 FROM plan_items
         WHERE project_id=$1 AND parent_id=$2 AND removed_at IS NULL",
    )
    .bind(project_id)
    .bind(target_stage_id)
    .fetch_one(&mut **tx)
    .await?;
    let batch_ref = target_stage
        .batch_ref
        .or_else(|| data_uuid(&data, &["batch_ref"]));
    sqlx::query(
        "INSERT INTO plan_items(id,tenant_id,project_id,parent_id,item_type,title,description,
           batch_ref,record_id,record_revision,confirmed_version,flow_key,range_key,
           planned_start,planned_end,expected_end,plan_days,owner_membership_id,locked,
           voucher_ref,completion_basis,sort_order,created_by)
         VALUES($1,current_tenant(),$2,$3,'record',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,
           $17,'',$18,$19,$20)",
    )
    .bind(new_item_id)
    .bind(project_id)
    .bind(target_stage_id)
    .bind(title.trim().chars().take(120).collect::<String>())
    .bind(
        old_item
            .as_ref()
            .map(|i| i.description.clone())
            .unwrap_or_default(),
    )
    .bind(batch_ref)
    .bind(scope.record_id)
    .bind(target_revision)
    .bind(&confirmed)
    .bind(&flow_key)
    .bind(&range_key)
    .bind(planned_start)
    .bind(planned_end)
    .bind(expected_end)
    .bind(plan_days)
    .bind(owner)
    .bind(locked)
    .bind(
        old_item
            .as_ref()
            .map(|i| i.completion_basis.clone())
            .unwrap_or_default(),
    )
    .bind(siblings)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    let new_scope_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_scope_items(id,tenant_id,project_id,stage_item_id,record_id,
           record_revision,confirmed_version,required,flow_key,range_key,batch_ref,
           record_item_id,included_voucher,included_by)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(new_scope_id)
    .bind(project_id)
    .bind(target_stage_id)
    .bind(scope.record_id)
    .bind(target_revision)
    .bind(&confirmed)
    .bind(scope.required)
    .bind(&flow_key)
    .bind(&range_key)
    .bind(target_stage.batch_ref)
    .bind(new_item_id)
    .bind(voucher.trim())
    .bind(member)
    .execute(&mut **tx)
    .await?;
    changed.push(new_item_id);
    changed.push(new_scope_id);
    let _ = old_item_removed;
    Ok(OpResult {
        changed,
        removed,
        items: vec![new_item_id],
        link_id: None,
    })
}
// --- Run binding -----------------------------------------------------------

#[allow(clippy::too_many_arguments)]
async fn bind_run_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    item_id: Uuid,
    instance_id: Uuid,
    link_kind: &str,
    match_note: &str,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    let item = fetch_item(tx, project_id, item_id)
        .await?
        .filter(|item| item.removed_at.is_none())
        .ok_or_else(|| not_found("计划项不存在或已移除"))?;
    if !matches!(item.item_type.as_str(), "record" | "node") {
        return Err(Error::invalid("仅记录计划或流程节点可以绑定运行"));
    }
    if !can_edit_item(tx, loaded, member, admin, &item).await? {
        return Err(forbidden());
    }
    let instance: Option<(String, String, String, Value)> = sqlx::query_as(
        "SELECT flow_key,range_key,status,definition FROM flow_instances
         WHERE project_id=$1 AND id=$2",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((instance_flow, instance_range, instance_status, definition)) = instance else {
        return Err(not_found("流程实例不存在"));
    };
    if instance_status == "cancelled" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "已取消的流程实例不能绑定为有效运行",
        ));
    }
    let mut flow_key = item.flow_key.clone();
    let mut range_key = item.range_key.clone();
    if flow_key.is_none() || range_key.is_none() {
        let mut parent = item.parent_id;
        let mut guard = 0;
        while let Some(pid) = parent {
            if let Some(p) = fetch_item(tx, project_id, pid).await? {
                if p.item_type == "record" {
                    if flow_key.is_none() {
                        flow_key = p.flow_key.clone();
                    }
                    if range_key.is_none() {
                        range_key = p.range_key.clone();
                    }
                    break;
                }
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
    let (Some(flow_key), Some(range_key)) = (flow_key, range_key) else {
        return Err(Error::invalid("计划项尚未配置流程范围，不能绑定运行"));
    };
    if instance_flow != flow_key || instance_range != range_key {
        return Err(Error::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "range_mismatch",
            "流程实例的范围与计划项不一致",
        ));
    }
    if item.item_type == "node" {
        let flow: FlowDef = serde_json::from_value(definition)
            .map_err(|_| Error::invalid("流程实例的定义无法解析"))?;
        let range = effective_range(&flow, &range_key)?;
        let Some(node_key) = item.node_key.as_deref() else {
            return Err(Error::invalid("节点计划项缺少节点标识"));
        };
        if !flow.nodes.iter().any(|node| node.key == node_key) || !range.allows_node(node_key) {
            return Err(Error::invalid("节点不属于该流程运行范围"));
        }
    }
    let input_revision: Option<i32> = if let Some(record_id) = item.record_id {
        let rev: Option<i32> = sqlx::query_scalar(
            "SELECT start_revision FROM instance_records
             WHERE project_id=$1 AND instance_id=$2 AND record_id=$3 AND kind='input'
             ORDER BY created_at,id LIMIT 1",
        )
        .bind(project_id)
        .bind(instance_id)
        .bind(record_id)
        .fetch_optional(&mut **tx)
        .await?
        .flatten();
        let Some(rev) = rev else {
            return Err(Error::invalid("流程实例的输入记录不包含计划项的主记录"));
        };
        let Some(expected) = item.record_revision else {
            return Err(Error::invalid("计划项缺少主记录版本，无法核对运行"));
        };
        if expected != rev {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "run_version_conflict",
                "运行发起时的记录版本与计划项版本不一致",
                json!({"expected_revision": expected, "input_revision": rev}),
            ));
        }
        let confirmed: Option<String> = sqlx::query_scalar(
            "SELECT data->>'confirmed_version' FROM records WHERE project_id=$1 AND id=$2",
        )
        .bind(project_id)
        .bind(record_id)
        .fetch_optional(&mut **tx)
        .await?;
        let _ = confirmed;
        Some(rev)
    } else {
        sqlx::query_scalar(
            "SELECT start_revision FROM instance_records
             WHERE project_id=$1 AND instance_id=$2 AND kind='input'
             ORDER BY created_at,id LIMIT 1",
        )
        .bind(project_id)
        .bind(instance_id)
        .fetch_optional(&mut **tx)
        .await?
        .flatten()
    };

    // One instance maps to exactly one plan item; one plan item has at most one
    // active link, with earlier runs kept as history.
    if let Some((link_id, linked_item, active)) = sqlx::query_as::<_, (Uuid, Uuid, bool)>(
        "SELECT id,item_id,active FROM plan_run_links WHERE project_id=$1 AND instance_id=$2",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_optional(&mut **tx)
    .await?
    {
        if linked_item != item.id {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "该流程实例已绑定到其他计划项，请先解除原绑定",
            ));
        }
        if active {
            return Ok(OpResult {
                changed: vec![link_id],
                removed: vec![],
                items: vec![item.id],
                link_id: Some(link_id),
            });
        }
    }
    let replaced: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE plan_run_links SET active=false
         WHERE project_id=$1 AND item_id=$2 AND active RETURNING id",
    )
    .bind(project_id)
    .bind(item.id)
    .fetch_all(&mut **tx)
    .await?;
    let replaces_link_id = replaced.first().copied();
    let existing_instance_link: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM plan_run_links WHERE project_id=$1 AND instance_id=$2")
            .bind(project_id)
            .bind(instance_id)
            .fetch_optional(&mut **tx)
            .await?;
    let link_id = if let Some(existing) = existing_instance_link {
        sqlx::query(
            "UPDATE plan_run_links SET active=true,input_revision=$1,linked_by=$2,linked_at=now(),
               link_kind=$3,replaces_link_id=$4,match_note=$5
             WHERE project_id=$6 AND id=$7",
        )
        .bind(input_revision)
        .bind(member)
        .bind(link_kind)
        .bind(replaces_link_id)
        .bind(match_note)
        .bind(project_id)
        .bind(existing)
        .execute(&mut **tx)
        .await?;
        existing
    } else {
        let new_id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO plan_run_links(id,tenant_id,project_id,item_id,instance_id,input_revision,
               linked_by,link_kind,active,replaces_link_id,match_note)
             VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,true,$8,$9)",
        )
        .bind(new_id)
        .bind(project_id)
        .bind(item.id)
        .bind(instance_id)
        .bind(input_revision)
        .bind(member)
        .bind(link_kind)
        .bind(replaces_link_id)
        .bind(match_note)
        .execute(&mut **tx)
        .await?;
        new_id
    };
    let mut changed = vec![link_id];
    changed.extend(replaced);
    Ok(OpResult {
        changed,
        removed: vec![],
        items: vec![item.id],
        link_id: Some(link_id),
    })
}

async fn unbind_run_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    link_id: Option<Uuid>,
    item_id: Option<Uuid>,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    let link: Option<(Uuid, Uuid)> = if let Some(link_id) = link_id {
        sqlx::query_as("SELECT id,item_id FROM plan_run_links WHERE project_id=$1 AND id=$2")
            .bind(project_id)
            .bind(link_id)
            .fetch_optional(&mut **tx)
            .await?
    } else if let Some(item_id) = item_id {
        sqlx::query_as(
            "SELECT id,item_id FROM plan_run_links WHERE project_id=$1 AND item_id=$2 AND active LIMIT 1",
        )
        .bind(project_id)
        .bind(item_id)
        .fetch_optional(&mut **tx)
        .await?
    } else {
        return Err(Error::invalid("请指定要解除的运行关联"));
    };
    let Some((link_id, linked_item)) = link else {
        return Err(not_found("运行关联不存在"));
    };
    let item = fetch_item(tx, project_id, linked_item)
        .await?
        .filter(|item| item.removed_at.is_none())
        .ok_or_else(|| not_found("计划项不存在或已移除"))?;
    if !can_edit_item(tx, loaded, member, admin, &item).await? {
        return Err(forbidden());
    }
    sqlx::query("UPDATE plan_run_links SET active=false WHERE project_id=$1 AND id=$2")
        .bind(project_id)
        .bind(link_id)
        .execute(&mut **tx)
        .await?;
    Ok(OpResult {
        changed: vec![link_id],
        removed: vec![],
        items: vec![item.id],
        link_id: None,
    })
}

// --- Applying a previewed schedule -----------------------------------------

async fn apply_schedule_impl(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    admin: bool,
    change: &PlanChange,
) -> Result<OpResult> {
    let project_id = loaded.row.id;
    if loaded.row.archived {
        return Err(archived_error());
    }
    let mut schedule = change
        .schedule
        .clone()
        .ok_or_else(|| Error::invalid("缺少排期预览内容"))?;
    if schedule.record_item_id.is_none()
        && schedule.parent_id.is_none()
        && let Some(id) = change.item_id
    {
        let item = fetch_item(tx, project_id, id)
            .await?
            .filter(|item| item.removed_at.is_none())
            .ok_or_else(|| not_found("计划项不存在或已移除"))?;
        match item.item_type.as_str() {
            "record" => {
                schedule.record_item_id = Some(id);
                schedule.parent_id = Some(id);
            }
            "stage" => schedule.parent_id = Some(id),
            _ => return Err(Error::invalid("只能为阶段或记录计划排期")),
        }
    }
    let parent = if let Some(id) = schedule.record_item_id.or(schedule.parent_id) {
        fetch_item(tx, project_id, id)
            .await?
            .filter(|item| item.removed_at.is_none())
            .ok_or_else(|| not_found("计划项不存在或已移除"))?
    } else {
        return Err(Error::invalid("请选择需要排期的记录计划或阶段"));
    };
    if !matches!(parent.item_type.as_str(), "stage" | "record") {
        return Err(Error::invalid("只能为阶段或记录计划排期"));
    }
    let allowed = if parent.item_type == "record" {
        can_edit_item(tx, loaded, member, admin, &parent).await?
    } else {
        loaded.role == "owner"
    };
    if !allowed {
        return Err(forbidden());
    }
    let parent_has_active = has_active_link(tx, project_id, parent.id).await?;
    if parent.item_type == "record" {
        if schedule.flow_key.is_none() {
            schedule.flow_key = parent.flow_key.clone();
        }
        if schedule.range_key.is_none() {
            schedule.range_key = parent.range_key.clone();
        }
        schedule.record_id = parent.record_id;
        if parent_has_active
            && (schedule.flow_key != parent.flow_key || schedule.range_key != parent.range_key)
        {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "run_conflict",
                "记录计划已有有效运行，不能更换流程范围；请先解除绑定",
                json!({"item_id": parent.id}),
            ));
        }
    } else if schedule.parent_id.is_none() {
        schedule.parent_id = Some(parent.id);
    }

    let ctx = load_preview_context(tx, loaded).await?;
    let result = compute_preview(loaded, &ctx, &schedule)?;
    if !result.conflicts.is_empty() {
        return Err(Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "schedule_conflict",
            "排期存在冲突，请先调整后再保存",
            json!({"conflicts": result.conflicts}),
        ));
    }

    let flow = flow_of(&loaded.def, &result.flow_key);
    let existing_children: Vec<ItemRow> = ctx
        .items
        .iter()
        .filter(|item| item.parent_id == Some(parent.id) && item.item_type == "node")
        .cloned()
        .collect();
    let mut existing_by_key: HashMap<String, ItemRow> = HashMap::new();
    for child in &existing_children {
        if let Some(key) = &child.node_key {
            existing_by_key
                .entry(key.clone())
                .or_insert_with(|| child.clone());
        }
    }

    // Resolve inherited record context for project-level key nodes.
    let mut node_record_id = parent.record_id;
    let mut node_record_revision = parent.record_revision;
    let mut node_confirmed = parent.confirmed_version.clone();
    if parent.item_type == "stage"
        && let Some(record_id) = schedule.record_id
        && let Some(record) = load_one_record(tx, project_id, record_id).await?
    {
        node_record_id = Some(record.id);
        node_record_revision = Some(record.revision);
        node_confirmed = Some(confirmed_version(&record.data, record.revision));
    }
    let batch_ref = parent.batch_ref;

    let mut changed = Vec::new();
    let mut removed = Vec::new();
    let mut items = Vec::new();
    let mut node_ids: HashMap<String, Uuid> = HashMap::new();
    let mut kept_ids: HashSet<Uuid> = HashSet::new();
    let mut new_flow_range = false;
    let node_by_key: HashMap<&str, &NodeDef> = flow
        .map(|flow| {
            flow.nodes
                .iter()
                .map(|node| (node.key.as_str(), node))
                .collect()
        })
        .unwrap_or_default();

    for (index, preview) in result.items.iter().enumerate() {
        let Some(node) = node_by_key.get(preview.node_key.as_str()).copied() else {
            continue;
        };
        let existing = preview
            .item_id
            .and_then(|id| existing_children.iter().find(|item| item.id == id))
            .or_else(|| existing_by_key.get(&preview.node_key));
        let title = preview
            .node_name
            .trim()
            .chars()
            .take(120)
            .collect::<String>();
        let description = existing
            .map(|item| item.description.clone())
            .unwrap_or_else(|| node.description.clone());
        if let Some(existing) = existing {
            sqlx::query(
                "UPDATE plan_items SET parent_id=$1,item_type='node',title=$2,description=$3,
                   batch_ref=$4,record_id=$5,record_revision=$6,confirmed_version=$7,
                   flow_key=$8,range_key=$9,node_key=$10,planned_start=$11,planned_end=$12,
                   plan_days=$13,owner_membership_id=$14,locked=$15,tentative=$16,
                   sort_order=$17,updated_at=now()
                 WHERE project_id=$18 AND id=$19 AND removed_at IS NULL",
            )
            .bind(parent.id)
            .bind(&title)
            .bind(&description)
            .bind(batch_ref)
            .bind(node_record_id)
            .bind(node_record_revision)
            .bind(&node_confirmed)
            .bind(&result.flow_key)
            .bind(&result.range_key)
            .bind(&preview.node_key)
            .bind(preview.planned_start)
            .bind(preview.planned_end)
            .bind(preview.plan_days)
            .bind(preview.owner_membership_id)
            .bind(preview.locked)
            .bind(preview.tentative)
            .bind(index as i32)
            .bind(project_id)
            .bind(existing.id)
            .execute(&mut **tx)
            .await?;
            kept_ids.insert(existing.id);
            node_ids.insert(preview.node_key.clone(), existing.id);
            changed.push(existing.id);
            items.push(existing.id);
        } else {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO plan_items(id,tenant_id,project_id,parent_id,item_type,title,description,
                   batch_ref,record_id,record_revision,confirmed_version,flow_key,range_key,node_key,
                   planned_start,planned_end,plan_days,owner_membership_id,locked,tentative,
                   sort_order,created_by)
                 VALUES($1,current_tenant(),$2,$3,'node',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,
                   $16,$17,$18,$19,$20)",
            )
            .bind(id)
            .bind(project_id)
            .bind(parent.id)
            .bind(&title)
            .bind(&description)
            .bind(batch_ref)
            .bind(node_record_id)
            .bind(node_record_revision)
            .bind(&node_confirmed)
            .bind(&result.flow_key)
            .bind(&result.range_key)
            .bind(&preview.node_key)
            .bind(preview.planned_start)
            .bind(preview.planned_end)
            .bind(preview.plan_days)
            .bind(preview.owner_membership_id)
            .bind(preview.locked)
            .bind(preview.tentative)
            .bind(index as i32)
            .bind(member)
            .execute(&mut **tx)
            .await?;
            kept_ids.insert(id);
            node_ids.insert(preview.node_key.clone(), id);
            changed.push(id);
            items.push(id);
        }
    }
    // Predecessor IDs are mapped after every node has an ID.
    for preview in &result.items {
        let Some(id) = node_ids.get(&preview.node_key) else {
            continue;
        };
        let predecessor_ids: Vec<Uuid> = preview
            .predecessors
            .iter()
            .filter_map(|key| node_ids.get(key).copied())
            .collect();
        sqlx::query("UPDATE plan_items SET predecessor_ids=$1 WHERE project_id=$2 AND id=$3")
            .bind(&predecessor_ids)
            .bind(project_id)
            .bind(id)
            .execute(&mut **tx)
            .await?;
    }
    // Drop unlocked children that are no longer part of the selected range.
    if !parent_has_active {
        for child in &existing_children {
            if !kept_ids.contains(&child.id) && !child.locked {
                let ids = soft_remove_tree(
                    tx,
                    project_id,
                    child.id,
                    member,
                    "重新排期：节点不在本次范围内",
                    "",
                )
                .await?;
                changed.extend(ids.iter().copied());
                removed.extend(ids);
            }
        }
    }

    if parent.item_type == "record" {
        let min_start = result
            .items
            .iter()
            .filter_map(|item| item.planned_start)
            .min();
        let max_end = result
            .items
            .iter()
            .filter_map(|item| item.planned_end)
            .max();
        let all_tentative =
            !result.items.is_empty() && result.items.iter().all(|item| item.tentative);
        let first_owner = result.items.iter().find_map(|item| {
            item.owner_membership_id
                .filter(|id| valid_owner(&ctx.members, Some(*id)))
        });
        let keep_locked_dates = parent.locked && parent.planned_start.is_some();
        let start = if keep_locked_dates {
            parent.planned_start
        } else {
            min_start.or(parent.planned_start)
        };
        let end = if keep_locked_dates {
            parent.planned_end
        } else {
            max_end.or(parent.planned_end)
        };
        let owner = parent.owner_membership_id.or(first_owner);
        let flow_or_range_changed = parent.flow_key != Some(result.flow_key.clone())
            || parent.range_key != Some(result.range_key.clone());
        if flow_or_range_changed {
            if parent_has_active {
                return Err(Error::detail(
                    StatusCode::CONFLICT,
                    "run_conflict",
                    "记录计划已有有效运行，不能更换流程范围",
                    json!({"item_id": parent.id}),
                ));
            }
            new_flow_range = true;
        }
        sqlx::query(
            "UPDATE plan_items SET flow_key=$1,range_key=$2,planned_start=$3,planned_end=$4,
               tentative=$5,owner_membership_id=$6,updated_at=now()
             WHERE project_id=$7 AND id=$8 AND removed_at IS NULL",
        )
        .bind(&result.flow_key)
        .bind(&result.range_key)
        .bind(start)
        .bind(end)
        .bind(all_tentative)
        .bind(owner)
        .bind(project_id)
        .bind(parent.id)
        .execute(&mut **tx)
        .await?;
        if !items.contains(&parent.id) {
            items.push(parent.id);
        }
        changed.push(parent.id);
    }
    let _ = new_flow_range;
    let _ = (flow, batch_ref);
    Ok(OpResult {
        changed,
        removed,
        items,
        link_id: None,
    })
}
fn validate_auto_rules(loaded: &Loaded, rules: &[PlanAutoRule]) -> Result<()> {
    if rules.len() > 20 {
        return Err(Error::invalid("自动排期规则最多配置 20 条"));
    }
    let mut seen_views = HashSet::new();
    for rule in rules {
        let view_key = rule.view_key.trim();
        if view_for(&loaded.def, view_key).is_none() {
            return Err(Error::invalid("自动排期规则引用的记录视图不存在"));
        }
        if !seen_views.insert(view_key.to_owned()) {
            return Err(Error::invalid("同一记录视图只能配置一条自动排期规则"));
        }
        let Some(flow) = flow_of(&loaded.def, rule.flow_key.trim()) else {
            return Err(Error::invalid("自动排期规则引用的流程不存在"));
        };
        let range = effective_range(flow, rule.range_key.trim())?;
        let Some(input) = range.input.as_ref() else {
            return Err(Error::invalid("自动排期范围必须以记录作为输入"));
        };
        if input.view != view_key {
            return Err(Error::invalid("自动排期范围的输入视图与记录视图不一致"));
        }
        if !matches!(
            rule.start_rule.as_str(),
            "next_working_day" | "creation_day"
        ) {
            return Err(Error::invalid("自动排期起算规则无效"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Batch change endpoint
// ---------------------------------------------------------------------------

fn dedup_uuid(values: &mut Vec<Uuid>) {
    let mut seen = HashSet::new();
    values.retain(|value| seen.insert(*value));
}

#[utoipa::path(post,path="/projects/{id}/plan/changes",params(("id"=Uuid, Path)),request_body=ChangesInput,responses((status=200,body=PlanChangeResponse),(status=403),(status=404),(status=409),(status=422)))]
async fn changes(
    mut a: Auth,
    AxumPath(id): AxumPath<Uuid>,
    headers: HeaderMap,
    Json(input): Json<ChangesInput>,
) -> Result<Json<PlanChangeResponse>> {
    a = a.require("projects").await?;
    let loaded = load_project(&mut a.tx, a.member, a.admin, id)
        .await?
        .ok_or_else(|| not_found("项目不存在"))?;
    if loaded.row.archived {
        return Err(archived_error());
    }
    if input.changes.is_empty() {
        return Err(Error::invalid("没有需要保存的变更"));
    }
    let key = header_key(&headers, input.idempotency_key.as_deref())?;
    let hash = request_hash("plan.changes", &input)?;
    let plan = lock_plan(&mut a.tx, &loaded, a.member).await?;
    let replay: Option<(Uuid, String, Value)> = sqlx::query_as(
        "SELECT actor_membership_id,request_hash,response FROM plan_revisions
         WHERE project_id=$1 AND idempotency_key=$2",
    )
    .bind(id)
    .bind(&key)
    .fetch_optional(&mut *a.tx)
    .await?;
    if let Some((actor, stored_hash, response)) = replay {
        if stored_hash == hash && actor == a.member {
            let response: PlanChangeResponse = serde_json::from_value(response).map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "幂等响应无法解析",
                )
            })?;
            a.tx.commit().await?;
            return Ok(Json(response));
        }
        return Err(Error::new(
            StatusCode::CONFLICT,
            "idempotency_conflict",
            "幂等键已用于不同的请求",
        ));
    }
    if input.revision != plan.revision {
        return Err(revision_conflict(&plan));
    }
    let baseline_exists = plan.baseline_revision.is_some();
    let top_reason = input.reason.trim().to_owned();
    if baseline_exists && top_reason.is_empty() {
        return Err(Error::invalid("调整已确认计划须填写原因"));
    }
    let previous: Option<Value> = sqlx::query_scalar(
        "SELECT snapshot FROM plan_revisions WHERE project_id=$1 ORDER BY version DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;

    let mut acc = OpResult::default();
    for change in &input.changes {
        let result = match change.op.as_str() {
            "upsert_item" => {
                let item = change
                    .item
                    .as_ref()
                    .ok_or_else(|| Error::invalid("缺少计划项内容"))?;
                upsert_item_impl(&mut a.tx, &loaded, a.member, a.admin, item).await?
            }
            "remove_item" => {
                let item_id = change
                    .item_id
                    .ok_or_else(|| Error::invalid("缺少要移除的计划项"))?;
                let reason = change
                    .removal_reason
                    .clone()
                    .or_else(|| change.reason.clone())
                    .unwrap_or_else(|| top_reason.clone());
                let voucher = change
                    .removal_voucher
                    .clone()
                    .or_else(|| change.voucher.clone())
                    .unwrap_or_default();
                remove_item_impl(
                    &mut a.tx, &loaded, a.member, a.admin, item_id, &reason, &voucher,
                )
                .await?
            }
            "include_scope" => {
                let scope = change
                    .scope
                    .as_ref()
                    .ok_or_else(|| Error::invalid("缺少交付清单内容"))?;
                include_scope_impl(&mut a.tx, &loaded, a.member, scope, change.stage_item_id)
                    .await?
            }
            "include_scopes" => {
                if change.scopes.is_empty() {
                    return Err(Error::invalid("请选择要纳入的交付记录"));
                }
                let mut merged = OpResult::default();
                for scope in &change.scopes {
                    let one = include_scope_impl(
                        &mut a.tx,
                        &loaded,
                        a.member,
                        scope,
                        change.stage_item_id,
                    )
                    .await?;
                    merged.merge(one);
                }
                merged
            }
            "update_scope" => {
                let scope = change
                    .scope
                    .as_ref()
                    .ok_or_else(|| Error::invalid("缺少交付清单内容"))?;
                let scope_id = change
                    .scope_id
                    .ok_or_else(|| Error::invalid("缺少交付清单项标识"))?;
                update_scope_impl(&mut a.tx, &loaded, a.member, scope_id, scope).await?
            }
            "remove_scope" => {
                let scope_id = change
                    .scope_id
                    .ok_or_else(|| Error::invalid("缺少交付清单项标识"))?;
                let reason = change
                    .removal_reason
                    .clone()
                    .or_else(|| change.reason.clone())
                    .unwrap_or_else(|| top_reason.clone());
                let voucher = change
                    .removal_voucher
                    .clone()
                    .or_else(|| change.voucher.clone())
                    .unwrap_or_default();
                remove_scope_impl(
                    &mut a.tx,
                    &loaded,
                    a.member,
                    scope_id,
                    &reason,
                    &voucher,
                    baseline_exists,
                )
                .await?
            }
            "carry_scope" => {
                let scope_id = change
                    .scope_id
                    .ok_or_else(|| Error::invalid("缺少交付清单项标识"))?;
                let target_stage_id = change
                    .target_stage_id
                    .ok_or_else(|| Error::invalid("请选择结转到的目标阶段"))?;
                let reason = change
                    .removal_reason
                    .clone()
                    .or_else(|| change.reason.clone())
                    .unwrap_or_else(|| top_reason.clone());
                let voucher = change
                    .removal_voucher
                    .clone()
                    .or_else(|| change.voucher.clone())
                    .unwrap_or_default();
                carry_scope_impl(
                    &mut a.tx,
                    &loaded,
                    a.member,
                    scope_id,
                    target_stage_id,
                    &reason,
                    &voucher,
                    change.copy_dates.unwrap_or(false),
                    change.record_revision,
                    baseline_exists,
                )
                .await?
            }
            "bind_run" => {
                let item_id = change
                    .item_id
                    .ok_or_else(|| Error::invalid("缺少计划项标识"))?;
                let instance_id = change
                    .instance_id
                    .ok_or_else(|| Error::invalid("缺少流程实例标识"))?;
                bind_run_impl(
                    &mut a.tx,
                    &loaded,
                    a.member,
                    a.admin,
                    item_id,
                    instance_id,
                    "manual",
                    change.note.as_deref().unwrap_or(""),
                )
                .await?
            }
            "unbind_run" => {
                unbind_run_impl(
                    &mut a.tx,
                    &loaded,
                    a.member,
                    a.admin,
                    change.link_id,
                    change.item_id,
                )
                .await?
            }
            "apply_schedule" => {
                apply_schedule_impl(&mut a.tx, &loaded, a.member, a.admin, change).await?
            }
            "set_auto_plan" => {
                if loaded.role != "owner" {
                    return Err(forbidden());
                }
                let rules = change
                    .auto_plan
                    .clone()
                    .ok_or_else(|| Error::invalid("缺少自动排期规则"))?;
                validate_auto_rules(&loaded, &rules)?;
                sqlx::query(
                    "UPDATE project_plans SET auto_plan=$1,updated_at=now() WHERE project_id=$2",
                )
                .bind(serde_json::to_value(&rules).unwrap_or(Value::Array(vec![])))
                .bind(id)
                .execute(&mut *a.tx)
                .await?;
                OpResult::default()
            }
            _other => return Err(Error::invalid("不支持的计划变更操作")),
        };
        acc.merge(result);
    }

    let mut changed_ids = acc.changed;
    dedup_uuid(&mut changed_ids);
    let mut removed_ids = acc.removed;
    dedup_uuid(&mut removed_ids);
    let mut item_ids = acc.items;
    dedup_uuid(&mut item_ids);
    let mut item_refs = Vec::new();
    for item_id in &item_ids {
        if let Some(item) = fetch_item(&mut a.tx, id, *item_id).await?
            && item.removed_at.is_none()
        {
            item_refs.push(item_ref(&item));
        }
    }
    let snapshot = plan_snapshot(&mut a.tx, id, loaded.row.template_version).await?;
    let diff = snapshot_diff(previous.as_ref(), &snapshot);
    let next_revision = plan.revision + 1;
    let response = PlanChangeResponse {
        revision: next_revision,
        changed_ids,
        removed_ids,
        items: item_refs,
        link_id: acc.link_id,
    };
    sqlx::query(
        "UPDATE project_plans SET revision=$1,template_version=$2,updated_at=now()
         WHERE project_id=$3",
    )
    .bind(next_revision)
    .bind(loaded.row.template_version)
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    let reason = if top_reason.is_empty() {
        input
            .changes
            .iter()
            .find_map(|change| change.reason.clone())
            .unwrap_or_default()
    } else {
        top_reason
    };
    sqlx::query(
        "INSERT INTO plan_revisions(tenant_id,project_id,version,kind,snapshot,diff,reason,
           actor_membership_id,request_id,idempotency_key,request_hash,response)
         VALUES(current_tenant(),$1,$2,'change',$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(id)
    .bind(next_revision)
    .bind(&snapshot)
    .bind(&diff)
    .bind(&reason)
    .bind(a.member)
    .bind(a.request_id())
    .bind(&key)
    .bind(&hash)
    .bind(serde_json::to_value(&response).unwrap_or(Value::Null))
    .execute(&mut *a.tx)
    .await?;
    a.finish_id("plans.change", format!("{id} v{next_revision}"))
        .await?;
    Ok(Json(response))
}

// ---------------------------------------------------------------------------
// Workflow integration hooks
// ---------------------------------------------------------------------------

/// Binds a flow instance started from the manual trigger with an explicit
/// plan item. Runs inside the same transaction as instance creation, so any
/// version/range mismatch rolls the whole start back.
pub(crate) async fn bind_started_run(
    tx: &mut Tx,
    loaded: &Loaded,
    instance_id: Uuid,
    plan_item_id: Uuid,
    member: Uuid,
) -> Result<()> {
    let project_id = loaded.row.id;
    let item = fetch_item(tx, project_id, plan_item_id)
        .await?
        .filter(|item| item.removed_at.is_none())
        .ok_or_else(|| Error::invalid("计划项不存在或已移除"))?;
    if !matches!(item.item_type.as_str(), "record" | "node") {
        return Err(Error::invalid("仅记录计划或流程节点可绑定流程发起"));
    }
    let instance: Option<(String, String, String, Value)> = sqlx::query_as(
        "SELECT flow_key,range_key,status,definition FROM flow_instances
         WHERE project_id=$1 AND id=$2",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((flow_key, range_key, status, definition)) = instance else {
        return Err(Error::invalid("流程实例不存在"));
    };
    if status == "cancelled" {
        return Err(Error::invalid("已取消的流程实例不能绑定"));
    }
    let mut item_flow = item.flow_key.clone();
    let mut item_range = item.range_key.clone();
    if item_flow.is_none() || item_range.is_none() {
        let mut parent = item.parent_id;
        let mut guard = 0;
        while let Some(pid) = parent {
            if let Some(p) = fetch_item(tx, project_id, pid).await? {
                if p.item_type == "record" {
                    item_flow = item_flow.or(p.flow_key.clone());
                    item_range = item_range.or(p.range_key.clone());
                    break;
                }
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
    if item_flow.as_deref() != Some(flow_key.as_str())
        || item_range.as_deref() != Some(range_key.as_str())
    {
        return Err(Error::invalid("计划项的流程范围与本次发起不一致"));
    }
    if item.item_type == "node" {
        let flow: FlowDef =
            serde_json::from_value(definition).map_err(|_| Error::invalid("流程定义无法解析"))?;
        let range = effective_range(&flow, &range_key)?;
        let Some(node_key) = item.node_key.as_deref() else {
            return Err(Error::invalid("节点计划项缺少节点标识"));
        };
        if !flow.nodes.iter().any(|node| node.key == node_key) || !range.allows_node(node_key) {
            return Err(Error::invalid("节点不属于本次流程范围"));
        }
    }
    let input_revision: Option<i32> = if let Some(record_id) = item.record_id {
        let rev: Option<i32> = sqlx::query_scalar(
            "SELECT start_revision FROM instance_records
             WHERE project_id=$1 AND instance_id=$2 AND record_id=$3 AND kind='input'
             ORDER BY created_at,id LIMIT 1",
        )
        .bind(project_id)
        .bind(instance_id)
        .bind(record_id)
        .fetch_optional(&mut **tx)
        .await?
        .flatten();
        let Some(rev) = rev else {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "plan_record_missing",
                "本次发起没有传入计划项的主记录",
                json!({"record_id": record_id, "item_id": item.id}),
            ));
        };
        if let Some(expected) = item.record_revision
            && expected != rev
        {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "plan_version_conflict",
                "计划项的主记录版本已过期，请先更新排期再发起",
                json!({"expected_revision": expected, "current_revision": rev, "item_id": item.id}),
            ));
        }
        Some(rev)
    } else {
        sqlx::query_scalar(
            "SELECT start_revision FROM instance_records
             WHERE project_id=$1 AND instance_id=$2 AND kind='input'
             ORDER BY created_at,id LIMIT 1",
        )
        .bind(project_id)
        .bind(instance_id)
        .fetch_optional(&mut **tx)
        .await?
        .flatten()
    };
    if let Some((link_id, linked_item, _active)) = sqlx::query_as::<_, (Uuid, Uuid, bool)>(
        "SELECT id,item_id,active FROM plan_run_links WHERE project_id=$1 AND instance_id=$2",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_optional(&mut **tx)
    .await?
    {
        if linked_item != item.id {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "plan_run_conflict",
                "该流程实例已绑定到其他计划项",
                json!({"link_id": link_id}),
            ));
        }
        return Ok(());
    }
    let replaced: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE plan_run_links SET active=false
         WHERE project_id=$1 AND item_id=$2 AND active RETURNING id",
    )
    .bind(project_id)
    .bind(item.id)
    .fetch_all(&mut **tx)
    .await?;
    let link_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO plan_run_links(id,tenant_id,project_id,item_id,instance_id,input_revision,
           linked_by,link_kind,active,replaces_link_id,match_note)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,'manual',true,$7,'发起流程时绑定计划项')",
    )
    .bind(link_id)
    .bind(project_id)
    .bind(item.id)
    .bind(instance_id)
    .bind(input_revision)
    .bind(member)
    .bind(replaced.first().copied())
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn auto_bind_attempt(
    tx: &mut Tx,
    loaded: &Loaded,
    instance_id: Uuid,
    flow_key: &str,
    range_key: &str,
    record_ids: &[Uuid],
    member: Uuid,
) -> Result<Option<Uuid>> {
    if record_ids.is_empty() {
        return Ok(None);
    }
    let project_id = loaded.row.id;
    let candidates: Vec<Uuid> = sqlx::query_scalar(
        "SELECT DISTINCT i.id
         FROM plan_items i
         JOIN instance_records ir ON ir.instance_id=$5 AND ir.project_id=i.project_id
           AND ir.record_id=i.record_id AND ir.kind='input'
         WHERE i.project_id=$1 AND i.removed_at IS NULL AND i.item_type='record'
           AND i.flow_key=$2 AND i.range_key=$3 AND i.record_id=ANY($4)
           AND i.record_revision=ir.start_revision
           AND NOT EXISTS(SELECT 1 FROM plan_run_links l WHERE l.item_id=i.id AND l.active)
           AND NOT EXISTS(SELECT 1 FROM plan_run_links l2 WHERE l2.project_id=$1 AND l2.instance_id=$5)
         ORDER BY i.id",
    )
    .bind(project_id)
    .bind(flow_key)
    .bind(range_key)
    .bind(record_ids)
    .bind(instance_id)
    .fetch_all(&mut **tx)
    .await?;
    if candidates.len() != 1 {
        return Ok(None);
    }
    let item_id = candidates[0];
    let link_id = Uuid::new_v4();
    let input_revision: Option<i32> = sqlx::query_scalar(
        "SELECT start_revision FROM instance_records
         WHERE project_id=$1 AND instance_id=$2 AND kind='input'
         ORDER BY created_at,id LIMIT 1",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_optional(&mut **tx)
    .await?
    .flatten();
    sqlx::query(
        "INSERT INTO plan_run_links(id,tenant_id,project_id,item_id,instance_id,input_revision,
           linked_by,link_kind,active,match_note)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,'auto',true,'发起时唯一匹配计划项')",
    )
    .bind(link_id)
    .bind(project_id)
    .bind(item_id)
    .bind(instance_id)
    .bind(input_revision)
    .bind(member)
    .execute(&mut **tx)
    .await?;
    Ok(Some(link_id))
}

/// Unique-match auto association is best effort: it runs in a savepoint so a
/// plan lookup problem never blocks a legitimate flow start or record event.
pub(crate) async fn auto_bind_started_run(
    tx: &mut Tx,
    loaded: &Loaded,
    instance_id: Uuid,
    flow_key: &str,
    range_key: &str,
    record_ids: &[Uuid],
    member: Uuid,
) -> Result<Option<Uuid>> {
    sqlx::query("SAVEPOINT plan_auto_bind")
        .execute(&mut **tx)
        .await?;
    match auto_bind_attempt(
        tx,
        loaded,
        instance_id,
        flow_key,
        range_key,
        record_ids,
        member,
    )
    .await
    {
        Ok(result) => {
            sqlx::query("RELEASE SAVEPOINT plan_auto_bind")
                .execute(&mut **tx)
                .await?;
            Ok(result)
        }
        Err(error) => {
            sqlx::query("ROLLBACK TO SAVEPOINT plan_auto_bind")
                .execute(&mut **tx)
                .await?;
            sqlx::query("RELEASE SAVEPOINT plan_auto_bind")
                .execute(&mut **tx)
                .await?;
            tracing::warn!("plan auto bind skipped: {}", error.message());
            Ok(None)
        }
    }
}

// ---------------------------------------------------------------------------
// Creating a draft plan automatically for a newly created record
// ---------------------------------------------------------------------------

pub(crate) async fn auto_plan_new_record(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    request_id: Uuid,
    record_id: Uuid,
    view_key: &str,
) {
    if let Err(error) = sqlx::query("SAVEPOINT plan_auto_draft")
        .execute(&mut **tx)
        .await
    {
        tracing::error!("plan auto draft savepoint failed: {}", error);
        return;
    }
    match auto_plan_new_record_attempt(tx, loaded, member, request_id, record_id, view_key).await {
        Ok(()) => {
            let _ = sqlx::query("RELEASE SAVEPOINT plan_auto_draft")
                .execute(&mut **tx)
                .await;
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK TO SAVEPOINT plan_auto_draft")
                .execute(&mut **tx)
                .await;
            let _ = sqlx::query("RELEASE SAVEPOINT plan_auto_draft")
                .execute(&mut **tx)
                .await;
            tracing::warn!("plan auto draft skipped: {}", error.message());
        }
    }
}

async fn auto_plan_new_record_attempt(
    tx: &mut Tx,
    loaded: &Loaded,
    member: Uuid,
    request_id: Uuid,
    record_id: Uuid,
    view_key: &str,
) -> Result<()> {
    let project_id = loaded.row.id;
    let Some(plan) = get_plan(tx, project_id).await? else {
        return Ok(());
    };
    let rules = load_auto_plan(tx, project_id).await?;
    let Some(rule) = rules.into_iter().find(|rule| rule.view_key == view_key) else {
        return Ok(());
    };
    let Some(flow) = flow_of(&loaded.def, &rule.flow_key) else {
        return Ok(());
    };
    let range = effective_range(flow, &rule.range_key)?;
    let Some(record) = load_one_record(tx, project_id, record_id).await? else {
        return Ok(());
    };
    let calendar = load_calendar(tx).await?;
    let today = beijing_today();
    let start_date = match rule.start_rule.as_str() {
        "creation_day" => calendar.align_on_or_after(today),
        _ => calendar.next_workday(today),
    };
    let input = PreviewInput {
        flow_key: Some(rule.flow_key.clone()),
        range_key: Some(rule.range_key.clone()),
        start_date: Some(start_date),
        node_keys: None,
        overrides: vec![],
        record_item_id: None,
        parent_id: None,
        record_id: Some(record_id),
    };
    let ctx = load_preview_context(tx, loaded).await?;
    let preview = compute_preview(loaded, &ctx, &input)?;
    if !preview.conflicts.is_empty() {
        return Err(Error::invalid("自动排期存在冲突"));
    }
    let members = load_members(tx, project_id, &[]).await?;
    let (owner, _, _) = record_defaults(&record.data, &members);
    let item_id = Uuid::new_v4();
    let batch_ref = data_uuid(&record.data, &["batch_ref"]);
    let confirmed = confirmed_version(&record.data, record.revision);
    let planned_start = preview
        .items
        .iter()
        .filter_map(|item| item.planned_start)
        .min()
        .or(Some(start_date));
    let planned_end = preview
        .items
        .iter()
        .filter_map(|item| item.planned_end)
        .max()
        .or(planned_start);
    let root_sort: i32 = sqlx::query_scalar(
        "SELECT COALESCE(MAX(sort_order),-1)+1 FROM plan_items
         WHERE project_id=$1 AND parent_id IS NULL AND removed_at IS NULL",
    )
    .bind(project_id)
    .fetch_one(&mut **tx)
    .await?;
    let title = record.title.trim().chars().take(120).collect::<String>();
    sqlx::query(
        "INSERT INTO plan_items(id,tenant_id,project_id,parent_id,item_type,title,batch_ref,
           record_id,record_revision,confirmed_version,flow_key,range_key,planned_start,
           planned_end,owner_membership_id,sort_order,created_by)
         VALUES($1,current_tenant(),$2,NULL,'record',$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
    )
    .bind(item_id)
    .bind(project_id)
    .bind(&title)
    .bind(batch_ref)
    .bind(record_id)
    .bind(record.revision)
    .bind(&confirmed)
    .bind(&rule.flow_key)
    .bind(&rule.range_key)
    .bind(planned_start)
    .bind(planned_end)
    .bind(owner)
    .bind(root_sort)
    .bind(member)
    .execute(&mut **tx)
    .await?;

    let flow = flow_of(&loaded.def, &rule.flow_key).expect("flow validated");
    let mut node_ids: HashMap<String, Uuid> = HashMap::new();
    for (index, preview_item) in preview.items.iter().enumerate() {
        let node = flow
            .nodes
            .iter()
            .find(|node| node.key == preview_item.node_key);
        let id = Uuid::new_v4();
        node_ids.insert(preview_item.node_key.clone(), id);
        sqlx::query(
            "INSERT INTO plan_items(id,tenant_id,project_id,parent_id,item_type,title,description,
               record_id,record_revision,confirmed_version,flow_key,range_key,node_key,
               planned_start,planned_end,plan_days,owner_membership_id,locked,tentative,
               sort_order,created_by)
             VALUES($1,current_tenant(),$2,$3,'node',$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,
               false,$16,$17,$18)",
        )
        .bind(id)
        .bind(project_id)
        .bind(item_id)
        .bind(
            preview_item
                .node_name
                .trim()
                .chars()
                .take(120)
                .collect::<String>(),
        )
        .bind(
            node.map(|node| node.description.clone())
                .unwrap_or_default(),
        )
        .bind(record_id)
        .bind(record.revision)
        .bind(&confirmed)
        .bind(&rule.flow_key)
        .bind(&rule.range_key)
        .bind(&preview_item.node_key)
        .bind(preview_item.planned_start)
        .bind(preview_item.planned_end)
        .bind(preview_item.plan_days)
        .bind(preview_item.owner_membership_id)
        .bind(preview_item.tentative)
        .bind(index as i32)
        .bind(member)
        .execute(&mut **tx)
        .await?;
    }
    for preview_item in &preview.items {
        let Some(id) = node_ids.get(&preview_item.node_key) else {
            continue;
        };
        let predecessor_ids: Vec<Uuid> = preview_item
            .predecessors
            .iter()
            .filter_map(|key| node_ids.get(key).copied())
            .collect();
        sqlx::query("UPDATE plan_items SET predecessor_ids=$1 WHERE project_id=$2 AND id=$3")
            .bind(&predecessor_ids)
            .bind(project_id)
            .bind(id)
            .execute(&mut **tx)
            .await?;
    }

    let previous: Option<Value> = sqlx::query_scalar(
        "SELECT snapshot FROM plan_revisions WHERE project_id=$1 ORDER BY version DESC LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?;
    let snapshot = plan_snapshot(tx, project_id, loaded.row.template_version).await?;
    let diff = snapshot_diff(previous.as_ref(), &snapshot);
    let next_revision = plan.revision + 1;
    let key = format!("auto-plan:{record_id}");
    let hash = request_hash("plan.auto", &(record_id, view_key.to_owned()))?;
    let reason = format!("自动生成排期草稿：{} / {}", flow.name, range.name);
    sqlx::query(
        "UPDATE project_plans SET revision=$1,template_version=$2,updated_at=now()
         WHERE project_id=$3",
    )
    .bind(next_revision)
    .bind(loaded.row.template_version)
    .bind(project_id)
    .execute(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO plan_revisions(tenant_id,project_id,version,kind,snapshot,diff,reason,
           actor_membership_id,request_id,idempotency_key,request_hash,response)
         VALUES(current_tenant(),$1,$2,'change',$3,$4,$5,$6,$7,$8,$9,'{}'::jsonb)",
    )
    .bind(project_id)
    .bind(next_revision)
    .bind(&snapshot)
    .bind(&diff)
    .bind(&reason)
    .bind(member)
    .bind(request_id)
    .bind(&key)
    .bind(&hash)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
