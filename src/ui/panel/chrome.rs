use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::types::{FilterBar, FooterItem, TabItem, Tone};
use crate::ui::chrome as ui_chrome;
use crate::ui::theme::Styles;
use crate::wrap::{self, sanitize, width, wrap};

pub(super) fn render_filter_line(bar: &FilterBar, cells: usize, styles: Styles) -> Line<'static> {
    let mut spans = vec![Span::raw("  ")];
    if bar.active || !bar.query.is_empty() {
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
    } else {
        let lead_w = width(bar.prefix);
        spans.push(Span::styled(bar.prefix, styles.meta()));
        spans.push(Span::styled(
            truncate(bar.placeholder, cells.saturating_sub(2 + lead_w)),
            styles.faint(),
        ));
    }
    Line::from(spans)
}

pub(super) fn tab_spans(tabs: &[TabItem], styles: Styles) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(tabs.len());
    for tab in tabs {
        let text = if tab.active {
            format!("[{}]", tab.label)
        } else {
            format!(" {} ", tab.label)
        };
        let style = if tab.active {
            styles.accent().add_modifier(Modifier::BOLD)
        } else {
            styles.dim()
        };
        out.push(Span::styled(text, style));
    }
    out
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

fn footer_item_width(item: &FooterItem) -> usize {
    match item {
        FooterItem::Prompt { text, .. } => width(&sanitize(text)),
        FooterItem::Key { key, label } => {
            let kw = width(key);
            if label.is_empty() {
                kw
            } else {
                kw + 1 + width(label)
            }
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
    let (left_all, right_item) = match items.last() {
        Some(FooterItem::Key { key, .. })
            if items.len() > 1 && matches!(key.as_str(), "esc" | "n/esc" | "enter/esc") =>
        {
            (&items[..items.len() - 1], items.last())
        }
        _ => (items, None),
    };

    let interior = cells.saturating_sub(4); // 2-cell inset on both left and right
    let right_w = right_item.map_or(0, footer_item_width);
    let left_budget = if right_item.is_some() {
        interior.saturating_sub(right_w + 2)
    } else {
        interior
    };

    let mut kept_left: Vec<&FooterItem> = Vec::with_capacity(left_all.len());
    let mut left_w = 0usize;
    for item in left_all {
        let iw = footer_item_width(item);
        let sep = if kept_left.is_empty() { 0 } else { 2 };
        if left_w + sep + iw <= left_budget {
            left_w += sep + iw;
            kept_left.push(item);
        } else if kept_left.is_empty() {
            if let FooterItem::Prompt { text, tone } = item {
                let clipped = truncate(text, left_budget.max(4).min(interior));
                let mut spans = vec![Span::raw("  ")];
                let clipped_w = width(&clipped);
                spans.extend(footer_item_spans(
                    &FooterItem::Prompt {
                        text: clipped,
                        tone: *tone,
                    },
                    styles,
                ));
                if let Some(r) = right_item
                    && interior >= clipped_w + right_w + 2
                {
                    let pad = interior - clipped_w - right_w;
                    spans.push(Span::raw(" ".repeat(pad)));
                    spans.extend(footer_item_spans(r, styles));
                }
                return Line::from(spans);
            }
            break;
        } else {
            break;
        }
    }

    let mut spans = Vec::with_capacity(kept_left.len() * 3 + 4);
    spans.push(Span::raw("  "));
    let mut used = 0usize;
    for (idx, item) in kept_left.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("  "));
            used += 2;
        }
        let item_spans = footer_item_spans(item, styles);
        used += item_spans.iter().map(|s| width(&s.content)).sum::<usize>();
        spans.extend(item_spans);
    }

    if let Some(r) = right_item {
        let r_spans = footer_item_spans(r, styles);
        let rw: usize = r_spans.iter().map(|s| width(&s.content)).sum();
        if interior >= used + rw + usize::from(used > 0) * 2 {
            let pad = interior - used - rw;
            if pad > 0 {
                spans.push(Span::raw(" ".repeat(pad)));
            }
            spans.extend(r_spans);
        }
    }

    Line::from(spans)
}

/// Sanitizes `text` and shortens it to `cells`, ending with `…` when cut.
pub fn truncate(text: &str, cells: usize) -> String {
    wrap::truncate(&sanitize(text), cells)
}

/// Sanitizes a filesystem path and elides from the LEFT when it exceeds
/// `max_cells`, preserving trailing path components (e.g. `…/audit/demo-api`).
pub fn elide_path_left(path: &str, max_cells: usize) -> String {
    let clean = sanitize(path);
    if max_cells == 0 {
        return String::new();
    }
    if width(&clean) <= max_cells {
        return clean.into_owned();
    }
    if max_cells == 1 {
        return "…".to_owned();
    }
    let sep = if clean.contains('\\') && !clean.contains('/') {
        '\\'
    } else {
        '/'
    };
    // Try preserving whole trailing segments first (e.g. `…/parent/leaf`).
    let segments: Vec<&str> = clean.split(sep).filter(|s| !s.is_empty()).collect();
    if segments.len() >= 2 {
        let mut chosen = Vec::new();
        let mut used = 1usize; // leading `…`
        for seg in segments.iter().rev() {
            let add = 1 + width(seg); // `sep` + segment
            if used + add <= max_cells {
                chosen.push(*seg);
                used += add;
            } else {
                break;
            }
        }
        if !chosen.is_empty() {
            chosen.reverse();
            return format!("…{sep}{}", chosen.join(&sep.to_string()));
        }
    }
    // Single segment or leaf alone exceeds budget: keep rightmost characters.
    let budget = max_cells.saturating_sub(1);
    let mut tail = Vec::new();
    let mut used = 0usize;
    for ch in clean.chars().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > budget {
            break;
        }
        tail.push(ch);
        used += cw;
    }
    tail.reverse();
    let suffix: String = tail.into_iter().collect();
    format!("…{suffix}")
}

/// Wraps one message into sheet body lines.
pub fn body_lines(text: &str, cells: usize, style: Style) -> Vec<Line<'static>> {
    wrap(&sanitize(text), cells)
        .into_iter()
        .map(|line| Line::from(Span::styled(line, style)))
        .collect()
}
