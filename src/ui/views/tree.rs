//! A virtualized branch picker. Only visible rows are formatted each frame.

use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
};

use crate::app::overlay::short_session_id;
use crate::wrap::{truncate, wrap};
use crate::{
    app::tree::{RowKind, TreeMode, TreeState},
    ui::theme::Styles,
};

pub fn render(frame: &mut Frame, area: Rect, styles: Styles, tree: &mut TreeState) {
    tree.area = Rect::default();
    if area.is_empty() {
        return;
    }
    let hints: &[(&str, &str)] = if tree.pending {
        &[("", "Waiting for Host")]
    } else if tree.loading {
        &[("esc", "cancel loading")]
    } else if tree.filtering {
        &[("type", "filter"), ("enter", "done"), ("esc", "clear")]
    } else if area.width < 80 {
        &[
            ("↑↓", "move"),
            ("←→", "page"),
            ("enter", "select"),
            ("/", "filter"),
            ("esc", "back"),
        ]
    } else {
        &[
            ("↑↓", "move"),
            ("enter", "select"),
            ("f/d", "fork/duplicate"),
            ("/", "filter"),
            ("c", "current"),
            ("g", "source"),
            ("esc", "back"),
        ]
    };
    super::chrome(frame, area, styles, tree.mode.title(), hints);
    let mut y = area.y + 1;
    let bottom = area.bottom().saturating_sub(1);
    let mut line = |y, text: String, style| {
        frame
            .buffer_mut()
            .set_line(area.x, y, &Line::styled(text, style), area.width);
    };
    if y < bottom {
        line(
            y,
            format!(
                "{} · Turns {}–{} · ● current anchor",
                short_session_id(tree.target.session_id.as_str()),
                if tree.turn_count == 0 {
                    0
                } else {
                    tree.start_offset + 1
                },
                tree.start_offset + tree.turn_count as u64
            ),
            styles.meta(),
        );
        y += 1;
    }
    if let Some(source) = &tree.source
        && y < bottom
    {
        line(
            y,
            format!(
                "Copied from {} @ {} · g opens original",
                short_session_id(source.session.session_id.as_str()),
                source
                    .turn_id
                    .as_ref()
                    .map_or("root", |id| short_session_id(id.as_str()))
            ),
            styles.accent(),
        );
        y += 1;
    }
    if let Some(parent) = &tree.parent
        && y < bottom
    {
        line(
            y,
            format!(
                "Tree parent {}",
                short_session_id(parent.session_id.as_str())
            ),
            styles.dim(),
        );
        y += 1;
    }
    if (tree.filtering || !tree.filter.is_empty()) && y < bottom {
        line(
            y,
            format!(
                "Filter this page: {}{}",
                tree.filter,
                if tree.filtering { "▏" } else { "" }
            ),
            styles.accent(),
        );
        y += 1;
    }
    if tree.loading || tree.pending || tree.error.is_some() {
        let (text, style) = if let Some(error) = &tree.error {
            (
                format!("{error} · r refreshes without repeating the action"),
                styles.failure(),
            )
        } else if tree.pending {
            ("Applying history action…".into(), styles.accent())
        } else {
            (
                "Loading history page… · esc cancels".to_owned(),
                styles.dim(),
            )
        };
        for text in wrap(&text, usize::from(area.width.max(1)))
            .into_iter()
            .take(usize::from(bottom.saturating_sub(y)))
        {
            line(y, text, style);
            y += 1;
        }
        return;
    }
    if tree.visible.is_empty() {
        if y < bottom {
            line(
                y,
                "No match on this page · ←/→ page · / filter".into(),
                styles.dim(),
            );
        }
        return;
    }
    let detail_height = bottom.saturating_sub(y).min(5);
    let height = bottom.saturating_sub(y).saturating_sub(detail_height);
    tree.area = Rect::new(area.x, y, area.width, height);
    let selected = tree.selected.min(tree.visible.len() - 1);
    tree.first = selected
        .saturating_sub(usize::from(height) / 2)
        .min(tree.visible.len().saturating_sub(usize::from(height)));
    for (position, &index) in tree
        .visible
        .iter()
        .enumerate()
        .skip(tree.first)
        .take(usize::from(height))
    {
        let row = &tree.rows[index];
        let indent = row.depth.saturating_mul(2).min(usize::from(area.width) / 3);
        let branch = if row.depth == 0 {
            ""
        } else if row.depth * 2 > indent {
            "… "
        } else {
            "  "
        };
        let role = match row.kind {
            RowKind::Root => "",
            RowKind::User => "you: ",
            RowKind::Assistant => "assistant: ",
        };
        let prefix = format!(
            "{}{}{}{}",
            if row.current { "● " } else { "  " },
            " ".repeat(indent),
            branch,
            role
        );
        let room = usize::from(area.width).saturating_sub(crate::wrap::width(&prefix));
        let preview = row.text.split_whitespace().collect::<Vec<_>>().join(" ");
        let style = if position == selected {
            styles.selection()
        } else if row.current {
            styles.accent()
        } else {
            styles.text()
        };
        let display = Line::from(vec![
            Span::styled(prefix, style),
            Span::styled(truncate(&preview, room), style),
        ]);
        frame.buffer_mut().set_line(
            area.x,
            y + (position - tree.first) as u16,
            &display,
            area.width,
        );
    }
    y += height;
    if let Some(row) = tree.current()
        && y < bottom
    {
        let parent = row
            .parent
            .as_ref()
            .map_or("root", |id| short_session_id(id.as_str()));
        let turn = row
            .turn_id
            .as_ref()
            .map_or("root", |id| short_session_id(id.as_str()));
        frame.buffer_mut().set_line(
            area.x,
            y,
            &Line::styled(
                format!("Turn {turn} · parent {parent} · chronological page"),
                styles.meta(),
            ),
            area.width,
        );
        y += 1;
        if y >= bottom {
            return;
        }
        let hint = match (tree.mode, row.kind) {
            (TreeMode::Browse, RowKind::User) => {
                "Enter: return before this prompt and edit it. Nothing is sent."
            }
            (TreeMode::Browse, _) => {
                "Enter: continue here. Other branches remain. Files are not reverted."
            }
            (TreeMode::Fork, _) => "Enter: copy this route into an independent child Session.",
            (TreeMode::Duplicate, _) => {
                "Enter: copy this route into an independent sibling Session."
            }
        };
        frame
            .buffer_mut()
            .set_line(area.x, y, &Line::styled(hint, styles.meta()), area.width);
        y += 1;
        for text in wrap(&row.text, usize::from(area.width.max(1)))
            .into_iter()
            .take(usize::from(bottom.saturating_sub(y)))
        {
            frame
                .buffer_mut()
                .set_line(area.x, y, &Line::styled(text, styles.dim()), area.width);
            y += 1;
        }
    }
}
