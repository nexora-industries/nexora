import { useQueries, useQuery } from "@tanstack/react-query";
import { api, type Models } from "../lib/api";

export type AgentBindingOption = {
  binding: Models["BindingView"];
  label: string;
};

/**
 * 当前成员可用的智能体授权：个人助手 + 可进入项目的助手。
 * 只列 chat / field_edit 等指定用途的授权，是否可执行由 binding.runnable 决定。
 */
export function useAvailableBindings(purpose: "chat" | "field_edit"): {
  options: AgentBindingOption[];
  isPending: boolean;
} {
  const personal = useQuery({
    queryKey: ["agent-binding-options", "personal", purpose],
    queryFn: async () =>
      (
        await api.GET("/api/v1/me/agent-bindings", {
          params: { query: { purpose } },
        })
      ).data ?? [],
  });
  const projects = useQuery({
    queryKey: ["agent-binding-options", "projects"],
    queryFn: async () => (await api.GET("/api/v1/projects")).data ?? [],
  });
  const projectQueries = useQueries({
    queries: (projects.data ?? []).map((project) => ({
      queryKey: ["agent-binding-options", "project", project.id, purpose],
      queryFn: async () =>
        (
          await api.GET("/api/v1/projects/{project}/agent-bindings", {
            params: { path: { project: project.id }, query: { purpose } },
          })
        ).data ?? [],
    })),
  });
  const options: AgentBindingOption[] = [];
  for (const binding of personal.data ?? []) {
    options.push({ binding, label: `个人 · ${binding.agent_name}` });
  }
  projectQueries.forEach((query, index) => {
    const project = projects.data?.[index];
    if (!project) return;
    for (const binding of query.data ?? []) {
      options.push({ binding, label: `${project.name} · ${binding.agent_name}` });
    }
  });
  const isPending =
    personal.isPending ||
    projects.isPending ||
    projectQueries.some((query) => query.isPending);
  return { options, isPending };
}

export function AgentPicker({
  options,
  value,
  onChange,
  label = "智能体",
  disabled = false,
  placeholder = "选择智能体",
}: {
  options: AgentBindingOption[];
  value: string;
  onChange: (value: string) => void;
  label?: string;
  disabled?: boolean;
  placeholder?: string;
}) {
  return (
    <label className="aw-model">
      <select
        aria-label={label}
        value={value}
        disabled={disabled}
        onChange={(event) => onChange(event.target.value)}
      >
        <option value="">{placeholder}</option>
        {options.map((option) => (
          <option key={option.binding.id} value={option.binding.id}>
            {option.label}
            {option.binding.agent_version ? ` v${option.binding.agent_version}` : ""}
            {option.binding.runnable ? "" : "（授权未就绪）"}
          </option>
        ))}
      </select>
    </label>
  );
}
