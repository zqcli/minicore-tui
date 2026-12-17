//! Provider-hosted web search row and live expandable card rendering.

use minicore_host_runtime::model::{WebSearchAction, WebSearchPhase};
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::tool::{one_line, row_spans};
use super::{INSET, MIN_WIDTH, format_duration, padded, plural, text_width};
use crate::transcript::layout::Link;
use crate::transcript::{EXPANDED_ROWS, WebSearchStep};
use crate::ui::rails::{chrome, chrome_span, indent, surface_row};
use crate::ui::theme::Styles;
use crate::wrap;

/// Fixed-width placeholder span patched in place by `animate_live_steps` on live
/// expanded search cards so elapsed time ticks without invalidating layout cache.
pub(in crate::ui) const LIVE_ELAPSED_SLOT: &str = " · 0.0s   ";

pub(in crate::ui) fn web_search(
    step: &WebSearchStep,
    styles: Styles,
    width: usize,
    expanded: bool,
    links: &mut Vec<Link>,
) -> Vec<Line<'static>> {
    let header = search_header_row(step, styles, width);
    if !expanded {
        return vec![header];
    }
    let mut lines = vec![header];
    let card_width = width.saturating_sub(INSET);
    if card_width < MIN_WIDTH {
        return lines;
    }
    let (rail, surface) = match step.phase {
        WebSearchPhase::Failed => (styles.card_failure_rail(), styles.card_failure()),
        WebSearchPhase::Completed => (styles.card_success_rail(), styles.card_success()),
        WebSearchPhase::InProgress | WebSearchPhase::Searching | WebSearchPhase::Incomplete => {
            (styles.card_rail(), styles.card())
        }
    };
    let row =
        |spans: Vec<Span<'static>>| indent(surface_row(rail, surface, spans, card_width), INSET);
    let spacer = || chrome(row(Vec::new()));
    let inner = text_width(card_width);
    let mut url_rows = |lines: &mut Vec<Line<'static>>, url: &str, labels: Vec<String>| {
        let href = crate::ui::markdown::is_web_link(url).then(|| std::sync::Arc::<str>::from(url));
        for label in labels {
            if let Some(href) = &href {
                let left = INSET + INSET;
                links.push(Link {
                    row: lines.len(),
                    columns: left..left + wrap::width(&label),
                    href: href.clone(),
                });
            }
            lines.push(row(padded(vec![Span::styled(label, styles.tool_output())])));
        }
    };
    lines.push(spacer());

    let (glyph, glyph_style) = search_glyph(step.phase, styles);
    let mut status_spans = vec![
        Span::styled(format!("{:<10} ", "Status"), styles.meta()),
        chrome_span(Span::styled(format!("{glyph} "), glyph_style)),
        Span::styled(
            phase_label(step.phase),
            if step.phase == WebSearchPhase::Failed {
                styles.failure()
            } else {
                styles.tool_output()
            },
        ),
    ];
    if step.is_live() {
        status_spans.push(chrome_span(Span::styled(LIVE_ELAPSED_SLOT, styles.meta())));
    } else if let Some(duration) = step.duration.filter(|d| d.as_millis() >= 50) {
        status_spans.push(Span::styled(
            format!(" · {}", format_duration(duration)),
            styles.meta(),
        ));
    }
    lines.push(row(padded(status_spans)));

    if !step.phases.is_empty() {
        let trail = phase_trail(step, styles);
        let prefix = Span::styled(format!("{:<10} ", "Progress"), styles.meta());
        let mut progress_spans = vec![prefix];
        progress_spans.extend(trail);
        lines.push(chrome(row(padded(progress_spans))));
    }

    match step.action.as_ref() {
        None => {
            let note = match step.phase {
                WebSearchPhase::InProgress => {
                    Some(("Waiting for provider to start web search…", styles.meta()))
                }
                WebSearchPhase::Searching => {
                    Some(("Waiting for provider search results…", styles.meta()))
                }
                WebSearchPhase::Failed => {
                    Some(("Provider reported web search failed", styles.failure()))
                }
                WebSearchPhase::Incomplete => {
                    Some(("Provider returned an incomplete web search", styles.meta()))
                }
                WebSearchPhase::Completed => None,
            };
            if let Some((text, style)) = note {
                lines.push(spacer());
                for line in wrap::wrap_line(text, inner) {
                    lines.push(chrome(row(padded(vec![Span::styled(line, style)]))));
                }
            }
        }
        Some(WebSearchAction::Search { .. }) => {
            let queries = step.queries();
            if !queries.is_empty() {
                lines.push(spacer());
                lines.push(chrome(row(padded(vec![Span::styled(
                    if queries.len() == 1 {
                        "Query"
                    } else {
                        "Queries"
                    },
                    styles.meta(),
                )]))));
                for query in queries.iter().take(EXPANDED_ROWS) {
                    for line in wrap::wrap_line(&wrap::sanitize(query), inner) {
                        lines.push(row(padded(vec![Span::styled(line, styles.tool_output())])));
                    }
                }
                if queries.len() > EXPANDED_ROWS {
                    lines.push(chrome(row(padded(vec![Span::styled(
                        format!(
                            "… {} more queries · /export for full list",
                            queries.len() - EXPANDED_ROWS
                        ),
                        styles.meta(),
                    )]))));
                }
            }
            let sources = step.sources();
            if !sources.is_empty() {
                lines.push(spacer());
                lines.push(chrome(row(padded(vec![Span::styled(
                    format!("Sources ({})", sources.len()),
                    styles.meta(),
                )]))));
                for source in sources.iter().take(EXPANDED_ROWS) {
                    let url = wrap::truncate(&wrap::sanitize(source.url()), inner);
                    url_rows(&mut lines, source.url(), vec![url]);
                }
                if sources.len() > EXPANDED_ROWS {
                    lines.push(chrome(row(padded(vec![Span::styled(
                        format!(
                            "… {} more sources · /export for full list",
                            sources.len() - EXPANDED_ROWS
                        ),
                        styles.meta(),
                    )]))));
                }
            }
        }
        Some(WebSearchAction::OpenPage { url }) => {
            if let Some(url) = url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
                lines.push(spacer());
                lines.push(chrome(row(padded(vec![Span::styled(
                    "URL",
                    styles.meta(),
                )]))));
                url_rows(
                    &mut lines,
                    url,
                    wrap::wrap_line(&wrap::sanitize(url), inner),
                );
            }
        }
        Some(WebSearchAction::FindInPage { pattern, url }) => {
            lines.push(spacer());
            lines.push(chrome(row(padded(vec![Span::styled(
                "Pattern",
                styles.meta(),
            )]))));
            for line in wrap::wrap_line(&wrap::sanitize(pattern), inner) {
                lines.push(row(padded(vec![Span::styled(line, styles.tool_output())])));
            }
            if let Some(url) = url.as_deref().map(str::trim).filter(|u| !u.is_empty()) {
                lines.push(spacer());
                lines.push(chrome(row(padded(vec![Span::styled(
                    "URL",
                    styles.meta(),
                )]))));
                url_rows(
                    &mut lines,
                    url,
                    wrap::wrap_line(&wrap::sanitize(url), inner),
                );
            }
        }
    }

    lines.push(spacer());
    lines
}

fn search_header_row(step: &WebSearchStep, styles: Styles, width: usize) -> Line<'static> {
    let (glyph, glyph_style) = search_glyph(step.phase, styles);
    let subject = one_line(&step.header_subject());
    let right = search_meta(step, styles);
    let left = vec![
        chrome_span(Span::styled(format!("{glyph} "), glyph_style)),
        Span::styled(format!("{:<6}", "search"), styles.tool_title()),
        Span::raw(" "),
        Span::styled(subject, styles.tool_output()),
    ];
    Line::from(row_spans(left, right, width))
}

fn search_glyph(phase: WebSearchPhase, styles: Styles) -> (&'static str, Style) {
    match phase {
        WebSearchPhase::InProgress | WebSearchPhase::Searching => ("●", styles.accent()),
        WebSearchPhase::Completed => ("✓", styles.success()),
        WebSearchPhase::Failed => ("✗", styles.failure()),
        WebSearchPhase::Incomplete => ("⊘", styles.meta()),
    }
}

fn phase_label(phase: WebSearchPhase) -> &'static str {
    match phase {
        WebSearchPhase::InProgress => "starting",
        WebSearchPhase::Searching => "searching",
        WebSearchPhase::Completed => "completed",
        WebSearchPhase::Failed => "failed",
        WebSearchPhase::Incomplete => "incomplete",
    }
}

fn search_meta(step: &WebSearchStep, styles: Styles) -> Vec<Span<'static>> {
    let mut items: Vec<Vec<Span<'static>>> = Vec::new();
    match step.phase {
        WebSearchPhase::InProgress => {
            items.push(vec![Span::styled("starting", styles.meta())]);
        }
        WebSearchPhase::Searching => {
            items.push(vec![Span::styled("searching", styles.meta())]);
        }
        WebSearchPhase::Completed => {
            let sources = step.sources().len();
            if sources > 0 {
                items.push(vec![Span::styled(
                    plural(sources as u64, "source"),
                    styles.meta(),
                )]);
            }
            if let Some(duration) = step.duration.filter(|d| d.as_millis() >= 50) {
                items.push(vec![Span::styled(format_duration(duration), styles.meta())]);
            }
        }
        WebSearchPhase::Failed => {
            items.push(vec![Span::styled("failed", styles.failure())]);
            if let Some(duration) = step.duration.filter(|d| d.as_millis() >= 50) {
                items.push(vec![Span::styled(format_duration(duration), styles.meta())]);
            }
        }
        WebSearchPhase::Incomplete => {
            items.push(vec![Span::styled("incomplete", styles.meta())]);
            if let Some(duration) = step.duration.filter(|d| d.as_millis() >= 50) {
                items.push(vec![Span::styled(format_duration(duration), styles.meta())]);
            }
        }
    }
    let mut spans = Vec::new();
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" · ", styles.meta()));
        }
        spans.extend(item);
    }
    spans
}

fn phase_trail(step: &WebSearchStep, styles: Styles) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let last = step.phases.len().saturating_sub(1);
    for (index, entry) in step.phases.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" → ", styles.faint()));
        }
        let is_current_live = index == last && !entry.phase.is_terminal();
        let (glyph, style) = if is_current_live {
            ("●", styles.accent())
        } else {
            match entry.phase {
                WebSearchPhase::Failed => ("✗", styles.failure()),
                WebSearchPhase::Incomplete => ("⊘", styles.meta()),
                _ => ("✓", styles.success()),
            }
        };
        spans.push(Span::styled(format!("{glyph} "), style));
        let mut text = entry.phase.as_str().to_owned();
        if is_current_live {
            text.push('…');
        } else if let Some(elapsed) = entry.elapsed.filter(|d| d.as_millis() >= 50) {
            text.push_str(&format!(" ({})", format_duration(elapsed)));
        }
        spans.push(Span::styled(text, styles.meta()));
    }
    spans
}
