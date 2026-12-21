# TUI Requirements & Bug Tracker

> - **Purpose**: Active feature roadmap and verified frontend bugs owned by `minicore-tui` (keep items version-free).
> - **Baseline**: `0.26.8` · **Updated**: `2026-12-21`
> - **Update when**: Adding a new TUI requirement or verified bug, moving status (`[ ]` / `[-]` / `[x]`), or closing completed work.
> - **Cross-repo**: Backend / protocol / runtime → `../minicore-host/docs/requirements.md` · Web frontend → `../minicore-web/AGENTS.md`
> - **Status legend**: `[ ]` Planned · `[-]` In progress · `[x]` Completed

---

## Active Bugs & Improvements

### Interaction review — completed

Reproduction baseline: `dev` at `70a12ca`, Host `f1cd0b7`, Intel macOS CI run `48919958691`.
PTY checks used the packaged application, isolated storage and a loopback provider.
Each item states the observed behavior and the required outcome. See the [combined review](ui-review.md#decisions-across-both-rounds) for prioritization, scope limits and UX-12–18.

| ID | Evidence | Reproduction → acceptance |
|---|---|---|
| [x] UX-01 · P1 | PTY + tool receipt | With **Allow once** selected after the 250 ms guard, Shift/Alt/Ctrl+Enter each approved a tool. Only unmodified Enter may activate the selection; retain explicit `y/n`, Esc denial and the guard. |
| [x] UX-02 · P1 | PTY + queue | Pause, queue A and B, press `d` on A, click B, then `y`: the preview shows B but A is removed. Bind confirmation, preview and action to one target and message ID. Cancel on selection change or loss; never substitute a neighbor on reorder. |
| [x] UX-03 · P1 | Host regression | `F8` → edit → Enter previewed the retained original but resent the editor contents. Show the pending text and target, preserve the duplicate warning when applicable, return to the edit on cancel and send only on explicit confirmation with a fresh ID. |
| [x] UX-04 · P2 | PTY + saved titles | Rename A, click B, Enter: B is active but A is renamed. Keep the edit and visible target together until save or cancel; guard mouse, keyboard and catalog changes. |
| [x] UX-05 · P2 | PTY (Sessions); Host tests (Tasks) | In an overflowing sidebar, clicking the track or thumb activates the underlying row. Track clicks and drags must only scroll the viewport, preserving selection, active session and draft. |
| [x] UX-06 · P2 | PTY | Scroll a Diff hunk, wheel over the file list, then wheel back: the file changes and the hunk resets. Browse names without switching files, fetching a diff or moving the right pane. Keep explicit click and keyboard selection. |
| [x] UX-07 · P2 | PTY + renderer | At 64 and 80 columns, search for a unique term on line 35 of a folded 40-line message. `1 of 1` leaves the match hidden. Open just its ancestors and block, reveal the actual match and highlight it, including across soft wraps. |
| [x] UX-08 · P2 | PTY + session IDs | At 64×28, `/usage overall` → `k` twice → ↓ → Enter opened another session with only the ranking heading visible. Reveal selection on entry and movement; if scrolled offscreen, reveal before opening. |
| [x] UX-09 · P2 | Host regression | On a narrow task deep link, `detail_open` can hide the list while it still owns input. Route keys to the visible pane, including after resize. Esc from detail returns to the list. Test with multiple children. |
| [x] UX-10 · P3 | PTY + renderer | Empty Tasks offers unavailable actions, Sessions omits the read shortcut and compact Usage shows `tab tab` while dropping Esc. Keep exit and primary actions, show `→/tab read` where applicable and omit unavailable hints. |
| [x] UX-11 · P3 | PTY | Inbox edit says `esc cancel` but saves for later. Describe the save, retain the original draft, `/inbox` resume and no automatic sending. The existing recovery notice was visible at 52, 80 and 120 columns. |

**Follow-up decisions:**

- [x] UX-A — Retain approval summary, input preview, risk and omission indicators. No unconditional duplicate field was found; avoid content-dependent deduplication.
- [x] UX-B — Wrap Context compaction details, IDs, blocked reasons and failures to the available display width.
- [x] UX-C — Shield underlying clicks and selection across the entire painted Jump row, including both blank ends.
- [x] UX-D — Keep manually expanded live Working groups anchored; preserve normal tail following and explicit End/Jump recovery.

### P1 — Target Ownership & Draft Safety

- [x] **`T27` [P1] Attribute uncertain AGY delivery to the affected Turn** (Host [H24](../../minicore-host/docs/requirements.md#shutdown--lifecycle))
  - **Status**: Implemented with Host and Extension `0.26.8`. The dock tracks `TurnFinished` position and Turn ID, naming the affected Turn while a successor runs. Older replies and `NotDispatched` cannot clear uncertainty. Later confirmed delivery clears only the dock warning. History, F8 confirmation and `/continue` retain their semantics.
  - **Integration**: Verify that new input in the same Session continues the original AGY conversation after interruption. Show a recovery failure if it cannot resume; never silently start a replacement or resend. Host and Extension own recovery, idle timeout and delivery evidence (H24).
  - **Lifetime binding**: Use `/new` for a fresh conversation and `/fork` to branch. Keep browsing and prompt restoration available. Preserve multiline `4299` errors independently of delivery warnings.

- [x] **`T25` [P1] Remove Host `usage.quota` consumption from `/usage` (Host H20)**
  - **Resolution**: `src/app/usage/` and `src/ui/views/usage/` retain local Session and historical statistics only. AGY quota can use a [separately installed modal](guide.md#local-pty-panels).

- [x] **`T26` [P1] Separate Host commands from local PTY panels (Host H21)**
  - **Resolution**: Scoped backend commands show bounded JSON. `src/config/extensions.rs` validates local `extensions.json` including `depends_on`; `PanelSupervisor` checks transitive dependencies against Host readiness. Unix `workspace` and `modal` panels use immutable VT snapshots, reserved slash commands, `F6`, approval isolation, independent reload and a `/remote` reclamation gate.
  - **Platform boundary**: Windows panels use ConPTY and private Jobs. Verify native input, process-tree cleanup and handoff on Windows as part of the panel test matrix.

- [x] **`T1` [P1] Tasks list live reordering can send a child draft to the wrong child Session**
  - **Resolution**: Sessions and Tasks share `SidebarShell` (`src/app/overlay/sidebar.rs`). Tasks anchors selection by child `SessionRef` across reordering. Each available child owns its draft; reclaimed memory children have read-only previews. Eviction verification is tracked under T2.

- [-] **`T2` [P1] Verify draft and F8 ownership under resident eviction**
  - **Implemented**: `src/app/resident.rs::evict_idle_except` protects current, kept, busy, compacting and interaction-bearing Sessions, nonempty drafts and `returned` entries. The global `dock.local_inputs` queue (`src/app/{state,unconfirmed}.rs`) retains the original target independently of resident rows.
  - **Remaining**: Exercise more than eight children, reopen after eviction and check draft/returned text, stale receipts and explicit resend across epoch changes. Do not assume that an address alone permits retry.

### P2 — Views, Markdown & Remote Control

- [x] **`T22` [P2] Share the Sessions and Tasks sidebar list**
  - **Resolution**: `src/ui/views/sidebar_list.rs` renders both lists with shared tabs, two-line rows, clipping, selection and scrolling. Tasks retains its search syntax, stable child selection, source navigation and read-only history. Unknown activity age stays blank.

- [x] **`T23` [P2] Remove the `ctrl+b` suffix from the editor's task summary**
  - **Resolution**: `src/ui/status/keys.rs` no longer appends a shortcut or checks sidebar visibility for that suffix. Task counts, `Ctrl+B` and the sidebar title hint remain available.

- [ ] **`T24` [P2] Align `Working`/`Worked` and Turn-end statistics**
  - **Plan**: Share one summary model and renderer for per-run and whole-Turn statistics, including historical Turns. Aggregate tool calls, searches, token usage, cache hits and file writes across steering messages for the Turn end. Replace its `requests` and `tool rounds` counters with those totals. Preserve status, errors and `/diff`.

- [-] **`T20` [P2] Secondary TUI error presentation & diagnostic hygiene**
  - **Implemented**: `src/ui/views/context.rs` sanitizes and wraps compaction facts and errors. `src/app/workspace/browse.rs` propagates `workspace_roots()` failures separately from empty roots.
  - **Remaining**: `LocalInput` (`src/app/unconfirmed.rs`) stores status without a per-item fault. Remote startup (`src/app/actions/host.rs`) still converts a failed roots check to `false` via `unwrap_or(false)`. Preserve these causes and review clipping in Diff/Tree/sheets, Session and child fault detail, panic/diagnostic paths, OSC 52 feedback, usage notices, command wording and Markdown export labels.

- [ ] **`T19` [P2] On-demand shutdown wait output with draining blocker reasons & clean `Resume:` exit hygiene**
  - **Location**: `src/main/startup.rs` (`finish_host`), `src/main.rs` (terminal teardown; depends on Host `H16`)
  - **Problem**: `finish_host` unconditionally prints `Waiting for accepted Host work and saves; Ctrl+C requests force shutdown.` before checking whether Host has already stopped, gives no visibility into what is keeping Host in `Draining` (e.g. running child Session, paused Session with queued input, or `WaitingForInput` approval that can no longer be answered after exiting TUI), and restores cooked terminal echo before `local_files.finish()` and `print!("{}", app.exit_output())` so stray exit keystrokes (e.g. `^[[A`) can appear glued in front of `Resume:`.
  - **Plan**: Issue `HostShutdownStrategy::Graceful` and wait briefly (~150ms) before printing any wait banner (exiting silently when already `Stopped`); when still `Draining`/`Stopping`, print the concrete Host blocker summary (explicitly flagging `WaitingForInput` / paused-with-input cases so the user knows `Ctrl+C` forces shutdown); and ensure `Resume:` starts on a clean line without stray cooked-mode echo prefixing it.

- [ ] **`T18` [P2] Review how Usage errors expose their details**
  - **Location**: `src/app/usage/`, TUI notices.
  - **Status**: Failed Overall queries retain a retry state; `/error` exposes the latest foreground diagnostic. Background Session statistics failures do not overwrite an existing diagnostic.
  - **Decision**: Review discoverability after the notice expires or a later foreground error replaces it. Permanent in-page details still require a design decision.

- [x] **`T17` [P2] Show failed single-Session usage reads without displaying false zeros**
  - **Location**: `src/app/usage/`
  - **Resolution**: Scoped `usage.query` reads supply cumulative totals. Loading, failed and ready states remain distinct; `—` denotes unknown, `+` a known subtotal. `r` retries the selected target.

- [x] **`T4` [P2] In-place `/diff` refresh retains stale file selection and content when changed files disappear**
  - **Location**: `src/app/diff/`, `src/ui/views/diff.rs`
  - **Resolution**: Refresh retires pending reads and clears rows. `DiffState::set_files` keeps a visible path or clamps the prior index to the new list. `select` clears rows and scroll even for an empty result.

- [x] **`T5` [P2] `/diff` scroll ceiling uses logical row count instead of wrapped visual row count**
  - **Location**: `src/app/diff/`, `src/ui/views/diff.rs`
  - **Resolution**: The selected file layout caches wrapped `chrome::LaidOutLines` for the current width. Scroll clamps against visual rows after layout, including resize.

- [ ] **`T6` [P2] Markdown CJK emphasis preprocessor leaks `U+E000` into 4-space indented code blocks**
  - **Location**: `src/ui/markdown/`
  - **Plan**: Skip 4-space/tab indented code blocks during CJK emphasis preprocessing and strip any sentinel defensively before emission.

- [x] **`T7` [P2] `/remote off` during startup does not cancel in-flight listener startup**
  - **Location**: `src/app/actions/host.rs`
  - **Resolution**: Implemented `RemoteStartup::{Idle, Pending, Cancelling}` state machine so `/remote off` during startup transitions to `Cancelling` and drops late `RemoteStarted` completions without handing off operator control.

### P3 — Polish, Shortcuts & Selection Details

- [ ] **`T10` [P3] Nested Markdown list selection copy flattens indentation** (`src/ui/rails.rs`)
- [ ] **`T21` [P3] Context-overflow `/compact` affordance & `src/fault.rs` metadata deduplication cleanup**
  - **Location**: `src/fault.rs`, `src/ui/status/{mod,footer}.rs` (see [Host tracker](../../minicore-host/docs/requirements.md))
  - **Status**: Host H19 removed duplicate upstream metadata from `Fault.message`. Review remaining presentation `contains` checks against historical data. H18 remains open; wait for a dedicated overflow code before offering `/compact`, without parsing messages for control flow.
- [x] **`T13` [P2] Three-step `Ctrl+O` detail fold cycle**
  - **Location**: `src/app/keys/composer.rs`, `src/transcript/layout.rs`, `src/ui/blocks/mod.rs`
  - **Resolution**: `cycle_conversation_details` cycles Collapsed → All expanded → Work groups only → Collapsed and resets group overrides in all resident transcripts.
- [ ] **`T14` [P2] Dedicated shortcuts for `/usage` (`Ctrl+U` conflict resolution) and `/sessions` (`Ctrl+S`)**
  - **Location**: `src/app/keys/{mod,composer}.rs`, `src/app/keys/overlay/`, `src/ui/sheets/`
  - **Plan**: Add `Ctrl+S` alongside `Ctrl+R` for `/sessions` and resolve the existing readline clear-line / clear-filter `Ctrl+U` binding before assigning a direct `/usage` hotkey.
- [ ] **`T15` [P2] Global return-to-main shortcut (`Ctrl+M` + portable fallback)**
  - **Location**: `src/app/keys/mod.rs`, `src/terminal.rs`, `src/terminal/input.rs`
  - **Plan**: Add a one-shot return-to-main shortcut closing active overlays/views (protecting active `/remote`) on CSI-u terminals via `Ctrl+M` paired with a legacy-terminal fallback (e.g. `Alt+M` / `F12`) because raw `0x0D` collides with `Enter` without Kitty keyboard disambiguation.
- [-] **`T16` [P2] Hosted `web_search` configuration & live execution/citation visibility**
  - **Implemented**: `src/transcript/web_search.rs` and `src/ui/blocks/search.rs` project live phases and expandable search sources. `/search` toggles without arguments and accepts explicit modes.
  - **Remaining**: Review distinct live/cached badges (`src/ui/status/`), a mode picker (`src/ui/sheets/`) and structured reply citations (Host H12).

---

## Completed Milestones

- [x] **0.26.2** — Feature-selected extensions, accurate Inbox loading and failure states, and less work on streaming output.
- [x] **0.26.1** — Stable Session identity, explicit startup selection, `/agents` rebind preview and confirmation, team retirement and reconciliation. Binding-aware retries and frozen execution labels keep historical and current Agents distinct.
These entries record changes at the time they landed. The [current guide](guide.md)
supersedes earlier bindings, sidebar layouts and scope names.

- [x] **UX-12–18** — Sidebar interrupt safety, selection contrast, footer priorities, searchable Help, conversation rhythm, sheet empty states and Sessions navigation. See the [implementation index](ui-review.md) for the corresponding SPEC sections.
- [x] **0.22.0 source adaptation** — Typed Host receipts, delegation facts, shared `SidebarShell`, `TaskSelection`, `FilterList`, `OutputChannel`, `LaidOutLines` and stream layout invalidation. Host pin and locked verification remain pending the [paired update](development.md#paired-release-with-minicore-host).
- [x] **0.21.0** — Qualified extension commands, L1 list/detail views and actions, per-source/profile quota and remote key exclusion.
- [x] **0.20.0** — Default embedded Host builder, revision-scoped `host.extensions` discovery and capability-driven external Agent features.

- [x] **Host `0.17.0` adaptation, unified `Sidebar`, `App` decomposition & full `>600` LOC modularization** — Migrated to the consolidated 5-crate `minicore-host 0.17.0` workspace; removed obsolete two-phase persistence UI/state (`save pending`/`save failed`), legacy `ToolInput`/`RequestInput` interactions (retaining tool `Approval` only), and legacy delegated result parsers; unified `Ctrl+R` (`/sessions`) and `Ctrl+B` (`/tasks`) onto `Sidebar { Sessions, Tasks }` sharing the foreground `Ctrl+E` conversation engine (deleting `TaskInspector` / `Overlay::Delegations` and closing `T1`); decomposed `App` from 89 fields to 13 domain state groups; extracted shared `FilterList` across 11 filtered views; simplified `/usage` fingerprinting via `SessionFeatures: Hash`; and split all 28 `>600` LOC pure-production files across `src/app/`, `src/ui/`, `src/transcript/`, and `src/main/`.

- [x] **Case-insensitive keyboard shortcuts, shortcut audit fixes & unified Main + Subagent Session lifecycle** — Normalized all Ctrl/Alt and single-key shortcuts case-insensitively (`ascii_key` / `is_plain`) while keeping text/filter typing case-preserving; wired global `F4` theme toggle and `F1` help toggle; fixed `Ctrl+Shift+P` vs Caps Lock; guarded all single-key view handlers against Ctrl/Alt misfires and unified readonly full-screen view controls (`q`/`Esc`, `j`/`k`, `r`, `c`); added `Ctrl+X`/`Ctrl+T` in `Ctrl+B` list & detail and full word-editing + clipboard paste in `edit_text`; unified Main Session and delegated child Session lifecycle rendering on Host's authoritative `SessionStatus` + `last_outcome` across `/sessions`, `/session`, `Ctrl+B` (per-child-session aggregation, live updates after follow-ups, `needs input · running · paused · idle · closed` summary/filters, and child `/close` command), inline `AgentCard`, and footer/activity status.

- [x] **Subagent final feedback inline toolcall step, `/sessions` `Running` filter & 8h highlight, `/usage` compaction trigger+target, and logical multi-screen drag auto-scroll** — Delegated child final results render inline inside the parent's `Working` / `Worked` toolcall sequence mirroring `agent send` (`from ← <member> [final]` + `From … · final · completed` card); `/sessions` adds `Running` tab and 8-hour accent highlighting; `/usage` displays `on (trigger xx% · target xx%)`; mouse drag selection uses logical document rows with accelerating edge auto-scroll (zero idle timer) across main transcript, `Ctrl+B` Tasks (closing `T11`), and all scrollable full-screen views.

- [x] **Unified bottom sheets & semi-popups (`ui::panel::Sheet`)** — Added `sheet_bg` surface fill, contrast-safe `selection_fg`, aligned responsive `ColumnSpec` columns, single-row `/ filter` + clickable `chrome::render_tabs` toolbar (incl. `Sessions` multi-workspace tabs), tracked right-edge scrollbars, structured `FooterItem` bars, `Sheet::notes_height` fixed preview-height locking (`Sessions` 2-line, `Inbox` 3-line, `Agents` locked) to eliminate vertical height bounce during rapid `↑`/`↓`, and unified `/tree` onto `Sheet`.
- [x] **Cascade `/pause` feedback, Tasks 3-line list & child `/` commands** — Distinct `paused (parent)` badges and subagent pause flash counts paired with Host `PauseReason::ParentPaused`; upgraded Tasks left pane to 3-line cards (`ITEM_HEIGHT = 3`, adaptive `38..=46` width, no `[agent]` prefix); enabled child-scoped `/` commands with floating `ui::panel::Sheet` autocomplete in the Tasks composer.
- [x] **`/usage` `Session` tab subagent switcher** — Defaults to `Main`; shows a pinned clickable `Agent` tab strip (`Main`, each live/persistent/reclaimed `memory` subagent, and `All (+N)`) reusing the exact `Session` layout (`←`/`→`, `[`/`]`, `0`–`9`, `a`, click).
- [x] **UI/UX visual polish & unified chrome** — Aligned Composer to global 2-column grid (preserving 4-row height and tool card padding), symmetric left/right margins, hid inactive Composer on read-only full-screen views, unified Catppuccin Mocha/Latte palettes, inverted `key_hints` visual hierarchy, unified tracked scrollbars & section headers, added Markdown code-block chrome rails, categorized `F1` Help, and smart Turn-end truncation.
- [x] **Footer redesign & `/usage` Active Features / Enabled Tools** — Preserved hyphens in configured model IDs (`gpt-6-luna/max`), compact lowercase status badges (`web`, `auto`/`ask`, `remote`, `paused`, `+N` overflow), cumulative Session token totals (`↑in ↓out Rcache`) on bottom-right, and `ACTIVE FEATURES │ ENABLED TOOLS (N)` in `/usage` (`Session` tab).
- [x] **`F2` [P1] Native Host-backed `/usage` dashboard** — Full-screen `Session` + `Overall` tabs powered by `HostClient::usage_query` (depends on `../minicore-host/docs/requirements.md`), with `BY MODEL` / `BY KEY · PROVIDER` / `TOP SESSIONS` (`Enter` jump), `1`–`5` ranges, `d` delegated toggle, solid-tile heatmap and `c` clipboard export.
- [x] **`T3` [P2] L2 grandchild tasks stay visible in root Tasks after loading L1 into `resident`**
- [x] **`T8` [P2] Narrow-screen (`~45 cols`) agent dispatch rows preserve tool/task subject**
- [x] **`T9` [P3] Keep short `association.name` separate from bounded task prompt preview**
- [x] **`T12` [P3] Regroup source Turn after streaming output gap recovery**
