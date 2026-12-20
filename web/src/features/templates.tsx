import { useMutation, useQuery } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  Check,
  ChevronDown,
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
import { type ReactNode, useEffect, useMemo, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { TemplateLayout } from "../app/template-layout";
import { Feedback, field, Modal, RecordFilters, Table } from "../components/common";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api, type Models, useSave } from "../lib/api";
import {
  actions,
  actionLabels,
  displayModes,
  fieldTypes,
  formatTime,
  htmlPreviewModes,
  maxHtmlBytes,
  roles,
  roleLabels,
} from "../lib/fields";
import type { Props } from "./members";
import { FlowDesigner, JsonEditor, type TemplateDraft } from "./flow-designer";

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
      form: view.form ?? [],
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
        plan_days: node.plan_days ?? null,
        plan_role: node.plan_role ?? null,
        instructions: node.instructions ?? "",
        executor: node.executor ?? null,
        views: (node.views ?? []).map((grant) => ({
          ...grant,
          actions: grant.actions ?? [],
          scope: grant.scope ?? "all",
        })),
        maps: node.maps ?? [],
      })),
      edges: (flow.edges ?? []).map((edge) => ({
        ...edge,
        kind: edge.kind ?? "normal",
        condition: edge.condition ?? null,
        label: edge.label ?? "",
        subflow_range: edge.subflow_range ?? null,
        on_cancel: edge.on_cancel ?? null,
      })),
      ranges: (flow.ranges ?? []).map((range) => ({
        ...range,
        description: range.description ?? "",
        input: range.input
          ? {
              ...range.input,
              required: range.input.required ?? true,
              multiple: range.input.multiple ?? false,
            }
          : null,
        node_keys: range.node_keys ?? [],
        exits: range.exits ?? [],
        preconditions: range.preconditions ?? null,
        result: range.result ?? null,
      })),
    })),
    triggers: (def?.triggers ?? []).map((trigger) => ({
      ...trigger,
      range_key: trigger.range_key ?? "full",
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

function maxBytesText(field: FieldDef) {
  const validation = field.validation;
  if (validation && typeof validation === "object" && "max_bytes" in validation) {
    const value = (validation as { max_bytes?: unknown }).max_bytes;
    return typeof value === "number" ? String(value) : "";
  }
  return "";
}

export function Templates({ me }: Props) {
  const navigate = useNavigate();
  const list = useQuery({
    queryKey: ["templates"],
    queryFn: async () => (await api.GET("/api/v1/templates")).data,
  });
  const save = useSave(undefined, ["templates"], ["template"]);
  const confirm = useConfirm();
  const [search, setSearch] = useState("");
  const [page, setPage] = useState(1);
  const pageSize = 10;
  const rows = list.data?.filter((t) =>
    `${t.name} ${t.description}`.toLowerCase().includes(search.trim().toLowerCase()),
  );
  const totalPages = Math.max(1, Math.ceil((rows?.length ?? 0) / pageSize));
  const currentPage = Math.min(page, totalPages);
  const pageRows = rows?.slice((currentPage - 1) * pageSize, currentPage * pageSize) ?? [];
  useEffect(() => {
    if (page > totalPages) setPage(totalPages);
  }, [page, totalPages]);
  const [modal, setModal] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  const [importError, setImportError] = useState("");
  return (
    <>
      <div className="record-tools">
        <RecordFilters
          subject="模板"
          placeholder="搜索模板名称或说明"
          search={search}
          onSearch={(value) => {
            setSearch(value);
            setPage(1);
          }}
          filter="all"
          onFilter={() => {}}
          count={rows?.length}
        />
        <div className="ml-auto flex gap-2">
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
      <Feedback error={list.error} loading={list.isPending} />
      <Table kind="templates" heads={["模板", "说明", "视图", "版本", "更新时间", "操作"]} empty={pageRows.length === 0}>
        {pageRows.map((t) => (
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
                  onClick={() => navigate(`/templates/${t.id}/edit/views`)}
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
                  onClick={async () => {
                    const confirmed = await confirm({
                      title: `确认删除模板「${t.name}」？`,
                      description: "已绑定项目仍保留快照。",
                      confirmText: "删除模板",
                      destructive: true,
                    });
                    if (!confirmed) return;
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
      {rows && rows.length > 0 && (
        <div className="pagination flex justify-end items-center gap-3">
          <span className="muted text-sm mr-auto">
            第 {currentPage} / {totalPages} 页
          </span>
          <Button
            variant="outline"
            disabled={currentPage <= 1}
            onClick={() => setPage(currentPage - 1)}
          >
            上一页
          </Button>
          {currentPage}
          <Button
            variant="outline"
            disabled={currentPage >= totalPages}
            onClick={() => setPage(currentPage + 1)}
          >
            下一页
          </Button>
        </div>
      )}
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
          next.ref_view = type === "record" ? field.ref_view : undefined;
          next.html_preview = type === "html" ? field.html_preview : undefined;
          next.validation = type === "html" ? field.validation : undefined;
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
      {field.type === "html" && (
        <label className="inline-default">
          预览方式
          <select
            aria-label="预览方式"
            value={field.html_preview === "interactive" ? "interactive" : "static"}
            onChange={(e) =>
              onSave({
                ...field,
                html_preview: e.target.value === "interactive" ? "interactive" : undefined,
              })
            }
          >
            {htmlPreviewModes.map((mode) => (
              <option key={mode.value} value={mode.value}>
                {mode.label}
              </option>
            ))}
          </select>
        </label>
      )}
      {field.type === "html" && (
        <label className="inline-default">
          字节上限
          <input
            aria-label="字节上限"
            type="number"
            min={1}
            max={maxHtmlBytes}
            placeholder={String(maxHtmlBytes)}
            value={maxBytesText(field)}
            onChange={(e) => {
              const raw = e.target.value.trim();
              onSave({
                ...field,
                validation: raw ? { max_bytes: Number(raw) } : undefined,
              });
            }}
          />
        </label>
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
          ) : field.type === "html" ? (
            <textarea
              className="textarea"
              rows={2}
              placeholder="可粘贴 HTML"
              value={defaultText(field)}
              onChange={(e) => onSave({ ...field, default: parseDefault(field, e.target.value) })}
            />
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

// Keep editable names out of React keys so typing does not remount the input.
const layoutKeys = new WeakMap<Models["ObjectLayout"], string>();
function layoutKey(layout: Models["ObjectLayout"]) {
  const key = layoutKeys.get(layout) ?? crypto.randomUUID();
  layoutKeys.set(layout, key);
  return key;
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
  const form = view.form ?? [];
  const customFields = fields.filter((field) => !field.system);
  const customFieldEntries = fields
    .map((field, index) => ({ field, index }))
    .filter(({ field }) => !field.system);
  const systemFieldEntries = fields
    .map((field, index) => ({ field, index }))
    .filter(({ field }) => field.system);
  const systemFieldNames = systemFieldEntries.map(({ field }) => field.name || field.key);
  const systemFieldPreview =
    systemFieldNames.slice(0, 5).join("、") +
    (systemFieldNames.length > 5 ? ` 等 ${systemFieldNames.length} 个字段` : "");
  const formKeys = form.length ? form : customFields.map((field) => field.key);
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
      form: rename ? form.map((key) => (key === old.key ? next.key : key)) : form,
    });
  }
  function toggleFormField(key: string) {
    const selected = new Set(formKeys);
    if (selected.has(key)) selected.delete(key);
    else selected.add(key);
    onChange({
      ...view,
      form: customFields.map((field) => field.key).filter((item) => selected.has(item)),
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
  function removeField(index: number, key: string) {
    onChange({
      ...view,
      fields: fields.filter((_, fieldIndex) => fieldIndex !== index),
      columns: columns.filter((column) => column !== key),
      default_columns: defaults.filter((column) => column !== key),
      form: form.filter((formKey) => formKey !== key),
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
      <section className="design-section">
        <h2>基础信息</h2>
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
      </section>

      <section className="design-section">
        <div className="section-head">
          <h2>同一业务对象的其他视图</h2>
          <Button
            variant="outline"
            onClick={() =>
              onChange({
                ...view,
                layouts: [
                  ...(view.layouts ?? []),
                  {
                    name: "布局 " + ((view.layouts?.length ?? 0) + 1),
                    display: view.display ?? "list",
                    columns: [],
                    create_form: [],
                    edit_form: [],
                  },
                ],
              })
            }
          >
            新增布局
          </Button>
        </div>
        <p className="muted text-sm">
          共享记录、流程和权限。未指定列或表单时沿用默认配置。隐藏字段仅影响展示。
        </p>
        {(view.layouts ?? []).map((layout, index) => {
          const key = layoutKey(layout);
          const update = (patch: Partial<Models["ObjectLayout"]>) => {
            const next = { ...layout, ...patch };
            layoutKeys.set(next, key);
            onChange({ ...view, layouts: view.layouts?.map((item) => (item === layout ? next : item)) });
          };
          return (
            <fieldset key={key} className="grid gap-2 p-3 rounded border">
              <div className="row gap-2">
                <input
                  aria-label="布局名称"
                  value={layout.name}
                  onChange={(e) => update({ name: e.target.value })}
                />
                <select
                  aria-label="布局展示方式"
                  value={layout.display}
                  onChange={(e) => update({ display: e.target.value })}
                >
                  {displayModes.map((mode) => (
                    <option key={mode.value} value={mode.value}>
                      {mode.label}
                    </option>
                  ))}
                </select>
                <Button
                  variant="outline"
                  onClick={() =>
                    onChange({ ...view, layouts: view.layouts?.filter((_, i) => i !== index) })
                  }
                >
                  删除布局
                </Button>
              </div>
              {(["columns", "create_form", "edit_form"] as const).map((kind) => (
                <details key={kind}>
                  <summary>
                    {{ columns: "显示列", create_form: "新建表单", edit_form: "编辑表单" }[kind]} ·{" "}
                    {layout[kind]?.length || "默认"}
                  </summary>
                  <div className="flex flex-wrap gap-3">
                    {view.fields
                      ?.filter((field) =>
                        kind === "columns" ? columns.includes(field.key) : !field.system,
                      )
                      .map((field) => {
                        const selected = layout[kind] ?? [];
                        return (
                          <label key={field.key} className="row gap-1">
                            <input
                              type="checkbox"
                              checked={selected.includes(field.key)}
                              onChange={(e) =>
                                update({
                                  [kind]: e.target.checked
                                    ? [...selected, field.key]
                                    : selected.filter((k) => k !== field.key),
                                })
                              }
                            />
                            {field.name}
                          </label>
                        );
                      })}
                  </div>
                </details>
              ))}
            </fieldset>
          );
        })}
        <details>
          <summary>审批条件</summary>
          <p className="muted text-sm">
            每条规则指定字段和阻塞提示。可选 node 限制节点，one_of 限制允许值，省略允许值时要求非空。
          </p>
          <JsonEditor
            key={JSON.stringify(view.approval_rules)}
            label="审批规则 JSON"
            value={view.approval_rules}
            placeholder='[{"field":"result","one_of":["通过"],"message":"请确认评审结论"}]'
            onChange={(value) =>
              onChange({ ...view, approval_rules: value as ViewDef["approval_rules"] })
            }
          />
        </details>
      </section>
      <section className="design-section">
        <div className="section-head">
          <h2>字段</h2>
          <Button variant="outline" onClick={addField}>
            <Plus size={15} />
            新增自定义字段
          </Button>
        </div>
        <p className="muted text-sm">
          自定义字段可直接维护；系统字段默认折叠，展开后可调整名称、必填与展示。
        </p>
        {systemFieldEntries.length > 0 && (
          <details className="field-group">
            <summary>
              <span>系统字段</span>
              <span className="tag">{systemFieldEntries.length}</span>
              <span className="field-group-preview">{systemFieldPreview}</span>
              <ChevronDown size={15} className="field-group-arrow" />
            </summary>
            <p className="muted text-sm">
              系统字段由平台维护，创建、复制和更新模板时必须完整保留；模板只能调整名称、必填与展示。
            </p>
            <div className="field-list">
              {systemFieldEntries.map(({ field: f, index: i }) => (
                <FieldRow
                  key={`${f.key}-${i}`}
                  field={f}
                  index={i}
                  system
                  onSave={(next) => saveField(i, next)}
                  onRemove={() => removeField(i, f.key)}
                />
              ))}
            </div>
          </details>
        )}
        <div className="field-list">
          {customFieldEntries.length === 0 ? (
            <p className="muted text-sm">暂无自定义字段</p>
          ) : (
            customFieldEntries.map(({ field: f, index: i }) => (
              <FieldRow
                key={`${f.key}-${i}`}
                field={f}
                index={i}
                system={false}
                onSave={(next) => saveField(i, next)}
                onRemove={() => removeField(i, f.key)}
              />
            ))
          )}
        </div>
      </section>

      <section className="design-section">
        <h2>表单</h2>
        <p className="muted text-sm">
          选择新增和编辑记录时显示的自定义字段；未配置时显示全部自定义字段。
        </p>
        <div className="check-columns">
          {customFields.map((field) => (
            <label key={field.key} className="inline-check">
              <input
                type="checkbox"
                checked={formKeys.includes(field.key)}
                onChange={() => toggleFormField(field.key)}
              />
              {field.name}
            </label>
          ))}
          {customFields.length === 0 && <span className="muted text-sm">暂无自定义字段</span>}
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

export function TemplateEditor({
  me,
  templateId,
  section,
}: {
  me: Props["me"];
  templateId: string;
  section: "views" | "flow";
}) {
  const detail = useQuery({
    queryKey: ["template", templateId],
    queryFn: async () =>
      (await api.GET("/api/v1/templates/{id}", { params: { path: { id: templateId } } })).data,
  });
  const save = useSave(undefined, ["templates"], ["template"]);
  const publishMode = useSave(undefined, ["templates"], ["template"]);
  const confirm = useConfirm();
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
    mutationFn: async ({ flowKey, rangeKey }: { flowKey?: string; rangeKey?: string }) =>
      (
        await api.POST("/api/v1/templates/{id}/simulate", {
          params: { path: { id: templateId } },
          body: {
            ...(flowKey ? { flow_key: flowKey } : {}),
            ...(rangeKey && rangeKey !== "full" ? { range_key: rangeKey } : {}),
          },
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
  const [selectedNode, setSelectedNode] = useState<string | null>(null);
  const [selectedRange, setSelectedRange] = useState<string | null>(null);
  const [requestedFlow, setRequestedFlow] = useState(0);
  const flowIndex = draft?.flows[requestedFlow] ? requestedFlow : 0;
  function switchFlow(index: number) {
    setRequestedFlow(index);
    setSelectedRange(null);
    setSelectedNode(null);
  }
  function addSubflow() {
    if (!draft) return;
    let n = draft.flows.length;
    while (draft.flows.some((f) => f.key === "subflow_" + n)) n++;
    mutate((current) => ({
      ...current,
      flows: [
        ...current.flows,
        {
          key: "subflow_" + n,
          name: "子流程 " + n,
          reusable: true,
          nodes: [],
          edges: [],
          ranges: [],
          start: null,
          input: null,
        },
      ],
    }));
    switchFlow(draft.flows.length);
  }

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
      approval_rules: [],
      key,
      name: "新视图",
      description: "",
      display: "list",
      fields: systemFields.map((f) => ({ ...f })),
      columns: ["title", "status", "updated_at"],
      default_columns: ["title", "status"],
      form: [],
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
  function selectView(key: string) {
    if (!draft) return;
    const index = draft.views.findIndex((item) => item.key === key);
    if (index >= 0) {
      setActive(index);
    }
  }
  function selectRange(key: string | null) {
    setSelectedRange(key);
    setSelectedNode(null);
  }
  function addFlowRange() {
    if (!draft) return;
    const flow = draft.flows[flowIndex];
    if (!flow) return;
    const taken = new Set((flow.ranges ?? []).map((range) => range.key));
    let n = 1;
    let key = `range_${n}`;
    while (taken.has(key)) {
      n += 1;
      key = `range_${n}`;
    }
    mutate((current) => ({
      ...current,
      flows: current.flows.map((item, index) =>
        index === flowIndex
          ? {
              ...item,
              ranges: [
                ...(item.ranges ?? []),
                {
                  key,
                  name: "新运行范围",
                  description: "",
                  start: item.start ?? item.nodes?.[0]?.key ?? "",
                  input: item.input ? { ...item.input } : null,
                  node_keys: (item.nodes ?? []).map((node) => node.key),
                  exits: [],
                  preconditions: null,
                  result: null,
                },
              ],
            }
          : item,
      ),
    }));
    setSelectedNode(null);
    setSelectedRange(key);
  }
  const templateViews = (draft?.views ?? []).map((item) => ({
    key: item.key,
    name: item.name || item.key,
  }));
  const flowRanges = (draft?.flows[flowIndex]?.ranges ?? []).map((range) => ({
    key: range.key,
    name: range.name || range.key,
  }));
  function layout(content: ReactNode) {
    return (
      <TemplateLayout
        me={me}
        templateId={templateId}
        template={detail.data}
        views={templateViews}
        activeView={view?.key}
        ranges={flowRanges}
        selectedRange={selectedRange}
        tab={section}
        canRemoveView={(draft?.views.length ?? 0) > 1}
        onView={selectView}
        onAddView={addView}
        onCopyView={copyView}
        onRemoveView={removeView}
        onMoveView={moveView}
        onSelectRange={selectRange}
        onAddRange={addFlowRange}
      >
        {content}
      </TemplateLayout>
    );
  }

  if (detail.isPending) return layout(<Feedback error={null} loading />);
  if (detail.isError) return layout(<Feedback error={detail.error} />);
  if (!draft || !view || !detail.data)
    return layout(
      <div className="empty">
        <h2>模板不存在</h2>
        <Link to="/templates">返回模板列表</Link>
      </div>,
    );
  return layout(
    <div className="template-editor-page">
      <div className="page-head editor-head">
        <div className="editor-heading">
          <h1>{detail.data.name}</h1>
          <span className="muted text-xs">
            版本 {detail.data.version} · 更新于 {formatTime(detail.data.updated_at)}
          </span>
        </div>
        <div className="editor-actions">
          {section !== "views" && draft.flows.length > 0 && (
            <>
              <select
                aria-label="切换流程图"
                value={flowIndex}
                onChange={(e) => switchFlow(Number(e.target.value))}
              >
                {draft.flows.map((f, i) => (
                  <option value={i} key={f.key}>
                    {i === 0 ? "主图" : "子图"} · {f.name}
                  </option>
                ))}
              </select>
              <Button variant="outline" onClick={addSubflow}>
                新增子流程
              </Button>
              {flowIndex > 0 && (
                <Button
                  variant="outline"
                  disabled={
                    draft.flows.some((f) =>
                      f.edges?.some((e) => e.subflow === draft.flows[flowIndex].key),
                    ) || draft.triggers.some((t) => t.target_flow === draft.flows[flowIndex].key)
                  }
                  onClick={() => {
                    mutate((current) => ({
                      ...current,
                      flows: current.flows.filter((_, i) => i !== flowIndex),
                    }));
                    switchFlow(0);
                  }}
                >
                  移除子流程
                </Button>
              )}
            </>
          )}

          <Button
            variant="ghost"
            className="editor-icon-button"
            aria-label="撤销"
            disabled={history.length === 0}
            onClick={undo}
            title="撤销"
          >
            <Undo2 size={15} />
          </Button>
          <Button
            variant="ghost"
            className="editor-icon-button"
            aria-label="重做"
            disabled={future.length === 0}
            onClick={redo}
            title="重做"
          >
            <Redo2 size={15} />
          </Button>
          <Button variant="outline" onClick={() => check.mutate(draft)}>
            <Check size={15} />
            检查
          </Button>
          <Button
            variant="outline"
            onClick={() =>
              simulate.mutate({
                flowKey: draft.flows[flowIndex]?.key,
                rangeKey: selectedRange ?? "full",
              })
            }
          >
            <PlayCircle size={15} />
            测试
          </Button>
          <Button
            variant="outline"
            onClick={async () => {
              const confirmed = await confirm({
                title: "发布模板？",
                description: "发布后将固定当前配置作为项目可绑定的快照。",
                confirmText: "发布",
              });
              if (confirmed) publish.mutate();
            }}
          >
            <Send size={15} />
            发布
          </Button>
          <Button
            variant="ghost"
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
          <p className="muted text-sm">
            范围：{simulate.data.range_name}（{simulate.data.range_key}） · 入口：
            {simulate.data.entry_node_name}
            {simulate.data.exits.length > 0 &&
              ` · 出口：${simulate.data.exits
                .map((exit) => `${exit.node}${exit.action === "*" ? "" : `/${exit.action}`}`)
                .join("、")}`}
          </p>
          <ul>
            {simulate.data.steps.map((step, index) => {
              const item = step as {
                node_key?: string;
                node_name?: string;
                executor?: string;
                terminal?: boolean;
                is_exit?: boolean;
                exit_actions?: string[];
                actions?: string[];
              };
              return (
                <li key={item.node_key ?? index}>
                  {index + 1}. {item.node_name} · {item.executor}
                  {item.actions && item.actions.length > 0 && (
                    <span className="tag">动作：{item.actions.join("、")}</span>
                  )}
                  {item.is_exit || item.terminal ? "（出口）" : ""}
                  {item.exit_actions && item.exit_actions.length > 0
                    ? ` 完成动作：${item.exit_actions.join("、")}`
                    : ""}
                </li>
              );
            })}
            {simulate.data.warnings.map((w) => (
              <li key={w}>{w}</li>
            ))}
          </ul>
          {simulate.data.outputs.length > 0 && (
            <p className="muted text-sm">
              模拟输出节点：
              {simulate.data.outputs
                .map((output) => {
                  const item = output as { node_name?: string; node_key?: string };
                  return item.node_name ?? item.node_key ?? "";
                })
                .join("、")}
            </p>
          )}
          {simulate.data.writeback ? (
            <p className="muted text-sm">
              写回结果：<code>{JSON.stringify(simulate.data.writeback)}</code>
            </p>
          ) : null}
          <p className="muted text-sm">不写入正式记录，也不调用外部工具。</p>
        </div>
      )}
      <Feedback error={simulate.error} />
      {publish.data && <p className="notice ok">已发布为版本快照。</p>}
      <Feedback error={publish.error} />
      {section === "views" ? (
        <section className="view-detail-panel">
          <ViewDesigner view={view} views={draft.views} onChange={updateView} />
        </section>
      ) : (
        <FlowDesigner
          key={flowIndex}
          flowIndex={flowIndex}
          templateId={templateId}
          draft={draft}
          onChange={mutate}
          selectedNode={selectedNode}
          selectedRange={selectedRange}
          onSelectNode={setSelectedNode}
          onSelectRange={setSelectedRange}
        />
      )}
    </div>,
  );
}
