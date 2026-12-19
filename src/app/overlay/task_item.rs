//! Generalized async task view item projected from native Host state.

use minicore_host_protocol::{SessionRef, Timestamp};

use super::short_session_id;
use crate::app::App;
use crate::app::filter_list::fuzzy_match;

/// Generalized async task view item projected from native Host state. Today
/// populated by delegated Agent sessions; future async commands/tools join the
/// same list without changing the inspector UI.
pub enum AsyncTaskItem<'a> {
    Agent(&'a crate::transcript::agent_card::AgentCard),
}

impl<'a> AsyncTaskItem<'a> {
    fn card(&self) -> &'a crate::transcript::agent_card::AgentCard {
        let Self::Agent(card) = self;
        card
    }

    pub fn kind_label(&self) -> &'static str {
        "agent"
    }

    pub fn session_id(&self) -> &'a str {
        self.card().key.child.session_id.as_str()
    }

    pub fn short_id(&self) -> &str {
        short_session_id(self.session_id())
    }

    pub fn task_name(&self) -> Option<&str> {
        self.card()
            .association
            .name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
    }

    pub fn parent_session(&self) -> Option<&SessionRef> {
        Some(&self.card().association.parent)
    }

    pub fn dispatched_by(&self, root: &SessionRef, tasks: &[Self]) -> Option<String> {
        let parent = self.parent_session()?;
        if root == parent {
            return Some("from main".to_owned());
        }
        let short = short_session_id(parent.session_id.as_str());
        if let Some(name) = tasks
            .iter()
            .find(|item| item.session_id() == parent.session_id.as_str())
            .and_then(Self::task_name)
        {
            Some(format!("from {name} ({short})"))
        } else {
            Some(format!("from #{short}"))
        }
    }

    pub fn title(&self) -> String {
        crate::ui::agent_cards::task(self.card())
    }

    /// Authoritative unified lifecycle status for this async task item (`None` = released/unloaded).
    pub fn effective_status(&self, app: &App) -> Option<minicore_host_protocol::SessionStatus> {
        let card = self.card();
        (!card.history_unavailable)
            .then(|| {
                agent_session_status(
                    app,
                    &card.key.child,
                    card.state.as_ref().map(|state| state.data.status),
                )
                .or_else(|| card.live_status())
            })
            .flatten()
    }

    /// Only the child's own Host activity can date a task.
    pub(crate) fn last_activity_at(&self, app: &App) -> Option<Timestamp> {
        let child = &self.card().key.child;
        app.session_summary(child)
            .map(|summary| summary.last_activity_at)
            .max(app.resident.find(child).map(|s| s.info.last_activity_at))
    }

    /// Orthogonal outcome of the most recently settled Turn, if any.
    pub fn effective_last_outcome(&self, app: &App) -> Option<minicore_host_protocol::TurnOutcome> {
        let card = self.card();
        app.resident
            .find(&card.key.child)
            .and_then(|s| s.last_outcome())
            .or_else(|| card.state.as_ref().and_then(|s| s.data.last_outcome))
            .or_else(|| {
                app.session_summary(&card.key.child)
                    .and_then(|s| s.last_outcome)
            })
            .or_else(|| card.outcome())
    }

    pub fn status_label(&self, app: &App) -> String {
        let card = self.card();
        let state_data = app
            .resident
            .find(&card.key.child)
            .map(|s| &s.state.data)
            .or_else(|| card.state.as_ref().map(|s| &s.data));
        crate::ui::agent_cards::status_with_state(
            card,
            state_data,
            self.effective_status(app),
            self.effective_last_outcome(app),
        )
    }

    pub fn agent_name(&self, app: &App) -> Option<String> {
        let card = self.card();
        card.agent_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                app.catalog
                    .agents
                    .iter()
                    .find(|a| a.id == card.key.child.agent_id)
                    .map(|a| a.name.clone())
                    .filter(|s| !s.trim().is_empty())
            })
    }

    pub fn agent_short_id(&self) -> Option<&str> {
        Some(short_session_id(self.card().key.child.agent_id.as_str()))
    }

    pub fn role_name(&self, app: &App) -> Option<String> {
        let card = self.card();
        app.resident
            .find(&card.key.child)
            .map(|s| s.info.config.role.name.clone())
            .filter(|r| !r.trim().is_empty())
            .or_else(|| {
                app.session_summary(&card.key.child)
                    .map(|s| s.role.clone())
                    .filter(|r| !r.trim().is_empty())
            })
            .or_else(|| {
                card.role_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|r| !r.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                app.catalog
                    .agents
                    .iter()
                    .find(|a| a.id == card.key.child.agent_id)
                    .map(|a| a.role.clone())
                    .filter(|r| !r.trim().is_empty())
            })
    }

    pub fn pending_inbox(&self, app: &App) -> (usize, usize) {
        let card = self.card();
        crate::app::inbox::session_pending_counts(app, &card.key.child, card.state.as_ref())
    }

    pub fn is_running(&self, app: &App) -> bool {
        matches!(
            self.effective_status(app),
            Some(
                minicore_host_protocol::SessionStatus::Running
                    | minicore_host_protocol::SessionStatus::Compacting
            )
        )
    }

    pub(super) fn priority(&self, app: &App) -> u8 {
        match self.effective_status(app) {
            Some(minicore_host_protocol::SessionStatus::WaitingInput) => 0,
            Some(
                minicore_host_protocol::SessionStatus::Running
                | minicore_host_protocol::SessionStatus::Compacting,
            ) => 1,
            Some(minicore_host_protocol::SessionStatus::Blocked) => 2,
            Some(minicore_host_protocol::SessionStatus::Paused) => 3,
            Some(minicore_host_protocol::SessionStatus::Idle) => {
                if self.effective_last_outcome(app)
                    == Some(minicore_host_protocol::TurnOutcome::Failed)
                {
                    4
                } else {
                    5
                }
            }
            Some(
                minicore_host_protocol::SessionStatus::Closing
                | minicore_host_protocol::SessionStatus::Closed,
            )
            | None => 6,
        }
    }

    pub fn glyph(
        &self,
        app: &App,
        styles: crate::ui::theme::Styles,
    ) -> (&'static str, ratatui::style::Style) {
        crate::ui::agent_cards::glyph_for(
            self.effective_status(app),
            self.effective_last_outcome(app),
            styles,
        )
    }

    pub fn matches_filter(&self, filter: &str, app: &App) -> bool {
        let query = filter.trim();
        if query.is_empty() {
            return true;
        }
        let agent = self.agent_name(app).unwrap_or_default();
        let role = self.role_name(app).unwrap_or_default();
        let mut status = self.status_label(app);
        match self.effective_status(app) {
            Some(minicore_host_protocol::SessionStatus::WaitingInput) => {
                status.push_str(" waiting_input needs input");
            }
            Some(minicore_host_protocol::SessionStatus::Running) => {
                status.push_str(" running");
            }
            Some(minicore_host_protocol::SessionStatus::Compacting) => {
                status.push_str(" compacting running");
            }
            Some(minicore_host_protocol::SessionStatus::Blocked) => {
                status.push_str(" blocked");
            }
            Some(minicore_host_protocol::SessionStatus::Paused) => {
                status.push_str(" paused");
            }
            Some(minicore_host_protocol::SessionStatus::Idle) => {
                status.push_str(" idle");
            }
            Some(minicore_host_protocol::SessionStatus::Closing) => {
                status.push_str(" closing closed");
            }
            Some(minicore_host_protocol::SessionStatus::Closed) => {
                status.push_str(" closed");
            }
            None => {
                status.push_str(" released closed");
            }
        }
        match self.effective_last_outcome(app) {
            Some(minicore_host_protocol::TurnOutcome::Failed) => status.push_str(" failed"),
            Some(minicore_host_protocol::TurnOutcome::Cancelled) => status.push_str(" cancelled"),
            Some(minicore_host_protocol::TurnOutcome::Completed) => {
                status.push_str(" completed done");
            }
            None => {}
        }
        let card = self.card();
        let member = card.association.name.as_deref().unwrap_or("");
        let task_text = card.task.as_str();
        let ids = format!(
            "{} {} {}",
            card.key.child.session_id, card.key.child.agent_id, card.association.parent.session_id,
        );
        let agent_id = card.key.child.agent_id.as_str();
        let combined = format!(
            "{} {} {} {} {} {}",
            self.kind_label(),
            member,
            agent,
            role,
            task_text,
            status,
        );
        let combined_lower = combined.to_lowercase();
        let ids_lower = ids.to_lowercase();
        let field_matches = |haystack: &str, needle: &str| -> bool {
            let needle = needle.trim();
            if needle.is_empty() {
                return true;
            }
            haystack.to_lowercase().contains(&needle.to_lowercase())
                || fuzzy_match(haystack, needle)
        };
        for raw_token in query.split_whitespace() {
            let lower = raw_token.to_lowercase();
            let matched = if let Some(val) = lower
                .strip_prefix("agent:")
                .or_else(|| lower.strip_prefix("a:"))
            {
                field_matches(&agent, val) || field_matches(agent_id, val)
            } else if let Some(val) = lower
                .strip_prefix("role:")
                .or_else(|| lower.strip_prefix("r:"))
            {
                field_matches(&role, val)
            } else if let Some(val) = lower
                .strip_prefix("status:")
                .or_else(|| lower.strip_prefix("s:"))
            {
                field_matches(&status, val)
            } else {
                combined_lower.contains(&lower)
                    || ids_lower.contains(&lower)
                    || fuzzy_match(&combined, raw_token)
            };
            if !matched {
                return false;
            }
        }
        true
    }

    pub fn copy_text(&self) -> String {
        crate::ui::agent_cards::copy_text(self.card())
    }

    pub fn open_target(&self) -> Option<(SessionRef, bool)> {
        let card = self.card();
        Some((card.association.child.clone(), card.history_unavailable))
    }

    pub(crate) fn live_target(&self, unavailable: Option<&SessionRef>) -> Option<&SessionRef> {
        let card = self.card();
        (!card.history_unavailable && unavailable != Some(&card.association.child))
            .then_some(&card.association.child)
    }

    pub fn origin_target(&self) -> Option<(SessionRef, minicore_host_protocol::ToolCallRef)> {
        let card = self.card();
        Some((
            card.association.parent.clone(),
            card.association.origin.clone(),
        ))
    }
}

/// Status of the same child Session, from the closest existing Host observation.
pub(in crate::app) fn agent_session_status(
    app: &App,
    target: &SessionRef,
    observed: Option<minicore_host_protocol::SessionStatus>,
) -> Option<minicore_host_protocol::SessionStatus> {
    app.resident
        .find(target)
        .map(|session| session.status())
        .or(observed)
        .or_else(|| app.session_summary(target).map(|summary| summary.status))
}
