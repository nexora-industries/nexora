import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Archive, FolderOpen, Plus } from "lucide-react";
import { useState } from "react";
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
  return (
    <>
      <div className="page-head">
        <div>
          <h1>项目空间</h1>
          <p className="muted">每个项目绑定一份模板快照，项目内的导航和字段来自模板。</p>
        </div>
        <Button
          onClick={() => {
            create.reset();
            setOpen(true);
          }}
        >
          <Plus size={16} />
          新建项目
        </Button>
      </div>
      <div className="record-tools">
        <RecordFilters
          subject="项目"
          placeholder="搜索项目名称或说明"
          search={search}
          onSearch={setSearch}
          filter={state}
          onFilter={setState}
          count={rows?.length}
          options={[
            { value: "all", label: "全部项目" },
            { value: "active", label: "进行中" },
            { value: "archived", label: "已归档" },
          ]}
        />
      </div>
      <Feedback error={list.error} loading={list.isPending} />
      <Table
        kind="projects"
        heads={["项目", "模板", "我的角色", "成员", "记录", "更新时间"]}
        empty={rows?.length === 0}
      >
        {rows?.map((p) => (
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
          </tr>
        ))}
      </Table>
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
