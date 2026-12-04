//! The composer: a grapheme-safe draft with undo, prompt history and paste
//! tokens. The buffer holds the real text; the user sees each large paste as one
//! atomic `[paste #N +L lines]` chip, and [`Projection`] maps between the two.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation;

use crate::prompt_history::{MAX_RECORD_BYTES, Record};
use crate::wrap;

/// Pastes of more lines or characters than these become a chip.
const TOKEN_LINES: usize = 10;
const TOKEN_CHARS: usize = 1000;
/// Undo steps kept before the oldest is dropped.
const UNDO_STEPS: usize = 200;
/// Bytes of draft text the undo and redo steps may hold together.
const UNDO_BYTES: usize = 8 << 20;
/// Submitted prompts kept for recall.
const HISTORY_STEPS: usize = 100;

/// A paste displayed as one token.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Paste {
    /// Byte range of the payload in the buffer.
    pub range: Range<usize>,
    pub lines: usize,
    pub chars: usize,
}

impl Paste {
    fn new(text: &str, range: Range<usize>) -> Self {
        let payload = &text[range.clone()];
        Self {
            range,
            lines: payload.lines().count().max(1),
            chars: payload.chars().count(),
        }
    }

    /// The chip text; `number` counts the pastes in the draft from 1.
    pub fn label(&self, number: usize) -> String {
        if self.lines > TOKEN_LINES {
            format!("[paste #{number} +{} lines]", self.lines)
        } else {
            format!("[paste #{number} {} chars]", self.chars)
        }
    }
}

/// Maps between buffer offsets and projected display offsets.
pub struct Projection<'a> {
    text: &'a str,
    pastes: &'a [Paste],
}

impl<'a> Projection<'a> {
    fn new(text: &'a str, pastes: &'a [Paste]) -> Self {
        Self { text, pastes }
    }

    /// The displayed text: payloads replaced by their tokens.
    pub fn text(&self) -> String {
        if self.pastes.is_empty() {
            return self.text.to_owned();
        }
        let mut out = String::new();
        let mut at = 0;
        for (index, paste) in self.pastes.iter().enumerate() {
            out.push_str(&self.text[at..paste.range.start]);
            out.push_str(&paste.label(index + 1));
            at = paste.range.end;
        }
        out.push_str(&self.text[at..]);
        out
    }

    /// Display offset of a buffer offset. Offsets inside a payload snap to the
    /// start of its token.
    pub fn display(&self, raw: usize) -> usize {
        let mut shown = 0;
        let mut at = 0;
        for (index, paste) in self.pastes.iter().enumerate() {
            if raw <= paste.range.start {
                return shown + raw - at;
            }
            shown += paste.range.start - at + paste.label(index + 1).len();
            at = paste.range.end;
        }
        shown + raw.saturating_sub(at)
    }

    /// Buffer offset of a display offset. Offsets inside a token snap to the
    /// start of its payload.
    pub fn raw(&self, display: usize) -> usize {
        let mut shown = 0;
        let mut at = 0;
        for (index, paste) in self.pastes.iter().enumerate() {
            let head = paste.range.start - at;
            if display <= shown + head {
                return at + display.saturating_sub(shown);
            }
            shown += head;
            let token = paste.label(index + 1).len();
            // Inside the token snaps to its payload; the cell right after it is
            // after the token, so typing there never lands inside the payload.
            if display < shown + token {
                return paste.range.start;
            }
            shown += token;
            at = paste.range.end;
        }
        at + display.saturating_sub(shown)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Snapshot {
    text: String,
    cursor: usize,
    anchor: Option<usize>,
    pastes: Vec<Paste>,
}

/// A submitted prompt or the draft set aside while recalling one, with its chips.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Entry {
    text: String,
    pastes: Vec<Paste>,
    rollback: Option<(Vec<Snapshot>, Vec<Snapshot>)>,
}

impl Entry {
    pub fn new(text: String) -> Self {
        Self {
            text,
            pastes: Vec::new(),
            rollback: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn retained_bytes(&self) -> usize {
        self.text.capacity()
            + self.pastes.capacity() * std::mem::size_of::<Paste>()
            + self.rollback.as_ref().map_or(0, |(undo, redo)| {
                [undo, redo]
                    .into_iter()
                    .map(|steps| {
                        steps.capacity() * std::mem::size_of::<Snapshot>()
                            + steps
                                .iter()
                                .map(|step| {
                                    step.text.capacity()
                                        + step.pastes.capacity() * std::mem::size_of::<Paste>()
                                })
                                .sum::<usize>()
                    })
                    .sum::<usize>()
            })
    }

    pub fn discard_rollback(&mut self) {
        self.rollback = None;
    }
    fn from_record(record: Record) -> Self {
        let Record { text, pastes } = record;
        let mut end = 0;
        // A hand-edited file must not panic the slicing below.
        let valid = pastes.iter().all(|range| {
            let ok = range.start >= end
                && range.start < range.end
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end);
            end = range.end;
            ok
        });
        // Prompts saved before byte order marks were dropped still carry them.
        let bom = '\u{feff}';
        let at = |at: usize| at - text[..at].matches(bom).count() * bom.len_utf8();
        let pastes: Vec<_> = if valid {
            pastes
                .into_iter()
                .map(|range| at(range.start)..at(range.end))
                .filter(|range| !range.is_empty())
                .collect()
        } else {
            Vec::new()
        };
        let text = text.replace(bom, "");
        let pastes = pastes
            .into_iter()
            .map(|range| Paste::new(&text, range))
            .collect();
        Self {
            text,
            pastes,
            rollback: None,
        }
    }

    fn record(&self) -> Record {
        Record {
            text: self.text.clone(),
            pastes: self
                .pastes
                .iter()
                .map(|paste| paste.range.clone())
                .collect(),
        }
    }
}

/// Text from a paste, an editor or a file: line endings become `\n`, tabs four
/// spaces, and other control bytes and byte order marks are dropped before they
/// reach the Agent.
fn normalize(text: &str) -> String {
    let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
    if text.contains('\t') {
        text = text.replace('\t', "    ");
    }
    // Windows Terminal draws U+FEFF as a cell its width says it lacks, which
    // shifts the text past the caret.
    if text
        .chars()
        .any(|ch| (ch != '\n' && ch < ' ') || ch == '\u{feff}')
    {
        text.retain(|ch| ch == '\n' || (ch >= ' ' && ch != '\u{feff}'));
    }
    text
}

#[derive(Default)]
pub struct Composer {
    text: String,
    /// Cursor byte offset, at a grapheme boundary and outside every payload.
    cursor: usize,
    /// Fixed end of the editor selection, separate from transcript selection.
    anchor: Option<usize>,
    /// Display column to keep while moving between lines.
    column: Option<usize>,
    pastes: Vec<Paste>,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The buffer before the current typing gesture, committed when it ends.
    gesture: Option<Snapshot>,
    history: VecDeque<Entry>,
    /// Position in `history` while recalling; `None` means the live draft.
    recall: Option<usize>,
    draft: Entry,
    /// Counts the changes to the draft text, so a caller can tell an edit from
    /// a cursor move without comparing the text.
    version: u64,
    /// First body row the last frame showed of a draft taller than the editor;
    /// kept so the window only scrolls when the cursor leaves it.
    pub view_top: Cell<usize>,
    pub(crate) layout: RefCell<crate::ui::composer::Layout>,
}

impl Composer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_history(records: Vec<Record>) -> Self {
        Self {
            history: records.into_iter().map(Entry::from_record).collect(),
            ..Self::default()
        }
    }

    /// Captures only prompts that are eligible for the on-disk history.
    pub fn history_records(&self) -> Vec<Record> {
        self.history
            .iter()
            .filter(|entry| entry.text.len() <= MAX_RECORD_BYTES)
            .map(Entry::record)
            .collect()
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// The full draft, including paste payloads.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn selection(&self) -> Option<Range<usize>> {
        let anchor = self.anchor.filter(|&at| at != self.cursor)?;
        Some(anchor.min(self.cursor)..anchor.max(self.cursor))
    }

    pub fn selected_text(&self) -> Option<&str> {
        self.selection().map(|range| &self.text[range])
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    /// Runs a caret motion that extends the selection from its anchor.
    pub fn extend_selection(&mut self, motion: impl FnOnce(&mut Self)) {
        self.close_gesture();
        let anchor = self.anchor.take().unwrap_or(self.cursor);
        motion(self);
        self.anchor = Some(anchor);
    }

    /// Moves the caret to `at`, an editing stop from the editor's hit test.
    pub fn place_cursor(&mut self, at: usize, extend: bool) {
        self.close_gesture();
        self.anchor = extend.then_some(self.anchor.unwrap_or(self.cursor));
        self.cursor = at;
        self.column = None;
    }

    pub fn pastes(&self) -> &[Paste] {
        &self.pastes
    }

    pub fn projection(&self) -> Projection<'_> {
        Projection::new(&self.text, &self.pastes)
    }

    /// The draft as displayed, with paste tokens.
    pub fn display(&self) -> String {
        self.projection().text()
    }

    /// Cursor offset in the displayed text.
    pub fn display_cursor(&self) -> usize {
        self.projection().display(self.cursor)
    }

    // ---- draft lifecycle ----------------------------------------------

    /// Replaces the draft, dropping tokens and history.
    pub fn set_text(&mut self, text: &str) {
        // Text also arrives from outside the keyboard — the external editor and
        // a draft file. A CRLF there would reach the Agent as a literal CR.
        let text = normalize(text);
        self.text = text;
        self.version += 1;
        self.cursor = self.text.len();
        self.anchor = None;
        self.pastes.clear();
        self.undo.clear();
        self.redo.clear();
        self.gesture = None;
        self.column = None;
        self.recall = None;
    }

    /// Puts text back without an undo step of its own (a refused send, an editor
    /// round trip), so the next undo walks back through the user's typing.
    pub fn restore_text(&mut self, text: &str) {
        let text = normalize(text);
        if self.text == text {
            return;
        }
        self.commit();
        self.text = text;
        self.version += 1;
        self.cursor = self.text.len();
        self.anchor = None;
        self.pastes.clear();
        self.column = None;
    }

    /// Clears the draft the way an edit would, so Ctrl+Z brings it back.
    pub fn clear(&mut self) {
        if self.text.is_empty() {
            return;
        }
        // Close an open typing gesture first: its snapshot predates the text,
        // so the clear would otherwise compare equal and leave no undo step.
        self.commit();
        self.snapshot();
        self.text.clear();
        self.version += 1;
        self.cursor = 0;
        self.anchor = None;
        self.pastes.clear();
        self.column = None;
        self.commit();
    }

    /// Ends the current typing gesture so the next edit starts a new undo step.
    #[cfg(test)]
    pub fn end_gesture(&mut self) {
        self.commit();
        self.column = None;
    }

    /// Records a submitted prompt and starts a fresh draft.
    #[cfg(test)]
    pub fn submit(&mut self) -> String {
        let entry = self.take_submission();
        let text = entry.text.clone();
        self.remember(entry);
        text
    }

    pub fn take_submission(&mut self) -> Entry {
        self.commit();
        let entry = Entry {
            text: std::mem::take(&mut self.text),
            pastes: std::mem::take(&mut self.pastes),
            rollback: Some((
                std::mem::take(&mut self.undo),
                std::mem::take(&mut self.redo),
            )),
        };
        self.version += 1;
        self.cursor = 0;
        self.anchor = None;
        self.column = None;
        self.recall = None;
        self.draft = Entry::default();
        entry
    }

    pub fn remember(&mut self, mut entry: Entry) -> bool {
        entry.discard_rollback();
        let repeat = self
            .history
            .back()
            .is_some_and(|last| last.text == entry.text);
        if !entry.text.trim().is_empty() && !repeat {
            self.history.push_back(entry);
            if self.history.len() > HISTORY_STEPS {
                self.history.pop_front();
            }
            true
        } else {
            false
        }
    }

    pub fn restore_submission(&mut self, mut entry: Entry) {
        let rollback = entry.rollback.take();
        self.load(entry);
        if let Some((undo, redo)) = rollback {
            self.undo = undo;
            self.redo = redo;
        }
    }

    pub fn take_for_editor(&mut self) -> String {
        let mut entry = self.take_submission();
        if let Some((undo, redo)) = entry.rollback.take() {
            self.undo = undo;
            self.redo = redo;
        }
        entry.text
    }

    // ---- undo ---------------------------------------------------------

    fn snapshot(&mut self) {
        // Dropped here, not at commit: typing between undo and redo would
        // otherwise let Ctrl+Y mix the abandoned branch back in.
        if self.gesture.is_none() {
            self.redo.clear();
        }
        self.gesture.get_or_insert_with(|| Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
            pastes: self.pastes.clone(),
        });
    }

    fn commit(&mut self) {
        self.recall = None;
        self.close_gesture();
    }

    /// Closes the open edit gesture as one undo step; a caret move does this
    /// without leaving a recalled prompt.
    fn close_gesture(&mut self) {
        let Some(snapshot) = self.gesture.take() else {
            return;
        };
        if snapshot.text == self.text {
            return;
        }
        self.undo.push(snapshot);
        let mut bytes: usize = self.undo.iter().map(|step| step.text.len()).sum();
        while self.undo.len() > UNDO_STEPS || (bytes > UNDO_BYTES && self.undo.len() > 1) {
            bytes -= self.undo.remove(0).text.len();
        }
        self.redo.clear();
    }

    fn current(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            cursor: self.cursor,
            anchor: self.anchor,
            pastes: self.pastes.clone(),
        }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.text = snapshot.text;
        self.version += 1;
        self.cursor = snapshot.cursor;
        self.anchor = snapshot.anchor;
        self.pastes = snapshot.pastes;
        self.column = None;
    }

    pub fn undo(&mut self) -> bool {
        self.commit();
        let Some(snapshot) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.current());
        self.restore(snapshot);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(snapshot) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.current());
        self.restore(snapshot);
        true
    }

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

    fn paste_starting_at(&self, cursor: usize) -> Option<&Paste> {
        self.pastes.iter().find(|paste| paste.range.start == cursor)
    }

    fn paste_ending_at(&self, cursor: usize) -> Option<&Paste> {
        self.pastes.iter().find(|paste| paste.range.end == cursor)
    }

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

    // ---- prompt history -----------------------------------------------

    /// Recalls an older prompt, keeping the live draft for the way back.
    pub fn history_prev(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        self.close_gesture();
        let index = match self.recall {
            None => {
                self.draft = Entry {
                    text: std::mem::take(&mut self.text),
                    pastes: std::mem::take(&mut self.pastes),
                    rollback: None,
                };
                self.history.len() - 1
            }
            Some(0) => return false,
            Some(index) => index - 1,
        };
        self.load(self.history[index].clone());
        self.recall = Some(index);
        true
    }

    pub fn history_next(&mut self) -> bool {
        let Some(index) = self.recall else {
            return false;
        };
        if index + 1 < self.history.len() {
            self.load(self.history[index + 1].clone());
            self.recall = Some(index + 1);
            return true;
        }
        let draft = std::mem::take(&mut self.draft);
        self.load(draft);
        self.recall = None;
        true
    }

    /// Swaps in a recalled draft, first committing the live gesture so earlier
    /// typing does not merge with what follows.
    fn load(&mut self, entry: Entry) {
        self.close_gesture();
        self.recall = None;
        self.gesture = None;
        self.text = entry.text;
        self.version += 1;
        self.cursor = self.text.len();
        self.anchor = None;
        self.pastes = entry.pastes;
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

    fn line_edge(&self, end: bool) -> usize {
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

fn prev_grapheme(text: &str, cursor: usize) -> usize {
    text[..cursor]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(at, _)| at)
}

fn next_grapheme(text: &str, cursor: usize) -> usize {
    text[cursor..]
        .grapheme_indices(true)
        .next()
        .map_or(text.len(), |(_, grapheme)| cursor + grapheme.len())
}

#[cfg(test)]
mod tests;
