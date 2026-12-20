import { useQuery } from "@tanstack/react-query";
import { Bot, Building2, Plus } from "lucide-react";
import { useState } from "react";
import { labels } from "../app/nav";
import { Badge, Feedback, field, Modal, RecordFilters, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models, useOptions, useSave } from "../lib/api";
import { taskStatusLabels } from "../lib/fields";
import { AgentSessionPanel } from "./agent-workspaces";
import "./members.css";

export type Props = { me: Models["Profile"] };
export function Permissions({ items }: { items: string[] }) {
  return (
    <div className="flex flex-wrap gap-2">
      {items.length
        ? items.map((k) => (
            <span className="tag" key={k}>
              {labels[k] ?? k}
            </span>
          ))
        : "暂无权限"}
    </div>
  );
}
function account(d: FormData) {
  return {
    name: field(d, "name"),
    username: field(d, "username"),
    password: field(d, "password") || null,
  };
}
function AccountFields() {
  const [existing, set] = useState(false);
  return (
    <>
      <label>
        账号来源
        <select onChange={(e) => set(e.target.value === "existing")}>
          <option value="new">创建新账号</option>
          <option value="existing">关联已有账号</option>
        </select>
      </label>
      <label>
        账号
        <input required name="username" autoComplete="off" placeholder="输入账号" />
      </label>
      <label>
        成员姓名
        <input required name="name" maxLength={60} />
      </label>
      {!existing && (
        <label>
          初始密码
          <input
            required
            type="password"
            autoComplete="new-password"
            name="password"
            minLength={10}
            placeholder="10–72 字节"
          />
        </label>
      )}
    </>
  );
}
export function Tenants({ me }: Props) {
  const list = useQuery({
    queryKey: ["tenants"],
    queryFn: async () => (await api.GET("/api/v1/tenants")).data,
  });
  const [modal, set] = useState<"add" | Models["Tenant"]>();
  const save = useSave(() => set(undefined), ["tenants"], ["users"]);
  const can = me.permissions.includes("tenants.manage");
  const [search, setSearch] = useState("");
  const [state, setState] = useState("all");
  const [agentOpen, setAgentOpen] = useState(false);
  const [agentSessionId, setAgentSessionId] = useState<string>();
  const defaultWorkspace = useQuery({
    queryKey: ["agent-workspace-default", me.membership_id],
    enabled: agentOpen,
    staleTime: Infinity,
    queryFn: async () => {
      const result = (
        await api.POST("/api/v1/agent-workspaces/resolve", {
          body: { input: "default" },
        })
      ).data;
      if (!result?.workspace) throw new Error("默认工作空间解析结果无效");
      return result.workspace;
    },
  });
  const rows = list.data?.filter(
    (t) =>
      (state === "all" || t.active === (state === "enabled")) &&
      `${t.name} ${t.code}`.toLowerCase().includes(search.trim().toLowerCase()),
  );
  function open(m: NonNullable<typeof modal>) {
    save.reset();
    set(m);
  }
  return (
    <div className={`tenants-page${agentOpen ? " agent-open" : ""}`}>
      <div className="tenants-content">
        <div className="record-tools">
          <RecordFilters
            subject="租户"
            placeholder="搜索租户名称或标识"
            search={search}
            onSearch={setSearch}
            filter={state}
            onFilter={setState}
            count={rows?.length}
          />
          <div className="tenant-tools-actions">
            {can && (
              <Button onClick={() => open("add")}>
                <Plus size={16} />
                新增租户
              </Button>
            )}
            <Button
              variant="outline"
              aria-expanded={agentOpen}
              aria-controls="tenant-agent-panel"
              onClick={() => setAgentOpen((value) => !value)}
            >
              <Bot size={16} />
              {agentOpen ? "收起智能体" : "显示智能体"}
            </Button>
          </div>
        </div>
        <Feedback error={list.error} loading={list.isPending} />
        <Table kind="tenants" heads={["租户名称", "租户标识", "状态", "操作"]} empty={rows?.length === 0}>
          {rows?.map((t) => (
            <tr key={t.id}>
              <td>
                <span className="record-icon">
                  <Building2 size={17} />
                </span>
                {t.name} {t.id === me.tenant_id && <span className="tag">当前</span>}
              </td>
              <td>{t.code}</td>
              <td>
                <Badge active={t.active} />
              </td>
              <td>
                {can && !t.platform ? (
                  <Button variant={t.active ? "danger" : "link"} onClick={() => open(t)}>
                    {t.active ? "停用" : "启用"}
                  </Button>
                ) : (
                  "—"
                )}
              </td>
            </tr>
          ))}
        </Table>
      </div>
      {agentOpen && defaultWorkspace.data ? (
        <AgentSessionPanel
          key={defaultWorkspace.data.id}
          workspaceId={defaultWorkspace.data.id}
          sessionId={agentSessionId}
          onClose={() => setAgentOpen(false)}
          onSessionCreated={setAgentSessionId}
        />
      ) : null}
      {agentOpen && !defaultWorkspace.data ? (
        <aside id="tenant-agent-panel" className="agent-session-panel aw-page" aria-label="智能体会话">
          <Feedback error={defaultWorkspace.error} loading={defaultWorkspace.isPending} />
          {defaultWorkspace.isError ? (
            <Button variant="outline" onClick={() => void defaultWorkspace.refetch()}>
              重新解析默认工作空间
            </Button>
          ) : null}
        </aside>
      ) : null}
      {modal === "add" ? (
        <Modal
          title="新增租户"
          close={() => set(undefined)}
          busy={save.isPending}
          error={save.error}
          onSave={(d) =>
            save.mutate(() =>
              api.POST("/api/v1/tenants", {
                body: {
                  code: field(d, "code"),
                  name: field(d, "tenantName"),
                  administrator: account(d),
                },
              }),
            )
          }
        >
          <label>
            租户名称
            <input required name="tenantName" maxLength={60} />
          </label>
          <label>
            租户标识
            <input
              required
              name="code"
              pattern="[a-z][a-z0-9_\-]{1,39}"
              placeholder="小写字母开头，2–40 位"
            />
          </label>
          <h3 className="border-t divider pt-4 font-semibold">指派租户管理员</h3>
          <AccountFields />
        </Modal>
      ) : (
        modal && (
          <Modal
            title={modal.active ? "停用租户" : "启用租户"}
            close={() => set(undefined)}
            busy={save.isPending}
            error={save.error}
            onSave={() =>
              save.mutate(() =>
                api.PATCH("/api/v1/tenants/{id}", {
                  params: { path: { id: modal.id } },
                  body: { active: !modal.active },
                }),
              )
            }
          >
            <p>
              确定{modal.active ? "停用" : "启用"}「{modal.name}」？
              {modal.active && "该租户的所有会话将立即失效。"}
            </p>
          </Modal>
        )
      )}
    </div>
  );
}

type Member = Models["Member"];
type Editor = { mode: "edit" | "assign" | "preview" | "cost"; user: Member };
export function useMembers() {
  return useQuery({
    queryKey: ["users"],
    queryFn: async () => (await api.GET("/api/v1/users")).data,
  });
}
export function Users({ me }: Props) {
  const list = useMembers();
  const [modal, set] = useState<"add" | Editor>();
  const [search, filter] = useState("");
  const [state, setState] = useState("all");
  const save = useSave(() => set(undefined), ["tenants"], ["users"]);
  const can = me.permissions.includes("users.manage");
  const assign = me.permissions.includes("users.assign");
  const options = useOptions(modal !== undefined && modal !== "add" && modal.mode === "assign");
  const editMember =
    modal !== undefined && modal !== "add" && modal.mode === "edit" ? modal.user : null;
  const handover = useQuery({
    queryKey: ["handover", editMember?.id],
    queryFn: async () =>
      (
        await api.GET("/api/v1/memberships/{id}/handover", {
          params: { path: { id: editMember?.id ?? "" } },
        })
      ).data,
    enabled: editMember !== null,
  });
  const rows = list.data?.filter(
    (u) =>
      (state === "all" || u.active === (state === "enabled")) &&
      (u.name + u.username).toLowerCase().includes(search.trim().toLowerCase()),
  );
  function open(m: "add" | Editor) {
    save.reset();
    set(m);
  }
  function submit(d: FormData) {
    if (!modal) return;
    if (modal === "add") return save.mutate(() => api.POST("/api/v1/users", { body: account(d) }));
    const params = { path: { id: modal.user.id } };
    if (modal.mode === "cost") {
      const priceText = field(d, "labor_cost_price");
      if (priceText === "") {
        return save.mutate(async () => {
          throw new Error("请填写人工成本单价");
        });
      }
      return save.mutate(() =>
        api.PUT("/api/v1/memberships/{id}/labor-cost", {
          params,
          body: {
            price: Number(priceText),
            currency: field(d, "labor_cost_currency") || "CNY",
            unit: field(d, "labor_cost_unit") || "小时",
            effective_from: field(d, "labor_cost_effective_from")
              ? new Date(field(d, "labor_cost_effective_from")).toISOString()
              : null,
          },
        }),
      );
    }
    if (modal.mode === "assign")
      return save.mutate(() =>
        api.PUT("/api/v1/memberships/{id}/roles", {
          params,
          body: { role_ids: d.getAll("roles").map(String) },
        }),
      );
    const active = field(d, "active") === "yes";
    const projects = editMember && !active ? (handover.data?.projects ?? []) : [];
    if (projects.some((project) => !field(d, `handover_${project.project_id}`))) {
      return save.mutate(async () => {
        throw new Error("请为待移交任务选择新负责人");
      });
    }
    save.mutate(async () => {
      if (projects.length) {
        await api.POST("/api/v1/memberships/{id}/handover", {
          params,
          body: {
            assignments: projects.map((project) => ({
              project_id: project.project_id,
              membership_id: field(d, `handover_${project.project_id}`),
            })),
          },
        });
      }
      return api.PATCH("/api/v1/memberships/{id}", {
        params,
        body: { name: field(d, "name"), active },
      });
    });
  }
  return (
    <>
      <div className="record-tools">
        <RecordFilters
          subject="成员"
          placeholder="搜索姓名或账号"
          search={search}
          onSearch={filter}
          filter={state}
          onFilter={setState}
          count={rows?.length}
        />
        {can && (
          <Button className="ml-auto" onClick={() => open("add")}>
            <Plus size={16} />
            新增成员
          </Button>
        )}
      </div>
      <Feedback error={list.error} loading={list.isPending} />
      <Table
        kind="members"
        heads={["成员", "账号", "租户角色", "人工成本", "状态", "操作"]}
        empty={rows?.length === 0}
      >
        {rows?.map((u) => {
          const editable =
            me.membership_id !== u.id &&
            (me.admin || (!u.admin && u.permissions.every((k) => me.permissions.includes(k))));
          return (
            <tr key={u.id}>
              <td>
                <span className="avatar">{u.name[0]}</span>
                {u.name}
              </td>
              <td>{u.username}</td>
              <td>
                {u.roles.length
                  ? u.roles.map((r) => (
                      <span className="tag" key={r}>
                        {r}
                      </span>
                    ))
                  : "未分配"}
              </td>
              <td>
                {u.labor_cost_price === undefined || u.labor_cost_price === null ? (
                  <span className="muted">未设置</span>
                ) : (
                  <>
                    {u.labor_cost_price} {u.labor_cost_currency} / {u.labor_cost_unit}
                  </>
                )}
              </td>
              <td>
                <Badge active={u.active} />
              </td>
              <td>
                <div className="flex gap-4">
                  <Button variant="link" onClick={() => open({ mode: "preview", user: u })}>
                    有效权限
                  </Button>
                  {editable && assign && (
                    <Button variant="link" onClick={() => open({ mode: "assign", user: u })}>
                      分配角色
                    </Button>
                  )}
                  {can && (
                    <Button variant="link" onClick={() => open({ mode: "cost", user: u })}>
                      人工成本
                    </Button>
                  )}
                  {editable && can && (
                    <Button variant="link" onClick={() => open({ mode: "edit", user: u })}>
                      编辑
                    </Button>
                  )}
                </div>
              </td>
            </tr>
          );
        })}
      </Table>
      {modal && (
        <Modal
          title={
            modal === "add"
              ? "新增成员"
              : { preview: "有效权限", edit: "编辑成员", assign: "分配角色", cost: "人工成本" }[modal.mode] +
                " · " +
                modal.user.name
          }
          close={() => set(undefined)}
          error={save.error}
          busy={save.isPending || (modal !== "add" && modal.mode === "assign" && !options.data)}
          onSave={modal !== "add" && modal.mode === "preview" ? undefined : submit}
        >
          {modal === "add" ? (
            <AccountFields />
          ) : modal.mode === "preview" ? (
            <Permissions items={modal.user.permissions} />
          ) : modal.mode === "cost" ? (
            <>
              <p className="muted">
                人工成本在用户管理中按成员设置，工时按工作日期匹配当时生效的成员成本；保存新值会保留旧版本，既有已确认工时按日期重算，不重复记账。
              </p>
              <div className="form-grid two">
                <label>
                  每小时成本
                  <input
                    required
                    name="labor_cost_price"
                    type="number"
                    min="0"
                    step="0.000001"
                    defaultValue={modal.user.labor_cost_price ?? ""}
                  />
                </label>
                <label>
                  币种
                  <input
                    name="labor_cost_currency"
                    maxLength={3}
                    defaultValue={modal.user.labor_cost_currency ?? "CNY"}
                  />
                </label>
                <label>
                  单位
                  <input
                    name="labor_cost_unit"
                    defaultValue={modal.user.labor_cost_unit ?? "小时"}
                  />
                </label>
                <label>
                  生效时间（留空为现在）
                  <input name="labor_cost_effective_from" type="datetime-local" />
                </label>
              </div>
              <p className="muted">未设置或币种不匹配的工时显示“待计价”，不会自动按零计算。</p>
            </>
          ) : modal.mode === "edit" ? (
            <>
              <label>
                成员姓名
                <input required name="name" defaultValue={modal.user.name} maxLength={60} />
              </label>
              <label>
                成员状态
                <select name="active" defaultValue={modal.user.active ? "yes" : "no"}>
                  <option value="yes">启用</option>
                  <option value="no">停用</option>
                </select>
              </label>
              <p className="muted">停用后，该成员在本租户的会话立即失效。</p>
              <h3 className="border-t divider pt-4 font-semibold">待移交任务</h3>
              <Feedback error={handover.error} loading={handover.isPending} />
              {handover.data?.projects.length === 0 && (
                <p className="muted">当前没有待移交任务。</p>
              )}
              {handover.data?.projects.map((project) => (
                <div key={project.project_id} className="handover-project">
                  <strong>{project.project_name}</strong>
                  <ul className="muted text-sm">
                    {project.tasks.map((task) => (
                      <li key={task.id}>
                        {task.flow_name} · {task.node_name} ·{" "}
                        {taskStatusLabels[task.status] ?? task.status}
                        {task.title ? ` · ${task.title}` : ""}
                      </li>
                    ))}
                  </ul>
                  <label>
                    新负责人
                    <select name={`handover_${project.project_id}`} defaultValue="">
                      <option value="">选择项目成员</option>
                      {project.candidates.map((candidate) => (
                        <option key={candidate.id} value={candidate.id}>
                          {candidate.name} · {candidate.username} · {candidate.role}
                        </option>
                      ))}
                    </select>
                  </label>
                </div>
              ))}
            </>
          ) : (
            <>
              <Feedback error={options.error} loading={options.isPending} />
              {options.data?.map((r) => (
                <label className="check" key={r.id}>
                  <input
                    type="checkbox"
                    name="roles"
                    value={r.id}
                    disabled={!r.editable}
                    defaultChecked={modal.user.role_ids.includes(r.id)}
                  />
                  {r.name}
                </label>
              ))}
            </>
          )}
        </Modal>
      )}
    </>
  );
}
