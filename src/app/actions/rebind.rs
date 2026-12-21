//! Preview and commit are separate user decisions. Never replay a mutation on conflict.
use crate::app::{App, NoticeLevel, Overlay, SessionOp, overlay::AgentRebindOverlay, tasks};
use minicore_host_protocol::*;

impl App {
    pub(super) fn preview_rebind(&mut self, id: AgentId) {
        let Some(session) = self.resident.current() else {
            self.select_agent(id);
            return;
        };
        if session.info.agent_id == id {
            self.select_agent(id);
            return;
        }
        if session.binding_pending || self.nav.loading_session {
            return;
        }
        let Some(agent) = self.catalog.agents.iter().find(|a| a.id == id) else {
            return;
        };
        let panel = AgentRebindOverlay {
            scroll: 0,
            confirm_retire: false,
            session_id: session.info.id.clone(),
            current_agent_id: session.info.agent_id.clone(),
            target_agent_id: id,
            target_agent_name: agent.name.clone(),
            loading: false,
            submitting: false,
            preview: None,
            error: None,
            model_override: None,
            return_to: Some(Box::new(std::mem::replace(
                &mut self.overlay,
                Overlay::None,
            ))),
        };
        self.overlay = Overlay::AgentRebind(Box::new(panel));
        self.refresh_preview(None);
    }

    pub(in crate::app) fn use_suggested_model(&mut self) {
        let Overlay::AgentRebind(panel) = &mut self.overlay else {
            return;
        };
        let Some(model) = panel
            .preview
            .as_ref()
            .filter(|p| !p.model_compatible)
            .and_then(|p| p.suggested_model.clone())
        else {
            return;
        };
        panel.model_override = Some(model);
        self.refresh_preview(None);
    }

    pub(in crate::app) fn refresh_preview(&mut self, notice: Option<String>) {
        let (Some(session), Overlay::AgentRebind(panel)) =
            (self.resident.current_mut(), &mut self.overlay)
        else {
            return;
        };
        if panel.session_id != session.info.id || panel.submitting {
            return;
        }
        panel.scroll = 0;
        panel.confirm_retire = false;
        panel.preview = None;
        panel.loading = false;
        panel.error = notice;
        if session.pending_reconcile.is_some() {
            panel.error = Some("Switch outcome uncertain · r to reconcile".into());
            return;
        }
        panel.loading = true;
        session.preview_generation += 1;
        let generation = session.preview_generation;
        let epoch = session.epoch;
        let client = session.client.clone();
        let id = panel.target_agent_id.clone();
        let overrides = RebindOverrides {
            model: panel.model_override.clone(),
            ..Default::default()
        };
        self.spawn_for(epoch, async move {
            SessionOp::Preview(
                generation,
                client
                    .rebind_preview(id, overrides, tasks::options())
                    .await
                    .map(Box::new),
            )
        });
    }

    pub(in crate::app) fn on_preview(
        &mut self,
        epoch: u64,
        generation: u64,
        result: Result<Box<SessionRebindPreview>, CallError>,
    ) {
        let (Some(session), Overlay::AgentRebind(panel)) =
            (self.resident.current(), &mut self.overlay)
        else {
            return;
        };
        if session.epoch != epoch
            || generation != session.preview_generation
            || panel.session_id != session.info.id
            || !panel.loading
        {
            return;
        }
        panel.loading = false;
        match result {
            Ok(p)
                if p.host_incarnation == session.state.host_incarnation
                    && p.session_id == panel.session_id
                    && p.target_agent_id == panel.target_agent_id
                    && p.overrides.model == panel.model_override
                    && p.binding_revision >= session.binding_revision() =>
            {
                panel.current_agent_id = p.source_agent_id.clone();
                let changed = p.binding_revision > session.binding_revision();
                panel.preview = Some(*p);
                if changed {
                    self.refresh_control_for(epoch);
                }
            }
            Ok(p) if p.binding_revision < session.binding_revision() => self.refresh_preview(Some(
                "Binding changed · review the refreshed preview".into(),
            )),
            Ok(_) => panel.error = Some("Preview response context mismatch".into()),
            Err(e) => panel.error = Some(crate::fault::call_error_details(&e)),
        }
    }

    pub(super) fn submit_rebind(&mut self, retire: bool) {
        if !self.require_control() {
            return;
        }
        let (Some(session), Overlay::AgentRebind(panel)) =
            (self.resident.current_mut(), &mut self.overlay)
        else {
            return;
        };
        if panel.session_id != session.info.id
            || panel.confirm_retire != retire
            || session.binding_pending
            || panel.loading
            || session.pending_reconcile.is_some()
        {
            return;
        }
        let Some(preview) = panel.preview.as_ref() else {
            return;
        };
        if preview.binding_revision != session.binding_revision()
            || preview.source_agent_id != session.info.agent_id
        {
            let epoch = session.epoch;
            self.refresh_control_for(epoch);
            self.refresh_preview(Some("Binding changed · review before confirming".into()));
            return;
        }
        if retire {
            if !panel.team_active() {
                return;
            }
        } else if !preview.blocking_reasons.is_empty() || !preview.model_compatible {
            return;
        }
        let operation = match tasks::operation_id() {
            Ok(op) => op,
            Err(e) => {
                panel.error = Some(e);
                return;
            }
        };
        let binding = BindingExpectation::Revision {
            binding_revision: preview.binding_revision,
        };
        let client = session.client.clone();
        let epoch = session.epoch;
        let preview = preview.clone();
        panel.scroll = 0;
        panel.confirm_retire = false;
        panel.submitting = true;
        panel.error = None;
        session.binding_pending = true;
        self.spawn_for(epoch, async move {
            if retire {
                SessionOp::Retired(
                    client
                        .retire_team_scope(binding, operation, true, tasks::options())
                        .await
                        .map(drop),
                )
            } else {
                let result = client
                    .rebind(operation, preview, tasks::options())
                    .await
                    .map(|receipt| Box::new(receipt.result));
                SessionOp::Rebound(result)
            }
        });
    }

    fn finish_binding(&mut self, epoch: u64) -> bool {
        let session = self.session_mut(epoch);
        session.binding_pending = false;
        let id = session.info.id.clone();
        if self.resident.is_current(epoch)
            && let Overlay::AgentRebind(panel) = &mut self.overlay
            && panel.session_id == id
            && panel.submitting
        {
            panel.submitting = false;
            return true;
        }
        false
    }

    fn binding_error(&mut self, visible: bool, error: CallError) {
        let detail = crate::fault::call_error_details(&error);
        if visible && let Overlay::AgentRebind(panel) = &mut self.overlay {
            match &error {
                CallError::Business(fault)
                    if matches!(
                        fault.kind(),
                        Some(
                            FaultKind::SessionBindingConflict
                                | FaultKind::SessionRebindPreviewStale
                                | FaultKind::SessionTeamScopeActive
                        )
                    ) =>
                {
                    self.refresh_preview(Some(format!(
                        "{detail} · review again before confirming"
                    )));
                }
                _ => panel.error = Some(detail),
            }
        } else {
            self.error(detail);
        }
    }

    pub(in crate::app) fn on_rebound(
        &mut self,
        epoch: u64,
        result: Result<Box<SessionRebindResult>, CallError>,
    ) {
        let visible = self.finish_binding(epoch);
        match result {
            Ok(result) => {
                if visible {
                    self.close_overlay();
                }
                let session = self.session_mut(epoch);
                if result.binding_revision >= session.binding_revision()
                    && result.config_revision >= session.info.config_revision
                {
                    session.install_binding(result.agent_id.clone(), result.binding_revision);
                    session.info.config_revision = result.config_revision;
                    let workspace_changed =
                        session.info.config.workspace != result.effective_config.workspace;
                    session.info.config = result.effective_config;
                    let workspace = session.info.config.workspace.clone();
                    if workspace_changed {
                        session.transcript.bump_first();
                    }
                    session.info.external_continuity = result.external_continuity.clone();
                    session.state.data.external_continuity = result.external_continuity;
                    session.branch = None;
                    let id = session.info.id.clone();
                    self.invalidate_binding(&id, result.binding_revision, &result.agent_id);
                    if self.resident.is_current(epoch) {
                        self.catalog.selected_agent = Some(result.agent_id);
                        if let Some(workspace) = workspace {
                            self.nav.workspace = workspace.path.into();
                        }
                    }
                    self.refresh_workspace_for(epoch);
                }
                self.refresh_session_details_for(epoch);
                self.refresh_control_for(epoch);
                self.refresh_catalogs();
            }
            Err(CallError::Business(f))
                if f.kind() == Some(FaultKind::SessionReconcileRequired) =>
            {
                // This request may have been rejected by a pre-existing barrier.
                // Only Host state identifies the operation that needs reconciliation.
                self.refresh_control_for(epoch);
                self.refresh_session_info_for(epoch);
                if visible && let Overlay::AgentRebind(panel) = &mut self.overlay {
                    panel.preview = None;
                    panel.error = Some("Reconciliation required · refreshing Session".into());
                }
                self.notice(
                    NoticeLevel::Error,
                    "Switch outcome uncertain · /reconcile before continuing",
                );
            }
            Err(error) => {
                self.refresh_control_for(epoch);
                self.binding_error(visible, error);
            }
        }
    }

    pub(in crate::app) fn on_retired(&mut self, epoch: u64, result: Result<(), CallError>) {
        let visible = self.finish_binding(epoch);
        match result {
            Ok(()) => {
                self.refresh_catalogs();
                if visible {
                    self.refresh_preview(None);
                }
            }
            Err(e) => {
                if visible {
                    self.refresh_preview(Some(crate::fault::call_error_details(&e)));
                } else {
                    self.error(crate::fault::call_error_details(&e));
                }
            }
        }
    }

    pub(super) fn reconcile_session(&mut self) {
        if !self.require_control() {
            return;
        }
        let Some(session) = self.resident.current_mut() else {
            return;
        };
        if session.binding_pending {
            return;
        }
        let Some((host, original)) = session.pending_reconcile.clone() else {
            if matches!(self.overlay, Overlay::AgentRebind(_)) {
                self.refresh_preview(None);
            } else {
                self.notice(NoticeLevel::Info, "No pending switch to reconcile");
            }
            return;
        };
        let op = match tasks::operation_id() {
            Ok(op) => op,
            Err(e) => {
                self.error(e);
                return;
            }
        };
        let client = session.client.clone();
        let epoch = session.epoch;
        session.binding_pending = true;
        if let Overlay::AgentRebind(panel) = &mut self.overlay {
            panel.submitting = true;
        }
        self.spawn_for(epoch, async move {
            SessionOp::Reconciled {
                reconciled_operation_id: original.clone(),
                result: client
                    .reconcile(host, op, original, tasks::options())
                    .await
                    .map(|receipt| receipt.result),
            }
        });
    }

    pub(in crate::app) fn on_reconciled(
        &mut self,
        epoch: u64,
        reconciled_operation_id: OperationId,
        result: Result<SessionReconcileResult, CallError>,
    ) {
        let visible = self.finish_binding(epoch);
        match result {
            Ok(result) => {
                let session = self.session_mut(epoch);
                if session
                    .pending_reconcile
                    .as_ref()
                    .is_some_and(|(_, id)| id == &reconciled_operation_id)
                {
                    session.sync_reconcile(None);
                    session.state.data.pending_reconcile_operation_id = None;
                }
                if session.pending_reconcile.is_none() {
                    session.install_binding(result.resolved_agent_id, result.binding_revision);
                }
                let id = session.info.agent_id.clone();
                let sid = session.info.id.clone();
                let revision = session.binding_revision();
                self.invalidate_binding(&sid, revision, &id);
                if self.resident.is_current(epoch) {
                    self.catalog.selected_agent = Some(id);
                }
                if visible {
                    self.close_overlay();
                }
                self.refresh_control_for(epoch);
                self.refresh_session_details_for(epoch);
                self.refresh_catalogs();
            }
            Err(e) => {
                self.refresh_control_for(epoch);
                self.refresh_session_info_for(epoch);
                self.binding_error(visible, e);
            }
        }
    }

    pub(super) fn reset_remote(&mut self) {
        if !self.require_control() {
            return;
        }
        let Some(session) = self.resident.current() else {
            return;
        };
        if session.info.config.source.as_str() == "agy" {
            self.notice(
                NoticeLevel::Usage,
                "/new starts a new Session · AGY cannot be reset",
            );
            return;
        }
        let client = session.client.clone();
        let revision = session.info.config_revision;
        let binding = session.binding();
        self.mutate(session.epoch, "reset remote", async move {
            tasks::update(
                &client,
                binding,
                revision,
                SessionUpdateChanges {
                    reset_remote: true,
                    ..Default::default()
                },
            )
            .await
        });
    }

    pub(super) fn trim_next(&mut self) {
        let Some(session) = self.resident.current_mut() else {
            self.notice(NoticeLevel::Usage, "Open a Session first");
            return;
        };
        session.pending_bootstrap_fit = Some(BootstrapFitPolicy::ExplicitTrimToolOutputsThenOldest);
        self.notice(
            NoticeLevel::Info,
            "Next send only: trim tool outputs, then oldest history if needed",
        );
    }
}
