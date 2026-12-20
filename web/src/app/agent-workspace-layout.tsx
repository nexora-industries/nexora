import type { ReactNode } from "react";
import type { Props } from "../features/members";
import { ShellFrame } from "./frame";
import type { nav } from "./nav";

/**
 * Agent 工作空间详情布局：左侧栏交给工作空间的会话导航，顶部保留全局标题栏。
 * path 固定到工作空间，切换会话只更新 sessionId，不会重建 main。
 */
export function AgentWorkspaceLayout({
  me,
  workspaceId,
  title,
  searchItems,
  sidebar,
  children,
}: {
  me: Props["me"];
  workspaceId: string;
  title: string;
  searchItems: typeof nav;
  sidebar: (state: { compact: boolean; close: () => void }) => ReactNode;
  children: ReactNode;
}) {
  return (
    <ShellFrame
      me={me}
      path={`/agent-workspaces/${workspaceId}`}
      title={title}
      crumbs={[
        { name: "智能体中心", to: "/agents" },
        { name: "Agent 工作空间", to: "/agent-workspaces" },
      ]}
      searchItems={searchItems}
      sidebar={sidebar}
    >
      {children}
    </ShellFrame>
  );
}
