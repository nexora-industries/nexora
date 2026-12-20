//! SSH Git 接入：仅开放 `git-upload-pack` 与 `git-receive-pack` 命令。
//!
//! 认证使用登记在 `repository_ssh_keys` 中的个人公钥。授权按当前仓库角色、
//! 归档状态和引用规则判定，与 HTTPS 入口共用裸仓库、服务端钩子和审计。

use crate::git::{self, RuleSet};
use crate::modules;
use russh::{
    Channel, ChannelId, ChannelMsg, ChannelOpenFailure, ChannelReadHalf,
    keys::{Algorithm, PrivateKey, load_secret_key, ssh_key},
    server::{
        Auth, ChannelOpenHandle, Config, Handle, Msg, PublicKeyOffer, Server as _, Session,
        VerifiedPublicKey,
    },
};
use sqlx::{FromRow, PgPool};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio::sync::OwnedMutexGuard;
use uuid::Uuid;

#[derive(Clone)]
struct GitSshServer {
    pool: PgPool,
    git_root: PathBuf,
}

impl russh::server::Server for GitSshServer {
    type Handler = GitSshHandler;

    fn new_client(&mut self, _peer: Option<std::net::SocketAddr>) -> Self::Handler {
        GitSshHandler {
            pool: self.pool.clone(),
            git_root: self.git_root.clone(),
            fingerprint: None,
        }
    }

    fn handle_session_error(&mut self, error: <Self::Handler as russh::server::Handler>::Error) {
        tracing::error!("ssh session error: {error}");
    }
}

struct GitSshHandler {
    pool: PgPool,
    git_root: PathBuf,
    fingerprint: Option<String>,
}

fn key_fingerprint(key: &ssh_key::PublicKey) -> String {
    key.fingerprint(ssh_key::HashAlg::Sha256).to_string()
}

async fn key_known(pool: &PgPool, fingerprint: &str) -> bool {
    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM repository_ssh_key_members($1))")
        .bind(fingerprint)
        .fetch_one(pool)
        .await
        .unwrap_or(false)
}

impl russh::server::Handler for GitSshHandler {
    type Error = russh::Error;

    async fn auth_publickey_offered(
        &mut self,
        _user: &str,
        offer: PublicKeyOffer<'_>,
    ) -> Result<Auth, Self::Error> {
        let fingerprint = key_fingerprint(offer.public_key);
        if key_known(&self.pool, &fingerprint).await {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        let fingerprint = key_fingerprint(key.public_key);
        if key_known(&self.pool, &fingerprint).await {
            self.fingerprint = Some(fingerprint);
            Ok(Auth::Accept)
        } else {
            Ok(Auth::reject())
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let Some(fingerprint) = self.fingerprint.clone() else {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        };
        let channel_id = channel.id();
        let (read_half, _write_half) = channel.split();
        let handle = session.handle();
        let pool = self.pool.clone();
        let git_root = self.git_root.clone();
        reply.accept().await;
        tokio::spawn(async move {
            run_channel(pool, git_root, fingerprint, channel_id, handle, read_half).await;
        });
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_success(channel);
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(russh::Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_failure(channel);
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_failure(channel);
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        _name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        let _ = session.channel_failure(channel);
        Ok(())
    }
}

pub async fn serve(
    pool: PgPool,
    git_root: PathBuf,
    addr: &str,
    host_key: Option<PathBuf>,
) -> Result<(), String> {
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("无法监听 SSH 地址 {addr}：{e}"))?;
    serve_listener(pool, git_root, listener, host_key).await
}

pub async fn serve_listener(
    pool: PgPool,
    git_root: PathBuf,
    listener: TcpListener,
    host_key: Option<PathBuf>,
) -> Result<(), String> {
    let path = host_key.unwrap_or_else(|| git_root.join(".ssh").join("ssh_host_ed25519_key"));
    let key = load_or_create_host_key(&path)?;
    let config = Arc::new(Config {
        inactivity_timeout: Some(Duration::from_secs(3600)),
        auth_rejection_time: Duration::from_secs(1),
        auth_rejection_time_initial: Some(Duration::from_secs(0)),
        keys: vec![key],
        ..Config::default()
    });
    let mut server = GitSshServer { pool, git_root };
    server
        .run_on_socket(config, &listener)
        .await
        .map_err(|e| format!("SSH 服务异常：{e}"))
}

fn load_or_create_host_key(path: &Path) -> Result<PrivateKey, String> {
    if path.exists() {
        return load_secret_key(path, None).map_err(|e| format!("无法读取 SSH 主机密钥：{e}"));
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建 SSH 主机密钥目录：{e}"))?;
    }
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519)
        .map_err(|e| format!("无法生成 SSH 主机密钥：{e}"))?;
    let openssh = key
        .to_openssh(ssh_key::LineEnding::LF)
        .map_err(|e| format!("无法导出 SSH 主机密钥：{e}"))?;
    std::fs::write(path, openssh.as_bytes()).map_err(|e| format!("无法写入 SSH 主机密钥：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("无法设置 SSH 主机密钥权限：{e}"))?;
    }
    Ok(key)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SshService {
    Upload,
    Receive,
}

impl SshService {
    fn binary(self) -> &'static str {
        match self {
            SshService::Upload => "upload-pack",
            SshService::Receive => "receive-pack",
        }
    }
}

fn split_command(command: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in command.chars() {
        match quote {
            Some(active) => {
                if ch == active {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => {
                if ch == ' ' || ch == '\t' || ch == '\n' || ch == '\r' {
                    if started {
                        tokens.push(std::mem::take(&mut current));
                        started = false;
                    }
                } else if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    started = true;
                } else {
                    current.push(ch);
                    started = true;
                }
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if started {
        tokens.push(current);
    }
    Some(tokens)
}

fn parse_command(command: &str) -> Option<(SshService, String)> {
    let tokens = split_command(command)?;
    match tokens.as_slice() {
        [verb, path] if verb == "git-upload-pack" => Some((SshService::Upload, path.clone())),
        [verb, path] if verb == "git-receive-pack" => Some((SshService::Receive, path.clone())),
        [git, verb, path] if git == "git" && verb == "upload-pack" => {
            Some((SshService::Upload, path.clone()))
        }
        [git, verb, path] if git == "git" && verb == "receive-pack" => {
            Some((SshService::Receive, path.clone()))
        }
        _ => None,
    }
}

fn split_repo_path(raw: &str) -> Option<(String, String, String)> {
    let raw = raw.trim_matches('/');
    if raw.is_empty()
        || raw.contains("..")
        || raw.contains('%')
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_control() || c == ' ')
    {
        return None;
    }
    let raw = raw.strip_suffix(".git").unwrap_or(raw);
    let mut parts = raw.splitn(3, '/');
    let tenant = parts.next()?;
    let namespace = parts.next()?;
    let repo = parts.next()?;
    if tenant.is_empty() || namespace.is_empty() || repo.is_empty() {
        return None;
    }
    Some((tenant.to_owned(), namespace.to_owned(), repo.to_owned()))
}

#[derive(FromRow)]
struct KeyRow {
    key_id: Uuid,
    membership_id: Uuid,
    member_active: bool,
    username: String,
    admin: bool,
}

#[derive(FromRow)]
struct SshRepoRow {
    id: Uuid,
    visibility: String,
    archived: bool,
    mirror_read_only: bool,
    deleted: bool,
    default_branch: String,
    rule_version: i32,
}

struct SshAccess {
    tenant: Uuid,
    repo_id: Uuid,
    archived: bool,
    mirror_read_only: bool,
    default_branch: String,
    rule_version: i32,
    role: Option<String>,
    key_id: Uuid,
    membership_id: Uuid,
    username: String,
    rules: Vec<(String, RuleSet)>,
}

fn internal() -> &'static str {
    "服务暂时不可用，请稍后重试。"
}

async fn resolve_access(
    pool: &PgPool,
    fingerprint: &str,
    tenant_code: &str,
    namespace: &str,
    repo_path: &str,
) -> Result<SshAccess, &'static str> {
    let mut tx = pool.begin().await.map_err(|_| internal())?;
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT tenant_by_code($1)")
        .bind(tenant_code)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| internal())?;
    let Some(tenant) = tenant else {
        return Err("仓库不存在。");
    };
    modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| internal())?;
    let active: Option<bool> = sqlx::query_scalar("SELECT active FROM tenants WHERE id=$1")
        .bind(tenant)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal())?;
    if active != Some(true) {
        return Err("仓库不存在。");
    }
    let key: Option<KeyRow> = sqlx::query_as(
        "SELECT k.id key_id,k.membership_id,m.active member_active,u.username,
           EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id
                  WHERE mr.membership_id=m.id AND r.builtin) admin
         FROM repository_ssh_keys k
         JOIN memberships m ON m.id=k.membership_id AND m.tenant_id=k.tenant_id
         JOIN users u ON u.id=m.user_id
         WHERE k.tenant_id=current_tenant() AND k.fingerprint=$1 AND k.revoked_at IS NULL",
    )
    .bind(fingerprint)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal())?;
    let Some(key) = key else {
        return Err("SSH 公钥无效或已撤销。");
    };
    if !key.member_active {
        return Err("SSH 公钥无效或已撤销。");
    }
    sqlx::query("UPDATE repository_ssh_keys SET last_used_at=now() WHERE id=$1")
        .bind(key.key_id)
        .execute(&mut *tx)
        .await
        .map_err(|_| internal())?;
    let mut repo: Option<SshRepoRow> = sqlx::query_as(
        "SELECT id,visibility,archived,mirror_read_only,(deleted_at IS NOT NULL) deleted,
           default_branch,rule_version
         FROM repositories
         WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
    )
    .bind(namespace)
    .bind(repo_path)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal())?;
    if repo.is_none() {
        let alias: Option<(String, String)> = sqlx::query_as(
            "SELECT r.namespace,r.path FROM repository_path_aliases a
             JOIN repositories r ON r.tenant_id=a.tenant_id AND r.id=a.repository_id
             WHERE a.tenant_id=current_tenant() AND a.namespace=$1 AND a.path=$2
               AND a.expires_at>now() AND r.deleted_at IS NULL",
        )
        .bind(namespace)
        .bind(repo_path)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal())?;
        if let Some((ns, path)) = alias {
            repo = sqlx::query_as(
                "SELECT id,visibility,archived,mirror_read_only,(deleted_at IS NOT NULL) deleted,
                   default_branch,rule_version
                 FROM repositories
                 WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
            )
            .bind(ns)
            .bind(path)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|_| internal())?;
        }
    }
    let Some(repo) = repo else {
        return Err("仓库不存在。");
    };
    if repo.deleted {
        return Err("仓库不存在。");
    }
    let grant: Option<String> = sqlx::query_scalar(
        "SELECT role FROM repository_grants
         WHERE tenant_id=current_tenant() AND repository_id=$1 AND membership_id=$2
           AND (expires_at IS NULL OR expires_at>now())",
    )
    .bind(repo.id)
    .bind(key.membership_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal())?;
    let role = if key.admin {
        Some("admin".to_owned())
    } else {
        grant
    };
    let can_read = role.is_some() || repo.visibility == "tenant" || repo.visibility == "public";
    if !can_read {
        return Err("无权访问该仓库。");
    }
    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT pattern,rules FROM ref_rules
         WHERE tenant_id=current_tenant() AND repository_id=$1 ORDER BY pattern",
    )
    .bind(repo.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| internal())?;
    let rules = rows
        .into_iter()
        .map(|(pattern, value)| {
            (
                pattern,
                serde_json::from_value::<RuleSet>(value).unwrap_or_default(),
            )
        })
        .collect();
    tx.commit().await.map_err(|_| internal())?;
    Ok(SshAccess {
        tenant,
        repo_id: repo.id,
        archived: repo.archived,
        mirror_read_only: repo.mirror_read_only,
        default_branch: repo.default_branch,
        rule_version: repo.rule_version,
        role,
        key_id: key.key_id,
        membership_id: key.membership_id,
        username: key.username,
        rules,
    })
}

struct TempFile {
    path: PathBuf,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

struct Attempt {
    old: String,
    new: String,
    reference: String,
}

fn read_attempts(path: &Path) -> Vec<Attempt> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut attempts = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, ' ');
        let (Some(old), Some(new), Some(reference)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if !git::valid_oid(old) || !git::valid_oid(new) || !git::valid_ref_name(reference) {
            continue;
        }
        attempts.push(Attempt {
            old: old.to_owned(),
            new: new.to_owned(),
            reference: reference.to_owned(),
        });
    }
    attempts
}

fn write_rules(path: &Path, rules: &[(String, RuleSet)]) -> std::io::Result<()> {
    let mut content = String::new();
    for (pattern, rule) in rules {
        content.push_str(&format!(
            "{pattern}\t{}\t{}\t{}\t{}\t{}\n",
            u8::from(rule.require_pr),
            u8::from(rule.block_force),
            u8::from(rule.block_delete),
            u8::from(rule.require_signatures),
            u8::from(rule.linear_history),
        ));
    }
    std::fs::write(path, content)
}

async fn fail(handle: &Handle, channel: ChannelId, message: &str) {
    let _ = handle
        .extended_data(channel, 1, format!("{message}\r\n").into_bytes())
        .await;
    let _ = handle.exit_status_request(channel, 1).await;
    let _ = handle.eof(channel).await;
    let _ = handle.close(channel).await;
}

async fn run_channel(
    pool: PgPool,
    git_root: PathBuf,
    fingerprint: String,
    channel: ChannelId,
    handle: Handle,
    mut read: ChannelReadHalf,
) {
    let command = loop {
        match read.wait().await {
            Some(ChannelMsg::Exec { command, .. }) => break command,
            Some(ChannelMsg::Close) | None => return,
            Some(_) => {}
        }
    };
    let text = String::from_utf8_lossy(&command).trim().to_owned();
    let Some((service, raw_path)) = parse_command(&text) else {
        fail(&handle, channel, "不支持的 SSH 命令，仅开放 Git 传输。").await;
        return;
    };
    let Some((tenant_code, namespace, repo_path)) = split_repo_path(&raw_path) else {
        fail(&handle, channel, "仓库路径不合法。").await;
        return;
    };
    let access =
        match resolve_access(&pool, &fingerprint, &tenant_code, &namespace, &repo_path).await {
            Ok(access) => access,
            Err(message) => {
                fail(&handle, channel, message).await;
                return;
            }
        };
    if service == SshService::Receive {
        if access.archived {
            fail(&handle, channel, "仓库已归档，停止推送。").await;
            return;
        }
        if access.mirror_read_only {
            fail(&handle, channel, "镜像仓库本地只读，停止推送。").await;
            return;
        }
        if access.role.as_deref().map(git::role_rank).unwrap_or(0) < git::role_rank("developer") {
            fail(&handle, channel, "当前 SSH 公钥对应的仓库角色无权推送。").await;
            return;
        }
    }
    let repo_dir = git::repo_git_dir(&git_root, access.tenant, access.repo_id);
    let request_id = Uuid::new_v4();
    let mut _push_guard: Option<OwnedMutexGuard<()>> = None;
    let mut envs: Vec<(String, String)> = Vec::new();
    let mut attempt_path: Option<PathBuf> = None;
    let mut intent_task = None;
    let mut guards: Vec<TempFile> = Vec::new();
    if service == SshService::Receive {
        let lock = git::push_lock(access.repo_id);
        _push_guard = Some(lock.lock_owned().await);
        if git::ensure_pre_receive_hook(&repo_dir).await.is_err() {
            fail(&handle, channel, "服务端无法准备推送校验。").await;
            return;
        }
        let empty = match git::branch_refs(&repo_dir).await {
            Ok(branches) => branches.is_empty(),
            Err(_) => {
                fail(&handle, channel, "服务端无法读取仓库引用。").await;
                return;
            }
        };
        let plans = git_root.join(".plans");
        if std::fs::create_dir_all(&plans).is_err() {
            fail(&handle, channel, "服务端无法准备推送校验。").await;
            return;
        }
        let rules_path = plans.join(format!("{}.rules", Uuid::new_v4()));
        if write_rules(&rules_path, &access.rules).is_err() {
            fail(&handle, channel, "服务端无法准备推送校验。").await;
            return;
        }
        guards.push(TempFile {
            path: rules_path.clone(),
        });
        let attempt = plans.join(format!("{}.attempt", Uuid::new_v4()));
        guards.push(TempFile {
            path: attempt.clone(),
        });
        attempt_path = Some(attempt);
        envs.push((
            "NEXORA_GIT_RULES".to_owned(),
            rules_path.to_string_lossy().into_owned(),
        ));
        envs.push((
            "NEXORA_GIT_EMPTY".to_owned(),
            if empty { "1" } else { "0" }.to_owned(),
        ));
        envs.push((
            "NEXORA_GIT_DEFAULT_BRANCH".to_owned(),
            access.default_branch.clone(),
        ));
        envs.push((
            "NEXORA_GIT_RULES_VERSION".to_owned(),
            access.rule_version.to_string(),
        ));
        envs.push((
            "NEXORA_GIT_ATTEMPT_LOG".to_owned(),
            attempt_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ));
        let attempt = attempt_path.as_ref().expect("attempt path").clone();
        let ack = PathBuf::from(format!("{}.ack", attempt.to_string_lossy()));
        guards.push(TempFile { path: ack.clone() });
        envs.push((
            "NEXORA_GIT_ATTEMPT_ACK".to_owned(),
            ack.to_string_lossy().into_owned(),
        ));
        let intent_pool = pool.clone();
        let tenant = access.tenant;
        let repository_id = access.repo_id;
        let membership_id = access.membership_id;
        let key_id = access.key_id;
        let rule_version = access.rule_version;
        let username = access.username.clone();
        intent_task = Some(tokio::spawn(async move {
            for _ in 0..600 {
                let attempts = read_attempts(&attempt);
                if !attempts.is_empty() {
                    let intents = attempts
                        .iter()
                        .map(|attempt| modules::ref_operation::RefIntent {
                            repository_id,
                            request_id,
                            actor_membership_id: membership_id,
                            credential_kind: "ssh".to_owned(),
                            credential_id: Some(key_id),
                            operation: "push".to_owned(),
                            ref_name: attempt.reference.clone(),
                            old_oid: attempt.old.clone(),
                            new_oid: attempt.new.clone(),
                            detail: serde_json::json!({
                                "transport":"ssh",
                                "rule_version":rule_version,
                                "actor":username,
                            }),
                        })
                        .collect::<Vec<_>>();
                    let ids =
                        modules::ref_operation::persist_intents(&intent_pool, tenant, &intents)
                            .await?;
                    std::fs::write(&ack, b"persisted\n")
                        .map_err(|error| format!("无法确认推送意图：{error}"))?;
                    return Ok(ids);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err("等待 Git 推送命令超时".to_owned())
        }));
        if let Ok(mut tx) = pool.begin().await
            && crate::modules::scope(&mut tx, access.tenant).await.is_ok()
            && let Ok(Some(remaining)) = crate::modules::repository::repository_remaining_quota(
                &mut tx,
                access.repo_id,
                &git_root,
            )
            .await
        {
            envs.push(("NEXORA_GIT_QUOTA_BYTES".to_owned(), remaining.to_string()));
        }
    }
    let mut process = Command::new("git");
    process.arg(service.binary()).arg(&repo_dir);
    process
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("NEXORA_GIT_SERVICE", "ssh");
    for (key, value) in &envs {
        process.env(key, value);
    }
    process
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(_) => {
            fail(&handle, channel, "服务端无法启动 Git 传输。").await;
            return;
        }
    };
    let mut stdin = child.stdin.take();
    let Some(mut stdout) = child.stdout.take() else {
        fail(&handle, channel, "服务端无法启动 Git 传输。").await;
        return;
    };
    let Some(mut stderr) = child.stderr.take() else {
        fail(&handle, channel, "服务端无法启动 Git 传输。").await;
        return;
    };
    let out_handle = handle.clone();
    let out_task = tokio::spawn(async move {
        let mut buffer = vec![0u8; 65536];
        loop {
            match stdout.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if out_handle
                        .data(channel, buffer[..count].to_vec())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });
    let err_handle = handle.clone();
    let err_task = tokio::spawn(async move {
        let mut buffer = vec![0u8; 16384];
        loop {
            match stderr.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    let _ = err_handle
                        .extended_data(channel, 1, buffer[..count].to_vec())
                        .await;
                }
            }
        }
    });
    let mut exit_status = None;
    let mut client_closed = false;
    {
        let mut wait = Box::pin(child.wait());
        loop {
            tokio::select! {
                message = read.wait() => {
                    match message {
                        Some(ChannelMsg::Data { data }) => {
                            if let Some(pipe) = stdin.as_mut()
                                && pipe.write_all(&data).await.is_err()
                            {
                                stdin = None;
                            }
                        }
                        Some(ChannelMsg::Eof) => {
                            stdin = None;
                        }
                        Some(ChannelMsg::Close) | None => {
                            client_closed = true;
                            break;
                        }
                        Some(_) => {}
                    }
                }
                result = &mut wait => {
                    exit_status = result.ok();
                    break;
                }
            }
        }
    }
    drop(stdin);
    if client_closed || exit_status.is_none() {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
    let _ = out_task.await;
    let _ = err_task.await;
    let exit_code = exit_status.and_then(|status| status.code()).unwrap_or(1) as u32;
    if service == SshService::Receive {
        let attempts = attempt_path
            .as_ref()
            .map(|path| read_attempts(path))
            .unwrap_or_default();
        let operation_ids = if let Some(task) = intent_task {
            if attempts.is_empty() {
                task.abort();
                Vec::new()
            } else {
                match task.await {
                    Ok(Ok(ids)) => ids,
                    Ok(Err(error)) => {
                        tracing::error!("persist SSH push intent failed: {error}");
                        Vec::new()
                    }
                    Err(error) => {
                        tracing::error!("SSH push intent task failed: {error}");
                        Vec::new()
                    }
                }
            }
        } else {
            Vec::new()
        };
        let refs_after = git::all_refs(&repo_dir).await.unwrap_or_default();
        let all_applied = !attempts.is_empty()
            && attempts.iter().all(|attempt| {
                refs_after
                    .get(&attempt.reference)
                    .map(String::as_str)
                    .unwrap_or(git::ZERO_OID)
                    == attempt.new
            });
        let success = exit_code == 0 && !client_closed && (attempts.is_empty() || all_applied);
        if !success && !all_applied {
            for attempt in &attempts {
                let actual = refs_after
                    .get(&attempt.reference)
                    .map(String::as_str)
                    .unwrap_or(git::ZERO_OID);
                if actual == attempt.new && actual != attempt.old {
                    if attempt.old == git::ZERO_OID {
                        let _ = git::git_ok(
                            &repo_dir,
                            &["update-ref", "-d", &attempt.reference, &attempt.new],
                        )
                        .await;
                    } else {
                        let _ = git::git_ok(
                            &repo_dir,
                            &["update-ref", &attempt.reference, &attempt.old, &attempt.new],
                        )
                        .await;
                    }
                }
            }
        }
        for operation_id in &operation_ids {
            if let Err(error) = modules::ref_operation::recover_operation(
                &pool,
                access.tenant,
                &git_root,
                *operation_id,
            )
            .await
            {
                tracing::error!("finalize SSH push operation {operation_id} failed: {error}");
            }
        }
        if let Err(error) = modules::audit_result(
            &pool,
            access.tenant,
            access.membership_id,
            "repository.push",
            &access.repo_id.to_string(),
            if success { "success" } else { "denied" },
            request_id,
        )
        .await
        {
            tracing::error!("record SSH push audit failed: {}", error.message());
        }
    }
    let _ = handle.exit_status_request(channel, exit_code).await;
    let _ = handle.eof(channel).await;
    let _ = handle.close(channel).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_commands_only_allow_git_transport() {
        assert_eq!(
            parse_command("git-upload-pack '/atlas/lin/repo.git'"),
            Some((SshService::Upload, "/atlas/lin/repo.git".to_owned()))
        );
        assert_eq!(
            parse_command("git receive-pack atlas/lin/repo.git"),
            Some((SshService::Receive, "atlas/lin/repo.git".to_owned()))
        );
        assert!(parse_command("ls -la").is_none());
        assert!(parse_command("git-upload-pack").is_none());
        assert!(parse_command("git-upload-pack 'a b' extra").is_none());
    }

    #[test]
    fn ssh_paths_require_tenant_namespace_and_repository() {
        assert_eq!(
            split_repo_path("/atlas/engineering/reports-api.git"),
            Some((
                "atlas".to_owned(),
                "engineering".to_owned(),
                "reports-api".to_owned()
            ))
        );
        assert_eq!(
            split_repo_path("atlas/lin/team/reports-api"),
            Some((
                "atlas".to_owned(),
                "lin".to_owned(),
                "team/reports-api".to_owned()
            ))
        );
        assert!(split_repo_path("/atlas/lin").is_none());
        assert!(split_repo_path("/atlas/lin/../secret").is_none());
        assert!(split_repo_path("/atlas/lin/%2e%2e").is_none());
    }
}
