# TUI Configuration, Keys & Commands Guide

> - **Purpose**: User and operator manual for CLI options, `tui.json`, `extensions.json`, Host resource overview, prompt templates, macOS terminal setup, keyboard shortcuts, and slash commands.
> - **Baseline**: `0.26.12` · **Updated**: `2026-12-23`
> - **Update when**: Any CLI flag, `tui.json` or `extensions.json` field, keybinding, mouse behavior, or slash command is added, changed, or removed. Keep visual/layout rules in `SPEC.md`.

## Table of Contents

- [CLI options & startup](#cli-options--startup)
- [Configuration directory & `tui.json`](#configuration-directory--tuijson)
- [Host resources, Roles, Agents & Reload](#host-resources-roles-agents--reload)
- [Local PTY panels](#local-pty-panels)
- [Prompt templates](#prompt-templates)
- [macOS terminal setup (Option+Return)](#macos-terminal-setup-optionreturn)
- [Composer & editing shortcuts](#composer--editing-shortcuts)
- [File references & clipboard](#file-references--clipboard)
- [Transcript, mouse & folding](#transcript-mouse--folding)
- [Pickers, views & interactions](#pickers-views--interactions)
- [Sessions workspace](#sessions-workspace)
- [Slash commands](#slash-commands)

---

## CLI options & startup

```bash
minicore-tui --config-dir ~/.minicore/config --workspace ./project
```

| Option | Meaning |
|---|---|
| `--config-dir <DIR>` | JSON configuration directory (default `~/.minicore/config`; relative paths resolve from CWD) |
| `--data-root <DIR>` | Runtime storage directory (independently defaults to `~/.minicore/data`) |
| `--agent-id <ID>` | Select an existing Host Agent |
| `--workspace <DIR>`, `[WORKSPACE]` | Workspace override for a newly created Session (e.g. `minicore-tui .`); defaults to CWD |
| `--session <ID>` | Open this Session by stable ID; an explicit `--agent-id` must match its current Agent |
| `--continue` | Open the most recently active open, non-delegated User Session in the workspace |
| `--model <REF>` | Full native model reference, applied once to the startup Session or new draft |
| `--reasoning <LEVEL>` | `auto`, `disabled`, `low`, `medium`, `high`, `xhigh`, `max`, `ultra` |
| `--theme <dark\|light>` | Theme override for this invocation |
| `-h`, `--help`, `-V`, `--version` | Usage or version |

`--session` and `--continue` cannot be combined. Legacy options (`--home`,
`--host-config`, `--agent`, `--agent-config`, `--profile`, `--remote`, `agent`
subcommand) are rejected.
Ordinary startup does not open an existing Session automatically. Use
`--session`, `--continue` or the Sessions picker to return to one.
Use `--session <ID>` to open an Agent or Automation Session explicitly.

**Upgrading to Host `0.26.10`:** manually migrate v3 `session.json` metadata
to v4 before reopening old Sessions. There is no automatic migration or v3
Session reader. Follow the [Host migration guide](../../minicore-host/docs/guide.md#persistent-storage-format).

When `host.json` is missing, startup scaffolds only missing starter files
(`host.json`, `extensions.json`, `prompts/`, `roles/`, `agents/`, `tui.json`, `commands/`), prints
them, and exits with status `1`. Argument or configuration failures exit with
status `2` before entering fullscreen. Only one running process can own a data
root at a time.

## Configuration directory & `tui.json`

| Path | Owner & purpose |
|---|---|
| `<config-dir>/host.json` | Embedded Host providers, models, `default_model`, `prompts`, tools, workspace roots & logging |
| `<config-dir>/extensions.json` | Shared declarations: Host `backend` and local TUI `ui.tui.panels` |
| `<config-dir>/prompts/*.md` | External UTF-8 Markdown prompt files (`host`, `subagent`, `compaction`, `compaction_continuation`, Roles/Agents) |
| `<config-dir>/roles/*.json` | Reusable Role declarations referenced by Agents |
| `<config-dir>/agents/*.json` | File-managed Agent declarations with stable `key` and `session_defaults` |
| `<config-dir>/tui.json` | Local TUI preferences (`ui`, optional `remote`) |
| `<config-dir>/commands/*.md` | Local slash-command prompt templates |
| `<data-root>/` | Host and Agent identities (v3), Session metadata (v4), history (v3) & `usage/` index |
| `<data-root>/tui/history.jsonl` | Confirmed TUI prompt recall |

`tui.json` uses strict UTF-8 JSON (no comments, unknown fields fail):

```json
{
  "ui": {
    "editor": ["code", "--wait"],
    "bell": true
  },
  "remote": {
    "listen": "wss://0.0.0.0:8443",
    "public_url": "wss://mini.example.com/",
    "access_key": "$MINICORE_REMOTE_KEY",
    "tls_cert": "/path/to/fullchain.pem",
    "tls_key": "/path/to/privkey.pem"
  }
}
```

- **`ui.theme`**: `"dark"` or `"light"`; when omitted, auto-detects from
  `COLORFGBG` (light on background index 7 or 9–15, otherwise dark). `/theme`
  and `F4` persist changes while keeping `editor` and `bell`. `NO_COLOR`
  disables colors while keeping weights and glyphs readable.
- **`ui.editor`**: executable + args vector for `Ctrl+G`; falls back to
  `$VISUAL`, then `$EDITOR`. Failures preserve the original draft and report
  the recovery path.
- **`remote`**: configures on-demand `/remote` for `minicore-web`.
  `remote.listen` requires an explicit `ws://ip:port` or `wss://ip:port`
  endpoint for IPv4 (including `0.0.0.0:port` for external access) and IPv6
  (including `[::]:port` and `[::1]:port`); bare `ip:port` is rejected.
  Explicit `ws://` forces plain WS even if TLS paths exist; explicit `wss://`
  requires `tls_cert` + `tls_key`. Passing an endpoint to
  `/remote on <ws(s)://ip:port>` (or `/remote <ws(s)://ip:port>`) overrides
  `remote.listen` for that run and smoothly restarts an active
  listener. Every connection requires a key. Use WSS outside a trusted network.
  Startup stops if panel cleanup or the workspace-roots query fails. If you
  cancel startup with `/remote off`, wait for cleanup before starting again.
  Status and failure events from an earlier listener cannot stop a new one.
- **`remote.access_key`**: omit it or leave it blank to generate a fresh random
  key on each start. For a reusable key, export a strong random value as
  `MINICORE_REMOTE_KEY` before launching the TUI and use the reference above.
  The TUI excludes that variable from plugin environments before the first
  plugin starts and from tool environments. A missing or blank variable
  fails `/remote` without handing off control.
  A literal is stored in plaintext; use `$$` for a literal leading `$`.
  Fixed keys start masked. Press `s` to reveal or hide and `c` to copy.
  Only generated keys rotate with `r` or `/remote key`. To replace a fixed key,
  stop remote access, change the setting or environment and restart the TUI;
  `/reload` does not reread `tui.json`.

## Host resources, Roles, Agents & Reload

Configure retries in top-level `host.json`
(`"model_retries": 1` is the default) and remove the old Agent execution
key `model_retry_attempts`. Responses providers configured for WSS no
longer fall back to SSE.

Full Host schema, 3-level `default_model` fallback, externalized Host prompt
files (`host.json` `prompts` block and `<config-dir>`-relative Role/Agent
`instructions_file`), storage formats and tool approval details live in
the [Host guide](../../minicore-host/docs/guide.md). See [extension features](../../minicore-host/docs/guide.md#extension-features)
for `extensions.json` configuration and package capabilities. Process extensions
with `backend.grants.automation` can act within their granted Agent scope.
Messages from these extensions show `[auto:<id>]` in Inbox and the transcript;
Markdown exports include the Automation ID and message mode.

Key embedded-Host rules for TUI users:
- Prefer `"api_key": "$VARIABLE_NAME"` in `host.json` providers.
- Configure external agent launch settings in the Agent's `external_agent`
  block, e.g. `{"source":"agy","external_agent":{"command":"agy"}}`.
- Set `remote.listen` to `null` (use `/remote` for on-demand web access).
- Keep `logging.output` pointed to a file (default `~/.minicore/logs/host.log`)
  so Host logs never corrupt the fullscreen terminal.
- For Responses models with hosted search, set `"web_search": "live"` or
  `"cached"` on the model entry, or override per Session via `/search`.
- For models with multiple reasoning levels, configure `"default_reasoning"` on
  the model entry in `host.json`; switching models in TUI applies the target
  model's `default_reasoning` instead of inheriting the previous model's level.
- Outbound model proxies (`http`, `https`, `socks5`, `socks5h`), `no_proxy`,
  custom CA bundles (`ca_cert_file`), profile `description`, and provider-level
  custom request `headers` (Map or List, with `$ENV_VAR` support) are configured
  in `host.json` under top-level `network`, `default_network`,
  `providers.<key>.network`, and `providers.<key>.headers`
  (see the [Host guide](../../minicore-host/docs/guide.md)). Use `/network` to inspect profiles for
  the selected model's HTTP provider, `/network direct` to force a direct
  connection, or `/network default` to clear its runtime override. Choosing
  the configured default by name still sets an explicit override. Sessions
  sharing that provider share the override; other providers are unaffected.
  If no model is selected, its provider is unavailable or still loading, or it
  does not use HTTP, the TUI explains why and changes nothing.
  Local tools (`bash`, `read`, `write`, `edit`) stay direct and strip
  referenced `$ENV_VAR` secrets, while `agent` subagent model turns follow their
  resolved provider's active network. `/session` shows non-direct networks
  and explicit overrides.
- For extension-backed model providers, the model picker (`Ctrl+L`) and
  `/session` show the extension ID as the API label. The picker offers only
  models with a known provider compatible with the selected Agent. An
  unconfirmed selected Agent keeps its source unknown instead of assuming
  `Native`.
- `/reload` rereads the startup-bound directory without sending a candidate,
  refreshes catalogs, outbound profiles, custom headers and local templates, and
  leaves restart-only changes (logging, listener) untouched until restart.
  If the Host publishes configuration but a Session migration fails, TUI
  refreshes the applied catalogs and displays the migration error.

## Local PTY panels

Edit the generated `<config-dir>/extensions.json` beside `host.json`. Create it
if missing on an older installation and move any legacy extension declarations
out of `host.json`. Host manages process extensions through `backend`. The TUI
launches local panels from `ui.tui.panels`. The UI-only `agy-quota` package
provides `/agy-quota:ui:quota` even when the `agy` backend is absent.

Install standalone binaries under `~/.minicore/extensions/<id>/`, for example
`~/.minicore/extensions/agy/minicore-ext-agy`. Use the actual absolute path in
`command` or add the executable's directory to PATH for the bare name below.
Replace the sample executable and profile paths with your own.
Panels run with your OS permissions. Windows uses the system ConPTY API
(Windows 10 version 1809 or newer). For example, a Windows workspace entry is:

```json
{ "id": "shell", "title": "PowerShell", "slot": "workspace",
  "command": "powershell.exe", "args": ["-NoLogo", "-NoProfile"] }
```

Use a trusted `.exe` path, for example `D:/msys64/usr/bin/bash.exe` with
`["--login", "-i"]`. Bare names resolve against absolute entries of the
parent PATH. Relative paths with a directory resolve against `cwd` when set.
The launcher does not implicitly run batch files or insert a shell. Do not
pass untrusted panel arguments to a shell's command-evaluation option.
The following complete configuration uses Unix executable paths:

```json
{
  "extensions": {
    "agy-quota": {
      "enabled": true,
      "ui": { "tui": { "panels": [
        { "id": "quota", "title": "AGY quota", "slot": "modal",
          "command": "minicore-ext-agy",
          "args": ["quota", "--agy-bin", "/path/to/agy", "--default",
                   "--profile", "account2=~/.local/share/agy-profiles/account2", "--"] }
      ] } }
    },
    "dashboard": {
      "depends_on": ["agy-quota"],
      "ui": { "tui": { "panels": [
        { "id": "status", "title": "Status", "slot": "workspace",
          "command": "/opt/minicore/status" }
      ] } }
    }
  }
}
```

Keep the final `--` in the quota arguments. It ends option parsing before the
TUI appends the optional slash-command argument. Quota treats that argument as
one text filter, even if it looks like an option such as `--agy-bin`.

- `enabled` defaults to `true`. Use unique keys and named objects, including
  each item in `ui.tui.panels`. Panel IDs must be unique within a package;
  start with an ASCII letter or digit and use only those characters, `_` or `-`.
  The panel reader ignores `ui.web` and `backend` contents. Host owns backend setup.
- `depends_on` lists distinct extension IDs. Self-dependencies and cycles are
  invalid. Every local dependency must be enabled. Dependencies with a `backend`
  declaration or no local entry must also be ready on Host, including indirect
  dependencies. Set `requires_backend: true` on a panel to require its own
  backend too (default `false`). The TUI checks the dependency order on load
  and updates the shared list of runnable panels when Host readiness changes.
  A ready Host package cannot re-enable a locally disabled dependency.
- `command` names an executable. Optional `args` is a string array; `cwd` must
  be an existing directory. Only `modal` accepts `width_percent` and
  `height_percent` (10–100, defaults 75 and 70; unset `width_percent` caps at
  120 columns, while explicit values scale strictly). The child receives a limited
  environment. At each launch the TUI gets the current credential exclusions,
  including any configured remote key variable, from the embedded Host.
  Local panels cannot start without that Host.
- Run `/reload` after edits. Local panels refresh even if Host reload fails.
  A missing file means no local panels. Invalid configuration reports an error;
  changed or unavailable panels stop. `/remote` waits for panel cleanup before
  handing off control.

Press `F6` in the composer, select with `↑`/`↓` and press `Enter`, or type
`/<ext>:ui:<panel_id> [argument]`. The optional trailing text becomes one extra
argument (up to 4,096 bytes, no NUL). Fuzzy Enter fills the command first;
press Enter again to run it. A running panel receives normal keys including
`Esc`. Use `F6` or click the return button to hide a full-screen workspace or
close a centered modal; clicking outside the modal border also dismisses it.
A focused modal closes automatically on a clean exit code `0` (with no PTY I/O
error and reclaimed cleanup), ignoring stray keys until the next frame renders;
paste confirmation cancels back to the modal instead of closing. Non-zero,
unknown, or unclean exits and failures remain visible with `r` to restart.
Reopen a workspace to resume it; supplying an argument asks to restart it.
Returning to the Agent rearms the 250 ms approval guard; held keys cannot
confirm an approval.
If the PTY input queue is full or closed, the workspace or modal title bar
warns that input was not sent. Check the panel before entering it again.
The TUI never retries rejected input automatically.

## Prompt templates

Save UTF-8 Markdown files under `<config-dir>/commands/<name>.md` (no spaces in
`<name>`):

```markdown
---
description: Review a source file
argument-hint: <path>
---
Review $1 for correctness and tests.
```

Select via `/command` or `/cmd` (Enter/Tab fills `/cmd <name> ` without
sending). Arguments support quoting (`"src/main file.rs"`) and `$1`, `$2`, `$@`,
`$ARGUMENTS`, `${1:-default}` text substitution (never shell execution).

## macOS terminal setup (Option+Return)

Enable Option-as-Alt/Meta so `Option+Return` queues a `FollowUp` input:

| Terminal | Setting |
|---|---|
| Terminal.app | Settings → Profiles → Keyboard → **Use Option as Meta key** |
| iTerm2 | Settings → Profiles → Keys → General → set Option to **+Esc** (or map Option+Return to Send Hex Code `0x1b 0x0d`) |
| Ghostty | `macos-option-as-alt = true` (or `left` / `right`) |
| kitty | `macos_option_as_alt both` (or `left` / `right`) |

`Ctrl+J` always inserts a newline; `Enter` steers; `Alt+Enter` / `Ctrl+Enter`
queues a follow-up (`↳ next turn`).

## Composer & editing shortcuts

All keyboard shortcuts match ASCII letters case-insensitively (so Caps Lock
never disables shortcuts), while typing in editors and filters preserves case.
`F1` opens Help from the normal composer (including a sidebar composer) or
sidebar list/detail and closes Help. The slash palette passes `F1` through
to the composer; rename, approvals and other views own their keys. Help provides live
filtering (`model` and `/model` both find the command), and `F4` toggles the
dark/light theme from any view.

| Key | Action |
|---|---|
| `Enter` | Send `Steer` (`next-step`) or run a slash command (blank Enter never auto-resumes a paused Session; use `/continue`) |
| `Alt+Enter`, `Ctrl+Enter` | Send `FollowUp` (`next-turn`) |
| `Shift+Enter`, `Ctrl+J` | Insert newline |
| `Esc` | Close the innermost popup or view → clear selection → return to the originating workspace or conversation → clear an idle draft (`Ctrl+Z` restores) |
| `Alt+X` | Interrupt the active or inspected session’s Turn or compaction, keeping the queue. `/stop` performs the same action. |
| `Ctrl+C` | Copy editor selection, otherwise clear draft; press twice within 500 ms to quit |
| `Ctrl+D` | Quit when empty, otherwise delete forward |
| `↑`, `↓` | Move across draft lines, then browse accepted prompt history |
| `Alt+↑` | Recall still-queued user messages into an empty draft |
| `Ctrl+X` | Cut editor selection, otherwise copy last assistant answer |
| `Ctrl+G` | Edit draft in external editor (`ui.editor` / `$VISUAL` / `$EDITOR`) |
| `/` (at draft start) | Open floating command completion popup above the composer |
| `@` (at word start) | Open floating Host file browser |
| `←`/`→`, `Ctrl/Alt+←/→`, `Home`/`End`, `Ctrl+A`/`E` | Move by grapheme, word or line (hold `Shift` to select) |
| `Ctrl+W`, `Ctrl/Alt+Backspace`, `Alt+D`/`Alt+Delete`, `Ctrl+U`/`Ctrl+K` | Word and line deletion |
| `Ctrl+Z`, `Ctrl+Y` | Undo / redo (including paste chips `[paste #N +K lines]` for >10 lines or >1,000 chars) |
| `Ctrl+V`, `Alt+V` | Paste clipboard files, screenshot temp PNG path, or text (never auto-sends) |

## File references & clipboard

- `@` browses only the current Session workspace and Host's configured
  `workspace_roots` via `workspace.list`. Type to filter (`Ctrl+U` clears), or
  type/paste an absolute path and press `Enter` to jump. Selecting a file
  inserts `@path` (or `@"path with spaces"`) as **path text only** without
  reading contents or attaching bytes.
- `Ctrl+V` / `Alt+V` tries clipboard files → screenshot PNG (saved to OS temp
  directory, inserts path text only) → plain text.

## Transcript, mouse & folding

| Key or gesture | Action |
|---|---|
| `PageUp`/`PageDown`, Wheel (`Alt+Wheel` 5×) | Scroll transcript (upward scroll anchors reading position; click `Jump to latest message · End` or press `End` to follow) |
| `Ctrl+Home` / empty-draft `Home` | Jump to top and request an older history page |
| `Ctrl+↑`, `Ctrl+↓` | In the conversation, jump to the previous/next user message in loaded history, skipping delegated tasks, Agent and Automation messages; after the last message, resume following |
| `Ctrl+O` | Collapsed → All expanded → Work groups only → Collapsed; resets group overrides |
| `Ctrl+T` | Hide or show thinking. Folded thinking follows the newest line while streaming and returns to the first line when the reply starts or the stream ends. |
| `Ctrl+F` | Search loaded history and reveal matches in folded messages (`Enter`/`Down`/`Tab` next, `Shift+Enter`/`Up` previous). Open a child Session to search its own history. |
| `Ctrl+R`, `Ctrl+L`, `Ctrl+P`/`Shift+Ctrl+P`, `Shift+Tab` | Sessions workspace, model picker, cycle model, cycle reasoning |
| `F6` | Open the [local panel switcher](#local-pty-panels) or return to the Agent |
| `Ctrl+B`, `F1`, `F4`, `F8` | Async Tasks workspace, Help, toggle theme, Local input confirmations |
| Click tool / `∴` thinking / `▸ Worked` / `Context compacted` row | Toggle fold in place; drag / double-click / triple-click selects and copies pure content across screens with accelerating edge auto-scroll (chrome excluded) |
| `Ctrl+Left click` on a link | Open the link with the system default handler; ordinary clicks and text selection retain their existing behavior |
| Click failed Turn / Turn-end with changes | Open full `/error` view or live `/diff` workspace |

**Mermaid:** click `↗ Mermaid preview` in the main transcript to open the
viewer. Arrow keys, Page Up/Down and the wheel pan the view; drag the horizontal
scrollbar to pan across wide diagrams. Press `s` to switch between source and
diagram, `c` to copy the source, or `Esc` to go back. Ctrl/Alt combinations do
not trigger `c` or `s`.

## Pickers, views & interactions

- **Feedback:** Success, error and information messages appear briefly at the
  right end of the footer in every view. Open `/error` for the full last error.
- **Sessions and Tasks:** The title shows up to four available shortcuts on
  the right. They change with list, detail, composer or rename focus. See
  `/help` (`F1`) for the rest.
- **Unified bottom sheets** (`Ctrl+L` Models, `/network`,
  `/agents`, `/reasoning`, `/workspace`, `/inbox`, `/tree`, `F8`, `Find`,
  approvals, confirmations, and floating `/` / `@` completion popups): shared
  `ui::panel::Sheet` surface with aligned responsive columns, unified single-row
  `/ ` filter + clickable scope and view tabs (`Tab` or click, e.g. `/inbox`
  and `/tree`), `▎` selection and `✓` where applicable, tracked right-edge
  scrollbars (wheel, click, drag), fixed preview heights (`Inbox` 3 lines,
  `Agents` locked per list) preventing height bounce during `↑`/`↓`, single-click
  highlight / double-click confirm, and `y`-only destructive confirmations.
- **Help:** type or paste to filter, `Backspace` edits, `Ctrl+U` clears.
  `↑`/`↓` and `PgUp`/`PgDn` scroll; `Tab` also moves down. `F1` or `Esc`
  closes. Printable keys including `q`, `j` and `k` are filter text.
- **Remote:** `↑`/`↓`, `j`/`k`, `PgUp`/`PgDn` and `Home`/`End` scroll.
  `c` copies the key, `u` the URL, `s` shows/hides the key and `r` rotates
  a generated key. `Esc`/`q` stops remote access.
- **Context, Session and Error:** scroll as in Remote; `q`/`Esc` returns.
  `c` copies the view (Session: ID only); `r` refreshes Context or retries
  recovery in Session/Error. In Session, `l` loads, `u` unloads, `x` requests close.
- **Switch Agent** (`/agents`): with a Session open, select another Agent to
  preview the change. A compatible same-adapter switch can preserve the model
  and history. Review any warning about sending history to another backend.
  Capacity estimates refer to the original effective history. For the first
  text handoff, Host automatically builds a compact package without changing
  local history. Compact handoff coverage shows how many Turns were omitted
  and how many items were shortened. Targets that support tools can use the
  built-in `find_history` tool to look up original text on demand.
  Use `m` to preview a suggested compatible model, `t` to review team retirement,
  `r` to reconcile an uncertain switch or refresh a stale preview, and `Enter`
  to confirm when eligible. `n` starts a separate Session; `Esc` goes back.
- **F8 local queue** (`/unconfirmed`): only inputs without confirmed Host
  acceptance belong here. Resends check the captured binding revision. An
  interrupted remote Turn after acceptance is reported separately.
  `↑`/`↓` or `Tab` selects, `c` copies,
  `Esc`/`q` closes. Once no longer sending, `Enter`/`e` edits a separate copy
  (`Enter` previews), `r` reviews resend and `d` reviews forgetting the entry.
  `y` confirms; `n`, `Esc` or `Enter` cancels the confirmation. Check the
  target and duplicate warning: resends use a fresh Message ID and are never automatic.
- **Remote delivery uncertain**: check the original Turn before resending. While
  another Turn runs, the dock names the affected Turn by short ID. Confirmed
  delivery clears the dock warning; the earlier interruption stays in history.
  `/continue` resumes scheduling without resending. With [AGY enabled](../README.md#quick-start),
  AGY must reuse or resume the original conversation before dispatching new
  input. A Host Session stays paired with one AGY conversation for life.
  Failed resume stops dispatch. Use `/new` to start over. AGY errors (`4299`)
  retain the original message and line breaks separately from delivery warnings.
- **Conversation tree sheet (`/tree`, `/fork`, `/duplicate pick`)**: opens as a
  non-fullscreen adaptive bottom sheet (keeping the live transcript visible above) showing an in-page DFS tree (`│`, `├─`, `└─`, `┆`
  for earlier-page parents) with the active path to `●` highlighted. `↑↓`/`PgUp`/`PgDn`
  move within the loaded page (crossing an edge or `←`/`→` loads the adjacent
  page; up to 50 message/status rows per page); `Tab` (or clicking `[All]`/`User`/`Replies`)
  cycles the view filter; `Home` opens Root, `End` jumps to the loaded page
  bottom, `c` returns to the `●` current anchor; `/` filters only the loaded
  page (`Enter` finishes, `Esc` clears); `f` forks a child, `d` duplicates a
  sibling, `g` explicitly opens the original source Session at its copy anchor,
  `r` refreshes without repeating a failed mutation; single-click selects and
  double-click confirms. In `/tree`, `Enter` on a reply switches the route
  without reverting files, even if that reply was saved before the turn failed.
  Selecting or forking a user row prepares the history before the message and
  restores its exact text as an unsent draft. Failed, cancelled and partial
  rows are for viewing only. Bound remote Sessions cannot switch branches,
  including via `g` on a copy; restoring a prompt there leaves the branch
  unchanged. Use `/fork` to continue from a different reply. Restoring a prompt
  remains available after switching Agents. Release and press `Enter` again
  to submit the restored draft or run its command.
- **Diff (`/diff`)**: top `[Git]  Session` tabs switch between live Git worktree
  changes and the current Session's retained tool-write snapshots via `Tab` or
  mouse click. Wheel over filenames to browse without switching files or moving
  the hunk. Type to filter paths; `→`/`Enter` reveals an offscreen selection or
  enters the selected file's hunks. `↑`/`↓` selects in the list; printable
  letters filter there. In detail, `↑`/`↓` or `j`/`k` scroll, `r` refreshes,
  `c` copies and `←`/`Esc`/`q` returns to the list. In either pane, `F5`
  refreshes, `Ctrl+Y` copies and `PgUp`/`PgDn` or `Home`/`End` scroll hunks.
  Line counts are filled when a file is opened;
  unmeasured files show a dot. In the `Session` tab, click `All`/`Inside`/
  `Outside` or press `Ctrl+←`/`Ctrl+→` to filter against the current workspace.
- **Interactive `Ctrl+B` / `/tasks` workspace**: shares the two-pane sidebar
  with `/sessions` (`≥96×12`; adaptive `28..=36` left pane
  with one two-line row per child: status, task name and last activity if known,
  then Agent and short Session ID; toggle list ↔ conversation on smaller terminals).
  Click or press `Shift+Tab` in the list to switch `All`, `Active` and `Recently`
  (past 24 hours). Urgency determines order on open and scope change; status
  updates leave existing rows in place. Search supports multi-word AND and
  `agent:`/`a:`, `role:`/`r:`, `status:`/`s:` prefix filters (`idle`, `running`,
  `paused`, `waiting_input`, `closed`, `failed`). Selecting a live or retained
  child activates it directly in the full foreground `Ctrl+E` conversation
  engine (per-Session draft preservation, standard 4-row composer, `@` file
  browser, `Alt+↑` recall, `↑/↓` history, inline tool approvals, all `/`
  commands including `/usage`, `/context`, `/diff`, `/tree`, `/session`,
  `/inbox`, `/pause`, `/continue`, `/stop`, `/compact`, `/close`, and `F8`;
  `Esc` returns from sub-views to Tasks). Tasks lists only delegated
  `AgentCard` entries with native associations; reclaimed ephemeral `memory`
  children render in a read-only preview fallback. `Ctrl+R ↔ Ctrl+B` switch
  globally at any time; `Alt+X` interrupts the selected child. In list/detail, `Ctrl+T`
  toggles thinking, `Ctrl+I` opens that task's Inbox, `Ctrl+E` closes the
  sidebar on the selected child (`Esc` returns to Tasks), `Ctrl+G` jumps to
  origin, and `Ctrl+Y` copies task text. In the composer, `Ctrl+G` edits
  externally and `Ctrl+Y` redoes; use `/inbox` there.
- **Usage telemetry (`/usage [overall|session]`)**: full-screen `Session` and
  Host-backed `Overall` tabs (`Tab`/`Shift+Tab`, or `←`/`→` without multiple
  Session targets). `PgUp`/`PgDn` pages, `↑`/`↓` scrolls outside the session
  ranking, `c` copies the summary and `Esc`/`q`/`Ctrl+C` returns. On the `Session` tab, `Main`
  is shown by default; whenever delegated subagents exist (live, persistent, or
  reclaimed `memory` tasks), a pinned clickable `Agent` switcher strip uses an
  active-anchored contiguous window above the body (`[Main]  <subagent-1>  ...  All`)
  using the same
  `Session` layout for every target (`←`/`→`, `[`/`]`, `0` Main, `1`–`9`
  subagents, `a` toggles `All` and `Main`, or click). `Overall` shows only the Host
  total for the selected filters. `All` likewise shows only the Host's
  aggregate for that Session tree. Pending or failed queries show loading or
  an error; they do not substitute locally opened Sessions, the main Session,
  or stale totals. Main and individual subagent totals also use Host queries,
  not transcript scans. `—` means unknown, `0` means confirmed zero, and `+`
  marks a known subtotal. Unknown totals have no ranking bar. The view renders
  in a single pass with a fixed 2-column scrollbar reserve, fixed KPI labels
  (`TOTAL TOK`, `INPUT`, `OUTPUT`, `CACHE READ`, `CACHE WRITE`), a fixed
  3-cell heatmap stride, and unified ranking alignment across Models, Top Keys
  (at most five rows; `c` includes every returned key) and Top Sessions.
  Tool counts reflect actual calls. Use `/session` for model and network
  settings. Output includes reasoning. Failed/interrupted and
  compaction tokens appear separately when available. For context occupancy and
  its source, see `/context`. The `m` heatmap
  toggle offers tokens or Sessions; cost and request-success placeholders
  are not displayed. Committed usage refreshes the open view automatically.
  In Overall, `1`–`5` select 7 days, 30 days, 90 days, one year or all time;
  `t` cycles the range, `d` toggles delegated
  usage and `k` cycles models, keys/providers and Top Sessions. Use `↑`/`↓` to select a row;
  `Enter` opens it, or locates it first if you scrolled it out of view.
  `r` refreshes the selected Session target or Overall history. Both tabs
  report local usage only. For AGY quota, configure the [local modal](#local-pty-panels).
  Background Session statistics failures fill `/error` only when empty,
  preserving existing foreground diagnostics and scroll position. A failed
  foreground query shows a footer error and a retry hint (`r`).
- **Unified bottom `Inbox` sheet (`/inbox [all|agent|user]`)**: non-fullscreen
  bottom sheet (`Tab` switches scope tabs `[<target>] · All · Agent · User`; `/`
  filters; `e` removes a User message from Host and loads it into the bottom
  multi-line Composer for editing without ever auto-resending on `Esc`.
  Switching Sessions or pressing `Esc` saves the edit and restores the old draft;
  `/inbox` resumes it with its original target. Failed or uncertain submissions
  retain their text in `F8`, including targets that are not open in the TUI.
  F8 shows the edited text and target before resending. `d` + `y` removes a User
  message (changing rows cancels). Agent and Automation messages are read-only;
  find Automation in `All` or the target tab. `c` copies any message;
  `Enter` jumps to the target Session). Clicking the 1-line User queue preview
  above the editor opens `User`; clicking the status bar Agent inbox badge
  (`N⇥ M↳ · /inbox`) opens `Agent`.
- **Tool approvals**: after the 250 ms guard, plain `Enter` activates the
  selection, `y` allows once and `n` denies. `Esc` denies immediately. Modified Enter events
  do not approve. For an `apply_patch` approval, use `←` / `→` to review
  any additional pages of the files and operations included in this call.
  `Ctrl+R` and `Ctrl+B` remain available globally from any
  view, focus, or pending approval.

## Sessions workspace

Open `/sessions` or press `Ctrl+R` from any view. The left sidebar shows top-level
sessions on two lines: title, status and relative age first; Agent and short ID
second. Automation Sessions show `[auto:<id>]` and are searchable by extension
ID. Agent-created Sessions without a delegating parent show `[agent]`.
Delegated children remain in Tasks. Both Sessions and Tasks show whole minutes
(`0m`–`59m`) for the first hour. Running sessions come first, sorted by Session
ID. The rest sort by displayed age (newest first), then by Session ID. Order stays steady
while browsing and updates when reopening the sidebar or switching scope. Wheel
or drag the scrollbar to browse without changing selection. Finish inline rename
with `Enter` or cancel with `Esc` before switching rows. Selecting a session
activates it directly in the right column, which
reuses the full `Ctrl+E` conversation engine (all `/` commands, `@` file
browser, inline tool approvals, bottom picker sheets docked in the
right column, and full-screen sub-views returning to `/sessions` on `Esc`)
beneath a compact 4-row session header. Below 96 columns or 12 body rows, use
the same keys to switch between list and detail.

| Focus | Key or gesture | Action |
|---|---|---|
| Global (any view or focus) | `Ctrl+R`, `Ctrl+B` | Toggle `/sessions` sidebar or switch between `/sessions`, `/tasks`, and other views at any time |
| List | Type or paste, `Backspace`, `Ctrl+U` | Filter by title, prompt preview or ID; remove the last filter character or clear the filter |
| List | `↑`/`↓`, click a row | Switch active session (saving per-session drafts); double-click closes sidebar into full view |
| List | `Shift+Tab`, click scope tab | Cycle `All`, `Active` (running, compacting, waiting for input, paused or blocked), and `Recently` (activity in the past 24 hours) |
| List | `→`, `Tab` | Focus the selected session’s transcript (`Detail`) |
| List or detail | `Enter` (also `Tab` in detail) | Focus the composer or review a pending approval. Moving focus does not approve the request. |
| Detail | `↑`/`↓`, `j`/`k`, wheel | Scroll the transcript |
| List, detail or composer | `PgUp`/`PgDn` | Page through the transcript |
| List or detail | `Home`/`End` | Load earlier history or jump to the latest message |
| List or detail | `Ctrl+O`, `Ctrl+T`, `Ctrl+Y`, `Ctrl+F` | Fold transcript details, toggle thinking, copy latest answer (otherwise Session ID), or search transcript |
| List or detail | `Ctrl+E` | Close the left sidebar into full-width view on the selected session |
| Any | `Ctrl+B` | Toggle Tasks |
| List or detail | `Ctrl+I` | Open the selected Session's Inbox (`Esc` returns to Sessions) |
| List or detail | `Ctrl+N`, `Ctrl+D` | Rename inline (`Enter` saves, `Esc` cancels) or review deletion (`y` confirms, `Esc` cancels) |
| Composer | All `Ctrl+E` keys & `/` commands | Full `Ctrl+E` parity (`/usage`, `/model`, `/context`, `/diff`, `/tree`, `@` files, `Ctrl+L`/`P`/`F`/`G`, `Shift+Tab`, `Alt+↑`, `↑/↓` history) |
| Composer | `Esc`, `Tab` with an empty draft | Close any open sheet/popup first, then return focus to the left list |
| Detail or list | `←`/`Esc` in detail; `Esc` in list | Return to list or close the sidebar staying on the selected session |
| Any | `Alt+X` | Interrupt the active session’s Turn or compaction; `/stop` performs the same action |

## Slash commands

`/<extension>:<command> [args]` runs a Host extension command. The palette
lists commands from enabled, ready packages. Some require a Session. Use `Tab` to
complete a partial name; `Enter` runs the exact qualified name. Arguments are
passed as one JSON value when valid JSON, otherwise as text. Unavailable or
unknown extension commands never become prompts, even with repeated `Enter`,
`Alt+Enter` or `Ctrl+Enter`. Use `//` to send a leading slash literally.
In `F8`, an edit beginning with a reserved command returns to the editor.
Escape it as `//<extension>:<command>` to send literal text, or retry the
original literal unchanged with confirmation.

Host commands run without Session context; Session commands require a loaded
Session. Fuzzy Enter completes a name before a second Enter runs it. Scroll
read-only JSON with `↑`/`↓`, `j`/`k`, `Home`/`End`, `PgUp`/`PgDn` or the mouse
wheel. Drag a selection to the top or bottom edge to auto-scroll. The viewer
marks truncation at depth 32, 2,000 lines or 128 KiB. `Esc`/`q` stops local
waiting; sent operations may still complete on Host.

| Command | Effect |
|---|---|
| `/<ext>:ui:<panel_id> [argument]` | Open a [local PTY panel](#local-pty-panels) |
| `/<extension>:<command> [args]` | Run a qualified extension command; there is no standalone `/ext` |
| `//` | Escape any leading slash, e.g. `//stop` sends `/stop` as text |
| `/agents`, `/agent-new <name>`, `/agent-start`, `/agent-stop`, `/agent-delete` | Select, copy into a dynamic Agent, start, stop, or review exact-scope deletion of an Agent |
| `/new [path]`, `/session`, `/rename [title]` | Create (optionally bound to a workspace path), inspect or rename Sessions |
| `/sessions` (`Ctrl+R`) | Open the [Sessions workspace](#sessions-workspace) and browse or message any session |
| `/workspace [path\|clear]` | Open the interactive workspace switcher sheet backed by Host `workspace_roots` (errors when none are configured; clickable on footer `▸ dir@branch`; `→`/`Tab` descend, `←`/`Backspace` parent, `Enter` apply, `Ctrl+N` mkdir, `Ctrl+D` clear), set a path directly, or clear workspace |
| `/tree`, `/fork`, `/duplicate [pick]` | Browse paged conversation branches (`Enter` selects reply or restores prompt without sending), fork an independent child Session, or duplicate a sibling Session |
| `/tasks` (`Ctrl+B`) | Open the unified Async Tasks sidebar (2-line cards, full `Ctrl+E` child conversation engine, `Ctrl+I` opens selected task's Inbox) |
| `/inbox [all\|agent\|user]` | Open the unified bottom Inbox sheet (`Tab` tabs, `/` filter, `e` edit or `d` remove User messages, `c` copy, `Enter` jump) |
| `/pause`, `/continue` | Pause at the next safe Turn step or queue boundary and cascade `paused (parent)` to delegated subagents, or resume (blank Enter never auto-resumes; parent resume preserves explicitly paused children) |
| `/stop` | Interrupt the active Turn or compaction while keeping queued inputs (terminal-independent alternative to `Alt+X`) |
| `/close` | Request confirmation to close the current open Session, including but not limited to delegated children |
| `/model [ref]`, `/reasoning [level]` | Switch Session model by exact ID (applying target `default_reasoning`) or reasoning preference (omit arg for picker with fuzzy filter) |
| `/network [name\|direct\|default]` | Inspect profiles for the selected model's HTTP provider, set an override by exact profile name or `direct`, or clear it with `default` (fuzzy filtering in picker) |
| `/search [live\|cached\|off]` | Set hosted web search on supported models. Without an argument, live/cached switches off; otherwise it switches to live. |
| `/approval [ask\|auto]` | Set Session execution approval policy (`auto` warning / `ask` meta in footer) |
| `/command`, `/cmd [name] [args]` | Browse or expand local prompt templates |
| `/compact`, `/context` | Trigger manual compaction through the Session's backend, or inspect context occupancy, latest response usage scope, and compaction status (`external` when the external agent manages it) |
| `/usage [overall\|session]` | Open Session (default) or Overall telemetry and activity heatmap. See [view controls](#pickers-views--interactions). |
| `/diff` | Inspect live Git workspace changes and Session tool-write snapshots (`Tab` or click switches `Git` / `Session`; `Ctrl+←`/`Ctrl+→` filters `All`/`Inside`/`Outside` in Session tab) |
| `/copy`, `/export [path]` | Copy last answer or export complete native history to Markdown |
| `/theme [dark\|light]`, `/reload` | Switch/save theme (`F4`) or reload Host config, templates and local panels |
| `/remote [on\|off\|key] [ws(s)://ip:port]` | Expose embedded Host over explicit `ws://` or `wss://` (IPv4/IPv6, overrides `tui.json` `remote.listen`; `c`, `u`, `s`, `r`, `Esc`/`q`) |
| `/unconfirmed` (`F8`), `/error`, `/help` (`F1`), `/quit` | Review uncertain sends, full last error, help, or graceful shutdown |
