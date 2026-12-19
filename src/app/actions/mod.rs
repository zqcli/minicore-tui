//! Terminal intents expressed through the existing typed Host client.

mod agent;
mod extension;
mod host;
mod input;
mod rebind;
mod session;

use minicore_host_protocol::*;

use super::{App, Msg, NoticeLevel, resident::Target, tasks};
use crate::config::ThemeKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RemoteStartup {
    Idle,
    Pending(u64),
    Cancelling(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    RestartPanel {
        key: crate::pty::PanelKey,
        arg: String,
    },
    Submit {
        follow: bool,
    },
    NewSession,
    NewSessionIn(String),
    SetWorkspace(String),
    ClearWorkspace,
    OpenTree(super::tree::TreeMode),
    DuplicateSession,
    SelectAgent(AgentId),
    CreateAgent(String),
    OpenSession(SessionRef),
    Rename(String),
    RenameSession {
        target: Target,
        title: String,
    },
    DeleteSession(Target),
    SwitchModel(String),
    SelectModel(ModelRef),
    CycleModel {
        forward: bool,
    },
    SetReasoning(ReasoningPreference),
    SetWebSearch(Option<WebSearchMode>),
    SetNetwork(Option<String>),
    Compact,
    InterruptActive,
    CopyLastAnswer,
    OpenLink(std::sync::Arc<str>),
    Export(Option<String>),
    EditDraft,
    Answer(Answer),
    LoadOlder,
    RecallQueued,
    RetryRecovery,
    SetTheme(ThemeKind),
    ToggleTheme,
    ReloadHost,
    RemoteStart(Option<String>),
    RemoteStop,
    RemoteRotateKey,
    Pause,
    Resume,
    Load,
    Unload,
    CloseSession(Target),
    ConfirmClose,
    StartAgent,
    StopAgent,
    DeleteAgent {
        agent_id: AgentId,
        session_ids: Vec<SessionId>,
    },
    PreviewRebind(AgentId),
    ConfirmRebind,
    NewSessionForAgent(AgentId),
    RetireTeamScope,
    ReconcileSession,
    ResetRemote,
    TrimNext,
    SetApproval(ApprovalMode),
    OpenUsage(crate::usage::UsageTab),
    OpenInbox(super::inbox::InboxTab),
    Quit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
}

impl App {
    pub fn on_action(&mut self, action: Action) {
        match action {
            Action::RestartPanel { key, arg } => self.restart_panel(key, arg),
            Action::Submit { follow } => self.submit_composer(follow),
            Action::NewSession => self.create_session(),
            Action::NewSessionIn(path) => self.request_workspace_change(path, true),
            Action::SetWorkspace(path) => self.request_workspace_change(path, false),
            Action::ClearWorkspace => self.clear_workspace(),
            Action::OpenTree(mode) => self.open_tree(mode),
            Action::DuplicateSession => self.duplicate_session(),
            Action::SelectAgent(id) => self.select_agent(id),
            Action::CreateAgent(name) => self.create_agent(name),
            Action::OpenSession(target) => self.open_session(target),
            Action::Rename(title) => {
                if let Some(target) = self.resident.current().map(|s| s.target()) {
                    self.rename_target(target, title);
                }
            }
            Action::RenameSession { target, title } => self.rename_target(target, title),
            Action::DeleteSession(target) => self.delete_session(target),
            Action::SwitchModel(text) => {
                let models = self.selectable_models();
                match super::commands::resolve_model(&models, &text) {
                    Ok(model) => self.set_model(model.model.clone()),
                    Err(error) => self.notice(NoticeLevel::Error, error),
                }
            }
            Action::SelectModel(model) => self.set_model(model),
            Action::CycleModel { forward } => self.cycle_model(forward),
            Action::SetReasoning(reasoning) => self.set_reasoning(reasoning),
            Action::SetWebSearch(mode) => self.set_web_search(mode),
            Action::SetNetwork(network) => self.set_network(network),
            Action::Compact => self.compact(),
            Action::InterruptActive => self.interrupt_active(),
            Action::CopyLastAnswer => self.copy_last_answer(),
            Action::OpenLink(href) => {
                if !crate::ui::markdown::is_web_link(&href) {
                    return;
                }
                let tx = self.host.tx.clone();
                self.host.tasks.spawn(async move {
                    let opened =
                        tokio::task::spawn_blocking(move || open::that_detached(href.as_ref()))
                            .await;
                    if !matches!(opened, Ok(Ok(()))) {
                        let _ = tx
                            .send(Msg::Notice(
                                NoticeLevel::Error,
                                "Could not open link".into(),
                            ))
                            .await;
                    }
                });
            }
            Action::Export(path) => {
                if let Some(session) = self.resident.current() {
                    self.spawn_msg(tasks::export(session.client.clone(), path));
                }
            }
            Action::EditDraft => self.dock.edit_request = Some(self.composer.take_for_editor()),
            Action::Answer(answer) => self.answer(answer),
            Action::LoadOlder => self.load_older(),
            Action::RecallQueued => self.recall_queued(),
            Action::RetryRecovery => {
                if let Some(epoch) = self.resident.current().map(|s| s.epoch) {
                    self.retry_failed_reads(epoch);
                    self.resubscribe(epoch);
                    self.refresh_history(epoch);
                    self.refresh_control_for(epoch);
                }
            }
            Action::SetTheme(theme) => self.apply_theme(theme),
            Action::ToggleTheme => self.apply_theme(match self.view.theme {
                ThemeKind::Dark => ThemeKind::Light,
                ThemeKind::Light => ThemeKind::Dark,
            }),
            Action::ReloadHost => self.reload_host(),
            Action::RemoteStart(listen_override) => self.start_remote(listen_override),
            Action::RemoteStop => self.stop_remote(),
            Action::RemoteRotateKey => self.rotate_remote_key(),
            Action::Pause => self.session_control("pause"),
            Action::Resume => self.session_control("resume"),
            Action::Load => self.session_control("load"),
            Action::Unload => self.session_control("unload"),
            Action::CloseSession(target) => self.close_session(target),
            Action::StartAgent => self.control_agent(true),
            Action::StopAgent => self.control_agent(false),
            Action::DeleteAgent {
                agent_id,
                session_ids,
            } => self.delete_agent(agent_id, session_ids),
            Action::PreviewRebind(id) => self.preview_rebind(id),
            Action::NewSessionForAgent(id) => {
                self.close_overlay();
                self.create_for_agent(Some(id), None, MessageMode::Steer, None)
            }
            Action::ConfirmRebind => self.submit_rebind(false),
            Action::RetireTeamScope => self.submit_rebind(true),
            Action::ReconcileSession => self.reconcile_session(),
            Action::ResetRemote => self.reset_remote(),
            Action::TrimNext => self.trim_next(),
            Action::SetApproval(approval) => {
                if let Some(session) = self.resident.current() {
                    let mut execution = session.info.config.execution.clone();
                    execution.approval = approval;
                    self.update_session(SessionConfigPatch {
                        execution: Some(execution),
                        ..Default::default()
                    });
                } else {
                    self.notice(
                        NoticeLevel::Info,
                        "Select a Session to change its approval policy",
                    );
                }
            }
            Action::ConfirmClose => self.confirm_close_session(),
            Action::OpenUsage(tab) => self.open_usage(tab),
            Action::OpenInbox(tab) => self.open_inbox(tab, None),
            Action::Quit => self.request_quit(),
        }
    }

    pub fn escape(&mut self) {
        if !self.composer.is_empty() {
            self.composer.clear();
            self.notice(NoticeLevel::Info, "Draft cleared · ctrl+z restores it");
            return;
        }
        if self.return_target().is_some()
            && let Some(entry) = self.nav.return_stack.pop()
        {
            self.restore_overlay_at(entry.host_session, entry.restore);
        }
    }

    fn cycle_model(&mut self, forward: bool) {
        let models = self.selectable_models();
        if models.len() < 2 {
            self.notice(NoticeLevel::Info, "Only one model is available");
            return;
        }
        let at = models
            .iter()
            .position(|model| Some(model.model.as_str()) == self.model_id());
        let next = at.map_or(0, |at| {
            super::filter_list::step(at, if forward { 1 } else { -1 }, models.len())
        });
        self.set_model(models[next].model.clone());
    }

    fn copy_last_answer(&mut self) {
        match self
            .resident
            .current()
            .and_then(|s| s.transcript.last_answer())
            .map(str::to_owned)
        {
            Some(text) => self.copy(text),
            None => self.notice(NoticeLevel::Info, "No answer to copy yet"),
        }
    }

    fn apply_theme(&mut self, kind: ThemeKind) {
        if let Some(home) = &self.host.config_directory {
            self.host
                .local_files
                .theme(&self.host.tx, home.ui_file(), kind);
        }
        self.view.set_theme(kind);
        self.view.layout.clear();
    }

    pub fn editor_command(&self) -> Result<Vec<String>, String> {
        crate::config::editor_command(&self.dock.editor).ok_or_else(|| {
            "No editor configured: set ui.editor in tui.json or $VISUAL/$EDITOR".into()
        })
    }

    pub fn take_edit_request(&mut self) -> Option<String> {
        self.dock.edit_request.take()
    }

    pub fn copy(&mut self, text: String) {
        self.copy_with_label(text, "Copied!");
    }

    pub fn copy_with_label(&mut self, text: String, label: &'static str) {
        self.spawn_msg(async move {
            match crate::clipboard::copy(&text).await {
                Ok(crate::clipboard::Copied::Native) => Msg::Flash(label.into()),
                Ok(crate::clipboard::Copied::Osc52) => Msg::Flash(label.into()),
                Err(error) => Msg::Notice(NoticeLevel::Error, error),
            }
        });
    }
}
