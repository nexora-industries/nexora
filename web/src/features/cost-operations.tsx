import { useQuery } from "@tanstack/react-query";
import { ArrowRight, ClipboardList, Clock3, Plus, TriangleAlert } from "lucide-react";
import { useState, type FormEvent } from "react";
import { Link } from "react-router-dom";
import { Feedback } from "../components/common";
import { Button } from "../components/ui/button";
import { DialogFooter } from "../components/ui/dialog";
import { costFetch, dateText, Modal, queryString, useCostAction } from "./cost-shared";

export type LiveSummary = {
  pending_count: number;
  unclaimed_count: number;
  claimed_count: number;
  overdue_count: number;
  due_soon_count: number;
  waiting_count: number;
  urgent_waits: number;
  missing_count: number;
  as_of: string;
};
const rules = { tasks: "当前待办", activity_missing_fields: "活动资料待补齐", waits: "流程等待" };
type Rule = keyof typeof rules;
type Detail = {
  id: string;
  title?: string;
  record_id?: string;
  view_key?: string;
  node_name?: string;
  round?: number;
  created_at?: string;
  due_at?: string;
  priority?: number;
  assignee?: string;
  mode?: string;
  status?: string;
  missing_date?: boolean;
  missing_owner?: boolean;
  from_node_key?: string;
  target_node_key?: string;
};

function AttentionDetails({
  projectId,
  batch,
  rule,
  close,
}: {
  projectId: string;
  batch: string | null;
  rule: Rule;
  close: () => void;
}) {
  const [pages, setPages] = useState<string[]>([]);
  const cursor = pages.at(-1);
  const q = useQuery({
    queryKey: ["cost", "attention", projectId, batch, rule, cursor],
    queryFn: () =>
      costFetch<{ items: Detail[]; total: number; next_cursor: string | null }>(
        `/projects/${projectId}/costs/attention/items${queryString({ batch_id: batch, rule_key: rule, cursor })}`,
      ),
  });
  const next = q.data?.next_cursor;
  return (
    <Modal
      open
      onOpenChange={(open) => !open && close()}
      title={rules[rule]}
      description={
        rule === "activity_missing_fields"
          ? "按活动去重。打开记录核对负责人和活动时间，流程中的记录须由有权限的人员在对应节点补充。"
          : "按截止时间排序，点击记录查看当前流程及可执行操作。"
      }
    >
      <Feedback error={q.error} loading={q.isPending} />
      {q.data && (
        <>
          <div className="cost-focus-list">
            {q.data.items.map((item) => {
              const status =
                item.status === "claimed" ? "已领取" : item.mode === "claim" ? "待领取" : "待办理";
              const label =
                rule === "activity_missing_fields"
                  ? [item.missing_owner && "缺负责人", item.missing_date && "缺活动时间"]
                      .filter(Boolean)
                      .join(" · ")
                  : [
                      rule === "waits"
                        ? `${item.from_node_key} → ${item.target_node_key}`
                        : `${item.node_name} · 第 ${item.round} 轮 · ${status}`,
                      item.assignee,
                      `开始于 ${dateText(item.created_at)}`,
                      item.due_at ? `截止 ${dateText(item.due_at)}` : "未设截止时间",
                    ]
                      .filter(Boolean)
                      .join(" · ");
              const content = (
                <div key={item.id}>
                  <strong>{item.title ?? item.node_name}</strong>
                  {item.priority === 0 && <em>已逾期</em>}
                  {item.priority === 1 && <em>24 小时内到期</em>}
                  <small>{label}</small>
                </div>
              );
              return item.record_id && item.view_key ? (
                <Link
                  key={item.id}
                  to={`/projects/${projectId}/views/${item.view_key}?record=${item.record_id}`}
                >
                  {content}
                  <ArrowRight size={16} />
                </Link>
              ) : (
                <div key={item.id}>{content}</div>
              );
            })}
          </div>
          <DialogFooter>
            <span className="cost-muted">
              共 {q.data.total} 项 · 第 {pages.length + 1} 页
            </span>
            <Button
              variant="outline"
              disabled={!pages.length}
              onClick={() => setPages(pages.slice(0, -1))}
            >
              上一页
            </Button>
            <Button
              variant="outline"
              disabled={!next}
              onClick={() => next && setPages([...pages, next])}
            >
              下一页
            </Button>
          </DialogFooter>
        </>
      )}
    </Modal>
  );
}

export function AttentionPanel({
  projectId,
  batch,
  live,
  unlinked,
  openFees,
}: {
  projectId: string;
  batch: string | null;
  live?: LiveSummary;
  unlinked: number;
  openFees: () => void;
}) {
  const [rule, setRule] = useState<Rule | null>(null);
  if (!live) return <p className="cost-muted">实时待办数据暂不可用</p>;
  const urgent = live.overdue_count + live.due_soon_count;
  const focus: Rule = urgent
    ? "tasks"
    : live.urgent_waits
      ? "waits"
      : live.missing_count
        ? "activity_missing_fields"
        : live.pending_count
          ? "tasks"
          : "waits";
  const title = urgent
    ? [
        live.overdue_count && `${live.overdue_count} 条待办已逾期`,
        live.due_soon_count && `${live.due_soon_count} 条待办将在 24 小时内到期`,
      ]
        .filter(Boolean)
        .join("，")
    : live.urgent_waits
      ? `${live.urgent_waits} 项流程等待已到期或将在 24 小时内到期`
      : live.missing_count
        ? `${live.missing_count} 项活动缺少负责人或活动时间`
        : live.pending_count
          ? `${live.pending_count} 条待办尚未完成`
          : live.waiting_count
            ? `${live.waiting_count} 项流程等待中`
            : "当前可见范围内暂无待办或流程等待";
  const direct = live.pending_count - live.claimed_count - live.unclaimed_count;
  const actions = [
    { key: "tasks", count: live.pending_count, text: "待办" },
    { key: "waits", count: live.waiting_count, text: "流程等待" },
    { key: "activity_missing_fields", count: live.missing_count, text: "项活动" },
  ] as const;
  return (
    <section className="cost-focus" aria-label="当前需关注">
      <div className="cost-focus-head">
        <span>
          <Clock3 size={14} />
          {batch ? "本批实时" : "项目实时"} · {dateText(live.as_of)}
        </span>
        <span>
          待办理 {direct}　待领取 {live.unclaimed_count}　已领取 {live.claimed_count}　流程等待{" "}
          {live.waiting_count}
        </span>
      </div>
      <div className="cost-focus-main">
        {urgent || live.urgent_waits || live.missing_count ? (
          <TriangleAlert size={21} />
        ) : (
          <ClipboardList size={21} />
        )}
        <div>
          <h3>{title}</h3>
          {live.missing_count > 0 && focus !== "activity_missing_fields" && (
            <p>{live.missing_count} 项活动缺少负责人或活动时间，请核对活动资料。</p>
          )}
          {focus === "activity_missing_fields" && (
            <p>请核对活动资料。未填写活动时间时，无法判断活动是否延期。</p>
          )}
        </div>
        <div className="cost-focus-actions">
          {[...actions]
            .sort((a, b) => Number(b.key === focus) - Number(a.key === focus))
            .map(
              (a) =>
                a.count > 0 && (
                  <Button
                    key={a.key}
                    variant={a.key === focus ? "default" : "outline"}
                    onClick={() => setRule(a.key)}
                  >
                    查看 {a.count} {a.text === "待办" ? "条待办" : a.text}
                  </Button>
                ),
            )}
        </div>
      </div>
      {unlinked > 0 && (
        <button className="cost-focus-fees" type="button" onClick={openFees}>
          本期有 {unlinked} 次模型调用未关联业务记录，核查费用 <ArrowRight size={14} />
        </button>
      )}
      {rule && (
        <AttentionDetails projectId={projectId} batch={batch} rule={rule} close={() => setRule(null)} />
      )}
    </section>
  );
}

export type ViewOption = { key: string; name: string };
export type RecordOption = { id: string; title: string; revision: number };
export function RecordPicker({
  projectId,
  views,
  required = true,
}: {
  projectId: string;
  views: ViewOption[];
  required?: boolean;
}) {
  const [view, setView] = useState(views[0]?.key ?? "");
  const [search, setSearch] = useState("");
  const [cursor, setCursor] = useState("");
  const records = useQuery({
    queryKey: ["cost", "picker", projectId, view, search, cursor],
    enabled: !!view,
    queryFn: () =>
      costFetch<{ items: RecordOption[]; next_cursor: string | null }>(
        `/projects/${projectId}/views/${view}/records${queryString({ q: search, cursor, limit: "50" })}`,
      ),
  });
  return (
    <>
      <div className="cost-form-row">
        <label>
          业务视图
          <select
            value={view}
            onChange={(e) => {
              setView(e.target.value);
              setCursor("");
            }}
          >
            {views.map((v) => (
              <option key={v.key} value={v.key}>
                {v.name}
              </option>
            ))}
          </select>
        </label>
        <label>
          搜索记录
          <input
            type="search"
            value={search}
            onChange={(e) => {
              setSearch(e.target.value);
              setCursor("");
            }}
            placeholder="输入标题关键词"
          />
        </label>
      </div>
      <label>
        关联记录
        <select key={view + search + cursor} name="record" required={required} defaultValue="">
          <option value="">{required ? "请选择记录" : "暂不关联"}</option>
          {records.data?.items.map((r) => (
            <option key={r.id} value={JSON.stringify({ id: r.id, revision: r.revision })}>
              {r.title} · v{r.revision}
            </option>
          ))}
        </select>
      </label>
      {(cursor || records.data?.next_cursor) && (
        <div>
          <Button type="button" variant="ghost" disabled={!cursor} onClick={() => setCursor("")}>
            第一页
          </Button>
          <Button
            type="button"
            variant="ghost"
            disabled={!records.data?.next_cursor}
            onClick={() => setCursor(records.data?.next_cursor ?? "")}
          >
            下一页
          </Button>
        </div>
      )}
      <Feedback error={records.error} />
    </>
  );
}

type Stage = {
  stage_id: string;
  title: string;
  version_key: string;
  partial: boolean;
  items: { record_id: string; title: string; completed: boolean; confirmed_version: string }[];
};
type Batch = {
  id: string;
  name: string;
  stage_item_id: string | null;
  status: string;
  in_progress: number;
};
type BatchProps = {
  projectId: string;
  close: () => void;
  created?: (id: string) => void;
  notify?: (text: string) => void;
  batch?: Batch;
  views: ViewOption[];
};
type Action = "create" | "bind" | "sync" | "unit" | "close" | "reopen";
const labels = {
  create: "新建交付批次",
  bind: "关联计划阶段",
  sync: "同步交付清单",
  unit: "登记交付成果",
  close: "结束批次",
  reopen: "重开批次",
};

export function BatchDialog({
  projectId,
  close,
  created,
  notify,
  batch,
  views,
  action = "create",
}: BatchProps & { action?: Action }) {
  const { busy, error, run } = useCostAction();
  const [stageId, setStageId] = useState(batch?.stage_item_id ?? "");
  const [state, setState] = useState("completed");
  const selectStage = action === "create" || action === "bind";
  const stages = useQuery({
    queryKey: ["cost", "stages", projectId],
    enabled: selectStage || action === "sync",
    queryFn: () => costFetch<{ deliveries: Stage[] }>(`/projects/${projectId}/deliveries`),
  });
  const stage = stages.data?.deliveries.find((item) => item.stage_id === stageId);
  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const fd = new FormData(e.currentTarget);
    const date = (field: string) =>
      fd.get(field) ? new Date(String(fd.get(field))).toISOString() : null;
    const path = `/projects/${projectId}/costs/batches`;
    let newId = "";
    let message = "";
    void run(
      async () => {
        if (action === "create") {
          const result = await costFetch<{ id: string }>(path, {
            method: "POST",
            body: JSON.stringify({
              name: fd.get("name"),
              description: fd.get("description"),
              started_at: date("started_at"),
              stage_item_id: stageId || null,
            }),
          });
          newId = result.id;
          return;
        }
        if (!batch) return;
        const url = `${path}/${batch.id}`;
        if (action === "sync" && stage) {
          const result = await costFetch<{
            completed_rows_affected: number;
            in_progress_rows_affected: number;
          }>(`${url}/sync`, {
            method: "POST",
            headers: { "If-Match": `"${stage.version_key}"` },
          });
          message = `交付清单已同步，已完成 ${result.completed_rows_affected} 项，在制 ${result.in_progress_rows_affected} 项。`;
        } else if (action === "unit") {
          const record = JSON.parse(String(fd.get("record"))) as RecordOption;
          await costFetch(`${url}/units`, {
            method: "POST",
            body: JSON.stringify({
              record_id: record.id,
              record_revision: record.revision,
              confirmed_version: `v${record.revision}`,
              state,
              started_at: date("started_at"),
              completed_at: date("completed_at"),
              first_pass: fd.get("first_pass") ? fd.get("first_pass") === "pass" : null,
              first_conclusion_at: date("first_conclusion_at"),
            }),
          });
        } else {
          await costFetch(url, {
            method: "PATCH",
            body: JSON.stringify(
              action === "bind"
                ? { stage_item_id: stageId }
                : { action, completed_at: date("completed_at") },
            ),
          });
        }
      },
      () => {
        close();
        if (newId) created?.(newId);
        notify?.(message);
      },
    );
  }
  return (
    <Modal
      open
      onOpenChange={(v) => !v && !busy && close()}
      title={labels[action]}
      description={batch?.name ?? "选择计划阶段，或创建后手工登记成果。"}
    >
      <form className="cost-form" onSubmit={submit}>
        {action === "create" && (
          <>
            <label>
              批次名称
              <input name="name" required maxLength={120} />
            </label>
            <label>
              说明
              <input name="description" />
            </label>
            <label>
              开始时间
              <input type="datetime-local" name="started_at" required />
            </label>
          </>
        )}
        {selectStage && (
          <label>
            计划阶段
            <select
              value={stageId}
              required={action === "bind"}
              onChange={(e) => setStageId(e.target.value)}
            >
              <option value="">不关联，手工登记成果</option>
              {stages.data?.deliveries.map((s) => (
                <option key={s.stage_id} value={s.stage_id} disabled={s.partial}>
                  {s.title}
                  {s.partial ? "（仅部分可见）" : ""}
                </option>
              ))}
            </select>
          </label>
        )}
        {stage && !stage.partial && (selectStage || action === "sync") && (
          <section className="cost-stage-preview">
            <strong>
              {stage.title} · {stage.items.length} 项必需成果
            </strong>
            {stage.items.map((r) => (
              <p key={r.record_id}>
                {r.title} · {r.confirmed_version} · {r.completed ? "已完成" : "未完成"}
              </p>
            ))}
          </section>
        )}
        {action === "sync" && !stages.isPending && (!stage || stage.partial) && (
          <p>阶段已移除或清单不可完整查看，无法同步。</p>
        )}
        {action === "sync" && (
          <Button type="button" variant="ghost" onClick={() => void stages.refetch()}>
            刷新清单预览
          </Button>
        )}
        {action === "unit" && (
          <>
            <RecordPicker projectId={projectId} views={views} />
            <p className="cost-muted">
              同一记录重复登记会更新本批已有成果，业务流程和签收状态保持不变。
            </p>
            <label>
              成果状态
              <select value={state} onChange={(e) => setState(e.target.value)}>
                <option value="completed">已完成</option>
                <option value="in_progress">在制</option>
                <option value="terminated">终止</option>
              </select>
            </label>
            <label>
              开始时间
              <input name="started_at" type="datetime-local" required />
            </label>
            {state === "completed" && (
              <div className="cost-form-row">
                <label>
                  首次结论
                  <select name="first_pass">
                    <option value="">无结论</option>
                    <option value="pass">通过</option>
                    <option value="returned">退回</option>
                  </select>
                </label>
                <label>
                  首次结论时间
                  <input type="datetime-local" name="first_conclusion_at" />
                </label>
              </div>
            )}
          </>
        )}
        {(action === "close" || (action === "unit" && state === "completed")) && (
          <label>
            完成时间
            <input type="datetime-local" name="completed_at" required />
          </label>
        )}
        {action === "close" && <p>请先确认本批成果及相关工时和费用已登记。结束批次不会代替业务签收。</p>}
        {action === "reopen" && <p>重开后暂停发布本批单位成本，直到再次结束批次。</p>}
        <Feedback error={error ?? stages.error} />
        <DialogFooter>
          <Button type="button" variant="outline" onClick={close} disabled={busy}>
            取消
          </Button>
          <Button
            type="submit"
            disabled={busy || (action === "sync" && (!stage || stage.partial || stages.isFetching))}
          >
            {labels[action]}
          </Button>
        </DialogFooter>
      </form>
    </Modal>
  );
}

export function BatchActions({
  notify,
  projectId,
  batch,
  views,
}: {
  projectId: string;
  batch: Batch;
  notify: (text: string) => void;
  views: ViewOption[];
}) {
  const [action, setAction] = useState<Action | null>(null);
  return (
    <div className="cost-filterbar-actions">
      {batch.status === "closed" ? (
        <Button variant="outline" onClick={() => setAction("reopen")}>
          重开批次
        </Button>
      ) : (
        <>
          {batch.stage_item_id ? (
            <Button variant="outline" onClick={() => setAction("sync")}>
              同步交付清单
            </Button>
          ) : (
            <>
              <Button variant="outline" onClick={() => setAction("bind")}>
                关联计划阶段
              </Button>
              <Button variant="outline" onClick={() => setAction("unit")}>
                <Plus size={14} />
                登记交付成果
              </Button>
            </>
          )}
          {batch.in_progress > 0 && <small>还有 {batch.in_progress} 项在制，处理后可结束批次</small>}
          <Button variant="outline" onClick={() => setAction("close")} disabled={batch.in_progress > 0}>
            结束批次
          </Button>
        </>
      )}
      {action && (
        <BatchDialog
          projectId={projectId}
          batch={batch}
          action={action}
          notify={notify}
          views={views}
          close={() => setAction(null)}
        />
      )}
    </div>
  );
}

export function ModelAttribution({
  projectId,
  views,
  entryId,
  revision,
  assigned,
}: {
  projectId: string;
  views: ViewOption[];
  entryId: string;
  revision: number;
  assigned: boolean;
}) {
  const [open, setOpen] = useState(false);
  const [mode, setMode] = useState("record");
  const { busy, error, run } = useCostAction();
  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const fd = new FormData(event.currentTarget);
    const record = fd.get("record") ? (JSON.parse(String(fd.get("record"))) as RecordOption) : null;
    void run(
      () =>
        costFetch(`/projects/${projectId}/costs/entries/${entryId}/attribution`, {
          method: "PUT",
          body: JSON.stringify({
            mode,
            revision,
            record_id: record?.id,
            record_revision: record?.revision,
          }),
        }),
      () => setOpen(false),
    );
  }
  return (
    <>
      <button
        className="cost-text-link"
        type="button"
        onClick={() => {
          setMode("record");
          setOpen(true);
        }}
      >
        {assigned ? "调整归属" : "核查归属"}
      </button>
      {open && (
        <Modal
          open
          onOpenChange={setOpen}
          title="核查模型费用归属"
          description="仅调整本项目的费用归属，保留原计价和账单金额。"
        >
          <form className="cost-form" onSubmit={submit}>
            <label>
              费用用途
              <select value={mode} onChange={(e) => setMode(e.target.value)}>
                <option value="record">关联业务记录</option>
                <option value="shared">项目公共费用</option>
                {assigned && <option value="unlinked">撤销关联，重新核查</option>}
              </select>
            </label>
            {mode === "record" && <RecordPicker projectId={projectId} views={views} />}
            <Feedback error={error} />
            <DialogFooter>
              <Button variant="outline" type="button" onClick={() => setOpen(false)}>
                取消
              </Button>
              <Button type="submit" disabled={busy}>
                保存归属
              </Button>
            </DialogFooter>
          </form>
        </Modal>
      )}
    </>
  );
}
