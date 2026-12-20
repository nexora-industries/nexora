//! Durable intents and reconciliation for business Git reference writes.
//!
//! The intent is committed before Git is allowed to move a ref. A successful
//! operation is finalized only after its repository event and push downstreams
//! complete. Recovery never rewinds an unexpected ref value.

use crate::git;
use serde_json::{Value, json};
use sqlx::{FromRow, PgPool};
use std::path::Path;
use uuid::Uuid;

#[derive(Clone, Debug)]
pub(crate) struct RefIntent {
    pub(crate) repository_id: Uuid,
    pub(crate) request_id: Uuid,
    pub(crate) actor_membership_id: Uuid,
    pub(crate) credential_kind: String,
    pub(crate) credential_id: Option<Uuid>,
    pub(crate) operation: String,
    pub(crate) ref_name: String,
    pub(crate) old_oid: String,
    pub(crate) new_oid: String,
    pub(crate) detail: Value,
}

impl RefIntent {
    pub(crate) fn session(
        repository_id: Uuid,
        request_id: Uuid,
        actor_membership_id: Uuid,
        operation: impl Into<String>,
        ref_name: impl Into<String>,
        old_oid: impl Into<String>,
        new_oid: impl Into<String>,
    ) -> Self {
        Self {
            repository_id,
            request_id,
            actor_membership_id,
            credential_kind: "session".to_owned(),
            credential_id: None,
            operation: operation.into(),
            ref_name: ref_name.into(),
            old_oid: old_oid.into(),
            new_oid: new_oid.into(),
            detail: json!({}),
        }
    }

    pub(crate) fn with_detail(mut self, detail: Value) -> Self {
        self.detail = detail;
        self
    }
}

/// Persist intents in a caller-owned transaction. Repository creation uses this
/// so its row, grants and initial ref intent become visible atomically.
pub(crate) async fn persist_intents_tx(
    tx: &mut super::Tx,
    intents: &[RefIntent],
) -> Result<Vec<Uuid>, String> {
    let mut ids = Vec::with_capacity(intents.len());
    for intent in intents {
        if !git::valid_ref_name(&intent.ref_name)
            || !git::valid_oid(&intent.old_oid)
            || !git::valid_oid(&intent.new_oid)
        {
            return Err("Git 引用操作意图不完整".to_owned());
        }
        let blocked: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM ref_operations
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND ref_name=$2
               AND status IN ('pending','uncertain'))",
        )
        .bind(intent.repository_id)
        .bind(&intent.ref_name)
        .fetch_one(&mut **tx)
        .await
        .map_err(|error| error.to_string())?;
        if blocked {
            return Err(format!(
                "引用 {} 存在待核对操作，请先完成恢复",
                intent.ref_name
            ));
        }
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO ref_operations(id,tenant_id,repository_id,request_id,
               actor_membership_id,credential_kind,credential_id,operation,status,
               ref_name,old_oid,new_oid,detail)
             VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,'pending',$8,$9,$10,$11)",
        )
        .bind(id)
        .bind(intent.repository_id)
        .bind(intent.request_id)
        .bind(intent.actor_membership_id)
        .bind(&intent.credential_kind)
        .bind(intent.credential_id)
        .bind(&intent.operation)
        .bind(&intent.ref_name)
        .bind(&intent.old_oid)
        .bind(&intent.new_oid)
        .bind(&intent.detail)
        .execute(&mut **tx)
        .await
        .map_err(|error| error.to_string())?;
        ids.push(id);
    }
    Ok(ids)
}

/// Persist all intents in one short transaction. An unresolved operation on the
/// same ref blocks another writer instead of making the actual state ambiguous.
pub(crate) async fn persist_intents(
    pool: &PgPool,
    tenant: Uuid,
    intents: &[RefIntent],
) -> Result<Vec<Uuid>, String> {
    if intents.is_empty() {
        return Ok(Vec::new());
    }
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    super::scope(&mut tx, tenant)
        .await
        .map_err(|error| error.message().to_owned())?;
    let ids = persist_intents_tx(&mut tx, intents).await?;
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(ids)
}

pub(crate) async fn persist_intent(
    pool: &PgPool,
    tenant: Uuid,
    intent: RefIntent,
) -> Result<Uuid, String> {
    let ids = persist_intents(pool, tenant, std::slice::from_ref(&intent)).await?;
    ids.into_iter()
        .next()
        .ok_or_else(|| "无法保存 Git 引用操作意图".to_owned())
}

/// Move a ref only after its intent has been committed. The caller must invoke
/// recovery after both successful and failed Git commands.
pub(crate) async fn update_ref(
    dir: &Path,
    reference: &str,
    old_oid: &str,
    new_oid: &str,
) -> Result<(), String> {
    if new_oid == git::ZERO_OID {
        git::git_ok(dir, &["update-ref", "-d", reference, old_oid]).await?;
    } else {
        git::git_ok(dir, &["update-ref", reference, new_oid, old_oid]).await?;
    }
    Ok(())
}

#[derive(FromRow)]
struct RecoveryRow {
    id: Uuid,
    repository_id: Uuid,
    request_id: Uuid,
    actor_membership_id: Uuid,
    operation: String,
    ref_name: Option<String>,
    old_oid: Option<String>,
    new_oid: Option<String>,
    detail: Value,
}

async fn finish_downstreams(
    pool: &PgPool,
    git_root: &Path,
    tenant: Uuid,
    operation: &RecoveryRow,
    reference: &str,
    old_oid: &str,
    new_oid: &str,
) -> Result<(), String> {
    if reference.starts_with("refs/heads/") {
        super::pull::refresh_after_push(
            pool,
            git_root,
            tenant,
            operation.repository_id,
            reference,
            new_oid,
            operation.actor_membership_id,
        )
        .await?;
    }
    super::pipeline::on_push(
        pool,
        git_root,
        tenant,
        operation.repository_id,
        reference,
        old_oid,
        new_oid,
        operation.actor_membership_id,
    )
    .await
}

async fn recover_one(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &Path,
    operation_id: Uuid,
) -> Result<bool, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    super::scope(&mut tx, tenant)
        .await
        .map_err(|error| error.message().to_owned())?;
    // Do not take the tenant advisory lock here: push downstreams acquire it in
    // their own transactions. The row lock serializes finalization of this op.
    let operation: Option<RecoveryRow> = sqlx::query_as(
        "SELECT id,repository_id,request_id,actor_membership_id,operation,
           ref_name,old_oid,new_oid,detail
         FROM ref_operations
         WHERE tenant_id=current_tenant() AND id=$1 AND operation<>'merge'
           AND status='pending'
         FOR UPDATE SKIP LOCKED",
    )
    .bind(operation_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    let Some(operation) = operation else {
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(false);
    };
    let (Some(reference), Some(old_oid), Some(new_oid)) = (
        operation.ref_name.as_deref(),
        operation.old_oid.as_deref(),
        operation.new_oid.as_deref(),
    ) else {
        sqlx::query(
            "UPDATE ref_operations SET status='uncertain',updated_at=now(),
               detail=detail||'{\"recovery_error\":\"引用操作缺少引用或提交信息\"}'::jsonb
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(operation.id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(true);
    };
    let dir = git::repo_git_dir(git_root, tenant, operation.repository_id);
    let refs = git::all_refs(&dir)
        .await
        .map_err(|error| error.to_string())?;
    let actual = refs
        .get(reference)
        .map(String::as_str)
        .unwrap_or(git::ZERO_OID);
    if actual == old_oid {
        sqlx::query(
            "UPDATE ref_operations SET status='failed',updated_at=now(),
               detail=detail||'{\"recovery_error\":\"实际 Git 引用未改变，操作未生效\"}'::jsonb
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(operation.id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(true);
    }
    if actual != new_oid {
        sqlx::query(
            "UPDATE ref_operations SET status='uncertain',updated_at=now(),
               detail=detail||jsonb_build_object('recovery_error',
                 '实际 Git 引用与操作意图不一致','actual_oid',$2)
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(operation.id)
        .bind(actual)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        return Ok(true);
    }

    let mut payload = json!({
        "operation_id":operation.id,
        "request_id":operation.request_id,
        "ref":reference,
        "old_oid":old_oid,
        "new_oid":new_oid,
    });
    if let (Some(target), Some(detail)) = (payload.as_object_mut(), operation.detail.as_object()) {
        for (key, value) in detail {
            target.insert(key.clone(), value.clone());
        }
    }
    sqlx::query(
        "INSERT INTO repository_events(tenant_id,repository_id,event_key,kind,
           actor_membership_id,payload)
         VALUES(current_tenant(),$1,$2,$3,$4,$5)
         ON CONFLICT(tenant_id,repository_id,event_key) DO NOTHING",
    )
    .bind(operation.repository_id)
    .bind(format!("{}:{}", operation.operation, operation.id))
    .bind(&operation.operation)
    .bind(operation.actor_membership_id)
    .bind(payload)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    // Any error rolls back the event and leaves the intent pending. Pipeline
    // creation and PR refreshes are idempotent, so the next recovery can retry.
    finish_downstreams(
        pool, git_root, tenant, &operation, reference, old_oid, new_oid,
    )
    .await?;
    if operation
        .detail
        .get("activate_repository")
        .and_then(Value::as_bool)
        == Some(true)
    {
        sqlx::query(
            "UPDATE repositories SET archived=false,updated_at=now()
             WHERE tenant_id=current_tenant() AND id=$1",
        )
        .bind(operation.repository_id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    }
    sqlx::query(
        "UPDATE ref_operations SET status='succeeded',updated_at=now()
         WHERE tenant_id=current_tenant() AND id=$1 AND status='pending'",
    )
    .bind(operation.id)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(true)
}

pub(crate) async fn recover_operation(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &Path,
    operation_id: Uuid,
) -> Result<bool, String> {
    recover_one(pool, tenant, git_root, operation_id).await
}

async fn operation_succeeded(
    pool: &PgPool,
    tenant: Uuid,
    operation_id: Uuid,
) -> Result<bool, String> {
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    super::scope(&mut tx, tenant)
        .await
        .map_err(|error| error.message().to_owned())?;
    let succeeded = sqlx::query_scalar(
        "SELECT status='succeeded' FROM ref_operations
         WHERE tenant_id=current_tenant() AND id=$1",
    )
    .bind(operation_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| error.to_string())?
    .unwrap_or(false);
    tx.commit().await.map_err(|error| error.to_string())?;
    Ok(succeeded)
}

/// Reconcile one persisted ref write and require its downstreams to be durable.
/// A ref already at the intended value is a successful idempotent completion.
pub(crate) async fn apply_intent(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &Path,
    dir: &Path,
    operation_id: Uuid,
    intent: &RefIntent,
) -> Result<(), String> {
    let update = update_ref(dir, &intent.ref_name, &intent.old_oid, &intent.new_oid).await;
    let recovery = recover_operation(pool, tenant, git_root, operation_id).await;
    if let Err(error) = recovery {
        return Err(format!("引用 {} 的结果暂未落账：{error}", intent.ref_name));
    }
    if operation_succeeded(pool, tenant, operation_id).await? {
        return Ok(());
    }
    if let Err(error) = update {
        return Err(format!("引用 {} 更新失败：{error}", intent.ref_name));
    }
    Err(format!(
        "引用 {} 尚未成功落账，请完成恢复后重试",
        intent.ref_name
    ))
}

/// Finish earlier interrupted writes of one background operation kind before
/// calculating a new ref plan. This is required when a retry has no ref diff.
pub(crate) async fn recover_pending_for_repository(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &Path,
    repository_id: Uuid,
    operation: &str,
) -> Result<(), String> {
    let ids = {
        let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
        super::scope(&mut tx, tenant)
            .await
            .map_err(|error| error.message().to_owned())?;
        let ids = sqlx::query_scalar(
            "SELECT id FROM ref_operations
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND operation=$2
               AND status='pending' ORDER BY created_at,id",
        )
        .bind(repository_id)
        .bind(operation)
        .fetch_all(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        ids
    };
    for id in ids {
        // A still-old ref becomes failed and is included in the fresh plan; an
        // already-updated ref completes its downstreams without another write.
        recover_one(pool, tenant, git_root, id).await?;
    }
    Ok(())
}

pub(crate) async fn recover_operations(
    pool: &PgPool,
    tenant: Uuid,
    git_root: &Path,
) -> Result<usize, String> {
    let candidates: Vec<Uuid> = {
        let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
        super::scope(&mut tx, tenant)
            .await
            .map_err(|error| error.message().to_owned())?;
        let ids = sqlx::query_scalar(
            "SELECT id FROM ref_operations
             WHERE tenant_id=current_tenant() AND operation<>'merge' AND status='pending'
             ORDER BY created_at,id LIMIT 32",
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
        tx.commit().await.map_err(|error| error.to_string())?;
        ids
    };
    let mut recovered = 0;
    for id in candidates {
        if recover_one(pool, tenant, git_root, id).await? {
            recovered += 1;
        }
    }
    Ok(recovered)
}
