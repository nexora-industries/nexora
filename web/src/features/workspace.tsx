import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowLeft,
  ArrowUpDown,
  Bot,
  ChevronDown,
  ChevronRight,
  Copy,
  Download,
  File,
  FilePlus2,
  Folder,
  FolderOpen,
  FolderPlus,
  HardDrive,
  History,
  Layers,
  LayoutGrid,
  List,
  Lock,
  Paperclip,
  Pencil,
  Plus,
  RotateCcw,
  Search,
  Trash2,
  Upload,
  UserRound,
  Users,
  X,
} from "lucide-react";
import { type ChangeEvent, type DragEvent, useEffect, useMemo, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Feedback, field, Modal } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { type ApiFailure, api, type Models } from "../lib/api";
import { formatTime } from "../lib/fields";

type Entry = Models["WorkspaceEntryView"];
type TreeFolder = Models["WorkspaceTreeFolder"];
type RootInfo = Models["WorkspaceRootInfo"];

type UploadTask = {
  id: number;
  name: string;
  file: File;
  parentId: string;
  status: "uploading" | "failed" | "done";
  message?: string;
};

type UploadConflict = {
  taskId: number;
  file: File;
  parentId: string;
  existingKind: string;
  suggestedName: string;
};

const accessLabel: Record<string, string> = {
  read: "只读",
  write: "读写",
  manage: "可整理",
};
const grantAccessLabel: Record<string, string> = {
  read: "只读",
  view: "只读",
  write: "读写",
  manage: "整理",
};

function formatBytes(value: number) {
  if (value < 1024) return `${value} B`;
  if (value < 1024 * 1024) return `${(value / 1024).toFixed(1)} KB`;
  if (value < 1024 * 1024 * 1024) return `${(value / 1024 / 1024).toFixed(1)} MB`;
  return `${(value / 1024 / 1024 / 1024).toFixed(2)} GB`;
}

function formatRemaining(seconds: number) {
  if (seconds <= 0) return "即将清理";
  const days = Math.floor(seconds / 86400);
  const hours = Math.floor((seconds % 86400) / 3600);
  if (days > 0) return `${days} 天 ${hours} 小时`;
  const minutes = Math.max(1, Math.floor((seconds % 3600) / 60));
  return `${hours} 小时 ${minutes} 分钟`;
}

function bytesToBase64(bytes: Uint8Array) {
  let binary = "";
  for (let index = 0; index < bytes.length; index += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000));
  }
  return btoa(binary);
}

function textToBase64(text: string) {
  return bytesToBase64(new TextEncoder().encode(text));
}

async function fileToBase64(file: File) {
  return bytesToBase64(new Uint8Array(await file.arrayBuffer()));
}

function contentDispositionName(name: string) {
  return name.replaceAll(/[\\/:*?"<>|]/g, "_") || "download";
}

function saveBlob(blob: Blob, name: string) {
  const url = URL.createObjectURL(blob);
  const link = document.createElement("a");
  link.href = url;
  link.download = contentDispositionName(name);
  document.body.appendChild(link);
  link.click();
  link.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

async function responseBlob(path: string, init?: RequestInit): Promise<Blob> {
  const response = await fetch(`/api/v1${path}`, { credentials: "same-origin", ...init });
  if (!response.ok) {
    const payload = (await response.json().catch(() => ({}))) as { message?: string };
    const error = new Error(payload.message || "下载失败") as ApiFailure;
    throw error;
  }
  return response.blob();
}

async function downloadFrom(path: string, name: string) {
  saveBlob(await responseBlob(path), name);
}

async function bulkDownload(projectId: string, rootId: string, entryIds: string[]) {
  const blob = await responseBlob(
    `/projects/${projectId}/workspace/roots/${rootId}/download`,
    {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ entry_ids: entryIds }),
    },
  );
  saveBlob(blob, "workspace-files.tar");
}

function folderOptions(root: RootInfo | undefined, rootId: string, tree: TreeFolder[]) {
  return [
    {
      id: rootId,
      name: root?.owner_kind === "agent" ? root.owner_name : "根目录",
      path: "",
    },
    ...tree.map((folder) => ({ id: folder.id, name: folder.name, path: folder.path })),
  ];
}

function FileArtwork({ entry }: { entry: Entry }) {
  if (entry.kind === "folder") {
    return (
      <span className="wm-art wm-folder-art" aria-hidden="true">
        <span className="wm-folder-back" />
      </span>
    );
  }
  const extension = entry.name.match(/\.([a-z0-9]{1,5})$/i)?.[1].toUpperCase();
  const label = extension ?? (entry.content_type.startsWith("text/") ? "TXT" : "FILE");
  const tone = entry.content_type.startsWith("image/")
    ? "image"
    : ["JSON", "CSV", "XLS", "XLSX", "YML", "YAML"].includes(label)
      ? "data"
      : ["PDF", "PPT", "PPTX"].includes(label)
        ? "print"
        : "document";
  return (
    <span className={`wm-art wm-${tone}-art`} aria-hidden="true">
      <span className="wm-paper" data-extension={label} />
    </span>
  );
}

function errorDetail(error: unknown) {
  return (error as ApiFailure | null)?.detail;
}

export function WorkspacePage({ projectId }: { projectId: string }) {
  const client = useQueryClient();
  const confirm = useConfirm();
  const navigate = useNavigate();
  const [selectedRoot, setSelectedRoot] = useState<string | null>(null);
  const [parentId, setParentId] = useState<string | null>(null);
  const [mode, setMode] = useState<"files" | "trash">("files");
  const [search, setSearch] = useState("");
  const [sort, setSort] = useState("name");
  const [order, setOrder] = useState("asc");
  const [selectedIds, setSelectedIds] = useState<string[]>([]);
  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const [error, setError] = useState<Error | null>(null);
  const [dialogError, setDialogError] = useState<Error | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [sharedOpen, setSharedOpen] = useState(false);
  const [newFolderOpen, setNewFolderOpen] = useState(false);
  const [newTextOpen, setNewTextOpen] = useState(false);
  const [editEntry, setEditEntry] = useState<Entry | null>(null);
  const [moveOpen, setMoveOpen] = useState(false);
  const [restoreItem, setRestoreItem] = useState<Models["WorkspaceTrashItem"] | null>(null);
  const [uploads, setUploads] = useState<UploadTask[]>([]);
  const [conflict, setConflict] = useState<UploadConflict | null>(null);
  const [view, setView] = useState<"grid" | "list">("grid");
  const [treeOpen, setTreeOpen] = useState(false);
  const [dragActive, setDragActive] = useState(false);
  const uploadSeq = useRef(0);
  const fileInput = useRef<HTMLInputElement>(null);

  const overview = useQuery({
    queryKey: ["workspace", projectId, "overview"],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/workspace", { params: { path: { id: projectId } } })).data,
  });
  const roots = overview.data?.roots ?? [];
  useEffect(() => {
    if (!projectId) return;
    setSelectedRoot(null);
    setParentId(null);
    setSelectedFile(null);
    setSelectedIds([]);
    setSearch("");
    setMode("files");
    setUploads([]);
    setConflict(null);
    setError(null);
  }, [projectId]);
  useEffect(() => {
    if (!overview.data) return;
    if (selectedRoot && overview.data.roots.some((root) => root.id === selectedRoot)) return;
    setSelectedRoot(overview.data.my_root_id ?? overview.data.roots[0]?.id ?? null);
  }, [overview.data, selectedRoot]);
  useEffect(() => {
    setParentId(selectedRoot);
    setSelectedFile(null);
    setSelectedIds([]);
    setSearch("");
    setMode("files");
    setUploads([]);
    setConflict(null);
    setError(null);
    setTreeOpen(false);
    setDragActive(false);
  }, [selectedRoot]);
  const currentParent = parentId ?? selectedRoot ?? undefined;
  const rootInfo = roots.find((root) => root.id === selectedRoot) ?? undefined;
  const canWrite = Boolean(rootInfo && rootInfo.access !== "read" && !rootInfo.archived);
  const canDrop = canWrite && mode === "files" && !selectedFile;
  const canManage = Boolean(rootInfo && rootInfo.access === "manage" && !rootInfo.archived);
  const myRootLabel = rootInfo?.owner_kind === "agent" ? rootInfo.owner_name : "我的文件";

  const tree = useQuery({
    queryKey: ["workspace", projectId, "tree", selectedRoot],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/workspace/roots/{root}/tree", {
          params: { path: { id: projectId, root: selectedRoot ?? "" } },
        })
      ).data ?? [],
    enabled: Boolean(selectedRoot),
  });
  const listing = useQuery({
    queryKey: ["workspace", projectId, "listing", selectedRoot, currentParent, sort, order],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/workspace/roots/{root}/entries", {
          params: {
            path: { id: projectId, root: selectedRoot ?? "" },
            query: {
              parent_id: currentParent,
              sort,
              order,
            },
          },
        })
      ).data,
    enabled: Boolean(selectedRoot) && mode === "files",
  });
  const searchResults = useQuery({
    queryKey: ["workspace", projectId, "search", selectedRoot, currentParent, search],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/workspace/roots/{root}/search", {
          params: {
            path: { id: projectId, root: selectedRoot ?? "" },
            query: { q: search.trim(), folder_id: currentParent },
          },
        })
      ).data ?? [],
    enabled: Boolean(selectedRoot && search.trim()) && mode === "files",
  });

  const refresh = async () => {
    await client.invalidateQueries({ queryKey: ["workspace", projectId] });
  };

  async function failAction(action: () => Promise<void>) {
    setError(null);
    try {
      await action();
    } catch (cause) {
      setError(cause as Error);
    }
  }

  function enterFolder(id: string) {
    setParentId(id);
    setMode("files");
    setTreeOpen(false);
    setSelectedFile(null);
    setSelectedIds([]);
    setSearch("");
    setError(null);
  }

  function goRoot() {
    if (selectedRoot) enterFolder(selectedRoot);
  }

  function showTrash() {
    setMode("trash");
    setSelectedFile(null);
    setSelectedIds([]);
    setTreeOpen(false);
    setError(null);
  }

  function openFile(entry: Entry) {
    setSelectedFile(entry.id);
    setSelectedIds([]);
    setError(null);
  }

  function toggleSelected(id: string) {
    setSelectedIds((current) =>
      current.includes(id) ? current.filter((item) => item !== id) : [...current, id],
    );
  }

  function updateUpload(id: number, patch: Partial<UploadTask>) {
    setUploads((current) =>
      current.map((item) => (item.id === id ? { ...item, ...patch } : item)),
    );
  }

  async function uploadOne(file: File, parent: string, conflictMode?: string, taskId?: number) {
    if (!selectedRoot || !canWrite) return;
    setError(null);
    const id = taskId ?? ++uploadSeq.current;
    if (taskId) {
      updateUpload(id, { status: "uploading", message: undefined });
    } else {
      setUploads((current) => [
        ...current,
        { id, name: file.name, file, parentId: parent, status: "uploading" },
      ]);
    }
    try {
      await api.POST("/api/v1/projects/{id}/workspace/roots/{root}/files", {
        params: { path: { id: projectId, root: selectedRoot } },
        body: {
          parent_id: parent || undefined,
          name: file.name,
          content_type: file.type || "application/octet-stream",
          data: await fileToBase64(file),
          conflict: conflictMode,
        },
      });
      updateUpload(id, { status: "done", message: "已上传" });
      await refresh();
    } catch (cause) {
      const failure = cause as ApiFailure;
      if (failure.code === "name_conflict" && !conflictMode) {
        const detail = errorDetail(failure) as Record<string, unknown> | undefined;
        updateUpload(id, { status: "failed", message: "同名文件，请选择处理方式" });
        setConflict({
          taskId: id,
          file,
          parentId: parent,
          existingKind: String(detail?.existing_kind ?? "file"),
          suggestedName: String(detail?.suggested_name ?? file.name),
        });
        setConflict((previous) => {
          if (previous?.taskId === id) return previous;
          return {
            taskId: id,
            file,
            parentId: parent,
            existingKind: String(detail?.existing_kind ?? "file"),
            suggestedName: String(detail?.suggested_name ?? file.name),
          };
        });
      } else {
        updateUpload(id, { status: "failed", message: failure.message || "上传失败" });
      }
    }
  }

  async function handleUploadFiles(files: FileList | File[]) {
    if (!selectedRoot || !canWrite) return;
    for (const file of Array.from(files)) {
      await uploadOne(file, currentParent ?? selectedRoot);
    }
  }

  function onFileInput(event: ChangeEvent<HTMLInputElement>) {
    if (event.target.files) void handleUploadFiles(event.target.files);
    event.target.value = "";
  }

  function onDrop(event: DragEvent<HTMLElement>) {
    event.preventDefault();
    setDragActive(false);
    if (canDrop && event.dataTransfer.files.length) void handleUploadFiles(event.dataTransfer.files);
  }

  async function trashSelected() {
    if (!selectedRoot || !selectedIds.length) return;
    setError(null);
    try {
      let total = 0;
      for (const id of selectedIds) {
        const impactResult = await api.GET(
          "/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}/impact",
          { params: { path: { id: projectId, root: selectedRoot, entry: id } } },
        );
        total += impactResult.data?.affected_items ?? 1;
      }
      const confirmed = await confirm({
        title: "移入回收站？",
        description: `将移入回收站 ${selectedIds.length} 个选中项（含子项共 ${total} 项）。`,
        confirmText: "移入回收站",
      });
      if (!confirmed) return;
      await api.POST("/api/v1/projects/{id}/workspace/roots/{root}/trash", {
        params: { path: { id: projectId, root: selectedRoot } },
        body: { entry_ids: selectedIds },
      });
      setSelectedIds([]);
      await refresh();
    } catch (cause) {
      setError(cause as Error);
    }
  }

  async function copyEntry(entry: Entry) {
    if (!selectedRoot) return;
    await failAction(async () => {
      await api.POST("/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}/copy", {
        params: { path: { id: projectId, root: selectedRoot, entry: entry.id } },
        body: {},
      });
      await refresh();
    });
  }

  async function removeUpload(id: number) {
    setUploads((current) => current.filter((item) => item.id !== id));
  }

  async function saveNewFolder(data: FormData) {
    if (!selectedRoot) return;
    setBusy("folder");
    setDialogError(null);
    try {
      await api.POST("/api/v1/projects/{id}/workspace/roots/{root}/folders", {
        params: { path: { id: projectId, root: selectedRoot } },
        body: { parent_id: currentParent, name: field(data, "name") },
      });
      setNewFolderOpen(false);
      await refresh();
    } catch (cause) {
      setDialogError(cause as Error);
    } finally {
      setBusy(null);
    }
  }

  async function saveNewText(data: FormData) {
    if (!selectedRoot) return;
    setBusy("text");
    setDialogError(null);
    const name = field(data, "name").trim();
    const content = field(data, "content");
    const extension = name.split(".").pop()?.toLowerCase();
    const content_type =
      extension === "md" ? "text/markdown" : extension === "json" ? "application/json" : "text/plain";
    try {
      const created = await api.POST("/api/v1/projects/{id}/workspace/roots/{root}/files", {
        params: { path: { id: projectId, root: selectedRoot } },
        body: {
          parent_id: currentParent,
          name,
          content_type,
          data: textToBase64(content),
        },
      });
      setNewTextOpen(false);
      await refresh();
      if (created.data?.entry.id && created.data.entry.kind === "file") {
        setSelectedFile(created.data.entry.id);
      }
    } catch (cause) {
      setDialogError(cause as Error);
    } finally {
      setBusy(null);
    }
  }

  async function handleConflictChoice(choice: "keep_both" | "skip" | "new_version") {
    if (!conflict) return;
    const current = conflict;
    setConflict(null);
    if (choice === "skip") {
      updateUpload(current.taskId, { status: "done", message: "已跳过" });
      return;
    }
    await uploadOne(current.file, current.parentId, choice, current.taskId);
  }

  if (overview.isPending) return <Feedback error={null} loading />;
  if (overview.error) return <Feedback error={overview.error} />;
  if (!overview.data) return null;

  const myRootId = overview.data.my_root_id;
  const folders = tree.data ?? [];
  const entries = search.trim() ? (searchResults.data ?? []) : (listing.data?.entries ?? []);
  const folderCount = entries.filter((entry) => entry.kind === "folder").length;
  const loadingEntries = search.trim() ? searchResults.isPending : listing.isPending;
  const folderList = folderOptions(rootInfo, selectedRoot ?? "", folders);
  const selectedRootInfo = rootInfo;
  const used = selectedRootInfo?.capacity.used_bytes ?? 0;
  const quota = selectedRootInfo?.capacity.quota_bytes ?? 0;
  const percent = quota > 0 ? Math.min(100, Math.floor((used / quota) * 100)) : 0;
  const crumbs = listing.data?.breadcrumbs ?? [];
  const searching = Boolean(search.trim());
  const selectAll = (
    <input
      type="checkbox"
      aria-label="全选当前列表"
      checked={entries.length > 0 && entries.every((entry) => selectedIds.includes(entry.id))}
      ref={(input) => {
        if (input) input.indeterminate = selectedIds.length > 0 && !input.checked;
      }}
      onChange={(event) => setSelectedIds(event.target.checked ? entries.map((entry) => entry.id) : [])}
    />
  );

  return (
    <section className="wm-page">
      <header className="wm-head">
        {roots.length > 0 && (
          <label className="wm-root-select">
            <span className="wm-space-mark">
              <Layers size={23} />
            </span>
            <span className="truncate">{rootInfo?.is_mine ? "我的工作空间" : rootInfo?.owner_name}</span>
            <ChevronDown size={17} />
            <select
              aria-label="切换工作空间"
              value={selectedRoot ?? ""}
              onChange={(event) => setSelectedRoot(event.target.value || null)}
            >
              {roots.map((root) => (
                <option key={root.id} value={root.id}>
                  {root.owner_kind === "agent"
                    ? `独立智能体 · ${root.owner_name}`
                    : root.is_mine
                      ? "我的工作空间"
                      : root.owner_name}
                  （{accessLabel[root.access] ?? root.access}）
                </option>
              ))}
            </select>
          </label>
        )}
        {rootInfo && rootInfo.owner_kind !== "agent" && (
          <span className="wm-access">{accessLabel[rootInfo.access] ?? rootInfo.access}</span>
        )}
        <div className="wm-head-actions">
          {myRootId ? (
            <Button
              variant="outline"
              onClick={() => navigate(`/agent-workspaces?workspace=${encodeURIComponent(myRootId)}`)}
              title="打开本项目的默认 Agent 工作空间"
            >
              <Bot size={16} />
              Agent 工作空间
            </Button>
          ) : null}
          <Button variant="outline" onClick={() => setSharedOpen(true)}>
            <Users size={16} />
            共用智能体 <span>{overview.data.shared_agents.length}</span>
          </Button>
        </div>
      </header>

      {!overview.data.is_member && roots.length === 0 && (
        <div className="notice">
          <strong>暂无可用工作空间</strong>
          <p>我的工作空间只属于项目成员。独立智能体目录需要由项目负责人明确授权。</p>
        </div>
      )}
      {overview.data.project_archived && (
        <div className="notice warn">
          <strong>项目已归档</strong>
          <p>工作空间此时只读，可以查看和下载；不能新增、修改、恢复、删除或由智能体写回。</p>
        </div>
      )}
      {selectedRootInfo?.owner_kind === "agent" && (
        <p className="wm-owner-note">
          <Bot size={15} /> 当前为 <strong>{selectedRootInfo.owner_name}</strong> 的独立目录
          <span className={`wm-access wm-access-${selectedRootInfo.access}`}>
            {selectedRootInfo.access === "read" ? (
              <>
                <Lock size={12} /> 只读
              </>
            ) : (
              accessLabel[selectedRootInfo.access]
            )}
          </span>
        </p>
      )}
      <Feedback error={error} />

      {selectedRoot ? (
        <>
          <div className="wm-mobile-tools">
            <Button
              variant="outline"
              aria-expanded={treeOpen}
              aria-controls="workspace-folder-tree"
              onClick={() => setTreeOpen((open) => !open)}
            >
              <Folder size={15} /> 目录
            </Button>
            <div className="wm-mode-tabs">
              <button
                type="button"
                className={mode === "files" ? "active" : ""}
                aria-pressed={mode === "files"}
                onClick={goRoot}
              >
                文件
              </button>
              <button
                type="button"
                className={mode === "trash" ? "active" : ""}
                aria-pressed={mode === "trash"}
                onClick={showTrash}
              >
                回收站
              </button>
            </div>
          </div>
          <div className="wm-layout">
            <aside
              id="workspace-folder-tree"
              className={treeOpen ? "wm-tree open" : "wm-tree"}
              aria-label="目录树"
            >
              <div className="wm-tree-head">
                <button
                  type="button"
                  onClick={goRoot}
                  className={
                    mode === "files" && currentParent === selectedRoot
                      ? "wm-tree-root active"
                      : "wm-tree-root"
                  }
                >
                  <FolderOpen size={16} />
                  <span>{myRootLabel}</span>
                </button>
                <button
                  type="button"
                  className={mode === "trash" ? "wm-trash-link active" : "wm-trash-link"}
                  onClick={showTrash}
                >
                  <Trash2 size={14} /> 回收站
                </button>
              </div>
              <div className="wm-folders">
                <h3>文件夹</h3>
                <FolderTree
                  key={selectedRoot}
                  roots={folders}
                  parentId={selectedRoot}
                  currentFolder={mode === "files" ? currentParent : undefined}
                  onSelect={enterFolder}
                />
                {folders.length === 0 && <p className="muted text-xs wm-tree-empty">暂无文件夹</p>}
              </div>
              {selectedRootInfo && (
                <div className="wm-capacity" title="容量包含历史版本与回收站">
                  <strong>
                    <HardDrive size={16} /> 存储空间
                    <span>{used > 0 && quota > 0 && percent === 0 ? "<1" : percent}%</span>
                  </strong>
                  <span className="wm-capacity-track" aria-hidden="true">
                    <span style={{ width: `${percent}%`, minWidth: used ? 3 : 0 }} />
                  </span>
                  <span>
                    {formatBytes(used)} / {formatBytes(quota)}
                  </span>
                </div>
              )}
            </aside>

            <section
              aria-label="工作空间内容"
              className={dragActive && canDrop ? "wm-main wm-drag-active" : "wm-main"}
              onDragEnter={(event) => {
                if (canDrop) {
                  event.preventDefault();
                  setDragActive(true);
                }
              }}
              onDragOver={(event) => {
                if (canDrop) event.preventDefault();
              }}
              onDragLeave={(event) => {
                if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                  setDragActive(false);
                }
              }}
              onDrop={onDrop}
            >
              {dragActive && canDrop && (
                <output className="wm-drop-hint">
                  <Upload size={22} />
                  释放以上传到当前目录
                </output>
              )}
              {mode === "trash" ? (
                <TrashView
                  projectId={projectId}
                  rootId={selectedRoot}
                  rootInfo={selectedRootInfo}
                  folders={folderList}
                  canManage={canManage}
                  archived={overview.data.project_archived}
                  refresh={refresh}
                  onRestoreDialog={(item) => {
                    setDialogError(null);
                    setRestoreItem(item);
                  }}
                />
              ) : selectedFile ? (
                <FileDetail
                  key={selectedFile}
                  projectId={projectId}
                  rootId={selectedRoot}
                  entryId={selectedFile}
                  canWrite={canWrite}
                  canManage={canManage}
                  archived={overview.data.project_archived}
                  refresh={refresh}
                  onBack={() => setSelectedFile(null)}
                  onEdit={(entry) => {
                    setDialogError(null);
                    setEditEntry(entry);
                  }}
                  onCopy={copyEntry}
                />
              ) : (
                <>
                  <div className="wm-toolbar">
                    <nav className="wm-crumbs" aria-label="当前位置">
                      <button type="button" onClick={goRoot}>
                        {myRootLabel}
                      </button>
                      {crumbs.map((crumb) => (
                        <span key={crumb.id} className="wm-crumb">
                          <ChevronRight size={14} />
                          <button type="button" onClick={() => enterFolder(crumb.id)}>
                            {crumb.name}
                          </button>
                        </span>
                      ))}
                    </nav>
                    {canWrite && (
                      <div className="wm-create-actions">
                        <Button
                          variant="outline"
                          disabled={busy !== null}
                          onClick={() => {
                            setDialogError(null);
                            setNewFolderOpen(true);
                          }}
                        >
                          <FolderPlus size={15} /> 新建文件夹
                        </Button>
                        <Button
                          variant="outline"
                          disabled={busy !== null}
                          onClick={() => {
                            setDialogError(null);
                            setNewTextOpen(true);
                          }}
                        >
                          <FilePlus2 size={15} /> 新建文本
                        </Button>
                        <Button disabled={busy !== null} onClick={() => fileInput.current?.click()}>
                          <Upload size={15} /> 上传文件
                        </Button>
                      </div>
                    )}
                    <input
                      ref={fileInput}
                      type="file"
                      multiple
                      className="sr-only"
                      aria-label="选择上传文件"
                      onChange={onFileInput}
                    />
                  </div>
                  <div className="wm-filters">
                    <div className="wm-search">
                      <Search size={16} />
                      <input
                        type="search"
                        aria-label="搜索文件名"
                        placeholder="搜索文件名"
                        value={search}
                        onChange={(event) => {
                          setSelectedIds([]);
                          setSearch(event.target.value);
                        }}
                      />
                    </div>
                    <label className="wm-sort">
                      <ArrowUpDown size={15} />
                      <select
                        disabled={searching}
                        aria-label="排序方式"
                        value={`${sort}:${order}`}
                        onChange={(event) => {
                          const [nextSort, nextOrder] = event.target.value.split(":");
                          setSort(nextSort);
                          setOrder(nextOrder);
                        }}
                      >
                        <option value="name:asc">名称 A→Z</option>
                        <option value="name:desc">名称 Z→A</option>
                        <option value="size:asc">大小从小到大</option>
                        <option value="size:desc">大小从大到小</option>
                        <option value="updated_at:desc">最近修改优先</option>
                        <option value="updated_at:asc">最早修改优先</option>
                      </select>
                    </label>
                    <div className="wm-view">
                      <button
                        type="button"
                        aria-label="图标视图"
                        title="图标视图"
                        aria-pressed={view === "grid"}
                        onClick={() => setView("grid")}
                      >
                        <LayoutGrid size={16} />
                      </button>
                      <button
                        type="button"
                        aria-label="列表视图"
                        title="列表视图"
                        aria-pressed={view === "list"}
                        onClick={() => setView("list")}
                      >
                        <List size={18} />
                      </button>
                    </div>
                  </div>
                  <div className="wm-list-status">
                    {view === "grid" && entries.length > 0 && selectAll}
                    <span aria-live="polite">
                      {loadingEntries
                        ? "正在读取…"
                        : searching
                          ? `${entries.length} 个搜索结果`
                          : `${folderCount} 个文件夹 · ${entries.length - folderCount} 个文件`}
                    </span>
                    <span>
                      {searching ? "搜索当前目录及子目录" : canWrite ? "拖放文件到此处上传" : "只读"}
                    </span>
                  </div>

                  {selectedIds.length > 0 && (
                    <fieldset className="wm-bulk-bar" aria-label="已选文件操作">
                      <strong>已选 {selectedIds.length} 项</strong>
                      <Button
                        variant="outline"
                        onClick={() =>
                          void failAction(async () => {
                            await bulkDownload(projectId, selectedRoot, selectedIds);
                          })
                        }
                      >
                        <Download size={15} /> 下载
                      </Button>
                      {canManage && (
                        <>
                          <Button
                            variant="outline"
                            onClick={() => {
                              setDialogError(null);
                              setMoveOpen(true);
                            }}
                          >
                            移动
                          </Button>
                          <Button variant="outline" onClick={() => void trashSelected()}>
                            <Trash2 size={15} /> 移入回收站
                          </Button>
                        </>
                      )}
                      <Button variant="ghost" onClick={() => setSelectedIds([])}>
                        取消选择
                      </Button>
                    </fieldset>
                  )}

                  {uploads.length > 0 && (
                    <div className="wm-uploads">
                      {uploads.map((task) => (
                        <div key={task.id} className={`wm-upload wm-upload-${task.status}`}>
                          <Upload size={14} />
                          <span className="truncate">{task.name}</span>
                          <span className="muted text-xs">
                            {task.status === "uploading"
                              ? "上传中…"
                              : (task.message ?? (task.status === "done" ? "已上传" : "上传失败"))}
                          </span>
                          {task.status === "failed" && currentParent !== undefined && (
                            <button
                              type="button"
                              className="wm-inline-link"
                              onClick={() =>
                                void uploadOne(task.file, task.parentId, undefined, task.id)
                              }
                            >
                              重试
                            </button>
                          )}
                          <button
                            type="button"
                            aria-label={`移除上传记录 ${task.name}`}
                            onClick={() => void removeUpload(task.id)}
                          >
                            <X size={14} />
                          </button>
                        </div>
                      ))}
                    </div>
                  )}

                  <Feedback error={listing.error ?? searchResults.error} />
                  {loadingEntries ? (
                    <Feedback error={null} loading />
                  ) : entries.length === 0 ? (
                    <div className="wm-empty">
                      <FolderOpen size={32} />
                      <h3>{searching ? "没有匹配的文件" : "这个目录是空的"}</h3>
                      <p className="muted">
                        {searching
                          ? "尝试修改搜索词，搜索范围是当前目录及子目录。"
                          : canWrite
                            ? "从新建文件夹、新建文本或上传文件开始，也可以把文件拖到这里。"
                            : "这里还没有可查看的文件。"}
                      </p>
                      {!searching && canWrite && (
                        <div className="wm-empty-actions">
                          <Button variant="outline" onClick={() => setNewFolderOpen(true)}>
                            <FolderPlus size={15} /> 新建文件夹
                          </Button>
                          <Button variant="outline" onClick={() => fileInput.current?.click()}>
                            <Upload size={15} /> 上传文件
                          </Button>
                        </div>
                      )}
                    </div>
                  ) : (
                    <div className="wm-table-wrap" data-view={view}>
                      <table className="wm-table wm-files-table">
                        <thead>
                          <tr>
                            <th className="wm-checkbox-cell">{view === "list" && selectAll}</th>
                            <th>名称</th>
                            <th>大小</th>
                            <th>最后修改人</th>
                            <th>修改时间</th>
                            <th className="wm-actions-col">操作</th>
                          </tr>
                        </thead>
                        <tbody>
                          {entries.map((entry) => (
                            <tr
                              key={entry.id}
                              className={selectedIds.includes(entry.id) ? "selected" : ""}
                              onDoubleClick={() =>
                                entry.kind === "folder" ? enterFolder(entry.id) : openFile(entry)
                              }
                            >
                              <td className="wm-checkbox-cell">
                                <input
                                  type="checkbox"
                                  aria-label={`选择 ${entry.name}`}
                                  checked={selectedIds.includes(entry.id)}
                                  onChange={() => toggleSelected(entry.id)}
                                />
                              </td>
                              <td data-label="名称">
                                <button
                                  type="button"
                                  className="wm-name"
                                  title={entry.name}
                                  onClick={() =>
                                    entry.kind === "folder" ? enterFolder(entry.id) : openFile(entry)
                                  }
                                >
                                  <FileArtwork entry={entry} />
                                  <span className="truncate">{entry.name}</span>
                                </button>
                                {searching && <small className="muted block">{entry.path}</small>}
                              </td>
                              <td data-label="大小">
                                {entry.kind === "folder" ? "文件夹" : formatBytes(entry.size)}
                              </td>
                              <td data-label="最后修改人" title={entry.updated_by_name}>
                                <span className="wm-author">
                                  {entry.updated_by_kind === "agent" ? (
                                    <Bot size={15} aria-label="智能体" />
                                  ) : (
                                    <UserRound size={14} />
                                  )}
                                  <span className="truncate">{entry.updated_by_name}</span>
                                </span>
                              </td>
                              <td data-label="修改时间">{formatTime(entry.updated_at)}</td>
                              <td className="wm-row-actions" data-label="操作">
                                <Button
                                  variant="ghost"
                                  title="下载"
                                  aria-label={`下载 ${entry.name}`}
                                  onClick={(event) => {
                                    event.stopPropagation();
                                    void failAction(async () => {
                                      if (entry.kind === "file") {
                                        await downloadFrom(
                                          `/projects/${projectId}/workspace/roots/${selectedRoot}/entries/${entry.id}/download`,
                                          entry.name,
                                        );
                                      } else {
                                        await bulkDownload(projectId, selectedRoot, [entry.id]);
                                      }
                                    });
                                  }}
                                >
                                  <Download size={15} />
                                </Button>
                                {canManage && entry.allowed_actions.includes("manage") && (
                                  <Button
                                    variant="ghost"
                                    title="重命名或移动"
                                    aria-label={`重命名或移动 ${entry.name}`}
                                    onClick={(event) => {
                                      event.stopPropagation();
                                      setDialogError(null);
                                      setEditEntry(entry);
                                    }}
                                  >
                                    <Pencil size={15} />
                                  </Button>
                                )}
                                {canWrite && entry.allowed_actions.includes("read") && (
                                  <Button
                                    variant="ghost"
                                    title="复制"
                                    aria-label={`复制 ${entry.name}`}
                                    onClick={(event) => {
                                      event.stopPropagation();
                                      void copyEntry(entry);
                                    }}
                                  >
                                    <Copy size={15} />
                                  </Button>
                                )}
                              </td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  )}
                </>
              )}
            </section>
          </div>
        </>
      ) : (
        <div className="notice">选择或创建一个工作空间后开始。</div>
      )}

      {newFolderOpen && selectedRoot && (
        <Modal
          title="新建文件夹"
          close={() => setNewFolderOpen(false)}
          onSave={(data) => void saveNewFolder(data)}
          error={dialogError}
          busy={busy === "folder"}
          submit="创建"
        >
          <label>
            文件夹名称
            <input name="name" required maxLength={200} />
          </label>
        </Modal>
      )}
      {newTextOpen && selectedRoot && (
        <Modal
          title="新建文本文件"
          close={() => setNewTextOpen(false)}
          onSave={(data) => void saveNewText(data)}
          error={dialogError}
          busy={busy === "text"}
          submit="创建"
        >
          <label>
            文件名
            <input name="name" required maxLength={200} defaultValue="未命名.md" />
          </label>
          <label>
            内容
            <textarea name="content" rows={12} className="mono" placeholder="写下第一版内容…" />
          </label>
        </Modal>
      )}
      {editEntry && selectedRoot && (
        <EditEntryDialog
          entry={editEntry}
          projectId={projectId}
          rootId={selectedRoot}
          folders={folderList}
          onClose={() => setEditEntry(null)}
          onSaved={async () => {
            setEditEntry(null);
            await refresh();
          }}
        />
      )}
      {moveOpen && selectedRoot && (
        <MoveSelectedDialog
          projectId={projectId}
          rootId={selectedRoot}
          entryIds={selectedIds}
          folders={folderList}
          onClose={() => setMoveOpen(false)}
          onSaved={async () => {
            setMoveOpen(false);
            setSelectedIds([]);
            await refresh();
          }}
        />
      )}
      {restoreItem && selectedRoot && (
        <RestoreDialog
          item={restoreItem}
          projectId={projectId}
          rootId={selectedRoot}
          folders={folderList}
          onClose={() => setRestoreItem(null)}
          onRestored={async () => {
            setRestoreItem(null);
            await refresh();
          }}
        />
      )}
      {sharedOpen && (
        <SharedAgentsDialog
          sharedAgents={overview.data.shared_agents}
          projectId={projectId}
          rootId={selectedRoot ?? ""}
          root={rootInfo}
          folders={folders}
          onClose={() => setSharedOpen(false)}
          onChanged={refresh}
        />
      )}
      {conflict && (
        <div className="sheet-backdrop wm-dialog-backdrop" role="presentation">
          <div className="wm-conflict-dialog" role="dialog" aria-modal="true" aria-label="同名文件处理">
            <h2>发现同名文件</h2>
            <p>
              当前目录已经有「{conflict.file.name}」。
              {conflict.existingKind === "folder"
                ? "同名项是文件夹，只能保留两份或跳过。"
                : "可以选择保留两份、跳过，或将它保存为新版本。"}
            </p>
            <div className="row gap-2 flex-wrap justify-end">
              <Button variant="outline" onClick={() => void handleConflictChoice("keep_both")}>
                保留两份
              </Button>
              <Button variant="outline" onClick={() => void handleConflictChoice("skip")}>
                跳过
              </Button>
              {conflict.existingKind === "file" && (
                <Button onClick={() => void handleConflictChoice("new_version")}>作为新版本</Button>
              )}
              <Button
                variant="ghost"
                onClick={() => {
                  setConflict(null);
                }}
              >
                取消
              </Button>
            </div>
          </div>
        </div>
      )}
    </section>
  );
}

function FolderTree({
  roots,
  parentId,
  currentFolder,
  onSelect,
}: {
  roots: TreeFolder[];
  parentId: string;
  currentFolder?: string;
  onSelect: (id: string) => void;
}) {
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const { children, parents } = useMemo(() => {
    const parents = new Map<string, string>();
    const groups = new Map<string, TreeFolder[]>();
    for (const folder of roots) {
      if (!folder.parent_id) continue;
      parents.set(folder.id, folder.parent_id);
      const siblings = groups.get(folder.parent_id) ?? [];
      siblings.push(folder);
      groups.set(folder.parent_id, siblings);
    }
    return { children: groups, parents };
  }, [roots]);

  useEffect(() => {
    if (!currentFolder || currentFolder === parentId || !parents.size) return;
    setExpanded((previous) => {
      const next = new Set(previous);
      let id: string | undefined = currentFolder;
      while (id && id !== parentId) {
        next.add(id);
        id = parents.get(id);
      }
      return next;
    });
  }, [currentFolder, parentId, parents]);

  function branch(id: string) {
    return (
      <ul className="wm-folder-tree">
        {children.get(id)?.map((folder) => {
          const open = expanded.has(folder.id);
          const hasChildren = children.has(folder.id);
          return (
            <li key={folder.id}>
              <div>
                {hasChildren && (
                  <button
                    type="button"
                    className="wm-expand"
                    aria-label={`${open ? "收起" : "展开"} ${folder.name}`}
                    aria-expanded={open}
                    onClick={() => {
                      const next = new Set(expanded);
                      if (open) next.delete(folder.id);
                      else next.add(folder.id);
                      setExpanded(next);
                    }}
                  >
                    {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
                  </button>
                )}
                <button
                  type="button"
                  className={currentFolder === folder.id ? "active" : ""}
                  onClick={() => onSelect(folder.id)}
                  title={folder.path}
                >
                  <Folder size={15} /> <span>{folder.name}</span>
                </button>
              </div>
              {hasChildren && open && branch(folder.id)}
            </li>
          );
        })}
      </ul>
    );
  }
  return branch(parentId);
}

function TrashView({
  projectId,
  rootId,
  rootInfo,
  canManage,
  archived,
  refresh,
  onRestoreDialog,
}: {
  projectId: string;
  rootId: string;
  rootInfo: RootInfo | undefined;
  folders: { id: string; name: string; path: string }[];
  canManage: boolean;
  archived: boolean;
  refresh: () => Promise<void>;
  onRestoreDialog: (item: Models["WorkspaceTrashItem"]) => void;
}) {
  const [error, setError] = useState<Error | null>(null);
  const client = useQueryClient();
  const confirm = useConfirm();
  const trash = useQuery({
    queryKey: ["workspace", projectId, "trash", rootId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/workspace/roots/{root}/trash", {
          params: { path: { id: projectId, root: rootId } },
        })
      ).data,
  });

  async function deleteForever(item: Models["WorkspaceTrashItem"]) {
    setError(null);
    const confirmed = await confirm({
      title: `彻底删除「${item.name}」？`,
      description: "删除后不可恢复。",
      confirmText: "彻底删除",
      destructive: true,
    });
    if (!confirmed) return;
    try {
      await api.DELETE(
        "/api/v1/projects/{id}/workspace/roots/{root}/trash/{entry}",
        { params: { path: { id: projectId, root: rootId, entry: item.id } } },
      );
      await client.invalidateQueries({ queryKey: ["workspace", projectId] });
      await refresh();
    } catch (cause) {
      setError(cause as Error);
    }
  }

  return (
    <div className="wm-trash-view">
      <div className="wm-crumbs">
        <button type="button" disabled>
          回收站
        </button>
      </div>
      <p className="muted text-sm wm-trash-note">
        {rootInfo?.owner_kind === "agent" ? `${rootInfo.owner_name} · ` : ""}
        删除的内容保留 30 天，期间可恢复到原位置或新的目录。容量包含回收站和所有历史版本。
      </p>
      <Feedback error={error ?? trash.error} loading={trash.isPending} />
      {trash.data && trash.data.items.length === 0 && (
        <div className="wm-empty">
          <Trash2 size={30} />
          <h3>回收站为空</h3>
          <p className="muted">删除的文件会先来到这里。</p>
        </div>
      )}
      {trash.data && trash.data.items.length > 0 && (
        <div className="wm-table-wrap">
          <table className="wm-table wm-trash-table">
            <thead>
              <tr>
                <th>名称</th>
                <th>原位置</th>
                <th>删除人</th>
                <th>剩余保留期</th>
                <th className="wm-actions-col">操作</th>
              </tr>
            </thead>
            <tbody>
              {trash.data.items.map((item) => (
                <tr key={item.id}>
                  <td data-label="名称">
                    <span className="wm-name static">
                      {item.kind === "folder" ? <Folder size={17} /> : <File size={17} />}
                      <span>{item.name}</span>
                    </span>
                    {item.affected_items > 1 && (
                      <small className="muted block">含 {item.affected_items} 项</small>
                    )}
                    {item.protected_items > 0 && (
                      <small className="wm-retention-note">
                        <Lock size={11} /> 受保留策略保护
                      </small>
                    )}
                  </td>
                  <td data-label="原位置">{item.original_path || item.path}</td>
                  <td data-label="删除人">{item.deleted_by_name ?? "—"}</td>
                  <td data-label="剩余保留期" title={formatTime(item.expires_at)}>
                    {formatRemaining(item.remaining_seconds)}
                    {item.retention_until && (
                      <small className="muted block">
                        保留至 {formatTime(item.retention_until)}
                      </small>
                    )}
                  </td>
                  <td className="wm-row-actions" data-label="操作">
                    <Button
                      variant="outline"
                      disabled={!canManage || archived}
                      onClick={() => onRestoreDialog(item)}
                    >
                      <RotateCcw size={14} /> 恢复
                    </Button>
                    <Button
                      variant="ghost"
                      className="negative"
                      disabled={!canManage || archived || item.protected_items > 0}
                      title={
                        item.protected_items > 0
                          ? "仍有受保留策略保护的项，不能彻底清除"
                          : "彻底删除"
                      }
                      onClick={() => void deleteForever(item)}
                    >
                      <Trash2 size={15} /> 彻底删除
                    </Button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </div>
  );
}

function EditEntryDialog({
  entry,
  projectId,
  rootId,
  folders,
  onClose,
  onSaved,
}: {
  entry: Entry;
  projectId: string;
  rootId: string;
  folders: { id: string; name: string; path: string }[];
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const [name, setName] = useState(entry.name);
  const [parentId, setParentId] = useState(() => {
    const parentPath = entry.path.includes("/")
      ? entry.path.slice(0, entry.path.lastIndexOf("/"))
      : "";
    return folders.find((folder) => folder.path === parentPath)?.id ?? rootId;
  });
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  const validFolders = folders.filter(
    (folder) =>
      folder.id === rootId ||
      !(entry.kind === "folder" &&
        (folder.path === entry.path || folder.path.startsWith(`${entry.path}/`))),
  );

  async function submit() {
    setBusy(true);
    setError(null);
    try {
      await api.PATCH("/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}", {
        params: { path: { id: projectId, root: rootId, entry: entry.id } },
        body: { name, parent_id: parentId },
      });
      await onSaved();
    } catch (cause) {
      const detail = errorDetail(cause) as Record<string, unknown> | undefined;
      if ((cause as ApiFailure).code === "name_conflict" && detail?.suggested_name) {
        setName(String(detail.suggested_name));
      }
      setError(cause as Error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      title={`重命名或移动 · ${entry.name}`}
      close={onClose}
      onSave={() => void submit()}
      busy={busy}
      error={error}
      submit="保存"
    >
      <label>
        新名称
        <input value={name} maxLength={200} onChange={(event) => setName(event.target.value)} />
      </label>
      <label>
        所在目录
        <select value={parentId} onChange={(event) => setParentId(event.target.value)}>
          {validFolders.map((folder) => (
            <option key={folder.id} value={folder.id}>
              {folder.path || "根目录"}
            </option>
          ))}
        </select>
      </label>
    </Modal>
  );
}

function MoveSelectedDialog({
  projectId,
  rootId,
  entryIds,
  folders,
  onClose,
  onSaved,
}: {
  projectId: string;
  rootId: string;
  entryIds: string[];
  folders: { id: string; name: string; path: string }[];
  onClose: () => void;
  onSaved: () => Promise<void>;
}) {
  const [target, setTarget] = useState(rootId);
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  async function submit() {
    setBusy(true);
    setError(null);
    try {
      await api.POST("/api/v1/projects/{id}/workspace/roots/{root}/move", {
        params: { path: { id: projectId, root: rootId } },
        body: { entry_ids: entryIds, target_parent_id: target },
      });
      await onSaved();
    } catch (cause) {
      setError(cause as Error);
    } finally {
      setBusy(false);
    }
  }
  return (
    <Modal
      title={`移动 ${entryIds.length} 个选中项`}
      close={onClose}
      onSave={() => void submit()}
      busy={busy}
      error={error}
      submit="移动"
    >
      <p className="muted text-sm">只能在同一个工作空间内移动；目标不能是所选文件夹自身或其子目录。</p>
      <label>
        目标目录
        <select value={target} onChange={(event) => setTarget(event.target.value)}>
          {folders.map((folder) => (
            <option key={folder.id} value={folder.id}>
              {folder.path || "根目录"}
            </option>
          ))}
        </select>
      </label>
    </Modal>
  );
}

function RestoreDialog({
  item,
  projectId,
  rootId,
  folders,
  onClose,
  onRestored,
}: {
  item: Models["WorkspaceTrashItem"];
  projectId: string;
  rootId: string;
  folders: { id: string; name: string; path: string }[];
  onClose: () => void;
  onRestored: () => Promise<void>;
}) {
  const [name, setName] = useState(item.name);
  const [target, setTarget] = useState(
    folders.some((folder) => folder.id === item.original_parent_id)
      ? (item.original_parent_id ?? rootId)
      : rootId,
  );
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  async function submit() {
    setBusy(true);
    setError(null);
    try {
      await api.POST("/api/v1/projects/{id}/workspace/roots/{root}/trash/{entry}/restore", {
        params: { path: { id: projectId, root: rootId, entry: item.id } },
        body: { target_parent_id: target, name },
      });
      await onRestored();
    } catch (cause) {
      const detail = errorDetail(cause) as Record<string, unknown> | undefined;
      if ((cause as ApiFailure).code === "name_conflict" && detail?.suggested_name) {
        setName(String(detail.suggested_name));
      }
      setError(cause as Error);
    } finally {
      setBusy(false);
    }
  }
  return (
    <Modal
      title={`恢复 · ${item.name}`}
      close={onClose}
      onSave={() => void submit()}
      busy={busy}
      error={error}
      submit="恢复"
    >
      <p className="muted text-sm">
        原位置：{item.original_path || item.path}
        {item.original_parent_id && !folders.some((folder) => folder.id === item.original_parent_id)
          ? "（原父目录已不存在，请选择新的位置）"
          : ""}
      </p>
      <label>
        恢复名称
        <input value={name} maxLength={200} onChange={(event) => setName(event.target.value)} />
      </label>
      <label>
        恢复到目录
        <select value={target} onChange={(event) => setTarget(event.target.value)}>
          {folders.map((folder) => (
            <option key={folder.id} value={folder.id}>
              {folder.path || "根目录"}
            </option>
          ))}
        </select>
      </label>
    </Modal>
  );
}

function SharedAgentCard({
  agent,
  projectId,
  folders,
  onChanged,
  onError,
}: {
  agent: Models["SharedAgentView"];
  projectId: string;
  folders: { id: string; name: string; path: string }[];
  onChanged: () => Promise<void>;
  onError: (error: Error | null) => void;
}) {
  const [scope, setScope] = useState("");
  const [access, setAccess] = useState("read");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<Error | null>(null);

  async function grant() {
    setBusy(true);
    setError(null);
    onError(null);
    try {
      await api.PUT("/api/v1/projects/{id}/workspace/shared-agents/{agent}/grant", {
        params: { path: { id: projectId, agent: agent.agent_id } },
        body: { scope_entry_id: scope || null, access },
      });
      await onChanged();
    } catch (cause) {
      setError(cause as Error);
      onError(cause as Error);
    } finally {
      setBusy(false);
    }
  }

  async function revoke(grantId: string) {
    setBusy(true);
    setError(null);
    onError(null);
    try {
      await api.DELETE(
        "/api/v1/projects/{id}/workspace/shared-agents/{agent}/grants/{grant}",
        { params: { path: { id: projectId, agent: agent.agent_id, grant: grantId } } },
      );
      await onChanged();
    } catch (cause) {
      setError(cause as Error);
      onError(cause as Error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="wm-shared-agent">
      <div className="row justify-between">
        <div>
          <strong>{agent.name}</strong>
          {!agent.active && <span className="tag ml-2">已停用</span>}
          <p className="muted text-xs">
            挂靠智能体共用此用户目录，只能访问下方明确授权的目录和范围。
          </p>
        </div>
        <Bot size={18} />
      </div>
      {agent.grants.length === 0 ? (
        <p className="muted text-sm">尚未共享任何目录。</p>
      ) : (
        <ul className="wm-grant-list">
          {agent.grants.map((grant) => (
            <li key={grant.id}>
              <span>
                {grant.scope_path ? grant.scope_path : "整个目录"} ·{" "}
                {grantAccessLabel[grant.access] ?? grant.access}
              </span>
              <button
                type="button"
                onClick={() => void revoke(grant.id)}
                disabled={busy}
                aria-label={`撤销 ${agent.name} 的 ${grant.scope_path || "整个目录"} 授权`}
              >
                撤销
              </button>
            </li>
          ))}
        </ul>
      )}
      {agent.active ? (
        <div className="wm-grant-form">
          <select
            aria-label={`${agent.name} 授权目录`}
            value={scope}
            onChange={(event) => setScope(event.target.value)}
          >
            <option value="">整个目录</option>
            {folders
              .filter((folder) => folder.path)
              .map((folder) => (
                <option key={folder.id} value={folder.id}>
                  {folder.path}
                </option>
              ))}
          </select>
          <select
            aria-label={`${agent.name} 授权范围`}
            value={access}
            onChange={(event) => setAccess(event.target.value)}
          >
            <option value="read">只读：列出和读取</option>
            <option value="write">读写：可新增和更新</option>
            <option value="manage">整理：可移动、删除和恢复</option>
          </select>
          <Button type="button" variant="outline" onClick={() => void grant()} disabled={busy}>
            <Plus size={14} /> 授权
          </Button>
        </div>
      ) : (
        <p className="muted text-xs">启用该智能体后才能授权目录。</p>
      )}
      {error && <Feedback error={error} />}
    </div>
  );
}

function SharedAgentsDialog({
  sharedAgents,
  projectId,
  rootId,
  root,
  folders,
  onClose,
  onChanged,
}: {
  sharedAgents: Models["SharedAgentView"][];
  projectId: string;
  rootId: string;
  root: RootInfo | undefined;
  folders: TreeFolder[];
  onClose: () => void;
  onChanged: () => Promise<void>;
}) {
  const [error, setError] = useState<Error | null>(null);
  const options = folderOptions(root, rootId, folders);
  return (
    <Modal title="共用智能体" close={onClose}>
      <p className="muted text-sm">
        挂靠在你名下的智能体会与你的「我的工作空间」共用一个目录。为它们选择可访问的目录和范围；授权可随时撤销，项目负责人和租户管理员不会自动获得访问权。
      </p>
      <Feedback error={error} />
      {sharedAgents.length === 0 ? (
        <p className="muted text-sm">当前没有挂靠在你名下的智能体。可在「智能体中心 → 智能体定义」中设置归属。</p>
      ) : (
        <div className="wm-shared-list">
          {sharedAgents.map((agent) => (
            <SharedAgentCard
              key={agent.agent_id}
              agent={agent}
              projectId={projectId}
              folders={options}
              onChanged={onChanged}
              onError={setError}
            />
          ))}
        </div>
      )}
    </Modal>
  );
}


function ImagePreview({ path }: { path: string }) {
  const [url, setUrl] = useState<string | null>(null);
  const [error, setError] = useState<Error | null>(null);
  useEffect(() => {
    let alive = true;
    let objectUrl: string | null = null;
    responseBlob(path)
      .then((blob) => {
        objectUrl = URL.createObjectURL(blob);
        if (alive) setUrl(objectUrl);
      })
      .catch((cause) => {
        if (alive) setError(cause as Error);
      });
    return () => {
      alive = false;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [path]);
  if (error) return <Feedback error={error} />;
  if (!url) return <Feedback error={null} loading />;
  return <img className="wm-image" src={url} alt="图片预览" />;
}

function AddToRecordDialog({
  projectId,
  rootId,
  entryId,
  version,
  fileName,
  onClose,
}: {
  projectId: string;
  rootId: string;
  entryId: string;
  version: number;
  fileName: string;
  onClose: () => void;
}) {
  const [viewKey, setViewKey] = useState("");
  const [recordId, setRecordId] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<Models["RecordAttachmentSnapshot"] | null>(null);
  const views = useQuery({
    queryKey: ["project-views", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/views", { params: { path: { id: projectId } } })).data ??
      [],
  });
  const writable = useMemo(
    () => (views.data ?? []).filter((view) => view.allowed_actions.includes("update")),
    [views.data],
  );
  useEffect(() => {
    if (!viewKey && writable[0]) setViewKey(writable[0].key);
  }, [viewKey, writable]);
  const records = useQuery({
    queryKey: ["workspace-attach-records", projectId, viewKey],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/views/{key}/records", {
          params: { path: { id: projectId, key: viewKey }, query: { limit: 100 } },
        })
      ).data,
    enabled: Boolean(viewKey),
  });
  useEffect(() => {
    if (records.data && !records.data.items.some((item) => item.id === recordId)) {
      setRecordId(records.data.items[0]?.id ?? "");
    }
  }, [recordId, records.data]);

  async function submit() {
    if (!recordId) {
      setError(new Error("请选择当前项目中的记录"));
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const result = await api.POST(
        "/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}/add-to-record",
        {
          params: { path: { id: projectId, root: rootId, entry: entryId } },
          body: { record_id: recordId, version },
        },
      );
      if (result.data) setDone(result.data);
    } catch (cause) {
      setError(cause as Error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <Modal
      title={`添加到记录 · ${fileName}`}
      close={onClose}
      onSave={() => void submit()}
      busy={busy}
      error={error}
      submit="保存为附件快照"
    >
      <p className="muted text-sm">
        使用该文件 v{version} 创建独立快照。之后修改、移动或删除源文件不影响记录附件；附件按记录原权限访问。
      </p>
      <Feedback error={views.error ?? records.error} loading={views.isPending} />
      {!views.isPending && writable.length === 0 && (
        <p className="muted text-sm">当前项目没有可写入的记录视图，或你没有更新记录的权限。</p>
      )}
      <label>
        记录视图
        <select value={viewKey} onChange={(event) => setViewKey(event.target.value)}>
          {writable.map((view) => (
            <option key={view.key} value={view.key}>
              {view.name}
            </option>
          ))}
        </select>
      </label>
      <label>
        选择记录
        <select
          value={recordId}
          onChange={(event) => setRecordId(event.target.value)}
          disabled={!records.data?.items.length}
        >
          {!records.data?.items.length && <option value="">此视图暂无记录</option>}
          {(records.data?.items ?? []).map((record) => (
            <option key={record.id} value={record.id}>
              {record.title || "未命名记录"}
            </option>
          ))}
        </select>
      </label>
      {done && (
        <output className="notice ok">
          <strong>已添加到记录</strong>
          <p>
            附件 #{done.attachment_version} · {done.name} v{done.version} · sha256{" "}
            {done.sha256.slice(0, 12)}…
          </p>
        </output>
      )}
    </Modal>
  );
}

function FileDetail({
  projectId,
  rootId,
  entryId,
  canWrite,
  canManage,
  archived,
  refresh,
  onBack,
  onEdit,
  onCopy,
}: {
  projectId: string;
  rootId: string;
  entryId: string;
  canWrite: boolean;
  canManage: boolean;
  archived: boolean;
  refresh: () => Promise<void>;
  onBack: () => void;
  onEdit: (entry: Entry) => void;
  onCopy: (entry: Entry) => Promise<void>;
}) {
  const detail = useQuery({
    queryKey: ["workspace", projectId, "entry", rootId, entryId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}", {
          params: { path: { id: projectId, root: rootId, entry: entryId } },
        })
      ).data,
  });
  const confirm = useConfirm();
  const [draft, setDraft] = useState("");
  const [baseVersion, setBaseVersion] = useState(1);
  const [initialized, setInitialized] = useState(false);
  const [error, setError] = useState<Error | null>(null);
  const [conflict, setConflict] = useState<{
    currentVersion?: number;
    updatedBy?: string;
    updatedAt?: string;
  } | null>(null);
  const [saving, setSaving] = useState(false);
  const [addOpen, setAddOpen] = useState(false);
  const [saveAsOpen, setSaveAsOpen] = useState(false);
  const [saveAsName, setSaveAsName] = useState("");
  const [saveAsError, setSaveAsError] = useState<Error | null>(null);

  useEffect(() => {
    if (detail.data && !initialized) {
      setDraft(detail.data.content ?? "");
      setBaseVersion(detail.data.entry.version);
      setInitialized(true);
    }
  }, [detail.data, initialized]);

  async function save() {
    if (!detail.data || !detail.data.editable) return;
    setSaving(true);
    setError(null);
    try {
      const result = await api.PUT(
        "/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}/content",
        {
          params: { path: { id: projectId, root: rootId, entry: entryId } },
          body: {
            data: textToBase64(draft),
            content_type: detail.data.entry.content_type,
            base_version: baseVersion,
          },
        },
      );
      if (result.data?.version) setBaseVersion(result.data.version);
      setConflict(null);
      await refresh();
      await detail.refetch();
    } catch (cause) {
      const failure = cause as ApiFailure;
      if (failure.code === "version_conflict") {
        const extra = errorDetail(failure) as Record<string, unknown> | undefined;
        setConflict({
          currentVersion: Number(extra?.current_version ?? 0),
          updatedBy: String(extra?.updated_by_name ?? ""),
          updatedAt: String(extra?.updated_at ?? ""),
        });
        await detail.refetch();
      } else {
        setError(cause as Error);
      }
    } finally {
      setSaving(false);
    }
  }

  function reloadLatest() {
    if (!detail.data) return;
    setDraft(detail.data.content ?? "");
    setBaseVersion(detail.data.entry.version);
    setConflict(null);
    setError(null);
  }

  async function saveAs() {
    if (!detail.data) return;
    setSaving(true);
    setSaveAsError(null);
    try {
      await api.POST(
        "/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}/save-as",
        {
          params: { path: { id: projectId, root: rootId, entry: entryId } },
          body: {
            name: saveAsName,
            content_type: detail.data.entry.content_type,
            data: textToBase64(draft),
          },
        },
      );
      setSaveAsOpen(false);
      setConflict(null);
      await refresh();
    } catch (cause) {
      setSaveAsError(cause as Error);
    } finally {
      setSaving(false);
    }
  }

  async function restoreVersion(version: number) {
    const confirmed = await confirm({
      title: "恢复历史版本？",
      description: `将 v${version} 恢复为新的版本。`,
      confirmText: "恢复版本",
    });
    if (!confirmed) return;
    setError(null);
    try {
      await api.POST(
        "/api/v1/projects/{id}/workspace/roots/{root}/entries/{entry}/versions/{version}/restore",
        { params: { path: { id: projectId, root: rootId, entry: entryId, version } } },
      );
      await refresh();
      const fresh = await detail.refetch();
      if (fresh.data) {
        setDraft(fresh.data.content ?? "");
        setBaseVersion(fresh.data.entry.version);
      }
      setConflict(null);
    } catch (cause) {
      setError(cause as Error);
    }
  }

  if (detail.isPending) return <Feedback error={null} loading />;
  if (detail.error) return <Feedback error={detail.error} />;
  if (!detail.data) return null;
  const data = detail.data;
  const entry = data.entry;
  const isImage = data.preview_kind === "image";
  const editable = data.editable && canWrite && !archived;
  const currentTaskUrl = entry.source_task_url;

  return (
    <div className="wm-detail">
      <div className="wm-detail-top">
        <Button variant="ghost" onClick={onBack} aria-label="返回文件列表">
          <ArrowLeft size={16} /> 返回
        </Button>
        <span className="muted text-xs truncate">{entry.path}</span>
      </div>
      <div className="wm-detail-head">
        <div>
          <h3>{entry.name}</h3>
          <p className="muted text-xs">
            {formatBytes(entry.size)} · {entry.content_type} · v{entry.version} · 修改人{" "}
            {entry.updated_by_name}
            {entry.updated_by_kind === "agent" ? "（智能体）" : ""} · {formatTime(entry.updated_at)}
          </p>
        </div>
        <div className="row gap-2 flex-wrap">
          <Button
            variant="outline"
            onClick={() =>
              void downloadFrom(
                `/projects/${projectId}/workspace/roots/${rootId}/entries/${entryId}/download`,
                entry.name,
              )
            }
          >
            <Download size={15} /> 下载
          </Button>
          {canWrite && !archived && (
            <Button variant="outline" onClick={() => void onCopy(entry)}>
              <Copy size={15} /> 复制
            </Button>
          )}
          {canManage && !archived && (
            <Button variant="outline" onClick={() => onEdit(entry)}>
              <Pencil size={15} /> 重命名 / 移动
            </Button>
          )}
          {canWrite && !archived && (
            <Button variant="outline" onClick={() => setAddOpen(true)}>
              <Paperclip size={15} /> 添加到记录
            </Button>
          )}
        </div>
      </div>
      <Feedback error={error} />
      {entry.source_task_id && (
        <p className="wm-source-note">
          <Bot size={14} /> 当前版本由智能体任务 ({entry.source_task_id.slice(0, 8)}…) 产生
          {currentTaskUrl && <a href={currentTaskUrl}>查看来源任务</a>}
        </p>
      )}
      {data.retention_until && (
        <p className="wm-retention-note">
          <Lock size={12} /> 保留策略保护至 {formatTime(data.retention_until)}
          {data.retention_reason ? `：${data.retention_reason}` : ""}
        </p>
      )}

      <section className="wm-preview">
        <div className="row justify-between">
          <h4>
            {data.preview_kind === "markdown"
              ? "Markdown 源码"
              : data.preview_kind === "source"
                ? "源码（不执行脚本）"
                : data.preview_kind === "image"
                  ? "图片预览"
                  : data.preview_kind === "text"
                    ? "文本内容"
                    : "预览"}
          </h4>
          {editable && (
            <Button onClick={() => void save()} disabled={saving}>
              {saving ? "保存中…" : "保存"}
            </Button>
          )}
        </div>
        {isImage ? (
          <ImagePreview
            path={`/projects/${projectId}/workspace/roots/${rootId}/entries/${entryId}/download`}
          />
        ) : data.content !== null && data.content !== undefined ? (
          editable ? (
            <textarea
              className="wm-editor mono"
              aria-label={`${entry.name} 内容`}
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
              rows={18}
              spellCheck={false}
            />
          ) : (
            <pre className="wm-source">{data.content}</pre>
          )
        ) : (
          <div className="notice">
            <p>{data.unavailable_reason ?? "此文件不支持预览，请下载查看。"}</p>
          </div>
        )}
        {!editable && data.editable && archived && (
          <p className="muted text-xs">项目已归档或当前为只读授权，不能保存编辑。</p>
        )}
        {conflict && (
          <div className="notice warn wm-conflict" role="alert">
            <strong>保存发生冲突，草稿仍保留在编辑框中</strong>
            <p>
              文件已被 {conflict.updatedBy || "其他人或智能体"} 更新为 v
              {conflict.currentVersion ?? "?"}（{formatTime(conflict.updatedAt)}）。
              你的草稿仍基于 v{baseVersion}，不会覆盖最新版本。
            </p>
            {detail.data.content !== null && detail.data.content !== undefined && (
              <details open>
                <summary>对比：左侧是我的草稿，右侧是最新版本</summary>
                <div className="wm-compare">
                  <pre>{draft}</pre>
                  <pre>{detail.data.content}</pre>
                </div>
              </details>
            )}
            <div className="row gap-2 flex-wrap">
              <Button variant="outline" onClick={reloadLatest}>
                丢弃草稿并重新加载
              </Button>
              <Button
                variant="outline"
                onClick={() => {
                  setSaveAsName(`${entry.name}（我的草稿）`);
                  setSaveAsError(null);
                  setSaveAsOpen(true);
                }}
              >
                另存为新文件
              </Button>
            </div>
          </div>
        )}
      </section>

      <section className="wm-history">
        <div className="row gap-2">
          <History size={16} />
          <h4>版本历史</h4>
        </div>
        <div className="wm-table-wrap">
          <table className="wm-table wm-history-table">
            <thead>
              <tr>
                <th>版本</th>
                <th>修改人 / 来源</th>
                <th>大小</th>
                <th>时间</th>
                <th className="wm-actions-col">操作</th>
              </tr>
            </thead>
            <tbody>
              {data.versions.map((version) => (
                <tr key={version.id}>
                  <td>
                    v{version.version}
                    {version.version === entry.version && <span className="tag ml-2">当前</span>}
                    {version.note && <small className="muted block">{version.note}</small>}
                  </td>
                  <td>
                    {version.actor_name}
                    {version.actor_kind === "agent" && (
                      <span className="wm-agent-tag">
                        <Bot size={11} /> 智能体
                      </span>
                    )}
                    {version.source_task_instance_id && (
                      <a
                        className="block text-xs"
                        href={`/projects/${projectId}?instance=${version.source_task_instance_id}`}
                      >
                        查看来源任务
                      </a>
                    )}
                  </td>
                  <td>{formatBytes(version.size)}</td>
                  <td>{formatTime(version.created_at)}</td>
                  <td className="wm-row-actions" data-label="操作">
                    <Button
                      variant="ghost"
                      aria-label={`下载 v${version.version}`}
                      onClick={() =>
                        void downloadFrom(
                          `/projects/${projectId}/workspace/roots/${rootId}/entries/${entryId}/versions/${version.version}/download`,
                          entry.name,
                        )
                      }
                    >
                      <Download size={15} />
                    </Button>
                    {canWrite && !archived && version.version !== entry.version && (
                      <Button
                        variant="ghost"
                        aria-label={`将 v${version.version} 恢复为新版本`}
                        onClick={() => void restoreVersion(version.version)}
                      >
                        <RotateCcw size={15} />
                      </Button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>

      {saveAsOpen && (
        <Modal
          title="另存为新文件"
          close={() => setSaveAsOpen(false)}
          onSave={() => void saveAs()}
          busy={saving}
          error={saveAsError}
          submit="另存"
        >
          <p className="muted text-sm">会保留当前草稿，保存到当前目录中的一个新文件。</p>
          <label>
            新文件名
            <input
              required
              maxLength={200}
              value={saveAsName}
              onChange={(event) => setSaveAsName(event.target.value)}
            />
          </label>
        </Modal>
      )}
      {addOpen && (
        <AddToRecordDialog
          projectId={projectId}
          rootId={rootId}
          entryId={entryId}
          version={entry.version}
          fileName={entry.name}
          onClose={() => setAddOpen(false)}
        />
      )}
    </div>
  );
}
