import { useQuery } from "@tanstack/react-query";
import { Plus, Save, ShieldCheck } from "lucide-react";
import { type ReactNode, useState } from "react";
import { nav } from "../app/nav";
import { Feedback, field, Modal, RecordFilters, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models, useOptions, useSave } from "../lib/api";
import { toggle } from "../lib/permissions";
import { Permissions, type Props, useMembers } from "./members";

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
  const save = useSave(() => set(undefined));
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

function Editor({
  me,
  role,
  tree,
  children,
}: Props & { role: Models["RoleOption"]; tree: Models["Menu"][]; children: ReactNode }) {
  const [selection, select] = useState(role.permissions);
  const save = useSave();
  const editable = !role.builtin && role.editable && me.permissions.includes("menus.grant");
  const dirty =
    selection.length !== role.permissions.length || selection.some((k) => !role.permissions.includes(k));
  function node(m: Models["Menu"]) {
    const Icon = nav.find((item) => item.key === m.key)?.icon;
    const children = tree.filter((c) => c.parent === m.key);
    return (
      <div key={m.key} className="treeNode" data-node={m.key}>
        <label className="check">
          <input
            type="checkbox"
            disabled={!editable || m.key === "tenants.manage" || !me.permissions.includes(m.key)}
            checked={selection.includes(m.key)}
            onChange={() => {
              save.reset();
              select(toggle(tree, selection, m.key));
            }}
          />
          {Icon && <Icon size={16} />}
          {m.name}
        </label>
        {children.length > 0 && (
          <div className={children[0].path ? "branches" : "actions"}>{children.map(node)}</div>
        )}
      </div>
    );
  }
  return (
    <section className="permission-editor">
      <div className="row py-4">
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 min-w-0">
          {children}
          <p className="muted text-xs">
            已选 {selection.length} / {tree.length} 项权限
          </p>
        </div>
        {editable ? (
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
            保存权限
          </Button>
        ) : (
          <span className="tag">{role.builtin ? "内置角色 · 只读" : "只读"}</span>
        )}
      </div>
      <div>
        <Feedback error={save.error} />
        {save.isSuccess && <output className="positive py-3">权限已更新</output>}
      </div>
      <div className="tree">{tree.filter((m) => !m.parent).map(node)}</div>
    </section>
  );
}
export function Menus({ me }: Props) {
  const menus = useQuery({
    queryKey: ["menus"],
    queryFn: async () => (await api.GET("/api/v1/menus")).data,
  });
  const options = useOptions();
  const [id, set] = useState("");
  const role = options.data?.find((r) => r.id === id) ?? options.data?.[0];
  return (
    <>
      <Feedback error={menus.error ?? options.error} loading={menus.isPending || options.isPending} />
      {role && menus.data && (
        <Editor key={role.id} me={me} role={role} tree={menus.data}>
          <select
            className="w-52 max-w-full"
            aria-label="选择角色"
            value={role.id}
            onChange={(e) => set(e.target.value)}
          >
            {options.data?.map((r) => (
              <option key={r.id} value={r.id}>
                {r.name}
              </option>
            ))}
          </select>
        </Editor>
      )}
    </>
  );
}
