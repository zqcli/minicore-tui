//! Process entry point: prepare a persistent Host and run the terminal loop.

#[path = "main/startup.rs"]
mod startup;

#[cfg(test)]
use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::Event as TermEvent;
#[cfg(test)]
use minicore_host_core::SessionSummary;
#[cfg(test)]
use minicore_host_protocol::{AgentId, SessionId};
use tokio::sync::mpsc;

use minicore_tui::app::{App, Msg};
use minicore_tui::host::Hosted;
use minicore_tui::terminal;

use startup::{
    ExitSignals, LaunchPlan, Startup, checked_session, finish_host, pick_recent,
    start_terminal_events,
};

/// Frame cap: coalesce bursts instead of drawing on every event.
const FRAME: Duration = Duration::from_millis(16);
/// Clock while the Working line or a card animates: one spinner frame.
const TICK: Duration = minicore_tui::ui::status::SPINNER_FRAME;

/// What made a frame necessary; the order indexes `Frames::draws`.
#[derive(Clone, Copy)]
enum Cause {
    Tick,
    Event,
    Key,
    Mouse,
    Resize,
}

const CAUSES: [&str; 5] = ["tick", "event", "key", "mouse", "resize"];

/// The frames wanted since the last draw, and, under `MINICORE_TUI_PERF_STATS`,
/// how many draws each cause led to and how long they took.
struct Frames {
    pending: u8,
    draws: [u64; CAUSES.len()],
    elapsed: Vec<Duration>,
    report: bool,
}

impl Frames {
    fn new() -> Self {
        Self {
            pending: 1 << Cause::Event as u8,
            draws: [0; CAUSES.len()],
            elapsed: Vec::new(),
            report: std::env::var_os("MINICORE_TUI_PERF_STATS").is_some(),
        }
    }

    fn mark(&mut self, cause: Cause) {
        self.pending |= 1 << cause as u8;
    }

    fn wanted(&self) -> bool {
        self.pending != 0
    }

    fn drawn(&mut self, elapsed: Duration) {
        for (cause, count) in self.draws.iter_mut().enumerate() {
            *count += u64::from(self.pending >> cause & 1);
        }
        self.pending = 0;
        if self.report {
            self.elapsed.push(elapsed);
        }
    }

    fn print(&mut self, app: &App) {
        if !self.report {
            return;
        }
        let causes: Vec<String> = CAUSES
            .iter()
            .zip(self.draws)
            .map(|(name, count)| format!("{name}={count}"))
            .collect();
        self.elapsed.sort();
        let at = |p: f64| {
            let last = self.elapsed.len().saturating_sub(1);
            self.elapsed
                .get((last as f64 * p) as usize)
                .map_or(0, Duration::as_micros)
        };
        let layout = &app.view.layout.stats;
        let rss = std::fs::read_to_string("/proc/self/statm")
            .ok()
            .and_then(|statm| statm.split(' ').nth(1)?.parse::<u64>().ok())
            .map_or(0, |pages| pages * 4);
        eprintln!(
            "draws {{{}}} total={} draw_us p50={} p95={} max={} blocks_rendered={} rows_rendered={} prepare_us_max={} rss_kb={rss}",
            causes.join(","),
            self.elapsed.len(),
            at(0.5),
            at(0.95),
            at(1.0),
            layout.blocks_rendered,
            layout.rows_rendered,
            layout.prepare_max.as_micros(),
        );
    }
}

fn main() -> std::process::ExitCode {
    std::panic::set_hook(Box::new(|_| {
        eprintln!("minicore-tui: internal failure; controlled Host shutdown is not established");
    }));
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => {
            eprintln!("minicore-tui: cannot initialize the execution runtime");
            return std::process::ExitCode::FAILURE;
        }
    };
    let code = runtime.block_on(run());
    runtime.shutdown_background();
    std::process::ExitCode::from(code as u8)
}

async fn run() -> i32 {
    let LaunchPlan {
        directory,
        launch,
        selected_agent,
        selected_session,
        continue_recent,
        model,
        reasoning,
        theme,
        workspace,
    } = match LaunchPlan::resolve() {
        Startup::Run(plan) => *plan,
        Startup::Exit(code) => return code,
    };
    let mut signals = match ExitSignals::new() {
        Ok(signals) => signals,
        Err(error) => {
            eprintln!("cannot initialize shutdown signals: {error}");
            return 1;
        }
    };
    let mut hosted = match Hosted::open(&launch).await {
        Ok(hosted) => hosted,
        Err(error) => {
            eprintln!("minicore-tui: {error}");
            return 2;
        }
    };
    let client = hosted.client();
    let mut requested = if let Some(id) = selected_session {
        let result = client
            .session(id)
            .info(Default::default())
            .await
            .map_err(|error| minicore_tui::fault::call_error_details(&error))
            .and_then(|info| checked_session(info.id, info.agent_id, selected_agent.as_ref()));
        match result {
            Ok(target) => Some(target),
            Err(error) => {
                eprintln!("minicore-tui: {error}");
                if let Err(error) = finish_host(&mut hosted).await {
                    eprintln!("minicore-tui: {error}");
                }
                return 2;
            }
        }
    } else {
        None
    };
    let (msg_tx, mut msg_rx) = mpsc::channel::<Msg>(minicore_tui::app::MESSAGE_CAPACITY);

    terminal::install_panic_hook();
    let mut guard = match terminal::Guard::enter() {
        Ok(guard) => guard,
        Err(error) => {
            minicore_tui::host::diagnostics::terminal_error("setup", error.kind());
            eprintln!("terminal setup failed: {error}");
            if let Err(error) = finish_host(&mut hosted).await {
                eprintln!("minicore-tui: {error}");
            }
            return 1;
        }
    };

    let mut app = App::new(client.clone(), msg_tx.clone(), workspace.clone());
    app.catalog.launch = minicore_tui::app::LaunchSettings {
        web_search: None,
        model,
        reasoning,
    };
    app.catalog.selected_agent = selected_agent.clone();
    app.view.set_theme(theme);
    app.feedback.notifier.bell = launch.ui.bell;
    app.dock.editor = launch.ui.editor;
    app.host.remote_config = launch.remote;
    app.composer = minicore_tui::app::composer::Composer::with_history(
        minicore_tui::prompt_history::load(&directory.history_file()),
    );
    app.host.config_directory = Some(directory);

    let boot = {
        let client = client.clone();
        let tx = msg_tx.clone();
        let selected = selected_agent.clone();
        tokio::spawn(async move { minicore_tui::app::bootstrap(client, tx, selected).await })
    };
    let (mut terminal_events, mut term_rx) = start_terminal_events();
    let mut frames = Frames::new();
    let mut next_frame = tokio::time::Instant::now();
    let mut next_tick = tokio::time::Instant::now() + TICK;
    let mut startup = true;
    let mut failed = None;

    loop {
        let base_wake = if app.animating() {
            Some(next_tick)
        } else {
            app.next_expiry()
        };
        let wake = match (base_wake, app.next_drag_scroll_at()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        tokio::select! {
            signal = signals.recv() => {
                if let Err(error) = signal {
                    minicore_tui::host::diagnostics::terminal_error("signal", error.kind());
                    failed = Some(format!("shutdown signal failed: {error}"));
                }
                app.feedback.quit = true;
            }
            Some(message) = msg_rx.recv() => {
                if app.on_msg(message) {
                    frames.mark(Cause::Event);
                }
            }
            maybe_event = term_rx.recv() => {
                match maybe_event {
                    Some(TermEvent::Key(key)) => {
                        if !key.is_release() {
                            if let Some(action) = app.on_key(key) {
                                app.on_action(action);
                            }
                            frames.mark(Cause::Key);
                        }
                    }
                    Some(TermEvent::Mouse(mouse)) => {
                        if app.on_mouse(mouse) {
                            frames.mark(Cause::Mouse);
                        }
                    }
                    Some(TermEvent::Paste(text)) => {
                        app.on_paste(&text);
                        frames.mark(Cause::Key);
                    }
                    Some(TermEvent::Resize(_, _)) => frames.mark(Cause::Resize),
                    // The stream ended: the terminal is gone.
                    None => app.feedback.quit = true,
                    _ => {}
                }
            }
            _ = tokio::time::sleep_until(wake.unwrap_or(next_tick)), if wake.is_some() => {
                app.tick();
                next_tick = tokio::time::Instant::now() + TICK;
                frames.mark(Cause::Tick);
            }
            // Frame pacing exists to wait out the rest of a frame, never to
            // block an idle loop: with nothing to draw this branch must not be
            // armed, or an already-expired deadline would spin the loop.
            _ = tokio::time::sleep_until(next_frame), if frames.wanted() => {}
        }

        // Ctrl+G delegates the draft to an external editor. The terminal is the
        // loop's, so the reducer only files the request.
        if let Some(draft) = app.take_edit_request() {
            let result = match app.editor_command() {
                Ok(command) => {
                    // Await cancellation so EventStream is dropped before the child
                    // owns stdin. Merely ignoring forwarded events keeps reading it.
                    terminal_events.abort();
                    let _ = (&mut terminal_events).await;
                    let result =
                        minicore_tui::editor::edit_in_terminal(&mut guard, &command, &draft).await;
                    (terminal_events, term_rx) = start_terminal_events();
                    result
                }
                Err(error) => Err(error),
            };
            let edited = match result {
                Ok(text) => text,
                Err(error) => {
                    app.notice(minicore_tui::app::NoticeLevel::Error, error);
                    // A failed editor must not cost the user what they typed.
                    draft
                }
            };
            app.on_msg(Msg::DraftEdited(edited));
            frames.mark(Cause::Event);
        }

        if app.feedback.ready && startup {
            startup = false;
            let target = if continue_recent {
                pick_recent(
                    app.catalog.agents.iter().flat_map(|agent| &agent.sessions),
                    app.catalog.selected_agent.as_ref(),
                    &workspace,
                )
                .map(|session| minicore_host_protocol::SessionRef {
                    agent_id: session.agent_id.clone(),
                    session_id: session.id.clone(),
                })
            } else {
                requested.take()
            };
            if let Some(target) = target {
                app.open_session(target);
                frames.mark(Cause::Event);
            }
        }

        if frames.wanted() && tokio::time::Instant::now() >= next_frame {
            let started = Instant::now();
            if guard.is_active()
                && let Err(error) = guard.draw(|frame| minicore_tui::ui::draw(frame, &mut app))
            {
                minicore_tui::host::diagnostics::terminal_error("draw", error.kind());
                failed = Some(format!("draw failed: {error}"));
                break;
            }
            app.sync_pty_viewport();
            app.sync_terminal();
            frames.drawn(started.elapsed());
            next_frame = tokio::time::Instant::now() + FRAME;
        }
        if app.feedback.quit {
            // A quit signal can arrive before a pending frame's deadline.
            app.sync_terminal();
            break;
        }
    }

    terminal_events.abort();
    boot.abort();
    let _ = terminal_events.await;
    let _ = boot.await;
    if let Err(error) = app.shutdown_panels().await {
        failed.get_or_insert(error);
    }
    if let Err(error) = guard.restore() {
        minicore_tui::host::diagnostics::terminal_error("restore", error.kind());
        failed = Some(format!("terminal restoration failed: {error}"));
    }
    msg_rx.close();
    app.host.local_files.finish().await;
    frames.print(&app);
    print!("{}", app.exit_output());
    drop(app);
    drop(msg_rx);
    drop(msg_tx);
    if let Err(error) = finish_host(&mut hosted).await {
        failed = Some(error);
    }
    if let Some(error) = failed {
        eprintln!("minicore-tui: {error}");
        return 1;
    }
    0
}

#[cfg(test)]
#[path = "main/tests.rs"]
mod tests;
