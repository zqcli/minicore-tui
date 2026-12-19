use ratatui::text::{Line, Span};

use super::chrome::{closing_border, hairline_divider, render_filter_line};
use super::types::{ColumnSpec, FilterBar, FooterItem, Kind, Row, TabItem};
use super::{MAX_ROWS, POINTER, hint_line_items, title_border};
use crate::app::{filter_list, scrollbar};
use crate::ui::chrome as ui_chrome;
use crate::ui::theme::Styles;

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
    /// Number of pages when the caller supplies one page of body text.
    pub page_count: usize,
    /// Column specs for `row.lead_cells`.
    pub lead_columns: Vec<ColumnSpec>,
    /// Column specs for `row.cells`.
    pub columns: Vec<ColumnSpec>,
    pub rows: Vec<Row>,
    /// For a prebuilt visible slice: logical first row and full list length.
    pub(super) row_window: Option<(usize, usize)>,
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

pub(super) struct Toolbar {
    pub row: usize,
    pub filter_width: u16,
    pub tabs: std::ops::Range<u16>,
}

pub(super) struct BuiltLayout {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) toolbar: Option<Toolbar>,
    pub(super) list_offset: usize,
    pub(super) first: usize,
    pub(super) rendered_rows: usize,
    pub(super) row_cells: usize,
    pub(super) thumb: Option<(usize, usize)>,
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
            page_count: 1,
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

    pub(super) fn len(&self) -> usize {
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

    /// Window a wrapped, non-selectable review while keeping its actions and
    /// title fixed. Clamp the caller's offset so Up works immediately after End.
    pub(crate) fn scroll_body(&mut self, scroll: &mut usize, room: u16) {
        let total = self.body.len();
        let chrome = self.base_chrome(self.wants_header_divider()) - total + 2;
        let visible = usize::from(room).saturating_sub(chrome).max(1);
        *scroll = (*scroll).min(total.saturating_sub(visible));
        if total > visible {
            let start = *scroll;
            let end = start + visible;
            self.body.truncate(end);
            self.body.drain(..start);
            let mut status = format!("↑↓ {}–{end}/{total}", start + 1);
            if let Some(scope) = self.status.take() {
                status.push_str(" · ");
                status.push_str(&scope);
            }
            self.status = Some(status);
        }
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
        let mut layout = self.build_layout(styles, width, height);
        if let Some(toolbar) = layout.toolbar.filter(|bar| !bar.tabs.is_empty()) {
            let line = &mut layout.lines[toolbar.row];
            let pad = usize::from(toolbar.tabs.start).saturating_sub(line.width());
            line.spans.push(Span::raw(" ".repeat(pad)));
            line.spans.extend(
                self.tabs
                    .iter()
                    .map(|tab| ui_chrome::tab_span(&tab.label, tab.active, styles)),
            );
        }
        layout.lines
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

    pub(super) fn build_layout(&self, styles: Styles, width: u16, height: u16) -> BuiltLayout {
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

        let window = filter_list::window(self.selected.unwrap_or(0), self.len(), list);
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

        let toolbar = self.has_toolbar().then(|| {
            let toolbar = self.toolbar(lines.len(), width);
            let line = self
                .filter_bar
                .as_ref()
                .filter(|_| toolbar.filter_width > 0)
                .map(|bar| render_filter_line(bar, usize::from(toolbar.filter_width), styles))
                .unwrap_or_default();
            lines.push(line);
            toolbar
        });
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
        lines.truncate(height - usize::from(height > 1));
        let rendered_rows = lines.len().saturating_sub(list_offset).min(list);
        let toolbar = toolbar.filter(|bar| bar.row < lines.len());
        if height > 1 {
            lines.push(closing_border(styles, cells));
        }
        BuiltLayout {
            lines,
            toolbar,
            list_offset,
            first,
            rendered_rows,
            row_cells,
            thumb,
        }
    }

    fn toolbar(&self, row: usize, width: u16) -> Toolbar {
        let (filter_width, tabs) = if let Some(bar) = &self.filter_bar {
            let labels: Vec<_> = self.tabs.iter().map(|tab| tab.label.as_str()).collect();
            let tabs_w = ui_chrome::tabs_width(&labels);
            if !self.tabs.is_empty() && width.saturating_sub(tabs_w) >= 18 {
                (width - tabs_w - 2, width - tabs_w..width)
            } else if self.tabs.is_empty() || bar.active || !bar.query.is_empty() {
                (width, 0..0)
            } else {
                (0, 2..width)
            }
        } else {
            (0, 2..width)
        };
        Toolbar {
            row,
            filter_width,
            tabs,
        }
    }
}
