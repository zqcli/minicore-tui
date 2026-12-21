//! User input submission, session creation, approval answers, and queued-input recall.

use minicore_host_core::{ApprovalDecision, InteractionRequestData};
use minicore_host_protocol::*;

use super::Answer;
use crate::app::workspace::WorkspaceLaunch;
use crate::app::{
    App, LaunchSettings, Msg, NoticeLevel, Overlay, PendingCreation, Scroll, SessionOp,
    commands::{Submission, extension},
    composer, tasks, unconfirmed,
};

pub(in crate::app) struct PreparedSubmission {
    unescape: bool,
}

impl PreparedSubmission {
    pub(in crate::app) fn take(self, composer: &mut composer::Composer) -> composer::Entry {
        if self.unescape {
            let literal = composer.text()[1..].to_owned();
            composer.set_text(&literal);
        }
        composer.take_submission()
    }
}

/// Plan edits without mutating the draft before control, budget and ID checks.
impl Submission {
    pub(in crate::app) fn prepare_submission(self, text: &str) -> Option<PreparedSubmission> {
        if extension(text).is_some() {
            return None;
        }
        let unescape = text.starts_with("//")
            && match self {
                Submission::Enter => true,
                Submission::Literal => false,
                Submission::EditedRetry => extension(&text[1..]).is_some(),
            };
        Some(PreparedSubmission { unescape })
    }
}

impl App {
    pub(in crate::app) fn notice_reserved_extension(&mut self) {
        self.notice(
            NoticeLevel::Usage,
            "Reserved extension command · use // to send literally",
        );
    }

    pub(super) fn submit_composer(&mut self, follow: bool) {
        if let Overlay::Unconfirmed { mode, .. } = &mut self.overlay {
            if let unconfirmed::ReviewMode::Edit(id) = *mode {
                *mode = unconfirmed::ReviewMode::ResendEdited(id);
            }
            return;
        }
        if self.sidebar_fallback_active() {
            return;
        }
        // Also guard direct Submit intents and expanded templates. Preserve the
        // escape in the draft until submission has passed the admission checks.
        let mode = if follow || self.dock.inbox_edit.is_some() {
            Submission::Literal
        } else {
            Submission::Enter
        };
        let Some(prepared) = mode.prepare_submission(self.composer.text()) else {
            self.notice_reserved_extension();
            return;
        };
        if !self.feedback.ready || self.nav.loading_session || !self.require_control() {
            return;
        }
        if self.dock.inbox_edit.is_some() {
            self.submit_inbox_edit(follow);
            return;
        }
        if !self.composer.text().trim_end().is_empty() {
            if !self.local_input_room(
                self.composer.text().len() + std::mem::size_of_val(self.composer.pastes()),
            ) {
                self.notice(
                    NoticeLevel::Error,
                    "Local input confirmation budget is full; F8 to review retained inputs",
                );
                return;
            }
            let entry = prepared.take(&mut self.composer);
            self.submit_entry(entry, follow, None);
        }
    }

    pub(in crate::app) fn submit_entry(
        &mut self,
        entry: composer::Entry,
        follow: bool,
        retry_of: Option<u64>,
    ) {
        if !self.require_control() {
            self.composer.restore_submission(entry);
            return;
        }
        if let Some(session) = self.resident.current() {
            if session.state.data.lifecycle != SessionLifecycle::Open {
                self.composer.restore_submission(entry);
                self.notice(
                    NoticeLevel::Error,
                    "This Session is closed; create a new Session to send input",
                );
                return;
            }
            let target = session.target();
            if !session.is_busy() {
                self.view.scroll = Scroll::Follow;
            }
            self.push_local_input(
                target,
                entry,
                if follow {
                    MessageMode::FollowUp
                } else {
                    MessageMode::Steer
                },
                retry_of,
            );
        } else {
            if !self.local_input_room(entry.retained_bytes() + entry.text().len()) {
                self.composer.restore_submission(entry);
                self.notice(
                    NoticeLevel::Error,
                    "Local input confirmation budget is full; F8 to review retained inputs",
                );
                return;
            }
            self.start_session_creation(
                Some(entry),
                if follow {
                    MessageMode::FollowUp
                } else {
                    MessageMode::Steer
                },
                None,
            );
        }
    }

    pub(in crate::app) fn create_session(&mut self) {
        self.start_session_creation(None, MessageMode::Steer, None);
    }

    pub(in crate::app) fn start_session_creation(
        &mut self,
        entry: Option<composer::Entry>,
        mode: MessageMode,
        workspace: Option<WorkspaceLaunch>,
    ) {
        self.create_for_agent(None, entry, mode, workspace);
    }
    pub(super) fn create_for_agent(
        &mut self,
        agent: Option<AgentId>,
        entry: Option<composer::Entry>,
        mode: MessageMode,
        workspace: Option<WorkspaceLaunch>,
    ) {
        if !self.require_control() {
            if let Some(entry) = entry {
                self.restore_creation_entry(entry);
            }
            return;
        }
        let (agent, launch, workspace, generation) = match workspace {
            Some(WorkspaceLaunch {
                generation,
                agent_id,
                launch,
                request,
                path,
            }) => (agent_id, launch, Some((request, path)), Some(generation)),
            None => (
                agent.or_else(|| self.current_agent_id().cloned()),
                self.catalog.launch.clone(),
                None,
                None,
            ),
        };
        let Some(agent) = agent else {
            if let Some(entry) = entry {
                self.restore_creation_entry(entry);
            }
            self.notice(
                NoticeLevel::Error,
                "Select an Agent, or add agents/*.json and run /reload first",
            );
            return;
        };
        if self.dock.pending_creations.len() >= unconfirmed::MAX_OPERATIONS {
            if let Some(entry) = entry {
                self.restore_creation_entry(entry);
            }
            self.notice(
                NoticeLevel::Error,
                "Wait for pending Session creation to finish",
            );
            return;
        }
        let generation = generation.unwrap_or_else(|| {
            self.nav.cancel_navigation();
            self.nav.open_generation
        });
        let overrides = launch.creation_overrides(
            workspace
                .as_ref()
                .map(|(_, path)| path.as_path())
                .or(self.nav.launch_workspace.as_deref()),
        );
        self.dock.pending_creations.insert(
            generation,
            PendingCreation {
                entry,
                mode,
                workspace,
            },
        );
        let client = self.host.client.clone();
        if generation == self.nav.open_generation {
            self.nav.loading_session = true;
            if self.catalog.launch == launch {
                self.catalog.launch = LaunchSettings::default();
            }
        }
        self.spawn_msg(async move {
            Msg::Created(
                generation,
                tasks::create_session(&client, agent, overrides).await,
            )
        });
    }

    pub(in crate::app) fn install_creation(
        &mut self,
        generation: u64,
        mut target: crate::app::resident::Target,
        opened: tasks::Opened,
    ) {
        let changed = "Session binding changed before initial send · input retained";
        if opened.info.agent_id != target.session.agent_id
            || opened.info.id != target.session.session_id
            || opened.info.binding_revision != target.binding_revision
            || self
                .target_revision(&target.session)
                .is_some_and(|known| known > target.binding_revision)
            || self.nav.pending_states.values().any(|state| {
                state.session_id == target.session.session_id
                    && state.binding_revision > target.binding_revision
            })
        {
            self.creation_failed(generation, changed.into());
            return;
        }
        let select = generation == self.nav.open_generation;
        target.epoch = Some(self.install_opened(opened, select));
        if !self.target_matches(&target) {
            self.creation_failed(generation, changed.into());
            return;
        }
        let creation = self
            .dock
            .pending_creations
            .remove(&generation)
            .expect("creation owns its opened result");
        if select {
            self.clear_return_stack();
            self.nav.loading_session = false;
        }
        if let Some((request, path)) = creation.workspace {
            self.on_workspace_session_created(request, path, select);
        }
        if let Some(entry) = creation.entry {
            self.push_local_input(target, entry, creation.mode, None);
        }
    }

    pub(in crate::app) fn creation_failed(&mut self, generation: u64, error: String) {
        if generation == self.nav.open_generation {
            self.nav.loading_session = false;
        }
        let creation = self
            .dock
            .pending_creations
            .remove(&generation)
            .expect("creation owns its failed result");
        if let Some(entry) = creation.entry {
            self.restore_creation_entry(entry);
        }
        self.notice(NoticeLevel::Error, error);
    }

    fn restore_creation_entry(&mut self, entry: composer::Entry) {
        if self.resident.current().is_none() {
            if self.composer.is_empty() {
                self.composer.restore_submission(entry);
            } else {
                self.composer.insert(&format!("\n\n{}", entry.text()));
            }
        } else {
            self.dock.draft.append_text(entry.text());
        }
    }

    pub(in crate::app) fn answer(&mut self, answer: Answer) {
        if !self.require_control() || self.sidebar_fallback_active() {
            return;
        }
        let Some(session) = self.resident.current_mut() else {
            return;
        };
        let Some(pending) = session.interaction.as_mut() else {
            return;
        };
        if pending.submitted {
            return;
        }
        let decision = match (&pending.data.request, answer) {
            (InteractionRequestData::Approval { .. }, Answer::Allow) => ApprovalDecision::AllowOnce,
            (InteractionRequestData::Approval { .. }, Answer::Deny) => ApprovalDecision::Deny,
        };
        let operation_id = match tasks::operation_id() {
            Ok(id) => id,
            Err(e) => {
                self.error(e);
                return;
            }
        };
        let turn_id = pending.turn_id.clone();
        let load_id = pending.load_id.clone();
        let interaction_id = pending.data.interaction_id.clone();
        pending.submitted = true;
        let epoch = session.epoch;
        let binding = session.binding();
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            let result = client
                .answer_interaction(
                    binding,
                    operation_id,
                    interaction_id.clone(),
                    decision,
                    tasks::options(),
                )
                .await
                .map(drop)
                .map_err(|e| crate::fault::call_error_details(&e));
            SessionOp::Answered {
                turn_id,
                load_id,
                interaction_id,
                result,
            }
        });
    }

    pub(super) fn recall_queued(&mut self) {
        if !self.require_control() || self.sidebar_fallback_active() {
            return;
        }
        if !self.composer.is_empty() {
            self.notice(
                NoticeLevel::Info,
                "Clear the draft before recalling queued input",
            );
            return;
        }
        let Some(session) = self.resident.current() else {
            return;
        };
        let epoch = session.epoch;
        let binding = session.binding();
        let client = session.client.clone();
        self.spawn_for(epoch, async move {
            let mut removed = Vec::new();
            let result = async {
                let inputs = client
                    .inputs(tasks::options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e))?;
                if crate::app::inbox::has_ambiguous_user_ids(&inputs) {
                    return Err("Cannot recall queued messages with duplicate IDs".into());
                }
                let mut expected = Some(inputs.controller_revision);
                for input in inputs
                    .next_step
                    .into_iter()
                    .chain(inputs.next_turn)
                    .filter(|input| input.source.is_user())
                {
                    let receipt = client
                        .remove_input(
                            binding,
                            tasks::operation_id()?,
                            input.input.message_id.clone(),
                            expected,
                            tasks::options(),
                        )
                        .await
                        .map_err(|e| crate::fault::call_error_details(&e))?;
                    expected = Some(receipt.result.controller_revision);
                    removed.push(input);
                }
                Ok::<_, String>(())
            }
            .await;
            SessionOp::Recalled {
                removed,
                error: result.err(),
            }
        });
    }

    pub(in crate::app) fn restore_to_composer(&mut self, text: &str) {
        if self.composer.is_empty() {
            self.composer.restore_text(text);
        } else {
            self.composer.insert(text);
        }
    }
}
