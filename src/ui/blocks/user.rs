//! User message cards and incoming Agent and Automation messages.

use minicore_host_protocol::{
    AgentMessageKind, AgentMessageRelation, MessageMode, MessageSource, Timestamp,
};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::{CardFrame, INSET, clock_label, local_zone, plural, row_spans, stamp_label};
use crate::transcript::UserKind;
use crate::ui::rails::chrome_span;
use crate::ui::theme::Styles;
use crate::wrap;

/// A user card: the composer surface with a pad row above and below.
/// Rows of a folded user message; pasted logs and code stay readable as text.
const USER_ROWS: usize = 12;

pub(super) fn user(
    text: &str,
    kind: UserKind,
    at: Option<Timestamp>,
    styles: Styles,
    width: usize,
    expanded: bool,
    links: &mut Vec<crate::transcript::layout::Link>,
) -> Vec<Line<'static>> {
    let frame = CardFrame::flush(width, styles.user_rail(), styles.composer());
    let mut lines = vec![frame.spacer()];
    // What the user typed is shown as typed: line breaks and indentation are
    // content, not Markdown soft breaks.
    let mut body = wrap::wrapped_mapped(
        &wrap::sanitize(text),
        frame.inner,
        styles.text(),
        |text, ranges, row| {
            crate::ui::markdown::plain_links(text, ranges, links, lines.len() + row, INSET);
        },
    );
    let hidden = body.len().saturating_sub(USER_ROWS);
    if !expanded && hidden > 0 {
        body.truncate(USER_ROWS - 1);
        links.retain(|link| link.row < lines.len() + body.len());
    }
    let mut meta = Vec::new();
    meta.extend(at.map(|at| stamp_label(at, local_zone())));
    if kind == UserKind::Steering {
        meta.push("↗ steering".to_owned());
    }
    let meta_text = (!meta.is_empty()).then(|| meta.join(" · "));
    let inner_room = frame.inner;
    // Keep short single-line user messages crisp by right-aligning their
    // timestamp/steering metadata on the same row when room allows.
    let inline_meta = body.len() == 1
        && hidden == 0
        && meta_text.as_deref().is_some_and(|meta_str| {
            crate::ui::chrome::spans_width(&body[0].spans) + 2 + wrap::width(meta_str) <= inner_room
        });
    if inline_meta {
        let meta_str = meta_text.unwrap();
        let line = body.remove(0);
        let text_w = crate::ui::chrome::spans_width(&line.spans);
        let gap = inner_room.saturating_sub(text_w + wrap::width(&meta_str));
        let mut spans = line.spans;
        spans.push(chrome_span(Span::raw(" ".repeat(gap))));
        spans.push(chrome_span(Span::styled(meta_str, styles.meta())));
        lines.push(frame.row(spans));
    } else {
        for line in body {
            lines.push(frame.row(line.spans));
        }
        if !expanded && hidden > 0 {
            lines.push(frame.chrome_row(vec![Span::styled(
                format!("… {} more lines", hidden + 1),
                styles.dim(),
            )]));
        }
        if let Some(meta_str) = meta_text {
            lines.push(frame.chrome_row(vec![Span::styled(meta_str, styles.meta())]));
        }
    }
    lines.push(frame.spacer());
    lines
}

fn sender_primary<'a>(member: Option<&'a str>, agent: Option<&'a str>) -> Option<&'a str> {
    [member, agent]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
}

/// Human-readable sender identity, including any Agent relationship and role.
pub fn agent_sender_label(source: &MessageSource) -> String {
    match source {
        MessageSource::User {} => "you".to_owned(),
        MessageSource::Automation { automation_id } => format!("[auto:{automation_id}]"),
        MessageSource::Agent {
            source,
            member,
            agent_name,
            role,
            relation,
            ..
        } => {
            let prefix = match relation {
                Some(AgentMessageRelation::Parent) => "from parent",
                Some(AgentMessageRelation::Peer) => "from peer",
                Some(AgentMessageRelation::Child) => "from child",
                Some(AgentMessageRelation::External) | None => "from agent",
            };
            let mut details = Vec::new();
            let primary = sender_primary(member.as_deref(), agent_name.as_deref());
            if let Some(name) = primary {
                details.push(name.to_owned());
            }
            if let Some(role) = role.as_deref().map(str::trim).filter(|s| !s.is_empty())
                && primary.is_none_or(|p| !p.eq_ignore_ascii_case(role))
            {
                details.push(role.to_owned());
            }
            if details.is_empty() {
                format!(
                    "{prefix} #{}",
                    crate::app::overlay::short_session_id(source.session_id.as_str())
                )
            } else if matches!(
                relation,
                Some(AgentMessageRelation::Peer | AgentMessageRelation::Child)
            ) && member.as_deref().is_some_and(|m| !m.trim().is_empty())
            {
                let m = details.remove(0);
                if details.is_empty() {
                    format!("{prefix} {m}")
                } else {
                    format!("{prefix} {m} ({})", details.join(" · "))
                }
            } else {
                format!("{prefix} ({})", details.join(" · "))
            }
        }
    }
}

/// Compact sender display `(handle, relation_tag, short_session_id)` for the
/// symmetric incoming `│ ← From <handle>` communication row and expanded card.
fn agent_from_display(source: &MessageSource) -> (String, Option<&'static str>, Option<String>) {
    match source {
        MessageSource::User {} | MessageSource::Automation { .. } => {
            (agent_sender_label(source), None, None)
        }
        MessageSource::Agent {
            source,
            member,
            agent_name,
            relation,
            ..
        } => {
            let short =
                crate::app::overlay::short_session_id(source.session_id.as_str()).to_owned();
            let primary = sender_primary(member.as_deref(), agent_name.as_deref());
            match relation {
                Some(AgentMessageRelation::Parent) => ("parent".to_owned(), None, Some(short)),
                Some(AgentMessageRelation::Child) => (
                    primary.map_or_else(|| format!("#{short}"), ToOwned::to_owned),
                    Some("child"),
                    Some(short),
                ),
                Some(AgentMessageRelation::Peer) => (
                    primary.map_or_else(|| format!("#{short}"), ToOwned::to_owned),
                    Some("peer"),
                    Some(short),
                ),
                Some(AgentMessageRelation::External) | None => (
                    primary.map_or_else(|| format!("#{short}"), ToOwned::to_owned),
                    None,
                    Some(short),
                ),
            }
        }
    }
}

/// An incoming Agent or Automation message: warm amber `│ ← From <sender>`
/// communication row contrasting with cool outgoing `→ To <target>` sends; folds to 1 compact
/// row by default and expands in place to a symmetric indented card.
pub(super) fn agent_message(
    text: &str,
    source: &MessageSource,
    mode: Option<MessageMode>,
    at: Option<Timestamp>,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let is_task = matches!(
        source,
        MessageSource::Agent {
            message_kind: Some(AgentMessageKind::Task),
            ..
        }
    );
    let is_child = matches!(
        source,
        MessageSource::Agent {
            relation: Some(AgentMessageRelation::Child),
            ..
        }
    );
    let (mode_label, mode_style) = if is_task {
        ("task", styles.accent())
    } else if mode == Some(MessageMode::Steer) {
        ("steer", styles.warning())
    } else {
        ("follow-up", styles.meta())
    };
    let (handle, relation_tag, short_id) = agent_from_display(source);
    let clean_handle = wrap::sanitize(&handle).into_owned();
    let preview = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| {
            wrap::sanitize(line)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let line_count = text.lines().count();

    let mut left = vec![
        chrome_span(Span::styled("│ ", styles.amber())),
        Span::styled(
            format!("← From {clean_handle}"),
            styles.amber().add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(format!("[{mode_label}]"), mode_style),
    ];
    if !preview.is_empty() {
        left.push(Span::styled(" · ", styles.meta()));
        left.push(Span::styled(preview, styles.text()));
    }
    let mut right = Vec::new();
    if line_count > 1 {
        right.push(Span::styled(
            plural(line_count as u64, "line"),
            styles.meta(),
        ));
    }
    if let Some(at) = at {
        if !right.is_empty() {
            right.push(Span::styled(" · ", styles.meta()));
        }
        right.push(Span::styled(clock_label(at, local_zone()), styles.meta()));
    }
    let header_row = Line::from(row_spans(left, right, width));
    if !expanded {
        return vec![header_row];
    }

    let mut lines = vec![header_row];
    let Some(frame) = CardFrame::indented(width, styles.card_rail(), styles.card()) else {
        return lines;
    };
    lines.push(frame.spacer());

    let from_text = match short_id {
        Some(short) if !clean_handle.contains(&short) => format!("{clean_handle} (#{short})"),
        _ => clean_handle,
    };
    let mut card_header = vec![Span::styled(
        format!(
            "← From {}",
            wrap::truncate(&from_text, frame.inner.saturating_sub(28))
        ),
        styles.amber().add_modifier(Modifier::BOLD),
    )];
    if let Some(rel) = relation_tag {
        card_header.push(Span::styled(" · ", styles.meta()));
        card_header.push(Span::styled(rel, styles.dim()));
    }
    card_header.push(Span::styled(" · ", styles.meta()));
    card_header.push(Span::styled(mode_label, mode_style));
    if let Some(at) = at {
        card_header.push(Span::styled(" · ", styles.meta()));
        card_header.push(Span::styled(clock_label(at, local_zone()), styles.meta()));
    }
    lines.push(frame.row(card_header));

    if !text.trim().is_empty() {
        lines.push(frame.spacer());
        frame.push_wrapped(
            &mut lines,
            text,
            styles.text(),
            crate::transcript::EXPANDED_ROWS,
            "/export for full message",
            styles.meta(),
        );
    }
    if is_child {
        frame.push_inspect_hint(
            &mut lines,
            "Inspect full child session · click or ctrl+b",
            styles.accent(),
        );
    }
    lines.push(frame.spacer());
    lines
}
