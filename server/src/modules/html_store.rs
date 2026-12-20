//! Filesystem-backed HTML bodies. Database rows contain metadata and immutable
//! version identifiers only; both record HTML and Agent HTML working copies
//! use this module so a later workspace commit cannot move bodies back into
//! `workspace_versions.content`.

use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Component, Path, PathBuf};
use tokio::io::AsyncWriteExt;

pub(crate) const AGENT_HTML_PREFIX: &str = ".agent/record-html/";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct HtmlRef {
    pub kind: String,
    pub document_id: Uuid,
    pub version_id: Uuid,
    pub path: String,
}

impl HtmlRef {
    pub fn from_value(value: &Value) -> Option<Self> {
        let reference: Self = serde_json::from_value(value.clone()).ok()?;
        (reference.kind == "html_file").then_some(reference)
    }

    pub fn into_value(self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[derive(Debug)]
pub(crate) struct StoredBytes {
    pub sha256: String,
    pub size: i64,
}

pub(crate) fn root_dir() -> PathBuf {
    std::env::var("NEXORA_HTML_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| crate::git_root_dir().join("html"))
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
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
            "html_storage_invalid",
            "HTML 文件存储路径无效",
        ));
    }
    Ok(root_dir().join(relative))
}

async fn write_new(storage_key: &str, bytes: &[u8]) -> Result<StoredBytes> {
    let target = checked_path(storage_key)?;
    let parent = target.parent().ok_or_else(|| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "html_storage_invalid",
            "HTML 文件存储路径无效",
        )
    })?;
    tokio::fs::create_dir_all(parent).await.map_err(|_| {
        Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "html_storage_unavailable",
            "HTML 文件存储不可用",
        )
    })?;
    let temporary = parent.join(format!(".{}.tmp", Uuid::new_v4()));
    let write = async {
        let mut file = tokio::fs::File::create_new(&temporary).await?;
        file.write_all(bytes).await?;
        file.sync_all().await?;
        // Version identifiers make every target immutable. Never overwrite an
        // existing object, even if a caller accidentally repeats a version id.
        tokio::fs::hard_link(&temporary, &target).await?;
        tokio::fs::remove_file(&temporary).await?;
        std::io::Result::Ok(())
    }
    .await;
    if let Err(error) = write {
        let _ = tokio::fs::remove_file(&temporary).await;
        tracing::error!("HTML storage write failed: {error}");
        return Err(Error::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "html_storage_unavailable",
            "HTML 文件保存失败",
        ));
    }
    Ok(StoredBytes {
        sha256: sha256(bytes),
        size: bytes.len() as i64,
    })
}

pub(crate) async fn read(storage_key: &str) -> Result<Vec<u8>> {
    let path = checked_path(storage_key)?;
    tokio::fs::read(path).await.map_err(|_| {
        Error::new(
            StatusCode::NOT_FOUND,
            "html_content_missing",
            "HTML 文件内容不存在",
        )
    })
}

pub(crate) async fn save_record_version(
    tx: &mut Tx,
    tenant: Uuid,
    project_id: Uuid,
    record_id: Uuid,
    field_key: &str,
    bytes: &[u8],
    actor: Option<Uuid>,
    run_id: Option<Uuid>,
) -> Result<HtmlRef> {
    let path = format!("record-html/{record_id}/{field_key}.html");
    let document_id: Uuid = sqlx::query_scalar(
        "INSERT INTO record_html_documents(tenant_id,project_id,record_id,field_key,path)
         VALUES($1,$2,$3,$4,$5)
         ON CONFLICT(tenant_id,project_id,record_id,field_key)
         DO UPDATE SET field_key=EXCLUDED.field_key RETURNING id",
    )
    .bind(tenant)
    .bind(project_id)
    .bind(record_id)
    .bind(field_key)
    .bind(&path)
    .fetch_one(&mut **tx)
    .await?;
    let version_id = Uuid::new_v4();
    let storage_key = format!("records/{tenant}/{document_id}/{version_id}.html");
    // The file is durable before its metadata becomes visible. A later rollback
    // can leave only an unreferenced object, never a database ref without a file.
    let stored = write_new(&storage_key, bytes).await?;
    sqlx::query(
        "INSERT INTO record_html_document_versions(id,tenant_id,document_id,storage_key,sha256,size,source_run_id,created_by)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
    )
    .bind(version_id)
    .bind(tenant)
    .bind(document_id)
    .bind(storage_key)
    .bind(&stored.sha256)
    .bind(stored.size)
    .bind(run_id)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(HtmlRef {
        kind: "html_file".into(),
        document_id,
        version_id,
        path,
    })
}

pub(crate) async fn workspace_storage_for_write(
    tx: &mut Tx,
    version_id: Uuid,
    path: &str,
    bytes: &[u8],
) -> Result<Option<String>> {
    if !path.starts_with(AGENT_HTML_PREFIX) {
        return Ok(None);
    }
    let tenant: Uuid = sqlx::query_scalar("SELECT current_tenant()")
        .fetch_one(&mut **tx)
        .await?;
    let key = format!("workspace/{tenant}/{version_id}.html");
    write_new(&key, bytes).await?;
    Ok(Some(key))
}

pub(crate) async fn workspace_version_bytes(tx: &mut Tx, version_id: Uuid) -> Result<Vec<u8>> {
    let row: Option<(Option<Vec<u8>>, Option<String>)> =
        sqlx::query_as("SELECT content,storage_key FROM workspace_versions WHERE id=$1")
            .bind(version_id)
            .fetch_optional(&mut **tx)
            .await?;
    match row {
        Some((Some(bytes), None)) => Ok(bytes),
        Some((None, Some(key))) => read(&key).await,
        _ => Err(Error::new(
            StatusCode::NOT_FOUND,
            "not_found",
            "文件版本内容不存在",
        )),
    }
}

/// Move legacy inline strings after SQL migrations, while still connected as
/// the migration owner. Both live rows and every historical revision are
/// rewritten without changing the record's business revision.
pub(crate) async fn migrate_legacy_records(
    pool: &sqlx::PgPool,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let projects: Vec<(Uuid, Uuid, Value)> =
        sqlx::query_as("SELECT tenant_id,id,snapshot FROM projects ORDER BY tenant_id,id")
            .fetch_all(pool)
            .await?;
    for (tenant, project_id, snapshot) in projects {
        let def: super::template::TemplateDef = match serde_json::from_value(snapshot) {
            Ok(def) => def,
            Err(_) => continue,
        };
        let mut tx = pool.begin().await?;
        let records: Vec<(Uuid, String, Value)> = sqlx::query_as(
            "SELECT id,view_key,data FROM records WHERE tenant_id=$1 AND project_id=$2 FOR UPDATE",
        )
        .bind(tenant)
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
        for (record_id, view_key, data) in records {
            let Some(view) = def.views.iter().find(|view| view.key == view_key) else {
                continue;
            };
            let mut map = data.as_object().cloned().unwrap_or_default();
            let mut changed = false;
            for field in view.fields.iter().filter(|field| field.kind == "html") {
                let Some(text) = map
                    .get(&field.key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    continue;
                };
                if text.trim().is_empty() {
                    map.remove(&field.key);
                } else {
                    let reference = save_record_version(
                        &mut tx,
                        tenant,
                        project_id,
                        record_id,
                        &field.key,
                        text.as_bytes(),
                        None,
                        None,
                    )
                    .await
                    .map_err(|error| {
                        std::io::Error::other(format!("{}: {}", error.code(), error.message()))
                    })?;
                    map.insert(field.key.clone(), reference.into_value());
                }
                changed = true;
            }
            if changed {
                sqlx::query("UPDATE records SET data=$3 WHERE tenant_id=$1 AND id=$2")
                    .bind(tenant)
                    .bind(record_id)
                    .bind(Value::Object(map))
                    .execute(&mut *tx)
                    .await?;
            }
        }
        let revisions: Vec<(Uuid, i32, String, Value)> = sqlx::query_as(
            "SELECT record_id,revision,view_key,data FROM record_revisions
             WHERE tenant_id=$1 AND project_id=$2 ORDER BY record_id,revision FOR UPDATE",
        )
        .bind(tenant)
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
        for (record_id, revision, view_key, data) in revisions {
            let Some(view) = def.views.iter().find(|view| view.key == view_key) else {
                continue;
            };
            let mut map = data.as_object().cloned().unwrap_or_default();
            let mut changed = false;
            for field in view.fields.iter().filter(|field| field.kind == "html") {
                let Some(text) = map
                    .get(&field.key)
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                else {
                    continue;
                };
                if text.trim().is_empty() {
                    map.remove(&field.key);
                } else {
                    let reference = save_record_version(
                        &mut tx,
                        tenant,
                        project_id,
                        record_id,
                        &field.key,
                        text.as_bytes(),
                        None,
                        None,
                    )
                    .await
                    .map_err(|error| {
                        std::io::Error::other(format!("{}: {}", error.code(), error.message()))
                    })?;
                    map.insert(field.key.clone(), reference.into_value());
                }
                changed = true;
            }
            if changed {
                sqlx::query(
                    "UPDATE record_revisions SET data=$4
                     WHERE tenant_id=$1 AND record_id=$2 AND revision=$3",
                )
                .bind(tenant)
                .bind(record_id)
                .bind(revision)
                .bind(Value::Object(map))
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_ref_requires_the_expected_discriminator() {
        let reference = HtmlRef {
            kind: "html_file".into(),
            document_id: Uuid::new_v4(),
            version_id: Uuid::new_v4(),
            path: "record-html/r/field.html".into(),
        };
        assert_eq!(
            HtmlRef::from_value(&reference.clone().into_value()),
            Some(reference)
        );
        assert!(HtmlRef::from_value(&Value::String("<p>x</p>".into())).is_none());
    }
}
