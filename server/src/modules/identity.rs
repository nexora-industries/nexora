use super::*;

// No member or role details are broadcast. Each client reloads its own grants.
async fn notify_grants_changed(tx: &mut Tx) -> Result<()> {
    sqlx::query("INSERT INTO events(tenant_id,kind) VALUES (current_tenant(),'grants')")
        .execute(&mut **tx)
        .await?;
    Ok(())
}
use chrono::{DateTime, Utc};

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(tenants, create_tenant))
        .routes(routes!(toggle_tenant))
        .routes(routes!(users, create_user))
        .routes(routes!(edit_member))
        .routes(routes!(set_labor_cost))
        .routes(routes!(handover, handover_apply))
        .routes(routes!(assign))
        .routes(routes!(roles, create_role))
        .routes(routes!(menus))
        .routes(routes!(options))
        .routes(routes!(member_options))
        .routes(routes!(grant))
}

#[derive(Serialize, ToSchema, FromRow)]
struct MemberOption {
    id: Uuid,
    name: String,
    username: String,
}

/// Tenant member labels for pickers such as record member fields. Only names
/// and accounts are exposed; roster management still needs the users menu.
#[utoipa::path(get,path="/member-options",responses((status=200,body=[MemberOption]),(status=401)))]
async fn member_options(mut a: Auth) -> Result<Json<Vec<MemberOption>>> {
    Ok(Json(
        sqlx::query_as("SELECT m.id,m.name,u.username FROM memberships m JOIN users u ON u.id=m.user_id WHERE m.active ORDER BY m.name")
            .fetch_all(&mut *a.tx)
            .await?,
    ))
}

fn label(value: &str) -> Result<&str> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > 60 {
        return Err(Error::invalid("名称应为 1 到 60 个字符"));
    }
    Ok(value)
}

#[derive(Serialize, ToSchema, FromRow)]
struct Tenant {
    id: Uuid,
    code: String,
    name: String,
    active: bool,
    platform: bool,
}

#[utoipa::path(get,path="/tenants",responses((status=200,body=[Tenant]),(status=403)))]
async fn tenants(auth: Auth) -> Result<Json<Vec<Tenant>>> {
    let mut a = auth.require("tenants").await?;
    Ok(Json(
        sqlx::query_as(
            "SELECT * FROM tenant_list() WHERE id=current_tenant() OR $1 ORDER BY created_at,code",
        )
        .bind(a.permissions.iter().any(|k| k == "tenants.manage"))
        .fetch_all(&mut *a.tx)
        .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct NewTenant {
    code: String,
    name: String,
    administrator: Account,
}

#[utoipa::path(post,path="/tenants",request_body=NewTenant,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn create_tenant(auth: Auth, Json(input): Json<NewTenant>) -> Result<Json<Change>> {
    let mut a = auth.require("tenants.manage").await?;
    let id = Uuid::new_v4();
    scope(&mut a.tx, id).await?;
    sqlx::query("INSERT INTO tenants(id,name,code) VALUES ($1,$2,$3)")
        .bind(id)
        .bind(label(&input.name)?)
        .bind(input.code.trim())
        .execute(&mut *a.tx)
        .await?;
    let member = add_member(&mut a.tx, &input.administrator).await?;
    let role:Uuid=sqlx::query_scalar("INSERT INTO roles(tenant_id,name,scope,builtin) VALUES(current_tenant(),'租户管理员','tenant',true) RETURNING id").fetch_one(&mut *a.tx).await?;
    sqlx::query("INSERT INTO role_grants SELECT current_tenant(),$1,key FROM menus WHERE key<>'tenants.manage'").bind(role).execute(&mut *a.tx).await?;
    sqlx::query(
        "INSERT INTO calendar_days(tenant_id,date,name,day_type)
         SELECT current_tenant(),date,name,day_type FROM calendar_reference
         ON CONFLICT (tenant_id,date) DO NOTHING",
    )
    .execute(&mut *a.tx)
    .await?;
    sqlx::query("INSERT INTO membership_roles VALUES(current_tenant(),$1,$2)")
        .bind(member)
        .bind(role)
        .execute(&mut *a.tx)
        .await?;
    scope(&mut a.tx, a.tenant).await?;
    a.finish("tenants.create", format!("{id} admin={member}"))
        .await
}

#[derive(Deserialize, ToSchema)]
struct Status {
    active: bool,
}

#[utoipa::path(patch,path="/tenants/{id}",request_body=Status,responses((status=200,body=Change),(status=403)))]
async fn toggle_tenant(
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<Status>,
) -> Result<Json<Change>> {
    let mut a = auth.require("tenants.manage").await?;
    if id == a.tenant {
        return Err(Error::invalid("不能停用平台租户"));
    }
    lock(&mut a.tx, id).await?;
    scope(&mut a.tx, id).await?;
    if sqlx::query("UPDATE tenants SET active=$1 WHERE id=$2 AND NOT platform")
        .bind(input.active)
        .bind(id)
        .execute(&mut *a.tx)
        .await?
        .rows_affected()
        == 0
    {
        return a.deny("tenants.manage", &id.to_string()).await;
    }
    if !input.active {
        sqlx::query("DELETE FROM sessions")
            .execute(&mut *a.tx)
            .await?;
    }
    scope(&mut a.tx, a.tenant).await?;
    a.finish(
        if input.active {
            "tenants.enable"
        } else {
            "tenants.disable"
        },
        id,
    )
    .await
}

#[derive(Serialize, ToSchema, FromRow)]
struct Member {
    id: Uuid,
    name: String,
    username: String,
    active: bool,
    role_ids: Vec<Uuid>,
    roles: Vec<String>,
    permissions: Vec<String>,
    admin: bool,
    labor_cost_price: Option<f64>,
    labor_cost_currency: Option<String>,
    labor_cost_unit: Option<String>,
    labor_cost_effective_from: Option<DateTime<Utc>>,
}

#[utoipa::path(get,path="/users",responses((status=200,body=[Member]),(status=403)))]
async fn users(auth: Auth) -> Result<Json<Vec<Member>>> {
    let mut a = auth.require("users").await?;
    Ok(Json(sqlx::query_as("SELECT m.id,m.name,m.active,u.username,
        ARRAY(SELECT role_id FROM membership_roles WHERE membership_id=m.id ORDER BY role_id) role_ids,
        ARRAY(SELECT r.name FROM membership_roles mr JOIN roles r ON r.id=mr.role_id WHERE membership_id=m.id ORDER BY r.name) roles,
        ARRAY(SELECT permission FROM effective_grants WHERE membership_id=m.id AND m.active ORDER BY permission) permissions,
        EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id WHERE membership_id=m.id AND r.builtin) admin,
        lc.price AS labor_cost_price,lc.currency AS labor_cost_currency,lc.unit AS labor_cost_unit,
        lc.effective_from AS labor_cost_effective_from
        FROM memberships m JOIN users u ON m.user_id=u.id
        LEFT JOIN LATERAL (
          SELECT cr.price::float8 AS price,cr.currency,cr.unit,cr.effective_from
          FROM cost_rates cr WHERE cr.kind='labor' AND cr.rate_key=m.id::text
          ORDER BY cr.effective_from DESC,cr.version DESC LIMIT 1
        ) lc ON true
        ORDER BY u.username").fetch_all(&mut *a.tx).await?))
}

/// 人力的成本在用户管理按成员设置；工时按工作日期匹配当时生效的成员成本。
/// 旧的按角色 key 费率仍仅作为历史数据的兼容回退，不再从成本配置页新增。
async fn write_member_labor_cost(
    tx: &mut Tx,
    membership_id: Uuid,
    member_name: &str,
    actor: Uuid,
    price: f64,
    currency: &str,
    unit: &str,
    note: &str,
    effective_from: Option<DateTime<Utc>>,
) -> Result<()> {
    if !price.is_finite() || price < 0.0 {
        return Err(Error::invalid("人工成本不能为负数"));
    }
    let currency = if currency.trim().is_empty() {
        "CNY".to_owned()
    } else {
        currency.trim().to_uppercase()
    };
    if currency.len() != 3 || !currency.chars().all(|c| c.is_ascii_uppercase()) {
        return Err(Error::invalid("人工成本币种应为三个大写字母"));
    }
    let unit = unit.trim();
    let unit = if unit.is_empty() { "小时" } else { unit };
    if unit.chars().count() > 40 {
        return Err(Error::invalid("人工成本单位最多 40 个字符"));
    }
    let latest: Option<(Uuid, f64, String, String, DateTime<Utc>)> = sqlx::query_as(
        "SELECT id,price::float8,currency,unit,effective_from FROM cost_rates
         WHERE kind='labor' AND rate_key=$1 ORDER BY effective_from DESC,version DESC LIMIT 1",
    )
    .bind(membership_id.to_string())
    .fetch_optional(&mut **tx)
    .await?;
    if let Some((_, latest_price, latest_currency, latest_unit, _)) = &latest
        && (*latest_price - price).abs() < 0.000001
        && latest_currency == &currency
        && latest_unit == unit
    {
        return Ok(());
    }
    let now = effective_from.unwrap_or_else(Utc::now);
    if let Some((latest_id, _, _, _, latest_from)) = &latest
        && now > *latest_from
    {
        sqlx::query(
            "UPDATE cost_rates SET effective_to=$2
             WHERE id=$1 AND (effective_to IS NULL OR effective_to>$2)",
        )
        .bind(latest_id)
        .bind(now)
        .execute(&mut **tx)
        .await?;
    }
    let version: i32 = sqlx::query_scalar(
        "SELECT COALESCE(max(version),0)+1 FROM cost_rates WHERE kind='labor' AND rate_key=$1",
    )
    .bind(membership_id.to_string())
    .fetch_one(&mut **tx)
    .await?;
    sqlx::query(
        "INSERT INTO cost_rates(tenant_id,kind,rate_key,name,unit,currency,price,effective_from,effective_to,version,note,created_by)
         VALUES(current_tenant(),'labor',$1,$2,$3,$4,$5::numeric,$6,NULL,$7,$8,$9)",
    )
    .bind(membership_id.to_string())
    .bind(format!("{member_name} · 人工成本"))
    .bind(unit)
    .bind(&currency)
    .bind(format!("{price:.6}"))
    .bind(now)
    .bind(version)
    .bind(note)
    .bind(actor)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

#[derive(Deserialize, ToSchema)]
struct LaborCostInput {
    price: f64,
    #[serde(default)]
    currency: Option<String>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    effective_from: Option<DateTime<Utc>>,
}

#[utoipa::path(put,path="/memberships/{id}/labor-cost",request_body=LaborCostInput,
    responses((status=200,body=Change),(status=403),(status=404),(status=422)))]
async fn set_labor_cost(
    mut a: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<LaborCostInput>,
) -> Result<Json<Change>> {
    a = a.require("users.manage").await?;
    let member_name: Option<String> =
        sqlx::query_scalar("SELECT name FROM memberships WHERE id=$1")
            .bind(id)
            .fetch_optional(&mut *a.tx)
            .await?;
    let Some(member_name) = member_name else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "成员不存在"));
    };
    write_member_labor_cost(
        &mut a.tx,
        id,
        &member_name,
        a.member,
        input.price,
        input.currency.as_deref().unwrap_or("CNY"),
        input.unit.as_deref().unwrap_or("小时"),
        input.note.as_deref().unwrap_or("由用户管理设置"),
        input.effective_from,
    )
    .await?;
    a.finish("users.labor_cost", id).await
}

#[derive(Deserialize, ToSchema)]
struct Account {
    username: String,
    name: String,
    password: Option<String>,
}

async fn add_member(tx: &mut Tx, account: &Account) -> Result<Uuid> {
    let username = account.username.trim();
    if !(2..=80).contains(&username.len())
        || !username
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"@._-".contains(&c))
    {
        return Err(Error::invalid("账号限 2–80 位字母、数字或 @ . _ -"));
    }
    if let Some(p) = &account.password
        && !(10..=72).contains(&p.len())
    {
        return Err(Error::invalid("密码应为 10–72 字节"));
    }
    if account.password.is_some() {
        let taken: bool = sqlx::query_scalar("SELECT username_taken($1)")
            .bind(username)
            .fetch_one(&mut **tx)
            .await?;
        if taken {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "username_taken",
                "该用户名已被使用",
                json!({
                    "field_errors": [{
                        "path": "username",
                        "message": "用户名在全系统内必须唯一，请更换用户名或选择关联已有账号"
                    }]
                }),
            ));
        }
    }
    let user: Option<Uuid> = sqlx::query_scalar("SELECT provision_user($1,$2)")
        .bind(username)
        .bind(&account.password)
        .fetch_one(&mut **tx)
        .await?;
    Ok(sqlx::query_scalar("INSERT INTO memberships(tenant_id,user_id,name) VALUES(current_tenant(),$1,$2) RETURNING id")
        .bind(user.ok_or_else(||Error::invalid("未找到已有账号"))?).bind(label(&account.name)?).fetch_one(&mut **tx).await?)
}

#[utoipa::path(post,path="/users",request_body=Account,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn create_user(auth: Auth, Json(input): Json<Account>) -> Result<Json<Change>> {
    let mut a = auth.require("users.manage").await?;
    let id = add_member(&mut a.tx, &input).await?;
    a.finish("users.create", id).await
}

// Delegates may manage only members whose grants they also hold. Admin appointments
// require a built-in administrator. Self changes cannot strand the last admin.
async fn editable(mut a: Auth, id: Uuid, permission: &str) -> Result<Auth> {
    let allowed:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM memberships WHERE id=$1) AND
      ($2 OR (NOT EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id WHERE membership_id=$1 AND r.builtin)
      AND NOT EXISTS(SELECT FROM effective_grants WHERE membership_id=$1 AND NOT(permission=ANY($3)))))")
        .bind(id).bind(a.admin).bind(&a.permissions).fetch_one(&mut *a.tx).await?;
    if !allowed || id == a.member {
        return a.deny(permission, &id.to_string()).await;
    }
    Ok(a)
}

#[derive(Deserialize, ToSchema)]
struct MemberEdit {
    name: String,
    active: bool,
}

#[utoipa::path(patch,path="/memberships/{id}",request_body=MemberEdit,responses((status=200,body=Change),(status=403),(status=422)))]
async fn edit_member(
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<MemberEdit>,
) -> Result<Json<Change>> {
    let mut a = editable(auth.require("users.manage").await?, id, "users.manage").await?;
    let was_active: Option<bool> = sqlx::query_scalar("SELECT active FROM memberships WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *a.tx)
        .await?;
    if was_active == Some(true) && !input.active {
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM tasks t
             JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
             WHERE t.assignee_membership_id=$1
               AND t.status IN ('pending','claimed','failed')",
        )
        .bind(id)
        .fetch_one(&mut *a.tx)
        .await?;
        if pending > 0 {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "conflict",
                "该成员仍有待移交任务，请先完成移交",
                json!({ "pending": pending }),
            ));
        }
    }
    sqlx::query("UPDATE memberships SET name=$1,active=$2 WHERE id=$3")
        .bind(label(&input.name)?)
        .bind(input.active)
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    if !input.active {
        sqlx::query("DELETE FROM sessions WHERE membership_id=$1")
            .bind(id)
            .execute(&mut *a.tx)
            .await?;
    }
    a.finish(
        if input.active {
            "users.update"
        } else {
            "users.disable"
        },
        id,
    )
    .await
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
struct HandoverTask {
    id: Uuid,
    project_id: Uuid,
    project_name: String,
    flow_name: String,
    node_name: String,
    status: String,
    mode: String,
    due_at: Option<DateTime<Utc>>,
    title: Option<String>,
}

#[derive(Serialize, ToSchema, FromRow, Clone)]
struct HandoverCandidate {
    id: Uuid,
    name: String,
    username: String,
    role: String,
}

#[derive(Serialize, ToSchema)]
struct HandoverProject {
    project_id: Uuid,
    project_name: String,
    tasks: Vec<HandoverTask>,
    candidates: Vec<HandoverCandidate>,
}

#[derive(Serialize, ToSchema)]
struct HandoverView {
    membership_id: Uuid,
    name: String,
    username: String,
    active: bool,
    projects: Vec<HandoverProject>,
}

/// Lists the open tasks of a member so an administrator can choose a new
/// responsible member per project before disabling the account.
#[utoipa::path(get,path="/memberships/{id}/handover",responses((status=200,body=HandoverView),(status=403),(status=404)))]
async fn handover(auth: Auth, Path(id): Path<Uuid>) -> Result<Json<HandoverView>> {
    let mut a = editable(auth.require("users.manage").await?, id, "users.manage").await?;
    let member: Option<(String, String, bool)> = sqlx::query_as(
        "SELECT m.name,u.username,m.active FROM memberships m
         JOIN users u ON u.id=m.user_id WHERE m.id=$1",
    )
    .bind(id)
    .fetch_optional(&mut *a.tx)
    .await?;
    let Some((name, username, active)) = member else {
        return Err(Error::new(StatusCode::NOT_FOUND, "not_found", "成员不存在"));
    };
    let tasks: Vec<HandoverTask> = sqlx::query_as(
        "SELECT t.id,t.project_id,p.name project_name,i.flow_name,t.node_name,
           t.status,t.mode,t.due_at,
           (SELECT r.title FROM instance_records ir
              JOIN records r ON r.id=ir.record_id
             WHERE ir.instance_id=t.instance_id AND r.deleted_at IS NULL
             ORDER BY ir.created_at,ir.id LIMIT 1) title
         FROM tasks t
         JOIN flow_instances i ON i.id=t.instance_id AND i.status='running'
         JOIN projects p ON p.id=t.project_id AND NOT p.archived
         WHERE t.assignee_membership_id=$1
           AND t.status IN ('pending','claimed','failed')
         ORDER BY p.name,t.due_at NULLS LAST,t.id",
    )
    .bind(id)
    .fetch_all(&mut *a.tx)
    .await?;
    let mut projects: Vec<HandoverProject> = Vec::new();
    for task in tasks {
        if let Some(project) = projects
            .iter_mut()
            .find(|project| project.project_id == task.project_id)
        {
            project.tasks.push(task);
        } else {
            projects.push(HandoverProject {
                project_id: task.project_id,
                project_name: task.project_name.clone(),
                tasks: vec![task],
                candidates: vec![],
            });
        }
    }
    for project in &mut projects {
        project.candidates = sqlx::query_as(
            "SELECT m.id,m.name,u.username,pm.role
             FROM project_members pm
             JOIN memberships m ON m.id=pm.membership_id
             JOIN users u ON u.id=m.user_id
             WHERE pm.project_id=$1 AND pm.membership_id<>$2 AND m.active
             ORDER BY pm.role,m.name",
        )
        .bind(project.project_id)
        .bind(id)
        .fetch_all(&mut *a.tx)
        .await?;
    }
    Ok(Json(HandoverView {
        membership_id: id,
        name,
        username,
        active,
        projects,
    }))
}

#[derive(Deserialize, ToSchema)]
struct HandoverAssignment {
    project_id: Uuid,
    membership_id: Uuid,
}

#[derive(Deserialize, ToSchema)]
struct HandoverInput {
    assignments: Vec<HandoverAssignment>,
}

/// Reassigns all open tasks of a member per project. Task versions are bumped
/// so in-flight agent or stale client operations are rejected.
#[utoipa::path(post,path="/memberships/{id}/handover",request_body=HandoverInput,responses((status=200,body=Change),(status=403),(status=404),(status=409),(status=422)))]
async fn handover_apply(
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<HandoverInput>,
) -> Result<Json<Change>> {
    let mut a = editable(auth.require("users.manage").await?, id, "users.manage").await?;
    if input.assignments.is_empty() {
        return Err(Error::invalid("请选择待移交任务的新负责人"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut moved = 0u64;
    for assignment in &input.assignments {
        if !seen.insert(assignment.project_id) {
            return Err(Error::invalid("同一项目只能指定一名新负责人"));
        }
        if assignment.membership_id == id {
            return Err(Error::invalid("新负责人不能是被停用的成员"));
        }
        let eligible: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM project_members pm
               JOIN memberships m ON m.id=pm.membership_id
               JOIN projects p ON p.id=pm.project_id AND NOT p.archived
               WHERE pm.project_id=$1 AND pm.membership_id=$2 AND m.active
             )",
        )
        .bind(assignment.project_id)
        .bind(assignment.membership_id)
        .fetch_one(&mut *a.tx)
        .await?;
        if !eligible {
            return Err(Error::invalid("新负责人不是该项目的有效成员"));
        }
        let affected = sqlx::query(
            "UPDATE tasks t
             SET assignee_membership_id=$1,version=version+1,updated_at=now()
             FROM flow_instances i
             WHERE i.id=t.instance_id AND i.status='running'
               AND t.project_id=$2 AND t.assignee_membership_id=$3
               AND t.status IN ('pending','claimed','failed')",
        )
        .bind(assignment.membership_id)
        .bind(assignment.project_id)
        .bind(id)
        .execute(&mut *a.tx)
        .await?
        .rows_affected();
        if affected == 0 {
            return Err(Error::invalid("该项目没有可移交的待处理任务"));
        }
        moved += affected;
    }
    a.finish("users.handover", format!("{id} moved={moved}"))
        .await
}

#[derive(Deserialize, ToSchema)]
struct Assignment {
    role_ids: Vec<Uuid>,
}

#[utoipa::path(put,path="/memberships/{id}/roles",request_body=Assignment,responses((status=200,body=Change),(status=403)))]
async fn assign(
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<Assignment>,
) -> Result<Json<Change>> {
    let mut a = editable(auth.require("users.assign").await?, id, "users.assign").await?;
    let count:i64=sqlx::query_scalar("SELECT count(*) FROM roles r WHERE id=ANY($1) AND scope='tenant'
      AND ($2 OR (NOT builtin AND NOT EXISTS(SELECT FROM role_grants WHERE role_id=r.id AND NOT(permission=ANY($3)))))")
      .bind(&input.role_ids).bind(a.admin).bind(&a.permissions).fetch_one(&mut *a.tx).await?;
    if count as usize != input.role_ids.len() {
        return a.deny("users.assign", &id.to_string()).await;
    }
    sqlx::query("DELETE FROM membership_roles WHERE membership_id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    sqlx::query("INSERT INTO membership_roles SELECT current_tenant(),$1,unnest($2::uuid[])")
        .bind(id)
        .bind(&input.role_ids)
        .execute(&mut *a.tx)
        .await?;
    notify_grants_changed(&mut a.tx).await?;
    a.finish("users.assign", format!("{id} {:?}", input.role_ids))
        .await
}

#[derive(Serialize, ToSchema, FromRow)]
struct Role {
    id: Uuid,
    name: String,
    scope: String,
    builtin: bool,
    permissions: Vec<String>,
    members: Vec<String>,
}

#[utoipa::path(get,path="/roles",responses((status=200,body=[Role]),(status=403)))]
async fn roles(auth: Auth) -> Result<Json<Vec<Role>>> {
    let mut a = auth.require("roles").await?;
    Ok(Json(sqlx::query_as("SELECT r.*,ARRAY(SELECT permission FROM role_grants WHERE role_id=r.id ORDER BY permission) permissions,
       ARRAY(SELECT m.name FROM memberships m JOIN membership_roles mr ON m.id=mr.membership_id WHERE mr.role_id=r.id ORDER BY m.name) members
       FROM roles r ORDER BY builtin DESC, name").fetch_all(&mut *a.tx).await?))
}

#[derive(Deserialize, ToSchema)]
struct RoleInput {
    name: String,
    scope: String,
}

#[utoipa::path(post,path="/roles",request_body=RoleInput,responses((status=200,body=Change),(status=403),(status=409),(status=422)))]
async fn create_role(auth: Auth, Json(input): Json<RoleInput>) -> Result<Json<Change>> {
    let mut a = auth.require("roles.create").await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO roles(tenant_id,name,scope) VALUES(current_tenant(),$1,$2) RETURNING id",
    )
    .bind(label(&input.name)?)
    .bind(input.scope)
    .fetch_one(&mut *a.tx)
    .await?;
    a.finish("roles.create", id).await
}

#[derive(Serialize, ToSchema, FromRow)]
struct Menu {
    key: String,
    parent: Option<String>,
    name: String,
    path: Option<String>,
}

#[utoipa::path(get,path="/menus",responses((status=200,body=[Menu]),(status=403)))]
async fn menus(auth: Auth) -> Result<Json<Vec<Menu>>> {
    let mut a = auth.require("menus").await?;
    Ok(Json(
        sqlx::query_as("SELECT * FROM menus ORDER BY position")
            .fetch_all(&mut *a.tx)
            .await?,
    ))
}

#[derive(Deserialize, ToSchema)]
struct Grants {
    permissions: Vec<String>,
}

#[utoipa::path(put,path="/roles/{id}/grants",request_body=Grants,responses((status=200,body=Change),(status=403),(status=422)))]
async fn grant(
    auth: Auth,
    Path(id): Path<Uuid>,
    Json(input): Json<Grants>,
) -> Result<Json<Change>> {
    let mut a = auth.require("menus.grant").await?;
    let p = input.permissions;
    let allowed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM roles WHERE id=$1 AND NOT builtin AND scope='tenant')
       AND NOT EXISTS(SELECT FROM role_grants WHERE role_id=$1 AND NOT(permission=ANY($2)))",
    )
    .bind(id)
    .bind(&a.permissions)
    .fetch_one(&mut *a.tx)
    .await?;
    if !allowed
        || p.iter()
            .any(|k| k == "tenants.manage" || !a.permissions.contains(k))
    {
        return a.deny("menus.grant", &id.to_string()).await;
    }
    let valid:bool=sqlx::query_scalar("SELECT count(*)=cardinality($1::text[]) AND NOT EXISTS(
       SELECT FROM menus WHERE key=ANY($1) AND parent IS NOT NULL AND NOT(parent=ANY($1))) FROM menus WHERE key=ANY($1)")
       .bind(&p).fetch_one(&mut *a.tx).await?;
    if !valid {
        return Err(Error::invalid("请勾选上级菜单并移除重复项"));
    }
    sqlx::query("DELETE FROM role_grants WHERE role_id=$1")
        .bind(id)
        .execute(&mut *a.tx)
        .await?;
    sqlx::query("INSERT INTO role_grants SELECT current_tenant(),$1,unnest($2::text[])")
        .bind(id)
        .bind(&p)
        .execute(&mut *a.tx)
        .await?;
    notify_grants_changed(&mut a.tx).await?;
    a.finish("menus.grant", format!("{id} {}", p.join(",")))
        .await
}

// Assignment and grant editors need role choices without access to the member roster.
#[derive(Serialize, ToSchema, FromRow)]
struct RoleOption {
    id: Uuid,
    name: String,
    builtin: bool,
    permissions: Vec<String>,
    editable: bool,
}

#[utoipa::path(get,path="/role-options",responses((status=200,body=[RoleOption]),(status=403)))]
async fn options(mut a: Auth) -> Result<Json<Vec<RoleOption>>> {
    if !a
        .permissions
        .iter()
        .any(|k| k == "menus" || k == "users.assign")
    {
        return a.deny("roles.options", "").await;
    }
    Ok(Json(sqlx::query_as("SELECT r.id,r.name,r.builtin,
        ARRAY(SELECT permission FROM role_grants WHERE role_id=r.id ORDER BY permission) permissions,
        ($1 OR (NOT builtin AND NOT EXISTS(SELECT FROM role_grants WHERE role_id=r.id AND NOT(permission=ANY($2))))) editable
        FROM roles r WHERE scope='tenant' ORDER BY builtin,name")
        .bind(a.admin).bind(&a.permissions).fetch_all(&mut *a.tx).await?))
}
