//! Transactional record writes. Entry points resolve grants (including node-specific
//! grants) before calling us. All writers share the same revision and history rules.
use super::{
    project::{Loaded, has_action},
    template::ViewDef,
    workflow::RecordFlowAccess,
    *,
};
use serde_json::Map;

pub(super) async fn editable(
    tx: &mut Tx,
    loaded: &Loaded,
    view: &ViewDef,
    id: Uuid,
    member: Uuid,
    admin: bool,
) -> Result<bool> {
    let access = workflow::record_flow_access(
        tx,
        &loaded.def,
        loaded,
        id,
        &view.key,
        "update",
        member,
        admin,
    )
    .await?;
    Ok(edit_granted(access, Some(view), &loaded.role))
}

pub(super) fn edit_granted(access: RecordFlowAccess, view: Option<&ViewDef>, role: &str) -> bool {
    match access {
        RecordFlowAccess::Allowed => true,
        RecordFlowAccess::Denied => false,
        RecordFlowAccess::NotInFlow => view.is_some_and(|v| has_action(v, role, "update")),
    }
}

pub(super) struct Writer {
    pub project: Uuid,
    pub member: Uuid,
    pub run: Option<Uuid>,
}

impl Writer {
    pub async fn create(
        &self,
        tx: &mut Tx,
        view: &ViewDef,
        title: &str,
        body: &str,
        data: &mut Map<String, Value>,
        parent: Option<Uuid>,
    ) -> Result<Uuid> {
        let id = Uuid::new_v4();
        let tenant:Uuid=sqlx::query_scalar("INSERT INTO records(id,tenant_id,project_id,view_key,title,body,data,parent_id,created_by,updated_by)
            VALUES($1,current_tenant(),$2,$3,$4,$5,$6,$7,$8,$8) RETURNING tenant_id")
            .bind(id).bind(self.project).bind(&view.key).bind(title).bind(body)
            .bind(Value::Object(record::without_inline_html(view,data))).bind(parent).bind(self.member)
            .fetch_one(&mut **tx).await?;
        record::externalize_html_data(
            tx,
            tenant,
            self.project,
            id,
            view,
            data,
            Some(self.member),
            self.run,
        )
        .await?;
        sqlx::query("UPDATE records SET data=$2 WHERE id=$1")
            .bind(id)
            .bind(sqlx::types::Json(&*data))
            .execute(&mut **tx)
            .await?;
        self.snapshot(tx, id).await?;
        Ok(id)
    }

    pub async fn update(
        &self,
        tx: &mut Tx,
        id: Uuid,
        expected: i32,
        view: &ViewDef,
        data: &mut Map<String, Value>,
        edit: Edit<'_>,
    ) -> Result<i32> {
        let tenant: Uuid = sqlx::query_scalar("SELECT current_tenant()")
            .fetch_one(&mut **tx)
            .await?;
        record::externalize_html_data(
            tx,
            tenant,
            self.project,
            id,
            view,
            data,
            Some(self.member),
            self.run,
        )
        .await?;
        let revision:Option<i32>=sqlx::query_scalar(
          "UPDATE records SET title=COALESCE($1,title),body=COALESCE($2,body),data=$3,
            parent_id=CASE WHEN $4 THEN $5 ELSE parent_id END,revision=revision+1,updated_by=$6,updated_at=now()
            WHERE id=$7 AND project_id=$8 AND revision=$9 AND deleted_at IS NULL AND view_key=$10 RETURNING revision")
            .bind(edit.title).bind(edit.body).bind(sqlx::types::Json(&*data)).bind(edit.parent.is_some()).bind(edit.parent.flatten())
            .bind(self.member).bind(id).bind(self.project).bind(expected).bind(&view.key).fetch_optional(&mut **tx).await?;
        let revision = revision.ok_or_else(|| {
            Error::new(
                StatusCode::CONFLICT,
                "conflict",
                "记录版本已变化，请对比后重试",
            )
        })?;
        self.snapshot(tx, id).await?;
        Ok(revision)
    }

    pub async fn status(&self, tx: &mut Tx, id: Uuid, status: &str) -> Result<i32> {
        let revision: i32 = sqlx::query_scalar(
            "UPDATE records SET status=$1,revision=revision+1,updated_by=$2,updated_at=now()
         WHERE id=$3 AND project_id=$4 AND deleted_at IS NULL RETURNING revision",
        )
        .bind(status)
        .bind(self.member)
        .bind(id)
        .bind(self.project)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| Error::invalid("流程关联的记录不存在"))?;
        self.snapshot(tx, id).await?;
        Ok(revision)
    }

    pub async fn delete(&self, tx: &mut Tx, id: Uuid) -> Result<()> {
        sqlx::query("UPDATE records SET deleted_at=now(),updated_by=$1,updated_at=now() WHERE id=$2 AND project_id=$3 AND deleted_at IS NULL")
        .bind(self.member).bind(id).bind(self.project).execute(&mut **tx).await?;
        sqlx::query("UPDATE projects SET updated_at=now() WHERE id=$1")
            .bind(self.project)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }

    async fn snapshot(&self, tx: &mut Tx, id: Uuid) -> Result<()> {
        sqlx::query("INSERT INTO record_revisions(tenant_id,project_id,record_id,revision,view_key,title,body,data,parent_id,status,created_by)
          SELECT tenant_id,project_id,id,revision,view_key,title,body,data,parent_id,status,updated_by FROM records WHERE id=$1 AND project_id=$2")
        .bind(id).bind(self.project).execute(&mut **tx).await?;
        sqlx::query("UPDATE projects SET updated_at=now() WHERE id=$1")
            .bind(self.project)
            .execute(&mut **tx)
            .await?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Edit<'a> {
    pub title: Option<&'a str>,
    pub body: Option<&'a str>,
    pub parent: Option<Option<Uuid>>,
}
