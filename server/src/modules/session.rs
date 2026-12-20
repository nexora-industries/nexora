use super::oidc::{OidcIdentity, authorization_config, exchange_code, verify_id_token};
use super::*;
use axum::{
    Extension,
    extract::FromRequestParts,
    http::{HeaderMap, header, request::Parts},
};
use sqlx::PgPool;

pub fn router() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(login, logout))
        .routes(routes!(oidc_login, oidc_config))
        .routes(routes!(oidc_callback))
        .routes(routes!(me))
        .routes(routes!(access))
}

#[derive(Serialize, ToSchema, FromRow)]
struct Profile {
    tenant_id: Uuid,
    tenant: String,
    code: String,
    membership_id: Uuid,
    name: String,
    username: String,
    roles: Vec<String>,
    permissions: Vec<String>,
    admin: bool,
}

pub(super) struct Auth {
    pub tx: Tx,
    pub pool: PgPool,
    pub tenant: Uuid,
    pub member: Uuid,
    pub admin: bool,
    pub permissions: Vec<String>,
    profile: Profile,
    request: Uuid,
    token: String,
    path: String,
}

impl Auth {
    pub(super) fn session_digest(&self) -> Vec<u8> {
        use sha2::{Digest, Sha256};
        Sha256::digest(self.token.as_bytes()).to_vec()
    }

    pub async fn require(self, permission: &str) -> Result<Self> {
        if self.permissions.iter().any(|k| k == permission) {
            Ok(self)
        } else {
            self.deny(permission, "").await
        }
    }
    pub async fn deny<T>(mut self, action: &str, target: impl ToString) -> Result<T> {
        sqlx::query("ROLLBACK TO SAVEPOINT authorized")
            .execute(&mut *self.tx)
            .await?;
        let target = target.to_string();
        let target = if target.is_empty() {
            self.path.clone()
        } else {
            target
        };
        self.record(action, &target, "denied").await?;
        self.tx.commit().await?;
        Err(Error(
            StatusCode::FORBIDDEN,
            "forbidden",
            "当前账号没有此权限",
            None,
        ))
    }
    async fn record(&mut self, action: &str, target: &str, result: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
         VALUES(current_tenant(),$1,$2,$3,$4,$5,$6)",
        )
        .bind(self.member)
        .bind(&self.profile.username)
        .bind(action)
        .bind(target)
        .bind(result)
        .bind(self.request)
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }
    pub async fn finish(mut self, action: &str, target: impl ToString) -> Result<Json<Change>> {
        self.record(action, &target.to_string(), "success").await?;
        self.tx.commit().await?;
        Ok(Json(Change {
            request_id: self.request,
        }))
    }
    pub async fn finish_id(mut self, action: &str, target: impl ToString) -> Result<Uuid> {
        self.record(action, &target.to_string(), "success").await?;
        let request = self.request;
        self.tx.commit().await?;
        Ok(request)
    }
    /// Commits a successful audit record without consuming the response body
    /// as JSON. Used by binary downloads and other non-JSON endpoints.
    pub async fn finish_audit(mut self, action: &str, target: impl ToString) -> Result<()> {
        self.record(action, &target.to_string(), "success").await?;
        self.tx.commit().await?;
        Ok(())
    }
    pub async fn commit_external(self) -> Result<(Uuid, Uuid, Uuid, PgPool)> {
        let request = self.request;
        let member = self.member;
        let tenant = self.tenant;
        let pool = self.pool.clone();
        self.tx.commit().await?;
        Ok((request, member, tenant, pool))
    }
    pub fn request_id(&self) -> Uuid {
        self.request
    }
    pub(super) fn profile_name(&self) -> &str {
        &self.profile.name
    }
}

impl FromRequestParts<App> for Auth {
    type Rejection = Error;
    async fn from_request_parts(parts: &mut Parts, state: &App) -> Result<Self> {
        let token = cookie(&parts.headers)
            .ok_or_else(Error::unauthenticated)?
            .to_owned();
        let mut tx = state.pool.begin().await?;
        let tenant: Option<Uuid> = sqlx::query_scalar("SELECT session_tenant($1)")
            .bind(&token)
            .fetch_one(&mut *tx)
            .await?;
        let tenant = tenant.ok_or_else(Error::unauthenticated)?;
        scope(&mut tx, tenant).await?;
        // Request-scoped tenant RLS is always enabled. Business writes use
        // row/version locks at the object they mutate; a tenant-wide advisory
        // lock here would serialize unrelated projects and hold while Git or
        // other slow work runs.
        let profile=sqlx::query_as::<_,Profile>("SELECT t.id tenant_id,t.name tenant,t.code,m.id membership_id,m.name,u.username,
          ARRAY(SELECT r.name FROM membership_roles mr JOIN roles r ON mr.role_id=r.id WHERE mr.membership_id=m.id ORDER BY r.name) roles,
          ARRAY(SELECT permission FROM effective_grants WHERE membership_id=m.id ORDER BY permission) permissions,
          EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id WHERE membership_id=m.id AND r.builtin) admin
          FROM sessions s JOIN memberships m ON s.membership_id=m.id JOIN tenants t ON t.id=m.tenant_id JOIN users u ON u.id=m.user_id
          WHERE s.token_hash=digest($1,'sha256') AND expires_at>now() AND t.active AND m.active")
          .bind(&token).fetch_optional(&mut *tx).await?.ok_or_else(Error::unauthenticated)?;
        sqlx::query("SAVEPOINT authorized")
            .execute(&mut *tx)
            .await?;
        Ok(Self {
            tx,
            pool: state.pool.clone(),
            tenant,
            member: profile.membership_id,
            admin: profile.admin,
            permissions: profile.permissions.clone(),
            profile,
            token,
            path: parts.uri.path().to_owned(),
            request: *parts.extensions.get::<Uuid>().unwrap(),
        })
    }
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|s| s.trim().strip_prefix("nexora_session="))
}
fn set_cookie(token: &str, secure: bool) -> [(header::HeaderName, String); 1] {
    let ttl = if token.is_empty() { 0 } else { 43200 };
    let flags = if secure { "; Secure" } else { "" };
    [(
        header::SET_COOKIE,
        format!(
            "nexora_session={token}; Path=/api; HttpOnly; SameSite=Strict; Max-Age={ttl}{flags}"
        ),
    )]
}

#[derive(Deserialize, ToSchema)]
struct Login {
    /// 全系统唯一的账号名（不区分大小写）
    username: String,
    /// 登录密码
    password: String,
    /// 仅当账号关联多个租户时用于选择要进入的租户；普通登录只需账号和密码。
    #[serde(default)]
    tenant: Option<String>,
}

#[derive(Serialize, ToSchema)]
struct TenantChoice {
    id: Uuid,
    code: String,
    name: String,
}

#[derive(FromRow, Clone)]
struct LoginAccount {
    tenant_id: Uuid,
    tenant_code: String,
    tenant_name: String,
    membership_id: Uuid,
    username: String,
}

#[derive(Serialize, ToSchema)]
pub(super) struct Change {
    request_id: Uuid,
}

#[utoipa::path(post,path="/sessions",request_body=Login,responses((status=200,body=Change),(status=401),(status=409)))]
async fn login(
    State(s): State<App>,
    Extension(request): Extension<Uuid>,
    Json(body): Json<Login>,
) -> Result<impl axum::response::IntoResponse> {
    let username = body.username.trim();
    let mut tx = s.pool.begin().await?;
    let accounts: Vec<LoginAccount> = if body.password.len() <= 72 && username.len() <= 80 {
        sqlx::query_as(
            "SELECT tenant_id,tenant_code,tenant_name,membership_id,username
             FROM login_memberships($1,$2)",
        )
        .bind(username)
        .bind(&body.password)
        .fetch_all(&mut *tx)
        .await?
    } else {
        vec![]
    };
    let requested_tenant = body
        .tenant
        .as_deref()
        .map(str::trim)
        .filter(|code| !code.is_empty());
    let selected = match requested_tenant {
        Some(code) => accounts
            .iter()
            .find(|account| account.tenant_code == code)
            .cloned(),
        None if accounts.len() == 1 => accounts.first().cloned(),
        None if accounts.len() > 1 => {
            return Err(Error::detail(
                StatusCode::CONFLICT,
                "tenant_required",
                "该账号关联多个租户，请选择要进入的租户",
                json!({
                    "tenants": accounts
                        .iter()
                        .map(|account| TenantChoice {
                            id: account.tenant_id,
                            code: account.tenant_code.clone(),
                            name: account.tenant_name.clone(),
                        })
                        .collect::<Vec<_>>()
                }),
            ));
        }
        None => None,
    };
    let audit_tenant = if let Some(account) = &selected {
        Some(account.tenant_id)
    } else if let Some(account) = accounts.first() {
        Some(account.tenant_id)
    } else {
        sqlx::query_scalar::<_, Option<Uuid>>("SELECT login_audit_tenant($1)")
            .bind(username)
            .fetch_one(&mut *tx)
            .await?
    };
    let Some(tenant) = audit_tenant else {
        tx.commit().await?;
        return Err(Error::unauthenticated());
    };
    scope(&mut tx, tenant).await?;
    lock(&mut tx, tenant).await?;
    let actor = selected
        .as_ref()
        .map(|account| account.username.as_str())
        .unwrap_or(username);
    sqlx::query(
        "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
      VALUES(current_tenant(),$1,left($2,80),'sessions.login','',$3,$4)",
    )
    .bind(selected.as_ref().map(|account| account.membership_id))
    .bind(actor)
    .bind(if selected.is_some() {
        "success"
    } else {
        "denied"
    })
    .bind(request)
    .execute(&mut *tx)
    .await?;
    let Some(account) = selected else {
        tx.commit().await?;
        return Err(Error::unauthenticated());
    };
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query("DELETE FROM sessions WHERE expires_at<=now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO sessions(tenant_id,membership_id,token_hash)
      SELECT current_tenant(),m.id,digest($1,'sha256') FROM memberships m JOIN tenants t ON t.id=m.tenant_id WHERE m.id=$2 AND m.active AND t.active RETURNING membership_id")
      .bind(&token).bind(account.membership_id).fetch_optional(&mut *tx).await?.ok_or_else(Error::unauthenticated)?;
    tx.commit().await?;
    Ok((
        set_cookie(&token, s.secure),
        Json(Change {
            request_id: request,
        }),
    ))
}

#[derive(Deserialize, ToSchema)]
struct OidcLogin {
    id_token: String,
    #[serde(default)]
    nonce: Option<String>,
}

#[utoipa::path(post,path="/sessions/oidc",request_body=OidcLogin,responses((status=200,body=Change),(status=401)))]
async fn oidc_login(
    State(s): State<App>,
    Extension(request): Extension<Uuid>,
    Json(body): Json<OidcLogin>,
) -> Result<impl axum::response::IntoResponse> {
    let identity = verify_id_token(&body.id_token, body.nonce.as_deref())
        .map_err(|message| Error::new(StatusCode::UNAUTHORIZED, "unauthenticated", message))?;
    oidc_session(&s, identity, request).await
}

#[derive(Serialize, ToSchema)]
struct OidcConfigView {
    enabled: bool,
    authorization_endpoint: Option<String>,
    client_id: Option<String>,
    redirect_uri: Option<String>,
    scope: String,
}

#[utoipa::path(get,path="/sessions/oidc/config",responses((status=200,body=OidcConfigView)))]
async fn oidc_config() -> Json<OidcConfigView> {
    match authorization_config() {
        Some(config) => Json(OidcConfigView {
            enabled: true,
            authorization_endpoint: Some(config.authorization_endpoint),
            client_id: Some(config.client_id),
            redirect_uri: Some(config.redirect_uri),
            scope: "openid email profile".into(),
        }),
        None => Json(OidcConfigView {
            enabled: false,
            authorization_endpoint: None,
            client_id: None,
            redirect_uri: None,
            scope: "openid email profile".into(),
        }),
    }
}

#[derive(Deserialize, ToSchema)]
struct OidcCallback {
    code: String,
    code_verifier: String,
    #[serde(default)]
    nonce: Option<String>,
}

#[utoipa::path(post,path="/sessions/oidc/callback",request_body=OidcCallback,responses((status=200,body=Change),(status=401),(status=502)))]
async fn oidc_callback(
    State(s): State<App>,
    Extension(request): Extension<Uuid>,
    Json(body): Json<OidcCallback>,
) -> Result<impl axum::response::IntoResponse> {
    let Some(config) = authorization_config() else {
        return Err(Error::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "OIDC 未配置",
        ));
    };
    if body.code.trim().is_empty() || body.code_verifier.trim().is_empty() {
        return Err(Error::invalid("请提供授权码和校验串"));
    }
    let id_token = exchange_code(
        body.code.trim(),
        body.code_verifier.trim(),
        &config.redirect_uri,
    )
    .await
    .map_err(|message| Error::new(StatusCode::BAD_GATEWAY, "oidc_error", message))?;
    let identity = verify_id_token(&id_token, body.nonce.as_deref())
        .map_err(|message| Error::new(StatusCode::UNAUTHORIZED, "unauthenticated", message))?;
    oidc_session(&s, identity, request).await
}

async fn oidc_session(
    s: &App,
    identity: OidcIdentity,
    request: Uuid,
) -> Result<([(header::HeaderName, String); 1], Json<Change>)> {
    let mut tx = s.pool.begin().await?;
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT tenant_by_code($1)")
        .bind(&identity.tenant_code)
        .fetch_one(&mut *tx)
        .await?;
    let Some(tenant) = tenant else {
        return Err(Error::unauthenticated());
    };
    scope(&mut tx, tenant).await?;
    lock(&mut tx, tenant).await?;
    let member: Option<Uuid> = sqlx::query_scalar(
        "SELECT m.id FROM memberships m
         JOIN users u ON u.id=m.user_id
         JOIN tenants t ON t.id=m.tenant_id
         WHERE u.username=$1 AND m.active AND t.active",
    )
    .bind(&identity.username)
    .fetch_optional(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO audit_logs(tenant_id,membership_id,actor,action,target,result,request_id)
         VALUES(current_tenant(),$1,left($2,80),'sessions.oidc','',$3,$4)",
    )
    .bind(member)
    .bind(&identity.username)
    .bind(if member.is_some() {
        "success"
    } else {
        "denied"
    })
    .bind(request)
    .execute(&mut *tx)
    .await?;
    let Some(member) = member else {
        tx.commit().await?;
        return Err(Error::unauthenticated());
    };
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    sqlx::query("DELETE FROM sessions WHERE expires_at<=now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO sessions(tenant_id,membership_id,token_hash)
         SELECT current_tenant(),m.id,digest($1,'sha256') FROM memberships m
         JOIN tenants t ON t.id=m.tenant_id WHERE m.id=$2 AND m.active AND t.active
         RETURNING membership_id",
    )
    .bind(&token)
    .bind(member)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(Error::unauthenticated)?;
    tx.commit().await?;
    Ok((
        set_cookie(&token, s.secure),
        Json(Change {
            request_id: request,
        }),
    ))
}

#[utoipa::path(delete,path="/sessions",responses((status=200,body=Change),(status=401)))]
async fn logout(State(s): State<App>, mut auth: Auth) -> Result<impl axum::response::IntoResponse> {
    sqlx::query("DELETE FROM sessions WHERE token_hash=digest($1,'sha256')")
        .bind(&auth.token)
        .execute(&mut *auth.tx)
        .await?;
    Ok((
        set_cookie("", s.secure),
        auth.finish("sessions.logout", "").await?,
    ))
}

#[utoipa::path(get,path="/me",responses((status=200,body=Profile),(status=401)))]
async fn me(auth: Auth) -> Json<Profile> {
    Json(auth.profile)
}

#[utoipa::path(get,path="/access/{key}",responses((status=204),(status=403)))]
async fn access(auth: Auth, Path(key): Path<String>) -> Result<StatusCode> {
    auth.require(&key).await?;
    Ok(StatusCode::NO_CONTENT)
}
