import { Search, X } from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useRef } from "react";
import { Button } from "./ui/button";

export function Feedback({ error, loading = false }: { error: Error | null; loading?: boolean }) {
  if (error)
    return (
      <p role="alert" className="my-3 text-sm negative">
        {error.message}
      </p>
    );
  return loading ? <p className="p-5 muted">加载中…</p> : null;
}
export function Badge({ active }: { active: boolean }) {
  return <span className={active ? "status enabled" : "status"}>{active ? "已启用" : "已停用"}</span>;
}
export function RecordFilters({
  subject,
  placeholder,
  search,
  onSearch,
  filter,
  onFilter,
  count,
  scope = false,
  options,
  extra,
}: {
  subject: string;
  placeholder: string;
  search: string;
  onSearch: (value: string) => void;
  filter: string;
  onFilter: (value: string) => void;
  count?: number;
  scope?: boolean;
  options?: { value: string; label: string }[];
  extra?: ReactNode;
}) {
  return (
    <>
      <div className="inputIcon">
        <Search />
        <input
          type="search"
          aria-label={`搜索${subject}`}
          placeholder={placeholder}
          value={search}
          onChange={(e) => onSearch(e.target.value)}
        />
      </div>
      {extra}
      <select
        aria-label={`筛选${subject}${scope ? "作用域" : "状态"}`}
        value={filter}
        onChange={(e) => onFilter(e.target.value)}
      >
        {options ? (
          options.map((item) => (
            <option key={item.value} value={item.value}>
              {item.label}
            </option>
          ))
        ) : scope ? (
          <>
            <option value="all">全部作用域</option>
            <option value="tenant">租户</option>
            <option value="project">项目</option>
          </>
        ) : (
          <>
            <option value="all">全部状态</option>
            <option value="enabled">已启用</option>
            <option value="disabled">已停用</option>
          </>
        )}
      </select>
      {count !== undefined && (
        <span className="muted text-sm">
          共 {count} {subject === "成员" ? "名" : "个"}
          {subject}
        </span>
      )}
    </>
  );
}
export function Table({
  kind,
  heads,
  children,
  empty,
  emptyText = "暂无数据",
}: {
  kind:
    | "members"
    | "roles"
    | "tenants"
    | "audit"
    | "templates"
    | "projects"
    | "repositories"
    | "repository-tokens"
    | "repository-templates"
    | "repository-trash"
    | "ssh-keys"
    | "providers"
    | "models"
    | "prices"
    | "agents"
    | "documents"
    | "runners"
    | "jobs"
    | "integrations"
    | "backups";
  heads: string[];
  children: ReactNode;
  empty?: boolean;
  emptyText?: ReactNode;
}) {
  return (
    <div className="records" data-kind={kind}>
      <table>
        <thead>
          <tr>
            {heads.map((h) => (
              <th key={h}>{h}</th>
            ))}
          </tr>
        </thead>
        <tbody>{children}</tbody>
      </table>
      {empty && <div className="text-center p-10 muted">{emptyText}</div>}
    </div>
  );
}
export function Pagination({
  page,
  totalPages,
  onChange,
  label = "分页",
  className,
}: {
  page: number;
  totalPages: number;
  onChange: (page: number) => void;
  label?: string;
  className?: string;
}) {
  return (
    <nav
      aria-label={label}
      className={`pagination flex justify-end items-center gap-3${className ? ` ${className}` : ""}`}
    >
      <span className="muted text-sm mr-auto">
        第 {page} / {totalPages} 页
      </span>
      <Button variant="outline" disabled={page <= 1} onClick={() => onChange(page - 1)}>
        上一页
      </Button>
      <span aria-current="page">{page}</span>
      <Button variant="outline" disabled={page >= totalPages} onClick={() => onChange(page + 1)}>
        下一页
      </Button>
    </nav>
  );
}
export function Modal({
  title,
  children,
  close,
  onSave,
  error,
  busy,
  submit = "保存",
}: {
  title: string;
  children: ReactNode;
  close: () => void;
  onSave?: (data: FormData) => void;
  error?: Error | null;
  busy?: boolean;
  submit?: string;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    dialog.current?.showModal();
  }, []);
  function save(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    onSave?.(new FormData(e.currentTarget));
  }
  return (
    <dialog ref={dialog} onCancel={close} aria-label={title}>
      <div className="row mb-5">
        <h2>{title}</h2>
        <Button variant="ghost" aria-label="关闭" onClick={close}>
          <X size={18} />
        </Button>
      </div>
      <form onSubmit={save} className="grid gap-4">
        {children}
        <Feedback error={error ?? null} />
        <div className="flex gap-3 justify-end">
          <Button type="button" variant="outline" onClick={close}>
            {onSave ? "取消" : "关闭"}
          </Button>
          {onSave && (
            <Button disabled={busy} type="submit">
              {submit}
            </Button>
          )}
        </div>
      </form>
    </dialog>
  );
}
export const field = (d: FormData, k: string) => String(d.get(k) ?? "");
export function Brand() {
  return (
    <div className="brand">
      <img src="/mark.svg" width="36" height="36" alt="" />
      <strong>天枢</strong>
      <span>NEXORA</span>
    </div>
  );
}
