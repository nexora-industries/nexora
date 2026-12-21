# 07　MCP 工具可见性与重复写入

外部客户端和运行中的智能体都能请求平台工具。一次调用能否执行取决于令牌允许列表、调用来源与具体对象授权。工具发现成功只说明本次列举返回了描述，写入时还会检查目标对象和版本。

## 从协议到业务函数

[mcp.rs L38](../server/src/modules/mcp.rs#L38) 额外挂载 `POST /mcp`。[mcp.rs L995](../server/src/modules/mcp.rs#L995) 处理 JSON-RPC 对象，分派 `initialize`、`ping`、`tools/list` 和 `tools/call`。[mcp.rs L553](../server/src/modules/mcp.rs#L553) 通过 Bearer 摘要定位租户、令牌和成员，设置租户上下文，再核对撤销、到期、成员及租户状态，读取项目、仓库和知识库范围。

[tool_service.rs L35](../server/src/modules/tool_service.rs#L35) 集中列出工具，`visible_to_origin` 判断来源。下面是允许进一步授权的候选集。

| 类别 | 名称 | 来源限制 |
| --- | --- | --- |
| 通用读取 | `read_record`、`list_projects`、`search_records`、`list_inbox` | 可分配给用户令牌 |
| 知识读取 | `list_knowledge_bases`、`list_knowledge_documents`、`grop_knowledge`、`download_knowledge_document` | 可分配给用户令牌；`grop_knowledge` 默认跨库内文件搜索，下载支持版本和行范围 |
| 知识写入 | `create_knowledge_document`、`update_knowledge_document` | 普通外部写入必须明确限定知识库，更新要求 `expected_version` |
| 仓库读取 | `list_repositories`、`list_pipeline_runs`、`list_deployments` | 可分配给用户令牌，默认运行工具集合排除这三项 |
| 记录写入 | `create_record`、`update_record` | 普通外部写入必须明确限定项目 |
| HTML 字段 | `read_record_field`、`write_record_field` | `workspace_session` |
| 流程工具 | `start_flow`、`write_workspace`、`manage_workspace` | `workflow_task` |
| 完成待办 | `complete_task` | `workflow_task` 或 `task_delegation` |

普通 `update_record` 根据记录 ID 查真实项目并检查范围，要求 `expected_revision`，复用记录模块的 `update_record_with_actor`。该路径传递标题、正文和数据，未传入父记录变更。事件在 MCP 事务提交后处理。见 [tool_service.rs](../server/src/modules/tool_service.rs) 和 [mcp.rs](../server/src/modules/mcp.rs)。

知识正文保存在不可变 Markdown 版本文件中。`grop_knowledge` 接收知识库 ID、正则表达式和可选 `path_prefix`，跨当前版本文件返回路径、版本、行列位置及前后文；`download_knowledge_document` 返回完整正文或行范围。创建和更新与其他写工具一样强制幂等键，更新以 `expected_version` 做 CAS，冲突返回 `version_conflict`。外部知识写令牌必须配置非空知识库范围，运行时六个知识工具都受 Run 冻结的 `knowledge_base_ids` 约束，空范围不隐式放开。

## 管理页如何看到当前工具

`GET /api/v1/mcp-tools`（与 MCP Token 管理使用同一 `mcp` 菜单权限）把 `TOOL_SPECS` 与 `tool_descriptor_for` 映射为目录：`name`、`title`、`description`、`read_only`、`grantable`、`source` 和 `input_schema`。`grantable` 取自 `user_tool`，`source` 把 `ToolExposure` 映射为 `user_token`、`workflow_task`、`workspace_session`、`task_completion`；`input_schema` 与 MCP `tools/list` 返回的 `inputSchema` 相同。`/admin/mcp` 的「MCP 提供的工具」直接使用该接口展示全部工具，分为「Token 可授予」与「仅运行时」，并可折叠查看参数结构；新建 Token 的可选工具也从同一响应生成，前端不再维护独立的硬编码清单。`allowed_tools` 仍由服务端 `user_tool` 校验，Token 只能勾选 `grantable` 的工具。

## 重试时如何避免重复写

[mcp.rs L704](../server/src/modules/mcp.rs#L704) 从 `Idempotency-Key` 请求头或参数 `_meta` 中读取幂等键。[mcp.rs L775](../server/src/modules/mcp.rs#L775) 校验工具及参数结构，写工具缺键或键超过 200 个字符会被拒绝。

| 同一租户内查到的回执 | 返回行为 |
| --- | --- |
| 外部令牌按 token ID 和键查询，运行令牌按 Run ID 和键查询 | 后者允许换一次执行凭据后找到原回执 |
| 同键但名称或参数摘要不同 | 拒绝复用，JSON-RPC 错误码 -32602 |
| 已完成或失败 | 返回保存的结果。已完成的读请求先重新执行权限检查路径，授权已收回时返回错误 |
| 正在执行或结果未知 | 返回 `tool_result_uncertain`，不自动重放写入 |

[mcp.rs L47](../server/src/modules/mcp.rs#L47) 将超过 15 分钟未更新的 started 回执标为 uncertain。遇到这种状态，应对照业务对象、版本和审计核实结果。用新键重试会失去旧键的去重保护。

**复核入口**　[0093_mcp_tool_security.sql](../server/migrations/0093_mcp_tool_security.sql)、[mcp.rs L658](../server/tests/mcp.rs#L658)、[mcp.rs L1014](../server/tests/mcp.rs#L1014)。管理页面见 [mcp.tsx](../web/src/features/mcp.tsx)。Git 提交另走原生传输，见[仓库联动](08-Git与项目联动.md)。

[返回设计文档目录](README.md)
