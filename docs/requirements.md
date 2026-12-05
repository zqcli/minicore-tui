# TUI Requirements & Bug Tracker

> - **Purpose**: Active feature roadmap and verified frontend bugs owned by `minicore-tui` (keep items version-free).
> - **Baseline**: `0.15.8` · **Updated**: `2026-12-05`
> - **Update when**: Adding a new TUI requirement or verified bug, moving status (`[ ]` / `[-]` / `[x]`), or closing completed work.
> - **Cross-repo**: Backend / protocol / runtime → `../minicore-host/docs/requirements.md` · Web frontend → `../minicore-web/AGENTS.md`
> - **Status legend**: `[ ]` Planned · `[-]` In progress · `[x]` Completed

---

## Active Bugs & Improvements

### P1 — Target Ownership & Draft Safety

- [ ] **`T1` [P1] Tasks list live reordering can send a child draft to the wrong child Session**
  - **Location**: `src/app/mod.rs` (`Overlay::Delegations` submit path)
  - **Problem**: `Overlay::Delegations` tracks selection by numeric index `selected`; if another child's status changes and reorders the list right before submit, the draft can be sent to the newly shifted child at that index.
  - **Plan**: Anchor selection and draft targets by full `AgentId + SessionId`, recompute index after reordering, and verify target identity match before dispatch.

- [ ] **`T2` [P1] Inspector resident LRU eviction (>8) drops unsent drafts and breaks F8 resend context**
  - **Location**: `src/app/resident.rs`, `src/app/mod.rs`
  - **Problem**: When inspecting >8 child Sessions, LRU eviction drops `Session.draft`, `returned` and epoch-bound unconfirmed entries.
  - **Plan**: Skip Sessions with non-empty drafts or unconfirmed sends during LRU eviction, or store them in an address-keyed side table restored seamlessly on reopen.

### P2 — Views, Markdown & Remote Control

- [ ] **`T18` [P2] Review how Usage errors expose their details**
  - **Location**: `src/app/usage.rs`, TUI notices.
  - **Problem**: A failed Overall query shows a retry hint while the exact Host fault is shown in the standard app notice. When the notice is replaced or dismissed, the failure reason and error code are no longer visible.
  - **Decision**: Keep existing Usage error presentation in 0.15.9. Revisit how to find the actual error code and reason after the notice is no longer visible; do not add permanent in-page error details without a design decision.

- [ ] **`T17` [P2] Show failed single-Session usage reads without displaying false zeros**
  - **Location**: `src/app/usage.rs`
  - **Problem**: If history loading fails and the Host usage fallback also errors, the view can discard the error and present an empty rollup as zero or display a partial rollup without a warning.
  - **Plan**: Render the actual Host error or unknown state, distinguish incomplete results from confirmed zero, and offer the existing refresh action without recomputing Overall in TUI.

- [ ] **`T4` [P2] In-place `/diff` refresh retains stale file selection and content when changed files disappear**
  - **Location**: `src/app/diff.rs`, `src/ui/views/diff.rs`
  - **Plan**: Validate selected path on refresh; fall back to first file or clear preview and scroll state immediately when the change list becomes empty.

- [ ] **`T5` [P2] `/diff` scroll ceiling uses logical row count instead of wrapped visual row count**
  - **Location**: `src/app/diff.rs`, `src/ui/views/diff.rs`
  - **Plan**: Compute and cache wrapped visual row count for the current pane width (recomputing on resize) so wrapped file tails remain reachable.

- [ ] **`T6` [P2] Markdown CJK emphasis preprocessor leaks `U+E000` into 4-space indented code blocks**
  - **Location**: `src/ui/markdown.rs`
  - **Plan**: Skip 4-space/tab indented code blocks during CJK emphasis preprocessing and strip any sentinel defensively before emission.

- [ ] **`T7` [P2] `/remote off` during startup does not cancel in-flight listener startup**
  - **Location**: `src/app/actions.rs`
  - **Plan**: Track remote startup generation/cancellation; discard stale `RemoteStarted` completions and immediately stop the listener without handing off control.

### P3 — Polish, Shortcuts & Selection Details

- [ ] **`T10` [P3] Nested Markdown list selection copy flattens indentation** (`src/ui/rails.rs`)
- [ ] **`T13` [P2] Three-step `Ctrl+O` detail fold cycle (Collapsed → Working steps → All expanded)**
  - **Location**: `src/app/keys/composer.rs`, `src/transcript/layout.rs`, `src/ui/blocks/mod.rs`
  - **Plan**: Replace the two-state `tools_expanded` boolean with a 3-state cycle (`Collapsed` resetting per-block overrides → `Working` opening work groups with compact step rows → `All` expanding tool bodies, thinking, summaries and long messages).
- [ ] **`T14` [P2] Dedicated shortcuts for `/usage` (`Ctrl+U` conflict resolution) and `/sessions` (`Ctrl+S`)**
  - **Location**: `src/app/keys/{mod,composer,overlay}.rs`, `src/ui/sheets.rs`
  - **Plan**: Add `Ctrl+S` alongside `Ctrl+R` for `/sessions` and resolve the existing readline clear-line / clear-filter `Ctrl+U` binding before assigning a direct `/usage` hotkey.
- [ ] **`T15` [P2] Global return-to-main shortcut (`Ctrl+M` + portable fallback)**
  - **Location**: `src/app/keys/mod.rs`, `src/terminal.rs`
  - **Plan**: Add a one-shot return-to-main shortcut closing active overlays/views (protecting active `/remote`) on CSI-u terminals via `Ctrl+M` paired with a legacy-terminal fallback (e.g. `Alt+M` / `F12`) because raw `0x0D` collides with `Enter` without Kitty keyboard disambiguation.
- [ ] **`T16` [P2] Hosted `web_search` configuration & live execution/citation visibility**
  - **Location**: `src/ui/status.rs`, `src/ui/sheets.rs`, `src/ui/blocks/mod.rs`, `src/transcript/` (depends on `../minicore-host/docs/requirements.md` `H12`)
  - **Plan**: Distinguish `web:live` vs `web:cached` in the footer badge, add an interactive `/search` bottom sheet (`off` / `cached` / `live`) when invoked without arguments (like `/reasoning`), surface live search progress (`Searching the web…`) inside `Working`/`Worked` tool steps, and render collapsible `Sources (N)` / URL citations under assistant replies.

---

## Completed Milestones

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
