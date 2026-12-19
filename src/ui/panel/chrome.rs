use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::types::{FilterBar, FooterItem, Tone};
use crate::ui::chrome as ui_chrome;
use crate::ui::theme::Styles;
use crate::wrap::{self, sanitize, width, wrap};

pub use ui_chrome::elide_path_left;

pub(super) fn render_filter_line(bar: &FilterBar, cells: usize, styles: Styles) -> Line<'static> {
    let mut spans = vec![Span::raw("  ")];
    spans.extend(
        ui_chrome::prompt_line(
            bar.prefix,
            &bar.query,
            bar.placeholder,
            bar.active,
            cells.saturating_sub(2),
            styles,
        )
        .spans,
    );
    Line::from(spans)
}

pub(super) fn hairline_divider(cells: usize, styles: Styles) -> Line<'static> {
    if cells <= 4 {
        return Line::default();
    }
    Line::from(vec![
        Span::raw("  "),
        Span::styled("─".repeat(cells - 4), styles.faint()),
    ])
}

/// Shared top border for every bottom sheet (`─ Title ─── status ─`).
pub(crate) fn title_border(
    title: &str,
    status: Option<&str>,
    styles: Styles,
    cells: usize,
) -> Line<'static> {
    let border = styles.border();
    let title = truncate(title, cells.saturating_sub(4));
    let status = status
        .map(|s| truncate(s, cells.saturating_sub(width(&title) + 8)))
        .filter(|s| !s.is_empty());
    let used = 3 + width(&title) + status.as_ref().map_or(0, |s| width(s) + 3);
    let mut spans = vec![
        Span::styled("─ ", border),
        Span::styled(title, styles.bold()),
        Span::styled(" ", border),
        Span::styled("─".repeat(cells.saturating_sub(used)), border),
    ];
    if let Some(status) = status {
        spans.push(Span::styled(" ", border));
        spans.push(Span::styled(status, styles.dim()));
        spans.push(Span::styled(" ─", border));
    }
    Line::from(spans)
}

fn footer_item_spans(item: &FooterItem, styles: Styles) -> Vec<Span<'static>> {
    match item {
        FooterItem::Prompt { text, tone } => {
            let style = match tone {
                Tone::Failure => styles.failure().add_modifier(Modifier::BOLD),
                Tone::Warning => styles.warning().add_modifier(Modifier::BOLD),
                Tone::Accent => styles.accent().add_modifier(Modifier::BOLD),
                Tone::Success => styles.success().add_modifier(Modifier::BOLD),
                Tone::Plain => styles.bold(),
                Tone::Dim => styles.dim(),
                Tone::Faint => styles.faint(),
            };
            vec![Span::styled(sanitize(text).into_owned(), style)]
        }
        FooterItem::Key { key, label } => {
            let key_style = styles.dim().add_modifier(Modifier::BOLD);
            let mut spans = vec![Span::styled(key.clone(), key_style)];
            if !label.is_empty() {
                spans.push(Span::styled(format!(" {label}"), styles.faint()));
            }
            spans
        }
    }
}

/// Quiet bottom closing rule separating the sheet cleanly from the footer.
pub(super) fn closing_border(styles: Styles, cells: usize) -> Line<'static> {
    Line::from(Span::styled("─".repeat(cells), styles.border()))
}

/// Shared header key-hint row with semantic prompts + right-pinned closing key
/// (`esc`), inset symmetrically by 2 cells and dropping middle keys cleanly on
/// narrow screens instead of clipping mid-word.
pub(crate) fn hint_line_items(items: &[FooterItem], styles: Styles, cells: usize) -> Line<'static> {
    if items.is_empty() || cells < 4 {
        return Line::default();
    }

    // Separate a trailing `esc` / `n/esc` key so it pins cleanly to the right edge.
    let exit_idx = match items.last() {
        Some(FooterItem::Key { key, .. })
            if items.len() > 1 && matches!(key.as_str(), "esc" | "n/esc" | "enter/esc") =>
        {
            Some(items.len() - 1)
        }
        _ => None,
    };

    let interior = cells.saturating_sub(4); // 2-cell inset on both left and right
    let ui_chrome::HintBarLayout { left, exit } =
        ui_chrome::layout_hint_bar(items, exit_idx, interior, true, |item, avail, is_first| {
            let spans = footer_item_spans(item, styles);
            if is_first
                && ui_chrome::spans_width(&spans) > avail
                && let FooterItem::Prompt { text, tone } = item
            {
                let clipped = truncate(text, avail.max(4).min(interior));
                return Some(footer_item_spans(
                    &FooterItem::Prompt {
                        text: clipped,
                        tone: *tone,
                    },
                    styles,
                ));
            }
            Some(spans)
        });

    let mut spans = Vec::with_capacity(left.spans.len() + 5);
    spans.push(Span::raw("  "));
    spans.extend(left.spans);

    if let Some(exit) = exit
        && interior >= left.width + exit.width + usize::from(left.width > 0) * 2
    {
        let pad = interior - left.width - exit.width;
        if pad > 0 {
            spans.push(Span::raw(" ".repeat(pad)));
        }
        spans.extend(exit.spans);
    }

    Line::from(spans)
}

/// Sanitizes `text` and shortens it to `cells`, ending with `…` when cut.
pub fn truncate(text: &str, cells: usize) -> String {
    wrap::truncate(&sanitize(text), cells)
}

/// Wraps one message into sheet body lines.
pub fn body_lines(text: &str, cells: usize, style: Style) -> Vec<Line<'static>> {
    wrap(&sanitize(text), cells)
        .into_iter()
        .map(|line| Line::from(Span::styled(line, style)))
        .collect()
}
