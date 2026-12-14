> - **Source**: Explorer `host-arch` 原始调研报告（MiniCore Host 架构与扩展点调查）
> - **Recorded**: `2026-12-14` · **Status**: Verbatim archive (raw sub-agent output)

# MiniCore Host 架构与扩展点调查

**调查范围与证据**：依据 `/Users/zzq/Develops/minicore-host` 当前源码、清单和文档只读分析，未修改文件，未运行会产生构建或测试状态的命令。调查期间仓库状态发生了外部变化；末次核对的工作区干净，HEAD 为 `261573f`，以下结论对应该源码快照。

## 1. 仓库结构与依赖关系

- 工作区包含五个 Rust crate：`host-protocol` 定义协议和 DTO；`host-runtime` 提供无 Host owner 依赖的模型、工具和提示词原语；`host-provider` 提供 OpenAI 兼容适配；`host-core` 持有 Host、Agent、Session、存储和业务实现；`host` 提供客户端、传输与 CLI。依赖总体向下分层。当前版本为 `0.17.6`。（`Cargo.toml:1-27`，`docs/architecture.md:19-29,56-76`）
- **没有声明独立兄弟库 `minicore-runtime` / `minicore-agent` 依赖**：当前使用工作区内的 `minicore-host-runtime`，Agent owner 实现在 `host-core`。TUI、Web 是同级独立仓库。（`Cargo.toml:17-27`，`crates/host-core/Cargo.toml:12-19`，`AGENTS.md` 的 Cross-Repo Navigation）
- `docs/requirements.md` 是后端需求与缺陷清单，并非插件规范；其中 H14 已明确取消 Host 自动加载工作区 `AGENTS.md`，由 Agent 通过普通文件工具读取实际目标项目规则。（`docs/requirements.md:73-81`）

## 2. Host 架构与核心边界

### 所有权与执行

直接所有权树为 **`Host → AgentOwner → SessionController → Turn`**。Host 管连接、共享配置、资源、Agent 和关闭边界；Agent 管自身配置及 Session；Session 管输入队列、历史、Turn、压缩和持久化。单 Session 同时只有一个活动公共 Turn。owner 锁不得跨 I/O 或调用子 owner 持有。（`docs/architecture.md:32-54,81-100`，`crates/host-core/src/host.rs:34-50`）

从当前实现划分，协议、资源绑定、执行生命周期、权限、持久化和观察是可识别的基础边界；Team 编排、具体提示词、工具风险分类、AGY 适配、workspace/Git 查询和 usage 聚合属于更具体的内置业务能力。**这是依据代码职责作出的架构分类，并不表示项目承诺了稳定插件 ABI。**

### 对外接口与传输

- `HostClient::in_process`、`HostClient::stdio`、`HostClient::wss` 共用类型化客户端。普通业务调用通过同一 `Operation` 表：本地直接 `execute`，远端经 JSON-RPC 再由同一表调用 Host。`events.subscribe` 走专门的本地／RPC 订阅路径，底层仍使用 Host 观察机制。（`crates/host/src/client/connection.rs:46-99,159-179`，`crates/host/src/operations.rs:222-255`，`crates/host/src/client/subscription.rs:18-46`）
- 因此**业务操作大体同构，但全部客户端能力并非完全同构**：`host()`、operator 的 release/reclaim 是本地特有；`network_status()` 在 RPC 分支返回默认值。WS/WSS 服务使用相同 JSON-RPC 分发；现有类型化网络客户端入口是 WSS。（`crates/host/src/client/connection.rs:102-149`，`crates/host/src/wss.rs:220-276`）
- 方法名由强类型 `Method` 静态枚举和 `operations!` 表定义；未识别方法返回 JSON-RPC `-32601`。注册表不是运行时能力协商。主要方法覆盖 Agent/Session 生命周期、消息、Turn、历史与分支、compaction、workspace、tools、usage 和交互。（`crates/host-protocol/src/catalog.rs:29-109`，`crates/host/src/operations.rs:239-249,255-316`）
- 观察支持 Host、Agent、Session、Turn scope，以及 state、output、completion、message、interaction 类别。订阅先注册，再读取 owner 基线；远端以 `events.push` 和 `events.resync_required` 通知发送。（`crates/host-protocol/src/observation.rs:6-75`，`crates/host-core/src/host/observation.rs:25-38,104-113`，`crates/host/src/rpc/wire.rs:21-35`）

### 内置业务域现状

- **已实现**：Session/Turn、输入排队和 steer/follow-up、工具与审批、Agent 和 Team delegation、compaction、workspace/Git 查询、持久化、usage、provider/网络配置、凭据及连接认证。（`crates/host/src/operations.rs:255-316`，`docs/architecture.md:19-29`）
- Team 的 `agent` 工具固定提供 `create/send/inspect/wait/control`；成员是委派 Session，有自己的上下文和生命周期，scope 有并发容量与委派权限约束。（`crates/host-core/src/team/action.rs:5-25`，`crates/host-core/src/team/schema.rs:5-16`，`crates/host-core/src/config/host.rs:26-27,59-63`）
- Web Search 是支持该能力的 provider 托管功能及其观察事件，不是通用搜索插件注册表。（`crates/host-provider/src/responses/request.rs:236-239`，`crates/host-core/src/observation.rs:272-283`）
- 外部 Agent 已有 ACP/AGY 实现；协议 `AgentSource` 目前只有 `Native`、`Agy` 两个枚举值。（`crates/host-protocol/src/config/harness.rs:7-24,53-84`，`crates/host-core/src/acp/session_pool.rs:112-155`）
- 本次检索**未发现**独立 Skills 加载器、通用任务管理域或语义 Memory 服务。代码中的 `MemoryHistory` / `StorageMode::Memory` 表示内存型会话存储；`PromptProvider` 注释允许注入检索或 memory 内容，不等于现有生产资源装配实现了该服务。（`crates/host-core/src/backend.rs:75-106`，`crates/host-runtime/src/prompt.rs:59-67`）

## 3. 现有扩展机制与断点

### 提示词与运行时注入

1. 配置目录的 `host.json.prompts` 指向 `host`、`subagent`、`compaction`、`compaction_continuation` Markdown；Role 和 Agent 可分别使用 inline `instructions` 或文件。Host、Role、Agent 文件经严格解析，prompt 文件受配置目录路径约束。（`crates/host-core/src/config/directory.rs:33-45,177-218,225-267`）
2. native 请求由 `BoundPrompt` 依次构造 Host system、Role/Agent system、workspace 路径；选择 `agent` 工具时再加入 `<session_context>`，被委派者可加入 `<subagent_protocol>`，之后拼接投影后的历史。（`crates/host-core/src/runtime_resources/prompt.rs:82-104,118-145,197-250,313-341`，`crates/host-core/src/runtime_resources/harness.rs:109-131,159-191`）
3. `<current-team>` 由 Team 状态生成，`TeamTailRegistry` 作为 `ModelMessage::User` 按历史位置投影，**不写入持久化 Session 历史**；`<delegation-result>` 由 handoff 代码生成。（`crates/host-core/src/team/projection.rs:145-188`，`crates/host-core/src/runtime_resources/team_tail.rs:1-22,36-103`，`crates/host-core/src/team/handoff.rs:320-352`）
4. 提示词前缀会按 Session 固定；reload 后现有 Session 通常保留旧前缀，成功压缩后刷新，手动压缩得到 `Unchanged` 时也刷新。AGY 在支持时用 ACP `systemPrompt.append`；不支持时，回退仅将 Session context 放进 MCP `agent` 工具描述。（`docs/guide.md:356-385`，`crates/host-core/src/session/compactor/commit.rs:382-392`）

**可复用接口与断点**：`PromptProvider::prepare` 是每次模型请求的公开投影接口，`ResourceResolver` 可提供自定义 provider；生产 `BoundPrompt` 目前是固定装配，没有面向多个插件的 prompt 贡献、排序或动态发现注册表。（`crates/host-runtime/src/prompt.rs:26-67`，`crates/host-core/src/resources.rs:134-148`）

### 工具、MCP 与审批

- `Tool` 有 `spec()` / `execute()`；`ToolSetBuilder` 可在 Rust 侧注册实现并检查重复名称和声明一致性。`ResourceResolver` 可为 Turn 绑定自定义 `ExecutionConfig`、工具集和 `PromptProvider`，是**嵌入应用级的替换／组装接缝**。（`crates/host-runtime/src/tools/tool.rs:287-294`，`crates/host-runtime/src/tools/set.rs:99-148`，`crates/host-core/src/resources.rs:134-148,238-241`）
- 现成生产 `HostResourceBuilder::builtins` 只接受静态已知工具；`ProductionResources::bind_tools` 选择 `agent` 和本地 `read/write/edit/apply_patch/bash`。仅在 `host.json` 增加未知工具名不能注册实现。（`crates/host-core/src/runtime_resources/builder.rs:24-33,60-69,143-152`，`crates/host-core/src/runtime_resources/resolver.rs:54-103`）
- native 工具批处理在执行前走 `ToolPolicy`，可请求一次性审批；生产策略按工具与路径分类，未知工具按可能修改处理。（`crates/host-runtime/src/tools/batch.rs:88-125,200-218`，`crates/host-core/src/runtime_resources/approval.rs:42-125,145-166`）
- **MCP 方向需要特别区分**：当前实现是 Host 在 loopback 向外部 ACP/AGY 暴露已绑定的 MiniCore ToolSet，限定 tenant 和活动 Turn；检索未发现通用的“连接任意外部 MCP Server 并导入其工具”生产配置或客户端注册机制。（`crates/host-core/src/acp/mcp/mod.rs:1-3,32-43,142-155`，`crates/host-core/src/acp/session_pool.rs:123-155`）
- AGY 的 MCP 调用代码直接执行绑定工具；审批通过 ACP `session/request_permission` 处理，不能简单认为它复用了 native `run_tool_batch → ToolPolicy` 路径。插件设计需要分别核实两条路径的权限保证；本次未做端到端运行验证。（`crates/host-core/src/acp/mcp/tools.rs:377-399`，`crates/host-core/src/acp/permissions.rs:154-217`）

### Agent 定义与持久化

- `agents/*.json` 声明 `key/name/source/harness/role/instructions/session_defaults`，Role 来自 `roles/*.json`；启动和显式 reload 按 key 创建或更新配置管理的 Agent。文件配置 Agent 创建为 persistent。（`crates/host-core/src/config/directory.rs:177-218,299-375`，`crates/host-core/src/host/configuration_directory.rs:130-145,210-264`，`crates/host-core/src/host/create.rs:25-39`）
- `agent.create` RPC 也可动态创建带完整 `AgentConfig` 的 Agent，选择 memory 或 persistent；这与模型侧 `agent(create)` **选择现有 Agent 并创建委派 Session** 是不同层次。（`crates/host-protocol/src/message.rs:366-390`，`crates/host-core/src/team/history.rs:77-103,105-137`）
- 配置目录与数据目录分离：前者的 `host.json` 管共享配置；后者以 `host.json`、`agents/<id>.json`、`sessions/<id>/session.json`、`history.jsonl` 和 `usage/index.json` 存储。当前使用 JSON/JSONL，未发现 SQLite 依赖。文件管理的 Agent 保存 key 和 fingerprint；动态 Agent 可保存 inline config。（`docs/guide.md:22-42,402-410`，`crates/host-core/src/storage/records.rs:141-158,195-210`）

### 生命周期、状态与自定义 RPC/Event 的限制

- 当前存在**专用接缝**：`ToolPolicy` 的执行前决策、`ToolBatchHost::observe` 的工具开始／结束观察、`PromptProvider`、`ResourceResolver`、外部 `HarnessRunner/HarnessTurnSink`，以及 `PreparedTurnBinding::register_tool_cleanup`。Team 另有内部 child-settlement、root-close、idle 回调。（`crates/host-runtime/src/tools/batch.rs:48-70`，`crates/host-core/src/resources.rs:45-125`，`crates/host-core/src/turn_binding.rs:73-89,262-282`）
- **未发现通用插件生命周期 hook/interceptor 注册体系**，覆盖 Session 创建／切换／压缩、Turn 前后和工具前后并支持多个插件组合。现有观察事件是事实通知；工具 cleanup 是资源释放屏障，职责均较专用。
- Host/Agent/Session 持久记录及配置大量使用 `deny_unknown_fields`，没有插件命名空间或通用 KV API；直接往 Session 目录放自定义文件还会使 `delete_closed` 返回目录非空。公开的 `HistoryBackend` 负责会话历史，其存在本身不提供插件状态存储服务。（`crates/host-core/src/storage/records.rs:195-205,223-249`，`crates/host-core/src/storage/objects.rs:396-413`，`crates/host-core/src/backend.rs:36-56`）
- `Method`、`StateEvent`、`ActivityEvent`、通知方法和订阅 scope/category 均为封闭枚举；`ObservationHub::publish` 也是 crate 内部方法。虽然个别既有字段使用 JSON `Value`，目前没有对外暴露通用插件 RPC 注册、自定义 Event 类型或任意广播 payload 的路径。新增端到端能力会涉及协议、Host 分发及客户端解码。（`crates/host-protocol/src/catalog.rs:29-49`，`crates/host-core/src/observation.rs:159-192,249-328,390-406,444-456`，`crates/host/src/rpc/wire.rs:21-35`）
