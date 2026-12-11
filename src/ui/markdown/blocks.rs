//! Block-level Markdown event handling, code blocks, lists, quotes, and tables.

use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use super::inline::{spans_width, strip_tags};
use super::{Builder, CodeBuf, ListState, Open, PREVIEW, Table, diagram_lines};
use crate::ui::rails::chrome_span;
use crate::wrap;

impl Builder<'_> {
    pub(super) fn event(&mut self, event: Event<'_>, diagram: bool) {
        match event {
            Event::Start(tag) => self.start(tag, diagram),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.text(&text),
            Event::Code(text) => {
                let style = self.inline_style().patch(self.styles.code());
                self.spans.push(Span::styled(text.into_string(), style));
            }
            Event::SoftBreak => self.spans.push(Span::styled(" ", self.inline_style())),
            Event::HardBreak => {
                if self.cell {
                    self.spans.push(Span::styled(" ", self.inline_style()));
                } else {
                    self.flush();
                }
            }
            Event::Rule => {
                self.flush();
                self.blank();
                let rule = "─".repeat(self.inner_width().min(80));
                self.emit(vec![Line::from(Span::styled(rule, self.styles.faint()))]);
            }
            Event::Html(html) | Event::InlineHtml(html) => {
                let text = strip_tags(&html);
                if !text.trim().is_empty() {
                    self.text(&text);
                }
            }
            Event::FootnoteReference(name) => self.text(&format!("[{name}]")),
            Event::TaskListMarker(done) => {
                if let Some(list) = self.lists.last_mut() {
                    list.task = Some(done);
                }
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>, diagram: bool) {
        match tag {
            Tag::Paragraph => match self.lists.last_mut() {
                Some(list) => list.loose = true,
                None => self.blank(),
            },
            Tag::Heading { level, .. } => {
                self.flush();
                self.blank();
                // Like every other block, a heading shows no Markdown syntax;
                // its level is in the style.
                self.heading = Some(level);
            }
            Tag::CodeBlock(kind) => {
                self.flush();
                self.blank();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_owned(),
                    CodeBlockKind::Indented => String::new(),
                };
                self.code = Some(CodeBuf {
                    lang,
                    text: String::new(),
                    diagram: diagram && self.lists.is_empty() && self.quote == 0,
                });
            }
            Tag::BlockQuote(_) => {
                self.flush();
                self.blank();
                self.quote += 1;
            }
            Tag::List(start) => {
                self.flush();
                self.blank();
                self.lists.push(ListState {
                    index: start.unwrap_or(1),
                    ordered: start.is_some(),
                    task: None,
                    marker_pending: false,
                    loose: false,
                    items: 0,
                });
            }
            Tag::Item => {
                self.flush();
                if self
                    .lists
                    .last()
                    .is_some_and(|list| list.loose && list.items > 0)
                {
                    self.separate();
                }
                if let Some(list) = self.lists.last_mut() {
                    list.items += 1;
                    list.task = None;
                    list.marker_pending = true;
                }
            }
            Tag::Table(_) => {
                self.flush();
                self.blank();
                self.table = Some(Table {
                    rows: Vec::new(),
                    header: false,
                });
            }
            Tag::TableHead | Tag::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    table.rows.push(Vec::new());
                    table.header |= matches!(tag, Tag::TableHead);
                }
            }
            Tag::TableCell => self.cell = true,
            Tag::Emphasis => self.open.push(Open::Italic),
            Tag::Strong => self.open.push(Open::Bold),
            Tag::Strikethrough => self.open.push(Open::Strike),
            Tag::Link { dest_url, .. } => {
                let url = dest_url.strip_prefix("mailto:").unwrap_or(&dest_url);
                self.open.push(Open::Link {
                    url: url.to_owned(),
                    start: self.spans.len(),
                });
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => self.flush(),
            TagEnd::Heading(_) => {
                self.flush();
                self.heading = None;
            }
            TagEnd::CodeBlock => {
                if let Some(code) = self.code.take() {
                    self.code_block(&code);
                }
            }
            TagEnd::BlockQuote(_) => {
                self.flush();
                self.quote = self.quote.saturating_sub(1);
            }
            TagEnd::List(_) => {
                self.flush();
                self.lists.pop();
            }
            TagEnd::Item => {
                self.flush();
                if self.lists.last().is_some_and(|list| list.marker_pending) {
                    self.emit(vec![Line::default()]);
                }
                if let Some(list) = self.lists.last_mut() {
                    list.index += 1;
                }
            }
            TagEnd::TableCell => {
                self.cell = false;
                let spans = std::mem::take(&mut self.spans);
                if let Some(row) = self.table.as_mut().and_then(|table| table.rows.last_mut()) {
                    row.push(spans);
                }
            }
            TagEnd::Table => {
                if let Some(table) = self.table.take() {
                    self.table_block(&table);
                }
            }
            TagEnd::Emphasis => {
                self.close(|open| matches!(open, Open::Italic));
            }
            TagEnd::Strong => {
                self.close(|open| matches!(open, Open::Bold));
            }
            TagEnd::Strikethrough => {
                self.close(|open| matches!(open, Open::Strike));
            }
            TagEnd::Link => {
                if let Some(Open::Link { url, start }) =
                    self.close(|open| matches!(open, Open::Link { .. }))
                {
                    let start = start.min(self.spans.len());
                    let label: String = self.spans[start..]
                        .iter()
                        .map(|span| span.content.as_ref())
                        .collect();
                    let label = label.trim();
                    if !label.is_empty() && label != url {
                        let suffix = format!(" ({url})");
                        self.spans.push(Span::styled(suffix, self.styles.dim()));
                    }
                }
            }
            _ => {}
        }
    }

    /// The quote borders and list indentation in front of a block's first line
    /// (with the item marker) and of every later line.
    fn margin(&self) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
        let mut rest = Vec::new();
        for _ in 0..self.quote {
            rest.push(Span::styled("│ ", self.styles.faint()));
        }
        let mut first = rest.clone();
        if let Some(list) = self.lists.last() {
            let indent = "    ".repeat(self.lists.len() - 1);
            let marker = list.marker();
            rest.push(Span::raw(format!(
                "{indent}{}",
                " ".repeat(wrap::width(&marker))
            )));
            if !indent.is_empty() {
                first.push(Span::raw(indent));
            }
            first.push(Span::styled(marker, self.styles.meta()));
        }
        (first, rest)
    }

    pub(super) fn inner_width(&self) -> usize {
        let (_, rest) = self.margin();
        self.width.saturating_sub(spans_width(&rest)).max(1)
    }

    pub(super) fn emit(&mut self, lines: Vec<Line<'static>>) {
        let (first, rest) = self.margin();
        for line in lines {
            let marker = self
                .lists
                .last_mut()
                .is_some_and(|list| std::mem::take(&mut list.marker_pending));
            let mut spans = if marker { first.clone() } else { rest.clone() };
            spans.extend(line.spans);
            self.out.push(Line::from(spans));
            self.separated = false;
        }
    }

    /// Separates this block from the previous one; blocks inside a list item stay packed.
    fn blank(&mut self) {
        if self.lists.is_empty() {
            self.separate();
        }
    }

    fn separate(&mut self) {
        if self.separated {
            return;
        }
        let line = if self.quote == 0 {
            Line::default()
        } else {
            let border = "│ ".repeat(self.quote).trim_end().to_owned();
            Line::from(Span::styled(border, self.styles.faint()))
        };
        self.out.push(line);
        self.separated = true;
    }

    fn code_block(&mut self, code: &CodeBuf) {
        let width = self.inner_width();
        let fence = self.styles.faint();
        let body = self.styles.code_block();
        let top_level = self.lists.is_empty() && self.quote == 0;
        let rail = || {
            if top_level {
                chrome_span(Span::styled("│ ", fence))
            } else {
                Span::raw("  ")
            }
        };
        let text = code.text.strip_suffix('\n').unwrap_or(&code.text);
        let room = width.saturating_sub(2);
        let diagram = (code.diagram && room != 0)
            .then(|| diagram_lines(text, room))
            .flatten();
        let (label, label_style) = if code.diagram {
            (PREVIEW, self.styles.link())
        } else {
            (code.lang.as_str(), fence)
        };
        // The language names the block; a light chrome rail frames top-level
        // code blocks without ever appearing in copied selection text.
        let mut lines: Vec<Line<'static>> = (!label.is_empty())
            .then(|| {
                if top_level {
                    Line::from(vec![
                        chrome_span(Span::styled("│ ", fence)),
                        chrome_span(Span::styled(wrap::truncate(label, room), label_style)),
                    ])
                } else {
                    Line::from(Span::styled(wrap::truncate(label, width), fence))
                }
            })
            .into_iter()
            .collect();
        if let Some(diagram) = diagram {
            lines.extend(
                diagram
                    .into_iter()
                    .map(|line| Line::from(vec![rail(), Span::styled(line, body)])),
            );
            self.emit(lines);
            return;
        }
        for line in text.split('\n') {
            if line.is_empty() {
                lines.push(if top_level {
                    Line::from(vec![chrome_span(Span::styled("│", fence))])
                } else {
                    Line::default()
                });
                continue;
            }
            for chunk in wrap::char_breaks(line, width.saturating_sub(2)) {
                lines.push(Line::from(vec![
                    rail(),
                    Span::styled(line[chunk].to_owned(), body),
                ]));
            }
        }
        self.emit(lines);
    }

    fn table_block(&mut self, table: &Table) {
        let columns = table.rows.iter().map(Vec::len).max().unwrap_or(0);
        if columns == 0 {
            return;
        }
        let room = self.inner_width().saturating_sub(3 * columns + 1);
        if room < 3 * columns {
            self.table_stacked(table, columns);
            return;
        }
        let mut widths = vec![1; columns];
        for row in &table.rows {
            for (column, cell) in row.iter().enumerate() {
                widths[column] = widths[column].max(spans_width(cell));
            }
        }
        // Shrinking the widest column first keeps short columns unwrapped.
        while widths.iter().sum::<usize>() > room {
            if let Some(widest) = widths.iter_mut().max() {
                *widest -= 1;
            }
        }
        let border = self.base;
        let rule = |left: &str, middle: &str, right: &str| {
            let runs: Vec<String> = widths.iter().map(|width| "─".repeat(*width)).collect();
            let joint = format!("─{middle}─");
            Line::from(Span::styled(
                format!("{left}─{}─{right}", runs.join(&joint)),
                border,
            ))
        };
        let rows: Vec<Vec<Vec<Line<'static>>>> = table
            .rows
            .iter()
            .map(|row| {
                (0..columns)
                    .map(|column| {
                        let spans = row.get(column).map(Vec::as_slice).unwrap_or_default();
                        wrap::wrap_spans(spans, widths[column])
                    })
                    .collect()
            })
            .collect();
        let height = |cells: &[Vec<Line<'static>>]| cells.iter().map(Vec::len).max().unwrap_or(1);
        // A rule under the header; between body rows only when a row wraps,
        // where it shows where one row ends.
        let body_start = usize::from(table.header);
        let ruled = rows.iter().skip(body_start).any(|cells| height(cells) > 1);
        let mut lines = vec![rule("┌", "┬", "┐")];
        for (index, cells) in rows.iter().enumerate() {
            let bold = index == 0 && table.header;
            let height = height(cells);
            for line_index in 0..height {
                let mut spans = vec![Span::styled("│ ", border)];
                for (column, cell) in cells.iter().enumerate() {
                    if column > 0 {
                        spans.push(Span::styled(" │ ", border));
                    }
                    let content = cell
                        .get(line_index)
                        .map(|line| line.spans.clone())
                        .unwrap_or_default();
                    let used = spans_width(&content);
                    for mut span in content {
                        if bold {
                            span.style = span.style.add_modifier(Modifier::BOLD);
                        }
                        spans.push(span);
                    }
                    spans.push(Span::raw(" ".repeat(widths[column].saturating_sub(used))));
                }
                spans.push(Span::styled(" │", border));
                lines.push(Line::from(spans));
            }
            if index + 1 < rows.len() && (ruled || index + 1 == body_start) {
                lines.push(rule("├", "┼", "┤"));
            }
        }
        lines.push(rule("└", "┴", "┘"));
        self.emit(lines);
    }

    /// Columns too narrow for a grid: one labelled value per line.
    fn table_stacked(&mut self, table: &Table, columns: usize) {
        let width = self.inner_width();
        let text_of = |row: &[Vec<Span<'static>>], column: usize| -> String {
            row.get(column)
                .map(|spans| spans.iter().map(|span| span.content.as_ref()).collect())
                .unwrap_or_default()
        };
        let header: Vec<String> = (0..columns)
            .map(|column| text_of(&table.rows[0], column))
            .collect();
        for (index, row) in table.rows.iter().enumerate() {
            if index > 0 {
                self.blank();
            }
            let mut lines = Vec::new();
            for (column, label) in header.iter().enumerate() {
                let value = text_of(row, column);
                let text = if index == 0 || label.is_empty() || *label == value {
                    value
                } else {
                    format!("{label}: {value}")
                };
                for (line_index, line) in wrap::wrap(&text, width).into_iter().enumerate() {
                    let style = if line_index == 0 {
                        self.base.add_modifier(Modifier::BOLD)
                    } else {
                        self.base
                    };
                    lines.push(Line::from(Span::styled(line, style)));
                }
            }
            self.emit(lines);
        }
    }
}
