//! Compact numeric formatting, stacked bar widths, and plain-text `/usage` export.

use minicore_host_core::{ContextOccupancySource, UsageScope};
use minicore_host_runtime::model::Usage;

use super::{OverallStats, RangeDisplay, RateSummary, SessionStats, UsageMetric, UsageRange};

pub fn usage_scope_label(scope: UsageScope) -> &'static str {
    match scope {
        UsageScope::SingleRequest => "single request",
        UsageScope::TurnAggregate => "turn aggregate",
        UsageScope::Unknown => "unknown",
    }
}

/// Exact reported counts for diagnostic details. Unknown counts are omitted.
pub fn format_usage_breakdown(
    usage: &Usage,
    prompt_tokens: Option<u64>,
    generated_tokens: Option<u64>,
) -> String {
    let mut fields = Vec::new();
    for (label, count, parts) in [
        (
            "prompt",
            prompt_tokens,
            &[
                ("uncached", usage.input_tokens()),
                ("cache read", usage.cache_read_tokens()),
                ("cache write", usage.cache_write_tokens()),
            ][..],
        ),
        (
            "generated",
            generated_tokens,
            &[
                ("output", usage.output_tokens()),
                ("reasoning", usage.reasoning_tokens()),
            ][..],
        ),
    ] {
        let parts: Vec<_> = parts
            .iter()
            .filter_map(|(label, count)| count.map(|count| format!("{label} {count}")))
            .collect();
        if let Some(count) = count {
            fields.push(if parts.is_empty() {
                format!("{label} {count}")
            } else {
                format!("{label} {count} ({})", parts.join(" · "))
            });
        } else {
            fields.extend(parts);
        }
    }
    if let Some(total) = usage.provider_total_tokens() {
        fields.push(format!("total {total}"));
    }
    fields.join(" · ")
}

/// Allocates `width` columns across 4 segments (`dsh` style): every non-zero segment gets
/// at least 1 cell (when `width >= non_zero`), and the sum equals `width` exactly.
pub fn segment_widths(counts: [u64; 4], width: usize) -> [usize; 4] {
    if width == 0 {
        return [0; 4];
    }
    let total: u64 = counts.iter().copied().sum();
    if total == 0 {
        return [0; 4];
    }
    let active: Vec<usize> = counts
        .iter()
        .enumerate()
        .filter_map(|(i, &c)| (c > 0).then_some(i))
        .collect();
    let mut out = [0usize; 4];
    if width <= active.len() {
        // Extremely narrow fallback: give 1 cell to the largest active segments.
        let mut ranked = active;
        ranked.sort_by(|&a, &b| counts[b].cmp(&counts[a]).then_with(|| a.cmp(&b)));
        for idx in ranked.into_iter().take(width) {
            out[idx] = 1;
        }
        return out;
    }
    for &idx in &active {
        out[idx] = 1;
    }
    let remaining = width - active.len();
    let mut remainders: Vec<(usize, f64)> = Vec::with_capacity(active.len());
    let mut assigned = 0usize;
    for &idx in &active {
        let exact = (counts[idx] as f64 / total as f64) * remaining as f64;
        let floor = exact.floor() as usize;
        out[idx] += floor;
        assigned += floor;
        remainders.push((idx, exact - floor as f64));
    }
    let mut leftover = remaining.saturating_sub(assigned);
    remainders.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| counts[b.0].cmp(&counts[a.0]))
            .then_with(|| a.0.cmp(&b.0))
    });
    for (idx, _) in remainders {
        if leftover == 0 {
            break;
        }
        out[idx] += 1;
        leftover -= 1;
    }
    out
}

/// Formats compact token counts matching the `/usage` wireframe (`194.2k`, `24.82M`, `840`).
pub fn format_compact_tokens(value: Option<u64>) -> String {
    let Some(v) = value else {
        return "—".to_owned();
    };
    if v < 1_000 {
        v.to_string()
    } else if v < 1_000_000 {
        let scaled = v as f64 / 1_000.0;
        trim_decimal(format!("{scaled:.1}"), "k")
    } else if v < 1_000_000_000 {
        let scaled = v as f64 / 1_000_000.0;
        format!("{scaled:.2}M")
    } else {
        let scaled = v as f64 / 1_000_000_000.0;
        format!("{scaled:.2}B")
    }
}

/// Unknown totals stay unknown; partial aggregates visibly remain subtotals.
pub fn format_usage_total(
    value: Option<u64>,
    coverage: Option<minicore_host_core::UsageTotalCoverage>,
) -> String {
    use minicore_host_core::UsageTotalCoverage;
    match (value, coverage) {
        (_, Some(UsageTotalCoverage::Unknown)) => "—".to_owned(),
        (Some(value), Some(UsageTotalCoverage::Partial)) => {
            format!("{}+", format_compact_tokens(Some(value)))
        }
        _ => format_compact_tokens(value),
    }
}

pub fn usage_notes(
    coverage: Option<minicore_host_core::UsageTotalCoverage>,
    partial: Option<minicore_host_core::UsageAmount>,
    compaction: Option<minicore_host_core::UsageAmount>,
) -> Vec<String> {
    let mut notes = Vec::new();
    if coverage.is_some()
        || [partial, compaction]
            .into_iter()
            .flatten()
            .any(|amount| amount.total_coverage.is_some())
    {
        notes.push(
            "— unknown · + known subtotal; some request totals were not reported.".to_owned(),
        );
    }
    for (label, amount) in [
        ("Failed / interrupted", partial),
        ("Compaction", compaction),
    ] {
        if let Some(amount) = amount {
            notes.push(format!(
                "{label}: {} tokens (separate from ordinary responses).",
                format_usage_total(amount.total, amount.total_coverage)
            ));
        }
    }
    notes
}

pub fn format_pct(value: Option<f64>) -> String {
    match value {
        Some(v) => format!("{v:.1}%"),
        None => "—".to_owned(),
    }
}

pub fn format_ttft(ms: Option<f64>) -> String {
    match ms {
        Some(v) if v >= 1_000.0 => format!("{:.2}s", v / 1_000.0),
        Some(v) => format!("{}ms", v.round() as u64),
        None => "—".to_owned(),
    }
}

pub fn format_speed(tok_s: Option<f64>) -> String {
    match tok_s {
        Some(v) => format!("{v:.1} tok/s"),
        None => "—".to_owned(),
    }
}

/// Compact decode speed for the bottom footer (`68.4t/s`, `68t/s`, `124t/s`).
pub fn format_compact_speed(tok_s: f64) -> String {
    if tok_s >= 99.95 {
        format!("{}t/s", tok_s.round() as u64)
    } else {
        trim_decimal(format!("{tok_s:.1}"), "t/s")
    }
}

pub fn format_session_rpm(rates: RateSummary) -> String {
    match (rates.active_rpm, rates.peak_rpm) {
        (Some(active), Some(peak)) => format!("{active:.1} / {peak}"),
        _ => "—".to_owned(),
    }
}

pub fn format_session_tpm(rates: RateSummary) -> String {
    match (rates.active_tpm, rates.peak_tpm) {
        (Some(active), Some(peak)) => format!(
            "{} / {}",
            format_rate_tokens(active.round() as u64),
            format_rate_tokens(peak)
        ),
        _ => "—".to_owned(),
    }
}

pub fn format_overall_peak_rpm(peak: Option<u64>) -> String {
    match peak {
        Some(v) => format!("{v} / min"),
        None => "—".to_owned(),
    }
}

pub fn format_overall_peak_tpm(peak: Option<u64>) -> String {
    match peak {
        Some(v) => format!("{} / m", format_compact_tokens(Some(v))),
        None => "—".to_owned(),
    }
}

/// Plain-text summary copied to the clipboard when pressing `c`.
pub fn format_session_summary_text(stats: &SessionStats) -> String {
    format_session_summary_text_scoped(stats, false)
}

/// Plain-text summary for the `/usage` `Session` tab; when `combined` is true
/// (`All (+N)`), the context window line stays explicitly labeled as the main
/// session's context window (matching the on-screen `MAIN CONTEXT WINDOW` header).
pub fn format_session_summary_text_scoped(stats: &SessionStats, combined: bool) -> String {
    let context_title = match (combined, stats.context.source) {
        (true, ContextOccupancySource::ExternalReported) => "Main Context Window (Reported)",
        (false, ContextOccupancySource::ExternalReported) => "Context Window (Reported)",
        (true, ContextOccupancySource::LastRequest) => "Main Context Window (Last Req)",
        (false, ContextOccupancySource::LastRequest) => "Context Window (Last Req)",
        (true, ContextOccupancySource::Unknown) => "Main Context Window",
        (false, ContextOccupancySource::Unknown) => "Context Window",
    };
    let context_value = stats
        .context
        .format_ratio(true)
        .or_else(|| {
            stats
                .context
                .used
                .map(|used| format_compact_tokens(Some(used)))
        })
        .unwrap_or_else(|| "—".to_owned());
    let mut lines = vec![
        "Usage (Session)".to_owned(),
        format!(
            "Tokens: total {} | input {} | output {} | cache read {} | cache write {}",
            format_usage_total(stats.tokens.total, stats.tokens.total_coverage),
            format_compact_tokens(stats.tokens.input),
            format_compact_tokens(stats.tokens.generated_output),
            format_compact_tokens(stats.tokens.cache_read),
            format_compact_tokens(stats.tokens.cache_write),
        ),
        format!(
            "Rates: RPM (A/P) {} | TPM (A/P) {} | avg TTFT {} | speed {} | cache hit {}",
            format_session_rpm(stats.rates),
            format_session_tpm(stats.rates),
            format_ttft(stats.rates.avg_ttft_ms),
            format_speed(stats.rates.speed_tok_s),
            format_pct(stats.tokens.cache_hit_pct),
        ),
        format!("{context_title}: {context_value}"),
        format!(
            "Messages: {} total (Inputs {}, Assistant {}, Tool {}, Err {})",
            super::message_total(stats.messages),
            stats.messages.user,
            stats.messages.assistant,
            stats.messages.tool,
            stats.messages.err,
        ),
    ];
    lines.extend(usage_notes(
        stats.tokens.total_coverage,
        stats.partial_usage,
        stats.compaction_usage,
    ));
    if !stats.models.is_empty() {
        lines.push("By Model:".to_owned());
        for m in &stats.models {
            lines.push(format!(
                "  {}  {}",
                m.label,
                format_usage_total(Some(m.tokens), m.total_coverage)
            ));
        }
    }
    if !stats.tools.is_empty() {
        lines.push("Top Tools:".to_owned());
        for t in &stats.tools {
            lines.push(format!("  {}  {}  {}% ok", t.name, t.calls, t.ok_pct));
        }
    }
    if let Some(f) = &stats.features {
        let model_desc = match f.model_api.as_deref() {
            Some(api) => format!("{} ({api})", f.model),
            None => f.model.clone(),
        };
        let outbound_part = match &f.outbound {
            Some(outbound) => format!(" | outbound {outbound}"),
            None => String::new(),
        };
        lines.push(format!(
            "Features: model {model_desc} | reasoning {} | web search {} | approval {}{outbound_part} | remote {} | storage {} | compaction {}",
            f.reasoning,
            f.web_search,
            f.approval,
            f.remote.as_deref().unwrap_or("off"),
            f.storage,
            f.compaction,
        ));
        let tools_list = if f.tools.is_empty() {
            "none".to_owned()
        } else {
            f.tools.join(", ")
        };
        lines.push(format!("Enabled Tools ({}): {tools_list}", f.tools.len()));
    }
    lines.join("\n")
}

/// Plain-text summary for the default Overall scope.
pub fn format_overall_summary_text(
    stats: &OverallStats,
    metric: UsageMetric,
    range: UsageRange,
) -> String {
    format_overall_summary_text_scoped(stats, metric, range, true)
}

pub(crate) fn format_overall_summary_text_scoped(
    stats: &OverallStats,
    metric: UsageMetric,
    range: UsageRange,
    include_delegated: bool,
) -> String {
    let scope = if include_delegated {
        "Main + tasks"
    } else {
        "Main only"
    };
    let mut lines = vec![
        format!(
            "Usage (Overall · {} · {scope} · Metric: {})",
            range.label(),
            metric.label()
        ),
        format!(
            "Tokens: total {} | input {} | output {} | cache read {} | cache write {}",
            format_usage_total(stats.tokens.total, stats.tokens.total_coverage),
            format_compact_tokens(stats.tokens.input),
            format_compact_tokens(stats.tokens.generated_output),
            format_compact_tokens(stats.tokens.cache_read),
            format_compact_tokens(stats.tokens.cache_write),
        ),
        format!(
            "Rates: peak RPM {} | peak TPM {} | avg TTFT {} | speed {} | cache hit {}",
            format_overall_peak_rpm(stats.rates.peak_rpm),
            format_overall_peak_tpm(stats.rates.peak_tpm),
            format_ttft(stats.rates.avg_ttft_ms),
            format_speed(stats.rates.speed_tok_s),
            format_pct(stats.tokens.cache_hit_pct),
        ),
        format!(
            "Activity: {} sessions · {}d streak · Today ({}): {} tok",
            stats.sessions_count,
            stats.streak_days,
            stats.active_hours.today_label,
            format_usage_total(
                stats.active_hours.today_tokens,
                stats.active_hours.today_total_coverage
            ),
        ),
    ];
    lines.extend(usage_notes(
        stats.tokens.total_coverage,
        stats.partial_usage,
        stats.compaction_usage,
    ));
    if !stats.models.is_empty() {
        lines.push("By Model:".to_owned());
        for m in &stats.models {
            lines.push(format!(
                "  {}  {}",
                m.label,
                format_usage_total(Some(m.tokens), m.total_coverage)
            ));
        }
    }
    if !stats.keys.is_empty() {
        lines.push("By Key / Provider:".to_owned());
        for k in &stats.keys {
            lines.push(format!(
                "  {}  {}  ({} reqs, {} sessions)",
                k.label,
                format_usage_total(Some(k.tokens), k.total_coverage),
                k.requests,
                k.sessions
            ));
        }
    }
    lines.join("\n")
}

fn format_rate_tokens(v: u64) -> String {
    if v < 1_000 {
        v.to_string()
    } else if v < 1_000_000 {
        let k = v as f64 / 1_000.0;
        if k >= 10.0 {
            format!("{}k", k.round() as u64)
        } else {
            trim_decimal(format!("{k:.1}"), "k")
        }
    } else {
        format!("{:.1}M", v as f64 / 1_000_000.0)
    }
}

fn trim_decimal(formatted: String, suffix: &str) -> String {
    format!(
        "{}{suffix}",
        formatted.strip_suffix(".0").unwrap_or(&formatted)
    )
}
