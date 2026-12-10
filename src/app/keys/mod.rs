//! Key routing: each surface (approval prompt, overlay, completion list,
//! composer) gets the keys it owns.

mod completion;
mod composer;
mod overlay;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::session::ARM_AFTER;
use super::{Action, Answer, App};
use minicore_host_core::InteractionRequestData;

/// Normalizes ASCII uppercase `KeyCode::Char` to lowercase for case-insensitive
/// shortcut dispatch. Never use this for free-text or filter character insertion.
#[inline]
pub(crate) fn ascii_key(code: KeyCode) -> KeyCode {
    match code {
        KeyCode::Char(c) if c.is_ascii_uppercase() => KeyCode::Char(c.to_ascii_lowercase()),
        other => other,
    }
}

/// True when neither Ctrl nor Alt is held, allowing single-key shortcuts to work
/// with Caps Lock or Shift while preventing Ctrl/Alt combos from misfiring them.
#[inline]
pub(crate) fn is_plain(key: KeyEvent) -> bool {
    !key.modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
}

#[inline]
pub(crate) fn is_ctrl(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::CONTROL)
}

#[inline]
pub(crate) fn is_alt(key: KeyEvent) -> bool {
    key.modifiers.contains(KeyModifiers::ALT)
}

impl App {
    /// Routes a key event to the focused surface; the action it asks for, if any.
    pub fn on_key(&mut self, key: KeyEvent) -> Option<Action> {
        self.notices.clear();
        self.selection = None;
        self.drag_scroll = None;
        self.composer_dragging = false;
        self.sheet_click = None;
        if self.fatal.is_some() {
            return (key.code == KeyCode::Esc
                || (is_plain(key) && ascii_key(key.code) == KeyCode::Char('q')))
            .then_some(Action::Quit);
        }
        if key.code == KeyCode::F(4) && is_plain(key) {
            return Some(Action::ToggleTheme);
        }
        if key.code == KeyCode::Esc && is_ctrl(key) {
            self.interrupt_active();
            return None;
        }
        if key.code == KeyCode::F(8) {
            self.open_unconfirmed();
            return None;
        }
        if ascii_key(key.code) == KeyCode::Char('r') && is_ctrl(key) {
            self.toggle_sessions_global();
            return None;
        }
        if ascii_key(key.code) == KeyCode::Char('b') && is_ctrl(key) {
            self.toggle_tasks_global();
            return None;
        }
        if matches!(self.overlay, super::Overlay::Unconfirmed { .. }) {
            self.on_unconfirmed_key(key);
            return None;
        }
        if !self.overlay.is_none() {
            return self.on_overlay_key(key);
        }
        if self.sessions_sidebar.is_some() {
            return self.on_sessions_sidebar_key(key);
        }
        if self.has_interaction() {
            return self.on_interaction_key(key);
        }
        self.on_composer_input(key)
    }

    /// Approval prompts own the keyboard until answered; other keys are
    /// swallowed rather than reaching the draft behind the prompt.
    pub(super) fn on_interaction_key(&mut self, key: KeyEvent) -> Option<Action> {
        let in_tasks = matches!(self.overlay, super::Overlay::Delegations { .. });
        let is_text = if in_tasks {
            self.inspected_session()
                .and_then(|session| session.interaction.as_ref())
                .is_some_and(|pending| pending.is_text())
        } else {
            self.resident
                .current()
                .and_then(|session| session.interaction.as_ref())
                .is_some_and(|pending| pending.is_text())
        };
        if is_text {
            return self.on_text_interaction_key(key);
        }
        let now = tokio::time::Instant::now();
        let ctrl = is_ctrl(key);
        let plain = is_plain(key);
        let code = ascii_key(key.code);
        if in_tasks {
            let page = self
                .task_inspector
                .layout
                .viewport
                .height
                .saturating_sub(2)
                .max(1) as isize;
            match code {
                KeyCode::Esc if self.overlay.split_focus() == Some(super::TaskFocus::Composer) => {
                    return Some(Action::Answer(Answer::Deny));
                }
                KeyCode::PageUp if key.modifiers.is_empty() => {
                    self.inspector_scroll_by(-page);
                    return None;
                }
                KeyCode::PageDown if key.modifiers.is_empty() => {
                    self.inspector_scroll_by(page);
                    return None;
                }
                KeyCode::End if key.modifiers.is_empty() => {
                    self.inspector_scroll_by(isize::MAX);
                    return None;
                }
                KeyCode::Char('o') if ctrl => {
                    self.cycle_conversation_details();
                    self.inspector_pin_view();
                    return None;
                }
                KeyCode::Char('t') if ctrl => {
                    self.show_reasoning = !self.show_reasoning;
                    self.inspector_pin_view();
                    return None;
                }
                _ => {}
            }
        }
        let session = if in_tasks {
            self.inspected_session_mut()?
        } else {
            self.resident.current_mut()?
        };
        // Answer keys wait for the arming, so typing under way cannot answer.
        let armed = now >= session.armed_at;
        let interaction = session.interaction.as_mut()?;
        if interaction.submitted {
            return None;
        }
        let approval = matches!(
            interaction.request(),
            InteractionRequestData::Approval { .. }
        );
        let answer = match code {
            KeyCode::Char('y') if plain && approval => Answer::Allow,
            KeyCode::Char('n') if plain && approval => Answer::Deny,
            KeyCode::Enter if approval => {
                if interaction.selected == 0 {
                    Answer::Allow
                } else {
                    Answer::Deny
                }
            }
            KeyCode::Enter => Answer::Choice(interaction.selected),
            KeyCode::Esc => return Some(Action::Answer(Answer::Deny)),
            // Reading the transcript before answering.
            KeyCode::Up | KeyCode::Down if ctrl && !in_tasks => return self.on_composer_key(key),
            KeyCode::PageUp | KeyCode::PageDown | KeyCode::End
                if key.modifiers.is_empty() && !in_tasks =>
            {
                return self.on_composer_key(key);
            }
            KeyCode::Char('o' | 't') if ctrl && !in_tasks => return self.on_composer_key(key),
            KeyCode::Up => {
                interaction.selected = interaction.selected.saturating_sub(1);
                return None;
            }
            KeyCode::Down => {
                let last = interaction.options().len().saturating_sub(1);
                interaction.selected = (interaction.selected + 1).min(last);
                return None;
            }
            _ => {
                if !armed {
                    session.armed_at = now + ARM_AFTER;
                }
                return None;
            }
        };
        armed.then_some(Action::Answer(answer))
    }

    fn on_text_interaction_key(&mut self, key: KeyEvent) -> Option<Action> {
        let in_tasks = matches!(self.overlay, super::Overlay::Delegations { .. });
        let ctrl = is_ctrl(key);
        let alt = is_alt(key);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let code = ascii_key(key.code);
        if !in_tasks
            && (matches!(code, KeyCode::PageUp | KeyCode::PageDown)
                || (ctrl && matches!(code, KeyCode::Up | KeyCode::Down | KeyCode::Char('o' | 't'))))
        {
            return self.on_composer_key(key);
        }
        if in_tasks {
            let page = self
                .task_inspector
                .layout
                .viewport
                .height
                .saturating_sub(2)
                .max(1) as isize;
            match code {
                KeyCode::PageUp => {
                    self.inspector_scroll_by(-page);
                    return None;
                }
                KeyCode::PageDown => {
                    self.inspector_scroll_by(page);
                    return None;
                }
                KeyCode::Char('o') if ctrl => {
                    self.cycle_conversation_details();
                    self.inspector_pin_view();
                    return None;
                }
                KeyCode::Char('t') if ctrl => {
                    self.show_reasoning = !self.show_reasoning;
                    self.inspector_pin_view();
                    return None;
                }
                _ => {}
            }
        }
        if (ctrl || alt) && code == KeyCode::Char('v') {
            self.paste_clipboard();
            return None;
        }
        let session = if in_tasks {
            self.inspected_session_mut()?
        } else {
            self.resident.current_mut()?
        };
        if session
            .interaction
            .as_ref()
            .is_some_and(|interaction| interaction.submitted)
        {
            return None;
        }
        let armed = tokio::time::Instant::now() >= session.armed_at;
        let editor = &mut session.interaction_editor;
        match key.code {
            KeyCode::Enter if shift => editor.newline(),
            KeyCode::Enter if armed => {
                return Some(Action::Answer(Answer::Text(editor.text().to_owned())));
            }
            KeyCode::Enter => {}
            KeyCode::Esc => return Some(Action::Answer(Answer::Deny)),
            _ => edit_text(editor, key),
        }
        None
    }
}

pub(super) fn select_text(editor: &mut super::composer::Composer, key: KeyEvent) -> bool {
    let ctrl = is_ctrl(key);
    let alt = is_alt(key);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    if shift {
        let word = ctrl || alt;
        let motion: Option<fn(&mut super::composer::Composer)> = match key.code {
            KeyCode::Left if word => Some(super::composer::Composer::move_word_left),
            KeyCode::Left => Some(super::composer::Composer::move_left),
            KeyCode::Right if word => Some(super::composer::Composer::move_word_right),
            KeyCode::Right => Some(super::composer::Composer::move_right),
            KeyCode::Home => Some(super::composer::Composer::move_home),
            KeyCode::End => Some(super::composer::Composer::move_end),
            KeyCode::Up if !word => Some(|c| {
                c.move_up();
            }),
            KeyCode::Down if !word => Some(|c| {
                c.move_down();
            }),
            _ => None,
        };
        if let Some(motion) = motion {
            editor.extend_selection(motion);
            return true;
        }
    }
    false
}

pub(super) fn edit_text(editor: &mut super::composer::Composer, key: KeyEvent) {
    let ctrl = is_ctrl(key);
    let alt = is_alt(key);
    if select_text(editor, key) {
        return;
    }
    match ascii_key(key.code) {
        KeyCode::Enter => editor.newline(),
        KeyCode::Char('j') if ctrl => editor.newline(),
        KeyCode::Char('a') if ctrl => editor.move_home(),
        KeyCode::Char('e') if ctrl => editor.move_end(),
        KeyCode::Char('u') if ctrl => editor.delete_to_line_start(),
        KeyCode::Char('k') if ctrl => editor.delete_to_line_end(),
        KeyCode::Char('w' | 'h') if ctrl => editor.delete_word_left(),
        KeyCode::Char('z') if ctrl => {
            editor.undo();
        }
        KeyCode::Char('y') if ctrl => {
            editor.redo();
        }
        KeyCode::Char('d') if alt => editor.delete_word_right(),
        KeyCode::Char('d') if ctrl => editor.delete(),
        KeyCode::Char(_) if ctrl => {}
        KeyCode::Char(_) => {
            if let KeyCode::Char(ch) = key.code {
                editor.type_char(ch);
            }
        }
        KeyCode::Backspace if ctrl || alt => editor.delete_word_left(),
        KeyCode::Backspace => editor.backspace(),
        KeyCode::Delete if alt => editor.delete_word_right(),
        KeyCode::Delete => editor.delete(),
        KeyCode::Left if ctrl || alt => editor.move_word_left(),
        KeyCode::Right if ctrl || alt => editor.move_word_right(),
        KeyCode::Left => editor.move_left(),
        KeyCode::Right => editor.move_right(),
        KeyCode::Home => editor.move_home(),
        KeyCode::End => editor.move_end(),
        KeyCode::Up => {
            editor.move_up();
        }
        KeyCode::Down => {
            editor.move_down();
        }
        _ => {}
    }
}
