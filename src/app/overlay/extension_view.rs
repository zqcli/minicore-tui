//! One read-only command result. Closing the view drops only its local waiter.
use minicore_host_protocol::*;

#[derive(Debug)]
pub struct ExtensionViewState {
    pub host_incarnation: HostIncarnation,
    pub config_revision: ConfigRevision,
    pub session_ref: Option<SessionRef>,
    pub session_revision: Option<ConfigRevision>,
    pub operation_id: OperationId,
    pub panel_instance_id: u64,
    pub request_seq: u64,
    pub extension_id: ExtensionId,
    pub command: String,
    pub result: Option<Result<String, String>>,
    pub has_next_page: bool,
    pub(crate) layout: Option<crate::ui::views::extension_view::Layout>,
    pub scroll: usize,
    pub visible_rows: usize,
    pub(in crate::app) waiter: Option<tokio::task::JoinHandle<()>>,
}

impl ExtensionViewState {
    pub fn loading(&self) -> bool {
        self.result.is_none()
    }
}

impl Drop for ExtensionViewState {
    fn drop(&mut self) {
        if let Some(waiter) = self.waiter.take() {
            waiter.abort();
        }
    }
}
