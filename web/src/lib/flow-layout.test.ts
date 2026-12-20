import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { layoutFlow, type LayoutEdge, type LayoutNode } from "./flow-layout";

function coords(position: Record<string, { x: number; y: number }>) {
  return Object.values(position).map((value) => `${value.x},${value.y}`);
}

function point(position: Record<string, { x: number; y: number }>, key: string) {
  const value = position[key];
  if (!value) throw new Error(`缺少节点 ${key} 的布局坐标`);
  return value;
}

describe("流程自动布局", () => {
  it("沿正向连线从左到右分层，同层节点不重叠", () => {
    const nodes: LayoutNode[] = ["start", "review", "a", "b", "join"].map((key) => ({ key }));
    const edges: LayoutEdge[] = [
      { from: "start", to: "review" },
      { from: "review", to: "a", kind: "parallel" },
      { from: "review", to: "b", kind: "parallel" },
      { from: "a", to: "join" },
      { from: "b", to: "join" },
    ];
    const position = layoutFlow(nodes, edges);
    expect(point(position, "start").x).toBeLessThan(point(position, "review").x);
    expect(point(position, "review").x).toBeLessThan(point(position, "a").x);
    expect(point(position, "a").x).toBe(point(position, "b").x);
    expect(point(position, "a").y).not.toBe(point(position, "b").y);
    expect(point(position, "a").x).toBeLessThan(point(position, "join").x);
    expect(new Set(coords(position)).size).toBe(nodes.length);
  });

  it("退回边不作为正向层级，成环草稿也能得到确定布局", () => {
    const nodes: LayoutNode[] = ["draft", "approve", "fix"].map((key) => ({ key }));
    const edges: LayoutEdge[] = [
      { from: "draft", to: "approve" },
      { from: "approve", to: "draft", kind: "return" },
      { from: "approve", to: "fix" },
    ];
    const first = layoutFlow(nodes, edges);
    expect(point(first, "draft").x).toBeLessThan(point(first, "approve").x);
    expect(point(first, "approve").x).toBeLessThan(point(first, "fix").x);

    const cyclicEdges: LayoutEdge[] = [
      { from: "draft", to: "approve" },
      { from: "approve", to: "fix" },
      { from: "fix", to: "draft" },
    ];
    const cyclic = layoutFlow(nodes, cyclicEdges);
    expect(new Set(coords(cyclic)).size).toBe(nodes.length);
    expect(cyclic).toEqual(layoutFlow(nodes, cyclicEdges));
  });

  it("软件研发模板的 45 个节点全部排布且互不重叠", () => {
    const template = JSON.parse(
      readFileSync(
        new URL("../../../contracts/templates/development.json", import.meta.url),
        "utf8",
      ),
    ) as {
      flows: Array<{ start?: string | null; nodes: LayoutNode[]; edges: LayoutEdge[] }>;
    };
    const flow = template.flows[0];
    if (!flow) throw new Error("软件研发模板缺少主流程");
    const position = layoutFlow(flow.nodes, flow.edges, { start: flow.start });
    expect(Object.keys(position)).toHaveLength(flow.nodes.length);
    expect(new Set(coords(position)).size).toBe(flow.nodes.length);
    // 长流程按行折叠，避免 39 层单链拉成一条无法阅读的直线。
    const xs = Object.values(position).map((point) => point.x);
    const ys = Object.values(position).map((point) => point.y);
    expect(Math.max(...xs) - Math.min(...xs)).toBeLessThan(2_000);
    expect(Math.max(...ys) - Math.min(...ys)).toBeGreaterThan(500);
    for (const point of Object.values(position)) {
      expect(Number.isFinite(point.x)).toBe(true);
      expect(Number.isFinite(point.y)).toBe(true);
    }
  });
});
