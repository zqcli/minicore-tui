//! Dispatch and correlate Host extension commands outside the render path.
use minicore_host_protocol::*;
use serde_json::Value;

use crate::app::overlay::ExtensionViewState;
use crate::app::state::ExtensionsState;
use crate::app::{App, Msg, NoticeLevel, Overlay, Session, tasks};

impl App {
    pub(in crate::app) fn open_extension(
        &mut self,
        id: &str,
        name: &str,
        args: &str,
    ) -> Result<(), String> {
        let (catalog, package, command) = self.catalog.extensions.command(id, name)?;
        let session = match command.scope {
            ExtensionCommandScope::Host => None,
            ExtensionCommandScope::Session => {
                if self.nav.loading_session {
                    return Err("Wait for the Session to finish loading".into());
                }
                Some(
                    self.resident
                        .current()
                        .ok_or("Select a Session before running this extension command")?,
                )
            }
        };
        let request = ExtensionCallRequest {
            operation_id: tasks::operation_id()?,
            expected_revision: Some(catalog.config_revision),
            expected_session_revision: session.map(|s| s.info.config_revision),
            extension_id: package.id.clone(),
            command: command.name.clone(),
            args: (!args.is_empty())
                .then(|| serde_json::from_str(args).unwrap_or_else(|_| Value::String(args.into()))),
            session: session.map(Session::address),
            revision_token: None,
            cursor: None,
        };
        let mut panel = ExtensionViewState {
            host_incarnation: catalog.host_incarnation.clone(),
            config_revision: catalog.config_revision,
            session_ref: request.session.clone(),
            session_revision: request.expected_session_revision,
            operation_id: request.operation_id.clone(),
            panel_instance_id: self.host.next_operation(),
            request_seq: 1,
            extension_id: request.extension_id.clone(),
            command: request.command.clone(),
            waiter: None,
            result: None,
            has_next_page: false,
            layout: None,
            scroll: 0,
            visible_rows: 1,
        };
        if !self.require_control() {
            return Ok(());
        }
        let instance = panel.panel_instance_id;
        let seq = panel.request_seq;
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        panel.waiter = Some(tokio::spawn(async move {
            let result = client
                .extension_call(request)
                .await
                .map(Box::new)
                .map_err(|e| crate::fault::call_error_details(&e));
            let _ = tx.send(Msg::ExtensionCalled(instance, seq, result)).await;
        }));
        self.composer.clear();
        self.overlay = Overlay::ExtensionView(Box::new(panel));
        Ok(())
    }

    fn extension_current(&self, panel: &ExtensionViewState) -> bool {
        matches!(&self.catalog.extensions, ExtensionsState::Ready(snapshot)
            if snapshot.host_incarnation == panel.host_incarnation && snapshot.config_revision == panel.config_revision)
            && panel.session_ref.as_ref().is_none_or(|target| {
                !self.nav.loading_session
                    && self.resident.current().is_some_and(|session| {
                        session.address() == *target
                            && Some(session.info.config_revision) == panel.session_revision
                    })
            })
    }

    pub(in crate::app) fn extension_called(
        &mut self,
        instance: u64,
        seq: u64,
        reply: Result<Box<ExtensionCallResult>, String>,
    ) -> bool {
        let Overlay::ExtensionView(panel) = &self.overlay else {
            return false;
        };
        if !panel.loading() || panel.panel_instance_id != instance || panel.request_seq != seq {
            return false;
        }
        if !self.extension_current(panel) {
            self.close_overlay();
            self.notice(NoticeLevel::Info, "Extension context changed · view closed");
            return true;
        }
        let Overlay::ExtensionView(panel) = &mut self.overlay else {
            return false;
        };
        panel.waiter.take();
        panel.layout = None;
        panel.result = Some(reply.and_then(|result| {
            if result.operation_id != panel.operation_id
                || result.host_incarnation != panel.host_incarnation
                || result.config_revision != panel.config_revision
                || result.extension_id != panel.extension_id
                || result.command != panel.command
            {
                return Err("Extension response context mismatch".into());
            }
            panel.has_next_page = result.next_cursor.is_some();
            Ok(crate::ui::views::extension_view::bounded_json(&result.data))
        }));
        true
    }
}
