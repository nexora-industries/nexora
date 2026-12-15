import type { Models } from "./api";
export function toggle(tree: Models["Menu"][], selected: string[], key: string) {
  const next = new Set(selected);
  function remove(k: string) {
    next.delete(k);
    for (const child of tree.filter((m) => m.parent === k)) remove(child.key);
  }
  if (next.has(key)) remove(key);
  else {
    let current = tree.find((m) => m.key === key);
    while (current) {
      next.add(current.key);
      const parent = current.parent;
      current = tree.find((m) => m.key === parent);
    }
  }
  return [...next];
}
