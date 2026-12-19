use minicore_host_protocol::{InputChannel, InputQueue};
use ratatui::text::{Line, Span};

use super::short_session_id;
use crate::app::App;
use crate::app::inbox::{self, InboxEntryKey, InboxItem, InboxTab};
use crate::ui::panel::{
    Cell, ColumnSpec, FilterBar, FooterItem, Row, Sheet, TabItem, Tone, truncate,
};
use crate::ui::theme::Styles;

fn compact_inbox_sender(item: &InboxItem<'_>) -> String {
    let raw = item.sender_label();
    raw.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&raw)
        .to_owned()
}

fn compact_inbox_target(app: &App, item: &InboxItem<'_>) -> String {
    if app
        .resident
        .current()
        .is_some_and(|session| session.address() == item.target)
    {
        return "current".to_owned();
    }
    item.target_label
        .split_once(" (")
        .map_or(item.target_label.as_str(), |(head, _)| head)
        .to_owned()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn inbox_sheet(
    app: &App,
    tab: &InboxTab,
    target_scope: Option<&inbox::InboxScope>,
    filter: &str,
    filtering: bool,
    selected: usize,
    confirm_delete: Option<&InboxEntryKey>,
    styles: Styles,
) -> Sheet {
    let view = inbox::project(app, target_scope);
    let all = view.items;
    let loading = view.loading || view.waiting_for_binding;
    let incomplete = loading || view.failure.is_some();
    let shown = inbox::filter_items(&all, tab, filter);
    let tabs_data = inbox::tabs_for(&all, target_scope);

    let tabs: Vec<TabItem> = tabs_data
        .iter()
        .enumerate()
        .map(|(idx, (t, label, count))| {
            let label = match (incomplete, *count) {
                (true, 0) => format!("{label} (?)"),
                (true, _) => format!("{label} ({count}+)"),
                _ => format!("{label} ({count})"),
            };
            TabItem::new(idx, label, t == tab)
        })
        .collect();

    let selected_idx = (!shown.is_empty()).then_some(selected.min(shown.len().saturating_sub(1)));
    let rows: Vec<Row> = shown
        .iter()
        .map(|item| {
            let mode_cell = if item.is_result_notification() {
                let (glyph, tone) = match item.result_summary().map(|summary| summary.outcome) {
                    Some("completed") => ("✓ ", Tone::Success),
                    Some("failed") => ("✗ ", Tone::Failure),
                    Some("cancelled" | "not executed") => ("⊘ ", Tone::Dim),
                    _ => ("○ ", Tone::Dim),
                };
                Cell::with_glyph(glyph, tone, "result", tone)
            } else {
                match (item.record.source.channel(), item.record.queue) {
                    (InputChannel::User, InputQueue::NextStep) => {
                        Cell::with_glyph("↗ ", Tone::Accent, "steer", Tone::Accent)
                    }
                    (InputChannel::User, InputQueue::NextTurn) => {
                        Cell::with_glyph("↳ ", Tone::Dim, "next", Tone::Dim)
                    }
                    (InputChannel::Agent, InputQueue::NextStep) => {
                        Cell::with_glyph("⇥ ", Tone::Warning, "steer", Tone::Warning)
                    }
                    (InputChannel::Agent, InputQueue::NextTurn) => {
                        Cell::with_glyph("↳ ", Tone::Warning, "next", Tone::Warning)
                    }
                }
            };
            let sender = compact_inbox_sender(item);
            let target = compact_inbox_target(app, item);
            let route_cell = Cell::new(format!("{sender} → {target}"), Tone::Dim);
            let time_cell = item
                .record
                .received_at
                .map(|at| {
                    Cell::new(
                        crate::ui::blocks::clock_label(at, crate::ui::blocks::local_zone()),
                        Tone::Faint,
                    )
                })
                .unwrap_or_else(Cell::empty);

            Row::new(item.preview(), "")
                .lead_cells(vec![mode_cell, route_cell])
                .cells(vec![time_cell])
        })
        .collect();

    let selected_item = selected_idx.and_then(|idx| shown.get(idx));
    let mut notes = match selected_item {
        None if incomplete => Vec::new(),
        None => vec![Line::styled(
            if all.is_empty() {
                "  No queued messages"
            } else if !filter.trim().is_empty() {
                "  No matching queued messages · ctrl+u clears filter"
            } else {
                "  No queued messages in this tab · press tab or click a tab to switch scope"
            },
            styles.dim(),
        )],
        Some(item) => {
            let channel = match item.record.source.channel() {
                InputChannel::User => "User",
                InputChannel::Agent => "Agent",
            };
            let target_id = short_session_id(item.target.session_id.as_str());
            let meta = format!(
                "  Target {} ({target_id}) · {channel} · {}",
                item.target_label, item.wait_reason
            );
            let mut lines = vec![Line::styled(meta, styles.meta())];
            let preview = item.is_result_notification().then(|| item.preview());
            let body = preview.as_deref().unwrap_or(&item.record.input.text);
            let mut body_lines = body.lines();
            if let Some(first) = body_lines.next() {
                lines.push(Line::styled(
                    format!("  › {}", truncate(first.trim(), 108)),
                    styles.text(),
                ));
            }
            if let Some(second) = body_lines.next() {
                let extra = body_lines.count();
                if extra > 0 {
                    lines.push(Line::from(vec![
                        Span::styled(
                            format!("    {}", truncate(second.trim(), 92)),
                            styles.text(),
                        ),
                        Span::styled(format!(" … (+{extra} more)"), styles.faint()),
                    ]));
                } else {
                    lines.push(Line::styled(
                        format!("    {}", truncate(second.trim(), 108)),
                        styles.text(),
                    ));
                }
            }
            lines
        }
    };

    if let Some(error) = &view.failure {
        notes.truncate(2);
        notes.push(Line::styled(
            format!(
                "  Inbox incomplete · {}",
                crate::wrap::sanitize(error).replace('\n', " ")
            ),
            styles.failure(),
        ));
    } else if loading {
        notes.truncate(2);
        notes.push(Line::styled(
            if view.waiting_for_binding {
                "  Loading Session binding…"
            } else {
                "  Loading queued messages…"
            },
            styles.dim(),
        ));
    }

    let status = if incomplete {
        let state = match (loading, view.failure.is_some()) {
            (true, true) => "Loading · read failed",
            (true, false) => "Loading…",
            _ => "Read failed",
        };
        format!("{state} · {} shown", shown.len())
    } else if shown.len() == all.len() {
        format!("{} queued", all.len())
    } else {
        format!("{} of {}", shown.len(), all.len())
    };

    let footer = if confirm_delete
        .is_some_and(|key| selected_item.is_some_and(|item| item.matches_key(key)))
    {
        vec![
            FooterItem::prompt("Remove queued message from Host?", Tone::Failure),
            FooterItem::key("y", "remove"),
            FooterItem::key("n/esc", "cancel"),
        ]
    } else if filtering {
        let mut f = vec![FooterItem::key("type", "filter")];
        if !filter.is_empty() {
            f.push(FooterItem::key("ctrl+u", "clear"));
        }
        f.push(FooterItem::key("enter/esc", "done"));
        f
    } else if let Some(item) = selected_item {
        let mut f = vec![
            FooterItem::key("tab", "scope"),
            FooterItem::key("/", "filter"),
        ];
        if !filter.is_empty() {
            f.push(FooterItem::key("ctrl+u", "clear"));
        }
        if !item.record.source.is_agent() {
            f.push(FooterItem::key("e", "edit"));
        }
        f.push(FooterItem::key("d", "remove"));
        f.push(FooterItem::key("c", "copy"));
        f.push(FooterItem::key("enter", "jump"));
        f.push(FooterItem::key("esc", "close"));
        f
    } else {
        let mut f = vec![FooterItem::key("tab", "scope")];
        if !all.is_empty() {
            f.push(FooterItem::key("/", "filter"));
        }
        if !filter.is_empty() {
            f.push(FooterItem::key("ctrl+u", "clear"));
        }
        f.push(FooterItem::key("esc", "close"));
        f
    };

    Sheet::new("Inbox")
        .status(status)
        .filter_bar(FilterBar::filter(filter, filtering).placeholder("filter"))
        .tabs(tabs)
        .lead_columns(vec![
            // Mode badge (`↗ steer`, `↳ next`, `⇥ steer`, `✓ result`)
            ColumnSpec::left(6, 9, 34, 4),
            // Compact route (`you → current`, `auditor → lead`)
            ColumnSpec::left(8, 18, 60, 2),
        ])
        .columns(vec![
            // Timestamp (`19:26:56`)
            ColumnSpec::right(8, 8, 52, 3),
        ])
        .rows(rows)
        .selected(selected_idx)
        .notes(notes)
        .notes_height(3)
        .footer(footer)
}
