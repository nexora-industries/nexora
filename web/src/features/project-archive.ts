import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useConfirm } from "../components/dialog-provider";
import { api, type Models } from "../lib/api";

type Project = Pick<Models["ProjectSummary"], "id" | "name" | "archived">;

export function useProjectArchive() {
  const client = useQueryClient();
  const confirm = useConfirm();
  const mutation = useMutation({
    mutationFn: async ({ id, archived }: Project) => {
      await api.PATCH("/api/v1/projects/{id}", {
        params: { path: { id } },
        body: { archived: !archived },
      });
    },
    onSuccess: async (_, { id }) => {
      await Promise.all([
        client.invalidateQueries({ queryKey: ["projects"] }),
        client.invalidateQueries({ queryKey: ["project", id] }),
        client.invalidateQueries({ queryKey: ["views", id] }),
        client.invalidateQueries({ queryKey: ["project-plan", id] }),
        client.invalidateQueries({ queryKey: ["project-plan-overview", id] }),
        client.invalidateQueries({ queryKey: ["dashboard"] }),
      ]);
    },
  });

  async function request(project: Project) {
    const { archived, name } = project;
    const confirmed = await confirm({
      title: archived ? "取消归档该项目？" : "归档该项目？",
      description: archived
        ? `取消归档后，「${name}」将恢复编辑和新增记录。`
        : `归档后，「${name}」将变为只读，不能新增或修改记录。可在「已归档」中取消归档。`,
      confirmText: archived ? "取消归档" : "归档项目",
      cancelText: archived ? "返回" : "取消",
      destructive: !archived,
    });
    if (confirmed) mutation.mutate(project);
  }

  return { ...mutation, request };
}
