<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/nexora-dark.webp">
    <img src="docs/assets/nexora-light.webp" width="100%" alt="天枢 · NEXORA — 人与智能体协作的项目交付平台">
  </picture>
</h1>

<div align="center">

[**快速开始**](#快速开始) · [系统架构](docs/01-系统架构.md) · [部署指南](docs/12-部署与恢复.md) · [全部文档](docs/README.md)

</div>

**天枢（NEXORA）** 让人和 AI 智能体在同一套项目流程中协作，从制定计划、分派任务到评审成果和交付验收。

## AI 提效，为什么收益没跟上？

如果 AI 帮团队省了一天编码时间，改动却在评审队列里多等了一天，用户拿到功能的时间就没变。等到测试时才发现需求理解有偏差，还得返工。

天枢把智能体的工作纳入团队的评审流程。智能体向指定分支提交代码后，天枢核验变更并创建草稿合并请求（PR）。团队解决阻塞意见、通过必需检查后才能合并。任务执行失败时，团队可以接管。

> 对比同类交付批次，看**交付周期**是否缩短、**首次通过率**是否提高、**单位成本**是否降低。

## 核心特性

**[流程编排](docs/03-模板记录与流程.md)**　内置四套可编辑模板。同一张流程图可用于整个项目，也可只跑一次需求评审。

**[人机协作](docs/06-智能体运行.md)**　按任务限定智能体可用的工具、知识库和工作目录，随时查看执行进度和工具调用记录。

**[代码托管](docs/08-Git与项目联动.md)**　Git 仓库可独立使用。关联项目后，可按需求版本核对 PR 评审和构建结果。

**[构建部署](docs/09-构建与部署.md)**　用 YAML 定义流水线。从一次部署可以追溯到制品、构建任务和对应的 Git 提交。

**[交付签收](docs/04-计划与签收.md)**　从甘特图定位延期任务。签收时逐项核对交付版本，保存当时的清单和凭证。

**[成本分析](docs/10-成本与交付度量.md)**　按批次比较人工、模型和算力开销，看交付量和单位成本分别如何影响总投入。

## 快速开始

准备好 Git、Docker Compose、Rust stable、Node.js 22.12+ 和 Bun 1.2.19。

```sh
git clone https://github.com/nexora-industries/nexora.git
cd nexora
./ops/dev.sh
```

脚本会初始化 PostgreSQL 17，启动 API、Worker 和 Web。

打开[本地工作台](http://127.0.0.1:5173)，用演示账号 `lin` 和初始密码 `Nexora-demo-42` 登录。仅限本地开发使用。

### 试跑第一条需求

1. 在「项目空间」用「简单研发」模板新建项目，新增一条需求「支持导出 CSV」。
2. 点击记录旁的「发起流程」，在收件箱提交需求。评审通过后，天枢会自动创建开发记录。
3. 认领开发任务并提测，系统会创建测试记录。发现问题可退回开发，通过后由项目负责人验收。

### 启用智能体（可选）

上面的示例无需配置模型。要把任务交给智能体，先在仓库根目录构建运行时镜像。

```sh
docker build -f agent-runtime/runtime/Dockerfile \
  -t nexora-agent-runtime:local agent-runtime
```

在「智能体中心」配置模型、智能体和工具权限。容器需能访问 API，配置见[运行时说明](agent-runtime/README.md)。

## 开发与部署

- **开发**　[Rust / Axum 后端](server/) · [React / TypeScript 前端](web/) · [OpenAPI 契约](contracts/openapi.json) · [MCP 工具网关](docs/07-MCP工具网关.md)
- **验证**　[测试与质量检查](docs/15-验证与质量.md) · [持续集成](.github/workflows/ci.yml)
- **部署**　[生产 Compose](deploy/compose.prod.yaml) · [配置、备份与恢复](docs/12-部署与恢复.md)
