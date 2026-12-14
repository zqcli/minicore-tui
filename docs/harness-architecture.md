# MiniCore Harness 扩展架构设计与 Super-agent 演进研究总报告

> - **Purpose**: 独立记录 MiniCore 的 Harness 扩展架构、四轴微内核模型、三大复杂场景压力测试、DeepSeek Super-agent 系统深度对标与联合审查收敛结论（不计入 `SPEC.md`）。
> - **Baseline**: `minicore-host 0.17.6 (261573f)` · `minicore-tui 0.17.7 (e2ec64a / 源码审查基线 b2b2ecd)` · **Updated**: `2026-12-14`
> - **Status**: 架构研究与多轮独立审查收敛定稿

---

## 0. 原始研究文档与独立审查归档索引

本次研究的所有原始代码审计、行业对标、DeepSeek 文章调研以及独立 Reviewer 两轮原稿均完整保存在 [docs/harness-research/](harness-research/) 目录下：

| 文档 | 内容说明 | 来源角色 |
|---|---|---|
| [01-host-architecture-audit.md](harness-research/01-host-architecture-audit.md) | `minicore-host` 仓库分层、所有权树、传输协议、内置业务域与扩展断点源码审计 | Explorer (`host-arch`) |
| [02-tui-web-architecture-audit.md](harness-research/02-tui-web-architecture-audit.md) | `minicore-tui` 状态机、封闭 UI 扩展面与 `minicore-web` 多前端约束源码审计 | Explorer (`tui-web-arch`) |
| [03-industry-benchmark.md](harness-research/03-industry-benchmark.md) | Claude Code、Pi、OpenCode、Codex、Zed 及 MCP/A2UI/AG-UI/VS Code 行业对标 | Explorer (`industry-bench`) |
| [04-deepseek-super-agent-research.md](harness-research/04-deepseek-super-agent-research.md) | DeepSeek《Super-agent 设计探索：迈向更自主的 Agent 系统》与官方公开原型调研 | Explorer (`deepseek-explorer`) |
| [05-review-harness-v2-v3.md](harness-research/05-review-harness-v2-v3.md) | Harness 扩展机制 v2 独立源码审查与 v3 精简收敛复核（两轮原稿） | Reviewer (`arch-reviewer`) |
| [06-review-super-agent-fit.md](harness-research/06-review-super-agent-fit.md) | MiniCore 承接 DeepSeek Super-agent 深度审查与最小可靠交付/主线重排收敛（两轮原稿） | Reviewer (`superagent-reviewer`) |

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
├── harness.toml         # 身份、版本、启用状态、能力声明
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
        A2["轴 2: Workflow Harness<br/>Prompts / Skills / Commands / 受信任领域工具 / L1 视图投影"]
        A4["轴 4: Governance & Telemetry<br/>统一 ToolPolicy / 委派权限收敛 / DLP / Audit Sink"]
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
| **Router / Worker 双层架构** | 外置 Orchestrator 管理 Router 与独立 Worker Root Session | **不必重构 Team**：每个 Worker 是独立 root Session，天然拥有独立 Team（最多 12 个 Subagent）且对 Router 透明 |
| **Trigger、两级过滤与 Thread 订阅直通** | Orchestrator 执行 Fast Path 与订阅扇出；Slow Path 投递 Router | **不必改 User `follow_up` 队列**：Orchestrator 在 SQLite 事务冻结 `batch_id` 并以单条结构化消息投递 Router Turn |
| **领域事务、Effects、Outbox 与崩溃恢复** | Orchestrator SQLite 管业务事务 + Host 补 3 项最小执行事实原语 | 解决 `accepted` 仅驻内存、`OperationId` 非幂等、执行前无持久化屏障及 `last_outcome` 掩盖中途崩溃 4 大真实缺口 |
| **Inline & Spill + Chain of Recall** | Harness（轴 2）提供受信任领域工具 `orchestrator_read` 与提示词 | 需先补齐 Host 受信任领域工具注册路径（当前 `builder.rs` 静态封闭），且召回权限与投递权限独立校验 |
| **异步 ReAct（如 5s 转后台 + 完成唤醒）** | Host 补跨 Turn `BackgroundJob`（复用 `deliver_handoff_local` + `wake_owned`） | 5 秒为策略参数而非内核硬编码；同步修复 `local_tools/command.rs` 全量内存缓冲 `Vec<u8>`，改为流式有界日志 |
| **Policy (`off/observe/auto`) + 硬 Mandate** | Orchestrator 管业务 Policy + Host 轴 4 强制执行硬能力边界 | 拆开硬权限边界与交互审批；修复 `team/history.rs` `build_create_patch()` 子委派提权漏洞；近期未隔离前禁止无人值守通用 Shell 与未统一审批的 AGY MCP |
| **面向人的跨 Session 任务中心** | TUI 新增 **Attached 常驻接入模式** + L1 动态 Ticket 列表/详情 | TUI 退出不再关停常驻 Host；明确区分“查看 Worker”与带代次校验的“接管 Worker”；收窄 Host 级全量 `Output` 订阅 |
| **计算/状态/执行分离 & 外部 Watchdog** | 近期单机常驻 + `git worktree` + 双层 Watchdog；远期 `WorkspaceBackend` | Watchdog 拆分为 **外部进程健康监督（拉起/告警） + 内部受限语义进展审查 Session** |

### 5.2 Host 最小可靠交付与崩溃对账原语（不把 Host 变成消息队列）
**Host 只提供可核验的执行事实，Orchestrator 负责可靠交付、重试、恢复和业务去重**：
1. **创建身份锚点**：Service Principal 创建持久 Session 时携带 `dispatch_id` 并持久化，原子防重创建并支持丢回执找回；创建与投递分两步，不依赖 `initial_message`。
2. **输入交付 ID + 执行前持久化屏障**：要求可靠交付的服务输入携带独立交付 ID，在任何可能产生不可重复副作用的执行前确认交付身份已落盘，同一 Session 内原子防重复受理（覆盖 Native、External Agent 与轮中服务输入）。
3. **正交执行事实查询**：联合队列、活跃 Turn、持久历史与 `TurnFinished` 暴露正交事实（是否排队/绑定/已持久/活跃执行/持久终态/Host incarnation/历史完整性），由 Orchestrator 判定 `pending / running / interrupted / settled / unknown`，无法确证时绝不自动重投。

### 5.3 必须严守的 12 条架构不变式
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

## 6. 重排后的分阶段落地路线（以 Super-agent 闭环牵引）

保留四轴架构，将建设顺序调整为以 Super-agent 真实闭环驱动，通用 Harness 能力直接从 S1/S2 的真实需求中提炼（静态模板目录、通用 Hook、第三方动态插件与全面 `External Agent` SPI 正名可并行推进，不阻塞主干）：

| 阶段 | 主线目标 | 核心交付（Host / TUI / Orchestrator / Harness） | 硬退出门槛 |
|---|---|---|---|
| **S0：常驻服务与权限边界** | 人工控制台与自动化执行安全共存 | **Host**：`Service Principal`、可信自动化来源、作用域读写隔离、硬 Mandate + 委派权限收敛、Headless 策略、连接级 `capabilities.interactions`、未统一授权前禁止自动化进 AGY MCP；**TUI**：`Attached` 模式（断开不关 Host）、修复 `can_operate()`、处理 `host_incarnation` 切换；明确无人值守最低工具隔离 | TUI 随时接入/退出不中断后台；服务主体无法冒充人工或越权读其他会话；`observe` 与委派均无法越权写入 |
| **S1：最小可靠 Orchestrator** | 1 个外部事件 → 可恢复独立任务闭环 | **Orchestrator**：SQLite 单一写入路径、1 个 Source/Channel、Fast Path、Router 批次决策、独立 Worker Root Session、`git worktree`、Effects/Outbox、基础并发预算与外部进程健康监督；**Host**：3 项最小可靠交付事实原语 + 受信任领域工具注册（首批即 Router/Worker 真实工具与 `orchestrator_read`）与统一授权 | 在 `session.create`、`message.send`、绑定、工具执行与渠道交付窗口注入故障，无静默丢单或未核验重复写入 |
| **S2：任务中心与人工接管** | 底层 Session 退居幕后，统一人工控制台 | Host 薄 Harness Adapter 透传 Orchestrator 权威 `revision / generation`；TUI L1 `HarnessSheet` / `HarnessDetail`（Ticket 列表、待介入项、详情、跨 Session 跳转）；原子“查看 / 暂停 / 接管 / 恢复”；收窄 TUI Host 级全量 `Output` 订阅 | 用户无需记住 Session ID 即可追踪和接管任务；旧面板、迟到结果与重新派工不会误操作错误目标 |
| **S3：异步 ReAct 与持续自治** | 后台长任务不阻塞 + 双层巡检自治 | Host `BackgroundJob`（`start/status/read/stop` + 流式有界日志 + 完成唤醒）；可配置等待转后台策略；精细资源预算与人工预留；内部受限语义 Watchdog Agent；多渠道交付与投机执行 | 长命令不阻塞前台新消息；高输出命令内存有界；后台满载时人工控制与审批仍及时响应 |
| **S4：执行环境与云端解耦** | 对应 DeepSeek 文章 §5 终极形态 | 轴 1 `WorkspaceBackend`（文件/Patch/Git/Job 统一抽象）、端侧 Daemon、可恢复 Session 存储抽象、分布式执行所有权租约与云端无状态 Loop | 支持云端调度与间歇在线的本地/沙箱执行环境解耦 |

---

## 7. 代办事项（Backlog / 非关键路径）

1. **TUI L2 原生扩展接口**：`TuiExtension` trait（自定义全屏 Ratatui 画布、高频终端键鼠工作流、自定义工具卡片 Renderer）；暂不设计 Rust 动态库 ABI。
2. **`minicore-web` 前端适配**：基于同一套 L1 协议原语实现浏览器侧通用容器，及后期可选 Web 专属组件（如 MCP Apps）。
3. **通用第三方插件生态与 MCP Client**：通用外部 MCP Client、外部进程 Harness 协议桥接、不可信第三方插件 WASM+WIT 沙箱分发。
4. **独立 Host CLI Harness 执行器**：面向命令行的 Harness 调用与结果渲染入口（如 `minicore-host harness run ...`）。
5. **轴 4 企业治理扩展**：DLP 脱敏拦截、OpenTelemetry / SIEM 全量审计导出。
