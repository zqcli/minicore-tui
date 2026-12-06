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
    assert_eq!(missing.tokens.output, None);
    result.tokens.total = Some(0);
    result.tokens.generated_output = Some(0);
    let zero = session_stats_from_host(&result, None, None);
    assert_eq!(
        format_usage_total(zero.tokens.total, zero.tokens.total_coverage),
        "0"
    );
    assert_eq!(zero.tokens.output, Some(0));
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
        partial.tokens.output, None,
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
        timing,
    };
    let speed = latest_response_speed_tok_s(&metrics, Some("gpt-6-luna"), None).unwrap();
    assert!((speed - 68.0).abs() < 1e-6, "{speed}");

    // Mismatched active model hides stale speed.
    assert_eq!(
        latest_response_speed_tok_s(&metrics, Some("claude-sonnet"), None),
        None
    );

    // Fewer than 10 generated tokens stays hidden (matching Host usage.rs).
    let short = LatestResponseMetrics {
        usage: Usage::new(500, 9, 0),
        ..metrics.clone()
    };
    assert_eq!(
        latest_response_speed_tok_s(&short, Some("gpt-6-luna"), None),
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
        latest_response_speed_tok_s(&zero_gen, Some("gpt-6-luna"), None),
        None
    );
    let no_timing = LatestResponseMetrics {
        timing: None,
        ..metrics.clone()
    };
    assert_eq!(
        latest_response_speed_tok_s(&no_timing, Some("gpt-6-luna"), None),
        None
    );

    // Over WSS where provider_output_tokens is stripped, fallback_generated supplies the exact count.
    let wss = LatestResponseMetrics {
        usage: Usage::from_optional(None, None, None),
        ..metrics
    };
    let wss_speed = latest_response_speed_tok_s(&wss, Some("gpt-6-luna"), Some(200)).unwrap();
    assert!((wss_speed - 100.0).abs() < 1e-6, "{wss_speed}");
}
