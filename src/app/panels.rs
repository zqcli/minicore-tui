//! Local-only panel ownership. No executable declarations come from discovery.
mod lifecycle;

use super::{
    Action, App, Msg, NoticeLevel, Overlay, filter_list::sanitize_single_line,
    state::ExtensionsState,
};
use crate::{
    config::extensions::{LocalExtensions, PanelSlot, PanelSpec},
    pty::{PanelInstanceId, PanelKey, PtyLaunch, PtySession, PtySignal, PtySnapshot},
};
use minicore_host_protocol::ExtensionId;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::watch;

#[derive(Debug, PartialEq, Eq)]
pub enum ActiveWorkspace {
    Agent,
    Pty(PanelKey),
}

pub enum PanelCatalogState {
    Loading,
    Ready(LocalExtensions),
    Failed(String),
}

pub enum PanelState {
    Running,
    Restarting,
    Exited { code: Option<i32>, summary: String },
    Failed(String),
}

pub struct PanelRuntime {
    pub key: PanelKey,
    pub spec: PanelSpec,
    pub arg: String,
    pub config_epoch: u64,
    pub state: PanelState,
    pub snapshot: Arc<PtySnapshot>,
    pub handle: Option<PtySession>,
    resize_seq: u64,
}

pub struct PanelSupervisor {
    pub catalog: PanelCatalogState,
    pub config_epoch: u64,
    next_id: u64,
    pub local_ui_allowed: bool,
    pub instances: BTreeMap<PanelInstanceId, PanelRuntime>,
    pub workspaces: BTreeMap<PanelKey, PanelInstanceId>,
    last_viewport: Option<(u16, u16)>,
    pub(super) focus_epoch: u64,
    pub(super) last_f6_at: Option<tokio::time::Instant>,
    ready_ids: Option<BTreeSet<ExtensionId>>,
    excluded_env: BTreeSet<String>,
    // A closed modal may still be draining when the operator requests /remote.
    retiring: Vec<watch::Receiver<bool>>,
}

impl Default for PanelSupervisor {
    fn default() -> Self {
        Self {
            catalog: PanelCatalogState::Loading,
            config_epoch: 0,
            next_id: 1,
            local_ui_allowed: true,
            instances: BTreeMap::new(),
            workspaces: BTreeMap::new(),
            last_viewport: None,
            focus_epoch: 0,
            last_f6_at: None,
            ready_ids: None,
            excluded_env: BTreeSet::new(),
            retiring: Vec::new(),
        }
    }
}

impl PanelSupervisor {
    fn spec(&self, key: &PanelKey) -> Result<&PanelSpec, String> {
        if !self.local_ui_allowed {
            return Err("Local panels unavailable during remote access".into());
        }
        let catalog = match &self.catalog {
            PanelCatalogState::Ready(catalog) => catalog,
            PanelCatalogState::Failed(error) => return Err(error.clone()),
            PanelCatalogState::Loading => return Err("Local panels are loading".into()),
        };
        catalog
            .runnable_panels(&key.extension, self.ready_ids.as_ref())
            .find(|s| s.id == key.panel_id)
            .ok_or_else(|| format!("Panel {} unavailable", key.slash_command()))
    }

    pub(crate) fn choices(&self, filter: &str) -> Vec<(PanelKey, String)> {
        let mut choices = Vec::new();
        if self.local_ui_allowed
            && let PanelCatalogState::Ready(catalog) = &self.catalog
        {
            for id in catalog.entries().keys() {
                for spec in catalog.runnable_panels(id, self.ready_ids.as_ref()) {
                    let key = PanelKey::new(id, &spec.id);
                    if super::picker::fuzzy_match(&key.slash_command()[1..], filter) {
                        let slot = match spec.slot {
                            PanelSlot::Workspace => "workspace",
                            PanelSlot::Modal => "modal",
                        };
                        choices.push((
                            key,
                            format!("[{slot}] {}", sanitize_single_line(&spec.title)),
                        ));
                    }
                }
            }
        }
        choices
    }
}

impl App {
    pub(super) fn reload_panels(&mut self) {
        let Some(dir) = &self.host.config_directory else {
            return;
        };
        self.panels.config_epoch += 1;
        self.panels.catalog = match LocalExtensions::load(dir) {
            Ok(catalog) => {
                // Local SDK only: discovery intentionally omits credential names.
                // Keep old exclusions across reloads while previous turns can drain.
                if catalog.entries().values().any(|e| !e.panels().is_empty())
                    && dir.dir().join("host.json").try_exists().unwrap_or(true)
                {
                    match minicore_host_core::config::load_config_directory(dir.dir()) {
                        Ok(config) => self
                            .panels
                            .excluded_env
                            .extend(config.host.credential_environment_names()),
                        Err(_) => {
                            let error = "Cannot verify local panel environment exclusions";
                            self.panels.catalog = PanelCatalogState::Failed(error.into());
                            self.error(error);
                            self.reconcile_panels_with_host();
                            return;
                        }
                    }
                }
                PanelCatalogState::Ready(catalog)
            }
            Err(e) => {
                let reason = sanitize_single_line(&e.to_string());
                self.error(&reason);
                PanelCatalogState::Failed(reason)
            }
        };
        self.reconcile_panels_with_host();
    }

    pub(super) fn reconcile_panels_with_host(&mut self) {
        self.panels.ready_ids = match &self.catalog.extensions {
            ExtensionsState::Ready(snapshot) => Some(
                snapshot
                    .packages
                    .iter()
                    .filter(|p| ExtensionsState::ready(p))
                    .map(|p| p.id.clone())
                    .collect(),
            ),
            _ => None,
        };
        let invalid: Vec<_> = self
            .panels
            .instances
            .iter()
            .filter(|(_, p)| self.panels.spec(&p.key).ok() != Some(&p.spec))
            .map(|(id, _)| *id)
            .collect();
        for id in invalid {
            if self.focused_panel() == Some(id) {
                self.leave_panel();
            }
            self.panels.stop(id);
        }
        if let Overlay::Confirm {
            action: Action::RestartPanel { key, .. },
            ..
        } = &self.overlay
            && !self.panels.workspaces.contains_key(key)
        {
            self.overlay = Overlay::None;
        }
    }

    pub(super) fn open_pty_panel(&mut self, key: PanelKey, arg: String, from_draft: bool) {
        if !self.require_control() {
            return;
        }
        if arg.len() > 4096 || arg.contains('\0') {
            self.notice(
                NoticeLevel::Usage,
                "Panel argument must be ≤4096 bytes without NUL",
            );
            return;
        }
        let spec = match self.panels.spec(&key) {
            Ok(spec) => spec.clone(),
            Err(e) => {
                self.notice(NoticeLevel::Usage, e);
                return;
            }
        };
        if let Some(&id) = self.panels.workspaces.get(&key) {
            if !arg.is_empty() {
                self.overlay = Overlay::Confirm {
                    title: format!("Restart {}?", key.slash_command()),
                    lines: vec![
                        "Stop the current workspace and launch it with the new argument.".into(),
                    ],
                    action: Action::RestartPanel { key, arg },
                    return_to: None,
                };
                return;
            }
            self.focus_panel(id);
        } else {
            self.launch_panel(key, spec, arg, true);
        }
        if from_draft {
            self.composer.clear();
        }
    }

    fn launch_panel(&mut self, key: PanelKey, spec: PanelSpec, arg: String, focus: bool) {
        let id = PanelInstanceId(self.panels.next_id);
        self.panels.next_id += 1;
        let epoch = self.panels.config_epoch;
        let (rows, cols) = self.panels.last_viewport.unwrap_or((24, 80));
        let mut args = spec.args.clone();
        if !arg.is_empty() {
            args.push(arg.clone());
        }
        let mut excluded_env = self.panels.excluded_env.clone();
        excluded_env.extend(
            [
                "MINICORE_REMOTE_KEY",
                "OPENAI_API_KEY",
                "ANTHROPIC_API_KEY",
                "GOOGLE_API_KEY",
                "GEMINI_API_KEY",
            ]
            .map(String::from),
        );
        if let Ok(Some(minicore_host_core::DollarValue::Env(name))) =
            self.host.remote_config.access_key_source()
        {
            excluded_env.insert(name.to_owned());
        }
        let launch = PtyLaunch {
            command: spec.command.clone(),
            args,
            cwd: spec.cwd.as_deref().map(Into::into),
            rows,
            cols,
            excluded_env,
        };
        let tx = self.host.tx.clone();
        let rt = tokio::runtime::Handle::current();
        let notify = move |signal| {
            if let Err(tokio::sync::mpsc::error::TrySendError::Full(msg)) =
                tx.try_send(Msg::Pty(signal))
            {
                let tx = tx.clone();
                rt.spawn(async move {
                    let _ = tx.send(msg).await;
                });
            }
        };
        let (state, handle) = match PtySession::spawn(key.clone(), id, epoch, launch, notify) {
            Ok(session) => (PanelState::Running, Some(session)),
            Err(e) => (PanelState::Failed(sanitize_single_line(&e)), None),
        };
        if spec.slot == PanelSlot::Workspace {
            self.panels.workspaces.insert(key.clone(), id);
        }
        self.panels.instances.insert(
            id,
            PanelRuntime {
                key,
                spec,
                arg,
                config_epoch: epoch,
                state,
                snapshot: Arc::new(PtySnapshot::blank(rows, cols)),
                handle,
                resize_seq: 0,
            },
        );
        if focus {
            self.focus_panel(id);
        }
    }

    pub(super) fn on_pty_signal(&mut self, signal: PtySignal) -> bool {
        let (key, id, epoch, exit) = match signal {
            PtySignal::Dirty {
                key,
                instance_id,
                config_epoch,
            } => (key, instance_id, config_epoch, None),
            PtySignal::Exited {
                key,
                instance_id,
                config_epoch,
                code,
                summary,
            } => (key, instance_id, config_epoch, Some((code, summary))),
        };
        let Some(p) = self.panels.instances.get_mut(&id) else {
            return false;
        };
        if p.key != key || p.config_epoch != epoch || !matches!(p.state, PanelState::Running) {
            return false;
        }
        if let Some(snapshot) = p.handle.as_ref().and_then(PtySession::take_latest_snapshot) {
            p.snapshot = snapshot;
        }
        if let Some((code, summary)) = exit {
            p.state = PanelState::Exited {
                code,
                summary: sanitize_single_line(&summary),
            };
            if matches!(self.overlay,Overlay::PtyPasteConfirm{instance_id,..} if instance_id==id) {
                self.focus_panel(id);
            }
        }
        self.focused_panel() == Some(id)
    }

    pub fn sync_pty_viewport(&mut self) {
        let Some((id, rect)) = self.hits.pty_viewport else {
            return;
        };
        let size = (rect.height, rect.width);
        if rect.is_empty() || self.panels.last_viewport == Some(size) {
            return;
        }
        if let Some(p) = self.panels.instances.get_mut(&id)
            && let Some(handle) = &p.handle
            && matches!(p.state, PanelState::Running)
        {
            p.resize_seq += 1;
            handle.resize(size.0, size.1, p.resize_seq);
            self.panels.last_viewport = Some(size);
        }
    }
}
