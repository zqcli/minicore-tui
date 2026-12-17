//! Remote WSS server lifecycle and Host configuration reload actions.

use minicore_host_protocol::*;

use super::RemoteStartup;
use crate::app::panels::PanelSupervisor;
use crate::app::{App, Msg, NoticeLevel, Overlay, Reloaded, tasks, templates};

impl App {
    pub(super) fn start_remote(&mut self, listen_override: Option<String>) {
        if let Some(remote) = &self.host.remote {
            let Some(override_addr) = listen_override
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
            else {
                self.overlay = Overlay::Remote {
                    show_key: !remote.fixed_key,
                    scroll: 0,
                };
                return;
            };
            if let Err(error) = crate::host::remote::parse_remote_endpoint(&override_addr) {
                self.notice(NoticeLevel::Error, error);
                return;
            }
            if let Some(old) = self.host.remote.take() {
                old.stop();
            }
            if let Err(error) = self.host.client.reclaim_operator() {
                self.notice(
                    NoticeLevel::Error,
                    format!("Cannot restart remote listener: {error}"),
                );
                return;
            }
            if matches!(self.overlay, Overlay::Remote { .. }) {
                self.overlay = Overlay::None;
            }
            return self.start_remote(Some(override_addr));
        }
        if self.host.remote_start != RemoteStartup::Idle {
            if self.host.remote_start == RemoteStartup::Cancelling {
                self.notice(
                    NoticeLevel::Info,
                    "Remote startup is stopping; try again shortly",
                );
            }
            return;
        }
        let Some(host) = self.host.client.host() else {
            self.notice(
                NoticeLevel::Error,
                "Remote mode requires an embedded in-process Host",
            );
            return;
        };
        if !self.require_control() {
            return;
        }
        self.host.remote_start = RemoteStartup::Pending;
        let receivers = self.suspend_panels();
        let config = self.host.remote_config.clone();
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        self.spawn_msg(async move {
            if let Err(error) = PanelSupervisor::wait_for_stop(receivers, 5).await {
                return Msg::RemoteStarted(Err(error));
            }
            let workspace_roots_empty = client
                .workspace_roots(tasks::options())
                .await
                .map(|roots| roots.roots.is_empty())
                .unwrap_or(false);
            let result = crate::host::RemoteServer::start(
                host,
                &config,
                listen_override,
                tx,
                workspace_roots_empty,
            )
            .await
            .map(Box::new);
            Msg::RemoteStarted(result)
        });
    }

    pub(in crate::app) fn on_remote_started(
        &mut self,
        result: Result<Box<crate::host::RemoteServer>, String>,
    ) {
        self.panels.local_ui_allowed = self.host.remote.is_none();
        if std::mem::replace(&mut self.host.remote_start, RemoteStartup::Idle)
            != RemoteStartup::Pending
        {
            // Drop any cancelled server before another start can install a new access key.
            return;
        }
        match result {
            Ok(server) => {
                if let Err(error) = self.host.client.release_operator() {
                    server.stop();
                    self.notice(NoticeLevel::Error, crate::fault::call_error_details(&error));
                    return;
                }
                self.overlay = Overlay::Remote {
                    show_key: !server.fixed_key,
                    scroll: 0,
                };
                self.host.remote = Some(*server);
                self.panels.local_ui_allowed = false;
            }
            Err(error) => self.notice(NoticeLevel::Error, error),
        }
    }

    pub(in crate::app) fn on_remote_failed(&mut self, error: String) {
        if let Some(remote) = self.host.remote.take() {
            remote.stop();
        }
        let reclaim_err = self.host.client.reclaim_operator().err();
        self.panels.local_ui_allowed =
            reclaim_err.is_none() && self.host.remote_start == RemoteStartup::Idle;
        if matches!(self.overlay, Overlay::Remote { .. }) {
            self.overlay = Overlay::None;
        }
        self.refresh_after_remote();
        let message = match reclaim_err {
            Some(reclaim) => {
                format!(
                    "Remote server stopped: {error} (cannot reclaim terminal control: {reclaim})"
                )
            }
            None => format!("Remote server stopped: {error}"),
        };
        self.notice(NoticeLevel::Error, message);
    }

    pub(super) fn stop_remote(&mut self) {
        if self.host.remote_start != RemoteStartup::Idle {
            self.host.remote_start = RemoteStartup::Cancelling;
            self.notice(NoticeLevel::Info, "Remote startup cancellation requested");
            return;
        }
        let Some(remote) = self.host.remote.take() else {
            self.notice(NoticeLevel::Info, "Remote access is not running");
            return;
        };
        remote.stop();
        let reclaim = self.host.client.reclaim_operator();
        self.panels.local_ui_allowed = reclaim.is_ok();
        if matches!(self.overlay, Overlay::Remote { .. }) {
            self.overlay = Overlay::None;
        }
        self.refresh_after_remote();
        match reclaim {
            Ok(()) => self.notice(
                NoticeLevel::Info,
                "Remote access stopped · terminal control restored",
            ),
            Err(error) => self.notice(
                NoticeLevel::Error,
                format!("Remote access stopped, but cannot reclaim terminal control: {error}"),
            ),
        }
    }

    pub(super) fn rotate_remote_key(&mut self) {
        let Some(remote) = &mut self.host.remote else {
            self.notice(NoticeLevel::Info, "Remote access is not running");
            return;
        };
        match remote.rotate_key() {
            Ok(()) => self.feedback.set_flash("New access key generated"),
            Err(error) => self.notice(NoticeLevel::Error, error),
        }
    }

    fn refresh_after_remote(&mut self) {
        self.reload_panels();
        self.refresh_configuration_catalogs();
        if let Some(cur) = self.resident.current().map(|s| s.address()) {
            self.evict_idle_sessions(&[&cur], 1);
        }
        if let Some(epoch) = self.resident.current().map(|session| session.epoch)
            && !self.session_mut(epoch).is_reclaimed_memory()
        {
            self.refresh_control_for(epoch);
            self.refresh_history(epoch);
            self.refresh_session_info_for(epoch);
            self.refresh_context_for(epoch);
            self.refresh_inputs(epoch);
        }
    }

    pub(super) fn reload_host(&mut self) {
        if !self.require_control() || self.host.reloading {
            return;
        }
        self.host.reloading = true;
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        let home = self.host.config_directory.clone();
        self.spawn_msg(async move {
            let result = async {
                let current = client
                    .config(tasks::options())
                    .await
                    .map_err(|e| crate::fault::call_error_details(&e))?;
                let operation_id = tasks::operation_id()?;
                let reload_result = client
                    .reload(
                        HostReloadRequest {
                            operation_id: operation_id.clone(),
                            expected_revision: current.config_revision,
                        },
                        tasks::options(),
                    )
                    .await
                    .map_err(|e| {
                        format!(
                            "Host reload {operation_id}: {}",
                            crate::fault::call_error_details(&e)
                        )
                    })?;
                if let HostReloadResult::Failed { error, .. } = &reload_result {
                    return Err(format!(
                        "Host reload {operation_id}: {}",
                        crate::fault::details(error)
                    ));
                }
                let templates = if matches!(
                    reload_result,
                    HostReloadResult::Applied { .. } | HostReloadResult::PartiallyApplied { .. }
                ) {
                    match tokio::task::spawn_blocking(move || templates::load(home.as_ref())).await {
                        Ok(templates) => Some(templates),
                        Err(error) => {
                            let _ = tx.send(Msg::Notice(
                                NoticeLevel::Error,
                                format!("Host applied configuration; local template reload failed: {error}"),
                            )).await;
                            None
                        }
                    }
                } else {
                    None
                };
                Ok(Reloaded {
                    result: reload_result,
                    templates,
                })
            }
            .await;
            Msg::Reloaded(result.map(Box::new))
        });
    }
}
