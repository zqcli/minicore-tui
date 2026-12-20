//! ConPTY control runs off the UI thread. Its output must be drained even while
//! ResizePseudoConsole or ClosePseudoConsole is waiting for the other pipe end.
use super::{
    PtyLaunch,
    session::{Channels, Event, ExitOutcome, write_input},
};
use minicore_host_core::windows_pty::{Console, cancel_write};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    io::{self, Read},
    num::NonZeroU16,
    sync::{Mutex, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

fn environment(exclusions: &[String]) -> BTreeMap<String, OsString> {
    let mut env = BTreeMap::new();
    for key in [
        "SystemRoot",
        "WINDIR",
        "PATH",
        "PATHEXT",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "COMSPEC",
        "MSYSTEM",
        "LANG",
        "TERM",
        "COLORTERM",
    ] {
        if exclusions.iter().any(|n| n.eq_ignore_ascii_case(key)) {
            continue;
        }
        let value = match key {
            "TERM" => Some(OsString::from("xterm-256color")),
            "COLORTERM" => Some(OsString::from("truecolor")),
            _ => std::env::var_os(key),
        };
        if let Some(value) = value {
            env.insert(key.to_owned(), value);
        }
    }
    env
}

fn drain(mut reader: io::PipeReader, mut consume: impl FnMut(&[u8])) -> io::Result<()> {
    let mut bytes = [0; 8192];
    loop {
        match reader.read(&mut bytes) {
            Ok(0) => return Ok(()),
            Ok(n) => consume(&bytes[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            Err(e) => return Err(e),
        }
    }
}

pub(super) fn run(
    launch: PtyLaunch,
    channels: Channels,
    publish: impl Fn(&vt100::Screen) + Sync,
) -> Result<ExitOutcome, String> {
    let Channels {
        input,
        writes,
        events,
        rx,
        ready,
    } = channels;
    let excluded_before = launch.environment_exclusions();
    let env = environment(&excluded_before);
    let (rows, cols) = super::clamp_size(launch.rows, launch.cols);
    let (console, reader, mut writer) = Console::new(rows, cols)
        .map_err(|e| format!("Cannot create Windows pseudoconsole: {e}"))?;
    let nz = |n| NonZeroU16::new(n).expect("PTY dimensions are nonzero");
    let parser = Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 1000));
    thread::scope(|scope| {
        // Never wait on a bounded data queue here: the consumer could itself
        // be blocked in ConPTY. Only parser and frame publication are serialized.
        let output = thread::Builder::new()
            .spawn_scoped(scope, || {
                let result = drain(reader, |bytes| {
                    let mut parser = parser.lock().unwrap();
                    parser.process(bytes);
                    publish(parser.screen());
                });
                if result.is_err() {
                    let _ = events.send(Event::Failed("ConPTY read failed"));
                }
                result
            })
            .map_err(|_| "Cannot start ConPTY reader")?;
        let gate = input.clone();
        let tx = events.clone();
        let writer = match thread::Builder::new().spawn(move || {
            write_input(&mut writer, writes, &gate.open, tx);
        }) {
            Ok(handle) => handle,
            Err(_) => {
                drop(console);
                return Err("Cannot start ConPTY writer".to_owned());
            }
        };
        let process = launch.verify_exclusions(&excluded_before).and_then(|()| {
            console
                .spawn(&launch.command, &launch.args, launch.cwd.as_deref(), &env)
                .map_err(|e| format!("Cannot launch ConPTY program: {e}"))
        });
        let process = match process {
            Ok(process) => process,
            Err(error) => {
                input.close();
                drop(console);
                let _ = writer.join();
                return Err(error);
            }
        };
        let _ = ready.send(Ok(()));
        let mut sequence = None;
        let mut error = None;
        let mut root_exit = None;
        while input.open.load(Ordering::Acquire) {
            match process.try_wait() {
                Ok(Some(code)) => {
                    root_exit = Some(code);
                    break;
                }
                Ok(None) => (),
                Err(_) => {
                    error = Some("ConPTY process status failed");
                    break;
                }
            }
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(Event::Resize(rows, cols, seq)) => {
                    let (rows, cols) = super::clamp_size(rows, cols);
                    if sequence.is_some_and(|last| seq <= last) {
                        continue;
                    }
                    sequence = Some(seq);
                    if console.resize(rows, cols).is_err() {
                        error = Some("ConPTY resize failed");
                        break;
                    }
                    let mut parser = parser.lock().unwrap();
                    parser.set_size(nz(rows), nz(cols));
                    publish(parser.screen());
                }
                Ok(Event::Scroll(delta)) => {
                    let mut parser = parser.lock().unwrap();
                    let offset = parser.screen().scrollback().saturating_add_signed(delta);
                    parser.screen_mut().set_scrollback(offset);
                    publish(parser.screen());
                }
                Ok(Event::Failed(message)) => {
                    error = Some(message);
                    break;
                }
                Ok(Event::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
        input.close();
        // A write may already be in the kernel. Cancellation is best effort;
        // actual thread completion below, never a cancel request, proves release.
        if !writer.is_finished() && cancel_write(&writer).is_err() {
            error.get_or_insert("ConPTY input cancellation failed");
        }
        let result = process.terminate_and_wait(Instant::now() + Duration::from_secs(1));
        if result.is_err() && root_exit.is_none() {
            root_exit = process.try_wait().ok().flatten();
        }
        drop(process);
        drop(console);
        let written = writer.join().is_ok();
        let drained = matches!(output.join(), Ok(Ok(())));
        for event in rx.try_iter() {
            if let Event::Failed(message) = event {
                error.get_or_insert(message);
            }
        }
        match result {
            Err(e) => Ok(ExitOutcome::new(
                root_exit,
                format!("ConPTY cleanup not confirmed: {e}"),
                true,
                false,
            )),
            Ok(code) if !written || !drained => Ok(ExitOutcome::new(
                Some(code),
                "ConPTY I/O cleanup failed".into(),
                true,
                false,
            )),
            Ok(code) => Ok(ExitOutcome::new(
                Some(code),
                error.unwrap_or("Process exited").into(),
                error.is_some(),
                true,
            )),
        }
    })
}
