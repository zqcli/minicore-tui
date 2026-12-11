//! Caret movement, projected line geometry, and grapheme-boundary helpers.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use super::Composer;
use crate::wrap;

impl Composer {
    // ---- movement -----------------------------------------------------

    pub fn move_left(&mut self) {
        if let Some(range) = self.selection() {
            self.cursor = range.start;
            self.anchor = None;
            self.column = None;
            return;
        }
        self.anchor = None;
        self.cursor = match self.paste_ending_at(self.cursor) {
            Some(paste) => paste.range.start,
            None => prev_grapheme(&self.text, self.cursor),
        };
        self.column = None;
    }

    pub fn move_right(&mut self) {
        if let Some(range) = self.selection() {
            self.cursor = range.end;
            self.anchor = None;
            self.column = None;
            return;
        }
        self.anchor = None;
        self.cursor = match self.paste_starting_at(self.cursor) {
            Some(paste) => paste.range.end,
            None => next_grapheme(&self.text, self.cursor),
        };
        self.column = None;
    }

    pub fn move_home(&mut self) {
        self.anchor = None;
        self.cursor = self.line_edge(false);
        self.column = None;
    }

    pub fn move_end(&mut self) {
        self.anchor = None;
        self.cursor = self.line_edge(true);
        self.column = None;
    }

    /// Moves one logical line up. False on the first line, where the caller
    /// may switch to prompt recall.
    pub fn move_up(&mut self) -> bool {
        self.move_row(false)
    }

    /// Moves one logical line down. False on the last line.
    pub fn move_down(&mut self) -> bool {
        self.move_row(true)
    }

    pub fn move_word_left(&mut self) {
        self.anchor = None;
        if let Some(paste) = self.paste_ending_at(self.cursor) {
            self.cursor = paste.range.start;
            self.column = None;
            return;
        }
        let mut at = self.cursor;
        while at > 0 {
            let prev = prev_grapheme(&self.text, at);
            if !self.text[prev..at].chars().all(char::is_whitespace) {
                break;
            }
            at = prev;
        }
        while at > 0 {
            if let Some(paste) = self.paste_ending_at(at) {
                at = paste.range.start;
                break;
            }
            let prev = prev_grapheme(&self.text, at);
            if self.text[prev..at].chars().all(char::is_whitespace) {
                break;
            }
            at = prev;
        }
        self.cursor = at;
        self.column = None;
    }

    pub fn move_word_right(&mut self) {
        self.anchor = None;
        let mut at = self.cursor;
        if let Some(paste) = self.paste_starting_at(at) {
            at = paste.range.end;
        } else {
            while at < self.text.len() {
                let next = next_grapheme(&self.text, at);
                if self.paste_starting_at(next).is_some()
                    || self.text[at..next].chars().all(char::is_whitespace)
                {
                    break;
                }
                at = next;
            }
        }
        while at < self.text.len() {
            let next = next_grapheme(&self.text, at);
            if !self.text[at..next].chars().all(char::is_whitespace) {
                break;
            }
            at = next;
        }
        self.cursor = at;
        self.column = None;
    }

    // ---- line geometry ------------------------------------------------

    /// Visible row around the projected caret, with paste chips already folded.
    fn projected_row(&self, display: &str) -> (usize, Range<usize>) {
        let cursor = self.display_cursor();
        let start = display[..cursor].rfind('\n').map_or(0, |at| at + 1);
        let end = display[cursor..]
            .find('\n')
            .map_or(display.len(), |at| cursor + at);
        (cursor, start..end)
    }

    pub(super) fn line_edge(&self, end: bool) -> usize {
        let (_, row) = self.projected_row(&self.display());
        self.projection().raw(if end { row.end } else { row.start })
    }

    fn move_row(&mut self, down: bool) -> bool {
        self.anchor = None;
        let display = self.display();
        let (cursor, row) = self.projected_row(&display);
        let (start, next) = if down {
            let start = row.end + 1;
            let Some(rest) = display.get(start..) else {
                return false;
            };
            (start, rest.split('\n').next().unwrap_or_default())
        } else {
            if row.start == 0 {
                return false;
            }
            let previous = &display[..row.start - 1];
            let start = previous.rfind('\n').map_or(0, |at| at + 1);
            (start, &previous[start..])
        };
        let column = self
            .column
            .unwrap_or_else(|| wrap::width(&display[row.start..cursor]));
        let mut used = 0;
        let offset = next.grapheme_indices(true).find_map(|(at, grapheme)| {
            used += wrap::width(grapheme);
            (used > column).then_some(at)
        });
        self.cursor = self.projection().raw(start + offset.unwrap_or(next.len()));
        self.column = Some(column);
        true
    }
}

pub(super) fn prev_grapheme(text: &str, cursor: usize) -> usize {
    text[..cursor]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(at, _)| at)
}

pub(super) fn next_grapheme(text: &str, cursor: usize) -> usize {
    text[cursor..]
        .grapheme_indices(true)
        .next()
        .map_or(text.len(), |(_, grapheme)| cursor + grapheme.len())
}
