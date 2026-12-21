import { useQueries, useQuery } from "@tanstack/react-query";
import { Bot } from "lucide-react";
import { useState } from "react";
import { useNavigate } from "react-router-dom";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import type { Props } from "./members";

type Binding = Models["BindingView"];

function blockerText(blockers: Models["AccessBlocker"][]) {
  return blockers.map((blocker) => blocker.message).join("；");
}

export function Assistants({ me: _me }: Props) {
  const navigate = useNavigate();
  const [error, setError] = useState<Error | null>(null);
  const [starting, setStarting] = useState<string | null>(null);
  const personal = useQuery({
    queryKey: ["assistants", "personal"],
    queryFn: async () =>
      (
        await api.GET("/api/v1/me/agent-bindings", {
          params: { query: { purpose: "chat" } },
        })
      ).data ?? [],
  });
  const projects = useQuery({
    queryKey: ["assistants", "projects"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data ?? [],
  });
  const projectQueries = useQueries({
    queries: (projects.data ?? []).slice(0, 20).map((project) => ({
      queryKey: ["assistants", "project", project.id],
      queryFn: async () =>
        (
          await api.GET("/api/v1/projects/{project}/agent-bindings", {
            params: { path: { project: project.id }, query: { purpose: "chat" } },
          })
        ).data ?? [],
    })),
  });
  const projectBindings: { project: string; binding: Binding }[] = [];
  projectQueries.forEach((query, index) => {
    const project = projects.data?.[index];
    if (!project) return;
    for (const binding of query.data ?? []) projectBindings.push({ project: project.name, binding });
  });
  const loading =
    personal.isPending ||
    projects.isPending ||
    projectQueries.some((query) => query.isPending && query.data === undefined);

  async function start(binding: Binding) {
    setError(null);
    setStarting(binding.id);
    try {
      const resolved = await api.POST("/api/v1/agent-workspaces/resolve", {
        body: { input: "default" },
      });
      const workspace = resolved.data?.workspace;
      if (!workspace) throw new Error("无法解析默认工作空间");
      const created = await api.POST("/api/v1/agent-workspaces/{ws}/sessions", {
        params: { path: { ws: workspace.id } },
        body: { title: binding.agent_name, binding_id: binding.id },
      });
      const session = created.data;
      if (!session) throw new Error("无法创建会话");
      navigate(`/agent-workspaces/${workspace.id}/${session.id}`);
    } catch (failure) {
      setError(failure instanceof Error ? failure : new Error("无法开始对话"));
    } finally {
      setStarting(null);
    }
  }

  function row(binding: Binding, scope: string) {
    return (
      <tr key={`${scope}-${binding.id}`}>
        <td>
          <Bot size={15} /> {binding.agent_name}
          {binding.agent_origin === "preset" ? <span className="tag">预置</span> : null}
          <div className="muted text-xs">{binding.agent_description}</div>
        </td>
        <td>{scope}</td>
        <td>v{binding.agent_version ?? "—"}</td>
        <td>{binding.capabilities.length ? binding.capabilities.join("、") : "—"}</td>
        <td>
          {binding.runnable ? (
            "可用"
          ) : (
            <span title={blockerText(binding.blockers)}>
              不可用：{blockerText(binding.blockers) || "授权未就绪"}
            </span>
          )}
        </td>
        <td>
          <Button
            type="button"
            disabled={!binding.runnable || starting === binding.id}
            onClick={() => void start(binding)}
          >
            {starting === binding.id ? "正在打开…" : "开始对话"}
          </Button>
        </td>
      </tr>
    );
  }

  return (
    <div className="stack">
      <div>
        <h1>我的助手</h1>
        <p className="muted text-sm">
          这里只展示你本人被授予使用的智能体：个人助手与你可以进入的项目助手。
          开始对话会复用统一会话与智能体身份，对话结果与运行记录都可追溯。
        </p>
      </div>
      <Feedback error={personal.error ?? projects.error ?? error} loading={loading} />
      <h2>个人助手（{personal.data?.length ?? 0}）</h2>
      {personal.data && personal.data.length === 0 && (
        <p className="empty">还没有个人助手。请联系租户管理员把你的智能体加入个人范围。</p>
      )}
      {personal.data && personal.data.length > 0 && (
        <table>
          <thead>
            <tr>
              <th>智能体</th>
              <th>范围</th>
              <th>版本</th>
              <th>能力</th>
              <th>状态</th>
              <th />
            </tr>
          </thead>
          <tbody>{personal.data.map((binding) => row(binding, "个人"))}</tbody>
        </table>
      )}
      <h2>项目助手（{projectBindings.length}）</h2>
      {projects.data && projects.data.length === 0 && (
        <p className="empty">你还没有可进入的项目。</p>
      )}
      {projectBindings.length === 0 && (projects.data?.length ?? 0) > 0 && (
        <p className="empty">你的项目里还没有为你开放的对话授权。</p>
      )}
      {projectBindings.length > 0 && (
        <table>
          <thead>
            <tr>
              <th>智能体</th>
              <th>范围</th>
              <th>版本</th>
              <th>能力</th>
              <th>状态</th>
              <th />
            </tr>
          </thead>
          <tbody>
            {projectBindings.map(({ project, binding }) => row(binding, `项目 · ${project}`))}
          </tbody>
        </table>
      )}
    </div>
  );
}
