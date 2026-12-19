//! Block rendering: one function per block kind, in the rail style. The layout
//! cache calls these once per change and stores the returned lines, so a block
//! never re-renders per frame. Column 0 of the width a block gets is its rail.

use std::sync::LazyLock;

use jiff::Timestamp as WallTime;
use jiff::tz::TimeZone;
use minicore_host_protocol::Timestamp;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::markdown;
use super::rails::{chrome, indent, surface_row};
use super::theme::Styles;
use crate::transcript::layout::{Fold, Link, Rows};
use crate::transcript::{Block, Grouping, StepKind};
use crate::wrap;

#[cfg(test)]
use crate::transcript::GroupSummary;
#[cfg(test)]
use minicore_host_protocol::TurnOutcome;
#[cfg(test)]
use ratatui::style::Modifier;

/// Columns before block text: the rail and one pad cell.
pub const INSET: usize = 2;

/// Widths below this cannot hold a rail, a card border and one glyph. Such a
/// frame is a degenerate terminal; the block then draws as clipped plain text.
pub const MIN_WIDTH: usize = 8;

/// The column text wraps at in a block `width` wide, keeping one pad cell on
/// the right.
pub fn text_width(width: usize) -> usize {
    width.saturating_sub(INSET + 1)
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
    render_grouped(
        block,
        grouping,
        styles,
        width,
        fold,
        &mut Vec::new(),
        |width, links| render_block(block, styles, width, fold, links),
    )
}

pub(super) fn render_rows(
    block: &Block,
    grouping: &Grouping,
    styles: Styles,
    width: u16,
    fold: Fold,
) -> Rows {
    let mut links = Vec::new();
    let mut rows: Rows = render_grouped(
        block,
        grouping,
        styles,
        width,
        fold,
        &mut links,
        |width, links| render_block(block, styles, width, fold, links),
    )
    .into();
    rows.links = links;
    rows
}

pub(super) fn render_grouped(
    block: &Block,
    grouping: &Grouping,
    styles: Styles,
    width: u16,
    fold: Fold,
    links: &mut Vec<Link>,
    body: impl FnOnce(u16, &mut Vec<Link>) -> Vec<Line<'static>>,
) -> Vec<Line<'static>> {
    match grouping {
        Grouping::None => body(width, links),
        Grouping::Member { open, .. } if !(*open ^ fold.groups_expanded) => Vec::new(),
        Grouping::Member { .. } => group::member(width, links, 0, body),
        Grouping::Head { summary, open, .. } => {
            let open = *open ^ fold.groups_expanded;
            let mut rows = vec![group_row(summary, open, styles, width.into())];
            if open {
                let own = group::member(width, links, 2, body);
                if !own.is_empty() {
                    rows.push(chrome(Line::default()));
                }
                rows.extend(own);
            } else if summary.live
                && let Some((kind, text)) = &summary.latest
            {
                let text = if *kind == StepKind::Thinking && !fold.show_reasoning {
                    "Thinking..."
                } else {
                    text
                };
                rows.push(group::latest_row(*kind, text, styles, width.into()));
            }
            rows
        }
        Grouping::Tail { summary, open, .. } => group::render_tail(
            block,
            summary.as_deref(),
            *open ^ fold.groups_expanded,
            styles,
            width,
            fold,
            links,
        ),
    }
}

fn render_block(
    block: &Block,
    styles: Styles,
    width: u16,
    fold: Fold,
    links: &mut Vec<Link>,
) -> Vec<Line<'static>> {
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
            kind,
            at,
            expanded,
        } => user::user(
            text,
            *kind,
            *at,
            styles,
            width,
            expanded.unwrap_or(fold.expanded),
            links,
        ),
        Block::AgentMessage {
            text,
            source,
            mode,
            at,
            expanded,
        } => user::agent_message(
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
            let mut rows = assistant::render_thinking(
                reasoning,
                *expanded,
                fold,
                block.is_thinking(),
                styles,
                width,
            );
            markdown::append_reply(&mut rows, links, text, text_width(width), &styles);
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
        Block::WebSearch(step) => {
            search::web_search(step, styles, width, step.is_expanded(fold.expanded), links)
        }
        Block::TurnEnd { .. } => turn_end::render_turn_end(block, styles, width, fold.expanded),
        Block::Summary { text } => {
            summary("History summary", text, styles, width, fold.expanded, false)
        }
        Block::Compaction {
            scope,
            context_tokens,
            summary: body,
            expanded,
            ..
        } => summary(
            &turn_end::compaction_heading(scope, *context_tokens, width),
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
        Block::WebSearch(step) => format!("search {}", step.header_subject()),
        Block::Summary { text } => text.clone(),
        Block::Compaction { summary, .. } => summary.clone(),
        _ => String::new(),
    }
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

/// Shared surface geometry and row builders for expanded rail cards.
pub(crate) struct CardFrame {
    rail: Style,
    surface: Style,
    card_width: usize,
    indent_cols: usize,
    pub(crate) inner: usize,
}

impl CardFrame {
    /// Builds an indented card frame (`INSET` left margin), returning `None`
    /// when `width` cannot fit the margin plus [`MIN_WIDTH`].
    pub(crate) fn indented(width: usize, rail: Style, surface: Style) -> Option<Self> {
        let card_width = width.saturating_sub(INSET);
        if card_width < MIN_WIDTH {
            return None;
        }
        Some(Self {
            rail,
            surface,
            card_width,
            indent_cols: INSET,
            inner: text_width(card_width),
        })
    }

    /// Builds a flush card frame spanning the full block `width`.
    pub(crate) fn flush(width: usize, rail: Style, surface: Style) -> Self {
        Self {
            rail,
            surface,
            card_width: width,
            indent_cols: 0,
            inner: text_width(width),
        }
    }

    fn raw_row(&self, spans: Vec<Span<'static>>) -> Line<'static> {
        let line = surface_row(self.rail, self.surface, spans, self.card_width);
        if self.indent_cols > 0 {
            indent(line, self.indent_cols)
        } else {
            line
        }
    }

    /// Renders `spans` with the standard one-cell inner left padding.
    pub(crate) fn row(&self, spans: Vec<Span<'static>>) -> Line<'static> {
        self.raw_row(padded(spans))
    }

    /// Renders a padded row marked as chrome so selection copy skips it.
    pub(crate) fn chrome_row(&self, spans: Vec<Span<'static>>) -> Line<'static> {
        chrome(self.row(spans))
    }

    /// Empty breathing row on the card surface, excluded from copy selection.
    pub(crate) fn spacer(&self) -> Line<'static> {
        chrome(self.raw_row(Vec::new()))
    }

    /// Appends `text` wrapped to `self.inner`, capped at `max_rows` with a
    /// muted overflow hint referencing `more_label`.
    pub(crate) fn push_wrapped(
        &self,
        lines: &mut Vec<Line<'static>>,
        text: &str,
        style: Style,
        max_rows: usize,
        more_label: &str,
        meta_style: Style,
    ) {
        let room = self.inner.max(1);
        let wrapped = wrap::wrapped(&wrap::sanitize(text), room, style);
        let clipped = wrapped.len().saturating_sub(max_rows);
        for line in wrapped.into_iter().take(max_rows) {
            lines.push(self.row(line.spans));
        }
        if clipped > 0 {
            lines.push(self.chrome_row(vec![Span::styled(
                wrap::truncate(
                    &format!("… {} · {more_label}", plural(clipped as u64, "more line")),
                    room,
                ),
                meta_style,
            )]));
        }
    }

    /// Appends a child-session inspection hint separated by a blank card row.
    pub(crate) fn push_inspect_hint(
        &self,
        lines: &mut Vec<Line<'static>>,
        label: &str,
        style: Style,
    ) {
        lines.push(self.spacer());
        lines.push(self.chrome_row(vec![Span::styled(
            wrap::truncate(label, self.inner.max(1)),
            style,
        )]));
    }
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

mod assistant;
mod group;
pub(super) mod search;
mod tool;
mod turn_end;
mod user;

pub use assistant::{
    folded_thinking, hidden_thinking, reasoning_source, thinking_line, thinking_style,
};
pub(super) use turn_end::turn_provenance;
pub use turn_end::{compaction_label, turn_end_line};
pub use user::agent_sender_label;

pub(super) use group::{GROUP_INDENT, group_row};
pub(super) use tool::{row_spans, tool, tool_glyph};

use turn_end::summary;

#[cfg(test)]
mod tests;
