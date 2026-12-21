//! Filesystem-backed Markdown knowledge documents. Database rows own metadata,
//! authorization and version pointers; immutable files own every document body.

use super::*;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, PgPool};
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
};
use tokio::io::AsyncWriteExt;

pub(crate) const MAX_DOCUMENT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug)]
pub(crate) struct StoredBytes {
    pub storage_key: String,
    pub sha256: String,
    pub size: i64,
    pub line_count: i32,
}

pub(crate) fn root_dir() -> PathBuf {
    std::env::var("NEXORA_KNOWLEDGE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("./data/knowledge"))
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn logical_path(value: &str) -> Result<String> {
    let path = value.trim();
    let relative = Path::new(path);
    if path.is_empty()
        || path.chars().count() > 240
        || path.starts_with('/')
        || path.contains('\\')
        || path.chars().any(char::is_control)
        || !path.to_ascii_lowercase().ends_with(".md")
        || relative.components().any(|part| {
            !matches!(part, Component::Normal(_))
                || matches!(part.as_os_str().to_string_lossy().as_ref(), "." | "..")
        })
        || path.split('/').any(|part| part.is_empty())
    {
        return Err(Error::invalid(
            "知识文件路径必须是以 .md 结尾的相对路径，且不能包含 ..",
        ));
    }
    Ok(path.to_owned())
}

fn checked_path(storage_key: &str) -> Result<PathBuf> {
    let relative = Path::new(storage_key);
    if storage_key.is_empty()
        || relative.is_absolute()
        || relative.components().any(|part| {
            !matches!(part, Component::Normal(_))
                || part.as_os_str().to_string_lossy().contains('\\')
        })
    {
        return Err(Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "knowledge_storage_invalid",
            "知识文件存储路径无效",
        ));
    }
    Ok(root_dir().join(relative))
}

async fn write_new(storage_key: &str, bytes: &[u8]) -> Result<StoredBytes> {
    let target = checked_path(storage_key)?;
    let parent = target.parent().ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "knowledge_storage_invalid",
            "知识文件存储路径无效",
        )
    })?;
    tokio::fs::create_dir_all(parent).await.map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "knowledge_storage_unavailable",
            "知识文件存储不可用",
        )
    })?;
    let digest = sha256(bytes);
    if target.exists() {
        let existing = tokio::fs::read(&target).await.map_err(|_| {
            Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "knowledge_storage_unavailable",
                "知识文件读取失败",
            )
        })?;
        if sha256(&existing) != digest {
            return Err(Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "knowledge_storage_conflict",
                "知识版本文件已存在且内容不同",
            ));
        }
    } else {
        let temporary = parent.join(format!(".{}.tmp", Uuid::new_v4()));
        let write = async {
            let mut file = tokio::fs::File::create_new(&temporary).await?;
            file.write_all(bytes).await?;
            file.sync_all().await?;
            // Version identifiers make targets immutable. Never overwrite one.
            tokio::fs::hard_link(&temporary, &target).await?;
            tokio::fs::remove_file(&temporary).await?;
            std::io::Result::Ok(())
        }
        .await;
        if let Err(error) = write {
            let _ = tokio::fs::remove_file(&temporary).await;
            tracing::error!("knowledge storage write failed: {error}");
            return Err(Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "knowledge_storage_unavailable",
                "知识文件保存失败",
            ));
        }
    }
    Ok(StoredBytes {
        storage_key: storage_key.to_owned(),
        sha256: digest,
        size: bytes.len() as i64,
        line_count: std::str::from_utf8(bytes)
            .map(|content| content.lines().count() as i32)
            .unwrap_or(0),
    })
}

pub(crate) async fn write_version(
    tenant: Uuid,
    base: Uuid,
    document: Uuid,
    version_id: Uuid,
    content: &str,
) -> Result<StoredBytes> {
    if content.trim().is_empty() || content.len() > MAX_DOCUMENT_BYTES {
        return Err(Error::invalid("文档内容不能为空且不能超过 2MB"));
    }
    if content.contains('\0') {
        return Err(Error::invalid("Markdown 文档不能包含 NUL 字符"));
    }
    let key = format!("{tenant}/{base}/{document}/{version_id}.md");
    write_new(&key, content.as_bytes()).await
}

pub(crate) async fn read_version(storage_key: &str) -> Result<String> {
    let path = checked_path(storage_key)?;
    let bytes = tokio::fs::read(path).await.map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "knowledge_content_missing",
            "知识版本文件缺失或不可读",
        )
    })?;
    String::from_utf8(bytes).map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "knowledge_content_invalid",
            "知识版本文件不是有效 UTF-8 Markdown",
        )
    })
}

#[derive(FromRow)]
struct LegacyDocument {
    id: Uuid,
    tenant_id: Uuid,
    knowledge_base_id: Uuid,
    name: String,
    content: String,
    version: i32,
    path: Option<String>,
}

#[derive(FromRow)]
struct LegacyVersion {
    id: Uuid,
    version: i32,
    content: String,
    storage_key: Option<String>,
}

fn legacy_path_base(name: &str, id: Uuid) -> String {
    let without_extension = name
        .trim()
        .strip_suffix(".md")
        .unwrap_or(name.trim())
        .to_owned();
    let mut base: String = without_extension
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\') {
                '-'
            } else {
                ch
            }
        })
        .take(80)
        .collect();
    base = base.trim().trim_matches('.').to_owned();
    if base.is_empty() {
        base = format!("document-{}", &id.simple().to_string()[..8]);
    }
    base
}

/// Backfill all live and historical bodies before removing inline storage.
/// Re-running after an interrupted migration is safe: existing immutable files
/// are accepted only when their hashes match the expected legacy content.
pub(crate) async fn migrate_legacy(
    pool: &PgPool,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let legacy: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM information_schema.columns
         WHERE table_name='documents' AND column_name='content')",
    )
    .fetch_one(pool)
    .await?;
    if !legacy {
        return Ok(());
    }
    let documents: Vec<LegacyDocument> = sqlx::query_as(
        "SELECT id,tenant_id,knowledge_base_id,name,content,version,path
         FROM documents ORDER BY tenant_id,knowledge_base_id,name,id",
    )
    .fetch_all(pool)
    .await?;
    let mut paths: HashMap<Uuid, HashSet<String>> = HashMap::new();
    for document in documents {
        let used = paths.entry(document.knowledge_base_id).or_default();
        let path = if let Some(path) = document.path {
            path
        } else {
            let base = legacy_path_base(&document.name, document.id);
            let mut candidate = format!("{base}.md");
            if used.contains(&candidate) {
                candidate = format!("{base}-{}.md", &document.id.simple().to_string()[..8]);
            }
            candidate
        };
        logical_path(&path)
            .map_err(|error| -> Box<dyn std::error::Error> { error.message().into() })?;
        used.insert(path.clone());

        let mut versions: Vec<LegacyVersion> = sqlx::query_as(
            "SELECT id,version,content,storage_key FROM document_versions
             WHERE document_id=$1 ORDER BY version",
        )
        .bind(document.id)
        .fetch_all(pool)
        .await?;
        if versions.is_empty() {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO document_versions(id,tenant_id,document_id,version,content)
                 VALUES($1,$2,$3,$4,$5)",
            )
            .bind(id)
            .bind(document.tenant_id)
            .bind(document.id)
            .bind(document.version)
            .bind(&document.content)
            .execute(pool)
            .await?;
            versions.push(LegacyVersion {
                id,
                version: document.version,
                content: document.content.clone(),
                storage_key: None,
            });
        }
        let mut current_version_id = None;
        let mut current = None;
        for version in versions {
            let stored = if let Some(key) = version.storage_key {
                let content = read_version(&key)
                    .await
                    .map_err(|error| -> Box<dyn std::error::Error> { error.message().into() })?;
                StoredBytes {
                    storage_key: key,
                    sha256: sha256(content.as_bytes()),
                    size: content.len() as i64,
                    line_count: content.lines().count() as i32,
                }
            } else {
                write_version(
                    document.tenant_id,
                    document.knowledge_base_id,
                    document.id,
                    version.id,
                    &version.content,
                )
                .await
                .map_err(|error| -> Box<dyn std::error::Error> { error.message().into() })?
            };
            // Verify the durable object before publishing or retaining its ref.
            let actual = read_version(&stored.storage_key)
                .await
                .map_err(|error| -> Box<dyn std::error::Error> { error.message().into() })?;
            if sha256(actual.as_bytes()) != stored.sha256 || actual != version.content {
                return Err(format!("knowledge migration mismatch: {}", version.id).into());
            }
            sqlx::query(
                "UPDATE document_versions SET storage_key=$2,sha256=$3,size=$4,line_count=$5
                 WHERE id=$1",
            )
            .bind(version.id)
            .bind(&stored.storage_key)
            .bind(&stored.sha256)
            .bind(stored.size)
            .bind(stored.line_count)
            .execute(pool)
            .await?;
            if version.version == document.version {
                current_version_id = Some(version.id);
                current = Some(stored);
            }
        }
        let current = current.ok_or("current knowledge version is missing")?;
        sqlx::query(
            "UPDATE documents SET path=$2,current_version_id=$3,content_type='text/markdown',
               sha256=$4,size=$5,line_count=$6,status='indexed' WHERE id=$1",
        )
        .bind(document.id)
        .bind(&path)
        .bind(current_version_id)
        .bind(&current.sha256)
        .bind(current.size)
        .bind(current.line_count)
        .execute(pool)
        .await?;
    }
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM documents WHERE path IS NULL OR current_version_id IS NULL)
           OR EXISTS(SELECT FROM document_versions WHERE storage_key IS NULL)",
    )
    .fetch_one(pool)
    .await?;
    if missing {
        return Err("knowledge migration left unresolved body references".into());
    }
    let mut tx = pool.begin().await?;
    sqlx::query("DROP TABLE IF EXISTS chunks")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "ALTER TABLE documents DROP COLUMN content,
           ALTER COLUMN path SET NOT NULL,
           ALTER COLUMN current_version_id SET NOT NULL,
           ALTER COLUMN sha256 SET NOT NULL,
           ALTER COLUMN size SET NOT NULL,
           ALTER COLUMN line_count SET NOT NULL",
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "ALTER TABLE document_versions DROP COLUMN content,
           ALTER COLUMN storage_key SET NOT NULL,
           ALTER COLUMN sha256 SET NOT NULL,
           ALTER COLUMN size SET NOT NULL,
           ALTER COLUMN line_count SET NOT NULL",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::logical_path;

    #[test]
    fn knowledge_paths_are_relative_markdown_only() {
        assert_eq!(
            logical_path(" guides/deploy.md ").ok().as_deref(),
            Some("guides/deploy.md")
        );
        for invalid in [
            "",
            "/tmp/a.md",
            "../a.md",
            "a/../b.md",
            "a\\b.md",
            "a.txt",
            "a//b.md",
        ] {
            assert!(logical_path(invalid).is_err(), "accepted {invalid}");
        }
    }
}
