//! Session open, mutation, lifecycle control, interruption, compaction, and history paging.

use minicore_host::SessionClient;
use minicore_host_protocol::*;

use super::{Action, Target};
use crate::app::workspace::WorkspaceChange;
use crate::app::{App, Msg, NoticeLevel, Overlay, Session, SessionOp, Sidebar, overlay, tasks};

async fn read_config_revision(session: &SessionClient) -> Result<ConfigRevision, String> {
    session
        .info(tasks::options())
        .await
        .map(|info| info.config_revision)
        .map_err(|e| crate::fault::call_error_details(&e))
}

impl App {
    pub(in crate::app) fn request_session_open(&mut self, target: SessionRef) {
        self.nav.open_generation += 1;
        let generation = self.nav.open_generation;
        self.nav.opening_target = Some((generation, target.clone()));
        self.nav.loading_session = true;
        let launch = std::mem::take(&mut self.catalog.launch);
        let model_info = launch.model.as_ref().and_then(|target_model| {
            self.catalog
                .models
                .iter()
                .find(|desc| &desc.model == target_model)
                .cloned()
        });
        self.spawn_open(generation, target, launch, model_info);
    }

    pub(in crate::app) fn mutate(
        &self,
        epoch: u64,
        label: &str,
        work: impl Future<Output = Result<(), String>> + Send + 'static,
    ) {
        let label = label.to_owned();
        let binding_revision = self
            .resident
            .get(epoch)
            .expect("resident mutation")
            .binding_revision();
        self.spawn_for(epoch, async move {
            SessionOp::Mutation {
                binding_revision,
                label,
                result: work.await,
            }
        });
    }

    pub(super) fn session_control(&mut self, kind: &'static str) {
        if !self.require_control() {
            return;
        }
        let Some(epoch) = self.resident.current().map(|session| session.epoch) else {
            self.notice(NoticeLevel::Usage, format!("No active session to {kind}"));
            return;
        };
        self.session_control_for(epoch, kind);
    }

    pub(in crate::app) fn session_control_for(&mut self, epoch: u64, kind: &'static str) {
        if !self.require_control() {
            return;
        }
        let Some((client, binding)) = self
            .resident
            .get(epoch)
            .map(|s| (s.client.clone(), s.binding()))
        else {
            self.notice(NoticeLevel::Usage, format!("No active session to {kind}"));
            return;
        };
        self.mutate(epoch, kind, async move {
            let operation_id = tasks::operation_id()?;
            match kind {
                "pause" => client.pause(binding, operation_id, tasks::options()).await,
                "resume" => client.resume(binding, operation_id, tasks::options()).await,
                "load" => client.load(binding, operation_id, tasks::options()).await,
                "unload" => client.unload(binding, operation_id, tasks::options()).await,
                _ => unreachable!("terminal control action"),
            }
            .map(drop)
            .map_err(|e| crate::fault::call_error_details(&e))
        });
    }

    pub(super) fn close_session(&mut self, target: Target) {
        if !self.require_target(&target) {
            return;
        }
        let Some(session) = self.resident.current().filter(|s| s.target() == target) else {
            self.notice(NoticeLevel::Error, "Session changed · close cancelled");
            return;
        };
        let epoch = session.epoch;
        let binding = target.binding();
        let client = session.client.clone();
        self.mutate(epoch, "close", async move {
            client
                .close(binding, tasks::operation_id()?, tasks::options())
                .await
                .map(drop)
                .map_err(|e| crate::fault::call_error_details(&e))
        });
    }

    pub(super) fn confirm_close_session(&mut self) {
        if let Some(session) = self.resident.current() {
            if session.state.data.lifecycle != SessionLifecycle::Open {
                self.notice(NoticeLevel::Info, "Session is already closed");
                return;
            }
            let label = match &session.info.title {
                Some(title) => format!("{title} · {}", session.info.id),
                None => session.info.id.to_string(),
            };
            let parent = std::mem::replace(&mut self.overlay, Overlay::None);
            let return_to = (!parent.is_none()).then(|| Box::new(parent));
            self.overlay = Overlay::Confirm {
                title: "Close Session".into(),
                lines: vec![
                    label,
                    "A closed session cannot run again; its history stays readable.".into(),
                    "/new starts a new session.".into(),
                ],
                action: Action::CloseSession(session.target()),
                return_to,
            };
        }
    }

    pub(in crate::app) fn interrupt_session(&mut self, epoch: u64) {
        if !self.require_control() {
            return;
        }
        let Some(session) = self.resident.get_mut(epoch) else {
            return;
        };
        let Some(turn_id) = session
            .state
            .data
            .active_turn_id
            .clone()
            .or_else(|| session.live.as_ref().map(|live| live.turn_id.clone()))
        else {
            return;
        };
        if let Some(live) = &mut session.live {
            if live.interrupting || live.state.state == TurnState::Cancelling {
                return;
            }
            live.interrupting = true;
        }
        let epoch = session.epoch;
        let binding = session.binding();
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            let result = async {
                client
                    .cancel_turn(
                        binding,
                        tasks::operation_id()?,
                        turn_id.clone(),
                        true,
                        tasks::options(),
                    )
                    .await
                    .map(drop)
                    .map_err(|e| crate::fault::call_error_details(&e))
            }
            .await;
            SessionOp::Cancelled { turn_id, result }
        });
    }

    fn interrupt_target_session(&self) -> Option<&Session> {
        match &self.overlay {
            Overlay::Inbox {
                target_scope: Some((target, _, revision)),
                ..
            } => self
                .resident
                .find_exact(target)
                .filter(|s| Some(s.binding_revision()) == *revision),
            Overlay::Confirm {
                action: Action::DeleteSession(target),
                ..
            } => self.resident.find_exact(&target.session),
            _ => match &self.sidebar {
                Some(Sidebar::Sessions(_)) => self
                    .selected_session()
                    .and_then(|info| self.resident.find(&overlay::session_target(info))),
                Some(Sidebar::Tasks(_)) => self
                    .tasks_selected_live_target()
                    .and_then(|target| self.resident.find(&target)),
                None => self.resident.current(),
            },
        }
    }

    pub fn interrupt_active(&mut self) {
        let Some(session) = self.interrupt_target_session() else {
            return;
        };
        let epoch = session.epoch;
        if session.is_busy()
            && !session
                .live
                .as_ref()
                .is_some_and(|live| live.interrupting || live.state.state == TurnState::Cancelling)
        {
            self.interrupt_session(epoch);
            return;
        }
        let Some(minicore_host_core::CompactionSource::Manual {
            operation_id: target_operation_id,
        }) = session
            .state
            .data
            .owned_work
            .compaction
            .as_ref()
            .filter(|_| session.compacting())
            .map(|activity| activity.source.clone())
        else {
            return;
        };
        let binding = session.binding();
        let client = session.client.clone();
        if !self.require_control() {
            return;
        }
        self.mutate(epoch, "cancel compaction", async move {
            client
                .cancel_compact(
                    binding,
                    tasks::operation_id()?,
                    target_operation_id,
                    tasks::options(),
                )
                .await
                .map(drop)
                .map_err(|e| crate::fault::call_error_details(&e))
        });
    }

    pub(in crate::app) fn compact(&mut self) {
        let Some(epoch) = self.resident.current().map(|session| session.epoch) else {
            return;
        };
        self.compact_for(epoch);
    }

    pub(in crate::app) fn compact_for(&mut self, epoch: u64) {
        if !self.require_control() {
            return;
        }
        let Some(session) = self.resident.get(epoch) else {
            return;
        };
        if session.is_busy() {
            // Host rejects it as SESSION_BUSY; say what to do instead.
            self.notice(
                NoticeLevel::Usage,
                "A turn is running; /compact after it finishes, or stop it first",
            );
            return;
        }
        let binding = session.binding();
        let client = session.client.clone();
        self.mutate(epoch, "compact", async move {
            client
                .compact(binding, tasks::operation_id()?, tasks::options())
                .await
                .map(drop)
                .map_err(|e| crate::fault::call_error_details(&e))
        });
    }

    pub(in crate::app) fn rename_target(&mut self, target: Target, title: String) {
        if !self.require_target(&target) {
            return;
        }
        let binding = target.binding();
        let target = target.session;
        let client = self.host.client.clone();
        self.spawn_msg(async move {
            let session = client.session(&target.session_id);
            let result = async {
                let revision = read_config_revision(&session).await?;
                tasks::update(
                    &session,
                    binding,
                    revision,
                    SessionUpdateChanges {
                        title: if title.trim().is_empty() {
                            NullablePatch::Clear
                        } else {
                            NullablePatch::Set(title)
                        },
                        ..Default::default()
                    },
                )
                .await
            }
            .await;
            Msg::SessionRenamed(target, result)
        });
    }

    pub(in crate::app) fn update_workspace_target(&self, target: Target, change: WorkspaceChange) {
        let binding = target.binding();
        let target = target.session;
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let requests = self.nav.workspace_requests.clone();
        self.host.tasks.spawn(async move {
            let result = {
                let _write = requests.write.lock().await;
                if !requests.is_current(change.request) {
                    return;
                }
                let session = client.session(&target.session_id);
                let workspace = change.path.as_ref().map_or(NullablePatch::Clear, |path| {
                    NullablePatch::Set(WorkspaceRef {
                        path: path.to_string_lossy().into_owned(),
                    })
                });
                let changes = SessionUpdateChanges {
                    config: SessionConfigPatch {
                        workspace,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let prepared = async {
                    let state = session
                        .state(tasks::options())
                        .await
                        .map_err(|e| crate::fault::call_error_details(&e))?;
                    let busy =
                        state.data.active_turn_id.is_some() || state.data.owned_work.preparing;
                    let revision = read_config_revision(&session).await?;
                    Ok((revision, busy))
                }
                .await;
                // A newer request can supersede this one during either Host read.
                if !requests.is_current(change.request) {
                    return;
                }
                match prepared {
                    Ok((revision, busy)) => tasks::update(&session, binding, revision, changes)
                        .await
                        .map(|()| busy),
                    Err(error) => Err(error),
                }
            };
            let _ = tx
                .send(Msg::SessionWorkspaceUpdated {
                    target,
                    change,
                    result,
                })
                .await;
        });
    }

    pub(in crate::app) fn update_session(&mut self, config: SessionConfigPatch) {
        let Some(epoch) = self.resident.current().map(|session| session.epoch) else {
            return;
        };
        self.update_session_for(epoch, config);
    }

    pub(in crate::app) fn update_session_for(&mut self, epoch: u64, config: SessionConfigPatch) {
        if !self.require_control() {
            return;
        }
        let Some(session) = self.resident.get(epoch) else {
            return;
        };
        let binding = session.binding();
        let client = session.client.clone();
        let revision = session.info.config_revision;
        self.mutate(epoch, "update Session", async move {
            tasks::update(
                &client,
                binding,
                revision,
                SessionUpdateChanges {
                    reset_remote: false,
                    title: NullablePatch::Unchanged,
                    config,
                },
            )
            .await
        });
    }

    pub fn load_older(&mut self) {
        if let Some(epoch) = self.resident.current().map(|session| session.epoch) {
            self.load_older_for(epoch);
        }
    }

    pub(in crate::app) fn load_older_for(&mut self, epoch: u64) {
        let Some(session) = self.resident.get_mut(epoch) else {
            return;
        };
        if session.loading_older || session.history.is_none() {
            return;
        }
        if session.is_reclaimed_memory() {
            if session
                .history
                .as_mut()
                .is_some_and(|window| window.next_cursor.take().is_some())
            {
                session.transcript.bump_first();
            }
            session.jump_to_top = false;
            return;
        }
        let Some(mut window) = session
            .history
            .as_ref()
            .filter(|window| window.next_cursor.is_some())
            .cloned()
        else {
            session.jump_to_top = false;
            return;
        };
        window.items.clear();
        session.loading_older = true;
        session.transcript.bump_first();
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            let result = window.older(&client, 60).await;
            SessionOp::Older { window, result }
        });
    }
}
