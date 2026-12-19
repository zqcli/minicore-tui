//! Full-screen `/usage` workspace (`Session` and `Overall` tabs), sharing the
//! same chrome, rail surfaces, vertical split divider and scrollable body as
//! `/tasks`, `/diff`, `/context` and `/session`.

mod chrome;
mod overall;
mod panes;
mod session;
mod view;

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::app::usage::{UsagePlaceholder, UsageSessionTarget, UsageTargetKey};
use crate::ui::chrome::LaidOutLines;
use crate::ui::theme::Styles;
use crate::usage::{OverallPane, OverallStats, UsageMetric, UsageRange, UsageTab};

pub use chrome::render_lines;
pub(crate) use overall::build_overall_layout;
pub(super) use view::draw;

/// Click hit-test targets for the full-screen `/usage` view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageHitAreas {
    pub back_btn: Rect,
    pub session_tab: Rect,
    pub overall_tab: Rect,
    /// Bind each rectangle to the painted identity, even if Tasks reorder before a click.
    pub(crate) target_hits: Vec<(Rect, UsageTargetKey)>,
}

/// Chrome inputs needed to paint the top bar, rule, and bottom hints for `/usage`.
pub struct UsageChrome<'a> {
    pub tab: UsageTab,
    pub range: UsageRange,
    pub include_delegated: bool,
    pub session_title: Option<&'a str>,
    pub session_targets: &'a [UsageSessionTarget],
    pub selected_target: usize,
    pub scroll: usize,
    pub session_row: Option<usize>,
    pub reveal_session: bool,
    pub can_copy: bool,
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
/// Scroll offset and transient chrome are excluded so those frames reuse
/// both the styled lines and their shared selection text.
#[derive(Clone, Debug, PartialEq)]
struct UsageLayoutKey {
    pub cache_revision: u64,
    pub tab: UsageTab,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub selected_session: usize,
    pub target: UsageTargetKey,
    pub placeholder: Option<UsagePlaceholder>,
    pub context: Option<(crate::usage::ContextUsage, bool)>,
    pub content_w: usize,
    pub styles: Styles,
}

/// Scroll-frame layout cache for `/usage` body lines.
#[derive(Default)]
pub struct UsageLayout {
    key: Option<UsageLayoutKey>,
    body: LaidOutLines,
    pub(crate) painted_scroll: Option<(usize, usize)>,
    pub(crate) can_copy: bool,
    pub(crate) selected_row: Option<usize>,
    #[cfg(test)]
    builds: usize,
}

impl UsageLayout {
    pub(crate) fn session_row(&self, selected: usize) -> Option<usize> {
        self.selected_row.filter(|_| {
            self.key
                .as_ref()
                .is_some_and(|key| key.selected_session == selected)
        })
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.body = LaidOutLines::default();
        self.painted_scroll = None;
        self.selected_row = None;
        self.can_copy = false;
    }

    #[cfg(test)]
    pub fn builds(&self) -> usize {
        self.builds
    }
}

/// One geometry for both layout and painting. Keep the two scrollbar columns
/// available even before the measured row count is known.
fn body_metrics(area: Rect, has_targets: bool) -> Option<(Rect, bool)> {
    if area.width < 12 || area.height < 4 {
        return None;
    }
    let show_targets = has_targets && area.height >= 6;
    let top = if show_targets { 4 } else { 2 };
    let body = Rect::new(area.x, area.y + top, area.width, area.height - top - 1);
    Some((body, show_targets))
}

#[cfg(test)]
#[test]
fn target_strip_always_leaves_at_least_one_body_row() {
    for (height, top, rows, shown) in [(4, 2, 1, false), (5, 2, 2, false), (6, 4, 1, true)] {
        let area = Rect::new(3, 7, 42, height);
        assert_eq!(
            body_metrics(area, true),
            Some((Rect::new(3, 7 + top, 42, rows), shown))
        );
    }
}

/// Visible weeks for a fixed 3-cell square tile stride (`██ `).
pub fn heatmap_weeks_for_width(content_w: usize) -> usize {
    (content_w.saturating_sub(4) / 3).clamp(1, 78)
}

fn push_usage_kpis(
    lines: &mut Vec<Line<'static>>,
    tab: UsageTab,
    tokens: crate::usage::TokenSummary,
    rates: crate::usage::RateSummary,
    notes: (
        Option<minicore_host_core::UsageAmount>,
        Option<minicore_host_core::UsageAmount>,
    ),
    width: usize,
    styles: Styles,
) {
    use crate::usage::{
        format_compact_tokens, format_overall_peak_rpm, format_overall_peak_tpm, format_pct,
        format_session_rpm, format_session_tpm, format_speed, format_ttft, format_usage_total,
        usage_notes,
    };
    let row1 = [
        (
            "TOTAL TOK",
            format_usage_total(tokens.total, tokens.total_coverage),
        ),
        ("INPUT", format_compact_tokens(tokens.input)),
        ("OUTPUT", format_compact_tokens(tokens.generated_output)),
        ("CACHE READ", format_compact_tokens(tokens.cache_read)),
        ("CACHE WRITE", format_compact_tokens(tokens.cache_write)),
    ];
    let [rpm, tpm] = match tab {
        UsageTab::Session => [
            ("RPM (A/P)", format_session_rpm(rates)),
            ("TPM (A/P)", format_session_tpm(rates)),
        ],
        UsageTab::Overall => [
            ("PEAK RPM", format_overall_peak_rpm(rates.peak_rpm)),
            ("PEAK TPM", format_overall_peak_tpm(rates.peak_tpm)),
        ],
    };
    let row2 = [
        rpm,
        tpm,
        ("AVG TTFT", format_ttft(rates.avg_ttft_ms)),
        ("SPEED", format_speed(rates.speed_tok_s)),
        ("CACHE HIT", format_pct(tokens.cache_hit_pct)),
    ];

    push_kpi_card(lines, &row1, &row2, width, styles);
    for note in usage_notes(tokens.total_coverage, notes.0, notes.1) {
        lines.extend(
            crate::wrap::wrap(&note, width)
                .into_iter()
                .map(|row| Line::styled(row, styles.dim())),
        );
    }
    lines.push(Line::default());
}

/// Renders the 2×6 (or 4×3 narrow) KPI matrix on a quiet `card` surface with
/// left `▎` rail, matching minicore-tui's card aesthetic.
fn push_kpi_card(
    lines: &mut Vec<Line<'static>>,
    row1: &[(&str, String); 5],
    row2: &[(&str, String); 5],
    width: usize,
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
        let used = crate::ui::chrome::spans_width(&content_spans);
        let mut spans = Vec::with_capacity(content_spans.len() + 3);
        spans.push(Span::styled("▎ ", rail_style));
        spans.extend(content_spans);
        let tail = width.saturating_sub(2 + used);
        if tail > 0 {
            spans.push(Span::styled(" ".repeat(tail), surface));
        }
        Line::from(spans)
    };

    let (per_row, weights): (usize, &[usize]) = if width < 64 {
        (3, &[1, 1, 1])
    } else {
        // Extra width for TPM (col 1) and SPEED (col 3) prevents crowding at 80 cols.
        (5, &[12, 14, 12, 13, 12])
    };
    let cols = distribute_cols(inner_w, weights);
    for (idx, group) in row1.chunks(per_row).chain(row2.chunks(per_row)).enumerate() {
        if idx > 0 {
            lines.push(pad_row());
        }
        lines.push(wrap_row(kpi_cells(group, &cols, false, surface, styles)));
        lines.push(wrap_row(kpi_cells(group, &cols, true, surface, styles)));
    }
}

fn kpi_cells(
    items: &[(&str, String)],
    cols: &[usize],
    is_value: bool,
    surface: Style,
    styles: Styles,
) -> Vec<Span<'static>> {
    let last = items.len().saturating_sub(1);
    items
        .iter()
        .zip(cols)
        .enumerate()
        .map(|(idx, ((label, value), &w))| {
            let (text, style) = if is_value {
                let style = if value == "—" {
                    surface.patch(styles.dim())
                } else {
                    surface.patch(styles.bold())
                };
                (value.as_str(), style)
            } else {
                (*label, surface.patch(styles.dim()))
            };
            let cell = if idx < last && w > 1 {
                format!("{} ", pad_right_trunc(text, w - 1))
            } else {
                pad_right_trunc(text, w)
            };
            Span::styled(cell, style)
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

pub(super) fn pad_right_trunc(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let clipped = crate::wrap::truncate(text, width);
    let cw = crate::wrap::width(&clipped);
    if cw < width {
        format!("{clipped}{}", " ".repeat(width - cw))
    } else {
        clipped
    }
}
