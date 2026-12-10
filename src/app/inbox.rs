//! Unified Inbox projection and Host queue operations across the current
//! conversation and its active delegated child sessions.

use minicore_host_protocol::{
    AgentMessageKind, CallError, FaultKind, InputChannel, InputList, InputQueue, MessageId,
    MessageInput, MessageMode, MessageSource, QueuedInputRecord, SessionRef,
};

use super::overlay::{AsyncTaskItem, Overlay, async_tasks, short_session_id};
use super::{App, Msg, NoticeLevel, composer, tasks};

/// Scope tab inside the unified bottom `Inbox` sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InboxTab {
    /// Focused on one specific child session (when opened from `Ctrl+B` Tasks).
    Target { session: SessionRef, label: String },
    /// Every queued User and Agent message in the active collaboration scope.
    All,
    /// Only Agent-originated messages (`agent_next_step` + `agent_next_turn`).
    Agent,
    /// Only User-originated messages (`next_step` + `next_turn`).
    User,
}

/// Unique key identifying one queued inbox message on Host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxEntryKey {
    pub target: SessionRef,
    pub message_id: MessageId,
}

/// One queued input projected from Host's `InputList` for display in `/inbox`.
#[derive(Clone, Debug)]
pub struct InboxItem {
    pub target: SessionRef,
    pub target_label: String,
    pub channel: InputChannel,
    pub queue: InputQueue,
    pub order: u64,
    pub record: QueuedInputRecord,
    pub wait_reason: &'static str,
}

impl InboxItem {
    pub fn key(&self) -> InboxEntryKey {
        InboxEntryKey {
            target: self.target.clone(),
            message_id: self.record.input.message_id.clone(),
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match self.queue {
            InputQueue::NextStep => "steer",
            InputQueue::NextTurn => "follow-up",
        }
    }

    pub fn sender_label(&self) -> String {
        match &self.record.source {
            MessageSource::User => "[you]".to_owned(),
            source @ MessageSource::Agent { .. } => {
                let raw = crate::ui::blocks::agent_sender_label(source);
                raw.strip_prefix("from ").unwrap_or(&raw).to_owned()
            }
        }
    }

    pub fn is_result_notification(&self) -> bool {
        match &self.record.source {
            MessageSource::Agent { message_kind, .. } => {
                *message_kind == Some(AgentMessageKind::Result)
                    || (message_kind.is_none()
                        && crate::ui::delegated::is_result(&self.record.input.text))
            }
            MessageSource::User => false,
        }
    }

    pub fn preview(&self) -> String {
        if self.is_result_notification()
            && let Some(summary) = crate::ui::delegated::summary(&self.record.input.text)
        {
            let who = summary
                .member
                .as_deref()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| short_session_id(&summary.session_id));
            return format!("[result] {who} · {}", summary.outcome);
        }
        crate::wrap::sanitize(&self.record.input.text.replace('\n', " "))
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Active composer edit session for a queued inbox message removed via `e`.
#[derive(Debug)]
pub struct InboxEditTarget {
    pub target: SessionRef,
    pub target_label: String,
    pub original_mode: MessageMode,
    pub previous_draft: Option<composer::Entry>,
    pub return_to: Option<Box<Overlay>>,
}

/// Payload carried across the async `input.remove` round-trip when editing.
#[derive(Clone, Debug)]
pub struct PendingInboxEdit {
    pub target_label: String,
    pub original_mode: MessageMode,
    pub text: String,
}

/// Sessions included in the active collaboration Inbox scope: the current
/// session plus all active delegated children in `async_tasks(app)`.
pub fn scope_sessions(app: &App) -> Vec<(SessionRef, String)> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if let Some(current) = app.resident.current() {
        let addr = current.address();
        seen.insert(addr.clone());
        let label = current
            .info
            .title
            .as_deref()
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!("current ({})", t.trim()))
            .unwrap_or_else(|| "current".to_owned());
        out.push((addr, label));
    }
    if let Some(tb) = app.tasks_sidebar()
        && seen.insert(tb.root.clone())
    {
        let label = app
            .resident
            .find(&tb.root)
            .and_then(|s| s.info.title.as_deref())
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!("main ({})", t.trim()))
            .unwrap_or_else(|| "main".to_owned());
        out.push((tb.root.clone(), label));
    }
    for task in async_tasks(app) {
        if let Some((target, unavailable)) = task.open_target()
            && !unavailable
            && seen.insert(target.clone())
        {
            let label = task
                .task_name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("#{}", task.short_id()));
            out.push((target, label));
        }
    }
    out
}

/// Human-readable reason why queued inputs on `target` have not yet been bound.
pub fn wait_reason_for(app: &App, target: &SessionRef) -> &'static str {
    if let Some(session) = app.resident.find(target) {
        if session.paused() {
            return "paused";
        }
        if session.interaction.is_some() {
            return "waiting for input";
        }
        if session.is_busy() || session.compacting() {
            return "turn active";
        }
        return "queued";
    }
    if let Some(summary) = app.session_summary(target) {
        if !summary.pause_reasons.is_empty() {
            return "paused";
        }
        if summary.pending_interactions > 0 {
            return "waiting for input";
        }
        if summary.active_turn_id.is_some() || summary.owned_work.preparing {
            return "turn active";
        }
    }
    "queued"
}

fn resident_agent_counts(session: &super::session::Session) -> (usize, usize) {
    if let Some(queue) = session.queue.as_ref()
        && queue.controller_revision >= session.state.data.controller_revision
    {
        return (queue.agent_next_step.len(), queue.agent_next_turn.len());
    }
    (
        session.state.data.agent_next_step.len(),
        session.state.data.agent_next_turn.len(),
    )
}

fn resident_total_counts(session: &super::session::Session) -> (usize, usize) {
    if let Some(queue) = session.queue.as_ref()
        && queue.controller_revision >= session.state.data.controller_revision
    {
        return (
            queue.next_step.len() + queue.agent_next_step.len(),
            queue.next_turn.len() + queue.agent_next_turn.len(),
        );
    }
    let d = &session.state.data;
    (
        d.next_step.len() + d.agent_next_step.len(),
        d.next_turn.len() + d.agent_next_turn.len(),
    )
}

/// Live counts `(agent_steer, agent_follow_up)` across the current session and
/// all delegated children in its already deduplicated task projection.
pub(crate) fn agent_inbox_counts(app: &App, items: &[AsyncTaskItem<'_>]) -> (usize, usize) {
    let current = app.resident.current();
    let current_addr = current.map(super::Session::address);
    let (mut steer, mut follow) = current.map_or((0, 0), resident_agent_counts);
    for item in items {
        if let AsyncTaskItem::Agent(card) = item
            && current_addr.as_ref() != Some(&card.key.child)
        {
            let (s, f) = child_agent_inbox_counts(app, &card.key.child, card.state.as_ref());
            steer += s;
            follow += f;
        }
    }
    (steer, follow)
}

fn child_agent_inbox_counts(
    app: &App,
    target: &SessionRef,
    card_state: Option<&minicore_host_core::SessionSnapshot>,
) -> (usize, usize) {
    if let Some(session) = app.resident.find(target) {
        return resident_agent_counts(session);
    }
    if let Some(state) = card_state {
        return (
            state.data.agent_next_step.len(),
            state.data.agent_next_turn.len(),
        );
    }
    if let Some(list) = app.dock.inbox_queues.get(target) {
        return (list.agent_next_step.len(), list.agent_next_turn.len());
    }
    if let Some(summary) = app.session_summary(target) {
        return (summary.agent_next_step, summary.agent_next_turn);
    }
    (0, 0)
}

/// Pending counts `(total_steer, total_follow_up)` for a single session across
/// BOTH Agent and User channels (used in `Ctrl+B` Tasks badges & detail).
pub fn session_pending_counts(
    app: &App,
    target: &SessionRef,
    card_state: Option<&minicore_host_core::SessionSnapshot>,
) -> (usize, usize) {
    if let Some(session) = app.resident.find(target) {
        return resident_total_counts(session);
    }
    if let Some(state) = card_state {
        let d = &state.data;
        return (
            d.next_step.len() + d.agent_next_step.len(),
            d.next_turn.len() + d.agent_next_turn.len(),
        );
    }
    if let Some(list) = app.dock.inbox_queues.get(target) {
        return (
            list.next_step.len() + list.agent_next_step.len(),
            list.next_turn.len() + list.agent_next_turn.len(),
        );
    }
    if let Some(summary) = app.session_summary(target) {
        return (
            summary.next_step + summary.agent_next_step,
            summary.next_turn + summary.agent_next_turn,
        );
    }
    (0, 0)
}

/// Collects all queued items from Host `InputList` caches across the active
/// collaboration scope (plus an optional extra `target_scope` if not already included).
pub fn collect_items(app: &App, target_scope: Option<&(SessionRef, String)>) -> Vec<InboxItem> {
    let mut scopes = scope_sessions(app);
    if let Some((target, label)) = target_scope
        && !scopes.iter().any(|(existing, _)| existing == target)
    {
        scopes.push((target.clone(), label.clone()));
    }
    let mut items = Vec::new();
    for (target, target_label) in scopes {
        let list = app
            .resident
            .find(&target)
            .and_then(|s| s.queue.as_ref())
            .or_else(|| app.dock.inbox_queues.get(&target));
        let Some(list) = list else {
            continue;
        };
        let wait_reason = wait_reason_for(app, &target);
        let push_lane = |out: &mut Vec<InboxItem>,
                         records: &[QueuedInputRecord],
                         channel: InputChannel,
                         queue: InputQueue| {
            for rec in records {
                out.push(InboxItem {
                    target: target.clone(),
                    target_label: target_label.clone(),
                    channel,
                    queue,
                    order: rec.order,
                    record: rec.clone(),
                    wait_reason,
                });
            }
        };
        push_lane(
            &mut items,
            &list.next_step,
            InputChannel::User,
            InputQueue::NextStep,
        );
        push_lane(
            &mut items,
            &list.next_turn,
            InputChannel::User,
            InputQueue::NextTurn,
        );
        push_lane(
            &mut items,
            &list.agent_next_step,
            InputChannel::Agent,
            InputQueue::NextStep,
        );
        push_lane(
            &mut items,
            &list.agent_next_turn,
            InputChannel::Agent,
            InputQueue::NextTurn,
        );
    }
    // Order: steers first, then follow-ups; newest/highest-priority sessions natural order.
    items.sort_by_key(|item| {
        (
            match item.queue {
                InputQueue::NextStep => 0u8,
                InputQueue::NextTurn => 1u8,
            },
            match item.channel {
                InputChannel::User => 0u8,
                InputChannel::Agent => 1u8,
            },
            item.record.received_at,
            item.order,
        )
    });
    items
}

/// Filters collected items by active `InboxTab` and free-text query.
pub fn filter_items<'a>(
    items: &'a [InboxItem],
    tab: &InboxTab,
    filter: &str,
) -> Vec<&'a InboxItem> {
    let tokens: Vec<String> = filter
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    items
        .iter()
        .filter(|item| match tab {
            InboxTab::Target { session, .. } => &item.target == session,
            InboxTab::All => true,
            InboxTab::Agent => item.channel == InputChannel::Agent,
            InboxTab::User => item.channel == InputChannel::User,
        })
        .filter(|item| {
            if tokens.is_empty() {
                return true;
            }
            let haystack = format!(
                "{} {} {} {} {} {} {} {}",
                match item.channel {
                    InputChannel::User => "user",
                    InputChannel::Agent => "agent",
                },
                item.mode_label(),
                item.sender_label(),
                item.target_label,
                item.target.session_id,
                item.wait_reason,
                item.preview(),
                item.record.input.text,
            )
            .to_lowercase();
            tokens.iter().all(|tok| haystack.contains(tok.as_str()))
        })
        .collect()
}

/// Available tabs in cycle order along with their label and unfiltered count.
pub fn tabs_for(
    items: &[InboxItem],
    target_scope: Option<&(SessionRef, String)>,
) -> Vec<(InboxTab, String, usize)> {
    let mut tabs = Vec::with_capacity(4);
    if let Some((session, label)) = target_scope {
        let count = items.iter().filter(|i| &i.target == session).count();
        tabs.push((
            InboxTab::Target {
                session: session.clone(),
                label: label.clone(),
            },
            label.clone(),
            count,
        ));
    }
    let all_count = items.len();
    let agent_count = items
        .iter()
        .filter(|i| i.channel == InputChannel::Agent)
        .count();
    let user_count = items
        .iter()
        .filter(|i| i.channel == InputChannel::User)
        .count();
    tabs.push((InboxTab::All, "All".to_owned(), all_count));
    tabs.push((InboxTab::Agent, "Agent".to_owned(), agent_count));
    tabs.push((InboxTab::User, "User".to_owned(), user_count));
    tabs
}

impl App {
    pub(crate) fn open_inbox_for_selected_session(&mut self) {
        let Some(row) = self.selected_session() else {
            return;
        };
        let session = super::overlay::session_target(row);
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
            list: super::FilterList::new(),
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

    pub(super) fn on_inbox_inputs(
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

    pub(super) fn on_inbox_removed(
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
    pub(super) fn submit_inbox_edit(&mut self, follow: bool) -> bool {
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

    pub(super) fn on_inbox_edit_sent(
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
    pub(super) fn cancel_inbox_edit(&mut self) -> bool {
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
