//! Real ConPTY sessions using this test executable and a fixed cmd.exe smoke test.
use super::{PanelInstanceId, PanelKey, PtyLaunch, PtySession, PtySignal, PtySnapshot};
use std::{
    env,
    fs::{File, TryLockError},
    io::{self, IsTerminal, Read},
    path::Path,
    process::{self, Command},
    sync::mpsc,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(20);
const ARG: &str = r#"中文 路径\"quoted" & %PATH%\"#;

fn args(role: &str) -> Vec<String> {
    // --skip takes a literal filter, so libtest accepts our extra argv verbatim.
    [
        "--exact",
        "pty::windows_tests::fixture",
        "--ignored",
        "--nocapture",
        "--skip",
        ARG,
        "--skip",
        role,
    ]
    .map(String::from)
    .into()
}

#[test]
#[ignore = "invoked as a child by the ConPTY tests"]
fn fixture() {
    let argv: Vec<_> = env::args().skip(1).collect();
    if !argv.iter().any(|arg| arg == ARG) {
        return; // A direct cargo test -- --ignored must not touch the console.
    }
    assert!(Path::new("gate").is_file());
    if argv == args("tree-root") {
        let status = Command::new(env::current_exe().unwrap())
            .args(args("tree-leaf"))
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    assert!(io::stdin().is_terminal() && io::stdout().is_terminal());
    assert!(env::var_os("PATH").is_none());
    assert_eq!(env::var("TERM").unwrap(), "xterm-256color");
    assert_eq!(env::var("COLORTERM").unwrap(), "truecolor");
    assert_eq!(crossterm::terminal::size().unwrap(), (80, 24));
    // No echo: the unread tail of the large write cannot scroll PENDING away.
    crossterm::terminal::enable_raw_mode().unwrap();
    println!("\nREADY");
    if argv == args("interactive") {
        // ConPTY applies resizes asynchronously. Window input events may be
        // disabled, so also recheck the actual viewport on poll timeouts.
        let deadline = Instant::now() + TIMEOUT;
        while crossterm::terminal::size().unwrap() != (100, 30) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "ConPTY did not resize");
            if crossterm::event::poll(left.min(Duration::from_millis(200))).unwrap() {
                crossterm::event::read().unwrap();
            }
        }
        println!("RESIZED");
    }
    let mut prefix = [0; 2];
    io::stdin().read_exact(&mut prefix).unwrap();
    assert_eq!(&prefix, b"go");
    if argv == args("tree-leaf") {
        let held = File::open("leaf").unwrap();
        held.lock().unwrap();
        println!("PENDING");
        // Stay alive without consuming any more stdin. The test owns this gate
        // until after checking reclamation, even if the tree escaped the job.
        File::open("gate").unwrap().lock().unwrap();
    } else {
        assert_eq!(argv, args("interactive"));
        assert_eq!(crossterm::terminal::size().unwrap(), (100, 30));
        println!("收到输入");
        process::exit(17);
    }
}

fn spec(cwd: &Path, role: &str) -> PtyLaunch {
    PtyLaunch {
        command: env::current_exe()
            .unwrap()
            .into_os_string()
            .into_string()
            .unwrap(),
        args: args(role),
        cwd: Some(cwd.into()),
        rows: 24,
        cols: 80,
        exclusions: super::test_exclusions(&["pAtH"]),
        hook: None,
    }
}

struct Panel {
    session: PtySession,
    rx: mpsc::Receiver<PtySignal>,
    _gate: File,
    cwd: tempfile::TempDir,
}

impl Panel {
    fn launch(launch: impl FnOnce(&Path) -> PtyLaunch) -> Self {
        let cwd = tempfile::Builder::new()
            .prefix("终端 测试 ")
            .tempdir()
            .unwrap();
        let gate = File::create(cwd.path().join("gate")).unwrap();
        gate.lock().unwrap();
        let (tx, rx) = mpsc::channel();
        let session = PtySession::spawn(
            PanelKey::new("test", "pty"),
            PanelInstanceId(7),
            9,
            launch(cwd.path()),
            move |signal| {
                let _ = tx.send(signal);
            },
        )
        .unwrap();
        Self {
            session,
            rx,
            _gate: gate,
            cwd,
        }
    }

    fn next(&self, deadline: Instant) -> PtySignal {
        self.rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
    }

    fn wait_for(&self, needle: &str, size: (u16, u16)) {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let event = self.next(deadline);
            assert!(matches!(event, PtySignal::Dirty { .. }), "{event:?}");
            let frame = self.session.take_latest_snapshot().unwrap();
            if (frame.rows, frame.cols) == size && screen_text(&frame).contains(needle) {
                return;
            }
        }
    }

    fn exit(&self) -> Option<i32> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let PtySignal::Exited {
                key,
                instance_id,
                config_epoch,
                code,
                clean,
                summary,
            } = self.next(deadline)
            {
                assert_eq!(key, PanelKey::new("test", "pty"));
                assert_eq!(instance_id, PanelInstanceId(7));
                assert_eq!(config_epoch, 9);
                assert_eq!(clean, code == Some(0), "{summary}");
                assert!(*self.session.reclaimed().borrow(), "{summary}");
                return code;
            }
        }
    }
}

fn screen_text(frame: &PtySnapshot) -> String {
    frame.cells.iter().map(|cell| cell.text.as_str()).collect()
}

#[test]
fn conpty_bare_cmd_preserves_final_frame_after_exit() {
    let panel = Panel::launch(|cwd| PtyLaunch {
        command: "cmd.exe".into(),
        args: ["/d", "/c", "echo", "CONPTY_FINAL"]
            .map(String::from)
            .into(),
        cwd: Some(cwd.into()),
        rows: 24,
        cols: 80,
        exclusions: Default::default(),
        hook: None,
    });
    assert_eq!(panel.exit(), Some(0));
    let last = panel.session.take_latest_snapshot().unwrap();
    assert!(screen_text(&last).contains("CONPTY_FINAL"));
}

#[test]
fn conpty_unicode_cwd_argv_env_resize_io_and_exit() {
    let panel = Panel::launch(|cwd| spec(cwd, "interactive"));
    panel.wait_for("READY", (24, 80));
    panel.session.resize(30, 100, 2);
    panel.session.resize(12, 40, 1);
    panel.wait_for("RESIZED", (30, 100));
    panel.session.write_bytes(b"go".to_vec()).unwrap();
    panel.wait_for("收到输入", (30, 100));
    assert_eq!(panel.exit(), Some(17));
}

#[test]
fn conpty_repeated_stop_with_large_input_reclaims_descendant() {
    let panel = Panel::launch(|cwd| spec(cwd, "tree-root"));
    panel.wait_for("READY", (24, 80));
    let leaf = File::create_new(panel.cwd.path().join("leaf")).unwrap();
    let mut input = b"go".to_vec();
    input.resize(512 * 1024, b'x');
    panel.session.write_bytes(input).unwrap();
    panel.wait_for("PENDING", (24, 80));
    assert!(matches!(leaf.try_lock(), Err(TryLockError::WouldBlock)));
    panel.session.request_stop();
    panel.session.request_stop();
    panel.session.write_bytes(b"late\r".to_vec()).unwrap_err();
    panel.exit();
    leaf.try_lock().expect("descendant still holds its lock");
}

#[test]
fn conpty_rejects_missing_cwd() {
    let cwd = tempfile::tempdir().unwrap();
    let result = PtySession::spawn(
        PanelKey::new("test", "pty"),
        PanelInstanceId(7),
        9,
        spec(&cwd.path().join("missing"), "interactive"),
        |_| {},
    );
    assert!(result.is_err());
}
