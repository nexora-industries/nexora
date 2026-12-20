import { useQuery } from "@tanstack/react-query";
import { ArrowLeft, Play, RotateCcw, X } from "lucide-react";
import { useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, type Models as Schema, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

const statusText: Record<string, string> = {
  queued: "排队中",
  in_progress: "运行中",
  waiting_approval: "等待批准",
  success: "成功",
  failure: "失败",
  cancelled: "已取消",
  skipped: "已跳过",
  running: "运行中",
};

const triggerText: Record<string, string> = {
  push: "推送",
  pull_request: "合并请求",
  tag: "标签",
  manual: "手动",
  schedule: "定时",
  retry: "重跑",
};

const defaultYaml = `name: ci
on:
  manual: true
  push:
    branches: ["main"]
jobs:
  build:
    script: |
      echo "building $NEXORA_COMMIT"
  test:
    needs: [build]
    run: echo "test passed"
`;


type TestReportCase = {
  name?: string;
  classname?: string;
  status: string;
  time_seconds?: number;
  message?: string;
};

type TestReport = {
  file: string;
  name?: string;
  tests: number;
  passed: number;
  failures: number;
  errors: number;
  skipped: number;
  duration_seconds?: number;
  cases?: TestReportCase[];
  error?: string;
};

function TestReports({ result }: { result: unknown }) {
  const reports =
    ((result as { test_reports?: TestReport[] } | null)?.test_reports ?? []);
  if (reports.length === 0) return null;
  return (
    <div className="detail-section">
      <h4>测试报告</h4>
      {reports.map((report, index) => (
        <div key={`${report.file}-${index}`} className="repo-comment">
          <p className="text-sm">
            <strong>{report.name || report.file}</strong>
            {' · '}共 {report.tests} 项，通过 {report.passed}，失败 {report.failures}，错误{' '}
            {report.errors}，跳过 {report.skipped}
            {report.duration_seconds != null ? ` · ${report.duration_seconds}s` : ''}
          </p>
          {report.error && <p className="negative text-sm">{report.error}</p>}
          {report.cases && report.cases.length > 0 && (
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>用例</th>
                    <th>状态</th>
                    <th>耗时</th>
                    <th>信息</th>
                  </tr>
                </thead>
                <tbody>
                  {report.cases.map((item, caseIndex) => (
                    <tr key={`${item.classname}-${item.name}-${caseIndex}`}>
                      <td>
                        {item.classname ? `${item.classname} · ` : ''}
                        {item.name || '未命名'}
                      </td>
                      <td>
                        {item.status === 'passed'
                          ? '通过'
                          : item.status === 'failure'
                            ? '失败'
                            : item.status === 'error'
                              ? '错误'
                              : item.status === 'skipped'
                                ? '跳过'
                                : item.status}
                      </td>
                      <td>{item.time_seconds != null ? `${item.time_seconds}s` : '—'}</td>
                      <td>{item.message || '—'}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

export function PipelinesPanel({
  repoId,
  canManage,
  canRun,
}: {
  repoId: string;
  canManage: boolean;
  canRun: boolean;
}) {
  const [name, setName] = useState("ci");
  const [yaml, setYaml] = useState(defaultYaml);
  const [preview, setPreview] = useState<Schema["PipelinePreview"] | null>(null);
  const [selectedRun, setSelectedRun] = useState<string | null>(null);
  const save = useSave(undefined, ["pipelines"], ["pipeline-runs"], ["pipeline-run"]);
  const pipelines = useQuery({
    queryKey: ["pipelines", repoId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/pipelines", { params: { path: { id: repoId } } }))
        .data ?? [],
  });
  const runs = useQuery({
    queryKey: ["pipeline-runs", repoId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/runs", { params: { path: { id: repoId } } })).data ??
      [],
  });
  const detail = useQuery({
    queryKey: ["pipeline-run", repoId, selectedRun],
    queryFn: async () => {
      if (!selectedRun) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/runs/{run_id}", {
          params: { path: { id: repoId, run_id: selectedRun } },
        })
      ).data;
    },
    enabled: Boolean(selectedRun),
  });
  if (selectedRun) {
    return (
      <div className="repo-panel">
        <button type="button" className="link-button" onClick={() => setSelectedRun(null)}>
          <ArrowLeft size={14} /> 返回运行列表
        </button>
        <Feedback error={detail.error} loading={detail.isPending} />
        {detail.data && (
          <div className="repo-issue">
            <div className="row gap-2">
              <h3>
                {detail.data.pipeline_name} #{detail.data.run_number}
              </h3>
              <span className="status">
                {statusText[detail.data.status] ?? detail.data.status}
              </span>
              <span className="muted text-sm">
                {triggerText[detail.data.trigger_kind] ?? detail.data.trigger_kind} ·{" "}
                {detail.data.commit_oid.slice(0, 10)}
              </span>
            </div>
            <p className="muted text-sm">
              分支 {detail.data.branch || "—"} · 创建于 {formatTime(detail.data.created_at)}
              {detail.data.finished_at ? ` · 完成于 ${formatTime(detail.data.finished_at)}` : ""}
            </p>
            <div className="row gap-2">
              {canRun && (detail.data.status === "queued" || detail.data.status === "in_progress") && (
                <Button
                  variant="outline"
                  onClick={() =>
                    save.mutate(async () => {
                      await api.POST("/api/v1/repositories/{id}/runs/{run_id}/cancel", {
                        params: { path: { id: repoId, run_id: selectedRun } },
                      });
                    })
                  }
                >
                  <X size={14} />
                  取消运行
                </Button>
              )}
              {canRun && detail.data.status !== "queued" && detail.data.status !== "in_progress" && (
                <Button
                  variant="outline"
                  onClick={() =>
                    save.mutate(async () => {
                      const res = await api.POST("/api/v1/repositories/{id}/runs/{run_id}/retry", {
                        params: { path: { id: repoId, run_id: selectedRun } },
                      });
                      if (res.data?.run_id) setSelectedRun(res.data.run_id);
                    })
                  }
                >
                  <RotateCcw size={14} />
                  重跑
                </Button>
              )}
            </div>
            <h3>任务</h3>
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>任务</th>
                    <th>状态</th>
                    <th>尝试</th>
                    <th>依赖</th>
                    <th>开始</th>
                    <th>结束</th>
                  </tr>
                </thead>
                <tbody>
                  {detail.data.jobs.map((job) => (
                    <tr key={job.id}>
                      <td>{job.name}</td>
                      <td>{statusText[job.status] ?? job.status}</td>
                      <td>{job.attempt}</td>
                      <td>{job.needs.join("、") || "—"}</td>
                      <td>{job.started_at ? formatTime(job.started_at) : "—"}</td>
                      <td>{job.finished_at ? formatTime(job.finished_at) : "—"}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            {detail.data.artifacts.length > 0 && (
              <>
                <h3>制品</h3>
                <div className="record-table">
                  <table>
                    <thead>
                      <tr>
                        <th>名称</th>
                        <th>大小</th>
                        <th>摘要</th>
                        <th>保留至</th>
                      </tr>
                    </thead>
                    <tbody>
                      {detail.data.artifacts.map((artifact) => (
                        <tr key={artifact.id}>
                          <td>
                            <a
                              href={`/api/v1/repositories/${repoId}/artifacts/${artifact.id}`}
                              target="_blank"
                              rel="noreferrer"
                            >
                              {artifact.name}
                            </a>
                          </td>
                          <td>{artifact.size}</td>
                          <td className="mono">{artifact.sha256.slice(0, 12)}</td>
                          <td>{artifact.expires_at ? formatTime(artifact.expires_at) : "长期"}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
              </>
            )}
            <h3>日志</h3>
            {detail.data.attempts.length === 0 && <p className="muted text-sm">暂无日志</p>}
            {detail.data.attempts.map((attempt) => (
              <details key={`${attempt.job_id}-${attempt.attempt}`} className="repo-comment">
                <summary>
                  {attempt.job_name} · 第 {attempt.attempt} 次 · {statusText[attempt.status] ?? attempt.status}
                </summary>
                <pre className="repo-file">{attempt.logs || "（无输出）"}</pre>
                <TestReports result={attempt.result} />
              </details>
            ))}
            <Feedback error={save.error} />
          </div>
        )}
      </div>
    );
  }
  return (
    <div className="repo-panel">
      <Feedback error={save.error} />
      <div className="repo-issue">
        <h3>流水线定义</h3>
        <p className="muted text-sm">
          YAML 定义保存为不可变版本；触发支持 push、pull_request、tag、manual 与 schedule，
          任务支持 needs、matrix、steps/run、timeout_seconds、retries、allow_failure、artifacts
          与 reports（JUnit XML 测试报告）、cache（默认分支缓存）、resources（CPU/内存上限）、pool（资源池名称或 ID）。
        </p>
        {pipelines.data && pipelines.data.length > 0 && (
          <div className="row gap-2">
            {pipelines.data.map((pipeline) => (
              <Button
                key={pipeline.id}
                variant="outline"
                onClick={() => {
                  setName(pipeline.name);
                  setYaml(pipeline.yaml);
                  setPreview(null);
                }}
              >
                {pipeline.name} · v{pipeline.version}
              </Button>
            ))}
          </div>
        )}
        <div className="row gap-2">
          <label>
            名称
            <input value={name} onChange={(event) => setName(event.target.value)} disabled={!canManage} />
          </label>
        </div>
        <textarea
          aria-label="流水线 YAML"
          className="repo-rules mono"
          rows={16}
          value={yaml}
          onChange={(event) => setYaml(event.target.value)}
          readOnly={!canManage}
        />
        <div className="row gap-2">
          {canManage && (
            <>
              <Button
                disabled={save.isPending}
                onClick={() =>
                  save.mutate(async () => {
                    const res = await api.POST("/api/v1/repositories/{id}/pipeline-validate", {
                      params: { path: { id: repoId } },
                      body: { yaml },
                    });
                    setPreview(res.data ?? null);
                  })
                }
              >
                校验并预览依赖
              </Button>
              <Button
                disabled={save.isPending}
                onClick={() =>
                  save.mutate(async () => {
                    await api.PUT("/api/v1/repositories/{id}/pipelines/{name}", {
                      params: { path: { id: repoId, name } },
                      body: { yaml },
                    });
                  })
                }
              >
                保存定义
              </Button>
            </>
          )}
          {canRun && (
            <Button
              variant="outline"
              disabled={save.isPending}
              onClick={() =>
                save.mutate(async () => {
                  const res = await api.POST("/api/v1/repositories/{id}/pipelines/{name}/runs", {
                    params: { path: { id: repoId, name } },
                    body: {},
                  });
                  if (res.data?.run_id) setSelectedRun(res.data.run_id);
                })
              }
            >
              <Play size={14} />
              手动运行
            </Button>
          )}
        </div>
        {preview && (
          <div className="notice">
            <strong>任务依赖预览</strong>
            <ul>
              {preview.jobs.map((job) => (
                <li key={job.name}>
                  {job.name}
                  {job.needs.length > 0 ? ` ← ${job.needs.join("、")}` : "（无依赖）"}
                </li>
              ))}
            </ul>
          </div>
        )}
      </div>
      <div className="repo-issue">
        <h3>运行</h3>
        <Feedback error={runs.error} loading={runs.isPending} />
        <div className="record-table">
          <table>
            <thead>
              <tr>
                <th>流水线</th>
                <th>编号</th>
                <th>触发</th>
                <th>分支</th>
                <th>状态</th>
                <th>提交</th>
                <th>创建</th>
              </tr>
            </thead>
            <tbody>
              {runs.data?.map((run) => (
                <tr key={run.id}>
                  <td>
                    <button type="button" className="link-button" onClick={() => setSelectedRun(run.id)}>
                      {run.pipeline_name}
                    </button>
                  </td>
                  <td>#{run.run_number}</td>
                  <td>{triggerText[run.trigger_kind] ?? run.trigger_kind}</td>
                  <td className="mono">{run.branch || run.tag || "—"}</td>
                  <td>{statusText[run.status] ?? run.status}</td>
                  <td className="mono">{run.commit_oid.slice(0, 10)}</td>
                  <td>{formatTime(run.created_at)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {runs.data?.length === 0 && <p className="text-center p-8 muted">暂无运行</p>}
        </div>
      </div>
    </div>
  );
}
