use crossterm::event::{KeyCode, KeyEvent};
use minicore_host_protocol::{ExtensionCallActionInput, ExtensionView};

use crate::app::filter_list::sanitize_single_line;
use crate::app::keys::{ascii_key, is_plain};
use crate::app::{Action, App, NoticeLevel, Overlay, picker};

impl App {
    pub(super) fn on_extension_key(&mut self, key: KeyEvent) -> Option<Action> {
        let Overlay::ExtensionView(panel) = &mut self.overlay else {
            return None;
        };
        let code = ascii_key(key.code);
        let plain = is_plain(key);
        let list = matches!(panel.view(), Some(ExtensionView::List { .. }));
        let page = panel.visible_rows.max(1);
        if panel.filtering {
            if matches!(code, KeyCode::Enter | KeyCode::Esc) {
                panel.filtering = false;
                return None;
            }
            let (outcome, changed) = panel.list.apply_filter_key(key);
            if outcome.is_consumed() {
                if changed {
                    panel.reindex();
                }
                panel.selected_action = 0;
                return None;
            }
        }
        if code == KeyCode::Esc || (plain && code == KeyCode::Char('q')) {
            if panel.loading {
                self.notice(
                    NoticeLevel::Info,
                    "View closed · sent extension operations are not cancelled",
                );
            }
            self.close_overlay();
            return None;
        }
        if panel.loading || !plain {
            return None;
        }
        if list {
            let len = panel.items().len();
            if panel.list.handle_nav_key(key, len, page).is_consumed() {
                panel.selected_action = 0;
                return None;
            }
        }
        match code {
            KeyCode::Char('/') if list => panel.filtering = true,
            KeyCode::Char('n') => {
                if let Some(cursor) = panel.result.as_ref().and_then(|r| r.next_cursor.clone()) {
                    self.call_extension(None, Some(cursor));
                }
            }
            KeyCode::Tab | KeyCode::Right | KeyCode::BackTab | KeyCode::Left => {
                let delta = if matches!(code, KeyCode::Left | KeyCode::BackTab) {
                    -1
                } else {
                    1
                };
                panel.selected_action =
                    picker::step(panel.selected_action, delta, panel.actions().len());
            }
            KeyCode::Enter if key.modifiers.is_empty() => {
                let (item_id, action) = *panel.actions().get(panel.selected_action)?;
                let revision_token = panel.result.as_ref()?.revision_token.clone();
                if action.requires_revision_token && revision_token.is_none() {
                    self.notice(NoticeLevel::Error, "Action requires a revision token");
                    return None;
                }
                let intent = Action::ExtensionAction {
                    instance: panel.panel_instance_id,
                    seq: panel.request_seq,
                    input: ExtensionCallActionInput {
                        id: action.id.clone(),
                        item_id: item_id.map(str::to_owned),
                        revision_token,
                    },
                };
                let Some(confirm) = &action.confirm else {
                    return Some(intent);
                };
                let title = format!(
                    "/{}:{} · {}",
                    panel.extension_id,
                    panel.command,
                    sanitize_single_line(&action.label)
                );
                let mut lines = vec![sanitize_single_line(confirm)];
                if let Some(id) = item_id {
                    lines.push(format!("Item: {}", sanitize_single_line(id)));
                }
                let parent = std::mem::replace(&mut self.overlay, Overlay::None);
                self.overlay = Overlay::Confirm {
                    title,
                    lines,
                    action: intent,
                    return_to: Some(Box::new(parent)),
                };
            }
            _ if !list => match code {
                KeyCode::Char('j') | KeyCode::Down => panel.scroll = panel.scroll.saturating_add(1),
                KeyCode::Char('k') | KeyCode::Up => panel.scroll = panel.scroll.saturating_sub(1),
                KeyCode::PageDown => panel.scroll = panel.scroll.saturating_add(page),
                KeyCode::PageUp => panel.scroll = panel.scroll.saturating_sub(page),
                KeyCode::Home => panel.scroll = 0,
                KeyCode::End => panel.scroll = usize::MAX,
                _ => {}
            },
            _ => {}
        }
        None
    }
}
