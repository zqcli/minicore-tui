//! Declarative Host projection. All strings in the chrome are untrusted.
use minicore_host_protocol::{
    ExtensionDetailSection, ExtensionListItem, ExtensionTable, ExtensionView,
};
use ratatui::{Frame, layout::Rect, text::Line};

use super::page;
use crate::app::filter_list::sanitize_single_line as clean;
use crate::app::overlay::ExtensionViewState;
use crate::app::{picker, selection};
use crate::ui::{chrome, markdown, theme::Styles};
use crate::wrap;

/// Panel-local cache. Reindexing after a filter edit or a completed request
/// drops the layout; request_seq also separates loading from the previous page.
#[derive(Debug)]
pub(crate) struct Layout {
    key: (u64, usize, Styles, bool),
    title: String,
    body: chrome::LaidOutLines,
    first: Option<usize>,
    selected: usize,
}

fn list_line(
    item: &ExtensionListItem,
    selected: bool,
    width: usize,
    styles: Styles,
) -> Line<'static> {
    let mut row = format!(
        "{} {}",
        if selected { "→" } else { " " },
        clean(&item.title)
    );
    for field in [&item.subtitle, &item.badge].into_iter().flatten() {
        row.push_str(" · ");
        row.push_str(&clean(field));
    }
    Line::styled(
        wrap::truncate(&row, width),
        if selected {
            styles.selection()
        } else {
            styles.text()
        },
    )
}

fn layout(panel: &ExtensionViewState, width: usize, styles: Styles) -> Layout {
    let mut title = format!("/{}:{}", panel.extension_id, panel.command);
    let mut lines = Vec::new();
    let mut first = None;
    if panel.loading {
        lines.push(Line::styled("Loading…", styles.dim()));
    } else if let Some(error) = &panel.error {
        lines.extend(wrap::wrapped(
            &wrap::sanitize(error),
            width,
            styles.failure(),
        ));
    } else if let Some(result) = &panel.result {
        if let Some(warning) = &result.view_warning {
            lines.push(Line::styled(
                format!("Warning: {}", clean(warning)),
                styles.warning(),
            ));
        }
        if let Some(
            ExtensionView::List {
                title: name,
                summary,
                ..
            }
            | ExtensionView::Detail {
                title: name,
                summary,
                ..
            },
        ) = panel.view()
        {
            title = format!("{} · {title}", clean(name));
            if let Some(summary) = summary {
                lines.push(Line::styled(clean(summary), styles.dim()));
            }
        }
        match panel.view() {
            Some(ExtensionView::List { empty_text, .. }) => {
                if !panel.filtering && !panel.list.filter.is_empty() {
                    lines.push(Line::styled(
                        format!("Filter: {}", panel.list.filter),
                        styles.dim(),
                    ));
                }
                first = Some(lines.len());
                lines.extend(panel.items().enumerate().map(|(index, item)| {
                    list_line(item, index == panel.list.selected, width, styles)
                }));
                if panel.items().len() == 0 {
                    let empty = if panel.list.filter.is_empty() {
                        empty_text.as_deref().unwrap_or("No items")
                    } else {
                        "No matching items"
                    };
                    lines.push(Line::styled(clean(empty), styles.dim()));
                }
            }
            Some(ExtensionView::Detail { sections, .. }) => {
                for section in sections {
                    detail(&mut lines, section, width, styles);
                }
            }
            None => {
                let data =
                    serde_json::to_string_pretty(&result.data).expect("JSON Value is serializable");
                lines.extend(wrap::wrapped(&wrap::sanitize(&data), width, styles.code()));
            }
        }
    }
    Layout {
        key: (panel.request_seq, width, styles, panel.filtering),
        title,
        first,
        selected: panel.list.selected,
        body: chrome::LaidOutLines::new(lines),
    }
}

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    panel: &mut ExtensionViewState,
    selection: Option<selection::Drag>,
) -> selection::ViewSurface {
    let width = usize::from(area.width.saturating_sub(2)).max(1);
    let key = (panel.request_seq, width, styles, panel.filtering);
    let mut cached = panel
        .layout
        .take()
        .filter(|layout| layout.key == key)
        .unwrap_or_else(|| layout(panel, width, styles));
    let mut hints = Vec::new();
    let mut filter = None;
    let mut scroll = panel.scroll;
    let selected_label;
    if let Some(first) = cached.first {
        if panel.filtering {
            filter = Some((panel.list.filter.as_str(), "Filter items"));
            hints.push(("enter", "done"));
        }
        let selected = panel.list.selected;
        if selected != cached.selected {
            for (idx, active) in [(cached.selected, false), (selected, true)] {
                if let Some(item) = panel.items().nth(idx) {
                    cached
                        .body
                        .replace(first + idx, list_line(item, active, width, styles));
                }
            }
            cached.selected = selected;
        }
        let visible = area.height.saturating_sub(
            super::top_chrome_rows(area.height) + 1 + if panel.filtering { 2 } else { 0 },
        );
        scroll = picker::window(first + selected, cached.body.lines.len(), visible.into()).start;
    }
    if !panel.loading
        && !panel.filtering
        && panel.error.is_none()
        && let Some(result) = &panel.result
    {
        let actions = panel.actions();
        if let Some((_, action)) = actions.get(panel.selected_action) {
            selected_label = wrap::truncate(&clean(&action.label), width.saturating_sub(20).max(1));
            hints.push(("enter", &selected_label));
            if actions.len() > 1 {
                hints.push(("←/→", "action"));
            }
        }
        if result.next_cursor.is_some() {
            hints.push(("n", "next page"));
        }
        if matches!(panel.view(), Some(ExtensionView::List { .. })) {
            hints.extend([("/", "filter"), ("↑↓", "select")]);
        } else {
            hints.push(("↑↓", "scroll"));
        }
    }
    hints.push(("esc", if panel.filtering { "done" } else { "close" }));
    let (clamped, visible, surface) = page::render(
        frame,
        area,
        styles,
        page::Page {
            title: &cached.title,
            hints: &hints,
            filter,
            lines: &cached.body,
            scroll,
            selection,
        },
    );
    panel.layout = Some(cached);
    panel.visible_rows = visible;
    if matches!(panel.view(), Some(ExtensionView::List { .. })) {
        panel.list.scroll = clamped;
    } else {
        panel.scroll = clamped;
    }
    surface
}

fn detail(
    lines: &mut Vec<Line<'static>>,
    section: &ExtensionDetailSection,
    width: usize,
    styles: Styles,
) {
    let heading = match section {
        ExtensionDetailSection::KeyValues { heading, .. }
        | ExtensionDetailSection::Markdown { heading, .. }
        | ExtensionDetailSection::Table { heading, .. } => heading,
    };
    if let Some(heading) = heading {
        lines.push(Line::styled(clean(heading), styles.heading()));
    }
    match section {
        ExtensionDetailSection::KeyValues { items, .. } => {
            let labels: Vec<_> = items.iter().map(|item| clean(&item.key)).collect();
            let rows: Vec<_> = labels
                .iter()
                .zip(items)
                .map(|(label, item)| (label.as_str(), item.value.clone(), None))
                .collect();
            lines.extend(chrome::kv_lines(&rows, styles, width));
        }
        ExtensionDetailSection::Markdown { content, .. } => {
            lines.extend(markdown::render(content, width, &styles, styles.text()));
        }
        ExtensionDetailSection::Table { table, .. } => table_lines(lines, table, width, styles),
    }
}

fn table_lines(
    lines: &mut Vec<Line<'static>>,
    table: &ExtensionTable,
    width: usize,
    styles: Styles,
) {
    let columns = table.columns.len().max(1);
    let cells = (width.saturating_sub(columns - 1) / columns).max(1);
    for (index, row) in std::iter::once(&table.columns)
        .chain(&table.rows)
        .enumerate()
    {
        let mut text = String::new();
        for value in row {
            let cell = wrap::truncate(&clean(value), cells);
            text.push_str(&cell);
            text.push_str(&" ".repeat(cells.saturating_sub(wrap::width(&cell)) + 1));
        }
        lines.push(Line::styled(
            text.trim_end().to_owned(),
            if index == 0 {
                styles.bold()
            } else {
                styles.text()
            },
        ));
    }
}
