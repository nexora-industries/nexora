export type LayoutNode = {
  key: string;
  x?: number | null;
  y?: number | null;
};

export type LayoutEdge = {
  from: string;
  to: string;
  kind?: string | null;
};

export type FlowLayoutOptions = {
  /** 主流程起点；缺省时取可达节点最多的无入线节点。 */
  start?: string | null;
  /** 每行最多容纳的层数；超出的层折到下一行并反向排布。 */
  columns?: number;
  columnGap?: number;
  nodeGap?: number;
  rowGap?: number;
  margin?: number;
};

export type FlowLayoutPosition = { x: number; y: number };

const DEFAULTS: Required<Omit<FlowLayoutOptions, "start">> = {
  columns: 6,
  columnGap: 250,
  nodeGap: 110,
  rowGap: 100,
  margin: 60,
};

type Dag = {
  order: string[];
  outgoing: Map<string, string[]>;
  incoming: Map<string, string[]>;
  forwardRank: Map<string, number>;
};

/**
 * 正向连线决定节点层级；退回边保留在画布上，但不参与分层，避免反馈循环把整条流程压成同一层。
 * 对仍未通过检查的草稿，若正向连线自身成环，按最小入度破除环后再分层。
 */
function buildDag(nodes: readonly LayoutNode[], edges: readonly LayoutEdge[]): Dag {
  const keys = nodes.map((node) => node.key);
  const keySet = new Set(keys);
  const outgoing = new Map<string, string[]>();
  const incoming = new Map<string, string[]>();
  const indegree = new Map<string, number>();
  for (const key of keys) {
    outgoing.set(key, []);
    incoming.set(key, []);
    indegree.set(key, 0);
  }
  const seen = new Set<string>();
  for (const edge of edges) {
    if (edge.from === edge.to) continue;
    if (!keySet.has(edge.from) || !keySet.has(edge.to)) continue;
    if (edge.kind === "return") continue;
    const pair = `${edge.from}\u0000${edge.to}`;
    if (seen.has(pair)) continue;
    seen.add(pair);
    outgoing.get(edge.from)?.push(edge.to);
    incoming.get(edge.to)?.push(edge.from);
    indegree.set(edge.to, (indegree.get(edge.to) ?? 0) + 1);
  }

  const order: string[] = [];
  const forwardRank = new Map(keys.map((key) => [key, 0]));
  const remaining = new Set(keys);
  const queue: string[] = keys.filter((key) => (indegree.get(key) ?? 0) === 0);
  let cursor = 0;
  const kept = new Map(keys.map((key) => [key, [] as string[]]));
  while (remaining.size > 0) {
    if (cursor >= queue.length) {
      // 只在草稿存在无条件循环时触发：选剩余节点中入度最小、位置最靠前的节点断开环。
      let next: string | null = null;
      let nextDegree = Number.POSITIVE_INFINITY;
      for (const key of keys) {
        if (!remaining.has(key)) continue;
        const degree = indegree.get(key) ?? 0;
        if (degree < nextDegree) {
          next = key;
          nextDegree = degree;
        }
      }
      if (!next) break;
      queue.push(next);
    }
    const key = queue[cursor];
    cursor += 1;
    if (!remaining.has(key)) continue;
    remaining.delete(key);
    order.push(key);
    for (const target of outgoing.get(key) ?? []) {
      if (!remaining.has(target)) continue;
      kept.get(key)?.push(target);
      forwardRank.set(
        target,
        Math.max(forwardRank.get(target) ?? 0, (forwardRank.get(key) ?? 0) + 1),
      );
      indegree.set(target, (indegree.get(target) ?? 0) - 1);
      if ((indegree.get(target) ?? 0) === 0) queue.push(target);
    }
  }

  // 使用实际保留下来的正向边构造邻接表，保证后续计算仍是一张有向无环图。
  const dagOutgoing = new Map<string, string[]>();
  const dagIncoming = new Map<string, string[]>();
  for (const key of keys) {
    dagOutgoing.set(key, kept.get(key) ?? []);
    dagIncoming.set(key, []);
  }
  for (const key of keys) {
    for (const target of dagOutgoing.get(key) ?? []) {
      dagIncoming.get(target)?.push(key);
    }
  }
  return { order, outgoing: dagOutgoing, incoming: dagIncoming, forwardRank };
}

function layerNodes(dag: Dag, keys: string[], start?: string) {
  // 主流程按最靠前位置分层，保证并行分支同层；只由退回边接入的子图整体后移，
  // 贴近它实际汇入主干的位置，而不是挤在画布最左侧。
  const rank = new Map(keys.map((key) => [key, dag.forwardRank.get(key) ?? 0]));
  const reachable = (origin: string) => {
    const seen = new Set<string>();
    const pending = [origin];
    while (pending.length > 0) {
      const key = pending.pop();
      if (!key || seen.has(key)) continue;
      seen.add(key);
      for (const target of dag.outgoing.get(key) ?? []) {
        if (!seen.has(target)) pending.push(target);
      }
    }
    return seen;
  };
  let primary: string | undefined;
  if (start && keys.includes(start)) {
    primary = start;
  } else {
    const roots = keys.filter((key) => (dag.incoming.get(key) ?? []).length === 0);
    let best = -1;
    for (const root of roots) {
      const size = reachable(root).size;
      if (size > best) {
        primary = root;
        best = size;
      }
    }
  }
  const main = primary ? reachable(primary) : new Set<string>();

  // 退回边接入的子图可能包含多个节点。把互不连通的子图整体平移，内部并行分支不会错层。
  const artificial = keys.filter((key) => !main.has(key));
  const componentOf = new Map<string, number>();
  const components: string[][] = [];
  for (const key of artificial) {
    if (componentOf.has(key)) continue;
    const index = components.length;
    const component: string[] = [];
    const work = [key];
    while (work.length > 0) {
      const current = work.pop();
      if (!current || componentOf.has(current)) continue;
      componentOf.set(current, index);
      component.push(current);
      for (const next of [
        ...(dag.outgoing.get(current) ?? []),
        ...(dag.incoming.get(current) ?? []),
      ]) {
        if (!main.has(next) && !componentOf.has(next)) work.push(next);
      }
    }
    components.push(component);
  }
  const componentOutgoing = components.map(() => new Set<number>());
  for (const key of artificial) {
    const source = componentOf.get(key);
    if (source === undefined) continue;
    for (const target of dag.outgoing.get(key) ?? []) {
      const destination = componentOf.get(target);
      if (destination !== undefined && destination !== source) {
        componentOutgoing[source]?.add(destination);
      }
    }
  }
  const indegree = components.map(() => 0);
  componentOutgoing.forEach((targets) => {
    for (const target of targets) indegree[target] = (indegree[target] ?? 0) + 1;
  });
  const topo: number[] = [];
  const queue = components.map((_, index) => index).filter((index) => indegree[index] === 0);
  let cursor = 0;
  while (cursor < queue.length) {
    const index = queue[cursor];
    cursor += 1;
    if (index === undefined) continue;
    topo.push(index);
    for (const target of componentOutgoing[index] ?? []) {
      indegree[target] = (indegree[target] ?? 0) - 1;
      if (indegree[target] === 0) queue.push(target);
    }
  }
  for (const index of [...topo].reverse()) {
    const component = components[index];
    if (!component) continue;
    let shift = Number.POSITIVE_INFINITY;
    let bounded = false;
    for (const key of component) {
      const sourceRank = dag.forwardRank.get(key) ?? 0;
      for (const target of dag.outgoing.get(key) ?? []) {
        if (componentOf.get(target) === index) continue;
        const destinationRank = rank.get(target) ?? 0;
        shift = Math.min(shift, destinationRank - 1 - sourceRank);
        bounded = true;
      }
    }
    const offset = bounded ? Math.max(0, shift) : 0;
    for (const key of component) {
      rank.set(key, (dag.forwardRank.get(key) ?? 0) + offset);
    }
  }
  const levels = [...new Set(keys.map((key) => rank.get(key) ?? 0))].sort((a, b) => a - b);
  const levelIndex = new Map(levels.map((level, index) => [level, index]));
  const layers = levels.map(() => [] as string[]);
  for (const key of keys) {
    const layer = layers[levelIndex.get(rank.get(key) ?? 0) ?? 0];
    layer?.push(key);
  }
  return layers;
}

function orderLayers(layers: string[][], dag: Dag) {
  const positions = new Map<string, number>();
  const refresh = () => {
    for (const layer of layers) {
      layer.forEach((key, index) => {
        positions.set(key, index);
      });
    }
  };
  refresh();
  for (let pass = 0; pass < 4; pass += 1) {
    const downward = pass % 2 === 0;
    const indices = layers.map((_, index) => index);
    if (!downward) indices.reverse();
    for (const layerIndex of indices) {
      const layer = layers[layerIndex];
      if (!layer || layer.length <= 1) continue;
      const neighborLayer = downward ? layerIndex - 1 : layerIndex + 1;
      if (neighborLayer < 0 || neighborLayer >= layers.length) continue;
      const scored = layer.map((key, current) => {
        const neighbors = downward ? dag.incoming.get(key) : dag.outgoing.get(key);
        const values = (neighbors ?? [])
          .map((neighbor) => positions.get(neighbor))
          .filter((value): value is number => value !== undefined);
        const barycenter =
          values.length > 0
            ? values.reduce((sum, value) => sum + value, 0) / values.length
            : current;
        return { key, current, barycenter };
      });
      scored.sort(
        (left, right) =>
          left.barycenter - right.barycenter || left.current - right.current,
      );
      layers[layerIndex] = scored.map((item) => item.key);
      refresh();
    }
  }
}

export function layoutFlow(
  nodes: readonly LayoutNode[],
  edges: readonly LayoutEdge[],
  options: FlowLayoutOptions = {},
): Record<string, FlowLayoutPosition> {
  const config = { ...DEFAULTS, ...options };
  const columns = Math.max(1, Math.floor(config.columns));
  const keys = nodes.map((node) => node.key);
  if (keys.length === 0) return {};
  const dag = buildDag(nodes, edges);
  const layers = layerNodes(dag, keys, options.start ?? undefined);
  orderLayers(layers, dag);

  const rows: string[][][] = [];
  for (let index = 0; index < layers.length; index += columns) {
    rows.push(layers.slice(index, index + columns));
  }
  const rowHeights = rows.map((row) =>
    Math.max(
      0,
      ...row.map((layer) => Math.max(1, layer.length) - 1),
    ) * config.nodeGap,
  );

  const result: Record<string, FlowLayoutPosition> = {};
  let top = config.margin;
  rows.forEach((row, rowIndex) => {
    const rowHeight = rowHeights[rowIndex] ?? 0;
    row.forEach((layer, layerIndex) => {
      const column = rowIndex % 2 === 0 ? layerIndex : columns - 1 - layerIndex;
      const x = config.margin + column * config.columnGap;
      const layerHeight = Math.max(0, layer.length - 1) * config.nodeGap;
      const startY = top + (rowHeight - layerHeight) / 2;
      layer.forEach((key, nodeIndex) => {
        result[key] = {
          x: Math.round(x),
          y: Math.round(startY + nodeIndex * config.nodeGap),
        };
      });
    });
    top += rowHeight + config.rowGap;
  });
  return result;
}
