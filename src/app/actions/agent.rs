//! Agent selection, creation, lifecycle control, deletion, and default-session actions.

use minicore_host_protocol::*;

use crate::app::{App, LaunchSettings, Msg, NoticeLevel, tasks};

impl App {
    pub(super) fn select_agent(&mut self, id: AgentId) {
        self.clear_return_stack();
        self.catalog.selected_agent = Some(id.clone());
        self.select_session(None);
        if let Some(session_id) = self
            .catalog
            .agents
            .iter()
            .find(|agent| agent.id == id)
            .and_then(|a| a.default_session_id.clone())
        {
            self.open_session(SessionRef {
                agent_id: id,
                session_id,
            });
        }
    }

    pub(super) fn create_agent(&mut self, name: String) {
        if !self.require_control() {
            return;
        }
        let client = self.host.client.clone();
        let Some(agent_id) = self.current_agent_id().cloned() else {
            self.notice(
                NoticeLevel::Error,
                "Select an Agent to copy, or add agents/*.json and run /reload first",
            );
            return;
        };
        let source = AgentRef {
            host_id: client.initial_info().host_id.clone(),
            agent_id,
        };
        let overrides = self.creation_overrides();
        self.catalog.launch = LaunchSettings::default();
        self.nav.open_generation += 1;
        self.nav.opening_target = None;
        self.nav.loading_session = false;
        let generation = self.nav.open_generation;
        self.spawn_msg(async move {
            Msg::AgentCreated(
                generation,
                async {
                    let config = client
                        .agent(source, tasks::options())
                        .await
                        .map_err(|error| crate::fault::call_error_details(&error))?
                        .info
                        .config;
                    tasks::create_agent(&client, name, config, overrides).await
                }
                .await,
            )
        });
    }

    pub(super) fn delete_session(&mut self, target: SessionRef) {
        if !self.require_control() {
            return;
        }
        let client = self.host.client.clone();
        self.spawn_msg(async move {
            let result = async {
                client
                    .session(target.clone())
                    .delete(tasks::operation_id()?, true, tasks::options())
                    .await
                    .map(drop)
                    .map_err(|e| crate::fault::call_error_details(&e))
            }
            .await
            .map_err(|error| tasks::session_error(&target, error));
            Msg::RefreshCatalogs(result)
        });
    }

    pub(super) fn control_agent(&mut self, start: bool) {
        if !self.require_control() {
            return;
        }
        let Some(agent_id) = self.current_agent_id().cloned() else {
            return;
        };
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        self.spawn_msg(async move {
            let result: Result<_, String> = async {
                let target = AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id: agent_id.clone(),
                };
                let operation_id = tasks::operation_id()?;
                if start {
                    client
                        .start_agent(
                            AgentStartRequest {
                                target: target.clone(),
                                operation_id,
                            },
                            tasks::options(),
                        )
                        .await
                        .map_err(|e| crate::fault::call_error_details(&e))?;
                } else {
                    client
                        .stop_agent(
                            AgentStopRequest {
                                target: target.clone(),
                                operation_id,
                            },
                            tasks::options(),
                        )
                        .await
                        .map_err(|e| crate::fault::call_error_details(&e))?;
                }
                Ok(target)
            }
            .await;
            match result {
                Ok(target) => {
                    tasks::observe_agent(&client, &tx, target, tasks::AgentWait::Lifecycle).await
                }
                Err(error) => Msg::RefreshCatalogs(Err(format!("Agent: {agent_id}\n\n{error}"))),
            }
        });
    }

    pub(super) fn delete_agent(&mut self, agent_id: AgentId, session_ids: Vec<SessionId>) {
        if !self.require_control() {
            return;
        }
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        self.spawn_msg(async move {
            let result: Result<_, String> = async {
                let target = AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id: agent_id.clone(),
                };
                let scope = if session_ids.is_empty() {
                    AgentDeleteScope::Empty {}
                } else {
                    AgentDeleteScope::Sessions {
                        session_ids,
                        close: true,
                    }
                };
                client
                    .delete_agent(
                        AgentDeleteRequest {
                            target: target.clone(),
                            operation_id: tasks::operation_id()?,
                            scope,
                        },
                        tasks::options(),
                    )
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e))?;
                Ok(target)
            }
            .await;
            match result {
                Ok(target) => {
                    tasks::observe_agent(&client, &tx, target, tasks::AgentWait::Deletion).await
                }
                Err(error) => Msg::RefreshCatalogs(Err(format!("Agent: {agent_id}\n\n{error}"))),
            }
        });
    }

    pub(super) fn set_default_session(&mut self) {
        if !self.require_control() {
            return;
        }
        let Some(target) = self.resident.current().map(|s| s.address()) else {
            return;
        };
        let client = self.host.client.clone();
        self.spawn_msg(async move {
            let result = async {
                let agent = AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id: target.agent_id.clone(),
                };
                client
                    .set_default_session(
                        AgentSetDefaultSessionRequest {
                            target: agent,
                            operation_id: tasks::operation_id()?,
                            session_id: Some(target.session_id.clone()),
                        },
                        tasks::options(),
                    )
                    .await
                    .map(drop)
                    .map_err(|e| crate::fault::call_error_details(&e))
            }
            .await
            .map_err(|error| tasks::session_error(&target, error));
            Msg::RefreshCatalogs(result)
        });
    }
}
