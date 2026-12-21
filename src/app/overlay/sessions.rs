//! Session summaries, ordering, scope filtering, and sidebar rename/copy helpers.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_core::SessionSummary;
use minicore_host_protocol::{SessionOrigin, SessionRef, SessionStatus, Timestamp};

use super::{SessionScope, SessionScopeCounts};
use crate::app::filter_list::fuzzy_match;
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

/// Origin is display-only: never include it in the editable title.
pub(crate) fn session_display_label(info: &SessionSummary) -> Cow<'_, str> {
    let label = session_label(info);
    match &info.origin {
        SessionOrigin::Automation { automation_id } => {
            format!("[auto:{automation_id}] {label}").into()
        }
        SessionOrigin::Agent {} if info.delegated_by.is_none() => format!("[agent] {label}").into(),
        _ => label.into(),
    }
}

/// The folder a session's workspace ends in.
fn workspace_name(info: &SessionSummary) -> Option<Cow<'_, str>> {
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
                    || info
                        .origin
                        .automation_id()
                        .is_some_and(|id| fuzzy_match(id.as_str(), filter))
                    || workspace_name(info).is_some_and(|name| fuzzy_match(&name, filter)))
        })
        .collect()
}

/// Compare the displayed age, not a more precise instant hidden behind the label.
/// The unit (seconds per step) sorts before the count: 59m, 1h, ..., 4w, 1mo.
pub(crate) fn session_age(updated_at: Timestamp, now: i64) -> (i64, i64, &'static str) {
    let seconds = (now - updated_at.unix_milliseconds().div_euclid(1000)).max(0);
    let (unit, suffix) = match seconds {
        ..=3599 => (60, "m"),
        3600..=86_399 => (3600, "h"),
        86_400..=604_799 => (86_400, "d"),
        604_800..=2_591_999 => (604_800, "w"),
        2_592_000..=31_535_999 => (2_592_000, "mo"),
        _ => (31_536_000, "y"),
    };
    (unit, seconds / unit, suffix)
}

impl App {
    /// Native Agent catalogs are the sole owner of Session summaries.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionSummary> {
        self.catalog.sessions()
    }

    pub fn session_summary(&self, target: &SessionRef) -> Option<&SessionSummary> {
        self.catalog.session_summary(target)
    }

    pub(crate) fn session_status(&self, info: &SessionSummary) -> SessionStatus {
        self.resident
            .find(&session_target(info))
            .map_or(info.status, crate::app::Session::status)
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
        self.filter_picker_sessions(
            &self.picker_session_rows(rows),
            scope,
            filter,
            Timestamp::now().unix_milliseconds(),
        )
    }

    pub(crate) fn filter_picker_sessions<'a>(
        &self,
        rows: &[&'a SessionSummary],
        scope: SessionScope,
        filter: &str,
        now_ms: i64,
    ) -> Vec<&'a SessionSummary> {
        matching_sessions(
            rows.iter().copied().filter(|info| {
                scope.includes(
                    || self.session_status(info).is_active(),
                    || Some(info.last_activity_at),
                    now_ms,
                )
            }),
            filter,
        )
    }

    pub(crate) fn count_picker_sessions(
        &self,
        rows: &[&SessionSummary],
        now_ms: i64,
    ) -> SessionScopeCounts {
        let mut counts = SessionScopeCounts::default();
        for info in rows {
            counts.add(
                self.session_status(info).is_active(),
                Some(info.last_activity_at),
                now_ms,
            );
        }
        counts
    }

    /// The row the open `/sessions` sidebar currently has selected.
    pub(crate) fn selected_session(&self) -> Option<&SessionSummary> {
        let sb = self.sessions_sidebar()?;
        let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter);
        let index = sb.selected_index(&shown)?;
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
        let Some(target) = self.capture_target(&session_target(info)) else {
            return;
        };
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
            return (session_target(self.selected_session()?) == target.session)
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

    /// Snapshot the order only on open or a scope change. Live
    /// statuses can repaint without moving the row under the user's cursor.
    pub(crate) fn session_rows(&self) -> Vec<SessionRef> {
        let now = Timestamp::now().unix_milliseconds().div_euclid(1000);
        let mut rows = self
            .sessions()
            .filter(|info| info.delegated_by.is_none())
            .map(|info| {
                let age = (self.session_status(info) != SessionStatus::Running)
                    .then(|| session_age(info.last_activity_at, now));
                (age, &info.id, &info.agent_id)
            })
            .collect::<Vec<_>>();
        rows.sort_unstable();
        rows.into_iter()
            .map(|(_, id, agent)| SessionRef {
                session_id: id.clone(),
                agent_id: agent.clone(),
            })
            .collect()
    }
}
