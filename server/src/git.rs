//! 原生 Git 托管：Smart HTTP、裸仓库访问与推送前校验。
//!
//! Git 对象与引用以裸仓库为准。所有路径都由租户和仓库 UUID 生成，用户输入的
//! 访问路径只用于元数据查询，不参与磁盘路径拼接。

use crate::App;
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    response::Response,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::{
    collections::HashMap,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex, OnceLock},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use utoipa::ToSchema;
use uuid::Uuid;

pub(crate) const ZERO_OID: &str = "0000000000000000000000000000000000000000";

const PRE_RECEIVE_HOOK: &str = r#"#!/bin/sh
# NEXORA 管理的服务端钩子。仓库内容不能修改或追加宿主机钩子。
updates="$(mktemp)" || exit 1
attempt_log="${NEXORA_GIT_ATTEMPT_LOG:-}"
cat > "$updates"
if [ -n "$attempt_log" ]; then
  cat "$updates" > "${attempt_log}.tmp" 2>/dev/null \
    && mv "${attempt_log}.tmp" "$attempt_log" 2>/dev/null || true
fi
is_zero() { case "$1" in *[!0]*) return 1;; *) return 0;; esac; }
reject() { echo "$1" >&2; rm -f "$updates"; exit 1; }
wait_for_intent_ack() {
  ack="${NEXORA_GIT_ATTEMPT_ACK:-}"
  [ -n "$ack" ] || return 0
  waited=0
  while [ ! -f "$ack" ]; do
    waited=$((waited + 1))
    [ "$waited" -lt 600 ] || reject "服务端未能保存推送意图，已拒绝本次写入。"
    sleep 0.05
  done
}
if [ -n "${NEXORA_GIT_RUNTIME_CHECK:-}" ]; then
  "$NEXORA_GIT_RUNTIME_CHECK" git-runtime-pre-receive < "$updates" \
    || reject "智能体提交未通过运行时校验。"
fi
if [ -n "${NEXORA_GIT_QUOTA_BYTES:-}" ]; then
  quota_kb=$((NEXORA_GIT_QUOTA_BYTES / 1024))
  used_kb="$(du -sk . 2>/dev/null | awk '{print $1}')"
  if [ -n "$used_kb" ] && [ "$used_kb" -gt "$quota_kb" ]; then
    reject "仓库容量配额不足，无法完成推送。"
  fi
fi
if [ -n "${NEXORA_GIT_PUSH_PLAN:-}" ]; then
  plan="$NEXORA_GIT_PUSH_PLAN"
  [ -f "$plan" ] || reject "服务端未完成推送校验，已拒绝本次写入。"
  while read -r old new ref; do
    line="$(awk -v o="$old" -v n="$new" -v r="$ref" '$1==o && $2==n && $3==r {print; exit}' "$plan")"
    [ -n "$line" ] || reject "推送内容与服务端校验结果不一致：$ref"
    set -- $line
    force_block="$4"
    delete_block="$5"
    require_signatures="$6"
    linear_history="$7"
    if is_zero "$new" && [ "$delete_block" = "1" ]; then
      reject "引用 $ref 受保护，禁止删除。"
    fi
    if ! is_zero "$old" && ! is_zero "$new" && [ "$force_block" = "1" ]; then
      git merge-base --is-ancestor "$old" "$new" >/dev/null 2>&1 \
        || reject "引用 $ref 受保护，禁止强制推送或改写历史。"
    fi
    case "$ref" in
      refs/heads/*)
        short="${ref#refs/heads/}"
        if ! is_zero "$new" && [ "$linear_history" = "1" ]; then
          if is_zero "$old"; then
            merges="$(git rev-list --merges "$new" 2>/dev/null || true)"
          else
            merges="$(git rev-list --merges "$old..$new" 2>/dev/null || true)"
          fi
          [ -n "$merges" ] && reject "分支 $short 要求线性历史，禁止推送合并提交。"
        fi
        if ! is_zero "$new" && [ "$require_signatures" = "1" ]; then
          if is_zero "$old"; then
            commits="$(git rev-list "$new" 2>/dev/null || true)"
          else
            commits="$(git rev-list "$old..$new" 2>/dev/null || true)"
          fi
          for commit in $commits; do
            git verify-commit "$commit" >/dev/null 2>&1 \
              || reject "分支 $short 要求签名提交。"
          done
        fi
        ;;
    esac
  done < "$updates"
  wait_for_intent_ack
  rm -f "$updates"
  exit 0
fi
rules="${NEXORA_GIT_RULES:-}"
[ -f "$rules" ] || reject "服务端未完成推送校验，已拒绝本次写入。"
empty="${NEXORA_GIT_EMPTY:-0}"
default_branch="${NEXORA_GIT_DEFAULT_BRANCH:-main}"
while read -r old new ref; do
  case "$ref" in
    refs/heads/*) short="${ref#refs/heads/}"; kind=branch;;
    refs/tags/*) short="${ref#refs/tags/}"; kind=tag;;
    *) reject "仅支持推送分支和标签：$ref";;
  esac
  require_pr=0
  force_block=0
  delete_block=0
  require_signatures=0
  linear_history=0
  while IFS="$(printf '\t')" read -r pattern rp bf bd rs rl; do
    [ -n "$pattern" ] || continue
    matched=0
    case "$pattern" in
      refs/*) case "$ref" in $pattern) matched=1;; esac;;
      *) case "$short" in $pattern) matched=1;; esac;;
    esac
    if [ "$matched" = 1 ]; then
      [ "$rp" = "1" ] && require_pr=1
      [ "$bf" = "1" ] && force_block=1
      [ "$bd" = "1" ] && delete_block=1
      [ "$rs" = "1" ] && require_signatures=1
      [ "$rl" = "1" ] && linear_history=1
    fi
  done < "$rules"
  if [ "$kind" = "branch" ]; then
    if [ "$empty" = "1" ] && is_zero "$old"; then
      if [ "$short" = "$default_branch" ]; then
        is_zero "$new" && reject "分支 $short 受保护，禁止删除。"
        continue
      fi
      reject "空仓库请先创建默认分支 $default_branch。"
    fi
    [ "$require_pr" = "1" ] && reject "分支 $short 受保护，请通过合并请求提交变更。"
    is_zero "$new" && [ "$delete_block" = "1" ] && reject "分支 $short 受保护，禁止删除。"
    if ! is_zero "$old" && ! is_zero "$new" && [ "$force_block" = "1" ]; then
      git merge-base --is-ancestor "$old" "$new" >/dev/null 2>&1 \
        || reject "分支 $short 受保护，禁止强制推送或改写历史。"
    fi
    if ! is_zero "$new" && [ "$linear_history" = "1" ]; then
      if is_zero "$old"; then
        merges="$(git rev-list --merges "$new" 2>/dev/null || true)"
      else
        merges="$(git rev-list --merges "$old..$new" 2>/dev/null || true)"
      fi
      [ -n "$merges" ] && reject "分支 $short 要求线性历史，禁止推送合并提交。"
    fi
    if ! is_zero "$new" && [ "$require_signatures" = "1" ]; then
      if is_zero "$old"; then
        commits="$(git rev-list "$new" 2>/dev/null || true)"
      else
        commits="$(git rev-list "$old..$new" 2>/dev/null || true)"
      fi
      for commit in $commits; do
        git verify-commit "$commit" >/dev/null 2>&1 \
          || reject "分支 $short 要求签名提交。"
      done
    fi
  else
    is_zero "$new" && [ "$delete_block" = "1" ] && reject "标签 $short 受保护，禁止删除。"
    if ! is_zero "$old" && ! is_zero "$new" && [ "$force_block" = "1" ]; then
      reject "标签 $short 受保护，禁止移动。"
    fi
  fi
done < "$updates"
wait_for_intent_ack
rm -f "$updates"
exit 0
"#;

/// 分支与标签规则的统一形态，存储于 `ref_rules.rules`。
#[derive(Debug, Clone, Default, Serialize, Deserialize, ToSchema)]
pub(crate) struct RuleSet {
    #[serde(default)]
    pub require_pr: bool,
    #[serde(default)]
    pub block_force: bool,
    #[serde(default)]
    pub block_delete: bool,
    #[serde(default)]
    pub required_approvals: i32,
    #[serde(default)]
    pub require_codeowners: bool,
    #[serde(default)]
    pub required_checks: Vec<String>,
    #[serde(default)]
    pub require_signatures: bool,
    #[serde(default)]
    pub linear_history: bool,
    #[serde(default)]
    pub require_discussion_resolution: bool,
    #[serde(default)]
    pub allowed_merge_methods: Vec<String>,
}

impl RuleSet {
    pub(crate) fn protect_main() -> Self {
        Self {
            require_pr: true,
            block_force: true,
            block_delete: true,
            ..Self::default()
        }
    }
    fn merge(&mut self, other: &RuleSet) {
        self.require_pr |= other.require_pr;
        self.block_force |= other.block_force;
        self.block_delete |= other.block_delete;
        self.required_approvals = self.required_approvals.max(other.required_approvals);
        self.require_codeowners |= other.require_codeowners;
        for check in &other.required_checks {
            if !self.required_checks.contains(check) {
                self.required_checks.push(check.clone());
            }
        }
        self.require_signatures |= other.require_signatures;
        self.linear_history |= other.linear_history;
        self.require_discussion_resolution |= other.require_discussion_resolution;
    }
}

/// 规则匹配：`refs/` 开头的模式匹配完整引用名，否则匹配分支或标签短名。
pub(crate) fn rule_applies(pattern: &str, reference: &str) -> bool {
    if pattern.starts_with("refs/") {
        return glob_match(pattern, reference);
    }
    let short = reference
        .strip_prefix("refs/heads/")
        .or_else(|| reference.strip_prefix("refs/tags/"))
        .unwrap_or(reference);
    glob_match(pattern, short)
}

pub(crate) fn effective_rules(rules: &[(String, RuleSet)], reference: &str) -> RuleSet {
    let mut effective = RuleSet::default();
    for (pattern, rule) in rules {
        if rule_applies(pattern, reference) {
            effective.merge(rule);
        }
    }
    effective
}

pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut dp = vec![false; t.len() + 1];
    dp[0] = true;
    for &pc in &p {
        let mut next = vec![false; t.len() + 1];
        if pc == '*' {
            let mut seen = false;
            for j in 0..=t.len() {
                if dp[j] {
                    seen = true;
                }
                next[j] = seen;
            }
        } else {
            for j in 0..t.len() {
                if dp[j] && (pc == '?' || pc == t[j]) {
                    next[j + 1] = true;
                }
            }
        }
        dp = next;
    }
    dp[t.len()]
}

pub(crate) fn valid_branch_name(name: &str) -> bool {
    if name.is_empty()
        || name.chars().count() > 200
        || name == "@"
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.starts_with('.')
        || name.ends_with('.')
        || name.contains("..")
        || name.contains("@{")
        || name.contains("//")
        || name.contains('\\')
    {
        return false;
    }
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, ' ' | '~' | '^' | ':' | '?' | '*' | '[' | ']'))
    {
        return false;
    }
    !name
        .split('/')
        .any(|segment| segment.is_empty() || segment.starts_with('.') || segment.ends_with(".lock"))
}

pub(crate) fn valid_ref_name(reference: &str) -> bool {
    if let Some(branch) = reference.strip_prefix("refs/heads/") {
        valid_branch_name(branch)
    } else if let Some(tag) = reference.strip_prefix("refs/tags/") {
        valid_branch_name(tag)
    } else {
        false
    }
}

pub(crate) fn role_rank(role: &str) -> u8 {
    match role {
        "reader" => 1,
        "collaborator" => 2,
        "developer" => 3,
        "maintainer" => 4,
        "admin" => 5,
        _ => 0,
    }
}

pub(crate) fn repo_git_dir(root: &Path, tenant: Uuid, repo: Uuid) -> PathBuf {
    root.join(tenant.to_string()).join(format!("{repo}.git"))
}

/// 在后台线程执行一个 git 命令，避免阻塞异步运行时。
pub(crate) async fn git(
    dir: &Path,
    args: &[&str],
    input: Option<Vec<u8>>,
    envs: &[(&str, &str)],
) -> Result<Output, String> {
    let dir = dir.to_path_buf();
    let args: Vec<String> = args.iter().map(|value| (*value).to_owned()).collect();
    let envs: Vec<(String, String)> = envs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    tokio::task::spawn_blocking(move || {
        let mut command = Command::new("git");
        command.arg("-C").arg(&dir);
        command.args(&args);
        command.env("GIT_TERMINAL_PROMPT", "0");
        command.env("GIT_CONFIG_NOSYSTEM", "1");
        command.env("GIT_CONFIG_GLOBAL", "/dev/null");
        for (key, value) in &envs {
            command.env(key, value);
        }
        command.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stdout(Stdio::piped());
        command.stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|e| format!("无法启动 git：{e}"))?;
        if let Some(data) = input
            && let Some(mut stdin) = child.stdin.take()
        {
            stdin
                .write_all(&data)
                .map_err(|e| format!("无法写入 git 输入：{e}"))?;
        }
        child
            .wait_with_output()
            .map_err(|e| format!("git 执行失败：{e}"))
    })
    .await
    .map_err(|e| format!("git 任务失败：{e}"))?
}

fn git_error(output: &Output) -> String {
    let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    if message.is_empty() {
        "git 命令失败".to_owned()
    } else {
        message
    }
}

pub(crate) async fn git_ok(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = git(dir, args, None, &[]).await?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(git_error(&output))
    }
}

pub(crate) async fn git_text(dir: &Path, args: &[&str]) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&git_ok(dir, args).await?)
        .trim()
        .to_owned())
}

pub(crate) async fn git_maybe(dir: &Path, args: &[&str]) -> Result<Option<Vec<u8>>, String> {
    let output = git(dir, args, None, &[]).await?;
    if output.status.success() {
        Ok(Some(output.stdout))
    } else {
        Ok(None)
    }
}

async fn git_ok_input(dir: &Path, args: &[&str], input: Vec<u8>) -> Result<Vec<u8>, String> {
    let output = git(dir, args, Some(input), &[]).await?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(git_error(&output))
    }
}

pub(crate) async fn git_ok_env(
    dir: &Path,
    args: &[&str],
    envs: &[(&str, &str)],
) -> Result<Vec<u8>, String> {
    let output = git(dir, args, None, envs).await?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(git_error(&output))
    }
}

fn write_pre_receive_hook(dir: &Path) -> Result<(), String> {
    let hooks = dir.join("hooks");
    std::fs::create_dir_all(&hooks).map_err(|e| format!("无法创建钩子目录：{e}"))?;
    let path = hooks.join("pre-receive");
    std::fs::write(&path, PRE_RECEIVE_HOOK).map_err(|e| format!("无法写入服务端钩子：{e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("无法设置钩子权限：{e}"))?;
    }
    Ok(())
}

/// 创建裸仓库并写入受控钩子；可选在默认分支生成首个提交。
pub(crate) struct BareInit<'a> {
    pub default_branch: &'a str,
    pub files: &'a [(String, Vec<u8>)],
    pub author_name: &'a str,
    pub author_email: &'a str,
    pub message: &'a str,
}

pub(crate) async fn create_bare(
    root: &Path,
    tenant: Uuid,
    repo: Uuid,
    init: BareInit<'_>,
) -> Result<(PathBuf, Option<String>), String> {
    let BareInit {
        default_branch,
        files,
        author_name,
        author_email,
        message,
    } = init;
    if !valid_branch_name(default_branch) {
        return Err("默认分支名称不合法".to_owned());
    }
    let tenant_dir = root.join(tenant.to_string());
    std::fs::create_dir_all(&tenant_dir).map_err(|e| format!("无法创建仓库存储目录：{e}"))?;
    let dir = tenant_dir.join(format!("{repo}.git"));
    let name = format!("{repo}.git");
    let output = git(
        &tenant_dir,
        &["init", "--bare", "--initial-branch", default_branch, &name],
        None,
        &[],
    )
    .await?;
    if !output.status.success() {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(git_error(&output));
    }
    let result = async {
        for (key, value) in [
            ("receive.fsckObjects", "true"),
            ("receive.denyNonFastForwards", "false"),
            ("receive.denyDeletes", "false"),
            ("core.logAllRefUpdates", "false"),
        ] {
            git_ok(&dir, &["config", key, value]).await?;
        }
        write_pre_receive_hook(&dir)?;
        let mut initial_commit = None;
        if !files.is_empty() {
            let mut tree = Vec::new();
            for (path, content) in files {
                if path.contains('/') || path == "." || path == ".." {
                    return Err("初始文件只能位于仓库根目录".to_owned());
                }
                let oid = String::from_utf8(
                    git_ok_input(&dir, &["hash-object", "-w", "--stdin"], content.clone()).await?,
                )
                .map_err(|_| "无法解析对象标识".to_owned())?
                .trim()
                .to_owned();
                tree.extend_from_slice(format!("100644 blob {oid}\t{path}\n").as_bytes());
            }
            let tree_oid = String::from_utf8(git_ok_input(&dir, &["mktree"], tree).await?)
                .map_err(|_| "无法解析树对象".to_owned())?
                .trim()
                .to_owned();
            let commit = String::from_utf8(
                git_ok_env(
                    &dir,
                    &["commit-tree", &tree_oid, "-m", message],
                    &[
                        ("GIT_AUTHOR_NAME", author_name),
                        ("GIT_AUTHOR_EMAIL", author_email),
                        ("GIT_COMMITTER_NAME", author_name),
                        ("GIT_COMMITTER_EMAIL", author_email),
                    ],
                )
                .await?,
            )
            .map_err(|_| "无法解析提交标识".to_owned())?
            .trim()
            .to_owned();
            // The caller persists a ref intent before publishing this commit to
            // the business branch. Keeping it unreferenced here also avoids a
            // partially initialized repository becoming visible too early.
            initial_commit = Some(commit);
        }
        Ok::<Option<String>, String>(initial_commit)
    }
    .await;
    let initial_commit = match result {
        Ok(commit) => commit,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(error);
        }
    };
    Ok((dir, initial_commit))
}

pub(crate) async fn ensure_pre_receive_hook(dir: &Path) -> Result<(), String> {
    write_pre_receive_hook(dir)
}

pub(crate) async fn branch_refs(dir: &Path) -> Result<Vec<String>, String> {
    let text = git_text(dir, &["for-each-ref", "--format=%(refname)", "refs/heads"]).await?;
    Ok(text
        .lines()
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

pub(crate) async fn all_refs(dir: &Path) -> Result<HashMap<String, String>, String> {
    let text = git_text(dir, &["for-each-ref", "--format=%(refname) %(objectname)"]).await?;
    let mut refs = HashMap::new();
    for line in text.lines() {
        if let Some((name, oid)) = line.split_once(' ') {
            refs.insert(name.to_owned(), oid.to_owned());
        }
    }
    Ok(refs)
}

pub(crate) async fn resolve_commit(dir: &Path, rev: &str) -> Result<String, String> {
    if rev.is_empty() || rev.starts_with('-') {
        return Err("引用或提交不存在".to_owned());
    }
    let spec = format!("{rev}^{{commit}}");
    match git_maybe(dir, &["rev-parse", "--verify", "--quiet", &spec]).await? {
        Some(bytes) => {
            let oid = String::from_utf8_lossy(&bytes).trim().to_owned();
            if oid.is_empty() {
                Err("引用或提交不存在".to_owned())
            } else {
                Ok(oid)
            }
        }
        None => Err("引用或提交不存在".to_owned()),
    }
}

pub(crate) fn valid_oid(value: &str) -> bool {
    (value.len() == 40 || value.len() == 64) && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn internal_error() -> Response {
    text_response(
        StatusCode::INTERNAL_SERVER_ERROR,
        "服务暂时不可用，请稍后重试",
    )
}

fn text_response(status: StatusCode, message: &str) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from(message.to_owned()))
        .unwrap()
}

fn unauthorized() -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(header::WWW_AUTHENTICATE, "Basic realm=\"NEXORA Git\"")
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Body::from("需要有效的访问令牌。"))
        .unwrap()
}

#[derive(FromRow)]
pub(crate) struct TokenRow {
    pub(crate) id: Uuid,
    pub(crate) membership_id: Uuid,
    pub(crate) scopes: Vec<String>,
    pub(crate) repository_ids: Option<Vec<Uuid>>,
    pub(crate) kind: String,
    pub(crate) run_id: Option<Uuid>,
    pub(crate) attempt_no: Option<i32>,
    pub(crate) repository_grants: serde_json::Value,
    pub(crate) revoked: bool,
    pub(crate) expired: bool,
    pub(crate) member_active: bool,
    pub(crate) tenant_active: bool,
    pub(crate) username: String,
    pub(crate) admin: bool,
}

#[derive(FromRow)]
pub(crate) struct RepoMeta {
    pub(crate) id: Uuid,
    pub(crate) visibility: String,
    pub(crate) archived: bool,
    pub(crate) mirror_read_only: bool,
    pub(crate) deleted: bool,
    pub(crate) default_branch: String,
    pub(crate) rule_version: i32,
}

pub(crate) struct Resolved {
    pub(crate) tenant: Uuid,
    pub(crate) repo: RepoMeta,
    pub(crate) token: Option<TokenRow>,
    pub(crate) access: Option<String>,
    pub(crate) username: String,
    pub(crate) rules: Vec<(String, RuleSet)>,
}

#[derive(Clone, Debug)]
struct PushCommand {
    old: String,
    new: String,
    reference: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ServiceKind {
    Upload,
    Receive,
}

fn runtime_repo_grant(token: &TokenRow, repository_id: Uuid) -> Option<&serde_json::Value> {
    (token.kind == "runtime")
        .then(|| token.repository_grants.as_array())
        .flatten()
        .and_then(|grants| {
            grants.iter().find(|grant| {
                grant
                    .get("repository_id")
                    .and_then(serde_json::Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                    == Some(repository_id)
            })
        })
}

fn basic_token(headers: &HeaderMap) -> Result<Option<String>, ()> {
    let Some(value) = headers.get(header::AUTHORIZATION) else {
        return Ok(None);
    };
    let text = value.to_str().map_err(|_| ())?;
    let value = text
        .strip_prefix("Basic ")
        .or_else(|| text.strip_prefix("basic "))
        .ok_or(())?;
    let decoded = STANDARD.decode(value.trim()).map_err(|_| ())?;
    let text = String::from_utf8(decoded).map_err(|_| ())?;
    let (username, password) = text.split_once(':').ok_or(())?;
    if password.is_empty() {
        if username.is_empty() {
            return Err(());
        }
        Ok(Some(username.to_owned()))
    } else {
        Ok(Some(password.to_owned()))
    }
}

pub(crate) async fn resolve_access(
    app: &App,
    tenant_code: &str,
    namespace: &str,
    repo_path: &str,
    headers: &HeaderMap,
) -> Result<Resolved, Response> {
    let mut tx = app.pool().begin().await.map_err(|_| internal_error())?;
    let tenant: Option<Uuid> = sqlx::query_scalar("SELECT tenant_by_code($1)")
        .bind(tenant_code)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
    let Some(tenant) = tenant else {
        return Err(text_response(StatusCode::NOT_FOUND, "仓库不存在。"));
    };
    crate::modules::scope(&mut tx, tenant)
        .await
        .map_err(|_| internal_error())?;
    let tenant_active: Option<bool> = sqlx::query_scalar("SELECT active FROM tenants WHERE id=$1")
        .bind(tenant)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
    if tenant_active != Some(true) {
        return Err(text_response(StatusCode::NOT_FOUND, "仓库不存在。"));
    }
    let token_value = basic_token(headers).map_err(|_| unauthorized())?;
    let token = if let Some(token_value) = token_value {
        let hash = Sha256::digest(token_value.as_bytes());
        let row: Option<TokenRow> = sqlx::query_as(
            "SELECT t.id,t.membership_id,t.scopes,t.repository_ids,
               t.kind,t.run_id,t.attempt_no,t.repository_grants,
               (t.revoked_at IS NOT NULL) revoked,
               (t.expires_at IS NOT NULL AND t.expires_at<=now()) expired,
               m.active member_active,u.username,
               EXISTS(SELECT FROM membership_roles mr JOIN roles r ON r.id=mr.role_id
                      WHERE mr.membership_id=m.id AND r.builtin) admin,
               (SELECT active FROM tenants WHERE id=current_tenant()) tenant_active
             FROM repository_tokens t JOIN memberships m ON m.id=t.membership_id
             JOIN users u ON u.id=m.user_id
             WHERE t.tenant_id=current_tenant() AND t.token_hash=$1",
        )
        .bind(hash.as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
        let Some(row) = row else {
            return Err(unauthorized());
        };
        if row.revoked || row.expired || !row.member_active || !row.tenant_active {
            return Err(unauthorized());
        }
        sqlx::query("UPDATE repository_tokens SET last_used_at=now() WHERE id=$1")
            .bind(row.id)
            .execute(&mut *tx)
            .await
            .map_err(|_| internal_error())?;
        Some(row)
    } else {
        None
    };
    let mut repo: Option<RepoMeta> = sqlx::query_as(
        "SELECT id,visibility,archived,mirror_read_only,(deleted_at IS NOT NULL) deleted,
           default_branch,rule_version
         FROM repositories
         WHERE tenant_id=current_tenant() AND namespace=$1 AND path=$2",
    )
    .bind(namespace)
    .bind(repo_path)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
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
        .map_err(|_| internal_error())?;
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
            .map_err(|_| internal_error())?;
        }
    }
    let Some(repo) = repo else {
        return Err(text_response(StatusCode::NOT_FOUND, "仓库不存在。"));
    };
    if repo.deleted {
        return Err(text_response(StatusCode::NOT_FOUND, "仓库不存在。"));
    }
    if let Some(token) = &token
        && let Some(ids) = &token.repository_ids
        && !ids.contains(&repo.id)
    {
        return Err(text_response(
            StatusCode::FORBIDDEN,
            "访问令牌不适用于该仓库。",
        ));
    }
    if let Some(token) = &token
        && token.kind == "runtime"
    {
        if runtime_repo_grant(token, repo.id).is_none() {
            return Err(text_response(
                StatusCode::FORBIDDEN,
                "运行时令牌不适用于该仓库。",
            ));
        }
        let active: bool = sqlx::query_scalar(
            "SELECT EXISTS(
               SELECT 1 FROM agent_runtime_runs r
               JOIN agent_runtime_attempts a ON a.run_id=r.id AND a.attempt_no=$2
               JOIN agent_runtime_threads th ON th.id=r.thread_id
               WHERE r.id=$1 AND r.status='running' AND NOT r.cancel_requested
                 AND r.attempt=$2 AND a.state IN ('starting','running')
                 AND (a.lease_expires_at IS NULL OR a.lease_expires_at>now())
                 AND CASE th.origin_kind
                   WHEN 'workflow_task' THEN EXISTS(
                     SELECT 1 FROM tasks t WHERE t.id=th.origin_id AND t.status='pending'
                       AND t.assignee_membership_id IS NULL
                       AND t.version=(r.input_versions->>'task_version')::integer)
                   WHEN 'task_delegation' THEN EXISTS(
                     SELECT 1 FROM task_delegations d JOIN tasks t ON t.id=d.task_id
                     WHERE d.id=th.origin_id AND d.status IN ('queued','running','waiting_action')
                       AND t.status IN ('pending','claimed') AND t.version=d.expected_task_version)
                   ELSE false END)",
        )
        .bind(token.run_id)
        .bind(token.attempt_no)
        .fetch_one(&mut *tx)
        .await
        .map_err(|_| internal_error())?;
        if !active {
            return Err(text_response(
                StatusCode::FORBIDDEN,
                "智能体运行或任务版本已失效，停止仓库访问。",
            ));
        }
    }
    let grant: Option<String> = if let Some(token) = &token {
        sqlx::query_scalar(
            "SELECT role FROM repository_grants
             WHERE tenant_id=current_tenant() AND repository_id=$1 AND membership_id=$2
               AND (expires_at IS NULL OR expires_at>now())",
        )
        .bind(repo.id)
        .bind(token.membership_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|_| internal_error())?
    } else {
        None
    };
    let admin = token.as_ref().is_some_and(|token| token.admin);
    let access = if admin {
        Some("admin".to_owned())
    } else {
        grant
    };
    let can_read = access.is_some()
        || repo.visibility == "public"
        || (repo.visibility == "tenant" && token.is_some());
    if !can_read {
        return Err(if token.is_some() {
            text_response(StatusCode::FORBIDDEN, "无权访问该仓库。")
        } else {
            unauthorized()
        });
    }
    let rows: Vec<(String, serde_json::Value)> = sqlx::query_as(
        "SELECT pattern,rules FROM ref_rules
         WHERE tenant_id=current_tenant() AND repository_id=$1",
    )
    .bind(repo.id)
    .fetch_all(&mut *tx)
    .await
    .map_err(|_| internal_error())?;
    let rules = rows
        .into_iter()
        .map(|(pattern, value)| {
            (
                pattern,
                serde_json::from_value::<RuleSet>(value).unwrap_or_default(),
            )
        })
        .collect();
    let username = token
        .as_ref()
        .map(|token| token.username.clone())
        .unwrap_or_else(|| "anonymous".to_owned());
    tx.commit().await.map_err(|_| internal_error())?;
    Ok(Resolved {
        tenant,
        repo,
        token,
        access,
        username,
        rules,
    })
}

fn parse_push_commands(body: &[u8]) -> Option<Vec<PushCommand>> {
    let mut position = 0usize;
    let mut first = true;
    let mut commands = Vec::new();
    loop {
        if position + 4 > body.len() {
            return None;
        }
        let length_text = std::str::from_utf8(&body[position..position + 4]).ok()?;
        let length = usize::from_str_radix(length_text, 16).ok()?;
        position += 4;
        if length == 0 {
            break;
        }
        if length < 4 || position + length - 4 > body.len() {
            return None;
        }
        let mut line = &body[position..position + length - 4];
        position += length - 4;
        if first {
            if let Some(index) = line.iter().position(|byte| *byte == 0) {
                line = &line[..index];
            }
            first = false;
        }
        let text = std::str::from_utf8(line).ok()?.trim_end_matches('\n');
        let mut parts = text.splitn(3, ' ');
        let old = parts.next()?.to_owned();
        let new = parts.next()?.to_owned();
        let reference = parts.next()?.to_owned();
        if !valid_oid(&old) || !valid_oid(&new) || !valid_ref_name(&reference) {
            return None;
        }
        commands.push(PushCommand {
            old,
            new,
            reference,
        });
    }
    if commands.is_empty() {
        None
    } else {
        Some(commands)
    }
}

async fn enforce_runtime_grant(
    repo_dir: &Path,
    run_id: Uuid,
    grant: &serde_json::Value,
    commands: &[PushCommand],
) -> Result<(), String> {
    if grant.get("access").and_then(serde_json::Value::as_str) != Some("write") {
        return Err("该仓库仅授权智能体只读访问。".into());
    }
    let allowed_ref = grant
        .get("allowed_ref")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "运行时写令牌缺少工作分支限制。".to_owned())?;
    let mut trailers = vec![format!("Nexora-Run-Id: {run_id}")];
    for (key, label) in [
        ("agent_id", "Nexora-Agent-Id"),
        ("agent_version", "Nexora-Agent-Version"),
        ("task_id", "Nexora-Task-Id"),
    ] {
        let value = grant.get(key).and_then(|value| match value {
            serde_json::Value::String(value) => Some(value.clone()),
            serde_json::Value::Number(value) => Some(value.to_string()),
            _ => None,
        });
        if let Some(value) = value {
            trailers.push(format!("{label}: {value}"));
        }
    }
    for command in commands {
        if command.reference != allowed_ref {
            return Err("运行时写令牌只能推送授权工作分支。".into());
        }
        if command.new == ZERO_OID {
            return Err("运行时写令牌禁止删除分支。".into());
        }
        let base = if command.old == ZERO_OID {
            grant
                .get("base_commit")
                .and_then(serde_json::Value::as_str)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| "空仓库不能由运行时写令牌初始化，请先建立基线。".to_owned())?
        } else {
            command.old.as_str()
        };
        if git_maybe(
            repo_dir,
            &["merge-base", "--is-ancestor", base, &command.new],
        )
        .await
        .map_err(|_| "无法校验智能体推送历史。".to_owned())?
        .is_none()
        {
            return Err("运行时写令牌只允许基于固定基线的快进推送。".into());
        }
        let range = format!("{base}..{}", command.new);
        let commits = git_text(repo_dir, &["rev-list", "--reverse", &range])
            .await
            .map_err(|_| "无法读取智能体提交。".to_owned())?;
        for commit in commits.lines().filter(|value| !value.is_empty()) {
            let message = git_text(repo_dir, &["show", "-s", "--format=%B", commit])
                .await
                .map_err(|_| "无法读取智能体提交说明。".to_owned())?;
            if trailers
                .iter()
                .any(|trailer| !message.lines().any(|line| line.trim() == trailer))
            {
                return Err(
                    "智能体提交缺少本 Run 的审计 trailers，请使用运行时配置的 Git 提交钩子。"
                        .into(),
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
async fn enforce_runtime_push(
    repo_dir: &Path,
    token: &TokenRow,
    repository_id: Uuid,
    commands: &[PushCommand],
) -> Result<(), String> {
    if token.kind != "runtime" {
        return Ok(());
    }
    let grant = runtime_repo_grant(token, repository_id)
        .ok_or_else(|| "运行时令牌不适用于该仓库。".to_owned())?;
    let run_id = token
        .run_id
        .ok_or_else(|| "运行时写令牌缺少 Run 标识。".to_owned())?;
    enforce_runtime_grant(repo_dir, run_id, grant, commands).await
}

/// Entry point invoked by the managed pre-receive hook. Git has unpacked the
/// incoming objects into its quarantine at this point, so new commits can be
/// inspected without making them reachable from the repository's refs.
pub async fn runtime_pre_receive_from_env() -> Result<(), String> {
    let repository_id = std::env::var("NEXORA_GIT_RUNTIME_REPOSITORY")
        .ok()
        .and_then(|value| Uuid::parse_str(&value).ok())
        .ok_or_else(|| "运行时推送校验缺少仓库标识。".to_owned())?;
    let run_id = std::env::var("NEXORA_GIT_RUNTIME_RUN")
        .ok()
        .and_then(|value| Uuid::parse_str(&value).ok())
        .ok_or_else(|| "运行时推送校验缺少 Run 标识。".to_owned())?;
    let grant: serde_json::Value = serde_json::from_str(
        &std::env::var("NEXORA_GIT_RUNTIME_GRANT")
            .map_err(|_| "运行时推送校验缺少仓库授权。".to_owned())?,
    )
    .map_err(|_| "运行时推送授权格式无效。".to_owned())?;
    if grant
        .get("repository_id")
        .and_then(serde_json::Value::as_str)
        .and_then(|value| Uuid::parse_str(value).ok())
        != Some(repository_id)
    {
        return Err("运行时推送授权与仓库不匹配。".into());
    }
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|error| format!("无法读取运行时推送：{error}"))?;
    let commands = input
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let mut parts = line.split_whitespace();
            let command = PushCommand {
                old: parts.next().unwrap_or_default().to_owned(),
                new: parts.next().unwrap_or_default().to_owned(),
                reference: parts.next().unwrap_or_default().to_owned(),
            };
            (parts.next().is_none()
                && valid_oid(&command.old)
                && valid_oid(&command.new)
                && valid_ref_name(&command.reference))
            .then_some(command)
        })
        .collect::<Option<Vec<_>>>()
        .filter(|commands| !commands.is_empty())
        .ok_or_else(|| "运行时推送引用格式无效。".to_owned())?;
    // The hook runs with the bare repository as its working directory. Git's
    // quarantine environment is inherited by all of these read-only commands.
    let repo_dir = std::env::current_dir().map_err(|error| format!("无法定位仓库：{error}"))?;
    enforce_runtime_grant(&repo_dir, run_id, &grant, &commands).await
}

/// 根据规则判定每条引用的更新，返回 (force_block, delete_block, require_signatures, linear_history)。
async fn plan_push(
    repo_dir: &Path,
    default_branch: &str,
    rules: &[(String, RuleSet)],
    commands: &[PushCommand],
) -> Result<Vec<(bool, bool, bool, bool)>, String> {
    let branches = branch_refs(repo_dir).await?;
    let empty = branches.is_empty();
    let mut plan = Vec::new();
    for command in commands {
        let reference = &command.reference;
        let is_branch = reference.starts_with("refs/heads/");
        let is_tag = reference.starts_with("refs/tags/");
        let short = reference
            .strip_prefix("refs/heads/")
            .or_else(|| reference.strip_prefix("refs/tags/"))
            .unwrap_or(reference);
        let delete = command.new == ZERO_OID;
        let create = command.old == ZERO_OID;
        let effective = effective_rules(rules, reference);
        let initial_default = is_branch
            && create
            && empty
            && short == default_branch
            && reference.as_str() == format!("refs/heads/{default_branch}");
        let mut require_signatures = false;
        let mut linear_history = false;
        let (force_block, delete_block) = if is_branch {
            if create && empty && short != default_branch {
                return Err(format!("空仓库请先创建默认分支 {default_branch}。"));
            }
            if !initial_default {
                if effective.require_pr {
                    return Err(format!("分支 {short} 受保护，请通过合并请求提交变更。"));
                }
                if delete && effective.block_delete {
                    return Err(format!("分支 {short} 受保护，禁止删除。"));
                }
            }
            if !initial_default && !delete {
                require_signatures = effective.require_signatures;
                linear_history = effective.linear_history;
            }
            (
                !initial_default && !delete && !create && effective.block_force,
                effective.block_delete && !initial_default,
            )
        } else if is_tag {
            if delete && effective.block_delete {
                return Err(format!("标签 {short} 受保护，禁止删除。"));
            }
            if !delete && !create && effective.block_force {
                return Err(format!("标签 {short} 受保护，禁止移动。"));
            }
            (false, effective.block_delete)
        } else {
            return Err("仅支持推送分支和标签。".to_owned());
        };
        plan.push((
            force_block,
            delete_block,
            require_signatures,
            linear_history,
        ));
    }
    Ok(plan)
}

fn push_locks() -> &'static Mutex<HashMap<Uuid, Arc<AsyncMutex<()>>>> {
    static LOCKS: OnceLock<Mutex<HashMap<Uuid, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    LOCKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn push_lock(repo: Uuid) -> Arc<AsyncMutex<()>> {
    let mut locks = push_locks().lock().unwrap_or_else(|e| e.into_inner());
    locks
        .entry(repo)
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

struct CgiResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn parse_cgi(output: &[u8]) -> Option<CgiResponse> {
    let (head_end, separator) = find_subslice(output, b"\r\n\r\n")
        .map(|index| (index, 4))
        .or_else(|| find_subslice(output, b"\n\n").map(|index| (index, 2)))?;
    let head = String::from_utf8_lossy(&output[..head_end]);
    let mut status = 200u16;
    let mut headers = Vec::new();
    for line in head.split('\n') {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("Status:") {
            if let Some(code) = rest.split_whitespace().next() {
                status = code.parse().unwrap_or(500);
            }
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            let lower = name.trim().to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "connection" | "transfer-encoding" | "keep-alive" | "content-length"
            ) {
                continue;
            }
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Some(CgiResponse {
        status,
        headers,
        body: output[head_end + separator..].to_vec(),
    })
}

fn cgi_into_response(parsed: CgiResponse) -> Response {
    let status = StatusCode::from_u16(parsed.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    for (name, value) in parsed.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            builder = builder.header(name, value);
        }
    }
    builder
        .header(header::CONTENT_LENGTH, parsed.body.len())
        .body(Body::from(parsed.body))
        .unwrap_or_else(|_| internal_error())
}

#[derive(Clone)]
struct RuntimePushCheck {
    repository_id: Uuid,
    run_id: Uuid,
    grant: serde_json::Value,
}

struct BackendRequest {
    tenant_dir: PathBuf,
    path_info: String,
    method: String,
    query: String,
    headers: HeaderMap,
    body: Vec<u8>,
    remote_user: String,
    plan: Option<PathBuf>,
    quota_bytes: Option<i64>,
    runtime_check: Option<RuntimePushCheck>,
}

fn backend_command(
    request: &BackendRequest,
    content_length: Option<u64>,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    command.arg("http-backend");
    command.env("GIT_PROJECT_ROOT", &request.tenant_dir);
    command.env("GIT_HTTP_EXPORT_ALL", "1");
    command.env("PATH_INFO", &request.path_info);
    command.env("REQUEST_METHOD", &request.method);
    command.env("QUERY_STRING", &request.query);
    command.env("REMOTE_USER", &request.remote_user);
    if let Some(length) = content_length {
        command.env("CONTENT_LENGTH", length.to_string());
    }
    command.env("SERVER_PROTOCOL", "HTTP/1.1");
    command.env("GATEWAY_INTERFACE", "CGI/1.1");
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    command.env("GIT_CONFIG_GLOBAL", "/dev/null");
    if let Some(value) = request
        .headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
    {
        command.env("CONTENT_TYPE", value);
    }
    if let Some(value) = request
        .headers
        .get("git-protocol")
        .and_then(|value| value.to_str().ok())
    {
        command.env("HTTP_GIT_PROTOCOL", value);
    }
    if let Some(value) = request
        .headers
        .get(header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
    {
        command.env("HTTP_CONTENT_ENCODING", value);
    }
    if let Some(plan) = &request.plan {
        command.env("NEXORA_GIT_PUSH_PLAN", plan);
    }
    if let Some(quota_bytes) = request.quota_bytes {
        command.env("NEXORA_GIT_QUOTA_BYTES", quota_bytes.to_string());
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

async fn run_backend(request: BackendRequest) -> Result<Output, String> {
    let runtime_check = request.runtime_check.clone();
    let mut command = backend_command(&request, Some(request.body.len() as u64));
    if let Some(runtime_check) = runtime_check {
        let helper = std::env::var_os("NEXORA_GIT_RUNTIME_HELPER")
            .map(PathBuf::from)
            .or_else(|| std::env::current_exe().ok())
            .ok_or_else(|| "无法定位运行时推送校验程序。".to_owned())?;
        command
            .env("NEXORA_GIT_RUNTIME_CHECK", helper)
            .env(
                "NEXORA_GIT_RUNTIME_REPOSITORY",
                runtime_check.repository_id.to_string(),
            )
            .env("NEXORA_GIT_RUNTIME_RUN", runtime_check.run_id.to_string())
            .env("NEXORA_GIT_RUNTIME_GRANT", runtime_check.grant.to_string());
    }
    let mut child = command
        .spawn()
        .map_err(|e| format!("无法启动 git http-backend：{e}"))?;
    if let Some(mut stdin) = child.stdin.take()
        && !request.body.is_empty()
    {
        stdin
            .write_all(&request.body)
            .await
            .map_err(|e| format!("无法写入 Git 请求：{e}"))?;
    }
    child
        .wait_with_output()
        .await
        .map_err(|e| format!("git http-backend 执行失败：{e}"))
}

async fn run_backend_stream(
    request: BackendRequest,
    body: Body,
    permit: tokio::sync::OwnedSemaphorePermit,
    backup_tx: sqlx::Transaction<'static, sqlx::Postgres>,
) -> Result<Response, String> {
    let content_length = request
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .or_else(|| (request.method == "GET").then_some(0));
    let mut command = backend_command(&request, content_length);
    let mut child = command
        .spawn()
        .map_err(|e| format!("无法启动 git http-backend：{e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "无法打开 Git 请求管道。".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法打开 Git 响应管道。".to_owned())?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| "无法打开 Git 错误管道。".to_owned())?;
    let writer = tokio::spawn(async move {
        let mut stream = body.into_data_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| format!("读取 Git 请求失败：{e}"))?;
            stdin
                .write_all(&chunk)
                .await
                .map_err(|e| format!("写入 Git 请求失败：{e}"))?;
        }
        Ok::<(), String>(())
    });
    let stderr_reader = tokio::spawn(async move {
        let mut output = Vec::new();
        let _ = stderr.read_to_end(&mut output).await;
        output
    });
    let mut reader = tokio::io::BufReader::new(stdout);
    let mut head = Vec::new();
    while head.len() < 16 * 1024 {
        let mut byte = [0u8; 1];
        if reader
            .read(&mut byte)
            .await
            .map_err(|e| format!("读取 Git 响应失败：{e}"))?
            == 0
        {
            break;
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") || head.ends_with(b"\n\n") {
            break;
        }
    }
    let parsed = parse_cgi(&head).ok_or_else(|| "git http-backend 返回了无效响应头".to_owned())?;
    let status = StatusCode::from_u16(parsed.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    for (name, value) in parsed.headers {
        if let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            builder = builder.header(name, value);
        }
    }
    let output = tokio_util::io::ReaderStream::new(reader);
    let response = builder
        .body(Body::from_stream(output))
        .unwrap_or_else(|_| internal_error());
    tokio::spawn(async move {
        let _permit = permit;
        let _backup_tx = backup_tx;
        let written = writer.await;
        let status = child.wait().await;
        let errors = stderr_reader.await.unwrap_or_default();
        if !matches!(status, Ok(status) if status.success()) || !matches!(written, Ok(Ok(()))) {
            tracing::error!(
                "git http-backend stream failed: status={status:?}, writer={written:?}, stderr={}",
                String::from_utf8_lossy(&errors)
            );
        }
    });
    Ok(response)
}

fn git_concurrency_limit() -> Arc<Semaphore> {
    static LIMIT: OnceLock<Arc<Semaphore>> = OnceLock::new();
    LIMIT
        .get_or_init(|| {
            let permits = std::env::var("NEXORA_GIT_MAX_CONCURRENT")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
                .unwrap_or(4)
                .clamp(1, 64);
            Arc::new(Semaphore::new(permits))
        })
        .clone()
}

pub async fn handle(State(app): State<App>, request: Request) -> Response {
    if request.uri().path().contains("/info/lfs/") {
        return crate::git_lfs::handle(State(app), request).await;
    }
    match handle_inner(&app, request).await {
        Ok(response) => response,
        Err(response) => response,
    }
}

async fn handle_inner(app: &App, request: Request) -> Result<Response, Response> {
    let (parts, body) = request.into_parts();
    let method = parts.method.clone();
    let uri = parts.uri.clone();
    let headers = parts.headers.clone();
    let request_id = parts
        .extensions
        .get::<Uuid>()
        .copied()
        .unwrap_or_else(Uuid::new_v4);
    let path = uri.path();
    let rest = path
        .strip_prefix("/git/")
        .ok_or_else(|| text_response(StatusCode::NOT_FOUND, "不支持的 Git 请求。"))?;
    let (tenant_code, tail) = rest
        .split_once('/')
        .ok_or_else(|| text_response(StatusCode::NOT_FOUND, "不支持的 Git 请求。"))?;
    let (namespace, tail) = tail
        .split_once('/')
        .ok_or_else(|| text_response(StatusCode::NOT_FOUND, "不支持的 Git 请求。"))?;
    if tenant_code.is_empty() || namespace.is_empty() || tail.is_empty() {
        return Err(text_response(StatusCode::NOT_FOUND, "不支持的 Git 请求。"));
    }
    let (kind, repo_part, suffix, query) = if let Some(prefix) = tail.strip_suffix("/info/refs") {
        if method != Method::GET {
            return Err(text_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "不支持的 Git 请求。",
            ));
        }
        let query = uri.query().unwrap_or("").to_owned();
        let service = query
            .split('&')
            .find_map(|part| part.strip_prefix("service="))
            .unwrap_or("");
        let kind = match service {
            "git-upload-pack" => ServiceKind::Upload,
            "git-receive-pack" => ServiceKind::Receive,
            _ => {
                return Err(text_response(
                    StatusCode::FORBIDDEN,
                    "仅支持智能 HTTP 协议。",
                ));
            }
        };
        (kind, prefix, "/info/refs", query)
    } else if let Some(prefix) = tail.strip_suffix("/git-upload-pack") {
        if method != Method::POST {
            return Err(text_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "不支持的 Git 请求。",
            ));
        }
        (
            ServiceKind::Upload,
            prefix,
            "/git-upload-pack",
            uri.query().unwrap_or("").to_owned(),
        )
    } else if let Some(prefix) = tail.strip_suffix("/git-receive-pack") {
        if method != Method::POST {
            return Err(text_response(
                StatusCode::METHOD_NOT_ALLOWED,
                "不支持的 Git 请求。",
            ));
        }
        (
            ServiceKind::Receive,
            prefix,
            "/git-receive-pack",
            uri.query().unwrap_or("").to_owned(),
        )
    } else {
        return Err(text_response(StatusCode::NOT_FOUND, "不支持的 Git 请求。"));
    };
    let permit = git_concurrency_limit()
        .acquire_owned()
        .await
        .map_err(|_| text_response(StatusCode::SERVICE_UNAVAILABLE, "Git 服务正在关闭。"))?;
    let repo_path = repo_part.strip_suffix(".git").unwrap_or(repo_part);
    if repo_path.contains("%") || repo_path.contains("..") {
        return Err(text_response(StatusCode::NOT_FOUND, "不支持的 Git 请求。"));
    }
    let resolved = resolve_access(app, tenant_code, namespace, repo_path, &headers).await?;
    if kind == ServiceKind::Receive {
        let Some(token) = &resolved.token else {
            return Err(unauthorized());
        };
        if !token.scopes.iter().any(|scope| scope == "repo:write") {
            return Err(text_response(
                StatusCode::FORBIDDEN,
                "访问令牌缺少写入权限。",
            ));
        }
        if resolved.repo.archived {
            return Err(text_response(
                StatusCode::FORBIDDEN,
                "仓库已归档，停止推送。",
            ));
        }
        if resolved.repo.mirror_read_only {
            return Err(text_response(
                StatusCode::FORBIDDEN,
                "镜像仓库本地只读，停止推送。",
            ));
        }
        if resolved.access.as_deref().map(role_rank).unwrap_or(0) < role_rank("developer") {
            return Err(text_response(
                StatusCode::FORBIDDEN,
                "当前仓库角色无权推送。",
            ));
        }
    } else if let Some(token) = &resolved.token
        && !token
            .scopes
            .iter()
            .any(|scope| scope == "repo:read" || scope == "repo:write")
    {
        return Err(text_response(
            StatusCode::FORBIDDEN,
            "访问令牌缺少读取权限。",
        ));
    }
    let mut backup_tx = app.pool().begin().await.map_err(|_| internal_error())?;
    crate::modules::scope(&mut backup_tx, resolved.tenant)
        .await
        .map_err(|_| internal_error())?;
    if kind != ServiceKind::Receive {
        let request = BackendRequest {
            tenant_dir: app.git_root().join(resolved.tenant.to_string()),
            path_info: format!("/{}.git{}", resolved.repo.id, suffix),
            method: method.as_str().to_owned(),
            query,
            headers,
            body: Vec::new(),
            remote_user: resolved.username.clone(),
            plan: None,
            quota_bytes: None,
            runtime_check: None,
        };
        return run_backend_stream(request, body, permit, backup_tx)
            .await
            .map_err(|message| {
                tracing::error!("git http-backend stream failed: {message}");
                internal_error()
            });
    }
    let body = axum::body::to_bytes(body, 512 * 1024 * 1024)
        .await
        .map_err(|_| text_response(StatusCode::PAYLOAD_TOO_LARGE, "请求内容过大。"))?
        .to_vec();
    let repo_dir = repo_git_dir(app.git_root(), resolved.tenant, resolved.repo.id);
    let tenant_dir = app.git_root().join(resolved.tenant.to_string());
    let lock = push_lock(resolved.repo.id);
    let _guard = if kind == ServiceKind::Receive && method == Method::POST {
        Some(lock.lock().await)
    } else {
        None
    };
    let mut plan_path: Option<PathBuf> = None;
    let mut commands: Vec<PushCommand> = Vec::new();
    let mut operation_ids: Vec<Uuid> = Vec::new();
    let mut runtime_check: Option<RuntimePushCheck> = None;
    if kind == ServiceKind::Receive && method == Method::POST {
        let parsed = parse_push_commands(&body)
            .ok_or_else(|| text_response(StatusCode::BAD_REQUEST, "无法解析推送请求。"))?;
        if let Some(token) = &resolved.token
            && token.kind == "runtime"
        {
            let grant = runtime_repo_grant(token, resolved.repo.id)
                .ok_or_else(|| text_response(StatusCode::FORBIDDEN, "运行时令牌不适用于该仓库。"))?
                .clone();
            let run_id = token.run_id.ok_or_else(|| {
                text_response(StatusCode::FORBIDDEN, "运行时写令牌缺少 Run 标识。")
            })?;
            runtime_check = Some(RuntimePushCheck {
                repository_id: resolved.repo.id,
                run_id,
                grant,
            });
        }
        ensure_pre_receive_hook(&repo_dir)
            .await
            .map_err(|_| internal_error())?;
        let plan = plan_push(
            &repo_dir,
            &resolved.repo.default_branch,
            &resolved.rules,
            &parsed,
        )
        .await
        .map_err(|message| text_response(StatusCode::FORBIDDEN, &message))?;
        let plans_dir = app.git_root().join(".plans");
        std::fs::create_dir_all(&plans_dir).map_err(|_| internal_error())?;
        let path = plans_dir.join(format!("{}.plan", Uuid::new_v4()));
        let mut content = String::new();
        for (command, (force_block, delete_block, require_signatures, linear_history)) in
            parsed.iter().zip(plan)
        {
            content.push_str(&format!(
                "{} {} {} {} {} {} {}\n",
                command.old,
                command.new,
                command.reference,
                if force_block { 1 } else { 0 },
                if delete_block { 1 } else { 0 },
                if require_signatures { 1 } else { 0 },
                if linear_history { 1 } else { 0 }
            ));
        }
        std::fs::write(&path, content).map_err(|_| internal_error())?;
        plan_path = Some(path);
        commands = parsed;
    }
    let mut quota_bytes: Option<i64> = None;
    if kind == ServiceKind::Receive && method == Method::POST {
        let mut tx = app.pool().begin().await.map_err(|_| internal_error())?;
        crate::modules::scope(&mut tx, resolved.tenant)
            .await
            .map_err(|_| internal_error())?;
        quota_bytes = crate::modules::repository::repository_remaining_quota(
            &mut tx,
            resolved.repo.id,
            app.git_root(),
        )
        .await
        .ok()
        .flatten();
    }
    if kind == ServiceKind::Receive && method == Method::POST {
        let token = resolved.token.as_ref().ok_or_else(unauthorized)?;
        let intents = commands
            .iter()
            .map(|command| crate::modules::ref_operation::RefIntent {
                repository_id: resolved.repo.id,
                request_id,
                actor_membership_id: token.membership_id,
                credential_kind: "token".to_owned(),
                credential_id: Some(token.id),
                operation: "push".to_owned(),
                ref_name: command.reference.clone(),
                old_oid: command.old.clone(),
                new_oid: command.new.clone(),
                detail: json!({
                    "transport":"http",
                    "rule_version":resolved.repo.rule_version,
                }),
            })
            .collect::<Vec<_>>();
        operation_ids =
            crate::modules::ref_operation::persist_intents(app.pool(), resolved.tenant, &intents)
                .await
                .map_err(|error| {
                    tracing::error!("persist HTTP push intent failed: {error}");
                    internal_error()
                })?;
    }
    let git_result = run_backend(BackendRequest {
        tenant_dir,
        path_info: format!("/{}.git{}", resolved.repo.id, suffix),
        method: method.as_str().to_owned(),
        query,
        headers,
        body,
        remote_user: resolved.username.clone(),
        plan: plan_path.clone(),
        quota_bytes,
        runtime_check,
    })
    .await;
    if let Some(path) = &plan_path {
        let _ = std::fs::remove_file(path);
    }
    let output = match git_result {
        Ok(output) => output,
        Err(message) => {
            tracing::error!("git http-backend failed: {message}");
            if kind == ServiceKind::Receive && method == Method::POST {
                for operation_id in &operation_ids {
                    let _ = crate::modules::ref_operation::recover_operation(
                        app.pool(),
                        resolved.tenant,
                        app.git_root(),
                        *operation_id,
                    )
                    .await;
                }
                if let Some(token) = &resolved.token {
                    let _ = crate::modules::audit_result(
                        app.pool(),
                        resolved.tenant,
                        token.membership_id,
                        "repository.push",
                        &resolved.repo.id.to_string(),
                        "denied",
                        request_id,
                    )
                    .await;
                }
            }
            return Err(internal_error());
        }
    };
    let parsed = parse_cgi(&output.stdout).ok_or_else(|| {
        tracing::error!(
            "git http-backend invalid response: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        internal_error()
    })?;
    if kind == ServiceKind::Receive && method == Method::POST {
        let mut all_applied = true;
        let refs_after = all_refs(&repo_dir).await.unwrap_or_default();
        for command in &commands {
            let actual = refs_after
                .get(&command.reference)
                .cloned()
                .unwrap_or_else(|| ZERO_OID.to_owned());
            if actual != command.new {
                all_applied = false;
            }
        }
        if !all_applied {
            for command in &commands {
                let actual = refs_after
                    .get(&command.reference)
                    .cloned()
                    .unwrap_or_else(|| ZERO_OID.to_owned());
                if actual == command.new && actual != command.old {
                    if command.old == ZERO_OID {
                        let _ = git_ok(
                            &repo_dir,
                            &["update-ref", "-d", &command.reference, &command.new],
                        )
                        .await;
                    } else {
                        let _ = git_ok(
                            &repo_dir,
                            &["update-ref", &command.reference, &command.old, &command.new],
                        )
                        .await;
                    }
                }
            }
        }
        let success = all_applied && parsed.status == 200;
        let detail = String::from_utf8_lossy(&output.stderr)
            .chars()
            .take(2000)
            .collect::<String>();
        for operation_id in &operation_ids {
            if let Err(error) = crate::modules::ref_operation::recover_operation(
                app.pool(),
                resolved.tenant,
                app.git_root(),
                *operation_id,
            )
            .await
            {
                tracing::error!("finalize HTTP push operation {operation_id} failed: {error}");
            }
        }
        if let Some(token) = &resolved.token
            && let Err(error) = crate::modules::audit_result(
                app.pool(),
                resolved.tenant,
                token.membership_id,
                "repository.push",
                &resolved.repo.id.to_string(),
                if success { "success" } else { "denied" },
                request_id,
            )
            .await
        {
            tracing::error!(
                "record HTTP push audit failed: {}; {detail}",
                error.message()
            );
        }
    }
    Ok(cgi_into_response(parsed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_matching_supports_patterns_and_full_refs() {
        assert!(rule_applies("main", "refs/heads/main"));
        assert!(!rule_applies("main", "refs/heads/feature/main"));
        assert!(rule_applies("release/*", "refs/heads/release/1.0"));
        assert!(rule_applies("refs/tags/v*", "refs/tags/v1.0.0"));
        assert!(!rule_applies("refs/tags/v*", "refs/heads/v1.0.0"));
    }

    #[test]
    fn effective_rules_take_the_stricter_combination() {
        let rules = vec![
            (
                "main".to_owned(),
                RuleSet {
                    require_pr: true,
                    block_force: true,
                    required_approvals: 1,
                    ..RuleSet::default()
                },
            ),
            (
                "refs/heads/*".to_owned(),
                RuleSet {
                    block_delete: true,
                    required_approvals: 2,
                    required_checks: vec!["unit".to_owned()],
                    ..RuleSet::default()
                },
            ),
        ];
        let effective = effective_rules(&rules, "refs/heads/main");
        assert!(effective.require_pr);
        assert!(effective.block_force);
        assert!(effective.block_delete);
        assert_eq!(effective.required_approvals, 2);
        assert_eq!(effective.required_checks, vec!["unit".to_owned()]);
        let other = effective_rules(&rules, "refs/heads/feature/x");
        assert!(!other.require_pr);
        assert!(other.block_delete);
        assert_eq!(other.required_approvals, 2);
    }

    #[test]
    fn branch_and_ref_names_are_validated() {
        assert!(valid_branch_name("main"));
        assert!(valid_branch_name("feature/add-git"));
        assert!(valid_branch_name("release/1.0"));
        assert!(!valid_branch_name(""));
        assert!(!valid_branch_name("bad name"));
        assert!(!valid_branch_name("a..b"));
        assert!(!valid_branch_name("/leading"));
        assert!(!valid_branch_name("trailing.lock"));
        assert!(valid_ref_name("refs/heads/main"));
        assert!(valid_ref_name("refs/tags/v1.0.0"));
        assert!(!valid_ref_name("refs/remotes/origin/main"));
    }
}

#[cfg(test)]
mod runtime_git_tests {
    use super::*;

    #[tokio::test]
    async fn runtime_push_is_limited_to_the_frozen_ref_and_run() {
        let root = std::env::temp_dir().join(format!("nexora-runtime-push-{}", Uuid::new_v4()));
        let bare = root.join("repo.git");
        let work = root.join("work");
        std::fs::create_dir_all(&root).unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let output = std::process::Command::new("git")
                .current_dir(dir)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Agent Test")
                .env("GIT_AUTHOR_EMAIL", "agent@example.test")
                .env("GIT_COMMITTER_NAME", "Agent Test")
                .env("GIT_COMMITTER_EMAIL", "agent@example.test")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&root, &["init", "--bare", bare.to_str().unwrap()]);
        git(&root, &["init", "-b", "main", work.to_str().unwrap()]);
        std::fs::write(work.join("README.md"), "base\n").unwrap();
        git(&work, &["add", "README.md"]);
        git(&work, &["commit", "-m", "base"]);
        let base = git(&work, &["rev-parse", "HEAD"]);
        git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        git(&work, &["push", "origin", "main"]);

        let agent = Uuid::new_v4();
        let task = Uuid::new_v4();
        let run = Uuid::new_v4();
        let trailers = format!(
            "agent change\n\nNexora-Agent-Id: {agent}\nNexora-Agent-Version: 2\nNexora-Task-Id: {task}\nNexora-Run-Id: {run}"
        );
        std::fs::write(work.join("valid.txt"), "valid\n").unwrap();
        git(&work, &["add", "valid.txt"]);
        git(&work, &["commit", "-m", &trailers]);
        let valid = git(&work, &["rev-parse", "HEAD"]);
        git(&work, &["push", "origin", "HEAD:refs/heads/agent/task"]);

        std::fs::write(work.join("missing.txt"), "missing\n").unwrap();
        git(&work, &["add", "missing.txt"]);
        git(&work, &["commit", "-m", "missing provenance"]);
        let missing = git(&work, &["rev-parse", "HEAD"]);
        git(&work, &["push", "origin", "HEAD:refs/heads/missing"]);

        git(&work, &["checkout", "-b", "alternate", &base]);
        std::fs::write(work.join("alternate.txt"), "alternate\n").unwrap();
        git(&work, &["add", "alternate.txt"]);
        git(&work, &["commit", "-m", &trailers]);
        let alternate = git(&work, &["rev-parse", "HEAD"]);
        git(&work, &["push", "origin", "HEAD:refs/heads/alternate"]);

        let repository = Uuid::new_v4();
        let token = TokenRow {
            id: Uuid::new_v4(),
            membership_id: Uuid::new_v4(),
            scopes: vec!["repo:read".into(), "repo:write".into()],
            repository_ids: Some(vec![repository]),
            kind: "runtime".into(),
            run_id: Some(run),
            attempt_no: Some(1),
            repository_grants: json!([{
                "repository_id": repository,
                "access": "write",
                "base_commit": base,
                "allowed_ref": "refs/heads/agent/task",
                "agent_id": agent,
                "agent_version": 2,
                "task_id": task,
            }]),
            revoked: false,
            expired: false,
            member_active: true,
            tenant_active: true,
            username: "agent".into(),
            admin: false,
        };
        let command = |old: &str, new: &str, reference: &str| PushCommand {
            old: old.into(),
            new: new.into(),
            reference: reference.into(),
        };
        enforce_runtime_push(
            &bare,
            &token,
            repository,
            &[command(ZERO_OID, &valid, "refs/heads/agent/task")],
        )
        .await
        .unwrap();
        assert!(
            enforce_runtime_push(
                &bare,
                &token,
                repository,
                &[command(ZERO_OID, &missing, "refs/heads/agent/task")],
            )
            .await
            .unwrap_err()
            .contains("审计 trailers")
        );
        assert!(
            enforce_runtime_push(
                &bare,
                &token,
                repository,
                &[command(&valid, &alternate, "refs/heads/agent/task")],
            )
            .await
            .unwrap_err()
            .contains("快进")
        );
        assert!(
            enforce_runtime_push(
                &bare,
                &token,
                repository,
                &[command(&valid, ZERO_OID, "refs/heads/agent/task")],
            )
            .await
            .unwrap_err()
            .contains("禁止删除")
        );
        assert!(
            enforce_runtime_push(
                &bare,
                &token,
                repository,
                &[command(ZERO_OID, &valid, "refs/heads/main")],
            )
            .await
            .unwrap_err()
            .contains("只能推送授权工作分支")
        );
        assert!(
            enforce_runtime_push(
                &bare,
                &token,
                Uuid::new_v4(),
                &[command(ZERO_OID, &valid, "refs/heads/agent/task")],
            )
            .await
            .unwrap_err()
            .contains("不适用于该仓库")
        );
        let mut read_only = token;
        read_only.repository_grants = json!([{
            "repository_id": repository,
            "access": "read",
            "base_commit": base,
            "allowed_ref": serde_json::Value::Null,
        }]);
        assert!(
            enforce_runtime_push(
                &bare,
                &read_only,
                repository,
                &[command(ZERO_OID, &valid, "refs/heads/agent/task")],
            )
            .await
            .unwrap_err()
            .contains("只读")
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
