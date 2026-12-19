use super::*;
use std::time::Duration;
use tokio::time::{Instant, timeout};

impl PanelSupervisor {
    pub(in crate::app) fn stop(&mut self, id: PanelInstanceId) {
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

    pub(in crate::app) fn stop_all_and_receivers(&mut self) -> Vec<watch::Receiver<bool>> {
        while let Some(&id) = self.instances.keys().next() {
            self.stop(id);
        }
        self.retiring.clone()
    }

    pub(in crate::app) async fn wait_for_stop(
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

    pub(in crate::app) fn focus_panel(&mut self, id: PanelInstanceId) {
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

    pub(in crate::app) fn leave_panel(&mut self) {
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

    pub(in crate::app) fn suspend_panels(&mut self) -> Vec<watch::Receiver<bool>> {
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

    pub(in crate::app) fn restart_panel(&mut self, key: PanelKey, arg: String) {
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

    pub(in crate::app) fn restart_instance(&mut self, id: PanelInstanceId, arg: String) {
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

    pub(in crate::app) fn panel_stopped(
        &mut self,
        id: PanelInstanceId,
        result: Result<(), String>,
    ) {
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
