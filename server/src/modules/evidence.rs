//! Immutable policy inputs and repository evidence queries.
use super::*;
#[derive(FromRow)]
struct FlowCodePolicy {
    repository_id: Uuid,
    full_name: String,
    target_branch: String,
    record_revisions: Value,
    required_approvals: i32,
    required_checks: Value,
}

/// Freeze the required repositories, target branches, record revisions and
/// review policy when a flow starts. Later association or rule changes cannot
/// silently rewrite the evidence requirements for an in-flight delivery.
pub(super) async fn snapshot_flow_code_policies(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
    record_ids: &[Uuid],
) -> Result<()> {
    if record_ids.is_empty() {
        return Ok(());
    }
    let revisions: Value = sqlx::query_scalar(
        "SELECT COALESCE(jsonb_object_agg(id::text,revision),'{}'::jsonb)
         FROM records WHERE tenant_id=current_tenant() AND project_id=$1 AND id=ANY($2)",
    )
    .bind(project_id)
    .bind(record_ids)
    .fetch_one(&mut **tx)
    .await?;
    let required: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT repository_id,target_branch FROM project_repositories
         WHERE tenant_id=current_tenant() AND project_id=$1
           AND status='active' AND require_hosted_evidence
         ORDER BY repository_id",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    for (repository_id, target_branch) in required {
        let rows: Vec<(String, Value)> = sqlx::query_as(
            "SELECT pattern,rules FROM ref_rules
             WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY created_at,id",
        )
        .bind(repository_id)
        .fetch_all(&mut **tx)
        .await?;
        let rules = rows
            .into_iter()
            .filter_map(|(pattern, value)| {
                serde_json::from_value::<crate::git::RuleSet>(value)
                    .ok()
                    .map(|rule| (pattern, rule))
            })
            .collect::<Vec<_>>();
        let effective = crate::git::effective_rules(&rules, &format!("refs/heads/{target_branch}"));
        sqlx::query(
            "INSERT INTO flow_code_policies(tenant_id,project_id,instance_id,repository_id,
               target_branch,record_revisions,required_approvals,required_checks,policy_version)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,1)",
        )
        .bind(project_id)
        .bind(instance_id)
        .bind(repository_id)
        .bind(target_branch)
        .bind(&revisions)
        .bind(effective.required_approvals.max(1))
        .bind(serde_json::to_value(effective.required_checks).unwrap_or_else(|_| json!([])))
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn flow_code_policies(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
) -> Result<Vec<FlowCodePolicy>> {
    Ok(sqlx::query_as(
        "SELECT f.repository_id,r.namespace||'/'||r.path full_name,f.target_branch,
           f.record_revisions,f.required_approvals,f.required_checks
         FROM flow_code_policies f JOIN repositories r
           ON r.tenant_id=f.tenant_id AND r.id=f.repository_id
         WHERE f.tenant_id=current_tenant() AND f.project_id=$1 AND f.instance_id=$2
         ORDER BY r.namespace,r.path",
    )
    .bind(project_id)
    .bind(instance_id)
    .fetch_all(&mut **tx)
    .await?)
}

async fn policy_link_blocker(
    tx: &mut Tx,
    project_id: Uuid,
    policy: &FlowCodePolicy,
) -> Result<Option<String>> {
    let current: Option<(String, bool)> = sqlx::query_as(
        "SELECT target_branch,require_hosted_evidence FROM project_repositories
         WHERE tenant_id=current_tenant() AND project_id=$1 AND repository_id=$2
           AND status='active'",
    )
    .bind(project_id)
    .bind(policy.repository_id)
    .fetch_optional(&mut **tx)
    .await?;
    Ok(match current {
        Some((branch, true)) if branch == policy.target_branch => None,
        Some(_) => Some(format!(
            "仓库 {} 的目标分支或托管证据策略已在流程启动后变化",
            policy.full_name
        )),
        None => Some(format!("仓库 {} 的必需关联已解除", policy.full_name)),
    })
}

async fn snapshot_revision_blockers(
    tx: &mut Tx,
    instance_id: Uuid,
    policy: &FlowCodePolicy,
) -> Result<Vec<String>> {
    let rows: Vec<(Uuid, i32)> = sqlx::query_as(
        "SELECT r.id,r.revision FROM instance_records ir JOIN records r
           ON r.tenant_id=ir.tenant_id AND r.project_id=ir.project_id AND r.id=ir.record_id
         WHERE ir.tenant_id=current_tenant() AND ir.instance_id=$1 AND ir.kind='input'
           AND r.deleted_at IS NULL",
    )
    .bind(instance_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut blockers = Vec::new();
    for (record_id, revision) in rows {
        if policy
            .record_revisions
            .get(record_id.to_string())
            .and_then(Value::as_i64)
            .is_some_and(|expected| expected != i64::from(revision))
        {
            blockers.push(format!(
                "仓库 {} 的证据基准记录 {record_id} 已变更，请重新发起交付流程",
                policy.full_name
            ));
        }
    }
    Ok(blockers)
}

/// Build-stage evidence for an in-flight flow. Both the preflight endpoint and
/// task submission use these same invariants: current record links, the frozen
/// target branch, the actual merged commit and a non-expired artifact digest.
pub(super) async fn hosted_flow_build_blockers(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
) -> Result<Vec<String>> {
    let policies = flow_code_policies(tx, project_id, instance_id).await?;
    if policies.is_empty() {
        let required: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project_repositories
             WHERE tenant_id=current_tenant() AND project_id=$1
               AND status='active' AND require_hosted_evidence)",
        )
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
        return Ok(required
            .then(|| "流程缺少托管证据政策快照，请重新发起流程".to_owned())
            .into_iter()
            .collect());
    }
    let mut blockers = Vec::new();
    for policy in policies {
        if let Some(blocker) = policy_link_blocker(tx, project_id, &policy).await? {
            blockers.push(blocker);
            continue;
        }
        blockers.extend(snapshot_revision_blockers(tx, instance_id, &policy).await?);
        let merged: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM instance_records ir
               JOIN records rec ON rec.tenant_id=ir.tenant_id AND rec.project_id=ir.project_id
                 AND rec.id=ir.record_id AND rec.revision=ir.record_revision
               JOIN record_code_links l ON l.tenant_id=ir.tenant_id AND l.project_id=ir.project_id
                 AND l.record_id=ir.record_id AND l.record_revision=rec.revision
               JOIN pull_requests p ON p.tenant_id=l.tenant_id
                 AND p.repository_id=l.repository_id AND p.number::text=l.reference
               WHERE ir.tenant_id=current_tenant() AND ir.project_id=$1 AND ir.instance_id=$2
                 AND l.repository_id=$3 AND l.kind='pull_request'
                 AND p.state='merged' AND p.target_branch=$4 AND p.merged_oid IS NOT NULL
             )",
        )
        .bind(project_id)
        .bind(instance_id)
        .bind(policy.repository_id)
        .bind(&policy.target_branch)
        .fetch_one(&mut **tx)
        .await?;
        if !merged {
            blockers.push(format!(
                "仓库 {} 缺少目标分支 {} 上已合并且关联当前记录版本的合并请求",
                policy.full_name, policy.target_branch
            ));
            continue;
        }
        let built: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM instance_records ir
               JOIN records rec ON rec.tenant_id=ir.tenant_id AND rec.project_id=ir.project_id
                 AND rec.id=ir.record_id AND rec.revision=ir.record_revision
               JOIN record_code_links lb ON lb.tenant_id=ir.tenant_id AND lb.project_id=ir.project_id
                 AND lb.record_id=ir.record_id AND lb.record_revision=rec.revision
               JOIN pipeline_runs run ON run.tenant_id=lb.tenant_id
                 AND run.repository_id=lb.repository_id AND run.id::text=lb.reference
               JOIN pull_requests p ON p.tenant_id=run.tenant_id AND p.repository_id=run.repository_id
                 AND p.state='merged' AND p.target_branch=$4 AND p.merged_oid=run.commit_oid
               WHERE ir.tenant_id=current_tenant() AND ir.project_id=$1 AND ir.instance_id=$2
                 AND lb.repository_id=$3 AND lb.kind='build' AND run.status='success'
                 AND EXISTS(
                   SELECT 1 FROM instance_records irp
                   JOIN records recp ON recp.tenant_id=irp.tenant_id AND recp.project_id=irp.project_id
                     AND recp.id=irp.record_id AND recp.revision=irp.record_revision
                   JOIN record_code_links lp ON lp.tenant_id=irp.tenant_id AND lp.project_id=irp.project_id
                     AND lp.record_id=irp.record_id AND lp.record_revision=recp.revision
                   WHERE irp.tenant_id=run.tenant_id AND irp.project_id=$1 AND irp.instance_id=$2
                     AND lp.repository_id=$3 AND lp.kind='pull_request'
                     AND lp.reference=p.number::text
                 )
                 AND EXISTS(SELECT 1 FROM pipeline_artifacts a
                   WHERE a.tenant_id=run.tenant_id AND a.repository_id=run.repository_id
                     AND a.run_id=run.id AND a.sha256<>''
                     AND (a.expires_at IS NULL OR a.expires_at>now()))
             )",
        )
        .bind(project_id)
        .bind(instance_id)
        .bind(policy.repository_id)
        .bind(&policy.target_branch)
        .fetch_one(&mut **tx)
        .await?;
        if !built {
            blockers.push(format!(
                "仓库 {} 缺少针对合并提交且包含有效制品摘要的成功构建",
                policy.full_name
            ));
        }
    }
    Ok(blockers)
}

/// Review-stage evidence deliberately does not require an early merge. It does
/// require the current head's review round, independent approval and checks.
pub(super) async fn hosted_flow_review_blockers(
    tx: &mut Tx,
    project_id: Uuid,
    instance_id: Uuid,
) -> Result<Vec<String>> {
    let policies = flow_code_policies(tx, project_id, instance_id).await?;
    if policies.is_empty() {
        let required: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM project_repositories
             WHERE tenant_id=current_tenant() AND project_id=$1
               AND status='active' AND require_hosted_evidence)",
        )
        .bind(project_id)
        .fetch_one(&mut **tx)
        .await?;
        return Ok(required
            .then(|| "流程缺少托管证据政策快照，请重新发起流程".to_owned())
            .into_iter()
            .collect());
    }
    fn required_checks(value: &Value) -> Vec<&str> {
        value
            .as_array()
            .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default()
    }
    let mut blockers = Vec::new();
    for policy in policies {
        if let Some(blocker) = policy_link_blocker(tx, project_id, &policy).await? {
            blockers.push(blocker);
            continue;
        }
        blockers.extend(snapshot_revision_blockers(tx, instance_id, &policy).await?);
        type ReviewCandidate = (i32, Uuid, String, String, Option<String>, String, Uuid);
        let pulls: Vec<ReviewCandidate> = sqlx::query_as(
            "SELECT p.number,p.id,p.state,p.head_oid,p.merged_oid,l.oid,p.author_membership_id
             FROM instance_records ir
             JOIN records rec ON rec.tenant_id=ir.tenant_id AND rec.project_id=ir.project_id
               AND rec.id=ir.record_id AND rec.revision=ir.record_revision
             JOIN record_code_links l ON l.tenant_id=ir.tenant_id AND l.project_id=ir.project_id
               AND l.record_id=ir.record_id AND l.record_revision=rec.revision
             JOIN pull_requests p ON p.tenant_id=l.tenant_id
               AND p.repository_id=l.repository_id AND p.number::text=l.reference
             WHERE ir.tenant_id=current_tenant() AND ir.project_id=$1 AND ir.instance_id=$2
               AND l.repository_id=$3 AND l.kind='pull_request'
               AND p.target_branch=$4 AND p.state IN ('open','merged')
             ORDER BY p.updated_at DESC,p.number DESC",
        )
        .bind(project_id)
        .bind(instance_id)
        .bind(policy.repository_id)
        .bind(&policy.target_branch)
        .fetch_all(&mut **tx)
        .await?;
        if pulls.is_empty() {
            blockers.push(format!(
                "仓库 {} 缺少目标分支 {} 且关联当前记录版本的合并请求",
                policy.full_name, policy.target_branch
            ));
            continue;
        }
        let mut accepted = false;
        let mut reasons = Vec::new();
        for (number, pull_id, state, head_oid, merged_oid, linked_oid, author) in pulls {
            let expected_oid = if state == "merged" {
                merged_oid.as_deref().unwrap_or(&head_oid)
            } else {
                &head_oid
            };
            if linked_oid.is_empty() || (linked_oid != head_oid && linked_oid != expected_oid) {
                reasons.push(format!("合并请求 #{number} 的关联提交已过期，需重新关联"));
                continue;
            }
            let round: Option<Uuid> = sqlx::query_scalar(
                "SELECT id FROM review_rounds
                 WHERE tenant_id=current_tenant() AND pull_request_id=$1
                   AND head_oid=$2 ORDER BY round DESC LIMIT 1",
            )
            .bind(pull_id)
            .bind(&head_oid)
            .fetch_optional(&mut **tx)
            .await?;
            let Some(round_id) = round else {
                reasons.push(format!("合并请求 #{number} 缺少当前提交的评审轮次"));
                continue;
            };
            let (approvals, changes): (i64, bool) = sqlx::query_as(
                "WITH latest AS (
                   SELECT DISTINCT ON (reviewer_membership_id) reviewer_membership_id,verdict
                   FROM pull_request_reviews
                   WHERE tenant_id=current_tenant() AND pull_request_id=$1 AND round_id=$2
                     AND verdict IN ('approve','request_changes')
                   ORDER BY reviewer_membership_id,created_at DESC,id DESC
                 ) SELECT count(*) FILTER(WHERE verdict='approve'),
                     COALESCE(bool_or(verdict='request_changes'),false)
                   FROM latest WHERE reviewer_membership_id<>$3",
            )
            .bind(pull_id)
            .bind(round_id)
            .bind(author)
            .fetch_one(&mut **tx)
            .await?;
            if changes || approvals < i64::from(policy.required_approvals) {
                reasons.push(format!(
                    "合并请求 #{number} 当前提交需 {} 个独立批准，当前 {approvals} 个{}",
                    policy.required_approvals,
                    if changes {
                        "，且存在要求修改"
                    } else {
                        ""
                    }
                ));
                continue;
            }
            let unresolved: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM review_comments
                 WHERE tenant_id=current_tenant() AND pull_request_id=$1
                   AND blocking AND resolved_at IS NULL",
            )
            .bind(pull_id)
            .fetch_one(&mut **tx)
            .await?;
            if unresolved > 0 {
                reasons.push(format!(
                    "合并请求 #{number} 仍有 {unresolved} 条阻塞意见未解决"
                ));
                continue;
            }
            let mut checks_ok = true;
            for name in required_checks(&policy.required_checks) {
                let passed: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM check_runs c
                     WHERE c.tenant_id=current_tenant() AND c.repository_id=$1
                       AND c.head_oid=$2 AND c.name=$3 AND c.status='completed'
                       AND c.conclusion='success'
                       AND c.created_at=(SELECT max(created_at) FROM check_runs latest
                         WHERE latest.tenant_id=c.tenant_id AND latest.repository_id=c.repository_id
                           AND latest.head_oid=c.head_oid AND latest.name=c.name))",
                )
                .bind(policy.repository_id)
                .bind(&head_oid)
                .bind(name)
                .fetch_one(&mut **tx)
                .await?;
                if !passed {
                    reasons.push(format!("合并请求 #{number} 的必需检查「{name}」未通过"));
                    checks_ok = false;
                }
            }
            if checks_ok {
                accepted = true;
                break;
            }
        }
        if !accepted {
            if reasons.is_empty() {
                reasons.push("没有满足当前版本评审与检查要求的合并请求".to_owned());
            }
            blockers.extend(
                reasons
                    .into_iter()
                    .map(|reason| format!("仓库 {}：{reason}", policy.full_name)),
            );
        }
    }
    Ok(blockers)
}

/// Live build evidence used by the standalone preflight endpoint.
pub(super) async fn hosted_code_evidence_blockers(
    tx: &mut Tx,
    project_id: Uuid,
    record_id: Uuid,
) -> Result<Vec<String>> {
    let required: Vec<(Uuid, String, String)> = sqlx::query_as(
        "SELECT pr.repository_id,r.namespace||'/'||r.path,pr.target_branch
         FROM project_repositories pr
         JOIN repositories r ON r.tenant_id=pr.tenant_id AND r.id=pr.repository_id
         WHERE pr.tenant_id=current_tenant() AND pr.project_id=$1
           AND pr.status='active' AND pr.require_hosted_evidence
         ORDER BY r.namespace,r.path",
    )
    .bind(project_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut blockers = Vec::new();
    for (repository_id, full_name, target_branch) in required {
        let merged: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM record_code_links l
               JOIN records rec ON rec.tenant_id=l.tenant_id AND rec.project_id=l.project_id
                 AND rec.id=l.record_id AND rec.revision=l.record_revision
               JOIN pull_requests p ON p.tenant_id=l.tenant_id
                 AND p.repository_id=l.repository_id AND p.number::text=l.reference
               WHERE l.tenant_id=current_tenant() AND l.project_id=$1
                 AND l.record_id=$2 AND l.repository_id=$3
                 AND l.kind='pull_request' AND p.state='merged' AND p.target_branch=$4
             )",
        )
        .bind(project_id)
        .bind(record_id)
        .bind(repository_id)
        .bind(&target_branch)
        .fetch_one(&mut **tx)
        .await?;
        if !merged {
            blockers.push(format!(
                "仓库 {full_name} 缺少目标分支 {target_branch} 上已合并的合并请求"
            ));
            continue;
        }
        let built: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM record_code_links lb
               JOIN records rec ON rec.tenant_id=lb.tenant_id AND rec.project_id=lb.project_id
                 AND rec.id=lb.record_id AND rec.revision=lb.record_revision
               JOIN pipeline_runs run ON run.tenant_id=lb.tenant_id
                 AND run.repository_id=lb.repository_id AND run.id::text=lb.reference
               WHERE lb.tenant_id=current_tenant() AND lb.project_id=$1
                 AND lb.record_id=$2 AND lb.repository_id=$3
                 AND lb.kind='build' AND run.status='success'
                 AND EXISTS(
                   SELECT 1 FROM record_code_links lp
                   JOIN pull_requests p ON p.tenant_id=lp.tenant_id
                     AND p.repository_id=lp.repository_id AND p.number::text=lp.reference
                   WHERE lp.tenant_id=current_tenant() AND lp.project_id=$1
                     AND lp.record_id=$2 AND lp.repository_id=$3
                     AND lp.kind='pull_request' AND p.state='merged'
                     AND p.target_branch=$4 AND p.merged_oid=run.commit_oid
                 )
                 AND EXISTS(SELECT 1 FROM pipeline_artifacts a
                   WHERE a.tenant_id=run.tenant_id AND a.repository_id=run.repository_id
                     AND a.run_id=run.id AND a.sha256<>''
                     AND (a.expires_at IS NULL OR a.expires_at>now()))
             )",
        )
        .bind(project_id)
        .bind(record_id)
        .bind(repository_id)
        .bind(target_branch)
        .fetch_one(&mut **tx)
        .await?;
        if !built {
            blockers.push(format!(
                "仓库 {full_name} 缺少针对合并提交且包含有效制品摘要的成功构建"
            ));
        }
    }
    Ok(blockers)
}
