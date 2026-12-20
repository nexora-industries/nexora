import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  Bot,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Copy,
  Eye,
  ExternalLink,
  FileText,
  Folder,
  FolderCog,
  FolderGit2,
  FolderOpen,
  FolderSearch,
  History,
  Info,
  LoaderCircle,
  LockKeyhole,
  MessageSquareText,
  PanelRight,
  Paperclip,
  Pencil,
  Plus,
  ListChecks,
  RefreshCw,
  RotateCcw,
  Save,
  Search,
  Send,
  Sparkles,
  Square,
  Terminal,
  Trash2,
  TriangleAlert,
  Undo2,
  User,
  Users,
  X,
} from "lucide-react";
import {
  type CSSProperties,
  type FormEvent,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { Link, useLocation, useNavigate } from "react-router-dom";
import { AgentWorkspaceLayout } from "../app/agent-workspace-layout";
import type { nav } from "../app/nav";
import { Feedback } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "../components/ui/dialog";
import { cache } from "../lib/api";
import { formatTime } from "../lib/fields";
import { highlightLine } from "../lib/highlight";
import { buildStaticPreview } from "../lib/html";
import { markdownToHtml } from "../lib/markdown";
import type { Props } from "./members";
import "../app/agent-workspaces.css";

type Role = "viewer" | "editor" | "admin";
type SourceKind = "managed" | "directory";
type RunStatus = "queued" | "running" | "completed" | "failed" | "cancelled" | "interrupted";

type Workspace = {
  id: string;
  name: string;
  source_kind: SourceKind;
  source_label: string;
  role: Role;
  created_at: string;
  updated_at: string;
};
type ModelOption = {
  id: string;
  name: string;
  identifier: string;
  provider_name: string;
  kind: string;
  capabilities: string[];
};
type WorkspaceOptions = {
  models: ModelOption[];
  directory_roots: string[];
  can_manage_directories: boolean;
};
type ResolveResult =
  | { kind: "workspace"; workspace: Workspace; directory: null }
  | { kind: "directory"; workspace: null; directory: { input: string; suggested_name: string } };
type Run = {
  id: string;
  session_id: string;
  status: RunStatus;
  error: string | null;
  created_at: string;
  started_at: string | null;
  finished_at: string | null;
};
type ToolCall = { id: string; name: string; arguments: unknown };
type Message = {
  id: string;
  seq: number;
  role: "user" | "assistant" | "tool" | "notice";
  content: string;
  status: "streaming" | "complete" | "failed";
  tool_calls: ToolCall[] | null;
  tool_call_id: string | null;
  name: string | null;
  created_at: string;
};
type Session = {
  id: string;
  workspace_id: string;
  title: string;
  model_id: string | null;
  model_name: string | null;
  created_by: string;
  created_by_name: string;
  created_at: string;
  updated_at: string;
  last_activity_at: string;
  active_run: Run | null;
  event_seq: number;
  message_seq: number;
};
type Question = {
  id: string;
  run_id: string;
  question: string;
  options: string[];
  status: "pending" | "answered" | "cancelled";
  answer: string | null;
  created_at: string;
  answered_at: string | null;
};
type PlanItem = { id: string; title: string; status: "pending" | "in_progress" | "completed" };
type Attachment = { path: string; name: string; size: number; content_type: string };
type PendingMessage = {
  id: string;
  thread_id: string;
  position: number;
  mode: "queue" | "steer";
  status: "queued" | "pending" | "delivered" | "cancelled";
  target_run_id: string;
  message_id: string | null;
  content: string;
  created_at: string;
  delivered_at: string | null;
};
type Snapshot = {
  session: Session;
  messages: Message[];
  inputs?: PendingMessage[];
  input_queue_paused?: boolean;
  questions?: Question[];
  cursor: number;
  summary: string | null;
};
type TreeEntry = {
  name: string;
  path: string;
  kind: "file" | "folder";
  size: number | null;
  modified_at: string | null;
};
type TreeResponse = { path: string; entries: TreeEntry[] };
type FileView = {
  path: string;
  content: string;
  version: string;
  size: number;
  modified_at: string;
};
type Change = {
  id: string;
  path: string;
  action: "create" | "update" | "delete";
  actor: "member" | "agent";
  session_id: string | null;
  run_id: string | null;
  created_at: string;
};
type SSEEnvelope = { seq: number; type: string; payload: unknown; created_at?: string };
type WorkspaceMember = { membership_id: string; name: string; username: string; role: Role };
type MemberOption = { id: string; name: string; username: string };
type DirectoryRoot = { id: string; alias: string; created_at: string };
type ConflictInfo = {
  message: string;
  current_version: unknown;
  current_content: string | null;
};

const ROLE_LABEL: Record<Role, string> = { viewer: "查看者", editor: "编辑者", admin: "管理员" };
const SOURCE_LABEL: Record<SourceKind, string> = { managed: "托管工作空间", directory: "目录绑定" };
/** 复用自项目工作空间的目录工作空间：source_kind 仍是 managed，但 source_label 以「项目：」开头。 */
const PROJECT_WORKSPACE_LABEL = "项目工作空间";
function sourceChipLabel(workspace: Pick<Workspace, "source_kind" | "source_label">) {
  if (workspace.source_label?.startsWith("项目：")) return PROJECT_WORKSPACE_LABEL;
  return SOURCE_LABEL[workspace.source_kind] ?? workspace.source_kind;
}
const RUN_LABEL: Record<RunStatus, string> = {
  queued: "排队中",
  running: "运行中",
  completed: "已完成",
  failed: "失败",
  cancelled: "已取消",
  interrupted: "已中断",
};
const ACTION_LABEL: Record<Change["action"], string> = { create: "新增", update: "修改", delete: "删除" };
const ACTION_MARK: Record<Change["action"], string> = { create: "新", update: "改", delete: "删" };
const ACTOR_LABEL: Record<Change["actor"], string> = { member: "成员", agent: "智能体" };
const STREAM_EVENT_TYPES = [
  "message.created",
  "message.delta",
  "message.completed",
  "run.updated",
  "input.updated",
  "input_queue.updated",
  "workspace.changed",
  "session.updated",
  "question.updated",
  "task_started",
  "task_output",
  "task_finished",
  "reset",
] as const;

const enc = (value: string) => encodeURIComponent(value);

function isActiveRun(run: Run | null | undefined): run is Run & { status: "queued" | "running" } {
  return !!run && (run.status === "queued" || run.status === "running");
}
function isResumableRun(run: Run | null | undefined): run is Run {
  return !!run && (run.status === "cancelled" || run.status === "interrupted");
}
function isTerminalStatus(status: RunStatus) {
  return status === "completed" || status === "failed" || status === "cancelled" || status === "interrupted";
}
function readTerminalRuns(workspaceId: string): Record<string, Run> {
  try {
    const raw = sessionStorage.getItem(`aw-terminal-runs:${workspaceId}`);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, Run>;
    const out: Record<string, Run> = {};
    for (const [id, run] of Object.entries(parsed)) {
      if (run && typeof run.status === "string" && isTerminalStatus(run.status)) out[id] = run;
    }
    return out;
  } catch {
    return {};
  }
}
function writeTerminalRuns(workspaceId: string, runs: Record<string, Run>) {
  try {
    const terminal: Record<string, Run> = {};
    for (const [id, run] of Object.entries(runs)) {
      if (isTerminalStatus(run.status)) terminal[id] = run;
    }
    sessionStorage.setItem(`aw-terminal-runs:${workspaceId}`, JSON.stringify(terminal));
  } catch {
    // 会话存储不可用时忽略（状态仍保留在内存中）。
  }
}
function runRank(status: RunStatus) {
  if (status === "queued") return 0;
  if (status === "running") return 1;
  return 2;
}

class ApiFailure extends Error {
  status: number;
  code: string | undefined;
  detail: Record<string, unknown> | undefined;
  constructor(message: string, status: number, detail?: Record<string, unknown>) {
    super(message);
    this.name = "ApiFailure";
    this.status = status;
    this.code = typeof detail?.code === "string" ? detail.code : undefined;
    this.detail = detail;
  }
}

function asFailure(error: unknown): ApiFailure {
  if (error instanceof ApiFailure) return error;
  if (error instanceof Error) return new ApiFailure(error.message, 0);
  return new ApiFailure(typeof error === "string" ? error : "请求失败", 0);
}

async function requestJSON<T>(path: string, init?: RequestInit): Promise<T> {
  const headers = new Headers(init?.headers);
  if (!headers.has("Accept")) headers.set("Accept", "application/json");
  if (init?.body && !(init.body instanceof FormData) && !headers.has("Content-Type")) {
    headers.set("Content-Type", "application/json");
  }
  let response: Response;
  try {
    response = await fetch(`/api/v1${path}`, { credentials: "same-origin", ...init, headers });
  } catch (error) {
    throw new ApiFailure(error instanceof Error ? `网络请求失败：${error.message}` : "网络请求失败", 0);
  }
  const text = await response.text();
  let data: unknown = null;
  if (text) {
    try {
      data = JSON.parse(text);
    } catch {
      data = null;
    }
  }
  if (!response.ok) {
    if (response.status === 401 || response.status === 403) {
      void cache.invalidateQueries({ queryKey: ["me"] });
    }
    const detail =
      data && typeof data === "object" ? (data as Record<string, unknown>) : ({} as Record<string, unknown>);
    const message =
      typeof detail.message === "string" && detail.message ? detail.message : `请求失败（${response.status}）`;
    throw new ApiFailure(message, response.status, detail);
  }
  return (data ?? {}) as T;
}

function sortMessages(messages: Message[]) {
  return [...messages].sort((a, b) => (a.seq ?? 0) - (b.seq ?? 0));
}

function mergePendingMessage(inputs: PendingMessage[], input: PendingMessage) {
  const pending = input.status === "queued" || input.status === "pending";
  const next = inputs.filter((item) => item.id !== input.id);
  if (pending) next.push(input);
  return next.sort((a, b) => a.position - b.position);
}

function formatSize(size: number | null | undefined) {
  if (size === null || size === undefined) return "";
  if (size < 1024) return `${size} B`;
  if (size < 1024 * 1024) return `${(size / 1024).toFixed(1)} KB`;
  return `${(size / 1024 / 1024).toFixed(1)} MB`;
}

function shortVersion(version: unknown) {
  if (version === null || version === undefined) return "—";
  const text = String(version);
  return text.length > 12 ? `${text.slice(0, 12)}…` : text;
}

function formatRelative(value?: string | null) {
  if (!value) return "";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const diff = Date.now() - date.getTime();
  if (diff < 60_000) return "刚刚";
  if (diff < 3_600_000) return `${Math.floor(diff / 60_000)} 分钟前`;
  if (diff < 86_400_000) return `${Math.floor(diff / 3_600_000)} 小时前`;
  return date.toLocaleDateString("zh-CN", { month: "2-digit", day: "2-digit" });
}

function newClientId() {
  try {
    if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
      return crypto.randomUUID();
    }
  } catch {
    // 回退到时间戳随机值
  }
  return `c-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
}

function copyFallback(text: string) {
  const area = document.createElement("textarea");
  area.value = text;
  area.style.position = "fixed";
  area.style.opacity = "0";
  document.body.appendChild(area);
  area.select();
  let ok = false;
  try {
    ok = document.execCommand("copy");
  } catch {
    ok = false;
  }
  area.remove();
  return ok;
}

/* -------------------------------------------------------------------------- */
/*                                Session stream                              */
/* -------------------------------------------------------------------------- */

type StreamStatus = "idle" | "connecting" | "open" | "reconnecting" | "error";

type SessionStreamState = {
  /** 当前状态所属的会话；切换会话后、快照返回前避免把上一个会话的内容画出来。 */
  forSession: string | null;
  session: Session | null;
  messages: Message[];
  inputs: PendingMessage[];
  inputQueuePaused: boolean;
  questions: Question[];
  summary: string | null;
  loading: boolean;
  error: ApiFailure | null;
  status: StreamStatus;
};

type SessionStream = SessionStreamState & {
  resync: () => void;
  appendMessage: (message: Message) => void;
  upsertInput: (input: PendingMessage) => void;
  setInputQueuePaused: (paused: boolean) => void;
};

type SessionStreamHandlers = {
  onRun: (run: Run) => void;
  onWorkspaceChanged: (paths: string[]) => void;
  onSessionUpdated: (session: Session) => void;
  onTaskEvent: () => void;
};

/* ----------------------------- 命令任务面板 ----------------------------- */

type RunTaskState = "running" | "succeeded" | "failed" | "cancelled" | "timed_out" | "interrupted";
type RunTask = {
  task_id: string;
  tool_call_id: string | null;
  command: string;
  workdir: string;
  mode: "sync" | "async";
  state: RunTaskState;
  pid: number | null;
  exit_code: number | null;
  duration_ms: number;
  output: string;
  cancel_requested: boolean;
  created_at: string;
  finished_at: string | null;
};

const TASK_STATE_LABEL: Record<RunTaskState, string> = {
  running: "运行中",
  succeeded: "成功",
  failed: "失败",
  cancelled: "已停止",
  timed_out: "超时",
  interrupted: "已中断",
};

function formatTaskDuration(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))}ms`;
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  return minutes < 60 ? `${minutes}m${seconds % 60}s` : `${Math.floor(minutes / 60)}h${minutes % 60}m`;
}

/**
 * 一次运行中的命令任务（bash 同步/异步都受管）：显示正在执行什么、耗时与
 * 退出码，可展开查看输出、单独停止某条命令（经管理程序心跳下发，进程组
 * 级终止）。运行结束后仍可回看本次运行的任务与输出。
 */
function RunTasksPanel({
  runId,
  canWrite,
  refreshKey,
  variant = "inline",
}: {
  runId: string;
  canWrite: boolean;
  refreshKey: number;
  variant?: "inline" | "popover";
}) {
  const [tasks, setTasks] = useState<RunTask[] | null>(null);
  const [loadError, setLoadError] = useState<ApiFailure | null>(null);
  const [stopError, setStopError] = useState<ApiFailure | null>(null);
  const [open, setOpen] = useState(variant === "inline");
  const [expanded, setExpanded] = useState<string | null>(null);
  const [stopping, setStopping] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const hasRunning = !!tasks?.some((task) => task.state === "running");

  // biome-ignore lint/correctness/useExhaustiveDependencies: refreshKey 是 SSE 任务事件触发的手动刷新信号，非 effect 内引用
  useEffect(() => {
    let disposed = false;
    async function load() {
      try {
        const data = await requestJSON<{ tasks: RunTask[] }>(
          `/agent-workspace-runs/${enc(runId)}/tasks`,
        );
        if (disposed) return;
        setTasks(data.tasks);
        setLoadError(null);
      } catch (error) {
        if (!disposed) setLoadError(asFailure(error));
      }
    }
    void load();
    // 有运行中任务时轮询耗时/输出；SSE 任务事件通过 refreshKey 触发立即刷新。
    const timer = window.setInterval(() => {
      if (hasRunning) void load();
    }, 3000);
    return () => {
      disposed = true;
      window.clearInterval(timer);
    };
  }, [runId, hasRunning, refreshKey]);

  useEffect(() => {
    if (variant !== "popover" || !open) return;
    function closeOnOutsidePointer(event: PointerEvent) {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false);
    }
    function closeOnEscape(event: KeyboardEvent) {
      if (event.key !== "Escape") return;
      setOpen(false);
      triggerRef.current?.focus();
    }
    document.addEventListener("pointerdown", closeOnOutsidePointer);
    document.addEventListener("keydown", closeOnEscape);
    return () => {
      document.removeEventListener("pointerdown", closeOnOutsidePointer);
      document.removeEventListener("keydown", closeOnEscape);
    };
  }, [open, variant]);

  async function stopTask(taskId: string) {
    if (stopping) return;
    setStopping(taskId);
    setStopError(null);
    try {
      await requestJSON(`/agent-workspace-runs/${enc(runId)}/tasks/${enc(taskId)}/stop`, {
        method: "POST",
      });
      setTasks((prev) =>
        prev?.map((task) => (task.task_id === taskId ? { ...task, cancel_requested: true } : task)) ??
          prev,
      );
    } catch (error) {
      setStopError(asFailure(error));
    } finally {
      setStopping(null);
    }
  }

  const runningCount = tasks?.filter((task) => task.state === "running").length ?? 0;
  const taskList = tasks && tasks.length > 0 ? (
    <ul className="aw-tasks-list">
      {tasks.map((task) => (
        <li key={task.task_id} className={`aw-task state-${task.state}`}>
          <div className="aw-task-row">
            <button
              type="button"
              className="aw-task-main"
              title={`${task.command}\n${task.workdir ? `目录：${task.workdir}\n` : ""}开始于 ${formatTime(task.created_at)}`}
              onClick={() => setExpanded((value) => (value === task.task_id ? null : task.task_id))}
            >
              <span className={`aw-task-state state-${task.state}`}>
                {task.state === "running" ? <LoaderCircle size={11} className="aw-spin" aria-hidden /> : null}
                {TASK_STATE_LABEL[task.state]}
              </span>
              <code className="aw-task-command">{task.command}</code>
              {task.mode === "async" ? <span className="aw-task-mode">后台</span> : null}
              <span className="aw-task-meta">
                {formatTaskDuration(task.duration_ms)}
                {task.exit_code !== null ? ` · 退出码 ${task.exit_code}` : ""}
              </span>
            </button>
            {task.state === "running" && canWrite ? (
              <button
                type="button"
                className="aw-task-stop"
                aria-label={`停止命令 ${task.command}`}
                disabled={stopping === task.task_id || task.cancel_requested}
                onClick={() => void stopTask(task.task_id)}
              >
                {task.cancel_requested ? "停止中…" : stopping === task.task_id ? "停止中…" : "停止"}
              </button>
            ) : null}
          </div>
          {expanded === task.task_id ? (
            <pre className="aw-task-output">{task.output || "（暂无输出）"}</pre>
          ) : null}
        </li>
      ))}
    </ul>
  ) : null;

  if (variant === "inline" && loadError && !tasks) {
    return (
      <p className="negative aw-inline-error" role="alert">
        命令任务加载失败：{loadError.message}
      </p>
    );
  }
  if (variant === "inline" && (!tasks || tasks.length === 0)) return null;

  if (variant === "popover") {
    const contentId = `aw-run-tasks-${runId}`;
    return (
      <div className="aw-tasks-popover" ref={rootRef}>
        <button
          ref={triggerRef}
          type="button"
          className={`aw-tasks-popover-trigger${runningCount > 0 ? " has-running" : ""}`}
          aria-expanded={open}
          aria-controls={contentId}
          aria-haspopup="dialog"
          aria-label={`命令任务，${runningCount} 个正在执行`}
          title="查看命令任务"
          onClick={() => setOpen((value) => !value)}
        >
          <Terminal size={14} aria-hidden />
          <span className="aw-tasks-running-count" aria-live="polite">
            {tasks ? runningCount : "…"}
          </span>
        </button>
        {open ? (
          <section id={contentId} className="aw-tasks-popover-content" role="dialog" aria-label="命令任务">
            <div className="aw-tasks-popover-head">
              <strong>命令任务</strong>
              <span>{tasks ? `${runningCount} 个运行中 · 共 ${tasks.length} 条` : "正在加载…"}</span>
            </div>
            {loadError && !tasks ? (
              <p className="negative aw-tasks-popover-message" role="alert">
                命令任务加载失败：{loadError.message}
              </p>
            ) : (
              taskList ?? (
                <p className="aw-tasks-popover-message">
                  {tasks ? "本次运行还没有命令任务。" : "正在加载命令任务…"}
                </p>
              )
            )}
            {loadError && tasks ? (
              <p className="negative aw-tasks-popover-message" role="alert">
                任务刷新失败：{loadError.message}
              </p>
            ) : null}
            {stopError ? (
              <p className="negative aw-tasks-popover-message" role="alert">
                {stopError.message}
              </p>
            ) : null}
          </section>
        ) : null}
      </div>
    );
  }

  return (
    <section className="aw-tasks" aria-label="命令任务">
      <button
        type="button"
        className="aw-tasks-head"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        <Terminal size={13} aria-hidden />
        <span>命令任务</span>
        <span className="aw-tasks-count">
          {runningCount > 0 ? `${runningCount} 个运行中 · ` : ""}共 {tasks?.length ?? 0} 条
        </span>
        <ChevronDown size={13} className={open ? "aw-tasks-chevron open" : "aw-tasks-chevron"} aria-hidden />
      </button>
      {stopError ? (
        <p className="negative aw-inline-error" role="alert">
          {stopError.message}
        </p>
      ) : null}
      {open ? taskList : null}
    </section>
  );
}

/**
 * 会话快照 + SSE 游标续读。
 *
 * 打开会话时先 GET snapshot 取得 cursor，再 EventSource 连接 `stream?after=cursor`。
 * 事件按 seq 去重；收到 reset、运行终止或原生断线重连成功时重新取 snapshot 补齐。
 */
function useSessionStream(
  workspaceId: string,
  sessionId: string | undefined,
  handlers: SessionStreamHandlers,
): SessionStream {
  const [state, setState] = useState<SessionStreamState>({
    forSession: null,
    session: null,
    messages: [],
    inputs: [],
    inputQueuePaused: false,
    questions: [],
    summary: null,
    loading: false,
    error: null,
    status: "idle",
  });
  const handlersRef = useRef(handlers);
  handlersRef.current = handlers;
  const sessionRef = useRef(sessionId);
  sessionRef.current = sessionId;
  const messagesRef = useRef<Message[]>([]);
  const resyncRef = useRef<() => void>(() => {});

  useEffect(() => {
    if (!sessionId) {
      messagesRef.current = [];
      resyncRef.current = () => {};
      setState({
        forSession: null,
        session: null,
        messages: [],
        inputs: [],
        inputQueuePaused: false,
        questions: [],
        summary: null,
        loading: false,
        error: null,
        status: "idle",
      });
      return;
    }

    let disposed = false;
    let es: EventSource | null = null;
    let seq = 0;
    let resyncing = false;
    let resyncAgain = false;

    const base = `/agent-workspaces/${enc(workspaceId)}/sessions/${enc(sessionId)}`;
    const streamBase = `/api/v1${base}`;
    messagesRef.current = [];
    setState({
      forSession: sessionId,
      session: null,
      messages: [],
      inputs: [],
      inputQueuePaused: false,
      questions: [],
      summary: null,
      loading: true,
      error: null,
      status: "connecting",
    });

    function applySnapshot(snap: Snapshot) {
      seq = snap.cursor ?? 0;
      const next = sortMessages(snap.messages ?? []);
      messagesRef.current = next;
      setState({
        forSession: sessionId ?? null,
        session: snap.session,
        messages: next,
        inputs: [...(snap.inputs ?? [])].sort((a, b) => a.position - b.position),
        inputQueuePaused: snap.input_queue_paused ?? false,
        questions: snap.questions ?? [],
        summary: snap.summary ?? null,
        loading: false,
        error: null,
        status: "connecting",
      });
    }

    function handleEvent(type: string, event: MessageEvent) {
      let envelope: SSEEnvelope;
      try {
        envelope = JSON.parse(event.data as string) as SSEEnvelope;
      } catch {
        return;
      }
      if (!envelope || typeof envelope !== "object") return;
      if (type === "reset") {
        void resyncFrom(es);
        return;
      }
      const incoming = Number(envelope.seq ?? event.lastEventId ?? 0);
      if (!Number.isFinite(incoming) || incoming <= seq) return;
      seq = incoming;
      const payload = envelope.payload;
      const current = messagesRef.current;

      if (type === "message.created") {
        const message = payload as Message;
        if (!message?.id || current.some((item) => item.id === message.id)) return;
        const next = sortMessages([...current, message]);
        messagesRef.current = next;
        setState((prev) => ({ ...prev, messages: next }));
      } else if (type === "message.delta") {
        const delta = payload as { message_id?: string; delta?: string };
        if (!delta?.message_id) return;
        if (!current.some((item) => item.id === delta.message_id)) {
          // 未见过该消息（可能错过了 created），重新取快照补齐。
          void resyncFrom(es);
          return;
        }
        const next = current.map((item) =>
          item.id === delta.message_id
            ? {
                ...item,
                content: `${item.content ?? ""}${delta.delta ?? ""}`,
                status: "streaming" as const,
              }
            : item,
        );
        messagesRef.current = next;
        setState((prev) => ({ ...prev, messages: next }));
      } else if (type === "message.completed") {
        const message = payload as Message;
        if (!message?.id) return;
        const next = current.some((item) => item.id === message.id)
          ? current.map((item) => (item.id === message.id ? message : item))
          : sortMessages([...current, message]);
        messagesRef.current = next;
        setState((prev) => ({ ...prev, messages: next }));
      } else if (type === "run.updated") {
        const run = payload as Run;
        if (!run?.id) return;
        if (run.session_id === sessionId) {
          setState((prev) => {
            if (!prev.session) return prev;
            const current = prev.session.active_run;
            const currentIsActive =
              current && (current.status === "queued" || current.status === "running");
            const activeRun = isActiveRun(run)
              ? currentIsActive && current.id !== run.id && runRank(current.status) > runRank(run.status)
                ? current
                : run
              : current && current.id === run.id
                ? null
                : current;
            return { ...prev, session: { ...prev.session, active_run: activeRun } };
          });
        }
        handlersRef.current.onRun(run);
        if (!isActiveRun(run)) {
          // 运行终止后重新取 snapshot，补齐最终消息与状态。
          void resyncFrom(es);
        }
      } else if (type === "input.updated") {
        const input = payload as PendingMessage;
        if (!input?.id) return;
        setState((prev) => ({ ...prev, inputs: mergePendingMessage(prev.inputs, input) }));
      } else if (type === "input_queue.updated") {
        const paused = !!(payload as { paused?: boolean } | null)?.paused;
        setState((prev) => ({ ...prev, inputQueuePaused: paused }));
      } else if (type === "workspace.changed") {
        const raw = (payload as { paths?: unknown } | null)?.paths;
        handlersRef.current.onWorkspaceChanged(
          Array.isArray(raw) ? raw.filter((item): item is string => typeof item === "string") : [],
        );
      } else if (type === "question.updated") {
        const question = payload as Question;
        if (!question?.id) return;
        setState((prev) => ({
          ...prev,
          questions: prev.questions.some((item) => item.id === question.id)
            ? prev.questions.map((item) => (item.id === question.id ? question : item))
            : [...prev.questions, question],
        }));
      } else if (type === "session.updated") {
        const session = payload as Session;
        if (session?.id === sessionId) {
          setState((prev) => (prev.session ? { ...prev, session } : prev));
          handlersRef.current.onSessionUpdated(session);
        }
      } else if (type === "task_started" || type === "task_output" || type === "task_finished") {
        // 命令任务生命周期/输出事件：让任务面板立即刷新，不必等轮询。
        handlersRef.current.onTaskEvent();
      }
    }

    function openStream(after: number) {
      if (disposed) return;
      es?.close();
      const source = new EventSource(`${streamBase}/stream?after=${after}`, { withCredentials: true });
      es = source;
      let everOpened = false;
      source.onopen = () => {
        if (disposed || es !== source) return;
        setState((prev) => ({ ...prev, status: "open" }));
        if (!everOpened) {
          everOpened = true;
          return;
        }
        // 原生自动重连成功：重新取快照补齐断线期间的变更。
        void resyncFrom(source);
      };
      source.onerror = () => {
        if (disposed || es !== source) return;
        setState((prev) => ({
          ...prev,
          status: source.readyState === EventSource.CLOSED ? "error" : "reconnecting",
        }));
      };
      for (const type of STREAM_EVENT_TYPES) {
        source.addEventListener(type, (event) => {
          if (disposed || es !== source) return;
          handleEvent(type, event as MessageEvent);
        });
      }
    }

    async function resyncFrom(source: EventSource | null) {
      if (disposed) return;
      if (resyncing) {
        resyncAgain = true;
        return;
      }
      resyncing = true;
      try {
        const snap = await requestJSON<Snapshot>(base);
        if (disposed) return;
        applySnapshot(snap);
        if (source) source.close();
        if (es === source) es = null;
        openStream(snap.cursor ?? 0);
      } catch (error) {
        if (disposed) return;
        setState((prev) => ({ ...prev, loading: false, error: asFailure(error), status: "error" }));
      } finally {
        resyncing = false;
        if (resyncAgain && !disposed) {
          resyncAgain = false;
          void resyncFrom(es);
        }
      }
    }

    resyncRef.current = () => {
      void resyncFrom(es);
    };

    void (async () => {
      try {
        const snap = await requestJSON<Snapshot>(base);
        if (disposed) return;
        applySnapshot(snap);
        openStream(snap.cursor ?? 0);
      } catch (error) {
        if (disposed) return;
        setState({
          forSession: sessionId ?? null,
          session: null,
          messages: [],
          inputs: [],
          inputQueuePaused: false,
          questions: [],
          summary: null,
          loading: false,
          error: asFailure(error),
          status: "error",
        });
      }
    })();

    return () => {
      disposed = true;
      es?.close();
      es = null;
      resyncRef.current = () => {};
    };
  }, [workspaceId, sessionId]);

  const resync = useCallback(() => resyncRef.current(), []);
  const appendMessage = useCallback((message: Message) => {
    if (messagesRef.current.some((item) => item.id === message.id)) return;
    const next = sortMessages([...messagesRef.current, message]);
    messagesRef.current = next;
    setState((prev) => ({ ...prev, messages: next }));
  }, []);
  const upsertInput = useCallback((input: PendingMessage) => {
    setState((prev) => {
      if (prev.forSession !== (sessionRef.current ?? null)) return prev;
      return { ...prev, inputs: mergePendingMessage(prev.inputs, input) };
    });
  }, []);
  const setInputQueuePaused = useCallback((paused: boolean) => {
    setState((prev) => {
      if (prev.forSession !== (sessionRef.current ?? null)) return prev;
      return { ...prev, inputQueuePaused: paused };
    });
  }, []);

  return { ...state, resync, appendMessage, upsertInput, setInputQueuePaused };
}

/* -------------------------------------------------------------------------- */
/*                                File browser                                */
/* -------------------------------------------------------------------------- */

type FileTab = "files" | "changes";
type FileViewMode = "source" | "preview";

function useFileBrowser(workspaceId: string) {
  const confirm = useConfirm();
  const queryClient = useQueryClient();
  const [tab, setTab] = useState<FileTab>("files");
  const [tree, setTree] = useState<Record<string, TreeEntry[]>>({});
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [treeLoading, setTreeLoading] = useState<Record<string, boolean>>({});
  const [treeError, setTreeError] = useState<Record<string, string>>({});
  const [activePath, setActivePath] = useState<string | null>(null);
  const [file, setFile] = useState<FileView | null>(null);
  const [draft, setDraft] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [viewMode, setViewMode] = useState<FileViewMode>("source");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<ApiFailure | null>(null);
  const [notice, setNotice] = useState("");
  const [conflict, setConflict] = useState<ConflictInfo | null>(null);
  const [saveError, setSaveError] = useState<ApiFailure | null>(null);
  const [saving, setSaving] = useState(false);

  const treeRef = useRef(tree);
  treeRef.current = tree;
  const activePathRef = useRef(activePath);
  activePathRef.current = activePath;
  const fileRef = useRef(file);
  fileRef.current = file;
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const loadSeq = useRef(0);

  const filePath = useCallback(
    (path: string) => `/agent-workspaces/${enc(workspaceId)}/file?path=${encodeURIComponent(path)}`,
    [workspaceId],
  );

  const loadDir = useCallback(
    async (path: string) => {
      setTreeLoading((prev) => ({ ...prev, [path]: true }));
      try {
        const data = await requestJSON<TreeResponse>(
          `/agent-workspaces/${enc(workspaceId)}/tree?path=${encodeURIComponent(path)}`,
        );
        setTree((prev) => ({ ...prev, [path]: data.entries ?? [] }));
        setTreeError((prev) => {
          if (!(path in prev)) return prev;
          const next = { ...prev };
          delete next[path];
          return next;
        });
      } catch (failure) {
        setTreeError((prev) => ({ ...prev, [path]: asFailure(failure).message }));
      } finally {
        setTreeLoading((prev) => ({ ...prev, [path]: false }));
      }
    },
    [workspaceId],
  );

  useEffect(() => {
    loadSeq.current += 1;
    setTree({});
    setTreeError({});
    setTreeLoading({});
    setExpanded(new Set());
    setActivePath(null);
    setFile(null);
    setDraft(null);
    setEditing(false);
    setViewMode("source");
    setError(null);
    setNotice("");
    setConflict(null);
    setSaveError(null);
    setLoading(false);
    setTab("files");
    void loadDir("");
  }, [loadDir]);

  const refreshTree = useCallback(async () => {
    const paths = Object.keys(treeRef.current);
    if (!paths.includes("")) paths.unshift("");
    await Promise.all(paths.map((path) => loadDir(path)));
  }, [loadDir]);

  const toggleDir = useCallback(
    (path: string) => {
      const isOpen = expanded.has(path);
      const next = new Set(expanded);
      if (isOpen) next.delete(path);
      else next.add(path);
      setExpanded(next);
      if (!isOpen && !treeRef.current[path]) void loadDir(path);
    },
    [expanded, loadDir],
  );

  const openFile = useCallback(
    async (path: string) => {
      if (activePathRef.current === path && fileRef.current?.path === path) {
        setTab("files");
        return;
      }
      if (draftRef.current !== null) {
        const discard = await confirm({
          title: "放弃未保存的修改？",
          description: "当前文件有尚未保存的草稿。打开其它文件会丢弃该草稿。",
          confirmText: "放弃并打开",
          destructive: true,
        });
        if (!discard) return;
      }
      setTab("files");
      setActivePath(path);
      setFile(null);
      setDraft(null);
      setEditing(false);
    setViewMode("source");
      setError(null);
      setNotice("");
      setConflict(null);
      setSaveError(null);
      const token = ++loadSeq.current;
      setLoading(true);
      try {
        const data = await requestJSON<FileView>(filePath(path));
        if (token !== loadSeq.current) return;
        setFile(data);
      } catch (failure) {
        if (token !== loadSeq.current) return;
        setError(asFailure(failure));
      } finally {
        if (token === loadSeq.current) setLoading(false);
      }
    },
    [confirm, filePath],
  );

  const reloadFile = useCallback(async () => {
    const path = activePathRef.current;
    if (!path) return;
    const token = ++loadSeq.current;
    setLoading(true);
    setError(null);
    setConflict(null);
    setSaveError(null);
    setNotice("");
    setDraft(null);
    setEditing(false);
    setViewMode("source");
    try {
      const data = await requestJSON<FileView>(filePath(path));
      if (token !== loadSeq.current) return;
      setFile(data);
    } catch (failure) {
      if (token !== loadSeq.current) return;
      setError(asFailure(failure));
    } finally {
      if (token === loadSeq.current) setLoading(false);
    }
  }, [filePath]);

  const closeFile = useCallback(async () => {
    if (draftRef.current !== null) {
      const discard = await confirm({
        title: "放弃未保存的修改？",
        description: "返回文件列表会丢弃当前未保存的草稿。",
        confirmText: "放弃并返回",
        destructive: true,
      });
      if (!discard) return;
    }
    loadSeq.current += 1;
    setActivePath(null);
    setFile(null);
    setDraft(null);
    setEditing(false);
    setViewMode("source");
    setError(null);
    setNotice("");
    setConflict(null);
    setSaveError(null);
    setLoading(false);
  }, [confirm]);

  const refreshOpenFile = useCallback(
    async (paths: string[] = []) => {
      const path = activePathRef.current;
      if (!path) return;
      if (draftRef.current !== null) {
        setNotice(
          paths.length > 0
            ? "工作区文件已更新，你的未保存草稿仍保留。可点击「重新加载」获取最新内容。"
            : "文件已在别处更新，你的未保存草稿仍保留。",
        );
        return;
      }
      try {
        const data = await requestJSON<FileView>(filePath(path));
        if (activePathRef.current !== path) return;
        const previous = fileRef.current;
        setFile(data);
        setError(null);
        if (previous && previous.version !== data.version) setNotice("文件已同步为最新版本。");
      } catch (failure) {
        if (activePathRef.current !== path) return;
        setError(asFailure(failure));
      }
    },
    [filePath],
  );

  const onWorkspaceChanged = useCallback(
    (paths: string[]) => {
      void refreshTree();
      void refreshOpenFile(paths);
    },
    [refreshTree, refreshOpenFile],
  );

  const changeDraft = useCallback((value: string) => {
    const base = fileRef.current?.content ?? "";
    setDraft(value === base ? null : value);
    setSaveError(null);
    setNotice("");
  }, []);

  const startEditing = useCallback(() => {
    setEditing(true);
    setNotice("");
  }, []);

  const cancelEditing = useCallback(() => {
    setEditing(false);
    setViewMode("source");
    setDraft(null);
    setConflict(null);
    setSaveError(null);
    setNotice("");
  }, []);

  const saveFile = useCallback(async () => {
    const current = fileRef.current;
    const value = draftRef.current;
    if (!current || value === null || saving) return;
    setSaving(true);
    setSaveError(null);
    setConflict(null);
    setNotice("");
    try {
      const updated = await requestJSON<FileView>(`/agent-workspaces/${enc(workspaceId)}/file`, {
        method: "PUT",
        body: JSON.stringify({ path: current.path, content: value, base_version: current.version }),
      });
      if (activePathRef.current !== current.path) return;
      setFile(updated);
      setDraft(null);
      setNotice("已保存");
      void refreshTree();
      void queryClient.invalidateQueries({ queryKey: ["agent-workspace-changes", workspaceId] });
    } catch (failure) {
      const error = asFailure(failure);
      if (error.status === 409) {
        const currentContent = error.detail?.current_content;
        setConflict({
          message: error.message,
          current_version: error.detail?.current_version,
          current_content: typeof currentContent === "string" ? currentContent : null,
        });
      } else {
        setSaveError(error);
      }
    } finally {
      setSaving(false);
    }
  }, [queryClient, refreshTree, saving, workspaceId]);

  return {
    tab,
    setTab,
    tree,
    expanded,
    treeLoading,
    treeError,
    loadDir,
    toggleDir,
    refreshTree,
    activePath,
    file,
    draft,
    dirty: draft !== null,
    editing,
    viewMode,
    setViewMode,
    loading,
    error,
    notice,
    conflict,
    saveError,
    saving,
    openFile,
    reloadFile,
    closeFile,
    startEditing,
    cancelEditing,
    changeDraft,
    saveFile,
    refreshOpenFile,
    onWorkspaceChanged,
  };
}

type FileBrowser = ReturnType<typeof useFileBrowser>;

/* -------------------------------------------------------------------------- */
/*                               Small components                             */
/* -------------------------------------------------------------------------- */

function RunStatusChip({ status }: { status: RunStatus }) {
  return (
    <span className={`aw-run-chip ${status}`}>
      <span className="aw-run-dot" aria-hidden="true" />
      {RUN_LABEL[status] ?? status}
    </span>
  );
}

function useInputQueueActions(
  workspaceId: string,
  sessionId: string | undefined,
  stream: SessionStream,
  canWrite: boolean,
) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<ApiFailure | null>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: sessionId 用于在切换会话时清理旧操作状态
  useEffect(() => {
    setBusy(null);
    setError(null);
  }, [sessionId]);

  async function updateInput(input: PendingMessage, action: "steer" | "cancel") {
    if (!canWrite || busy) return;
    setBusy(`${action}:${input.id}`);
    setError(null);
    try {
      const result = await requestJSON<PendingMessage>(
        `/agent-workspace-inputs/${enc(input.id)}/${action}`,
        { method: "POST" },
      );
      stream.upsertInput(result);
    } catch (failure) {
      setError(asFailure(failure));
      stream.resync();
    } finally {
      setBusy(null);
    }
  }

  async function resumeQueue() {
    if (!canWrite || !sessionId || busy) return;
    setBusy("queue");
    setError(null);
    try {
      await requestJSON(
        `/agent-workspaces/${enc(workspaceId)}/sessions/${enc(sessionId)}/input-queue/resume`,
        { method: "POST" },
      );
      stream.setInputQueuePaused(false);
    } catch (failure) {
      setError(asFailure(failure));
      stream.resync();
    } finally {
      setBusy(null);
    }
  }

  return {
    busy,
    error,
    steer: (input: PendingMessage) => updateInput(input, "steer"),
    cancel: (input: PendingMessage) => updateInput(input, "cancel"),
    resumeQueue,
  };
}

function InputQueuePanel({
  inputs,
  paused,
  activeRun,
  canWrite,
  actions,
}: {
  inputs: PendingMessage[];
  paused: boolean;
  activeRun: Run | null;
  canWrite: boolean;
  actions: ReturnType<typeof useInputQueueActions>;
}) {
  if (inputs.length === 0 && !actions.error) return null;
  return (
    <section className="aw-input-queue" aria-label="待处理消息" aria-live="polite">
      <div className="aw-input-queue-head">
        <strong>待处理消息</strong>
        <span>{inputs.length} 条</span>
        {paused ? <span className="aw-input-queue-paused">已暂停</span> : null}
        {paused && canWrite && inputs.some((input) => input.status === "queued") ? (
          <button type="button" disabled={!!actions.busy} onClick={() => void actions.resumeQueue()}>
            {actions.busy === "queue" ? "继续中…" : "继续队列"}
          </button>
        ) : null}
      </div>
      <ul>
        {inputs.map((input, index) => (
          <li key={input.id}>
            <div className="aw-input-queue-copy">
              <span>
                {input.status === "pending" ? "等待注入当前运行" : `排队第 ${index + 1} 条`}
              </span>
              <p>{input.content}</p>
            </div>
            {canWrite ? (
              <div className="aw-input-queue-actions">
                {input.status === "queued" && activeRun?.status === "running" ? (
                  <button
                    type="button"
                    disabled={!!actions.busy}
                    onClick={() => void actions.steer(input)}
                  >
                    {actions.busy === `steer:${input.id}` ? "发送中…" : "立即发送"}
                  </button>
                ) : null}
                <button
                  type="button"
                  aria-label={`取消待处理消息 ${index + 1}`}
                  disabled={!!actions.busy}
                  onClick={() => void actions.cancel(input)}
                >
                  {actions.busy === `cancel:${input.id}` ? "取消中…" : "取消"}
                </button>
              </div>
            ) : null}
          </li>
        ))}
      </ul>
      {actions.error ? <p className="negative" role="alert">{actions.error.message}</p> : null}
    </section>
  );
}

/** 空闲时发送；运行中可排队、立即注入或停止；停止/中断后可恢复。 */
function ComposerActionButton({
  activeRun,
  resumableRun,
  canWrite,
  sending,
  sendDisabled,
  stopping,
  resuming,
  onStop,
  onResume,
  onSteer,
}: {
  activeRun: Run | null;
  resumableRun: Run | null;
  canWrite: boolean;
  sending: boolean;
  sendDisabled: boolean;
  stopping: boolean;
  resuming: boolean;
  onStop: () => void;
  onResume: () => void;
  onSteer: () => void;
}) {
  if (activeRun) {
    return (
      <div className="aw-run-actions">
        <Button
          type="submit"
          variant="outline"
          className="aw-queue-send-btn"
          aria-label={sending ? "正在排队" : "排队发送"}
          title={sending ? "正在加入队列…" : "本轮完成后发送"}
          disabled={sendDisabled}
        >
          <Send size={13} aria-hidden />
          <span>{activeRun.status === "running" ? "排队" : "发送"}</span>
        </Button>
        {activeRun.status === "running" ? (
          <Button
            type="button"
            variant="outline"
            className="aw-steer-send-btn"
            aria-label={sending ? "正在立即发送" : "立即发送"}
            title="在下一个安全边界注入当前运行"
            disabled={sendDisabled}
            onClick={onSteer}
          >
            立即
          </Button>
        ) : null}
        <Button
          type="button"
          variant="ghost"
          className="aw-send-btn"
          aria-label={stopping ? "正在停止" : "停止运行"}
          title={stopping ? "正在停止…" : "停止运行"}
          onClick={onStop}
          disabled={stopping}
        >
          <Square size={13} fill="currentColor" aria-hidden />
        </Button>
      </div>
    );
  }
  if (resumableRun) {
    return (
      <Button
        type="button"
        variant="ghost"
        className="aw-send-btn"
        aria-label={resuming ? "正在恢复" : "恢复运行"}
        title={resuming ? "正在恢复…" : "从上次停止的位置继续"}
        onClick={onResume}
        disabled={!canWrite || resuming}
      >
        <RotateCcw size={15} className={resuming ? "aw-spin" : undefined} aria-hidden />
      </Button>
    );
  }
  return (
    <Button
      type="submit"
      className="aw-send-btn"
      aria-label={sending ? "发送中" : "发送消息"}
      title={sending ? "发送中…" : "发送消息"}
      disabled={sendDisabled}
    >
      <Send size={15} aria-hidden />
    </Button>
  );
}

/** 助手正文：复用带净化的 markdownToHtml；流式内容每次更新都会重新渲染。 */
function MarkdownBody({ content }: { content: string }) {
  const root = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const element = root.current;
    if (!element) return;
    element.innerHTML = markdownToHtml(content);
    for (const anchor of element.querySelectorAll("a[href]")) {
      const href = anchor.getAttribute("href");
      anchor.setAttribute("target", "_blank");
      anchor.setAttribute("rel", "noopener noreferrer");
      if (href && !anchor.getAttribute("title")) anchor.setAttribute("title", href);
    }
    for (const image of element.querySelectorAll("img")) {
      image.setAttribute("loading", "lazy");
      image.setAttribute("referrerpolicy", "no-referrer");
    }
  }, [content]);
  return <div ref={root} className="aw-md" />;
}

/** 会话区只展示用户消息和助手的过程/最终回复，隐藏工具、通知及空调用消息。 */
function conversationMessages(messages: Message[]): Message[] {
  return messages.filter(
    (message) =>
      message.role === "user" ||
      (message.role === "assistant" &&
        (message.content.trim().length > 0 || message.status === "streaming")),
  );
}

function MessageCard({ message }: { message: Message }) {
  if (message.role === "notice") {
    return (
      <div className="aw-notice" role="note">
        <Info size={14} aria-hidden />
        <div className="aw-notice-text">{message.content}</div>
      </div>
    );
  }
  const assistant = message.role === "assistant";
  return (
    <article className={`aw-msg ${assistant ? "assistant" : "user"}`}>
      <div className="aw-msg-meta">
        {assistant ? <Bot size={14} aria-hidden /> : <User size={14} aria-hidden />}
        <span>{assistant ? "助手" : "你"}</span>
        {message.status === "streaming" ? <span className="aw-pulse">生成中…</span> : null}
        {message.status === "failed" ? <span className="negative">生成失败</span> : null}
        {message.created_at ? (
          <time dateTime={message.created_at}>{formatTime(message.created_at)}</time>
        ) : null}
      </div>
      {message.content ? (
        assistant ? (
          <div className="aw-msg-body aw-msg-body-md">
            <MarkdownBody content={message.content} />
          </div>
        ) : (
          <div className="aw-msg-body">{message.content}</div>
        )
      ) : null}
      {message.status === "streaming" && !message.content ? (
        <div className="aw-typing">
          <span />
          <span />
          <span />
        </div>
      ) : null}
    </article>
  );
}

const MAX_ATTACHMENT_SIZE = 20 * 1024 * 1024;

function useComposerAttachments(key: string) {
  const inputRef = useRef<HTMLInputElement>(null);
  const [files, setFiles] = useState<File[]>([]);
  const [error, setError] = useState("");
  useEffect(() => {
    if (key) {
      setFiles([]);
      setError("");
    }
  }, [key]);
  function add(incoming: File[]) {
    if (incoming.some((file) => file.size === 0 || file.size > MAX_ATTACHMENT_SIZE)) {
      setError("附件不能为空，且每个不能超过 20 MiB");
      return;
    }
    if (files.length + incoming.length > 5) {
      setError("一次最多携带 5 个附件");
      return;
    }
    setError("");
    setFiles((current) => [...current, ...incoming]);
  }
  return {
    files,
    error,
    inputRef,
    add,
    pick: () => inputRef.current?.click(),
    remove: (index: number) => setFiles((current) => current.filter((_, i) => i !== index)),
    clear: () => setFiles([]),
  };
}

type ComposerAttachments = ReturnType<typeof useComposerAttachments>;

function AttachmentEditor({ value, disabled }: { value: ComposerAttachments; disabled: boolean }) {
  return (
    <div className="aw-attachments">
      <input
        ref={value.inputRef}
        type="file"
        multiple
        hidden
        onChange={(event) => {
          value.add(Array.from(event.target.files ?? []));
          event.target.value = "";
        }}
      />
      {value.files.map((file, index) => (
        <span className="aw-attachment-chip" key={`${file.name}:${file.lastModified}:${index}`}>
          <span>{file.name} · {formatSize(file.size)}</span>
          <button type="button" disabled={disabled} aria-label={`移除附件 ${file.name}`} onClick={() => value.remove(index)}>
            <X size={12} aria-hidden />
          </button>
        </span>
      ))}
      {value.error ? <span className="negative">{value.error}</span> : null}
    </div>
  );
}

function ComposerAddMenu({ value, disabled }: { value: ComposerAttachments; disabled: boolean }) {
  const menuId = useId();
  const rootRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);
  return (
    <div className="aw-composer-menu" ref={rootRef}>
      <button
        type="button"
        className="aw-composer-add"
        aria-label="打开添加菜单"
        title="添加"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={menuId}
        disabled={disabled}
        onClick={() => setOpen((current) => !current)}
      >
        <Plus size={20} aria-hidden />
      </button>
      {open ? (
        <div className="aw-composer-popover" id={menuId} role="menu">
          <button
            type="button"
            role="menuitem"
            onClick={() => {
              setOpen(false);
              value.pick();
            }}
          >
            <Paperclip size={15} aria-hidden /> 添加附件
          </button>
        </div>
      ) : null}
    </div>
  );
}

async function uploadAttachment(workspaceId: string, file: File) {
  const body = new FormData();
  body.append("file", file);
  return requestJSON<Attachment>(`/agent-workspaces/${enc(workspaceId)}/attachments`, {
    method: "POST",
    body,
  });
}

function latestPlan(messages: Message[]): PlanItem[] {
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (message.role !== "tool" || message.name !== "update_plan") continue;
    try {
      const parsed = JSON.parse(message.content) as { steps?: PlanItem[] };
      if (Array.isArray(parsed.steps)) return parsed.steps;
    } catch {
      return [];
    }
  }
  return [];
}

function PlanCard({ steps }: { steps: PlanItem[] }) {
  if (steps.length === 0) return null;
  return (
    <section className="aw-plan" aria-label="任务计划">
      <div className="aw-plan-title"><ListChecks size={14} aria-hidden /> 任务计划</div>
      <ol>
        {steps.map((step) => (
          <li className={`state-${step.status}`} key={step.id}>
            <span className="aw-plan-mark" aria-hidden>{step.status === "completed" ? "✓" : step.status === "in_progress" ? "●" : "○"}</span>
            <span>{step.title}</span>
          </li>
        ))}
      </ol>
    </section>
  );
}

function QuestionCard({
  question,
  workspaceId,
  sessionId,
  canWrite,
  onAnswered,
}: {
  question: Question;
  workspaceId: string;
  sessionId: string;
  canWrite: boolean;
  onAnswered: () => void;
}) {
  const [answer, setAnswer] = useState("");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  async function submit(value: string) {
    if (!value.trim() || pending) return;
    setPending(true);
    setError("");
    try {
      await requestJSON(
        `/agent-workspaces/${enc(workspaceId)}/sessions/${enc(sessionId)}/questions/${enc(question.id)}/answer`,
        { method: "POST", body: JSON.stringify({ answer: value.trim() }) },
      );
      setAnswer("");
      onAnswered();
    } catch (failure) {
      setError(asFailure(failure).message);
    } finally {
      setPending(false);
    }
  }
  return (
    <section className={`aw-question state-${question.status}`} aria-label="智能体询问">
      <div className="aw-question-title">智能体询问</div>
      <p>{question.question}</p>
      {question.status === "answered" ? <div className="aw-question-answer">你的回答：{question.answer}</div> : null}
      {question.status === "cancelled" ? <div className="aw-question-answer">问题已取消</div> : null}
      {question.status === "pending" && canWrite ? (
        question.options.length > 0 ? (
          <div className="aw-question-options">
            {question.options.map((option) => (
              <Button key={option} variant="outline" disabled={pending} onClick={() => void submit(option)}>{option}</Button>
            ))}
          </div>
        ) : (
          <form className="aw-question-form" onSubmit={(event) => { event.preventDefault(); void submit(answer); }}>
            <input aria-label="回答智能体" value={answer} onChange={(event) => setAnswer(event.target.value)} placeholder="输入回答" />
            <Button type="submit" disabled={pending || !answer.trim()}>{pending ? "提交中…" : "回答"}</Button>
          </form>
        )
      ) : null}
      {error ? <p className="negative" role="alert">{error}</p> : null}
    </section>
  );
}

/** 可嵌入其他页面的单会话侧栏，复用工作空间的消息渲染、会话流与输入区。 */
export function AgentSessionPanel({
  workspaceId,
  sessionId: initialSessionId,
  onClose,
  onSessionCreated,
}: {
  workspaceId: string;
  sessionId?: string;
  onClose: () => void;
  onSessionCreated?: (sessionId: string) => void;
}) {
  const [sessionId, setSessionId] = useState<string | undefined>(initialSessionId);
  const [runs, setRuns] = useState<Record<string, Run>>(() => readTerminalRuns(workspaceId));
  const [composerDrafts, setComposerDrafts] = useState<Record<string, string>>({});
  const [draftModelId, setDraftModelId] = useState("");
  const [draftCreatedId, setDraftCreatedId] = useState<string | null>(null);
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<ApiFailure | null>(null);
  const [cancelError, setCancelError] = useState<ApiFailure | null>(null);
  const [modelError, setModelError] = useState<ApiFailure | null>(null);
  const [cancellingId, setCancellingId] = useState<string | null>(null);
  const [resumingId, setResumingId] = useState<string | null>(null);
  const [taskRefresh, setTaskRefresh] = useState(0);
  const scrollRef = useRef<HTMLDivElement>(null);
  const composerRef = useRef<HTMLTextAreaElement>(null);
  const stickRef = useRef(true);

  const workspaceQuery = useQuery({
    queryKey: ["agent-workspace", workspaceId],
    queryFn: () => requestJSON<Workspace>(`/agent-workspaces/${enc(workspaceId)}`),
  });
  const optionsQuery = useQuery({
    queryKey: ["agent-workspace-options"],
    queryFn: () => requestJSON<WorkspaceOptions>("/agent-workspaces/options"),
    staleTime: 30_000,
  });
  const stream = useSessionStream(workspaceId, sessionId, {
    onRun: handleRun,
    onWorkspaceChanged: () => {},
    onSessionUpdated: () => {},
    onTaskEvent: () => setTaskRefresh((value) => value + 1),
  });

  const role: Role = workspaceQuery.data?.role ?? "viewer";
  const canWrite = role === "editor" || role === "admin";
  const inputActions = useInputQueueActions(workspaceId, sessionId, stream, canWrite);
  const models = useMemo(() => optionsQuery.data?.models ?? [], [optionsQuery.data]);
  const noModels = optionsQuery.isSuccess && models.length === 0;
  const aligned = !!sessionId && stream.forSession === sessionId;
  const session = aligned ? stream.session : null;
  const messages = aligned ? stream.messages : [];
  const displayedMessages = useMemo(() => conversationMessages(messages), [messages]);
  const loading = !!sessionId && (!aligned || stream.loading);
  const error = aligned ? stream.error : null;
  const runOverride = sessionId ? runs[sessionId] : undefined;
  const activeRun = aligned
    ? isActiveRun(session?.active_run)
      ? session.active_run
      : isActiveRun(runOverride)
        ? runOverride
        : null
    : null;
  const resumableRun =
    aligned && !activeRun
      ? isResumableRun(runOverride)
        ? runOverride
        : isResumableRun(session?.active_run)
          ? session.active_run
          : null
      : null;
  const runFailure = aligned
    ? runOverride?.status === "failed"
      ? runOverride.error || "运行失败"
      : session?.active_run?.status === "failed"
        ? session.active_run.error || "运行失败"
        : null
    : null;
  const tasksRunId = activeRun?.id ?? (aligned ? runOverride?.id : null) ?? null;
  const composerKey = sessionId ?? "__new";
  const attachments = useComposerAttachments(composerKey);
  const composer = composerDrafts[composerKey] ?? "";
  const modelValue = sessionId ? (session?.model_id ?? "") : draftModelId || models[0]?.id || "";
  const canSend = canWrite && !noModels && !sending && (!!composer.trim() || attachments.files.length > 0);
  const sendDisabled = !canSend || (sessionId ? !session || loading : !modelValue);
  const currentModelMissing =
    !!sessionId &&
    !!session?.model_id &&
    models.length > 0 &&
    !models.some((model) => model.id === session.model_id);
  const modelDisabled =
    !canWrite || optionsQuery.isPending || models.length === 0 || (!!sessionId && (!session || !!activeRun));

  function handleRun(run: Run) {
    setRuns((prev) => {
      const existing = prev[run.session_id];
      const isResume =
        existing && existing.id === run.id && isResumableRun(existing) && run.status === "queued";
      if (existing && existing.id === run.id && runRank(existing.status) > runRank(run.status) && !isResume) {
        return prev;
      }
      return { ...prev, [run.session_id]: run };
    });
  }

  function setComposer(value: string) {
    setComposerDrafts((prev) => ({ ...prev, [composerKey]: value }));
  }

  function newSession() {
    if (!canWrite) return;
    setSessionId(undefined);
    setDraftCreatedId(null);
    setDraftModelId(models[0]?.id ?? "");
    setSendError(null);
    setCancelError(null);
    setModelError(null);
    setCancellingId(null);
    setResumingId(null);
    stickRef.current = true;
    composerRef.current?.focus();
  }

  async function changeSessionModel(value: string) {
    if (!sessionId) {
      setDraftModelId(value);
      return;
    }
    if (!canWrite || !value || !session) return;
    setModelError(null);
    try {
      await requestJSON(`/agent-workspaces/${enc(workspaceId)}/sessions/${enc(sessionId)}`, {
        method: "PATCH",
        body: JSON.stringify({ model_id: value }),
      });
      stream.resync();
    } catch (failure) {
      setModelError(asFailure(failure));
    }
  }

  async function submitMessage(delivery: "auto" | "steer" = "auto") {
    const content = composer.trim();
    if ((!content && attachments.files.length === 0) || sending || !canWrite) return;
    if (noModels || (!sessionId && !modelValue)) return;
    setSending(true);
    setSendError(null);
    const clientId = newClientId();
    try {
      let sid = sessionId ?? draftCreatedId;
      if (!sid) {
        const created = await requestJSON<{ id: string }>(
          `/agent-workspaces/${enc(workspaceId)}/sessions`,
          { method: "POST", body: JSON.stringify({ model_id: modelValue || null }) },
        );
        sid = created.id;
        setDraftCreatedId(sid);
      }
      if (sessionId && !session) throw new ApiFailure("会话尚未加载完成", 0);
      const uploaded = await Promise.all(attachments.files.map((file) => uploadAttachment(workspaceId, file)));
      const result = await requestJSON<{ message: Message | null; input: PendingMessage | null; run: Run }>(
        `/agent-workspaces/${enc(workspaceId)}/sessions/${enc(sid)}/messages`,
        {
          method: "POST",
          body: JSON.stringify({ content, client_id: clientId, attachment_paths: uploaded.map((file) => file.path), delivery }),
        },
      );
      if (result.message) stream.appendMessage(result.message);
      if (result.input) stream.upsertInput(result.input);
      if (result.run) handleRun(result.run);
      if (!sessionId) {
        setDraftCreatedId(null);
        setSessionId(sid);
        onSessionCreated?.(sid);
      }
      attachments.clear();
      setComposerDrafts((prev) => {
        const next = { ...prev };
        delete next[composerKey];
        return next;
      });
    } catch (failure) {
      const failureDetail = asFailure(failure);
      setSendError(failureDetail);
      if (failureDetail.status === 409) stream.resync();
    } finally {
      setSending(false);
    }
  }

  async function stopRun() {
    if (!activeRun || cancellingId) return;
    setCancelError(null);
    setCancellingId(activeRun.id);
    try {
      await requestJSON(`/agent-workspace-runs/${enc(activeRun.id)}/cancel`, { method: "POST" });
    } catch (failure) {
      setCancelError(asFailure(failure));
      setCancellingId(null);
    }
  }

  async function resumeRun() {
    if (!resumableRun || !canWrite || resumingId) return;
    const run = resumableRun;
    setCancelError(null);
    setResumingId(run.id);
    try {
      await requestJSON(`/agent-workspace-runs/${enc(run.id)}/resume`, { method: "POST" });
      handleRun({ ...run, status: "queued", error: null, finished_at: null });
    } catch (failure) {
      setCancelError(asFailure(failure));
      stream.resync();
    } finally {
      setResumingId(null);
    }
  }

  useEffect(() => {
    writeTerminalRuns(workspaceId, runs);
  }, [runs, workspaceId]);

  useEffect(() => {
    const element = scrollRef.current;
    if (element && stickRef.current) element.scrollTop = element.scrollHeight;
    if (cancellingId && (!activeRun || activeRun.id !== cancellingId)) setCancellingId(null);
  });

  return (
    <aside id="tenant-agent-panel" className="agent-session-panel aw-page" aria-label="智能体会话">
      <section className="aw-chat agent-session-chat">
        <header className="aw-chat-head agent-session-head">
          <div className="agent-session-heading">
            <span className="agent-session-icon" aria-hidden>
              <Bot size={18} />
            </span>
            <div className="aw-chat-heading">
              <h2 className="aw-chat-title">智能体</h2>
              <p className="agent-session-name" title={session?.title}>
                {sessionId ? session?.title || "当前会话" : "新会话"}
              </p>
            </div>
          </div>
          <div className="aw-chat-actions">
            {canWrite ? (
              <button
                type="button"
                className="aw-icon-btn"
                aria-label="新建会话"
                title="新建会话"
                onClick={newSession}
              >
                <Plus size={18} aria-hidden />
              </button>
            ) : null}
            <Link
              className="aw-icon-btn"
              aria-label="打开完整智能体页面"
              title="打开完整智能体页面"
              to={`/agent-workspaces/${enc(workspaceId)}${sessionId ? `/sessions/${enc(sessionId)}` : ""}`}
            >
              <ExternalLink size={17} aria-hidden />
            </Link>
            <button
              type="button"
              className="aw-icon-btn"
              aria-label="关闭智能体"
              title="关闭智能体"
              onClick={onClose}
            >
              <X size={17} aria-hidden />
            </button>
          </div>
        </header>

        {noModels ? (
          <output className="aw-alert warn aw-chat-alert">
            <TriangleAlert size={15} aria-hidden />
            <span>当前没有可用模型，无法发起或继续对话，请联系管理员配置模型。</span>
          </output>
        ) : null}
        {optionsQuery.isError ? (
          <div className="aw-alert warn aw-chat-alert" role="alert">
            <TriangleAlert size={15} aria-hidden />
            <span>模型列表加载失败：{asFailure(optionsQuery.error).message}</span>
          </div>
        ) : null}
        {modelError ? (
          <p role="alert" className="negative aw-inline-error aw-chat-alert">
            {modelError.message}
          </p>
        ) : null}

        <div
          className="aw-messages agent-session-messages"
          ref={scrollRef}
          onScroll={(event) => {
            const element = event.currentTarget;
            stickRef.current = element.scrollHeight - element.scrollTop - element.clientHeight < 120;
          }}
        >
          {loading ? (
            <p className="aw-loading">
              <LoaderCircle size={15} className="aw-spin" aria-hidden />
              正在加载会话…
            </p>
          ) : null}
          {error ? (
            <div className="aw-error-card" role="alert">
              <p>{error.message}</p>
              <div className="aw-error-actions">
                <Button variant="outline" className="aw-small-btn" onClick={stream.resync}>
                  重新加载
                </Button>
              </div>
            </div>
          ) : null}
          {!loading && !error && displayedMessages.length === 0 ? (
            <div className="aw-chat-empty">
              <span className="aw-empty-icon">
                {sessionId ? <Bot size={22} aria-hidden /> : <Sparkles size={22} aria-hidden />}
              </span>
              <strong>{sessionId ? "这个会话还没有消息" : "开始一个新会话"}</strong>
              <p>
                {sessionId ? "在下方输入消息开始对话。" : "选择模型并发送第一条消息。"}
              </p>
            </div>
          ) : null}
          {displayedMessages.map((message) => (
            <MessageCard key={message.id} message={message} />
          ))}
          <PlanCard steps={latestPlan(messages)} />
          {aligned && sessionId ? stream.questions.map((question) => (
            <QuestionCard key={question.id} question={question} workspaceId={workspaceId} sessionId={sessionId} canWrite={canWrite} onAnswered={stream.resync} />
          )) : null}
          {aligned && stream.status === "error" && session && !error ? (
            <div className="aw-reconnect" role="alert">
              <TriangleAlert size={14} aria-hidden />
              <span>实时连接已断开，可能无法继续收到更新。</span>
              <button type="button" className="aw-link-btn" onClick={stream.resync}>
                重新连接
              </button>
            </div>
          ) : null}
        </div>

        <div className="aw-composer-wrap agent-session-composer">
          {runFailure ? (
            <div className="aw-alert danger" role="alert">
              <TriangleAlert size={14} aria-hidden />
              <span>运行失败：{runFailure}</span>
            </div>
          ) : null}
          {sendError ? (
            <p role="alert" className="negative aw-inline-error">
              {sendError.message}
            </p>
          ) : null}
          {cancelError ? (
            <p role="alert" className="negative aw-inline-error">
              {cancelError.message}
            </p>
          ) : null}
          {activeRun ? (
            <output className="aw-run-note">
              <LoaderCircle size={13} className="aw-spin" aria-hidden />
              {activeRun.status === "queued"
                ? "运行排队中，新消息可继续加入队列。"
                : "运行进行中，新消息默认排队，也可立即注入当前运行。"}
            </output>
          ) : null}
          {aligned ? (
            <InputQueuePanel
              inputs={stream.inputs}
              paused={stream.inputQueuePaused}
              activeRun={activeRun}
              canWrite={canWrite}
              actions={inputActions}
            />
          ) : null}
          {resumableRun ? (
            <output className="aw-run-note">
              <RotateCcw size={13} aria-hidden />
              {resumableRun.status === "interrupted"
                ? "运行已中断，可点击恢复按钮从上次进度继续。"
                : "运行已停止，可点击恢复按钮继续上次任务。"}
            </output>
          ) : null}
          {tasksRunId ? (
            <RunTasksPanel runId={tasksRunId} canWrite={canWrite} refreshKey={taskRefresh} />
          ) : null}
          {!canWrite ? <p className="aw-role-note">当前为查看者，只能浏览会话。</p> : null}
          <form
            className="aw-composer"
            onSubmit={(event) => {
              event.preventDefault();
              if (resumableRun) void resumeRun();
              else void submitMessage();
            }}
          >
            <AttachmentEditor value={attachments} disabled={!canWrite || sending} />
            <textarea
              ref={composerRef}
              aria-label="消息内容"
              placeholder={
                canWrite
                  ? activeRun
                    ? "当前运行尚未结束，可先输入下一条消息…"
                    : "和 Agent 一起工作"
                  : "查看者只能浏览，不能发送消息"
              }
              value={composer}
              disabled={!canWrite}
              onChange={(event) => setComposer(event.target.value)}
              onKeyDown={(event) => {
                if (event.nativeEvent.isComposing) return;
                if (event.key === "Enter" && !event.shiftKey) {
                  event.preventDefault();
                  if (resumableRun) {
                    if (canWrite && resumingId !== resumableRun.id) void resumeRun();
                  } else if (!sendDisabled) {
                    void submitMessage();
                  }
                }
              }}
              rows={2}
            />
            <div className="aw-composer-bar">
              <ComposerAddMenu value={attachments} disabled={!canWrite || sending} />
              <span
                className="aw-composer-access"
                title="Enter 发送，Shift+Enter 换行；内容会发送给所选模型"
              >
                {canWrite ? "完全访问" : "只读访问"}
              </span>
              <label className="aw-model">
                <select
                  aria-label="模型"
                  value={modelValue}
                  disabled={modelDisabled}
                  onChange={(event) => void changeSessionModel(event.target.value)}
                >
                  {models.length === 0 ? (
                    <option value={modelValue}>
                      {optionsQuery.isPending ? "加载模型…" : "无可用模型"}
                    </option>
                  ) : (
                    <>
                      {!modelValue ? <option value="">默认模型</option> : null}
                      {currentModelMissing ? (
                        <option value={modelValue}>{session?.model_name ?? "当前模型"}</option>
                      ) : null}
                      {models.map((model) => (
                        <option key={model.id} value={model.id}>
                          {model.name}
                          {model.provider_name ? ` · ${model.provider_name}` : ""}
                        </option>
                      ))}
                    </>
                  )}
                </select>
              </label>
              <ComposerActionButton
                activeRun={activeRun}
                resumableRun={resumableRun}
                canWrite={canWrite}
                sending={sending}
                sendDisabled={sendDisabled}
                stopping={cancellingId === activeRun?.id}
                resuming={resumingId === resumableRun?.id}
                onStop={() => void stopRun()}
                onResume={() => void resumeRun()}
                onSteer={() => void submitMessage("steer")}
              />
            </div>
          </form>
        </div>
      </section>
    </aside>
  );
}

/* -------------------------------------------------------------------------- */
/*                            Workspace entry page                            */
/* -------------------------------------------------------------------------- */

function CreateWorkspaceDialog({
  mode,
  directory,
  createDirectory,
  suggestedName,
  onClose,
  onCreated,
}: {
  mode: "managed" | "directory";
  /** 展示用的目录（服务端规范化后的显示值）。 */
  directory?: string;
  /** 创建请求使用的目录输入（保留用户原始输入，便于服务端解析，如 `lab:`）。 */
  createDirectory?: string;
  suggestedName?: string;
  onClose: () => void;
  onCreated: (id: string) => void;
}) {
  const [name, setName] = useState(suggestedName ?? "");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ApiFailure | null>(null);
  const title = mode === "directory" ? "确认绑定目录工作空间" : "新建托管工作空间";

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) {
      setError(new ApiFailure("请填写工作空间名称", 0));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const body =
        mode === "directory"
          ? { name: trimmed, directory: createDirectory ?? directory ?? "" }
          : { name: trimmed, directory: null };
      const created = await requestJSON<{ id: string }>("/agent-workspaces", {
        method: "POST",
        body: JSON.stringify(body),
      });
      onCreated(created.id);
    } catch (failure) {
      setError(asFailure(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !busy) onClose();
      }}
    >
      <DialogContent>
        <form className="aw-dialog-form" onSubmit={submit}>
          <DialogHeader>
            <DialogTitle>{title}</DialogTitle>
            <DialogDescription>
              {mode === "directory"
                ? "该目录尚未绑定为工作空间。确认后将创建一个直接使用该目录的工作空间。"
                : "托管工作空间由平台管理目录，适合从空目录开始的新任务；已登记目录可通过 URL 的 directory 参数打开并绑定。"}
            </DialogDescription>
          </DialogHeader>
          {mode === "directory" ? (
            <>
              <div className="aw-dialog-dir">
                <FolderSearch size={15} aria-hidden />
                <code>{directory}</code>
              </div>
              <p className="aw-alert warn">
                这是已登记的真实目录：智能体与人工的修改会直接写入真实文件。删除工作空间只会解除绑定，不会删除目录。
              </p>
            </>
          ) : null}
          <label className="aw-field">
            <span>工作空间名称</span>
            <input
              autoFocus
              value={name}
              maxLength={80}
              placeholder="例如 apps-web"
              onChange={(event) => {
                setName(event.target.value);
                setError(null);
              }}
            />
          </label>
          <Feedback error={error} />
          <DialogFooter>
            <Button type="button" variant="outline" onClick={onClose} disabled={busy}>
              取消
            </Button>
            <Button type="submit" disabled={busy || !name.trim()}>
              {busy ? "创建中…" : "创建并打开"}
            </Button>
          </DialogFooter>
        </form>
      </DialogContent>
    </Dialog>
  );
}

function DirectorySources() {
  const queryClient = useQueryClient();
  const directories = useQuery({
    queryKey: ["agent-workspace-directories"],
    queryFn: () => requestJSON<DirectoryRoot[]>("/agent-workspace-directories"),
  });
  const [alias, setAlias] = useState("");
  const [rootPath, setRootPath] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ApiFailure | null>(null);
  const [notice, setNotice] = useState("");

  async function add(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const nextAlias = alias.trim();
    const nextPath = rootPath.trim();
    if (!nextAlias || !nextPath || busy) return;
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      await requestJSON<{ id: string }>("/agent-workspace-directories", {
        method: "POST",
        body: JSON.stringify({ alias: nextAlias, root_path: nextPath }),
      });
      await queryClient.invalidateQueries({ queryKey: ["agent-workspace-directories"] });
      await queryClient.invalidateQueries({ queryKey: ["agent-workspace-options"] });
      setAlias("");
      setRootPath("");
      setNotice(`已登记目录源「${nextAlias}」`);
    } catch (failure) {
      setError(asFailure(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <section className="aw-panel aw-dir-panel" aria-labelledby="aw-dir-heading">
      <div className="aw-section-head">
        <div>
          <h2 id="aw-dir-heading">目录源管理</h2>
          <p className="aw-section-desc">
            登记服务器上已授权的代码目录根；成员可通过「别名:相对路径」把这些目录绑定为工作空间。
          </p>
        </div>
      </div>
      {directories.isPending ? (
        <p className="aw-loading">
          <LoaderCircle size={15} className="aw-spin" aria-hidden />
          正在加载目录源…
        </p>
      ) : null}
      {directories.isError ? (
        <p role="alert" className="negative aw-inline-error">
          {asFailure(directories.error).message}
        </p>
      ) : null}
      {directories.data?.length ? (
        <div className="aw-dir-list">
          {directories.data.map((root) => (
            <span className="aw-dir-item" key={root.id}>
              <FolderCog size={13} aria-hidden />
              <code>{root.alias}</code>
              <span className="muted">登记于 {formatTime(root.created_at)}</span>
            </span>
          ))}
        </div>
      ) : null}
      {directories.isSuccess && directories.data?.length === 0 ? (
        <p className="aw-empty-note">尚未登记目录源。</p>
      ) : null}
      <form className="aw-dir-form" onSubmit={add}>
        <label className="aw-field">
          <span>目录别名</span>
          <input
            value={alias}
            placeholder="例如 code"
            onChange={(event) => {
              setAlias(event.target.value);
              setError(null);
            }}
          />
        </label>
        <label className="aw-field">
          <span>根路径</span>
          <input
            value={rootPath}
            placeholder="服务器上的绝对路径，例如 /srv/code"
            onChange={(event) => {
              setRootPath(event.target.value);
              setError(null);
            }}
          />
        </label>
        <Button type="submit" disabled={busy || !alias.trim() || !rootPath.trim()}>
          {busy ? "登记中…" : "登记目录源"}
        </Button>
      </form>
      <Feedback error={error} />
      {notice ? (
        <output className="positive aw-inline-note">
          {notice}
        </output>
      ) : null}
    </section>
  );
}

function AgentWorkspaceHome({ me }: { me: Props["me"] }) {
  const navigate = useNavigate();
  const location = useLocation();
  const [resolving, setResolving] = useState(false);
  const [resolveError, setResolveError] = useState<ApiFailure | null>(null);
  const [directoryPrompt, setDirectoryPrompt] = useState<{
    display: string;
    input: string;
    suggestedName: string;
  } | null>(null);
  const [createOpen, setCreateOpen] = useState(false);

  const workspacesQuery = useQuery({
    queryKey: ["agent-workspaces"],
    queryFn: () => requestJSON<Workspace[]>("/agent-workspaces"),
    refetchInterval: 8000,
  });
  const optionsQuery = useQuery({
    queryKey: ["agent-workspace-options"],
    queryFn: () => requestJSON<WorkspaceOptions>("/agent-workspaces/options"),
    staleTime: 30_000,
  });
  const workspaces = workspacesQuery.data ?? [];
  const models = optionsQuery.data?.models ?? [];
  const roots = optionsQuery.data?.directory_roots ?? [];
  const noModels = optionsQuery.isSuccess && models.length === 0;
  const canManageDirectories = optionsQuery.data?.can_manage_directories ?? false;
  const canSeeModels = me.permissions.includes("models");

  useEffect(() => {
    const query = new URLSearchParams(location.search);
    const value = (
      query.get("workspace") ??
      query.get("workspaceId") ??
      query.get("workspace_id") ??
      query.get("id") ??
      query.get("directory") ??
      query.get("dir") ??
      query.get("path") ??
      ""
    ).trim();
    if (!value) {
      setResolving(false);
      setResolveError(null);
      return;
    }
    let active = true;
    setResolving(true);
    setResolveError(null);
    void (async () => {
      try {
        const result = await requestJSON<ResolveResult>("/agent-workspaces/resolve", {
          method: "POST",
          body: JSON.stringify({ input: value }),
        });
        if (!active) return;
        if (result.kind === "workspace" && result.workspace) {
          navigate(`/agent-workspaces/${enc(result.workspace.id)}`, { replace: true });
          return;
        }
        setDirectoryPrompt({
          display: result.directory?.input ?? value,
          input: value,
          suggestedName: result.directory?.suggested_name ?? "",
        });
      } catch (failure) {
        if (active) setResolveError(asFailure(failure));
      } finally {
        if (active) setResolving(false);
      }
    })();
    return () => {
      active = false;
    };
  }, [location.search, navigate]);

  function onCreated(id: string) {
    setCreateOpen(false);
    setDirectoryPrompt(null);
    void workspacesQuery.refetch();
    navigate(`/agent-workspaces/${enc(id)}`);
  }

  return (
    <div className="aw-home">
      <section className="aw-hero">
        <span className="aw-kicker">
          <Sparkles size={14} aria-hidden />
          智能体中心
        </span>
        <h1>Agent 工作空间</h1>
        <p className="aw-lede">
          给一个已授权的代码目录配一个三栏工作台：左侧管理会话，中间与智能体对话，右侧查看文件和更改。
        </p>
        <p className="aw-fine">
          通过 URL 参数直接打开：<code>/agent-workspaces?workspace=&lt;工作空间 ID 或目录&gt;</code>，或{" "}
          <code>/agent-workspaces?directory=code:apps/web</code>。也可从下方最近工作空间进入。目录参数只接受管理员登记的目录源（格式为「别名:相对路径」），不接受宿主绝对路径。文件内容会发送给所选模型供应商，请勿在目录中存放凭据。
        </p>
        {resolving ? (
          <output className="aw-hint">
            <LoaderCircle size={15} className="aw-spin" aria-hidden />
            正在按 URL 参数打开工作空间…
          </output>
        ) : null}
        {resolveError ? (
          <p role="alert" className="negative aw-resolve-error">
            {resolveError.status === 403 || resolveError.status === 404
              ? `不可用或无权访问（${resolveError.message}）`
              : resolveError.message}
          </p>
        ) : null}
        {roots.length > 0 ? (
          <p className="aw-hint">
            已登记目录源：{roots.join("、")}
          </p>
        ) : null}
      </section>

      {noModels ? (
        <output className="aw-alert warn">
          <TriangleAlert size={15} aria-hidden />
          <span>
            当前没有可用模型，可以浏览已有工作空间的文件，但无法新建会话或发送消息。
            {canSeeModels ? (
              <>
                {" "}
                <Link to="/agents/models">前往模型管理</Link> 配置模型。
              </>
            ) : (
              " 请联系管理员在模型管理中配置支持流式与工具调用的模型。"
            )}
          </span>
        </output>
      ) : null}
      {optionsQuery.isError ? (
        <div className="aw-alert warn" role="alert">
          <TriangleAlert size={15} aria-hidden />
          <span>模型选项加载失败：{asFailure(optionsQuery.error).message}</span>
        </div>
      ) : null}

      <section className="aw-panel" aria-labelledby="aw-recent-heading">
        <div className="aw-section-head">
          <div>
            <h2 id="aw-recent-heading">最近工作空间</h2>
            <p className="aw-section-desc">你被授予角色的 Agent 工作空间，点击卡片直接进入。</p>
          </div>
          <Button variant="outline" onClick={() => setCreateOpen(true)}>
            <Plus size={15} aria-hidden />
            新建托管工作空间
          </Button>
        </div>
        {workspacesQuery.isPending ? (
          <p className="aw-loading">
            <LoaderCircle size={15} className="aw-spin" aria-hidden />
            正在加载工作空间…
          </p>
        ) : null}
        {workspacesQuery.isError ? (
          <div className="aw-error-card" role="alert">
            <p>{asFailure(workspacesQuery.error).message}</p>
            <Button variant="outline" onClick={() => void workspacesQuery.refetch()}>
              重试
            </Button>
          </div>
        ) : null}
        {workspacesQuery.isSuccess && workspaces.length === 0 ? (
          <div className="aw-empty-block">
            <span className="aw-empty-icon">
              <FolderGit2 size={22} aria-hidden />
            </span>
            <strong>还没有可用的工作空间</strong>
            <p>通过 URL 的 directory 参数（如 code:apps/web）打开并绑定目录，或新建一个托管工作空间。</p>
          </div>
        ) : null}
        {workspaces.length > 0 ? (
          <div className="aw-ws-grid">
            {workspaces.map((workspace) => (
              <button
                key={workspace.id}
                type="button"
                className="aw-ws-card"
                onClick={() => navigate(`/agent-workspaces/${enc(workspace.id)}`)}
              >
                <span className="aw-ws-card-top">
                  <span className="aw-ws-icon">
                    {workspace.source_kind === "directory" ? (
                      <FolderGit2 size={17} aria-hidden />
                    ) : (
                      <Bot size={17} aria-hidden />
                    )}
                  </span>
                  <span className="aw-ws-name">{workspace.name}</span>
                  <ChevronRight size={15} className="aw-ws-arrow" aria-hidden />
                </span>
                <span className="aw-ws-meta">
                  <span className={`aw-chip role-${workspace.role}`}>
                    {ROLE_LABEL[workspace.role] ?? workspace.role}
                  </span>
                  <span className="aw-chip" title={workspace.source_label || undefined}>
                    {sourceChipLabel(workspace)}
                  </span>
                </span>
                {workspace.source_label &&
                workspace.source_label !== SOURCE_LABEL[workspace.source_kind] &&
                workspace.source_label !== sourceChipLabel(workspace) ? (
                  <span className="aw-ws-source" title={workspace.source_label}>
                    {workspace.source_label}
                  </span>
                ) : null}
                <span className="aw-ws-foot">
                  更新于 {formatTime(workspace.updated_at)} · <code>{workspace.id.slice(0, 8)}</code>
                </span>
              </button>
            ))}
          </div>
        ) : null}
      </section>

      {canManageDirectories ? <DirectorySources /> : null}

      {createOpen ? (
        <CreateWorkspaceDialog
          mode="managed"
          onClose={() => setCreateOpen(false)}
          onCreated={onCreated}
        />
      ) : null}
      {directoryPrompt ? (
        <CreateWorkspaceDialog
          mode="directory"
          directory={directoryPrompt.display}
          createDirectory={directoryPrompt.input}
          suggestedName={directoryPrompt.suggestedName}
          onClose={() => setDirectoryPrompt(null)}
          onCreated={onCreated}
        />
      ) : null}
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/*                                Members dialog                              */
/* -------------------------------------------------------------------------- */

function MembersDialog({
  workspaceId,
  role,
  onClose,
}: {
  workspaceId: string;
  role: Role;
  onClose: () => void;
}) {
  const queryClient = useQueryClient();
  const isAdmin = role === "admin";
  const membersQuery = useQuery({
    queryKey: ["agent-workspace-members", workspaceId],
    queryFn: () => requestJSON<WorkspaceMember[]>(`/agent-workspaces/${enc(workspaceId)}/members`),
  });
  const optionsQuery = useQuery({
    queryKey: ["member-options"],
    queryFn: () => requestJSON<MemberOption[]>("/member-options"),
    enabled: isAdmin,
  });
  const [selected, setSelected] = useState("");
  const [nextRole, setNextRole] = useState<Role>("editor");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ApiFailure | null>(null);
  const [notice, setNotice] = useState("");

  const members = membersQuery.data ?? [];
  const available = (optionsQuery.data ?? []).filter(
    (option) => !members.some((member) => member.membership_id === option.id),
  );

  async function addMember(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!selected || busy) return;
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      await requestJSON(`/agent-workspaces/${enc(workspaceId)}/members`, {
        method: "POST",
        body: JSON.stringify({ membership_id: selected, role: nextRole }),
      });
      await queryClient.invalidateQueries({ queryKey: ["agent-workspace-members", workspaceId] });
      setSelected("");
      setNotice("已添加成员");
    } catch (failure) {
      setError(asFailure(failure));
    } finally {
      setBusy(false);
    }
  }

  async function removeMember(member: WorkspaceMember) {
    if (busy) return;
    setBusy(true);
    setError(null);
    setNotice("");
    try {
      await requestJSON(
        `/agent-workspaces/${enc(workspaceId)}/members/${enc(member.membership_id)}`,
        { method: "DELETE" },
      );
      await queryClient.invalidateQueries({ queryKey: ["agent-workspace-members", workspaceId] });
      setNotice(`已移除 ${member.name}`);
    } catch (failure) {
      setError(asFailure(failure));
    } finally {
      setBusy(false);
    }
  }

  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open) onClose();
      }}
    >
      <DialogContent className="aw-members-dialog">
        <DialogHeader>
          <DialogTitle>工作空间成员</DialogTitle>
          <DialogDescription>
            成员按角色访问该工作空间的会话与文件：查看者可浏览，编辑者还可发送消息、保存文件，管理员可管理成员。
          </DialogDescription>
        </DialogHeader>
        <Feedback error={membersQuery.error ?? null} loading={membersQuery.isPending} />
        <ul className="aw-member-list">
          {members.map((member) => (
            <li key={member.membership_id} className="aw-member-row">
              <span className="aw-member-avatar" aria-hidden="true">
                {member.name?.[0] ?? "?"}
              </span>
              <span className="aw-member-name">
                <strong>{member.name}</strong>
                <span className="muted">@{member.username}</span>
              </span>
              <span className={`aw-chip role-${member.role}`}>
                {ROLE_LABEL[member.role] ?? member.role}
              </span>
              {isAdmin ? (
                <button
                  type="button"
                  className="aw-icon-btn aw-member-remove"
                  aria-label={`移除成员 ${member.name}`}
                  title="移除成员"
                  disabled={busy}
                  onClick={() => void removeMember(member)}
                >
                  <Trash2 size={14} aria-hidden />
                </button>
              ) : null}
            </li>
          ))}
          {membersQuery.isSuccess && members.length === 0 ? (
            <li className="aw-empty-note">暂无工作空间成员。</li>
          ) : null}
        </ul>
        {isAdmin ? (
          <form className="aw-member-add" onSubmit={addMember}>
            <label className="aw-field">
              <span>选择成员</span>
              <select
                value={selected}
                onChange={(event) => {
                  setSelected(event.target.value);
                  setError(null);
                }}
              >
                <option value="">请选择成员</option>
                {available.map((option) => (
                  <option key={option.id} value={option.id}>
                    {option.name} @{option.username}
                  </option>
                ))}
              </select>
            </label>
            <label className="aw-field aw-field-role">
              <span>角色</span>
              <select
                value={nextRole}
                onChange={(event) => setNextRole(event.target.value as Role)}
              >
                <option value="viewer">查看者</option>
                <option value="editor">编辑者</option>
                <option value="admin">管理员</option>
              </select>
            </label>
            <Button type="submit" disabled={!selected || busy}>
              {busy ? "处理中…" : "添加成员"}
            </Button>
          </form>
        ) : (
          <p className="aw-empty-note">只有工作空间管理员可以添加或移除成员。</p>
        )}
        <Feedback error={error} />
        {notice ? (
          <output className="positive aw-inline-note">
            {notice}
          </output>
        ) : null}
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>
            关闭
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}

/* -------------------------------------------------------------------------- */
/*                              Files / changes                               */
/* -------------------------------------------------------------------------- */

type FilePreviewKind = "markdown" | "html" | "json";

const FILE_PREVIEW_LABEL: Record<FilePreviewKind, string> = {
  markdown: "Markdown",
  html: "HTML",
  json: "JSON",
};

function filePreviewKind(path: string): FilePreviewKind | null {
  const extension = path.toLocaleLowerCase().split(".").pop();
  if (extension === "md" || extension === "markdown") return "markdown";
  if (extension === "html" || extension === "htm") return "html";
  if (extension === "json") return "json";
  return null;
}

function HtmlFilePreview({ source, path }: { source: string; path: string }) {
  const preview = useMemo(() => buildStaticPreview(source), [source]);
  return (
    <div className="aw-html-preview">
      {preview.externalLimited ? (
        <p className="aw-preview-note">
          <Info size={13} aria-hidden />
          检测到外部资源，已在隔离预览中限制加载；源文件内容保持不变。
        </p>
      ) : null}
      <iframe
        className="aw-html-preview-frame"
        title={`${path} HTML 预览`}
        sandbox=""
        srcDoc={preview.html}
        referrerPolicy="no-referrer"
      />
    </div>
  );
}

function JsonFilePreview({ source }: { source: string }) {
  const result = useMemo(() => {
    try {
      return { formatted: JSON.stringify(JSON.parse(source), null, 2) ?? "", error: null };
    } catch (error) {
      return {
        formatted: null,
        error: error instanceof Error ? error.message : "无法解析 JSON 内容",
      };
    }
  }, [source]);

  if (result.error !== null || result.formatted === null) {
    const message = result.error ?? "无法解析 JSON 内容";
    const positionMatch = message.match(/position\s+(\d+)/i);
    const position = positionMatch ? Number(positionMatch[1]) : null;
    const beforeError = position === null ? "" : source.slice(0, position);
    const line = position === null ? null : beforeError.split("\n").length;
    const column = position === null ? null : position - beforeError.lastIndexOf("\n");
    return (
      <div className="aw-json-error" role="alert">
        <TriangleAlert size={18} aria-hidden />
        <div>
          <strong>JSON 格式有误</strong>
          {line !== null && column !== null ? (
            <p>
              第 {line} 行，第 {column} 列
            </p>
          ) : null}
          <p>{message}</p>
          <span>修正后可重新预览，当前草稿不会丢失。</span>
        </div>
      </div>
    );
  }

  const lines = result.formatted.split("\n");
  return (
    <section className="aw-code-wrap aw-json-preview" aria-label="格式化 JSON 预览">
      {lines.length <= 4000 ? (
        <pre className="aw-code-nums" aria-hidden="true">
          {lines.map((_, index) => index + 1).join("\n")}
        </pre>
      ) : null}
      <pre className="aw-code-text aw-json-code">
        {lines.map((line, index) => (
          <span className="aw-json-line" key={`${index}-${line}`}>
            {highlightLine(line, "preview.json")}
          </span>
        ))}
      </pre>
    </section>
  );
}

function FilePreview({ kind, source, path }: { kind: FilePreviewKind; source: string; path: string }) {
  if (!source.trim()) {
    return (
      <div className="aw-preview-empty">
        <FileText size={28} strokeWidth={1.4} aria-hidden />
        <strong>暂无内容</strong>
        <span>切换到编辑，添加{FILE_PREVIEW_LABEL[kind]}内容后即可预览。</span>
      </div>
    );
  }
  if (kind === "markdown") {
    return (
      <div className="aw-markdown-preview">
        <MarkdownBody content={source} />
      </div>
    );
  }
  if (kind === "html") return <HtmlFilePreview source={source} path={path} />;
  return <JsonFilePreview source={source} />;
}

function FileEditor({ files }: { files: FileBrowser }) {
  const { file, draft, editing, loading, error, conflict, saveError, notice, viewMode } = files;
  const lines = useMemo(() => (file ? file.content.split("\n") : []), [file]);
  const path = files.activePath ?? file?.path ?? "";
  const previewKind = filePreviewKind(path);
  const showPreview = viewMode === "preview" && previewKind !== null;
  return (
    <div className="aw-file-pane">
      {notice ? (
        <output className="aw-file-notice">
          <Info size={13} aria-hidden />
          <span>{notice}</span>
        </output>
      ) : null}
      {conflict ? (
        <div className="aw-conflict" role="alert">
          <div className="aw-conflict-head">
            <TriangleAlert size={15} aria-hidden />
            <strong>保存失败：版本冲突</strong>
          </div>
          <p>{conflict.message || "文件已被其他操作更新，你的草稿尚未保存。"}</p>
          <p className="aw-conflict-meta">
            服务端当前版本：{shortVersion(conflict.current_version)}。你的草稿仍保留在编辑器中。
          </p>
          <div className="aw-conflict-actions">
            <Button
              variant="outline"
              className="aw-small-btn"
              onClick={() => void files.reloadFile()}
            >
              重新加载
            </Button>
            <span className="aw-conflict-tip">重新加载会丢弃当前草稿并获取服务端最新内容。</span>
          </div>
          {conflict.current_content !== null ? (
            <details className="aw-conflict-preview">
              <summary>查看服务端当前内容</summary>
              <pre>{conflict.current_content}</pre>
            </details>
          ) : null}
        </div>
      ) : null}
      {saveError ? (
        <p role="alert" className="negative aw-inline-error">
          {saveError.message}
        </p>
      ) : null}
      {error ? (
        <div className="aw-error-card" role="alert">
          <p>{error.message}</p>
          <div className="aw-error-actions">
            <Button
              variant="outline"
              className="aw-small-btn"
              onClick={() => void files.reloadFile()}
            >
              重新加载
            </Button>
            <Button
              variant="outline"
              className="aw-small-btn"
              onClick={() => void files.closeFile()}
            >
              返回文件列表
            </Button>
          </div>
        </div>
      ) : null}
      {loading ? (
        <p className="aw-loading">
          <LoaderCircle size={15} className="aw-spin" aria-hidden />
          正在加载文件…
        </p>
      ) : null}
      {!loading && file && showPreview && previewKind ? (
        <FilePreview kind={previewKind} source={draft ?? file.content} path={path} />
      ) : null}
      {!loading && file && !showPreview && editing ? (
        <textarea
          className="aw-editor"
          aria-label="文件内容"
          value={draft ?? file.content}
          onChange={(event) => files.changeDraft(event.target.value)}
          onKeyDown={(event) => {
            if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
              event.preventDefault();
              void files.saveFile();
            }
          }}
          spellCheck={false}
          wrap="off"
        />
      ) : null}
      {!loading && file && !showPreview && !editing ? (
        <div className="aw-code-wrap">
          {lines.length <= 4000 ? (
            <pre className="aw-code-nums" aria-hidden="true">
              {lines.map((_, index) => index + 1).join("\n")}
            </pre>
          ) : null}
          <pre className="aw-code-text">{file.content || "（空文件）"}</pre>
        </div>
      ) : null}
    </div>
  );
}

function TreePane({ files, marks }: { files: FileBrowser; marks: Map<string, Change> }) {
  const [filter, setFilter] = useState("");
  const keyword = filter.trim().toLocaleLowerCase();

  function renderDir(path: string, depth: number): ReactNode {
    const entries = files.tree[path];
    if (!entries) return null;
    const visible = keyword
      ? entries.filter((entry) => entry.path.toLocaleLowerCase().includes(keyword))
      : entries;
    if (visible.length === 0) return null;
    return (
      <ul className="aw-tree-list">
        {visible.map((entry) => {
          if (entry.kind === "folder") {
            const open = files.expanded.has(entry.path);
            return (
              <li key={entry.path}>
                <button
                  type="button"
                  className="aw-tree-row folder"
                  aria-expanded={open}
                  style={{ paddingLeft: 6 + depth * 14 }}
                  onClick={() => files.toggleDir(entry.path)}
                  title={entry.path}
                >
                  {open ? (
                    <ChevronDown size={14} aria-hidden />
                  ) : (
                    <ChevronRight size={14} aria-hidden />
                  )}
                  {open ? (
                    <FolderOpen size={15} className="aw-folder-icon" aria-hidden />
                  ) : (
                    <Folder size={15} className="aw-folder-icon" aria-hidden />
                  )}
                  <span className="aw-tree-name">{entry.name}</span>
                </button>
                {open ? (
                  <>
                    {files.treeLoading[entry.path] && !files.tree[entry.path] ? (
                      <p className="aw-tree-note" style={{ paddingLeft: 24 + depth * 14 }}>
                        加载中…
                      </p>
                    ) : null}
                    {files.treeError[entry.path] ? (
                      <p className="aw-tree-note negative" style={{ paddingLeft: 24 + depth * 14 }}>
                        {files.treeError[entry.path]}
                      </p>
                    ) : null}
                    {renderDir(entry.path, depth + 1)}
                  </>
                ) : null}
              </li>
            );
          }
          const mark = marks.get(entry.path);
          return (
            <li key={entry.path}>
              <button
                type="button"
                className={`aw-tree-row file${files.activePath === entry.path ? " active" : ""}`}
                style={{ paddingLeft: 24 + depth * 14 }}
                onClick={() => void files.openFile(entry.path)}
                title={entry.path}
              >
                <FileText size={14} className="aw-file-icon" aria-hidden />
                <span className="aw-tree-name">{entry.name}</span>
                {mark ? (
                  <span
                    className={`aw-tree-mark ${mark.action}`}
                    title={`${ACTION_LABEL[mark.action]} · ${ACTOR_LABEL[mark.actor]}`}
                    aria-hidden="true"
                  >
                    {ACTION_MARK[mark.action]}
                  </span>
                ) : null}
              </button>
            </li>
          );
        })}
      </ul>
    );
  }

  const rootEntries = files.tree[""];
  const rootMatches = rootEntries?.some((entry) =>
    entry.path.toLocaleLowerCase().includes(keyword),
  );
  return (
    <div className="aw-tree-pane">
      <div className="aw-tree-search">
        <Search size={15} aria-hidden />
        <input
          id="aw-file-filter"
          type="search"
          aria-label="筛选文件"
          placeholder="筛选文件…"
          value={filter}
          onChange={(event) => setFilter(event.target.value)}
        />
      </div>
      <div className="aw-pane-toolbar">
        <span className="aw-pane-title">所有文件</span>
      </div>
      <div className="aw-tree">
        {rootEntries === undefined && files.treeLoading[""] ? (
          <p className="aw-loading">
            <LoaderCircle size={15} className="aw-spin" aria-hidden />
            正在加载目录…
          </p>
        ) : null}
        {files.treeError[""] ? (
          <div className="aw-error-card" role="alert">
            <p>{files.treeError[""]}</p>
            <Button
              variant="outline"
              className="aw-small-btn"
              onClick={() => void files.loadDir("")}
            >
              重试
            </Button>
          </div>
        ) : null}
        {rootEntries && rootEntries.length === 0 ? <p className="aw-empty-note">目录为空</p> : null}
        {keyword && rootEntries && rootEntries.length > 0 && !rootMatches ? (
          <p className="aw-empty-note">没有匹配的文件</p>
        ) : null}
        {rootEntries && rootEntries.length > 0 ? renderDir("", 0) : null}
      </div>
    </div>
  );
}

function FileTab({
  files,
  changes,
  treeCollapsed,
  treeWidth,
  treeDragging,
  treeLayoutRef,
  onTreeResizeStart,
  onTreeResizeMove,
  onTreeResizeEnd,
  onTreeResizeKeyDown,
  onTreeResizeReset,
}: {
  files: FileBrowser;
  changes: Change[];
  treeCollapsed: boolean;
  treeWidth: number | null;
  treeDragging: boolean;
  treeLayoutRef: RefObject<HTMLDivElement | null>;
  onTreeResizeStart: (event: ReactPointerEvent<HTMLElement>) => void;
  onTreeResizeMove: (event: ReactPointerEvent<HTMLElement>) => void;
  onTreeResizeEnd: (event: ReactPointerEvent<HTMLElement>) => void;
  onTreeResizeKeyDown: (event: ReactKeyboardEvent<HTMLElement>) => void;
  onTreeResizeReset: () => void;
}) {
  const marks = useMemo(() => {
    const map = new Map<string, Change>();
    for (const change of changes) {
      if (!map.has(change.path)) map.set(change.path, change);
    }
    return map;
  }, [changes]);
  const hasFile = !!files.activePath;
  return (
    <div
      ref={treeLayoutRef}
      className={`aw-files-layout${hasFile ? " has-file" : ""}${treeCollapsed ? " tree-collapsed" : ""}${treeDragging ? " tree-dragging" : ""}`}
      style={
        {
          "--aw-tree-width": treeWidth === null ? undefined : `${treeWidth}px`,
        } as CSSProperties
      }
    >
      {hasFile ? (
        <FileEditor key={files.activePath} files={files} />
      ) : (
        <div className="aw-file-pane aw-file-empty">
          <span className="aw-empty-icon">
            <FolderOpen size={34} strokeWidth={1.35} aria-hidden />
          </span>
          <strong>打开文件</strong>
          <p>从工作区目录树中选择文件</p>
        </div>
      )}
      {!treeCollapsed ? <TreePane files={files} marks={marks} /> : null}
      {!treeCollapsed ? (
        <hr
          className={`aw-tree-resize${treeDragging ? " active" : ""}`}
          aria-label="调整目录树宽度"
          aria-orientation="vertical"
          aria-valuemin={160}
          aria-valuenow={treeWidth ?? 260}
          aria-valuetext={treeWidth ? `${Math.round(treeWidth)} 像素` : "默认宽度"}
          tabIndex={0}
          title="拖动调整目录树宽度；双击恢复默认宽度"
          onPointerDown={onTreeResizeStart}
          onPointerMove={onTreeResizeMove}
          onPointerUp={onTreeResizeEnd}
          onPointerCancel={onTreeResizeEnd}
          onKeyDown={onTreeResizeKeyDown}
          onDoubleClick={onTreeResizeReset}
        />
      ) : null}
    </div>
  );
}

function formatChangeDay(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "更早";
  const today = new Date();
  const sameDay = (a: Date, b: Date) =>
    a.getFullYear() === b.getFullYear() && a.getMonth() === b.getMonth() && a.getDate() === b.getDate();
  if (sameDay(date, today)) return "今天";
  const yesterday = new Date(today);
  yesterday.setDate(today.getDate() - 1);
  if (sameDay(date, yesterday)) return "昨天";
  return date.toLocaleDateString("zh-CN", { year: "numeric", month: "2-digit", day: "2-digit" });
}

function formatChangeTime(value: string) {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  const today = new Date();
  if (
    date.getFullYear() === today.getFullYear() &&
    date.getMonth() === today.getMonth() &&
    date.getDate() === today.getDate()
  ) {
    return date.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" });
  }
  return formatTime(value);
}

function ChangesTab({
  changes,
  loading,
  error,
  onRefresh,
  onOpen,
  onCloseDrawer,
}: {
  changes: Change[];
  loading: boolean;
  error: Error | null;
  onRefresh: () => void;
  onOpen: (path: string) => void;
  onCloseDrawer: () => void;
}) {
  const sorted = useMemo(
    () => [...changes].sort((a, b) => (b.created_at ?? "").localeCompare(a.created_at ?? "")),
    [changes],
  );
  const groups = useMemo(() => {
    const result: { label: string; items: Change[] }[] = [];
    for (const change of sorted) {
      const label = formatChangeDay(change.created_at);
      const last = result[result.length - 1];
      if (last && last.label === label) last.items.push(change);
      else result.push({ label, items: [change] });
    }
    return result;
  }, [sorted]);
  const counts = useMemo(() => {
    const value = { create: 0, update: 0, delete: 0 };
    for (const change of sorted) value[change.action] += 1;
    return value;
  }, [sorted]);
  const fileCount = useMemo(() => new Set(sorted.map((change) => change.path)).size, [sorted]);
  return (
    <div className="aw-changes-pane">
      <div className="aw-pane-toolbar">
        <span className="aw-pane-title">文件更改</span>
        <button
          type="button"
          className="aw-icon-btn"
          aria-label="刷新更改列表"
          title="刷新更改列表"
          onClick={onRefresh}
        >
          <RefreshCw size={14} aria-hidden />
        </button>
      </div>
      {sorted.length > 0 ? (
        <div className="aw-changes-summary">
          <span className="aw-changes-total">
            共 <strong>{sorted.length}</strong> 处更改
            <span className="aw-changes-sep" aria-hidden="true">
              ·
            </span>
            涉及 {fileCount} 个文件
          </span>
          <span className="aw-changes-pills">
            {counts.create > 0 ? (
              <span className="aw-change-pill create">新建 {counts.create}</span>
            ) : null}
            {counts.update > 0 ? (
              <span className="aw-change-pill update">修改 {counts.update}</span>
            ) : null}
            {counts.delete > 0 ? (
              <span className="aw-change-pill delete">删除 {counts.delete}</span>
            ) : null}
          </span>
        </div>
      ) : null}
      {loading && sorted.length === 0 ? (
        <p className="aw-loading">
          <LoaderCircle size={15} className="aw-spin" aria-hidden />
          正在加载更改…
        </p>
      ) : null}
      {error ? (
        <div className="aw-error-card" role="alert">
          <p>{error.message}</p>
          <Button variant="outline" className="aw-small-btn" onClick={onRefresh}>
            重试
          </Button>
        </div>
      ) : null}
      {!loading && !error && sorted.length === 0 ? (
        <div className="aw-empty-block aw-changes-empty">
          <span className="aw-empty-icon">
            <History size={20} aria-hidden />
          </span>
          <strong>暂无文件更改</strong>
          <p>人工保存或智能体修改文件后，会按时间倒序记录在这里。</p>
        </div>
      ) : null}
      {sorted.length > 0 ? (
        <div className="aw-changes-groups">
          {groups.map((group) => (
            <section className="aw-change-group" key={group.label} aria-label={group.label}>
              <h3 className="aw-change-group-title">{group.label}</h3>
              <ul className="aw-changes-list">
                {group.items.map((change) => (
                  <li key={change.id} className="aw-change-item">
                    <button
                      type="button"
                      className="aw-change-main"
                      disabled={change.action === "delete"}
                      onClick={() => {
                        onOpen(change.path);
                        onCloseDrawer();
                      }}
                      title={
                        change.action === "delete" ? "文件已删除，无法打开" : `打开 ${change.path}`
                      }
                    >
                      <span className={`aw-change-action ${change.action}`}>
                        {ACTION_LABEL[change.action]}
                      </span>
                      <span className="aw-change-body">
                        <span className="aw-change-path">{change.path}</span>
                        <span className="aw-change-meta">
                          {change.actor === "agent" ? (
                            <Bot size={11} aria-hidden />
                          ) : (
                            <User size={11} aria-hidden />
                          )}
                          <span>{ACTOR_LABEL[change.actor] ?? change.actor}</span>
                          <span className="aw-change-sep" aria-hidden="true">
                            ·
                          </span>
                          <time dateTime={change.created_at}>
                            {formatChangeTime(change.created_at)}
                          </time>
                          {change.session_id ? (
                            <>
                              <span className="aw-change-sep" aria-hidden="true">
                                ·
                              </span>
                              <span>会话 {change.session_id.slice(0, 8)}</span>
                            </>
                          ) : null}
                        </span>
                      </span>
                      {change.action === "delete" ? (
                        <span className="aw-change-locked">已删除</span>
                      ) : (
                        <ChevronRight size={14} className="aw-change-chevron" aria-hidden />
                      )}
                    </button>
                  </li>
                ))}
              </ul>
            </section>
          ))}
        </div>
      ) : null}
    </div>
  );
}

function FilesPane({
  files,
  changes,
  changesLoading,
  changesError,
  onRefreshChanges,
  canWrite,
  onCloseDrawer,
  rightWidth,
  rightDragging,
  onResizeStart,
  onResizeMove,
  onResizeEnd,
  onResizeKeyDown,
  onResizeReset,
}: {
  files: FileBrowser;
  changes: Change[];
  changesLoading: boolean;
  changesError: Error | null;
  onRefreshChanges: () => void;
  canWrite: boolean;
  onCloseDrawer: () => void;
  rightWidth: number | null;
  rightDragging: boolean;
  onResizeStart: (event: ReactPointerEvent<HTMLElement>) => void;
  onResizeMove: (event: ReactPointerEvent<HTMLElement>) => void;
  onResizeEnd: (event: ReactPointerEvent<HTMLElement>) => void;
  onResizeKeyDown: (event: ReactKeyboardEvent<HTMLElement>) => void;
  onResizeReset: () => void;
}) {
  const [treeCollapsed, setTreeCollapsed] = useState(false);
  const [treeWidth, setTreeWidth] = useState<number | null>(null);
  const [treeDragging, setTreeDragging] = useState(false);
  const treeLayoutRef = useRef<HTMLDivElement>(null);
  const treeDragWidthRef = useRef(0);

  function currentTreeWidth() {
    return treeLayoutRef.current?.querySelector(".aw-tree-pane")?.getBoundingClientRect().width ?? 260;
  }

  function startTreeResize(event: ReactPointerEvent<HTMLElement>) {
    const layout = treeLayoutRef.current;
    if (event.button !== 0 || !layout || treeCollapsed) return;
    event.preventDefault();
    treeDragWidthRef.current = currentTreeWidth();
    setTreeDragging(true);
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function moveTreeResize(event: ReactPointerEvent<HTMLElement>) {
    const layout = treeLayoutRef.current;
    if (!treeDragging || !layout) return;
    event.preventDefault();
    const bounds = layout.getBoundingClientRect();
    const maximum = Math.max(160, bounds.width - 160);
    const next = Math.min(maximum, Math.max(160, bounds.right - event.clientX));
    treeDragWidthRef.current = next;
    setTreeWidth(Math.round(next));
  }

  function endTreeResize(event: ReactPointerEvent<HTMLElement>) {
    if (!treeDragging) return;
    setTreeWidth(Math.round(treeDragWidthRef.current));
    setTreeDragging(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  }

  function resizeTreeWithKeyboard(event: ReactKeyboardEvent<HTMLElement>) {
    if (event.key === "Home") {
      event.preventDefault();
      setTreeWidth(null);
      return;
    }
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const step = event.shiftKey ? 48 : 16;
    const direction = event.key === "ArrowLeft" ? 1 : -1;
    const maximum = Math.max(160, (treeLayoutRef.current?.clientWidth ?? 500) - 160);
    setTreeWidth(Math.min(maximum, Math.max(160, (treeWidth ?? currentTreeWidth()) + direction * step)));
  }

  const { file, editing, dirty, saving, loading, viewMode } = files;
  const path = files.activePath ?? file?.path ?? "";
  const previewKind = filePreviewKind(path);
  const showPreview = viewMode === "preview" && previewKind !== null;

  return (
    <aside className="aw-right" aria-label="文件与更改">
      <hr
        className={`aw-right-resize${rightDragging ? " active" : ""}`}
        aria-label="调整右侧工作区宽度，小于 200 像素时自动收起"
        aria-orientation="vertical"
        aria-valuemin={200}
        aria-valuenow={rightWidth ?? 420}
        aria-valuetext={rightWidth ? `${Math.round(rightWidth)} 像素` : "默认宽度"}
        tabIndex={0}
        title="拖动调整宽度；双击恢复默认宽度"
        onPointerDown={onResizeStart}
        onPointerMove={onResizeMove}
        onPointerUp={onResizeEnd}
        onPointerCancel={onResizeEnd}
        onKeyDown={onResizeKeyDown}
        onDoubleClick={onResizeReset}
      />
      <div className="aw-pane-tabs" role="tablist" aria-label="文件与更改">
        <button
          type="button"
          role="tab"
          aria-selected={files.tab === "files"}
          className={`aw-tab${files.tab === "files" ? " active" : ""}`}
          onClick={() => files.setTab("files")}
        >
          <FolderOpen size={16} aria-hidden />
          打开文件
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={files.tab === "changes"}
          className={`aw-tab${files.tab === "changes" ? " active" : ""}`}
          onClick={() => {
            files.setTab("changes");
            onRefreshChanges();
          }}
        >
          <History size={14} aria-hidden />
          更改
          {changes.length > 0 ? (
            <span className="aw-count" aria-hidden="true">
              {changes.length}
            </span>
          ) : null}
        </button>
        <span className="aw-tabs-spacer" />
        <button
          type="button"
          className="aw-icon-btn"
          aria-label="查找并打开文件"
          title="查找并打开文件"
          onClick={() => {
            files.setTab("files");
            setTreeCollapsed(false);
            window.setTimeout(() => document.getElementById("aw-file-filter")?.focus(), 0);
          }}
        >
          <Plus size={18} aria-hidden />
        </button>
        <button
          type="button"
          className="aw-icon-btn aw-drawer-close"
          aria-label="收起文件面板"
          title="收起文件面板"
          onClick={onCloseDrawer}
        >
          <PanelRight size={17} aria-hidden />
        </button>
      </div>
      {files.tab === "files" ? (
        <div className={`aw-right-pathbar${files.activePath ? " has-file" : ""}`}>
          {files.activePath ? (
            <>
              <button
                type="button"
                className="aw-icon-btn aw-back-to-tree"
                aria-label="返回文件列表"
                title="返回文件列表"
                onClick={() => void files.closeFile()}
              >
                <ChevronLeft size={16} aria-hidden />
              </button>
              <span className="aw-current-path aw-file-path" title={path}>
                {path.split("/").pop() ?? path}
              </span>
              {dirty ? (
                <span className="aw-dirty" title="有未保存的修改">
                  未保存
                </span>
              ) : null}
              {file ? (
                <div
                  className="aw-file-meta"
                  title={`${formatSize(file.size)} · 修改于 ${formatTime(file.modified_at)} · 版本 ${file.version}`}
                >
                  <span>{formatSize(file.size)}</span>
                </div>
              ) : null}
              <span className="aw-tabs-spacer" />
              {previewKind ? (
                <fieldset className="aw-file-view-switch" aria-label="文件显示模式">
                    <button
                      type="button"
                      className={showPreview ? "" : "active"}
                      aria-label={canWrite ? "编辑" : "源码"}
                      title={canWrite ? "编辑" : "查看源码"}
                      aria-pressed={!showPreview}
                      disabled={!file || loading}
                      onClick={() => {
                        files.setViewMode("source");
                        if (canWrite) files.startEditing();
                      }}
                    >
                      {canWrite ? <Pencil size={15} aria-hidden /> : <FileText size={15} aria-hidden />}
                    </button>
                    <button
                      type="button"
                      className={showPreview ? "active" : ""}
                      aria-label="预览"
                      title="预览"
                      aria-pressed={showPreview}
                      disabled={!file || loading}
                      onClick={() => files.setViewMode("preview")}
                    >
                      <Eye size={15} aria-hidden />
                    </button>
                </fieldset>
              ) : null}
              <button
                type="button"
                className="aw-icon-btn"
                aria-label="重新加载文件"
                title="重新加载文件"
                onClick={() => void files.reloadFile()}
              >
                <RotateCcw size={14} aria-hidden />
              </button>
              {canWrite && !editing && !previewKind ? (
                <Button
                  variant="outline"
                  className="aw-small-btn aw-pathbar-icon-action"
                  aria-label="编辑"
                  title="编辑"
                  onClick={files.startEditing}
                  disabled={!file || loading}
                >
                  <Pencil size={15} aria-hidden />
                </Button>
              ) : null}
              {canWrite && editing ? (
                <Button
                  className="aw-small-btn aw-pathbar-icon-action"
                  aria-label={saving ? "保存中" : "保存"}
                  title={saving ? "保存中…" : "保存（⌘/Ctrl + S）"}
                  onClick={() => void files.saveFile()}
                  disabled={!dirty || saving || !file}
                >
                  {saving ? (
                    <LoaderCircle size={15} className="aw-spin" aria-hidden />
                  ) : (
                    <Save size={15} aria-hidden />
                  )}
                </Button>
              ) : null}
              {editing ? (
                <Button
                  variant="outline"
                  className="aw-small-btn aw-pathbar-icon-action"
                  aria-label="取消"
                  title="取消编辑"
                  onClick={files.cancelEditing}
                  disabled={saving}
                >
                  <Undo2 size={15} aria-hidden />
                </Button>
              ) : null}
              <button
                type="button"
                className="aw-icon-btn aw-close-file"
                aria-label="关闭文件"
                title="关闭文件"
                onClick={() => void files.closeFile()}
              >
                <X size={15} aria-hidden />
              </button>
            </>
          ) : (
            <>
              <span className="aw-current-path" title="工作区根目录">
                /
              </span>
              <span className="aw-tabs-spacer" />
              <button
                type="button"
                className="aw-icon-btn"
                aria-label="筛选文件"
                title="筛选文件"
                onClick={() => {
                  setTreeCollapsed(false);
                  window.setTimeout(() => document.getElementById("aw-file-filter")?.focus(), 0);
                }}
              >
                <FolderSearch size={17} aria-hidden />
              </button>
              <button
                type="button"
                className="aw-icon-btn"
                aria-label="刷新目录树"
                title="刷新目录树"
                onClick={() => void files.refreshTree()}
              >
                <RefreshCw size={16} aria-hidden />
              </button>
              <button
                type="button"
                className="aw-icon-btn"
                aria-label={treeCollapsed ? "显示目录树" : "隐藏目录树"}
                aria-pressed={!treeCollapsed}
                title={treeCollapsed ? "显示目录树" : "隐藏目录树"}
                onClick={() => setTreeCollapsed((value) => !value)}
              >
                {treeCollapsed ? <Folder size={17} aria-hidden /> : <FolderOpen size={17} aria-hidden />}
              </button>
            </>
          )}
        </div>
      ) : null}
      {files.tab === "files" ? (
        <FileTab
          files={files}
          changes={changes}
          treeCollapsed={treeCollapsed}
          treeWidth={treeWidth}
          treeDragging={treeDragging}
          treeLayoutRef={treeLayoutRef}
          onTreeResizeStart={startTreeResize}
          onTreeResizeMove={moveTreeResize}
          onTreeResizeEnd={endTreeResize}
          onTreeResizeKeyDown={resizeTreeWithKeyboard}
          onTreeResizeReset={() => setTreeWidth(null)}
        />
      ) : (
        <ChangesTab
          changes={changes}
          loading={changesLoading}
          error={changesError}
          onRefresh={onRefreshChanges}
          onOpen={(path) => void files.openFile(path)}
          onCloseDrawer={onCloseDrawer}
        />
      )}
    </aside>
  );
}

function currentHistoryIndex(): number | null {
  const index: unknown = window.history.state?.idx;
  return typeof index === "number" ? index : null;
}

function AgentWorkspaceSidebar({
  workspace,
  role,
  canWrite,
  workspaceId,
  sessions,
  sessionId,
  runs,
  sessionsPending,
  sessionsError,
  listError,
  copyState,
  compact,
  close,
  onSelectSession,
  onNewSession,
  onDeleteSession,
  onCopyId,
  onOpenMembers,
  onRetrySessions,
}: {
  workspace: Workspace;
  role: Role;
  canWrite: boolean;
  workspaceId: string;
  sessions: Session[];
  sessionId?: string;
  runs: Record<string, Run>;
  sessionsPending: boolean;
  sessionsError: ApiFailure | null;
  listError: ApiFailure | null;
  copyState: "idle" | "ok" | "fail";
  compact: boolean;
  close: () => void;
  onSelectSession: (id: string) => void;
  onNewSession: () => void;
  onDeleteSession: (session: Session) => void;
  onCopyId: () => void;
  onOpenMembers: () => void;
  onRetrySessions: () => void;
}) {
  const navigate = useNavigate();
  const entryRef = useRef({ workspaceId, historyIndex: currentHistoryIndex() });

  useEffect(() => {
    entryRef.current = { workspaceId, historyIndex: currentHistoryIndex() };
  }, [workspaceId]);

  function goBack() {
    close();
    const entryIndex = entryRef.current.historyIndex;
    const currentIndex = currentHistoryIndex();
    const steps = entryIndex === null || currentIndex === null ? 1 : Math.max(1, currentIndex - entryIndex + 1);
    navigate(-steps);
  }

  return (
    <nav
      aria-label="Agent 工作空间导航"
      className={compact ? "project-side-nav aw-side-nav compact" : "project-side-nav aw-side-nav"}
    >
      <div className="project-side-head">
        <div className="project-side-title">
          <span className="project-side-icon">
            <Bot size={17} aria-hidden />
          </span>
          <div className="min-w-0">
            <strong className="truncate" title={workspace.name}>
              {workspace.name}
            </strong>
            <p className="text-xs truncate muted">
              {sourceChipLabel(workspace)} · {ROLE_LABEL[role] ?? role}
            </p>
          </div>
        </div>
        {workspace.source_kind === "directory" ? (
          <p className="aw-side-warn" title="改动会直接写入真实目录">
            <TriangleAlert size={12} aria-hidden />
            改动会直接写入真实目录
          </p>
        ) : null}
      </div>
      <div className="nav-group">
        <div className="nav-item">
          <button
            type="button"
            className="aw-back-link"
            title="返回"
            onClick={goBack}
          >
            <ArrowLeft size={17} aria-hidden />
            <span>返回</span>
          </button>
        </div>
      </div>
      <div className="aw-side-tools">
        <Button
          className="aw-new-btn"
          onClick={() => {
            onNewSession();
            close();
          }}
          disabled={!canWrite}
        >
          <Plus size={15} aria-hidden />
          <span>新建会话</span>
        </Button>
        {!canWrite ? (
          <p className="aw-side-role-note">当前为查看者，不能新建会话或发送消息。</p>
        ) : null}
      </div>
      <div className="aw-side-sessions-head">
        <span>会话</span>
        {sessions.length > 0 ? (
          <span className="aw-side-session-count">{sessions.length}</span>
        ) : null}
      </div>
      <div className="aw-sessions">
        {sessionsPending ? (
          <p className="aw-loading">
            <LoaderCircle size={15} className="aw-spin" aria-hidden />
            正在加载会话…
          </p>
        ) : null}
        {sessionsError ? (
          <div className="aw-error-card" role="alert">
            <p>{sessionsError.message}</p>
            <Button variant="outline" className="aw-small-btn" onClick={onRetrySessions}>
              重试
            </Button>
          </div>
        ) : null}
        {!sessionsPending && !sessionsError && sessions.length === 0 ? (
          <p className="aw-empty-note">还没有会话。点击「新建会话」开始第一次对话。</p>
        ) : null}
        {sessions.map((session) => {
          const active = session.id === sessionId;
          const run = isActiveRun(session.active_run)
            ? session.active_run
            : (runs[session.id] ?? session.active_run ?? null);
          return (
            <div key={session.id} className={`aw-session${active ? " active" : ""}`}>
              <button
                type="button"
                className="aw-session-main"
                aria-current={active ? "true" : undefined}
                onClick={() => {
                  onSelectSession(session.id);
                  close();
                }}
              >
                <span className="aw-session-title">{session.title || "新会话"}</span>
                <span className="aw-session-meta">
                  <span className="aw-session-model">{session.model_name ?? "默认模型"}</span>
                  {run ? <RunStatusChip status={run.status} /> : null}
                </span>
                <span className="aw-session-time" title={formatTime(session.last_activity_at)}>
                  {formatRelative(session.last_activity_at ?? session.updated_at)}
                </span>
              </button>
              {canWrite ? (
                <button
                  type="button"
                  className="aw-session-del"
                  aria-label={`删除会话 ${session.title || "新会话"}`}
                  title="删除会话"
                  onClick={() => onDeleteSession(session)}
                >
                  <Trash2 size={14} aria-hidden />
                </button>
              ) : null}
            </div>
          );
        })}
      </div>
      {listError ? (
        <p role="alert" className="negative aw-inline-error">
          {listError.message}
        </p>
      ) : null}
      <div className="aw-side-foot">
        <code className="aw-side-id" title={`工作空间 ID：${workspaceId}`}>
          {workspaceId}
        </code>
        <div className="aw-side-foot-actions">
          <button type="button" className="aw-side-action" onClick={onCopyId}>
            <Copy size={13} aria-hidden />
            <span>
              {copyState === "ok" ? "已复制" : copyState === "fail" ? "复制失败" : "复制 ID"}
            </span>
          </button>
          <button type="button" className="aw-side-action" onClick={onOpenMembers}>
            <Users size={13} aria-hidden />
            <span>成员</span>
          </button>
        </div>
      </div>
    </nav>
  );
}

/* -------------------------------------------------------------------------- */
/*                               Workspace view                               */
/* -------------------------------------------------------------------------- */

function AgentWorkspaceView({
  me,
  workspaceId,
  sessionId,
}: {
  me: Props["me"];
  workspaceId: string;
  sessionId?: string;
}) {
  const navigate = useNavigate();
  const queryClient = useQueryClient();
  const confirm = useConfirm();
  const files = useFileBrowser(workspaceId);

  const workspaceQuery = useQuery({
    queryKey: ["agent-workspace", workspaceId],
    queryFn: () => requestJSON<Workspace>(`/agent-workspaces/${enc(workspaceId)}`),
  });
  const optionsQuery = useQuery({
    queryKey: ["agent-workspace-options"],
    queryFn: () => requestJSON<WorkspaceOptions>("/agent-workspaces/options"),
    staleTime: 30_000,
  });
  const sessionsQuery = useQuery({
    queryKey: ["agent-workspace-sessions", workspaceId],
    queryFn: () => requestJSON<Session[]>(`/agent-workspaces/${enc(workspaceId)}/sessions`),
    refetchInterval: 5000,
  });
  const changesQuery = useQuery({
    queryKey: ["agent-workspace-changes", workspaceId],
    queryFn: () => requestJSON<Change[]>(`/agent-workspaces/${enc(workspaceId)}/changes`),
  });

  const [runs, setRuns] = useState<Record<string, Run>>(() => readTerminalRuns(workspaceId));
  const [rightOpen, setRightOpen] = useState(false);
  const [rightCollapsed, setRightCollapsed] = useState(false);
  const [rightWidth, setRightWidth] = useState<number | null>(null);
  const [rightDragging, setRightDragging] = useState(false);
  const [membersOpen, setMembersOpen] = useState(false);
  const [copyState, setCopyState] = useState<"idle" | "ok" | "fail">("idle");
  const [composerDrafts, setComposerDrafts] = useState<Record<string, string>>({});
  const [draftModelId, setDraftModelId] = useState("");
  const [sending, setSending] = useState(false);
  const [sendError, setSendError] = useState<ApiFailure | null>(null);
  const [cancellingId, setCancellingId] = useState<string | null>(null);
  const [resumingId, setResumingId] = useState<string | null>(null);
  const [cancelError, setCancelError] = useState<ApiFailure | null>(null);
  const [modelError, setModelError] = useState<ApiFailure | null>(null);
  const [draftCreatedId, setDraftCreatedId] = useState<string | null>(null);
  const [listError, setListError] = useState<ApiFailure | null>(null);
  const [taskRefresh, setTaskRefresh] = useState(0);

  const autoOpenedRef = useRef(false);
  const stickRef = useRef(true);
  const messageScrollRef = useRef<HTMLDivElement>(null);
  const composerRef = useRef<HTMLTextAreaElement>(null);
  const layoutRef = useRef<HTMLDivElement>(null);
  const dragWidthRef = useRef(0);

  const stream = useSessionStream(workspaceId, sessionId, {
    onRun: (run) => handleRun(run),
    onWorkspaceChanged: (paths) => handleFilesChanged(paths),
    onSessionUpdated: (session) => handleSessionUpdated(session),
    onTaskEvent: () => setTaskRefresh((value) => value + 1),
  });
  const {
    forSession,
    session: sessionData,
    messages: streamMessages,
    loading: sessionLoading,
    error: sessionError,
    status: streamStatus,
  } = stream;

  const workspace = workspaceQuery.data;
  const role: Role = workspace?.role ?? "viewer";
  const canWrite = role === "editor" || role === "admin";
  const inputActions = useInputQueueActions(workspaceId, sessionId, stream, canWrite);
  const models = useMemo(() => optionsQuery.data?.models ?? [], [optionsQuery.data]);
  const optionsLoaded = optionsQuery.isSuccess;
  const noModels = optionsLoaded && models.length === 0;

  const sessions = useMemo(() => {
    const list = [...(sessionsQuery.data ?? [])];
    list.sort((a, b) =>
      (b.last_activity_at ?? b.updated_at ?? "").localeCompare(
        a.last_activity_at ?? a.updated_at ?? "",
      ),
    );
    return list;
  }, [sessionsQuery.data]);

  // 快速搜索直接跳到当前工作空间的会话；列表页入口保留为第一项。
  const searchItems = useMemo<typeof nav>(
    () => [
      {
        key: "agent-workspaces",
        name: "Agent 工作空间",
        icon: MessageSquareText,
        path: "/agent-workspaces",
      },
      ...sessions.map((session) => ({
        key: `agent-session-${session.id}`,
        name: session.title || "新会话",
        icon: MessageSquareText,
        path: `/agent-workspaces/${enc(workspaceId)}/${enc(session.id)}`,
      })),
    ],
    [sessions, workspaceId],
  );

  const changes = useMemo(() => changesQuery.data ?? [], [changesQuery.data]);
  // 切换会话时，旧会话的流状态可能还留到 effect 执行；以 forSession 对齐后再渲染。
  const streamAligned = !!sessionId && forSession === sessionId;
  const activeSession = streamAligned ? sessionData : null;
  const visibleMessages = streamAligned ? streamMessages : [];
  const visibleSessionError = streamAligned ? sessionError : null;
  const visibleLoading = !!sessionId && (!streamAligned || sessionLoading);
  const displayedMessages = useMemo(() => conversationMessages(visibleMessages), [visibleMessages]);
  const runOverride = sessionId ? runs[sessionId] : undefined;
  const activeRun = streamAligned
    ? isActiveRun(activeSession?.active_run)
      ? activeSession.active_run
      : isActiveRun(runOverride)
        ? runOverride
        : null
    : null;
  const resumableRun =
    streamAligned && !activeRun
      ? isResumableRun(runOverride)
        ? runOverride
        : isResumableRun(activeSession?.active_run)
          ? activeSession.active_run
          : null
      : null;
  const runFailure = streamAligned
    ? runOverride?.status === "failed"
      ? runOverride.error || "运行失败"
      : activeSession?.active_run?.status === "failed"
        ? activeSession.active_run.error || "运行失败"
        : null
    : null;
  const composerKey = sessionId ?? "__new";
  const attachments = useComposerAttachments(composerKey);
  const composer = composerDrafts[composerKey] ?? "";
  const chatTitle = sessionId ? activeSession?.title || "会话" : "新会话";
  const lastDisplayedMessage = displayedMessages[displayedMessages.length - 1];
  const scrollSignal = `${sessionId ?? "new"}:${displayedMessages.length}:${
    lastDisplayedMessage?.content.length ?? 0
  }`;
  const canSend = canWrite && !noModels && !sending && (!!composer.trim() || attachments.files.length > 0);
  const sendDisabled = !canSend || (sessionId ? !activeSession || visibleLoading : !draftModelId);
  // 任务面板跟随当前运行；运行结束后保留最近一次运行的任务供回看。
  const tasksRunId = activeRun?.id ?? (streamAligned ? runOverride?.id : null) ?? null;

  /* ----------------------------- handlers ----------------------------- */

  function handleRun(run: Run) {
    setRuns((prev) => {
      const existing = prev[run.session_id];
      const isResume =
        existing && existing.id === run.id && isResumableRun(existing) && run.status === "queued";
      if (existing && existing.id === run.id && runRank(existing.status) > runRank(run.status) && !isResume) {
        return prev;
      }
      return { ...prev, [run.session_id]: run };
    });
    queryClient.setQueryData<Session[]>(["agent-workspace-sessions", workspaceId], (list) =>
      list?.map((item) =>
        item.id === run.session_id
          ? { ...item, active_run: isActiveRun(run) ? run : null }
          : item,
      ),
    );
    if (!isActiveRun(run)) {
      void queryClient.invalidateQueries({ queryKey: ["agent-workspace-sessions", workspaceId] });
      void queryClient.invalidateQueries({ queryKey: ["agent-workspace-changes", workspaceId] });
      void files.refreshTree();
      void files.refreshOpenFile();
    }
  }

  function handleFilesChanged(paths: string[]) {
    files.onWorkspaceChanged(paths);
    void queryClient.invalidateQueries({ queryKey: ["agent-workspace-changes", workspaceId] });
  }

  function handleSessionUpdated(session: Session) {
    queryClient.setQueryData<Session[]>(["agent-workspace-sessions", workspaceId], (list) =>
      list?.map((item) => (item.id === session.id ? { ...item, ...session } : item)),
    );
  }

  function setComposer(value: string) {
    setComposerDrafts((prev) => ({ ...prev, [composerKey]: value }));
  }

  function selectSession(id: string) {
    if (id === sessionId) return;
    navigate(`/agent-workspaces/${enc(workspaceId)}/${enc(id)}`);
  }

  function newSession() {
    if (!canWrite) return;
    setDraftCreatedId(null);
    if (!sessionId) {
      composerRef.current?.focus();
      return;
    }
    navigate(`/agent-workspaces/${enc(workspaceId)}`);
  }

  async function deleteSession(session: Session) {
    const ok = await confirm({
      title: "删除会话",
      description: `确定删除会话「${session.title || "新会话"}」？只会删除对话与运行记录，不会删除文件。`,
      confirmText: "删除",
      destructive: true,
    });
    if (!ok) return;
    setListError(null);
    try {
      await requestJSON(
        `/agent-workspaces/${enc(workspaceId)}/sessions/${enc(session.id)}`,
        { method: "DELETE" },
      );
      setRuns((prev) => {
        if (!(session.id in prev)) return prev;
        const next = { ...prev };
        delete next[session.id];
        return next;
      });
      await queryClient.invalidateQueries({ queryKey: ["agent-workspace-sessions", workspaceId] });
      if (session.id === sessionId) {
        navigate(`/agent-workspaces/${enc(workspaceId)}`, { replace: true });
      }
    } catch (failure) {
      setListError(asFailure(failure));
    }
  }

  async function copyWorkspaceId() {
    let ok = false;
    try {
      await navigator.clipboard.writeText(workspaceId);
      ok = true;
    } catch {
      ok = copyFallback(workspaceId);
    }
    setCopyState(ok ? "ok" : "fail");
    window.setTimeout(() => setCopyState("idle"), 1800);
  }

  async function changeSessionModel(modelId: string) {
    if (!sessionId || !canWrite || !modelId || !activeSession) return;
    setModelError(null);
    try {
      await requestJSON(`/agent-workspaces/${enc(workspaceId)}/sessions/${enc(sessionId)}`, {
        method: "PATCH",
        body: JSON.stringify({ model_id: modelId }),
      });
      stream.resync();
      void queryClient.invalidateQueries({ queryKey: ["agent-workspace-sessions", workspaceId] });
    } catch (failure) {
      setModelError(asFailure(failure));
    }
  }

  async function submitMessage(delivery: "auto" | "steer" = "auto") {
    const content = composer.trim();
    if ((!content && attachments.files.length === 0) || sending || !canWrite) return;
    if (noModels || (!sessionId && !draftModelId)) return;
    setSending(true);
    setSendError(null);
    const clientId = newClientId();
    try {
      let sid = sessionId ?? draftCreatedId;
      if (!sid) {
        const created = await requestJSON<{ id: string }>(
          `/agent-workspaces/${enc(workspaceId)}/sessions`,
          {
            method: "POST",
            // 不传标题，让服务端在首条消息后按内容自动命名（初始为「新会话」）。
            body: JSON.stringify({ model_id: draftModelId || null }),
          },
        );
        sid = created.id;
        setDraftCreatedId(sid);
        void queryClient.invalidateQueries({ queryKey: ["agent-workspace-sessions", workspaceId] });
      }
      if (sessionId && !activeSession) throw new ApiFailure("会话尚未加载完成", 0);
      const uploaded = await Promise.all(attachments.files.map((file) => uploadAttachment(workspaceId, file)));
      const result = await requestJSON<{ message: Message | null; input: PendingMessage | null; run: Run }>(
        `/agent-workspaces/${enc(workspaceId)}/sessions/${enc(sid)}/messages`,
        {
          method: "POST",
          body: JSON.stringify({ content, client_id: clientId, attachment_paths: uploaded.map((file) => file.path), delivery }),
        },
      );
      if (result.message) stream.appendMessage(result.message);
      if (result.input) stream.upsertInput(result.input);
      if (result.run) handleRun(result.run);
      attachments.clear();
      setComposerDrafts((prev) => {
        const next = { ...prev };
        delete next[composerKey];
        return next;
      });
      if (!sessionId) {
        setDraftCreatedId(null);
        navigate(`/agent-workspaces/${enc(workspaceId)}/${enc(sid)}`, { replace: true });
      }
    } catch (failure) {
      const error = asFailure(failure);
      setSendError(error);
      if (error.status === 409) {
        // 运行状态可能已在别处变化（例如另一个标签页发起了运行）：立即同步快照与会话列表。
        stream.resync();
        void queryClient.invalidateQueries({ queryKey: ["agent-workspace-sessions", workspaceId] });
      }
    } finally {
      setSending(false);
    }
  }

  async function stopRun() {
    if (!activeRun || cancellingId) return;
    setCancelError(null);
    setCancellingId(activeRun.id);
    try {
      await requestJSON(`/agent-workspace-runs/${enc(activeRun.id)}/cancel`, { method: "POST" });
    } catch (failure) {
      setCancelError(asFailure(failure));
      setCancellingId(null);
    }
  }

  async function resumeRun() {
    if (!resumableRun || !canWrite || resumingId) return;
    const run = resumableRun;
    setCancelError(null);
    setResumingId(run.id);
    try {
      await requestJSON(`/agent-workspace-runs/${enc(run.id)}/resume`, { method: "POST" });
      handleRun({ ...run, status: "queued", error: null, finished_at: null });
    } catch (failure) {
      setCancelError(asFailure(failure));
      stream.resync();
    } finally {
      setResumingId(null);
    }
  }

  function handleComposerKeyDown(event: ReactKeyboardEvent<HTMLTextAreaElement>) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      if (resumableRun) {
        if (canWrite && resumingId !== resumableRun.id) void resumeRun();
      } else if (!sendDisabled) {
        void submitMessage();
      }
    }
  }

  function handleMessageScroll() {
    const element = messageScrollRef.current;
    if (!element) return;
    stickRef.current = element.scrollHeight - element.scrollTop - element.clientHeight < 120;
  }

  function currentRightPanelWidth() {
    return layoutRef.current?.querySelector(".aw-right")?.getBoundingClientRect().width ?? 420;
  }

  function startRightResize(event: ReactPointerEvent<HTMLElement>) {
    const layout = layoutRef.current;
    if (event.button !== 0 || !layout || layout.clientWidth <= 700) return;
    event.preventDefault();
    dragWidthRef.current = currentRightPanelWidth();
    setRightCollapsed(false);
    setRightDragging(true);
    event.currentTarget.setPointerCapture(event.pointerId);
  }

  function moveRightResize(event: ReactPointerEvent<HTMLElement>) {
    const layout = layoutRef.current;
    if (!rightDragging || !layout) return;
    event.preventDefault();
    const bounds = layout.getBoundingClientRect();
    const maximum = Math.max(200, bounds.width - 320);
    const next = Math.min(maximum, Math.max(1, bounds.right - event.clientX));
    dragWidthRef.current = next;
    setRightWidth(Math.round(next));
  }

  function endRightResize(event: ReactPointerEvent<HTMLElement>) {
    if (!rightDragging) return;
    if (dragWidthRef.current < 200) {
      setRightCollapsed(true);
      setRightOpen(false);
      setRightWidth(null);
    } else {
      setRightWidth(Math.round(dragWidthRef.current));
    }
    setRightDragging(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  }

  function resizeRightWithKeyboard(event: ReactKeyboardEvent<HTMLElement>) {
    if (event.key === "Home") {
      event.preventDefault();
      setRightWidth(null);
      setRightCollapsed(false);
      return;
    }
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const step = event.shiftKey ? 64 : 16;
    const direction = event.key === "ArrowLeft" ? 1 : -1;
    const next = (rightWidth ?? currentRightPanelWidth()) + direction * step;
    if (next < 200) {
      setRightCollapsed(true);
      setRightOpen(false);
      setRightWidth(null);
      return;
    }
    const maximum = Math.max(200, (layoutRef.current?.clientWidth ?? 1200) - 320);
    setRightWidth(Math.min(maximum, next));
    setRightCollapsed(false);
  }

  function resetRightWidth() {
    setRightWidth(null);
    setRightCollapsed(false);
  }

  /* ------------------------------ effects ------------------------------ */

  // 第一次打开工作空间（URL 未带会话）时，自动进入最近活动的会话。
  useEffect(() => {
    if (autoOpenedRef.current) return;
    if (sessionId) {
      autoOpenedRef.current = true;
      return;
    }
    if (!sessionsQuery.data) return;
    autoOpenedRef.current = true;
    const latest = sessions[0];
    if (latest) {
      navigate(`/agent-workspaces/${enc(workspaceId)}/${enc(latest.id)}`, { replace: true });
    }
  }, [navigate, sessionId, sessions, sessionsQuery.data, workspaceId]);

  useEffect(() => {
    setSendError(null);
    setCancelError(null);
    setModelError(null);
    setCancellingId(null);
    setDraftCreatedId(null);
    stickRef.current = true;
    if (sessionId) composerRef.current?.blur();
  }, [sessionId]);

  useEffect(() => {
    if (!scrollSignal) return;
    const element = messageScrollRef.current;
    if (element && stickRef.current) element.scrollTop = element.scrollHeight;
  }, [scrollSignal]);

  useEffect(() => {
    writeTerminalRuns(workspaceId, runs);
  }, [runs, workspaceId]);

  useEffect(() => {
    if (sessionId) return;
    if (!draftModelId && models.length > 0) setDraftModelId(models[0].id);
  }, [draftModelId, models, sessionId]);

  useEffect(() => {
    if (!cancellingId) return;
    if (!activeRun || activeRun.id !== cancellingId) setCancellingId(null);
  }, [activeRun, cancellingId]);

  useEffect(() => {
    if (!rightOpen) return;
    function onKeyDown(event: globalThis.KeyboardEvent) {
      if (event.key === "Escape") {
        setRightOpen(false);
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [rightOpen]);

  useEffect(() => {
    if (!files.dirty) return;
    function warn(event: BeforeUnloadEvent) {
      event.preventDefault();
      event.returnValue = "";
    }
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [files.dirty]);

  /* ------------------------------- render ------------------------------ */

  const shell = (content: ReactNode) => (
    <AgentWorkspaceLayout
      me={me}
      workspaceId={workspaceId}
      title={workspace?.name ?? "Agent 工作空间"}
      searchItems={searchItems}
      sidebar={({ compact, close }) =>
        workspace ? (
          <AgentWorkspaceSidebar
            workspace={workspace}
            role={role}
            canWrite={canWrite}
            workspaceId={workspaceId}
            sessions={sessions}
            sessionId={sessionId}
            runs={runs}
            sessionsPending={sessionsQuery.isPending}
            sessionsError={sessionsQuery.isError ? asFailure(sessionsQuery.error) : null}
            listError={listError}
            copyState={copyState}
            compact={compact}
            close={close}
            onSelectSession={selectSession}
            onNewSession={newSession}
            onDeleteSession={(session) => void deleteSession(session)}
            onCopyId={() => void copyWorkspaceId()}
            onOpenMembers={() => setMembersOpen(true)}
            onRetrySessions={() => void sessionsQuery.refetch()}
          />
        ) : (
          <nav aria-label="Agent 工作空间导航" className="project-side-nav aw-side-nav">
            {workspaceQuery.isError ? (
              <p className="aw-side-role-note">工作空间不可用。</p>
            ) : (
              <p className="aw-loading">
                <LoaderCircle size={15} className="aw-spin" aria-hidden />
                正在加载工作空间…
              </p>
            )}
          </nav>
        )
      }
    >
      {content}
    </AgentWorkspaceLayout>
  );

  if (!workspace) {
    if (workspaceQuery.isError) {
      const failure = asFailure(workspaceQuery.error);
      const hidden = failure.status === 403 || failure.status === 404;
      return shell(
        <div className="aw-page">
          <div className="aw-state">
            <span className="aw-state-icon">
              <LockKeyhole size={26} aria-hidden />
            </span>
            <h2>{hidden ? "不可用或无权访问" : "加载工作空间失败"}</h2>
            <p>
              {hidden
                ? "该工作空间不存在、已归档，或者你没有访问权限。"
                : failure.message}
            </p>
            <div className="aw-state-actions">
              <Link to="/agent-workspaces" className="aw-link-btn">
                返回工作空间列表
              </Link>
              {!hidden ? (
                <Button variant="outline" onClick={() => void workspaceQuery.refetch()}>
                  重试
                </Button>
              ) : null}
            </div>
          </div>
        </div>
      );
    }
    return shell(
      <div className="aw-page">
        <div className="aw-state">
          <LoaderCircle size={22} className="aw-spin" aria-hidden />
          <p>正在加载工作空间…</p>
        </div>
      </div>
    );
  }

  const modelValue = sessionId ? (activeSession?.model_id ?? "") : draftModelId;
  const currentModelMissing =
    !!sessionId &&
    !!activeSession?.model_id &&
    models.length > 0 &&
    !models.some((model) => model.id === activeSession.model_id);
  const modelDisabled =
    !canWrite ||
    optionsQuery.isPending ||
    models.length === 0 ||
    (!!sessionId && (!activeSession || !!activeRun));

  return shell(
    <div
      className={`aw-page${rightOpen ? " right-open" : ""}${rightCollapsed ? " right-collapsed" : ""}${rightDragging ? " right-dragging" : ""}`}
      style={
        {
          "--aw-right-width": rightWidth === null ? undefined : `${rightWidth}px`,
        } as CSSProperties
      }
    >
      <div className="aw-layout" ref={layoutRef}>
        <button
          type="button"
          className={`aw-backdrop${rightOpen ? " for-right" : ""}`}
          aria-label="关闭侧栏"
          onClick={() => setRightOpen(false)}
        />

        <section className="aw-chat" aria-label="对话">
          <header className="aw-chat-head">
            <div className="aw-chat-heading">
              <h2 className="aw-chat-title" title={chatTitle}>
                {chatTitle}
              </h2>
              <div className="aw-chat-sub">
                {activeRun ? <RunStatusChip status={activeRun.status} /> : null}
                {!activeRun && runOverride && sessionId ? (
                  <RunStatusChip status={runOverride.status} />
                ) : null}
                {activeSession?.created_by_name ? (
                  <span className="aw-chat-meta">
                    发起人 {activeSession.created_by_name} · {formatTime(activeSession.created_at)}
                  </span>
                ) : !sessionId ? (
                  <span className="aw-chat-meta">首次发送后创建会话</span>
                ) : null}
                {streamAligned && streamStatus === "reconnecting" ? (
                  <span className="aw-chat-meta aw-warn-text">连接中断，正在重连…</span>
                ) : null}
              </div>
            </div>
            <div className="aw-chat-actions">
              {tasksRunId ? (
                <div className="aw-message-toolbar">
                  <RunTasksPanel
                    key={tasksRunId}
                    runId={tasksRunId}
                    canWrite={canWrite}
                    refreshKey={taskRefresh}
                    variant="popover"
                  />
                </div>
              ) : null}
              {canWrite ? (
                <button
                  type="button"
                  className="aw-icon-btn"
                  aria-label="新建会话"
                  title="新建会话"
                  onClick={newSession}
                >
                  <Plus size={18} aria-hidden />
                </button>
              ) : null}
              <button
                type="button"
                className="aw-icon-btn aw-toggle-files"
                aria-label="打开文件面板"
                title="打开文件面板"
                onClick={() => {
                  setRightCollapsed(false);
                  setRightOpen(true);
                }}
              >
                <PanelRight size={17} aria-hidden />
                <span>文件</span>
              </button>
            </div>
          </header>

          {noModels ? (
            <output className="aw-alert warn aw-chat-alert">
              <TriangleAlert size={15} aria-hidden />
              <span>
                当前没有可用模型，无法发起或继续对话。
                {me.permissions.includes("models") ? (
                  <>
                    {" "}
                    <Link to="/agents/models">前往模型管理</Link> 配置模型。
                  </>
                ) : (
                  " 请联系管理员在模型管理中配置模型。"
                )}
              </span>
            </output>
          ) : null}
          {optionsQuery.isError ? (
            <div className="aw-alert warn aw-chat-alert" role="alert">
              <TriangleAlert size={15} aria-hidden />
              <span>模型列表加载失败：{asFailure(optionsQuery.error).message}</span>
            </div>
          ) : null}
          {modelError ? (
            <p role="alert" className="negative aw-inline-error aw-chat-alert">
              {modelError.message}
            </p>
          ) : null}

          <div
            className="aw-messages"
            ref={messageScrollRef}
            onScroll={handleMessageScroll}
          >
            {visibleLoading ? (
              <p className="aw-loading">
                <LoaderCircle size={15} className="aw-spin" aria-hidden />
                正在加载会话…
              </p>
            ) : null}
            {visibleSessionError ? (
              <div className="aw-error-card" role="alert">
                <p>{visibleSessionError.message}</p>
                <div className="aw-error-actions">
                  <Button
                    variant="outline"
                    className="aw-small-btn"
                    onClick={stream.resync}
                  >
                    重新加载
                  </Button>
                  <Link to="/agent-workspaces" className="aw-link-btn">
                    返回列表
                  </Link>
                </div>
              </div>
            ) : null}
            {!visibleLoading && !visibleSessionError && displayedMessages.length === 0 ? (
              <div className="aw-chat-empty">
                <span className="aw-empty-icon">
                  {sessionId ? <Bot size={22} aria-hidden /> : <Sparkles size={22} aria-hidden />}
                </span>
                <strong>{sessionId ? "这个会话还没有消息" : "开始一个新会话"}</strong>
                <p>
                  {sessionId
                    ? "在下方输入消息开始对话。"
                    : "选择模型并发送第一条消息。首次发送前，会话只作为本地草稿保存。"}
                </p>
              </div>
            ) : null}
            {displayedMessages.map((message) => (
              <MessageCard key={message.id} message={message} />
            ))}
            <PlanCard steps={latestPlan(visibleMessages)} />
            {streamAligned && sessionId ? stream.questions.map((question) => (
              <QuestionCard key={question.id} question={question} workspaceId={workspaceId} sessionId={sessionId} canWrite={canWrite} onAnswered={stream.resync} />
            )) : null}
            {streamAligned && streamStatus === "error" && activeSession && !visibleSessionError ? (
              <div className="aw-reconnect" role="alert">
                <TriangleAlert size={14} aria-hidden />
                <span>实时连接已断开，可能无法继续收到更新。</span>
                <button type="button" className="aw-link-btn" onClick={stream.resync}>
                  重新连接
                </button>
              </div>
            ) : null}
          </div>

          <div className="aw-composer-wrap">
            {runFailure ? (
              <div className="aw-alert danger" role="alert">
                <TriangleAlert size={14} aria-hidden />
                <span>运行失败：{runFailure}</span>
              </div>
            ) : null}
            {sendError ? (
              <p role="alert" className="negative aw-inline-error">
                {sendError.message}
              </p>
            ) : null}
            {cancelError ? (
              <p role="alert" className="negative aw-inline-error">
                {cancelError.message}
              </p>
            ) : null}
            {activeRun ? (
              <output className="aw-run-note">
                <LoaderCircle size={13} className="aw-spin" aria-hidden />
                {activeRun.status === "queued"
                  ? "运行排队中，新消息可继续加入队列。"
                  : "运行进行中，新消息默认排队，也可立即注入当前运行。"}
              </output>
            ) : null}
            {streamAligned ? (
              <InputQueuePanel
                inputs={stream.inputs}
                paused={stream.inputQueuePaused}
                activeRun={activeRun}
                canWrite={canWrite}
                actions={inputActions}
              />
            ) : null}
            {resumableRun ? (
              <output className="aw-run-note">
                <RotateCcw size={13} aria-hidden />
                {resumableRun.status === "interrupted"
                  ? "运行已中断，可点击恢复按钮从上次进度继续。"
                  : "运行已停止，可点击恢复按钮继续上次任务。"}
              </output>
            ) : null}
            {!canWrite ? (
              <p className="aw-role-note">当前为查看者，只能浏览会话与文件。</p>
            ) : null}
            <form
              className="aw-composer"
              onSubmit={(event) => {
                event.preventDefault();
                if (resumableRun) void resumeRun();
                else void submitMessage();
              }}
            >
              <AttachmentEditor value={attachments} disabled={!canWrite || sending} />
              <textarea
                ref={composerRef}
                aria-label="消息内容"
                placeholder={
                  canWrite
                    ? activeRun
                      ? "当前运行尚未结束，可先输入下一条消息…"
                      : "和 Agent 一起工作"
                    : "查看者只能浏览，不能发送消息"
                }
                value={composer}
                disabled={!canWrite}
                onChange={(event) => setComposer(event.target.value)}
                onKeyDown={handleComposerKeyDown}
                rows={2}
              />
              <div className="aw-composer-bar">
                <ComposerAddMenu value={attachments} disabled={!canWrite || sending} />
                <span
                  className="aw-composer-access"
                  title="Enter 发送，Shift+Enter 换行；内容会发送给所选模型"
                >
                  {canWrite ? "完全访问" : "只读访问"}
                </span>
                <label className="aw-model">
                  <select
                    aria-label="模型"
                    value={modelValue}
                    disabled={modelDisabled}
                    onChange={(event) => {
                      const value = event.target.value;
                      if (!sessionId) {
                        setDraftModelId(value);
                        return;
                      }
                      void changeSessionModel(value);
                    }}
                  >
                    {models.length === 0 ? (
                      <option value={modelValue}>
                        {optionsQuery.isPending ? "加载模型…" : "无可用模型"}
                      </option>
                    ) : (
                      <>
                        {!modelValue ? <option value="">默认模型</option> : null}
                        {currentModelMissing ? (
                          <option value={modelValue}>
                            {activeSession?.model_name ?? "当前模型"}
                          </option>
                        ) : null}
                        {models.map((model) => (
                          <option key={model.id} value={model.id}>
                            {model.name}
                            {model.provider_name ? ` · ${model.provider_name}` : ""}
                          </option>
                        ))}
                      </>
                    )}
                  </select>
                </label>
                <ComposerActionButton
                  activeRun={activeRun}
                  resumableRun={resumableRun}
                  canWrite={canWrite}
                  sending={sending}
                  sendDisabled={sendDisabled}
                  stopping={cancellingId === activeRun?.id}
                  resuming={resumingId === resumableRun?.id}
                  onStop={() => void stopRun()}
                  onResume={() => void resumeRun()}
                onSteer={() => void submitMessage("steer")}
                />
              </div>
            </form>
          </div>
        </section>

        <FilesPane
          files={files}
          changes={changes}
          changesLoading={changesQuery.isPending}
          changesError={changesQuery.error ?? null}
          onRefreshChanges={() => void changesQuery.refetch()}
          canWrite={canWrite}
          rightWidth={rightWidth}
          rightDragging={rightDragging}
          onResizeStart={startRightResize}
          onResizeMove={moveRightResize}
          onResizeEnd={endRightResize}
          onResizeKeyDown={resizeRightWithKeyboard}
          onResizeReset={resetRightWidth}
          onCloseDrawer={() => {
            setRightOpen(false);
            setRightCollapsed(true);
          }}
        />
      </div>

      {membersOpen ? (
        <MembersDialog
          workspaceId={workspaceId}
          role={role}
          onClose={() => setMembersOpen(false)}
        />
      ) : null}
    </div>
  );
}

/* -------------------------------------------------------------------------- */
/*                                   Entry                                    */
/* -------------------------------------------------------------------------- */

export function AgentWorkspaces({
  me,
  workspaceId,
  sessionId,
}: {
  me: Props["me"];
  workspaceId?: string;
  sessionId?: string;
}) {
  if (!workspaceId) return <AgentWorkspaceHome me={me} />;
  return (
    <AgentWorkspaceView
      key={workspaceId}
      me={me}
      workspaceId={workspaceId}
      sessionId={sessionId}
    />
  );
}
