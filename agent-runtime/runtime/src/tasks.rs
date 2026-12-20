//! Managed bash command tasks. Every bash invocation (sync or async) is
//! registered here with its own process group, bounded output buffers and a
//! terminal state, so the model, the manager and the frontend can list,
//! inspect and stop individual commands. `shutdown_all` kills every remaining
//! process group before the runtime process exits.

use chrono::{DateTime, Utc};
use nexora_agent_protocol::{
    RuntimeEvent, TaskFinishedPayload, TaskMode, TaskOutputPayload, TaskStartedPayload, TaskState,
};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{io::AsyncReadExt, sync::Notify};
use uuid::Uuid;

/// Retained tasks per run; the oldest terminal tasks are evicted first.
const MAX_TASKS: usize = 100;
/// Concurrent running commands per run.
const MAX_RUNNING_TASKS: usize = 8;
/// Per-stream and combined output buffer caps (characters, right-truncated).
const OUTPUT_CAP_CHARS: usize = 64 * 1024;
/// Maximum output delta reported per task per drain batch.
const DRAIN_DELTA_CHARS: usize = 4_000;
/// Grace between SIGTERM and SIGKILL when stopping a task.
const STOP_GRACE: Duration = Duration::from_secs(2);

pub struct SpawnSpec {
    pub command: String,
    /// Canonical, already validated absolute working directory.
    pub directory: PathBuf,
    /// Workspace-relative workdir for display/reporting.
    pub workdir: String,
    pub mode: TaskMode,
    pub timeout: Duration,
    pub tool_call_id: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TaskSnapshot {
    pub task_id: Uuid,
    pub tool_call_id: Option<String>,
    pub command: String,
    pub workdir: String,
    pub mode: TaskMode,
    pub state: TaskState,
    pub pid: Option<u32>,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
}

struct Task {
    id: Uuid,
    tool_call_id: Option<String>,
    command: String,
    workdir: String,
    mode: TaskMode,
    state: TaskState,
    pid: Option<u32>,
    started_at: DateTime<Utc>,
    started: Instant,
    finished_at: Option<DateTime<Utc>>,
    exit_code: Option<i32>,
    duration_ms: u64,
    stdout: String,
    stderr: String,
    /// Combined (stdout + stderr in arrival order) output, right-truncated.
    combined: String,
    /// Characters of `combined` already reported via `task_output`.
    reported: usize,
    cancel_requested: bool,
}

impl Task {
    fn snapshot(&self) -> TaskSnapshot {
        TaskSnapshot {
            task_id: self.id,
            tool_call_id: self.tool_call_id.clone(),
            command: self.command.clone(),
            workdir: self.workdir.clone(),
            mode: self.mode,
            state: self.state,
            pid: self.pid,
            started_at: self.started_at,
            finished_at: self.finished_at,
            exit_code: self.exit_code,
            duration_ms: if self.state.is_terminal() {
                self.duration_ms
            } else {
                self.started.elapsed().as_millis() as u64
            },
            stdout: self.stdout.clone(),
            stderr: self.stderr.clone(),
        }
    }
}

#[derive(Default)]
struct State {
    tasks: Vec<Task>,
    pending: Vec<RuntimeEvent>,
}

struct Inner {
    state: Mutex<State>,
    notify: Notify,
}

#[derive(Clone)]
pub struct TaskManager {
    inner: Arc<Inner>,
}

impl Default for TaskManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskManager {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Inner {
                state: Mutex::new(State::default()),
                notify: Notify::new(),
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    pub fn running_count(&self) -> usize {
        self.lock()
            .tasks
            .iter()
            .filter(|task| task.state == TaskState::Running)
            .count()
    }

    pub fn has_running(&self) -> bool {
        self.running_count() > 0
    }

    pub fn list(&self) -> Vec<TaskSnapshot> {
        // Running tasks first, then most recently started terminal tasks.
        let state = self.lock();
        let mut snapshots: Vec<&Task> = state.tasks.iter().collect();
        snapshots
            .sort_by_key(|task| (task.state.is_terminal(), std::cmp::Reverse(task.started_at)));
        snapshots.iter().map(|task| task.snapshot()).collect()
    }

    pub fn snapshot(&self, task_id: Uuid) -> Option<TaskSnapshot> {
        self.lock()
            .tasks
            .iter()
            .find(|task| task.id == task_id)
            .map(Task::snapshot)
    }

    /// Spawns the command in its own process group and registers it as a
    /// task. The returned id is immediately queryable/stoppable; completion
    /// is observed through `wait`, `snapshot` or the drained task events.
    pub fn spawn(&self, spec: SpawnSpec) -> Result<Uuid, String> {
        {
            let mut state = self.lock();
            if state
                .tasks
                .iter()
                .filter(|task| task.state == TaskState::Running)
                .count()
                >= MAX_RUNNING_TASKS
            {
                return Err(format!(
                    "同时运行的命令任务已达上限 {MAX_RUNNING_TASKS}，请先停止或等待完成"
                ));
            }
            while state.tasks.len() >= MAX_TASKS {
                match state.tasks.iter().position(|task| task.state.is_terminal()) {
                    Some(index) => {
                        state.tasks.remove(index);
                    }
                    None => break,
                }
            }
        }

        let shell = if Path::new("/bin/bash").exists() {
            "/bin/bash"
        } else {
            "/bin/sh"
        };
        let mut command = tokio::process::Command::new(shell);
        command
            .arg("-c")
            .arg(&spec.command)
            .current_dir(&spec.directory)
            .env_clear()
            .env(
                "PATH",
                std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into()),
            )
            .env(
                "HOME",
                std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()),
            )
            .env("LANG", "C.UTF-8")
            .env("TERM", "dumb")
            .env("TMPDIR", "/tmp");
        for (name, value) in crate::git::bash_environment() {
            command.env(name, value);
        }
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Each command leads its own process group so stop/timeout/shutdown
        // also reaches grandchildren spawned by the shell.
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .spawn()
            .map_err(|error| format!("无法执行 bash：{error}"))?;
        let pid = child.id();
        let task_id = Uuid::new_v4();
        {
            let mut state = self.lock();
            state.tasks.push(Task {
                id: task_id,
                tool_call_id: spec.tool_call_id.clone(),
                command: spec.command.clone(),
                workdir: spec.workdir.clone(),
                mode: spec.mode,
                state: TaskState::Running,
                pid,
                started_at: Utc::now(),
                started: Instant::now(),
                finished_at: None,
                exit_code: None,
                duration_ms: 0,
                stdout: String::new(),
                stderr: String::new(),
                combined: String::new(),
                reported: 0,
                cancel_requested: false,
            });
            state
                .pending
                .push(RuntimeEvent::TaskStarted(TaskStartedPayload {
                    task_id,
                    tool_call_id: spec.tool_call_id.clone(),
                    command: spec.command.clone(),
                    workdir: spec.workdir.clone(),
                    mode: spec.mode,
                    pid,
                }));
        }
        tracing::info!(
            task_id = %task_id,
            pid = pid,
            mode = ?spec.mode,
            "命令任务已启动"
        );

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let out_handle =
            stdout.map(|stream| tokio::spawn(read_output(self.clone(), task_id, stream, false)));
        let err_handle =
            stderr.map(|stream| tokio::spawn(read_output(self.clone(), task_id, stream, true)));
        let manager = self.clone();
        tokio::spawn(async move {
            let waited = tokio::time::timeout(spec.timeout, child.wait()).await;
            let (exit_code, timed_out) = match waited {
                Ok(Ok(status)) => (status.code(), false),
                Ok(Err(error)) => {
                    tracing::warn!(task_id = %task_id, "等待命令任务失败：{error}");
                    (None, false)
                }
                Err(_) => {
                    if let Some(pid) = pid {
                        signal_group(pid, Signal::Kill);
                    }
                    (
                        child.wait().await.ok().and_then(|status| status.code()),
                        true,
                    )
                }
            };
            // Drain the readers briefly so trailing output is not lost.
            let _ = tokio::time::timeout(Duration::from_millis(500), async {
                if let Some(handle) = out_handle {
                    let _ = handle.await;
                }
                if let Some(handle) = err_handle {
                    let _ = handle.await;
                }
            })
            .await;
            manager.finish(task_id, exit_code, timed_out);
        });
        Ok(task_id)
    }

    /// Requests a cooperative stop: SIGTERM to the process group, SIGKILL
    /// after a grace period. The monitor task records the terminal state.
    pub fn stop(&self, task_id: Uuid) -> bool {
        let pid = {
            let mut state = self.lock();
            let Some(task) = state
                .tasks
                .iter_mut()
                .find(|task| task.id == task_id && task.state == TaskState::Running)
            else {
                return false;
            };
            task.cancel_requested = true;
            task.pid
        };
        if let Some(pid) = pid {
            signal_group(pid, Signal::Term);
            let manager = self.clone();
            tokio::spawn(async move {
                tokio::time::sleep(STOP_GRACE).await;
                let still_running = manager
                    .lock()
                    .tasks
                    .iter()
                    .any(|task| task.id == task_id && task.state == TaskState::Running);
                if still_running {
                    signal_group(pid, Signal::Kill);
                }
            });
        }
        tracing::info!(task_id = %task_id, "命令任务已请求停止");
        true
    }

    /// Waits for the terminal state of a task. `None` means the task id is
    /// unknown (or was evicted).
    pub async fn wait(&self, task_id: Uuid) -> Option<TaskSnapshot> {
        loop {
            let notified = self.inner.notify.notified();
            {
                let state = self.lock();
                let task = state.tasks.iter().find(|task| task.id == task_id)?;
                if task.state.is_terminal() {
                    return Some(task.snapshot());
                }
            }
            notified.await;
        }
    }

    /// Events not yet reported to the manager: lifecycle events plus
    /// throttled output deltas for tasks that are still running.
    pub fn drain_events(&self) -> Vec<RuntimeEvent> {
        let mut state = self.lock();
        let mut events: Vec<RuntimeEvent> = std::mem::take(&mut state.pending);
        for task in state
            .tasks
            .iter_mut()
            .filter(|task| task.state == TaskState::Running)
        {
            let total = task.combined.chars().count();
            if task.reported < total {
                let delta: String = task
                    .combined
                    .chars()
                    .skip(task.reported)
                    .take(DRAIN_DELTA_CHARS)
                    .collect();
                task.reported += delta.chars().count();
                events.push(RuntimeEvent::TaskOutput(TaskOutputPayload {
                    task_id: task.id,
                    delta,
                }));
            }
        }
        events
    }

    /// Kills every running task (SIGTERM, then SIGKILL after the grace
    /// period) and waits briefly for the monitors to record terminal states.
    /// Called on every runtime exit path, including signal-driven shutdown.
    pub async fn shutdown_all(&self) {
        let running: Vec<Uuid> = self
            .lock()
            .tasks
            .iter()
            .filter(|task| task.state == TaskState::Running)
            .map(|task| task.id)
            .collect();
        if running.is_empty() {
            return;
        }
        tracing::info!(tasks = running.len(), "退出前清理命令任务");
        for task_id in running {
            self.stop(task_id);
        }
        let deadline = Instant::now() + STOP_GRACE + Duration::from_secs(2);
        while self.has_running() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn finish(&self, task_id: Uuid, exit_code: Option<i32>, timed_out: bool) {
        let mut state = self.lock();
        let mut events = Vec::new();
        {
            let Some(task) = state.tasks.iter_mut().find(|task| task.id == task_id) else {
                return;
            };
            if task.state.is_terminal() {
                return;
            }
            task.state = if timed_out {
                TaskState::TimedOut
            } else if task.cancel_requested {
                TaskState::Cancelled
            } else if exit_code == Some(0) {
                TaskState::Succeeded
            } else {
                TaskState::Failed
            };
            task.exit_code = exit_code;
            task.finished_at = Some(Utc::now());
            task.duration_ms = task.started.elapsed().as_millis() as u64;
            // Flush the remaining combined output before the finish event so
            // the manager's retained output is complete even without any
            // heartbeat in between.
            let total = task.combined.chars().count();
            if task.reported < total {
                let delta: String = task.combined.chars().skip(task.reported).collect();
                task.reported = total;
                events.push(RuntimeEvent::TaskOutput(TaskOutputPayload {
                    task_id,
                    delta,
                }));
            }
            events.push(RuntimeEvent::TaskFinished(TaskFinishedPayload {
                task_id,
                tool_call_id: task.tool_call_id.clone(),
                state: task.state,
                exit_code: task.exit_code,
                duration_ms: task.duration_ms,
            }));
        }
        state.pending.extend(events);
        drop(state);
        self.inner.notify.notify_waiters();
        tracing::info!(
            task_id = %task_id,
            exit_code = exit_code,
            timed_out = timed_out,
            "命令任务已结束"
        );
    }
}

async fn read_output<R>(manager: TaskManager, task_id: Uuid, mut stream: R, is_stderr: bool)
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut buffer = [0u8; 8192];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                let text = crate::git::redact(&String::from_utf8_lossy(&buffer[..read]));
                if text.is_empty() {
                    continue;
                }
                let mut state = manager.lock();
                let Some(task) = state.tasks.iter_mut().find(|task| task.id == task_id) else {
                    break;
                };
                push_capped(&mut task.combined, &text);
                // The combined buffer is right-truncated; keep the reported
                // cursor consistent with the characters still retained.
                let total = task.combined.chars().count();
                task.reported = task.reported.min(total);
                let target = if is_stderr {
                    &mut task.stderr
                } else {
                    &mut task.stdout
                };
                push_capped(target, &text);
            }
        }
    }
}

/// Appends and keeps only the newest `OUTPUT_CAP_CHARS` characters. Returns
/// the number of characters dropped from the front.
fn push_capped(buffer: &mut String, text: &str) -> usize {
    buffer.push_str(text);
    let len = buffer.chars().count();
    if len <= OUTPUT_CAP_CHARS {
        return 0;
    }
    let drop = len - OUTPUT_CAP_CHARS;
    *buffer = buffer.chars().skip(drop).collect();
    drop
}

enum Signal {
    Term,
    Kill,
}

/// Signals the whole process group led by `pid` (spawned with
/// `process_group(0)`), so shell grandchildren are included.
#[cfg(unix)]
fn signal_group(pid: u32, signal: Signal) {
    let raw = match signal {
        Signal::Term => libc::SIGTERM,
        Signal::Kill => libc::SIGKILL,
    };
    // Negative pid addresses the process group. Failure (already reaped)
    // is harmless here.
    unsafe {
        libc::kill(-(pid as i32), raw);
    }
}

#[cfg(not(unix))]
fn signal_group(_pid: u32, _signal: Signal) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(command: &str, mode: TaskMode) -> SpawnSpec {
        SpawnSpec {
            command: command.into(),
            directory: std::env::temp_dir(),
            workdir: String::new(),
            mode,
            timeout: Duration::from_secs(10),
            tool_call_id: Some("call_test".into()),
        }
    }

    #[tokio::test]
    async fn sync_task_captures_output_and_exit_code() {
        let manager = TaskManager::new();
        let id = manager
            .spawn(spec("printf out; printf err 1>&2", TaskMode::Sync))
            .unwrap();
        let done = manager.wait(id).await.unwrap();
        assert_eq!(done.state, TaskState::Succeeded);
        assert_eq!(done.exit_code, Some(0));
        assert_eq!(done.stdout, "out");
        assert_eq!(done.stderr, "err");
        let events = manager.drain_events();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::TaskStarted(_)))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event, RuntimeEvent::TaskFinished(_)))
        );
    }

    #[tokio::test]
    async fn async_task_is_listed_and_reports_output_delta() {
        let manager = TaskManager::new();
        let id = manager
            .spawn(spec("printf hello; sleep 5", TaskMode::Async))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let list = manager.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, TaskState::Running);
        assert!(manager.has_running());
        let events = manager.drain_events();
        assert!(events.iter().any(|event| matches!(
            event,
            RuntimeEvent::TaskOutput(payload) if payload.task_id == id && payload.delta.contains("hello")
        )));
        assert!(manager.stop(id));
        let done = manager.wait(id).await.unwrap();
        assert_eq!(done.state, TaskState::Cancelled);
        assert!(!manager.has_running());
    }

    #[tokio::test]
    async fn stop_kills_the_whole_process_group() {
        let manager = TaskManager::new();
        // The grandchild outlives a naive direct-child kill; its pid is
        // written to a file so the test can check it is gone.
        let marker = std::env::temp_dir().join(format!("nexora-task-{}", Uuid::new_v4()));
        let id = manager
            .spawn(spec(
                &format!("sleep 60 & echo $! > {}; wait", marker.display()),
                TaskMode::Async,
            ))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let grandchild: i32 = std::fs::read_to_string(&marker)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(manager.stop(id));
        let done = manager.wait(id).await.unwrap();
        assert_eq!(done.state, TaskState::Cancelled);
        // Give the SIGKILL escalation a moment, then the grandchild must be
        // dead (kill with signal 0 only probes existence).
        tokio::time::sleep(STOP_GRACE + Duration::from_millis(500)).await;
        let alive = unsafe { libc::kill(grandchild, 0) } == 0;
        assert!(!alive, "grandchild {grandchild} survived the task stop");
        let _ = std::fs::remove_file(&marker);
    }

    #[tokio::test]
    async fn timeout_marks_task_timed_out() {
        let manager = TaskManager::new();
        let mut spec = spec("sleep 30", TaskMode::Sync);
        spec.timeout = Duration::from_millis(200);
        let id = manager.spawn(spec).unwrap();
        let done = manager.wait(id).await.unwrap();
        assert_eq!(done.state, TaskState::TimedOut);
    }

    #[tokio::test]
    async fn shutdown_all_stops_every_running_task() {
        let manager = TaskManager::new();
        let first = manager.spawn(spec("sleep 30", TaskMode::Async)).unwrap();
        let second = manager.spawn(spec("sleep 30", TaskMode::Async)).unwrap();
        manager.shutdown_all().await;
        assert_eq!(
            manager.wait(first).await.unwrap().state,
            TaskState::Cancelled
        );
        assert_eq!(
            manager.wait(second).await.unwrap().state,
            TaskState::Cancelled
        );
        assert!(!manager.has_running());
    }

    #[tokio::test]
    async fn running_task_limit_is_enforced() {
        let manager = TaskManager::new();
        let mut ids = Vec::new();
        for _ in 0..MAX_RUNNING_TASKS {
            ids.push(manager.spawn(spec("sleep 30", TaskMode::Async)).unwrap());
        }
        assert!(manager.spawn(spec("sleep 1", TaskMode::Async)).is_err());
        manager.shutdown_all().await;
        for id in ids {
            assert!(manager.wait(id).await.unwrap().state.is_terminal());
        }
    }
}
