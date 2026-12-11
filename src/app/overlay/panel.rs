//! Opening panels, views, delegations, and agent-deletion confirmation.

use minicore_host_protocol::AgentId;

use super::{Overlay, Panel, short_session_id};
use crate::app::diff::DiffMode;
use crate::app::filter_list::FilterList;
use crate::app::{App, NoticeLevel};

impl Panel {
    /// Whether the panel reads a session, so a draft has nothing to show in it.
    fn needs_session(&self) -> bool {
        matches!(self, Self::Context | Self::SessionInfo | Self::Diff)
    }
}

impl App {
    /// Opens a picker or view, seeding it from the current state.
    pub fn open_panel(&mut self, panel: Panel) {
        if panel == Panel::Sessions {
            self.open_sessions_sidebar();
            return;
        }
        if panel == Panel::Delegations {
            self.open_tasks_sidebar(None, None);
            return;
        }
        if panel == Panel::AgentDelete {
            if let Some(id) = self.current_agent_id().cloned() {
                self.confirm_agent_delete(id);
            } else {
                self.notice(NoticeLevel::Info, "Select an Agent first");
            }
            return;
        }
        if panel == Panel::Unconfirmed {
            self.open_unconfirmed();
            return;
        }
        if panel == Panel::Files {
            self.open_files();
            return;
        }
        if panel == Panel::Workspace {
            self.open_workspace_picker();
            return;
        }
        if self.resident.current().is_none() {
            let hint = match panel {
                _ if panel.needs_session() => Some("No session is open"),
                _ => None,
            };
            if let Some(hint) = hint {
                // The command list the panel was picked from closes too.
                self.overlay = Overlay::None;
                self.notice(NoticeLevel::Info, hint);
                return;
            }
        }
        self.overlay = match panel {
            Panel::Unconfirmed | Panel::AgentDelete | Panel::Files | Panel::Workspace => {
                unreachable!("confirmation panels open before session panels")
            }
            Panel::Delegations | Panel::Sessions => {
                unreachable!("handled by sidebar openers")
            }
            Panel::Agents => Overlay::Agents(FilterList::with_selected(
                self.catalog
                    .agents
                    .iter()
                    .position(|agent| Some(&agent.id) == self.current_agent_id())
                    .unwrap_or(0),
            )),
            Panel::Models => Overlay::Models(FilterList::with_selected(self.current_model_row())),
            Panel::Network => {
                let choices = self.network_choices();
                let active = self.effective_network();
                let selected = choices
                    .iter()
                    .position(|choice| choice.name == active)
                    .unwrap_or(0);
                Overlay::Network(FilterList::with_selected(selected))
            }
            Panel::Reasoning => {
                let current = self.reasoning();
                let levels = self.reasoning_levels();
                Overlay::Reasoning {
                    selected: levels
                        .iter()
                        .position(|level| Some(*level) == current)
                        .unwrap_or(0),
                }
            }
            Panel::Context => {
                self.refresh_context();
                Overlay::Context { scroll: 0 }
            }
            Panel::SessionInfo => {
                self.refresh_context();
                Overlay::SessionInfo { scroll: 0 }
            }
            Panel::Help => Overlay::Help(FilterList::new()),
            Panel::Error => Overlay::Error {
                text: self
                    .feedback
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "No operation error has been recorded.".into()),
                scroll: 0,
                visible_rows: 0,
            },
            Panel::Diff => Overlay::Diff(Box::new(self.open_diff(DiffMode::Workspace))),
            Panel::Find => Overlay::Find {
                query: String::new(),
                matches: Vec::new(),
                current: 0,
            },
        };
    }

    /// Opens the `Ctrl+B` Async Tasks sidebar focused on the given child Session.
    pub fn open_delegation_for(&mut self, child_session_id: &str) {
        self.open_tasks_sidebar(None, Some(child_session_id.to_owned()));
    }

    pub(in crate::app) fn confirm_agent_delete(&mut self, agent_id: AgentId) {
        let Some(agent) = self
            .catalog
            .agents
            .iter()
            .find(|agent| agent.id == agent_id)
        else {
            self.notice(NoticeLevel::Error, "Agent is no longer in the catalog");
            return;
        };
        let name = agent.name.clone();
        let sessions = agent
            .sessions
            .iter()
            .map(|session| {
                (
                    session.id.clone(),
                    session
                        .title
                        .clone()
                        .unwrap_or_else(|| short_session_id(session.id.as_str()).to_owned()),
                )
            })
            .collect();
        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
        let return_to = (!parent.is_none()).then(|| Box::new(parent));
        self.overlay = Overlay::AgentDelete {
            agent_id,
            name,
            sessions,
            selected: 0,
            return_to,
        };
    }

    /// The model picker opens on the current model.
    fn current_model_row(&self) -> usize {
        let current = self.model_id();
        self.catalog
            .models
            .iter()
            .position(|model| Some(model.model.as_str()) == current)
            .unwrap_or(0)
    }
}
