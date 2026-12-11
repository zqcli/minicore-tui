use std::path::Path;

use ratatui::text::{Line, Span};

use super::COMPLETION_ROWS;
use crate::app::App;
use crate::app::workspace::{WorkspacePicker, WorkspaceRow, display_path, looks_like_path};
use crate::ui::blocks::plural;
use crate::ui::panel::{
    Cell, ColumnSpec, FilterBar, FooterItem, Row, Sheet, Tone, elide_path_left, truncate,
};
use crate::ui::theme::Styles;

pub(super) fn workspace_sheet(
    app: &App,
    picker: &WorkspacePicker,
    selected: usize,
    styles: Styles,
) -> Sheet {
    let active = app.active_workspace_path();
    let browsing_label = if picker.directory.is_empty() {
        "—".to_owned()
    } else {
        display_path(&picker.directory)
    };
    let mut header_spans = vec![
        Span::styled("  Dir ", styles.meta()),
        Span::styled(elide_path_left(&browsing_label, 58), styles.text()),
    ];
    if let Some(cur) = active
        && cur != picker.directory
    {
        let cur_name = Path::new(cur)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| elide_path_left(&display_path(cur), 20));
        header_spans.push(Span::styled(" · Current ", styles.meta()));
        header_spans.push(Span::styled(truncate(&cur_name, 20), styles.accent()));
    }
    let mut body = vec![Line::from(header_spans)];

    if let Some(name) = &picker.creating {
        body.push(Line::from(vec![
            Span::styled("  New folder: ", styles.accent()),
            Span::styled(crate::wrap::sanitize(name).into_owned(), styles.text()),
            Span::styled("▌", styles.accent()),
        ]));
        let mut sheet = Sheet::new("Workspace · New folder")
            .body(body)
            .status(if picker.pending.is_some() {
                "Creating…".to_owned()
            } else {
                "mkdir".to_owned()
            })
            .footer(vec![
                FooterItem::key("enter", "create"),
                FooterItem::key("esc", "cancel"),
            ]);
        if let Some(error) = &picker.error {
            sheet = sheet.notes(vec![Line::styled(
                format!("  {}", crate::wrap::sanitize(error)),
                styles.failure(),
            )]);
        }
        return sheet;
    }

    let entries = picker.rows();
    let total = entries.len();
    let selected = selected.min(total.saturating_sub(1));
    let window = crate::app::picker::window(selected, total, COMPLETION_ROWS);
    let current_cell = || {
        if active == Some(picker.directory.as_str()) {
            Cell::with_glyph("● ", Tone::Accent, "current", Tone::Dim)
        } else {
            Cell::new("select dir", Tone::Dim)
        }
    };
    // Only the first row's current-directory cell can exceed six columns.
    let kind_width = if matches!(entries.first(), Some(WorkspaceRow::CurrentDir(_))) {
        current_cell().display_width()
    } else {
        6
    };
    let rows = entries[window.clone()]
        .iter()
        .map(|row| {
            let (label, args, kind_cell) = match row {
                WorkspaceRow::CurrentDir(path) => {
                    let name = Path::new(path)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(path);
                    (format!(". ({name})"), String::new(), current_cell())
                }
                WorkspaceRow::ParentDir(_) => (
                    "../".into(),
                    String::new(),
                    Cell::new("parent", Tone::Faint),
                ),
                WorkspaceRow::Folder(entry) => (
                    format!("{}/", entry.name),
                    String::new(),
                    Cell::new("folder", Tone::Faint),
                ),
                WorkspaceRow::Recent(path) | WorkspaceRow::Root(path) => {
                    let display = display_path(path);
                    let leaf = Path::new(path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| elide_path_left(&display, 28));
                    let parent_hint = elide_path_left(&display, 36);
                    let args = if parent_hint == leaf {
                        String::new()
                    } else {
                        parent_hint
                    };
                    let tag = if matches!(row, WorkspaceRow::Recent(_)) {
                        "recent"
                    } else {
                        "root"
                    };
                    (leaf, args, Cell::new(tag, Tone::Dim))
                }
            };
            Row::new(label, "")
                .args(args)
                .mark(!matches!(row, WorkspaceRow::ParentDir(_)) && active == Some(row.path()))
                .cells(vec![kind_cell])
        })
        .collect();
    let status = if picker.pending.is_some() {
        "Loading…".into()
    } else {
        plural(total as u64, "directory")
    };
    let title = if app.resident.current().is_some() {
        "Workspace"
    } else {
        "Workspace (new session)"
    };
    let mut footer = vec![
        FooterItem::key("↑↓", "select"),
        FooterItem::key("→", "open"),
        FooterItem::key("←", "parent"),
        FooterItem::key("enter", "apply"),
        FooterItem::key("ctrl+n", "mkdir"),
        FooterItem::key("ctrl+d", "clear"),
        FooterItem::key("esc", "close"),
    ];
    if !picker.list.filter.is_empty() {
        footer.insert(footer.len() - 1, FooterItem::key("ctrl+u", "clear filter"));
    }

    let mut sheet = Sheet::new(title)
        .columns(vec![ColumnSpec::right(kind_width, kind_width, 38, 3)])
        .max_rows(COMPLETION_ROWS)
        .status(status)
        .filter_bar(
            FilterBar::filter(&picker.list.filter, true)
                .placeholder("type to filter or enter a path…"),
        )
        .body(body)
        .footer(footer);

    if let Some(error) = &picker.error {
        sheet = sheet.notes(vec![Line::styled(
            format!("  {}", crate::wrap::sanitize(error)),
            styles.failure(),
        )]);
    } else if looks_like_path(&picker.list.filter) {
        sheet = sheet.notes(vec![Line::styled(
            "  Enter to apply this path · Tab/→ to browse",
            styles.dim(),
        )]);
    } else if total == 0 && picker.pending.is_none() {
        sheet = sheet.notes(vec![Line::styled(
            "  No matching directories · type a path (e.g. ~/project) to jump",
            styles.dim(),
        )]);
    }
    sheet
        .windowed_rows(rows, window.start, total)
        .selected((total > 0).then_some(selected))
}
