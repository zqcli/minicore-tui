//! Remote WSS server lifecycle and Host configuration reload actions.

use minicore_host_protocol::*;

use super::RemoteStartup;
use crate::app::panels::PanelSupervisor;
use crate::app::{App, Msg, NoticeLevel, Overlay, Reloaded, tasks, templates};

impl App {
    pub(super) fn start_remote(&mut self, listen_override: Option<String>) {
        if let Some(remote) = &self.host.remote
            && listen_override
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .is_none()
        {
            let show_key = !remote.fixed_key;
            self.set_overlay(Overlay::Remote {
                show_key,
                scroll: 0,
            });
            return;
        }
        let (endpoint, has_override) = match crate::host::remote::resolve_remote_endpoint(
            &self.host.remote_config,
            listen_override.as_deref(),
        ) {
            Ok(resolved) => resolved,
            Err(error) => {
                self.notice(NoticeLevel::Error, error);
                return;
            }
        };
        if let Err(error) =
            crate::host::remote::validate_tls_config(endpoint.protocol, &self.host.remote_config)
        {
            self.notice(NoticeLevel::Error, error);
            return;
        }
        if self.host.remote_start != RemoteStartup::Idle {
            if matches!(self.host.remote_start, RemoteStartup::Cancelling(_)) {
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
        if self.host.remote.is_none() && !self.require_control() {
            return;
        }
        let generation = self.next_operation();
        self.host.remote_start = RemoteStartup::Pending(generation);
        let receivers = self.suspend_panels();
        let config = self.host.remote_config.clone();
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        self.spawn_msg(async move {
            if let Err(error) = PanelSupervisor::wait_for_stop(receivers, 5).await {
                return Msg::RemotePrepared(generation, Err(error));
            }
            let workspace_roots_empty = match client.workspace_roots(tasks::options()).await {
                Ok(roots) => roots.roots.is_empty(),
                Err(error) => {
                    return Msg::RemotePrepared(
                        generation,
                        Err(crate::fault::call_error_details(&error)),
                    );
                }
            };
            let result = crate::host::RemoteServer::prepare(
                generation,
                host,
                &config,
                endpoint,
                has_override,
                tx,
                workspace_roots_empty,
            )
            .await
            .map(Box::new);
            Msg::RemotePrepared(generation, result)
        });
    }

    pub(in crate::app) fn on_remote_prepared(
        &mut self,
        generation: u64,
        result: Result<Box<crate::host::remote::PreparedRemote>, String>,
    ) -> bool {
        if self.host.remote_start == RemoteStartup::Cancelling(generation) {
            drop(result);
            self.host.remote_start = RemoteStartup::Idle;
            self.panels.local_ui_allowed = self.host.remote.is_none();
            return true;
        }
        if self.host.remote_start != RemoteStartup::Pending(generation) {
            return false;
        }
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error) => {
                self.host.remote_start = RemoteStartup::Idle;
                self.panels.local_ui_allowed = self.host.remote.is_none();
                self.notice(NoticeLevel::Error, error);
                return true;
            }
        };
        if let Some(old) = self.host.remote.take() {
            old.stop();
            if let Err(error) = self.host.client.reclaim_operator() {
                self.host.remote_start = RemoteStartup::Idle;
                self.panels.local_ui_allowed = false;
                self.notice(
                    NoticeLevel::Error,
                    format!(
                        "Cannot restart remote listener: {}",
                        crate::fault::call_error_details(&error)
                    ),
                );
                return true;
            }
            if matches!(self.overlay, Overlay::Remote { .. }) {
                self.overlay = Overlay::None;
            }
        }
        self.spawn_msg(async move {
            Msg::RemoteStarted(generation, prepared.start().await.map(Box::new))
        });
        true
    }

    pub(in crate::app) fn on_remote_started(
        &mut self,
        generation: u64,
        result: Result<Box<crate::host::RemoteServer>, String>,
    ) -> bool {
        if self.host.remote_start == RemoteStartup::Cancelling(generation) {
            // Revoke the cancelled override before allowing another start.
            drop(result);
            self.host.remote_start = RemoteStartup::Idle;
            self.panels.local_ui_allowed = true;
            return true;
        }
        if self.host.remote_start != RemoteStartup::Pending(generation) {
            return false;
        }
        self.host.remote_start = RemoteStartup::Idle;
        self.panels.local_ui_allowed = true;
        match result {
            Ok(server) => {
                if let Err(error) = self.host.client.release_operator() {
                    server.stop();
                    self.notice(NoticeLevel::Error, crate::fault::call_error_details(&error));
                    return true;
                }
                self.set_overlay(Overlay::Remote {
                    show_key: !server.fixed_key,
                    scroll: 0,
                });
                self.panels.local_ui_allowed = false;
                self.host.remote.insert(*server).activate();
            }
            Err(error) => self.notice(NoticeLevel::Error, error),
        }
        true
    }

    pub(in crate::app) fn on_remote_failed(&mut self, error: String) {
        self.host.remote.take().expect("matched listener").stop();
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
                    "Remote server stopped: {error} (cannot reclaim terminal control: {})",
                    crate::fault::call_error_details(&reclaim)
                )
            }
            None => format!("Remote server stopped: {error}"),
        };
        self.notice(NoticeLevel::Error, message);
    }

    pub(super) fn stop_remote(&mut self) {
        if let RemoteStartup::Pending(generation) | RemoteStartup::Cancelling(generation) =
            self.host.remote_start
        {
            self.host.remote_start = RemoteStartup::Cancelling(generation);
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
                format!(
                    "Remote access stopped, but cannot reclaim terminal control: {}",
                    crate::fault::call_error_details(&error)
                ),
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
                        Ok(Ok(templates)) => Some(templates),
                        Ok(Err(error)) => {
                            let _ = tx.send(Msg::Notice(
                                NoticeLevel::Error,
                                format!("Host applied configuration; {error}"),
                            )).await;
                            None
                        }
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
