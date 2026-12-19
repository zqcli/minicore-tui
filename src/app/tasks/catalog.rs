//! Host-level catalog fetches, agent/session creation, and Host observation.

use std::sync::Arc;

use minicore_host::HostClient;
use minicore_host_core::*;
use minicore_host_protocol::*;
use tokio::sync::Mutex;

use super::{Tx, operation_id, options};
use crate::app::msg::Configuration;
use crate::app::state::ExtensionsState;
use crate::app::{App, Msg, NetworkSelected, Ready};

pub async fn catalogs(
    client: &HostClient,
    selected: Option<AgentId>,
    include_config: bool,
) -> Result<Ready, String> {
    let config = if include_config {
        Some(Box::new(read_config(client).await?))
    } else {
        None
    };
    let agents = client
        .list_agents(AgentListRequest::default(), options())
        .await
        .map(|page| page.items)
        .map_err(|e| crate::fault::call_error_details(&e))?;
    let selected_agent = selected.or_else(|| (agents.len() == 1).then(|| agents[0].id.clone()));
    Ok(Ready {
        config,
        agents,
        selected_agent,
    })
}

async fn read_config(client: &HostClient) -> Result<Configuration, String> {
    let description = client
        .config(options())
        .await
        .map_err(|error| crate::fault::call_error_details(&error))?;
    let extensions = match client.host_extensions(options()).await {
        Ok(snapshot) if snapshot.host_incarnation != client.initial_info().host_incarnation => {
            Err("Host incarnation changed during configuration read".into())
        }
        Ok(snapshot) if snapshot.config_revision != description.config_revision => Err(format!(
            "Expected configuration revision {}, received {}",
            description.config_revision, snapshot.config_revision
        )),
        Ok(snapshot) => Ok(snapshot),
        Err(error) => Err(crate::fault::call_error_details(&error)),
    };
    Ok(Configuration {
        description,
        extensions,
    })
}

pub async fn select_network(
    client: HostClient,
    tx: Tx,
    configuration_reads: Arc<Mutex<()>>,
    request: NetworkSelectRequest,
) {
    let _read_slot = configuration_reads.lock().await;
    let msg = match client.select_network(request, options()).await {
        Ok(result) => Ok(Box::new(NetworkSelected {
            result,
            config: read_config(&client).await,
        })),
        Err(error) => Err(crate::fault::call_error_details(&error)),
    };
    let _ = tx.send(Msg::NetworkSelected(msg)).await;
}

pub async fn bootstrap(client: HostClient, tx: Tx, selected: Option<AgentId>) {
    let result = async {
        let ready = catalogs(&client, selected.clone(), true).await?;
        if let Some(id) = selected.as_ref()
            && !ready.agents.iter().any(|agent| agent.id == *id)
        {
            return Err(format!("Agent {id} does not exist in this Host"));
        }
        Ok(ready)
    }
    .await;
    let _ = tx.send(Msg::Ready(result)).await;
}

pub async fn create_agent(
    client: &HostClient,
    name: String,
    config: AgentConfig,
    overrides: SessionOverrides,
) -> Result<SessionRef, String> {
    let receipt = client
        .create_agent(
            AgentCreate {
                operation_id: operation_id()?,
                name,
                mode: StorageMode::Persistent,
                config,
                initial_message: None,
            },
            options(),
        )
        .await
        .map_err(|e| crate::fault::call_error_details(&e))?;
    if let CreateStep::Failed { error } = &receipt.result.steps.agent {
        return Err(crate::fault::details(error));
    }
    let id = receipt
        .agent_id
        .ok_or_else(|| "Agent creation did not publish an Agent".to_owned())?;
    if let CreateStep::Failed { error } = &receipt.result.steps.session {
        return Err(format!(
            "Agent {id} created, but Session creation failed: {}",
            crate::fault::details(error)
        ));
    }
    let session_id = receipt
        .session_id
        .ok_or_else(|| format!("Agent {id} created without an initial Session"))?;
    apply_initial_settings(client, &id, &session_id, overrides).await?;
    Ok(SessionRef {
        agent_id: id,
        session_id,
    })
}

// Host creates both memory and persistent Sessions at revision zero. Neither
// creation receipt contains a revision; a subsequent info read can already be rebound.
const INITIAL_BINDING_REVISION: BindingRevision = 0;

pub(in crate::app) async fn apply_initial_settings(
    client: &HostClient,
    id: &AgentId,
    session_id: &SessionId,
    overrides: SessionOverrides,
) -> Result<(), String> {
    if !overrides.0.is_empty() {
        let session = client.session(session_id.clone());
        let info = session
            .info(options())
            .await
            .map_err(|e| crate::fault::call_error_details(&e))?;
        let binding = BindingExpectation::Revision {
            binding_revision: INITIAL_BINDING_REVISION,
        };
        let changes = SessionUpdateChanges {
            config: overrides.0,
            ..Default::default()
        };
        super::update(&session, binding, info.config_revision, changes).await.map_err(|error| {
            format!("Agent {id} and Session {session_id} created; applying launch settings failed: {error}")
        })?;
    }
    Ok(())
}

pub async fn create_session(
    client: &HostClient,
    agent_id: AgentId,
    overrides: SessionOverrides,
) -> Result<crate::app::resident::Target, String> {
    let receipt = client
        .create_session(
            SessionCreate {
                operation_id: operation_id()?,
                target: AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id: agent_id.clone(),
                },
                mode: None,
                overrides: Some(overrides),
                initial_message: None,
            },
            options(),
        )
        .await
        .map_err(|e| crate::fault::call_error_details(&e))?;
    if let CreateStep::Failed { error } = &receipt.result.steps.session {
        return Err(crate::fault::details(error));
    }
    let session_id = receipt
        .session_id
        .ok_or_else(|| "Session creation did not publish a Session".to_owned())?;
    Ok(crate::app::resident::Target {
        session: SessionRef {
            agent_id,
            session_id,
        },
        binding_revision: INITIAL_BINDING_REVISION,
        host_id: receipt.host_id,
        incarnation: receipt.host_incarnation,
        epoch: None,
    })
}

impl App {
    pub(in crate::app) fn refresh_catalogs(&mut self) {
        if self.catalog.loading {
            self.catalog.due = true;
            return;
        }
        self.catalog.loading = true;
        let include_config = std::mem::take(&mut self.catalog.config_due);
        let client = self.host.client.clone();
        let selected = self.catalog.selected_agent.clone();
        let configuration_reads = Arc::clone(&self.catalog.configuration_reads);
        let tx = self.host.tx.clone();
        self.host.tasks.spawn(async move {
            let _read_slot = if include_config {
                Some(configuration_reads.lock().await)
            } else {
                None
            };
            let result = catalogs(&client, selected, include_config).await;
            let _ = tx.send(Msg::Catalogs(result)).await;
        });
    }
    pub(in crate::app) fn refresh_configuration_catalogs(&mut self) {
        self.catalog.extensions = ExtensionsState::Loading;
        self.reconcile_panels_with_host();
        self.catalog.config_due = true;
        self.refresh_catalogs();
    }
    pub(in crate::app) fn start_host_observation(&self) {
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        self.host.tasks.spawn(async move {
            let mut established = false;
            loop {
                let result = client
                    .subscribe(
                        SubscribeRequest {
                            scope: SubscriptionScope::Host {
                                host_id: client.initial_info().host_id.clone(),
                            },
                            categories: [
                                EventCategory::State,
                                EventCategory::Output,
                                EventCategory::Completion,
                                EventCategory::Message,
                                EventCategory::Interaction,
                            ]
                            .into(),
                        },
                        options(),
                    )
                    .await;
                let mut subscription = match result {
                    Ok(value) => value,
                    Err(error) => {
                        let message = if established {
                            crate::host::diagnostics::observation_error(
                                "host",
                                false,
                                None,
                                Some(&error),
                            );
                            Msg::HostObservationError(crate::fault::call_error_details(&error))
                        } else {
                            crate::host::diagnostics::fatal_call_error(
                                "host_observation_start",
                                &error,
                            );
                            Msg::Failed(crate::fault::call_error_details(&error))
                        };
                        let _ = tx.send(message).await;
                        return;
                    }
                };
                if tx
                    .send(Msg::HostBaseline(subscription.result().clone()))
                    .await
                    .is_err()
                {
                    return;
                }
                established = true;
                loop {
                    match subscription.recv().await {
                        Ok(Some(ObservationNotification::Event(push))) => {
                            if tx
                                .send(Msg::HostObserved(Box::new(push.event)))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                        Ok(Some(ObservationNotification::ResyncRequired(required))) => {
                            crate::host::diagnostics::observation_error(
                                "host",
                                true,
                                Some(&required.fault),
                                None,
                            );
                            let _ = tx
                                .send(Msg::HostObservationError(crate::fault::details(
                                    &required.fault,
                                )))
                                .await;
                            break;
                        }
                        Ok(None) => {
                            crate::host::diagnostics::observation_error("host", false, None, None);
                            let _ = tx
                                .send(Msg::HostObservationError("Host observation ended".into()))
                                .await;
                            return;
                        }
                        Err(error) => {
                            crate::host::diagnostics::observation_error(
                                "host",
                                false,
                                None,
                                Some(&error),
                            );
                            let _ = tx
                                .send(Msg::HostObservationError(crate::fault::call_error_details(
                                    &error,
                                )))
                                .await;
                            return;
                        }
                    }
                }
            }
        });
    }
}

#[derive(Clone, Copy)]
pub enum AgentWait {
    Lifecycle,
    Deletion,
}

/// Agent progress has no Session observation event. Follow an accepted operation
/// until its native owner settles; dropping App aborts this task with the others.
pub async fn observe_agent(client: &HostClient, tx: &Tx, target: AgentRef, wait: AgentWait) -> Msg {
    if tx.send(Msg::RefreshCatalogs(Ok(()))).await.is_err() {
        return Msg::RefreshCatalogs(Err("Terminal closed during Agent observation".into()));
    }
    Msg::RefreshCatalogs(
        wait_agent(client, &target, wait)
            .await
            .map_err(|error| format!("Agent {}: {error}", target.agent_id)),
    )
}

async fn wait_agent(client: &HostClient, target: &AgentRef, wait: AgentWait) -> Result<(), String> {
    loop {
        let info = match client.agent(target.clone(), options()).await {
            Ok(agent) => agent.info,
            Err(CallError::Business(fault))
                if matches!(wait, AgentWait::Deletion)
                    && fault.kind() == Some(FaultKind::HostAgentNotFound) =>
            {
                return Ok(());
            }
            Err(error) => return Err(crate::fault::call_error_details(&error)),
        };
        let pending = match wait {
            AgentWait::Lifecycle => matches!(
                info.lifecycle,
                AgentLifecycle::Creating | AgentLifecycle::Stopping
            ),
            AgentWait::Deletion => {
                if let Some(deletion) = info.deletion {
                    if let DataDeletion::Failed { error } = deletion.data {
                        return Err(format!(
                            "deletion failed:\n{}",
                            crate::fault::details(&error)
                        ));
                    }
                    for session in deletion.sessions {
                        if let DataDeletion::Failed { error } = session.result.data {
                            return Err(format!(
                                "Session {} deletion failed:\n{}",
                                session.session_id,
                                crate::fault::details(&error)
                            ));
                        }
                    }
                }
                true
            }
        };
        if !pending {
            return Ok(());
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}
