# AGENTS.md

> - **Purpose**: AI agent entry point and progressive-disclosure navigation map for `minicore-tui`.
> - **Baseline**: `0.15.10` · **Updated**: `2026-12-06`
> - **Update when**: Repository layout, verification commands, doc routes, or non-negotiable rules change. Current package version and pinned Host revision live in `Cargo.toml`.

`minicore-tui` is a Rust 2024 fullscreen terminal frontend (ratatui + crossterm)
embedding `minicore-host` in-process via `HostClient::in_process`. Host owns
execution, Agents, Sessions, tools, credentials, persistence and workspace
operations; TUI owns terminal interaction and presentation. Current package
version and pinned Host revision live in `Cargo.toml`.

## Commands

- Format: `cargo fmt --all -- --check`
- Lint: `cargo clippy --locked --all-targets -- -D warnings`
- Test: `cargo test --locked --all-targets`
- Docs: `RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps`
- Snapshots: `UPDATE_SNAPSHOTS=1 cargo test --locked --lib ui::snapshots`
- Perf: `cargo test --locked --lib perf_tests -- --ignored --nocapture`

## Repository Map

| Path | Responsibility |
|---|---|
| `src/main.rs`, `src/host/`, `src/fault.rs` | Startup, terminal loop, frame pacing, embedded Host wiring, `Scope::Client` diagnostics, unified `Fault`/`CallError` formatting, shutdown |
| `src/config/`, `src/cli.rs` | Shared config paths, local `tui.json` preferences, CLI flags |
| `src/app/` | Reducer, async Host operations, session projection, input & overlays |
| `src/history.rs`, `src/transcript/` | Native paged history/export, positioned blocks, tools & layout cache |
| `src/usage/`, `src/app/usage.rs` | Telemetry projection & native `HostClient::usage_query` snapshots |
| `src/ui/` | Rendering, theme, sheets, full-screen views, Markdown (pure — no I/O) |
| `src/terminal/` | Platform input decoding and frame batching |
| `src/testing.rs`, `src/app/tests/`, `tests/` | Real in-process Host reducer tests, snapshots & production integration |

## Documentation (Read On Demand)

| When working on... | Read |
|---|---|
| Engineering, UI/feedback, simplification, verification & Git rules (read before non-trivial work) | [docs/rules.md](docs/rules.md) |
| Quick start, build commands & human overview | [README.md](README.md) |
| Any visible UI, layout, grid, theme, sheet, view or wording change | [SPEC.md](SPEC.md) |
| Project module overview, state sync, Host RPCs, history & shutdown contracts | [docs/architecture.md](docs/architecture.md) ([Module overview](docs/architecture.md#module-overview)) |
| CLI options, `tui.json`, `host.json`, shortcuts, commands & terminal setup | [docs/guide.md](docs/guide.md) |
| Verification commands, snapshots, Visual QA, Windows compat, CI & paired release | [docs/development.md](docs/development.md) |
| Planned TUI features and verified frontend bugs | [docs/requirements.md](docs/requirements.md) |
| Host error codes (`1xxx–4xxx`), `CallError` & `diagnostic_id` reference | [`../minicore-host/docs/error-codes.md`](../minicore-host/docs/error-codes.md) |
| Release history | [CHANGELOG.md](CHANGELOG.md) |

## Cross-Repo Navigation

MiniCore is organized into three sibling repositories under the same parent directory:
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
