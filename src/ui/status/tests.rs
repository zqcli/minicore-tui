use std::time::Duration;

use ratatui::text::Span;

use super::footer::model_label;
use super::{fit, minutes};
use crate::app::{FeedbackState, NoticeLevel};
use crate::ui::chrome::feedback_badge;
use crate::ui::theme::{Palette, Styles};
use crate::wrap;

#[test]
fn model_ids_preserve_hyphens_and_suffixes() {
    assert_eq!(model_label("gpt-6-luna"), "gpt-6-luna");
    assert_eq!(model_label("cus-resp/gpt-6-luna"), "gpt-6-luna");
    assert_eq!(
        model_label("claude-sonnet-4-20250514"),
        "claude-sonnet-4-20250514"
    );
    assert_eq!(
        model_label("gemini-2.5-pro-preview"),
        "gemini-2.5-pro-preview"
    );
    assert_eq!(
        model_label("deepseek-v4-pro-latest"),
        "deepseek-v4-pro-latest"
    );
}

#[test]
fn elapsed_time_is_whole_minutes() {
    assert_eq!(minutes(Duration::from_secs(59)), "0m");
    assert_eq!(minutes(Duration::from_secs(185)), "3m");
    assert_eq!(minutes(Duration::from_secs(3900)), "1h5m");
}

#[test]
fn fitting_spans_ends_in_an_ellipsis() {
    let spans = vec![Span::raw("abc"), Span::raw("def")];
    let text = |spans: Vec<Span<'static>>| -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
    };
    assert_eq!(text(fit(spans.clone(), 6)), "abcdef");
    assert_eq!(text(fit(spans.clone(), 5)), "abcd…");
    assert_eq!(text(fit(spans, 3)), "ab…");
}

#[test]
fn error_notice_fit_keeps_error_command_hint_and_strips_target_header() {
    let mut feedback = FeedbackState::default();
    feedback.push_notice(
        NoticeLevel::Error,
        "Agent: k68znvv4tg1mfq6b0zhz\nSession: jqvw722rfskcnpvhe1pf\n\n[4211] model stream timed out after 120s (provider request_timeout_ms)".into(),
    );
    let styles = Styles::of(Palette::dark());
    let rendered: String = feedback_badge(&feedback, 42, styles)
        .unwrap()
        .into_iter()
        .map(|span| span.content.into_owned())
        .collect();
    assert!(rendered.ends_with(" · /error"), "{rendered}");
    assert!(rendered.contains("[4211]"), "{rendered}");
    assert!(!rendered.contains("Agent:"), "{rendered}");
    assert!(wrap::width(&rendered) <= 42, "{rendered}");
}
