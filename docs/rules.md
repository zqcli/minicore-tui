# Engineering Rules

> - **Purpose**: Single authoritative source of engineering, UI architecture, simplification/performance, verification, and Git rules for `minicore-tui`.
> - **Baseline**: `0.22.0` · **Updated**: `2026-12-16`
> - **Update when**: Any engineering principle, UI/interaction engineering rule, simplification/performance rule, verification gate, or cross-repo workflow rule changes. Keep visual/layout specs in [SPEC.md](../SPEC.md) and test/Visual QA/CI/release commands in [docs/development.md](development.md).

Read this document before non-trivial implementation work. [AGENTS.md](../AGENTS.md) stays a concise navigation map with top-level red lines; this document consolidates the rules that previously lived across multiple files.

## Table of Contents

- [1. Shared engineering and design principles](#1-shared-engineering-and-design-principles)
- [2. Frontend, UI, and runtime rules](#2-frontend-ui-and-runtime-rules)
- [3. Simplification and performance rules](#simplification-and-performance-rules)
- [4. Verification, Git, and documentation discipline](#4-verification-git-and-documentation-discipline)

---

## 1. Shared engineering and design principles

1. **Benchmark mature products first — justify every divergence.**
   Before designing or constraining any interaction flow, error presentation, protocol handling, or local guard, check how mature tools and official SDKs handle the same problem. Whenever MiniCore's design differs from mainstream consensus, explicitly ask *why everyone else designed it that way* and *why MiniCore genuinely needs a different boundary*. Keep a divergence only when the reason is real and documented; otherwise converge on the proven design instead of adding local over-engineering or ineffective fallbacks.
2. **Primitives over rigid policy — leave judgment to the Agent and prompts.**
   Programs and tools should provide clean, orthogonal, high-freedom primitives and honest factual observability, rather than hardcoding brittle behavioral micro-management or narrow mode splits. Leave contextual judgment calls (such as how an Agent responds to mid-task messages or orchestrates subtasks) to the Agent guided by concise prompts and tool descriptions; reserve hard program enforcement strictly for real correctness, security/ownership, lifecycle, and UI invariants.
3. **Evidence first, design before code.**
   Diagnose defects from real evidence (Host/client logs, `diagnostic_id`, frame dumps, snapshots) rather than guessing. Before changing UI architecture, interaction models, config schemas, or Host integration contracts, present clear trade-offs and wait for explicit approval.
4. **Strict repository ownership and single source of truth.**
   Backend execution, protocol, storage, provider, and delegation defects belong in `../minicore-host`. Never imitate Host state, invent fallback defaults, or add compatibility workarounds in the TUI. Leave unrelated sibling repositories (such as `../minicore-web`) untouched unless explicitly in scope.

## 2. Frontend, UI, and runtime rules

1. **Host authority, honest errors, and safe user sends.**
   Keep loading, success, absence, and failure distinct — never turn a failed lookup into "not configured", unknown into zero, or stale/differently scoped data into a current result. Route all Host `Fault`, `CallError`, and `HistoryError` formatting through `src/fault.rs`, and log client-side fatal/terminal/shutdown failures via `Scope::Client` diagnostics. Never automatically resend user input; pending/unknown sends stay in `F8` with explicit duplicate confirmation and a fresh Message ID.
2. **Unified UI primitives and single global feedback entry.**
   Share `SidebarShell` for sidebar state, `FilterList` for filtering and navigation, and `chrome::LaidOutLines` for measured scrollable rows.
   Reuse existing primitives (`ui::panel`, `ui::chrome`, `ui::views::{page,split}`, `ui::theme`) so peer windows stay visually identical; never duplicate borders, rules, scrollbars, tabs, or selection bands. Cross-surface interaction feedback and status notices (success, error, warning and information via `chrome::feedback_badge` in the global footer) must use **one shared primitive and one global rendering entry point** — never maintain separate positions or parallel implementations for the conversation view vs full-screen panels. Preserve established muscle-memory ergonomics (4-row minimum composer height, margins, tool-card padding, 2-column grid alignment, `Esc`/`Ctrl+O` semantics) unless explicitly requested.
3. **Pure rendering, safe Rust, and zero credential leakage.**
   Stable Rust only; `unsafe` is forbidden. `ui::draw` performs zero Host calls or filesystem I/O, and idle views have no periodic timer. Never put real credentials or secrets in source code, logs, diagnostics, fixtures, tests, or examples (use `"$ENV_VAR"` in examples).
4. **Keep presentation complexity proportional to user benefit.**
   Start with one shared layout and interaction rule per role. Prefer a consistent label, spacing change or removal of a redundant element over conditional variants. Do not add state, thresholds, settings or cross-view visibility checks just to save a line, suppress a zero or tailor minor details. Before branching, identify what the common path would misrepresent, make unsafe or prevent the user from reading or doing. Reuse the underlying fact, action availability or measured space directly, and verify both sides of the boundary. If the benefit is only cosmetic, keep the common path. See the [design language](../SPEC.md#design-language).

## Simplification and performance rules

1. **Skip work before speeding it up.** Do not build hidden UI, redraw for unrelated events, or scan state a change cannot affect.
2. **Use one path for one job.** Reuse the existing source of truth and remove superseded code, messages, state, and redundant tests when replacing a path. Keep paths separate when their user-visible semantics differ.
3. **Process changes and visible rows first.** Reuse valid results. Add a cache only after a workload shows it is useful, with clear ownership and invalidation. Do not introduce a general framework for one view.
4. **Remove redundant guards, not correctness.** Show why a path is duplicate or unreachable before deleting it. Preserve protections for real races, stale replies, identity changes, incomplete data, and supported UX.
5. **Do not hide failures by changing the answer.** Keep loading, success, and failure distinct. Show the actual error at the affected surface and offer a retry when useful. Retain a fallback only when it preserves the requested meaning or is presented as an explicit alternative. See [Host authority in SPEC](../SPEC.md#host-authority-and-tui-projections).
6. **Prove the result.** Pin a before/after baseline and run the same normal and stress scenarios. Report scenario timings and production, test, and benchmark line counts separately. Slimming should net-reduce production code; explain any exception. Keep one-off A/B fixtures in verification artifacts, not in shipped source.

## 4. Verification, Git, and documentation discipline

1. **Hard verification gates, snapshots, and Visual QA.**
   Always pass `--locked` and never silently upgrade or replace locked dependencies. Every code change must pass formatting, strict Clippy (`-D warnings`), full all-target tests, and strict rustdoc (`RUSTDOCFLAGS="-D warnings"`). Reducer and integration tests instantiate a real in-process `Host`; synchronize with gates/barriers (never `sleep`), use portable paths, and never subtract durations from `Instant::now()`. Every visible UI/layout/theme change must also pass snapshot diff review and true-color dark & light Visual QA across standard and narrow viewports (see [docs/development.md](development.md)).
2. **Cross-repo local builds, macOS test binaries, and controlled Git.**
   Update the tracked `Cargo.lock` for Host pairing only after the authorized Host push, together with all direct pins. Review the complete lockfile diff, including transitive extensions, before [locked verification](development.md#paired-release-with-minicore-host).
   Never commit `[patch]` path overrides or modify tracked `.cargo/config.toml`. When verifying or building against uncommitted local `../minicore-host`, pass an external temporary `--config` patch file and restore `Cargo.lock` on exit. When replacing local macOS binaries for live testing, run `codesign --force --sign -` and verify architecture and `--version`. Keep changes in the local working tree until explicitly asked to commit, push, or tag; run `git fetch` before pushing. Commit subjects use `type(scope): summary` (English, lowercase, imperative, no trailing period, no co-author trailers); stage explicit paths and never commit build outputs, temporary scripts, `.DS_Store`, or credentials.
3. **Progressive-disclosure documentation hygiene.**
   The header refresh rule applies to live documents. Preserve historical baselines in archived reviews; `docs/harness-research/` is frozen, including its original headers or lack thereof.
   Keep [AGENTS.md](../AGENTS.md) concise as the navigation map and red-line index, keep engineering rules consolidated here in `docs/rules.md` (do not duplicate rule paragraphs across docs), keep [SPEC.md](../SPEC.md) pure visual/interaction spec, and keep [docs/development.md](development.md) pure testing/Visual QA/CI/release playbook. Give every doc a `Purpose` / `Baseline` / `Updated` / `Update when` header, refresh `Baseline` and `Updated` whenever a doc changes, omit version numbers from filenames, and keep linked docs (including `F1` help in `src/ui/views/help.rs` and `../minicore-host/docs/error-codes.md` when fault codes change) in sync.
