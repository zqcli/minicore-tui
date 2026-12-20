//! Shared PTY control, bounded input and coalesced screen notifications.
#[cfg(unix)]
use super::unix as platform;
#[cfg(windows)]
use super::windows as platform;
use super::{
    PanelInstanceId, PanelKey, PtyLaunch, PtySignal, PtySnapshot, PtyWriteError, clamp_size,
};
use std::{
    io::{self, Write},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
};
use tokio::sync::watch;

#[derive(Default)]
struct Frames {
    latest: Mutex<Option<Arc<PtySnapshot>>>,
    dirty: AtomicBool,
}

impl Frames {
    fn publish(&self, screen: &vt100::Screen) -> bool {
        let frame = Arc::new(PtySnapshot::from(screen));
        let mut slot = self.latest.lock().unwrap();
        let previous = slot.replace(frame);
        let notify = !self.dirty.swap(true, Ordering::AcqRel);
        drop(slot);
        drop(previous);
        notify
    }

    fn take(&self) -> Option<Arc<PtySnapshot>> {
        let mut slot = self.latest.lock().unwrap();
        self.dirty.store(false, Ordering::Release);
        slot.take()
    }
}

pub(super) enum Event {
    #[cfg(unix)]
    Data,
    #[cfg(unix)]
    Eof,
    Failed(&'static str),
    Resize(u16, u16, u64),
    Scroll(isize),
    Stop,
}

pub(super) struct Input {
    pub open: AtomicBool,
    sender: Mutex<Option<mpsc::SyncSender<Vec<u8>>>>,
}

impl Input {
    fn channel() -> (Self, Receiver<Vec<u8>>) {
        let (sender, writes) = mpsc::sync_channel::<Vec<u8>>(64);
        let input = Self {
            open: AtomicBool::new(true),
            sender: Mutex::new(Some(sender)),
        };
        (input, writes)
    }

    fn enqueue(&self, bytes: Vec<u8>) -> Result<(), PtyWriteError> {
        let sender = self.sender.lock().unwrap();
        sender
            .as_ref()
            .ok_or(PtyWriteError::Closed)?
            .try_send(bytes)
            .map_err(|error| match error {
                mpsc::TrySendError::Full(_) => PtyWriteError::Full,
                mpsc::TrySendError::Disconnected(_) => PtyWriteError::Closed,
            })
    }

    pub fn close(&self) -> bool {
        let mut sender = self.sender.lock().unwrap();
        self.open.store(false, Ordering::Release);
        sender.take().is_some()
    }
}

pub struct PtySession {
    frames: Arc<Frames>,
    input: Arc<Input>,
    events: Sender<Event>,
    reclaimed: watch::Receiver<bool>,
}

pub(super) struct Channels {
    pub input: Arc<Input>,
    pub writes: Receiver<Vec<u8>>,
    pub events: Sender<Event>,
    pub rx: Receiver<Event>,
    pub ready: Sender<Result<(), String>>,
}

pub(super) struct ExitOutcome {
    pub code: Option<i32>,
    pub summary: String,
    pub reclaimed: bool,
    pub clean: bool,
}

impl ExitOutcome {
    pub fn new(code: Option<i32>, summary: String, io_error: bool, reclaimed: bool) -> Self {
        let clean = code == Some(0) && !io_error && reclaimed;
        Self {
            code,
            summary,
            reclaimed,
            clean,
        }
    }
}

impl PtySession {
    pub fn spawn(
        key: PanelKey,
        instance_id: PanelInstanceId,
        config_epoch: u64,
        mut launch: PtyLaunch,
        notify: impl Fn(PtySignal) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let (rows, cols) = clamp_size(launch.rows, launch.cols);
        launch.rows = rows;
        launch.cols = cols;
        let (events, rx) = mpsc::channel();
        let (input, writes) = Input::channel();
        let (done, reclaimed) = watch::channel(false);
        let (ready, started) = mpsc::channel();
        let frames = Arc::new(Frames::default());
        let input = Arc::new(input);
        let session = Self {
            frames: frames.clone(),
            events: events.clone(),
            input: input.clone(),
            reclaimed,
        };
        thread::Builder::new()
            .spawn(move || {
                let channels = Channels {
                    input,
                    writes,
                    events,
                    rx,
                    ready: ready.clone(),
                };
                let notify = Arc::new(notify);
                let dirty = notify.clone();
                let panel = key.clone();
                let publish = move |screen: &vt100::Screen| {
                    if frames.publish(screen) {
                        dirty(PtySignal::Dirty {
                            key: panel.clone(),
                            instance_id,
                            config_epoch,
                        });
                    }
                };
                let exit = match platform::run(launch, channels, publish) {
                    Ok(exit) => exit,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                if exit.reclaimed {
                    done.send_replace(true);
                }
                notify(PtySignal::Exited {
                    key,
                    instance_id,
                    config_epoch,
                    code: exit.code,
                    summary: exit.summary,
                    clean: exit.clean,
                });
            })
            .map_err(|_| "Cannot start PTY worker")?;
        started
            .recv()
            .map_err(|_| "PTY worker stopped during startup")??;
        Ok(session)
    }

    pub fn take_latest_snapshot(&self) -> Option<Arc<PtySnapshot>> {
        self.frames.take()
    }
    pub fn write_bytes(&self, bytes: Vec<u8>) -> Result<(), PtyWriteError> {
        self.input.enqueue(bytes)
    }
    pub fn resize(&self, rows: u16, cols: u16, seq: u64) {
        let (rows, cols) = clamp_size(rows, cols);
        let _ = self.events.send(Event::Resize(rows, cols, seq));
    }
    pub fn scroll(&self, delta: isize) {
        let _ = self.events.send(Event::Scroll(delta));
    }
    pub fn request_stop(&self) {
        if self.input.close() {
            let _ = self.events.send(Event::Stop);
        }
    }
    pub fn reclaimed(&self) -> watch::Receiver<bool> {
        self.reclaimed.clone()
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.request_stop();
    }
}

pub(super) fn write_input(
    writer: &mut dyn Write,
    writes: Receiver<Vec<u8>>,
    open: &AtomicBool,
    events: Sender<Event>,
) {
    for bytes in writes {
        let mut remaining = bytes.as_slice();
        while !remaining.is_empty() {
            if !open.load(Ordering::Acquire) {
                return;
            }
            match writer.write(&remaining[..remaining.len().min(256)]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Ok(0) | Err(_) => {
                    if open.load(Ordering::Acquire) {
                        let _ = events.send(Event::Failed("PTY write failed"));
                    }
                    return;
                }
                Ok(n) => remaining = &remaining[n..],
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn input_reports_overflow_and_rejects_late_writes() {
        let (input, writes) = Input::channel();
        for n in 0..64 {
            input.enqueue(vec![n]).unwrap();
        }
        assert_eq!(input.enqueue(vec![64]), Err(PtyWriteError::Full));
        for n in 0..64 {
            assert_eq!(writes.try_recv().unwrap(), [n]);
        }
        assert_eq!(writes.try_recv(), Err(mpsc::TryRecvError::Empty));
        assert!(input.close());
        assert!(!input.close());
        assert_eq!(input.enqueue(vec![99]), Err(PtyWriteError::Closed));
        assert_eq!(writes.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        let (input, writes) = Input::channel();
        drop(writes);
        assert_eq!(input.enqueue(vec![1]), Err(PtyWriteError::Closed));
    }

    #[test]
    fn frames_coalesce_until_taken() {
        let frames = Frames::default();
        let mut parser = vt100::Parser::default();
        assert!(frames.publish(parser.screen()));
        parser.process(b"xy");
        assert!(!frames.publish(parser.screen()));
        assert_eq!(frames.take().unwrap().cell(0, 1).unwrap().text, "y");
        assert!(frames.take().is_none());
        assert!(frames.publish(parser.screen()));
    }
}
