# Development, Testing & Release Guide

> - **Purpose**: Team engineering standards, verification commands, real-Host test rules, snapshots & Visual QA workflow, Windows rules, CI, and paired Host-TUI release process.
> - **Baseline**: `0.15.8` · **Updated**: `2026-12-04`
> - **Update when**: Team workflow standards, quality gates, snapshot/Visual QA procedures, CI pipelines, or release/packaging rules change.

## Table of Contents

- [Team engineering & handover standards](#team-engineering--handover-standards)
- [Simplification and performance rules](#simplification-and-performance-rules)
- [Verification commands & testing rules](#verification-commands--testing-rules)
- [Snapshots, Visual QA & performance checks](#snapshots-visual-qa--performance-checks)
- [Cross-platform & Windows rules](#cross-platform--windows-rules)
- [CI, distribution packages & paired Host releases](#ci-distribution-packages--paired-host-releases)

---

## Team engineering & handover standards

All contributors and coding agents follow these working standards so handovers
stay predictable across sessions and repositories:

1. **Design first for non-trivial changes**: Before altering UI architecture,
   interaction models, config schemas or Host integration contracts, present a
   clear design proposal with trade-offs and wait for explicit approval.
2. **Strict repository ownership (fix root causes, never work around)**:
   Backend defects belong in `../minicore-host`. Never fabricate Host state,
   invent fallback defaults or add compatibility shims in TUI. Keep unrelated
   sibling repos (e.g. `../minicore-web`) untouched unless explicitly in scope.
3. **Preserve established ergonomics & reuse UI primitives**: Do not alter
   established muscle-memory dimensions or interaction habits (e.g. 4-row
   minimum Composer height, tool card top/bottom/left/right padding, 2-column
   grid alignment, `Esc`/`Ctrl+O` semantics) unless explicitly requested. For
   any new UI capability, reuse existing primitives (`ui::panel`, `ui::chrome`,
   `ui::views::{page,split}`, `ui::theme`) so peer windows stay visually
   identical; never hand-roll duplicate borders, rules, scrollbars, tabs or
   selection highlights in a feature view — promote shared patterns into
   `ui::chrome` / `ui::panel` instead.
4. **Hard verification, Visual QA & clean builders**: Every code change must
   pass formatting, strict Clippy, full `--locked` tests and strict rustdoc, and
   clean temporary remote `target/` artifacts after verification. Every visible
   UI change must also pass snapshot diff review and true-color dark & light
   Visual QA (screenshots + text) across standard and narrow terminal sizes.
5. **Controlled Git, paired releases & green CI**: Keep finished work in the
   local working tree (and optionally refresh the local binary for live testing)
   until explicitly asked to commit, push or tag. Before pushing, run `git fetch`
   to confirm upstream has no newer commits. Commit subjects use
   `type(scope): summary` (English, lowercase, imperative, no trailing period,
   no co-author trailers); stage explicit paths and never commit build outputs,
   temporary scripts, `.DS_Store` or credentials. For cross-repo changes, land
   and push `minicore-host` first, pin its exact commit SHA in `Cargo.toml`, and
   confirm all CI jobs pass across both repositories.
6. **Progressive-disclosure docs kept in sync**: Keep `AGENTS.md` concise as
   the navigation map, give every doc a `Purpose` / `Baseline` / `Updated` /
   `Update when` header, omit version numbers from filenames, remove obsolete
   docs, and keep [SPEC.md](../SPEC.md), [docs/guide.md](guide.md), `F1` help
   (`src/ui/views/help.rs`), [README.md](../README.md),
   [CHANGELOG.md](../CHANGELOG.md), [docs/requirements.md](requirements.md) and
   [docs/architecture.md](architecture.md) in sync.

## Simplification and performance rules

1. **Skip work before speeding it up.** Do not build hidden UI, redraw for
   unrelated events, or scan state a change cannot affect.
2. **Use one path for one job.** Reuse the existing source of truth and remove
   superseded code, messages, state and redundant tests when replacing a path.
   Keep paths separate when their user-visible semantics differ.
3. **Process changes and visible rows first.** Reuse valid results. Add a cache
   only after a workload shows it is useful, with clear ownership and
   invalidation. Do not introduce a general framework for one view.
4. **Remove redundant guards, not correctness.** Show why a path is duplicate
   or unreachable before deleting it. Preserve protections for real races,
   stale replies, identity changes, incomplete data and supported UX.
5. **Do not hide failures by changing the answer.** Keep loading, success and
   failure distinct. Do not turn a failed lookup into “not configured”, unknown
   into zero, or a partial, stale or differently scoped result into a current
   one. Show the actual error at the affected surface and offer a retry when
   useful. Retain a fallback only when it preserves the requested meaning or
   is presented as an explicit alternative. See [Host authority in SPEC](../SPEC.md#host-authority-and-tui-projections).
6. **Prove the result.** Pin a before/after baseline and run the same normal
   and stress scenarios. Report scenario timings and production, test and
   benchmark line counts separately. Slimming should net-reduce production
   code; explain any exception. Keep one-off A/B fixtures in verification
   artifacts, not in shipped source.

## Verification commands & testing rules

The repository selects stable Rust in `rust-toolchain.toml`. Run
`rustup update stable` to pick up a new stable release. Always use `--locked`:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
cargo clippy --locked --all-targets --target x86_64-pc-windows-gnu -- -D warnings
```

### Testing rules

- **Real Host for execution tests**: Reducer and integration tests instantiate
  real in-process `Host` and native SDK objects (`src/testing.rs`,
  `src/app/tests/`, `tests/built_in_host.rs`). Only resource or model
  boundaries may use explicitly named controllable doubles. No test requires
  live provider access.
- **Deterministic synchronization**: Use gates, barriers and actual events —
  never correctness `sleep`s. `real_bounded` is an outer watchdog only.
- **Renderer fixtures prove rendering only**: Keep CJK/multiline paste,
  keyboard, selection, scroll and performance regression coverage.
- **Portable test code**: Never subtract durations from `Instant::now()` in
  tests (fresh Windows runners can underflow). Use portable paths and LF
  endings.
- **Locked dependency graph**: Do not silently upgrade or replace locked
  dependencies (even if a pinned Host dependency version was later yanked).
  Dependency changes are intentional and followed by full checks.

## Snapshots, Visual QA & performance checks

- **Update & review frame snapshots**:
  ```bash
  UPDATE_SNAPSHOTS=1 cargo test --locked --lib ui::snapshots
  git diff tests/snapshots/
  ```
- **Visual QA (required for visible UI/theme/layout changes)**:
  Dump true-color Ratatui frames with `dump_usage_frames_for_visual_qa` (or
  equivalent TestBackend buffer dumps), render dark & light PNGs at standard
  (`120×34`) and wide/narrow (`180×42`, `80×28`, `64×28`) viewports, and
  visually inspect alignment, spacing, contrast, wrapping and overflow before
  considering UI work complete.
- **Performance checks**:
  ```bash
  cargo test --locked --lib perf_tests -- --ignored --nocapture
  MINICORE_TUI_PERF_STATS=1 minicore-tui
  ```
  Apply presentation limits before allocating discarded output; measure native
  event/history installation as well as draw-only fixtures.

## Cross-platform & Windows rules

- Keep Windows-only code behind `cfg(windows)` at its call site while compiling
  and testing pure logic everywhere.
- Use `Path`/`join`, standard executable suffix constants and native path
  formatting. Do not introduce platform-specific latency on Unix/macOS.

## CI, distribution packages & paired Host releases

The [CI workflow](../.github/workflows/ci.yml) resolves stable Rust once per
run. Linux, macOS and Windows each run strict Clippy and offline, locked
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

1. Land, verify and push `../minicore-host` first so the target commit exists
   on GitHub.
2. Update `version` and every `minicore-host-*` `rev` + `version` pin in
   `Cargo.toml` to that exact pushed `minicore-host` commit SHA (never commit
   local `[patch]` path overrides in `.cargo/config.toml`).
3. Refresh `Cargo.lock` against GitHub (verify `git diff --stat Cargo.lock`
   changes only `minicore-tui` and `minicore-host-*`), update `CHANGELOG.md`
   and version snapshots, run all `--locked` checks and push `dev`.
4. Tags are never moved; annotated release tags are created only when
   explicitly requested after checks pass on that exact commit.
