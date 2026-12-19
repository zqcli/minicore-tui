//! Reusable filter, selection, and viewport scroll state for searchable lists,
//! sidebars, and picker sheets.

use std::ops::Range;

use crossterm::event::{KeyCode, KeyEvent};

use super::keys::{ascii_key, is_alt, is_ctrl};

/// Case-insensitive subsequence match: every needle character must appear in
/// the haystack in order, but not necessarily adjacently.
pub fn fuzzy_match(haystack: &str, needle: &str) -> bool {
    let mut haystack = haystack.chars().flat_map(char::to_lowercase);
    needle
        .chars()
        .flat_map(char::to_lowercase)
        .all(|expected| haystack.any(|actual| actual == expected))
}

/// The `visible` rows of a `len`-row list drawn around `selected`, which sits
/// in the middle unless the list ends first.
pub fn window(selected: usize, len: usize, visible: usize) -> Range<usize> {
    let start = selected
        .saturating_sub(visible / 2)
        .min(len.saturating_sub(visible));
    start..(start + visible).min(len)
}

/// `selected` moved by `delta`: single steps wrap around the ends, pages stop at them.
pub fn step(selected: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let moved = selected as isize + delta;
    if delta.abs() == 1 {
        moved.rem_euclid(len as isize) as usize
    } else {
        moved.clamp(0, len as isize - 1) as usize
    }
}

/// Result of routing a navigation or filter-editing key through [`FilterList`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListNavOutcome {
    Consumed,
    Unhandled,
}

impl ListNavOutcome {
    pub fn is_consumed(self) -> bool {
        self == Self::Consumed
    }
}

/// Sanitizes pasted text for single-line filter/rename inputs: flattens CRLF,
/// CR, and LF into spaces, expands tabs, strips ANSI/OSC escapes and BOM, and
/// escapes control characters into visible control pictures.
pub fn sanitize_single_line(text: &str) -> String {
    let single_line = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
    crate::wrap::sanitize(&single_line).into_owned()
}

/// Shared filter text, row selection, and viewport scroll state for filterable
/// lists (`SessionsSidebar`, `TasksSidebar`, `Overlay::{Models, Agents,
/// Network, Inbox, Files, Workspace, Help}`, `DiffTab`, `TreeState`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilterList {
    pub filter: String,
    pub selected: usize,
    pub scroll: usize,
    pub free_scroll: bool,
}

impl FilterList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_selected(selected: usize) -> Self {
        Self {
            selected,
            ..Self::default()
        }
    }

    /// Moves `selected` by `delta`: single steps wrap around the ends, larger
    /// page steps clamp at the ends. Disables free viewport scrolling.
    pub fn step(&mut self, delta: isize, len: usize) -> bool {
        let prev = self.selected;
        self.selected = step(self.selected, delta, len);
        self.free_scroll = false;
        self.selected != prev
    }

    /// Moves `selected` by `delta`, clamping at both ends without wrapping.
    pub fn step_clamped(&mut self, delta: isize, len: usize) -> bool {
        let prev = self.selected;
        self.selected = if len == 0 {
            0
        } else {
            self.selected.saturating_add_signed(delta).min(len - 1)
        };
        self.free_scroll = false;
        self.selected != prev
    }

    pub fn select(&mut self, index: usize) {
        self.selected = index;
        self.free_scroll = false;
    }

    pub fn clamp(&mut self, len: usize) {
        self.selected = if len == 0 {
            0
        } else {
            self.selected.min(len - 1)
        };
    }

    pub fn selected_clamped(&self, len: usize) -> Option<usize> {
        (len > 0).then(|| self.selected.min(len - 1))
    }

    /// Scrolls the list viewport independently of `selected` (mouse wheel).
    pub fn scroll_viewport(&mut self, delta: isize, total: usize, visible_slots: usize) {
        let max_first = total.saturating_sub(visible_slots.max(1));
        self.scroll = self.scroll.saturating_add_signed(delta).min(max_first);
        self.free_scroll = true;
    }

    pub fn reset_selection(&mut self) {
        self.selected = 0;
        self.scroll = 0;
        self.free_scroll = false;
    }

    /// Clears the filter text and resets selection/scroll when non-empty.
    pub fn clear_filter(&mut self) -> bool {
        if self.filter.is_empty() {
            return false;
        }
        self.filter.clear();
        self.reset_selection();
        true
    }

    /// Appends one printable character to the filter and resets selection/scroll.
    pub fn push_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        self.filter.push(ch);
        self.reset_selection();
        true
    }

    /// Removes the last character from the filter and resets selection/scroll.
    pub fn pop_char(&mut self) -> bool {
        if self.filter.pop().is_none() {
            return false;
        }
        self.reset_selection();
        true
    }

    /// Appends sanitized single-line pasted text and resets selection/scroll.
    /// Returns `false` if nothing printable remains after sanitization.
    pub fn paste_single_line(&mut self, text: &str) -> bool {
        let clean = sanitize_single_line(text);
        if clean.is_empty() {
            return false;
        }
        self.filter.push_str(&clean);
        self.reset_selection();
        true
    }

    /// Handles filter-editing keys (`Ctrl+U`, `Backspace`, printable `Char`),
    /// returning `(outcome, filter_changed)`.
    pub fn apply_filter_key(&mut self, key: KeyEvent) -> (ListNavOutcome, bool) {
        let ctrl = is_ctrl(key);
        let alt = is_alt(key);
        match ascii_key(key.code) {
            KeyCode::Char('u') if ctrl && !alt => (ListNavOutcome::Consumed, self.clear_filter()),
            KeyCode::Backspace if !ctrl && !alt => (ListNavOutcome::Consumed, self.pop_char()),
            KeyCode::Char(_) if !ctrl && !alt => {
                if let KeyCode::Char(ch) = key.code {
                    (ListNavOutcome::Consumed, self.push_char(ch))
                } else {
                    (ListNavOutcome::Unhandled, false)
                }
            }
            _ => (ListNavOutcome::Unhandled, false),
        }
    }

    /// Handles filter-editing keys (`Ctrl+U`, `Backspace`, printable `Char`).
    pub fn handle_filter_key(&mut self, key: KeyEvent) -> ListNavOutcome {
        self.apply_filter_key(key).0
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::{FilterList, ListNavOutcome, sanitize_single_line};

    fn plain(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(ch: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
    }

    #[test]
    fn clamp_and_selected_clamped_handle_empty_and_out_of_bounds() {
        let mut list = FilterList::with_selected(5);
        assert_eq!(list.selected_clamped(3), Some(2));
        assert_eq!(list.selected_clamped(0), None);
        list.clamp(3);
        assert_eq!(list.selected, 2);
        list.clamp(0);
        assert_eq!(list.selected, 0);
    }

    #[test]
    fn wrapping_single_steps_and_clamping_pages_and_ends() {
        let mut list = FilterList::new();
        assert!(list.step(-1, 4));
        assert_eq!(list.selected, 3);
        assert!(list.step(1, 4));
        assert_eq!(list.selected, 0);

        assert!(list.step(10, 4));
        assert_eq!(list.selected, 3);
        assert!(!list.step(10, 4));
        assert_eq!(list.selected, 3);

        assert!(list.step(-2, 4));
        assert_eq!(list.selected, 1);
        list.select(3);
        // Non-wrapping step_clamped stops at ends.
        assert!(!list.step_clamped(1, 4));
        assert_eq!(list.selected, 3);
        assert!(list.step_clamped(-10, 4));
        assert_eq!(list.selected, 0);
        assert!(!list.step_clamped(-1, 4));
        assert_eq!(list.selected, 0);
    }

    #[test]
    fn filter_edits_reset_selection_scroll_and_free_scroll() {
        let mut list = FilterList::new();
        assert!(list.paste_single_line("ab"));
        list.selected = 3;
        list.scroll = 4;
        list.free_scroll = true;

        assert!(list.push_char('c'));
        assert_eq!(list.filter, "abc");
        assert_eq!(
            (list.selected, list.scroll, list.free_scroll),
            (0, 0, false)
        );

        list.selected = 2;
        assert!(!list.push_char('\n'));
        assert_eq!(list.selected, 2);

        assert!(list.pop_char());
        assert_eq!(list.filter, "ab");
        assert_eq!(list.selected, 0);

        list.selected = 1;
        assert!(list.clear_filter());
        assert!(list.filter.is_empty());
        assert_eq!(list.selected, 0);
        assert!(!list.clear_filter());
        assert!(!list.pop_char());
    }

    #[test]
    fn paste_single_line_sanitizes_newlines_tabs_escapes_and_ignores_empty() {
        let mut list = FilterList::new();
        assert!(list.paste_single_line("prefix"));
        list.selected = 2;

        // Pure escape / BOM paste produces nothing and leaves selection intact.
        assert!(!list.paste_single_line("\u{1b}[2J\u{1b}]0;title\u{7}\u{feff}"));
        assert_eq!(list.filter, "prefix");
        assert_eq!(list.selected, 2);

        let raw = "\r\n中\r文\n👩‍💻\te\u{301}\u{1b}[31mred\u{1b}[0m\u{7}\u{7f}\u{202e}";
        assert_eq!(
            sanitize_single_line(raw),
            " 中 文 👩‍💻    e\u{301}red␇␡\\u{202e}"
        );
        assert!(list.paste_single_line(raw));
        assert_eq!(list.filter, "prefix 中 文 👩‍💻    e\u{301}red␇␡\\u{202e}");
        assert_eq!(list.selected, 0);
    }

    #[test]
    fn filter_key_helpers_route_expected_keys() {
        let mut list = FilterList::with_selected(2);
        assert_eq!(list.handle_filter_key(ctrl('j')), ListNavOutcome::Unhandled);
        assert_eq!(
            list.apply_filter_key(plain(KeyCode::Char('x'))),
            (ListNavOutcome::Consumed, true)
        );
        assert_eq!(list.filter, "x");
        assert_eq!(list.selected, 0);
        assert_eq!(
            list.handle_filter_key(plain(KeyCode::Backspace)),
            ListNavOutcome::Consumed
        );
        assert!(list.filter.is_empty());
        assert_eq!(
            list.apply_filter_key(ctrl('u')),
            (ListNavOutcome::Consumed, false)
        );
        assert_eq!(
            list.handle_filter_key(plain(KeyCode::Enter)),
            ListNavOutcome::Unhandled
        );
    }

    #[test]
    fn viewport_scroll_clamps_and_marks_free_scroll() {
        let mut list = FilterList::new();
        list.scroll_viewport(10, 8, 3);
        assert_eq!(list.scroll, 5);
        assert!(list.free_scroll);
        list.scroll_viewport(-10, 8, 3);
        assert_eq!(list.scroll, 0);
        assert!(list.free_scroll);
        list.step(1, 8);
        assert!(!list.free_scroll);
    }

    #[test]
    fn fuzzy_matching_is_a_case_insensitive_subsequence() {
        use super::fuzzy_match;
        assert!(fuzzy_match("reasoning", "rsn"));
        assert!(fuzzy_match("Reasoning", "RSN"));
        assert!(fuzzy_match("compact", ""));
        assert!(!fuzzy_match("compact", "zzz"));
        assert!(!fuzzy_match("compact", "tmoc"));
    }

    #[test]
    fn the_window_centres_the_selection_until_an_end() {
        use super::window;
        assert_eq!(window(0, 20, 5), 0..5);
        assert_eq!(window(2, 20, 5), 0..5);
        assert_eq!(window(3, 20, 5), 1..6);
        assert_eq!(window(10, 20, 5), 8..13);
        assert_eq!(window(19, 20, 5), 15..20);
        assert_eq!(window(1, 3, 5), 0..3);
        assert_eq!(window(0, 0, 5), 0..0);
    }

    #[test]
    fn single_steps_wrap_and_pages_clamp() {
        use super::step;
        assert_eq!(step(0, -1, 4), 3);
        assert_eq!(step(3, 1, 4), 0);
        assert_eq!(step(1, 1, 4), 2);
        assert_eq!(step(2, 10, 4), 3);
        assert_eq!(step(2, -10, 4), 0);
        assert_eq!(step(0, 1, 0), 0);
    }
}
