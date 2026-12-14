> - **Source**: Explorer `industry-bench` 原始调研报告（Agent Harness / Plugin / UI Extension 行业对标）
> - **Recorded**: `2026-12-14` · **Status**: Verbatim archive (raw sub-agent output)

# Agent Harness / Plugin / UI Extension 行业对标

**调研范围**：截至 **2026 年 12 月 14 日**可访问的一手官方文档与源码。以下 MiniCore 部分是基于行业模式的设计建议；本子任务未审计三个仓库的实际实现，也未运行相关产品。

## 一、主要结论

1. **Harness 的行业含义通常涵盖运行时。** Anthropic 将 agent loop、工具、上下文管理和 guardrails 都称为 harness；OpenAI 也将会话状态、工具执行、沙箱和审批纳入 Codex harness。因此，MiniCore 可以把内部架构拆为“Core Runtime/Host + 工作流 Harness/插件”，但应将它明确表述为**项目内部的分层定义**，而非业界对 Harness 的唯一标准定义。([claude.com](https://claude.com/resources/articles/harnessing-claudes-intelligence?f80ce999_sort_date=desc&fcdaa149_sort_date=desc&lang=us))
2. **打包、执行隔离、UI 扩展是三个独立维度。** 一个插件包可以同时包含声明式资源、后端功能和不同前端的可选实现；它不必对应一个动态库，也不必要求每个前端执行相同代码。
3. **跨 TUI/Web 应先共享语义与协议，再按需扩展原生 UI。** Pi 的通用交互经 RPC 转发，自定义终端组件只在 TUI 工作；OpenCode 则允许一个包包含分别运行的 server、TUI、GUI 和 RPC 契约。这两种模式可以组合。([raw.githubusercontent.com](https://raw.githubusercontent.com/earendil-works/pi/main/packages/coding-agent/docs/rpc-extension-ui.md))
4. **插件可配置策略，Host 必须保持安全执行边界。** 第三方插件、脚本或工具能否执行，以及实际资源权限，取决于运行环境和授权；进程分离、WASM、声明式 manifest 各自解决不同问题，均不能单独证明整体安全。

## 二、产品架构对照

| 方案 | 打包与运行形式 | 对 MiniCore 有价值的边界 |
|---|---|---|
| **Claude Code** | 一个插件可组合 skills、agents、commands、hooks、MCP/LSP server 等；插件有命名空间和配置入口。Hooks、MCP/LSP 后面可以是可执行程序。 | 将工作流知识、外部工具和生命周期行为作为可分发资源，保留核心 agent loop、权限和会话能力；插件启用配置和敏感配置有明确归属。([code.claude.com](https://code.claude.com/docs/en/plugins/manifest-reference)) |
| **Pi** | TypeScript 扩展运行在 Pi 进程内，可注册工具、事件、命令、快捷键、provider、MCP server、自定义 TUI 和工具渲染；Pi package 将扩展、skills、prompt templates、themes 组合分发。 | 低门槛、深度 TUI 扩展与 headless 能力并存；代价是扩展拥有 Pi 进程的操作系统权限，只应加载可信代码。([raw.githubusercontent.com](https://raw.githubusercontent.com/earendil-works/pi/main/packages/coding-agent/docs/extensions.md)) |
| **OpenCode** | 当前公开的 build 文档允许一个 npm 包分别导出 server、TUI、`gui-experimental` 和 RPC 契约。Server 实现 tools/hooks/agents；TUI 部分可注册命令、routes、slots、Markdown renderer；RPC 定义方法、事件及 schema。 | **最接近“一个业务插件，后端和多个 UI 可选参与”的直接先例。** GUI 文档针对 OpenCode Desktop，不能据此推断任意浏览器 Web 客户端也能加载同一 GUI 插件。([opencode.ai](https://opencode.ai/docs/build/plugins/)) |
| **Codex** | 插件可组合 skills、MCP server、可选 UI 和生命周期 hooks；app-server 面向丰富客户端提供 thread、turn、审批和事件协议。 | 服务端 agent 与不同产品界面可以复用一条会话/执行路径；插件安装也不等于 hook 已获信任。([developers.openai.com](https://developers.openai.com/plugins/concepts/plugins?trk=article-ssr-frontend-pulse_little-text-block)) |
| **Zed** | 声明式资源与 Rust→WASM 扩展共存；WIT 定义 host/extension 边界，Wasmtime 执行组件，宿主按 capability 控制进程执行、下载等操作。 | WASM 适合需要动态加载和隔离的扩展，但权限取决于暴露的 host API。Zed 的模型不能证明其已提供任意 TUI 或可视组件插件 API。([zed.dev](https://zed.dev/docs/extensions/developing-extensions?utm_source=openai)) |

### 需要更新的版本事实

- 用户提到的 Pi 旧包 `@mariozechner/pi-coding-agent` 已弃用；当前官方源码包名是 **`@earendil-works/pi-coding-agent`**，检索时仓库 `package.json` 为 **1.10.0**。当前官方扩展文档也已包含注册 MCP server 的 API；不宜沿用旧资料中“Pi 完全没有 MCP 支持”的描述。([raw.githubusercontent.com](https://raw.githubusercontent.com/earendil-works/pi/main/packages/coding-agent/package.json))
- Zed 当前发布规则称：agent server 与 slash-command extensions 已弃用且不再接收新投稿，agent 推荐进入 ACP Registry；MCP server extensions 正迁往 MCP Registry。历史 WIT 定义仍可包含相应接口，不代表应将它们当作新的推荐分发路径。([zed.dev](https://zed.dev/docs/extensions/publishing/prerequisites))
- Codex app-server 文档将 WebSocket transport 标为**实验性、不受支持**；跨机器部署需另外处理认证和 TLS。([learn.chatgpt.com](https://learn.chatgpt.com/docs/app-server))

## 三、Pi：深度 TUI 与非 TUI 的具体分界

| 模式 | 扩展 UI 行为 |
|---|---|
| TUI | 支持原生 `ctx.ui.custom()`、组件、键盘输入、widgets、工具调用/结果渲染等。 |
| RPC | `select`、`confirm`、`input`、`editor` 转成带 ID 的请求/响应；通知、status、文本 widget 等可单向转发。`custom()` 返回 `undefined`，组件工厂不能跨 RPC 使用。 |
| JSON / print | 扩展仍可运行；UI 方法无交互能力，不能要求用户回答。 |

一个容易误用的细节：**RPC 模式的 `ctx.hasUI` 为 `true`**，因为它能处理通用对话框；要使用终端专属组件，必须判断 `ctx.mode === "tui"`。([raw.githubusercontent.com](https://raw.githubusercontent.com/earendil-works/pi/main/packages/coding-agent/docs/extensions.md))

**设计归纳**：插件的工具、状态和生命周期逻辑应独立于其渲染器；通用交互提供跨端协议，原生组件作为可选增强。对必须获用户确认的操作，应明确表达“不支持、取消、超时或等待”，不能把缺少 UI 自动视为同意。

## 四、多前端 UI 扩展模式

| 模式 | 已核验能力 | 对 Ratatui + Web 的适用性 |
|---|---|---|
| **MCP Elicitation** | 客户端声明 form/URL 能力；返回区分 accept、decline、cancel。表单模式不能收集密码、API key、支付凭据等敏感信息；URL 模式的 accept 表示同意进入交互，不代表外部流程完成。 | 适合跨端询问、选择和表单。当前 **2026-07-28** 规范通过多轮请求机制携带 elicitation；**2025-11-25** 规范使用不同交互机制，实施时须按协商版本处理。([modelcontextprotocol.io](https://modelcontextprotocol.io/specification/2026-07-28/client/elicitation)) |
| **MCP Apps** | 工具关联 `ui://` HTML 资源；支持的宿主在沙箱 iframe 渲染，并经宿主桥接工具调用。协议设计支持无 UI 客户端使用文本/结构化结果。 | 适合 Web 富交互。它是受限环境中的 **HTML 应用**，不是 Ratatui 原生组件描述；TUI 需要文本或结构化结果回退。([apps.extensions.modelcontextprotocol.io](https://apps.extensions.modelcontextprotocol.io/api/documents/overview.html?utm_source=openai)) |
| **A2UI** | 服务端发送 JSON UI 描述；客户端按双方认可的 catalog 将组件映射到本地控件并回传动作。Catalog 还可声明经授权的函数，因此数据驱动并不取消副作用授权。 | 是跨不同 UI 框架共享组件语义的参考。官方文档列出 Web/mobile SDK 和社区 Go/Ink 终端 renderer；本次未发现可直接用于 Rust/Ratatui 的官方 renderer，仍需评估自行实现成本及版本兼容。([a2ui.org](https://a2ui.org/concepts/components/?utm_source=openai)) |
| **AG-UI** | 定义 agent→client 的 typed 事件流，包括执行、工具、状态快照和增量；状态增量可使用 JSON Patch。 | 适合研究事件、重连和状态同步；它本身不等同于完整的跨端组件 catalog。([github.com](https://github.com/ag-ui-protocol/ag-ui?fbclid=IwY2xjawKSTO1leHRuA2FlbQIxMQBicmlkETFZb01VQ0RxNHVOVEJNbDNMAR6jDqaPRf3B7ZZHDRPJvt9pAXf80ksiuNZ_MRQwkSaQjQbxQHh9LawT5JNRuQ_aem_5kJ7qlceq07LZh3s0hX51w&utm_source=openai)) |
| **VS Code Contribution Points** | 声明式贡献 commands、menus、views，TreeView 由 provider 提供数据；Webview 允许更自由的 HTML UI。官方建议优先使用原生视图，减少不必要的自定义 Webview。 | 可借鉴“稳定插槽 + 标准控件 + 必要时原生自定义视图”的分层，而非将每个插件都做成任意画布。([code.visualstudio.com](https://code.visualstudio.com/api/references/contribution-points?from=20423&from_column=20423&utm_source=openai)) |

**协议边界**：ACP 主要标准化**编辑器客户端与 coding agent**之间的通信，本地通常通过子进程 stdio/JSON-RPC；MCP 主要连接工具与资源。两者可作为不同方向的集成协议，不应简单视作通用的前端插件 API。([agentclientprotocol.com](https://agentclientprotocol.com/get-started/introduction))

## 五、实现形态的工程取舍

以下为设计归纳，具体开销和安全性需结合实现验证：

| 形态 | 优点 | 主要代价或边界 |
|---|---|---|
| **静态编译 Rust crate** | 类型安全、部署简单，适合内置或受信任功能；不需要额外动态运行时。 | 升级通常需要重新构建；进程内共享权限和故障域；后端 crate 不能自动成为浏览器组件。普通 Rust trait 也不构成跨版本稳定动态 ABI。 |
| **进程内脚本** | 开发快、生命周期与 TUI 交互容易。 | Pi 官方明确指出扩展拥有 Pi 进程的 OS 权限；应按可信本地代码处理。([raw.githubusercontent.com](https://raw.githubusercontent.com/earendil-works/pi/main/packages/coding-agent/docs/extensions.md)) |
| **WASM + WIT** | 动态分发、明确接口和更细的宿主能力控制。 | 需要组件运行时、接口版本管理、资源限制及宿主 API；开放进程、网络或文件能力后，仍需真实授权。它也不会自动生成 Web/TUI 视图。([zed.dev](https://zed.dev/blog/zed-decoded-extensions?utm_source=openai)) |
| **外部进程 + MCP/JSON-RPC/ACP** | 故障域和语言可分离，可独立升级。 | 需要进程生命周期、认证、超时、取消及兼容性设计；子进程默认不等于 OS 沙箱。协议应按工具、agent/client 或自定义插件职责分别选择。 |
| **声明式 UI + 事件协议** | 同一业务语义可由 Web、Ratatui 和 headless 客户端各自呈现。 | 受 catalog 能力限制；每端都要实现和维护 renderer、状态同步、可访问性及不支持时的行为。 |

## 六、对 MiniCore 的建议分层

**这是建议的目标边界，尚非对现有代码的判断。**

1. **Core Runtime / Host 保留可信基础能力**：agent loop 与会话生命周期、工具注册及调用、权限判定与强制执行、持久化、协议、取消、故障传播、事件与状态查询。权限边界不能依赖插件自行遵守。
2. **工作流 Harness 作为可组合包**：默认提示词、skills、Agent 角色、工作流工具组合、生命周期 hook、编排策略、命令和适用的 UI 贡献。默认 Harness 可以静态编译；后续是否允许第三方动态加载，独立决策。
3. **插件包按职责拆分入口**：参考 OpenCode 的模式，一个逻辑包可声明后端入口、版本化 RPC/事件 schema、可选 TUI 实现和可选 Web 实现。每端只加载自己支持的部分；业务事实仍有单一权威来源。OpenCode 的插件 RPC 事件订阅本身是 live-only，断线订阅者会错过事件，不能将它误认为自动支持重放。([opencode.ai](https://opencode.ai/docs/build/plugins/rpc/))
4. **先抽取有实际使用场景的跨端交互**：例如确认、选择、输入、通知、状态项、结构化工具结果；复杂 TUI renderer 或 Web 组件按需作为前端增强。先评估复用 MCP/ACP/A2UI 等现有协议或语义，避免预先发明完整 UI DSL。
5. **明确协议生命周期**：请求/响应关联 session、turn 和 request；区分拒绝、取消、超时、客户端不支持及连接中断。多客户端可同时处理时，需要服务端明确仲裁与去重；副作用审批应绑定实际工具及参数。重连可通过权威快照及后续事件恢复，避免仅靠临时 UI 状态推断业务状态。
6. **插件治理与测试**：版本/能力协商、作用域、信任及权限、加载失败状态、卸载清理、结构化错误和兼容性测试应属于扩展机制设计。验证矩阵至少覆盖 TUI、Web、headless、插件缺失或失败、交互取消/超时、断线重连及多个客户端竞争响应。

以上对照以官方文档为证据；各产品的运行时实现和 MiniCore 当前缺口，仍需结合实际代码与运行证据单独核验。
