# TUI design review — decisions across both rounds

> - **Purpose**: Separate the two review rounds and prior acceptance evidence from the approved follow-up changes.
> - **Baseline**: `0.17.7` · **Updated**: `2026-12-14`
> - **Update when**: Revisiting these findings or recording the outcome of a design trial. Adopted interaction contracts belong in [SPEC.md](../SPEC.md).

> **Archive · 2026-12-16.** Evidence and proposals below retain their original
> baseline. For implemented behavior in 0.22.0, see UX-12 [keyboard safety](../SPEC.md#interaction-rules),
> UX-13 [selection contrast](../SPEC.md#colour-tokens), UX-14 [footer priorities](../SPEC.md#footer),
> UX-15 [Help filtering](../SPEC.md#full-screen-views), UX-16 [conversation rhythm](../SPEC.md#vertical-rhythm),
> UX-17 [sheet layout](../SPEC.md#bottom-sheet-and-semi-popup-template) and
> UX-18 [Sessions hierarchy](../SPEC.md#sessions-workspace).

[Round one: UX-01–11 and UX-A–D](requirements.md#interaction-review--completed) retains the original reproductions. Apply the [engineering rules](rules.md#2-frontend-ui-and-runtime-rules) and [design language](../SPEC.md#design-language) to both rounds.

**Scope.** `dev` at `70a12ca`, Host `f1cd0b7`, macOS Intel CI package (run `48919958691`). Real PTY, isolated Host and storage, loopback responses, scripted keys, text frames and emitted true-color cells. No production provider or existing user data. These are reproducible observations, not user-study results. Tests of text layout do not measure font rendering or terminal-specific physical key mappings.

## Decisions across both rounds

| Scope | Decision | Limit |
|---|---|---|
| UX-01–04, UX-12 | Fix unintended approval and interruption, stale confirmation text and target drift. | Use the existing target, draft and confirmation. No extra confirmation layer. |
| UX-05–09 | Separate browsing from activation, reveal matches and selections, and keep focus on the visible pane. | Use the existing selection and viewport. Never infer user intent from timing, width presets or click counts. |
| UX-10–11, UX-15, UX-18 | Clarify hints, Help search and task labels. | Use actual action availability and stable ordering; no separate hint matrix or ranking mode. |
| UX-13–14, UX-B | Fix contrast, preserve scope and wrap long facts. | Reuse colour roles, column priorities and wrapping; no per-state theme or cross-panel visibility checks. |
| UX-16–17 | Keep every Turn summary, its preceding blank row and all confirmed zero counts. | No short-answer classifier, empty-only layout, custom density switch or alternate summary. |
| UX-A, UX-C, UX-D | Keep complete approval input. Verify Jump hit shielding and live reading anchors before changing behavior. | Defer content-dependent deduplication and new follow modes. Fix demonstrated failures in the shared paths. |

## Verification scope

**Scrolling banner (UX-16, based on `6aeda06`).** Remote formatting, strict Linux and Windows GNU Clippy, strict rustdoc, Linux all-target tests (807 passed, 8 ignored) and all four opt-in performance tests passed. The Intel Mac release passed 18 isolated PTY cases, including first send, cold resume, scrolling, Home/End, Find and sidebar transitions. Visual QA covered 84 dark and light frames across six sizes from 60×20 through 180×42. Renderer and reducer tests also cover paging, workspace changes, message jumps and first-block clicks.

**Earlier review (empty-conversation welcome card).**

The follow-up based on `70a12ca` passed remote formatting, strict Linux and Windows GNU Clippy, strict rustdoc and Linux all-target tests (804 passed, 8 ignored). All four opt-in performance tests passed. The remotely built Intel Mac release passed 18 isolated PTY cases, including real approval receipts, session and queue identity, cold resume, contrast and narrow navigation. F8 retries, linked tasks, reflow, Jump and streaming anchors also have reducer or renderer tests. UX-A intentionally retains the separate approval fields.

Visual QA checked 92 true-colour frames. At 60, 64, 80, 120 and 180 columns in both themes, Sessions navigation stayed in the title row, Working kept the same gap above the editor as in the full conversation, and switching between metrics, success and error changed only the footer text. Turn summaries retained one blank row above them. Background Usage failures no longer replace an existing foreground diagnostic; explicit queries retain their error and retry path.

## Findings from round two

### UX-12 · P1 — Remove the sidebar Ctrl+X interrupt

**Observed.** Hold a model response open. At 120×34, open Sessions with Ctrl+R and press Ctrl+X with list focus. The header went from `1 running` to idle, the conversation showed `cancelled`, and `/session` confirmed `last turn: cancelled`. F1 describes only cutting a selection or copying the last answer. Tasks and Detail use the same branch; those combinations were inspected in code only.

**Decision.** Remove the extra interrupt binding from [sidebar routing (`on_sidebar_key`)](../src/app/keys/overlay/sidebar.rs). Do not rebind it to a different sidebar action. Keep [editor behavior](../src/app/keys/composer.rs#L137), explicit [Ctrl+Esc](../src/app/keys/mod.rs#L57) and `/stop`. Test each focus with a running turn and compaction. The new invariant for UX-01 and UX-12: changing focus must not turn an editing key into consent or cancellation.

### UX-13 · P2 — Make selection easier to read than the surrounding list

**Measured.** Toggle F4 in the same selected Sessions row and in Models. Read the foreground and background of the actual PTY cells, not just the palette. Ratios use relative luminance of explicit sRGB pairs only. Use 4.5:1 as an internal target for small, meaningful text (W3C WCAG 2.2, Understanding 1.4.3); this is not a conformance claim about arbitrary terminal backgrounds.

| Role | Dark before | Light before | Measured after (dark / light) |
|---|---:|---:|---:|
| Selected Session ID and idle glyph | 1.22:1 | 1.69:1 | `selection_fg` → 6.21 / 7.09 |
| Selected Agent name | 3.03:1 | 4.22:1 | `selection_fg` → 6.21 / 7.09 |
| Selected Session title | 5.02:1 | 7.09:1 | 6.21 / 7.09 |
| Selected model name (control) | 6.21:1 | 7.09:1 | 6.21 / 7.09 |
| Composer placeholder | 2.28:1 | 2.63:1 | `dim` → 5.65 / 6.57 |

The [Sessions list](../src/ui/views/sidebar_list.rs) now applies the selection style after painting row content. Check the [composer](../src/ui/composer.rs#L316) separately from draft text. Keep `▎`, the selection background, status dots and the input cursor. Remove diamonds from Session titles and Workspace rows without adding a `current` label. Use `▸` for the footer workspace.

### UX-14 · P2 — Preserve location and scope before optional metrics

**Observed.** At 60×20 the footer could show `pty-qa-model/auto · ask` and a rate, with no workspace or session identity. The welcome path ended before the directory name. In Overall, toggling `d` produced `Main o…` while `Overall` was shown twice. The fixture rate is synthetic; it demonstrates a width trade-off, not real throughput.

**Decision.** Use the [footer priority order](../SPEC.md#footer) at all widths. Elide parent path components first. Let the tab name the Usage view and keep range and scope in the title: `← Usage · All-Time · Main only    Session [Overall]`. Keep the legend and export self-contained, independent of title clipping. Verify both tabs, long models, CJK titles and the remaining click regions.

Sources: [footer budget (`footer`)](../src/ui/status/footer.rs), [welcome (`header`)](../src/ui/transcript/welcome.rs), [Usage header (`render_lines`)](../src/ui/views/usage/chrome.rs), [legend (`push_heatmap_section`)](../src/ui/views/usage/overall.rs). Design reference: VS Code UX Guidelines, Status Bar (primary workspace context left, secondary facts right).

### UX-15 · P2 — Help should find what it prints

**Observed.** At 80×24, F1 found `rename`, `workspace`, `compact` and `model`, but typing the displayed `/rename`, `/workspace`, `/compact` or `/model` returned no matches. `/stop` matched a sentence about Ctrl+Esc but not its command row. [Matching (`lines`)](../src/ui/views/help.rs) now uses the displayed command, and the [title (`render`)](../src/ui/views/help.rs) stays fixed.

**Decision.** Match command names with or without a leading slash, preserving result order and shortcut text search. Keep the title `Help` and one query field with a neutral label. Never execute a help query. Check `/`, partial names, mixed case, Ctrl+U, F1 and Esc, including a pre-existing draft.

## Design decisions

### UX-16 · Conversation rhythm

- **Keep** the one-cell outer margin, aligned rail and content columns, one blank row between independent blocks, four-row minimum composer and tool padding. Leave one blank row between working activity and the editor in chat, Sessions and Tasks.
- **Welcome · Option A.** Show the [three-row borderless banner](../SPEC.md#welcome-banner) once at the start of each full-screen conversation. It scrolls with the text after the first send and on cold resume. The paging indicator takes precedence until the oldest page loads. Keep the banner out of sidebar previews, persisted history, search and copied text.
- **Always show the Turn end.** Keep the current formatter and facts, even for `completed in 0.0s · 1 request`. Restore one blank row before each summary in the [shared transcript layout](../src/transcript/layout.rs). Preserve card padding, the next block's gap, failure details and `/diff`. Check completed, failed and cancelled turns in live and restored conversations, including folds, selection and hit positions.
- **Keep detail predictable.** The [expanded Bash example](../tests/snapshots/expanded-cards.txt#L6) repeats a command and time. Keep a stable detail format. Do not compare rendered strings or track clipping to decide which facts to hide. Full commands, output and failure details must remain inspectable (also UX-A).

Sources: [welcome insertion](../src/ui/transcript/draw.rs#L54), [turn summary](../src/ui/blocks/turn_end.rs#L17), [Bash footer](../src/ui/blocks/tool/output.rs#L163).

### UX-17 · Sheets and empty states

**Observed.** At 60×20 the empty Inbox occupied rows 12–19, four zero counts accompanied a sentence clipped at `appear h`, and a horizontal rule plus two padding rows framed one line of content. A two-entry Workspace used ten rows. This is distinct from UX-10 (availability of actions).

**Decision.** Keep the [shared layout (`Sheet::build_layout`)](../src/ui/panel/sheet.rs), toolbar, tab counts and notes area. `0 queued` and `(0)` communicate a known result. Shorten the clipped message to `No queued messages`. Verify 0 → 1 → 0, filter misses, empty tabs and unavailable data; no separate height target or compact empty variant.

In [Workspace](../src/ui/sheets/workspace.rs#L96), use `../` and `name/` consistently for parent and folder rows. Remove repeated type labels uniformly only with a path formatter that retains the slash. Avoid a second format based on clipping. Keep `recent`, `root` and the distinction between opening and applying a directory. See also [Inbox (`inbox_sheet`)](../src/ui/sheets/inbox.rs).

### UX-18 · Sessions hierarchy and quiet navigation

At 120×34, `Tasks 0 tasks · ctrl+b` in the [detail header](../src/ui/views/sessions/header.rs#L260) competed with `ctrl+b tasks` below it. Keep clickable `Tasks N`, including `Tasks 0`. In Sessions and Tasks, show up to four [available navigation groups](../src/ui/status/keys.rs) to the right of the view title. Reserve the exit first. Leave other shortcuts to `/help` (`F1`) and keep navigation out of the activity line. Keep counts in place when Inbox activity changes. Keep session totals distinct from request occupancy. Align title, short ID and state even with CJK text or changing relative age.

Use one convention per interaction: wheel browses, click selects, Enter acts on a visible target, Esc backs out one level with an accurate verb where it also saves. See UX-02, UX-04–09 and UX-11 for specific exceptions and tests. Preserve dedicated `/fork` and `/duplicate pick` until an equally direct keyboard **and mouse** path exists. The command palette already lists only `/command` for templates; retain `/cmd` expansion compatibility. Do not add a density setting, shortcut aliases or an always-on second status row.

## Checks and adoption order

- **Previous build observations.** With a Chinese draft, Help and Sessions returned to the same text at 60×20 and 120×34; 120×34 → 80×24 → 120×34 kept the draft. A missing workspace notice disappeared on typing but `/error` recovered its full text. The no-color run emitted no true-color sequences; selection markers and the patterned heatmap were visible. These checks do not establish behavior for every error path or IME.
- **Order:** First verify action identity against actual Host receipts. Then check visible focus, navigation, readability and reading continuity. Finish with shared spacing and wording. Keep the evidence for UX-C/D separate from confirmed defects.
- **Visual acceptance:** 60×20, 64×28, 80×24, both sides of the split threshold, 120×34 and 180×42. Dark, light and `NO_COLOR`; long CJK/ASCII labels, same-name sessions, busy/idle, no results vs empty vs unavailable. Inspect final cells, keyboard focus, pointer hit geometry and copied/exported text.
