//! Async task aggregation, counting, sorting, filtering, and Tasks sidebar selection.

use minicore_host_protocol::{SessionRef, SessionStatus, Timestamp};

use super::{AsyncTaskItem, SessionScope, SessionScopeCounts, task_item::agent_session_status};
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
/// sorting the visible list.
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
    app.agent_cards.observers.iter().any(|(key, observer)| {
        let activity = &observer.activity;
        !activity.unavailable
            && activity.root == root
            && matches!(
                agent_session_status(app, &key.child, activity.observed).or(activity.fallback),
                Some(
                    minicore_host_protocol::SessionStatus::Running
                        | minicore_host_protocol::SessionStatus::Compacting
                )
            )
    })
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
                if item.effective_last_outcome(app) == Some(TurnOutcome::Failed) {
                    counts.failed += 1;
                } else {
                    counts.idle += 1;
                }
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
    let mut seen_sessions: std::collections::HashSet<_> =
        items.iter().map(AsyncTaskItem::session_id).collect();
    if let Some(session) = app.resident.find(root) {
        for block in session.transcript.blocks().iter().rev() {
            if let crate::transcript::Block::User {
                kind: crate::transcript::UserKind::Delegated,
                text,
                ..
            } = block
                && let Some(summary) = crate::ui::delegated::summary(text)
                && seen_sessions.insert(summary.session_id)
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

impl AsyncTaskItem<'_> {
    pub(crate) fn is_active(&self, app: &App) -> bool {
        self.effective_status(app)
            .is_some_and(SessionStatus::is_active)
    }

    fn matches(&self, app: &App, scope: SessionScope, filter: &str, now_ms: i64) -> bool {
        scope.includes(
            || self.is_active(app),
            || self.last_activity_at(app),
            now_ms,
        ) && self.matches_filter(filter, app)
    }
}

impl App {
    /// Freeze priority, never the cards or their current status.
    pub(in crate::app) fn snapshot_task_order(&mut self) {
        let Some(tb) = self.tasks_sidebar() else {
            return;
        };
        let ranks = async_tasks_for(self, &tb.root)
            .into_iter()
            .enumerate()
            .map(|(index, item)| (item.session_id().to_owned(), index))
            .collect();
        if let Some(tb) = self.tasks_sidebar_mut() {
            tb.ranks = ranks;
        }
    }

    pub(crate) fn task_sidebar_rows(&self) -> Vec<AsyncTaskItem<'_>> {
        let Some(tb) = self.tasks_sidebar() else {
            return Vec::new();
        };
        let mut rows = task_items_for(self, &tb.root);
        rows.sort_by_cached_key(|item| {
            tb.ranks
                .get(item.session_id())
                .copied()
                .unwrap_or(usize::MAX)
        });
        rows
    }

    pub(crate) fn count_picker_tasks(
        &self,
        rows: &[AsyncTaskItem<'_>],
        now_ms: i64,
    ) -> SessionScopeCounts {
        let mut counts = SessionScopeCounts::default();
        for item in rows {
            counts.add(item.is_active(self), item.last_activity_at(self), now_ms);
        }
        counts
    }

    pub(crate) fn filter_picker_tasks<'a>(
        &self,
        rows: &'a [AsyncTaskItem<'a>],
        scope: SessionScope,
        filter: &str,
        now_ms: i64,
    ) -> Vec<&'a AsyncTaskItem<'a>> {
        rows.iter()
            .filter(|item| item.matches(self, scope, filter, now_ms))
            .collect()
    }

    pub(in crate::app) fn shown_tasks<'a>(
        &self,
        rows: &'a [AsyncTaskItem<'a>],
    ) -> Vec<&'a AsyncTaskItem<'a>> {
        let Some(tb) = self.tasks_sidebar() else {
            return Vec::new();
        };
        self.filter_picker_tasks(
            rows,
            tb.scope,
            &tb.list.filter,
            Timestamp::now().unix_milliseconds(),
        )
    }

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
        if let Some(id) = self.tasks_sidebar()?.selected_history.as_deref() {
            return matched.iter().position(|item| {
                matches!(item, AsyncTaskItem::StandaloneDelegated { .. }) && item.session_id() == id
            });
        }
        (!matched.is_empty()).then(|| selected.min(matched.len() - 1))
    }

    /// Resolve an anchored child directly without building the list on each keystroke.
    pub(crate) fn tasks_selected_item(&self) -> Option<AsyncTaskItem<'_>> {
        let tb = self.tasks_sidebar()?;
        let now_ms = Timestamp::now().unix_milliseconds();
        let matches =
            |item: &AsyncTaskItem<'_>| item.matches(self, tb.scope, &tb.list.filter, now_ms);
        if let Some(target) = &tb.selected_target {
            let item = AsyncTaskItem::Agent(task_card_for(
                &self.resident,
                &self.agent_cards,
                &tb.root,
                target,
            )?);
            return matches(&item).then_some(item);
        }
        if let Some(id) = tb.selected_history.as_deref() {
            return task_items_for(self, &tb.root).into_iter().find(|item| {
                matches!(item, AsyncTaskItem::StandaloneDelegated { .. })
                    && item.session_id() == id
                    && matches(item)
            });
        }
        self.task_sidebar_rows()
            .into_iter()
            .filter(matches)
            .take(tb.list.selected.saturating_add(1))
            .last()
    }

    /// Live/retained child target selected in `Sidebar::Tasks`, if backed by an
    /// openable Host Session (returns `None` for evicted/standalone/empty/vanished items).
    pub fn tasks_selected_live_target(&self) -> Option<SessionRef> {
        self.tasks_selected_item()?
            .live_target(self.tasks_sidebar()?.fallback.unavailable_target.as_ref())
            .cloned()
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
