//! Local-only panel ownership. No executable declarations come from discovery.

use super::{
    Action, App, Msg, NoticeLevel, Overlay, filter_list::sanitize_single_line,
    state::ExtensionsState,
};
use crate::{
    config::extensions::{LocalExtensions, PanelSlot, PanelSpec},
    pty::{
        PanelInstanceId, PanelKey, PtyLaunch, PtySession, PtySignal, PtySnapshot, PtyWriteError,
    },
};
use minicore_host_protocol::ExtensionId;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::watch;
use tokio::time::{Instant, timeout};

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
    pub(super) last_f6_at: Option<Instant>,
    pub(crate) auto_close_guard: bool,
    runnable: BTreeMap<PanelKey, PanelSpec>,
    #[cfg(test)]
    pub(super) launch_hook: Option<crate::pty::LaunchHook>,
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
            auto_close_guard: false,
            runnable: BTreeMap::new(),
            #[cfg(test)]
            launch_hook: None,
            retiring: Vec::new(),
        }
    }
}

impl PanelSupervisor {
    fn spec(&self, key: &PanelKey) -> Result<&PanelSpec, String> {
        if !self.local_ui_allowed {
            return Err("Local panels unavailable during remote access".into());
        }
        match &self.catalog {
            PanelCatalogState::Ready(_) => {}
            PanelCatalogState::Failed(error) => return Err(error.clone()),
            PanelCatalogState::Loading => return Err("Local panels are loading".into()),
        }
        self.runnable
            .get(key)
            .ok_or_else(|| format!("Panel {} unavailable", key.slash_command()))
    }

    pub(crate) fn choice_count(&self) -> usize {
        if self.local_ui_allowed {
            self.runnable.len()
        } else {
            0
        }
    }

    pub(crate) fn choices(&self, filter: &str) -> Vec<(PanelKey, String)> {
        if !self.local_ui_allowed {
            return Vec::new();
        }
        self.runnable
            .iter()
            .filter(|(key, _)| super::filter_list::fuzzy_match(&key.slash_command()[1..], filter))
            .map(|(key, spec)| {
                let slot = match spec.slot {
                    PanelSlot::Workspace => "workspace",
                    PanelSlot::Modal => "modal",
                };
                (
                    key.clone(),
                    format!("[{slot}] {}", sanitize_single_line(&spec.title)),
                )
            })
            .collect()
    }

    pub(super) fn stop(&mut self, id: PanelInstanceId) {
        let Some(runtime) = self.instances.remove(&id) else {
            return;
        };
        self.workspaces.remove(&runtime.key);
        self.retiring.retain(|rx| !*rx.borrow());
        if let Some(handle) = runtime.handle {
            self.retiring.push(handle.reclaimed());
            handle.request_stop();
        }
    }

    pub(super) fn stop_all_and_receivers(&mut self) -> Vec<watch::Receiver<bool>> {
        while let Some(&id) = self.instances.keys().next() {
            self.stop(id);
        }
        self.retiring.clone()
    }

    pub(super) async fn wait_for_stop(
        receivers: Vec<watch::Receiver<bool>>,
        seconds: u64,
    ) -> Result<(), String> {
        timeout(Duration::from_secs(seconds), async move {
            for mut rx in receivers {
                rx.wait_for(|done| *done)
                    .await
                    .map_err(|_| "Panel cleanup failed".to_owned())?;
            }
            Ok(())
        })
        .await
        .map_err(|_| "Panel cleanup timed out".to_owned())?
    }
}

impl App {
    pub(super) fn panel_write_failed(&mut self, error: PtyWriteError) {
        let message = match error {
            PtyWriteError::Full => "Queue full · panel input not sent",
            PtyWriteError::Closed => "Input closed · panel input not sent",
        };
        self.notice(NoticeLevel::Usage, message);
    }

    pub(super) fn commit_panel_bytes(
        &mut self,
        id: PanelInstanceId,
        bytes: Vec<u8>,
        report_error: bool,
    ) -> bool {
        let Some(handle) = self
            .panels
            .instances
            .get(&id)
            .filter(|p| matches!(p.state, PanelState::Running))
            .and_then(|p| p.handle.as_ref())
        else {
            return false;
        };
        match handle.write_bytes(bytes) {
            Ok(()) => true,
            Err(error) => {
                if report_error {
                    self.panel_write_failed(error);
                }
                false
            }
        }
    }

    pub(super) fn reload_panels(&mut self) {
        let Some(dir) = &self.host.config_directory else {
            return;
        };
        self.panels.config_epoch += 1;
        self.panels.catalog = match LocalExtensions::load(dir) {
            Ok(catalog) => PanelCatalogState::Ready(catalog),
            Err(e) => {
                let reason = sanitize_single_line(&e.to_string());
                self.error(&reason);
                PanelCatalogState::Failed(reason)
            }
        };
        self.reconcile_panels_with_host();
    }

    pub(super) fn reconcile_panels_with_host(&mut self) {
        self.panels.runnable.clear();
        if let PanelCatalogState::Ready(catalog) = &self.panels.catalog {
            let mut ready = BTreeSet::<ExtensionId>::new();
            if let ExtensionsState::Ready(snapshot) = &self.catalog.extensions {
                ready.extend(
                    snapshot
                        .packages
                        .iter()
                        .filter(|p| ExtensionsState::ready(p))
                        .map(|p| p.id.clone()),
                );
            }
            self.panels.runnable.extend(
                catalog
                    .runnable_panels(&ready)
                    .map(|(id, spec)| (PanelKey::new(id, &spec.id), spec.clone())),
            );
        }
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
        let (rows, cols) = self
            .view
            .last_frame_area
            .map(|area| crate::ui::pty_initial_viewport(area, &spec))
            .or(self.panels.last_viewport)
            .unwrap_or((24, 80));
        let mut args = spec.args.clone();
        if !arg.is_empty() {
            args.push(arg.clone());
        }
        let Some(host) = self.host.client.host() else {
            self.error("Local panels require an embedded in-process Host");
            return;
        };
        let launch = PtyLaunch {
            command: spec.command.clone(),
            args,
            cwd: spec.cwd.as_deref().map(Into::into),
            rows,
            cols,
            exclusions: host.tool_environment_exclusions(),
            #[cfg(test)]
            hook: self.panels.launch_hook.take(),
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
                clean,
            } => (key, instance_id, config_epoch, Some((code, summary, clean))),
        };
        let focused = self.focused_panel() == Some(id);
        let Some(p) = self.panels.instances.get_mut(&id) else {
            return false;
        };
        if p.key != key || p.config_epoch != epoch || !matches!(p.state, PanelState::Running) {
            return false;
        }
        if let Some(snapshot) = p.handle.as_ref().and_then(PtySession::take_latest_snapshot) {
            p.snapshot = snapshot;
        }
        if let Some((code, summary, clean)) = exit {
            let in_paste_confirm = matches!(
                self.overlay,
                Overlay::PtyPasteConfirm { instance_id, .. } if instance_id == id
            );
            let auto_close =
                clean && p.spec.slot == PanelSlot::Modal && focused && !in_paste_confirm;
            p.state = PanelState::Exited {
                code,
                summary: sanitize_single_line(&summary),
            };
            if auto_close {
                self.leave_panel();
                self.panels.auto_close_guard = true;
                return true;
            }
            if in_paste_confirm {
                self.focus_panel(id);
            }
        }
        focused
    }

    pub fn sync_pty_viewport(&mut self) {
        let Some((id, rect)) = self.hits.pty_viewport else {
            return;
        };
        if rect.is_empty() {
            return;
        }
        let size = crate::pty::clamp_size(rect.height, rect.width);
        if self.panels.last_viewport == Some(size) {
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

    pub(crate) fn focused_panel(&self) -> Option<PanelInstanceId> {
        match self.overlay {
            Overlay::PtyModal(id)
            | Overlay::PtyPasteConfirm {
                instance_id: id, ..
            } => Some(id),
            Overlay::None => match &self.workspace {
                ActiveWorkspace::Pty(key) => self.panels.workspaces.get(key).copied(),
                ActiveWorkspace::Agent => None,
            },
            _ => None,
        }
    }

    fn reset_panel_focus(&mut self) {
        self.panels.focus_epoch += 1;
        self.panels.last_viewport = None;
        self.feedback.quit_armed = None;
        self.view.clear_selection();
        self.view.scrollbar_grab = None;
        self.view.press = None;
        self.hits = Default::default();
        if self.workspace == ActiveWorkspace::Agent
            && self.overlay.is_none()
            && let Some(session) = self.resident.current_mut()
        {
            session.armed_at = Instant::now() + crate::app::session::ARM_AFTER;
        }
    }

    pub(super) fn focus_panel(&mut self, id: PanelInstanceId) {
        let (slot, key) = {
            let p = &self.panels.instances[&id];
            (p.spec.slot, p.key.clone())
        };
        match slot {
            PanelSlot::Modal => self.set_overlay(Overlay::PtyModal(id)),
            PanelSlot::Workspace => {
                self.set_overlay(Overlay::None);
                self.workspace = ActiveWorkspace::Pty(key);
            }
        }
        self.reset_panel_focus();
    }

    pub(super) fn leave_panel(&mut self) {
        if let Some(id) = self.focused_panel()
            && self.panels.instances[&id].spec.slot == PanelSlot::Modal
        {
            self.panels.stop(id);
        } else {
            self.workspace = ActiveWorkspace::Agent;
        }
        self.set_overlay(Overlay::None);
        self.reset_panel_focus();
    }

    pub(super) fn suspend_panels(&mut self) -> Vec<watch::Receiver<bool>> {
        self.panels.local_ui_allowed = false;
        if matches!(
            self.overlay,
            Overlay::PtyModal(_)
                | Overlay::PtyPasteConfirm { .. }
                | Overlay::PanelSwitcher(_)
                | Overlay::Confirm {
                    action: Action::RestartPanel { .. },
                    ..
                }
        ) {
            self.overlay = Overlay::None;
        }
        self.workspace = ActiveWorkspace::Agent;
        self.reset_panel_focus();
        self.panels.stop_all_and_receivers()
    }

    pub async fn shutdown_panels(&mut self) -> Result<(), String> {
        PanelSupervisor::wait_for_stop(self.suspend_panels(), 2).await
    }

    pub(super) fn restart_panel(&mut self, key: PanelKey, arg: String) {
        if !self.panels.local_ui_allowed
            || !self.require_control()
            || arg.len() > 4096
            || arg.contains('\0')
        {
            return;
        }
        let Some(&id) = self.panels.workspaces.get(&key) else {
            return;
        };
        if matches!(self.panels.instances[&id].state, PanelState::Restarting) {
            return;
        }
        self.composer.clear();
        self.focus_panel(id);
        self.restart_instance(id, arg);
    }

    pub(super) fn restart_instance(&mut self, id: PanelInstanceId, arg: String) {
        let p = self.panels.instances.get_mut(&id).expect("focused panel");
        p.arg = arg;
        p.state = PanelState::Restarting;
        if let Some(handle) = &p.handle {
            let rx = handle.reclaimed();
            handle.request_stop();
            self.spawn_msg(async move {
                Msg::PanelStopped(id, PanelSupervisor::wait_for_stop(vec![rx], 5).await)
            });
        } else {
            self.panel_stopped(id, Ok(()));
        }
    }

    pub(super) fn panel_stopped(&mut self, id: PanelInstanceId, result: Result<(), String>) {
        let focus = self.focused_panel() == Some(id);
        let Some(p) = self.panels.instances.get_mut(&id) else {
            return;
        };
        if !matches!(p.state, PanelState::Restarting) {
            return;
        }
        if let Err(e) = result {
            p.state = PanelState::Failed(e);
            return;
        }
        let (key, arg) = (p.key.clone(), p.arg.clone());
        let spec = match self.panels.spec(&key) {
            Ok(spec) => spec.clone(),
            Err(error) => {
                if focus {
                    self.leave_panel();
                }
                self.panels.stop(id);
                self.error(error);
                return;
            }
        };
        self.panels.stop(id);
        self.launch_panel(key, spec, arg, focus);
    }
}
