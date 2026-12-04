//! Markdown to pre-wrapped styled lines, over `pulldown-cmark`. A growing message
//! renders through [`StreamRenderer`], which re-parses only the tail.

use std::borrow::Cow;

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::rails::chrome_span;
use super::theme::Styles;
use crate::wrap;

mod stream;

pub use stream::StreamRenderer;

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// Renders `text` into lines no wider than `width`. Blocks are separated by one
/// blank line; nothing separates the items of a tight list.
pub fn render(text: &str, width: usize, styles: &Styles, base: Style) -> Vec<Line<'static>> {
    render_inner(text, width, styles, base, false, false)
}

pub fn render_reply(text: &str, width: usize, styles: &Styles, base: Style) -> Vec<Line<'static>> {
    render_inner(text, width, styles, base, false, true)
}

fn render_inner(
    text: &str,
    width: usize,
    styles: &Styles,
    base: Style,
    streaming: bool,
    previews: bool,
) -> Vec<Line<'static>> {
    let source = wrap::sanitize(text);
    if width < 4 {
        return wrap::wrapped(&source, width, base);
    }
    let (prepared, strip_sentinel) = cjk_emphasis(&source);
    let mut builder = Builder {
        styles,
        base,
        width,
        strip_sentinel,
        out: Vec::new(),
        separated: true,
        spans: Vec::new(),
        open: Vec::new(),
        heading: None,
        code: None,
        lists: Vec::new(),
        quote: 0,
        table: None,
        cell: false,
    };
    for (event, range) in Parser::new_ext(&prepared, options()).into_offset_iter() {
        let diagram = previews
            && is_mermaid(&event)
            && (!streaming || range.end < prepared.len() || prepared.ends_with('\n'))
            && preview_body(&prepared[range]).is_some();
        builder.event(event, diagram);
    }
    builder.flush();
    if builder.separated {
        builder.out.pop();
    }
    builder.out
}

const PREVIEW: &str = "↗ Mermaid preview";

fn is_mermaid(event: &Event<'_>) -> bool {
    matches!(event, Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info)))
        if info.split_whitespace().next() == Some("mermaid"))
}

// CommonMark also emits TagEnd at EOF for an unfinished fence.
fn preview_body(fence: &str) -> Option<&str> {
    let (open, body) = fence.split_once('\n')?;
    let (source, last) = body.trim_end_matches(['\r', '\n']).rsplit_once('\n')?;
    let (marker, len) = stream::fence_open(open)?;
    let close = last.trim_start_matches(' ');
    let indent = last.len() - close.len();
    let close = close.trim_end_matches(' ');
    if indent > 3 || close.len() < len || !close.bytes().all(|byte| byte == marker) {
        return None;
    }
    // Bound work on the UI thread before sending text to the graph layout.
    if source.len() > 8_192 || source.lines().nth(100).is_some() {
        return None;
    }
    let kind = source
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("%%"))?
        .split_whitespace()
        .next()?;
    matches!(kind, "flowchart" | "graph" | "sequenceDiagram").then_some(source)
}

pub fn preview_source(text: &str, index: usize) -> Option<String> {
    let text = wrap::sanitize(text);
    let mut nested = 0;
    Parser::new_ext(&text, options())
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(Tag::List(_) | Tag::BlockQuote(_)) => {
                nested += 1;
                None
            }
            Event::End(TagEnd::List(_) | TagEnd::BlockQuote(_)) => {
                nested -= 1;
                None
            }
            _ if nested == 0 && is_mermaid(&event) => preview_body(&text[range]),
            _ => None,
        })
        .nth(index)
        .map(str::to_owned)
}

/// Only the renderer's underlined chrome link opens a preview, not source text.
pub fn preview_columns(line: &Line<'_>) -> Option<std::ops::Range<usize>> {
    let mut col = 0;
    for span in &line.spans {
        let end = col + wrap::width(&span.content);
        if span.style.sub_modifier.contains(Modifier::HIDDEN)
            && span.style.add_modifier.contains(Modifier::UNDERLINED)
            && span.content.starts_with('↗')
        {
            return Some(col..end);
        }
        col = end;
    }
    None
}

pub fn diagram_lines(source: &str, width: usize) -> Option<Vec<String>> {
    let picture = boxmaid::render(
        source,
        &boxmaid::Options {
            width,
            ..Default::default()
        },
    )
    .ok()?;
    let rows = picture.lines();
    (!rows.is_empty() && (width == 0 || rows.iter().all(|row| wrap::width(row) <= width)))
        .then_some(rows)
}

/// Private-use marker inserted beside `**` adjacent to CJK punctuation so
/// CommonMark's flanking rules treat `**提示：**另有` as bold, then stripped
/// from rendered text spans.
const EMPHASIS_SENTINEL: char = '\u{E000}';

fn is_cjk_punct(ch: char) -> bool {
    matches!(
        ch,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '？'
            | '！'
            | '（'
            | '）'
            | '【'
            | '】'
            | '《'
            | '》'
            | '〈'
            | '〉'
            | '「'
            | '」'
            | '『'
            | '』'
            | '〔'
            | '〕'
            | '［'
            | '］'
            | '｛'
            | '｝'
            | '“'
            | '”'
            | '‘'
            | '’'
            | '—'
            | '…'
            | '·'
            | '～'
            | '￥'
    )
}

fn cjk_emphasis(source: &str) -> (Cow<'_, str>, bool) {
    if !source.contains("**") || source.contains(EMPHASIS_SENTINEL) {
        return (Cow::Borrowed(source), false);
    }
    let mut out = String::with_capacity(source.len());
    let mut inserted = false;
    let mut fence: Option<(u8, usize)> = None;
    let mut inline_code: Option<usize> = None;
    let bytes = source.as_bytes();
    let mut line_start = true;
    let mut index = 0;
    while index < bytes.len() {
        if line_start && inline_code.is_none() {
            let line_end = source[index..]
                .find('\n')
                .map_or(bytes.len(), |offset| index + offset);
            let line = &source[index..line_end];
            let trimmed = line.trim_start_matches(' ');
            let indent = line.len() - trimmed.len();
            if let Some((marker, len)) = fence {
                let closed = indent <= 3
                    && trimmed.trim_end().bytes().all(|b| b == marker)
                    && trimmed.trim_end().len() >= len;
                if closed {
                    fence = None;
                }
                let next = (line_end + 1).min(bytes.len());
                out.push_str(&source[index..next]);
                index = next;
                line_start = true;
                continue;
            }
            if indent <= 3
                && let Some(&marker) = trimmed.as_bytes().first()
                && (marker == b'`' || marker == b'~')
            {
                let len = trimmed.bytes().take_while(|&b| b == marker).count();
                if len >= 3 {
                    fence = Some((marker, len));
                    let next = (line_end + 1).min(bytes.len());
                    out.push_str(&source[index..next]);
                    index = next;
                    line_start = true;
                    continue;
                }
            }
        }
        let ch = source[index..].chars().next().expect("valid utf-8");
        line_start = ch == '\n';
        if ch == '`' {
            let ticks = bytes[index..].iter().take_while(|&&b| b == b'`').count();
            out.push_str(&source[index..index + ticks]);
            match inline_code {
                Some(open) if open == ticks => inline_code = None,
                None => inline_code = Some(ticks),
                _ => {}
            }
            index += ticks;
            continue;
        }
        if inline_code.is_some() {
            out.push(ch);
            index += ch.len_utf8();
            continue;
        }
        if ch == '\\' && index + 1 < bytes.len() {
            let next_ch = source[index + 1..].chars().next().expect("valid utf-8");
            out.push(ch);
            out.push(next_ch);
            index += 1 + next_ch.len_utf8();
            line_start = next_ch == '\n';
            continue;
        }
        if ch == '*' {
            let stars = bytes[index..].iter().take_while(|&&b| b == b'*').count();
            if stars >= 2 {
                let prev = source[..index].chars().next_back();
                let next = source[index + stars..].chars().next();
                let needs_before = prev.is_some_and(is_cjk_punct)
                    && next.is_some_and(|c| {
                        !c.is_whitespace() && !is_cjk_punct(c) && !c.is_ascii_punctuation()
                    });
                let needs_after = next.is_some_and(is_cjk_punct)
                    && prev.is_some_and(|c| {
                        !c.is_whitespace() && !is_cjk_punct(c) && !c.is_ascii_punctuation()
                    });
                if needs_before {
                    out.push(EMPHASIS_SENTINEL);
                    inserted = true;
                }
                out.push_str(&source[index..index + stars]);
                if needs_after {
                    out.push(EMPHASIS_SENTINEL);
                    inserted = true;
                }
                index += stars;
                continue;
            }
        }
        out.push(ch);
        index += ch.len_utf8();
    }
    if inserted {
        (Cow::Owned(out), true)
    } else {
        (Cow::Borrowed(source), false)
    }
}

enum Open {
    Bold,
    Italic,
    Strike,
    /// `start` indexes the first label span, so the url can be compared to it.
    Link {
        url: String,
        start: usize,
    },
}

struct CodeBuf {
    lang: String,
    text: String,
    diagram: bool,
}

struct ListState {
    index: u64,
    ordered: bool,
    task: Option<bool>,
    /// The current item has not drawn its marker yet.
    marker_pending: bool,
    loose: bool,
    items: usize,
}

impl ListState {
    fn marker(&self) -> String {
        let bullet = if self.ordered {
            format!("{}. ", self.index)
        } else {
            "- ".to_owned()
        };
        // A task item's box is its bullet.
        match self.task {
            Some(true) => "☑ ".to_owned(),
            Some(false) => "☐ ".to_owned(),
            None => bullet,
        }
    }
}

struct Table {
    rows: Vec<Vec<Vec<Span<'static>>>>,
    /// The first row is a header and draws bold.
    header: bool,
}

struct Builder<'a> {
    styles: &'a Styles,
    base: Style,
    width: usize,
    strip_sentinel: bool,
    out: Vec<Line<'static>>,
    /// Nothing or a separator was pushed last, so no further blank is due.
    separated: bool,
    /// Pending inline run of the current paragraph, heading or table cell.
    spans: Vec<Span<'static>>,
    open: Vec<Open>,
    heading: Option<HeadingLevel>,
    code: Option<CodeBuf>,
    lists: Vec<ListState>,
    quote: usize,
    table: Option<Table>,
    cell: bool,
}

impl Builder<'_> {
    fn event(&mut self, event: Event<'_>, diagram: bool) {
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

    fn close(&mut self, kind: impl Fn(&Open) -> bool) -> Option<Open> {
        let index = self.open.iter().rposition(kind)?;
        Some(self.open.remove(index))
    }

    /// The style of inline text in the current block with every open marker applied.
    fn inline_style(&self) -> Style {
        let mut style = match self.heading {
            Some(HeadingLevel::H1) => self.styles.heading(),
            Some(HeadingLevel::H2) => self.styles.bold(),
            Some(_) => self.styles.dim().add_modifier(Modifier::BOLD),
            None if self.quote > 0 => self.styles.dim().add_modifier(Modifier::ITALIC),
            None => self.base,
        };
        for open in &self.open {
            style = match open {
                Open::Bold => style.add_modifier(Modifier::BOLD),
                Open::Italic => style.add_modifier(Modifier::ITALIC),
                Open::Strike => style.add_modifier(Modifier::CROSSED_OUT),
                Open::Link { .. } => style.patch(self.styles.link()),
            };
        }
        style
    }

    fn text(&mut self, text: &str) {
        let cleaned: Cow<'_, str> = if self.strip_sentinel && text.contains(EMPHASIS_SENTINEL) {
            Cow::Owned(text.replace(EMPHASIS_SENTINEL, ""))
        } else {
            Cow::Borrowed(text)
        };
        if let Some(code) = self.code.as_mut() {
            code.text.push_str(&cleaned);
            return;
        }
        let style = self.inline_style();
        for (index, part) in cleaned.split('\n').enumerate() {
            if index > 0 {
                if self.cell {
                    self.spans.push(Span::styled(" ", style));
                } else {
                    self.flush();
                }
            }
            if !part.is_empty() {
                self.spans.push(Span::styled(part.to_owned(), style));
            }
        }
    }

    /// Wraps and emits the pending inline run.
    fn flush(&mut self) {
        if self.spans.is_empty() {
            return;
        }
        let spans = std::mem::take(&mut self.spans);
        let lines = wrap::wrap_spans(&spans, self.inner_width());
        self.emit(lines);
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

    fn inner_width(&self) -> usize {
        let (_, rest) = self.margin();
        self.width.saturating_sub(spans_width(&rest)).max(1)
    }

    fn emit(&mut self, lines: Vec<Line<'static>>) {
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

/// Removes HTML tags, keeping the text between them.
fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn spans_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|span| wrap::width(&span.content)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::Palette;

    fn styles() -> Styles {
        Styles::of(Palette::dark())
    }

    fn plain(text: &str, width: usize) -> Vec<String> {
        render_reply(text, width, &styles(), Style::default())
            .iter()
            .map(|line| line.to_string())
            .collect()
    }

    fn styled(text: &str, width: usize) -> Vec<Line<'static>> {
        render(text, width, &styles(), Style::default())
    }

    /// The style of the first span containing `needle`.
    fn style_of(lines: &[Line<'static>], needle: &str) -> Style {
        lines
            .iter()
            .flat_map(|line| line.spans.iter())
            .find(|span| span.content.contains(needle))
            .unwrap_or_else(|| panic!("no span with {needle:?} in {lines:?}"))
            .style
    }

    #[test]
    fn headings_use_the_heading_style_by_level() {
        let source = "# One\n\n## Two\n\n### Three\n\n#### Four";
        assert_eq!(
            plain(source, 40),
            ["One", "", "Two", "", "Three", "", "Four"]
        );
        let lines = styled(source, 40);
        let heading = styles().heading();
        assert_eq!(style_of(&lines, "One"), heading);
        assert_eq!(style_of(&lines, "Two"), styles().bold());
        // Deeper levels step down cleanly without noisy underlines.
        assert_eq!(
            style_of(&lines, "Three"),
            styles().dim().add_modifier(Modifier::BOLD)
        );
        assert!(heading.add_modifier.contains(Modifier::BOLD));
        assert_eq!(heading.fg, Some(Palette::dark().heading));
    }

    #[test]
    fn renders_setext_headings() {
        assert_eq!(plain("Title\n=====\n\nbody", 40), ["Title", "", "body"]);
    }

    #[test]
    fn inline_code_is_colored_without_backticks() {
        assert_eq!(plain("Use `cargo test` now.", 40), ["Use cargo test now."]);
        let lines = styled("Use `cargo test` now.", 40);
        assert_eq!(style_of(&lines, "cargo test"), styles().code());
        assert_eq!(style_of(&lines, "cargo test").bg, None);
        let heading = styled("## Run `x`", 40);
        assert_eq!(
            style_of(&heading, "x"),
            styles().heading().patch(styles().code()),
            "code inside a heading keeps the heading weight"
        );
    }

    #[test]
    fn bold_italic_and_strikethrough_add_modifiers() {
        let lines = styled("**b** *i* ~~s~~ ***bi***", 40);
        assert_eq!(plain("**b** *i* ~~s~~ ***bi***", 40), ["b i s bi"]);
        assert_eq!(style_of(&lines, "b").add_modifier, Modifier::BOLD);
        assert_eq!(style_of(&lines, "i").add_modifier, Modifier::ITALIC);
        assert_eq!(style_of(&lines, "s").add_modifier, Modifier::CROSSED_OUT);
        assert_eq!(
            style_of(&lines, "bi").add_modifier,
            Modifier::BOLD | Modifier::ITALIC
        );
    }

    #[test]
    fn dark_mocha_distinguishes_inline_code_from_links_without_changing_light() {
        use ratatui::style::Color;

        let input = "`example` [docs](https://example.test)";
        for (palette, code, link) in [
            (
                Palette::dark(),
                Color::Rgb(0xcb, 0xa6, 0xf7),
                Color::Rgb(0x89, 0xb4, 0xfa),
            ),
            (
                Palette::light(),
                Color::Rgb(0x1e, 0x66, 0xf5),
                Color::Rgb(0x1e, 0x66, 0xf5),
            ),
        ] {
            let styles = Styles::of(palette);
            let lines = render(input, 80, &styles, styles.text());
            assert_eq!(style_of(&lines, "example").fg, Some(code));
            let link_style = style_of(&lines, "docs");
            assert_eq!(link_style.fg, Some(link));
            assert!(link_style.add_modifier.contains(Modifier::UNDERLINED));
        }
    }

    #[test]
    fn renders_links_with_their_target_once() {
        assert_eq!(
            plain("see [the docs](https://example.com/docs) here", 80),
            ["see the docs (https://example.com/docs) here"]
        );
        assert_eq!(
            plain("[https://example.com](https://example.com)", 60),
            ["https://example.com"]
        );
        assert_eq!(
            plain("[**bold** label](https://x.y)", 60),
            ["bold label (https://x.y)"],
            "a label of several spans is compared as a whole"
        );
        let lines = styled("see [the docs](https://example.com/docs)", 80);
        assert_eq!(style_of(&lines, "the docs"), styles().link());
        assert_eq!(style_of(&lines, "(https"), styles().dim());
    }

    #[test]
    fn list_bullets_take_the_bullet_color() {
        assert_eq!(plain("- one\n- two", 40), ["- one", "- two"]);
        assert_eq!(plain("1. first\n2. second", 40), ["1. first", "2. second"]);
        assert_eq!(plain("3. three\n4. four", 40), ["3. three", "4. four"]);
        let lines = styled("- one\n\n1. first", 40);
        assert_eq!(style_of(&lines, "- "), styles().meta());
        assert_eq!(style_of(&lines, "1. "), styles().meta());
    }

    #[test]
    fn nested_lists_indent_four_spaces_per_level() {
        let lines = plain("- one\n- two\n  - nested\n    - deeper\n- three", 40);
        assert_eq!(
            lines,
            [
                "- one",
                "- two",
                "    - nested",
                "        - deeper",
                "- three"
            ]
        );
        let ordered = plain("1. a\n   - b\n2. c", 40);
        assert_eq!(ordered, ["1. a", "    - b", "2. c"]);
    }

    #[test]
    fn wrapped_items_align_under_their_text() {
        assert_eq!(
            plain("- alpha beta gamma delta", 12),
            ["- alpha beta", "  gamma", "  delta"]
        );
        assert_eq!(
            plain("- top\n  - alpha beta gamma", 16),
            ["- top", "    - alpha beta", "      gamma"]
        );
        assert_eq!(
            plain("- [ ] alpha beta gamma", 16),
            ["☐ alpha beta", "  gamma"]
        );
    }

    #[test]
    fn task_boxes_replace_the_bullet() {
        let lines = styled("- [x] done\n- [ ] todo", 40);
        assert_eq!(plain("- [x] done\n- [ ] todo", 40), ["☑ done", "☐ todo"]);
        assert_eq!(style_of(&lines, "☑ "), styles().meta());
        assert_eq!(style_of(&lines, "done"), Style::default());
    }

    #[test]
    fn loose_list_items_are_separated_by_one_blank_line() {
        assert_eq!(
            plain("- a\n\n- b\n\n- c\n\nafter", 40),
            ["- a", "", "- b", "", "- c", "", "after"]
        );
    }

    #[test]
    fn hard_breaks_in_an_item_continue_under_the_text() {
        assert_eq!(plain("- a  \n  b", 40), ["- a", "  b"]);
    }

    #[test]
    fn block_quotes_draw_a_border_and_italic_dim_text() {
        assert_eq!(plain("> quoted text", 40), ["│ quoted text"]);
        assert_eq!(plain("> a\n>\n> b", 40), ["│ a", "│", "│ b"]);
        assert_eq!(plain("> a\n> > b", 40), ["│ a", "│", "│ │ b"]);
        let lines = styled("> **q**", 40);
        assert_eq!(style_of(&lines, "│ "), styles().faint());
        assert_eq!(
            style_of(&lines, "q"),
            styles()
                .dim()
                .add_modifier(Modifier::ITALIC | Modifier::BOLD)
        );
        let wrapped = plain("> alpha beta gamma", 12);
        assert_eq!(wrapped, ["│ alpha beta", "│ gamma"]);
    }

    #[test]
    fn rules_span_the_width_up_to_eighty_cells() {
        let rule = plain("a\n\n---\n\nb", 10);
        assert_eq!(rule, ["a", "", "─".repeat(10).as_str(), "", "b"]);
        assert_eq!(plain("---", 120), ["─".repeat(80)]);
        assert_eq!(style_of(&styled("---", 20), "─"), styles().faint());
    }

    #[test]
    fn closed_mermaid_renders_chinese_flowcharts_and_sequences() {
        for fence in ["```", "~~~~"] {
            for source in [
                "flowchart LR\n  A[主会话] <--> B[子代理]",
                "sequenceDiagram\n  participant A as 主会话\n  participant B as 子代理\n  A->>B: 请求\n  B-->>A: 回复",
            ] {
                let rows = plain(&format!("{fence}mermaid\n{source}\n{fence}"), 80);
                assert_eq!(rows[0], "│ ↗ Mermaid preview");
                assert!(rows.iter().all(|row| wrap::width(row) <= 80));
                let text = rows.join("\n");
                assert!(text.contains("主会话") && text.contains("子代理"), "{text}");
                assert!(text.contains('─'), "{text}");
                assert!(text.contains('◄') && text.contains('►'), "{text}");
                assert!(!text.contains(source.lines().next().unwrap()), "{text}");
            }
        }
    }

    #[test]
    fn open_unsupported_or_nested_mermaid_keeps_source() {
        let flow = "```mermaid\nflowchart LR\n  A[Long label] --> B[Other label]";
        for (source, width) in [
            (flow.to_owned(), 80),
            (format!("{flow}\n    ```"), 80),
            (
                "> ```mermaid\n> flowchart LR\n> A --> B\n> ```".to_owned(),
                80,
            ),
            ("```mermaid\npie\n\"A\" : 1\n```".to_owned(), 80),
        ] {
            let rows = plain(&source, width);
            assert!(rows[0].contains("mermaid") && !rows[0].contains("preview"));
            assert!(rows.iter().all(|row| wrap::width(row) <= width));
        }
    }

    #[test]
    fn wide_mermaid_keeps_a_link_and_click_ordinals_skip_unsupported_fences() {
        let text = "```mermaid\npie\n\"A\" : 1\n```\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n```mermaid\nsequenceDiagram\nparticipant A as Long label\nparticipant B as Other label\nA->>B: request\n```";
        let rows = render_reply(text, 12, &styles(), Style::default());
        assert_eq!(rows.iter().filter_map(preview_columns).count(), 2);
        assert!(
            rows.iter()
                .any(|row| row.to_string().contains("sequenceDi"))
        );
        assert!(preview_source(text, 0).unwrap().starts_with("flowchart LR"));
        assert!(
            preview_source(text, 1)
                .unwrap()
                .starts_with("sequenceDiagram")
        );
        assert_eq!(preview_source(text, 2), None);
    }

    #[test]
    fn mermaid_stream_waits_for_a_complete_closing_line() {
        let styles = styles();
        let mut stream = StreamRenderer::new(80, styles.text()).previews();
        stream.push("```mermaid\nflowchart LR\nA --> B\n");
        assert_eq!(stream.rows(&styles)[0][0].to_string(), "│ mermaid");
        stream.push("```");
        assert_eq!(stream.rows(&styles)[0][0].to_string(), "│ mermaid");
        stream.push("\n");
        assert_eq!(
            stream.rows(&styles)[0][0].to_string(),
            "│ ↗ Mermaid preview"
        );
        stream.push("\nThen continue.");
        assert_eq!(
            stream.rows(&styles)[0][0].to_string(),
            "│ ↗ Mermaid preview"
        );
    }

    #[test]
    fn code_blocks_name_their_language_and_indent_the_body_without_fences() {
        let lines = plain("```rust\nfn main() {\n    body();\n}\n```", 40);
        assert_eq!(lines, ["│ rust", "│ fn main() {", "│     body();", "│ }"]);
        let rendered = styled("```py\nx = 1\n```", 40);
        assert_eq!(style_of(&rendered, "py").fg, styles().faint().fg);
        assert_eq!(style_of(&rendered, "x = 1"), styles().code_block());
        assert!(
            rendered
                .iter()
                .flat_map(|line| line.spans.iter())
                .all(|span| span.style.bg.is_none())
        );
        assert_eq!(plain("```\na\n\nb\n```", 40), ["│ a", "│", "│ b"]);
        assert_eq!(
            plain("```\nabcdefghij\n```", 8),
            ["│ abcdef", "│ ghij"],
            "long code lines break by cells and keep the chrome rail"
        );
    }

    #[test]
    fn code_blocks_in_list_items_follow_the_item_text() {
        assert_eq!(
            plain("- run:\n\n  ```sh\n  ls\n  ```", 40),
            ["- run:", "  sh", "    ls"]
        );
    }

    #[test]
    fn tables_draw_a_box_with_bold_headers_and_one_header_rule() {
        let lines = plain("| name | value |\n|---|---|\n| a | 1 |\n| bb | 22 |\n", 60);
        assert_eq!(
            lines,
            [
                "┌──────┬───────┐",
                "│ name │ value │",
                "├──────┼───────┤",
                "│ a    │ 1     │",
                "│ bb   │ 22    │",
                "└──────┴───────┘",
            ]
        );
        let rendered = styled("| h |\n|---|\n| `c` |", 40);
        assert!(
            style_of(&rendered, "h")
                .add_modifier
                .contains(Modifier::BOLD)
        );
        assert_eq!(style_of(&rendered, "c"), styles().code());
    }

    #[test]
    fn shrunk_tables_wrap_the_widest_column() {
        let source = "| k | description |\n|---|---|\n| a | one two three four |\n";
        let lines = plain(source, 20);
        assert!(
            lines.iter().all(|line| wrap::width(line) <= 20),
            "{lines:?}"
        );
        assert_eq!(
            lines,
            [
                "┌───┬──────────────┐",
                "│ k │ description  │",
                "├───┼──────────────┤",
                "│ a │ one two      │",
                "│   │ three four   │",
                "└───┴──────────────┘",
            ]
        );
    }

    #[test]
    fn table_cells_take_inline_html_and_breaks() {
        let text = plain("| A | B |\n|---|---|\n| x | y<br>z |\n\nAfter.", 40);
        assert!(text.iter().any(|row| row.contains("yz")), "{text:?}");
        assert_eq!(text.last().unwrap(), "After.");
        assert_eq!(text[text.len() - 2], "");
    }

    #[test]
    fn renders_narrow_tables_as_labelled_lines() {
        let lines = plain("| name | value |\n|---|---|\n| aa | 1 |\n", 12);
        let joined = lines.join("\n");
        assert!(joined.contains("name: aa"), "{joined}");
        assert!(joined.contains("value: 1"), "{joined}");
    }

    #[test]
    fn drops_html_tags_instead_of_leaking_markup() {
        assert_eq!(plain("a <b>bold</b> word", 40), ["a bold word"]);
    }

    #[test]
    fn wraps_prose_between_words() {
        let lines = plain("alpha beta gamma delta epsilon zeta", 12);
        assert!(lines.iter().all(|line| wrap::width(line) <= 12));
        assert_eq!(lines.join(" "), "alpha beta gamma delta epsilon zeta");
    }

    #[test]
    fn exactly_one_blank_row_follows_every_block_but_the_last() {
        let source = "# head\n\npara\n- item\n\n> quote\n\n---\n\n```\ncode\n```\n\n| a |\n|---|\n| b |\n\nend";
        assert_eq!(
            plain(source, 20),
            [
                "head",
                "",
                "para",
                "",
                "- item",
                "",
                "│ quote",
                "",
                "─".repeat(20).as_str(),
                "",
                "│ code",
                "",
                "┌───┐",
                "│ a │",
                "├───┤",
                "│ b │",
                "└───┘",
                "",
                "end",
            ]
        );
        assert_eq!(
            plain("first\n\nsecond\n\nthird", 40),
            ["first", "", "second", "", "third"]
        );
        assert_eq!(plain("- item\n\npara", 40), ["- item", "", "para"]);
    }

    #[test]
    fn strips_ansi_from_agent_text() {
        assert_eq!(plain("\u{1b}[31mred\u{1b}[0m text", 40), ["red text"]);
    }

    #[test]
    fn narrow_width_falls_back_to_plain_wrapping() {
        let lines = plain("some text here", 3);
        assert!(lines.iter().all(|line| wrap::width(line) <= 3));
    }

    #[test]
    fn cjk_bold_adjacent_to_fullwidth_punctuation_renders_bold_outside_code() {
        let lines = styled("**提示：**另有内容，以及这是**「重点」**说明。", 80);
        assert_eq!(
            plain("**提示：**另有内容，以及这是**「重点」**说明。", 80),
            ["提示：另有内容，以及这是「重点」说明。"]
        );
        assert_eq!(style_of(&lines, "提示：").add_modifier, Modifier::BOLD);
        assert_eq!(style_of(&lines, "「重点」").add_modifier, Modifier::BOLD);
        assert_eq!(style_of(&lines, "另有").add_modifier, Modifier::empty());
        assert_eq!(
            plain("Keep `**提示：**另有` literal.", 80),
            ["Keep **提示：**另有 literal."]
        );
        assert_eq!(plain("```\n**提示：**另有\n```", 80), ["│ **提示：**另有"]);
    }

    #[test]
    fn cjk_emphasis_does_not_leak_markers_into_indented_code() {
        assert_eq!(plain("    **提示：**另有", 80), ["│ **提示：**另有"]);
        assert_eq!(
            plain("**提示：**正文\n\n    **提示：**代码", 80),
            ["提示：正文", "", "│ **提示：**代码"]
        );
    }

    #[test]
    fn literal_private_use_characters_remain_in_code_and_text() {
        assert_eq!(plain("literal \u{E000}", 80), ["literal \u{E000}"]);
        assert_eq!(
            plain("    \u{E000} **提示：**代码", 80),
            ["│ \u{E000} **提示：**代码"]
        );
        assert_eq!(
            plain("`\u{E000} **提示：**代码`", 80),
            ["\u{E000} **提示：**代码"]
        );
    }
}
