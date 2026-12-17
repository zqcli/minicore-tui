//! Markdown to pre-wrapped styled lines, over `pulldown-cmark`. A growing message
//! renders through [`StreamRenderer`], which re-parses only the tail.

use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::theme::Styles;
use crate::transcript::layout::Link;
use crate::wrap;
use links::Inline;
pub(crate) use links::{is_web_link, plain_links};

mod blocks;
mod inline;
mod links;
mod stream;

#[cfg(test)]
mod tests;

pub use stream::StreamRenderer;

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

/// Renders `text` into lines no wider than `width`. Blocks are separated by one
/// blank line; nothing separates the items of a tight list.
pub fn render(text: &str, width: usize, styles: &Styles, base: Style) -> Vec<Line<'static>> {
    render_inner(text, width, styles, base, false, false, &mut Vec::new())
}

pub fn render_reply(text: &str, width: usize, styles: &Styles, base: Style) -> Vec<Line<'static>> {
    render_inner(text, width, styles, base, false, true, &mut Vec::new())
}

pub(super) fn append_reply(
    rows: &mut Vec<Line<'static>>,
    links: &mut Vec<Link>,
    text: &str,
    width: usize,
    styles: &Styles,
) {
    let reply = render_inner(text, width, styles, styles.text(), false, true, links);
    if reply.is_empty() {
        return;
    }
    if !rows.is_empty() {
        rows.push(Line::default());
    }
    for link in links {
        link.shift(rows.len(), super::blocks::INSET);
    }
    rows.extend(
        reply
            .into_iter()
            .map(|line| super::rails::indent(line, super::blocks::INSET)),
    );
}

fn render_inner(
    text: &str,
    width: usize,
    styles: &Styles,
    base: Style,
    streaming: bool,
    previews: bool,
    links: &mut Vec<Link>,
) -> Vec<Line<'static>> {
    let source = wrap::sanitize(text);
    if width < 4 {
        return wrap::wrapped(&source, width, base);
    }
    let (prepared, strip_sentinel) = inline::cjk_emphasis(&source);
    let mut builder = Builder {
        styles,
        base,
        width,
        strip_sentinel,
        out: Vec::new(),
        separated: true,
        inline: Inline::default(),
        links,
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

enum Open {
    Bold,
    Italic,
    Strike,
    /// `start` indexes the first label span, so the url can be compared to it.
    Link {
        url: std::sync::Arc<str>,
        start: usize,
        byte: usize,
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
    rows: Vec<Vec<Inline>>,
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
    inline: Inline,
    links: &'a mut Vec<Link>,
    open: Vec<Open>,
    heading: Option<HeadingLevel>,
    code: Option<CodeBuf>,
    lists: Vec<ListState>,
    quote: usize,
    table: Option<Table>,
    cell: bool,
}
