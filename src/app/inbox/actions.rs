//! Inbox sheet lifecycle and Host input queue mutations.

use minicore_host_protocol::{
    CallError, FaultKind, InputList, MessageId, MessageInput, MessageMode, SessionRef,
};

use super::{InboxEditTarget, InboxTab, PendingInboxEdit, scope_sessions};
use crate::app::overlay::{Overlay, short_session_id};
use crate::app::{App, FilterList, Msg, NoticeLevel, tasks};

impl App {
    pub(crate) fn open_inbox_for_selected_session(&mut self) {
        let Some(row) = self.selected_session() else {
            return;
        };
        let session = crate::app::overlay::session_target(row);
        let label = row
            .title
            .as_deref()
            .filter(|title| !title.trim().is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("#{}", short_session_id(row.id.as_str())));
        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
        let return_to = (!parent.is_none()).then(|| Box::new(parent));
        self.open_inbox(InboxTab::Target { session, label }, return_to);
    }

    /// Opens the unified bottom `Inbox` sheet on `tab`, optionally remembering
    /// a parent overlay (`return_to`, e.g. `Ctrl+B` Tasks) to restore on `Esc`.
    pub fn open_inbox(&mut self, tab: InboxTab, return_to: Option<Box<Overlay>>) {
        let target_scope = match &tab {
            InboxTab::Target { session, label } => Some((session.clone(), label.clone())),
            _ => None,
        };
        self.overlay = Overlay::Inbox {
            tab,
            target_scope: target_scope.clone(),
            list: FilterList::new(),
            filtering: false,
            confirm_delete: None,
            return_to,
        };
        self.refresh_inbox_queues(target_scope.as_ref().map(|(s, _)| s));
    }

    /// Refreshes native `session.inputs()` across the current session and every
    /// delegated child in the collaboration scope.
    pub(crate) fn refresh_inbox_queues(&mut self, extra_target: Option<&SessionRef>) {
        let mut targets: Vec<SessionRef> = scope_sessions(self)
            .into_iter()
            .map(|(target, _)| target)
            .collect();
        if let Some(extra) = extra_target
            && !targets.contains(extra)
        {
            targets.push(extra.clone());
        }
        for target in targets {
            if let Some(epoch) = self.resident.find(&target).map(|s| s.epoch) {
                self.refresh_inputs(epoch);
            } else {
                let client = self.host.client.session(target.clone());
                self.spawn_msg(async move {
                    let result = client
                        .inputs(tasks::options())
                        .await
                        .map_err(|error| error.to_string());
                    Msg::InboxInputs(target, result)
                });
            }
        }
    }

    pub(in crate::app) fn on_inbox_inputs(
        &mut self,
        target: SessionRef,
        result: Result<InputList, String>,
    ) {
        match result {
            Ok(list) => {
                if let Some(session) = self.resident.find_mut(&target)
                    && session
                        .queue
                        .as_ref()
                        .is_none_or(|old| list.controller_revision >= old.controller_revision)
                {
                    session.queue = Some(list.clone());
                }
                self.dock.inbox_queues.insert(target, list);
            }
            Err(error) => {
                self.with_notice_for(&target, |app| {
                    app.notice(NoticeLevel::Error, format!("Refresh inbox: {error}"))
                });
            }
        }
    }

    /// Removes one queued message from Host via `input.remove`. When `edit` is
    /// `Some`, loads the removed message into the bottom multi-line Composer on
    /// confirmed removal (preventing races or duplicate execution).
    pub(crate) fn remove_inbox_item(
        &mut self,
        target: SessionRef,
        message_id: MessageId,
        edit: Option<PendingInboxEdit>,
    ) {
        if !self.require_control() {
            return;
        }
        let client = self.host.client.session(target.clone());
        let id = message_id.clone();
        self.spawn_msg(async move {
            let result = match tasks::operation_id() {
                Ok(operation_id) => client
                    .remove_input(operation_id, id, None, tasks::options())
                    .await
                    .map(|_| ()),
                Err(error) => Err(CallError::Protocol { message: error }),
            };
            Msg::InboxRemoved {
                target,
                message_id,
                edit,
                result,
            }
        });
    }

    pub(in crate::app) fn on_inbox_removed(
        &mut self,
        target: SessionRef,
        message_id: MessageId,
        edit: Option<PendingInboxEdit>,
        result: Result<(), CallError>,
    ) {
        self.refresh_inbox_queues(Some(&target));
        match result {
            Ok(()) => {
                let prune = |list: &mut InputList| {
                    list.next_step.retain(|r| r.input.message_id != message_id);
                    list.next_turn.retain(|r| r.input.message_id != message_id);
                    list.agent_next_step
                        .retain(|r| r.input.message_id != message_id);
                    list.agent_next_turn
                        .retain(|r| r.input.message_id != message_id);
                };
                if let Some(session) = self.resident.find_mut(&target)
                    && let Some(queue) = session.queue.as_mut()
                {
                    prune(queue);
                }
                if let Some(queue) = self.dock.inbox_queues.get_mut(&target) {
                    prune(queue);
                }
                if let Some(pending) = edit {
                    let return_to = match std::mem::replace(&mut self.overlay, Overlay::None) {
                        Overlay::Inbox { return_to, .. } => return_to,
                        other => {
                            self.overlay = other;
                            None
                        }
                    };
                    let previous_draft =
                        (!self.composer.is_empty()).then(|| self.composer.take_submission());
                    self.composer.restore_text(&pending.text);
                    self.dock.inbox_edit = Some(InboxEditTarget {
                        target,
                        target_label: pending.target_label,
                        original_mode: pending.original_mode,
                        previous_draft,
                        return_to,
                    });
                } else {
                    self.flash_text("Removed from inbox");
                }
            }
            Err(CallError::Business(fault))
                if fault.kind() == Some(FaultKind::SessionInputAlreadyBound) =>
            {
                self.notice(
                    NoticeLevel::Info,
                    "Message was already consumed by the model and can no longer be edited or removed",
                );
            }
            Err(CallError::Business(fault))
                if fault.kind() == Some(FaultKind::SessionInputNotFound) =>
            {
                self.notice(NoticeLevel::Info, "Queued message is no longer pending");
            }
            Err(error) => {
                self.error(format!("Remove queued message: {error}"));
            }
        }
    }

    /// Submits the bottom composer while in `inbox_edit` mode to the edited
    /// item's target session (`Enter` → steer, `Alt+Enter` → follow-up).
    pub(in crate::app) fn submit_inbox_edit(&mut self, follow: bool) -> bool {
        let Some(edit) = self.dock.inbox_edit.take() else {
            return false;
        };
        let text = self.composer.take_submission();
        if let Some(prev) = edit.previous_draft {
            self.composer.restore_submission(prev);
        }
        if edit.return_to.is_some() {
            self.restore_parent_overlay(edit.return_to);
        }
        if text.text().trim_end().is_empty() {
            self.flash_text("Edit discarded");
            return true;
        }
        let mode = if follow {
            MessageMode::FollowUp
        } else {
            MessageMode::Steer
        };
        if let Some(epoch) = self.resident.find(&edit.target).map(|s| s.epoch) {
            self.push_local_input(epoch, text, mode, None);
            self.flash_text(if follow {
                "Re-queued as follow-up"
            } else {
                "Re-queued as steer"
            });
        } else {
            // Send directly to non-resident child session via HostClient.
            let target = edit.target.clone();
            let client = self.host.client.session(target.clone());
            let body = text.text().to_owned();
            self.spawn_msg(async move {
                let message_id = match MessageId::new() {
                    Ok(id) => id,
                    Err(error) => {
                        return Msg::InboxEditSent {
                            target,
                            follow,
                            result: Err(error.to_string()),
                        };
                    }
                };
                match client
                    .send(
                        MessageInput {
                            message_id,
                            mode,
                            text: body,
                            in_reply_to: None,
                        },
                        tasks::options(),
                    )
                    .await
                {
                    Ok(receipt) => {
                        let list = client
                            .inputs(tasks::options())
                            .await
                            .map_err(|e| crate::fault::call_error(&e));
                        Msg::InboxEditSent {
                            target,
                            follow,
                            result: Ok((receipt.result.start_error, list)),
                        }
                    }
                    Err(error) => Msg::InboxEditSent {
                        target,
                        follow,
                        result: Err(format!(
                            "Send edited message: {}",
                            crate::fault::call_error(&error)
                        )),
                    },
                }
            });
        }
        true
    }

    pub(in crate::app) fn on_inbox_edit_sent(
        &mut self,
        target: SessionRef,
        follow: bool,
        result: Result<
            (
                Option<minicore_host_protocol::Fault>,
                Result<InputList, String>,
            ),
            String,
        >,
    ) {
        match result {
            Ok((start_error, list)) => {
                self.on_inbox_inputs(target.clone(), list);
                if let Some(fault) = start_error {
                    let summary = crate::fault::summary(&fault);
                    let detail = tasks::session_error(&target, crate::fault::details(&fault));
                    self.with_notice_for(&target, |app| {
                        app.notice(
                            NoticeLevel::Error,
                            format!("Edited message was accepted; {summary}"),
                        );
                    });
                    self.set_last_error(detail);
                } else {
                    self.flash_text(if follow {
                        "Re-queued as follow-up"
                    } else {
                        "Re-queued as steer"
                    });
                }
            }
            Err(error) => {
                self.with_notice_for(&target, |app| app.notice(NoticeLevel::Error, error));
            }
        }
    }

    /// Cancels `inbox_edit` mode on `Esc`: never silently re-sends; keeps text
    /// safely in the composer so nothing is lost.
    pub(in crate::app) fn cancel_inbox_edit(&mut self) -> bool {
        let Some(edit) = self.dock.inbox_edit.take() else {
            return false;
        };
        if edit.return_to.is_some() {
            self.restore_parent_overlay(edit.return_to);
        }
        self.notice(
            NoticeLevel::Info,
            "Original queued message was removed · edited text kept in composer (enter to send, ctrl+u to clear)",
        );
        true
    }
}
