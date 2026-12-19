//! Top tab bar, subagent switcher strip, and scrollable frame chrome for `/usage`.

use crate::usage::RangeDisplay;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::ui::chrome::{self, ScrollLines};
use crate::ui::theme::Styles;
use crate::usage::UsageTab;

use super::{UsageChrome, UsageHitAreas, UsageSessionTarget, body_metrics};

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
    let has_target_bar = chrome.tab == UsageTab::Session && chrome.session_targets.len() > 1;
    let Some((body, show_targets)) = body_metrics(area, has_target_bar) else {
        return (
            UsageHitAreas::default(),
            0,
            crate::app::selection::ViewSurface::default(),
        );
    };
    render_lines_with_body(
        frame,
        area,
        body,
        show_targets,
        styles,
        chrome,
        lines,
        selection,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_lines_with_body<'a>(
    frame: &mut Frame,
    area: Rect,
    body: Rect,
    show_targets: bool,
    styles: Styles,
    chrome: &UsageChrome<'_>,
    lines: impl Into<ScrollLines<'a>>,
    selection: Option<crate::app::selection::Drag>,
) -> (UsageHitAreas, usize, crate::app::selection::ViewSurface) {
    let has_target_bar = chrome.tab == UsageTab::Session && chrome.session_targets.len() > 1;
    let chrome_w = usize::from(area.width);

    // Row 0: standard `← Usage · context` top bar + right-aligned `[Session]  Overall` tabs.
    let subtitle = match chrome.tab {
        UsageTab::Session => chrome.session_title.unwrap_or("Session").to_owned(),
        UsageTab::Overall if chrome.include_delegated => chrome.range.label().to_owned(),
        UsageTab::Overall => format!("{} · Main only", chrome.range.label()),
    };
    let (back_btn, session_tab, overall_tab) =
        draw_top_bar(frame, area, chrome_w, &subtitle, chrome.tab, styles);

    let mut target_hits = Vec::new();
    if show_targets {
        target_hits = draw_target_switcher_bar(
            frame,
            Rect::new(area.x, area.y + 2, area.width, 1),
            chrome.session_targets,
            chrome.selected_target,
            styles,
        )
        .into_iter()
        .map(|(rect, index)| (rect, chrome.session_targets[index].key()))
        .collect();
    }

    let height = usize::from(body.height);
    let scroll = match chrome.session_row {
        Some(row) if chrome.reveal_session => {
            chrome.scroll.clamp((row + 1).saturating_sub(height), row)
        }
        _ => chrome.scroll,
    };
    let (clamped, surface) = chrome::render_scrollable_lines_selected(
        frame,
        body,
        lines.into(),
        scroll,
        true,
        selection,
        styles,
    );

    let mut hints = vec![("tab", "switch")];
    if has_target_bar {
        hints.extend([("←/→", "agent"), ("a", "total")]);
    }
    if chrome.tab == UsageTab::Overall {
        if let Some(row) = chrome.session_row {
            let action = if (clamped..clamped + height).contains(&row) {
                "open"
            } else {
                "locate"
            };
            hints.extend([("enter", action), ("↑/↓", "select")]);
        }
        hints.extend([
            ("k", "view"),
            ("1-5", "range"),
            ("d", "tasks"),
            ("m", "metric"),
        ]);
    }
    if chrome.can_copy {
        hints.push(("c", "copy"));
    }
    if surface.total_rows > height && chrome.session_row.is_none() {
        hints.push(("↑/↓", "scroll"));
    }
    hints.push(("esc", "back"));
    super::super::draw_bottom_bar(frame, area, &hints, styles);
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
/// whenever delegated subagents exist (`Main`, each subagent, and `All`).
fn draw_target_switcher_bar(
    frame: &mut Frame,
    area: Rect,
    targets: &[UsageSessionTarget],
    selected: usize,
    styles: Styles,
) -> Vec<(Rect, usize)> {
    if area.is_empty() || targets.is_empty() {
        return Vec::new();
    }
    let buf = frame.buffer_mut();
    let active = selected.min(targets.len() - 1);
    let prefix = "Agent  ";
    let prefix_w = crate::wrap::width(prefix);
    let counter = format!("{}/{}", active + 1, targets.len());
    let counter_w = crate::wrap::width(&counter);
    let total_w = usize::from(area.width);
    let labels: Vec<String> = targets
        .iter()
        .map(|target| crate::wrap::truncate(target.chip_label(), 22))
        .collect();
    // Exact step width used by `chrome::render_tabs`: `[label]` or ` label `.
    let step = |idx: usize| crate::wrap::width(&labels[idx]) + 2;
    let show_counter = total_w >= prefix_w + counter_w + 1 + step(active);
    let chips_limit = if show_counter {
        total_w.saturating_sub(prefix_w + counter_w + 1)
    } else {
        total_w.saturating_sub(prefix_w)
    };

    // Contiguous window anchored on `active`.
    let mut start = active;
    let mut end = active + 1;
    let mut used = step(active);
    let fits = |s: usize, e: usize, u: usize| {
        u + usize::from(s > 0) * 2 + usize::from(e < targets.len()) * 2 <= chips_limit
    };
    while end < targets.len() && fits(start, end + 1, used + step(end)) {
        used += step(end);
        end += 1;
    }
    while start > 0 && fits(start - 1, end, used + step(start - 1)) {
        start -= 1;
        used += step(start);
    }

    let mut x = area.x;
    buf.set_string(x, area.y, prefix, styles.dim());
    x = x.saturating_add(prefix_w as u16);
    let max_x = area
        .x
        .saturating_add((prefix_w + chips_limit) as u16)
        .min(area.right());

    if start > 0 && x + 2 <= max_x {
        buf.set_string(x, area.y, "‹ ", styles.meta());
        x = x.saturating_add(2);
    }
    let tabs_max_x = if end < targets.len() {
        max_x.saturating_sub(2)
    } else {
        max_x
    };

    let visible_items: Vec<_> = (start..end).map(|i| (i, labels[i].as_str())).collect();
    let (end_x, hits) =
        chrome::render_tabs(buf, x, area.y, tabs_max_x, &visible_items, active, styles);

    if end < targets.len() && end_x + 2 <= max_x {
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
    let mut left_w = crate::wrap::width(prefix);
    let mut title = "Usage".to_owned();
    if !subtitle.is_empty() && max_left > left_w + 4 {
        let room = max_left.saturating_sub(left_w + 3);
        let clipped = crate::wrap::truncate(subtitle, room);
        if !clipped.is_empty() {
            left_w += 3 + crate::wrap::width(&clipped);
            title.push_str(" · ");
            title.push_str(&clipped);
        }
    }

    let _ = super::super::top_chrome(frame, area, styles, &title);
    let tabs_x = area
        .right()
        .saturating_sub(tabs_w as u16)
        .max(area.x + (left_w + 1) as u16);
    let (_, hits) = chrome::render_tabs(
        frame.buffer_mut(),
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
