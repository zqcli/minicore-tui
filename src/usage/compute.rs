//! Host usage projections and view-specific heatmap layout.

use std::collections::HashMap;

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp as JiffTimestamp, ToSpan};
use minicore_host_core::{SessionContextSnapshot, UsageQueryResult, UsageTotalCoverage};

use super::{
    ActiveHours, ContextUsage, HeatmapCell, HeatmapGrid, KeyRow, ModelRow, OverallStats,
    SessionStats, ToolRow, TopSessionRow, UsageMetric,
};

/// Projects exact/root-scoped Host facts into the Session layout.
pub fn session_stats_from_host(
    result: &UsageQueryResult,
    context: Option<&SessionContextSnapshot>,
    declared_window: Option<u64>,
) -> SessionStats {
    session_stats_with_context(result, ContextUsage::from_context(context, declared_window))
}

pub(crate) fn session_stats_with_context(
    result: &UsageQueryResult,
    context: ContextUsage,
) -> SessionStats {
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
        tokens: result.tokens,
        rates: result.rates,
        context,
        context_unavailable: false,
        messages: result.messages,
        models,
        tools,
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
                if day.total_coverage == Some(UsageTotalCoverage::Unknown)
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

    const TOP_KEYS: usize = 5;
    let max_key_tokens = result
        .by_key
        .iter()
        .take(TOP_KEYS)
        .filter_map(|k| known_total(k.total, k.total_coverage))
        .max()
        .unwrap_or(0);
    let keys: Vec<KeyRow> = result
        .by_key
        .iter()
        .take(TOP_KEYS)
        .map(|k| KeyRow {
            label: k.key_profile.clone(),
            tokens: k.total,
            total_coverage: k.total_coverage,
            share: share(k.total, k.total_coverage, max_key_tokens),
            requests: k.requests,
        })
        .collect();

    let max_sess_tokens = result
        .top_sessions
        .iter()
        .take(8)
        .filter_map(|s| known_total(s.total, s.total_coverage))
        .max()
        .unwrap_or(0);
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
            let label = match raw_label {
                Some(text) => text.lines().next().unwrap_or(text).trim().to_owned(),
                None => {
                    let short_id: String = s.session_id.as_str().chars().take(8).collect();
                    format!("#{short_id}")
                }
            };
            TopSessionRow {
                label,
                tokens: s.total,
                total_coverage: s.total_coverage,
                share: share(s.total, s.total_coverage, max_sess_tokens),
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
        tokens: result.tokens,
        rates: result.rates,
        sessions_count: result.sessions_total,
        main_sessions: result.main_sessions,
        delegated_sessions: result.delegated_sessions,
        streak_days: result.current_streak,
        heatmap,
        models,
        keys,
        top_sessions,
        active_hours,
        partial_usage: result.partial_usage,
        compaction_usage: result.compaction_usage,
    }
}

fn host_model_rows(result: &UsageQueryResult, top_n: usize) -> Vec<ModelRow> {
    let mut suffix_counts: HashMap<&str, usize> = HashMap::new();
    for model in &result.by_model {
        *suffix_counts.entry(model_leaf(&model.model)).or_default() += 1;
    }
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
            model_row(label.to_owned(), model.total, model.total_coverage)
        })
        .collect();
    if result.by_model.len() > top_n {
        let other = result.by_model[top_n..]
            .iter()
            .filter_map(|model| known_total(model.total, model.total_coverage))
            .fold(0u64, u64::saturating_add);
        let tail = &result.by_model[top_n..];
        let coverage = if tail
            .iter()
            .all(|model| model.total_coverage == Some(UsageTotalCoverage::Unknown))
        {
            Some(UsageTotalCoverage::Unknown)
        } else if tail.iter().any(|model| model.total_coverage.is_some()) {
            Some(UsageTotalCoverage::Partial)
        } else {
            None
        };
        rows.push(model_row("other".to_owned(), other, coverage));
    }
    let max = rows
        .iter()
        .filter_map(|row| known_total(row.tokens, row.total_coverage))
        .max()
        .unwrap_or(0);
    for row in &mut rows {
        row.share = share(row.tokens, row.total_coverage, max);
    }
    rows
}

fn model_leaf(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

fn model_row(label: String, tokens: u64, total_coverage: Option<UsageTotalCoverage>) -> ModelRow {
    ModelRow {
        label,
        tokens,
        share: None,
        total_coverage,
    }
}

fn known_total(tokens: u64, coverage: Option<UsageTotalCoverage>) -> Option<u64> {
    (coverage != Some(UsageTotalCoverage::Unknown)).then_some(tokens)
}

fn share(tokens: u64, coverage: Option<UsageTotalCoverage>, max: u64) -> Option<f64> {
    known_total(tokens, coverage).map(|value| value as f64 / max.max(1) as f64)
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
