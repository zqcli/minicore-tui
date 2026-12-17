//! Keys for the composer: editing, sending, scrolling and the shortcuts that
//! do not need an overlay.

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::app::commands::{self, Executed, ExtensionInput, ParsedInput};
use crate::app::{Action, App, NoticeLevel, Panel, Scroll};
use crate::transcript::{Block, UserKind};
use minicore_host_protocol::ReasoningPreference;

/// A second Ctrl+C within this long of the first quits.
const QUIT_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

impl App {
    pub(super) fn cycle_conversation_details(&mut self) -> &'static str {
        (self.view.groups_expanded, self.view.tools_expanded) =
            match (self.view.groups_expanded, self.view.tools_expanded) {
                (false, _) => (true, true),
                (true, true) => (true, false),
                (true, false) => (false, false),
            };
        for session in self.resident.iter_mut() {
            session.transcript.reset_group_overrides();
        }
        match (self.view.groups_expanded, self.view.tools_expanded) {
            (_, true) => "expanded",
            (true, false) => "work groups only",
            (false, false) => "collapsed",
        }
    }

    /// A composer key, then the completion list brought in step with the draft.
    pub(super) fn on_composer_input(&mut self, key: KeyEvent) -> Option<Action> {
        let before = self.composer.version();
        if key.code != KeyCode::Enter {
            self.dock.armed_unknown = None;
        }
        let action = self.on_composer_key(key);
        let edited = self.composer.version() != before;
        let typed = edited
            && matches!(
                key.code,
                KeyCode::Char(_) | KeyCode::Backspace | KeyCode::Delete
            );
        self.sync_completion(edited, typed && self.dock.inbox_edit.is_none());
        action
    }

    /// Copies the draft's selection and drops it, so Ctrl+C can quit again; a
    /// cut removes the text only when the clipboard will take it.
    fn copy_draft_selection(&mut self, cut: bool) {
        let Some(text) = self.composer.selected_text().map(str::to_owned) else {
            return;
        };
        if cut {
            if let Err(error) = crate::clipboard::check(&text) {
                self.notice(NoticeLevel::Error, error);
                return;
            }
            self.composer.delete_selection();
        } else {
            self.composer.clear_selection();
        }
        self.copy(text);
    }

    pub(super) fn on_composer_key(&mut self, key: KeyEvent) -> Option<Action> {
        let ctrl = super::is_ctrl(key);
        let alt = super::is_alt(key);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let code = super::ascii_key(key.code);
        // With no draft, Shift+Home and Shift+End keep scrolling like Home and End.
        if !self.composer.is_empty() && super::select_text(&mut self.composer, key) {
            return None;
        }
        if !matches!(code, KeyCode::Char('c') if ctrl) {
            self.feedback.quit_armed = None;
        }
        match code {
            // Ctrl+Enter is for terminals that cannot deliver Alt+Enter.
            KeyCode::Enter if alt || ctrl => return self.submit_draft(true, key.kind),
            // Raw-mode crossterm decodes legacy ESC LF as Alt+Ctrl+J.
            #[cfg(unix)]
            KeyCode::Char('j') if alt && ctrl => return self.submit_draft(true, key.kind),
            KeyCode::Enter if shift => self.composer.newline(),
            KeyCode::Enter => return self.submit_draft(false, key.kind),
            KeyCode::Char('j') if ctrl => self.composer.newline(),
            KeyCode::Esc if self.composer.selection().is_some() => self.composer.clear_selection(),
            KeyCode::Esc if self.dock.inbox_edit.is_some() => {
                self.cancel_inbox_edit();
            }
            KeyCode::Esc if self.is_sidebar_visible() => {
                if let Some(sb) = &mut self.sidebar {
                    sb.set_focus(crate::app::TaskFocus::List);
                    sb.set_detail_open(false);
                }
            }
            KeyCode::Esc => self.escape(),
            KeyCode::Tab
                if self.is_sidebar_visible()
                    && self.composer.is_empty()
                    && key.modifiers.is_empty() =>
            {
                if let Some(sb) = &mut self.sidebar {
                    sb.set_focus(crate::app::TaskFocus::List);
                    sb.set_detail_open(false);
                }
            }
            KeyCode::Char('c') if ctrl && self.composer.selection().is_some() => {
                self.copy_draft_selection(false);
                self.feedback.quit_armed = None;
            }
            KeyCode::Char('c') if ctrl => {
                let now = tokio::time::Instant::now();
                if self
                    .feedback
                    .quit_armed
                    .is_some_and(|at| now - at <= QUIT_WINDOW)
                {
                    return Some(Action::Quit);
                }
                self.feedback.quit_armed = Some(now);
                if self.composer.is_empty() {
                    self.notice(NoticeLevel::Info, "Press Ctrl+C again to quit");
                } else {
                    self.composer.clear();
                }
            }
            KeyCode::Char('d') if ctrl => {
                if self.composer.is_empty() {
                    return Some(Action::Quit);
                }
                self.composer.delete();
            }
            KeyCode::Char('g') if ctrl => return Some(Action::EditDraft),
            KeyCode::Char('v') if ctrl || alt => self.paste_clipboard(),
            KeyCode::Char('x') if ctrl && self.composer.selection().is_some() => {
                self.copy_draft_selection(true);
            }
            KeyCode::Char('x') if ctrl => return Some(Action::CopyLastAnswer),
            KeyCode::Char('o') if ctrl => {
                self.pin_view();
                let state = self.cycle_conversation_details();
                self.feedback
                    .set_flash(format!("Conversation details: {state}"));
            }
            KeyCode::Char('t') if ctrl => {
                self.pin_view();
                self.view.show_reasoning = !self.view.show_reasoning;
                let state = if self.view.show_reasoning {
                    "visible"
                } else {
                    "hidden"
                };
                self.feedback.set_flash(format!("Thinking blocks: {state}"));
            }
            KeyCode::Char('r') if ctrl => self.toggle_sessions_global(),
            KeyCode::Char('b') if ctrl => self.toggle_tasks_global(),
            KeyCode::Char('l') if ctrl => self.open_panel(Panel::Models),
            KeyCode::Char('p') if ctrl => {
                return Some(Action::CycleModel { forward: !shift });
            }
            KeyCode::Char('f') if ctrl => self.open_panel(Panel::Find),
            KeyCode::BackTab => return self.next_reasoning().map(Action::SetReasoning),
            // Mid-word `@` is text, as in an address.
            KeyCode::Char('@') if self.word_start() == self.composer.cursor() => {
                self.composer.type_char('@');
                self.open_panel(Panel::Files);
            }
            // Arrows move inside a multi-line draft and only browse history at
            // its first and last line.
            KeyCode::Up if alt => return Some(Action::RecallQueued),
            KeyCode::Up | KeyCode::Down if ctrl => self.jump_to_user_message(key),
            KeyCode::Up => {
                if !self.composer.move_up() {
                    self.composer.history_prev();
                }
            }
            KeyCode::Down => {
                if !self.composer.move_down() {
                    self.composer.history_next();
                }
            }
            // Home and End move in a draft; with no draft Home and always End
            // also scroll, so the jump label's `End` works mid-draft too.
            KeyCode::Home if ctrl || self.composer.is_empty() => {
                self.jump_to_top();
            }
            KeyCode::End => {
                self.composer.move_end();
                self.set_keyboard_scroll(Scroll::Follow);
            }
            KeyCode::Home => self.composer.move_home(),
            // Four rows of the previous page stay in view.
            KeyCode::PageUp => self.scroll_by(-self.page_rows()),
            KeyCode::PageDown => self.scroll_by(self.page_rows()),
            KeyCode::F(1) => self.open_panel(Panel::Help),
            _ => super::edit_text(&mut self.composer, key),
        }
        None
    }

    /// A terminal paste. The composer decides whether the payload becomes a
    /// single token; a pasted `/name` opens the command list like typing does.
    pub fn on_paste(&mut self, text: &str) {
        if self.feedback.fatal.is_some() || self.paste_panel(text) {
            return;
        }
        if matches!(
            self.overlay,
            crate::app::Overlay::Unconfirmed {
                mode: crate::app::unconfirmed::ReviewMode::Edit(_),
                ..
            }
        ) {
            if !self
                .dock
                .unconfirmed_editor
                .insert_bounded(text, crate::app::unconfirmed::EDIT_BYTES)
            {
                self.notice(
                    NoticeLevel::Error,
                    "The unconfirmed input edit buffer is full; its original is retained",
                );
            }
            return;
        }
        if self.on_overlay_paste(text) {
            return;
        }
        if self.has_interaction()
            || !matches!(
                self.overlay,
                crate::app::Overlay::None | crate::app::Overlay::Palette { .. }
            )
        {
            return;
        }
        self.composer.insert(text);
        self.sync_completion(true, self.dock.inbox_edit.is_none());
    }

    pub(super) fn submit_or_command(&mut self) -> Option<Action> {
        self.submit_draft(false, KeyEventKind::Press)
    }

    /// Prompt templates expand for either queue; other slash text keeps the
    /// follow-up shortcut's existing literal-input behavior.
    pub(super) fn submit_draft(&mut self, follow: bool, kind: KeyEventKind) -> Option<Action> {
        let text = self.composer.text();
        let parsed = ParsedInput::new(text);
        if let Some(input) = parsed.extension {
            if kind != KeyEventKind::Press {
                return None;
            }
            if self.dock.inbox_edit.is_some() {
                self.notice(
                    NoticeLevel::Usage,
                    "Finish editing the queued message before running an extension",
                );
            } else {
                match input {
                    ExtensionInput::Backend { id, command, args } => {
                        let (id, command, args) =
                            (id.to_owned(), command.to_owned(), args.to_owned());
                        if let Err(error) = self.open_extension(&id, &command, &args) {
                            self.notice(NoticeLevel::Usage, error);
                        }
                    }
                    ExtensionInput::Panel { id, panel, arg } => self.open_pty_panel(
                        crate::pty::PanelKey::new(id, panel),
                        arg.to_owned(),
                        true,
                    ),
                    ExtensionInput::InvalidReserved => self.notice_reserved_extension(),
                }
            }
            return None;
        }
        // An Inbox edit is queued message text, including any leading slash.
        if self.dock.inbox_edit.is_some() {
            return Some(Action::Submit { follow });
        }
        if let Some(("cmd", argument)) = parsed.command {
            let (name, args) = argument
                .split_once(char::is_whitespace)
                .unwrap_or((argument, ""));
            if name.is_empty() {
                self.overlay = crate::app::Overlay::Palette { selected: 0 };
                return None;
            }
            if let Some(expanded) = self.expand_template(name, args.trim()) {
                self.composer.set_text(&expanded);
                return Some(Action::Submit { follow });
            }
            self.notice(
                NoticeLevel::Usage,
                format!("Unknown prompt template: {name}"),
            );
            return None;
        }
        if follow {
            return Some(Action::Submit { follow });
        }
        let executed = parsed
            .command
            .and_then(|(name, argument)| commands::execute(name, argument));
        if let Some(problem) = executed
            .as_ref()
            .and_then(|executed| self.invalid_argument(executed))
        {
            // The draft stays so the argument can be corrected in place.
            self.notice(NoticeLevel::Usage, problem);
            return None;
        }
        match executed {
            Some(Executed::Prefill(prefix)) => {
                let text = match prefix.as_str() {
                    "/rename " => format!(
                        "/rename {}",
                        self.resident
                            .current()
                            .and_then(|session| session.info.title.clone())
                            .unwrap_or_default()
                    ),
                    _ => prefix,
                };
                self.composer.set_text(&text);
                // Offer the choices at once, as typing the space would.
                if self.palette_arg().is_some() || self.template_query().is_some() {
                    self.overlay = crate::app::Overlay::Palette { selected: 0 };
                }
                None
            }
            Some(Executed::Action(action)) => {
                self.composer.clear();
                Some(action)
            }
            Some(Executed::Panel(panel)) => {
                self.composer.clear();
                self.open_panel(panel);
                None
            }
            Some(Executed::Noop) => {
                let name = parsed.command.map_or("", |(name, _)| name);
                self.notice(NoticeLevel::Usage, commands::needs_argument(name));
                None
            }
            None => self.submit_line(),
        }
    }

    /// An argument the catalog already rules out, checked before anything is
    /// sent so every command reports it the same way and keeps the draft.
    fn invalid_argument(&self, executed: &Executed) -> Option<String> {
        match executed {
            Executed::Action(Action::SwitchModel(arg)) => {
                let models = self.selectable_models();
                commands::resolve_model(&models, arg).err()
            }
            Executed::Action(Action::SetReasoning(level)) => {
                let levels = self.reasoning_levels();
                (!levels.is_empty() && !levels.contains(level)).then(|| {
                    let names: Vec<String> = levels
                        .iter()
                        .map(|level| {
                            serde_json::to_value(level)
                                .ok()
                                .and_then(|v| v.as_str().map(str::to_owned))
                                .unwrap_or_default()
                        })
                        .collect();
                    format!("This model supports reasoning {}", names.join("|"))
                })
            }
            _ => None,
        }
    }

    /// A draft no built-in command claims: a typo that Enter warns
    /// about once, or a prompt. `//` escapes a leading slash.
    fn submit_line(&mut self) -> Option<Action> {
        let text = self.composer.text();
        if let Some(name) = commands::possible_typo(text)
            && self.dock.armed_unknown.as_deref() != Some(text.trim())
        {
            let known = commands::COMMANDS.iter().map(|command| command.name);
            let notice = commands::unknown_notice(name, commands::closest(name, known));
            self.dock.armed_unknown = Some(text.trim().to_owned());
            self.notice(NoticeLevel::Usage, notice);
            return None;
        }
        Some(Action::Submit { follow: false })
    }

    pub(super) fn page_rows(&self) -> isize {
        self.viewport_rows().saturating_sub(4).max(1) as isize
    }

    /// A pending Home must not reset a newer reading position when older pages arrive.
    fn set_keyboard_scroll(&mut self, scroll: Scroll) {
        if let Some(session) = self.resident.current_mut() {
            session.jump_to_top = false;
        }
        self.view.scroll = scroll;
    }

    /// Ctrl+↑/↓: puts the previous or next user message at the top. Past the
    /// last one the view follows the tail again.
    pub(super) fn jump_to_user_message(&mut self, key: KeyEvent) {
        if key.modifiers != KeyModifiers::CONTROL {
            return;
        }
        let forward = key.code == KeyCode::Down;
        let blocks = self.transcript_blocks();
        let layout = &self.view.layout;
        let (top, offset) = match self.view.scroll {
            Scroll::Anchor { block, offset } => (block, offset),
            Scroll::Follow if forward => return,
            Scroll::Follow => {
                let max_top = layout.total_rows().saturating_sub(layout.viewport.height);
                layout.anchor(max_top)
            }
        };
        let is_user = |block: &Block| {
            matches!(
                block,
                Block::User {
                    kind: UserKind::Prompt | UserKind::Steering | UserKind::FollowUp,
                    ..
                }
            )
        };
        // Block zero may start with the banner or paging hint, before the message.
        let start = |block| layout.state.header_rows_for(block) as u16;
        let target = if forward {
            blocks
                .iter()
                .enumerate()
                .skip(top + usize::from(offset >= start(top)))
                .find(|(_, block)| is_user(block))
                .map(|(index, _)| index)
        } else {
            let end = top + usize::from(offset > start(top));
            blocks[..end.min(blocks.len())].iter().rposition(is_user)
        };
        let scroll = match target {
            Some(block) => Scroll::Anchor {
                block,
                offset: start(block),
            },
            None if forward => Scroll::Follow,
            None => return,
        };
        self.set_keyboard_scroll(scroll);
    }

    /// Shift+Tab: the next supported reasoning level.
    fn next_reasoning(&self) -> Option<ReasoningPreference> {
        let current = self.reasoning()?;
        let levels = self.reasoning_levels();
        let next = levels
            .iter()
            .position(|level| *level == current)
            .map_or(0, |at| (at + 1) % levels.len());
        levels.get(next).copied()
    }
}
