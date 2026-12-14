> - **Source**: Explorer `tui-web-arch` 原始调研报告（MiniCore TUI & Web 架构与扩展瓶颈）
> - **Recorded**: `2026-12-14` · **Status**: Verbatim archive (raw sub-agent output)

# 只读调查报告

**范围与证据口径：**以下基于两个仓库的当前工作树代码和文档静态核查，未修改文件、未运行测试。两个工作树均有既存未提交改动；TUI 的 `Cargo.toml` 当前也处于修改状态。文中 `minicore-tui/`、`minicore-web/` 均指 `/Users/zzq/Develops/` 下的同级目录。

## 1. TUI 与 Host 的耦合方式

### 启动、访问和远程暴露

- TUI 将 Host 链接进当前进程。当前工作树中，`minicore-tui/Cargo.toml:16-19` 将 `minicore-host`、`-core`、`-protocol`、`-runtime` 固定到同一 Git revision `d980a025…`、版本 `0.17.5`；TUI 包版本为 `0.17.6`。
- `src/host.rs:28-77` 的 `Hosted::open` 使用 `HostResourceBuilder::builtins()`、`Host::open_directory_configured` 创建 Host，再通过 `HostClient::in_process(Arc<Host>)` 建立客户端。`Hosted` 同时持有 `HostProcessControl`，直接处理 Host 生命周期和关闭。
- TUI 业务代码使用强类型 `HostClient` / `SessionClient`，没有单独的前端协议数据模型或传输适配层，见 `docs/architecture.md:7-14`。`/remote` 还可通过 `src/host/remote.rs:109-214` 在同一个嵌入 Host 上启用 `serve_ws` / `serve_wss`；该代码也直接访问 `Host` 的网络访问覆盖和状态订阅。

### 已消费的调用与事件

下表列的是代码中直接调用的 **Rust SDK 方法名**；它们对应 Host 能力，不能一概当作同名线协议方法。

| 能力 | 主要调用及证据 |
|---|---|
| Host 目录和配置 | `agents`、`config`、`select_network`、`reload`；`src/app/tasks/catalog.rs:13-55`、`src/app/actions/host.rs` |
| Agent 与 Session 管理 | `create_agent`、`agent`、`start_agent`、`stop_agent`、`delete_agent`、`set_default_session`、`create_session`；`src/app/tasks/catalog.rs`、`src/app/actions/agent.rs` |
| Session 读取与控制 | `info`、`state`、`inputs`、`context`、`update`、`send`、`remove_input`、`pause`、`resume`、`load`、`unload`、`close`、`cancel_turn`、`compact`、`cancel_compact`、`answer_interaction`；`src/app/tasks/session.rs`、`src/app/tasks/io.rs:39-48`、`src/app/actions/{session,input}.rs`、`src/app/unconfirmed.rs:181` |
| 历史、输出和工作区 | `history` 的不透明游标分页、`turn_result`、`toolcall`、`turn_output`、`tool_output`、`workspace_status`、`workspace_list`、`workspace_roots`、`workspace_mkdir`；`src/history.rs:32-63`、`src/app/tasks/session.rs:308-430`、`src/app/workspace/browse.rs` |
| 分支与用量 | `tree`、`tree_select`、`fork_session`、`usage_query`、`usage_quota`；`src/app/tree/load.rs`、`src/app/usage/query.rs:420-465` |

Host 级和 Session 级订阅均请求 `State`、`Output`、`Completion`、`Message`、`Interaction` 五类事件；Session 打开时先订阅，使用 initial state，再并发读取 info、history、inputs 和 context。见 `src/app/tasks/catalog.rs:175-197`、`src/app/tasks/session.rs:11-43,53-73,108-133`。

具体分派包括 `StateEvent::{Host, Session, Turn, Toolcall}`，以及 `ActivityEvent` 的 `MessageAccepted`、`MessageBound`、`ModelOutput`、`WebSearch`、`ModelFinished`、`ToolStarted`、`ToolOutput`、`ToolFinished`、`TurnFinished`、`SessionClosed`、`InteractionRequested/Resolved`；见 `src/app/control/events.rs:11-192`。`ObservationNotification::ResyncRequired` 会结束当前观察并走恢复路径，见 `src/app/tasks/session.rs:158-202` 和 `docs/architecture.md:163-177`。

### 强类型耦合与扩展含义

- `App.host` 直接持有 `HostClient`；`Session` 直接持有 `SessionClient`、`SessionInfo`、`SessionSnapshot`、`InputList` 等 Host 类型。`Msg` 和 `SessionOp` 也直接携带 `ObservationEvent`、`StateEvent`、`UsageQueryResult` 等类型。见 `src/app/state.rs:104-105`、`src/app/session/mod.rs:6-35`、`src/app/msg.rs:5-100`、`src/app/tasks/mod.rs:58-105`。
- Harness 已有**专门的消费逻辑**：`active_agent_source` / `selectable_models_for` 根据 `AgentSource` 和 provider API 过滤模型；有外部 Harness Agent 时，Usage 页面额外查询并绘制 quota。见 `src/app/draft.rs:13-61`、`src/app/usage/query.rs:442-480`、`src/ui/views/usage/overall.rs:140-220`。
- **推断：**新增 Host 事件或结构化 UI 能力若需要 TUI 特殊呈现，通常需同步修改 TUI 的类型消费、状态投影及绘制路径，并与固定 Host revision 协调；单独添加 Host 实现不会自动生成 TUI 交互。

## 2. TUI 内部 UI／交互扩展面

### 状态、消息与副作用边界

- `src/app/mod.rs:63-77` 的 `App` 有 13 个领域字段：`host`、`resident`、`catalog`、`nav`、`composer`、`dock`、`view`、`hits`、`feedback`、`overlay`、`sidebar`、`usage_cache`、`agent_cards`。`Msg`、`Action` 都是封闭 Rust enum，分别由 `App::on_msg`、`App::on_action` 分派，见 `src/app/msg.rs:16-100,118-136`、`src/app/actions/mod.rs:20-88`。
- 主循环将终端输入送入 `on_key` / `on_mouse`，将异步结果送入 `on_msg`，再安排帧；见 `src/main.rs:220-260,319`。这具有 Elm/TEA 式单向状态更新特征，但**当前 reducer 并非严格纯函数**：action 和消息处理可启动任务或调用其他有副作用的路径；异步任务通过有界消息通道回流，见 `src/app/tasks/mod.rs:27-48,152-168`。
- `ui::draw` 的工程约束是零 Host 调用、零 I/O（`docs/architecture.md:43-47`）。它接收 `&mut App`，实际会重置/记录 hit areas、更新布局缓存及部分视图状态，不能将其描述为严格数学意义上的无状态纯函数；见 `src/ui/mod.rs:1-4,35-40,73-80`。UI 插件若有异步工作，需要在绘制外完成，并把结果并入状态后触发重绘。

### 当前固定的扩展入口

| 界面/交互面 | 当前实现与瓶颈 |
|---|---|
| **Slash 命令与 composer** | `src/app/commands.rs:19-215` 用静态 `COMMANDS`，`execute` 用 match 映射到 `Action` / `Panel`；`src/app/keys/composer.rs:253-322` 负责提交和分派。`commands/*.md` 模板可动态提供**提示词展开**，但不提供任意 UI 操作逻辑，见 `src/app/templates.rs:1-2,48-75`。 |
| **侧边栏** | `Sidebar` 只有 `Sessions`、`Tasks` 两个 variant；渲染和输入分别显式分派。见 `src/app/overlay/sidebar.rs:211-218`、`src/ui/views/mod.rs:224-236`、`src/app/keys/mod.rs:64-85`。新增独立侧栏需要接入状态、键鼠和渲染。 |
| **Sheet / Overlay / 全屏视图** | `Overlay` 封闭列举确认、Agents、Models、Network、Reasoning、Workspace、Find、Inbox、Diff、Usage 等；`Overlay::is_view` 与 `ui::views::draw_with_reserve` 再做显式分派。见 `src/app/overlay/mod.rs:32-108,115-127`、`src/ui/views/mod.rs:112-120,190-239`。`ui::panel::Sheet` 是可复用的**本地 Rust 组件**，有 title、footer、columns、rows、selection 等字段，但当前不是协议级插件注册接口，见 `src/ui/panel/sheet.rs:12-41`。 |
| **快捷键和鼠标** | `App::on_key` 明确设定全局快捷键及 overlay → sidebar → approval → composer 的焦点路由；鼠标路径也按 Usage、Sheet、Sidebar 等硬编码分派。见 `src/app/keys/mod.rs:41-85`、`src/app/mouse/mod.rs:14-18,52-56,123-137`。插件需要与这些焦点、快捷键和 hit area 规则协调。 |
| **Transcript 专用块** | `Block` 是封闭 enum，包含 `User`、`AgentMessage`、`Assistant`、`Tool`、`WebSearch`、`TurnEnd`、`Summary`、`Compaction` 等；`ui::blocks::render_block` 显式匹配。`AgentCard` 实际挂在 `ToolCall.agent_card` 上，不是独立 `Block` variant。见 `src/transcript/block.rs:31-82`、`src/transcript/tool_call/mod.rs:52-61`、`src/ui/blocks/mod.rs:91-104,176-183`。 |
| **工具显示** | 普通工具有通用参数和输出显示，同时存在 `agent`、`edit`、`bash` 等按名称的专门分支，见 `src/transcript/tool_call/parse.rs:15-45`、`src/ui/blocks/tool/mod.rs:41-56,78-109`。因此新工具可以使用通用显示，但专属交互/卡片当前需要新代码。 |
| **状态栏与 widget** | Footer 手工拼装 workspace、model/reasoning、web、approval、paused、remote、用量等，并处理宽度与折叠优先级；见 `src/ui/status/footer.rs:15-18,48-89,118-133`。未见动态 widget 注册路径。 |
| **确认、表单和选择** | `Overlay::Confirm` 保存具体 `Action`；Host interaction 当前按 `Approval` 映射 Allow/Deny，`Session::PendingInteraction::options` 固定为 `Allow once` / `Deny`；见 `src/app/overlay/mod.rs:33-42`、`src/app/actions/input.rs:211-258`、`src/app/session/mod.rs:83-108`。现有 Sheets 支持多个专门的 picker，但没有发现通用 Harness 表单动作协议。 |

**推断：**要挂接 Harness UI，至少需要明确状态归属、事件/动作分派、焦点与键鼠冲突、可组合的渲染输出，以及异步结果回流；只增加一个绘制回调不足以覆盖当前这些交互生命周期。原有 Session/Host 身份、revision 和原始操作目标保护也需要延续，见 `docs/architecture.md:111-144`。这次检索未发现通用 TUI 插件 UI 注册机制；结论限定于所检查的源码与文档。

## 3. 多前端（minicore-web）一致性约束

### Web 真实通信和 UI 形态

- Web 是独立部署的静态客户端，通过经认证的原生 WS/WSS JSON-RPC 连接独立 Host，或连接 TUI `/remote` 暴露的同一个 Host；可选同源中继。所有权边界见 `minicore-web/SPEC.md:10-30`、`PROJECT.md:14-30`。
- `web/host.js:63-158` 的 `HostConnection` 发送 `initialize`、JSON-RPC 请求和 `events.subscribe`，接收 `events.push` / `events.resync_required`；安装 baseline 后才处理订阅建立期间提前到达的事件。`web/host-app.js:417-433` 按 Session 订阅并读取 `session.get`、`session.history.read`；`web/host-state.js:145-190` 按事件 kind 投影 turn、tool、output 和 web-search 状态。
- Web 是响应式浏览器 UI：React 管连接、Session sidebar、header；增量 transcript、动作和网络生命周期在组件 render 外管理，见 `web/src/main.tsx:1-20`、`PROJECT.md:14-24`。Workbench 提供 Diff、Tasks、Tree、Context；dialog/sheet 在桌面与移动端布局不同，见 `docs/ui-spec.md:81-115`。
- Web 本身也有静态 `BUILTINS` 命令表与 `parseSlash`；它的公开提示词模板来自 Web 部署配置 `config.templates`，与 TUI 本地 `commands/*.md` 是两个数据来源。见 `web/core.js:712-760`、`web/host.js:45-59`、`web/host-app.js:82-85,501-504`。

### 对 Harness 扩展的影响

- **只在 TUI 写 Rust UI 及操作逻辑：**功能只在该 TUI 进程可见；Web 通过 WS 观察同一个 Host 也不会自动获得 TUI 的命令、Sheet、状态栏或动作实现。若操作产生了现有 Host 可观察事实，Web 只能按其已有投影显示这些事实。
- **通过 Host 协议提供共享的声明与动作：**TUI 和 Web 有机会消费同一事实与操作语义；仍需两端分别实现对应控件、焦点/键鼠/触屏、授权、错误和恢复处理。协议数据本身不会自动变成可用 UI。现有 Web 要求保留原始 Host/Session/Turn 等身份、`can_operate`、未知投递状态，重连只恢复观察、不自动重放业务写入，见 `minicore-web/SPEC.md:31-40`。
- **版本约束：**当前 TUI 工作树固定 Host `0.17.5` / `d980a025…`；Web `SPEC.md:3-7` 标明的契约基线是 Host `0.17.2` / `f1cd0b7…`，且 Web 与独立 Host 可分别部署。跨端 Harness 能力需要显式考虑实际连接的 Host 版本、能力发现与不支持时的呈现；本次未验证这些不同版本之间的兼容性。
