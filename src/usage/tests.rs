use super::compute::{aggregate_rates, aggregate_tokens};
use super::*;
use jiff::ToSpan;
use jiff::tz::TimeZone;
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
