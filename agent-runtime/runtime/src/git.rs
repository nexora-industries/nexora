//! Run-scoped Git HTTP credentials and commit provenance.
//!
//! The manager passes the raw token only to the runtime process. Bash receives
//! a global Git config, never the token itself. A credential helper responds
//! only for the exact frozen clone URLs, and a prepare-commit-msg hook adds the
//! provenance trailers which the manager verifies again before accepting push.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
};
use uuid::Uuid;

const TOKEN_ENV: &str = "NEXORA_AGENT_GIT_TOKEN";
const REPOSITORIES_ENV: &str = "NEXORA_AGENT_GIT_REPOSITORIES";
const METADATA_ENV: &str = "NEXORA_AGENT_GIT_METADATA";
const REDACTED: &str = "[REDACTED_GIT_TOKEN]";

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Repository {
    clone_url: String,
}

struct GitState {
    token: String,
    config: PathBuf,
}

static STATE: OnceLock<GitState> = OnceLock::new();

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|error| format!("无法设置 Git 运行时文件权限：{error}"))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

fn write_private(path: &Path, content: &[u8], mode: u32) -> Result<(), String> {
    fs::write(path, content).map_err(|error| format!("无法写入 Git 运行时文件：{error}"))?;
    set_mode(path, mode)
}

fn shell_quote(value: &Path) -> String {
    format!("'{}'", value.to_string_lossy().replace('\'', "'\\''"))
}

fn ini_value(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace(['\r', '\n'], " ")
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
    )
}

fn metadata_value(metadata: &Value, key: &str) -> Result<String, String> {
    match metadata.get(key) {
        Some(Value::String(value)) if !value.is_empty() => Ok(value.clone()),
        Some(Value::Number(value)) => Ok(value.to_string()),
        _ => Err(format!("Git 提交元数据缺少 {key}")),
    }
}

fn trailers(metadata: &Value) -> Result<Vec<String>, String> {
    Ok(vec![
        format!("Nexora-Agent-Id: {}", metadata_value(metadata, "agent_id")?),
        format!(
            "Nexora-Agent-Version: {}",
            metadata_value(metadata, "agent_version")?
        ),
        format!("Nexora-Task-Id: {}", metadata_value(metadata, "task_id")?),
        format!("Nexora-Run-Id: {}", metadata_value(metadata, "run_id")?),
    ])
}

pub fn initialize(run_id: Uuid) -> Result<(), String> {
    let Ok(token) = std::env::var(TOKEN_ENV) else {
        return Ok(());
    };
    if token.trim().is_empty() {
        return Err("运行时 Git Token 为空".into());
    }
    let repositories: Vec<Repository> = serde_json::from_str(
        &std::env::var(REPOSITORIES_ENV).map_err(|_| "缺少运行时仓库授权".to_string())?,
    )
    .map_err(|error| format!("运行时仓库授权无效：{error}"))?;
    if repositories.is_empty() {
        return Err("运行时 Git Token 没有仓库授权".into());
    }
    let metadata: Value = serde_json::from_str(
        &std::env::var(METADATA_ENV).map_err(|_| "缺少运行时 Git 提交元数据".to_string())?,
    )
    .map_err(|error| format!("运行时 Git 提交元数据无效：{error}"))?;
    let provenance = trailers(&metadata)?;
    let agent_id = metadata_value(&metadata, "agent_id")?;
    let agent_name = metadata
        .get("agent_name")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Nexora Agent");

    let directory = std::env::temp_dir().join(format!("nexora-agent-git-{run_id}"));
    if directory.exists() {
        fs::remove_dir_all(&directory).map_err(|error| format!("无法清理旧 Git 配置：{error}"))?;
    }
    fs::create_dir_all(&directory).map_err(|error| format!("无法创建 Git 配置目录：{error}"))?;
    set_mode(&directory, 0o700)?;
    let token_path = directory.join("token");
    let repositories_path = directory.join("repositories.json");
    let metadata_path = directory.join("metadata.json");
    let config_path = directory.join("gitconfig");
    let hooks_path = directory.join("hooks");
    let templates_path = directory.join("templates");
    fs::create_dir_all(&hooks_path).map_err(|error| format!("无法创建 Git 钩子目录：{error}"))?;
    fs::create_dir_all(templates_path.join("hooks"))
        .map_err(|error| format!("无法创建 Git 模板目录：{error}"))?;
    write_private(&token_path, token.as_bytes(), 0o600)?;
    write_private(
        &repositories_path,
        serde_json::to_string(&repositories)
            .map_err(|error| format!("无法保存仓库授权：{error}"))?
            .as_bytes(),
        0o600,
    )?;
    write_private(
        &metadata_path,
        serde_json::to_string(&metadata)
            .map_err(|error| format!("无法保存提交元数据：{error}"))?
            .as_bytes(),
        0o600,
    )?;

    let executable =
        std::env::current_exe().map_err(|error| format!("无法定位运行时程序：{error}"))?;
    let credential = format!(
        "!{} git-credential {} {}",
        shell_quote(&executable),
        shell_quote(&repositories_path),
        shell_quote(&token_path)
    );
    let config = format!(
        "[user]\n\tname = {}\n\temail = \"agent-{agent_id}@nexora.local\"\n[credential]\n\thelper = {}\n\tuseHttpPath = true\n[core]\n\thooksPath = {}\n[init]\n\ttemplateDir = {}\n",
        ini_value(agent_name),
        ini_value(&credential),
        ini_value(&hooks_path.to_string_lossy()),
        ini_value(&templates_path.to_string_lossy()),
    );
    write_private(&config_path, config.as_bytes(), 0o600)?;
    let hook = format!(
        "#!/bin/sh\nexec {} git-prepare-commit-msg {} \"$@\"\n",
        shell_quote(&executable),
        shell_quote(&metadata_path)
    );
    let hook_path = hooks_path.join("prepare-commit-msg");
    write_private(&hook_path, hook.as_bytes(), 0o700)?;
    write_private(
        &templates_path.join("hooks").join("prepare-commit-msg"),
        hook.as_bytes(),
        0o700,
    )?;

    // Keep this state for output redaction. The provenance vector is computed
    // above even for read-only runs so malformed metadata fails at bootstrap.
    let _ = provenance;
    STATE
        .set(GitState {
            token,
            config: config_path,
        })
        .map_err(|_| "Git 运行时已初始化".to_string())
}

pub fn bash_environment() -> Vec<(String, String)> {
    let mut environment = vec![
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
    ];
    if let Some(state) = STATE.get() {
        environment.push((
            "GIT_CONFIG_GLOBAL".into(),
            state.config.to_string_lossy().into_owned(),
        ));
    }
    environment
}

pub fn redact(text: &str) -> String {
    let Some(state) = STATE.get() else {
        return text.to_owned();
    };
    let basic = STANDARD.encode(format!("nexora-agent:{}", state.token));
    text.replace(&state.token, REDACTED)
        .replace(&basic, REDACTED)
}

fn normalize_url(value: &str) -> String {
    value.trim().trim_end_matches('/').to_owned()
}

fn normalize_path(value: &str) -> String {
    // Git's credential protocol sends `path=git/...` without the leading slash
    // which is present in the frozen clone URL.
    format!("/{}", value.trim().trim_matches('/'))
}

fn url_parts(value: &str) -> Option<(String, String, String)> {
    let (protocol, rest) = value.trim().split_once("://")?;
    if !matches!(protocol, "http" | "https") {
        return None;
    }
    let (host, path) = rest.split_once('/')?;
    Some((protocol.to_owned(), host.to_owned(), normalize_path(path)))
}

fn credential_input() -> Result<String, String> {
    let mut input = String::new();
    std::io::stdin()
        .read_to_string(&mut input)
        .map_err(|error| format!("无法读取 Git 凭据请求：{error}"))?;
    Ok(input)
}

pub fn credential_helper(repositories_path: &Path, token_path: &Path) -> Result<(), String> {
    let repositories: Vec<Repository> = serde_json::from_str(
        &fs::read_to_string(repositories_path).map_err(|_| "无法读取仓库授权".to_string())?,
    )
    .map_err(|_| "仓库授权格式无效".to_string())?;
    let input = credential_input()?;
    let mut fields = std::collections::BTreeMap::new();
    for line in input.lines() {
        if let Some((key, value)) = line.split_once('=') {
            fields.insert(key, value);
        }
    }
    let matched = if let Some(url) = fields.get("url") {
        let requested = normalize_url(url);
        repositories
            .iter()
            .find(|repository| normalize_url(&repository.clone_url) == requested)
    } else {
        let protocol = fields.get("protocol").copied().unwrap_or("");
        let host = fields.get("host").copied().unwrap_or("");
        let path = fields.get("path").copied().unwrap_or("");
        repositories.iter().find(|repository| {
            url_parts(&repository.clone_url).is_some_and(|(p, h, repo_path)| {
                p == protocol && h == host && repo_path == normalize_path(path)
            })
        })
    };
    if matched.is_none() {
        // No credential output makes Git fail without prompting (the managed
        // bash environment sets GIT_TERMINAL_PROMPT=0).
        return Ok(());
    }
    let token =
        fs::read_to_string(token_path).map_err(|_| "无法读取运行时 Git Token".to_string())?;
    println!("username=nexora-agent\npassword={}\n", token.trim());
    Ok(())
}

pub fn prepare_commit_message(metadata_path: &Path, message_path: &Path) -> Result<(), String> {
    let metadata: Value = serde_json::from_str(
        &fs::read_to_string(metadata_path).map_err(|_| "无法读取 Git 提交元数据".to_string())?,
    )
    .map_err(|_| "Git 提交元数据格式无效".to_string())?;
    let mut message =
        fs::read_to_string(message_path).map_err(|_| "无法读取提交说明".to_string())?;
    let missing: Vec<String> = trailers(&metadata)?
        .into_iter()
        .filter(|trailer| !message.lines().any(|line| line.trim() == trailer))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    if !message.ends_with('\n') {
        message.push('\n');
    }
    message.push('\n');
    for trailer in missing {
        message.push_str(&trailer);
        message.push('\n');
    }
    fs::write(message_path, message).map_err(|_| "无法写入提交审计标识".to_string())
}

pub fn credential_main(args: &[String]) -> Result<(), String> {
    // Git appends the credential operation after the configured helper command.
    // store/erase deliberately succeed without doing anything: the manager owns
    // the token lifecycle, and Git must not persist or remove it independently.
    let [repositories, token, operation] = args else {
        return Err("git-credential 参数无效".into());
    };
    match operation.as_str() {
        "get" => credential_helper(Path::new(repositories), Path::new(token)),
        "store" | "erase" => Ok(()),
        _ => Err("git-credential 操作无效".into()),
    }
}

pub fn prepare_commit_main(args: &[String]) -> Result<(), String> {
    if args.len() < 2 {
        return Err("git-prepare-commit-msg 参数无效".into());
    }
    prepare_commit_message(Path::new(&args[0]), Path::new(&args[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_url_matching_is_exact() {
        let repository = Repository {
            clone_url: "http://host:3000/git/tenant/ns/repo.git".into(),
        };
        assert_eq!(
            url_parts(&repository.clone_url),
            Some((
                "http".into(),
                "host:3000".into(),
                "/git/tenant/ns/repo.git".into()
            ))
        );
        assert_eq!(
            normalize_url(&repository.clone_url),
            "http://host:3000/git/tenant/ns/repo.git"
        );
        assert_eq!(
            normalize_path("git/tenant/ns/repo.git"),
            "/git/tenant/ns/repo.git"
        );
        assert_eq!(
            normalize_path("/git/tenant/ns/repo.git"),
            "/git/tenant/ns/repo.git"
        );
        assert_ne!(
            normalize_url(&repository.clone_url),
            "http://host:3000/git/tenant/ns/other.git"
        );
    }

    #[test]
    fn commit_hook_adds_each_trailer_once() {
        let root = std::env::temp_dir().join(format!("nexora-git-hook-{}", Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let metadata = root.join("metadata.json");
        let message = root.join("message");
        fs::write(
            &metadata,
            serde_json::to_vec(&serde_json::json!({
                "agent_id": Uuid::new_v4(),
                "agent_version": 3,
                "task_id": Uuid::new_v4(),
                "run_id": Uuid::new_v4(),
            }))
            .unwrap(),
        )
        .unwrap();
        fs::write(&message, "fix: implementation\n").unwrap();
        prepare_commit_message(&metadata, &message).unwrap();
        let once = fs::read_to_string(&message).unwrap();
        prepare_commit_message(&metadata, &message).unwrap();
        assert_eq!(fs::read_to_string(&message).unwrap(), once);
        assert_eq!(once.matches("Nexora-Run-Id:").count(), 1);
        assert_eq!(once.matches("Nexora-Agent-Version: 3").count(), 1);
        let _ = fs::remove_dir_all(root);
    }
}
