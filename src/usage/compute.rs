//! Host usage projections and view-specific heatmap layout.

use std::collections::HashMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp as JiffTimestamp, ToSpan};
use minicore_host_core::{SessionContextSnapshot, UsageQueryResult};

use super::{
    ActiveHours, ContextUsage, HeatmapCell, HeatmapGrid, KeyRow, ModelRow, OverallStats,
    RateSummary, SessionStats, TokenSummary, ToolRow, TopSessionRow, UsageMetric,
};

/// Projects exact/root-scoped Host facts into the Session layout.
pub fn session_stats_from_host(
    result: &UsageQueryResult,
    context: Option<&SessionContextSnapshot>,
    declared_window: Option<u64>,
) -> SessionStats {
    let (tokens, rates) = host_token_rates(result);
    let models = host_model_rows(result, 4);

    let tools = result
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
        partial_usage: result.partial_usage,
        compaction_usage: result.compaction_usage,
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

    let (tokens, rates) = host_token_rates(result);

    let mut heatmap_values: HashMap<Date, u64> = HashMap::new();
    for day in &result.daily {
        if let Ok(date) = day.date.parse::<Date>() {
            let value = match metric {
                UsageMetric::Tokens => day.total,
                UsageMetric::Sessions => day.sessions,
            };
            if value > 0 {
                heatmap_values.insert(date, value);
            }
        }
    }
    let mut heatmap = build_heatmap(today, weeks, &heatmap_values);
    if metric == UsageMetric::Tokens {
        let weekday = i64::from(today.weekday().to_monday_zero_offset());
        if let Ok(start) = today.checked_sub((weekday + ((weeks.max(1) - 1) * 7) as i64).days()) {
            for day in &result.daily {
                if day.total_coverage == Some(minicore_host_core::UsageTotalCoverage::Unknown)
                    && let Ok(date) = day.date.parse::<Date>()
                    && let Ok(span) = start.until(date)
                    && let Ok(days) = span.total(jiff::Unit::Day)
                    && days >= 0.0
                    && days < (weeks.max(1) * 7) as f64
                {
                    let offset = days as usize;
                    heatmap.rows[offset % 7][offset / 7] = HeatmapCell::Unknown;
                }
            }
        }
    }

    let models = host_model_rows(result, 3);

    let max_key_tokens = result.by_key.first().map(|k| k.total).unwrap_or(0);
    let keys: Vec<KeyRow> = result
        .by_key
        .iter()
        .take(5)
        .map(|k| KeyRow {
            label: k.key_profile.clone(),
            tokens: k.total,
            total_coverage: k.total_coverage,
            share: model_share(k.total, max_key_tokens),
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
                total_coverage: s.total_coverage,
                share: model_share(s.total, max_sess_tokens),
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
        today_total_coverage: result.today_total_coverage,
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
        partial_usage: result.partial_usage,
        compaction_usage: result.compaction_usage,
    }
}

fn host_token_rates(result: &UsageQueryResult) -> (TokenSummary, RateSummary) {
    let tokens = TokenSummary {
        total: result.tokens.total,
        input: result.tokens.input,
        output: result.tokens.generated_output,
        cache_read: result.tokens.cache_read,
        cache_write: result.tokens.cache_write,
        total_coverage: result.tokens.total_coverage,
        cache_hit_pct: result.tokens.cache_hit_pct,
    };
    let rates = RateSummary {
        active_rpm: result.rates.active_rpm,
        peak_rpm: result.rates.peak_rpm,
        active_tpm: result.rates.active_tpm,
        peak_tpm: result.rates.peak_tpm,
        avg_ttft_ms: result.rates.avg_ttft_ms,
        speed_tok_s: result.rates.speed_tok_s,
    };
    (tokens, rates)
}

fn host_model_rows(result: &UsageQueryResult, top_n: usize) -> Vec<ModelRow> {
    let mut suffix_counts: HashMap<&str, usize> = HashMap::new();
    for model in &result.by_model {
        *suffix_counts.entry(model_leaf(&model.model)).or_default() += 1;
    }
    let max = result.by_model.first().map_or(0, |model| model.total);
    let mut rows: Vec<_> = result
        .by_model
        .iter()
        .take(top_n)
        .map(|model| {
            let leaf = model_leaf(&model.model);
            let label = if suffix_counts[leaf] == 1 {
                leaf
            } else {
                &model.model
            };
            model_row(label.to_owned(), model.total, model.total_coverage, max)
        })
        .collect();
    if result.by_model.len() > top_n {
        let other = result.by_model[top_n..]
            .iter()
            .fold(0u64, |total, model| total.saturating_add(model.total));
        let tail = &result.by_model[top_n..];
        let coverage = if tail.iter().all(|model| {
            model.total_coverage == Some(minicore_host_core::UsageTotalCoverage::Unknown)
        }) {
            Some(minicore_host_core::UsageTotalCoverage::Unknown)
        } else if tail.iter().any(|model| model.total_coverage.is_some()) {
            Some(minicore_host_core::UsageTotalCoverage::Partial)
        } else {
            None
        };
        rows.push(model_row("other".to_owned(), other, coverage, max));
    }
    rows
}

fn model_leaf(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

fn model_row(
    label: String,
    tokens: u64,
    total_coverage: Option<minicore_host_core::UsageTotalCoverage>,
    max: u64,
) -> ModelRow {
    ModelRow {
        label,
        tokens,
        share: model_share(tokens, max),
        total_coverage,
    }
}

fn model_share(tokens: u64, max_tokens: u64) -> f64 {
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
