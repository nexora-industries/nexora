# 08　从 Git 引用到项目审批

一个 PR 在仓库中可以合并，项目中的任务仍可能被拦截。仓库检查的是分支、评审和合并候选，项目检查的是特定流程实例所需的仓库、记录版本和证据。以下按一次变更的时间顺序说明。

## 建立关联并冻结条件

[project_code.rs](../server/src/modules/project_code.rs) 用 `project_confirmed_by` 和 `repo_confirmed_by` 记录两侧确认。仓库侧发起时校验管理员资格，发起人同时具备项目负责人身份时可填入双方确认。关联中另存目标分支和是否要求托管证据。

有输入记录时，[evidence.rs L16](../server/src/modules/evidence.rs#L16) 读取项目内生效且要求托管证据的关联，为实例逐仓库写 `flow_code_policies`。保存输入修订、目标分支和生效分支规则中的必需检查及批准人数，后者至少为一。无输入记录时函数直接返回。后续检查还会核对关联是否有效、分支和证据开关是否仍一致。解除关联不能让旧实例自动通过。

## 智能体写入的两次检查

1. **推送时**　容器侧 [git.rs L87](../agent-runtime/runtime/src/git.rs#L87) 设置凭据与提交钩子。服务端 [git.rs L977](../server/src/git.rs#L977) 检查写授权、指定引用、非删除和快进关系。新分支从固定基线检查，已有分支从旧提交检查。新增提交须含本 Run 及授权中要求的审计行。
2. **完成任务时**　[agent.rs L245](../server/src/modules/agent.rs#L245) 重读可写仓库的实时角色和可写状态，重新解析基线引用，若已前进则停止。工作分支解析不出提交或仍指向基线时跳过该仓库。存在新提交时，检查后代关系及整个新增区间中的智能体 ID、版本、任务 ID 和 Run ID，再调用 [pull.rs L3857](../server/src/modules/pull.rs#L3857) 处理草稿 PR。

因此，工作分支推送成功后若目标基线发生变化，任务仍可能完成失败。[workflow_mcp.rs L713](../server/tests/workflow_mcp.rs#L713) 可用于复核这条链路。

## 评审、合并与构建怎样衔接

| 决策位置 | 核验对象 |
| --- | --- |
| 仓库 `collect_blockers` | 草稿、归档、镜像只读、两端引用变化、合并方式、冲突、当前轮评审、代码负责人、阻塞评论和必需检查。要求签名而尚未验证时列为阻塞 |
| 流程 Review + approve | 在冻结仓库和目标分支中查与当前记录版本关联的 open 或 merged PR，检查关联 OID、当前 head 轮次、各非作者评审人的最新决定、未解决阻塞意见和必需检查 |
| 流程 Build + submit | 查已合并的关联 PR，要求成功运行的 `commit_oid` 等于 `merged_oid`，运行也须经 build 链接关联，且有摘要非空、未过期的制品行 |

[policy.rs L90](../server/src/modules/policy.rs#L90) 将旧节点约束和当前节点声明合并，按动作调用检查。[evidence.rs L255](../server/src/modules/evidence.rs#L255) 的评审判断在每个必需仓库中寻找满足条件的候选 PR。[evidence.rs L154](../server/src/modules/evidence.rs#L154) 的构建判断用数据库中的制品元数据，不能据此推断制品字节已重新验算。[workflow.rs L7011](../server/src/modules/workflow.rs#L7011) 在推进前将不满足的条件返回为 `hosted_evidence_blocked`。

**定位示例**　若 PR 头提交 H 已检查通过，合并后目标分支产生提交 M，H 与 M 不同。检查项目里的构建链接是否指向 M，再看制品到期时间。只补一次 H 的检查不能满足这项构建条件。对照 [pull.rs L629](../server/src/modules/pull.rs#L629)、[hosted_evidence.rs L359](../server/tests/hosted_evidence.rs#L359)。

## Git 已写入而数据库尚未完成

[ref_operation.rs L206](../server/src/modules/ref_operation.rs#L206) 对普通待恢复引用操作读取实际 OID。仍等于旧值时记 failed，既非旧值也非预期新值时记 uncertain。已到新值时用事件键去重，补做下游处理，成功后标记 succeeded。下游失败时事务回滚，保留待恢复状态。合并操作另走 [pull.rs L2977](../server/src/modules/pull.rs#L2977)，不能直接套用普通引用逻辑。

**复核入口**　[ref_recovery.rs L147](../server/tests/ref_recovery.rs#L147)、[project_code.rs](../server/tests/project_code.rs)、[collaboration.rs](../server/tests/collaboration.rs)。后续执行见[构建与部署](09-构建与部署.md)。

[返回设计文档目录](README.md)
