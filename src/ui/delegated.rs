//! A child Session's settled result as delivered to its parent. The parent
//! model receives Host's `<delegation-result ...>...</delegation-result>` XML
//! notification; people read the outcome and the child's final answer instead
//! of raw envelope tags.

use std::borrow::Cow;

use minicore_host_protocol::Timestamp;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::blocks::{
    INSET, MIN_WIDTH, clock_label, local_zone, padded, plural, row_spans, text_width,
};
use super::markdown;
use super::rails::{chrome, chrome_span, indent, surface_row};
use super::theme::Styles;
use crate::transcript::EXPANDED_ROWS;
use crate::wrap;

const XML_OPEN_PREFIX: &str = "<delegation-result ";
const XML_CLOSE_TAG: &str = "</delegation-result>";

/// What a result notification says, borrowed from Host's XML payload.
pub struct Summary<'a> {
    pub member: Option<&'a str>,
    pub session_id: &'a str,
    pub outcome: &'a str,
    pub fault: Option<&'a str>,
    /// The final answer, or a partial response marked as such.
    pub answer: Option<&'a str>,
}

/// Parses Host's `<delegation-result ...>...</delegation-result>` XML envelope.
pub fn summary(text: &str) -> Option<Summary<'_>> {
    let trimmed = text.trim_end();
    let without_close = trimmed.strip_suffix(XML_CLOSE_TAG)?;
    let (first_line, rest_raw) = match without_close.split_once('\n') {
        Some((first, rest)) => (first.strip_suffix('\r').unwrap_or(first), rest),
        None => (
            without_close.strip_suffix('\r').unwrap_or(without_close),
            "",
        ),
    };
    let mut cursor = first_line
        .strip_prefix(XML_OPEN_PREFIX)?
        .strip_suffix('>')?
        .trim();
    let mut member = None;
    let mut outcome = None;
    let mut session_id = None;
    while !cursor.is_empty() {
        let (key, after_eq) = cursor.split_once("=\"")?;
        let (val, rest) = after_eq.split_once('"')?;
        let val = val.trim();
        if !val.is_empty() {
            match key.trim() {
                "member" => member = Some(val),
                "outcome" => outcome = Some(val),
                "status" if val == "not_executed" => outcome = Some("not executed"),
                "status" => outcome = Some(val),
                "session" => session_id = Some(val),
                _ => {}
            }
        }
        cursor = rest.trim_start();
    }
    let session_id = session_id?;
    let outcome = outcome?;
    let inner = rest_raw
        .strip_suffix("\r\n")
        .or_else(|| rest_raw.strip_suffix('\n'))
        .unwrap_or(rest_raw);
    let (fault, answer) = parse_meta_and_body(inner);
    Some(Summary {
        member,
        session_id,
        outcome,
        fault,
        answer,
    })
}

fn parse_meta_and_body(after_header: &str) -> (Option<&str>, Option<&str>) {
    let mut fault = None;
    let mut cursor = after_header;
    let mut body = None;
    while !cursor.is_empty() {
        let (line, rest) = match cursor.split_once('\n') {
            Some((line, rest)) => (line.strip_suffix('\r').unwrap_or(line), rest),
            None => (cursor.strip_suffix('\r').unwrap_or(cursor), ""),
        };
        if line.is_empty() {
            body = Some(rest);
            break;
        }
        if let Some(msg) = line.strip_prefix("fault: ") {
            let trimmed = msg.trim();
            if !trimmed.is_empty() {
                fault = Some(trimmed);
            }
            cursor = rest;
        } else {
            body = Some(cursor);
            break;
        }
    }
    (fault, body.filter(|text| !text.trim().is_empty()))
}

/// Whether an Agent-sourced input is a delegation result notification.
pub fn is_result(text: &str) -> bool {
    summary(text).is_some()
}

/// First readable single line from a child's final answer or fault, for compact
/// tool-row headers and live `Working` step previews.
pub fn preview_line(summary: &Summary<'_>) -> String {
    let source = summary.answer.or(summary.fault).unwrap_or("");
    let raw = source
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    wrap::sanitize(raw)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Compact communication label mirroring `→ To <member> [steer] · …`:
/// `← From <member> [final] · <preview>`.
pub fn step_subject(summary: &Summary<'_>) -> String {
    let sender = sender_handle(summary);
    let preview = preview_line(summary);
    if preview.is_empty() {
        format!("← From {sender} [final]")
    } else {
        format!("← From {sender} [final] · {preview}")
    }
}

fn sender_handle<'a>(summary: &Summary<'a>) -> Cow<'a, str> {
    if let Some(member) = summary.member {
        wrap::sanitize(member)
    } else {
        let short: String = summary.session_id.chars().take(6).collect();
        format!("#{short}").into()
    }
}

/// Renders a child Session's final feedback as a top-level incoming
/// communication row (`✓ ← From <member> [final] · <preview>`) mirroring
/// outgoing `→ To <member>` sends and expanding in place to a symmetric card.
pub fn render(
    text: &str,
    at: Option<Timestamp>,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Option<Vec<Line<'static>>> {
    let parsed = summary(text)?;
    let failed = parsed.outcome == "failed" || parsed.fault.is_some();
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
        return Some(vec![header_row]);
    }

    let mut lines = vec![header_row];
    let card_width = width.saturating_sub(INSET);
    if card_width < MIN_WIDTH {
        return Some(lines);
    }
    let row =
        |spans: Vec<Span<'static>>| indent(surface_row(rail, surface, spans, card_width), INSET);
    let spacer = || chrome(row(Vec::new()));
    let inner = text_width(card_width);
    lines.push(spacer());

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
                wrap::truncate(&from_text, inner.saturating_sub(28))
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
    lines.push(row(padded(header_spans)));

    if let Some(fault) = parsed.fault {
        lines.push(spacer());
        for line in wrap::wrapped(&wrap::sanitize(fault), inner, styles.failure())
            .into_iter()
            .take(8)
        {
            lines.push(row(padded(line.spans)));
        }
    }

    if let Some(answer) = parsed.answer {
        lines.push(spacer());
        let wrapped = wrap::wrapped(&wrap::sanitize(answer), inner, styles.tool_output());
        let clipped = wrapped.len().saturating_sub(EXPANDED_ROWS);
        for line in wrapped.into_iter().take(EXPANDED_ROWS) {
            lines.push(row(padded(line.spans)));
        }
        if clipped > 0 {
            lines.push(chrome(row(padded(vec![Span::styled(
                format!("… {clipped} more lines · ctrl+b full task"),
                styles.meta(),
            )]))));
        }
    } else if parsed.fault.is_none() {
        lines.push(spacer());
        lines.push(chrome(row(padded(vec![Span::styled(
            "No final answer",
            styles.dim(),
        )]))));
    }

    lines.push(spacer());
    lines.push(chrome(row(padded(vec![Span::styled(
        wrap::truncate("Inspect full child session · click or ctrl+b", inner),
        styles.accent(),
    )]))));
    lines.push(spacer());
    Some(lines)
}

/// Full scrollable detail lines for a standalone delegated result shown inside
/// the `Ctrl+B` Async Tasks Inspector when its origin dispatch call is unloaded.
pub fn detail_lines(summary: &Summary<'_>, styles: Styles, width: usize) -> Vec<Line<'static>> {
    let width = width.max(12);
    let (glyph, tone) = match summary.outcome {
        "completed" => ("✓", styles.success()),
        "failed" => ("✗", styles.failure()),
        "cancelled" => ("⊘", styles.meta()),
        _ => ("○", styles.meta()),
    };
    let short: String = summary.session_id.chars().take(6).collect();
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("{glyph} "), tone),
            Span::styled("agent", styles.tool_title()),
            Span::styled(format!(" · Session {short} · "), styles.meta()),
            Span::styled(wrap::sanitize(summary.outcome).into_owned(), tone),
        ]),
        Line::styled(
            "Origin dispatch is in earlier unloaded history · showing delivered result",
            styles.meta(),
        ),
        Line::raw(""),
        Line::styled("Result", styles.heading()),
    ];
    if let Some(fault) = summary.fault {
        lines.extend(wrap::wrapped(
            &wrap::sanitize(fault),
            width,
            styles.failure(),
        ));
    }
    match summary.answer {
        Some(answer) => lines.extend(markdown::render(answer, width, &styles, styles.text())),
        None if summary.fault.is_none() => {
            lines.push(Line::styled("No final answer", styles.dim()));
        }
        None => {}
    }
    lines
}

/// Plain text copied by `Ctrl+Y` for a standalone delegated result.
pub fn copy_text(summary: &Summary<'_>) -> String {
    match (summary.fault, summary.answer) {
        (Some(fault), Some(answer)) => format!("{fault}\n\n{answer}"),
        (Some(text), None) | (None, Some(text)) => text.to_owned(),
        (None, None) => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE: &str = "<delegation-result outcome=\"completed\" session=\"js4v6g27e0es9cmaksxk\">\n已新增 docs/API.md。\n\n检查结果：23 项通过。\n</delegation-result>";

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
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render(NOTICE, None, styles, 90, false).unwrap());
        assert_eq!(
            rows.len(),
            1,
            "folded tool row is one compact line: {rows:?}"
        );
        assert!(rows[0].contains("✓ ← From #js4v6g [final]"), "{rows:?}");
        assert!(rows[0].contains("已新增 docs/API.md。"));
        assert!(!rows[0].contains("<delegation-result"));

        let expanded = text(&render(NOTICE, None, styles, 90, true).unwrap());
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

        let parsed = summary(NOTICE).unwrap();
        let detail = text(&detail_lines(&parsed, styles, 60));
        assert!(
            detail
                .iter()
                .any(|row| row.contains("已新增 docs/API.md。"))
        );
        assert!(
            detail
                .iter()
                .any(|row| row.contains("检查结果：23 项通过。"))
        );
        assert!(
            !detail
                .iter()
                .any(|row| row.contains("<delegation-result")
                    || row.contains("</delegation-result>"))
        );
        assert!(is_result(NOTICE));
        assert!(!is_result("please review src/http.js"));
    }

    #[test]
    fn cancelled_result_uses_meta_tone_not_failure_red() {
        let cancelled = "<delegation-result outcome=\"cancelled\" session=\"js4v6g27e0es9cmaksxk\">\n</delegation-result>";
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = render(cancelled, None, styles, 72, false).unwrap();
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
        let tagged = "<delegation-result member=\"auth-api\" outcome=\"completed\" session=\"js4v6g27e0es9cmaksxk\">\nok\n</delegation-result>";
        let parsed = summary(tagged).unwrap();
        assert_eq!(parsed.member, Some("auth-api"));
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render(tagged, None, styles, 80, false).unwrap());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("✓ ← From auth-api [final]"), "{:?}", rows);
        assert!(rows[0].contains("ok"), "{:?}", rows);
    }

    #[test]
    fn non_xml_text_and_removed_legacy_formats_are_not_parsed() {
        for raw in [
            "please review src/http.js",
            r#"{"source":{"agent_id":"a","session_id":"s1"},"status":"ended","results":[{"outcome":"completed","output":["ok"]}]}"#,
            "[delegation result] member=auth-api outcome=completed session=js4v6g27e0es9cmaksxk\n\nok",
        ] {
            assert!(!is_result(raw), "unexpected parse for {raw:?}");
            assert!(summary(raw).is_none(), "unexpected summary for {raw:?}");
        }
    }

    #[test]
    fn xml_delegation_result_parses_completed_failed_and_not_executed() {
        let completed = "<delegation-result member=\"auth-api\" outcome=\"completed\" session=\"js4v6g27e0es9cmaksxk\">\n已新增 docs/API.md。\n\n检查结果：23 项通过。\n</delegation-result>";
        assert!(is_result(completed));
        let parsed = summary(completed).unwrap();
        assert_eq!(parsed.member, Some("auth-api"));
        assert_eq!(parsed.session_id, "js4v6g27e0es9cmaksxk");
        assert_eq!(parsed.outcome, "completed");
        assert!(parsed.fault.is_none());
        assert_eq!(
            parsed.answer,
            Some("已新增 docs/API.md。\n\n检查结果：23 项通过。")
        );
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render(completed, None, styles, 80, false).unwrap());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("✓ ← From auth-api [final]"), "{:?}", rows);
        assert!(rows[0].contains("已新增 docs/API.md。"), "{:?}", rows);

        let failed = "<delegation-result outcome=\"failed\" session=\"s123456\">\nfault: upstream timeout\n\npartial info\n</delegation-result>";
        let parsed = summary(failed).unwrap();
        assert!(parsed.member.is_none());
        assert_eq!(parsed.session_id, "s123456");
        assert_eq!(parsed.outcome, "failed");
        assert_eq!(parsed.fault, Some("upstream timeout"));
        assert_eq!(parsed.answer, Some("partial info"));

        let not_executed = "<delegation-result member=\"worker-2\" status=\"not_executed\" session=\"s999\">\n</delegation-result>";
        let parsed = summary(not_executed).unwrap();
        assert_eq!(parsed.member, Some("worker-2"));
        assert_eq!(parsed.session_id, "s999");
        assert_eq!(parsed.outcome, "not executed");
        assert!(parsed.fault.is_none());
        assert!(parsed.answer.is_none());

        for incomplete in [
            "<delegation-result missing=\"fields\">\n</delegation-result>",
            "<delegation-result session=\"s999\" outcome=\"   \">\n</delegation-result>",
            "<delegation-result outcome=\"completed\">\n</delegation-result>",
        ] {
            assert!(
                !is_result(incomplete),
                "unexpected parse for {incomplete:?}"
            );
        }
    }

    #[test]
    fn legacy_crlf_summary_borrows_trimmed_fields_and_preserves_body() {
        let payload = String::from(concat!(
            "<delegation-result member=\" worker \" session=\" s123 \" ",
            "outcome=\"completed\" status=\" failed \" extra=\"ignored\" >\r\n",
            "fault: obsolete\r\nfault:  exact problem \r\nfault:  \r\n\r\n",
            "  partial\r\n\r\n(partial response)\r\n</delegation-result> \r\n",
        ));
        let parsed = summary(&payload).unwrap();
        let body = "  partial\r\n\r\n(partial response)";
        for (actual, expected) in [
            (parsed.member.unwrap(), "worker"),
            (parsed.session_id, "s123"),
            (parsed.outcome, "failed"),
            (parsed.fault.unwrap(), "exact problem"),
            (parsed.answer.unwrap(), body),
        ] {
            let start = payload.find(expected).unwrap();
            assert!(std::ptr::eq(
                actual,
                &payload[start..start + expected.len()]
            ));
        }
        assert_eq!(copy_text(&parsed), format!("exact problem\n\n{body}"));
    }

    #[test]
    fn unknown_outcome_is_displayed_without_a_success_marker() {
        let notice = "<delegation-result session=\"s999\" status=\"other\">\n</delegation-result>";
        let parsed = summary(notice).unwrap();
        assert_eq!(parsed.outcome, "other");
        assert!(parsed.member.is_none());
        assert!(parsed.fault.is_none());
        assert!(parsed.answer.is_none());
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render(notice, None, styles, 80, false).unwrap());
        assert!(rows[0].contains("○ ← From #s999 [final]"), "{rows:?}");
        assert!(rows[0].contains("other"), "{rows:?}");
    }
}
