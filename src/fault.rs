//! Pure, zero-I/O formatting helpers for Host [`Fault`], [`CallError`], and
//! [`ModelRetryProgress`] diagnostics.

use std::fmt::Write as _;

use minicore_host_protocol::{
    CallError, Fault, FaultDetails, FaultKind, HistoryWriteStage, ModelRetryProgress, SessionRef,
    TurnId,
};

/// Compact single-line summary for notices, inline status, and cards:
/// `[4211] model stream timed out after 120s (provider request_timeout_ms)`
pub fn summary(fault: &Fault) -> String {
    let code = fault.code();
    let message = first_meaningful_line(fault.message());
    let mut out = format!("[{code}] {message}");
    if let Some(FaultDetails::Upstream(upstream)) = fault.details() {
        if let Some(status) = upstream.http_status
            && !message.contains(&format!("HTTP {status}"))
        {
            let _ = write!(out, " (HTTP {status})");
        }
        if let Some(provider_code) = upstream.provider_code.as_deref()
            && !message.contains(provider_code)
        {
            let _ = write!(out, " [{provider_code}]");
        }
    }
    if let Some(ms) = fault.retry_after_ms() {
        let _ = write!(out, " · retry after {}", format_wait_ms(ms));
    }
    out
}

pub(crate) fn send_rejection(error: &Fault) -> String {
    let mut text = summary(error);
    match error.kind() {
        Some(FaultKind::SessionHistoryCapacityExceeded) => {
            text.push_str(" · /trim-next allows one explicit retry with trimmed history")
        }
        Some(FaultKind::SessionBindingConflict) => {
            text.push_str(" · Session binding changed; review before sending again")
        }
        _ => {}
    }
    text
}

/// Complete structured report for `/error` details, retaining code, type name,
/// full message, structured [`FaultDetails`], retry hint, and `diagnostic_id`.
pub fn details(fault: &Fault) -> String {
    let message = fault.message().trim();
    let mut out = format!("{} ({})\n{}", fault.type_name(), fault.code(), message);
    if let Some(details) = fault.details() {
        match details {
            FaultDetails::Upstream(upstream) => {
                if let Some(status) = upstream.http_status
                    && !message.contains(&format!("HTTP {status}"))
                {
                    let _ = write!(out, "\nhttp_status: {status}");
                }
                if let Some(provider_type) = upstream.provider_type.as_deref()
                    && !message.contains(&format!("provider_type: {provider_type}"))
                {
                    let _ = write!(out, "\nprovider_type: {provider_type}");
                }
                if let Some(provider_code) = upstream.provider_code.as_deref()
                    && !message.contains(&format!("provider_code: {provider_code}"))
                {
                    let _ = write!(out, "\nprovider_code: {provider_code}");
                }
                if let Some(request_id) = upstream.request_id.as_deref()
                    && !message.contains(&format!("request_id: {request_id}"))
                {
                    let _ = write!(out, "\nrequest_id: {request_id}");
                }
            }
            FaultDetails::HistoryWrite(write) => {
                let stage = match write.stage {
                    HistoryWriteStage::Write => "write",
                    HistoryWriteStage::Sync => "sync",
                };
                let _ = write!(out, "\nhistory_write_stage: {stage}");
            }
            FaultDetails::HistoryLoad(load) => {
                if let Some(line) = load.line {
                    let _ = write!(out, "\nhistory_line: {line}");
                }
                if let Some(offset) = load.byte_offset {
                    let _ = write!(out, "\nhistory_byte_offset: {offset}");
                }
            }
            FaultDetails::Unrecognized(value) => {
                let _ = write!(out, "\ndetails: {value}");
            }
        }
    }
    if let Some(ms) = fault.retry_after_ms() {
        let _ = write!(out, "\nretry_after: {}", format_wait_ms(ms));
    }
    if let Some(id) = fault.diagnostic_id() {
        let _ = write!(out, "\ndiagnostic_id: {id}");
    }
    out
}

/// Full `/error` text for a failed Turn, carrying its Agent/Session/Turn IDs
/// plus structured fault details and any cleanup faults.
pub fn turn_details(
    target: &SessionRef,
    turn_id: &TurnId,
    fault: &Fault,
    cleanup_faults: &[Fault],
) -> String {
    let mut out = format!(
        "Agent: {}\nSession: {}\nTurn: {}\n\n{}",
        target.agent_id,
        target.session_id,
        turn_id,
        details(fault)
    );
    for cleanup in cleanup_faults {
        let _ = write!(out, "\n\nCleanup fault:\n{}", details(cleanup));
    }
    out
}

/// Formats a [`CallError`] as a compact single-line summary without dropping
/// [`CallError::WaitTimeout::wait_timeout_ms`] or structured business fault codes.
pub fn call_error(error: &CallError) -> String {
    match error {
        CallError::Business(fault) => summary(fault),
        CallError::WaitTimeout { wait_timeout_ms } => format!(
            "[{}] host call wait timed out after {}",
            error.code(),
            format_wait_ms(*wait_timeout_ms)
        ),
        CallError::Connection { message } => format!("[{}] {message}", error.code()),
        CallError::Protocol { message } => format!("[{}] {message}", error.code()),
        CallError::RpcProtocol { rpc_code, message } => {
            format!("[{}] RPC {rpc_code}: {message}", error.code())
        }
    }
}

/// Formats a [`CallError`] with full structured details for notices, `/error`,
/// and Fatal screens, retaining `FaultDetails`, `retry_after_ms`,
/// `diagnostic_id`, `wait_timeout_ms`, and peer `rpc_code`.
pub fn call_error_details(error: &CallError) -> String {
    match error {
        CallError::Business(fault) => details(fault),
        CallError::WaitTimeout { wait_timeout_ms } => format!(
            "{} ({})\nwaiting for a reply timed out after {}; operation confirmation was not obtained",
            error.type_name(),
            error.code(),
            format_wait_ms(*wait_timeout_ms)
        ),
        CallError::Connection { message } | CallError::Protocol { message } => {
            format!(
                "{} ({})\n{}",
                error.type_name(),
                error.code(),
                message.trim()
            )
        }
        CallError::RpcProtocol { rpc_code, message } => format!(
            "{} ({})\nJSON-RPC {rpc_code}: {}",
            error.type_name(),
            error.code(),
            message.trim()
        ),
    }
}

/// Formats a [`crate::history::HistoryError`], routing Host [`CallError`]s
/// through [`call_error_details`] so `HistoryLoadDetails` (`line`/`byte_offset`)
/// and `diagnostic_id` are retained.
pub fn history_error_details(error: &crate::history::HistoryError) -> String {
    match error {
        crate::history::HistoryError::Host(err) => call_error_details(err),
        other => other.to_string(),
    }
}

/// Compact retry progress string for the live Working line and Agent cards,
/// preserving both countdown seconds and the underlying fault code/HTTP status.
pub fn retry_label(retry: &ModelRetryProgress) -> String {
    let phase = match retry {
        ModelRetryProgress::Waiting { retry_at, .. } => {
            let remaining = retry_at.unix_timestamp() - jiff::Timestamp::now().as_second();
            if remaining > 0 {
                format!("waiting {remaining}s")
            } else {
                "waiting".to_owned()
            }
        }
        ModelRetryProgress::Requesting { .. } => "requesting".to_owned(),
    };
    let cause = retry_cause(retry.fault());
    format!(
        "retry {}/{} {} ({cause})",
        retry.attempt(),
        retry.max_attempts(),
        phase
    )
}

fn retry_cause(fault: &Fault) -> String {
    if let Some(FaultDetails::Upstream(upstream)) = fault.details()
        && let Some(status) = upstream.http_status
    {
        return format!("HTTP {status} · {}", fault.code());
    }
    format!("{}", fault.code())
}

/// Removes leading `Agent: ...\nSession: ...\n\n` context headers from a
/// single-line bottom-bar notice while leaving the full text intact in `/error`.
pub fn strip_target_header(text: &str) -> &str {
    let mut rest = text;
    let mut saw_header = false;
    loop {
        if let Some((line, tail)) = rest.split_once('\n') {
            if line.starts_with("Agent: ")
                || line.starts_with("Session: ")
                || line.starts_with("Turn: ")
            {
                saw_header = true;
                rest = tail;
                continue;
            }
            if saw_header && line.trim().is_empty() {
                rest = tail;
                continue;
            }
        }
        break;
    }
    if saw_header && !rest.trim().is_empty() {
        rest
    } else {
        text
    }
}

fn first_meaningful_line(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or(text.trim())
}

fn format_wait_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms.is_multiple_of(1_000) {
        format!("{}s", ms / 1_000)
    } else {
        format!("{:.1}s", ms as f64 / 1_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicore_host_protocol::{FaultKind, UpstreamDetails};

    #[test]
    fn summary_and_details_include_code_and_structured_metadata() {
        let fault = Fault::new(
            FaultKind::TurnModelUpstreamRateLimited,
            "provider HTTP 429: too many requests",
        )
        .with_details(FaultDetails::Upstream(UpstreamDetails {
            http_status: Some(429),
            provider_type: Some("rate_limit_error".into()),
            provider_code: Some("rate_limit_exceeded".into()),
            request_id: Some("req-abc".into()),
        }))
        .unwrap()
        .with_retry_after_ms(5_000)
        .unwrap()
        .with_diagnostic_id("diag-1");

        let one_line = summary(&fault);
        assert!(one_line.starts_with("[4201] provider HTTP 429: too many requests"));
        assert!(one_line.contains("[rate_limit_exceeded]"));
        assert!(one_line.contains("retry after 5s"));

        let full = details(&fault);
        assert!(full.contains("TURN_MODEL_UPSTREAM_RATE_LIMITED (4201)"));
        assert!(full.contains("provider_type: rate_limit_error"));
        assert!(full.contains("provider_code: rate_limit_exceeded"));
        assert!(full.contains("request_id: req-abc"));
        assert!(full.contains("retry_after: 5s"));
        assert!(full.contains("diagnostic_id: diag-1"));
    }

    #[test]
    fn strip_target_header_keeps_actual_error_body_for_single_line_notice() {
        let text =
            "Agent: k68znvv4tg1mfq6b0zhz\nSession: jqvw722rfskcnpvhe1pf\n\nPermission denied";
        assert_eq!(strip_target_header(text), "Permission denied");
        assert_eq!(strip_target_header("Plain error"), "Plain error");
    }

    #[test]
    fn call_error_preserves_wait_timeout_duration() {
        let err = CallError::WaitTimeout {
            wait_timeout_ms: 30_000,
        };
        assert_eq!(
            call_error(&err),
            "[1801] host call wait timed out after 30s"
        );
        let full = call_error_details(&err);
        assert!(full.contains("HOST_CLIENT_WAIT_TIMEOUT (1801)"));
        assert!(full.contains("after 30s"));

        let business = CallError::Business(
            Fault::new(FaultKind::SessionHistoryWriteFailed, "disk full")
                .with_diagnostic_id("d_abcd1234"),
        );
        let business_full = call_error_details(&business);
        assert!(business_full.contains("SESSION_HISTORY_WRITE_FAILED (3301)"));
        assert!(business_full.contains("diagnostic_id: d_abcd1234"));

        let rpc = CallError::RpcProtocol {
            rpc_code: -32602,
            message: "invalid params".into(),
        };
        let rpc_full = call_error_details(&rpc);
        assert!(rpc_full.contains("HOST_CLIENT_PROTOCOL_FAILED (1803)"));
        assert!(rpc_full.contains("JSON-RPC -32602: invalid params"));
    }
}
