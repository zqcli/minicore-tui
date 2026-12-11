//! Top tab bar, subagent switcher strip, and scrollable frame chrome for `/usage`.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::ui::chrome::{self, ScrollLines};
use crate::ui::theme::Styles;
use crate::usage::{OverallPane, UsageTab};

use super::{UsageChrome, UsageHitAreas, truncate_plain};

impl<'a, const N: usize> From<&'a [Line<'static>; N]> for ScrollLines<'a> {
    fn from(lines: &'a [Line<'static>; N]) -> Self {
        lines.as_slice().into()
    }
}

/// Renders the full-screen `/usage` view chrome and pre-built scrollable body
/// `lines` inside `area` (already inset by the standard transcript gutter),
/// returning click hit areas and the clamped scroll offset.
pub fn render_lines<'a>(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    chrome: &UsageChrome<'_>,
    lines: impl Into<ScrollLines<'a>>,
    selection: Option<crate::app::selection::Drag>,
) -> (UsageHitAreas, usize, crate::app::selection::ViewSurface) {
    if area.width < 12 || area.height < 4 {
        return (
            UsageHitAreas::default(),
            0,
            crate::app::selection::ViewSurface::default(),
        );
    }

    let chrome_w = usize::from(area.width);

    // Row 0: standard `← Usage · context` top bar + right-aligned `[Session]  Overall` tabs.
    let subtitle = match chrome.tab {
        UsageTab::Session => chrome.session_title.unwrap_or("Session").to_owned(),
        UsageTab::Overall => {
            if chrome.include_delegated {
                format!("Overall · {}", chrome.range.label())
            } else {
                format!("Overall · {} · Main only", chrome.range.label())
            }
        }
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

    // Bottom row: standard key hints + latest non-flash view notice on right.
    let compact_hints = chrome_w < 92;
    let has_target_bar = chrome.tab == UsageTab::Session && chrome.session_targets.len() > 1;
    let hints: &[(&str, &str)] = match chrome.tab {
        UsageTab::Session if has_target_bar && compact_hints => &[
            ("tab", "tab"),
            ("←/→", "agent"),
            ("a", "total"),
            ("c", "copy"),
            ("esc", "back"),
        ],
        UsageTab::Session if has_target_bar => &[
            ("tab", "switch"),
            ("←/→", "agent"),
            ("a", "total"),
            ("c", "copy"),
            ("↑/↓", "scroll"),
            ("esc", "back"),
        ],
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
    super::super::draw_bottom_bar(frame, area, hints, chrome.feedback, styles);

    let mut body_y = area.y + 2;
    let mut target_hits = Vec::new();
    if has_target_bar && area.height >= 6 {
        target_hits = draw_target_switcher_bar(
            frame,
            Rect {
                x: area.x,
                y: body_y,
                width: area.width,
                height: 1,
            },
            chrome.session_targets,
            chrome.selected_target,
            styles,
        );
        body_y += 2;
    }

    let body = Rect {
        x: area.x,
        y: body_y,
        width: area.width,
        height: area.bottom().saturating_sub(1).saturating_sub(body_y),
    };
    if body.is_empty() {
        return (
            UsageHitAreas {
                back_btn,
                session_tab,
                overall_tab,
                target_hits,
            },
            0,
            crate::app::selection::ViewSurface::default(),
        );
    }

    let (clamped, surface) = chrome::render_scrollable_lines_selected(
        frame,
        body,
        lines.into(),
        chrome.scroll,
        true,
        selection,
        styles,
    );
    (
        UsageHitAreas {
            back_btn,
            session_tab,
            overall_tab,
            target_hits,
        },
        clamped,
        surface,
    )
}

/// Renders the pinned 1-row `Agent` target switcher strip on `/usage` `Session` tab
/// whenever delegated subagents exist (`Main`, each subagent, and `All (+N)`).
fn draw_target_switcher_bar(
    frame: &mut Frame,
    area: Rect,
    targets: &[String],
    selected: usize,
    styles: Styles,
) -> Vec<(Rect, usize)> {
    let mut hits = Vec::new();
    if area.is_empty() || targets.is_empty() {
        return hits;
    }
    let buf = frame.buffer_mut();
    let active = selected.min(targets.len() - 1);
    let prefix = "Agent  ";
    let prefix_w = crate::wrap::width(prefix);
    let counter = format!("{}/{}", active + 1, targets.len());
    let counter_w = crate::wrap::width(&counter);

    let total_w = usize::from(area.width);
    let show_counter = total_w >= prefix_w + counter_w + 16;
    let chips_limit = if show_counter {
        total_w.saturating_sub(prefix_w + counter_w + 2)
    } else {
        total_w.saturating_sub(prefix_w)
    };

    // Format each chip cleanly; cap long subagent names so multiple chips fit nicely.
    let chip_labels: Vec<String> = targets
        .iter()
        .map(|label| truncate_plain(label, 22))
        .collect();
    let chip_widths: Vec<usize> = chip_labels
        .iter()
        .map(|label| crate::wrap::width(label) + 2)
        .collect();

    // Window the chip strip around `active` when total width exceeds the bar.
    let mut start = active;
    let mut end = active + 1;
    let mut used = chip_widths[active];
    loop {
        let mut grew = false;
        if end < targets.len() {
            let need = chip_widths[end] + 1;
            let reserve = usize::from(start > 0) * 2 + usize::from(end + 1 < targets.len()) * 2;
            if used + need + reserve <= chips_limit {
                used += need;
                end += 1;
                grew = true;
            }
        }
        if start > 0 {
            let need = chip_widths[start - 1] + 1;
            let reserve = usize::from(start > 1) * 2 + usize::from(end < targets.len()) * 2;
            if used + need + reserve <= chips_limit {
                used += need;
                start -= 1;
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }

    let mut x = area.x;
    buf.set_string(x, area.y, prefix, styles.dim());
    x = x.saturating_add(prefix_w as u16);

    if start > 0 && x + 2 <= area.right() {
        buf.set_string(x, area.y, "‹ ", styles.meta());
        x = x.saturating_add(2);
    }

    let max_x = if show_counter {
        area.right().saturating_sub(counter_w as u16 + 1)
    } else {
        area.right()
    };

    let visible_items: Vec<(usize, &str)> = (start..end)
        .map(|idx| (idx, chip_labels[idx].as_str()))
        .collect();
    let (end_x, rendered_hits) =
        chrome::render_tabs(buf, x, area.y, max_x, &visible_items, active, styles);
    hits.extend(rendered_hits);

    if end < targets.len() && end_x < max_x {
        buf.set_string(end_x + 1, area.y, "›", styles.meta());
    }

    if show_counter {
        let cx = area.right().saturating_sub(counter_w as u16);
        buf.set_string(cx, area.y, &counter, styles.faint());
    }

    hits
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
