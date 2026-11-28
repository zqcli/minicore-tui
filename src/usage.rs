//! Pure `/usage` telemetry aggregation, rolling-window rates, heatmaps and plain-text export.
//!
//! No filesystem I/O or Host calls live here: callers feed native `HistoryRecordData`
//! slices and `SessionContextSnapshot` facts collected via `HostClient`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp as JiffTimestamp, ToSpan};
use minicore_host_core::{
    HistoryItemData, HistoryRecordData, SessionContextSnapshot, UsageQueryResult, UsageRangeKind,
};
use minicore_host_protocol::{AgentId, SessionId, Timestamp, TurnOutcome};
use minicore_host_runtime::model::Usage;
use minicore_host_runtime::tools::ToolResultOutcome;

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
    /// Earliest and latest activity timestamps seen in this session (UTC ms).
    pub activity_timestamps_ms: Vec<i64>,
    seen_positions: BTreeSet<u64>,
}

impl SessionRollup {
    pub fn from_records(records: &[HistoryRecordData], fallback_model: Option<&str>) -> Self {
        let mut rollup = Self::default();
        rollup.ingest(records, fallback_model);
        rollup
    }

    /// Ingests native records deduplicated by Session-local `position`.
    pub fn ingest(&mut self, records: &[HistoryRecordData], fallback_model: Option<&str>) {
        let fallback = fallback_model.unwrap_or("unknown");
        for record in records {
            if !self.seen_positions.insert(record.position) {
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

/// Computes `SessionStats` from one session's rollup and context facts.
pub fn compute_session_stats(
    rollup: &SessionRollup,
    context: Option<&SessionContextSnapshot>,
    declared_window: Option<u64>,
) -> SessionStats {
    let tokens = aggregate_tokens(&rollup.requests);
    let rates = aggregate_rates(&rollup.requests, rollup.llm_ok, rollup.llm_failed);
    let models = build_model_rows(&rollup.requests, 4, true);
    let mut tools: Vec<ToolRow> = rollup
        .tools
        .iter()
        .map(|(name, stat)| ToolRow {
            name: name.clone(),
            calls: stat.calls,
            ok_pct: stat.ok_pct(),
        })
        .collect();
    tools.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.name.cmp(&b.name)));
    tools.truncate(4);

    SessionStats {
        tokens,
        rates,
        context: ContextUsage::from_context(context, declared_window),
        messages: rollup.messages,
        models,
        tools,
        features: None,
    }
}

/// Computes `OverallStats` across all session rollups in the given timezone and reference time.
pub fn compute_overall_stats(
    rollups: &[&SessionRollup],
    metric: UsageMetric,
    range: UsageRange,
    weeks: usize,
    now: JiffTimestamp,
    tz: &TimeZone,
) -> OverallStats {
    let zoned_now = now.to_zoned(tz.clone());
    let today = zoned_now.date();
    let now_hour = zoned_now.hour().clamp(0, 23) as u8;
    let cutoff_date = range
        .days()
        .and_then(|d| today.checked_sub((d - 1).days()).ok());

    let mut filtered_requests: Vec<RequestSample> = Vec::new();
    let mut llm_ok: u64 = 0;
    let mut llm_failed: u64 = 0;
    let mut sessions_in_range: u64 = 0;

    let mut daily_tokens: HashMap<Date, u64> = HashMap::new();
    let mut daily_sessions: HashMap<Date, u64> = HashMap::new();
    let mut hourly_tokens = [0u64; 24];
    let mut today_has_tokens = false;
    let mut today_tokens_sum: u64 = 0;

    for rollup in rollups {
        let mut session_dates_all: BTreeSet<Date> = BTreeSet::new();
        let mut session_active_in_range = false;

        for &ts_ms in &rollup.activity_timestamps_ms {
            if let Some(z) = ms_to_zoned(ts_ms, tz) {
                let d = z.date();
                session_dates_all.insert(d);
                if cutoff_date.is_none_or(|c| d >= c) {
                    session_active_in_range = true;
                }
            }
        }

        let mut session_req_in_range = 0u64;
        for req in &rollup.requests {
            let Some(z) = ms_to_zoned(req.recorded_at_ms, tz) else {
                continue;
            };
            let d = z.date();
            session_dates_all.insert(d);
            let req_tok = req.total_tokens().unwrap_or(0);
            if req.total_tokens().is_some() {
                *daily_tokens.entry(d).or_default() += req_tok;
            }
            if d == today {
                let hour = z.hour().clamp(0, 23) as usize;
                hourly_tokens[hour] = hourly_tokens[hour].saturating_add(req_tok);
                if req.total_tokens().is_some() {
                    today_has_tokens = true;
                    today_tokens_sum = today_tokens_sum.saturating_add(req_tok);
                }
            }
            if cutoff_date.is_none_or(|c| d >= c) {
                filtered_requests.push(req.clone());
                session_req_in_range += 1;
                session_active_in_range = true;
            }
        }

        for d in session_dates_all {
            *daily_sessions.entry(d).or_default() += 1;
        }

        if session_active_in_range {
            sessions_in_range += 1;
            if cutoff_date.is_none() || session_req_in_range == rollup.requests.len() as u64 {
                llm_ok += rollup.llm_ok;
                llm_failed += rollup.llm_failed;
            } else {
                // Partial-range session: count requests inside the range as ok calls.
                llm_ok += session_req_in_range;
            }
        }
    }

    let tokens = aggregate_tokens(&filtered_requests);
    let rates = aggregate_rates(&filtered_requests, llm_ok, llm_failed);
    let models = build_model_rows(&filtered_requests, 3, true);

    let heatmap_values: HashMap<Date, u64> = match metric {
        UsageMetric::Tokens => daily_tokens.clone(),
        UsageMetric::Sessions => daily_sessions.clone(),
        UsageMetric::Cost => HashMap::new(),
    };
    let heatmap = build_heatmap(today, weeks, &heatmap_values);

    // Streak is based on any session/token activity up to today (or yesterday if today is quiet).
    let active_dates: BTreeSet<Date> = daily_sessions
        .iter()
        .filter(|&(_, &c)| c > 0)
        .map(|(&d, _)| d)
        .chain(
            daily_tokens
                .iter()
                .filter(|&(_, &v)| v > 0)
                .map(|(&d, _)| d),
        )
        .collect();
    let active_days = active_dates.len() as u64;
    let streak_days = compute_streak(today, &active_dates);

    let today_label = format!("{} {:02}", month_abbr(today.month()), today.day());
    let active_hours = ActiveHours {
        today_label,
        now_hour,
        hourly_tokens,
        today_tokens: today_has_tokens.then_some(today_tokens_sum),
        today_cost: None,
    };

    OverallStats {
        tokens,
        rates,
        sessions_count: sessions_in_range,
        main_sessions: sessions_in_range,
        delegated_sessions: 0,
        active_days,
        streak_days,
        longest_streak: streak_days,
        heatmap,
        models,
        keys: Vec::new(),
        top_sessions: Vec::new(),
        active_hours,
    }
}

/// Projects a native Host `UsageQueryResult` into `OverallStats` for rendering.
pub fn overall_stats_from_host(
    result: &UsageQueryResult,
    metric: UsageMetric,
    weeks: usize,
    now: JiffTimestamp,
    tz: &TimeZone,
) -> OverallStats {
    let today = result
        .today_date
        .parse::<Date>()
        .unwrap_or_else(|_| now.to_zoned(tz.clone()).date());

    let output = match (result.tokens.output, result.tokens.reasoning) {
        (None, None) => None,
        (o, r) => Some(o.unwrap_or(0).saturating_add(r.unwrap_or(0))),
    };
    let tokens = TokenSummary {
        total: result.tokens.total,
        input: result.tokens.input,
        output,
        cache_read: result.tokens.cache_read,
        cache_write: result.tokens.cache_write,
        cost: None,
    };
    let rates = RateSummary {
        active_rpm: result.rates.active_rpm,
        peak_rpm: result.rates.peak_rpm,
        active_tpm: result.rates.active_tpm,
        peak_tpm: result.rates.peak_tpm,
        success_pct: result.rates.success_pct,
        avg_ttft_ms: result.rates.avg_ttft_ms,
        speed_tok_s: result.rates.speed_tok_s,
    };

    let mut heatmap_values: HashMap<Date, u64> = HashMap::new();
    if metric != UsageMetric::Cost {
        for day in &result.daily {
            if let Ok(d) = day.date.parse::<Date>() {
                let v = match metric {
                    UsageMetric::Tokens => day.total,
                    UsageMetric::Sessions => day.sessions,
                    UsageMetric::Cost => 0,
                };
                if v > 0 {
                    heatmap_values.insert(d, v);
                }
            }
        }
    }
    let heatmap = build_heatmap(today, weeks, &heatmap_values);

    // Disambiguate bare model suffixes when multiple providers share the same leaf.
    let mut suffix_counts: HashMap<&str, usize> = HashMap::new();
    for m in &result.by_model {
        let short = m.model.rsplit('/').next().unwrap_or(m.model.as_str());
        *suffix_counts.entry(short).or_default() += 1;
    }
    let max_model_tokens = result.by_model.first().map(|m| m.total).unwrap_or(0);
    let mut models = Vec::new();
    let top_n = 3usize;
    if result.by_model.len() > top_n {
        let mut other = 0u64;
        for (idx, m) in result.by_model.iter().enumerate() {
            if idx < top_n {
                let short = m.model.rsplit('/').next().unwrap_or(m.model.as_str());
                let label = if suffix_counts.get(short).copied().unwrap_or(0) == 1 {
                    short.to_owned()
                } else {
                    m.model.clone()
                };
                models.push(ModelRow {
                    label,
                    tokens: m.total,
                    share: model_share(m.total, max_model_tokens, 0),
                    cost: None,
                });
            } else {
                other = other.saturating_add(m.total);
            }
        }
        models.push(ModelRow {
            label: "other".to_owned(),
            tokens: other,
            share: model_share(other, max_model_tokens, 0),
            cost: None,
        });
    } else {
        for m in &result.by_model {
            let short = m.model.rsplit('/').next().unwrap_or(m.model.as_str());
            let label = if suffix_counts.get(short).copied().unwrap_or(0) == 1 {
                short.to_owned()
            } else {
                m.model.clone()
            };
            models.push(ModelRow {
                label,
                tokens: m.total,
                share: model_share(m.total, max_model_tokens, 0),
                cost: None,
            });
        }
    }

    let max_key_tokens = result.by_key.first().map(|k| k.total).unwrap_or(0);
    let keys: Vec<KeyRow> = result
        .by_key
        .iter()
        .take(5)
        .map(|k| KeyRow {
            label: k.key_profile.clone(),
            tokens: k.total,
            share: model_share(k.total, max_key_tokens, 0),
            requests: k.requests,
            sessions: k.sessions,
        })
        .collect();

    let max_sess_tokens = result.top_sessions.first().map(|s| s.total).unwrap_or(0);
    let top_sessions: Vec<TopSessionRow> = result
        .top_sessions
        .iter()
        .take(8)
        .map(|s| {
            let raw_label = s
                .title
                .as_deref()
                .filter(|t| !t.trim().is_empty())
                .or_else(|| s.preview.as_deref().filter(|t| !t.trim().is_empty()));
            let short_id: String = s.session_id.as_str().chars().take(8).collect();
            let label = match raw_label {
                Some(text) => text.lines().next().unwrap_or(text).trim().to_owned(),
                None => format!("#{short_id}"),
            };
            let model = s
                .model
                .rsplit('/')
                .next()
                .unwrap_or(s.model.as_str())
                .to_owned();
            TopSessionRow {
                agent_id: s.agent_id.clone(),
                session_id: s.session_id.clone(),
                label,
                model,
                tokens: s.total,
                share: model_share(s.total, max_sess_tokens, 0),
                requests: s.requests,
                is_delegated: s.is_delegated,
                ephemeral: s.ephemeral,
            }
        })
        .collect();

    let today_label = if result.today_label.is_empty() {
        format!("{} {:02}", month_abbr(today.month()), today.day())
    } else {
        result.today_label.clone()
    };
    let active_hours = ActiveHours {
        today_label,
        now_hour: result.now_hour.min(23),
        hourly_tokens: result.hourly_tokens,
        today_tokens: result.today_tokens,
        today_cost: None,
    };

    OverallStats {
        tokens,
        rates,
        sessions_count: result.sessions_total,
        main_sessions: result.main_sessions,
        delegated_sessions: result.delegated_sessions,
        active_days: result.active_days,
        streak_days: result.current_streak,
        longest_streak: result.longest_streak,
        heatmap,
        models,
        keys,
        top_sessions,
        active_hours,
    }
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

pub fn format_cost(cost: Option<f64>) -> String {
    match cost {
        Some(c) => format!("${c:.2}"),
        None => "—".to_owned(),
    }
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
    let mut lines = vec![
        "Usage (Session)".to_owned(),
        format!(
            "Tokens: total {} | input {} | output {} | cache read {} | cache write {} | cost {}",
            format_compact_tokens(stats.tokens.total),
            format_compact_tokens(stats.tokens.input),
            format_compact_tokens(stats.tokens.output),
            format_compact_tokens(stats.tokens.cache_read),
            format_compact_tokens(stats.tokens.cache_write),
            format_cost(stats.tokens.cost),
        ),
        format!(
            "Rates: RPM (A/P) {} | TPM (A/P) {} | success {} | avg TTFT {} | speed {} | cache hit {}",
            format_session_rpm(stats.rates),
            format_session_tpm(stats.rates),
            format_pct(stats.rates.success_pct),
            format_ttft(stats.rates.avg_ttft_ms),
            format_speed(stats.rates.speed_tok_s),
            format_pct(stats.tokens.cache_hit_pct()),
        ),
        format!(
            "Context Window (Last Req): {} / {} ({})",
            format_compact_tokens(stats.context.used),
            format_compact_tokens(stats.context.limit),
            format_pct(stats.context.pct),
        ),
        format!(
            "Messages: {} total (User {}, Assistant {}, Tool {}, Err {})",
            stats.messages.total(),
            stats.messages.user,
            stats.messages.assistant,
            stats.messages.tool,
            stats.messages.err,
        ),
    ];
    if !stats.models.is_empty() {
        lines.push("By Model:".to_owned());
        for m in &stats.models {
            lines.push(format!(
                "  {}  {}  {}",
                m.label,
                format_compact_tokens(Some(m.tokens)),
                format_cost(m.cost)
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
        let model_desc = match f.model_api {
            Some(api) => format!("{} ({api})", f.model),
            None => f.model.clone(),
        };
        lines.push(format!(
            "Features: model {model_desc} | reasoning {} | web search {} | approval {} | remote {} | storage {} | compaction {}",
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

/// Plain-text summary for the `Overall` tab copied when pressing `c`.
pub fn format_overall_summary_text(
    stats: &OverallStats,
    metric: UsageMetric,
    range: UsageRange,
) -> String {
    let mut lines = vec![
        format!(
            "Usage (Overall · {} · Metric: {})",
            range.label(),
            metric.label()
        ),
        format!(
            "Tokens: total {} | input {} | output {} | cache read {} | cache write {} | cost {}",
            format_compact_tokens(stats.tokens.total),
            format_compact_tokens(stats.tokens.input),
            format_compact_tokens(stats.tokens.output),
            format_compact_tokens(stats.tokens.cache_read),
            format_compact_tokens(stats.tokens.cache_write),
            format_cost(stats.tokens.cost),
        ),
        format!(
            "Rates: peak RPM {} | peak TPM {} | success {} | avg TTFT {} | speed {} | cache hit {}",
            format_overall_peak_rpm(stats.rates.peak_rpm),
            format_overall_peak_tpm(stats.rates.peak_tpm),
            format_pct(stats.rates.success_pct),
            format_ttft(stats.rates.avg_ttft_ms),
            format_speed(stats.rates.speed_tok_s),
            format_pct(stats.tokens.cache_hit_pct()),
        ),
        format!(
            "Activity: {} sessions · {}d streak · Today ({}): {} tok · {}",
            stats.sessions_count,
            stats.streak_days,
            stats.active_hours.today_label,
            format_compact_tokens(stats.active_hours.today_tokens),
            format_cost(stats.active_hours.today_cost),
        ),
    ];
    if !stats.models.is_empty() {
        lines.push("By Model:".to_owned());
        for m in &stats.models {
            lines.push(format!(
                "  {}  {}  {}",
                m.label,
                format_compact_tokens(Some(m.tokens)),
                format_cost(m.cost)
            ));
        }
    }
    if !stats.keys.is_empty() {
        lines.push("By Key / Provider:".to_owned());
        for k in &stats.keys {
            lines.push(format!(
                "  {}  {}  ({} reqs, {} sessions)",
                k.label,
                format_compact_tokens(Some(k.tokens)),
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

fn aggregate_tokens(requests: &[RequestSample]) -> TokenSummary {
    let mut input: Option<u64> = None;
    let mut output: Option<u64> = None;
    let mut cache_read: Option<u64> = None;
    let mut cache_write: Option<u64> = None;
    for req in requests {
        add_opt(&mut input, req.input_tokens);
        add_opt(&mut output, req.output_tokens);
        add_opt(&mut cache_read, req.cache_read_tokens);
        add_opt(&mut cache_write, req.cache_write_tokens);
    }
    let total = sum_optional([input, output, cache_read, cache_write]);
    TokenSummary {
        total,
        input,
        output,
        cache_read,
        cache_write,
        cost: None,
    }
}

fn add_opt(target: &mut Option<u64>, add: Option<u64>) {
    if let Some(value) = add {
        *target = Some(target.unwrap_or(0).saturating_add(value));
    }
}

fn aggregate_rates(requests: &[RequestSample], llm_ok: u64, llm_failed: u64) -> RateSummary {
    let denom = llm_ok.saturating_add(llm_failed);
    let success_pct = (denom > 0).then(|| (llm_ok as f64 / denom as f64) * 100.0);

    if requests.is_empty() {
        return RateSummary {
            success_pct,
            ..RateSummary::default()
        };
    }

    // Active RPM / TPM over distinct active minutes (minutes containing >= 1 request).
    let mut active_minutes: BTreeSet<i64> = BTreeSet::new();
    let mut total_tokens_for_tpm = 0u64;
    let mut any_tokens = false;
    let mut timeline: Vec<(i64, u64)> = Vec::with_capacity(requests.len());

    let mut ttft_sum_ms = 0f64;
    let mut ttft_count = 0u64;
    let mut speed_tokens = 0u64;
    let mut speed_ms = 0u64;

    for req in requests {
        active_minutes.insert(req.recorded_at_ms.div_euclid(60_000));
        let tok = req.total_tokens().unwrap_or(0);
        if req.total_tokens().is_some() {
            any_tokens = true;
            total_tokens_for_tpm = total_tokens_for_tpm.saturating_add(tok);
        }
        timeline.push((req.recorded_at_ms, tok));

        if let Some(ttft) = req.first_token_ms.or(req.duration_ms) {
            ttft_sum_ms += ttft as f64;
            ttft_count += 1;
        }
        if !req.aborted
            && let Some(out) = req.output_tokens
            && out >= 10
            && let (Some(ft), Some(dur)) = (req.first_token_ms, req.duration_ms)
            && let Some(gen_ms) = dur.checked_sub(ft)
            && gen_ms > 0
        {
            speed_tokens = speed_tokens.saturating_add(out);
            speed_ms = speed_ms.saturating_add(gen_ms);
        }
    }

    let active_mins = active_minutes.len() as f64;
    let active_rpm = (active_mins > 0.0).then(|| requests.len() as f64 / active_mins);
    let active_tpm =
        (active_mins > 0.0 && any_tokens).then(|| total_tokens_for_tpm as f64 / active_mins);

    // Exact 60-second sliding window for Peak RPM / Peak TPM.
    timeline.sort_by_key(|&(ts, _)| ts);
    let mut left = 0usize;
    let mut window_tokens = 0u64;
    let mut peak_rpm = 0u64;
    let mut peak_tpm = 0u64;
    for right in 0..timeline.len() {
        let (ts_r, tok_r) = timeline[right];
        window_tokens = window_tokens.saturating_add(tok_r);
        while ts_r.saturating_sub(timeline[left].0) >= 60_000 {
            window_tokens = window_tokens.saturating_sub(timeline[left].1);
            left += 1;
        }
        let count = (right - left + 1) as u64;
        peak_rpm = peak_rpm.max(count);
        peak_tpm = peak_tpm.max(window_tokens);
    }

    RateSummary {
        active_rpm,
        peak_rpm: Some(peak_rpm),
        active_tpm,
        peak_tpm: any_tokens.then_some(peak_tpm),
        success_pct,
        avg_ttft_ms: (ttft_count > 0).then(|| ttft_sum_ms / ttft_count as f64),
        speed_tok_s: (speed_ms > 0).then(|| (speed_tokens as f64) / (speed_ms as f64 / 1_000.0)),
    }
}

fn build_model_rows(requests: &[RequestSample], top_n: usize, group_other: bool) -> Vec<ModelRow> {
    let mut by_model: HashMap<&str, u64> = HashMap::new();
    for req in requests {
        let tok = req.total_tokens().unwrap_or(0);
        *by_model.entry(req.model.as_str()).or_default() += tok;
    }
    if by_model.is_empty() {
        return Vec::new();
    }
    // Disambiguate bare suffixes when two providers expose the same model name.
    let mut suffix_counts: HashMap<&str, usize> = HashMap::new();
    for full in by_model.keys() {
        let short = full.rsplit('/').next().unwrap_or(full);
        *suffix_counts.entry(short).or_default() += 1;
    }

    let mut items: Vec<(String, u64)> = by_model
        .into_iter()
        .map(|(full, tokens)| {
            let short = full.rsplit('/').next().unwrap_or(full);
            let label = if suffix_counts.get(short).copied().unwrap_or(0) == 1 {
                short.to_owned()
            } else {
                full.to_owned()
            };
            (label, tokens)
        })
        .collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let grand_total: u64 = items.iter().map(|(_, t)| *t).sum();
    let max_tokens = items.first().map(|(_, t)| *t).unwrap_or(0);

    let mut rows = Vec::new();
    if group_other && items.len() > top_n {
        let mut other_tokens = 0u64;
        for (i, (label, tokens)) in items.into_iter().enumerate() {
            if i < top_n {
                rows.push(ModelRow {
                    label,
                    tokens,
                    share: model_share(tokens, max_tokens, grand_total),
                    cost: None,
                });
            } else {
                other_tokens = other_tokens.saturating_add(tokens);
            }
        }
        rows.push(ModelRow {
            label: "other".to_owned(),
            tokens: other_tokens,
            share: model_share(other_tokens, max_tokens, grand_total),
            cost: None,
        });
    } else {
        for (label, tokens) in items.into_iter().take(top_n) {
            rows.push(ModelRow {
                label,
                tokens,
                share: model_share(tokens, max_tokens, grand_total),
                cost: None,
            });
        }
    }
    rows
}

fn model_share(tokens: u64, max_tokens: u64, _grand_total: u64) -> f64 {
    if max_tokens == 0 {
        0.0
    } else {
        (tokens as f64 / max_tokens as f64).clamp(0.0, 1.0)
    }
}

fn build_heatmap(today: Date, weeks: usize, values: &HashMap<Date, u64>) -> HeatmapGrid {
    let weeks = weeks.max(1);
    let weekday_offset = i64::from(today.weekday().to_monday_zero_offset());
    let this_monday = today.checked_sub(weekday_offset.days()).unwrap_or(today);
    let start_monday = this_monday
        .checked_sub(((weeks - 1) as i64 * 7).days())
        .unwrap_or(this_monday);

    let mut raw_grid: [Vec<Option<u64>>; 7] = std::array::from_fn(|_| Vec::with_capacity(weeks));
    let mut non_zero: Vec<u64> = Vec::new();
    let mut month_labels: Vec<(usize, &'static str)> = Vec::new();
    let mut last_month: Option<i8> = None;

    for col in 0..weeks {
        let col_monday = start_monday
            .checked_add((col as i64 * 7).days())
            .unwrap_or(today);
        let month = col_monday.month();
        if last_month != Some(month) {
            month_labels.push((col, month_abbr(month)));
            last_month = Some(month);
        }

        for (row, grid_row) in raw_grid.iter_mut().enumerate() {
            let day = col_monday.checked_add((row as i64).days()).unwrap_or(today);
            if day > today {
                grid_row.push(None);
            } else {
                let v = values.get(&day).copied().unwrap_or(0);
                if v > 0 {
                    non_zero.push(v);
                }
                grid_row.push(Some(v));
            }
        }
    }

    non_zero.sort_unstable();
    let has_data = !non_zero.is_empty();
    let thresholds = quantile_thresholds(&non_zero);

    let rows: [Vec<HeatmapCell>; 7] = std::array::from_fn(|row| {
        raw_grid[row]
            .iter()
            .map(|cell| match cell {
                None => HeatmapCell::Future,
                Some(0) => HeatmapCell::Level(0),
                Some(v) => HeatmapCell::Level(bucket_level(*v, thresholds)),
            })
            .collect()
    });

    HeatmapGrid {
        weeks,
        month_labels,
        rows,
        has_data,
    }
}

/// Computes `(p25, p50, p75, p90)` over sorted positive values.
pub fn quantile_thresholds(sorted_nonzero: &[u64]) -> Option<(u64, u64, u64, u64)> {
    if sorted_nonzero.is_empty() {
        return None;
    }
    let at = |pct: f64| -> u64 {
        let last = sorted_nonzero.len() - 1;
        let idx = ((last as f64) * pct).round() as usize;
        sorted_nonzero[idx.min(last)]
    };
    Some((at(0.25), at(0.50), at(0.75), at(0.90)))
}

fn bucket_level(value: u64, thresholds: Option<(u64, u64, u64, u64)>) -> u8 {
    let Some((p25, p50, p75, p90)) = thresholds else {
        return 0;
    };
    if value == 0 {
        0
    } else if p25 == p90 {
        // Every active day had the exact same magnitude: show mid-high intensity.
        3
    } else if value > p75 {
        4
    } else if value > p50 {
        3
    } else if value > p25 {
        2
    } else {
        1
    }
}

fn compute_streak(today: Date, active_dates: &BTreeSet<Date>) -> u64 {
    let mut cursor = if active_dates.contains(&today) {
        today
    } else if let Ok(yesterday) = today.checked_sub(1.days())
        && active_dates.contains(&yesterday)
    {
        yesterday
    } else {
        return 0;
    };
    let mut streak = 0u64;
    while active_dates.contains(&cursor) {
        streak += 1;
        let Ok(prev) = cursor.checked_sub(1.days()) else {
            break;
        };
        cursor = prev;
    }
    streak
}

fn ms_to_zoned(ms: i64, tz: &TimeZone) -> Option<jiff::Zoned> {
    JiffTimestamp::from_millisecond(ms)
        .ok()
        .map(|ts| ts.to_zoned(tz.clone()))
}

fn month_abbr(month: i8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

/// Converts a Host `Timestamp` to a `jiff::Timestamp`.
pub fn host_timestamp_to_jiff(ts: Timestamp) -> JiffTimestamp {
    crate::ui::blocks::timestamp(ts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use minicore_host_core::{ModelResponseData, ToolResultData, TurnTerminalData};
    use minicore_host_runtime::model::{ModelFinishReason, ModelTiming};
    use minicore_host_runtime::tools::ToolOutput;

    #[allow(clippy::too_many_arguments)]
    fn sample_req(
        position: u64,
        ts_ms: i64,
        model: &str,
        input: Option<u64>,
        output: Option<u64>,
        cache_read: Option<u64>,
        cache_write: Option<u64>,
        first_token_ms: Option<u64>,
        duration_ms: Option<u64>,
    ) -> RequestSample {
        RequestSample {
            position,
            recorded_at_ms: ts_ms,
            model: model.to_owned(),
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            first_token_ms,
            duration_ms,
            aborted: false,
        }
    }

    #[test]
    fn token_totals_and_cache_hit_handle_missing_fields_without_fabricating_zeros() {
        let empty = aggregate_tokens(&[]);
        assert_eq!(empty.total, None);
        assert_eq!(empty.cache_hit_pct(), None);
        assert_eq!(format_compact_tokens(empty.total), "—");
        assert_eq!(format_cost(empty.cost), "—");

        let reqs = vec![
            sample_req(
                1,
                1_000,
                "anthropic/sonnet-4-5",
                Some(20_000),
                Some(8_000),
                Some(80_000),
                Some(12_000),
                Some(1_000),
                Some(3_000),
            ),
            sample_req(
                2,
                2_000,
                "anthropic/sonnet-4-5",
                Some(4_800),
                Some(400),
                Some(68_600),
                Some(400),
                None,
                None,
            ),
        ];
        let summary = aggregate_tokens(&reqs);
        assert_eq!(summary.input, Some(24_800));
        assert_eq!(summary.output, Some(8_400));
        assert_eq!(summary.cache_read, Some(148_600));
        assert_eq!(summary.cache_write, Some(12_400));
        assert_eq!(summary.total, Some(194_200));
        let hit = summary.cache_hit_pct().unwrap();
        assert!((hit - 85.6978).abs() < 0.01, "hit={hit}");
    }

    #[test]
    fn active_rpm_excludes_idle_minutes_and_peak_uses_sliding_60s_window() {
        // Two bursts separated by 30 idle minutes; burst 2 spans a calendar-minute boundary
        // (at 30:50, 30:55, 31:10, 31:20 -> 4 requests within 30s -> peak RPM = 4!).
        let base = 1_700_000_040_000i64; // arbitrary aligned baseline
        let m0 = base - (base % 60_000);
        let reqs = vec![
            sample_req(
                1,
                m0 + 5_000,
                "m",
                Some(1_000),
                Some(500),
                None,
                None,
                None,
                None,
            ),
            sample_req(
                2,
                m0 + 30 * 60_000 + 50_000,
                "m",
                Some(2_000),
                Some(500),
                None,
                None,
                None,
                None,
            ),
            sample_req(
                3,
                m0 + 30 * 60_000 + 55_000,
                "m",
                Some(2_000),
                Some(500),
                None,
                None,
                None,
                None,
            ),
            sample_req(
                4,
                m0 + 31 * 60_000 + 10_000,
                "m",
                Some(2_000),
                Some(500),
                None,
                None,
                None,
                None,
            ),
            sample_req(
                5,
                m0 + 31 * 60_000 + 20_000,
                "m",
                Some(2_000),
                Some(500),
                None,
                None,
                None,
                None,
            ),
        ];
        let rates = aggregate_rates(&reqs, 5, 0);
        // Active minutes: m0, m0+30m, m0+31m => 3 active minutes, 5 requests => 5/3 = 1.6667 RPM.
        assert!((rates.active_rpm.unwrap() - (5.0 / 3.0)).abs() < 1e-6);
        assert_eq!(rates.peak_rpm, Some(4));
        // Sliding window peak tokens = 4 * 2500 = 10_000.
        assert_eq!(rates.peak_tpm, Some(10_000));
    }

    #[test]
    fn success_rate_excludes_user_aborted_and_counts_retries_and_failures() {
        let ts = Timestamp::from_unix_milliseconds(1_700_000_000_000).unwrap();
        let records = vec![
            HistoryRecordData {
                position: 0,
                recorded_at: ts,
                turn_id: None,
                response_index: Some(0),
                delegations: Vec::new(),
                item: HistoryItemData::Assistant {
                    response: ModelResponseData {
                        model: Some("p/sonnet-4-5".parse().unwrap()),
                        content: Vec::new(),
                        finish_reason: ModelFinishReason::Stop,
                        usage: Usage::new(100, 50, 0),
                        timing: Some(ModelTiming {
                            first_token_ms: Some(500),
                            duration_ms: Some(1_500),
                        }),
                    },
                },
            },
            // Turn succeeded after 1 retry (model_attempts = [2] => 1 failed attempt).
            HistoryRecordData {
                position: 1,
                recorded_at: ts,
                turn_id: None,
                response_index: None,
                delegations: Vec::new(),
                item: HistoryItemData::TurnFinished {
                    terminal: TurnTerminalData {
                        finished_at: ts,
                        requests: 1,
                        tool_rounds: 0,
                        model_attempts: vec![2],
                        outcome: TurnOutcome::Completed,
                        reason: None,
                    },
                },
            },
            // User-aborted turn: MUST NOT count as failure or inflate denominator.
            HistoryRecordData {
                position: 2,
                recorded_at: ts,
                turn_id: None,
                response_index: None,
                delegations: Vec::new(),
                item: HistoryItemData::TurnFinished {
                    terminal: TurnTerminalData {
                        finished_at: ts,
                        requests: 0,
                        tool_rounds: 0,
                        model_attempts: vec![1],
                        outcome: TurnOutcome::Cancelled,
                        reason: None,
                    },
                },
            },
            // Tool calls: 1 ok, 1 failed.
            HistoryRecordData {
                position: 3,
                recorded_at: ts,
                turn_id: None,
                response_index: Some(0),
                delegations: Vec::new(),
                item: HistoryItemData::ToolResult {
                    tool_call_id: "c1".to_owned().into(),
                    name: "bash".into(),
                    result: ToolResultData {
                        outcome: ToolResultOutcome::Success,
                        output: ToolOutput::new("ok").unwrap(),
                    },
                },
            },
            HistoryRecordData {
                position: 4,
                recorded_at: ts,
                turn_id: None,
                response_index: Some(0),
                delegations: Vec::new(),
                item: HistoryItemData::ToolResult {
                    tool_call_id: "c2".to_owned().into(),
                    name: "bash".into(),
                    result: ToolResultData {
                        outcome: ToolResultOutcome::Failed,
                        output: ToolOutput::new("err").unwrap(),
                    },
                },
            },
        ];
        let rollup = SessionRollup::from_records(&records, None);
        let stats = compute_session_stats(&rollup, None, None);
        // 1 ok, 1 retry failure => 50.0%
        assert!((stats.rates.success_pct.unwrap() - 50.0).abs() < 1e-6);
        assert_eq!(stats.rates.avg_ttft_ms, Some(500.0));
        // 50 output tokens over 1.0s generation => 50.0 tok/s
        assert!((stats.rates.speed_tok_s.unwrap() - 50.0).abs() < 1e-6);
        assert_eq!(stats.tools.len(), 1);
        assert_eq!(stats.tools[0].name, "bash");
        assert_eq!(stats.tools[0].calls, 2);
        assert_eq!(stats.tools[0].ok_pct, 50);
    }

    #[test]
    fn speed_excludes_short_outputs_under_10_tokens_and_aborted_samples() {
        let mut aborted = sample_req(
            1,
            1_000,
            "m",
            Some(10),
            Some(100),
            None,
            None,
            Some(200),
            Some(1_200),
        );
        aborted.aborted = true;
        let tiny = sample_req(
            2,
            2_000,
            "m",
            Some(10),
            Some(9),
            None,
            None,
            Some(200),
            Some(1_200),
        );
        let rates = aggregate_rates(&[aborted, tiny], 2, 0);
        assert_eq!(rates.speed_tok_s, None);
        // TTFT still averages valid timing samples.
        assert_eq!(rates.avg_ttft_ms, Some(200.0));
    }

    #[test]
    fn dsh_segmented_bar_preserves_exact_width_and_minimum_one_cell_for_nonzero() {
        let widths = segment_widths([1, 100, 1000, 1], 72);
        assert_eq!(widths.iter().sum::<usize>(), 72);
        assert!(widths[0] >= 1);
        assert!(widths[3] >= 1);

        let with_zero = segment_widths([18, 34, 86, 0], 72);
        assert_eq!(with_zero.iter().sum::<usize>(), 72);
        assert_eq!(with_zero[3], 0);
    }

    #[test]
    fn heatmap_quantile_bucketing_streak_and_active_hours_work_deterministically() {
        let tz = TimeZone::UTC;
        let now = "2026-11-28T10:30:00Z".parse::<JiffTimestamp>().unwrap();
        let today = now.to_zoned(tz.clone()).date();

        let mut rollup = SessionRollup::default();
        // 5 consecutive days ending today with distinct token magnitudes.
        for (i, tok) in [100u64, 500, 1_500, 5_000, 20_000].into_iter().enumerate() {
            let day = today.checked_sub((4 - i as i64).days()).unwrap();
            let ts = day
                .at(9, 0, 0, 0)
                .to_zoned(tz.clone())
                .unwrap()
                .timestamp()
                .as_millisecond();
            rollup.requests.push(sample_req(
                i as u64,
                ts,
                "p/sonnet-4-5",
                Some(tok),
                Some(0),
                None,
                None,
                None,
                None,
            ));
            rollup.activity_timestamps_ms.push(ts);
            rollup.llm_ok += 1;
        }
        let overall = compute_overall_stats(
            &[&rollup],
            UsageMetric::Tokens,
            UsageRange::AllTime,
            24,
            now,
            &tz,
        );
        assert_eq!(overall.streak_days, 5);
        assert_eq!(overall.sessions_count, 1);
        assert_eq!(overall.heatmap.weeks, 24);
        assert!(overall.heatmap.has_data);
        assert_eq!(overall.active_hours.now_hour, 10);
        assert_eq!(overall.active_hours.today_label, "Nov 28");
        assert_eq!(overall.active_hours.sparkline_chars().len(), 11);
        assert_eq!(overall.active_hours.today_tokens, Some(20_000));
    }
}
