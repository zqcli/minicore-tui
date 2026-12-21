# minicore-tui

> - **Purpose**: Human landing page, quickstart, and top-level documentation index for `minicore-tui`.
> - **Baseline**: `0.26.8` · **Updated**: `2026-12-21`
> - **Update when**: Installation/run commands, headline capabilities, or top-level doc links change. Keep keybindings and config details in `docs/guide.md`.

`minicore-tui` is a fullscreen terminal frontend for
[minicore-host](https://github.com/zqcli/minicore-host). It embeds Host in the
same executable and calls its typed Rust client through `HostClient::in_process`.
Host owns Agents, Sessions, execution, tools, credentials, history and
persistence; the TUI owns terminal interaction and presentation.

Use `/agents` to preview switching the current Session to another Agent or
start a separate Session. Use `--session <ID>` or `--continue` to open an
existing Session at startup.

Run `/remote` inside the TUI to expose the embedded Host over
WSS or authenticated local WS for `minicore-web`. Each start generates a fresh
access key unless you set [`remote.access_key` in `tui.json`](docs/guide.md).

## Quick start

This branch requires the matching Host `0.26.8` Session API, including for
pure TUI builds. Until the [paired release](docs/development.md#paired-release-with-minicore-host),
the tracked pins (Host `0.26.4`, Extension `0.26.3`) cannot build this checkout.
Use the paired working trees for development. For AGY, use `/new` for a fresh
conversation or `/fork` to branch.

Use current stable Rust and a terminal supporting alternate screen, raw mode,
bracketed paste and mouse reporting.

```bash
# Pure TUI
cargo build --release --locked --no-default-features
# Or include the AGY backend (default)
cargo build --release --locked --no-default-features --features ext-agy
target/release/minicore-tui --config-dir ./config --workspace ./project
```

Choose extensions from `[features]` in [Cargo.toml](Cargo.toml). Currently only
`ext-agy` is available. To compile multiple extensions, list their feature names
with commas (replace the placeholders in `cargo build --release --locked
--no-default-features --features ext-a,ext-b`). `Cargo.lock` pins dependencies.

On first run in a fresh configuration directory, the TUI writes starter files
(`host.json`, `roles/`, `agents/`, `prompts/`, `tui.json`, `commands/`) and exits with code `1` so
you can configure your provider `baseurl`, `api` (`chat_completions` or
`responses`), `"$ENV_VAR"` `api_key` reference and `models`. Invalid arguments
or configuration fail before fullscreen with exit code `2`.

## Highlights

- **Clean rail-grid terminal UI & unified sheets**: unified 2-column grid,
  symmetric margins, unified `ui::panel::Sheet` bottom sheets and floating
  `/` / `@` completion popups (with aligned columns, clickable scope tabs,
  tracked scrollbars and fixed preview heights), incremental Markdown streaming
  with chrome-free code-block rails, foldable `Working`/`Worked` groups,
  anchored scrolling, Find that reveals folded matches, a summary after every
  Turn and dark/light Catppuccin themes.
- **Unified sidebar & full-screen workspaces**: searchable `Ctrl+R` Sessions and
  `Ctrl+B` Async Tasks sidebars (`28..=36` cols, compact 2-line cards) sharing
  the full `Ctrl+E` foreground conversation engine (with read-only card preview
  fallback for reclaimed `memory` subagents and seamless `Ctrl+R ↔ Ctrl+B`
  switching), `/diff` live Git & Session diff split view, `/usage` telemetry &
  activity heatmap dashboard (`Session` tab with `Main` / subagent / `All (+N)`
  switcher + Host-backed `Overall` tab), `/remote` listener control, `/context`,
  `/session` and categorized `F1` Help.
- **Host extensions**: discover `/<ext>:<cmd>` in the [command palette](docs/guide.md#slash-commands),
  run Host or Session commands and inspect bounded JSON results. Use `//` for a literal leading slash.
- **Local panels (Unix)**: configure [`extensions.json` and `depends_on`](docs/guide.md#local-pty-panels),
  then use `F6` or `/<ext>:ui:<panel_id>` to open a workspace or modal. `F6` returns
  to the Agent. `/usage` shows only local Session and historical statistics;
  an optional `/agy-quota:ui:quota` modal runs a separately installed quota program.
- **Safe native operations**: `Enter` steer vs `Alt+Enter`/`Ctrl+Enter`
  follow-up, `/pause` & `/continue` (cascading to delegated subagents),
  `F8` local queue for uncertain sends (edit, copy, confirm resend or forget;
  no automatic retries), `@` Host file picker,
  `/cmd` prompt templates, reviewable multi-file patch approvals and graceful
  Host shutdown.

## Documentation

| Document | Purpose |
|---|---|
| [docs/rules.md](docs/rules.md) | Authoritative engineering, UI unification, simplification, verification & Git rules |
| [docs/guide.md](docs/guide.md) | CLI flags, `tui.json`, `host.json` & `extensions.json` config, shortcuts, commands & macOS terminal setup |
| [SPEC.md](SPEC.md) | Normative UI/UX visual, layout, color, glyph & interaction specification |
| [docs/architecture.md](docs/architecture.md) | Module boundaries, state projection, history, recovery & behavior contracts |
| [docs/development.md](docs/development.md) | Verification commands, snapshots, Visual QA, CI & paired release workflow |
| [docs/requirements.md](docs/requirements.md) | Active TUI feature roadmap & bug tracker |
| [docs/ui-review.md](docs/ui-review.md) | Interaction review, simplification decisions and verification results |
| [`../minicore-host/docs/error-codes.md`](../minicore-host/docs/error-codes.md) | Canonical `1xxx–4xxx` Host error code registry, `CallError` & `diagnostic_id` reference |
| [CHANGELOG.md](CHANGELOG.md) | Versioned release history |

## Local checks

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
```

Tests require no live provider or credentials. See
[docs/development.md](docs/development.md) for snapshot updates, visual QA and
packaging details.
