import { api, type Models } from "../lib/api";

export function recordsQuery(projectId: string, viewKey: string, q: string, sort: string, status = "") {
  return {
    queryKey: ["records", projectId, viewKey, q, sort, status],
    queryFn: async ({ pageParam }: { pageParam: string | undefined }) => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: {
          path: { id: projectId, key: viewKey },
          query: {
            cursor: pageParam,
            limit: 20,
            q: q || undefined,
            sort,
            status: status || undefined,
          },
        },
      });
      if (!res.data) throw new Error("加载记录失败");
      return res.data;
    },
    initialPageParam: undefined as string | undefined,
    getNextPageParam: (last: Models["RecordPage"]) => last.next_cursor ?? undefined,
  };
}

export function referenceQuery(projectId: string, key: string) {
  return {
    queryKey: ["records-ref", projectId, key],
    queryFn: async () => {
      const res = await api.GET("/api/v1/projects/{id}/views/{key}/records", {
        params: { path: { id: projectId, key }, query: { limit: 100 } },
      });
      return res.data;
    },
  };
}
