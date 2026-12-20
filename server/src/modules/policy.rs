//! A flow owns the rules it started with, even when the project upgrades.
use super::{
    template::{ApprovalRule, TemplateDef},
    workflow::{FlowDef, NodeDef},
    *,
};
use std::sync::LazyLock;

#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Review,
    Build,
}

static LEGACY: LazyLock<TemplateDef> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../contracts/templates/development.json"
    ))
    .expect("bundled development template")
});

fn legacy_rules(key: &str) -> &'static [ApprovalRule] {
    LEGACY
        .views
        .iter()
        .find(|v| v.key == key)
        .and_then(|v| v.approval_rules.as_deref())
        .unwrap_or_default()
}

pub(super) fn freeze(flow: &FlowDef, def: &TemplateDef) -> Value {
    let mut definition = json!(flow);
    let rules: serde_json::Map<String, Value> = def
        .views
        .iter()
        .map(|v| {
            let rules = v
                .approval_rules
                .as_deref()
                .unwrap_or_else(|| legacy_rules(&v.key));
            (v.key.clone(), json!(rules))
        })
        .collect();
    definition["approval_rules"] = Value::Object(rules);
    definition
}

fn blockers(rules: &[ApprovalRule], node: &str, data: &Value) -> Vec<String> {
    rules
        .iter()
        .filter(|r| r.node.as_deref().is_none_or(|n| n == node))
        .filter_map(|rule| {
            let value = &data[&rule.field];
            let ok = if rule.one_of.is_empty() {
                match value {
                    Value::Null => false,
                    Value::String(s) => !s.trim().is_empty(),
                    Value::Array(a) => !a.is_empty(),
                    _ => true,
                }
            } else {
                rule.one_of.iter().any(|expected| match (expected, value) {
                    (Value::String(a), Value::String(b)) => a == b.trim(),
                    _ => expected == value,
                })
            };
            (!ok).then(|| rule.message.clone())
        })
        .collect()
}

pub(super) async fn approval_blockers(
    tx: &mut Tx,
    definition: &Value,
    project: Uuid,
    id: Uuid,
    node: &str,
) -> Result<Vec<String>> {
    let (key,data):(String,Value)=sqlx::query_as("SELECT view_key,data FROM records WHERE project_id=$1 AND id=$2 AND deleted_at IS NULL FOR UPDATE")
    .bind(project).bind(id).fetch_one(&mut **tx).await?;
    let Some(snapshot) = definition.get("approval_rules") else {
        return Ok(blockers(legacy_rules(&key), node, &data));
    };
    let rules: Vec<ApprovalRule> = serde_json::from_value(snapshot[&key].clone())
        .map_err(|_| Error::invalid("流程的审批规则快照无效"))?;
    Ok(blockers(&rules, node, &data))
}

pub(super) async fn evidence_blockers(
    tx: &mut Tx,
    node: &NodeDef,
    action: &str,
    project: Uuid,
    instance: Uuid,
) -> Result<Vec<String>> {
    // Keep the old mandatory gates for existing templates. A customized node
    // can add a gate, but cannot silently downgrade an existing one.
    let legacy = LEGACY
        .flows
        .iter()
        .flat_map(|f| &f.nodes)
        .find(|n| n.key == node.key)
        .and_then(|n| n.evidence);
    let mut gates = Vec::new();
    if let Some(e) = legacy {
        gates.push(e);
    }
    if let Some(e) = node.evidence
        && !gates.contains(&e)
    {
        gates.push(e);
    }
    let mut result = vec![];
    for gate in gates {
        match (gate, action) {
            (Evidence::Review, "approve") => {
                result.extend(evidence::hosted_flow_review_blockers(tx, project, instance).await?)
            }
            (Evidence::Build, "submit") => {
                result.extend(evidence::hosted_flow_build_blockers(tx, project, instance).await?)
            }
            _ => {}
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_snapshot() {
        let mut def = LEGACY.clone();
        let frozen = freeze(&def.flows[0], &def);
        let rules: Vec<ApprovalRule> =
            serde_json::from_value(frozen["approval_rules"]["contracts"].clone()).unwrap();
        assert!(blockers(&rules, "other", &json!({})).is_empty());
        assert_eq!(blockers(&rules, "contract_delivery", &json!({})).len(), 3);
        let v = def.views.iter_mut().find(|v| v.key == "contracts").unwrap();
        v.approval_rules = Some(vec![]);
        assert_ne!(
            freeze(&def.flows[0], &def)["approval_rules"],
            frozen["approval_rules"]
        );
    }
}
