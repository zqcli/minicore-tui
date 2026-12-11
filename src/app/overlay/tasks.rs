//! Async task aggregation, counting, sorting, filtering, and Tasks sidebar selection.

use minicore_host_protocol::SessionRef;

use super::AsyncTaskItem;
use crate::app::{App, Session, agent_cards, resident};

/// The root conversation whose delegated tasks are currently in scope:
/// the anchored `root` when `Sidebar::Tasks` is open, else the current session.
pub(crate) fn tasks_root(app: &App) -> Option<SessionRef> {
    if let Some(tb) = app.tasks_sidebar() {
        Some(tb.root.clone())
    } else {
        app.resident.current().map(Session::address)
    }
}

/// Cards in the same precedence order as the Tasks list: `root` transcript
/// newest first, followed by root-scoped cards retained outside that transcript.
fn task_cards_for<'a>(
    resident: &'a resident::Sessions,
    cards: &'a agent_cards::Cards,
    root: &SessionRef,
) -> impl Iterator<Item = &'a crate::transcript::agent_card::AgentCard> {
    let root_owned = root.clone();
    resident
        .find(root)
        .into_iter()
        .flat_map(|session| {
            session
                .transcript
                .blocks()
                .iter()
                .rev()
                .filter_map(|block| match block {
                    crate::transcript::Block::Tool(call) => call.agent_card.as_deref(),
                    _ => None,
                })
        })
        .chain(cards.cards_for_root(root_owned, resident))
}

/// Resolve one explicitly selected child under `root` without building, filtering
/// and sorting the entire Tasks list. An active delegation still wins over an older result.
pub(crate) fn task_card_for<'a>(
    resident: &'a resident::Sessions,
    cards: &'a agent_cards::Cards,
    root: &SessionRef,
    target: &SessionRef,
) -> Option<&'a crate::transcript::agent_card::AgentCard> {
    let mut completed = None;
    for card in
        task_cards_for(resident, cards, root).filter(|card| &card.association.child == target)
    {
        if card.outcome().is_none() {
            return Some(card);
        }
        completed.get_or_insert(card);
    }
    completed
}

/// Unique agent tasks under `root`, without parsing historical result messages or
/// sorting the visible list. Animation needs only this live-state projection.
fn agent_tasks_for<'a>(
    app: &'a App,
    root: &SessionRef,
) -> impl Iterator<Item = &'a crate::transcript::agent_card::AgentCard> {
    let (active, completed): (Vec<_>, Vec<_>) =
        task_cards_for(&app.resident, &app.agent_cards, root)
            .partition(|card| card.outcome().is_none());
    let mut seen = std::collections::HashSet::new();
    active
        .into_iter()
        .chain(completed)
        .filter(move |card| seen.insert(card.key.child.session_id.as_str()))
}

pub(in crate::app) fn has_running_tasks(app: &App) -> bool {
    let Some(root) = tasks_root(app) else {
        return false;
    };
    agent_tasks_for(app, &root).any(|card| AsyncTaskItem::Agent(card).is_running(app))
}

#[derive(Default)]
pub(crate) struct TaskCounts {
    pub needs_input: usize,
    pub running: usize,
    pub blocked: usize,
    pub paused: usize,
    pub idle: usize,
    pub failed: usize,
    pub closed: usize,
}

pub(crate) fn task_counts(app: &App, items: &[AsyncTaskItem<'_>]) -> TaskCounts {
    use minicore_host_protocol::{SessionStatus, TurnOutcome};
    let mut counts = TaskCounts::default();
    for item in items {
        match item.effective_status(app) {
            Some(SessionStatus::WaitingInput) => counts.needs_input += 1,
            Some(SessionStatus::Running | SessionStatus::Compacting) => counts.running += 1,
            Some(SessionStatus::Blocked) => counts.blocked += 1,
            Some(SessionStatus::Paused) => counts.paused += 1,
            Some(SessionStatus::Idle) => {
                counts.idle += 1;
                counts.failed +=
                    usize::from(item.effective_last_outcome(app) == Some(TurnOutcome::Failed));
            }
            Some(SessionStatus::Closing | SessionStatus::Closed) | None => counts.closed += 1,
        }
    }
    counts
}

/// All async tasks for `root`, aggregated per unique child Session.
pub(crate) fn task_items_for<'a>(app: &'a App, root: &SessionRef) -> Vec<AsyncTaskItem<'a>> {
    let mut items: Vec<_> = agent_tasks_for(app, root)
        .map(AsyncTaskItem::Agent)
        .collect();
    let mut seen_sessions: std::collections::HashSet<_> = items
        .iter()
        .map(|item| item.session_id().to_owned())
        .collect();
    if let Some(session) = app.resident.find(root) {
        for block in session.transcript.blocks().iter().rev() {
            if let crate::transcript::Block::User {
                kind: crate::transcript::UserKind::Delegated,
                text,
                ..
            } = block
                && let Some(summary) = crate::ui::delegated::summary(text)
                && seen_sessions.insert(summary.session_id.clone())
            {
                items.push(AsyncTaskItem::StandaloneDelegated { summary });
            }
        }
    }
    items
}

/// All async tasks for the active scope (`TasksSidebar.root` when open, else current).
/// The activity dock can count these without paying for display order.
pub(crate) fn task_items(app: &App) -> Vec<AsyncTaskItem<'_>> {
    let Some(root) = tasks_root(app) else {
        return Vec::new();
    };
    task_items_for(app, &root)
}

/// Tasks list for `root`, ordered: waiting input, running, paused, failed, idle, closed/released.
pub fn async_tasks_for<'a>(app: &'a App, root: &SessionRef) -> Vec<AsyncTaskItem<'a>> {
    let mut items = task_items_for(app, root);
    items.sort_by_key(|item| item.priority(app));
    items
}

/// Tasks list order: waiting input, running, paused, failed, idle, then closed/released.
pub fn async_tasks(app: &App) -> Vec<AsyncTaskItem<'_>> {
    let mut items = task_items(app);
    items.sort_by_key(|item| item.priority(app));
    items
}

pub fn matching_async_tasks<'a>(
    app: &App,
    items: &'a [AsyncTaskItem<'a>],
    filter: &str,
) -> Vec<&'a AsyncTaskItem<'a>> {
    items
        .iter()
        .filter(|item| item.matches_filter(filter, app))
        .collect()
}

impl App {
    /// Locate a selected task by identity when anchored, without jumping to another row.
    pub(crate) fn tasks_sidebar_index(
        &self,
        matched: &[&AsyncTaskItem<'_>],
        selected: usize,
        target: Option<&SessionRef>,
    ) -> Option<usize> {
        if let Some(target) = target {
            return matched.iter().position(|item| {
                matches!(item, AsyncTaskItem::Agent(card) if &card.association.child == target)
            });
        }
        (!matched.is_empty()).then(|| selected.min(matched.len() - 1))
    }

    /// Live/retained child target selected in `Sidebar::Tasks`, if backed by an
    /// openable Host Session (returns `None` for evicted/standalone/empty/vanished items).
    pub fn tasks_selected_live_target(&self) -> Option<SessionRef> {
        let tb = self.tasks_sidebar().filter(|_| !self.overlay.is_view())?;
        if let Some(target) = &tb.selected_target {
            if tb.fallback.unavailable_target.as_ref() == Some(target) {
                return None;
            }
            let card = task_card_for(&self.resident, &self.agent_cards, &tb.root, target)?;
            if card.history_unavailable
                || !AsyncTaskItem::Agent(card).matches_filter(&tb.list.filter, self)
            {
                return None;
            }
            return Some(target.clone());
        }
        let all = async_tasks_for(self, &tb.root);
        let matched = matching_async_tasks(self, &all, &tb.list.filter);
        let (target, unavailable) = self
            .tasks_sidebar_index(&matched, tb.list.selected, None)
            .and_then(|idx| matched[idx].open_target())?;
        if unavailable || tb.fallback.unavailable_target.as_ref() == Some(&target) {
            return None;
        }
        Some(target)
    }

    /// Whether `Sidebar::Tasks` is visible and rendering the read-only fallback
    /// preview (evicted/reclaimed child, standalone history summary, loading,
    /// vanished target, or empty task list) instead of a live foreground child.
    pub fn tasks_fallback_active(&self) -> bool {
        if !self.is_tasks_sidebar_visible() {
            return false;
        }
        let Some(target) = self.tasks_selected_live_target() else {
            return true;
        };
        self.resident
            .current()
            .is_none_or(|session| session.address() != target)
    }

    /// Whether `Sidebar::Sessions` is visible while no live selected session
    /// matches the foreground resident conversation (empty selection, loading,
    /// or unavailable).
    pub fn sessions_unavailable_active(&self) -> bool {
        if !self.is_sessions_sidebar_visible() {
            return false;
        }
        let Some(selected) = self.selected_session() else {
            return true;
        };
        let target = super::session_target(selected);
        self.resident
            .current()
            .is_none_or(|session| session.address() != target)
    }

    /// Whether either `/tasks` or `/sessions` sidebar is visible and showing an
    /// unavailable/fallback state instead of a live foreground conversation.
    pub fn sidebar_fallback_active(&self) -> bool {
        self.tasks_fallback_active() || self.sessions_unavailable_active()
    }

    /// Whether the active right-pane/foreground conversation can receive direct user input.
    pub fn active_session_can_send(&self) -> bool {
        if self.sidebar_fallback_active() {
            return false;
        }
        self.resident
            .current()
            .is_none_or(|session| session.status().can_send())
    }
}
