import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Archive, FolderOpen, Plus } from "lucide-react";
import { useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { Feedback, field, Modal, RecordFilters, Table } from "../components/common";
import { Button } from "../components/ui/button";
import { api } from "../lib/api";
import { formatTime, roleLabels } from "../lib/fields";
import type { Props } from "./members";

export function Projects({ me }: Props) {
  const navigate = useNavigate();
  const client = useQueryClient();
  const [search, setSearch] = useState("");
  const [state, setState] = useState("all");
  const list = useQuery({
    queryKey: ["projects", search, state],
    queryFn: async () =>
      (
        await api.GET("/api/v1/projects", {
          params: {
            query: {
              q: search.trim() || undefined,
              archived: state === "all" ? undefined : state === "archived",
            },
          },
        })
      ).data,
  });
  const templates = useQuery({
    queryKey: ["templates"],
    queryFn: async () => (await api.GET("/api/v1/templates")).data,
    enabled: me.permissions.includes("templates"),
  });
  const create = useMutation({
    mutationFn: async (body: { name: string; description: string; template_id: string }) =>
      (await api.POST("/api/v1/projects", { body })).data,
    onSuccess: async (data) => {
      await client.invalidateQueries();
      setOpen(false);
      if (data?.project_id) navigate(`/projects/${data.project_id}`);
    },
  });
  const [open, setOpen] = useState(false);
  const rows = list.data;
  const pageSize = 10;
  const [page, setPage] = useState(1);
  const totalPages = Math.max(1, Math.ceil((rows?.length ?? 0) / pageSize));
  const currentPage = Math.min(page, totalPages);
  const pageRows = rows?.slice((currentPage - 1) * pageSize, currentPage * pageSize) ?? [];
  useEffect(() => {
    if (page > totalPages) setPage(totalPages);
  }, [page, totalPages]);
  return (
    <>
      <div className="record-tools">
        <RecordFilters
          subject="项目"
          placeholder="搜索项目名称或说明"
          search={search}
          onSearch={(value) => {
            setSearch(value);
            setPage(1);
          }}
          filter={state}
          onFilter={(value) => {
            setState(value);
            setPage(1);
          }}
          count={rows?.length}
          options={[
            { value: "all", label: "全部项目" },
            { value: "active", label: "进行中" },
            { value: "archived", label: "已归档" },
          ]}
        />
        <Button
          className="ml-auto"
          onClick={() => {
            create.reset();
            setOpen(true);
          }}
        >
          <Plus size={16} />
          新建项目
        </Button>
      </div>
      <Feedback error={list.error} loading={list.isPending} />
      <Table
        kind="projects"
        heads={["项目", "模板", "我的角色", "成员", "记录", "更新时间", "工作空间"]}
        empty={rows?.length === 0}
      >
        {pageRows.map((p) => (
          <tr
            key={p.id}
            className="clickable"
            onClick={() => navigate(`/projects/${p.id}`)}
          >
            <td>
              <span className="record-icon">
                {p.archived ? <Archive size={17} /> : <FolderOpen size={17} />}
              </span>
              <strong>{p.name}</strong>
              {p.archived && <span className="tag">已归档</span>}
              <p className="muted text-xs truncate max-w-96">{p.description || "—"}</p>
            </td>
            <td>
              {p.template_name}
              <span className="muted text-xs"> v{p.template_version}</span>
            </td>
            <td>{roleLabels[p.role] ?? p.role}</td>
            <td>{p.member_count}</td>
            <td>{p.record_count}</td>
            <td>{formatTime(p.updated_at)}</td>
            <td>
              <Button
                variant="outline"
                onClick={(event) => {
                  event.stopPropagation();
                  navigate(`/projects/${p.id}/workspace`);
                }}
              >
                工作空间
              </Button>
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
      {open && (
        <Modal
          title="新建项目"
          close={() => setOpen(false)}
          busy={create.isPending}
          error={create.error}
          submit="创建"
          onSave={(d) => {
            const template_id = field(d, "template_id");
            create.mutate({
              name: field(d, "name"),
              description: field(d, "description"),
              template_id,
            });
          }}
        >
          <label>
            项目名称
            <input required name="name" maxLength={80} />
          </label>
          <label>
            说明
            <textarea name="description" rows={2} maxLength={300} />
          </label>
          <label>
            绑定模板
            <select required name="template_id" defaultValue="">
              <option value="" disabled>
                请选择模板
              </option>
              {templates.data?.map((t) => (
                <option key={t.id} value={t.id}>
                  {t.name}（v{t.version}）
                </option>
              ))}
            </select>
          </label>
          {templates.data?.length === 0 && (
            <p className="muted text-sm">当前没有可用模板，请先在「模板配置」中创建或恢复模板。</p>
          )}
        </Modal>
      )}
    </>
  );
}
