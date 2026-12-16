# MiniCore Harness 扩展架构设计与 Super-agent 演进研究总报告

> - **Purpose**: 独立记录 MiniCore 的 Harness 扩展架构、四轴微内核模型、三大复杂场景压力测试、DeepSeek Super-agent 系统深度对标与联合审查收敛结论（不计入 `SPEC.md`）。
> - **Baseline**: `minicore-host 0.20.0 (2a0af49)` · `minicore-tui 0.20.0 (641a0ba)` · **Updated**: `2026-12-16`
> - **Status**: 架构研究与多轮独立审查收敛定稿
> - **Update when**: 仅在归档导航或现状映射变化时更新；保留原始基线与研究正文。

**历史归档（2026-12-16）**：[原始研究档案 01–14](harness-research/) 已冻结。下表对应 TUI 0.22.0 源码，当前契约见[架构说明](architecture.md#module-overview)与[使用指南](guide.md#slash-commands)。Host 依赖仍锁定 0.17.10，待 0.22.0 推送后更新。

| 历史提案 | 0.22.0 实现 |
|---|---|
| `harness.*` 发现与调用 | `host.extensions` 发现扩展包，`extension.call` 调用命令与动作 |
| `AgentSource::Agy` | `AgentSource::External(id)`，按扩展包 ID 匹配能力 |
| `L1View` | 协议 `ExtensionView`，TUI 通过 `Overlay::ExtensionView` 展示列表、详情及 JSON 回退 |

---

## 0. 原始研究文档与独立审查归档索引

本次研究的所有正式设计报告、原始代码审计、行业对标、DeepSeek 文章调研以及多轮独立 Reviewer 原稿均完整保存在 [docs/harness-research/](harness-research/) 目录下：

| 文档 | 内容说明 | 来源角色 |
|---|---|---|
| [01-host-architecture-audit.md](harness-research/01-host-architecture-audit.md) | `minicore-host` 仓库分层、所有权树、传输协议、内置业务域与扩展断点源码审计 | Explorer (`host-arch`) |
| [02-tui-web-architecture-audit.md](harness-research/02-tui-web-architecture-audit.md) | `minicore-tui` 状态机、封闭 UI 扩展面与 `minicore-web` 多前端约束源码审计 | Explorer (`tui-web-arch`) |
| [03-industry-benchmark.md](harness-research/03-industry-benchmark.md) | Claude Code、Pi、OpenCode、Codex、Zed 及 MCP/A2UI/AG-UI/VS Code 行业对标 | Explorer (`industry-bench`) |
| [04-deepseek-super-agent-research.md](harness-research/04-deepseek-super-agent-research.md) | DeepSeek《Super-agent 设计探索：迈向更自主的 Agent 系统》与官方公开原型调研 | Explorer (`deepseek-explorer`) |
| [05-review-harness-v2-v3.md](harness-research/05-review-harness-v2-v3.md) | Harness 扩展机制 v2 独立源码审查与 v3 精简收敛复核（两轮原稿） | Reviewer (`arch-reviewer`) |
| [06-review-super-agent-fit.md](harness-research/06-review-super-agent-fit.md) | MiniCore 承接 DeepSeek Super-agent 深度审查与最小可靠交付/主线重排收敛（两轮原稿） | Reviewer (`superagent-reviewer`) |
| **[07-extension-plugin-architecture-report.md](harness-research/07-extension-plugin-architecture-report.md)** | **【正式定稿】MiniCore 可扩展性与可组合插件体系改造设计报告（四面分离、多插件组合、五大契约、五阶段路线）** | **主架构师 × Reviewer 联合定稿** |
| [08-ext-agy-coupling-audit.md](harness-research/08-ext-agy-coupling-audit.md) | Phase 1b Hooks 与 `acp/`（AGY）迁出 `host-core` 的全量源码耦合审计 | Explorer (`ext-migration-audit`) |
| [09-review-extension-package-phase2.md](harness-research/09-review-extension-package-phase2.md) | Phase 2 Extension Package 与 `ext-agy` 迁移方案两轮独立审查原稿 | Reviewer (`ext-pkg-reviewer-4`) |
| [10-grill-me-extensibility-3rounds.md](harness-research/10-grill-me-extensibility-3rounds.md) | 三轮 “Grill Me” 架构对抗完整原始问答记录（Q1–Q17 + Round 3 终审签字与两项硬补正） | 主架构师 × Reviewer (`plugin-grill-reviewer`) |
| **[11-extension-refactor-dev-plan.md](harness-research/11-extension-refactor-dev-plan.md)** | **【终审放行】MiniCore Extension 架构重构最终开发计划（WP-0 ~ WP-8、八项施工契约与零回归矩阵）** | **主架构师 × Reviewer (`plan-grill-reviewer`)** |
| [12-grill-me-dev-plan-3rounds.md](harness-research/12-grill-me-dev-plan-3rounds.md) | 开发计划三轮 “Grill Me” 源码级对抗拷问与 Conditional GO 终审裁决记录 | 主架构师 × Reviewer (`plan-grill-reviewer`) |
| **[13-general-extension-architecture-v021.md](harness-research/13-general-extension-architecture-v021.md)** | **【正式定稿】MiniCore `0.21.0` 通用扩展生态架构设计报告（Package 一等公民、静态热开关、外置跨语言进程插件、L1 协议级 UI 与三阶段演进）** | **主架构师 × Reviewer (`grill-v021-reviewer`)** |
| [14-grill-me-general-extension-3rounds.md](harness-research/14-grill-me-general-extension-3rounds.md) | `0.21.0` 通用扩展生态架构三轮 “Grill Me” 源码级对抗问答与终审裁决原始归档（Q1–Q25 / Q50–Q63 / B1–B5 / H1–H9） | 主架构师 × Reviewer (`grill-v021-reviewer`) |

---

## 1. 设计目标与已确认约束

本文围绕三个递进问题展开架构设计并经独立 Reviewer 逐行对照源码核验：
1. 随着业务功能不断增多，如何让 `minicore-host` 守住极简微内核边界，避免无限膨胀？
2. 如何让 `minicore-tui` 参与能力扩展，同时保留纯渲染边界与纯 Host（无 UI）场景？
3. 若最终目标是打造类似 DeepSeek《Super-agent 设计探索》的持续在线、多任务自主 Agent 系统，这套架构如何演进与排期？

### 已确认前提与范围
1. **术语统一**：
   - 原 `Agy` / 外部执行器统一更名为 **`External Agent`**（具体后端实现保留 `AgentSource::Agy`，界面展示为 `External Agent (AGY)`）。
   - 新的业务工作流扩展机制正式定名为 **`Harness`**。
2. **UI 范围聚焦 L1**：优先落地**协议级 UI（L1）**；TUI 原生扩展接口（**L2**）记入代办（Backlog）。
3. **暂不考虑 Web**：前端改造当前仅面向 `minicore-tui`；协议保持正交干净，Web 适配留待后期设计。
4. **UI 全可选（纯 Host 优先）**：Harness 的 UI 层完全可选，完整支持纯 Host（headless / 仅后端运行）场景。
5. **人工操作端单一互斥 + 服务主体共存**：人工交互操作端同一时刻唯一（本地 TUI 或 `/remote` 移交后的远端客户端）；面向常驻自动化系统时，通过独立授权的 **`Service Principal`** 与人工端共存，互不抢占人工 operator 锁。

---

## 2. 专项概念说明：版本化扩展状态（Versioned Extension State）

### 2.1 它是什么
业务状态的**权威所有者**为持续变化的业务数据附带单调递增的修订号（`revision`）与实例代次（`generation` / `host_incarnation`），使客户端能丢弃迟到的旧回包，并允许服务端拒绝基于过期画面发起的写入操作。

> **Reviewer 修正要点**：Host 对内置 Harness 可直接拥有并生成 `revision`；对外置业务服务（如 Super-agent Orchestrator），Host 仅透传外部权威来源的 `revision` 与实例代次，不自行捏造第二套版本号。

示例（代码审查/工单列表）：
```json
{
  "harness_id": "review",
  "scope": { "kind": "session", "agent_id": "...", "session_id": "..." },
  "revision": 12,
  "view": {
    "kind": "list",
    "items": [
      { "id": "issue-7", "title": "补充回归测试", "badge": "open" }
    ]
  }
}
```

### 2.2 为什么单人工客户端仍需要它
即使只有一个 TUI 操作端，Agent 执行、后台工具、Orchestrator 调度与前端异步读取依然并发推进：
- **防旧回包倒灌**：TUI 发起 `revision = 12` 的读取尚未返回时，后台已将状态推进至 `revision = 13`；修订号让 TUI 直接丢弃迟到的 `12`。
- **防过期操作误伤**：用户在 `revision = 12` 列表点击动作并附带稳定 `item_id` 与 `expected_revision = 12`，权威端在状态变更时原子拒绝。
- **交接与重连无损恢复**：`/remote` 移交、TUI Attached 重连或服务重启后，直接拉取最新权威快照，跳过中间版本。

### 2.3 使用边界
| 适用场景（需要引入） | 不适用场景（直接省略） |
|---|---|
| 后台会持续改动的 Ticket 列表、审查面板、工作流进度 | 静态 Prompt、Skills、命令目录（复用 Host 配置 `revision`） |
| `/remote` 交接或断线后需恢复的实时动态面板 | 单次命令/`harness.call` 直接返回的一次性报告 |
| 用户基于动态列表项触发、可能因后台变化失效的动作 | 单次工具结果、或自带 ID 生命周期的 `Confirm/Select` 交互 |

---

## 3. Harness 通用扩展架构（v3 收敛版）

### 3.1 `External Agent` 正名与迁移契约
- **源码全面正名**：`HarnessConfig`、`HarnessRunner`、`HarnessTurnRequest`、`BoundHarnessResources`、`HarnessCompaction*`、`QuotaAgentTarget` 及 TUI `EXTERNAL HARNESS QUOTA` 全面更名为 `ExternalAgent*` / `EXTERNAL AGENT QUOTA`（保留 TUI 测试夹具 `src/app/tests/harness.rs` 不误改）。
- **执行后端枚举**：保留 `AgentSource::Agy` 作为具体后端实现值，UI 与文档统一表述为 `External Agent (AGY)`。
- **磁盘/协议 JSON 键名策略（严守仓库禁止 `serde(alias)` 隐式兼容层的规则）**：
  - **推荐默认**：Rust 字段改名，对既有 schema v3 持久化字段使用 `#[serde(rename = "harness")]` 保持单一正式序列化键名，以维持现有磁盘数据与 `configuration_fingerprint()` 稳定为迁移目标，并通过旧数据 fixture + 指纹回归测试验证；新 `Harness` 包使用独立的 `harnesses/` 目录（空配置不改变原有 `HostConfig` 指纹）。
  - **可选彻底改名**：若要求 JSON 键名同步清理，须分别明确对象存储 schema、配置目录解析与 RPC DTO 的显式破坏性升级方案。

### 3.2 Harness 包结构与三层安全授权
```text
config_dir/harnesses/<harness_id>/
├── harness.toml         # 身份、版本、启用状态、能力与生命周期钩子（hooks）声明
├── prompts/             # [可选] 静态系统提示词片段、按需 Skills 文档
├── commands/            # [可选] 模板命令与业务命令声明
├── templates/           # [可选] Role / Agent 创建模板（首期实例化为普通 Agent）
└── (受信任内置 Rust 绑定) # [可选] 首期仅限可信配置目录显式启用的内置实现
```

- **UI 全可选**：`harness.call` 始终返回**结构化业务结果 + 可选 `L1View` 投影**，纯 Host 场景直接消费业务结果，零 UI 内存与定时器开销。
- **三层安全授权**：区分 **可信目录显式启用 → 授予有限能力集合 → 单次具体操作审批与作用域校验**。工作区文件不自动获得执行权；`HostHarness` 只持有受限 `HarnessContext`，不直接持有 `Arc<Host>`、凭据容器或任意内部调用权。

### 3.3 `minicore-host` 协议级 UI 原语与 Headless 契约

#### 1. 通用最小协议面（契合 `catalog.rs` 静态 `MethodDescriptor`）
| 方法 | 协议分类 | 职责与约束 |
|---|---|---|
| `harness.list` | `Query + Read` | 返回包身份、版本、启用状态、加载失败诊断（不吞错）及可选静态 UI 贡献声明（合入此接口，取消独立 `ui.contributions`） |
| `command.list` | `Query + Read` | 返回 Host 管理的共享模板与业务命令目录 |
| `command.expand` | `Query + Read` | **纯文本模板展开**（禁止启进程、跑 Shell、调 Hook 或写状态），承接现有 `commands/*.md` 参数展开能力 |
| `harness.call` | `Command + Operate` | 调用 Host 固定登记的 Harness 方法，返回**业务结果 + 可选 `L1View`**；短操作即时返回，超时/断线报结果未知不自动重发 |
| `harness.state.get`（按需） | `Query + Read` | 动态视图拉取权威版本化快照；配合独立可选订阅类别 `EventCategory::Harness`（轻量可合并变更通知，不往无界观察队列灌大 JSON） |

#### 2. 最小 L1 视图投影契约（仅 2 种原语）
- `L1View::List`：`{ title, summary?, items: [{ id, title, subtitle?, badge?, actions }], empty_text }`（`id` 在当前视图唯一稳定）
- `L1View::Detail`：`{ title, sections: [Markdown | KeyValue], actions }`（限长、限条数、经终端文本净化）
- `actions` 仅声明受限的 `{ id, label, enabled, disabled_reason? }`，动作 ID 由 Host 登记并解析，前端不可通过展示数据拼装任意 RPC 或命令。

#### 3. 连接能力与纯 Host（Headless）契约
在 `in-process`、`stdio`、`WS/WSS` 三处连接初始化入口增加最小的 `capabilities.interactions` 能力集合（缺省表示不支持新增通用交互，不破坏既有工具审批客户端）：

| 场景 | Host 权威行为 |
|---|---|
| Harness 无 UI 声明 / 无人消费 | 正常执行，零 UI 资源与定时器开销 |
| 纯 Host（无可用交互端）发起可选交互 | 立即返回 `Unsupported`，执行明确声明的非交互分支 |
| 纯 Host 遇到必须人工确认的步骤 | 明确阻塞原因并终止步骤，或仅在显式授权等待模式下进入有期限等待 |
| 已发布交互遇 `/remote` 交接或断线 | 保留原请求与原截止时间，供新 operator 从权威快照恢复回答，不判取消/拒绝 |
| 无可用审批端时的工具审批 | 缺省拒绝或明确返回无法取得审批，严禁自动同意 |
| Graceful Shutdown（`draining`） | 拒绝新独立业务入口，**已有交互继续接受有效回答并遵守原截止时间**；父操作终止、超时、force 或进入 `stopping` 时，由原 owner 原子结算所有等待 |

### 3.4 `minicore-tui` L1 通用容器要点
严守 `ui::draw` 零 Host 调用、零 I/O 与单向消息流：
1. **命令合并与防误发保护**：动态合并核心命令与 `command.list`（核心优先，保留 `//` 转义）；模板经 `command.expand` 展开后走原发送链（保留 `MessageId`、草稿、`F8` 保护）；目录故障或已识别插件命令失败时明确报错并保留草稿，绝不回落为普通 prompt 误发。
2. **L1 通用容器**：`Overlay::HarnessSheet`（复用 `ui::panel::Sheet` + `FilterList`，按稳定 `item_id` 恢复选择、刷新失效旧双击确认与命中区域）与 `Overlay::HarnessDetail`。
3. **原生审批保护**：工具审批继续保留内联体验（维持输入保护期、防重提交和 `apply_patch` 分页审阅）；全局核心快捷键由主循环优先截获。
4. **修复 `can_operate()` 与拆分控制状态**：不将 `control.occupied` 误判为“本连接可写”，区分共享控制占用状态与当前连接权威权限。

### 3.5 生命周期钩子体系（Lifecycle Hooks）

生命周期钩子是 Harness Package 与 Super-agent 体系的基本能力：既为业务 Harness 提供上下文注入与执行事件观察，也为轴 4 Governance 提供统一工具授权门禁。

#### 1. 设计思路与核心原则
- **直观命名，受控语义**：参考 Claude Code（`PreToolUse` / `PostToolUse`）、Pi（`before_agent_start` / `tool_call` / `turn_end`）、OpenCode 与 Codex 的主流惯例，对外统一采用 **`before_*` / `after_*` / `on_*`** 常规命名；内核底层则严格归入 **3 种扩展语义（`Prepare` / `Gate` / `Observe`）+ 1 种内核资源所有权协议（`Cleanup Barrier`）**，避免不同阶段语义混杂。
- **三类语义底座与防卡死机制**：
  | 底座 | 语义与主流程影响 | 超时 / 异常 / 防卡死护栏 |
  |---|---|---|
  | **`Prepare`**（如 `before_prompt`、`before_compact`） | 锁外异步只读计算，返回有界候选文本/约束；仅当前 Turn 准备期短等，不阻塞 Host 其他会话与人工控制 | 强制短超时 + `CancellationToken`；**可选增强默认跳过并记告警，主流程照常继续**；显式 `required` 项超时明确中止准备；候选未受理自动丢弃，迟到结果按代次作废，绝不污染共享缓存 |
  | **`Gate`**（如 `before_tool_call`、`before_model_request`） | 锁外异步同步裁决，输入为冻结调用与可信主体；多策略**单调收窄**（`Deny > RequireApproval > Allow`），`Auto` 模式不得覆盖企业硬拒绝或强制审批；默认禁止改写参数 | 强制短超时 + `CancellationToken`；超时、异常或策略加载失败一律 **fail-closed（拒绝该次调用，绝不放行也不无限挂死）**；进入人工审批时使用独立有限截止时间，支持 `draining` 期间继续回答与 Headless 显式策略 |
  | **`Observe`**（如 `on_session_created`、`after_tool_call`、`after_turn`、`on_session_closed`、`after_compact`） | 彻底旁路异步，消费已进入 Session 内存权威状态的不可变事实；主流程入队即走，**零阻塞** | 独立有界缓冲，满队不反压主执行链（记录过载诊断/停止交付）；独立容错，不逆转既成结果；**明确区分“执行结束”与“历史持久化确认”**，强可靠交付走 §5.3 持久化原语 |
- **四条硬不变量**：
  1. 任何 Hook 成功都不授予额外权限；
  2. 任何 Observe 通知都不构成磁盘持久化确认或可靠交付证明；
  3. 任何超时、取消或 Future 丢弃都不构成资源清理完成证明；
  4. External Agent 能力按驱动实际支持范围诚实声明，不支持时配置/绑定期明确诊断，禁止静默降级或改塞用户消息。
- **明确拒绝的反模式**：禁止在 `before_turn` 做同步业务编排或外部写副作用（编排归外置 Orchestrator）；首期禁止任意改写工具参数（`mutate_tool_args`）；禁止给纯查询 `command.expand` 挂 Hook；禁止内核直接执行工作区或配置文件中的任意 Shell 脚本/Webhook（外围通知通过轴 3 订阅 `events.subscribe` 消费）。
- **内核资源屏障不开放为普通业务 Hook**：`TurnToolCleanup`、Session 存储/删除清理、Host 配置发布与代次退休属于内核资源所有权协议，清理未确认必须阻止虚假 `Finished` / `Stopped`，继续由对应 owner 直接管控。

#### 2. 一次定型的统一框架（后期只做加法）
1. **`HookRegistry` + 三套固定调度底座**：框架一次性实现 `Prepare` / `Gate` / `Observe` 三套调度器（锁外执行、超时与取消联动、确定性合并顺序、阻塞代码隔离到阻塞池/独立进程、提交前按阶段核验代次）；后期新增钩子只需在 `HookPoint` 注册，直接复用底座语义。
2. **按阶段裁剪的 `HookContext`**：不传递 `Arc<Host>`、原始 `ResourceResolver`、完整 `TurnCapability` 或凭据容器——`PrepareContext` 仅提供只读快照与预算，`GateContext` 仅提供冻结调用、主体权限代次与 owner 托管审批入口，`ObserveContext` 仅提供不可变事件与受限查询，在编译期杜绝同链重入死锁。
3. **复用 `ObservationEvent` 单一事实源**：外部客户端与外置 Orchestrator 直接通过 `events.subscribe` 消费；进程内受信任 Harness 在 `ObservationHub` 上使用**专用只读内部订阅身份**（不冒充外部连接、不参与人工 `operator` 锁竞争、入队前按权限裁剪敏感内容、有界队列防慢消费积压）。
4. **显式 `SourceSupport` 声明**：每个钩子声明 `AllSources`、`HostExecutedTools`、`CapabilityGated` 或 `NativeOnly`，消除 Native 与 External Agent 之间的行为黑盒。

#### 3. 生命周期钩子全景目录（按执行时间轴）

| 钩子名 | 批次 | 语义 | 精确触发时机（在什么后面 → 在什么前面） | 典型应用场景 | 生效范围（Source） |
|---|---|---|---|---|---|
| **`on_session_created`** | **第一批** | `Observe` | 新 Session 完成创建/注册并发布初始状态 **之后** → 首条消息执行 **之前**（区分 `create` / `fork`，不含重启恢复） | 外部工单/IM 话题绑定、会话审计建档 | **所有 Source** |
| **`before_prompt`** | **第一批** | `Prepare` | Session/Turn 资源绑定（或压缩后刷新）**之后** → 模型/外部执行器启动 **之前** | 注入 Harness 系统提示词、Skills 清单、项目规范、历史记忆摘要 | **所有 Source**（AGY 需驱动支持 `systemPrompt.append`，不支持则明确诊断） |
| **`before_model_request`** | 后期扩展 | `Prepare` / `Gate` | 单次模型请求报文组装（含普通步与压缩分块）**之后** → 发往 LLM Provider **之前** | **Prepare**：按步动态注入 RAG/记忆（维护 `history_indices`）；**Gate**：DLP 阻断、预算/配额硬熔断 | **仅 Native**（External Agent 内部每次模型请求对 Host 不可见） |
| **`before_tool_call`** | **第一批** | `Gate` | 模型产出工具调用且 Host 冻结实际参数 **之后** → 工具真正执行 **之前** | 高危命令/敏感路径拦截、硬 Mandate 校验、强制审批（审批展示直取冻结参数） | **所有经 Host 执行的工具**（Native 全部 + AGY 经 Host MCP 调用；AGY 自有工具仅走 ACP 权限请求） |
| **`after_tool_output`** | 后期扩展 | `Gate`（治理） | 工具产生输出（流式片段与最终结果两处出口）**之后** → 写入实时流/日志文件/历史及回传模型 **之前** | 全链路 DLP 敏感凭据脱敏、输出截断（纯减上下文另设狭义模型投影裁剪） | **Native 全链路**；External Agent 仅覆盖 Host 托管 MCP 出口 |
| **`after_tool_call`** | **第一批** | `Observe` | 单个工具执行结束并进入 Session 内存状态 **之后** → 下次模型请求或 Turn 收尾 **之前** | 实时进度播报、工具耗时/失败率监控、审计日志 | **所有 Source**（不代表磁盘落盘确认） |
| **`after_turn`** | **第一批** | `Observe` | Turn 完成清理屏障并结算终态 **之后** → 下一轮 Turn 启动 **之前** | 完工通知（桌面/IM/Webhook）、长期记忆异步提炼、Orchestrator 下一步编排 | **所有 Source**（不代表磁盘落盘确认） |
| **`before_compact`** | 后期扩展 | `Prepare` | 确认满足压缩条件进入规划 **之后** → 生成摘要与裁剪历史 **之前** | 声明必须保留的工作流状态（工单/计划），压缩前抢救重要记忆 | **仅 Native**（AGY `/compact` 不允许夹带附加文本） |
| **`after_compact`** | 后期扩展 | `Observe` | 压缩结算（内核已完成缓存失效与 Prompt 刷新）**之后** → 下次模型请求 **之前** | 监控压缩率、同步记忆水位、区分外部已压缩与本地保存确认结果 | **所有 Source** |
| **`on_session_closed`** | **第一批** | `Observe` | Session 进入 `Closed` 状态并发布 **之后** → 数据删除或内存回收 **之前** | 会话归档汇总、账单统计、解除外部群话题绑定 | **所有 Source** |

#### 4. 生命周期钩子分阶段实施计划与验收门槛
- **Phase H1（对应总计划第一阶段 / S0–S1：搭框架 + 第一批 6 个常规钩子）**：
  - 落地 `HookRegistry`、`Prepare / Gate / Observe` 调度底座、按阶段裁剪的 `HookContext`、专用只读内部订阅身份与 `SourceSupport` 校验；
  - 核心攻坚 **`before_tool_call`**（Native 与 AGY MCP 统一权威调用绑定、冻结参数审批展示、Subagent 自动继承父 Worker 门禁、并发审批串行化/冲突处理、独立审批期限与 Draining/Headless 语义）与 **`before_prompt`**（固定顺序与预算合并、动态策略段置末尾保 KV Cache、候选成功后发布缓存）；
  - 接入 **`on_session_created`、`after_tool_call`、`after_turn`、`on_session_closed`**（对外继续复用 `events.subscribe`，对内走只读内部订阅）。
  - **硬验收门槛**：MCP 无 ACP 权限请求仍强制受检；同名并发/参数不匹配时审批展示与执行一致且不可跨调用复用；`Auto` 不覆盖硬拒绝或强制审批；`before_prompt` 可选超时自动跳过继续执行、`before_tool_call` 超时直接拒绝；准备期 reload/取消不污染缓存；`ToolFinished` 后模拟保存失败不伪造持久化成功；慢观察者不阻塞主执行链。
- **Phase H2（对应总计划第二阶段后半段 / S2：长会话与记忆扩展钩子）**：
  - 随 Memory/RAG 与长周期工作流 Harness 需求增量落地 **`before_compact`**（仅 Native）、**`after_compact`**（全 Source，分离外部确认与本地保存状态）与 **`before_model_request`**（Prepare 侧动态上下文，仅 Native，保证 steering/自动压缩重建不重复注入且 `history_indices` 准确）。
- **Phase H3（企业治理与全出口 DLP，按需外置治理扩展）**：
  - 随轴 4 企业治理需求落地 **`before_model_request`**（Gate 侧 DLP 阻断与独立预算 owner 熔断，同时覆盖普通请求与压缩 utility 分块）与 **`after_tool_output`**（流式输出、Bash spill 日志、历史与 MCP 返回全出口治理），以及独立可恢复审计通路。

---

## 4. 复杂场景压力测试与“四轴微内核 + 外置 Orchestrator”架构

### 4.1 压力测试 1：能否用 Harness 实现 `External Agent`（参考当前 AGY）？
**结论：不能直接用业务工作流 `Harness` 实现，应将现有 `HarnessRunner` 提炼为独立的 `ExternalAgentDriver` SPI（轴 1）。**
- **源码铁证**：`crates/host-core/src/resources.rs` 中的 `HarnessTurnSink`（12 个深度回调，含原始 `HistoryItem` 落盘、轮中 `steer_rx` / `claim_steering`、`record_external_session`）、`compact_external_session`、反向 Loopback MCP 桥接及独立配额体系，证明 `External Agent` 是位于 `SessionController` 下方的**Turn 执行引擎驱动**。
- **正交价值**：将执行引擎抽离为轴 1 `ExternalAgentDriver` SPI，与轴 2 `Harness` 正交组合——同一套业务 Harness 可同时赋能 Native Agent 与 External Agent（AGY / 未来 Claude Code / Codex）。

### 4.2 压力测试 2：新增监听器与接口路由，外部调用即可跑 Session
**结论：不能把 HTTP 路由框架塞进 `host-core` 或 `Harness`，应采用外置 Ingress/Gateway + Host `Service Principal`。**
- **源码硬碰撞**：`crates/host/src/wss.rs` 是纯裸 `TcpListener` + TLS/WebSocket 帧层，无 HTTP 路由；`crates/host-core/src/control/mod.rs` 强制全局互斥的单一 `operator`，本地 TUI 开启时外部监听器连接会被判为 `HostAccessReadOnly`。
- **正确解法**：监听器与路由作为外围 **轴 3 Ingress / Gateway**（经 `HostClient` 调用 Host）；Host 微内核补齐受控的 **`Service Principal`**（作用域读写隔离、可信自动化消息来源、并发配额、强制 Headless 权限边界），允许自动化触发器与本地 TUI 安全并行。

### 4.3 压力测试 3：6 类未来复杂场景的架构深度分层

| 架构深度 | 典型场景 | 核心职责与归属位置 |
|---|---|---|
| **浅（内核外侧）** | IM 多渠道机器人网关（飞书/Slack/Telegram） | 轴 3 Ingress/Channel：线程↔Session 映射、流式节流、审批卡片，经 `HostClient + Service Principal` 接入 |
| **浅～中（外围触发 + 策略）** | 定时与事件驱动自动化（Cron / Git Hook / 告警自愈） | 轴 3 触发器 + Host `Service Principal`、预算熔断与 Headless 审批策略 |
| **中（业务 Harness 核心）** | 跨会话长期记忆与知识库（Memory / RAG） | 轴 2 Harness：跨 Session 共享存储、生命周期观察钩子、检索工具、有界上下文注入 |
| **中～深（应用级编排）** | 确定性多步编排（Workflow / DAG / 评测循环） | 外置应用级 Orchestrator（跨 Turn/跨 Session 状态机 + Checkpoint），经受控服务交付原语驱动 Host |
| **深（内核横切链路）** | 模型路由、DLP 敏感词脱敏、全量企业审计/OTel | 轴 1 Model Provider + 轴 4 Governance/Telemetry（插在模型请求前、工具返回后与只读观测旁路，不可绕过） |
| **极深（地基替换）** | 远程 / 沙箱化执行环境（Docker / DevContainer / SSH） | 轴 1 `WorkspaceBackend`（统一抽象文件读写、Patch、Git 状态、命令与 Job 执行） |

### 4.4 顶层蓝图：1 个极简微内核 + 4 条正交扩展轴 + 外置 Orchestrator

```mermaid
flowchart TB
    subgraph External["外置应用层 (按需独立部署或同仓组装)"]
        direction LR
        ING["轴 3: Ingress / Channel<br/>HTTP/Webhook 监听路由 · Cron · IM 网关"]
        ORCH["应用级 Orchestrator (Super-agent 核心)<br/>SQLite: Trigger / Thread / Policy / Mandate<br/>Ticket / Assignment / Effects / Outbox"]
        ING <--> ORCH
    end

    subgraph Kernel["minicore-host 极简微内核 (锁定执行与安全边界)"]
        direction TB
        CORE["Host → Agent → Session → Turn · BackgroundJob · Team<br/>身份与授权: 单人工 Operator + Service Principal + 硬 Mandate<br/>可靠执行事实锚点 · 持久化存储 · 统一观察总线"]
        A1["轴 1: Execution & Env SPI<br/>Model Provider / ExternalAgentDriver / WorkspaceBackend"]
        A2["轴 2: Workflow Harness<br/>Prompts / Skills / Commands / Lifecycle Hooks (Prepare·Observe) / 受信任领域工具 / L1 视图投影"]
        A4["轴 4: Governance & Telemetry<br/>统一 before_tool_call 授权 / 委派权限收敛 / DLP / Audit Sink"]
        A1 <--> CORE
        A2 <--> CORE
        A4 <--> CORE
    end

    TUI["minicore-tui (Embedded / Attached 人工控制台)<br/>L1 任务中心 + 原生审批 + 多 Session 导航"]

    ORCH -->|"① HostClient + Service Principal<br/>(执行驱动与可靠交付事实)"| CORE
    A2 -.->|"② 受控领域查询与意图<br/>(orchestrator_read / 派工 / Ticket 投影)"| ORCH
    TUI <-->|"Attached 单入口 (随时退出/重连)"| CORE
```

---

## 5. DeepSeek Super-agent 系统深度对标与联合审查结论

基于 DeepSeek《Super-agent 设计探索：迈向更自主的 Agent 系统》（2026-10-31）及公开原型 `dsh-superagent-prototype`（详述见 [04-deepseek-super-agent-research.md](harness-research/04-deepseek-super-agent-research.md)），与独立 Reviewer 核验真实源码后（原稿见 [06-review-super-agent-fit.md](harness-research/06-review-super-agent-fit.md)），得出以下核心结论：

### 5.1 八大核心机制映射
| DeepSeek Super-agent 机制 | MiniCore 承接方式 | 关键源码级修正 |
|---|---|---|
| **Router / Worker 双层架构** | 外置 Orchestrator 管理 Router 与独立 Worker Root Session；**普通日常对话主模型独立于 Super-agent 之外** | **不必重构 Team**：每个 Worker 是独立 root Session，天然拥有独立 Team（最多 12 个 Subagent）且对 Router 透明；主模型作为可信人工 Source 接入，避免日常对话与后台调度互相污染 |
| **Trigger、两级过滤与 Thread 订阅直通** | Orchestrator 执行 Fast Path 与订阅扇出；Slow Path 投递 Router | **不必改 User `follow_up` 队列**：Orchestrator 在 SQLite 事务冻结 `batch_id` 并以单条结构化消息投递 Router Turn |
| **领域事务、Effects、Outbox 与崩溃恢复** | Orchestrator SQLite 管业务事务 + Host 补 3 项最小执行事实原语 | 解决 `accepted` 仅驻内存、`OperationId` 非幂等、执行前无持久化屏障及 `last_outcome` 掩盖中途崩溃 4 大真实缺口 |
| **Inline & Spill + Chain of Recall** | Harness（轴 2）提供受信任领域工具 `orchestrator_read` 与提示词 | 需先补齐 Host 受信任领域工具注册路径（当前 `builder.rs` 静态封闭），且召回权限与投递权限独立校验 |
| **异步 ReAct（如 5s 转后台 + 完成唤醒）** | Host 补跨 Turn `BackgroundJob`（复用 `deliver_handoff_local` + `wake_owned`） | 5 秒为策略参数而非内核硬编码；同步修复 `local_tools/command.rs` 全量内存缓冲 `Vec<u8>`，改为流式有界日志 |
| **Policy (`off/observe/auto`) + 硬 Mandate** | Orchestrator 管业务 Policy + Host 轴 4 强制执行硬能力边界 | 拆开硬权限边界与交互审批；修复 `team/history.rs` `build_create_patch()` 子委派提权漏洞；近期未隔离前禁止无人值守通用 Shell 与未统一审批的 AGY MCP |
| **面向人的跨 Session 任务中心** | TUI 新增 **Attached 常驻接入模式** + L1 动态 Ticket 列表/详情 | TUI 退出不再关停常驻 Host；明确区分“查看 Worker”与带代次校验的“接管 Worker”；收窄 Host 级全量 `Output` 订阅 |
| **计算/状态/执行分离 & 外部 Watchdog** | 近期单机常驻 + `git worktree` + 双层 Watchdog；远期 `WorkspaceBackend` | Watchdog 拆分为 **外部进程健康监督（拉起/告警） + 内部受限语义进展审查 Session** |

### 5.2 主模型外置边界与 DSH 同构拓扑

为兼顾“日常高纯净度人机交互”与“后台多任务自主调度”，明确将**普通主模型**与 **Super-agent 体系**解耦，使 Super-agent 内部保持与 DeepSeek `dsh-superagent` 原型完全同构的纯 2 层结构：

```mermaid
flowchart LR
    USER(("人类用户")) <--> MAIN["普通主模型 Session<br/>(独立于 Super-agent 之外<br/>日常对话 / 编程 / 需求澄清)"]
    USER <-->|"紧急审批 / 进度总览"| UI["TUI 任务中心 (L1) / IM Outbox"]

    MAIN -->|"① 明确需求 → 投递 Trigger<br/>(作为可信人工 Source)"| ORCH
    MAIN -.->|"② 用户问起时按需查询<br/>(orchestrator_read)"| ORCH
    EXT["外部 Source<br/>(GitHub / 飞书 / Cron)"] --> ORCH

    subgraph SA["Super-agent 体系 (与 DSH 同构的纯 2 层结构)"]
        direction TB
        ORCH["Orchestrator (非 LLM 执行机构)<br/>SQLite · Fast/Slow Path · Effects · Outbox"]
        ROUTER["Router Session<br/>(纯后台调度总机 · 不陪人闲聊)"]
        WORKER["Worker Sessions<br/>(隔离执行 · worktree · 硬 Mandate)"]
        ORCH <--> ROUTER
        ORCH <--> WORKER
    end

    ORCH -->|"③ 需人工拍板 / 最终交付"| UI
```

- **普通主模型作为可信人工 Source**：独立运行在 Super-agent 状态机之外，不订阅后台事件流、不被 Router 实时打断。用户在日常对话中明确任务需求后，主模型通过受控工具向 Orchestrator 投递带人工可信来源的 Trigger（与 GitHub/飞书等外部 Source 共用同一入口和 SQLite 账本，但来源信任等级严格区分）；用户问起后台进展时，主模型按需调用只读 `orchestrator_read` 查询账本。
- **Super-agent 内部纯 2 层分工**：Orchestrator（非 LLM）负责 SQLite 事务、Fast Path、Thread 订阅直通、Effects 与 Outbox；Router Session 专司全局评估与派单；Worker Session 绑定独立 `git worktree` 与硬 Mandate 专注执行；需主动触达人的审批与结果交付统一走 **TUI 任务中心（L1）** 或 **Outbox 外部渠道**，消除 Router 与主模型之间的双向同步复杂度。
- **吸收自 `dsh-superagent` 源码的工程实践**：
  1. **Subagent 自动继承父 Worker 门禁**：Worker 派出的 Subagent 自动受同一 `before_tool_call` 工具白名单与 Ticket 存活/Mandate 门禁约束（工单一结束即锁定全部工具）。
  2. **静默上下文注入 + 进窗体积控制**：支持低优先级状态变更以静默注入模式写入 Session 上下文但不唤醒新 Turn（同类合并覆盖）；常规 `progress` 不上报 Router；汇报摘要超长截断并附 `orchestrator_read` 资源指针；动态 Policy 固定拼在系统提示词末尾以保护 Prompt KV Cache。

### 5.3 Host 最小可靠交付与崩溃对账原语（不把 Host 变成消息队列）
**Host 只提供可核验的执行事实，Orchestrator 负责可靠交付、重试、恢复和业务去重**：
1. **创建身份锚点**：Service Principal 创建持久 Session 时携带 `dispatch_id` 并持久化，原子防重创建并支持丢回执找回；创建与投递分两步，不依赖 `initial_message`。
2. **输入交付 ID + 执行前持久化屏障**：要求可靠交付的服务输入携带独立交付 ID，在任何可能产生不可重复副作用的执行前确认交付身份已落盘，同一 Session 内原子防重复受理（覆盖 Native、External Agent 与轮中服务输入）。
3. **正交执行事实查询**：联合队列、活跃 Turn、持久历史与 `TurnFinished` 暴露正交事实（是否排队/绑定/已持久/活跃执行/持久终态/Host incarnation/历史完整性），由 Orchestrator 判定 `pending / running / interrupted / settled / unknown`，无法确证时绝不自动重投。

### 5.4 必须严守的 12 条架构不变式
1. **单一权威所有者**：每个业务事实（Ticket 状态 vs Turn 执行事实）只有一个权威写入者，禁止 Host 与 Orchestrator 双向镜像同步。
2. **权限维度正交**：调用主体（Principal）、消息来源（Provenance）、消费模式（Mode）与行动授权（Mandate）相互独立，来源必须由 Host 从可信连接推导。
3. **输入不可自提权**：外部消息、评论、Prompt、订阅直通上下文均不能扩大任何硬权限边界。
4. **委派单调收敛**：子委派、后台 Job 与恢复操作有效权限严格满足 `子 ⊆ 父剩余 ∩ 主体 ∩ 目标默认 ∩ 明确授权`。
5. **事实阶段可观察**：输入已接受、已持久化、已绑定、已执行与外部渠道已交付分别表达。
6. **未知不等同未执行**：RPC 超时、断线或缺少回执必须标记 `unknown` 并对账，严禁盲目自动重发。
7. **历史恢复不等于自动续跑**：恢复中断工作必须建立带新代次的受控 Assignment，旧执行迟到结果与旧授权不得覆盖新代次。
8. **锁外跨进程调用**：严禁持 SQLite 写事务或 Host owner 锁同步等待对方完成长操作，杜绝调用环死锁。
9. **后台工作必有归属**：所有后台 Job 必须有明确所有者、有界输出日志、清理确认与崩溃态表达。
10. **人工控制通道不可被饿死**：暂停、取消、查询与审批响应走独立控制路径，不被后台执行配额阻塞。
11. **撤销即刻生效于后续边界**：自动化主体或授权撤销后，旧 Worker 不得继续通过后续受控操作提交新副作用。
12. **任务视图独立于活跃 Session**：Ticket 总控视图与人工待介入提示不依赖当前打开的 Session 或 Team scope 才能存在。

---

## 6. 三阶段总体改造计划与 Super-agent 落地路线

### 6.1 三阶段总体改造路线（保持 Host 极简微内核独立性）

整体架构演进按以下三个递进阶段实施，先夯实内核扩展底座，再建立标准扩展包体系，最后将存量耦合能力平滑外置：

| 总体阶段 | 核心目标 | 关键实施内容 | 阶段达成标志 |
|---|---|---|---|
| **第一阶段：完善生命周期钩子体系** | 建立 `minicore-host` 受控扩展与统一治理底座 | 搭建 `HookRegistry` + `Prepare / Gate / Observe` 调度底座、按阶段裁剪的 `HookContext`、专用只读内部订阅与 `SourceSupport` 声明；落地第一批 6 个常规钩子（`before_tool_call` 打通 Native + AGY MCP 统一权威授权与 Subagent 继承门禁、`before_prompt`、`on_session_created`、`after_tool_call`、`after_turn`、`on_session_closed`），补齐硬超时/取消/fail-closed 护栏与静默上下文注入原语 | 统一钩子框架定型且后期可平滑增量追加新钩子；Native 与 AGY MCP 工具执行门禁统一；钩子超时、过载或失败不卡死 Host 主流程 |
| **第二阶段：完善 Extension Package（Harness Package）体系** | 让新能力均以外置扩展形态接入，保持 Host 独立性 | 完善 Harness Package 目录与清单规范（`harnesses/<id>/harness.toml`、`prompts/`、`commands/`、`templates/`、钩子与受信任领域工具注册）、三层安全授权、`harness.list` / `command.list` / `command.expand` / `harness.call`、`L1View` 协议级 UI 投影、Headless 契约与 `Service Principal`；将 Super-agent（外置 Orchestrator + 2 层 Router/Worker 适配）、Memory/RAG 等新能力作为扩展包或外置服务接入，并按需补齐第二批钩子（`before_compact` / `after_compact` / `before_model_request` Prepare 侧） | 新业务工作流与工具不再直接堆进 `minicore-host` 内核；Host 在无扩展包时仍保持完整、独立的纯核心能力；纯 Host 与 TUI 均能通过同一套协议消费扩展 |
| **第三阶段：迁移当前 `minicore-host` 内置能力外置** | 瘦身微内核，完成存量非核心业务能力的解耦外置 | 基于前两阶段成熟的钩子与 Harness Package 体系，评估并逐步将当前耦合在 `minicore-host` 中的非微内核业务能力抽离为独立扩展包或外置组件（如内置业务角色提示词/模板、可插拔领域工具与工作流适配、可选治理与审计扩展等）；同步完成 `External Agent` SPI 正名与回归基线验证 | `minicore-host` 收敛为只负责协议、所有权状态机、统一授权、持久化、观察总线与执行环境 SPI 的独立极简微内核，无核心功能回归 |

### 6.2 Super-agent 闭环里程碑映射（S0–S4）

在三阶段总体改造框架下，具体业务闭环以 Super-agent 真实场景牵引拆分为以下里程碑（第三方动态插件 WASM 沙箱按 Backlog 独立推进）：

| 阶段 | 主线目标 | 核心交付（Host / TUI / Orchestrator / Harness） | 硬退出门槛 |
|---|---|---|---|
| **S0：常驻服务与权限边界**<br>*(对接第一阶段)* | 人工控制台与自动化执行安全共存 | **Host**：`Service Principal`、可信自动化来源、作用域读写隔离、硬 Mandate + 委派权限收敛、Headless 策略、连接级 `capabilities.interactions`、**第一阶段钩子框架底座与 `before_tool_call`（Native + AGY MCP 统一权威授权与 Subagent 继承门禁）**、未统一授权前禁止自动化进 AGY MCP；**TUI**：`Attached` 模式（断开不关 Host）、修复 `can_operate()`、处理 `host_incarnation` 切换；明确无人值守最低工具隔离 | TUI 随时接入/退出不中断后台；服务主体无法冒充人工或越权读其他会话；`observe` 与委派均无法越权写入；Native 与 AGY MCP 实际工具调用均受统一授权门禁保护 |
| **S1：最小可靠 Orchestrator**<br>*(对接第一/二阶段)* | 1 个外部事件 / 主模型需求 → 可恢复独立任务闭环 | **Orchestrator**：SQLite 单一写入路径、Source/Channel（含外部 Source 与普通主模型人工 Source）、Fast Path、纯 2 层 Router 批次决策、独立 Worker Root Session、`git worktree`、Effects/Outbox、基础并发预算与外部进程健康监督；**Host**：3 项最小可靠交付事实原语 + 受信任领域工具注册（Router/Worker 真实工具、`submit_request`、`orchestrator_read`）+ **第一阶段其余常规钩子（`before_prompt`、`on_session_created`、`after_tool_call`、`after_turn`、`on_session_closed` 及专用只读内部订阅）** | 在 `session.create`、`message.send`、绑定、工具执行与渠道交付窗口注入故障，无静默丢单或未核验重复写入；钩子超时/过载不阻塞主执行链且不污染缓存 |
| **S2：任务中心与扩展包闭环**<br>*(对接第二阶段)* | 完整 Harness Package 闭环与统一人工控制台 | 落地完整 Harness Package 机制与 `L1View` 协议；Host 薄 Harness Adapter 透传 Orchestrator 权威 `revision / generation`；**按 Memory/长会话需求落地第二批钩子（`before_compact`、`after_compact`、`before_model_request` Prepare 侧）**；TUI L1 `HarnessSheet` / `HarnessDetail`（Ticket 列表、待介入项、详情、跨 Session 跳转）；原子“查看 / 暂停 / 接管 / 恢复”；收窄 TUI Host 级全量 `Output` 订阅 | 用户无需记住 Session ID 即可追踪和接管任务；新能力完全以扩展包/外置服务形态挂载；旧面板、迟到结果与重新派工不会误操作错误目标 |
| **S3：异步 ReAct 与持续自治**<br>*(对接第二/三阶段)* | 后台长任务不阻塞 + 双层巡检自治 + 存量能力外置迁移 | Host `BackgroundJob`（`start/status/read/stop` + 流式有界日志 + 完成唤醒）；可配置等待转后台策略；精细资源预算与人工预留；内部受限语义 Watchdog Agent；多渠道交付与投机执行；**推进第三阶段存量内置业务能力外置迁移** | 长命令不阻塞前台新消息；高输出命令内存有界；后台满载时人工控制与审批仍及时响应；外置迁移后 Host 独立性验证通过 |
| **S4：执行环境与云端解耦**<br>*(远期)* | 对应 DeepSeek 文章 §5 终极形态 | 轴 1 `WorkspaceBackend`（文件/Patch/Git/Job 统一抽象）、端侧 Daemon、可恢复 Session 存储抽象、分布式执行所有权租约与云端无状态 Loop | 支持云端调度与间歇在线的本地/沙箱执行环境解耦 |

---

## 7. 代办事项（Backlog / 非关键路径）

1. **TUI L2 原生扩展接口**：`TuiExtension` trait（自定义全屏 Ratatui 画布、高频终端键鼠工作流、自定义工具卡片 Renderer）；暂不设计 Rust 动态库 ABI。
2. **`minicore-web` 前端适配**：基于同一套 L1 协议原语实现浏览器侧通用容器，及后期可选 Web 专属组件（如 MCP Apps）。
3. **通用第三方插件生态与 MCP Client**：通用外部 MCP Client、外部进程 Harness 协议桥接、不可信第三方插件 WASM+WIT 沙箱分发。
4. **独立 Host CLI Harness 执行器**：面向命令行的 Harness 调用与结果渲染入口（如 `minicore-host harness run ...`）。
5. **轴 4 企业治理扩展（Phase H3 钩子）**：`before_model_request`（Gate 侧 DLP 阻断与独立预算 owner 熔断）、`after_tool_output`（流式输出 + Bash spill + 历史 + MCP 全出口 DLP 脱敏）、OpenTelemetry / SIEM 独立可恢复审计导出。
