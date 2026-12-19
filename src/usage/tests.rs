use super::*;
use minicore_host_core::{UsageQueryResult, UsageTotalCoverage};

#[test]
fn host_usage_projection_preserves_unknown_zero_and_partial_totals() {
    let mut result = UsageQueryResult::default();
    let missing = session_stats_from_host(&result, None, None);
    assert_eq!(
        format_usage_total(missing.tokens.total, missing.tokens.total_coverage),
        "—"
    );
    assert_eq!(missing.tokens.generated_output, None);
    result.tokens.total = Some(0);
    result.tokens.generated_output = Some(0);
    let zero = session_stats_from_host(&result, None, None);
    assert_eq!(
        format_usage_total(zero.tokens.total, zero.tokens.total_coverage),
        "0"
    );
    assert_eq!(zero.tokens.generated_output, Some(0));
    result.tokens.total = Some(4_200);
    result.tokens.total_coverage = Some(UsageTotalCoverage::Partial);
    result.tokens.output = Some(12);
    result.tokens.reasoning = Some(5);
    result.tokens.generated_output = None;
    result.tokens.cache_hit_pct = Some(72.5);
    let partial = session_stats_from_host(&result, None, None);
    assert_eq!(
        format_usage_total(partial.tokens.total, partial.tokens.total_coverage),
        "4.2k+"
    );
    assert_eq!(
        partial.tokens.generated_output, None,
        "do not infer complete generated count from incomplete parts"
    );
    assert_eq!(
        partial.tokens.cache_hit_pct,
        Some(72.5),
        "Host owns denominator provenance"
    );
    result.tokens.total_coverage = Some(UsageTotalCoverage::Unknown);
    assert_eq!(
        format_usage_total(result.tokens.total, result.tokens.total_coverage),
        "—"
    );
}

#[test]
fn usage_projection_keeps_partial_and_compaction_usage_separate() {
    use minicore_host_core::UsageAmount;
    let result = UsageQueryResult {
        partial_usage: Some(UsageAmount {
            total: Some(15),
            total_coverage: None,
        }),
        compaction_usage: Some(UsageAmount {
            total: Some(200),
            total_coverage: Some(UsageTotalCoverage::Partial),
        }),
        ..UsageQueryResult::default()
    };
    let stats = session_stats_from_host(&result, None, None);
    assert_eq!(stats.tokens.total, None);
    let notes = usage_notes(
        stats.tokens.total_coverage,
        stats.partial_usage,
        stats.compaction_usage,
    );
    assert!(
        notes
            .iter()
            .any(|note| note.contains("Failed / interrupted: 15"))
    );
    assert!(notes.iter().any(|note| note.contains("Compaction: 200+")));
    let copy = format_session_summary_text(&stats);
    assert!(!copy.contains("cost") && !copy.contains("success"));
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
fn segmented_bar_exact_width_survives_extreme_counts() {
    for width in [0, 1, 2, 3, 4, 5, 79, 1024, usize::MAX] {
        assert_eq!(segment_widths([0; 4], width), [0; 4]);
        for counts in [[u64::MAX; 4], [0, u64::MAX, 1, u64::MAX], [1, 0, 0, 0]] {
            let widths = segment_widths(counts, width);
            assert_eq!(widths.into_iter().sum::<usize>(), width);
            for (value, cells) in counts.into_iter().zip(widths) {
                if value == 0 {
                    assert_eq!(cells, 0);
                } else if width >= 4 {
                    assert!(cells > 0);
                }
            }
        }
    }
}

#[test]
fn compact_speed_formats_with_one_decimal_under_100_and_integers_above() {
    assert_eq!(format_compact_speed(68.4), "68.4t/s");
    assert_eq!(format_compact_speed(68.0), "68t/s");
    assert_eq!(format_compact_speed(99.94), "99.9t/s");
    assert_eq!(format_compact_speed(99.96), "100t/s");
    assert_eq!(format_compact_speed(124.7), "125t/s");
}

#[test]
fn latest_response_speed_matches_host_formula_and_guards() {
    use crate::transcript::LatestResponseMetrics;
    use minicore_host_runtime::model::{ModelTiming, Usage};

    let timing = Some(ModelTiming {
        first_token_ms: Some(500),
        duration_ms: Some(2_500),
    });
    // 100 output + 36 reasoning = 136 tokens over 2.0s = 68.0 tok/s
    let metrics = LatestResponseMetrics {
        position: 4,
        model: Some("gpt-6-luna".into()),
        usage: Usage::new(1_000, 100, 36),
        generated_tokens: Some(136),
        scope: UsageScope::SingleRequest,
        timing,
    };
    let speed = latest_response_speed_tok_s(&metrics, Some("gpt-6-luna")).unwrap();
    assert!((speed - 68.0).abs() < 1e-6, "{speed}");

    for scope in [UsageScope::TurnAggregate, UsageScope::Unknown] {
        assert_eq!(
            latest_response_speed_tok_s(
                &LatestResponseMetrics {
                    scope,
                    ..metrics.clone()
                },
                Some("gpt-6-luna"),
            ),
            None,
        );
    }

    // Mismatched active model hides stale speed.
    assert_eq!(
        latest_response_speed_tok_s(&metrics, Some("claude-sonnet")),
        None
    );

    // Fewer than 10 generated tokens stays hidden (matching Host usage.rs).
    let short = LatestResponseMetrics {
        usage: Usage::new(500, 9, 0),
        generated_tokens: Some(9),
        ..metrics.clone()
    };
    assert_eq!(
        latest_response_speed_tok_s(&short, Some("gpt-6-luna")),
        None
    );

    // Non-positive generation window or missing timing stays hidden.
    let zero_gen = LatestResponseMetrics {
        timing: Some(ModelTiming {
            first_token_ms: Some(500),
            duration_ms: Some(500),
        }),
        ..metrics.clone()
    };
    assert_eq!(
        latest_response_speed_tok_s(&zero_gen, Some("gpt-6-luna")),
        None
    );
    let no_timing = LatestResponseMetrics {
        timing: None,
        ..metrics.clone()
    };
    assert_eq!(
        latest_response_speed_tok_s(&no_timing, Some("gpt-6-luna")),
        None
    );

    // Over WSS where provider_output_tokens is stripped, the response's own
    // authoritative `generated_tokens` supplies the exact count without cross-response fallback.
    let wss = LatestResponseMetrics {
        usage: Usage::from_optional(None, None, None),
        generated_tokens: Some(200),
        ..metrics
    };
    let wss_speed = latest_response_speed_tok_s(&wss, Some("gpt-6-luna")).unwrap();
    assert!((wss_speed - 100.0).abs() < 1e-6, "{wss_speed}");
}

fn context_snapshot(scope: UsageScope, valid: bool) -> SessionContextSnapshot {
    use minicore_host_core::{
        ContextHistory, ContextQueuedInputs, ContextResponseUsage, SessionContextData,
    };
    use minicore_host_protocol::{AgentSource, Residency, SessionIdentity};
    use minicore_host_runtime::model::Usage;

    let id = "00000000000000000001";
    SessionContextSnapshot {
        source: SessionIdentity {
            host_id: id.parse().unwrap(),
            host_incarnation: id.parse().unwrap(),
            agent_id: id.parse().unwrap(),
            session_id: id.parse().unwrap(),
        },
        data: SessionContextData {
            controller_revision: 1,
            residency: Residency::Loaded,
            load_id: Some(id.parse().unwrap()),
            history_loaded: true,
            config_revision: 0,
            model: "fixture/model".parse().unwrap(),
            source: if scope == UsageScope::TurnAggregate {
                AgentSource::External("agy".parse().unwrap())
            } else {
                AgentSource::Native
            },
            reasoning: Default::default(),
            compaction_settings: Default::default(),
            occupancy: None,
            active_turn: None,
            queued_inputs: ContextQueuedInputs {
                next_step: 0,
                next_turn: 0,
                agent_next_step: 0,
                agent_next_turn: 0,
            },
            history: Some(ContextHistory {
                position: 20,
                raw_items: 16,
                effective_items: 8,
                projection: None,
                latest_response: Some(ContextResponseUsage {
                    raw_item_index: 14,
                    model: "fixture/model".parse().unwrap(),
                    covered_by_compaction: false,
                    predates_compaction: false,
                    scope,
                    valid_for_current_context: valid,
                    usage: Usage::new(100, 80, 0).with_cache_read_tokens(Some(200)),
                    prompt_tokens: Some(300),
                    generated_tokens: Some(80),
                }),
            }),
            compaction: None,
            block_reason: None,
        },
    }
}

#[test]
fn turn_aggregate_never_supplies_context_or_current_request_counters() {
    use minicore_host_core::ContextOccupancy;

    let mut snapshot = context_snapshot(UsageScope::TurnAggregate, false);
    let current = CurrentRequestUsage::from_context(Some(&snapshot), Some(100_000));
    assert_eq!(current.context.source, ContextOccupancySource::Unknown);
    assert_eq!(
        (current.context.used, current.output, current.cache_read),
        (None, None, None)
    );

    snapshot.data.occupancy = Some(ContextOccupancy {
        used_tokens: Some(0),
        window_tokens: Some(32_000),
        source: ContextOccupancySource::ExternalReported,
    });
    let current = CurrentRequestUsage::from_context(Some(&snapshot), Some(100_000));
    assert_eq!(
        current.context.source,
        ContextOccupancySource::ExternalReported
    );
    assert_eq!(current.context.used, Some(0));
    assert_eq!(current.context.limit, Some(32_000));
    assert_eq!(current.context.pct, Some(0.0));
    assert_eq!((current.output, current.cache_read), (None, None));
}

#[test]
fn retained_pre_compaction_response_is_not_current_usage() {
    use minicore_host_core::ContextOccupancy;

    let mut snapshot = context_snapshot(UsageScope::SingleRequest, true);
    let current = CurrentRequestUsage::from_context(Some(&snapshot), Some(100_000));
    assert_eq!(current.context.source, ContextOccupancySource::LastRequest);
    assert_eq!(current.context.used, Some(300));
    assert_eq!((current.output, current.cache_read), (Some(80), Some(200)));

    // The record can be retained by compaction while its request is invalidated.
    let history = snapshot.data.history.as_mut().unwrap();
    history.projection = Some(minicore_host_core::ContextProjection {
        source_position: 15,
        covered_items: 10,
        summary: minicore_host_runtime::history::SummaryHistory {
            content: minicore_host_runtime::Text::new("summary"),
        },
    });
    let latest = history.latest_response.as_mut().unwrap();
    latest.predates_compaction = true;
    latest.valid_for_current_context = false;
    let context = ContextUsage::from_context(Some(&snapshot), Some(100_000));
    assert_eq!(context.used, None);
    snapshot.data.occupancy = Some(ContextOccupancy {
        used_tokens: None,
        window_tokens: None,
        source: ContextOccupancySource::Unknown,
    });
    let current = CurrentRequestUsage::from_context(Some(&snapshot), Some(100_000));
    assert!(current.covered_by_compaction);
    assert!(current.has_displayable_data());
    assert_eq!(
        current.context.format_ratio(false).as_deref(),
        Some("—/100k")
    );
    assert_eq!((current.output, current.cache_read), (None, None));

    // Switching models AFTER a post-compaction response must NOT falsely mark
    // the response as covered by compaction even though `projection` exists.
    snapshot
        .data
        .history
        .as_mut()
        .unwrap()
        .latest_response
        .as_mut()
        .unwrap()
        .predates_compaction = false;
    let switched = CurrentRequestUsage::from_context(Some(&snapshot), Some(100_000));
    assert!(!switched.covered_by_compaction);
    assert!(!switched.has_displayable_data());
}

#[test]
fn overall_summary_identifies_scope_range_and_metric_without_the_view() {
    let metric = UsageMetric::Sessions;
    let stats = UsageQueryResult::default();
    for (include_delegated, scope) in [(true, "Main + tasks"), (false, "Main only")] {
        let summary = format_overall_summary_text_scoped(
            &stats,
            metric,
            UsageRange::Days7,
            include_delegated,
        );
        let title = format!("Usage (Overall · 7d · {scope} · Metric: Sessions)");
        assert_eq!(summary.lines().next(), Some(title.as_str()));
    }
}

#[test]
fn session_summary_text_labels_context_source_and_handles_missing_window() {
    let mut stats = SessionStats {
        context: ContextUsage {
            used: Some(0),
            limit: None,
            pct: None,
            source: ContextOccupancySource::ExternalReported,
        },
        ..SessionStats::default()
    };
    let copy = format_session_summary_text(&stats);
    assert!(
        copy.contains("Context Window (Reported): 0\n"),
        "expected reported used-only context line: {copy}"
    );
    stats.messages.user = 3;
    let combined_copy = format_session_summary_text_scoped(&stats, true);
    assert!(combined_copy.contains("Messages: 3 total (Inputs 3, Assistant 0, Tool 0, Err 0)"));
    assert!(
        combined_copy.contains("Main Context Window (Reported): 0\n"),
        "expected combined summary to label main context window: {combined_copy}"
    );

    stats.context = ContextUsage {
        used: None,
        limit: Some(1_048_576),
        pct: None,
        source: ContextOccupancySource::Unknown,
    };
    let copy = format_session_summary_text(&stats);
    assert!(
        copy.contains("Context Window: — / 1.05M\n"),
        "expected unknown context heading with declared window: {copy}"
    );
}

#[test]
fn diagnostic_usage_breakdown_labels_exact_and_reported_counts() {
    use minicore_host_runtime::model::Usage;

    let usage = Usage::new(221_723, 4_029, 4_371)
        .with_cache_read_tokens(Some(1_600_000))
        .with_provider_total_tokens(Some(1_830_123));
    assert_eq!(
        format_usage_breakdown(&usage, Some(1_821_723), Some(8_400)),
        "prompt 1821723 (uncached 221723 · cache read 1600000) · generated 8400 (output 4029 · reasoning 4371) · total 1830123"
    );
    let partial = Usage::from_optional(None, None, Some(0));
    assert_eq!(format_usage_breakdown(&partial, None, None), "reasoning 0");
    assert_eq!(format_usage_breakdown(&Usage::default(), None, None), "");
}
