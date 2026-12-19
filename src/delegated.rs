//! Trusted delegation result provenance and lightweight payload unpacking.
use crate::wrap;
use minicore_host_protocol::{
    AgentMessageKind, DelegationAssociation, MessageSource, SessionRef, TurnOutcome,
};
use std::borrow::Cow;

#[derive(Clone, Debug)]
pub(crate) struct Provenance {
    pub sender: MessageSource,
    pub association: DelegationAssociation,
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
        message_kind: Some(AgentMessageKind::Result),
        ..
    } = sender
    else {
        return None;
    };
    delegations
        .iter()
        .find(|d| &d.child == source && parent.is_none_or(|p| &d.parent == p))
}

pub(crate) fn sourced_summary<'a>(
    text: &'a str,
    sender: &'a MessageSource,
    association: &'a DelegationAssociation,
) -> Option<Summary<'a>> {
    let MessageSource::Agent {
        source,
        member,
        message_kind: Some(AgentMessageKind::Result),
        ..
    } = sender
    else {
        return None;
    };
    if &association.child != source {
        return None;
    }
    let (fault, answer) = payload(text);
    Some(Summary {
        member: association.name.as_deref().or(member.as_deref()),
        session_id: source.session_id.as_str(),
        outcome: match association.outcome {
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

/// Extracts `(fault, answer)` from a `<delegation-result>` envelope body
/// without trusting any header attributes.
pub fn payload(text: &str) -> (Option<&str>, Option<&str>) {
    strip_envelope(text)
        .map(parse_meta_and_body)
        .unwrap_or((None, Some(text).filter(|body| !body.trim().is_empty())))
}

fn strip_envelope(text: &str) -> Option<&str> {
    let trimmed = text.trim_end();
    let without_close = trimmed.strip_suffix(XML_CLOSE_TAG)?;
    let (first_line, rest_raw) = match without_close.split_once('\n') {
        Some((first, rest)) => (first.strip_suffix('\r').unwrap_or(first), rest),
        None => (
            without_close.strip_suffix('\r').unwrap_or(without_close),
            "",
        ),
    };
    first_line
        .strip_prefix(XML_OPEN_PREFIX)?
        .strip_suffix('>')?;
    let inner = rest_raw
        .strip_suffix("\r\n")
        .or_else(|| rest_raw.strip_suffix('\n'))
        .unwrap_or(rest_raw);
    Some(inner)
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
    fn native_result_uses_association_and_strips_envelope_body() {
        let child = SessionRef {
            agent_id: "00000000000000000001".parse().unwrap(),
            session_id: "00000000000000000002".parse().unwrap(),
        };
        let sender = MessageSource::Agent {
            source: child.clone(),
            member: Some("worker".into()),
            message_kind: Some(AgentMessageKind::Result),
            agent_name: None,
            relation: None,
            role: None,
        };
        let assoc = DelegationAssociation {
            root: None,
            parent: SessionRef {
                agent_id: "00000000000000000001".parse().unwrap(),
                session_id: "00000000000000000003".parse().unwrap(),
            },
            origin: minicore_host_protocol::ToolCallRef {
                turn_id: "00000000000000000004".parse().unwrap(),
                tool_call_id: "call-1".parse().unwrap(),
            },
            child,
            name: Some("auth-api".into()),
            task_message_id: "00000000000000000005".parse().unwrap(),
            outcome: Some(TurnOutcome::Completed),
            terminal_turn_id: None,
        };
        let text = "<delegation-result session=\"wrong\" member=\"other\" outcome=\"failed\">\nfault: unavailable\n\npartial response\n</delegation-result>";
        let result = sourced_summary(text, &sender, &assoc).unwrap();
        assert_eq!(result.session_id, "00000000000000000002");
        assert_eq!(result.member, Some("auth-api"));
        assert_eq!(result.outcome, "completed");
        assert_eq!(result.fault, Some("unavailable"));
        assert_eq!(result.answer, Some("partial response"));
        assert_eq!(
            result_association(&sender, std::slice::from_ref(&assoc), None),
            Some(&assoc)
        );
        let untyped = MessageSource::Agent {
            source: assoc.child.clone(),
            member: Some("worker".into()),
            message_kind: None,
            agent_name: None,
            relation: None,
            role: None,
        };
        assert!(result_association(&untyped, std::slice::from_ref(&assoc), None).is_none());
        assert!(sourced_summary(text, &untyped, &assoc).is_none());
        assert!(result_association(&MessageSource::User {}, &[assoc], None).is_none());
    }

    #[test]
    fn payload_extracts_fault_and_body_without_guessing_headers() {
        let crlf = concat!(
            "<delegation-result member=\"ignored\" session=\"wrong\" outcome=\"failed\">\r\n",
            "fault:  exact problem \r\nfault:  \r\n\r\n",
            "  partial\r\n\r\n(partial response)\r\n</delegation-result> \r\n",
        );
        let (fault, answer) = payload(crlf);
        assert_eq!(fault, Some("exact problem"));
        assert_eq!(answer, Some("  partial\r\n\r\n(partial response)"));
        assert_eq!(payload("plain text"), (None, Some("plain text")));
        assert_eq!(payload("   "), (None, None));
    }
}
