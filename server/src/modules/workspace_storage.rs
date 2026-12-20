//! Durable filesystem locations for every agent workspace.
//!
//! Paths are derived only from server-side UUIDs. The database stores portable
//! relative paths; absolute host paths are never accepted as root identities.

use super::*;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

pub(crate) fn root_dir() -> PathBuf {
    std::env::var("NEXORA_WORKSPACE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./data/workspaces"))
}

pub(crate) fn user_default_relative(tenant: Uuid, member: Uuid) -> String {
    format!("{tenant}/users/{member}/default")
}

pub(crate) fn user_project_relative(tenant: Uuid, member: Uuid, project: Uuid) -> String {
    format!("{tenant}/users/{member}/projects/{project}")
}

pub(crate) fn user_managed_relative(tenant: Uuid, member: Uuid, workspace: Uuid) -> String {
    format!("{tenant}/users/{member}/workspaces/{workspace}")
}

pub(crate) fn agent_default_relative(tenant: Uuid, agent: Uuid) -> String {
    format!("{tenant}/agents/{agent}/default")
}

pub(crate) fn agent_project_relative(tenant: Uuid, agent: Uuid, project: Uuid) -> String {
    format!("{tenant}/agents/{agent}/projects/{project}")
}

fn absolute(base: &Path, relative: &str) -> std::result::Result<PathBuf, String> {
    let path = Path::new(relative);
    if relative.is_empty()
        || path.is_absolute()
        || path.components().any(|part| {
            !matches!(part, Component::Normal(_))
                || part.as_os_str().to_string_lossy().contains('\\')
        })
    {
        return Err("工作空间存储路径无效".into());
    }
    Ok(base.join(path))
}

pub(crate) fn ensure_relative(base: &Path, relative: &str) -> std::result::Result<PathBuf, String> {
    fs::create_dir_all(base).map_err(|error| format!("无法创建工作空间根目录：{error}"))?;
    let canonical_base =
        fs::canonicalize(base).map_err(|error| format!("无法解析工作空间根目录：{error}"))?;
    let target = absolute(&canonical_base, relative)?;
    fs::create_dir_all(&target).map_err(|error| format!("无法创建工作空间目录：{error}"))?;
    let target =
        fs::canonicalize(&target).map_err(|error| format!("无法解析工作空间目录：{error}"))?;
    if !target.starts_with(&canonical_base) || !target.is_dir() {
        return Err("工作空间目录越过了统一存储根".into());
    }
    Ok(target)
}

#[derive(Debug, Eq, PartialEq)]
struct Fingerprint {
    size: u64,
    sha256: String,
}

fn fingerprint(path: &Path) -> std::result::Result<Fingerprint, String> {
    let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    let mut size = 0_u64;
    loop {
        let read = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if read == 0 {
            break;
        }
        size = size.saturating_add(read as u64);
        hasher.update(&buffer[..read]);
    }
    Ok(Fingerprint {
        size,
        sha256: format!("{:x}", hasher.finalize()),
    })
}

fn manifest(root: &Path) -> std::result::Result<BTreeMap<PathBuf, Fingerprint>, String> {
    fn walk(
        original: &Path,
        current: &Path,
        files: &mut BTreeMap<PathBuf, Fingerprint>,
    ) -> std::result::Result<(), String> {
        for entry in fs::read_dir(current).map_err(|error| error.to_string())? {
            let entry = entry.map_err(|error| error.to_string())?;
            let file_type = entry.file_type().map_err(|error| error.to_string())?;
            let path = entry.path();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                walk(original, &path, files)?;
            } else if file_type.is_file() {
                let relative = path
                    .strip_prefix(original)
                    .map_err(|error| error.to_string())?
                    .to_path_buf();
                files.insert(relative, fingerprint(&path)?);
            }
        }
        Ok(())
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files)?;
    Ok(files)
}

fn copy_tree(source: &Path, target: &Path) -> std::result::Result<(), String> {
    for entry in fs::read_dir(source).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            fs::create_dir_all(&to).map_err(|error| error.to_string())?;
            copy_tree(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to).map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

/// Copy to a sibling staging directory and compare every regular file before
/// exposing the target. An existing different target is never overwritten.
pub(crate) fn copy_verified(
    source: &Path,
    base: &Path,
    relative: &str,
) -> std::result::Result<PathBuf, String> {
    let source =
        fs::canonicalize(source).map_err(|error| format!("无法读取原工作空间目录：{error}"))?;
    if !source.is_dir() {
        return Err("原工作空间路径不是目录".into());
    }
    let target = absolute(base, relative)?;
    let parent = target
        .parent()
        .ok_or_else(|| "工作空间路径无效".to_owned())?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let staging = parent.join(format!(".migration-{}", Uuid::new_v4().simple()));
    fs::create_dir(&staging).map_err(|error| error.to_string())?;
    let result = (|| {
        copy_tree(&source, &staging)?;
        if manifest(&source)? != manifest(&staging)? {
            return Err("工作空间复制校验失败".into());
        }
        if target.exists() {
            if manifest(&target)? != manifest(&staging)? {
                return Err("统一工作空间目录已有不同内容，未覆盖".into());
            }
            fs::remove_dir_all(&staging).map_err(|error| error.to_string())?;
        } else {
            fs::rename(&staging, &target).map_err(|error| error.to_string())?;
        }
        ensure_relative(base, relative)
    })();
    if result.is_err() && staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    result
}

fn replace_mirror(staging: &Path, target: &Path) -> std::result::Result<(), String> {
    let parent = target
        .parent()
        .ok_or_else(|| "工作空间路径无效".to_owned())?;
    let backup = parent.join(format!(".previous-{}", Uuid::new_v4().simple()));
    let had_target = target.exists();
    if had_target {
        fs::rename(target, &backup).map_err(|error| error.to_string())?;
    }
    if let Err(error) = fs::rename(staging, target) {
        if had_target {
            let _ = fs::rename(&backup, target);
        }
        return Err(error.to_string());
    }
    if had_target {
        fs::remove_dir_all(&backup).map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Materialise the current database version into the durable project mirror.
/// The mirror is staged and swapped as a whole; `.agent/record-html` remains in
/// the HTML object store and is never required for an unrelated session run.
pub(crate) async fn sync_project_current(
    pool: &PgPool,
    tenant: Uuid,
    root_id: Uuid,
    base: &Path,
) -> std::result::Result<PathBuf, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    scope(&mut tx, tenant)
        .await
        .map_err(|error| error.message().to_owned())?;
    let relative: Option<String> = sqlx::query_scalar(
        "SELECT relative_path FROM workspace_roots
         WHERE id=$1 AND tenant_id=$2 AND kind IN ('user_project','agent_project')
         FOR UPDATE",
    )
    .bind(root_id)
    .bind(tenant)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let Some(relative) = relative else {
        return Err(format!("workspace snapshot {root_id} 不存在"));
    };
    let rows: Vec<(String, String, Option<Uuid>)> = sqlx::query_as(
        "SELECT e.path,e.kind,v.id
         FROM workspace_entries e
         LEFT JOIN workspace_versions v ON v.id=e.current_version_id
         WHERE e.root_id=$1 AND e.trashed_at IS NULL
         ORDER BY e.path",
    )
    .bind(root_id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let mut files = Vec::new();
    let mut folders = Vec::new();
    for (path, kind, version_id) in rows {
        if path.starts_with(super::html_store::AGENT_HTML_PREFIX) || path.is_empty() {
            continue;
        }
        if kind == "folder" {
            folders.push(path);
            continue;
        }
        let version_id = version_id.ok_or_else(|| format!("{path}：文件当前版本不存在"))?;
        let content = super::html_store::workspace_version_bytes(&mut tx, version_id)
            .await
            .map_err(|error| format!("{path}（版本 {version_id}）：{}", error.message()))?;
        files.push((path, content));
    }
    let target = absolute(base, &relative)?;
    let parent = target
        .parent()
        .ok_or_else(|| "工作空间路径无效".to_owned())?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let staging = parent.join(format!(".sync-{}", Uuid::new_v4().simple()));
    fs::create_dir(&staging).map_err(|error| error.to_string())?;
    let result = (|| {
        for path in folders {
            let clean = super::agent_workspace::normalize_rel(&path).map_err(str::to_owned)?;
            if !clean.is_empty() {
                fs::create_dir_all(staging.join(clean)).map_err(|error| error.to_string())?;
            }
        }
        for (path, content) in files {
            let clean = super::agent_workspace::normalize_rel(&path).map_err(str::to_owned)?;
            if clean.is_empty() {
                return Err("文件路径不能为空".into());
            }
            let file = staging.join(clean);
            if let Some(parent) = file.parent() {
                fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            fs::write(file, content).map_err(|error| error.to_string())?;
        }
        replace_mirror(&staging, &target)?;
        ensure_relative(base, &relative)
    })();
    if result.is_err() && staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    let target = result?;
    // Keep the root row lock until the mirror swap completes. Concurrent runs
    // therefore read and replace this root one at a time.
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(target)
}

#[derive(FromRow)]
struct MigrationRoot {
    id: Uuid,
    tenant_id: Uuid,
    kind: String,
    relative_path: String,
    workspace_id: Option<Uuid>,
    legacy_path: Option<String>,
    source_kind: Option<String>,
}

/// Copy legacy standalone directories, switch their compatibility path only
/// after verification, and build project mirrors from authoritative versions.
/// Existing source directories are deliberately retained.
pub(crate) async fn migrate_legacy(
    pool: &PgPool,
    base: &Path,
    legacy_git_root: &Path,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = MIGRATION_LOCK.lock().await;
    let roots: Vec<MigrationRoot> = sqlx::query_as(
        "SELECT r.id,r.tenant_id,r.kind,r.relative_path,w.id workspace_id,
                NULLIF(w.root_path,'') legacy_path,w.source_kind
         FROM workspace_roots r
         LEFT JOIN agent_workspaces w ON w.workspace_root_id=r.id
         ORDER BY r.tenant_id,r.id",
    )
    .fetch_all(pool)
    .await?;
    fs::create_dir_all(base)?;
    let canonical_base = fs::canonicalize(base)?;
    for root in roots {
        let target = absolute(&canonical_base, &root.relative_path)?;
        let mirror_missing = !target.is_dir();
        let already_switched = root.legacy_path.as_deref().is_some_and(|legacy| {
            fs::canonicalize(legacy)
                .ok()
                .is_some_and(|old| fs::canonicalize(&target).ok().is_some_and(|new| old == new))
        });
        if let (Some(workspace), Some(legacy)) = (root.workspace_id, root.legacy_path.as_deref()) {
            let mut legacy = PathBuf::from(legacy);
            if !already_switched
                && !legacy.is_dir()
                && root.source_kind.as_deref() == Some("managed")
            {
                // Older development deployments moved the whole Git data tree
                // without rewriting absolute workspace paths. Recover only the
                // known managed layout; a missing external directory stays an
                // explicit error instead of becoming an empty workspace.
                let relocated = legacy_git_root
                    .join("agent-workspaces")
                    .join(root.tenant_id.to_string())
                    .join(workspace.to_string());
                if relocated.is_dir() {
                    legacy = relocated;
                }
            }
            if !already_switched {
                match fs::canonicalize(&legacy) {
                    Ok(source) if source.is_dir() => {
                        copy_verified(&source, &canonical_base, &root.relative_path)
                            .map_err(|error| format!("迁移工作空间 {workspace} 失败：{error}"))?;
                    }
                    Ok(_) => {
                        return Err(format!(
                            "迁移工作空间 {workspace} 失败：原路径不是目录：{}",
                            legacy.display()
                        )
                        .into());
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        // A stale workspace record must not prevent every other
                        // workspace and the whole service from starting. Never
                        // manufacture an empty replacement: retain the original
                        // metadata so an operator can restore the missing data.
                        tracing::warn!(
                            workspace_id = %workspace,
                            source = %legacy.display(),
                            "旧工作空间目录缺失，保留原记录且未创建空目录"
                        );
                        continue;
                    }
                    Err(error) => {
                        return Err(format!(
                            "迁移工作空间 {workspace} 失败，无法读取 {}：{error}",
                            legacy.display()
                        )
                        .into());
                    }
                }
            }
            sqlx::query("UPDATE agent_workspaces SET root_path=$1 WHERE id=$2")
                .bind(target.to_string_lossy().to_string())
                .bind(workspace)
                .execute(pool)
                .await?;
        } else {
            ensure_relative(&canonical_base, &root.relative_path)?;
        }
        if matches!(root.kind.as_str(), "user_project" | "agent_project")
            && (mirror_missing || (root.workspace_id.is_some() && !already_switched))
        {
            let target = sync_project_current(pool, root.tenant_id, root.id, &canonical_base)
                .await
                .map_err(std::io::Error::other)?;
            if let Some(workspace) = root.workspace_id {
                sqlx::query("UPDATE agent_workspaces SET root_path=$1 WHERE id=$2")
                    .bind(target.to_string_lossy().to_string())
                    .bind(workspace)
                    .execute(pool)
                    .await?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_layout_uses_only_stable_ids() {
        let tenant = Uuid::new_v4();
        let member = Uuid::new_v4();
        let agent = Uuid::new_v4();
        let project = Uuid::new_v4();
        let workspace = Uuid::new_v4();
        assert_eq!(
            user_default_relative(tenant, member),
            format!("{tenant}/users/{member}/default")
        );
        assert_eq!(
            user_project_relative(tenant, member, project),
            format!("{tenant}/users/{member}/projects/{project}")
        );
        assert_eq!(
            agent_project_relative(tenant, agent, project),
            format!("{tenant}/agents/{agent}/projects/{project}")
        );
        assert!(
            user_managed_relative(tenant, member, workspace)
                .ends_with(&format!("/workspaces/{workspace}"))
        );
        assert!(agent_default_relative(tenant, agent).ends_with("/default"));
    }

    #[test]
    fn verified_copy_retains_source_and_checks_content() {
        let base = std::env::temp_dir().join(format!("nexora-storage-{}", Uuid::new_v4()));
        let source = base.join("source");
        let destination = base.join("store");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("nested/file.txt"), "content").unwrap();
        let relative = format!("{}/users/{}/default", Uuid::new_v4(), Uuid::new_v4());
        let target = copy_verified(&source, &destination, &relative).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("nested/file.txt")).unwrap(),
            "content"
        );
        assert_eq!(
            fs::read_to_string(source.join("nested/file.txt")).unwrap(),
            "content"
        );
        copy_verified(&source, &destination, &relative).unwrap();
        fs::remove_dir_all(base).unwrap();
    }
}
