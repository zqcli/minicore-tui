//! Draft editing, paste-token insertion, and atomic range deletion.

use std::ops::Range;

use super::motion::{next_grapheme, prev_grapheme};
use super::{Composer, Paste, TOKEN_CHARS, TOKEN_LINES, normalize};

impl Composer {
    // ---- editing ------------------------------------------------------

    pub fn insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let text = normalize(text);
        self.insert_normalized(&text);
    }

    pub fn insert_bounded(&mut self, text: &str, limit: usize) -> bool {
        if text.is_empty() {
            return true;
        }
        let text = normalize(text);
        if self.text.len() - self.selection().map_or(0, |range| range.len()) + text.len() > limit {
            return false;
        }
        self.insert_normalized(&text);
        true
    }

    fn insert_normalized(&mut self, text: &str) {
        self.snapshot();
        self.erase_selection();
        let start = self.cursor;
        self.text.insert_str(start, text);
        self.version += 1;
        self.cursor = start + text.len();
        self.shift(start, text.len());
        let paste = Paste::new(&self.text, start..self.cursor);
        if paste.lines > TOKEN_LINES || paste.chars > TOKEN_CHARS {
            self.pastes.push(paste);
            self.pastes.sort_by_key(|paste| paste.range.start);
        }
        self.column = None;
        self.commit();
    }

    /// Types one character; consecutive calls form a single undo step.
    pub fn type_char(&mut self, ch: char) {
        if ch == '\n' || ch == '\r' {
            self.newline();
            return;
        }
        self.snapshot();
        self.erase_selection();
        let mut buf = [0u8; 4];
        let text = ch.encode_utf8(&mut buf);
        let start = self.cursor;
        self.text.insert_str(start, text);
        self.version += 1;
        self.cursor = start + text.len();
        self.shift(start, text.len());
        self.column = None;
    }

    pub fn newline(&mut self) {
        self.snapshot();
        self.erase_selection();
        let start = self.cursor;
        self.text.insert(start, '\n');
        self.version += 1;
        self.cursor = start + 1;
        self.shift(start, 1);
        self.column = None;
        self.commit();
    }

    fn shift(&mut self, at: usize, len: usize) {
        for paste in &mut self.pastes {
            if at <= paste.range.start {
                paste.range.start += len;
                paste.range.end += len;
            } else if at < paste.range.end {
                paste.range.end += len;
            }
        }
    }

    pub(super) fn paste_starting_at(&self, cursor: usize) -> Option<&Paste> {
        self.pastes.iter().find(|paste| paste.range.start == cursor)
    }

    pub(super) fn paste_ending_at(&self, cursor: usize) -> Option<&Paste> {
        self.pastes.iter().find(|paste| paste.range.end == cursor)
    }

    // ---- deletion -----------------------------------------------------

    fn erase_selection(&mut self) {
        if let Some(range) = self.selection() {
            self.erase_range(range);
        }
        self.anchor = None;
    }

    pub fn delete_selection(&mut self) -> bool {
        let Some(range) = self.selection() else {
            return false;
        };
        self.commit();
        self.delete_range(range, true);
        true
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.cursor == 0 {
            return;
        }
        self.snapshot();
        let start = match self.paste_ending_at(self.cursor) {
            Some(paste) => paste.range.start,
            None => prev_grapheme(&self.text, self.cursor),
        };
        self.delete_range(start..self.cursor, false);
        self.cursor = start;
    }

    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        self.commit();
        if self.cursor >= self.text.len() {
            return;
        }
        let start = self.cursor;
        let end = match self.paste_starting_at(self.cursor) {
            Some(paste) => paste.range.end,
            None => next_grapheme(&self.text, self.cursor),
        };
        self.delete_range(start..end, true);
        self.cursor = start;
    }

    pub fn delete_word_left(&mut self) {
        if self.delete_selection() {
            return;
        }
        self.commit();
        let end = self.cursor;
        self.move_word_left();
        let start = self.cursor;
        self.cursor = end;
        self.delete_range(start..end, true);
    }

    /// Deletes to the end of the next word, or a whole chip.
    pub fn delete_word_right(&mut self) {
        if self.delete_selection() {
            return;
        }
        self.commit();
        let start = self.cursor;
        let blank = |from: usize, to: usize| self.text[from..to].chars().all(char::is_whitespace);
        let mut end = start;
        while end < self.text.len() && blank(end, next_grapheme(&self.text, end)) {
            end = next_grapheme(&self.text, end);
        }
        if let Some(paste) = self.paste_starting_at(end) {
            end = paste.range.end;
        } else {
            while end < self.text.len()
                && self.paste_starting_at(end).is_none()
                && !blank(end, next_grapheme(&self.text, end))
            {
                end = next_grapheme(&self.text, end);
            }
        }
        self.delete_range(start..end, true);
    }

    pub fn delete_to_line_start(&mut self) {
        if self.delete_selection() {
            return;
        }
        self.commit();
        let end = self.cursor;
        let start = self.line_edge(false);
        self.cursor = end;
        self.delete_range(start..end, true);
    }

    pub fn delete_to_line_end(&mut self) {
        if self.delete_selection() {
            return;
        }
        self.commit();
        let start = self.cursor;
        let end = self.line_edge(true);
        self.cursor = start;
        self.delete_range(start..end, true);
    }

    /// Removes `range`, extending it over any paste it only partly covers, so
    /// a token is never left half-deleted.
    fn delete_range(&mut self, range: Range<usize>, snapshot: bool) {
        if range.is_empty() {
            return;
        }
        if snapshot {
            self.snapshot();
        }
        self.erase_range(range);
        self.commit();
    }

    fn erase_range(&mut self, range: Range<usize>) {
        let mut start = range.start;
        let mut end = range.end;
        for paste in &self.pastes {
            if paste.range.start < end && paste.range.end > start {
                start = start.min(paste.range.start);
                end = end.max(paste.range.end);
            }
        }
        let len = end - start;
        self.text.replace_range(start..end, "");
        self.version += 1;
        self.pastes
            .retain(|paste| paste.range.end <= start || paste.range.start >= end);
        for paste in &mut self.pastes {
            if paste.range.start >= end {
                paste.range.start -= len;
                paste.range.end -= len;
            }
        }
        self.cursor = self.cursor.min(start);
        self.anchor = None;
        self.column = None;
    }
}
