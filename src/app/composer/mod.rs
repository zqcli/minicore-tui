//! The composer: a grapheme-safe draft with undo, prompt history and paste
//! tokens. The buffer holds the real text; the user sees each large paste as one
//! atomic `[paste #N +L lines]` chip, and [`Projection`] maps between the two.

mod edit;
mod history;
mod motion;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;

use crate::prompt_history::{MAX_RECORD_BYTES, Record};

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

    /// Append recovered input without flattening paste chips in the draft.
    pub(super) fn append_text(&mut self, text: &str) {
        if !self.text.is_empty() && !text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(&normalize(text));
    }

    pub(super) fn with_returned(mut self, returned: Vec<String>) -> Self {
        for text in returned {
            self.append_text(&text);
        }
        self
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

    /// Allocations moved into a submission after its rollback history is dropped.
    pub(in crate::app) fn submission_bytes(&self) -> usize {
        self.text.capacity() + self.pastes.capacity() * std::mem::size_of::<Paste>()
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
}
