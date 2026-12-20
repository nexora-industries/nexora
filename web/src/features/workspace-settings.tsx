import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, Plus, Trash2, UserPlus } from "lucide-react";
import { useEffect, useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";

function AgentSettingsCard({
  agent,
  projectId,
  members,
  onChanged,
  onError,
}: {
  agent: Models["ProjectAgentWorkspaceView"];
  projectId: string;
  members: { id: string; name: string; username: string; role: string }[];
  onChanged: () => Promise<void>;
  onError: (error: Error | null) => void;
}) {
  const [memberId, setMemberId] = useState("");
  const [access, setAccess] = useState("view");
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (!memberId && members[0]) setMemberId(members[0].id);
  }, [memberId, members]);
  const existing = new Set(agent.grants.map((grant) => grant.membership_id));
  const candidates = members.filter((member) => !existing.has(member.id));

  async function run(action: () => Promise<unknown>) {
    setBusy(true);
    onError(null);
    try {
      await action();
      await onChanged();
    } catch (cause) {
      onError(cause as Error);
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="wm-settings-agent">
      <div className="row justify-between">
        <div>
          <strong>{agent.name}</strong>
          {!agent.active && <span className="tag ml-2">已停用</span>}
          {!agent.enabled && <span className="tag ml-2">未加入项目</span>}
          <p className="muted text-xs">
            {agent.enabled
              ? "独立目录只对智能体自身和下列明确授权成员开放。项目负责人和租户管理员不会自动获得读取权。"
              : "智能体尚未加入本项目；加入后才能为它的独立目录授权。"}
          </p>
        </div>
        <div className="row gap-2">
          <Bot size={18} />
          {agent.enabled ? (
            <Button
              variant="outline"
              disabled={busy}
              onClick={() =>
                void run(() =>
                  api.DELETE("/api/v1/projects/{id}/workspace/agents/{agent}", {
                    params: { path: { id: projectId, agent: agent.agent_id } },
                  }),
                )
              }
            >
              停用
            </Button>
          ) : (
            <Button
              variant="outline"
              disabled={busy}
              onClick={() =>
                void run(() =>
                  api.POST("/api/v1/projects/{id}/workspace/agents", {
                    params: { path: { id: projectId } },
                    body: { agent_id: agent.agent_id },
                  }),
                )
              }
            >
              启用
            </Button>
          )}
        </div>
      </div>
      {agent.enabled && (
        <>
          {agent.grants.length === 0 ? (
            <p className="muted text-sm">暂无查看人或管理人。</p>
          ) : (
            <ul className="wm-grant-list">
              {agent.grants.map((grant) => (
                <li key={grant.id}>
                  <span>
                    {grant.name} ({grant.username}) ·{" "}
                    {grant.access === "manage" ? "管理人（可整理、编辑和恢复）" : "查看人（仅浏览、下载）"}
                  </span>
                  <button
                    type="button"
                    aria-label={`撤销 ${grant.name} 的授权`}
                    disabled={busy}
                    onClick={() =>
                      void run(() =>
                        api.DELETE(
                          "/api/v1/projects/{id}/workspace/agents/{agent}/grants/{member}",
                          {
                            params: {
                              path: {
                                id: projectId,
                                agent: agent.agent_id,
                                member: grant.membership_id,
                              },
                            },
                          },
                        ),
                      )
                    }
                  >
                    <Trash2 size={14} /> 撤销
                  </button>
                </li>
              ))}
            </ul>
          )}
          <div className="wm-grant-form">
            <select
              aria-label={`${agent.name} 授权成员`}
              value={memberId}
              onChange={(event) => setMemberId(event.target.value)}
            >
              {candidates.length === 0 && <option value="">没有更多项目成员</option>}
              {candidates.map((member) => (
                <option key={member.id} value={member.id}>
                  {member.name} · {member.username}
                </option>
              ))}
            </select>
            <select
              aria-label={`${agent.name} 授权级别`}
              value={access}
              onChange={(event) => setAccess(event.target.value)}
            >
              <option value="view">查看人</option>
              <option value="manage">管理人</option>
            </select>
            <Button
              type="button"
              variant="outline"
              disabled={busy || !memberId}
              onClick={() =>
                void run(() =>
                  api.PUT("/api/v1/projects/{id}/workspace/agents/{agent}/grants", {
                    params: { path: { id: projectId, agent: agent.agent_id } },
                    body: { membership_id: memberId, access },
                  }),
                )
              }
            >
              <UserPlus size={14} /> 授权
            </Button>
          </div>
        </>
      )}
    </div>
  );
}

export function ProjectWorkspaceSettings({
  projectId,
  role,
}: {
  projectId: string;
  role: string;
}) {
  const client = useQueryClient();
  const [selected, setSelected] = useState("");
  const [error, setError] = useState<Error | null>(null);
  const [busy, setBusy] = useState(false);
  const owner = role === "owner";
  const settings = useQuery({
    queryKey: ["workspace-settings", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/workspace/agents", {
          params: { path: { id: projectId } },
        })
      ).data,
    enabled: owner,
  });
  const members = useQuery({
    queryKey: ["workspace-settings-members", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{id}/members", {
          params: { path: { id: projectId } },
        })
      ).data ?? [],
    enabled: owner,
  });
  useEffect(() => {
    if (selected || !settings.data?.available.length) return;
    setSelected(settings.data.available[0].id);
  }, [selected, settings.data]);
  async function refresh() {
    setError(null);
    await Promise.all([
      client.invalidateQueries({ queryKey: ["workspace-settings", projectId] }),
      client.invalidateQueries({ queryKey: ["workspace", projectId] }),
    ]);
  }
  async function enable() {
    if (!selected) return;
    setBusy(true);
    setError(null);
    try {
      await api.POST("/api/v1/projects/{id}/workspace/agents", {
        params: { path: { id: projectId } },
        body: { agent_id: selected },
      });
      setSelected("");
      await refresh();
    } catch (cause) {
      setError(cause as Error);
    } finally {
      setBusy(false);
    }
  }
  if (!owner) {
    return (
      <section className="project-content settings-panel">
        <div className="notice">
          <strong>工作空间授权</strong>
          <p>仅项目负责人可以为独立智能体目录指定查看人或管理人。</p>
        </div>
      </section>
    );
  }
  const data = settings.data;
  return (
    <section className="project-content settings-panel">
      <div className="wm-settings-intro">
        <h3>独立智能体目录</h3>
        <p className="muted text-sm">
          每个独立智能体在项目中拥有自己的目录。项目负责人可为它指定查看人或管理人；授权只适用于该智能体在本项目的目录。
          挂靠用户的智能体共用该用户的「我的工作空间」，由用户自己在工作空间中的「共用智能体」里授权。
        </p>
      </div>
      <Feedback error={error ?? settings.error ?? members.error} loading={settings.isPending} />
      {data && (
        <>
          <div className="wm-enable-agent">
            <label>
              <span className="form-label">加入一个独立智能体</span>
              <select value={selected} onChange={(event) => setSelected(event.target.value)}>
                {data.available.length === 0 && <option value="">没有可加入的独立智能体</option>}
                {data.available.map((agent) => (
                  <option key={agent.id} value={agent.id}>
                    {agent.name}
                  </option>
                ))}
              </select>
            </label>
            <Button disabled={!selected || busy} onClick={() => void enable()}>
              <Plus size={15} /> 加入项目
            </Button>
          </div>
          {data.agents.length === 0 ? (
            <p className="muted text-sm">还没有独立智能体加入本项目。</p>
          ) : (
            <div className="wm-settings-agents">
              {data.agents.map((agent) => (
                <AgentSettingsCard
                  key={agent.agent_id}
                  agent={agent}
                  projectId={projectId}
                  members={members.data ?? []}
                  onChanged={refresh}
                  onError={setError}
                />
              ))}
            </div>
          )}
        </>
      )}
      <p className="muted text-xs">
        智能体在项目中首次执行任务时也会自动加入项目；管理员停用后将立即撤销它对项目目录的访问。
      </p>
    </section>
  );
}
