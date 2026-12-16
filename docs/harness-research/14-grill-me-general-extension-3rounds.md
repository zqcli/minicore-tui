# MiniCore `0.21.0` 通用扩展生态架构三轮 “Grill Me” 原始对抗问答归档

> - **Purpose**: 完整留存主架构师与独立审查者 `grill-v021-reviewer` 围绕 `0.21.0` 通用扩展生态（静态热开关、外置进程插件、协议级 L1 UI、非 Driver 纯扩展一等公民）开展的三轮源码级架构对抗问答与终审裁决。
> - **Baseline**: `minicore-host 0.20.0 (2a0af49)` · `minicore-tui 0.20.0 (641a0ba)` · **Target**: `0.21.0` · **Updated**: `2026-12-16`
> - **Related**: 正式设计报告见 [13-general-extension-architecture-v021.md](13-general-extension-architecture-v021.md)

---

## Round 1：初版草案（v1）

我们要就 MiniCore 下一阶段扩展架构升级（建立在当前已交付 `0.20.0` 基线 `minicore-host@2a0af49` 与 `minicore-tui@641a0ba` 之上）进行多轮 **Grill Me（拷问式架构评审）**。全程严格只读，切勿修改任何文件或运行任何 `cargo` 命令。

### 用户明确需求总览
1. **双模式并存的扩展运行体系**：
   - **模式一（内置静态 Rust 扩展 + 运行期热开关）**：保留现有 Cargo feature 编译裁剪（如 `ext-acp`、`ext-agy`），同时支持在 `host.json` 中通过配置热开启/热关闭已编入扩展，配合 `/reload` 免退出、免重编 Host 生效。
   - **模式二（纯外置非 Rust 插件）**：免重编 Host，支持 Python / TS / Go / 独立二进制编写插件并支持修改后热更新；同时覆盖轻量外部适配器（复用 `ext-acp` 高速协议桥）和纯外置进程插件（语言无关，提供 Driver / Quota / Tool / Hook / 业务动作）。
2. **协议级 TUI 通用声明式 UI（L1）**：
   - 保留现有标准槽位（配额表、工具卡片、审批、通知），不再按业务无限增加专属槽位。
   - 在协议与 TUI 侧新增固定数量的通用挂载入口（动态 `/` 命令 + 通用声明式视图面板）与受控原语（`List` / `Detail` / `Actions`），使绝大多数扩展无需修改 TUI 即可拥有完整交互界面，且 UI 完全可选（无 UI 的 Host/CLI 仍获完整业务结果）。
3. **统一治理与防过度工程**：
   - 静态扩展与纯外置扩展共享同一套命名空间、发布代次（`config_revision`）、安全裁决、关闭追踪与 `host.extensions` 发现机制，TUI 零感知后端实现语言。
   - 严守两仓红线：零 `unsafe`、`ui::draw` 零 I/O、空闲零定时器、严禁单 Turn 跨代混读、严禁把外部插件的猜测身份当作授权或取消凭据、不过度工程化。

---

### 我的 v1 初步设计草案（请你逐条拷问、找反例和致命接缝！）

#### 一、统一扩展配置与热开关（`host.json` + 发布代视图）
- 在 `host.json` 新增：
  ```json
  "extensions": {
    "agy": { "enabled": true },
    "my-review": {
      "enabled": true,
      "kind": "process",
      "command": "python3",
      "args": ["~/.minicore/extensions/my-review/main.py"],
      "env": {},
      "capabilities": ["tools", "hooks", "commands"]
    }
  }
  ```
- **静态扩展热开关**：`HostResourceBuilder` 持有已编入的完整 `StaticExtensionCatalog`；每次 `prepare(config)` 构建新发布快照 `ProductionResources`（绑定新 `config_revision`）时，根据 `config.extensions.<id>.enabled`（未声明的静态扩展默认 `enabled: true` 以保持 `0.20.0` 零回归兼容）过滤生成本代活跃 `ExtensionView`。
  - 旧 `ProductionResources` 中的在途 Turn 冻结旧快照继续跑完；
  - 新发布生效后，被关闭的静态扩展对新请求不可见（命中缺失驱动围栏），并在旧引用释放或下次空闲时回收空闲外部会话。
  - 若 `host.json` 中仍有 `api: "agy"` 的 Provider 或 `source: "agy"` 的 Agent，而 `extensions.agy.enabled = false`：配置加载/重载时如何判定（是拒绝整次 reload 还是允许加载但拒绝执行）？**我暂倾向：引用被禁用 Provider 的 `host.json` 校验失败（快速显式报错），已持久化但仅在磁盘的 Agent/Session 保持历史可读、执行期走缺失驱动围栏。**

#### 二、纯外置非 Rust 插件架构（两层接入，同一监管底座）
1. **统一进程监管与代次生命周期（`ProcessExtensionSupervisor`）**：
   - 每个 `kind: "process"` 扩展按 `(extension_id, config_revision / launch_fingerprint)` 启动独立子进程，通过 stdio newline-delimited JSON-RPC 2.0 通信（与 Host 既有 `rpc` 风格一致，零新增传输栈）。
   - 启动握手 `ext.initialize`：插件返回 `{ protocol_version, id, contributes: { external_agent?, quota?, tools?, hooks?, commands? } }`，Host 校验 `id` 与配置键一致、校验工具名/命令名/扩展 ID 保留名与冲突，全部校验通过后才允许该发布候选提交（遵循现有 prepare → commit 两阶段重载！）。
   - **热更新（`G1 -> G2`）**：`/reload` 时，若某外置扩展配置或磁盘入口变更（或用户触发 reload），Host 为候选发布 `G2` 启动新进程完成握手；切代成功后，新 Turn 绑定 `G2`，仍在途的 `G1` Turn 继续用 `G1` 直到结算，最后一个持有 `G1` `Arc<ProductionResources>` 的对象释放时由 `ShutdownTracker` 优雅关闭并回收 `G1` 进程（失败时上报诊断，Host `shutdown` 统一等待所有代次排空）。
   - **安全红线**：
     - Host `ToolSet` 与密钥永不透传给外置进程；外置进程默认干净环境（仅显式声明的 `env` / `$ENV_VAR` 引用，且工具输出屏蔽凭据）；
     - 外置 `ToolProvider` 的工具执行同样经过 Host `run_tool_call`（`ToolPolicy` + `BeforeToolcallHook` + 串行审批队列）；
     - 外置 `ExternalAgentDriver` 只能通过回调 `sink.*` 提交模型增量、请求 `execute_host_tool`、请求 `request_approval`、提交历史和调用 `try_complete_turn`；执行身份 `hc_*` 仍由 Host 唯一分配。
2. **两类外置形态**：
   - **2A. 轻量外置 ACP 适配器（`kind: "acp-adapter"`）**：复用 Rust `ext-acp` 高速协议栈（stdio ACP + Loopback MCP + 流式投影），外部进程只处理 4 个低频 JSON-RPC 调用：`adapter.normalize_config`、`adapter.prepare_launch`、`adapter.classify_permission`、`adapter.query_quota`（可选）。热路径（流式 token、MCP 工具转发）100% 留在 Rust。
   - **2B. 纯外置完整进程插件（`kind: "process"`）**：外部进程通过 JSON-RPC 2.0 直接提供任意组合的能力：`tools.call`、`hooks.before_prompt` / `hooks.before_toolcall` / `hooks.observe`、`quota.query`、`commands.call`（对应 L1 UI）、以及可选的 `driver.run_turn` / `driver.compact_session`。

#### 三、协议级 TUI 通用声明式 UI（L1）
- **扩展 `host.extensions` 返回结构**（保持向后兼容）：
  - 在 `HostExtensionsSnapshot` 新增 `commands: Vec<ExtensionCommandDescription>`，每项含 `{ extension_id, name, description, args_hint?, read_only? }`；TUI 启动与 `/reload` 时自动并入 `/` 命令补全（命名冲突规则：内置命令优先级最高，扩展命令不得覆盖内置命令；两个扩展重名时在 `prepare` 阶段拒绝，支持 `ext:cmd` 命名空间）。
- **新增最小 RPC 方法（静态权限，遵循 `host-protocol/src/catalog.rs` 契约）**：
  - `extension.call`（`Command + Operate`）：请求 `{ extension_id, command, args, session_ref?, action_id?, cursor? }`，返回 `{ data: Value, view?: ExtensionView }`。
  - 无 UI 消费者（Host CLI / 脚本）直接消费 `data`；TUI 若看到 `view: Some(...)` 则打开或更新统一的 `Overlay::ExtensionView`。
- **受控 L1 `ExtensionView` Schema（固定 2 种顶层形态 + 受控 `Actions`）**：
  - `ExtensionView::List { title, subtitle?, filterable, items: Vec<ListItem>, actions: Vec<ViewAction>, next_cursor? }`（每项 `{ id, title, subtitle?, badge?, badge_tone?, detail_action_id? }`）
  - `ExtensionView::Detail { title, subtitle?, sections: Vec<DetailSection>, actions: Vec<ViewAction> }`，其中 `DetailSection` 为带标签枚举：`KeyValues`、`Markdown`、`Table`、`Code`、`Notice`。
  - `ViewAction { id, label, shortcut?, enabled, disabled_reason?, confirm? }`：客户端只能把 `action_id` 原样发回 `extension.call`，绝不能由 View 指定任意 RPC 方法或 shell 命令。
  - 硬尺寸上限 + 复用 TUI 文本净化（去 ANSI/OSC 控制符）+ `ui::draw` 零 I/O。

---

### 请你作为 Round 1 Grill Me 独立架构审查者，对照当前 `minicore-host@2a0af49` 和 `minicore-tui@641a0ba` 真实源码，提出最尖锐的架构拷问！

要求：
1. 专门攻击 **隐蔽的架构矛盾、并发/重载竞态、生命周期泄漏、安全绕行、协议兼容性、以及过度工程点**。
2. 每个问题标注严重度（Blocker / High / Medium），并给出真实的源码文件路径与行号作为证据。
3. 直接列出一组必须由我正面回答的问题（Q1, Q2, ...），不要替我客气妥协。

---

## Round 1：独立 Reviewer 拷问（Q1–Q25）

已核对 `minicore-host@2a0af49`、`minicore-tui@641a0ba`，两仓工作区均干净。以下是针对 v1 草案的静态架构审查，未修改文件、未运行 Cargo。

## 一、Blocker：发布代次与生命周期

### Q1 [Blocker] 你凭什么认为在途 Turn 持有 `Arc<ProductionResources>`？

**源码证据：**

- `minicore-host/crates/host-core/src/configuration.rs:244–262,352–370`：解析资源时临时取得发布快照，解析完成后返回绑定结果。
- `crates/host-core/src/resources.rs:155–165,322–326`：`BoundResources` 只有 execution、options；`BoundExternalAgentResources` 只有 runner、tools、options。
- `crates/host-core/src/host/configuration.rs:393–408`：发布后直接释放旧快照。

**反例：** G1 Turn 已经取得外部工具代理和 runner，随后 G2 发布。G1 的 `ProductionResources` 最后一个强引用可能立即释放，G1 Turn 却还在等待用户审批。按你的设计，G1 子进程此时已经进入关闭流程。

**必须回答：** 哪个对象持有真正的代次生命周期？Turn、独立工具调用、配额查询、手动压缩、命令调用、异步观察回调分别在哪里取得、释放它？如何证明不会提前关闭，也不会因代理反向持有 Supervisor 导致引用环？

### Q2 [Blocker] 你准备如何解决当前 Hook 注册表根本不参与 reload 的事实？

**源码证据：**

- `crates/host-core/src/host.rs:118–127`：Host 构造时一次性建立 dispatcher 和 `ConnectionRegistry::with_hooks`。
- `crates/host-core/src/configuration.rs:101–104,163–170`：Hook 明确绑定整个 Host 生命周期，发布快照没有 hooks 字段。
- `crates/host-core/src/session/runner/mod.rs:302–304`：从 `self.access.hooks` 绑定 Turn。
- `crates/host-core/src/session/runner/interaction.rs:34–55,67–74`：审批前置判断及 observer 仍读取全局注册表。
- `crates/host-core/src/host/configuration.rs:393–403`：发布时不安装候选 hooks。

**反例：** Host 启动时无 Hook，G2 新增一个必须拒绝特定工具调用的外部安全 Hook。即使你把 G2 Hook 放进 Turn binding，原有 `self.session.access.hooks.is_empty()` 仍可直接跳过它。反过来，G1 原有观察 Hook 也可能继续收到关闭后的事件。

**必须回答：** 谁是 Hook 与 observer 的发布权威？如何保证 G1 Turn 的审批、工具结果和结束事件交给 G1，G2 Turn 只交给 G2？没有 Turn 的 `SessionCreated`、`SessionClosed` 又绑定哪一代？

### Q3 [Blocker] 你如何证明一个 Turn 全程只读取一次 Host 发布代，而不是只保护了模型解析那一小段？

**源码证据：**

- `crates/host-core/src/session/runner/mod.rs:121–136,302–304,323–338`：先取压缩提示词，再解析执行资源；最终激活检查的是 Session 配置版本。
- `crates/host-core/src/configuration.rs:255–261,331–350,382–391`：不同 resolver 方法分别获取当前 Host 快照。
- `crates/host-core/src/session/compactor/prompt.rs:425–446`：自动压缩后重新读取最新 Session 配置、最新 resolver，并刷新 prompt。
- `crates/host-core/src/session/compactor/external.rs:19–37`：手动外部压缩已有 `snapshot_resolver()` 固定资源的先例。

**反例：** G1 取得 compaction prompts，G2 发布，模型与工具解析开始时取得 G2；或 G1 Turn 自动压缩期间 G2 发布，压缩后的 prompt 从 G2 重建，工具和 Hook 仍属 G1。现有局部 revision 检查都不能完整覆盖。

**必须回答：** 发布代的绑定线性化点在哪里？是否让 `PreparedTurnBinding` 在资源解析前就获得同一份发布视图，覆盖 hooks、模型、工具、driver、compaction、prompt refresh？若还允许自动压缩刷新最新配置，请明确这条现有行为如何与“严禁单 Turn 跨代混读”共存。

### Q4 [Blocker] 候选进程已经启动，随后 reload 失败，谁负责回收它？

**源码证据：**

- `crates/host-core/src/host/configuration_directory.rs:30–54,168–178`：资源 prepare 成功后仍有 Agent 校验、已声明 Agent 缺失等失败路径。
- `crates/host-core/src/host/configuration.rs:164–176,226–243`：prepare 完成后才判定 `RestartRequired`。
- 同文件 `322–333,367–379`：保存失败时，候选可能保存在 `failed_candidate`。
- `crates/host-core/src/configuration.rs:206–225`：`retire()` 只替换当前快照和移除 preparer。

**反例：** A 插件握手成功，B 插件握手超时；或两个都成功，但目录 Agent 校验失败；或成功后发现日志配置需要重启；或保存失败导致候选长期保留。上述路径均没有成功发布，也未必触发最后一个 `Arc` 的释放。

**必须回答：** 哪个所有者在第一次 spawn 前就承担清理责任？如何覆盖部分握手、校验失败、重启要求、保存失败、任务取消、panic、初次启动失败？`prepare` 期间插件能够写文件或执行业务动作吗？若能，整次 reload 失败后如何如实描述已经发生的副作用？

### Q5 [Blocker] `ShutdownTracker` 如何在关闭围栏之后接住迟到的旧代回收？

**源码证据：**

- `crates/host-core/src/extensions/shutdown_tracker.rs:41–65`：进入 drain 后拒绝新 cleanup handle，调用方必须自行 join。
- `crates/host-core/src/configuration.rs:404–409`：shutdown 仅转发到当前快照。
- `crates/host-core/src/extensions/registry.rs:173–185`：只显式关闭 drivers。
- `crates/host-core/src/host/shutdown.rs:225–265`：资源 shutdown 成功之后即释放 storage，发布 `Stopped`。
- `crates/ext-acp/src/session_pool.rs:113–151`：现有 ACP 特意在同一把锁内完成停止接纳、登记清理与拆除会话。

**反例：** G1 命令还在调用，G2 已经发布，Host 开始 shutdown 并冻结 tracker。随后 G1 最后一个引用释放，`Drop` 尝试登记清理却收到 `Err(handle)`。同步析构无法 await，Host 可能已经报告 `Stopped`。另一个反例是纯 Tool/Quota/Hook 插件根本没有 driver 可供遍历关闭。

**必须回答：** 全 Host 所有代次和候选进程的统一关闭登记点在哪里？如何保证先禁止新业务，再结算旧代业务，最后关闭 cleanup 注册并 join？清理失败是否进入现有 `shutdown_fault`，还是只写日志后假装退出成功？

### Q6 [Blocker] 同一个 Session 在 G1、G2 的关闭请求到底路由给谁？

**源码证据：**

- `crates/host-core/src/extensions/registry.rs:22–32,107–142`：跨发布共享 `sessions`，以 `SessionId` 索引，关闭时重新查询当前 driver。
- `crates/host-core/src/extensions/mod.rs:27–32`：`ExternalSessionKey` 没有代次或 driver 实例身份。
- `crates/host-core/src/configuration.rs:372–375`：关闭请求取最新快照。
- `crates/ext-acp/src/session_pool.rs:75–110,139–151`：会话池内部有独立的 slot 身份、永久关闭围栏。

**反例：** G1 的 agy 会话仍存活，G2 禁用 agy。此时用户关闭 Session，当前注册表找不到 driver，却已移除路由键。若 G2 换成同 ID 的新进程，旧关闭事件可能关掉新实例。若禁用时没有新请求，所谓“下次空闲回收”也可能永远不发生。

**必须回答：** 关闭路由是否记录实际创建资源的实例？旧代与新代并存时能否同时拥有同一 Session 的不同资源？静态扩展关闭后再次开启，是复用已经永久 shutdown 的实例，还是创建新的实例？

## 二、Blocker：授权与外部进程信任边界

### Q7 [Blocker] 你为什么让外置 ACP 适配器自己决定一个请求是不是 HostTool？

**源码证据：**

- `crates/ext-acp/src/adapter.rs:21–35,70–76`：`HostTool` 是有执行安全含义的路由分类，展示身份明确不用于授权。
- `crates/ext-acp/src/permissions.rs:28–36,47–70`：分类为 `HostTool` 后直接选择 `allow_once`，无需经过内置工具审批。
- `crates/ext-agy/src/permissions.rs:101–149`：现有受信 Rust 适配器验证工具调用结构、MCP server 身份、注册工具集合等。
- `crates/ext-acp/src/runner.rs:152–157`：分类器直接参与权限请求处理。

**反例：** 外置适配器误判普通 peer 内置动作是 `HostTool`，或自行返回 `allow_builtin_tools = true`。Host 会把只应发往 MCP 的放行决策交给 peer，后续并不保证该动作真正经过 MCP。

**必须回答：** `adapter.classify_permission` 返回的是可信裁决，还是待验证事实？谁独立证明它确实是受控 Host MCP 路由？如果对通用 ACP 方言做不到独立证明，是否默认拒绝自动放行，允许外置适配器收紧权限但不能扩大权限？

### Q8 [Blocker] 一条共享 stdio 连接上，插件凭什么能向指定的 Turn 请求 Host 工具执行或取消？

**源码证据：**

- `crates/host-core/src/resources.rs:26–34,46–64`：手动压缩没有工具能力，工具执行入口专属于活动 Turn sink。
- `crates/host-core/src/session/runner/external_agent/coordinator.rs:82–105,164–194`：`hc_*` 由 Host 生成并进入主工具执行路径。
- `crates/ext-acp/src/mcp/mod.rs:84–116`：活动 Turn 带独立 admission sequence、代次匹配的 guard 与取消令牌。
- `crates/ext-acp/src/mcp/tools.rs:89–95,153–169`：取消只针对对应调用，并等待实际结算。

**反例：** 一个插件进程同时处理 A、B 两个 Session 的 Turn、一条配额查询和一次压缩。旧 Turn 已结束，插件仍发来迟到的 `sink.execute_host_tool`；或配额处理程序发来伪造 Session/Turn ID 的回调。

**必须回答：** Host 如何从实际已接纳的父调用建立回调权限，而不依赖插件报来的 `session_id`、`turn_id`、JSON-RPC ID 或 `hc_*`？权限什么时候撤销？怎样保证迟到回调、旧连接、重复回调、错误父调用以及取消请求不能跨 Turn 生效？一个进程内多个插件任务是否被明确视为同一信任主体？

### Q9 [Blocker] 你准备把内部 `ExternalAgentTurnSink` 直接暴露为网络协议吗？谁负责验证模型波次和最终完成？

**源码证据：**

- `crates/host-core/src/session/runner/external_agent.rs:26–43,78–99,170–190,474–500`：模型步骤存在内部所有权假设，观察工具仅接受 `po_*`，历史禁止 `hc_*`，runner 正常返回不能代替完成裁决。
- `crates/host-core/src/session/runner/external_agent/coordinator.rs:49–79,224–267`：历史按 request index 排序，完成检查在途工具、未提交历史、审批和 steering。
- `crates/host-core/src/session/transcript/append.rs:73–95,159–210`：持久化另有批次验证。
- `crates/host-runtime/src/history.rs:15–20,39–55`：内部历史包含 User、Summary、模型身份、provider replay、usage 等字段。

**反例：** 插件提交极大的未来 request index、重复波次、伪造模型身份或观察工具结果；在工具仍执行时请求完成；收到 `try_complete_turn` 返回的下一段 steering 后直接退出；或者在完成裁决后继续提交回调。

**必须回答：** 外部协议究竟允许提交哪些最小事实？哪些 ID、波次、模型、usage 来源和历史关联必须由 Host 分配或核对？谁控制活动调用的有界排队、终态、迟到消息和真实结算？不能用“已经禁止插件提交 `hc_*`”回答整个问题。

### Q10 [Blocker] 你的 `capabilities` 到底限制了什么？运行任意本机程序后，为什么还能声称 Host 密钥永不泄露？

**源码证据：**

- `crates/host-core/src/config/host.rs:37–60,337–365`：可序列化配置与 `InlineSecrets` 分离，已有环境凭据名收集机制。
- `crates/host-core/src/configuration.rs:117–145`：凭据环境排除集合贯穿 Host 生命周期，成功发布后只增不减。
- `crates/host-core/src/hooks/gate.rs:98–110`：Gate 回调直接获得工具参数、工作区和执行关联。
- `crates/ext-acp/src/adapter.rs:7–14`、`crates/ext-acp/src/session_pool.rs:195–202`：LaunchSpec 可以指定程序、参数及完整环境。

**反例：** 插件配置显式引用 Host 已使用的凭据环境变量；Hook 通过工具参数获得敏感内容；插件在初始化阶段以 Host 用户身份读取本机文件；外置适配器通过 `prepare_launch` 让 Rust 再启动其他程序。`env_clear()` 无法提供操作系统隔离。

**必须回答：** 插件是否明确属于用户信任的本地代码？`capabilities` 是否只是 Host RPC 能力白名单？哪些环境变量允许显式授权、哪些绝不透传，如何对待已撤销凭据名？如何避免插件的 stderr、RPC error、工具输出、`data`、view 和配置 Debug 成为新的泄露路径？如果要求防御恶意插件，隔离边界究竟在哪里？

## 三、High：热开关与协议接缝

### Q11 [High] 一个已经通过 `agents/*.json` 管理的 agy Agent，究竟怎样才能关闭 agy？

**源码证据：**

- `crates/host-core/src/runtime_resources/builder.rs:161–169,177–183`：所有已配置工具和外部 Provider 必须可解析。
- `crates/host-core/src/config/directory.rs:385–414`：外部 Agent 必须引用存在且同源的模型和 Provider。
- `crates/host-core/src/host/configuration_directory.rs:36–54,168–178`：必须准备所有声明 Agent，且不能删除已管理 Agent 的声明。
- `crates/host-core/src/host/persistent.rs:36–57`：下次启动同样要求已有文件管理来源存在。
- `crates/host-core/src/session/metadata.rs:200–214`：外部 Session 不参与普通缺失模型回退。

**反例：** 保留 Provider，则禁用后 prepare 失败；删除 Provider 和模型，则 Agent 校验失败；删除 Agent 文件，则已管理声明缺失。你的快速失败策略让典型部署无法直接热关闭扩展。

**必须回答：** 这个功能是“只允许关闭没有配置引用的扩展”，还是“允许保留声明并关闭执行能力”？请给出 Provider、Model、Host 工具选择、目录管理 Agent、独立持久化 Agent、历史 Session 六类引用的明确矩阵。启动与 reload 是否一致？重新开启后如何恢复被阻塞的输入？

### Q12 [High] 你准备如何表示真正的扩展包身份，防止同名工具在不同代次被另一个插件接管？

**源码证据：**

- `crates/host-core/src/extensions/registry.rs:16–32,35–92`：`ExtensionPackage` 本身没有 ID，driver、quota、tool、hook 使用不同注册结构。
- `crates/host-protocol/src/config/external_agent.rs:25–36`：外部 Agent ID 有独立格式与保留字规则。
- `crates/host-protocol/src/config/mod.rs:167–172`：持久化 `ToolBinding` 只有名字。
- `crates/host-core/src/runtime_resources/resolver.rs:86–113,468–471`：按裸工具名选择执行 provider。

**反例：** G1 插件 A 提供 `review`，已有 Session 选择了该工具。G2 移除 A，插件 B 注册同名 `review`。同代无冲突，旧 Session 下一 Turn 却自动获得完全不同的执行实现。

**必须回答：** 工具名究竟是全局稳定能力身份，还是仅在扩展包内稳定？跨代同名接管是否允许？静态包被禁用或未编入时，它的 ID 和工具名是否仍保留？包 ID 与 Agent source、Quota provider、Hook owner 的映射由谁强制校验？

### Q13 [High] 同 ID 的 Driver 热更新后，为什么可以直接继承之前的远端会话？

**源码证据：**

- `crates/host-protocol/src/config/external_agent.rs:114–120`：持久化 `ExternalSessionRef` 只有 source 和远端 session ID。
- `crates/host-core/src/session/runner/external_agent.rs:400–418`：恢复仅核对 source 与绑定 epoch。
- `crates/host-core/src/runtime_resources/resolver.rs:401–420`：外部配置相同直接判定 `PreserveRemote`。
- `crates/host-core/src/session/metadata.rs:364–368`：配置变更时才调用 `classify_config_change`。

**反例：** 用户替换了 Python 插件入口、帐号配置或远程服务地址，同一 extension ID 和原 Session 配置保持不变。新插件收到旧远端会话标识，可能无法识别，也可能碰巧指向另一个账号的同名会话。

**必须回答：** 哪些变化保留远端会话，哪些变化强制失效？如何区分本地进程重启、协议兼容升级、远端账号切换和业务实现替换？判断依据为何能跨 Host 重启成立？为什么你的四个 ACP RPC 里缺少 `classify_config_change` 的等价能力？

### Q14 [High] “外置 ACP 只有四个低频 RPC”从哪里得出的？现有 SPI 根本不是这样。

**源码证据：**

- `crates/host-core/src/extensions/driver.rs:30–39`：`normalize_config` 是明确要求纯验证的同步接口。
- `crates/ext-acp/src/adapter.rs:38–86`：另有同步 `resolve_launch`、配置变更分类、能力解析、会话 metadata、MCP metadata、压缩命令、工具投影等。
- `crates/ext-acp/src/driver.rs:41–57`：解析 Turn 时同步 `resolve_launch`，取得 usage profile。
- `crates/ext-acp/src/runner.rs:37–41,149–167`：执行时再次异步 prepare launch，每次权限请求都调用分类器。
- `crates/host-core/src/session/metadata.rs:364–368`：规范化和变更判断当前连续走同步 SPI。

**反例：** 同一个 Turn 在 resolve 和真正启动时分别获取不同的 profile，计费归属与实际执行身份分离。或者将同步分类器包装成阻塞 IPC，阻塞 Tokio 运行线程和取消处理。权限请求也可能每个工具调用都有。

**必须回答：** 哪些保持 Rust 纯函数，哪些正式改成异步？如何只产生一次权威 launch 决策？哪些高级 ACP 能力明确不支持？若四个 RPC 仅覆盖某种受限方言，为什么把它称作通用 ACP 适配器？

### Q15 [High] 一个插件既提供 Driver 又提供 Tool 和 Hook，谁负责解决同进程重入死锁？

**源码证据：**

- `crates/host-core/src/session/runner/external_agent/coordinator.rs:176–194`：外部 Driver 回调会进入 Host 工具执行路径。
- `crates/host-core/src/hooks/gate.rs:38–61`：工具执行可能等待前置 Hook。
- `crates/ext-acp/src/protocol/transport.rs:263–293,304–346`：现有 ACP 有独立的双向响应分派与回调任务。
- `crates/host/src/rpc/framing.rs:8–35`：现有 Host stdio framing 没有消息缓冲上限。
- `crates/ext-acp/src/protocol/transport.rs:215–225`：ACP 的行尺寸检查发生在完整读入之后。

**反例：** Python 插件处理 `driver.run_turn`，等待 `sink.execute_host_tool`；Host 处理该工具又请求同一插件的 `hooks.before_toolcall` 或 `tools.call`。若插件端是普通顺序循环，直接死锁。若简单无限 spawn，插件持续输出无换行数据或大量回调便造成资源耗尽。

**必须回答：** 双向重入、并发处理和取消是否是插件协议的硬性要求？Host 如何避免让读循环等待业务处理、让写队列阻塞取消？入站帧、在途请求、事件积压、stderr 分别怎样有界？如何在看见换行前就限制内存？

### Q16 [High] 插件握手成功后立即崩溃，`host.extensions` 和安全 Hook 将呈现什么状态？

**源码证据：**

- `crates/host-core/src/host/discovery.rs:8–17`：发现返回已发布快照。
- `crates/host-core/src/extensions/registry.rs:57–65`：能力由注册事实生成。
- `crates/host-core/src/hooks/gate.rs:46–57`：前置 Hook 超时、异常会失败关闭。
- `crates/host-core/src/hooks/observe.rs:76–105`：观察 Hook 有独立的异步消费任务。
- `SPEC.md:1324`：`host.extensions` 明确不探测实时对端。

**反例：** 插件在握手后、commit 前崩溃，或运行期间崩溃。若自动从注册表移除，原先必须执行的安全 Gate 消失；若后台自动重启，又可能在同一 config revision 运行磁盘上刚刚修改的实现。

**必须回答：** 已声明能力、已发布能力、进程实际可用状态如何区分？崩溃后 Gate 是否始终拒绝？重启是否只允许显式 reload？如何避免静默恢复造成同代代码替换，以及自动重放已经发出的有副作用调用？

### Q17 [High] 没有 Driver 的独立 Quota 插件是怎么被发现和调用的？

**源码证据：**

- `crates/host-core/src/host/usage.rs:301–316`：没有 Agent quota targets 时直接返回空结果。
- `crates/host-core/src/extensions/registry.rs:146–169`：按外部 Agent source 分组，再寻找同 ID QuotaProvider。
- 同文件 `57–65`：发现遍历的是 drivers，quota 仅作为同 ID driver 的布尔能力。
- `crates/host-core/src/extensions/mod.rs:34–49`：配额目标携带 driver 私有配置。

**反例：** 一个插件只提供 quota，没有同 ID Agent，握手和注册均成功，用户打开配额表始终没有任何调用和结果。

**必须回答：** 独立 Quota 是否为真正需求？如果是，谁提供查询目标和账号所有权？是否允许为其他 driver 提供 quota，谁授权读取对方私有配置？不可用、无目标、未配置、查询失败如何区分？

## 四、High：公共协议与声明式 UI

### Q18 [High] 为什么你认为给 `HostExtensionsSnapshot` 加 `commands` 是向后兼容的？

**源码证据：**

- `crates/host-protocol/src/descriptions.rs:23–30`：`HostExtensionsSnapshot` 明确 `#[serde(deny_unknown_fields)]`。
- `crates/host-protocol/src/catalog.rs:29–55`：方法目录为闭合枚举。
- `crates/host/src/operations.rs:1–34`：进程内调用与远程 RPC 共享 typed operation table。
- `minicore-tui/src/app/tasks/catalog.rs:37–56`：扩展发现解码失败被明确记录为错误。

**反例：** 新 Host 给旧客户端返回非空 `commands`，旧代码直接反序列化失败，连原有 external agent 能力也不可用。给新字段加 `#[serde(default)]` 只能解决新客户端读取旧结果，无法修复已发布的旧客户端。

**必须回答：** 本次升级是否接受 wire breaking change？若要求旧客户端继续工作，采用什么实际协商或独立查询机制？如果两仓只支持配对升级，请直接撤回“双向兼容”的承诺。

### Q19 [High] `extension.call` 缺失发布版本、操作关联和服务端动作上下文，你如何阻止旧面板执行新动作？

**源码证据：**

- `crates/host-protocol/src/reload.rs:11–15`：reload 请求显式携带 `operation_id`、`expected_revision`。
- `crates/host-core/src/host/discovery.rs:13–17`：发现包含 Host incarnation 和发布版本。
- `crates/host-protocol/src/fault.rs:423–442`：等待超时、连接错误、业务失败是不同事实。
- `SPEC.md:52`：`operation_id` 仅用于关联，不保证重复请求只执行一次。
- `minicore-tui/src/app/overlay/mod.rs:35–42`：已有确认框仅负责本地交互。

**反例：** G1 面板展示 `action_id=delete`，用户等待确认时 G2 发布。G2 的同 ID 动作绑定了另一条记录，用户确认后调用落到新实现。即使没有 reload，客户端也可以绕过 `enabled: false`、`confirm`，直接构造 RPC。

**必须回答：** Host 如何绑定操作到原发布代、业务对象、Session、动作前置条件和调用者？`item.id`、`action_id`、`cursor` 怎样关联？哪些确认是真实服务端安全条件，哪些只是展示提示？若动作已执行但连接中断，TUI 如何表达结果未知并阻止自动重发？

### Q20 [High] 动态 `/` 命令在发现失败或刚刚被关闭时，会不会把业务参数当普通 prompt 发给模型？

**源码证据：**

- `minicore-tui/src/app/commands.rs:240–269,431–455`：未知命令只有符合特定标识符和拼写条件时才触发警告，`:` 不属于现有命令字符集。
- `src/app/keys/composer.rs:279–280,317–323,353–368`：没有匹配命令时进入普通输入发送；部分未知命令再次按 Enter 也会发送。
- `src/app/keys/composer.rs:245–250`：follow-up 快捷键另有字面输入路径。
- `src/app/msg.rs:384–409,470–480`：reload 后异步刷新发现；发现可以处于失败状态。

**反例：** 用户输入 `/my-review:inspect private-argument`，此时扩展刚关闭或发现查询失败。冒号使这行文本绕过现有 unknown-command 判断，最终作为模型 prompt 发送。

**必须回答：** 是否为扩展命令保留可明确识别的语法，使其在加载中、缺失、过期、失败时都禁止落回普通发送？如何处理 follow-up、`//` 转义、Inbox 编辑、模板扩展、粘贴和调色板点击？只改补全表显然不够。

### Q21 [High] TUI 怎么避免迟到的扩展结果重新打开已经关闭的面板，或者覆盖另一个 Session 的视图？

**源码证据：**

- `minicore-tui/src/app/tasks/catalog.rs:37–56`：已有 Host incarnation 与发布版本校验。
- `src/app/usage/query.rs:470–489,514–518`：已有 generation stale-reply 保护。
- `src/app/diff/mod.rs:301–312`：已有面板读取生命周期。
- `src/app/overlay/mod.rs:32–48`：当前统一 Overlay 同时承载确认、未确认发送和命令面板。

**反例：** 用户在 Session A 打开列表，快速选择两条记录，随后按 Esc、切换 Session B，再触发 reload。A 的第一条详情最后返回，直接覆盖 B 的面板或当前确认框。

**必须回答：** 视图有效性如何同时绑定 Host incarnation、发布代、Session epoch、面板实例和请求顺序？关闭面板是停止等待展示还是取消真实写操作？如何分别处理“展示失效”和“业务已经执行”的结果？

## 五、Medium：防止过度工程与重复事实源

### Q22 [Medium] Host 为什么需要知道所有 TUI 内置斜杠命令和别名？

**源码证据：**

- `minicore-tui/src/app/commands.rs:19–28,272–279,353–379,397–417`：内置命令、别名、模板与调色板属于 TUI 的本地语义。
- `minicore-host/crates/host-protocol/src/catalog.rs:52–110`：Host 公共方法目录不承担前端命令治理。
- `minicore-host/crates/host-core/src/config/directory.rs:299–302`：Host 配置明确不读取前端文件。

**反例：** TUI 新增一个本地命令，旧 Host 不知道这个名字，无法按你的规则在 prepare 阶段拒绝冲突。无 UI 的 CLI 也会因为某个 TUI 专属快捷名字被阻止加载插件。

**必须回答：** 为什么不让 Host 只管理完整限定命令身份，由 TUI 在本地决定短名是否可用？若两个插件都支持 `ext:cmd`，为什么还要因同一短名拒绝整个 reload？

### Q23 [Medium] `read_only?` 在唯一的 `Command + Operate` 方法中到底改变了什么？

**源码证据：**

- `crates/host-protocol/src/catalog.rs:13–27,52–57`：权限是方法级静态契约。
- `crates/host-core/src/host/discovery.rs:8–17`：扩展发现属于只读操作。
- `minicore-tui/src/app/actions/host.rs:186–208`：有副作用的本地动作已有控制权检查。

**反例：** 只读连接发现一个 `read_only: true` 的扩展命令，但调用永远因 `Operate` 被拒绝。如果为了让它能调用而信任插件自报的只读属性，静态权限契约就失效。

**必须回答：** 这个字段是展示提示、调度优化，还是权限声明？谁是实际消费者？如果首版只允许操作连接调用，为什么不删除它？如果必须支持只读用户，如何建立真正独立且不能扩大权限的查询入口？

### Q24 [Medium] 你为什么同时需要 `config_revision`、`launch_fingerprint` 和磁盘入口变更检测？

**源码证据：**

- `crates/host-core/src/host/configuration.rs:170–185`：每次成功 reload 已产生新的 revision。
- `crates/host-core/src/host/configuration_directory.rs:86–97`：跨启动的配置 fingerprint 针对 Host 声明。
- `crates/ext-acp/src/runner.rs:51–68`：ACP fingerprint 有明确的现实用途，即判断是否复用已打开的远端客户端。

**反例：** `python3 main.py` 的入口没变，导入模块变了；二进制路径没变，实际文件被替换；同一插件 G1 在运行时延迟加载更新后的模块。仅靠入口 fingerprint 既无法完整判断代码变化，也无法保证旧代代码绝对不变。

**必须回答：** 用户明确触发 reload 时，是否可以先采用每个活跃外置插件重新启动新实例的确定性语义？若坚持复用，真实需要优化的成本是什么，如何定义可验证的代码不可变边界？进程代次隔离与代码文件不可变是两种不同承诺，你准备交付哪一种？

### Q25 [Medium] 首版真的需要两套外置 SPI、完整 Driver 回调、五种详情 section 和动作快捷键一起交付吗？

**源码证据：**

- `crates/ext-acp/src/adapter.rs:38–86`：现有适配器本身已经有多处平台差异。
- `crates/host-core/src/resources.rs:46–119`：完整 Driver 回调涉及历史、执行、审批、远端引用、steering、上下文等多个独立责任。
- `minicore-tui/src/app/filter_list.rs:25–27,171–174`、`src/app/overlay/mod.rs:32–51`：已有列表与确认原语。
- `minicore-tui/src/wrap.rs:280–317`：通用净化保留换行并展开 Tab，不能直接替代单行标签约束。

**必须回答：** 请为每一项协议原语指出首个真实插件和具体用户交互。哪些是保证无 UI 业务完整性所必需，哪些可以等真实需求出现再增加？`data` 和 `view` 同时描述同一业务事实时谁是权威？`shortcut` 如何避免夺取全局按键？是否愿意先用一个真实插件证明共享生命周期、工具审批、命令调用和最小列表/详情闭环，再扩大 SPI？

---

**本轮最需要先拍板的设计问题是 Q1–Q10。** 特别是发布代的权威持有者、关闭登记、回调授权以及本机插件信任模型。这四个边界如果没有明确答案，后续协议字段越详细，推翻重做的范围越大。

---

## Round 2：主架构师修订答卷（v2）

非常犀利的 25 个拷问，全部切中要害。我逐条正面回应并给出大幅瘦身和加固后的 **v2 架构方案**，请你继续做 **Round 2 深度拷问**，直到你认为所有 Blocker 与 High 接缝全部闭合、可以进入正式设计报告为止。

---

## 一、对 Q1–Q6 与 Q24（发布代次、Hook、Turn 线性化与关停）的 v2 修订

### 1.1 废除“靠 `Arc<ProductionResources>` 的 `Drop` 异步清理”，改为显式 `ExtensionRuntimeSupervisor` + `GenerationLease`（解 Q1、Q4、Q5）
- **唯一权威所有者**：Host 实例持有唯一的 `ExtensionRuntimeSupervisor`（与 Host incarnation 同生共死，持有全部代次槽位 `generations: Mutex<HashMap<GenerationId, GenerationSlot>>`）。
- **代次状态机**：每个候选发布在 **spawn 第一个子进程之前**，先在 Supervisor 注册一个 `GenerationSlot`，状态严格单向流转：
  `Preparing` → (`Aborted` | `Active`) → `Draining` → `Reaping` → `Closed` / `Failed(Fault)`。
- **显式租约 `GenerationLease`（无循环引用）**：
  - `GenerationLease` 只持有 `GenerationId`、对 `GenerationSlot` 的 `active_leases: Arc<AtomicUsize>` 和 `leases_zero: Arc<Notify>`（绝不反向持有 `Arc<Supervisor>`）。
  - 获取与释放点：
    - **Turn**：`BoundResources` / `BoundExternalAgentResources` 与 `ActiveTurn` 持有同一份 `GenerationLease`，贯穿整个 Turn（含工具执行、审批等待、自动压缩）直到 `finish_turn()` 完成。
    - **手动压缩 / 配额查询 / `extension.call`**：进入执行前从当前 `Active` 代次获取 `GenerationLease`，结算后释放。
    - **代次级 Observer**：每个包含 `ObserveHook` 的代次拥有独立的 bounded channel + observer task，随该代次一并登记在 `GenerationSlot` 中。
- **候选失败回收（解 Q4）**：
  - `PreparedCandidate` 持有对应 `Preparing` 槽位的提交权；若部分握手失败、目录 Agent 校验失败、触发 `RestartRequired`、持久化保存失败（`failed_candidate` 不得继续持有活进程，而是**只保留错误摘要，立即将候选槽位转 `Aborted`**）、任务取消或 panic：
    - 显式错误路径立即调用 `supervisor.abort_generation(gen_id).await` 排空并回收已启动子进程；
    - 即便候选被同步 `Drop`（如取消/panic），`Drop` 只将槽位标为 `Aborted` 并唤醒 Supervisor 的常驻回收任务（绝不在 `Drop` 中做异步 I/O，也绝不往已冻结的 `ShutdownTracker` 塞新 handle）。
  - **`prepare` 只读契约**：`ext.initialize` 握手期不传任何 workspace/session/tool 句柄，超时 5s，定位为受信任本地程序的只读声明握手（如其自行写本机文件属本地代码信任模型范畴，见 Q10）。
- **统一关停与故障传播（解 Q5）**：
  - Host 关闭按三步严格排序：① 停止受理新业务（`Draining` → `Stopping`）并等待/取消所有活动 Session/Turn/RPC 释放全部 `GenerationLease`；② 调用 `supervisor.shutdown_all().await`，把所有现存槽位（`Active`、`Preparing`、`Draining`、`Aborted`）统一转入 `Reaping`，先关闭各代次 observer channel（有界排空），再停止并 join 全部外置进程、纯 Tool/Quota/Hook 进程以及全部静态驱动实例；③ 任何进程/任务回收失败统一汇总返回 `Result<(), Fault>`，进入现有 `Host::complete_stopping()` 的 `shutdown_fault` 并保留未确认清理的资源（绝不假装 `Stopped`）。

### 1.2 Hook 注册表迁入发布代快照（解 Q2）
- 废除全局静态 `ConnectionRegistry.hooks` 作为执行权威。
- `ProductionResources`（即每次发布快照）直接拥有本代的 `hooks: Arc<HookRegistry>` 和对应的 `ObserveDispatcher`。
- `SessionController` 和 `session/runner/interaction.rs` **不再读取 `self.access.hooks`**，而是严格读取当前 Turn 绑定的 `GenerationSnapshot.hooks`：
  - G1 Turn 的 `BeforePromptHook`、`BeforeToolcallHook`（含审批决策发射）和 Turn 内 `ObserveEvent` 100% 走 G1；
  - G2 Turn 100% 走 G2；
  - 无 Turn 的 `SessionCreated` / `SessionClosed` 读取发布事件时刻的当前 `Active` 代次 observer（仅非阻塞 `try_send`，满则丢弃计数，Host 关停无 `Active` 代次时直接跳过）。

### 1.3 单 Turn 单代次线性化点（解 Q3）
- 在 `session/runner/mod.rs` 准备 Turn 的最起点，一次性调用 `let turn_gen = self.resources.acquire_turn_generation()?;` 取得绑定好的 `TurnGenerationSnapshot`（含 `GenerationLease` + 该代 `ProductionResources` + `hooks` + `compaction_prompts`）。
- 整个 Turn 的 `compaction_prompts`、`BeforePromptHook`、模型/工具/Driver 解析、`BeforeToolcallHook`、`ObserveEvent` 全部从这份 `turn_gen` 读取。
- **自动压缩与“禁止单 Turn 跨代”共存规则**：保留 `compactor/prompt.rs` 在自动压缩后刷新最新 `SessionConfig`（用户修改的会话指令/角色），但 **prompt 重建、压缩模型与工具声明全部通过 Turn 冻结的 `turn_gen`（G1）执行**，绝不向 `ConfigurationOwner` 重读 G2 的 Host 发布快照！G2 的 Host 级提示词/扩展改动严格从下一个 Turn 生效。

### 1.4 Session 关闭精确绑定创建它的驱动实例，静态扩展支持“禁用→重开”重建（解 Q6）
- `ExternalSessionBinding` 记录创建该远端会话的 `(DriverInstanceId, Weak/Arc<dyn ExternalAgentDriver>)`（或由 `ExtensionRuntimeSupervisor` 按 `DriverInstanceId` 路由，而不是按裸 `SessionId` 查“当前最新 driver”）。
- `Session::close()` 永远向**实际创建该会话的 `DriverInstanceId`** 投递关闭，绝不会误关 G2 的同名新实例。
- 静态扩展在 `StaticExtensionCatalog` 中以 **Factory** 形式注册（如 `AgyPackageFactory`）：
  - `G1 -> G2` 都启用 `agy` 时，复用同一 `DriverInstanceId`（保留暖 ACP 会话池）；
  - `G1` 启用、`G2` 禁用 `agy` 时：`G2` 活跃视图不再暴露该实例；当 `G1` 租约归零且无现存活跃代次引用该 `DriverInstanceId` 时，Supervisor 主动关闭该实例上的所有空闲会话并调用其 `shutdown().await`；
  - `G3` 重新启用 `agy` 时，Factory 构造全新的 `DriverInstanceId` 与干净的 `ShutdownTracker`，彻底消除“复用已永久关闭实例”的问题。

### 1.5 `/reload` 进程代次语义简化（解 Q24）
- **完全接受建议，删除 `launch_fingerprint` 与磁盘文件变更探测**：
  - 每次用户显式触发 `/reload` 产生新 `config_revision` 时，所有启用的外置进程扩展**确定性地启动全新代次进程（`G2`）**，旧进程（`G1`）在旧租约归零后排空关闭。
  - 明确声明交付的是**进程代次隔离**（G1 进程跑完 G1 业务，G2 进程接新业务），不谎称提供 OS 级脚本文件不可变性。

---

## 二、对 Q7–Q10（信任边界、回调授权与窄事实协议）的 v2 修订

### 2.1 取消单独的 `kind: "acp-adapter"` 外置 SPI，统一为单一的 `kind: "process"` 协议（同时彻底解决 Q7、Q14、Q25！）
- 你在 Q7、Q14、Q25 上的批评完全成立：把 11 个方法（含同步纯函数和权限分类）的 Rust `AcpAdapter` 强行拆成“4 个低频 RPC 的外置 ACP 适配器”既会引入 `HostTool` 权限绕行风险，又会产生同步 IPC 阻塞和 launch 双重决策裂痕。
- **v2 决定**：
  - **砍掉 `kind: "acp-adapter"`**！只保留一套干净的跨进程扩展协议：**`kind: "process"`**。
  - 凡需要复用 Rust `ext-acp` 内部高速协议栈且需要受信 `HostTool` 识别的适配器（如 `ext-agy`），保持为薄 Rust 静态扩展 crate（可编译裁剪 + 运行期热开关）；
  - 凡要用 Python / TS / Go 编写的非 Rust 外部 Agent（包括非 Rust 实现的 ACP 客户端或自定义 HTTP/gRPC Agent），统一走 `kind: "process"` 的外置 `ExternalAgentDriver` 协议（分阶段落地，见下文）。
  - 如此一来，**外置进程永远没有 `HostTool` 权限自动放行权**（所有 Host 工具调用都只能走 Host 显式 `turn.execute_host_tool` 回调并过 `run_tool_call` 权威裁决）。

### 2.2 回调权限绑定 `callback_token`（解 Q8）
- Host 发起每个活跃 Turn 的 `driver.run_turn` RPC 时，生成 128-bit 密码学随机 `callback_token`，登记在 Host `ActiveTurnCalls` 表中（绑定 `(GenerationId, TurnSink, SessionId, TurnId, TurnCancellation)`，绝不暴露给模型/历史/日志）。
- 插件发起的所有 Turn 回调（`turn.*`）必须携带 `callback_token`，**绝不接受插件自报的 `session_id`、`turn_id` 或 `hc_*`**；
- 非 Turn RPC（`tools.call`、`hooks.*`、`quota.query`、`commands.call`、`driver.compact_session`）**不发放 `callback_token`**，物理上无法回调 `turn.execute_host_tool` 或 `turn.request_approval`；
- 单个在途 `turn.execute_host_tool` 回调使用 `(callback_token, rpc_request_id)` 绑定独立的子取消令牌，取消仅作用于该次具体调用；
- Turn 结算或取消前原子撤销 `callback_token`，迟到/重复回调一律拒绝；
- 明确信任粒度：**单个外置进程 = 单一信任主体**（进程内并发任务由插件自身共享内存，Host 负责进程间与 Host-插件间边界）。

### 2.3 外部 Driver 窄事实协议，不暴露内部 `ExternalAgentTurnSink`（解 Q9）
- 外置 Driver 仅允许 5 个窄回调，全部由 Host 分配权威 ID、波次序号、模型身份并强制校验：
  1. `turn.delta { channel: "text" | "reasoning", text }`（有界字节；Host 分配当前波次 `request_index`）
  2. `turn.observed_tool { peer_call_id, phase: "start" | "output" | "finish", ... }`（Host 强制生成 `po_*` 观察 ID 并校验状态机；禁止涉及 `hc_*`）
  3. `turn.execute_host_tool { name, arguments }`（Host 生成 `hc_*`，经 `ExternalTurnCoordinator` + `run_tool_call` 执行策略、Hook、串行审批与落盘，仅向插件返回工具结果内容）
  4. `turn.wave_finish { finish_reason, usage? }`（Host 用自身冻结的 `ModelRef`、`ReasoningPreference`、`LoopId` 和单调 `request_index` 封装并校验提交 `HistoryItem::Assistant`，插件无法伪造 `User`/`Summary`/`ModelRef`/历史 `hc_*` 结果）
  5. `turn.try_complete {}` → Host 走 `ExternalTurnCoordinator::try_complete_turn()`，返回 `{ status: "completed" }` 或 `{ status: "continue", steer_text }`；若 `driver.run_turn` 未收到 `completed` 即返回 `Ok`，Host 强制判为 `TurnOutcome::Failed`（`TurnModelUpstreamUnclassified`）。
- 并发与背压：Host 端为每个 `callback_token` 设在途工具上限（如 16）、单帧硬上限（读到 `\n` 前通过 `AsyncReadExt::take(MAX_FRAME_BYTES)` 硬截断，防止无换行 OOM，解 Q15）、stderr 环形缓冲上限（8 KiB）与独立读写任务分离（读循环永不阻塞等待业务处理）。

### 2.4 诚实的本地进程信任模型与凭据卫生（解 Q10）
- 明确声明：**本机外置进程插件以当前 OS 用户身份运行，属于用户显式授权的受信任本地代码**；Host 不宣称提供 OS 沙箱防恶意程序（恶意插件隔离属于容器/VM 层）。
- `capabilities` 的精确职责是 **Host RPC 能力白名单**（最小权限面，防止无声明的插件注册安全 Hook 或调用 Turn 回调）。
- 凭据防意外泄露硬契约：
  - 启动子进程使用 `env_clear()` + 最小 OS 基础变量（`PATH`/`HOME`/`TMPDIR`/`LANG` 等）+ 仅显式配置的 `extensions.<id>.env`；
  - `extensions.<id>.env` **严禁**引用 Host 单调增长的凭据排除表中的任何环境变量名（含已撤销凭据名），配置校验阶段直接拒绝；
  - 插件 `stderr`、RPC 错误消息、工具输出、`commands.call` 的 `data` / `view` 统一经过 Host 凭据值脱敏与长度截断，配置 `Debug` 输出掩码敏感字段。

---

## 三、对 Q11–Q17（热开关矩阵、包身份、崩溃语义与配额）的 v2 修订

### 3.1 静态/外置扩展显式禁用时的 6 类引用矩阵（解 Q11，彻底消除 Catch-22）
- 区分 **“显式禁用（`extensions.<id>.enabled = false`）”** 与 **“拼写错误/未知 ID（未在 `extensions` 中显式禁用且无注册实现）”**：后者继续在 `prepare` 阶段立即报错，前者进入**休眠保留（Dormant）语义**，启动与 `/reload` 完全一致：
  1. **Provider（`api: "<disabled_id>"`）**：允许保留在 `host.json` 中，标记 `enabled: false`（`ProviderDescription` 显式标出停用状态）；
  2. **Model（指向停用 Provider）**：保留声明，标记不可调度，不可用于新建会话；
  3. **Host 工具绑定（`tools` 含 `<disabled_id>.*`）**：允许保留在 `host.json` / Agent 声明中，不可绑定执行；
  4. **目录管理 Agent（`agents/agy.json`）**：保持加载为只读休眠态，跳过驱动归一化并原样保留磁盘 `OrderedJsonObject`（不触发 `config_revision` 虚增！），对 `send` / `create_session` / `fork` / `compact` / 委派一律返回 `SessionResourceMissing("extension '<id>' is disabled")`；
  5. **独立持久化 Agent 与历史 Session**：History v3 100% 只读可读，所有执行操作返回 `SessionResourceMissing`；
  6. **重新启用（`enabled: true` + `/reload`）**：构造新 `DriverInstanceId`，对目录 Agent 执行归一化校验并恢复正常调度（绝不自动重发此前已被拒绝的输入）。

### 3.2 统一 `ExtensionId` 命名空间，防跨代工具劫持（解 Q12）
- 每个扩展包（无论静态或外置）必须拥有全局唯一且符合 `ExternalAgentId` 规则（且禁止保留字）的 `ExtensionId`。
- **所有扩展能力强制绑定归属**：ID 为 `X` 的扩展包只能注册：
  - `ExternalAgentDriver`：`id == X`
  - `QuotaProvider`：绑定 `id == X`
  - `ToolProvider`：工具名强制命名空间 **`X.<tool_name>`**（禁止裸名！内置 `read/write/edit/apply_patch/bash/agent` 永远保留给核心），彻底杜绝 G2 插件 B 注册同名工具劫持 G1 插件 A 的持久化 `ToolBinding`！
  - `Hook`：`HookMeta.extension_id == X`
  - `Command`：权威命令 ID 强制 **`X:<command>`**
- 已被显式禁用（`enabled: false`）的静态扩展 ID 在该配置中视为占用，不允许另一个外置扩展抢注同一 `ExtensionId`（除非改名或显式替换策略，首期禁止静默抢注同 ID 静态包）。

### 3.3 同 ID 外置 Driver 热重载的远端会话延续规则（解 Q13）
- 持久化 `ExternalSessionRef` 保持不变，新增内存/元数据侧的 `launch_identity_hash`（基于 `command` + `args` + `account_env` + 归一化 `external_agent` 配置）对比：
  - 仅 `/reload` 且 `launch_identity_hash` 未变 → `PreserveRemote`；
  - `command`、`args`、账号相关 `env` 或 `external_agent` 变化（或跨重启检测到变更）→ `InvalidateRemote`（清远端引用并递增 `binding_epoch`）。

### 3.4 进程重入并发与帧有界（解 Q15）
- 协议规范明确要求：外置进程如同时声明 `driver` + (`tools` 或 `hooks`)，**必须支持并发异步处理请求与响应**（不能单线程同步阻塞等待回调）；Host 端对每个插件进程使用独立的读循环 task、有界写队列与每请求独立 task（并发上限受控，如 32），并配备请求超时（如 Gate Hook 2s / Tool 按执行超时），彻底避免 Host 侧死锁或内存无界增长。
- 入站行读强制 `reader.take(MAX_FRAME_BYTES + 1)` 在看到 `\n` 之前截断，超限立即断开并标记该代进程异常终止。

### 3.5 进程崩溃语义（解 Q16）
- 严格区分 **已发布能力（`config_revision` 快照）** 与 **本地进程运行健康状态（`Ready | Crashed(reason)`）**（仅读 Supervisor 内存原子状态，绝不发网络探测，遵守 `SPEC.md:1324`）。
- 进程崩溃后：**不**静默从注册表摘除，也**不**静默后台重启（杜绝同代次悄悄换新代码或重放副作用）：
  - 该插件拥有的 `BeforeToolcallHook` 与 `required` `BeforePromptHook` 一律 **fail-closed** 明确报错；
  - 对其 `tools.call` / `commands.call` / `driver.run_turn` / `quota.query` 立即返回 `extension '<id>' crashed; run /reload to restart`；
  - 仅由用户显式 `/reload` 启动全新代次 `G2` 恢复。

### 3.6 独立 Quota 约束（解 Q17）
- **首期砍掉“无归属目标的独立 Quota 插件”**：`QuotaProvider` 必须归属同 `ExtensionId` 的 `ExternalAgentDriver`（沿用 `0.20.0` 已验证的单一真相源与隐私边界，不允许跨插件读取对方私有 `external_agent` 配置）。若未来真有独立非 Agent 配额需求（如第三方余额查询），直接用 `commands.call` + L1 `Detail(Table)` 实现即可，无需把 `usage.quota` 模型搞复杂！

---

## 四、对 Q18–Q23 与 Q25（公共协议、L1 声明式 UI 与分阶段裁剪）的 v2 修订

### 4.1 诚实声明配对协议版本（解 Q18）
- 撤回“给 `deny_unknown_fields` 的 `HostExtensionsSnapshot` 加字段向后兼容”的不实表述。
- 明确 **Host 与 TUI 按次版本（如 `0.21.0`）配对升级**，同步更新 `HostExtensionsSnapshot`（新增 `commands` 与每个扩展的 `mode: Builtin | Process`、`enabled: bool`、`health: Ready | Crashed`）。

### 4.2 `extension.call` 的代次、操作与动作上下文绑定（解 Q19、Q23）
- **删除 `read_only?` 字段**（解 Q23）：首期 `extension.call` 统一为 `Command + Operate`，不造假只读提示。
- 请求结构明确携带：
  ```rust
  ExtensionCallRequest {
      operation_id: OperationId,
      expected_revision: ConfigRevision, // 不匹配直接返回 StaleConfigRevision，绝不让 G1 面板点到 G2 动作！
      extension_id: ExternalAgentId,
      command: String,                   // 完整标识 <ext>:<cmd> 里的 cmd
      args: Option<String>,
      session_ref: Option<SessionRef>,   // Host 校验该 Session 存在且调用者有权限
      action: Option<ExtensionActionInvocation>, // { action_id, item_id?, revision_token? }
      cursor: Option<String>,
  }
  ```
- **安全边界**：`enabled: false` 与 `confirm` 明确界定为 **UI 交互提示**；真正的前置条件、权限与对象状态校验必须由扩展/Host 在服务端执行；若调用超时或连接中断，TUI 进入明确“结果未知”提示并**绝不自动重发**。

### 4.3 命令命名空间与防误发模型（解 Q20、Q22）
- **Host 只管理权威限定名 `<extension_id>:<command>`**，Host 完全不需要知道 TUI 的任何内置斜杠命令或别名（解 Q22）。
- **TUI 保留 `/<ext>:<cmd>` 专用语法（解 Q20）**：
  - 在 `commands.rs` 与 `keys/composer.rs` 中，任何以 `/<ident>:<ident>` 开头的输入（除 `//` 显式转义字面发送外）一律识别为扩展命令路由，在 `host.extensions` 处于 `Loading` / `Failed`、扩展已禁用、或命令不存在时**强制拦截报错，绝不落回普通 prompt 发送给模型**！
  - TUI 本地仅在不与内置命令、别名、模板及其他扩展冲突时，额外提供可选的短名补全便捷提示，但提交执行始终解析为规范 `<ext>:<cmd>`。

### 4.4 TUI 视图防串台与取消语义（解 Q21）
- `Overlay::ExtensionView` 持有 `(host_incarnation, config_revision, bound_session_ref, panel_instance_id, next_request_seq)`：
  - 任意异步返回与当前面板实例或最新 `request_seq` 不匹配，或期间发生 Session 切换 / `/reload` / 关闭面板，直接丢弃 UI 更新，绝不重开已关闭面板或覆盖当前确认框。
  - 关闭面板时取消本地等待并发送取消信号；若该动作已发出且可能产生副作用，按普通操作超时/取消规则在 Notice 诚实提示“已取消等待，后台动作可能已执行”，不谎称已回滚。

### 4.5 精简 L1 Schema 与务实三阶段路线（解 Q25）
- **删除 `shortcut`**（避免与全局按键冲突），**`DetailSection` 裁剪为 3 种最小原语**：
  1. `KeyValues { title?, rows: Vec<(String, String)> }`
  2. `Markdown { title?, body: String }`（代码块直接复用现有 Markdown 渲染器，无需单独 `Code` 变体）
  3. `Table { title?, headers: Vec<String>, rows: Vec<Vec<String>> }`
  （加上单行标题/标签专用净化器：剥离 ANSI/OSC/换行/控制字符并强制截断，不复用保留换行的多行 `wrap::sanitize`。）
- **权威性**：`data: serde_json::Value` 是机器可消费的业务结果权威；`view: Option<ExtensionView>` 仅为可选只读投影。
- **分三阶段务实交付（不一口吃成胖子）**：
  - **Stage 1**：`ExtensionRuntimeSupervisor` + `GenerationLease` + 每代 `HookRegistry` + Turn 单代线性化 + 静态扩展热开关（含 6 类休眠引用矩阵）+ `ExtensionId` 工具命名空间。
  - **Stage 2**：统一 `kind: "process"` 非 Rust 进程插件底座（`tools` + `hooks` + `commands`）+ 最小 L1 声明式 UI（`List` / `Detail(3原语)` / `Actions`）+ 1 个真实 Python/脚本示例插件端到端验证。
  - **Stage 3**：在同一 `kind: "process"` 协议上开放外置 `ExternalAgentDriver`（5 个窄回调 + `callback_token`）与同 ID `QuotaProvider`。

---

请对这份 **v2 方案** 做 **Round 2 拷问**：重点挑出 v2 新增设计里可能暗藏的新矛盾、状态机缺口、锁顺序/死锁风险或边界漏洞。如果全部闭合请明确告知是否放行进入最终设计报告！

---

## Round 2：用户补充生态约束后的追加审视指令

用户刚补充了一条重要架构约束：本次是面向整个 MiniCore 长期演进的通用扩展架构设计，agy/acp 只是其中一个具象样本，切勿过度聚焦在 agy/acp 两个已有插件的细节上；请站在通用扩展生态视角（涵盖纯工具插件、安全/审计 Hook 插件、工作流/命令+L1 UI 插件、非 ACP 外部执行器插件、多插件协同组合、以及静态编译+热开关与纯外置非 Rust 插件双模式统一治理）来审视 v2 方案的通用性、抽象边界与潜在盲区。

---

## Round 2：独立 Reviewer 生态级补充评审（Q50–Q63）

# Round 2 补充评审：站在通用扩展生态重新审视 v2

用户的补充约束非常重要。重新审视后，我认为 v2 还有一个比具体进程实现更根本的问题：

**目前方案仍以 ExternalAgentDriver 为中心组织扩展体系，再向外附加工具、Hook、命令和 UI。一个真正通用的扩展架构，应当允许一个扩展完全不知道 Agent、模型、Turn、ACP 的存在，仍能完整注册、运行、发现、更新、诊断与关闭。**

建议把下面五类扩展作为长期设计的共同验收样本：

| 样本 | 对外贡献 | 不应被迫依赖 |
|---|---|---|
| 文件格式转换器 | Tool | Driver、Quota、UI |
| 敏感操作防护 | BeforeToolcall Hook | Driver、业务工具、UI |
| 审计记录器 | Observe Hook | Driver、模型调用能力 |
| 工单管理器 | Command + L1 UI | Agent、Session、Turn |
| 自定义远程执行器 | Driver，可选 Tool、Quota | ACP、MCP、特定厂商 |

再加入第六个组合场景：**插件 A 提供工具，插件 B 约束其执行，插件 C 观察真实结果，插件 D 独立提供业务面板，其中既有静态 Rust 扩展，也有外置进程扩展。**

用这组样本重新拷问 v2，发现以下新增问题。

---

## Q50 [Blocker] 为什么整个生态仍然把 ExtensionId、ExternalAgentId 和 DriverInstanceId 当成同一类身份？

**源码证据：**

- `crates/host-core/src/extensions/registry.rs:16–32`：当前 registry 按 drivers、quotas、tools、hooks 分散存储，没有明确的包级运行实例。
- `crates/host-core/src/extensions/mod.rs:27–49`：`ExternalSessionKey`、`DriverQuotaTarget` 均是 Driver 专属概念。
- `crates/host-protocol/src/config/external_agent.rs:9–36`：`ExternalAgentId` 的保留字和语法最初服务于 AgentSource 和 ProviderApi。
- `crates/host-core/src/host/discovery.rs:8–17`：现行发现仍以 external_agents 为主体。

v2 一方面提出统一 ExtensionId，另一方面在 `ExtensionCallRequest` 中仍使用 `ExternalAgentId`，资源回收主语则是 `DriverInstanceId`。

**反例：** 一个只提供审计日志的静态扩展，启动时创建一个日志写入器和后台任务，没有任何 Driver。它的运行实例叫什么？由谁持有？禁用后如何关闭？健康状态在哪里？

**必须回答：**

- 没有 Driver 的扩展是否拥有一等公民身份？
- 扩展 ID、扩展运行实例、配置发布代、工具标识、外部执行后端标识，各自具体表达什么？
- 一个包提供多个 Tool、多个 Hook、多个 Command，是否只存在一份包级生命周期？
- Driver 是否只是其中一种可选贡献？

**建议收敛：**

```text
ExtensionId                 稳定包身份
ExtensionInstance           真实运行资源及其生命周期
PublishedExtensionSet       已发布贡献集合
  ├─ Tools
  ├─ Hooks
  ├─ Commands
  ├─ Drivers
  └─ QuotaProviders
```

Driver 专属身份只在 Driver 能力域内使用。不要让普通插件为了参与治理而虚构一个外部 Agent。

---

## Q51 [Blocker] 多个静态扩展同时注册 Hook，现在的 `set_hooks()` 会直接覆盖前一个扩展。v2 准备怎样真正组合？

**源码证据：**

- `crates/host-core/src/extensions/registry.rs:90–92`：

```rust
pub fn set_hooks(&mut self, hooks: Arc<HookRegistry>) {
    self.hooks = hooks;
}
```

- `crates/host-core/src/runtime_resources/builder.rs:72–75`：builder 同样使用整表替换。
- `crates/host-core/tests/suite/extension_tools.rs:27–29`：现有扩展样本确实调用 `set_hooks()`。
- `crates/host-core/src/hooks/mod.rs:41–68,154–173`：HookRegistry 自身已经有按优先级排序、按身份检查重复的增量注册能力。

**反例：**

```text
A 注册一个禁止危险写操作的 Gate
B 注册一个审计 Observer
C 注册一个 BeforePrompt

B、C 依次调用 set_hooks()
最终 A 的安全 Gate 可能完全消失
```

每代创建一个新的 HookRegistry 并不能自动解决覆盖问题。

**必须回答：**

- 扩展取得的是能够替换任意全局注册表的 registrar，还是仅能提交自己贡献的受限注册接口？
- A 注册完成后，B 能不能直接覆盖或删除 A 的安全 Hook？
- 静态、进程两种模式是否进入同一个贡献合并与冲突校验路径？
- 扩展注册中途失败后，候选集合是否可能残留部分贡献？

**修复方向：** 每个包产生自己的贡献集合，Host 在候选阶段统一校验和合并。扩展只能声明自己的贡献，不能替换其他包的注册表。已有 Hook 排序和冲突检查应继续作为单一实现。

---

## Q52 [Blocker] 安全插件在新版本中意外漏报 Gate，为什么 reload 仍可能成功？

**源码证据：**

- `crates/host-core/src/hooks/gate.rs:38–61`：只有已经注册且作用域匹配的 Gate 才会被执行。
- `crates/host-core/src/session/runner/interaction.rs:48–55`：没有 Gate 时直接返回 `None`。
- `crates/host-runtime/src/tools/batch.rs:371–392`：没有附加 Gate 时使用原始 ToolPolicy。
- `crates/host-core/src/runtime_resources/approval.rs:159–164`：Auto 模式可能直接允许执行。

v2 的 `capabilities` 只定义了允许插件提供什么，却没有定义用户要求某个插件必须提供什么。

**反例：**

```text
G1：security 插件贡献 before_toolcall + observe
G2：插件更新存在错误，握手只返回 observe
配置 capabilities 仍然是 ["hooks"]
所有检查通过，G2 发布
安全 Gate 静默消失
```

此时插件健康状态甚至可以是 Ready。

进程崩溃后的 fail-closed 解决不了这个问题，因为 Gate 从未注册。

**必须回答：**

- capability 是许可上限、必需贡献，还是两者同时承担？
- 用户如何明确指定某个安全 Gate 必须存在？
- 声明 Hook 类型与实际贡献点是否核对？
- 必须生效的 Gate 如果在候选代缺失、降级成 Observer 或扩大/缩小作用域，该次发布如何裁决？

**修复方向：** 对确实承担安全责任的贡献提供明确的必需性契约，或将配置直接定义为期望贡献声明并逐项验证。无需给所有普通插件引入复杂依赖框架，但安全能力缺失不能等价于“本轮没有额外限制”。

---

## Q53 [High] 纯工具插件、安全 Hook、Observer 的数据访问边界，目前只写了能力名称，没有定义实际能看到的数据。

**源码证据：**

- `crates/host-core/src/hooks/gate.rs:4–15,98–110`：Gate 能取得工具原始参数、工作区、Agent、Session、Turn 身份。
- `crates/host-core/src/hooks/observe.rs:11–36,110–125`：Observer 可收到工具结果、Turn 状态等。
- `crates/host-core/src/observation.rs:120–129,152–158`：`ToolFinishedData` 实际携带完整 ToolOutput。
- `crates/host-core/src/hooks/mod.rs:110–125`：现有作用域为 All、Agent、Session。

**反例：** 用户安装一个只需要统计工具调用次数的 Python 审计插件。若直接序列化内部 ObserveEvent，它可能收到其他扩展的完整工具输出，包括工作区文件内容、业务数据和外部服务返回内容。

这与“未透传 Host API Key”完全是两个独立问题。

**必须回答：**

- `hooks` 是不是一个过于宽泛的权限？
- 工具参数、工具结果正文、工作区路径、提示词、可能含敏感数据的错误信息分别属于什么授权范围？
- 插件能否自行声明 `HookScope::All`？
- Observer 是否默认只收到必要身份、状态、大小与时间等摘要？
- 其他插件的数据何时可以跨扩展传递？

**修复方向：** 定义每一种能力的最小输入 DTO，避免将内部上下文直接序列化。让 Host 根据有效的作用域及数据授权构造输入。受信本机代码的定位能够简化隔离问题，仍需防止意外扩大数据传播。

---

## Q54 [High] “审计 Hook”如果可以丢事件，能否被称为可靠审计？

**源码证据：**

- `crates/host-core/src/hooks/observe.rs:76–105`：每个观察者目前有自己的队列与任务。
- 同文件 `140–150`：`try_send` 失败时记录丢弃数量。
- `crates/host-core/src/hooks/mod.rs:179–185`：公开的是观察队列容量和累计丢弃数。
- `SPEC.md:2351,2611`：诊断与观察允许丢失，业务真实结果不依赖 UI 或观察消费。

v2 提到“每个代次拥有独立的 bounded channel + observer task”，这里甚至可能误把当前每个 Observer 独立队列退化为每代共享队列。

**反例：**

- A 审计插件写入缓慢，堵住其他观察插件。
- G1 工具执行完成，审计事件排队期间 G2 发布，G1 Observer 被关闭，事件未送达。
- 同一个 Observer 看到 G2 的 SessionClosed，却从未看到 G1 的 SessionCreated。
- Gate B 拒绝执行后，后续 Gate C 没有运行。如果 C 兼任审计，它甚至不知道该操作发生过。

**必须回答：**

- 首期 Observer 的真实交付保证是什么？
- 丢弃是否按扩展或具体 Hook 独立统计？
- 同一扩展不同代的观察流是否承诺配对或完整顺序？
- 观察记录能否区分用户拒绝、策略拒绝、工具失败、执行取消？
- 需要可靠审计时，是读取已有持久化业务事实，还是改造整个 Host 事务模型？

**修复方向：** 首期明确为尽力观察，保留每个消费者的隔离与丢弃事实。可靠审计有真实需求后再设计独立的持久性契约，禁止把普通 Observer 当作合规审计凭据或安全执行前置条件。

---

## Q55 [High] `commands.call` 是否正在形成绕过 ToolPolicy 的第二条业务执行路径？

**源码证据：**

- `crates/host-runtime/src/tools/batch.rs:249–327`：工具调用先执行策略和审批，再进入真实工具实现。
- 同文件 `355–409`：Gate 只能收紧基础策略。
- `crates/host-core/src/runtime_resources/approval.rs:121–125,145–165`：外部工具在 Ask 下按可能产生修改处理。
- `crates/host-protocol/src/catalog.rs:13–27`：Operate 表达连接操作权。
- `crates/host-core/src/extensions/mod.rs:51–62`：工具绑定本身没有团队执行授权。

**反例：** 工单插件同时公开：

```text
Tool:     ticket_delete
Command:  ticket:delete
```

工具路径进入 BeforeToolcall 安全检查与用户审批，命令路径直接执行同一删除实现。安全 Hook 的作者可能以为所有被 Host 调度的删除操作都会受到保护，实际上只有工具路径被覆盖。

需要注意，用户主动执行命令与模型自主调用工具本来就可以具有不同权限策略；关键是必须清楚定义差异。

**必须回答：**

- `Operate` 是否意味着用户允许调用此插件提供的所有业务动作？
- `BeforeToolcallHook` 的承诺范围究竟是 Host 执行的模型工具，还是所有扩展动作？
- 一个 Command 能否要求 Host 执行工具、访问其他插件或修改 Session？
- 如果 Command 可以复用 Host 工具，它从哪里获得真正的执行上下文？没有 Turn 时谁拥有审批和持久化？
- UI 上的操作能否绕开管理员明确要求跨入口适用的安全限制？

**修复方向：** 区分用户直接命令、模型工具和 Host 内部动作三种调用来源。首期允许命令只执行其拥有的业务逻辑，不开放任意 Host RPC、ToolSet 或跨插件调用。共享业务实现可以在插件内部完成，但每种入口有明确的授权与审计边界。

---

## Q56 [High] 纯工作流插件没有 Driver，也没有 Tool，那么它究竟能从 Host 获得什么？

**源码证据：**

- `crates/host-core/src/extensions/driver.rs:10–25`：Driver 获得模型描述、工作区及提示词构建上下文。
- `crates/host-core/src/extensions/mod.rs:51–62`：ToolProvider 有专属绑定上下文。
- `crates/host-core/src/hooks/prepare.rs:4–11`：Prompt Hook 有独立上下文。
- `crates/host-core/src/host/workspace.rs:6–24,29–42`：工作区查询携带 Session 身份与配置版本，使用受管工作区绑定。
- `crates/host-core/src/turn_binding.rs:156–248`：TurnCapability 涉及一整套带生命周期约束的 Host 操作。

v2 的命令请求只有 args、session_ref、action、cursor，没有定义 Host 到插件的执行上下文。

**反例：** 用户想写一个纯 Python 工作流插件：

```text
/review:open
→ 展示当前 Session 工作区的待评审文件
→ 选择文件查看详情
→ 提交评审
```

一个裸 SessionRef 不告诉插件工作区实际位置、当前绑定状态或可使用的工作区能力。若为了实现该场景直接把 HostClient 或 Host 凭据交给插件，又会破坏最小权限。

**必须回答：**

- 无 Session 的全局命令是否可以正常执行？
- Session 绑定命令究竟能够取得哪些只读事实？
- 工作区路径是由 Host 绑定后的权威值，还是插件自行猜测？
- 用户切换工作区但 Host config_revision 未变化时，原面板动作还能否作用于旧工作区？
- Command 对 Host 内部能力的长期扩展入口是什么？

**修复方向：** 为命令定义最小、可选且稳定的调用上下文。优先提供明确业务需要的事实，避免把 TurnCapability 或通用 Host RPC 隧道直接暴露给插件。

---

## Q57 [High] L1 UI 被称为可选投影，但续页与动作是否只能通过 UI 才能发现？

**源码证据：**

- `crates/host-protocol/src/directories.rs:23–55`：现有分页结果直接携带目录数据与 next_cursor。
- `crates/host-protocol/src/observation.rs:181–183`：HistoryPageData 也将续页信息放在业务协议里。
- `crates/host/src/operations.rs:222–258`：进程内与 RPC 复用同一 typed operation table。
- `SPEC.md:2611`：业务完整结果不依赖 UI 消费。

v2 规定：

```text
data 是业务权威
view 是可选投影
```

但原始设计中的 `next_cursor`、`action_id`、`item_id`、`disabled_reason` 与 `revision_token` 的真实关联可能只在 View 内出现。

**反例：** CLI 请求工单列表拿到 20 条记录，剩余还有 200 条；如果 `next_cursor` 仅存在于 `ExtensionView::List`，CLI 想获取完整业务结果就必须理解 UI Schema。脚本想执行某条工单动作时也可能被迫解析 Button 或 ListItem。

**必须回答：**

- 无 UI 客户端如何发现续页和业务动作？
- 业务对象 ID 和动作前置条件是否独立于 UI 的列表索引与展示文案？
- UI 不可生成、格式不合法或过大时，已经成功取得的业务结果是否仍可用？
- 有副作用命令已经执行成功但 View 校验失败，返回什么状态？
- `data` 超出单帧上限时，有没有明确的业务分页或拒绝契约？

**修复方向：** 机器客户端的完整操作协议应独立成立。业务 continuation 和对象操作信息不能只藏在 UI 中。View 可以引用这些业务事实，禁止成为唯一可执行入口。

---

## Q58 [High] 静态扩展热开关和外置进程热更新，是否共享了真正相同的配置与发现契约？

**源码证据：**

- `crates/host-core/src/runtime_resources/builder.rs:59–85`：现有静态扩展在 builder 组装阶段登记。
- `crates/host-core/src/config/directory.rs:313–332`：Host 的配置来自统一文件加载过程。
- `crates/host-core/src/extensions/registry.rs:16–32,57–65`：静态注册与发现仍然以具体核心能力分类。
- `crates/host-protocol/src/descriptions.rs:15–30`：已有发现只表达外部 Agent。

**反例：** 一个工单管理模块先用 Python 编写，后续为了离线部署改成静态 Rust 实现。用户应当能够保留原来的：

- 工具选择；
- 业务命令身份；
- Hook 顺序；
- 权限配置；
- TUI 交互；
- 业务数据。

如果静态模式只能配置 `enabled`，进程模式才有 `capabilities`、参数和插件配置，最终就会产生两种不同的扩展产品模型。

**必须回答：**

- 静态和外置包是否都支持同一份业务配置？
- 包级业务配置与进程 `command/args/env` 如何区分？
- 谁负责业务配置校验、必需贡献与命名空间检查？
- 相同 ExtensionId 从进程迁移到静态实现时，什么条件下允许显式迁移？
- `host.extensions` 能否完整发现纯工具、纯 Hook、纯命令插件，而无需依附 Driver？

**建议的最小配置职责：**

```text
ExtensionDeclaration
  id
  enabled
  implementation   // builtin / process 及其启动细节
  settings         // 扩展业务配置
  grants           // Host 允许的能力范围
```

这是职责示意，不要求首期照搬字段名称。重点在于：**扩展的业务身份和贡献契约不应被启动方式决定。**

---

## Q59 [High] 单 Turn 冻结后，核心已有的 `agent` 工具仍可能通过 TurnCapability 偷读新代配置。

这是重新从通用多插件协同角度追踪后发现的额外跨代路径。

**源码证据：**

- `crates/host-core/src/turn_binding.rs:178–182`：`max_active_team_members()` 直接读取当前 Host configuration snapshot。
- 同文件 `190–205`：`model_supports_web_search()`、`available_models()` 重新查询当前 Host model list。
- `crates/host-core/src/team/lifecycle.rs:61–69`：创建委派时使用当前 Team 上限。
- `crates/host-core/src/team/projection.rs:71–78`：团队概览重新读取模型列表和上限。
- `crates/host-core/src/runtime_resources/resolver.rs:86–91`：`agent` 工具绑定的是 TurnCapability。

**反例：** G1 Turn 已冻结模型、工具、Hook，G2 修改模型列表、禁用某个执行器或降低团队上限。G1 在途 `agent.inspect`、`agent.create` 通过 capability 读取 G2 配置。即使新 Supervisor 的 TurnGenerationSnapshot 实现完全正确，这些路径仍会跨代。

**必须回答：**

- 冻结边界是否包含 Agent 工具实际消费的配置事实？
- 哪些属于必须冻结的执行配置，哪些属于必须读取当前值的实时业务状态？
- 新建委派作为一个新接纳行为，是否应该使用最新安全限制？
- G1 模型看到的可用 Agent、工具与模型列表，与 G1 实际能调用的目标是否一致？

**修复方向：** 不应笼统禁止所有实时读取。应把冻结配置、实时业务事实、实时授权与撤销边界明确分开，逐个审计现有 capability 方法。这个问题与任何具体 Driver 实现无关。

---

## Q60 [High] 纯 Tool 插件的 `tools.call` 返回结构是否保留了 Runtime 已经建立的真实执行语义？

**源码证据：**

- `crates/host-runtime/src/tools/tool.rs:23–47`：ToolContext 包含取消、deadline 和增量输出。
- 同文件 `102–109`：ToolSpec 只检查描述及 schema 对象、嵌套等基本结构。
- 同文件 `281–293`：`ToolExecutionOutcome` 明确区分 Completed、Failed 和 ToolError。
- `crates/host-runtime/src/tools/batch.rs:232–235,321–351`：普通业务失败允许模型继续，内部执行错误等可以终止当前批次。

**反例：** 一个代码检查工具返回“发现 17 项错误”并附带完整报告。它属于运行完成但业务检查失败，仍有模型需要阅读的结果。若插件只返回 JSON-RPC error，Host 可能丢失报告或错误终止整个 Turn。

另一个反例：插件声明输入参数包含必填 `path`，模型却提交空对象。现有 ToolSpec 检查不能证明实际调用参数满足完整 JSON Schema。

**必须回答：**

- 普通业务失败、执行器错误、协议错误、取消、超时如何映射到已有 Runtime 契约？
- 是否支持保留失败工具的有效输出？
- 长时间运行工具如何提供标准工具卡片中的实时输出？
- 工具 schema 是模型声明还是 Host 实际执行参数验证器？具体校验职责在哪里？
- 是否要求外置工具遵循与静态工具完全相同的结果、审批及历史语义？

**修复方向：** IPC 协议应在边界转换为既有 ToolExecutionOutcome 和 ToolError。不要为进程工具重新发明另一套工具状态模型，也不要声称现有 ToolSpec 已经提供完整 JSON Schema 执行校验。

---

## Q61 [High] 多插件并存下，一个配额插件失败是否会抹掉其他插件已取得的真实结果？

**源码证据：**

- `crates/host-core/src/extensions/registry.rs:146–170`：按 provider 分组后顺序执行，任意一个 `.await?` 失败都会使整个查询直接返回错误。
- `crates/host-protocol/src/usage.rs:282–289,315–335`：现有 quota 协议已经支持按 profile 表达 Ok、Unavailable、Error，并包含 source。
- `crates/host-core/src/agent.rs:88–97`：查询目标来自实际 Agent 配置。

**反例：** A 插件返回了准确配额，B 插件进程崩溃，C 插件尚未查询。整个 usage.quota 调用直接失败，A 的真实结果丢失，C 得不到执行机会。

此外，插件可以返回 `QuotaProfileRow.source`，若 Host 不核对，B 有机会把自身数据标成 A 的来源。

**必须回答：**

- 多插件聚合是全有或全无，还是保留部分结果？
- 发生插件级故障、无法识别具体 profile 时，如何表达真实来源和故障范围？
- 谁核验或填充 quota source、Agent 归属与 profile 的唯一域？
- 不同行业插件同样使用 `default` profile 时，TUI 如何避免错误合并？
- 为什么同一 ExtensionId 必须同时承担 Driver 和 Quota？这是首期特定消费约束，还是永久生态规则？

**修复方向：** 保留现有业务槽位的实际语义，明确每个来源的失败边界。不要为了制造部分成功而捏造未知 profile 和数值；也不要把现有 Driver quota 模型推广为所有业务指标必须适配的通用模型。

---

## Q62 [High] 独立外置插件应当如何跨 MiniCore 版本存活？Host/TUI 配对升级没有解决这个问题。

**源码证据：**

- `crates/host-protocol/src/descriptions.rs:15–30`：既有 Host 公共协议使用闭合 DTO。
- `crates/host-protocol/src/catalog.rs:29–50`：Host 公开方法使用静态目录。
- `crates/host/src/operations.rs:239–250`：受支持的方法由静态实现表确定，不是运行期能力协商。
- `docs/rules.md` 的外部协议边界规则要求容忍无害扩展字段、严格守住执行安全。

Host 和 TUI 可以一起发布，用户自己维护的 Python、Go、TS 插件不一定能在每个次版本同步更新。

**反例：** 0.21 的 Python 插件在 0.22 Host 上收到一个新增的可选字段；或者 0.22 插件在 0.21 Host 上声明一项必须遵守的新安全语义。双方都声称支持 `protocol_version: 1`，但实际能力不兼容。

**必须回答：**

- 插件协议版本与 Host 产品版本是否独立？
- 不认识的可选字段是否允许忽略？
- 不认识的必需能力、执行语义和安全约束是否明确拒绝？
- 初始化握手后，本代贡献是否冻结，能否在运行中悄悄修改工具 schema？
- 一套插件是否可以跨多个 Host 产品版本继续独立运行？

**修复方向：** 首期可以只有一个插件协议主版本，明确必需能力检查与可选字段演进规则。无需先做复杂版本谈判、SDK 生成器和兼容矩阵平台，但不能把插件生态的生命周期绑死在两仓配对升级上。

---

## Q63 [Medium] 多插件协同是否真的需要插件间服务总线、依赖图和显式加载顺序？

**源码证据：**

- `crates/host-core/src/hooks/mod.rs:41–68`：已有确定性的 Hook 顺序。
- `crates/host-core/src/hooks/gate.rs:38–85`：已有拒绝、审批合并及风险提升语义。
- `crates/host-runtime/src/tools/batch.rs:371–409`：Host 已经可以组合基础策略与附加 Gate。
- `crates/host-core/src/runtime_resources/resolver.rs:85–122`：多个提供者可以汇合到同一冻结 ToolSet。

典型组合：

```text
Tool A
  → Host ToolPolicy
  → Gate B
  → Gate C
  → Host Approval
  → Tool A 实际执行
  → Observer D / E
```

这已经是有价值的多插件协同，不要求 A 知道 B、C、D、E 的进程或协议。

**必须回答：**

- 哪个已经确认的业务案例要求插件直接调用另一个插件的私有服务？
- 若没有，为什么要设计插件 RPC 总线、依赖求解、加载拓扑和循环调用机制？
- 如果多个 Hook 希望优先执行，是否继续使用已有 priority + extension_id + hook_id 的确定性规则即可？
- 插件组合失败时，是否沿用每个能力的真实失败语义，而不给全部扩展统一套一个机械重试策略？

**建议：** 首期通过 Host 现有正交原语组合扩展，明确不提供任意插件互调。将来出现真实需求再添加受限的共享能力。

---

# 对长期架构的总体建议

## 1. 架构中心改为扩展包及其贡献，不再以 Driver 为中心

```text
                         Host
                          │
              Published Configuration
                          │
              Published Extension Set
                          │
        ┌─────────────────┼─────────────────┐
        │                 │                 │
 Static Rust Package  Process Package   Other Package
        │                 │                 │
        └─────────────────┼─────────────────┘
                          │
                 Host-owned Registrar
                          │
    ┌──────────┬──────────┼──────────┬──────────┐
    │          │          │          │          │
  Tools      Hooks     Commands    Drivers    Quota
    │          │          │          │          │
 Runtime    Gate /     Business    External   Existing
 ToolSet    Observe    Result      Executor   Quota UI
                          │
                   Optional L1 View
```

这里的关键约束是：

- 包身份和生命周期独立于具体业务能力。
- 静态与进程只是两种实现加载方式。
- 同一种贡献只能有一条 Host 权威执行路径。
- UI 是业务结果的可选投影。
- 进程管理是基础设施，Driver 是业务能力。
- ACP 可以是 Driver 的具体实现或加载适配方式，不需要渗透通用协议的其他能力。

## 2. 不要为了“通用”把所有能力压成一个万能接口

以下接口具有根本不同的生命周期与权限语义：

| 能力 | 调用来源 | 结果权威 | 失败影响 |
|---|---|---|---|
| Tool | 模型或受控执行器 | Runtime 工具结算 | 单次操作或当前 Turn |
| Gate Hook | Host 决策流程 | Host 安全裁决 | 拒绝或要求审批 |
| Prompt Hook | Prompt 构建流程 | Host 提示词组装 | 按 required 规则 |
| Observe Hook | 已发生的业务事实 | 原业务记录 | 允许独立丢弃或失败 |
| Command | 用户、CLI、操作连接 | 命令执行结果 | 独立命令 |
| Driver | Session 执行 | Host Turn 协调器 | 整个执行尝试 |
| Quota | 按需只读查询 | 对应来源的真实观测 | 相应查询来源 |

这些接口适合共享安装、发布、连接、诊断、取消和关闭基础设施。它们不应共享一个可以自由扩大权限的万能 `invoke(method, params)` 业务接口。

## 3. 最小验收矩阵必须改变

下一阶段不能只用一个同时具备所有能力的 Python 示例证明架构成立。至少需要以下独立样本与组合：

| 验收场景 | 必须证明 |
|---|---|
| 纯 Python 工具 | 不需要 Driver、Quota、Command 或 UI |
| 静态 Rust 安全 Gate | 能约束外置工具，不能被后注册插件覆盖 |
| 外置安全 Gate | 崩溃或必需贡献缺失不能静默放行 |
| 纯观察插件 | 慢消费者与崩溃不阻断其他 Observer 或主业务 |
| 纯命令插件 | 无 Session、无 Turn、无模型仍可获得完整业务结果 |
| 命令 + L1 面板 | CLI 完整可用，TUI 不需要任何插件业务分支 |
| 非 ACP 外部执行器 | 无需依赖 ACP 方言、MCP 或特定厂商配置 |
| 混合多插件 | A 工具、B Gate、C Observer、D 面板独立治理 |
| 独立热开关 | 禁用一个插件不误关其他插件的共享实例 |
| 跨代更新 | G1 旧业务真实完成，G2 新业务使用一致的新贡献集合 |

---

**最终评审意见：仍不放行定稿。**

上一轮发现的 Supervisor 生命周期与执行安全问题依然成立。本轮最重要的新增阻断项是 **Q50 包级身份、Q51 多扩展贡献合并、Q52 必需安全贡献缺失**。

尤其需要避免落入这样一种结果：MiniCore 成功获得了功能强大的外部 Agent 加载器，却依然无法自然承载一个没有 Driver 的普通业务插件。

长期架构的首要证明，应当是**最简单的插件只需要实现自己真正提供的那一种能力，同时完整获得 Host 的治理保障。**

---

## Round 3：主架构师生态级定稿答卷（v3）

你的 Round 2 补充评审（Q50–Q63）直接把整个架构拉升了一个维度——我完全同意“**从以 Driver 为中心彻底转向以 Extension Package（包身份 + 正交贡献）为中心**”这一核心转向，让不含任何 Agent/Driver/ACP 概念的纯工具、纯 Hook、纯观察、纯命令+L1 UI 插件成为一等公民。

以下是逐条回应 Q50–Q63 并整合前两轮全部修订后的 **v3 最终收敛方案**，请你做 **Round 3 终审裁决**（判断是否可以签字放行进入正式设计报告，以及是否还有任何残余 Blocker/High）：

---

### 1. 包级一等身份与代次/实例分离（解 Q50）
彻底拆分 5 个不重叠的身份与生命周期概念：
- `ExtensionId`：全局唯一的稳定包身份（复用合规标识符与保留字规则），统一用于 `host.json` (`extensions.<id>`)、`host.extensions` 发现、工具命名空间 `<ext_id>.<tool>`、命令命名空间 `<ext_id>:<cmd>`、Hook 归属 `HookMeta.extension_id`。
- `ExtensionInstanceId(u64)` + `ExtensionInstance`：所有运行期资源（静态包实例或外置子进程及有界任务）的统一生命周期载体，暴露统一的 `shutdown(&self) -> BoxFuture<'_, Result<(), Fault>>` 与本地健康态 `health() -> ExtensionHealth`。无 Driver 的纯审计日志静态包或纯工具进程包均直接拥有一份包级 `ExtensionInstance` 生命周期；同一包贡献的多个 Tool/Hook/Command 共享同一份 `ExtensionInstance`。
- `GenerationId(u64)`（绑定 `config_revision`）：一次 Host 配置发布代次，由 `ExtensionRuntimeSupervisor` 持有其 `GenerationSlot`（状态 `Preparing -> Active/Aborted -> Draining -> Reaping -> Closed/Failed`）和 `GenerationLease` 租约计数。
  - Supervisor 另维护 `instances: HashMap<ExtensionInstanceId, InstanceSlot { used_by_generations: HashSet<GenerationId>, ... }>`：静态实例若被 G1、G2 共同引用则保持存活；当 G2 禁用某静态包且 G1 租约归零时，**仅关闭该已脱离的 `ExtensionInstanceId`**，绝不误关其他包共享的实例；G3 重新启用时由 Factory 构造全新 `ExtensionInstanceId`。
- `PublishedExtensionSet`：每代不可变的合并贡献表（`packages`、`tools`、`hooks`、`commands`、`drivers`、`quotas`）。
- `ExternalAgentId` / `ExternalSessionBinding`：严格退回 `Driver` 能力域内部；`ExternalSessionBinding` 绑定 `(ExtensionInstanceId, ExternalSessionKey)`，`Session::close()` 永远路由到实际创建该会话的 `ExtensionInstanceId`。

### 2. 隔离的包贡献构建与 Host 唯一原子合并（解 Q51）
- **删除 `ExtensionRegistrar::set_hooks()` 与 builder 整表覆盖入口**。
- 每个包（静态 Factory 或外置 `ext.initialize`）只填充自己专属的受限 `PackageContributions`（Host 强制校验所有工具前缀 `<ext_id>.*`、命令 `<ext_id>:*`、Hook `extension_id == <ext_id>`、Driver/Quota `id == <ext_id>`，且严禁越出 `grants`）。
- Host 通过**唯一合并通道 `PublishedExtensionSet::merge()`** 统一合并静态与进程贡献，直接复用现有 `HookRegistry` 的 `(priority, extension_id, hook_id)` 确定性排序与重复键拒绝：后注册的包 B 绝对无法覆盖或删掉包 A 的安全 Gate；候选阶段任一包失败或冲突，整个候选槽位转 `Aborted` 并立即回收本候选已启动的全部新实例，原 `Active` 代（G1）零污染。

### 3. `grants`（权限上限）与 `required`（必需安全下限）分离（解 Q52）
- `host.json` 中每个扩展配置拆分两项显式声明：
  - `grants`：允许该扩展贡献的能力白名单上限，细粒度拆分为 `tools`、`hooks.before_prompt`、`hooks.before_toolcall`、`hooks.observe`、`hooks.observe.payload`（默认关闭）、`commands`、`driver`、`quota`，以及显式 `hook_scope` 上限（默认受限，需显式授予 `"all"` 才能注册全局作用域）。
  - `required`：要求该扩展在候选代**必须**兑现的贡献契约（如 `{ kind: "hook", point: "before_toolcall", hook_id: "fs-guard", scope: "all" }`）。
- `prepare` 合并期逐项核对：超出 `grants` 拒绝；`required` 中任一项缺失、被降级为 Observer 或作用域收缩，整次发布候选直接拒绝（G1 继续生效）。配合运行期进程崩溃时 Gate fail-closed，彻底堵死“安全 Gate 静默消失”的漏洞。

### 4. 最小数据授权边界与独立 Observer 隔离（解 Q53、Q54）
- **最小输入 DTO（不直接序列化 Host 内部结构）**：
  - `hooks.before_prompt`：仅获 `{ agent_id, session_id, turn_id, model, workspace_root? }`；
  - `hooks.before_toolcall`：获 `{ tool_name, arguments, workspace_root?, agent_id, session_id, turn_id }`；
  - `hooks.observe`：默认仅获**元数据摘要**（`{ event_kind, agent_id, session_id, turn_id, tool_name?, outcome, decision_reason?, output_bytes?, duration_ms? }`，不含工具结果正文与提示词）；仅显式授予 `hooks.observe.payload` 时才提供有界脱敏片段。
- **保留每个 Observer 独立有界队列与独立任务（纠正 v2 措辞，解 Q54）**：
  - 慢 Observer 或崩溃 Observer 绝不阻塞其他 Observer 或主业务；
  - 丢弃计数按 `(ExtensionId, hook_id)` 独立统计与暴露；
  - 事件明确区分策略拒绝、Gate 拒绝、用户拒绝、工具业务失败与取消；
  - 明确承诺定位为**尽力观察**（不承诺跨代 `SessionCreated`/`SessionClosed` 配对）；强合规审计读取 Host 既有持久化 History v3 / 诊断账本，不以普通 Observer 作为合规凭据。

### 5. 命令边界、只读上下文与 UI 无关的完整机器协议（解 Q55、Q56、Q57）
- **调用来源分离（解 Q55）**：
  - 模型/Driver 工具调用 → 必走 `ToolPolicy` + `BeforeToolcallHook` + 串行审批 + History v3；
  - 用户显式命令（`extension.call`，`Command + Operate`）→ 只执行扩展自有业务逻辑，不向扩展暴露 `ToolSet`、`TurnCapability`、Host 凭据或跨插件调用；`BeforeToolcallHook` 明确只承诺约束模型/Driver 工具路径（若需禁掉某扩展命令，直接不授予 `commands` 或禁用扩展）。
- **最小只读命令上下文（解 Q56）**：
  - 支持无 Session 的全局命令（`session_ref: None`）与绑定 Session 的命令（`session_ref: Some(ref)` + 可选 `expected_session_revision`）；
  - Host 校验调用者对目标 Session 的权限后，向插件构造最小只读 `CommandContext { host_id, config_revision, session: Option<{ agent_id, session_id, session_config_revision, workspace_root: Option<PathBuf>, model }> }`；`workspace_root` 为 Host 绑定的权威规范路径；工作区切换导致 `session_config_revision` 变化时，旧面板动作被 `expected_session_revision` 拦截。
- **UI 无关的完整业务协议（解 Q57）**：
  - `ExtensionCallResult { data: Value, next_cursor: Option<String>, actions: Vec<ExtensionActionSpec>, view: Option<ExtensionView>, view_warning: Option<String> }`；
  - 分页游标 `next_cursor` 与可用业务动作 `actions`（含 `action_id`、`target_id`、`revision_token`、`enabled`、`disabled_reason`）全部是一等业务字段；`view` 仅做可选投影引用它们；
  - 若业务执行成功但 `view` 校验失败或超限，**保留完整 `data` / `next_cursor` / `actions`**，置 `view: None` 并附 `view_warning`，绝不把已成功的副作用伪报成失败；`data` 超单帧上限显式报错拒绝。

### 6. 双模式统一配置与发现、`TurnCapability` 边界与工具语义对齐（解 Q58、Q59、Q60）
- **统一配置与发现（解 Q58）**：静态（`kind: "builtin"`）与外置（`kind: "process"`）共用完全一致的 `id`、`enabled`、`settings`、`grants`、`required` 声明；`process: { command, args, env }` 仅为进程实现的启动细节；`host.extensions` 改为包级发现 `packages: Vec<ExtensionPackageDescription>`，完整覆盖纯工具/纯 Hook/纯命令/Driver/Quota 五类包，不依附 Driver。同一 `ExtensionId` 从 `process` 显式改配置切换为 `builtin`（或反之）通过 `/reload` 按新代次正常迁移，原有工具/命令/Hook/settings 契约全部延续。
- **`TurnCapability` 冻结 vs 实时清单（解 Q59）**：
  - 冻结于 `TurnGenerationSnapshot`（G1）：模型描述、ToolSet、ToolPolicy、HookRegistry、压缩提示词、系统提示词前缀装配、外部 Driver 实例；
  - 有意读取实时 Host 状态：新委派接纳（`agent.create`）及对应可见目录（`agent.inspect`）读取当前活跃上限、draining 围栏与可用目标，确保新委派不会绕过 G2 刚收紧的安全上限，且 `inspect` 所见与 `create` 实际可接纳保持一致。
- **外置工具与 Runtime 1:1 语义映射（解 Q60）**：
  - `tools.call` 接收 `{ call_token, name, arguments, deadline_ms, workspace_root? }`，支持经 `tool.output` 流式推送增量到 `ToolContext::emit_output`；
  - 明确区分 `status: "completed"`（`ToolExecutionOutcome::Completed`）、`status: "failed"`（`ToolExecutionOutcome::Failed`，保留完整报告供模型续跑）与 JSON-RPC error / 崩溃 / 超时（`ToolError`）；
  - 明确声明 `ToolSpec` 仅做结构与嵌套检查，完整 JSON Schema 业务参数校验由工具实现自身负责并返回 `Failed`。

### 7. 多插件配额容错、独立插件协议版本与零插件互调总线（解 Q61、Q62、Q63）
- **多插件配额部分结果与来源强制归属（解 Q61）**：`query_quota` 改为按 provider 隔离执行，单插件失败不抹掉其他插件结果，并为失败来源的已配置目标诚实输出 `QuotaStatus::Error`（不捏造未知 profile 或数值）；Host 强制核验/覆写 `row.source` 防跨来源冒充；TUI 按 `(source, profile)` 联合键区分不同扩展的 `"default"`。`usage.quota` 保持面向外部 Agent 账号配额，不强行塞入非 Agent 指标。
- **插件协议版本独立演进（解 Q62）**：外置插件使用独立 `ext_protocol_version: 1`（与 Host 产品版本 `0.21/0.22` 解耦），遵循“未知可选字段忽略、未知必需能力/安全语义握手即拒绝、握手后本代贡献完全不可变”。
- **明确不引入插件互调总线（解 Q63）**：多插件协同通过 Host 现有正交接缝（Tool → ToolPolicy → 多 Gate → Approval → Tool 执行 → 多 Observer）与确定性 Hook 排序完成，不造插件服务总线、依赖求解器或拓扑加载器。
- **完全采纳你的 10 场景生态验收矩阵**（纯 Python 工具、静态安全 Gate 约束外置工具、外置安全 Gate 缺失/崩溃 fail-closed、纯观察者慢消费/崩溃隔离、无 Session 纯命令、命令+L1 面板、非 ACP 外部执行器、混合多插件、独立热开关不误关共享实例、跨代更新）。

请做 **Round 3 终审裁决**：这份 v3 架构是否已经闭合全部 Blocker 与 High、可以放行输出最终架构设计报告？若还有必须补正的细节，请直接给出精炼条款。

---

## Round 3：独立 Reviewer 终审裁决（B1–B5 / H1–H9 与条件放行）

# Round 3 终审裁决：架构方向通过，附条件放行设计报告

**可以进入正式架构设计报告编写，但不能宣称全部 Blocker / High 已闭合。** v3 已经解决通用扩展生态最重要的抽象问题，剩余问题可以通过明确设计条款收敛，不需要再进行一轮全面架构重构。

已重新核对 `minicore-host@2a0af49`、`minicore-tui@641a0ba`，两仓工作区干净。以下为只读源码审校结果，未运行 Cargo。

## 一、已通过的核心架构决策

以下设计建议正式冻结，避免继续反复讨论：

- **包级一等身份**：Extension Package 独立拥有生命周期，Driver 仅为可选贡献。
- **双模式统一治理**：静态 Rust Factory 与外置进程共用贡献、校验、发布、发现和关闭机制。
- **贡献隔离与合并**：扩展只能提交自身贡献，Host 独占合并与冲突裁决权。
- **权限上限与必要能力分离**：`grants` 与 `required` 各司其职。
- **Hook 正交组合**：复用现有 Gate、Prompt、Observe 语义和确定性排序。
- **工具与命令分离**：模型工具走 Runtime，用户命令执行插件自身业务。
- **业务结果独立于 UI**：`data`、`actions`、`next_cursor` 为机器接口，View 仅为可选投影。
- **L1 交互边界**：动态限定命令、通用面板、受控原语，无任意 RPC、Shell 或远程渲染代码。
- **独立插件协议版本**：不绑定 Host 产品次版本。
- **不引入插件互调总线、依赖求解器、动态 Rust ABI、文件监听器。**

这些决策已经构成一套足够稳定的长期架构骨架。

---

## 二、残余 Blocker：正式报告必须补入的五条硬约束

### B1 [Blocker] 修正工具命名空间的非法语法

v3 仍然使用 `<ext_id>.<tool>`。

`crates/host-runtime/src/tools/types.rs:151–165` 明确限定 ToolName 为：

```text
1–64 bytes
[A-Za-z0-9_-]+
```

`.` 无法通过校验，ExtensionId 本身也允许达到 64 字节。

**必须补正：**

> 内部工具身份使用结构化 `ToolId { extension_id, name }`。模型可见工具名必须满足既有 ToolName 语法、总长度限制和无歧义归属规则，在候选合并阶段统一验证。禁止直接拼接 `.`，禁止静默截断和有损替换。

不必为了实现命名空间修改整个 Runtime 和模型协议。

### B2 [Blocker] 明确唯一发布权威与原子租约接纳

v3 的 `used_by_generations` 已解决一部分静态共享实例所有权问题，但还没有明确 Q26–Q28 的发布原子性。

证据：

- `crates/host-core/src/host/configuration_directory.rs:67–78,109–128`：初次 prepare 发生在 Host 构造前。
- `crates/host-core/src/host/configuration.rs:381–409`：现有发布权威为配置快照。
- `crates/host-core/src/control/network.rs:123–131`：提交临界区禁止 I/O 和重入。

**必须补正：**

> 每次 Host 启动先建立独立的运行资源所有者，初次启动成功后由 Host 接管，失败时负责实际清理。GenerationId 是 Host 运行实例内独立分配的候选身份，仅在成功发布时关联 config_revision；失败候选不得与后续候选复用同一身份。
>
> `PublishedConfiguration` 是唯一业务发布权威，直接持有对应代次的接纳对象。读取快照、核验预期版本、取得首份 GenerationLease 与旧代停止接纳必须具有共同线性化边界。Supervisor 只管理生命周期，不独立决定业务当前代次。

### B3 [Blocker] force 取消必须发生在等待租约归零之前

证据：

- `crates/host-core/src/host/shutdown.rs:130–191,225–265`
- `crates/host-core/src/session/runner/tool_cleanup.rs:39–109,155–176`
- `crates/host-core/src/extensions/shutdown_tracker.rs:30–65`

若插件卡死，等待租约归零后才关闭插件，可能造成永久循环等待。

**必须补正：**

> graceful 停止新的根业务接纳，允许既有已接受业务继续取得必要执行资源。force 立即向全部相关代次广播业务取消，必要时终止不响应的外部进程，再等待实际工作结算、租约归零和进程回收。取消请求、停止等待、实际终止与回收确认分别表达。
>
> 共享实例只在最后一个需要它的 Preparing、Active、Draining 代次释放实例使用权后关闭；任何实例最多执行一次最终 shutdown。未确认清理不得释放数据目录或宣告 Stopped。

### B4 [Blocker] 外置 Driver 协议必须补全远端会话建立与回调接纳状态机

v3 没有进一步回答 Q38、Q40、Q41。此前的五个回调仍不足以覆盖通用有状态执行器。

证据：

- `crates/host-core/src/resources.rs:94–108`：远端会话引用需要在提交输入前完成保存确认。
- `crates/host-core/src/session/runner/external_agent.rs:217–260`：校验 source 与 binding epoch。
- `crates/host-core/src/session/runner/external_agent/coordinator.rs:88–91,224–267`：完成认领只检查已经登记的在途工作。

**必须补正：**

> 有状态 Driver 必须有远端会话建立、替换及 Host 保存确认的明确协议；无状态 Driver 必须明确其所需历史输入来源。恢复域绑定稳定的非敏感业务身份，不把启动参数摘要视为真实账号身份证明。
>
> callback_token 绑定具体进程连接、扩展实例和活动父调用。按 Turn 顺序接纳回调，在异步调度前登记在途工作。完成认领必须排除未关闭波次、未处理回调、未结算工具、待提交历史与审批；终态后拒绝新增回调。请求 ID 的复用和迟到取消必须有明确围栏。

### B5 [Blocker／需求范围] 轻量外置适配器能力仍需保留或取得明确裁剪授权

用户补充“不要过度聚焦 ACP”没有撤销原始的轻量非 Rust 适配器需求。

**必须补正：**

> 长期架构保留外置适配器复用受信 Rust 协议引擎的接入方式。优先通过统一 process 协议中的受控贡献声明实现，具体协议引擎属于可选静态能力。通用扩展协议不暴露协议栈内部的自动放行权，也不强迫普通工具、Hook、命令插件依赖任何具体执行协议。

可以把该能力安排在后续阶段，不需要重新引入独立的外置适配器传输协议。

---

## 三、残余 High：九条可以直接写入报告的补正条款

| 编号 | 必须补正的设计条款 | 基线源码证据 |
|---|---|---|
| H1 | **静态实例复用必须以实例配置兼容为前提。** G1、G2 同时启用但 settings 改变时，禁止原地修改 G1 使用的实例；配置不兼容时重新创建实例。 | `crates/host-core/src/extensions/registry.rs:22–32` |
| H2 | **区分声明与已解析能力。** 禁用且从未启动过的工具允许保留配置引用，但没有可执行 ToolSpec；不得合成占位 schema。休眠目录 Agent 的默认 Session 元数据建立需与公开执行接纳分开。 | `crates/host-core/src/configuration.rs:79–87`；`agent/create.rs:104–107,324–341` |
| H3 | **休眠与重新开启不得错误消费输入。** 禁用围栏在实际接纳点核验；已接受未绑定输入保留归属，重新开启时仅解除对应资源阻塞；拒绝、已绑定和已结算输入绝不重放。 | `crates/host-core/src/session/input.rs:167–191`；`session/runner/mod.rs:394–429` |
| H4 | **保留明确的 pinned prefix 契约。** 自动压缩只刷新允许变化的指令字段，不重新绑定 workspace、工具、模型或权限；旧代不能把不再适用的前缀写回新代。 | `crates/host-core/src/runtime_resources/prompt_cache.rs:13–35,50–57`；`session/compactor/prompt.rs:426–438` |
| H5 | **候选启动前执行凭据排除。** 禁止引用集合包含历史累计凭据名与本次候选新引入的凭据名，基础环境白名单同样受约束。禁止静默改写机器结果、动作标识和 cursor。 | `crates/host-core/src/configuration.rs:117–145`；`host/configuration.rs:400–403` |
| H6 | **插件工具实际工作纳入 Turn 清理。** 超时、断线和 future Drop 不代表插件执行已结束；复用现有清理登记机制，响应与取消控制通道不得被业务并发上限耗尽。 | `crates/host-core/src/turn_binding.rs:75–96`；`session/runner/tool_cleanup.rs:39–109` |
| H7 | **后续视图动作绑定运行实例和目标版本。** 核验 host_incarnation、Host revision，以及适用的 Session revision 和业务对象 revision_token。依赖目标状态的动作不能通过省略可选版本字段绕过检查。 | `crates/host-core/src/host/discovery.rs:8–17`；`host/workspace.rs:6–24` |
| H8 | **关闭 UI 默认只停止展示和本地等待。** 已接纳命令由 Host 持有至结算。未定义精确取消目标及公开方法前，不承诺 Esc 可以取消后台业务。 | `crates/host/src/client/connection.rs:159–182`；`crates/host/src/deadline.rs:5–7` |
| H9 | **握手期 required 与运行期 required 分别定义。** 必需贡献存在不代表执行必然成功；安全 Gate 在崩溃、超时及非法响应时失败关闭。显式禁用与 required 冲突时，必须具有明确配置裁决。 | `crates/host-core/src/hooks/gate.rs:38–61`；`hooks/prepare.rs:31–65` |

---

## 四、v3 新发现的三处诚实状态问题

这三项不需要重新设计整体模型，但必须修正承诺。

### 1. [High] Observer 不能仅凭现有最终决策反推出拒绝来源

`crates/host-runtime/src/tools/batch.rs:249–319,371–409` 会合并基础策略和 Gate，并在最终决策阶段统一发射 Allow / Deny。

`crates/host-core/src/session/runner/interaction.rs:85–106` 当前也把部分不同原因映射到同一种 GateDecision。

因此，如果希望明确区分：

- Host Policy 拒绝；
- 某个安全 Gate 拒绝；
- 用户拒绝；
- 非法调用；
- 执行错误；

必须在**实际产生裁决的位置**保留来源，不能在 Observer 侧解析错误文案或根据事件顺序推测。

同时建议撤回“强合规审计直接读取现有 History v3 / 诊断账本即可”的承诺。`SPEC.md:2351` 已明确诊断允许丢失。现有历史可以作为业务事实依据，不能未经验证就承诺具备完整合规审计覆盖。

### 2. [High] Quota 插件级错误目前无法总是合法构造 `QuotaProfileRow`

`crates/host-protocol/src/usage.rs:315–336` 要求：

```rust
pub struct QuotaProfileRow {
    pub source: AgentSource,
    pub profile: String,
    // ...
}
```

但 `crates/host-core/src/extensions/mod.rs:34–40` 的查询目标只有 agent_name、source 和私有配置。Host 未必能独立确定 profile。

**补正：** 已知具体 profile 时返回该 profile 的 Error；无法识别 profile 时使用来源级错误，不得伪造 `"default"`、空字符串或未知数值。其他来源取得的有效结果继续保留。

### 3. [High] View 降级保证必须区分可解码与不可解码的回复

`crates/host/src/rpc/framing.rs:8–35` 展示了当前完整帧读取与解码边界。

v3 规定 View 无效时仍保留业务 data，这只在 Host 能够取得并解析业务结果的情况下成立。

如果插件的整帧因为 View 过大而超过传输硬上限，Host 连 data 都未取得，自然无法承诺返回完整业务结果。

**补正：**

- 完整回复已经收到、业务结果可解析、View 校验失败：保留业务结果，附 `view_warning`。
- 整帧超限、格式损坏、传输中断：报告协议或连接故障，明确副作用结果可能未知。
- 不允许自动重放已发出的有副作用命令。

---

## 五、最终签字意见

| 评审项目 | 裁决 |
|---|---|
| 长期通用扩展生态定位 | **通过** |
| 包身份与正交贡献模型 | **通过** |
| 静态／外置双模式统一治理方向 | **通过** |
| Hook 组合与授权方向 | **通过** |
| L1 UI 与无 UI 业务独立性 | **通过** |
| 插件协议独立演进 | **通过** |
| 发布原子性及生命周期完整契约 | **补正后通过** |
| 外部执行器与回调协议完整性 | **补正后通过** |
| 原始需求范围完整性 | **补正后通过** |
| 正式设计报告编写 | **附条件放行** |
| 直接按当前 v3 开始全面实现 | **暂不放行** |

**我的最终建议是结束本轮 Grill Me，开始输出正式架构设计报告。** 将上述 B1–B5、H1–H9 和三项诚实状态修正直接纳入正式方案，作为规范条款与验收条件，无需继续围绕抽象命名和框架层次展开新一轮讨论。

正式报告应把主要篇幅留给包贡献模型、发布与关闭时序、权限边界、可选 UI 的机器接口，以及多插件组合验收。具体厂商和协议只作为验证这些抽象是否成立的样本。
