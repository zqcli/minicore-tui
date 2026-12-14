use ratatui::layout::{Position, Rect};
use ratatui::text::Span;

use crate::wrap::{sanitize, width};

/// Semantic emphasis of a cell, badge, or footer prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    #[default]
    Plain,
    Accent,
    Dim,
    Faint,
    Success,
    Failure,
    Warning,
}

/// Alignment inside a structured [`ColumnSpec`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Left,
    Right,
}

/// Layout contract for one aligned column in a [`Sheet`](super::Sheet).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColumnSpec {
    pub align: Align,
    pub min_width: usize,
    pub max_width: usize,
    /// Hide this column automatically when available row width is below `min_screen`.
    pub min_screen: usize,
    /// Higher priority stays visible longer when tightening on narrow screens.
    pub priority: u8,
}

impl ColumnSpec {
    /// Priority value that prevents a disambiguation column (e.g. session short ID)
    /// from being dropped even on ultra-narrow terminals.
    pub const PINNED: u8 = u8::MAX;

    pub const fn left(min_width: usize, max_width: usize, min_screen: usize, priority: u8) -> Self {
        Self {
            align: Align::Left,
            min_width,
            max_width,
            min_screen,
            priority,
        }
    }

    pub const fn right(
        min_width: usize,
        max_width: usize,
        min_screen: usize,
        priority: u8,
    ) -> Self {
        Self {
            align: Align::Right,
            min_width,
            max_width,
            min_screen,
            priority,
        }
    }
}

/// One structured cell inside a [`Row`], optionally prefixed by a compact
/// semantic glyph (e.g. `● ` status dot or `↗ ` channel indicator).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    pub glyph: Option<(&'static str, Tone)>,
    pub text: String,
    pub tone: Tone,
}

impl Cell {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn new(text: impl Into<String>, tone: Tone) -> Self {
        Self {
            glyph: None,
            text: text.into(),
            tone,
        }
    }

    pub fn with_glyph(
        glyph: &'static str,
        glyph_tone: Tone,
        text: impl Into<String>,
        tone: Tone,
    ) -> Self {
        Self {
            glyph: Some((glyph, glyph_tone)),
            text: text.into(),
            tone,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.glyph.is_none() && self.text.is_empty()
    }

    pub(in crate::ui) fn display_width(&self) -> usize {
        let g = self.glyph.map_or(0, |(glyph, _)| width(glyph));
        g + width(&sanitize(&self.text))
    }
}

/// Unified toolbar filter/input state placed on the left of the toolbar row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilterBar {
    pub prefix: &'static str,
    pub query: String,
    pub placeholder: &'static str,
    /// `true` renders an active focused input (`prefix` accented + caret);
    /// `false` renders a quiet shortcut affordance without shifting layout.
    pub active: bool,
}

impl FilterBar {
    pub fn filter(query: impl Into<String>, active: bool) -> Self {
        Self {
            prefix: "/ ",
            query: query.into(),
            placeholder: "type to filter…",
            active,
        }
    }

    pub fn input(value: impl Into<String>, placeholder: &'static str) -> Self {
        Self {
            prefix: "› ",
            query: value.into(),
            placeholder,
            active: true,
        }
    }

    pub fn placeholder(mut self, placeholder: &'static str) -> Self {
        self.placeholder = placeholder;
        self
    }
}

/// One clickable scope/mode tab rendered on the right of the toolbar row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabItem {
    pub id: usize,
    pub label: String,
    pub active: bool,
}

impl TabItem {
    pub fn new(id: usize, label: impl Into<String>, active: bool) -> Self {
        Self {
            id,
            label: label.into(),
            active,
        }
    }
}

/// Structured item inside the bottom hint rule (replaces fragile space-splitting).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FooterItem {
    Prompt { text: String, tone: Tone },
    Key { key: String, label: String },
}

impl FooterItem {
    pub fn prompt(text: impl Into<String>, tone: Tone) -> Self {
        Self::Prompt {
            text: text.into(),
            tone,
        }
    }

    pub fn key(key: impl Into<String>, label: impl Into<String>) -> Self {
        Self::Key {
            key: key.into(),
            label: label.into(),
        }
    }
}

/// How a sheet lays out simple (non-column-spec) rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    /// Detail immediately follows the label.
    #[default]
    Arrow,
    /// Details align in a shared column; optional right-aligned badge.
    Column,
}

/// Recorded geometry of the last rendered sheet or inline completion popup for
/// mouse clicks, tab switches, filter focus, and scrollbar interaction.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SheetHitArea {
    pub area: Rect,
    pub list_y: u16,
    pub list_rows: usize,
    pub page_count: usize,
    pub first: usize,
    pub total: usize,
    pub tabs: Vec<(Rect, usize)>,
    pub filter: Option<Rect>,
    pub scrollbar: Option<Rect>,
}

impl SheetHitArea {
    pub fn contains(&self, col: u16, row: u16) -> bool {
        self.area.contains(Position::new(col, row))
    }

    pub fn list_rect(&self) -> Rect {
        Rect::new(
            self.area.x,
            self.list_y,
            self.area.width,
            self.list_rows as u16,
        )
    }

    pub fn tab_at(&self, col: u16, row: u16) -> Option<usize> {
        let pos = Position::new(col, row);
        self.tabs
            .iter()
            .find(|(rect, _)| rect.contains(pos))
            .map(|(_, id)| *id)
    }

    pub fn in_filter(&self, col: u16, row: u16) -> bool {
        self.filter
            .is_some_and(|rect| rect.contains(Position::new(col, row)))
    }

    pub fn in_scrollbar(&self, col: u16, row: u16) -> bool {
        self.scrollbar
            .is_some_and(|rect| rect.contains(Position::new(col, row)))
    }

    /// Maps a click/drag row on the scrollbar track to a target row index.
    pub fn scrollbar_index_at(&self, row: u16) -> Option<usize> {
        let track = self.scrollbar?;
        if self.total == 0 || track.height == 0 {
            return None;
        }
        let clamped = row.clamp(track.y, track.bottom().saturating_sub(1));
        let rel = usize::from(clamped.saturating_sub(track.y));
        let denom = usize::from(track.height).saturating_sub(1).max(1);
        let idx = (rel * self.total.saturating_sub(1) + denom / 2) / denom;
        Some(idx.min(self.total.saturating_sub(1)))
    }

    pub fn row_at(&self, col: u16, row: u16) -> Option<usize> {
        if !self.contains(col, row) || self.list_rows == 0 || self.total == 0 {
            return None;
        }
        if self.in_scrollbar(col, row) {
            return None;
        }
        if row < self.list_y {
            return None;
        }
        let slot = usize::from(row - self.list_y);
        if slot >= self.list_rows {
            return None;
        }
        let index = self.first + slot;
        (index < self.total).then_some(index)
    }
}

#[derive(Clone, Debug)]
pub struct Row {
    /// Optional dim structural prefix (e.g. `├─ `, `└─ `, `│  `) rendered
    /// before `label` in calm rail color.
    pub prefix: String,
    /// Optional custom styled prefix spans (e.g. colored DFS tree stems + role
    /// label in `/tree`), rendered instead of plain `prefix` when non-empty.
    pub custom_prefix: Vec<Span<'static>>,
    /// Optional structured columns rendered BEFORE the flexible primary `label`.
    pub lead_cells: Vec<Cell>,
    pub label: String,
    /// Elide paths from the left, reserving the directory marker.
    pub(super) path_label: bool,
    /// Optional argument hint shown dim right after `label` (e.g. `[title]`).
    pub args: String,
    pub detail: String,
    /// Optional right-aligned metadata/hotkey badge (e.g. `ctrl+b`, `● dark`).
    pub badge: String,
    /// Optional structured columns rendered AFTER the flexible primary `label`.
    pub cells: Vec<Cell>,
    pub tone: Tone,
    /// `Some(true)` marks the current item with `✓`; `Some(false)` keeps the
    /// mark column blank so labels stay aligned.
    pub mark: Option<bool>,
}

impl Row {
    pub fn new(label: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            prefix: String::new(),
            custom_prefix: Vec::new(),
            lead_cells: Vec::new(),
            label: label.into(),
            path_label: false,
            args: String::new(),
            detail: detail.into(),
            badge: String::new(),
            cells: Vec::new(),
            tone: Tone::Plain,
            mark: None,
        }
    }

    pub fn path(label: impl Into<String>) -> Self {
        Self {
            path_label: true,
            ..Self::new(label, "")
        }
    }

    pub fn prefix(mut self, prefix: impl Into<String>) -> Self {
        self.prefix = prefix.into();
        self
    }

    pub fn custom_prefix(mut self, spans: Vec<Span<'static>>) -> Self {
        self.custom_prefix = spans;
        self
    }

    pub fn lead_cells(mut self, cells: Vec<Cell>) -> Self {
        self.lead_cells = cells;
        self
    }

    pub fn cells(mut self, cells: Vec<Cell>) -> Self {
        self.cells = cells;
        self
    }

    pub fn args(mut self, args: impl Into<String>) -> Self {
        self.args = args.into();
        self
    }

    pub fn badge(mut self, badge: impl Into<String>) -> Self {
        self.badge = badge.into();
        self
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn mark(mut self, current: bool) -> Self {
        self.mark = Some(current);
        self
    }
}
