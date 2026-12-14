> - **Source**: Reviewer `arch-reviewer` 两轮独立架构审查原始结论（Harness v2 审查 + v3 收敛复核）
> - **Recorded**: `2026-12-14` · **Status**: Verbatim archive (raw reviewer output)

## 第一轮：Harness 扩展机制 v2 独立架构审查（原文）

# Harness 扩展机制 v2 独立架构审查

**结论：方向可行，建议收缩第一阶段并修订几项基础契约后再定稿。** 最值得保留的是业务扩展与执行后端分离、UI 完全可选、Host 拥有业务事实、TUI 只解释声明式视图。当前方案最大的风险在于高估了现有审批、交互、观察恢复和持久化机制的可复用程度。

本次核对的源码基线：

- `minicore-host`：`261573f9887fe5b4a032ceb49a7a5d954bf62112`
- `minicore-tui`：`b2b2ecdc869b0ab97ce64f63e6879813bbde83ea`
- TUI `Cargo.toml` 当前固定的 Host revision 与上述 Host HEAD 一致。
- 全程只读，未修改文件或 Git 状态。TUI 已有 `docs/requirements.md` 未提交改动，未触碰。
- 以下 Host 源码位置以 `crates/` 为根，TUI 以 `src/` 为根。

## 一、Critical：必须在方案定稿前解决

### C1. AGY → MiniCore MCP 工具执行路径没有经过 Native 的 `ToolPolicy`

**证据**

- Host `host-core/src/runtime_resources/resolver.rs:174–194`：Native 执行绑定 `approval::Policy`。
- `host-runtime/src/tools/batch.rs:107–122, 200–267`：Native 工具在冻结的执行配置上完成策略判断、审批和调用。
- `host-core/src/acp/mcp/tools.rs:377–399`：AGY MCP 请求校验工具名、启用状态并构造 `ToolInvocation` 后直接调用 `tool.execute(...)`。
- `host-core/src/acp/permissions.rs:154–221`：AGY 审批由外部执行器发送 `session/request_permission` 驱动。
- `host-core/src/acp/mcp/tools.rs:80–101, 104–145`：ACP 与 MCP 调用关联允许参数精确匹配失败后退化为同名工具匹配，甚至生成 fallback ID。

**触发与影响**

仅将新 Harness 工具加入共享 Registry，就可能使其经 AGY MCP 调用时绕过 Host 本地策略。现有 ACP/MCP 关联用于展示、输出和历史投影，不能充当授权凭据。特别是同一工具的多个调用交错、审批参数与实际参数不一致、外部执行器没有发出权限请求时，无法证明批准与执行属于同一次具体调用。

**建议**

1. 在 Host 实际执行工具的边界统一处理权威策略，包括 Native、AGY MCP、未来由 Host 代理的外部 MCP 工具。
2. 冻结每次调用的工具身份、来源、参数、绑定权限和执行上下文；批准只适用于该调用。参数经过可变换 Hook 后必须重新校验和授权。
3. ACP 外部执行器自己的内置工具继续单独执行 `BuiltinToolsPolicy`。明确系统只能控制经 MiniCore 代理执行的工具，以及外部执行器实际遵守的 ACP 权限协议；不能承诺完全管控任意外部进程。
4. 实施前解决重复询问问题：由 Host 在实际调用边界拥有最终审批；若希望复用 ACP 已完成的审批，必须有可靠、一次性的调用绑定。现有模糊关联不得用于消除审批。
5. 保留 `ApprovalMode::Auto` 的既有用户授权语义，同时明确哪些能力属于独立的插件启动与资源授权，不能被普通工具的 `Auto` 自动授予。

**这是工具扩展开放前的硬前置条件。** 不应等到外部 Harness 已经接入后再补审批。

### C2. 外部 Harness 的安装/启动授权、工具审批和运行时 RPC 权限混在一起

**证据**

- `host-core/src/turn_binding.rs:22–121`：现有 `PreparedTurnBinding` 在 Turn 受理前准备，激活后授予真实权限，结束时失效，并绑定清理句柄。
- `host-core/src/control/mod.rs:290–337`：内部能力与外部连接的操作权采用不同授权路径；内部能力可走 `authority.check()`。
- `host-core/src/acp/profile.rs:121–192` 与 `acp/protocol/mod.rs:112–120`：现有外部进程启动具有专门的目录、环境变量处理和 `env_clear()`。
- `host-core/src/runtime_resources/approval.rs:145–166`：普通工具策略中的 `Auto` 会放行通过分类的执行请求。

**触发与影响**

如果扫描 `harnesses/*/harness.toml` 即可启动任意子进程、执行生命周期 Hook 或注入系统提示词，插件在第一次工具审批前就已经获得宿主用户进程权限。即使工具审批完善，Hook 和 RPC 也可能成为绕开策略的第二条执行通路。

**建议**

- 区分三层授权：**可信安装/启用 → 插件能力授予 → 每次具体操作的审批与生命周期检查**。
- 初版只允许明确启用、来自可信配置目录的可执行插件；工作区中的声明不能自行获得执行权。
- 外部进程按最小环境启动，显式允许必要的环境变量引用，隔离工作目录和读写范围，限制协议帧、输出、并发和存活时间。普通子进程隔离不能被描述为操作系统沙箱。
- `HostHarness` 只取得限域的上下文与能力接口，不直接取得 `Arc<Host>`、任意 `CallerContext`、凭据容器或通用内部操作能力。
- `harness.call` 必须按 Host 登记的方法和作用域分发，不能由插件或客户端自由指定 Host 内部方法名；后台 Hook 也不能继承一个永久有效的 operator 身份。
- 内置 Rust 扩展属于 Host 信任边界，进程内无法为任意阻塞代码提供可靠的强制中止；超时只能限制等待，不能宣称已经终止所有副作用。

建议首期只做声明式包与一个受信任内置 Rust 实现。外部可执行插件另立安全与生命周期设计。

---

## 二、High：当前方案存在的真实架构冲突

### H1. `harness` 改名会同时破坏配置解析、持久化恢复、配置指纹和公开接口

**证据**

| 范围 | 实际位置 |
|---|---|
| 后端来源、启动配置、外部会话引用 | `host-protocol/src/config/harness.rs:10–24, 53–82, 122–128` |
| Agent/Session 生效配置 | `host-protocol/src/config/mod.rs:336–377` |
| 严格反序列化宏 | `host-protocol/src/lib.rs:55–79` |
| Agent 配置补丁 | `host-protocol/src/config/patch.rs:14–46, 204` |
| 文件配置 `agents/*.json` | `host-core/src/config/directory.rs:177–185, 360–383` |
| 持久化 Agent 内联配置或文件指纹 | `host-core/src/storage/records.rs:17–28, 141–159` |
| 持久化 Session | `host-core/src/storage/records.rs:247–286` |
| 外部恢复 ID 对应执行来源 | `host-core/src/session/runner/harness.rs:354–367` |
| Provider 与 Agent 来源匹配 | `host-protocol/src/descriptions.rs:22–46`，`host-core/src/runtime_resources/resolver.rs:343–358` |
| 配额查询 | `host-protocol/src/usage.rs:343`，`host-core/src/agent.rs:96` |
| TUI 真实业务及跨仓测试 | `app/draft.rs:25–35`、`app/usage/query.rs:443`、`app/usage_tests.rs:300–424`、`ui/views/usage/overall.rs:140–191` |

特别要纠正一个容易误解的地方：配置目录的 `agents/*.json` 是声明；持久化 Agent 的 `configuration` 存在 `File { key, fingerprint }` 与 `Inline { name, config }` 两种形式。`SessionData.effective_config` 和 `external_session.harness` 则是另两处需要独立处理的持久化字段。

`configuration_fingerprint()` 使用序列化后的 JSON 字节计算；仅修改字段序列化名称也会导致指纹变化。`agent/persistent.rs:36–56` 会据此增加配置 revision 并保存。

**建议选择如下迁移策略：**

- Rust 类型与业务术语全面改为 `ExternalAgent*`。
- **保留 `AgentSource::Agy` 和 `"source":"agy"`**。它是实际执行后端类型，未来有第二种外部后端再增加枚举分支；当前没有证据表明必须增加一层 `External { kind }`。
- 对现有 schema v3，优先保持唯一的序列化字段名 `"harness"`，可通过 Rust 字段改名配合 `serde(rename = "harness")` 保持原格式。它属于历史执行器配置字段，新业务扩展放在独立命名空间。
- 如果用户要求磁盘和协议也彻底改名，需单独确认一次明确的破坏性格式升级方案。仓库 `docs/rules.md` 第一节第 5 条及 `SPEC.md:411–413` 明确禁止隐式迁移、旧别名兼容层和静默改写。**不要直接使用 `serde(alias)` 掩盖格式变化。**
- TUI `app/tests/harness.rs` 里的测试支架 `Harness` 与外部执行器术语无关，不能机械替换全仓字符串。

这部分应独立交付，避免与新插件框架、配置结构变化混在同一次改造中。

### H2. 单活跃 operator 成立，但操作权、连接存在和交互能力是三个不同事实

**证据**

- Host `control/mod.rs:167–210, 219–250, 256–288`：首个连接在空闲时取得操作权；释放和断线会留下 `operator = None`；已有只读连接不会自动晋升。
- TUI `host/remote.rs:184–230`：先设置访问密钥并启动网络监听任务。
- TUI `app/actions/host.rs:84–106`：收到异步启动成功消息后才释放本地 operator。
- `app/state.rs:134–135`：TUI 的 `can_operate()` 由握手初始值和 `remote.is_none()` 推导。
- `app/actions/host.rs:111–155`：停止远端或启动后故障都可能遇到 reclaim 失败，仍会刷新界面。
- `host-core/src/control/network.rs:53–73, 84–119`：换密钥、停止 override 会撤销已有网络连接。

**实际边界**

1. 远端以固定密钥在本地释放之前连入，会成为只读连接；随后本地释放，并不会自动授予该连接控制权。
2. 本地已释放、远端尚未接入时，无 operator。
3. 远端断线或换密钥后，可以再次出现无 operator 窗口。
4. TUI reclaim 失败后，`initial_info().can_operate` 仍可能为真；Host 最终会拒绝写入，但界面可能误报可操作。
5. 有 operator 的 CLI/RPC 调用方未必支持任何交互界面。

**建议**

保留单 operator，增加最小的**连接级交互能力声明**，例如支持 `approval/confirm/select/input/form` 的集合；同进程连接也走相同语义。能力只决定能否呈现和接收请求，不授予操作权限。Host 以当前有效连接和注册表为准，在回答受理时重新核验。

`/remote` 应确保移交顺序明确，处理提前连接与 reclaim 失败。允许短暂的无 operator 状态，不需要引入多端仲裁。重新接入时从权威快照恢复尚未结算的请求，保留原交互身份与截止时间。

### H3. 当前 `Interaction` 是 Turn 内工具审批，无法直接承载任意 Hook/RPC 发起的 Form

**证据**

- `host-runtime/src/interaction.rs`：当前 Runtime 等待绑定 ToolCall，只有 Approval。
- `host-core/src/observation.rs:195–219`：`PendingInteractionData` 强制包含 `tool_call_id` 与工具名。
- `host-core/src/session/runner/interaction.rs:28–80`：要求正在运行的原 Turn，已有待答请求时返回内部错误。
- `host-protocol/src/interaction.rs:22–38`：回答仅接受 `SessionRef + interaction_id + ApprovalDecision`。
- TUI `app/session/mod.rs:83–110, 367–395`：交互取 `pending_interactions.first()`，同时依赖 `active_turn_id` 和 `load_id`。
- `host-runtime/src/tools/batch.rs:436–449`：等待使用的是 Turn deadline；无 deadline 时永久 pending。`runtime_resources/resolver.rs:205–210` 与 `host-runtime/src/execution.rs:78` 表明默认生产执行选项没有独立审批截止时间。
- `host-core/src/session/runner/harness.rs:179–194`：AGY 用户审批等待依赖答复或取消。

**影响**

直接让 `on_session_open`、空闲状态下的 `harness.call`、后台业务任务复用该模型，会面临没有 Turn/ToolCall 身份、等待永不结算、并发问题被误报为内部故障等问题。

**建议先限定首期边界：**

- 原生工具审批保留 Host 专属语义和现有安全防护。
- 首期通用交互只支持有真实父操作的场景；可以先限定为运行中 Turn 的交互。独立 Harness 操作需要交互时，必须明确对应的操作所有者与终止路径，不能伪造 Turn 或 ToolCall。
- 通用交互按来源使用带标签的身份，例如 `ToolCall`、`HarnessOperation`，按实际来源携带身份字段。
- 首期保持每个父操作最多一个在途交互，冲突明确返回业务状态；如果将来确有并行需求，再引入按 ID 管理的集合。
- 将**用户回答**与**Host 结算原因**分离。用户可答 `accept / decline / cancel`，`timeout / unsupported / failed` 由 Host 产生；工具权限仍只允许合法的 `allow_once / deny`。
- `interaction.answer` 的成功仅表示原等待点已接收答复。结果、执行完成和保存状态继续分开报告。

尤其要警惕无前端时的等待：当前 Host CLI `host/src/app/cli.rs:16–25` 已明确 stdio EOF 不取消已受理工作，graceful shutdown 没有自动强制升级。没有独立截止时间的新增交互，可能阻塞整个退出流程。

### H4. “窗口溢出走现有 `events.resync_required`”与当前实现及规范直接冲突

**证据**

- 实际协议名为 `SubscriptionScope` / `EventCategory`，见 `host-protocol/src/observation.rs:8–43`。
- `host-core/src/observation.rs:397–456`：使用 `mpsc::unbounded_channel()`；发布时持有 subscriptions mutex，按订阅克隆事件。
- `observation.rs:477–509`：只在已知分发丢失或基线失效时终止订阅并发出 `ResyncRequired`。
- `host/src/rpc/server.rs:92, 186` 及 `rpc/client.rs:272, 370`：外部传输同样存在无界队列。
- `SPEC.md:1696–1708` 明确普通慢消费及完整状态版本跳号不构成重建理由，当前没有按容量丢弃的机制。
- TUI `app/tasks/catalog.rs:175–278` 和 `app/tasks/session.rs:27–36, 158–224`：存在 Host 全局订阅与驻留 Session 订阅，两者订阅当前全部五个类别。

**触发与影响**

如果 `StateEvent::Harness` 每次携带整份任意 JSON，繁忙插件的进度、列表和大面板数据可能同时进入 Host 订阅与 Session 订阅，重复克隆、排队和反序列化。慢消费会积累内存，不会自动触发设想中的窗口溢出恢复。仅将 TUI 消息通道设界也不能根治上游队列积压。

还有一个隐藏问题：`ObservationEvent::category()` 当前将所有 `State` 归为 `State`，其余未单独匹配的 `Activity` 归为 `Completion`。直接添加新枚举分支可能造成错误订阅和意外流量。

**建议**

1. 首期没有持续状态消费者时，不接入观察流；命令直接返回结果即可。
2. 有真实动态视图后，优先采用**按需快照 + 轻量、可合并的变更通知**，采用独立可选类别，如 `EventCategory::Harness`，避免所有现有观察者被动订阅。
3. 每个业务作用域只保留最新可读状态。定义 payload 大小、行数、深度和更新频率边界；可替换的状态通知在进入无界队列前合并，中间版本允许跳过。不能丢弃审批、执行结果等不可替换事实。
4. 只选一条 TUI 消费路径：例如首期由已有 Host 订阅额外订阅该类别，Session 路径不重复订阅。若状态大量增长，再引入更精确的订阅过滤。
5. `events_subscribe` 现有策略是先登记、后取各所有者基线，见 `host-core/src/host/observation.rs:24–110`。Harness 可沿用此顺序，确保“订阅建立与快照读取交错”不会丢失更新。
6. `resync_required` 代表旧订阅已经结束，必须先重订阅再恢复可见状态；连接结束也需要独立恢复。TUI 当前普通错误/EOF 不会按 `ResyncRequired` 的路径自动恢复，见 `app/tasks/catalog.rs:240–274`、`app/ops.rs:112–127`。

### H5. 生命周期 Hook 即使“锁外执行”，仍可能产生重入死锁、过期提交与重复副作用

**证据**

- `host-core/src/control/mod.rs:328–369`：受理时明确按连接注册表 → 单个直接 owner 的顺序加锁。
- `host-core/src/configuration.rs:235–252, 301–317`：Native 与外部执行器的准备阶段都要核验资源发布 revision。
- `host-core/src/session/runner/mod.rs:147–167`：准备期间删除和 Host 停止可以中断候选工作。
- `host-core/src/session/query/context.rs:30–68`：压缩后的提示更新发生在 Session 锁内。
- `host-core/src/acp/runner.rs:76–95`：实例槽位锁在构建外部提示、检查启动指纹及管理外部实例期间持有。
- `host-core/src/turn_binding.rs:69–121`：已有真实激活和清理边界。

**风险**

- Hook 在资源准备阶段执行写操作，随后配置冲突导致 Turn 未受理，却已产生外部副作用。
- `before_turn` 同步等待同 Session 新 Turn 完成，当前 Turn 又等待 Hook 返回。
- `on_compact` 回调要求使用原 Session 或 ACP 槽位，触发不可重入等待。
- 超时后插件迟到结果覆盖新 Session 状态，或旧插件生成的操作继续使用已撤销权限。

**建议**

明确区分：

| 类型 | 允许行为 | 失败处理 |
|---|---|---|
| 准备阶段贡献 | 纯计算、读取受限快照，生成候选 prompt/spec | 拒绝候选，保留旧发布 |
| 执行前策略 | 受理后检查、缩小权限、提出交互 | 涉及安全的检查失败时拒绝执行 |
| 执行后通知 | 消费已经确认的事实 | 独立报告故障，不逆转既成结果 |

业务锁内只捕获事实或提交结果；锁外执行插件代码；返回提交前核验原作用域、运行实例、激活状态和必要 revision。禁止同步重入等待同一串行执行链。插件进程停止、超时、异常退出、未完成清理要接入现有生命周期屏障。

建议首期只保留真正有消费者的少数观察型事件，避免立即实现七组可变换 Hook。

### H6. `harness.call` 的受理、等待、取消和去重语义尚未定义

**证据**

- `host-protocol/src/catalog.rs:29–107`：Host 方法按静态目录登记 `Query / Command / Delivery / Subscription` 与访问要求。
- `host/src/operations.rs:300–315`：有具体类型化实现路径。
- `host/src/rpc/server.rs:68`：取消等待不能撤销已由 Host 接受的工作。
- `SPEC.md:52, 1042–1048`：`operation_id` 仅是关联身份，不能保证恰好一次执行；取消原操作要求精确定位目标。

**建议**

- 首期将 `harness.call` 一律作为 `Command + Operate`，Host 固定登记方法名、参数契约与允许的作用域。
- 目录与状态只读查询使用明确的 `Query + Read` 入口；不让插件声明一个布尔值就将任意代码认定为安全查询。
- 明确分为短操作即时结果、长操作受理与后续结算。首期不需要长操作就不要新增通用任务系统。
- 已受理的写操作必须由 Host 持有到结算。RPC 超时、客户端断线、TUI 放弃等待应显示“结果未知”，不能自动重发。
- 若有确切业务取消需求，使用原业务对象和目标操作 ID 定位；取消请求自身有独立操作 ID。不能将关闭面板等同于取消业务工作。
- 对依赖用户选中某个状态行的变更，传稳定行 ID 和必要的 `expected_revision`，由业务 owner 原子检查或按当前事实重新验证。

### H7. Harness 托管 Agent 缺少卸载、配置来源和历史恢复契约

**证据**

- `host-core/src/storage/records.rs:141–179`：配置来源仅有 `File` / `Inline`。
- `host-core/src/host/persistent.rs:36–59`：缺失文件声明或重复 key 会阻止验证。
- `host-core/src/agent/persistent.rs:24–58`：文件来源必须重新找到对应定义。
- `host-core/src/host/configuration.rs:164–186`：先发布 Host 配置，再逐个应用 Agent 变更；不存在跨对象全局事务。
- `host-core/src/host/configuration_directory.rs:212–264`：Agent 按 key 对齐、创建或更新，各自可能失败。

**触发与影响**

简单将 Harness Agent 合并进 `loaded.agents`，卸载包、改名或加载失败后可能导致下一次 Host 启动找不到旧 Agent 声明。若改成 inline，则来源丢失，插件升级难以区分用户修改与插件托管内容。

**建议**

- 第一阶段只提供 **Agent/Role 模板**，用户显式创建普通 Agent，独立保存，不随包卸载。
- 真正需要长期托管时，再引入稳定的 `HarnessManaged { harness_id, key }` 来源，并覆盖启动、更新、卸载、禁用、恢复、用户修改及重复 key 规则。
- 包缺失时，已有历史必须可读，依赖缺失的执行明确不可用；禁止自动删除、自动改绑或静默创建新 Agent。
- 区分 `required` 依赖与独立可选贡献。配置明确引用的工具或关键插件准备失败时，不能声称 reload 成功；未被依赖的可选包可以隔离失败并由目录报告。
- 保留现有 Host 发布与 Agent 逐项应用的部分成功报告，不能承诺跨所有 Harness 和 Agent 原子更新。

---

## 三、Medium：L1 和内核落地时易遗漏的细节

### M1. ToolRegistry 要覆盖工具发现、普通执行和压缩三条路径

`runtime_resources/builder.rs:143–152` 静态获得工具定义；`resolver.rs:55–104` 绑定真实工具；`resolver.rs:297–319` 在压缩时重新取静态工具定义，且不绑定可执行工具。

只改普通 Turn 的 `bind_tools()` 会导致扩展工具配置不能通过准备，或普通 Turn 成功、压缩失败。

建议复用现有 Runtime `ToolSet` / `ToolSetBuilder`，在 Host 资源层补充统一的工具定义和按 Turn 绑定能力，给三条路径使用同一份定义。工具目录变更只影响新的绑定，不改变已冻结的模型请求。

另有真实命名限制：`host-runtime/src/tools/types.rs:151–164` 规定工具名最多 64 字节，只允许 ASCII 字母数字、`_`、`-`。不能直接将 `harness_id.method` 用作模型工具名；需确定无冲突的合法公开名并保留来源映射，拒绝碰撞。核心 `read` / `agent` 等名字必须保留，否则 `approval.rs:45–124` 的名称分类可能误把扩展工具当作内置工具。

### M2. `PromptContributor` 不应成为每次模型请求都执行的动态插件链

`runtime_resources/prompt.rs:33–45, 82–103, 313–341` 已分离冻结的前缀、惰性 Session 上下文、每步历史投影和 team tail。`runtime_resources/harness.rs:109–158, 299–340` 还分别处理 Native 前缀与外部字符串前缀。`acp/runner.rs:79–95` 将系统提示纳入外部进程启动指纹。

建议：

- 插件静态提示在配置准备或 Session 前缀首次绑定时确定，排序稳定，按预算纳入。
- 可选片段超预算时显式给出省略原因；安全策略和 Host 必需指令不能被插件挤掉。
- 动态状态只通过受限的运行时上下文或按需工具获取，保留历史索引映射，不能修改既有历史或每步重写前缀。
- 成功压缩后的刷新沿用原路径，保留 Role 与 instructions 独立继承规则。
- 外部执行器不支持 `systemPrompt.append` 时明确报告该贡献未生效；不能默默改塞进用户输入或不相关工具说明。

尤其要明确：**插件提示的缓存寿命与插件执行权限的寿命不同。** 前缀可能仍描述旧工具，但撤销的能力不能继续执行。

### M3. TUI 现有命令模板已经动态加载；`command.list` 不足以替代原能力

**证据**

- `app/templates.rs:17–76, 90–173`：运行时读取 `commands/*.md`，支持 front matter、参数提示、带引号参数、位置参数、默认值及 `$ARGUMENTS`。
- `app/actions/host.rs:222–241`：reload 后重新加载模板。
- `app/keys/composer.rs:253–323, 353–368`：`/cmd`、核心命令、普通提示、未知命令和 Inbox 编辑具有不同语义。
- `app/commands.rs:397–425`：动态模板已参与命令筛选和碰撞处理。

将其称作“硬编码模板”会低估迁移成本。`command.list` 如果只返回 metadata，TUI 将没有模板正文和展开能力；如果返回全部正文，则增加本地模板暴露和无用传输。

建议 Host 接管模板发现与展开，提供 `command.list` 和无副作用的 `command.expand`，或者将展开作为同一命令执行协议的明确结果分支。TUI 获取展开后的文本，再走原有发送流程，保留 `MessageId`、草稿及 F8 未确认发送机制。

必须防止另一条风险：目录未就绪、插件命令失效或 RPC 失败时，已识别的插件命令及参数不能退回普通 prompt 发送给模型。保留核心快捷键、核心命令优先与 `//` 显式转义。不要把现有 `templates.rs:61–73` 读取失败静默转为空列表的行为复制到 Host。

### M4. `Overlay::Interaction` 直接覆盖当前 Overlay 会破坏现有审批体验

**证据**

- `app/keys/mod.rs:43–85`：全局按键优先于 Overlay，随后 Sidebar，最后才是当前 Session 内联交互。
- `app/keys/mod.rs:90–149`：审批拥有输入保护期、提交防重、按键吞噬和 `apply_patch` 分页审阅。
- `app/keys/overlay/sidebar.rs:20–32`：Sidebar 的 Composer 焦点下保留审批路由。
- `app/actions/input.rs:211–258` 与 `app/ops.rs:564–580`：保存 `turn_id/load_id/interaction_id`，旧请求失败不能解除新交互的 submitted 状态。
- `app/tests/native.rs:458`、`app/tests/editor.rs:767` 已有相应行为测试。

建议保留 `Session` 中唯一的待交互事实，L1 统一请求内容和答复组件。原生审批继续内联；需要复杂编辑的 Input/Form 可以使用 Sheet，但只保存本地编辑状态和当前交互引用，不复制另一份待答真相。

`/remote`、全屏视图、Sidebar、后台 Session 收到新交互时，应按原界面栈和焦点策略展示提示，不能无条件抢占。`Esc` 在 Approval 中维持拒绝，在 Form 中表示取消，在纯视图中只关闭视图。

### M5. Sidebar 需要明确“选择对象”和“操作对象”，`FilterList` 只解决导航

**证据**

- `app/filter_list.rs:30–43` 保存过滤文本、选中索引、滚动状态。
- `app/overlay/sidebar.rs:25–50` 同时保存 `TaskFocus`、`selected_target`、实际 rows、详情状态及命中区域。
- `app/keys/overlay/sidebar.rs:20–72` 当前以 `is_tasks` 二分业务逻辑，第三类 Sidebar 不能直接落入原 Sessions 分支。
- `app/mouse/sheet.rs:138–147` 双击确认通过行索引和时间判断。

扩展列表更新时，第一次点击与第二次点击之间若行顺序改变，按旧索引确认可能执行另一行的操作。

建议所有动态行具有稳定 `item_id`，以 ID 恢复选择；刷新后选中项消失则清除或重新选择，显式失效旧点击确认与命中区域。操作绑定视图实例、作用域、项目 ID 和必要版本。首期先做 Flat List Sheet，验证焦点、鼠标、重排、错误恢复和异步动作，再做 Sidebar 和树。

### M6. `ToolResult.presentation` 必须覆盖实时、历史及恢复三条路径

**证据**

- `host-runtime/src/history.rs:59–65`：实际结果存储为 `ToolResultHistory`。
- `host-core/src/observation.rs:120–130`：`ToolResultData` 是面向观察消费者的投影。
- `host-core/src/acp/projector.rs:318`：外部执行器也独立生成历史结果。
- TUI `app/control/events.rs:171`、`transcript/history/records.rs:73`、`transcript/tool_call/parse.rs:128–141`：实时与历史路径都会组装工具卡片。

建议先定义 presentation 的权威来源。能从已保存工具结果与静态声明确定性重建时，直接投影；如果确有历史时点独有的展示数据，再保存有界的可选结构。不建议仅在实时事件中增加字段后宣称已支持完整恢复。

核心执行 outcome 必须由 Host 决定。插件不得用标题、颜色、徽章或摘要把 `Denied/Failed` 显示成成功。保留查看原始输出入口；展示结构不进入模型输入，不重复保存完整 Diff，所有展示文本必须走现有终端净化与宽度处理。

### M7. 插件存储目录关系到删除、Memory 模式、分支和恢复

`host-core/src/storage/objects.rs:399–429` 的 `delete_closed()` 明确只允许 `session.json`、`history.jsonl`、`tree-index`。在 Session 目录下增加任意扩展子目录都会返回 `DirectoryNotEmpty`。

建议分开配置包目录和业务数据目录：

```text
config/harnesses/<id>/...       # 安装内容与配置
data/extensions/<id>/...       # Host 管理的插件数据
```

存储访问应由 Host 提供受作用域约束的接口，使用现有安全目录处理和权限边界。Session 删除要由 owner 协调显式清理，处理正在写入、清理失败、部分删除和重启恢复。Memory Session 的数据保持内存生命周期。

还需提前确定 `/tree` 和 `/fork` 语义：`session/transcript/tree.rs:149–228, 262–294` 表明分支切换可以保留原 Session ID，fork 则复制所选历史。普通 Session KV 不会自动随历史回滚。依赖会话分支的插件数据应使用相应历史锚点或可重建投影；首期默认不复制、不回滚独立 KV，并写清这一点。

---

## 四、协议简化建议：首期无需五套完整机制同时落地

| v2 组件 | 建议 | 理由 |
|---|---|---|
| `harness.list` | 保留 | 包身份、启用状态、加载故障、贡献目录需要统一发现入口 |
| `ui.contributions` | 首期合入 `harness.list` 的可选静态描述，或通过请求参数选择包含 | 同一份配置发布、相同生命周期，没有必要维护两个一致性来源 |
| `command.list` | 保留为跨来源目录；如首期只有 Harness 命令，可先作为目录投影 | 核心 TUI 命令仍由 TUI 保有，Host 管理共享模板与业务命令 |
| `harness.call` | 保留，限定注册方法、明确受理和副作用 | 后端业务操作需要独立入口 |
| `harness.state.get` | 有持续变化视图时再引入 | 一次性结果和静态描述没有长期状态同步需求 |
| Harness 事件 | 初期只提供必要的状态变更通知 | 不必同时实现 `StateEvent::Harness` 与任意 `ActivityEvent::Harness` |
| 通用交互 | 首期限于简单且有明确 owner 的 Confirm/Select | 复杂输入和表单另增阶段，审批边界保留 |
| `presentation` | 由第一个自定义工具实际需求驱动 | 初期可用通用结果展示 |
| MCP Client、外部进程桥接 | 与首个 L1 闭环分离 | 引入独立信任、进程管理与双向 RPC 复杂度 |

另一个重要缺口：**`{ revision, payload }` 本身无法让通用 TUI 渲染任意业务 JSON。** 必须定义最小的 L1 视图数据契约，例如列表行、标题、次级文本、稳定 ID、有限的状态枚举和动作引用。Harness 自己将业务对象投影到该契约。TUI 不应认识业务字段，也不应执行插件提供的脚本、表达式或任意 JSONPath 解释器。

---

## 五、版本化扩展状态：建议向用户这样解释

**版本化扩展状态，就是 Host 为某个 Harness 的当前可观察业务数据附上一个递增的修订号，让客户端知道哪份数据更新、哪些操作已经过期。**

举例：一个代码审查 Harness 管理待处理问题。

```json
{
  "harness_id": "review",
  "scope": {
    "kind": "session",
    "agent_id": "...",
    "session_id": "..."
  },
  "revision": 12,
  "payload": {
    "items": [
      { "id": "issue-7", "title": "补充回归测试", "status": "open" }
    ]
  }
}
```

用户打开面板，TUI 发出版本 12 的读取请求。读取尚未返回时，Agent 已经处理了一个问题，Host 将状态更新到版本 13。TUI 随后收到版本 13 的新状态，又收到之前较慢的版本 12 回包。修订号使 TUI 可以丢弃旧回包，避免已处理问题重新出现。

如果用户根据版本 12 选择“关闭问题”，而该问题已经发生变化，Host 也可以通过 `expected_revision` 或重新验证目标拒绝过期操作。

**单客户端仍然需要处理这些顺序问题。** Agent、后台任务、工具和异步请求都会并发产生变化；操作端数量并不能消除异步竞争。

### 真正需要版本的场景

- 持续变化的任务列表、审查面板、工作流进度。
- 后台执行可以修改的共享状态。
- 断线再连接、远端交接后需要恢复的当前状态。
- 用户根据旧列表或旧选择执行可能失效的动作。

### 不需要版本的场景

- 静态 prompt、技能文档和命令说明。
- 单次 `/review` 直接返回的一份报告。
- 一次工具调用的最终展示卡片。
- 一个独立 Confirm 或 Input 请求，其身份和生命周期已经由交互 ID 管理。
- 没有持续观察消费者的内部 KV 数据。

### 最小正确语义

1. 修订号属于特定的 Host 运行、Harness 实例和业务作用域；`host_id` 单独不足以区分重启。复用现有 `host_incarnation`，插件重载若允许 revision 重置，还要区分发布实例，或在相同有效作用域内保持单调递增。
2. 相同版本代表相同已发布状态。先更新权威状态，再通知观察者。
3. 完整快照允许跳号；收到版本 15 时无需补齐版本 13、14。
4. 如果只收到变更通知，保留最高目标 revision，合并读取请求；读取在途时出现更新，完成后只补取必要的新快照。
5. 区分加载中、成功、无状态、插件未启用、读取失败和过期状态。
6. 业务状态 revision、协议 schema 版本、插件发布版本、配置 revision 和持久化格式版本各自解决不同问题，不能混用。

**不要求保存每一版本、全局事件序号、永久事件回放、事务日志或独立数据库。** 如果每个操作都只返回一次性结果，整个机制可以暂时不实现。

---

## 六、纯 Host / 无 UI 运行契约

建议把下面的行为写成正式规范和验收表：

| 场景 | Host 行为 |
|---|---|
| Harness 无 `ui` 声明 | 正常加载和执行，不创建 UI 资源或订阅 |
| 有 UI 声明、无人消费 | 仅保留必要的静态声明；不构建隐藏视图，不启动渲染定时器 |
| 无 operator 或当前调用方不支持请求类型，新发起可选交互 | 立即返回 `Unsupported`，执行明确声明的非交互分支 |
| 无交互能力且该步骤必须获得人工输入 | 明确阻塞原因并终止该步骤，或仅在明确授权的等待模式下进入有期限等待 |
| 已发布交互遇到 `/remote` 移交或断线 | 保留原请求至截止时间，允许新 operator 恢复并回答，不重置期限 |
| `client_ui` 命令在 headless 环境被调用 | 返回 `Unsupported` 或预先声明的等价文本/结构化结果，不伪造展示成功 |
| 进入工具权限审批且没有可用审批端 | 缺省拒绝执行或明确返回无法取得审批；不允许插件 fallback 自动同意 |
| 用户取消、父操作结束、Session 关闭、Host 停止、插件退出 | 由原 owner 原子结算并清除等待，迟到答复无效 |
| 状态读取失败 | 保留真实故障，已有旧数据标记过期，不回退为 0 或空列表 |

注意当前 CLI 主要承担 stdio/WSS 服务启动，不具备通用交互式命令前端。若用户还需要 `minicore-host harness run ...` 这样的独立命令行入口，应单独确认其范围。Host API 支持 headless 不自动等价于已交付 CLI 命令执行器。

---

## 七、推荐的 Phase 0 → Phase 2

### Phase 0：命名与不可回退的架构边界

- Rust 和产品术语改名，单独确认 JSON 格式兼容决策。
- 明确可信包目录、启用方式、命名空间和有限能力。
- 将包发现、解析、校验、发布接入 `host.reload` 候选流程，前置校验与真实发布结果分开。
- 固定审批、受理、交互能力和取消权威边界。
- 验证现有 AGY 恢复、配额、持久化内联/文件配置、外部执行器压缩及旧 Session 读取。

### Phase 1：用一个真实业务 Harness 跑通最小闭环

建议选一个内置的 `review` 或 `checklist` Harness：

1. 提供静态提示/技能、一个模板命令和一个 Host 业务命令。
2. 通过类型化目录与 `harness.call` 实现查询或明确的短操作。
3. 纯 Host 能直接得到结构化结果和可读摘要。
4. TUI 使用 `HarnessSheet + FilterList` 展示相同结果，支持选中稳定项目并回传动作。
5. 可选加入一项 Confirm/Select，验证无交互能力、超时、取消和 `/remote` 交接。
6. 如果第一个业务例子确有后台持续更新，再增加最小 revision 快照和变更通知。

这一步可以验证完整的 **配置 → Host 执行 → headless 结果 → 可选 TUI 呈现 → 动作回传 → 错误恢复**，同时避免被外部进程、通用表单和树形 Sidebar 拖住。

### Phase 2：按真实需求扩展

建议再按独立验收单元排序：

1. 统一 Host 工具授权边界、工具定义与 Turn 绑定、压缩路径。
2. 动态状态消费者、Footer、Sidebar、复杂交互及工具展示。
3. 持久化 KV 与数据生命周期、真正的托管 Agent。
4. 外部 MCP Client、外部插件进程及有限 Hook。
5. L2 仅记 Backlog，不提前设计 Rust 动态库 ABI、客户端插件 SDK 或 Web 渲染层。

---

## 八、建议设为设计验收门槛的回归场景

以下场景应使用真实 Host、可控边界及事件/屏障驱动，避免通过 `sleep` 构造时序：

- **迁移**：既有 `source: agy` 的声明、inline Agent、Session 和外部恢复 ID 在改名后保持可读，指纹不因纯代码重命名无故改变。
- **审批**：Native 和 AGY MCP 同一工具在 Ask 模式下都不会未经批准执行；拒绝、缺少权限请求、实际参数变更、同名并发调用都不误用审批。
- **交接**：远端提前连接、释放后尚无 operator、已有审批时换密钥、新 operator 恢复、旧回答迟到、reclaim 失败。
- **Headless**：无客户端、不支持 Form 的客户端、stdio EOF、交互等待期间 shutdown，所有新增等待均有明确结算路径。
- **观察**：订阅建立与快照交错、快照晚于通知、重复 Host/Session 消息、订阅结束、旧消息迟到、慢消费者与大负载。
- **资源更新**：准备期间 reload、插件退出、旧 Turn 继续执行、新 Turn 使用新资源，压缩前后提示与工具保持一致。
- **持久化**：禁用或移除包、Session 删除及清理失败重试、Memory 回收、树切换和 fork。
- **TUI**：表单编辑时来审批、窗口缩窄、列表重排发生于双击之间、后台 Session 交互、已提交请求迟到失败、命令目录故障导致的提示误发防护。

可在既有测试 `host-core/tests/suite/scoped_observation.rs:1046`、`resource_resume.rs:223`、`tool_cleanup.rs:890`、`host_shutdown.rs:673`，以及 TUI 的 `app/tests/remote.rs:31,168,339`、`native_tools.rs:29,131`、`native.rs:458` 附近增加对应覆盖。

**审查局限：** 本次为源码与设计契约审查，没有执行构建、集成测试、真实 AGY/MCP 进程或网络时序复现；文中竞态及授权风险依据代码执行路径推导，未声称已经复现。外部 MCP 官方规范检索本次未取得可用正文，因此没有把具体的 MCP 版本或能力声明细节作为已核验事实。

**最终建议：同意架构方向，暂缓原 v2 全量方案。** 第一轮集中确认三个决策：现有 JSON 字段是否保持唯一旧序列化名称、是否将首期交互限制在有真实父操作的范围、是否接受先交付内置 Harness 的 headless + Sheet 闭环。确认后再展开工具统一授权、动态状态和外部插件生命周期的详细设计。

---

## 第二轮：v3 精简版复核收敛意见（原文）

**整体已收敛，我同意 v3 的架构方向，建议采用 (a)：C1 放在 Phase 2a，作为开放模型工具扩展的硬门禁。** 但还有三处需要在最终报告里修正，否则会与现有协议或生命周期契约冲突。

## 1. 最小协议面与 L1 View Schema：同意，修正 RPC 权限分派

### High：同一个 `harness.call` 无法直接同时登记两种访问要求

Host `host-protocol/src/catalog.rs:23–50` 中，每个 `Method` 对应唯一的 `MethodDescriptor`，其中 `interaction` 和 `access` 是静态确定的。`host/src/operations.rs:26–35` 同样使用静态 `Operation::METHOD`。

因此，“`harness.call` 内部只读方法走 `Query + Read`、写方法走 `Command + Operate`”需要额外设计动态权限分派机制，与精简目标冲突。

建议首期固定为：

| 方法 | 协议分类 |
|---|---|
| `harness.list` | `Query + Read` |
| `command.list` | `Query + Read` |
| `command.expand` | `Query + Read`，限纯文本展开 |
| `harness.call` | `Command + Operate` |

首期即使是只读的 `review` 业务动作，也可以要求当前 operator 发起。单活跃操作端下没有明显损失。将来出现需要只读观察连接主动执行业务查询的真实场景，再考虑独立 `harness.query`。

`command.expand` 不允许启动进程、调用 Hook、执行 Shell 或写入业务状态，否则它也不能再分类为纯查询。

### Medium：补齐两个投影原语的动作契约

`List` 和 `Detail` 已经足够验证 L1。建议仅补充：

- `actions` 使用有限的 `{ id, label, enabled, disabled_reason? }` 描述。动作 ID 由 Host 注册并解析，客户端不得通过展示结构自由指定 RPC 方法、命令行或任意 Host 操作。
- `List` 的 `item.id` 在当前视图内唯一且稳定；`Detail.sections` 使用明确的带标签联合类型，限制文本长度、条目数，沿用 TUI 文本净化。
- `harness.call` 返回**业务结果与可选 `view` 投影**。无 UI 消费者仍可获取完整业务结果；声明式 `Detail` 可以供未来 CLI 复用，但当前 Host CLI 尚没有该渲染入口，不宜承诺已经天然支持。
- 模板目录与静态视图优先复用 Host 配置发布 revision。动态状态 revision 后置，不必为了首期的静态目录再造版本体系。

## 2. C1 排期：选择 (a)，但作为独立安全问题立即登记

**建议 Phase 2a 实施，Phase 0 明确禁止跨越该边界。**

现有 AGY MCP 直接执行工具的问题有真实源码依据，但 Phase 1 如果只增加受信任内置扩展、纯模板展开、操作者显式触发的短业务操作，且不扩展模型可调用能力，就没有必要把整条工具审批改造绑定到首个 L1 闭环。

应在 Phase 1 写下明确的准入条件：

- 不给模型注册新工具或新增绕行调用入口。
- 不允许 `harness.call` 代为执行任意工具、Shell 或调用内部 Host 操作。
- 不启动第三方插件进程，不接入可变换参数或具有执行副作用的 Hook。
- 静态提示和技能来自明确启用的受信任包，不扩大执行权限。

同时，C1 作为**既有安全边界缺口**独立跟踪，可以与 Phase 1 并行修复。Phase 2a 的验收必须覆盖未经 ACP 权限请求的 MCP 调用、参数不匹配、同名并发、拒绝后重试等情况。

只要 Phase 1 标杆突然需要代理工具执行，就立即将 C1 前移为该功能的前置。

## 3. External Agent 改名：同意默认策略，补两个限定

### 第一，保留唯一的原序列化键名可行，但不能提前保证所有字节完全不变

`#[serde(rename = "harness")]` 在此用于固定单一正式格式，符合仓库禁止旧别名兼容层的要求。保留 `AgentSource::Agy` 也合理，建议统一术语为：

- 产品类别：`External Agent`
- 具体执行后端：`AGY`
- UI：`External Agent (AGY)`
- 新业务扩展：`Harness`

但保持序列化结果不变还取决于字段顺序、默认值、省略条件，以及嵌套结构。`storage/records.rs:24–28, 147–159` 根据序列化内容生成指纹。

因此建议最终报告表述为：**以保持现有序列化格式和配置指纹为迁移目标，通过旧数据 fixture 与指纹回归测试验证。**

别漏掉 `AgentConfigPatch` 的 `NullablePatch` 三态、`ExternalSessionRef.harness`、配置目录 `AgentFile`；`QuotaAgentTarget` 也需要同步 Rust 改名，但它主要是 Host → ResourceResolver 的内部传递对象。

### 第二，schema v4 不能笼统代表所有格式升级

`storage/records.rs:17–21` 将对象存储 schema 和历史 schema 分开。配置目录解析、RPC DTO、持久化对象、历史记录也各自有不同边界。若用户选择彻底改名，需分别说明受影响的格式、升级或显式拒绝方案，不能仅提升一个 `SCHEMA_VERSION` 就宣称完成迁移。

新增 `host.json.harnesses` 时还需注意 `config/directory.rs:56–57` 的严格解析及 `HostConfig` 指纹：空配置应保持原有无扩展配置的序列化结果。建议先以独立 `harnesses/` 包目录为主，`host.json.harnesses` 仅在需要明确启用或 Host 级配置时加入。

## 4. 单 operator 与 headless 交互：同意，修正 graceful 和时限语义

### High：graceful shutdown 不能直接结算所有已有等待

重新核对了 `SPEC.md:277, 290`，现有契约明确规定：

- `draining` 期间已接受工作继续，已有交互仍可回答。
- `stopping/force` 才停止活动执行，进入必要清理。
- `control/mod.rs:390–398` 的执行许可也区分这两个阶段。

建议改为：

> graceful 期间拒绝新独立业务入口，已有交互继续接受有效回答并遵守原截止时间；父操作终止、超时、force 或进入实际 stopping 时，由原 owner 原子结算未完成等待。

这样保留原有退出契约，也能确保新增 Harness 交互不会导致无限等待。

### High：短 RPC 的客户端等待时限与用户交互时限需要协调

`host-protocol/src/connection.rs:5–23` 默认客户端等待时限为 **30 秒**，TUI `app/tasks/mod.rs:141–143` 使用默认 `CallOptions`。

如果 `harness.call` 同步等待一个允许用户思考两分钟的 Confirm，TUI 将在 30 秒先报结果未知，但 Host 仍持有待答请求。

首期有两个合理选择：

- 标杆 Harness 先只做短操作，Confirm/Select 中需要等待较久的场景后置。
- 如果首期确实需要交互，明确父操作的有界等待、客户端等待预算及断线后的可观察结算路径。交互生命周期不能依赖调用方 Future 是否仍在等待。

### Medium：连接能力声明需覆盖三种实际入口

`host/src/rpc/server.rs:34–54` 目前 stdio 初始化接受空参数，网络初始化严格接受 `access_key`；`host/src/client/connection.rs:48–52` 同进程直接 `host.connect()`。三处都需要纳入能力声明，缺省未声明表示不支持新增交互种类。

原生工具审批的现有客户端契约需要单独评估，不能因为缺少新增能力字段就突然使所有既有审批调用方失效。优先明确新 Harness 通用交互的能力要求，原有 Approval 的变化作为单独的兼容性决定。

最后，保留已发布交互与新交互的区别：**新请求遇到无可用交互端可以立即 `Unsupported`；既有请求遇到 `/remote` 交接不能立即判为拒绝或取消。**

---

**最终确认：同意 v3 精简版进入用户交付。** 我建议只在定稿时明确以上三项硬修正：

1. 四方法方案下 `harness.call` 固定 `Command + Operate`。
2. C1 采用 Phase 2a 硬门禁，Phase 1 不引入任何模型工具或间接执行能力。
3. 明确 graceful 保留已有交互，以及客户端等待和业务交互截止时间的区别。

其他调整属于实现契约补充，无需再扩展第一阶段架构范围。此次复核仍为只读源码审查，未运行测试或修改仓库。
