> - **Source**: 主架构师与 Reviewer `plugin-grill-reviewer`（`gpt-6.3-astra`）三轮 “Grill Me” 对抗式架构讨论完整记录
> - **Recorded**: `2026-12-15` · **Status**: Verbatim reviewer rounds + structured architect positions
> - **Navigation**: [← 返回总报告](../harness-architecture.md) · [正式改造设计报告 →](07-extension-plugin-architecture-report.md)

# 三轮 “Grill Me” 架构对抗完整原始问答记录

---

## Round 1：初始架构立场 vs. 八道架构拷问（Q1–Q8）

### 主架构师（Round 1 初始立场）

提出三项初始立场接受 Grill Me 拷问：
1. **立场 1（六个最小中立内核插槽）**：`TurnExecutor`（统一 Native 与外部执行器 + 不透明 `executor_config` / `executor_state`）、`ToolProvider`、`LifecycleHooks`、`ExtensionService`、`Capability & RPC / UI`、`Ingress / ServicePrincipal`。
2. **立场 2（多插件组合模型）**：包声明 `id/version/dependencies` → `ExtensionRegistryBuilder` DAG 拓扑排序 + 逆拓扑 shutdown → `export_capability<T>` / `require_capability<T>` 插件间能力导出与消费（如 `ext-agy → ext-acp`）。
3. **立场 3（双轨运行形态）**：静态 Rust Crate 编译期注册 + 动态目录/子进程经 `ProcessExtensionBridge` 接入同一 `ExtensionRegistry` 动态层并支持 `/reload`。

---

### Reviewer（Round 1 原始拷问）

# Round 1：八个必须正面回答的架构拷问

先纠正一个影响设计判断的基线事实：Host 的 `6c6d867` 和 `4d5ddac` 是同以 `a3d5598` 为父提交的两个平行提交。`4d5ddac` 的 Phase 1b Hooks 尚未进入当前 `dev`，TUI `dfb8ca4` 的五个 Host 依赖全部固定在 `6c6d867`。以下分别引用两个版本，不把 WIP 当成已落地能力。

**我的总体质疑是：你提出了六种注册接口，却还没有定义插件进入系统之后，谁拥有事实、谁拥有工作、谁拥有权限，以及谁负责在故障后恢复这些事实。** 这四个问题决定了插件架构能不能成立。

以下 Host 路径默认相对于 `crates/host-core/src/`，TUI 路径相对于 `minicore-tui/`。

---

## Q1 · Blocker：你打算统一的是 Turn 的执行入口，还是连执行语义也一起统一？两者的工程代价完全不同。

假设明天出现三个执行器：

- A：Host 驱动的 native 模型循环，支持自动压缩和工具执行。
- B：ACP 长连接，远端拥有实际上下文，支持并发 steering。
- C：远程异步任务服务，仅支持提交任务、查询进度、取消和取得最终结果，没有模型步骤、工具波次、steering 和上下文窗口。

**请你当场给出一个三者都能实现、且没有一堆空实现或 `supports_X()` 分支的 `TurnExecutor` 契约。**

### 真实代码依据

- `session/runner/native.rs:27–75`：当前已有统一的 Turn 外壳。输入绑定、Running 发布、panic 捕获和 `finish_turn()` 都由 SessionController 管理，差异集中在执行分派。
- `session/runner/native.rs:146–198,202–275`：native 必须先保存完整 Assistant，再执行工具；最后一次 steering 认领与完成声明在同一状态锁下竞争，准备模型请求期间收到新输入还需重新准备。
- `acp/runner.rs:372–395`：ACP 要先消费尾部更新、确认没有未结算工具、刷新开放中的 Assistant 波次，然后才能认领 steering 并发起新 prompt。
- `session/runner/external_agent.rs:430–459`：Host 还要独立判断 Turn 状态、Session 可调度性、未完成工具与 next-step 队列。
- `resources.rs:45–136`：现有 `ExternalAgentTurnSink` 已经包含模型步骤、工具调用、历史提交、审批、外部会话引用、steering、上下文、标题与压缩回调，其中多项已有默认空实现。

现有代码已经暴露了一个风险：**如果把 `ExternalAgentTurnSink` 改名为通用 `ExecutorSink`，然后继续给它加回调，你会得到一个不断膨胀的 SessionController 镜像接口。**

### 下一轮必须回答

1. 执行器能否直接声明 Turn 完成？如果可以，如何防止最后一个 steering 输入与完成事件发生竞态？
2. 执行器向 Host 提交的是事实、提交申请，还是可直接写入的历史记录？
3. 没有模型步骤的 C，是否必须伪造 `ModelDescriptor`、`LoopId`、`HistoryItem::Assistant`？
4. 你愿不愿意保留 native 独立执行循环，只统一资源准备、执行启动、取消和结算边界？

**验收攻击：** 在执行器报告完成的同一时刻，插入 steering、取消和工具结果回调。证明没有丢输入、重复认领、重复终态和终态后写入。

---

## Q2 · Blocker：把 `executor_state` 设计成不透明 JSON，究竟让谁对 Session 的恢复、分支和上下文真实性负责？

假设 `ext-agy` 创建了远端会话，Host 保存其状态后运行了二十轮。随后：

1. 用户从第十轮执行 fork。
2. 原会话远端刚完成压缩，Host 尚未确认保存。
3. `/reload` 升级插件，状态格式从 v1 变成 v2。
4. Host 重启时插件被卸载了。

**请逐项回答：哪些 Session 还能读、哪些能继续、哪些能 fork、哪些必须拒绝、哪些旧数据绝不能被改写？**

### 真实代码依据

- `storage/records.rs:321–379`：`HistoryEntry` 明确区分 `Input`、`Runtime`、`Partial`、`TurnFinished`、`TreeSelected`、`Compaction`、`ExternalCompaction`。这些记录有不同的事实含义与恢复规则。
- `session/compactor/mod.rs:100–158`：native 压缩绑定真实 `RequestHistory`、历史版本和覆盖范围；external 压缩使用完全不同的准备与执行路径。
- `session/compactor/external.rs:113–127`：远端压缩成功或失败后，旧 occupancy 可能失效；只有模型及远端会话 ID 匹配的报告才能成为当前事实。
- `session/query/context.rs:146–187`：native 的 occupancy 来自仍适用于当前上下文的请求记录，external 来自匹配模型及远端会话的报告，其他情况为 `Unknown`。
- `session/transcript/tree.rs:103–118`：明确拒绝 external Session 的分支选择。
- `agent/fork.rs:104–132`：复制历史时明确清空 `external_session` 和 `external_context`。
- `session/runner/external_agent.rs:202–231`：外部会话引用变化时清除旧上下文，保存失败仍保留内存中的新引用，供后续显式尝试恢复同一远端会话。

这些行为说明，执行器私有状态中包含部分直接影响 Host 公共语义的事实。

### 下一轮必须回答

- 哪些状态可以真正不透明，哪些必须具有 Host 可理解的稳定身份、适用范围、版本和失效语义？
- `fork` 的状态处置是丢弃、复制、远端克隆、重新播种，还是明确拒绝？谁决定，如何保证父子不意外共享同一远端会话？
- 插件缺失时，Host 是否仍能读取历史、导出、查询用量、删除 Session，且绝不静默回退到 native？
- 插件迁移状态时，发生崩溃如何避免一半新状态、一半旧历史？

**我要求你给出执行状态分类表和恢复矩阵。** 仅仅增加 `state_schema_version` 解决不了状态所有权问题。

---

## Q3 · Blocker：当“存储插件、记忆插件、用量插件、观察插件”都能消费生命周期事件时，谁有权成为事实源？

假设 `ext-memory` 依赖 `turn.finished` 建立长期记忆，`ext-billing` 依赖 `tool.finished` 计费，`ext-storage` 负责持久化 Session。现在观察队列饱和、存储写入结果不确定、用户同时强制关闭 Host。

**哪几个插件允许丢事件？哪几个必须阻塞关闭？谁有资格宣布一条记录已经持久化成功？**

### 真实代码依据

- `session/transcript/append.rs:242–278`：只有 `backend.append()` 经确认成功，才推送对应 usage 记录、推进 `flushed_position`；失败进入明确的 `block_reason`。
- `session/runner/tool_cleanup.rs:155–217`：终态认领、历史结算、Partial 保存、工具清理、终态保存、结果发布和协作交接存在具体先后顺序。
- `session/tests/save_boundaries.rs:420,472,660,778,838,985`：现有测试分别保护失败保存、保存期间取消、工具结果恢复且不重跑、保存失败阻止关闭、未确认写入不计入 usage，以及不确定写入后的阻塞恢复。
- **WIP** `hooks/observe.rs:55–72,76–104`：观察者异步执行，使用 `try_send`，队列满会丢事件，关闭时可取消。
- **WIP** `tests/suite/lifecycle_hooks.rs:310`：已有测试明确要求饱和观察者不能反压 Turn。

因此，Phase 1b 的 Observe 天然不具备权威存储或可靠业务投递的语义。

### 下一轮必须回答

请明确划分至少三类扩展边界：

| 边界 | 必须回答的问题 |
|---|---|
| 权威提交路径 | 谁确认提交？失败和不确定结果如何恢复？ |
| 可重建投影 | 从何处补读？如何识别缺口、避免重复计入？ |
| 尽力观察 | 是否允许丢失？如何向用户暴露丢失或降级？ |

进一步追问：存储介质可以替换，但 **Session 的提交规则、确认屏障、恢复决策、历史顺序、终态定义、数据根独占、用量事实归属**，你准备把哪些交给插件？

如果回答是“全部都允许扩展”，那你需要证明两个插件不会同时成为同一事实的权威写入者。

---

## Q4 · High：`export_capability<T>` 究竟是 Rust 内部依赖注入，还是你打算把它当成完整插件体系的公共契约？

来做一个无法绕开的组合实验：

```text
静态 ext-acp             提供 AcpAdapterRegistry v2
动态 ext-agy             希望向其中注册一个适配器
静态 ext-superagent      依赖动态 ext-memory
旧版 ext-review          依赖 ext-git-api v1
新版 ext-audit           依赖 ext-git-api v2
```

**请展示上述五者如何用同一套能力声明完成发现、绑定、调用、版本选择和错误传播。**

### 真实代码依据

- `resources.rs:104–115`：现有执行请求包含 `CancellationToken`、`mpsc::UnboundedReceiver<()>` 和 `Arc<dyn ExternalAgentTurnSink>`。
- `resources.rs:125–136`：执行器 trait 返回带 Rust 生命周期与所有权约束的 Future。
- `turn_binding.rs:73–105`：工具清理接口接受 `Arc<dyn TurnToolCleanup>`，且只能在候选激活前注册。
- `crates/host-protocol/src/config/external_agent.rs:7–29`：当前 `AgentSource` 仍是封闭的 `Native | Agy` 枚举。
- TUI `Cargo.toml`：五个 Host crate 固定到同一提交，当前跨仓库类型一致性由明确的编译期依赖保证。

`TypeId/Any` 可以服务同一 Rust 进程中共享完全相同类型定义的 crate。它不能替你解决独立版本的类型身份，更无法让子进程持有 Rust trait object、Future 或引用。

而 `AcpAdapterRegistry` 还有一个更深的矛盾：

```text
注册依赖：ext-agy → ext-acp
运行调用：ext-acp → ext-agy 提供的回调
```

包依赖图无环，运行期调用图照样可能有环。

### 下一轮必须回答

1. 包版本、能力契约版本、线上协议版本、持久状态版本，这四种版本是否独立？如何协商？
2. 能力唯一身份是 Rust 类型、字符串、提供者 ID，还是有版本约束的契约？同一能力允许几个提供者？
3. 哪些能力永远只能在进程内共享，哪些允许跨进程？谁声明并验证这一限制？
4. 动态 `ext-agy` 是贡献声明式配置，还是能够向静态 ACP 注册未来可回调的行为？两者的安全和生命周期成本完全不同。
5. 动态插件调用静态插件时，如何传播取消、截止时间、调用身份、结构化故障和结果不确定性？
6. 静态插件依赖动态插件时，能否缓存对方句柄？下次 reload 后该句柄指向谁？

**我的挑战：先拿 `ext-review → ext-git` 做一次双向形态实验。** 同一个能力分别由静态和动态插件实现，消费者无需改业务逻辑。如果做不到，就必须明确承认存在两种能力边界，并定义两者之间的适配层。

---

## Q5 · High：当八个插件同时贡献 Hook、工具和命令时，你凭什么认为 DAG 拓扑顺序就是正确的业务执行顺序？

设有下列插件：

```text
ext-memory       插入 28 KiB 上下文
ext-compliance   插入 8 KiB 必需规则
ext-review       工具调用前要求审批
ext-security     同一工具调用直接拒绝
ext-audit        希望记录所有被拒绝的调用
ext-git          声明工具 git 和命令 /review
ext-review-ui    同样声明 /review
ext-workspace    注册一个名为 read 的工具
```

它们之间可能没有任何依赖关系。

**换一种目录枚举顺序，模型收到的提示词、安全决策、可用工具和用户输入行为会不会改变？**

### 真实代码依据

- **WIP** `hooks/mod.rs:82–128`：HookRegistry 使用 `Vec`，按注册顺序追加，默认提示词总预算为 32 KiB。
- **WIP** `hooks/prepare.rs:31–63`：按顺序消费剩余预算，超限时可选 Hook 跳过，必选 Hook 直接失败。上例中 memory 先执行就可能挤掉 compliance。
- **WIP** `hooks/prepare.rs:87–123`：native 提示片段绑定到 Turn，在已提交的自动压缩后才刷新，还要维护真实历史索引。
- **WIP** `acp/runner.rs:81–118`：ACP 先协商对端是否支持追加系统提示词；不支持时整个 Hook 路径跳过，即使其中有 required Hook。
- **WIP** `hooks/gate.rs:38–84`：Deny 短路、异常拒绝、审批合并并提升风险等级。排在拒绝者之后的 Hook 无法看到该次调用。
- `crates/host-runtime/src/tools/set.rs:33–40,111–115`：工具重名和绑定 schema 不匹配已有明确错误。
- `runtime_resources/approval.rs:42–58,108–125`：内置 `read`、`agent` 享有特定分类，需要识别真实内置实现。
- TUI `src/app/commands.rs:397–425` 和 `src/app/templates.rs:232–240`：当前允许模板与内置命令同名，但普通命令列表与模板专用列表采用不同展示规则。

### 下一轮必须回答

- 依赖启动顺序、Hook 执行顺序、展示顺序是否分离？并列贡献是否有确定性规则？
- 必需提示词预算如何保证？能力不支持与回调执行失败分别是什么语义？
- 安全 Hook 的拒绝可以短路，审计 Hook 如何获得最终判决？允许审计故障阻止执行吗？
- 工具的内部唯一身份与模型看到的短名称是否分开？如何阻止插件借用内置工具名取得内置权限分类？
- 两个插件注册同名命令、模板、UI contribution ID，究竟拒绝整个候选、隔离贡献，还是要求显式选择？
- 故障如何定位到插件、版本、贡献点、调用范围和具体阶段，同时避免记录敏感参数？

**验收攻击：** 随机打乱插件发现顺序，要求最终能力目录、实际模型提示词、安全判决和命令解析保持一致。若故意允许顺序改变行为，必须能从显式配置解释变化。

---

## Q6 · Blocker：你只有逆拓扑 shutdown，谁来管理跨代引用、在途调用、回调反转和正在关闭的子进程？

考虑这个真实可构造的时序：

```text
T0  ext-acp(G1) 持有 ext-agy(G1) 注册的适配器回调
T1  Turn A 正在等待这个动态适配器的结果
T2  /reload 准备 G2，移除了 ext-agy
T3  新 Turn B 已经开始使用 G2
T4  G1 的子进程仍在等待一次 Host 工具审批
T5  用户发起 Host shutdown
```

**请给出无死锁、无悬垂引用、无越代调用、无提前释放数据根的完整时序。只说“Arc + 逆拓扑”不算回答。**

### 真实代码依据

- `runtime_resources/builder.rs:23–32,71–73`：同一个 builder 跨 reload 共享协作 ScopeManager、WorkspaceBindings、ExternalAgents、团队尾部和 Session 前缀缓存。
- `configuration.rs:156–163,267–278,331–360`：资源发布使用快照；已受理的压缩保留所选快照，提示词刷新等操作会重新读取快照。
- `runtime_resources/production_concurrency_tests.rs:290–313`：已有生产资源并发测试保护正在执行的 Turn 跨 reload 保留原绑定。
- **WIP** `configuration.rs:101–104`、`host.rs:118–122`：Hooks 是 Host 整个生命周期的绑定，当前没有随配置 reload 更换。
- `acp/session_pool.rs:70–109`：`close_session()` 先从 map 移除 slot，再 spawn 异步关闭；`shutdown_all()` 只能 drain 届时还在 map 中的 slot。仅遍历注册表不足以证明此前移出的清理任务已经完成。
- **WIP** `host/shutdown.rs:208–234`：已有子所有者资源释放、usage 收尾、观察者移除、资源 shutdown、配置退休、存储释放、最后进入 `Stopped` 的顺序。

### 下一轮必须回答

1. **区分寿命。** 哪些资源属于 Host、配置代、Session、Turn、单次调用？共享进程池属于哪一层？
2. **区分图。** 包依赖图、注册贡献图、运行调用图、资源持有图，哪一个决定关闭顺序？
3. **区分停止阶段。** 停止新入站、停止新绑定、取消在途操作、等待清理、回收进程、卸载注册，各阶段允许哪些调用？
4. **确定 reload 原子性。** 如果 G2 已启动两个子进程，第三个初始化失败，如何回收 G2、保留完整 G1，并避免两个定时服务同时触发业务？
5. **确定跨代一致性。** G1 Turn 在自动压缩后允许读取 G2 的哪些提示词、Hook 和工具？不能把原有前缀刷新规则与动态插件切换混为一谈。
6. **证明真正停机。** 谁拥有已经从注册表移除但尚未完成的后台任务？超时后是失败、强制终止还是继续阻塞？何时可以诚实地发布 `Stopped`？

**最尖锐的问题：你是否愿意限制第一阶段的热重载范围？** 如果无法证明动态依赖的安全退休，就应该明确哪些变更必须重启，不能先承诺所有东西都 `/reload`。

---

## Q7 · Blocker：`extension.call` 加 `ServicePrincipal` 会不会成为绕过 operator、TurnCapability 和工具审批的第二套万能执行入口？

假设：

```text
外部 IM 消息
  → ext-im（仅获准向指定 Session 投递消息）
  → ext-review（能够读取工作区）
  → ext-git（拥有修改仓库的能力）
  → Host 文件工具 / 子进程
```

IM 的原始调用者没有文件写权限，但 `ext-git` 自己有。

**最后的写操作由谁授权？为什么允许，或者为什么拒绝？如果这个调用来自只读 WSS 客户端、后台定时器或已经取消的 Turn，结果是否不同？**

### 真实代码依据

- `control/caller.rs:6–35`：`CallerContext` 从可信连接或内部授权创建，不能从业务 JSON 反序列化。
- `control/mod.rs:292–349`：连接有效性、operator 写权限、业务受理和 Host shutdown 有明确的共同线性化边界。
- `turn_binding.rs:73–135,155–167`：TurnCapability 在候选激活时生效，通过租约过期撤销；内部操作重新检查活动授权。
- `runtime_resources/approval.rs:145–167`：现有工具策略包含工具名称、真实声明、调用参数和用户审批模式的判断。
- **WIP** `acp/mcp/tools.rs:371–428`：MCP 调用经过实际启用工具和调用参数检查、Hook Gate，审批要求精确匹配 ACP 工具名与参数，然后直接调用 `tool.execute()`。
- **WIP** `hooks/mod.rs:56–61`：`BeforeToolcall` 明确限于 `HostExecutedTools`，并未声称覆盖外部执行器内部完成的全部工具。

最后两点格外重要：**现有 native 和 ACP/MCP 并没有天然共享一条完全相同的工具授权执行路径。** 你的设计必须先解决这一差异，才能宣称执行一律由 Host Gate 保护。

### 下一轮必须回答

- 插件依赖关系是否隐含权限？如果不隐含，谁签发调用授权，授权如何限制目标、操作、工作区、Session、有效期限？
- A 调 B 时，是否默认只能在原始调用者权限、A 获授权限、B 可提供操作的交集内执行？哪些业务允许明确委托额外权限？
- 授权被撤销后，已经排队但尚未执行的调用怎么办？已经受理的工作又如何保持现有生命周期保证？
- `extension.call` 怎样在实际分派前确定读写性质？能否只靠插件自行声明 `readonly=true`？
- 后台服务如何获得独立、受限、可撤销且可审计的身份，又不占用人工 operator、不伪造 `MessageSource::User`？
- 当两个插件直接交换 `Arc<dyn GitService>`，Host 还有机会执行权限检查吗？
- 对拥有本机 OS 权限的 Rust 插件或普通子进程，Host API 权限究竟能保证什么？哪些保证只有额外隔离才能成立？

**我要求一张调用授权矩阵，覆盖外部只读连接、operator、Turn、后台服务、插件嵌套调用、失效授权。** 没有这一张表，`Capability` 这个词同时承担“接口存在”和“安全授权”两种相互独立的含义，会直接埋下混淆代理人问题。

---

## Q8 · High：你承诺的是“可组合的 TUI 扩展”，还是只有一个可以打开 JSON 列表的插件浏览器？

给你一个具体产品验收需求：

- `ext-quota` 为纯 native Provider 提供配额，且没有任何 external Agent。
- `ext-review` 提供带筛选、选中、详情与操作的常驻侧栏。
- `ext-git` 提供结构化工具卡片，实时执行和三个月后的冷历史都能显示。
- `ext-memory` 提供一个非敏感布尔配置和一个敏感凭据引用。
- 四个插件同时启用，用户切换 Session、执行 `/reload`，之后卸载 `ext-git`。

**请指出整个过程中 TUI 是否需要为每个插件增加一个 Rust 枚举分支。如果需要，你所谓的 L1 到底扩展了什么？**

### 真实代码依据

- `src/app/usage/query.rs:442–481`：目前由 `has_external_agents()` 决定是否查询配额，且使用异步 generation 防止过期回复覆盖当前结果。
- `src/ui/views/usage/overall.rs:141–223`：配额展示有固定的 `EXTERNAL AGENT QUOTA` 结构，以及 Loading、错误、Unavailable 和实际 profile 状态。
- `src/app/overlay/sidebar.rs:245–283`：Sidebar 是封闭的 `Sessions | Tasks`，还承担 scope、焦点、命中区域和详情状态。
- `src/transcript/tool_call/mod.rs:21–81,89–115`：工具卡片有实时与历史两类身份，执行状态、错误、输出、截断、展开和 Agent 特殊投影彼此独立。
- `src/app/commands.rs:19,229–257,397–425`：命令解析、模板展开、未知命令提示和补全已有真实交互契约。
- `src/config/settings.rs:1,43–81`：TUI 偏好与 Host 执行配置分属不同所有者，敏感配置还存在来源与解析值的区别。
- TUI `docs/rules.md` §2–3：纯渲染、空闲无周期轮询、失败与缺失区分、保留过期回复保护、禁止自动重发用户输入。

### 下一轮必须回答

请至少分别定义这些参与方式：

| 贡献类型 | 需要解释的契约 |
|---|---|
| 配额/状态 | 能力发现、适用对象、异步刷新、失败与缺失、计量单位和时间范围 |
| 命令/模板 | 本地命令与远端命令冲突、补全、展开、执行与用户发送的区别 |
| 侧栏/详情 | 插入位置、焦点、键鼠、分页、选择、动作和卸载处理 |
| 工具卡片 | 实时与历史统一投影、版本、插件缺失后的可读性、不可覆盖的真实执行状态 |
| 配置 | 配置所有者、schema、脱敏、验证、修改权限和生效时机 |

然后明确回答：

1. L1 是固定位置的受限声明式贡献，还是插件可以任意组合终端控件？
2. 插件的 UI 动作能否直接提交业务操作？如何重新验证权限和目标？
3. 回复的有效性需要哪些身份：Host incarnation、Session、插件版本、注册代、视图实例、请求 generation？哪些真正有消费者？
4. 插件卸载之后，历史工具卡片能否离线读取？历史不应依赖把旧插件重新装回来。
5. TUI 不能理解的新贡献类型怎么办？如何保留基础事实、拒绝不支持的操作并暴露原因？

**如果 L1 只打算支持 List/Detail，请直接缩小承诺。** 当你已经承诺侧栏、工具卡片、配置表单与配额，就必须定义不同展示位置的适配边界。无需引入完整前端运行时，但不能假设一个 `L1View` 枚举能覆盖全部交互语义。

---

# Round 1 的结论：先证明四条边界，再争论六个插槽够不够

我目前不接受“六个最小正交插槽”这一结论，因为它混合了四个不同维度：

| 维度 | 需要解决的问题 |
|---|---|
| 内核所有权 | 谁拥有受理、执行、事实提交、恢复、撤销与最终关闭？ |
| 业务扩展点 | 执行器、工具、提示词、Hook、记忆和配额分别贡献什么？ |
| 组合与运行机制 | 如何发现、依赖、绑定、跨进程调用、升级、退休和隔离？ |
| 客户端参与 | 如何发现能力、投影事实、发起操作和处理失效？ |

尤其是 `ExtensionService`、`Capability & RPC / UI`、`Ingress / ServicePrincipal`，分别混入了生命周期基础设施、跨边界通信、展示协议和权限模型。把它们并列为三个业务插件插槽，很容易使所有扩展最终都需要实现某种万能 Service。

**Round 2 我要求你优先交出五件可以被反例检验的设计产物：**

1. **所有权矩阵**：Host 永久拥有的职责、可替换的实现、可追加的贡献，以及明确禁止插件接管的权力。
2. **执行与持久化契约**：用 native、ACP、无模型步骤的异步任务三种后端逐一验证，包含 fork、压缩、恢复与插件缺失。
3. **跨形态组合契约**：静态消费静态、静态消费动态、动态消费静态、动态消费动态四种组合的能力身份、版本与限制。
4. **生命周期与授权时序**：围绕 `/reload + 在途调用 + 人工审批 + shutdown` 的竞争案例，画出调用图、引用关系、授权衰减与退休屏障。
5. **L1 客户端贡献矩阵**：拿上述四个插件真实走一遍发现、展示、操作、失效、卸载和冷历史读取。

我的核心判断是：**MiniCore 最值得保留的资产，正是现有的所有权、提交屏障和诚实状态模型。插件化的成功标准应当是新增业务插件不需要持续修改这些机制，同时任何插件都无法破坏它们。**

本轮严格只读，依据两仓库源码、规范、现有测试代码及 WIP 提交差异审查；未切换分支、未修改文件、未运行构建或测试。以上竞争场景是对拟议架构的设计反例，未声称已在当前版本中复现故障。

---

## Round 2：五件修订产物 vs. 九道深层反例拷问（Q9–Q17）

### 主架构师（Round 2 修订与五件设计产物）

接受 Round 1 核心批评（放弃“六插槽平铺”、收回“Native 强并入 `TurnExecutor`”与“`TypeId/Any` 一统静动态能力”），提交五件修订产物接受第二轮拷问：
1. **产物 1（四面分离与所有权矩阵）**：拆成 Plane A 内核所有权 / Plane B 业务扩展点 / Plane C 组合与生命周期 / Plane D 安全授权；事实源分 L1 权威提交（Host 独占）、L2 可重建投影（游标补读）、L3 尽力观察（`ObserveHook`）。
2. **产物 2（执行与持久化契约）**：保留 Native 一等循环，外部后端走 `ExternalTurnDriver`；驱动不直接宣布终态，由 `finish_turn()` 锁内统一认领；状态拆为内核可见信封（含 `ClearAndReset` fork 策略）+ 驱动私有槽。
3. **产物 3（跨形态组合与冲突治理）**：四维版本独立，能力以 `contract_id@major` 标识，拆为 `InProcessOnly` 原生契约与 `Protocol Service Contract`（经 `ContractRouter` 路由，静态→动态持无状态 `ContractHandle` 按当前活跃代解析）；三序分离（DAG/Hook/UI），Prompt 两段预算（`required` 先扣、`optional` 后消费），`ToolcallDecided` 审计事件，内置工具名按 `ToolId` 保护。
4. **产物 4（生命周期与授权衰减）**：收窄 `/reload` 到配置/声明/纯动态叶节点，设五级寿命（Turn 冻结 G1 快照），停机走 `ShutdownTracker` + 逆序排空；拆分 `Contract` 与 `Authority`，跨插件单调交集衰减 `Origin ∩ A ∩ B`，`extension.query` 与 `extension.invoke` 静态拆分，ACP/MCP 绑定 `(TurnId + toolCallId + name + args)` 一次性预裁决令牌。
5. **产物 5（L1 五槽位客户端矩阵）**：Quota / Command / Panel（`List/Detail`） / Tool Card（拟将 `ToolPresentation` 随 `ToolResultHistory` 落盘） / Extension Config（`"$ENV_VAR"`）。

---

### Reviewer（Round 2 原始拷问）

# Round 2：你的方案已经有架构骨架，但还有九处必须拆掉重做的接缝

这轮我接受三个核心修订：

- 保留 Native 独立执行循环，统一 Turn 外壳与结算边界。
- 区分进程内原生契约和跨进程协议契约，区分 `Contract` 与 `Authority`。
- 将前端扩展限制为受控的声明式贡献，明确收缩热重载范围。

但我暂时不会给架构放行。**目前最危险的问题已经从“抽象得太粗”变成了“各个局部抽象单独看都合理，组合起来却相互矛盾”。**

尤其是代次绑定、输入来源、审批关联、历史恢复这四条链路。

以下 Host 路径默认相对于 `crates/host-core/src/`。Phase 1b 仍单独引用 `4d5ddac`。

---

## Q9 · Blocker：你同时承诺了“每次调用解析当前活跃代”和“Turn 永远冻结 G1”，到底哪一句成立？

你的产物 3：

> 静态 → 动态仅允许持有无状态 ContractHandle，每次调用按当前活跃代次解析。

你的产物 4：

> Turn 全生命周期含自动压缩冻结绑定创建时的 G1 快照，绝不中途混读 G2 动态插件。

现在构造一个极普通的场景：

```text
G1:
  ext-review(静态)
    └─ ext-git(动态，v1.2，工作区 A，策略 P1)

Turn A 已绑定 G1 并通过一次工具审批

/reload → G2:
  ext-git(动态，v1.3，工作区 B，策略 P2)

Turn A 再次调用 ext-review
  → ContractHandle.call("git.diff")
  → 当前活跃代 G2
```

**同一个 Turn 已经跨代了。即使 API 完全兼容，实际执行对象、工作目录、数据范围、权限和进程都可能发生变化。**

### 真实代码依据

- `session/runner/mod.rs:289–335`：先准备绑定候选，再在锁内复核 Session 配置版本，最后认领输入并激活。
- `configuration.rs:267–278`：已经受理的压缩明确保留所选发布快照。
- `configuration.rs:331–340`：`refresh_turn_prompt()` 会重新读取当前发布。
- `session/compactor/prompt.rs:421–445`：自动压缩成功后读取最新 Session 配置，刷新提示词，同时沿用现有 execution、工具规格、模型描述等。
- `runtime_resources/builder.rs:23–32`：多个 Session 级、Host 级资源已经跨代共享。

这里还存在第二个矛盾：你冻结整个 `ConfigGeneration`，将改变目前压缩后刷新提示词的既有语义。

### 下一轮必须回答

我要求区分三种不同的东西：

| 对象 | 生命周期与生效语义 |
|---|---|
| Host 静态能力与共享服务 | 可跨代共享，不能因 G1 退休误关 G2 资源 |
| Turn 执行绑定 | 固定执行器、工具实现、派生依赖、调用授权及其实际提供者 |
| 可刷新提示词/目录内容 | 按既有压缩生效规则刷新，不能偷偷置换执行能力 |

`ContractHandle` 可以无状态，但调用时必须明确从哪里取得解析上下文：

```text
Turn 内调用      → 已绑定的解析上下文
独立 UI 查询     → 本次请求创建时捕获的解析上下文
后台服务调用     → 服务自身有效生命周期中的解析上下文
```

还要回答一个更难的问题：**安全撤销与执行快照冻结，谁优先？** 已绑定的 G1 工具不应该突然换成 G2 工具，但管理员紧急撤销其权限时，也不能因为快照冻结而继续接受新副作用。

另外，你的“五级寿命”不是严格的父子关系。Session 可以横跨几十个 ConfigGeneration；一个共享池也可以被几代配置共同引用。请改成资源所有权与引用关系图。

---

## Q10 · Blocker：你的权限衰减公式，在真正进入 Session 的那一刻就可能失效

你给出的公式：

```text
Effective = OriginAuthority ∩ PluginA_Grant ∩ PluginB_AllowedOps
```

对于一次同步调用链，它是合理的起点。

但 MiniCore 最重要的执行模式恰恰是**异步输入入队、批量认领、模型自主决策、多步执行、跨 Turn 协作**。

请看：

```text
T0 用户在 Session S 中发起具有写权限的任务
T1 ext-im 向同一 Session 投递一个只读权限的 steering
T2 模型同时读到两条输入
T3 模型调用 ext-git.commit
```

**你如何证明这个 commit 是由哪条消息引起的？**

再进一步：

```text
T4 本轮结束
T5 下一轮用户只输入“继续”
T6 模型根据上一轮 IM 内容调用写工具
```

你还能从哪里找到那条 IM 消息的 OriginAuthority？

### 真实代码依据

- `session/input.rs:369–391`：`take_batch()` 同时认领 user 与 agent 的 next-step 消息，还可能再取一条 user next-turn。
- `session/runner/steering.rs:88–109`：即使最终完成检查要求有用户 steering，实际批次仍通过 `take_batch()` 取得。
- `session/runner/external_agent.rs:327–353`：不同来源的消息最终会被格式化、拼接为外部 Agent 的输入文本。
- `turn_binding.rs:18–53`：当前 `TurnSource` 记录 Host、incarnation、Session 和 Turn 身份，没有逐条输入的授权还原机制。
- `crates/host-protocol/src/message.rs:159–178`：已有明确契约，持久化消息来源仅表示历史归属，反序列化后不会获得活动授权。

### 我要求你修订一个根本概念

**允许某个服务向高权限 Agent 投递文本，本身就可能是一项高权限委托。** 权限交集无法自动解决非同步调用链中由文本影响模型决策的问题。

请正面选择并解释：

1. `ServicePrincipal` 获准发送消息时，是否意味着用户已授权该服务触发目标 Session 原本拥有的执行能力？
2. 如果不意味着，怎样保证长期记忆、历史上下文、steering 和跨 Turn 输入不会间接恢复高权限？
3. 如果使用受限 Session、专用 Agent 或明确的执行权限上限，限制在哪里创建、由谁维护、如何传递给子委派？
4. 外部服务能否产生 `MessageSource::Service`？它归入当前哪条队列？能否作为人工用户回答审批？

我倾向于：**入站投递权限、接受自动化任务的目标、目标执行权限上限是三个独立授权。** 第一阶段甚至可以完全不开放任意现有 Session 的自动化 steering，直到这些语义经得起反例。

---

## Q11 · Blocker：`TurnExtensionBridge` 的一次性审批令牌，究竟绑定到了真实执行，还是只绑定到了一个猜测出来的 ACP 事件？

你提出：

```text
(TurnId + toolCallId + name + args)
```

这里有一个关键前提尚未成立：**ACP 的 `toolCallId` 和 MCP 实际 `tools/call` 请求之间，是否天然存在可验证的一一对应关系？**

现有代码给出的答案并没有这么乐观。

### 真实代码依据

**WIP** `acp/mcp/tools.rs:35–131`：

- ACP 事件登记 `toolCallId + tool_name + arguments`。
- MCP 执行通过名称与参数寻找匹配项。
- 精确匹配本质上是对待处理队列执行 `.position(...)`。
- 等待超时后可以形成 fallback ID。
- 在有 Gate 时禁止退化为仅凭工具名匹配。

问题发生在两次**完全相同的并发调用**：

```text
ACP:
  call_id=A   git.commit相同参数
  call_id=B   git.commit相同参数

MCP:
  请求 X 先到
  请求 Y 后到

实际对应关系：
  X 对应 B
  Y 对应 A
```

名称和参数相同，队列顺序不能证明真实身份。若 A 被批准、B 被取消，错误关联将影响审批消费、取消和结果归属。

另有三条真实边界：

- **WIP** `acp/permissions.rs:154–223`：ACP 自身有独立的 permission 请求流程。
- **WIP** `acp/mcp/tools.rs:384–428`：MCP Gate 通过后直接进入工具执行。
- `session/runner/interaction.rs:32–50`：一个 Turn 同时只能有一个 pending interaction；第二个并发审批现在可能成为内部错误。

再看 `acp/projector.rs:278–326`：工具结算同时接受 MiniCore 实际执行结果和外部协议上报结果。一个是本机执行事实，一个是对端描述，其信任级别不同。

### 下一轮必须回答

1. Host 执行的工具与仅由外部 Agent 执行、供 Host 观察的工具，是否采用不同的事实提交接口？
2. 如果协议没有真实共享的调用标识，怎样避免把展示关联当作执行授权的依据？
3. 当 ACP 权限请求缺失、迟到、重复、取消，或与实际 MCP 调用参数不一致时，哪个入口拥有最终审批？
4. 同一 Turn 多次工具并发要求审批时，如何排队、串行或拒绝？如何避免靠内部异常结算？
5. `ToolcallDecided` 分别如何表达策略拒绝、用户拒绝、用户取消、Gate 故障、授权失效和真实执行结果？

我反对预设“一次性令牌可以贯穿整个链路”。**只有证明关联身份等价之后，才有资格跨入口复用审批；否则审批应由最终发生副作用的可信执行边界持有。**

验收必须包含：同名同参并发、请求乱序、首个取消、第二个批准、重复请求和迟到结果。单纯的参数 mismatch 测试远远不够。

---

## Q12 · Blocker：你说 `finish_turn()` 原子竞争最后一次 steering，但驱动都已经返回了，谁继续执行被认领的输入？

这是一个非常具体的状态机漏洞。

```text
驱动收到远端完成
    ↓
驱动关闭 stdin / 解除会话 Correlator
    ↓
run_turn() 返回 Completed 提议
    ↓
恰好收到新 steering
    ↓
finish_turn() 在锁内发现 pending steering
    ↓
？
```

**如果此时 Host 认领 steering，谁去执行它？如果不认领，你宣称的最后一次原子竞争到底保证了什么？**

### 真实代码依据

- `session/runner/native.rs:202–225`：native 可以在同一状态锁内决定继续循环或认领完成，原因是调用点仍保留完整可继续执行的模型循环。
- `session/runner/external_agent.rs:402–423`：external runner 返回后，先取消并等待 steering watcher，再把返回结果交给上层。
- `session/runner/tool_cleanup.rs:133–166`：`finish_turn()` 先调用 `claim_turn()`，再开始保存和清理，没有重新进入执行器的路径。
- `session/runner/mod.rs:59–86`：真正不可逆的状态转换在 `ActiveTurn::claim_terminal()`，它让授权过期、取消 token 并进入 Finalizing。

因此，你的修订中“唯一 `finish_turn` 终态认领”还不够准确：**唯一的是 Session 所有的终态认领规则；实际认领可以早于最终清理函数，并且 native 本来就这么做。**

还有一个隐藏死角：

- `session/runner/external_agent.rs:53–104,139–143`：sink 接受工具事实和历史提交。
- `session/transcript/append.rs:42–103`：目前检查 active Turn、loop ID 和历史项类型，然后逐项追加。这适用于可信内部驱动，却不足以直接充当任意插件事实提交接口。

例如，插件发送一个批次：

```text
第一条 Assistant：合法
第二条 ToolResult：关联不存在
第三条 Assistant：错误 loop_id
```

如果插件接口复用逐项提交机制，必须定义错误前已经接受的记录如何结算，不能随意假设整个批次原子拒绝。

### 我要求明确两个不同的结束点

- **是否还接受当前 Turn 的新输入**：必须由仍然存活、仍可继续执行的驱动与 Host 协商。
- **当前 Turn 的结果保存与清理**：由 Host 独占，禁止新调用，但仍可能需要接收已经开始的工作的真实结算结果。

对于不支持 steering 的驱动，允许 next-step 留给后续 Turn，但必须明确队列和回执的实际语义。对于支持 steering 的驱动，必须提供完成前握手，或者明确其最后可受理点。

同时，`DriverSink` 不能只检查 `turn_id`，还要区分新副作用申请、在途结果结算、历史提交、迟到观察和结束后废弃回调。

---

## Q13 · High：你的“远端重播种”和“未确认压缩恢复”实际上还没有实现机制

### 反例 A：清空远端引用绝不等于重新播种

`agent/fork.rs:104–132` 确实清空了：

```rust
external_session: None,
external_context: None,
```

但 `session/runner/native.rs:35–39` 和 `session/runner/external_agent.rs:402–413` 表明，当前 external runner 得到的主要输入是本次新批次形成的 `prompt_text` 和可选 `resume_session_id`。

**没有通用的历史路线重新播种契约。**

假设用户复制第十轮的 Session，看到完整历史，在子 Session 输入：

> 继续你刚才的修改。

远端得到的是一个全新 Session 和这句话。它并不知道十轮历史。

因此必须拆开：

| 能力 | 实际含义 |
|---|---|
| CopyTranscript | 复制可读历史 |
| FreshRemote | 创建独立但空白的远端上下文 |
| SeedFromHistory | 按后端支持方式重新建立上下文 |
| CloneRemoteCheckpoint | 从已验证的远端指定检查点创建独立分支 |

后两种能力不能由 `ClearAndReset` 自动推出。选择 `FreshRemote` 时，前端必须诚实展示“已复制历史，远端上下文从新会话开始”。

### 反例 B：远端已经压缩，本机在记录事实前崩溃

`session/compactor/external.rs:50–58,93–104,146–156` 的顺序是：

```text
调用远端压缩
→ 得到结果
→ 构造 ExternalCompaction 记录
→ 本地提交
```

如果远端已经完成压缩，但 Host 在取得结果之前崩溃，本机既没有新记录，也不一定有任何能够证明本次操作曾经发生的持久状态。

**重启后，Host 如何凭空知道自己应当进入你定义的“持久化阻塞/显式恢复态”？**

你需要区分：

- 在当前运行实例内已知远端成功、本机保存失败。
- 当前运行实例内远端结果不确定。
- 非受控崩溃后没有可恢复证据。
- 远端能够提供权威状态核对。
- 远端完全不支持操作身份或状态核对。

不必为了完美覆盖所有情形，立即建设跨系统事务日志。可以收缩承诺，例如对无法证明当前有效性的 occupancy 在恢复后报告 `Unknown`，明确远端状态不可核对时的执行限制。

此外，信封中已有 `remote_binding.revision`，但 `context_report` 只绑定 `remote_id + model`。同一远端 ID 在压缩或恢复后发生上下文变化时，旧报告仍可能通过这两项检查。若 revision 确有消费者，应将报告与对应绑定版本关联；否则不要存一个不能防止真实竞态的 revision。

### 反例 C：插件卸载后能否打开 Host？

`crates/host-protocol/src/config/mod.rs:337–354,362–392` 仍持有封闭的 `AgentSource` 和具体 `ExternalAgentConfig`，`host/configuration_directory.rs:119–156` 要加载持久 Agent 并应用文件声明。

你还没解释：插件卸载时，如何让 Host 读取、构造这些 Agent，而不要求插件存在？

请区分：

- 配置与持久数据结构是否合法。
- 当前是否存在可用驱动。
- 当前插件是否能理解私有配置、状态。
- 这一 Session 是否具备执行资格。

必须能够在**没有装载插件执行代码**的情况下完成基础读取。否则“已卸载仍可读”只停留在矩阵中。

---

## Q14 · High：你把 L2 定义为“从已提交历史补读”，可是现有 `history.read` 并没有提供这个契约

这是本轮我最希望你补进报告的一个真实工程问题，因为它不仅涉及未来插件，还直接影响记忆、分析、观测和外置 Orchestrator 的设计。

### 真实代码依据

`session/transcript/read.rs:27–37,174–187`：

- 内存中有记录时直接读取 retained history。
- 分页对象是 `tree.route()`。
- 返回内容经过 `saved::route_record()` 投影。

`session/transcript/read.rs:210–249`：

- 翻页游标绑定路线 generation。
- 路线变化后旧游标失效。
- 游标还有运行实例身份。

`session/transcript/append.rs:108–120`：

- History 进入内存后先产生观察。
- 随后才执行后端 flush。

真正与持久确认有关的读取方式已经在内部存在：

`session/transcript/mod.rs:307–321,408–432`：

- 限定 `flushed_position` 之前的真实记录。
- 结合 `inherited_len` 排除复制的历史前缀。
- 使用原始历史位置维护 Usage 补读。

这和面向用户的当前路线历史存在本质区别。

### 反例

```text
日志物理顺序：
A → B → C → TreeSelected(A) → D

当前显示路线：
A → D
```

`ext-memory` 可能只需要当前路线；`ext-billing` 必须计入 B、C 对应的真实发生过的模型使用；`ext-audit` 可能需要知道分支选择本身发生过。

再执行 fork，复制历史中的 TurnId 和展示内容很可能与原会话相同。单独依靠 `turn_id / history_position` 去重，既无法区分继承与新执行，也不保证不同消费者得到正确语义。

### 下一轮必须回答

- 记忆、计费、诊断、Orchestrator，分别消费当前路线、原始已确认记录、聚合用量还是实时事件？
- 哪些查询必须有跨重启稳定的提交位置？
- memory Session、删除 Session、历史被清理、插件长期离线时，如何表达不可恢复的缺口？
- 当插件对外产生副作用之后才写游标，崩溃后重读，如何避免重复业务动作？仅幂等读取不能自动保证外部操作仅执行一次。

我不建议立即引入一套通用事件溯源总线。**先有一个真实消费者，再把已有的 confirmed-record 读取原语收窄并正式对外提供。** 计量优先复用 UsageLedger，不能再从展示历史重复计算。

同样，请暂缓你的“原子读/追加字节存储驱动”。`backend.rs:36–73,270–303` 已经存在 `HistoryBackend`，并且必须处理 `can_retry_append`、不确定写入、前缀核对、冷读取、释放等约束。只提供 `read + append` 的 SPI 并不足以替代这些职责。

---

## Q15 · High：`ToolPresentation` 直接进入 `ToolResultHistory`，是给 UI 扩展，还是永久扩大模型历史与存储契约？

这一点我明确建议你撤回当前方案，至少不要把它作为 L1 的前置条件。

### 真实代码依据

- `crates/host-runtime/src/history.rs:12–20,57–66`：`ToolResultHistory` 是原生模型上下文记录，包含调用身份、outcome 和真实 ToolOutput。
- `crates/host-runtime/src/prompt.rs:144–152`：模型请求从该记录投影真实工具输出。
- `storage/records.rs:394–429`：`HistoryRecord` 通过 `runtime_item()` 克隆 Runtime 项，还拥有仅供 Host 消费的 delegations、usage 等附加事实。
- `observation.rs:119–130,152–157`：实时工具展示通过 `ToolResultData`。
- `types.rs:245–249`：历史工具结果也投影到 `ToolResultData`。
- TUI `src/app/control/events.rs:374` 和 `src/transcript/history/records.rs:97`：实时与历史最终都调用 `call.apply_result(result)`。
- TUI `src/transcript/tool_call/parse.rs:147`：现有工具内容解析已经消费真实结果正文。

你已经有一个天然的实时与历史统一投影入口，无须先扩张 Runtime 模型历史。

### 第一重问题：Schema 迁移

当前 `storage/records.rs:21`：

```rust
pub const HISTORY_SCHEMA_VERSION: u32 = 3;
```

`storage/journal/read.rs:127–136` 严格要求当前版本。直接改成 v4 会导致现有 v3 历史无法按当前读取路径打开。

但保持 v3 并追加可选字段同样需要审查：

`storage/strict_json.rs:64–93` 会对解码后的再编码结果执行内容保留检查。新实现可以读取缺失可选字段的旧记录；旧实现读取带新字段的记录时，即使某个嵌套 DTO 默认忽略未知字段，保留检查也会发现字段丢失并拒绝。

所以：

**新增可选字段可能保持新读旧能力，却不天然保证旧读新。** 不要让报告笼统承诺“无需迁移、完全兼容”。

### 第二重问题：长期膨胀

假设：

```text
每个工具结果额外保存 2 KiB 展示内容
每天 1,000 次工具调用
持续 365 天
```

仅这一份额外展示层就增加约 **713 MiB/年**，尚未考虑 JSON 编码额外空间、fork 历史复制、Runtime 项克隆、列表投影与冷历史读取开销。

注意这只是示例量级计算，没有进行本地性能实测。

### 第三重问题：谁定义“净化”？

假设插件返回：

```text
真实工具结果：操作失败
展示标题：✅ 修改成功
展示正文：包含本不应展示的原始内容
```

即使真正 outcome 不能被覆盖，插件仍可制造误导性展示或使原本无需保存的数据永久进入历史。

### 我建议的最小方案

按照以下优先级做：

1. **通用工具卡片**：永远依据可信调用身份、真实 outcome、原始允许展示的结果生成，卸载插件后仍可读取。
2. **优先复用结构化结果事实**：工具本身已有结构化输出且客户端确实需要时，在 `ToolResultData` 投影层提供有限的通用字段或展示提示。
3. **确有不可重建的展示事实时**：再评估在 Host 的历史信封增加有界、版本化、非执行性的可选附加事实，类似现有 `delegations`，避免影响 Runtime 模型上下文。
4. **绝不持久化执行动作、命令跳转、插件句柄、任意终端控制序列或整份客户端布局。**

我要求你把产品承诺从“插件卸载后完整复现专属卡片”收敛为：

> 插件卸载或客户端不认识扩展时，调用事实、执行状态与可读结果仍完整可用；增强展示允许降级。

只有用户明确需要离线保持专属语义、并且这些事实无法从原始输出安全重建时，才支付新的持久化成本。

---

## Q16 · High：你的 `/reload` 与 shutdown 时序仍然违反现有 graceful 语义

你说：

> 封新入站与新 Turn 绑定，等待在途 Turn/审批/观察回调退出（有界超时）。

这在 Force 场景里有部分合理性。但应用于 graceful 会直接造成死锁。

### 反例

```text
T0 Session 正在执行 Turn A
T1 用户已成功提交 FollowUp，进入 next-turn 队列
T2 Host 收到 graceful shutdown
T3 你封闭所有新 Turn 绑定
T4 Turn A 完成
T5 next-turn 队列仍有一个已受理输入
```

Host 现在既不允许新 Turn 开始，也不能丢弃已接受的输入。

### 真实代码依据

- `session/retirement.rs:47–84`：graceful 设置 `host_draining`，只有 force 才设置 `host_stopping`、清队列、取消正在执行的工作。
- `session/retirement.rs:86–113`：`drained = quiescent && !s.inbox.has_any_input()`，明确要求剩余已接受输入得到处理。
- `SPEC.md:2519–2524`：draining 中允许已登记协作结果及必要回复进入原队列，父 Session 可以启动下一 Turn 收尾；暂停或阻塞时不能偷偷恢复或丢弃待办。
- `SPEC.md:430–434`：即使 force 也必须实际完成必要保存、资源清理，旧工作不再可能写入后，才能释放数据根。
- `host/configuration.rs:164–186`：目录 reload 先准备并发布 Host 配置，再逐个应用 Agent 声明，实际存在 Host 发布成功、部分 Agent 失败的结果模型。

### 下一轮必须回答

1. Graceful 封的是新根业务受理，还是包括已有输入、必要协作回复的所有后续绑定？
2. 如果某插件 G1 已退休，但之前接受的输入尚未绑定执行器，它应当使用 G1、G2 还是明确进入资源缺失阻塞？
3. `/reload` 候选失败、Host 已发布后 Agent 更新失败、插件激活失败，三者如何分别报告？哪些回滚是实际上能够做到的？
4. 若 G2 必须独占一个端口，而 G1 仍在提供服务，如何在不双重消费事件的情况下完成切换？若无法做到，是否明确要求重启？
5. 如果 `join` 超时，仍有可能写入数据根的后台线程未退出，仅有“非洁净退出诊断”能否允许发布 `Stopped`？

这里我的立场很明确：

- 尽力观察可以有界放弃。
- 不拥有权威数据写入能力的独立子进程，可以在明确取消、终止、确证回收后结算。
- 未确认的存储写入、仍有权限写入的旧任务、必要清理失败，必须继续阻塞真正的停止屏障。
- 不允许人为超时自动将 graceful 升级成 force。

**请不要为了统一 ExtensionService 的 shutdown 接口，把 Host 原有的 graceful / force 两种语义压缩成一种“有超时的统一释放”。**

---

## Q17 · High：你准备建一个通用 ContractRouter，但首批真实插件究竟有几个需要它？

这是我对你终局蓝图最大的过度设计质疑。

你目前列出的首批能力：

| 场景 | 第一阶段实际所需 |
|---|---|
| `ext-agy → ext-acp` | 编译期 Rust 适配器接口、启动与会话管理、协议投影 |
| `ext-review → ext-git` | 一个明确的 Git 服务接口，或受控工具调用 |
| `ext-superagent → ext-memory` | 一个有读取范围约束的记忆查询接口 |
| 动态工具 | 工具 schema 与调用适配器 |
| 动态 Hook | 明确 Hook 输入、结果、预算、取消与错误规则 |
| 配额 | `QuotaProvider` + 标准结果 |
| UI 侧栏 | 贡献声明 + 数据查询 + 经授权动作 |

**上述场景没有任何一个必然要求第一阶段建成通用的、双向的、可重入的、多代次的插件间 RPC 总线。**

而这一套 Router 最终必然需要回答：

- 多提供者的选择规则、默认提供者与命名。
- `contract_id@major` 相同但兼容特性不同如何绑定。
- 静态 Rust API 的类型身份和契约版本不一致如何拒绝。
- 动态进程取消与迟到响应的处理。
- 重入、递归调用、跨进程阻塞环。
- 各调用者独立的排队和背压。
- 在途请求与 generation 的租约。
- 方法权限的可信来源。
- 超时发生在副作用之前还是之后。
- 跨进程协议适配与资源隔离。

这些问题加起来，已经接近一个独立的插件宿主产品。

### 还有两处具体矛盾

#### 1. `contract_id@major` 并不能唯一标识提供者

假设：

```text
ext-local-memory   提供 minicore.memory@1
ext-vector-memory  提供 minicore.memory@1
ext-team-memory    提供 minicore.memory@1
```

`ext-superagent` 要求 `memory@1`，谁被注入？

三者可能是替代实现、需要聚合的多贡献，或者必须指定实例的独立服务。契约身份只能描述“接口是什么”，无法唯一描述“这次应该找谁”。

#### 2. Host 静态 MethodDescriptor 与免重编新业务方法相冲突

若每个方法都依赖 Host 静态登记才能获得 Query/Command 性质，那么动态插件增加新查询和新操作是否仍需要重编？

如果允许动态插件提供自己的描述，那 Host 如何验证可信权限分类？

需要区分：

- Host 已知的通用操作类别和受限接口。
- 插件自己的方法名称与负载。
- 显式安装授权或可信清单对方法操作范围的批准。
- 能否从方法声明证明自身不会产生 OS 副作用。

### 还有一个与目标直接相关的问题：动态 AGY Profile 到底能替代多少 `ext-agy`？

当前 AGY 适配不仅是 command、args、env：

- `acp/profile.rs:103–109,142–177,239–244`：独立 profile、环境隔离、管理桥接插件。
- `acp/permissions.rs:18–38,98–124`：AGY 工具包装展开、参数规整与产品特有字段处理。
- `acp/projector.rs:278–326`：累计用量、工具波次、实际 MCP 结果与外部观察的关联。
- `acp/quota.rs:127–142,263–272`：独立的配额命令与产品特定结果解析。
- `acp/protocol/mod.rs:470`：还有产品相关的错误提示。

如果 `acp-profile.toml` 最终必须表达这些行为，你会逐渐造出一门新的配置编程语言。若这些行为继续硬编码在 `ext-acp`，就只是把 Host 的产品耦合搬进了协议桥。

**我要求你的下一版明确承认三个层次：**

```text
声明式 ACP Profile
    只覆盖无需新增协议行为的标准适配

静态 ACP Adapter
    覆盖产品特有的认证、启动、参数规范化、事件投影等行为

动态适配程序
    在有真实需求、明确跨进程契约后再开放
```

不要为了让核心案例看起来全程免编译，过早引入任意回调或万能 Router。

---

# 我给出的反方案：把终局蓝图压缩成五个可独立交付的阶段

你上一轮解决了“最终架构应该长什么样”，本轮我要求你证明“每一步都可以独立交付，同时下一步可以被取消”。

## Phase 0：先固定不变量，解决现有执行边界差异

**目标：不引入任何新插件平台，就能改善目前最重要的安全与所有权问题。**

交付：

1. 以 `6c6d867` 为正式基线，独立核对并整合 `4d5ddac` 的 Phase 1b 变更。
2. 抽取 Native 和 Host 执行的 MCP 工具共享的单次策略、Gate 与审批裁决原语。
3. 明确外部观察工具与 Host 真实执行工具的信任等级。
4. 明确 driver 完成、最后 steering、迟到结果和取消的受理点。
5. 修复必要异步清理任务的登记与追踪边界。

**不做：** `ExtensionPackage`、DAG、ContractRouter、动态进程协议、持久化 UI。

验收：原有行为不退化，并通过并发同参工具关联、取消与审批竞争、保存失败、graceful 已受理输入排空等测试。

---

## Phase 1：静态插件最小闭环，先把 AGY 从内核依赖方向上真正移出去

建议先实现一个实际组合根：

```text
Host/TUI production composition
    ├── Native resources
    ├── ACP bridge
    │     └── AGY adapter
    ├── Tool providers
    ├── Lifecycle hooks
    └── Quota providers
```

现有两个真实组合入口：

- Host：`crates/host/src/app/process.rs:43`
- TUI：`src/host.rs:31`

双方都使用 `HostResourceBuilder::builtins()`。

因此要先回答一个非常实际的问题：**正式默认插件集合由谁构造？** 如果 CLI 和 TUI 分别维护注册清单，很快会出现两个不同的 MiniCore。

我的建议：

- 由共同的生产装配层提供默认组合。
- `host-core` 保有领域 SPI 和所有权，不能反向依赖具体 `ext-agy`。
- 首先采用显式 Rust 构造器注入，例如 ACP 接受一个明确的 AGY adapter，review 接受 Git 服务接口。
- 在确有跨 crate 消费者时再抽独立接口 crate；避免先造一个全量 SDK crate。
- 为静态贡献提供确定性注册、冲突检测、来源归因和必要清理。

这阶段可以用非常简单的依赖表达：

```rust
// 仅说明依赖方向，非当前仓库已有 API。
let git = Arc::new(GitService::new(...));
let review = ReviewExtension::new(git.clone());

let acp = Arc::new(AcpBridge::new(...));
let agy = AgyAdapter::new(acp.clone(), ...);
```

**存在明确的静态依赖关系，不代表必须先有运行期 DAG 求解器。** 对编译期 Rust 插件，显式构造和类型检查就能解决相当一部分依赖问题。

验收：增加第二个静态外部驱动或第二个独立工具提供者，不修改 SessionController 的执行判定，不增加新的产品专属 Host 分支。

---

## Phase 2：稳定可发现的贡献目录与 L1，优先解决客户端真实需求

交付顺序：

1. 通用 quota provider 发现与多来源异步查询。
2. 命令/模板发现与文本展开，保留现有发送与不确定发送语义。
3. 通用工具结果投影与基础卡片。
4. 有真实消费者后加入受限 List/Detail 面板与动作。
5. 最后处理经过授权与脱敏的可编辑插件配置。

这里还有个小但实际的修订：你提出的 Panel 回复身份：

```text
host_incarnation + config_gen + view_revision + request_gen
```

缺少真实的目标对象身份。两个 Session 或工作区可以同时拥有相同的 `view_revision`。除非 `request_gen` 的生命周期已严格覆盖所有目标切换，否则必须明确绑定 `SessionRef`、workspace 或具体 contribution scope。

**不做：** 通用 UI DSL、任意脚本渲染、新历史 schema、通用插件间 RPC。

验收：用户列出的四个案例至少各有一个真实消费路径；老客户端与插件卸载状态下保留基础可读性。

---

## Phase 3：动态叶节点插件，先只解决免重编

这一阶段才引入：

- 目录清单和显式安装/启用配置。
- 子进程启动、握手、受限环境、消息边界、故障隔离。
- 一到两个明确业务适配器，例如动态工具和动态配额提供者。
- 委托审批与调用授权绑定。
- 候选预检、发布及退休。

我甚至建议把 Phase 3 再拆一刀：

```text
3a：安装新插件后重启 Host，无需重新编译
3b：允许符合条件的叶节点在 /reload 后热替换
```

这是两个不同的产品承诺，也有完全不同的生命周期成本。

**先做到免重编，再证明无需重启。**

动态工具或 Hook 子进程消费 Host 的既有受限接口，并不自动意味着它可以路由到其他动态插件。

---

## Phase 4：用真实跨进程组合需求拉动 ContractRouter 与自动化服务

满足以下条件才启动相应建设：

| 真实需求 | 才增加的机制 |
|---|---|
| 同一服务已有两种提供者，且需要按配置选择 | 契约标识、提供者选择和版本校验 |
| 用户希望从目录安装存在依赖的多个插件 | manifest 依赖解析、依赖图与启动失败报告 |
| 真实插件需要跨进程消费另一插件服务 | 最小跨进程 ContractRouter |
| 需要定时、IM、监听自动化 | 独立 ServicePrincipal、可信来源、受限目标与运行权限 |
| 需要可恢复的记忆/第三方计量 | 已确认事实增量读取、缺口与去重语义 |
| 有第二种真实存储后端 | 对已有 HistoryBackend 做契约提炼与一致性测试 |
| 受限 L1 无法实现已确认的 UI 需求 | 独立评估 L2 运行时 |

这些能力可以按产品需求改变先后顺序，并非必须一起交付。

---

# Round 3 我要求你交付的最终答卷

现在不需要再增加新的架构面或更多术语。请集中回答以下六项：

1. **一张真实的 crate 依赖图**：谁定义 SPI、谁实现、谁装配，CLI 和 TUI 如何共享默认插件集合，怎样阻止 `host-core → ext-agy` 反向依赖。
2. **一张资源所有权与代次绑定表**：包含 Session 跨代、Turn 固定依赖、提示词刷新、权限即时撤销和 graceful 剩余工作的处理。
3. **三条执行时序**：最后 steering 与完成竞争；两次完全同参的 ACP/MCP 并发审批；G1 在途工作遭遇 G2 reload 和 graceful shutdown。
4. **一份恢复与能力矩阵**：明确复制历史、远端上下文、状态迁移、插件缺失、无法核对的远端副作用，以及不可补读的数据缺口。
5. **一份 L1 持久化最小决策**：为什么必须或不必永久保存 ToolPresentation，当前历史 v3 如何保护，哪些体验允许降级。
6. **一份明确的“不建设清单”**：每个未来抽象由什么实际需求触发，第一阶段明确不做哪些东西。

我的最终反对意见可以归纳为一句话：

> **不要把“未来允许支持某类插件”错误地转化成“今天必须先建设一个能运行所有类型插件的平台”。**

MiniCore 最有价值的可扩展性，是让一个新插件能够沿着正确的依赖方向接入现有能力，新增代码主要留在插件内部，核心仅在出现新的、确实不可替代的所有权边界时才需要修改。

本轮继续严格只读，已复核两个仓库 HEAD、工作区状态及上述实现和测试源码；没有切换分支、修改文件或执行构建测试。涉及竞态的场景是对修订设计的反例分析，尚未进行运行期复现。

---

## Round 3：六项收敛答卷 vs. 最终签字裁决与两项硬补正

### 主架构师（Round 3 最终收敛六项答卷）

全面采纳 Q9–Q17 纠偏，交付六项最终收敛答卷：
1. **答卷 1（Crate 依赖图与默认装配根）**：`minicore-tui → crates/host (default_host_builder, features: ext-acp, ext-agy) → host-core / ext-acp / ext-agy`，阶段 1 用显式 Rust 构造器组合，禁止 `host-core → ext-*` 反向依赖。
2. **答卷 2（资源所有权与代次绑定表）**：区分 Host 共享池、配置快照 `G1/G2`、跨代 `Session`、Turn 冻结绑定 `TurnBoundCtx(G1)` 与可刷新提示词；**安全撤权高于快照冻结**；`graceful (host_draining)` 允许已受理队列排空，`force` 取消清队并完成必要写盘与清理才释放数据根；异步入站拆开“投递权 / 目标白名单 / 目标硬上限 Mandate”，首期禁止自动化服务向普通高权限交互 Session 注入 steering。
3. **答卷 3（三条执行时序）**：① `try_complete_turn()` 驱动存活期完成握手 + 批次整校验；② 拆分 `HostExecutedTool` 与 `PeerObservedTool`，无共享 ID 时禁止猜测关联复用审批，权威审批收口到 Host 执行边界 + 同 Turn 并发审批串行队列；③ `G1` 在途工作遭遇 `G2` reload 与 `graceful shutdown` 排空时序。
4. **答卷 4（恢复、Fork 与缺口矩阵）**：Fork 诚实拆为 `CopyTranscript + FreshRemote`；远端压缩后非受控崩溃将不可核验 occupancy 报 `Unknown`；区分计费（`UsageLedger`）/记忆（当前路线）/审计与编排（待真实消费者落地再暴露确认记录原语）并显式报 `Gap`。
5. **答卷 5（L1 持久化最小决策）**：撤回 `ToolPresentation` 写入 Runtime `ToolResultHistory`，保 `HISTORY_SCHEMA_VERSION = 3`，经 `ToolResultData` 统一投影，卸载后基础事实可读、增强卡片允许降级；Panel 失效身份补全 `target_scope`。
6. **答卷 6（“不建设清单”与 5 阶段路线）**：推迟 `ContractRouter`、运行期 Manifest DAG、多提供者路由、`HistoryBackend` 泛化、有状态插件热替换与 L2；落地 Phase 0（固底座）→ Phase 1（静态组合 `ext-acp + ext-agy` + `Tool+Hook`）→ Phase 2（L1 五槽位）→ Phase 3a/3b（免重编动态叶节点 / 按需热替换）→ Phase 4（需求拉动高阶组合）。

---

### Reviewer（Round 3 最终裁决原文）

# Round 3 最终裁决：有条件通过，可以进入正式设计报告

**我同意签字放行架构方向与五阶段路线。** Round 1 和 Round 2 提出的核心架构矛盾已经得到实质性解决，不需要再增加新的架构面、插件抽象或通用运行时。

但仍有 **两处必须在正式报告中补正的边界，其中一处涉及执行安全，不能仅作为实现细节略过。** 这两处都可以在现有架构内解决，无须进行第四轮整体重构。

---

## 最后补正一 · Blocker：无共享调用身份时，禁止猜测关联的范围必须覆盖整个执行生命周期

你已经正确收回了基于 ACP/MCP 猜测关联复用审批的设计。但当前答卷只明确禁止其作为**审批复用凭据**，还需要进一步覆盖取消、结果提交与执行事实归属。

### 最后的反例

```text
ACP 报告：A、B（同名同参）
MCP 请求：X、Y（乱序到达）

Host 对 X、Y 独立执行策略和审批，均正确。

随后：
ACP 报告 A 已取消
→ Correlator 根据猜测关联取消 X
→ 实际上 A 对应 Y

ACP 报告 B 已完成
→ Projector 根据猜测关联取得 X 的结果
→ 执行结果错误归属
```

即使两个工具都经过了正确审批，错误取消、结果串线、历史归属错误仍然存在。

### 真实代码依据

在 `4d5ddac`：

- `crates/host-core/src/acp/mcp/tools.rs:103–120`：使用名称与参数的首次匹配取得 ACP 调用身份。
- 同文件 `:134–180`：该身份继续用于保存实际执行结果、登记取消令牌和取消在途执行。
- 同文件 `:348–369,450–458`：MCP 请求实际将关联出的调用 ID 用于执行登记及结果记录。
- `crates/host-core/src/acp/projector.rs:295–325`：通过同一个调用 ID 取得执行结果，或取消关联执行，再形成历史记录。

因此，问题覆盖整个执行生命周期。

### 请直接将下面这段纳入正式报告

> **Host 执行身份与外部协议观察身份独立。** Host 对每个真实工具执行请求生成或绑定可信、唯一的执行身份，审批、取消、输出租约、结果结算和权威历史归属均以该身份为准。只有存在可验证的一一对应关系，才允许跨协议合并执行身份。名称、参数、到达顺序等启发式匹配仅可用于非权威展示辅助，不得作为授权、定向取消、结果归属或副作用结算依据。无法可靠关联时，允许展示降级或保留独立观察记录，禁止为了合并卡片牺牲执行正确性。

同时，完成握手还需补一条前提：

> `try_complete_turn()` 只有在驱动已完成必要事实移交、没有仍需继续执行的在途工作，且已登记的剩余清理责任具有明确所有者时，才允许认领终态。

否则 `ActiveTurn::claim_terminal()` 会立即使授权过期并取消 token，可能提前干扰本应正常完成的在途工作。

**验收门槛：** 两次同名同参、乱序、一次取消一次批准的并发请求，必须证明无错误取消、无结果串线、无重复授权、无执行结果被对端状态覆盖。无法获得强关联时，测试应接受明确的展示降级。

补上这条，执行安全方面我没有剩余 Blocker。

---

## 最后补正二 · High：插件缺失后的历史可读性，必须落实到 Host 启动路径

你的恢复矩阵写道：

> 无需装载插件代码即可完整读取历史、导出、查用量、删除 Session；新执行/主动目录配置预检明确报缺失。

两句话分别成立，但当前启动路径存在冲突。

### 真实代码依据

`crates/host-core/src/host/configuration_directory.rs`：

- `:14–58`：`load_and_prepare_dir()` 准备资源并对所有文件声明 Agent 执行 `res.validate(&s)?`。
- `:76–82`：启动时先执行完整目录准备，再加载已有 Host 记录。
- `:119–156`：随后才构造 Host、加载持久 Agent 并应用目录声明。
- `:160–182`：reload 同样使用该目录准备函数。

如果用户卸载 `ext-agy`，但已有文件声明 Agent 仍引用它，那么按原有准备方式，Host 可能在读取历史前就整体启动失败。

仅仅把 `AgentSource` 改成开放 ID，无法自动解决这个问题。

### 请直接补入以下启动语义

| 情况 | 行为 |
|---|---|
| 持久数据结构损坏、基础身份非法、历史记录格式不受支持 | 保持现有明确失败与数据保护 |
| 已存在的合法 Session 引用了当前缺失的插件 | 保留数据可读能力，执行资格标为不可用 |
| 新增或修改配置主动引用不存在的插件 | 候选预检失败，不发布错误配置 |
| 同一系统既有正常 Agent 又有插件缺失 Agent | 明确规定可读不可执行的降级边界，或提供独立的显式恢复入口 |
| 插件重新安装 | 重新准备并校验驱动与私有状态，成功后才恢复执行资格 |

这里允许两种工程选择：

- 正常启动支持缺失执行资源的受限恢复状态；
- 保持正常启动严格验证，另提供显式的数据恢复/只读维护入口。

我不强行指定具体实现。但**不能同时承诺正常启动时缺插件一律拒绝，又承诺用户随时可以通过正常客户端读取这些历史。**

此外，历史离线可读的承诺应限定于实际已保存、允许展示的数据。原工具结果可能本来就经过截断，或引用已经不存在的外部日志文件，不能将其描述为完整原始输出的永久备份。

---

# 对六项答卷的最终签字结果

| 答卷 | 裁决 | 说明 |
|---|---|---|
| 1. Crate 依赖图与共享装配根 | **通过** | `host` 作为生产组合根，`host-core` 保持独立，静态显式组合优先，方向正确 |
| 2. 所有权与代次绑定 | **通过** | 共享资源、Turn 固定绑定、可刷新内容及实时撤权已经分离 |
| 3. 三条执行时序 | **补正后通过** | 将无强关联时的身份隔离扩展至取消、结算、结果归属，并补齐完成握手条件 |
| 4. 恢复、Fork 与缺口 | **补正后通过** | 明确缺失插件与启动验证的冲突处理 |
| 5. L1 与历史保护 | **通过** | 保留历史 v3、真实工具结果统一投影、增强展示允许降级，是最小且合理的选择 |
| 6. 不建设清单与渐进路线 | **通过** | 先静态组合，后动态叶节点，复杂机制以实际消费者驱动 |

另有一个非阻塞的工程提醒：`cargo test -p minicore-host-core` 和 `cargo check -p minicore-host --no-default-features` 可以验证构建形态，但无法单独证明不存在反向依赖。正式落地时，应增加基于 `cargo metadata --locked` 的依赖边检查，覆盖普通依赖、可选依赖和开发依赖，并验证 `ext-agy` 对 `ext-acp` 的 feature 依赖关系。

---

# 正式报告建议保留的最终架构原则

三轮讨论后，我认为报告最值得提炼的结论只有五条：

1. **内核掌握不可分割的所有权。** 执行受理、权限核验、事实提交、恢复决策、终态认领与关闭屏障始终留在 Host。
2. **业务能力通过领域贡献扩展。** 工具、Hook、执行后端、额度、提示词、视图具有各自真实契约，无须继承一个万能插件接口。
3. **组合优先采用显式依赖。** 插件能够定义属于自己的扩展点和服务接口；Host 不需要知道 `ext-agy`、`ext-review`、`ext-memory` 之间的具体业务关系。
4. **接口可用性、执行授权与资源寿命相互独立。** 找到一个服务不代表获得调用权限；持有一个资源引用不代表仍有权发起新工作。
5. **动态化是独立的演进维度。** 静态可组合、免重编安装、免重启替换、跨进程服务组合分别承担不同成本，按真实需求逐项引入。

最终架构的评判标准也应非常简单：

> 新增一个产品适配器、一个工具包、一个 Hook、一个配额来源或一个声明式前端贡献时，能否让绝大多数新增代码留在插件自身，并通过已有的窄接口参与系统，同时不改变 MiniCore 的所有权、安全、持久化和关闭规则？

做到这一点，MiniCore 就已经具备真正的可组合插件架构。即使未来一直没有引入通用 DAG 求解器、跨进程 RPC 总线和 L2 前端运行时，这场改造也依然成立。

**最终裁决：同意进入正式设计报告，纳入上述两项补正即可，无须再进行一轮整体架构对抗。** 此次放行针对设计方向和实施路线，不代表相关代码已经实现或通过运行验证。

本轮已重新核对 Host `6c6d867`、Hooks WIP `4d5ddac`、TUI `dfb8ca4` 及两仓库工作区状态。全程只读，没有切换分支、修改文件或执行构建测试。
