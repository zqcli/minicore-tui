//! Translate inline byte ranges through the same line breaks used to draw them.

use std::ops::Range;
use std::sync::Arc;

use linkify::{LinkFinder, LinkKind};
use ratatui::text::{Line, Span};

use crate::transcript::layout::Link;
use crate::wrap;

#[derive(Default)]
pub(super) struct Inline {
    pub spans: Vec<Span<'static>>,
    pub bytes: usize,
    pub targets: Vec<(Range<usize>, Arc<str>)>,
}

impl Inline {
    pub fn push(&mut self, span: Span<'static>) {
        self.bytes += span.content.len();
        self.spans.push(span);
    }

    pub fn wrap(
        &self,
        width: usize,
        links: &mut Vec<Link>,
        row: usize,
        col: usize,
    ) -> Vec<Line<'static>> {
        wrap::wrap_spans_mapped(&self.spans, width, |text, lines| {
            self.map(text, lines, links, row, col);
        })
    }

    pub fn map(
        &self,
        text: &str,
        lines: &[Range<usize>],
        links: &mut Vec<Link>,
        row: usize,
        col: usize,
    ) {
        let mut emit = |range: Range<usize>, href: Arc<str>| {
            if !is_web_link(&href) {
                return;
            }
            let first = lines.partition_point(|line| line.end <= range.start);
            for (index, line) in lines.iter().enumerate().skip(first) {
                if line.start >= range.end {
                    break;
                }
                let start = line.start.max(range.start);
                let end = line.end.min(range.end);
                let left = col + wrap::width(&text[line.start..start]);
                let right = left + wrap::width(text[start..end].trim_end());
                if left < right {
                    links.push(Link {
                        row: row + index,
                        columns: left..right,
                        href: href.clone(),
                    });
                }
            }
        };
        for (range, href) in &self.targets {
            emit(range.clone(), href.clone());
        }
        if text.contains("://") {
            let mut finder = LinkFinder::new();
            finder.kinds(&[LinkKind::Url]);
            for url in finder.links(text) {
                // An explicit Markdown target owns its entire label, including URL-like text.
                let i = self
                    .targets
                    .partition_point(|(range, _)| range.end <= url.start());
                if self
                    .targets
                    .get(i)
                    .is_none_or(|(range, _)| range.start >= url.end())
                {
                    emit(url.start()..url.end(), Arc::from(url.as_str()));
                }
            }
        }
    }
}

pub(crate) fn is_web_link(href: &str) -> bool {
    href.split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && !rest.is_empty()
            && !rest.contains(char::is_control)
    })
}

pub(crate) fn plain_links(
    text: &str,
    lines: &[Range<usize>],
    links: &mut Vec<Link>,
    row: usize,
    col: usize,
) {
    Inline::default().map(text, lines, links, row, col);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::layout::{Fold, Layout, Viewport};
    use crate::transcript::{Block, Grouping, RequestKey, Transcript};
    use crate::ui::blocks;
    use crate::ui::markdown::StreamRenderer;
    use crate::ui::theme::{Palette, Styles};

    #[test]
    fn cached_cells_track_wide_labels_bare_urls_and_wrapped_destinations() {
        let href = "https://example.org/docs/full?x=1&y=2#part";
        let bare = "http://example.org/bare";
        let mut transcript = Transcript::default();
        transcript.push(Block::Assistant {
            key: RequestKey::response("00000000000000000001".parse().unwrap(), 0),
            reasoning: String::new(),
            text: format!("- 前 [**甲**乙]({href})\n\n{bare}."),
            streaming: false,
            partial: false,
            expanded: None,
        });
        let styles = Styles::of(Palette::dark());
        let mut layout = Layout::<()>::default();
        let fold = Fold::default();
        layout.prepare(&transcript, 18, fold, &mut |_, _, block| {
            let mut rows = blocks::render_rows(block, &Grouping::None, styles, 18, fold);
            rows.prepend(vec![Line::default()]);
            rows
        });
        layout.viewport = Viewport {
            top: 1,
            height: layout.total_rows() - 1,
            width: 18,
            origin: (3, 5),
            scrollbar_x: 21,
        };
        let at = |x, y| layout.link_at(x, y).map(AsRef::as_ref);
        // Viewport + reply inset + list marker + "前 ". Both cells of each glyph hit.
        assert_eq!(at(9, 5), None);
        for x in 10..14 {
            assert_eq!(at(x, 5), Some(href));
        }
        assert_eq!(at(14, 5), None);
        assert_eq!(at(21, 5), None);
        let mut hits: Vec<&str> = Vec::new();
        for y in 5..5 + layout.viewport.height as u16 {
            for x in 3..21 {
                hits.extend(at(x, y));
            }
        }
        assert_eq!(
            hits,
            [vec![href; href.len() + 4], vec![bare; bare.len()]].concat()
        );
    }

    #[test]
    fn streaming_keeps_stable_targets_and_replaces_the_tail() {
        let styles = Styles::of(Palette::dark());
        let mut stream = StreamRenderer::new(80, styles.text()).inset(2).previews();
        stream.push("[label](https://example.org/a)\n\nhttps://example.org/b");
        stream.rows(&styles);
        assert_eq!(stream.links.len(), 3);
        stream.push("?q=2");
        stream.rows(&styles);
        assert_eq!(stream.links.len(), 3);
        assert_eq!(stream.links[0].columns, 2..7);
        assert_eq!(stream.links[2].row, 2);
        assert_eq!(stream.links[2].href.as_ref(), "https://example.org/b?q=2");
        stream.reset("[https://example.org](file:///tmp/doc) [mail](mailto:https://example.org/)");
        stream.rows(&styles);
        assert!(stream.links.is_empty());
    }

    #[test]
    fn fenced_url_keeps_the_target_across_code_rails() {
        let styles = Styles::of(Palette::dark());
        let mut stream = StreamRenderer::new(14, styles.text()).inset(2).previews();
        let url = "https://example.org/code";
        stream.push(&format!("```\n{url}\n```\n"));
        stream.rows(&styles);
        assert_eq!(stream.links.len(), 2);
        for (row, link) in stream.links.iter().enumerate() {
            assert_eq!(link.row, row);
            assert_eq!(link.columns, 4..16);
            assert_eq!(link.href.as_ref(), url);
        }
    }
}
