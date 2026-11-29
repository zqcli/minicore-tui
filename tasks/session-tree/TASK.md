# Conversation tree UI

Local development on 0.13.6, no version change or remote push.

Base TUI: `5ac0c570d9466892b9c7af300883286f8167d1f5`.
Pinned Host: `99af769fcb22b1569f12a78de9b9a4ef67559857` (local-only).

## Scope

- `/tree`: native paged history tree, selected anchor, exact prompt restoration.
- `/fork`: independent child copy picker. `/duplicate`: current route copied as
  a sibling; `/duplicate pick` selects an older boundary.
- Source provenance and tree-parent labels; explicit source-anchor jump.
- Fresh resident epoch after route selection, never old/new transcript merging.
- One demand-loaded 50-Turn page (at most 100 messages), chronological ancestry
  labels, page-local cached filter and visible-row draw. No all-history crawl.

## Files

`src/app/tree.rs`, `src/ui/views/tree.rs`, action/command/overlay wiring,
`src/app/tests/tree.rs`; current keys, UI, architecture and README documentation.

## Validation

Exact Host pin above, Linux, writable isolated test HOME:

- `cargo fmt --all -- --check`: passed.
- `cargo test --offline --locked --all-targets`: 613 passed, 6 existing ignored
  cases (603 library, 4 executable, 4 embedded Host, 2 timezone).
- `cargo clippy --offline --locked --all-targets -- -D warnings`: passed.
- `cargo build --offline --locked`: pending final explicit build check.
- Real TUI PTY with its embedded Host and a loopback model provider: passed
  exact prompt restoration, new model context after branch selection, child
  fork, sibling duplicate and explicit source jump; exactly three model requests,
  no historical tool/model replay. No real external model service was used.
- Real 30,000-Turn / 60,000-preview persistent history, indexed restart, no
  startup settle delay: first `/tree` page 66.5 ms, previous page 9.3 ms; initial
  process reads 45,910 bytes rather than the 41 MB journal. These are one-run
  local measurements, not latency guarantees.
- Renderer-only page at absolute depth 50,000: 50 Turns / 100 rows materialized
  in 0.413 ms; 100 narrow (45-column) frames in 9.84 ms. Row/filter storage stays
  page-bounded. The 51-Turn native test verifies a full initial 50-Turn page,
  nonoverlapping previous-page loading, page-local filtering without more reads,
  current-anchor return and Root navigation.

Logs: `tui-tree-final-tests.log`, `tui-tree-final-render.log`,
`tree-pty-final.log`, `tree-99af-pty-scale.log` in the local validation handoff.

The route regression exposed two Host observation paths replaying an inactive
branch after selection: `last_result` and retained Turn/output subscription
baselines. Host now owns the native fixes. The test waits for an actual matching
canonical completed reply, then checks that old branch input never reappears;
timeouts were not increased or assertions weakened.

## Verdict and limits

Implementation complete locally; format, all-target tests, strict Clippy and
real PTY checks passed. The extra standalone build is still running at this
checkpoint. No version bump or remote push. Real external providers and macOS/Windows execution were
not tested here. Full-history search is intentionally not implemented: `/` is
clearly scoped to the current page.
