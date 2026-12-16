//! Full-screen `/usage` workspace (`Session` and `Overall` tabs), sharing the
//! same chrome, rail surfaces, vertical split divider and scrollable body as
//! `/tasks`, `/diff`, `/context` and `/session`.

mod chrome;
mod overall;
mod panes;
mod session;

use std::sync::Arc;

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::ui::chrome::ScrollLines;
use crate::ui::theme::Styles;
use crate::usage::{OverallPane, OverallStats, UsageMetric, UsageRange, UsageTab};

pub use chrome::render_lines;
pub(crate) use overall::build_overall_layout;
pub use overall::{append_quota_section, build_overall_lines};
pub use session::{build_session_lines, build_session_lines_scoped};

/// Click hit-test targets for the full-screen `/usage` view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageHitAreas {
    pub back_btn: Rect,
    pub session_tab: Rect,
    pub overall_tab: Rect,
    /// Clickable `(rect, target_index)` chips in the Session subagent switcher bar.
    pub target_hits: Vec<(Rect, usize)>,
}

/// Chrome inputs needed to paint the top bar, rule, and bottom hints for `/usage`.
pub struct UsageChrome<'a> {
    pub tab: UsageTab,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub session_title: Option<&'a str>,
    pub session_targets: &'a [String],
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
    pub quota: Option<&'a minicore_host_core::UsageQuotaResult>,
    pub quota_loading: bool,
    pub quota_error: Option<&'a str>,
}

/// Cache key for laid-out `/usage` body lines.
///
/// Scroll offset and transient chrome are excluded so those frames reuse
/// both the styled lines and their shared selection text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageLayoutKey {
    pub cache_revision: u64,
    pub tab: UsageTab,
    pub metric: UsageMetric,
    pub range: UsageRange,
    pub pane: OverallPane,
    pub include_delegated: bool,
    pub selected_session: usize,
    pub selected_target: usize,
    pub targets_count: usize,
    pub has_session: bool,
    pub data_fingerprint: u64,
    pub content_w: usize,
    pub compact_v: bool,
    pub styles: Styles,
}

/// Scroll-frame layout cache for `/usage` body lines.
#[derive(Default)]
pub struct UsageLayout {
    key: Option<UsageLayoutKey>,
    lines: Vec<Line<'static>>,
    copy_text: Arc<[String]>,
    clamped_selected: usize,
    pub(crate) can_copy: bool,
    pub(crate) selected_row: Option<usize>,
    #[cfg(test)]
    builds: usize,
}

impl UsageLayout {
    pub(crate) fn session_row(&self, selected: usize) -> Option<usize> {
        self.selected_row
            .filter(|_| self.clamped_selected == selected)
    }

    pub fn matches(&self, key: &UsageLayoutKey) -> bool {
        self.key.as_ref() == Some(key)
    }

    pub fn store(
        &mut self,
        key: UsageLayoutKey,
        lines: Vec<Line<'static>>,
        clamped_selected: usize,
    ) {
        self.copy_text = lines.iter().map(ToString::to_string).collect();
        self.lines = lines;
        self.clamped_selected = clamped_selected;
        self.key = Some(key);
        #[cfg(test)]
        {
            self.builds += 1;
        }
    }

    pub fn lines_and_selected(&self) -> (ScrollLines<'_>, usize) {
        (
            ScrollLines {
                styled: &self.lines,
                copy_text: Some(&self.copy_text),
            },
            self.clamped_selected,
        )
    }

    pub fn clear(&mut self) {
        self.key = None;
        self.lines.clear();
        self.copy_text = Arc::default();
        self.clamped_selected = 0;
        self.selected_row = None;
        self.can_copy = false;
    }

    #[cfg(test)]
    pub fn builds(&self) -> usize {
        self.builds
    }
}

/// Returns `(content_w, compact_v)` for the scrollable body of `/usage`, or
/// `None` when the viewport is too small to show any body rows.
pub fn body_metrics(
    area: Rect,
    tab: UsageTab,
    has_target_bar: bool,
    has_quota: bool,
) -> Option<(usize, bool)> {
    if area.width < 12 || area.height < 4 {
        return None;
    }
    let chrome_rows = 3 + if tab == UsageTab::Session && has_target_bar {
        2
    } else {
        0
    };
    let body_h = area.height.saturating_sub(chrome_rows);
    if body_h == 0 {
        return None;
    }
    // External profiles add an unbounded number of rows. Reserve the same two
    // columns as the scrollable surface, including while the query is pending.
    let min_no_scroll_h = match tab {
        UsageTab::Session => 24,
        UsageTab::Overall => 25,
    };
    let reserve = if area.width < 68 || body_h < min_no_scroll_h || has_quota {
        2
    } else {
        0
    };
    let width = usize::from(area.width.saturating_sub(reserve)).max(20);
    Some((width, body_h <= 26))
}

/// Use the same measured width as the rest of the Overall body.
pub fn heatmap_weeks_for_width(content_w: usize) -> usize {
    if content_w >= 58 {
        // 3 cells per week (`██ `): true 1:1 square tiles spanning the full width.
        (content_w.saturating_sub(4) / 3).clamp(16, 78)
    } else {
        // 2 cells per week (`■ `) on very narrow terminals.
        (content_w.saturating_sub(4) / 2).clamp(8, 24)
    }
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
    let stacked_kpi = width < 64;
    let compact_kpi = !stacked_kpi && width < 76;
    let row1 = [
        (
            "TOTAL TOK",
            format_usage_total(tokens.total, tokens.total_coverage),
        ),
        ("INPUT", format_compact_tokens(tokens.input)),
        ("OUTPUT", format_compact_tokens(tokens.generated_output)),
        (
            if compact_kpi {
                "CACHE RD"
            } else {
                "CACHE READ"
            },
            format_compact_tokens(tokens.cache_read),
        ),
        (
            if compact_kpi {
                "CACHE WR"
            } else {
                "CACHE WRITE"
            },
            format_compact_tokens(tokens.cache_write),
        ),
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

    push_kpi_card(lines, &row1, &row2, width, stacked_kpi, styles);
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
        for (idx, group) in [&row1[0..3], &row1[3..5], &row2[0..3], &row2[3..5]]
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
        // Extra width for TPM (col 1) and SPEED (col 3) prevents crowding at 80 cols.
        let cols = distribute_cols(inner_w, &[12, 14, 12, 13, 12]);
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
