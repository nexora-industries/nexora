# 14　接口、流式事件与 Web 契约

系统存在多套相邻但不同的线上协议：浏览器 REST/SSE、外部 MCP、Git Smart HTTP/LFS/SSH，以及管理端与智能体容器之间的内部协议。它们共用业务授权和持久化能力，但不共用同一份机器契约。

## 一张接口覆盖图

| 入口 | 协议与认证 | 是否在 `contracts/openapi.json` |
| --- | --- | --- |
| `/api/v1/**` | 主要是 JSON REST；浏览器会话 Cookie，部分公开/集成入口例外 | 模块中由 utoipa 声明的部分 |
| `/api/v1/events` | SSE，沿用会话 | 有路径声明，但帧结构仍应读实现 |
| `/mcp` | JSON-RPC over HTTP，Bearer MCP Token | 否，额外挂载 |
| `/internal/agent-runtime/v1/**` | Runtime 协议 v1，Run + attempt Bearer Token | 否，另有 Rust 类型和 JSON Schema |
| `/git/**`、`/git-lfs/**` | Git 智能 HTTP、LFS 对象传输 | 否 |
| SSH Git | 仅 Git 传输命令，登记公钥认证 | 否 |
| `/health` | 无 JSON 业务体的数据库健康探测 | 否 |

[lib.rs L115](../server/src/lib.rs#L115) 先把模块路由挂到 `/api/v1` 并拆分 OpenAPI，再合并 `agent_runtime::extra_router()` 与 `mcp::extra_router()`；[lib.rs L149](../server/src/lib.rs#L149) 另挂健康、Git 和 LFS。因此，只搜索生成的 OpenAPI 会漏掉真实端点，不能把“契约中没有”直接解释为“服务没有”。

## REST 的公共横切行为

[request_context](../server/src/lib.rs#L183) 为每个请求生成 UUID，放入扩展并写回 `x-request-id`，同时设置 `Cache-Control: no-store`、记录方法/路径/状态/耗时。业务 `Error` 的基本 JSON 是：

```json
{
  "code": "conflict",
  "message": "记录版本已变化，请对比后重试"
}
```

具体处理函数可通过 detail 合并 `field_errors`、`blockers`、最新修订等字段。数据库唯一冲突和 CHECK 冲突有通用映射，但业务代码也会返回更具体的 409 代码；调用方应优先看 `code` 和结构化 detail，不要匹配中文消息。

`Auth::finish*` 将成功审计和业务事务一起提交，`deny` 回滚到认证后的保存点再写拒绝审计。见 [session.rs L45](../server/src/modules/session.rs#L45)。并不是所有错误都经过这两条路径，参数解析失败、认证失败及提交后处理需要单独判断审计是否存在。

## 浏览器客户端的失败语义

[api.ts](../web/src/lib/api.ts) 使用 OpenAPI 生成的 `paths` 类型创建 `openapi-fetch` 客户端：

- 单次 fetch 设置 15 秒超时，React Query 默认不重试且 `staleTime=0`；
- 401/403 会使 `me` 查询失效，`/me` 自身的 401 用于显示登录页；
- 5xx 错误消息附带请求 ID，`reason`、`field_errors` 和 `blockers` 被展开显示；
- 原始错误体保存在 `ApiFailure.detail`，供页面按代码处理冲突和阻塞。

15 秒只是浏览器停止等待，不是服务端事务超时或取消。写操作超时后，应根据接口的幂等键、对象修订或回执查询结果，不能默认重发所有 POST/PATCH。

[main.tsx L224](../web/src/main.tsx#L224) 在进入私有页面前分流公开仓库页面。私有工作区以成员 ID 和权限列表作为 React key，身份或授权变化会重建查询缓存和编辑界面。导航过滤改善体验，但服务端仍必须做权限判断。

## SSE 有两条不同的游标语义

### 项目事件流

[integration.rs L373](../server/src/modules/integration.rs#L373) 的 `/api/v1/events` 使用数据库事件 ID。客户端可传 `after`，否则读取 `Last-Event-ID`；两者都没有时从当前最大 ID 开始，而不是回放全部历史。每帧带 SSE `id`、事件类型和 JSON data，轮询间隙 2 秒，查询错误后等待 5 秒。流内还会复查会话，失效时发 `session_revoked` 并结束。

### 智能体事件流

Runtime 的对外事件以 Thread 内 `seq` 排序。容器只提交 attempt 内连续的 `client_seq`，管理端确认持久化后分配 Thread 序号，客户端再按游标续读。模型供应商流则由管理端归一化为另一组 `started/text_delta/tool_call_delta/usage/finished|failed` 数据帧。

这两种 SSE 不能用同一个“最后事件 ID”假设拼接。内部权威类型位于 [agent-runtime/protocol/src/](../agent-runtime/protocol/src/)，golden wire 样本位于 [fixtures](../agent-runtime/protocol/tests/fixtures/)。

## MCP 与 Runtime 是两套版本化方式

MCP 对外实现 `initialize`、`notifications/initialized`、`ping`、`tools/list`、`tools/call`，使用 Bearer Token 和 JSON-RPC 错误。写工具还需幂等键，细节见 [MCP 工具网关](07-MCP工具网关.md)。

Runtime 的每个 JSON 请求/响应携带 `protocol_version: 1`，Bearer 同时绑定 Run 与 attempt。[protocol/src/lib.rs](../agent-runtime/protocol/src/lib.rs) 固定版本常量与内部路径前缀；[PROTOCOL.md](../agent-runtime/PROTOCOL.md) 解释交互，Rust 类型才是生成 schema 和序列化行为的权威来源。破坏兼容的变更需要新协议版本，不能只改文档示例。

## 外部事件接入不是 REST 会话的替代登录

[integration.rs L204](../server/src/modules/integration.rs#L204) 对外部事件计算 `HMAC-SHA256(event_id + "." + raw_body)`，再以 `(tenant, integration, event_id)` 唯一约束去重。重复事件返回 `duplicate=true`，不会重复写业务事件。这里没有为事件发送方创建浏览器会话；密钥、租户代码和集成启用状态构成另一条认证路径。

## 契约修改与前端类型生成

[ops/generate.sh](../ops/generate.sh) 的顺序是：

1. 运行 `openapi` 二进制，将 Rust 声明输出到 `contracts/openapi.json`；
2. 用 `openapi-typescript` 生成 `web/src/lib/schema.ts`；
3. 通过服务端 `contract_in_sync` 测试和 Web 的 `test:contract` 检查漂移。

修改业务路由时应同时复核请求字段、错误代码、权限、幂等与超时行为。只重新生成类型不会补上额外路由，也不会自动更新 Runtime schema、MCP 工具描述或 Git 协议。

[返回设计文档目录](README.md)
