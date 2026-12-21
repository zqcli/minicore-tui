//! Non-fullscreen adaptive `pi`-style conversation tree sheet.
//! Built directly on the shared [`crate::ui::panel::Sheet`] engine so its
//! surface, top/bottom rules, single-row filter + clickable tabs toolbar,
//! right-edge tracked scrollbar, hairline preview divider, and contrast-safe
//! selection band stay 100% identical to every other bottom sheet.

use ratatui::{
    Frame,
    layout::Rect,
    style::Modifier,
    text::{Line, Span},
};

use crate::app::overlay::short_session_id;
use crate::app::tree::{FIXED_HISTORY_HINT, RowBranch, RowKind, TreeFilter, TreeMode, TreeState};
use crate::ui::panel::{self, FilterBar, FooterItem, Kind, Row, Sheet, TabItem, Tone};
use crate::ui::theme::Styles;
use crate::wrap::{truncate, width, wrap};

/// Computes the adaptive height of the non-fullscreen tree sheet so it leaves
/// the upper transcript visible while giving branches comfortable vertical room.
pub fn sheet_height(tree: &TreeState, room: u16, screen_height: u16) -> u16 {
    if room == 0 {
        return 0;
    }
    let provenance = u16::from(tree.source.is_some() || tree.parent.is_some());
    // Top rule (1) + filter/tabs (1) + header hints (1) + header divider (1)
    // + top/bottom breathing (2) + provenance (0..1) + divider & detail (2) + bottom rule (1).
    let chrome = 9 + provenance;
    let desired_list = if tree.loading || tree.pending || tree.error.is_some() {
        2
    } else {
        tree.visible.len().clamp(3, 14) as u16
    };
    let cap = ((u32::from(screen_height) * 60) / 100).clamp(14, 24) as u16;
    let target = (chrome + desired_list).min(cap);
    if screen_height < 20 {
        (chrome + desired_list).min(room)
    } else {
        target.min(room)
    }
}

pub fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    tree: &mut TreeState,
    sessions: &crate::app::resident::Sessions,
) -> panel::SheetHitArea {
    if area.is_empty() {
        return panel::SheetHitArea::default();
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
            "{} · Messages {}–{}",
            short_session_id(tree.target.session_id.as_str()),
            range_start,
            range_end
        )
    } else {
        format!(
            "Messages {}–{} · {} of {}",
            range_start,
            range_end,
            tree.list.selected.min(tree.visible.len() - 1) + 1,
            tree.visible.len()
        )
    };

    let tabs = if tree.mode == TreeMode::Browse {
        let active = tree.effective_filter();
        vec![
            TabItem::new(0, TreeFilter::All.label(), active == TreeFilter::All),
            TabItem::new(1, TreeFilter::User.label(), active == TreeFilter::User),
            TabItem::new(
                2,
                TreeFilter::Replies.label(),
                active == TreeFilter::Replies,
            ),
        ]
    } else {
        Vec::new()
    };

    let fixed = tree.mode == TreeMode::Browse && sessions.remote_bound(&tree.target);
    let source_fixed = tree
        .source
        .as_ref()
        .is_some_and(|s| sessions.remote_bound(&s.session));
    let mut body = Vec::new();
    if let Some(source) = &tree.source {
        let anchor = source
            .anchor
            .as_ref()
            .map_or_else(|| "root".into(), anchor_label);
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
        ];
        if !source_fixed {
            spans.push(Span::styled(" · g source", styles.dim()));
        }
        if let Some(parent) = &tree.parent {
            spans.push(Span::styled(
                format!(
                    " · Tree parent {}",
                    short_session_id(parent.session_id.as_str())
                ),
                styles.meta(),
            ));
        }
        body.push(Line::from(spans));
    } else if let Some(parent) = &tree.parent {
        body.push(Line::styled(
            format!(
                "  Tree parent {}",
                short_session_id(parent.session_id.as_str())
            ),
            styles.meta(),
        ));
    }

    let filter_bar = if tree.filtering || !tree.list.filter.is_empty() {
        FilterBar {
            prefix: "/ Filter this page: ",
            query: tree.list.filter.clone(),
            placeholder: "type to filter…",
            active: tree.filtering,
        }
    } else {
        FilterBar::filter("", false).placeholder("Filter this page…")
    };

    let footer = footer_items(tree, fixed, source_fixed);
    let mut sheet = Sheet::new(title)
        .status(status)
        .filter_bar(filter_bar)
        .tabs(tabs)
        .body(body.clone())
        .footer(footer);
    let busy_or_error = tree.loading || tree.pending || tree.error.is_some();

    if busy_or_error {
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
        let notes: Vec<Line<'static>> = wrap(&text, usize::from(area.width.max(1)))
            .into_iter()
            .map(|row| Line::styled(row, style))
            .collect();
        sheet = sheet.notes(notes);
    } else if tree.visible.is_empty() {
        sheet = sheet.notes(vec![Line::styled(
            "  No match on this page · ←/→ page · / filter · tab view",
            styles.dim(),
        )]);
    } else {
        let total = tree.visible.len();
        let selected = tree.list.selected.min(total - 1);
        let effective_filter = tree.effective_filter();
        let max_tree_w = usize::from(area.width.saturating_sub(2)) / 3;

        let notes = tree
            .current()
            .map(|row| {
                let parent = row
                    .parent
                    .as_ref()
                    .map_or_else(|| "root".into(), anchor_label);
                let turn = row
                    .anchor
                    .as_ref()
                    .map_or_else(|| "root".into(), anchor_label);
                let parent_note = if row.detached_parent {
                    format!("parent {parent} (earlier page)")
                } else {
                    format!("parent {parent}")
                };
                let hint = match (tree.mode, row.kind) {
                    (_, kind) if !kind.can_select() => "View only",
                    (TreeMode::Browse, RowKind::User) => "Enter: edit prompt (not sent)",
                    (TreeMode::Browse, _) if fixed => FIXED_HISTORY_HINT,
                    (TreeMode::Browse, _) => "Enter: continue here (files unchanged)",
                    (TreeMode::Fork, _) => "Enter: copy to child Session",
                    (TreeMode::Duplicate, _) => "Enter: copy to sibling Session",
                };
                let hint_style =
                    if matches!((tree.mode, row.kind), (TreeMode::Browse, RowKind::User)) {
                        styles.accent()
                    } else {
                        styles.dim()
                    };
                let meta = format!("  At {turn} · {parent_note} · ");
                let hint_room = usize::from(area.width).saturating_sub(width(&meta));
                vec![Line::from(vec![
                    Span::styled(meta, styles.meta()),
                    Span::styled(truncate(hint, hint_room), hint_style),
                ])]
            })
            .unwrap_or_default();
        // Match `Sheet::build_layout` row budgeting so only visible nodes allocate `Row`s.
        let height = usize::from(area.height);
        let max_rows = height.max(1);
        let visible = total.min(max_rows);
        let notes_len = notes.len();
        let notes_div = usize::from(notes_len > 0);
        let base_with_div = 5 + body.len() + notes_div + notes_len;
        let show_header_div = height >= base_with_div + usize::from(visible > 0);
        let base_chrome = 4 + usize::from(show_header_div) + body.len() + notes_div + notes_len;
        let avail = height.saturating_sub(base_chrome);
        let list_rows = if avail >= visible + 2 {
            visible
        } else if avail >= 5 {
            (avail - 2).min(visible)
        } else {
            avail.min(visible)
        };
        let window = crate::app::filter_list::window(selected, total, list_rows);
        let rows: Vec<Row> = window
            .clone()
            .map(|position| {
                let index = tree.visible[position];
                let is_selected = position == selected;
                let row = &tree.rows[index];
                let stems = &row.stems;
                let branch = row.branch;

                let mut prefix_spans: Vec<Span<'static>> = Vec::with_capacity(stems.len() + 5);
                let max_stems = max_tree_w / 3;
                let skipped = stems.len().saturating_sub(max_stems);
                if skipped > 0 {
                    prefix_spans.push(Span::styled(
                        "… ",
                        if is_selected {
                            styles.text()
                        } else {
                            styles.dim()
                        },
                    ));
                }
                for stem in stems.iter().skip(skipped) {
                    if stem.bar {
                        let s = if is_selected {
                            styles.text()
                        } else if stem.active {
                            styles.accent()
                        } else {
                            styles.card_rail()
                        };
                        prefix_spans.push(Span::styled("│  ", s));
                    } else {
                        prefix_spans.push(Span::raw("   "));
                    }
                }

                let conn_style = if is_selected {
                    styles.text()
                } else if row.on_active_path {
                    styles.accent()
                } else {
                    styles.card_rail()
                };
                let anchor_style = if is_selected {
                    styles.selection_fg().add_modifier(Modifier::BOLD)
                } else {
                    styles.accent().add_modifier(Modifier::BOLD)
                };

                match branch {
                    RowBranch::Root => {
                        if row.current {
                            prefix_spans.push(Span::styled("● ", anchor_style));
                        } else {
                            prefix_spans.push(Span::styled("○ ", conn_style));
                        }
                    }
                    RowBranch::Linear => {
                        if row.current {
                            prefix_spans.push(Span::styled("● ", anchor_style));
                        } else {
                            prefix_spans.push(Span::styled("│ ", conn_style));
                        }
                    }
                    RowBranch::Detached => {
                        prefix_spans.push(Span::styled(
                            "┆ ",
                            if is_selected {
                                styles.text()
                            } else if row.on_active_path {
                                styles.accent()
                            } else {
                                styles.dim()
                            },
                        ));
                        if row.current {
                            prefix_spans.push(Span::styled("● ", anchor_style));
                        }
                    }
                    RowBranch::ForkMid => {
                        prefix_spans.push(Span::styled("├─ ", conn_style));
                        if row.current {
                            prefix_spans.push(Span::styled("● ", anchor_style));
                        }
                    }
                    RowBranch::ForkLast => {
                        prefix_spans.push(Span::styled("└─ ", conn_style));
                        if row.current {
                            prefix_spans.push(Span::styled("● ", anchor_style));
                        }
                    }
                    RowBranch::Continuation => {
                        if row.current {
                            prefix_spans.push(Span::styled("● ", anchor_style));
                        } else if row.kind == RowKind::Assistant
                            && effective_filter == TreeFilter::All
                        {
                            prefix_spans.push(Span::raw("  "));
                        } else {
                            prefix_spans.push(Span::styled("│ ", conn_style));
                        }
                    }
                }

                let (role, role_style) = match row.kind {
                    RowKind::Root => ("", styles.meta()),
                    RowKind::Partial => ("partial: ", styles.dim()),
                    RowKind::Failed => ("failed: ", styles.meta()),
                    RowKind::Cancelled => ("cancelled: ", styles.meta()),
                    RowKind::User => (
                        "you: ",
                        if is_selected {
                            styles.selection_fg().add_modifier(Modifier::BOLD)
                        } else if row.on_active_path {
                            styles.accent()
                        } else {
                            styles.meta()
                        },
                    ),
                    RowKind::Assistant => (
                        "assistant: ",
                        if is_selected {
                            styles.text()
                        } else {
                            styles.dim()
                        },
                    ),
                };
                if !role.is_empty() {
                    prefix_spans.push(Span::styled(role, role_style));
                }

                let tone = if row.current || row.on_active_path {
                    Tone::Plain
                } else {
                    Tone::Dim
                };

                Row::new(row.preview.clone(), "")
                    .custom_prefix(prefix_spans)
                    .tone(tone)
            })
            .collect();

        sheet = sheet
            .kind(Kind::Arrow)
            .windowed_rows(rows, window.start, total)
            .selected(Some(selected))
            .max_rows(max_rows)
            .notes(notes);
    }

    let hit = panel::render_hit(frame, area, styles, &sheet);
    if !busy_or_error {
        tree.list.scroll = hit.first;
    }
    hit
}

pub(super) fn anchor_label(anchor: &minicore_host_protocol::SessionTreeAnchor) -> String {
    use minicore_host_protocol::SessionTreeAnchor;
    match anchor {
        SessionTreeAnchor::Turn(id) => short_session_id(id.as_str()).into(),
        SessionTreeAnchor::Message(position) => format!("#{position}"),
    }
}

fn footer_items(tree: &TreeState, fixed: bool, source_fixed: bool) -> Vec<FooterItem> {
    if tree.pending {
        return vec![FooterItem::prompt("Waiting for Host", Tone::Accent)];
    }
    if tree.loading {
        return vec![FooterItem::key("esc", "cancel loading")];
    }
    if tree.filtering {
        return vec![
            FooterItem::key("type", "filter this page"),
            FooterItem::key("enter", "done"),
            FooterItem::key("esc", "clear"),
        ];
    }
    let mut items = vec![FooterItem::key("↑↓", "move")];
    match tree.mode {
        TreeMode::Browse if !fixed && tree.current().is_some_and(|r| r.kind.can_select()) => {
            items.push(FooterItem::key("enter", "select"))
        }
        TreeMode::Browse if tree.current().is_some_and(|r| r.kind == RowKind::User) => {
            items.push(FooterItem::key("enter", "restore"));
        }
        TreeMode::Browse => {}
        TreeMode::Fork | TreeMode::Duplicate => items.push(FooterItem::key("enter", "copy")),
    }
    if tree.mode == TreeMode::Browse {
        items.push(FooterItem::key("tab", "view"));
        if tree.current().is_some_and(|r| r.kind.can_select()) {
            items.push(FooterItem::key("f/d", "fork/dup"));
        }
    }
    items.push(FooterItem::key("/", "filter"));
    items.push(FooterItem::key("←→", "page"));
    items.push(FooterItem::key("c", "current"));
    if tree.source.is_some() && !source_fixed {
        items.push(FooterItem::key("g", "source"));
    }
    items.push(FooterItem::key("esc", "close"));
    items
}

#[cfg(test)]
mod tests {
    use minicore_host_core::{SessionTreeData, SessionTreeNode, SessionTreeNodeKind};
    use minicore_host_protocol::{SessionRef, SessionTreeAnchor};

    use super::*;
    use crate::ui::theme::Palette;
    use crate::ui::views::capture;

    fn id(n: usize) -> SessionTreeAnchor {
        SessionTreeAnchor::Message(n as u64)
    }

    fn node(n: usize, parent: Option<usize>, _depth: u32) -> SessionTreeNode {
        SessionTreeNode {
            anchor: id(n),
            parent: parent.map(id),
            kind: SessionTreeNodeKind::Assistant,
            preview: Some(format!("Reply number {n}")),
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
            copy_anchor: None,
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
        let mut hit = panel::SheetHitArea::default();
        let lines = capture(
            |frame| {
                hit = render(frame, frame.area(), styles, &mut state, &Default::default());
            },
            90,
            14,
        );
        assert!(
            lines[0].starts_with("─ Tree ") && lines[0].contains("Messages 1–7"),
            "panel-style top border: {lines:?}"
        );
        assert!(
            lines[1].contains("Filter this page") && lines[1].contains("[All]"),
            "filter bar and view tabs: {lines:?}"
        );
        assert!(
            lines[2].contains("enter select") && lines[2].contains("esc close"),
            "header hint row sits below toolbar: {lines:?}"
        );
        assert!(
            lines[3].starts_with("  ─"),
            "header divider separates controls from tree body: {lines:?}"
        );
        assert_eq!(hit.tabs.len(), 3);
        assert!(hit.filter.is_some());
        assert!(hit.scrollbar.is_some());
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
        assert_eq!(
            lines.last().unwrap(),
            &"─".repeat(90),
            "quiet closing rule at bottom: {lines:?}"
        );
    }

    #[test]
    fn linear_chain_uses_vertical_spine_without_staircase_indent() {
        let styles = Styles::of(Palette::dark());
        let data = SessionTreeData {
            start_offset: 0,
            copy_anchor: None,
            selected: Some(id(10)),
            nodes: (1..=10)
                .map(|n| node(n, (n > 1).then_some(n - 1), (n - 1) as u32))
                .collect(),
            next_offset: None,
        };
        let mut state = TreeState::for_view_test(target(), TreeMode::Browse, data);
        let lines = capture(
            |frame| {
                let _ = render(frame, frame.area(), styles, &mut state, &Default::default());
            },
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
            copy_anchor: None,
            selected: Some(id(51)),
            nodes: vec![node(51, Some(50), 50)],
            next_offset: None,
        };
        let mut state = TreeState::for_view_test(target(), TreeMode::Browse, data);
        let lines = capture(
            |frame| {
                let _ = render(frame, frame.area(), styles, &mut state, &Default::default());
            },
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
