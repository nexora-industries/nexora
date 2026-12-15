import { useMutation, useQuery } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowLeft,
  ArrowUp,
  Check,
  Copy,
  PlayCircle,
  Plus,
  Redo2,
  Save,
  Send,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { Feedback, field, Modal, RecordFilters, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models, useSave } from "../lib/api";
import {
  actions,
  actionLabels,
  displayModes,
  fieldTypes,
  formatTime,
  roles,
  roleLabels,
} from "../lib/fields";
import type { Props } from "./members";
import { FlowDesigner, type TemplateDraft } from "./flow-designer";

type FieldDef = Models["FieldDef"];
type ViewDef = Models["ViewDef"];
type Def = TemplateDraft;

function normalize(def: Models["TemplateDef"] | undefined): Def {
  return {
    ...def,
    views: (def?.views ?? []).map((view) => ({
      ...view,
      fields: view.fields ?? [],
      columns: view.columns ?? [],
      default_columns: view.default_columns ?? [],
      permissions: view.permissions ?? {},
      delete_scope: view.delete_scope ?? {},
    })),
    flows: (def?.flows ?? []).map((flow) => ({
      ...flow,
      start: flow.start ?? null,
      input: flow.input
        ? {
            ...flow.input,
            required: flow.input.required ?? true,
            multiple: flow.input.multiple ?? false,
          }
        : null,
      nodes: (flow.nodes ?? []).map((node) => ({
        ...node,
        description: node.description ?? "",
        x: node.x ?? 0,
        y: node.y ?? 0,
        mode: node.mode ?? "direct",
        terminal: Boolean(node.terminal),
        join: Boolean(node.join),
        due_hours: node.due_hours ?? null,
        instructions: node.instructions ?? "",
        executor: node.executor ?? null,
        views: (node.views ?? []).map((grant) => ({
          ...grant,
          actions: grant.actions ?? [],
          scope: grant.scope ?? "all",
        })),
      })),
      edges: (flow.edges ?? []).map((edge) => ({
        ...edge,
        kind: edge.kind ?? "normal",
        condition: edge.condition ?? null,
        label: edge.label ?? "",
      })),
    })),
    triggers: (def?.triggers ?? []).map((trigger) => ({
      ...trigger,
      enabled: trigger.enabled ?? true,
      roles: trigger.roles ?? [],
      members: trigger.members ?? [],
      views: trigger.views ?? [],
      agents: trigger.agents ?? [],
    })),
  };
}

function parseDefault(field: FieldDef, text: string): unknown {
  if (text === "") return undefined;
  if (field.type === "number") {
    const value = Number(text);
    return Number.isNaN(value) ? undefined : value;
  }
  if (field.type === "boolean") return text === "true";
  if (field.type === "multiselect") {
    return text
      .split(/[,，、]/)
      .map((item) => item.trim())
      .filter(Boolean);
  }
  return text;
}

function defaultText(field: FieldDef) {
  if (field.default === undefined || field.default === null) return "";
  if (Array.isArray(field.default)) return field.default.join(",");
  return String(field.default);
}

export function Templates({ me }: Props) {
  const navigate = useNavigate();
  const list = useQuery({
    queryKey: ["templates"],
    queryFn: async () => (await api.GET("/api/v1/templates")).data,
  });
  const save = useSave();
  const [search, setSearch] = useState("");
  const rows = list.data?.filter((t) =>
    `${t.name} ${t.description}`.toLowerCase().includes(search.trim().toLowerCase()),
  );
  const [modal, setModal] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [importError, setImportError] = useState("");
  return (
    <>
      <div className="page-head">
        <div>
          <h1>模板配置</h1>
          <p className="muted">模板决定项目的导航、视图字段、权限和流程，修改模板不会影响已绑定项目的快照。</p>
        </div>
        <div className="row gap-2">
          <Button
            variant="outline"
            onClick={() => {
              save.reset();
              setImportError("");
              setImportOpen(true);
            }}
          >
            导入模板
          </Button>
          <Button onClick={() => setModal(true)}>
            <Plus size={16} />
            新增模板
          </Button>
        </div>
      </div>
      <div className="record-tools">
        <RecordFilters
          subject="模板"
          placeholder="搜索模板名称或说明"
          search={search}
          onSearch={setSearch}
          filter="all"
          onFilter={() => {}}
          count={rows?.length}
        />
      </div>
      <Feedback error={list.error} loading={list.isPending} />
      <Table kind="templates" heads={["模板", "说明", "视图", "版本", "更新时间", "操作"]} empty={rows?.length === 0}>
        {rows?.map((t) => (
          <tr key={t.id}>
            <td>
              <strong>{t.name}</strong>
              {t.publish_enabled && <span className="tag">发布管理</span>}
            </td>
            <td className="truncate max-w-80">{t.description || "—"}</td>
            <td>{t.view_count}</td>
            <td>{t.version}</td>
            <td>{formatTime(t.updated_at)}</td>
            <td>
              <div className="row gap-2">
                <Button
                  variant="link"
                  onClick={() => navigate(`/templates/${t.id}/edit`)}
                  title="编辑模板"
                >
                  编辑
                </Button>
                <Button
                  variant="link"
                  title="复制模板"
                  onClick={() => save.mutate(() => api.POST("/api/v1/templates/{id}/copy", { params: { path: { id: t.id } } }))}
                >
                  <Copy size={15} />
                </Button>
                <Button
                  variant="link"
                  className="negative"
                  title="删除模板"
                  onClick={() => {
                    if (!window.confirm(`确认删除模板「${t.name}」？已绑定项目仍保留快照。`)) return;
                    save.mutate(() =>
                      api.DELETE("/api/v1/templates/{id}", { params: { path: { id: t.id } } }),
                    );
                  }}
                >
                  <Trash2 size={15} />
                </Button>
              </div>
            </td>
          </tr>
        ))}
      </Table>
      <Feedback error={save.error} />
      {modal && (
        <Modal
          title="新增模板"
          close={() => setModal(false)}
          busy={save.isPending}
          error={save.error}
          onSave={(d) =>
            save.mutate(() =>
              api
                .POST("/api/v1/templates", {
                  body: { name: field(d, "name"), description: field(d, "description") },
                })
                .then((res) => {
                  setModal(false);
                  return res;
                }),
            )
          }
        >
          <label>
            模板名称
            <input required name="name" maxLength={60} />
          </label>
          <label>
            说明
            <textarea name="description" rows={3} maxLength={300} />
          </label>
        </Modal>
      )}
      {importOpen && (
        <Modal
          title="导入模板"
          close={() => setImportOpen(false)}
          busy={save.isPending}
          error={save.error ?? (importError ? new Error(importError) : null)}
          onSave={(data) => {
            let draft: Models["TemplateDef"];
            try {
              draft = JSON.parse(field(data, "draft"));
              setImportError("");
            } catch {
              setImportError("模板定义必须是合法 JSON");
              return;
            }
            save.mutate(
              () =>
                api.POST("/api/v1/templates/import", {
                  body: {
                    name: field(data, "name"),
                    description: field(data, "description"),
                    draft,
                  },
                }),
              { onSuccess: () => setImportOpen(false) },
            );
          }}
        >
          <label>
            模板名称
            <input required name="name" maxLength={60} />
          </label>
          <label>
            说明
            <textarea name="description" rows={2} maxLength={300} />
          </label>
          <label>
            模板定义（JSON）
            <textarea
              required
              name="draft"
              className="mono"
              rows={10}
              placeholder='{"views":[],"flows":[],"triggers":[]}'
            />
          </label>
        </Modal>
      )}
      <p className="muted text-sm mt-4">
        {me.permissions.includes("templates") ? "默认提供通用协作、活动筹备和软件研发三个示例模板。" : ""}
      </p>
    </>
  );
}

function FieldRow({
  field,
  index,
  system,
  onSave,
  onRemove,
}: {
  field: FieldDef;
  index: number;
  system: boolean;
  onSave: (field: FieldDef) => void;
  onRemove: () => void;
}) {
  return (
    <div className="field-row">
      <div className="row gap-2">
        <input
          aria-label="字段标识"
          className="mono"
          value={field.key}
          disabled={system}
          onChange={(e) => onSave({ ...field, key: e.target.value })}
        />
        <span className="tag">{system ? "系统字段" : `字段 ${index + 1}`}</span>
        {!system && (
          <Button variant="ghost" title="删除字段" onClick={onRemove}>
            <X size={15} />
          </Button>
        )}
      </div>
      <input
        aria-label="字段名称"
        value={field.name}
        onChange={(e) => onSave({ ...field, name: e.target.value })}
      />
      <select
        aria-label="字段类型"
        value={field.type}
        disabled={system}
        onChange={(e) => {
          const type = e.target.value;
          const next: FieldDef = { ...field, type, default: undefined };
          if (type === "select" || type === "multiselect") {
            next.options = field.options?.length ? field.options : ["选项一", "选项二"];
          } else {
            next.options = [];
          }
          onSave(next);
        }}
      >
        {fieldTypes.map((t) => (
          <option key={t.value} value={t.value}>
            {t.label}
          </option>
        ))}
        {field.type === "list" && <option value="list">列表（系统）</option>}
      </select>
      <label className="inline-check">
        <input
          type="checkbox"
          checked={field.required}
          onChange={(e) => onSave({ ...field, required: e.target.checked })}
        />
        必填
      </label>
      {(field.type === "select" || field.type === "multiselect") && (
        <input
          aria-label="选项"
          placeholder="选项用逗号分隔"
          value={(field.options ?? []).join(",")}
          onChange={(e) =>
            onSave({
              ...field,
              options: e.target.value
                .split(/[,，]/)
                .map((item) => item.trim())
                .filter(Boolean),
            })
          }
        />
      )}
      {field.type === "record" && (
        <input
          aria-label="引用视图"
          placeholder="引用视图标识"
          value={field.ref_view ?? ""}
          onChange={(e) => onSave({ ...field, ref_view: e.target.value || null })}
        />
      )}
      {field.type !== "list" && (
        // biome-ignore lint/a11y/noLabelWithoutControl: the input depends on the field type
        <label className="inline-default">
          默认值
          {field.type === "boolean" ? (
            <select
              value={defaultText(field)}
              onChange={(e) => onSave({ ...field, default: parseDefault(field, e.target.value) })}
            >
              <option value="">未设置</option>
              <option value="true">是</option>
              <option value="false">否</option>
            </select>
          ) : field.type === "select" ? (
            <select
              value={defaultText(field)}
              onChange={(e) => onSave({ ...field, default: parseDefault(field, e.target.value) })}
            >
              <option value="">未设置</option>
              {(field.options ?? []).map((option) => (
                <option key={option} value={option}>
                  {option}
                </option>
              ))}
            </select>
          ) : (
            <input
              placeholder={field.type === "multiselect" ? "用逗号分隔" : ""}
              value={defaultText(field)}
              onChange={(e) => onSave({ ...field, default: parseDefault(field, e.target.value) })}
            />
          )}
        </label>
      )}
    </div>
  );
}

function ViewDesigner({
  view,
  views,
  onChange,
}: {
  view: ViewDef;
  views: ViewDef[];
  onChange: (view: ViewDef) => void;
}) {
  const fields = view.fields ?? [];
  const columns = view.columns ?? [];
  const defaults = view.default_columns ?? [];
  const permissions = view.permissions ?? {};
  const deleteScope = view.delete_scope ?? {};

  function saveField(index: number, next: FieldDef) {
    const old = fields[index];
    const rename = old.key !== next.key;
    onChange({
      ...view,
      fields: fields.map((f, i) => (i === index ? next : f)),
      columns: rename ? columns.map((c) => (c === old.key ? next.key : c)) : columns,
      default_columns: rename
        ? defaults.map((c) => (c === old.key ? next.key : c))
        : defaults,
    });
  }
  function addField() {
    let n = fields.length;
    let key = `field_${n}`;
    while (fields.some((f) => f.key === key)) {
      n += 1;
      key = `field_${n}`;
    }
    onChange({
      ...view,
      fields: [...fields, { key, name: "新字段", type: "text", system: false, required: false }],
    });
  }
  function moveColumn(index: number, offset: number) {
    const next = [...columns];
    const target = index + offset;
    if (target < 0 || target >= next.length) return;
    [next[index], next[target]] = [next[target], next[index]];
    onChange({ ...view, columns: next });
  }
  function toggleAction(role: string, action: string) {
    const selected = new Set(permissions[role] ?? []);
    if (selected.has(action)) selected.delete(action);
    else selected.add(action);
    onChange({
      ...view,
      permissions: {
        ...permissions,
        [role]: actions.filter((item) => selected.has(item)),
      },
    });
  }
  const addable = fields.filter((f) => f.type !== "list" && !columns.includes(f.key));
  return (
    <div className="view-designer">
      <div className="form-grid two">
        <label>
          视图名称
          <input
            value={view.name}
            onChange={(e) => onChange({ ...view, name: e.target.value })}
          />
        </label>
        <label>
          视图标识
          <input
            className="mono"
            value={view.key}
            onChange={(e) => onChange({ ...view, key: e.target.value })}
          />
        </label>
        <label className="span-2">
          视图说明
          <textarea
            rows={2}
            value={view.description ?? ""}
            onChange={(e) => onChange({ ...view, description: e.target.value })}
          />
        </label>
        <label>
          默认展示方式
          <select
            value={view.display}
            onChange={(e) => onChange({ ...view, display: e.target.value })}
          >
            {displayModes.map((d) => (
              <option key={d.value} value={d.value}>
                {d.label}
              </option>
            ))}
          </select>
        </label>
      </div>

      <section className="design-section">
        <div className="section-head">
          <h2>字段</h2>
          <Button variant="outline" onClick={addField}>
            <Plus size={15} />
            新增自定义字段
          </Button>
        </div>
        <p className="muted text-sm">
          系统字段由平台维护，创建、复制和更新模板时必须完整保留；模板只能调整名称、必填与展示。
        </p>
        <div className="field-list">
          {fields.map((f, i) => (
            <FieldRow
              key={`${f.key}-${i}`}
              field={f}
              index={i}
              system={Boolean(f.system)}
              onSave={(next) => saveField(i, next)}
              onRemove={() =>
                onChange({
                  ...view,
                  fields: fields.filter((_, index) => index !== i),
                  columns: columns.filter((c) => c !== f.key),
                  default_columns: defaults.filter((c) => c !== f.key),
                })
              }
            />
          ))}
        </div>
      </section>

      <section className="design-section">
        <h2>列配置</h2>
        <p className="muted text-sm">可选列只能引用当前视图字段，默认列必须是可选列的子集。</p>
        <div className="two-pane">
          <div>
            <h3>可选列（按显示顺序）</h3>
            <ul className="column-list">
              {columns.map((key, i) => (
                <li key={key}>
                  <span>{fields.find((f) => f.key === key)?.name ?? key}</span>
                  <div className="row gap-1">
                    <Button variant="ghost" title="上移" onClick={() => moveColumn(i, -1)}>
                      <ArrowUp size={14} />
                    </Button>
                    <Button variant="ghost" title="下移" onClick={() => moveColumn(i, 1)}>
                      <ArrowDown size={14} />
                    </Button>
                    <Button
                      variant="ghost"
                      title="移除"
                      onClick={() =>
                        onChange({
                          ...view,
                          columns: columns.filter((c) => c !== key),
                          default_columns: defaults.filter((c) => c !== key),
                        })
                      }
                    >
                      <X size={14} />
                    </Button>
                  </div>
                </li>
              ))}
              {columns.length === 0 && <li className="muted">暂无可选列</li>}
            </ul>
            <select
              aria-label="添加可选列"
              value=""
              onChange={(e) => {
                if (e.target.value) onChange({ ...view, columns: [...columns, e.target.value] });
              }}
            >
              <option value="">添加可选列…</option>
              {addable.map((f) => (
                <option key={f.key} value={f.key}>
                  {f.name}
                </option>
              ))}
            </select>
          </div>
          <div>
            <h3>默认列</h3>
            <div className="check-columns">
              {columns.map((key) => (
                <label key={key} className="inline-check">
                  <input
                    type="checkbox"
                    checked={defaults.includes(key)}
                    onChange={(e) =>
                      onChange({
                        ...view,
                        default_columns: e.target.checked
                          ? [...defaults, key]
                          : defaults.filter((c) => c !== key),
                      })
                    }
                  />
                  {fields.find((f) => f.key === key)?.name ?? key}
                </label>
              ))}
            </div>
          </div>
        </div>
      </section>

      <section className="design-section">
        <h2>角色权限</h2>
        <p className="muted text-sm">查看、新增、修改、提交、退回、通过按视图授权；删除范围单独配置。</p>
        <div className="perm-grid">
          <div className="perm-row head">
            <span>角色</span>
            {actions.map((a) => (
              <span key={a}>{actionLabels[a]}</span>
            ))}
            <span>删除范围</span>
          </div>
          {roles.map((role) => (
            <div className="perm-row" key={role}>
              <span>{roleLabels[role]}</span>
              {actions.map((a) => (
                <input
                  key={a}
                  type="checkbox"
                  aria-label={`${roleLabels[role]} ${actionLabels[a]}`}
                  checked={(permissions[role] ?? []).includes(a)}
                  onChange={() => toggleAction(role, a)}
                />
              ))}
              <select
                aria-label={`${roleLabels[role]} 删除范围`}
                value={deleteScope[role] ?? "none"}
                onChange={(e) =>
                  onChange({
                    ...view,
                    delete_scope: { ...deleteScope, [role]: e.target.value },
                  })
                }
              >
                <option value="none">禁止删除</option>
                <option value="own">仅本人创建</option>
                <option value="all">全部记录</option>
              </select>
            </div>
          ))}
        </div>
        <p className="muted text-sm">
          当前模板共 {views.length} 个视图；流程节点还可以按视图进一步限制动作。
        </p>
      </section>
    </div>
  );
}

export function TemplateEditor({ templateId }: { me: Props["me"]; templateId: string }) {
  const detail = useQuery({
    queryKey: ["template", templateId],
    queryFn: async () =>
      (await api.GET("/api/v1/templates/{id}", { params: { path: { id: templateId } } })).data,
  });
  const save = useSave();
  const publishMode = useSave();
  const check = useMutation({
    mutationFn: async (draft: Def) =>
      (
        await api.POST("/api/v1/templates/{id}/validate", {
          params: { path: { id: templateId } },
          body: { draft },
        })
      ).data,
  });
  const simulate = useMutation({
    mutationFn: async (flowKey?: string) =>
      (
        await api.POST("/api/v1/templates/{id}/simulate", {
          params: { path: { id: templateId } },
          body: flowKey ? { flow_key: flowKey } : {},
        })
      ).data,
  });
  const publish = useMutation({
    mutationFn: async () =>
      (
        await api.POST("/api/v1/templates/{id}/publish", {
          params: { path: { id: templateId } },
        })
      ).data,
  });
  const [draft, setDraft] = useState<Def | null>(null);
  const [history, setHistory] = useState<Def[]>([]);
  const [future, setFuture] = useState<Def[]>([]);
  const [active, setActive] = useState(0);
  const [flowIndex, setFlowIndex] = useState(0);
  const [tab, setTab] = useState<"views" | "flow">("views");

  useEffect(() => {
    if (detail.data && !draft) setDraft(normalize(detail.data.draft as Models["TemplateDef"]));
  }, [detail.data, draft]);
  const view = draft?.views[active];
  const keys = useMemo(() => new Set((draft?.views ?? []).map((v) => v.key)), [draft]);

  function mutate(fn: (current: Def) => Def) {
    if (!draft) return;
    setHistory([...history, draft]);
    setFuture([]);
    setDraft(fn(draft));
  }
  function updateView(next: ViewDef) {
    mutate((current) => ({
      ...current,
      views: current.views.map((v, i) => (i === active ? next : v)),
    }));
  }
  function addView() {
    if (!draft) return;
    const systemFields = draft.views[0]?.fields?.filter((f) => f.system) ?? [];
    let n = draft.views.length + 1;
    let key = `view_${n}`;
    while (keys.has(key)) {
      n += 1;
      key = `view_${n}`;
    }
    const next: ViewDef = {
      key,
      name: "新视图",
      description: "",
      display: "list",
      fields: systemFields.map((f) => ({ ...f })),
      columns: ["title", "status", "updated_at"],
      default_columns: ["title", "status"],
      permissions: {
        owner: [...actions],
        editor: ["view", "create", "update", "submit", "return"],
        viewer: ["view"],
        guest: ["view"],
      },
      delete_scope: { owner: "all", editor: "own", viewer: "none", guest: "none" },
    };
    setHistory([...history, draft]);
    setFuture([]);
    setDraft({ ...draft, views: [...draft.views, next] });
    setActive(draft.views.length);
  }
  function copyView() {
    if (!draft || !view) return;
    let n = 2;
    let key = `${view.key}_copy`;
    while (keys.has(key)) {
      n += 1;
      key = `${view.key}_copy_${n}`;
    }
    const copy: ViewDef = { ...view, key, name: `${view.name}（副本）` };
    setHistory([...history, draft]);
    setFuture([]);
    setDraft({ ...draft, views: [...draft.views, copy] });
    setActive(draft.views.length);
  }
  function removeView() {
    if (!draft || draft.views.length <= 1) return;
    const next = draft.views.filter((_, i) => i !== active);
    setHistory([...history, draft]);
    setFuture([]);
    setDraft({ ...draft, views: next });
    setActive(Math.min(active, next.length - 1));
  }
  function moveView(index: number, target: number) {
    if (!draft || target < 0 || target >= draft.views.length || index === target) return;
    const views = [...draft.views];
    const [moved] = views.splice(index, 1);
    views.splice(target, 0, moved);
    setHistory([...history, draft]);
    setFuture([]);
    setDraft({ ...draft, views });
    setActive(target);
  }
  function undo() {
    if (!draft || history.length === 0) return;
    const previous = history[history.length - 1];
    setHistory(history.slice(0, -1));
    setFuture([draft, ...future]);
    setDraft(previous);
    setActive(Math.min(active, previous.views.length - 1));
  }
  function redo() {
    if (!draft || future.length === 0) return;
    const [next, ...rest] = future;
    setHistory([...history, draft]);
    setFuture(rest);
    setDraft(next);
    setActive(Math.min(active, next.views.length - 1));
  }

  if (detail.isPending) return <Feedback error={null} loading />;
  if (detail.isError) return <Feedback error={detail.error} />;
  if (!draft || !view || !detail.data)
    return (
      <div className="empty">
        <h2>模板不存在</h2>
        <Link to="/templates">返回模板列表</Link>
      </div>
    );
  return (
    <>
      <div className="page-head editor-head">
        <div className="row gap-3">
          <Button variant="outline" asChild>
            <Link to="/templates">
              <ArrowLeft size={16} />
              返回
            </Link>
          </Button>
          <div>
            <h1>{detail.data.name}</h1>
            <p className="muted text-sm">
              版本 {detail.data.version} · 更新于 {formatTime(detail.data.updated_at)}
              {detail.data.publish_enabled ? " · 已启用发布管理" : ""}
            </p>
          </div>
        </div>
        <div className="row gap-2 wrap">
          <Button variant="outline" disabled={history.length === 0} onClick={undo} title="撤销">
            <Undo2 size={15} />
            撤销
          </Button>
          <Button variant="outline" disabled={future.length === 0} onClick={redo} title="重做">
            <Redo2 size={15} />
            重做
          </Button>
          <Button variant="outline" onClick={() => check.mutate(draft)}>
            <Check size={15} />
            检查
          </Button>
          <Button
            variant="outline"
            onClick={() => simulate.mutate(draft.flows[flowIndex]?.key)}
          >
            <PlayCircle size={15} />
            测试
          </Button>
          <Button
            variant="outline"
            onClick={() => {
              if (window.confirm("发布后将固定当前配置作为项目可绑定的快照，继续？"))
                publish.mutate();
            }}
          >
            <Send size={15} />
            发布
          </Button>
          <Button
            variant="outline"
            disabled={publishMode.isPending}
            onClick={() =>
              publishMode.mutate(() =>
                api.PATCH("/api/v1/templates/{id}", {
                  params: { path: { id: templateId } },
                  body: { publish_enabled: !detail.data?.publish_enabled },
                }),
              )
            }
          >
            {detail.data?.publish_enabled ? "关闭发布管理" : "启用发布管理"}
          </Button>
          <Button
            disabled={save.isPending}
            onClick={() =>
              save.mutate(() =>
                api.PUT("/api/v1/templates/{id}/draft", {
                  params: { path: { id: templateId } },
                  body: { draft },
                }),
              )
            }
          >
            <Save size={15} />
            保存
          </Button>
        </div>
      </div>
      <div className="tabs">
        <button
          type="button"
          className={tab === "views" ? "active" : ""}
          onClick={() => setTab("views")}
        >
          视图设计
        </button>
        <button
          type="button"
          className={tab === "flow" ? "active" : ""}
          onClick={() => setTab("flow")}
        >
          流程设计
        </button>
      </div>
      <Feedback error={save.error ?? detail.error} />
      <Feedback error={publishMode.error} />
      {check.data && (
        <div className={check.data.valid ? "notice ok" : "notice error"}>
          <strong>{check.data.valid ? "检查通过" : "检查未通过"}</strong>
          <ul>
            {check.data.errors.map((e) => (
              <li key={`${e.path}-${e.message}`}>
                {e.path}：{e.message}
              </li>
            ))}
          </ul>
        </div>
      )}
      <Feedback error={check.error} />
      {simulate.data && (
        <div className="notice">
          <strong>模拟结果</strong>
          <ul>
            {simulate.data.steps.map((step, index) => {
              const item = step as {
                node_key?: string;
                node_name?: string;
                executor?: string;
                terminal?: boolean;
              };
              return (
                <li key={item.node_key ?? index}>
                  {index + 1}. {item.node_name} · {item.executor}
                  {item.terminal ? "（终止）" : ""}
                </li>
              );
            })}
            {simulate.data.warnings.map((w) => (
              <li key={w}>{w}</li>
            ))}
          </ul>
          <p className="muted text-sm">不写入正式记录，也不调用外部工具。</p>
        </div>
      )}
      <Feedback error={simulate.error} />
      {publish.data && <p className="notice ok">已发布为版本快照。</p>}
      <Feedback error={publish.error} />
      {tab === "views" ? (
        <div className="designer-layout">
          <aside className="view-list-panel">
            <div className="row justify-between mb-3">
              <strong>视图列表</strong>
              <Button variant="outline" onClick={addView}>
                <Plus size={15} />
                新增视图
              </Button>
            </div>
            <ul className="view-list">
              {draft.views.map((item, index) => (
                <li
                  key={item.key}
                  className={index === active ? "active" : ""}
                  draggable
                  onDragStart={(e) => e.dataTransfer.setData("text/view-index", String(index))}
                  onDragOver={(e) => e.preventDefault()}
                  onDrop={(e) => {
                    e.preventDefault();
                    const from = Number(e.dataTransfer.getData("text/view-index"));
                    if (!Number.isNaN(from)) moveView(from, index);
                  }}
                >
                  <button type="button" onClick={() => setActive(index)}>
                    {item.name || item.key}
                    <span className="muted mono">{item.key}</span>
                  </button>
                </li>
              ))}
            </ul>
            <div className="row gap-2 mt-3 wrap">
              <Button variant="outline" onClick={copyView}>
                <Copy size={15} />
                复制视图
              </Button>
              <Button
                variant="outline"
                className="negative"
                disabled={draft.views.length <= 1}
                onClick={removeView}
              >
                <Trash2 size={15} />
                删除视图
              </Button>
            </div>
            <p className="muted text-sm mt-3">拖动视图可调整项目内导航顺序。</p>
          </aside>
          <section className="view-detail-panel">
            <ViewDesigner view={view} views={draft.views} onChange={updateView} />
          </section>
        </div>
      ) : (
        <FlowDesigner
          templateId={templateId}
          draft={draft}
          flowIndex={flowIndex}
          setFlowIndex={setFlowIndex}
          onChange={mutate}
        />
      )}
    </>
  );
}
