> - **Source**: Explorer `deepseek-explorer` 原始调研报告（DeepSeek《Super-agent 设计探索》）
> - **Recorded**: `2026-12-14` · **Status**: Verbatim archive (raw sub-agent output)

# DeepSeek《Super-agent 设计探索》调研报告

## 一、出处、核验范围与结论

### 1. 出处与来源可靠性

《**Super-agent 设计探索：迈向更自主的 Agent 系统**》由 **DeepSeek Harness 团队**提出。据多处转载和同期报道，中文文章发表于 **2026 年 10 月 31 日**；署名致谢称，**Yujia Qiao**完成系统实现和文章写作，团队其他成员参与审阅讨论。英文标题为 *Exploring Super-agent Design: Towards a More Autonomous Agent System*。([m.ithome.com](https://m.ithome.com/html/1020615.htm?utm_source=openai))

| 来源 | 链接与本次核验情况 |
|---|---|
| **中文公众号原文入口** | https://mp.weixin.qq.com/s/zoS7GlReWPhfCjENGxXCdg 。多个独立来源将它指向该文；本次工具未能直接读取微信正文，因此无法直接核验公众号页面内容和元数据。([blog.mushroom.cv](https://blog.mushroom.cv/blog/deepseek-superagent-engineering-guide/?utm_source=openai)) |
| **英文官方 X 帖文入口** | https://x.com/DeepSeekHarness/status/2116857257245987236 。多个独立来源指向此帖，称其英文文章为中文原稿的机器翻译；本次无法直接打开 X 原帖。([robot.agientry.com](https://robot.agientry.com/en/articles/deepseek-harness-super-agent?utm_source=openai)) |
| **可读取的中文全文转载** | https://blog.eimoon.com/p/deepseek-super-agent-design/ 。页面声明转载自知乎 @DeepSeek，包含第 1—9 节、致谢及配图；本报告以它和另一份全文转载交叉核对文章要点。([blog.eimoon.com](https://blog.eimoon.com/p/deepseek-super-agent-design/)) |
| **DeepSeek 官方原型仓库** | https://github.com/deepseek-ai/dsh-superagent-prototype 。README 明确说明：这是研究原型，公开版与内部版本及文章描述不完全一致，部分文章设想尚未实现。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/README.md)) |
| **原型固定快照** | https://github.com/deepseek-ai/dsh-superagent-prototype/commit/6337fc823ce20251c8de8085948165c81aaa701e 。下文原型细节按该仓库文档与对应提交说明；本次未下载运行或复测。([github.com](https://github.com/deepseek-ai/dsh-superagent-prototype/commit/6337fc823ce20251c8de8085948165c81aaa701e)) |

**来源提示：**有一份中英转载把“微信公众号中文原文”链接指向另一个微信地址；同一地址在独立的抓取工具示例中被称作微信投诉指南。因此，本报告采用被多个来源交叉指向的 `zoS7...` 地址，并保留“本次未直接读到微信正文”的限制。([aiday.qingxai.com](https://aiday.qingxai.com/blog-exploring-super-agent-design))

### 2. 核心结论

文章讨论的是一套**面向持续在线、多任务和团队协作的 Agent 系统架构**。它的出发点是：单任务 Agent 越来越能自主执行后，人需要跨多个 Session 派活、切换上下文、追踪进度和验收结果，**人的注意力逐渐成为多任务吞吐瓶颈**。

Super-agent 的目标，是让用户在 IM、GitHub 等日常工作环境中面对一个连续的协作者，由底层系统处理跨会话上下文、并发执行、事件路由与恢复。文章明确将其定位为**工程架构探索**；官方原型也有单独的实现边界。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

---

## 二、原文的问题定义与完整顶层架构

### 1. 四个目标特征

原文将 Super-agent 归纳为四项基础特征：

1. **连续**：跨 IM、GitHub 评论等入口保持同一个协作者的体验。用户在不同渠道修改同一任务的要求时，系统应能理解关联。
2. **高效**：既能快速响应交互，也能并行推进多个复杂任务；后台长任务不应阻塞新的指令。
3. **主动**：持续观察环境事件，在值得处理时行动；没有需要时保持安静。
4. **持久**：持续在线、接入真实工作环境，并能从长期运行中的异常恢复。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

文章观察到，一个人通常只能同时跟进约 **3—5 个活跃 Session**。这是一项团队经验观察，并非普遍的人类认知上限实验。文章还指出，单靠 CLI、MCP 或连接器把外部消息送进一个本地 Session，仍可能受到同步阻塞、上下文混杂和设备离线的限制。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

### 2. 原文明确列出的五块架构

| 原文章节 | 架构模块 | 主要职责 |
|---|---|---|
| §2 | **Router / Worker 双层架构** | 兼顾全局连续性与多任务并发 |
| §3 | **事件驱动** | 过滤、路由环境事件，组织上下文并支持提前行动 |
| §4 | **面向人的交互** | 异步 ReAct 和符合不同渠道习惯的输出 |
| §5 | **计算、状态与执行环境分离** | 支持持续在线、恢复和跨设备接入 |
| §6 | **外部 Watchdog** | 监控基础设施故障及任务是否实质推进 |

以下是依据原文整理的数据流示意；具体队列和接口属于实现选择：

```text
IM / GitHub / 邮件 / 日程 / CI 等事件
                  │
                  ▼
       程序层过滤 → 语义层判断
                  │
      ┌───────────┴────────────┐
      │                        │
  新任务/跨任务协调         已订阅 Thread
      │                        │
      ▼                        ▼
常驻 Router ──创建/分派──► 一个或多个 Worker
  全局上下文                  隔离任务上下文
      ▲                        │
      └──────关键状态与结果─────┘
                  │
                  ▼
          对应渠道的人类交互

横向支撑：异步工具调用、按需上下文召回、
         持久化状态、执行环境接入、外部 Watchdog
```

原文将 Session 视为系统实现细节，用户界面的一个会话或工作渠道可以对应底层多个执行 Session。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

---

## 三、原文架构：组件职责、运行机制与数据流

### 3.1 Router：全局连续性、交互与任务分派

**Router 层是常驻的全局协调层。**它汇总跨任务信息和决策，承担全局序点、协调点与记忆的作用；设计上保持轻量，主要负责人类交互、分派新任务及跨任务协调，不亲自处理具体工作。文章甚至提出 Router 可以不配 Bash 工具。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

几个关键取舍：

- **逻辑层不限定实现数量。**双层指职责分层；Router 内部将来也可以有多个 Session 或部分程序逻辑。
- **当前采用一个常驻 LLM Session。**新事件在上一轮推理期间积压，下一轮合并注入，形成自动批处理。Router 往往长输入、短输出，文章认为在一定范围内批量 prefill 的成本增长慢于事件数增长。
- **轻量模型可行。**文章称 Router 的任务通常比想象中简单，实践中较轻模型可能兼顾速度与效果；Worker 对执行质量负责，通常需要更强模型。
- **分片存在代价。**Router 水平切分可以提高吞吐，也会削弱分片间记忆和上下文的连续性；何时切分、怎样切分仍是开放问题。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

文章将这一设计与常见 Agent Team 区分开：Team Lead 往往深入拆解一个复杂任务；Super-agent Router 主要判断**多个任务之间**的关系和归属，不必介入每个任务的内部步骤。

### 3.2 Worker：隔离并发和单任务执行

Worker 层由执行具体工作的 Session 组成：

- 每个 Worker 有独立上下文，专注推进单个任务，挂载完整的工作工具。
- 多个 Worker 可并行，避免不同任务中间细节相互污染。
- 按**文章描述的架构**，Worker 的推理和工具调用不直接输出到外部渠道，关键结论上报 Router，由 Router 统一与用户交互。
- Worker 内部仍可创建 Subagent，甚至本身是一个 Agent Team；这些内部细节对 Router 保持透明。
- 同层 Worker 一般不直接通信。若它们共享同一个 PR 等工作环境，可以订阅相同 Thread，通过共同接收后续事件发现交集；少量跨任务协调由 Router 中转。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

**工程边界：**共享事件使 Worker 有机会发现冲突；原文没有据此证明共享文件写入、代码合并或冲突解决具有原子性或强一致性。

### 3.3 Trigger、两级过滤与 Thread 订阅直通

原文将群聊消息、邮件、日程提醒、代码评论、CI 结果等环境事件称为 **Trigger**。持续观察 Trigger，是系统能够主动工作的输入基础。

#### 两级过滤

1. **程序层 Fast Path**：根据来源、群组、白名单、机器人身份等确定性条件，快速决定忽略、仅响应明确请求，或作为候选事件。
2. **语义层 Slow Path**：将候选交给 LLM，结合上下文和提示词中的策略判断是否行动。自然语言策略也成为人类调整行为的扩展点。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

#### 订阅和直通

同一个 GitHub PR、IM 话题或邮件往来可形成一个 **Thread**：

- Thread 的初始事件可以经 Router 创建 Worker。
- Worker 订阅 Thread 后，后续事件由程序直接扇出给订阅的 Worker，避免 Router 每次调用工具中转。
- 若后续事件超出任务范围，Worker 可取消订阅或交回 Router 重新分派。
- Router 仍可观察事件以保持全局状态，但主要判断尚无归属的新事件。
- **Thread 与 Worker 是多对多关系**：一个 Worker 可追踪多个相关 Thread；一个 Thread 也可通知多个 Worker。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

这套机制将**需要语义判断的新工作**和**归属已知的后续事件**分开处理，以减少全局 Router 的重复推理负担。

### 3.4 上下文：Inline & Spill 与 Chain of Recall

文章把模型上下文窗口视为有限 Cache，描述两种互补操作：

- **Inline**：将近期高概率需要的信息直接放进上下文，减少工具调用往返。
- **Spill**：完整内容保留在窗口外，窗口内只放摘要、有限长度内容和读取入口；模型需要时再取回。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

原文给出的组织方式包括：

1. 从对象 ID 和摘要开始；
2. 根据局部性内联紧密关联对象 ID、附近消息、被回复消息、评论邻居和短预览；
3. 长内容超过预算时截断，并提供继续读取的入口。

在此基础上，**Chain of Recall（链式召回）**为 Trigger、Thread、Worker Session 等对象赋予唯一 ID，让返回对象继续携带下一跳的引用和摘要。模型可以从当前消息出发，逐步读取所在 Thread、相关 Worker 和另一个相关代码评审 Thread，而不必预先把完整历史塞进窗口。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

这是一种**沿对象引用按需展开的检索机制**。原文同时承认，它主要缓解近期任务及会话历史的召回；跨月及更长周期的长程记忆仍是瓶颈。文章没有给出完整的向量数据库、记忆衰减、自动记忆巩固或学习算法规范。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

### 3.5 投机执行：用后台计算减少人等待

文章借用计算机系统的**投机执行**思路：尚不确定人是否会采用结果时，依据环境信号先在后台处理；有价值时交付，否则丢弃。

原文给出两个例子：

- 会议邀约到来后，先检查日程冲突、收集背景、准备回复草稿，供人确认。
- 内部用户群出现问题反馈时，先静默复现和寻找修复；确认问题且有简单修复方案时才交付，否则保持安静。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

这是文章描述的策略与内部实例行为，不能直接推断公开原型具有完整的投机执行生命周期和交付门控实现。

### 3.6 异步 ReAct 与多渠道交互

文章中的异步 ReAct 将耗时命令和子任务调用改为 `start()` / `stop()` 形式：

1. `start()` 返回已启动状态；
2. 任务在后台继续；
3. 前台 Session 不必等待后台结果，新输入在当前推理步结束后可被处理；
4. 后台完成后，结果以新事件送回 Session；
5. 必要时可调用 `stop()` 终止后台任务。

文章当时称，相关异步任务机制已在 DeepSeek Harness 中实现，但**尚未默认开启**；这是一项文章写作时的状态描述。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

渠道策略方面：

- **IM**：低打扰、简洁，主要在需要决策或交付时通知；文中举出的规则是单次回复不超过 100 词。
- **GitHub、邮件、文档**：可使用结构化、高信息密度内容，例如在 PR 中交代背景、修改和验证结果。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

### 3.7 计算、状态与执行环境分离

原文将三者分两步解耦：

1. **计算与状态分离**：推进 Agent Loop 的计算放在云端无状态容器；Session 等持久状态放入数据库。容器可被替换或重启，由持久状态支持连续性。
2. **计算与执行环境分离**：Loop 仍在云端，真实开发环境可留在设备上；端侧轻量 daemon 负责执行命令并返回结果，不持有会话状态。

这样设想的原因是，完整复制本地环境可能遗漏未提交修改、内网依赖、特定硬件和工具链；系统因此可按任务选择用户机器、云端机器或按需环境，设备重新上线后再执行依赖它的工作。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

文章明确引用 Anthropic 的“脑手分离”思路；Anthropic 原文将 Session、Harness 和 Sandbox 拆成可替换接口。DeepSeek 文章更强调接入可能间歇在线、带有本地修改和凭据的个人设备。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

**尚缺的细节：**文章没有完整指定云端到 daemon 的网络协议、设备认证、离线队列、权限委托或凭据隔离方案。

### 3.8 Watchdog：外部控制回路

原文描述的 Watchdog 是主系统之外的独立 Agent Session，由定时消息驱动：

- 检查 API 报错、状态恢复失败等基础设施问题；
- 使用模型判断 Worker 是否有实质进展、是否陷入无效循环或偏离目标；
- 遇到异常时介入修复，对偶发故障持续复查；
- 维护者可用自然语言询问故障，也可要求它在线调整提示词或触发规则。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

它比进程存活探测多出对**任务语义进展**的判断。原文没有给出该判断的准确率、误修复率，以及 Watchdog 修改规则时的完整权限约束。

---

## 四、原型仓库补充：可核验的工程机制

> 本节来自 **DeepSeek 官方公开原型文档**，用于回答文件、状态和接口问题。它们属于公开原型的设计与文档，不应自动归属于文章所述内部系统。本次未运行原型。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/README.md))

### 4.1 领域对象与工作流

原型将一次工作建模为：

```text
Source 产生 Trigger
  → Trigger 归属一个或多个 Thread
  → 已订阅 Ticket 接收后续上下文
  → 其他候选进入 Eval
  → Decision 接受工作时生成 Mandate + Ticket
  → Assignment 交给 Executor
  → 通过 Channel 交付或请求人工处理
```

| 对象 | 原型中的含义与关键约束 |
|---|---|
| **Source** | 事件来源；维护读取位置、来源身份和转换逻辑。原型支持 GitHub，可选飞书。 |
| **Trigger** | 带来源元数据的不可变事件；用于审计和幂等处理。 |
| **Thread** | 按时间组织的事件流；同一 Thread 同时最多运行一个 Eval，可有多个 Ticket。 |
| **Eval / Decision** | 对一批 Trigger 做确定性准入和语义判断；结果包括 `accept`、`stop`、`ignore`、`unavailable`。 |
| **Policy** | 版本化规则、来源身份白名单、机器人规则与主动接单模式。 |
| **Mandate** | 一项工作的授权依据，记录策略版本、范围、强度和匹配规则；扩大范围需要新的授权工作。 |
| **Ticket** | 被授权的工作单元，维护输入、渠道、订阅与派工。 |
| **Assignment** | Ticket 与某次 Executor 实例的绑定；生命周期独立于 Ticket。 |
| **Subscription** | Ticket 与 Thread 的多对多关系；为工作提供后续上下文。 |
| **Channel** | 回复和交付的写入侧，例如 GitHub 评论或飞书话题回复。 |

这些概念及其关系由官方 `001-domain.md` 明确列出。([github.com](https://github.com/deepseek-ai/dsh-superagent-prototype/blob/main/docs/001-domain.md))

### 4.2 授权与主动性：上下文不自动变成权限

原型文档将“收到消息”和“获得权限”分开：

- 已订阅 Thread 的事件可直接作为上下文送到 Ticket，**直通本身不授予新的行动权限**；Worker 仍受该 Ticket 的 Mandate 约束。
- Worker 对自己任务范围内的人类后续消息作处理；超出范围的消息可以交回，待没有 Ticket 再持有该消息时重新评估。
- 外部消息、评论和引用文档属于决策输入，不能自行更改宿主强制执行的白名单、规则和 Mandate。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/002-authorization.md))

对于推断出的主动工作，Policy 有三种模式：

| 模式 | 行为 |
|---|---|
| `off` | 不把推断事件作为主动候选 |
| `observe`，默认 | 做判断并记录“本来会接”，但不实际接单 |
| `auto` | 满足启用规则时可主动接单 |

明确的人类请求在各模式下均可工作。原型建议先审阅 `observe` 的记录，再决定是否切到 `auto`。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/002-authorization.md))

### 4.3 状态、持久化和故障恢复

按官方架构文档，原型使用一个 SQLite 文件：

```text
<stateDir>/orchestrator.sqlite
```

其表包括 `trigger`、`thread`、`ticket`、`decision`、`effect`、`outbox` 等；`disposition` 记录 Trigger 被过滤、评估、直通、交回或重新排队等去向。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/007-architecture.md))

关键工程机制包括：

- **单一领域写入路径**：`src/core/engine.ts` 中的 Engine 是 Trigger、Thread、Decision、Ticket、Assignment 的唯一写入者；命令内事务更新聚合。
- **持久化副作用队列**：`src/app/effects.ts` 在事务内登记副作用，提交后才执行；失败采用退避重试。
- **Outbox**：发送回执和待发送工作共同持久化；渠道关闭时消息等待，目的地永久不可达或不再监听时记录丢弃原因。
- **恢复**：主机重启后，中断的 Assignment 以恢复说明重新启动；说明要求 Worker 在重复外部动作前检查目录、Git 历史和 GitHub 状态。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/007-architecture.md))

文档也说明，部分旧记录当前没有删除机制，会随时间增长；它不应被理解为已经解决无限期状态管理。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/007-architecture.md))

### 4.4 执行目录、并发与异步任务

- 每个 Ticket 对应 Executor Session 和独立目录；默认工作根目录是 `<stateDir>/work`。
- 可配置 prepare 命令创建工作目录；文档举例使用 `git worktree`。准备失败会记录失败。
- Worker 前台 shell 命令在 **5 秒**后转为后台任务，使 Session 可在后续步骤接收消息。
- 并发限制按 Worker slot 管理；文档描述保留一个额外 slot 给人的消息或状态请求，避免新任务把人工跟进完全挡住。
- 后台 shell 或 Subagent 仍运行时，Ticket 保持工作状态；后台结束再唤醒 Executor。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/003-execution.md))

原型区分 `working`、`queued`、`idle`、等待人工回答、等待 review、`blocked`、`failed` 等状态；失败或阻塞有专门恢复路径。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/003-execution.md))

### 4.5 工具、技能与可扩展性

原型将核心逻辑和集成拆开：

- `src/app/runtime.ts`：组装依赖、启动和关闭；
- `src/core/engine.ts`：领域事务和状态变更；
- `src/sources/github.ts`、`src/sources/feishu.ts`：来源插件；
- `src/app/effects.ts`、`src/app/outbox.ts`：持久副作用与消息发送；
- `prompts/`、`skills/`：角色提示词、团队规则与来源技能；
- `docs/008-cookbook.md`：以示例说明如何增加一个 Source。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/007-architecture.md))

模型可通过 `orchestrator_read` 沿 `thread/<key>`、`trigger/<id>`、`ticket/<id>` 等资源路径分页读取对象。这与文章中“内联有限内容、保留引用、按需展开”的思想相呼应，但资源路径和具体长度上限属于**原型实现细节**。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/007-architecture.md))

原型的提示词可以覆盖团队沟通、Ticket 范围、交付要求和技能；文档强调，修改提示词不会改变代码强制执行的 gate、Mandate、工具检查与账号包装。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/004-prompts.md))

### 4.6 原文与原型的几个重要差异

1. **对外回复路径**：文章描述 Worker 汇报、Router 统一对外；原型文档中 Executor 有确认请求等应用工具，Engine 的 `reply` 路径也允许 Main Session 和 Executor 使用。不能把文章的输出拓扑当作原型全部交互细节。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))
2. **Router 工具范围**：文章说 Router 可以不配 Bash；原型 Main Session 仍可使用 `bash`、`read` 等工具，部分约束来自提示词及等待时间 guard。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/007-architecture.md))
3. **部署与 Watchdog**：文章描述云端 Loop、端侧 daemon 和监控任务进展的独立 Watchdog Session；原型部署文档描述本机 DSH profile、SQLite，以及在另一个 profile 中配置的每小时健康检查。不能据此认定公开原型完整实现文章中的跨设备云端架构和语义 Watchdog。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))
4. **安全隔离**：原型文档明确指出，Worker 以操作系统用户身份运行且具有较高访问权限；目录和账号包装不是进程隔离边界，建议使用只包含 Agent 凭据的专用系统账号。([raw.githubusercontent.com](https://raw.githubusercontent.com/deepseek-ai/dsh-superagent-prototype/main/docs/006-deployment.md))

---

## 五、原文实验与结果边界

### 1. 消融实验

文章使用群聊和 GitHub CI 合成消息流比较四种方案：

- Super-agent；
- 去掉 Thread 直通的 Super-agent；
- 中性委派提示的单 Session + Subagent；
- 优先委派提示的单 Session + Subagent。

每次约 **300 条消息**，其中约 **20 条工作请求**；每种方案运行 **5 次**。编码任务被替换为只消耗时间的工具，消息间隔和工作时长按 **1/4 缩放**，模型调用耗时使用真实值。因此它衡量的是该合成负载下的**调度与协作**，不衡量实际代码质量。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

| 指标 | 文章报告 |
|---|---|
| Super-agent 完成时间 | p50 **12.4 分钟**，p95 **15.7 分钟** |
| 单 Session + Subagent，中性提示 | 5 次运行均未委派；p95 **29.5 分钟** |
| 单 Session + Subagent，优先委派 | 5 次中 4 次委派；整体完成时间仍慢于 Super-agent，另 1 次形成长尾 |
| 去掉直通 | 完成时间基本不变；Router 决定数约增加 **30%** |
| 直通的 token 影响 | 单次读缓存 token 从约 **2,323 万**增至 **3,177 万**，约增加 **37%** |

文章的解释是：双层结构减少了主 Session 临场决定是否亲自执行带来的不稳定；直通在该负载中主要节省 Router 推理和 token，**没有显示完成时间改善**。多个独立 Session 也意味着更多 token 消耗。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

### 2. Router 批处理压力测试

Router 调用真实模型，Worker 使用 Mock；需要判断的 Trigger 从约 **1 条/分钟**增加到约 **40 条/分钟**：

| 指标 | 低负载 → 高负载 |
|---|---:|
| 平均 batch 大小 | 1.0 → 2.8 |
| 单次请求耗时 | 2.5 秒 → 3.9 秒 |
| 单个决定分摊推理时间 | 6.4 秒 → 1.6 秒 |

文章据此认为，在测试范围内积压合批可以提高有效吞吐；这不是用户端响应延迟、生产容量、决策准确率或任意模型表现的保证。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

---

## 六、开放问题与未被原文证明的能力

原文明确留下四组问题：

1. **架构扩展**：Router 何时分片、如何划分上下文，以及高耦合任务中 Worker 何时需要直接通信；还可探索针对事件判别、批量分派、上下文召回的模型与系统协同设计。
2. **长期记忆**：引用图和链式召回有助于近期历史检索；跨月及更长周期仍是主要瓶颈。
3. **人机协作与 A2A**：如何呈现不再与底层 Session 一一对应的任务，让人中途介入，以及多个权限边界不同的 Super-agent 如何安全通信，均需继续探索。文中 A2A 是 Agent 间通信的通称，未指定某个协议。
4. **安全与隐私**：外部事件扩大提示词注入面；云端 Loop 连接多个保存私有代码、数据和本地凭据的设备，会扩大被攻破后的影响范围。文章指出还需要让 Agent 在不接触凭据本身的情况下使用凭据，但没有给出完整闭环方案。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

关于**自主演进与 Harness 精简**，文章的可核验内容主要是：Router 职责收窄、语义策略可配置、Watchdog 可协助调整提示词和触发规则，以及内部实例参与 Harness 自身迭代。文章没有因此证明存在自动修改权重、自动生成并评测策略、长期自主学习闭环，或一套已经解决安全问题的自我进化系统。([guobug.github.io](https://guobug.github.io/posts/2026/11/01/deepseek-harness-super-agent-architecture/))

## 七、最终判断

这篇文章最具体的贡献，是把持续协作问题拆成一组可讨论的系统机制：**全局协调与隔离执行分层、事件过滤与订阅直通、引用式上下文召回、异步交互、状态/环境解耦，以及外部恢复回路**。公开原型进一步提供了 Policy、Mandate、Ticket、Assignment、SQLite、Effects 和 Outbox 等可检查的工程实例。

应保持三个证据层次：

- **文章描述的架构与内部实例**：通过可读取的中文全文转载交叉还原；微信和 X 原帖本次未能直接读取。
- **官方公开原型**：可直接阅读仓库与文档，但与文章及内部实现不完全相同。
- **实测效果**：原文实验是小规模合成调度实验；本次未运行代码、未复现实验，也未验证生产安全性。
