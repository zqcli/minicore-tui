//! The help view: the key table, then the slash commands.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::commands::Command;

use crate::ui::chrome;
use crate::ui::theme::Styles;
use crate::wrap::wrap;

struct KeyRow {
    category: &'static str,
    keys: &'static str,
    action: &'static str,
}

const KEYS: &[KeyRow] = &[
    KeyRow {
        category: "Conversation & Queue",
        keys: "enter",
        action: "send, or steer while a turn runs",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "alt+enter, ctrl+enter",
        action: "send a follow-up; wait for a new turn while busy",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "macOS: option+return",
        action: "follow-up; enable Option as Meta / +Esc in the terminal profile",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "shift+enter, ctrl+j",
        action: "newline",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "esc",
        action: "close the innermost popup or view, clear selection, or return to the previous conversation or workspace; clears an idle draft (ctrl+z restores)",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "alt+x",
        action: "interrupt the active or inspected session’s turn or compaction (keeps queue); also available as /stop",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "alt+↑",
        action: "recall queued messages into the draft",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "/",
        action: "command palette (at draft start)",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "extension command",
        action: "/<extension>:<command> [args] · unavailable commands stay in the draft",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "F6 · local panels",
        action: "/<ext>:ui:<panel_id> [arg] · F6 switches to Agent or closes a modal",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "//",
        action: "send a literal leading slash, e.g. //stop sends /stop as text",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "/command, /cmd",
        action: "browse prompt templates; enter/tab fills /cmd name without sending",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "@",
        action: "file browser: filter, folders or absolute path",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "f8",
        action: "review local inputs · ↑/↓ or tab select · c copy · esc/q close · no automatic retry",
    },
    KeyRow {
        category: "Conversation & Queue",
        keys: "f8: enter/e · r · d",
        action: "once no longer sending: edit then enter to preview · review resend · review forget · y confirms, n/esc/enter cancels; a fresh ID may duplicate a message",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+c",
        action: "copy selection; otherwise clear, twice to quit",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+d",
        action: "delete after the cursor; quit when the composer is empty",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "delete · ctrl+z / ctrl+y",
        action: "delete as one edit · undo / redo, including paste chips",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+a / ctrl+e",
        action: "composer: move to line start / end",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+u / ctrl+k",
        action: "composer: delete to line start / end",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "↑ ↓",
        action: "move in the text, then browse prompt history",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+x",
        action: "cut selection; otherwise copy the last answer",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+g",
        action: "edit in `editor`, $VISUAL or $EDITOR; errors keep the draft",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+←/→, alt+←/→",
        action: "move by word",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+w, ctrl/alt+backspace",
        action: "delete the previous word",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "alt+d, alt+delete",
        action: "delete the next word",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "ctrl+v, alt+v",
        action: "paste clipboard text or file/image paths (never send)",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "editor: click / drag",
        action: "place caret / select draft text",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "shift+arrows/home/end",
        action: "extend or shrink editor selection",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "transcript: drag, 2/3-click",
        action: "select text, a word, a line; copies on release",
    },
    KeyRow {
        category: "Editing & Clipboard",
        keys: "query: paste",
        action: "paste into focused filters including Find, Sessions, Tasks, Models, Network, Agents and Help; preserve the draft",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "ctrl+o",
        action: "collapsed → all expanded → work groups only → collapsed; resets group overrides",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "ctrl+t",
        action: "collapse or show thinking with its original line breaks",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "ctrl+f",
        action: "find in the transcript",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "pgup/pgdn, wheel",
        action: "scroll the transcript (alt+wheel faster)",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "home/end, ctrl+home/end",
        action: "top (home with an empty draft) · follow the end",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "ctrl+↑ ↓",
        action: "conversation: previous/next user message; skip Agent messages and delegated tasks",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "ctrl+left click",
        action: "open a conversation link with the system default handler",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "∴ thinking: click",
        action: "open or fold that thinking",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "work group: click",
        action: "list a run's steps, then open a step's card; folds stay in place",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "f1",
        action: "open Help from composer or sidebar list/detail · type to filter · ctrl+u clear · ↑↓/pgup/pgdn scroll · tab down · f1/esc back",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "f4",
        action: "toggle dark / light theme from any view",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "remote: /remote",
        action: "WSS/WS · c copy key · u copy url · s show/hide · r rotate generated key · ↑↓/jk, pgup/pgdn, home/end scroll · esc/q stop",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "/usage [overall|session]",
        action: "tab/shift+tab switch · Session agents: ←/→, [/], 0-9, a · r refresh current tab · c copy · ↑↓/pgup/pgdn scroll · esc/q/ctrl+c back",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "usage overall: k",
        action: "cycle models / keys / top sessions · ↑↓ select session, enter reveal/open · 1-5/t range · m metric · d include/exclude tasks",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "extension view: ↑↓ · j/k",
        action: "scroll JSON · pgup/pgdn page · home/end jump · esc/q close without cancelling sent operations",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "mermaid: arrows · s · c",
        action: "pan preview (pgup/pgdn page) · toggle source/diagram when available · copy source · esc back",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "tree: enter · tab · f/d",
        action: "select reply or edit prompt; cycle All/User/Replies view; fork/duplicate",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "tree: ←/→ · / · c · g",
        action: "load adjacent page (home/end edges); filter this page; current anchor; original source",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "diff: tab · f5 · ctrl+y",
        action: "switch Git/Session · refresh · copy · ctrl+←/→ filters All/Inside/Outside in Session · pgup/pgdn, home/end scroll hunks",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "diff list: ↑↓ · →/enter",
        action: "select file · reveal selection or enter hunks · type to filter paths · esc back",
    },
    KeyRow {
        category: "Navigation & Views",
        keys: "diff detail: ↑↓/jk · r · c",
        action: "scroll hunks · refresh · copy · ←/esc/q return to list",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "ctrl+r, /sessions",
        action: "toggle the sessions sidebar from any view; right pane runs the full Ctrl+E conversation engine",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "sessions: type · ↑↓ · ⇧tab",
        action: "filter by title, preview or ID (ctrl+u clears) · switch active session · cycle All/Active/Recently; →/tab focuses transcript",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "sessions: enter · ctrl+e",
        action: "focus right composer (all /commands, @files, approvals & shortcuts) · close sidebar staying on selected session; ctrl+b tasks",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "sessions detail: ↑↓ · ←/esc",
        action: "scroll (jk, pgup/pgdn) · fold (ctrl+o / ctrl+t) · return to list",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "sessions draft: enter · esc",
        action: "steer (alt+enter follow-up) · / commands · close completion or return to list",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "ctrl+l",
        action: "model",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "ctrl+p, shift+ctrl+p",
        action: "next or previous model",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "shift+tab",
        action: "cycle the reasoning level",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "ctrl+b, /tasks",
        action: "toggle tasks · type to filter · ⇧tab cycles All/Active/Recently · →/tab read · enter compose or approve · ctrl+e full view (esc returns)",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "sidebar: ctrl+i / ctrl+y",
        action: "list/detail only: open selected Inbox / copy task text or session answer (else ID) · tasks ctrl+g jumps to origin · composer ctrl+g edits externally, ctrl+y redoes",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "async task: click",
        action: "click a dispatched agent row to inspect and message that child in Ctrl+B",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "tasks: alt+x / ctrl+t",
        action: "interrupt the selected child’s turn (keeps queue) / toggle thinking visibility in list or detail",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "sessions: ctrl+n / ctrl+d",
        action: "rename inline (enter saves, esc cancels) / review deleting the selected session (y confirms)",
    },
    KeyRow {
        category: "Sessions, Agents & Tasks",
        keys: "agents: ctrl+d / y",
        action: "review the selected Agent and its child sessions / delete that captured set",
    },
    KeyRow {
        category: "Interactions",
        keys: "approval: y / n, enter",
        action: "↑↓ select · after 250 ms: allow / deny, or plain enter for the selected answer · esc denies immediately",
    },
    KeyRow {
        category: "Interactions",
        keys: "apply_patch: ←/→",
        action: "review more paths in a multi-file approval",
    },
];

/// Width of the key column; a description wraps in what is left.
const KEY_COLUMN: usize = 28;

/// Below this the description goes under its key instead of beside it.
const SIDE_BY_SIDE: usize = KEY_COLUMN + 24;

/// One key or command and its description: side by side with a hanging indent
/// when `width` allows, else the description wrapped under the key.
fn entry(key: String, action: &str, styles: Styles, width: usize) -> Vec<Line<'static>> {
    let key = Span::styled(format!("{key:<KEY_COLUMN$}"), styles.accent());
    if width >= SIDE_BY_SIDE {
        let mut rows = wrap(action, width - KEY_COLUMN).into_iter();
        let first = rows.next().unwrap_or_default();
        let mut lines = vec![Line::from(vec![key, Span::styled(first, styles.text())])];
        lines.extend(rows.map(|row| {
            Line::from(vec![
                Span::raw(" ".repeat(KEY_COLUMN)),
                Span::styled(row, styles.text()),
            ])
        }));
        return lines;
    }
    let mut lines = vec![Line::from(Span::styled(
        key.content.trim_end().to_owned(),
        styles.accent(),
    ))];
    lines.extend(
        wrap(action, width.saturating_sub(2).max(1))
            .into_iter()
            .map(|row| Line::from(Span::styled(format!("  {row}"), styles.text()))),
    );
    lines
}

/// The grouped key tables, then the commands, wrapped to `width`.
pub fn lines(
    commands: &[Command<'static>],
    styles: Styles,
    width: usize,
    filter: &str,
) -> Vec<Line<'static>> {
    let filter = filter.to_lowercase();
    let wanted = |a: &str, b: &str| {
        filter.is_empty()
            || a.to_lowercase().contains(&filter)
            || b.to_lowercase().contains(&filter)
    };
    let mut lines = Vec::new();
    for category in KEYS.chunk_by(|a, b| a.category == b.category) {
        let mut matched = category
            .iter()
            .filter(|row| wanted(row.keys, row.action))
            .peekable();
        if matched.peek().is_none() {
            continue;
        }
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(chrome::section_header(category[0].category, styles));
        for row in matched {
            lines.extend(entry(row.keys.to_owned(), row.action, styles, width));
        }
    }
    let mut matched_commands = commands
        .iter()
        .map(|command| (format!("/{}", command.name), command.description))
        .filter(|(name, description)| wanted(name, description))
        .peekable();
    if matched_commands.peek().is_some() {
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(chrome::section_header("Commands", styles));
        for (name, description) in matched_commands {
            lines.extend(entry(name, description, styles, width));
        }
    }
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
        let mut previous = "";
        for row in KEYS {
            if row.category != previous {
                expected.extend(words(&[row.category.to_uppercase()]));
                previous = row.category;
            }
            expected.extend(words(&[row.keys.to_owned(), row.action.to_owned()]));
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
