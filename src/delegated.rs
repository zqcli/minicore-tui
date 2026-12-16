//! Decode private Host result envelopes only for presentation and legacy messages.
use crate::wrap;
use minicore_host_protocol::{
    AgentMessageKind, DelegationAssociation, MessageSource, SessionRef, TurnOutcome,
};
use std::borrow::Cow;

#[derive(Clone, Debug)]
pub(crate) struct Provenance {
    pub sender: MessageSource,
    pub association: Option<DelegationAssociation>,
}

impl Provenance {
    pub fn child(&self) -> &SessionRef {
        let MessageSource::Agent { source, .. } = &self.sender else {
            unreachable!("agent result provenance")
        };
        source
    }
}

pub(crate) fn result_association<'a>(
    sender: &MessageSource,
    delegations: &'a [DelegationAssociation],
    parent: Option<&SessionRef>,
) -> Option<&'a DelegationAssociation> {
    let MessageSource::Agent {
        source,
        message_kind: Some(AgentMessageKind::Result) | None,
        ..
    } = sender
    else {
        return None;
    };
    delegations
        .iter()
        .find(|d| &d.child == source && parent.is_none_or(|p| &d.parent == p))
}

pub(crate) fn result_source(sender: &MessageSource, text: &str) -> bool {
    match sender {
        MessageSource::Agent { message_kind, .. } => match message_kind {
            Some(kind) => *kind == AgentMessageKind::Result,
            None => is_result(text),
        },
        MessageSource::User => false,
    }
}

pub(crate) fn sourced_summary<'a>(
    text: &'a str,
    sender: &'a MessageSource,
    association: Option<&'a DelegationAssociation>,
) -> Option<Summary<'a>> {
    let MessageSource::Agent {
        source,
        member,
        message_kind: Some(AgentMessageKind::Result) | None,
        ..
    } = sender
    else {
        return None;
    };
    let session_id = source.session_id.as_str();
    let Some(task) = association else {
        return decode(text, Some(session_id), member.as_deref());
    };
    let (fault, answer) = envelope(text)
        .map(|(_, body)| parse_meta_and_body(body))
        .unwrap_or((None, Some(text)));
    Some(Summary {
        member: task.name.as_deref().or(member.as_deref()),
        session_id,
        outcome: match task.outcome {
            Some(TurnOutcome::Completed) => "completed",
            Some(TurnOutcome::Failed) => "failed",
            Some(TurnOutcome::Cancelled) => "cancelled",
            None => "not executed",
        },
        fault,
        answer,
    })
}

const XML_OPEN_PREFIX: &str = "<delegation-result ";
const XML_CLOSE_TAG: &str = "</delegation-result>";

/// Result identity and status from Host, with body and fault from the payload.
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
    decode(text, None, None)
}

fn envelope(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_end();
    let without_close = trimmed.strip_suffix(XML_CLOSE_TAG)?;
    let (first_line, rest_raw) = match without_close.split_once('\n') {
        Some((first, rest)) => (first.strip_suffix('\r').unwrap_or(first), rest),
        None => (
            without_close.strip_suffix('\r').unwrap_or(without_close),
            "",
        ),
    };
    let header = first_line
        .strip_prefix(XML_OPEN_PREFIX)?
        .strip_suffix('>')?
        .trim();
    let inner = rest_raw
        .strip_suffix("\r\n")
        .or_else(|| rest_raw.strip_suffix('\n'))
        .unwrap_or(rest_raw);
    Some((header, inner))
}

fn decode<'a>(
    text: &'a str,
    session: Option<&'a str>,
    sender: Option<&'a str>,
) -> Option<Summary<'a>> {
    let (mut cursor, inner) = envelope(text)?;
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
    let session_id = session.or(session_id)?;
    let outcome = outcome?;
    let (fault, answer) = parse_meta_and_body(inner);
    Some(Summary {
        member: sender.or(member),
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

pub(crate) fn sender_handle<'a>(summary: &Summary<'a>) -> Cow<'a, str> {
    if let Some(member) = summary.member {
        wrap::sanitize(member)
    } else {
        let short: String = summary.session_id.chars().take(6).collect();
        format!("#{short}").into()
    }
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

    #[test]
    fn trusted_sender_wins_without_losing_fault_or_partial_text() {
        let sender = MessageSource::Agent {
            source: SessionRef {
                agent_id: "00000000000000000001".parse().unwrap(),
                session_id: "00000000000000000002".parse().unwrap(),
            },
            member: Some("worker".into()),
            message_kind: Some(AgentMessageKind::Result),
            agent_name: None,
            relation: None,
            role: None,
        };
        let text = "<delegation-result session=\"wrong\" member=\"other\" outcome=\"failed\">\nfault: unavailable\n\npartial response\n</delegation-result>";
        let result = sourced_summary(text, &sender, None).unwrap();
        assert_eq!(result.session_id, "00000000000000000002");
        assert_eq!(result.member, Some("worker"));
        assert_eq!(result.fault, Some("unavailable"));
        assert_eq!(result.answer, Some("partial response"));
        assert!(result_source(&sender, "no envelope"));
        assert!(!result_source(&MessageSource::User, text));
    }
}
