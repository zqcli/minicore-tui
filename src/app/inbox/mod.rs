//! Unified Inbox projection and Host queue operations across the current
//! conversation and its active delegated child sessions.

mod actions;

use minicore_host_core::SessionSnapshot;
use minicore_host_protocol::{
    BindingRevision, DelegationAssociation, InputList, InputQueue, MessageId, MessageMode,
    MessageSource, QueuedInputRecord, SessionRef,
};

use super::overlay::{AsyncTaskItem, Overlay, async_tasks, short_session_id};
use super::resident::Target;
use super::{App, composer};

/// The revision stays unknown only until the catalog resolves an unopened target.
pub type InboxScope = (SessionRef, String, Option<BindingRevision>);

pub struct CachedInboxQueue {
    pub binding_revision: BindingRevision,
    pub list: InputList,
}

/// Ready reads live only in the owning Session or the nonresident queue.
pub(super) enum InboxRead {
    Loading(u64),
    Failed(String),
}

#[derive(Default)]
pub(crate) struct InboxProjection<'a> {
    pub items: Vec<InboxItem<'a>>,
    pub loading: bool,
    pub waiting_for_binding: bool,
    pub failure: Option<String>,
}

/// Scope tab inside the unified bottom `Inbox` sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InboxTab {
    /// Focused on one specific child session (when opened from `Ctrl+B` Tasks).
    Target { session: SessionRef, label: String },
    /// Every queued message in the active collaboration scope.
    All,
    /// Only Agent-originated messages (`agent_next_step` + `agent_next_turn`).
    Agent,
    /// Only User-originated messages, excluding Automation on the same channel.
    User,
}

/// Unique key identifying one queued inbox message on Host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboxEntryKey {
    pub(in crate::app) binding_revision: Option<minicore_host_protocol::BindingRevision>,
    pub target: SessionRef,
    pub message_id: MessageId,
}

/// One queued input projected from Host's `InputList` for display in `/inbox`.
#[derive(Clone, Debug)]
pub struct InboxItem<'a> {
    binding_revision: Option<minicore_host_protocol::BindingRevision>,
    pub target: SessionRef,
    pub target_label: String,
    pub record: &'a QueuedInputRecord,
    pub wait_reason: &'static str,
}

impl InboxItem<'_> {
    pub fn matches_removal(&self, key: &InboxEntryKey) -> bool {
        self.record.source.is_user()
            && self.binding_revision == key.binding_revision
            && self.target == key.target
            && self.record.input.message_id == key.message_id
    }

    pub fn key(&self) -> InboxEntryKey {
        InboxEntryKey {
            binding_revision: self.binding_revision,
            target: self.target.clone(),
            message_id: self.record.input.message_id.clone(),
        }
    }

    pub fn mode_label(&self) -> &'static str {
        match self.record.queue {
            InputQueue::NextStep => "steer",
            InputQueue::NextTurn => "follow-up",
        }
    }

    pub fn source_label(&self) -> &'static str {
        match self.record.source {
            MessageSource::User {} => "User",
            MessageSource::Agent { .. } => "Agent",
            MessageSource::Automation { .. } => "Automation",
        }
    }

    pub fn sender_label(&self) -> String {
        if let Some(summary) = self.result_summary() {
            return crate::delegated::sender_handle(&summary).into_owned();
        }
        match &self.record.source {
            MessageSource::User {} => "[you]".to_owned(),
            MessageSource::Automation { .. } => {
                crate::ui::blocks::agent_sender_label(&self.record.source)
            }
            source @ MessageSource::Agent { .. } => {
                let raw = crate::ui::blocks::agent_sender_label(source);
                raw.strip_prefix("from ").unwrap_or(&raw).to_owned()
            }
        }
    }

    fn result_association(&self) -> Option<&DelegationAssociation> {
        crate::delegated::result_association(
            &self.record.source,
            &self.record.delegations,
            Some(&self.target),
        )
    }

    pub fn is_result_notification(&self) -> bool {
        self.result_association().is_some()
    }

    pub(crate) fn result_summary(&self) -> Option<crate::delegated::Summary<'_>> {
        let association = self.result_association()?;
        crate::delegated::sourced_summary(&self.record.input.text, &self.record.source, association)
    }

    pub fn preview(&self) -> String {
        if let Some(summary) = self.result_summary() {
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
fn scope_sessions(app: &App) -> Vec<(SessionRef, String, Option<&SessionSnapshot>)> {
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
        out.push((addr, label, None));
    }
    if let Some(tb) = app.tasks_sidebar()
        && app
            .resident
            .find(&tb.root)
            .is_none_or(|s| s.info.agent_id == tb.root.agent_id)
        && seen.insert(tb.root.clone())
    {
        let label = app
            .resident
            .find_exact(&tb.root)
            .and_then(|s| s.info.title.as_deref())
            .filter(|t| !t.trim().is_empty())
            .map(|t| format!("main ({})", t.trim()))
            .unwrap_or_else(|| "main".to_owned());
        out.push((tb.root.clone(), label, None));
    }
    for task in async_tasks(app) {
        if let Some((target, unavailable)) = task.open_target()
            && !unavailable
            && app
                .resident
                .find(&target)
                .is_none_or(|s| s.info.agent_id == target.agent_id)
            && seen.insert(target.clone())
        {
            let label = task
                .task_name()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("#{}", task.short_id()));
            let AsyncTaskItem::Agent(card) = task;
            out.push((target, label, card.state.as_ref()));
        }
    }
    out
}

/// Human-readable reason why queued inputs on `target` have not yet been bound.
pub fn wait_reason_for(app: &App, target: &SessionRef) -> &'static str {
    if let Some(session) = app.resident.find_exact(target) {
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

/// Live counts across the current Session and its deduplicated task projection.
pub(crate) fn agent_inbox_counts(app: &App, items: &[AsyncTaskItem<'_>]) -> (usize, usize) {
    let current = app.current_ref();
    let (mut steer, mut follow) = current
        .as_ref()
        .map_or((0, 0), |target| queue_counts(app, target, None, false));
    for item in items {
        let AsyncTaskItem::Agent(card) = item;
        if current.as_ref() != Some(&card.key.child) {
            let (s, f) = queue_counts(app, &card.key.child, card.state.as_ref(), false);
            steer += s;
            follow += f;
        }
    }
    (steer, follow)
}

/// Tasks badges include both Agent and User channels.
pub fn session_pending_counts(
    app: &App,
    target: &SessionRef,
    card_state: Option<&SessionSnapshot>,
) -> (usize, usize) {
    queue_counts(app, target, card_state, true)
}

fn queue_counts(
    app: &App,
    target: &SessionRef,
    card_state: Option<&SessionSnapshot>,
    include_user: bool,
) -> (usize, usize) {
    let counts = |step, turn, agent_step, agent_turn| {
        if include_user {
            (step + agent_step, turn + agent_turn)
        } else {
            (agent_step, agent_turn)
        }
    };
    let state = queue_state(app, target, card_state);
    if let Some(list) = current_queue(app, target, state) {
        counts(
            list.next_step.len(),
            list.next_turn.len(),
            list.agent_next_step.len(),
            list.agent_next_turn.len(),
        )
    } else if let Some(snapshot) = state
        && covers_removal(
            app,
            target,
            snapshot.binding_revision,
            snapshot.data.controller_revision,
        )
    {
        let d = &snapshot.data;
        counts(
            d.next_step.len(),
            d.next_turn.len(),
            d.agent_next_step.len(),
            d.agent_next_turn.len(),
        )
    } else if !app.dock.inbox_floors.contains_key(target)
        && let Some(row) = app.session_summary(target)
    {
        counts(
            row.next_step,
            row.next_turn,
            row.agent_next_step,
            row.agent_next_turn,
        )
    } else {
        (0, 0)
    }
}

fn queue_state<'a>(
    app: &'a App,
    target: &SessionRef,
    card_state: Option<&'a SessionSnapshot>,
) -> Option<&'a SessionSnapshot> {
    app.resident
        .find_exact(target)
        .map(|session| &session.state)
        .or_else(|| app.nav.pending_states.get(target))
        .into_iter()
        .chain(card_state)
        .max_by_key(|s| (s.binding_revision, s.data.controller_revision))
}

fn covers_removal(
    app: &App,
    target: &SessionRef,
    binding: BindingRevision,
    revision: minicore_host_protocol::ControllerRevision,
) -> bool {
    app.dock
        .inbox_floors
        .get(target)
        .is_none_or(|&floor| (binding, revision) >= floor)
}

fn covers_state(
    app: &App,
    target: &SessionRef,
    binding: BindingRevision,
    list: &InputList,
    state: Option<&SessionSnapshot>,
) -> bool {
    covers_removal(app, target, binding, list.controller_revision)
        && state.is_none_or(|state| {
            state.binding_revision < binding
                || (state.binding_revision == binding
                    && list.controller_revision >= state.data.controller_revision)
        })
}

fn current_queue<'a>(
    app: &'a App,
    target: &SessionRef,
    state: Option<&SessionSnapshot>,
) -> Option<&'a InputList> {
    let (revision, list) = if let Some(session) = app.resident.find_exact(target) {
        (session.binding_revision(), session.queue.as_ref()?)
    } else {
        let cached = app.dock.inbox_queues.get(target)?;
        if app.session_summary(target)?.binding_revision != cached.binding_revision {
            return None;
        }
        (cached.binding_revision, &cached.list)
    };
    (list.session_id == target.session_id
        && list.agent_id == target.agent_id
        && !app.dock.inbox_reads.contains_key(target)
        && covers_state(app, target, revision, list, state))
    .then_some(list)
}

impl App {
    pub(crate) fn inbox_queue(&self, target: &SessionRef) -> Option<&InputList> {
        current_queue(self, target, queue_state(self, target, None))
    }
}

/// `input.remove` addresses a Message ID across both channels and queues.
fn queued_records(list: &InputList) -> impl Iterator<Item = &QueuedInputRecord> {
    list.next_step
        .iter()
        .chain(&list.next_turn)
        .chain(&list.agent_next_step)
        .chain(&list.agent_next_turn)
}

/// A recall must not target a User ID also present in any other queue entry.
pub(super) fn has_ambiguous_user_ids(list: &InputList) -> bool {
    let mut ids: std::collections::HashSet<_> = queued_records(list)
        .filter(|record| !record.source.is_user())
        .map(|record| &record.input.message_id)
        .collect();
    queued_records(list)
        .any(|record| record.source.is_user() && !ids.insert(&record.input.message_id))
}

/// Collects all queued items from Host `InputList` caches across the active
/// collaboration scope (plus an optional extra `target_scope` if not already included).
pub fn collect_items<'a>(app: &'a App, target_scope: Option<&InboxScope>) -> Vec<InboxItem<'a>> {
    project(app, target_scope).items
}

pub(crate) fn project<'a>(app: &'a App, target_scope: Option<&InboxScope>) -> InboxProjection<'a> {
    let mut scopes = scope_sessions(app);
    if let Some((target, label, _)) = target_scope
        && !scopes.iter().any(|(existing, _, _)| existing == target)
    {
        scopes.push((target.clone(), label.clone(), None));
    }
    let mut view = InboxProjection::default();
    for (target, target_label, card_state) in scopes {
        let binding_revision = app.capture_target(&target).map(|t| t.binding_revision);
        if binding_revision.is_none()
            || target_scope
                .is_some_and(|(addr, _, rev)| addr == &target && *rev != binding_revision)
        {
            if app.dock.inbox_waiting.contains(&target) {
                view.waiting_for_binding = true;
            } else {
                view.failure
                    .get_or_insert_with(|| format!("{target_label}: Session binding unavailable"));
            }
            continue;
        }
        let state = queue_state(app, &target, card_state);
        let Some(list) = current_queue(app, &target, state) else {
            let read = app.dock.inbox_reads.get(&target);
            if matches!(read, Some((_, InboxRead::Loading(_))))
                || app
                    .resident
                    .find_exact(&target)
                    .is_some_and(|s| s.inputs_gate.loading)
            {
                view.loading = true;
            } else {
                let reason = match read {
                    Some((_, InboxRead::Failed(error))) => error.as_str(),
                    _ => "Queue unavailable · reopen Inbox to refresh",
                };
                view.failure
                    .get_or_insert_with(|| format!("{target_label}: {reason}"));
            }
            continue;
        };
        let wait_reason = wait_reason_for(app, &target);
        for record in queued_records(list) {
            view.items.push(InboxItem {
                binding_revision,
                target: target.clone(),
                target_label: target_label.clone(),
                record,
                wait_reason,
            });
        }
    }
    // Order: steers first, then follow-ups; newest/highest-priority sessions natural order.
    view.items.sort_by_key(|item| {
        (
            item.record.queue == InputQueue::NextTurn,
            item.record.source.is_agent(),
            item.record.received_at,
            item.record.order,
        )
    });
    view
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
            InboxTab::Agent => item.record.source.is_agent(),
            InboxTab::User => item.record.source.is_user(),
        })
        .filter(|item| {
            if tokens.is_empty() {
                return true;
            }
            let haystack = format!(
                "{} {} {} {} {} {} {} {}",
                item.source_label(),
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
    target_scope: Option<&InboxScope>,
) -> Vec<(InboxTab, String, usize)> {
    let mut tabs = Vec::with_capacity(4);
    if let Some((session, label, _)) = target_scope {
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
    let agent_count = items.iter().filter(|i| i.record.source.is_agent()).count();
    let user_count = items.iter().filter(|i| i.record.source.is_user()).count();
    tabs.push((InboxTab::All, "All".to_owned(), all_count));
    tabs.push((InboxTab::Agent, "Agent".to_owned(), agent_count));
    tabs.push((InboxTab::User, "User".to_owned(), user_count));
    tabs
}
