//! Non-fullscreen adaptive `pi`-style conversation tree sheet.
//! Renders in the bottom slot (like `/sessions`), keeping the live transcript
//! visible above while showing true in-page DFS branches (`├─`, `└─`, `│`, `┆`),
//! active-path highlighting, and `Tab` view filter modes (`All`/`User`/`Replies`).

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
};

use crate::app::overlay::short_session_id;
use crate::app::scrollbar;
use crate::app::tree::{RowBranch, RowKind, TreeFilter, TreeMode, TreeState};
use crate::ui::chrome as ui_chrome;
use crate::ui::panel;
use crate::ui::theme::Styles;
use crate::wrap::{truncate, width, wrap};

/// Computes the adaptive height of the non-fullscreen tree sheet so it leaves
/// the upper transcript visible while giving branches comfortable vertical room.
pub fn sheet_height(tree: &TreeState, room: u16, screen_height: u16) -> u16 {
    if room == 0 {
        return 0;
    }
    let provenance = u16::from(tree.source.is_some() || tree.parent.is_some());
    // Top rule (1) + filter/tabs (1) + provenance (0..1) + blank gap & detail (2) + bottom rule (1).
    let chrome = 5 + provenance;
    let desired_list = if tree.loading || tree.pending || tree.error.is_some() {
        2
    } else {
        tree.visible.len().clamp(3, 14) as u16
    };
    let cap = ((u32::from(screen_height) * 60) / 100).clamp(12, 22) as u16;
    let target = (chrome + desired_list).min(cap);
    // On short terminals (<20 rows), allow using available room so rows stay usable.
    if screen_height < 20 {
        (chrome + desired_list).min(room)
    } else {
        target.min(room)
    }
}

pub fn render(frame: &mut Frame, area: Rect, styles: Styles, tree: &mut TreeState) {
    tree.sheet_area = area;
    tree.area = Rect::default();
    tree.mode_tabs.clear();
    if area.is_empty() {
        return;
    }

    let range_start = if tree.turn_count == 0 {
        0
    } else {
        tree.start_offset + 1
    };
    let range_end = tree.start_offset + tree.turn_count as u64;
    let title = tree.mode.title();
    let status = if tree.visible.is_empty() {
        format!(
            "{} · Turns {}–{}",
            short_session_id(tree.target.session_id.as_str()),
            range_start,
            range_end
        )
    } else {
        format!(
            "Turns {}–{} · {} of {}",
            range_start,
            range_end,
            tree.selected.min(tree.visible.len() - 1) + 1,
            tree.visible.len()
        )
    };

    let cells = usize::from(area.width);
    let buf = frame.buffer_mut();
    buf.set_line(
        area.x,
        area.y,
        &panel::title_border(title, Some(&status), styles, cells),
        area.width,
    );

    if area.height == 1 {
        return;
    }

    let hints = footer_hints(tree, area.width);
    let bottom = area.bottom() - 1;
    buf.set_line(
        area.x,
        bottom,
        &panel::hint_border(&hints, styles, cells),
        area.width,
    );

    let mut y = area.y + 1;
    if y >= bottom {
        return;
    }

    // Unified filter bar + right-aligned view mode tabs ([All] User Replies),
    // matching `panel.rs`'s top-of-sheet search position with no extra divider rule.
    if y < bottom {
        render_filter_and_tabs(frame, Rect::new(area.x, y, area.width, 1), styles, tree);
        y += 1;
    }

    // Optional copy provenance & hierarchy parent line (distinct facts, in `body` position).
    let buf = frame.buffer_mut();
    if let Some(source) = &tree.source
        && y < bottom
    {
        let anchor = source
            .turn_id
            .as_ref()
            .map_or("root", |id| short_session_id(id.as_str()));
        let mut spans = vec![
            Span::raw("  "),
            Span::styled(
                format!(
                    "Copied from {} @ {}",
                    short_session_id(source.session.session_id.as_str()),
                    anchor
                ),
                styles.accent(),
            ),
            Span::styled(" · g source", styles.dim()),
        ];
        if let Some(parent) = &tree.parent {
            spans.push(Span::styled(
                format!(
                    " · Tree parent {}",
                    short_session_id(parent.session_id.as_str())
                ),
                styles.meta(),
            ));
        }
        buf.set_line(area.x, y, &Line::from(spans), area.width);
        y += 1;
    } else if let Some(parent) = &tree.parent
        && y < bottom
    {
        buf.set_line(
            area.x,
            y,
            &Line::styled(
                format!(
                    "  Tree parent {}",
                    short_session_id(parent.session_id.as_str())
                ),
                styles.meta(),
            ),
            area.width,
        );
        y += 1;
    }

    if tree.loading || tree.pending || tree.error.is_some() {
        let (text, style) = if let Some(error) = &tree.error {
            (
                format!("  {error} · r refreshes without repeating the action"),
                styles.failure(),
            )
        } else if tree.pending {
            ("  Applying history action…".into(), styles.accent())
        } else {
            (
                "  Loading history page… · esc cancels".to_owned(),
                styles.dim(),
            )
        };
        let buf = frame.buffer_mut();
        for row in wrap(&text, usize::from(area.width.max(1)))
            .into_iter()
            .take(usize::from(bottom.saturating_sub(y)))
        {
            buf.set_line(area.x, y, &Line::styled(row, style), area.width);
            y += 1;
        }
        return;
    }

    if tree.visible.is_empty() {
        if y < bottom {
            frame.buffer_mut().set_line(
                area.x,
                y,
                &Line::styled(
                    "  No match on this page · ←/→ page · / filter · tab view",
                    styles.dim(),
                ),
                area.width,
            );
        }
        return;
    }

    let available = bottom.saturating_sub(y);
    // Reserve 1 thin rule + 1 compact detail/action line when height allows
    // (or 2 detail lines if plenty of room and text is long).
    let detail_total = if available <= 1 {
        0
    } else if available <= 3 {
        1
    } else {
        2
    };
    let list_height = available.saturating_sub(detail_total);
    tree.area = Rect::new(area.x, y, area.width, list_height);

    let selected = tree.selected.min(tree.visible.len() - 1);
    let visible_slots = usize::from(list_height);
    tree.first = selected
        .saturating_sub(visible_slots / 2)
        .min(tree.visible.len().saturating_sub(visible_slots));

    let thumb = scrollbar::thumb(visible_slots, tree.visible.len(), tree.first);
    let content_width = if thumb.is_some() {
        area.width.saturating_sub(2).max(1)
    } else {
        area.width
    };
    let max_tree_w = usize::from(content_width) / 3;
    let effective_filter = tree.effective_filter();

    let buf = frame.buffer_mut();
    for (offset, (position, &index)) in tree
        .visible
        .iter()
        .enumerate()
        .skip(tree.first)
        .take(visible_slots)
        .enumerate()
    {
        let row_y = y + offset as u16;
        let is_selected = position == selected;
        if is_selected {
            ui_chrome::paint_highlight_band(
                buf,
                Rect::new(area.x, row_y, content_width, 1),
                styles,
            );
        }
        let row = &tree.rows[index];
        let promote = row.kind == RowKind::Assistant && effective_filter == TreeFilter::Replies;
        let stems = if promote { &row.turn_stems } else { &row.stems };
        let branch = if promote { row.turn_branch } else { row.branch };

        let mut spans: Vec<Span<'static>> = Vec::with_capacity(stems.len() + 6);
        let rail = if is_selected { "▎ " } else { "  " };
        let rail_style = if is_selected {
            styles.accent()
        } else {
            Style::default()
        };
        spans.push(Span::styled(rail, rail_style));

        // Ancestor fork stems (`│  ` or `   `), capped to 1/3 viewport width.
        let mut tree_w = 0usize;
        let max_stems = max_tree_w / 3;
        let skipped = stems.len().saturating_sub(max_stems);
        if skipped > 0 {
            spans.push(Span::styled("… ", styles.dim()));
            tree_w += 2;
        }
        for stem in stems.iter().skip(skipped) {
            if stem.bar {
                let s = if stem.active {
                    styles.accent()
                } else {
                    styles.card_rail()
                };
                spans.push(Span::styled("│  ", s));
            } else {
                spans.push(Span::raw("   "));
            }
            tree_w += 3;
        }

        let conn_style = if row.on_active_path {
            styles.accent()
        } else {
            styles.card_rail()
        };
        let anchor_style = styles.accent().add_modifier(Modifier::BOLD);

        match branch {
            RowBranch::Root => {
                if row.current {
                    spans.push(Span::styled("● ", anchor_style));
                } else {
                    spans.push(Span::styled("○ ", conn_style));
                }
                tree_w += 2;
            }
            RowBranch::Linear => {
                if row.current {
                    spans.push(Span::styled("● ", anchor_style));
                } else {
                    spans.push(Span::styled("│ ", conn_style));
                }
                tree_w += 2;
            }
            RowBranch::Detached => {
                spans.push(Span::styled(
                    "┆ ",
                    if row.on_active_path {
                        styles.accent()
                    } else {
                        styles.dim()
                    },
                ));
                tree_w += 2;
                if row.current {
                    spans.push(Span::styled("● ", anchor_style));
                    tree_w += 2;
                }
            }
            RowBranch::ForkMid => {
                spans.push(Span::styled("├─ ", conn_style));
                tree_w += 3;
                if row.current {
                    spans.push(Span::styled("● ", anchor_style));
                    tree_w += 2;
                }
            }
            RowBranch::ForkLast => {
                spans.push(Span::styled("└─ ", conn_style));
                tree_w += 3;
                if row.current {
                    spans.push(Span::styled("● ", anchor_style));
                    tree_w += 2;
                }
            }
            RowBranch::Continuation => {
                if row.current {
                    spans.push(Span::styled("● ", anchor_style));
                    tree_w += 2;
                } else if row.kind == RowKind::Assistant && effective_filter == TreeFilter::All {
                    spans.push(Span::raw("  "));
                    tree_w += 2;
                } else {
                    spans.push(Span::styled("│ ", conn_style));
                    tree_w += 2;
                }
            }
        }

        let (role, role_style) = match row.kind {
            RowKind::Root => ("", styles.meta()),
            RowKind::User => (
                "you: ",
                if is_selected || row.on_active_path {
                    styles.accent()
                } else {
                    styles.meta()
                },
            ),
            RowKind::Assistant => (
                "assistant: ",
                if is_selected {
                    styles.meta()
                } else {
                    styles.dim()
                },
            ),
        };
        if !role.is_empty() {
            spans.push(Span::styled(role, role_style));
        }

        let prefix_w = 2 + tree_w + width(role);
        let room = usize::from(content_width).saturating_sub(prefix_w);
        let body_style = if is_selected {
            styles.bold()
        } else if row.current {
            styles.accent().add_modifier(Modifier::BOLD)
        } else if row.kind == RowKind::Root {
            styles.meta()
        } else if row.on_active_path {
            styles.text()
        } else {
            styles.dim()
        };
        spans.push(Span::styled(truncate(&row.preview, room), body_style));
        buf.set_line(area.x, row_y, &Line::from(spans), content_width);
    }

    if let Some(thumb) = thumb {
        ui_chrome::draw_scrollbar(
            buf,
            area.right().saturating_sub(1),
            y,
            visible_slots,
            thumb,
            styles,
        );
    }

    y += list_height;
    let Some(row) = tree.current() else {
        return;
    };
    if y >= bottom {
        return;
    }

    if detail_total >= 2 {
        // Leave 1 clean blank gap row before the notes line, matching `panel.rs`.
        y += 1;
        if y >= bottom {
            return;
        }
    }

    let parent = row
        .parent
        .as_ref()
        .map_or("root", |id| short_session_id(id.as_str()));
    let turn = row
        .turn_id
        .as_ref()
        .map_or("root", |id| short_session_id(id.as_str()));
    let parent_note = if row.detached_parent {
        format!("parent {parent} (earlier page)")
    } else {
        format!("parent {parent}")
    };
    let hint = match (tree.mode, row.kind) {
        (TreeMode::Browse, RowKind::User) => "Enter: edit prompt (not sent)",
        (TreeMode::Browse, _) => "Enter: continue here (files unchanged)",
        (TreeMode::Fork, _) => "Enter: copy to child Session",
        (TreeMode::Duplicate, _) => "Enter: copy to sibling Session",
    };
    let hint_style = if matches!((tree.mode, row.kind), (TreeMode::Browse, RowKind::User)) {
        styles.accent()
    } else {
        styles.dim()
    };
    let meta = format!("  Turn {turn} · {parent_note} · ");
    let hint_room = usize::from(area.width).saturating_sub(width(&meta));
    let detail = Line::from(vec![
        Span::styled(meta, styles.meta()),
        Span::styled(truncate(hint, hint_room), hint_style),
    ]);
    buf.set_line(area.x, y, &detail, area.width);
}

fn render_filter_and_tabs(frame: &mut Frame, area: Rect, styles: Styles, tree: &mut TreeState) {
    let show_tabs = tree.mode == TreeMode::Browse && area.width >= 48;
    let tabs_w: u16 = if show_tabs { 24 } else { 0 };
    let filter_w = area.width.saturating_sub(tabs_w);

    let filter_line = if tree.filtering || !tree.filter.is_empty() {
        ui_chrome::prompt_line(
            "  / Filter this page: ",
            &tree.filter,
            "type to filter…",
            tree.filtering,
            usize::from(filter_w),
            styles,
        )
    } else {
        Line::from(vec![
            Span::styled("  / ", styles.meta()),
            Span::styled(
                truncate("Filter this page…", usize::from(filter_w).saturating_sub(4)),
                styles.faint(),
            ),
        ])
    };
    let buf = frame.buffer_mut();
    buf.set_line(area.x, area.y, &filter_line, filter_w);

    if !show_tabs {
        return;
    }

    // Right-align `[All]  User  Replies` clickable mode tabs via shared `chrome::render_tabs`.
    let active = tree.effective_filter();
    let items = [
        (TreeFilter::All, TreeFilter::All.label()),
        (TreeFilter::User, TreeFilter::User.label()),
        (TreeFilter::Replies, TreeFilter::Replies.label()),
    ];
    let total_w = ui_chrome::tabs_width(&[
        TreeFilter::All.label(),
        TreeFilter::User.label(),
        TreeFilter::Replies.label(),
    ]);
    let start_x = area.right().saturating_sub(total_w).max(area.x + filter_w);
    let (_, hits) =
        ui_chrome::render_tabs(buf, start_x, area.y, area.right(), &items, active, styles);
    tree.mode_tabs = hits;
}

fn footer_hints(tree: &TreeState, width: u16) -> Vec<(&'static str, &'static str)> {
    if tree.pending {
        return vec![("", "Waiting for Host")];
    }
    if tree.loading {
        return vec![("esc", "cancel loading")];
    }
    if tree.filtering {
        return vec![
            ("type", "filter this page"),
            ("enter", "done"),
            ("esc", "clear"),
        ];
    }
    let enter_label = match tree.mode {
        TreeMode::Browse => "select",
        TreeMode::Fork | TreeMode::Duplicate => "copy",
    };
    if width < 80 {
        return vec![
            ("↑↓", "move"),
            ("enter", enter_label),
            ("/", "filter"),
            ("←→", "page"),
            ("esc", "close"),
        ];
    }
    let mut hints = vec![("↑↓", "move"), ("enter", enter_label)];
    if tree.mode == TreeMode::Browse {
        hints.push(("tab", "view"));
        hints.push(("f/d", "fork/dup"));
    }
    hints.push(("/", "filter"));
    hints.push(("←→", "page"));
    hints.push(("c", "current"));
    if tree.source.is_some() {
        hints.push(("g", "source"));
    }
    hints.push(("esc", "close"));
    hints
}

#[cfg(test)]
mod tests {
    use minicore_host_core::{SessionTreeData, SessionTreeNode};
    use minicore_host_protocol::{SessionRef, TurnId};

    use super::*;
    use crate::ui::theme::Palette;
    use crate::ui::views::capture;

    fn id(n: usize) -> TurnId {
        format!("{n:020}").parse().unwrap()
    }

    fn node(n: usize, parent: Option<usize>, depth: u32) -> SessionTreeNode {
        SessionTreeNode {
            turn_id: id(n),
            parent: parent.map(id),
            depth,
            prompt: Some(format!("Prompt number {n}")),
            reply: Some(format!("Reply number {n}")),
        }
    }

    fn target() -> SessionRef {
        SessionRef {
            agent_id: format!("{:020}", 1).parse().unwrap(),
            session_id: format!("{:020}", 2).parse().unwrap(),
        }
    }

    #[test]
    fn branched_tree_renders_box_connectors_sheet_borders_tabs_and_scrollbar() {
        let styles = Styles::of(Palette::dark());
        let data = SessionTreeData {
            start_offset: 0,
            selected: Some(id(4)),
            nodes: vec![
                node(1, None, 0),
                node(2, Some(1), 1),
                node(3, Some(2), 2),
                node(4, Some(1), 1),
                node(5, Some(3), 3),
                node(6, Some(3), 3),
                node(7, Some(5), 4),
            ],
            next_offset: None,
        };
        let mut state = TreeState::for_view_test(target(), TreeMode::Browse, data);
        let lines = capture(
            |frame| render(frame, frame.area(), styles, &mut state),
            90,
            14,
        );
        assert!(
            lines[0].starts_with("─ Tree ") && lines[0].contains("Turns 1–7"),
            "panel-style top border: {lines:?}"
        );
        assert!(
            lines[1].contains("Filter this page") && lines[1].contains("[All]"),
            "filter bar and view tabs: {lines:?}"
        );
        assert_eq!(state.mode_tabs.len(), 3);
        assert!(
            lines.iter().any(|l| l.contains("├─ ")),
            "middle branch uses ├─ connector: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("└─ ")),
            "last branch uses └─ connector: {lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("▎ ") && l.contains("● ") && l.contains("Reply number 4")),
            "selected anchor row has rail and ●: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains('┃') || l.contains('│')),
            "scrollable tree renders tracked scrollbar: {lines:?}"
        );
        assert!(
            lines.last().unwrap().starts_with("─ ") && lines.last().unwrap().contains("esc close"),
            "panel-style bottom hint border: {lines:?}"
        );
    }

    #[test]
    fn linear_chain_uses_vertical_spine_without_staircase_indent() {
        let styles = Styles::of(Palette::dark());
        let data = SessionTreeData {
            start_offset: 0,
            selected: Some(id(10)),
            nodes: (1..=10)
                .map(|n| node(n, (n > 1).then_some(n - 1), (n - 1) as u32))
                .collect(),
            next_offset: None,
        };
        let mut state = TreeState::for_view_test(target(), TreeMode::Browse, data);
        let lines = capture(
            |frame| render(frame, frame.area(), styles, &mut state),
            60,
            16,
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("▎ ● assistant: Reply number 10")),
            "linear 10th turn sits at base column with zero staircase: {lines:?}"
        );
    }

    #[test]
    fn detached_cross_page_parent_uses_dashed_connector() {
        let styles = Styles::of(Palette::dark());
        let data = SessionTreeData {
            start_offset: 50,
            selected: Some(id(51)),
            nodes: vec![node(51, Some(50), 50)],
            next_offset: None,
        };
        let mut state = TreeState::for_view_test(target(), TreeMode::Browse, data);
        let lines = capture(
            |frame| render(frame, frame.area(), styles, &mut state),
            80,
            12,
        );
        assert!(
            lines.iter().any(|l| l.contains("┆ ")),
            "detached parent uses ┆ marker: {lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.contains("earlier page")),
            "detail bar explains earlier page parent: {lines:?}"
        );
    }
}
