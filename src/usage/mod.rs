//! Pure `/usage` telemetry aggregation, rolling-window rates, heatmaps and plain-text export.
//!
//! No filesystem I/O or Host calls live here: callers feed native `HistoryRecordData`
//! slices and `SessionContextSnapshot` facts collected via `HostClient`.

mod compute;
mod format;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};

use jiff::Timestamp as JiffTimestamp;
use minicore_host_core::{
    HistoryItemData, HistoryRecordData, SessionContextSnapshot, UsageRangeKind,
};
use minicore_host_protocol::{AgentId, SessionId, SessionIdentity, Timestamp, TurnOutcome};
use minicore_host_runtime::model::Usage;
use minicore_host_runtime::tools::ToolResultOutcome;

pub use compute::{
    compute_overall_stats, compute_session_stats, overall_stats_from_host, quantile_thresholds,
    session_stats_from_host,
};
pub use format::{
    format_compact_tokens, format_cost, format_overall_peak_rpm, format_overall_peak_tpm,
    format_overall_summary_text, format_pct, format_session_rpm, format_session_summary_text,
    format_session_tpm, format_speed, format_ttft, segment_widths,
};

/// Active tab inside the `/usage` modal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageTab {
    #[default]
    Session,
    Overall,
}

impl UsageTab {
    pub fn toggle(self) -> Self {
        match self {
            Self::Session => Self::Overall,
            Self::Overall => Self::Session,
        }
    }
}

/// Heatmap metric selector on the `Overall` tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageMetric {
    #[default]
    Tokens,
    Cost,
    Sessions,
}

impl UsageMetric {
    pub fn next(self) -> Self {
        match self {
            Self::Tokens => Self::Cost,
            Self::Cost => Self::Sessions,
            Self::Sessions => Self::Tokens,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tokens => "Tokens",
            Self::Cost => "Cost",
            Self::Sessions => "Sessions",
        }
    }
}

/// Time range filter on the `Overall` tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UsageRange {
    #[default]
    AllTime,
    Year1,
    Days90,
    Days30,
    Days7,
}

impl UsageRange {
    pub fn next(self) -> Self {
        match self {
            Self::AllTime => Self::Days90,
            Self::Days90 => Self::Days30,
            Self::Days30 => Self::Days7,
            Self::Days7 => Self::Year1,
            Self::Year1 => Self::AllTime,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::AllTime => "All-Time",
            Self::Year1 => "1y",
            Self::Days90 => "90d",
            Self::Days30 => "30d",
            Self::Days7 => "7d",
        }
    }

    pub fn days(self) -> Option<i64> {
        match self {
            Self::AllTime => None,
            Self::Year1 => Some(365),
            Self::Days90 => Some(90),
            Self::Days30 => Some(30),
            Self::Days7 => Some(7),
        }
    }

    pub fn to_host_kind(self) -> UsageRangeKind {
        match self {
            Self::AllTime => UsageRangeKind::AllTime,
            Self::Year1 => UsageRangeKind::Year1,
            Self::Days90 => UsageRangeKind::Days90,
            Self::Days30 => UsageRangeKind::Days30,
            Self::Days7 => UsageRangeKind::Days7,
        }
    }
}

/// Active left-column breakdown on the `Overall` tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OverallPane {
    #[default]
    Models,
    Keys,
    Sessions,
}

impl OverallPane {
    pub fn next(self) -> Self {
        match self {
            Self::Models => Self::Keys,
            Self::Keys => Self::Sessions,
            Self::Sessions => Self::Models,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Models => "Models",
            Self::Keys => "Keys",
            Self::Sessions => "Sessions",
        }
    }
}

/// One completed model response reduced to numeric telemetry only (no text bodies).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestSample {
    pub position: u64,
    pub recorded_at_ms: i64,
    pub model: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub first_token_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub aborted: bool,
}

impl RequestSample {
    pub fn total_tokens(&self) -> Option<u64> {
        sum_optional([
            self.input_tokens,
            self.output_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
        ])
    }
}

/// Tool call totals for a single tool name.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ToolStat {
    pub calls: u64,
    pub ok: u64,
}

impl ToolStat {
    pub fn ok_pct(self) -> u64 {
        if self.calls == 0 {
            return 0;
        }
        ((self.ok.saturating_mul(100)) + (self.calls / 2)) / self.calls
    }
}

/// Four-category message breakdown for the `dsh`-style segmented bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MessageCounts {
    pub user: u64,
    pub assistant: u64,
    pub tool: u64,
    pub err: u64,
}

impl MessageCounts {
    pub fn total(self) -> u64 {
        self.user
            .saturating_add(self.assistant)
            .saturating_add(self.tool)
            .saturating_add(self.err)
    }

    pub fn as_array(self) -> [u64; 4] {
        [self.user, self.assistant, self.tool, self.err]
    }
}

/// Compact per-session rollup cached by `App` for instant tab/range/metric switching.
#[derive(Clone, Debug, Default)]
pub struct SessionRollup {
    pub requests: Vec<RequestSample>,
    pub llm_ok: u64,
    pub llm_failed: u64,
    pub messages: MessageCounts,
    pub tools: BTreeMap<String, ToolStat>,
    /// Activity timestamps seen in this session (UTC ms).
    pub activity_timestamps_ms: Vec<i64>,
    /// Exclusive end of contiguous history already counted from position zero.
    pub(crate) covered_through: u64,
    pub(crate) source: Option<SessionIdentity>,
    pub(crate) tokens: crate::transcript::TokenTotals,
    /// Only out-of-order positions above the frontier, not the whole history.
    seen_positions: BTreeSet<u64>,
}

impl SessionRollup {
    pub(crate) fn bind_source(&mut self, source: &SessionIdentity) {
        if self
            .source
            .as_ref()
            .is_some_and(|previous| previous != source)
        {
            *self = Self::default();
        }
        self.source = Some(source.clone());
    }

    #[cfg(test)]
    pub fn from_records(records: &[HistoryRecordData], fallback_model: Option<&str>) -> Self {
        let mut rollup = Self::default();
        rollup.ingest(records, fallback_model);
        rollup
    }

    /// Ingests native records deduplicated by Session-local `position`.
    pub fn ingest(&mut self, records: &[HistoryRecordData], fallback_model: Option<&str>) {
        let fallback = fallback_model.unwrap_or("unknown");
        for record in records {
            if record.position == self.covered_through {
                self.covered_through += 1;
                while self.seen_positions.remove(&self.covered_through) {
                    self.covered_through += 1;
                }
            } else if record.position < self.covered_through
                || !self.seen_positions.insert(record.position)
            {
                continue;
            }
            let recorded_ms = crate::ui::blocks::timestamp(record.recorded_at).as_millisecond();
            match &record.item {
                HistoryItemData::User { received_at, .. } => {
                    self.messages.user += 1;
                    self.activity_timestamps_ms.push(
                        crate::ui::blocks::timestamp(received_at.unwrap_or(record.recorded_at))
                            .as_millisecond(),
                    );
                }
                HistoryItemData::Assistant { response } => {
                    self.tokens.add(response.usage);
                    self.messages.assistant += 1;
                    self.llm_ok += 1;
                    self.activity_timestamps_ms.push(recorded_ms);
                    let model = response
                        .model
                        .as_ref()
                        .map(|m| m.as_str().to_owned())
                        .unwrap_or_else(|| fallback.to_owned());
                    let output_tokens = generated_output_tokens(response.usage);
                    self.requests.push(RequestSample {
                        position: record.position,
                        recorded_at_ms: recorded_ms,
                        model,
                        input_tokens: response.usage.input_tokens(),
                        output_tokens,
                        cache_read_tokens: response.usage.cache_read_tokens(),
                        cache_write_tokens: response.usage.cache_write_tokens(),
                        first_token_ms: response.timing.and_then(|t| t.first_token_ms),
                        duration_ms: response.timing.and_then(|t| t.duration_ms),
                        aborted: false,
                    });
                }
                HistoryItemData::Partial { .. } => {
                    self.messages.err += 1;
                }
                HistoryItemData::ToolResult { name, result, .. } => {
                    let stat = self.tools.entry(name.clone()).or_default();
                    stat.calls += 1;
                    if result.outcome == ToolResultOutcome::Success {
                        stat.ok += 1;
                        self.messages.tool += 1;
                    } else if result.outcome == ToolResultOutcome::Failed {
                        self.messages.err += 1;
                    } else {
                        self.messages.tool += 1;
                    }
                }
                HistoryItemData::TurnFinished { terminal } => {
                    // Retry attempts beyond 1 represent failed LLM calls; user cancellations
                    // are excluded from both failures and the success-rate denominator.
                    let retries: u64 = terminal
                        .model_attempts
                        .iter()
                        .map(|attempts| u64::from(attempts.saturating_sub(1)))
                        .sum();
                    self.llm_failed += retries;
                    if terminal.outcome == TurnOutcome::Failed {
                        self.llm_failed += 1;
                        self.messages.err += 1;
                    }
                }
                HistoryItemData::Summary { .. } | HistoryItemData::Compaction { .. } => {}
            }
        }
    }
}

/// Core token & cost KPIs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TokenSummary {
    pub total: Option<u64>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub cost: Option<f64>,
}

impl TokenSummary {
    pub fn cache_hit_pct(self) -> Option<f64> {
        let cache_read = self.cache_read?;
        let input = self.input.unwrap_or(0);
        let denom = input.saturating_add(cache_read);
        if denom == 0 {
            return None;
        }
        Some((cache_read as f64 / denom as f64) * 100.0)
    }
}

/// Throughput, latency and reliability KPIs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RateSummary {
    pub active_rpm: Option<f64>,
    pub peak_rpm: Option<u64>,
    pub active_tpm: Option<f64>,
    pub peak_tpm: Option<u64>,
    pub success_pct: Option<f64>,
    pub avg_ttft_ms: Option<f64>,
    pub speed_tok_s: Option<f64>,
}

/// Context window bar state (last-request prompt usage vs declared window).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContextUsage {
    pub used: Option<u64>,
    pub limit: Option<u64>,
    pub pct: Option<f64>,
}

impl ContextUsage {
    pub fn from_context(
        context: Option<&SessionContextSnapshot>,
        declared_window: Option<u64>,
    ) -> Self {
        let limit = context
            .and_then(|ctx| {
                ctx.data
                    .active_turn
                    .as_ref()
                    .map(|t| t.model.context_window)
            })
            .or(declared_window)
            .filter(|&w| w > 0);
        let used = context
            .and_then(|ctx| ctx.data.history.as_ref())
            .and_then(|hist| hist.latest_response.as_ref())
            .filter(|resp| !resp.covered_by_compaction)
            .and_then(|resp| {
                sum_optional([
                    resp.usage.input_tokens(),
                    resp.usage.cache_read_tokens(),
                    resp.usage.cache_write_tokens(),
                ])
            });
        let pct = match (used, limit) {
            (Some(u), Some(l)) if l > 0 => Some((u as f64 / l as f64) * 100.0),
            _ => None,
        };
        Self { used, limit, pct }
    }

    /// Formats context window occupancy consistently across `/usage` (`spaced = true`:
    /// `68.4k / 200k (34.2%)`, `— / 200k`) and the footer (`spaced = false`:
    /// `68.4k/200k (34.2%)`, `—/200k`).
    pub fn format_ratio(self, spaced: bool) -> Option<String> {
        let sep = if spaced { " / " } else { "/" };
        match (self.used, self.limit, self.pct) {
            (Some(u), Some(l), Some(p)) => Some(format!(
                "{}{sep}{} ({p:.1}%)",
                format_compact_tokens(Some(u)),
                format_compact_tokens(Some(l)),
            )),
            (None, Some(l), _) => Some(format!("—{sep}{}", format_compact_tokens(Some(l)))),
            _ => None,
        }
    }
}

/// Latest-request usage and declared context window occupancy, shared by `/usage`
/// and the bottom footer so both surfaces always report identical numbers.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CurrentRequestUsage {
    pub context: ContextUsage,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    /// True when the latest response was already covered by compaction (so
    /// context occupancy is intentionally shown as `—/limit`).
    pub covered_by_compaction: bool,
}

impl CurrentRequestUsage {
    pub fn from_context_and_fallback(
        context: Option<&SessionContextSnapshot>,
        declared_window: Option<u64>,
        fallback_usage: Option<minicore_host_runtime::model::Usage>,
    ) -> Self {
        let mut ctx = ContextUsage::from_context(context, declared_window);
        let latest = context
            .and_then(|c| c.data.history.as_ref())
            .and_then(|h| h.latest_response.as_ref());
        let covered_by_compaction = latest.is_some_and(|resp| resp.covered_by_compaction);
        let usage = match latest {
            Some(resp) if !resp.covered_by_compaction => Some(resp.usage),
            Some(_) => None,
            None => fallback_usage,
        };
        if ctx.used.is_none()
            && latest.is_none()
            && let Some(u) = usage
        {
            ctx.used = sum_optional([
                u.input_tokens(),
                u.cache_read_tokens(),
                u.cache_write_tokens(),
            ]);
            ctx.pct = match (ctx.used, ctx.limit) {
                (Some(used), Some(limit)) if limit > 0 => {
                    Some((used as f64 / limit as f64) * 100.0)
                }
                _ => None,
            };
        }
        let output = usage.and_then(generated_output_tokens);
        let cache_read = usage.and_then(|u| u.cache_read_tokens());
        Self {
            context: ctx,
            output,
            cache_read,
            covered_by_compaction,
        }
    }

    pub fn has_displayable_data(self) -> bool {
        self.context.used.is_some()
            || self.output.is_some()
            || self.cache_read.is_some()
            || (self.covered_by_compaction && self.context.limit.is_some())
    }
}

/// One row in `BY MODEL`.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRow {
    pub label: String,
    pub tokens: u64,
    pub share: f64,
    pub cost: Option<f64>,
}

/// One row in `TOP TOOLS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRow {
    pub name: String,
    pub calls: u64,
    pub ok_pct: u64,
}

/// Active native configuration & bound tools for the current Session shown in
/// the `/usage` `Session` tab.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionFeatures {
    pub model: String,
    pub model_api: Option<&'static str>,
    pub reasoning: String,
    pub web_search: String,
    pub web_search_active: bool,
    pub approval: String,
    pub approval_auto: bool,
    pub outbound: Option<String>,
    pub remote: Option<String>,
    pub storage: String,
    pub compaction: String,
    pub tools: Vec<String>,
}

/// Aggregated view model for the `Session` tab.
#[derive(Clone, Debug, Default)]
pub struct SessionStats {
    pub tokens: TokenSummary,
    pub rates: RateSummary,
    pub context: ContextUsage,
    pub messages: MessageCounts,
    pub models: Vec<ModelRow>,
    pub tools: Vec<ToolRow>,
    pub features: Option<SessionFeatures>,
}

/// One cell of the GitHub-style activity heatmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeatmapCell {
    /// Date after `today` (blank).
    Future,
    /// Quantile intensity 0..=4 (`· ░ ▒ ▓ █`).
    Level(u8),
}

/// Activity heatmap grid aligned to ISO weeks (Mon=0..Sun=6).
#[derive(Clone, Debug)]
pub struct HeatmapGrid {
    pub weeks: usize,
    /// `(column_index, "Jan".."Dec")` month headers.
    pub month_labels: Vec<(usize, &'static str)>,
    /// 7 rows (Mon..Sun), each of length `weeks`.
    pub rows: [Vec<HeatmapCell>; 7],
    pub has_data: bool,
}

/// Today's local 24-hour activity sparkline.
#[derive(Clone, Debug)]
pub struct ActiveHours {
    pub today_label: String,
    pub now_hour: u8,
    pub hourly_tokens: [u64; 24],
    pub today_tokens: Option<u64>,
    pub today_cost: Option<f64>,
}

impl ActiveHours {
    /// Returns the 8-level sparkline glyphs for hours `0..=now_hour`.
    pub fn sparkline_chars(&self) -> Vec<char> {
        const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        let upto = usize::from(self.now_hour).min(23);
        let max_val = self.hourly_tokens[..=upto]
            .iter()
            .copied()
            .max()
            .unwrap_or(0);
        (0..=upto)
            .map(|h| {
                let v = self.hourly_tokens[h];
                if max_val == 0 || v == 0 {
                    BARS[0]
                } else {
                    let idx = ((v as f64 / max_val as f64) * 7.0).round() as usize;
                    BARS[idx.min(7)]
                }
            })
            .collect()
    }
}

/// One row in `BY KEY · PROVIDER` (never contains secret key values).
#[derive(Clone, Debug, PartialEq)]
pub struct KeyRow {
    pub label: String,
    pub tokens: u64,
    pub share: f64,
    pub requests: u64,
    pub sessions: u64,
}

/// One row in `TOP SESSIONS` for direct jump-to-session navigation.
#[derive(Clone, Debug, PartialEq)]
pub struct TopSessionRow {
    pub agent_id: AgentId,
    pub session_id: SessionId,
    pub label: String,
    pub model: String,
    pub tokens: u64,
    pub share: f64,
    pub requests: u64,
    pub is_delegated: bool,
    pub ephemeral: bool,
}

/// Aggregated view model for the `Overall` tab.
#[derive(Clone, Debug)]
pub struct OverallStats {
    pub tokens: TokenSummary,
    pub rates: RateSummary,
    pub sessions_count: u64,
    pub main_sessions: u64,
    pub delegated_sessions: u64,
    pub active_days: u64,
    pub streak_days: u64,
    pub longest_streak: u64,
    pub heatmap: HeatmapGrid,
    pub models: Vec<ModelRow>,
    pub keys: Vec<KeyRow>,
    pub top_sessions: Vec<TopSessionRow>,
    pub active_hours: ActiveHours,
}

fn generated_output_tokens(usage: Usage) -> Option<u64> {
    let output = usage.output_tokens();
    let reasoning = usage.reasoning_tokens();
    output
        .or(reasoning)
        .map(|_| output.unwrap_or(0).saturating_add(reasoning.unwrap_or(0)))
}

fn sum_optional<const N: usize>(values: [Option<u64>; N]) -> Option<u64> {
    let mut any = false;
    let mut acc = 0u64;
    for value in values.into_iter().flatten() {
        any = true;
        acc = acc.saturating_add(value);
    }
    any.then_some(acc)
}

/// Converts a Host `Timestamp` to a `jiff::Timestamp`.
pub fn host_timestamp_to_jiff(ts: Timestamp) -> JiffTimestamp {
    crate::ui::blocks::timestamp(ts)
}
