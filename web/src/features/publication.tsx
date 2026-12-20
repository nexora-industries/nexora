import { useQuery } from "@tanstack/react-query";
import { Feedback } from "../components/common";
import { api } from "../lib/api";

export function PublicationPanel({ repoId }: { repoId: string }) {
  const review = useQuery({
    queryKey: ["repository-publication-review", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/publication-review", {
          params: { path: { id: repoId } },
        })
      ).data,
  });
  return (
    <div className="repo-settings">
      <h3>公开前检查</h3>
      <p className="muted text-sm">
        公开后代码、议题、合并请求、Wiki 和发行附件将可被匿名只读访问；项目关联、内部记录、执行日志、成员授权与安全告警仍按各自权限读取。
      </p>
      <Feedback error={review.error} loading={review.isPending} />
      {review.data && (
        <>
          <p className="text-sm">{review.data.ready ? "当前满足公开条件。" : "当前存在公开阻塞项。"}</p>
          <p className="muted text-sm">
            开放内容：议题 {review.data.issues}、合并请求 {review.data.pull_requests}、Wiki{" "}
            {review.data.wiki_pages}、已发布发行版 {review.data.releases}、发行附件{" "}
            {review.data.release_assets}；关联项目 {review.data.linked_projects} 个。
          </p>
          {review.data.blockers.length > 0 && (
            <ul className="text-sm">
              {review.data.blockers.map((blocker) => (
                <li key={blocker}>{blocker}</li>
              ))}
            </ul>
          )}
        </>
      )}
    </div>
  );
}
