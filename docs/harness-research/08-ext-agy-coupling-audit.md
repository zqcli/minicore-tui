> - **Source**: Explorer `ext-migration-audit` 原始源码耦合审计报告（Phase 1b Hooks 与 `acp/` AGY 迁出边界）
> - **Recorded**: `2026-12-15` · **Status**: Verbatim archive (raw sub-agent output)
> - **Navigation**: [← 返回总报告](../harness-architecture.md) · [正式改造设计报告 →](07-extension-plugin-architecture-report.md)

# Extension Package 迁移耦合审计

**核心结论：AGY 已具备较好的执行隔离，当前最大障碍是协议、配置、生产资源装配和生命周期的封闭性。** `acp/` 本身几乎没有直接侵入 Host owner；Phase 1b 新增的 `TurnHooks` 私有依赖是需要特别处理的跨 crate 边界。仅提供 Hook 注册能力无法完成 AGY 迁移，还需要执行后端、资源准备、配置描述及生命周期扩展能力。

以下路径约定：

- `C/` = `minicore-host/crates/host-core/src/`
- `P/` = `minicore-host/crates/host-protocol/src/`
- `R/` = `minicore-host/crates/host-runtime/src/`
- `H/` = `minicore-host/crates/host/src/`
- `T/` = `minicore-tui/src/`
- 默认行号来自 `dev`；标记 **[1b]** 的行号来自 `4d5ddac`。

## 0. 快照核对

| 仓库 | dev | feat/external-agent-and-hooks | 核对结果 |
|---|---|---|---|
| Host | `6c6d867`，0.17.10 | `4d5ddac`，0.17.8 | 47 个文件存在差异；feat 有完整 Hooks 实现，dev 没有 |
| TUI | `dfb8ca4`，0.17.10 | `c748163`，0.17.9 | 10 个文件存在差异；生产 Rust 代码只增加了 `SessionCreated` 事件适配 |

**特别注意**：TUI feat 的 `Cargo.toml:16–19,37` 仍固定 Host `a3d5598d…` 0.17.8，未固定到 `4d5ddac`。dev 则正确固定到 `6c6d867…`。因此不能直接将两条 feat 分支视为已经配对验证过的交付版本。

两仓库均保持原 `dev` 分支，审计开始时工作区干净。全程只读，未切换分支、修改文件或运行构建测试。

---

## 1. 第一阶段已交付底座

### 1.1 Phase 1b Hooks

**[1b]** `C/lib.rs:13–14` 公开 `hooks` 模块及其导出。

| 文件 | 公开 SPI | 行号与行为 |
|---|---|---|
| `C/hooks/mod.rs` | `HookFuture`、`HookPoint`、`SourceSupport`、`HookScope`、`HookRegistry` | 25–132；支持 All / Agent / Session；builder 注册，默认 prompt 预算 32 KiB、每 observer 队列 128 |
| `C/hooks/prepare.rs` | `PromptHookContext`、`BeforePromptHook`、`HookRegistry::run_before_prompt` | 4–64；异步返回 `Result<Option<String>, String>`；按顺序追加，默认超时 2s，可选 required |
| `C/hooks/gate.rs` | `ToolcallHookContext`、`ToolcallGateDecision`、`BeforeToolcallHook`、`run_before_toolcall` | 4–63；Allow / Deny / RequireApproval；拒绝短路、审批合并、超时及 panic 拒绝 |
| `C/hooks/observe.rs` | `ObserveHookContext`、`ObserveHook` | 5–17、32–105；注册 points，每个 observer 独立有界队列，`try_send`，丢弃计数 |
| `C/hooks/mod.rs` | 内部 `TurnHooks`、`HookRegistry::bind`、`bounded` | 134–168；Turn 绑定、取消、超时、panic 隔离，均非公开 SPI |

**注册与 reload：确认仅支持构建时注入。**

- `C/runtime_resources/builder.rs:28,61–67,355` **[1b]**：`HostResourceBuilder::with_hooks`。
- `C/configuration.rs:48,89,101–105` **[1b]**：`PreparedHostConfiguration::with_hooks`，显式声明覆盖 Host 整个生命周期。
- `C/host.rs:37,118–123`、`C/control/mod.rs:65,93–101` **[1b]**：构建 Host 时创建 dispatcher，将 registry 绑定给 `ConnectionRegistry`。
- `C/session/runner/mod.rs:302`、`C/turn_binding.rs:30,49` **[1b]**：每次 Turn 从 `self.access.hooks` 获取绑定。
- `C/host/configuration.rs:393–398`：reload 发布新的 `PublishedConfiguration`，替换 config、revision、tools、directories、resources，不替换 `ConnectionRegistry`。
- `C/host/shutdown.rs:217–220` **[1b]**：释放 observers；`C/hooks/observe.rs:26–30,54–71` 依靠 DropGuard 取消 worker。

因此，reload 可以改变资源配置，不能动态增删 Hook 或替换 HookRegistry。Observer 需要构建时已有 Tokio runtime，且没有可靠送达、持久化或 drain 保证。

### 1.2 六个 HookPoint 及实际接入位置

以下均为 **[1b]**：

| HookPoint | 执行位置 | 覆盖面 |
|---|---|---|
| `session.created` | `C/agent/create.rs:329–333,394` → `C/session/live_output/mod.rs:291–305` | 区分 Created/Forked；恢复路径 `C/agent/persistent.rs:98` 传 None，不重复产生创建事件 |
| `prompt.before` | `C/session/runner/native.rs:110–115`；`C/session/compactor/prompt.rs:374,438,452`；`C/acp/runner.rs:81–119` | Native 每 Turn 准备，自动压缩后刷新；AGY 同时检查 driver 能力和实际 ACP peer 的 `systemPrompt.append` |
| `toolcall.before` | `C/session/runner/interaction.rs:12,25–27`；`R/tools/batch.rs:319–369`；`C/acp/mcp/tools.rs:384–415` | Native 与 Host 执行的 MCP 工具；不覆盖外部 Agent 自己执行的 builtin 工具 |
| `toolcall.finished` | `C/session/live_output/events.rs:149` | 复用 `ActivityEvent::ToolFinished` |
| `turn.finished` | `C/session/live_output/events.rs:523` | 复用 `ActivityEvent::TurnFinished` |
| `session.closed` | `C/session/live_output/mod.rs:281–289` | Closed 状态只发布一次 |

后四种观察型事件（created、tool finished、turn finished、closed）统一经过 `C/observation.rs:426–439,474–475` → `C/hooks/observe.rs:76–105`，与普通订阅相互独立。

关键语义：

- Native 工具先执行基础 `ToolPolicy`；基础策略已拒绝或参数无效时直接返回，Hook 不能放宽权限。见 `R/tools/batch.rs:335–369`。
- AGY MCP 审批要求 ACP 工具名及参数精确匹配；不匹配时拒绝。见 `C/acp/mcp/tools.rs:386–402`。
- `SourceSupport` 是 HookPoint 的支持范围描述；当前实际能力检查仍有驱动专属实现。
- `ObserveHook` 属于尽力投递，**不能承担进程回收、Session 关闭或关键业务状态提交**。

已有测试入口：`crates/host-core/tests/suite/lifecycle_hooks.rs:141,175,196,255,310,404,463,489,525`，涵盖预算、超时、审批合并、队列饱和、AGY MCP Gate、参数错配及取消等。此次只核对测试源码，未执行。

### 1.3 dev 已有 External Agent 执行 SPI

均位于 `C/resources.rs`，通过 `C/lib.rs:62–73` 导出。

| 符号 | 行号 | 现有能力 |
|---|---:|---|
| `ExternalAgentCompactionRequest/Result` | 26–43 | 独立于 Turn 的外部会话压缩，传递 SessionConfig、外部引用、context、取消、usage |
| `ExternalAgentTurnSink` | 45–101 | 模型步骤、文本/推理增量、工具开始与输出、历史提交、审批、外部会话 ID 持久化、steering、上下文、标题、压缩通知 |
| `ExternalAgentTurnRequest` | 103–115 | Session/Turn/Loop ID、初始输入、resume ID、取消、steering receiver、sink |
| `ExternalAgentCapabilities` | 117–123 | `system_prompt_append`、`compaction`、`quota` 三个 bool，默认 false |
| `ExternalAgentRunner` | 125–136 | `capabilities`、`descriptor`、`usage_source`、异步 `run_turn(self: Arc<Self>, …)` |
| `BoundExternalAgentResources` | 138–142 | runner + `ExecutionOptions`，整 Turn 不可变绑定 |
| `ResourceResolver` | 144–244 | validate、Native/External Turn 准备、压缩、关闭、前缀失效、prompt 刷新、quota、shutdown |

不足：

1. `ResourceResolver` 是**整套资源解析器**，尚无按 source 或 extension ID 注册多个 backend 的组合层。
2. `resolve_for_external_agent` 默认 `Ok(None)`；压缩默认 unsupported；`query_quota` 默认空结果；关闭默认无操作。没有统一能力发现及路由。
3. `ExternalAgentCapabilities` 只存在 runner 上。dev 的 AGY 在 `C/acp/runner.rs:490–497` 声明三项 true；**[1b]** 在 `:538–544`。检索到的实际 `capabilities()` 消费点仅有 **[1b]** `C/acp/runner.rs:99`，尚未用于配置描述、quota 发现及压缩能力判断。

---

## 2. AGY 专属耦合全景

### 2.1 Protocol：封闭枚举和配置形状是第一道障碍

| 文件及行号 | 硬编码或关联 |
|---|---|
| `P/config/external_agent.rs:7–34` | `AgentSource` 只有 `Native`、`Agy`，`Copy` 枚举及 `as_str() -> &'static str` 固定 `"native"/"agy"` |
| `P/config/external_agent.rs:36–50` | `BuiltinToolsPolicy::{Deny,Allow}`，默认 Deny |
| `P/config/external_agent.rs:56–125` | `ExternalAgentConfig` 使用 `deny_unknown_fields`，固定 `profile_dir`、`app_data_dir`、`command`、`args`、`env`、`auth_method`、`include_default_customizations`、`builtin_tools`、`agent` 及校验 |
| `P/config/external_agent.rs:127–144` | `ExternalSessionRef { external_agent: AgentSource, session_id: String }`；`ExternalContextSnapshot` 保存模型、外部 ID、token 占用 |
| `P/config/mod.rs:337–355,362–393` | AgentConfig、SessionConfig 固定 `source` 与 `external_agent`；Native 禁止附带外部配置 |
| `P/config/patch.rs:15–22,47,65–68,137,185,211–213,236` | 配置继承、Patch、清空、变化判断均绑定上述结构 |
| `P/descriptions.rs:19–46` | `ProviderApi::Agy`、`required_agent_source`、`compatible_with_source`、`is_external_agent` 固定协议与 source 的映射 |
| `P/descriptions.rs:106–108,139–162` | ProviderDescription 直接携带 ProviderApi；ModelDescription 通过 provider 字符串间接关联，无独立 extension/capability 描述 |
| `P/usage.rs:270–345` | `UsageQuotaRequest {force, profile}`、`QuotaStatus`、bucket/group/profile/result；`QuotaProfileRow.source` 和 `QuotaAgentTarget.source` 依赖 AgentSource，target 携带完整 ExternalAgentConfig |
| `P/catalog.rs:89` | `UsageQuota, "usage.quota", Query, Read` 固定注册 |

**区分专属与通用：**

- `app_data_dir`、ACP `auth_method`、默认 customizations、bridge agent 等强 AGY 语义适合迁入 ext-agy。
- `ExternalSessionRef`、`ExternalContextSnapshot`、`Quota*` 的结果结构本身相对通用；主要封闭点是 source 类型及配置类型。
- `R/model/usage.rs:16–18` 的 `ModelCredentialSource::{External, Profile(String)}` 已是通用表示。未在 `host-runtime`、`host-provider` 生产实现中查到 AGY 专属分支。

### 2.2 目录配置、scaffold、指纹和 reload

**先纠正目录假设：当前实现没有独立 `providers/*.json` 加载链。** Provider、model 定义来自 `host.json`，经 `provider_file::expand` 展开；单独读取的是 `agents/*.json` 和角色、prompt 等文件。

| 文件及行号 | 逻辑 |
|---|---|
| `C/config/directory.rs:66,313–322` | `host.json` 内嵌 providers/models，`provider_file::expand` |
| `C/config/directory.rs:108–126,165–185` | AgentFile 固定 source/external_agent；默认审批 Native=Ask，External=Auto |
| `C/config/directory.rs:361–436` | 读取 `agents/*.json`，校验外部模型必须存在并匹配 source；Native 禁止外部协议模型 |
| `C/config/provider_file.rs:142–155` | 外部 provider 不接受 API key |
| `C/config/network.rs:110,137,260–280` | `ProviderApi::Agy => None`，外部 provider 禁止 baseurl、API key、stream、headers |
| `C/config/host.rs:263–312,381–384` | 描述及 fallback model；Native fallback 排除不兼容 provider |
| `C/config/scaffold.rs:68–83,112–113,126–148` | 仅生成 Native 示例，`external_agent: None`；无 AGY 专属文件模板 |
| `C/storage/records.rs:24–29,133,144–156` | 通用 serde JSON → SHA-256，Host 对 config，Agent 对 `(name, config)` 做指纹；无 AGY 专属算法 |
| `C/host/configuration_directory.rs:14–36,85–99,160–173,210,267` | 目录加载、准备、指纹比较、reload、Agent 应用、缺失模型处理 |
| `C/configuration.rs:37–47,99–105,146–180,301–324,342–357` | 通用 preparer、配置快照、外部 Turn/关闭/quota/shutdown 转发 |
| `C/host/configuration.rs:136–186,283–309,393–398` | reload admission、revision/restart 检查、发布新资源 |

结论：配置热重载机制本身具有复用价值。新的扩展配置需要进入现有定义加载、校验、指纹、候选准备和发布流程。单独由 extension 在 Turn 内自行读取配置文件，会绕开这条权威路径。

### 2.3 生产资源装配：最集中的 AGY 绑定点

#### HostResourceBuilder

`C/runtime_resources/builder.rs`：

- `25–31,60–72`：`HostResourceBuilder` 持有 `ExternalAgents`、Team scope 和缓存；`builtins()` 直接创建，`shutdown()` 直接关闭。
- `76–95`：外部 provider 跳过 HTTP 密钥解析。
- `135–137`：克隆 builder 作为 reload preparer，同时克隆 external_agents。
- `158–159,235–244`：`ProviderApi::required_agent_source()` → `PreparedProvider::External` → `PreparedModel::External`。
- `307`：原生 HTTP 分支显式排除 external。
- `342–347,503`：注入 `ProductionResources` 并绑定 preparer。

#### ProductionResources

`C/runtime_resources/external_agent.rs` 是迁移最重要的拆分文件：

| 行号 | 符号 / 职责 |
|---|---|
| 4、25–43 | 直接 import AGY 类型；`ExternalAgents` 固定持有 `AgySessionManager`、`AgyQuotaReader`，无 backend 注册表 |
| 47–109 | `PreparedModel::{…External}`、`required_agent_source`、`as_model`，阻止 external 被当作 Native Model 执行 |
| 111–134 | `prepare_external_agent_compaction` 固定匹配 `AgentSource::Agy`，调用 `.agy_sessions.compact_session` |
| 137–222 | `build_native_prompt`，同一文件还包含 Native prompt；不能整文件搬迁 |
| 224–248 | `prepare_external_agent_turn` 强制匹配 AGY 模型，错误文本写死 agy |
| 248–288 | Host 解析 workspace、TurnBinding、Team scope、snapshot、选中工具 |
| 290–331 | 延迟构建 MCP specs；依据 system prompt 能力决定是否向 `agent` 工具描述追加协作上下文 |
| 333–369 | Host 角色、Agent instructions、prefix cache、协作上下文及 prompt builder |
| 371–405 | `resolve_agy_launch`、Profile usage source、ExecutionOptions、`AgyExternalAgentRunner::new` 及全部配置 |
| **[1b] 288,408** | 从 `binding.hooks` 取出内部 `TurnHooks`，直接写入 AGY runner |

`C/runtime_resources/resolver.rs:48,223–281,341–350` 继续硬编码上述聚合对象，转发 compaction、Turn、close、quota、shutdown，并校验 prepared model 的 source。

**建议拆分点**：保留 Host 的 workspace、工具选取、prompt 权威组成、协作上下文、Turn 授权与 options；将 launch、profile、协议、模型映射、进程管理和 runner 构建交给按 source 注册的 backend factory。

### 2.4 ACP 模块：直接依赖与真正需要公开的 SPI

**关键取证：`acp/` 直接引用的 Host 私有实现非常少。**

| ACP 文件 | 对 Host 的直接依赖及可见性 |
|---|---|
| `C/acp/runner.rs:14,34–64,489–506` | 已公开的 `ExternalAgentRunner/Request/Sink/Capabilities`；`AgyExternalAgentConfig` 接收 Runtime `ToolSet`、模型、prompt/spec/team 回调 |
| `C/acp/projector.rs:4,215` | 仅通过 `ExternalAgentTurnSink` 投影；`SessionController` 出现在注释，不直接持有 owner |
| `C/acp/permissions.rs:4–5,155–215` | 公开 `ApprovalRisk`、sink、协议 `ApprovalMode/BuiltinToolsPolicy`；通过 sink 请求用户审批 |
| `C/acp/control.rs:8,17–22,30–72,119–121` | 公开 compaction DTO；`AgySessionManager::compact_session` 本身是 `pub(crate)`，由 Host production resource 直接调用 |
| `C/acp/profile.rs:4,96–121` | `DollarValue/parse_dollar_value`；两者为公开符号，见 `C/config/network.rs:28,41` 和 `C/lib.rs:27–35` |
| `C/acp/quota.rs:3–8` | Quota DTO 均已公开，实际定义属于 protocol，可直接依赖 protocol |
| `C/acp/session_pool.rs:25–61` | ACP 自有 session slot、客户端和 MCP server；不直接引用 Host SessionController |
| `C/acp/mcp/mod.rs:10` | `ActiveTurnMcpSlot/McpCallCorrelator` 的 `pub(crate)` 重导出仅供 ACP 内部；整模块迁移不会产生 Host SPI 需求 |
| **[1b]** `C/acp/runner.rs:58,81–100,207–212`、`C/acp/mcp/tools.rs:188–189,384–386` | 真正新增的 Host 私有依赖：`Arc<crate::hooks::TurnHooks>`、`has_prompts/prompt/has_gates/gate` |

**未发现 ACP 直接引用** `PreparedTurnBinding`、`SessionController`、`ObservationHub`、Host `approval::Policy`、`ConnectionRegistry`。这些由外层装配和 sink 间接接入。

具体需要形成稳定 SPI 的边界：

1. **外部后端注册与准备接口**：替代 `ProductionResources` 直接构造 AGY；提供经过 Host 验证的 Model、workspace、options、工具与上下文能力。
2. **Turn 级 prompt/gate 访问接口**：替代私有 `TurnHooks`。建议暴露受限的调用能力或回调，保留 Host 的 scope、取消、预算、基础权限约束，避免公开内部 registry/owner。
3. **工具执行和审批边界**：当前 Native `C/runtime_resources/resolver.rs:178–191` 使用 `approval::Policy`；ACP MCP **[1b]** `C/acp/mcp/tools.rs:374–428` 直接从 ToolSet 找工具、执行 Gate，再调用 `tool.execute`。两条路径并不共享完整 Native ToolPolicy。扩展化必须明确谁负责权威审批、取消、输出、超时、禁止绕过及结果记录。
4. **会话级生命周期与压缩**：将 `compact_session`、close、quota、shutdown 封装成 backend 服务。若实现和调用都迁进 ext-agy，`AgySessionManager::compact_session` 可以继续保持 crate 私有。
5. **配置及环境辅助能力**：`parse_dollar_value` 已公开，可复用或下沉公共库；AGY 的用户目录解析与环境隔离保留在插件。
6. **依赖方向**：若 ext-agy 依赖 `host-core` 已公开 SPI，`host-core` 就不能反向依赖 ext-agy。可以在应用装配层注册，或下沉独立 SPI crate。无需为迁移公开 `SessionController/ObservationHub`。

### 2.5 ACP 自有实现：适合整体迁出的部分

| 模块 | 实现与位置 |
|---|---|
| Profile / launch | `C/acp/profile.rs:16–21,82–109,121–175`：agy 命令、环境清洗、profile 目录、HOME/GEMINI_HOME、CLI 开关、bridge plugin 同步 |
| Runner | `C/acp/runner.rs:73–122,360–449,476–506`：启动、指纹匹配、resume、AGY 引用、steering、响应与错误处理 |
| Pool | `C/acp/session_pool.rs:25–113,218–269,301,404`：live session、启动和会话协商、模型/推理映射、进程指纹 |
| ACP 协议 | `C/acp/protocol/mod.rs:118,390–398`：子进程 kill-on-drop、pending 失败、kill 和限时 wait |
| MCP loopback | `C/acp/mcp/mod.rs:47–111,133,144–220`：tenant、动态工具声明、Turn guard、server bind/register/shutdown |
| Correlation / bridge | `C/acp/mcp/tools.rs:46–208,227`：ACP/MCP 调用对应、取消、原生结果；**[1b]** `:384–428` 增加 Gate |
| ACP permission | `C/acp/permissions.rs:155–217`：builtin deny、Auto/Ask、交互型请求识别 |
| Compaction | `C/acp/control.rs:17–121`：按原外部 conversation 恢复、压缩、上下文和 usage |
| Quota | `C/acp/quota.rs:18–56,64–125,229–301`：`agy usage --json`、去重、缓存、私有响应解析 |

MCP loopback 属于 ACP backend 的传输实现；Host 当前不需要直接注册、管理 MCP server 或了解 tenant credential。合理的 SPI 是提供受限工具能力，而非要求所有 extension 都实现 MCP。

### 2.6 Session owner、持久化和观察：应保留在 Host

| 文件及行号 | 当前职责 |
|---|---|
| `C/session/runner/mod.rs:128–133`、`C/session/runner/native.rs:36,60` | 根据 source 分派 native / external 执行 |
| `C/session/runner/external_agent.rs:19–146,202–301` | `SessionExternalAgentSink` 负责模型/工具投影、历史提交、审批、外部引用、标题、context、压缩 |
| 同文件 `:327–392,426–453` | 输入批次格式、resume source 匹配、steering 触发及认领 |
| `C/session/metadata.rs:46–57,135,191`、`C/session/persistent.rs:53`、`C/storage/records.rs:282` | 外部会话引用持久化与恢复 |
| `C/agent/fork.rs:120` | fork 清空 external_session |
| `C/session/compactor/mod.rs:100`、`C/session/compactor/external.rs:28–50,117` | 外部压缩请求及回写 |
| `C/context.rs:65`、`C/session/query/context.rs:153–171,213` | 外部 context 与 usage 解释，核对模型和外部会话 ID |
| `C/session/live_output/tool_stream.rs:173`、`C/session/transcript/tree.rs:112` | 按 native/external 处理投影与 transcript |
| `C/session/close.rs:51,92`、`C/session/retirement.rs:146` | 调用 resolver 关闭外部会话 |

这些大多是通用执行后端语义，迁移 AGY 时应继续由 Host 持有。尤其不能将历史提交、审批状态和外部会话 ID 的持久化责任交给 observe hook。

---

## 3. Host 生命周期、进程池与 quota

### 3.1 启动及 reload

调用链：

```text
HostResourceBuilder::builtins()
  → ExternalAgents::default()
      → AgySessionManager
      → AgyQuotaReader
  → prepare_with_sources()
      → clone builder 作为 reload preparer
      → clone ExternalAgents 到 ProductionResources
  → PreparedHostConfiguration
  → ConfigurationOwner / PublishedConfiguration
```

出处：`C/runtime_resources/builder.rs:60–76,135–137,342–347`、`C/runtime_resources/external_agent.rs:25–43`、`C/configuration.rs:165–188`。

- `AgySessionManager` 通过 `Arc<AsyncMutex<Option<McpServer>>>` 和 `Arc<Mutex<HashMap<SessionId, SessionSlot>>>` 共享。`C/acp/session_pool.rs:41–68`。
- MCP server 和 ACP 子进程按需启动，Host 启动时仅创建 manager。
- 标准目录 reload 使用原 preparer，builder clone 保留 manager/cache 的 Arc，因此**跨 reload 共享进程池和 quota cache**；并非 reload 后全部重启。
- `C/configuration.rs:301–319` 在外部 Turn 准备结束时检查 revision；准备期间发生 reload 则返回 `SessionConfigConflict`。
- `C/acp/runner.rs:81–109` 根据 live 状态与 launch fingerprint 决定复用或重新启动并 resume。
- `C/acp/session_pool.rs:240–269` 的 FNV 指纹包含命令、args、gemini_dir、cwd、环境、system prompt、工具 name/description/schema。它与配置持久化 SHA-256 指纹属于不同职责。

### 3.2 关闭

```text
Session close / retirement
  → ResourceResolver::close_external_session
  → ExternalAgents::close_session
  → AgySessionManager::close_session

Host shutdown
  → finish_usage_on_shutdown
  → ConfigurationOwner::shutdown
  → ProductionResources::shutdown
  → ExternalAgents::shutdown
  → AgySessionManager::shutdown_all
  → ConfigurationOwner::retire
```

出处：

- `C/host/shutdown.rs:216–225`
- `C/configuration.rs:199–218,321–324,353–357`
- `C/runtime_resources/resolver.rs:237–238,280–281`
- `C/runtime_resources/external_agent.rs:30–36`
- `C/acp/session_pool.rs:71–110`

**值得纳入第二阶段设计的现有缺口**：单 Session 的 `close_session` 先从 map 移除 slot，再通过 `Handle::spawn` 异步关闭；`shutdown_all` 只 drain 当前 map 剩余 slot。源码中没有看到对前述移除后异步清理任务的集中 join。故不能将当前实现描述成对所有已派发清理任务均有完成保证。扩展生命周期应明确异步关闭、任务归属和最终 shutdown barrier。

### 3.3 Quota RPC 与 cache

- `H/client/host.rs:77–82` → `H/operations.rs:264` → `C/host/usage.rs:301–317`。
- `C/agent.rs:90–96`：排除 Native，收集 Agent 名称、source、external_agent。
- `C/configuration.rs:342–350` → `C/runtime_resources/resolver.rs:272–277` → `C/runtime_resources/external_agent.rs:38–43`。
- `C/acp/quota.rs:64–72`：明确只处理 `AgentSource::Agy`。
- `C/acp/quota.rs:18–56,90–121,149–153`：按 profile、gemini_dir、app_data_dir、command、auth_method、有效 env 去重；TTL 60s，探测超时 30s，force 绕缓存，仅查询时执行。
- `C/acp/quota.rs:229–301`：AGY 专属 envelope/group/bucket 解析转换为通用协议 DTO。

Quota cache 没有独立定时器，也没有显式 reload 清空或 shutdown 回调；随着 builder/resource 引用释放而释放。后续多后端需要按 source 分组和 capability 派发，避免每个 backend 接收所有 Agent 的完整外部配置。

---

## 4. TUI 耦合审计

### 4.1 生产代码直接写死 AGY 的位置

**明确找到两处 `ProviderApi::Agy` 的生产匹配：**

1. `T/app/usage/view.rs:411`：`ProviderApi::Agy => "agy"`。
2. `T/ui/sheets/pickers.rs:52`：`ProviderApi::Agy => "agy"`。

TUI 生产代码里没有发现直接 `AgentSource::Agy` 分派；其余主要是通用 Native/External 二分以及依赖 protocol 中封闭 `ProviderApi` 的兼容性判断。

### 4.2 外部 Agent 通用逻辑

| 文件及行号 | 符号与依赖 |
|---|---|
| `T/app/draft.rs:15–22` | `active_agent_source`：优先 Session，再 selected Agent，缺失退 Native |
| `T/app/draft.rs:25–29` | `has_external_agents`：任何非 Native Agent |
| `T/app/draft.rs:36–60` | `selectable_models_for` / `selectable_models`：通过 `provider.api.compatible_with_source(source)` 过滤；缺 provider 时仅允许 Native |
| `T/ui/sheets/pickers.rs:289–293,316–317` | Agent picker 显示外部 source 与 role |
| `T/app/usage/view.rs:473–474` | 外部压缩显示 `external ({source})` |
| `T/ui/views/context.rs:113–114` | Context 页同样假设任何非 Native 都由 external 负责压缩 |
| `T/transcript/history/export.rs:95`、`T/transcript/history/records.rs:128` | `HistoryItemData::ExternalCompaction` 的历史及导出投影 |
| `T/host.rs:30–35,57–71` | `Hosted::open` 直接 `HostResourceBuilder::builtins()`、`Host::open_directory_configured`、`builder.prepare`、`HostClient::in_process` |

最后一项是容易遗漏的实际装配入口。Host CLI 对应 `H/app/process.rs:43`。如果 extension 从 core 移至应用注册，必须同时覆盖 TUI 内嵌启动和独立 Host CLI，两者最好复用一套默认装配函数。

### 4.3 Quota UI 完整链

| 文件及行号 | 依赖 |
|---|---|
| `T/app/usage/query.rs:439–462` | `start_usage_quota_scan` 只检查 `has_external_agents()`，调用 `usage_quota(UsageQuotaRequest…)` |
| `T/app/usage/query.rs:468–479` | `on_usage_quota_loaded`，generation 校验，Ready / Failed |
| `T/app/msg.rs:76–78,347–348` | 异步 `UsageQuotaLoaded` 消息 |
| `T/app/usage/cache.rs:19–23,50` | `UsageQuotaState` 与缓存 |
| `T/app/usage/mod.rs:23` | 状态导出 |
| `T/app/usage/view.rs:100,181–187` | Overall 页 quota 显示条件及 loading/error projection |
| `T/ui/views/usage/mod.rs:57` | `UsageQuotaResult` 引用 |
| `T/ui/views/usage/overall.rs:141–170,173–259` | `push_quota_section`、状态、profile.source、groups、bucket、weekly 标签以及刷新提示 |

这里没有 AGY 专属 JSON 解析。主要问题是将“存在非 Native Agent”直接视为“需要请求 quota”，将“非 Native”直接视为“支持外部压缩”。多扩展场景应从 Host 描述获得支持事实。

### 4.4 测试与快照中的硬编码

- `T/app/draft.rs:396–472`：AGY 模型过滤测试。
- `T/app/tests/models.rs:40–58,207,248–255,309–324,359–393`：模拟 ExternalAgent、ProviderApi::Agy、模型选择与切换。
- `T/app/tests/native.rs:1280–1286`：AGY quota fixture。
- `T/ui/snapshots/mod.rs:682,706`、`T/ui/snapshots/usage.rs:385–467`：AGY source、quota 展示。
- `T/ui/views/context.rs:313–398`：外部压缩测试。
- `minicore-tui/tests/built_in_host.rs:547`：`ProviderApi::Agy` exhaustive match。

TUI feat `c748163` 相比 dev 的生产代码变化只有 `T/app/control/events.rs:32–33` 忽略 `SessionCreated` 的直接状态变更，以及 `T/app/control/mod.rs:70–75` 将其映射至 Session identity；无额外 extension 装配代码。

---

## 5. 其他潜在扩展模块快速扫描

### Team：业务工作流扩展，耦合较深

- `C/team/mod.rs:19–31` 公开 `AgentTool`、`TeamManager/ScopeManager`、schema、action；`C/team/tool.rs:29–38` 接受 `TurnCapability` 和共享 `TeamManager`。
- `C/turn_binding.rs:165–250,284–342` 已提供授权后的 Agent/Session 查询、创建、发消息、等待、取消、关闭、委派及输出读取能力，适合作为工作流 SPI 底座。
- `C/runtime_resources/resolver.rs:55–58,86–90` 直接匹配 `"agent"`；`C/runtime_resources/external_agent.rs:147–219,260–303` 还硬编码团队上下文、prompt、tail。
- 迁移要求：工具注册、跨 Turn 的 Host 级共享状态、Turn 级授权、prompt/context 贡献及可靠 cleanup；仅有 HookRegistry 不够。

### Local tools：工具扩展，耦合中等

- `C/local_tools/mod.rs:43–91` 已有 `LocalTools`、`LocalToolInvocationSink`；`:106–127` 的 `BoundLocalTools::bind_turn/tool` 是 crate 私有装配。
- `C/runtime_resources/resolver.rs:55–99` 固定本地工具识别、workspace 要求及绑定；`C/local_tools/mod.rs:138–175,216–264` 关联环境排除、输出 lease、执行记录和清理。
- `C/turn_binding.rs:56–90` 已公开 source、capability、环境排除、`register_tool_cleanup`，激活和过期仍由 Host 掌控。
- 迁移要求：工具 schema 注册、受限 workspace/环境/输出能力、Turn factory、可靠异步清理，以及 Host 统一审批策略。

---

## 6. 对第二阶段 ExtensionPackage 的直接设计输入

基于以上源码，建议将 `ExtensionPackage` 定位为**一组可选贡献及其生命周期的容器**，保留各能力独立的 trait，避免要求工作流包实现 ExternalAgentRunner，或要求 AGY 包实现全部业务扩展接口。

| 能力边界 | 首个真实消费者 | 支撑现状 |
|---|---|---|
| 包身份、source/provider 描述、配置校验及公开能力描述 | ext-agy、多后端 TUI | 现有封闭枚举与专属配置需要改造 |
| Host 级服务实例、reload 候选准备与共享状态 | AGY pool/cache、TeamManager | 可复用 preparer + PublishedConfiguration |
| 外部后端 Turn factory、compaction、quota、session close | ext-agy | 已有 runner/sink/DTO，缺组合及路由 |
| 工具声明和受权 Turn 绑定 | team、local_tools、AGY MCP | 已有 ToolSet、PreparedTurnBinding、TurnCapability |
| Prompt、Gate、Observe 贡献 | 业务工作流、AGY | Phase 1b 可复用，需消除私有 TurnHooks 跨 crate 访问 |
| 可靠 cleanup、session close、Host shutdown | AGY 子进程、本地命令、团队资源 | 不能依赖 best-effort ObserveHook |

**建议首要验收标准**：将 `acp/`、AGY profile/协议/专属配置/进程池/quota 解析迁至独立 crate 后，`host-core` 生产代码不再引用 `Agy*`、`crate::acp` 或 AGY 专属字段；CLI 和 TUI 通过相同的应用装配注册包；保留现有 Turn sink、审批、恢复、reload 及 shutdown 语义。随后再用一个只贡献工具和 Hook 的业务工作流包验证容器不依赖 AGY 的执行模型。
