//! Local, container-side coding tools: `bash`, `read`, `write` and `edit`.
//! They only operate on the run's `/workspace`; paths outside it, `..`,
//! `.git` and escaping symlinks are rejected. Every mutation carries back a
//! change set and rollback data for the manager's versioned workspace commit.

use crate::tasks::{SpawnSpec, TaskManager, TaskSnapshot};
use nexora_agent_protocol::{ChangeAction, TaskMode, TaskState, WorkspaceChange};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

const MAX_READ_FILE_BYTES: u64 = 512 * 1024;
const MAX_WRITE_BYTES: usize = 1024 * 1024;
const MAX_READ_LINES: usize = 400;
const MAX_READ_CHARS: usize = 32_000;
const MAX_BASH_OUTPUT_CHARS: usize = 32_000;
const MAX_BASH_CHANGES: usize = 20;
const DEFAULT_BASH_TIMEOUT_MS: u64 = 30_000;
const MAX_BASH_TIMEOUT_MS: u64 = 600_000;

#[derive(Debug)]
pub struct ToolFailure {
    pub code: String,
    pub message: String,
}

impl ToolFailure {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("tool_failed", message)
    }
}

#[derive(Debug)]
pub struct Rollback {
    pub path: String,
    /// Previous file bytes, or `None` when the path did not exist before.
    pub previous: Option<Vec<u8>>,
}

#[derive(Debug)]
pub enum LocalOutput {
    Message(String),
    Patch {
        content: String,
        changes: Vec<WorkspaceChange>,
        rollback: Vec<Rollback>,
    },
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|_| "无法读取文件".to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 16 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|_| "无法读取文件".to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub fn normalize_rel(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Ok(String::new());
    }
    if raw.contains('\0') || raw.starts_with('/') || raw.starts_with('\\') {
        return Err("路径必须是相对工作空间根的路径".into());
    }
    let mut parts = Vec::new();
    for part in raw.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err("路径不能越过工作空间根".into());
        }
        if part == ".git" {
            return Err("不允许访问 .git 目录".into());
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

fn canonical_root(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|_| "工作空间根目录不存在".to_string())
}

pub fn safe_existing(root: &Path, rel: &str) -> Result<(String, PathBuf), String> {
    let canonical_root = canonical_root(root)?;
    let normalized = normalize_rel(rel)?;
    let candidate = if normalized.is_empty() {
        canonical_root.clone()
    } else {
        canonical_root.join(&normalized)
    };
    let canonical = fs::canonicalize(&candidate).map_err(|_| "路径不存在".to_string())?;
    if !canonical.starts_with(&canonical_root) {
        return Err("路径不能越过工作空间根".into());
    }
    Ok((normalized, canonical))
}

fn arg_str<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args.get(name).and_then(Value::as_str)
}

fn arg_str_any<'a>(args: &'a Value, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| arg_str(args, name))
}

fn should_skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "node_modules" | "target" | "dist" | "build" | ".next" | ".venv" | "vendor"
    )
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("文件路径无效")?;
    let tmp = parent.join(format!(".nexora-agent-{}.tmp", Uuid::new_v4().simple()));
    fs::write(&tmp, bytes).map_err(|_| "无法写入文件".to_string())?;
    fs::rename(&tmp, path).map_err(|_| "无法保存文件".to_string())?;
    Ok(())
}

fn prepare_create_path(root: &Path, rel: &str) -> Result<(String, PathBuf), String> {
    let canonical_root = canonical_root(root)?;
    let normalized = normalize_rel(rel)?;
    if normalized.is_empty() {
        return Err("文件路径不能为空".into());
    }
    let parts: Vec<&str> = normalized.split('/').collect();
    let mut parent = canonical_root.clone();
    for part in &parts[..parts.len() - 1] {
        let next = parent.join(part);
        match fs::symlink_metadata(&next) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    return Err("父路径不是目录或包含符号链接".into());
                }
            }
            Err(_) => {
                fs::create_dir(&next).map_err(|_| "无法创建父目录".to_string())?;
            }
        }
        parent = next;
    }
    let canonical_parent = fs::canonicalize(&parent).map_err(|_| "父目录不存在".to_string())?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err("路径不能越过工作空间根".into());
    }
    let filename = parts[parts.len() - 1].to_owned();
    Ok((normalized, canonical_parent.join(filename)))
}

fn existing_file(root: &Path, raw_path: &str) -> Result<(String, PathBuf, Vec<u8>), String> {
    let normalized = normalize_rel(raw_path)?;
    if normalized.is_empty() {
        return Err("文件路径不能为空".into());
    }
    let canonical_root = canonical_root(root)?;
    let candidate = canonical_root.join(&normalized);
    let meta = fs::symlink_metadata(&candidate).map_err(|_| "文件不存在".to_string())?;
    if meta.file_type().is_symlink() {
        return Err("路径不能是符号链接".into());
    }
    if !meta.is_file() {
        return Err("路径不是文件".into());
    }
    let (rel, full) = safe_existing(root, raw_path)?;
    let bytes = fs::read(&full).map_err(|_| "无法读取文件".to_string())?;
    Ok((rel, full, bytes))
}

fn take_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

fn truncate_output(text: &str, max: usize) -> (String, bool) {
    if text.chars().count() <= max {
        return (text.to_owned(), false);
    }
    let mut out = take_chars(text, max);
    out.push_str("\n…[输出过长已截断]…");
    (out, true)
}

pub fn tool_read(root: &Path, args: &Value) -> Result<String, String> {
    let path = arg_str_any(args, &["path", "file_path"]).ok_or("缺少 path 参数")?;
    let (rel, full) = safe_existing(root, path)?;
    let meta = fs::metadata(&full).map_err(|_| "文件不存在".to_string())?;
    if !meta.is_file() {
        return Err("路径不是文件".into());
    }
    if meta.len() > MAX_READ_FILE_BYTES {
        return Err("文件过大，请用 bash 工具配合 head/sed 等分页查看".into());
    }
    let bytes = fs::read(&full).map_err(|_| "无法读取文件".to_string())?;
    let text = String::from_utf8(bytes.clone()).map_err(|_| "文件不是 UTF-8 文本".to_string())?;
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len().max(1);
    let start = args
        .get("start_line")
        .or_else(|| args.get("offset"))
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let requested_end = if let Some(end) = args.get("end_line").and_then(Value::as_u64) {
        end as usize
    } else if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
        start.saturating_add(limit.saturating_sub(1) as usize)
    } else {
        start.saturating_add(MAX_READ_LINES - 1)
    };
    if requested_end < start {
        return Err("结束行不能小于起始行".into());
    }
    let end = requested_end
        .min(total)
        .min(start.saturating_add(MAX_READ_LINES));
    if start > total {
        return Err("起始行超出文件末尾".into());
    }
    let mut body = String::new();
    let mut chars = 0usize;
    for line_no in start..=end {
        let line = format!(
            "{line_no}: {}\n",
            lines.get(line_no - 1).copied().unwrap_or("")
        );
        if chars + line.chars().count() > MAX_READ_CHARS {
            break;
        }
        chars += line.chars().count();
        body.push_str(&line);
    }
    Ok(json!({
        "ok": true,
        "path": rel,
        "version": sha256_hex(&bytes),
        "total_lines": total,
        "start_line": start,
        "end_line": end,
        "content": body
    })
    .to_string())
}

pub fn tool_write(
    root: &Path,
    args: &Value,
) -> Result<(String, Vec<WorkspaceChange>, Vec<Rollback>), String> {
    let raw_path = arg_str_any(args, &["path", "file_path"]).ok_or("缺少 path 参数")?;
    let content = arg_str(args, "content").ok_or("缺少 content 参数")?;
    if content.len() > MAX_WRITE_BYTES {
        return Err("文件内容超过 1 MiB".into());
    }
    let normalized = normalize_rel(raw_path)?;
    if normalized.is_empty() {
        return Err("文件路径不能为空".into());
    }
    let candidate = canonical_root(root)?.join(&normalized);
    let (rel, full, base_version, previous) = if fs::symlink_metadata(&candidate).is_ok() {
        let (rel, full, bytes) = existing_file(root, raw_path)?;
        if bytes.len() > MAX_WRITE_BYTES {
            return Err("目标文件超过 1 MiB，请用 bash 工具处理".into());
        }
        let base = sha256_hex(&bytes);
        (rel, full, Some(base), Some(bytes))
    } else {
        let (rel, full) = prepare_create_path(root, raw_path)?;
        (rel, full, None, None)
    };
    if let Some(expected) = arg_str_any(args, &["base_version", "baseVersion"]) {
        match &base_version {
            Some(actual) if actual == expected => {}
            _ => return Err("文件版本已变化或文件不存在，请重新读取后再写".into()),
        }
    }
    atomic_write(&full, content.as_bytes())?;
    let version = sha256_hex(content.as_bytes());
    let change = WorkspaceChange {
        path: rel.clone(),
        action: ChangeAction::Upsert,
        base_version,
        content: Some(content.to_owned()),
        content_type: Some("text/plain".into()),
    };
    Ok((
        json!({"ok": true, "path": rel, "version": version, "bytes": content.len()}).to_string(),
        vec![change],
        vec![Rollback {
            path: rel,
            previous,
        }],
    ))
}

pub fn tool_edit(
    root: &Path,
    args: &Value,
) -> Result<(String, Vec<WorkspaceChange>, Vec<Rollback>), String> {
    let raw_path = arg_str_any(args, &["path", "file_path"]).ok_or("缺少 path 参数")?;
    let old_string = arg_str_any(args, &["old_string", "old_str", "old_text"])
        .filter(|value| !value.is_empty())
        .ok_or("缺少 old_string 参数")?;
    let new_string =
        arg_str_any(args, &["new_string", "new_str", "new_text"]).ok_or("缺少 new_string 参数")?;
    let replace_all = args
        .get("replace_all")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (rel, full, bytes) = existing_file(root, raw_path)?;
    if bytes.len() > MAX_WRITE_BYTES {
        return Err("目标文件超过 1 MiB，请用 bash 工具处理".into());
    }
    let base_version = sha256_hex(&bytes);
    if let Some(expected) = arg_str_any(args, &["base_version", "baseVersion"])
        && expected != base_version
    {
        return Err("文件版本已变化，请重新读取后再编辑".into());
    }
    let text = String::from_utf8(bytes.clone()).map_err(|_| "文件不是 UTF-8 文本".to_string())?;
    let matches = text.matches(old_string).count();
    if matches == 0 {
        return Err(format!("{rel} 中找不到要替换的文本"));
    }
    if matches > 1 && !replace_all {
        return Err(format!(
            "{rel} 中有 {matches} 处匹配，请提供更长的上下文或设置 replace_all=true"
        ));
    }
    let updated = if replace_all {
        text.replace(old_string, new_string)
    } else {
        text.replacen(old_string, new_string, 1)
    };
    if updated.len() > MAX_WRITE_BYTES {
        return Err("修改后的文件超过 1 MiB".into());
    }
    atomic_write(&full, updated.as_bytes())?;
    let version = sha256_hex(updated.as_bytes());
    let change = WorkspaceChange {
        path: rel.clone(),
        action: ChangeAction::Upsert,
        base_version: Some(base_version),
        content: Some(updated),
        content_type: Some("text/plain".into()),
    };
    Ok((
        json!({
            "ok": true,
            "path": rel,
            "version": version,
            "replacements": if replace_all { matches } else { 1 }
        })
        .to_string(),
        vec![change],
        vec![Rollback {
            path: rel,
            previous: Some(bytes),
        }],
    ))
}

#[derive(Clone)]
struct FileSnapshot {
    hash: String,
    /// Bytes are kept for rollback when the file is within the commit limit.
    bytes: Option<Vec<u8>>,
}

fn snapshot_workspace(root: &Path) -> Result<BTreeMap<String, FileSnapshot>, String> {
    let canonical = canonical_root(root)?;
    let mut files = BTreeMap::new();
    let mut stack = vec![(String::new(), canonical)];
    while let Some((rel, dir)) = stack.pop() {
        let entries = fs::read_dir(&dir).map_err(|_| "无法读取工作空间".to_string())?;
        for item in entries.flatten() {
            let name = item.file_name().to_string_lossy().to_string();
            let Ok(meta) = fs::symlink_metadata(item.path()) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let child_rel = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if meta.is_dir() {
                // Git clones are runtime-only code, not files in the delegator's
                // project snapshot. Other .nexora content remains trackable.
                if child_rel != ".nexora/repositories" && !should_skip_dir(&name) {
                    stack.push((child_rel, item.path()));
                }
                continue;
            }
            if !meta.is_file() {
                continue;
            }
            let bytes = if meta.len() <= MAX_WRITE_BYTES as u64 {
                Some(fs::read(item.path()).map_err(|_| "无法读取工作空间文件".to_string())?)
            } else {
                None
            };
            let hash = match &bytes {
                Some(bytes) => sha256_hex(bytes),
                None => sha256_file(&item.path())?,
            };
            files.insert(child_rel, FileSnapshot { hash, bytes });
        }
    }
    Ok(files)
}

type WorkspaceDiff = (Vec<WorkspaceChange>, Vec<Rollback>, Vec<String>);

fn workspace_diff(
    before: &BTreeMap<String, FileSnapshot>,
    after: &BTreeMap<String, FileSnapshot>,
) -> Result<WorkspaceDiff, String> {
    let mut paths: BTreeSet<&str> = BTreeSet::new();
    paths.extend(before.keys().map(String::as_str));
    paths.extend(after.keys().map(String::as_str));
    let mut changes = Vec::new();
    let mut rollback = Vec::new();
    let mut changed = Vec::new();
    for path in paths {
        match (before.get(path), after.get(path)) {
            (Some(before_file), Some(after_file)) if before_file.hash == after_file.hash => {}
            (None, Some(after_file)) => {
                let content = after_file
                    .bytes
                    .as_ref()
                    .ok_or_else(|| format!("命令创建了过大文件 {path}，无法提交"))?;
                let text = std::str::from_utf8(content)
                    .map_err(|_| format!("命令创建了非文本文件 {path}，无法提交"))?;
                changes.push(WorkspaceChange {
                    path: path.to_owned(),
                    action: ChangeAction::Upsert,
                    base_version: None,
                    content: Some(text.to_owned()),
                    content_type: Some("text/plain".into()),
                });
                rollback.push(Rollback {
                    path: path.to_owned(),
                    previous: None,
                });
                changed.push(path.to_owned());
            }
            (Some(before_file), Some(after_file)) => {
                let content = after_file
                    .bytes
                    .as_ref()
                    .ok_or_else(|| format!("命令修改了过大文件 {path}，无法提交"))?;
                let previous = before_file
                    .bytes
                    .as_ref()
                    .ok_or_else(|| format!("命令修改了过大文件 {path}，无法安全回滚"))?;
                let text = std::str::from_utf8(content)
                    .map_err(|_| format!("命令产生了非文本文件 {path}，无法提交"))?;
                changes.push(WorkspaceChange {
                    path: path.to_owned(),
                    action: ChangeAction::Upsert,
                    base_version: Some(before_file.hash.clone()),
                    content: Some(text.to_owned()),
                    content_type: Some("text/plain".into()),
                });
                rollback.push(Rollback {
                    path: path.to_owned(),
                    previous: Some(previous.clone()),
                });
                changed.push(path.to_owned());
            }
            (Some(before_file), None) => {
                let previous = before_file
                    .bytes
                    .as_ref()
                    .ok_or_else(|| format!("命令删除了过大文件 {path}，无法安全回滚"))?;
                changes.push(WorkspaceChange {
                    path: path.to_owned(),
                    action: ChangeAction::Delete,
                    base_version: Some(before_file.hash.clone()),
                    content: None,
                    content_type: None,
                });
                rollback.push(Rollback {
                    path: path.to_owned(),
                    previous: Some(previous.clone()),
                });
                changed.push(path.to_owned());
            }
            (None, None) => {}
        }
        if changes.len() > MAX_BASH_CHANGES {
            return Err(format!(
                "一条命令修改了超过 {MAX_BASH_CHANGES} 个文件，请拆分为更小的命令"
            ));
        }
    }
    Ok((changes, rollback, changed))
}

fn restore_snapshot(
    root: &Path,
    before: &BTreeMap<String, FileSnapshot>,
    after: &BTreeMap<String, FileSnapshot>,
) {
    let Ok(canonical) = canonical_root(root) else {
        return;
    };
    for path in after.keys() {
        if !before.contains_key(path) {
            let _ = fs::remove_file(canonical.join(path));
        }
    }
    for (path, snapshot) in before {
        if let Some(bytes) = &snapshot.bytes {
            let target = canonical.join(path);
            if let Some(parent) = target.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let _ = atomic_write(&target, bytes);
        }
    }
}

pub fn restore_rollback(root: &Path, rollback: &[Rollback]) {
    let canonical_root = match canonical_root(root) {
        Ok(value) => value,
        Err(_) => return,
    };
    for item in rollback.iter().rev() {
        let path = canonical_root.join(&item.path);
        match &item.previous {
            Some(bytes) => {
                let _ = atomic_write(&path, bytes);
            }
            None => {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

pub async fn tool_bash(
    root: &Path,
    args: &Value,
    tasks: &TaskManager,
    call_id: &str,
) -> Result<LocalOutput, ToolFailure> {
    let command = arg_str_any(args, &["command", "cmd"])
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ToolFailure::new("invalid_arguments", "缺少 command 参数"))?;
    if command.chars().count() > 20_000 {
        return Err(ToolFailure::new("invalid_arguments", "命令过长"));
    }
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(DEFAULT_BASH_TIMEOUT_MS)
        .clamp(100, MAX_BASH_TIMEOUT_MS);
    let background = args
        .get("run_in_background")
        .or_else(|| args.get("background"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let workdir = arg_str_any(args, &["workdir", "cwd"]).unwrap_or("");
    let (rel_workdir, directory) = safe_existing(root, workdir)
        .map_err(|message| ToolFailure::new("invalid_arguments", message))?;
    if !directory.is_dir() {
        return Err(ToolFailure::new("invalid_arguments", "workdir 不是目录"));
    }
    let spec = SpawnSpec {
        command: command.to_owned(),
        directory,
        workdir: rel_workdir,
        mode: if background {
            TaskMode::Async
        } else {
            TaskMode::Sync
        },
        timeout: Duration::from_millis(timeout_ms),
        tool_call_id: Some(call_id.to_owned()),
    };
    if background {
        // Background tasks never take part in the automatic workspace
        // diff/commit: concurrent writers would corrupt the before/after
        // snapshot of foreground commands.
        let task_id = tasks
            .spawn(spec)
            .map_err(|message| ToolFailure::new("command_spawn_failed", message))?;
        return Ok(LocalOutput::Message(
            json!({
                "ok": true,
                "task_id": task_id,
                "state": "running",
                "background": true,
                "note": "命令已在后台运行。用 task_output 查看输出、task_stop 停止、task_list 查看全部任务。后台任务的文件变更不会自动提交到工作空间，需要持久化时请在任务结束后用 write/edit 或同步 bash 完成。",
            })
            .to_string(),
        ));
    }

    let before = snapshot_workspace(root)
        .map_err(|message| ToolFailure::new("workspace_snapshot_failed", message))?;
    let task_id = tasks
        .spawn(spec)
        .map_err(|message| ToolFailure::new("command_spawn_failed", message))?;
    let done = tasks
        .wait(task_id)
        .await
        .ok_or_else(|| ToolFailure::new("internal_error", "命令任务已被清理"))?;
    // While other (background) tasks are running, rolling the workspace back
    // could revert files they are still writing. Skip the restore then.
    let can_restore = !tasks.has_running();
    if matches!(done.state, TaskState::TimedOut | TaskState::Cancelled) {
        if can_restore {
            let after = snapshot_workspace(root).unwrap_or_default();
            restore_snapshot(root, &before, &after);
        }
        return if done.state == TaskState::TimedOut {
            Err(ToolFailure::new(
                "command_timeout",
                format!("命令超过 {timeout_ms} 毫秒，已终止（task_id: {task_id}）"),
            ))
        } else {
            Err(ToolFailure::new(
                "command_cancelled",
                format!("命令已被停止（task_id: {task_id}）"),
            ))
        };
    }
    let after = snapshot_workspace(root)
        .map_err(|message| ToolFailure::new("workspace_snapshot_failed", message))?;
    let (changes, rollback, changed) = match workspace_diff(&before, &after) {
        Ok(value) => value,
        Err(message) => {
            if can_restore {
                restore_snapshot(root, &before, &after);
            }
            return Err(ToolFailure::new("workspace_change_unsupported", message));
        }
    };
    // Output buffers are already redacted by the task readers.
    let (stdout, stdout_truncated) = truncate_output(&done.stdout, MAX_BASH_OUTPUT_CHARS);
    let (stderr, stderr_truncated) = truncate_output(&done.stderr, MAX_BASH_OUTPUT_CHARS);
    let exit_code = done.exit_code;
    let mut result = json!({
        "ok": exit_code == Some(0),
        "task_id": task_id,
        "state": done.state.as_str(),
        "exit_code": exit_code,
        "stdout": stdout,
        "stderr": stderr,
        "truncated": stdout_truncated || stderr_truncated,
        "duration_ms": done.duration_ms,
    });
    if !changed.is_empty() {
        result["changed"] = json!(changed);
    }
    let content = result.to_string();
    if changes.is_empty() {
        Ok(LocalOutput::Message(content))
    } else {
        Ok(LocalOutput::Patch {
            content,
            changes,
            rollback,
        })
    }
}

fn task_arg_id(args: &Value) -> Result<Uuid, ToolFailure> {
    let raw = arg_str_any(args, &["task_id", "id"])
        .ok_or_else(|| ToolFailure::new("invalid_arguments", "缺少 task_id 参数"))?;
    Uuid::parse_str(raw).map_err(|_| ToolFailure::new("invalid_arguments", "task_id 不是有效 UUID"))
}

fn task_view_json(snapshot: &TaskSnapshot, with_output: bool) -> Value {
    let mut value = json!({
        "task_id": snapshot.task_id,
        "tool_call_id": snapshot.tool_call_id,
        "command": snapshot.command,
        "workdir": snapshot.workdir,
        "mode": snapshot.mode,
        "state": snapshot.state.as_str(),
        "pid": snapshot.pid,
        "exit_code": snapshot.exit_code,
        "duration_ms": snapshot.duration_ms,
        "started_at": snapshot.started_at,
        "finished_at": snapshot.finished_at,
    });
    if with_output {
        let (stdout, stdout_truncated) = truncate_output(&snapshot.stdout, MAX_BASH_OUTPUT_CHARS);
        let (stderr, stderr_truncated) = truncate_output(&snapshot.stderr, MAX_BASH_OUTPUT_CHARS);
        value["stdout"] = json!(stdout);
        value["stderr"] = json!(stderr);
        value["truncated"] = json!(stdout_truncated || stderr_truncated);
    }
    value
}

fn tool_task_list(tasks: &TaskManager) -> String {
    let list = tasks.list();
    json!({
        "ok": true,
        "tasks": list.iter().map(|task| task_view_json(task, false)).collect::<Vec<_>>(),
    })
    .to_string()
}

fn tool_task_output(tasks: &TaskManager, args: &Value) -> Result<String, ToolFailure> {
    let task_id = task_arg_id(args)?;
    let snapshot = tasks
        .snapshot(task_id)
        .ok_or_else(|| ToolFailure::new("task_not_found", "任务不存在或已被清理"))?;
    Ok(task_view_json(&snapshot, true).to_string())
}

fn tool_task_stop(tasks: &TaskManager, args: &Value) -> Result<String, ToolFailure> {
    let task_id = task_arg_id(args)?;
    if tasks.stop(task_id) {
        return Ok(
            json!({"ok": true, "task_id": task_id, "state": "cancelling", "note": "已请求停止，任务将很快结束"})
                .to_string(),
        );
    }
    match tasks.snapshot(task_id) {
        Some(snapshot) => Ok(json!({
            "ok": false,
            "code": "task_not_running",
            "task_id": task_id,
            "state": snapshot.state.as_str(),
            "error": "任务已结束，无需停止",
        })
        .to_string()),
        None => Err(ToolFailure::new("task_not_found", "任务不存在或已被清理")),
    }
}

pub fn tool_update_plan(args: &Value) -> Result<String, ToolFailure> {
    let steps = args
        .get("steps")
        .and_then(Value::as_array)
        .filter(|steps| !steps.is_empty() && steps.len() <= 20)
        .ok_or_else(|| ToolFailure::new("invalid_arguments", "计划应包含 1 到 20 个步骤"))?;
    let mut ids = BTreeSet::new();
    let mut active = 0;
    let mut normalized = Vec::with_capacity(steps.len());
    for step in steps {
        let id = step
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let title = step
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let status = step
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if id.is_empty() || title.is_empty() || !ids.insert(id) {
            return Err(ToolFailure::new(
                "invalid_arguments",
                "步骤 ID 必须唯一，ID 和标题不能为空",
            ));
        }
        if !matches!(status, "pending" | "in_progress" | "completed") {
            return Err(ToolFailure::new("invalid_arguments", "步骤状态无效"));
        }
        active += usize::from(status == "in_progress");
        normalized.push(json!({"id": id, "title": title, "status": status}));
    }
    if active > 1 {
        return Err(ToolFailure::new(
            "invalid_arguments",
            "只能有一个进行中的步骤",
        ));
    }
    Ok(json!({"ok": true, "steps": normalized}).to_string())
}

pub async fn execute_local(
    root: &Path,
    name: &str,
    args: &Value,
    tasks: &TaskManager,
    call_id: &str,
) -> Result<LocalOutput, ToolFailure> {
    match name {
        "read" => tool_read(root, args)
            .map(LocalOutput::Message)
            .map_err(ToolFailure::failed),
        "write" => tool_write(root, args)
            .map(|(content, changes, rollback)| LocalOutput::Patch {
                content,
                changes,
                rollback,
            })
            .map_err(ToolFailure::failed),
        "update_plan" => tool_update_plan(args).map(LocalOutput::Message),
        "edit" => tool_edit(root, args)
            .map(|(content, changes, rollback)| LocalOutput::Patch {
                content,
                changes,
                rollback,
            })
            .map_err(ToolFailure::failed),
        "bash" => tool_bash(root, args, tasks, call_id).await,
        "task_list" => Ok(LocalOutput::Message(tool_task_list(tasks))),
        "task_output" => tool_task_output(tasks, args).map(LocalOutput::Message),
        "task_stop" => tool_task_stop(tasks, args).map(LocalOutput::Message),
        _ => Err(ToolFailure::new("unknown_tool", "工具不在本地实现中")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_workspace() -> PathBuf {
        let path = std::env::temp_dir().join(format!("nexora-agent-rt-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn path_escape_and_symlink_are_rejected() {
        assert!(normalize_rel("../x").is_err());
        assert!(normalize_rel("/etc/passwd").is_err());
        assert!(normalize_rel(".git/config").is_err());
        let root = temp_workspace();
        let outside = std::env::temp_dir().join(format!("nexora-out-{}", Uuid::new_v4()));
        fs::write(&outside, b"secret").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        assert!(safe_existing(&root, "link").is_err());
        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_file(&outside);
    }

    #[test]
    fn plan_validates_and_normalizes_steps() {
        let output = tool_update_plan(&json!({"steps": [
            {"id": " inspect ", "title": " 检查实现 ", "status": "completed"},
            {"id": "change", "title": "修改代码", "status": "in_progress"}
        ]}))
        .unwrap();
        let value: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(value["steps"][0]["id"], "inspect");
        assert_eq!(value["steps"][0]["title"], "检查实现");
        assert!(
            tool_update_plan(&json!({"steps": [
                {"id": "same", "title": "一", "status": "pending"},
                {"id": "same", "title": "二", "status": "pending"}
            ]}))
            .is_err()
        );
        assert!(
            tool_update_plan(&json!({"steps": [
                {"id": "one", "title": "一", "status": "in_progress"},
                {"id": "two", "title": "二", "status": "in_progress"}
            ]}))
            .is_err()
        );
    }

    #[test]
    fn read_supports_line_ranges_and_versions() {
        let root = temp_workspace();
        fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        let content = tool_read(
            &root,
            &json!({"path": "a.txt", "start_line": 2, "end_line": 2}),
        )
        .unwrap();
        let value: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(value["content"], "2: two\n");
        assert_eq!(value["total_lines"], 3);
        assert_eq!(value["version"], sha256_hex(b"one\ntwo\nthree\n"));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn write_then_edit_roundtrip_returns_changes_and_rollback() {
        let root = temp_workspace();
        let (content, changes, rollback) = tool_write(
            &root,
            &json!({"path": "dir/a.txt", "content": "one\ntwo\n"}),
        )
        .unwrap();
        assert!(content.contains("\"ok\":true"));
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].base_version, None);
        assert_eq!(
            fs::read_to_string(root.join("dir/a.txt")).unwrap(),
            "one\ntwo\n"
        );
        assert_eq!(rollback.len(), 1);
        let old_version = sha256_hex(b"one\ntwo\n");
        let (content, changes, _) = tool_edit(
            &root,
            &json!({
                "path": "dir/a.txt",
                "old_string": "one",
                "new_string": "ONE",
                "base_version": old_version
            }),
        )
        .unwrap();
        assert!(content.contains("\"replacements\":1"));
        assert_eq!(
            changes[0].base_version.as_deref(),
            Some(sha256_hex(b"one\ntwo\n").as_str())
        );
        assert_eq!(
            fs::read_to_string(root.join("dir/a.txt")).unwrap(),
            "ONE\ntwo\n"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn edit_rejects_ambiguous_matches_unless_replace_all() {
        let root = temp_workspace();
        fs::write(root.join("a.txt"), "x x").unwrap();
        assert!(
            tool_edit(
                &root,
                &json!({"path": "a.txt", "old_string": "x", "new_string": "y"})
            )
            .is_err()
        );
        tool_edit(
            &root,
            &json!({"path": "a.txt", "old_string": "x", "new_string": "y", "replace_all": true}),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "y y");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn snapshots_exclude_only_the_managed_repository_directory() {
        let root = temp_workspace();
        fs::create_dir_all(root.join(".nexora/repositories/repo/.git")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join(".nexora/repositories/repo/a.txt"), "code").unwrap();
        fs::write(root.join(".nexora/repositories/repo/.git/config"), "secret").unwrap();
        fs::write(root.join(".nexora/notes.txt"), "keep").unwrap();
        fs::write(root.join("src/a.txt"), "keep").unwrap();
        let snapshot = snapshot_workspace(&root).unwrap();
        assert!(snapshot.contains_key(".nexora/notes.txt"));
        assert!(snapshot.contains_key("src/a.txt"));
        assert!(
            !snapshot
                .keys()
                .any(|path| path.starts_with(".nexora/repositories/"))
        );
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn bash_reports_output_and_commits_file_changes() {
        let root = temp_workspace();
        let tasks = TaskManager::new();
        let result = execute_local(
            &root,
            "bash",
            &json!({"command": "printf 'hello' > made.txt; printf done"}),
            &tasks,
            "call_1",
        )
        .await
        .unwrap();
        match result {
            LocalOutput::Patch {
                content, changes, ..
            } => {
                let value: Value = serde_json::from_str(&content).unwrap();
                assert_eq!(value["exit_code"], 0);
                assert_eq!(value["stdout"], "done");
                assert_eq!(value["state"], "succeeded");
                assert!(value["task_id"].is_string());
                assert!(
                    value["changed"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|p| p == "made.txt")
                );
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].path, "made.txt");
                assert_eq!(changes[0].content.as_deref(), Some("hello"));
            }
            other => panic!("expected patch output, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(root.join("made.txt")).unwrap(), "hello");
        let _ = fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn background_bash_returns_task_and_supports_output_and_stop() {
        let root = temp_workspace();
        let tasks = TaskManager::new();
        let result = execute_local(
            &root,
            "bash",
            &json!({"command": "printf begun; sleep 30", "run_in_background": true}),
            &tasks,
            "call_bg",
        )
        .await
        .unwrap();
        let LocalOutput::Message(content) = result else {
            panic!("background bash must return a message");
        };
        let value: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["state"], "running");
        let task_id = value["task_id"].as_str().unwrap().to_owned();

        tokio::time::sleep(Duration::from_millis(200)).await;
        let list: Value = serde_json::from_str(&match execute_local(
            &root,
            "task_list",
            &json!({}),
            &tasks,
            "call_list",
        )
        .await
        .unwrap()
        {
            LocalOutput::Message(content) => content,
            other => panic!("unexpected {other:?}"),
        })
        .unwrap();
        assert_eq!(list["tasks"].as_array().unwrap().len(), 1);
        assert_eq!(list["tasks"][0]["state"], "running");

        let output: Value = serde_json::from_str(&match execute_local(
            &root,
            "task_output",
            &json!({"task_id": task_id}),
            &tasks,
            "call_out",
        )
        .await
        .unwrap()
        {
            LocalOutput::Message(content) => content,
            other => panic!("unexpected {other:?}"),
        })
        .unwrap();
        assert_eq!(output["stdout"], "begun");

        let stopped: Value = serde_json::from_str(&match execute_local(
            &root,
            "task_stop",
            &json!({"task_id": task_id}),
            &tasks,
            "call_stop",
        )
        .await
        .unwrap()
        {
            LocalOutput::Message(content) => content,
            other => panic!("unexpected {other:?}"),
        })
        .unwrap();
        assert_eq!(stopped["ok"], true);
        let done = tasks
            .wait(Uuid::parse_str(&task_id).unwrap())
            .await
            .unwrap();
        assert_eq!(done.state, TaskState::Cancelled);
        // Stopping twice reports the terminal state instead of failing.
        let again = execute_local(
            &root,
            "task_stop",
            &json!({"task_id": task_id}),
            &tasks,
            "call_stop2",
        )
        .await
        .unwrap();
        let LocalOutput::Message(content) = again else {
            panic!("expected message");
        };
        let again: Value = serde_json::from_str(&content).unwrap();
        assert_eq!(again["code"], "task_not_running");
        let _ = fs::remove_dir_all(&root);
    }
}
