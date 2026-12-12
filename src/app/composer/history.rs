//! Draft lifecycle, undo/redo gesture snapshots, and prompt recall history.

use super::{Composer, Entry, HISTORY_STEPS, Snapshot, UNDO_BYTES, UNDO_STEPS, normalize};

impl Composer {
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

    /// Browsing prompt history is not an edit. Park the draft, not its preview,
    /// and never carry another Session's undo stack across the switch.
    pub(in crate::app) fn take_draft(&mut self) -> Entry {
        let saved = self.recall.map(|_| std::mem::take(&mut self.draft));
        let mut entry = self.take_submission();
        entry.discard_rollback();
        saved.unwrap_or(entry)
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

    pub(super) fn snapshot(&mut self) {
        self.recall = None;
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

    pub(super) fn commit(&mut self) {
        self.recall = None;
        self.close_gesture();
    }

    /// Closes the open edit gesture as one undo step; a caret move does this
    /// without leaving a recalled prompt.
    pub(super) fn close_gesture(&mut self) {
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
}
