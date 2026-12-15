import { expect, it } from "vitest";
import { toggle } from "./permissions";

const menus = [
  { name: "管理", key: "admin" },
  { name: "成员", key: "users", parent: "admin" },
  { name: "编辑", key: "edit", parent: "users" },
];
it("授予动作时补齐父菜单", () => {
  expect(toggle(menus, [], "edit")).toEqual(["edit", "users", "admin"]);
});
it("撤销父菜单时一并撤销子菜单和操作", () => {
  expect(toggle(menus, ["home", "admin", "users", "edit"], "admin")).toEqual(["home"]);
});
