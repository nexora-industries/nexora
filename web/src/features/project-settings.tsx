import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Archive,
  CalendarClock,
  CheckCircle2,
  FolderOpen,
  GitBranch,
  Info,
  Layers3,
  RotateCcw,
  Search,
  ShieldCheck,
  Upload,
  UserPlus,
  UsersRound,
  X,
} from "lucide-react";
import { useMemo, useState } from "react";
import { NavLink, useLocation } from "react-router-dom";
import { Feedback, field } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import { formatTime, roleLabels, roles } from "../lib/fields";
import { ProjectCodePanel } from "./project-code";
import { ProjectWorkspaceSettings } from "./workspace-settings";

function useMemberOptions() {
  return useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
}

function BasicInfoPanel({
  projectId,
  project,
}: {
  projectId: string;
  project: Models["ProjectDetail"];
}) {
  const client = useQueryClient();
  const owner = project.role === "owner";
  const confirm = useConfirm();
  const [dirty, setDirty] = useState(false);
  const save = useMutation({
    mutationFn: async (input: { name: string; description: string }) => {
      await api.PATCH("/api/v1/projects/{id}", {
        params: { path: { id: projectId } },
        body: input,
      });
    },
    onSuccess: async () => {
      setDirty(false);
      await client.invalidateQueries({ queryKey: ["project", projectId] });
      await client.invalidateQueries({ queryKey: ["projects"] });
    },
  });
  const archive = useMutation({
    mutationFn: async () => {
      await api.PATCH("/api/v1/projects/{id}", {
        params: { path: { id: projectId } },
        body: { archived: !project.archived },
      });
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["project", projectId] });
      await client.invalidateQueries({ queryKey: ["projects"] });
      await client.invalidateQueries({ queryKey: ["views", projectId] });
    },
  });
  return (
    <section className="project-content settings-panel settings-general-panel">
      <Feedback error={save.error ?? archive.error} />
      <div className="settings-general-grid">
        {owner ? (
          <form
            key={project.updated_at}
            className="settings-form"
            onChange={() => setDirty(true)}
            onReset={() => setDirty(false)}
            onSubmit={(event) => {
              event.preventDefault();
              const data = new FormData(event.currentTarget);
              save.mutate({
                name: field(data, "name").trim(),
                description: field(data, "description").trim(),
              });
            }}
          >
            <div className="settings-section-label">
              <span>
                <Info size={15} />
                项目资料
              </span>
              <span className={project.archived ? "status" : "status enabled"}>
                {project.archived ? "已归档" : "进行中"}
              </span>
            </div>
            <label>
              <span className="form-label">项目名称</span>
              <input name="name" required maxLength={80} defaultValue={project.name} />
            </label>
            <label>
              <span className="form-label">项目说明</span>
              <textarea
                name="description"
                rows={5}
                maxLength={300}
                defaultValue={project.description}
                placeholder="补充项目目标、范围或协作约定"
              />
            </label>
            <div className="settings-form-actions">
              <output className="settings-save-status">
                {save.isSuccess && !dirty && (
                  <>
                    <CheckCircle2 size={14} /> 已保存
                  </>
                )}
              </output>
              <div className="row gap-2">
                <Button type="reset" variant="ghost" disabled={!dirty || save.isPending}>
                  <RotateCcw size={14} />
                  重置
                </Button>
                <Button type="submit" disabled={!dirty || save.isPending}>
                  {save.isPending ? "保存中…" : "保存更改"}
                </Button>
              </div>
            </div>
          </form>
        ) : (
          <div className="settings-readonly">
            <div className="settings-section-label">
              <span>
                <Info size={15} />
                项目资料
              </span>
              <span className={project.archived ? "status" : "status enabled"}>
                {project.archived ? "已归档" : "进行中"}
              </span>
            </div>
            <dl>
              <div>
                <dt>项目名称</dt>
                <dd>{project.name}</dd>
              </div>
              <div>
                <dt>项目说明</dt>
                <dd>{project.description || "未填写项目说明"}</dd>
              </div>
            </dl>
          </div>
        )}
        <aside className="settings-overview" aria-label="项目概况">
          <p className="settings-overview-label">项目概况</p>
          <dl className="settings-stat-grid">
            <div>
              <dt>项目记录</dt>
              <dd>{project.record_count}</dd>
            </div>
            <div>
              <dt>项目成员</dt>
              <dd>{project.member_count}</dd>
            </div>
          </dl>
          <dl className="settings-meta-list">
            <div>
              <Layers3 size={16} />
              <span>
                <dt>绑定模板</dt>
                <dd>
                  {project.template_name} · v{project.template_version}
                </dd>
              </span>
            </div>
            <div>
              <ShieldCheck size={16} />
              <span>
                <dt>我的角色</dt>
                <dd>{roleLabels[project.role] ?? project.role}</dd>
              </span>
            </div>
            <div>
              <CalendarClock size={16} />
              <span>
                <dt>创建时间</dt>
                <dd>{formatTime(project.created_at)}</dd>
              </span>
            </div>
            <div>
              <CalendarClock size={16} />
              <span>
                <dt>最近更新</dt>
                <dd>{formatTime(project.updated_at)}</dd>
              </span>
            </div>
          </dl>
        </aside>
      </div>
      {owner && (
        <div className="row justify-between settings-danger">
          <div>
            <strong>{project.archived ? "项目已归档" : "归档项目"}</strong>
            <p className="muted text-sm">
              {project.archived ? "取消归档后，项目将恢复编辑和新增记录。" : "归档后项目只读，不能新增或修改记录。"}
            </p>
          </div>
          <Button
            variant="outline"
            className="settings-archive-button"
            disabled={archive.isPending}
            onClick={async () => {
              const confirmed = await confirm({
                title: project.archived ? "取消归档该项目？" : "归档该项目？",
                description: project.archived
                  ? "取消归档后，项目将恢复可编辑。"
                  : "归档后项目只读，不能新增或修改记录。",
                confirmText: project.archived ? "取消归档" : "归档项目",
                cancelText: project.archived ? "返回" : "取消",
                destructive: !project.archived,
              });
              if (confirmed) archive.mutate();
            }}
          >
            <Archive size={15} />
            {archive.isPending ? "处理中…" : project.archived ? "取消归档" : "归档项目"}
          </Button>
        </div>
      )}
    </section>
  );
}

function MembersPanel({ projectId, role }: { projectId: string; role: string }) {
  const client = useQueryClient();
  const members = useQuery({
    queryKey: ["project-members", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}/members", { params: { path: { id: projectId } } })).data,
  });
  const options = useMemberOptions();
  const [memberId, setMemberId] = useState("");
  const [newRole, setNewRole] = useState("editor");
  const refresh = async () => {
    await client.invalidateQueries({ queryKey: ["project-members", projectId] });
    await client.invalidateQueries({ queryKey: ["project", projectId] });
    await client.invalidateQueries({ queryKey: ["projects"] });
  };
  const add = useMutation({
    mutationFn: async () =>
      api.POST("/api/v1/projects/{id}/members", {
        params: { path: { id: projectId } },
        body: { membership_id: memberId, role: newRole },
      }),
    onSuccess: async () => {
      setMemberId("");
      await refresh();
    },
  });
  const edit = useMutation({
    mutationFn: async (input: { id: string; role: string }) =>
      api.PATCH("/api/v1/projects/{id}/members/{member}", {
        params: { path: { id: projectId, member: input.id } },
        body: { role: input.role },
      }),
    onSuccess: refresh,
  });
  const remove = useMutation({
    mutationFn: async (id: string) =>
      api.DELETE("/api/v1/projects/{id}/members/{member}", {
        params: { path: { id: projectId, member: id } },
      }),
    onSuccess: refresh,
  });
  const owner = role === "owner";
  const confirm = useConfirm();
  const [query, setQuery] = useState("");
  const existing = new Set(members.data?.map((member) => member.id));
  const filteredMembers = useMemo(() => {
    const keyword = query.trim().toLocaleLowerCase();
    return (members.data ?? []).filter((member) =>
      `${member.name} ${member.username}`.toLocaleLowerCase().includes(keyword),
    );
  }, [members.data, query]);
  return (
    <section className="project-content settings-panel settings-members-panel">
      <Feedback error={members.error} loading={members.isPending} />
      <div className="settings-panel-toolbar">
        <span className="settings-panel-count">
          <UsersRound size={16} />
          {members.data?.length ?? 0} 位项目成员
        </span>
        <label className="settings-member-search">
          <Search size={15} aria-hidden="true" />
          <input
            type="search"
            aria-label="搜索项目成员"
            placeholder="搜索姓名或账号"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
        </label>
      </div>
      <ul className="member-list settings-member-list">
        {filteredMembers.map((member) => (
          <li key={member.id}>
            <span className="settings-member-info">
              <span className="settings-avatar">{member.name[0]}</span>
              <span className="settings-member-name">
                <strong>{member.name}</strong>
                <span className="muted text-xs">{member.username}</span>
              </span>
            </span>
            {owner ? (
              <div className="row gap-2 settings-member-actions">
                <select
                  aria-label="项目角色"
                  value={member.role}
                  disabled={edit.isPending}
                  onChange={(event) => edit.mutate({ id: member.id, role: event.target.value })}
                >
                  {roles.map((item) => (
                    <option key={item} value={item}>
                      {roleLabels[item]}
                    </option>
                  ))}
                </select>
                <Button
                  variant="ghost"
                  className="settings-member-remove"
                  title="移除成员"
                  aria-label={`移除 ${member.name}`}
                  disabled={remove.isPending}
                  onClick={async () => {
                    const confirmed = await confirm({
                      title: "移除项目成员？",
                      description: `移除后，${member.name} 将不再拥有本项目的访问权限。`,
                      confirmText: "移除成员",
                      destructive: true,
                    });
                    if (confirmed) remove.mutate(member.id);
                  }}
                >
                  <X size={16} />
                </Button>
              </div>
            ) : (
              <span className="tag">{roleLabels[member.role]}</span>
            )}
          </li>
        ))}
        {!members.isPending && filteredMembers.length === 0 && (
          <li className="settings-member-empty">
            <Search size={20} />
            <span>{members.data?.length ? "没有匹配的成员" : "暂无项目成员"}</span>
            {query && (
              <button type="button" onClick={() => setQuery("")}>
                清除搜索
              </button>
            )}
          </li>
        )}
      </ul>
      {owner && (
        <div className="settings-add-member settings-member-add">
          <label>
            <span className="form-label">添加成员</span>
            <select
              aria-label="添加成员"
              value={memberId}
              disabled={options.isPending}
              onChange={(event) => setMemberId(event.target.value)}
            >
              <option value="">选择租户成员</option>
              {options.data
                ?.filter((item) => !existing.has(item.id))
                .map((item) => (
                  <option key={item.id} value={item.id}>
                    {item.name} · {item.username}
                  </option>
                ))}
            </select>
          </label>
          <label>
            <span className="form-label">项目角色</span>
            <select
              aria-label="新成员角色"
              value={newRole}
              onChange={(event) => setNewRole(event.target.value)}
            >
              {roles.map((item) => (
                <option key={item} value={item}>
                  {roleLabels[item]}
                </option>
              ))}
            </select>
          </label>
          <Button disabled={!memberId || add.isPending} onClick={() => add.mutate()}>
            <UserPlus size={15} />
            {add.isPending ? "添加中…" : "添加成员"}
          </Button>
        </div>
      )}
      <Feedback error={add.error ?? edit.error ?? remove.error ?? options.error} />
    </section>
  );
}

function UpgradePanel({ projectId, role }: { projectId: string; role: string }) {
  const client = useQueryClient();
  const preview = useQuery({
    queryKey: ["project-upgrade", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/upgrade", {
          params: { path: { id: projectId } },
        })
      ).data,
  });
  const apply = useMutation({
    mutationFn: async (version: number) => {
      await api.POST("/api/v1/projects/{id}/upgrade", {
        params: { path: { id: projectId } },
        body: { version },
      });
    },
    onSuccess: async () => {
      await client.invalidateQueries({ queryKey: ["project", projectId] });
      await client.invalidateQueries({ queryKey: ["projects"] });
      await client.invalidateQueries({ queryKey: ["views", projectId] });
      await client.invalidateQueries({ queryKey: ["view", projectId] });
      await client.invalidateQueries({ queryKey: ["project-upgrade", projectId] });
    },
  });
  const data = preview.data;
  const canApply = Boolean(data?.available && data.target_version && data.blockers.length === 0);
  const owner = role === "owner";
  return (
    <section className="project-content settings-panel">
      <Feedback loading={preview.isPending} error={preview.error} />
      {data && (
        <>
          <p className="settings-upgrade-current">
            当前模板版本 v{data.current_version}
            {data.target_version ? `，可升级到 v${data.target_version}` : "，当前没有可升级版本"}
          </p>
          {data.changes.length > 0 && (
            <>
              <h3>字段与视图变化</h3>
              <ul className="text-sm">
                {data.changes.map((change) => (
                  <li key={change.path}>{change.message}</li>
                ))}
              </ul>
            </>
          )}
          {data.blockers.length > 0 && (
            <div className="notice warn">
              <strong>存在数据冲突，需先处理后再升级：</strong>
              <ul className="text-sm">
                {data.blockers.map((blocker) => (
                  <li key={blocker.path}>{blocker.message}</li>
                ))}
              </ul>
            </div>
          )}
          <p className="muted text-sm">
            升级后新流程使用新模板，在途流程保留原定义，同时继续遵守当前授权。
          </p>
          {owner ? (
            data.available && data.target_version ? (
              <div className="row justify-end">
                <Button
                  disabled={!canApply || apply.isPending}
                  onClick={() => {
                    if (data.target_version) apply.mutate(data.target_version);
                  }}
                >
                  <Upload size={15} />
                  {apply.isPending ? "升级中…" : "确认升级"}
                </Button>
              </div>
            ) : null
          ) : (
            <p className="muted text-sm">仅项目所有者可以执行模板升级。</p>
          )}
          <Feedback error={apply.error} />
        </>
      )}
    </section>
  );
}

export function ProjectSettingsPage({ projectId }: { projectId: string }) {
  const pathname = useLocation().pathname;
  const project = useQuery({
    queryKey: ["project", projectId],
    queryFn: async () =>
      (await api.GET("/api/v1/projects/{id}", { params: { path: { id: projectId } } })).data,
  });
  const tab = pathname.endsWith("/settings/members")
    ? "members"
    : pathname.endsWith("/settings/upgrade")
      ? "upgrade"
      : pathname.endsWith("/settings/code")
        ? "code"
        : pathname.endsWith("/settings/workspace")
          ? "workspace"
          : "general";
  const detail: Models["ProjectDetail"] | undefined = project.data;
  return (
    <div className="settings-page">
      <Feedback error={project.error} loading={project.isPending} />
      {detail && (
        <div className="settings-layout">
          <nav aria-label="设置导航" className="settings-nav">
            <div className="nav-group">
              <p className="settings-nav-label">项目</p>
              <div className="nav-item">
                <NavLink to={`/projects/${projectId}/settings`} end title="基本信息">
                  <Info size={17} />
                  <span>基本信息</span>
                </NavLink>
              </div>
              <div className="nav-item">
                <NavLink to={`/projects/${projectId}/settings/members`} end title="成员管理">
                  <UsersRound size={17} />
                  <span>成员管理</span>
                </NavLink>
              </div>
            </div>
            <div className="nav-group">
              <p className="settings-nav-label">流程与模板</p>
              <div className="nav-item">
                <NavLink to={`/projects/${projectId}/settings/upgrade`} end title="模板升级">
                  <Upload size={17} />
                  <span>模板升级</span>
                </NavLink>
              </div>
            </div>
            <div className="nav-group">
              <p className="settings-nav-label">开发与运行</p>
              <div className="nav-item">
                <NavLink to={`/projects/${projectId}/settings/code`} end title="代码库">
                  <GitBranch size={17} />
                  <span>代码库</span>
                </NavLink>
              </div>
              <div className="nav-item">
                <NavLink to={`/projects/${projectId}/settings/workspace`} end title="工作空间">
                  <FolderOpen size={17} />
                  <span>工作空间</span>
                </NavLink>
              </div>
            </div>
          </nav>
          <div className="settings-content">
            {tab === "general" && <BasicInfoPanel projectId={projectId} project={detail} />}
            {tab === "members" && <MembersPanel projectId={projectId} role={detail.role} />}
            {tab === "upgrade" && <UpgradePanel projectId={projectId} role={detail.role} />}
            {tab === "code" && <ProjectCodePanel projectId={projectId} role={detail.role} />}
            {tab === "workspace" && <ProjectWorkspaceSettings projectId={projectId} role={detail.role} />}
          </div>
        </div>
      )}
    </div>
  );
}
