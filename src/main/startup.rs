//! Startup argument/config resolution, terminal event stream, signals,
//! Host shutdown, and initial session selection.

use std::path::{Path, PathBuf};

use crossterm::event::{Event as TermEvent, EventStream};
#[cfg(not(windows))]
use futures_util::StreamExt;
use tokio::sync::mpsc;

use minicore_host_core::{AgentSummary, SessionSummary};
use minicore_host_protocol::{
    AgentId, HostLifecycle, HostShutdownRequest, HostShutdownStrategy, ModelRef, OperationId,
    ReasoningPreference, SessionId, SessionLifecycle, SessionRef,
};
use minicore_tui::cli::{Args, USAGE};
use minicore_tui::config::{self, ConfigDirectory, Launch, Prepared, ThemeKind};
use minicore_tui::host::Hosted;

pub(super) enum Startup {
    Run(Box<LaunchPlan>),
    Exit(i32),
}

pub(super) struct LaunchPlan {
    pub(super) directory: ConfigDirectory,
    pub(super) launch: Launch,
    pub(super) selected_agent: Option<AgentId>,
    pub(super) selected_session: Option<SessionId>,
    pub(super) continue_recent: bool,
    pub(super) model: Option<ModelRef>,
    pub(super) reasoning: Option<ReasoningPreference>,
    pub(super) theme: ThemeKind,
    pub(super) workspace: PathBuf,
}

impl LaunchPlan {
    pub(super) fn resolve() -> Startup {
        let args = match Args::parse(std::env::args().skip(1)) {
            Ok(args) => args,
            Err(error) => {
                eprintln!("{error}\n\n{USAGE}");
                return Startup::Exit(2);
            }
        };
        if args.help {
            print!("{USAGE}");
            return Startup::Exit(0);
        }
        if args.version {
            println!("minicore-tui {}", env!("CARGO_PKG_VERSION"));
            return Startup::Exit(0);
        }
        let directory =
            match ConfigDirectory::resolve(args.config_dir.as_deref(), args.data_root.as_deref()) {
                Ok(directory) => directory,
                Err(error) => {
                    eprintln!("{error}");
                    return Startup::Exit(2);
                }
            };
        let launch = match config::prepare(&directory, args.workspace.as_deref()) {
            Ok(Prepared::Launch(launch)) => *launch,
            Ok(Prepared::FirstRun(message)) => {
                println!("{message}");
                return Startup::Exit(1);
            }
            Err(error) => {
                eprintln!("minicore-tui: {error}");
                return Startup::Exit(2);
            }
        };
        let selected_agent = match args
            .agent_id
            .as_deref()
            .map(str::parse::<AgentId>)
            .transpose()
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("invalid --agent-id: {error}");
                return Startup::Exit(2);
            }
        };
        let selected_session = match args
            .session
            .as_deref()
            .map(str::parse::<SessionId>)
            .transpose()
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("invalid --session: {error}");
                return Startup::Exit(2);
            }
        };
        let model = match args
            .model
            .as_deref()
            .map(str::parse::<ModelRef>)
            .transpose()
        {
            Ok(value) => value,
            Err(error) => {
                eprintln!("invalid --model: {error}");
                return Startup::Exit(2);
            }
        };
        let theme = args
            .theme
            .or(launch.ui.theme)
            .unwrap_or_else(ThemeKind::detect);
        let workspace = match args
            .workspace
            .clone()
            .map(Ok)
            .unwrap_or_else(std::env::current_dir)
            .and_then(std::fs::canonicalize)
        {
            Ok(workspace) => workspace,
            Err(error) => {
                eprintln!("cannot resolve workspace: {error}");
                return Startup::Exit(2);
            }
        };
        if !workspace.is_dir() {
            eprintln!("workspace is not a directory: {}", workspace.display());
            return Startup::Exit(2);
        }
        if workspace.to_str().is_none() {
            eprintln!("workspace must be representable as UTF-8 for native Host configuration");
            return Startup::Exit(2);
        }
        Startup::Run(Box::new(Self {
            directory,
            launch,
            selected_agent,
            selected_session,
            continue_recent: args.continue_recent,
            model,
            reasoning: args.reasoning,
            theme,
            workspace,
        }))
    }
}

pub(super) fn start_terminal_events() -> (
    tokio::task::JoinHandle<()>,
    mpsc::UnboundedReceiver<TermEvent>,
) {
    // Keep stream polling out of the frame loop: it contends with the reader
    // thread's event lock even when no input is ready.
    let (term_tx, term_rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        let mut events = EventStream::new();
        #[cfg(windows)]
        minicore_tui::terminal::input::forward(&mut events, &term_tx).await;
        #[cfg(not(windows))]
        while let Some(event) = events.next().await {
            if let Ok(event) = event
                && term_tx.send(event).is_err()
            {
                break;
            }
        }
    });
    (task, term_rx)
}

pub(super) struct ExitSignals {
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
}

impl ExitSignals {
    pub(super) fn new() -> std::io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            interrupt: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
            #[cfg(unix)]
            terminate: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
        })
    }

    pub(super) async fn recv(&mut self) -> std::io::Result<()> {
        #[cfg(unix)]
        tokio::select! {
            _ = self.interrupt.recv() => Ok(()),
            _ = self.terminate.recv() => Ok(()),
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await
    }
}

pub(super) async fn finish_host(hosted: &mut Hosted) -> Result<(), String> {
    eprintln!("Waiting for accepted Host work and saves; Ctrl+C requests force shutdown.");
    if let Err(error) = hosted.request_shutdown(HostShutdownStrategy::Graceful) {
        minicore_tui::host::diagnostics::host_shutdown_error("request_graceful");
        return Err(error);
    }
    let control = hosted.process_control();
    let mut current = match hosted.snapshot() {
        Ok(snapshot) => snapshot,
        Err(error) => {
            minicore_tui::host::diagnostics::host_shutdown_error("snapshot");
            return Err(error);
        }
    };
    while current.lifecycle != HostLifecycle::Stopped {
        if let Some(fault) = &current.shutdown_fault {
            eprintln!(
                "Host shutdown is blocked: {}; cleanup is incomplete and the Host remains open.",
                minicore_tui::wrap::sanitize(&minicore_tui::fault::summary(fault))
            );
        }
        tokio::select! {
            changed = control.changed(&current) => {
                current = changed.map_err(|fault| {
                    minicore_tui::host::diagnostics::fatal("shutdown_watch", Some(&fault));
                    minicore_tui::fault::details(&fault)
                })?;
            }
            signal = tokio::signal::ctrl_c() => {
                signal.map_err(|error| {
                    minicore_tui::host::diagnostics::terminal_error("shutdown_ctrl_c", error.kind());
                    "cannot listen for an explicit shutdown signal".to_owned()
                })?;
                eprintln!("Force shutdown requested; waiting for Host cancellation, saves and cleanup.");
                control.shutdown(HostShutdownRequest {
                    operation_id: OperationId::new().map_err(|error| error.to_string())?,
                    strategy: HostShutdownStrategy::Force,
                }).map_err(|fault| {
                    minicore_tui::host::diagnostics::fatal("request_force_shutdown", Some(&fault));
                    minicore_tui::fault::details(&fault)
                })?;
                current = hosted.snapshot().inspect_err(|_| {
                    minicore_tui::host::diagnostics::host_shutdown_error("force_snapshot");
                })?;
            }
        }
    }
    hosted.finish_shutdown().await
}

pub(super) fn startup_session(
    agents: &[AgentSummary],
    selected_agent: Option<&AgentId>,
    explicit_agent: Option<&AgentId>,
    requested: Option<&SessionId>,
    continue_recent: bool,
    workspace: &Path,
) -> Result<Option<SessionRef>, String> {
    let sessions = agents.iter().flat_map(|agent| &agent.sessions);
    let selected = if let Some(requested) = requested {
        Some(
            sessions
                .filter(|session| {
                    &session.id == requested
                        && explicit_agent.is_none_or(|agent| &session.agent_id == agent)
                })
                .max_by(|a, b| {
                    a.last_activity_at
                        .cmp(&b.last_activity_at)
                        .then_with(|| b.agent_id.cmp(&a.agent_id))
                })
                .ok_or_else(|| {
                    format!("session {requested} is not available under the selected Host/Agent")
                })?,
        )
    } else if continue_recent {
        pick_recent(sessions, selected_agent, workspace)
    } else if let Some(agent) =
        selected_agent.and_then(|id| agents.iter().find(|agent| &agent.id == id))
    {
        let default = match &agent.default_session_id {
            Some(id) => Some(
                agent
                    .sessions
                    .iter()
                    .find(|session| &session.id == id)
                    .ok_or_else(|| {
                        format!("Agent {} default Session {id} is unavailable", agent.id)
                    })?,
            ),
            None => None,
        };
        // Starting in another project must not resume work in the default
        // Session's directory. Without a match, the first input creates a
        // Session in the startup workspace.
        default
            .filter(|session| {
                session.lifecycle == SessionLifecycle::Open
                    && session.delegated_by.is_none()
                    && session
                        .workspace
                        .as_ref()
                        .is_none_or(|bound| Path::new(&bound.path) == workspace)
            })
            .or_else(|| pick_recent(&agent.sessions, Some(&agent.id), workspace))
    } else {
        None
    };
    Ok(selected.map(|session| SessionRef {
        agent_id: session.agent_id.clone(),
        session_id: session.id.clone(),
    }))
}

pub(super) fn pick_recent<'a>(
    sessions: impl IntoIterator<Item = &'a SessionSummary>,
    agent: Option<&AgentId>,
    workspace: &Path,
) -> Option<&'a SessionSummary> {
    sessions
        .into_iter()
        .filter(|session| agent.is_none_or(|id| &session.agent_id == id))
        .filter(|session| {
            session.lifecycle == SessionLifecycle::Open && session.delegated_by.is_none()
        })
        .filter(|session| {
            session
                .workspace
                .as_ref()
                .is_some_and(|bound| Path::new(&bound.path) == workspace)
        })
        .max_by(|left, right| {
            left.last_activity_at
                .cmp(&right.last_activity_at)
                .then_with(|| left.agent_id.cmp(&right.agent_id))
                .then_with(|| left.id.cmp(&right.id))
        })
}
