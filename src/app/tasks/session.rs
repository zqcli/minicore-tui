//! Per-session subscription, opening, refresh, and read tasks.

use minicore_host::{ClientSubscription, HostClient, SessionClient};
use minicore_host_core::*;
use minicore_host_protocol::*;

use super::{Opened, OutputRead, PAGE, SessionOp, io, options, session_error};
use crate::app::{App, LaunchSettings, Msg, control};
use crate::history::HistoryWindow;

pub async fn subscribe_session(
    client: &HostClient,
    target: SessionRef,
) -> Result<ClientSubscription, String> {
    native_session_subscription(client, target)
        .await
        .map_err(|error| crate::fault::call_error_details(&error))
}

pub(in crate::app) async fn native_session_subscription(
    client: &HostClient,
    target: SessionRef,
) -> Result<ClientSubscription, CallError> {
    client
        .subscribe(
            SubscribeRequest {
                scope: SubscriptionScope::Session {
                    agent_id: target.agent_id,
                    session_id: target.session_id,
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
        .await
}

pub async fn open(
    client: HostClient,
    target: SessionRef,
    launch: LaunchSettings,
) -> Result<Box<Opened>, String> {
    open_with_catalog_model(client, target, launch, None).await
}

pub async fn open_with_catalog_model(
    client: HostClient,
    target: SessionRef,
    launch: LaunchSettings,
    model_desc: Option<ModelDescription>,
) -> Result<Box<Opened>, String> {
    let session = client.session(target.clone());
    let subscription = subscribe_session(&client, target.clone()).await?;
    let state = subscription
        .result()
        .initial_states
        .iter()
        .find_map(|state| match state {
            StateEvent::Session { source, data }
                if source.agent_id == target.agent_id && source.session_id == target.session_id =>
            {
                Some(control::session_snapshot(source.clone(), data.clone()))
            }
            _ => None,
        })
        .ok_or_else(|| session_error(&target, "Session subscription has no initial state"))?;
    if (launch.model.is_some() || launch.reasoning.is_some())
        && state.data.lifecycle == SessionLifecycle::Open
    {
        let info = session
            .info(options())
            .await
            .map_err(|e| crate::fault::call_error_details(&e))?;
        let reasoning = if launch.reasoning.is_some() {
            launch.reasoning
        } else if launch
            .model
            .as_ref()
            .is_some_and(|model| model != &info.config.model)
            && let Some(desc) = model_desc.as_ref()
            && !desc.supported_reasoning.contains(&info.config.reasoning)
        {
            Some(desc.effective_default_reasoning())
        } else {
            None
        };
        io::update(
            &session,
            info.config_revision,
            SessionUpdateChanges {
                title: NullablePatch::Unchanged,
                config: SessionConfigPatch {
                    model: launch.model,
                    reasoning,
                    ..Default::default()
                },
            },
        )
        .await?;
    }
    // Subscribe first so the reducer can replay mutations that race these reads.
    let (info, history, inputs, context) = tokio::try_join!(
        async {
            session
                .info(options())
                .await
                .map_err(|e| crate::fault::call_error_details(&e))
        },
        async {
            HistoryWindow::tail(&session, PAGE)
                .await
                .map_err(|e| crate::fault::history_error_details(&e))
        },
        async {
            session
                .inputs(options())
                .await
                .map_err(|e| crate::fault::call_error_details(&e))
        },
        async {
            session
                .context(options())
                .await
                .map_err(|e| crate::fault::call_error_details(&e))
        },
    )?;
    Ok(Box::new(Opened {
        info,
        state,
        history,
        inputs,
        context,
        subscription,
    }))
}

impl App {
    pub(in crate::app) fn spawn_open_with_catalog_model(
        &self,
        generation: u64,
        target: SessionRef,
        launch: LaunchSettings,
        model_desc: Option<ModelDescription>,
    ) {
        let client = self.host.client.clone();
        self.spawn_msg(async move {
            let result = open_with_catalog_model(client, target.clone(), launch, model_desc).await;
            Msg::Opened(generation, target, result)
        });
    }
    pub(in crate::app) fn pump_subscription(
        &mut self,
        epoch: u64,
        mut subscription: ClientSubscription,
    ) {
        let session = self.session_mut(epoch);
        if let Some(task) = session.subscription_task.take() {
            task.abort();
        }
        session.subscription_generation += 1;
        let generation = session.subscription_generation;
        let baseline = subscription.result().clone();
        self.on_op(
            epoch,
            SessionOp::Baseline {
                generation,
                baseline,
            },
        );
        let tx = self.host.tx.clone();
        let task = tokio::spawn(async move {
            loop {
                let op = match subscription.recv().await {
                    Ok(Some(ObservationNotification::Event(push))) => SessionOp::Observed {
                        generation,
                        event: Box::new(push.event),
                    },
                    Ok(Some(ObservationNotification::ResyncRequired(required))) => {
                        crate::host::diagnostics::observation_error(
                            "session",
                            true,
                            Some(&required.fault),
                            None,
                        );
                        let _ = tx
                            .send(Msg::Session(
                                epoch,
                                Box::new(SessionOp::ObservationEnded {
                                    generation,
                                    error: Some(crate::fault::details(&required.fault)),
                                    resync: true,
                                }),
                            ))
                            .await;
                        return;
                    }
                    Ok(None) => SessionOp::ObservationEnded {
                        generation,
                        error: None,
                        resync: false,
                    },
                    Err(error) => {
                        crate::host::diagnostics::observation_error(
                            "session",
                            false,
                            None,
                            Some(&error),
                        );
                        SessionOp::ObservationEnded {
                            generation,
                            error: Some(crate::fault::call_error_details(&error)),
                            resync: false,
                        }
                    }
                };
                let ended = matches!(op, SessionOp::ObservationEnded { .. });
                if tx.send(Msg::Session(epoch, Box::new(op))).await.is_err() || ended {
                    return;
                }
            }
        })
        .abort_handle();
        self.session_mut(epoch).subscription_task = Some(task);
    }
    pub(in crate::app) fn resubscribe(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        if session.subscription_loading {
            return;
        }
        session.subscription_loading = true;
        let target = session.address();
        let client = self.host.client.clone();
        self.spawn_for(epoch, async move {
            SessionOp::Subscribe(subscribe_session(&client, target).await)
        });
    }
    pub(in crate::app) fn refresh_control_for(&self, epoch: u64) {
        let client = self
            .resident
            .get(epoch)
            .expect("resident state")
            .client
            .clone();
        self.spawn_for(epoch, async move {
            SessionOp::State(
                client
                    .state(options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e)),
            )
        });
    }
    pub(in crate::app) fn refresh_inputs(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        if session.inputs_loading {
            session.inputs_due = true;
            return;
        }
        session.inputs_loading = true;
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            SessionOp::Inputs(
                client
                    .inputs(options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e)),
            )
        });
    }
    pub fn refresh_context(&mut self) {
        if let Some(epoch) = self.resident.current().map(|s| s.epoch) {
            self.refresh_context_for(epoch);
        }
    }
    pub(in crate::app) fn refresh_context_for(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        if session.context_loading {
            session.context_due = true;
            return;
        }
        session.context_loading = true;
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            SessionOp::Context(
                client
                    .context(options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e)),
            )
        });
    }
    pub(in crate::app) fn refresh_session_details_for(&mut self, epoch: u64) {
        self.refresh_session_info_for(epoch);
        self.refresh_context_for(epoch);
    }
    pub(in crate::app) fn refresh_session_info_for(&mut self, epoch: u64) {
        let client = self.session_mut(epoch).client.clone();
        self.spawn_for(epoch, async move {
            SessionOp::Info(
                client
                    .info(options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e)),
            )
        });
    }
    pub(in crate::app) fn refresh_workspace_for(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        if session.info.config.workspace.is_none() {
            session.branch = None;
            session.workspace_due = false;
            return;
        }
        if session.workspace_loading {
            session.workspace_due = true;
            return;
        }
        session.workspace_due = false;
        session.workspace_loading = true;
        let client = session.client.clone();
        let revision = session.info.config_revision;
        self.spawn_for(epoch, async move {
            SessionOp::Workspace {
                revision,
                result: client
                    .workspace_status(options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e)),
            }
        });
    }
    pub(in crate::app) fn refresh_history(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        if session.history_refreshing {
            session.history_due = true;
            return;
        }
        session.history_refreshing = true;
        let client = session.client.clone();
        let upper = session.history_upper_bound;
        self.spawn_for(epoch, async move {
            SessionOp::History(io::catch_up_history(&client, upper).await)
        });
    }

    pub(in crate::app) fn reopen_history(&mut self, epoch: u64) {
        let session = self.session_mut(epoch);
        session.history_refreshing = true;
        let target = session.address();
        let client = self.host.client.clone();
        self.spawn_for(epoch, async move {
            SessionOp::HistoryReopened(open(client, target, LaunchSettings::default()).await)
        });
    }
    pub(in crate::app) fn read_turn(&mut self, epoch: u64, turn_id: TurnId) {
        let session = self.session_mut(epoch);
        if !session.turn_reads.insert(turn_id.clone()) {
            return;
        }
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            let result = client
                .turn_result(turn_id.clone(), options())
                .await
                .map_err(|e| crate::fault::call_error_details(&e));
            SessionOp::Turn(turn_id, result)
        });
    }
    pub(in crate::app) fn read_tool(&mut self, epoch: u64, tool: ToolCallRef) {
        let session = self.session_mut(epoch);
        if !session.tool_reads.insert(tool.clone()) {
            return;
        }
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            let result = client
                .toolcall(tool.clone(), options())
                .await
                .map_err(|e| crate::fault::call_error_details(&e));
            SessionOp::Tool(tool, result)
        });
    }
    pub(in crate::app) fn read_output(
        &self,
        epoch: u64,
        source: OutputSource,
        request: TextReadRequest,
    ) {
        let client = self
            .resident
            .get(epoch)
            .expect("output target")
            .client
            .clone();
        self.spawn_for(epoch, async move {
            let channel = request.channel.clone();
            let result = output(&client, &source, request).await;
            SessionOp::Output {
                source,
                channel,
                result,
            }
        });
    }
}

pub(in crate::app) async fn output(
    client: &SessionClient,
    source: &OutputSource,
    request: TextReadRequest,
) -> Result<OutputRead, String> {
    match source {
        OutputSource::Model { source } => client
            .turn_output(
                source.turn.turn_id.clone(),
                source.response_index,
                request,
                options(),
            )
            .await
            .map(OutputRead::Model),
        OutputSource::Toolcall { source } => client
            .tool_output(
                ToolCallRef {
                    turn_id: source.turn.turn_id.clone(),
                    tool_call_id: source.tool_call_id.clone(),
                },
                request,
                options(),
            )
            .await
            .map(OutputRead::Tool),
    }
    .map_err(|error| crate::fault::call_error_details(&error))
}
