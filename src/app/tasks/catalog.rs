//! Host-level catalog fetches, agent/session creation, and Host observation.

use minicore_host::HostClient;
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{Tx, operation_id, options};
use crate::app::{App, Msg, NetworkSelected, Ready};

pub async fn catalogs(
    client: &HostClient,
    selected: Option<AgentId>,
    include_models: bool,
) -> Result<Ready, String> {
    let (models, providers, networks, host_resources) = if include_models {
        let models = client
            .models(options())
            .await
            .map_err(|e| crate::fault::call_error_details(&e))?;
        let providers = client.providers(options()).await.ok();
        let networks = client.networks(options()).await.ok();
        let host_resources = client.info(options()).await.ok().map(|info| info.resources);
        (Some(models), providers, networks, host_resources)
    } else {
        (None, None, None, None)
    };
    let agents = client
        .agents(options())
        .await
        .map_err(|e| crate::fault::call_error_details(&e))?;
    let selected_agent = selected.or_else(|| agents.first().map(|agent| agent.id.clone()));
    Ok(Ready {
        models,
        providers,
        networks,
        host_resources,
        agents,
        selected_agent,
    })
}

pub async fn select_network(client: HostClient, tx: Tx, request: NetworkSelectRequest) {
    let msg = match client.select_network(request, options()).await {
        Ok(result) => {
            let providers = client.providers(options()).await.ok();
            let networks = client.networks(options()).await.ok();
            let host_resources = client.info(options()).await.ok().map(|info| info.resources);
            Ok(Box::new(NetworkSelected {
                result,
                providers,
                networks,
                host_resources,
            }))
        }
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
                default_session: Some(SessionOptions {
                    mode: None,
                    overrides: Some(overrides),
                }),
                initial_message: None,
            },
            options(),
        )
        .await
        .map_err(|e| crate::fault::call_error_details(&e))?;
    if let CreateStep::Failed { error } = &receipt.result.steps.agent {
        return Err(crate::fault::details(error));
    }
    if let CreateStep::Failed { error } = &receipt.result.steps.session {
        return Err(format!(
            "Agent {} was created, but its default Session failed:\n{}",
            receipt.agent_id.as_ref().map_or("unknown", AgentId::as_str),
            crate::fault::details(error)
        ));
    }
    Ok(SessionRef {
        agent_id: receipt
            .agent_id
            .ok_or_else(|| "Agent creation did not publish an Agent".to_owned())?,
        session_id: receipt
            .session_id
            .ok_or_else(|| "Agent creation did not publish its default Session".to_owned())?,
    })
}

pub async fn create_session(
    client: &HostClient,
    agent_id: AgentId,
    overrides: SessionOverrides,
) -> Result<SessionRef, String> {
    let receipt = client
        .create_session(
            SessionCreate {
                operation_id: operation_id()?,
                target: AgentRef {
                    host_id: client.initial_info().host_id.clone(),
                    agent_id,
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
    Ok(SessionRef {
        agent_id: receipt.agent_id,
        session_id,
    })
}

impl App {
    pub(in crate::app) fn refresh_catalogs(&mut self) {
        if self.catalog.loading {
            self.catalog.due = true;
            return;
        }
        self.catalog.loading = true;
        let include_models = std::mem::take(&mut self.catalog.model_due);
        let client = self.host.client.clone();
        let selected = self.catalog.selected_agent.clone();
        self.spawn_msg(
            async move { Msg::Catalogs(catalogs(&client, selected, include_models).await) },
        );
    }
    pub(in crate::app) fn refresh_configuration_catalogs(&mut self) {
        self.catalog.model_due = true;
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
