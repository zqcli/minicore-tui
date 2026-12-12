//! Session summaries, tree ordering, scope filtering, and sidebar rename/copy helpers.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_core::SessionSummary;
use minicore_host_protocol::{AgentId, SessionId, SessionRef};

use super::{SessionScope, SessionScopeCounts};
use crate::app::picker::fuzzy_match;
use crate::app::{Action, App};

pub fn session_title(info: &SessionSummary) -> Option<&str> {
    info.title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
}

/// A preview is a display fallback, never a persisted or editable title.
pub fn session_label(info: &SessionSummary) -> &str {
    session_title(info)
        .or_else(|| {
            info.first_user_preview
                .as_deref()
                .filter(|text| !text.is_empty())
        })
        .unwrap_or_else(|| short_session_id(info.id.as_str()))
}

/// The folder a session's workspace ends in.
pub fn workspace_name(info: &SessionSummary) -> Option<Cow<'_, str>> {
    Path::new(&info.workspace.as_ref()?.path)
        .file_name()
        .map(|name| name.to_string_lossy())
}

/// The first six symbols of a native ID, enough to scan a picker row.
pub fn short_session_id(id: &str) -> &str {
    &id[..id.len().min(6)]
}

pub fn session_target(info: &SessionSummary) -> SessionRef {
    SessionRef {
        agent_id: info.agent_id.clone(),
        session_id: info.id.clone(),
    }
}

pub fn matching_sessions<'a>(
    rows: impl IntoIterator<Item = &'a SessionSummary>,
    filter: &str,
) -> Vec<&'a SessionSummary> {
    let filter = filter.trim();
    rows.into_iter()
        .filter(|info| {
            info.delegated_by.is_none()
                && (filter.is_empty()
                    || fuzzy_match(session_label(info), filter)
                    || info
                        .first_user_preview
                        .as_deref()
                        .is_some_and(|text| fuzzy_match(text, filter))
                    || fuzzy_match(info.id.as_str(), filter)
                    || fuzzy_match(info.agent_id.as_str(), filter)
                    || workspace_name(info).is_some_and(|name| fuzzy_match(&name, filter)))
        })
        .collect()
}

/// Orders top-level and forked sessions as a DFS forest grouped by `tree_parent`.
/// Each root family and sibling group is sorted by the most recent activity in
/// its subtree so working inside a forked child keeps its family at the top.
/// Missing parents and defensive cycles promote cleanly to top-level roots.
#[cfg(test)]
pub(crate) fn order_session_tree<'a>(sessions: &[&'a SessionSummary]) -> Vec<&'a SessionSummary> {
    order_session_tree_by(sessions, |info| (usize::MAX, false, info.last_activity_at))
}

/// Orders `sessions` in DFS parent→child tree order while ranking every root
/// and sibling subtree by its best `(live_rank, same_workspace, last_activity_at)`.
/// Because sorting happens at the subtree level before DFS emission, forked
/// children always remain grouped directly under their parent.
pub(crate) fn order_session_tree_by<'a, F>(
    sessions: &[&'a SessionSummary],
    mut priority: F,
) -> Vec<&'a SessionSummary>
where
    F: FnMut(&SessionSummary) -> (usize, bool, minicore_host_protocol::Timestamp),
{
    let n = sessions.len();
    if n <= 1 {
        return sessions.to_vec();
    }
    let index_by_ref: HashMap<(&AgentId, &SessionId), usize> = sessions
        .iter()
        .enumerate()
        .map(|(i, s)| ((&s.agent_id, &s.id), i))
        .collect();

    let mut parent_of: Vec<Option<usize>> = vec![None; n];
    for (i, s) in sessions.iter().enumerate() {
        let Some(parent_ref) = &s.tree_parent else {
            continue;
        };
        let Some(&p) = index_by_ref.get(&(&parent_ref.agent_id, &parent_ref.session_id)) else {
            continue;
        };
        if p == i {
            continue;
        }
        parent_of[i] = Some(p);
    }

    // Break any defensive cycle by detaching the back-edge into a root.
    let mut state = vec![0u8; n]; // 0 = unvisited, 1 = visiting, 2 = done
    for start in 0..n {
        if state[start] != 0 {
            continue;
        }
        let mut cur = start;
        let mut chain = Vec::new();
        while state[cur] == 0 {
            state[cur] = 1;
            chain.push(cur);
            if let Some(p) = parent_of[cur] {
                if state[p] == 1 {
                    parent_of[cur] = None;
                    break;
                }
                cur = p;
            } else {
                break;
            }
        }
        for node in chain {
            state[node] = 2;
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots = Vec::new();
    for (i, parent) in parent_of.iter().enumerate() {
        match parent {
            Some(p) => children[*p].push(i),
            None => roots.push(i),
        }
    }

    type Rank = (usize, bool, minicore_host_protocol::Timestamp);
    let node_rank: Vec<Rank> = sessions.iter().map(|s| priority(s)).collect();
    let mut subtree_rank: Vec<Option<Rank>> = vec![None; n];

    fn better(a: Rank, b: Rank) -> bool {
        // Smaller live_rank wins; then same_workspace=true wins; then newer timestamp wins.
        (a.0, std::cmp::Reverse((a.1, a.2))) < (b.0, std::cmp::Reverse((b.1, b.2)))
    }

    fn compute_rank(
        i: usize,
        node_rank: &[Rank],
        children: &[Vec<usize>],
        memo: &mut [Option<Rank>],
    ) -> Rank {
        if let Some(rank) = memo[i] {
            return rank;
        }
        let mut best = node_rank[i];
        for &c in &children[i] {
            let child_rank = compute_rank(c, node_rank, children, memo);
            if better(child_rank, best) {
                best = child_rank;
            }
        }
        memo[i] = Some(best);
        best
    }
    for i in 0..n {
        compute_rank(i, &node_rank, &children, &mut subtree_rank);
    }

    let cmp = |&a: &usize, &b: &usize| {
        let ra = subtree_rank[a].unwrap();
        let rb = subtree_rank[b].unwrap();
        (ra.0, std::cmp::Reverse((ra.1, ra.2)))
            .cmp(&(rb.0, std::cmp::Reverse((rb.1, rb.2))))
            .then_with(|| {
                sessions[b]
                    .last_activity_at
                    .cmp(&sessions[a].last_activity_at)
            })
            .then_with(|| sessions[a].agent_id.cmp(&sessions[b].agent_id))
            .then_with(|| sessions[a].id.cmp(&sessions[b].id))
    };
    roots.sort_by(cmp);
    for list in &mut children {
        list.sort_by(cmp);
    }

    let mut out = Vec::with_capacity(n);
    fn emit<'a>(
        i: usize,
        sessions: &[&'a SessionSummary],
        children: &[Vec<usize>],
        out: &mut Vec<&'a SessionSummary>,
    ) {
        out.push(sessions[i]);
        for &c in &children[i] {
            emit(c, sessions, children, out);
        }
    }
    for r in roots {
        emit(r, sessions, &children, &mut out);
    }
    out
}

impl App {
    /// Native Agent catalogs are the sole owner of Session summaries.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionSummary> {
        self.catalog.sessions()
    }

    pub fn session_summary(&self, target: &SessionRef) -> Option<&SessionSummary> {
        self.catalog.session_summary(target)
    }

    /// Whether a top-level Session is currently running or actively awaiting
    /// user attention (`running`, `waiting_input`, `paused`, `compacting`, `blocked`).
    pub(crate) fn session_is_running(&self, info: &SessionSummary) -> bool {
        let target = session_target(info);
        if let Some(live) = self.resident.find(&target) {
            return live.status().is_active();
        }
        info.status.is_active()
    }

    pub(crate) fn picker_session_rows(&self, rows: &[SessionRef]) -> Vec<&SessionSummary> {
        let catalog: HashMap<_, _> = self
            .sessions()
            .map(|info| ((&info.agent_id, &info.id), info))
            .collect();
        rows.iter()
            .filter_map(|target| {
                catalog
                    .get(&(&target.agent_id, &target.session_id))
                    .copied()
            })
            .collect()
    }

    pub(crate) fn picker_sessions_scoped(
        &self,
        rows: &[SessionRef],
        scope: SessionScope,
        filter: &str,
    ) -> Vec<&SessionSummary> {
        self.filter_picker_sessions(&self.picker_session_rows(rows), scope, filter)
    }

    pub(crate) fn filter_picker_sessions<'a>(
        &self,
        rows: &[&'a SessionSummary],
        scope: SessionScope,
        filter: &str,
    ) -> Vec<&'a SessionSummary> {
        let workspace = self.nav.workspace.to_string_lossy();
        matching_sessions(
            rows.iter().copied().filter(|info| match scope {
                SessionScope::All => true,
                SessionScope::Running => self.session_is_running(info),
                SessionScope::Workspace => info
                    .workspace
                    .as_ref()
                    .is_some_and(|value| value.path == workspace),
            }),
            filter,
        )
    }

    pub(crate) fn sessions_scope_counts(&self, rows: &[SessionRef]) -> SessionScopeCounts {
        self.count_picker_sessions(&self.picker_session_rows(rows))
    }

    /// Count and filter one resolved catalog, rather than rebuilding the lookup
    /// separately for the scope tabs and rows on every frame.
    pub(crate) fn count_picker_sessions(&self, rows: &[&SessionSummary]) -> SessionScopeCounts {
        let workspace = self.nav.workspace.to_string_lossy();
        let mut running = 0usize;
        let mut same_workspace = 0usize;
        let mut other_ws = false;
        for info in rows {
            if self.session_is_running(info) {
                running += 1;
            }
            if info
                .workspace
                .as_ref()
                .is_some_and(|value| value.path == workspace)
            {
                same_workspace += 1;
            } else if info.workspace.is_some() {
                other_ws = true;
            }
        }
        SessionScopeCounts {
            total: rows.len(),
            running,
            same_workspace,
            has_multi_workspace: other_ws && same_workspace > 0,
        }
    }

    /// The row the open `/sessions` sidebar currently has selected.
    pub(crate) fn selected_session(&self) -> Option<&SessionSummary> {
        let sb = self.sessions_sidebar()?;
        let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter);
        let index =
            self.session_sidebar_index(&shown, sb.list.selected, sb.selected_target.as_ref())?;
        shown.get(index).copied()
    }

    /// Copies the foreground session's id.
    pub(in crate::app) fn copy_session_id(&mut self) {
        if let Some(session) = self.resident.current() {
            let id = session.info.id.to_string();
            self.copy_with_label(id, "Session ID copied");
        }
    }

    /// Ctrl+N in the sessions sidebar: edits the selected session's title.
    pub(in crate::app) fn start_rename(&mut self) {
        let Some(info) = self.selected_session() else {
            return;
        };
        let title = info.title.clone().unwrap_or_default();
        let target = session_target(info);
        if let Some(sb) = self.sessions_sidebar_mut() {
            sb.focus = crate::app::TaskFocus::List;
            sb.detail_open = false;
            sb.list.free_scroll = false;
            sb.renaming = Some((target, title));
        }
    }

    /// Keys while a title is being typed in the sessions sidebar.
    pub(in crate::app) fn on_rename_key(&mut self, key: KeyEvent) -> Option<Action> {
        if key.code == KeyCode::Enter {
            let (target, title) = self.sessions_sidebar_mut()?.renaming.take()?;
            return (session_target(self.selected_session()?) == target)
                .then_some(Action::RenameSession { target, title });
        }
        let sb = self.sessions_sidebar_mut()?;
        let (_, title) = sb.renaming.as_mut()?;
        match key.code {
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                title.clear();
            }
            KeyCode::Backspace => {
                title.pop();
            }
            KeyCode::Char(character) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                title.push(character);
            }
            KeyCode::Esc => {
                sb.renaming = None;
            }
            _ => {}
        }
        None
    }

    /// The known sessions ordered as intact parent→child trees: the live
    /// session's tree first (on screen, then most recently left), then trees in
    /// the current workspace, then newest subtree activity first.
    pub(crate) fn session_rows(&self) -> Vec<SessionRef> {
        let workspace = self.nav.workspace.to_string_lossy();
        let live = |info: &SessionSummary| match self.resident.current() {
            Some(session)
                if session.info.id == info.id && session.info.agent_id == info.agent_id =>
            {
                0
            }
            _ => self
                .resident
                .others()
                .position(|session| {
                    session.info.id == info.id && session.info.agent_id == info.agent_id
                })
                .map_or(usize::MAX, |at| at + 1),
        };
        let sessions = self
            .sessions()
            .filter(|info| info.delegated_by.is_none())
            .collect::<Vec<_>>();
        order_session_tree_by(&sessions, |info| {
            let same_ws = info
                .workspace
                .as_ref()
                .is_some_and(|value| value.path == workspace);
            (live(info), same_ws, info.last_activity_at)
        })
        .into_iter()
        .map(session_target)
        .collect()
    }
}
