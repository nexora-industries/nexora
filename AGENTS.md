# 天枢 · NEXORA — 开发约定

AI 原生的人机协同项目交付平台。本文件给在本仓库工作的智能体与开发者提供可操作的事实和约束；产品范围与现状以 [README.md](README.md) 和 [系统功能-实施.md](系统功能-实施.md) 为准。

## 仓库结构

- `server/` — Rust（edition 2024）后端，三个二进制：`nexora-api`、`nexora-worker`、`nexora-runner`，另有 `openapi` 生成器。路由、模块和 OpenAPI 均用 axum + utoipa 声明。
  - `src/lib.rs` — 连接、迁移、运行时角色校验、`scope`/`lock`/`audit_result` 等公共助手。
  - `src/modules/` — `identity`、`session`、`template`、`project`、`record`、`workflow`、`agent`、`model`、`knowledge`、`resource`、`integration`、`monitoring`、`oidc`、`audit`。
  - `src/runner.rs`、`src/worker.rs` — 独立执行器与后台任务。
  - `migrations/` — SQLx 顺序迁移（0001…）。
  - `tests/` — 真实 PostgreSQL 集成测试。
- `web/` — React 19 + Vite + TypeScript + React Query + Tailwind，包管理用 Bun。
  - `src/app/` — 外壳、导航、主题；`src/features/` — 各业务页面；`src/components/` — 通用组件。
  - `src/lib/schema.ts` — **自动生成**的 OpenAPI 类型，不要手改。
  - `e2e/` — Playwright 真实 API 端到端测试。
- `contracts/openapi.json` — 生成的 OpenAPI 契约（由 `server` 的 `openapi` 二进制输出）。
- `ops/` — 开发启动、契约生成、备份恢复、备份演练、发布与健康检查脚本。
- `deploy/` — 生产 Compose、Dockerfile、nginx 配置、迁移入口。
- 文档：`README.md`（范围与运行）、`系统功能-实施.md`（需求与方案现状）、`系统功能-实施-核实报告.md`（核实结果）、`产品设计.md`、`我的设计.md`。

## 常用命令

依赖：Docker Compose、Rust stable、Node.js 22.12+、Bun 1.2.19；端到端另需 Playwright Chromium。

```sh
# 本地完整开发（数据库 + 迁移 + seed + API + Web）
ops/dev.sh

# 或手动启动数据库
docker compose -f server/compose.yaml up -d --wait

# 后端检查（在 server/ 下执行）
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
NEXORA_TEST_DATABASE_URL=postgres://postgres:postgres@127.0.0.1:55432/nexora_test \
  cargo test --locked -- --test-threads=1

# 前端检查（在 web/ 下执行）
bun install --frozen-lockfile
bun run lint      # tsc --noEmit + biome lint
bun run test      # vitest
bun run test:contract
bun run build

# 契约变更后：重新生成 openapi.json 和 schema.ts
ops/generate.sh

# 生产静态门禁与端到端
ops/production-readiness.sh --static-only --dist web/dist
ops/dev.sh --e2e
```

- 不要用 npm/yarn/pnpm 代替 Bun；不要去掉 `--locked`。
- E2E 需要 3000 和 5173 端口空闲，脚本会创建并清理独立测试库。
- 集成测试只接受本机或 CI 的 PostgreSQL，且库名必须以 `_test` 结尾；`--test-threads=1` 必须保留。

## 后端约定

- **多租户隔离是硬约束**：所有业务事务先 `scope(&mut tx, tenant).await?` 设置 `nexora.tenant_id`（RLS），写操作/流程推进再 `lock(&mut tx, tenant).await?` 取租户级 advisory lock。不要绕过 `nexora_app` 受限角色，连接函数会拒绝不安全的运行角色。
- 迁移只追加，不改已发布的迁移文件；新增 SQL 放在下一个 `NNNN_*.sql`。
- 修改 API 契约后运行 `ops/generate.sh`，提交重新生成的 `contracts/openapi.json` 和 `web/src/lib/schema.ts`。
- 错误约定：校验失败 422（含 `field_errors`/`blockers`），状态冲突 409，未授权 401/403；用户可见消息为中文。审计写入走 `audit_result`。
- 外部 HTTP 调用（模型供应商、执行器工具任务）必须在数据库事务提交后执行，不要在事务内发起。
- 流程/记录不变量（受控字段、版本递增、幂等键、汇合与等待语义等）见 README 的「实现边界」；修改相关工作流前先对照该节和相关集成测试。
- 测试夹具只用一次性测试库、测试专用字面量/密钥，不调用真实付费模型或真实外部系统。

## 前端约定

- API 必须通过 `src/lib/api.ts` 的 openapi-fetch 客户端调用，类型来自 `schema.ts`；不要手写绕过契约的 fetch。
- 查询使用 React Query；变更后用 `useSave`/`invalidateQueries` 刷新。界面文案为中文。
- 权限菜单与授权逻辑在 `src/lib/permissions.ts`，改动需同步测试。
- 保留现有视觉与布局体系（`src/app/*.css`、`src/components/ui/`），不要引入未使用的依赖。
- 重新构建后确认 `ops/production-readiness.sh --static-only --dist web/dist` 通过（生产包不得含开发身份字面量）。

## 提交前检查清单

1. `cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked -- --test-threads=1`。
2. `web`: `bun run lint`、`bun run test`、`bun run test:contract`、`bun run build`。
3. 如改动 API：已运行 `ops/generate.sh` 且契约/类型已更新。
4. 如改动行为：同步更新 README 的「实现边界」及相关文档，保证文档与实现一致。
5. 不提交 `server/target/`、`web/node_modules/`、`web/dist/`、`web/test-results/` 等产物。
