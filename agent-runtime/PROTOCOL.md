# NEXORA Agent Runtime · 内部协议 v1

> **契约，先于实现冻结。** 管理程序是 HTTP 服务端；Agent 容器是客户端。容器不监听业务端口、不写数据库、不拿模型密钥；所有持久化都走这份协议。
>
> 权威类型：`protocol/src/*.rs`（`nexora-agent-protocol` crate）；机器可读 schema：`protocol/schema/agent-runtime-v1.schema.json`；golden 样本：`protocol/tests/fixtures/`。三者不一致时以类型为准并重新生成 schema。

## 1. 传输与启动参数

- 基础路径：`/internal/agent-runtime/v1/runs/{run_id}`
- 每个 JSON 请求体都有 `protocol_version: 1`；每个响应也有。版本不匹配返回 `unsupported_protocol_version`。
- 鉴权：`Authorization: Bearer <NEXORA_RUNTIME_TOKEN>`。token 绑定 `(run_id, attempt)`，只可访问该 Run 的这组接口；`attempt` 字段必须与 token 一致。
- 除模型网关返回 `text/event-stream` 外，其余都是 `application/json`。
- 管理程序注入容器的启动参数：
  - `NEXORA_MANAGER_URL`（如 `http://agent-manager:4100`）
  - `NEXORA_RUN_ID`、`NEXORA_ATTEMPT`、`NEXORA_RUNTIME_TOKEN`
  - `NEXORA_WORKSPACE_DIR`（固定 `/workspace`）
- 容器内没有数据库 URL、模型供应商 API Key、宿主目录或 Docker socket。容器停止后以上参数失效。

错误信封（非 2xx，或模型 SSE 开始前的失败）：

```json
{
  "protocol_version": 1,
  "error": {"code": "attempt_stale", "message": "...", "retryable": false, "details": null},
  "request_id": null
}
```

### 1.1 谁能确定什么

| 值 | 所有者 |
| --- | --- |
| `thread id`、`run id`、`attempt` | 管理程序 |
| thread 事件序号 `seq`、消息序号 `message_seq` | 管理程序（在事件 ack 或输入接受回执里回传消息分配） |
| 待处理输入的 `input_id`、`position` 与正式投递时机 | 管理程序提供持久化提议；Runtime 只在安全边界接受 |
| workspace 的版本（第一版是内容的 sha256） | 管理程序（commit 结果回传） |
| attempt 内的 `client_seq`（从 1 连续递增）、`step_no` | 容器 |
| 容器创建的 assistant / tool 消息 `id`（UUID） | 容器，管理程序只检查唯一性并分配 seq |
| 模型调用的 `client_request_id`、workspace commit 的 `commit_id` | 容器（幂等键） |
| 模型调用的 `model_call_id`、usage、费用 | 管理程序（模型网关分配并记账） |

**唯一写路径：** 容器产生的事件由管理程序落库并分配全局 seq，之后才出现在对外 SSE。未收到 ack 的 `client_seq` 视为未提交：可重发，不认为已持久化。`seq` 永远不能由容器指定。

## 2. 接口

### 2.1 Bootstrap：`POST .../bootstrap`

```json
{"protocol_version": 1, "attempt": 1}
```

返回 `BootstrapResponse`：

- `run`: `RunView`（id、thread_id、attempt、state、usage、时间）
- `spec`: 冻结的 `RunSpec`
  - `system_prompt`、`model`（model_id、显示名）、`environment`
  - `toolbox`: `{name, location: "container"|"manager", policy, config}`；是上限，不是授权
  - `context`: `max_context_chars`、`output_reserve_chars`（摘要固定使用本 Run 的模型）
  - `limits`: 可选的总 token/费用预算；不设置输出长度、步数、工具调用次数或总时长上限
  - `output.json_schema`（null = 文本）
- `thread`: `{id, summary, summary_before_seq, event_seq, messages[]}`。`messages[].seq` 是消息序号，按 seq 升序；`summary_before_seq` 表示摘要覆盖到的消息序号。运行中排队或等待 steering 的输入仍保存在独立 inbox，**在接受前不出现在这里的 `messages[]`，也不占用消息序号**。
- `tools`: 本 Run 的 `ToolDescriptor[]`（name、description、JSON Schema）；只包含 `toolbox` 里的工具。MCP 服务器发现的工具不在此列，由 runtime 自己从 `tools/list` 取得，见 §2.1.1。
- `workspace`: `{snapshot_id, workspace_name}`；对应容器里已挂好的 `/workspace` 快照卷。`snapshot_id` 是项目工作空间根 uuid，或独立托管/登记目录工作空间的 `agent-workspace:<workspace_id>`；管理程序在启动容器前把对应工作空间物化到 Run 专属目录，绝不把宿主目录直接挂进容器。
- `lease`: `{lease_expires_at, heartbeat_interval_ms}`
- `checkpoint`（可选）：跨 attempt 累计的执行检查点 `{steps_used, next_step_no, tool_calls_used, elapsed_ms, start_seq, tool_calls[]}`。`tool_calls[]` 是每个 `call_id` 的回执：`status` 为 `started|completed|failed|uncertain`，含结果内容/错误，写工具还带 `workspace_commit`（权威提交回执）。恢复时用它累计步骤、工具调用和墙钟预算，确认已执行调用并识别结果未知的调用。

Bootstrap 可重复调用，返回当前快照。容器重试不会改变状态。

#### 2.1.1 MCP 服务器：`spec.mcp_servers`（可选，默认 `[]`）

RunSpec 可声明外部 MCP 服务器，供容器内的 runtime 作为 MCP 客户端连接。这个列表是**冻结的允许清单**：runtime 只连接其中 `enabled=true` 的服务器，不会从工作空间、环境变量或任何默认配置发现别的服务器。

**管理程序自身的 `/mcp`：** 新建的 workspace_session RunSpec 已不再把 3 个平台只读工具放进 `toolbox` 的 `location:"manager"` 绑定，而是写入一个名为 `nexora` 的 Streamable HTTP 服务器：`url = "<manager URL>/mcp"`、`bearer_token_env_var = "NEXORA_MCP_TOKEN"`、`required:false`。管理程序在领取 Run / 启动 attempt 时签发 **每个 attempt 专用的短期 MCP Token**（`mcp_tokens.kind='runtime'`，身份为 Run 发起人，`allowed_tools` 为当前只读 MCP 工具、按 Run 所属项目收窄、24 小时兜底过期、不出现在用户的 MCP Token 管理列表里），并通过 `docker exec -e NEXORA_MCP_TOKEN=...` 写入容器环境；Token 明文不进入 RunSpec，也不在 bootstrap 响应中。旧 attempt 的 Token 在新 attempt 领取或 Run 正常结束 / 被租约回收时立即撤销（`revoked_at`）。管理程序 MCP 不可达时按非必需服务器处理（`notice`），Run 继续。已经冻结在旧 RunSpec 里的 `location:"manager"` toolbox 绑定仍由 `/tool-calls` 网关执行，作为迁移期的兼容路径。

| 字段 | 说明 |
| --- | --- |
| `name` | 服务器名，同一 Run 内唯一；作为模型可见工具名的前缀 |
| `transport` | `{"kind":"stdio", ...}` 或 `{"kind":"streamable_http", ...}`，见下 |
| `enabled` | 默认 `true` |
| `required` | 默认 `false`；为 `true` 时启动 / `initialize` / `tools/list` 失败会使 Run 以 `mcp_server_failed` 失败 |
| `startup_timeout_ms` | `initialize` 与 `tools/list` 的超时，默认 `10000`（与 Codex 的 `startup_timeout_sec=10` 一致） |
| `tool_timeout_ms` | 单次 `tools/call` 的超时，默认 `60000`（与 Codex 的 `tool_timeout_sec=60` 一致） |
| `enabled_tools` | 原始 MCP 工具名的允许列表；空数组表示不限制 |
| `disabled_tools` | 在 `enabled_tools` 之后应用的拒绝列表（按 Codex 的顺序） |

两种传输：

- `{"kind":"stdio","command":"...","args":[...],"env":{...},"env_vars":["NAME"],"cwd":"?"}`：runtime 在容器内启动子进程，用换行分隔的 JSON-RPC 2.0 通信。`cwd` 默认是 Run 的 `/workspace`，相对路径相对 `/workspace`。
- `{"kind":"streamable_http","url":"https://.../mcp","bearer_token_env_var":"ENV_NAME","http_headers":{...},"env_http_headers":{"X-Header":"ENV_NAME"}}`：runtime 用 MCP Streamable HTTP 传输（`POST`、`Mcp-Session-Id`、`Mcp-Protocol-Version`、JSON 或 SSE 响应）。会话 404 时重新 `initialize` 并重试一次。

工具发现与命名：

- Run 开始时，runtime 对每个启用的服务器执行 MCP `initialize`（`protocolVersion: 2025-03-26`、`clientInfo: {name: "nexora-agent-runtime"}`、`capabilities: {}`）→ `notifications/initialized` → `tools/list`（跟随 `nextCursor` 分页，最多 50 页）。
- 不要求管理程序把 MCP 工具列进 `toolbox` 或 bootstrap `tools`；runtime 用 `tools/list` 的 `name` / `description` / `inputSchema` 生成工具定义，合并进每次 `model-calls` 的 `tools`。
- 模型可见工具名为 `mcp__<server>__<tool>`：server / tool 只保留 `[A-Za-z0-9_-]`（其它字符替换为 `_`），总长 ≤ 64 字节；与保留的工具箱名或其它 MCP 工具重名、或超长时，追加确定性的 hash 后缀。调用时还原为原始的服务器名和工具名。
- `annotations.readOnlyHint=true` 映射为只读语义，用于中断恢复：只有只读 MCP 工具在没有回执的 interrupted 之后允许自动重试；其余调用记为 `tool_result_uncertain`，不自动重放（见 §4）。
- `tool_started.location` 为 `"mcp"`。MCP 工具在容器内直接调用 MCP 服务器，**不**经过管理程序的 `/tool-calls` 平台工具网关；因此管理程序无需在 `toolbox` 中登记它。
- 成功结果以文本 `{"ok":true,"content":[...MCP content blocks...],"structured_content":...}` 作为工具消息交给模型；MCP `isError:true` 映射为 `{"ok":false,"code":"mcp_tool_error","error":...}` 的失败工具结果（模型可继续处理，Run 不终止）。超时 / JSON-RPC / HTTP 传输出错分别给出 `mcp_timeout` / `mcp_error` / `mcp_http_error` 等失败工具结果。
- 非必需服务器连接失败时发一条 `notice`（`kind: "mcp_server_unavailable"`）并继续 Run；必需服务器失败则以 `mcp_server_failed` 结束 Run。`invalid_mcp_server` 表示配置非法（空名、重名、缺环境变量等）。
- 连接、`tools/list` 和 `tools/call` 期间 runtime 仍按 lease 周期 heartbeat；慢 MCP 调用不会等到租约过期才续租。取消 / 权限撤销在工具调用收尾后的下一边界生效（与现有工具语义一致）。
- 安全：stdio 子进程从空环境启动，只继承 PATH/HOME/LANG/TMPDIR，加上配置的 `env` 字面量与 `env_vars` 指名的变量；`NEXORA_RUNTIME_TOKEN`、`NEXORA_MANAGER_URL` 等管理凭据永不转发。HTTP 的 Bearer Token / 自定义头用 `bearer_token_env_var` / `env_http_headers` 引用容器环境变量。**不要把长期密钥写进 RunSpec**（spec 会被管理程序持久化）。
- 首版只支持 MCP tools；不支持 resources / prompts / sampling / roots / elicitation，也不做 OAuth 2.1 动态客户端注册。stdio 服务器需预装在 runtime 镜像里；Streamable HTTP 服务器需要为容器网络放行目标地址（容器默认拒绝外部网络）。

### 2.2 事件上报：`POST .../events`

```json
{
  "protocol_version": 1,
  "attempt": 1,
  "events": [
    {"client_seq": 1, "event": {"type": "message_created", "payload": {"message": { ... }}}},
    {"client_seq": 2, "event": {"type": "message_delta", "payload": {"message_id": "...", "delta": "..."}}}
  ]
}
```

规则：

- `client_seq` 按 attempt 从 1 起连续递增。重发已 ack 的 seq 幂等；中间有缺口报 `event_sequence_gap`；同 seq 不同内容报 `event_sequence_conflict`。
- 一个批次应在一个事务内生效（全成或全不成）；建议 ≤ 200 条 / 1 MiB。
- 管理程序分配 thread `seq`，`EventBatchResponse.ack_seq` 是已连续落库的最大 `client_seq`，`thread_event_seq` 是当前 thread 游标。
- `assignments`: 本批 `message_created` 的消息对应 `{message_id, seq}`（即使消息事件之后才产生 seq 也可以回查）。消息对象在 `message_created` 中可以 `seq: null`，由管理程序填写。
- `control` 每次 ack 都带：`cancel_requested`、`permission_revoked`、`state`、`lease_expires_at`，以及可选的 `pending_inputs`。容器看到任何非 running 状态、撤销或取消，在下一边界停。
- 容器**不得**上报 `run_updated`（管理程序专用）。其它事件：
  - `message_created {message}`
  - `message_delta {message_id, delta}`
  - `message_completed {message}`（最终 `content/tool_calls/status` 以它为准）
  - `tool_started {tool_call_id, name, location}`
  - `tool_completed {tool_call_id, name, content, success}`
  - `tool_failed {tool_call_id, name, code, message}`
  - `task_started {task_id, tool_call_id, command, workdir, mode, pid}`：每条 bash 命令（同步或异步）都注册为受管命令任务并上报；`mode` 为 `sync|async`
  - `task_output {task_id, delta}`：运行中任务的合流输出增量，随事件批/心关节奏节流上报；管理程序把 delta 追加到任务留存的输出（右侧截断 64 KiB）
  - `task_finished {task_id, tool_call_id, state, exit_code, duration_ms}`：`state` 为 `succeeded|failed|cancelled|timed_out|interrupted`；结束前会先补发剩余输出
  - `context_compacted {summary, through_seq, covered_messages}`（同时更新 thread summary）
  - `step_completed {step_no, assistant_message_id, model_call_id, context}`
  - `notice {text, kind}`
- `control` 还带 `cancel_task_ids: [task_id]`：管理程序要求停止的命令任务（来自前端/用户的单任务停止）。容器收到后对对应进程组发 SIGTERM、2 秒宽限后 SIGKILL，随后正常上报 `task_finished(state=cancelled)`；任务进入终态后自动从列表消失。
- 对外 `StreamEvent` 的形状：`{seq, run_id, event: {type, payload}, created_at}`。对外 SSE 事件类型同样使用 snake_case。
- 消息流示例：`message_created(assistant, streaming)` → 多个 `message_delta` → `message_completed` → `tool_started` → `tool_completed` → `message_created(tool)` → 下一 step。

### 2.3 心跳与控制：`POST .../heartbeat`

```json
{"protocol_version": 1, "attempt": 1}
→ {"protocol_version": 1, "server_time": "...", "control": {...}}
```

- 容器至少每 `heartbeat_interval_ms` 发一次（默认 10s），`control.lease_expires_at` 之前没有心跳，管理程序判 `interrupted` 并回收。
- 管理程序不可达、token 失效或网关错误时：**容器在下一边界停止，不本地继续、不换别的模型**。租约过期时间以最后收到的回执为准，不能以本地时钟无限续命。
- 取消/权限撤销是协作式的：由 `control` 下发；下一边界停（模型流在下一个 chunk 放弃，开始执行的工具允许收尾并上报）。强制停止由管理程序 Docker stop/kill，不走协议。
- `control.pending_inputs[]` 是当前 Run 可接受的 steering 提议：`{input_id, position, content, created_at}`。同一提议会在每次 ack / 心跳中重复，直到被接受或取消；Runtime 按 `input_id` 去重，不能仅凭收到提议就把内容交给模型。

### 2.3.1 接受运行中输入：`POST .../accept-inputs`

```json
{
  "protocol_version": 1,
  "attempt": 1,
  "input_ids": ["uuid", "uuid"]
}
→ {
  "protocol_version": 1,
  "messages": [{"id":"uuid","seq":2,"role":"user","content":"...","status":"complete", "...":"..."}]
}
```

这是 offer / accept 两段式投递，避免把未持久化的用户消息塞进模型上下文：

1. 管理程序先把输入写入独立 inbox。普通排队输入预先关联一个空 `queued Run`，调度器领取时才生成正式 user 消息；steering 输入通过 `control.pending_inputs` 提供给正在执行的 Run。
2. Runtime 只能在安全边界调用 `accept-inputs`：**下一次模型调用之前、本批所有工具结果已经追加之后**，以及**无工具的最终答复返回之前**。不得打断正在进行的模型流，也不得在 `assistant(tool_calls)` 与对应 `tool` 结果之间插入 user 消息。
3. 管理程序在同一个事务里锁定 Thread、按 `position` 排序、分配正式 `message_seq`、写入 user 消息和 `message_created` 事件，再把消息返回给 Runtime。只有收到该回执后，Runtime 才把输入加入本地上下文。
4. `input_ids` 可重试；已接受 id 返回同一 message id / seq，不重复生成消息。已取消的提议可安全跳过；其它不属于该 Run 的 id 返回 `input_not_pending`。一次接受 1–20 个 id，传输失败可有界重试。
5. 如果最终答复前接受了新输入，Runtime 必须把刚才的答复保留在上下文中，再进行一次模型调用，不能直接返回旧答复。恢复 Run 时也一样：接受了新输入便不能复用检查点里的旧最终答复。
6. finish 与发送存在竞态时，Run 终态事务把尚未接受的 steering 输入改回普通 `queued` 输入，克隆原 RunSpec 建立独立 queued Run；不会把内容丢失或重复计入已完成的 Run。

### 2.4 模型网关：`POST .../model-calls`

请求体 `ModelRequest`：

```json
{
  "protocol_version": 1, "attempt": 1,
  "client_request_id": "uuid",
  "step_no": 1,
  "messages": [{"role": "system|user|assistant|tool", "content": "...", "tool_calls": [], "tool_call_id": null}],
  "tools": [{"name": "...", "description": "...", "parameters": {}}]
}
```

成功响应是 SSE：每行 `data: <ModelStreamEvent JSON>`，没有 `event:` 行。`ModelStreamEvent` 按 `type` + `data` 区分：

| type | data | 说明 |
| --- | --- | --- |
| `started` | `{model_call_id}` | 首帧；这个 id 记入 `step_completed` |
| `text_delta` | `{delta}` | 正文增量 |
| `tool_call_delta` | `{index, id?, name?, arguments_delta}` | 按 index 累加；arguments 可被切碎 |
| `usage` | `{usage: {input_tokens, cache_hit_input_tokens, output_tokens}}` | 管理程序同时记账 |
| `finished` | `{finish_reason: "stop"|"tool_calls"|"length"|"content_filter"|"other"}` | 结束帧 |
| `failed` | `{code, message}` | 流中失败，随后流结束 |

- 流总是以 `started` 开始，以恰好一个 `finished` 或 `failed` 结束。流开始前的错误（鉴权、预算、参数）用普通 JSON 错误响应。
- 供应商格式（OpenAI / Azure / mock）留在管理程序；容器只认归一化事件。管理程序插入 API Key，并且只允许 RunSpec 中的模型。
- `client_request_id` 幂等：同一 id 已完成则返回已保存的同一流，不重复计费；正在进行时返回 `model_call_in_progress`；不会第二次调用供应商。
- 管理程序只执行 Run 明确配置的总 token/费用预算；不限制单次输出 token、步数、工具调用次数或运行总时长，也不向供应商发送 `max_tokens`。
- `finish_reason="length"` 不再把该 step 标为失败；已经返回的正文或工具调用按现有流程保留。供应商自身的输出硬限制仍可能存在。
- 上下文压缩的摘要调用也走本接口（`tools: []`、`step_no` 递增、正常记账）。

### 2.5 平台工具：`POST .../tool-calls`

```json
{"protocol_version":1,"attempt":1,"call_id":"call_x","name":"mock_echo","arguments":{"text":"hi"},"step_no":2}
```

- 只接受 `toolbox` 中 `location: manager` 的工具。不在清单 → `success:false, error_code:"tool_not_allowed"`（HTTP 200，让模型看到错误）。
- 参数已经由容器按 `ToolDescriptor.parameters` 校验；管理程序仍必须重新校验并**按发起人当前权限**执行，不能只信 RunSpec。
- 成功/业务错误都用 `ToolCallResponse {call_id, success, content, error_code?, error_message?}` 表示；`content` 是给模型的文本（通常是 JSON 字符串）。
- 相同 `call_id` 的重复调用返回同一个结果，不重复执行副作用；管理程序以 `(run_id, call_id)` 做幂等。`tool_started` 事件已创建的同 attempt `started` 占位表示调用尚未执行，网关可以继续执行一次；其他 attempt 留下的 `started`/`uncertain` 子调用只有 `read_only` 工具允许安全重试，写操作返回 `tool_result_uncertain` 冲突而不自动重放。
- 传输/鉴权错误用标准错误信封，不是工具结果。

### 2.6 工作空间提交：`POST .../workspace/commit`

每个本地修改工具（`write`、`edit`）或**同步** `bash` 命令产生的文件变化成功后，容器必须把变更提交给管理程序；管理程序对权威工作空间做版本 CAS 并审计：

```json
{
  "protocol_version": 1, "attempt": 1,
  "commit_id": "uuid",
  "changes": [
    {"path": "notes/hello.md", "action": "upsert", "base_version": null, "content": "hello\n", "content_type": "text/plain"},
    {"path": "old.txt", "action": "delete", "base_version": "<sha256>"}
  ]
}
```

- `base_version`：读文件时管理程序回给容器的内容版本（第一版为 sha256）。`null` 表示新建（路径必须不存在）。
- `base_version` 与当前不一致 → `status: "conflict"`，带 `current_version`；**不覆盖**。
- 容器写工具应带 `tool_call_id`（可选），管理程序把权威提交回执挂到对应工具检查点；`commit_id` 对同一 `(run_id, call_id)` 稳定，恢复时不会提交第二次写入。
- **一个 commit 全成或全不成**：任一 change 冲突/拒绝时 `applied=false`，所有 path 给出 `applied|conflict|rejected` 结果，管理程序不落任何变更。容器必须把本地文件恢复/让模型重新读取，不能假装成功。
- 限制（v1）：一次 1–20 个 change；每个 content ≤ 1 MiB、UTF-8 文本；路径是相对 POSIX 路径，不允许绝对路径、`..`、`.git` 或根外符号链接。
- **后台 bash 不参与自动提交**：`bash(run_in_background=true)` 立即返回 `task_id`，命令作为异步任务运行，不做前后快照 diff（并发写入会破坏前台命令的快照语义）。后台任务的文件变更需要持久化时，由模型在任务结束后用 write/edit 或同步 bash 完成。有后台任务在运行时，前台命令出错不做快照回滚，避免误回滚后台任务正在写的文件。
- 幂等键 `commit_id`。成功时每个结果带新的 `version`。
- 容器只有在收到 `applied=true` 后，才把对应的本地工具调用算成功；被拒的变更不改权威工作空间。

### 2.6.1 命令任务（task_started / task_output / task_finished）

每条 bash 命令——无论同步还是异步——都是容器内 TaskManager 管理的任务：独立进程组（`process_group(0)`）、有界输出缓冲（每流 64 KiB 右侧截断）、默认 30s / 最大 600s 超时（异步任务同样适用）。工具面除 `bash(run_in_background)` 外还有容器内工具 `task_list`（运行中 + 最近任务）、`task_output {task_id}`、`task_stop {task_id}`。

- **停止**：模型可调用 `task_stop`；前端/用户经管理程序公共 API `POST /api/v1/agent-runtime/runs/{run_id}/tasks/{task_id}/stop`（或工作空间兼容端点 `/agent-workspace-runs/{run}/tasks/{task}/stop`）写入停止请求，容器在下一次事件 ack / 心跳的 `control.cancel_task_ids` 收到后终止整个进程组（SIGTERM → 2s → SIGKILL），停止是协作式的，延迟不超过心跳周期。
- **查看**：`GET /api/v1/agent-runtime/runs/{run_id}/tasks`（工作空间兼容端点 `/agent-workspace-runs/{run}/tasks`）返回运行中与最近任务（命令、状态、退出码、耗时、留存输出），任务事件同时出现在对外 SSE。
- **退出即清理**：runtime 的所有退出路径（finish、失败、取消、SIGTERM/SIGINT）先对仍在运行的任务做进程组级清理再退出；容器被强杀或租约回收时，管理程序把该 Run 仍 `running` 的任务兜底标为 `interrupted`，恢复时不自动重放。

### 2.7 完成：`POST .../finish`

```json
{
  "protocol_version": 1, "attempt": 1,
  "outcome": "completed|failed|cancelled",
  "result": {"output_text": "...", "structured": null},
  "error": null
}
```

- `completed`：管理程序在同一事务里把 Run 置终态、执行 Delivery（流程智能体在此做现有服务端写回）。`failed`/`cancelled` 带 `error` 信息。重复 finish 幂等。
- 有 `output.json_schema` 时，容器必须在 finish 前解析并校验 `structured`；管理程序仍要复验。
- finish 之后容器不得再发起模型/工具调用。管理程序返回 `state`。
- finish 与 inbox 在同一 Thread 锁下结算：未接受的 steering 自动回队。`completed` 保持队列可继续；`failed`、`cancelled` 和租约回收形成的 `interrupted` 暂停后续队列。恢复 interrupted / cancelled Run 或显式“继续队列”后才继续派发；单条排队输入的取消或提升不改变既有暂停状态。

## 3. 一次工具循环的典型顺序

1. 容器 `bootstrap`，得到 thread 快照 + RunSpec + 工具定义；inbox 中尚未投递的内容不在快照里。
2. 每次模型调用前先 heartbeat / 查看事件 ack 的 `control.pending_inputs`；若有提议，先 `accept-inputs` 取得正式 user 消息。
3. `POST model-calls`（client_request_id #1）→ `started`, `text_delta`/`tool_call_delta`, `usage`, `finished(tool_calls)`。
4. 容器生成 assistant 消息：`message_created` → deltas → `message_completed`；`step_completed`。
5. `tool_started` → 本地工具 / 平台工具 → `tool_completed` / `tool_failed` → `message_created(tool)`。
6. 下一轮模型调用前再次接受 pending inputs；新 user 消息只能排在完整工具结果之后。重复直到 `finished(stop)`。
7. 模型输出已 `message_completed`；最终答复返回前最后检查一次 pending inputs。若接受了输入，则带着这条 provisional assistant 答复和正式 user 消息再调用模型，否则 `finish(completed)`。
8. 每一批 `events` 的 ack 里带 `control`；批间按需 `heartbeat`。finish 时未接受的 steering 自动回队，成功则继续，失败/停止/中断则暂停。

管理程序负责 `run_updated`、thread 游标、对外 SSE 和最终状态。容器不能自己宣布 `completed`（只在 finish 的响应里看到）。

## 4. 重试、幂等与顺序

- **事件**：`(attempt, client_seq)` 唯一；重复上传只 ack，不再产生事件。ack 之前的批次可整批重发。
- **模型**：`client_request_id` 已完成则返回同一流；处理中 → `model_call_in_progress`；不重复计费。
- **平台工具**：`(run_id, call_id)` 唯一；同 id 返回同一结果。已完成的写操作/PR 创建不再执行第二次。
- **workspace**：`commit_id` 唯一；同 id 返回同一结果。写工具对同一 `call_id` 使用稳定的 `commit_id`，恢复通过提交回执确认而不重写。
- **输入接受**：`input_id` 唯一；同一 id 重试返回同一正式消息与 seq，按 `position` 分配顺序。排队 Run 被领取时才物化；提升为 steering 会取消其空 queued Run。
- **finish**：同 attempt 重复调用幂等；未接受 steering 在终态事务中回队。
- **attempt 失效**：旧 attempt 的 token 在所有接口都返回 `attempt_stale`；新 attempt 走新 bootstrap，旧 `client_seq` 从 1 重新开始。
- **连接断开**：容器重发最后一批未 ack 的事件；如果连不上管理程序，按 §2.3 停。
- **失败与恢复**：容器丢了，管理程序根据已 ack 状态把 Run 标 `interrupted`；运行中但无最终回执的工具调用标 `uncertain`，恢复时不自动重放。`interrupted` 或手动停止后的 `cancelled` Run 可通过 resume 重新排队，用新 attempt/新容器从原 thread 快照继续，不新增用户消息：`checkpoint` 恢复累计步骤数、下一个 `step_no`、工具调用数、累计执行时长，并带回工具回执。已 `completed/failed` 的回执直接补齐缺失的工具消息；已应用的工作空间提交补齐成功回执；没有回执的调用视为尚未开始；`uncertain` 的写工具向模型返回明确的未知结果错误，只有只读工具和无提交的本地补丁才安全重试。最后一条已完成的答复可直接作为 Run 结果恢复，不重复调用模型。

## 5. 错误码（v1）

| code | 典型 HTTP | 含义 |
| --- | --- | --- |
| `invalid_token` | 401 | 缺少/错误 Run token |
| `run_not_found` | 404 | run 不存在或不属于 token |
| `attempt_stale` | 409 | attempt 与 token 不匹配 |
| `unsupported_protocol_version` | 412 | protocol_version 不是 1 |
| `run_terminal` | 409 | run 已终态，不能继续写 |
| `event_sequence_gap` / `event_sequence_conflict` | 409 | 事件序号缺口/同 seq 不同内容 |
| `message_exists` / `message_not_found` | 409 / 404 | 消息 id 冲突/未知消息 |
| `invalid_inputs` / `input_not_pending` | 400 / 409 | 接受批次为空或超上限 / 输入不属于该 Run、已投递或状态已变化 |
| `invalid_compaction` | 422 | 摘要范围不合法 |
| `tool_not_allowed` | 200 内 `success=false` | 工具不在 toolbox |
| `model_call_in_progress` | 409 | 相同模型请求正在执行 |
| `budget_exceeded` | 403 | token/费用/时间/步数预算 |
| `content_too_large` / `invalid_path` / `version_conflict` | 200 内 commit 结果 | workspace 提交被拒 |
| `mcp_server_failed` / `invalid_mcp_server` | — | Run 失败码：必需的 MCP 服务器启动失败 / MCP 配置非法（见 §2.1.1） |
| `internal_error` | 500 | 管理程序错误，可重试 |

未知字段/枚举：接收方必须拒绝无法识别的 `type`（不要静默忽略）；新增可选字段不升版本，删除/改语义必须升 v2。

## 6. Schema 与同源检查

- Rust 类型：`nexora-agent-protocol`。
- 生成全部 schema：`cargo run -p nexora-agent-protocol --bin schema > protocol/schema/agent-runtime-v1.schema.json`。
- 生成 golden：`cargo run -p nexora-agent-protocol --example fixtures -- protocol/tests/fixtures`。
- 契约测试：`cargo test -p nexora-agent-protocol`。
- mock 管理程序：`cargo run -p nexora-agent-mock-manager -- --port 4100`（默认 token `nexora-dev-run-token`，fixture 里的 run id `01000000-0000-0000-0000-000000000001`；`--script list|patch|text` 可切换模型脚本）。
