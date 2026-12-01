//! Session and overall usage aggregation, rolling rates, and heatmap computation.

use std::collections::{BTreeSet, HashMap};

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp as JiffTimestamp, ToSpan};
use minicore_host_core::{SessionContextSnapshot, UsageQueryResult};

use super::{
    ActiveHours, ContextUsage, HeatmapCell, HeatmapGrid, KeyRow, ModelRow, OverallStats,
    RateSummary, RequestSample, SessionRollup, SessionStats, TokenSummary, ToolRow, TopSessionRow,
    UsageMetric, UsageRange, sum_optional,
};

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

/// Projects a scoped Host `UsageQueryResult` (for a reclaimed ephemeral subagent
/// or a combined main+subagents rollup) into the exact same `SessionStats` shape.
pub fn session_stats_from_host(
    result: &UsageQueryResult,
    context: Option<&SessionContextSnapshot>,
    declared_window: Option<u64>,
) -> SessionStats {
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

    let mut suffix_counts: HashMap<&str, usize> = HashMap::new();
    for m in &result.by_model {
        let short = m.model.rsplit('/').next().unwrap_or(m.model.as_str());
        *suffix_counts.entry(short).or_default() += 1;
    }
    let max_model_tokens = result.by_model.first().map(|m| m.total).unwrap_or(0);
    let mut models = Vec::new();
    let top_n = 4usize;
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

    let mut tools: Vec<ToolRow> = result
        .by_tool
        .iter()
        .take(4)
        .map(|tool| {
            let ok_pct = tool
                .ok
                .saturating_mul(100)
                .saturating_add(tool.calls / 2)
                .checked_div(tool.calls)
                .map_or(100, |pct| pct.min(100));
            ToolRow {
                name: tool.name.clone(),
                calls: tool.calls,
                ok_pct,
            }
        })
        .collect();
    tools.truncate(4);

    SessionStats {
        tokens,
        rates,
        context: ContextUsage::from_context(context, declared_window),
        messages: super::MessageCounts {
            user: result.messages.user,
            assistant: result.messages.assistant,
            tool: result.messages.tool,
            err: result.messages.err,
        },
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

pub(super) fn aggregate_tokens(requests: &[RequestSample]) -> TokenSummary {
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

pub(super) fn aggregate_rates(
    requests: &[RequestSample],
    llm_ok: u64,
    llm_failed: u64,
) -> RateSummary {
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
