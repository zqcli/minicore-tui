//! The unified lightweight bottom-sheet & semi-popup engine shared by every
//! selector, confirmation, approval prompt, find bar, conversation tree, and
//! the `/` command and `@` file completion popups.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::chrome;
use super::theme::Styles;
use crate::app::{picker, scrollbar};
use crate::wrap::{self, sanitize, width, wrap};

/// Default maximum list rows shown at once before windowing scrolls.
pub const MAX_ROWS: usize = 10;
/// Cells a row spends on the selection rail/pointer column (`▎ ` / `  `).
const POINTER: usize = 2;
/// Horizontal breathing gap between adjacent structured columns.
const COL_GAP: usize = 2;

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

/// Layout contract for one aligned column in a [`Sheet`].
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

    pub(super) fn display_width(&self) -> usize {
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
            args: String::new(),
            detail: detail.into(),
            badge: String::new(),
            cells: Vec::new(),
            tone: Tone::Plain,
            mark: None,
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

/// Everything a sheet draws; it owns its text, so a picker can rebuild it every frame.
pub struct Sheet {
    pub title: String,
    /// Scope or count shown at the right of the title row.
    pub status: Option<String>,
    /// Structured bottom hint items.
    pub footer: Vec<FooterItem>,
    /// Unified left-side filter/input bar.
    pub filter_bar: Option<FilterBar>,
    /// Optional clickable tabs rendered right-aligned on the toolbar row.
    pub tabs: Vec<TabItem>,
    /// Non-selectable context lines between the toolbar and the list (e.g. path breadcrumb).
    pub body: Vec<Line<'static>>,
    /// Column specs for `row.lead_cells`.
    pub lead_columns: Vec<ColumnSpec>,
    /// Column specs for `row.cells`.
    pub columns: Vec<ColumnSpec>,
    pub rows: Vec<Row>,
    /// For a prebuilt visible slice: logical first row and full list length.
    row_window: Option<(usize, usize)>,
    pub selected: Option<usize>,
    pub kind: Kind,
    /// Maximum visible rows before windowing scrolls.
    pub max_rows: usize,
    /// Lines below the list: the empty state or selected item's preview inspector.
    pub notes: Vec<Line<'static>>,
    /// Optional fixed line budget for `notes` while rows are present, so rapid
    /// `↑`/`↓` navigation never bounces the sheet height up and down.
    pub notes_height: Option<usize>,
}

impl Sheet {
    pub fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            status: None,
            footer: Vec::new(),
            filter_bar: None,
            tabs: Vec::new(),
            body: Vec::new(),
            lead_columns: Vec::new(),
            columns: Vec::new(),
            rows: Vec::new(),
            row_window: None,
            selected: None,
            kind: Kind::default(),
            max_rows: MAX_ROWS,
            notes: Vec::new(),
            notes_height: None,
        }
    }

    pub fn rows(mut self, rows: Vec<Row>) -> Self {
        self.rows = rows;
        self.row_window = None;
        self
    }

    /// Supplies the `max_rows` window around the selection, without constructing
    /// every row. Use stable column widths when off-screen rows affect sizing.
    pub fn windowed_rows(mut self, rows: Vec<Row>, first: usize, total: usize) -> Self {
        self.rows = rows;
        self.row_window = Some((first, total));
        self
    }

    fn len(&self) -> usize {
        self.row_window.map_or(self.rows.len(), |(_, total)| total)
    }

    pub fn selected(mut self, selected: Option<usize>) -> Self {
        self.selected = selected;
        self
    }

    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    pub fn search(mut self, search: impl Into<String>) -> Self {
        self.filter_bar = Some(FilterBar::filter(search, true));
        self
    }

    /// Plain text input bar (e.g. Rename Session) using `› ` instead of `/ `.
    pub fn input(mut self, value: impl Into<String>, placeholder: &'static str) -> Self {
        self.filter_bar = Some(FilterBar::input(value, placeholder));
        self
    }

    pub fn filter_bar(mut self, bar: FilterBar) -> Self {
        self.filter_bar = Some(bar);
        self
    }

    pub fn tabs(mut self, tabs: Vec<TabItem>) -> Self {
        self.tabs = tabs;
        self
    }

    pub fn lead_columns(mut self, columns: Vec<ColumnSpec>) -> Self {
        self.lead_columns = columns;
        self
    }

    pub fn columns(mut self, columns: Vec<ColumnSpec>) -> Self {
        self.columns = columns;
        self
    }

    pub fn footer(mut self, items: Vec<FooterItem>) -> Self {
        self.footer = items;
        self
    }

    pub fn kind(mut self, kind: Kind) -> Self {
        self.kind = kind;
        self
    }

    pub fn max_rows(mut self, max_rows: usize) -> Self {
        self.max_rows = max_rows.max(1);
        self
    }

    pub fn body(mut self, body: Vec<Line<'static>>) -> Self {
        self.body = body;
        self
    }

    pub fn notes(mut self, notes: Vec<Line<'static>>) -> Self {
        self.notes = notes;
        self
    }

    /// Locks the preview/notes area to `rows` lines whenever selectable rows are
    /// present, padding shorter previews and truncating longer ones to eliminate
    /// vertical jitter when stepping through items.
    pub fn notes_height(mut self, rows: usize) -> Self {
        self.notes_height = Some(rows);
        self
    }

    fn has_toolbar(&self) -> bool {
        self.filter_bar.is_some() || !self.tabs.is_empty()
    }

    fn has_hints(&self) -> bool {
        !self.footer.is_empty()
    }

    fn has_content(&self) -> bool {
        self.len() > 0 || !self.body.is_empty() || self.effective_notes_len() > 0
    }

    fn wants_header_divider(&self) -> bool {
        (self.has_toolbar() || self.has_hints()) && self.has_content()
    }

    fn visible_rows(&self) -> usize {
        self.len().min(self.max_rows)
    }

    fn effective_notes_len(&self) -> usize {
        if self.len() > 0
            && let Some(fixed) = self.notes_height
        {
            fixed
        } else {
            self.notes.len()
        }
    }

    fn needs_notes_divider(&self) -> bool {
        if self.len() == 0 {
            return false;
        }
        let target = self.effective_notes_len();
        target > 0
            && (self.notes_height.is_some()
                || self
                    .notes
                    .first()
                    .is_some_and(|line| !line.spans.is_empty()))
    }

    /// Non-list chrome rows (borders, toolbar, header hints, optional dividers, body, notes).
    fn base_chrome(&self, include_header_divider: bool) -> usize {
        let toolbar = usize::from(self.has_toolbar());
        let hints = usize::from(self.has_hints());
        let header_div = usize::from(include_header_divider);
        let notes_div = usize::from(self.needs_notes_divider());
        2 + toolbar + hints + header_div + self.body.len() + notes_div + self.effective_notes_len()
    }

    /// Rows the sheet occupies at full size (including vertical breathing padding
    /// around main content when present). Scrollable sheets use a right-edge
    /// scrollbar + top-bar progress (`k/n`) instead of spending an extra row.
    pub fn height(&self) -> u16 {
        let breathing = if self.has_content() { 2 } else { 0 };
        (self.base_chrome(self.wants_header_divider()) + breathing + self.visible_rows()) as u16
    }

    /// The sheet as `width` x `height` rows, the list shrunk to fit.
    pub fn lines(&self, styles: Styles, width: u16, height: u16) -> Vec<Line<'static>> {
        self.build_layout(styles, width, height).lines
    }

    fn title_status(&self, list_rows: usize) -> Option<String> {
        let scrolling = list_rows > 0 && self.len() > list_rows;
        match (scrolling, self.status.as_deref()) {
            (true, Some(s)) if !s.is_empty() && !s.contains(" of ") && !s.contains('/') => {
                let at = self.selected.map_or(1, |idx| idx + 1).min(self.len());
                Some(format!("{at}/{} · {s}", self.len()))
            }
            (true, None | Some("")) => {
                let at = self.selected.map_or(1, |idx| idx + 1).min(self.len());
                Some(format!("{at}/{}", self.len()))
            }
            (_, Some(s)) if !s.is_empty() => Some(s.to_owned()),
            _ => None,
        }
    }

    fn build_layout(&self, styles: Styles, width: u16, height: u16) -> BuiltLayout {
        let cells = usize::from(width);
        let height = usize::from(height);
        let visible = self.visible_rows();
        let has_content = self.has_content();
        let wants_divider = self.wants_header_divider();
        let base_with_div = self.base_chrome(wants_divider);
        let show_header_divider =
            wants_divider && (!has_content || height >= base_with_div + usize::from(visible > 0));
        let base_chrome = self.base_chrome(show_header_divider);
        let avail = height.saturating_sub(base_chrome);
        let (top_pad, bottom_pad, list) = if !has_content {
            (false, false, 0)
        } else if visible == 0 {
            (avail >= 1, avail >= 2, 0)
        } else if avail >= visible + 2 {
            (true, true, visible)
        } else if avail >= 5 {
            (true, true, (avail - 2).min(visible))
        } else {
            (false, false, avail.min(visible))
        };

        let window = picker::window(self.selected.unwrap_or(0), self.len(), list);
        let first = window.start;
        let thumb = (list > 0)
            .then(|| scrollbar::thumb(list, self.len(), first))
            .flatten();
        let row_cells = if thumb.is_some() {
            cells.saturating_sub(2).max(1)
        } else {
            cells
        };

        let status = self.title_status(list);
        let mut lines = vec![title_border(&self.title, status.as_deref(), styles, cells)];

        let toolbar_offset = if self.has_toolbar() {
            let offset = lines.len();
            lines.push(self.toolbar_line(styles, cells));
            Some(offset)
        } else {
            None
        };
        if self.has_hints() {
            lines.push(hint_line_items(&self.footer, styles, cells));
        }
        if show_header_divider {
            lines.push(hairline_divider(cells, styles));
        }
        if top_pad {
            lines.push(Line::default());
        }
        lines.extend(self.body.iter().cloned());

        let list_offset = lines.len();
        let column =
            if self.kind == Kind::Column && self.columns.is_empty() && self.lead_columns.is_empty()
            {
                self.label_column()
            } else {
                0
            };
        let show_mark_col = row_cells >= 20 && self.rows.iter().any(|r| r.mark.is_some());
        let body_avail = row_cells.saturating_sub(POINTER + usize::from(show_mark_col) * 2);
        let (lead_widths, trail_widths) = self.resolve_columns(body_avail);
        for index in window {
            lines.push(self.row_line(
                styles,
                row_cells,
                column,
                &lead_widths,
                &trail_widths,
                index,
            ));
        }

        let needs_notes_div = self.needs_notes_divider();
        if needs_notes_div {
            if bottom_pad {
                lines.push(Line::default());
            }
            lines.push(hairline_divider(cells, styles));
        }
        let target_notes = self.effective_notes_len();
        for line in self.notes.iter().take(target_notes) {
            lines.push(line.clone());
        }
        for _ in self.notes.len()..target_notes {
            lines.push(Line::default());
        }
        if !needs_notes_div && bottom_pad {
            lines.push(Line::default());
        }
        if height > 1 {
            lines.truncate(height - 1);
            let rendered_rows = lines.len().saturating_sub(list_offset).min(list);
            lines.push(closing_border(styles, cells));
            BuiltLayout {
                lines,
                toolbar_offset,
                list_offset,
                first,
                rendered_rows,
                row_cells,
                thumb,
            }
        } else {
            lines.truncate(height);
            let rendered_rows = lines.len().saturating_sub(list_offset).min(list);
            BuiltLayout {
                lines,
                toolbar_offset,
                list_offset,
                first,
                rendered_rows,
                row_cells,
                thumb,
            }
        }
    }

    fn toolbar_line(&self, styles: Styles, cells: usize) -> Line<'static> {
        let tabs_labels: Vec<&str> = self.tabs.iter().map(|t| t.label.as_str()).collect();
        let tabs_w = if self.tabs.is_empty() {
            0
        } else {
            usize::from(chrome::tabs_width(&tabs_labels))
        };
        match (&self.filter_bar, self.tabs.is_empty()) {
            (Some(bar), true) => render_filter_line(bar, cells, styles),
            (Some(bar), false) => {
                if cells >= tabs_w + 18 {
                    let filter_w = cells.saturating_sub(tabs_w + 2);
                    let mut line = render_filter_line(bar, filter_w, styles);
                    let used: usize = line.spans.iter().map(|s| width(&s.content)).sum();
                    let pad = cells.saturating_sub(used + tabs_w);
                    if pad > 0 {
                        line.spans.push(Span::raw(" ".repeat(pad)));
                    }
                    line.spans.extend(tab_spans(&self.tabs, styles));
                    line
                } else if bar.active || !bar.query.is_empty() {
                    render_filter_line(bar, cells, styles)
                } else {
                    let mut spans = vec![Span::raw("  ")];
                    spans.extend(tab_spans(&self.tabs, styles));
                    Line::from(spans)
                }
            }
            (None, false) => {
                let mut spans = vec![Span::raw("  ")];
                spans.extend(tab_spans(&self.tabs, styles));
                Line::from(spans)
            }
            (None, true) => Line::default(),
        }
    }

    /// Where the details start in a [`Kind::Column`] sheet.
    fn label_column(&self) -> usize {
        let widest = self
            .rows
            .iter()
            .map(|row| {
                let lw = width(&row.label);
                if row.args.is_empty() {
                    lw
                } else {
                    lw + 1 + width(&row.args)
                }
            })
            .max();
        widest.map_or(0, |widest| (widest + 2).clamp(12, 34))
    }

    /// Resolves aligned widths for `lead_columns` and `columns` given available
    /// body width, hiding low-priority columns first so primary text stays legible.
    fn resolve_columns(&self, body_avail: usize) -> (Vec<usize>, Vec<usize>) {
        if self.lead_columns.is_empty() && self.columns.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut lead: Vec<usize> = self
            .lead_columns
            .iter()
            .enumerate()
            .map(|(idx, spec)| {
                if body_avail < spec.min_screen {
                    return 0;
                }
                let measured = self
                    .rows
                    .iter()
                    .filter_map(|r| r.lead_cells.get(idx))
                    .map(Cell::display_width)
                    .max()
                    .unwrap_or(0);
                if measured == 0 {
                    0
                } else {
                    measured.clamp(spec.min_width, spec.max_width)
                }
            })
            .collect();

        let mut trail: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .map(|(idx, spec)| {
                if body_avail < spec.min_screen {
                    return 0;
                }
                let measured = self
                    .rows
                    .iter()
                    .filter_map(|r| r.cells.get(idx))
                    .map(Cell::display_width)
                    .max()
                    .unwrap_or(0);
                if measured == 0 {
                    0
                } else {
                    measured.clamp(spec.min_width, spec.max_width)
                }
            })
            .collect();

        let min_primary = if body_avail >= 36 {
            20
        } else {
            (body_avail / 2).max(8)
        };
        let total_cost = |l: &[usize], t: &[usize]| -> usize {
            l.iter()
                .chain(t.iter())
                .filter(|&&w| w > 0)
                .map(|&w| w + COL_GAP)
                .sum()
        };

        // Drop lowest-priority non-pinned columns until primary text retains `min_primary`.
        while total_cost(&lead, &trail) + min_primary > body_avail {
            let mut drop_candidate: Option<(bool, usize, u8)> = None;
            for (i, &w) in trail.iter().enumerate() {
                if w == 0 || self.columns[i].priority == ColumnSpec::PINNED {
                    continue;
                }
                let p = self.columns[i].priority;
                if drop_candidate.is_none_or(|(_, _, best_p)| p < best_p) {
                    drop_candidate = Some((false, i, p));
                }
            }
            for (i, &w) in lead.iter().enumerate() {
                if w == 0 || self.lead_columns[i].priority == ColumnSpec::PINNED {
                    continue;
                }
                let p = self.lead_columns[i].priority;
                if drop_candidate.is_none_or(|(_, _, best_p)| p < best_p) {
                    drop_candidate = Some((true, i, p));
                }
            }
            let Some((is_lead, idx, _)) = drop_candidate else {
                break;
            };
            if is_lead {
                lead[idx] = 0;
            } else {
                trail[idx] = 0;
            }
        }
        (lead, trail)
    }

    fn row_line(
        &self,
        styles: Styles,
        cells: usize,
        column: usize,
        lead_widths: &[usize],
        trail_widths: &[usize],
        index: usize,
    ) -> Line<'static> {
        let row = &self.rows[index - self.row_window.map_or(0, |(first, _)| first)];
        let selected = self.selected == Some(index);
        let current = row.mark == Some(true);

        let compact_mark = !self.columns.is_empty() && cells < 20;
        let pointer = match (selected, compact_mark && current) {
            (true, _) => "▎ ",
            (false, true) => "✓ ",
            (false, false) => "  ",
        };
        let mark = match row.mark {
            _ if compact_mark => "",
            Some(true) => "✓ ",
            Some(false) => "  ",
            None => "",
        };
        let pointer_style = if selected {
            styles.accent().add_modifier(Modifier::BOLD)
        } else {
            styles.accent()
        };
        let mark_style = if current {
            if selected {
                styles.selection_fg().add_modifier(Modifier::BOLD)
            } else {
                styles.accent().add_modifier(Modifier::BOLD)
            }
        } else {
            Style::default()
        };

        let label_style = resolve_primary_style(row.tone, selected, current, styles);
        let detail_style = if selected {
            styles.text()
        } else {
            styles.dim()
        };
        let args_style = if selected {
            styles.text()
        } else {
            styles.meta()
        };
        let badge_style = if selected {
            styles.text()
        } else {
            styles.meta()
        };

        let room = cells.saturating_sub(POINTER + width(mark));
        let mut spans = vec![
            Span::styled(pointer, pointer_style),
            Span::styled(mark, mark_style),
        ];

        // Structured columns path (used by Sessions, Inbox, Agents, Models, Workspace, etc.)
        if !self.lead_columns.is_empty() || !self.columns.is_empty() {
            let lead_cost: usize = lead_widths
                .iter()
                .filter(|&&w| w > 0)
                .map(|&w| w + COL_GAP)
                .sum();
            let visible_trail: Vec<(usize, usize)> = trail_widths
                .iter()
                .copied()
                .enumerate()
                .filter(|&(_, w)| w > 0)
                .collect();
            let trail_cells_sum: usize = visible_trail.iter().map(|&(_, w)| w).sum();
            let inter_trail_gaps = visible_trail.len().saturating_sub(1) * COL_GAP;
            let trail_lead_gap = if visible_trail.is_empty() {
                0
            } else if room >= lead_cost + trail_cells_sum + inter_trail_gaps + COL_GAP + 2 {
                COL_GAP
            } else if room > lead_cost + trail_cells_sum + inter_trail_gaps {
                1
            } else {
                0
            };
            let trail_cost = trail_lead_gap + trail_cells_sum + inter_trail_gaps;

            for (idx, &col_w) in lead_widths.iter().enumerate() {
                if col_w == 0 {
                    continue;
                }
                let cell = row.lead_cells.get(idx);
                push_aligned_cell(
                    &mut spans,
                    cell,
                    col_w,
                    self.lead_columns[idx].align,
                    selected,
                    styles,
                );
                spans.push(Span::raw(" ".repeat(COL_GAP)));
            }

            let primary_room = room.saturating_sub(lead_cost + trail_cost);
            let mut primary_used = 0usize;
            if primary_room > 0 {
                if !row.custom_prefix.is_empty() {
                    let pref_w: usize = row.custom_prefix.iter().map(|s| width(&s.content)).sum();
                    if pref_w < primary_room {
                        primary_used += pref_w;
                        for sp in &row.custom_prefix {
                            spans.push(sp.clone());
                        }
                    }
                } else if !row.prefix.is_empty() {
                    let pref_w = width(&row.prefix);
                    if pref_w < primary_room {
                        let pref_style = if selected {
                            styles.text()
                        } else {
                            styles.card_rail()
                        };
                        primary_used += pref_w;
                        spans.push(Span::styled(row.prefix.clone(), pref_style));
                    }
                }

                let label_budget = primary_room.saturating_sub(primary_used);
                let args_clean = sanitize(&row.args);
                let label = truncate(&row.label, label_budget);
                let lw = width(&label);
                spans.push(Span::styled(label, label_style));
                primary_used += lw;

                if !args_clean.is_empty() && primary_room > primary_used + 3 {
                    let arg =
                        wrap::truncate(&args_clean, primary_room.saturating_sub(primary_used + 1));
                    primary_used += 1 + width(&arg);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(arg, args_style));
                }
            }

            let trailing_pad = room.saturating_sub(lead_cost + primary_used + trail_cost);
            if trailing_pad > 0 && !visible_trail.is_empty() {
                spans.push(Span::raw(" ".repeat(trailing_pad)));
            }

            for (pos, &(idx, col_w)) in visible_trail.iter().enumerate() {
                let gap = if pos == 0 { trail_lead_gap } else { COL_GAP };
                if gap > 0 {
                    spans.push(Span::raw(" ".repeat(gap)));
                }
                let cell = row.cells.get(idx);
                push_aligned_cell(
                    &mut spans,
                    cell,
                    col_w.min(room),
                    self.columns[idx].align,
                    selected,
                    styles,
                );
            }

            return finish_row_line(spans, selected, styles);
        }

        // Simple rows (including the custom prefix used by /tree).
        let badge = sanitize(&row.badge);
        let badge_w = if !badge.is_empty() && room > width(&badge) + 12 {
            width(&badge)
        } else {
            0
        };
        let badge_reserve = if badge_w > 0 { badge_w + 2 } else { 0 };
        let body_room = room.saturating_sub(badge_reserve);

        let detail = sanitize(&row.detail);

        let args_clean = sanitize(&row.args);
        let used_in_body = match self.kind {
            Kind::Arrow => {
                let mut used = 0usize;
                if !row.custom_prefix.is_empty() {
                    used += row
                        .custom_prefix
                        .iter()
                        .map(|s| width(&s.content))
                        .sum::<usize>();
                    spans.extend(row.custom_prefix.iter().cloned());
                } else if !row.prefix.is_empty() {
                    used += width(&row.prefix);
                    spans.push(Span::styled(
                        row.prefix.clone(),
                        if selected {
                            styles.text()
                        } else {
                            styles.card_rail()
                        },
                    ));
                }
                let label = truncate(&row.label, body_room.saturating_sub(used));
                used += width(&label);
                spans.push(Span::styled(label, label_style));
                if !args_clean.is_empty() && body_room > used + 3 {
                    let arg = wrap::truncate(&args_clean, body_room.saturating_sub(used + 1));
                    used += 1 + width(&arg);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(arg, args_style));
                }
                if !detail.is_empty() && body_room > used + 2 {
                    let d = wrap::truncate(&detail, body_room.saturating_sub(used + 1));
                    used += 1 + width(&d);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(d, detail_style));
                }
                used
            }
            Kind::Column => {
                let col_cap = column.min(body_room.saturating_sub(4).max(8));
                let label = truncate(&row.label, col_cap);
                let mut left_w = width(&label);
                spans.push(Span::styled(label, label_style));
                if !args_clean.is_empty() && col_cap > left_w + 2 {
                    let arg = wrap::truncate(&args_clean, col_cap.saturating_sub(left_w + 1));
                    left_w += 1 + width(&arg);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(arg, args_style));
                }
                let mut used = left_w;
                let detail_room = body_room.saturating_sub(column);
                if !detail.is_empty() && detail_room > 6 {
                    let gap = column.saturating_sub(left_w).max(1);
                    let d = wrap::truncate(&detail, body_room.saturating_sub(left_w + gap));
                    used = left_w + gap + width(&d);
                    spans.push(Span::raw(" ".repeat(gap)));
                    spans.push(Span::styled(d, detail_style));
                }
                used
            }
        };

        if badge_w > 0 {
            let pad = room.saturating_sub(used_in_body + badge_w).max(2);
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(badge.into_owned(), badge_style));
        }

        finish_row_line(spans, selected, styles)
    }
}

struct BuiltLayout {
    lines: Vec<Line<'static>>,
    toolbar_offset: Option<usize>,
    list_offset: usize,
    first: usize,
    rendered_rows: usize,
    row_cells: usize,
    thumb: Option<(usize, usize)>,
}

fn finish_row_line(spans: Vec<Span<'static>>, selected: bool, styles: Styles) -> Line<'static> {
    let line = Line::from(spans);
    if selected {
        let style = if styles.is_plain() {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            styles.highlight()
        };
        line.style(style)
    } else {
        line
    }
}

/// Contrast-protected foreground for a row's primary label: neutral primary
/// text by default, crisp high-contrast `selection_fg + BOLD` when selected
/// (never blue-on-blue), while preserving semantic success/warning/failure.
fn resolve_primary_style(tone: Tone, selected: bool, current: bool, styles: Styles) -> Style {
    if selected {
        return match tone {
            Tone::Success => styles.success().add_modifier(Modifier::BOLD),
            Tone::Failure => styles.failure().add_modifier(Modifier::BOLD),
            Tone::Warning => styles.warning().add_modifier(Modifier::BOLD),
            Tone::Plain | Tone::Accent | Tone::Dim | Tone::Faint => {
                styles.selection_fg().add_modifier(Modifier::BOLD)
            }
        };
    }
    let base = match tone {
        Tone::Plain => styles.text(),
        Tone::Accent => styles.accent(),
        Tone::Dim => styles.dim(),
        Tone::Faint => styles.faint(),
        Tone::Success => styles.success(),
        Tone::Failure => styles.failure(),
        Tone::Warning => styles.warning(),
    };
    if current && matches!(tone, Tone::Plain | Tone::Dim | Tone::Accent) {
        base.add_modifier(Modifier::BOLD)
    } else {
        base
    }
}

/// Contrast-protected style for a secondary column cell or micro-glyph.
fn resolve_cell_style(tone: Tone, selected: bool, is_glyph: bool, styles: Styles) -> Style {
    if selected {
        return match tone {
            Tone::Success => styles.success().add_modifier(Modifier::BOLD),
            Tone::Failure => styles.failure().add_modifier(Modifier::BOLD),
            Tone::Warning => styles.warning().add_modifier(Modifier::BOLD),
            Tone::Accent if is_glyph => styles.selection_fg().add_modifier(Modifier::BOLD),
            Tone::Plain | Tone::Accent => styles.selection_fg(),
            Tone::Dim | Tone::Faint => styles.text(),
        };
    }
    match tone {
        Tone::Plain => styles.text(),
        Tone::Accent => styles.accent(),
        Tone::Dim => styles.dim(),
        Tone::Faint => styles.faint(),
        Tone::Success => styles.success(),
        Tone::Failure => styles.failure(),
        Tone::Warning => styles.warning(),
    }
}

fn push_aligned_cell(
    spans: &mut Vec<Span<'static>>,
    cell: Option<&Cell>,
    col_w: usize,
    align: Align,
    selected: bool,
    styles: Styles,
) {
    let Some(cell) = cell.filter(|c| !c.is_empty()) else {
        spans.push(Span::raw(" ".repeat(col_w)));
        return;
    };
    let glyph_w = cell.glyph.map_or(0, |(g, _)| width(g));
    let text_budget = col_w.saturating_sub(glyph_w);
    let clean = wrap::truncate(&sanitize(&cell.text), text_budget);
    let used = glyph_w + width(&clean);
    let pad = col_w.saturating_sub(used);

    if align == Align::Right && pad > 0 {
        spans.push(Span::raw(" ".repeat(pad)));
    }
    if let Some((glyph, g_tone)) = cell.glyph
        && glyph_w <= col_w
    {
        spans.push(Span::styled(
            glyph,
            resolve_cell_style(g_tone, selected, true, styles),
        ));
    }
    if !clean.is_empty() {
        spans.push(Span::styled(
            clean,
            resolve_cell_style(cell.tone, selected, false, styles),
        ));
    }
    if align == Align::Left && pad > 0 {
        spans.push(Span::raw(" ".repeat(pad)));
    }
}

fn render_filter_line(bar: &FilterBar, cells: usize, styles: Styles) -> Line<'static> {
    let mut spans = vec![Span::raw("  ")];
    if bar.active || !bar.query.is_empty() {
        spans.extend(
            chrome::prompt_line(
                bar.prefix,
                &bar.query,
                bar.placeholder,
                bar.active,
                cells.saturating_sub(2),
                styles,
            )
            .spans,
        );
    } else {
        let lead_w = width(bar.prefix);
        spans.push(Span::styled(bar.prefix, styles.meta()));
        spans.push(Span::styled(
            truncate(bar.placeholder, cells.saturating_sub(2 + lead_w)),
            styles.faint(),
        ));
    }
    Line::from(spans)
}

fn tab_spans(tabs: &[TabItem], styles: Styles) -> Vec<Span<'static>> {
    let mut out = Vec::with_capacity(tabs.len());
    for tab in tabs {
        let text = if tab.active {
            format!("[{}]", tab.label)
        } else {
            format!(" {} ", tab.label)
        };
        let style = if tab.active {
            styles.accent().add_modifier(Modifier::BOLD)
        } else {
            styles.dim()
        };
        out.push(Span::styled(text, style));
    }
    out
}

fn hairline_divider(cells: usize, styles: Styles) -> Line<'static> {
    if cells <= 4 {
        return Line::default();
    }
    Line::from(vec![
        Span::raw("  "),
        Span::styled("─".repeat(cells - 4), styles.faint()),
    ])
}

/// Shared top border for every bottom sheet (`─ Title ─── status ─`).
pub(crate) fn title_border(
    title: &str,
    status: Option<&str>,
    styles: Styles,
    cells: usize,
) -> Line<'static> {
    let border = styles.border();
    let title = truncate(title, cells.saturating_sub(4));
    let status = status
        .map(|s| truncate(s, cells.saturating_sub(width(&title) + 8)))
        .filter(|s| !s.is_empty());
    let used = 3 + width(&title) + status.as_ref().map_or(0, |s| width(s) + 3);
    let mut spans = vec![
        Span::styled("─ ", border),
        Span::styled(title, styles.bold()),
        Span::styled(" ", border),
        Span::styled("─".repeat(cells.saturating_sub(used)), border),
    ];
    if let Some(status) = status {
        spans.push(Span::styled(" ", border));
        spans.push(Span::styled(status, styles.dim()));
        spans.push(Span::styled(" ─", border));
    }
    Line::from(spans)
}

fn footer_item_spans(item: &FooterItem, styles: Styles) -> Vec<Span<'static>> {
    match item {
        FooterItem::Prompt { text, tone } => {
            let style = match tone {
                Tone::Failure => styles.failure().add_modifier(Modifier::BOLD),
                Tone::Warning => styles.warning().add_modifier(Modifier::BOLD),
                Tone::Accent => styles.accent().add_modifier(Modifier::BOLD),
                Tone::Success => styles.success().add_modifier(Modifier::BOLD),
                Tone::Plain => styles.bold(),
                Tone::Dim => styles.dim(),
                Tone::Faint => styles.faint(),
            };
            vec![Span::styled(sanitize(text).into_owned(), style)]
        }
        FooterItem::Key { key, label } => {
            let key_style = styles.dim().add_modifier(Modifier::BOLD);
            let mut spans = vec![Span::styled(key.clone(), key_style)];
            if !label.is_empty() {
                spans.push(Span::styled(format!(" {label}"), styles.faint()));
            }
            spans
        }
    }
}

fn footer_item_width(item: &FooterItem) -> usize {
    match item {
        FooterItem::Prompt { text, .. } => width(&sanitize(text)),
        FooterItem::Key { key, label } => {
            let kw = width(key);
            if label.is_empty() {
                kw
            } else {
                kw + 1 + width(label)
            }
        }
    }
}

/// Quiet bottom closing rule separating the sheet cleanly from the footer.
fn closing_border(styles: Styles, cells: usize) -> Line<'static> {
    Line::from(Span::styled("─".repeat(cells), styles.border()))
}

/// Shared header key-hint row with semantic prompts + right-pinned closing key
/// (`esc`), inset symmetrically by 2 cells and dropping middle keys cleanly on
/// narrow screens instead of clipping mid-word.
pub(crate) fn hint_line_items(items: &[FooterItem], styles: Styles, cells: usize) -> Line<'static> {
    if items.is_empty() || cells < 4 {
        return Line::default();
    }

    // Separate a trailing `esc` / `n/esc` key so it pins cleanly to the right edge.
    let (left_all, right_item) = match items.last() {
        Some(FooterItem::Key { key, .. })
            if items.len() > 1 && matches!(key.as_str(), "esc" | "n/esc" | "enter/esc") =>
        {
            (&items[..items.len() - 1], items.last())
        }
        _ => (items, None),
    };

    let interior = cells.saturating_sub(4); // 2-cell inset on both left and right
    let right_w = right_item.map_or(0, footer_item_width);
    let left_budget = if right_item.is_some() {
        interior.saturating_sub(right_w + 2)
    } else {
        interior
    };

    let mut kept_left: Vec<&FooterItem> = Vec::with_capacity(left_all.len());
    let mut left_w = 0usize;
    for item in left_all {
        let iw = footer_item_width(item);
        let sep = if kept_left.is_empty() { 0 } else { 2 };
        if left_w + sep + iw <= left_budget {
            left_w += sep + iw;
            kept_left.push(item);
        } else if kept_left.is_empty() {
            if let FooterItem::Prompt { text, tone } = item {
                let clipped = truncate(text, left_budget.max(4).min(interior));
                let mut spans = vec![Span::raw("  ")];
                let clipped_w = width(&clipped);
                spans.extend(footer_item_spans(
                    &FooterItem::Prompt {
                        text: clipped,
                        tone: *tone,
                    },
                    styles,
                ));
                if let Some(r) = right_item
                    && interior >= clipped_w + right_w + 2
                {
                    let pad = interior - clipped_w - right_w;
                    spans.push(Span::raw(" ".repeat(pad)));
                    spans.extend(footer_item_spans(r, styles));
                }
                return Line::from(spans);
            }
            break;
        } else {
            break;
        }
    }

    let mut spans = Vec::with_capacity(kept_left.len() * 3 + 4);
    spans.push(Span::raw("  "));
    let mut used = 0usize;
    for (idx, item) in kept_left.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("  "));
            used += 2;
        }
        let item_spans = footer_item_spans(item, styles);
        used += item_spans.iter().map(|s| width(&s.content)).sum::<usize>();
        spans.extend(item_spans);
    }

    if let Some(r) = right_item {
        let r_spans = footer_item_spans(r, styles);
        let rw: usize = r_spans.iter().map(|s| width(&s.content)).sum();
        if interior >= used + rw + usize::from(used > 0) * 2 {
            let pad = interior - used - rw;
            if pad > 0 {
                spans.push(Span::raw(" ".repeat(pad)));
            }
            spans.extend(r_spans);
        }
    }

    Line::from(spans)
}

/// Draws `sheet` into `area`.
pub fn render(frame: &mut Frame, area: Rect, styles: Styles, sheet: &Sheet) {
    let _ = render_hit(frame, area, styles, sheet);
}

/// Draws `sheet` into `area` and returns its complete mouse hit geometry
/// (rows, clickable tabs, filter bar, and right-edge scrollbar).
pub fn render_hit(frame: &mut Frame, area: Rect, styles: Styles, sheet: &Sheet) -> SheetHitArea {
    if area.is_empty() {
        return SheetHitArea::default();
    }
    let layout = sheet.build_layout(styles, area.width, area.height);
    let buf = frame.buffer_mut();

    let list_y = area.y.saturating_add(layout.list_offset as u16);
    let list_end = list_y.saturating_add(layout.rendered_rows as u16);

    // 1. Render every row on the terminal's native background so sheets match
    //    the transcript seamlessly; for the selected list row, paint the
    //    highlight band across `row_cells` only (leaving the scrollbar gutter clear).
    for (idx, line) in layout.lines.iter().enumerate() {
        let y = area.y.saturating_add(idx as u16);
        if y >= area.bottom() {
            break;
        }
        let is_list_row = y >= list_y && y < list_end;
        let max_w = if is_list_row {
            layout.row_cells as u16
        } else {
            area.width
        };
        if is_list_row {
            let row_index = layout.first + usize::from(y - list_y);
            if sheet.selected == Some(row_index) {
                let band = Rect::new(area.x, y, max_w, 1);
                if styles.is_plain() {
                    buf.set_style(band, Style::new().add_modifier(Modifier::REVERSED));
                } else {
                    chrome::paint_highlight_band(buf, band, styles);
                }
            }
        }
        // Paint spans without overriding the area/highlight band's background.
        let flat = Line::from(line.spans.clone());
        buf.set_line(area.x, y, &flat, max_w);
    }

    // 3. Re-render clickable toolbar tabs via `chrome::render_tabs` to record exact hit rects.
    let mut tabs_hits = Vec::new();
    let mut filter_hit = None;
    if let Some(tb_off) = layout.toolbar_offset {
        let tb_y = area.y.saturating_add(tb_off as u16);
        if tb_y < area.bottom() {
            let cells = usize::from(area.width);
            let labels: Vec<&str> = sheet.tabs.iter().map(|t| t.label.as_str()).collect();
            let tabs_w = if sheet.tabs.is_empty() {
                0
            } else {
                chrome::tabs_width(&labels)
            };
            let active_id = sheet
                .tabs
                .iter()
                .find(|t| t.active)
                .map(|t| t.id)
                .unwrap_or(0);
            let items: Vec<(usize, &str)> = sheet
                .tabs
                .iter()
                .map(|t| (t.id, t.label.as_str()))
                .collect();

            match (&sheet.filter_bar, sheet.tabs.is_empty()) {
                (Some(_), true) => {
                    filter_hit = Some(Rect::new(area.x, tb_y, area.width, 1));
                }
                (Some(bar), false) => {
                    if cells >= usize::from(tabs_w) + 18 {
                        let filter_w = area.width.saturating_sub(tabs_w + 2);
                        filter_hit = Some(Rect::new(area.x, tb_y, filter_w, 1));
                        let start_x = area.right().saturating_sub(tabs_w);
                        let (_, hits) = chrome::render_tabs(
                            buf,
                            start_x,
                            tb_y,
                            area.right(),
                            &items,
                            active_id,
                            styles,
                        );
                        tabs_hits = hits;
                    } else if bar.active || !bar.query.is_empty() {
                        filter_hit = Some(Rect::new(area.x, tb_y, area.width, 1));
                    } else {
                        let (_, hits) = chrome::render_tabs(
                            buf,
                            area.x.saturating_add(2),
                            tb_y,
                            area.right(),
                            &items,
                            active_id,
                            styles,
                        );
                        tabs_hits = hits;
                    }
                }
                (None, false) => {
                    let (_, hits) = chrome::render_tabs(
                        buf,
                        area.x.saturating_add(2),
                        tb_y,
                        area.right(),
                        &items,
                        active_id,
                        styles,
                    );
                    tabs_hits = hits;
                }
                (None, true) => {}
            }
        }
    }

    // 4. Draw tracked right-edge scrollbar whenever rows overflow the window.
    let scrollbar_hit = if let Some(thumb) = layout.thumb
        && layout.rendered_rows > 0
    {
        let sb_x = area.right().saturating_sub(1);
        chrome::draw_scrollbar(buf, sb_x, list_y, layout.rendered_rows, thumb, styles);
        Some(Rect::new(sb_x, list_y, 1, layout.rendered_rows as u16))
    } else {
        None
    };

    SheetHitArea {
        area,
        list_y,
        list_rows: layout.rendered_rows,
        first: layout.first,
        total: sheet.len(),
        tabs: tabs_hits,
        filter: filter_hit,
        scrollbar: scrollbar_hit,
    }
}

/// Sanitizes `text` and shortens it to `cells`, ending with `…` when cut.
pub fn truncate(text: &str, cells: usize) -> String {
    wrap::truncate(&sanitize(text), cells)
}

/// Sanitizes a filesystem path and elides from the LEFT when it exceeds
/// `max_cells`, preserving trailing path components (e.g. `…/audit/demo-api`).
pub fn elide_path_left(path: &str, max_cells: usize) -> String {
    let clean = sanitize(path);
    if max_cells == 0 {
        return String::new();
    }
    if width(&clean) <= max_cells {
        return clean.into_owned();
    }
    if max_cells == 1 {
        return "…".to_owned();
    }
    let sep = if clean.contains('\\') && !clean.contains('/') {
        '\\'
    } else {
        '/'
    };
    // Try preserving whole trailing segments first (e.g. `…/parent/leaf`).
    let segments: Vec<&str> = clean.split(sep).filter(|s| !s.is_empty()).collect();
    if segments.len() >= 2 {
        let mut chosen = Vec::new();
        let mut used = 1usize; // leading `…`
        for seg in segments.iter().rev() {
            let add = 1 + width(seg); // `sep` + segment
            if used + add <= max_cells {
                chosen.push(*seg);
                used += add;
            } else {
                break;
            }
        }
        if !chosen.is_empty() {
            chosen.reverse();
            return format!("…{sep}{}", chosen.join(&sep.to_string()));
        }
    }
    // Single segment or leaf alone exceeds budget: keep rightmost characters.
    let budget = max_cells.saturating_sub(1);
    let mut tail = Vec::new();
    let mut used = 0usize;
    for ch in clean.chars().rev() {
        let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cw > budget {
            break;
        }
        tail.push(ch);
        used += cw;
    }
    tail.reverse();
    let suffix: String = tail.into_iter().collect();
    format!("…{suffix}")
}

/// Wraps one message into sheet body lines.
pub fn body_lines(text: &str, cells: usize, style: Style) -> Vec<Line<'static>> {
    wrap(&sanitize(text), cells)
        .into_iter()
        .map(|line| Line::from(Span::styled(line, style)))
        .collect()
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::ui::theme::Palette;

    fn text(line: &Line) -> String {
        line.spans
            .iter()
            .map(|span| span.content.as_ref())
            .collect()
    }

    fn capture(sheet: &Sheet, width: u16) -> Vec<String> {
        let styles = Styles::of(Palette::dark());
        sheet
            .lines(styles, width, sheet.height())
            .iter()
            .map(text)
            .collect()
    }

    fn rows(count: usize) -> Vec<Row> {
        (0..count)
            .map(|index| Row::new(format!("row {index:02}"), format!("{index:02}")))
            .collect()
    }

    #[test]
    fn the_frame_carries_the_title_and_hints_above_with_breathing_room() {
        let sheet = Sheet::new("Title")
            .footer(vec![
                FooterItem::key("enter", "open"),
                FooterItem::key("esc", "close"),
            ])
            .status("3 sessions")
            .rows(rows(2))
            .selected(Some(0));
        // Top border (1) + hints (1) + divider (1) + top pad (1) + rows (2) + bottom pad (1) + bottom rule (1).
        assert_eq!(sheet.height(), 8);
        let lines = capture(&sheet, 40);
        assert_eq!(lines[0], format!("─ Title {} 3 sessions ─", "─".repeat(19)));
        assert!(lines[1].starts_with("  enter open "), "{:?}", lines[1]);
        assert!(lines[1].ends_with("esc close"), "{:?}", lines[1]);
        assert!(lines[2].starts_with("  ─"), "{:?}", lines[2]);
        assert_eq!(lines[3], "");
        assert_eq!(lines[4], "▎ row 00 00");
        assert_eq!(lines[5], "  row 01 01");
        assert_eq!(lines[6], "");
        assert_eq!(lines[7], "─".repeat(40));
    }

    #[test]
    fn a_search_sheet_puts_the_toolbar_above_hints_and_divider() {
        let sheet = Sheet::new("Model")
            .search("gpt")
            .footer(vec![
                FooterItem::key("enter", "select"),
                FooterItem::key("esc", "close"),
            ])
            .rows(rows(1));
        let lines = capture(&sheet, 40);
        assert_eq!(lines[1], "  / gpt▌");
        assert!(
            lines[2].contains("enter select") && lines[2].contains("esc close"),
            "{lines:?}"
        );
        assert!(lines[3].starts_with("  ─"), "{lines:?}");
        assert_eq!(lines[4], "");
        assert!(lines[5].contains("row 00"), "{lines:?}");
        assert_eq!(lines[6], "");
    }

    #[test]
    fn overflow_lists_render_a_tracked_scrollbar_and_top_progress_without_an_extra_row() {
        let palette = Palette::dark();
        let styles = Styles::of(palette);
        let sheet = Sheet::new("Models")
            .status("25 models")
            .rows(rows(25))
            .selected(Some(12));
        // Top border + top pad + MAX_ROWS + bottom pad + bottom border (no dedicated `(13/25)` line).
        assert_eq!(sheet.height(), 1 + 1 + MAX_ROWS as u16 + 1 + 1);
        let mut terminal = Terminal::new(TestBackend::new(40, sheet.height())).unwrap();
        let mut hit = SheetHitArea::default();
        terminal
            .draw(|frame| {
                hit = render_hit(frame, frame.area(), styles, &sheet);
            })
            .unwrap();
        let buffer = terminal.backend().buffer();
        let top: String = (0..40).map(|x| buffer[(x, 0)].symbol()).collect();
        assert!(top.contains("13/25 · 25 models"), "{top:?}");
        assert!(hit.scrollbar.is_some());
        let sb_x = 39;
        let track: String = (hit.list_y..hit.list_y + MAX_ROWS as u16)
            .map(|y| buffer[(sb_x, y)].symbol())
            .collect();
        assert!(track.contains('┃') && track.contains('│'), "{track:?}");
    }

    #[test]
    fn a_short_list_has_no_scrollbar() {
        let styles = Styles::of(Palette::dark());
        let sheet = Sheet::new("Models").rows(rows(10)).selected(Some(3));
        let mut terminal = Terminal::new(TestBackend::new(30, sheet.height())).unwrap();
        let mut hit = SheetHitArea::default();
        terminal
            .draw(|frame| {
                hit = render_hit(frame, frame.area(), styles, &sheet);
            })
            .unwrap();
        assert!(hit.scrollbar.is_none());
    }

    #[test]
    fn a_cramped_area_shrinks_the_list_and_keeps_the_selection() {
        let styles = Styles::of(Palette::dark());
        let sheet = Sheet::new("Models")
            .footer(vec![FooterItem::key("esc", "close")])
            .rows(rows(25))
            .selected(Some(20));
        let lines: Vec<String> = sheet.lines(styles, 30, 8).iter().map(text).collect();
        assert_eq!(lines.len(), 8);
        assert!(lines[1].contains("esc close"), "{:?}", lines[1]);
        assert!(lines.iter().any(|line| line.starts_with("▎ row 20")));
        assert_eq!(lines[7], "─".repeat(30));
    }

    #[test]
    fn windowed_rows_preserve_rendering_selection_and_scrollbar_geometry() {
        let styles = Styles::of(Palette::dark());
        let build = |rows| {
            Sheet::new("Files")
                .footer(vec![FooterItem::key("enter", "open")])
                .columns(vec![ColumnSpec::right(6, 6, 32, 3)])
                .max_rows(8)
                .rows(rows)
        };
        for total in [0usize, 1, 8, 9, 25] {
            let all: Vec<_> = (0..total)
                .map(|index| {
                    Row::new(format!("entry {index}"), "").cells(vec![Cell::new(
                        if index % 3 == 0 { "folder" } else { "file" },
                        Tone::Dim,
                    )])
                })
                .collect();
            for selected in [0, total / 2, total.saturating_sub(1)] {
                let selection = (total > 0).then_some(selected);
                let window = picker::window(selected, total, 8);
                let full = build(all.clone()).selected(selection);
                let partial = build(Vec::new())
                    .windowed_rows(all[window.clone()].to_vec(), window.start, total)
                    .selected(selection);
                assert_eq!(full.height(), partial.height());
                for width in [20, 80] {
                    for height in [4, 7, 12, 30] {
                        let mut full_terminal =
                            Terminal::new(TestBackend::new(width, height)).unwrap();
                        let mut partial_terminal =
                            Terminal::new(TestBackend::new(width, height)).unwrap();
                        let mut expected = SheetHitArea::default();
                        let mut actual = SheetHitArea::default();
                        full_terminal
                            .draw(|frame| expected = render_hit(frame, frame.area(), styles, &full))
                            .unwrap();
                        partial_terminal
                            .draw(|frame| {
                                actual = render_hit(frame, frame.area(), styles, &partial)
                            })
                            .unwrap();
                        assert_eq!(
                            full_terminal.backend().buffer(),
                            partial_terminal.backend().buffer()
                        );
                        assert_eq!(expected, actual);
                    }
                }
            }
        }
    }

    #[test]
    fn structured_columns_align_vertically_and_protect_selected_contrast() {
        for palette in [Palette::dark(), Palette::light()] {
            let styles = Styles::of(palette);
            let sheet = Sheet::new("Sessions")
                .columns(vec![
                    ColumnSpec::left(8, 12, 48, 2),
                    ColumnSpec::right(3, 5, 30, 3),
                ])
                .rows(vec![
                    Row::new("Alpha session", "").mark(true).cells(vec![
                        Cell::with_glyph("● ", Tone::Warning, "paused", Tone::Dim),
                        Cell::new("now", Tone::Faint),
                    ]),
                    Row::new("Beta", "").mark(false).cells(vec![
                        Cell::with_glyph("○ ", Tone::Faint, "idle", Tone::Faint),
                        Cell::new("12m", Tone::Faint),
                    ]),
                ])
                .selected(Some(0));
            let mut terminal = Terminal::new(TestBackend::new(60, sheet.height())).unwrap();
            let mut hit = SheetHitArea::default();
            terminal
                .draw(|frame| hit = render_hit(frame, frame.area(), styles, &sheet))
                .unwrap();
            let buf = terminal.backend().buffer();
            let row0 = hit.list_y;
            let row1 = hit.list_y + 1;
            // Unselected rows inherit the terminal's native background (`Color::Reset`), matching the transcript.
            assert_eq!(buf[(5, row1)].bg, ratatui::style::Color::Reset);
            // Selected row gets selection_bg + high-contrast selection_fg + BOLD.
            let sel_label = &buf[(4, row0)];
            assert_eq!(sel_label.bg, palette.selection_bg);
            assert_eq!(sel_label.fg, palette.selection_fg);
            assert!(sel_label.modifier.contains(Modifier::BOLD));
            // Both rows align their status dot at the exact same x column.
            let dot0 = (0..60).find(|&x| buf[(x, row0)].symbol() == "●");
            let dot1 = (0..60).find(|&x| buf[(x, row1)].symbol() == "○");
            assert_eq!(dot0, dot1);
            assert!(dot0.is_some());
        }
    }

    #[test]
    fn toolbar_combines_filter_and_clickable_tabs_on_one_row() {
        let styles = Styles::of(Palette::dark());
        let sheet = Sheet::new("Inbox")
            .filter_bar(FilterBar::filter("", false).placeholder("filter"))
            .tabs(vec![
                TabItem::new(0, "All (3)", true),
                TabItem::new(1, "Agent (1)", false),
                TabItem::new(2, "User (2)", false),
            ])
            .rows(rows(2));
        let mut terminal = Terminal::new(TestBackend::new(80, sheet.height())).unwrap();
        let mut hit = SheetHitArea::default();
        terminal
            .draw(|frame| {
                hit = render_hit(frame, frame.area(), styles, &sheet);
            })
            .unwrap();
        assert_eq!(hit.tabs.len(), 3);
        assert!(hit.filter.is_some());
        // Row 0: title, row 1: toolbar, row 2: section divider, row 3: top breathing pad, row 4: list.
        assert_eq!(hit.list_y, 4);
        let tab1 = hit.tabs[1].0;
        assert_eq!(hit.tab_at(tab1.x + 1, tab1.y), Some(1));
    }

    #[test]
    fn structured_footer_renders_prompts_without_bolding_first_word_as_key() {
        let palette = Palette::dark();
        let styles = Styles::of(palette);
        let line = hint_line_items(
            &[
                FooterItem::prompt("Remove queued message?", Tone::Failure),
                FooterItem::key("y", "remove"),
                FooterItem::key("n/esc", "cancel"),
            ],
            styles,
            72,
        );
        let rendered = text(&line);
        assert!(rendered.contains("Remove queued message?"), "{rendered:?}");
        assert!(rendered.ends_with("n/esc cancel"), "{rendered:?}");
        // Entire prompt span uses failure color (not split on first space).
        assert!(
            line.spans
                .iter()
                .any(|s| s.content == "Remove queued message?"
                    && s.style.fg == Some(palette.failure))
        );
    }

    #[test]
    fn left_path_elision_keeps_trailing_directory_segments() {
        assert_eq!(
            elide_path_left(
                "~/.gemini/antigravity-cli/brain/scratch/live_0143_audit/demo-infra",
                32
            ),
            "…/live_0143_audit/demo-infra"
        );
        assert_eq!(elide_path_left("~/short", 20), "~/short");
        assert_eq!(elide_path_left("a-very-long-single-name", 10), "…ngle-name");
    }

    #[test]
    fn the_border_uses_the_border_colour_across_the_width() {
        let palette = Palette::dark();
        let styles = Styles::of(palette);
        let sheet = Sheet::new("T");
        let mut terminal = Terminal::new(TestBackend::new(20, sheet.height())).unwrap();
        terminal
            .draw(|frame| render(frame, frame.area(), styles, &sheet))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let last = sheet.height() - 1;
        for (x, y) in [(0u16, 0u16), (19, 0), (0, last), (19, last)] {
            assert_eq!(buffer[(x, y)].symbol(), "─");
            assert_eq!(buffer[(x, y)].fg, palette.border);
        }
    }

    #[test]
    fn control_characters_never_reach_the_terminal() {
        let sheet = Sheet::new("Ti\u{1b}]52;x\u{7}tle")
            .footer(vec![FooterItem::prompt("h\u{1b}[2Jint", Tone::Plain)])
            .rows(vec![Row::new("a\u{1b}[31mred", "b\u{7}")]);
        let joined = capture(&sheet, 60).join("\n");
        assert!(joined.contains("hint"), "{joined:?}");
        assert!(!joined.contains('\u{1b}'), "{joined:?}");
        assert!(!joined.contains('\u{7}'), "{joined:?}");
    }

    #[test]
    fn truncation_keeps_the_leading_cells_and_marks_the_cut() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("abcdef", 0), "");
        assert_eq!(truncate("中文中文", 5), "中文…");
    }

    #[test]
    fn fixed_notes_height_prevents_sheet_height_bounce() {
        let short = Sheet::new("Sessions")
            .rows(rows(3))
            .notes(vec![Line::raw("  meta")])
            .notes_height(2);
        let full = Sheet::new("Sessions")
            .rows(rows(3))
            .notes(vec![Line::raw("  meta"), Line::raw("  › preview")])
            .notes_height(2);
        let tall = Sheet::new("Sessions")
            .rows(rows(3))
            .notes(vec![
                Line::raw("  meta"),
                Line::raw("  line 2"),
                Line::raw("  line 3"),
            ])
            .notes_height(2);
        assert_eq!(short.height(), full.height());
        assert_eq!(full.height(), tall.height());
        assert_eq!(capture(&short, 40).len(), usize::from(short.height()));
    }

    #[test]
    fn body_text_wraps_instead_of_being_cut() {
        let lines = body_lines(
            "Write to src/main.rs and then run the tests?",
            20,
            Style::default(),
        );
        assert!(lines.len() > 1);
        for line in &lines {
            assert!(width(&text(line)) <= 20);
        }
    }

    #[test]
    fn input_only_and_confirm_sheets_adapt_header_divider_and_breathing_room() {
        // Input-only sheet (Find / Rename): no dangling divider below hints.
        let find = Sheet::new("Find")
            .status("1 of 4")
            .filter_bar(FilterBar::filter("needle", true))
            .footer(vec![
                FooterItem::key("enter", "next"),
                FooterItem::key("esc", "close"),
            ]);
        assert_eq!(find.height(), 4);
        let find_lines = capture(&find, 44);
        assert_eq!(find_lines[1], "  / needle▌");
        assert!(
            find_lines[2].contains("enter next") && find_lines[2].ends_with("esc close"),
            "{find_lines:?}"
        );
        assert_eq!(find_lines[3], "─".repeat(44));

        // Notes-only sheet (Confirm): header hints + divider + breathing pads around notes.
        let confirm = Sheet::new("Close Session")
            .notes(vec![Line::raw("  Close current session?")])
            .footer(vec![
                FooterItem::key("y", "confirm"),
                FooterItem::key("n/esc", "cancel"),
            ]);
        assert_eq!(confirm.height(), 7);
        let confirm_lines = capture(&confirm, 44);
        assert!(
            confirm_lines[1].contains("y confirm") && confirm_lines[1].ends_with("n/esc cancel")
        );
        assert!(confirm_lines[2].starts_with("  ─"));
        assert_eq!(confirm_lines[3], "");
        assert_eq!(confirm_lines[4], "  Close current session?");
        assert_eq!(confirm_lines[5], "");
        assert_eq!(confirm_lines[6], "─".repeat(44));
    }
}
