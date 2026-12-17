//! Inline Markdown styling, CJK emphasis preprocessing, and span utilities.

use std::borrow::Cow;

use pulldown_cmark::HeadingLevel;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use super::{Builder, Open};
use crate::wrap;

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

pub(super) fn cjk_emphasis(source: &str) -> (Cow<'_, str>, bool) {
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

impl Builder<'_> {
    pub(super) fn close(&mut self, kind: impl Fn(&Open) -> bool) -> Option<Open> {
        let index = self.open.iter().rposition(kind)?;
        Some(self.open.remove(index))
    }

    /// The style of inline text in the current block with every open marker applied.
    pub(super) fn inline_style(&self) -> Style {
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

    pub(super) fn text(&mut self, text: &str) {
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
                    self.inline.push(Span::styled(" ", style));
                } else {
                    self.flush();
                }
            }
            if !part.is_empty() {
                self.inline.push(Span::styled(part.to_owned(), style));
            }
        }
    }

    /// Wraps and emits the pending inline run.
    pub(super) fn flush(&mut self) {
        if self.inline.spans.is_empty() {
            return;
        }
        let mut inline = std::mem::take(&mut self.inline);
        for open in &mut self.open {
            if let Open::Link { url, start, byte } = open {
                inline.targets.push((*byte..inline.bytes, url.clone()));
                *start = 0;
                *byte = 0;
            }
        }
        let margin = spans_width(&self.margin().1);
        let lines = inline.wrap(
            self.width.saturating_sub(margin).max(1),
            self.links,
            self.out.len(),
            margin,
        );
        self.emit(lines);
    }
}

/// Removes HTML tags, keeping the text between them.
pub(super) fn strip_tags(html: &str) -> String {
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

pub(super) fn spans_width(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|span| wrap::width(&span.content)).sum()
}
