//! Block rendering: one function per block kind, in the rail style. The layout
//! cache calls these once per change and stores the returned lines, so a block
//! never re-renders per frame. Column 0 of the width a block gets is its rail.

use std::sync::LazyLock;

use jiff::Timestamp as WallTime;
use jiff::tz::TimeZone;
use minicore_host_protocol::{
    AgentMessageKind, AgentMessageRelation, MessageMode, MessageSource, PersistenceState,
    Timestamp, TurnOutcome,
};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::markdown;
use super::rails::{chrome, chrome_span, indent, rail_row, surface_row};
use super::theme::Styles;
use crate::transcript::UserKind;
use crate::transcript::layout::Fold;
use crate::transcript::{Block, GroupSummary, Grouping, StepKind};
use crate::wrap;

/// Columns before block text: the rail and one pad cell.
pub const INSET: usize = 2;

/// The column text wraps at in a block `width` wide, keeping one pad cell on
/// the right.
pub fn text_width(width: usize) -> usize {
    width.saturating_sub(INSET + 1)
}

/// Thinking text: dim italic, so it reads as an aside to the reply.
pub fn thinking_style(styles: Styles) -> Style {
    styles.dim().add_modifier(Modifier::ITALIC)
}

/// Renders one block at `width`. An assistant without visible content has no rows.
pub fn render(block: &Block, styles: Styles, width: u16, fold: Fold) -> Vec<Line<'static>> {
    render_with(block, &Grouping::None, styles, width, fold)
}

/// [`render`] for a block that may be a step of a folded run of work: a closed
/// group's steps take no rows, and its first step draws the summary row with
/// the newest step under it.
pub fn render_with(
    block: &Block,
    grouping: &Grouping,
    styles: Styles,
    width: u16,
    fold: Fold,
) -> Vec<Line<'static>> {
    match grouping {
        Grouping::None => render_block(block, styles, width, fold),
        Grouping::Member { open, .. } if !(*open ^ fold.groups_expanded) => Vec::new(),
        Grouping::Member { .. } => member(block, styles, width, fold),
        Grouping::Head { summary, open, .. } => {
            let open = *open ^ fold.groups_expanded;
            let mut rows = vec![group_row(summary, open, styles, width.into())];
            if open {
                let own = member(block, styles, width, fold);
                if !own.is_empty() {
                    rows.push(chrome(Line::default()));
                }
                rows.extend(own);
            } else if summary.live
                && let Some((kind, text)) = &summary.latest
            {
                rows.push(latest_row(*kind, text, styles, width.into()));
            }
            rows
        }
        Grouping::Tail { summary, open, .. } => render_tail(
            block,
            summary.as_ref(),
            *open ^ fold.groups_expanded,
            styles,
            width,
            fold,
        ),
    }
}

/// Renders a finished run's final assistant message: when the run's group is
/// closed, only the reply stays outside; when open, its thinking appears as
/// the group's indented final step directly above the reply. A thinking-only
/// run with no earlier steps draws its `Worked` summary row directly above.
fn render_tail(
    block: &Block,
    summary: Option<&GroupSummary>,
    open: bool,
    styles: Styles,
    width: u16,
    fold: Fold,
) -> Vec<Line<'static>> {
    let Block::Assistant {
        reasoning,
        text,
        expanded,
        partial,
        ..
    } = block
    else {
        return render_block(block, styles, width, fold);
    };
    if (width as usize) < MIN_WIDTH {
        return render_block(block, styles, width, fold);
    }
    let width = width as usize;
    let mut rows = Vec::new();
    if let Some(summary) = summary {
        rows.push(group_row(summary, open, styles, width));
    }
    if open {
        let step_width = width.saturating_sub(GROUP_INDENT);
        let thinking = markdown::render(
            &reasoning_source(reasoning),
            text_width(step_width),
            &styles,
            thinking_style(styles),
        );
        let thinking: Vec<&Line<'static>> = thinking.iter().collect();
        let thinking = thinking_rows(
            &thinking,
            expanded.unwrap_or(fold.expanded),
            fold.show_reasoning,
            styles,
            step_width,
        );
        if !thinking.is_empty() {
            if !rows.is_empty() {
                rows.push(chrome(Line::default()));
            }
            rows.extend(thinking.into_iter().map(|line| indent(line, GROUP_INDENT)));
        }
    }
    let reply = markdown::render(text, text_width(width), &styles, styles.text());
    if !reply.is_empty() {
        if !rows.is_empty() {
            rows.push(Line::default());
        }
        rows.extend(reply.iter().map(|line| indent(line.clone(), INSET)));
    }
    if *partial {
        rows.push(chrome(indent(
            Line::styled(
                wrap::truncate("Partial model response", width - INSET),
                styles.warning(),
            ),
            INSET,
        )));
    }
    rows
}

/// A step of an open group, one level in under its summary row.
fn member(block: &Block, styles: Styles, width: u16, fold: Fold) -> Vec<Line<'static>> {
    let inner = width.saturating_sub(GROUP_INDENT as u16);
    render_block(block, styles, inner, fold)
        .into_iter()
        .map(|line| indent(line, GROUP_INDENT))
        .collect()
}

/// How far an open group's steps sit in from its summary row.
pub(super) const GROUP_INDENT: usize = 2;

/// `▸ Worked 2m 14s · 18 tools · 3 files changed (+142 −37)`, or
/// `▸ Working · 6 tools` while the run goes on.
pub(super) fn group_row(
    summary: &GroupSummary,
    open: bool,
    styles: Styles,
    width: usize,
) -> Line<'static> {
    let mut parts = vec![match summary.duration {
        _ if summary.live => "Working".to_owned(),
        Some(duration) => format!("Worked {}", format_duration(duration)),
        None => "Worked".to_owned(),
    }];
    if summary.tools > 0 {
        parts.push(plural(summary.tools as u64, "tool"));
    }
    if let Some(changes) = summary.changes.filter(|changes| !changes.is_empty()) {
        let files = format!("{} changed", plural(changes.files as u64, "file"));
        parts.push(match changes.lines {
            Some((added, removed)) => format!("{files} (+{added} −{removed})"),
            None => files,
        });
    }
    let spans = vec![
        chrome_span(Span::styled(
            if open { "▾ " } else { "▸ " },
            styles.accent(),
        )),
        Span::styled(
            wrap::truncate(&parts.join(" · "), width.saturating_sub(4)),
            styles.meta(),
        ),
    ];
    Line::from(spans)
}

/// The newest step of a closed group, one line under its summary: it changes
/// as the work moves on, so the row reads like a list scrolling up.
fn latest_row(kind: StepKind, text: &str, styles: Styles, width: usize) -> Line<'static> {
    let (glyph, glyph_style) = match kind {
        StepKind::Running => ("●", styles.accent()),
        StepKind::Done => ("✓", styles.success()),
        StepKind::Failed => ("✗", styles.failure()),
        StepKind::Stopped => ("⊘", styles.meta()),
        StepKind::Thinking => ("∴", styles.meta()),
        StepKind::Note => ("›", styles.meta()),
    };
    let style = match kind {
        StepKind::Thinking => thinking_style(styles),
        StepKind::Note => styles.dim(),
        _ => styles.tool_output(),
    };
    Line::from(vec![
        chrome_span(Span::styled("  │ ", styles.meta())),
        chrome_span(Span::styled(format!("{glyph} "), glyph_style)),
        Span::styled(
            wrap::truncate(&wrap::sanitize(text), width.saturating_sub(7)),
            style,
        ),
    ])
}

fn render_block(block: &Block, styles: Styles, width: u16, fold: Fold) -> Vec<Line<'static>> {
    if matches!(block, Block::Assistant { reasoning, text, partial: false, .. }
        if reasoning.trim().is_empty() && text.trim().is_empty())
    {
        return Vec::new();
    }
    if (width as usize) < MIN_WIDTH {
        return vec![Line::styled(
            wrap::truncate(&wrap::sanitize(&plain_text(block)), width as usize),
            styles.dim(),
        )];
    }
    let width = width as usize;
    match block {
        Block::User {
            text,
            kind: UserKind::Delegated,
            at,
            expanded,
        } => super::delegated::render(text, *at, styles, width, expanded.unwrap_or(fold.expanded))
            .unwrap_or_else(|| {
                user(
                    text,
                    UserKind::Prompt,
                    *at,
                    styles,
                    width,
                    expanded.unwrap_or(fold.expanded),
                )
            }),
        Block::User {
            text,
            kind,
            at,
            expanded,
        } => user(
            text,
            *kind,
            *at,
            styles,
            width,
            expanded.unwrap_or(fold.expanded),
        ),
        Block::AgentMessage {
            text,
            source,
            mode,
            at,
            expanded,
        } => agent_message(
            text,
            source,
            *mode,
            *at,
            styles,
            width,
            expanded.unwrap_or(fold.expanded),
        ),
        Block::Assistant {
            reasoning,
            text,
            expanded,
            partial,
            ..
        } => {
            let thinking = markdown::render(
                &reasoning_source(reasoning),
                text_width(width),
                &styles,
                thinking_style(styles),
            );
            let reply = markdown::render(text, text_width(width), &styles, styles.text());
            let mut rows = assistant_rows(
                &thinking,
                &reply,
                expanded.unwrap_or(fold.expanded),
                fold.show_reasoning,
                styles,
                width,
            );
            if *partial {
                rows.push(chrome(indent(
                    Line::styled(
                        wrap::truncate("Partial model response", width - INSET),
                        styles.warning(),
                    ),
                    INSET,
                )));
            }
            rows
        }
        Block::Tool(call) if call.agent_card.is_some() => {
            super::agent_cards::render(call, styles, width, call.is_expanded(fold.expanded))
        }
        Block::Tool(call) => tool(call, styles, width, call.is_expanded(fold.expanded)),
        Block::TurnEnd {
            outcome,
            reason,
            duration,
            requests,
            tool_rounds,
            changes,
            saving,
            ..
        } => {
            let room = width - INSET;
            // The diff view is the next step after a turn that changed files.
            let next = " · /diff";
            let has_changes = changes.as_ref().is_some_and(|changes| !changes.is_empty());
            let mut text = turn_end_line(
                outcome,
                *duration,
                *requests,
                *tool_rounds,
                changes.as_ref(),
                *saving,
            );
            let target_room = if has_changes {
                room.saturating_sub(wrap::width(next))
            } else {
                room
            };
            // On narrow widths, drop secondary request/round counts first so
            // diff line stats and `· /diff` stay intact.
            if wrap::width(&text) > target_room && *requests > 0 {
                text = turn_end_line(
                    outcome,
                    *duration,
                    0,
                    *tool_rounds,
                    changes.as_ref(),
                    *saving,
                );
            }
            if wrap::width(&text) > target_room && *tool_rounds > 0 {
                text = turn_end_line(outcome, *duration, 0, 0, changes.as_ref(), *saving);
            }
            let style = match outcome {
                TurnOutcome::Completed => styles.meta(),
                TurnOutcome::Failed => styles.failure(),
                _ => styles.warning(),
            };
            let mut spans = vec![Span::styled(wrap::truncate(&text, room), style)];
            if has_changes && wrap::width(&text) + wrap::width(next) <= room {
                spans.push(Span::styled(next, styles.dim()));
            }
            let mut lines = vec![chrome(indent(Line::from(spans), INSET))];
            if let Some(reason) = reason.as_deref().filter(|reason| !reason.is_empty()) {
                lines.extend(quote(reason, styles, width, fold.expanded));
            }
            lines
        }
        Block::Summary { text } => {
            summary("History summary", text, styles, width, fold.expanded, false)
        }
        Block::Compaction {
            source_position,
            covered_items,
            context_tokens,
            summary: body,
            expanded,
            ..
        } => summary(
            &compaction_heading(*source_position, *covered_items, *context_tokens, width),
            body,
            styles,
            width,
            expanded.unwrap_or(fold.expanded),
            true,
        ),
        Block::EarlierHistory { hidden_items } => vec![chrome(indent(
            Line::styled(
                format!("↑ {hidden_items} earlier items · home to load"),
                styles.faint(),
            ),
            INSET,
        ))],
    }
}

/// The text of a block without styles, for degenerate widths and `/copy`.
pub fn plain_text(block: &Block) -> String {
    match block {
        Block::User { text, .. }
        | Block::AgentMessage { text, .. }
        | Block::Assistant { text, .. } => text.clone(),
        Block::Tool(call) => format!("{} {}", call.name, call.header_detail()),
        Block::Summary { text } => text.clone(),
        Block::Compaction { summary, .. } => summary.clone(),
        _ => String::new(),
    }
}

/// Widths below this cannot hold a rail, a card border and one glyph. Such a
/// frame is a degenerate terminal; the block then draws as clipped plain text.
pub const MIN_WIDTH: usize = 8;

/// A user card: the composer surface with a pad row above and below.
/// Rows of a folded user message; pasted logs and code stay readable as text.
const USER_ROWS: usize = 12;

fn user(
    text: &str,
    kind: UserKind,
    at: Option<Timestamp>,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let row = |spans: Vec<Span<'static>>| {
        surface_row(styles.user_rail(), styles.composer(), spans, width)
    };
    let mut lines = vec![chrome(row(Vec::new()))];
    // What the user typed is shown as typed: line breaks and indentation are
    // content, not Markdown soft breaks.
    let mut body = wrap::wrapped(&wrap::sanitize(text), text_width(width), styles.text());
    let hidden = body.len().saturating_sub(USER_ROWS);
    if !expanded && hidden > 0 {
        body.truncate(USER_ROWS - 1);
    }
    let mut meta = Vec::new();
    meta.extend(at.map(|at| stamp_label(at, local_zone())));
    if kind == UserKind::Steering {
        meta.push("↗ steering".to_owned());
    }
    let meta_text = (!meta.is_empty()).then(|| meta.join(" · "));
    let inner_room = text_width(width);
    // Keep short single-line user messages crisp by right-aligning their
    // timestamp/steering metadata on the same row when room allows.
    let inline_meta = body.len() == 1
        && hidden == 0
        && meta_text.as_deref().is_some_and(|meta_str| {
            let text_w: usize = body[0]
                .spans
                .iter()
                .map(|span| wrap::width(&span.content))
                .sum();
            text_w + 2 + wrap::width(meta_str) <= inner_room
        });
    if inline_meta {
        let meta_str = meta_text.unwrap();
        let line = body.remove(0);
        let text_w: usize = line
            .spans
            .iter()
            .map(|span| wrap::width(&span.content))
            .sum();
        let gap = inner_room.saturating_sub(text_w + wrap::width(&meta_str));
        let mut spans = padded(line.spans);
        spans.push(chrome_span(Span::raw(" ".repeat(gap))));
        spans.push(chrome_span(Span::styled(meta_str, styles.meta())));
        lines.push(row(spans));
    } else {
        for line in body {
            lines.push(row(padded(line.spans)));
        }
        if !expanded && hidden > 0 {
            lines.push(chrome(row(padded(vec![Span::styled(
                format!("… {} more lines", hidden + 1),
                styles.dim(),
            )]))));
        }
        if let Some(meta_str) = meta_text {
            lines.push(chrome(row(padded(vec![Span::styled(
                meta_str,
                styles.meta(),
            )]))));
        }
    }
    lines.push(chrome(row(Vec::new())));
    lines
}

/// Rows of a folded agent-origin message before `… N more lines · ctrl+o`.
const AGENT_MSG_ROWS: usize = 6;

/// Human-readable sender identity for an Agent-originated message, combining
/// relation (`parent`/`peer`/`child`), member handle, agent name and role.
pub fn agent_sender_label(source: &MessageSource) -> String {
    match source {
        MessageSource::User => "you".to_owned(),
        MessageSource::Agent {
            source,
            member,
            agent_name,
            role,
            relation,
            ..
        } => {
            let prefix = match relation {
                Some(AgentMessageRelation::Parent) => "from parent",
                Some(AgentMessageRelation::Peer) => "from peer",
                Some(AgentMessageRelation::Child) => "from child",
                Some(AgentMessageRelation::External) | None => "from agent",
            };
            let mut details = Vec::new();
            let primary = member
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    agent_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                });
            if let Some(name) = primary {
                details.push(name.to_owned());
            }
            if let Some(role) = role.as_deref().map(str::trim).filter(|s| !s.is_empty())
                && primary.is_none_or(|p| !p.eq_ignore_ascii_case(role))
            {
                details.push(role.to_owned());
            }
            if details.is_empty() {
                format!(
                    "{prefix} #{}",
                    crate::app::overlay::short_session_id(source.session_id.as_str())
                )
            } else if matches!(
                relation,
                Some(AgentMessageRelation::Peer | AgentMessageRelation::Child)
            ) && member.as_deref().is_some_and(|m| !m.trim().is_empty())
            {
                let m = details.remove(0);
                if details.is_empty() {
                    format!("{prefix} {m}")
                } else {
                    format!("{prefix} {m} ({})", details.join(" · "))
                }
            } else {
                format!("{prefix} ({})", details.join(" · "))
            }
        }
    }
}

/// An incoming Agent message: neutral thin rail `│`, mode glyph (`⇥` amber steer,
/// `↳` meta follow-up, `◆` accent initial task), sender identity + timestamp,
/// and wrapped body (never uses the blue human `user_rail` or `composer_bg`).
fn agent_message(
    text: &str,
    source: &MessageSource,
    mode: Option<MessageMode>,
    at: Option<Timestamp>,
    styles: Styles,
    width: usize,
    expanded: bool,
) -> Vec<Line<'static>> {
    let is_task = matches!(
        source,
        MessageSource::Agent {
            message_kind: Some(AgentMessageKind::Task),
            ..
        }
    );
    let (glyph, glyph_style, mode_label) = if is_task {
        ("◆ ", styles.accent(), "task")
    } else if mode == Some(MessageMode::Steer) {
        ("⇥ ", styles.warning(), "steer")
    } else {
        ("↳ ", styles.meta(), "follow-up")
    };
    let sender = agent_sender_label(source);
    let stamp = at.map(|at| clock_label(at, local_zone()));
    let inner = width.saturating_sub(3); // `│ ` + right scrollbar cell
    let mut header_left = vec![
        chrome_span(Span::styled("│ ", styles.meta())),
        chrome_span(Span::styled(glyph, glyph_style)),
        Span::styled(mode_label, glyph_style),
        Span::styled(" · ", styles.meta()),
        Span::styled(wrap::sanitize(&sender).into_owned(), styles.dim()),
    ];
    let header_right = stamp
        .map(|s| vec![Span::styled(s, styles.faint())])
        .unwrap_or_default();
    let header = Line::from(row_spans(
        std::mem::take(&mut header_left),
        header_right,
        width,
    ));

    let mut body = wrap::wrapped(&wrap::sanitize(text), inner.max(1), styles.text());
    let hidden = body.len().saturating_sub(AGENT_MSG_ROWS);
    if !expanded && hidden > 0 {
        body.truncate(AGENT_MSG_ROWS - 1);
    }
    let mut lines = vec![header];
    for line in body {
        let mut spans = vec![chrome_span(Span::styled("│ ", styles.meta()))];
        spans.extend(line.spans);
        lines.push(Line::from(spans));
    }
    if !expanded && hidden > 0 {
        lines.push(chrome(Line::from(vec![
            chrome_span(Span::styled("│ ", styles.meta())),
            Span::styled(
                format!("… {} more lines · ctrl+o", hidden + 1),
                styles.dim(),
            ),
        ])));
    }
    lines
}

/// `HH:MM:SS` for an owner timestamp in `zone`.
pub(crate) fn clock_label(at: Timestamp, zone: &TimeZone) -> String {
    timestamp(at)
        .to_zoned(zone.clone())
        .strftime("%H:%M:%S")
        .to_string()
}

/// `HH:MM · MM/DD/YYYY` for an owner timestamp in `zone`.
pub(super) fn stamp_label(at: Timestamp, zone: &TimeZone) -> String {
    timestamp(at)
        .to_zoned(zone.clone())
        .strftime("%H:%M · %m/%d/%Y")
        .to_string()
}

pub(crate) fn timestamp(at: Timestamp) -> WallTime {
    let value = serde_json::to_value(at).expect("timestamp serializes");
    value
        .as_str()
        .expect("timestamp is RFC3339")
        .parse()
        .expect("Host timestamp is valid")
}

pub(crate) fn local_zone() -> &'static TimeZone {
    // Windows reports an IANA name but supplies no zoneinfo database. Keep
    // jiff's tzdb-bundle-platform feature enabled: without it system() can
    // silently fall back to UTC, rendering 06:54 instead of local 14:54.
    // Tests render in UTC so snapshots do not depend on the machine.
    static ZONE: LazyLock<TimeZone> = LazyLock::new(|| match cfg!(test) {
        true => TimeZone::UTC,
        false => TimeZone::system(),
    });
    &ZONE
}

/// `spans` behind the one-cell inner pad.
pub(super) fn padded(spans: Vec<Span<'static>>) -> Vec<Span<'static>> {
    let mut row = vec![Span::raw(" ")];
    row.extend(spans);
    row
}

/// An assistant message from its rendered thinking and reply rows: thinking on
/// the purple rail, folded to its first rows unless `expanded`, then the reply
/// at the same text column without a rail.
pub fn assistant_rows(
    thinking: &[Line<'static>],
    reply: &[Line<'static>],
    expanded: bool,
    show_reasoning: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    let thinking: Vec<&Line<'static>> = thinking.iter().collect();
    let mut lines = thinking_rows(&thinking, expanded, show_reasoning, styles, width);
    if !reply.is_empty() {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        lines.extend(reply.iter().map(|line| indent(line.clone(), INSET)));
    }
    lines
}

/// The thinking half of an assistant message; a fold keeps the newest rows
/// under a hint for the earlier ones.
pub fn thinking_rows(
    thinking: &[&Line<'static>],
    expanded: bool,
    show_reasoning: bool,
    styles: Styles,
    width: usize,
) -> Vec<Line<'static>> {
    let rail = styles.reasoning_rail();
    let mut lines = Vec::new();
    if !thinking.is_empty() && !show_reasoning {
        lines.push(chrome(rail_row(
            rail,
            padded(vec![Span::styled("Thinking...", thinking_style(styles))]),
            width,
        )));
    } else if !thinking.is_empty() && !expanded {
        // Folded thinking is one row: its newest heading, which also tracks a
        // live stream, and how much more there is.
        let latest: String = thinking
            .iter()
            .rev()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.as_ref())
                    .collect::<String>()
            })
            .find(|text| !text.trim().is_empty())
            .unwrap_or_default();
        let more = thinking.len().saturating_sub(1);
        let count = (more > 0).then(|| format!("  +{more}"));
        // The glyph and the count; the last column is the scrollbar's.
        let room = width.saturating_sub(2 + count.as_deref().map_or(0, wrap::width) + 1);
        // A step row: the glyph in the rail column, like tool rows.
        let mut spans = vec![
            chrome_span(Span::styled("∴ ", styles.meta())),
            Span::styled(wrap::truncate(latest.trim(), room), thinking_style(styles)),
        ];
        if let Some(count) = count {
            spans.push(chrome_span(Span::styled(count, styles.faint())));
        }
        lines.push(Line::from(spans));
    } else if !thinking.is_empty() {
        lines.extend(
            thinking
                .iter()
                .map(|line| rail_row(rail, padded(line.spans.clone()), width)),
        );
    }
    lines
}

/// Reasoning arrives as one short heading or sentence per line; markdown would
/// fold those lines into one paragraph, so every newline is a hard break.
pub fn reasoning_source(reasoning: &str) -> String {
    reasoning.trim().replace('\n', "  \n")
}

/// `1 request`, `2 requests`, `2 directories`.
pub fn plural(count: u64, noun: &str) -> String {
    if count == 1 {
        return format!("1 {noun}");
    }
    if let Some(stem) = noun.strip_suffix('y')
        && !stem.ends_with(['a', 'e', 'i', 'o', 'u'])
    {
        return format!("{count} {stem}ies");
    }
    format!("{count} {noun}s")
}

/// A short duration: `0.4s`, `12s`, `3m07s`.
pub fn format_duration(duration: std::time::Duration) -> String {
    let seconds = duration.as_secs_f64();
    if seconds < 10.0 {
        format!("{seconds:.1}s")
    } else if seconds < 60.0 {
        format!("{}s", seconds as u64)
    } else {
        format!("{}m{:02}s", seconds as u64 / 60, seconds as u64 % 60)
    }
}

const QUOTE_RAIL: &str = "│ ";
const QUOTE_MORE: &str = " · ctrl+o full message";
/// Rows of a Host failure shown before its expand hint.
const QUOTE_ROWS: usize = 3;

/// The Host failure behind a quote rail; the rail and the hint are chrome.
fn quote(message: &str, styles: Styles, width: usize, expanded: bool) -> Vec<Line<'static>> {
    let room = text_width(width) - wrap::width(QUOTE_RAIL);
    let message = wrap::sanitize(message.trim());
    let rows = if expanded {
        wrap::wrap(&message, room)
    } else {
        wrap::wrap_prefix(&message, room, QUOTE_ROWS + 1)
    };
    let cut = !expanded && rows.len() > QUOTE_ROWS;
    let shown = if cut { QUOTE_ROWS } else { rows.len() };
    rows.into_iter()
        .take(shown)
        .enumerate()
        .map(|(index, row)| {
            let mut spans = vec![chrome_span(Span::styled(QUOTE_RAIL, styles.faint()))];
            if cut && index == shown - 1 {
                let more = match room > 2 * wrap::width(QUOTE_MORE) {
                    true => format!("…{QUOTE_MORE}"),
                    false => "…".to_owned(),
                };
                let end = wrap::char_breaks(&row, room - wrap::width(&more))[0].end;
                spans.push(Span::styled(row[..end].to_owned(), styles.text()));
                spans.push(chrome_span(Span::styled(more, styles.dim())));
            } else {
                spans.push(Span::styled(row, styles.text()));
            }
            indent(Line::from(spans), INSET)
        })
        .collect()
}

/// `completed in 3m07s · 12 requests · 11 tool rounds · 3 files changed (+40 −7)`;
/// a turn that did not complete leads with its native outcome.
pub fn turn_end_line(
    outcome: &TurnOutcome,
    duration: Option<std::time::Duration>,
    requests: u64,
    tool_rounds: u64,
    changes: Option<&crate::transcript::ChangeSummary>,
    saving: Option<PersistenceState>,
) -> String {
    let completed = *outcome == TurnOutcome::Completed;
    let mut parts: Vec<String> = Vec::new();
    match (completed, duration) {
        (true, Some(duration)) => parts.push(format!("completed in {}", format_duration(duration))),
        (true, None) => parts.push("completed".into()),
        (false, duration) => {
            parts.push(
                match outcome {
                    TurnOutcome::Completed => "completed",
                    TurnOutcome::Failed => "failed",
                    TurnOutcome::Cancelled => "cancelled",
                }
                .to_owned(),
            );
            parts.extend(duration.map(format_duration));
        }
    }
    if completed && requests > 0 {
        parts.push(plural(requests, "request"));
    }
    if tool_rounds > 0 {
        parts.push(plural(tool_rounds, "tool round"));
    }
    if let Some(changes) = changes.filter(|changes| !changes.is_empty()) {
        let files = format!("{} changed", plural(changes.files as u64, "file"));
        parts.push(match changes.lines {
            Some((added, removed)) => format!("{files} (+{added} −{removed})"),
            None => files,
        });
    }
    // Saving is expected; only a save that has not happened is news, and a
    // reopened history must read the same as the live one did.
    match saving {
        Some(PersistenceState::Pending) => parts.push("save pending".into()),
        Some(PersistenceState::Failed) => parts.push("save failed".into()),
        Some(PersistenceState::Persisted | PersistenceState::NotApplicable) | None => {}
    }
    wrap::sanitize(&parts.join(" · ")).into_owned()
}

/// The committed marker's covered item count and source position.
pub fn compaction_label(source_position: u64, covered_items: u64) -> String {
    format!(
        "{} · {}",
        plural(covered_items, "item"),
        plural(source_position, "position")
    )
}

fn compaction_heading(
    source_position: u64,
    covered_items: u64,
    context_tokens: Option<minicore_host_protocol::CompactionContextTokens>,
    width: usize,
) -> String {
    let mut metrics = compaction_label(source_position, covered_items);
    if let Some(tokens) = context_tokens {
        use std::fmt::Write as _;
        let _ = write!(metrics, " · {}", super::format_tokens(tokens.after_tokens));
        if tokens.before_tokens != 0 {
            let change = (tokens.after_tokens as f64 - tokens.before_tokens as f64) * 100.0
                / tokens.before_tokens as f64;
            if change < 0.0 {
                let _ = write!(metrics, " −{:.1}%", -change);
            } else if change > 0.0 {
                let _ = write!(metrics, " +{change:.1}%");
            } else {
                metrics.push_str(" 0.0%");
            }
        }
    }
    let full = format!("Context compacted · {metrics}");
    if wrap::width(&full) <= width.saturating_sub(5) {
        full
    } else {
        metrics
    }
}

/// A divider row naming what happened to the history; the summary text opens
/// under it behind a neutral rail.
fn summary(
    heading: &str,
    summary: &str,
    styles: Styles,
    width: usize,
    expanded: bool,
    centered: bool,
) -> Vec<Line<'static>> {
    let has_summary = !summary.trim().is_empty();
    let mut label = heading.to_owned();
    if has_summary && !expanded && !centered {
        label.push_str(" · ctrl+o");
    }
    // Compaction labels center by display columns; imported summaries keep
    // their left-aligned lead. Both retain the gap before the scrollbar.
    let text = wrap::truncate(&label, width.saturating_sub(5));
    let rules = width.saturating_sub(wrap::width(&text) + 3);
    let left = if centered { rules / 2 } else { 1 };
    let mut lines = vec![chrome(Line::from(vec![
        Span::styled(format!("{} ", "─".repeat(left)), styles.faint()),
        Span::styled(text, styles.meta()),
        Span::styled(format!(" {}", "─".repeat(rules - left)), styles.faint()),
    ]))];
    if has_summary && expanded {
        for line in markdown::render(summary, text_width(width), &styles, styles.dim()) {
            lines.push(rail_row(styles.reasoning_rail(), padded(line.spans), width));
        }
    }
    lines
}

mod tool;
pub(super) use tool::{row_spans, tool, tool_glyph};

#[cfg(test)]
mod tests;
