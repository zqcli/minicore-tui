# UI and UX Specification

> - **Purpose**: Visual, layout-grid, color-palette, chrome, and interaction contract for `minicore-tui` (single source of truth for UI/UX rules).
> - **Baseline**: `0.26.12` · **Updated**: `2026-12-23`
> - **Update when**: Any visible layout, spacing, theme, sheet, view, wording, or interaction rule changes (update in the same change). Keep shortcuts, slash commands, and config schemas in [docs/guide.md](docs/guide.md).

This is the visual and interaction contract for `minicore-tui`. New surfaces
follow it; a change that alters a rule here updates this document in the same
change. Keys, commands and configuration live in [docs/guide.md](docs/guide.md);
this specification defines how things look and behave, and why.

## Table of Contents

- [Principles](#principles)
- [Design language](#design-language)
- [Host authority and TUI projections](#host-authority-and-tui-projections)
- [Grid](#grid)
- [Vertical rhythm](#vertical-rhythm)
- [Screen layers](#screen-layers)
- [Transcript blocks](#transcript-blocks)
- [Colour tokens](#colour-tokens)
- [Glyphs](#glyphs)
- [Sheets and views](#sheets-and-views)
- [Interaction rules](#interaction-rules)
- [Wording](#wording)
- [Checklist for a visible change](#checklist-for-a-visible-change)

## Principles

1. **Content first, chrome quiet.** The conversation is the page. Rails,
   borders, hints and counts are secondary and never compete with text.
2. **Two colour signals.** Colour marks where the user spoke (accent) and where
   something went wrong (failure). Everything else is told apart by layout,
   glyphs and weight. Success is a glyph, not a coloured band.
3. **One row per fact until asked.** A step of work is one row, and so is a
   whole delegation. Detail opens in place (click or Ctrl+O) and closes the
   same way; errors wait inside the opened card.
4. **Show what is true now.** Business facts come from the Host; the TUI
   presents them under the rules below. A hint appears only when its key does
   something at that moment.
5. **One vocabulary.** The same thing has the same name, glyph and key
   everywhere (see [Wording](#wording)).
6. **Stable reading position.** Rendering, folding and history loading never
   move what the user is reading. Every fold opens and closes in place below
   the row clicked; a collapse may leave blank rows at the end until the view
   scrolls.
7. **Reuse primitives across peer surfaces.** Peer bottom sheets (`/agents`, `/inbox`,
   `/tree`, `/model`, `/network`), full-screen views (`/sessions`, `/tasks`,
   `/diff`, `/usage`), scrollbars and foldable cards share one set of
   UI primitives (`ui::panel`, `ui::chrome`, `ui::views::{page,split}`,
   `ui::theme`) so identical roles look, feel and evolve as one — never
   hand-roll parallel copies.
8. **Single entry point, quiet motion, zero layout bounce.** Never expose
   duplicate triggers for the same feature across chrome regions. Keep secondary
   controls lightweight and animations quieter than prose, lock preview heights
   in pickers so rapid `↑`/`↓` navigation never bounces sheet height, and return
   to the list context (not the main composer) after destructive confirmation.
9. **Decouple async tasks from the main transcript; cache read-only views in
   memory.** Live `agent` task state belongs in the dock status strip and
   `Ctrl+B` Tasks view rather than cluttering the conversation; only compact,
   uniformly styled `send` and `final` facts appear inline in the work group.
   Cache read-only views (such as `/diff` tab switches) in memory rather than
   re-fetching or writing disk caches unnecessarily.
10. **Preserve established muscle memory.** Keep proven ergonomics — the 4-row
    minimum composer height, symmetric outer margins, tool-card breathing room,
    and responsive rendering across wide and narrow terminals — intact unless
    explicitly requested.

## Design language

Use these defaults for new features and changes to existing surfaces:

| Role | Shared treatment |
|---|---|
| Hierarchy | Lead with the content and its target. Keep identity, status and actions in predictable positions. Use alignment and weight before colour; reserve details for the existing expansion or detail surface. |
| Spacing | Align glyphs and text to the [grid](#grid). Keep labels beside their values. Use one blank row between independent groups; keep the same spacing as values change. |
| State | Update values in place. Keep confirmed `0` in the same field as positive counts. Distinguish unknown, loading and failure. Hide an unavailable action, not the fact that explains why it is unavailable. |
| Focus | Distinguish the selected row, current target and input cursor without relying on colour. Moving focus within the same conversation changes the cursor, focus treatment and available actions. Keep status, counts and their positions stable. Preview, confirmation and execution must refer to the same target and content. |
| Space pressure | Use a fixed priority order within each surface. Preserve target, scope, critical status, primary action and exit before optional metrics or secondary hints. Measure terminal cells, including CJK text. |

## Host authority and TUI projections

- **The Host owns business facts.** Use its APIs for execution status, permission
  and lifecycle decisions, persisted history and global accounting. Do not
  reproduce Host policy in the TUI or infer a complete fact from the Sessions or
  history pages this client happens to have loaded. If a fact is missing from
  the API, add it at the Host boundary rather than creating a second source of
  truth in the TUI.
- **The TUI owns presentation.** It may filter, sort, format, page or render Host
  data, and calculate explicitly scoped view values such as visible row counts
  or a breakdown of a named Session. These projections must not change the
  scope or meaning of a Host fact. A cache can reuse a matching Host result; it
  is not a substitute for data from a different Host, Session or query.
- **Show absence honestly.** Keep results tied to their current scope and
  filters. While a new query is pending or fails, show loading or an error
  with retry instead of presenting an older or partial result as current.
  Do not treat unknown values as zero. For example, `/usage → Overall` reads
  the Host ledger for the selected time range and delegation filter; it never
  sums the TUI's open Sessions as a fallback. Main, subagent and All totals
  use the same typed Host query, never transcript-history scans. Tasks can
  show explicitly labeled observed tokens while their target is unavailable.

## Grid

Two columns carry the whole screen, in the transcript and the dock alike:

| Column (from the block edge) | Holds |
|---|---|
| 0, the rail column | Rails `▎`, step glyphs `✓ ✗ ● ⊘ ∴ ▸`, the spinner, divider starts |
| 2, the content column | Text: answers, tool names, card titles and bodies, activity text |

The terminal's column 0 is a blank gutter that ignores clicks, so block column
0 is screen column 1. Dock, sheets, full-screen views and the footer share the
same symmetric 1-column left and right margins, while the transcript's rightmost
column belongs to the scrollbar and right-aligned facts end one column before it.
Opening a step row into its card keeps both columns: the rail takes the glyph's
place and the title the name's.

## Vertical rhythm

1. Put one blank row between independent blocks, including adjacent folded
   tool, thinking and Agent rows, and directly under an open work group's
   summary row. Leave one blank row before every Turn end and before the
   next independent block. Preserve each card's own padding.
2. Surfaces carry their own padding. The user card, the editor, expanded Agent
   cards and standalone delegated result cards have a pad row above and below
   their content; expanded tool cards have a pad row after their facts and
   separate their sections with one blank surface row. Nothing adds a second
   blank row around a surface.
3. Chat, Sessions and Tasks share the same order: transcript, one blank row,
   activity line and optional queue preview, one blank row, editor, footer.
   With neither activity nor queue, keep just one blank row above the editor.
   The editor stays pinned; the transcript gives up the rows.
4. History markers (compaction, imported summary) are one divider row.
5. Markdown keeps one blank row between paragraphs, headings and lists.
   Tables render single-pass with one rule under the header.
6. A closed, top-level Mermaid fence in an assistant answer can show a
   Unicode preview for flowcharts and sequence diagrams. Click its underlined
   title to open the standard full-screen viewer, even when the diagram does
   not fit in the transcript. The viewer keeps whole geometry rows, scrolls
   with arrow keys and a draggable bottom track, and can show or copy source.
   Escape returns to the chat. Transcript drag-to-copy stays unchanged.
   Open fences, overly large input and unsupported families remain source.
   Existing `/copy` and `/export` retain the original Markdown.

## Screen layers

| Layer | Rows | Content |
|---|---|---|
| Transcript | rest | Earlier-history indicator or welcome banner, then conversation blocks; scrollbar; the jump bar when scrolled up |
| Dock | 1 + special rows + 0 or 2+ | The gap row; approval or warning rows when present; the activity line, queued messages and a blank row when there is activity |
| Editor | 4–12 | Rail `▎` on the composer surface, a pad row, the draft from the second row; grows with content up to about a third of the height |
| Footer | 1 | Location (left), metrics or transient feedback (right) |

Pickers replace the dock and editor as a bottom sheet. Read-only full-screen
views (Help, Diff, Error details, Context, Session, Remote, Usage) expand across
the full height above the footer and hide the inactive composer. Sessions and
Async Tasks retain the composer only when the selected conversation accepts
input (hiding it on closed/read-only sessions); in wide split mode (`≥96×12`),
the activity line, inline completion popup, and reply
composer sit inside the right detail column while the left sidebar spans full
height down to the footer. The visible composer keeps the same 4–12 row
geometry regardless of focus. Every full-screen view
shares the same `← Title` top chrome and subtle top divider rule; read-only
full-screen views render bottom key hints.

Sessions and Tasks put up to four navigation groups to the right of the
view title, never in the dock. Show only available actions for the filtered
selection and focus. Reserve the title, status counts and exit first, then fit
whole action groups in order. Optional shortcuts give way before status text:

| Focus | Actions | Exit |
|---|---|---|
| List | `→/tab read`, `enter message`, `ctrl+b tasks` or `ctrl+r sessions` | `esc close` |
| Detail | `↑↓ scroll`, `ctrl+f find`, `enter message` | `esc list` |
| Composer | — | `esc list` only when Esc returns to the list |
| Inline rename | `enter save` | `esc cancel` |

For a pending approval, `enter review` focuses the approval sheet. The status
badge and activity line identify the wait in every focus; no separate banner
is inserted above the conversation. Hide sidebar hints under overlays. Other
shortcuts live in `/help` (`F1`).

The Agent picker has no default Session badge or action. Selecting another
Agent with a Session open shows a `Switch Agent` sheet. Identify the Session
and both Agents. Show the compact model-preserved, same-adapter summary
only when the preview supports both facts. Otherwise show the
effective or suggested model, history coverage and any cross-backend warning.
An external adapter alone does not establish history replay.
For compact handoffs show omitted Turn and truncated item counts separately.
Keep earlier explicit trimming records labelled as trimmed. Explain that
capacity estimates cover the original effective history and that Host packs
the first text handoff automatically. Qualify original-text lookup through
`find_history` with the target's tool support.
Only a current, compatible, unblocked preview offers confirmation. Keep
remote interruption and reconciliation notices separate from `F8`; historical
execution labels use the Agent recorded for that Turn.
Show `Remote delivery uncertain` above the composer. While a different Turn
runs, use `Turn <short ID> · Delivery uncertain` for the affected Turn. Keep
the duplicate warning until delivery is confirmed; an undispatched attempt
cannot clear it. Preserve the interrupted Turn's notice in history.
Keep AGY failures (`4299`) in the standard failure quote with their original
line breaks, including initial and final blank lines. Clicked failure details
identify the recorded execution Agent. Delivery warnings remain separate.

`/usage` fills every calendar cell in the activity heatmap with shaded solid
tiles using a fixed 3-cell stride (distinct shades for no-date/future, quiet
dates and 4 active levels); visible weeks derive directly from available width,
and the header and legend wrap cleanly when narrow. The view lays out in a
single pass with a fixed 2-column scrollbar reserve and one content-width cache
key, using a fixed KPI label set (`TOTAL TOK`, `INPUT`, `OUTPUT`, `CACHE READ`,
`CACHE WRITE`) that wraps below 64 columns.
On the `/usage` `Session` tab, the main session is shown by default; whenever
delegated subagents exist (live, persistent, or reclaimed memory tasks), a
pinned `Agent` switcher strip (`chrome::render_tabs`) lets the user switch
between `Main`, each individual subagent, and `All` via a contiguous window
anchored on the active target (`←`/`→`, `[`/`]`, `0`–`9`, `a`, or click) using
the same `Session` layout. `All` displays the
Host aggregate for `root_session`, independent of the visible target list. Cumulative
metrics come only from scoped Host `usage.query`. `—` is unknown, `0` is a
confirmed zero and `+` marks a known subtotal. Output includes reasoning;
cache hit is the Host-proven ratio. Failed/interrupted and compaction usage
are shown separately when provided. There is no cost placeholder or inferred
request-success KPI. Context occupancy is shared by `/usage`, the footer,
`/session`, and `/context`. External agents report occupancy directly;
native Sessions use the last single request's full prompt count while its
model and compaction projection still match. `/context` labels the occupancy
source (`reported`, `last single request`, or `unknown`), identifies external
compaction, and shows latest response usage separately with its scope.
The `Inputs` count in Usage and copied summaries includes both user and Agent inputs.
Usage refreshes at committed response/turn/compaction events, coalescing
in-flight requests without polling. Background query failures mark only the
affected statistic and retain details in `/error`, without a footer notice.
User-initiated failures also show a footer error and offer `r` to retry.
With no current Session, the Session tab shows `No active session` without
copy or retry actions. Only a failed query offers `r retry`.
In Overall, the tab identifies the view; the title retains range and scope.
Keep both tabs limited to local telemetry. Show measured tool activity, not
configuration inventories of enabled tools or active features. In Overall,
Top Keys shows at most five rows; copying uses the full Host snapshot. Scale
ranking tables (Models, Top Keys, Top Sessions) share one `RankingRow` layout
with unified right-aligned token/request columns and space-driven bars scaled
against the largest known visible value, including `other`. Unknown totals get
no bar or percentage; partial subtotals retain `+`.
External quota belongs in a separately configured panel such as `/agy-quota:ui:quota`.
Entering Top Sessions or moving its selection reveals the row. Scroll freely
to read other sections. Enter locates an offscreen selection before opening it.

### Welcome banner

Every full-screen conversation has one banner at the start of its complete
history. It appears in an empty draft and scrolls with the transcript after
the first send and on resume. While earlier items remain unloaded or are
loading, show the paging indicator in its place. Omit the banner from
Sessions and Tasks sidebar previews.

Leave one blank row above and below the three borderless rows. Place the M
beside the name and build-time package version, workspace and shortcuts:

```
██▄  ▄██  MiniCore  v0.26.8
██ ▀▀ ██  /work/project
██    ██  ctrl+r sessions   f1 help
```

Elide long paths from the left to retain the workspace leaf. Keep `/` and
`@` hints in the composer. The banner is display-only: never persist it or
include it in transcript search or copied text.

### Sessions workspace

`/sessions` (`Ctrl+R`) places the searchable session catalog beside the
selected session’s live transcript. The left sidebar uses an adaptive compact
width (`28..=36` columns, ~24% of viewport) spanning full height to the footer
with a filter or inline rename field, clickable `All` / `Active` / `Recently`
tabs (`Shift+Tab` cycles scopes), a focus-aware divider rule, smooth scrolling
and a right-edge scrollbar when overflowing. Show all three tab counts when
they fit; otherwise keep all three labels. `Active` includes running,
compacting, waiting for input, paused and blocked sessions. `Recently` uses
Host catalog activity within the last 24 hours, including the cutoff.
Exclude confirmed delegated children from every Sessions tab. `SessionOrigin`,
memory mode and fork ancestry alone do not establish delegation. Prefix the
list and detail titles with `[auto:<id>]` for Automation or `[agent]` for an
Agent without `delegated_by`. User titles have no origin prefix.
The tabs share the same ordering:
- Only `Running` goes first, by full Session ID ascending.
- Other sessions sort from newer to older **displayed** age (e.g. `10m`, `1h`,
  `2h`, `1w`). The same label ties on full Session ID, then Agent ID for
  identical Session IDs. Current session, residency, workspace and fork
  relationships never change the rank.
- Order snapshots on open and tab change. Text search filters that snapshot;
  live changes and returning from a sub-view do not reorder existing rows.
  Keep selection by full Session reference. If a row leaves a filter
  passively, never switch its draft or foreground to a neighbour.

Each two-line entry (`ITEM_HEIGHT = 2`) carries a `▎` selection rail, status
dot, display title and relative age on Row 1. Sessions and Tasks show whole
minutes (`0m` to `59m`) before switching to hours. A fork has a small `↳` marker,
not a connector to an unrelated neighbour; use `/tree` for branch navigation.
Keep the selection background. Row 2 shows only `Agent · short_id`. Workspace,
status details and child counts remain in the detail pane. Reading a failure
clears only the unread marker. Entries active within the last 8 hours or in
the Active scope use `accent` for title and relative age. The display title
falls back from explicit nonblank title to Host’s first user prompt preview
to the short ID. The catalog provides both preview and `last_activity_at`
without reading session histories. Host message acceptance and recorded Turn
completion advance the cached activity time even if a catalog read is in flight.
Rename edits the real title and can clear it. Filters match title, preview,
Session ID, Agent ID, Automation ID and workspace name.

The right detail pane runs the full `Ctrl+E` foreground conversation engine
(preserving standard `MIN_ROWS = 4..=12` composer geometry regardless of focus,
all `/` slash commands, `@` file browser, inline tool approvals,
queued user bar, bottom picker sheets docked in the right column, and sub-views
returning to `/sessions` on `Esc`) beneath a compact 4-row header: Row 1 shows
the title, state badge, `#short_id`, and focus badge (`· scrolling` /
`· messaging`); Row 2 shows `Agent · Model (reasoning) · Workspace` (plus
non-default `mem` / `unloaded` tags only when relevant); Row 3 shows context
occupancy, session token usage, and inline clickable `Tasks N` / `⚠ … · ctrl+i`
badges. Keep `Tasks 0` and put the `ctrl+b` hint only beside the view title.
Row 4 draws a focus-colored divider rule separating
metadata from the live transcript (highlighted whenever focus is in `Detail` or
`Composer`). Selecting a session in the left list activates it immediately
(saving per-session drafts); `Esc`, `Ctrl+E`, or `Ctrl+R` closes the sidebar on
the selected session. `Ctrl+R` and `Ctrl+B` switch or toggle globally from any
view or focus state. See the [Sessions shortcut table](docs/guide.md#sessions-workspace).

### Activity line

One row when populated. Keep the [editor gap](#vertical-rhythm) in every conversation.

- **Left, what is happening:** the spinner in the rail column, then
  `Working · 14:32:08 · 0m · running bash` (optionally followed by `· request 4`), or
  `Waiting for approval`, `⏸ Paused`, `Interrupting…`, a compaction phase. Tool counts live
  on the transcript's `Working`/`Worked` group row rather than repeating tool
  rounds here. The editor keeps the Turn's start time fixed across steering;
  elapsed minutes continue to advance.
- **Right, status and available actions**, separated by two spaces. Keep
  interruption, pause, Agent inbox and task information visible across list,
  transcript and editor focus. Only show draft submission shortcuts while the
  editor accepts them. In order:
  `↰ esc tasks` or `↰ esc back` when a return destination is
  available; `/continue resumes`, `enter sends` or `enter steer · alt+enter follow-up`
  when applicable; `alt+x interrupt` while working or compacting; clickable
  Agent inbox badge (`N⇥ M↳ · /inbox`, when Agent-origin
  messages wait across the collaboration scope, clicking opens `/inbox` on `Agent`);
  async task status (`⚠ N needs input · M running` or `N running`).
  Both this summary and the Tasks title count idle tasks whose last turn
  failed under `failed` only.
- **Narrow terminals:** the left keeps at least 28 columns (or its own width).
  Key hints are dropped from the front, so the mode hint goes before the counts.
- **User queued message bar** appears as a single line before the editor gap
  for **User-origin queued messages only**: `↗` steer or `↳` follow-up for the
  latest pending User message plus `(+N more · click)` or `· click / alt+↑ edit`.
  Clicking opens the unified bottom `Inbox` sheet pre-filtered to `User`; `alt+↑`
  recalls only user-authored queued messages. Inbox shows `e` edit and `d` remove
  only for User messages. Agent and Automation messages can be copied. Automation
  appears as `[auto:<id>]` in `All` and target scopes only.
  Switching Sessions or pressing Esc saves an in-progress Inbox
  edit separately and restores the original draft; `/inbox` resumes that edit
  with its original target. Rejected or uncertain submissions remain in `F8`.

Elapsed time is whole minutes (`0m`, `42m`, `1h5m`). The line redraws with the
spinner; there is no per-second timer and no timer when idle.

### Footer

```
 ▸ project@main · gpt-6-luna/max · web · auto · Fix the parser · 1 running   68.4k/200k (34.2%) ↓800 R50k 68.4t/s
```

- Left (left-to-right): clickable workspace folder (`@branch` when known; clicking
  opens `/workspace`), configured model with hyphens preserved and `/reasoning`
  (`gpt-6-luna/max`), compact lowercase single-word status badges (`web` when
  live/cached, `auto`/`ask` always shown with `auto` in `warning`, `remote` when
  active, `paused` when paused), the Session title, then background work
  (`N running`, `N needs input`).
- Right: the global footer briefly replaces metrics with one line of success,
  error or informational feedback in the conversation, sheets and full-screen
  views. PTY panels use the same badge in their title bar. Never shift the
  transcript or repeat notices in the dock.
  Errors point to `/error` for full details. Otherwise show context occupancy (`used/limit (pct%)` colored with
  `styles.ctx_bar(pct)`, `ctx <used>` if the window is unknown, or `—/limit`
  when the known window has no current count after compaction). The latest
  single request may add `↓<out>`, `R<cache_read>`, and decode speed (`<rate>t/s`,
  computed with the same formula as Host `usage.query`: `generated_tokens /
  (duration_ms - first_token_ms)` when `generated_tokens >= 10` and matching the
  current model; omitted when unavailable or superseded by compaction).
  Cumulative totals live in `/usage`; `/context` explains occupancy and latest
  response scope. The footer omits elapsed time.
- Reserve space for the workspace or short target, model, critical state and
  context before optional metrics. Fold `R<cache_read>`, `<rate>t/s` and `↓<out>`
  in that order, shorten the title and branch, and fold secondary badges into `+N`.

### Editor

- At least four rows: a pad row, the draft starting on column 2 (1-cell inner
  pad after `▎` and 1-cell right pad) of the second row, and pad rows below.
  It grows with the draft up to its cap and scrolls beyond it.
- An empty Live editor shows a `dim` contextual placeholder (`Message… · / commands · @ files`,
  `Steer… · alt+enter follow-up` while busy, or `Session paused · /continue resumes or type to queue`
  when paused); a closed Session says `session closed · /new starts a new one`.
- Large pastes become `[paste #N +K lines]` chips on the paste surface.

## Transcript blocks

| Block | Shape |
|---|---|
| User message | Accent rail on the composer surface: pad row, the text with its own line breaks, a meta row with the time and `↗ steering`, pad row. More than 12 lines fold to `… N more lines` |
| Automation message | `│ ← From [auto:<id>] [steer\|follow-up] · <preview>` on the main timeline. Expanded cards retain the sender without Agent relationship or Session ID. |
| Agent message | Bidirectional communication row: a child Session's initial `[task]` prompt stays on the main timeline as its Turn opener, while mid-Turn incoming ordinary messages (`│ ← From <sender> [steer\|follow-up] · <preview>` in warm amber), outgoing `agent send` (`●`/`✓`/`✗`/`⊘ → To <target> [steer\|follow-up] · <preview>` in cool `hunk`), and settled child results (`✓`/`✗`/`⊘ ← From <member> [final] · <preview>` in semantic `success`/`failure`/`meta`) fold inside the Turn's unified `Working`/`Worked` group (keeping their own row only when a finished Turn has that single step alone with no tools, searches, or thinking). Expanded inside `▾ Working`/`▾ Worked`, all three unfold into symmetric indented cards (`  ▎`); child cards include a clickable `Inspect full child session · click or ctrl+b` link |
| Assistant answer | Markdown in the content column, no rail |
| Thinking (folded) | `∴ preview  +N` in dim italic. Follow the newest nonblank row while thinking, then show the first as soon as reply text starts or streaming ends. Click or Ctrl+O opens it. |
| Thinking (open) | Neutral rail, dim italic, bold headings, original line breaks; click folds it |
| Tool (folded) | One step row; see below |
| Tool (expanded) | Keeps the folded step row intact on line 0, then unfolds the detail card indented one level (`  ▎`, aligned under the tool name and running output rail): neutral rail on the card surface (failure rail and surface when failed), wrapped command or clipped subject, body with failure reason, and footer facts |
| Web search (folded) | One tool-style step row inside `Working`/`Worked`: live 2×2 pulse (`⠐…⠒`) / `✓` / `✗` / `⊘`, 6-col `search` label, live status or query/URL/pattern subject, and right-aligned phase / source count / duration (`starting`, `searching`, `N sources · 1.4s`, `failed`, `incomplete`) |
| Web search (expanded) | Clickable both while live inside `Working` and after completion: keeps the header row on line 0 and unfolds an indented detail card (`  ▎`) showing live `Status` with ticking elapsed time, `Progress` phase trail (`in_progress → searching → completed`), `Query`/`Queries` or `URL`/`Pattern`, and `Sources (N)` (bounded to `EXPANDED_ROWS` with `/export for full list`); live updates and `response.completed` source enrichment refresh the open card in place without collapsing |
| Agent | Dispatch step (`agent <task> · ctrl+b`), outgoing `agent send`, mid-Turn incoming `AgentMessage`, and settled `[final]` feedback fold together inside the Turn's unified `Working`/`Worked` group, preserving distinct outgoing/incoming direction and color cues when expanded |
| Turn end | Always show one summary per recorded Turn end, including short answers and confirmed zero values: `completed · 14:32:20 · 12s · 5 requests · 4 tool rounds · 1 file write · /diff`. The fixed finish time comes from `finished_at`. Use the same field order and width rules for every Turn. Only the actual outcome and available facts vary. |
| Failed Turn | `failed · 21:38:47 · 47s · 2 tool rounds` and the message behind a quote rail `│`, three rows until expanded |
| Context compaction | Thin divider with `Context compacted · 177 items · 190 positions · 42k −67.2%` centered by display columns. Confirmed external compaction shows `external · <backend ID>` and optional context tokens, retaining all Host history without replacement counts. At narrow widths the metrics stay on one row without the heading. Clicking the divider toggles just this summary; clicking its open body closes it without interfering with drag-to-select |
| Imported history summary | Left-aligned `History summary` divider; opened, the summary follows behind a neutral rail |

### Step rows

```
✓ read   test/server.test.js                                    45 lines
● bash   node --test                                             running
  │ ok 18 - parses empty arrays
  │ ok 19 - rejects negative length
✗ edit   src/server.js                                            failed
⊘ write  notes.txt
```

- Glyph in the rail column: `●` pending or running (accent), `✓` succeeded
  with exit code 0 (success), `✗` failed, result error or non-zero exit
  (failure), `⊘` denied or cancelled (meta). The glyph is chrome.
- Name in the content column: the real tool name, padded to 6 cells.
- Subject: the path, the first command line (without `$ `) or the pattern; one
  line, cut with `…`.
- Facts, right-aligned in meta: duration, `N lines`, `exit N`;
  `running` or `failed` when there is nothing else to say.
- `Worked` and the Turn end count successful file-write operations, including
  repeated writes to the same path. Tool arguments do not establish line counts;
  only `/diff` shows additions and deletions from Host comparisons.
- A running tool shows its last 3 output lines under `  │ `.
- A failure's reason is not shown folded; opening the row shows it in the card.

### Work groups

A Turn's work folds while it runs and after it ends. User and Automation messages
(prompts, steering, follow-ups) and a child Session's initial delegated `[task]`
prompt start a new run; local tools, hosted `web_search` calls, Agent dispatch
cards, outgoing `agent send`, mid-Turn incoming `AgentMessage`, and settled
`[final]` child feedback all stay inside that run's single `Working`/`Worked`
group so inter-agent exchanges never chop the Turn's progress or final answer:

```
▎ go
▸ Worked · 14:32:08 · 12s · 5 tools
▎ also check the tests          (a steer)
▸ Working · 14:32:20 · 3 tools
  │ ● bash node --test
```

- Closed, a live `Working` group is two rows: the summary and the newest step,
  which changes as the work moves on. Once finished, a closed `Worked` group
  collapses to its single summary row without the latest-step preview line.
- While a run goes on, everything in it folds from the very first step:
  thinking, hosted `web_search` steps (counted separately as `N search` /
  `N searches` and surfaced on the Activity Line as `searching web` /
  `opening page` / `searching page`), local tool calls (individual failures
  still render `✗` when expanded, without adding a failure count to the group
  summary), Agent dispatch cards, inter-agent `send` / incoming `AgentMessage` /
  settled `[final]` steps, text, and automatic compaction recorded for that
  Turn. Compaction does not add to the tool or search count. A closed, live
  `Working` group can preview `› Context compacted`, `› agent from child …`,
  or `⠐ search searching web…` as its latest step; clicking a live `search`
  preview opens `Working` and expands that live search card in one click so
  status and phase transitions can be watched in real time. Manual compaction
  and compaction without a confirmed Turn remain standalone dividers.
- Once the run is done, only the final assistant answer text stays outside
  `Worked`; all earlier notes, hosted `web_search` steps, tool calls, Agent
  dispatch cards, inter-agent steps, and thinking (including thinking attached
  to that final response, or a thinking-only Turn with no tool calls) fold into
  the group.
- Done, a run with a single work step (one tool, search, or agent step) and no
  thinking keeps its own row, and a plain answer with neither work steps nor
  thinking renders directly without a group.
- Open (`▾`), the steps follow one level in (two columns) under the summary,
  and each opens into its card at that level, so an Agent card or tool card
  reads as part of its group. Click the summary (or the newest-step row while
  `Working` is closed) to toggle. Both open states in the [Ctrl+O cycle](#interaction-rules)
  expose steps; only All expanded opens every card.
- Live thinking and running tool steps inside the transcript animate with a
  compact centered 2×2 clockwise Braille fill-and-drain (`⠐ ⠰ ⠴ ⠶ ⠦ ⠆ ⠂ ⠒`,
  80 ms/frame) in place of `∴` / static `●`, visually smaller and calmer than
  the tall editor activity-line spinner; settled thinking returns to `∴`.
- In the main conversation, Sessions and Tasks, show fixed local times as `HH:MM:SS`
  immediately after the label. Omit unknown times and their separator.
  Each transcript run keeps the start time from its bound record:
  `Working · 14:32:08 · 3 tools` becomes `Worked · 14:32:08 · 12s · 5 tools`.
- The summary says `Working` while the run goes on and `Worked` with its
  duration after: the Turn's time for a single run, otherwise from the message
  that opened the run to the one that closed it. The summary reports cumulative
  Run usage (`↑<prompt> ↓<generated>` or provider total if only that is known),
  skipping external placeholder records. When cache hit is calculable, it adds
  `cache <pct>%` (green at 70% or higher). `Working` can also show an external
  agent's live occupancy as `ctx <used>/<window>` or `ctx <used>` with no
  known window. That live label disappears when the group settles to `Worked`.
- Keep each Turn's steps together as older pages arrive. A terminal Turn stops
  Thinking and search animations. Show interrupted partial searches as
  `Web search incomplete` without implying success or failure.
  The `TurnEnd` (`completed`) line does not repeat token or cache metrics.
- In replayed history, a tool call without a result in an inactive Turn keeps
  its command and shows `interrupted` without animation. An unclosed work group
  shows `Interrupted`, not `Worked`. Actual tool results and the Host-owned
  active Turn take precedence. A branch cut before its result uses the same view.

### Async tasks and delegated Agents

Asynchronous tools (starting with `agent` delegations) are decoupled from
synchronous `Working`/`Worked` groups so long-running background tasks are never
buried in earlier collapsed runs when the user steers or starts later turns:

- **Main transcript (clean parent flow):**
  - The originating `agent` tool call renders as a single-line sync dispatch
    step reflecting the dispatch RPC itself (`✓ agent  <task>   <agent · id · dur · ctrl+b>`),
    matching normal tools inside `Working`/`Worked`. Narrow rows preserve the
    tool/task subject and reduce right-hand metadata first. The short task name
    stays separate from its bounded original prompt in the expanded details.
    Clicking it opens the
    `Ctrl+B` Async Tasks workspace focused on that child; `Ctrl+O` unfolds its
    dispatch receipt card with an `Inspect live progress & result · click or ctrl+b` hint.
  - Internal `agent completed` delivery notices stay hidden from the main
    transcript (they link into the task record for `Ctrl+B` and feed the parent
    model directly) so the main conversation stays focused on user prompts and
    parent answers.
- **Single-line Dock status:** in ordinary chat with async tasks, the right
  side of the activity line shows color-coded aggregate counts
  without adding extra rows: `⚠ N needs input · M running · K failed · C idle`.
- **`Ctrl+B` / `/tasks` Async Tasks workspace:** shares the same two-pane
  sidebar as `/sessions` (`≥96×12` side-by-side split, single-pane list ↔ conversation
  on smaller terminals; `Ctrl+R ↔ Ctrl+B` switch seamlessly from any view or
  focus state). Order by urgency on open and scope change; preserve order
  while browsing, updating status in place and appending new children:
  - **Left pane (List focus):** anchors the originating `root: SessionRef` (so
    root scope stays visible and protected from resident eviction while browsing
    delegated `AgentCard` children with native associations; standalone
    history-only delegation pseudo-tasks are excluded), using the shared adaptive compact width (`28..=36` cols, ~24% of
    viewport) spanning full height to the footer in wide split mode, with
    stateful smooth scrolling, a right-edge scrollbar when overflowing, and
    the same `All` / `Active` / `Recently` tabs and two-line rows as Sessions.
    Click or `Shift+Tab` changes scope. Row 1 carries the `▎` selection rail,
    status glyph, member/task name, and right-aligned activity age. A missing
    child activity timestamp leaves the age blank and excludes the task from
    the last 24 hours. Row 2 carries the Agent and short Session ID.
    Type or paste to filter across task text, kind, Agent name,
    Session ID and status (`Ctrl+U` clears); `↑↓` selects a task; `→`/`Tab`
    focuses the right conversation pane; `Enter` focuses the right-column
    composer for that child; `Ctrl+E` closes the sidebar on the selected child
    Session (`Esc` returns to Tasks); `Alt+X` interrupts the selected
    child’s active Turn or compaction. In list/detail, `Ctrl+G` jumps to the
    origin dispatch, `Ctrl+Y` copies task text and `Ctrl+I` opens its Inbox.
  - **Right pane (Detail & Composer focus):** for any live or retained child
    Session, selecting it activates that child directly in the foreground
    `Ctrl+E` conversation engine (the exact same `Working`/`Worked` transcript
    renderer, collapsible groups, live thinking spinners, indented tool cards,
    Markdown, scrollbar, `Jump to latest message · End`, inline tool approvals,
    per-Session draft preservation, full `/` slash commands, `@` file browser,
    `/usage`, `/diff`, `/tree`, `/inbox`, `F8`, and bottom picker sheets docked
    in the right column; sub-views return to Tasks on `Esc`). A compact 4-row
    pinned header above the transcript shows: Row 1 member/task title,
    `#short_id`, status, and focus badge (`· scrolling` / `· messaging`); Row 2
    `Agent (Role) · Model (reasoning) · dispatch source` (plus non-default
    `mem`/`unloaded`); Row 3 Host-backed session token totals for the selected
    Session (missing facts are never shown as zero) and inline clickable
    `⚠ … · ctrl+i` inbox badge when queued messages exist; Row 4 a
    focus-colored divider rule below metadata (highlighted in both `Detail` and
    `Composer` focus). Scroll with `↑↓`/`j`/`k`/`PgUp`/`PgDn`/`Home`/`End`,
    mouse wheel, or the auto-hiding right-edge scrollbar (`┃` thickens to `█`
    while grabbed); click `Working`, `Worked`, tool or thinking rows (or press
    `Ctrl+O`) to toggle folds in place; `←`/`Esc` returns to the task list.
  - **Reclaimed ephemeral fallback:** when a temporary `memory` child Session
    has already been evicted by Host and can no longer be opened live, the right
    pane falls back cleanly to a read-only `EvictedPreviewState` card preview
    (hiding the composer) so its captured output and result remain readable and
    copyable (`Ctrl+Y`).
- The parent's later dealings with the child are part of the card, not rows of
  their own: sends, `inspect`, `update` and `control` calls aimed at it and
  the parent's `wait` calls in the same Turn. The facts line counts them:
  `2 later sends · 1 inspection · parent waited 27s`. A failed call keeps its
  own row, so its error stays visible.
- An `agent inspect(team)` receipt shows `used/limit slots used` when Host
  reports that snapshot. The expanded result is unchanged, and the Tasks
  workspace does not count cards or poll for this number.
- Result is the delivered answer, or while running the latest response (or
  thinking, with Ctrl+T on); a failure leads with its reason.
- Only the opened card's footer leads into the child Session. Ctrl+B lists all
  delegations of the conversation.

## Colour tokens

Defined in `ui/theme.rs` for dark and light; both palettes define every token.

| Token | Role |
|---|---|
| `text` | Body text |
| `dim` | Secondary text, thinking, info notices, card section labels |
| `meta` | Facts, timestamps, Turn ends, `⊘`, divider labels |
| `faint` | Key hints, counts like `+N`, divider rules |
| `accent` | User rail, `●`, spinner, pointer and selected item |
| `success` | `✓`, added lines |
| `failure` | `✗`, failure facts and reasons, error notices, removed lines, failure rail |
| `warning` | Usage notices, risk labels, an Agent waiting for input |
| `border` | Sheet rules |
| `composer_bg` | Editor and user-message surface |
| `card_bg` | Expanded card surface (success uses the same surface) |
| `card_failure_bg` | Failed expanded card surface |
| `thinking_rail`, `notice_rail`, `status_rail`, `card_rail` | One neutral grey |
| `heading` | Primary Markdown heading and card headings (blue) |
| `inline_code` | Inline Markdown code (Mocha mauve in dark mode; accent blue in light mode) |
| `code_block` | Code block text (muted) |
| `selection_bg`, `selection_fg` | Mouse selection and selected list rows across sheets and sidebars, including identifiers and secondary labels |

- No new rail colours. A new state is a glyph.
- `NO_COLOR` must leave every state readable through glyphs and words.
- The theme follows `COLORFGBG` when `tui.json` does not set one.

## Glyphs

| Glyph | Meaning | Where |
|---|---|---|
| `▎` | Rail | User messages, editor, expanded cards, open thinking and summaries |
| `⠐ ⠰ ⠴ ⠶ ⠦ ⠆ ⠂ ⠒` | Compact 2×2 Braille fill-and-drain (80 ms) | Live thinking and running tool steps in transcript |
| `●` `✓` `✗` `⊘` | Running · done · failed · denied or cancelled | Step rows, Agent cards, Tasks sidebar |
| `○` | No longer observable | Agent cards |
| `∴` | Thinking | Folded thinking row, a group's newest step; fills `⠐ ⠰ ⠴ ⠶ ⠦ ⠆ ⠂ ⠒` while live |
| `›` | Note | A group's or an Agent card's newest step when it is text |
| `▸` `▾` | Folded · open group; footer identity | Turn groups, footer start |
| `│` | Live output or quote | Under a running step, failure message |
| `─` | Divider | Compaction and summary rows, sheet rules |
| `→` | Pointer | Selected sheet row |
| `✓` (pointer column) | Current item | Model and reasoning lists |
| `↗` | Steering | User message meta row |
| `↰` | Back to originating view | Activity line in a full conversation |
| `…` | Cut text or more lines | Anywhere text is truncated |
| `⠋` … | Spinner | Activity line only |

## Sheets and views

### Bottom sheet and semi-popup template

```
─ Title ────────────────────────────────────────────── 1 of 18 ─
  / type to filter…                          [All]  Agent  User
  enter select                                        esc close
  ─────────────────────────────────────────────────────────────

▎ ✓ primary label                     ● paused   Agent      now ┃
    other label                       ○ idle     Agent       1m │

  ─────────────────────────────────────────────────────────────
  preview metadata / details (no duplication of row columns)
─────────────────────────────────────────────────────────────────
```

- Shared by every bottom sheet (`Agents`, `Inbox`, `Workspace`,
  `Models`, `Network`, `Reasoning`, `/tree`, `Approval`, `Confirm`, `F8`,
  `Find`) and by the floating `/` command and `@` file completion semi-popups.
- Sheets inherit the terminal's native background (`Color::Reset`) so every popup
  matches the conversation transcript seamlessly in both dark and light themes
  (and on `NO_COLOR`), reserving background color for the selected row's
  `selection_bg` band.
- `/` and `@` completion popups float directly **above the pinned composer**
  (and below the Activity Line so long-running task status stays visible).
- `@` has its own filter, leaving the draft unchanged while browsing. Both
  `/workspace` and `@` display paths consistently using `~` and left-elision
  (`…/parent/dir`). `/workspace` browses and creates directories strictly
  through Host `workspace_roots` (reporting an explicit error when empty while
  keeping direct path entry). Folders show a trailing `/`; an authorized `../`
  row moves up. Loading and failures stay in the popup. Esc closes without
  changing draft.
- Top rule carries the title on the left and count/progress (`k/n · N items`
  when scrolling) on the right.
- Inbox keeps its normal header, filter, scope tabs and spacing at zero:
  `0 queued`, `[All (0)]`, `Agent (0)`, `User (0)` in the unfiltered All scope.
  Use the existing notes area for the empty message. A filtered list with no
  matches does not imply an empty queue.
- Unified single-row toolbar directly under the top rule combines the left
  `/ filter` prompt (active input or quiet shortcut hint, never causing layout
  shifts) with optional right-aligned clickable `chrome::render_tabs` tabs
  (`Inbox` scope tabs, `Sessions` scope tabs, `/tree` view tabs). Measure the
  toolbar once per sheet layout; painting and hit targets share its cell ranges.
- **Network** (`/network`) targets only the selected model's HTTP provider. Show the
  effective profile and distinguish a runtime override even when it matches
  the configured default. Explain a missing model, loading or missing provider,
  or non-HTTP provider without offering an implicit change to all providers.
  Command arguments for `/model` and `/network` require exact IDs or profile
  names (`direct` / `default` for `/network`); fuzzy filtering lives in the
  pickers.
- Header key-hint row sits directly below the toolbar (or directly below the top
  rule when there is no toolbar) using structured `FooterItem` entries: semantic
  prompts (e.g. destructive confirmation warnings) stay intact without bolding
  prose words as keys, inactive actions are hidden in empty states, and `esc`
  pins cleanly to the right edge (inset by 2 cells) while dropping middle hints
  gracefully when narrow.
- Whenever main content (`body`, `rows`, or `notes`) is present, a quiet inset
  hairline divider (`  ───…`) separates the header control block from the body,
  and 1 blank breathing row sits above and below the main content (auto-collapsing
  on cramped short terminals before shrinking the list below 3 rows). Input-only
  sheets (`Find`, `Rename Session`) omit the divider and extra blank rows so the
  transcript stays visible above.
- Rows use neutral primary text (`text`/`dim`/`faint`) and reserve semantic
  color for compact glyphs/badges (`●`/`○` state dots, `↗ steer` / `⇥ steer` /
  `✓ result` channel badges, `✓` where applicable, `▎` selection rail). Aligned
  structured columns (`ColumnSpec`) adaptively drop low-priority columns on
  narrow terminals so primary text stays legible at 60–80 columns. Selected rows
  paint `selection_bg` (or `REVERSED` on `NO_COLOR`) with high-contrast
  `selection_fg` foreground so text never clashes with the highlight surface.
- Overflowing lists draw a tracked right-edge scrollbar (`┃`/`│`) supporting
  mouse wheel, click-to-jump, and drag, replacing the old `(k/n)` text row.
- Preview/notes sit beneath a quiet inset hairline divider (`  ───…`) and carry
  supplementary metadata only (full path/model/ID/provenance/message body)
  without repeating row columns. Sheets whose items vary in preview length
  (`Inbox`: fixed 3 lines, `Agents`: locked per list) use `Sheet::notes_height` so rapid `↑`/`↓` navigation never bounces the
  sheet height vertically.
- A quiet unadorned bottom rule (`───…`) closes the sheet cleanly above the
  footer without competing with footer text.
- Mouse: single-click highlights a row; double-click confirms; clicking tabs
  switches scope/view; clicking `/ filter` focuses filter mode; clicking or
  dragging the right-edge scrollbar scrubs selection.

### Full-screen views

Help, Diff, Sessions (`Ctrl+R`), Async Tasks (`Ctrl+B`), Error details, Context and Session start
with `← Title`: the arrow says Esc goes back.

- **Two-pane split workspaces (`/sessions`, `/tasks`, `/diff`)** share the
  split-pane layout (side-by-side from 96 columns and 12 body rows, with a
  focus-colored `│` divider and `─` pane rules; smaller views toggle between
  searchable list and detail), live `/ ` filtering (`Ctrl+U` clears),
  `List ↔ Detail` focus (scroll detail with `↑↓`/`jk`/`PgUp`/`PgDn`, `←`/`Esc`
  back to list), and dual-pane mouse
  click/wheel behavior (mouse wheel over the left sidebar scrolls the list
  viewport independently without switching selection). `/diff` reads hunks on
  selection. Compact file rows show `▎ M path +a −r` for measured text, `·` for
  unavailable counts and `?` for failed reads. The heading shows totals only
  when every file in scope has counts. The view supports live refresh (`F5` in list or detail, `r` in detail), and exposes top
  `[Git]  Session` tabs (`Tab` or click): **Git** shows the live Git worktree
  view, and **Session** shows the current Session's retained tool changes grouped
  by actual file (snapshot count `N×` instead of Git status, `All`/`Inside`/`Outside`
  workspace scope tabs via click or `Ctrl+Left/Right`, inside paths relative,
  outside paths left-elided with full absolute path in detail header and copy,
  wrapped rows cached by content, width and theme).
- **Conversation tree (`/tree`, `/fork`, `/duplicate pick`)** renders as a
  **non-fullscreen adaptive bottom sheet** in the composer slot (up to ~60%
  viewport height / 24 rows, leaving the live transcript visible
  above). It uses the sheet border language (`─ Title · Messages a–b ─── k of n ─`,
  toolbar above header key hints, section divider, vertical breathing room, and
  quiet bottom rule), distinguishes `Copied from` from `Tree parent`, pairs a
  unified `/ Filter this page` bar with clickable `Tab` view tabs
  (`[All] User Replies`; copy modes include selectable messages), and renders a real
  in-page DFS tree with branch-only indentation: linear messages stay vertically
  aligned (`│`), forks branch with `├─ ` / `└─ ` / `│  ` (capped at 1/3 viewport
  width with `… ` overflow), cross-page parents use an honest dashed `┆ `
  marker (never fabricating connections), the active path to `●` lights up in
  accent color while inactive branches dim, selected rows paint the full-width
  highlight band + `▎ ` rail with a right-edge tracked scrollbar (`┃`/`│`), and
  a compact bottom detail bar shows `At <anchor> · parent <anchor>` plus the `Enter`
  action hint. First page opens near the current anchor (≤50 messages plus the conversation root)
  with adjacent pages loaded on demand. Failed and cancelled turns retain recorded
  messages. Partial output and failure status are view-only. A user message
  reopens the prefix before it and returns its text as an unsent draft; a saved
  assistant message selects the prefix through that message. Single-click selects and double-click
  confirms. For any Host-confirmed remote binding, replace route selection with
  `/fork to branch · Remote history is fixed`. Hide `g` for a confirmed remote
  source. Read-only prompt restoration only fills an empty editor, including
  after switching Agents when Host rejects route changes. Retire the old tree
  when its Session history is reopened.
- **Single-pane scrollable pages (`F1` Help, `/error`, `/context`, `/session`)**
  share one scrollable page container with right-edge scrollbar thumbs and
  aligned key-value tables (`kv_lines`). Help toggles open/closed with `F1` and
  uses a single `Filter: ` prompt so commands match with or without a leading `/`;
  printable keys such as `q`, `j` and `k` filter Help. Other pages use `q`/`Esc`
  to close and `j`/`k`/`↑`/`↓` to scroll. See [view controls](docs/guide.md#pickers-views--interactions).
  `/session` surfaces
  Host's authoritative `status` (paired with orthogonal `last turn` outcome)
  at the top of Runtime State.
- **Backend results** (`ExtensionView`) show one read-only JSON result. Mark
  truncation at depth 32, 2,000 lines or 128 KiB. Support keyboard and wheel
  scrolling and auto-scroll when a selection drag reaches the viewport edge.
  `Esc`/`q` closes the page; pending operations may still complete on Host.
- **Local PTY panels** render the program's terminal cells below TUI-owned
  chrome. A `workspace` fills the screen; a centered `modal` defaults to 75%
  width (capped at 120 columns when `width_percent` is unset; explicit values
  scale strictly) and 70% height. Workspace panels keep the `[Panel] <title> ·
  <slash_cmd>` top bar and clickable `[Agent F6]` target. Modal panels draw a
  rounded border (`╭`/`╮`/`╰`/`╯`) with transparent `Color::Reset` interior,
  symmetric inner padding (`pad_x = 2` for inner width `>= 36`, `1` for `>= 16`,
  else `0`; `pad_y = 1` for inner height `>= 10`, else `0`), an outer isolation
  halo (up to 2 cols left/right, 1 row top/bottom clamped to the viewport) with
  background scrim (`DIM`, faint foreground when colored, `Color::Reset`
  background) outside the halo, and wide-character boundary cleanup so CJK
  glyphs never corrupt the border. Modal title bars inset 2 columns from each
  corner, omit `[Panel]`, show `<title>` (appending `· <slash_cmd>` in `dim`
  when room allows), and show the clickable `× F6` close target; status banners
  render on the bottom row of the inner border aligned with the viewport.
  Initial PTY dimensions are precomputed from the last rendered frame area.
  Leaving hides a workspace and stops a modal; clicking outside the modal
  border dismisses it, and exit code `0` on a focused modal closes it
  automatically. Non-zero or unknown exits, failures and workspace exits stay
  visible with `r` to restart.
  Each launch requires the embedded Host's live `ToolEnvironmentExclusions`.
  When the queue is full or closed, warn that key, paste, mouse button or wheel
  input was not sent. Keep the warning in the title bar without echoing input or
  moving the viewport, approval reminder or return target. Never replay input.
  Pointer motion and drag events may be dropped silently under backpressure.
  Plain `F6` opens the switcher or returns to the Agent. Ignore repeats and
  require a 180 ms quiet gap between presses. Panel input cannot answer an
  approval; on return, clear stale click targets, rearm the 250 ms guard and
  require a fresh key press.
- **Remote** shows a newly generated access key on entry, but masks a configured
  key and labels it fixed. `/remote` and `tui.json` `remote.listen` require
  explicit `ws://` or `wss://` schemes. Both can be revealed or copied explicitly; only
  generated keys offer in-place rotation. A configured key variable is excluded
  from plugin environments before the first Host preparation. Report missing
  or blank values when starting `/remote`.

### Confirmations

Destructive or irreversible actions (closing any open Session from `/session`
or `/close`, Session or Agent deletion, resend, forget) open a confirmation sheet
that names the exact target. Only `y` (case-insensitive, without Ctrl/Alt)
confirms; Enter, `n` and Esc cancel.
Inbox removal shows the queued message being removed. Changing selection or
losing that target cancels confirmation. F8 previews the actual resend text
and target; cancelling an edited resend returns to the edit. Tool approval
uses its own prompt: after the 250 ms guard, only unmodified Enter activates
the selected row; `y` allows and `n` denies. Esc denies immediately.
An `apply_patch` approval lists every operation and path supplied by Host. Paths
wrap without clipping. Use `←` / `→` to review additional pages; the Allow once
and Deny rows stay available.

## Interaction rules

- **Predictable input.** Editing shortcuts must not become approval or
  interruption shortcuts when focus changes. In split views, scrolling the
  list or its scrollbar browses the viewport; explicit selection changes the
  target. Keep the active selection visible when navigating by keyboard.
- **Case-insensitive shortcuts.** All `Ctrl`/`Alt` combos and single-key view,
  sheet, and confirmation shortcuts match ASCII letters case-insensitively so
  Caps Lock never breaks navigation, while free-text and filter typing stays
  case-preserving and single-key shortcuts ignore `Ctrl`/`Alt` combinations.
  `F4` toggles the dark/light theme from any surface.
- **Unified Session lifecycle.** Main Sessions and delegated child Sessions share
  Host's authoritative `SessionStatus` (`idle`, `running`, `waiting_input`,
  `paused`, `compacting`, `blocked`, `closing`, `closed`) plus orthogonal
  `last_outcome` (`completed`, `failed`, `cancelled`). Open retained members
  report `○ idle` (or `✗ idle · failed` / `⊘ idle · cancelled`) and remain
  sendable; only explicit close (`⊘ closed`) or memory LRU eviction (`○ released`)
  is terminal. `Ctrl+B` aggregates by unique Child Session and stays live across
  follow-up messages.

- **Esc** closes the innermost popup or view, clears selection, returns to the
  originating workspace or conversation, or clears an idle draft (`Ctrl+Z`
  restores it). An active tool approval retains its own Esc action.
- **Alt+X** interrupts the active or inspected session’s Turn or compaction
  while keeping the queue. `/stop` performs the same action. Local PTY panels
  retain their existing input routing priority.
- **Enter** in the editor steers (blank Enter never auto-resumes a paused Session;
  use `/continue`); **Alt+Enter** and **Ctrl+Enter** send `FollowUp`.
  Only a fresh key press may submit or run a command. Holding Enter after a
  prompt restore leaves the draft untouched; navigation keys still repeat.
  Use `//` to send a literal leading slash, including built-in command names.
- The palette lists commands from enabled, ready packages in `host.extensions`.
  Host owns `backend` in the [shared `extensions.json`](docs/guide.md#local-pty-panels).
  Add eligible `/<ext>:ui:<panel_id>` entries from `ui.tui.panels` after
  `enabled`, `depends_on` and backend readiness checks. A UI-only package
  such as `agy-quota` needs no Host registration. Fuzzy Enter
  completes the name; a second Enter runs it. Reserve both syntaxes and
  malformed qualified names even during discovery or on failure.
  There is no standalone `/ext` command. If the command
  cannot run, keep the draft and explain why. Repeated Enter and follow-up
  shortcuts must never send it as a prompt. In `F8`, return a reserved edit
  to the editor with a `//` escape hint. An unchanged literal can still be
  retried with explicit confirmation.
- **Click** toggles what it hits: a step row or card, a thinking row, a group
  row, a failure. It folds in place: the row clicked stays where it is.
  Dragging always selects instead of toggling.
- **Ctrl+Left click** opens a conversation link with the system default handler.
  Only a click on the same link at press and release opens it; dragging does not.
  No preview, confirmation dialog or separate link list is shown.
- **Ctrl+↑/↓** in the conversation navigates the previous/next real user
  message in loaded history, excluding delegated tasks, Agent and Automation messages.
  Navigation keeps the draft intact; moving past the last user message resumes
  following. Sidebar lists and local PTY panels retain their own key handling.
- **Reading position.** Manually opening live Working pins the view. End or
  the Jump label resumes following. The entire Jump row shields underlying
  content from clicks and selection. Find opens the containing folds and
  reveals the current match, including across display-line wraps.
- **Ctrl+O** cycles Collapsed → All expanded → Work groups only → Collapsed,
  resetting individual group overrides each time. Ctrl+T hides or shows thinking.
- Commands with fixed choices open their choices when run without an argument;
  invalid arguments keep the draft and say what is valid.
- Route transient notices through the [footer](#footer). Keep persistent
  approval controls and scoped query states with their targets.
- Hints appear only when the key works. Do not show a hint for a key that would
  do nothing in the current state.

## Wording

| Use | Not |
|---|---|
| steer, follow-up | next-step message, queue message |
| queued | pending, waiting (for queue entries) |
| Session, Agent, Turn | chat, bot, run |
| delegation, child Session, later send | subtask, sub-agent session, receipt |
| `esc close`, `esc cancel`, `esc back` | `esc to return`, `press esc` |
| `1 tool`, `2 tools`, `N lines`, `N file writes` | `N tool(s)` |
| completed, failed, cancelled | done, error, aborted |

- Lowercase key names in hints (`ctrl+b`, `alt+↑`); capitalised in prose
  documentation (`Ctrl+B`).
- Separators: ` · ` between facts, two spaces between key hints.
- No trailing periods in rows, hints and notices that are fragments.

## Checklist for a visible change

1. **Reuse existing UI primitives first**: Does it fit one of the canonical
   surface families (block shape, `panel::Sheet` / shared `panel::{title_border,hint_line_items}`,
   `views::page::render`, `views::split::layout_panes`) and reuse `ui::chrome`
   helpers (`draw_rule`, `draw_scrollbar`, `render_tabs`, `prompt_line`,
   `draw_filter_header`, `paint_highlight_band`, `section_header`, `key_hints`,
   `kv_lines`, `render_scrollable_lines_selected`) instead of hand-rolling custom chrome? If a new shared pattern is needed, promote it
   into `ui::chrome` or `ui::panel` so all peer views stay identical.
2. Does it sit on the grid: glyphs and rails in column 0, text in column 2,
   and a group's steps one level in?
3. Does it keep the [vertical rhythm](#vertical-rhythm), including one blank row
   before each Turn end and between activity and the editor?
4. Does it add colour? Use a glyph instead, unless it marks the user or a
   failure.
5. Is every hint actionable now, with sidebar navigation beside the title?
6. Does it read correctly at 60 columns, with CJK text and with `NO_COLOR`?
   Are identifiers legible on the selected background in both themes, and do
   zero and nonzero counts keep the same structure?
7. Is the reading position preserved when it appears, changes or folds?
8. Are selection and copy limited to content (glyphs, rails and hints are
   chrome)?
9. Update snapshots, F1 help, [docs/guide.md](docs/guide.md), [README.md](README.md) and
   [CHANGELOG.md](CHANGELOG.md); update this document if a rule changed.
