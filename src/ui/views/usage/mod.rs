//! Full-screen `/usage` workspace (`Session` and `Overall` tabs), sharing the
//! same chrome, rail surfaces, vertical split divider and scrollable body as
//! `/tasks`, `/diff`, `/context` and `/session`.

mod overall;
mod panes;
mod session;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::ui::chrome;
use crate::ui::theme::Styles;
use crate::usage::{OverallPane, OverallStats, UsageMetric, UsageRange, UsageTab};

use super::key_hints;

pub use overall::build_overall_lines;
pub use session::build_session_lines;

/// Click hit-test targets for the full-screen `/usage` view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageHitAreas {
    pub back_btn: Rect,
    pub session_tab: Rect,
    pub overall_tab: Rect,
}

/// Chrome inputs needed to paint the top bar, rule, and bottom hints for `/usage`.
pub struct UsageChrome<'a> {
    pub tab: UsageTab,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub session_title: Option<&'a str>,
    pub loading_label: Option<&'a str>,
    pub copied: bool,
    pub scroll: usize,
}

/// Inputs needed to build the `Overall` tab body lines.
pub struct OverallRender<'a> {
    pub stats: &'a OverallStats,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub selected_session: usize,
}

/// Cache key for laid-out `/usage` body lines.
///
/// Scroll offset, loading badge, and transient `✓ Copied` feedback are
/// excluded so scroll frames and copy-badge decay reuse cached lines in O(1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageLayoutKey {
    pub cache_revision: u64,
    pub tab: UsageTab,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub selected_session: usize,
    pub has_session: bool,
    pub data_fingerprint: u64,
    pub day_hour: Option<(i16, i8, i8, u8)>,
    pub content_w: usize,
    pub compact_v: bool,
    pub styles: Styles,
}

/// Scroll-frame layout cache for `/usage` body lines.
#[derive(Default)]
pub struct UsageLayout {
    key: Option<UsageLayoutKey>,
    lines: Vec<Line<'static>>,
    clamped_selected: usize,
    #[cfg(test)]
    builds: usize,
}

impl UsageLayout {
    pub fn matches(&self, key: &UsageLayoutKey) -> bool {
        self.key.as_ref() == Some(key)
    }

    pub fn store(
        &mut self,
        key: UsageLayoutKey,
        lines: Vec<Line<'static>>,
        clamped_selected: usize,
    ) {
        self.key = Some(key);
        self.lines = lines;
        self.clamped_selected = clamped_selected;
        #[cfg(test)]
        {
            self.builds += 1;
        }
    }

    pub fn lines_and_selected(&self) -> (&[Line<'static>], usize) {
        (&self.lines, self.clamped_selected)
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.lines.clear();
        self.clamped_selected = 0;
    }

    #[cfg(test)]
    pub fn builds(&self) -> usize {
        self.builds
    }
}

/// Returns `(content_w, compact_v)` for the scrollable body of `/usage`, or
/// `None` when the viewport is too small to show any body rows.
pub fn body_metrics(area: Rect, tab: UsageTab) -> Option<(usize, bool)> {
    if area.width < 12 || area.height < 4 {
        return None;
    }
    let body_h = area.height.saturating_sub(3);
    if body_h == 0 {
        return None;
    }
    Some((content_width_for_area(area, tab), body_h <= 26))
}

/// Returns the full content width for `/usage`, matching `/tasks`, `/diff` and
/// `/context` by expanding across the entire terminal viewport without a narrow cap.
/// Reserves 2 columns on the right only when the body may need a scrollbar.
pub fn content_width_for_area(area: Rect, tab: UsageTab) -> usize {
    let body_h = area.height.saturating_sub(3);
    let min_no_scroll_h = match tab {
        UsageTab::Session => 24,
        UsageTab::Overall => 25,
    };
    let reserve = if area.width < 68 || body_h < min_no_scroll_h {
        2
    } else {
        0
    };
    usize::from(area.width.saturating_sub(reserve)).max(20)
}

/// Computes the heatmap week count filling the full viewport width cleanly.
pub fn heatmap_weeks_for_area(area: Rect) -> usize {
    let content_w = content_width_for_area(area, UsageTab::Overall);
    if content_w >= 58 {
        // 3 cells per week (`██ `): true 1:1 square tiles spanning the full width.
        (content_w.saturating_sub(4) / 3).clamp(16, 78)
    } else {
        // 2 cells per week (`■ `) on very narrow terminals.
        (content_w.saturating_sub(4) / 2).clamp(8, 24)
    }
}

/// Renders the full-screen `/usage` view chrome and pre-built scrollable body
/// `lines` inside `area` (already inset by the standard transcript gutter),
/// returning click hit areas and the clamped scroll offset.
pub fn render_lines(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    chrome: &UsageChrome<'_>,
    lines: &[Line<'static>],
) -> (UsageHitAreas, usize) {
    if area.width < 12 || area.height < 4 {
        return (UsageHitAreas::default(), 0);
    }

    let chrome_w = usize::from(area.width);

    // Row 0: standard `← Usage · context` top bar + right-aligned `[Session]  Overall` tabs.
    let base_subtitle = match chrome.tab {
        UsageTab::Session => chrome.session_title.unwrap_or("Session").to_owned(),
        UsageTab::Overall => {
            if chrome.include_delegated {
                format!("Overall · {}", chrome.range.label())
            } else {
                format!("Overall · {} · Main only", chrome.range.label())
            }
        }
    };
    let subtitle = match chrome.loading_label {
        Some(progress) => format!("{base_subtitle} · {progress}"),
        None => base_subtitle,
    };
    let (back_btn, session_tab, overall_tab) =
        draw_top_bar(frame, area, chrome_w, &subtitle, chrome.tab, styles);

    // Row 1: crisp rule separating header chrome from the scrollable body.
    if area.height >= 3 {
        chrome::draw_rule(
            frame.buffer_mut(),
            area.x,
            area.y + 1,
            area.width,
            false,
            styles,
        );
    }

    // Bottom row: standard key hints + transient `✓ Copied` confirmation on right.
    let compact_hints = chrome_w < 92;
    let hints: &[(&str, &str)] = match chrome.tab {
        UsageTab::Session => &[
            ("tab", "switch"),
            ("c", "copy"),
            ("↑/↓", "scroll"),
            ("esc", "back"),
        ],
        UsageTab::Overall if chrome.pane == OverallPane::Sessions && compact_hints => &[
            ("tab", "tab"),
            ("1-5", "range"),
            ("k", "view"),
            ("enter", "open"),
            ("c", "copy"),
            ("esc", "back"),
        ],
        UsageTab::Overall if chrome.pane == OverallPane::Sessions => &[
            ("tab", "switch"),
            ("1-5/t", "range"),
            ("m", "metric"),
            ("k", "view"),
            ("d", "tasks"),
            ("enter", "open"),
            ("c", "copy"),
            ("esc", "back"),
        ],
        UsageTab::Overall if compact_hints => &[
            ("tab", "tab"),
            ("1-5", "range"),
            ("m", "metric"),
            ("k", "view"),
            ("d", "tasks"),
            ("c", "copy"),
            ("esc", "back"),
        ],
        UsageTab::Overall => &[
            ("tab", "switch"),
            ("1-5/t", "range"),
            ("m", "metric"),
            ("k", "view"),
            ("d", "tasks"),
            ("c", "copy"),
            ("esc", "back"),
        ],
    };
    draw_bottom_bar(frame, area, chrome_w, hints, chrome.copied, styles);

    let body = Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: area.height.saturating_sub(3),
    };
    if body.is_empty() {
        return (
            UsageHitAreas {
                back_btn,
                session_tab,
                overall_tab,
            },
            0,
        );
    }

    let clamped = chrome::render_scrollable_lines(frame, body, lines, chrome.scroll, styles);
    (
        UsageHitAreas {
            back_btn,
            session_tab,
            overall_tab,
        },
        clamped,
    )
}

fn draw_top_bar(
    frame: &mut Frame,
    area: Rect,
    chrome_w: usize,
    subtitle: &str,
    active: UsageTab,
    styles: Styles,
) -> (Rect, Rect, Rect) {
    let tab_items = [
        (UsageTab::Session, "Session"),
        (UsageTab::Overall, "Overall"),
    ];
    let tabs_w = usize::from(chrome::tabs_width(&["Session", "Overall"]));
    let max_left = chrome_w.saturating_sub(tabs_w + 2);
    let prefix = "← Usage";
    let mut left_spans = vec![
        Span::styled("← ", styles.meta()),
        Span::styled("Usage", styles.bold()),
    ];
    let mut left_w = crate::wrap::width(prefix);
    if !subtitle.is_empty() && max_left > left_w + 4 {
        let room = max_left.saturating_sub(left_w + 3);
        let clipped = truncate_plain(subtitle, room);
        if !clipped.is_empty() {
            left_w += 3 + crate::wrap::width(&clipped);
            left_spans.push(Span::styled(format!(" · {clipped}"), styles.meta()));
        }
    }

    let buf = frame.buffer_mut();
    buf.set_line(area.x, area.y, &Line::from(left_spans), area.width);
    let tabs_x = area
        .right()
        .saturating_sub(tabs_w as u16)
        .max(area.x + (left_w + 1) as u16);
    let (_, hits) = chrome::render_tabs(
        buf,
        tabs_x,
        area.y,
        area.right(),
        &tab_items,
        active,
        styles,
    );
    let session_tab = hits.first().map_or(Rect::default(), |&(r, _)| r);
    let overall_tab = hits.get(1).map_or(Rect::default(), |&(r, _)| r);

    (
        Rect::new(area.x, area.y, crate::wrap::width(prefix) as u16, 1),
        session_tab,
        overall_tab,
    )
}

fn draw_bottom_bar(
    frame: &mut Frame,
    area: Rect,
    chrome_w: usize,
    hints: &[(&str, &str)],
    copied: bool,
    styles: Styles,
) {
    if area.height < 2 {
        return;
    }
    let y = area.bottom() - 1;
    let badge = "✓ Copied";
    let badge_w = crate::wrap::width(badge);
    let max_left = if copied {
        chrome_w.saturating_sub(badge_w + 2)
    } else {
        chrome_w
    };
    let mut visible_hints: Vec<(&str, &str)> = Vec::with_capacity(hints.len());
    for &item in hints {
        visible_hints.push(item);
        let probe = key_hints(&visible_hints, styles);
        let w: usize = probe.iter().map(|s| crate::wrap::width(&s.content)).sum();
        if w > max_left {
            visible_hints.pop();
            break;
        }
    }
    let mut spans = key_hints(&visible_hints, styles);
    if copied {
        let left_w: usize = spans.iter().map(|s| crate::wrap::width(&s.content)).sum();
        if chrome_w > left_w + badge_w {
            spans.push(Span::raw(" ".repeat(chrome_w - left_w - badge_w)));
        }
        spans.push(Span::styled(
            badge,
            styles.success().add_modifier(Modifier::BOLD),
        ));
    }
    frame
        .buffer_mut()
        .set_line(area.x, y, &Line::from(spans), area.width);
}

/// Renders the 2×6 (or 4×3 narrow) KPI matrix on a quiet `card` surface with
/// left `▎` rail, matching minicore-tui's card aesthetic.
fn push_kpi_card(
    lines: &mut Vec<Line<'static>>,
    row1: &[(&str, String); 6],
    row2: &[(&str, String); 6],
    width: usize,
    stacked: bool,
    styles: Styles,
) {
    let surface = styles.card();
    let rail_style = surface.patch(styles.user_rail());
    // `▎ ` (2) + inner_w + ` ` (1) = width
    let inner_w = width.saturating_sub(3).max(1);
    let pad_row = || {
        Line::from(vec![
            Span::styled("▎", rail_style),
            Span::styled(" ".repeat(width.saturating_sub(1)), surface),
        ])
    };
    let wrap_row = |content_spans: Vec<Span<'static>>| {
        let used: usize = content_spans
            .iter()
            .map(|s| crate::wrap::width(&s.content))
            .sum();
        let mut spans = Vec::with_capacity(content_spans.len() + 3);
        spans.push(Span::styled("▎ ", rail_style));
        spans.extend(content_spans);
        let tail = width.saturating_sub(2 + used);
        if tail > 0 {
            spans.push(Span::styled(" ".repeat(tail), surface));
        }
        Line::from(spans)
    };

    if stacked {
        let cols = distribute_cols(inner_w, &[1, 1, 1]);
        for (idx, group) in [&row1[0..3], &row1[3..6], &row2[0..3], &row2[3..6]]
            .into_iter()
            .enumerate()
        {
            if idx > 0 {
                lines.push(pad_row());
            }
            lines.push(wrap_row(kpi_label_spans(group, &cols, surface, styles)));
            lines.push(wrap_row(kpi_value_spans(group, &cols, surface, styles)));
        }
    } else {
        // Extra width for TPM (col 1) and SPEED (col 4) prevents crowding at 80 cols.
        let cols = distribute_cols(inner_w, &[12, 14, 11, 12, 13, 10]);
        lines.push(wrap_row(kpi_label_spans(row1, &cols, surface, styles)));
        lines.push(wrap_row(kpi_value_spans(row1, &cols, surface, styles)));
        lines.push(pad_row());
        lines.push(wrap_row(kpi_label_spans(row2, &cols, surface, styles)));
        lines.push(wrap_row(kpi_value_spans(row2, &cols, surface, styles)));
    }
}

fn kpi_label_spans(
    items: &[(&str, String)],
    cols: &[usize],
    surface: Style,
    styles: Styles,
) -> Vec<Span<'static>> {
    let last = items.len().saturating_sub(1);
    let label_style = surface.patch(styles.dim());
    items
        .iter()
        .zip(cols)
        .enumerate()
        .map(|(idx, ((label, _), &w))| {
            let cell = if idx < last && w > 1 {
                format!("{} ", pad_right_trunc(label, w - 1))
            } else {
                pad_right_trunc(label, w)
            };
            Span::styled(cell, label_style)
        })
        .collect()
}

fn kpi_value_spans(
    items: &[(&str, String)],
    cols: &[usize],
    surface: Style,
    styles: Styles,
) -> Vec<Span<'static>> {
    let last = items.len().saturating_sub(1);
    items
        .iter()
        .zip(cols)
        .enumerate()
        .map(|(idx, ((_, value), &w))| {
            let val_style = if value == "—" {
                surface.patch(styles.dim())
            } else {
                surface.patch(styles.bold())
            };
            let cell = if idx < last && w > 1 {
                format!("{} ", pad_right_trunc(value, w - 1))
            } else {
                pad_right_trunc(value, w)
            };
            Span::styled(cell, val_style)
        })
        .collect()
}

fn two_sided_header(
    left: &str,
    right: &str,
    width: usize,
    left_style: Style,
    right_style: Style,
) -> Line<'static> {
    let lw = crate::wrap::width(left);
    let rw = crate::wrap::width(right);
    if lw + 1 + rw <= width {
        let gap = width - lw - rw;
        Line::from(vec![
            Span::styled(left.to_owned(), left_style),
            Span::raw(" ".repeat(gap)),
            Span::styled(right.to_owned(), right_style),
        ])
    } else {
        let avail_left = width.saturating_sub(rw + 1);
        Line::from(vec![
            Span::styled(pad_right_trunc(left, avail_left), left_style),
            Span::raw(" "),
            Span::styled(right.to_owned(), right_style),
        ])
    }
}

fn distribute_cols(width: usize, weights: &[usize]) -> Vec<usize> {
    let sum: usize = weights.iter().copied().sum();
    if sum == 0 || weights.is_empty() {
        return Vec::new();
    }
    let mut cols: Vec<usize> = weights.iter().map(|&w| (width * w / sum).max(1)).collect();
    let used: usize = cols.iter().sum();
    if used < width {
        if let Some(last) = cols.last_mut() {
            *last += width - used;
        }
    } else if used > width {
        let mut excess = used - width;
        for c in cols.iter_mut().rev() {
            let take = (*c).saturating_sub(1).min(excess);
            *c -= take;
            excess -= take;
            if excess == 0 {
                break;
            }
        }
    }
    cols
}

fn truncate_plain(text: &str, width: usize) -> String {
    crate::wrap::truncate(text, width)
}

fn pad_right_trunc(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let w = crate::wrap::width(text);
    if w <= width {
        format!("{text}{}", " ".repeat(width - w))
    } else {
        let clipped = truncate_plain(text, width);
        let cw = crate::wrap::width(&clipped);
        if cw < width {
            format!("{clipped}{}", " ".repeat(width - cw))
        } else {
            clipped
        }
    }
}

fn line_display_width(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .map(|s| crate::wrap::width(&s.content))
        .sum()
}
