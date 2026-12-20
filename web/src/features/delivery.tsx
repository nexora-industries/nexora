import { useQuery } from "@tanstack/react-query";
import { useEffect, useState } from "react";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { api, useSave } from "../lib/api";
import { formatTime } from "../lib/fields";

const releaseStatusText: Record<string, string> = {
  draft: "草稿",
  published: "已发布",
  withdrawn: "已撤回",
};

const deploymentStatusText: Record<string, string> = {
  pending_approval: "等待批准",
  pending_execution: "等待执行",
  running: "执行中",
  success: "已部署",
  failure: "失败",
  cancelled: "已取消",
};

export function DeliveryPanel({
  repoId,
  canManage,
}: {
  repoId: string;
  canManage: boolean;
}) {
  const [section, setSection] = useState<"releases" | "deployments">("releases");
  const [selectedRelease, setSelectedRelease] = useState<string | null>(null);
  const [selectedDeployment, setSelectedDeployment] = useState<string | null>(null);
  const [tagName, setTagName] = useState("");
  const [releaseName, setReleaseName] = useState("");
  const [releaseBody, setReleaseBody] = useState("");
  const [prerelease, setPrerelease] = useState(false);
  const [envName, setEnvName] = useState("");
  const [envKind, setEnvKind] = useState("staging");
  const [envApprovals, setEnvApprovals] = useState("1");
  const [envDescription, setEnvDescription] = useState("");
  const [envImage, setEnvImage] = useState("");
  const [envCommand, setEnvCommand] = useState("");
  const [envTimeout, setEnvTimeout] = useState("300");
  const [envPool, setEnvPool] = useState("");
  const [envApprovers, setEnvApprovers] = useState("");
  const [editingEnvironmentId, setEditingEnvironmentId] = useState<string | null>(null);
  const [deployEnv, setDeployEnv] = useState("");
  const [deployRelease, setDeployRelease] = useState("");
  const [deployCommit, setDeployCommit] = useState("");
  const [variableRows, setVariableRows] = useState<
    Array<{ key: string; value: string; secret: boolean }>
  >([]);
  const save = useSave(undefined, ["releases"], ["release"], ["environments"], ["environment-variables"], ["deployments"], ["deployment"]);
  const releases = useQuery({
    queryKey: ["releases", repoId],
    queryFn: async () =>
      (await api.GET("/api/v1/repositories/{id}/releases", { params: { path: { id: repoId } } }))
        .data ?? [],
  });
  const releaseDetail = useQuery({
    queryKey: ["release", repoId, selectedRelease],
    queryFn: async () => {
      if (!selectedRelease) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/releases/{release_id}", {
          params: { path: { id: repoId, release_id: selectedRelease } },
        })
      ).data;
    },
    enabled: Boolean(selectedRelease),
  });
  const environments = useQuery({
    queryKey: ["environments", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/environments", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  const selectedEnvironment = environments.data?.find(
    (environment) => environment.name === deployEnv,
  );
  const environmentVariables = useQuery({
    queryKey: ["environment-variables", repoId, selectedEnvironment?.id],
    queryFn: async () => {
      if (!selectedEnvironment) return [];
      return (
        await api.GET(
          "/api/v1/repositories/{id}/environments/{environment_id}/variables",
          {
            params: {
              path: { id: repoId, environment_id: selectedEnvironment.id },
            },
          },
        )
      ).data ?? [];
    },
    enabled: canManage && Boolean(selectedEnvironment),
  });
  useEffect(() => {
    if (environmentVariables.data) {
      setVariableRows(
        environmentVariables.data.map((variable) => ({
          key: variable.key,
          value: variable.value ?? "",
          secret: variable.secret,
        })),
      );
    }
  }, [environmentVariables.data]);
  const deployments = useQuery({
    queryKey: ["deployments", repoId],
    queryFn: async () =>
      (
        await api.GET("/api/v1/repositories/{id}/deployments", {
          params: { path: { id: repoId } },
        })
      ).data ?? [],
  });
  const deploymentDetail = useQuery({
    queryKey: ["deployment", repoId, selectedDeployment],
    queryFn: async () => {
      if (!selectedDeployment) return null;
      return (
        await api.GET("/api/v1/repositories/{id}/deployments/{deployment_id}", {
          params: { path: { id: repoId, deployment_id: selectedDeployment } },
        })
      ).data;
    },
    enabled: Boolean(selectedDeployment),
  });
  const publishedReleases = releases.data?.filter((release) => release.status === "published") ?? [];
  return (
    <div className="repo-panel">
      <Feedback error={save.error} />
      <div className="row gap-2">
        <Button
          variant={section === "releases" ? "default" : "outline"}
          onClick={() => setSection("releases")}
        >
          发行版
        </Button>
        <Button
          variant={section === "deployments" ? "default" : "outline"}
          onClick={() => setSection("deployments")}
        >
          环境与部署
        </Button>
      </div>
      {section === "releases" && (
        <>
          <div className="repo-issue">
            <h3>创建发行版草稿</h3>
            <p className="muted text-sm">
              支标签已存在，或输入尚不存在的标签和目标提交；发布后自动生成源码归档与校验值并锁定标签。
            </p>
            <div className="row gap-2">
              <label>
                标签
                <input value={tagName} onChange={(event) => setTagName(event.target.value)} />
              </label>
              <label>
                名称
                <input
                  value={releaseName}
                  onChange={(event) => setReleaseName(event.target.value)}
                />
              </label>
              <label className="row gap-1">
                <input
                  type="checkbox"
                  checked={prerelease}
                  onChange={(event) => setPrerelease(event.target.checked)}
                />
                预发布
              </label>
            </div>
            <textarea
              aria-label="发行说明"
              className="repo-rules"
              rows={3}
              value={releaseBody}
              onChange={(event) => setReleaseBody(event.target.value)}
              placeholder="发行说明"
            />
            {canManage && (
              <Button
                disabled={save.isPending || !tagName.trim()}
                onClick={() =>
                  save.mutate(async () => {
                    const response = await api.POST("/api/v1/repositories/{id}/releases", {
                      params: { path: { id: repoId } },
                      body: {
                        tag_name: tagName,
                        name: releaseName,
                        body: releaseBody,
                        prerelease,
                      },
                    });
                    if (response.data?.release_id) setSelectedRelease(response.data.release_id);
                    setTagName("");
                    setReleaseName("");
                    setReleaseBody("");
                    setPrerelease(false);
                  })
                }
              >
                创建草稿
              </Button>
            )}
          </div>
          {selectedRelease && (
            <div className="repo-issue">
              <button
                type="button"
                className="link-button"
                onClick={() => setSelectedRelease(null)}
              >
                返回发行版列表
              </button>
              <Feedback
                error={releaseDetail.error}
                loading={releaseDetail.isPending}
              />
              {releaseDetail.data && (
                <>
                  <div className="row gap-2">
                    <h3>
                      {releaseDetail.data.name} · {releaseDetail.data.tag_name}
                    </h3>
                    <span className="status">
                      {releaseStatusText[releaseDetail.data.status] ??
                        releaseDetail.data.status}
                    </span>
                    {releaseDetail.data.prerelease && <span className="status">预发布</span>}
                  </div>
                  <p className="muted text-sm">
                    提交 {releaseDetail.data.target_commit_oid.slice(0, 10)} · 创建于{" "}
                    {formatTime(releaseDetail.data.created_at)}
                    {releaseDetail.data.published_at
                      ? ` · 发布于 ${formatTime(releaseDetail.data.published_at)}`
                      : ""}
                    {releaseDetail.data.withdrawn_at
                      ? ` · 撤回于 ${formatTime(releaseDetail.data.withdrawn_at)}`
                      : ""}
                  </p>
                  {releaseDetail.data.body && <p>{releaseDetail.data.body}</p>}
                  {releaseDetail.data.changelog && (
                    <>
                      <h3>变更日志</h3>
                      <pre className="repo-file">{releaseDetail.data.changelog}</pre>
                    </>
                  )}
                  <div className="row gap-2">
                    {canManage && releaseDetail.data.status === "draft" && (
                      <Button
                        disabled={save.isPending}
                        onClick={() =>
                          save.mutate(async () => {
                            await api.POST(
                              "/api/v1/repositories/{id}/releases/{release_id}/publish",
                              {
                                params: {
                                  path: { id: repoId, release_id: selectedRelease },
                                },
                              },
                            );
                          })
                        }
                      >
                        发布
                      </Button>
                    )}
                    {canManage && releaseDetail.data.status === "published" && (
                      <Button
                        variant="outline"
                        disabled={save.isPending}
                        onClick={() =>
                          save.mutate(async () => {
                            await api.POST(
                              "/api/v1/repositories/{id}/releases/{release_id}/withdraw",
                              {
                                params: {
                                  path: { id: repoId, release_id: selectedRelease },
                                },
                              },
                            );
                          })
                        }
                      >
                        撤回
                      </Button>
                    )}
                  </div>
                  {releaseDetail.data.assets.length > 0 && (
                    <>
                      <h3>附件</h3>
                      <div className="record-table">
                        <table>
                          <thead>
                            <tr>
                              <th>名称</th>
                              <th>大小</th>
                              <th>SHA256</th>
                            </tr>
                          </thead>
                          <tbody>
                            {releaseDetail.data.assets.map((asset) => (
                              <tr key={asset.id}>
                                <td>
                                  <a
                                    href={`/api/v1/repositories/${repoId}/releases/${selectedRelease}/assets/${asset.id}`}
                                    target="_blank"
                                    rel="noreferrer"
                                  >
                                    {asset.name}
                                  </a>
                                </td>
                                <td>{asset.size}</td>
                                <td className="mono">{asset.sha256.slice(0, 16)}</td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    </>
                  )}
                </>
              )}
            </div>
          )}
          <div className="repo-issue">
            <h3>全部发行版</h3>
            <Feedback error={releases.error} loading={releases.isPending} />
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>标签</th>
                    <th>名称</th>
                    <th>状态</th>
                    <th>预发布</th>
                    <th>发布时间</th>
                  </tr>
                </thead>
                <tbody>
                  {releases.data?.map((release) => (
                    <tr key={release.id}>
                      <td>
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setSelectedRelease(release.id)}
                        >
                          {release.tag_name}
                        </button>
                      </td>
                      <td>{release.name}</td>
                      <td>{releaseStatusText[release.status] ?? release.status}</td>
                      <td>{release.prerelease ? "是" : "否"}</td>
                      <td>{release.published_at ? formatTime(release.published_at) : "—"}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {releases.data?.length === 0 && <p className="text-center p-8 muted">暂无发行版</p>}
            </div>
          </div>
        </>
      )}
      {section === "deployments" && (
        <>
          <div className="repo-issue">
            <h3>部署环境</h3>
            <div className="row gap-2">
              {environments.data?.map((environment) => (
                <span key={environment.id} className="status">
                  {environment.name}
                  {environment.description ? `（${environment.description}）` : ""} · {environment.kind} · 审批{" "}
                  {environment.required_approvals}
                  {environment.deploy_image ? ` · 执行器 ${environment.deploy_image}` : " · 仅记录"}
                  {environment.deploy_pool ? ` · 执行池 ${environment.deploy_pool}` : ""}
                  {canManage && (
                    <button
                      type="button"
                      className="link-button"
                      onClick={() => {
                        save.reset();
                        setEditingEnvironmentId(environment.id);
                        setEnvName(environment.name);
                        setEnvKind(environment.kind);
                        setEnvApprovals(String(environment.required_approvals));
                        setEnvDescription(environment.description);
                        setEnvImage(environment.deploy_image);
                        setEnvCommand(environment.deploy_command);
                        setEnvTimeout(String(environment.deploy_timeout_seconds));
                        setEnvPool(environment.deploy_pool);
                        setEnvApprovers(
                          environment.approvers
                            .map((approver) => approver.username)
                            .join(","),
                        );
                      }}
                    >
                      编辑
                    </button>
                  )}
                </span>
              ))}
            </div>
            {canManage && (
              <div className="row gap-2">
                <label>
                  环境名称
                  <input
                    value={envName}
                    onChange={(event) => setEnvName(event.target.value)}
                  />
                </label>
                <label>
                  类型
                  <select value={envKind} onChange={(event) => setEnvKind(event.target.value)}>
                    <option value="development">开发</option>
                    <option value="testing">测试</option>
                    <option value="staging">预发</option>
                    <option value="production">生产</option>
                  </select>
                </label>
                <label>
                  审批人数
                  <input
                    type="number"
                    min={0}
                    max={10}
                    value={envApprovals}
                    onChange={(event) => setEnvApprovals(event.target.value)}
                  />
                </label>
                <label>
                  环境说明
                  <input
                    value={envDescription}
                    onChange={(event) => setEnvDescription(event.target.value)}
                    maxLength={500}
                  />
                </label>
                <label>
                  部署镜像（可选）
                  <input
                    value={envImage}
                    onChange={(event) => setEnvImage(event.target.value)}
                    placeholder="alpine:latest"
                  />
                </label>
                <label>
                  部署命令（可选）
                  <input
                    value={envCommand}
                    onChange={(event) => setEnvCommand(event.target.value)}
                    placeholder="部署镜像与命令需同时填写"
                  />
                </label>
                <label>
                  超时秒
                  <input
                    type="number"
                    min={1}
                    max={86400}
                    value={envTimeout}
                    onChange={(event) => setEnvTimeout(event.target.value)}
                  />
                </label>
                <label>
                  执行资源池
                  <input
                    value={envPool}
                    onChange={(event) => setEnvPool(event.target.value)}
                    placeholder="可选，资源池名称或 ID"
                  />
                </label>
                <label>
                  审批人用户名（逗号分隔）
                  <input
                    value={envApprovers}
                    onChange={(event) => setEnvApprovers(event.target.value)}
                    placeholder="chen, lin"
                  />
                </label>
                <Button
                  disabled={save.isPending || !envName.trim()}
                  onClick={() =>
                    save.mutate(async () => {
                      const approvers = envApprovers
                        .split(/[,\n]/)
                        .map((value) => value.trim())
                        .filter(Boolean);
                      if (editingEnvironmentId) {
                        await api.PATCH(
                          "/api/v1/repositories/{id}/environments/{environment_id}",
                          {
                            params: {
                              path: { id: repoId, environment_id: editingEnvironmentId },
                            },
                            body: {
                              name: envName,
                              description: envDescription,
                              kind: envKind,
                              required_approvals: Number(envApprovals) || 0,
                              deploy_image: envImage.trim(),
                              deploy_command: envCommand.trim(),
                              deploy_timeout_seconds: Number(envTimeout) || 300,
                              deploy_pool: envPool.trim(),
                              approvers,
                            },
                          },
                        );
                        setEditingEnvironmentId(null);
                      } else {
                        await api.POST("/api/v1/repositories/{id}/environments", {
                          params: { path: { id: repoId } },
                          body: {
                            name: envName,
                            description: envDescription,
                            kind: envKind,
                            required_approvals: Number(envApprovals) || 0,
                            deploy_image: envImage.trim() || undefined,
                            deploy_command: envCommand.trim() || undefined,
                            deploy_timeout_seconds: Number(envTimeout) || 300,
                            deploy_pool: envPool.trim() || undefined,
                            approvers,
                          },
                        });
                      }
                      setEnvName("");
                      setEnvApprovers("");
                      setEnvDescription("");
                    })
                  }
                >
                  {editingEnvironmentId ? "保存环境" : "创建环境"}
                </Button>
                {editingEnvironmentId && (
                  <Button
                    type="button"
                    variant="outline"
                    onClick={() => {
                      setEditingEnvironmentId(null);
                      setEnvName("");
                      setEnvApprovers("");
                      setEnvDescription("");
                    }}
                  >
                    取消编辑
                  </Button>
                )}
              </div>
            )}
          </div>
          <div className="repo-issue">
            <h3>发起部署</h3>
            <div className="row gap-2">
              <label>
                环境
                <select
                  value={deployEnv}
                  onChange={(event) => setDeployEnv(event.target.value)}
                >
                  <option value="">选择环境</option>
                  {environments.data?.map((environment) => (
                    <option key={environment.id} value={environment.name}>
                      {environment.name}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                发行版
                <select
                  value={deployRelease}
                  onChange={(event) => setDeployRelease(event.target.value)}
                >
                  <option value="">选择已发布版本</option>
                  {publishedReleases.map((release) => (
                    <option key={release.id} value={release.id}>
                      {release.tag_name} · {release.name}
                    </option>
                  ))}
                </select>
              </label>
              <label>
                或提交
                <input
                  value={deployCommit}
                  onChange={(event) => setDeployCommit(event.target.value)}
                  placeholder="commit oid"
                />
              </label>
              {canManage && (
                <Button
                  disabled={save.isPending || !deployEnv || (!deployRelease && !deployCommit)}
                  onClick={() =>
                    save.mutate(async () => {
                      const response = await api.POST(
                        "/api/v1/repositories/{id}/deployments",
                        {
                          params: { path: { id: repoId } },
                          body: {
                            environment: deployEnv,
                            release_id: deployRelease || null,
                            commit_oid: deployCommit || null,
                          },
                        },
                      );
                      if (response.data?.deployment_id) {
                        setSelectedDeployment(response.data.deployment_id);
                      }
                    })
                  }
                >
                  发起部署
                </Button>
              )}
            </div>
            <p className="muted text-sm">
              选择环境后可在此管理环境变量和密钥；密钥只写不回显，留空表示保持原值。部署审批只针对当前制品摘要与提交。
            </p>
            {canManage && selectedEnvironment && (
              <div className="grid gap-2">
                <h3>环境变量 · {selectedEnvironment.name}</h3>
                <Feedback
                  error={environmentVariables.error}
                  loading={environmentVariables.isPending}
                />
                {variableRows.map((row, index) => (
                  <div className="row gap-2" key={`${index}-${row.key}`}>
                    <input
                      aria-label="变量名"
                      value={row.key}
                      placeholder="变量名"
                      onChange={(event) =>
                        setVariableRows((rows) =>
                          rows.map((item, position) =>
                            position === index
                              ? { ...item, key: event.target.value }
                              : item,
                          ),
                        )
                      }
                    />
                    <input
                      aria-label="变量值"
                      type={row.secret ? "password" : "text"}
                      value={row.value}
                      placeholder={
                        row.secret ? "留空保持原值" : "变量值"
                      }
                      onChange={(event) =>
                        setVariableRows((rows) =>
                          rows.map((item, position) =>
                            position === index
                              ? { ...item, value: event.target.value }
                              : item,
                          ),
                        )
                      }
                    />
                    <label>
                      <input
                        type="checkbox"
                        checked={row.secret}
                        onChange={(event) =>
                          setVariableRows((rows) =>
                            rows.map((item, position) =>
                              position === index
                                ? {
                                    ...item,
                                    secret: event.target.checked,
                                    value:
                                      event.target.checked && !item.secret
                                        ? ""
                                        : item.value,
                                  }
                                : item,
                            ),
                          )
                        }
                      />
                      密钥
                    </label>
                    <Button
                      type="button"
                      variant="outline"
                      onClick={() =>
                        setVariableRows((rows) =>
                          rows.filter((_, position) => position !== index),
                        )
                      }
                    >
                      删除
                    </Button>
                  </div>
                ))}
                <div className="row gap-2">
                  <Button
                    type="button"
                    variant="outline"
                    onClick={() =>
                      setVariableRows((rows) => [
                        ...rows,
                        { key: "", value: "", secret: false },
                      ])
                    }
                  >
                    添加变量
                  </Button>
                  <Button
                    type="button"
                    disabled={
                      save.isPending ||
                      variableRows.some((variable) => !variable.key.trim())
                    }
                    onClick={() =>
                      save.mutate(async () => {
                        await api.PUT(
                          "/api/v1/repositories/{id}/environments/{environment_id}/variables",
                          {
                            params: {
                              path: { id: repoId, environment_id: selectedEnvironment.id },
                            },
                            body: { variables: variableRows },
                          },
                        );
                      })
                    }
                  >
                    保存变量
                  </Button>
                </div>
              </div>
            )}
          </div>
          {selectedDeployment && (
            <div className="repo-issue">
              <button
                type="button"
                className="link-button"
                onClick={() => setSelectedDeployment(null)}
              >
                返回部署列表
              </button>
              <Feedback
                error={deploymentDetail.error}
                loading={deploymentDetail.isPending}
              />
              {deploymentDetail.data && (
                <>
                  <div className="row gap-2">
                    <h3>
                      {deploymentDetail.data.environment_name} #{deploymentDetail.data.sequence}
                    </h3>
                    <span className="status">
                      {deploymentStatusText[deploymentDetail.data.status] ??
                        deploymentDetail.data.status}
                    </span>
                  </div>
                  <p className="muted text-sm">
                    提交 {deploymentDetail.data.commit_oid.slice(0, 10)} · 制品摘要{" "}
                    <span className="mono">
                      {deploymentDetail.data.artifact_digest.slice(0, 16)}
                    </span>{" "}
                    · 审批 {deploymentDetail.data.approvals.length}/
                    {deploymentDetail.data.approvals_required}
                    {deploymentDetail.data.rollback_of
                      ? ` · 回退自 ${deploymentDetail.data.rollback_of.slice(0, 8)}`
                      : ""}
                  </p>
                  {deploymentDetail.data.logs && (
                    <>
                      <h4>执行日志</h4>
                      <pre className="repo-file">{deploymentDetail.data.logs}</pre>
                    </>
                  )}
                  <div className="row gap-2">
                    {canManage && ["pending_approval", "pending_execution"].includes(deploymentDetail.data.status) && (
                      <>
                        <Button
                          disabled={save.isPending}
                          onClick={() =>
                            save.mutate(async () => {
                              await api.POST(
                                "/api/v1/repositories/{id}/deployments/{deployment_id}/approve",
                                {
                                  params: {
                                    path: {
                                      id: repoId,
                                      deployment_id: selectedDeployment,
                                    },
                                  },
                                },
                              );
                            })
                          }
                        >
                          批准
                        </Button>
                        <Button
                          variant="outline"
                          disabled={save.isPending}
                          onClick={() =>
                            save.mutate(async () => {
                              await api.POST(
                                "/api/v1/repositories/{id}/deployments/{deployment_id}/cancel",
                                {
                                  params: {
                                    path: {
                                      id: repoId,
                                      deployment_id: selectedDeployment,
                                    },
                                  },
                                },
                              );
                            })
                          }
                        >
                          取消
                        </Button>
                      </>
                    )}
                    {canManage && deploymentDetail.data.status === "success" && (
                      <Button
                        variant="outline"
                        disabled={save.isPending}
                        onClick={() =>
                          save.mutate(async () => {
                            const response = await api.POST(
                              "/api/v1/repositories/{id}/deployments/{deployment_id}/rollback",
                              {
                                params: {
                                  path: {
                                    id: repoId,
                                    deployment_id: selectedDeployment,
                                  },
                                },
                              },
                            );
                            if (response.data?.deployment_id) {
                              setSelectedDeployment(response.data.deployment_id);
                            }
                          })
                        }
                      >
                        回退到此版本
                      </Button>
                    )}
                  </div>
                </>
              )}
            </div>
          )}
          <div className="repo-issue">
            <h3>部署记录</h3>
            <Feedback error={deployments.error} loading={deployments.isPending} />
            <div className="record-table">
              <table>
                <thead>
                  <tr>
                    <th>环境</th>
                    <th>序号</th>
                    <th>状态</th>
                    <th>制品摘要</th>
                    <th>提交</th>
                    <th>创建</th>
                  </tr>
                </thead>
                <tbody>
                  {deployments.data?.map((deployment) => (
                    <tr key={deployment.id}>
                      <td>
                        <button
                          type="button"
                          className="link-button"
                          onClick={() => setSelectedDeployment(deployment.id)}
                        >
                          {deployment.environment_name}
                        </button>
                      </td>
                      <td>#{deployment.sequence}</td>
                      <td>
                        {deploymentStatusText[deployment.status] ?? deployment.status}
                      </td>
                      <td className="mono">{deployment.artifact_digest.slice(0, 12)}</td>
                      <td className="mono">{deployment.commit_oid.slice(0, 10)}</td>
                      <td>{formatTime(deployment.created_at)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {deployments.data?.length === 0 && (
                <p className="text-center p-8 muted">暂无部署</p>
              )}
            </div>
          </div>
        </>
      )}
    </div>
  );
}
