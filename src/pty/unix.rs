use super::{PanelInstanceId, PanelKey, PtyLaunch, PtySignal, PtySnapshot};
use nix::{
    errno::Errno,
    sys::signal::{Signal, killpg},
    unistd::Pid,
};
use portable_pty::{Child, CommandBuilder, ExitStatus, MasterPty, PtySize, native_pty_system};
use std::{
    io::{self, Read, Write},
    num::NonZeroU16,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread,
    time::{Duration, Instant},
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

enum Event {
    Data,
    Eof,
    Failed(&'static str),
    Resize(PtySize, u64),
    Scroll(isize),
    Stop,
}

struct Input {
    open: AtomicBool,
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

    fn enqueue(&self, bytes: Vec<u8>) {
        if let Some(sender) = self.sender.lock().unwrap().as_ref() {
            let _ = sender.try_send(bytes);
        }
    }

    fn close(&self) -> bool {
        let was_open = self.open.swap(false, Ordering::AcqRel);
        self.sender.lock().unwrap().take();
        was_open
    }
}

pub struct PtySession {
    frames: Arc<Frames>,
    input: Arc<Input>,
    events: Sender<Event>,
    reclaimed: watch::Receiver<bool>,
}

fn size(rows: u16, cols: u16) -> PtySize {
    PtySize {
        rows: rows.max(1),
        cols: cols.max(1),
        ..Default::default()
    }
}

fn command(launch: &PtyLaunch) -> Result<CommandBuilder, String> {
    if launch.command.trim().is_empty()
        || launch.command.contains('\0')
        || launch.args.iter().any(|arg| arg.contains('\0'))
    {
        return Err("Invalid PTY command or arguments".into());
    }
    let excluded = |key: &str| {
        launch
            .excluded_env
            .iter()
            .any(|name| name.eq_ignore_ascii_case(key))
    };
    let unset_shell = excluded("SHELL");
    if (unset_shell || launch.cwd.is_some()) && launch.command.starts_with('-')
        || unset_shell && launch.command.contains('=')
    {
        return Err("Invalid PTY executable name".into());
    }
    // portable-pty restores SHELL from passwd even after env_clear().
    let program = if unset_shell {
        "/usr/bin/env"
    } else {
        launch.command.as_str()
    };
    let mut cmd = if let Some(cwd) = &launch.cwd {
        if !cwd.is_dir() {
            return Err("Invalid PTY working directory".into());
        }
        // portable-pty silently substitutes HOME for a missing cwd. Fail in the child.
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args([
            "-c",
            r#"cd -P -- "$1" || exit 126; shift; exec "$@""#,
            "minicore-cwd",
        ]);
        cmd.arg(std::path::absolute(cwd).map_err(|_| "Invalid PTY working directory")?);
        cmd.arg(program);
        cmd
    } else {
        CommandBuilder::new(program)
    };
    if unset_shell {
        cmd.args(["-u", "SHELL", &launch.command]);
    }
    cmd.args(&launch.args);
    cmd.env_clear();
    for key in [
        "PATH", "HOME", "LANG", "LC_ALL", "LC_CTYPE", "USER", "SHELL", "TMPDIR",
    ] {
        if !excluded(key)
            && let Some(value) = std::env::var_os(key)
        {
            cmd.env(key, value);
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    Ok(cmd)
}

impl PtySession {
    pub fn spawn(
        key: PanelKey,
        instance_id: PanelInstanceId,
        config_epoch: u64,
        launch: PtyLaunch,
        notify: impl Fn(PtySignal) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let cmd = command(&launch)?;
        let initial = size(launch.rows, launch.cols);
        let pair = native_pty_system()
            .openpty(initial)
            .map_err(|_| "Cannot open PTY")?;
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|_| "Cannot open PTY reader")?;
        let mut writer = pair
            .master
            .take_writer()
            .map_err(|_| "Cannot open PTY writer")?;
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
                let mut master = pair.master;
                let (data, blocks) = mpsc::sync_channel(1);
                let (release, waited) = mpsc::channel::<()>();
                let (finished, io_done) = mpsc::channel();
                let start = || -> Result<_, String> {
                    let tx = events.clone();
                    let gate = input.clone();
                    let written = finished.clone();
                    thread::Builder::new()
                        .spawn(move || {
                            write_input(&mut writer, writes, &gate.open, tx);
                            // UnixMasterWriter::drop writes newline + VEOF. Wait for reap.
                            let _ = waited.recv();
                            drop(writer);
                            let _ = written.send(());
                        })
                        .map_err(|_| "Cannot start PTY writer")?;
                    thread::Builder::new()
                        .spawn(move || {
                            read_output(&mut reader, data, events);
                            drop(reader);
                            let _ = finished.send(());
                        })
                        .map_err(|_| "Cannot start PTY reader")?;
                    pair.slave
                        .spawn_command(cmd)
                        .map_err(|_| "Cannot launch PTY command".into())
                };
                let child = start();
                drop(pair.slave);
                let mut child = match child {
                    Ok(child) => child,
                    Err(error) => {
                        input.close();
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let _ = ready.send(Ok(()));
                let worker = Worker {
                    initial,
                    master: &mut *master,
                    rx,
                    blocks,
                    input: &input,
                    release,
                    io_done,
                };
                let (code, summary, reclaimed) = worker.run(&mut *child, |screen| {
                    if frames.publish(screen) {
                        notify(PtySignal::Dirty {
                            key: key.clone(),
                            instance_id,
                            config_epoch,
                        });
                    }
                });
                drop(master);
                if reclaimed {
                    done.send_replace(true);
                }
                notify(PtySignal::Exited {
                    key,
                    instance_id,
                    config_epoch,
                    code,
                    summary,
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
    pub fn write_bytes(&self, bytes: Vec<u8>) {
        self.input.enqueue(bytes);
    }
    pub fn resize(&self, rows: u16, cols: u16, seq: u64) {
        let _ = self.events.send(Event::Resize(size(rows, cols), seq));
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

fn write_input(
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
                    let _ = events.send(Event::Failed("PTY write failed"));
                    return;
                }
                Ok(n) => remaining = &remaining[n..],
            }
        }
    }
}

fn read_output(reader: &mut dyn Read, data: mpsc::SyncSender<Vec<u8>>, events: Sender<Event>) {
    let mut buffer = [0; 8192];
    let end = loop {
        match reader.read(&mut buffer) {
            Ok(0) => break Event::Eof,
            Ok(n) => {
                if data.send(buffer[..n].to_vec()).is_err() || events.send(Event::Data).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break Event::Failed("PTY read failed"),
        }
    };
    let _ = events.send(end);
}

struct Worker<'a> {
    initial: PtySize,
    master: &'a mut dyn MasterPty,
    rx: Receiver<Event>,
    blocks: Receiver<Vec<u8>>,
    input: &'a Input,
    release: Sender<()>,
    io_done: Receiver<()>,
}

impl Worker<'_> {
    fn run(
        self,
        child: &mut dyn Child,
        publish: impl Fn(&vt100::Screen),
    ) -> (Option<i32>, String, bool) {
        let nz = |n| NonZeroU16::new(n).unwrap();
        let mut parser = vt100::Parser::new(nz(self.initial.rows), nz(self.initial.cols), 1000);
        let mut sequence = None;
        let mut error = None;
        let mut exited = false;
        let group = child.process_id().map(|id| Pid::from_raw(id as i32));
        while self.input.open.load(Ordering::Acquire) {
            match child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) => (),
                Err(_) => {
                    error = Some("PTY status check failed");
                    break;
                }
            }
            match self.rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Event::Data) => parser.process(&self.blocks.recv().unwrap()),
                Ok(Event::Resize(size, seq)) => {
                    if sequence.is_some_and(|last| seq <= last) {
                        continue;
                    }
                    sequence = Some(seq);
                    if self.master.resize(size).is_err() {
                        error = Some("PTY resize failed");
                        break;
                    }
                    parser.set_size(nz(size.rows), nz(size.cols));
                }
                Ok(Event::Scroll(delta)) => {
                    let offset = parser.screen().scrollback().saturating_add_signed(delta);
                    parser.screen_mut().set_scrollback(offset);
                }
                Ok(Event::Eof) => continue,
                Ok(Event::Failed(message)) => {
                    error = Some(message);
                    break;
                }
                Ok(Event::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
            publish(parser.screen());
        }
        self.input.close();
        let result = reap(child, group, exited);
        drop(self.release);
        // A detached descendant may retain the slave indefinitely.
        let deadline = Instant::now() + Duration::from_millis(500);
        let remaining = || deadline.saturating_duration_since(Instant::now());
        // Exit can race the last read. Drain the bounded pipe before Exited.
        let mut changed = false;
        while !remaining().is_zero()
            && let Ok(block) = self.blocks.recv_timeout(remaining())
        {
            parser.process(&block);
            changed = true;
        }
        let clean = (0..2)
            .all(|_| !remaining().is_zero() && self.io_done.recv_timeout(remaining()).is_ok());
        if changed {
            publish(parser.screen());
        }
        for event in self.rx.try_iter() {
            if let Event::Failed(message) = event {
                error = Some(message);
            }
        }
        match result {
            Ok(status) => {
                let code = status.signal().is_none().then(|| status.exit_code() as i32);
                let summary = error
                    .map(str::to_owned)
                    .unwrap_or_else(|| status.to_string());
                (code, summary, clean)
            }
            Err(_) => (None, "PTY wait failed".into(), false),
        }
    }
}

fn reap(child: &mut dyn Child, group: Option<Pid>, mut exited: bool) -> io::Result<ExitStatus> {
    let signal = |sig| group.is_some_and(|pid| killpg(pid, sig) != Err(Errno::ESRCH));
    let mut alive = signal(Some(Signal::SIGTERM));
    let deadline = Instant::now() + Duration::from_millis(300);
    while !exited || alive {
        if !exited {
            exited = matches!(child.try_wait(), Ok(Some(_)));
        }
        if alive {
            alive = signal(None);
        }
        if exited && !alive {
            break;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            if alive {
                signal(Some(Signal::SIGKILL));
            }
            if !exited {
                let _ = child.clone_killer().kill();
            }
            break;
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
    }
    child.wait()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    const TIMEOUT: Duration = Duration::from_secs(10);

    fn python(cwd: &Path, script: &str) -> PtyLaunch {
        PtyLaunch {
            command: "python3".into(),
            args: vec!["-c".into(), script.into()],
            cwd: Some(cwd.into()),
            rows: 8,
            cols: 80,
            excluded_env: Default::default(),
        }
    }

    fn launch(spec: PtyLaunch) -> (PtySession, Receiver<PtySignal>) {
        let (tx, rx) = mpsc::channel();
        let session = PtySession::spawn(
            PanelKey::new("test", "pty"),
            PanelInstanceId(1),
            2,
            spec,
            move |event| {
                let _ = tx.send(event);
            },
        )
        .unwrap();
        (session, rx)
    }

    fn ready(session: &PtySession, rx: &Receiver<PtySignal>) {
        wait_for_text(session, rx, "READY");
    }

    fn wait_for_text(session: &PtySession, rx: &Receiver<PtySignal>, needle: &str) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            assert!(matches!(
                rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                    .unwrap(),
                PtySignal::Dirty { .. }
            ));
            let frame = session.take_latest_snapshot().unwrap();
            let text: String = frame.cells.iter().map(|cell| cell.text.as_str()).collect();
            if text.contains(needle) {
                break;
            }
        }
    }

    fn exited(session: &PtySession, rx: &Receiver<PtySignal>) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let PtySignal::Exited { code, summary, .. } = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                assert_eq!(code, Some(0), "{summary}");
                assert!(*session.reclaimed().borrow());
                break;
            }
        }
    }

    #[test]
    fn input_drops_overflow_and_rejects_late_writes() {
        let (input, writes) = Input::channel();
        for n in 0..80 {
            input.enqueue(vec![n]);
        }
        for n in 0..64 {
            assert_eq!(writes.try_recv().unwrap(), [n]);
        }
        assert_eq!(writes.try_recv(), Err(mpsc::TryRecvError::Empty));
        input.close();
        input.enqueue(vec![99]);
        assert_eq!(writes.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn unix_close_cancels_blocked_large_write() {
        let cwd = tempfile::tempdir().unwrap();
        let (session, rx) = launch(python(
            cwd.path(),
            r#"
import os, select, signal, tty
tty.setraw(0)
def stop(*args):
    with open('received', 'wb') as f:
        while select.select([0], [], [], 0.05)[0]:
            f.write(os.read(0, 4096))
    raise SystemExit(0)
signal.signal(signal.SIGTERM, stop)
print('READY', flush=True)
select.select([0], [], [])
print('PENDING', flush=True)
signal.pause()
"#,
        ));
        ready(&session, &rx);
        session.write_bytes(vec![b'x'; 128 * 1024]);
        wait_for_text(&session, &rx, "PENDING");
        session.request_stop();
        exited(&session, &rx);
        let received = fs::read(cwd.path().join("received")).unwrap();
        assert!((1..128 * 1024).contains(&received.len()));
        assert!(received.iter().all(|&byte| byte == b'x'));
    }

    #[test]
    fn unix_close_kills_child_ignoring_term() {
        let cwd = tempfile::tempdir().unwrap();
        let (session, rx) = launch(python(
            cwd.path(),
            r#"
import signal
signal.signal(signal.SIGTERM, signal.SIG_IGN)
signal.signal(signal.SIGHUP, signal.SIG_IGN)
print('READY', flush=True)
signal.pause()
"#,
        ));
        ready(&session, &rx);
        session.request_stop();
        assert!(matches!(
            rx.recv_timeout(TIMEOUT).unwrap(),
            PtySignal::Exited { code: None, .. }
        ));
        assert!(*session.reclaimed().borrow());
    }

    #[test]
    fn unix_detached_slave_prevents_reclaimed() {
        let cwd = tempfile::tempdir().unwrap();
        let (session, rx) = launch(python(
            cwd.path(),
            r#"
import os, signal
if os.fork() == 0:
    os.setsid()
    signal.alarm(15)
    with open('pid', 'w') as f:
        f.write(str(os.getpid()))
    print('READY', flush=True)
signal.pause()
"#,
        ));
        ready(&session, &rx);
        let pid = fs::read_to_string(cwd.path().join("pid"))
            .unwrap()
            .parse()
            .unwrap();
        session.request_stop();
        let deadline = Instant::now() + TIMEOUT;
        let mut exited = false;
        while Instant::now() < deadline {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(PtySignal::Exited { .. }) => {
                    exited = true;
                    break;
                }
                Ok(PtySignal::Dirty { .. }) => continue,
                Err(_) => break,
            }
        }
        nix::sys::signal::kill(Pid::from_raw(pid), Signal::SIGKILL).unwrap();
        assert!(exited);
        // Linux keeps the master open while a detached descendant holds the
        // slave; macOS delivers master EOF as soon as the session leader exits.
        #[cfg(target_os = "linux")]
        assert!(!*session.reclaimed().borrow());
    }

    #[test]
    fn deleted_cwd_fails_after_command_validation() {
        let cwd = tempfile::tempdir().unwrap();
        let cmd = command(&python(cwd.path(), "raise SystemExit(42)")).unwrap();
        cwd.close().unwrap();
        let pair = native_pty_system().openpty(size(8, 80)).unwrap();
        let mut child = pair.slave.spawn_command(cmd).unwrap();
        // On macOS, a session leader exiting with unread PTY output blocks in
        // ttywait until the master drains or closes.
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut output = Vec::new();
        let _ = reader.read_to_end(&mut output);
        drop(reader);
        drop(pair.master);
        assert_eq!(child.wait().unwrap().exit_code(), 126);
    }

    #[test]
    fn symlink_parent_cwd_uses_physical_directory() {
        let base = tempfile::tempdir().unwrap();
        let real = base.path().join("real");
        let child = real.join("child");
        fs::create_dir_all(&child).unwrap();
        let link = base.path().join("link");
        std::os::unix::fs::symlink(&child, &link).unwrap();
        let cwd = link.join("..");
        let (session, rx) = launch(python(
            &cwd,
            r#"
import os
with open('where', 'w') as f:
    f.write(os.getcwd())
print('READY', flush=True)
"#,
        ));
        exited(&session, &rx);
        let actual = fs::canonicalize(fs::read_to_string(real.join("where")).unwrap()).unwrap();
        assert_eq!(actual, fs::canonicalize(&real).unwrap());
    }

    #[test]
    fn unix_close_does_not_inject_newline_or_eof() {
        let cwd = tempfile::tempdir().unwrap();
        let (session, rx) = launch(python(
            cwd.path(),
            r#"
import os, select, signal, tty
tty.setraw(0)
def stop(*args):
    os.set_blocking(0, False)
    data = os.read(0, 4096) if select.select([0], [], [], 0)[0] else b''
    with open('received', 'wb') as f:
        f.write(data)
    raise SystemExit(0)
signal.signal(signal.SIGTERM, stop)
print('READY', flush=True)
signal.pause()
"#,
        ));
        ready(&session, &rx);
        session.request_stop();
        session.write_bytes(b"late input".to_vec());
        exited(&session, &rx);
        assert!(fs::read(cwd.path().join("received")).unwrap().is_empty());
    }

    #[test]
    fn unix_close_reaps_process_group_grandchildren() {
        let cwd = tempfile::tempdir().unwrap();
        let (session, rx) = launch(python(
            cwd.path(),
            r#"
import signal, subprocess
child = subprocess.Popen(['sleep', '30'])
def stop(*args):
    raise SystemExit(0 if child.wait() == -signal.SIGTERM else 1)
signal.signal(signal.SIGTERM, stop)
with open('pid', 'w') as f:
    f.write(str(child.pid))
print('READY', flush=True)
signal.pause()
"#,
        ));
        ready(&session, &rx);
        let pid = fs::read_to_string(cwd.path().join("pid"))
            .unwrap()
            .parse()
            .unwrap();
        session.request_stop();
        exited(&session, &rx);
        assert_eq!(
            nix::sys::signal::kill(Pid::from_raw(pid), None),
            Err(Errno::ESRCH)
        );
    }

    #[test]
    fn env_excludes_credentials_and_rejects_bad_cwd() {
        let cwd = tempfile::tempdir().unwrap();
        let mut spec = python(
            cwd.path(),
            r#"
import os, sys
ok = not {'HOME','SHELL','USER','API_TOKEN'}.intersection(os.environ)
ok &= os.environ.get('TERM') == 'xterm-256color' and os.environ.get('COLORTERM') == 'truecolor'
sys.exit(0 if ok else 1)
"#,
        );
        spec.excluded_env = ["HoMe", "shELL", "user", "api_token"]
            .map(String::from)
            .into();
        let (session, rx) = launch(spec.clone());
        exited(&session, &rx);
        spec.cwd = Some(cwd.path().join("missing"));
        let result = PtySession::spawn(
            PanelKey::new("test", "pty"),
            PanelInstanceId(1),
            2,
            spec,
            |_| {},
        );
        assert!(matches!(result,Err(message) if message == "Invalid PTY working directory"));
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
