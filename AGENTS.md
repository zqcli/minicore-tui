# AGENTS.md

> - **Purpose**: AI agent entry point and progressive-disclosure navigation map for `minicore-tui`.
> - **Baseline**: `0.26.11` · **Updated**: `2026-12-22`
> - **Update when**: Repository layout, verification commands, doc routes, or non-negotiable rules change. Current package version and pinned Host revision live in `Cargo.toml`.

`minicore-tui` is a Rust 2024 fullscreen terminal frontend (ratatui + crossterm)
embedding `minicore-host` in-process via `HostClient::in_process`. Host owns
execution, Agents, Sessions, tools, credentials, persistence and workspace
operations; TUI owns terminal interaction and presentation. Current package
version and pinned Host/Extension revisions live in `Cargo.toml`. Host owns
compact text handoffs and the built-in `find_history` tool. See `Switch Agent`
in [SPEC.md](SPEC.md) for coverage and capacity wording.
Keep `SessionOrigin` separate from message provenance. Check `is_user()` for
`--continue` and Inbox mutations; Automation shares the User input channel.
See the [guide](docs/guide.md#cli-options--startup) for manual v3 Session migration.

## Commands

- Build: `cargo build --release --locked --no-default-features` (pure TUI); use `--no-default-features --features ext-agy` for AGY (default). Combine declared `Cargo.toml` features with commas (`--features ext-a,ext-b` is illustrative).
- Format: `cargo fmt --all -- --check`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Test: `cargo test --locked --all-targets`
- Docs: `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps`
- Snapshots: `UPDATE_SNAPSHOTS=1 cargo test --locked --lib ui::snapshots`
- Perf: `cargo test --locked --lib perf_tests -- --ignored --nocapture`

## Repository Map

| Path | Responsibility |
|---|---|
| `src/main.rs`, `src/main/`, `src/host.rs`, `src/host/`, `src/fault.rs` | Startup & CLI session selection, terminal loop, frame pacing, embedded Host wiring, `Scope::Client` diagnostics, unified `Fault`/`CallError` formatting, shutdown |
| `src/config/` (`mod.rs`, `settings.rs`, `extensions.rs`), `src/cli.rs` | Shared config paths, local `tui.json` preferences, `extensions.json` catalog, CLI flags |
| `src/app/` (`mod.rs`, `commands.rs`, `state.rs`, `msg.rs`, `filter_list.rs`, `overlay/`, `actions/`, `agent_cards/`, `control/`, `composer/`, `keys/`, `mouse/`, `tasks/`, `tree/`, `diff/`, `inbox/`, `live/`, `workspace/`, `src/app/session.rs`) | Domain `App` reducer, slash commands, `SidebarShell` for Sessions and Tasks, shared `FilterList`, async Host operations, session projection, input & overlays |
| `src/delegated.rs`, `src/app/control/output.rs`, `src/ui/delegated.rs` | Delegation result provenance and summaries, shared `OutputChannel` for Sessions and Agent cards, result rendering |
| `src/history.rs`, `src/transcript/` (`mod.rs`, `group.rs`, `insert.rs`, `tokens.rs`, `history/`, `tool_call/`, `layout.rs`, `block.rs`, `agent_card.rs`, `web_search.rs`) | Native paged history/export, positioned blocks, tools, grouping & layout cache |
| `src/app/state.rs`, `src/app/actions/extension.rs`, `src/app/overlay/mod.rs`, `src/app/keys/overlay/views.rs`, `src/ui/views/extension_view.rs` | Host package discovery, scoped command dispatch, read-only JSON results and scrolling |
| `src/app/mouse/drag.rs`, `src/app/mouse/selection.rs` | Pointer capture, selection and edge scrolling in views and transcripts |
| `src/config/extensions.rs`, `src/app/panels.rs`, `src/app/keys/panels.rs`, `src/app/mouse/mod.rs` | Local `extensions.json`, dependency checks, panel supervision, focus and input |
| `src/pty/`, `src/ui/views/pty_panel.rs` | PTY lifecycle, VT snapshots and pure workspace/modal rendering |
| `src/usage/`, `src/app/usage/targets.rs`, `src/app/usage/cache.rs`, `src/app/usage/query.rs`, `src/ui/views/usage/view.rs` | Local Host `usage_query` projections, Session target selection, summary and snapshot lifetimes, and `/usage` layout |
| `src/ui/` (`panel/`, `sheets/`, `status/`, `blocks/` (`CardFrame`), `markdown/`, `transcript/`, `views/{sessions,tasks,usage}/`, `chrome.rs`, `theme.rs`) | Rendering, shared `CardFrame`, theme, sheets, full-screen & sidebar views, Markdown (pure — no I/O) |
| `src/app/mermaid.rs`, `src/ui/views/mermaid.rs`, `src/ui/chrome.rs` | Mermaid navigation and rendering; shared `chrome` helpers (`spans_width`, `layout_hint_bar`, `elide_path_left`, `push_kv_row`, `LaidOutLines`) |
| `src/terminal.rs`, `src/terminal/` | Terminal lifecycle, platform input decoding and frame batching |
| `src/testing.rs`, `src/testing/`, `src/app/tests/`, `tests/` | Real in-process Host reducer tests, snapshots & production integration |

## Documentation (Read On Demand)

| When working on... | Read |
|---|---|
| Engineering, UI/feedback, simplification, verification & Git rules (read before non-trivial work) | [docs/rules.md](docs/rules.md) |
| Quick start, build commands & human overview | [README.md](README.md) |
| Any visible UI, layout, grid, theme, sheet, view or wording change | [SPEC.md](SPEC.md) |
| Project module overview, state sync, Host RPCs, history & shutdown contracts | [docs/architecture.md](docs/architecture.md) ([Module overview](docs/architecture.md#module-overview)) |
| CLI options, `tui.json`, `host.json`, `extensions.json`, shortcuts, commands & terminal setup | [docs/guide.md](docs/guide.md) |
| Verification commands, snapshots, Visual QA, Windows compat, CI & paired release | [docs/development.md](docs/development.md) |
| Planned TUI features and verified frontend bugs | [docs/requirements.md](docs/requirements.md) |
| Host error codes (`1xxx–4xxx`), `CallError` & `diagnostic_id` reference | [`../minicore-host/docs/error-codes.md`](../minicore-host/docs/error-codes.md) |
| Release history | [CHANGELOG.md](CHANGELOG.md) |
| Historical reviews and proposals (not current contracts) | [UI review](docs/ui-review.md), [Harness architecture](docs/harness-architecture.md) |

## Cross-Repo Navigation

MiniCore repositories under the same parent directory:
- **Extensions (`../minicore-extension`)**: optional AGY backend and standalone quota executable.
- **Backend (`../minicore-host`)**: execution, protocol, storage, compaction, tools, `usage.query` → `../minicore-host/AGENTS.md` (requirements: `../minicore-host/docs/requirements.md`, error codes: `../minicore-host/docs/error-codes.md`).
- **Terminal Frontend (`../minicore-tui`)**: this repository.
- **Web Frontend (`../minicore-web`)**: browser client connecting over WSS/WS → `../minicore-web/AGENTS.md`.

Backend defects belong in `minicore-host`; never imitate Host state or work
around Host bugs in TUI. For cross-repo changes, land and verify `minicore-host`
first, then pin the pushed commit SHA in `Cargo.toml` (see [docs/development.md](docs/development.md)).

## Hard Red Lines (Full Rules: [docs/rules.md](docs/rules.md))

- Follow [docs/rules.md](docs/rules.md) for all engineering, benchmarking, UI unification, [simplification & performance](docs/rules.md#simplification-and-performance-rules), and verification rules.
- Stable Rust only; `unsafe` is forbidden. Always use `--locked` and never commit local `[patch]` path overrides.
- `ui::draw` performs zero Host calls or filesystem I/O; idle views have no periodic timer.
- Never automatically resend user input; pending/unknown sends stay in `F8` with explicit duplicate confirmation and a fresh Message ID.
- Never put credentials in code, logs, diagnostics, fixtures, tests, or examples (use `"$ENV_VAR"`).
- Do not commit, push, or tag unless explicitly requested (`type(scope): summary`, stage explicit paths), and refresh `Baseline` and `Updated` headers on any edited doc.
