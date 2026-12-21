import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowRight,
  ArrowUpRight,
  BookOpen,
  Bot,
  Boxes,
  Check,
  ChevronDown,
  CircleAlert,
  FilePenLine,
  GitFork,
  History,
  ListChecks,
  MessageSquareText,
  Pause,
  Play,
  Search,
  ShieldCheck,
  Workflow,
} from "lucide-react";
import { useState } from "react";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "../components/ui/dialog";
import { api, type Models } from "../lib/api";
import orbit from "./project-agent-orbit.svg";

type Binding = Models["BindingView"];
type Role = Models["ProjectAgentRoleView"];

const purposes = [
  { key: "chat", label: "对话", hint: "解答项目相关问题", Icon: MessageSquareText },
  { key: "delegation", label: "人工委托", hint: "处理成员委托的任务", Icon: ListChecks },
  { key: "workflow", label: "流程执行", hint: "执行指定节点的工作", Icon: Workflow },
  { key: "field_edit", label: "字段编辑", hint: "协助填写记录字段", Icon: FilePenLine },
];

const statusText: Record<string, string> = {
  active: "已启用",
  paused: "已暂停",
  revoked: "已撤销",
};

function Guide({ primary }: { primary: boolean }) {
  return (
    <Dialog>
      <DialogTrigger asChild>
        <Button type="button" variant={primary ? "default" : "outline"}>
          <BookOpen size={16} /> 接入指南
        </Button>
      </DialogTrigger>
      <DialogContent className="pa-guide">
        <DialogHeader>
          <DialogTitle>项目智能体接入指南</DialogTitle>
          <DialogDescription>项目负责人或租户管理员可以为项目授权智能体。</DialogDescription>
        </DialogHeader>
        <ol>
          <li>
            <strong>确认智能体版本</strong>
            <p>在「智能体定义」中确认智能体已发布，并检查该版本声明的能力。</p>
          </li>
          <li>
            <strong>授予项目使用权限</strong>
            <p>
              通过项目授权接口指定生效版本和使用场景，选择哪些成员可以调用智能体、智能体可以访问哪些资源。授权后，智能体会出现在本页。
            </p>
          </li>
          <li>
            <strong>核对可用能力</strong>
            <p>
              展开智能体查看当前可用的能力。如果需要执行流程，还要为模板声明的职责分配满足条件的智能体。
            </p>
          </li>
        </ol>
      </DialogContent>
    </Dialog>
  );
}

function AgentLinks({ definitions }: { definitions: boolean }) {
  return (
    <div className="pa-actions">
      {definitions && (
        <Button asChild>
          <Link to="/agents/definitions">
            <Boxes size={16} /> 查看智能体定义 <ArrowRight size={15} />
          </Link>
        </Button>
      )}
      <Guide primary={!definitions} />
    </div>
  );
}

function Welcome({ definitions }: { definitions: boolean }) {
  return (
    <>
      <div className="pa-welcome">
        <img src={orbit} alt="" width="560" height="310" />
        <div className="pa-intro">
          <h3>还没有加入项目智能体</h3>
          <p>项目负责人可以授权智能体参与协作，指定生效版本、使用场景和可访问的资源。</p>
          <AgentLinks definitions={definitions} />
        </div>
      </div>
      <ul className="pa-purposes" aria-label="支持的使用场景">
        {purposes.map(({ key, label, hint, Icon }) => (
          <li key={key}>
            <span className="pa-icon" data-purpose={key}>
              <Icon size={20} />
            </span>
            <div>
              <strong>{label}</strong>
              <p>{hint}</p>
            </div>
          </li>
        ))}
      </ul>
    </>
  );
}

function Blockers({ items }: { items: Models["AccessBlocker"][] }) {
  if (!items.length) return null;
  return (
    <ul className="pa-blockers" aria-label="阻塞原因">
      {items.map((item) => (
        <li key={`${item.code}-${item.capability}-${item.resource_slot}-${item.message}`}>
          <CircleAlert size={15} />
          <div>
            {item.message}
            {item.remedy && <p>{item.remedy}</p>}
            <small>{[item.code, item.capability, item.resource_slot].filter(Boolean).join(" · ")}</small>
          </div>
        </li>
      ))}
    </ul>
  );
}

function Capabilities({ items }: { items: string[] }) {
  return items.length ? (
    <div className="pa-tags">
      {items.map((name) => (
        <code key={name}>{name}</code>
      ))}
    </div>
  ) : (
    <span>无</span>
  );
}

function AgentRow({
  view,
  projectId,
  canManage,
}: {
  view: Binding;
  projectId: string;
  canManage: boolean;
}) {
  const client = useQueryClient();
  const change = useMutation({
    mutationFn: async (status: "paused" | "active") => {
      await api.PUT("/api/v1/projects/{project}/agent-bindings/{agent}", {
        params: { path: { project: projectId, agent: view.agent_id } },
        body: { expected_lock_version: view.lock_version, status },
      });
    },
    onSuccess: () =>
      Promise.all([
        client.invalidateQueries({ queryKey: ["project-agent-bindings", projectId] }),
        client.invalidateQueries({ queryKey: ["project-agent-roles", projectId] }),
        client.invalidateQueries({ queryKey: ["agent-binding-options", "project", projectId] }),
      ]),
  });
  return (
    <details className="pa-agent">
      <summary>
        <span className="pa-icon">
          <Bot size={21} />
        </span>
        <span className="pa-identity">
          <strong>{view.agent_name}</strong>
          <small>
            {view.agent_version == null ? "未指定版本" : `v${view.agent_version}`} ·{" "}
            {view.agent_id.slice(0, 8)}
          </small>
        </span>
        <span className="pa-scenes">
          {view.purposes.map((key) => (
            <span key={key}>{purposes.find((item) => item.key === key)?.label ?? key}</span>
          ))}
          {!view.purposes.length && "未指定场景"}
        </span>
        <span className="pa-readiness">
          <span className="pa-status" data-state={view.status}>
            {statusText[view.status] ?? view.status}
          </span>
          {view.blockers.length > 0 ? (
            <small className="pa-warning">{view.blockers.length} 项阻塞</small>
          ) : (
            <small>{view.runnable ? `${view.effective.length} 项能力可用` : "当前不可执行"}</small>
          )}
        </span>
        <ChevronDown className="pa-arrow" size={16} />
      </summary>
      <div className="pa-inspect">
        {view.agent_description && <p>{view.agent_description}</p>}
        <dl>
          <dt>生效版本</dt>
          <dd>
            {view.agent_version == null ? "未指定版本" : `v${view.agent_version}`} · 授权修订{" "}
            {view.current_revision} · 锁版本 {view.lock_version}
          </dd>
          <dt>声明能力</dt>
          <dd>
            <Capabilities items={view.capabilities} />
          </dd>
          <dt>当前可用</dt>
          <dd>
            <Capabilities items={view.effective} />
          </dd>
        </dl>
        <Blockers items={view.blockers} />
        {canManage && (view.status === "active" || view.status === "paused") && (
          <div className="pa-manage">
            <Feedback error={change.error} />
            <Button
              type="button"
              disabled={change.isPending}
              variant="outline"
              onClick={() => change.mutate(view.status === "active" ? "paused" : "active")}
            >
              {view.status === "active" ? (
                <>
                  <Pause size={14} />
                  暂停新工作
                </>
              ) : (
                <>
                  <Play size={14} />
                  恢复
                </>
              )}
            </Button>
          </div>
        )}
      </div>
    </details>
  );
}

function Roster({
  items,
  projectId,
  canManage,
}: {
  items: Binding[];
  projectId: string;
  canManage: boolean;
}) {
  const [search, setSearch] = useState("");
  const [status, setStatus] = useState("");
  const visible = items.filter(
    (item) =>
      (!status || item.status === status) &&
      `${item.agent_name} ${item.agent_id}`.toLowerCase().includes(search.trim().toLowerCase()),
  );
  return (
    <>
      <div className="pa-filters">
        <label>
          <Search size={15} />
          <input
            type="search"
            placeholder="搜索智能体名称或 ID"
            aria-label="搜索智能体"
            value={search}
            onChange={(event) => setSearch(event.target.value)}
          />
        </label>
        <select value={status} aria-label="授权状态" onChange={(event) => setStatus(event.target.value)}>
          <option value="">全部状态</option>
          {Object.entries(statusText).map(([key, label]) => (
            <option key={key} value={key}>
              {label}
            </option>
          ))}
        </select>
      </div>
      {visible.map((view) => (
        <AgentRow key={view.id} view={view} projectId={projectId} canManage={canManage} />
      ))}
      {!visible.length && <p className="pa-no-match">没有符合条件的智能体</p>}
    </>
  );
}

function RoleRow({ role }: { role: Role }) {
  return (
    <details className="pa-role">
      <summary>
        <span className="pa-icon">
          <GitFork size={18} />
        </span>
        <span className="pa-identity">
          <strong>{role.name}</strong>
          <small>{role.role_key}</small>
        </span>
        <span className="pa-assignment">
          {role.assignment
            ? `${role.assignment.agent_name} · v${role.assignment.agent_version ?? "—"} · 授权修订 ${role.assignment.binding_revision}`
            : "未分配"}
        </span>
        <span className="pa-readiness">
          <span>{role.candidates.length} 个候选</span>
          {role.blockers.length > 0 && (
            <small className="pa-warning">{role.blockers.length} 项阻塞</small>
          )}
        </span>
        <ChevronDown className="pa-arrow" size={16} />
      </summary>
      <div className="pa-inspect">
        {role.description && <p>{role.description}</p>}
        <dl>
          <dt>必需能力</dt>
          <dd>
            <Capabilities items={role.required_capabilities} />
          </dd>
          <dt>引用节点</dt>
          <dd>
            {role.nodes.length
              ? role.nodes.map((node) => (
                  <div key={`${node.flow_key}-${node.node_key}`}>
                    {node.flow_name} / {node.node_name}
                  </div>
                ))
              : "无"}
          </dd>
          <dt>候选智能体</dt>
          <dd>
            {role.candidates.length
              ? role.candidates.map((candidate) => (
                  <div key={candidate.binding_id} className="pa-candidate">
                    {candidate.agent_name}
                    {candidate.runnable ? (
                      <span>
                        <Check size={14} />
                        可执行
                      </span>
                    ) : (
                      <span className="pa-warning">
                        {candidate.missing.length
                          ? `缺少 ${candidate.missing.join("、")}`
                          : "暂不可执行"}
                      </span>
                    )}
                    <Blockers items={candidate.blockers} />
                  </div>
                ))
              : "无"}
          </dd>
        </dl>
        <Blockers items={role.blockers} />
      </div>
    </details>
  );
}

export function ProjectAgentsPage({
  projectId,
  me,
  project,
}: {
  projectId: string;
  me: Models["Profile"];
  project?: Models["ProjectDetail"];
}) {
  const bindings = useQuery({
    queryKey: ["project-agent-bindings", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{project}/agent-bindings", {
          params: { path: { project: projectId } },
        })
      ).data,
  });
  const roles = useQuery({
    queryKey: ["project-agent-roles", projectId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects/{project}/agent-roles", {
          params: { path: { project: projectId } },
        })
      ).data,
  });
  const definitions = me.permissions.includes("definitions");
  const empty = bindings.data?.length === 0;
  return (
    <div className="pa-page">
      <div className="pa-top">
        <div>
          <h1>项目智能体</h1>
          <p>查看智能体的授权状态、可用能力和流程分工。</p>
        </div>
        <div className="pa-actions">
          {me.permissions.includes("assistants") && (
            <Button variant="outline" asChild>
              <Link to="/assistants">
                <MessageSquareText size={16} /> 我的助手
              </Link>
            </Button>
          )}
          {me.permissions.includes("agent-runs") && (
            <Button variant="outline" asChild>
              <Link to={`/agent-runs?project_id=${projectId}`}>
                <History size={16} /> 运行记录 <ArrowUpRight size={14} />
              </Link>
            </Button>
          )}
        </div>
      </div>
      <section className={empty ? "pa-panel pa-start" : "pa-panel"}>
        <div className="pa-section-head">
          <h2>
            <Bot size={19} /> 可用智能体 {bindings.data && <span>{bindings.data.length}</span>}
          </h2>
          {bindings.data && !empty && <AgentLinks definitions={definitions} />}
        </div>
        <Feedback error={bindings.error} loading={bindings.isPending} />
        {empty && <Welcome definitions={definitions} />}
        {bindings.data && !empty && (
          <Roster
            items={bindings.data}
            projectId={projectId}
            canManage={me.admin || project?.role === "owner"}
          />
        )}
      </section>
      <section className="pa-panel">
        <div className="pa-section-head">
          <h2>
            <Workflow size={19} /> 流程职责 {roles.data && <span>{roles.data.roles.length}</span>}
          </h2>
          {roles.data && (
            <span className="pa-template">
              <ShieldCheck size={15} /> {project?.template_name || "项目模板"} · v
              {roles.data.template_version}
            </span>
          )}
        </div>
        <Feedback error={roles.error} loading={roles.isPending} />
        {roles.data?.roles.length === 0 && (
          <div className="pa-no-roles">
            <div className="pa-flow" aria-hidden="true">
              <span>
                <Boxes size={18} />
              </span>
              <span>
                <GitFork size={19} />
              </span>
              <span>
                <Bot size={20} />
              </span>
            </div>
            <div>
              <h3>当前模板没有声明智能体职责</h3>
              <p>模板声明职责后，这里会显示引用节点、所需能力、当前执行者和候选智能体。</p>
            </div>
          </div>
        )}
        {roles.data?.roles.map((role) => (
          <RoleRow key={role.role_key} role={role} />
        ))}
      </section>
    </div>
  );
}
