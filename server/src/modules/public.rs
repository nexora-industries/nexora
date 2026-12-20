use super::repository::{
    CommitView, FileView, SearchQuery, SearchResult, TreeEntry, TreeView, field_error,
    git_internal, parse_commits, read_file, resolve_ref, safe_path, search_repository_files,
};
use super::*;
use crate::git::{self, RuleSet};
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::Response;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::FromRow;
use tokio::io::AsyncReadExt;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(public_repository))
        .routes(routes!(public_tree))
        .routes(routes!(public_file))
        .routes(routes!(public_branches))
        .routes(routes!(public_tags))
        .routes(routes!(public_commits))
        .routes(routes!(public_search))
        .routes(routes!(public_issues))
        .routes(routes!(public_issue))
        .routes(routes!(public_pulls))
        .routes(routes!(public_pull))
        .routes(routes!(public_wiki))
        .routes(routes!(public_wiki_page))
        .routes(routes!(public_releases))
        .routes(routes!(public_release))
        .routes(routes!(public_release_asset))
        .routes(routes!(public_discussions))
        .routes(routes!(public_discussion))
}

struct PublicRepo {
    tenant: Uuid,
    id: Uuid,
    namespace: String,
    path: String,
    name: String,
    description: String,
    default_branch: String,
    archived: bool,
    rules: Vec<(String, RuleSet)>,
}

async fn load_public_repo(
    tx: &mut Tx,
    tenant_code: &str,
    namespace: &str,
    repo_path: &str,
) -> Result<Option<PublicRepo>> {
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT tenant_by_code($1)")
        .bind(tenant_code)
        .fetch_one(&mut **tx)
        .await?;
    let Some(tenant) = tenant else {
        return Ok(None);
    };
    scope(tx, tenant).await?;
    let active: Option<bool> = sqlx::query_scalar("SELECT active FROM tenants WHERE id=$1")
        .bind(tenant)
        .fetch_optional(&mut **tx)
        .await?;
    if active != Some(true) {
        return Ok(None);
    }
    let row: Option<(Uuid, String, String, String, String, String, bool)> = sqlx::query_as(
        "SELECT id,namespace,path,name,description,default_branch,archived
         FROM repositories
         WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2
           AND deleted_at IS NULL AND visibility='public'",
    )
    .bind(namespace)
    .bind(repo_path)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((id, namespace, path, name, description, default_branch, archived)) = row else {
        return Ok(None);
    };
    let rule_rows: Vec<(String, Value)> = sqlx::query_as(
        "SELECT pattern,rules FROM ref_rules
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    let rules = rule_rows
        .into_iter()
        .map(|(pattern, value)| {
            (
                pattern,
                serde_json::from_value::<RuleSet>(value).unwrap_or_default(),
            )
        })
        .collect();
    Ok(Some(PublicRepo {
        tenant,
        id,
        namespace,
        path,
        name,
        description,
        default_branch,
        archived,
        rules,
    }))
}

fn public_not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not_found", "公开仓库不存在")
}

#[derive(Serialize, ToSchema)]
struct PublicRepository {
    tenant_code: String,
    namespace: String,
    path: String,
    name: String,
    description: String,
    default_branch: String,
    archived: bool,
    clone_url: String,
    ssh_url: String,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}",responses((status=200,body=PublicRepository),(status=404)))]
async fn public_repository(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
) -> Result<Json<PublicRepository>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let clone_url = format!(
        "{}/{}/{}/{}.git",
        app.git_base().trim_end_matches('/'),
        tenant_code,
        namespace,
        repo.path
    );
    let ssh_url = format!(
        "{}/{}/{}/{}.git",
        app.ssh_base().trim_end_matches('/'),
        tenant_code,
        namespace,
        repo.path
    );
    Ok(Json(PublicRepository {
        tenant_code,
        namespace: repo.namespace,
        path: repo.path.clone(),
        name: repo.name,
        description: repo.description,
        default_branch: repo.default_branch,
        archived: repo.archived,
        clone_url,
        ssh_url,
    }))
}

#[derive(Deserialize, IntoParams)]
struct PublicRefQuery {
    #[serde(rename = "ref", default)]
    reference: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/tree",params(PublicRefQuery),responses((status=200,body=TreeView),(status=404),(status=422)))]
async fn public_tree(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
    Query(query): Query<PublicRefQuery>,
) -> Result<Json<TreeView>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let dir = git::repo_git_dir(app.git_root(), repo.tenant, repo.id);
    let reference = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&repo.default_branch)
        .to_owned();
    let commit = resolve_ref(&dir, &reference).await?;
    let path = query
        .path
        .as_deref()
        .unwrap_or("")
        .trim_matches('/')
        .to_owned();
    if !path.is_empty() && !safe_path(&path) {
        return Err(field_error("path", "目录路径不合法"));
    }
    let tree_spec = if path.is_empty() {
        format!("{commit}^{{tree}}")
    } else {
        format!("{commit}:{path}")
    };
    let tree_oid = git::git_text(&dir, &["rev-parse", "--verify", &tree_spec])
        .await
        .map_err(|_| {
            Error::detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "目录不存在",
                json!({"field_errors": {"path": "目录不存在"}}),
            )
        })?;
    let kind = git::git_text(&dir, &["cat-file", "-t", &tree_oid])
        .await
        .map_err(|_| git_internal())?;
    if kind != "tree" {
        return Err(field_error("path", "该路径不是目录"));
    }
    let listing = git::git_ok(&dir, &["ls-tree", "-l", "-z", &tree_oid])
        .await
        .map_err(|_| git_internal())?;
    let mut entries = Vec::new();
    for entry in listing.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(tab) = entry.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let name = String::from_utf8_lossy(&entry[tab + 1..]).into_owned();
        let meta = String::from_utf8_lossy(&entry[..tab]);
        let mut fields = meta.split_whitespace();
        let mode = fields.next().unwrap_or("").to_owned();
        let object_type = fields.next().unwrap_or("blob");
        let oid = fields.next().unwrap_or("").to_owned();
        let size = fields.next().and_then(|value| value.parse::<i64>().ok());
        let kind = match object_type {
            "tree" => "directory",
            "blob" => "file",
            "commit" => "submodule",
            other => other,
        };
        entries.push(TreeEntry {
            path: if path.is_empty() {
                name.clone()
            } else {
                format!("{path}/{name}")
            },
            name,
            mode,
            kind: kind.to_owned(),
            oid,
            size,
        });
    }
    entries.sort_by(|a, b| {
        (a.kind != "directory")
            .cmp(&(b.kind != "directory"))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let readme_entry = entries.iter().find(|entry| {
        entry.kind == "file"
            && matches!(
                entry.name.to_ascii_lowercase().as_str(),
                "readme.md" | "readme" | "readme.txt"
            )
    });
    let readme = match readme_entry {
        Some(entry) => Some(read_file(&dir, &commit, &entry.path).await?),
        None => None,
    };
    Ok(Json(TreeView {
        reference,
        commit,
        oid: tree_oid,
        path,
        entries,
        readme,
    }))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/file",params(PublicRefQuery),responses((status=200,body=FileView),(status=404),(status=422)))]
async fn public_file(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
    Query(query): Query<PublicRefQuery>,
) -> Result<Json<FileView>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let dir = git::repo_git_dir(app.git_root(), repo.tenant, repo.id);
    let reference = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&repo.default_branch)
        .to_owned();
    let commit = resolve_ref(&dir, &reference).await?;
    let path = query.path.as_deref().unwrap_or("");
    Ok(Json(read_file(&dir, &commit, path).await?))
}

#[derive(Serialize, ToSchema)]
struct PublicBranch {
    name: String,
    oid: String,
    author: String,
    email: String,
    authored_at: String,
    subject: String,
    protected: bool,
    default: bool,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/branches",responses((status=200,body=[PublicBranch]),(status=404)))]
async fn public_branches(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
) -> Result<Json<Vec<PublicBranch>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let dir = git::repo_git_dir(app.git_root(), repo.tenant, repo.id);
    let text = git::git_text(
        &dir,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(authorname)%00%(authoremail)%00%(authordate:iso-strict)%00%(subject)%00",
            "refs/heads",
        ],
    )
    .await
    .map_err(|_| git_internal())?;
    let mut branches = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\0').collect();
        if fields.len() < 6 {
            continue;
        }
        let Some(name) = fields[0].strip_prefix("refs/heads/") else {
            continue;
        };
        let effective = git::effective_rules(&repo.rules, fields[0]);
        branches.push(PublicBranch {
            name: name.to_owned(),
            oid: fields[1].to_owned(),
            author: fields[2].to_owned(),
            email: fields[3].to_owned(),
            authored_at: fields[4].to_owned(),
            subject: fields[5].to_owned(),
            protected: effective.require_pr,
            default: name == repo.default_branch,
        });
    }
    Ok(Json(branches))
}

#[derive(Serialize, ToSchema)]
struct PublicTag {
    name: String,
    oid: String,
    target: String,
    annotated: bool,
    tagger: String,
    created_at: String,
    subject: String,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/tags",responses((status=200,body=[PublicTag]),(status=404)))]
async fn public_tags(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
) -> Result<Json<Vec<PublicTag>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let dir = git::repo_git_dir(app.git_root(), repo.tenant, repo.id);
    let text = git::git_text(
        &dir,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(*objectname)%00%(objecttype)%00%(taggername)%00%(taggerdate:iso-strict)%00%(creatordate:iso-strict)%00%(contents:subject)%00",
            "refs/tags",
        ],
    )
    .await
    .map_err(|_| git_internal())?;
    let mut tags = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\0').collect();
        if fields.len() < 8 {
            continue;
        }
        let Some(name) = fields[0].strip_prefix("refs/tags/") else {
            continue;
        };
        let annotated = fields[3] == "tag";
        tags.push(PublicTag {
            name: name.to_owned(),
            oid: fields[1].to_owned(),
            target: if annotated && !fields[2].is_empty() {
                fields[2].to_owned()
            } else {
                fields[1].to_owned()
            },
            annotated,
            tagger: fields[4].to_owned(),
            created_at: if annotated {
                fields[5].to_owned()
            } else {
                fields[6].to_owned()
            },
            subject: fields[7].to_owned(),
        });
    }
    Ok(Json(tags))
}

#[derive(Deserialize, IntoParams)]
struct PublicCommitsQuery {
    #[serde(rename = "ref", default)]
    reference: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/commits",params(PublicCommitsQuery),responses((status=200,body=[CommitView]),(status=404),(status=422)))]
async fn public_commits(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
    Query(query): Query<PublicCommitsQuery>,
) -> Result<Json<Vec<CommitView>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let dir = git::repo_git_dir(app.git_root(), repo.tenant, repo.id);
    let explicit = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let reference = explicit
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| repo.default_branch.clone());
    let commit = match git::resolve_commit(&dir, &reference).await {
        Ok(commit) => commit,
        Err(_) => {
            if explicit.is_none() {
                let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
                if refs.is_empty() {
                    return Ok(Json(Vec::new()));
                }
            }
            return Err(Error::detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "引用或提交不存在",
                json!({"field_errors": {"ref": "引用或提交不存在"}}),
            ));
        }
    };
    let limit = query.limit.unwrap_or(30).clamp(1, 100);
    let limit_text = limit.to_string();
    let mut args = vec![
        "log",
        "-n",
        &limit_text,
        "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%aI%x1f%s%x1f%G?%x1f%GS%x1e",
        &commit,
        "--",
    ];
    let path = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(path) = path {
        if !safe_path(path) {
            return Err(field_error("path", "路径不合法"));
        }
        args.push(path);
    }
    let text = git::git_text(&dir, &args)
        .await
        .map_err(|_| git_internal())?;
    Ok(Json(parse_commits(&text)))
}
#[derive(FromRow, Serialize, ToSchema)]
struct PublicIssue {
    number: i32,
    title: String,
    kind: String,
    state: String,
    labels: Vec<String>,
    author_name: String,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct PublicIssueComment {
    author_name: String,
    body: String,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct PublicIssueDetail {
    issue: PublicIssue,
    body: String,
    comments: Vec<PublicIssueComment>,
}

#[derive(Deserialize, IntoParams)]
struct PublicListQuery {
    #[serde(default)]
    state: Option<String>,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/search",params(SearchQuery),responses((status=200,body=SearchResult),(status=404),(status=422)))]
async fn public_search(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResult>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let dir = git::repo_git_dir(app.git_root(), repo.tenant, repo.id);
    Ok(Json(
        search_repository_files(&dir, &repo.default_branch, &query).await?,
    ))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/issues",params(PublicListQuery),responses((status=200,body=[PublicIssue]),(status=404)))]
async fn public_issues(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
    Query(query): Query<PublicListQuery>,
) -> Result<Json<Vec<PublicIssue>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let state = query
        .state
        .as_deref()
        .map(str::trim)
        .filter(|value| matches!(*value, "open" | "closed"));
    let rows: Vec<PublicIssue> = sqlx::query_as(
        "SELECT i.number,i.title,i.kind,i.state,i.labels,m.name author_name,
           i.created_at,i.updated_at
         FROM issues i
         JOIN memberships m ON m.id=i.author_membership_id
         WHERE i.tenant_id=current_tenant() AND i.repository_id=$1
           AND ($2::text IS NULL OR i.state=$2)
         ORDER BY i.created_at DESC,i.id LIMIT 200",
    )
    .bind(repo.id)
    .bind(state)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/issues/{number}",responses((status=200,body=PublicIssueDetail),(status=404)))]
async fn public_issue(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path, number)): Path<(String, String, String, i32)>,
) -> Result<Json<PublicIssueDetail>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let issue: Option<PublicIssue> = sqlx::query_as(
        "SELECT i.number,i.title,i.kind,i.state,i.labels,m.name author_name,
           i.created_at,i.updated_at
         FROM issues i
         JOIN memberships m ON m.id=i.author_membership_id
         WHERE i.tenant_id=current_tenant() AND i.repository_id=$1 AND i.number=$2",
    )
    .bind(repo.id)
    .bind(number)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(issue) = issue else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "议题不存在"));
    };
    let body: String = sqlx::query_scalar(
        "SELECT body FROM issues WHERE tenant_id=current_tenant()
         AND repository_id=$1 AND number=$2",
    )
    .bind(repo.id)
    .bind(number)
    .fetch_one(&mut *tx)
    .await?;
    let issue_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM issues WHERE tenant_id=current_tenant()
         AND repository_id=$1 AND number=$2",
    )
    .bind(repo.id)
    .bind(number)
    .fetch_one(&mut *tx)
    .await?;
    let comments: Vec<PublicIssueComment> = sqlx::query_as(
        "SELECT m.name author_name,c.body,c.created_at
         FROM issue_comments c JOIN memberships m ON m.id=c.author_membership_id
         WHERE c.tenant_id=current_tenant() AND c.issue_id=$1
         ORDER BY c.created_at,c.id",
    )
    .bind(issue_id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(PublicIssueDetail {
        issue,
        body,
        comments,
    }))
}

#[derive(FromRow, Serialize, ToSchema)]
struct PublicPull {
    number: i32,
    title: String,
    state: String,
    draft: bool,
    author_name: String,
    source_branch: String,
    target_branch: String,
    labels: Vec<String>,
    merged_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct PublicPullDetail {
    pull: PublicPull,
    body: String,
    base_oid: String,
    head_oid: String,
    merged_oid: Option<String>,
    merge_method: Option<String>,
    files_changed: i32,
    additions: i32,
    deletions: i32,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/pulls",params(PublicListQuery),responses((status=200,body=[PublicPull]),(status=404)))]
async fn public_pulls(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
    Query(query): Query<PublicListQuery>,
) -> Result<Json<Vec<PublicPull>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let state = query
        .state
        .as_deref()
        .map(str::trim)
        .filter(|value| matches!(*value, "open" | "closed" | "merged"));
    let rows: Vec<PublicPull> = sqlx::query_as(
        "SELECT p.number,p.title,p.state,p.draft,m.name author_name,p.source_branch,
           p.target_branch,p.labels,p.merged_at,p.created_at,p.updated_at
         FROM pull_requests p
         JOIN memberships m ON m.id=p.author_membership_id
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1
           AND ($2::text IS NULL OR p.state=$2)
         ORDER BY p.created_at DESC,p.id LIMIT 200",
    )
    .bind(repo.id)
    .bind(state)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/pulls/{number}",responses((status=200,body=PublicPullDetail),(status=404)))]
async fn public_pull(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path, number)): Path<(String, String, String, i32)>,
) -> Result<Json<PublicPullDetail>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let pull: Option<PublicPull> = sqlx::query_as(
        "SELECT p.number,p.title,p.state,p.draft,m.name author_name,p.source_branch,
           p.target_branch,p.labels,p.merged_at,p.created_at,p.updated_at
         FROM pull_requests p
         JOIN memberships m ON m.id=p.author_membership_id
         WHERE p.tenant_id=current_tenant() AND p.repository_id=$1 AND p.number=$2",
    )
    .bind(repo.id)
    .bind(number)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(pull) = pull else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "合并请求不存在",
        ));
    };
    let (body, base_oid, head_oid, merged_oid, merge_method, files_changed, additions, deletions): (
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        i32,
        i32,
        i32,
    ) = sqlx::query_as(
        "SELECT body,base_oid,head_oid,merged_oid,merge_method,
           files_changed,additions,deletions
         FROM pull_requests
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(repo.id)
    .bind(number)
    .fetch_one(&mut *tx)
    .await?;
    Ok(Json(PublicPullDetail {
        pull,
        body,
        base_oid,
        head_oid,
        merged_oid,
        merge_method,
        files_changed,
        additions,
        deletions,
    }))
}

#[derive(FromRow)]
struct PublicWikiRow {
    id: Uuid,
    slug: String,
    title: String,
    body: String,
    version: i32,
    source_commit_oid: Option<String>,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct PublicWikiPage {
    slug: String,
    title: String,
    version: i32,
    updated_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct PublicWikiRevision {
    version: i32,
    title: String,
    creation: bool,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct PublicWikiDetail {
    slug: String,
    title: String,
    body: String,
    version: i32,
    source_commit_oid: Option<String>,
    updated_at: DateTime<Utc>,
    revisions: Vec<PublicWikiRevision>,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/wiki",responses((status=200,body=[PublicWikiPage]),(status=404)))]
async fn public_wiki(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
) -> Result<Json<Vec<PublicWikiPage>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let rows: Vec<PublicWikiPage> = sqlx::query_as(
        "SELECT slug,title,version,updated_at FROM wiki_pages
         WHERE tenant_id=current_tenant() AND repository_id=$1
         ORDER BY slug LIMIT 200",
    )
    .bind(repo.id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/wiki/{slug}",responses((status=200,body=PublicWikiDetail),(status=404)))]
async fn public_wiki_page(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path, slug)): Path<(String, String, String, String)>,
) -> Result<Json<PublicWikiDetail>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let row: Option<PublicWikiRow> = sqlx::query_as(
        "SELECT id,slug,title,body,version,source_commit_oid,updated_at
             FROM wiki_pages
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND slug=$2",
    )
    .bind(repo.id)
    .bind(&slug)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(PublicWikiRow {
        id,
        slug,
        title,
        body,
        version,
        source_commit_oid,
        updated_at,
    }) = row
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "Wiki 页面不存在",
        ));
    };
    let revision_rows: Vec<(i32, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT version,title,created_at FROM wiki_revisions
         WHERE tenant_id=current_tenant() AND page_id=$1
         ORDER BY version DESC LIMIT 50",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let revisions = revision_rows
        .into_iter()
        .map(|(version, title, created_at)| PublicWikiRevision {
            version,
            title,
            creation: version == 1,
            created_at,
        })
        .collect();
    Ok(Json(PublicWikiDetail {
        slug,
        title,
        body,
        version,
        source_commit_oid,
        updated_at,
        revisions,
    }))
}

#[derive(FromRow, Serialize, ToSchema)]
struct PublicRelease {
    id: Uuid,
    tag_name: String,
    name: String,
    prerelease: bool,
    published_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[derive(FromRow, Serialize, ToSchema)]
struct PublicReleaseAsset {
    id: Uuid,
    name: String,
    size: i64,
    sha256: String,
    download_url: String,
}

#[derive(Serialize, ToSchema)]
struct PublicReleaseDetail {
    release: PublicRelease,
    body: String,
    changelog: String,
    assets: Vec<PublicReleaseAsset>,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/releases",responses((status=200,body=[PublicRelease]),(status=404)))]
async fn public_releases(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
) -> Result<Json<Vec<PublicRelease>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let rows: Vec<PublicRelease> = sqlx::query_as(
        "SELECT id,tag_name,name,prerelease,published_at,created_at
         FROM releases
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND published_at IS NOT NULL AND withdrawn_at IS NULL
         ORDER BY published_at DESC NULLS LAST,created_at DESC LIMIT 100",
    )
    .bind(repo.id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/releases/{release_id}",responses((status=200,body=PublicReleaseDetail),(status=404)))]
async fn public_release(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path, release_id)): Path<(String, String, String, Uuid)>,
) -> Result<Json<PublicReleaseDetail>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let release: Option<PublicRelease> = sqlx::query_as(
        "SELECT id,tag_name,name,prerelease,published_at,created_at
         FROM releases
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2
           AND published_at IS NOT NULL AND withdrawn_at IS NULL",
    )
    .bind(repo.id)
    .bind(release_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(release) = release else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "发行版不存在",
        ));
    };
    let (body, changelog): (String, String) = sqlx::query_as(
        "SELECT body,changelog FROM releases
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND id=$2",
    )
    .bind(repo.id)
    .bind(release_id)
    .fetch_one(&mut *tx)
    .await?;
    let asset_rows: Vec<(Uuid, String, i64, String)> = sqlx::query_as(
        "SELECT id,name,size,sha256 FROM release_assets
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND release_id=$2
         ORDER BY name,id",
    )
    .bind(repo.id)
    .bind(release_id)
    .fetch_all(&mut *tx)
    .await?;
    let assets = asset_rows
        .into_iter()
        .map(|(id, name, size, sha256)| PublicReleaseAsset {
            id,
            name,
            size,
            sha256,
            download_url: format!(
                "/api/v1/public/repositories/{tenant_code}/{namespace}/{repo_path}/releases/{release_id}/assets/{id}"
            ),
        })
        .collect();
    Ok(Json(PublicReleaseDetail {
        release,
        body,
        changelog,
        assets,
    }))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/releases/{release_id}/assets/{asset_id}",responses((status=200),(status=404)))]
async fn public_release_asset(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path, release_id, asset_id)): Path<(
        String,
        String,
        String,
        Uuid,
        Uuid,
    )>,
) -> Result<Response> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let asset: Option<(String, String)> = sqlx::query_as(
        "SELECT a.name,a.storage_path FROM release_assets a
         JOIN releases r ON r.id=a.release_id AND r.tenant_id=a.tenant_id
         WHERE a.tenant_id=current_tenant() AND a.repository_id=$1
           AND a.release_id=$2 AND a.id=$3
           AND r.published_at IS NOT NULL AND r.withdrawn_at IS NULL",
    )
    .bind(repo.id)
    .bind(release_id)
    .bind(asset_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some((name, storage_path)) = asset else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "发行附件不存在",
        ));
    };
    let file = tokio::fs::File::open(app.git_root().join(storage_path))
        .await
        .map_err(|_| Error::new(StatusCode::NOT_FOUND, "not_found", "发行附件文件不存在"))?;
    let size = file.metadata().await.map(|m| m.len()).unwrap_or(0);
    let stream = futures_util::stream::unfold(file, |mut file| async move {
        let mut buffer = vec![0u8; 64 * 1024];
        match file.read(&mut buffer).await {
            Ok(0) => None,
            Ok(count) => {
                buffer.truncate(count);
                Some((Ok::<Vec<u8>, std::io::Error>(buffer), file))
            }
            Err(error) => Some((Err(error), file)),
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_LENGTH, size)
        .header(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", name.replace('"', "")),
        )
        .body(Body::from_stream(stream))
        .map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "发行附件下载失败",
            )
        })
}
#[derive(Serialize, ToSchema, FromRow)]
struct PublicDiscussion {
    number: i32,
    title: String,
    body: String,
    category: String,
    pinned: bool,
    author_name: String,
    post_count: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct PublicDiscussionPost {
    author_name: String,
    body: String,
    accepted: bool,
    created_at: DateTime<Utc>,
}

#[derive(Serialize, ToSchema)]
struct PublicDiscussionDetail {
    topic: PublicDiscussion,
    posts: Vec<PublicDiscussionPost>,
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/discussions",responses((status=200,body=[PublicDiscussion]),(status=404)))]
async fn public_discussions(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path)): Path<(String, String, String)>,
) -> Result<Json<Vec<PublicDiscussion>>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let rows: Vec<PublicDiscussion> = sqlx::query_as(
        "SELECT d.number,d.title,d.body,d.category,d.pinned,m.name author_name,
           (SELECT count(*) FROM discussion_posts p
            WHERE p.tenant_id=d.tenant_id AND p.topic_id=d.id) post_count,
           d.created_at,d.updated_at
         FROM discussion_topics d JOIN memberships m ON m.id=d.created_by
         WHERE d.tenant_id=current_tenant() AND d.repository_id=$1
         ORDER BY d.pinned DESC,d.created_at DESC LIMIT 200",
    )
    .bind(repo.id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(rows))
}

#[utoipa::path(get,path="/public/repositories/{tenant}/{namespace}/{path}/discussions/{number}",responses((status=200,body=PublicDiscussionDetail),(status=404)))]
async fn public_discussion(
    State(app): State<App>,
    Path((tenant_code, namespace, repo_path, number)): Path<(String, String, String, i32)>,
) -> Result<Json<PublicDiscussionDetail>> {
    let mut tx = app.pool().begin().await?;
    let repo = load_public_repo(&mut tx, &tenant_code, &namespace, &repo_path)
        .await?
        .ok_or_else(public_not_found)?;
    let topic: Option<PublicDiscussion> = sqlx::query_as(
        "SELECT d.number,d.title,d.body,d.category,d.pinned,m.name author_name,
           (SELECT count(*) FROM discussion_posts p
            WHERE p.tenant_id=d.tenant_id AND p.topic_id=d.id) post_count,
           d.created_at,d.updated_at
         FROM discussion_topics d JOIN memberships m ON m.id=d.created_by
         WHERE d.tenant_id=current_tenant() AND d.repository_id=$1 AND d.number=$2",
    )
    .bind(repo.id)
    .bind(number)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(topic) = topic else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "讨论不存在"));
    };
    let topic_id: Uuid = sqlx::query_scalar(
        "SELECT id FROM discussion_topics
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND number=$2",
    )
    .bind(repo.id)
    .bind(number)
    .fetch_one(&mut *tx)
    .await?;
    let post_rows: Vec<(String, String, bool, DateTime<Utc>)> = sqlx::query_as(
        "SELECT m.name,p.body,COALESCE(d.accepted_post_id=p.id,false),p.created_at
         FROM discussion_posts p
         JOIN discussion_topics d ON d.id=p.topic_id
         JOIN memberships m ON m.id=p.author_membership_id
         WHERE p.tenant_id=current_tenant() AND p.topic_id=$1
         ORDER BY p.created_at,p.id",
    )
    .bind(topic_id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(Json(PublicDiscussionDetail {
        topic,
        posts: post_rows
            .into_iter()
            .map(
                |(author_name, body, accepted, created_at)| PublicDiscussionPost {
                    author_name,
                    body,
                    accepted,
                    created_at,
                },
            )
            .collect(),
    }))
}
