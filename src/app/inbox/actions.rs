//! Inbox sheet lifecycle and Host input queue mutations.

use minicore_host_protocol::{
    BindingRevision, CallError, ControllerRevision, FaultKind, InputList, MessageId, MessageMode,
    SessionRef,
};

use super::{
    InboxEditHandoff, InboxEditTarget, InboxRead, InboxTab, PendingInboxEdit, scope_sessions,
};
use crate::app::overlay::{Overlay, short_session_id};
use crate::app::resident::Target;
use crate::app::{App, FilterList, Msg, NoticeLevel, composer, tasks};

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
    /// The unscoped `/inbox` also recovers an edit saved outside the composer.
    pub fn open_inbox(&mut self, tab: InboxTab, return_to: Option<Box<Overlay>>) {
        if tab == InboxTab::All
            && let Some(InboxEditHandoff::Saved {
                target,
                original_mode,
                entry,
            }) = self
                .dock
                .inbox_edit_handoff
                .take_if(|handoff| matches!(handoff, InboxEditHandoff::Saved { .. }))
        {
            // A label such as "current" was relative to the original view.
            let label = format!("Session {}", target.session.session_id);
            self.begin_inbox_edit(target, label, original_mode, entry, return_to);
            return;
        }
        let target_scope = match &tab {
            InboxTab::Target { session, label } => Some((
                session.clone(),
                label.clone(),
                self.capture_target(session).map(|t| t.binding_revision),
            )),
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
        self.refresh_inbox_queues(target_scope.as_ref().map(|(s, _, _)| s));
    }

    /// Refreshes native `session.inputs()` across the current session and every
    /// delegated child in the collaboration scope.
    pub(crate) fn refresh_inbox_queues(&mut self, extra_target: Option<&SessionRef>) {
        let mut targets: Vec<SessionRef> = scope_sessions(self)
            .into_iter()
            .map(|(target, _, _)| target)
            .collect();
        if let Some(extra) = extra_target
            && !targets.contains(extra)
        {
            targets.push(extra.clone());
        }
        for target in targets {
            self.refresh_inbox_target(target);
        }
    }

    pub(in crate::app) fn resume_inbox_reads(&mut self) {
        for target in std::mem::take(&mut self.dock.inbox_waiting) {
            if self.capture_target(&target).is_some() {
                self.refresh_inbox_target(target);
            } else if self.catalog.due {
                self.dock.inbox_waiting.insert(target);
            }
        }
    }

    pub(in crate::app) fn refresh_inbox_target(&mut self, target: SessionRef) {
        let Some(owner) = self.capture_target(&target) else {
            if self.dock.inbox_waiting.insert(target) {
                self.refresh_catalogs();
            }
            self.reconcile_inbox_confirmation();
            return;
        };
        let revision = owner.binding_revision;
        if let Overlay::Inbox {
            target_scope: Some((address, _, expected)),
            ..
        } = &mut self.overlay
            && *address == target
            && expected.is_none()
        {
            *expected = Some(revision);
        }
        if let Some(epoch) = owner.epoch {
            self.refresh_inputs(epoch);
            self.reconcile_inbox_confirmation();
            return;
        }
        let read = self.next_operation();
        self.dock
            .inbox_reads
            .insert(target.clone(), (revision, InboxRead::Loading(read)));
        self.reconcile_inbox_confirmation();
        let client = self.host.client.session(&target.session_id);
        self.spawn_msg(async move {
            let result = client
                .inputs(tasks::options())
                .await
                .map_err(|error| crate::fault::call_error(&error));
            Msg::InboxInputs(target, revision, read, result)
        });
    }

    pub(in crate::app) fn on_inbox_inputs(
        &mut self,
        target: SessionRef,
        revision: BindingRevision,
        result: Result<InputList, String>,
    ) {
        let Some(owner) = self
            .capture_target(&target)
            .filter(|t| t.binding_revision == revision)
        else {
            return;
        };
        self.dock.inbox_reads.remove(&target);
        match result {
            Ok(list) => {
                if !self.install_inbox_queue(&owner, list) {
                    let error =
                        InboxRead::Failed("Queue snapshot out of date · reopen Inbox".into());
                    self.dock.inbox_reads.insert(target, (revision, error));
                }
            }
            Err(error) => {
                self.with_notice_for(&target, |app| {
                    app.notice(NoticeLevel::Error, format!("Refresh inbox: {error}"))
                });
                self.dock
                    .inbox_reads
                    .insert(target, (revision, InboxRead::Failed(error)));
            }
        }
        self.reconcile_inbox_confirmation();
    }

    /// The owner is captured at reduction, after checking the request's frozen binding.
    pub(in crate::app) fn install_inbox_queue(&mut self, owner: &Target, list: InputList) -> bool {
        let target = &owner.session;
        let binding_revision = owner.binding_revision;
        let state = super::queue_state(self, target, None);
        if list.host_id != owner.host_id
            || list.host_incarnation != owner.incarnation
            || list.agent_id != target.agent_id
            || list.session_id != target.session_id
        {
            return false;
        }
        if super::current_queue(self, target, state)
            .is_some_and(|old| old.controller_revision > list.controller_revision)
        {
            return true;
        }
        if !super::covers_state(self, target, binding_revision, &list, state) {
            return false;
        }
        if let Some(epoch) = owner.epoch {
            self.dock.inbox_queues.remove(target);
            self.session_mut(epoch).queue = Some(list);
        } else {
            self.dock.inbox_queues.insert(
                target.clone(),
                super::CachedInboxQueue {
                    binding_revision,
                    list,
                },
            );
        }
        true
    }

    pub(in crate::app) fn selected_inbox_item(&self) -> Option<super::InboxItem<'_>> {
        let Overlay::Inbox {
            tab,
            target_scope,
            list,
            ..
        } = &self.overlay
        else {
            return None;
        };
        let all = super::collect_items(self, target_scope.as_ref());
        let shown = super::filter_items(&all, tab, &list.filter);
        let index = list.selected_clamped(shown.len())?;
        Some(shown[index].clone())
    }

    /// A later refresh that restores the old order must not revive a stale prompt.
    pub(in crate::app) fn reconcile_inbox_confirmation(&mut self) {
        if let Overlay::Inbox {
            confirm_delete: Some(key),
            ..
        } = &self.overlay
            && !self
                .selected_inbox_item()
                .is_some_and(|item| item.matches_removal(key))
            && let Overlay::Inbox { confirm_delete, .. } = &mut self.overlay
        {
            *confirm_delete = None;
        }
    }

    /// Removes one queued message from Host via `input.remove`. When `edit` is
    /// `Some`, retains the text on confirmed removal and only attaches it to
    /// the composer that requested it.
    pub(crate) fn remove_inbox_item(
        &mut self,
        target: SessionRef,
        message_id: MessageId,
        edit: Option<PendingInboxEdit>,
    ) {
        // A later enqueue can reuse this ID. Bind removal to the exact snapshot
        // that proved it identifies one User message across all queues.
        let Some(queue) = self.inbox_queue(&target) else {
            return;
        };
        let (first, duplicate) = {
            let mut matching =
                super::queued_records(queue).filter(|record| record.input.message_id == message_id);
            (matching.next(), matching.next().is_some())
        };
        if duplicate {
            self.error("Cannot remove a queued message with a duplicate ID");
            return;
        }
        if !first.is_some_and(|record| record.source.is_user()) {
            return;
        }
        let expected = queue.controller_revision;
        if !self.require_control() {
            return;
        }
        let Some(delivery) = self.capture_target(&target) else {
            self.notice(
                NoticeLevel::Error,
                "Refresh Sessions before removing this input",
            );
            self.refresh_catalogs();
            return;
        };
        if edit.is_some() {
            if matches!(
                self.dock.inbox_edit_handoff,
                Some(InboxEditHandoff::Saved { .. })
            ) {
                self.notice(
                    NoticeLevel::Info,
                    "Resume the saved edit with /inbox before editing another message",
                );
                return;
            }
            if self.dock.inbox_edit.is_some() || self.dock.inbox_edit_handoff.is_some() {
                self.notice(NoticeLevel::Info, "Finish the current Inbox edit first");
                return;
            }
            self.dock.inbox_edit_handoff = Some(InboxEditHandoff::Removing {
                target: delivery.clone(),
                composer_epoch: self.resident.current().map(|session| session.epoch),
                draft_version: self.composer.version(),
                navigation: self.nav.open_generation,
            });
        }
        let client = self.host.client.session(&target.session_id);
        let id = message_id.clone();
        self.spawn_msg(async move {
            let result = match tasks::operation_id() {
                Ok(operation_id) => client
                    .remove_input(
                        delivery.binding(),
                        operation_id,
                        id,
                        Some(expected),
                        tasks::options(),
                    )
                    .await
                    .map(|receipt| receipt.result.controller_revision),
                Err(error) => Err(CallError::Protocol { message: error }),
            };
            Msg::InboxRemoved {
                target: delivery,
                message_id,
                edit,
                result,
            }
        });
    }

    pub(in crate::app) fn on_inbox_removed(
        &mut self,
        mut submitted: Target,
        message_id: MessageId,
        edit: Option<PendingInboxEdit>,
        result: Result<ControllerRevision, CallError>,
    ) {
        let current = self.target_matches(&submitted);
        // The composer belongs to the original epoch. Queue revisions follow
        // the binding across promotion or eviction of that resident view.
        submitted.epoch = None;
        if let Ok(revision) = &result
            && (current || self.target_matches(&submitted))
        {
            self.record_inbox_removal(&submitted, &message_id, *revision);
        }
        let target = submitted.session;
        let edit = edit.map(|pending| {
            let Some(InboxEditHandoff::Removing {
                target: delivery,
                composer_epoch,
                draft_version,
                navigation,
            }) = self.dock.inbox_edit_handoff.take()
            else {
                unreachable!("Inbox edit removal owns its in-flight context");
            };
            debug_assert_eq!(delivery.session, target);
            let can_attach = current
                && composer_epoch == self.resident.current().map(|session| session.epoch)
                && navigation == self.nav.open_generation
                && draft_version == self.composer.version();
            (pending, delivery, can_attach)
        });
        self.refresh_inbox_queues(Some(&target));
        match result {
            Ok(_) => {
                if let Some((pending, delivery, can_attach)) = edit {
                    let mut editor = composer::Composer::new();
                    editor.set_text(&pending.text);
                    let entry = editor.take_submission();
                    if can_attach && let Overlay::Inbox { return_to, .. } = &mut self.overlay {
                        let return_to = return_to.take();
                        self.begin_inbox_edit(
                            delivery,
                            pending.target_label,
                            pending.original_mode,
                            entry,
                            return_to,
                        );
                    } else {
                        self.save_inbox_edit(delivery, pending.original_mode, entry);
                    }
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

    fn record_inbox_removal(
        &mut self,
        owner: &Target,
        message_id: &MessageId,
        revision: ControllerRevision,
    ) {
        let target = &owner.session;
        let receipt = (owner.binding_revision, revision);
        let floor = self
            .dock
            .inbox_floors
            .entry(target.clone())
            .or_insert(receipt);
        *floor = (*floor).max(receipt);
        let queue = if let Some(session) = self.resident.find_mut(target) {
            session.queue.as_mut()
        } else {
            self.dock
                .inbox_queues
                .get_mut(target)
                .filter(|queue| queue.binding_revision == owner.binding_revision)
                .map(|queue| &mut queue.list)
        };
        // A gap may hide unrelated arrivals. Keep the old body inaccessible
        // until an authoritative read reaches the receipt's revision.
        if let Some(list) = queue
            && list.controller_revision.checked_add(1) == Some(revision)
            && *floor == receipt
        {
            list.next_step.retain(|r| &r.input.message_id != message_id);
            list.next_turn.retain(|r| &r.input.message_id != message_id);
            list.agent_next_step
                .retain(|r| &r.input.message_id != message_id);
            list.agent_next_turn
                .retain(|r| &r.input.message_id != message_id);
            list.controller_revision = revision;
        }
        self.reconcile_inbox_confirmation();
    }

    fn begin_inbox_edit(
        &mut self,
        target: Target,
        target_label: String,
        original_mode: MessageMode,
        entry: composer::Entry,
        return_to: Option<Box<Overlay>>,
    ) {
        let previous_draft = self.composer.take_submission();
        self.composer.restore_submission(entry);
        self.dock.inbox_edit = Some(InboxEditTarget {
            target,
            target_label,
            original_mode,
            previous_draft,
            return_to,
        });
        self.overlay = Overlay::None;
    }

    fn save_inbox_edit(
        &mut self,
        target: Target,
        original_mode: MessageMode,
        entry: composer::Entry,
    ) {
        debug_assert!(self.dock.inbox_edit_handoff.is_none());
        self.dock.inbox_edit_handoff = Some(InboxEditHandoff::Saved {
            target,
            original_mode,
            entry,
        });
        self.notice(NoticeLevel::Info, "Inbox edit saved · /inbox to resume");
    }

    /// Submits the bottom composer while in `inbox_edit` mode to the edited
    /// item's target session (`Enter` → steer, `Alt+Enter` → follow-up).
    pub(in crate::app) fn submit_inbox_edit(&mut self, follow: bool) -> bool {
        let Some(edit) = &self.dock.inbox_edit else {
            return false;
        };
        let empty = self.composer.text().trim_end().is_empty();
        if empty {
            self.composer.take_submission();
        } else {
            let budget_full =
                "Local input confirmation budget is full; F8 to review retained inputs";
            if !self.local_input_room(self.composer.submission_bytes()) {
                self.notice(NoticeLevel::Error, budget_full);
                return true;
            }
            let message_id = match MessageId::new() {
                Ok(message_id) => message_id,
                Err(error) => {
                    self.notice(NoticeLevel::Error, error.to_string());
                    return true;
                }
            };
            let target = edit.target.clone();
            let mode = if follow {
                MessageMode::FollowUp
            } else {
                MessageMode::Steer
            };
            let entry = self.composer.take_submission();
            if let Err(entry) = self.queue_local_input(target, entry, mode, message_id, None, true)
            {
                self.composer.restore_submission(entry);
                self.notice(NoticeLevel::Error, budget_full);
                return true;
            }
        }
        let edit = self.dock.inbox_edit.take().unwrap();
        self.composer.restore_submission(edit.previous_draft);
        if edit.return_to.is_some() {
            self.restore_parent_overlay(edit.return_to);
        }
        if empty {
            self.flash_text("Edit discarded");
        }
        true
    }

    /// Leaves the edit on `Esc`, keeping the removed input separately from the draft.
    pub(in crate::app) fn cancel_inbox_edit(&mut self) {
        if let Some(return_to) = self.suspend_inbox_edit() {
            self.restore_parent_overlay(Some(return_to));
        }
    }

    /// Preserve this edit and restore the outgoing composer before changing contexts.
    pub(in crate::app) fn suspend_inbox_edit(&mut self) -> Option<Box<Overlay>> {
        let edit = self.dock.inbox_edit.take()?;
        let entry = self.composer.take_submission();
        self.composer.restore_submission(edit.previous_draft);
        self.save_inbox_edit(edit.target, edit.original_mode, entry);
        edit.return_to
    }
}
