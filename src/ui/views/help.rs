//! The help view: the key table, then the slash commands.

use std::borrow::Cow;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::commands::Command;

use crate::ui::chrome;
use crate::ui::theme::Styles;

const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Conversation & Queue",
        &[
            ("enter", "send, or steer while a turn runs"),
            (
                "alt+enter, ctrl+enter",
                "send a follow-up; wait for a new turn while busy",
            ),
            (
                "macOS: option+return",
                "follow-up; enable Option as Meta / +Esc in the terminal profile",
            ),
            ("shift+enter, ctrl+j", "newline"),
            (
                "esc",
                "close the innermost popup or view, clear selection, or return to the previous conversation or workspace; clears an idle draft (ctrl+z restores)",
            ),
            (
                "alt+x",
                "interrupt the active or inspected session’s turn or compaction (keeps queue); also available as /stop",
            ),
            ("alt+↑", "recall queued messages into the draft"),
            ("/", "command palette (at draft start)"),
            (
                "extension command",
                "/<extension>:<command> [args] · unavailable commands stay in the draft",
            ),
            (
                "F6 · local panels",
                "/<ext>:ui:<panel_id> [arg] · F6 switches to Agent or closes a modal",
            ),
            (
                "//",
                "send a literal leading slash, e.g. //stop sends /stop as text",
            ),
            (
                "/command, /cmd",
                "browse prompt templates; enter/tab fills /cmd name without sending",
            ),
            ("@", "file browser: filter, folders or absolute path"),
            (
                "f8",
                "review local inputs · ↑/↓ or tab select · c copy · esc/q close · no automatic retry",
            ),
            (
                "f8: enter/e · r · d",
                "once no longer sending: edit then enter to preview · review resend · review forget · y confirms, n/esc/enter cancels; a fresh ID may duplicate a message",
            ),
        ],
    ),
    (
        "Editing & Clipboard",
        &[
            ("ctrl+c", "copy selection; otherwise clear, twice to quit"),
            (
                "ctrl+d",
                "delete after the cursor; quit when the composer is empty",
            ),
            (
                "delete · ctrl+z / ctrl+y",
                "delete as one edit · undo / redo, including paste chips",
            ),
            ("ctrl+a / ctrl+e", "composer: move to line start / end"),
            ("ctrl+u / ctrl+k", "composer: delete to line start / end"),
            ("↑ ↓", "move in the text, then browse prompt history"),
            ("ctrl+x", "cut selection; otherwise copy the last answer"),
            (
                "ctrl+g",
                "edit in `editor`, $VISUAL or $EDITOR; errors keep the draft",
            ),
            ("ctrl+←/→, alt+←/→", "move by word"),
            ("ctrl+w, ctrl/alt+backspace", "delete the previous word"),
            ("alt+d, alt+delete", "delete the next word"),
            (
                "ctrl+v, alt+v",
                "paste clipboard text or file/image paths (never send)",
            ),
            ("editor: click / drag", "place caret / select draft text"),
            ("shift+arrows/home/end", "extend or shrink editor selection"),
            (
                "transcript: drag, 2/3-click",
                "select text, a word, a line; copies on release",
            ),
            (
                "query: paste",
                "paste into focused filters including Find, Sessions, Tasks, Models, Network, Agents and Help; preserve the draft",
            ),
        ],
    ),
    (
        "Navigation & Views",
        &[
            (
                "ctrl+o",
                "collapsed → all expanded → work groups only → collapsed; resets group overrides",
            ),
            (
                "ctrl+t",
                "collapse or show thinking with its original line breaks",
            ),
            ("ctrl+f", "find in the transcript"),
            (
                "pgup/pgdn, wheel",
                "scroll the transcript (alt+wheel faster)",
            ),
            (
                "home/end, ctrl+home/end",
                "top (home with an empty draft) · follow the end",
            ),
            (
                "ctrl+↑ ↓",
                "conversation: previous/next user message; skip Agent messages and delegated tasks",
            ),
            (
                "ctrl+left click",
                "open a conversation link with the system default handler",
            ),
            ("∴ thinking: click", "open or fold that thinking"),
            (
                "work group: click",
                "list a run's steps, then open a step's card; folds stay in place",
            ),
            (
                "f1",
                "open Help from composer or sidebar list/detail · type to filter · ctrl+u clear · ↑↓/pgup/pgdn scroll · tab down · f1/esc back",
            ),
            ("f4", "toggle dark / light theme from any view"),
            (
                "remote: /remote",
                "WSS/WS · c copy key · u copy url · s show/hide · r rotate generated key · ↑↓/jk, pgup/pgdn, home/end scroll · esc/q stop",
            ),
            (
                "/usage [overall|session]",
                "tab/shift+tab switch · Session agents: ←/→, [/], 0-9, a · r refresh current tab · c copy · ↑↓/pgup/pgdn scroll · esc/q/ctrl+c back",
            ),
            (
                "usage overall: k",
                "cycle models / keys / top sessions · ↑↓ select session, enter reveal/open · 1-5/t range · m metric · d include/exclude tasks",
            ),
            (
                "extension view: ↑↓ · j/k",
                "scroll JSON · pgup/pgdn page · home/end jump · esc/q close without cancelling sent operations",
            ),
            (
                "mermaid: arrows · s · c",
                "pan preview (pgup/pgdn page) · toggle source/diagram when available · copy source · esc back",
            ),
            (
                "tree: enter · tab · f/d",
                "select reply (bound remote: /fork) or edit prompt; cycle All/User/Replies; fork/duplicate",
            ),
            (
                "tree: ←/→ · / · c · g",
                "load adjacent page (home/end edges); filter this page; current anchor; original source",
            ),
            (
                "diff: tab · f5 · ctrl+y",
                "switch Git/Session · refresh · copy · ctrl+←/→ filters All/Inside/Outside in Session · pgup/pgdn, home/end scroll hunks",
            ),
            (
                "diff list: ↑↓ · →/enter",
                "select file · reveal selection or enter hunks · type to filter paths · esc back",
            ),
            (
                "diff detail: ↑↓/jk · r · c",
                "scroll hunks · refresh · copy · ←/esc/q return to list",
            ),
        ],
    ),
    (
        "Sessions, Agents & Tasks",
        &[
            (
                "ctrl+r, /sessions",
                "toggle the sessions sidebar from any view; right pane runs the full Ctrl+E conversation engine",
            ),
            (
                "sessions: type · ↑↓ · ⇧tab",
                "filter by title, preview or ID (ctrl+u clears) · switch active session · cycle All/Active/Recently; →/tab focuses transcript",
            ),
            (
                "sessions: enter · ctrl+e",
                "focus right composer (all /commands, @files, approvals & shortcuts) · close sidebar staying on selected session; ctrl+b tasks",
            ),
            (
                "sessions detail: ↑↓ · ←/esc",
                "scroll (jk, pgup/pgdn) · fold (ctrl+o / ctrl+t) · return to list",
            ),
            (
                "sessions draft: enter · esc",
                "steer (alt+enter follow-up) · / commands · close completion or return to list",
            ),
            ("ctrl+l", "model"),
            ("ctrl+p, shift+ctrl+p", "next or previous model"),
            ("shift+tab", "cycle the reasoning level"),
            (
                "ctrl+b, /tasks",
                "toggle tasks · type to filter · ⇧tab cycles All/Active/Recently · →/tab read · enter compose or approve · ctrl+e full view (esc returns)",
            ),
            (
                "sidebar: ctrl+i / ctrl+y",
                "list/detail only: open selected Inbox / copy task text or session answer (else ID) · tasks ctrl+g jumps to origin · composer ctrl+g edits externally, ctrl+y redoes",
            ),
            (
                "async task: click",
                "click a dispatched agent row to inspect and message that child in Ctrl+B",
            ),
            (
                "tasks: alt+x / ctrl+t",
                "interrupt the selected child’s turn (keeps queue) / toggle thinking visibility in list or detail",
            ),
            (
                "sessions: ctrl+n / ctrl+d",
                "rename inline (enter saves, esc cancels) / review deleting the selected session (y confirms)",
            ),
            (
                "agents: enter / n",
                "preview switching this Session to another Agent / start a new session (ctrl+n while filtering)",
            ),
            (
                "agents: ctrl+d / y",
                "review the selected Agent and its child sessions / delete that captured set",
            ),
        ],
    ),
    (
        "Interactions",
        &[
            (
                "approval: y / n, enter",
                "↑↓ select · after 250 ms: allow / deny, or plain enter for the selected answer · esc denies immediately",
            ),
            (
                "apply_patch: ←/→",
                "review more paths in a multi-file approval",
            ),
        ],
    ),
];

/// Width of the key column; a description wraps in what is left.
const KEY_COLUMN: usize = 28;

/// Below this the description goes under its key instead of beside it.
const SIDE_BY_SIDE: usize = KEY_COLUMN + 24;

fn push_section<'a>(
    out: &mut Vec<Line<'static>>,
    title: &str,
    rows: impl IntoIterator<Item = (Cow<'a, str>, &'a str)>,
    filter: &str,
    styles: Styles,
    width: usize,
) {
    let mut matched = rows
        .into_iter()
        .filter(|(key, action)| {
            filter.is_empty()
                || key.to_lowercase().contains(filter)
                || action.to_lowercase().contains(filter)
        })
        .peekable();
    if matched.peek().is_none() {
        return;
    }
    if !out.is_empty() {
        out.push(Line::from(""));
    }
    out.push(chrome::section_header(title, styles));
    for (key, action) in matched {
        chrome::push_kv_row(
            out,
            &key,
            action,
            KEY_COLUMN,
            SIDE_BY_SIDE,
            width,
            styles.accent(),
            styles.text(),
        );
    }
}

/// The grouped key tables, then the commands, wrapped to `width`.
pub fn lines(
    commands: &[Command<'static>],
    styles: Styles,
    width: usize,
    filter: &str,
) -> Vec<Line<'static>> {
    let filter = filter.to_lowercase();
    let mut lines = Vec::new();
    for &(category, rows) in KEYS {
        push_section(
            &mut lines,
            category,
            rows.iter()
                .map(|&(key, action)| (Cow::Borrowed(key), action)),
            &filter,
            styles,
            width,
        );
    }
    push_section(
        &mut lines,
        "Commands",
        commands.iter().map(|command| {
            (
                Cow::Owned(format!("/{}", command.name)),
                command.description,
            )
        }),
        &filter,
        styles,
        width,
    );
    if lines.is_empty() {
        lines.push(chrome::styled(
            "No matching keys or commands · ctrl+u clears filter",
            styles.dim(),
        ));
    }
    lines
}

pub fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    commands: &[Command<'static>],
    scroll: &mut usize,
    filter: &str,
    selection: Option<crate::app::selection::Drag>,
) -> crate::app::selection::ViewSurface {
    let content_w = usize::from(area.width.saturating_sub(2)).max(1);
    let lines = lines(commands, styles, content_w, filter);
    let rows = usize::from(
        area.height
            .saturating_sub(super::top_chrome_rows(area.height) + 3),
    );
    let start = (*scroll).min(lines.len().saturating_sub(rows));
    let position = format!(
        "lines {}–{} of {}",
        start + 1,
        (start + rows).min(lines.len()),
        lines.len()
    );
    let mut hints = vec![("type", "filter")];
    if !filter.is_empty() {
        hints.push(("ctrl+u", "clear"));
    }
    if lines.len() > rows {
        hints.push(("↑↓/pgup/pgdn", position.as_str()));
    }
    hints.push(("esc", "back"));
    let (clamped, _, surface) = super::page::render(
        frame,
        area,
        styles,
        super::page::Page {
            title: "Help",
            hints: &hints,
            filter: Some((filter, "type to filter keys & commands…")),
            lines: &lines,
            scroll: *scroll,
            selection,
        },
    );
    *scroll = clamped;
    surface
}

#[cfg(test)]
mod tests {
    use super::super::capture;
    use super::*;
    use crate::app::commands::COMMANDS;
    use crate::ui::theme::Palette;
    use crate::wrap::width as cells;

    fn styles() -> Styles {
        Styles::of(Palette::dark())
    }

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(Line::to_string).collect()
    }

    #[test]
    fn help_lists_every_key_row_and_command() {
        let text = text(&lines(COMMANDS, styles(), 80, "")).join("\n");
        assert!(text.contains("CONVERSATION & QUEUE"), "{text}");
        assert!(text.contains("COMMANDS"), "{text}");
        assert!(text.contains("ctrl+f"), "{text}");
        assert!(text.contains("copy selection"), "{text}");
        assert!(text.contains("editor: click / drag"), "{text}");
        assert!(text.contains("shift+arrows"), "{text}");
        assert!(text.contains("/compact"), "{text}");
        assert!(text.contains("Compact the session context now"), "{text}");
    }

    #[test]
    fn focused_shortcuts_are_searchable_and_render_in_help() {
        for (query, expected) in [
            ("/<EXTENSION>", "[args]"),
            ("//", "literal"),
            ("f8:", "resend"),
            ("work groups only", "ctrl+o"),
            ("ctrl+k", "line start"),
            ("usage overall", "top sessions"),
            ("diff list", "filter paths"),
            ("diff detail", "return to list"),
            ("sidebar:", "ctrl+i"),
            ("250 ms", "approval"),
            ("mermaid", "copy source"),
            ("extension view", "scroll JSON"),
        ] {
            let rows = capture(
                |frame| {
                    let _ = render(frame, frame.area(), styles(), COMMANDS, &mut 0, query, None);
                },
                100,
                16,
            );
            let screen = rows.join(" ");
            assert!(screen.contains(expected), "{query}: {screen}");
            assert!(!screen.contains("send, or steer"), "{query}: {screen}");
        }
    }

    #[test]
    fn help_finds_session_and_agent_shortcuts_by_key_or_action() {
        for query in ["ctrl+n", "rename", "ctrl+d"] {
            let matches = text(&lines(COMMANDS, styles(), 80, query)).join("\n");
            assert!(matches.contains("sessions: ctrl+n / ctrl+d"), "{matches}");
            assert!(matches.contains("rename inline"), "{matches}");
            assert_eq!(matches.contains("agents: ctrl+d / y"), query == "ctrl+d");
        }
    }

    #[test]
    fn help_matches_displayed_commands_in_catalog_order() {
        let all = text(&lines(COMMANDS, styles(), 80, "/"));
        let mut rows = all.iter().skip_while(|line| !line.contains("COMMANDS"));
        for command in COMMANDS {
            let name = format!("/{}", command.name);
            assert!(rows.any(|row| row.split_whitespace().next() == Some(name.as_str())));
        }
        for query in ["compact", "/CoMp"] {
            let matches = text(&lines(COMMANDS, styles(), 80, query));
            assert!(matches.iter().any(|row| row.starts_with("/compact ")));
        }
    }

    #[test]
    fn help_scrolling_shows_a_later_window_and_where_it_is() {
        let total = lines(COMMANDS, styles(), 78, "").len();
        let shot = |mut scroll| {
            capture(
                |frame| {
                    let _ = render(
                        frame,
                        frame.area(),
                        styles(),
                        COMMANDS,
                        &mut scroll,
                        "",
                        None,
                    );
                },
                80,
                12,
            )
        };
        let text = shot(5);
        assert!(text[0].starts_with("← Help"), "{:?}", text[0]);
        assert!(text[1].starts_with("──"), "{:?}", text[1]);
        assert!(
            text[2].starts_with("Filter: type to filter"),
            "{:?}",
            text[2]
        );
        assert!(!text.join("\n").contains("send, or steer"), "{text:?}");
        assert!(
            text[11].contains(&format!("lines 6–12 of {total}")),
            "{:?}",
            text[11]
        );
        // Scrolling past the end stops at the last window.
        let last = shot(999);
        assert!(
            last[11].contains(&format!("lines {}–{total} of {total}", total - 6)),
            "{:?}",
            last[11]
        );
    }

    #[test]
    fn narrow_help_wraps_without_losing_a_word() {
        let words = |rows: &[String]| -> Vec<String> {
            rows.iter()
                .flat_map(|row| row.split_whitespace().map(str::to_owned))
                .collect()
        };
        let mut expected = Vec::new();
        for &(category, rows) in KEYS {
            expected.extend(words(&[category.to_uppercase()]));
            for &(keys, action) in rows {
                expected.extend(words(&[keys.to_owned(), action.to_owned()]));
            }
        }
        expected.push("COMMANDS".to_owned());
        for command in COMMANDS {
            expected.extend(words(&[
                format!("/{}", command.name),
                command.description.to_owned(),
            ]));
        }
        for width in [30, 50, 60, 80] {
            let rows = text(&lines(COMMANDS, styles(), width, ""));
            assert_eq!(words(&rows), expected, "width {width}");
            for row in &rows {
                assert!(cells(row) <= width, "{row:?} at width {width}");
            }
        }
    }
}
