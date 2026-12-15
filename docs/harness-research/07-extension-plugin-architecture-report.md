# MiniCore 可扩展性与可组合插件体系改造设计报告

> - **Purpose**: 记录经三轮 “Grill Me” 对抗式源码审查收敛后的 MiniCore（`minicore-host` + `minicore-tui`）可扩展性与可组合插件体系正式改造设计方案（不计入 `SPEC.md`）。
> - **Baseline**: `minicore-host 0.17.10 (dev@6c6d867 + Hooks WIP 4d5ddac)` · `minicore-tui 0.17.10 (dev@dfb8ca4)` · **Updated**: `2026-12-15`
> - **Status**: 架构设计已获 Reviewer 签字放行（含 Round 3 两项硬补正）
> - **Navigation**: [← 返回总纲文档](../harness-architecture.md) · [三轮 Grill Me 原始问答记录 →](10-grill-me-extensibility-3rounds.md) · [AGY 源码耦合审计 →](08-ext-agy-coupling-audit.md) · [Phase 2 审查原稿 →](09-review-extension-package-phase2.md)

---

## 1. 总纲与五条终极架构原则

本设计解决的核心问题：**如何在不破坏 MiniCore 现有所有权、安全、持久化与关闭语义的前提下，让 `minicore-host` 和 `minicore-tui` 能够低侵入地接入各类插件，并支持多个插件互相组合协作。**

最终评判标准：
> **新增一个协议桥、产品适配器、工具包、Hook、配额来源或声明式前端贡献时，绝大多数代码留在插件自身，通过窄接口参与系统，同时不改变 MiniCore 既有的所有权、安全、持久化和关闭规则。**

### 五条不可动摇的架构原则
1. **内核掌握不可分割的所有权**：执行受理、权限核验、事实提交、恢复决策、终态认领与关闭屏障永久留在 `minicore-host`。
2. **业务能力通过领域贡献扩展**：执行后端、工具、Hook、配额、提示词、前端视图各自拥有真实的窄契约，不设万能插件接口。
3. **组合优先采用显式依赖**：上游插件可定义自有扩展点与服务接口（例如 `ext-acp` 定义 `AcpAdapter`，`ext-agy` 挂载到 `ext-acp`），Host 无需知晓插件间的具体业务关系。
4. **接口可用性、执行授权与资源寿命相互独立**：找得到服务不等于有权调用；持有跨代资源引用不等于仍有权发起新工作。
5. **动态化是独立的演进维度**：静态可组合、免重编安装、免重启热替换、跨进程服务组合分别承担不同成本，按真实需求逐项引入。

---

## 2. 三轮 “Grill Me” 审查推翻并修正的 7 个关键误区

以下 7 处经源码级反例击穿后定案（完整问答过程见 [10-grill-me-extensibility-3rounds.md](10-grill-me-extensibility-3rounds.md)）：

| 原始直觉假设 | 被反例击穿的根因 | 最终收敛定案 |
|---|---|---|
| **1. 用单一 `TurnExecutor` 统一 Native 和外部后端** | Native 循环与 `RequestHistory`、先存 Assistant 再跑工具、锁内最后 steering 竞态强耦合，强行统一会把 Sink 撑成第二个 `SessionController` | **保留 Native 一等执行循环**，只统一 Turn 外壳（受理、绑定、取消、终态认领、清理）；外部后端走 `ExternalTurnDriver`，非对话异步任务归入工具或外置服务 |
| **2. 用 `export_capability<T>`（`TypeId/Any`）统一静/动态插件组合** | `TypeId` 无法跨进程、无法表达多版本共存，动态子进程无法向静态插件注入运行期闭包 | 显式拆分 **进程内原生服务** 与 **跨边界协议契约**；初期用显式 Rust 构造器组合，不提前造通用 `ContractRouter` 与运行期 DAG 求解器 |
| **3. 靠 ACP/MCP 队列匹配复用审批与归属结果** | 同名同参并发请求乱序到达时，队列 `.position()` 无法证明对应关系，导致**错误审批、定向误取消、结果串线** | **Host 执行身份独立于外部观察身份**；无端到端可验证共享 ID 时，启发式匹配严禁用于授权、定向取消、结果归属或副作用结算 |
| **4. 驱动返回后由 `finish_turn()` 竞争最后 steering** | 驱动已返回并关闭循环，锁内认领 steering 后无人继续执行 | 拆成两段：**驱动存活期调用 `sink.try_complete_turn()` 握手**（有 steering 则继续跑，无则原子认领终态）→ 驱动退出后 Host 独占 `finish_turn()` 保存与清理 |
| **5. 单一 `Effective = Origin ∩ A ∩ B` 搞定跨插件权限** | 文本注入高权限 Session 后，模型后续回合可自主触发写操作，异步链路下无法按单条消息回溯权限 | 承认“向高权限 Session 投递文本即高权限委托”；拆开 **入站投递权 / 目标白名单 / 目标执行上限 Mandate** 三项独立授权 |
| **6. 把 `ToolPresentation` 写入 `ToolResultHistory` 持久化** | 膨胀模型上下文与历史体积、触发 `strict_json.rs` 旧读新拒绝、破坏 `HISTORY_SCHEMA_VERSION = 3` 边界 | **撤回写入模型历史**；保持历史 v3 不变，优先基于真实工具输出在 `ToolResultData` 统一投影，卸载插件后基础事实与已保存结果可读，增强卡片允许降级 |
| **7. 统一超时关闭扩展 + 冻结整个 `ConfigGeneration`** | `graceful` 必须排空已受理队列且不能靠超时升级成 `force`；冻结整代会破坏自动压缩后刷新提示词的既有语义 | 严格分离 **Host 共享池 / Turn 冻结执行绑定 / 可刷新提示词** 三种对象；**安全撤权高于快照冻结**；保持 `graceful (host_draining)` 与 `force (host_stopping)` 既有契约 |

---

## 3. 目标架构蓝图：四面分离与 Crate 依赖图

### 3.1 四面正交分离
1. **Plane A · 内核所有权面（Host 永久独占）**：`Host → Agent → Session → Turn` 所有权树、受理线性化、历史顺序与提交屏障（`append_lock / flushed_position / block_reason`）、唯一终态认领、Usage 权威入账、`ToolPolicy + Gate` 裁决、审批队列、清理与关闭屏障、数据根独占。
2. **Plane B · 业务扩展点面（单一职责窄接口）**：`ExternalTurnDriver`、`ToolProvider`、`LifecycleHooks`（`Prepare / Gate / Observe`）、`QuotaProvider`、`L1 UiContribution`（5 类固定宿主槽位）。
3. **Plane C · 组合与生命周期面**：默认生产装配根、插件间显式依赖与扩展点、代次快照与清理追踪器、以及后期按需引入的动态叶节点进程桥。
4. **Plane D · 安全主体与授权面**：独立于服务接口的 `Authority` 模型、硬能力上限与委派单调收敛、连接级与服务级主体隔离。

### 3.2 真实 Crate 依赖图与多插件组合（以 `ext-acp + ext-agy` 为示例）

```text
                       ┌────────────────────────────────────┐
                       │     minicore-tui (独立仓库)         │
                       │  调用 host::default_host_builder() │
                       └──────────────────┬─────────────────┘
                                          │
                                          ▼
┌──────────────────────────────────────────────────────────────────────┐
│ crates/host (CLI + Client + 共享生产装配根 default_host_builder)      │
│   features: default = ["ext-acp", "ext-agy"] (均可按需关闭)           │
│   ├──→ crates/host-core   (微内核所有权 + 窄公开 extensions 模块)     │
│   │      ├──→ crates/host-protocol (通用 DTO + 开放 ID + 能力描述)    │
│   │      ├──→ crates/host-runtime  (零 owner 依赖的 Loop/Tool 原语)   │
│   │      └──→ crates/host-provider (Native HTTP 模型适配)             │
│   ├──→ crates/ext-acp     (依赖 host-core / protocol / runtime)       │
│   │      提供 AcpBridge + AcpAdapter trait + 通用 ACP 池 / MCP 桥     │
│   └──→ crates/ext-agy     (依赖 ext-acp / host-core / protocol)       │
│          实现 AgyAdapter (profile/权限规整/投影) + AgyQuotaProvider   │
└──────────────────────────────────────────────────────────────────────┘
```

- **单向依赖硬守卫**：`host-core` 的普通依赖、可选依赖与 `[dev-dependencies]` 均禁止指向具体插件 crate；CI 中通过 `cargo metadata --locked` 检查所有依赖边，并验证 `ext-agy` 对 `ext-acp` 的 feature 依赖关系。
- **共享默认装配根**：CLI（`crates/host/src/app/process.rs`）与 TUI（`src/host.rs`）共用 `crates/host` 的 `default_host_builder()`，避免两套默认 MiniCore 分叉。
- **多插件组合三层演进**：
  1. **静态显式组合（Phase 1 起步）**：上游插件暴露自有扩展点 Trait（如 `AcpBridge` 暴露 `AcpAdapter`、`GitService` 暴露领域接口），在装配根通过 Rust 构造器显式组合；
  2. **声明式标准适配（Phase 2/3）**：上游插件（如 `ext-acp`）读取声明式配置（如标准 ACP `acp-profile.toml`），免写代码接入无需特殊协议行为的新产品；
  3. **跨进程协议组合（Phase 4 按需）**：有真实跨进程消费需求时，再按 `contract_id@major` + 实例路由引入最小 `ContractRouter`。

---

## 4. 五大核心工程契约

### 契约 1：资源所有权、事实源分级与代次绑定
- **事实源三级边界**：
  1. **L1 权威提交路径（Host 独占）**：零丢事件，写入未确认必须阻止关闭（保 `save_boundaries.rs`）；底层 `HistoryBackend` 仅承担受控存储职责，提交规则与 Usage 权威归属永远留在内核。
  2. **L2 可重建领域投影（记忆/计费/编排）**：计费直接复用 `UsageLedger`；记忆按当前路线读取；审计/编排待有真实消费者后再收窄暴露内部已有的 `flushed_position + inherited_len` 确认记录读取原语，并对 memory/已删会话显式报 `Gap`。
  3. **L3 尽力观察（`ObserveHook`）**：有界队列 `try_send`，允许丢弃并暴露 `dropped_observations`，永不反压 Turn、永不承担清理或持久化确认屏障。

| 资源/绑定对象 | 所有者 | 代次与刷新语义 | 安全撤权 vs 冻结 | Graceful vs Force |
|---|---|---|---|---|
| Host 静态能力与共享池 | `HostIncarnation` | 跨多个 `ConfigGeneration` 共享，不因 `G1` 退休误关 `G2` 资源 | 实时生效于后续操作边界 | 全部 Session/Turn/已登记清理结算后关闭 |
| 配置与目录快照 `G1/G2` | `ConfigurationOwner` | 新请求捕获当时 `Arc<G>`；`G2` 预检失败回滚候选并保留 `G1` | 撤权走独立实时撤销表 | `G1` 标 `Retiring` 自然结算 |
| `Session` 控制状态 | `SessionController` | 可横跨多个 `ConfigGeneration` | 撤权立拒新入站与新副作用 | `graceful (host_draining)`：封新根受理，**允许已有队列与已登记协作回复继续绑定新 Turn 直至排空**；`force`：取消清队，完成必要写盘与清理后才释放数据根 |
| `Turn` 执行绑定 | `ActiveTurn` | **冻结启动时选定的执行器、工具实现与提供者（`TurnBoundCtx(G1)`）**，绝不中途偷换成 `G2` | **安全撤权高于快照冻结**：撤权后后续副作用立拒，但不替换为 `G2` | 未完成清理先在锁内登记进 `ShutdownTracker` 再移除 slot |
| 可刷新提示词/目录 | `SessionController` + `PublishedConfiguration` | 自动压缩后沿用既有规则刷新提示词，绝不置换已冻结的工具/执行器 | 命中 `required` Hook 失败或不支持时 fail-closed | 同上 |

### 契约 2：执行后端、完成握手与全生命周期身份隔离
1. **驱动存活期完成握手**：
   - 支持 steering 的驱动退出前调用 `sink.try_complete_turn()`（**仅在驱动已完成必要事实移交、无仍需继续执行的在途工作、且剩余清理有明确所有者时才允许认领终态**）：锁内有可认领 steering 则返回 `Continue(batch)` 由存活驱动继续执行；无则原子执行 `ActiveTurn::claim_terminal()` 过期活动授权并退出，交由 Host 独占 `finish_turn()` 落盘与清理。
   - `DriverSink` 对历史提交批次先整批校验再追加，并严格拆分“Host 真实执行工具事实”与“对端上报观察事件”两条接口。
2. **全生命周期执行身份隔离（Round 3 安全硬补正）**：
   > **Host 执行身份与外部协议观察身份独立。** Host 对每个真实工具执行请求生成或绑定可信、唯一的执行身份，审批、取消、输出租约、结果结算和权威历史归属均以该身份为准。只有存在可验证的一一对应关系，才允许跨协议合并执行身份。名称、参数、到达顺序等启发式匹配仅可用于非权威展示辅助，不得作为授权、定向取消、结果归属或副作用结算依据。无法可靠关联时，允许展示降级或保留独立观察记录，禁止为了合并卡片牺牲执行正确性。
3. **统一工具裁决与同 Turn 并发审批串行化**：
   - 从 `host-runtime` 抽取共享单次策略 + `BeforeToolcallHook` + 执行原语，Native batch 与 `TurnExtensionBridge` 共用，驱动不直接持有可执行 `ToolSet`。
   - 同 Turn 内多工具并发命中 `RequireApproval` 时，在 Host 侧进入 **Turn 内串行审批队列**，不再把第二个并发审批当内部错误处理；Gate 最终判决后统一向 `Observe` 广播不可伪造的 `ToolcallDecided` 事实事件供审计消费。

### 契约 3：状态信封、Fork、恢复与插件缺失启动路径
- **双层执行器状态**：内核可见信封（`driver_id`、`remote_binding { remote_session_id, bound_model, revision }`、`context_report` 绑定 `remote_binding.revision`、`fork_policy`、`tree_branch_policy: NativeOnly`）+ 驱动私有有序配置/状态槽（由驱动纯函数在候选构建阶段规范化，保证 `0.17.10` 黄金指纹零漂移，有序编码与语义相等分离）。
- **诚实恢复语义**：
  - Fork 默认采用 `CopyTranscript + FreshRemote`（清空远端绑定，父子绝不共享远端会话，前端诚实展示远端从新会话开始）；`SeedFromHistory` 与 `CloneRemoteCheckpoint` 仅由显式支持的驱动声明。
  - 远端压缩后本机非受控崩溃且无本地证据时，重启后将 occupancy 诚实报为 `Unknown`。
- **插件缺失启动路径（Round 3 补正）**：

| 情况 | 权威行为 |
|---|---|
| 持久数据结构损坏、基础身份非法、历史记录格式不受支持 | 保持现有明确失败与数据保护 |
| 已存在的合法 Session 引用了当前缺失的插件 | 保留已保存且允许展示数据的可读能力，执行资格标为不可用 |
| 新增或修改配置主动引用不存在的插件 | 候选预检失败，不发布错误配置 |
| 同一系统既有正常 Agent 又有插件缺失 Agent | 二选一明确落地：① 正常启动支持缺失执行资源的受限恢复状态（推荐）；或 ② 正常启动严格验证，另提供显式只读维护/恢复入口 |
| 插件重新安装 | 重新准备并校验驱动与私有状态，成功后恢复执行资格 |

> 离线历史可读承诺明确限定于**实际已保存且允许展示的数据**（不含已被截断或已失效的外部溢出日志文件）。

### 契约 4：安全授权、确定性排序与防“混淆代理人”
- **三序彻底分离**：初始化/关闭走显式依赖序；Hook/Prompt 执行走 **`Stage + priority + extension_id + hook_id` 确定性序**（与目录枚举顺序无关）；Prompt 预算实行 **两段制（先扣全部 `required`，再分配剩余预算给 `optional`）**，后端不支持提示追加且命中 `required` Hook 时 fail-closed 拒绝启动。
- **工具身份与冲突治理**：工具内部身份为 `ToolId { extension_id, local_name }`，保留 `read/write/edit/apply_patch/bash/agent` 内核保留名，`approval.rs` 按真实 `ToolId` 判定内置特权；同名短命令冲突不随机覆盖，要求显式限定名 `/<ext_id>:<cmd>`。
- **权限衰减与异步注入防线**：同步嵌套调用服从 `OriginAuthority ∩ A_Grant ∩ B_Ops`；静态带副作用服务接口须显式接收 Host 签发的 `&CallAuthority`；`extension.query`（`Query + Read`）与 `extension.invoke`（`Command + Operate`）静态拆分；未来自动化入站独立授权“投递权 / 目标白名单 / 目标硬上限 Mandate”，首期禁止自动化服务向普通高权限交互 Session 注入 `steering`。

### 契约 5：客户端（TUI）五槽位 L1 参与矩阵与历史 v3 保护
TUI 一次性建设 **5 个固定声明式宿主插槽**，新增插件零专属 Rust 枚举分支，同时守住 `ui::draw` 零 I/O 与单向消息流：

| 固定插槽 | 协议与发现机制 | 失效 / 卸载 / 历史保护 |
|---|---|---|
| **1. Quota / Status** | 通用 `QuotaCapabilities`（纯 Native Provider 也可提供配额），异步刷新带 `generation` | 区分 `Loading / Ready / Failed / Unavailable`；Host 按精确 ID 分组路由并脱敏 |
| **2. Command / Template** | Host `command.list` + 纯文本 `command.expand`（展开后走 TUI 原发送链保 `MessageId` 与 `F8`） | 核心命令优先；目录或插件命令失败保留草稿，绝不回落普通 prompt 发送 |
| **3. Panel（Sheet / Sidebar / Detail）** | 受限 `List`（稳定 `item_id` + 过滤 + 受限 `action_id`）+ `Detail`（Markdown/KV）；防过期身份绑定 **`host_incarnation + target_scope(SessionRef/Workspace/Global) + config_gen + view_revision + request_gen`** | 动作经 `extension.invoke` 在 Host 二次鉴权；插件卸载后面板标 `Unavailable` 并失效旧动作；焦点与核心快捷键由 TUI 保留 |
| **4. Tool Card Projection** | 保持 `HISTORY_SCHEMA_VERSION = 3` 与 `ToolResultHistory` 不变；实时与历史统一经 `ToolResultData` 投影结构化结果事实 | 真实 outcome 永久由 Host 决定不可伪造；插件卸载后基础调用事实、状态与已保存结果完整可读，增强卡片允许降级 |
| **5. Extension Config** | 配置所有权归 Host（不混入 TUI `settings.rs`）；受限字段 schema（`bool / string / enum / secret_ref`） | 敏感项仅存 `"$ENV_VAR"` 凭据引用，不明文落盘或回显解析值；修改走 Host 候选校验 + reload |

---

## 5. 明确的“不建设清单”与 5 阶段实施路线

### 5.1 近期明确不做（需求驱动原则）
| 暂不建设的抽象 | 真实触发条件（满足才启动） |
|---|---|
| 通用跨进程 RPC 总线（`ContractRouter`） | 真实动态插件需要跨进程消费另一插件服务 |
| 运行期 Manifest DAG 依赖求解器 | 需要从目录安装多套互相依赖的第三方插件包 |
| 多提供者契约选择与版本路由 | 同一服务接口存在 2 个以上实现且需配置动态选择 |
| 全量 `HistoryBackend` 外部存储插件化 | 落地第二种真实持久存储后端 |
| 有状态插件的 `/reload` 热替换 | 先落地 3a“免重编 + 重启生效”，有明确痛点再建 3b“无状态叶节点热替换” |
| TUI L2 原生绘制运行时 / 通用 UI DSL / 历史 Schema v4 | 受限 L1 明确无法满足已确认产品需求时独立评估 |

### 5.2 五阶段可独立交付路线

| 阶段 | 核心交付 | 硬验收门槛 |
|---|---|---|
| **Phase 0：先固底座，不造新平台** | 以 `6c6d867` 为基线合流 `4d5ddac` Hooks；抽取 Native/MCP 共享单次工具裁决原语 + 同 Turn 并发审批串行队列 + **Host 执行身份与外部观察身份隔离**；落地 `try_complete_turn` 握手与批次整校验；补齐 `ShutdownTracker` 清理登记与 `graceful` 排空保护 | 两次同名同参、乱序、一取消一批准并发测试无误取消/无串线/无重复授权；最后 steering 与完成竞争无丢输入；graceful 已受理队列完整排空 |
| **Phase 1：静态插件闭环（真正迁出 ACP + AGY）** | `crates/host` 共享默认装配根（CLI/TUI 共用）；开放 `AgentSource` / `ProviderApi` / 有序配置归一化（保 `0.17.10` 黄金指纹）+ 落地插件缺失启动路径策略；拆出 `crates/ext-acp` + `crates/ext-agy`（显式 Rust 构造器组合）；打通 `ToolProvider` 全链路（含 compaction schema）并用 1 个非 External Agent 的 `Tool + Hook` 包双路径验证 | `cargo metadata --locked` 零 `host-core → ext-*` 反向边；`--no-default-features` 纯 Native 通过；黄金指纹跨重启 revision 不变；新增第二个静态外部驱动或工具包不改 `SessionController` |
| **Phase 2：客户端五槽位 L1 参与** | 通用 `QuotaProvider` 发现 → `command.list/expand` → `ToolResultData` 统一卡片投影 → 受限 `List/Detail` 面板（带完整 `target_scope`）→ 受控脱敏插件配置 | 纯 Native 配额、常驻侧栏、结构化工具卡、敏感凭据配置四场景各有一条真实闭环；插件卸载与旧客户端保持基础可读性 |
| **Phase 3：动态叶节点插件（免重编）** | **3a**：目录清单 + 子进程工具/配额/Hook + 声明式标准 ACP Profile（改完重启 Host 生效，无需重编）；**3b**：按需开放无状态叶节点的 `/reload` 热替换 | 修改外部 Python/TS/独立二进制插件免重编 Host/TUI；子进程崩溃/超时隔离不拖垮 Host |
| **Phase 4：需求拉动的高阶组合** | 按实际产品诉求独立启动：`ContractRouter`、Manifest DAG、`ServicePrincipal`（自动化/Super-agent Orchestrator）、确认记录增量读原语、L2 评估 | 每项由具体真实消费者验收，不空建平台 |
