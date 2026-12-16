//! Dispatch and correlate Host extension commands outside the render path.
use minicore_host_protocol::*;
use serde_json::Value;

use crate::app::overlay::ExtensionViewState;
use crate::app::state::ExtensionsState;
use crate::app::{App, FilterList, Msg, NoticeLevel, Overlay, Session, tasks};

impl App {
    pub(in crate::app) fn open_extension(
        &mut self,
        id: &str,
        name: &str,
        args: &str,
    ) -> Result<(), String> {
        let (catalog, package, command) = self.catalog.extensions.command(id, name)?;
        let session = self.resident.current();
        if command.requires_session && session.is_none() {
            return Err("Select a Session before running this extension command".into());
        }
        if self.nav.loading_session {
            return Err("Wait for the Session to finish loading".into());
        }
        let panel = ExtensionViewState {
            host_incarnation: catalog.host_incarnation.clone(),
            config_revision: catalog.config_revision,
            session_ref: session.map(Session::address),
            session_revision: session.map(|s| s.info.config_revision),
            panel_instance_id: self.host.next_operation(),
            request_seq: 0,
            extension_id: package.id.clone(),
            command: command.name.clone(),
            args: (!args.is_empty())
                .then(|| serde_json::from_str(args).unwrap_or_else(|_| Value::String(args.into()))),
            loading: false,
            waiter: None,
            result: None,
            error: None,
            list: FilterList::new(),
            filtering: false,
            matched: Vec::new(),
            layout: None,
            selected_action: 0,
            scroll: 0,
            visible_rows: 1,
        };
        if !self.require_control() {
            return Ok(());
        }
        self.composer.clear();
        self.overlay = Overlay::ExtensionView(Box::new(panel));
        self.call_extension(None, None);
        Ok(())
    }

    fn extension_current(&self, panel: &ExtensionViewState) -> bool {
        let session = self.resident.current();
        matches!(&self.catalog.extensions, ExtensionsState::Ready(snapshot)
            if snapshot.host_incarnation == panel.host_incarnation && snapshot.config_revision == panel.config_revision)
            && !self.nav.loading_session
            && session.map(Session::address) == panel.session_ref
            && session.map(|s| s.info.config_revision) == panel.session_revision
    }

    pub(in crate::app) fn call_extension(
        &mut self,
        action: Option<ExtensionCallActionInput>,
        cursor: Option<String>,
    ) {
        let Overlay::ExtensionView(panel) = &self.overlay else {
            return;
        };
        if panel.loading {
            return;
        }
        if !self.extension_current(panel) {
            self.notice(
                NoticeLevel::Error,
                "Extension context changed · reopen the command",
            );
            return;
        }
        if !self.require_control() {
            return;
        }
        let Overlay::ExtensionView(panel) = &mut self.overlay else {
            return;
        };
        let operation_id = match tasks::operation_id() {
            Ok(id) => id,
            Err(error) => {
                self.notice(NoticeLevel::Error, error);
                return;
            }
        };
        let request = ExtensionCallRequest {
            operation_id: operation_id.clone(),
            expected_revision: Some(panel.config_revision),
            expected_session_revision: panel.session_revision,
            extension_id: panel.extension_id.clone(),
            command: panel.command.clone(),
            args: panel.args.clone(),
            session: panel.session_ref.clone(),
            action,
            cursor,
        };
        panel.loading = true;
        panel.error = None;
        panel.request_seq += 1;
        let instance = panel.panel_instance_id;
        let seq = panel.request_seq;
        let client = self.host.client.clone();
        let tx = self.host.tx.clone();
        panel.waiter = Some(tokio::spawn(async move {
            let result = client
                .extension_call(request)
                .await
                .map_err(|e| crate::fault::call_error_details(&e))
                .and_then(|reply| {
                    if reply.operation_id == operation_id {
                        Ok(Box::new(reply))
                    } else {
                        Err("Extension operation identity mismatch".into())
                    }
                });
            let _ = tx.send(Msg::ExtensionCalled(instance, seq, result)).await;
        }));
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
        if !panel.loading || panel.panel_instance_id != instance || panel.request_seq != seq {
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
        panel.loading = false;
        panel.waiter.take();
        panel.list = FilterList::new();
        panel.scroll = 0;
        panel.selected_action = 0;
        panel.filtering = false;
        panel.result = None;
        match reply {
            Ok(result)
                if result.host_incarnation == panel.host_incarnation
                    && result.config_revision == panel.config_revision
                    && result.extension_id == panel.extension_id
                    && result.command == panel.command =>
            {
                panel.result = Some(*result);
            }
            Ok(_) => panel.error = Some("Extension response context mismatch".into()),
            Err(error) => panel.error = Some(error),
        }
        panel.reindex();
        true
    }
}
