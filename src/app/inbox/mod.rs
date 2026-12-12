//! Unified Inbox projection and Host queue operations across the current
//! conversation and its active delegated child sessions.

mod actions;

use minicore_host_protocol::{
    AgentMessageKind, InputChannel, InputList, InputQueue, MessageId, MessageMode, MessageSource,
    QueuedInputRecord, SessionRef,
};

use super::overlay::{AsyncTaskItem, Overlay, async_tasks, short_session_id};
use super::resident::Target;
use super::{App, composer};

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
pub struct InboxItem<'a> {
    pub target: SessionRef,
    pub target_label: String,
    pub channel: InputChannel,
    pub queue: InputQueue,
    pub record: &'a QueuedInputRecord,
    pub wait_reason: &'static str,
}

impl InboxItem<'_> {
    pub fn matches_key(&self, key: &InboxEntryKey) -> bool {
        self.target == key.target && self.record.input.message_id == key.message_id
    }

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
        if matches!(
            &self.record.source,
            MessageSource::Agent {
                message_kind: Some(AgentMessageKind::Result) | None,
                ..
            }
        ) && let Some(summary) = crate::ui::delegated::summary(&self.record.input.text)
        {
            let who = summary
                .member
                .unwrap_or_else(|| short_session_id(summary.session_id));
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
    pub target: Target,
    pub target_label: String,
    pub original_mode: MessageMode,
    pub previous_draft: composer::Entry,
    pub return_to: Option<Box<Overlay>>,
}

/// The single edit outside the composer, awaiting removal or saved for recovery.
pub(super) enum InboxEditHandoff {
    Removing {
        target: Target,
        composer_epoch: Option<u64>,
        draft_version: u64,
        navigation: u64,
    },
    Saved {
        target: Target,
        original_mode: MessageMode,
        entry: composer::Entry,
    },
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
    if let Some(list) = nonresident_queue(app, target, card_state) {
        return (list.agent_next_step.len(), list.agent_next_turn.len());
    }
    if let Some(state) = card_state {
        return (
            state.data.agent_next_step.len(),
            state.data.agent_next_turn.len(),
        );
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
    if let Some(list) = nonresident_queue(app, target, card_state) {
        return (
            list.next_step.len() + list.agent_next_step.len(),
            list.next_turn.len() + list.agent_next_turn.len(),
        );
    }
    if let Some(state) = card_state {
        let d = &state.data;
        return (
            d.next_step.len() + d.agent_next_step.len(),
            d.next_turn.len() + d.agent_next_turn.len(),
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

fn nonresident_queue<'a>(
    app: &'a App,
    target: &SessionRef,
    card_state: Option<&minicore_host_core::SessionSnapshot>,
) -> Option<&'a InputList> {
    app.dock.inbox_queues.get(target).filter(|list| {
        card_state.is_none_or(|state| list.controller_revision >= state.data.controller_revision)
    })
}

/// Collects all queued items from Host `InputList` caches across the active
/// collaboration scope (plus an optional extra `target_scope` if not already included).
pub fn collect_items<'a>(
    app: &'a App,
    target_scope: Option<&(SessionRef, String)>,
) -> Vec<InboxItem<'a>> {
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
        let push_lane = |out: &mut Vec<InboxItem<'a>>,
                         records: &'a [QueuedInputRecord],
                         channel: InputChannel,
                         queue: InputQueue| {
            for rec in records {
                out.push(InboxItem {
                    target: target.clone(),
                    target_label: target_label.clone(),
                    channel,
                    queue,
                    record: rec,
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
            item.record.order,
        )
    });
    items
}

/// Filters collected items by active `InboxTab` and free-text query.
pub fn filter_items<'a, 'record>(
    items: &'a [InboxItem<'record>],
    tab: &InboxTab,
    filter: &str,
) -> Vec<&'a InboxItem<'record>> {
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
    items: &[InboxItem<'_>],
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
