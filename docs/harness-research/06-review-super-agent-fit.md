> - **Source**: Reviewer `superagent-reviewer` 两轮独立架构审查原始结论（DeepSeek Super-agent 适配审查 + 最小可靠交付与主线收敛）
> - **Recorded**: `2026-12-14` · **Status**: Verbatim archive (raw reviewer output)

## 第一轮：MiniCore Super-agent 架构独立审查报告（原文）

# MiniCore Super-agent 架构独立审查报告

**审查结论：有条件通过架构方向；当前 v3 路线不足以交付可长期无人值守的 Super-agent。**

“MiniCore Host 微内核 + 四轴扩展 + 外置 Orchestrator”的总体分层是合理的。现有 MiniCore 在独立 Session 执行、轮中转向、子任务委派、历史持久化和运行观察方面已有相当扎实的基础，无须重写 Agent Loop，也无须将 SQLite 工单系统引入 `host-core`。

但拟议的 6 项改造中，有两项明显高估了现有障碍，有三项低估了真实工程量，并遗漏了几项决定系统可靠性和安全性的基础契约。

**最重要的三个审查发现：**

1. MiniCore 已经具备两种不同的 `follow_up` 消费语义：人工通道逐条启动 Turn，Agent 通道在特定条件下一次性合并。外部 `HostClient` 当前被认作人工来源，直接影响 Router 的批处理、上下文可信度和人工优先级。
2. 最大的可靠性缺口是**跨 Orchestrator 与 Host 的任务交付确认、执行身份关联、崩溃对账和副作用控制**。现有 `OperationId` / `MessageId` 明确不提供幂等性，`accepted` 也不代表持久化或成功执行。仅靠外置 SQLite 和重启后重派无法闭环。
3. 当前 TUI 拥有嵌入式 Host 的整个生命周期，退出时会请求关闭 Host。要实现常驻服务和随时接入的人工控制台，必须调整部署与连接所有权。这项工作比增加 `HarnessSheet` 更早、更重要。

---

## 一、6 项 Host 改造逐项核验

### 总览

| 拟议改造 | 现有支持 | 审查结论 | 优先级 |
|---|---|---|---|
| 1. Service Principal | 单 operator、内部授权上下文、注册与撤销、HostClient 多传输 | 必须补齐；还需来源身份、目标级读写授权和独立部署 | Blocker |
| 2. Mandate / Scoped ToolPolicy | Session 工具选择、Turn 配置冻结、Native ToolPolicy | 必须补齐；现有 Ask/Auto 与工作目录不能保证硬授权 | Blocker |
| 3. 异步后台工具与唤醒 | Tokio 异步执行、工具清理、Team handoff、Session wake | 已有唤醒接缝，缺跨 Turn 的后台工作所有权 | High |
| 4. 嵌套委派与 Slot | root 授予二级委派、scope 容量、跨 Session 并发 | 不需要重构 Team 来承载 Worker；需要独立资源治理 | High |
| 5. Batching 与恢复 | Agent 消息部分合批、持久化历史、已完成 Turn 查询 | Batching 可外置；可靠交付与恢复存在重大缺口 | Blocker |
| 6. WorkspaceBackend / 云端 Loop | Workspace、资源解析、执行绑定、存储抽象已有局部基础 | 完整云端解耦可延期；无人值守执行隔离不能全部延期 | Medium / 安全部分 Blocker |

---

### 1. Service Principal：判断正确，但仅解决 operator 冲突远远不够

**严重度：Blocker**

#### 源码证据

`minicore-host/crates/host-core/src/control/mod.rs`

- `RegistryState`，20–27 行：唯一 `operator: Option<u64>`。
- `ConnectionRegistry::register`，219–254 行：首条连接取得操作权，后续连接只读。
- `release_operator` / `reclaim_operator`，167–214 行：可信本地连接释放及重新取得操作权。
- `check`，290–325 行：业务写入核验当前连接资格。

`crates/host-core/src/control/caller.rs`

- `CallerContext` 保存经注册的连接身份。
- `InternalAuthority` 已为内部 Agent 的有限授权提供接缝。
- `CallerContext::source()` 对普通外部连接默认返回 `MessageSource::User`。

`crates/host/src/client/connection.rs`

- 46–100 行：已有 `in_process`、`stdio`、`wss`。
- 102–143 行：初始化资格是连接建立时的事实；释放和重新取得 operator 仅支持进程内连接。
- 151–157 行：关闭客户端连接不撤销已接受的 Host 工作。

#### 问题 A：自动化服务与人工操作端互斥

现有连接模型无法同时容纳：

- 常驻 Orchestrator 主动新建 Session、投递任务；
- TUI 同时执行人工介入、审批、暂停及取消。

如果 Orchestrator 先连接，人工 TUI 只读；TUI 先连接，Orchestrator 只读。

现有 `InternalAuthority` 能参考其可信身份与生命周期检查方式，但不能直接将 Orchestrator 伪装为内部委派 Agent。后者的授权依赖原始 Turn 和委派关系，生命周期与常驻服务不同。

#### 问题 B：服务身份还必须解决消息来源问题

`crates/host-protocol/src/message.rs:163–209` 的 `MessageSource` 目前只有：

```rust
User
Agent { source: SessionRef, ... }
```

`crates/host-core/src/host.rs:300–327` 的 `Host::send()` 从可信 `CallerContext` 推导真正消息来源。

此外，`agent/create.rs:391` 创建 Session 携带首条消息时使用 `session.send_owned(m)`；`session/input.rs:161–166` 又明确将其认作 `MessageSource::User`。

因此，即便新增 Service Principal 并允许其调用 `message.send`，如果不修改来源链条，自动化 Trigger 仍会被标记为用户输入。

影响包括：

- 外部 GitHub 评论、邮件和 IM 事件进入人工优先队列；
- 外部事件可能被模型理解为直接用户要求；
- Router 无法利用现有 Agent 通道合批行为；
- 历史、用户消息预览、审计、压缩上下文及 TUI 展示均存在来源混淆；
- `session.create(initial_message)` 和后续 `message.send` 可能形成两套不一致的来源处理。

**建议：**在可信连接上下文中引入独立的自动化来源身份，显式区分以下概念：

| 概念 | 归属 |
|---|---|
| 谁取得调用资格 | Principal |
| 谁产生本次消息 | MessageSource / Provenance |
| 消息何时消费 | MessageMode / InputChannel |
| 消息能否改变授权 | Mandate / 有效执行权限 |
| 消息对应哪个外部事件 | Orchestrator 关联 ID |

来源必须由 Host 根据已认证上下文推导，不能允许外部普通 JSON 自行声明“我是用户”“我是可信服务”。

#### 问题 C：授权范围不能只检查写请求

现有 `control` 的读取资格主要表达“有效连接”。当引入限定业务范围的主体时，以下读取能力同样需要作用域检查：

- Session 列表、内容及历史；
- `turn.result`、工具输入输出；
- Workspace 文件与状态；
- `events.subscribe` 以及初始快照；
- Agent 与配置信息、使用信息；
- 可跨 Session 访问的其他查询接口。

否则一个仅应负责某个项目的自动化服务，仍有可能观察整个 Host 的其他项目和人工会话。

同时，**普通 operator 的全局写权限与自动化 Session 的控制权也要区分**。人工可以拥有接管权，但接管必须具有清晰的原子交接语义，不能让 TUI 和 Orchestrator 同时继续修改同一个执行目标。

#### 推荐设计

- 保留全局唯一人工 operator。
- 新增独立认证、只拥有明确范围的 Service Principal。
- 区分连接身份、请求许可、Session 长期执行权限。
- 服务连接不参与 operator 竞争。
- 服务连接不能回答人工审批或管理 Host 全局配置，除非明确授予对应能力。
- 自动化 Session 标明归属主体及当前允许的控制方式。
- 无交互执行必须在实际工具审批边界强制实施，不能只靠 `capabilities.interactions = []` 宣告。
- 所有入口，包括创建首条消息、普通投递、工具委派和后台完成通知，保持来源一致。

成熟的内核接缝是 `CallerContext + ConnectionRegistry + direct owner admission`，不需要公开 `Arc<Host>` 或新增通用内部超级客户端。

---

### 2. Mandate / Scoped ToolPolicy：最容易被低估的安全工程

**严重度：Blocker**

#### MiniCore 已有能力

`crates/host-protocol/src/config/patch.rs:129–176`

Session 配置已支持：

- `tools`
- `workspace`
- `execution`
- `model`
- `web_search`
- `instructions`

`crates/host-core/src/session/runner/mod.rs:251–370`

每个 Turn 在准备阶段取得配置快照，绑定前再次核对 `config_revision`，并在 `ActiveTurn.info.config` 中冻结本轮配置。

`crates/host-core/src/runtime_resources/resolver.rs:67–104, 173–203`

已经按 Session 配置选择实际工具集合，并为 Native 执行构造 `approval::Policy`。

这意味着“不同 Session 使用不同工具、不同目录、不同审批配置”已经成立。无需重新发明 Session 级工具注册和配置冻结。

#### 致命问题 A：Ask/Auto 不构成 Mandate

`runtime_resources/approval.rs:42–168` 的实际行为是：

- 工作区内读取通常允许；
- 写入、编辑、Shell 和部分 Agent 动作需要审批；
- `ApprovalMode::Auto` 对通过分类的请求统一允许；
- 路径越界主要用于提升风险和发起审批。

关键逻辑在 159–165 行：

```rust
(ApprovalMode::Auto, _) | (_, PolicyDecision::Allow) => {
    Ok(ToolDecision::Allow)
}
```

因此：

- `Auto` 无法表达“只允许写入指定目录”；
- `Ask` 无法表达“即使用户点击普通允许，也不能突破当前任务授权”；
- `observe` 不能简单映射成 `Ask`；
- `off` 不能简单映射成工具集合为空。

建议将策略拆分为两个层次：

1. **硬权限边界**：包含允许的工具、资源、操作类型、执行环境和授权版本，越界直接拒绝。
2. **交互审批策略**：对硬权限以内的具体操作决定自动执行或等待人工确认。

授权变更需要经受信任的控制入口，普通对话、外部 Trigger、模型输出不得直接扩大权限。

#### 致命问题 B：`git worktree` 与 `workspace_roots` 都不是沙箱

`local_tools/command.rs:173–205` 的 Bash 使用：

```rust
.args(["--noprofile", "--norc", "-c", &input.command])
.current_dir(cwd)
```

`local_tools/files/mod.rs:147–164, 187–192, 229–238` 支持绝对路径及基于工作目录的解析。

`SPEC.md:1426` 明确区分 Workspace 目录查询范围与工具执行权限。

`local_tools/environment.rs` 与 `command.rs:188–200` 表明当前命令环境采用继承并排除部分变量名的机制。

由此可得：

- `workspace` 主要是工作目录绑定与路径解析基础。
- `workspace_roots` 约束特定 Workspace 查询接口。
- `git worktree` 解决不同任务工作树冲突与分支管理。
- 三者均无法独立保证命令只接触授权文件、凭据和网络资源。

**尤其需要修正近期路线：**

完整的远程 `WorkspaceBackend` 可以延期，但若第一阶段就允许不可信外部事件驱动 Worker 无人值守运行任意 Bash，必须提前提供相应的进程与资源隔离。

否则第一阶段应明确限制为：

- 只读与低风险工具；
- 受控的特定领域操作；
- 不开放通用 Shell；
- 或要求可信执行环境和明确人工授权。

不能在近期路线中同时承诺“任意 Shell 自主执行”和“严格 Mandate”，再将执行隔离全部放进远期 Backlog。

#### 致命问题 C：子委派权限继承可能扩大有效权限

`team/history.rs:105–138` 的 `build_create_patch()`：

- 支持模型指定子 Session 的 `workspace`；
- 支持切换目标 Agent；
- 继承调用方 `execution`；
- 没有显式将调用方 `tools` 白名单带入子 Session；
- 未覆盖字段继续由目标 Agent 默认配置决定。

因此，未来即使只限制根 Worker 的 `SessionConfig.tools`，允许该 Worker 委派其他 Agent 时，也必须阻止子 Session 通过目标 Agent 的默认配置取得更大权限。

建议强制：

```text
子 Session 有效能力
    ⊆ 父 Session 剩余有效能力
    ∩ 当前服务主体权限
    ∩ 目标 Agent 默认能力
    ∩ 当前委派明确获授能力
```

需要覆盖：

- `agent.create`
- `agent.send` 与可恢复成员
- `session.update`
- `/fork`、历史分支
- 外部 Agent 执行
- 后台 Job
- 重启恢复后的重新绑定

其中 `session/metadata.rs:307–326, 420–487` 的版本化配置更新仍可复用，但 `config_revision` 只能防止过期配置覆盖，不能替代授权检查。

#### 致命问题 D：AGY 仍存在独立执行路径

Native 路径：

`runtime_resources/resolver.rs:182–193` → `ExecutionConfig` → `ToolPolicy`

AGY MCP 路径：

`acp/mcp/tools.rs:394–399`：

```rust
let invocation = ToolInvocation::new(...);
let exec_result =
    tokio::time::timeout(slot.tool_timeout, tool.execute(invocation, ctx)).await;
```

此处直接调用工具执行接口，没有经过 Native 运行时对应的 `ToolPolicy` 调用路径。

另有 `acp/permissions.rs` 的 ACP 权限处理，以及 `BuiltinToolsPolicy::{Deny, Allow}` 对外部执行器自身工具的配置。这些机制不能自动证明 Host MCP 调用已接受同一份授权检查。

因此，C1 是 Super-agent 的前置安全门槛。

如果近期只开放 Native Worker，可以先实施 Native 强授权、显式禁止自动化进入未完成安全统一的外部执行器；待 AGY 达到相同授权保证后再开放。

#### 额外建议：业务 Mandate 不宜完全内置 Host

建议将业务策略与内核强制执行分成两个权威层面：

- **Orchestrator**：决定哪一条 Thread、哪个 Ticket、在什么条件下允许何种业务行动。
- **Host**：执行已经受信任地授予的具体能力边界。
- **外部领域工具/Effect 执行方**：在真正产生业务副作用前验证对应 Mandate 和资源版本。

Host 不需要理解 GitHub PR、邮件 Thread、飞书群聊或 Ticket 状态机。它需要理解的是受限调用身份、已获授资源能力和撤销生命周期。

还应明确授权撤销的处理：已冻结的 Turn 暂不自动获得新权限；被撤销的能力应在后续受控操作边界重新核验，必要时停止工作。仅冻结初始配置不能解决中途降权。

---

### 3. 异步后台工具：现有 Bash 为异步执行、同步等待模型推进

**严重度：High**

对“当前 Bash 是否完全同步阻塞”的准确回答：

| 层次 | 当前行为 |
|---|---|
| Tokio 运行线程 | 不需要持续同步阻塞 |
| 其他 Session | 可继续执行 |
| 当前 Session 接收新消息 | 可接收并入队 |
| 当前 Session 消费新消息并继续模型推理 | 通常必须等待当前工具批次结清 |
| Bash 跨 Turn 后台存活 | 没有该正式能力 |
| Bash 完成后独立唤醒旧 Session | 没有独立 Job 通知协议 |

#### 源码证据

`local_tools/command.rs:11–18`：

```rust
struct BashInput {
    command: String,
    cwd: String,
    timeout_seconds: Option<u64>,
}
```

现有 Bash 没有 `background`、`job_id`、`yield_time_ms` 等语义。

`local_tools/command.rs:249–265` 使用 `tokio::select!` 处理取消、超时、进程退出和输出。

`local_tools/scope.rs:49–125`：

- `Scope::start()` 使用 `tokio::spawn`；
- `Scope::finish()` 会等待其拥有的实际工作句柄全部结清。

`session/runner/native.rs:196, 364–392`：

```rust
self.execute_tool_step(...).await
run_tool_batch(...).await
```

`session/runner/tool_cleanup.rs:155–178` 进一步确保 Turn 结束前完成工具清理；清理无法确认时可能阻塞 Session。

因此，**在 Bash 的 `tool.execute()` 内简单 `spawn` 后提前返回会破坏现有工作所有权和清理语义**。

#### 已有可以直接复用的接缝

Team 已经实现了异步子任务的基本模型：

- 父方创建子任务后继续工作；
- 子 Session 独立运行；
- 完成后对父 Session 投递新的消息；
- 该消息不要求原始父 Turn 继续存在。

`session/team_slot.rs:346–367` 的 `deliver_handoff_local()` 会在 Session 状态锁内决定：

```rust
input.mode = if s.runner.active.is_some() {
    MessageMode::Steer
} else {
    MessageMode::FollowUp
};
```

`session/runner/mod.rs:187–218` 的 `wake_owned()` / `wake()` 在可调度且存在输入时启动 Session 驱动任务。

这证明 MiniCore 不缺基本的 Session 唤醒机制，缺的是一般化后台工作与该机制之间的可信连接。

#### 推荐实现：Job 所有权与执行结果分离

建议定义可跨 Turn 存活的受控后台工作：

```text
Session
 ├─ Turn
 │   └─ ToolCall → 返回一次 JobStarted(job_id)
 └─ BackgroundJob
     ├─ 实际进程与任务句柄
     ├─ 输出与结果
     ├─ 取消与清理
     └─ Completion → 新输入 → Session 唤醒
```

需要的核心原语：

- `start` / `status` / `read` / `stop`；
- `job_id` 与原始 Session、Turn、ToolCall、授权版本的绑定；
- 实际进程退出及清理确认；
- 完成通知至多一次有效消费，允许对账；
- Session 暂停、取消、关闭、删除与 Host draining/force 的生命周期规则；
- 输出限额、分页及保留期限；
- 宿主崩溃后明确区分已停止、仍可能运行和结果未知。

原始 ToolCall 一次性完成，之后 Job 结果作为新的事实通知。禁止重新打开旧工具调用或旧 Turn。

**“5 秒转后台”属于产品策略。** 优先实现可组合的后台工作原语，再由 Harness、执行配置或工具的等待参数实现阈值。不能把 5 秒写成整个微内核的固定行为。

#### 被遗漏的内存风险

`local_tools/command.rs:85–163` 的 `Stream` 将读取到的字节持续追加至 `Vec<u8>`：

```rust
self.bytes.extend_from_slice(chunk);
```

现有长输出裁剪和日志外溢并不能自动保证常驻后台命令具有有界内存使用。

后台 Job 引入后，应采用持续写入有界日志、保留可见头尾片段并提供分页读取的方式。仅在命令结束时再裁剪无法保护长时间运行的高输出任务。

---

### 4. 嵌套委派与并发 Slot：可以明显缩小改造范围

**严重度：High**

#### 4.1 当前 Team 已支持有限嵌套

`team/lifecycle.rs:384–408`：

```rust
if let Some(p) = parent {
    if grant == Some(true) {
        return Err(invalid("only a root Session can grant delegation"));
    }
    if !p.allow_delegation {
        return Err(...);
    }
    Ok(p.depth + 1)
} else if caller == root {
    Ok(1)
}
```

当前语义：

```text
Root Session
 └─ Worker（root 授予 allow_delegation=true）
     └─ Subagent（允许创建，但不能再向下授予委派能力）
```

`team/lifecycle.rs:225` 中默认 `allow_delegation = false`。

因此，现有 Team 可以支持 root → worker → subagent 这样的两级委派，但整个体系仍属于同一 Team scope。

#### 4.2 现有 Team 不宜充当 Super-agent 的持久 Worker 调度层

`team/lifecycle.rs:61–102, 167–242` 说明：

- 成员归同一根 scope；
- 容量在 scope 中共享；
- 成员句柄需要在 scope 内保持唯一；
- 一个 Session 不能同时成为不同 scope 的成员；
- 子任务身份绑定至委派来源与初始消息。

`team/handoff.rs:33–75` 显示成员结算、临时成员回收和重新发送均依赖 Team 运行时注册关系。

如果 Router 直接创建所有长期 Worker，则会引入：

- 全部 Worker 竞争 Router 的 Team 容量；
- 所有 Worker 内部子任务继续争用同一个 scope；
- Router 感知大量无关内部成员与完成回执；
- Router 生命周期与 Worker 范围关闭存在耦合；
- 重启后的持久化 Assignment 无法与内存 Team 注册关系等价恢复。

#### 推荐方案

**不要让长期 Worker 成为 Router 的 Team 成员。**

正确拓扑：

```text
外置 Orchestrator
 ├─ Router Session（独立 root）
 ├─ Ticket A
 │   └─ Worker Session A（独立 root）
 │       ├─ Subagent A1
 │       └─ Subagent A2
 ├─ Ticket B
 │   └─ Worker Session B（独立 root）
 │       └─ Subagent B1
 └─ Watchdog Session（独立 root）
```

Router 通过受限领域动作向 Orchestrator 提交分派决策。

Orchestrator 通过 `HostClient.session.create()` 创建独立 Worker，并保存 Assignment 到 Session 的映射。

这样：

- Worker 可以独立使用现有 Team；
- 每个 Worker 具备独立 root scope；
- Router 不需要了解 Worker 内部委派树；
- 现有 Team 不必为了 Super-agent 改成无限递归的全局任务调度系统。

这是本轮审查最值得缩减的改造之一。

#### 4.3 工作目录已支持，Worktree 生命周期仍需外置

`SessionConfigPatch.workspace` 已可指定每个 Session 的工作目录。

`team/history.rs:126–136` 已支持子委派继承或覆盖 Workspace。

近期可由 Orchestrator 管理：

- worktree 创建与租用；
- workspace 绑定；
- 对应仓库、分支与基准提交；
- 重启后核验工作目录与未提交状态；
- 合并与冲突处理；
- Assignment 结束后的回收与保留策略。

还需注意：多个 worktree 可能共享 Git 仓库元数据及其他外部资源。工作目录隔离不能替代资源权限和并发副作用控制。

#### 4.4 Slot 问题需要重新定义

`config/host.rs:27, 62–63` 中：

```rust
DEFAULT_MAX_ACTIVE_TEAM_MEMBERS = 12
```

`team/lifecycle.rs:67–82` 的容量计算针对当前 root scope 中的活动成员和预留创建数。

`session/runner/mod.rs:191–218` 每个 Session 独立调度。

`SPEC.md:524–526` 明确规定：

- 每个 Session 最多一个活动 Turn；
- 不增加全局调度器和执行名额。

因此不能得出“当前已经有 12 个全局并发槽，后台任务会把它们占满”的结论。实际情况是：

**目前没有统一的全局资源准入机制，后台 Worker 可以通过不同 root scope 扩展并发，进而争用 Provider、CPU、进程、内存和网络资源。**

建议分两层：

| 层次 | 职责 |
|---|---|
| Orchestrator | Worker 数量、任务优先级、投机任务、调度退避、人工交互预留预算 |
| Host / Runtime 资源治理 | 对实际执行的模型请求、进程、后台 Job、服务主体及委派后代实施硬容量约束 |

人工预留槽应针对真正稀缺的执行资源，而非只统计 Session 数量。

同时，暂停、取消、查询和回答审批属于控制路径，不应被模型推理或后台工具的执行配额阻塞。

如果将来引入全局准入，应避免父 Turn 持有全部执行许可等待子 Session、导致所有子 Session 都无法启动的资源等待死锁。首期可以先限制 Orchestrator 的独立 Worker 并发，并配置 Team 上限；只有当需要严格跨来源资源保证时，再引入 Host 级资源设施。

---

### 5. Router Batching 与崩溃恢复：现有能力差异最大的一项

#### 5.1 `follow_up` 的真实实现

**这是本次源码审查的关键结论。**

`crates/host-core/src/session/input.rs:369–403` 的 `take_batch()`：

```rust
let mut batch = state.inbox.user.drain_next_step();
batch.extend(state.inbox.agent.drain_next_step());

if new_turn {
    if let Some(input) = state.inbox.user.pop_next_turn() {
        batch.push(input);
    } else if batch.is_empty() {
        batch.extend(state.inbox.agent.drain_next_turn_all());
    }
}
```

`session/runner/mod.rs:328` 在新 Turn 绑定时调用 `take_batch(..., true, ...)`。

`session/runner/steering.rs:106` 在轮中转向时调用 `take_batch(..., false, ...)`。

准确语义如下：

| 输入来源与模式 | 当前消费行为 |
|---|---|
| User `steer` | 当前可消费的全部取出 |
| Agent `steer` | 当前可消费的全部取出，排在 User steer 之后 |
| User `follow_up` | 每个新 Turn 最多取一条 |
| Agent `follow_up` | 仅在没有已就绪 steer 和 User follow_up 时，一次性取出全部 |
| 轮中 `follow_up` | 不进入当前 Turn |
| 取消中的新输入 | 实际投递队列可能调整为 NextTurn |

此外，`SPEC.md:541–545` 规定，模型已产生正常结束候选时，只有 Agent steer 不一定延长当前 Turn，可能保留当前最终答复并驱动下一 Turn。

所以：

- 如果外部 Orchestrator 连续通过当前 `HostClient` 投递 20 条 `follow_up`，由于它们属于 User 通道，通常会分成 20 个 Turn 消费。
- 如果是 Agent 通道积压的 20 条 `follow_up`，且消费时没有其他更高优先输入，现有队列可以一次性合并。
- 通过 `steer` 人为追求合批可能改变正在进行的 Router 决策，缺少明确批次边界。
- 即便 Agent 通道可合批，也只合并取批时已经就绪的输入，不提供等待窗口、最大批次或跨批次一致性。

#### 推荐：Router Batching 由 Orchestrator 负责

Router 需要的批处理语义比 Session 队列更强：

1. 选取已进入路由决策队列的 Trigger。
2. 在领域事务中标记批次及其成员。
3. 按优先级、数量与上下文预算截取。
4. 生成一个具有 `batch_id` 的输入。
5. 通过单条消息提交给 Router Session。
6. 对每个 Trigger 记录显式决策或保留未决状态。
7. 后续新事件保留至下一批，除非具有明确更高优先级。

```text
Trigger 101 ─┐
Trigger 102 ─┼─ Orchestrator 固定 Batch 17
Trigger 103 ─┘          │
                       └─ 单条输入 → Router Turn
```

近期无需为此修改 User `follow_up` 的现有消费语义。

若确实需要通用的批量服务投递，建议作为新的自动化来源或单次原子提交能力明确设计，不能改变现有人工消息队列契约。

#### 5.2 崩溃恢复：必须区分保存事实、接受事实与业务执行事实

**严重度：Blocker**

现有 MiniCore 对受控执行和持久化的边界是明确的，但不足以直接成为可靠的跨进程任务队列。

##### 事实 A：接受输入时未持久化输入队列

`session/input.rs:256–308`：

- 新消息写入内存中的 `state.inbox.messages`；
- 放入 `InputLanes`；
- 返回 `MessageAccepted`；
- 更新活动状态。

`session/input.rs:405–445` 在实际绑定之后才构造 `HistoryEntry::Input`。

`SPEC.md:491, 2606` 明确：崩溃重启不恢复旧执行或未消费队列。

因此：

```text
Orchestrator 收到 accepted
→ 标记已交付
→ Host 在绑定前崩溃
→ 重启后队列不存在
→ 如果 Orchestrator 不另行对账，任务丢失
```

##### 事实 B：OperationId 与 MessageId 不保证幂等

`crates/host-core/README.md:53`：

每次创建调用是独立工作；`operation_id` 仅用于关联，不作为重放键。

`session/tests/perf_baselines.rs:130–155`：

测试明确允许重复 MessageId，并确保各消息各自绑定。

`SPEC.md:1072, 1520`：

不维护通用回执查询存储，也不能将 MessageId 唯一性作为去重依据。

因此：

```text
Orchestrator 调用 session.create / message.send
→ Host 已实际接受甚至开始执行
→ RPC 回执丢失
→ Orchestrator 使用相同 OperationId / MessageId 重试
→ 可能再次创建 Session 或再次执行任务
```

这是外置架构必须正面解决的提交不确定性。

##### 事实 C：重启后未完成 Turn 不会变成明确的 Interrupted

`storage/records.rs` 存在：

- 输入记录；
- Runtime 历史；
- partial；
- `TurnFinished` 等记录。

`session/transcript/saved.rs:133–192` 的 `turn_result_snapshot()` 在没有内存保留结果时读取已保存 Turn，并要求存在 `saved_terminal`。

缺少终态时会返回：

```rust
FaultKind::SessionTurnNotFound
```

`session/transcript/tree.rs:330–334`：

```rust
records.iter().rev().find_map(|r| match &r.entry {
    HistoryEntry::TurnFinished { outcome, .. } => Some(*outcome),
    _ => None,
})
```

`last_outcome` 表达最近一次已结算 Turn 的结果。

所以，如果前一轮完成、后一轮崩溃：

- `last_outcome` 可能仍然是上一轮的 `Completed`；
- 缺少当前 Turn 的终态不能证明任务从未执行；
- `turn.result` 查询失败也不能替代对历史、已绑定输入及外部副作用的核验；
- Session 重启后处于可用状态，不能证明上一次 Assignment 完整结束。

##### 事实 D：损坏历史不会自动修复

`storage/journal/read.rs:67–97, 101–125` 对数据进行完整读取和严格解码；发生错误不返回伪造的有效前缀，不自动修复历史。

`SPEC.md:495` 的保存故障恢复通过显式 `session.resume` 处理当前已知未保存尾部，不自动重复模型或工具。

这个边界值得保留。

Super-agent 不应将存储损坏、加载失败、历史缺失、中断执行统一解释为“未开始，重新投递即可”。

#### 建议新增的底层能力：受控自动化交付与执行关联

建议将原改造 5 拆成两部分：

**5A：业务 Batching，外置实现。**

**5B：可靠的自动化任务交付与执行查询，内核和 Orchestrator 协同实现。**

最小契约可包含：

- 独立于普通 `OperationId` 的服务交付身份，例如 `dispatch_id`；
- 明确作用域：主体、Session、Assignment attempt；
- 创建/接收与该身份可恢复的持久关联；
- 查询已接受、已绑定、正在运行、已结算等事实；
- 已知终态与未知结果的区别；
- Host 重启后的执行代次、未完成历史事实；
- 同一交付身份的重复请求不得悄悄产生第二次执行；
- 同一身份不同载荷需要明确拒绝。

这里不强制要求 Host 引入 SQLite。可以通过现有 Session 元数据、日志或专门的服务交付记录实现，具体需结合写入原子性与恢复成本设计。

也可以先选择较简化的闭环：

- 每次 Assignment 独立持久 Session；
- 先创建、确认并保存实体映射，再投递；
- 以可恢复身份查询历史及当前输入状态；
- 无法确证时标记 `delivery_unknown`，停止自动重发并进入对账。

但应承认这种简化方案不能天然提供全自动可靠重派，特别是创建调用丢失回执时。

#### 5.3 SQLite 单一写入者无法覆盖跨系统副作用

外置 SQLite 可以原子提交：

```text
Trigger
Thread
Decision
Ticket
Assignment
Subscription
PendingEffect
Outbox
```

它无法与以下实际动作天然形成同一事务：

- Host 接受消息；
- Host 启动模型请求；
- Shell 修改工作树；
- Git 操作；
- GitHub 创建评论；
- IM 发送消息。

正确机制是：

```text
领域事务写入意图
    ↓
可重试 Effect 执行
    ↓
外部幂等键或状态核验
    ↓
领域事务确认结果
```

对于无法核验且可能已经执行的非幂等副作用，保持 `unknown` 并转人工或受控恢复。

**Outbox 解决本地提交与发送意图之间的丢失问题，不能单独保证外部消息只发送一次。**

还建议为 Assignment 加入执行代次或租约版本。重启恢复、Watchdog 介入、人工接管发生后，旧 Worker 迟到的结果不得覆盖新 Assignment，旧授权也不得继续提交新副作用。

---

### 6. WorkspaceBackend 与计算、状态、执行分离

**严重度：Medium；涉及安全隔离的部分前置为 Blocker**

长期方向判断正确，建议进一步拆成三个不同问题。

#### 近期：单机常驻

```text
常驻进程
 ├─ Orchestrator SQLite
 ├─ MiniCore Host 本地持久历史
 ├─ 独立 Session
 ├─ 工作树与受限执行环境
 └─ 后台 Job
```

可保留：

- 当前 `SessionController`；
- 本地文件历史存储；
- 原有 Provider 与角色配置；
- 工作目录绑定；
- Team；
- ToolPolicy 接缝。

无须先实现完整分布式 Loop。

#### 中期：执行环境解耦

现有 Workspace 承担路径、文件、目录、Git 等能力；本地工具又直接使用文件系统与进程实现。

需要逐步收敛到：

```text
WorkspaceBackend
 ├─ 文件读取与变更
 ├─ Patch 与文件版本检查
 ├─ 目录与工作区状态
 ├─ Git 查询
 ├─ Command / Job 执行
 └─ Output / Artifact 读取
```

仅抽象 `CommandRunner` 无法完整支持远程工作区。否则远程执行 Shell、本地读文件、本地生成 Git diff，会产生多个工作环境的错误混合。

#### 远期：无状态 Loop

真正的云端无状态计算还需要处理：

- Session 历史和上下文压缩检查点；
- 未消费输入或可靠来源游标；
- 当前 Assignment 与执行代次；
- 工作所有权租约、失效与重新获取；
- 工具请求身份、结果持久化与重复投递；
- 本地 Daemon 的连接中断及重连；
- 跨环境的工作区身份与工具输出；
- 模型执行、外部执行器和远程 Job 的恢复语义。

因此，`WorkspaceBackend` 是必要条件，单独实现它不能使 Loop 无状态。

现有将 `SessionController` 作为唯一执行权威的设计仍然可以保留；远期需要将其演化成具有可恢复执行所有权的 Session 控制器，而不是允许多个节点同时修改同一 Session。

---

## 二、外置 Orchestrator 与 Harness 的边界

### 结论：按事实的权威归属拆分，避免 TUI/Host 共同维护工单状态

外置 Orchestrator 成立的关键条件是**每类事实只有一个权威写入者**。

建议划分：

| 状态或能力 | 权威组件 |
|---|---|
| Source、Trigger、Thread | Orchestrator |
| Fast Path、Eval、路由批次 | Orchestrator |
| Decision、Ticket、Assignment、Subscription | Orchestrator |
| Policy、Mandate 的业务语义及版本 | Orchestrator |
| Effects、Outbox、渠道交付状态 | Orchestrator |
| Workspace 分配及业务回收 | Orchestrator |
| Session、Turn、输入队列、交互请求 | Host |
| 实际执行结果、历史、工具清理 | Host |
| 已授予的执行能力及其强制约束 | Host / 实际执行方 |
| Prompt、Skills、领域工具描述及视图投影 | Harness |
| 导航、选中状态、输入草稿、终端渲染 | TUI |

要重点避免以下结构：

```text
Orchestrator SQLite
        ↕ 双向同步
Host Harness KV / Ticket 镜像
        ↕
TUI 自维护 Ticket 状态机
```

这里会产生业务状态漂移和恢复顺序竞争。

### 推荐的数据流：两个权威域，单一业务写入路径

```text
GitHub / IM / CI / Cron
          │
          ▼
┌──────────────────────────────────┐
│ Super-agent Orchestrator         │
│                                  │
│ Trigger / Thread / Mandate       │
│ Ticket / Assignment / Effects    │
│ Subscription / Outbox / SQLite   │
└───────┬─────────────────▲────────┘
        │ HostClient       │ 领域查询、受控意图
        ▼                  │
┌──────────────────────────┴───────┐
│ MiniCore Host                    │
│                                  │
│ Router / Worker / Watchdog       │
│ Session / Turn / Job / Team      │
│ ToolPolicy / Storage             │
│                                  │
│ 可选：Super-agent Harness Adapter │
└───────────────┬──────────────────┘
                │
          TUI / Headless Client
```

这个图中存在双向业务通信，但没有双数据源。

关键是严格区分两种调用：

1. **执行驱动**：Orchestrator → HostClient。
2. **领域能力调用**：Host 工具/Harness 适配器 → Orchestrator 的有限查询和命令接口。

例如：

- Router 调用 `orchestrator_read` 查询 Thread；
- Router 提交分派决定；
- Worker 申请订阅另一条 Thread；
- Worker 提交任务进展或交付建议；
- Watchdog 请求受控介入；
- TUI 请求查看 Ticket 或人工接管。

这些业务动作必须由 Orchestrator 校验来源、授权、资源归属及版本，然后修改自己的领域状态。

### 避免同步调用环

**严重度：High**

必须禁止下面这种调用方式：

```text
Orchestrator 持有 SQLite 写事务
  → 同步等待 Host Turn 完成
    → Worker 调用 orchestrator_read / report
      → 等待同一条 SQLite 写事务释放
```

也要避免：

```text
Host 持有 Session 状态锁
  → Harness 调用 Orchestrator
    → Orchestrator 同步回调 Host 修改同一 Session
```

建议规则：

- SQLite 写事务中只提交本地领域状态和待执行意图。
- 提交完成后再执行 Host RPC、模型调用和渠道请求。
- Host 不持有 owner 锁执行外部业务 I/O。
- 工具侧写操作优先提交受控意图；后续 Host 执行动作异步完成。
- 每个跨进程动作拥有独立关联身份、截止时间和失败语义。
- Orchestrator 不应把一次长时间等待的 Host 调用作为自身唯一事件处理路径。

### 工具接入缺口：当前 Harness 设计尚不能直接提供 Chain of Recall

**严重度：High**

`runtime_resources/builder.rs:143–153` 仅接受 `ProductionResources::builtin_spec()` 静态登记的工具。

`runtime_resources/resolver.rs:85–104` 目前仅处理：

- `agent`；
- 本地内置工具集合。

其他工具会报告未注册。

已有 AGY MCP 是 Host 向外部执行器暴露工具的桥接，不能直接等价于 Host 已具备任意外部 MCP Client 能力。

因此，文档声称可通过 Harness 或外部 MCP 提供 `orchestrator_read`，在架构层面可行；当前代码尚未提供现成的生产注册路径。

建议将以下最小能力提前：

- 受信任的领域工具注册；
- Turn 绑定与调用者身份注入；
- 统一 Policy；
- 有界结构化工具输出；
- 压缩路径的工具定义一致性；
- 受限、可取消、有截止时间的外部领域服务调用。

首个实现可以是内置 Rust 适配器连接 Orchestrator 的领域接口，无须先完成通用第三方插件系统或完整 MCP Client。

### Chain of Recall 的实际归属

建议保留两种存储域：

- Host 已有的历史、工具结果与输出分页；
- Orchestrator 的 Trigger、Thread、Ticket、Decision、Assignment、Artifact 等对象。

`orchestrator_read` 负责按受信任身份查询业务对象，并沿已建立的关联关系受控展开。

不能只把所有原文放进 Host Session 历史，再靠模型反复搜索；也不能让 Worker 通过任意对象 ID 无限制访问其他 Ticket 或其他项目。

召回权限应与投递权限分别判定：

```text
允许收到某个 Thread 的上下文
≠ 允许查看整个项目的所有对象
≠ 允许代表该项目执行写入
```

---

## 三、TUI 适配审查

### 3.1 首要障碍：TUI 当前直接拥有 Host 生命周期

**严重度：Blocker**

`minicore-tui/src/host.rs:21–41, 71–102`：

- `Hosted` 拥有 `Arc<Host>`；
- `Hosted::open()` 调用 `Host::open_directory_configured()`；
- 配置中存在 `remote.listen` 时直接拒绝启动；
- 调用 `HostClient::in_process()`；
- 提供进程关闭控制。

`src/main/startup.rs:199–246` 的 `finish_host()`：

```rust
hosted.request_shutdown(HostShutdownStrategy::Graceful)
```

并持续等待 Host 停止。

`src/host/remote.rs:84–115` 的 `/remote` 也是挂载在嵌入式 Host 上的临时远程监听器。

如今的运行拓扑：

```text
TUI 进程
 └─ Host
     └─ 所有 Session
```

Super-agent 需要的运行拓扑：

```text
常驻服务
 ├─ Orchestrator
 └─ Host
     └─ Router / Worker / Watchdog

TUI：允许随时接入、退出与重连
```

必须新增或明确区分两种模式：

| 模式 | 启动方式 | TUI 退出行为 |
|---|---|---|
| Embedded | 保留当前个人交互方式 | 受控关闭所拥有的 Host |
| Attached | 连接已经存在的常驻 Host | 仅断开客户端，不关闭服务 |

近期优先实现 Attached 模式，并明确：

- Host 配置和数据目录由谁管理；
- 客户端与服务端版本、能力协商；
- 谁拥有服务进程关闭权；
- 服务重启后如何重新建立连接；
- Host incarnation 变化时如何失效旧请求；
- `/remote` 在 Attached 模式下可用范围；
- 哪些本地操作只适用于 Embedded 模式。

现有 `HostClient::wss` 可以复用，但 `client/connection.rs:78–99` 明确没有自动重连，且不支持明文 `ws://` 客户端连接。若需要本地守护进程专用 IPC，应另行设计或采用受控的已有传输方式。

尤其不能让独立 TUI 再次打开后台 Host 正在使用的数据目录，试图将两个 Host 当成同一运行实例。

### 3.2 当前 TUI 已经是多 Session 前端，但缺少跨 Session 的任务域

**严重度：High**

“单 Agent + 单 Session”对当前 TUI 的概括需要修正。

`src/app/resident.rs:7–53` 已有：

- 多个 resident Session；
- 当前选中 Session；
- `SessionRef + HostId + HostIncarnation + epoch` 的操作身份；
- 对异步旧回包进行目标核对的基础设施。

`src/app/state.rs:146–190, 231–275` 已有：

- 多 Agent 目录；
- Session 导航；
- 返回栈；
- 正在打开的目标；
- 导航代次；
- 按 Session 保存状态。

`src/app/tasks/catalog.rs:175–240` 已有 Host 级全局订阅。

因此，TUI 不必推倒重写。

真正缺失的是：**独立于当前 Session、当前 Agent 和 Team root 的任务视图与导航。**

当前 `/tasks` 仍然明显依赖 Team：

- `src/app/overlay/task_item.rs:10–35` 的 `AsyncTaskItem` 只有 `Agent`、`StandaloneDelegated`；
- 状态依据 `SessionStatus` 和 `TurnOutcome`；
- `src/app/live/sidebar.rs:17–35, 69–85, 143–164` 的任务面板绑定 root Session；
- `src/app/overlay/sidebar.rs:209–226` 的任务状态以 `root: SessionRef` 为核心。

这套模型不能表达：

- 尚未分配 Worker 的 Ticket；
- 等待外部回复的 Ticket；
- 同一 Ticket 对应多个 Assignment；
- 前后两次恢复运行由不同 Session 承担；
- Worker 已执行成功但外部渠道尚未交付；
- 已暂停、待审批或待人工介入的任务；
- 已经归档的 Ticket。

因此，不能把 Ticket 直接伪装成 `AsyncTaskItem::Agent`，也不能从 `SessionStatus` 推导业务任务完成。

### 3.3 L1 是否足够？

结论：

- **首期工单浏览与有限操作：L1 足够。**
- **长期任务中心体验：仅有两个临时 Overlay 不够。**
- **不必因此直接跳到 L2。**

可大致分成两个层次。

#### 近期 L1 最小闭环

```text
/tickets

Ticket 列表
 ├─ 任务标题
 ├─ 状态与优先级
 ├─ 最近进展
 ├─ 待人工介入标记
 └─ 可用动作

Ticket Detail
 ├─ 目标与授权
 ├─ 当前 Assignment
 ├─ 关联 Thread
 ├─ 进展与阻塞
 └─ 查看执行 / 暂停 / 接管 / 回复
```

可复用：

- `Sheet`
- `FilterList`
- `Markdown / KeyValue`
- 限定动作 ID
- 稳定对象 ID 选择恢复
- 现有 Session 导航和返回栈
- 原生工具审批

#### 长期 L1 需要增加结构化协议能力

建议引入：

1. **独立动态业务视图状态**：不依赖某个已打开 Session。
2. **Host/服务范围的 Sidebar 或全屏入口**：允许没有选中 Session 时打开。
3. **版本化快照与轻量失效通知**：至少支持重连后的权威拉取。
4. **跨目标导航动作**：经受信任方法解析到具体的 `SessionRef` 或 Ticket。
5. **有限结构化输入表单**：人工回复、补充目标和授权确认。
6. **批量概览与待介入计数**：避免用户必须逐个进入 Session 才知道有任务需要处理。

所需的 TUI 改动属于产品基础导航与状态模型演进。无需允许 Harness 随意执行原生 Ratatui 绘制逻辑。

### 3.4 需要明确“查看”和“接管”的区别

**严重度：High**

建议：

```text
查看 Worker
    → 打开执行历史与实时状态
    → 保持原自动化控制身份

接管 Worker
    → 校验 ticket_revision / assignment_attempt
    → 原自动化调度权失效或暂停
    → 对齐 Host 当前执行状态
    → 人工取得指定范围控制权
    → 可显式恢复自动化
```

不能将“打开 Session 页面”直接视为接管，也不能将一次 `steer` 视为完成所有权转移。

还必须处理以下竞态：

- 用户操作时 Assignment 已更换；
- Watchdog 同时发起恢复；
- 旧 Worker 在暂停后迟到返回；
- 用户已修改授权，原模型仍持有旧授权；
- 宿主重启后原 Session 身份与运行代次改变。

面板操作应携带业务对象身份、预期版本与具体执行代次。普通 Host 控制操作仍使用原有明确目标与 Turn 身份。

### 3.5 动态状态不宜继续拖到 Phase 2b

当前 `HostRuntime::can_operate()`：

`src/app/state.rs:134–136`

```rust
self.client.initial_info().can_operate && self.remote.is_none()
```

它依赖初始连接资格和本地 remote 状态。

`Host SPEC.md:1964–1968` 又明确：

- `control.occupied` 只表示有人拥有操作资格；
- 它不表示当前连接可以写；
- `control.revision` 只用于排序共享控制状态。

所以仅替换为监听 `host.state.control.occupied` 也不正确。

Super-agent 服务化部署需要当前连接的权威操作资格以及具体目标可执行动作。建议将共享控制状态与本连接权限清楚拆开，同时保留服务端每次业务操作的权威校验。

### 3.6 全量事件订阅存在规模问题

**严重度：High，属于可预见的容量风险，尚未做压力实测。**

`src/app/tasks/catalog.rs:175–195` 在 Host 范围订阅：

- State
- Output
- Completion
- Message
- Interaction

`src/app/tasks/session.rs:20–43` 又对打开的 Session 订阅对应类别。

Host `observation.rs:397–454` 的订阅采用 `mpsc::unbounded_channel()`，发布时会向匹配的订阅者复制事件。

在多个后台 Worker 同时生成模型流和 Shell 输出时，所有后台输出都可能进入 Host 级订阅路径。

建议：

- Ticket 状态使用独立的轻量失效通知；
- Host 全局观察优先使用控制状态、摘要、完成和人工交互；
- 高带宽原始 Output 仅订阅当前打开或明确关注的 Session；
- 其他 Agent 卡片所需信息通过有限摘要或按需查询取得；
- 慢消费支持有界缓存、明确缺口与重新同步；
- 不允许 Orchestrator 把实时事件流当成持久业务日志。

现有 TUI 中哪些 Agent 卡片依赖全局 Output，应在实际改造时逐条迁移，不能直接删除已有订阅并降低行为保证。

---

## 四、外置 Orchestrator 与 L1 面板的数据流如何理顺

这里建议给出两个可行模式，并明确一个首选方案。

### 方案 A：Host 作为有限的 L1 业务投影代理（近期首选）

```text
TUI
 │
 │ harness.state.get / harness.call
 ▼
Host 中受信任的 Super-agent Harness Adapter
 │
 │ 有限领域查询、操作意图
 ▼
Orchestrator API
 │
 ▼
Orchestrator SQLite
```

与此同时：

```text
Orchestrator → Service HostClient → Host Session / Turn
```

约束：

- Harness Adapter 不直接读取 SQLite 文件；
- 不在 Host 持久化完整 Ticket 状态；
- 不自行生成 Ticket 业务 revision；
- 使用 Orchestrator 的权威 revision；
- 不允许 Harness 在 Host owner 锁内等待外部服务；
- 业务动作权限由 Orchestrator 校验，实际 Host 操作继续接受 Host 授权检查；
- Orchestrator 不可用时呈现失败或已过期状态，不能显示空列表。

这个模式允许 TUI 保持单一 HostClient 入口，保留 v3 协议 UI 的核心设计。

**需要修改文档中的一句核心定义：**

当前 §2 写成“Host 为某个 Harness 的持续变化业务状态附带 revision”。

应改为：

> 动态业务状态由其权威所有者生成 revision。Host 对内置 Harness 可以直接拥有并生成 revision；对外部业务服务只转交其权威状态、身份与 revision，负责受限协议投影和访问控制。

如果 Orchestrator 的业务数据库重建或切换实例，还应引入对应的状态域身份或 generation，不能仅通过一个单调计数器跨所有服务实例比较新旧。

### 方案 B：TUI 同时连接 Host 与 Orchestrator（长期可选）

```text
TUI
 ├─ HostClient → Session / Turn / 审批 / 历史
 └─ OrchestratorClient → Ticket / Mandate / 交付
```

优点：

- 工单业务不需要经过 Host；
- 可独立演化成任务控制台；
- Orchestrator 在 Host 故障时也能呈现任务与恢复进度。

代价：

- 双连接认证与生命周期；
- 双服务故障组合；
- 跨连接导航身份；
- `/remote` 的能力传递；
- TUI 开始依赖具体业务服务。

建议首期使用方案 A。等任务中心确实需要在 Host 不可用时独立运行，再评估方案 B 或由独立服务网关聚合协议。

### 无论采用哪个方案，都要消除以下重复实现

1. Orchestrator 负责 Ticket 状态，Host 不再维护第二份 Ticket 状态机。
2. Host 负责 Turn 执行，Orchestrator 不根据字符串输出自行推算 Turn 终态。
3. 工具调用走统一受控领域服务，不同时维护另一套可直接写数据库的特殊通道。
4. UI 不把业务查询失败显示为“目前没有任务”。
5. Ticket 已完成、Worker Turn 已完成、渠道已成功交付是不同的业务事实，分别表达。

---

## 五、对 v3 架构文档的具体修订建议

### 5.1 保留四轴，但将 Orchestrator 的位置写清楚

现有四轴没有根本问题：

1. Execution & Environment SPI
2. Workflow Harness
3. Ingress / Trigger / Channel
4. Governance & Telemetry

但当前 §4.3 对跨 Session 编排只在 3B 场景中提及，并未真正进入核心拓扑和阶段门槛。

**建议正式定义 Orchestrator 为位于 Host 外侧的应用级领域控制器，依托轴 3 的标准客户端与服务主体契约使用 Host。**

它可以与 Ingress 同一工程、同一部署包或同一进程，但职责仍有区别：

| 组件 | 职责 |
|---|---|
| Ingress | 连接外部世界，接收、验证、规范化事件 |
| Orchestrator | 持久化决策、工单、订阅、调度、恢复、业务授权 |
| Channel | 将交付意图转换为具体渠道动作 |
| Harness | 为特定 Agent 提供领域能力和交互投影 |
| Host | 可靠执行与资源权限边界 |

无需为了这一目标机械增加第五条内核扩展轴。应避免把跨 Session 的完整业务状态机当成普通 Webhook Adapter 的附属功能。

### 5.2 立即修订的章节

| 文档章节 | 当前问题 | 建议修正 |
|---|---|---|
| §1 已确认约束 | 单人工端前提正确，但未定义自动化主体和常驻实例 | 增加人工与服务主体共存、Embedded / Attached 部署 |
| §2 版本化状态 | 假定 Host 总是业务状态所有者 | 允许外置权威状态源，保留其 revision 和 generation |
| §3.2 三层安全 | 主要约束 Harness 包本身 | 加入任务授权、委派继承、执行环境与实际副作用边界 |
| §3.3 首期协议 | 4 方法不足以承载动态任务中心和可信领域工具 | 保留通用四方法，另列自动化服务需要的最小能力 |
| §3.3 Phase 2a | ToolPolicy 安全门槛排得偏晚 | 实施无人值守工具前完成，未满足的后端明确不可用于自动化 |
| §3.3 Phase 2b | 动态状态暂缓 | Super-agent 近期作为独立必需项 |
| §3.3 Phase 2c | 扩展 KV 容易被误用于工单数据库 | 明确 Orchestrator 数据不进入 Host Harness KV |
| §3.3 Phase 2d | MCP Client 与外部插件等混合 | 先实现受信任领域工具桥，通用 MCP 与插件后置 |
| §4.2 | “微内核只需补齐一个 Service Principal” | 限定为简单监听器场景；完整自动化还需交付、身份、作用域与生命周期契约 |
| §4.3 3B | 跨 Session 编排定位不够正式 | 增加 Orchestrator 权威域、事务边界与故障恢复方案 |
| §4.3 四轴图 | 侧重四类扩展，缺实际服务所有权 | 增加常驻服务、外置业务库、TUI 接入及反向工具查询 |
| §5 阶段路线 | 先静态 Harness UI，后服务主体和授权 | 单独增加面向 Super-agent 的优先交付路线 |
| §6 Backlog | 沙箱整体后置 | 将无人值守 Shell 所需的最低执行隔离前移 |

### 5.3 建议正式增加的设计不变式

1. **一个业务事实只有一个权威所有者。**
2. **消息来源、消息优先级、行动授权相互独立。**
3. **未受信任的输入不能直接扩大任何能力。**
4. **子委派、后台 Job 和恢复操作不得突破原任务授权。**
5. **输入已接受、已持久化、已绑定、已执行和已交付分别可观察。**
6. **超时、断线和缺少回执不得被解释为任务没有执行。**
7. **保存历史不等价于恢复执行，恢复必须建立新的受控执行尝试。**
8. **任务完成、模型完成、外部交付完成分别表达。**
9. **所有后台工作必须有明确所有者、清理与故障状态。**
10. **人工控制通道不能被自动化资源耗尽阻塞。**
11. **自动化服务失效不能使旧 Worker 继续无限期拥有写权限。**
12. **独立 Ticket 视图不得依赖活跃 Session 或 Team scope 才能存在。**

---

## 六、建议重新排序的实施路线

不建议删除 v3 的通用 Harness 路线。建议将其分成通用扩展基础与 Super-agent 产品主线，交叉复用。

### Phase S0：常驻服务与权限边界

**首要目标：人工控制台和自动化执行可以安全共存。**

Host：

- 区分人工 operator 与 Service Principal；
- 自动化消息的可信来源；
- Session 级受限读写权限；
- Headless 审批策略；
- 当前连接权威控制资格；
- 执行配置、权限及委派继承的基本约束；
- 对未实现统一授权的后端禁止自动化执行。

TUI：

- Attached 模式；
- 断开与关闭服务分离；
- 修复 `can_operate()`；
- 重新建立连接与 Host incarnation 切换。

文档：

- 修订数据所有权与部署模式；
- 明确恢复与副作用边界。

**退出门槛：**

TUI 可连接和退出，后台工作继续；服务主体不能取得人工操作权或读取越权会话；自动输入不会伪装为人工输入。

### Phase S1：最小可靠 Orchestrator

**首要目标：一个外部事件能够形成可恢复的独立任务。**

Orchestrator：

- SQLite 单一领域写入路径；
- Trigger / Thread / Ticket / Assignment；
- Fast Path；
- Router 批次决策；
- 独立持久 Worker Session；
- Worktree 管理；
- Thread Subscription；
- Effects / Outbox；
- 交付、恢复与对账。

Host：

- 最小服务交付与执行身份关联；
- 可靠查询绑定和结算事实；
- 未完成执行历史与故障的区分；
- 最小受信任领域工具注册；
- 在此范围内的统一授权。

首期只需要一种真实 Source 和一种渠道，就可以验证完整闭环。

**退出门槛：**

在 `session.create`、`message.send`、输入绑定、工具执行和渠道交付的关键窗口进行故障注入，证明任务不会被静默丢弃或未经核验地重复执行。

### Phase S2：任务中心与低打扰人工控制

- Ticket 列表、详情、动态 revision；
- 待人工介入项；
- 多 Session 导航；
- `orchestrator_read` 与分页召回；
- 真实授权范围展示；
- 查看、暂停、接管与恢复；
- 失效通知与权威快照；
- 缩减不必要的全局高带宽输出订阅。

**退出门槛：**

用户无需记住 Agent 和 Session 身份即可处理任务；旧视图、迟到结果、恢复重派不会导致操作错误目标。

### Phase S3：异步 ReAct 与持续自治

- 正式 Job 生命周期；
- Shell 等待后转后台；
- 完成后 Session 唤醒；
- Worker 资源预算和人工预留；
- 嵌套 Team 使用；
- 独立 Watchdog；
- Watchdog 观察进度、受控恢复与告警；
- 多渠道交付及投机任务。

**Watchdog 的独立性需要特别强调：**

运行于同一 Host 的定时 Session 可以检查 Worker 的行为和进度，却无法独立处理整个 Host 进程失效。

建议区分：

- 外部进程健康监督、服务重启与告警；
- Host 内由独立受限 Agent Session 执行的语义进展审查。

语义 Watchdog 的规则调整和恢复动作仍须受控，不能赋予其无限制修改全局授权的能力。

### Phase S4：执行环境与云端解耦

- WorkspaceBackend；
- 端侧 Daemon；
- 远程 Job、Artifact 和文件操作；
- 可恢复 Session 存储抽象；
- 分布式执行租约与版本；
- 云端无状态 Loop。

该阶段属于长期平台化工作，不应阻塞近期单机任务系统。

---

## 七、建议作为正式验收门槛的回归场景

| 场景 | 必须满足的结果 |
|---|---|
| Router 忙碌时积压 100 条事件 | 按领域批次调度，避免 100 次独立推理；每条事件可追踪 |
| 人工消息与后台事件同时到达 | 来源正确，后台事件无法冒充人工指示 |
| 已订阅 Thread 的后续事件到达 | 不要求 Router 二次决策即可扇出；不得自动扩大权限 |
| `observe` Worker 请求写操作 | 在真实执行前拒绝，普通自动审批不可绕过 |
| 受限 Worker 委派更高权限 Agent | 子任务有效权限不超过获授范围 |
| 自动化路径调用 AGY MCP | 与 Native 同等授权门槛，未支持时明确拒绝进入该路径 |
| Host 接受消息后、绑定前崩溃 | 可识别未完成交付，不能静默消失 |
| Host 已执行但 RPC 回执丢失 | 不因简单重试产生第二次执行 |
| 上一 Turn 成功、当前 Turn 中途崩溃 | 不将上一轮 `last_outcome` 误作当前 Assignment 结果 |
| 已完成外部写入、确认前崩溃 | 先核验外部状态，不能直接重复写入 |
| 长命令运行时用户发送新请求 | 前台可在合理等待后继续推进；Job 由明确所有者接管 |
| 后台命令高持续输出 | 内存、日志大小及订阅积压受控 |
| 后台任务达到并发预算 | 人工控制与预留交互仍可执行 |
| TUI 退出或断线 | 常驻服务继续运行，重新连接后恢复权威快照 |
| Ticket 重新分配后用户点击旧面板 | 原子拒绝旧操作，不影响新 Worker |
| Watchdog 恢复与人工接管发生竞争 | 只有有效执行代次可以继续提交变更 |
| Orchestrator 查询故障 | 显示不可用或明确过期，不显示“没有任务” |
| Host / Orchestrator 相互调用 | 不持有 owner 锁或数据库事务等待对方完成长操作 |

这些测试应使用明确屏障、可控故障注入和确定性状态推进；避免依赖固定 `sleep` 制造时序。

---

## 八、最终裁决

### 对原始判断的逐项评价

| 原始判断 | 独立审查意见 |
|---|---|
| Harness 无法单独满足 Super-agent | **同意** |
| 外置 Orchestrator 是合理方向 | **同意，且应作为正式应用级权威层** |
| Host 不需要引入业务 SQLite | **同意，但必须解决跨边界交付和恢复事实** |
| Harness 承担角色、提示、工具和 L1 UI | **同意，需提前完成可信领域工具注册和动态状态接缝** |
| Service Principal 是必要设施 | **同意，必须包含作用域、来源身份、控制权与凭据生命周期** |
| Session 级 Mandate 是必要设施 | **同意，需要硬权限、执行隔离和委派继承共同保证** |
| 当前 Bash 需异步改造 | **部分同意；缺 Job 所有权，已有 Tokio 执行和 Session 唤醒能力** |
| 必须重构多级委派 | **不同意作为近期必需项；独立 Worker root 可以复用当前 Team** |
| 当前并发槽会被后台占满 | **需要修正；目前缺统一全局槽，Team 的 12 人限制是按 scope 生效** |
| Host 必须新增 Router 合批机制 | **近期不必；外置批次事务更合适，现有 Agent 通道也已有条件合批能力** |
| 重启后可由 Orchestrator 直接重派 | **不同意，必须先补执行身份、交付确认、对账及旧执行失效机制** |
| 云端无状态 Loop 可以延期 | **同意，但近期安全执行所需隔离不可整体延期** |
| L1 能撑起任务中心 | **基础展示和有限交互可以；常驻连接、全局导航与任务状态仍需 TUI 结构调整** |

**一句话总结：MiniCore 已具备成为 Super-agent 执行底座的主要 Agent Loop 能力。真正需要优先建设的是可靠的服务调用边界、不可绕过的任务授权、跨进程执行对账、后台工作的生命周期，以及独立于 Session 的任务控制台。**

只要这几项契约明确，Super-agent 的绝大多数领域复杂性都能留在外置 Orchestrator；四轴微内核可以继续保持精简，并支持未来不同类型的自主 Agent 产品。

---

**审查证据范围与局限：**本次以 `minicore-host 261573f`、`minicore-tui b2b2ecd`、TUI 当前未提交工作树和 `docs/harness-architecture.md` 为审查基线，核验了相关生产源码、部分现有测试断言及 Host 规范。DeepSeek 功能目标依据委派提供的已核验要求进行对标。本轮为只读架构与源码审查，未运行编译、测试、并发压测或崩溃注入，未修改任何仓库文件。上述故障窗口、权限缺口和队列语义有直接源码依据；具体性能上限、资源占用和重构成本尚需后续实测。

---

## 第二轮：最小可靠交付原语与研发主线重排收敛意见（原文）

## 1. 最小可靠交付：推荐方案 1 的收缩版，保留方案 2 的保守失败语义

**Host 负责提供可核验的执行事实，Orchestrator 负责可靠交付、重试、恢复和业务去重。** 这是我认为最符合 MiniCore 微内核原则的边界。

建议首期只增加三个原语：

| 原语 | Host 最小增量 |
|---|---|
| 创建身份锚点 | 仅允许受信任 Service Principal 在创建持久 Session 时携带 `dispatch_id`，与主体身份一起持久化，支持按作用域查询与原子防重复创建 |
| 输入身份关联 | 服务输入携带独立交付 ID，贯穿内存队列、绑定事实和已保存 `HistoryEntry::Input`，同一 Session 内原子检查重复受理 |
| 执行事实查询 | 联合现有 Session 队列、ActiveTurn、历史记录和 `TurnFinished`，暴露可核验的交付与执行事实，不建立通用 Receipt 数据库 |

**有三个细节必须强调：**

### ① 创建与投递分两步，首期不要依赖 `initial_message` 实现原子交付

再次核查 `agent/create.rs:362–405`，Session 发布成功后才调用 `session.send_owned(m)`，创建与发送本身已经具有两个独立的成功/失败阶段。

首期建议：

```text
Orchestrator 持久化 Assignment 与 dispatch_id
  → 创建带身份锚点的持久 Session
  → 确认并持久化 SessionRef 映射
  → 投递带独立交付 ID 的消息
  → 观察绑定及结算事实
```

创建丢回执时，可以通过身份锚点找回 Session，避免产生孤儿 Session。

创建身份的唯一性检查必须覆盖正在创建和已持久化的对象。仅提供先查询再创建的组合无法防止并发重复。

### ② `bound` 不等于已持久化，更不等于未记录就未执行

补充一处关键源码证据：

`session/runner/native.rs:40–64` 中，`accept_bound_inputs()` 将输入加入内存历史、将 Turn 标为 Running 后，就进入 Native 或 Harness 执行路径。这里没有独立的输入持久化确认屏障。

因此，如果想让 Host 重启后“查不到该交付 ID”成为允许安全重投的证据，必须明确增加以下不变式：

> 对要求可靠交付的服务输入，在任何可能产生不可重复副作用的执行前，必须确认可恢复的交付身份已经保存。

可以复用已有历史保存机制，不必新增队列数据库。Native、External Agent 和轮中服务输入均须覆盖相同保障。

如果首期暂时不建立该屏障，就必须接受方案 2 的保守限制：**缺少历史记录时仍可能是 `unknown`，不得自动重投。**

### ③ 不建议强行设计单一线性 `dispatch.status` 枚举

更适合 MiniCore 的是提供几项正交事实：

- `dispatch_id`、可信主体、目标 Session；
- 当前是否排队、是否已绑定及对应 `turn_id`；
- 输入是否已确认持久化；
- 当前是否存在活动执行；
- 是否存在持久终态；
- 所属 Host incarnation，以及历史读取是否完整成功。

由 Orchestrator 据此判断 `pending / running / interrupted / settled / unknown`。

这样可以准确表达“已经绑定但尚未持久化”“有历史输入但没有终态”“读取失败”等组合，避免把未知信息错误归类。

**明确不做：**通用消息队列数据库、通用 Operation 重放存储、Host 自动重试、Host 内置 Assignment 状态机。

现有普通 `OperationId`、`MessageId` 的非幂等语义保持不变。仅针对明确选择可靠交付的服务调用建立受限契约。

如果希望进一步压缩首期工作量，可以先交付方案 2 作为 S1a 验证切片；但必须在补齐上述身份锚点和执行前保存保证后，才能将 S1 宣称为支持无人值守的可靠恢复闭环。

---

## 2. 研发主线：完全赞同重排，明确以 Super-agent 闭环牵引

建议直接修改 `docs/harness-architecture.md` 的主路线，采用：

| 阶段 | 主线目标 | 同阶段交付的通用 Harness 能力 |
|---|---|---|
| **S0** | 常驻与权限边界 | 身份、能力协商、Headless、统一授权、Attached TUI |
| **S1** | 最小可靠 Orchestrator | 受信任领域工具注册、角色资产、Chain of Recall、可靠交付事实 |
| **S2** | 任务中心与人工接管 | 版本化动态投影、L1 List/Detail、有限动作、导航与恢复 |
| **S3** | 持续自治 | 异步 Job、完成唤醒、资源治理、双层 Watchdog |
| **S4** | 执行环境与云端解耦 | WorkspaceBackend、端侧 Daemon、远程执行和存储解耦 |

补充三点阶段约束：

- **S0 必须建立无人值守执行的最低安全边界。** 完整沙箱后端可以放在 S4，开放通用 Shell 所需的实际隔离能力不能拖到 S4。
- **S1 就应具备基本并发预算、故障恢复和外部进程健康监督。** S3 再完善精细资源治理与模型驱动的语义 Watchdog。
- **S1 的首个标杆 Harness 就使用 Super-agent 自身的真实 Router / Worker 领域工具。** S2 用真实 Ticket 面板验证 L1 动态 UI。静态模板目录、通用 Hook、第三方插件和全面 External Agent SPI 正名均可独立推进，无须成为关键路径。

最终建议可凝练为：

> **保留四轴架构，以 Super-agent 真实闭环决定建设顺序。通用 Harness 能力从真实业务需求中提炼；Host 只补可靠执行、授权、身份与生命周期原语；持久业务决策、任务调度与渠道交付统一留在外置 Orchestrator。**

我认可按这一收敛方向交付联合分析报告。
