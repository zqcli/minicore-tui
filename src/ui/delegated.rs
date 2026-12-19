//! A child Session's settled result as delivered to its parent. The parent
//! model receives Host's `<delegation-result ...>...</delegation-result>` XML
//! notification; people read the outcome and the child's final answer instead
//! of raw envelope tags.

use minicore_host_protocol::Timestamp;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::blocks::{CardFrame, MIN_WIDTH, clock_label, local_zone, plural, row_spans};
use super::rails::chrome_span;
use super::theme::Styles;
use crate::transcript::EXPANDED_ROWS;
use crate::wrap;

use crate::delegated::sender_handle;
pub use crate::delegated::{Summary, copy_text, payload, preview_line, step_subject};

pub(super) fn render_summary(
    parsed: Summary<'_>,
    at: Option<Timestamp>,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let failed = parsed.outcome == "failed";
    if width < MIN_WIDTH {
        return vec![Line::styled(
            wrap::truncate(parsed.outcome, width),
            styles.dim(),
        )];
    }
    let cancelled = matches!(parsed.outcome, "cancelled" | "not executed");
    let completed = parsed.outcome == "completed";
    let (glyph, glyph_style, status_style, rail, surface) = if failed {
        (
            "✗",
            styles.failure(),
            styles.failure(),
            styles.card_failure_rail(),
            styles.card_failure(),
        )
    } else if completed {
        (
            "✓",
            styles.success(),
            styles.success(),
            styles.card_success_rail(),
            styles.card_success(),
        )
    } else {
        (
            if cancelled { "⊘" } else { "○" },
            styles.meta(),
            styles.meta(),
            styles.card_rail(),
            styles.card(),
        )
    };

    let sender = sender_handle(&parsed);
    let preview = preview_line(&parsed);
    let mut right: Vec<Span<'static>> = Vec::new();
    if failed {
        right.push(Span::styled("failed", styles.failure()));
    } else if !completed {
        right.push(Span::styled(
            wrap::sanitize(parsed.outcome).into_owned(),
            styles.meta(),
        ));
    } else if let Some(answer) = parsed.answer {
        let count = answer.lines().count();
        if count > 0 {
            right.push(Span::styled(plural(count as u64, "line"), styles.meta()));
        }
    }
    if let Some(at) = at {
        if !right.is_empty() {
            right.push(Span::styled(" · ", styles.meta()));
        }
        right.push(Span::styled(clock_label(at, local_zone()), styles.meta()));
    }
    let mut left = vec![
        chrome_span(Span::styled(format!("{glyph} "), glyph_style)),
        Span::styled(
            format!("← From {sender}"),
            status_style.add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled("[final]", status_style),
    ];
    if !preview.is_empty() {
        left.push(Span::styled(" · ", styles.meta()));
        left.push(Span::styled(preview, styles.tool_output()));
    }
    let header_row = Line::from(row_spans(left, right, width));
    if !expanded {
        return vec![header_row];
    }

    let mut lines = vec![header_row];
    let Some(frame) = CardFrame::indented(width, rail, surface) else {
        return lines;
    };
    lines.push(frame.spacer());

    let short: String = parsed.session_id.chars().take(6).collect();
    let from_text = match parsed.member {
        Some(member) => {
            let clean = wrap::sanitize(member);
            if clean.contains(&short) {
                clean
            } else {
                format!("{clean} (#{short})").into()
            }
        }
        None => format!("#{short}").into(),
    };
    let mut header_spans = vec![
        Span::styled(
            format!(
                "← From {}",
                wrap::truncate(&from_text, frame.inner.saturating_sub(28))
            ),
            status_style.add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · ", styles.meta()),
        Span::styled("final", status_style),
    ];
    if let Some(at) = at {
        header_spans.push(Span::styled(" · ", styles.meta()));
        header_spans.push(Span::styled(clock_label(at, local_zone()), styles.meta()));
    }
    header_spans.push(Span::styled(" · ", styles.meta()));
    header_spans.push(Span::styled(
        wrap::sanitize(parsed.outcome).into_owned(),
        status_style,
    ));
    lines.push(frame.row(header_spans));

    if let Some(fault) = parsed.fault {
        lines.push(frame.spacer());
        for line in wrap::wrapped(&wrap::sanitize(fault), frame.inner, styles.failure())
            .into_iter()
            .take(8)
        {
            lines.push(frame.row(line.spans));
        }
    }

    if let Some(answer) = parsed.answer {
        lines.push(frame.spacer());
        frame.push_wrapped(
            &mut lines,
            answer,
            styles.tool_output(),
            EXPANDED_ROWS,
            "ctrl+b full task",
            styles.meta(),
        );
    } else if parsed.fault.is_none() {
        lines.push(frame.spacer());
        lines.push(frame.chrome_row(vec![Span::styled("No final answer", styles.dim())]));
    }

    frame.push_inspect_hint(
        &mut lines,
        "Inspect full child session · click or ctrl+b",
        styles.accent(),
    );
    lines.push(frame.spacer());
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: &[Line<'_>]) -> Vec<String> {
        lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_result_renders_as_mirror_tool_row_and_expanded_card() {
        let parsed = Summary {
            member: None,
            session_id: "js4v6g27e0es9cmaksxk",
            outcome: "completed",
            fault: None,
            answer: Some("已新增 docs/API.md。\n\n检查结果：23 项通过。"),
        };
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render_summary(parsed, None, styles, 90, false));
        assert_eq!(
            rows.len(),
            1,
            "folded tool row is one compact line: {rows:?}"
        );
        assert!(rows[0].contains("✓ ← From #js4v6g [final]"), "{rows:?}");
        assert!(rows[0].contains("已新增 docs/API.md。"));
        assert!(!rows[0].contains("<delegation-result"));

        let parsed = Summary {
            member: None,
            session_id: "js4v6g27e0es9cmaksxk",
            outcome: "completed",
            fault: None,
            answer: Some("已新增 docs/API.md。\n\n检查结果：23 项通过。"),
        };
        let expanded = text(&render_summary(parsed, None, styles, 90, true));
        assert!(
            expanded.len() > 4,
            "expanded card shows header + body: {expanded:?}"
        );
        assert!(
            expanded
                .iter()
                .any(|row| row.contains("← From #js4v6g · final · completed")),
            "{expanded:?}"
        );
        assert!(
            expanded
                .iter()
                .any(|row| row.contains("已新增 docs/API.md。"))
        );
        assert!(
            expanded
                .iter()
                .any(|row| row.contains("检查结果：23 项通过。"))
        );
        assert!(expanded.iter().any(|row| row.contains("ctrl+b")));
    }

    #[test]
    fn cancelled_result_uses_meta_tone_not_failure_red() {
        let parsed = Summary {
            member: None,
            session_id: "js4v6g27e0es9cmaksxk",
            outcome: "cancelled",
            fault: None,
            answer: None,
        };
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = render_summary(parsed, None, styles, 72, false);
        assert_eq!(rows.len(), 1);
        assert!(
            rows[0]
                .spans
                .iter()
                .all(|span| span.style.fg != styles.failure().fg)
        );
    }

    #[test]
    fn member_tagged_result_shows_member_handle_in_banner_and_summary() {
        let parsed = Summary {
            member: Some("auth-api"),
            session_id: "js4v6g27e0es9cmaksxk",
            outcome: "completed",
            fault: None,
            answer: Some("ok"),
        };
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render_summary(parsed, None, styles, 80, false));
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("✓ ← From auth-api [final]"), "{:?}", rows);
        assert!(rows[0].contains("ok"), "{:?}", rows);
    }

    #[test]
    fn unknown_outcome_is_displayed_without_a_success_marker() {
        let parsed = Summary {
            member: None,
            session_id: "s999",
            outcome: "other",
            fault: None,
            answer: None,
        };
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render_summary(parsed, None, styles, 80, false));
        assert!(rows[0].contains("○ ← From #s999 [final]"), "{rows:?}");
        assert!(rows[0].contains("other"), "{rows:?}");
    }
}
