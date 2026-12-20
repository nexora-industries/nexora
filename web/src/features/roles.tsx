import { useQuery } from "@tanstack/react-query";
import {
  Check,
  ChevronDown,
  Info,
  ListTree,
  LockKeyhole,
  Plus,
  RotateCcw,
  Save,
  Search,
  SearchX,
  ShieldCheck,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useState } from "react";
import { nav } from "../app/nav";
import { Feedback, field, Modal, RecordFilters, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models, useOptions, useSave } from "../lib/api";
import { toggle } from "../lib/permissions";
import { Permissions, type Props, useMembers } from "./members";
import "./menus.css";

function MemberPreview({ role }: { role: Models["Role"] }) {
  const members = useMembers();
  const [id, setId] = useState("");
  const choices = members.data?.filter((m) => m.role_ids.includes(role.id));
  const member = choices?.find((m) => m.id === id);
  return (
    <>
      <Feedback error={members.error} loading={members.isPending} />
      <label>
        按成员预览有效权限
        <select value={id} onChange={(e) => setId(e.target.value)}>
          <option value="">选择成员</option>
          {choices?.map((m) => (
            <option key={m.id} value={m.id}>
              {m.name} · {m.username}
            </option>
          ))}
        </select>
      </label>
      {member && <Permissions items={member.permissions} />}
    </>
  );
}

export function Roles({ me }: Props) {
  const list = useQuery({
    queryKey: ["roles"],
    queryFn: async () => (await api.GET("/api/v1/roles")).data,
  });
  const [modal, set] = useState<"add" | Models["Role"]>();
  const [search, setSearch] = useState("");
  const [scope, setScope] = useState("all");
  const rows = list.data?.filter(
    (r) =>
      (scope === "all" || r.scope === scope) &&
      r.name.toLowerCase().includes(search.trim().toLowerCase()),
  );
  const save = useSave(() => set(undefined), ["roles"]);
  return (
    <>
      <div className="record-tools">
        <RecordFilters
          subject="角色"
          placeholder="搜索角色名称"
          search={search}
          onSearch={setSearch}
          filter={scope}
          onFilter={setScope}
          count={rows?.length}
          scope
        />
        {me.permissions.includes("roles.create") && (
          <Button
            className="ml-auto"
            onClick={() => {
              save.reset();
              set("add");
            }}
          >
            <Plus size={16} />
            新增角色
          </Button>
        )}
      </div>
      <Feedback error={list.error} loading={list.isPending} />
      <Table kind="roles" heads={["角色名称", "作用域", "角色成员", "授权"]} empty={rows?.length === 0}>
        {rows?.map((r) => (
          <tr key={r.id}>
            <td>
              <span className="record-icon">
                <ShieldCheck size={17} />
              </span>
              {r.name} {r.builtin && <span className="tag">内置</span>}
            </td>
            <td>{r.scope === "tenant" ? "租户" : "项目"}</td>
            <td>{r.members.join("、") || "—"}</td>
            <td>
              <Button variant="link" onClick={() => set(r)}>
                查看权限
              </Button>
            </td>
          </tr>
        ))}
      </Table>
      {modal === "add" ? (
        <Modal
          title="新增角色"
          close={() => set(undefined)}
          busy={save.isPending}
          error={save.error}
          onSave={(d) =>
            save.mutate(() =>
              api.POST("/api/v1/roles", {
                body: { name: field(d, "name"), scope: field(d, "scope") },
              }),
            )
          }
        >
          <label>
            角色名称
            <input required name="name" maxLength={60} />
          </label>
          <label>
            作用域
            <select name="scope">
              <option value="tenant">租户</option>
              <option value="project">项目</option>
            </select>
          </label>
          <p className="muted">项目角色仅用于项目内授权，不授予平台菜单。</p>
        </Modal>
      ) : (
        modal && (
          <Modal title={modal.name} close={() => set(undefined)}>
            <Permissions items={modal.permissions} />
            {me.permissions.includes("users") && modal.members.length > 0 && (
              <MemberPreview role={modal} />
            )}
          </Modal>
        )
      )}
    </>
  );
}

const groupDescriptions: Record<string, string> = {
  home: "工作概览与常用入口",
  inbox: "待办、提醒与消息处理",
  projects: "项目、需求与交付协作",
  repositories: "代码托管与研发协作",
  agents: "智能体配置与运行空间",
  knowledge: "知识文档与内容检索",
  templates: "业务流程与页面模板",
  resources: "计算资源与执行节点",
  admin: "租户、成员与系统设置",
};

function Editor({
  me,
  role,
  tree,
  children,
  onDirtyChange,
}: Props & {
  role: Models["RoleOption"];
  tree: Models["Menu"][];
  children: ReactNode;
  onDirtyChange: (dirty: boolean) => void;
}) {
  const [selection, select] = useState(role.permissions);
  const [search, setSearch] = useState("");
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const save = useSave(undefined, ["roles"], ["menus"], ["options"]);
  const editable = !role.builtin && role.editable && me.permissions.includes("menus.grant");
  const dirty =
    selection.length !== role.permissions.length ||
    selection.some((key) => !role.permissions.includes(key));
  const roots = tree.filter((item) => !item.parent);
  const query = search.trim().toLocaleLowerCase();
  const editableCount = editable
    ? tree.filter((item) => item.key !== "tenants.manage" && me.permissions.includes(item.key)).length
    : 0;

  useEffect(() => onDirtyChange(dirty), [dirty, onDirtyChange]);
  useEffect(() => {
    if (!dirty) return;
    const warn = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty]);

  function childrenOf(item: Models["Menu"]) {
    return tree.filter((child) => child.parent === item.key);
  }
  function descendants(item: Models["Menu"]): Models["Menu"][] {
    return childrenOf(item).flatMap((child) => [child, ...descendants(child)]);
  }
  function canEdit(item: Models["Menu"]) {
    return editable && item.key !== "tenants.manage" && me.permissions.includes(item.key);
  }
  function update(next: string[]) {
    save.reset();
    select(next);
  }
  function setGroup(item: Models["Menu"], granted: boolean) {
    const next = new Set(selection);
    for (const permission of [item, ...descendants(item)]) {
      if (!canEdit(permission)) continue;
      if (granted) next.add(permission.key);
      else next.delete(permission.key);
    }
    update([...next]);
  }
  function matches(item: Models["Menu"]) {
    return `${item.name} ${item.key} ${item.path ?? ""}`.toLocaleLowerCase().includes(query);
  }
  function subtreeMatches(item: Models["Menu"]): boolean {
    return matches(item) || childrenOf(item).some(subtreeMatches);
  }
  function disabledReason(item: Models["Menu"]) {
    if (canEdit(item)) return undefined;
    if (role.builtin) return "内置角色由系统维护，仅支持查看";
    if (item.key === "tenants.manage") return "平台管理权限不可在此修改";
    return "当前账号无权修改此权限";
  }
  function node(item: Models["Menu"], showDescendants = false): ReactNode {
    if (query && !showDescendants && !subtreeMatches(item)) return null;
    const Icon = nav.find((entry) => entry.key === item.key)?.icon;
    const children = childrenOf(item);
    const branches = children.filter((child) => child.path);
    const actions = children.filter((child) => !child.path);
    const showChildren = showDescendants || matches(item);
    return (
      <div className="menu-node" data-node={item.key} key={item.key}>
        <div className="menu-node-main">
          <label className="menu-check">
            <input
              type="checkbox"
              aria-label={item.name}
              disabled={!canEdit(item)}
              title={disabledReason(item)}
              checked={selection.includes(item.key)}
              onChange={() => update(toggle(tree, selection, item.key))}
            />
            {Icon && (
              <span className="menu-node-icon" aria-hidden="true">
                <Icon size={17} />
              </span>
            )}
            <span className="menu-node-copy">
              <strong>{item.name}</strong>
              <small>{item.path ?? "功能访问权限"}</small>
            </span>
          </label>
          <span className="menu-kind">{actions.length ? `${actions.length} 项操作` : "菜单"}</span>
        </div>
        {actions.length > 0 && (
          <div className="menu-actions">
            {actions.map((action) => (
              <label className="menu-action" key={action.key} title={disabledReason(action)}>
                <input
                  type="checkbox"
                  aria-label={action.name}
                  disabled={!canEdit(action)}
                  checked={selection.includes(action.key)}
                  onChange={() => update(toggle(tree, selection, action.key))}
                />
                <span>{action.name}</span>
              </label>
            ))}
          </div>
        )}
        {branches.length > 0 && (
          <div className="menu-branches">{branches.map((branch) => node(branch, showChildren))}</div>
        )}
      </div>
    );
  }
  function group(item: Models["Menu"]) {
    if (query && !subtreeMatches(item)) return null;
    const Icon = nav.find((entry) => entry.key === item.key)?.icon ?? ListTree;
    const permissions = [item, ...descendants(item)];
    const selected = permissions.filter((permission) => selection.includes(permission.key)).length;
    const allSelected = selected === permissions.length;
    const groupSelected = selection.includes(item.key);
    const partiallySelected = selected > 0 && !allSelected;
    const open = query.length > 0 || !collapsed.has(item.key);
    const hasChildren = permissions.length > 1;
    return (
      <section className="menu-group" data-node={item.key} key={item.key}>
        <div className="menu-group-header">
          <label className="menu-group-toggle" title={hasChildren ? "全选或清空本组权限" : undefined}>
            <input
              type="checkbox"
              aria-label={item.name}
              disabled={!permissions.some(canEdit)}
              checked={groupSelected}
              ref={(input) => {
                if (input) input.indeterminate = partiallySelected;
              }}
              onChange={() => setGroup(item, !groupSelected)}
            />
            <span className="menu-group-icon" aria-hidden="true">
              <Icon size={19} />
            </span>
            <span className="menu-group-copy">
              <strong>{item.name}</strong>
              <small>{groupDescriptions[item.key] ?? "菜单与功能访问权限"}</small>
            </span>
          </label>
          <div className="menu-group-meta">
            <span className={selected ? "menu-group-count selected" : "menu-group-count"}>
              {selected} / {permissions.length}
            </span>
            {hasChildren && (
              <Button
                variant="ghost"
                className="menu-collapse"
                aria-label={`${open ? "收起" : "展开"}${item.name}`}
                aria-expanded={open}
                onClick={() =>
                  setCollapsed((current) => {
                    const next = new Set(current);
                    if (next.has(item.key)) next.delete(item.key);
                    else next.add(item.key);
                    return next;
                  })
                }
              >
                <ChevronDown className={open ? "rotated" : ""} size={17} />
              </Button>
            )}
          </div>
        </div>
        {hasChildren && open && (
          <div className="menu-group-body">{childrenOf(item).map((child) => node(child))}</div>
        )}
      </section>
    );
  }

  return (
    <div className="menus-layout">
      <div className="role-panel">
        <div className="role-panel-heading">
          <span aria-hidden="true">
            <ShieldCheck size={20} />
          </span>
          <div>
            <h2>配置角色</h2>
            <p>选择角色，管理其访问边界</p>
          </div>
        </div>
        <div className="menu-role-field">
          <label htmlFor="menu-role-select">当前角色</label>
          {children}
        </div>
        <div className="role-summary">
          <div className="role-emblem" aria-hidden="true">
            {role.builtin ? <LockKeyhole size={23} /> : <ShieldCheck size={23} />}
          </div>
          <div className="role-summary-name">
            <h2>{role.name}</h2>
            <span className={role.builtin ? "role-badge builtin" : "role-badge"}>
              {role.builtin ? "内置角色" : "自定义角色"}
            </span>
          </div>
          <p>
            {role.builtin
              ? "系统预置的访问权限，配置仅支持查看。"
              : "可按租户协作需要调整菜单与操作权限。"}
          </p>
        </div>
        <dl className="role-stats">
          <div>
            <dt>已授权限</dt>
            <dd>
              {selection.length} <small>/ {tree.length}</small>
            </dd>
          </div>
          <div>
            <dt>可编辑项</dt>
            <dd>{editableCount}</dd>
          </div>
        </dl>
        <div className="role-note">
          <Info size={17} aria-hidden="true" />
          <p>
            {editable
              ? "选择子权限会自动关联上级菜单；取消上级菜单会同时移除其下权限。"
              : role.builtin
                ? "内置角色由系统统一维护，所有权限均为只读。"
                : "当前角色或账号仅支持查看，无法修改授权。"}
          </p>
        </div>
      </div>

      <section className="permission-panel" aria-label="权限配置">
        <div className="permission-panel-header">
          <div>
            <div className="permission-title-line">
              <h2>权限配置</h2>
              <span className={dirty ? "edit-state dirty" : "edit-state"}>
                {dirty ? "有未保存的修改" : editable ? "配置未变更" : "只读模式"}
              </span>
            </div>
            <p>
              {editable
                ? "勾选需要开放的菜单与操作，保存后应用更改。"
                : "查看该角色当前拥有的菜单与操作权限。"}
            </p>
          </div>
          {editable && (
            <div className="permission-actions">
              <Button
                variant="outline"
                disabled={!dirty || save.isPending}
                onClick={() => {
                  save.reset();
                  select(role.permissions);
                }}
              >
                <RotateCcw size={16} />
                还原修改
              </Button>
              <Button
                disabled={!dirty || save.isPending}
                onClick={() =>
                  save.mutate(() =>
                    api.PUT("/api/v1/roles/{id}/grants", {
                      params: { path: { id: role.id } },
                      body: { permissions: selection },
                    }),
                  )
                }
              >
                <Save size={16} />
                {save.isPending ? "保存中…" : "保存权限"}
              </Button>
            </div>
          )}
        </div>
        <div className="permission-filter">
          <div className="menu-search">
            <Search size={17} aria-hidden="true" />
            <input
              type="search"
              aria-label="搜索权限"
              placeholder="搜索菜单或操作权限"
              value={search}
              onChange={(event) => setSearch(event.target.value)}
            />
            {search && (
              <Button variant="ghost" aria-label="清除权限搜索" onClick={() => setSearch("")}>
                <X size={16} />
              </Button>
            )}
          </div>
          <div className="menu-view-actions">
            <Button variant="ghost" onClick={() => setCollapsed(new Set())}>
              展开全部
            </Button>
            <span aria-hidden="true" />
            <Button variant="ghost" onClick={() => setCollapsed(new Set(roots.map((item) => item.key)))}>
              收起全部
            </Button>
          </div>
        </div>
        {(save.error || save.isSuccess) && (
          <div className="menu-feedback">
            <Feedback error={save.error} />
            {save.isSuccess && (
              <output className="menu-save-success">
                <Check size={16} /> 权限已更新
              </output>
            )}
          </div>
        )}
        <div className="menu-tree-scroll">
          <div className="menu-tree">
            {roots.map(group)}
            {query && !roots.some(subtreeMatches) && (
              <div className="menu-empty-search">
                <SearchX size={28} aria-hidden="true" />
                <h3>未找到匹配权限</h3>
                <p>试试菜单名称、页面路径或权限标识。</p>
                <Button variant="outline" onClick={() => setSearch("")}>
                  清除搜索
                </Button>
              </div>
            )}
          </div>
        </div>
      </section>
    </div>
  );
}

export function Menus({ me }: Props) {
  const menus = useQuery({
    queryKey: ["menus"],
    queryFn: async () => (await api.GET("/api/v1/menus")).data,
  });
  const options = useOptions();
  const [id, setId] = useState("");
  const [dirty, setDirty] = useState(false);
  const role = options.data?.find((item) => item.id === id) ?? options.data?.[0];

  function changeRole(nextId: string) {
    if (nextId === role?.id) return;
    if (dirty && !window.confirm("切换角色将丢弃当前未保存的修改，确定继续吗？")) return;
    setDirty(false);
    setId(nextId);
  }

  return (
    <div className="menus-page">
      <Feedback error={menus.error ?? options.error} loading={menus.isPending || options.isPending} />
      {role && menus.data ? (
        <Editor key={role.id} me={me} role={role} tree={menus.data} onDirtyChange={setDirty}>
          <select
            id="menu-role-select"
            aria-label="选择角色"
            value={role.id}
            onChange={(event) => changeRole(event.target.value)}
          >
            {options.data?.map((item) => (
              <option key={item.id} value={item.id}>
                {item.name}
              </option>
            ))}
          </select>
        </Editor>
      ) : (
        !menus.isPending &&
        !options.isPending &&
        !menus.error &&
        !options.error && (
          <div className="menus-empty">
            <ShieldCheck size={30} aria-hidden="true" />
            <h2>暂无可配置角色</h2>
            <p>请先在角色管理中创建租户角色。</p>
          </div>
        )
      )}
    </div>
  );
}
