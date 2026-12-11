//! Presentation of authoritative Host usage, context facts, heatmaps and text export.
//!
//! No filesystem I/O or Host calls live here: callers feed typed `usage.query`
//! snapshots and `SessionContextSnapshot` facts collected via `HostClient`.

mod compute;
mod format;
#[cfg(test)]
mod tests;

use jiff::Timestamp as JiffTimestamp;
use minicore_host_core::{
    ContextOccupancySource, SessionContextSnapshot, UsageAmount, UsageRangeKind, UsageScope,
    UsageTotalCoverage,
};
use minicore_host_protocol::{AgentId, SessionId, Timestamp};

pub use compute::{overall_stats_from_host, quantile_thresholds, session_stats_from_host};
pub use format::{
    format_compact_speed, format_compact_tokens, format_overall_peak_rpm, format_overall_peak_tpm,
    format_overall_summary_text, format_pct, format_session_rpm, format_session_summary_text,
    format_session_summary_text_scoped, format_session_tpm, format_speed, format_ttft,
    format_usage_breakdown, format_usage_total, segment_widths, usage_notes, usage_scope_label,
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
    Sessions,
}

impl UsageMetric {
    pub fn next(self) -> Self {
        match self {
            Self::Tokens => Self::Sessions,
            Self::Sessions => Self::Tokens,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tokens => "Tokens",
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

/// Host token counters and completeness. Missing differs from reported zero.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TokenSummary {
    pub total: Option<u64>,
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub total_coverage: Option<UsageTotalCoverage>,
    pub cache_hit_pct: Option<f64>,
}

/// Throughput, latency and reliability KPIs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RateSummary {
    pub active_rpm: Option<f64>,
    pub peak_rpm: Option<u64>,
    pub active_tpm: Option<f64>,
    pub peak_tpm: Option<u64>,
    pub avg_ttft_ms: Option<f64>,
    pub speed_tok_s: Option<f64>,
}

/// Context window occupancy and the source of the used token count.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextUsage {
    pub used: Option<u64>,
    pub limit: Option<u64>,
    pub pct: Option<f64>,
    pub source: ContextOccupancySource,
}

impl Default for ContextUsage {
    fn default() -> Self {
        Self::new(None, None, ContextOccupancySource::Unknown)
    }
}

impl ContextUsage {
    pub fn from_context(
        context: Option<&SessionContextSnapshot>,
        declared_window: Option<u64>,
    ) -> Self {
        let active_turn = context.and_then(|ctx| ctx.data.active_turn.as_ref());
        let model_window = active_turn.map(|turn| turn.model.context_window);
        if let Some(occupancy) = context.and_then(|ctx| ctx.data.occupancy.as_ref()) {
            let limit = occupancy
                .window_tokens
                .or(model_window)
                .or(declared_window)
                .filter(|&w| w > 0);
            return Self::new(occupancy.used_tokens, limit, occupancy.source);
        }

        let limit = active_turn
            .and_then(|t| t.context_window_tokens.filter(|&w| w > 0))
            .or(model_window)
            .or(declared_window)
            .filter(|&w| w > 0);
        if let Some(used) = active_turn.and_then(|turn| turn.context_used_tokens) {
            Self::new(Some(used), limit, ContextOccupancySource::ExternalReported)
        } else if let Some(used) = current_single_request_response(context)
            .filter(|response| response.valid_for_current_context)
            .and_then(|response| response.prompt_tokens)
        {
            Self::new(Some(used), limit, ContextOccupancySource::LastRequest)
        } else {
            Self::new(None, limit, ContextOccupancySource::Unknown)
        }
    }

    pub fn with_live(
        self,
        live: Option<&crate::app::LiveTurn>,
        declared_window: Option<u64>,
    ) -> Self {
        let Some(live) = live else {
            return self;
        };
        let Some(used) = live.state.context_used_tokens else {
            return self;
        };
        let limit = live
            .state
            .context_window_tokens
            .filter(|&w| w > 0)
            .or(self.limit)
            .or(declared_window)
            .filter(|&w| w > 0);
        Self::new(Some(used), limit, ContextOccupancySource::ExternalReported)
    }

    fn new(used: Option<u64>, limit: Option<u64>, source: ContextOccupancySource) -> Self {
        let pct = used.zip(limit).map(|(u, l)| (u as f64 / l as f64) * 100.0);
        Self {
            used,
            limit,
            pct,
            source,
        }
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
    pub fn from_context(
        context: Option<&SessionContextSnapshot>,
        declared_window: Option<u64>,
    ) -> Self {
        let latest = current_single_request_response(context);
        Self {
            context: ContextUsage::from_context(context, declared_window),
            output: latest.and_then(|response| response.generated_tokens),
            cache_read: latest.and_then(|response| response.usage.cache_read_tokens()),
            covered_by_compaction: context
                .and_then(|ctx| ctx.data.history.as_ref())
                .and_then(|history| history.latest_response.as_ref())
                .is_some_and(|response| {
                    response.covered_by_compaction || response.predates_compaction
                }),
        }
    }

    pub fn with_live(
        mut self,
        live: Option<&crate::app::LiveTurn>,
        declared_window: Option<u64>,
    ) -> Self {
        self.context = self.context.with_live(live, declared_window);
        self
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
    pub total_coverage: Option<UsageTotalCoverage>,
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
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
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
    pub partial_usage: Option<UsageAmount>,
    pub compaction_usage: Option<UsageAmount>,
}

/// One cell of the GitHub-style activity heatmap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeatmapCell {
    /// Date after `today` (blank).
    Future,
    /// A request was recorded but its total is unknown.
    Unknown,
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
    pub today_total_coverage: Option<UsageTotalCoverage>,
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
    pub total_coverage: Option<UsageTotalCoverage>,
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
    pub total_coverage: Option<UsageTotalCoverage>,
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
    pub partial_usage: Option<UsageAmount>,
    pub compaction_usage: Option<UsageAmount>,
}

fn current_single_request_response(
    context: Option<&SessionContextSnapshot>,
) -> Option<&minicore_host_core::ContextResponseUsage> {
    let context = context?;
    let response = context.data.history.as_ref()?.latest_response.as_ref()?;
    let model = context
        .data
        .active_turn
        .as_ref()
        .map(|turn| turn.model.model.as_str())
        .unwrap_or(context.data.model.as_str());
    (response.scope == UsageScope::SingleRequest
        && !response.covered_by_compaction
        && response.model.as_str() == model
        && (context.data.occupancy.is_none() || response.valid_for_current_context))
        .then_some(response)
}

/// Decode speed (`tok/s`) for the latest complete single-request response,
/// matching Host `usage.query`'s `speed_tok_s` formula (`generated >= 10`
/// and `duration_ms > first_token_ms`). Returns `None` if the model no longer
/// matches, timing is absent, or generation was too short to measure reliably.
pub fn latest_response_speed_tok_s(
    metrics: &crate::transcript::LatestResponseMetrics,
    active_model: Option<&str>,
) -> Option<f64> {
    if metrics.scope != UsageScope::SingleRequest {
        return None;
    }
    if let (Some(resp_model), Some(active)) = (metrics.model.as_deref(), active_model)
        && resp_model != active
    {
        return None;
    }
    let generated = metrics
        .generated_tokens
        .or_else(|| metrics.usage.provider_output_tokens())
        .or_else(|| {
            metrics
                .usage
                .output_tokens()?
                .checked_add(metrics.usage.reasoning_tokens()?)
        })?;
    if generated < 10 {
        return None;
    }
    let timing = metrics.timing?;
    let gen_ms = timing.duration_ms?.checked_sub(timing.first_token_ms?)?;
    (gen_ms > 0).then(|| generated as f64 / (gen_ms as f64 / 1_000.0))
}

/// Converts a Host `Timestamp` to a `jiff::Timestamp`.
pub fn host_timestamp_to_jiff(ts: Timestamp) -> JiffTimestamp {
    crate::ui::blocks::timestamp(ts)
}
