# Development, Testing & Release Guide

> - **Purpose**: Operational playbook for verification commands, snapshots & Visual QA workflow, Windows compatibility notes, CI, and paired Host-TUI release packaging. Engineering rules live in [docs/rules.md](rules.md).
> - **Baseline**: `0.26.2` · **Updated**: `2026-12-19`
> - **Update when**: Verification commands, snapshot/Visual QA procedures, CI pipelines, or release/packaging procedures change.

## Table of Contents

- [Verification commands & test notes](#verification-commands--test-notes)
- [Snapshots, Visual QA & performance checks](#snapshots-visual-qa--performance-checks)
- [Cross-platform & Windows notes](#cross-platform--windows-notes)
- [CI, distribution packages & paired Host releases](#ci-distribution-packages--paired-host-releases)

---

> [!IMPORTANT]
> All engineering, benchmarking, UI unification, [simplification & performance](rules.md#simplification-and-performance-rules), testing, Git, and documentation rules are consolidated in **[docs/rules.md](rules.md)**. This guide covers commands, Visual QA workflow, CI, and release procedures only.

## Verification commands & test notes

The repository selects stable Rust in `rust-toolchain.toml`. Run
`rustup update stable` to pick up a new stable release. Always use `--locked`:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
# Optional local cross-check only; CI uses Windows MSVC.
cargo clippy --locked --all-targets --target x86_64-pc-windows-gnu -- -D warnings
```

### Test notes

- **macOS open-file limit**: Raise `ulimit -n 8192` before running the full test
  suite on macOS to avoid `EMFILE` (`Too many open files`).
- **Test fixtures**: Reducer and integration tests live in `src/testing.rs`,
  `src/testing/`, `src/app/tests/`, and `tests/built_in_host.rs` using real in-process `Host`
  instances; renderer fixtures cover CJK/multiline paste, keyboard, selection,
  scroll, and performance regressions.
- **Focused tests**: `src/app/tests/extensions.rs` covers command scopes and JSON
  results; `src/app/tests/panels.rs` exercises focus, reload and remote handoff.
  Check `src/config/extensions.rs` for catalog validation and `src/pty/` for VT
  and platform shutdown tests. The real panel suite runs on Unix and Windows.
  On Windows run `cargo test --locked --lib pty::windows_tests` and
  `cargo test --locked --lib app::tests::panels` with the system ConPTY API.
  Exercise PowerShell and MSYS2 Bash under a standard user, including resize,
  paste, F6, rapid close/reopen, reload and remote handoff. Check for leaked
  child processes and handles after repeated open/close cycles.
  See `src/app/usage_tests.rs` for Usage state and `tests/local_timezone.rs` for
  timezone behavior.
- **Local cross-repo verification**: When testing against uncommitted local
  `../minicore-host`, pass a temporary external `--config <patch.toml>` mapping
  `[patch."https://github.com/zqcli/minicore-host"]` and restore `Cargo.lock`
  when finished (see [docs/rules.md](rules.md)).

## Snapshots, Visual QA & performance checks

- **Update & review frame snapshots**:
  ```bash
  UPDATE_SNAPSHOTS=1 cargo test --locked --lib ui::snapshots
  git diff tests/snapshots/
  ```
- **Visual QA (required for visible UI/theme/layout changes)**:
  ```bash
  dump_dir=$(mktemp -d) && echo "$dump_dir"
  USAGE_DUMP_DIR="$dump_dir" cargo test --locked --lib dump_usage_frames_for_visual_qa -- --ignored --nocapture
  ```
  Dump true-color Ratatui frames with `dump_usage_frames_for_visual_qa` (or
  equivalent TestBackend buffer dumps), render dark & light PNGs at standard
  (`120×34`) and wide/narrow (`180×42`, `80×28`, `64×28`) viewports, and
  visually inspect alignment, spacing, contrast, wrapping and overflow before
  considering UI work complete. Inspect JSON truncation and further-page hints.
  On Unix, check workspace and modal resizing, clickable return targets, `F6`
  focus changes, pending approvals and exit/restart messages. Confirm Overall
  shows only local history and retains scoped query errors.
- **Performance checks**:
  ```bash
  cargo test --locked --lib perf_tests -- --ignored --nocapture
  MINICORE_TUI_PERF_STATS=1 minicore-tui
  ```
  `src/ui/perf_tests.rs` contains `perf`, `busy_frame`, `grouped_stream` and
  `mermaid_view`. Setting `MINICORE_TUI_PERF_STATS` enables the exit report for
  live frame and layout work. Apply presentation limits before allocating discarded output; measure native
  event/history installation as well as draw-only fixtures.

## Cross-platform & Windows notes

- Keep Windows-only code behind `cfg(windows)` at its call site while compiling
  and testing pure logic everywhere.
- Use `Path`/`join`, standard executable suffix constants and native path
  formatting. Do not introduce platform-specific latency on Unix/macOS.

## CI, distribution packages & paired Host releases

The [CI workflow](../.github/workflows/ci.yml) resolves stable Rust once per
run. Both Windows jobs request `windows-latest`, not a fixed `windows-2025`
image; the release target is `x86_64-pc-windows-msvc`. Linux, macOS and Windows each run strict Clippy and offline, locked
all-target tests. Linux also checks formatting, strict rustdoc and a single
`crossterm` version. The four release packages build with the same Rust version
only after the matrix passes:

| OS runner | Target | Artifact |
|---|---|---|
| `ubuntu-latest` | `x86_64-unknown-linux-gnu` | `.tar.gz` |
| `macos-latest` | `aarch64-apple-darwin` | `.tar.gz` |
| `macos-latest` | `x86_64-apple-darwin` | `.tar.gz` |
| `windows-latest` | `x86_64-pc-windows-msvc` | `.zip` directory |

Each package bundles `bin/minicore-tui` (`.exe` on Windows), `README.md`,
`CHANGELOG.md`, `docs/guide.md`, and `BUILD.txt` recording both the TUI
revision, the Rust compiler version, and the pinned `minicore-host` revision
from `Cargo.lock`.

### Paired release with `minicore-host`

Source targets Host and Extension 0.26.2. Pending authorized publication,
`Cargo.toml` retains the original Git revisions (`baf933f` and `0a32762`)
without `[patch]`. For local integration use an external Cargo configuration
covering both sibling repositories; verify the locked builds again after pinning.

`[features]` in `Cargo.toml` is the only build-time extension selector. Disable
defaults for a pure TUI, then add only the features you want. For multiple
extensions use comma-separated names (`--no-default-features --features ext-a,ext-b`;
only `ext-agy` is currently declared). `Cargo.lock` pins the resolved dependency
graph; keep `--locked` on builds. After pairing and refreshing the lockfile, verify
both builds:

```bash
cargo build --release --locked --no-default-features # pure TUI
cargo build --release --locked --no-default-features --features ext-agy # AGY (default)
```

1. Verify `../minicore-host` first, then `../minicore-extension` against that Host.
   Push each only with explicit authorization.
2. Update `version` and every consolidated `minicore-host*` crate (`minicore-host`,
   `minicore-host-core`, `minicore-host-protocol`, `minicore-host-runtime`, and
   dev `minicore-host-provider`) `rev` + `version` pin in
   `Cargo.toml` to that exact pushed `minicore-host` commit SHA (never commit
   local `[patch]` path overrides in `.cargo/config.toml`).
   Pin `minicore-ext-agy` to its pushed version and revision. Record both full
   40-character SHAs in `Cargo.toml`.
3. Refresh `Cargo.lock` against GitHub. Inspect `git diff Cargo.lock` for the
   five direct Host dependencies and the optional direct `minicore-ext-agy`;
   verify one pushed Host revision and investigate unrelated changes. Update
   `CHANGELOG.md` and version snapshots, run all `--locked` checks and push
   `dev` only with explicit authorization.
4. Tags are never moved; annotated release tags are created only when
   explicitly requested after checks pass on that exact commit.
