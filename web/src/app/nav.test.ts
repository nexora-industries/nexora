import { expect, it } from "vitest";
import { nav } from "./nav";

it("成本配置和画像设置排在 MCP 接入之后", () => {
  const keys = nav.map((item) => item.key);
  const mcpIndex = keys.indexOf("mcp");
  expect(keys.indexOf("cost.manage")).toBeGreaterThan(mcpIndex);
  expect(keys.indexOf("portraits.admin")).toBeGreaterThan(mcpIndex);
});

it.each([
  ["cost.manage", "成本配置", "/costs/settings"],
  ["portraits.admin", "画像设置", "/portraits/settings"],
])("%s 归入系统管理并保留原页面地址", (key, name, path) => {
  expect(nav.find((item) => item.key === key)).toMatchObject({
    name,
    path,
    parent: "admin",
  });
});

it("运行记录归入智能体分组", () => {
  expect(nav.find((item) => item.key === "agent-runs")).toMatchObject({
    name: "运行记录",
    path: "/agent-runs",
    parent: "agents",
  });
});

it("我的助手归入智能体分组", () => {
  expect(nav.find((item) => item.key === "assistants")).toMatchObject({
    name: "我的助手",
    path: "/assistants",
    parent: "agents",
  });
});
