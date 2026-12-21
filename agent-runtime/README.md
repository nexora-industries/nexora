# NEXORA Agent Runtime

统一智能体运行时的独立工作区，按「先接口 → 独立 Agent → 管理程序」推进。

| 内容 | 位置 | 状态 |
| --- | --- | --- |
| 内部协议 v1（文档） | [PROTOCOL.md](PROTOCOL.md) | 已冻结，版本 1 |
| 协议类型 / JSON Schema / 契约测试 | `protocol/` | 完成 |
| 可运行的 mock 管理程序 | `mock-manager/` | 完成（开发用） |
| 独立 Agent（容器内运行时） | `runtime/` | 已实现 v1 核心循环、本地文件工具、上下文压缩、协议客户端；含 Dockerfile |
| 生产管理程序 | `server/src/modules/agent_runtime.rs` | 进行中：内部协议服务端、模型网关已落地；调度/workspace/公共 SSE 待接 |

## 验证

```sh
cd agent-runtime
cargo test --offline -p nexora-agent-protocol
cargo run --offline -p nexora-agent-protocol --bin schema > protocol/schema/agent-runtime-v1.schema.json
cargo run --offline -p nexora-agent-mock-manager -- --port 4100
```

## Agent 日志

独立 Agent 默认同时把日志打印到控制台（`stderr`）和按天滚动的文件 `agent-runtime.YYYY-MM-DD.log`。文件异步写入，启动时及跨天滚动时清理过期日志；默认保留当天及此前 7 天，删除更早的文件。直接运行时的默认目录为 `${XDG_STATE_HOME:-$HOME/.local/state}/nexora-agent-runtime/logs`，未设置 `HOME` 时使用系统临时目录，不会写入 Agent 工作空间。由管理程序调度时，`NEXORA_LOG_DIR` 固定为按租户挂载的 `/var/log/nexora-agent-runtime`，以兼容只读容器根文件系统并在容器删除后保留日志。

- `RUST_LOG`：日志过滤规则，默认 `info`，例如 `nexora_agent_runtime=debug`。
- `NEXORA_LOG_DIR`：日志文件目录，覆盖上述默认目录。
- `NEXORA_LOG_RETENTION_DAYS`：过期天数，默认 `7`，必须为大于 0 的整数。

日志记录 Run、模型调用、MCP 和工具执行的关键状态，不记录访问令牌；模型输出摘要仅在 `debug` 级别记录。

mock 管理程序的默认 run id 是 `01000000-0000-0000-0000-000000000001`、attempt `1`、token `nexora-dev-run-token`；启动时会打印包含这些值的 JSON 行，Agent 的 `NEXORA_MANAGER_URL` 指向它即可。

## 设计文档

完整架构、信任边界、调度与恢复语义见[智能体运行设计](../docs/06-智能体运行.md)和[数据与事务设计](../docs/13-数据与事务.md)。

## 约定

- 这是独立 Cargo workspace，**不依赖 `server/` 的模块、sqlx 或数据库**。
- 容器是协议客户端；管理程序是协议服务端。容器不暴露业务端口。
- 协议有破坏性变更必须升版本（`v2`），同版本只能追加可选字段。
- 管理程序是所有持久状态的唯一写者；容器只有 attempt 内 `client_seq` 与幂等键。

## 管理程序实现进度（server）

`server/src/modules/agent_runtime.rs` 已实现协议 v1 的内部端点（bootstrap / events / heartbeat / finish / model-calls）、公共 snapshot / SSE / cancel / resume，以及单机 Docker 调度（领取 queued run、启动容器、租约回收）。

调度环境变量：

- `NEXORA_AGENT_IMAGE`：Agent 容器镜像（默认 `nexora-agent-runtime:local`）
- `NEXORA_AGENT_MANAGER_URL`：容器访问管理程序的 URL（默认 `http://host.docker.internal:<API 端口>`）
- `NEXORA_AGENT_WORKSPACE_ROOT`：Run workspace 的宿主目录（默认 `./data/agent-runtime-workspaces`）
- `NEXORA_AGENT_LOG_ROOT`：Worker 看到的日志根目录（默认 `./data/agent-runtime-logs`）；每租户使用独立子目录，挂载到容器 `/var/log/nexora-agent-runtime`，容器删除和工作区清理不会删除日志
- `NEXORA_AGENT_LOG_HOST_ROOT`：Worker 自身运行在容器时，上述日志根目录对应的宿主机路径；本地运行无需设置
- `NEXORA_AGENT_LEASE_SECONDS`（默认 60）、`NEXORA_AGENT_HEARTBEAT_MS`（默认 10000）
- `NEXORA_DOCKER_BIN`（默认 `docker`）

需要 Docker 的端到端测试默认 `#[ignore]`（现在从 Agent 工作空间的 `message_send` 开始，经调度、容器、mock 模型网关到完成），本地执行：

```sh
cd server
NEXORA_TEST_DATABASE_URL=postgres://…/<test_db> NEXORA_AGENT_E2E=1 \
  cargo test --test agent_runtime_protocol -- --ignored --test-threads=1
```

已实现 project workspace 的快照物化与 `workspace/commit`（CAS、原子、幂等）、Agent 工作空间消息入口、平台工具网关（`tool-calls`，含 toolbox/location 校验、发起人权限检查与幂等）、旧 SSE 事件翻译，以及流程智能体的 Runtime 接入。旧执行链（`agent_runner`、旧 Agent 工作空间执行表、`agent_model`/`agent_tool` job 路径）已删除。

## Agent 工作空间接线

所有 Agent 工作空间会话的消息发送都走统一运行时（无开关）：

- `message_send` 创建/复用 `agent_runtime_threads`（origin `workspace_session`）、写入用户消息、插入 queued `agent_runtime_runs`
- 项目工作空间会话：Run 使用 `workspace_snapshot` + workspace/commit， toolbox 的 4 个文件工具在容器内执行
- 独立 managed/directory 工作空间：Run 的 `environment` 使用 `workspace_snapshot`，`snapshot_id=agent-workspace:<workspace_id>`；claim 时把登记目录复制成本次 Run 专属快照（不挂宿主目录），4 个文件工具同样在容器内执行；`workspace/commit` 以 sha256 版本 CAS 原子写回登记目录并记录 `agent_workspace_changes`
- session snapshot / SSE / active run / cancel 端点读取并翻译 runtime 数据，保持现有前端形状
- 旧 `agent_workspace_sessions` 仅作为会话元数据保留；`agent_workspace_messages/runs/events` 已由迁移 [0074_drop_legacy_agent_workspace_execution.sql](../server/migrations/0074_drop_legacy_agent_workspace_execution.sql) 回填到 `agent_runtime_*` 后 DROP


## 流程智能体

流程智能体节点直接创建 `origin_kind=workflow_task` 的一次性 Runtime Run（`toolbox=[]`、输入按旧方式组装后作为 user 消息、`def.prompt` 为 system prompt、`output_schema` 原样带入）。

- 任务先记 `等待模型调用：runtime:<run_id>`，worker 的 resume 逻辑在 Run 终态后把任务恢复为 pending
- 再次进入 `execute_agent_task` 时读取 Run 的 `output_text`，校验 `input_versions`；记录与工作空间写回通过 MCP 执行，代码成果在 `complete_task` 推进流程前按冻结的 Git 授权核验
- usage 由模型网关记账
- 无 `NEXORA_WORKFLOW_RUNTIME_ENABLED` 开关；旧 `agent_model` / `agent_tool` job 创建与处理已删除
- Docker e2e：`cargo test --test agent_node_model_runtime -- --ignored --test-threads=1`（需 `NEXORA_AGENT_E2E=1`）




## 暖容器复用

容器执行 `finish` 后不立即删除：管理程序把容器放回每租户暖池（`agent_runtime_warm_containers`，`state=idle`），保留 `NEXORA_AGENT_WARM_IDLE_SECONDS`（默认 300 秒）；`NEXORA_AGENT_WARM_MAX`（默认 4）限制每租户空闲容器数，超限按最久未用回收。Worker tick 会先扫掉过期/超限的 idle 容器（`docker rm -f` 并清 slot 目录）。

调度领取新 Run 时优先 `FOR UPDATE SKIP LOCKED` 取 idle 容器，没有才新建（`docker run --init --entrypoint sleep ... infinity` 常驻，`/workspace` 指向固定 slot）。同一时刻一个容器只服务一个 attempt：执行前只清空 slot 内容（保留 bind-mount 根 inode）并重新物化快照、清理上一个 Run 的残留进程（保留 docker-init 和 sleep 守护）与 `/tmp`，再用本次 attempt 的 run id / token 通过 `docker exec -d` 启动 `nexora-agent-runtime`。上下文、消息与回执都从管理程序 bootstrap，不跨 Run 保留在容器内；新 attempt 永远使用新 token。心跳超时/中断的 Run 仍直接丢弃容器，不入池。

## 命令任务（bash 任务管理）

所有 bash 命令（同步与异步）都由容器内 TaskManager 统一管理：每条命令有 `task_id`、独立进程组、有界输出缓冲和终态；同步 = 注册任务后等待完成，异步 = `bash(run_in_background=true)` 立即返回 `task_id`。

- 模型侧工具：`task_list` / `task_output` / `task_stop`（已加入工作空间、智能体定义与委托任务的 toolbox）。
- 前端：Agent 工作空间会话的「命令任务」面板显示正在执行的命令、耗时、退出码，可展开输出、单独停止；停止经管理程序 `control.cancel_task_ids` 在下一次心跳下发，容器对整个进程组 SIGTERM → 2s → SIGKILL。
- 公共 API：`GET/POST /api/v1/agent-runtime/runs/{run_id}/tasks[/{task_id}/stop]`，工作空间共享会话走 `/agent-workspace-runs/{run}/tasks[/{task}/stop]`（viewer 可看、editor 可停）。任务落库 `agent_runtime_tasks`（迁移 0089），输出随 `task_output` 事件增量留存（右侧截断 64 KiB）。
- 退出语义：runtime 正常结束、失败、取消或收到 SIGTERM/SIGINT 时先杀掉所有仍在运行的任务进程组再退出；容器被强杀/租约回收时管理程序把仍 `running` 的任务标 `interrupted`，恢复不重放。暖容器复用前的残留进程清理继续兜底。
- 边界：后台 bash 不参与自动 workspace 提交；有后台任务运行时前台命令出错不做快照回滚。详见 PROTOCOL.md §2.6.1。

## 智能体定义试运行

`POST /agents/{id}/test-runs` 不再在 API 进程里直连模型：它创建 `origin_kind=agent_test` 的 thread（`origin_id` 指向 `agent_runs.id`）、user 消息和 queued Runtime Run（`toolbox=[]`、`environment=empty`、`output.json_schema=def.output_schema`），并等待 worker 调度 Docker 容器执行。Run 终态后 worker 的 `deliver_agent_tests` 把输出写回既有 `agent_runs` 行（`agent_runs.agent_runtime_run_id` 关联 Run，用量从 `usage_entries.agent_runtime_run_id` 汇总）。

## 平台工具

manager 侧工具经 `tool-calls` 网关执行，先查 Run 的 toolbox 与 location，再检查发起人当前权限，并按 `(run_id, call_id)` 幂等：

- `echo`：协议/网关连通性测试
- `read_record`：按 Run 所属项目读取记录（workspace_session 由工作空间根反查项目，workflow_task 由任务取项目）
- 知识文件工具：`list_knowledge_bases`、`list_knowledge_documents`、跨文件 `grop_knowledge`、`download_knowledge_document`，以及按范围授权的 `create_knowledge_document`、`update_knowledge_document`；运行时仅能访问 Run 冻结的知识库范围
- 流程与委托的 `complete_task`：服务端先核验 Git 成果，再提交或审批当前任务并推进流程

新 Run（workspace_session 的项目/独立工作空间）的 toolbox 只包含 4 个容器内文件工具：平台只读工具改由**管理程序自身的 `/mcp` 服务器**发现和调用。管理程序创建 RunSpec 时写入 `name:"nexora"` 的 Streamable HTTP 服务器（`url:"<manager>/mcp"`、`bearer_token_env_var:"NEXORA_MCP_TOKEN"`、`required:false`），并在领取 Run / 启动 attempt 时签发一个 `mcp_tokens.kind='runtime'` 的 per-attempt Token（身份固定为 Run 发起人、只允许当前只读 MCP 工具、按 Run 项目收窄、24h 兜底过期、不出现在用户 MCP Token 列表），通过 `docker exec -e NEXORA_MCP_TOKEN=...` 注入容器环境；明文不进入 RunSpec，token 在 Run 结束 / 被租约回收 / 新 attempt 领取时撤销。旧 RunSpec 里已经冻结的 `location:"manager"` 绑定仍由 `/tool-calls` 网关执行（迁移兼容）。管理程序不再提供工作空间文件工具执行路径。普通记录与知识文档写工具按各自来源和资源范围开放；`read_record` 会复用项目与视图实时权限校验。

部署注意：API 进程（创建 RunSpec 的地方）需要与 Worker 配置相同的 `NEXORA_AGENT_MANAGER_URL`，这样写进 RunSpec 的 `<manager>/mcp` 才是容器可达的地址；`deploy/compose.prod.yaml` 已为 api 服务注入同一变量（默认 `http://host.docker.internal:3000`）。

## 容器内 Git 仓库

MCP 不提供仓库文件或提交工具。智能体定义按仓库冻结 `read` / `write` 权限、基线引用和可写仓库的工作分支；管理程序在每次 attempt 签发独立的短期 Git Token，通过 `NEXORA_AGENT_GIT_*` 注入，并在结束、取消、重试或租约回收时撤销。运行时把 Token 放在 `/tmp` 的 0700 凭据目录，通过受管 credential helper 使用，不把 Token 写进 Git remote 或工作区文件；bash 输出会脱敏，stdio MCP 子进程也不会继承这些变量。

智能体使用 `bash` 将仓库克隆到 `.nexora/repositories/<repository_id>`，在冻结基线上提交并推送指定工作分支。管理程序拒绝跨仓库、跨分支、删除、非快进和缺少 Run 审计 trailers 的推送。调用 `complete_task` 时，无代码变化可直接完成；有变化则复核实时权限与基线、验证全部新增提交属于本 Run，并创建或更新草稿 PR，任一步失败都不会推进流程。

## MCP 客户端（RunSpec.mcp_servers）

`agent-runtime` 自己作为 MCP 客户端，参考 Codex 的 `mcp_servers` 配置与工具命名：

- 服务器来自冻结的 `RunSpec.mcp_servers`（默认空），只连接其中 `enabled=true` 的服务器。支持 stdio（容器内启动子进程、换行分隔 JSON-RPC）与 Streamable HTTP（POST JSON-RPC、JSON/SSE 响应、`Mcp-Session-Id`、会话 404 时重新 `initialize` 并重试一次）。管理程序为新建 workspace_session Run 自动加入其自身的 `nexora` 服务器（见上），容器启动时只额外注入 `NEXORA_MCP_TOKEN` 这个 per-attempt 凭据。
- Run 开始时 `initialize` → `notifications/initialized` → `tools/list`（跟随 `nextCursor` 分页）；发现到的工具合并进每次 `model-calls` 的 `tools`，不需要管理程序在 `toolbox` 里预先列出。模型可见名为 `mcp__<server>__<tool>`：清理为 `[A-Za-z0-9_-]`、≤64 字节，重名或超长时加确定性 hash 后缀。
- `enabled` / `required` / `startup_timeout_ms` / `tool_timeout_ms` / `enabled_tools` / `disabled_tools` 语义与 Codex 一致（启动 10s、工具 60s 默认）。
- `tools/call` 在容器内直接执行，不经管理程序 `tool-calls` 平台工具网关，`tool_started.location="mcp"`；`isError`、超时、JSON-RPC/HTTP 错误以失败的工具结果交给模型，不终止 Run（非必需服务器启动失败发 `notice`，Run 继续；必需服务器失败则 `mcp_server_failed`）。
- 中断恢复：`annotations.readOnlyHint=true` 的只读 MCP 调用可安全重试，其它没有回执的调用保持 `uncertain`，不自动重放。连接、`tools/list` 与 `tools/call` 期间仍按 lease 周期 heartbeat。
- 安全：stdio 子进程从空环境启动，只继承 PATH/HOME/LANG/TMPDIR 加显式 `env` / `env_vars`；`NEXORA_RUNTIME_TOKEN` 等管理凭据永不转发。HTTP 的 Bearer Token 用 `bearer_token_env_var`、自定义头用 `env_http_headers` 引用容器环境变量；不要把长期密钥写进会被持久化的 RunSpec。
- 未做：MCP resources / prompts / sampling / roots / elicitation 与 OAuth 2.1 动态客户端注册；首版只支持 tools。stdio 服务器需预装在 runtime 镜像中，Streamable HTTP 目标需给容器网络放行。

`RunSpec` 片段示例：

```json
"mcp_servers": [{
  "name": "demo",
  "transport": {"kind": "stdio", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-everything"]},
  "required": false,
  "startup_timeout_ms": 10000,
  "tool_timeout_ms": 60000,
  "enabled_tools": [],
  "disabled_tools": []
}]
```

实现见 `runtime/src/mcp.rs` 与 `protocol/src/spec.rs` 的 `McpServerConfig` / `McpTransport`；测试见 `runtime/tests/mcp.rs`（stdio 分页/调用/过滤/超时/必需失败、Streamable HTTP 会话/SSE/过期重连）和 `runtime/tests/mcp_runtime.rs`（假管理程序驱动主循环的端到端 MCP 调用）。这些字段是协议 v1 的可选新增，旧客户端/管理程序不填 `mcp_servers` 时行为不变。

## 最终验收

- `agent-runtime` 独立工作区：`cargo fmt --all --check && cargo test --offline`（protocol/schema/mock-manager/runtime）
- manager 集成：`server`: `cargo test --offline --test agent_runtime_protocol -- --test-threads=1`（8 正常通过 + 1 Docker ignored）
- Docker 全链路：加 `NEXORA_AGENT_E2E=1` 运行上条 `--ignored`；另有 `agent_node_model_runtime --ignored` 验证流程智能体一次性 Run + Delivery
- 回归：`workspace` / `agents` / 其余 server 集成测试、`contract_in_sync` 通过；`cargo clippy --all-targets -- -D warnings`
- 已知边界：`read_record` 只校验项目成员、未细化视图 ACL；仓库访问不经过 MCP，统一使用上述逐仓库 Git 授权与完成前核验
