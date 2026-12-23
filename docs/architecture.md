# Architecture

> - **Purpose**: Project module overview, embedded Host integration, state synchronization, identity/revision rules, history pagination, and shutdown contracts.
> - **Baseline**: `0.26.12` · **Updated**: `2026-12-23`
> - **Update when**: Adding/reorganizing major modules, changing Host RPC/state-sync/history/shutdown contracts, or altering ownership boundaries. Keep visual layout rules in `SPEC.md`.

The executable owns one persistent MiniCore Host and one terminal application.
The TUI has five direct Host dependencies (`minicore-host`,
`minicore-host-core`, `minicore-host-protocol`, `minicore-host-runtime`, plus
dev `minicore-host-provider`). Process extensions are built separately and
communicate with Host through its versioned extension protocol.
The frontend calls
`HostClient::in_process` and the typed `SessionClient` APIs. There is no
frontend protocol model, child Agent, transport adapter, Webpage service or
remote view layer.

## Table of Contents

- [Module overview](#module-overview)
- [Startup and lifetime](#startup-and-lifetime)
- [State and identity](#state-and-identity)
- [Observations and recovery](#observations-and-recovery)
- [History, views and memory](#history-views-and-memory)
- [Conversation branch views](#conversation-branch-views)
- [Native meaning in the UI](#native-meaning-in-the-ui)
- [Verification](#verification)

## Module overview

High-level map of `src/` and `tests/` grouped by responsibility:

| Module / Path | Responsibility |
|---|---|
| `src/main.rs`, `src/main/` (`startup.rs`, `tests.rs`), `src/lib.rs`, `src/cli.rs` | Binary startup, session selection, terminal event loop, frame scheduling, CLI flags, graceful shutdown |
| `src/host.rs`, `src/host/` (`diagnostics.rs`, `remote.rs`), `src/fault.rs` | Embedded directory Host startup, production resources, diagnostics lifetime, `Scope::Client` error logging, unified `Fault`/`CallError`/`HistoryError` formatting (codes in [`minicore-host/docs/error-codes.md`](../../minicore-host/docs/error-codes.md)), `/remote` via WSS or authenticated WS |
| `src/config/` (`mod.rs`, `settings.rs`, `extensions.rs`) | Shared config directory resolution, `tui.json` preferences, local `extensions.json` catalog and initial config scaffolding |
| `src/editor.rs`, `src/prompt_history.rs`, `src/wrap.rs`, `src/title.rs` | Multiline editor buffer, accepted-input history, Unicode wrapping cache and terminal title |
| `src/app/mod.rs`, `state.rs`, `msg.rs`, `filter_list.rs`, `ops.rs`, `actions/`, `tasks/` | Domain `App` reducer, message dispatch, shared `FilterList` navigation for pickers and sheets, captured user intents, async Host reads/mutations and subscription pumps feeding the bounded App channel |
| `src/app/resident.rs`, `live/`, `src/app/session.rs`, `control/` (`mod.rs`, `events.rs`, `output.rs`, `records.rs`, `catalog.rs`), `unconfirmed.rs` | Session addresses, local epochs, native snapshot/catalog projection, revisions, tool approvals and `F8` unconfirmed queue |
| `src/app/composer/` (`mod.rs`, `edit.rs`, `motion.rs`, `history.rs`), `draft.rs`, `keys/` (`mod.rs`, `composer.rs`, `completion.rs`, `overlay/`), `mouse/`, `selection.rs`, `scrollbar.rs`, `find.rs` | Key/mouse dispatch, multiline composer, per-Session drafts, text selection, scrollbar dragging and transcript search |
| `src/app/paste.rs`, `src/clipboard.rs` | Explicit native clipboard reads, temporary screenshot PNGs and original-editor delivery |
| `src/app/commands.rs`, `filter_list.rs`, `overlay/` (`mod.rs`, `sidebar.rs`, `sessions.rs`, `tasks.rs`, `task_item.rs`, `pickers.rs`, `panel.rs`), `diff/`, `tree/`, `inbox/`, `workspace/`, `files.rs`, `local_files.rs`, `templates.rs`, `notify.rs` | Slash commands, shared `FilterList`, unified `Sidebar` (`Sessions` / `Tasks`), pickers/sheets, tabbed `/diff` (`Git`/`Session`), demand-paged `/tree` & `/fork`, `/inbox`, `/workspace`, `@` `workspace.list` browser, local preference writes, prompt templates and toasts |
| `src/delegated.rs`, `src/ui/delegated.rs` | Shared result provenance, envelope decoding and summaries for Inbox and history; UI formatting |
| `src/app/agent_cards/` (`mod.rs`, `observer.rs`, `output.rs`, `history.rs`), `src/app/control/output.rs`, `src/transcript/agent_card.rs`, `src/ui/agent_cards.rs` | Native delegation observation, `OutputChannel` shared with the main Session, bounded child previews and original-startup card rendering |
| `src/history.rs`, `src/transcript/` (`mod.rs`, `group.rs`, `insert.rs`, `tokens.rs`, `block.rs`, `layout.rs`, `tool_call/`, `history/`, `web_search.rs`) | Native history pagination/export, positioned blocks, work-run grouping, tool cards, revisions and layout caching |
| `src/usage/` (`mod.rs`, `compute.rs`, `format.rs`), `src/app/usage/` (`mod.rs`, `cache.rs`, `query.rs`, `targets.rs`, `input.rs`, `view.rs`), `src/ui/views/usage/view.rs` | Host ledger queries, Session target selection, scoped snapshots, telemetry projection, copy and layout |
| `src/ui/` (`mod.rs`, `chrome.rs`, `theme.rs`, `rails.rs`, `panel/`, `sheets/`, `status/`) | Pure rendering entry point (zero I/O), shared `chrome` helpers (`spans_width`, `layout_hint_bar`, `elide_path_left`, `push_kv_row`), Catppuccin dark/light palettes, shared `ui::panel::Sheet` engine (bottom sheets, `/tree`, and `/` & `@` popups) |
| `src/ui/` (`transcript/`, `blocks/` (`mod.rs` with `CardFrame`, `user.rs`, `assistant.rs`, `turn_end.rs`, `group.rs`, `search.rs`, `tool/`), `composer.rs`, `markdown/` (`mod.rs`, `blocks.rs`, `inline.rs`, `stream.rs`)) | Transcript viewport, shared `CardFrame` message/tool/delegation cards, 4-row Composer and single-pass Markdown table/stream renderer |
| `src/app/actions/extension.rs`, `src/app/overlay/mod.rs`, `src/app/keys/overlay/views.rs`, `src/ui/views/extension_view.rs` | Scoped extension requests, read-only JSON viewer and key routing |
| `src/app/mouse/drag.rs`, `src/app/mouse/selection.rs` | Pointer capture, selection and edge scrolling across views and transcripts |
| `src/config/extensions.rs`, `src/app/panels.rs`, `src/app/keys/panels.rs`, `src/app/mouse/mod.rs` | Local catalog, dependency gating, panel lifecycle and input ownership |
| `src/pty/`, `src/ui/views/pty_panel.rs` | Shared PTY session, Unix PTY / Windows ConPTY workers, immutable VT snapshots and pure rendering |
| `src/app/mermaid.rs`, `src/ui/views/mermaid.rs` | Diagram preview, source toggle and two-axis navigation |
| `src/ui/views/tree.rs`, `src/ui/views/sidebar_list.rs`, `src/ui/chrome.rs` | `/tree` bottom sheet, shared Sessions/Tasks rows and `chrome::LaidOutLines` for measured scrollable content |
| `src/ui/views/` (`help.rs`, `diff.rs`, `context.rs`, `sessions/mod.rs`, `tasks/mod.rs`, `usage/`, `remote.rs`, `error.rs`, `page.rs`, `split.rs`) | Full-screen views & unified split sidebar views (`/help`, `/diff`, `/context`, `/sessions`, `/tasks`, `/usage`, `/remote`, error & split/page primitives) |
| `src/terminal.rs`, `src/terminal/` (`input.rs`, `windows_frames.rs`) | Raw-mode restoration, platform key/paste decoding and Windows frame batching |
| `src/testing.rs`, `src/testing/`, `src/app/tests/`, `src/ui/snapshots/`, `src/ui/perf_tests.rs`, `tests/` | Real in-process Host reducer tests, golden snapshots, perf benches and production Host integration (`built_in_host.rs`, `local_timezone.rs`) |

Host's native resource builder owns the provider clients and built-in tool
registry. Configuration files name credential sources. The frontend neither
owns a credential cache nor directly edits Host storage or workspace files.
Its file operations are local preferences, prompt templates/history, external
editor drafts, user-requested exports and explicit clipboard screenshots saved
as system-temporary PNGs. Screenshot/file paste inserts paths, not attachments.

The `@` browser calls Host `workspace.list` with `include_files` and the active
`workspace_session` and pages only the selected directory. The Host validates
parent/entry navigation and absolute path lookups. A local operation ID prevents
stale replies from replacing a reopened picker. Selection inserts a text
reference without reading file contents, changing the workspace or sending a
prompt. `/workspace` browses and creates directories strictly through Host
`workspace_roots`; empty roots return an explicit error while direct path entry
remains available.

## Startup and lifetime

Configuration preparation occurs before entering fullscreen.
`minicore_host_core::config::{resolve_config_paths, create_config_directory}`
resolve `--config-dir` and `--data-root` and generate initial Host resources,
including the shared `<config-dir>/extensions.json`.
The TUI adds and reads `tui.json`, then prepares `minicore_host::default_host_builder()`
with remote key exclusions for `Host::open_directory_configured`. Host alone parses
business files and retains the exclusive data-root lease for its lifetime.

Host reconciles file declarations at startup and explicit directory reload.
Stable declaration keys preserve Agent IDs across restart,
renaming and reintroduction. Bootstrap only reads native catalogs. Explicit
`/agent-new` reads the selected Agent's native configuration and copies it into
a dynamic Agent without source metadata, Session overrides or history. There
is no global frontend Agent template or fallback Agent creation.

`/reload` carries an operation ID and expected version, with no candidate or
path. Full and partial application refresh actual catalogs; partial results
remain visible and are never automatically retried. Templates reload locally;
terminal preferences do not participate in Host configuration publication.
Startup, partial reload and shutdown errors include Host's message as well as
its fault identity. Text printed after terminal restoration is sanitized.

Selection uses full Agent and Session identities and actual `last_activity_at`
values. The current directory overrides newly created Sessions, not an opened
Session's workspace. The shared starter records the initialization workspace
for its default Agent. Only `--continue` or `--session` selects an existing
Session at startup. An explicit `--agent-id` must match the Session binding.
Startup model/reasoning overrides are consumed once. Later navigation reads the
selected Session's saved settings.

The native Agent catalog owns Session summaries. The picker keeps its ordered
Session identities and reads the corresponding summaries from that catalog;
resident execution state is separate. Titles use a nonblank explicit title, the
bounded first-user-input preview, or the six-character native Session ID. The
preview is separate from rename data and is maintained by Host through its
existing metadata checkpoints. Old records acquire it during normal history
loading, not a picker-triggered per-Session scan. The ID leads the detail column
so long clipped labels remain distinguishable. Search covers both title and
preview, plus Session IDs. Opening history never promotes a preview into a title.

The main loop owns the terminal guard and external-editor handoff. It restores
the terminal before supervising shutdown. Graceful shutdown waits for the real
Host `Stopped` lifecycle, including owned execution, scope cleanup and saves.
A shutdown fault is reported without dropping the Host's lease or pretending
cleanup succeeded. An explicit Ctrl+C at the shutdown prompt requests force.
Local UI task cancellation cancels only frontend waiters; accepted Host work
remains owned by Host.

## State and identity

A resident view tracks stable `SessionId`, Host identity and incarnation,
local epoch and `binding_revision`. `SessionMembershipChanged` invalidates stale
membership; reads, pending actions and `F8` retries must respect their captured
binding. Navigation never retargets an in-flight request. First input and
post-creation settings use the original Agent and initial revision (zero).
Inbox waits for an authoritative binding before reading an unopened queue;
cache entries, scoped views and confirmations expire on a revision change.
Append-only history is keyed by Host, incarnation and Session, so late pages
can still enrich earlier turns with execution and remote delivery facts.
The dock tracks `TurnFinished` position, Turn ID and delivery together. Ignore
`NotDispatched` and older evidence; at equal position only `Delivered` for the
same Turn can supersede uncertainty.
Reconciliation clears only the pending operation named by the request.

`Overlay::AgentRebind` separates preview from confirmation. The reducer checks
the epoch, Session ID and preview generation, then commits against the Host
preview. A conflict needs a fresh preview; an uncertain outcome requires
`session.reconcile`. Neither path replays the mutation automatically. `F8`
tracks missing Host acceptance only, independently of remote continuity.

Controller revision and runner revision are different dimensions. Controller
facts advance only with their own revision. Runner facts advance only within
the matching Load. A late completion for Turn A can add Turn A's history but
cannot end or replace a newer active Turn B. A late answer result cannot clear a
new interaction's submitted state. Cancellation names the captured Turn ID,
never whatever Turn happens to be active when a future runs.

Native state snapshots own lifecycle, residency, queues, pauses, pending
approvals, compaction and blocking. Mutation receipts trigger reads; they do not
synthesize successful execution, delivery or cancellation. Host uses
single-phase persistence, so the TUI carries no separate history/metadata save
status model; resident compaction completions and terminal failures are derived
from `SessionContextSnapshot.data.compaction` and deduplicated per Session
before emitting one original-target notice with the Host fault. The global state
subscription updates nonresident catalog rows; local resident views also receive
completion, message, interaction and output events. Fresh catalogs are overlaid
with already observed state to avoid downgrading the view with an older read
result. Snapshot identity/revision merging suppresses replay without changing
the reading anchor or treating admission, successful completion, unchanged or
cancellation as failure.

Opening a Session uses the subscription's initial Session state rather than a
second state query. The subscription remains active during history, input and
context reads; its buffered events and already observed Host state merge by
revision when the view is installed. Explicit state refresh and recovery remain
available independently.

Post-bootstrap catalog reads share one coalescing gate. Mutations and Agent
progress request a refresh; requests arriving during a read coalesce into its
successor. Routine Agent/Session refreshes retain the model catalog. Models are
read at bootstrap, after an applied Host reload, on Host resubscription and when
terminal control returns from remote access. These full refreshes use the same
gate, so an in-flight Agent-only read cannot discard a pending model refresh.

`host.extensions` supplies a package snapshot scoped to the Host incarnation
and configuration revision. The palette and `/<ext>:<cmd>` dispatcher share
the enabled, ready packages. Loading and failed catalogs remain distinct.
Prompt submission and edited `F8` retries share input parsing and command
preparation. Qualified input resolves to a backend command, a local panel or
invalid reserved syntax. Fuzzy completion requires another Enter to execute.
`ExtensionCommandScope::Host` omits Session identity; `Session` requires a
loaded Session and pins its revision. `Overlay::ExtensionView` correlates
the panel instance, operation ID, Host incarnation, configuration revision,
extension, command and current context before displaying one read-only JSON
result. Bound formatting before wrapping and caching (depth 32, 2,000 lines,
128 KiB). Keys, wheel and edge selection use `scroll_view`. Closing drops the
local waiter; admitted Host work may finish.

Host manages `backend` processes. `PanelSupervisor` gets executable declarations
only from `ui.tui.panels` in the same [local catalog](guide.md#local-pty-panels).
The TUI reader skips `backend`
contents and `ui.web`, retaining backend presence for `depends_on` checks.
`LocalExtensions::load` validates the graph and records a stable dependency-first
order. Each reconciliation uses this order and the latest Host readiness to
rebuild one runnable-panel index for completion, exact commands, restarts and
running-instance checks. Local disablement takes precedence over Host readiness.
Enabled local UI-only dependencies need no Host entry. Backend dependencies
and IDs absent locally require a ready Host package, transitively. A panel's
own backend is required only with `requires_backend`. An unavailable catalog
cannot authorize backend-dependent launches. `/reload` publishes local panel
state independently of the Host result. Missing files yield an empty catalog;
invalid files fail closed. Reconciliation
stops changed, removed or ineligible panels.

At launch `HostClient::host()` must return the embedded Host. The PTY worker
reads the shared `Host::tool_environment_exclusions()` handle when filtering the
platform allowlist and checks the names again immediately before spawning. If
they changed during setup, the worker rejects the launch and releases the PTY.
The TUI never reloads `host.json` or maintains a separate credential list.
`pty/session.rs` owns the bounded input queue, coalesced immutable snapshots,
startup handshake and reclamation signal. Enqueue and close share the sender
lock. `PtyWriteError::{Full, Closed}` drives the shared feedback badge on both
panel types; only motion and drag may be dropped without notice.
On Windows, `pty/windows.rs` supplies a
filtered environment and uses `minicore_host_core::windows_pty` for the native
console and private Job. A dedicated reader parses VT output through resize and
console close; no pipe operation holds the parser lock. Stop revokes input and
cancels blocked writes. Reclamation requires a completed Job, root exit and
both I/O threads. On Unix, `pty/unix.rs` owns the PTY and process group.
`vt100` disables default features to keep `vte/std` off and bound unterminated
OSC input. Unix launch clears the inherited environment before adding allowed
variables and checks `cwd` in the child before exec to prevent
fallback if it disappears. Stop revokes chunked writes and reaps the process
group before dropping the writer to prevent newline/VEOF injection. `F6`
returns from a workspace without killing it; leaving a modal retires it.
`/remote` suspends launches and waits for active and retiring instances;
timeout, loss of a reclamation signal or a failed workspace-roots query blocks
handoff. `tui.json` `remote.listen` and `/remote` endpoint overrides require
explicit `ws://` or `wss://` schemes. Each startup gets a `next_operation()` generation. The listener and
status watcher both wait on a `watch` channel until the reducer releases local
control, installs that generation and publishes readiness with `send_replace`.
Failed handoff drops the server. `Cancelling` blocks a new start until the old
result is dropped and its key override revoked. Only the active generation can
publish status or stop the listener on failure. Returning to local control
refreshes both catalogs.

Process plugins can start during the first Host preparation. `Hosted::open`
passes the `remote.access_key` environment variable name to the builder's
exclusion list before opening the directory and excludes it from tool
environments on the running Host. `/remote` resolves the value on demand.

Automatic workspace status reads have a separate per-Session gate
and run on opening or switching, workspace changes and Turn completion.
Unrelated scheduling and model controls do not start an idle status read. A
pending result from a different configuration revision is retried after fresh
Session Info. Sessions with no workspace skip automatic status reads.

Agent deletion confirms a captured exact child-Session set. Native scope
validation rejects a changed child set; the frontend does not expand a cascade
in response to that rejection. Close and delete admission are distinct from
completed cleanup and data deletion.

## Observations and recovery

The App channel holds 256 messages. A slow terminal can stall the frontend
subscription reader. Host uses an unbounded queue per subscription, so ordinary
slow consumption can grow that queue but does not cause capacity-based drops
or trigger a resync. On a transport or protocol `ResyncRequired` notification
or a manual Session refresh, the TUI resubscribes and reads fresh state and
history. Replacing the frontend pump leaves the Turn running.

`OutputBuffer` is the native SDK implementation. It tracks source/channel byte
positions, overlap, UTF-8 boundaries, gaps and fixed final positions. Missing
ranges are read with explicit ends. Sessions and Agent cards share per-channel
`OutputChannel` reads keyed by request ID. Stale replies cannot replace a new
read. A `ToolResult` does not discard streamed output or outstanding channel
tails. Once complete content is installed, heavy output buffers are
released and small identities suppress late replay. Tool arguments are accepted
only from complete native invocation/snapshot facts.

Ordinary read failures remain visible and do not replay mutations. A send with
unknown acceptance stays in the F8 owner with its original target and text.
Only explicit user confirmation sends it again, with a new Message ID and a
possible-duplicate warning. Verified acceptance enters local prompt recall;
rejection restores the original draft only when safe, never overwriting newer
input. Message IDs or text alone do not
identify one history occurrence.

## History, views and memory

History is read through native `HistoryReadRequest` and opaque cursors. A
window has a source, fixed upper bound and ascending record positions; backward
pages extend the loaded range without moving its fixed upper bound. While an
older cursor exists, `HistoryWindow.lower_bound` limits baseline and record
projection. Catch-up advances a separate watermark after checking the gap.
Committed response indices retire model and search streams without hiding
overlapping uncommitted output. A terminal Turn ends their live indicators.

`history_position`, `recorded_at`, Turn ID and response index identify canonical
content. They reconcile live output, late results and history rereads without
combining identical text or reused Message IDs. A compaction record is displayed
with its real source/coverage; it does not erase earlier transcript content.
Interrupted partial responses and native terminal records remain distinct.

Each installation batch indexes existing native positions and block identities.
Only matching records are reconciled, and unchanged replays do not reorder
blocks or invalidate layout revisions. The indexes end with the batch, so direct
streamed block updates do not need to maintain a second persistent identity map.

Export reads a separate full forward window and writes pages incrementally.
It is independent of loaded screen history and preserves Host's fixed export
upper bound. Workspace files, status, change records and diff pages also use
typed Session APIs. Fragmented native diff lines preserve their true line
numbers and UTF-8 content.

Turn failures use native `Fault.message` and saved `TurnTerminalData.reason`;
the TUI neither parses provider bodies nor classifies provider failures. The
same message flows into display and export. Collapsed failure quotes wrap only
their visible prefix. Tool-result JSON head previews use bounded serialization
and count pretty-printed lines from the parsed structure without a
second complete formatted body. Native records remain the export source.

Transient notices retain two summaries. One separate last-operation-error text
supports `/error` after dismissal, with the captured Session identity when
available. The error detail overlay is also used when clicking a failed Turn;
it owns only text and scroll geometry. Rendering and copying sanitize terminal
control sequences without changing Host's stored message. There is no second
error history, backend error classifier or automatic replay.

Responses reasoning boundaries are emitted by Host's provider and retained in
native canonical text. Markdown rendering preserves those newlines as hard
breaks. The frontend does not infer boundaries from fragments or headings.

The main view and Tasks use the same transcript layout and visible-row
rendering. Expanded Working groups reuse incremental rendering at their
indented width. `Layout::prepare` skips the block scan when the transcript's
`mutation_epoch` and block count match the prepared layout. One
separator row belongs between visible blocks, except between two adjacent step
rows (folded tools and thinking-only responses), which stack. Zero-row entries
consume no height or separator, but retain canonical identities for late-output
suppression. A Turn's grouping (one group per run between user messages: head summary
row with the newest step, hidden members, open state) is presentation metadata
on the transcript. A separate `preview_revision` invalidates rows that display
the folded preview without changing the expanded head block's `revision`. History
blocks carry their Turn on the record source, so grouping also applies after
reopening and after an older page fills in a Turn. Likewise, `link_delegations` marks later
sends into a child and the result it delivers as drawn inside the Agent card
that started the delegation (matched by child Session and task message), and
copies the result and send count onto that card. Parent events, installed
history and newly attached cards update these links. Child output updates the
preview without invalidating the parent card. The
cache stores body rows independently of separators so changes in neighboring
visibility preserve unchanged bodies. Internal tool/code whitespace remains
content; anchors, hits and selection use the resulting visible geometry.
Anchors are rebased when earlier records are inserted, and folding opens downward. Tool
presentation tails and layout/undo caches retain their existing limits. Local
unconfirmed inputs have a named operation/byte budget, and completed output
buffers are released. The transcript itself retains loaded records: memory can
grow with history explicitly loaded or accumulated during a conversation. It
must not silently discard canonical records or reuse a cursor after evicting a
window. This version does not claim constant memory for arbitrary history size.

The main loop has no idle animation timer. Input, Host messages, an active
animation or a known UI expiry schedules frames; a frame cap coalesces bursts.
Rendering does no Host or filesystem I/O. Clipboard selection omits chrome,
status hints, timestamps and layout rails.

Turn reads project `TurnRecordData` items and partial responses directly in Host
order. `TurnResultOrigin::Retained` applies live Turn state; `TurnResultOrigin::Saved`
appends the recorded terminal. Inbox and transcript history prefer the native
sender and matching `DelegationAssociation` for identity and `outcome`. The
envelope supplies presentation text and a fallback for legacy messages.
Delegated Agent cards stay on the original startup ToolCall. Host supplies the
parent/child identities, first task Message ID, settled outcome, and optional
`terminal_turn_id` identifying the last Turn of that task. History previews use
these endpoints to exclude later tasks in a reused child Session, while keeping
follow-up Turns within the original task. Live previews may use a Turn confirmed
by the child's current delegation and active Turn identity. A missing historical
endpoint never falls back to the child's latest output; the parent's recorded
result and any genuine observed preview remain available. The Host-wide subscription starts before
dispatch so fast children can be observed without opening them. Each card
holds baseline positions until its matching history epoch is ready. A terminal
update can invalidate a pending read even at an unchanged endpoint. Native output
ranges and history supply recent child previews; no child body store or second
execution lifecycle is introduced. A later send links to the original card,
while a later delegation into the same Session has a new task identity. Missing retained history is shown explicitly. Child activity preserves the
parent's draft, focus and reading position.

External history shrinkage, anchor changes, and invalid cursors reopen the
resident Session through the same replacement path as local tree changes. A new
epoch retires its old subscription, reads, cursors and card observers together.
Passive replacement preserves drafts, overlays and pending navigation; late
results carrying the old epoch cannot repopulate the new branch.

## Native meaning in the UI

The composer maps Alt/Ctrl+Enter to native `FollowUp` input. On Unix it also
recognizes Ctrl+Alt+J, crossterm's decoded form of legacy ESC LF. This mapping
follows focused-surface routing; overlays and pending interactions retain their
keys, and paste remains text. Ordinary Enter steers and plain Ctrl+J inserts a
newline. Terminal profiles must preserve modifiers; no timer or decoder tries
to reconstruct a modifier from plain CR/LF.

Local query paste belongs to the focused Find, Sessions or Tasks list, Models,
Network, Agents, Help, Diff list, Files or Workspace filter. Inbox and Tree
accept filter text while filtering. Single-line normalization reuses terminal sanitization, and pasted and
typed text share the same query-change path for matching and selection reset.
Changing a Session filter clears pending deletion. Other editors and native
interaction answers retain their own paste ownership; a hidden conversation
draft is never edited by a query paste. Actual forward deletion uses the
composer's existing complete undo snapshot, including paste chips and selection;
an end-of-draft no-op preserves valid redo.

`Sheet::build_layout` computes the toolbar row, filter width and tab range once.
The renderer uses those cell bounds for both painting and pointer targets.

The model catalog and reasoning choices come directly from Host. A Session
displays its committed settings; an unopened draft shows only explicit launch
choices. An unconfirmed selected Agent keeps `active_agent_source()` as `None`
(unknown) instead of assuming `Native`. Selectable models require a matching,
source-compatible provider. `/model` and `/network` command arguments match
exact IDs or profile names only (`direct` / `default` for `/network`); fuzzy
filtering stays in the pickers. `/network` requires a resolved HTTP provider
and sends its name explicitly.
`active_network` records only a runtime override, including one equal to
`default_network`; the effective profile uses the override when present.
Session updates use expected configuration revisions, and active Turns keep
their already prepared configuration snapshots. Rename completion refreshes the
catalog and reads metadata for the original resident Session, independent of
foreground selection. The existing identity/revision checks install that read;
the update receipt never supplies synthetic metadata or controller state.

The context view displays actual raw-history counts, compaction information and
last-response usage. Last-response tokens are not a current context-window
percentage. A creation/control/reload receipt in progress is not a success
notification.

Pause/resume affect scheduling; Host cascades `PauseReason::ParentPaused` to
delegated descendants when a parent pauses and clears `ParentPaused` on parent
resume while preserving explicit child pauses (TUI projects `paused (parent)`
distinctly in Tasks, dispatch cards and `/sessions`). Load/unload affect
residency; close is a lifecycle transition. Esc cancels its captured Turn with
`keep_inbox: true`. It does not implicitly pause the Session or erase queued
input. Approval allows one call or denies it; native Session policy changes use
`/approval`.

`Sidebar::Sessions` (`Ctrl+R`) and `Sidebar::Tasks` (`Ctrl+B`) share a
`SidebarShell` for filtering, scope, focus and hit areas. `AsyncTaskItem`
populates `Tasks` solely from delegated `AgentCard` entries with native
associations. Catalog rows, in-flight updates and resident Session info merge
known parent and root independently. Stale reads cannot return a confirmed
delegated child to `Sessions`, even if its parent is not resident.
`TasksSidebar`
anchors `root: SessionRef` (protecting it from resident eviction and scoping
the task list) while selecting any live or retained child Session switches
`app.resident.current()` directly to that child so it reuses the full foreground
`Ctrl+E` conversation engine (per-Session drafts, all `/` commands, `@`,
`/usage`, `/diff`, `/tree`, `F8`, and inline approvals). `Ctrl+I` opens the
selected Inbox only from sidebar List or Detail focus. Only
reclaimed ephemeral `memory` children fall back to a read-only
`EvictedPreviewState` card preview.

`/usage` reads Host's `UsageLedger` through `usage.query`. `Main` and individual
subagents use exact `session` queries. `Combined` appears as `All` and uses the
`root_session` aggregate with delegated usage included. A prior tree snapshot
may supply navigation labels during refresh, never current totals. Target
selection follows Session identity across reordering and label changes.

`UsageCache` keeps lightweight token summaries for sidebar reads and full
snapshots for detail and copy. A detail request can upgrade a pending sidebar
read. Closing `/usage` reduces ready resident Session entries to summaries and
removes nonresident entries. Reducer events synchronize targets and schedule
reads. `ui/views/usage/view.rs` renders in a single pass with a fixed 2-column
scrollbar reserve and one `content_w` cache key, using unified `RankingRow`
columns, fixed KPI labels, a fixed 3-cell heatmap stride, and an active-anchored
contiguous `Agent` tab switcher. `ui::draw` only reads telemetry and selection
state; it may update layout caches and hit geometry, but never issues Host
queries or performs file I/O.

## Conversation branch views

`app/tree/` reads a single `SessionClient::tree` page at a time: at most 50
completed Turns / 100 user-and-assistant previews, initially near the selected
anchor. Adjacent pages are requested only at a navigation boundary or by an
explicit page key. The overlay owns its cancellable read and one cached page;
there is no automatic full-history scan. Host supplies chronological offsets,
parent IDs and absolute depth; `app/tree/` reconstructs the real in-page
parent-child DFS tree using branch-only indentation (`│`, `├─`, `└─`), traces
the active path back from `selected`, and marks cross-page parents honestly
with `┆` rather than inventing neighbor connectors. View filter modes (`Tab`:
`All` / `User` / `Replies`) and `/` fuzzy filtering apply only to the loaded
page and update cached visible indices; `ui/views/tree.rs` renders the visible
viewport inside a non-fullscreen adaptive bottom sheet so the live transcript
stays visible above. Direct `/duplicate` reads just the selected anchor, not
the history picker.

AGY prompt restoration reads the original input via `turn_result` because tree
previews can be truncated. The same read handles `SessionTreeUnsupported`
on prompt edits after rebinding. Verify the Turn and Session log independently
of its historical execution Agent, and require the original picker, resident
epoch and binding revision before filling the draft. `ExternalContinuity::Confirmed`
suppresses route selection for any remote target, including a copy's source.
Without confirmation, only AGY reads prompts directly. Host decides whether
route changes are allowed, including after interrupted delivery.

Tree selection and copying use `tree_select` and `fork_session`; the TUI neither
rewrites stored messages nor replays tools. After confirmed selection it opens a
fresh native snapshot under a new resident epoch, dropping the old transcript,
history cursors, subscriptions and read results together. Copies have a new
Session identity: `forked_from` records provenance and `tree_parent` controls
child/sibling placement. Explicit `g` source navigation uses native Session and
Turn identities, not text matching.

## Verification

Pure editor/layout/Markdown/terminal-input tests remain independent of Host.
Reducer integration tests instantiate real Host and SDK objects, with only the
model/resource boundary replaced by an explicit controllable double. Native
state projection tests deliberately reorder native observations to exercise
identity and revision rules. Production resource integration uses both HTTP
provider protocols and checks durable history after reopening. UI snapshots
prove presentation only; they are not execution evidence.

All build/check/test/documentation commands use `--locked`. CI runs the native
platform paths on Linux, macOS and Windows and builds four distribution targets.
See [docs/development.md](development.md) for testing, Visual QA and paired
release rules, and [SPEC.md](../SPEC.md) for visual contracts.
