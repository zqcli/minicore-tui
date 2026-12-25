# Changelog

> - **Purpose**: Versioned release history of user-visible changes in `minicore-tui`.
> - **Baseline**: `0.26.13` · **Updated**: `2026-12-25`
> - **Update when**: Prepend a new version section before tagging or bumping `Cargo.toml`; never rewrite historical release entries.

## [Unreleased]

## [0.26.13] - 2026-12-25

- The embedded Host now closes the team, not its root Session, when its lead uses the agent tool to close the team. Explicit Session close is unchanged.

## [0.26.12] - 2026-12-23

- Removed the `ext-agy` build feature and compile-time AGY dependency. Install the AGY executable separately and configure its process in `<config-dir>/extensions.json`. Host manages `backend`; the TUI launches `ui.tui.panels` such as the independent `agy-quota` modal.

## [0.26.11] - 2026-12-22

- Host automatically prepares a compact package for the first text handoff. Manual trimming is no longer needed. Targets with tool support can use the built-in `find_history` tool to look up original text on demand.
- Switch Agent shows omitted Turns and truncated items for compact handoffs. Capacity estimates describe the original effective history before packing.

## [0.26.10] - 2026-12-21

- Support Host `0.26.10` process extensions granted Automation in `extensions.json`. Sessions show `SessionOrigin` badges (`[auto:<id>]` or `[agent]`); Inbox, transcripts and Markdown exports preserve each message's sender. Only User messages can be edited or removed in Inbox.
- `--continue` resumes only open, non-delegated User Sessions. Use `--session <ID>` to open a specific Session of any origin.
- **Breaking: manually migrate v3 Sessions.** Host Session metadata (`session.json`) is now v4. There is no automatic migration or compatibility reader for v3 Sessions. See the [Host migration guide](../minicore-host/docs/guide.md#persistent-storage-format).

## [0.26.9] - 2026-12-21

- Show saved user and assistant messages in `/tree`, including unfinished turns. Select or fork a saved message without replaying its tool calls.
- Show historical unfinished tool calls and their work groups as `Interrupted`, while keeping active turns and confirmed tool outcomes intact.
- The TUI embeds Host `0.26.9`. Upgrade separately deployed Hosts and their clients together for the message-anchored tree API and its explicit read-only selection receipt.

### 0.26.8 — AGY recovery and remote history

- Attribute uncertain delivery to the affected Turn while a successor runs. Later confirmed delivery clears the dock warning without erasing history.
- Share history-window and output-read handling across Sessions and Agent cards. Preserve tool channel tails through history updates and keep delegated children out of Sessions across stale catalog reads.
- Keep bound remote history fixed, offer `/fork` and restore prompts without switching routes or sending. Preserve multiline `4299` errors separately from delivery warnings.
- Require a fresh Enter press after prompt restoration. Restore prompts across Agent switches when Host rejects route changes, and attribute clicked failures to the Agent that ran the Turn.
- Pin Host `0.26.8` (`13b0abe`) and Extension `0.26.8` (`e72b1ca`) for AGY inactivity tracking, recovery and lifetime one-to-one binding.

## [0.26.6] - 2026-12-20

- Fixed `Working`/`Worked` ordering, duplicate group, and post-Stop/network-drop lingering Thinking & WebSearch animations: enforce the loaded history floor across baseline, record projection, and older-page reads without dropping the floor mid-pagination; unify model/search admission on committed history progress while preserving overlapping ACP/MCP waves and hosted tool tail recovery; settle live Assistant and WebSearch streams on terminal turns (projecting interrupted `Partial` searches as `Incomplete` with neutral `"Web search incomplete"` copy); anchor unpositioned Turn blocks via 5-tier stable history sorting; isolate `regroup_range` and `closed` duration scans per Turn; and replace Agent Card history booleans with a monotonic epoch state machine.
- Fixed delegated child sessions appearing simultaneously in both `Sessions` and `Tasks` sidebars: project confirmed delegation origin monotonically across `CatalogState` (with in-flight `pending_updates` replay), `register_delegation`, resident `SessionInfo`, promotion, and stale `Info` replies without altering explicit empty titles or hiding ordinary memory/fork sessions.
- Bumped `minicore-tui` to `0.26.6` and refreshed versioned UI snapshots (`v0.26.6`).

## [0.26.5] - 2026-12-20

- Restore the shell's keyboard reporting mode on TUI exit and while the external editor is active.
- Upgraded the local PTY `Modal` shell with shared pure geometry (`modal_layout` / `initial_viewport`): rounded borders (`╭`/`╮`/`╰`/`╯`), symmetric inner padding (`69×17` viewport at `100×30` default `75%×70%`, default width capped at 120 columns while honoring explicit `width_percent`), an outer halo isolation ring (up to 2 cols L/R, 1 row T/B), dimmed backdrop scrim outside the halo (`DIM`, faint foreground when colored, `Color::Reset` background), and wide-character boundary scrubbing so CJK glyphs no longer corrupt the left border.
- Refined Modal chrome and lifecycle: inset top title bar without the `[Panel]` prefix (showing `· <slash_cmd>` when space permits) and clickable `× F6` close button, status banners aligned on the bottom row of the inner border, precomputed initial PTY viewport from the last rendered frame area, click-outside-to-close on the dimmed backdrop, and automatic close on exit code `0` while keeping non-zero/unknown exits and `Workspace` panels unchanged.
- Bumped `minicore-tui` to `0.26.5` and refreshed versioned UI snapshots (`v0.26.5`).

## [0.26.4] - 2026-12-20

- Aligned the TUI version to `0.26.4`.
- Paired the embedded Host with the verified `a5f30e1` revision and the AGY extension with `16390e4`, keeping both on a single Host dependency revision.

## [0.26.3] - 2026-12-20

- Aligned version to `0.26.3` and pinned `minicore-host` `0.26.3` (`fcd033e`) and `minicore-extension` `0.26.3` (`d8f99b2`), incorporating the `pi`-aligned OpenAI Responses streaming and replay refactor in embedded Host and refreshed `Cargo.lock`.

## [0.26.2] - 2026-12-19

- Removed the unused extension build manifest. Select plugins with `Cargo.toml` features; `Cargo.lock` pins dependencies. Use `--no-default-features` for a pure TUI, add `--features ext-agy` for AGY or comma-separate multiple declared features.
- Inbox now distinguishes loading and failed reads from an empty queue for known non-resident bindings without cached data. Shared queue validation and installation prevent stale snapshots from resurfacing after resident eviction.
- Streaming output reuses delegation card keys. Compaction state compares typed values directly without JSON serialization, and `/usage` skips target recomputation for body-only `Read::Output` updates.
- Removed the Sessions/Tasks view dependency cycle, folded headers into their view modules and consolidated Session and panel code in `src/app/session.rs` and `src/app/panels.rs`.
- Corrected the architecture guide: the App channel is bounded; Host queues each subscription without a capacity limit.
- Source targets Host and Extension 0.26.2; Git pins await the paired release.

## [0.26.1] - 2026-12-19

- `/agents` previews switching the active Session in place, including model compatibility, history disclosure and team blockers. You can create a separate Session instead.
- Removed default Session selection, badges and automatic opening. `--session` addresses one stable ID; an explicit `--agent-id` must match its current binding.
- Guarded resident updates and `F8` retries against stale bindings. Remote interruption and reconciliation have separate notices. History keeps the executing Agent's identity.
- Source targets Host and Extension 0.26.1; Git revisions await the paired release.

## [0.25.0] - 2026-12-19

### Protocol & breaking changes
- Targeted the `minicore-host` 0.25.0 protocol (`list_agents`, empty-struct variants `MessageSource::User {}` and `CompactionOutcome::{Unchanged, Cancelled} {}`); `Cargo.toml` Host pins still reference `0.23.2` (`baf933f`) pending the paired Host push.
- `/workspace` directory browsing and directory creation now rely strictly on Host `workspace_roots`, returning an explicit error when none are configured while keeping direct path entry.
- Tasks sidebar (`Ctrl+B` / `/tasks`) now lists only delegated `AgentCard` entries backed by native associations, removing standalone history-only delegation pseudo-tasks.
- Deterministic startup and Agent source handling: ordinary startup checks only an eligible `default_session_id` (open, non-delegated, matching workspace; unavailable defaults fail explicitly); `--session` matching multiple Agents errors and requires `--agent-id`; an unconfirmed selected Agent keeps its source unknown (`None`) instead of assuming `Native`.
- `/model` and `/network` command arguments accept exact IDs or profile names (`direct` / `default` for `/network`); fuzzy filtering lives in the pickers.
- `/remote` and `tui.json` `remote.listen` require explicit `ws://` or `wss://` schemes; bare `ip:port` addresses are rejected.

### Changes & simplifications
- Added `extensions.build.toml` for manual build selection. Use `cargo build --release --locked --no-default-features` for a pure TUI or append `--features ext-agy` for the default AGY backend. The standalone `/agy-quota:ui:quota` panel works with either build.
- Simplified `/usage` to local telemetry with single-pass rendering, a fixed 2-column scrollbar reserve, one KPI label set (`TOTAL TOK`, `INPUT`, `OUTPUT`, `CACHE READ`, `CACHE WRITE`), unified `RankingRow` alignment across Models/Keys/Sessions, a fixed 3-cell heatmap stride, and an active-anchored contiguous `Agent` tab switcher. `All` shows the Host's Session-tree aggregate; Top Keys shows up to five rows while copied summaries retain all returned rows; unknown totals omit bars and partial totals keep `+`.
- Unified card chrome behind `ui::blocks::CardFrame` across tool, search, user, agent-message, delegated-summary, and `AgentCard` blocks, sharing command-end reason and 8-row error block formatting.
- Consolidated shared `ui::chrome` helpers (`spans_width`, `layout_hint_bar`, `elide_path_left`, `push_kv_row`), grouped static `help.rs` tables, `Sheet::windowed_rows` in `/tree`, table-driven `TaskCounts`, single-pass Markdown table rendering (header divider only), and explicit-field `tool_call` subject extraction with bounded bash JSON diagnostics.
- Consolidated `src/app/picker.rs` (merged into `filter_list.rs` with `pub mod picker` removed), `src/app/commands/extension.rs`, `src/app/{keys/overlay,overlay}/extension_view.rs`, and `src/config/{directory,scaffold}.rs`.
- `/network` changes only the selected model's HTTP provider. Explicit overrides remain visible even when they match the configured default. Models without a matching provider are no longer offered.
- Local panels now use the embedded Host's live credential exclusions and share one readiness index across discovery, launch and restart. Workspace and modal panels report rejected input when the PTY queue is full or closed.
- `/remote` waits for handoff before serving connections, ignores events from previous listeners and reports workspace-root lookup failures.
- Extension commands show one bounded JSON result. Mouse-wheel scrolling and edge scrolling during selection now work in the viewer. Sheet filters and tabs share the same layout for drawing and clicks.

## [0.24.0] - 2026-12-18

- Adapted the model picker and the `/usage` Session tab to the `minicore-host` 0.24.0 protocol. Both show the extension ID for `ProviderApi::Extension`. Network switching changes are deferred; `/network` behavior is unchanged.
- Updated test fixtures for the `model_provider` discovery field, dynamic prompt fragments and external session resume domains.

## [0.23.2] - 2026-12-17

- Enabled local workspace and modal panels on Windows using ConPTY and per-instance Job Objects. The terminal keeps reading during close and requires confirmed process-tree and I/O completion before handoff.
- Encode modified arrow keys as VT cursor sequences in focused terminal panels on Windows and Unix.

## [0.23.1] - 2026-12-17

- Replaced `Ctrl+Esc` interruption with `Alt+X`, retaining `/stop` and queued inputs.
- Restricted conversation `Ctrl+↑/↓` navigation to real user messages, including sidebar conversation focus, while preserving the existing Jump to latest behavior.
- Added `Ctrl+Left click` to open conversation links with the system default handler without changing normal clicks or text selection.

## [0.23.0] - 2026-12-17

- `/usage` now reports only local Session and historical statistics. Removed Host `usage.quota` calls and external quota tables. A separately installed AGY program can show quota in a local `/agy:ui:quota` modal.
- Replaced L1 `ExtensionView` lists, details and actions with a read-only JSON viewer for `/<ext>:<cmd>`. It respects `ExtensionCommandScope::{Host, Session}`, marks truncation at depth 32, 2,000 lines or 128 KiB and indicates further pages.
- Added a local `<config-dir>/extensions.json` catalog. The TUI validates `enabled`, `depends_on` and `ui.tui.panels`, checks transitive backend dependencies against Host readiness, ignores `backend` contents and `ui.web`, and rejects duplicate IDs, duplicate recognized fields and positional arrays in place of objects.
- Added embedded PTYs in `src/pty/`. `vt100` runs without `vte/std` to bound unterminated OSC input. Unix launches use an environment allowlist and check `cwd` again in the child before exec. Shutdown revokes chunked writes and reaps the process group before releasing the writer so its `\n`/VEOF cannot submit input. Windows reports panels unavailable pending ConPTY validation.
- Added full-screen `workspace` and centered `modal` panels. Qualified input distinguishes backend commands, `/<ext>:ui:<panel_id>` and invalid reserved names. Fuzzy completion needs a second Enter. Debounced `F6` and clickable return buttons restore Agent focus, rearming the 250 ms approval guard and blocking repeat-key decisions.
- `/reload` publishes the local catalog independently of Host reload success. `/remote` waits for active and closing panels to be reclaimed before handing off control. Pinned all five Host dependencies and `Cargo.lock` to Host 0.23.0 (`444df82`).

## [0.22.1] - 2026-12-16

- Bumped the TUI to 0.22.1 and adapted to Host 0.22.1’s optional per-model `stream` setting (`ModelSettings.stream` and `ModelDescription.stream`). Host dependency pins remain unchanged pending the Host push.

## [0.22.0] - 2026-12-16

- Adapted to Host 0.22.0 wire & SDK contracts: project ordered records directly from `TurnResultOrigin::{Retained, Saved}`, read package-level `quota`, and handle create receipts with `accepted: Option<MessageAcceptedFacts>`. Inbox and transcript history now prefer native `DelegationAssociation` identity and `outcome` over envelope text. The manifest and lockfile still pin Host 0.17.10 (`6c6d867`); updating them awaits the Host 0.22.0 push.
- Shared `SidebarShell` between Sessions and Tasks, made task selection explicit with `TaskSelection`, and unified picker and sheet navigation through `FilterList` with exhaustive `open_panel` dispatch. Views reuse `LaidOutLines`; `ExtensionView` caches layout by content.
- Preserved typed `CallError` and `HistoryError` instead of matching message substrings. Shared `OutputChannel` between the main Session and `AgentCard`, reused Host Usage types for single-pass Session projection, and unified input parsing and command preparation.
- Separated folded-group `preview_revision` from block `revision`. In `grouped_stream` (`expanded Working, preceding_tool=true`), streaming frame time fell from about 2.4 ms to 0.3 ms (8× faster). Unchanged layouts now take an O(1) `mutation_epoch` fast path in `Layout::prepare`, and `Cow<str>` avoids allocating unchanged reasoning text.

## [0.21.0] - 2026-12-16

- Added package-level `host.extensions` discovery and completion for `/<ext>:<cmd>`. Reserved commands cannot fall through to prompts, including edited `F8` retries. Use `//` for literal text.
- Added generic L1 extension views with searchable lists, details, JSON fallback, pagination and actions that preserve confirmation and revision checks.
- Separated `/usage` quota tables and errors by `(source, profile)` across plugins.
- Excluded the `/remote` access-key environment variable before the first Host preparation so startup plugins cannot inherit it.

## [0.20.0] - 2026-12-16

- Adapted to the `minicore-host` 0.20.0 Extension Architecture: embedded Host assembly now uses `minicore_host::default_host_builder()`.
- Added `host.extensions` read-only capability discovery (`Loading` / `Ready` / `Failed`) aligned with Host configuration revisions to drive external quota queries and compaction feature labels without hardcoding `ProviderApi::Agy` or `AgentSource::Agy`.
- Kept built-in native tools, team delegation, Chat/Responses providers, and transcript/history schema v3 behavior unchanged.

## [0.17.10] - 2026-12-15

- Renamed External Harness to External Agent. The Usage panel now labels the quota section `EXTERNAL AGENT QUOTA`.
- Updated the guide to show how to configure launch settings in an Agent's `external_agent` block.

## 0.17.9 — 2026-12-15

- `Working` and `Worked` show fixed start times (`HH:MM:SS`), and Turn ends show finish times. Elapsed time and counters are unchanged. Unknown timestamps are omitted.

## 0.17.8 — 2026-12-15

- Sessions and Tasks use the same minute-based activity labels from `0m` onward.
- External quota uses the AGY account directories selected for the conversation.

## 0.17.7 — 2026-12-14

- Tasks shares the Sessions list, scope tabs and activity ages. Status updates no longer reorder tasks while browsing. The editor keeps task counts without the `ctrl+b` suffix.
- Usage aligns external quota windows, remaining percentages and local reset times by model group.
- Folded thinking follows the newest line while reasoning and returns to the first line when the reply starts or streaming ends.

## 0.17.6 — 2026-12-14

- Host 0.17.6 allows AGY to use `apply_patch`.

## 0.17.5 — 2026-12-14

- Embed Host 0.17.5 at the exact Git revision.
- Review all paths in a multi-file `apply_patch` approval with `←` / `→` without hiding the Allow once and Deny rows.

## 0.17.4 — 2026-12-13

- Set `remote.access_key` in `tui.json` to a literal or `"$ENV_VAR"` to reuse a masked key across `/remote` starts. Omit it or leave it blank to generate a fresh key each time.
- Scrolling after a fold now reveals earlier steps even when the entire transcript fits on one screen. The fold still stays in place until the first scroll.

## 0.17.3 — 2026-12-13

- Label all incoming messages as `Inputs` in Usage and copied summaries, including messages from delegated Agents.

- Require plain Enter for the selected tool approval, reserve interruption for `Ctrl+Esc` or `/stop`, and keep Inbox removal, F8 resends and inline renames tied to the displayed target.
- Browse sidebar and Diff lists without changing the active item. Keep single-pane Tasks focus visible, reveal ranked sessions before opening, and find slash commands in Help.
- Reveal folded and wrapped search hits, pin manually expanded live work and keep Jump from exposing hidden click targets.
- Show a borderless MiniCore banner once at the start of each full-screen conversation. It scrolls with the transcript after the first send and on resume. Earlier-history prompts take precedence, and sidebar previews omit the banner.
- Leave one blank row before each Turn summary and between activity and the editor in chat, Sessions and Tasks. Keep every summary and confirmed zero value.
- Remove diamonds from Session titles and Workspace rows, retaining selection backgrounds and status dots. Mark the footer workspace with `▸`.
- Show up to four Sessions and Tasks shortcuts beside the title. Find the rest in `/help` (`F1`).
- Keep work status, task counts and inbox badges stable when switching between the list, conversation and editor. Let optional shortcuts yield to status on narrow screens, and keep failed tasks separate from idle counts.
- Rename the Sessions `Running` filter to `Active` to reflect its existing scope, including paused and blocked sessions and those awaiting input.
- Show brief success, error and information messages on the right of the global footer. Keep full errors in `/error`. Background Usage failures mark only the affected statistic; explicit queries still offer retry.
- Improve selected-row contrast, narrow footer priorities, Context wrapping and shortcut hints; keep Inbox and Tasks zero counts visible.

## 0.17.2 — 2026-12-12

- Embed Host 0.17.2 at the exact tested Git revision.
- Remove unrelated live-update history scans, update catalog selection once per batch, and reuse directory reads while preserving cursor and Session boundaries.
- **Behavior change:** Find in a parent transcript no longer searches hidden child-session content. Open the child Session to search its full history.
- Reuse cached quota when switching Usage tabs; only explicit refresh bypasses the cache. Restore the visible Tasks usage target after closing Usage.

## 0.17.1 — 2026-12-12

- Embed Host 0.17.1 at its exact Git revision.
- Request Diff hunks on selection instead of preloading every changed file. Report real line counts in Diff and successful file-tool writes in Turn summaries.
- Use current Agent tool arguments and receipts in cards, retain the Session usage target across tab switches, and honor hidden reasoning in collapsed Working summaries.
- Preserve real per-Session drafts and pasted spans across history browsing, use the edited message's Session for workspace-relative file paths, and update Turn summaries when earlier history arrives.

- Resolve interruption targets from the actual selected sidebar row, including
  while a full-screen view covers the sidebar; unavailable selections never
  cancel a previous foreground Session.
- Keep asynchronous clipboard results attached to the requesting composer focus,
  and preserve the sidebar when navigating into and back from an Inbox target.
- Bound delegated history previews by Host's settled `terminal_turn_id`, including
  accepted follow-up Turns, and reject stale preview reads after the bound changes.
- Replace resident history with a new epoch after external branch changes, retiring
  old reads and observers while preserving drafts and in-flight navigation.
- Reuse the waiting summary and working line within each dock render, and fix the
  strict Clippy failures in the existing session-open tests.
- Bind asynchronous workspace changes to their original Session and request,
  retain `/new <path>` launch settings, and keep newer navigation in the foreground.
- Retain failed Inbox edits in `F8`, including non-resident targets; save edits
  across Session navigation without replacing another Session's draft.
- Align model selection and completion with the active backend, propagate
  clipboard write errors, and expire idle Usage notices without polling.
- Reuse the shared Tree mouse hit areas and scrollbars, configuration snapshots,
  borrowed task and Inbox projections, and cached Usage selection text.
- Display and export confirmed external compaction without native history
  replacement counts, and refresh Usage for settled billable utility work.

## 0.17.0 — 2026-12-11

- **Embed MiniCore Host `0.17.0`**: migrate to the consolidated 5-crate Host workspace (`minicore-host`, `minicore-host-core`, `minicore-host-protocol`, `minicore-host-runtime`, and dev `minicore-host-provider`), Host's event-push `UsageLedger` and `UsageRateTotals`, simplified `DelegationAssociation` (with `outcome`), flat `agent send` `member`/`target` payloads, and `<delegation-result ...>` XML parsing.
- **Remove superseded persistence & interaction paths**: drop two-phase persistence UI/state (`save pending`/`save failed`, `history_save`, `metadata_save`) in favor of single-phase Host persistence and `SessionContextSnapshot.data.compaction`-driven compaction notices, and remove the obsolete `ToolInput`/`RequestInput` interaction flow (retaining tool `Approval` only).
- **Unify `Sidebar` (`Ctrl+R` Sessions & `Ctrl+B` Async Tasks)**: replace the duplicate `TaskInspector` / `Overlay::Delegations` implementation with a single `Sidebar { Sessions, Tasks }` architecture sharing the foreground `Ctrl+E` conversation engine (per-Session draft persistence, full `/` commands, `@`, `/usage`, `/diff`, `/tree`, `Ctrl+I`, `F8`, inline approvals, and seamless `Ctrl+R ↔ Ctrl+B` switching), keeping read-only `EvictedPreviewState` preview fallback solely for reclaimed ephemeral `memory` subagents.
- **App domain decomposition & codebase modularization**: decompose `App` from 89 fields into 13 domain state groups, introduce a shared `FilterList` primitive across 11 filtered views, simplify `/usage` layout fingerprinting via `SessionFeatures: Hash`, and modularize all `>600` LOC pure-production files across `src/app/`, `src/ui/`, `src/transcript/`, and `src/main/` with zero visual or behavioral regressions.

## 0.16.0 — 2026-12-07

- Embed MiniCore Host 0.16.0 with `pi`-aligned `prompt_cache_key`, `session-id` / `x-client-request-id` request headers across SSE & WSS, per-session persistent Responses WebSocket connection reuse, and neutral multi-agent dispatch guidance (`agent` tool description & `subagent.md`).

## 0.15.12 — 2026-12-06

- Pin MiniCore Host 0.15.12 with hosted `web_search`, OpenAI SDK / `pi`-aligned SSE & WSS streaming, protected `Stop` final answers, simplified `agent(wait)` (`timeout_ms?`, `members?`), and clean `usage.query` totals unaffected by usage-less interrupted partials.
- Unify bottom sheets and inline completion popups on the terminal's native background (matching the transcript), move shortcut hints to the header below the search/tab toolbar with a section divider and vertical breathing room around main content, and close with a quiet bottom rule.
- Show the latest completed response's authoritative decode speed (`<rate>t/s`, matching Host `usage.query`) in the bottom footer with progressive narrow-screen folding (`Rcache` → `t/s` → `↓out`).
- Unify copy / flash confirmation badges onto a single `chrome::flash_badge` rendered in `status::footer()` across both the conversation view and full-screen panels.
- Fold inter-agent exchanges (`agent send`, incoming mid-Turn `AgentMessage`, and settled `[final]` child feedback) inside each Turn's unified `Working`/`Worked` group with live previews and distinct outgoing/incoming colors when expanded, while keeping human inputs and a child's initial `[task]` prompt on the main timeline.
- Add live observation and expandable tool-style cards for provider-hosted `web_search` calls (`model.web_search` & `AssistantPart::WebSearch`): clicking a live `searching` step inside `Working` expands it in place to show live status, ticking elapsed time, phase transitions, queries/URL/pattern, and enriched sources, plus full Markdown `/export` output.
- Consolidate engineering rules in `docs/rules.md` and route all Host `Fault`/`CallError`/`HistoryError` formatting through `src/fault.rs`.

## 0.15.9 — 2026-12-05

- Pin MiniCore Host 0.15.9 for retained usage, confirmed indexing and actual model attribution.
- Read all cumulative Usage totals from Host and stop rescanning conversation history; distinguish unknown values and known subtotals.
- Use the matching model's latest full prompt for Context and remove unsupported cost and success display.
- Keep the existing Usage error notice and retry presentation.

## 0.15.8 — 2026-12-04

- Pin MiniCore Host 0.15.8 for model fallback, partial reload results, and no skipped history records across budget-trimmed Agent inspection pages.
- Refresh configuration after a partially applied Host reload and show the reported Session migration error.
- In Mermaid view, run copy and source/diagram shortcuts only without Ctrl or Alt.

The 0.15.7 dev builds also introduced Mermaid previews and the full-screen viewer, Host-backed Overall usage with explicit Combined error states, and transcript rendering optimizations; those changes were omitted from the previous entry.

## 0.15.7 — 2026-12-04

- Pin MiniCore Host 0.15.7 for corrected agent inspection and registered error propagation.
- No terminal UI behavior changes.

## 0.15.6 — 2026-12-04

- Embed MiniCore Host 0.15.6. Overall usage retains already-recorded totals from deleted Sessions without retaining their rows in Top Sessions.

## 0.15.4 — 2026-12-03

- Embed MiniCore Host 0.15.4 with a Host-wide retry policy, single-attempt compaction, and strict configured Responses transport.
- No terminal UI behavior changes.

## 0.15.3 — 2026-12-03

- Track stable Rust and share CI checks without dropping native platform validation.
- Show the Host-reported team slot usage in the existing agent inspection receipt.
- Center each compaction divider and let its summary expand or collapse independently on click.
- Keep automatic compaction associated with the same Working group when opening or closing it.

## 0.15.0 — 2026-12-03

- **Case-Insensitive Keyboard Shortcuts & Shortcut Consistency**:
  - Normalized all `Ctrl`/`Alt` and single-key shortcuts case-insensitively (`ascii_key` / `is_plain`) across the main composer, overlays, sheets, views, and confirmations so Caps Lock and Shift no longer break shortcuts, while free-text and filter typing stays case-preserving and `Ctrl+Shift+P` checks only the explicit `Shift` modifier.
  - Wired global `F4` theme toggle (matching `docs/guide.md`) and made `F1` toggle Help open/closed.
  - Added `!Ctrl && !Alt` (`is_plain`) guards to all single-key view handlers (`/tree`, `F8`, `/inbox`, `/error`, `/context`, `/session`, `/diff` detail, `/remote`, `/usage`) so `Ctrl` combos never misfire single-key actions, and unified readonly full-screen views (`Error`, `Context`, `SessionInfo`, `Usage`, `Remote`, `Diff` detail) on `q`/`Esc` close, `j`/`k` scroll, `r` refresh, and `c` copy.
  - Enabled `Ctrl+X` (stop child) and `Ctrl+T` (toggle thinking) in both `Ctrl+B` List and Detail focus, and upgraded shared secondary text editing (`edit_text` in `Ctrl+B` composer, text tool-input prompts, and `F8` editor) with `Alt+←/→`, `Ctrl/Alt+Backspace`, `Alt+D`/`Alt+Delete`, `Shift+Arrows/Home/End` selection, and `Ctrl+V`/`Alt+V` clipboard paste.
- **Unified Main + Subagent Session Execution Lifecycle (`minicore-host 0.15.0`)**:
  - Pins `minicore-host 0.15.0` (`fae0e1f`) with authoritative 8-state `SessionStatus` (`idle`, `running`, `waiting_input`, `paused`, `compacting`, `blocked`, `closing`, `closed`) and orthogonal `last_outcome` (`completed`, `failed`, `cancelled`) across both Main Sessions and delegated child Sessions.
  - Unified `/sessions` (`Ctrl+R`) badges directly on Host's authoritative `SessionStatus` + `last_outcome` (`● needs approval`/`needs input`, `● paused`/`paused (parent)`, `● running`, `● compacting`, `● blocked`, `✗ idle · failed`, `● new`, `○ idle` / `○ unloaded`, `⊘ closing`/`⊘ closed`).
  - Upgraded `Ctrl+B` (`/tasks`) to aggregate cards per unique Child Session (preventing duplicate rows across multi-round parent continuations), keep receiving live `Session` state updates after settlement/follow-up messages (no longer freezing at `✓ completed`), summarize counts as `needs input · running · paused · idle · closed` with native `s:idle`/`s:closed`/`s:paused`/`s:running`/`s:failed` filters, and add the `/close` child slash command (with `Close Child Session` confirmation).
  - Updated `/session` detail view to display authoritative `status` (including `(last turn: completed|failed|cancelled)`) alongside `storage`, `lifecycle`, `residency`, and `scheduling`, and aligned inline `AgentCard` and activity-bar counts onto the unified `idle` / `closed` / `released` model.

## 0.14.12 — 2026-12-03

- **Embedded Host `0.14.12` & Externalized Host Prompt Files**:
  - Pins `minicore-host 0.14.12` (`5c8ba98`), which externalizes Host, subagent
    collaboration, context compaction, and compaction-continuation prompts into
    `<config-dir>/prompts/*.md` referenced via the `host.json` `"prompts"` block
    and unifies all Role/Agent `instructions_file` paths to resolve relative to
    `<config-dir>`.
  - Updates first-run onboarding output, embedded Host integration fixtures, and
    documentation (`SPEC.md` UI/UX principles, `docs/development.md` team
    engineering rules, `docs/guide.md`) for `0.14.12`.

## 0.14.11 — 2026-12-02

- **Embedded Host `0.14.11` & Capability-Driven Catalog Alignment**:
  - Pins `minicore-host 0.14.11` (`b3c0b1f`) with provider-owned `ProviderApi` /
    `ProviderSettings`, lean `ModelSettings` / `ModelDescription` (reporting
    `supports_web_search` and canonical `WebSearchMode`), single-layer
    per-provider runtime network overrides, canonical `RestartField::RemoteListen`,
    lean `ExecutionSettings`, and the streamlined `agent` tool contract.
  - Simplifies TUI draft, `/search`, `/network`, `/model`, and `/usage`
    projections to read provider API and active network directly from
    `ProviderDescription` and web-search capability directly from
    `ModelDescription.supports_web_search`.

## 0.14.10 — 2026-12-02

- **Per-Model `default_reasoning` on Model Switch**:
  - Switching models via `/model`, `Ctrl+L`, or `Ctrl+P` / `Shift+Ctrl+P` now
    applies the target model's configured `default_reasoning` (falling back to
    `auto` if supported, else its first supported reasoning level) instead of
    inheriting the previous model's reasoning level.
  - The `/model` (`Ctrl+L`) picker detail bar now displays `(default <level>)`
    whenever a model declares `default_reasoning`, and `/context` shows both
    committed and active-turn reasoning levels.
- **`/network` Outbound Network Picker & `/network direct` (via `provider.list`, `network.list`, `network.select`)**:
  - Adds `/network [name|direct|default]` backed by Host's new read-only catalog
    RPCs (`provider.list`, `network.list`, `host.info`) and runtime
    `network.select` (eliminating raw `host.config.get` scraping in TUI).
  - Running `/network` opens a unified filterable bottom sheet (matching
    `/sessions` and `/model`) titled with the active provider (`Network · <provider>`),
    listing built-in `direct` and all configured `network` profiles with
    descriptions, live availability badges, active/default/override markers, and
    a 2-line connection detail preview; `/network direct` switches the active
    provider immediately to direct and `/network default` restores its configured
    default while leaving concurrent Sessions on other providers untouched.
  - Updates `/usage` (`Session` → `ACTIVE FEATURES`, `Network` row) and
    `/session` to read active provider network & custom header counts directly
    from `ProviderDescription` and `NetworkDescription`.
- **Embedded Host `0.14.10`**:
  - Pins `minicore-host 0.14.10` (`9e89aed`) with canonical top-level `network`
    / `default_network` / `remote`, `models[].default_reasoning`, provider-only
    `headers` & `network`, `provider.list`, `network.list`, and multi-provider
    `network.select`.

## 0.14.9 — 2026-12-02

- **Subagent Final Feedback Rendered Inline as a Toolcall Step**:
  - Delegated child final results (`[delegation result]`) now appear inline inside
    the parent's `Working` / `Worked` toolcall sequence and live `Working` step
    preview instead of being hidden, mirroring the `agent send` card style
    (`✓ agent  from ← <member> [final] · <preview>` folded; expanding in place on
    click or `Ctrl+O` to `From <member> (#short) · final · HH:MM:SS · completed`
    with the full response body and a `ctrl+b` link to open the full child task).
- **`/sessions` `Running` Scope Tab & 8-Hour Activity Highlight**:
  - Adds a permanent `Running (N)` scope tab alongside `All` (and `<workspace>`
    when multiple workspaces exist) driven by live Host session state (running,
    compacting, pending approval/input, and paused sessions).
  - Highlights sessions active within the last 8 hours (or currently running)
    with theme `accent` on both the primary label and relative age column so
    recent work stands out immediately from older history.
- **`/usage` Compaction Trigger & Target Display**:
  - Displays both compaction thresholds in `/usage` `ACTIVE FEATURES`:
    `on (trigger xx% · target xx%)` (and hashes `trigger_percent` into the layout
    cache fingerprint).
- **Logical Multi-Screen Drag Selection & Accelerating Edge Auto-Scroll**:
  - Upgrades mouse selection from screen cells to logical document coordinates
    `(col, row)` so vertical scrolling preserves the anchor and copies the
    complete multi-screen text range on release without losing scrolled-off lines.
  - Dragging left-mouse selection to or past the top/bottom edge activates a
    bounded accelerating auto-scroll tick (zero idle timer once released or at
    document bounds) across the main transcript, `Ctrl+B` Tasks detail panes,
    and scrollable full-screen views (`/diff`, `/help`, `/error`, `/context`,
    `/session`, `/usage`, `/remote`).
- **Embedded Host `0.14.9`**:
  - Pins `minicore-host 0.14.9` with unified `member_state` inspection across
    all active and settled members and seamless `send(member)` continuation for
    retained completed subagents.

## 0.14.7 — 2026-12-02

- **Unified Bottom-Sheet & Semi-Popup UI/UX Upgrade (`ui::panel::Sheet`)**:
  - Introduce subtle `sheet_bg` container surface fill (dark & light, transparent
    on `NO_COLOR`), inset hairline divider above preview sections, contrast-safe
    `selection_fg` selected rows (eliminating blue-on-blue low contrast), and
    neutral primary text with compact semantic status/mode micro-signals
    (`●`/`○`, `↗ steer`, `⇥ steer`, `↳ next`, `✓ result`).
  - Upgrade `ui::panel::Sheet` with structured responsive aligned columns
    (`ColumnSpec` + `Cell`), a unified single-row toolbar pairing `/ filter`
    with clickable `chrome::render_tabs` tabs (zero vertical layout shift),
    tracked right-edge scrollbars with mouse click/drag (replacing `(k/n)` rows
    and showing `k/n` progress in the top border), and structured `FooterItem`
    bars pinning `esc` cleanly on the right without mis-bolding prose prompts.
  - Add `Sheet::notes_height` fixed preview-height locking (`Sessions` fixed
    2-line preview with inline accented `Copied from` provenance and quiet
    `No messages yet` placeholder; `Inbox` fixed 3-line preview; `Agents`
    locked per list) so rapid `↑`/`↓` navigation never bounces sheet height.
  - Unify `/tree` onto the shared `ui::panel::Sheet` engine alongside
    `Sessions`, `Agents`, `Inbox`, `Workspace`, `Models`, `Reasoning`,
    `Commands` (`/`), `Files` (`@`), `Find`, `Unconfirmed` (`F8`), and
    `Approval`/`Question`.
  - Add multi-workspace scope tabs (`[All (N)]  <workspace> (M)`, `Tab` or
    click) in `Sessions`, compact non-truncating routing in `Inbox`, role and
    lifecycle columns in `Agents`, context-window and capability columns in
    `Models`, and consistent `~` + left-elided paths across `Workspace`,
    `Files`, and `Sessions`.
- **Cascade `/pause` & `/continue` Feedback for Delegated Subagents**:
  - Shows distinct `paused (parent)` status badges in Tasks, dispatch cards, and
    `/sessions`, and flashes how many active subagents paused alongside the main
    session.
- **Slash Commands & Unified `/` Completion in `Ctrl+B` Async Tasks**:
  - The Tasks child composer now parses child-scoped `/` commands (`/pause`,
    `/continue`, `/cancel`, `/compact`, `/model`, `/reasoning`, `/search`,
    `/approval`, `/inbox`, `/rename`, `/copy`, `/export`, `/open`, `/theme`,
    `/help`, `/error`) targeting the inspected child session directly, with clear
    notices rejecting main-view-only or mistyped commands instead of sending
    them as prompts to the child model.
  - Typing `/` or `/<setting> ` inside Tasks pops up the unified `ui::panel::Sheet`
    completion sheet above the composer with keyboard (`↑↓`/`Tab`/`Enter`/`Esc`)
    and mouse support plus `✓` markers for the child's current settings.
- **3-Line Tasks Left-Pane Card Layout (`ITEM_HEIGHT = 3`) & `compacting` Status**:
  - Removes the fixed `[agent]` prefix from Row 1 and upgrades each list item to
    a clean 3-line card (Row 1: status glyph + full task/member name +
    right-aligned elapsed time; Row 2: agent/role · `#short_id` · dispatch
    source; Row 3: semantic live status including `paused (parent)` and
    `compacting` · tool rounds · inbox badges), plus adaptive wide-screen list
    width (`38..=46` cols at `≥120` cols).
- **`/usage` `Session` Tab Subagent Switcher**:
  - Defaults to the main session (`Main`) and, whenever delegated subagents exist
    (live, persistent, or reclaimed `Memory` tasks from Host's native ledger),
    adds a pinned clickable `Agent` tab strip (`Main`, each subagent, and
    `All (+N)`) using the exact same `Session` layout for every target (`←`/`→`,
    `[`/`]`, `0`–`9`, `a`, or mouse click).
- **Embed MiniCore Host 0.14.7 (`297b850`)**:
  - Cascade `/pause` & `/continue` (`PauseReason::ParentPaused`), scoped
    delegation usage attribution (`usage/index.json` schema v2 + `root_session`
    / `session` filters), structured iterative compaction handoff summaries with
    turn-scoped source-aware `ContinuationHint` and explicit `WebSearchMode::Off`
    on compaction utility requests.
- **Fixes**:
  - Fix `Sessions` tree ordering being flattened by `session_rows()` after
    `order_session_tree`, keeping forked child Sessions directly beneath their
    parent; prioritize `paused` scheduling state in `Sessions` rows so it agrees
    with the footer and Activity Line.
  - Fix English pluralization for `-y` nouns (`6 directories` instead of
    `6 directorys`).
  - Make `Inbox` tabs clickable, hide unavailable row actions (`e`/`d`/`c`/`enter`)
    when empty or on read-only Agent items, and render deletion confirmation
    prompts cleanly without bolding `Remove` as a hotkey.

## 0.14.3 — 2026-12-01

- Keep queued Agent messages read-only in the Inbox editor; user messages are still editable.
- Embed MiniCore Host 0.14.3 (`af77510`).

## 0.14.2 — 2026-12-01

- **Interactive Workspace Switcher (`/workspace [path|clear]`) & `/new [path]`**:
  - Add `/workspace` bottom `ui::panel::Sheet` directory switcher (also opened
    by clicking `◆ dir@branch` in the footer) with current/recent workspaces,
    configured `workspace_roots` or local directory browsing (`→`/`Tab` descend,
    `←`/`Backspace` parent, `Enter` apply, `Ctrl+N` mkdir, `Ctrl+D` clear,
    direct `~`/relative/absolute path entry and paste).
  - Support `/new <path>` to bind a newly created Session directly to another
    workspace, and dual-state `/workspace` updates (draft `launch_workspace` vs
    live `session.update` + `launch_workspace`).
- **Footer Current-Request Usage & Context Window Percentage**:
  - Replace cumulative footer token totals with latest-request prompt occupancy
    and declared context window percentage (`used/limit (pct%) ↓out Rcache`, or
    `—/limit` after compaction), sharing `usage::CurrentRequestUsage`,
    `ContextUsage`, `format_compact_tokens`, and `styles.ctx_bar(pct)` with
    `/usage` for 100% consistent numbers and progressive narrow-width folding.
- **Tasks (`Ctrl+B`) Auto-Hiding Right Scrollbar**:
  - Reuse the main transcript's `App::scrolled_at` / `FLASH_TTL` /
    `scrollbar_glyph` contract in `Ctrl+B` Async Tasks (live embedded transcript
    and fallback views) so the right-edge scrollbar hides after 1 s of idle and
    reappears on scroll, drag, or pointer hover over the scrollbar column.
- **Reliable `/pause` & Explicit `/continue` Feedback**:
  - Remove accidental blank-Enter auto-resume; require explicit `/continue`
    (`paused · /continue resumes`), show usage notice when running `/pause` on a
    draft screen, emit `✓` flash confirmations, and display static
    `⏸ Paused · /continue to resume` (with zero idle spinner ticks) when an
    active Turn pauses at Host's safe step boundary.
- **Embed MiniCore Host 0.14.2 (`4c15e41`)**:
  - Safe-boundary `/pause` for active multi-step Turns (halting before next
    model request or tool batch) and refined `SUBAGENT_PROTOCOL` guidance
    preventing redundant `agent(send)` + final reply duplication via
    `message_id` references.

## 0.14.1 — 2026-12-01

- **Tasks (`Ctrl+B` / `/tasks`) right-side scrollbar click & drag**:
  - Enable mouse click-to-jump and thumb drag on the right-hand detail scrollbar
    for both live embedded child transcripts and fallback detail views, matching
    main transcript scrollbar physics (thickening `┃` → `█` while grabbed,
    tracking vertical drags even when the pointer drifts horizontally, and
    triggering lazy older-page loads near the top).
- **Compact `[delegation result]` parsing & `agent inspect team` display**:
  - Update `ui::delegated` to parse Host 0.14.1's compact unescaped
    `[delegation result] member=<m> outcome=<o> session=<sid>` final message
    format seamlessly alongside legacy JSON notifications from older persisted
    histories.
  - Render `agent(inspect, target: {"kind": "team"})` tool calls cleanly as
    `inspect team`.
- **Embed MiniCore Host 0.14.1 (`9458ecf`)**:
  - Static Turn-frozen `[System 4]` with on-demand `agent(inspect, target:{"kind":"team"})`
    for zero Prefix Prompt Cache invalidation, subagent hosted `web_search`
    inheritance & `settings.web_search` override, compact unescaped final
    delegation handoffs, and hybrid upstream-anchored denoised context
    compaction estimation.

## 0.14.0 — 2026-11-30

- **Async Tasks (`Ctrl+B` / `/tasks`) Agent & Role metadata + structured filter**:
  - Show `Agent <name> (<short_id>) · Role <role>` in the pinned Detail header
    and `Agent/Role` + pending inbox counts (`N⇥ M↳`) in the list subtitle.
  - Support multi-word AND filtering alongside `agent:`/`a:`, `role:`/`r:`, and
    `status:`/`s:` prefix filters.
  - Surface a clickable `Inbox · N steer · M follow-up (<reason>) · ctrl+i`
    summary row in Tasks Detail that opens the unified bottom `Inbox` sheet
    scoped to that child (`Esc` returns to Tasks).
- **First-class `agent send` / `agent inspect` rows & neutral receiver `Block::AgentMessage`**:
  - Keep `agent send` and `agent inspect` visible as standard tool rows in the
    sender's transcript instead of folding them away; display target, mode,
    message preview, and `HH:MM:SS` timestamp, and unfold `agent send` into a
    structured card (`Target`, `Mode`, `Message`, `Result`) instead of raw JSON.
  - Render incoming Agent-to-Agent messages on the receiver as `Block::AgentMessage`
    with a neutral thin rail (`│`), mode glyph (`⇥` steer / `↳` follow-up / `◆`),
    authoritative sender identity (`member` / `agent_name` / `role` / `relation`),
    and timestamp—visually distinct from blue User prompt blocks while folding
    beyond 6 lines and splitting `Worked` groups cleanly.
- **Unified bottom `Inbox` sheet (`/inbox [all|agent|user]`) & isolated editor queue bar**:
  - Keep the editor top preview bar strictly for User-origin queued messages as
    a compact 1-line preview of the latest pending item (`(+N more · click)` /
    `· click / alt+↑ edit`), clicking to open the unified `Inbox` sheet on `User`.
  - Show pending Agent inbox messages across the collaboration scope on the
    status bar right side (`N⇥ M↳ · /inbox`), clicking to open `Inbox` on `Agent`.
  - Reuse `ui::panel::Sheet` for `/inbox` with scope tabs (`[<target>] · All · Agent · User`),
    `/` filter, `e` edit via bottom multi-line Composer (removes on Host first;
    `Esc` cancels without ever auto-resending), `d` + `y` removal, `c` copy, and
    `Enter` jump.
- **Embed MiniCore Host 0.14.0 (`d57ed42`)**:
  - Dual independent `InputLanes` queues (`user_inputs` and `agent_inputs`) with
    human-priority batch consumption, `agent_next_step` / `agent_next_turn`
    protocol fields, `QueuedInputRecord.received_at`, `AgentSummary.role` /
    `SessionSummary.role`, authoritative `MessageSource::Agent` enrichment, and
    TLS ALPN `http/1.1` fix preventing `model driver panicked` against HTTP/2
    TLS endpoints.

## 0.13.11 — 2026-11-30

- Display delegated `member` handles directly across `agent` tool cards,
  completion arrival banners, and the `Ctrl+B` Async Tasks inspector (including
  unloaded standalone delegated receipts), and link `member`- and
  `children`-targeted `send`, `inspect`, `wait`, and `control` calls into their
  owning subagent cards.
- Embed MiniCore Host 0.13.11:
  - Concatenate `Role.instructions` and `Agent.instructions` into a single
    System message (and append `settings.instructions` on `agent(create)`
    rather than overwriting target Agent instructions).
  - Auto-load bounded workspace root `AGENTS.md` (32 KiB cap, canonical
    workspace containment) for top-level Sessions only, keeping delegated
    subagents lean.
  - Inject `available_agents` into top-level and `allow_delegation:true`
    Sessions, while isolating ordinary subagents to live per-request
    `delegation` (`self`, `parent`, dynamic `team`) context and concise
    collaboration & final-handoff rules.
  - Unify delegated instance naming on a parent-assigned, scope-unique `member`
    handle and add symmetrical `parent` / `member` / `children` routing across
    `send`, `inspect`, `wait(members)`, and `control({ member })` alongside
    preserved explicit ID targets.

## 0.13.10 — 2026-11-30

- Surface active non-default outbound transport profiles (`Outbound`) and custom
  model header counts in `/usage` (`Session` tab `ACTIVE FEATURES` and `c`
  clipboard summary export), kept synchronized on startup and `/reload` without
  performing Host calls during rendering.
- Embed MiniCore Host 0.13.10 (`8c8ea11`):
  - Trust OS system root certificates (`rustls-native-certs`) merged with
    `webpki-roots` and optional per-outbound `ca_cert_file` PEM bundles across
    HTTP/SSE and Responses WebSockets.
  - Add named `network.outbounds` profiles, `network.default_outbound`, and
    per-provider `outbound` supporting `http://`, `https://`, `socks5://` and
    `socks5h://` proxies, `no_proxy` bypass rules, and `"$ENV_VAR"` indirection.
  - Support optional `providers.<key>.headers` and `models[].headers` (Map or
    key-omitted List forms with `"$ENV_VAR"` support, case-insensitive same-name
    overwrite, and framing-header protection) while keeping local `bash` and
    file tools isolated from proxy settings and secret environment variables.

## 0.13.9 — 2026-11-30

- Fix transcript upward scroll and `Home` pagination so cold earlier history
  pages load on demand beyond the initial 120-record window, with an inline
  `↑ N earlier items` / `↑ Loading earlier history…` header indicator.
- Return `Confirm` (`Ctrl+D` Session deletion) and `AgentDelete` confirmation
  overlays to their parent `Sessions` / `Agents` picker instead of closing all
  overlays back to the Composer.
- Refine live transcript indicators and view feedback:
  - Replace static live step markers with a compact 2×2 Braille circular pulse
    (`⠐ ⠰ ⠴ ⠶ ⠦ ⠆ ⠂ ⠒`) distinct from the Composer status spinner.
  - Omit `tool rounds` from the Composer `Working` status line and `N failed`
    from `Worked` group summary rows.
  - Surface transient `✓` flash and `✗` error feedback consistently on
    full-screen view bottom bars (`ViewFeedback`).
- Upgrade `/remote` listener configuration and status UX: accept
  `[ws(s)://]ip:port` (defaulting to `wss://` self-signed TLS or explicit
  `ws://` plaintext), persist `remote_addr` in `tui.json`, resolve connectable
  LAN URLs when bound to `0.0.0.0`, and keep `/remote` open across start/stop.
- Embed MiniCore Host 0.13.9 (`506281a`: two-tier temporary delegated child
  Session retention across scope cascade and a 64-entry global LRU).

## 0.13.8 — 2026-11-29

- Add demand-paged `/tree` conversation branch navigation, exact historical
  prompt restoration without sending, `/fork` independent child copies, and
  `/duplicate [pick]` sibling copies, redesigned as a `pi`-style non-fullscreen
  adaptive bottom sheet (keeping the live transcript visible above, like
  `/sessions`) with true in-page DFS branch connectors (`│`, `├─`, `└─`, `┆`
  for earlier-page parents), branch-only indentation, active-path highlighting,
  `Tab` view filter modes (`All` / `User` / `Replies`), double-click confirm,
  full-width `▎ ` selection highlight band, and tracked scrollbar.
- Polish UI/UX alignment, spacing, chrome and color harmony across the TUI
  (preserving 4-row minimum Composer height and tool card padding):
  - Align Transcript cards, Composer text/caret, Welcome Card, Sheets and Footer
    onto one symmetric outer frame (1-column left margin and 1-column right
    margin, with the main transcript scrollbar placed cleanly in the right outer
    margin so it never overlaps card surfaces) and add contextual faint
    empty-draft placeholders.
  - Indent forked child Sessions (`├─ `, `└─ `, `│  `) under their `tree_parent`
    in the `Ctrl+R` Sessions picker (ordered by subtree recency, with `Copied
    from` provenance in the selected preview).
  - Hide the inactive 4-row Composer in read-only full-screen views (`/usage`,
    `/diff`, `F1` Help, `/context`, `/session`, `/remote`, `/error`) while
    retaining it in interactive `Ctrl+B` Async Tasks.
  - Unify full-screen view top divider rules, tracked scrollbars, uppercase
    section headers, and scannable `key_hints` (bold-dim keys, faint verbs,
    two-space separation).
  - Unify Dark/Light palettes around Catppuccin Mocha/Latte harmony with calm
    neutral borders; refine Markdown code blocks (chrome left rail excluded from
    selection copy), list bullets, headings, inline single-line user timestamps,
    narrow-screen Turn-end truncation, sheet column alignment, `Rename Session`
    input prompt (`› `), footer `◆` marker, and categorized `F1` Help.
- Optimize rendering performance and code modularity:
  - Cache `/diff` `Git` and `Session` tabs plus bounded per-file hunks in memory
    for the lifetime of an open `/diff` overlay (0-RPC tab switches and file
    stepping; `r`/`Ctrl+R` refreshes and `Esc` releases all cached state).
  - Add `UsageLayout` scroll-frame caching for `/usage` (computing only the
    active tab on cache miss) and precompute `/tree` previews, `/diff` visible
    indices, and static status spans (`Cow<'static, str>`) to eliminate hot-path
    per-frame allocations.
  - Extract shared chrome primitives (`chrome::{draw_scrollbar,tabs_width,render_tabs}`),
    eliminate production `clippy::too_many_arguments` suppressions, and split
    oversized modules (`app/composer`, `app/control`, `usage`, `ui/blocks`,
    `ui/views/usage`, `ui/snapshots`) into focused submodules.
- Align repository documentation to the unified `4 + 4` progressive-disclosure
  layout (`AGENTS.md`, `README.md`, `SPEC.md`, `CHANGELOG.md`, and
  `docs/{guide,architecture,development,requirements}.md`), removing obsolete
  archived/migration docs and adding cross-repo navigation.
- Embed MiniCore Host 0.13.8.

## 0.13.6 — 2026-11-29

- Add `/diff` top `[Git]  Session` tabs (`Tab` or click) to switch directly
  between live Git worktree changes and captured Session tool-write snapshots
  (with `All`/`Inside`/`Outside` scope filters and cached wrapped rows),
  replacing the separate `/diff session` argument.
- Embed MiniCore Host 0.13.6.

## 0.13.5 — 2026-11-28

- Redesign the footer bar: preserve hyphens in configured model IDs
  (`gpt-6-luna/max`), move model and compact lowercase single-word state badges
  (`web`, `auto`/`ask`, `remote`, `paused`, folding overflow into `+N`) to the
  left, and restore cumulative Session token totals (`↑in ↓out Rcache`) at the
  bottom right.
- Add an `ACTIVE FEATURES │ ENABLED TOOLS (N)` section to the `/usage`
  `Session` tab detailing model API, reasoning, web search mode (`live`/`cached`/
  `off`), approval policy, remote listener status, storage, compaction and all
  bound Session tools (included in `c` clipboard export).
- Embed MiniCore Host 0.13.5:
  - Support optional `default_model` in `host.json` and automatic 3-level
    default-model fallback (Agent default → Host `default_model` → first
    configured model) on startup/reload for open Sessions whose saved model was
    renamed or removed, while leaving valid and closed Sessions untouched.

## 0.13.4 — 2026-11-28

- Upgrade `/usage` (`Overall` tab) to query MiniCore Host's native `usage.query`
  RPC instead of scanning every Session from the frontend, backed by Host's
  incremental derived index (`data_root/usage/index.json`) and durable
  ephemeral memory-task ledger (`data_root/usage/ephemeral.jsonl`).
- Add `BY KEY · PROVIDER` (displaying `provider · API_KEY_ENV` profile names
  only, never secret values) and `TOP SESSIONS` (with `Enter` jump-to-session
  navigation) breakdown views (`k`), direct range shortcuts `1`–`5`
  (`7d`/`30d`/`90d`/`1y`/`All-Time`), `d` to toggle delegated task inclusion,
  and `r` to refresh.
- Embed MiniCore Host 0.13.4:
  - Upgrade `agent` tool orchestration (`F1`): add `target: { kind: "parent" }`
    and strict delegation scope routing isolation (`H7`), add batch
    `inspect(target: { kind: "children" })` (`H3`), retain bounded terminal
    receipts for released `memory` children (`lifecycle: "closed"`,
    `ephemeral_released: true`) instead of returning `AGENT_SESSION_NOT_FOUND`
    (`H2`), add root-scope active child cap (`MAX_SCOPE_ACTIVE_CHILDREN = 12`,
    `H4`), and add `wait(mode: "any" | "all", targets)` while keeping user
    `Steer` wake-up priority (`H10`).
  - Add read-only `usage.query` protocol method, Host aggregation engine, and
    `HostClient::usage_query`.

## 0.13.3 — 2026-11-28

- Add `/usage` (`/usage overall`) full-screen view (matching `/tasks` and
  `/diff` chrome) with `Session` and `Overall` tabs, card-surfaced token/cache
  KPIs, active & 60s-peak RPM/TPM, LLM success rate, average TTFT, generation
  speed, last-request context bar, `dsh`-style message breakdown bar, per-model
  and top-tools breakdowns, solid-tile activity heatmap (distinct shaded tiles
  for no-date/future, quiet dates and 4 active levels, zero blank holes),
  today's local active-hours bars, responsive layouts and clipboard summary
  export (`c`).
- Embed MiniCore Host 0.13.3 exposing per-response `model` and latency `timing`
  (`first_token_ms`, `duration_ms`) on `ModelResponseData`.

## 0.13.2 — 2026-11-28

- Embed Host 0.13.2.
- Initialize Session views from the subscription's first state; preserve
  subsequent updates without repeating the initial state query.
- Refresh model choices when Host configuration can change, not during ordinary
  Agent and Session catalog refreshes.

## 0.13.0 — 2026-11-28

- Share transcript layout, scrolling and fold handling between the main view and
  Tasks. Reuse incremental Markdown rendering in expanded Working groups.
- Keep one source of Session catalog metadata. Reduce Agent card and history
  updates that do not change the visible parent conversation.
- Remove obsolete Tasks activity rendering and the retired `/wss` completion.
  Keep `/remote` and the existing Tasks interactions.
- Reuse the projected editor row for cursor motion, including long paste chips.
- Simplify regression fixtures and compare directory identity in file-picker tests.

## 0.12.18 — 2026-11-27

- Embed MiniCore Host 0.12.18. Share connection settings across models through
  named providers. Responses streams default to SSE; providers can opt into WSS.
  Update older flat `models` entries as described in [Host resources](docs/guide.md#host-resources-roles-agents--reload).
- Control upstream hosted web search with `/search` for the current Responses
  Session and see its mode in the footer.
- Browse prompt templates with `/command` or `/cmd`; selection fills the editor
  without sending. `/cmd <name>` avoids built-in command name collisions and
  expands templates for both steer and follow-up input.
- Add explicit native clipboard paste (`Ctrl+V` / `Alt+V`): copied files insert
  path references; screenshot pixels are saved as temporary PNGs and referenced
  by path. Keep long-text paste chips and reject late replies to a changed editor.
- Replace recursive `@` file completion with an on-demand Host directory browser:
  separate filter, authorized parent navigation, absolute path jumps, quoted
  relative/absolute references, and keyboard/mouse selection without reading or
  sending file contents.
- Show untitled Sessions by their first user-prompt preview, distinct from manual
  titles and empty-session IDs, without renaming them or scanning history in the
  picker. Search includes the preview even after renaming.
- Keep Agent dispatch subjects visible on narrow terminals by reducing metadata first.
- Preserve named nested delegations’ actual task prompt previews in the details pane.
- Keep child drafts and text selection in their own Tasks pane, preserve nested
  task cards, and restore Working groups after recovering a streaming gap.
- Keep diff paths and page navigation stable, preserve Markdown code and copied
  list indentation, and let `/remote off` cancel a pending startup.

## 0.12.17 — 2026-11-27

- Show the selected child Session’s model, reasoning, storage, residency and cumulative token usage in Async Tasks. Output includes reasoning, and Cache counts reads only.
- Simplify task and session commands; keep advanced controls in the Session view
  and stop the selected child from Tasks without changing Esc navigation.
- Embed MiniCore Host 0.12.17.

## 0.12.16 — 2026-11-26

- Flatten Async Tasks (`Ctrl+B` / `/tasks`) across the entire root delegation
  scope (direct L1 children and nested L2 grandchildren), hide automatically
  delegated child Sessions from the `/sessions` picker, and display short task
  names (`name` + short ID) alongside dispatcher attribution (`from main` /
  `from <name> (<short_id>)`).
- Embed MiniCore Host 0.12.16 (default max delegation depth 2, default `memory`
  storage mode for delegated Sessions, optional task `name`, and immutable
  `delegated_by`/`delegation_root` Session provenance).

## 0.12.15 — 2026-11-26

- Add on-demand `/remote` (alias `/wss`) remote Host access for `minicore-web`:
  - Expose the embedded Host over direct WSS (reusing configured `remote.tls_cert`
    and `remote.tls_key` PEM paths in `tui.json`) or authenticated local plain WS
    over IPv4/IPv6 (e.g. `[::]:8443` fronted by a reverse proxy or Cloudflare
    orange cloud -> `wss://`), with optional `remote.public_url`.
  - Generate a one-time 24-character OS CSPRNG access key in memory (never written
    to disk or logs), hand off Host operator control from the terminal to the
    connecting Web client without dropping subscriptions, and preserve the active
    runtime key across `host.reload`.
  - Show a full-screen Remote overlay displaying address, listening mode, access
    key, live connected/operating client status and current Host activity (`c` copy
    key, `u` copy url, `s` show/hide key, `r` rotate key, `Esc`/`q` stop, revoke
    remote clients and reclaim terminal control).
- Embed MiniCore Host 0.12.15 (`serve_ws`, shared `load_tls_server_config`,
  trusted local `release_operator`/`reclaim_operator`, live `NetworkStatus`
  subscriptions and reload-safe runtime network key override).

## 0.12.14 — 2026-11-25

- Unify TUI popups, bottom sheets and full-screen views on shared UI modules
  (`ui::chrome`, `ui::panel::Sheet`, `ui::views::{split, page}`):
  - Float `/` slash command and `@` file semi-popups directly above the pinned
    composer while keeping the Activity Line visible, displaying structured
    arguments, active-value and hotkey badges, `PgUp`/`PgDn` paging and
    zero-match hints.
  - Align `/diff` with `Ctrl+B` on the shared two-pane split workspace (compact
    1-line searchable file list, `Ctrl+U` clear, `List ↔ Detail` focus,
    narrow-screen list ↔ detail toggle, live `Ctrl+R`/`r` refresh, scrollbar
    and dual-pane mouse navigation).
  - Preserve per-task unsent drafts in `Ctrl+B`, surface live elapsed durations
    and prominent `⚠ Waiting for approval` banners, unify `▎` selection
    highlights, `/ ` filter prompts and single-click select / double-click
    confirm across all bottom sheets, and render `F1` Help, `/error`,
    `/context` and `/session` via the shared scrollable page layout.
- Decouple asynchronous `agent` delegations from inline `Working`/`Worked`
  groups: keep dispatch calls as compact single-line sync steps, hide internal
  `agent completed` banners from the main conversation, report live async status
  (`⚠ N needs input · M running · K failed · C completed · ctrl+b`) on the
  single Activity Line above the editor, and upgrade `Ctrl+B` (`/tasks`,
  `/children`) into a full-screen searchable Async Tasks workspace where the
  right pane loads and renders the selected child's real `Working`/`Worked`
  conversation with full scrolling, in-place folding, and an isolated bottom
  composer to message the child directly (`→`/`Tab` scroll, `Enter` message,
  `Ctrl+E` full view, `Ctrl+G` goto, `Ctrl+Y` copy).
- Accept an optional positional `[WORKSPACE]` argument (e.g. `minicore .` or
  `minicore ./project`) as shorthand for `--workspace <DIR>`, and reject
  non-directory workspace paths before fullscreen startup.
- Catch misspelled single-line slash commands with arguments (e.g.
  `/reanme title` → `did you mean /rename?`) before sending them as prompts.
- Embed MiniCore Host 0.12.14:
  - Route all `agent(send)` calls through `steer` (`next_step` when target is
    busy, immediate new Turn when idle) so child-to-parent and peer messages
    never get trapped in `next_turn` behind a long orchestration Turn, wake
    `agent(wait)` promptly, and cannot arrive out of order after completion.
  - Return structured, actionable diagnostics from `apply_patch` on syntax,
    empty-hunk, header-mismatch, and ambiguous-match errors instead of an
    opaque `tool invocation is invalid` failure.
  - Simplify approval modes to `ask` and `auto` (removing `read_only`) and
    support cross-workspace `read`, `write`, `edit`, `apply_patch` and
    `bash(cwd)` paths: `ask` prompts before outside-workspace reads (`Medium`
    risk) and outside-workspace writes/commands (`High` risk) while auto-allowing
    workspace reads and spilled tool-output logs; `auto` permits both inside-
    and outside-workspace calls directly.
  - Bound `bash` stdout/stderr returned to the model to 8 KiB head + 8 KiB tail
    (≤ 16 KiB per stream) on clean UTF-8/line boundaries and automatically spill
    complete raw output to a temporary log file (`full_output_path`) when
    truncated so the model can inspect any range via `read`.
  - Expose configured `Available models` in system context for every Agent and
    subagent, and list available model IDs on unconfigured-model errors.
  - Batch consecutive queued `MessageSource::Agent` `follow_up` messages into a
    single Turn instead of spawning one Turn per delayed child message.
  - Bound default `agent(inspect, include_output: true)` Session history reads
    to the latest tail (6 items, `provider_replay` stripped, 32 KiB cap) so
    inspecting a child cannot flood parent context.
  - Cap compaction utility reasoning effort to `low` (when supported) and enable
    up to 3 retries so automatic compaction completes quickly and resiliently.
  - Await in-flight `activity_only` metadata checkpoints in async Session
    updates instead of rejecting self-updates with `SESSION_BUSY`.
  - Allow partial `settings.execution` / `compaction` overrides in `agent`
    tool calls, default omitted `agent(wait)` `timeout_ms` to 60s, and guide
    delegated children not to spam parent progress `follow_up` messages.
  - Allow non-terminal `output_item.done` `phase` updates and proxy reasoning
    `status`/empty-`content` normalization in Responses SSE streaming, and attach
    concrete diagnostic reasons to `InvalidProviderResponse` errors.

## 0.12.13 — 2026-11-25

- Unify expanded non-Agent tool cards (`bash`, `read`, `edit`, `write`,
  `apply_patch`, etc.) with the Agent card layout: keep the collapsed step
  header row intact on line 0 and unfold the detail card indented one level
  (`  ▎`) directly underneath it, aligning its rail with the tool name and
  running output rail.
- Stop spinning finished thinking blocks in an open `▾ Working` group: only
  blocks whose thinking is actually streaming (`streaming: true`) animate their
  spinner, and a closed `▸ Working` group's latest thinking row settles back to
  `∴` as soon as that thinking step finishes.
- Keep internal child-Agent delegation result JSON notifications out of the
  dock's queued-input preview above the composer, count only user-authored
  queued messages in `N queued · alt+↑ edit` (showing pending delegation results
  separately as `N agent results`), and restrict `Alt+↑` recall to
  `MessageSource::User` inputs so child results are never removed or pasted as
  JSON.
- Reset unfinished streaming output buffers cleanly when a model request retries
  from byte offset 0 after partial output.
- Embed updated MiniCore Host retry and scheduling behavior: retry any model
  error up to three times (four total attempts) before stopping cleanly, and
  stop automatically pausing Sessions on Turn failure (`failure_paused`).

## 0.12.12 — 2026-11-25

- Redesign the conversation layout without changing the data model; the rules
  are written down in `docs/ui-spec.md`.
- Show each folded tool as one row: state glyph (`●` `✓` `✗` `⊘`) in the
  rail column, real tool name in the content column, subject and right-aligned
  facts, so an opened card keeps the same left edge. A running tool shows its
  last three output lines; a failure says `failed` and wraps its full error
  reason in the opened card. Every visible block and step row keeps one blank
  separator row for consistent scanning and click targets.
- Keep a delegation's whole life in one Agent card: one row folded (with the
  child's newest steps while it runs), and opened, keeping that header row
  intact on line 0 with the detail card indented one level underneath it
  (padded top and bottom with wrapped facts, a `Task` section when multi-line
  or clipped, a three-entry activity window, the delivered Markdown result and
  the way into the child). Backfill delegated task titles and dynamic Agent
  names across history pages and late invocation reads; attribute parent `wait`
  calls only to unsettled children, show `parent waiting` while a wait runs,
  and restore saved tool durations from persisted timestamps on reopen.
- Fold a Turn's work immediately from its very first step (thinking, text, tool
  or Agent), one group per run between user messages (a steer starts a new run,
  a child's result does not): `▸ Working · 6 tools · 2 agents` with its newest
  step underneath while running (and a spinner while it thinks), settling to
  the single summary row `▸ Worked 42s · 14 tools · 2 files changed · 1 failed`
  once done. While a run goes on, thinking, tools, Agent cards and text all fold;
  once done, only the final assistant answer stays outside `Worked` while every
  other step (including thinking on the final response or a thinking-only Turn)
  folds inside. Open groups show their steps one level in with uniform one-row
  spacing. Opening a live `Working` group or running step while following keeps
  `Scroll::Follow`. Fix `Ctrl+O` cache invalidation for pinned cards and notes
  inside groups, prevent rapid clicks on foldable rows from triggering word
  selection, and make `Ctrl+F` search Agent cards, skip absorbed blocks and
  open closed groups.
- Use neutral card surfaces and `⊘` glyphs for cancelled/denied tools, Agent
  cards, standalone delegated results and `Ctrl+B` rows; reserve failure red
  for actual failures. Standalone delegated result cards can be toggled by
  click and offer a clickable footer to load earlier history; `Ctrl+B` notes
  when earlier history is not yet loaded.
- Support CommonMark CJK bold spans adjacent to fullwidth punctuation (such as
  `**提示：**另有`) outside code blocks and inline code, fix singular
  `1 earlier step` wording, and show `/cancel stop` alongside `↰ esc back` in
  a busy child Session.
- Fold thinking to one `∴` row with its newest heading; click it to open.
- List queued steers and follow-ups under the activity line, and keep a blank
  row between the status and the editor.
- Replace the header with a welcome card, and the dock with one activity line
  that appears only with content: status and whole minutes on the left, only
  the keys that work now on the right (`N queued · alt+↑ edit`, `N delegated · ctrl+b`). The footer shows
  workspace, branch and Session title on the left and model, reasoning and
  approval on the right; response usage moved to `/context` and `/session`.
- Add Ctrl+B and `/children`: the conversation's delegations, newest first;
  Enter opens the child Session.
- Give sheets one frame (title and count in the top rule, keys in the bottom
  rule, `→` pointer, `✓` current), show Context and Session as full-screen
  views, preview the selected Session, and let F1 help filter as you type.
- Quiet the palette to two colour signals (user accent and failure) with one
  neutral rail grey in both themes.

## 0.12.11 — 2026-11-23

- Embed Host 0.12.11 at immutable revision
  `6badd94e91a8e1ebf6aa04d67dd6e34898ad79cb` (SPEC 4.11.6): transient model
  failures retry while nothing was shown, mid-turn compaction keeps the active
  request, tool failures state their reason and local failures are `failed`,
  bash output reaching the model is bounded with an omission count, and the
  agent tool defaults its targets and inherits the caller's settings.
- Keep `--workspace`/the startup directory for new Sessions; do not open a
  default Session from another workspace at startup.
- Show user messages with their own line breaks and fold long ones; break CJK
  text between characters without stranding punctuation.
- Render delegated results as cards with outcome and final answer; title Agent
  cards by their task with progress and one line per tool; add `/child` and
  Esc-to-parent navigation, and `/cancel`.
- Show Turn duration and file changes on the end line; show saving only when it
  has not happened. Keep one title row for folded and expanded tool cards, count
  real edit replacements, read failures and directory listings as text and mark
  stderr.
- Unify pickers (pointer, current mark, Esc wording, empty states), group the
  command palette with current values, give enumerated commands their choices,
  check arguments before sending while keeping the draft, confirm `/close` and
  Session deletion with `y`, and say plainly why `/compact` waits.
- Make an Esc-cleared draft restorable with Ctrl+Z; render headings, code blocks
  and task lists without Markdown syntax; draw the jump-to-latest row as a bar;
  follow the terminal background (`COLORFGBG`) when no theme is configured.

## 0.12.10 — 2026-11-19

- Keep untitled Sessions under their short ID in `/sessions`, even after
  opening their history. Only a saved title replaces the ID.

## 0.12.9 — 2026-11-19

- Embed Host 0.12.9 at immutable revision
  `e05bb4b890f79ccf51ed1f5f76dc6f2e46e74ecc`. The Responses adapter accepts
  advisory `response.metadata` for the active response without bypassing final
  completion validation. Session pause and resume behavior is unchanged.

## 0.12.8 — 2026-11-18

- Align the TUI and embedded Host package versions to 0.12.8 without changing
  runtime behavior, native formats or the external dependency graph.
- Pin Host 0.12.8 to immutable revision
  `2a88d4771bf7a12c14f6290dbe0b6ce265092886`; update current version documentation
  and the four version-bearing terminal snapshots.

## 0.12.7 — 2026-11-18

- Keep delegated child conversations in the original startup Agent card after
  the tool returns. Show native reasoning, responses, tool activity, partial
  failures and settled completion in bounded recent previews.
- Link later sends to the original card; give a new delegation into the same
  Session its own card. Opening a child preserves the parent's draft and view.
  Released child history is explicitly unavailable, not reconstructed.
- Preserve native identities, original result bodies, keyboard ownership,
  local/global folding, selection and transcript spacing. Read native history
  metadata without restoring child execution or adding a frontend scheduler.
- Embed Host 0.12.6 at immutable revision
  `02c7558b7eff324f2f83557305d921912a4dce74`, following SPEC 4.11.5.
  Keep the existing external dependency graph.

## 0.12.6 — 2026-11-15

- Accept the Unix legacy ESC LF form of Option/Alt+Return as a follow-up in the
  composer. Crossterm reports it as Ctrl+Alt+J; plain Ctrl+J remains a newline.
  Use the existing Host admission and next-turn queue while idle or working.
- Restore macOS terminal profile guidance for Terminal.app, iTerm2, Ghostty and
  kitty, including an iTerm2 mapping limited to Option+Return. Explain that the
  terminal must preserve the modifier and surface this setup in F1 help.
- Retain focused picker and interaction ownership, paste text, ordinary Enter,
  empty-draft behavior and Windows key handling. Keep the immutable Host 0.12.5
  dependency and existing external dependency graph.

## 0.12.5 — 2026-11-15

- Keep real Responses reasoning parts and items on separate logical lines
  during streaming, canonical display and history reopen. Token fragments
  within a part still concatenate, and existing line breaks are preserved.
- Use one separator row between visible transcript blocks. Empty Assistant
  projections from tool-only responses consume no rows while retaining their
  native identities for late-output suppression. Keep blank lines inside tool
  output and code, including after folding, resizing and history reload.
- Preserve unchanged body caches and align anchors, hit testing and selection
  with actual visible rows; keep partial-response markers at narrow widths.
- Embed Host 0.12.5 at immutable revision
  `355d4b8bac4a3a634cd83a49fbf33fea7b67a262`, following SPEC 4.11.4.
  The provider retains original reasoning replay items and raw validation while
  including emitted separators in canonical reasoning checksums. Storage formats
  and the external dependency graph remain unchanged.

## 0.12.4 — 2026-11-15

- Accept terminal paste in Find and the Sessions, Models and Agents filters.
  Append normalized single-line text, refresh matches and selection, and
  preserve the conversation draft. A changed Session filter clears pending
  deletion confirmation.
- Make forward Delete and nonempty Ctrl+D separate undoable edits, including
  graphemes, selections and complete paste chips. Real deletion clears an
  abandoned redo branch; deleting at the end preserves valid redo.
- Show the existing stable short Session ID on every picker row and reserve
  it before clipping long titles and optional details, including while Sessions
  run and after renaming. Keep full native targets and stored titles unchanged.
- Embed Host 0.12.4 at immutable revision
  `667f0923b827fea9b5fdb60f75a21f5369e44193`, following SPEC 4.11.3.
  This Host release updates the specification and version metadata without
  adding backend execution or storage behavior.

## 0.12.3 — 2026-11-15

- Embed Host 0.12.3 at immutable revision
  `dbaaa8175780759b84d26e0519aa4b27ced5f8f4`, following SPEC 4.11.2.
  Preserve its safe upstream HTTP and stream error messages
  through live failure details, reopened native history and complete Markdown
  export. Keep Host's fault cause in startup, partial reload and shutdown errors.
- Add `/error` to recall and copy the last operation error after its notice is
  dismissed, retaining its original Session identity. Clicking a failed Turn
  opens its complete details; `Ctrl+O` and F1 help explicitly include failures.
- Wrap only the visible prefix of collapsed failures. Bound JSON result head preview
  serialization before allocating discarded output, retain accurate complete
  line counts and point truncated previews to `/export`.
- Verify HTTP and SSE error propagation with a loopback provider and real
  in-process Host, including frontend reopen, pagination, display and export.

## 0.12.2 — 2026-11-15

- Embed Host 0.12.2 at immutable revision
  `2f149145304c7cf6fd3271da937000b6e8593cbd`, with SPEC 4.11.1
  configuration references and flat schema-3 storage. File-managed defaults require their declarations; no snapshot recovery
  or old-data migration is performed. Session configuration stays independent.
- Share independent native-home config/data defaults, read `tui.json` locally,
  and use `config/commands/` without searching the old template path.
- Initialize missing example files when `host.json` is absent, including when
  empty Agent/Role directories already exist; never overwrite user files.
- Protect flat Agent metadata and Session history from diagnostic log output.
  Preserve the existing terminal layout, rendering and interaction behavior.

## 0.12.1 — 2026-11-14

- Embed Host 0.12.1 at immutable revision
  `c7bd16b4e36c94f587aa4802b3298617dc088478`, retaining shared JSON configuration
  and the Host's local fixes.
- Stop terminal event reading during Ctrl+G external editing and restore the
  fullscreen view without a cursor-position query. Retain the edited file and
  report its path if terminal restoration fails.
- Refresh the original resident Session's metadata after rename so catalogs and
  details agree, including when navigation precedes completion.
- Reject invalid explicit `/reasoning` levels with supported values and preserve
  the current setting; only the argument-free command opens the picker.
- Report asynchronous native compaction failures once in the conversation notice,
  including the Host fault and the originating background Session. Preserve the
  reading position; acceptance, success, unchanged and cancellation are not failures.

## 0.12.0 — 2026-11-14

- Embed Host 0.12.0 at immutable revision
  `2f5344d2e8cfb6e49d11cf1b188381264f8ee7fa`, following SPEC 4.11.0.

- Use `--config-dir` for shared JSON configuration and `--data-root` for runtime
  storage. Read local preferences from `tui.json`; store accepted input recall
  in `<data-root>/tui/history.jsonl`. Remove old path flags, TOML and the global
  Agent-defaults file and command.
- Let Host load `host.json`, reusable Roles and keyed Agent declarations at
  startup and directory reload. Preserve native Agent identities and existing
  Session settings; show actual partial reload results without automatic retry.
- Create dynamic Agents by copying the selected Agent's native Role, instructions
  and Session defaults without file management metadata or Session overrides.
- Reuse Host's shared JSON starter generator and retain terminal interaction,
  Session controls and the production resource/diagnostic startup boundary.

## 0.11.0 — 2026-11-14

- Index native history positions and identities per installation batch; preserve
  unchanged block revisions and avoid sorting unchanged or already ordered history.
- Bound tool output allocation before copying, borrow tool input from native
  arguments, and avoid duplicate argument installation and result formatting.
- Use one coalescing catalog reader for actions and observed progress. Separate
  workspace status reads from unrelated controls and skip unconfigured workspaces.
- Count background Sessions without cross-product scans or copied address strings.
  Keep a new Session's first input only in its original creation owner.
- Preserve drafts and recovery files when external-editor output cannot be read.
  Defer the default Host configuration candidate on reopen until explicit reload.
- Remove unused conversion APIs, write-only state and an unused direct dependency.
  Preserve embedded Host 0.11.0, terminal behavior and native recovery contracts.

## 0.10.0 — 2026-11-13

- Embed Host 0.11.0 at immutable revision 32f074c57868533af81b0c6491440bae24b872c8
  and use its typed in-process Rust client. Remove the old Agent subcommand,
  child process, stdio RPC client and frontend protocol DTOs.
- Remove Webpage/phone operation, listeners, authentication, TLS/pairing state,
  browser assets and remote settings from the TUI.
- Split terminal preferences, native Host configuration and new-Agent defaults.
  Preserve saved native configuration; old Agent stores are not migrated.
- Add Agent selection/creation/start/stop/deletion and default management, native
  Session lifecycle/residency/scheduling actions, and revision-checked settings.
- Bind sends, cancellation, interaction answers and asynchronous results to their
  original native identities. Retain uncertain acceptance for explicit F8 review.
- Use native observation, fixed byte-range output recovery, canonical history
  positions, fixed pagination windows and complete streaming Markdown export.
- Display complete tool arguments, native progress/delegations, actual retry and
  persistence state, native context facts and paged workspace diffs.
- Preserve the terminal editor, Markdown, selection, scrolling, folding, cached
  rendering and platform-specific input handling. Event delivery is bounded and
  idle views do not tick.
- Restore the terminal before supervising real graceful Host shutdown. Keep
  blocked cleanup visible; force shutdown requires explicit user action.
- Replace old RPC harnesses with real in-process Host regression tests and local
  Chat Completions/Responses provider integration, including persistence/reopen.
  Update Linux/macOS/Windows checks and all four package manifests.

## 0.9.9 — 2026-11-02

- Bundle Agent 0.9.5, preserving one execution owner while a turn finishes and
  a queued successor starts. The Agent RPC and phone protocols are unchanged.
- Keep foreground history loading and export responsive while completion or
  history recovery is stalled, without increasing the shared read-memory budget.
- Share recovery identity capacity across waiting sessions without losing retry
  counts or already-settled results. Capacity warnings clear after
  retained work is admitted again; warnings for missing content remain visible.
  Deleting a resident session also wakes waiting recovery work.
- Keep in-flight result reads when their catalog entries expire or a history
  watermark advances, so verified completed output is still handled.
- Explain completed bodies that cannot be placed: retained entries show a
  persistent retry hint after bounded retries; expired entries report the loss
  without promising that `/recover` can read them again.
- Remove unused pre-install bookkeeping and a test-only session accessor;
  installing a load still refreshes its control snapshot unconditionally.

## 0.9.8 — 2026-11-02

- Adopt Agent 0.9.4 and require Agent RPC v4, including the `workspace.status`
  and `tool.output` capabilities, before session operations. The phone WebSocket
  protocol stays v3.
- Read the workspace branch directly and refresh context independently, keeping
  periodic context updates free of Git queries. Terminal and phone share the
  same per-session branch observation.
- Preserve literal `[truncated]` lines in tool output and transcript search.
  Truncation uses structured metadata; old history without a distinct marker
  identity keeps that line as text.
- Remove unused wire fields, the obsolete `--config` migration diagnostic and
  an unused standalone control probe. Terminal and phone layouts, input behavior,
  control snapshots and result recovery are unchanged.

## 0.9.7 — 2026-11-02

- Adopt Agent 0.9.3 and require Agent RPC v3 before starting session operations.
  Control snapshots own execution, queues and interactions; input receipts and
  lightweight turn results no longer carry duplicate control state.
- Pass structured tool and workspace change references through terminal and
  phone diff queries, preserving their revision and workspace identity.
- Preserve terminal and phone layouts, input behavior, history recovery and
  completed-result reconciliation while removing the obsolete control events.
- Start acceptance-test PTYs without a threaded pre-exec callback, reap owned
  leaders before group checks, and require actual disappearance of macOS zombie
  groups. Failed helpers retain their full diagnostics within the existing bounds.
- Keep loopback test providers independent of reverse DNS, and drain PTY output
  through process exit so terminal tails cannot block macOS fixture cleanup.
- Include revision-pinned backends in packaged `BUILD.txt` manifests.

## 0.9.6 — 2026-11-01

- Reduce web Markdown parsing work for ordinary text, code fences and streaming
  checkpoints while preserving the rendered content.
- Reuse answer DOM during reasoning and recovery-label updates, avoid rebuilding
  already-visible search matches, and compute fold/group signatures once per group.
- Share prepared state and body annotations across connections viewing the
  same session, preserving independent snapshots and recovery updates.

## 0.9.5 — 2026-11-01

- Reduce per-delta work in long conversations and repeated scans when early
  body events become known, preserving their turn boundaries and cache limits.
- Reduce allocations when synchronizing retained conversation content to phones.
- Render only the visible composer rows and avoid invalidating unchanged search
  matches, preserving selection, cursor and expansion behavior.
- Reuse parsed streaming Markdown across fold changes and reduce wrapping work
  for long paragraphs with many styled spans.

- Share local and phone request preparation while keeping their original drafts,
  acknowledgements and focus behavior. Pending phone operations retain an explicit
  draft, stored-session or resident target through delayed replies.
- Simplify recovery errors, retry state and read metadata, and group session body,
  completion and history handling by responsibility. Existing control snapshots,
  body recovery limits and terminal/web interactions remain unchanged.

- Background work and delayed replies target their original resident session
  without changing the selected view or another session's draft and scroll.
- Local and phone mutations share typed execution and receipt validation. A
  session-wide tool approval takes effect only after the Agent accepts it.
- Renaming and deleting idle background sessions use the correct instance and
  storage request fields.
- Malformed control snapshots and stdin failures close the RPC connection visibly,
  even under event pressure; cancelled calls release their pending waiters.
- Completed result reads preserve the Agent's request and usage totals, including
  turns whose wait response was missed, without counting a successor's usage twice.
- Accepted prompt history and theme writes run serially off the event loop and
  flush on orderly exit. Reload composition also runs outside the reducer.

- Overlapping history recovery and pagination keep each source row once,
  including result-only pages and the compaction summary's shared item position.
  Rebuilt history retains scroll anchors, live output and canonical tool details.
- A delayed predecessor wait settles and counts only its own tools; late body
  events no longer change the successor's working line or trim its output.
- Local inputs whose acceptance is unknown remain separately reviewable with F8
  or `/unconfirmed`, without replacing a new draft or entering ordinary prompt
  history. Editing keeps that uncertainty; resending warns about possible
  duplication and uses a new operation against the original target.
- Late steering stays at its Agent-reported request boundary before the original
  turn's terminal and successor, including identical-text inputs and incomplete
  turns. Inputs arriving after canonical installation cannot resurrect that body.
- Quitting waits for the Agent child to finish after its shutdown acknowledgement
  instead of interrupting its final cleanup; an unresponsive child is still
  terminated within a bounded deadline.
- Completion recovery shares its two read slots fairly across resident sessions.
  A recovered saved tail keeps an explicit warning for unknown missing unsaved
  turns, and late tool-record save facts update already-restored cards.
- Persistence blocking stays visible while idle and alongside an actionable
  interaction. A missing or oversized completed body keeps its turn identity,
  known outcome and saving status instead of disappearing with a notice.
- Bounded history catch-up keeps its verified newer window and `/recover`
  continues the actual missing range. Older pagination cannot hide a missing
  newer suffix; saved-history anchors also preserve order when result reads
  finish out of order, and delayed waits preserve successor token usage.
- Tool text-input questions use a separate answer editor without consuming the
  conversation draft. Answers keep their exact interaction target, and a newer
  prompt cannot be replaced by a delayed old reply. An answered tool question
  finishes as done in live output, history and restored tool details.
- Phone protocol v3 targets operations by session/load and stable input or turn
  identity. Input ACKs wait for the Agent result; unknown acceptance stays
  unconfirmed, and edit text returns only to the originating operation.
- Unknown-turn body and tool events wait in a bounded cache until the Agent
  confirms their identity. Recovery keeps newer live output, unsaved turns and
  drafts, and `/recover` retries an exhausted read without resubmitting input.
- Control state — what is running, the queue, the paused flag, a waiting
  interaction, compaction and a blocked session — comes from one authoritative
  snapshot the Agent pushes (or from `session.state`), applied whole. A turn's
  body, outcome and saved state are still confirmed by `turn.wait` and
  `turn.result`. A missed turn is discovered from the completion catalogue and
  read back, so a session keeps its history even when events were dropped.
- A turn's canonical body is installed once, from a result identity checked on
  every page; a turn the client never streamed is placed where the catalogue says
  it belongs. Its turn-end line says when the Agent could not save it.
- A snapshot arriving during its session's pending open is held (at most two,
  128 MiB total) and installed by that open; overflow forces a fresh
  `session.state` rather than leaving control empty.
- The client admits the Agent's 64 MiB control frame and may send a request up
  to the Agent's 8 MiB ceiling, so a maximum 256 KiB input can actually be
  submitted instead of being refused. No input is truncated to fit a limit.
- History and turn reads keep the existing transcript and report an error or an
  oversized item instead of installing an incomplete or invalid result.

## 0.9.0 — 2026-10-30

- On Windows the welcome header and the remote status screen write the home folder
  as `~`, as on other systems.
- The sessions picker marks a background session whose last turn failed and that
  you have not opened since as `failed` (in the failure colour) instead of `new`.
- An approval or choice prompt takes its answer keys (`y`, `a`, `n`, `Enter`) only
  after half a second, and any other key pressed meanwhile restarts the wait, so
  text you were typing when it appeared cannot answer it. `Esc` and `↑` / `↓` act
  at once.
- While an approval waits, `PageUp`, `PageDown`, `Ctrl+↑` / `Ctrl+↓`, `End`,
  `Ctrl+O` and `Ctrl+T` still scroll and fold the transcript.
- A provider's error code or type can no longer reorder or restyle the failed
  turn's line in the transcript.
- With `--agent-config`, an empty `config.toml` is an error again instead of being
  ignored; a missing one still means defaults.
- The sessions picker finds an untitled background session by a word of its first
  prompt and Ctrl+D names it that way, and the filter also matches the
  workspace folder name.
- The bell no longer rings when you leave a session whose turn is still running,
  and it rings for a long turn's approval even while another session waits for
  one.
- Web client: pin sessions to the top of the session list (a collapsible Pinned
  group, "Pin to top" in a session's ⋯ menu; pins stay on the device), and
  sessions that finished a turn in the last 30 minutes get a green dot and a
  stronger time. A session that just ran now leads its workspace group. The
  open list holds its order, except that a session that starts waiting for
  approval moves to Needs you at once, so a folded group never hides it.
- A session's time in the session picker and on the phone is its last activity:
  it advances when a turn finishes, in the foreground or the background, instead
  of staying at the time the session was opened.
- Web client: the conversation is denser and follows one rhythm. Tool and
  thinking rows are 32 px (36 px on touch) with 2 px between them, 12 px
  separates text, tools and steering inside a turn, and 24 px separates turns.
- Web client: a round ↓ button above the composer jumps to the latest message
  whenever you are scrolled well above the bottom, and becomes the "New output"
  pill when output arrived meanwhile. `End` does the same outside text fields.
- A message is never held back by a compaction that follows the previous turn: the
  Agent compacts only before a turn starts, so the "Waiting for compaction"
  state is gone and a refused message returns to the composer.
- The context view and the phone's context sheet list the last compaction without
  an "(automatic)" or "(manual)" origin, and the turn-start one reads "Last
  automatic compaction"; a turn-start compaction that failed is reported once.
- Web client: when the next approval replaces an open one, its sheet starts
  fresh instead of keeping the deny form and reason typed for the previous one.
- iPhone: tapping the composer no longer zooms the page in and leaves it
  zoomed; the composer sits on the keyboard and returns to the bottom when the
  keyboard closes, and a pinch zoom no longer resizes the app.
- iPhone: the session drawer reaches under the status bar instead of leaving a
  grey strip above it.
- The Agent now keeps each session's queue of messages and the TUI only shows
  it (the new Agent input queue API, `input.push` and friends, replaces
  `turn.send` and `turn.steer`). `Enter` sends a steer, which reaches the running
  turn at its next request or starts a turn when idle; `Alt+Enter` (or
  `Ctrl+Enter`) queues a follow-up that starts a turn of its own once the running
  one has ended. Steers run before follow-ups, and the dock lists the messages in
  that order. A steer leaves the list and appears in the transcript, in order,
  when the running turn takes it, and a turn the Agent starts from the queue gets
  its own wait in the foreground and in background sessions alike.
- An interrupted or failed turn pauses a queue that still holds messages: the
  dock says `paused · enter resumes · alt+↑ edit`, and `Enter` on an empty draft
  resumes it (a draft sends and resumes it, older messages first). `Alt+↑` takes
  every queued message back in the TUI, the web tray offers Edit and Delete on
  every row until the running turn takes it, and a session with queued messages
  cannot be deleted.
- The phone's queue rows no longer carry a `sent` marker, and the `[loop]` key
  `max_pending_steers` is gone from `config.toml`: the Agent no longer has a steer
  limit of its own, only a bound of 32 queued messages per session.

- Confirming an IME candidate with Enter no longer submits the message when
  Safari reports the key outside composition with key code 229.
- Finished work folds separately between steering messages, preserving the
  order of instructions and tool calls with per-segment counts and durations.
- Settings switches use the full row width, with readable descriptions and
  right-aligned controls on phones and desktops.

- Built-in backend: Agent 0.8.2 with Runtime 0.8.0, pinned by tag (0.8.0 before).
  A failed turn now carries what the provider said: its HTTP status, error code
  and type, and the full message. Automatic compaction is decided only before a
  turn starts, from the context the provider last reported, so restarting no
  longer compacts a session early; nothing is compacted automatically when a
  turn ends.
- Workspace-grouped session lists use denser single-line rows with more room
  for titles; desktop row actions replace the time on hover or keyboard focus.
- The composer uses a lighter, compact toolbar: transparent icon and context
  buttons, smaller model text and primary button, with larger touch hit areas.
- Web client: the status strip above the composer follows the running tool.
  The composer toolbar gains an Approvals shield (the tools allowed for the
  session) and the context share, and its
  placeholder says what typing does while a turn runs. Finished steps of the
  running turn recede while the running one stays bright. The session list
  groups sessions by workspace under Needs you and Running, with folding,
  "Show N more" and `Ctrl/⌘+Shift+F` to search.
- A failed turn now says what went wrong: the TUI and the web client show the
  provider's HTTP status and code, a plain explanation with what to do next, and
  the provider's own message (three lines, opened whole with `Ctrl+O` in the TUI
  or "Show full message" and copied with Copy in the web client). The web card
  offers Compact now or Switch model where that is the fix.
- Reloading the web client over a slow link is faster: every file carries an
  `ETag` and the browser revalidates it, so an unchanged page costs a few small
  `304` replies instead of the whole download. The page also runs under a
  stricter Content-Security-Policy that no longer allows inline scripts or
  styles.
- In the web client the composer's round button keeps its place and changes
  face: ↑ Send, ■ Stop while a turn runs and nothing is typed, ↗ Steer when text
  is typed during a turn, next to a plain-text **Follow-up** button. The model
  is a plain text button on the right of the composer. Stop takes effect at once;
  it ignores a tap right after it appeared (a double tap on Send) and scrolls,
  and with text typed it is in a menu opened by a long press or right click on
  the button. `Esc` stops the turn with one press. `Alt+Enter` (Option+Enter on
  macOS) queues a follow-up and `Enter`/`Cmd+Enter` steers, like the TUI;
  `Tab` is ordinary focus navigation. "Enter sends" now defaults to on for a
  mouse and keyboard and off on touch devices. Queued messages share one row
  style and keep their send order, with separate steer and follow-up numbering. Collapsed thinking keeps its newest sentence
  on a line under the header that moves up as the agent thinks. On desktop the
  transcript, composer and title share one centred column beside the sidebar,
  with side panels for changes and output, hover states and thin scrollbars.
- Fewer messages: a tool you allowed for the session no longer raises
  `Allowed bash for this session` on every call (the TUI and the web client stay
  silent; `/session` and the web session info list the allowed tools), and the
  web tool row shows no "Allowed" line, only a denial with its reason.
  "Session renamed", "Session deleted", "New session: model …" and "Compaction
  cancelled" are gone or a brief flash, since the title, list and footer already
  show them. The TUI's own hints (`Press Ctrl+C again to quit`, unknown
  commands) no longer reach phones, and phones get background-attention text
  without the TUI's `ctrl+r`. Copy in the web client turns its button into a
  check instead of a toast.
- In the web client the thinking block can be expanded while the agent is still
  thinking: the text grows in place and collapsing returns to the one-line
  preview.
- On Windows the phone's folder picker can browse whole drives: list them in
  `[remote] roots`, for example `roots = ['C:\', 'D:\']` (single quotes in TOML),
  and the picker's Roots level switches between them. `C:`, `C:/` and `c:\` all
  mean the drive root, not the current directory of that drive.
- The TUI directory is `--home`, else `$MINICORE_HOME`, else the executable's
  directory: a directory named `bin` is no longer replaced by its parent. A
  bundle that runs `bin/minicore-tui` now needs `--home <dir>` or
  `MINICORE_HOME`; otherwise it reads and writes its files inside `bin/`.
- `Alt+Enter` queues a follow-up while a turn runs; `Ctrl+Enter` does the same
  in terminals that report it (kitty-protocol terminals, Windows consoles).
  `Enter` steers, so check the dock label where neither key
  reaches the app; `docs/keybindings.md` lists the setup for macOS terminals and
  Windows Terminal. The dock tells the two apart: `↗ steer  …` rows, then
  `↳ follow-up 1  …` numbered in send order, and a hint row (`enter steer ·
  alt+enter follow-up`, `alt+↑ edit queued`) names the keys that act now.
- Steering messages in the transcript are marked `↗ steering`, the arrow the
  dock and the web client use for steers; `↳` now means a follow-up.
- Remote mode listens on the IPv6 loopback too: the default `bind` is
  `127.0.0.1:8765` and `[::1]:8765`, so `http://localhost:8765` works however
  `localhost` resolves. `[remote] bind` takes one address or a list, such as
  `["0.0.0.0:8765", "[::]:8765"]` for every interface on both families. An
  address the computer cannot listen on (no IPv6, an IP it no longer has) is
  skipped with a notice; a taken port is still an error. The status screen
  shows the addresses in a new `Listening` row.
- Remote mode can serve HTTPS and WSS itself: `tls = true` with `tls_cert` and
  `tls_key` naming your own PEM certificate and key (Let's Encrypt, a
  Cloudflare Origin CA certificate for Full (strict), or a self-signed one the
  phone trusts). The files are checked at startup like other settings and read
  again by `/remote on`, so a renewed certificate needs only `/remote off` and
  `/remote on`. A LAN or public bind with TLS no longer needs
  `allow_insecure`.
- The web client loads over slow links: its files are sent gzipped, and a reply
  is no longer cut off after 10 seconds while it is still arriving, which
  behind Cloudflare showed as error 520.
- The phone client is redesigned. Sessions that need you are listed first with
  a badge on the menu button; finished turns fold their tool steps into one
  "Worked 47 s · 5 tools · +12 −4" row; tool steps are one-line rows whose
  full output can be opened and loaded in full; thinking shows a "Thinking…"
  header with its newest sentence on one line (then "Thought for 12 s"), and
  opens to the full text. The composer has `/` for commands and prompt
  templates (expanded on the computer like in the TUI) and `@` for workspace
  files and recent prompts; queued follow-ups and steers still waiting show
  above the composer, and follow-ups can be edited or removed.
  Approvals say what they ask ("Run command", "Edit src/x.rs") with a rendered
  diff, never approve by focus or a stray key, and Deny can tell the agent why.
  A session menu opens Changes (the Git diff per file), Context with Compact
  now, session info, find in session and export. Settings hold appearance, text
  size, code wrap, Enter sends, keep screen awake and notifications while the
  page is in the background. iPad and desktop get a sidebar and keyboard
  shortcuts (`?`). The phone protocol is now version 2: reload open phone pages
  after updating.

## 0.6.0 — 2026-10-25

- Remote mode: phones and other browsers can drive the TUI. `--remote` or
  `/remote on` starts a listener (loopback by default, configured under
  `[remote]`) that serves a web client. A device signs in once with the
  password shown in the TUI and then sends messages, steers, queues follow-ups,
  answers approvals, stops turns, loads older history, switches model and
  reasoning, opens, renames and deletes sessions, and starts new ones in folders
  it browses (or creates) under the configured roots. See
  `docs/design-remote.md`.
- Several devices can be connected at once, and each works in its own session
  or new-session draft without switching the others. Each device sees who else
  is connected; a session another device has open cannot be deleted. Opening
  the client in a second tab of the same browser takes over that device's
  connection.
- While remote control is on, the TUI shows a status screen instead of the
  transcript: the address, the password, each connected device with the session
  it is on, the session, workspace and model, what the Agent is doing and
  refused sign-ins. The editor keeps its draft but cannot send, Esc still
  interrupts, and quitting asks twice. `/remote password` sets a new password
  and signs every device out; `/remote off` takes control back.
- The web client installs as an app (Safari's Share → Add to Home Screen on
  iPhone, Install app on Android and desktop Chromium) and, over HTTPS, opens
  while the computer is unreachable and reconnects when it is back. The browser
  and status bar colour follow the chosen light or dark appearance, and it works
  behind a Cloudflare Tunnel without changing zone settings. See
  `docs/configuration.md`.
- Sessions you leave keep running: a turn, its follow-ups and its approvals go
  on in the background, and switching back (`Ctrl+R`, `/resume`) is instant
  and shows everything that streamed meanwhile, with the scroll position and
  draft you left. A background turn that ends or needs approval says so in a
  notice (and the bell), the footer counts `2 running · 1 needs approval`, and
  the sessions picker lists live sessions first with `running 2m`,
  `needs approval`, `compacting` or `new`. Each session, and the empty draft,
  keeps its own editor text. A session that is still working cannot be deleted.
- Opening or creating a session makes its workspace the one the next new
  session uses.

## 0.5.5 — 2026-10-24

- `/context` opens as a sheet below the transcript like `/session`, instead of a
  full-screen view.

- `/diff` shows the workspace's live Git changes, including untracked files.
  Turn-end clicks open the same view; turn/session scopes and Tab scope cycling
  are gone.

- The tool output view and `/tool` command are gone. Expanded cards show plain
  hidden-line counts where output is cut; clicking any row collapses the card.

- The partial reply of an interrupted request (reasoning and text, as the Agent
  stored it) is shown again after reopening a session or loading older pages,
  above the `interrupted` turn-end line. At the end of a live turn it replaces
  the streamed block instead of repeating it.
- A running tool card with no output yet shows a dim `running…` row where the
  expand hint goes (and as the body of an expanded card), so a slow first
  output, such as a new PowerShell on Windows, no longer looks stuck. The first
  output line replaces it.
- Built-in backend: Agent 0.8.0 with Runtime 0.8.0, pinned by tag (0.7.5 before). Automatic
  compaction is triggered by tokens only, with no history size limits; bash and
  read output follow pi (2000 lines or 50 KiB); the post-turn check no longer
  shows as a compaction; overflow recovery works at any history size. Thinking from DeepSeek through
  a Responses proxy (the legacy `response.reasoning.delta` event) now shows,
  and providers that report no cache writes still report input tokens.
- The `History is too large to send` notice is gone: Agent 0.8.0 no longer
  compacts before a send and never refuses one for history size. A message
  waits for compaction only while one is really running.
- A session exists only once you send a message. Starting without `--session`
  or `--continue` (or with `--continue` and nothing to continue) shows the
  welcome header over an empty transcript; the first `Enter` creates the
  session and sends the text, and a failed creation puts the text back in the
  editor. Quitting before that leaves no empty session in the list.
- `/new [profile]` leaves the open session for that empty screen instead of
  creating one. Before the first message `/model`, `/reasoning`, `Ctrl+L`,
  `Ctrl+P`, `Shift+Tab` and `/new <profile>` choose the settings the session
  will start with, and the footer shows them; the commands that need a session
  and the `@` file picker say `No session yet: send a message first`.
- Collapsing a card, `Ctrl+O` or a resize no longer leaves blank rows under the
  transcript: the view stops at the end and follows new output again.
- The welcome header has an empty row between its title, its key hints and the
  workspace; hints that wrap stay together as one group.
- Tool cards of consecutive requests are one blank row apart after a turn is
  reconciled or a session is reopened, as they were while streaming; a request
  that only called tools no longer leaves an empty block between them.
- Switching to a model that does not support the current reasoning level no
  longer fails with `invalid session settings`: the switch also sets the
  nearest supported level (the higher one on a tie) and a notice names it, for
  `/model`, the model picker and `Ctrl+P`, and in a draft for the settings the
  session will start with.

## 0.5.4 — 2026-10-22

- Built-in backend: Agent 0.7.4 with Runtime 0.7.4, pinned by release tag.
- A history too large to send is compacted first: the send waits under
  `Compacting context` and then runs. When that compaction fails, the text
  returns to the draft with a notice naming `/compact` and `/new`, and any
  failed automatic compaction now leaves an error notice.
- An open session takes a reloaded system prompt from its next turn, and a
  reopened session takes the current one; the new prompt replaces the old.
- On Windows, copying goes through the Win32 clipboard instead of `clip.exe`,
  which kept a byte order mark in the copied text. Pasted, recalled and drawn
  text drops byte order marks, which shifted the editor caret off its text.

## 0.5.3 — 2026-10-21

- Built-in backend: Agent 0.7.3 with Runtime 0.7.3, pinned by release tag.
- No minimum Rust version is declared or tested; build with current stable.
  Every dependency is at its latest release, including toml 1 and toml_edit
  0.25; the Agent no longer forces shared crates down.
- CI runs Clippy on Linux, macOS and Windows.
- The configuration examples use a public provider URL, and the repository no
  longer ships `reference.png`.

## 0.5.2 — 2026-10-21

### One executable

- The Agent is built into `minicore-tui`: the TUI starts itself as
  `minicore-tui agent --config … --stdio` and still talks to it over stdio
  JSON-RPC, so the process boundary, stderr capture and protocol checks are
  unchanged. Packages hold only `bin/minicore-tui`.
- `--agent` and `[agent] binary` now name an external Agent to run instead of
  the built-in one; there is no `bin/minicore-agent` or `PATH` lookup any more.
- Built-in backend: Agent 0.7.2 (`141396f`) with Runtime 0.7.1 (`c0181d1`).

### Terminal rendering and local time

- Paint with the hardware cursor hidden, position the editor caret before showing
  it, and leave the cursor hidden when painting or positioning fails. This
  prevents stray cursors beside the Working spinner and changing timer digits.
- On a Windows console that speaks ANSI, a frame is written in one flush inside a
  synchronized update. Other terminals and the legacy Windows console flush as
  before.
- Request a steady block cursor, restoring the terminal default on exit, panic
  cleanup and external-editor handoff.
- Bundle IANA time-zone data on platforms without system zoneinfo, notably
  Windows, so user-message timestamps use the system zone instead of silently
  falling back to UTC. Linux and macOS keep reading the system zoneinfo.

### Composer and paste

- Click to place the caret, drag or Shift+click to select, and extend or shrink
  selections with Shift+arrows or Shift+Home/End. Word modifiers select by word;
  graphemes and paste chips remain atomic across wrapping and scrolling.
- Replace selections by typing, pasting or inserting newlines; delete and
  undo/redo selections. Ctrl+C copies a selection and Ctrl+X cuts it, then drop
  it, so a second Ctrl+C quits again; a cut the clipboard would refuse keeps the
  text. Without a selection both keep their previous meaning.
- Selecting inside a recalled prompt no longer loses the draft `↓` returns to,
  and Shift+Home/End with no draft scroll like Home/End again.
- On Windows the console reports a bracketed paste as its keys; the markers are
  decoded so embedded commands, Ctrl+J and trailing newlines stay draft text, and
  a paste whose end marker never comes is released after a second instead of
  swallowing all input. Unbracketed multiline bursts within 30 ms count as one
  paste. Linux and macOS pass crossterm's paste events through with no delay.
- Keep editor hit targets and paste input out of full-screen views, approval
  sheets and completion rows.
- A tool card or thinking block opens and closes downward, whether by click,
  `Ctrl+O` or `Ctrl+T`: the top of the view stays put. `Ctrl+O` and `Ctrl+T`
  confirm with a flash, so the dock does not move the view either.
- Folded thinking always keeps its newest rows under an `earlier` hint, while it
  streams and after, instead of switching to its first rows when it ends.
- A drag in the editor copies on release, like one in the transcript, and the
  editor selection has a stronger background.
- A transcript selection takes only content: rails, padding, card durations,
  expand hints, timestamps, turn-end lines and the welcome header are neither
  highlighted nor copied.

### UI simplification

- Remove the empty editor hint, running-card spinner and live timer, the duplicate
  Working elapsed timer, and footer profile/redundant run-state labels.
- Stop invalidating running-card caches on every animation tick; real tool events
  still refresh them. Preserve the main Working spinner, completed tool durations,
  footer elapsed/model/reasoning/usage/context, queue and allowed-tool indicators,
  and all actual profile and approval behavior.

## 0.5.1 — 2026-10-21

0.5.0 was never tagged; 0.5.1 is the first 0.5 release and includes everything
below.

### Platforms and packaging

- CI uploads a package per platform (Linux x86_64, macOS arm64 and x86_64,
  Windows x86_64): `bin/minicore-tui` with the pinned `bin/minicore-agent`, the
  README, the changelog, the configuration reference and `BUILD.txt`.
- On Windows the bundled Agent is found as `bin/minicore-agent.exe`.
- The backend pins are Agent 0.7.1 (`004dbf2`) and Runtime 0.7.1 (`c0181d1`),
  by full SHA.
- The test suite passes on Windows: render fixtures need no child process,
  configuration tests compare paths the way the platform writes them, and the
  escape-sequence test runs only where crossterm writes sequences.

### Configuration (breaking)

- One TUI directory (`--home`, `$MINICORE_HOME`, else the executable's directory,
  or its parent named `bin`) holds everything: `config.toml` (profiles, `[ui]`,
  `[agent]`, `[loop]`, `[compaction]`), `models.toml` (providers and models),
  `prompt/SYSTEM_PROMPT.md`, `prompt/commands/*.md`, `session/` (all sessions)
  and `history.jsonl`. See [docs/guide.md](docs/guide.md) (formerly `docs/configuration.md`).
- The TUI composes the Agent config from the two files into
  `session/agent.toml` on every start. `--config` is replaced by `--agent-config`
  (a raw file, no composition). `~/.config/minicore-tui/`, `$MINICORE_TUI_CONFIG`
  and `prompts/` are no longer read; move templates to `prompt/commands/`.
- A malformed file, unknown key, dangling reference, missing key variable or
  empty system prompt stops the start with `file:line: key: reason` before the
  screen changes, instead of silently falling back to defaults.
- A first run writes commented starter files and exits. `/reload` composes the
  Agent config again; `/theme` keeps the comments in `config.toml`.

### Transcript

- A user message card shows when it was sent, `21:38 · 10/20/2026` in local
  time, on the row under its text; steering cards add `↳ steering`. Live
  messages take the Agent's `accepted_at`, history the stored timestamp; old
  history without one shows no row.
- Rows added to the dock (a steer, a queued follow-up, a notice, an approval)
  no longer hide the bottom of an anchored view, such as a running tool card:
  the view gives up rows at its top instead.

### Performance

- A running turn costs about half the CPU: the dock layout is plain `Rect`
  arithmetic instead of a constraint solver, rows are painted without ratatui's
  grapheme walk when they are ASCII or a lone narrow character, and terminal
  input no longer spins on `sched_yield`.
- A flash, the scrollbar or an info notice wakes the loop once, when it
  expires, instead of ticking 12 times a second for as long as it shows.
- Measured over an eight-turn, 70-minute coding session (gpt-6-luna, max
  reasoning, 140x45, release build): the TUI holds 7.6–10 MB and uses 0.9 % of a
  core while a turn runs (1.8 % before this release), 0 % idle. pi 0.87.1 with
  pi-rail-ui on the same prompts used 200–280 MB and 6–12 %.

## 0.4.0 — Rewrite

A rewrite of the frontend against `minicore-agent` 0.7.0 (`4102719`) and
`minicore-runtime` 0.7.0 (`b93aea3`) over Protocol v1. The CLI, config file,
keys and commands changed incompatibly. Requires Rust 1.88 or newer.

### Turns

- A turn ends exactly when `turn.wait` resolves; Agent events are only display
  hints. If the wait is lost, the stored `turn.result` ends the turn. A turn can
  no longer stay "incomplete" after a compaction.
- After a gap in events or a turn that did not complete, the turn's durable
  items replace what was streamed, so the transcript matches the store.
- A message sent while the Agent still compacts after a turn is queued and sent
  when the session is idle, instead of being lost.
- `Enter` steers a running turn; `Alt+Enter` queues a follow-up; `Alt+↑` takes
  the queued follow-ups back. Steers the Agent did not apply become follow-ups.
- Approval and choice prompts are answered inline (`y`, `n`, `Enter`).
- The turn-end line shows outcome, duration, requests, tools and, when files
  changed, `N files changed (+a −b)`. If a diff is binary, truncated or
  unreadable, the line gives only the file count rather than a wrong total.
- Untitled sessions are named from their first prompt.

### History and sessions

- The latest items load first; older pages load as you scroll to the top, and
  the history behind a compaction summary is reachable from the
  `earlier items` row. A session that opens on a summary reads back to the
  latest answer.
- Each history read takes its own snapshot pin, so reopening a session no longer
  fails with `invalid_state`; a stale pin is retried once.
- Only the open session is kept in memory; returning to another reloads it. A
  turn keeps running in the Agent while you look at another session.
- `/export` writes the canonical conversation as Markdown.

### Transcript and rendering

- Blocks are rendered once and cached by revision, width and fold state, and
  only visible rows are drawn, so cost no longer grows with history length.
- Streaming Markdown re-renders only the unfinished tail of the message.
- Word wrapping with CJK-aware breaks and preserved list indentation.
- Scrolling is anchored to what you read: streaming output does not move the
  view, and a `Jump to latest message` label shows when you are above the bottom.
- Tool cards are folded by default and bounded: duration, exit code, line
  changes, the output tail of a live `bash` call, and a tool view with the full
  stdout and stderr. After a reload a card shows its line count and a
  `click for full output` row.
- Reasoning folds to its first three rows when finished; `Ctrl+T` collapses it to one row.
- Compaction shows as a status phase and a one-line marker with token counts.
  Loaded content is never removed.

### Interface

- One visual system: a bottom-sheet style for pickers, approval prompts and
  find; full-screen views for diff, tool output, context and help; English copy;
  dark and light palettes, and `NO_COLOR`.
- Command palette with descriptions, `@` file picker, session picker with
  delete, model and reasoning pickers, find in the transcript, drag-to-copy,
  `/copy`, `/export`, `/theme`, `/tool`, `/diff [scope]` and `Ctrl+G` for an
  external editor.
- The footer's `ctx N%` is the context usage the Agent reported for its last
  request; it is `ctx ?` until reported, never an estimate.
- The fatal screen shows the reason and the Agent's stderr tail.
- The composer has grapheme-safe editing, undo/redo, prompt history and paste
  tokens; it no longer depends on `tui-textarea`.

### CLI, configuration and protocol

- Options: `--agent`, `--config`, `--workspace`, `--session`, `--continue`,
  `--profile`, `--model`, `--reasoning`, `--theme`, `-h`, `-V`. `--config` is
  required unless the TUI config sets `agent_config`.
- TUI config at `$MINICORE_TUI_CONFIG`, else `$XDG_CONFIG_HOME` or `~/.config`
  `/minicore-tui/config.toml`, with `agent`, `agent_config`, `theme` and
  `editor` (a list: command and arguments).
- The handshake requires Protocol v1 and ten capabilities (`session.read`,
  `session.read.display`, `session.context`, `turn.result`, `tool.read`,
  `tool.read.display`, `tool.output`, `workspace.files`, `changes.list`,
  `changes.diff`). The Agent is spawned before the alternate screen and shut down
  with a bounded wait.
- Dependencies: ratatui 0.30, crossterm 0.29, pulldown-cmark 0.13. `tui-textarea`,
  `icu_segmenter` and `time` are gone; `tempfile` is test-only.

### Removed

- The v0.3 state machines, request-kind registry, generation counters, test
  suites, scripts and historical specification documents.
