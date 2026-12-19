use super::{PanelInstanceId, PanelKey, PtyLaunch, PtySignal, PtySnapshot};
use std::sync::Arc;
use tokio::sync::watch;

pub enum PtySession {}

impl PtySession {
    pub fn spawn(
        _: PanelKey,
        _: PanelInstanceId,
        _: u64,
        _: PtyLaunch,
        _: impl Fn(PtySignal) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Err("PTY panels are unavailable on this platform".into())
    }

    pub fn take_latest_snapshot(&self) -> Option<Arc<PtySnapshot>> {
        match *self {}
    }
    pub fn write_bytes(&self, _: Vec<u8>) -> Result<(), super::PtyWriteError> {
        match *self {}
    }
    pub fn resize(&self, _: u16, _: u16, _: u64) {
        match *self {}
    }
    pub fn scroll(&self, _: isize) {
        match *self {}
    }
    pub fn request_stop(&self) {
        match *self {}
    }
    pub fn reclaimed(&self) -> watch::Receiver<bool> {
        match *self {}
    }
}
