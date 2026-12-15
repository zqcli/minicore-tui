# MiniCore Extension 架构重构最终开发计划（WP-0 ~ WP-8）

> - **Purpose**: 记录经三轮 “Grill Me” 源码级对抗审查并获 Reviewer 签字放行（Conditional GO）的 MiniCore Extension 架构重构具体开发与验收计划，覆盖 `minicore-host` 与 `minicore-tui` 一次性重构零回归交付。
> - **Baseline**: `minicore-host 0.17.10 (dev@6c6d867 + Hooks WIP 4d5ddac)` · `minicore-tui 0.17.10 (dev@dfb8ca4)` · **Updated**: `2026-12-16`
> - **Status**: 终审放行（纳入 Round 3 全部硬条款与反过度工程化裁定），进入 `feat/extension-architecture` 开发实施
> - **Navigation**: [← 返回总纲文档](../harness-architecture.md) · [三轮开发计划 Grill Me 原始记录 →](12-grill-me-dev-plan-3rounds.md) · [扩展插件体系设计报告 →](07-extension-plugin-architecture-report.md)

---

## 1. 锁定迁移边界与反过度工程化原则

### 1.1 明确边界
| 类别 | 模块范围 | 决策 |
|---|---|---|
| **保留内置（不迁移）** | `local_tools`（`read/write/edit/apply_patch/bash`）、`team`（`agent` 工具）、`host-provider`（`responses`/`chat` 与托管 `web_search`）、5 份内置提示词原文与脚手架默认示例模板（`config/prompts.rs`、`config/scaffold.rs`） | 原地保留，设独立回归矩阵验证行为等价 |
| **物理迁出（扩展化）** | 通用 ACP 协议/会话池/MCP 桥 → **`crates/ext-acp`**；AGY 启动/Profile/权限/压缩/投影/Quota → **`crates/ext-agy`** | 独立 workspace crate；`crates/host` 提供共享生产装配根 `default_host_builder()`（`default = ["ext-acp", "ext-agy"]`），Host CLI 与 TUI 共用 |
| **扩展底座建设** | Phase 1b Hooks 合流与契约补齐、`ExtensionRegistry`、`ExternalAgentDriver`、`ToolProvider`、`QuotaProvider`、`TurnExtensionBridge`、`ExternalTurnCoordinator`、`ShutdownTracker`、`host.extensions` 只读能力 RPC | 全部接口由真实生产消费者驱动；`ToolProvider` 配独立非 External Agent 测试扩展双路径自证 |

### 1.2 反过度工程化与工程红线（遵循两仓 `docs/rules.md`）
1. **禁止过度编程**：不为了低概率边缘场景建设平行子系统。具体裁定：
   - **暂不建设独立的 `Host::open_storage_read_only()` 与新 CLI 恢复子命令**：文件管理 `host.json` / `agents/*.json` 声明未注册外部驱动时，正常启动明确报错并指出缺失驱动 ID；已持久化且磁盘保存完整配置的 **Inline Agent** 与 **既有持久 Session**（如 Agent 切回 Native 后遗留的旧 AGY Session）在正常启动下以真实磁盘配置进入只读降级态（历史/导出/用量/删除可用，执行/压缩/fork 明确报 `FaultKind::SessionResourceMissing` 3403）。
   - **ACP 权限处理避免双重弹窗且彻底删除脆弱 `McpToolCorrelator`**：严格拆分 `normalize_for_display()` 与 `classify_permission()`（绝不凭 `title`、`sanitize_tool_name` 或宽松参数强转 `{}` 做授权）。对 `ext-agy` 自建 `minicore` MCP Server 的精确结构化工具调用（`ServerName == "minicore"` + 精确命中当前 Turn `registered_mcp_tool_names`，或精确前缀 `mcp_minicore_<registered_tool>` 且无字段矛盾、非空 `call_id`、唯一 `allow_once` 选项），在 `ext-agy` 适配器侧放行到 Host MCP Server 并由 `TurnExtensionBridge` 执行唯一权威 `ToolPolicy + BeforeToolcallHook + 串行审批 + 执行`；任何模糊/矛盾/非精确匹配一律落入 `BuiltinToolsPolicy`（`Deny` 直接拒绝且 `ApprovalMode::Auto` 不可突破 `Deny`；`Allow + Ask` 显式询问）。
   - **最小化工具结构体**：`ExternalAgentConfig` 有序对象封装控制在 `<= 100` 行内；`ShutdownTracker` 保持轻量（`CancellationToken` + 受保护任务集合，不造重型任务调度框架）；直接复用 `ActiveTurn::claim_terminal`、`stop_turn_locked` 与 `ToolSet::register_arc_checked`。
2. **版本与数据兼容**：Rust crate 公共 API 升 **`0.18.0`**；既有 `0.17.10` JSON-RPC 线上 DTO（含 `deny_unknown_fields`、`ActivityEvent`）、`History v3`、`usage/index.json v6` 与配置 SHA-256 指纹保持兼容；禁用 `serde(alias)`。
3. **质量硬门禁**：Host 每 `.rs` 文件纯生产代码 `<= 600` LOC、禁止 `unsafe`、`await_holding_lock = "deny"`、Rust MSRV `1.90.0`、全量 `./scripts/check.sh`、四特性矩阵、`cargo metadata` 零反向边、`cargo tree` 生产特性图；TUI `ui::draw` 零 I/O、零空闲定时器、外部临时 patch 联调不提交 `[patch]`、fmt/clippy/tests/rustdoc/Windows cross-clippy。

---

## 2. 八项核心施工契约

1. **有效配置归一化**：`prepare_agent_config(AgentConfig) -> Result<AgentConfig, Fault>` 与 `prepare_session_config(SessionConfig) -> Result<SessionConfig, Fault>` 写回规范化完整有效配置（不持久化 `SessionOverrides`），保留只读 `validate_for_execution(&SessionConfig)` 给 Turn/Compaction。有序编码与语义相等分离，兼容 `strict_json.rs`。
2. **缺失驱动诚实边界**：Inline Agent 与既有持久 Session 使用磁盘真实配置进入只读降级态，执行/委派/新建 Session/压缩/fork 受理点均返回 `FaultKind::SessionResourceMissing`（3403）；文件管理配置缺失驱动时正常启动直接拒绝。
3. **Host 执行身份隔离**：Host 为每次真实 MCP 调用签发短 ASCII ID `hc_<turn_seq>` 绑定策略/Hook/串行审批/输出租约（去 `!is_native()` 放宽）/委派/权威 `ToolResult`；远端观察走独立 `po_<obs_seq>` 映射，禁止写入或覆盖 `hc_*`。
4. **MCP 跨 Turn 线性化**：`McpServer` 持单调 `admission_seq`（防溢出）：`accept()` 分配 `conn_seq`，Turn 挂载在 tenant 发布临界区内分配 `admitted_after_seq` 并发布绑定；读头认证后按序号捕获候选绑定，读完 body 后仅 `tools/call` 要求已捕获绑定（严禁读完 body 后重查最新 `active_turn` 回退），无 Turn 时放行 `initialize`/`tools/list` 等 discovery；ACP permission 在 `transport.rs` 收帧同步捕获 `TurnPermissionBinding`；T1 异常即驱逐脏进程。
5. **单一历史协调者与复用 `claim_terminal`**：`ExternalTurnCoordinator` 串行协调文本/观察与 Bridge 工具调用，保 `Assistant(ToolCall)` 先于 `ToolResult`；`append.rs` 拆为只读 `validate_batch` + 原子 `apply_validated_batch`；`try_complete_turn()` 锁外 flush 后进 Session 锁复用 `stop_turn_locked`、user-only steering（`SPEC.md:545`）与 `active.claim_terminal(TurnOutcome::Completed, None)`，驱动返回先查 `active.claimed_outcome()`。
6. **远端绑定与压缩 5 步安全序**：`SessionController` 独占权威 `external_session`（删除池内旧 ID 覆盖）；驱动通过 `classify_config_change` 独立区分启动指纹与远端身份兼容（普通运行 env 变更保留远端会话满足 `docs/guide.md:211–212`，账号/profile/凭据目录/产品实现变更走 `InvalidateRemote`）；远端压缩按“① 同步受理并捕获旧 context → ② 异步准备 → ③ 确认写盘 `external_context = None`（失败不发 `/compact`）→ ④ 发送 `/compact` 用捕获旧 context 算 before/after → ⑤ 提交历史与本次有效新 usage”执行。
7. **关闭跟踪与 `draining` 协作受理**：`close_session` 同步登记、锁外且资格校验后调用（覆及 `retirement.rs`）；`stdin` 写受 timeout + `force_cancel` 打断并可经 OS 进程组/Job Object 强杀；`host/shutdown.rs` 锁外 clone `Arc` 执行并在失败时保留 owner 与 `shutdown_fault`；`draining` 下新委派与 `ContinueMember` 走 `accept_business` 拒绝，活动父↔子必要回复经目标 Session 已提交的 `task_message_id` 复核后走受控 `accept_execution`。
8. **Hooks 内部观察与单次执行两段预算**：`SessionCreated` 与 `ToolcallDecided` 走 Host 内部观察管线不改线上 `ActivityEvent`；注册期拒重复 `(stage, priority, extension_id, hook_id)`；每次准备按统一排序恰好执行一次，在结果片段上先扣 `required` 再按整段跳过分配 `optional`，最终恢复统一排序拼接。

---

## 3. 分阶段施工表（WP-0 ~ WP-8）

| 阶段 | 仓库 | 交付内容 | 独立提交与门禁 |
|---|---|---|---|
| **WP-0** | Host | 黄金 `0.17.10` 配置/指纹/存储回归夹具 + 三基线用例清单核对 | `./scripts/check.sh` → commit |
| **WP-1** | Host | 从 `6c6d867..4d5ddac` 精确选择性合流 Hooks（内部观察管线、确定性排序、单次执行两段预算、`ToolId` 保留内置名） | `./scripts/check.sh` → commit |
| **WP-2A** | Host | 共享单次工具裁决原语、Turn 内串行审批队列、`HostCallId`/`PeerObserved` 隔离、`ExternalTurnCoordinator`、`classify_permission` 与 `normalize_for_display` 拆分、唯一裁决点发射 `ToolcallDecided` | `./scripts/check.sh` → commit |
| **WP-2B** | Host | `McpServer` `admission_seq` 线性化 + `transport.rs` 同步捕获、`try_complete_turn` + `append.rs` 整批原子化、`team` draining 精确受理、两阶段 `ShutdownTracker` + 挂死 `stdin` 强杀 + 可重入 `shutdown.rs`、跨 Turn usage 缓存修复 | `./scripts/check.sh` → commit |
| **WP-3A** | Host | `ExtensionRegistry` + `ExternalAgentDriver`（运行/压缩/同步 `close_session`/`shutdown`/`classify_config_change`），core 内 `AgyDriver` 首个真实注册；补 `retirement.rs` 外部关闭与 `close.rs` 顺序修复 | `./scripts/check.sh` → commit |
| **WP-3B** | Host | 开放 `ExternalAgentId`/`AgentSource`/`ProviderApi`/有序 `ExternalAgentConfig`、`normalize_config` 与全候选路径落盘消费、缺失驱动降级边界、远端绑定 `binding_epoch` 与压缩 5 步安全序 | 黄金指纹 + 不可降级基线 + `./scripts/check.sh` → commit |
| **WP-4** | Host | `ToolProvider` 全 5 段 + `QuotaProvider`（保留 `profile` 过滤、脱敏、锁外快照、`DriverQuotaTarget` 移出 protocol）+ `host.extensions` RPC（`control_catalog` 56→57）+ 独立 `Tool+Hook` 非 External Agent 双路径测试 | `./scripts/check.sh` → commit |
| **WP-5** | Host | 物理新建 `crates/ext-acp`（含无 AGY mock 适配器测试）与 `crates/ext-agy`，删除 `host-core/src/acp/`，`crates/host::default_host_builder()` 四特性矩阵，迁出 AGY 集成测试，零反向边与生产特性图守卫 | `./scripts/check.sh` + 4 特性矩阵 + `cargo metadata`/`cargo tree` → commit |
| **WP-6** | Host | 升版本 `0.18.0`、文档与 LOC `<= 600` 终审、保留内置回归矩阵、本机 release 构建 + `package-release.py` 打包验证 | 全门禁 + 打包验证 → commit |
| **WP-7** | TUI | 外部临时 patch 联调：`default_host_builder()`、`host.extensions` 接入、去 `ProviderApi::Agy`/`AgentSource::Agy` 硬编码、缺失驱动展示、快照/Visual QA/perf 验证、精确恢复 `Cargo.lock` | TUI fmt/clippy/tests/rustdoc/Windows cross-clippy → commit（不含临时 patch） |
| **WP-8** | Host → TUI | 获授权推送 Host 后，TUI 锁定确切 pushed SHA、刷新 `Cargo.lock`、`--locked --offline` 终验与 macOS 签名冒烟 | 终验放行 |

---

## 4. 不可降级既有基线测试清单
- `session/context_tests.rs:635–732`（迟到取消保留压缩事实与新 occupancy）
- `session/context_tests.rs:736+`（外部引用保存失败后显式重试同一远端会话）
- `session/context_tests.rs:783–902`（正常重启保留外部 occupancy，模型变更后失效）
- `resources_agy_acp/compaction.rs:108–159, 308+`（压缩前后 token 与冷恢复后命令目录迟到压缩）
- `acp/protocol/transport_tests.rs:32–47`（初始合法 usage 缓存保留 + 新增跨 Turn 过期丢弃）
- `host-protocol/tests/suite/control_catalog.rs:189–191`（56→57 方法总数、唯一性与分发一致）
- 保留内置回归矩阵（默认与 `--no-default-features` 双跑）：5 份提示词、`scaffold.rs`、`example-config/`、内置工具、Chat/Responses、`web_search`、Native 审批、Team 委派与 Usage 统计。
