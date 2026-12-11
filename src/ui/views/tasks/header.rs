//! Compact 4-row detail header, waiting banner, and inbox badge for `/tasks`.

use minicore_host_protocol::{ReasoningPreference, Residency, SessionRef, StorageMode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::app::overlay::{AsyncTaskItem, TaskFocus};
use crate::transcript::TokenTotals;
use crate::ui::chrome;
use crate::ui::theme::Styles;
use crate::usage::format_compact_tokens;
use crate::wrap;

pub(super) struct DetailHeader<'a> {
    pub(super) header: &'a Line<'static>,
    pub(super) target: Option<&'a SessionRef>,
    pub(super) dispatched_by: Option<&'a str>,
    pub(super) preview_usage: TokenTotals,
    pub(super) preview_mode: Option<StorageMode>,
    pub(super) needs_input_banner: bool,
    pub(super) selected_agent: Option<&'a str>,
    pub(super) selected_agent_short: Option<&'a str>,
    pub(super) selected_role: Option<&'a str>,
    pub(super) selected_inbox: (usize, usize),
    pub(super) detail_focused: bool,
}

/// Paints the compact 4-row `/tasks` detail header (title, identity/runtime,
/// usage + inbox badge, focus-colored divider rule) and returns the remaining
/// transcript area and optional clickable inbox hit rect.
pub(super) fn render_detail_header(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    app: &App,
    detail: &DetailHeader<'_>,
) -> (Rect, Option<Rect>) {
    let child = detail.target.and_then(|target| app.resident.find(target));
    let catalog = detail.target.and_then(|target| app.session_summary(target));
    let config = child
        .map(|session| {
            (
                session.info.config.model.as_str(),
                session.info.config.reasoning,
            )
        })
        .or_else(|| catalog.map(|session| (session.model.as_str(), session.reasoning)));
    let (usage, usage_label) = if let Some(target) = detail.target {
        if let Some(result) = app.session_usage_result(target) {
            (
                [
                    (result.tokens.input, false),
                    (result.tokens.generated_output, false),
                    (result.tokens.cache_read, false),
                ],
                None,
            )
        } else if app.usage_reading(target) {
            ([(None, false); 3], Some("Loading tokens…"))
        } else {
            ([(None, false); 3], Some("Usage unavailable"))
        }
    } else {
        (detail.preview_usage.counts(), None)
    };
    let state = child
        .map(|session| (session.state.data.mode, session.state.data.residency))
        .or_else(|| catalog.map(|session| (session.mode, session.residency)));
    let mode = (
        state.map(|(mode, _)| mode).or(detail.preview_mode),
        state.map(|(_, residency)| residency),
    );
    let has_inbox = detail.selected_inbox.0 > 0 || detail.selected_inbox.1 > 0;
    let inbox_reason = detail
        .target
        .map(|t| crate::app::inbox::wait_reason_for(app, t));

    let mut transcript_area = area;
    let mut inbox_hit = None;
    let buf = frame.buffer_mut();
    buf.set_line(
        transcript_area.x,
        transcript_area.y,
        detail.header,
        transcript_area.width,
    );
    transcript_area.y += 1;
    transcript_area.height = transcript_area.height.saturating_sub(1);

    let show_meta = transcript_area.height >= 4 + u16::from(detail.needs_input_banner);
    if show_meta {
        let identity_line = compact_identity_line(
            (
                detail.selected_agent,
                detail.selected_agent_short,
                detail.selected_role,
            ),
            config,
            detail.dispatched_by,
            mode,
            usize::from(transcript_area.width),
            styles,
        );
        buf.set_line(
            transcript_area.x,
            transcript_area.y,
            &identity_line,
            transcript_area.width,
        );
        transcript_area.y += 1;
        transcript_area.height = transcript_area.height.saturating_sub(1);

        let (usage_line, inbox_cols) = compact_usage_and_inbox_line(
            (usage, usage_label),
            has_inbox.then_some((detail.selected_inbox, inbox_reason.unwrap_or("queued"))),
            usize::from(transcript_area.width),
            styles,
        );
        buf.set_line(
            transcript_area.x,
            transcript_area.y,
            &usage_line,
            transcript_area.width,
        );
        if let Some((c0, c1)) = inbox_cols
            && c1 > c0
        {
            let x = transcript_area.x.saturating_add(c0 as u16);
            let w = ((c1 - c0) as u16).min(transcript_area.right().saturating_sub(x));
            inbox_hit = Some(Rect::new(x, transcript_area.y, w, 1));
        }
        transcript_area.y += 1;
        transcript_area.height = transcript_area.height.saturating_sub(1);
    }

    if transcript_area.height > 0 {
        chrome::draw_rule(
            buf,
            transcript_area.x,
            transcript_area.y,
            transcript_area.width,
            detail.detail_focused,
            styles,
        );
        transcript_area.y += 1;
        transcript_area.height = transcript_area.height.saturating_sub(1);
    }

    (transcript_area, inbox_hit)
}

pub(in crate::ui::views) fn draw_waiting_banner(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
) -> Rect {
    if area.height > 1 {
        frame.buffer_mut().set_line(
            area.x,
            area.y,
            &Line::styled(
                "⚠ Waiting for approval or input · press enter to answer",
                styles.warning(),
            ),
            area.width,
        );
        Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        }
    } else {
        area
    }
}

/// Single-line compact identity & runtime row for `/tasks` detail header:
/// `worker (Coder) · gpt-6.2-sol (high) · from root · mem`
fn compact_identity_line(
    identity: (Option<&str>, Option<&str>, Option<&str>),
    config: Option<(&str, ReasoningPreference)>,
    dispatched_by: Option<&str>,
    mode: (Option<StorageMode>, Option<Residency>),
    width: usize,
    styles: Styles,
) -> Line<'static> {
    let (agent_name, agent_short, role_name) = identity;
    let mut head = match (agent_name, agent_short) {
        (Some(name), _) => wrap::sanitize(name).into_owned(),
        (None, Some(short)) => format!("#{short}"),
        (None, None) => "—".to_owned(),
    };
    if let Some(role) = role_name
        && !role.is_empty()
        && !role.eq_ignore_ascii_case(&head)
    {
        head.push_str(&format!(" ({})", wrap::sanitize(role)));
    }
    let mut parts = vec![head];
    if let Some((model, level)) = config {
        parts.push(format!(
            "{} ({})",
            wrap::sanitize(model),
            crate::ui::sheets::reasoning_label(level)
        ));
    }
    if let Some(by) = dispatched_by {
        parts.push(wrap::sanitize(by).into_owned());
    }
    if mode.0 == Some(StorageMode::Memory) {
        parts.push("mem".to_owned());
    }
    if let Some(res) = mode.1
        && res != Residency::Loaded
    {
        let label = match res {
            Residency::Unloaded => "unloaded",
            Residency::Loading => "loading",
            Residency::Unloading => "unloading",
            Residency::Loaded => "",
        };
        if !label.is_empty() {
            parts.push(label.to_owned());
        }
    }
    Line::styled(wrap::truncate(&parts.join(" · "), width), styles.dim())
}

/// Formats an inline clickable inbox badge (`⚠ 1⇥ 2↳ · ctrl+i`) for `/tasks`
/// and `/sessions` detail headers.
pub(in crate::ui::views) fn inline_inbox_spans(
    counts: (usize, usize),
    reason: Option<&str>,
    styles: Styles,
) -> Vec<Span<'static>> {
    let mut parts = Vec::new();
    if counts.0 > 0 {
        parts.push(format!("{}⇥", counts.0));
    }
    if counts.1 > 0 {
        parts.push(format!("{}↳", counts.1));
    }
    let mut label = format!("⚠ {}", parts.join(" "));
    if let Some(reason) = reason.filter(|r| !r.is_empty() && *r != "queued") {
        label.push_str(&format!(" ({reason})"));
    }
    vec![
        Span::styled(label, styles.warning()),
        Span::styled(" · ctrl+i", styles.accent()),
    ]
}

fn compact_usage_and_inbox_line(
    usage: ([(Option<u64>, bool); 3], Option<&str>),
    inbox: Option<((usize, usize), &str)>,
    width: usize,
    styles: Styles,
) -> (Line<'static>, Option<(usize, usize)>) {
    let (totals, status_label) = usage;
    let usage_text = if let Some(label) = status_label {
        label.to_owned()
    } else {
        let [input, output, cache] = totals.map(|(count, missing)| {
            count.map_or_else(
                || "—".to_owned(),
                |n| {
                    let mut formatted = format_compact_tokens(Some(n));
                    if missing {
                        formatted.push('+');
                    }
                    formatted
                },
            )
        });
        format!("In {input} · Out {output} · Cache {cache}")
    };
    let Some((counts, reason)) = inbox else {
        return (
            Line::styled(wrap::truncate(&usage_text, width), styles.dim()),
            None,
        );
    };
    let badge = inline_inbox_spans(counts, Some(reason), styles);
    let badge_w: usize = badge.iter().map(|s| wrap::width(&s.content)).sum();
    if badge_w >= width {
        return (Line::from(badge), Some((0, width)));
    }
    let left_room = width.saturating_sub(badge_w + 3);
    let mut spans = Vec::new();
    let mut cursor = 0;
    if left_room >= 8 {
        let left = wrap::truncate(&usage_text, left_room);
        cursor += wrap::width(&left);
        spans.push(Span::styled(left, styles.dim()));
        spans.push(Span::styled(" · ", styles.faint()));
        cursor += 3;
    }
    let start = cursor;
    spans.extend(badge);
    (Line::from(spans), Some((start, start + badge_w)))
}

pub(super) fn detail_header(
    app: &App,
    item: &AsyncTaskItem<'_>,
    focus: TaskFocus,
    styles: Styles,
) -> Line<'static> {
    let (glyph, glyph_style) = item.glyph(app, styles);
    let focus_badge = match focus {
        TaskFocus::List => "",
        TaskFocus::Detail => " · scrolling",
        TaskFocus::Composer => " · messaging",
    };
    let status_style = crate::ui::agent_cards::status_style_for(
        item.effective_status(app),
        item.effective_last_outcome(app),
        styles,
    );
    let mut spans = vec![
        Span::styled(format!("{glyph} "), glyph_style),
        Span::styled(format!("[{}] ", item.kind_label()), styles.meta()),
    ];
    if let Some(name) = item.task_name() {
        spans.push(Span::styled(name.to_owned(), styles.bold()));
        spans.push(Span::styled(
            format!(" #{}", item.short_id()),
            styles.faint(),
        ));
    } else {
        spans.push(Span::styled(item.short_id().to_owned(), styles.bold()));
    }
    spans.push(Span::styled(" · ", styles.meta()));
    spans.push(Span::styled(item.status_label(app), status_style));
    spans.push(Span::styled(focus_badge.to_owned(), styles.accent()));
    Line::from(spans)
}
