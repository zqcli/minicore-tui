> - **Source**: Reviewer `ext-pkg-reviewer-4`（`gpt-6.3-astra`）两轮 Phase 2 Extension Package 独立审查原始结论
> - **Recorded**: `2026-12-15` · **Status**: Verbatim archive (raw reviewer output)
> - **Navigation**: [← 返回总报告](../harness-architecture.md) · [正式改造设计报告 →](07-extension-plugin-architecture-report.md)

# Phase 2 Extension Package 独立审查原始结论（两轮）

## 第一轮审查原稿

## 审查结论

**方案方向成立，建议有条件通过。** `ExtensionPackage + 正交注册能力 + ext-agy 独立 crate` 可以满足第二阶段目标。2A 开工前应先确定三项契约：配置规范化与指纹、Host 工具唯一执行入口、Host incarnation 级资源所有权。否则 AGY 即使成功迁出，仍会留下协议行为变化、审批绕行或资源泄漏。

以下 Host 行号默认基于 `dev@6c6d867`，标注 `[Hooks]` 的行号基于 `4d5ddac`；TUI 基于 `dev@dfb8ca4`。

## Blocker

### B1. JSON 对象化会改变既有文件 Agent 指纹，且当前校验接口无法写回规范化结果

**证据：**

- `host-protocol/src/config/external_agent.rs:57–87`：当前按结构体字段声明顺序序列化，省略默认字段，`env` 使用 `BTreeMap`。
- `host-core/src/storage/records.rs:24–29,148–159`：文件 Agent 指纹直接散列 `[name, AgentConfig]` 的 JSON 字节。
- `host-core/src/agent/persistent.rs:36–56`：重启时指纹不一致即递增 `config_revision` 并保存。
- `SPEC.md:424`：配置实际值未变化，重启不得增加版本。
- `host-core/src/host/configuration_directory.rs:30–47`、`host/create.rs:71–76`、`agent/metadata.rs:403–435,452`、`session/metadata.rs:323–349,370`：现有 `validate(&SessionConfig)` 验证的是派生值或克隆，最终提交的仍是原始配置。

**影响：** 例如原 `profile_dir → command → args` 经过普通 JSON Map 后变成 `args → command → profile_dir`；显式空数组、`false`、`builtin_tools:"deny"` 也可能重新进入编码。升级首次启动会误判配置变化。仅给 Driver 加 `validate_and_normalize_config`，若调用者依然提交原对象，问题仍然存在。

**修复方向：**

- 协议保留受约束的 JSON **对象**类型；Driver 将配置解码为严格的 `AgyConfig`，返回规范化的、保持旧类型序列化顺序的对象。可使用专用有序对象封装和自定义序列化；避免先 `to_value()` 再恢复顺序，也避免全工作区启用 `serde_json/preserve_order` 改变其它编码。
- 在目录加载、Agent 创建/更新及 Session 创建/更新的**候选构建阶段**完成规范化，等价比较、指纹和落盘共同使用该候选。规范化为纯函数，不解析环境变量或访问文件系统。
- 保留 `None` 与 `Some({})` 的现有区别；禁止全局重排 JSON、兼容双哈希或自动回写旧记录。增加 0.17.10 真实类型生成的黄金配置字节及指纹、跨重启 revision 不变测试。

### B2. Bridge 仅暴露 Hook Gate 仍然可以绕过 Host 基础审批策略

**证据：**

- `[Hooks] acp/runner.rs:207–229`：仅存在 gate hook 时挂载 Gate，仍将完整可执行 `ToolSet` 交给 MCP。
- `[Hooks] acp/mcp/tools.rs:348–355,374–428`：从 ToolSet 取实现，执行可选 Gate，最后直接 `tool.execute`；没有执行 Native `ToolPolicy`。
- `[Hooks] acp/permissions.rs:175–220`：Ask 在 ACP 权限请求时单独询问。
- `[Hooks] host-runtime/src/tools/batch.rs:319–378`：Native 先基础策略，后附加 Gate，拒绝优先、审批合并、风险取最高，并处理取消、deadline 与 panic。
- `runtime_resources/approval.rs:42–125,145–166`：工作区外路径、补丁删除、`agent` 动作分类及非法调用均依赖该基础策略。

**影响：** AGY 没发 `session/request_permission` 时，Ask 下 MCP 写操作可能直接执行；若简单补第二次 `ToolPolicy` 审批，则正常 ACP 请求可能与 MCP 重复弹窗。

**修复方向：**

1. 从 Runtime 提取共享的单次调用策略裁决与执行原语，Native batch 和 Host Bridge 共用。Driver 只取得声明、上下文、取消及受控执行接口，不取得原始工具实现。
2. 对 MiniCore MCP，ACP 权限请求与实际 MCP 调用共用 **Turn 内一次性裁决**。ACP 已提供完整可信调用身份时可提前执行合并裁决；实际执行时必须精确匹配并原子消费，不能凭 `call_id` 或工具名复用。未发 ACP 权限请求时由 MCP 路径完整裁决。
3. 关联不完整或歧义时，禁止复用预审批；要求审批却无法精确关联时拒绝。拒绝、取消、重复请求、断开和 Turn 结束均应失效/结算，禁止后续请求重新获取已拒绝调用的执行权。保持 AGY 自有工具 `builtin_tools`、交互问题取消、仅选择 `allow_once/reject_once` 的现有行为。
4. 保留 `[Hooks] session/runner/external_agent.rs:148–217` 的串行审批和精确 Drop 清理。当前 correlator 按名称和参数取首个匹配项，支持名称回退及合成 ID（`acp/mcp/tools.rs:85–128`）；它可用于显示关联，不能独自承担授权。

另一个必须处理的细节：`[Hooks] acp/mcp/tools.rs:235–245` 会把非对象参数转换为 `{}`。实际执行边界应区分省略参数与非法参数，后者不得变成合法的零参数工具调用。

## High

### H1. 未加载 Driver 时，需要区分历史数据恢复与当前配置可执行性

`host/persistent.rs:36–55` 要求文件 Agent 声明存在；`host/configuration_directory.rs:22–47,76–94` 在读取历史 Agent 前就校验当前所有声明；`agent/persistent.rs:23–60,80–104` 则直接恢复 inline Agent 和 Session。

**影响：** 若把 Driver 注册检查塞进协议反序列化，历史记录会变成损坏数据；若统一塞进目录预检，关闭 `ext-agy` 后，含 AGY 声明的目录会阻断整个 Host 启动。

**建议明确分层：**

- 磁盘与协议接受合法但未注册的外部 ID，保留原配置、外部会话引用、历史和用量，禁止自动回退 Native。`session/metadata.rs:190–200` 已有外部模型不自动回退保护。
- 新建、更新、执行及压缩按当前注册表检查能力，缺失时返回明确资源错误。`session/runner/mod.rs:133–144` 已有 `SessionResourceMissing` 路径。
- 当前目录主动声明未安装的 Driver，建议维持严格配置失败；如果验收要求**同一混合目录**在关闭 AGY 后仍启动，则需要明确引入 unavailable 状态并调整预检、文件 Agent 对账及创建逻辑。此项必须单独定案，不能承诺现状天然支持。
- `session/runner/external_agent.rs:365–370` 目前将来源不符的持久化引用过滤为 `None`，可能导致新建后端会话。开放多 Driver 后应显式拒绝来源不匹配，写入引用时也校验来源；压缩沿用 `acp/control.rs:24–38` 的来源及会话身份检查。

### H2. 注册表不可变需要覆盖手工 reload 和共享服务实例

`runtime_resources/builder.rs:24–33,134–139` 通过 builder clone 跨 reload 共享资源；但 `host/configuration.rs:202–220,345–403` 允许嵌入方传入任意 `PreparedHostConfiguration`，丢弃其 preparer 后直接发布其 resources。`configuration.rs:342–357` 关闭时只处理当前快照。`[Hooks] host.rs:118–123` 的 Hook 又只在构造时绑定。

**影响：** 用另一 builder 准备候选，可出现旧 Hook、新工具和新池混用，旧池不进入最终 shutdown。

**建议：** Host incarnation 独占不可变注册表和服务实例；所有候选绑定该实例身份，手工 reload 同样验证。`prepare_reload` 只产生不可变候选，持久化成功后随 `PublishedConfiguration` 单次发布。失败或 `RestartRequired` 不改共享服务的当前视图，不提前启进程。保持旧 Turn 快照及现有 revision 复核。不要对已有目录多 owner `PartiallyApplied` 语义承诺跨对象事务（`host/configuration.rs:246–269`）。

### H3. 生命周期屏障遗漏 Session close、MCP 子任务及观察者退出

- `session/close.rs:50–68`：显式 close 在检查和封闭 Session 前已经调用资源清理。
- `acp/session_pool.rs:61–109`：可重新创建 slot，close remove 后 detached spawn，shutdown 只 drain 现存 slot。
- `acp/mcp/mod.rs:170–188,220–222`：accept 与连接任务全部 detached，shutdown 仅 cancel。
- `acp/protocol/mod.rs:390–397`：kill 和 wait 超时结果均被忽略。
- `[Hooks] hooks/observe.rs:27,55–60,95` 与 `host/shutdown.rs:215–233`：观察回调后台运行，shutdown 仅释放 dispatcher 后关闭资源。

**建议：** Session 接受关闭后先封闭新工作，统一登记清理，覆盖显式 close、回收和 shutdown；资源池在同一同步边界完成“停止接纳/交接清理任务”，锁外 drain 与 join。Host 待 Turn、压缩、已登记清理、MCP 连接和服务任务真正结算后再发布 `Stopped`。失败要可观察，不能把超时当成功。观察 Hook 维持有界、可丢弃语义，关键清理不得依靠 `SessionClosed` 观察事件；若观察者访问服务，关闭服务前须保证回调已退出。

### H4. ToolProvider 若只接入 Turn 执行，压缩和发现仍无法支持业务工具

`runtime_resources/builder.rs:141–146`、`resolver.rs:54–102,284–305,366–380` 分别硬编码声明、绑定、压缩 schema 和 workspace 要求。`turn_binding.rs:27–105` 已提供激活前绑定、环境排除和清理注册，`runtime_resources/external_agent.rs:259–369` 还负责 team 动态上下文与 prompt 缓存。

**建议：** 2A 至少实现同一注册表的 `声明/绑定要求 → 选择验证 → Turn 绑定 → Native/AGY 执行 → 无执行权限的 compaction schema` 全链路。ToolProvider 按需获得受限的 Turn 能力、workspace、清理和输出接口。保留 team 的跨 Turn `ScopeManager`、激活后动态上下文和尾部更新。无需在 2A 强行拆出整个 `local_tools` 和 `team` crate，但必须消除阻断业务工具的名称分支。

### H5. Quota 开放化存在跨 Driver 错投和失败伪装为空集合

`agent.rs:88–97` 收集所有外部 Agent，`host/usage.rs:301–317` 将目标整体交给 resolver；`acp/quota.rs:69–77` 跳过其它来源，并直接丢弃 profile 解析失败；`host-protocol/src/usage.rs:338–345` 的内部目标还派生 `Debug/Serialize`，携带原始配置。

**建议：** Host 按精确 Driver ID 分组，只把本组配置交给对应 Driver，按来源合并结果；解析失败提供脱敏错误或明确 Fault。将 `QuotaAgentTarget` 移到内部 SPI，避免通用 JSON 配置进入诊断和公开描述。保留 Driver 私有的有效环境缓存键（`acp/quota.rs:27–49`），禁止把解析后的环境值写回配置。

## Medium

### M1. 开放枚举与 Patch 的行为必须明确

`host-protocol/src/descriptions.rs:17–58` 目前按特定枚举值判断兼容性；`config/patch.rs:14–33,46–47,65–69,101–131,205–213` 依赖 `Copy` 和三态 Patch。

- ID 使用受校验的字符串 newtype；自定义字符串 Serde，保留 `native`、`chat_completions`、`responses` 等内置保留字；按外部 ID 精确相等判断兼容性。查询方法改借用，所有权边界再 clone。
- `external_agent` 保留 omitted / `null` / `{...}` 三态和整对象替换。Agent 跨外部来源切换且已有配置时，要求显式 Clear 或 Set，避免旧驱动配置被另一个驱动解释。Session Patch 不增加 source 改写。
- `config/directory.rs:118–125` 当前所有非 Native 默认 Auto。开放外部来源后应明确该默认是否仍是全局契约，避免新 Driver 无意继承 AGY 的自动审批策略。

### M2. 能力发现应区分 Driver 实现能力与实时协商结果

现有 `resources.rs:117–129` 已定义三项能力，`[Hooks] acp/runner.rs:81–118` 则在真实 peer 初始化后确认 `systemPrompt.append`。

将能力 DTO 统一到协议，以 Driver ID 为键进入 Host 已发布描述；不支持、未安装和实时未协商应可区分。TUI 除两处 `ProviderApi::Agy` 外，还要改 `app/draft.rs:25–29`、`app/usage/query.rs:442–447`、`app/usage/view.rs:473–478`。Host 自身也要在压缩和 quota 路由检查能力。保留用于真实来源展示的 `is_native()` 判断，不做机械全替换。

### M3. 现有集成测试没有覆盖 Ask 下 ACP 与 MCP 同次审批

`[Hooks] tests/suite/resources_agy_acp.rs:341–356,488–512,766` 的权限请求针对 AGY 自有工具，补丁调用直接走 MCP，默认 Auto；`lifecycle_hooks.rs:404,463,489` 已覆盖 Hook 拒绝、参数不匹配和取消，但无法证明 Ask 去重。

2A 必须增加真实 Host + mock ACP + loopback MCP 测试：权限请求存在/缺失、重复/乱序、同名同参并发、参数不一致、拒绝后重放、取消与断连、Auto 遇强制 Gate。断言交互次数、最终结果、磁盘副作用和清理次数，使用 barrier/通知同步。

## Suggestion

### Crate 拓扑与测试归属

**2A 推荐 `ext-agy → host-core`，暂不拆 `host-extension-spi`。** `host-core/src/lib.rs:12–35,65–73` 已公开所需的资源、配置解析和 Turn 契约。新增窄公共 `extensions` 模块即可，保持 `host-runtime` 无 owner 依赖。只有出现第二个独立消费者且现有公共类型确实造成依赖负担时，再下沉 SPI。

```text
host ──→ host-core ──→ protocol / runtime / provider
  └──→ ext-agy ──────→ host-core / protocol / runtime
       （默认 feature，可关闭）
```

- AGY 内部单测及 `resources_agy_acp.rs` 连同 `compaction/config/quota/storage` 子模块整体进入 `ext-agy/tests`；`[Hooks] lifecycle_hooks.rs:340–524` 拆出 AGY 部分，Native Hook 测试留 core。共享 mock 和 fixture 收在 ext-agy 测试支持模块。
- core 保留通用 fake Driver、缺失 Driver、历史恢复及 Tool+Hook 验证包测试；避免反向 `dev-dependency`。`acp/mcp/tests.rs:257–277` 的内置 schema 测试可继续通过 core 公开声明验证。
- `host/src/app/process.rs:43` 和 TUI `src/host.rs:31` 使用同一个默认装配 helper。分别验证 core 独立、host `--no-default-features`、默认装配、TUI 新 Host 依赖锁定。

### 阶段切分

| 阶段 | 硬验收 |
|---|---|
| **2-Pre** | 按差异移植 Hooks 和 TUI `SessionCreated` 两处处理，保留 0.17.10 改动；`c748163` 的 Cargo 依赖仍为 `a3d5598`，不得直接覆盖当前基线。 |
| **2A** | 配置与指纹黄金回归；驱动缺失策略；AGY 完整迁出含 resume、compaction、quota、streaming、steering；共享工具裁决；Host 级 reload/close/shutdown 屏障；一个独立非 Agent Tool+Hook 包在 Native 和 AGY 两条路径工作；CLI/TUI 默认装配和功能关闭矩阵。 |
| **2B** | 声明式目录、扩展命令与调用协议、L1 UI、更多业务包生产化。根据真实消费者决定是否进一步拆内置工具、team 或 SPI crate。 |

**验证范围：** 已核对两仓工作树、分支提交、源码差异及上述关键路径；未切分支、未修改文件、未运行构建或测试。以上是设计与现有代码的静态审查，尚不构成新实现的运行验证。

---

## 第二轮收敛复核原稿

**三项契约整体成立，可以收敛交付。** 建议补充以下三个细节，其中第 2 项应写成硬性安全约束。

1. **B1：有序编码和语义相等分开处理。** `storage/strict_json.rs:41–50,64–70` 会先构建 `serde_json::Map` 再解码，因此有序封装不能依赖输入顺序，也不宜直接使用 `Vec` 派生的顺序敏感 `PartialEq` 判断配置等价。由 Driver 确定规范编码顺序，保留现有磁盘重复键检测和内容保护。通用 JSON 层只要求对象及键唯一，具体字段命名约束交给 Driver。

2. **B2：一次性裁决必须绑定真实调用身份。** `[Hooks] acp/mcp/tools.rs:103–128` 当前同名同参取首个匹配，存在并发歧义。令牌应绑定 **Turn 身份 + ACP toolCallId + 规范工具名与完整参数**；只有唯一精确关联才能消费。并发申请共享同一在途裁决，已拒绝、已取消、已消费或身份冲突的调用不能重新裁决放行。仅真正未发起预审批的新调用可在执行边界完整裁决。同步修正 `acp/permissions.rs:54–59,121–131` 的宽松参数转换，避免非法输入被当作精确授权依据。

3. **H2–H5：补齐跨 Turn 迟到请求防护。** `[Hooks] acp/protocol/transport.rs:216–234` 目前先 spawn，随后按 `sessionId` 查找 permission handler；复用 ACP 进程时，迟到任务可能取得下一 Turn 的 handler。应在分派时捕获当前绑定并验证其有效性，Turn 卸载后拒绝过期请求。保留 `configuration.rs:306–319` 的 reload revision 复核，保证旧候选不会在新配置发布后激活。

其余生命周期、ToolProvider 全链路、Quota 隔离、crate 拓扑及 2A/2B 切分均认可。**无需增加新 SPI 或扩大 2A 范围。** 本次为只读源码复核，未执行构建或测试。
