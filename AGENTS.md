# AGENTS.md

> - **Purpose**: AI agent entry point and progressive-disclosure navigation map for `minicore-tui`.
> - **Baseline**: `0.24.0` · **Updated**: `2026-12-18`
> - **Update when**: Repository layout, verification commands, doc routes, or non-negotiable rules change. Current package version and pinned Host revision live in `Cargo.toml`.

`minicore-tui` is a Rust 2024 fullscreen terminal frontend (ratatui + crossterm)
embedding `minicore-host` in-process via `HostClient::in_process`. Host owns
execution, Agents, Sessions, tools, credentials, persistence and workspace
operations; TUI owns terminal interaction and presentation. Current package
version and pinned Host revision live in `Cargo.toml`. The source targets the
Host 0.24.0 protocol; the pins still reference Host 0.23.2 (`baf933f`).

## Commands

- Build: `cargo build --release --locked --no-default-features` (pure TUI); append `--features ext-agy` for AGY (default). Keep `extensions.build.toml` in sync manually.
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
| `src/config/`, `src/cli.rs` | Shared config paths, local `tui.json` preferences, CLI flags |
| `src/app/` (`mod.rs`, `state.rs`, `msg.rs`, `filter_list.rs`, `overlay/`, `actions/`, `agent_cards/`, `control/`, `composer/`, `keys/`, `mouse/`, `tasks/`, `tree/`, `diff/`, `inbox/`, `live/`, `workspace/`, `session/`) | Domain `App` reducer, `SidebarShell` for Sessions and Tasks, `TaskSelection`, shared `FilterList`, async Host operations, session projection, input & overlays |
| `src/delegated.rs`, `src/app/control/output.rs`, `src/ui/delegated.rs` | Delegation result provenance and summaries, shared `OutputChannel` for Sessions and Agent cards, result rendering |
| `src/history.rs`, `src/transcript/` (`mod.rs`, `group.rs`, `insert.rs`, `tokens.rs`, `history/`, `tool_call/`, `layout.rs`, `block.rs`, `agent_card.rs`, `web_search.rs`) | Native paged history/export, positioned blocks, tools, grouping & layout cache |
| `src/app/state.rs`, `src/app/actions/extension.rs`, `src/app/{overlay,keys/overlay}/extension_view.rs`, `src/ui/views/extension_view.rs` | Host package discovery, scoped command dispatch and bounded JSON results |
| `src/config/extensions.rs`, `src/app/panels.rs`, `src/app/panels/`, `src/app/{keys,mouse}/panels.rs` | Local `extensions.json`, dependency checks, panel supervision, focus and input |
| `src/pty/`, `src/ui/views/pty_panel.rs` | PTY lifecycle, VT snapshots and pure workspace/modal rendering |
| `src/usage/`, `src/app/usage/`, `src/ui/views/usage/` | Session and historical telemetry from local Host `usage_query` snapshots |
| `src/ui/` (`panel/`, `sheets/`, `status/`, `blocks/`, `markdown/`, `transcript/`, `views/{sessions,tasks,usage}/`, `chrome.rs`, `theme.rs`) | Rendering, theme, sheets, full-screen & sidebar views, Markdown (pure — no I/O) |
| `src/app/mermaid.rs`, `src/ui/views/mermaid.rs`, `src/ui/chrome.rs` | Mermaid navigation and rendering; shared `chrome::LaidOutLines` for scrollable content |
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
