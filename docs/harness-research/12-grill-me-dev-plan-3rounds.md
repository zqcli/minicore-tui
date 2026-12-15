# MiniCore Extension 重构开发计划三轮 “Grill Me” 审查记录

> - **Purpose**: 完整归档主架构师与独立 Reviewer（`plan-grill-reviewer`，`gpt-6.3-astra`）就 Extension 重构开发计划开展的三轮源码级对抗拷问、问题清单与最终放行裁决。
> - **Baseline**: `minicore-host 0.17.10 (dev@6c6d867 + Hooks WIP 4d5ddac)` · `minicore-tui 0.17.10 (dev@dfb8ca4)` · **Updated**: `2026-12-16`
> - **Navigation**: [← 返回最终开发计划](11-extension-refactor-dev-plan.md) · [返回总纲文档 →](../harness-architecture.md)

---

## 审查背景与锁定边界
- 用户锁定迁移边界：**保留内置** `local_tools`（`read/write/edit/apply_patch/bash`）、`team`（`agent`）、`host-provider`（`responses`/`chat`）、5 份内置提示词与脚手架默认模板；**迁出扩展** `crates/ext-acp` 与 `crates/ext-agy`，并建设完整 Extension 底座与 `crates/host` 共享生产装配根。
- 全程只读源码审查，逐行核对两仓库代码与 `docs/rules.md` / `docs/development.md` / `.github/workflows/ci.yml`。

---

## Round 1：v1 计划初稿拷问（暂不放行 — 发现 6 Blocker + 11 High + 7 Medium）

### 6 项 Blocker
1. **B1（阶段倒置与归一化丢失）**：WP-3 调用 `normalize_config()` 但 WP-4 才建 Registry；且 `configuration_directory.rs`、`host/create.rs`、`agent/metadata.rs`、`agent/create.rs`、`session/metadata.rs` 均仅验证临时副本、落盘仍用原对象。要求先建最小生产 Registry（WP-3A）并明确每条候选路径消费规范值（WP-3B）。
2. **B2（缺失驱动旧数据指纹与受理）**：文件管理 `AgentRecord::File` 仅存 `{key, fingerprint}`，缺失驱动时无法重建旧规范指纹；且 `session/input.rs`、`session/compactor/external.rs` 未在受理边界拦截缺失驱动，可能受理注定失败的任务或伪返回 `Unchanged`。
3. **B3（执行身份隔离与旧测试冲突）**：`resources_agy_acp.rs:1060–1068` 断言 `acp_call_read_1`/`acp_call_agent_2`，`4d5ddac:lifecycle_hooks.rs:463–521` 断言 `exact ACP` 匹配与 ACP 取消驱动 MCP，`tool_stream.rs:171–189` 放宽 `!is_native()`。不能同时宣称消除启发式关联又保持原测试断言不变，且需解决 ACP 与 MCP 双重审批。
4. **B4（MCP 跨 Turn 半包竞态）**：不仅 `transport.rs:216–234` 存在 permission 迟到竞态，`acp/mcp/mod.rs` + `tools.rs:235–262` 在 HTTP 头/body/SSE 异步 I/O 后才读 `active_turn`，T1 半包可在 T2 挂载后取得 T2 执行权。
5. **B5（完成握手与关闭未闭合）**：直接加 `try_complete_turn()` 触发 `claim_terminal()` 后，`external_agent.rs:402–423` 会将 `Ok(()) if stopped` 误判为 `Cancelled`；且后台任务漏了 `transport.rs` `stdout/stderr/permission`、`mcp/mod.rs` 无 shutdown select 的 HTTP I/O、被忽略的 kill/wait 超时和 `runner.rs:422–425` detached prompt wait。
6. **B6（协议兼容矛盾）**：`ProviderDescription` / `HostConfigDescription` 有 `deny_unknown_fields`，`ActivityEvent` 是封闭枚举；直接加字段或往线上推送 `session.created` 会破坏旧 `0.17.10` stdio/WSS 客户端。

### 关键 High / Medium 发现
- **H1**：`team/resolve.rs` 中 `ContinueMember` 经 `accept_execution` 在 `draining` 仍可唤醒已结算成员，而活跃成员必要回复走 `accept_business` 被拒，须在实际受理点修正。
- **H2–H11**：`4d5ddac` 相对 `6c6d867` 有 47 文件差异（含版本回退）；`ToolcallDecided` 不得依赖 `prompts/gates` 非空；`append.rs` 逐项边验边改破坏批次原子性；`AgentSource`/`ProviderApi` 去 `Copy` 需禁保留名冲突；`ToolProvider` 禁暴露 `PreparedTurnBinding::capability()`；`ext-acp` 须抽离 `_meta.antigravity`、AGY 登录文案、`toolSummary` 规整与启动指纹。
- **M1–M7**：建立三份 `--list` 基线、四特性构建矩阵、Windows/MSRV/真实 `package-release.py` 验证、每步同步错误码/文档、TUI 临时锁文件隔离、快照/Visual QA/perf 与保留内置独立回归矩阵。

---

## Round 2：v2 计划修订拷问（仍不放行 — 暴露 6 个深层源码反例 + 10 High + 10 Medium）

主架构师按 Round 1 的 12 道题给出 v2 方案（WP-3A/3B 拆分、独立 `host.capabilities`、内部 Hook 观察管线不改 `ActivityEvent`、Rust 升 `0.18.0`、`HostCallId` 隔离等），Reviewer 代入源码再度击穿 6 处隐蔽矛盾：

1. **B1（`SessionRecord` 不持久化 `SessionOverrides`）**：`storage/records.rs:265–284` 存的是 `effective_config: SessionConfig` + `prompt_inheritance`，`session/metadata.rs` 用 `orig.config.apply_patch`，`agent/fork.rs` 直接复制有效配置。引入 `prepare_session_overrides` 会在 Agent 更新默认模型/工作区后覆盖已有 Session 配置。要求改为 `prepare_agent_config(AgentConfig)` + `prepare_session_config(SessionConfig)` + 只读 `validate_for_execution(&SessionConfig)`。
2. **B2（冻结文件管理 Agent 无法诚实构造 `AgentOwner` 且与删除默认 Session 冲突）**：文件管理 Agent 磁盘只有 `{key, fingerprint}`，无法恢复真实 `name`/`config`/`source`；删除默认 Session 经 `clear_default_before_close() → AgentConfiguration::from_values()` 重算指纹；且 `host.json` 的外部 provider 强校验会先于 Agent 加载失败。
3. **B3（`is_minicore_mcp_permission` 误用展示规整）**：`acp/permissions.rs:38–118` 凭 `title`（`Run mcp_minicore_...`）和 `sanitize_tool_name` 分类，绝不能作为自动 `allow_once` 依据。
4. **B4（TCP `accept` 时未知 tenant）**：`acp/mcp/mod.rs:170–180` accept 时只有 TCP 流，要等 `read_http_head()` 异步完成后才知 tenant，T1 期间 accept 的半包连接可在 T2 挂载后认证成功并拿到 T2 绑定。提出在 TCP `accept` 分配单调 `admission_seq` 并与 Turn 生效边界比较。
5. **B5（池内旧 ID 优先级高于持久引用）**：`acp/runner.rs:88–103` 中 `previous_acp_session_id.or(request.resume_session_id)` 导致清空 Session 远端引用后，池仍拿旧账号 `remote-A` 喂给新 profile B；同时 `docs/guide.md:211–212` 要求普通 env 变化重启进程并继续原会话，须由驱动判定 `PreserveRemote / InvalidateRemote`。
6. **B6（纯内存 `binding_epoch` 无法区分正常重启与压缩后崩溃）**：`session/context_tests.rs:783–900` 要求正常重启保留外部 occupancy，故不能一律回 `Unknown`；须在发送远端 `/compact` 前确认持久清空 `external_context`。

### 关键 High / Medium 修正点
- **H1–H10**：直接复用 `ActiveTurn::claim_terminal`（禁造第二套 `DriverCompleted`），区分 `pause` 与 `Cancelled`，严守 `SPEC.md:545` 仅 `user next_step` 续跑；建立单一 `ExternalTurnCoordinator` 维护 Assistant→ToolResult 因果顺序；补挂死 `stdin` OS 强杀与 `force` 立即打断；`close_session` 保持同步注册（覆盖 `retirement.rs`）；`shutdown.rs` 不提前 `.take()`；`draining` 复核已提交 `task_message_id` 防 TOCTOU；`QuotaProvider` 传入完整 `UsageQuotaRequest` 保 `profile` 过滤；`ToolProvider::bind(id, ctx)` 复用 `register_arc_checked()`；`AcpAdapter` 补异步 `prepare_launch` 与 `parse_peer_capabilities`；消除 WP-1/WP-3A/WP-3B 阶段空实现断层（`ToolcallDecided` 落 WP-2A、`normalize_config` 落 WP-3B、`supports_quota` + `host.extensions` 落 WP-4）。
- **M1–M10**：使用真实 `FaultKind::SessionResourceMissing`（3403）；短本地 ID 避开 256 字节 `ToolCallId` 限制；保留 `transport_tests.rs` 初始 usage 缓存并丢弃跨 Turn 过期缓存；保留 optional 整段跳过（`lifecycle_hooks.rs:141`）；新 RPC 命名 `host.extensions` 避开既有 `HostCapabilities`。

---

## Round 3：8 份答卷终审裁决（Conditional GO — 有条件放行）

Reviewer 逐项核验答卷 A–H 后，**同意冻结整体架构、迁移边界、主要接口与 WP-0 ~ WP-8 施工顺序，无需 Round 4**，并给出 2 项最终 Blocker、5 项 High 与 3 项验收补正作为并入最终计划的硬条款：

### 2 项最终 Blocker 条款
1. **B3.1（ACP 结构化名称与自动许可边界）**：对端发来的 `raw_name`/`ServerName`/`ToolName` 均为对端自报数据，未经实测或协议保证前，结构化名称匹配不得作为绕过 `BuiltinToolsPolicy::Deny` 的依据；`ApprovalMode::Auto` 亦不可突破 `Deny`；Host MCP 侧始终保有独立权威裁决，测试须覆盖名称碰撞、伪造结构化字段、仅 title、矛盾字段、重复 optionId 与绕过 ACP 直打 MCP。
2. **B3.2（远端压缩 5 步安全序，防基线测试确定性回归）**：`compact()` 为同步受理接口，不可在受理锁内 await 写盘，且必须在清空前捕获旧 `context` 以计算 `before_tokens/after_tokens`（保 `resources_agy_acp/compaction.rs:130–136`），并在压缩返回新 usage 时立即恢复有效 `external_context`（保 `session/context_tests.rs:635–732`）。正确顺序：① 同步受理并捕获旧 context → ② 异步无副作用准备 → ③ 确认写盘 `external_context = None`（失败中止不发 `/compact`）→ ④ 发送 `/compact` → ⑤ 提交历史与新 occupancy。

### 5 项 High 与 3 项验收补正
- **H3.1**：只读维护路径须与正常启动物理隔离（不建目录/索引/日志），且 Inline `HostConfig` 缺失 provider 时同样按全局配置错误处理。*（后续用户明确反过度编程指令：本轮暂不额外建设独立 `ReadOnlyStorage` 子系统与新 CLI 命令，文件管理缺失驱动于启动时明确报错，Inline Agent 与既有持久 Session 按磁盘真实配置正常只读降级。）*
- **H3.2**：Turn 挂载的 `admitted_after_seq` 必须在 tenant 发布临界区内原子分配，防止溢出回绕；`mcp/mod.rs` 读头后按序号捕获候选绑定，读完 body 后严禁重查新 `active_turn` 回退。
- **H3.3**：`try_complete_turn()` 复用真实 `stop_turn_locked()`，不把所有 `!schedulable` 当成 pause；Coordinator flush 在锁外完成后再进 Session 锁复核。
- **H3.4**：不把所有 `env`/`args`/`command` 变化无条件归入 `PreserveRemote`，由驱动独立区分启动指纹与远端身份兼容；复用 live slot 时同步核对权威引用。
- **H3.5**：`host/shutdown.rs` 锁外 clone `Arc` 执行关闭，保留失败 fault 供重入与 force 升级；`close_session` 不在状态锁内回调扩展；Drop abort 须经 Tracker 实际 join。
- **3 项验收补正**：`cargo tree --locked -e normal,build -p minicore-host -f '{p} [{f}]'` 实际输出 feature 核查无 `test-support`；Hook 按统一排序恰好调用一次再分配两段预算并恢复统一序拼接；明确列出 7 项不可降级既有基线测试。
