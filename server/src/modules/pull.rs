use super::issue::normalize_labels;
use super::repository::{RepoAccess, field_error, git_internal, load_repo, repo_not_found};
use super::*;
use crate::git::{self, RuleSet};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::path::Path as FsPath;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(pulls, pull_create))
        .routes(routes!(pull_get, pull_patch))
        .routes(routes!(pull_diff))
        .routes(routes!(pull_file_view))
        .routes(routes!(pull_close))
        .routes(routes!(pull_reopen))
        .routes(routes!(pull_refresh))
        .routes(routes!(pull_review_create))
        .routes(routes!(pull_comment_create))
        .routes(routes!(pull_comment_resolve))
        .routes(routes!(pull_merge))
        .routes(routes!(pull_auto_merge))
        .routes(routes!(checks, check_create))
}

const PULL_SELECT: &str =
    "SELECT p.id,p.repository_id,p.number,p.title,p.body,p.author_membership_id,
    p.source_repository_id,p.source_branch,p.target_branch,p.state,p.draft,
    p.base_oid,p.head_oid,p.merge_base_oid,p.merged_oid,p.merge_method,p.merged_by,
    p.merged_at,p.closed_at,p.closed_by,p.labels,p.files_changed,p.additions,p.deletions,
    p.auto_merge,p.auto_merge_method,p.auto_merge_delete_source,p.auto_merge_message,
    p.auto_merge_requested_by,p.auto_merge_requested_at,p.auto_merge_error,
    p.created_at,p.updated_at,am.name author_name,au.username author_username
  FROM pull_requests p
  JOIN memberships am ON am.id=p.author_membership_id
  JOIN users au ON au.id=am.user_id";

#[derive(FromRow, Clone)]
struct PullRow {
    id: Uuid,
    repository_id: Uuid,
    number: i32,
    title: String,
    body: String,
    author_membership_id: Uuid,
    source_repository_id: Uuid,
    source_branch: String,
    target_branch: String,
    state: String,
    draft: bool,
    base_oid: String,
    head_oid: String,
    merge_base_oid: Option<String>,
    merged_oid: Option<String>,
    merge_method: Option<String>,
    merged_by: Option<Uuid>,
    merged_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    closed_by: Option<Uuid>,
    labels: Vec<String>,
    files_changed: i32,
    additions: i32,
    deletions: i32,
    auto_merge: bool,
    auto_merge_method: Option<String>,
    auto_merge_delete_source: bool,
    auto_merge_message: String,
    auto_merge_requested_by: Option<Uuid>,
    auto_merge_requested_at: Option<DateTime<Utc>>,
    auto_merge_error: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    author_name: String,
    author_username: String,
}

async fn load_pull(tx: &mut Tx, repo_id: Uuid, number: i32) -> Result<Option<PullRow>> {
    Ok(sqlx::query_as(&format!(
        "{PULL_SELECT} WHERE p.tenant_id=current_tenant() AND p.repository_id=$1 AND p.number=$2"
    ))
    .bind(repo_id)
    .bind(number)
    .fetch_optional(&mut **tx)
    .await?)
}

fn review_rank(access: &RepoAccess) -> u8 {
    access.role.as_deref().map(git::role_rank).unwrap_or(0)
}

fn method_allowed(rule: &RuleSet, method: &str) -> bool {
    if !matches!(method, "merge" | "squash" | "rebase") {
        return false;
    }
    rule.allowed_merge_methods.is_empty()
        || rule
            .allowed_merge_methods
            .iter()
            .any(|value| value == method)
}

async fn record_event(
    tx: &mut Tx,
    repo_id: Uuid,
    kind: &str,
    actor: Uuid,
    payload: Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,actor_membership_id,payload)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)
         ON CONFLICT(tenant_id,repository_id,event_key) DO NOTHING",
    )
    .bind(repo_id)
    .bind(if kind == "pull_request.merged" {
        format!("{kind}:{}", payload.get("operation_id").and_then(Value::as_str).unwrap_or("missing"))
    } else {
        format!("{kind}:{}", Uuid::new_v4())
    })
    .bind(kind)
    .bind(actor)
    .bind(payload)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn current_round(tx: &mut Tx, pr_id: Uuid) -> Result<Option<(Uuid, i32)>> {
    Ok(sqlx::query_as(
        "SELECT id,round FROM review_rounds
         WHERE tenant_id=current_tenant() AND pull_request_id=$1
         ORDER BY round DESC LIMIT 1",
    )
    .bind(pr_id)
    .fetch_optional(&mut **tx)
    .await?)
}

async fn next_round(tx: &mut Tx, pr_id: Uuid) -> Result<i32> {
    Ok(sqlx::query_scalar(
        "SELECT COALESCE(max(round),0)+1 FROM review_rounds
         WHERE tenant_id=current_tenant() AND pull_request_id=$1",
    )
    .bind(pr_id)
    .fetch_one(&mut **tx)
    .await?)
}

#[allow(clippy::too_many_arguments)]
async fn insert_round(
    tx: &mut Tx,
    repo_id: Uuid,
    pr_id: Uuid,
    round: i32,
    head_oid: &str,
    base_oid: &str,
    merge_base_oid: Option<&str>,
    actor: Uuid,
) -> Result<Uuid> {
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO review_rounds(tenant_id,repository_id,pull_request_id,round,
           head_oid,base_oid,merge_base_oid,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(repo_id)
    .bind(pr_id)
    .bind(round)
    .bind(head_oid)
    .bind(base_oid)
    .bind(merge_base_oid)
    .bind(actor)
    .fetch_one(&mut **tx)
    .await?;
    Ok(id)
}

async fn review_state(
    tx: &mut Tx,
    pr_id: Uuid,
    round_id: Uuid,
    author: Uuid,
) -> Result<(i64, bool, Vec<Uuid>)> {
    let rows: Vec<(Uuid, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (reviewer_membership_id) reviewer_membership_id,verdict
         FROM pull_request_reviews
         WHERE tenant_id=current_tenant() AND pull_request_id=$1 AND round_id=$2
           AND verdict IN ('approve','request_changes')
         ORDER BY reviewer_membership_id,created_at DESC,id DESC",
    )
    .bind(pr_id)
    .bind(round_id)
    .fetch_all(&mut **tx)
    .await?;
    let mut approvals = 0_i64;
    let mut changes_requested = false;
    let mut approvers = Vec::new();
    for (reviewer, verdict) in rows {
        if reviewer == author {
            continue;
        }
        if verdict == "approve" {
            approvals += 1;
            approvers.push(reviewer);
        } else {
            changes_requested = true;
        }
    }
    Ok((approvals, changes_requested, approvers))
}

fn closing_numbers(body: &str) -> Vec<i32> {
    let tokens: Vec<&str> = body.split_whitespace().collect();
    let mut numbers = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let word = tokens[index]
            .trim_matches(|c: char| !c.is_ascii_alphanumeric())
            .to_ascii_lowercase();
        if matches!(
            word.as_str(),
            "close"
                | "closes"
                | "closed"
                | "fix"
                | "fixes"
                | "fixed"
                | "resolve"
                | "resolves"
                | "resolved"
        ) && let Some(next) = tokens.get(index + 1)
        {
            let token = next.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '#');
            if let Some(number) = token.strip_prefix('#')
                && let Ok(number) = number.parse::<i32>()
                && number > 0
                && !numbers.contains(&number)
            {
                numbers.push(number);
            }
            index += 2;
            continue;
        }
        index += 1;
    }
    numbers
}

async fn sync_closing_links(tx: &mut Tx, repo_id: Uuid, pr_id: Uuid, body: &str) -> Result<()> {
    sqlx::query(
        "DELETE FROM pull_request_issues
         WHERE tenant_id=current_tenant() AND pull_request_id=$1",
    )
    .bind(pr_id)
    .execute(&mut **tx)
    .await?;
    for number in closing_numbers(body) {
        let issue: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM issues
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
        )
        .bind(repo_id)
        .bind(number)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(issue) = issue {
            sqlx::query(
                "INSERT INTO pull_request_issues(tenant_id,repository_id,pull_request_id,issue_id,closing)
                 VALUES(current_tenant(),$1,$2,$3,true)
                 ON CONFLICT(tenant_id,pull_request_id,issue_id) DO UPDATE SET closing=true",
            )
            .bind(repo_id)
            .bind(pr_id)
            .bind(issue)
            .execute(&mut **tx)
            .await?;
        }
    }
    Ok(())
}

async fn resolve_member(tx: &mut Tx, value: &str) -> Result<Option<Uuid>> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let id: Option<Uuid> = if let Ok(uuid) = Uuid::parse_str(value) {
        sqlx::query_scalar("SELECT id FROM memberships WHERE id=$1 AND active")
            .bind(uuid)
            .fetch_optional(&mut **tx)
            .await?
    } else {
        sqlx::query_scalar(
            "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
             WHERE u.username=$1 AND m.active",
        )
        .bind(value)
        .fetch_optional(&mut **tx)
        .await?
    };
    Ok(id)
}

async fn add_reviewers(
    tx: &mut Tx,
    repo_id: Uuid,
    pr_id: Uuid,
    reviewers: &[Uuid],
    requester: Uuid,
) -> Result<()> {
    for reviewer in reviewers {
        sqlx::query(
            "INSERT INTO pull_request_reviewers(tenant_id,repository_id,pull_request_id,
               membership_id,requested_by)
             VALUES(current_tenant(),$1,$2,$3,$4)
             ON CONFLICT(tenant_id,pull_request_id,membership_id) DO NOTHING",
        )
        .bind(repo_id)
        .bind(pr_id)
        .bind(reviewer)
        .bind(requester)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

#[derive(Clone)]
struct CodeownerRule {
    pattern: String,
    owners: Vec<String>,
}

fn parse_codeowners(text: &str) -> Vec<CodeownerRule> {
    let mut rules = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(pattern) = parts.next() else {
            continue;
        };
        let owners: Vec<String> = parts
            .filter_map(|owner| {
                let owner = owner.trim_start_matches('@');
                if owner.is_empty() || owner.contains('/') {
                    None
                } else {
                    Some(owner.to_owned())
                }
            })
            .collect();
        if !pattern.starts_with('!') && !owners.is_empty() {
            rules.push(CodeownerRule {
                pattern: pattern.to_owned(),
                owners,
            });
        }
    }
    rules
}

fn codeowners_match(pattern: &str, path: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern.starts_with('!') {
        return false;
    }
    let directory = pattern.ends_with('/');
    let pattern = pattern.trim_end_matches('/');
    let anchored = pattern.starts_with('/');
    let pattern = pattern.trim_start_matches('/');
    if directory {
        git::glob_match(&format!("{pattern}/**"), path)
            || git::glob_match(&format!("**/{pattern}/**"), path)
    } else if pattern.contains('/') {
        git::glob_match(pattern, path)
            || (!anchored && git::glob_match(&format!("**/{pattern}"), path))
    } else {
        let base = path.rsplit('/').next().unwrap_or(path);
        git::glob_match(pattern, base) || git::glob_match(pattern, path)
    }
}

fn codeowners_for_path(rules: &[CodeownerRule], path: &str) -> Vec<String> {
    let mut owners = Vec::new();
    for rule in rules {
        if codeowners_match(&rule.pattern, path) {
            owners = rule.owners.clone();
        }
    }
    owners
}

async fn read_codeowners(dir: &FsPath, commit: &str) -> Vec<CodeownerRule> {
    for path in ["CODEOWNERS", ".github/CODEOWNERS", "docs/CODEOWNERS"] {
        let spec = format!("{commit}:{path}");
        if let Ok(Some(bytes)) = git::git_maybe(dir, &["show", &spec]).await {
            let text = String::from_utf8_lossy(&bytes);
            let rules = parse_codeowners(&text);
            if !rules.is_empty() {
                return rules;
            }
        }
    }
    Vec::new()
}

async fn changed_paths(dir: &FsPath, from: &str, head: &str) -> Vec<String> {
    match git::git_text(dir, &["diff", "--name-only", from, head]).await {
        Ok(text) => text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
        Err(_) => Vec::new(),
    }
}

async fn merge_tree(
    dir: &FsPath,
    base: &str,
    head: &str,
) -> std::result::Result<Option<String>, String> {
    let output = git::git(dir, &["merge-tree", "--write-tree", base, head], None, &[]).await?;
    if !output.status.success() {
        return Ok(None);
    }
    let first = String::from_utf8_lossy(&output.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_owned();
    if git::valid_oid(&first) {
        Ok(Some(first))
    } else {
        Ok(None)
    }
}

async fn diff_stats(
    dir: &FsPath,
    base: &str,
    head: &str,
    merge_base: Option<&str>,
) -> std::result::Result<(i32, i32, i32), String> {
    let from = merge_base.unwrap_or(base);
    let text = git::git_text(dir, &["diff", "--numstat", from, head]).await?;
    let mut files = 0_i32;
    let mut additions = 0_i32;
    let mut deletions = 0_i32;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let mut parts = line.split('\t');
        let add = parts.next().and_then(|value| value.parse::<i32>().ok());
        let delete = parts.next().and_then(|value| value.parse::<i32>().ok());
        if parts.next().is_none() {
            continue;
        }
        files += 1;
        additions += add.unwrap_or(0);
        deletions += delete.unwrap_or(0);
    }
    Ok((files, additions, deletions))
}

fn request_hash<T: Serialize>(value: &T) -> String {
    let bytes = serde_json::to_vec(value).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn idempotency_key(headers: &HeaderMap) -> Result<Option<String>> {
    let Some(value) = headers.get("Idempotency-Key") else {
        return Ok(None);
    };
    let value = value
        .to_str()
        .map_err(|_| field_error("Idempotency-Key", "幂等键不合法"))?
        .trim();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > 200 {
        return Err(field_error("Idempotency-Key", "幂等键不能超过 200 个字符"));
    }
    Ok(Some(value.to_owned()))
}

async fn idempotent_replay(
    tx: &mut Tx,
    member: Uuid,
    scope: &str,
    key: &str,
    hash: &str,
) -> Result<Option<Value>> {
    let row: Option<(String, Value)> = sqlx::query_as(
        "SELECT request_hash,response FROM repository_idempotency
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND scope=$2 AND key=$3",
    )
    .bind(member)
    .bind(scope)
    .bind(key)
    .fetch_optional(&mut **tx)
    .await?;
    match row {
        Some((stored, response)) if stored == hash => Ok(Some(response)),
        Some(_) => Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "幂等键已用于不同的请求",
        )),
        None => Ok(None),
    }
}

async fn save_idempotent(
    tx: &mut Tx,
    member: Uuid,
    scope: &str,
    key: &str,
    hash: &str,
    response: &Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO repository_idempotency(tenant_id,membership_id,scope,key,request_hash,response)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)
         ON CONFLICT(tenant_id,membership_id,scope,key) DO NOTHING",
    )
    .bind(member)
    .bind(scope)
    .bind(key)
    .bind(hash)
    .bind(response)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Serialize, ToSchema)]
struct PullSummary {
    id: Uuid,
    number: i32,
    title: String,
    state: String,
    draft: bool,
    author_name: String,
    author_username: String,
    source_repository_id: Uuid,
    source_branch: String,
    target_branch: String,
    labels: Vec<String>,
    base_oid: String,
    head_oid: String,
    merge_base_oid: Option<String>,
    merged_oid: Option<String>,
    merge_method: Option<String>,
    merged_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    files_changed: i32,
    additions: i32,
    deletions: i32,
    auto_merge: bool,
    auto_merge_method: Option<String>,
    auto_merge_error: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

fn summary(row: &PullRow) -> PullSummary {
    PullSummary {
        id: row.id,
        number: row.number,
        title: row.title.clone(),
        state: row.state.clone(),
        draft: row.draft,
        author_name: row.author_name.clone(),
        author_username: row.author_username.clone(),
        source_repository_id: row.source_repository_id,
        source_branch: row.source_branch.clone(),
        target_branch: row.target_branch.clone(),
        labels: row.labels.clone(),
        base_oid: row.base_oid.clone(),
        head_oid: row.head_oid.clone(),
        merge_base_oid: row.merge_base_oid.clone(),
        merged_oid: row.merged_oid.clone(),
        merge_method: row.merge_method.clone(),
        merged_at: row.merged_at,
        closed_at: row.closed_at,
        files_changed: row.files_changed,
        additions: row.additions,
        deletions: row.deletions,
        auto_merge: row.auto_merge,
        auto_merge_method: row.auto_merge_method.clone(),
        auto_merge_error: row.auto_merge_error.clone(),
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

#[derive(Serialize, ToSchema)]
struct Blocker {
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<String>,
}

fn blocker(code: &str, message: impl Into<String>) -> Blocker {
    Blocker {
        code: code.to_owned(),
        message: message.into(),
        owner: None,
        action: None,
    }
}

async fn collect_blockers(
    git_root: &FsPath,
    tx: &mut Tx,
    access: &RepoAccess,
    pr: &PullRow,
    method: Option<&str>,
) -> Result<Vec<Blocker>> {
    let mut blockers = Vec::new();
    if pr.draft {
        blockers.push(blocker("draft", "草稿合并请求不能合并"));
    }
    if access.row.archived {
        blockers.push(blocker("archived", "仓库已归档，停止合并"));
    }
    if access.row.mirror_read_only {
        blockers.push(blocker("mirror_read_only", "镜像仓库本地只读，停止合并"));
    }
    let dir = git::repo_git_dir(git_root, access.row.tenant_id, pr.repository_id);
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let source_ref = format!("refs/heads/{}", pr.source_branch);
    let target_ref = format!("refs/heads/{}", pr.target_branch);
    let source_oid = if pr.source_repository_id == pr.repository_id {
        refs.get(&source_ref).cloned()
    } else {
        let source_dir = git::repo_git_dir(git_root, access.row.tenant_id, pr.source_repository_id);
        let source_refs = git::all_refs(&source_dir)
            .await
            .map_err(|_| git_internal())?;
        source_refs.get(&source_ref).cloned()
    };
    let target_oid = refs.get(&target_ref).cloned();
    if source_oid.is_none() {
        blockers.push(blocker("source_missing", "源分支不存在或已删除"));
    }
    if target_oid.is_none() {
        blockers.push(blocker("target_missing", "目标分支不存在"));
    }
    if let Some(oid) = &source_oid
        && oid != &pr.head_oid
    {
        blockers.push(blocker("source_changed", "源分支已更新，需重新评审"));
    }
    if let Some(oid) = &target_oid
        && oid != &pr.base_oid
    {
        blockers.push(blocker("target_changed", "目标分支已前进，请刷新合并请求"));
    }
    let rule = git::effective_rules(&access.rules, &target_ref);
    if let Some(method) = method {
        if !matches!(method, "merge" | "squash" | "rebase") {
            blockers.push(blocker(
                "merge_method",
                "合并方式只能是 merge、squash 或 rebase",
            ));
        } else if !method_allowed(&rule, method) {
            blockers.push(blocker("merge_method", "保护规则不允许当前合并方式"));
        }
        if rule.linear_history && method == "merge" {
            blockers.push(blocker(
                "linear_history",
                "保护规则要求线性历史，不能使用合并提交",
            ));
        }
    }
    if rule.require_signatures {
        blockers.push(blocker(
            "signatures",
            "保护规则要求签名提交，当前尚未验证签名",
        ));
    }
    if source_oid.is_some() && target_oid.is_some() {
        let already_merged = pr.head_oid == pr.base_oid
            || git::git_maybe(
                &dir,
                &["merge-base", "--is-ancestor", &pr.head_oid, &pr.base_oid],
            )
            .await
            .map(|value| value.is_some())
            .unwrap_or(false);
        if already_merged {
            blockers.push(blocker("no_changes", "源分支没有可合并的新提交"));
        }
        match merge_tree(&dir, &pr.base_oid, &pr.head_oid).await {
            Ok(Some(_)) => {}
            _ => blockers.push(blocker("merge_conflict", "存在未解决的合并冲突")),
        }
    }
    if let Some((round_id, _)) = current_round(tx, pr.id).await? {
        let (approvals, changes_requested, approvers) =
            review_state(tx, pr.id, round_id, pr.author_membership_id).await?;
        if changes_requested {
            blockers.push(blocker("changes_requested", "有评审人要求修改"));
        }
        let required = rule.required_approvals.max(0) as i64;
        if approvals < required {
            blockers.push(blocker(
                "required_approvals",
                format!("需要 {required} 个批准，当前 {approvals} 个"),
            ));
        }
        if rule.require_codeowners {
            let owners = read_codeowners(&dir, &pr.base_oid).await;
            if owners.is_empty() {
                blockers.push(blocker(
                    "codeowners_missing",
                    "保护规则要求代码负责人批准，但仓库未配置 CODEOWNERS",
                ));
            } else {
                let from = pr.merge_base_oid.as_deref().unwrap_or(&pr.base_oid);
                let paths = changed_paths(&dir, from, &pr.head_oid).await;
                let mut missing = Vec::new();
                for path in paths {
                    let path_owners = codeowners_for_path(&owners, &path);
                    if path_owners.is_empty() {
                        continue;
                    }
                    let approved: bool = sqlx::query_scalar(
                        "SELECT EXISTS(
                           SELECT 1 FROM memberships m JOIN users u ON u.id=m.user_id
                           WHERE u.username = ANY($1) AND m.id = ANY($2))",
                    )
                    .bind(&path_owners)
                    .bind(&approvers)
                    .fetch_one(&mut **tx)
                    .await?;
                    if !approved {
                        missing.push(format!("{path}（{}）", path_owners.join("、")));
                    }
                }
                if !missing.is_empty() {
                    blockers.push(Blocker {
                        code: "codeowners".to_owned(),
                        message: format!("代码负责人尚未批准：{}", missing.join("；")),
                        owner: Some(missing.join("；")),
                        action: Some("review".to_owned()),
                    });
                }
            }
        }
    } else {
        blockers.push(blocker("review_round_missing", "合并请求缺少评审轮次"));
    }
    let unresolved: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM review_comments
         WHERE tenant_id=current_tenant() AND pull_request_id=$1
           AND blocking AND resolved_at IS NULL",
    )
    .bind(pr.id)
    .fetch_one(&mut **tx)
    .await?;
    if unresolved > 0 {
        blockers.push(blocker(
            "unresolved_comments",
            format!("还有 {unresolved} 条阻塞意见未解决"),
        ));
    }
    for name in &rule.required_checks {
        let latest: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT status,conclusion FROM check_runs
             WHERE tenant_id=current_tenant() AND repository_id=$1
               AND head_oid=$2 AND name=$3
             ORDER BY created_at DESC,id DESC LIMIT 1",
        )
        .bind(pr.repository_id)
        .bind(&pr.head_oid)
        .bind(name)
        .fetch_optional(&mut **tx)
        .await?;
        match latest {
            None => blockers.push(Blocker {
                code: "check_missing".to_owned(),
                message: format!("必需检查「{name}」缺失"),
                owner: None,
                action: Some("checks".to_owned()),
            }),
            Some((status, conclusion))
                if status != "completed" || conclusion.as_deref() != Some("success") =>
            {
                blockers.push(Blocker {
                    code: "check_failed".to_owned(),
                    message: format!("必需检查「{name}」未通过"),
                    owner: None,
                    action: Some("checks".to_owned()),
                });
            }
            Some(_) => {}
        }
    }
    Ok(blockers)
}

#[derive(Serialize, ToSchema, FromRow)]
struct MemberView {
    membership_id: Uuid,
    name: String,
    username: String,
}

#[derive(Serialize, ToSchema, FromRow)]
struct ReviewRoundView {
    id: Uuid,
    round: i32,
    head_oid: String,
    base_oid: String,
    merge_base_oid: Option<String>,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct ReviewView {
    id: Uuid,
    round: i32,
    reviewer_membership_id: Uuid,
    reviewer_name: String,
    reviewer_username: String,
    verdict: String,
    body: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct ReviewCommentView {
    id: Uuid,
    round: i32,
    review_id: Option<Uuid>,
    author_membership_id: Uuid,
    author_name: String,
    author_username: String,
    path: String,
    side: String,
    start_line: i32,
    end_line: i32,
    body: String,
    blocking: bool,
    resolved_at: Option<DateTime<Utc>>,
    resolved_by_username: Option<String>,
    resolution_note: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct PullDetail {
    id: Uuid,
    number: i32,
    title: String,
    body: String,
    state: String,
    draft: bool,
    author_membership_id: Uuid,
    author_name: String,
    author_username: String,
    source_repository_id: Uuid,
    source_branch: String,
    target_branch: String,
    base_oid: String,
    head_oid: String,
    merge_base_oid: Option<String>,
    merged_oid: Option<String>,
    merge_method: Option<String>,
    merged_by: Option<Uuid>,
    merged_at: Option<DateTime<Utc>>,
    closed_at: Option<DateTime<Utc>>,
    closed_by: Option<Uuid>,
    labels: Vec<String>,
    files_changed: i32,
    additions: i32,
    deletions: i32,
    auto_merge: bool,
    auto_merge_method: Option<String>,
    auto_merge_delete_source: bool,
    auto_merge_message: String,
    auto_merge_requested_by: Option<Uuid>,
    auto_merge_requested_at: Option<DateTime<Utc>>,
    auto_merge_error: String,
    approvals_count: i64,
    approvals_required: i32,
    changes_requested: bool,
    mergeable: bool,
    reviewers: Vec<MemberView>,
    rounds: Vec<ReviewRoundView>,
    reviews: Vec<ReviewView>,
    comments: Vec<ReviewCommentView>,
    blockers: Vec<Blocker>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

async fn pull_detail(
    git_root: &FsPath,
    tx: &mut Tx,
    access: &RepoAccess,
    row: PullRow,
) -> Result<PullDetail> {
    let reviewers: Vec<MemberView> = sqlx::query_as(
        "SELECT pr.membership_id,m.name,u.username
         FROM pull_request_reviewers pr
         JOIN memberships m ON m.id=pr.membership_id
         JOIN users u ON u.id=m.user_id
         WHERE pr.tenant_id=current_tenant() AND pr.pull_request_id=$1
         ORDER BY u.username",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let rounds: Vec<ReviewRoundView> = sqlx::query_as(
        "SELECT id,round,head_oid,base_oid,merge_base_oid,created_at
         FROM review_rounds
         WHERE tenant_id=current_tenant() AND pull_request_id=$1
         ORDER BY round",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let reviews: Vec<ReviewView> = sqlx::query_as(
        "SELECT r.id,rr.round,r.reviewer_membership_id,m.name reviewer_name,
           u.username reviewer_username,r.verdict,r.body,r.created_at
         FROM pull_request_reviews r
         JOIN review_rounds rr ON rr.id=r.round_id
         JOIN memberships m ON m.id=r.reviewer_membership_id
         JOIN users u ON u.id=m.user_id
         WHERE r.tenant_id=current_tenant() AND r.pull_request_id=$1
         ORDER BY r.created_at,r.id",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let comments: Vec<ReviewCommentView> = sqlx::query_as(
        "SELECT c.id,rr.round,c.review_id,c.author_membership_id,m.name author_name,
           u.username author_username,c.path,c.side,c.start_line,c.end_line,c.body,
           c.blocking,c.resolved_at,ru.username resolved_by_username,
           c.resolution_note,c.created_at,c.updated_at
         FROM review_comments c
         JOIN review_rounds rr ON rr.id=c.round_id
         JOIN memberships m ON m.id=c.author_membership_id
         JOIN users u ON u.id=m.user_id
         LEFT JOIN memberships rm ON rm.id=c.resolved_by
         LEFT JOIN users ru ON ru.id=rm.user_id
         WHERE c.tenant_id=current_tenant() AND c.pull_request_id=$1
         ORDER BY c.created_at,c.id",
    )
    .bind(row.id)
    .fetch_all(&mut **tx)
    .await?;
    let rule = git::effective_rules(&access.rules, &format!("refs/heads/{}", row.target_branch));
    let (approvals_count, changes_requested) =
        if let Some((round_id, _)) = current_round(tx, row.id).await? {
            let (count, changes, _) =
                review_state(tx, row.id, round_id, row.author_membership_id).await?;
            (count, changes)
        } else {
            (0, false)
        };
    let blockers = if row.state == "open" {
        collect_blockers(git_root, tx, access, &row, None).await?
    } else {
        Vec::new()
    };
    Ok(PullDetail {
        id: row.id,
        number: row.number,
        title: row.title,
        body: row.body,
        state: row.state.clone(),
        draft: row.draft,
        author_membership_id: row.author_membership_id,
        author_name: row.author_name,
        author_username: row.author_username,
        source_repository_id: row.source_repository_id,
        source_branch: row.source_branch,
        target_branch: row.target_branch,
        base_oid: row.base_oid,
        head_oid: row.head_oid,
        merge_base_oid: row.merge_base_oid,
        merged_oid: row.merged_oid,
        merge_method: row.merge_method,
        merged_by: row.merged_by,
        merged_at: row.merged_at,
        closed_at: row.closed_at,
        closed_by: row.closed_by,
        labels: row.labels,
        files_changed: row.files_changed,
        additions: row.additions,
        deletions: row.deletions,
        auto_merge: row.auto_merge,
        auto_merge_method: row.auto_merge_method,
        auto_merge_delete_source: row.auto_merge_delete_source,
        auto_merge_message: row.auto_merge_message,
        auto_merge_requested_by: row.auto_merge_requested_by,
        auto_merge_requested_at: row.auto_merge_requested_at,
        auto_merge_error: row.auto_merge_error,
        approvals_count,
        approvals_required: rule.required_approvals.max(0),
        changes_requested,
        mergeable: row.state == "open" && blockers.is_empty(),
        reviewers,
        rounds,
        reviews,
        comments,
        blockers,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

#[derive(Deserialize, IntoParams)]
struct PullFilters {
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    reviewer: Option<String>,
    #[serde(default)]
    target_branch: Option<String>,
    #[serde(default)]
    draft: Option<bool>,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[utoipa::path(get,path="/repositories/{id}/pulls",params(PullFilters),responses((status=200,body=[PullSummary]),(status=403),(status=404)))]
async fn pulls(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<PullFilters>,
) -> Result<Json<Vec<PullSummary>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let state = filters
        .state
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(state) = state
        && !matches!(state, "open" | "closed" | "merged" | "all")
    {
        return Err(field_error(
            "state",
            "状态筛选只能是开放、已关闭、已合并或全部",
        ));
    }
    let state = state.filter(|value| *value != "all");
    let q = filters
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let limit = filters.limit.unwrap_or(100).clamp(1, 500);
    let rows: Vec<PullRow> = sqlx::query_as(&format!(
        "{PULL_SELECT}
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1
           AND ($2::text IS NULL OR p.state=$2)
           AND ($3::text IS NULL OR au.username=$3 OR am.name=$3)
           AND ($4::text IS NULL OR EXISTS(
                SELECT 1 FROM pull_request_reviewers prr
                JOIN memberships rm ON rm.id=prr.membership_id
                JOIN users ru ON ru.id=rm.user_id
                WHERE prr.tenant_id=p.tenant_id AND prr.pull_request_id=p.id
                  AND (ru.username=$4 OR rm.name=$4)))
           AND ($5::text IS NULL OR p.target_branch=$5)
           AND ($6::bool IS NULL OR p.draft=$6)
           AND ($7::text IS NULL OR $7 = ANY(p.labels))
           AND ($8::text IS NULL OR p.title ILIKE '%'||$8||'%' OR p.body ILIKE '%'||$8||'%')
         ORDER BY CASE WHEN p.state='open' THEN 0 ELSE 1 END,p.updated_at DESC,p.number DESC
         LIMIT $9"
    ))
    .bind(id)
    .bind(state)
    .bind(filters.author.as_deref())
    .bind(filters.reviewer.as_deref())
    .bind(filters.target_branch.as_deref())
    .bind(filters.draft)
    .bind(filters.label.as_deref())
    .bind(q)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows.iter().map(summary).collect()))
}

#[derive(Deserialize, Serialize, ToSchema)]
struct PullInput {
    title: String,
    #[serde(default)]
    body: Option<String>,
    source_branch: String,
    target_branch: String,
    #[serde(default)]
    source_repository_id: Option<Uuid>,
    #[serde(default)]
    draft: Option<bool>,
    #[serde(default)]
    labels: Option<Vec<String>>,
    #[serde(default)]
    reviewers: Option<Vec<String>>,
}

#[derive(Serialize, Deserialize, ToSchema)]
struct PullMutation {
    request_id: Uuid,
    pull_request_id: Uuid,
    number: i32,
}

async fn codeowner_members(
    tx: &mut Tx,
    dir: &FsPath,
    base_oid: &str,
    from_oid: &str,
    head_oid: &str,
) -> Result<Vec<Uuid>> {
    let rules = read_codeowners(dir, base_oid).await;
    if rules.is_empty() {
        return Ok(Vec::new());
    }
    let paths = changed_paths(dir, from_oid, head_oid).await;
    let mut owners = Vec::new();
    for path in paths {
        for owner in codeowners_for_path(&rules, &path) {
            if !owners.contains(&owner) {
                owners.push(owner);
            }
        }
    }
    let mut members = Vec::new();
    for owner in owners {
        if let Some(member) = resolve_member(tx, &owner).await?
            && !members.contains(&member)
        {
            members.push(member);
        }
    }
    Ok(members)
}

#[utoipa::path(post,path="/repositories/{id}/pulls",request_body=PullInput,responses((status=200,body=PullMutation),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    headers: HeaderMap,
    Json(input): Json<PullInput>,
) -> Result<Json<PullMutation>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    access.require_writable()?;
    let key = idempotency_key(&headers)?;
    let hash = request_hash(&input);
    let scope = format!("pull.create:{id}");
    if let Some(key) = &key
        && let Some(stored) = idempotent_replay(&mut a.tx, a.member, &scope, key, &hash).await?
    {
        let response: PullMutation = serde_json::from_value(stored).map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "幂等响应无法解析",
            )
        })?;
        return Ok(Json(response));
    }
    let source_repository_id = input.source_repository_id.unwrap_or(id);
    let _source_access = if source_repository_id != id {
        let source = load_repo(&mut a.tx, a.member, a.admin, source_repository_id, false)
            .await?
            .ok_or_else(repo_not_found)?;
        source.require_read()?;
        if source.row.archived {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "源仓库已归档，停止写入",
            ));
        }
        Some(source)
    } else {
        None
    };
    let title = input.title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(field_error("title", "合并请求标题应为 1 到 200 个字符"));
    }
    let body = input.body.unwrap_or_default();
    if body.chars().count() > 100_000 {
        return Err(field_error("body", "合并请求正文过长"));
    }
    let source_branch = input.source_branch.trim();
    let target_branch = input.target_branch.trim();
    if !git::valid_branch_name(source_branch) || !git::valid_branch_name(target_branch) {
        return Err(field_error("source_branch", "分支名称不合法"));
    }
    if source_repository_id == id && source_branch == target_branch {
        return Err(field_error("target_branch", "目标分支不能与源分支相同"));
    }
    let labels = normalize_labels(input.labels.unwrap_or_default())?;
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(number),0)+1 FROM pull_requests
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let source_ref = format!("refs/heads/{source_branch}");
    let target_ref = format!("refs/heads/{target_branch}");
    let Some(base_oid) = refs.get(&target_ref).cloned() else {
        return Err(field_error("target_branch", "目标分支不存在"));
    };
    let head_oid = if source_repository_id == id {
        refs.get(&source_ref)
            .cloned()
            .ok_or_else(|| field_error("source_branch", "源分支不存在"))?
    } else {
        let source_dir =
            git::repo_git_dir(app.git_root(), access.row.tenant_id, source_repository_id);
        let source_refs = git::all_refs(&source_dir)
            .await
            .map_err(|_| git_internal())?;
        let Some(head) = source_refs.get(&source_ref).cloned() else {
            return Err(field_error("source_branch", "源分支不存在"));
        };
        let destination = format!("refs/pull/{number}/head");
        let fetched = git::git(
            &dir,
            &[
                "fetch",
                "--no-tags",
                "--quiet",
                &source_dir.to_string_lossy(),
                &format!("+{source_ref}:{destination}"),
            ],
            None,
            &[],
        )
        .await;
        if !fetched.is_ok_and(|output| output.status.success()) {
            return Err(git_internal());
        }
        head
    };
    let merge_base_oid = git::git_maybe(&dir, &["merge-base", &base_oid, &head_oid])
        .await
        .map_err(|_| git_internal())?
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .filter(|value| !value.is_empty());
    let (files_changed, additions, deletions) =
        diff_stats(&dir, &base_oid, &head_oid, merge_base_oid.as_deref())
            .await
            .map_err(|_| git_internal())?;
    let draft = input.draft.unwrap_or(false);
    let pr_id: Uuid = sqlx::query_scalar(
        "INSERT INTO pull_requests(tenant_id,repository_id,number,title,body,
           author_membership_id,source_repository_id,source_branch,target_branch,
           draft,base_oid,head_oid,merge_base_oid,labels,files_changed,additions,deletions)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16)
         RETURNING id",
    )
    .bind(id)
    .bind(number)
    .bind(title)
    .bind(&body)
    .bind(a.member)
    .bind(source_repository_id)
    .bind(source_branch)
    .bind(target_branch)
    .bind(draft)
    .bind(&base_oid)
    .bind(&head_oid)
    .bind(&merge_base_oid)
    .bind(&labels)
    .bind(files_changed)
    .bind(additions)
    .bind(deletions)
    .fetch_one(&mut *a.tx)
    .await?;
    insert_round(
        &mut a.tx,
        id,
        pr_id,
        1,
        &head_oid,
        &base_oid,
        merge_base_oid.as_deref(),
        a.member,
    )
    .await?;
    crate::modules::notification::notify_mentions(
        &mut a.tx,
        id,
        a.member,
        a.admin,
        &body,
        json!({"pull_request_id":pr_id,"number":number}),
    )
    .await?;
    let mut reviewers = Vec::new();
    for value in input.reviewers.unwrap_or_default() {
        let Some(member) = resolve_member(&mut a.tx, &value).await? else {
            return Err(field_error("reviewers", "评审人不存在或已停用"));
        };
        if !reviewers.contains(&member) {
            reviewers.push(member);
        }
    }
    let owners = codeowner_members(
        &mut a.tx,
        &dir,
        &base_oid,
        merge_base_oid.as_deref().unwrap_or(&base_oid),
        &head_oid,
    )
    .await?;
    for owner in owners {
        if !reviewers.contains(&owner) {
            reviewers.push(owner);
        }
    }
    add_reviewers(&mut a.tx, id, pr_id, &reviewers, a.member).await?;
    sync_closing_links(&mut a.tx, id, pr_id, &body).await?;
    crate::modules::pipeline::on_pull_request(
        &mut a.tx,
        app.git_root(),
        access.row.tenant_id,
        id,
        pr_id,
        target_branch,
        &head_oid,
        &base_oid,
        a.member,
    )
    .await?;
    record_event(
        &mut a.tx,
        id,
        "pull_request.created",
        a.member,
        json!({
            "pull_request_id":pr_id,
            "number":number,
            "title":title,
            "source_branch":source_branch,
            "target_branch":target_branch,
            "head_oid":head_oid,
            "base_oid":base_oid,
        }),
    )
    .await?;
    let request_id = a.request_id();
    let response = PullMutation {
        request_id,
        pull_request_id: pr_id,
        number,
    };
    if let Some(key) = &key {
        save_idempotent(
            &mut a.tx,
            a.member,
            &scope,
            key,
            &hash,
            &serde_json::to_value(&response).unwrap_or(Value::Null),
        )
        .await?;
    }
    a.finish_id("repository.pull.create", format!("{id}#{number}"))
        .await?;
    Ok(Json(response))
}

#[utoipa::path(get,path="/repositories/{id}/pulls/{number}",responses((status=200,body=PullDetail),(status=403),(status=404)))]
async fn pull_get(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<PullDetail>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    Ok(Json(
        pull_detail(app.git_root(), &mut a.tx, &access, row).await?,
    ))
}

#[derive(Serialize, ToSchema)]
struct PullDiffView {
    base_oid: String,
    head_oid: String,
    diff: String,
    truncated: bool,
    files: Vec<String>,
    viewed: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
struct PullFileViewInput {
    path: String,
    viewed: bool,
}

#[utoipa::path(get,path="/repositories/{id}/pulls/{number}/diff",responses((status=200,body=PullDiffView),(status=403),(status=404)))]
async fn pull_diff(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<PullDiffView>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let output = git::git(
        &dir,
        &[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--unified=3",
            &row.base_oid,
            &row.head_oid,
            "--",
        ],
        None,
        &[],
    )
    .await
    .map_err(|_| git_internal())?;
    if !output.status.success() {
        return Err(git_internal());
    }
    let mut diff = String::from_utf8_lossy(&output.stdout).into_owned();
    let truncated = diff.chars().count() > 500_000;
    if truncated {
        diff = diff.chars().take(500_000).collect::<String>() + "\n…（差异已截断）";
    }
    let files: Vec<String> = git::git_text(
        &dir,
        &["diff", "--name-only", &row.base_oid, &row.head_oid, "--"],
    )
    .await
    .unwrap_or_default()
    .lines()
    .map(str::to_owned)
    .filter(|path| !path.is_empty())
    .collect();
    let round_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM review_rounds
         WHERE tenant_id=current_tenant() AND pull_request_id=$1
         ORDER BY round DESC LIMIT 1",
    )
    .bind(row.id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let viewed: Vec<String> = if let Some(round_id) = round_id {
        sqlx::query_scalar(
            "SELECT path FROM pull_file_views
             WHERE tenant_id=current_tenant() AND round_id=$1 AND membership_id=$2
             ORDER BY path",
        )
        .bind(round_id)
        .bind(a.member)
        .fetch_all(&mut *a.tx)
        .await?
    } else {
        Vec::new()
    };
    Ok(Json(PullDiffView {
        base_oid: row.base_oid,
        head_oid: row.head_oid,
        diff,
        truncated,
        files,
        viewed,
    }))
}

#[derive(Deserialize, ToSchema)]
struct PullPatch {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: Option<bool>,
    #[serde(default)]
    labels: Option<Vec<String>>,
    #[serde(default)]
    target_branch: Option<String>,
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/files/view",request_body=PullFileViewInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_file_view(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<PullFileViewInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let pull = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    let path = input.path.trim();
    if path.is_empty() || path.chars().count() > 500 || path.chars().any(char::is_control) {
        return Err(field_error("path", "文件路径不合法"));
    }
    let round_id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM review_rounds
         WHERE tenant_id=current_tenant() AND pull_request_id=$1
         ORDER BY round DESC LIMIT 1",
    )
    .bind(pull.id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(round_id) = round_id else {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求尚无评审轮次",
        ));
    };
    if input.viewed {
        sqlx::query(
            "INSERT INTO pull_file_views(tenant_id,repository_id,pull_request_id,round_id,
               membership_id,path)
             VALUES(current_tenant(),$1,$2,$3,$4,$5)
             ON CONFLICT DO NOTHING",
        )
        .bind(id)
        .bind(pull.id)
        .bind(round_id)
        .bind(a.member)
        .bind(path)
        .execute(&mut *a.tx)
        .await?;
    } else {
        sqlx::query(
            "DELETE FROM pull_file_views
             WHERE tenant_id=current_tenant() AND round_id=$1 AND membership_id=$2 AND path=$3",
        )
        .bind(round_id)
        .bind(a.member)
        .bind(path)
        .execute(&mut *a.tx)
        .await?;
    }
    a.finish("repository.pull.file_view", format!("{id}/{number}/{path}"))
        .await
}

#[utoipa::path(patch,path="/repositories/{id}/pulls/{number}",request_body=PullPatch,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_patch(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<PullPatch>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "open" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求已结束，不能修改",
        ));
    }
    let title = match input.title {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() || value.chars().count() > 200 {
                return Err(field_error("title", "合并请求标题应为 1 到 200 个字符"));
            }
            value.to_owned()
        }
        None => row.title.clone(),
    };
    let body_changed = input.body.is_some();
    let body = match input.body {
        Some(value) => {
            if value.chars().count() > 100_000 {
                return Err(field_error("body", "合并请求正文过长"));
            }
            value
        }
        None => row.body.clone(),
    };
    let labels = match input.labels {
        Some(values) => normalize_labels(values)?,
        None => row.labels.clone(),
    };
    let draft = input.draft.unwrap_or(row.draft);
    let mut target_branch = row.target_branch.clone();
    let mut base_oid = row.base_oid.clone();
    let mut head_oid = row.head_oid.clone();
    let mut merge_base_oid = row.merge_base_oid.clone();
    let mut files_changed = row.files_changed;
    let mut additions = row.additions;
    let mut deletions = row.deletions;
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let retarget = input
        .target_branch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(new_target) = retarget
        && new_target != row.target_branch
    {
        if !git::valid_branch_name(new_target) {
            return Err(field_error("target_branch", "目标分支名称不合法"));
        }
        if new_target == row.source_branch {
            return Err(field_error("target_branch", "目标分支不能与源分支相同"));
        }
        let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
        let Some(new_base) = refs.get(&format!("refs/heads/{new_target}")).cloned() else {
            return Err(field_error("target_branch", "目标分支不存在"));
        };
        let Some(new_head) = refs
            .get(&format!("refs/heads/{}", row.source_branch))
            .cloned()
        else {
            return Err(field_error("source_branch", "源分支不存在"));
        };
        let new_base_parent = git::git_maybe(&dir, &["merge-base", &new_base, &new_head])
            .await
            .map_err(|_| git_internal())?
            .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
            .filter(|value| !value.is_empty());
        let (new_files, new_additions, new_deletions) =
            diff_stats(&dir, &new_base, &new_head, new_base_parent.as_deref())
                .await
                .map_err(|_| git_internal())?;
        target_branch = new_target.to_owned();
        base_oid = new_base;
        head_oid = new_head;
        merge_base_oid = new_base_parent;
        files_changed = new_files;
        additions = new_additions;
        deletions = new_deletions;
        let round = next_round(&mut a.tx, row.id).await?;
        insert_round(
            &mut a.tx,
            id,
            row.id,
            round,
            &head_oid,
            &base_oid,
            merge_base_oid.as_deref(),
            a.member,
        )
        .await?;
        record_event(
            &mut a.tx,
            id,
            "pull_request.base_changed",
            a.member,
            json!({"pull_request_id":row.id,"number":number,"round":round,"base_oid":base_oid}),
        )
        .await?;
    }
    if body_changed {
        sync_closing_links(&mut a.tx, id, row.id, &body).await?;
    }
    sqlx::query(
        "UPDATE pull_requests SET title=$3,body=$4,draft=$5,labels=$6,target_branch=$7,
           base_oid=$8,head_oid=$9,merge_base_oid=$10,files_changed=$11,additions=$12,
           deletions=$13,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(row.id)
    .bind(&title)
    .bind(&body)
    .bind(draft)
    .bind(&labels)
    .bind(&target_branch)
    .bind(&base_oid)
    .bind(&head_oid)
    .bind(&merge_base_oid)
    .bind(files_changed)
    .bind(additions)
    .bind(deletions)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.pull.update", format!("{id}#{number}"))
        .await
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/close",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn pull_close(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "open" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求已结束",
        ));
    }
    if a.member != row.author_membership_id && review_rank(&access) < git::role_rank("maintainer") {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有作者或维护者可以关闭合并请求",
        ));
    }
    sqlx::query(
        "UPDATE pull_requests SET state='closed',closed_at=now(),closed_by=$3,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(row.id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "pull_request.closed",
        a.member,
        json!({"pull_request_id":row.id,"number":number}),
    )
    .await?;
    let _ = app;
    a.finish("repository.pull.close", format!("{id}#{number}"))
        .await
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/reopen",responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_reopen(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "closed" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "只有未合并关闭的合并请求可以重开",
        ));
    }
    if a.member != row.author_membership_id && review_rank(&access) < git::role_rank("maintainer") {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有作者或维护者可以重开合并请求",
        ));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let Some(head_oid) = refs
        .get(&format!("refs/heads/{}", row.source_branch))
        .cloned()
    else {
        return Err(field_error("source_branch", "源分支已不存在，不能重开"));
    };
    let Some(base_oid) = refs
        .get(&format!("refs/heads/{}", row.target_branch))
        .cloned()
    else {
        return Err(field_error("target_branch", "目标分支已不存在，不能重开"));
    };
    let merge_base_oid = git::git_maybe(&dir, &["merge-base", &base_oid, &head_oid])
        .await
        .map_err(|_| git_internal())?
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .filter(|value| !value.is_empty());
    let (files_changed, additions, deletions) =
        diff_stats(&dir, &base_oid, &head_oid, merge_base_oid.as_deref())
            .await
            .map_err(|_| git_internal())?;
    let round = next_round(&mut a.tx, row.id).await?;
    insert_round(
        &mut a.tx,
        id,
        row.id,
        round,
        &head_oid,
        &base_oid,
        merge_base_oid.as_deref(),
        a.member,
    )
    .await?;
    sqlx::query(
        "UPDATE pull_requests SET state='open',closed_at=NULL,closed_by=NULL,
           base_oid=$3,head_oid=$4,merge_base_oid=$5,files_changed=$6,additions=$7,
           deletions=$8,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(row.id)
    .bind(&base_oid)
    .bind(&head_oid)
    .bind(&merge_base_oid)
    .bind(files_changed)
    .bind(additions)
    .bind(deletions)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "pull_request.reopened",
        a.member,
        json!({"pull_request_id":row.id,"number":number,"round":round}),
    )
    .await?;
    a.finish("repository.pull.reopen", format!("{id}#{number}"))
        .await
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/refresh",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn pull_refresh(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "open" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求已结束",
        ));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let Some(head_oid) = refs
        .get(&format!("refs/heads/{}", row.source_branch))
        .cloned()
    else {
        return Err(field_error("source_branch", "源分支不存在"));
    };
    let Some(base_oid) = refs
        .get(&format!("refs/heads/{}", row.target_branch))
        .cloned()
    else {
        return Err(field_error("target_branch", "目标分支不存在"));
    };
    let merge_base_oid = git::git_maybe(&dir, &["merge-base", &base_oid, &head_oid])
        .await
        .map_err(|_| git_internal())?
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .filter(|value| !value.is_empty());
    let changed = head_oid != row.head_oid
        || base_oid != row.base_oid
        || merge_base_oid != row.merge_base_oid;
    if changed {
        let (files_changed, additions, deletions) =
            diff_stats(&dir, &base_oid, &head_oid, merge_base_oid.as_deref())
                .await
                .map_err(|_| git_internal())?;
        let round = next_round(&mut a.tx, row.id).await?;
        insert_round(
            &mut a.tx,
            id,
            row.id,
            round,
            &head_oid,
            &base_oid,
            merge_base_oid.as_deref(),
            a.member,
        )
        .await?;
        sqlx::query(
            "UPDATE pull_requests SET base_oid=$3,head_oid=$4,merge_base_oid=$5,
               files_changed=$6,additions=$7,deletions=$8,updated_at=now()
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(id)
        .bind(row.id)
        .bind(&base_oid)
        .bind(&head_oid)
        .bind(&merge_base_oid)
        .bind(files_changed)
        .bind(additions)
        .bind(deletions)
        .execute(&mut *a.tx)
        .await?;
        record_event(
            &mut a.tx,
            id,
            "pull_request.synchronized",
            a.member,
            json!({
                "pull_request_id":row.id,
                "number":number,
                "round":round,
                "head_oid":head_oid,
                "base_oid":base_oid,
            }),
        )
        .await?;
    }
    a.finish("repository.pull.refresh", format!("{id}#{number}"))
        .await
}

#[derive(Deserialize, ToSchema)]
struct InlineCommentInput {
    path: String,
    #[serde(default)]
    side: Option<String>,
    start_line: i32,
    end_line: i32,
    body: String,
    #[serde(default)]
    blocking: Option<bool>,
}

fn valid_comment(input: &InlineCommentInput) -> Result<(String, String, String)> {
    let path = input.path.trim();
    if path.is_empty()
        || path.chars().count() > 500
        || path.starts_with('/')
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || path
            .split('/')
            .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return Err(field_error("path", "批注文件路径不合法"));
    }
    let side = input.side.as_deref().unwrap_or("new");
    if !matches!(side, "old" | "new") {
        return Err(field_error("side", "批注侧只能是 old 或 new"));
    }
    if input.start_line <= 0 || input.end_line < input.start_line || input.end_line > 1_000_000 {
        return Err(field_error("start_line", "批注行段不合法"));
    }
    let body = input.body.trim();
    if body.is_empty() || body.chars().count() > 20_000 {
        return Err(field_error("body", "批注内容应为 1 到 20000 个字符"));
    }
    Ok((path.to_owned(), side.to_owned(), body.to_owned()))
}

async fn insert_comments(
    tx: &mut Tx,
    repo_id: Uuid,
    pr_id: Uuid,
    round_id: Uuid,
    review_id: Option<Uuid>,
    actor: Uuid,
    comments: &[InlineCommentInput],
) -> Result<Vec<Uuid>> {
    if comments.len() > 100 {
        return Err(field_error("comments", "单次批注不能超过 100 条"));
    }
    let mut ids = Vec::new();
    for comment in comments {
        let (path, side, body) = valid_comment(comment)?;
        let id: Uuid = sqlx::query_scalar(
            "INSERT INTO review_comments(tenant_id,repository_id,pull_request_id,round_id,
               review_id,author_membership_id,path,side,start_line,end_line,body,blocking)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) RETURNING id",
        )
        .bind(repo_id)
        .bind(pr_id)
        .bind(round_id)
        .bind(review_id)
        .bind(actor)
        .bind(&path)
        .bind(&side)
        .bind(comment.start_line)
        .bind(comment.end_line)
        .bind(&body)
        .bind(comment.blocking.unwrap_or(false))
        .fetch_one(&mut **tx)
        .await?;
        ids.push(id);
    }
    Ok(ids)
}

#[derive(Deserialize, ToSchema)]
struct ReviewInput {
    verdict: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    comments: Option<Vec<InlineCommentInput>>,
}

#[derive(Serialize, ToSchema)]
struct ReviewCreated {
    request_id: Uuid,
    review_id: Uuid,
    round_id: Uuid,
    round: i32,
    verdict: String,
    approvals_count: i64,
    approvals_required: i32,
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/reviews",request_body=ReviewInput,responses((status=200,body=ReviewCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_review_create(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<ReviewInput>,
) -> Result<Json<ReviewCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    if !access.can_review {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号没有评审资格",
        ));
    }
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "open" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求已结束",
        ));
    }
    if row.draft {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "草稿合并请求不能提交评审",
        ));
    }
    if a.member == row.author_membership_id {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "作者不能评审自己的合并请求",
        ));
    }
    if !matches!(
        input.verdict.as_str(),
        "approve" | "request_changes" | "comment"
    ) {
        return Err(field_error("verdict", "评审结论只能是批准、要求修改或评论"));
    }
    let body = input.body.unwrap_or_default();
    if body.chars().count() > 100_000 {
        return Err(field_error("body", "评审说明过长"));
    }
    let (round_id, round) = current_round(&mut a.tx, row.id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::CONFLICT, "conflict", "缺少评审轮次"))?;
    let review_id: Uuid = sqlx::query_scalar(
        "INSERT INTO pull_request_reviews(tenant_id,repository_id,pull_request_id,round_id,
           reviewer_membership_id,verdict,body)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(id)
    .bind(row.id)
    .bind(round_id)
    .bind(a.member)
    .bind(&input.verdict)
    .bind(&body)
    .fetch_one(&mut *a.tx)
    .await?;
    if let Some(comments) = &input.comments {
        insert_comments(
            &mut a.tx,
            id,
            row.id,
            round_id,
            Some(review_id),
            a.member,
            comments,
        )
        .await?;
    }
    crate::modules::notification::notify_mentions(
        &mut a.tx,
        id,
        a.member,
        a.admin,
        &body,
        json!({"pull_request_id":row.id,"number":number,"review_id":review_id}),
    )
    .await?;
    sqlx::query("UPDATE pull_requests SET updated_at=now() WHERE id=$1")
        .bind(row.id)
        .execute(&mut *a.tx)
        .await?;
    record_event(
        &mut a.tx,
        id,
        "pull_request.reviewed",
        a.member,
        json!({
            "pull_request_id":row.id,
            "number":number,
            "round":round,
            "verdict":&input.verdict,
            "review_id":review_id,
        }),
    )
    .await?;
    let (approvals_count, _, _) =
        review_state(&mut a.tx, row.id, round_id, row.author_membership_id).await?;
    let rule = git::effective_rules(&access.rules, &format!("refs/heads/{}", row.target_branch));
    let request_id = a
        .finish_id("repository.pull.review", format!("{id}#{number}"))
        .await?;
    Ok(Json(ReviewCreated {
        request_id,
        review_id,
        round_id,
        round,
        verdict: input.verdict,
        approvals_count,
        approvals_required: rule.required_approvals.max(0),
    }))
}

#[derive(Serialize, ToSchema)]
struct CommentCreated {
    request_id: Uuid,
    comment_id: Uuid,
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/comments",request_body=InlineCommentInput,responses((status=200,body=CommentCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_comment_create(
    mut a: Auth,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<InlineCommentInput>,
) -> Result<Json<CommentCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    if review_rank(&access) < git::role_rank("collaborator") && !access.can_review {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号不能发表代码批注",
        ));
    }
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "open" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求已结束",
        ));
    }
    let (round_id, _) = current_round(&mut a.tx, row.id)
        .await?
        .ok_or_else(|| Error::new(StatusCode::CONFLICT, "conflict", "缺少评审轮次"))?;
    let comment_body = input.body.clone();
    let ids = insert_comments(&mut a.tx, id, row.id, round_id, None, a.member, &[input]).await?;
    crate::modules::notification::notify_mentions(
        &mut a.tx,
        id,
        a.member,
        a.admin,
        &comment_body,
        json!({"pull_request_id":row.id,"number":number,"comment_id":ids[0]}),
    )
    .await?;
    sqlx::query("UPDATE pull_requests SET updated_at=now() WHERE id=$1")
        .bind(row.id)
        .execute(&mut *a.tx)
        .await?;
    record_event(
        &mut a.tx,
        id,
        "pull_request.comment",
        a.member,
        json!({"pull_request_id":row.id,"number":number,"comment_id":ids[0],"blocking":false}),
    )
    .await?;
    let request_id = a
        .finish_id("repository.pull.comment", format!("{id}#{number}"))
        .await?;
    Ok(Json(CommentCreated {
        request_id,
        comment_id: ids[0],
    }))
}

#[derive(Deserialize, ToSchema)]
struct ResolveCommentInput {
    #[serde(default)]
    resolution_note: Option<String>,
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/comments/{comment_id}/resolve",request_body=ResolveCommentInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_comment_resolve(
    mut a: Auth,
    Path((id, number, comment_id)): Path<(Uuid, i32, Uuid)>,
    Json(input): Json<ResolveCommentInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    let comment: Option<(Uuid, Option<DateTime<Utc>>, bool)> = sqlx::query_as(
        "SELECT author_membership_id,resolved_at,blocking FROM review_comments
         WHERE tenant_id=current_tenant() AND pull_request_id=$1 AND id=$2",
    )
    .bind(row.id)
    .bind(comment_id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((author_id, resolved_at, blocking)) = comment else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "批注不存在"));
    };
    if resolved_at.is_some() {
        return Err(Error::new(StatusCode::CONFLICT, "conflict", "批注已解决"));
    }
    if a.member != author_id
        && a.member != row.author_membership_id
        && review_rank(&access) < git::role_rank("maintainer")
    {
        return Err(Error::new(
            StatusCode::FORBIDDEN,
            "forbidden",
            "只有批注作者、合并请求作者或维护者可以解决该批注",
        ));
    }
    let note = input
        .resolution_note
        .as_deref()
        .map(str::trim)
        .unwrap_or("");
    if blocking && note.is_empty() {
        return Err(field_error(
            "resolution_note",
            "解决阻塞意见时必须填写解决说明",
        ));
    }
    if note.chars().count() > 2000 {
        return Err(field_error("resolution_note", "解决说明过长"));
    }
    sqlx::query(
        "UPDATE review_comments SET resolved_at=now(),resolved_by=$3,
           resolution_note=$4,updated_at=now()
         WHERE tenant_id=current_tenant() AND pull_request_id=$1 AND id=$2",
    )
    .bind(row.id)
    .bind(comment_id)
    .bind(a.member)
    .bind(note)
    .execute(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "pull_request.comment_resolved",
        a.member,
        json!({"pull_request_id":row.id,"number":number,"comment_id":comment_id}),
    )
    .await?;
    a.finish("repository.pull.comment_resolve", format!("{id}#{number}"))
        .await
}

fn merge_blocked(blockers: Vec<Blocker>) -> Error {
    Error::detail(
        StatusCode::CONFLICT,
        "merge_blocked",
        "无法合并该合并请求",
        json!({"blockers": blockers}),
    )
}

async fn rebase_merge(
    dir: &FsPath,
    temp_root: &FsPath,
    base: &str,
    head: &str,
    merge_base: Option<&str>,
    envs: &[(&str, &str)],
) -> std::result::Result<Option<String>, String> {
    let Some(merge_base) = merge_base else {
        return Ok(None);
    };
    if merge_base == base {
        return Ok(Some(head.to_owned()));
    }
    if std::fs::create_dir_all(temp_root).is_err() {
        return Ok(None);
    }
    let worktree = temp_root.join(format!("wt-{}", Uuid::new_v4()));
    let worktree_text = worktree.to_string_lossy().into_owned();
    let added = git::git(
        dir,
        &["worktree", "add", "--detach", &worktree_text, head],
        None,
        &[],
    )
    .await
    .map(|output| output.status.success())
    .unwrap_or(false);
    if !added {
        return Ok(None);
    }
    let rebased = git::git(
        &worktree,
        &["rebase", "--onto", base, merge_base, head],
        None,
        envs,
    )
    .await;
    let new_head = match rebased {
        Ok(output) if output.status.success() => git::git_text(&worktree, &["rev-parse", "HEAD"])
            .await
            .ok()
            .map(|value| value.trim().to_owned()),
        _ => {
            let _ = git::git(&worktree, &["rebase", "--abort"], None, &[]).await;
            None
        }
    };
    let _ = git::git(
        dir,
        &["worktree", "remove", "--force", &worktree_text],
        None,
        &[],
    )
    .await;
    let _ = std::fs::remove_dir_all(&worktree);
    Ok(new_head.filter(|oid| git::valid_oid(oid)))
}

#[derive(Deserialize, Serialize, ToSchema)]
struct MergeInput {
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    expected_head_oid: Option<String>,
    #[serde(default)]
    expected_base_oid: Option<String>,
    #[serde(default)]
    delete_source_branch: Option<bool>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema)]
struct PullMerged {
    request_id: Uuid,
    pull_request_id: Uuid,
    number: i32,
    state: String,
    merge_method: String,
    merged_oid: String,
    target_branch: String,
    merged_at: DateTime<Utc>,
}

struct MergeOutcome {
    response: PullMerged,
    follow_up_operations: Vec<Uuid>,
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/merge",request_body=MergeInput,responses((status=200,body=PullMerged),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_merge(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
    headers: HeaderMap,
    Json(input): Json<MergeInput>,
) -> Result<Json<PullMerged>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let key = idempotency_key(&headers)?;
    let hash = request_hash(&input);
    let scope = format!("pull.merge:{id}:{number}");
    if let Some(key) = &key
        && let Some(stored) = idempotent_replay(&mut a.tx, a.member, &scope, key, &hash).await?
    {
        let response: PullMerged = serde_json::from_value(stored).map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "幂等响应无法解析",
            )
        })?;
        return Ok(Json(response));
    }
    let method = input.method.as_deref().unwrap_or("merge");
    let request_id = a.request_id();
    let pool = a.pool.clone();
    let outcome = perform_merge(
        &pool,
        &mut a.tx,
        app.git_root(),
        &access,
        id,
        number,
        a.member,
        a.admin,
        request_id,
        method,
        input.expected_head_oid.as_deref(),
        input.expected_base_oid.as_deref(),
        input.delete_source_branch.unwrap_or(false),
        input.message.as_deref(),
    )
    .await?;
    let response = outcome.response;
    if let Some(key) = &key {
        save_idempotent(
            &mut a.tx,
            a.member,
            &scope,
            key,
            &hash,
            &serde_json::to_value(&response).unwrap_or(Value::Null),
        )
        .await?;
    }
    let tenant = a.tenant;
    a.finish_id("repository.pull.merge", format!("{id}#{number}"))
        .await?;
    if let Err(error) = recover_merge_operations(&pool, tenant, app.git_root()).await {
        tracing::error!("finalize merge operation failed: {error}");
    }
    for operation_id in outcome.follow_up_operations {
        if let Err(error) =
            super::ref_operation::recover_operation(&pool, tenant, app.git_root(), operation_id)
                .await
        {
            tracing::error!("finalize source branch deletion failed: {error}");
        }
    }
    Ok(Json(response))
}

#[derive(Deserialize, ToSchema)]
struct PullAutoMergeInput {
    enabled: bool,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    delete_source_branch: Option<bool>,
    #[serde(default)]
    message: Option<String>,
}

#[utoipa::path(post,path="/repositories/{id}/pulls/{number}/auto-merge",request_body=PullAutoMergeInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn pull_auto_merge(
    mut a: Auth,
    State(app): State<App>,
    Path((id, number)): Path<(Uuid, i32)>,
    Json(input): Json<PullAutoMergeInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("maintainer")?;
    let row = load_pull(&mut a.tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "open" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求已结束，不能设置自动合并",
        ));
    }
    if input.enabled {
        let method = input.method.as_deref().unwrap_or("merge");
        if !matches!(method, "merge" | "squash" | "rebase") {
            return Err(field_error(
                "method",
                "合并方式只能是 merge、squash 或 rebase",
            ));
        }
        if input
            .message
            .as_deref()
            .is_some_and(|value| value.chars().count() > 2000)
        {
            return Err(field_error("message", "合并提交说明不能超过 2000 个字符"));
        }
        sqlx::query(
            "UPDATE pull_requests SET auto_merge=true,auto_merge_method=$3,
               auto_merge_delete_source=$4,auto_merge_message=$5,
               auto_merge_requested_by=$6,auto_merge_requested_at=now(),
               auto_merge_error='',updated_at=now()
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
        )
        .bind(id)
        .bind(number)
        .bind(method)
        .bind(input.delete_source_branch.unwrap_or(false))
        .bind(input.message.as_deref().unwrap_or(""))
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE pull_requests SET auto_merge=false,auto_merge_method=NULL,
               auto_merge_delete_source=false,auto_merge_message='',
               auto_merge_requested_by=NULL,auto_merge_requested_at=NULL,
               auto_merge_error='',updated_at=now()
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
        )
        .bind(id)
        .bind(number)
        .execute(&mut *a.tx)
        .await?;
    }
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let git_root = app.git_root().to_path_buf();
    let result = a
        .finish("repository.pull.auto_merge", format!("{id}#{number}"))
        .await?;
    if input.enabled
        && let Err(error) = process_auto_merge(&pool, tenant, &git_root).await
    {
        tracing::error!("immediate auto merge attempt failed: {error}");
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
async fn persist_merge_intent(
    pool: &PgPool,
    tenant: Uuid,
    repository_id: Uuid,
    request_id: Uuid,
    member: Uuid,
    row: &PullRow,
    number: i32,
    method: &str,
    target_ref: &str,
    new_oid: &str,
    delete_source_branch: bool,
) -> Result<Uuid> {
    let mut tx = pool.begin().await.map_err(|_| git_internal())?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| git_internal())?;
    let blocked: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM ref_operations
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND ref_name=$2
           AND status IN ('pending','uncertain'))",
    )
    .bind(repository_id)
    .bind(target_ref)
    .fetch_one(&mut *tx)
    .await?;
    if blocked {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "目标分支存在待核对的引用操作，请先完成恢复",
        ));
    }
    let operation_id: Uuid = sqlx::query_scalar(
        "INSERT INTO ref_operations(tenant_id,repository_id,request_id,actor_membership_id,
           credential_kind,operation,status,ref_name,old_oid,new_oid,detail)
         VALUES(current_tenant(),$1,$2,$3,'session','merge','pending',$4,$5,$6,$7)
         RETURNING id",
    )
    .bind(repository_id)
    .bind(request_id)
    .bind(member)
    .bind(target_ref)
    .bind(&row.base_oid)
    .bind(new_oid)
    .bind(json!({
        "pull_request_id":row.id,
        "pull_request_number":number,
        "merge_method":method,
        "target_branch":row.target_branch,
        "source_repository_id":row.source_repository_id,
        "source_branch":row.source_branch,
        "head_oid":row.head_oid,
        "delete_source_branch":delete_source_branch,
    }))
    .fetch_one(&mut *tx)
    .await
    .map_err(|_| git_internal())?;
    tx.commit().await.map_err(|_| git_internal())?;
    Ok(operation_id)
}

#[allow(clippy::too_many_arguments)]
async fn perform_merge(
    pool: &PgPool,
    tx: &mut Tx,
    git_root: &FsPath,
    access: &RepoAccess,
    id: Uuid,
    number: i32,
    member: Uuid,
    admin: bool,
    request_id: Uuid,
    method: &str,
    expected_head_oid: Option<&str>,
    expected_base_oid: Option<&str>,
    delete_source_branch: bool,
    message: Option<&str>,
) -> Result<MergeOutcome> {
    let row = load_pull(tx, id, number)
        .await?
        .ok_or_else(|| Error::new(StatusCode::NOT_FOUND, "not_found", "合并请求不存在"))?;
    if row.state != "open" {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "合并请求已结束，不能合并",
        ));
    }
    let mut blockers = collect_blockers(git_root, tx, access, &row, Some(method)).await?;
    if let Some(expected) = expected_head_oid
        && expected != row.head_oid
    {
        blockers.push(blocker("version_conflict", "源提交与预期不一致"));
    }
    if let Some(expected) = expected_base_oid
        && expected != row.base_oid
    {
        blockers.push(blocker("version_conflict", "目标提交与预期不一致"));
    }
    if delete_source_branch {
        let source_ref = format!("refs/heads/{}", row.source_branch);
        if row.source_repository_id == id {
            let source_rule = git::effective_rules(&access.rules, &source_ref);
            if source_rule.block_delete || row.source_branch == access.row.default_branch {
                blockers.push(blocker("source_branch_protected", "源分支受保护，不能删除"));
            }
        } else {
            let source = load_repo(tx, member, admin, row.source_repository_id, false)
                .await?
                .ok_or_else(repo_not_found)?;
            let source_rule = git::effective_rules(&source.rules, &source_ref);
            let source_rank = source.role.as_deref().map(git::role_rank).unwrap_or(0);
            if source_rule.block_delete
                || row.source_branch == source.row.default_branch
                || source_rank < git::role_rank("developer")
            {
                blockers.push(blocker(
                    "source_branch_protected",
                    "源分支受保护或当前账号无权删除",
                ));
            }
        }
    }
    if !blockers.is_empty() {
        return Err(merge_blocked(blockers));
    }
    let dir = git::repo_git_dir(git_root, access.row.tenant_id, id);
    let lock = git::push_lock(id);
    let _push_guard = lock.lock_owned().await;
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let source_ref = format!("refs/heads/{}", row.source_branch);
    let target_ref = format!("refs/heads/{}", row.target_branch);
    let current_source = if row.source_repository_id == id {
        refs.get(&source_ref).cloned()
    } else {
        let source_dir =
            git::repo_git_dir(git_root, access.row.tenant_id, row.source_repository_id);
        let source_refs = git::all_refs(&source_dir)
            .await
            .map_err(|_| git_internal())?;
        source_refs.get(&source_ref).cloned()
    };
    let current_target = refs.get(&target_ref).cloned();
    if current_source.as_deref() != Some(row.head_oid.as_str())
        || current_target.as_deref() != Some(row.base_oid.as_str())
    {
        return Err(merge_blocked(vec![blocker(
            "version_conflict",
            "分支在实际合并前发生变化，请刷新后重试",
        )]));
    }
    let username: String = sqlx::query_scalar(
        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(member)
    .fetch_one(&mut **tx)
    .await?;
    let email = format!("{username}@nexora.local");
    let envs = [
        ("GIT_AUTHOR_NAME", username.as_str()),
        ("GIT_AUTHOR_EMAIL", email.as_str()),
        ("GIT_COMMITTER_NAME", username.as_str()),
        ("GIT_COMMITTER_EMAIL", email.as_str()),
    ];
    let new_oid = if method == "rebase" {
        let temp_root = git_root.join(".merge");
        rebase_merge(
            &dir,
            &temp_root,
            &row.base_oid,
            &row.head_oid,
            row.merge_base_oid.as_deref(),
            &envs,
        )
        .await
        .map_err(|_| git_internal())?
        .ok_or_else(|| merge_blocked(vec![blocker("merge_conflict", "变基合并存在冲突")]))?
    } else {
        let tree = merge_tree(&dir, &row.base_oid, &row.head_oid)
            .await
            .map_err(|_| git_internal())?
            .ok_or_else(|| {
                merge_blocked(vec![blocker("merge_conflict", "存在未解决的合并冲突")])
            })?;
        let message = message
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| {
                if method == "squash" {
                    if row.body.trim().is_empty() {
                        row.title.clone()
                    } else {
                        format!("{}\n\n{}", row.title, row.body)
                    }
                } else {
                    format!("Merge pull request #{number}: {}", row.title)
                }
            });
        let args: Vec<&str> = if method == "squash" {
            vec![
                "commit-tree",
                tree.as_str(),
                "-p",
                row.base_oid.as_str(),
                "-m",
                message.as_str(),
            ]
        } else {
            vec![
                "commit-tree",
                tree.as_str(),
                "-p",
                row.base_oid.as_str(),
                "-p",
                row.head_oid.as_str(),
                "-m",
                message.as_str(),
            ]
        };
        let oid = String::from_utf8(
            git::git_ok_env(&dir, &args, &envs)
                .await
                .map_err(|_| git_internal())?,
        )
        .map_err(|_| git_internal())?
        .trim()
        .to_owned();
        if !git::valid_oid(&oid) {
            return Err(git_internal());
        }
        oid
    };
    // The intent commits independently before Git changes. If any later database
    // write or the outer request commit fails, the worker reconciles this intent
    // against the actual ref instead of rolling back an unknown Git state.
    let operation_id = persist_merge_intent(
        pool,
        access.row.tenant_id,
        id,
        request_id,
        member,
        &row,
        number,
        method,
        &target_ref,
        &new_oid,
        delete_source_branch,
    )
    .await?;
    if git::git_ok(&dir, &["update-ref", &target_ref, &new_oid, &row.base_oid])
        .await
        .is_err()
    {
        let _ = recover_merge_operations(pool, access.row.tenant_id, git_root).await;
        return Err(merge_blocked(vec![blocker(
            "version_conflict",
            "目标分支已发生变化，合并未执行",
        )]));
    }
    let merged_at = Utc::now();
    sqlx::query(
        "UPDATE pull_requests SET state='merged',merged_oid=$3,merge_method=$4,
           merged_by=$5,merged_at=$6,auto_merge=false,auto_merge_error='',updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(id)
    .bind(row.id)
    .bind(&new_oid)
    .bind(method)
    .bind(member)
    .bind(merged_at)
    .execute(&mut **tx)
    .await?;
    record_event(
        tx,
        id,
        "pull_request.merged",
        member,
        json!({
            "operation_id":operation_id,
            "pull_request_id":row.id,
            "number":number,
            "ref":&target_ref,
            "old_oid":&row.base_oid,
            "new_oid":&new_oid,
            "merge_method":method,
            "merged_oid":&new_oid,
        }),
    )
    .await?;
    sqlx::query(
        "UPDATE issues SET state='closed',closed_at=now(),closed_by=$2,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND state='open'
           AND id IN (SELECT issue_id FROM pull_request_issues
                      WHERE tenant_id=current_tenant() AND pull_request_id=$3 AND closing)",
    )
    .bind(id)
    .bind(member)
    .bind(row.id)
    .execute(&mut **tx)
    .await?;
    let mut follow_up_operations = Vec::new();
    if row.source_repository_id != id {
        let hidden = format!("refs/pull/{number}/head");
        let _ = git::git_ok(&dir, &["update-ref", "-d", &hidden]).await;
    }
    if delete_source_branch {
        let source_dir =
            git::repo_git_dir(git_root, access.row.tenant_id, row.source_repository_id);
        let delete_operation = super::ref_operation::persist_intent(
            pool,
            access.row.tenant_id,
            super::ref_operation::RefIntent::session(
                row.source_repository_id,
                request_id,
                member,
                "branch.deleted",
                &source_ref,
                &row.head_oid,
                git::ZERO_OID,
            )
            .with_detail(json!({"pull_request_number":number})),
        )
        .await
        .map_err(|_| git_internal())?;
        if super::ref_operation::update_ref(&source_dir, &source_ref, &row.head_oid, git::ZERO_OID)
            .await
            .is_ok()
        {
            follow_up_operations.push(delete_operation);
        } else {
            let _ = super::ref_operation::recover_operation(
                pool,
                access.row.tenant_id,
                git_root,
                delete_operation,
            )
            .await;
        }
    }
    let response = PullMerged {
        request_id,
        pull_request_id: row.id,
        number,
        state: "merged".to_owned(),
        merge_method: method.to_owned(),
        merged_oid: new_oid.clone(),
        target_branch: row.target_branch.clone(),
        merged_at,
    };
    Ok(MergeOutcome {
        response,
        follow_up_operations,
    })
}

#[derive(FromRow)]
struct MergeRecoveryRow {
    id: Uuid,
    repository_id: Uuid,
    actor_membership_id: Uuid,
    ref_name: Option<String>,
    old_oid: Option<String>,
    new_oid: Option<String>,
    detail: Value,
}

/// Reconcile a durable merge intent with the actual Git ref. A matching new
/// commit is finalized; an unchanged old commit means no merge happened. Any
/// other value is explicitly uncertain and is never blindly reset.
pub(crate) async fn recover_merge_operations(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let candidates: Vec<Uuid> = {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        let ids = sqlx::query_scalar(
            "SELECT id FROM ref_operations
             WHERE tenant_id=current_tenant() AND operation='merge' AND status='pending'
             ORDER BY created_at,id LIMIT 4",
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        ids
    };
    let mut recovered = 0;
    for operation_id in candidates {
        let mut tx = pool.begin().await?;
        crate::modules::scope(&mut tx, tenant)
            .await
            .map_err(|_| "无法设置租户上下文")?;
        let operation: Option<MergeRecoveryRow> = sqlx::query_as(
            "SELECT id,repository_id,actor_membership_id,ref_name,old_oid,new_oid,detail
             FROM ref_operations
             WHERE tenant_id=current_tenant() AND id=$1 AND operation='merge' AND status='pending'
             FOR UPDATE SKIP LOCKED",
        )
        .bind(operation_id)
        .fetch_optional(&mut *tx)
        .await?;
        let Some(operation) = operation else {
            tx.commit().await?;
            continue;
        };
        let (Some(target_ref), Some(old_oid), Some(new_oid)) = (
            operation.ref_name.as_deref(),
            operation.old_oid.as_deref(),
            operation.new_oid.as_deref(),
        ) else {
            sqlx::query(
                "UPDATE ref_operations SET status='uncertain',updated_at=now(),
                   detail=detail||'{\"recovery_error\":\"合并意图缺少引用或提交信息\"}'::jsonb
                 WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(operation.id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            recovered += 1;
            continue;
        };
        let pull_request_id = operation
            .detail
            .get("pull_request_id")
            .and_then(Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok());
        let number = operation
            .detail
            .get("pull_request_number")
            .and_then(Value::as_i64)
            .and_then(|value| i32::try_from(value).ok());
        let method = operation
            .detail
            .get("merge_method")
            .and_then(Value::as_str)
            .unwrap_or("merge")
            .to_owned();
        let Some((pull_request_id, number)) = pull_request_id.zip(number) else {
            sqlx::query(
                "UPDATE ref_operations SET status='uncertain',updated_at=now(),
                   detail=detail||'{\"recovery_error\":\"合并意图缺少有效合并请求信息\"}'::jsonb
                 WHERE tenant_id=current_tenant() AND id=$1",
            )
            .bind(operation.id)
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            recovered += 1;
            continue;
        };
        let dir = git::repo_git_dir(git_root, tenant, operation.repository_id);
        let Ok(refs) = git::all_refs(&dir).await else {
            tx.rollback().await?;
            continue;
        };
        match refs.get(target_ref).map(String::as_str) {
            Some(actual) if actual == old_oid => {
                sqlx::query(
                    "UPDATE ref_operations SET status='failed',updated_at=now(),
                       detail=detail||'{\"recovery_error\":\"实际 Git 引用未前进，未执行合并\"}'::jsonb
                     WHERE tenant_id=current_tenant() AND id=$1",
                )
                .bind(operation.id)
                .execute(&mut *tx)
                .await?;
            }
            Some(actual) if actual == new_oid => {
                let updated = sqlx::query(
                    "UPDATE pull_requests SET state='merged',merged_oid=$3,merge_method=$4,
                       merged_by=$5,merged_at=COALESCE(merged_at,now()),auto_merge=false,
                       auto_merge_error='',updated_at=now()
                     WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2
                       AND state='open' AND base_oid=$6",
                )
                .bind(operation.repository_id)
                .bind(pull_request_id)
                .bind(new_oid)
                .bind(&method)
                .bind(operation.actor_membership_id)
                .bind(old_oid)
                .execute(&mut *tx)
                .await?
                .rows_affected();
                if updated == 0 {
                    let already_merged: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM pull_requests
                         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2
                           AND state='merged' AND merged_oid=$3)",
                    )
                    .bind(operation.repository_id)
                    .bind(pull_request_id)
                    .bind(new_oid)
                    .fetch_one(&mut *tx)
                    .await?;
                    if !already_merged {
                        sqlx::query(
                            "UPDATE ref_operations SET status='uncertain',updated_at=now(),
                               detail=detail||'{\"recovery_error\":\"Git 已前进但合并请求版本不一致\"}'::jsonb
                             WHERE tenant_id=current_tenant() AND id=$1",
                        )
                        .bind(operation.id)
                        .execute(&mut *tx)
                        .await?;
                        tx.commit().await?;
                        recovered += 1;
                        continue;
                    }
                }
                record_event(
                    &mut tx,
                    operation.repository_id,
                    "pull_request.merged",
                    operation.actor_membership_id,
                    json!({
                        "operation_id":operation.id,
                        "pull_request_id":pull_request_id,
                        "number":number,
                        "ref":target_ref,
                        "old_oid":old_oid,
                        "new_oid":new_oid,
                        "merge_method":method,
                        "merged_oid":new_oid,
                        "recovered":true,
                    }),
                )
                .await
                .map_err(|error| std::io::Error::other(error.message()))?;
                sqlx::query(
                    "UPDATE issues SET state='closed',closed_at=now(),closed_by=$2,updated_at=now()
                     WHERE tenant_id=current_tenant() AND repository_id=$1 AND state='open'
                       AND id IN (SELECT issue_id FROM pull_request_issues
                                  WHERE tenant_id=current_tenant() AND pull_request_id=$3 AND closing)",
                )
                .bind(operation.repository_id)
                .bind(operation.actor_membership_id)
                .bind(pull_request_id)
                .execute(&mut *tx)
                .await?;
            }
            _ => {
                sqlx::query(
                    "UPDATE ref_operations SET status='uncertain',updated_at=now(),
                       detail=detail||jsonb_build_object('recovery_error','实际 Git 引用与合并意图不一致','actual_oid',$2)
                     WHERE tenant_id=current_tenant() AND id=$1",
                )
                .bind(operation.id)
                .bind(refs.get(target_ref))
                .execute(&mut *tx)
                .await?;
            }
        }
        if refs.get(target_ref).map(String::as_str) == Some(new_oid) {
            // Keep the operation row locked and pending until every downstream
            // has completed. A failure rolls back this transaction; idempotent
            // event and pipeline keys make the next recovery safe to retry.
            refresh_after_push(
                pool,
                git_root,
                tenant,
                operation.repository_id,
                target_ref,
                new_oid,
                operation.actor_membership_id,
            )
            .await
            .map_err(std::io::Error::other)?;
            crate::modules::pipeline::on_push(
                pool,
                git_root,
                tenant,
                operation.repository_id,
                target_ref,
                old_oid,
                new_oid,
                operation.actor_membership_id,
            )
            .await
            .map_err(std::io::Error::other)?;
            sqlx::query(
                "UPDATE ref_operations SET status='succeeded',updated_at=now()
                 WHERE tenant_id=current_tenant() AND id=$1 AND status='pending'",
            )
            .bind(operation.id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        recovered += 1;
    }
    Ok(recovered)
}

#[derive(FromRow)]
struct CheckRow {
    id: Uuid,
    name: String,
    head_oid: String,
    status: String,
    conclusion: Option<String>,
    source: String,
    details_url: String,
    attempt: i32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    creator_name: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct CheckView {
    id: Uuid,
    name: String,
    head_oid: String,
    status: String,
    conclusion: Option<String>,
    source: String,
    details_url: String,
    attempt: i32,
    creator_name: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Deserialize, IntoParams)]
struct CheckFilters {
    #[serde(default)]
    head_oid: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
}

#[utoipa::path(get,path="/repositories/{id}/checks",params(CheckFilters),responses((status=200,body=[CheckView]),(status=403),(status=404)))]
async fn checks(
    a: Auth,
    Path(id): Path<Uuid>,
    Query(filters): Query<CheckFilters>,
) -> Result<Json<Vec<CheckView>>> {
    let mut tx = a.tx;
    let access = load_repo(&mut tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let limit = filters.limit.unwrap_or(200).clamp(1, 500);
    let rows: Vec<CheckRow> = sqlx::query_as(
        "SELECT c.id,c.name,c.head_oid,c.status,c.conclusion,c.source,c.details_url,
           c.attempt,c.created_at,c.updated_at,m.name creator_name
         FROM check_runs c LEFT JOIN memberships m ON m.id=c.created_by
         WHERE c.tenant_id=current_tenant() AND c.repository_id=$1
           AND ($2::text IS NULL OR c.head_oid=$2)
           AND ($3::text IS NULL OR c.name=$3)
           AND ($4::text IS NULL OR c.status=$4)
         ORDER BY c.created_at DESC,c.id DESC LIMIT $5",
    )
    .bind(id)
    .bind(filters.head_oid.as_deref())
    .bind(filters.name.as_deref())
    .bind(filters.status.as_deref())
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|row| CheckView {
                id: row.id,
                name: row.name,
                head_oid: row.head_oid,
                status: row.status,
                conclusion: row.conclusion,
                source: row.source,
                details_url: row.details_url,
                attempt: row.attempt,
                creator_name: row.creator_name,
                created_at: row.created_at,
                updated_at: row.updated_at,
            })
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
struct CheckInput {
    name: String,
    head_oid: String,
    status: String,
    #[serde(default)]
    conclusion: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    details_url: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct CheckCreated {
    request_id: Uuid,
    check_id: Uuid,
    attempt: i32,
}

#[utoipa::path(post,path="/repositories/{id}/checks",request_body=CheckInput,responses((status=200,body=CheckCreated),(status=403),(status=404),(status=409),(status=422)))]
async fn check_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<CheckInput>,
) -> Result<Json<CheckCreated>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    access.require_writable()?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(field_error("name", "检查名称应为 1 到 80 个字符"));
    }
    if !git::valid_oid(&input.head_oid) {
        return Err(field_error("head_oid", "被测提交标识不合法"));
    }
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    if git::resolve_commit(&dir, &input.head_oid).await.is_err() {
        return Err(field_error("head_oid", "被测提交不存在"));
    }
    if !matches!(
        input.status.as_str(),
        "queued" | "in_progress" | "completed"
    ) {
        return Err(field_error(
            "status",
            "检查状态只能是 queued、in_progress 或 completed",
        ));
    }
    let conclusion = input
        .conclusion
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if let Some(value) = conclusion
        && !matches!(
            value,
            "success" | "failure" | "neutral" | "cancelled" | "skipped" | "timed_out"
        )
    {
        return Err(field_error("conclusion", "检查结论不合法"));
    }
    if input.status == "completed" && conclusion.is_none() {
        return Err(field_error("conclusion", "完成的检查必须填写结论"));
    }
    if input.status != "completed" && conclusion.is_some() {
        return Err(field_error("conclusion", "未完成的检查不能填写结论"));
    }
    let source = input.source.as_deref().unwrap_or("api").trim();
    if source.is_empty() || source.chars().count() > 80 {
        return Err(field_error("source", "检查来源应为 1 到 80 个字符"));
    }
    let details_url = input.details_url.as_deref().unwrap_or("").trim();
    if details_url.chars().count() > 500 || details_url.chars().any(char::is_control) {
        return Err(field_error("details_url", "详情地址不合法"));
    }
    let attempt: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(attempt),0)+1 FROM check_runs
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND head_oid=$2 AND name=$3",
    )
    .bind(id)
    .bind(&input.head_oid)
    .bind(name)
    .fetch_one(&mut *a.tx)
    .await?;
    let check_id: Uuid = sqlx::query_scalar(
        "INSERT INTO check_runs(tenant_id,repository_id,name,head_oid,status,conclusion,
           source,details_url,attempt,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(id)
    .bind(name)
    .bind(&input.head_oid)
    .bind(&input.status)
    .bind(conclusion)
    .bind(source)
    .bind(details_url)
    .bind(attempt)
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    record_event(
        &mut a.tx,
        id,
        "check_run.created",
        a.member,
        json!({
            "check_run_id":check_id,
            "name":name,
            "head_oid":input.head_oid,
            "status":input.status,
            "conclusion":conclusion,
        }),
    )
    .await?;
    let request_id = a.finish_id("repository.check.create", check_id).await?;
    Ok(Json(CheckCreated {
        request_id,
        check_id,
        attempt,
    }))
}

#[derive(FromRow)]
struct RefreshPull {
    id: Uuid,
    repository_id: Uuid,
    number: i32,
    source_repository_id: Uuid,
    source_branch: String,
    target_branch: String,
    head_oid: String,
    base_oid: String,
    merge_base_oid: Option<String>,
}

/// 推送成功后刷新受影响合并请求的提交、比较范围与评审轮次。
pub(crate) async fn refresh_after_push(
    pool: &PgPool,
    git_root: &FsPath,
    tenant: Uuid,
    repo_id: Uuid,
    reference: &str,
    new_oid: &str,
    actor: Uuid,
) -> std::result::Result<(), String> {
    let Some(branch) = reference.strip_prefix("refs/heads/") else {
        return Ok(());
    };
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文".to_owned())?;
    crate::modules::lock(&mut tx, tenant)
        .await
        .map_err(|_| "无法获取租户锁".to_owned())?;
    let rows: Vec<RefreshPull> = sqlx::query_as(
        "SELECT id,repository_id,number,source_repository_id,source_branch,target_branch,
           head_oid,base_oid,merge_base_oid
         FROM pull_requests
         WHERE tenant_id=current_tenant() AND state='open'
           AND ((repository_id=$1 AND target_branch=$2)
                OR (source_repository_id=$1 AND source_branch=$2))
         ORDER BY number",
    )
    .bind(repo_id)
    .bind(branch)
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    for row in rows {
        let target_repo_id = row.repository_id;
        let target_dir = git::repo_git_dir(git_root, tenant, target_repo_id);
        let refs = git::all_refs(&target_dir).await?;
        let source_push = row.source_repository_id == repo_id && row.source_branch == branch;
        let target_push = row.repository_id == repo_id && row.target_branch == branch;
        if source_push && new_oid == git::ZERO_OID {
            sqlx::query(
                "UPDATE pull_requests SET state='closed',closed_at=now(),closed_by=$3,updated_at=now()
                 WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
            )
            .bind(target_repo_id)
            .bind(row.id)
            .bind(actor)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
            record_event(
                &mut tx,
                target_repo_id,
                "pull_request.closed",
                actor,
                json!({"pull_request_id":row.id,"number":row.number,"source_deleted":true}),
            )
            .await
            .map_err(|_| "无法写入事件".to_owned())?;
            continue;
        }
        if target_push && new_oid == git::ZERO_OID {
            continue;
        }
        let base_oid = if target_push {
            new_oid.to_owned()
        } else {
            match refs.get(&format!("refs/heads/{}", row.target_branch)) {
                Some(oid) => oid.clone(),
                None => continue,
            }
        };
        let head_oid = if row.source_repository_id == target_repo_id {
            if source_push {
                new_oid.to_owned()
            } else {
                match refs.get(&format!("refs/heads/{}", row.source_branch)) {
                    Some(oid) => oid.clone(),
                    None => continue,
                }
            }
        } else {
            let source_dir = git::repo_git_dir(git_root, tenant, row.source_repository_id);
            let source_refs = git::all_refs(&source_dir).await?;
            let source_ref = format!("refs/heads/{}", row.source_branch);
            let Some(head) = source_refs.get(&source_ref).cloned() else {
                continue;
            };
            let destination = format!("refs/pull/{}/head", row.number);
            let fetched = git::git(
                &target_dir,
                &[
                    "fetch",
                    "--no-tags",
                    "--quiet",
                    &source_dir.to_string_lossy(),
                    &format!("+{source_ref}:{destination}"),
                ],
                None,
                &[],
            )
            .await;
            if !fetched.is_ok_and(|output| output.status.success()) {
                continue;
            }
            head
        };
        let merge_base_oid = git::git_maybe(&target_dir, &["merge-base", &base_oid, &head_oid])
            .await?
            .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
            .filter(|value| !value.is_empty());
        let (files_changed, additions, deletions) =
            diff_stats(&target_dir, &base_oid, &head_oid, merge_base_oid.as_deref()).await?;
        let round: i32 = sqlx::query_scalar(
            "SELECT COALESCE(max(round),0)+1 FROM review_rounds
             WHERE tenant_id=current_tenant() AND pull_request_id=$1",
        )
        .bind(row.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO review_rounds(tenant_id,repository_id,pull_request_id,round,
               head_oid,base_oid,merge_base_oid,created_by)
             VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(target_repo_id)
        .bind(row.id)
        .bind(round)
        .bind(&head_oid)
        .bind(&base_oid)
        .bind(&merge_base_oid)
        .bind(actor)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "UPDATE pull_requests SET base_oid=$3,head_oid=$4,merge_base_oid=$5,
               files_changed=$6,additions=$7,deletions=$8,updated_at=now()
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(target_repo_id)
        .bind(row.id)
        .bind(&base_oid)
        .bind(&head_oid)
        .bind(&merge_base_oid)
        .bind(files_changed)
        .bind(additions)
        .bind(deletions)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        record_event(
            &mut tx,
            target_repo_id,
            if source_push {
                "pull_request.synchronized"
            } else {
                "pull_request.base_changed"
            },
            actor,
            json!({
                "pull_request_id":row.id,
                "number":row.number,
                "round":round,
                "head_oid":head_oid,
                "base_oid":base_oid,
                "source_repository_id":row.source_repository_id,
            }),
        )
        .await
        .map_err(|_| "无法写入事件".to_owned())?;
        crate::modules::pipeline::on_pull_request(
            &mut tx,
            git_root,
            tenant,
            target_repo_id,
            row.id,
            &row.target_branch,
            &head_oid,
            &base_oid,
            actor,
        )
        .await
        .map_err(|_| "无法触发合并请求流水线".to_owned())?;
        let _ = (row.head_oid, row.base_oid, row.merge_base_oid);
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(())
}

/// 由 worker 执行条件自动合并；每次最多连续处理 8 个可合并请求。
pub(crate) async fn process_auto_merge(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let mut total = recover_merge_operations(pool, tenant, git_root).await?;
    for _ in 0..8 {
        let processed = process_auto_merge_once(pool, tenant, git_root).await?;
        total += processed;
        if processed == 0 {
            break;
        }
    }
    Ok(total)
}

async fn process_auto_merge_once(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &FsPath,
) -> std::result::Result<usize, Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    #[derive(FromRow)]
    struct Candidate {
        repository_id: Uuid,
        number: i32,
        requested_by: Uuid,
        method: String,
        delete_source: bool,
        message: String,
    }
    let candidate: Option<Candidate> = sqlx::query_as(
        "SELECT p.repository_id,p.number,p.auto_merge_requested_by requested_by,
           COALESCE(p.auto_merge_method,'merge') method,
           p.auto_merge_delete_source delete_source,p.auto_merge_message message
         FROM pull_requests p JOIN repositories r
           ON r.tenant_id=p.tenant_id AND r.id=p.repository_id
         WHERE p.tenant_id=current_tenant() AND p.auto_merge AND p.state='open'
           AND p.auto_merge_requested_by IS NOT NULL AND r.deleted_at IS NULL
         ORDER BY p.auto_merge_requested_at,p.created_at,p.id
         LIMIT 1 FOR UPDATE OF p SKIP LOCKED",
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(candidate) = candidate else {
        tx.commit().await?;
        return Ok(0);
    };
    let admin: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id
         WHERE mr.membership_id=$1 AND r.builtin)",
    )
    .bind(candidate.requested_by)
    .fetch_one(&mut *tx)
    .await?;
    let access = load_repo(
        &mut tx,
        candidate.requested_by,
        admin,
        candidate.repository_id,
        false,
    )
    .await
    .map_err(|error| std::io::Error::other(error.message()))?;
    let Some(access) = access else {
        tx.rollback().await?;
        disable_auto_merge(
            pool,
            tenant,
            candidate.repository_id,
            candidate.number,
            "发起自动合并的账号已无权访问仓库",
        )
        .await?;
        return Ok(1);
    };
    if let Err(error) = access.require_role("maintainer") {
        tx.rollback().await?;
        disable_auto_merge(
            pool,
            tenant,
            candidate.repository_id,
            candidate.number,
            error.message(),
        )
        .await?;
        return Ok(1);
    }
    let request_id = Uuid::new_v4();
    match perform_merge(
        pool,
        &mut tx,
        git_root,
        &access,
        candidate.repository_id,
        candidate.number,
        candidate.requested_by,
        admin,
        request_id,
        &candidate.method,
        None,
        None,
        candidate.delete_source,
        Some(candidate.message.as_str()),
    )
    .await
    {
        Ok(outcome) => {
            let actor: Option<String> = sqlx::query_scalar(
                "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id
                 WHERE m.id=$1",
            )
            .bind(candidate.requested_by)
            .fetch_optional(&mut *tx)
            .await?;
            if let Some(actor) = actor {
                sqlx::query(
                    "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,
                       result,request_id)
                     VALUES(current_tenant(),$1,$2,'repository.pull.auto_merge',$3,
                       'success',$4)",
                )
                .bind(candidate.requested_by)
                .bind(actor)
                .bind(format!("{}#{}", candidate.repository_id, candidate.number))
                .bind(request_id)
                .execute(&mut *tx)
                .await?;
            }
            tx.commit().await?;
            if let Err(error) = recover_merge_operations(pool, tenant, git_root).await {
                tracing::error!("finalize auto merge operation failed: {error}");
            }
            for operation_id in outcome.follow_up_operations {
                if let Err(error) =
                    super::ref_operation::recover_operation(pool, tenant, git_root, operation_id)
                        .await
                {
                    tracing::error!("finalize auto merge source branch deletion failed: {error}");
                }
            }
            Ok(1)
        }
        Err(error) => {
            let code = error.code();
            let message = error.message();
            let detail = error
                .detail_value()
                .map(|value| value.to_string())
                .unwrap_or_default();
            tx.rollback().await?;
            if code == "merge_blocked" {
                let detail: String = detail.chars().take(1000).collect();
                set_auto_merge_error(
                    pool,
                    tenant,
                    candidate.repository_id,
                    candidate.number,
                    &format!("{message} {detail}"),
                )
                .await?;
            } else {
                disable_auto_merge(
                    pool,
                    tenant,
                    candidate.repository_id,
                    candidate.number,
                    message,
                )
                .await?;
            }
            Ok(0)
        }
    }
}

async fn set_auto_merge_error(
    pool: &PgPool,
    tenant: Uuid,
    repository_id: Uuid,
    number: i32,
    message: &str,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    sqlx::query(
        "UPDATE pull_requests SET auto_merge_error=$3,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(repository_id)
    .bind(number)
    .bind(message.chars().take(2000).collect::<String>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn disable_auto_merge(
    pool: &PgPool,
    tenant: Uuid,
    repository_id: Uuid,
    number: i32,
    message: &str,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let mut tx = pool.begin().await?;
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| "无法设置租户上下文")?;
    sqlx::query(
        "UPDATE pull_requests SET auto_merge=false,auto_merge_error=$3,
           auto_merge_requested_by=NULL,auto_merge_requested_at=NULL,updated_at=now()
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(repository_id)
    .bind(number)
    .bind(message.chars().take(2000).collect::<String>())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Create a draft pull request for an agent's work branch. The PR is always a
/// draft and records the agent run in its body for independent review.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_agent_draft(
    tx: &mut Tx,
    git_root: &FsPath,
    tenant: Uuid,
    repo_id: Uuid,
    member: Uuid,
    source_branch: &str,
    target_branch: &str,
    base_oid: &str,
    head_oid: &str,
    title: &str,
    body: &str,
    agent_id: Uuid,
    run_id: Uuid,
    task_id: Uuid,
) -> Result<(Uuid, i32)> {
    if !git::valid_branch_name(source_branch) || !git::valid_branch_name(target_branch) {
        return Err(field_error("branch", "分支名称不合法"));
    }
    if source_branch == target_branch {
        return Err(field_error("branch", "工作分支不能与目标分支相同"));
    }
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 200 {
        return Err(field_error("title", "合并请求标题应为 1 到 200 个字符"));
    }
    let body = body.trim();
    if body.chars().count() > 100_000 {
        return Err(field_error("body", "合并请求正文过长"));
    }
    let dir = git::repo_git_dir(git_root, tenant, repo_id);
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    if refs
        .get(&format!("refs/heads/{target_branch}"))
        .map(String::as_str)
        != Some(base_oid)
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "目标分支已发生变化",
        ));
    }
    if refs
        .get(&format!("refs/heads/{source_branch}"))
        .map(String::as_str)
        != Some(head_oid)
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "工作分支已发生变化",
        ));
    }
    let merge_base_oid = git::git_maybe(&dir, &["merge-base", base_oid, head_oid])
        .await
        .map_err(|_| git_internal())?
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .filter(|value| !value.is_empty());
    let (files_changed, additions, deletions) =
        diff_stats(&dir, base_oid, head_oid, merge_base_oid.as_deref())
            .await
            .map_err(|_| git_internal())?;
    let body = format!(
        "{body}\n\n---\n由智能体生成的草稿：agent={agent_id}，任务={task_id}，运行={run_id}。"
    );
    let existing: Option<(Uuid, i32)> = sqlx::query_as(
        "SELECT id,number FROM pull_requests
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND source_branch=$2 AND target_branch=$3
           AND state='open' AND draft=true
         ORDER BY number DESC LIMIT 1",
    )
    .bind(repo_id)
    .bind(source_branch)
    .bind(target_branch)
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((pr_id, number)) = existing {
        sqlx::query(
            "UPDATE pull_requests SET title=$3,body=$4,base_oid=$5,head_oid=$6,
               merge_base_oid=$7,files_changed=$8,additions=$9,deletions=$10,updated_at=now()
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
        )
        .bind(repo_id)
        .bind(pr_id)
        .bind(title)
        .bind(&body)
        .bind(base_oid)
        .bind(head_oid)
        .bind(&merge_base_oid)
        .bind(files_changed)
        .bind(additions)
        .bind(deletions)
        .execute(&mut **tx)
        .await?;
        let round: i32 = sqlx::query_scalar(
            "SELECT COALESCE(max(round),0)+1 FROM review_rounds
             WHERE tenant_id=current_tenant() AND pull_request_id=$1",
        )
        .bind(pr_id)
        .fetch_one(&mut **tx)
        .await?;
        insert_round(
            tx,
            repo_id,
            pr_id,
            round,
            head_oid,
            base_oid,
            merge_base_oid.as_deref(),
            member,
        )
        .await?;
        record_event(
            tx,
            repo_id,
            "agent.pull_request.updated",
            member,
            json!({
                "pull_request_id": pr_id,
                "number": number,
                "agent_id": agent_id,
                "run_id": run_id,
                "task_id": task_id,
                "source_branch": source_branch,
                "target_branch": target_branch,
            }),
        )
        .await?;
        return Ok((pr_id, number));
    }
    let number: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(number),0)+1 FROM pull_requests
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(repo_id)
    .fetch_one(&mut **tx)
    .await?;
    let pr_id: Uuid = sqlx::query_scalar(
        "INSERT INTO pull_requests(tenant_id,repository_id,number,title,body,
           author_membership_id,source_repository_id,source_branch,target_branch,
           draft,base_oid,head_oid,merge_base_oid,labels,files_changed,additions,deletions)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7,$8,true,$9,$10,$11,'{}',$12,$13,$14)
         RETURNING id",
    )
    .bind(repo_id)
    .bind(number)
    .bind(title)
    .bind(&body)
    .bind(member)
    .bind(repo_id)
    .bind(source_branch)
    .bind(target_branch)
    .bind(base_oid)
    .bind(head_oid)
    .bind(&merge_base_oid)
    .bind(files_changed)
    .bind(additions)
    .bind(deletions)
    .fetch_one(&mut **tx)
    .await?;
    insert_round(
        tx,
        repo_id,
        pr_id,
        1,
        head_oid,
        base_oid,
        merge_base_oid.as_deref(),
        member,
    )
    .await?;
    record_event(
        tx,
        repo_id,
        "agent.pull_request.created",
        member,
        json!({
            "pull_request_id": pr_id,
            "number": number,
            "agent_id": agent_id,
            "run_id": run_id,
            "task_id": task_id,
            "source_branch": source_branch,
            "target_branch": target_branch,
        }),
    )
    .await?;
    Ok((pr_id, number))
}
