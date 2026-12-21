import {
  Background,
  Controls,
  type Connection,
  type Edge as FlowEdgeView,
  Handle,
  MarkerType,
  type Node as FlowNodeView,
  type NodeChange,
  type NodeProps,
  Panel,
  Position,
  ReactFlow,
  ReactFlowProvider,
  applyNodeChanges,
  useReactFlow,
  useStore,
  useViewport,
} from "@xyflow/react";
import "@xyflow/react/dist/style.css";
import { useQuery } from "@tanstack/react-query";
import {
  Bot,
  CalendarDays,
  ClipboardCheck,
  Clock,
  Crosshair,
  GitBranch,
  GitMerge,
  Layers,
  MousePointer2,
  PlayCircle,
  Plus,
  Route,
  Settings2,
  SquareDashed,
  Trash2,
  UserRound,
  UsersRound,
  Workflow,
  X,
  Zap,
} from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { useConfirm } from "../components/dialog-provider";
import { Button } from "../components/ui/button";
import { api, type Models } from "../lib/api";
import { actions, actionLabels, roles, roleLabels, taskModeLabels } from "../lib/fields";
import { layoutFlow } from "../lib/flow-layout";

type Flow = Models["FlowDef"];
type FlowNode = Models["NodeDef"];
type FlowEdge = Models["EdgeDef"];
type Trigger = Models["TriggerDef"];
type Range = Models["FlowRange"];
type MemberOption = Models["MemberOption"];
type AgentSummary = Models["AgentSummary"];
type Def = {
  views: Models["ViewDef"][];
  flows: Flow[];
  triggers: Trigger[];
};

function nextKey(prefix: string, taken: Set<string>) {
  let n = 1;
  let key = `${prefix}_${n}`;
  while (taken.has(key)) {
    n += 1;
    key = `${prefix}_${n}`;
  }
  return key;
}

type FlowNodeCardData = {
  name: string;
  nodeKey: string;
  mode?: string | null;
  executor: string;
  agent: boolean;
  viewCount: number;
  dueHours?: number | null;
  planDays?: number | null;
  terminal: boolean;
  join: boolean;
  isStart: boolean;
};

type FlowCardNode = FlowNodeView<FlowNodeCardData>;

function executorLabel(
  executor: Models["Executor"] | null | undefined,
  members?: MemberOption[],
  agents?: AgentSummary[],
) {
  const value = executor ?? { type: "role", role: "owner" };
  if (value.type === "role") {
    const role = value.role ?? "owner";
    return roleLabels[role] ?? role;
  }
  if (value.type === "person") {
    const member = members?.find((item) => item.id === value.membership_id);
    return member?.name ?? "未指定人员";
  }
  if (value.type === "agent") {
    const agent = agents?.find((item) => item.id === value.agent);
    if (!agent) return "未指定智能体";
    return agent.active ? agent.name : `${agent.name}（停用）`;
  }
  return value.type;
}

function FlowNodeCard({ data, selected }: NodeProps<FlowCardNode>) {
  const Icon = data.agent ? Bot : data.mode === "countersign" ? UsersRound : ClipboardCheck;
  return (
    <div
      className={`flow-node-card${selected ? " selected" : ""}`}
      title={`${data.name} · ${data.nodeKey}`}
    >
      <Handle type="target" position={Position.Left} />
      <div className="flow-node-head">
        <span className="flow-node-icon">
          <Icon size={19} />
        </span>
        <div className="min-w-0">
          <strong className="flow-node-name" title={data.name}>
            {data.name || "未命名节点"}
          </strong>
          <span className="flow-node-key mono" title={data.nodeKey}>
            {data.nodeKey}
          </span>
        </div>
      </div>
      <div className="flow-node-keyrow">
        <span className={`flow-node-mode mode-${data.mode ?? "direct"}`}>
          {nodeModeLabel(data.mode)}
        </span>
        <span className="flow-node-flags">
          {data.isStart && <span className="flow-node-flag start">起点</span>}
          {data.terminal && <span className="flow-node-flag terminal">终止</span>}
          {data.join && (
            <span className="flow-node-flag join">
              <GitMerge size={10} />
              汇合
            </span>
          )}
        </span>
      </div>
      <div className="flow-node-meta">
        <span className="flow-node-meta-item">
          <UserRound size={11} />
          <span>{data.executor}</span>
        </span>
        <span className={data.viewCount === 0 ? "flow-node-meta-item warning" : "flow-node-meta-item"}>
          <Layers size={11} />
          <span>{data.viewCount === 0 ? "未配置视图" : `${data.viewCount} 个视图`}</span>
        </span>
        {data.dueHours ? (
          <span className="flow-node-meta-item" title={`期限 ${data.dueHours} 小时`}>
            <Clock size={11} />
            <span>
              <span className="node-time-label">期限 </span>
              {data.dueHours}h
            </span>
          </span>
        ) : null}
        {data.planDays ? (
          <span className="flow-node-meta-item" title={`计划 ${data.planDays} 天`}>
            <CalendarDays size={11} />
            <span>
              <span className="node-time-label">计划 </span>
              {data.planDays} 天
            </span>
          </span>
        ) : null}
      </div>
      <Handle type="source" position={Position.Right} />
      <Handle
        type="source"
        position={Position.Left}
        id="reverse-out"
        isConnectable={false}
        className="flow-route-port"
      />
      <Handle
        type="target"
        position={Position.Right}
        id="reverse-in"
        isConnectable={false}
        className="flow-route-port"
      />
    </div>
  );
}

const flowNodeTypes = { flowNode: FlowNodeCard };
const emptyNodes: FlowNode[] = [];

const canvasFit = { padding: { x: "6%", top: "22px", bottom: "64px" }, maxZoom: 1.2 } as const;

function CanvasZoom() {
  const { zoom } = useViewport();
  const { zoomTo } = useReactFlow();
  return (
    <button type="button" className="canvas-zoom" title="还原至 100%" onClick={() => zoomTo(1)}>
      {Math.round(zoom * 100)}%
    </button>
  );
}

function FlowCanvas({
  flow,
  members,
  agents,
  selectedKey,
  rangeNodes,
  fitToken,
  onSelect,
  onMoveNode,
  onConnect,
  onAddNode,
  onSelectEdge,
}: {
  flow: Flow;
  members?: MemberOption[];
  agents?: AgentSummary[];
  selectedKey: string | null;
  rangeNodes?: string[];
  fitToken: number;
  onSelect: (key: string | null) => void;
  onMoveNode: (key: string, x: number, y: number) => void;
  onConnect: (source: string, target: string) => void;
  onAddNode: (x: number, y: number) => void;
  onSelectEdge: (index: number) => void;
}) {
  const { fitView, screenToFlowPosition } = useReactFlow();
  const overview = useStore((state) => state.transform[2] < 0.65);
  const canvasWidth = useStore((state) => state.width);
  const previousWidth = useRef(0);
  useEffect(() => {
    if (!canvasWidth) return;
    if (previousWidth.current && previousWidth.current !== canvasWidth) {
      fitView(canvasFit);
    }
    previousWidth.current = canvasWidth;
  }, [canvasWidth, fitView]);
  const [nodes, setNodes] = useState<FlowCardNode[]>([]);
  const sourceNodes = flow.nodes ?? emptyNodes;
  useEffect(() => {
    const startKey = flow.start ?? sourceNodes[0]?.key ?? null;
    setNodes(
      sourceNodes.map((node) => ({
        id: node.key,
        type: "flowNode",
        position: { x: node.x ?? 0, y: node.y ?? 0 },
        selected: node.key === selectedKey,
        style:
          rangeNodes && rangeNodes.length > 0 && !rangeNodes.includes(node.key)
            ? { opacity: 0.25 }
            : undefined,
        data: {
          name: node.name,
          nodeKey: node.key,
          mode: node.mode,
          agent: node.executor?.type === "agent",
          executor: executorLabel(node.executor, members, agents),
          viewCount: node.views?.length ?? 0,
          dueHours: node.due_hours,
          planDays: node.plan_days,
          terminal: Boolean(node.terminal),
          join: Boolean(node.join),
          isStart: node.key === startKey,
        },
      })),
    );
  }, [sourceNodes, selectedKey, rangeNodes, flow.start, members, agents]);
  useEffect(() => {
    if (fitToken === 0) return;
    const frame = requestAnimationFrame(() => fitView(canvasFit));
    return () => cancelAnimationFrame(frame);
  }, [fitToken, fitView]);
  const positions = new Map(sourceNodes.map((node) => [node.key, node.x ?? 0]));
  const edges: FlowEdgeView[] = (flow.edges ?? []).map((edge, index) => {
    // In folded rows, direct forward edges out of the side facing the next node.
    const reverse =
      edge.kind !== "return" && (positions.get(edge.from) ?? 0) > (positions.get(edge.to) ?? 0);
    return {
      id: `${edge.from}-${edge.to}-${edge.kind ?? "normal"}-${index}`,
      source: edge.from,
      target: edge.to,
      sourceHandle: reverse ? "reverse-out" : undefined,
      targetHandle: reverse ? "reverse-in" : undefined,
      label:
        edge.kind === "return" ? "退回" : edge.label || (edge.kind === "default" ? "默认" : undefined),
      data: { index },
      animated: edge.kind === "return",
      markerEnd: {
        type: MarkerType.ArrowClosed,
        color: edge.kind === "return" ? "var(--negative)" : "var(--accent)",
      },
      style: {
        stroke: edge.kind === "return" ? "var(--negative)" : "var(--accent)",
        strokeWidth: 1.6,
        opacity:
          rangeNodes?.length && (!rangeNodes.includes(edge.from) || !rangeNodes.includes(edge.to))
            ? 0.25
            : 1,
      },
    };
  });
  return (
    <div
      className="flow-canvas"
      data-dense={sourceNodes.length > 6 || undefined}
      data-overview={overview || undefined}
      role="application"
      aria-label="流程画布"
      onDragOver={(event) => event.preventDefault()}
      onDrop={(event) => {
        event.preventDefault();
        if (!event.dataTransfer.getData("application/flow-node")) return;
        const position = screenToFlowPosition({ x: event.clientX, y: event.clientY });
        onAddNode(position.x, position.y);
      }}
    >
      <ReactFlow
        nodes={nodes}
        edges={edges}
        nodeTypes={flowNodeTypes}
        fitView
        fitViewOptions={canvasFit}
        minZoom={0.1}
        ariaLabelConfig={{
          "controls.ariaLabel": "画布工具",
          "controls.zoomIn.ariaLabel": "放大",
          "controls.zoomOut.ariaLabel": "缩小",
          "controls.fitView.ariaLabel": "适应画布",
          "controls.interactive.ariaLabel": "锁定或解锁画布",
        }}
        onEdgeClick={(_, edge) => onSelectEdge(Number(edge.data?.index))}
        onNodesChange={(changes: NodeChange<FlowCardNode>[]) =>
          setNodes((current) => applyNodeChanges(changes, current))
        }
        onNodeDragStop={(_, node) => onMoveNode(node.id, node.position.x, node.position.y)}
        onNodeClick={(_, node) => onSelect(node.id)}
        onPaneClick={() => onSelect(null)}
        onConnect={(connection: Connection) => {
          if (connection.source && connection.target) onConnect(connection.source, connection.target);
        }}
        deleteKeyCode={null}
      >
        <Background gap={18} size={1.1} color="var(--dot-color)" />
        <Controls orientation="horizontal" fitViewOptions={canvasFit}>
          <CanvasZoom />
        </Controls>
        {sourceNodes.length > 0 ? (
          <Panel position="bottom-right" className="flow-locate">
            <Crosshair size={15} />
            <select
              aria-label="定位节点"
              value=""
              onChange={(event) => {
                const id = event.target.value;
                if (!id) return;
                onSelect(id);
                fitView({ nodes: [{ id }], ...canvasFit, duration: 220 });
              }}
            >
              <option value="" disabled>
                定位节点
              </option>
              {sourceNodes.map((node) => (
                <option key={node.key} value={node.key}>
                  {node.name} · {node.key}
                </option>
              ))}
            </select>
          </Panel>
        ) : (
          <div className="flow-empty-canvas">
            <Workflow size={32} />
            <strong>添加第一个节点</strong>
            <span>点击「新增节点」或将它拖到画布上</span>
          </div>
        )}
      </ReactFlow>
    </div>
  );
}

function nodeModeLabel(mode?: string | null) {
  return taskModeLabels[mode ?? "direct"] ?? "直接办理";
}

export function JsonEditor({
  label,
  value,
  onChange,
  placeholder,
}: {
  label: string;
  value: unknown;
  onChange: (value: unknown) => void;
  placeholder?: string;
}) {
  const [text, setText] = useState(() =>
    value === undefined || value === null ? "" : JSON.stringify(value, null, 2),
  );
  const [error, setError] = useState("");
  return (
    <label>
      {label}
      <textarea
        className="mono"
        rows={3}
        value={text}
        placeholder={placeholder}
        onChange={(event) => {
          setText(event.target.value);
          setError("");
        }}
        onBlur={() => {
          const raw = text.trim();
          if (!raw) {
            setError("");
            onChange(null);
            return;
          }
          try {
            onChange(JSON.parse(raw));
            setError("");
          } catch {
            setError("JSON 格式不正确");
          }
        }}
      />
      {error && <span className="negative text-xs">{error}</span>}
    </label>
  );
}

function TriggerPreview({
  templateId,
  triggerKey,
  triggerType,
}: {
  templateId: string;
  triggerKey: string;
  triggerType: string;
}) {
  const [open, setOpen] = useState(false);
  const [eventKind, setEventKind] = useState("update");
  const [oldValue, setOldValue] = useState<unknown>(null);
  const [newValue, setNewValue] = useState<unknown>(null);
  const [result, setResult] = useState<Models["TriggerPreviewResult"]>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  async function preview() {
    setBusy(true);
    setError("");
    try {
      const response = await api.POST("/api/v1/templates/{id}/trigger-preview", {
        params: { path: { id: templateId } },
        body: {
          trigger_key: triggerKey,
          event: triggerType === "event" ? eventKind : undefined,
          old: oldValue,
          new: newValue,
        },
      });
      setResult(response.data);
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : "预览失败");
    } finally {
      setBusy(false);
    }
  }
  return (
    <div>
      <Button variant="outline" onClick={() => setOpen(!open)}>
        <PlayCircle size={14} />
        预览匹配
      </Button>
      {open && (
        <>
          {triggerType === "event" && (
            <label>
              样例事件
              <select value={eventKind} onChange={(event) => setEventKind(event.target.value)}>
                <option value="create">新增保存</option>
                <option value="update">修改保存</option>
              </select>
            </label>
          )}
          <JsonEditor
            key={`${triggerKey}-preview-old`}
            label="样例记录·变更前"
            value={oldValue}
            placeholder='{"prepare_materials":false}'
            onChange={setOldValue}
          />
          <JsonEditor
            key={`${triggerKey}-preview-new`}
            label="样例记录·当前"
            value={newValue}
            placeholder='{"prepare_materials":true}'
            onChange={setNewValue}
          />
          <Button disabled={busy} onClick={preview}>
            执行预览
          </Button>
          {error && <span className="negative text-xs">{error}</span>}
          {result && (
            <div className={result.matched ? "notice ok" : "notice error"}>
              <strong>{result.matched ? "可匹配" : "不匹配"}</strong>
              {result.target_flow && <span> 目标流程：{result.target_flow}</span>}
              {result.range_name && (
                <span>
                  {" "}
                  · 运行范围：{result.range_name}（{result.range_key}）
                </span>
              )}
              {result.entry_node_name && <span> · 入口：{result.entry_node_name}</span>}
              {result.exits && result.exits.length > 0 && (
                <span>
                  {" "}
                  · 出口：
                  {result.exits
                    .map((exit) => `${exit.node}${exit.action === "*" ? "" : `/${exit.action}`}`)
                    .join("、")}
                </span>
              )}
              {result.blockers.length > 0 && (
                <ul>
                  {result.blockers.map((blocker) => (
                    <li key={blocker}>{blocker}</li>
                  ))}
                </ul>
              )}
            </div>
          )}
        </>
      )}
    </div>
  );
}

function NodeProperties({
  flow,
  node,
  views,
  onUpdate,
  onRename,
  onDelete,
}: {
  flow: Flow;
  node: FlowNode;
  views: Models["ViewDef"][];
  onUpdate: (patch: Partial<FlowNode>) => void;
  onRename: (key: string) => void;
  onDelete: () => void;
}) {
  const members = useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
  const agents = useQuery({
    queryKey: ["agent-options"],
    queryFn: async () => (await api.GET("/api/v1/agents")).data,
  });
  const executor = node.executor ?? { type: "role", role: "owner" };
  const grants = node.views ?? [];
  function updateGrant(index: number, patch: Partial<Models["NodeViewGrant"]>) {
    onUpdate({
      views: grants.map((grant, i) => (i === index ? { ...grant, ...patch } : grant)),
    });
  }
  return (
    <div className="props-body">
      <label>
        节点名称
        <input value={node.name} onChange={(event) => onUpdate({ name: event.target.value })} />
      </label>
      <label>
        节点标识
        <input className="mono" value={node.key} onChange={(event) => onRename(event.target.value)} />
      </label>
      <p className="muted text-xs">流程：{flow.name || flow.key}</p>
      <label>
        说明
        <textarea
          rows={2}
          value={node.description ?? ""}
          onChange={(event) => onUpdate({ description: event.target.value })}
        />
      </label>

      <section className="props-section">
        <h3>视图授权</h3>
        <p className="muted text-xs">请至少添加一个视图，并为每个视图勾选允许的操作。</p>
        {grants.map((grant, index) => (
          // biome-ignore lint/suspicious/noArrayIndexKey: duplicate views are rejected by validation
          <div className="grant-card" key={index}>
            <div className="row gap-2">
              <select
                aria-label="节点视图"
                value={grant.view}
                onChange={(event) => updateGrant(index, { view: event.target.value })}
              >
                <option value="">选择视图</option>
                {views.map((view) => (
                  <option key={view.key} value={view.key}>
                    {view.name}
                  </option>
                ))}
              </select>
              <Button
                variant="ghost"
                title="移除视图授权"
                onClick={() => onUpdate({ views: grants.filter((_, i) => i !== index) })}
              >
                <Trash2 size={14} />
              </Button>
            </div>
            <div className="row gap-2 wrap">
              <span className="muted text-xs">允许动作</span>
              {actions.map((action) => (
                <label key={action} className="inline-check">
                  <input
                    type="checkbox"
                    checked={(grant.actions ?? []).includes(action)}
                    onChange={(event) => {
                      const current = new Set(grant.actions ?? []);
                      if (event.target.checked) current.add(action);
                      else current.delete(action);
                      updateGrant(index, {
                        actions: actions.filter((item) => current.has(item)),
                      });
                    }}
                  />
                  {actionLabels[action]}
                </label>
              ))}
            </div>
            <label className="inline-default">
              记录范围
              <select
                value={grant.scope ?? "all"}
                onChange={(event) => updateGrant(index, { scope: event.target.value })}
              >
                <option value="all">全部记录</option>
                <option value="input">流程关联记录</option>
                <option value="own">本人创建</option>
              </select>
            </label>
          </div>
        ))}
        <Button
          variant="outline"
          onClick={() =>
            onUpdate({
              views: [...grants, { view: views[0]?.key ?? "", actions: ["view"], scope: "all" }],
            })
          }
        >
          <Plus size={14} />
          添加视图授权
        </Button>
      </section>

      <section className="props-section">
        <h3>执行设置</h3>
        <label>
          执行者类型
          <select
            value={executor.type}
            onChange={(event) => {
              const type = event.target.value;
              onUpdate({
                executor:
                  type === "role"
                    ? { type, role: "owner" }
                    : type === "person"
                      ? { type, membership_id: members.data?.[0]?.id ?? null }
                      : { type, agent: "" },
              });
            }}
          >
            <option value="role">角色</option>
            <option value="person">人员</option>
            <option value="agent">智能体</option>
          </select>
        </label>
        {executor.type === "role" && (
          <label>
            执行角色
            <select
              value={executor.role ?? "owner"}
              onChange={(event) => onUpdate({ executor: { ...executor, role: event.target.value } })}
            >
              {roles.map((role) => (
                <option key={role} value={role}>
                  {roleLabels[role]}
                </option>
              ))}
            </select>
          </label>
        )}
        {executor.type === "person" && (
          <label>
            执行人员
            <select
              value={executor.membership_id ?? ""}
              onChange={(event) =>
                onUpdate({
                  executor: { ...executor, membership_id: event.target.value || null },
                })
              }
            >
              <option value="">选择成员</option>
              {members.data?.map((member) => (
                <option key={member.id} value={member.id}>
                  {member.name} · {member.username}
                </option>
              ))}
            </select>
          </label>
        )}
        {executor.type === "agent" && (
          <label>
            执行智能体
            <select
              value={executor.agent ?? ""}
              onChange={(event) =>
                onUpdate({ executor: { ...executor, agent: event.target.value || null } })
              }
            >
              <option value="">选择智能体</option>
              {agents.data?.map((agent) => (
                <option key={agent.id} value={agent.id}>
                  {agent.name} · v{agent.version}
                  {agent.active ? "" : "（停用）"}
                </option>
              ))}
            </select>
          </label>
        )}
        <label>
          办理方式
          <select
            value={node.mode ?? "direct"}
            onChange={(event) => onUpdate({ mode: event.target.value })}
          >
            <option value="direct">直接办理</option>
            <option value="claim">单人认领</option>
            <option value="countersign">多人会签</option>
          </select>
        </label>
        <div className="row gap-3">
          <label className="inline-check">
            <input
              type="checkbox"
              checked={Boolean(node.terminal)}
              onChange={(event) => onUpdate({ terminal: event.target.checked })}
            />
            终止节点
          </label>
          <label className="inline-check">
            <input
              type="checkbox"
              checked={Boolean(node.join)}
              onChange={(event) => onUpdate({ join: event.target.checked })}
            />
            汇合节点
          </label>
          <label className="inline-default">
            期限（小时）
            <input
              type="number"
              min={1}
              value={node.due_hours ?? ""}
              onChange={(event) =>
                onUpdate({
                  due_hours: event.target.value === "" ? null : Number(event.target.value),
                })
              }
            />
          </label>
        </div>
        <label>
          托管证据要求
          <select
            value={node.evidence ?? ""}
            onChange={(event) =>
              onUpdate({ evidence: (event.target.value || null) as Models["NodeDef"]["evidence"] })
            }
          >
            <option value="">沿用已有规则</option>
            <option value="review">批准时检查代码评审</option>
            <option value="build">提交时检查合并构建与制品</option>
          </select>
        </label>
        <label>
          交付要求与输入说明
          <textarea
            rows={3}
            value={node.instructions ?? ""}
            onChange={(event) => onUpdate({ instructions: event.target.value })}
          />
        </label>
        <JsonEditor
          key={`${node.key}-maps`}
          label="自动映射记录"
          value={node.maps ?? null}
          placeholder='[{"view":"tasks","from_view":"requirements","ref_field":"requirement"}]'
          onChange={(value) =>
            onUpdate({
              maps: Array.isArray(value) ? (value as Models["RecordMap"][]) : [],
            })
          }
        />
        <p className="muted text-xs">
          节点开始时，对来源视图的每条实例记录按引用字段选取目标记录；缺少时按节点授权创建草稿并挂到当前实例。
        </p>
      </section>
      <section className="props-section">
        <h3>计划默认值</h3>
        <p className="muted text-xs">
          供项目计划排期使用的可选默认值，与「期限（小时）」的办理时限含义相互独立；具体日期和人员由项目排期时确定。
        </p>
        <div className="row gap-3 wrap">
          <label>
            默认工期（工作日）
            <input
              type="number"
              min={1}
              max={365}
              placeholder="不设置"
              value={node.plan_days ?? ""}
              onChange={(event) =>
                onUpdate({
                  plan_days: event.target.value === "" ? null : Number(event.target.value),
                })
              }
            />
          </label>
          <label>
            计划责任角色
            <select
              value={node.plan_role ?? ""}
              onChange={(event) => onUpdate({ plan_role: event.target.value || null })}
            >
              <option value="">不指定</option>
              {roles.map((role) => (
                <option key={role} value={role}>
                  {roleLabels[role]}
                </option>
              ))}
            </select>
          </label>
        </div>
      </section>
      <Button variant="outline" className="negative" onClick={onDelete}>
        <Trash2 size={15} />
        删除节点
      </Button>
    </div>
  );
}

function RangeProperties({
  range,
  nodes,
  views,
  onUpdate,
  onRename,
  onDelete,
}: {
  range: Range;
  nodes: FlowNode[];
  views: Models["ViewDef"][];
  onUpdate: (patch: Partial<Range>) => void;
  onRename: (key: string) => void;
  onDelete: () => void;
}) {
  const nodeKeys = range.node_keys ?? [];
  const exits = range.exits ?? [];
  return (
    <div className="props-body">
      <label>
        范围名称
        <input value={range.name} onChange={(event) => onUpdate({ name: event.target.value })} />
      </label>
      <label>
        范围标识
        <input className="mono" value={range.key} onChange={(event) => onRename(event.target.value)} />
      </label>
      <label>
        说明
        <textarea
          rows={2}
          value={range.description ?? ""}
          onChange={(event) => onUpdate({ description: event.target.value })}
        />
      </label>
      <label>
        入口节点
        <select value={range.start} onChange={(event) => onUpdate({ start: event.target.value })}>
          <option value="">请选择入口</option>
          {nodes.map((node) => (
            <option key={node.key} value={node.key}>
              {node.name}
            </option>
          ))}
        </select>
      </label>
      <label>
        输入记录视图
        <select
          value={range.input?.view ?? ""}
          onChange={(event) =>
            onUpdate({
              input: event.target.value
                ? {
                    view: event.target.value,
                    required: range.input?.required ?? true,
                    multiple: range.input?.multiple ?? false,
                  }
                : null,
            })
          }
        >
          <option value="">不接收输入记录</option>
          {views.map((view) => (
            <option key={view.key} value={view.key}>
              {view.name}
            </option>
          ))}
        </select>
      </label>
      {range.input && (
        <div className="row gap-3">
          <label className="inline-check">
            <input
              type="checkbox"
              checked={range.input.required ?? true}
              onChange={(event) =>
                onUpdate({
                  input: range.input ? { ...range.input, required: event.target.checked } : null,
                })
              }
            />
            必须有输入记录
          </label>
          <label className="inline-check">
            <input
              type="checkbox"
              checked={range.input.multiple ?? false}
              onChange={(event) =>
                onUpdate({
                  input: range.input ? { ...range.input, multiple: event.target.checked } : null,
                })
              }
            />
            允许传入多条
          </label>
        </div>
      )}
      <section className="props-section">
        <h3>范围内节点</h3>
        {nodes.map((node) => (
          <label key={node.key} className="inline-check">
            <input
              type="checkbox"
              checked={nodeKeys.includes(node.key)}
              onChange={(event) =>
                onUpdate({
                  node_keys: event.target.checked
                    ? [...nodeKeys, node.key]
                    : nodeKeys.filter((key) => key !== node.key),
                })
              }
            />
            {node.name}
            <span className="muted mono">{node.key}</span>
          </label>
        ))}
      </section>
      <section className="props-section">
        <h3>出口（节点与完成动作）</h3>
        {exits.map((exit, index) => (
          <div className="row gap-2" key={`${exit.node}-${exit.action}-${index}`}>
            <select
              aria-label="出口节点"
              value={exit.node}
              onChange={(event) => {
                const next = exits.map((item, i) =>
                  i === index ? { ...item, node: event.target.value } : item,
                );
                onUpdate({ exits: next });
              }}
            >
              {nodes.map((node) => (
                <option key={node.key} value={node.key}>
                  {node.name}
                </option>
              ))}
            </select>
            <select
              aria-label="完成动作"
              value={exit.action}
              onChange={(event) => {
                const next = exits.map((item, i) =>
                  i === index ? { ...item, action: event.target.value } : item,
                );
                onUpdate({ exits: next });
              }}
            >
              <option value="submit">提交</option>
              <option value="approve">通过</option>
            </select>
            <Button
              variant="ghost"
              title="删除出口"
              onClick={() => onUpdate({ exits: exits.filter((_, i) => i !== index) })}
            >
              <Trash2 size={14} />
            </Button>
          </div>
        ))}
        <Button
          variant="outline"
          disabled={nodes.length === 0}
          onClick={() =>
            onUpdate({
              exits: [...exits, { node: range.start || nodes[0]?.key || "", action: "approve" }],
            })
          }
        >
          <Plus size={14} />
          新增出口
        </Button>
      </section>
      <JsonEditor
        key={`${range.key}-preconditions`}
        label="前置条件"
        value={range.preconditions ?? null}
        placeholder='{"field":"confirmed","op":"eq","value":true}'
        onChange={(value) => onUpdate({ preconditions: value })}
      />
      <JsonEditor
        key={`${range.key}-result`}
        label="结果写回映射"
        value={range.result ?? null}
        placeholder='{"view":"requirements","field":"verification_status","value":"通过"}'
        onChange={(value) => onUpdate({ result: value })}
      />
      <Button variant="outline" className="negative" onClick={onDelete}>
        <Trash2 size={15} />
        删除运行范围
      </Button>
    </div>
  );
}

type FlowDesignerProps = {
  templateId: string;
  draft: Def;
  flowIndex: number;
  flowControls: ReactNode;
  onChange: (fn: (current: Def) => Def) => void;
  selectedNode: string | null;
  selectedRange: string | null;
  onSelectNode: (key: string | null) => void;
  onSelectRange: (key: string | null) => void;
};

export function FlowDesigner(props: FlowDesignerProps) {
  return (
    <ReactFlowProvider>
      <FlowWorkspace {...props} />
    </ReactFlowProvider>
  );
}

function FlowWorkspace({
  flowIndex,
  flowControls,
  templateId,
  draft,
  onChange,
  selectedNode,
  selectedRange,
  onSelectNode,
  onSelectRange,
}: FlowDesignerProps) {
  const flow = draft.flows[flowIndex];
  const [fitToken, setFitToken] = useState(0);
  const propsPanel = useRef<HTMLElement>(null);
  const { setCenter } = useReactFlow();
  const confirm = useConfirm();
  const members = useQuery({
    queryKey: ["member-options"],
    queryFn: async () => (await api.GET("/api/v1/member-options")).data,
  });
  const agents = useQuery({
    queryKey: ["agent-options"],
    queryFn: async () => (await api.GET("/api/v1/agents")).data,
  });
  function createMainFlow() {
    onSelectNode(null);
    onSelectRange(null);
    onChange((current) => ({
      ...current,
      flows: [
        ...(current.flows ?? []),
        {
          key: nextKey("flow", new Set((current.flows ?? []).map((f) => f.key))),
          name: "主流程",
          description: "",
          start: null,
          input: null,
          nodes: [],
          edges: [],
          ranges: [],
        },
      ].slice(0, 1),
    }));
  }
  if (!flow)
    return (
      <div className="empty flow-placeholder">
        <h2>还没有主流程</h2>
        <p className="muted">
          每个模板版本只有一张主流程图。创建后可在图中拖拽节点、连接分支并设置运行范围。
        </p>
        <Button onClick={createMainFlow}>
          <Plus size={15} />
          创建主流程
        </Button>
      </div>
    );
  const nodes = flow.nodes ?? [];
  const edges = flow.edges ?? [];
  const ranges = flow.ranges ?? [];
  const selectedRangeObj = ranges.find((range) => range.key === selectedRange) ?? null;
  const triggers = draft.triggers.filter((trigger) => trigger.target_flow === flow.key);
  const selected = nodes.find((node) => node.key === selectedNode) ?? null;

  function updateFlow(fn: (current: Flow) => Flow) {
    onChange((current) => ({
      ...current,
      flows: current.flows.map((item, index) => (index === flowIndex ? fn(item) : item)),
    }));
  }
  function addNode(x?: number, y?: number) {
    const key = nextKey("node", new Set(nodes.map((node) => node.key)));
    const anchor = selected ?? nodes.at(-1);
    const left = x ?? (anchor ? (anchor.x ?? 0) + 292 : 100);
    let top = y ?? anchor?.y ?? 100;
    if (y === undefined) {
      while (
        nodes.some((node) => Math.abs((node.x ?? 0) - left) < 240 && Math.abs((node.y ?? 0) - top) < 150)
      ) {
        top += 160;
      }
    }
    updateFlow((current) => ({
      ...current,
      nodes: [
        ...(current.nodes ?? []),
        {
          key,
          name: "新节点",
          description: "",
          x: left,
          y: top,
          mode: "direct",
          terminal: false,
          join: false,
          views: [],
          executor: { type: "role", role: "owner" },
          due_hours: null,
          plan_days: null,
          plan_role: null,
          instructions: "",
        },
      ],
    }));
    onSelectRange(null);
    onSelectNode(key);
    if (x === undefined) {
      if (nodes.length < 3) setFitToken((value) => value + 1);
      else setCenter(left + 112, top + 54, { zoom: 1, duration: 220 });
    }
  }
  function updateNode(key: string, patch: Partial<FlowNode>) {
    updateFlow((current) => ({
      ...current,
      nodes: (current.nodes ?? []).map((node) => (node.key === key ? { ...node, ...patch } : node)),
    }));
  }
  function renameNode(oldKey: string, newKey: string) {
    updateFlow((current) => ({
      ...current,
      start: current.start === oldKey ? newKey : current.start,
      nodes: (current.nodes ?? []).map((node) =>
        node.key === oldKey ? { ...node, key: newKey } : node,
      ),
      edges: (current.edges ?? []).map((edge) => ({
        ...edge,
        from: edge.from === oldKey ? newKey : edge.from,
        to: edge.to === oldKey ? newKey : edge.to,
      })),
      ranges: (current.ranges ?? []).map((range) => ({
        ...range,
        start: range.start === oldKey ? newKey : range.start,
        node_keys: (range.node_keys ?? []).map((key) => (key === oldKey ? newKey : key)),
        exits: (range.exits ?? []).map((exit) =>
          exit.node === oldKey ? { ...exit, node: newKey } : exit,
        ),
      })),
    }));
    onSelectNode(newKey);
  }
  async function deleteNode(key: string) {
    const affectedRanges = ranges.filter(
      (range) => range.start === key || (range.node_keys ?? []).includes(key),
    );
    if (affectedRanges.length > 0) {
      const names = affectedRanges.map((range) => range.name || range.key).join("、");
      const boundTriggers = triggers
        .filter((trigger) => affectedRanges.some((range) => range.key === trigger.range_key))
        .map((trigger) => trigger.name || trigger.key)
        .join("、");
      const message = boundTriggers
        ? `该节点被运行范围 ${names} 使用，并关联触发规则 ${boundTriggers}。删除后这些范围需要调整。`
        : `该节点被运行范围 ${names} 使用。删除后这些范围需要调整。`;
      if (
        !(await confirm({
          title: "删除节点？",
          description: message,
          confirmText: "删除节点",
          destructive: true,
        }))
      )
        return;
    }
    updateFlow((current) => ({
      ...current,
      start: current.start === key ? null : current.start,
      nodes: (current.nodes ?? []).filter((node) => node.key !== key),
      edges: (current.edges ?? []).filter((edge) => edge.from !== key && edge.to !== key),
      ranges: (current.ranges ?? []).map((range) => ({
        ...range,
        start: range.start === key ? "" : range.start,
        node_keys: (range.node_keys ?? []).filter((node) => node !== key),
        exits: (range.exits ?? []).filter((exit) => exit.node !== key),
      })),
    }));
    onSelectNode(null);
  }
  function updateRange(key: string, patch: Partial<Range>) {
    updateFlow((current) => ({
      ...current,
      ranges: (current.ranges ?? []).map((range) =>
        range.key === key ? { ...range, ...patch } : range,
      ),
    }));
  }
  function renameRange(oldKey: string, newKey: string) {
    if (!newKey || newKey === oldKey) return;
    onChange((current) => ({
      ...current,
      flows: current.flows.map((item) =>
        item.key !== flow.key
          ? item
          : {
              ...item,
              ranges: (item.ranges ?? []).map((range) =>
                range.key === oldKey ? { ...range, key: newKey } : range,
              ),
            },
      ),
      triggers: current.triggers.map((trigger) =>
        trigger.target_flow === flow.key && trigger.range_key === oldKey
          ? { ...trigger, range_key: newKey }
          : trigger,
      ),
    }));
    onSelectRange(newKey);
  }
  async function removeRange(key: string) {
    const name = ranges.find((range) => range.key === key)?.name ?? key;
    if (
      !(await confirm({
        title: `删除运行范围「${name}」？`,
        description: "绑定它的触发规则也会改为全程。",
        confirmText: "删除范围",
        destructive: true,
      }))
    )
      return;
    onChange((current) => ({
      ...current,
      flows: current.flows.map((item) =>
        item.key !== flow.key
          ? item
          : {
              ...item,
              ranges: (item.ranges ?? []).filter((range) => range.key !== key),
            },
      ),
      triggers: current.triggers.map((trigger) =>
        trigger.target_flow === flow.key && trigger.range_key === key
          ? { ...trigger, range_key: "full" }
          : trigger,
      ),
    }));
    onSelectRange(null);
  }
  function connect(source: string, target: string) {
    if (source === target) return;
    updateFlow((current) => {
      const currentEdges = current.edges ?? [];
      if (
        currentEdges.some((edge) => edge.from === source && edge.to === target && edge.kind === "normal")
      )
        return current;
      return {
        ...current,
        edges: [...currentEdges, { from: source, to: target, kind: "normal", label: "" }],
      };
    });
  }
  function autoLayout() {
    const positions = layoutFlow(nodes, edges, {
      start: flow.start,
      columnGap: 310,
      nodeGap: 160,
      rowGap: 160,
    });
    if (Object.keys(positions).length === 0) return;
    updateFlow((current) => ({
      ...current,
      nodes: (current.nodes ?? []).map((node) => {
        const position = positions[node.key];
        return position ? { ...node, x: position.x, y: position.y } : node;
      }),
    }));
    setFitToken((current) => current + 1);
  }
  function updateEdge(index: number, patch: Partial<FlowEdge>) {
    updateFlow((current) => ({
      ...current,
      edges: (current.edges ?? []).map((edge, i) => (i === index ? { ...edge, ...patch } : edge)),
    }));
  }
  function addTrigger() {
    const key = nextKey("trigger", new Set(draft.triggers.map((t) => t.key)));
    onChange((current) => ({
      ...current,
      triggers: [
        ...current.triggers,
        {
          key,
          name: "手动发起",
          type: "manual",
          target_flow: flow.key,
          range_key: selectedRange ?? "full",
          enabled: true,
          roles: ["owner", "editor"],
          members: [],
          views: flow.input?.view ? [flow.input.view] : [],
        },
      ],
    }));
  }
  function addEventTrigger() {
    const key = nextKey("trigger", new Set(draft.triggers.map((t) => t.key)));
    onChange((current) => ({
      ...current,
      triggers: [
        ...current.triggers,
        {
          key,
          name: "事件触发",
          type: "event",
          target_flow: flow.key,
          range_key: selectedRange ?? "full",
          enabled: true,
          source_view: draft.views[0]?.key ?? null,
          event: "save",
          conditions: null,
          inputs: null,
        },
      ],
    }));
  }
  function addAgentTrigger() {
    const key = nextKey("trigger", new Set(draft.triggers.map((t) => t.key)));
    onChange((current) => ({
      ...current,
      triggers: [
        ...current.triggers,
        {
          key,
          name: "智能体触发",
          type: "agent",
          target_flow: flow.key,
          range_key: selectedRange ?? "full",
          enabled: true,
          agents: [],
          inputs: null,
        },
      ],
    }));
  }
  function updateTrigger(key: string, patch: Partial<Trigger>) {
    onChange((current) => ({
      ...current,
      triggers: current.triggers.map((trigger) =>
        trigger.key === key ? { ...trigger, ...patch } : trigger,
      ),
    }));
  }
  function removeTrigger(key: string) {
    onChange((current) => ({
      ...current,
      triggers: current.triggers.filter((trigger) => trigger.key !== key),
    }));
  }
  function renameFlow(newKey: string) {
    const oldKey = flow.key;
    onChange((current) => ({
      ...current,
      flows: current.flows.map((item, index) => ({
        ...item,
        key: index === flowIndex ? newKey : item.key,
        edges: item.edges?.map((edge) =>
          edge.subflow === oldKey ? { ...edge, subflow: newKey } : edge,
        ),
      })),
      triggers: current.triggers.map((trigger) =>
        trigger.target_flow === oldKey ? { ...trigger, target_flow: newKey } : trigger,
      ),
    }));
  }

  return (
    <div className="flow-designer">
      <section className="flow-canvas-panel">
        <div className="flow-toolbar">
          {flowControls}
          <div className="flow-canvas-actions">
            <Button
              variant="ghost"
              onClick={autoLayout}
              disabled={!nodes.length}
              aria-label="自动布局"
              title="按流程先后排列节点，可撤销"
            >
              <Workflow size={16} />
              <span>自动布局</span>
            </Button>
            <Button
              className="accent-action"
              variant="outline"
              draggable
              onDragStart={(event) => event.dataTransfer.setData("application/flow-node", "new")}
              onClick={() => addNode()}
              title="点击添加或拖动到画布上"
            >
              <Plus size={16} />
              新增节点
            </Button>
          </div>
        </div>
        <FlowCanvas
          flow={flow}
          members={members.data}
          agents={agents.data}
          selectedKey={selectedNode}
          rangeNodes={selectedRangeObj?.node_keys ?? undefined}
          fitToken={fitToken}
          onSelect={(key) => {
            onSelectNode(key);
            if (key) onSelectRange(null);
          }}
          onMoveNode={(key, x, y) => updateNode(key, { x, y })}
          onConnect={connect}
          onAddNode={addNode}
          onSelectEdge={(index) => {
            onSelectRange(null);
            onSelectNode(null);
            requestAnimationFrame(() => {
              const card = propsPanel.current?.querySelectorAll<HTMLElement>(".edge-card")[index];
              card?.scrollIntoView({ block: "nearest" });
              card?.querySelector("select")?.focus({ preventScroll: true });
            });
          }}
        />
        <div className="flow-status">
          <span>
            <SquareDashed size={14} />
            {nodes.length} 个节点
          </span>
          <span>
            <GitBranch size={14} />
            {edges.length} 条连线
          </span>
          <span className="flow-tip">
            <MousePointer2 size={14} />
            从节点右侧圆点拖至另一节点左侧即可连线
          </span>
        </div>
      </section>
      <section
        className="flow-props-panel"
        ref={propsPanel}
        key={
          selected
            ? `node-${nodes.indexOf(selected)}`
            : selectedRangeObj
              ? `range-${ranges.indexOf(selectedRangeObj)}`
              : "flow"
        }
      >
        <div className="props-heading">
          <h2>
            {selected ? (
              <>
                <SquareDashed size={17} />
                节点属性
              </>
            ) : selectedRangeObj ? (
              <>
                <Route size={17} />
                运行范围属性
              </>
            ) : (
              <>
                <Settings2 size={17} />
                流程属性
              </>
            )}
          </h2>
          {(selected || selectedRangeObj) && (
            <Button
              variant="ghost"
              title="返回流程属性"
              aria-label="返回流程属性"
              onClick={() => {
                onSelectNode(null);
                onSelectRange(null);
              }}
            >
              <X size={16} />
            </Button>
          )}
        </div>
        {!selected && selectedRangeObj ? (
          <RangeProperties
            range={selectedRangeObj}
            nodes={nodes}
            views={draft.views}
            onUpdate={(patch) => updateRange(selectedRangeObj.key, patch)}
            onRename={(key) => renameRange(selectedRangeObj.key, key)}
            onDelete={() => removeRange(selectedRangeObj.key)}
          />
        ) : selected ? (
          <NodeProperties
            flow={flow}
            node={selected}
            views={draft.views}
            onUpdate={(patch) => updateNode(selected.key, patch)}
            onRename={(key) => {
              if (key && key !== selected.key) renameNode(selected.key, key);
            }}
            onDelete={() => deleteNode(selected.key)}
          />
        ) : (
          <div className="props-body">
            <label>
              流程名称
              <input
                value={flow.name}
                onChange={(event) => updateFlow((current) => ({ ...current, name: event.target.value }))}
              />
            </label>
            <label>
              流程标识
              <input
                className="mono"
                value={flow.key}
                onChange={(event) => {
                  if (event.target.value) renameFlow(event.target.value);
                }}
              />
            </label>
            <label>
              说明
              <textarea
                rows={2}
                value={flow.description ?? ""}
                onChange={(event) =>
                  updateFlow((current) => ({ ...current, description: event.target.value }))
                }
              />
            </label>
            <label>
              起始节点
              <select
                value={flow.start ?? ""}
                onChange={(event) =>
                  updateFlow((current) => ({
                    ...current,
                    start: event.target.value || null,
                  }))
                }
              >
                <option value="">按节点顺序（第一个）</option>
                {nodes.map((node) => (
                  <option key={node.key} value={node.key}>
                    {node.name}
                  </option>
                ))}
              </select>
            </label>
            <label>
              输入记录视图
              <select
                value={flow.input?.view ?? ""}
                onChange={(event) =>
                  updateFlow((current) => ({
                    ...current,
                    input: event.target.value
                      ? {
                          view: event.target.value,
                          required: current.input?.required ?? true,
                          multiple: current.input?.multiple ?? false,
                        }
                      : null,
                  }))
                }
              >
                <option value="">不接收输入记录</option>
                {draft.views.map((view) => (
                  <option key={view.key} value={view.key}>
                    {view.name}
                  </option>
                ))}
              </select>
            </label>
            {flow.input && (
              <div className="row gap-3">
                <label className="inline-check">
                  <input
                    type="checkbox"
                    checked={flow.input.required ?? true}
                    onChange={(event) =>
                      updateFlow((current) => ({
                        ...current,
                        input: current.input
                          ? { ...current.input, required: event.target.checked }
                          : null,
                      }))
                    }
                  />
                  必须有输入记录
                </label>
                <label className="inline-check">
                  <input
                    type="checkbox"
                    checked={flow.input.multiple ?? false}
                    onChange={(event) =>
                      updateFlow((current) => ({
                        ...current,
                        input: current.input
                          ? { ...current.input, multiple: event.target.checked }
                          : null,
                      }))
                    }
                  />
                  允许传入多条
                </label>
              </div>
            )}

            <section className="props-section">
              <h3>
                <GitBranch size={15} />
                连线 <span className="editor-count">{edges.length}</span>
              </h3>
              {edges.length === 0 && (
                <p className="muted text-xs">
                  {nodes.length < 2
                    ? "至少需要两个节点才能创建连线。"
                    : "可在画布上拖动节点连接点，或从这里添加连线。"}
                </p>
              )}
              {edges.map((edge, index) => (
                <div className="edge-card" key={`${edge.from}-${edge.to}-${index}`}>
                  <div className="row gap-2">
                    <select
                      aria-label="连线起点"
                      value={edge.from}
                      onChange={(event) => updateEdge(index, { from: event.target.value })}
                    >
                      {nodes.map((node) => (
                        <option key={node.key} value={node.key}>
                          {node.name}
                        </option>
                      ))}
                    </select>
                    <span>→</span>
                    <select
                      aria-label="连线终点"
                      value={edge.to}
                      onChange={(event) => updateEdge(index, { to: event.target.value })}
                    >
                      {nodes.map((node) => (
                        <option key={node.key} value={node.key}>
                          {node.name}
                        </option>
                      ))}
                    </select>
                    <Button
                      variant="ghost"
                      title="删除连线"
                      onClick={() =>
                        updateFlow((current) => ({
                          ...current,
                          edges: (current.edges ?? []).filter((_, i) => i !== index),
                        }))
                      }
                    >
                      <Trash2 size={14} />
                    </Button>
                  </div>
                  <div className="row gap-2">
                    <select
                      aria-label="连线类型"
                      value={edge.kind ?? "normal"}
                      onChange={(event) => {
                        const kind = event.target.value;
                        if (kind === "wait") {
                          updateEdge(index, {
                            kind,
                            subflow: null,
                            wait: edge.wait ?? {
                              kind: "external",
                              description: "",
                              follower_membership_id: null,
                              due_hours: null,
                            },
                          });
                        } else if (kind === "subflow") {
                          updateEdge(index, {
                            kind,
                            wait: null,
                            subflow: flow.key,
                            subflow_range: edge.subflow_range ?? null,
                            on_cancel: edge.on_cancel ?? "block",
                          });
                        } else {
                          updateEdge(index, {
                            kind,
                            wait: null,
                            subflow: null,
                            subflow_range: null,
                            on_cancel: null,
                          });
                        }
                      }}
                    >
                      <option value="normal">普通</option>
                      <option value="default">默认去向</option>
                      <option value="return">退回</option>
                      <option value="condition">条件</option>
                      <option value="parallel">并行</option>
                      <option value="wait">等待</option>
                      <option value="subflow">子流程</option>
                    </select>
                    <input
                      aria-label="连线标签"
                      placeholder="显示标签"
                      value={edge.label ?? ""}
                      onChange={(event) => updateEdge(index, { label: event.target.value })}
                    />
                  </div>
                  {(edge.kind ?? "normal") === "condition" && (
                    <JsonEditor
                      key={`${edge.from}-${edge.to}-${index}-condition`}
                      label="条件"
                      value={edge.condition ?? null}
                      placeholder='{"all":[{"field":"字段标识","op":"changed_from_to","from":false,"to":true}]}'
                      onChange={(value) => updateEdge(index, { condition: value })}
                    />
                  )}
                  {(edge.kind ?? "normal") === "wait" && (
                    <div className="wait-config">
                      <label>
                        等待类型
                        <select
                          value={edge.wait?.kind ?? "external"}
                          onChange={(event) =>
                            updateEdge(index, {
                              wait: {
                                kind: event.target.value,
                                description: edge.wait?.description ?? "",
                                follower_membership_id: edge.wait?.follower_membership_id ?? null,
                                due_hours: edge.wait?.due_hours ?? null,
                              },
                            })
                          }
                        >
                          <option value="person">等待人员</option>
                          <option value="credential">等待凭证</option>
                          <option value="external">外部依赖</option>
                          <option value="subtask">子任务</option>
                        </select>
                      </label>
                      <label>
                        等待说明
                        <input
                          value={edge.wait?.description ?? ""}
                          onChange={(event) =>
                            updateEdge(index, {
                              wait: {
                                kind: edge.wait?.kind ?? "external",
                                description: event.target.value,
                                follower_membership_id: edge.wait?.follower_membership_id ?? null,
                                due_hours: edge.wait?.due_hours ?? null,
                              },
                            })
                          }
                        />
                      </label>
                      <label>
                        跟进人
                        <select
                          value={edge.wait?.follower_membership_id ?? ""}
                          onChange={(event) =>
                            updateEdge(index, {
                              wait: {
                                kind: edge.wait?.kind ?? "external",
                                description: edge.wait?.description ?? "",
                                follower_membership_id: event.target.value || null,
                                due_hours: edge.wait?.due_hours ?? null,
                              },
                            })
                          }
                        >
                          <option value="">不指定</option>
                          {members.data?.map((member) => (
                            <option key={member.id} value={member.id}>
                              {member.name} · {member.username}
                            </option>
                          ))}
                        </select>
                      </label>
                      <label>
                        预计解除（小时）
                        <input
                          type="number"
                          min={1}
                          value={edge.wait?.due_hours ?? ""}
                          onChange={(event) =>
                            updateEdge(index, {
                              wait: {
                                kind: edge.wait?.kind ?? "external",
                                description: edge.wait?.description ?? "",
                                follower_membership_id: edge.wait?.follower_membership_id ?? null,
                                due_hours: event.target.value === "" ? null : Number(event.target.value),
                              },
                            })
                          }
                        />
                      </label>
                    </div>
                  )}
                  {(edge.kind ?? "normal") === "subflow" && (
                    <label>
                      调用的局部范围
                      <select
                        value={
                          edge.subflow === flow.key
                            ? (edge.subflow_range ?? "")
                            : edge.subflow
                              ? "@" + edge.subflow
                              : ""
                        }
                        onChange={(event) => {
                          const target = event.target.value;
                          updateEdge(
                            index,
                            target.startsWith("@")
                              ? { subflow: target.slice(1), subflow_range: null }
                              : { subflow: target ? flow.key : null, subflow_range: target || null },
                          );
                        }}
                      >
                        <option value="">选择局部范围或子流程</option>
                        {draft.flows
                          .filter((f) => f.reusable && f.key !== flow.key)
                          .map((f) => (
                            <option key={f.key} value={"@" + f.key}>
                              子流程 · {f.name}
                            </option>
                          ))}
                        {ranges.map((range) => (
                          <option key={range.key} value={range.key}>
                            {range.name}（{range.key}）
                          </option>
                        ))}
                      </select>
                    </label>
                  )}
                  {(edge.kind ?? "normal") === "subflow" && (
                    <label>
                      被调用范围取消时
                      <select
                        value={edge.on_cancel ?? "block"}
                        onChange={(event) => updateEdge(index, { on_cancel: event.target.value })}
                      >
                        <option value="block">阻塞调用方，人工补办/改派/终止</option>
                        <option value="retry">自动补办（最多 3 次）</option>
                        <option value="cancel">终止调用方</option>
                      </select>
                    </label>
                  )}
                </div>
              ))}
              <Button
                variant="outline"
                disabled={nodes.length < 2}
                onClick={() =>
                  updateFlow((current) => ({
                    ...current,
                    edges: [
                      ...(current.edges ?? []),
                      {
                        from: nodes[0]?.key ?? "",
                        to: nodes[1]?.key ?? "",
                        kind: "normal",
                        label: "",
                      },
                    ],
                  }))
                }
              >
                <Plus size={14} />
                新增连线
              </Button>
            </section>

            <section className="props-section">
              <h3>
                <Zap size={15} />
                触发设置 <span className="editor-count">{triggers.length}</span>
              </h3>
              <p className="muted text-xs">
                手动发起可限定角色或人员。记录保存后可按条件自动触发，智能体需单独授权。
              </p>
              {triggers.length === 0 && <p className="muted text-xs">暂无触发规则</p>}
              {triggers.map((trigger, index) => (
                // biome-ignore lint/suspicious/noArrayIndexKey: trigger identifiers are editable
                <div className="trigger-card" key={index}>
                  <div className="row gap-2">
                    <input
                      aria-label="触发标识"
                      className="mono"
                      value={trigger.key}
                      onChange={(event) => updateTrigger(trigger.key, { key: event.target.value })}
                    />
                    <Button
                      variant="ghost"
                      title="删除触发规则"
                      onClick={() => removeTrigger(trigger.key)}
                    >
                      <Trash2 size={14} />
                    </Button>
                  </div>
                  <input
                    placeholder="触发名称"
                    aria-label="触发名称"
                    value={trigger.name ?? ""}
                    onChange={(event) => updateTrigger(trigger.key, { name: event.target.value })}
                  />
                  <label>
                    触发类型
                    <select
                      value={trigger.type}
                      onChange={(event) => {
                        const type = event.target.value;
                        updateTrigger(
                          trigger.key,
                          type === "event"
                            ? {
                                type,
                                source_view: trigger.source_view ?? draft.views[0]?.key ?? null,
                                event: trigger.event ?? "save",
                              }
                            : type === "manual"
                              ? {
                                  type,
                                  roles: trigger.roles?.length ? trigger.roles : ["owner", "editor"],
                                  views: trigger.views?.length
                                    ? trigger.views
                                    : flow.input?.view
                                      ? [flow.input.view]
                                      : [],
                                }
                              : type === "agent"
                                ? {
                                    type,
                                    agents: trigger.agents?.length ? trigger.agents : [],
                                  }
                                : { type },
                        );
                      }}
                    >
                      <option value="manual">手动触发</option>
                      <option value="event">事件触发</option>
                      <option value="agent">智能体触发</option>
                    </select>
                  </label>
                  <label>
                    运行范围
                    <select
                      value={trigger.range_key ?? "full"}
                      onChange={(event) => updateTrigger(trigger.key, { range_key: event.target.value })}
                    >
                      <option value="full">全程</option>
                      {ranges.map((range) => (
                        <option key={range.key} value={range.key}>
                          {range.name}（{range.key}）
                        </option>
                      ))}
                    </select>
                  </label>
                  <label className="inline-check">
                    <input
                      type="checkbox"
                      checked={trigger.enabled ?? true}
                      onChange={(event) => updateTrigger(trigger.key, { enabled: event.target.checked })}
                    />
                    启用
                  </label>
                  {trigger.type === "manual" && (
                    <div className="row gap-2 wrap">
                      {roles.map((role) => (
                        <label key={role} className="inline-check">
                          <input
                            type="checkbox"
                            checked={(trigger.roles ?? []).includes(role)}
                            onChange={(event) => {
                              const current = new Set(trigger.roles ?? []);
                              if (event.target.checked) current.add(role);
                              else current.delete(role);
                              updateTrigger(trigger.key, {
                                roles: roles.filter((item) => current.has(item)),
                              });
                            }}
                          />
                          {roleLabels[role]}
                        </label>
                      ))}
                    </div>
                  )}
                  {trigger.type === "manual" && (
                    <div className="row gap-2 wrap">
                      <span className="muted text-xs">入口视图</span>
                      {draft.views.map((view) => (
                        <label key={view.key} className="inline-check">
                          <input
                            type="checkbox"
                            checked={(trigger.views ?? []).includes(view.key)}
                            onChange={(event) => {
                              const current = new Set(trigger.views ?? []);
                              if (event.target.checked) current.add(view.key);
                              else current.delete(view.key);
                              updateTrigger(trigger.key, {
                                views: draft.views
                                  .map((item) => item.key)
                                  .filter((key) => current.has(key)),
                              });
                            }}
                          />
                          {view.name}
                        </label>
                      ))}
                    </div>
                  )}
                  {trigger.type === "manual" && (
                    <div className="row gap-2 wrap">
                      <span className="muted text-xs">发起人员</span>
                      {members.data?.map((member) => (
                        <label key={member.id} className="inline-check">
                          <input
                            type="checkbox"
                            checked={(trigger.members ?? []).includes(member.id)}
                            onChange={(event) => {
                              const current = new Set(trigger.members ?? []);
                              if (event.target.checked) current.add(member.id);
                              else current.delete(member.id);
                              updateTrigger(trigger.key, {
                                members: (members.data ?? [])
                                  .map((item) => item.id)
                                  .filter((id) => current.has(id)),
                              });
                            }}
                          />
                          {member.name}
                        </label>
                      ))}
                    </div>
                  )}
                  {trigger.type === "manual" && (
                    <JsonEditor
                      key={`${trigger.key}-manual-conditions`}
                      label="记录条件"
                      value={trigger.conditions ?? null}
                      placeholder='{"all":[{"field":"api_key","op":"equals","value":"yes"}]}'
                      onChange={(value) => updateTrigger(trigger.key, { conditions: value })}
                    />
                  )}
                  {trigger.type === "event" && (
                    <>
                      <label>
                        来源视图
                        <select
                          value={trigger.source_view ?? ""}
                          onChange={(event) =>
                            updateTrigger(trigger.key, {
                              source_view: event.target.value || null,
                            })
                          }
                        >
                          <option value="">选择视图</option>
                          {draft.views.map((view) => (
                            <option key={view.key} value={view.key}>
                              {view.name}
                            </option>
                          ))}
                        </select>
                      </label>
                      <label>
                        事件类型
                        <select
                          value={trigger.event ?? "save"}
                          onChange={(event) => updateTrigger(trigger.key, { event: event.target.value })}
                        >
                          <option value="save">任意保存</option>
                          <option value="create">新增保存</option>
                          <option value="update">修改保存</option>
                          <option value="field_change">指定字段变化</option>
                        </select>
                      </label>
                      <JsonEditor
                        key={`${trigger.key}-conditions`}
                        label="条件组"
                        value={trigger.conditions ?? null}
                        placeholder='{"all":[{"field":"prepare_materials","op":"changed_from_to","from":false,"to":true}]}'
                        onChange={(value) => updateTrigger(trigger.key, { conditions: value })}
                      />
                      <JsonEditor
                        key={`${trigger.key}-inputs`}
                        label="输入映射"
                        value={trigger.inputs ?? null}
                        placeholder='{"activities":["$event.record_id"]}'
                        onChange={(value) => updateTrigger(trigger.key, { inputs: value })}
                      />
                      <p className="muted text-xs">
                        条件操作：equals、contains、range、changed_from_to、changed；使用 all/any
                        组合。空条件匹配所选事件的每次发生。
                      </p>
                    </>
                  )}
                  {trigger.type === "agent" && (
                    <>
                      <div className="row gap-2 wrap">
                        <span className="muted text-xs">授权智能体</span>
                        {agents.data?.map((agent) => (
                          <label key={agent.id} className="inline-check">
                            <input
                              type="checkbox"
                              checked={(trigger.agents ?? []).includes(agent.id)}
                              onChange={(event) => {
                                const current = new Set(trigger.agents ?? []);
                                if (event.target.checked) current.add(agent.id);
                                else current.delete(agent.id);
                                updateTrigger(trigger.key, {
                                  agents: (agents.data ?? [])
                                    .map((item) => item.id)
                                    .filter((id) => current.has(id)),
                                });
                              }}
                            />
                            {agent.name}
                          </label>
                        ))}
                        {agents.isError && <span className="muted text-xs">无法加载智能体列表</span>}
                      </div>
                      <JsonEditor
                        key={`${trigger.key}-agent-inputs`}
                        label="输入映射"
                        value={trigger.inputs ?? null}
                        placeholder='{"activities":["$event.record_id"]}'
                        onChange={(value) => updateTrigger(trigger.key, { inputs: value })}
                      />
                      <p className="muted text-xs">
                        只有被授权的智能体在工具权限内才能发起该流程；节点执行者身份不会自动获得发起权。
                      </p>
                    </>
                  )}
                  <TriggerPreview
                    templateId={templateId}
                    triggerKey={trigger.key}
                    triggerType={trigger.type}
                  />
                </div>
              ))}
              <Button variant="outline" onClick={addTrigger}>
                <Plus size={14} />
                新增手动触发
              </Button>
              <Button variant="outline" onClick={addEventTrigger}>
                <Plus size={14} />
                新增事件触发
              </Button>
              <Button variant="outline" onClick={addAgentTrigger}>
                <Plus size={14} />
                新增智能体触发
              </Button>
            </section>
          </div>
        )}
      </section>
    </div>
  );
}

export type { Def as TemplateDraft };
