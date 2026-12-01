# TUI Requirements & Bug Tracker

> - **Purpose**: Active feature roadmap and verified frontend bugs owned by `minicore-tui` (keep items version-free).
> - **Baseline**: `0.14.7` · **Updated**: `2026-12-02`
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

### P3 — Polish & Selection Details

- [ ] **`T10` [P3] Nested Markdown list selection copy flattens indentation** (`src/ui/rails.rs`)
- [ ] **`T11` [P3] Mouse drag selection ignored inside `Ctrl+B` child transcript detail pane** (`src/app/mouse.rs`)

---

## Completed Milestones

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
