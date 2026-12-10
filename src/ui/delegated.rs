//! A child Session's settled result as delivered to its parent. The parent
//! model receives Host's compact `[delegation result]` notification (or legacy
//! JSON from older persisted histories); people read the outcome and the
//! child's final answer instead of message and Turn identifiers.

use minicore_host_protocol::Timestamp;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use serde::Deserialize;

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
const COMPACT_PREFIX: &str = "[delegation result] ";

#[derive(Deserialize)]
struct LegacyNotification {
    #[serde(default)]
    member: Option<String>,
    source: Child,
    #[serde(default)]
    task_message_id: Option<String>,
    status: String,
    #[serde(default)]
    results: Vec<Outcome>,
}

#[derive(Deserialize)]
struct Child {
    session_id: String,
}

#[derive(Deserialize)]
struct Outcome {
    #[serde(default)]
    outcome: Option<String>,
    #[serde(default)]
    output: Option<Vec<String>>,
    #[serde(default)]
    fault: Option<Fault>,
    #[serde(default)]
    partials: Vec<Partial>,
}

#[derive(Deserialize)]
struct Fault {
    message: String,
}

#[derive(Deserialize)]
struct Partial {
    #[serde(default)]
    text: Vec<String>,
}

fn parse_legacy(text: &str) -> Option<LegacyNotification> {
    text.starts_with('{')
        .then(|| serde_json::from_str(text).ok())
        .flatten()
}

/// Parses Host's `<delegation-result ...>...</delegation-result>` XML envelope.
fn parse_xml(text: &str) -> Option<Summary> {
    let trimmed = text.trim_end();
    let without_close = trimmed.strip_suffix(XML_CLOSE_TAG)?;
    let (first_line, rest_raw) = match without_close.split_once('\n') {
        Some((first, rest)) => (first.strip_suffix('\r').unwrap_or(first), rest),
        None => (
            without_close.strip_suffix('\r').unwrap_or(without_close),
            "",
        ),
    };
    let attrs_str = first_line
        .strip_prefix(XML_OPEN_PREFIX)?
        .strip_suffix('>')?
        .trim();
    let mut member: Option<String> = None;
    let mut outcome: Option<String> = None;
    let mut session_id: Option<String> = None;
    let mut cursor = attrs_str;
    while !cursor.is_empty() {
        cursor = cursor.trim_start();
        if cursor.is_empty() {
            break;
        }
        let (key, after_eq) = cursor.split_once("=\"")?;
        let (val, rest) = after_eq.split_once('"')?;
        match key.trim() {
            "member" if !val.trim().is_empty() => member = Some(val.trim().to_owned()),
            "outcome" if !val.trim().is_empty() => outcome = Some(val.trim().to_owned()),
            "status" if !val.trim().is_empty() => {
                let label = match val.trim() {
                    "not_executed" => "not executed",
                    other => other,
                };
                outcome = Some(label.to_owned());
            }
            "session" if !val.trim().is_empty() => session_id = Some(val.trim().to_owned()),
            _ => {}
        }
        cursor = rest;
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
        task_message_id: None,
        outcome,
        fault,
        answer,
    })
}

fn parse_meta_and_body(after_header: &str) -> (Option<String>, Option<String>) {
    let mut fault: Option<String> = None;
    let mut cursor = after_header;
    let mut body: Option<&str> = None;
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
                fault = Some(trimmed.to_owned());
            }
            cursor = rest;
        } else if let Some(msg) = line.strip_prefix("persistence_fault: ") {
            let trimmed = msg.trim();
            if fault.is_none() && !trimmed.is_empty() {
                fault = Some(trimmed.to_owned());
            }
            cursor = rest;
        } else if line.starts_with("discarded_inputs:") {
            cursor = rest;
        } else {
            body = Some(cursor);
            break;
        }
    }
    let answer = body
        .filter(|text| !text.trim().is_empty())
        .map(ToOwned::to_owned);
    (fault, answer)
}

/// Parses Host's legacy compact `[delegation result]` notification format for
/// read-only compatibility with older persisted histories.
fn parse_compact(text: &str) -> Option<Summary> {
    let first_line = text.lines().next()?;
    let rest = first_line.strip_prefix(COMPACT_PREFIX)?.trim();
    let (before_session, session_raw) =
        if let Some((before, session)) = rest.rsplit_once(" session=") {
            (before.trim(), session.trim())
        } else {
            ("", rest.strip_prefix("session=")?.trim())
        };
    if session_raw.is_empty() {
        return None;
    }
    let (before_status, outcome) =
        if let Some((before, out)) = before_session.rsplit_once(" outcome=") {
            (before.trim(), out.trim().to_owned())
        } else if let Some(out) = before_session.strip_prefix("outcome=") {
            ("", out.trim().to_owned())
        } else if let Some((before, status)) = before_session.rsplit_once(" status=") {
            let label = match status.trim() {
                "not_executed" => "not executed",
                other => other,
            };
            (before.trim(), label.to_owned())
        } else {
            let status = before_session.strip_prefix("status=")?;
            let label = match status.trim() {
                "not_executed" => "not executed",
                other => other,
            };
            ("", label.to_owned())
        };
    if outcome.is_empty() {
        return None;
    }
    let member = before_status
        .strip_prefix("member=")
        .map(str::trim)
        .filter(|member| !member.is_empty())
        .map(ToOwned::to_owned);

    let after_header = text
        .strip_prefix(first_line)
        .and_then(|tail| {
            tail.strip_prefix("\r\n")
                .or_else(|| tail.strip_prefix('\n'))
        })
        .unwrap_or("");
    let (fault, answer) = parse_meta_and_body(after_header);
    Some(Summary {
        member,
        session_id: session_raw.to_owned(),
        task_message_id: None,
        outcome,
        fault,
        answer,
    })
}

/// Whether an Agent-sourced input is a delegation result notification.
pub fn is_result(text: &str) -> bool {
    parse_xml(text).is_some() || parse_compact(text).is_some() || parse_legacy(text).is_some()
}

/// What a result notification says, for the Agent card it belongs to.
pub struct Summary {
    pub member: Option<String>,
    pub session_id: String,
    pub task_message_id: Option<String>,
    pub outcome: String,
    pub fault: Option<String>,
    /// The final answer, or a partial response marked as such.
    pub answer: Option<String>,
}

pub fn summary(text: &str) -> Option<Summary> {
    if let Some(xml) = parse_xml(text) {
        return Some(xml);
    }
    if let Some(compact) = parse_compact(text) {
        return Some(compact);
    }
    let notification = parse_legacy(text)?;
    let last = notification.results.last();
    let outcome = last
        .and_then(|result| result.outcome.as_deref())
        .unwrap_or(if notification.status == "not_executed" {
            "not executed"
        } else {
            "ended"
        })
        .to_owned();
    let answer = last
        .and_then(|result| result.output.as_ref())
        .map(|parts| parts.join("\n\n"))
        .filter(|answer| !answer.trim().is_empty())
        .or_else(|| {
            let partial = last?
                .partials
                .iter()
                .flat_map(|partial| partial.text.iter().cloned())
                .collect::<Vec<_>>()
                .join("");
            (!partial.trim().is_empty()).then(|| format!("{partial}\n\n(partial response)"))
        });
    Some(Summary {
        member: notification
            .member
            .map(|member| member.trim().to_owned())
            .filter(|member| !member.is_empty()),
        session_id: notification.source.session_id,
        task_message_id: notification.task_message_id,
        outcome,
        fault: last
            .and_then(|result| result.fault.as_ref())
            .map(|fault| fault.message.clone()),
        answer,
    })
}

/// First readable single line from a child's final answer or fault, for compact
/// tool-row headers and live `Working` step previews.
pub fn preview_line(summary: &Summary) -> String {
    let source = summary
        .answer
        .as_deref()
        .or(summary.fault.as_deref())
        .unwrap_or("");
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
pub fn step_subject(summary: &Summary) -> String {
    let sender = sender_handle(summary);
    let preview = preview_line(summary);
    if preview.is_empty() {
        format!("← From {sender} [final]")
    } else {
        format!("← From {sender} [final] · {preview}")
    }
}

fn sender_handle(summary: &Summary) -> String {
    let short: String = summary.session_id.chars().take(6).collect();
    match summary.member.as_deref() {
        Some(member) if !member.trim().is_empty() => wrap::sanitize(member.trim()).into_owned(),
        _ => format!("#{short}"),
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
    let cancelled = matches!(parsed.outcome.as_str(), "cancelled" | "not executed");
    let (glyph, glyph_style, status_style, rail, surface) = if failed {
        (
            "✗",
            styles.failure(),
            styles.failure(),
            styles.card_failure_rail(),
            styles.card_failure(),
        )
    } else if cancelled {
        (
            "⊘",
            styles.meta(),
            styles.meta(),
            styles.card_rail(),
            styles.card(),
        )
    } else {
        (
            "✓",
            styles.success(),
            styles.success(),
            styles.card_success_rail(),
            styles.card_success(),
        )
    };

    let sender = sender_handle(&parsed);
    let preview = preview_line(&parsed);
    let mut right: Vec<Span<'static>> = Vec::new();
    if failed {
        right.push(Span::styled("failed", styles.failure()));
    } else if cancelled {
        right.push(Span::styled(parsed.outcome.clone(), styles.meta()));
    } else if let Some(answer) = parsed.answer.as_deref() {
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
    let from_text = match parsed.member.as_deref() {
        Some(member) if !member.trim().is_empty() => {
            let clean = wrap::sanitize(member.trim());
            if clean.contains(&short) {
                clean.into_owned()
            } else {
                format!("{clean} (#{short})")
            }
        }
        _ => format!("#{short}"),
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
    header_spans.push(Span::styled(parsed.outcome.clone(), status_style));
    lines.push(row(padded(header_spans)));

    if let Some(fault) = parsed.fault.as_deref() {
        lines.push(spacer());
        for line in wrap::wrapped(&wrap::sanitize(fault), inner, styles.failure())
            .into_iter()
            .take(8)
        {
            lines.push(row(padded(line.spans)));
        }
    }

    if let Some(answer) = parsed.answer.as_deref().filter(|s| !s.trim().is_empty()) {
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
pub fn detail_lines(summary: &Summary, styles: Styles, width: usize) -> Vec<Line<'static>> {
    let width = width.max(12);
    let tone = match summary.outcome.as_str() {
        "completed" => styles.success(),
        "failed" => styles.failure(),
        _ => styles.meta(),
    };
    let glyph = match summary.outcome.as_str() {
        "completed" => "✓",
        "failed" => "✗",
        "cancelled" => "⊘",
        _ => "○",
    };
    let short: String = summary.session_id.chars().take(6).collect();
    let mut lines = vec![
        Line::from(vec![
            Span::styled(format!("{glyph} "), tone),
            Span::styled("agent", styles.tool_title()),
            Span::styled(format!(" · Session {short} · "), styles.meta()),
            Span::styled(summary.outcome.clone(), tone),
        ]),
        Line::styled(
            "Origin dispatch is in earlier unloaded history · showing delivered result",
            styles.meta(),
        ),
        Line::raw(""),
        Line::styled("Result", styles.heading()),
    ];
    if let Some(fault) = &summary.fault {
        lines.extend(wrap::wrapped(
            &wrap::sanitize(fault),
            width,
            styles.failure(),
        ));
    }
    match &summary.answer {
        Some(answer) => lines.extend(markdown::render(answer, width, &styles, styles.text())),
        None if summary.fault.is_none() => {
            lines.push(Line::styled("No final answer", styles.dim()));
        }
        None => {}
    }
    lines
}

/// Plain text copied by `Ctrl+Y` for a standalone delegated result.
pub fn copy_text(summary: &Summary) -> String {
    let mut parts = Vec::new();
    if let Some(fault) = &summary.fault {
        parts.push(fault.clone());
    }
    if let Some(answer) = &summary.answer {
        parts.push(answer.clone());
    }
    parts.join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTICE: &str = r#"{"source":{"agent_id":"j9c4znd0fkvb5qbz70be","session_id":"js4v6g27e0es9cmaksxk"},"task_message_id":"arkb17trvgsdedkfgmm9","origin":{},"inputs":[],"discarded_inputs":[],"status":"ended","results":[{"turn_id":"88zq7v2z2k0vd0avat3m","outcome":"completed","persistence":"persisted","fault":null,"persistence_fault":null,"output":["已新增 docs/API.md。\n\n检查结果：23 项通过。"],"partials":[]}]}"#;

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
        assert!(!rows[0].contains("task_message_id"));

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
                .any(|row| row.contains("task_message_id") || row.contains("\\n"))
        );
        assert!(is_result(NOTICE));
        assert!(!is_result("please review src/http.js"));
    }

    #[test]
    fn cancelled_result_uses_meta_tone_not_failure_red() {
        let cancelled = r#"{"source":{"agent_id":"a","session_id":"js4v6g27e0es9cmaksxk"},"status":"ended","results":[{"outcome":"cancelled","output":[]}]}"#;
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
        let tagged = r#"{"member":"auth-api","source":{"agent_id":"a","session_id":"js4v6g27e0es9cmaksxk"},"status":"ended","results":[{"outcome":"completed","output":["ok"]}]}"#;
        let parsed = summary(tagged).unwrap();
        assert_eq!(parsed.member.as_deref(), Some("auth-api"));
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render(tagged, None, styles, 80, false).unwrap());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("✓ ← From auth-api [final]"), "{:?}", rows);
        assert!(rows[0].contains("ok"), "{:?}", rows);
    }

    #[test]
    fn compact_delegation_result_parses_completed_failed_and_not_executed() {
        let completed = "[delegation result] member=auth-api outcome=completed session=js4v6g27e0es9cmaksxk\n\n已新增 docs/API.md。\n\n检查结果：23 项通过。";
        assert!(is_result(completed));
        let parsed = summary(completed).unwrap();
        assert_eq!(parsed.member.as_deref(), Some("auth-api"));
        assert_eq!(parsed.session_id, "js4v6g27e0es9cmaksxk");
        assert_eq!(parsed.outcome, "completed");
        assert!(parsed.fault.is_none());
        assert_eq!(
            parsed.answer.as_deref(),
            Some("已新增 docs/API.md。\n\n检查结果：23 项通过。")
        );
        let styles = Styles::of(super::super::theme::Palette::dark());
        let rows = text(&render(completed, None, styles, 80, false).unwrap());
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains("✓ ← From auth-api [final]"), "{:?}", rows);
        assert!(rows[0].contains("已新增 docs/API.md。"), "{:?}", rows);

        let failed = "[delegation result] outcome=failed session=s123456\nfault: upstream timeout\n\npartial info";
        let parsed = summary(failed).unwrap();
        assert!(parsed.member.is_none());
        assert_eq!(parsed.session_id, "s123456");
        assert_eq!(parsed.outcome, "failed");
        assert_eq!(parsed.fault.as_deref(), Some("upstream timeout"));
        assert_eq!(parsed.answer.as_deref(), Some("partial info"));

        let not_executed = "[delegation result] member=worker-2 status=not_executed session=s999\ndiscarded_inputs: msg1, msg2";
        let parsed = summary(not_executed).unwrap();
        assert_eq!(parsed.member.as_deref(), Some("worker-2"));
        assert_eq!(parsed.session_id, "s999");
        assert_eq!(parsed.outcome, "not executed");
        assert!(parsed.fault.is_none());
        assert!(parsed.answer.is_none());

        assert!(!is_result("[delegation result] missing fields"));
    }

    #[test]
    fn xml_delegation_result_parses_completed_failed_and_not_executed() {
        let completed = "<delegation-result member=\"auth-api\" outcome=\"completed\" session=\"js4v6g27e0es9cmaksxk\">\n已新增 docs/API.md。\n\n检查结果：23 项通过。\n</delegation-result>";
        assert!(is_result(completed));
        let parsed = summary(completed).unwrap();
        assert_eq!(parsed.member.as_deref(), Some("auth-api"));
        assert_eq!(parsed.session_id, "js4v6g27e0es9cmaksxk");
        assert_eq!(parsed.outcome, "completed");
        assert!(parsed.fault.is_none());
        assert_eq!(
            parsed.answer.as_deref(),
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
        assert_eq!(parsed.fault.as_deref(), Some("upstream timeout"));
        assert_eq!(parsed.answer.as_deref(), Some("partial info"));

        let not_executed = "<delegation-result member=\"worker-2\" status=\"not_executed\" session=\"s999\">\ndiscarded_inputs: msg1, msg2\n</delegation-result>";
        let parsed = summary(not_executed).unwrap();
        assert_eq!(parsed.member.as_deref(), Some("worker-2"));
        assert_eq!(parsed.session_id, "s999");
        assert_eq!(parsed.outcome, "not executed");
        assert!(parsed.fault.is_none());
        assert!(parsed.answer.is_none());

        assert!(!is_result(
            "<delegation-result missing=\"fields\">\n</delegation-result>"
        ));
    }
}
