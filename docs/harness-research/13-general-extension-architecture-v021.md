# MiniCore `0.21.0` 通用扩展生态架构设计报告（静态编译热开关 + 外置非 Rust 插件 + L1 协议级 UI）

> - **Purpose**: 定义 `minicore-host` 与 `minicore-tui` 在 `0.20.0` 扩展架构基础上的下一代（`0.21.0`）通用扩展生态演进方案：以 Extension Package 为一等公民，统一静态 Rust 扩展热开关、外置跨语言进程插件、协议级 L1 声明式 UI 及多插件组合治理。
> - **Baseline**: `minicore-host 0.20.0 (2a0af49)` · `minicore-tui 0.20.0 (641a0ba)` · **Target**: `0.21.0` · **Updated**: `2026-12-16`
> - **Status**: 经三轮独立源码级 Grill Me 审查（详见 [14-grill-me-general-extension-3rounds.md](14-grill-me-general-extension-3rounds.md)）附条件放行，已完整吸收 Round 3 五项 Blocker（B1–B5）、九项 High（H1–H9）及三条诚实状态补正，进入分阶段开发实施。

---

已就你提出的全部需求，基于当前 `0.20.0` 基线（`minicore-host@2a0af49`、`minicore-tui@641a0ba`）与独立 `reviewer` 完成 **三轮 Grill Me 架构拷问**（Round 1 拷问 25 项 Q1–Q25 → Round 2 跳出 `agy`/`acp` 扩展生态拷问 14 项 Q50–Q63 → Round 3 终审附条件放行，补入 B1–B5、H1–H9 与 3 项诚实状态修正）。全程只读，未改动任何代码文件。

以下为收敛定稿后的**通用扩展架构设计报告（面向 `0.21.0+`）**。

---

# MiniCore 通用扩展架构设计报告（双模式热治理 + 纯外置插件 + L1 声明式 UI）

## 一、需求总结与核心架构转向

### 1.1 你的四项核心目标

1. **双模式并存的扩展体系**：
   - **内置静态 Rust 扩展 + 运行期热开关**：保留 Cargo feature 编译裁剪，同时支持在 `host.json` 中热开启 / 热关闭已编入扩展，配合 `/reload` 免退出、免重编生效。
   - **纯外置非 Rust 插件**：支持 Python / TypeScript / Go / 独立二进制编写，免重编 Host，支持 `/reload` 确定性热更新与进程崩溃隔离，并保留轻量外置适配器复用受信协议引擎的演进路径。
2. **协议级 TUI 通用声明式 UI（L1）**：
   - 保留少量通用核心槽位（工具卡片、审批、通知、配额表），不再按业务无限增加专属槽位。
   - 新增固定挂载入口（动态 `/` 命令 + 通用视图面板）与极简声明式原语（`List` / `Detail` / `Actions`），让绝大多数扩展无需修改 TUI 即可交付完整界面，同时 UI 完全可选。
3. **通用生态视角（超越 `agy`/`acp`）**：
   - 架构不再以 `ExternalAgentDriver` 为中心，而是以 **Extension Package（包级身份 + 正交贡献）** 为一等公民。一个完全不知道 Agent、模型、Turn、ACP 的普通业务插件，也能完整参与注册、发现、权限、诊断、热开关与关闭治理。
4. **统一治理与防过度工程**：
   - 静态与外置模式共享同一套配置模型、贡献合并、权限边界、发布代次与关闭追踪；不引入插件互调总线、依赖求解器、动态 Rust `.so/.dylib` ABI 或磁盘文件监听器。

### 1.2 通用生态的六类共同设计样本

| 样本 | 对外贡献 | 绝不应被迫依赖 |
|---|---|---|
| 文件格式转换器 / 代码检查器 | `Tool` | Driver、Quota、UI |
| 敏感操作防护插件 | `BeforeToolcall Hook` | Driver、业务工具、UI |
| 审计观察插件 | `Observe Hook` | Driver、模型调用能力 |
| 工单 / 审查工作流面板 | `Command` + 可选 `L1 UI` | Agent、Session、Turn |
| 外部执行器（ACP 或自定义 HTTP/gRPC） | `Driver`（可选 `Tool` / `Quota`） | ACP 方言或特定厂商 |
| 混合多插件组合 | A 提供工具、B 约束执行、C 观察结果、D 提供面板 | 任意插件互知对方实现语言或进程 |

---

## 二、总体架构模型（Package-Centric Orthogonal Architecture）

```mermaid
flowchart TB
    CFG["host.json 统一扩展声明<br/>id · enabled · kind(builtin|process) · settings · grants · required"]
    PUB["PublishedConfiguration（唯一业务发布权威）<br/>绑定 GenerationId + config_revision + PublishedExtensionSet"]
    SUP["ExtensionRuntimeSupervisor（Host 级生命周期所有者）<br/>管理 GenerationSlot 与 ExtensionInstance 引用计数 / 回收"]

    CFG --> PUB
    PUB <--> SUP

    subgraph PKG["统一扩展装载层（同源校验与合并）"]
        S["Static Rust Factory<br/>(ext-agy / 安全Gate / 静态工具等)"]
        P["Out-of-process Plugin<br/>(Python / TS / Go / 二进制 · stdio JSON-RPC)"]
    end

    S -->|"隔离 PackageContributions"| MERGE["Host 独占校验与原子合并<br/>(去 set_hooks 覆盖)"]
    P -->|"ext.initialize + 隔离声明"| MERGE
    MERGE --> PUB

    subgraph CONTRIB["五类正交贡献（各走唯一 Host 权威路径）"]
        C1["Tools → Runtime ToolSet<br/>(ToolPolicy + Gate + 审批)"]
        C2["Hooks → 每代 HookRegistry<br/>(Prompt / Gate / 独立 Observer)"]
        C3["Commands → extension.call<br/>(data + next_cursor + actions + 可选 L1 View)"]
        C4["Drivers → ExternalTurnCoordinator<br/>(窄事实回调 + callback_token)"]
        C5["Quota → 隔离按源聚合<br/>(usage.quota)"]
    end

    PUB --> C1 & C2 & C3 & C4 & C5
    C3 -->|"机器接口"| CLI["CLI / 无 UI 客户端"]
    C3 -->|"可选 ExtensionView"| TUI["minicore-tui 通用 L1 面板<br/>(零插件业务分支)"]
```

### 五个互不混用的核心身份概念

| 概念 | 职责与边界 |
|---|---|
| **`ExtensionId`** | 全局唯一的稳定包身份（`[a-z0-9][a-z0-9_-]{0,63}`，禁止保留字），统一用于 `host.json`、发现目录、工具归属、命令命名空间与 Hook 所有权 |
| **`ExtensionInstanceId` + `ExtensionInstance`** | 真实运行资源载体（静态包实例或外置子进程及有界后台任务），统一暴露 `shutdown()` 与本地只读 `health()`；无 Driver 的纯工具/纯审计静态包同样拥有一等生命周期 |
| **`GenerationId`** | Host 运行实例内单调递增的候选/发布身份；仅在提交成功时关联 `config_revision`，失败候选永不复用同一身份 |
| **`PublishedExtensionSet`** | 单代不可变的合并贡献表（`packages`、`tools`、`hooks`、`commands`、`drivers`、`quotas`） |
| **`ExternalAgentId` / `ExternalSessionBinding`** | 仅属于 `Driver` 能力域内部；`ExternalSessionBinding` 绑定 `(ExtensionInstanceId, ExternalSessionKey)`，`Session::close()` 精确路由到实际创建该会话的实例 |

---

## 三、关键架构契约（已完整并入三轮 Grill Me 全部 B1–B5 / H1–H9 约束）

### 3.1 统一配置模型、热开关与工具命名空间

1. **双模式同构配置**：静态（`kind: "builtin"`）与外置（`kind: "process"`）共用同一套业务配置结构：
   ```json
   "extensions": {
     "agy": {
       "enabled": true,
       "kind": "builtin",
       "settings": {},
       "grants": ["driver", "quota"],
       "required": []
     },
     "fs-guard": {
       "enabled": true,
       "kind": "process",
       "process": { "command": "python3", "args": ["~/.minicore/extensions/fs-guard/main.py"], "env": {} },
       "settings": { "deny_globs": ["**/.env"] },
       "grants": ["hooks.before_toolcall", "hooks.observe"],
       "hook_scope": "all",
       "required": [{ "kind": "hook", "point": "before_toolcall", "hook_id": "deny-secret", "scope": "all" }]
     }
   }
   ```
   将同一 `ExtensionId` 从 Python 原型迁移为静态 Rust 实现时，仅需切换 `kind`（移除 `process`），其业务 `settings`、权限、工具、命令、Hook 与 TUI 体验完全延续。

2. **结构化工具身份与合法 `ToolName` 约束（并入 B1）**：
   - `crates/host-runtime/src/tools/types.rs:151–165` 限定模型可见 `ToolName` 必须为 `1–64` 字节且仅含 `[A-Za-z0-9_-]+`（禁止 `.`）。
   - **设计条款**：Host 内部使用结构化 `ToolId { extension_id, name }`；映射到模型可见 `ToolName` 时采用合法无歧义格式（如 `ext__<ext_id>__<name>` 或受检唯一名），在候选合并期统一校验总长度 ≤ 64 字节、字符集 `[A-Za-z0-9_-]+`、与内置保留名（`read/write/edit/apply_patch/bash/agent`）及所有已注册工具零冲突；**禁止使用 `.`，禁止静默截断或有损替换**。

3. **热禁用时的 6 类引用休眠矩阵（消除 Catch-22，并入 H2、H3）**：
   区分**显式禁用（`extensions.<id>.enabled = false`）**与**未知/拼写错误 ID**（后者 `prepare` 阶段继续立即报错）；前者在启动与 `/reload` 保持完全一致的休眠保留语义：
   - **Provider / Model**：保留声明并显式标为停用，不可用于新建会话。
   - **工具绑定**：允许保留配置引用，但**不合成占位 `ToolSpec`**（无可执行 schema，选中该工具的新 Turn 明确拒绝）。
   - **目录管理 Agent / 持久化 Agent / 历史 Session**：目录 Agent 保持只读休眠态，跳过驱动归一化并原样保留 `OrderedJsonObject`（不触发 `config_revision` 虚增），其默认 Session 元数据建立与公开执行接纳分离；所有 History v3 只读可读；所有执行接纳（`send` / `create_session` / `fork` / `compact` / 委派）在实际接纳点返回 `SessionResourceMissing("extension '<id>' is disabled")`。
   - **输入保护（H3）**：已接受但尚未绑定的输入保留原归属，重新启用扩展时仅解除资源阻塞；已拒绝、已绑定或已结算的输入绝不自动重放。
   - **显式禁用与 `required` 冲突（H9）**：若某扩展同时设置 `enabled: false` 且声明非空 `required`，配置校验直接报错拒绝（必须显式移除 `required` 才允许禁用安全扩展）。

### 3.2 发布原子性、代次租约与两阶段关停

```mermaid
stateDiagram-v2
    [*] --> Preparing: prepare 分配新 GenerationId (先登记再 spawn)
    Preparing --> Aborted: 握手/合并/校验失败 · RestartRequired · 保存失败 · 取消/panic
    Preparing --> Active: PublishedConfiguration 临界区原子提交
    Active --> Draining: 新一代提交成功，旧代停止新租约接纳
    Draining --> Reaping: active_leases == 0 (或 force 先行取消)
    Aborted --> Reaping: 回收已启动候选实例
    Reaping --> Closed: 全部脱离实例与 Observer 确认回收
    Reaping --> Failed: 任一回收失败 → 保留资源与 shutdown_fault
```

1. **唯一发布权威与原子接纳（并入 B2）**：
   - 每次 Host 启动先建立独立的运行资源所有者（初次启动失败时直接负责清理候选进程，成功后交由 `Host` 接管）。
   - `PublishedConfiguration` 是唯一业务发布权威，直接持有对应代次的接纳句柄；“读取快照 → 核验预期版本 → 获取首份 `GenerationLease`”与“旧代停止新接纳”共享同一临界区线性化边界（临界区内绝不做 I/O 或重入）。
   - `ExtensionRuntimeSupervisor` 只管理生命周期与回收，不独立决定当前业务代次。

2. **静态实例复用与独立回收（并入 H1）**：
   - Supervisor 按 `ExtensionInstanceId` 维护 `used_by_generations: HashSet<GenerationId>`。
   - 静态扩展在 G1、G2 同时启用**且实例级 `settings` 兼容**时复用同一 `ExtensionInstanceId`（保留暖会话池）；若 `settings` 不兼容则创建新实例，**绝不原地修改 G1 正在使用的实例**。
   - 任一实例仅在最后一个引用它的 `Preparing` / `Active` / `Draining` 代次释放后才执行最多一次 `shutdown()`，因此禁用扩展 A 绝不会误关扩展 B 的共享实例；重新启用 A 时由 Factory 构造全新 `ExtensionInstanceId`。
   - **外置进程热更新语义**：用户显式 `/reload` 时，所有启用的外置进程扩展确定性启动全新代次进程（不依赖易漏判的磁盘入口 mtime / `launch_fingerprint`），交付清晰诚实的**进程代次隔离**。

3. **单 Turn 单代次线性化与 `TurnCapability` 边界（并入 H4）**：
   - Turn 准备起点一次性取得 `TurnGenerationSnapshot`（含 `GenerationLease` + 本代 `ProductionResources` + 本代 `HookRegistry` + `compaction_prompts`），贯穿整个 Turn、审批、自动压缩与工具清理（H6：外置工具未确认结束前不释放 Turn 清理守卫）。
   - **自动压缩前缀契约（H4）**：自动压缩仅刷新允许变化的 Session 指令/角色，仍通过 Turn 冻结的 G1 快照装配（不重绑 workspace、工具、模型或权限），且旧代绝不将过期前缀回写进新代缓存。
   - **`TurnCapability` 区分冻结与实时**：Turn 自身执行配置全部冻结于 G1；新建子委派接纳（`agent.create`）及对应可见性查询（`agent.inspect`）有意读取当前活跃 Host 的团队上限、draining 围栏与可用目标，防止旧 Turn 绕过新收紧的安全上限。

4. **`graceful` vs `force` 关停顺序（并入 B3）**：
   - `graceful`：停止新的根业务接纳，允许已有在途业务继续取得必要执行资源直至自然释放 `GenerationLease`，再回收所有代次与实例。
   - `force`：**必须先向全部相关代次广播取消并按需终止不响应的外部进程，再等待实际工作结算、租约归零与进程回收**（杜绝“插件卡死导致永久等待租约归零”的死锁）。取消请求、停止等待、实际终止与回收确认分别表达；未确认清理不得释放数据目录或发布 `Stopped`，错误透传至 `shutdown_fault`。

### 3.3 贡献隔离、双层授权与诚实观测

1. **废除 `set_hooks()`，Host 独占原子合并**：
   - 删除 `ExtensionRegistrar::set_hooks()`（[`crates/host-core/src/extensions/registry.rs:90–92`](file:///Users/zzq/Develops/minicore-host/crates/host-core/src/extensions/registry.rs#L90-L92)）。
   - 每个包只产出受限的 `PackageContributions`，Host 通过单一合并路径校验并复用现有 `HookRegistry` 的 `(priority, extension_id, hook_id)` 确定性排序与重名拒绝，后注册包无法覆盖或删除先注册包的安全 Gate。

2. **`grants`（上限）与 `required`（下限）+ 细粒度数据边界**：
   - 拆分 `hooks` 权限为 `hooks.before_prompt`、`hooks.before_toolcall`、`hooks.observe`（默认仅元数据摘要，不含工具结果正文与提示词）及显式关闭默认的 `hooks.observe.payload`（仅显式授权才给有界脱敏片段）；插件作用域不得超过配置授予的 `hook_scope`。
   - **握手期 vs 运行期 `required`（H9）**：握手/合并期核验每项 `required` 贡献是否真实存在且作用域未收缩，缺失即拒绝整次发布；运行期若该进程崩溃、超时或返回非法响应，安全 Gate **fail-closed** 明确拒绝，绝不静默放行，亦不后台自动重启（防止同代次悄悄替换磁盘代码或重放副作用），由用户显式 `/reload` 切新代恢复。

3. **本地进程信任模型与凭据卫生（并入 H5）**：
   - 诚实声明：本机外置进程以当前 OS 用户身份运行，属用户授权的受信任本地代码（OS 沙箱属容器/VM 层职责）。
   - **候选启动前执行凭据排除（H5）**：在启动任何候选进程之前，合并“Host 历史累计排除凭据名 + 本次候选新引入的凭据名”，禁止 `process.env` 和最小基础环境白名单引用其中任何变量；仅对展示型 stderr / 诊断 / 错误文案脱敏，**绝不静默改写机器结果 `data`、`action_id` 或 `cursor`**。

4. **Observer 独立隔离与决策来源保留（诚实状态修正 #1）**：
   - 保留**每个 Observer 独立有界队列与独立任务**，按 `(ExtensionId, hook_id)` 独立统计丢弃数；定位为尽力观察，不冒充合规审计系统（`SPEC.md:2351` 已明确诊断允许丢失）。
   - 若需 Observer 精确区分“Host Policy 拒绝 / 某安全 Gate 拒绝 / 用户拒绝 / 非法调用 / 执行错误”，必须在产生裁决的源头（`tools/batch.rs` 与 `session/runner/interaction.rs`）显式记录结构化拒绝来源，禁止在 Observer 侧反推。

### 3.4 统一外置进程协议（`ext_protocol_version: 1`）

1. **协议版本独立演进与帧安全**：
   - `ext_protocol_version: 1` 独立于 Host 产品版本号（`0.21` / `0.22`），遵守“未知可选字段忽略、未知必需能力/安全语义握手拒绝、握手后本代贡献完全不可变”。
   - 传输采用 stdio newline-delimited JSON-RPC 2.0，读入 `\n` 前通过 `AsyncReadExt::take(MAX_FRAME_BYTES + 1)` 强制有界，独立读写循环 + 受控并发上限，且**响应与取消控制通道独立于业务并发槽位（H6）**，防止重入死锁或取消被堵死。

2. **外置工具 1:1 对齐 Runtime 语义**：
   - `tools.call` 支持 `tool.output` 流式输出到现有工具卡片，返回结构直接映射 `ToolExecutionOutcome::Completed` / `ToolExecutionOutcome::Failed`（保留业务失败报告供模型续跑），协议/超时/崩溃映射为 `ToolError`；明确 `ToolSpec` 只做结构与嵌套检查，完整 JSON Schema 业务参数校验由工具自身执行。

3. **外置 Driver 完整状态机与 `callback_token`（并入 B4）**：
   - Host 为每个活动 `driver.run_turn` 生成 128-bit 随机 `callback_token`，严格绑定 `(连接实例, ExtensionInstanceId, SessionId, TurnId, CancellationToken)`；非 Turn RPC 不发令牌，绝不信任插件自报 `session_id` / `turn_id` / `hc_*`。
   - 回调按 Turn 顺序接纳并在异步调度前先登记在途工作，支持：
     - **有状态 Driver**：显式远端会话建立/替换 + 等待 Host 持久化确认（对应 [`resources.rs:94–108`](file:///Users/zzq/Develops/minicore-host/crates/host-core/src/resources.rs#L94-L108)），恢复域绑定稳定非敏感业务身份（不把启动参数哈希当账号证明）；
     - **无状态 Driver**：显式声明并接收 Host 提供的受控历史输入；
     - **执行与完成**：`turn.delta`、`turn.observed_tool`（Host 强制 `po_*`）、`turn.execute_host_tool`（Host 分配 `hc_*` 并走 `run_tool_call`）、`turn.wave_finish`（Host 绑定模型与单调 `request_index`）、`turn.try_complete`（完成认领严格排除未关闭波次、未处理回调、未结算工具、待提交历史与审批；终态后拒绝所有新增回调与迟到取消）。

4. **受控协议引擎适配器保留（并入 B5）**：
   - 长期架构保留“外置轻量适配器复用受信 Rust 协议引擎（如 `ext-acp`）”的能力，通过统一 `kind: "process"` 协议中的受控贡献声明接入（不再另造一套独立传输协议），且**绝不向外置适配器暴露协议栈内部的自动放行权（`HostTool` / `AllowAuto`）**，普通工具/Hook/命令插件对其零感知。

5. **多插件配额隔离与来源级错误（诚实状态修正 #2）**：
   - `usage.quota` 改为按 provider 隔离执行，单插件崩溃/失败不抹掉其他插件结果；Host 强制核验 `row.source` 防冒充，TUI 按 `(source, profile)` 联合键区分同名 `default`。
   - 当插件级崩溃导致 Host 无法合法确定具体 `profile` 名称时，协议返回**来源级错误**，严禁伪造 `"default"`、空字符串或未知数值。

### 3.5 协议级 TUI 通用声明式 UI（L1）与无 UI 独立业务接口

1. **命令边界与最小只读上下文**：
   - `extension.call`（`Command + Operate`，删除无实质权限作用的 `read_only?`）只执行扩展自有业务逻辑，不向扩展暴露 `ToolSet`、`TurnCapability` 或跨插件调用（明确与受 `BeforeToolcallHook` 约束的模型工具路径分离）。
   - 支持无 Session 全局命令与绑定 Session 命令；后者通过 Host 权限校验后构造最小只读 `CommandContext { host_id, config_revision, session?: { agent_id, session_id, session_config_revision, workspace_root?, model } }`。

2. **机器一等返回与诚实 View 降级（诚实状态修正 #3）**：
   ```rust
   ExtensionCallResult {
       data: Value,                        // 业务权威数据（超限显式报错）
       next_cursor: Option<String>,        // 一等机器分页游标（不藏在 View 里）
       actions: Vec<ExtensionActionSpec>,  // 一等业务动作（action_id / target_id / revision_token / enabled / disabled_reason）
       view: Option<ExtensionView>,        // 纯可选只读投影：List | Detail(KeyValues / Markdown / Table)
       view_warning: Option<String>,       // 可解码回复中仅 View 校验失败时保留 data 并告警
   }
   ```
   - **降级分界**：完整帧已解码且业务结果有效、仅 `view` 校验失败 → 保留完整 `data` / `next_cursor` / `actions` + `view_warning`；整帧超传输上限/格式损坏/连接中断 → 报告协议/连接故障并提示副作用结果可能未知，绝不自动重放。
   - **动作防漂移（H7）**：后续视图动作必须校验 `host_incarnation`、`expected_revision`（Host）、以及适用的 `expected_session_revision` 和业务 `revision_token`（依赖目标状态的动作不允许省略版本字段绕过校验）。

3. **TUI 交互与安全边界（并入 H8）**：
   - **命令命名空间与防误发**：Host 只管权威 `<ext_id>:<cmd>`（无需知晓 TUI 本地命令）；TUI 保留 `/<ext>:<cmd>` 专用语法，在扩展加载中/失败/禁用/缺失时一律拦截报错，绝不落回普通 prompt 发送给模型（仅 `//` 显式转义字面发送）。
   - **视图防串台与取消诚实（H8）**：`Overlay::ExtensionView` 绑定 `(host_incarnation, config_revision, session_ref, panel_instance_id, request_seq)`，迟到返回绝不重开已关闭面板或覆盖其他 Session；按 `Esc` 关闭面板默认只停止展示与本地等待（已接纳命令由 Host 持有至结算，未定义精确取消目标与公开取消 RPC 前不谎称已回滚后台写操作）。
   - **极简原语与单行净化**：`DetailSection` 限 3 种（`KeyValues`、`Markdown`、`Table`），删除自定义 `shortcut`（防夺全局按键），标题/徽章走独立单行净化器（去 ANSI/OSC/换行并截断），`ui::draw` 保持零 I/O。
   - **协议版本诚实**：因 `HostExtensionsSnapshot` 带 `#[serde(deny_unknown_fields)]`，明确按 Host + TUI 配对次版本（`0.21.0`）升级包级发现 DTO，不虚称旧版 TUI 兼容新字段。

---

## 四、分阶段实施路线与 10 场景生态验收矩阵

### 4.1 三阶段务实推进路线

| 阶段 | 核心交付范围 | 交付价值 |
|---|---|---|
| **Stage 1：包级治理与静态热开关** | `ExtensionId` / `ExtensionInstance` / `ExtensionRuntimeSupervisor` / `GenerationLease`；`PublishedConfiguration` 原子发布与每代 `HookRegistry`（删 `set_hooks`）；单 Turn 单代线性化与 `force` 关停顺序；`host.json` 统一扩展配置 + `grants`/`required` + 静态扩展热开关（6 类休眠矩阵）+ 结构化 `ToolId` + 包级 `host.extensions` | 不引入任何跨进程复杂度，先把 Host 内核生命周期、多插件组合和已有静态扩展热开关彻底做稳 |
| **Stage 2：纯外置非 Rust 插件底座 + 最小 L1 UI** | 统一 `kind: "process"` stdio JSON-RPC 2.0 引擎（`ext_protocol_version: 1`、有界帧读、独立控制通道、崩溃 fail-closed）；外置 `Tool`（含流式与 1:1 `ToolExecutionOutcome`）、外置 `Hook`（Prompt / Gate / 独立 Observer）、外置 `Command`（`extension.call` + `CommandContext` + `ExtensionCallResult`）；TUI 通用 `Overlay::ExtensionView`（`List` / `Detail` 3 原语 / `Actions`）与 `/<ext>:<cmd>` 路由 | 任意语言（Python / TS / Go）即可零重编扩展 MiniCore 工具、安全门禁、观察器和交互面板，TUI 零业务分支 |
| **Stage 3：外置执行器与受控协议适配** | 在同一 `kind: "process"` 协议上开放外置 `ExternalAgentDriver`（有/无状态会话建立确认 + `callback_token` + 窄事实回调状态机）、多插件配额隔离与来源级错误、以及基于统一协议的受控协议引擎适配声明（B5） | 非 Rust 插件可完整实现自定义外部 Agent 与配额，通用扩展生态闭环 |

### 4.2 10 场景生态验收矩阵（禁止仅凭单一全能示例过关）

| # | 验收场景 | 核心验证点 |
|---|---|---|
| 1 | **纯 Python 工具插件** | 无需 Driver / Quota / Command / UI，支持流式输出、`Failed` 保留报告与 Turn 清理 |
| 2 | **静态 Rust 安全 Gate** | 能约束外置工具执行，后注册扩展无法覆盖或删除它 |
| 3 | **外置安全 Gate（`required`）** | 握手漏报/降级/缩域拒绝 reload；运行期崩溃/超时 fail-closed |
| 4 | **纯观察插件（慢消费 & 崩溃）** | 不阻塞其他 Observer 或主业务，按 `(ext_id, hook_id)` 独立统计丢弃 |
| 5 | **无 Session 纯命令插件** | 无 Agent / Session / Turn / 模型仍通过 CLI 获取完整 `data` + `next_cursor` + `actions` |
| 6 | **命令 + L1 面板插件** | CLI 无 UI 完整可用；TUI 无需任何插件分支，跨版本/切 Session 不串台，View 坏时保留 `data` |
| 7 | **非 ACP 外部执行器** | 不依赖 ACP/MCP/厂商配置，通过 `callback_token` 与窄事实回调完成 Turn |
| 8 | **混合多插件协同** | A 工具 → Host Policy → B(静态) & C(外置) Gate → 审批 → A 执行 → D Observer → E 面板 |
| 9 | **独立热开关** | 禁用 A 不误关 B 的共享实例；休眠 Agent 历史可读、执行拒接、重开恢复且不重放输入 |
| 10 | **跨代热更新 & `force` 关停** | G1 旧 Turn 在 G1 完整结算、G2 新业务用新代；插件卡死时 `force` 先取消并强杀回收，绝不永久等待 |

---

### 下一步建议

1. 如你认可这份经三轮 Grill Me 收敛的架构设计，我可以把它连同三轮完整拷问记录归档进 [`docs/harness-research/`](file:///Users/zzq/Develops/minicore-tui/docs/harness-research/) 做好导航；
2. 针对 `0.20.0` 当前成果，如本地试跑 [`/Users/zzq/.minicore-020/bin/minicore-tui`](file:///Users/zzq/.minicore-020/bin/minicore-tui) 确认无问题，授权我后即可推进 `0.20.0` 的配对推送与 SHA 锁定，或直接启动上述 **Stage 1** 的开发计划。
