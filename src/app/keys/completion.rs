//! The inline completion list under the composer: the `/command` palette and
//! the `@path` mentions.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

use crate::app::commands::{self, Executed, ParsedInput};
use crate::app::{Action, App, NoticeLevel, Overlay};

impl App {
    /// Keeps the inline completion list in step with the draft: an edit resets
    /// the selection to the best match and a draft it no longer fits closes it.
    /// Typing in the `/name` of a one-line draft opens the command list.
    pub(super) fn sync_completion(&mut self, edited: bool, typed: bool) {
        let fits = match self.overlay {
            Overlay::Palette { .. } => self.palette_query().is_some(),
            Overlay::Files(_) => return,
            Overlay::None => {
                if typed
                    && (self.template_query().is_some()
                        || (self.palette_query().is_some() && self.word_start() == 0))
                {
                    self.overlay = Overlay::Palette { selected: 0 };
                }
                return;
            }
            _ => return,
        };
        match &mut self.overlay {
            _ if !fits => self.overlay = Overlay::None,
            Overlay::Palette { selected } if edited => {
                *selected = 0;
            }
            _ => {}
        }
    }

    /// Rows the completion list offers for the current draft.
    pub(super) fn completion_len(&self) -> usize {
        match &self.overlay {
            Overlay::Palette { .. } => self.palette_rows().len(),
            Overlay::Files(browser) => browser.rows().len(),
            _ => 0,
        }
    }

    /// Keys while the completion list is open. It takes the arrows, PageUp/PageDown,
    /// Tab, Enter and Esc while it has rows; every other key edits the draft that filters it.
    pub(super) fn on_completion_key(&mut self, key: KeyEvent) -> Option<Action> {
        if matches!(self.overlay, Overlay::Files(_)) {
            self.on_files_key(key);
            return None;
        }
        let rows = self.completion_len();
        let plain = key.modifiers.is_empty();
        match key.code {
            // The draft stays: it may be a path rather than a command.
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up if plain && rows > 0 => self.overlay_move(-1),
            KeyCode::Down if plain && rows > 0 => self.overlay_move(1),
            KeyCode::PageUp if plain && rows > 0 => self.overlay_move(-8),
            KeyCode::PageDown if plain && rows > 0 => self.overlay_move(8),
            KeyCode::Tab if plain && rows > 0 => self.apply_completion(),
            // A fuzzy match must not silently execute a different extension command.
            KeyCode::Enter
                if plain && ParsedInput::new(self.composer.text()).extension.is_some() =>
            {
                if key.kind != KeyEventKind::Press {
                    return None;
                }
                self.overlay = Overlay::None;
                return self.submit_draft(false, key.kind);
            }
            KeyCode::Enter if plain && rows > 0 => return self.accept_completion(),
            KeyCode::Enter if plain && self.template_query().is_some() => {}
            // No command matches: the line is a prompt.
            KeyCode::Enter if plain => {
                self.overlay = Overlay::None;
                return self.on_composer_input(key);
            }
            _ => return self.on_composer_input(key),
        }
        None
    }

    /// The selected command, if the list has one.
    fn selected_completion(&self) -> Option<String> {
        match &self.overlay {
            Overlay::Palette { selected } => self
                .palette_rows()
                .get(*selected)
                .map(|(name, _)| name.clone()),
            _ => None,
        }
    }

    /// Tab: puts the selected completion into the draft and closes the list.
    /// A command keeps the argument typed after it, an argument value replaces
    /// the typed one.
    fn apply_completion(&mut self) {
        let Some(choice) = self.selected_completion() else {
            return;
        };
        if self.select_template(&choice) {
            return;
        }
        self.overlay = Overlay::None;
        let text = self.composer.text();
        if let Some((command, _)) = self.palette_arg() {
            let completed = format!("/{command} {choice}");
            self.composer.restore_text(&completed);
            return;
        }
        let rest = &text[text.find(char::is_whitespace).unwrap_or(text.len())..];
        let rest = if rest.trim().is_empty() { " " } else { rest };
        self.composer.restore_text(&format!("/{choice}{rest}"));
    }

    fn select_template(&mut self, choice: &str) -> bool {
        if !matches!(self.overlay, Overlay::Palette { .. }) || self.palette_arg().is_some() {
            return false;
        }
        let querying = self.template_query().is_some();
        let args = if querying {
            ""
        } else {
            ParsedInput::new(self.composer.text()).args()
        };
        if !querying && choice == "command" {
            self.composer.restore_text(&format!("/cmd {args}"));
            self.overlay = Overlay::Palette { selected: 0 };
            return true;
        }
        if !querying
            && (commands::reserved_name(choice)
                || !self
                    .catalog
                    .templates
                    .iter()
                    .any(|template| template.name == choice))
        {
            return false;
        }
        let text = format!("/cmd {choice} {args}");
        self.overlay = Overlay::None;
        self.composer.restore_text(&text);
        true
    }

    /// Enter: a command runs with the argument typed after its name, which
    /// may belong to another fuzzy match than the typed name; a path is inserted.
    pub(crate) fn accept_completion(&mut self) -> Option<Action> {
        if matches!(self.overlay, Overlay::Files(_)) {
            self.accept_file();
            return None;
        }
        let choice = self.selected_completion()?;
        if self.palette_arg().is_none() && choice.contains(':') {
            self.apply_completion();
            return None;
        }
        if self.select_template(&choice) {
            return None;
        }
        // In an argument list the command is already typed and the row is its argument.
        let (name, arg) = match self.palette_arg() {
            Some((command, _)) => (command.to_owned(), choice),
            None => {
                let typed = ParsedInput::new(self.composer.text()).args();
                (choice, typed.to_owned())
            }
        };
        // A picked command runs exactly as if it had been typed.
        if matches!(commands::execute(&name, &arg), Some(Executed::Noop)) && arg.is_empty() {
            // The completed name stays in the draft for the argument it needs.
            self.apply_completion();
            self.notice(NoticeLevel::Usage, commands::needs_argument(&name));
            return None;
        }
        self.overlay = Overlay::None;
        let line = if arg.is_empty() {
            format!("/{name}")
        } else {
            format!("/{name} {arg}")
        };
        self.composer.set_text(&line);
        self.submit_or_command()
    }
}
