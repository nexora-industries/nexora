import type { Models } from "./api";

export const roles = ["owner", "editor", "viewer", "guest"];
export const roleLabels: Record<string, string> = {
  owner: "所有者",
  editor: "编辑者",
  viewer: "查看者",
  guest: "访客",
};
export const actions = ["view", "create", "update", "submit", "return", "approve"];
export const actionLabels: Record<string, string> = {
  view: "查看",
  create: "新增",
  update: "修改",
  submit: "提交",
  return: "退回",
  approve: "通过",
  delete: "删除",
  claim: "认领",
  transfer: "转交",
  terminate: "终止流程",
  takeover: "人工接管",
  fail: "标记失败",
  retry: "重试",
};
export const taskStatusLabels: Record<string, string> = {
  pending: "待处理",
  claimed: "已认领",
  completed: "已完成",
  cancelled: "已取消",
};
export const taskModeLabels: Record<string, string> = {
  direct: "直接办理",
  claim: "单人认领",
  countersign: "多人会签",
};
export const waitKindLabels: Record<string, string> = {
  person: "等待人员",
  credential: "等待凭证",
  external: "外部依赖",
  subtask: "子任务",
};
export const fieldTypes: { value: string; label: string }[] = [
  { value: "text", label: "文本" },
  { value: "html", label: "HTML" },
  { value: "number", label: "数值" },
  { value: "date", label: "日期" },
  { value: "boolean", label: "布尔" },
  { value: "select", label: "单选" },
  { value: "multiselect", label: "多选" },
  { value: "member", label: "成员" },
  { value: "record", label: "记录引用" },
];
export const htmlPreviewModes = [
  { value: "static", label: "静态预览" },
  { value: "interactive", label: "交互预览" },
];
export const defaultHtmlPreview = "static";
export const maxHtmlBytes = 1024 * 1024;
export function htmlPreviewLabel(value?: string | null) {
  const mode = value || defaultHtmlPreview;
  return htmlPreviewModes.find((item) => item.value === mode)?.label ?? mode;
}
export function htmlByteLength(value: string) {
  return new TextEncoder().encode(value).length;
}
export function htmlLimit(field: Models["FieldDef"]) {
  const validation = field.validation;
  const raw =
    validation && typeof validation === "object" && "max_bytes" in validation
      ? (validation as { max_bytes?: unknown }).max_bytes
      : undefined;
  return typeof raw === "number" && Number.isInteger(raw) && raw > 0
    ? Math.min(raw, maxHtmlBytes)
    : maxHtmlBytes;
}
export const displayModes = [
  { value: "list", label: "列表" },
  { value: "grid", label: "网格" },
  { value: "tree", label: "树形" },
];
export const statusLabels: Record<string, string> = {
  draft: "草稿",
  submitted: "已提交",
  returned: "已退回",
  approved: "已通过",
  archived: "已归档",
};
export function fieldTypeLabel(type: string) {
  return fieldTypes.find((t) => t.value === type)?.label ?? type;
}
export function displayModeLabel(value: string) {
  return displayModes.find((d) => d.value === value)?.label ?? value;
}
export function formatTime(value?: string | null) {
  if (!value) return "—";
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}
export function displayValue(
  field: Models["FieldDef"],
  value: unknown,
  members: Map<string, string>,
): string {
  if (value === null || value === undefined || value === "") return "—";
  switch (field.type) {
    case "boolean":
      return value ? "是" : "否";
    case "member":
      return members.get(String(value)) ?? String(value);
    case "record":
      return String(value).slice(0, 8);
    case "multiselect":
      return Array.isArray(value) ? value.join("、") : String(value);
    case "date":
      return formatTime(String(value));
    case "html":
      return String(value).trim() ? "预览" : "—";
    default:
      return String(value);
  }
}
