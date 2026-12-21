import { QueryClient, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import createClient from "openapi-fetch";
import type { components, paths } from "./schema";
export type Models = components["schemas"];
export type ApiFailure = Error & { code?: string; detail?: Record<string, unknown> };
export const createCache = () =>
  new QueryClient({
    defaultOptions: { queries: { retry: false, staleTime: 0 } },
  });
export const cache = createCache();
export const api = createClient<paths>({
  fetch: async (request) => {
    const res = await fetch(request, { signal: AbortSignal.timeout(15000) });
    if (res.ok) return res;
    const path = new URL(request.url).pathname;
    if (res.status === 401 && path.endsWith("/me")) return res;
    if ((res.status === 401 || res.status === 403) && !path.endsWith("/sessions")) {
      void cache.invalidateQueries({ queryKey: ["me"] });
    }
    const error = (await res.json().catch(() => ({}))) as {
      message?: string;
      code?: string;
      field_errors?: { message?: string }[];
      blockers?: (string | { message?: string })[];
      [key: string]: unknown;
    };
    const ref = res.status >= 500 ? ` · ${res.headers.get("x-request-id")}` : "";
    let message = error.message || "请求失败";
    if (typeof error.reason === "string" && error.reason.trim()) {
      message += `：${error.reason}`;
    }
    if (Array.isArray(error.field_errors) && error.field_errors.length) {
      const reasons = error.field_errors.map((item) => item.message).filter(Boolean);
      if (reasons.length) message += `：${reasons.join("；")}`;
    }
    if (Array.isArray(error.blockers) && error.blockers.length) {
      const reasons = error.blockers
        .map((item) => (typeof item === "string" ? item : item.message))
        .filter(Boolean);
      if (reasons.length) message += `：${reasons.join("；")}`;
    }
    const failure = new Error(message + ref) as ApiFailure;
    failure.code = error.code;
    failure.detail = error;
    throw failure;
  },
});
export function useSession() {
  return useQuery({
    queryKey: ["me"],
    queryFn: async () => (await api.GET("/api/v1/me")).data ?? null,
    staleTime: 60_000,
    refetchOnWindowFocus: true,
  });
}
export function useOptions(enabled = true) {
  return useQuery({
    queryKey: ["options"],
    queryFn: async () => (await api.GET("/api/v1/role-options")).data,
    enabled,
  });
}
export function useSave(onSuccess?: () => void, ...queryKeys: unknown[][]) {
  const workspace = useQueryClient();
  return useMutation({
    mutationFn: (run: () => Promise<unknown>) => run(),
    onSuccess: async () => {
      await Promise.all(
        queryKeys.map((queryKey) => workspace.invalidateQueries({ queryKey })),
      );
      onSuccess?.();
    },
  });
}
