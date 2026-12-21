//! Async reducer message definitions and [`App::on_msg`] dispatch.

use std::path::PathBuf;

use minicore_host_core::{AgentSummary, ObservationEvent, StateEvent, UsageQueryResult};
use minicore_host_protocol::*;

use super::state::ExtensionsState;
use super::{
    App, Fatal, LaunchSettings, NoticeLevel, Overlay, ReturnEntry, Session, SessionOp, TaskFocus,
    agent_cards, inbox, overlay, paste, tasks, templates, tree, workspace,
};

pub enum Msg {
    Pty(crate::pty::PtySignal),
    PanelStopped(crate::pty::PanelInstanceId, Result<(), String>),
    ExtensionCalled(u64, Result<Box<ExtensionCallResult>, String>),
    Ready(Result<Ready, String>),
    Catalogs(Result<Ready, String>),
    RefreshCatalogs(Result<(), String>),
    SessionRenamed(SessionRef, Result<(), String>),
    SessionWorkspaceUpdated {
        target: SessionRef,
        change: workspace::WorkspaceChange,
        result: Result<bool, String>,
    },
    HostObserved(Box<ObservationEvent>),
    HostBaseline(SubscribeResult<StateEvent>),
    HostObservationError(String),
    AgentCardRead(
        crate::transcript::agent_card::DelegationKey,
        Box<agent_cards::Read>,
    ),
    Opened(u64, SessionRef, Result<Box<tasks::Opened>, String>),
    TreeChanged {
        id: u64,
        source: SessionRef,
        result: Result<tree::TreeResult, String>,
    },
    Created(u64, Result<super::resident::Target, String>),
    CreationOpened(
        u64,
        super::resident::Target,
        Result<Box<tasks::Opened>, String>,
    ),
    AgentCreated(u64, Result<SessionRef, String>),
    Reloaded(Result<Box<Reloaded>, String>),
    Session(u64, Box<SessionOp>),
    Files(u64, Result<DirectoryListResult, String>),
    WorkspaceListed {
        request: u64,
        roots: Option<Vec<String>>,
        result: Result<DirectoryListResult, String>,
    },
    WorkspaceCreated {
        request: u64,
        result: Result<String, String>,
    },
    WorkspaceValidated {
        request: u64,
        origin_picker_id: Option<u64>,
        origin: workspace::WorkspaceOrigin,
        result: Result<PathBuf, String>,
    },
    ClipboardPasted(
        paste::PasteTarget,
        Result<crate::clipboard::PastePayload, String>,
    ),
    LocalPushed(u64, Result<MessageAccepted, CallError>),
    Failed(String),
    Notice(NoticeLevel, String),
    DraftEdited(String),
    Flash(String),
    RemoteStarted(u64, Result<Box<crate::host::RemoteServer>, String>),
    RemotePrepared(
        u64,
        Result<Box<crate::host::remote::PreparedRemote>, String>,
    ),
    RemoteStatus(u64, minicore_host_core::NetworkStatus),
    RemoteFailed(u64, String),
    UsageScanLoaded {
        generation: u64,
        scope: super::usage::ScanScope,
        result: Result<Box<UsageQueryResult>, String>,
    },
    UsageSessionLoaded {
        read: u64,
        result: Result<Box<UsageQueryResult>, String>,
        target: SessionRef,
    },
    InboxInputs(SessionRef, BindingRevision, u64, Result<InputList, String>),
    InboxRemoved {
        target: super::resident::Target,
        message_id: MessageId,
        edit: Option<inbox::PendingInboxEdit>,
        result: Result<ControllerRevision, CallError>,
    },
    NetworkSelected(Result<Box<NetworkSelected>, String>),
}

pub struct NetworkSelected {
    pub result: NetworkSelectResult,
    pub config: Result<Configuration, String>,
}

pub struct Configuration {
    pub description: HostConfigDescription,
    pub extensions: Result<HostExtensionsSnapshot, String>,
}

pub struct Ready {
    pub config: Option<Box<Configuration>>,
    pub agents: Vec<AgentSummary>,
    pub selected_agent: Option<AgentId>,
}

pub struct Reloaded {
    pub result: HostReloadResult,
    pub templates: Option<Vec<templates::Template>>,
}

impl App {
    /// Applies a message and reports whether a frame may have changed.
    pub fn on_msg(&mut self, msg: Msg) -> bool {
        let sync_usage = self.usage_targets_affected(&msg);
        let panel = self.focused_panel();
        match msg {
            Msg::Pty(signal) => return self.on_pty_signal(signal),
            Msg::PanelStopped(id, result) => self.panel_stopped(id, result),
            Msg::ExtensionCalled(instance, reply) => {
                return self.extension_called(instance, reply);
            }
            Msg::LocalPushed(id, result) => self.on_local_pushed(id, result),
            Msg::Failed(reason) => self.feedback.fatal = Some(Fatal { reason }),
            Msg::Ready(result) => match result {
                Ok(ready) => {
                    self.install_catalogs(ready);
                    self.reload_panels();
                    match templates::load(self.host.config_directory.as_ref()) {
                        Ok(templates) => self.catalog.templates = templates,
                        Err(error) => self.notice(NoticeLevel::Error, error),
                    }
                    self.start_host_observation();
                }
                Err(reason) => {
                    crate::host::diagnostics::fatal("bootstrap", None);
                    self.catalog.extensions = ExtensionsState::Failed(reason.clone());
                    self.reconcile_panels_with_host();
                    self.feedback.fatal = Some(Fatal { reason });
                }
            },
            Msg::Catalogs(result) => {
                self.catalog.loading = false;
                match result {
                    Ok(ready) => self.install_catalogs(ready),
                    Err(error) => {
                        if !self.catalog.due {
                            self.catalog.pending_updates.clear();
                            self.dock.inbox_waiting.clear();
                        }
                        if matches!(self.catalog.extensions, ExtensionsState::Loading) {
                            self.catalog.extensions = ExtensionsState::Failed(error.clone());
                            self.reconcile_panels_with_host();
                        }
                        self.notice(NoticeLevel::Error, error);
                    }
                }
                if std::mem::take(&mut self.catalog.due) {
                    self.refresh_catalogs();
                }
            }
            Msg::SessionRenamed(target, result) => {
                if let Some(epoch) = self.resident.find(&target).map(|session| session.epoch) {
                    self.refresh_session_info_for(epoch);
                }
                self.with_notice_for(&target, |app| {
                    app.on_msg(Msg::RefreshCatalogs(result));
                });
            }
            Msg::SessionWorkspaceUpdated {
                target,
                change,
                result,
            } => self.on_session_workspace_updated(target, change, result),
            Msg::RefreshCatalogs(result) => {
                if let Err(error) = result {
                    self.error(error);
                }
                self.refresh_catalogs();
            }
            Msg::HostObserved(event) => {
                if !self.host_observed(*event) {
                    return false;
                }
            }
            Msg::HostBaseline(baseline) => {
                if self.feedback.ready {
                    self.refresh_configuration_catalogs();
                }
                self.host_baseline(baseline);
            }
            Msg::HostObservationError(error) => self.agent_observation_error(error),
            Msg::AgentCardRead(key, read) => self.agent_card_read(key, *read),
            Msg::Opened(generation, target, result) => {
                if self.nav.opening_target.as_ref() != Some(&(generation, target.clone())) {
                    return false;
                }
                self.nav.opening_target = None;
                self.nav.loading_session = false;
                let restore = self.nav.pending_restore.take();
                match result {
                    Ok(opened) => {
                        self.adopt(*opened);
                        match &self.sidebar {
                            Some(overlay::Sidebar::Tasks(tb)) => {
                                let root = tb.root.clone();
                                self.evict_idle_sessions(&[&target, &root], 8);
                            }
                            Some(overlay::Sidebar::Sessions(_)) => {
                                self.evict_idle_sessions(&[&target], 8);
                            }
                            None => {}
                        }
                        if let Some((expected, restore)) = restore
                            && expected == target
                        {
                            self.apply_return_overlay(restore);
                        }
                        self.refresh_visible_sidebar_usage();
                    }
                    Err(error) => {
                        if let Some(tb) = self.tasks_sidebar_mut()
                            && tb.selected_target.as_ref() == Some(&target)
                        {
                            let root = tb.root.clone();
                            tb.fallback.unavailable_target = Some(target.clone());
                            if tb.focus == TaskFocus::Composer {
                                tb.focus = TaskFocus::List;
                            }
                            if self.current_ref().as_ref() != Some(&root)
                                && self.resident.find(&root).is_some()
                            {
                                self.open_session_keeping_stack(root);
                            }
                        }
                        if let Some((expected, restore)) = restore
                            && expected == target
                        {
                            if let Some(active) = self.resident.current().map(Session::address) {
                                self.nav.return_stack.push(ReturnEntry {
                                    active,
                                    host_session: expected,
                                    restore,
                                });
                            }
                        } else if self
                            .nav
                            .return_stack
                            .last()
                            .is_some_and(|entry| entry.active == target)
                            && let Some(entry) = self.nav.return_stack.pop()
                        {
                            self.apply_return_overlay(entry.restore);
                        }
                        self.with_notice_for(&target, |app| app.notice(NoticeLevel::Error, error));
                    }
                }
            }
            Msg::Created(generation, result) => match result {
                Ok(target) => {
                    self.refresh_catalogs();
                    let client = self.host.client.clone();
                    self.spawn_msg(async move {
                        let result = tasks::open(
                            client,
                            target.session.clone(),
                            LaunchSettings::default(),
                            None,
                        )
                        .await;
                        Msg::CreationOpened(generation, target, result)
                    });
                }
                Err(error) => self.creation_failed(generation, error),
            },
            Msg::CreationOpened(generation, target, result) => match result {
                Ok(opened) => {
                    self.install_creation(generation, target, *opened);
                }
                Err(error) => self.with_notice_for(&target.session, |app| {
                    app.creation_failed(generation, error)
                }),
            },
            Msg::AgentCreated(generation, result) => match result {
                Ok(target) => {
                    if generation == self.nav.open_generation {
                        self.catalog.selected_agent = Some(target.agent_id.clone());
                        self.select_session(None);
                        self.open_session(target);
                    }
                    self.refresh_catalogs();
                }
                Err(error) => self.notice(NoticeLevel::Error, error),
            },
            Msg::Reloaded(result) => self.on_reloaded(result),
            Msg::Session(epoch, op) => {
                if let Some(target) = self.resident.get(epoch).map(Session::address) {
                    self.with_notice_for(&target, |app| app.on_op(epoch, *op));
                }
            }
            Msg::TreeChanged { id, source, result } => self.on_tree_changed(id, source, result),
            Msg::Files(request, result) => self.on_files(request, result),
            Msg::WorkspaceListed {
                request,
                roots,
                result,
            } => self.on_workspace_listed(request, roots, result),
            Msg::WorkspaceCreated { request, result } => self.on_workspace_created(request, result),
            Msg::WorkspaceValidated {
                request,
                origin_picker_id,
                origin,
                result,
            } => self.on_workspace_validated(request, origin_picker_id, origin, result),
            Msg::ClipboardPasted(target, result) => self.on_clipboard_pasted(target, result),
            Msg::Notice(level, text) => self.notice(level, text),
            Msg::DraftEdited(draft) => self.composer.restore_text(&draft),
            Msg::Flash(text) => self.flash_text(text),
            Msg::InboxInputs(target, revision, read, result) => {
                if matches!(self.dock.inbox_reads.get(&target), Some((binding, inbox::InboxRead::Loading(id))) if *binding == revision && *id == read)
                {
                    self.on_inbox_inputs(target, revision, result);
                }
            }
            Msg::InboxRemoved {
                target,
                message_id,
                edit,
                result,
            } => self.on_inbox_removed(target, message_id, edit, result),
            Msg::NetworkSelected(result) => self.on_network_selected(result),
            Msg::RemotePrepared(generation, result) => {
                if !self.on_remote_prepared(generation, result) {
                    return false;
                }
            }
            Msg::RemoteStarted(generation, result) => {
                if !self.on_remote_started(generation, result) {
                    return false;
                }
            }
            Msg::RemoteStatus(generation, _) | Msg::RemoteFailed(generation, _)
                if self
                    .host
                    .remote
                    .as_ref()
                    .is_none_or(|remote| remote.generation != generation) =>
            {
                return false;
            }
            Msg::RemoteStatus(_, status) => {
                self.host.remote.as_mut().expect("matched listener").status = status;
            }
            Msg::RemoteFailed(_, error) => self.on_remote_failed(error),
            Msg::UsageScanLoaded {
                generation,
                scope,
                result,
            } => self.on_usage_scan_loaded(generation, scope, result),
            Msg::UsageSessionLoaded {
                read,
                result,
                target,
            } => self.on_usage_session_loaded(read, target, result),
        }
        self.retire_removed_sessions();
        if sync_usage {
            self.sync_usage_targets();
        }
        self.resolve_agent_location();
        // Card availability can shift the selected Inbox row without a queue read.
        // This only projects rows while a delete confirmation is pending.
        self.reconcile_inbox_confirmation();
        // Session navigation can finish in the background and reset its overlay.
        // A still-live local modal must not disappear or leak input to Agent.
        if let Some(id) = panel
            && self.focused_panel() != Some(id)
            && self.panels.instances.contains_key(&id)
        {
            self.focus_panel(id);
        }
        true
    }

    fn on_reloaded(&mut self, result: Result<Box<Reloaded>, String>) {
        self.host.reloading = false;
        self.reload_panels();
        match result {
            Ok(reloaded) => match reloaded.result {
                HostReloadResult::Applied {
                    config_revision, ..
                } => {
                    if let Some(templates) = reloaded.templates {
                        self.catalog.templates = templates;
                    }
                    self.refresh_configuration_catalogs();
                    self.notice(
                        NoticeLevel::Info,
                        format!("Host configuration {config_revision} and declared Agents applied"),
                    );
                }
                HostReloadResult::PartiallyApplied {
                    config_revision,
                    agents,
                    session_error,
                } => {
                    if let Some(templates) = reloaded.templates {
                        self.catalog.templates = templates;
                    }
                    self.refresh_configuration_catalogs();
                    let failed = agents
                        .iter()
                        .filter_map(|result| match result {
                            AgentConfigurationResult::Failed { key, error, .. } => {
                                Some(format!("{key}: {error}"))
                            }
                            AgentConfigurationResult::Created { key, receipt }
                                if !result.succeeded() =>
                            {
                                let cause = [
                                    ("Agent", &receipt.result.steps.agent),
                                    ("initial Session", &receipt.result.steps.session),
                                ]
                                .into_iter()
                                .find_map(|(step, result)| match result {
                                    CreateStep::Failed { error } => {
                                        Some(format!("{step}: {error}"))
                                    }
                                    _ => None,
                                })
                                .unwrap_or_else(|| {
                                    "Agent or initial Session creation is incomplete".into()
                                });
                                Some(format!("{key}: {cause}"))
                            }
                            _ => None,
                        })
                        .chain(
                            session_error
                                .iter()
                                .map(|error| format!("Session model update: {error}")),
                        )
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.notice(
                        NoticeLevel::Error,
                        format!("Host configuration {config_revision} partially applied. Failed updates: {failed}"),
                    );
                }
                HostReloadResult::RestartRequired { fields, .. } => {
                    let fields = fields
                        .iter()
                        .map(|field| match field {
                            RestartField::RemoteListen => "remote listener",
                            RestartField::Logging => "logging",
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    self.notice(
                        NoticeLevel::Info,
                        format!("Host configuration requires a restart for: {fields}. The current configuration remains active"),
                    );
                }
                HostReloadResult::Failed { .. } => {
                    unreachable!("reload worker returns Failed as Err")
                }
            },
            Err(error) => self.notice(NoticeLevel::Error, error),
        }
    }

    pub(super) fn install_configuration(&mut self, config: Configuration) {
        self.catalog.models = config.description.models;
        self.catalog.providers = config.description.providers;
        self.catalog.networks = config.description.networks;
        self.catalog.extensions = match config.extensions {
            Ok(snapshot) => ExtensionsState::Ready(snapshot),
            Err(error) => ExtensionsState::Failed(error),
        };
        self.reconcile_panels_with_host();
        if let ExtensionsState::Failed(error) = &self.catalog.extensions {
            self.notice(NoticeLevel::Error, format!("Host extensions: {error}"));
        }
    }

    fn install_catalogs(&mut self, ready: Ready) {
        if let Some(config) = ready.config
            && !self.catalog.config_due
        {
            self.install_configuration(*config);
        }
        self.install_catalog_bindings(ready.agents);
        self.resume_inbox_reads();
        for (target, update) in std::mem::take(&mut self.catalog.pending_updates) {
            if let Some(at) = update.activity {
                self.catalog.advance_activity(&target, at);
            }
            if update.delegated_by.is_some() || update.delegation_root.is_some() {
                self.catalog.advance_delegation(
                    &target,
                    update.delegated_by.as_ref(),
                    update.delegation_root.as_ref(),
                );
            }
        }
        if self
            .catalog
            .selected_agent
            .as_ref()
            .is_none_or(|id| !self.catalog.agents.iter().any(|agent| &agent.id == id))
        {
            self.catalog.selected_agent = ready
                .selected_agent
                .filter(|id| self.catalog.agents.iter().any(|agent| &agent.id == id))
                .or_else(|| {
                    (self.catalog.agents.len() == 1).then(|| self.catalog.agents[0].id.clone())
                });
        }
        self.project_catalog_batch();
        let refresh_info: Vec<u64> = self
            .catalog
            .agents
            .iter()
            .flat_map(|agent| &agent.sessions)
            .filter(|row| row.delegated_by.is_some() || row.delegation_root.is_some())
            .filter_map(|row| {
                let target = overlay::session_target(row);
                let session = self
                    .resident
                    .find_exact_mut(&target)
                    .filter(|session| session.binding_revision() == row.binding_revision)?;
                super::state::merge_delegation_origin(
                    &mut session.info.delegated_by,
                    &mut session.info.delegation_root,
                    row.delegated_by.as_ref(),
                    row.delegation_root.as_ref(),
                )
                .then_some(session.epoch)
            })
            .collect();
        for epoch in refresh_info {
            self.refresh_session_info_for(epoch);
        }
        self.sync_sessions_catalog();
        if let Overlay::Agents(list) = &mut self.overlay {
            let visible = overlay::matching_agents(&self.catalog.agents, &list.filter).len();
            list.clamp(visible);
        }
        self.refresh_agent_names();
    }
}
