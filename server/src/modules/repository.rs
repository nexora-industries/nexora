use super::ref_operation::{self, RefIntent};
use super::*;
use crate::git::{self, RuleSet};
use axum::extract::{Query, State};
use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD},
};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use utoipa::IntoParams;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(repositories, repository_create))
        .routes(routes!(repository_get, repository_patch, repository_delete))
        .routes(routes!(repository_restore))
        .routes(routes!(publication_review))
        .routes(routes!(repository_grants, repository_grant_create))
        .routes(routes!(repository_grant_delete))
        .routes(routes!(repository_rules, repository_rules_update))
        .routes(routes!(repository_tree))
        .routes(routes!(repository_file, repository_file_commit))
        .routes(routes!(repository_search))
        .routes(routes!(repository_blame))
        .routes(routes!(repository_submodules))
        .routes(routes!(repository_commits))
        .routes(routes!(repository_compare))
        .routes(routes!(
            repository_branches,
            repository_branch_create,
            repository_branch_delete
        ))
        .routes(routes!(
            repository_tags,
            repository_tag_create,
            repository_tag_delete
        ))
        .routes(routes!(repository_events))
        .routes(routes!(repository_tokens, token_create))
        .routes(routes!(token_rotate, token_delete))
        .routes(routes!(repository_ssh_keys, ssh_key_create))
        .routes(routes!(ssh_key_delete))
}

pub(crate) fn repo_not_found() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not_found", "仓库不存在")
}
pub(crate) fn denied() -> Error {
    Error::new(StatusCode::FORBIDDEN, "forbidden", "当前账号没有此权限")
}
pub(crate) fn field_error(field: &str, message: &str) -> Error {
    Error::detail(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_input",
        "输入不符合要求",
        json!({"field_errors": {field: message}}),
    )
}
pub(crate) fn git_internal() -> Error {
    Error::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "internal_error",
        "Git 仓库读取失败",
    )
}

#[derive(FromRow, Clone)]
pub(crate) struct RepoRow {
    pub(crate) id: Uuid,
    pub(crate) tenant_id: Uuid,
    pub(crate) namespace: String,
    pub(crate) path: String,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) visibility: String,
    pub(crate) default_branch: String,
    pub(crate) archived: bool,
    pub(crate) mirror_read_only: bool,
    pub(crate) deleted: bool,
    pub(crate) purge_after: Option<DateTime<Utc>>,
    pub(crate) artifact_retention_days: i32,
    pub(crate) created_by: Uuid,
    pub(crate) rule_version: i32,
    pub(crate) quota_bytes: i64,
    pub(crate) disk_bytes: i64,
    pub(crate) tenant_code: String,
    pub(crate) grant_role: Option<String>,
    pub(crate) review_eligible: Option<bool>,
    pub(crate) admin_override: bool,
    pub(crate) fork_source_repository_id: Option<Uuid>,
    pub(crate) fork_source_commit_oid: Option<String>,
    pub(crate) fork_synced_at: Option<DateTime<Utc>>,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) updated_at: DateTime<Utc>,
}

pub(crate) struct RepoAccess {
    pub(crate) row: RepoRow,
    pub(crate) role: Option<String>,
    pub(crate) can_review: bool,
    pub(crate) rules: Vec<(String, RuleSet)>,
}

impl RepoAccess {
    pub(crate) fn can_read(&self) -> bool {
        self.role.is_some()
            || self.row.admin_override
            || self.row.visibility == "tenant"
            || self.row.visibility == "public"
    }
    pub(crate) fn require_read(&self) -> Result<()> {
        if self.can_read() {
            Ok(())
        } else {
            Err(denied())
        }
    }
    pub(crate) fn require_writable(&self) -> Result<()> {
        if self.row.mirror_read_only {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "镜像仓库本地只读，停止写入",
            ));
        }
        if self.row.archived {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "仓库已归档，停止写入",
            ));
        }
        Ok(())
    }
    pub(crate) fn require_role(&self, minimum: &str) -> Result<()> {
        let rank = self.role.as_deref().map(git::role_rank).unwrap_or(0);
        if rank >= git::role_rank(minimum) {
            Ok(())
        } else {
            Err(Error::new(
                StatusCode::FORBIDDEN,
                "forbidden",
                "当前仓库角色不能执行此操作",
            ))
        }
    }
}

pub(crate) fn access_from_row(row: RepoRow, rules: Vec<(String, RuleSet)>) -> RepoAccess {
    let role = if row.admin_override {
        Some("admin".to_owned())
    } else {
        row.grant_role.clone()
    };
    let can_review = row.admin_override
        || row.review_eligible.unwrap_or(false)
        || role.as_deref().map(git::role_rank).unwrap_or(0) >= git::role_rank("maintainer");
    RepoAccess {
        row,
        role,
        can_review,
        rules,
    }
}

pub(crate) async fn load_repo(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    id: Uuid,
    include_deleted: bool,
) -> Result<Option<RepoAccess>> {
    let row: Option<RepoRow> = sqlx::query_as(
        "SELECT r.id,r.tenant_id,r.namespace,r.path,r.name,r.description,r.visibility,
           r.default_branch,r.archived,r.mirror_read_only,(r.deleted_at IS NOT NULL) deleted,
           r.purge_after,r.artifact_retention_days,r.created_by,
           r.rule_version,r.quota_bytes,r.disk_bytes,t.code tenant_code,
           g.role grant_role,g.review_eligible,$2::bool admin_override,
           r.fork_source_repository_id,r.fork_source_commit_oid,r.fork_synced_at,
           r.created_at,r.updated_at
         FROM repositories r JOIN tenants t ON t.id=r.tenant_id
         LEFT JOIN repository_grants g ON g.tenant_id=r.tenant_id AND g.repository_id=r.id
           AND g.membership_id=$1 AND (g.expires_at IS NULL OR g.expires_at>now())
         WHERE r.id=$3",
    )
    .bind(member)
    .bind(admin)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    if row.deleted && !include_deleted {
        return Ok(None);
    }
    if row.fork_source_repository_id.is_some()
        && !fork_upstream_readable(
            tx,
            member,
            row.admin_override,
            row.fork_source_repository_id,
        )
        .await?
    {
        return Ok(None);
    }
    let values: Vec<(String, Value)> = sqlx::query_as(
        "SELECT pattern,rules FROM ref_rules
         WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY pattern",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await?;
    let rules = values
        .into_iter()
        .map(|(pattern, value)| {
            (
                pattern,
                serde_json::from_value::<RuleSet>(value).unwrap_or_default(),
            )
        })
        .collect();
    Ok(Some(access_from_row(row, rules)))
}

pub(crate) fn visibility_rank(value: &str) -> u8 {
    match value {
        "private" => 0,
        "tenant" => 1,
        "public" => 2,
        _ => 0,
    }
}

async fn fork_upstream_readable(
    tx: &mut Tx,
    member: Uuid,
    admin: bool,
    mut source: Option<Uuid>,
) -> Result<bool> {
    if admin {
        return Ok(true);
    }
    let mut depth = 0;
    while let Some(source_id) = source {
        if depth > 32 {
            return Ok(false);
        }
        let info: Option<(String, Option<String>, Option<Uuid>)> = sqlx::query_as(
            "SELECT r.visibility,g.role,r.fork_source_repository_id
             FROM repositories r
             LEFT JOIN repository_grants g ON g.tenant_id=r.tenant_id
               AND g.repository_id=r.id AND g.membership_id=$1
               AND (g.expires_at IS NULL OR g.expires_at>now())
             WHERE r.id=$2 AND r.deleted_at IS NULL",
        )
        .bind(member)
        .bind(source_id)
        .fetch_optional(&mut **tx)
        .await?;
        let Some((visibility, role, next)) = info else {
            return Ok(false);
        };
        if visibility == "private" && role.is_none() {
            return Ok(false);
        }
        source = next;
        depth += 1;
    }
    Ok(true)
}

async fn clamp_fork_visibility(
    tx: &mut Tx,
    source_id: Uuid,
    source_visibility: &str,
) -> Result<()> {
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((source_id, source_visibility.to_owned()));
    while let Some((parent_id, parent_visibility)) = queue.pop_front() {
        let children: Vec<(Uuid, String)> = sqlx::query_as(
            "SELECT id,visibility FROM repositories
             WHERE fork_source_repository_id=$1",
        )
        .bind(parent_id)
        .fetch_all(&mut **tx)
        .await?;
        for (child_id, child_visibility) in children {
            let effective =
                if visibility_rank(&child_visibility) > visibility_rank(&parent_visibility) {
                    parent_visibility.clone()
                } else {
                    child_visibility.clone()
                };
            if effective != child_visibility {
                sqlx::query("UPDATE repositories SET visibility=$2,updated_at=now() WHERE id=$1")
                    .bind(child_id)
                    .bind(&effective)
                    .execute(&mut **tx)
                    .await?;
            }
            queue.push_back((child_id, effective));
        }
    }
    Ok(())
}

#[derive(Serialize, ToSchema)]
struct RepositoryCapabilities {
    read: bool,
    write: bool,
    maintain: bool,
    manage: bool,
    review: bool,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct RepositorySummary {
    id: Uuid,
    tenant_id: Uuid,
    tenant_code: String,
    namespace: String,
    path: String,
    name: String,
    full_name: String,
    access_path: String,
    description: String,
    visibility: String,
    default_branch: String,
    archived: bool,
    deleted: bool,
    purge_after: Option<DateTime<Utc>>,
    artifact_retention_days: i32,
    created_by: Uuid,
    role: Option<String>,
    review_eligible: bool,
    clone_url: String,
    ssh_url: String,
    rule_version: i32,
    quota_bytes: i64,
    disk_bytes: i64,
    capabilities: RepositoryCapabilities,
    mirror_read_only: bool,
    fork_source_repository_id: Option<Uuid>,
    fork_source_commit_oid: Option<String>,
    fork_synced_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

pub(crate) fn summary(access: &RepoAccess, app: &App) -> RepositorySummary {
    let row = &access.row;
    let rank = access.role.as_deref().map(git::role_rank).unwrap_or(0);
    RepositorySummary {
        id: row.id,
        tenant_id: row.tenant_id,
        tenant_code: row.tenant_code.clone(),
        namespace: row.namespace.clone(),
        path: row.path.clone(),
        name: row.name.clone(),
        full_name: format!("{}/{}", row.namespace, row.path),
        access_path: format!("{}/{}/{}", row.tenant_code, row.namespace, row.path),
        description: row.description.clone(),
        visibility: row.visibility.clone(),
        default_branch: row.default_branch.clone(),
        archived: row.archived,
        deleted: row.deleted,
        purge_after: row.purge_after,
        artifact_retention_days: row.artifact_retention_days,
        created_by: row.created_by,
        role: access.role.clone(),
        review_eligible: access.can_review,
        clone_url: format!(
            "{}/{}/{}/{}.git",
            app.git_base().trim_end_matches('/'),
            row.tenant_code,
            row.namespace,
            row.path
        ),
        ssh_url: format!(
            "{}/{}/{}/{}.git",
            app.ssh_base().trim_end_matches('/'),
            row.tenant_code,
            row.namespace,
            row.path
        ),
        rule_version: row.rule_version,
        quota_bytes: row.quota_bytes,
        disk_bytes: row.disk_bytes,
        capabilities: RepositoryCapabilities {
            read: access.can_read(),
            write: rank >= git::role_rank("developer"),
            maintain: rank >= git::role_rank("maintainer"),
            manage: rank >= git::role_rank("admin"),
            review: access.can_review,
        },
        mirror_read_only: row.mirror_read_only,
        fork_source_repository_id: row.fork_source_repository_id,
        fork_source_commit_oid: row.fork_source_commit_oid.clone(),
        fork_synced_at: row.fork_synced_at,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

#[derive(Deserialize, IntoParams)]
struct RepositoryFilters {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    archived: Option<bool>,
}

#[utoipa::path(get,path="/repositories",params(RepositoryFilters),responses((status=200,body=[RepositorySummary])))]
async fn repositories(
    mut a: Auth,
    State(app): State<App>,
    Query(filters): Query<RepositoryFilters>,
) -> Result<Json<Vec<RepositorySummary>>> {
    let q = filters
        .q
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let rows: Vec<RepoRow> = sqlx::query_as(
        "SELECT r.id,r.tenant_id,r.namespace,r.path,r.name,r.description,r.visibility,
           r.default_branch,r.archived,r.mirror_read_only,(r.deleted_at IS NOT NULL) deleted,
           r.purge_after,r.artifact_retention_days,r.created_by,
           r.rule_version,r.quota_bytes,r.disk_bytes,t.code tenant_code,
           g.role grant_role,g.review_eligible,$1::bool admin_override,
           r.fork_source_repository_id,r.fork_source_commit_oid,r.fork_synced_at,
           r.created_at,r.updated_at
         FROM repositories r JOIN tenants t ON t.id=r.tenant_id
         LEFT JOIN repository_grants g ON g.tenant_id=r.tenant_id AND g.repository_id=r.id
           AND g.membership_id=$2 AND (g.expires_at IS NULL OR g.expires_at>now())
         WHERE r.deleted_at IS NULL
           AND ($1::bool OR g.role IS NOT NULL OR r.visibility IN ('tenant','public'))
           AND ($3::text IS NULL OR r.namespace=$3)
           AND ($4::text IS NULL OR r.visibility=$4)
           AND ($5::bool IS NULL OR r.archived=$5)
           AND ($6::text IS NULL OR r.name ILIKE '%'||$6||'%' OR r.path ILIKE '%'||$6||'%'
                OR r.description ILIKE '%'||$6||'%')
         ORDER BY r.updated_at DESC
         LIMIT 500",
    )
    .bind(a.admin)
    .bind(a.member)
    .bind(filters.namespace.as_deref())
    .bind(filters.visibility.as_deref())
    .bind(filters.archived)
    .bind(q)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut visible = Vec::new();
    for row in rows {
        if row.fork_source_repository_id.is_some()
            && !fork_upstream_readable(&mut a.tx, a.member, a.admin, row.fork_source_repository_id)
                .await?
        {
            continue;
        }
        visible.push(summary(&access_from_row(row, Vec::new()), &app));
    }
    Ok(Json(visible))
}

pub(crate) fn normalize_repo_path(input: &str) -> Result<String> {
    let path = input.trim().trim_matches('/').to_ascii_lowercase();
    if path.is_empty() || path.chars().count() > 150 {
        return Err(field_error("path", "访问路径应为 1 到 150 个字符"));
    }
    if path.ends_with(".git") {
        return Err(field_error("path", "访问路径不能以 .git 结尾"));
    }
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment.starts_with('.')
            || segment.starts_with('-')
            || segment.ends_with('-')
            || segment.chars().count() > 64
            || !segment.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.')
            })
            || !segment
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        {
            return Err(field_error(
                "path",
                "访问路径只能包含小写字母、数字、短横线、下划线和点，并按 / 分段",
            ));
        }
    }
    Ok(path)
}

pub(crate) fn valid_namespace_slug(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 60
        && value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_' | '.'))
}

pub(crate) fn slug_from_name(name: &str) -> String {
    let mut slug = String::new();
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
        } else if matches!(ch, ' ' | '_' | '-' | '.' | '/') && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

fn license_text(license: &str) -> Option<(&'static str, &'static str)> {
    match license {
        "MIT" => Some((
            "MIT",
            "MIT License\n\nCopyright (c) {year} {author}\n\nPermission is hereby granted, free of charge, to any person obtaining a copy\nof this software and associated documentation files (the \"Software\"), to deal\nin the Software without restriction, including without limitation the rights\nto use, copy, modify, merge, publish, distribute, sublicense, and/or sell\ncopies of the Software, and to permit persons to whom the Software is\nfurnished to do so, subject to the following conditions:\n\nThe above copyright notice and this permission notice shall be included in all\ncopies or substantial portions of the Software.\n\nTHE SOFTWARE IS PROVIDED \"AS IS\", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR\nIMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,\nFITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE\nAUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER\nLIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,\nOUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE\nSOFTWARE.\n",
        )),
        "BSD-3-Clause" => Some((
            "BSD-3-Clause",
            "BSD 3-Clause License\n\nCopyright (c) {year} {author}\n\nRedistribution and use in source and binary forms, with or without\nmodification, are permitted provided that the following conditions are met:\n\n1. Redistributions of source code must retain the above copyright notice, this\n   list of conditions and the following disclaimer.\n\n2. Redistributions in binary form must reproduce the above copyright notice,\n   this list of conditions and the following disclaimer in the documentation\n   and/or other materials provided with the distribution.\n\n3. Neither the name of the copyright holder nor the names of its\n   contributors may be used to endorse or promote products derived from\n   this software without specific prior written permission.\n\nTHIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS \"AS IS\"\nAND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE\nIMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE\nDISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE\nFOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL\nDAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR\nSERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER\nCAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,\nOR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE\nOF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.\n",
        )),
        "Apache-2.0" => Some((
            "Apache-2.0",
            "Apache License\nVersion 2.0, January 2004\nhttp://www.apache.org/licenses/\n\nCopyright (c) {year} {author}\n\nLicensed under the Apache License, Version 2.0 (the \"License\");\nyou may not use this file except in compliance with the License.\nYou may obtain a copy of the License at\n\n    http://www.apache.org/licenses/LICENSE-2.0\n\nUnless required by applicable law or agreed to in writing, software\ndistributed under the License is distributed on an \"AS IS\" BASIS,\nWITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.\nSee the License for the specific language governing permissions and\nlimitations under the License.\n",
        )),
        _ => None,
    }
}

#[derive(Deserialize, ToSchema)]
struct RepositoryInput {
    name: String,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    initialize_readme: Option<bool>,
    #[serde(default)]
    initialize_gitignore: Option<String>,
    #[serde(default)]
    initialize_license: Option<String>,
    #[serde(default)]
    quota_bytes: Option<i64>,
    #[serde(default)]
    template_repository_id: Option<Uuid>,
    #[serde(default)]
    template_ref: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct RepositoryCreated {
    request_id: Uuid,
    repository_id: Uuid,
    full_name: String,
    access_path: String,
    default_branch: String,
    clone_url: String,
    ssh_url: String,
}

async fn populate_from_template(
    dir: &std::path::Path,
    template_dir: &std::path::Path,
    commit: &str,
    author_name: &str,
    author_email: &str,
) -> std::result::Result<String, String> {
    let source = template_dir.to_string_lossy().into_owned();
    git::git_ok(dir, &["fetch", "--quiet", "--no-tags", &source, commit]).await?;
    let index_dir = dir.join(".template-index");
    std::fs::create_dir_all(&index_dir).map_err(|error| error.to_string())?;
    let index_path = index_dir.join(Uuid::new_v4().to_string());
    let index_text = index_path.to_string_lossy().into_owned();
    let index_env = [("GIT_INDEX_FILE", index_text.as_str())];
    let result: std::result::Result<String, String> = async {
        git::git_ok_env(dir, &["read-tree", commit], &index_env).await?;
        let tree = String::from_utf8(git::git_ok_env(dir, &["write-tree"], &index_env).await?)
            .map_err(|_| "无法解析树对象".to_owned())?
            .trim()
            .to_owned();
        let message = "从仓库模板初始化";
        let envs = [
            ("GIT_AUTHOR_NAME", author_name),
            ("GIT_AUTHOR_EMAIL", author_email),
            ("GIT_COMMITTER_NAME", author_name),
            ("GIT_COMMITTER_EMAIL", author_email),
        ];
        let commit_oid = String::from_utf8(
            git::git_ok_env(dir, &["commit-tree", &tree, "-m", message], &envs).await?,
        )
        .map_err(|_| "无法解析提交标识".to_owned())?
        .trim()
        .to_owned();
        Ok(commit_oid)
    }
    .await;
    let _ = std::fs::remove_file(&index_path);
    let _ = std::fs::remove_dir(&index_dir);
    // Do not prune here: the new commit is intentionally unreferenced until the
    // durable initialization intent has committed and update-ref compares ZERO.
    result
}

struct DirGuard {
    path: std::path::PathBuf,
    armed: bool,
}
impl Drop for DirGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

#[utoipa::path(post,path="/repositories",request_body=RepositoryInput,responses((status=200,body=RepositoryCreated),(status=403),(status=409),(status=422)))]
async fn repository_create(
    mut a: Auth,
    State(app): State<App>,
    Json(input): Json<RepositoryInput>,
) -> Result<Json<RepositoryCreated>> {
    a = a.require("repositories.create").await?;
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(field_error("name", "仓库名称应为 1 到 80 个字符"));
    }
    let description = input.description.as_deref().unwrap_or("").trim();
    if description.chars().count() > 500 {
        return Err(field_error("description", "描述不能超过 500 个字符"));
    }
    let default_branch = input
        .default_branch
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("main")
        .to_owned();
    if !git::valid_branch_name(&default_branch) {
        return Err(field_error("default_branch", "默认分支名称不合法"));
    }
    let visibility = input.visibility.as_deref().unwrap_or("private");
    if !matches!(visibility, "private" | "tenant" | "public") {
        return Err(field_error(
            "visibility",
            "可见范围只能是私有、租户内可读或公开",
        ));
    }
    if visibility == "public" {
        let allowed: bool =
            sqlx::query_scalar("SELECT public_repositories FROM tenants WHERE id=current_tenant()")
                .fetch_one(&mut *a.tx)
                .await?;
        if !allowed || !a.admin {
            return Err(field_error(
                "visibility",
                "当前租户未开启公开仓库，或需要租户管理员确认",
            ));
        }
    }
    let quota_bytes = input.quota_bytes.unwrap_or(1024 * 1024 * 1024);
    if quota_bytes <= 0 || quota_bytes > 1024_i64.pow(4) {
        return Err(field_error("quota_bytes", "容量配额应为正数且不超过 1TB"));
    }
    let username: String = sqlx::query_scalar(
        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let member_name: String = sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
        .bind(a.member)
        .fetch_one(&mut *a.tx)
        .await?;
    let namespace = match input.namespace.as_deref().map(str::trim) {
        Some(value) if !value.is_empty() => {
            if !valid_namespace_slug(value) {
                return Err(field_error("namespace", "命名空间标识不合法"));
            }
            let exists: Option<Uuid> =
                sqlx::query_scalar("SELECT id FROM repository_namespaces WHERE slug=$1")
                    .bind(value)
                    .fetch_optional(&mut *a.tx)
                    .await?;
            if exists.is_none() {
                if !a.admin {
                    return Err(field_error("namespace", "命名空间不存在"));
                }
                sqlx::query(
                    "INSERT INTO repository_namespaces(tenant_id,slug,kind,display_name)
                     VALUES(current_tenant(),$1,'organization',$1)",
                )
                .bind(value)
                .execute(&mut *a.tx)
                .await?;
            }
            value.to_owned()
        }
        _ => {
            if !valid_namespace_slug(&username) {
                return Err(field_error("namespace", "个人空间标识不合法"));
            }
            let existing: Option<(String, Option<Uuid>)> = sqlx::query_as(
                "SELECT kind,owner_membership_id FROM repository_namespaces WHERE slug=$1",
            )
            .bind(&username)
            .fetch_optional(&mut *a.tx)
            .await?;
            match existing {
                Some((_, Some(owner))) if owner == a.member => {}
                Some(_) => {
                    return Err(field_error(
                        "namespace",
                        "个人空间名称已被占用，请填写其他命名空间",
                    ));
                }
                None => {
                    sqlx::query(
                        "INSERT INTO repository_namespaces(tenant_id,slug,kind,display_name,owner_membership_id)
                         VALUES(current_tenant(),$1,'personal',$2,$3)",
                    )
                    .bind(&username)
                    .bind(&member_name)
                    .bind(a.member)
                    .execute(&mut *a.tx)
                    .await?;
                }
            }
            username.clone()
        }
    };
    let repo_path = match input
        .path
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(value) => normalize_repo_path(value)?,
        None => {
            let slug = slug_from_name(name);
            if slug.is_empty() {
                return Err(field_error("path", "请填写访问路径"));
            }
            normalize_repo_path(&slug)?
        }
    };
    let taken: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM repositories WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
    )
    .bind(&namespace)
    .bind(&repo_path)
    .fetch_optional(&mut *a.tx)
    .await?;
    let alias_taken: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM repository_path_aliases
         WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2 AND expires_at>now())",
    )
    .bind(&namespace)
    .bind(&repo_path)
    .fetch_one(&mut *a.tx)
    .await?;
    if taken.is_some() || alias_taken {
        return Err(field_error("path", "该访问路径在当前命名空间内已被占用"));
    }
    let template = match input.template_repository_id {
        Some(template_id) => {
            if input.initialize_readme.unwrap_or(false)
                || input
                    .initialize_gitignore
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
                || input
                    .initialize_license
                    .as_deref()
                    .is_some_and(|value| !value.trim().is_empty())
            {
                return Err(field_error(
                    "template_repository_id",
                    "从模板创建时不能同时启用初始化文件",
                ));
            }
            let template_access = load_repo(&mut a.tx, a.member, a.admin, template_id, false)
                .await?
                .ok_or_else(repo_not_found)?;
            template_access.require_read()?;
            let template_ref = input
                .template_ref
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(&template_access.row.default_branch)
                .to_owned();
            let template_dir =
                git::repo_git_dir(app.git_root(), template_access.row.tenant_id, template_id);
            let template_commit = git::resolve_commit(&template_dir, &template_ref)
                .await
                .map_err(|_| field_error("template_ref", "模板引用不存在"))?;
            Some((template_dir, template_commit))
        }
        None => None,
    };
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    if input.initialize_readme.unwrap_or(false) {
        let mut content = format!("# {name}\n");
        if !description.is_empty() {
            content.push_str(&format!("\n{description}\n"));
        }
        files.push(("README.md".to_owned(), content.into_bytes()));
    }
    if let Some(gitignore) = input
        .initialize_gitignore
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        let mut content = gitignore.to_owned();
        if !content.ends_with('\n') {
            content.push('\n');
        }
        files.push((".gitignore".to_owned(), content.into_bytes()));
    }
    if let Some(license) = input
        .initialize_license
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        let Some((_, template)) = license_text(license) else {
            return Err(field_error(
                "initialize_license",
                "支持的许可证为 MIT、Apache-2.0 或 BSD-3-Clause",
            ));
        };
        let year = Utc::now().format("%Y").to_string();
        let content = template
            .replace("{year}", &year)
            .replace("{author}", &member_name);
        files.push(("LICENSE".to_owned(), content.into_bytes()));
    }
    let tenant_code: String =
        sqlx::query_scalar("SELECT code FROM tenants WHERE id=current_tenant()")
            .fetch_one(&mut *a.tx)
            .await?;
    let repo_id = Uuid::new_v4();
    let message = "初始化仓库";
    let email = format!("{username}@nexora.local");
    let (created, mut initial_commit) = git::create_bare(
        app.git_root(),
        a.tenant,
        repo_id,
        git::BareInit {
            default_branch: &default_branch,
            files: &files,
            author_name: &member_name,
            author_email: &email,
            message,
        },
    )
    .await
    .map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法初始化 Git 仓库",
        )
    })?;
    let mut guard = DirGuard {
        path: created.clone(),
        armed: true,
    };
    if let Some((template_dir, template_commit)) = template {
        initial_commit = Some(
            populate_from_template(
                &created,
                &template_dir,
                &template_commit,
                &member_name,
                &email,
            )
            .await
            .map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "无法从模板复制仓库文件",
                )
            })?,
        );
    }
    sqlx::query(
        "INSERT INTO repositories(id,tenant_id,namespace,path,name,description,visibility,
           default_branch,archived,created_by,quota_bytes)
         VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(repo_id)
    .bind(&namespace)
    .bind(&repo_path)
    .bind(name)
    .bind(description)
    .bind(visibility)
    .bind(&default_branch)
    .bind(initial_commit.is_some())
    .bind(a.member)
    .bind(quota_bytes)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO repository_grants(tenant_id,repository_id,membership_id,role,review_eligible,created_by)
         VALUES(current_tenant(),$1,$2,'admin',true,$2)",
    )
    .bind(repo_id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "INSERT INTO ref_rules(tenant_id,repository_id,pattern,rules)
         VALUES(current_tenant(),$1,$2,$3)",
    )
    .bind(repo_id)
    .bind(&default_branch)
    .bind(serde_json::to_value(RuleSet::protect_main()).unwrap_or(Value::Null))
    .execute(&mut *a.tx)
    .await?;
    let initialization = if let Some(commit) = initial_commit {
        let intent = ref_operation::RefIntent::session(
            repo_id,
            a.request_id(),
            a.member,
            "repository.initialize",
            format!("refs/heads/{default_branch}"),
            git::ZERO_OID,
            commit,
        )
        .with_detail(json!({"activate_repository":true}));
        let ids = ref_operation::persist_intents_tx(&mut a.tx, std::slice::from_ref(&intent))
            .await
            .map_err(|_| {
                Error::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "无法保存仓库初始化意图",
                )
            })?;
        Some((ids[0], intent))
    } else {
        None
    };
    let (request_id, member, tenant, pool) = a.commit_external().await?;
    // From this point the database has enough durable information to recover;
    // a failed HTTP response must not delete the bare repository.
    guard.armed = false;
    if let Some((operation_id, intent)) = initialization {
        let lock = git::push_lock(repo_id);
        let _guard = lock.lock().await;
        ref_operation::apply_intent(
            &pool,
            tenant,
            app.git_root(),
            &created,
            operation_id,
            &intent,
        )
        .await
        .map_err(|reason| {
            Error::detail(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "仓库初始化尚未完成，已保持隔离",
                json!({"reason":reason}),
            )
        })?;
    }
    super::audit_result(
        &pool,
        tenant,
        member,
        "repository.create",
        &repo_id.to_string(),
        "success",
        request_id,
    )
    .await?;
    let access_path = format!("{tenant_code}/{namespace}/{repo_path}");
    let clone_url = format!(
        "{}/{}/{}/{}.git",
        app.git_base().trim_end_matches('/'),
        tenant_code,
        namespace,
        repo_path
    );
    let ssh_url = format!(
        "{}/{}/{}/{}.git",
        app.ssh_base().trim_end_matches('/'),
        tenant_code,
        namespace,
        repo_path
    );
    Ok(Json(RepositoryCreated {
        request_id,
        repository_id: repo_id,
        full_name: format!("{namespace}/{repo_path}"),
        access_path,
        default_branch,
        clone_url,
        ssh_url,
    }))
}

#[utoipa::path(get,path="/repositories/{id}",responses((status=200,body=RepositorySummary),(status=403),(status=404)))]
async fn repository_get(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<RepositorySummary>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    Ok(Json(summary(&access, &app)))
}

#[derive(Deserialize, ToSchema)]
struct RepositoryPatch {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    visibility: Option<String>,
    #[serde(default)]
    default_branch: Option<String>,
    #[serde(default)]
    archived: Option<bool>,
    #[serde(default)]
    namespace: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    alias_retention_days: Option<i32>,
    #[serde(default)]
    artifact_retention_days: Option<i32>,
}

#[utoipa::path(patch,path="/repositories/{id}",request_body=RepositoryPatch,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_patch(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<RepositoryPatch>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let row = access.row.clone();
    let name = match input.name.as_deref() {
        Some(value) => {
            let value = value.trim();
            if value.is_empty() || value.chars().count() > 80 {
                return Err(field_error("name", "仓库名称应为 1 到 80 个字符"));
            }
            value.to_owned()
        }
        None => row.name.clone(),
    };
    let description = match input.description.as_deref() {
        Some(value) => {
            let value = value.trim();
            if value.chars().count() > 500 {
                return Err(field_error("description", "描述不能超过 500 个字符"));
            }
            value.to_owned()
        }
        None => row.description.clone(),
    };
    let visibility = input.visibility.clone().unwrap_or(row.visibility.clone());
    if !matches!(visibility.as_str(), "private" | "tenant" | "public") {
        return Err(field_error(
            "visibility",
            "可见范围只能是私有、租户内可读或公开",
        ));
    }
    if visibility == "public" && row.visibility != "public" {
        let allowed: bool =
            sqlx::query_scalar("SELECT public_repositories FROM tenants WHERE id=current_tenant()")
                .fetch_one(&mut *a.tx)
                .await?;
        if !allowed || !a.admin {
            return Err(field_error(
                "visibility",
                "当前租户未开启公开仓库，或需要租户管理员确认",
            ));
        }
    }
    if visibility == "public" && row.visibility != "public" {
        let blocking_secret_alerts: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM security_alerts
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND kind='secret'
               AND (state='open'
                    OR (state='dismissed' AND waiver_expires_at IS NOT NULL
                        AND waiver_expires_at<=now()))",
        )
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
        if blocking_secret_alerts > 0 {
            return Err(field_error(
                "visibility",
                "存在未处理的敏感信息告警，处理或豁免后才能公开",
            ));
        }
    }
    if let Some(source_id) = row.fork_source_repository_id {
        let source_visibility: Option<String> = sqlx::query_scalar(
            "SELECT visibility FROM repositories WHERE id=$1 AND deleted_at IS NULL",
        )
        .bind(source_id)
        .fetch_optional(&mut *a.tx)
        .await?;
        if let Some(source_visibility) = source_visibility
            && visibility_rank(&visibility) > visibility_rank(&source_visibility)
        {
            return Err(field_error("visibility", "派生库可见范围不能超过上游仓库"));
        }
    }
    let default_branch = match input.default_branch.as_deref() {
        Some(value) => {
            let value = value.trim().to_owned();
            if !git::valid_branch_name(&value) {
                return Err(field_error("default_branch", "默认分支名称不合法"));
            }
            let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
            let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
            if !refs.is_empty() && !refs.contains_key(&format!("refs/heads/{value}")) {
                return Err(field_error("default_branch", "目标分支不存在"));
            }
            value
        }
        None => row.default_branch.clone(),
    };
    let archived = input.archived.unwrap_or(row.archived);
    let artifact_retention_days = input
        .artifact_retention_days
        .unwrap_or(row.artifact_retention_days);
    if !(1..=365).contains(&artifact_retention_days) {
        return Err(field_error(
            "artifact_retention_days",
            "制品保留天数应在 1 到 365 天之间",
        ));
    }
    let target_namespace = match input
        .namespace
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => {
            if !valid_namespace_slug(value) {
                return Err(field_error("namespace", "命名空间标识不合法"));
            }
            let exists: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM repository_namespaces
                 WHERE tenant_id=current_tenant() AND slug=$1)",
            )
            .bind(value)
            .fetch_one(&mut *a.tx)
            .await?;
            if !exists {
                return Err(field_error("namespace", "命名空间不存在"));
            }
            value.to_owned()
        }
        None => row.namespace.clone(),
    };
    let target_path = match input
        .path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(value) => normalize_repo_path(value)?,
        None => row.path.clone(),
    };
    let target_retention_days = input.alias_retention_days.unwrap_or(30);
    if !(1..=365).contains(&target_retention_days) {
        return Err(field_error(
            "alias_retention_days",
            "旧路径保留期限应在 1 到 365 天之间",
        ));
    }
    let moved = target_namespace != row.namespace || target_path != row.path;
    if moved {
        let conflict: Option<Uuid> = sqlx::query_scalar(
            "SELECT id FROM repositories WHERE tenant_id=current_tenant()
               AND namespace=$1 AND path=$2 AND id<>$3",
        )
        .bind(&target_namespace)
        .bind(&target_path)
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
        let alias_conflict: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM repository_path_aliases
             WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2
               AND repository_id<>$3 AND expires_at>now())",
        )
        .bind(&target_namespace)
        .bind(&target_path)
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
        if conflict.is_some() || alias_conflict {
            return Err(field_error("path", "目标访问路径已被其他仓库占用"));
        }
    }
    sqlx::query(
        "UPDATE repositories SET name=$2,description=$3,visibility=$4,default_branch=$5,
           archived=$6,namespace=$7,path=$8,artifact_retention_days=$9,updated_at=now()
         WHERE id=$1",
    )
    .bind(id)
    .bind(&name)
    .bind(&description)
    .bind(&visibility)
    .bind(&default_branch)
    .bind(archived)
    .bind(&target_namespace)
    .bind(&target_path)
    .bind(artifact_retention_days)
    .execute(&mut *a.tx)
    .await?;
    if moved {
        sqlx::query(
            "DELETE FROM repository_path_aliases
             WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
        )
        .bind(&target_namespace)
        .bind(&target_path)
        .execute(&mut *a.tx)
        .await?;
        sqlx::query(
            "DELETE FROM repository_path_aliases
             WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2 AND repository_id<>$3",
        )
        .bind(&row.namespace)
        .bind(&row.path)
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
        sqlx::query(
            "INSERT INTO repository_path_aliases(tenant_id,namespace,path,repository_id,
               expires_at,created_by)
             VALUES(current_tenant(),$1,$2,$3,now()+make_interval(days => $4),$5)",
        )
        .bind(&row.namespace)
        .bind(&row.path)
        .bind(id)
        .bind(target_retention_days)
        .bind(a.member)
        .execute(&mut *a.tx)
        .await?;
    }
    if visibility != row.visibility {
        clamp_fork_visibility(&mut a.tx, id, &visibility).await?;
    }
    a.finish("repository.update", id).await
}

#[derive(Serialize, ToSchema)]
struct PublicationReview {
    repository_id: Uuid,
    full_name: String,
    visibility: String,
    public_repositories_enabled: bool,
    ready: bool,
    blockers: Vec<String>,
    open_secret_alerts: i64,
    issues: i64,
    pull_requests: i64,
    wiki_pages: i64,
    releases: i64,
    release_assets: i64,
    linked_projects: i64,
    mirror_read_only: bool,
    archived: bool,
}

#[utoipa::path(get,path="/repositories/{id}/publication-review",responses((status=200,body=PublicationReview),(status=403),(status=404)))]
async fn publication_review(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<PublicationReview>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let public_enabled: bool =
        sqlx::query_scalar("SELECT public_repositories FROM tenants WHERE id=current_tenant()")
            .fetch_one(&mut *a.tx)
            .await?;
    let open_secret_alerts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM security_alerts
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND kind='secret'
           AND (state='open' OR (state='dismissed' AND waiver_expires_at IS NOT NULL
                AND waiver_expires_at<=now()))",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let issues: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM issues WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let pull_requests: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pull_requests
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let wiki_pages: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM wiki_pages WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let releases: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM releases
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND published_at IS NOT NULL AND withdrawn_at IS NULL",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let release_assets: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM release_assets
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let linked_projects: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM project_repositories
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    let mut blockers = Vec::new();
    if !public_enabled {
        blockers.push("当前租户未开启公开仓库".to_owned());
    }
    if open_secret_alerts > 0 {
        blockers.push(format!(
            "存在 {open_secret_alerts} 个未处理或已到期的敏感信息告警"
        ));
    }
    if access.row.fork_source_repository_id.is_some() {
        let upstream_public: Option<bool> = sqlx::query_scalar(
            "SELECT (visibility='public') FROM repositories WHERE id=$1 AND deleted_at IS NULL",
        )
        .bind(access.row.fork_source_repository_id)
        .fetch_optional(&mut *a.tx)
        .await?;
        if upstream_public != Some(true) {
            blockers.push("派生仓库的上游仓库不是公开仓库".to_owned());
        }
    }
    Ok(Json(PublicationReview {
        repository_id: id,
        full_name: format!("{}/{}", access.row.namespace, access.row.path),
        visibility: access.row.visibility.clone(),
        public_repositories_enabled: public_enabled,
        ready: blockers.is_empty(),
        blockers,
        open_secret_alerts,
        issues,
        pull_requests,
        wiki_pages,
        releases,
        release_assets,
        linked_projects,
        mirror_read_only: access.row.mirror_read_only,
        archived: access.row.archived,
    }))
}

#[derive(Deserialize, ToSchema)]
struct RepositoryDelete {
    confirm: String,
    #[serde(default)]
    retention_days: Option<i32>,
}

#[utoipa::path(delete,path="/repositories/{id}",request_body=RepositoryDelete,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn repository_delete(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<RepositoryDelete>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let expected = format!("{}/{}", access.row.namespace, access.row.path);
    if input.confirm.trim() != expected {
        return Err(field_error("confirm", "请核对仓库全名后确认删除"));
    }
    let retention_days = input.retention_days.unwrap_or(30);
    if !(1..=365).contains(&retention_days) {
        return Err(field_error(
            "retention_days",
            "恢复期限应在 1 到 365 天之间",
        ));
    }
    sqlx::query(
        "UPDATE repositories SET deleted_at=now(),deleted_by=$2,archived=true,
           purge_after=now()+make_interval(days => $3),updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .bind(a.member)
    .bind(retention_days)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.delete", id).await
}

#[utoipa::path(post,path="/repositories/{id}/restore",responses((status=200,body=Change),(status=403),(status=404),(status=409)))]
async fn repository_restore(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, true)
        .await?
        .ok_or_else(repo_not_found)?;
    if !access.row.deleted {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "仓库不在回收站中",
        ));
    }
    access.require_role("admin")?;
    let conflict: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM repositories WHERE tenant_id=current_tenant() AND namespace=$1
           AND path=$2 AND id<>$3",
    )
    .bind(&access.row.namespace)
    .bind(&access.row.path)
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let alias_conflict: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM repository_path_aliases
         WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2
           AND repository_id<>$3 AND expires_at>now())",
    )
    .bind(&access.row.namespace)
    .bind(&access.row.path)
    .bind(id)
    .fetch_one(&mut *a.tx)
    .await?;
    if conflict.is_some() || alias_conflict {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "访问路径已被其他仓库占用",
        ));
    }
    sqlx::query(
        "DELETE FROM repository_path_aliases
         WHERE tenant_id=current_tenant() AND repository_id=$1
           AND namespace=$2 AND path=$3",
    )
    .bind(id)
    .bind(&access.row.namespace)
    .bind(&access.row.path)
    .execute(&mut *a.tx)
    .await?;
    sqlx::query(
        "UPDATE repositories SET deleted_at=NULL,deleted_by=NULL,purge_after=NULL,
           updated_at=now() WHERE id=$1",
    )
    .bind(id)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.restore", id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct GrantView {
    membership_id: Uuid,
    name: String,
    username: String,
    role: String,
    review_eligible: bool,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/grants",responses((status=200,body=[GrantView]),(status=403),(status=404)))]
async fn repository_grants(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Vec<GrantView>>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let rows: Vec<GrantView> = sqlx::query_as(
        "SELECT g.membership_id,m.name,u.username,g.role,g.review_eligible,g.expires_at,g.created_at
         FROM repository_grants g JOIN memberships m ON m.id=g.membership_id
         JOIN users u ON u.id=m.user_id
         WHERE g.tenant_id=current_tenant() AND g.repository_id=$1
         ORDER BY u.username",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct GrantInput {
    #[serde(default)]
    membership_id: Option<Uuid>,
    #[serde(default)]
    username: Option<String>,
    role: String,
    #[serde(default)]
    review_eligible: Option<bool>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
}

#[utoipa::path(post,path="/repositories/{id}/grants",request_body=GrantInput,responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn repository_grant_create(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<GrantInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    if !matches!(
        input.role.as_str(),
        "reader" | "collaborator" | "developer" | "maintainer" | "admin"
    ) {
        return Err(field_error("role", "仓库角色不合法"));
    }
    if let Some(expires_at) = input.expires_at
        && expires_at <= Utc::now()
    {
        return Err(field_error("expires_at", "授权到期时间必须晚于当前时间"));
    }
    let membership: Option<Uuid> = match (&input.membership_id, input.username.as_deref()) {
        (Some(membership), _) => {
            sqlx::query_scalar("SELECT id FROM memberships WHERE id=$1 AND active")
                .bind(membership)
                .fetch_optional(&mut *a.tx)
                .await?
        }
        (None, Some(username)) => {
            sqlx::query_scalar(
                "SELECT m.id FROM memberships m JOIN users u ON u.id=m.user_id
             WHERE u.username=$1 AND m.active",
            )
            .bind(username.trim())
            .fetch_optional(&mut *a.tx)
            .await?
        }
        _ => {
            return Err(field_error("membership_id", "请指定授权成员"));
        }
    };
    let Some(membership) = membership else {
        return Err(field_error("membership_id", "成员不存在或已停用"));
    };
    sqlx::query(
        "INSERT INTO repository_grants(tenant_id,repository_id,membership_id,role,
           review_eligible,expires_at,created_by)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)
         ON CONFLICT(tenant_id,repository_id,membership_id) DO UPDATE
           SET role=EXCLUDED.role,review_eligible=EXCLUDED.review_eligible,
               expires_at=EXCLUDED.expires_at,created_by=EXCLUDED.created_by",
    )
    .bind(id)
    .bind(membership)
    .bind(&input.role)
    .bind(input.review_eligible.unwrap_or(false))
    .bind(input.expires_at)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?;
    a.finish("repository.grant", format!("{id} {membership}"))
        .await
}

#[utoipa::path(delete,path="/repositories/{id}/grants/{membership_id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn repository_grant_delete(
    mut a: Auth,
    Path((id, membership_id)): Path<(Uuid, Uuid)>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    let removed = sqlx::query(
        "DELETE FROM repository_grants
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND membership_id=$2",
    )
    .bind(id)
    .bind(membership_id)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if removed == 0 {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "授权不存在"));
    }
    a.finish("repository.grant.revoke", format!("{id} {membership_id}"))
        .await
}

#[derive(Serialize, ToSchema)]
struct RuleView {
    pattern: String,
    rules: RuleSet,
}

#[derive(Serialize, ToSchema)]
struct RulesView {
    version: i32,
    rules: Vec<RuleView>,
}

#[utoipa::path(get,path="/repositories/{id}/rules",responses((status=200,body=RulesView),(status=403),(status=404)))]
async fn repository_rules(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<RulesView>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    Ok(Json(RulesView {
        version: access.row.rule_version,
        rules: access
            .rules
            .iter()
            .map(|(pattern, rules)| RuleView {
                pattern: pattern.clone(),
                rules: rules.clone(),
            })
            .collect(),
    }))
}

#[derive(Deserialize, ToSchema)]
struct RuleInput {
    pattern: String,
    rules: RuleSet,
}

#[derive(Deserialize, ToSchema)]
struct RulesInput {
    version: i32,
    rules: Vec<RuleInput>,
}

#[utoipa::path(put,path="/repositories/{id}/rules",request_body=RulesInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_rules_update(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<RulesInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("admin")?;
    if input.version != access.row.rule_version {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "保护规则已被其他操作更新，请刷新后重试",
        ));
    }
    if input.rules.len() > 100 {
        return Err(field_error("rules", "规则数量不能超过 100 条"));
    }
    let mut patterns = std::collections::HashSet::new();
    for item in &input.rules {
        let pattern = item.pattern.trim();
        if pattern.is_empty()
            || pattern.chars().count() > 150
            || !pattern
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '*' | '?'))
        {
            return Err(field_error(
                "pattern",
                "规则模式应为 1 到 150 个字符，只能包含字母、数字、短横线、下划线、点、斜杠、星号和问号",
            ));
        }
        if !patterns.insert(pattern.to_owned()) {
            return Err(field_error("pattern", "规则模式不能重复"));
        }
        let rules = &item.rules;
        if !(0..=10).contains(&rules.required_approvals) {
            return Err(field_error(
                "required_approvals",
                "必需批准人数应在 0 到 10 之间",
            ));
        }
        if rules.required_checks.len() > 50
            || rules
                .required_checks
                .iter()
                .any(|check| check.trim().is_empty() || check.chars().count() > 80)
        {
            return Err(field_error(
                "required_checks",
                "必需检查名称应为 1 到 80 个字符",
            ));
        }
        if rules
            .allowed_merge_methods
            .iter()
            .any(|method| !matches!(method.as_str(), "merge" | "squash" | "rebase"))
        {
            return Err(field_error(
                "allowed_merge_methods",
                "合并方式只能是 merge、squash 或 rebase",
            ));
        }
    }
    sqlx::query("DELETE FROM ref_rules WHERE tenant_id=current_tenant() AND repository_id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    for item in &input.rules {
        sqlx::query(
            "INSERT INTO ref_rules(tenant_id,repository_id,pattern,rules)
             VALUES(current_tenant(),$1,$2,$3)",
        )
        .bind(id)
        .bind(item.pattern.trim())
        .bind(serde_json::to_value(&item.rules).unwrap_or(Value::Null))
        .execute(&mut *a.tx)
        .await?;
    }
    sqlx::query("UPDATE repositories SET rule_version=rule_version+1,updated_at=now() WHERE id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    a.finish("repository.rules", id).await
}

#[derive(Deserialize, IntoParams)]
struct RefQuery {
    #[serde(rename = "ref", default)]
    reference: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

pub(crate) fn safe_path(path: &str) -> bool {
    !path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains("//")
        && !path.contains(':')
        && path.split('/').all(|segment| {
            !segment.is_empty()
                && segment != "."
                && segment != ".."
                && !segment.contains('\\')
                && !segment.chars().any(char::is_control)
        })
}

pub(crate) async fn resolve_ref(dir: &std::path::Path, reference: &str) -> Result<String> {
    git::resolve_commit(dir, reference).await.map_err(|_| {
        Error::detail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_input",
            "引用或提交不存在",
            json!({"field_errors": {"ref": "引用或提交不存在"}}),
        )
    })
}

#[derive(Serialize, ToSchema)]
pub(crate) struct TreeEntry {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) mode: String,
    pub(crate) kind: String,
    pub(crate) oid: String,
    pub(crate) size: Option<i64>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct FileView {
    pub(crate) path: String,
    pub(crate) oid: String,
    pub(crate) size: i64,
    pub(crate) binary: bool,
    pub(crate) truncated: bool,
    pub(crate) encoding: String,
    pub(crate) content: Option<String>,
}

const FILE_VIEW_LIMIT: usize = 2 * 1024 * 1024;

pub(crate) async fn read_file(dir: &std::path::Path, commit: &str, path: &str) -> Result<FileView> {
    if path.is_empty() || !safe_path(path) {
        return Err(field_error("path", "文件路径不合法"));
    }
    let spec = format!("{commit}:{path}");
    let kind = git::git_text(dir, &["cat-file", "-t", &spec])
        .await
        .map_err(|_| {
            Error::detail(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_input",
                "文件不存在",
                json!({"field_errors": {"path": "文件不存在"}}),
            )
        })?;
    if kind != "blob" {
        return Err(field_error("path", "路径不是文件"));
    }
    let oid = git::git_text(dir, &["rev-parse", "--verify", &spec])
        .await
        .map_err(|_| git_internal())?;
    let size: i64 = git::git_text(dir, &["cat-file", "-s", &oid])
        .await
        .map_err(|_| git_internal())?
        .parse()
        .unwrap_or(0);
    if size as usize > FILE_VIEW_LIMIT {
        return Ok(FileView {
            path: path.to_owned(),
            oid,
            size,
            binary: false,
            truncated: true,
            encoding: "utf-8".to_owned(),
            content: None,
        });
    }
    let bytes = git::git_ok(dir, &["cat-file", "blob", &oid])
        .await
        .map_err(|_| git_internal())?;
    let binary =
        bytes.iter().take(8192).any(|byte| *byte == 0) || std::str::from_utf8(&bytes).is_err();
    let (encoding, content) = if binary {
        ("base64".to_owned(), STANDARD.encode(&bytes))
    } else {
        (
            "utf-8".to_owned(),
            String::from_utf8_lossy(&bytes).into_owned(),
        )
    };
    Ok(FileView {
        path: path.to_owned(),
        oid,
        size,
        binary,
        truncated: false,
        encoding,
        content: Some(content),
    })
}

#[derive(Serialize, ToSchema)]
pub(crate) struct TreeView {
    #[serde(rename = "ref")]
    pub(crate) reference: String,
    pub(crate) commit: String,
    pub(crate) oid: String,
    pub(crate) path: String,
    pub(crate) entries: Vec<TreeEntry>,
    pub(crate) readme: Option<FileView>,
}

#[derive(Serialize, ToSchema)]
struct SubmoduleView {
    path: String,
    url: String,
    commit_oid: String,
    repository_id: Option<Uuid>,
}

fn parse_submodule_urls(content: &str) -> std::collections::HashMap<String, String> {
    let mut result = std::collections::HashMap::new();
    let mut path: Option<String> = None;
    let mut url: Option<String> = None;
    for line in content.lines().map(str::trim) {
        if line.starts_with('[') {
            if let (Some(path), Some(url)) = (path.take(), url.take()) {
                result.insert(path, url);
            }
            continue;
        }
        if let Some(value) = line.strip_prefix("path") {
            let value = value.trim_start();
            if let Some(value) = value.strip_prefix('=') {
                path = Some(value.trim().to_owned());
            }
        } else if let Some(value) = line.strip_prefix("url") {
            let value = value.trim_start();
            if let Some(value) = value.strip_prefix('=') {
                url = Some(value.trim().to_owned());
            }
        }
    }
    if let (Some(path), Some(url)) = (path, url) {
        result.insert(path, url);
    }
    result
}

#[utoipa::path(get,path="/repositories/{id}/submodules",params(RefQuery),responses((status=200,body=[SubmoduleView]),(status=403),(status=404),(status=422)))]
async fn repository_submodules(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<RefQuery>,
) -> Result<Json<Vec<SubmoduleView>>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let reference = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&access.row.default_branch)
        .to_owned();
    let commit = resolve_ref(&dir, &reference).await?;
    let content = git::git(&dir, &["show", &format!("{commit}:.gitmodules")], None, &[])
        .await
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let urls = parse_submodule_urls(&content);
    let tenant_code: String =
        sqlx::query_scalar("SELECT code FROM tenants WHERE id=current_tenant()")
            .fetch_one(&mut *a.tx)
            .await?;
    let http_base = app.git_base().trim_end_matches('/').to_owned();
    let ssh_base = app.ssh_base().trim_end_matches('/').to_owned();
    let current_clone = format!(
        "{}/{}/{}/{}.git",
        http_base, tenant_code, access.row.namespace, access.row.path
    );
    let listing = git::git_text(&dir, &["ls-tree", "-r", "--full-tree", &commit])
        .await
        .map_err(|_| git_internal())?;
    let mut submodules = Vec::new();
    for line in listing.lines() {
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split_whitespace();
        let mode = fields.next();
        let kind = fields.next();
        let Some(oid) = fields.next() else {
            continue;
        };
        if mode == Some("160000") && kind == Some("commit") {
            let url = urls.get(path).cloned().unwrap_or_default();
            let mut repository_id = None;
            if !url.is_empty() {
                let target = if url.starts_with("http://")
                    || url.starts_with("https://")
                    || url.starts_with("ssh://")
                {
                    let candidate = url
                        .strip_prefix(&format!("{http_base}/"))
                        .or_else(|| url.strip_prefix(&format!("{ssh_base}/")))
                        .map(ToOwned::to_owned)
                        .or_else(|| {
                            reqwest::Url::parse(&format!("{current_clone}/"))
                                .ok()
                                .and_then(|base| base.join(&url).ok())
                                .and_then(|joined| {
                                    joined
                                        .to_string()
                                        .strip_prefix(&format!("{http_base}/"))
                                        .map(ToOwned::to_owned)
                                })
                        });
                    candidate.and_then(|candidate| {
                        let candidate = candidate
                            .trim_end_matches('/')
                            .strip_suffix(".git")
                            .unwrap_or(candidate.trim_end_matches('/'));
                        let mut parts = candidate.splitn(3, '/');
                        let tenant = parts.next()?;
                        let namespace = parts.next()?;
                        let repo_path = parts.next()?;
                        (tenant == tenant_code)
                            .then(|| (namespace.to_owned(), repo_path.to_owned()))
                    })
                } else if url.starts_with("../") || url.starts_with("./") {
                    reqwest::Url::parse(&format!("{current_clone}/"))
                        .ok()
                        .and_then(|base| base.join(&url).ok())
                        .and_then(|joined| {
                            joined
                                .to_string()
                                .strip_prefix(&format!("{http_base}/"))
                                .map(ToOwned::to_owned)
                        })
                        .and_then(|candidate| {
                            let candidate = candidate
                                .trim_end_matches('/')
                                .strip_suffix(".git")
                                .unwrap_or(candidate.trim_end_matches('/'));
                            let mut parts = candidate.splitn(3, '/');
                            let tenant = parts.next()?;
                            let namespace = parts.next()?;
                            let repo_path = parts.next()?;
                            (tenant == tenant_code)
                                .then(|| (namespace.to_owned(), repo_path.to_owned()))
                        })
                } else {
                    None
                };
                if let Some((namespace, repo_path)) = target {
                    let target_id: Option<Uuid> = sqlx::query_scalar(
                        "SELECT id FROM repositories
                         WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
                    )
                    .bind(namespace)
                    .bind(repo_path)
                    .fetch_optional(&mut *a.tx)
                    .await?;
                    if let Some(target_id) = target_id
                        && let Some(target_access) =
                            load_repo(&mut a.tx, a.member, a.admin, target_id, false).await?
                        && target_access.require_read().is_ok()
                    {
                        repository_id = Some(target_id);
                    }
                }
            }
            submodules.push(SubmoduleView {
                path: path.to_owned(),
                url,
                commit_oid: oid.to_owned(),
                repository_id,
            });
        }
    }
    Ok(Json(submodules))
}
#[derive(Deserialize, IntoParams)]
struct BlameQuery {
    #[serde(rename = "ref", default)]
    reference: Option<String>,
    path: String,
}

#[derive(Serialize, ToSchema)]
struct BlameLine {
    commit: String,
    author: String,
    email: String,
    authored_at: String,
    summary: String,
    line: u32,
    content: String,
}

#[derive(Serialize, ToSchema)]
struct BlameView {
    #[serde(rename = "ref")]
    reference: String,
    commit: String,
    path: String,
    truncated: bool,
    lines: Vec<BlameLine>,
}

#[utoipa::path(get,path="/repositories/{id}/blame",params(BlameQuery),responses((status=200,body=BlameView),(status=403),(status=404),(status=422)))]
async fn repository_blame(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<BlameQuery>,
) -> Result<Json<BlameView>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let reference = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&access.row.default_branch)
        .to_owned();
    let commit = resolve_ref(&dir, &reference).await?;
    let path = query.path.trim().to_owned();
    valid_file_path(&path)?;
    let file = read_file(&dir, &commit, &path).await?;
    if file.binary {
        return Err(field_error("path", "二进制文件不支持逐行追溯"));
    }
    let output = git::git(
        &dir,
        &["blame", "--line-porcelain", &commit, "--", &path],
        None,
        &[],
    )
    .await
    .map_err(|_| git_internal())?;
    if !output.status.success() {
        return Err(field_error("path", "文件不存在或不支持追溯"));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = Vec::new();
    let mut truncated = false;
    let mut current_commit = String::new();
    let mut author = String::new();
    let mut email = String::new();
    let mut authored_at = String::new();
    let mut summary = String::new();
    let mut line_number = 0u32;
    for raw in text.lines() {
        if let Some(content) = raw.strip_prefix('\t') {
            if !current_commit.is_empty() {
                if lines.len() >= 2000 {
                    truncated = true;
                    break;
                }
                lines.push(BlameLine {
                    commit: current_commit.clone(),
                    author: author.clone(),
                    email: email.clone(),
                    authored_at: authored_at.clone(),
                    summary: summary.clone(),
                    line: line_number,
                    content: content.chars().take(500).collect(),
                });
            }
            continue;
        }
        if let Some(rest) = raw.strip_prefix("author ") {
            author = rest.to_owned();
            continue;
        }
        if let Some(rest) = raw.strip_prefix("author-mail ") {
            email = rest.trim_matches('<').trim_matches('>').to_owned();
            continue;
        }
        if let Some(rest) = raw.strip_prefix("author-time ") {
            authored_at = rest
                .trim()
                .parse::<i64>()
                .ok()
                .and_then(|seconds| DateTime::<Utc>::from_timestamp(seconds, 0))
                .map(|value| value.to_rfc3339())
                .unwrap_or_default();
            continue;
        }
        if let Some(rest) = raw.strip_prefix("summary ") {
            summary = rest.to_owned();
            continue;
        }
        let mut fields = raw.split_whitespace();
        if let Some(oid) = fields.next()
            && oid.len() == 40
            && oid.chars().all(|c| c.is_ascii_hexdigit())
        {
            current_commit = oid.to_owned();
            author.clear();
            email.clear();
            authored_at.clear();
            summary.clear();
            line_number = fields
                .nth(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
        }
    }
    Ok(Json(BlameView {
        reference,
        commit,
        path,
        truncated,
        lines,
    }))
}
#[derive(Deserialize, IntoParams)]
pub(crate) struct SearchQuery {
    q: String,
    #[serde(rename = "ref", default)]
    reference: Option<String>,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    language: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct SearchItem {
    path: String,
    line: Option<u32>,
    text: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub(crate) struct SearchResult {
    #[serde(rename = "ref")]
    reference: String,
    commit: String,
    mode: String,
    total: usize,
    truncated: bool,
    items: Vec<SearchItem>,
}

fn language_extensions(language: &str) -> Option<&'static [&'static str]> {
    Some(match language {
        "rust" => &["rs"],
        "python" => &["py"],
        "javascript" => &["js", "jsx", "mjs", "cjs"],
        "typescript" => &["ts", "tsx"],
        "go" => &["go"],
        "java" | "kotlin" => &["java", "kt", "kts"],
        "c" | "cpp" => &["c", "h", "cc", "cpp", "hpp"],
        "csharp" => &["cs"],
        "ruby" => &["rb"],
        "php" => &["php"],
        "shell" => &["sh", "bash", "zsh"],
        "markdown" => &["md", "markdown"],
        "json" => &["json"],
        "yaml" => &["yaml", "yml"],
        _ => return None,
    })
}

fn regex_escape(input: &str) -> String {
    let mut escaped = String::new();
    for character in input.chars() {
        if matches!(
            character,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|'
        ) {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn language_matches(path: &str, language: Option<&[&str]>) -> bool {
    let Some(extensions) = language else {
        return true;
    };
    path.rsplit_once('.')
        .map(|(_, extension)| {
            extensions
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
        .unwrap_or(false)
}

pub(crate) async fn search_repository_files(
    dir: &std::path::Path,
    default_branch: &str,
    query: &SearchQuery,
) -> Result<SearchResult> {
    let query_text = query.q.trim();
    if query_text.is_empty()
        || query_text.chars().count() > 200
        || query_text.chars().any(char::is_control)
    {
        return Err(field_error("q", "搜索内容应为 1 到 200 个字符"));
    }
    let mode = match query.mode.as_deref().unwrap_or("content") {
        "content" => "content",
        "path" => "path",
        "symbol" => "symbol",
        _ => {
            return Err(field_error(
                "mode",
                "搜索模式只能是 content、path 或 symbol",
            ));
        }
    };
    let language_name = query
        .language
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let language = language_name
        .map(|value| {
            language_extensions(value).ok_or_else(|| field_error("language", "不支持的语言过滤"))
        })
        .transpose()?;
    let limit = query.limit.unwrap_or(100).clamp(1, 200) as usize;
    let path = query
        .path
        .as_deref()
        .unwrap_or("")
        .trim_matches('/')
        .to_owned();
    if !path.is_empty() && !safe_path(&path) {
        return Err(field_error("path", "搜索路径不合法"));
    }
    let reference = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(default_branch)
        .to_owned();
    let commit = resolve_ref(dir, &reference).await?;
    let mut items = Vec::new();
    let mut total = 0usize;
    let mut truncated = false;
    if mode == "content" || mode == "symbol" {
        let mut args: Vec<String> = vec!["grep".to_owned(), "-n".to_owned(), "-I".to_owned()];
        if mode == "symbol" {
            let escaped = regex_escape(query_text);
            let pattern = format!(
                "(^|[[:space:]])(fn|function|class|struct|interface|enum|type|def|const|let|var|fun|func)[[:space:]]+{escaped}([^[:alnum:]_]|$)"
            );
            args.push("-E".to_owned());
            args.push("-e".to_owned());
            args.push(pattern);
        } else {
            args.push("-F".to_owned());
            args.push("-e".to_owned());
            args.push(query_text.to_owned());
        }
        args.push(commit.clone());
        args.push("--".to_owned());
        if !path.is_empty() {
            args.push(path.clone());
        }
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let output = git::git(dir, &refs, None, &[])
            .await
            .map_err(|_| git_internal())?;
        if output.status.success() {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let mut fields = line.splitn(4, ':');
                let _prefix = fields.next();
                let Some(file_path) = fields.next() else {
                    continue;
                };
                if !language_matches(file_path, language) {
                    continue;
                }
                let Some(line_number) = fields.next() else {
                    continue;
                };
                let text = fields.next().unwrap_or("");
                total += 1;
                if items.len() >= limit {
                    truncated = true;
                    continue;
                }
                items.push(SearchItem {
                    path: file_path.to_owned(),
                    line: line_number.parse::<u32>().ok(),
                    text: Some(text.chars().take(400).collect()),
                });
            }
        } else if output.status.code() != Some(1) {
            return Err(git_internal());
        }
    } else {
        let listing = git::git_text(dir, &["ls-tree", "-r", "--name-only", &commit])
            .await
            .map_err(|_| git_internal())?;
        let needle = query_text.to_lowercase();
        let prefix = if path.is_empty() {
            None
        } else {
            Some(format!("{path}/"))
        };
        for name in listing.lines() {
            if let Some(prefix) = &prefix
                && name != path
                && !name.starts_with(prefix)
            {
                continue;
            }
            if name.to_lowercase().contains(&needle) && language_matches(name, language) {
                total += 1;
                if items.len() >= limit {
                    truncated = true;
                    continue;
                }
                items.push(SearchItem {
                    path: name.to_owned(),
                    line: None,
                    text: None,
                });
            }
        }
    }
    Ok(SearchResult {
        reference,
        commit,
        mode: mode.to_owned(),
        total,
        truncated,
        items,
    })
}

#[utoipa::path(get,path="/repositories/{id}/search",params(SearchQuery),responses((status=200,body=SearchResult),(status=403),(status=404),(status=422)))]
async fn repository_search(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResult>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    Ok(Json(
        search_repository_files(&dir, &access.row.default_branch, &query).await?,
    ))
}
#[utoipa::path(get,path="/repositories/{id}/tree",params(RefQuery),responses((status=200,body=TreeView),(status=403),(status=404),(status=422)))]
async fn repository_tree(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<RefQuery>,
) -> Result<Json<TreeView>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let reference = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&access.row.default_branch)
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

#[utoipa::path(get,path="/repositories/{id}/file",params(RefQuery),responses((status=200,body=FileView),(status=403),(status=404),(status=422)))]
async fn repository_file(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<RefQuery>,
) -> Result<Json<FileView>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let reference = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&access.row.default_branch)
        .to_owned();
    let commit = resolve_ref(&dir, &reference).await?;
    let path = query.path.as_deref().unwrap_or("");
    Ok(Json(read_file(&dir, &commit, path).await?))
}

#[derive(Deserialize, ToSchema)]
struct FileCommitInput {
    branch: String,
    path: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    encoding: Option<String>,
    message: String,
    #[serde(default)]
    expected_oid: Option<String>,
    #[serde(default)]
    delete: Option<bool>,
}

#[derive(Serialize, ToSchema)]
struct FileCommitResult {
    request_id: Uuid,
    branch: String,
    path: String,
    commit_oid: String,
    old_oid: String,
    deleted: bool,
}

fn directory_bytes(path: &std::path::Path) -> i64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0i64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total += directory_bytes(&path);
        } else if let Ok(metadata) = entry.metadata() {
            total += metadata.len() as i64;
        }
    }
    total
}

pub(crate) async fn repository_used_bytes(
    tx: &mut Tx,
    repo_id: Uuid,
    git_root: &std::path::Path,
) -> Result<i64> {
    let used: i64 = sqlx::query_scalar(
        "SELECT COALESCE((
             SELECT sum(size) FROM lfs_objects
              WHERE tenant_id=current_tenant() AND repository_id=$1
           ),0)::bigint + COALESCE((
             SELECT sum(size) FROM pipeline_artifacts
              WHERE tenant_id=current_tenant() AND repository_id=$1
           ),0)::bigint + COALESCE((
             SELECT sum(size) FROM package_versions
              WHERE tenant_id=current_tenant() AND repository_id=$1
           ),0)::bigint + COALESCE((
             SELECT sum(size) FROM release_assets
              WHERE tenant_id=current_tenant() AND repository_id=$1
           ),0)::bigint",
    )
    .bind(repo_id)
    .fetch_one(&mut **tx)
    .await?;
    let tenant: Option<Uuid> = sqlx::query_scalar(
        "SELECT tenant_id FROM repositories
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(repo_id)
    .fetch_optional(&mut **tx)
    .await?;
    let cache = tenant
        .map(|tenant| {
            directory_bytes(
                &git_root
                    .join("cache")
                    .join(tenant.to_string())
                    .join(repo_id.to_string()),
            )
        })
        .unwrap_or(0);
    Ok(used.saturating_add(cache))
}

pub(crate) async fn repository_remaining_quota(
    tx: &mut Tx,
    repo_id: Uuid,
    git_root: &std::path::Path,
) -> Result<Option<i64>> {
    let quota: Option<i64> = sqlx::query_scalar(
        "SELECT quota_bytes FROM repositories
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(repo_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(quota) = quota else {
        return Ok(None);
    };
    let used = repository_used_bytes(tx, repo_id, git_root).await?;
    Ok(Some(quota.saturating_sub(used)))
}

pub(crate) async fn ensure_repository_capacity(
    tx: &mut Tx,
    repo_id: Uuid,
    additional: i64,
    git_root: &std::path::Path,
) -> Result<()> {
    let quota: Option<i64> = sqlx::query_scalar(
        "SELECT quota_bytes FROM repositories
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(repo_id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(quota) = quota else {
        return Ok(());
    };
    let used = repository_used_bytes(tx, repo_id, git_root).await?;
    if used.saturating_add(additional) > quota {
        return Err(Error::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "insufficient_storage",
            "仓库容量配额不足，请释放空间或调整仓库配额",
        ));
    }
    Ok(())
}

pub(crate) fn valid_file_path(path: &str) -> Result<()> {
    if path.is_empty() || path.starts_with('/') || path.ends_with('/') || path.chars().count() > 500
    {
        return Err(field_error("path", "文件路径应为 1 到 500 个字符"));
    }
    for segment in path.split('/') {
        if segment.is_empty()
            || segment == "."
            || segment == ".."
            || segment.eq_ignore_ascii_case(".git")
            || segment.chars().any(char::is_control)
        {
            return Err(field_error("path", "文件路径不合法"));
        }
    }
    Ok(())
}

#[utoipa::path(post,path="/repositories/{id}/file",request_body=FileCommitInput,responses((status=200,body=FileCommitResult),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_file_commit(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<FileCommitInput>,
) -> Result<Json<FileCommitResult>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    access.require_writable()?;
    let branch = input.branch.trim();
    if !git::valid_branch_name(branch) {
        return Err(field_error("branch", "分支名称不合法"));
    }
    valid_file_path(input.path.trim())?;
    let path = input.path.trim().to_owned();
    let message = input.message.trim();
    if message.is_empty() || message.chars().count() > 2000 {
        return Err(field_error("message", "提交说明应为 1 到 2000 个字符"));
    }
    let deleted = input.delete.unwrap_or(false);
    let bytes = if deleted {
        Vec::new()
    } else {
        let limit = 10 * 1024 * 1024;
        let decoded = match input.encoding.as_deref().unwrap_or("text") {
            "text" => input.content.into_bytes(),
            "base64" => {
                let encoded: String = input
                    .content
                    .chars()
                    .filter(|ch| !ch.is_whitespace())
                    .collect();
                STANDARD
                    .decode(encoded)
                    .map_err(|_| field_error("content", "文件内容不是有效的 Base64"))?
            }
            _ => return Err(field_error("encoding", "文件编码只能是 text 或 base64")),
        };
        if decoded.len() > limit {
            return Err(field_error("content", "文件内容不能超过 10MB"));
        }
        decoded
    };
    let dir = git::repo_git_dir(app.git_root(), access.row.tenant_id, id);
    let lock = git::push_lock(id);
    let _guard = lock.lock_owned().await;
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let reference = format!("refs/heads/{branch}");
    let old_oid = refs.get(&reference).cloned();
    if old_oid.is_none() {
        if !refs.is_empty() || branch != access.row.default_branch {
            return Err(field_error("branch", "分支不存在"));
        }
    } else {
        let effective = git::effective_rules(&access.rules, &reference);
        if effective.require_pr {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "受保护分支需通过合并请求修改",
            ));
        }
        if effective.require_signatures {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "当前分支要求签名提交，不能通过网页提交",
            ));
        }
    }
    if let Some(expected) = input.expected_oid.as_deref()
        && old_oid.as_deref() != Some(expected)
    {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "分支已发生变化，请刷新后重试",
        ));
    }
    let old_for_ref = old_oid.clone().unwrap_or_else(|| git::ZERO_OID.to_owned());
    let index_dir = app.git_root().join(".web-index");
    std::fs::create_dir_all(&index_dir).map_err(|_| git_internal())?;
    let index_path = index_dir.join(Uuid::new_v4().to_string());
    let index_text = index_path.to_string_lossy().into_owned();
    let index_env = [("GIT_INDEX_FILE", index_text.as_str())];
    let tree_result: std::result::Result<String, Error> = async {
        if let Some(parent) = old_oid.as_deref() {
            git::git_ok_env(&dir, &["read-tree", parent], &index_env)
                .await
                .map_err(|_| git_internal())?;
        } else {
            git::git_ok_env(&dir, &["read-tree", "--empty"], &index_env)
                .await
                .map_err(|_| git_internal())?;
        }
        if deleted {
            let Some(parent) = old_oid.as_deref() else {
                return Err(field_error("path", "文件不存在"));
            };
            let entry = git::git_text(&dir, &["ls-tree", parent, "--", &path])
                .await
                .map_err(|_| git_internal())?;
            if entry.trim().is_empty() {
                return Err(field_error("path", "文件不存在"));
            }
            if !entry.starts_with("100644 blob") && !entry.starts_with("100755 blob") {
                return Err(field_error("path", "目标不是普通文件"));
            }
            let remove = format!("0 {}\t{}\n", git::ZERO_OID, path);
            let output = git::git(
                &dir,
                &["update-index", "--index-info"],
                Some(remove.into_bytes()),
                &index_env,
            )
            .await
            .map_err(|_| git_internal())?;
            if !output.status.success() {
                return Err(git_internal());
            }
        } else {
            let output = git::git(&dir, &["hash-object", "-w", "--stdin"], Some(bytes), &[])
                .await
                .map_err(|_| git_internal())?;
            if !output.status.success() {
                return Err(git_internal());
            }
            let blob = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !git::valid_oid(&blob) {
                return Err(git_internal());
            }
            let entry = format!("100644,{blob},{path}");
            git::git_ok_env(
                &dir,
                &["update-index", "--add", "--cacheinfo", &entry],
                &index_env,
            )
            .await
            .map_err(|_| git_internal())?;
        }
        let tree = git::git_ok_env(&dir, &["write-tree"], &index_env)
            .await
            .map_err(|_| git_internal())?;
        String::from_utf8(tree)
            .map(|value| value.trim().to_owned())
            .map_err(|_| git_internal())
    }
    .await;
    let _ = std::fs::remove_file(&index_path);
    let tree = tree_result?;
    let username: String = sqlx::query_scalar(
        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let email = format!("{username}@nexora.local");
    let envs = [
        ("GIT_AUTHOR_NAME", username.as_str()),
        ("GIT_AUTHOR_EMAIL", email.as_str()),
        ("GIT_COMMITTER_NAME", username.as_str()),
        ("GIT_COMMITTER_EMAIL", email.as_str()),
    ];
    let mut commit_args: Vec<&str> = vec!["commit-tree", tree.as_str(), "-m", message];
    if let Some(parent) = old_oid.as_deref() {
        commit_args.extend(["-p", parent]);
    }
    let output = git::git_ok_env(&dir, &commit_args, &envs)
        .await
        .map_err(|_| git_internal())?;
    let new_oid = String::from_utf8(output)
        .map_err(|_| git_internal())?
        .trim()
        .to_owned();
    if !git::valid_oid(&new_oid) {
        return Err(git_internal());
    }
    let request_id = a.request_id();
    let operation_id = ref_operation::persist_intent(
        &a.pool,
        a.tenant,
        RefIntent::session(
            id,
            request_id,
            a.member,
            "file.commit",
            &reference,
            &old_for_ref,
            &new_oid,
        ),
    )
    .await
    .map_err(|_| git_internal())?;
    if ref_operation::update_ref(&dir, &reference, &old_for_ref, &new_oid)
        .await
        .is_err()
    {
        let _ =
            ref_operation::recover_operation(&a.pool, a.tenant, app.git_root(), operation_id).await;
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "分支在提交前发生变化，请刷新后重试",
        ));
    }
    let pool = a.pool.clone();
    let tenant = a.tenant;
    a.finish_id("repository.file.commit", format!("{id} {branch} {path}"))
        .await?;
    if let Err(error) =
        ref_operation::recover_operation(&pool, tenant, app.git_root(), operation_id).await
    {
        tracing::error!("finalize web commit operation failed: {error}");
    }
    Ok(Json(FileCommitResult {
        request_id,
        branch: branch.to_owned(),
        path,
        commit_oid: new_oid,
        old_oid: old_for_ref,
        deleted,
    }))
}

#[derive(Serialize, ToSchema)]
pub(crate) struct CommitView {
    pub(crate) oid: String,
    pub(crate) parents: Vec<String>,
    pub(crate) author: String,
    pub(crate) email: String,
    pub(crate) authored_at: String,
    pub(crate) subject: String,
    pub(crate) signature: String,
    pub(crate) signer: String,
}

pub(crate) fn parse_commits(text: &str) -> Vec<CommitView> {
    let mut commits = Vec::new();
    for record in text.split('\x1e') {
        let record = record.trim_matches(['\n', '\r']);
        if record.is_empty() {
            continue;
        }
        let fields: Vec<&str> = record.split('\x1f').collect();
        if fields.len() < 8 {
            continue;
        }
        commits.push(CommitView {
            oid: fields[0].to_owned(),
            parents: fields[1]
                .split_whitespace()
                .map(ToOwned::to_owned)
                .collect(),
            author: fields[2].to_owned(),
            email: fields[3].to_owned(),
            authored_at: fields[4].to_owned(),
            subject: fields[5].to_owned(),
            signature: fields[6].to_owned(),
            signer: fields[7].to_owned(),
        });
    }
    commits
}

#[derive(Deserialize, IntoParams)]
struct CommitsQuery {
    #[serde(rename = "ref", default)]
    reference: Option<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    until: Option<String>,
}

#[utoipa::path(get,path="/repositories/{id}/commits",params(CommitsQuery),responses((status=200,body=[CommitView]),(status=403),(status=404),(status=422)))]
async fn repository_commits(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<CommitsQuery>,
) -> Result<Json<Vec<CommitView>>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let explicit = query
        .reference
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let reference = explicit
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| access.row.default_branch.clone());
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
    let author = query
        .author
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if author
        .is_some_and(|value| value.chars().count() > 100 || value.chars().any(char::is_control))
    {
        return Err(field_error("author", "作者过滤条件不合法"));
    }
    let mut since = None;
    let mut until = None;
    for (field, value) in [
        ("since", query.since.as_deref()),
        ("until", query.until.as_deref()),
    ] {
        let value = value.map(str::trim).filter(|value| !value.is_empty());
        if value
            .is_some_and(|value| value.chars().count() > 40 || value.chars().any(char::is_control))
        {
            return Err(field_error(field, "时间过滤条件不合法"));
        }
        if field == "since" {
            since = value;
        } else {
            until = value;
        }
    }
    let mut args = vec![
        "log".to_owned(),
        "-n".to_owned(),
        limit_text,
        "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%aI%x1f%s%x1f%G?%x1f%GS%x1e".to_owned(),
    ];
    if let Some(author) = author {
        args.push(format!("--author={author}"));
    }
    if let Some(since) = since {
        args.push(format!("--since={since}"));
    }
    if let Some(until) = until {
        args.push(format!("--until={until}"));
    }
    args.push(commit);
    args.push("--".to_owned());
    let path = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(path) = path {
        if !safe_path(path) {
            return Err(field_error("path", "路径不合法"));
        }
        args.push(path.to_owned());
    }
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let text = git::git_text(&dir, &refs)
        .await
        .map_err(|_| git_internal())?;
    Ok(Json(parse_commits(&text)))
}

#[derive(Deserialize, IntoParams)]
struct CompareQuery {
    base: String,
    head: String,
}

#[derive(Serialize, ToSchema)]
struct FileChange {
    status: String,
    path: String,
    previous_path: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct CompareView {
    base_oid: String,
    head_oid: String,
    merge_base: Option<String>,
    behind: u32,
    ahead: u32,
    direct: Vec<FileChange>,
    from_merge_base: Vec<FileChange>,
    commits: Vec<CommitView>,
}

fn parse_name_status(output: &[u8]) -> Vec<FileChange> {
    let mut changes = Vec::new();
    let mut items = output.split(|byte| *byte == 0);
    while let Some(status) = items.next() {
        if status.is_empty() {
            continue;
        }
        let status = String::from_utf8_lossy(status).into_owned();
        let Some(path) = items.next() else {
            break;
        };
        let path = String::from_utf8_lossy(path).into_owned();
        let mut previous_path = None;
        let mut final_path = path;
        if status.starts_with('R') || status.starts_with('C') {
            previous_path = Some(final_path);
            let Some(next) = items.next() else {
                break;
            };
            final_path = String::from_utf8_lossy(next).into_owned();
        }
        changes.push(FileChange {
            status,
            path: final_path,
            previous_path,
        });
    }
    changes
}

#[utoipa::path(get,path="/repositories/{id}/compare",params(CompareQuery),responses((status=200,body=CompareView),(status=403),(status=404),(status=422)))]
async fn repository_compare(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<CompareQuery>,
) -> Result<Json<CompareView>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let base = resolve_ref(&dir, query.base.trim()).await?;
    let head = resolve_ref(&dir, query.head.trim()).await?;
    let merge_base = git::git_maybe(&dir, &["merge-base", &base, &head])
        .await
        .map_err(|_| git_internal())?
        .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
        .filter(|value| !value.is_empty());
    let counts = git::git_text(
        &dir,
        &[
            "rev-list",
            "--left-right",
            "--count",
            &format!("{base}...{head}"),
        ],
    )
    .await
    .map_err(|_| git_internal())?;
    let mut numbers = counts.split_whitespace();
    let behind = numbers.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let ahead = numbers.next().and_then(|v| v.parse().ok()).unwrap_or(0);
    let direct = parse_name_status(
        &git::git_ok(&dir, &["diff", "--name-status", "-z", &base, &head])
            .await
            .map_err(|_| git_internal())?,
    );
    let from_merge_base = parse_name_status(
        &git::git_ok(
            &dir,
            &["diff", "--name-status", "-z", &format!("{base}...{head}")],
        )
        .await
        .map_err(|_| git_internal())?,
    );
    let range = merge_base
        .as_deref()
        .map(|base| format!("{base}..{head}"))
        .unwrap_or_else(|| format!("{base}..{head}"));
    let commits_text = git::git_text(
        &dir,
        &[
            "log",
            "-n",
            "200",
            "--format=%H%x1f%P%x1f%an%x1f%ae%x1f%aI%x1f%s%x1f%G?%x1f%GS%x1e",
            &range,
        ],
    )
    .await
    .map_err(|_| git_internal())?;
    Ok(Json(CompareView {
        base_oid: base,
        head_oid: head,
        merge_base,
        behind,
        ahead,
        direct,
        from_merge_base,
        commits: parse_commits(&commits_text),
    }))
}

#[derive(Serialize, ToSchema)]
struct BranchView {
    name: String,
    oid: String,
    author: String,
    email: String,
    authored_at: String,
    subject: String,
    protected: bool,
    default: bool,
    ahead: i64,
    behind: i64,
    pull_requests: Vec<i32>,
    last_pusher: Option<String>,
}

#[utoipa::path(get,path="/repositories/{id}/branches",responses((status=200,body=[BranchView]),(status=403),(status=404)))]
async fn repository_branches(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<BranchView>>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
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
    let pull_rows: Vec<(String, i32)> = sqlx::query_as(
        "SELECT source_branch,number FROM pull_requests
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND state='open'
         ORDER BY number",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut pull_map: std::collections::HashMap<String, Vec<i32>> =
        std::collections::HashMap::new();
    for (source_branch, number) in pull_rows {
        pull_map.entry(source_branch).or_default().push(number);
    }
    let push_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT DISTINCT ON (ro.ref_name) ro.ref_name,m.name
         FROM ref_operations ro
         JOIN memberships m ON m.id=ro.actor_membership_id
         WHERE ro.tenant_id=current_tenant() AND ro.repository_id=$1
           AND ro.status='succeeded' AND ro.ref_name LIKE 'refs/heads/%'
         ORDER BY ro.ref_name,ro.created_at DESC,ro.id DESC",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    let push_map: std::collections::HashMap<String, String> = push_rows
        .into_iter()
        .filter_map(|(reference, name)| {
            reference
                .strip_prefix("refs/heads/")
                .map(|branch| (branch.to_owned(), name))
        })
        .collect();
    let default_branch = access.row.default_branch.clone();
    let mut branches = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split('\0').collect();
        if fields.len() < 6 {
            continue;
        }
        let Some(name) = fields[0].strip_prefix("refs/heads/") else {
            continue;
        };
        let effective = git::effective_rules(&access.rules, fields[0]);
        let (ahead, behind) = if name == default_branch {
            (0, 0)
        } else {
            let counts = git::git_text(
                &dir,
                &[
                    "rev-list",
                    "--left-right",
                    "--count",
                    &format!("refs/heads/{default_branch}...refs/heads/{name}"),
                ],
            )
            .await
            .map_err(|_| git_internal())?;
            let mut numbers = counts.split_whitespace();
            let behind = numbers
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let ahead = numbers
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            (ahead, behind)
        };
        branches.push(BranchView {
            name: name.to_owned(),
            oid: fields[1].to_owned(),
            author: fields[2].to_owned(),
            email: fields[3].to_owned(),
            authored_at: fields[4].to_owned(),
            subject: fields[5].to_owned(),
            protected: effective.require_pr,
            default: name == default_branch,
            ahead,
            behind,
            pull_requests: pull_map.get(name).cloned().unwrap_or_default(),
            last_pusher: push_map.get(name).cloned(),
        });
    }
    branches.sort_by(|a, b| b.default.cmp(&a.default).then_with(|| a.name.cmp(&b.name)));
    Ok(Json(branches))
}

async fn persist_session_ref(
    a: &Auth,
    repository_id: Uuid,
    operation: &str,
    reference: &str,
    old_oid: &str,
    new_oid: &str,
) -> Result<Uuid> {
    ref_operation::persist_intent(
        &a.pool,
        a.tenant,
        RefIntent::session(
            repository_id,
            a.request_id(),
            a.member,
            operation,
            reference,
            old_oid,
            new_oid,
        ),
    )
    .await
    .map_err(|_| git_internal())
}

async fn finalize_ref(pool: &PgPool, tenant: Uuid, git_root: &std::path::Path, operation_id: Uuid) {
    if let Err(error) = ref_operation::recover_operation(pool, tenant, git_root, operation_id).await
    {
        tracing::error!("finalize Git ref operation {operation_id} failed: {error}");
    }
}

#[derive(Deserialize, ToSchema)]
struct BranchInput {
    name: String,
    #[serde(default)]
    from: Option<String>,
}

#[utoipa::path(post,path="/repositories/{id}/branches",request_body=BranchInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_branch_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<BranchInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    access.require_writable()?;
    let name = input.name.trim();
    if !git::valid_branch_name(name) {
        return Err(field_error("name", "分支名称不合法"));
    }
    let reference = format!("refs/heads/{name}");
    let effective = git::effective_rules(&access.rules, &reference);
    if effective.require_pr {
        return Err(field_error("name", "该分支受保护，请通过合并请求创建"));
    }
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let from = input
        .from
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&access.row.default_branch)
        .to_owned();
    let commit = resolve_ref(&dir, &from).await?;
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    if refs.contains_key(&reference) {
        return Err(Error::new(StatusCode::CONFLICT, "conflict", "分支已存在"));
    }
    let operation_id =
        persist_session_ref(&a, id, "branch.created", &reference, git::ZERO_OID, &commit).await?;
    if ref_operation::update_ref(&dir, &reference, git::ZERO_OID, &commit)
        .await
        .is_err()
    {
        let _ =
            ref_operation::recover_operation(&a.pool, a.tenant, app.git_root(), operation_id).await;
        return Err(git_internal());
    }
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let result = a
        .finish("repository.branch.create", format!("{id} {name}"))
        .await?;
    finalize_ref(&pool, tenant, app.git_root(), operation_id).await;
    Ok(result)
}

#[derive(Deserialize, IntoParams)]
struct NameQuery {
    name: String,
}

#[utoipa::path(delete,path="/repositories/{id}/branches",params(NameQuery),responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_branch_delete(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<NameQuery>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    access.require_writable()?;
    let name = query.name.trim_start_matches('/');
    if !git::valid_branch_name(name) {
        return Err(field_error("name", "分支名称不合法"));
    }
    if name == access.row.default_branch {
        return Err(field_error("name", "不能删除默认分支"));
    }
    let reference = format!("refs/heads/{name}");
    let effective = git::effective_rules(&access.rules, &reference);
    if effective.block_delete {
        return Err(field_error("name", "该分支受保护，禁止删除"));
    }
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let Some(oid) = refs.get(&reference).cloned() else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "分支不存在"));
    };
    let operation_id =
        persist_session_ref(&a, id, "branch.deleted", &reference, &oid, git::ZERO_OID).await?;
    if ref_operation::update_ref(&dir, &reference, &oid, git::ZERO_OID)
        .await
        .is_err()
    {
        let _ =
            ref_operation::recover_operation(&a.pool, a.tenant, app.git_root(), operation_id).await;
        return Err(git_internal());
    }
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let result = a
        .finish("repository.branch.delete", format!("{id} {name}"))
        .await?;
    finalize_ref(&pool, tenant, app.git_root(), operation_id).await;
    Ok(result)
}

#[derive(Serialize, ToSchema)]
struct TagView {
    name: String,
    oid: String,
    target: String,
    annotated: bool,
    tagger: String,
    created_at: String,
    subject: String,
}

#[utoipa::path(get,path="/repositories/{id}/tags",responses((status=200,body=[TagView]),(status=403),(status=404)))]
async fn repository_tags(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
) -> Result<Json<Vec<TagView>>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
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
        tags.push(TagView {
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
    tags.sort_by(|a, b| b.name.cmp(&a.name));
    Ok(Json(tags))
}

#[derive(Deserialize, ToSchema)]
struct TagInput {
    name: String,
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[utoipa::path(post,path="/repositories/{id}/tags",request_body=TagInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn repository_tag_create(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Json(input): Json<TagInput>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    access.require_writable()?;
    let name = input.name.trim();
    if !git::valid_branch_name(name) {
        return Err(field_error("name", "标签名称不合法"));
    }
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let target = input
        .target
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(&access.row.default_branch)
        .to_owned();
    let commit = resolve_ref(&dir, &target).await?;
    let reference = format!("refs/tags/{name}");
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    if refs.contains_key(&reference) {
        return Err(Error::new(StatusCode::CONFLICT, "conflict", "标签已存在"));
    }
    let username: String = sqlx::query_scalar(
        "SELECT u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    let email = format!("{username}@nexora.local");
    let new_oid = match input
        .message
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty())
    {
        Some(message) => {
            // Create only the tag object here. The ref itself moves after the
            // durable intent commits, just like lightweight tags and branches.
            let object = format!(
                "object {commit}\ntype commit\ntag {name}\ntagger {username} <{email}> {} +0000\n\n{message}\n",
                Utc::now().timestamp()
            );
            let output = git::git(&dir, &["mktag"], Some(object.into_bytes()), &[])
                .await
                .map_err(|_| git_internal())?;
            if !output.status.success() {
                return Err(git_internal());
            }
            String::from_utf8(output.stdout)
                .map_err(|_| git_internal())?
                .trim()
                .to_owned()
        }
        None => commit.clone(),
    };
    if !git::valid_oid(&new_oid) {
        return Err(git_internal());
    }
    let operation_id =
        persist_session_ref(&a, id, "tag.created", &reference, git::ZERO_OID, &new_oid).await?;
    if ref_operation::update_ref(&dir, &reference, git::ZERO_OID, &new_oid)
        .await
        .is_err()
    {
        let _ =
            ref_operation::recover_operation(&a.pool, a.tenant, app.git_root(), operation_id).await;
        return Err(git_internal());
    }
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let result = a
        .finish("repository.tag.create", format!("{id} {name}"))
        .await?;
    finalize_ref(&pool, tenant, app.git_root(), operation_id).await;
    Ok(result)
}

#[utoipa::path(delete,path="/repositories/{id}/tags",params(NameQuery),responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn repository_tag_delete(
    mut a: Auth,
    State(app): State<App>,
    Path(id): Path<Uuid>,
    Query(query): Query<NameQuery>,
) -> Result<Json<Change>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_role("developer")?;
    access.require_writable()?;
    let name = query.name.trim_start_matches('/');
    if !git::valid_branch_name(name) {
        return Err(field_error("name", "标签名称不合法"));
    }
    let reference = format!("refs/tags/{name}");
    let effective = git::effective_rules(&access.rules, &reference);
    if effective.block_delete {
        return Err(field_error("name", "该标签受保护，禁止删除"));
    }
    let dir = git::repo_git_dir(app.git_root(), a.tenant, id);
    let refs = git::all_refs(&dir).await.map_err(|_| git_internal())?;
    let Some(oid) = refs.get(&reference).cloned() else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "标签不存在"));
    };
    let operation_id =
        persist_session_ref(&a, id, "tag.deleted", &reference, &oid, git::ZERO_OID).await?;
    if ref_operation::update_ref(&dir, &reference, &oid, git::ZERO_OID)
        .await
        .is_err()
    {
        let _ =
            ref_operation::recover_operation(&a.pool, a.tenant, app.git_root(), operation_id).await;
        return Err(git_internal());
    }
    let pool = a.pool.clone();
    let tenant = a.tenant;
    let result = a
        .finish("repository.tag.delete", format!("{id} {name}"))
        .await?;
    finalize_ref(&pool, tenant, app.git_root(), operation_id).await;
    Ok(result)
}

#[derive(Deserialize, IntoParams)]
struct EventQuery {
    #[serde(default)]
    limit: Option<u32>,
}

#[derive(Serialize, ToSchema, FromRow)]
struct EventView {
    id: Uuid,
    event_key: String,
    kind: String,
    payload: Value,
    actor_name: Option<String>,
    actor_username: Option<String>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repositories/{id}/events",params(EventQuery),responses((status=200,body=[EventView]),(status=403),(status=404)))]
async fn repository_events(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Query(query): Query<EventQuery>,
) -> Result<Json<Vec<EventView>>> {
    let access = load_repo(&mut a.tx, a.member, a.admin, id, false)
        .await?
        .ok_or_else(repo_not_found)?;
    access.require_read()?;
    let limit = query.limit.unwrap_or(50).clamp(1, 200) as i64;
    let rows: Vec<EventView> = sqlx::query_as(
        "SELECT e.id,e.event_key,e.kind,e.payload,m.name actor_name,u.username actor_username,
           e.created_at
         FROM repository_events e LEFT JOIN memberships m ON m.id=e.actor_membership_id
         LEFT JOIN users u ON u.id=m.user_id
         WHERE e.tenant_id=current_tenant() AND e.repository_id=$1
         ORDER BY e.created_at DESC,e.id DESC LIMIT $2",
    )
    .bind(id)
    .bind(limit)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Serialize, ToSchema, FromRow)]
struct TokenView {
    id: Uuid,
    name: String,
    token_prefix: String,
    scopes: Vec<String>,
    repository_ids: Option<Vec<Uuid>>,
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/repository-tokens",responses((status=200,body=[TokenView])))]
async fn repository_tokens(mut a: Auth) -> Result<Json<Vec<TokenView>>> {
    let rows: Vec<TokenView> = sqlx::query_as(
        "SELECT id,name,token_prefix,scopes,repository_ids,expires_at,revoked_at,last_used_at,created_at
         FROM repository_tokens
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND kind='user'
         ORDER BY created_at DESC",
    )
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

fn random_token() -> Result<String> {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "无法生成访问令牌",
        )
    })?;
    let mut token = String::from("nxp_");
    for byte in bytes {
        token.push_str(&format!("{byte:02x}"));
    }
    Ok(token)
}

/// Issue one short-lived Git HTTP credential for a concrete runtime attempt.
/// Only its digest and non-secret frozen grants are persisted.
pub(crate) async fn issue_runtime_git_token(
    tx: &mut Tx,
    membership_id: Uuid,
    run_id: Uuid,
    attempt_no: i32,
    grants: &[super::agent::RuntimeRepositoryGrant],
    lease_seconds: i64,
) -> std::result::Result<Option<String>, String> {
    if grants.is_empty() {
        return Ok(None);
    }
    let token = random_token().map_err(|error| error.message().to_owned())?;
    let hash = Sha256::digest(token.as_bytes());
    let prefix: String = token.chars().take(12).collect();
    let repository_ids: Vec<Uuid> = grants.iter().map(|grant| grant.repository_id).collect();
    let write = grants.iter().any(|grant| grant.access == "write");
    let scopes = if write {
        vec!["repo:read".to_owned(), "repo:write".to_owned()]
    } else {
        vec!["repo:read".to_owned()]
    };
    let input_versions: serde_json::Value =
        sqlx::query_scalar("SELECT input_versions FROM agent_runtime_runs WHERE id=$1")
            .bind(run_id)
            .fetch_one(&mut **tx)
            .await
            .map_err(|error| error.to_string())?;
    let frozen = grants
        .iter()
        .map(|grant| {
            json!({
                "repository_id": grant.repository_id,
                "access": grant.access,
                "base_commit": grant.base_commit,
                "allowed_ref": grant.work_branch.as_ref().map(|branch| format!("refs/heads/{branch}")),
                "agent_id": input_versions.get("agent_id"),
                "agent_version": input_versions.get("agent_version"),
                "task_id": input_versions.get("task_id"),
            })
        })
        .collect::<Vec<_>>();
    sqlx::query(
        "INSERT INTO repository_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           scopes,repository_ids,expires_at,kind,run_id,attempt_no,repository_grants)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,
           now()+make_interval(secs => $7),'runtime',$8,$9,$10)",
    )
    .bind(membership_id)
    .bind(format!("agent-git:{run_id}:{attempt_no}"))
    .bind(&prefix)
    .bind(hash.as_slice())
    .bind(&scopes)
    .bind(&repository_ids)
    .bind(lease_seconds.clamp(60, 86_400) as f64 + 300.0)
    .bind(run_id)
    .bind(attempt_no)
    .bind(Value::Array(frozen))
    .execute(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    Ok(Some(token))
}

pub(crate) async fn revoke_runtime_git_tokens(
    tx: &mut Tx,
    run_id: Uuid,
) -> std::result::Result<(), String> {
    sqlx::query(
        "UPDATE repository_tokens SET revoked_at=COALESCE(revoked_at,now())
         WHERE kind='runtime' AND run_id=$1 AND revoked_at IS NULL",
    )
    .bind(run_id)
    .execute(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    Ok(())
}

#[derive(Deserialize, ToSchema)]
struct TokenInput {
    name: String,
    #[serde(default)]
    scopes: Option<Vec<String>>,
    #[serde(default)]
    repository_ids: Option<Vec<Uuid>>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Serialize, ToSchema)]
struct TokenCreated {
    request_id: Uuid,
    id: Uuid,
    name: String,
    token: String,
    token_prefix: String,
    scopes: Vec<String>,
    repository_ids: Option<Vec<Uuid>>,
    expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(post,path="/repository-tokens",request_body=TokenInput,responses((status=200,body=TokenCreated),(status=422)))]
async fn token_create(mut a: Auth, Json(input): Json<TokenInput>) -> Result<Json<TokenCreated>> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(field_error("name", "令牌名称应为 1 到 80 个字符"));
    }
    let mut scopes = input
        .scopes
        .unwrap_or_else(|| vec!["repo:read".to_owned(), "repo:write".to_owned()]);
    scopes.sort();
    scopes.dedup();
    if scopes.is_empty()
        || scopes
            .iter()
            .any(|scope| !matches!(scope.as_str(), "repo:read" | "repo:write"))
    {
        return Err(field_error(
            "scopes",
            "令牌权限只能是 repo:read 或 repo:write",
        ));
    }
    if let Some(expires_at) = input.expires_at
        && expires_at <= Utc::now()
    {
        return Err(field_error("expires_at", "到期时间必须晚于当前时间"));
    }
    if let Some(ids) = &input.repository_ids {
        if ids.is_empty() {
            return Err(field_error("repository_ids", "请至少选择一个适用仓库"));
        }
        for repo_id in ids {
            let access = load_repo(&mut a.tx, a.member, a.admin, *repo_id, false).await?;
            match access {
                Some(access) if access.can_read() => {}
                _ => {
                    return Err(field_error(
                        "repository_ids",
                        "令牌不能授权给无权访问的仓库",
                    ));
                }
            }
        }
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM repository_tokens
         WHERE tenant_id=current_tenant() AND membership_id=$1 AND revoked_at IS NULL
           AND kind='user'",
    )
    .bind(a.member)
    .fetch_one(&mut *a.tx)
    .await?;
    if count >= 100 {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "访问令牌数量已达上限",
        ));
    }
    let token = random_token()?;
    let hash = Sha256::digest(token.as_bytes());
    let prefix: String = token.chars().take(12).collect();
    let row: TokenView = sqlx::query_as(
        "INSERT INTO repository_tokens(tenant_id,membership_id,name,token_prefix,token_hash,
           scopes,repository_ids,expires_at)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6,$7)
         RETURNING id,name,token_prefix,scopes,repository_ids,expires_at,revoked_at,last_used_at,created_at",
    )
    .bind(a.member)
    .bind(name)
    .bind(&prefix)
    .bind(hash.as_slice())
    .bind(&scopes)
    .bind(&input.repository_ids)
    .bind(input.expires_at)
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("repository.token.create", row.id).await?;
    Ok(Json(TokenCreated {
        request_id,
        id: row.id,
        name: row.name,
        token,
        token_prefix: row.token_prefix,
        scopes: row.scopes,
        repository_ids: row.repository_ids,
        expires_at: row.expires_at,
        created_at: row.created_at,
    }))
}

#[derive(FromRow)]
struct TokenTimes {
    expires_at: Option<DateTime<Utc>>,
    revoked_at: Option<DateTime<Utc>>,
}

#[utoipa::path(post,path="/repository-tokens/{id}/rotate",responses((status=200,body=TokenCreated),(status=403),(status=404),(status=409)))]
async fn token_rotate(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<TokenCreated>> {
    let existing: Option<TokenTimes> = sqlx::query_as(
        "SELECT expires_at,revoked_at FROM repository_tokens
             WHERE id=$1 AND tenant_id=current_tenant() AND membership_id=$2 AND kind='user'",
    )
    .bind(id)
    .bind(a.member)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some(TokenTimes {
        expires_at,
        revoked_at,
    }) = existing
    else {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "访问令牌不存在",
        ));
    };
    if revoked_at.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "访问令牌已撤销",
        ));
    }
    if expires_at.is_some_and(|value| value <= Utc::now()) {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "访问令牌已过期，请新建令牌",
        ));
    }
    let token = random_token()?;
    let hash = Sha256::digest(token.as_bytes());
    let prefix: String = token.chars().take(12).collect();
    let row: TokenView = sqlx::query_as(
        "UPDATE repository_tokens SET token_prefix=$2,token_hash=$3
         WHERE id=$1
         RETURNING id,name,token_prefix,scopes,repository_ids,expires_at,revoked_at,last_used_at,created_at",
    )
    .bind(id)
    .bind(&prefix)
    .bind(hash.as_slice())
    .fetch_one(&mut *a.tx)
    .await?;
    let request_id = a.finish_id("repository.token.rotate", id).await?;
    Ok(Json(TokenCreated {
        request_id,
        id: row.id,
        name: row.name,
        token,
        token_prefix: row.token_prefix,
        scopes: row.scopes,
        repository_ids: row.repository_ids,
        expires_at: row.expires_at,
        created_at: row.created_at,
    }))
}

#[utoipa::path(delete,path="/repository-tokens/{id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn token_delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let updated = sqlx::query(
        "UPDATE repository_tokens SET revoked_at=COALESCE(revoked_at,now())
         WHERE id=$1 AND tenant_id=current_tenant() AND membership_id=$2 AND kind='user'",
    )
    .bind(id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "访问令牌不存在",
        ));
    }
    a.finish("repository.token.revoke", id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct SshKeyView {
    id: Uuid,
    name: String,
    public_key: String,
    fingerprint: String,
    revoked_at: Option<DateTime<Utc>>,
    last_used_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
}

#[utoipa::path(get,path="/ssh-keys",responses((status=200,body=[SshKeyView])))]
async fn repository_ssh_keys(mut a: Auth) -> Result<Json<Vec<SshKeyView>>> {
    let rows: Vec<SshKeyView> = sqlx::query_as(
        "SELECT id,name,public_key,fingerprint,revoked_at,last_used_at,created_at
         FROM repository_ssh_keys
         WHERE tenant_id=current_tenant() AND membership_id=$1
         ORDER BY created_at DESC",
    )
    .bind(a.member)
    .fetch_all(&mut *a.tx)
    .await?;
    Ok(Json(rows))
}

#[derive(Deserialize, ToSchema)]
struct SshKeyInput {
    name: String,
    public_key: String,
}

fn ssh_fingerprint(public_key: &str) -> Result<(String, String)> {
    let parts: Vec<&str> = public_key.split_whitespace().collect();
    if parts.len() < 2 {
        return Err(field_error("public_key", "SSH 公钥格式不正确"));
    }
    let key_type = parts[0];
    if !matches!(
        key_type,
        "ssh-ed25519"
            | "ssh-rsa"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
            | "sk-ssh-ed25519@openssh.com"
            | "sk-ecdsa-sha2-nistp256@openssh.com"
    ) {
        return Err(field_error("public_key", "不支持的 SSH 公钥类型"));
    }
    let blob = STANDARD
        .decode(parts[1])
        .map_err(|_| field_error("public_key", "SSH 公钥格式不正确"))?;
    if blob.is_empty() || blob.len() > 16 * 1024 {
        return Err(field_error("public_key", "SSH 公钥格式不正确"));
    }
    let digest = Sha256::digest(&blob);
    Ok((
        format!("SHA256:{}", STANDARD_NO_PAD.encode(digest)),
        key_type.to_owned(),
    ))
}

#[utoipa::path(post,path="/ssh-keys",request_body=SshKeyInput,responses((status=200,body=Change),(status=409),(status=422)))]
async fn ssh_key_create(mut a: Auth, Json(input): Json<SshKeyInput>) -> Result<Json<Change>> {
    let name = input.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Err(field_error("name", "密钥名称应为 1 到 80 个字符"));
    }
    let public_key = input.public_key.trim();
    if public_key.chars().count() > 4096 {
        return Err(field_error("public_key", "SSH 公钥过长"));
    }
    let (fingerprint, _) = ssh_fingerprint(public_key)?;
    let parts: Vec<&str> = public_key.split_whitespace().collect();
    let normalized = parts[..2].join(" ");
    let existing: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM repository_ssh_keys WHERE tenant_id=current_tenant() AND fingerprint=$1",
    )
    .bind(&fingerprint)
    .fetch_optional(&mut *a.tx)
    .await?;
    if existing.is_some() {
        return Err(Error::new(
            StatusCode::CONFLICT,
            "conflict",
            "该 SSH 公钥已被添加",
        ));
    }
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO repository_ssh_keys(tenant_id,membership_id,name,public_key,fingerprint)
         VALUES(current_tenant(),$1,$2,$3,$4) RETURNING id",
    )
    .bind(a.member)
    .bind(name)
    .bind(&normalized)
    .bind(&fingerprint)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("repository.ssh_key.create", id).await
}

#[utoipa::path(delete,path="/ssh-keys/{id}",responses((status=200,body=Change),(status=403),(status=404)))]
async fn ssh_key_delete(mut a: Auth, Path(id): Path<Uuid>) -> Result<Json<Change>> {
    let updated = sqlx::query(
        "UPDATE repository_ssh_keys SET revoked_at=COALESCE(revoked_at,now())
         WHERE id=$1 AND tenant_id=current_tenant() AND membership_id=$2",
    )
    .bind(id)
    .bind(a.member)
    .execute(&mut *a.tx)
    .await?
    .rows_affected();
    if updated == 0 {
        return Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "SSH 公钥不存在",
        ));
    }
    a.finish("repository.ssh_key.revoke", id).await
}
