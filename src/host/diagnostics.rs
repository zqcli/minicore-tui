use std::{io::IsTerminal, path::Path, time::Duration};

use minicore_host_core::{LogLevel, LogOutput, LogSettings};
use minicore_host_protocol::{CallError, Fault};
use minicore_host_runtime::diagnostics::{
    EventData, EventSpec, Guard, Health, Options, Output, Scope,
};
use tracing::Level;

const CLIENT_FATAL: EventSpec = EventSpec {
    level: Level::ERROR,
    scope: Scope::Client,
    component: "tui.client",
    event: "client.fatal_error",
    message: "TUI entered a fatal error state",
    attributes: &["stage", "fault_code", "wait_timeout_ms", "rpc_code"],
};

const CLIENT_TERMINAL_ERROR: EventSpec = EventSpec {
    level: Level::ERROR,
    scope: Scope::Client,
    component: "tui.client",
    event: "client.terminal_error",
    message: "TUI terminal or signal operation failed",
    attributes: &["stage", "io_error_kind"],
};

const CLIENT_SHUTDOWN_ERROR: EventSpec = EventSpec {
    level: Level::ERROR,
    scope: Scope::Client,
    component: "tui.client",
    event: "client.host_shutdown_error",
    message: "TUI failed while waiting for embedded Host shutdown",
    attributes: &["stage"],
};

const CLIENT_OBSERVATION_ERROR: EventSpec = EventSpec {
    level: Level::WARN,
    scope: Scope::Client,
    component: "tui.client",
    event: "client.observation_error",
    message: "TUI observation stream interrupted or requested resync",
    attributes: &[
        "scope_kind",
        "resync",
        "fault_code",
        "wait_timeout_ms",
        "rpc_code",
    ],
};

/// Emit a secret-safe `Scope::Client` fatal diagnostic record. Never logs raw
/// user text, paths, credentials, or error message bodies.
pub fn fatal(stage: &'static str, fault: Option<&Fault>) {
    CLIENT_FATAL.emit(|| {
        let mut data = EventData::default().attribute("stage", stage);
        if let Some(fault) = fault {
            data = data.fault(fault);
        }
        data
    });
}

/// Emit a secret-safe `Scope::Client` fatal record for a failed Host [`CallError`].
pub fn fatal_call_error(stage: &'static str, error: &CallError) {
    CLIENT_FATAL.emit(|| attach_call_error(EventData::default().attribute("stage", stage), error));
}

/// Emit a secret-safe `Scope::Client` terminal/signal I/O failure record.
pub fn terminal_error(stage: &'static str, kind: std::io::ErrorKind) {
    CLIENT_TERMINAL_ERROR.emit(|| {
        EventData::default()
            .attribute("stage", stage)
            .attribute("io_error_kind", format!("{kind:?}"))
    });
}

/// Emit a secret-safe `Scope::Client` Host shutdown failure record.
pub fn host_shutdown_error(stage: &'static str) {
    CLIENT_SHUTDOWN_ERROR.emit(|| EventData::default().attribute("stage", stage));
}

/// Emit a secret-safe `Scope::Client` observation interruption/resync record.
pub fn observation_error(
    scope_kind: &'static str,
    resync: bool,
    fault: Option<&Fault>,
    call_error: Option<&CallError>,
) {
    CLIENT_OBSERVATION_ERROR.emit(|| {
        let mut data = EventData::default()
            .attribute("scope_kind", scope_kind)
            .attribute("resync", resync);
        if let Some(fault) = fault {
            data = data.fault(fault);
        } else if let Some(error) = call_error {
            data = attach_call_error(data, error);
        }
        data
    });
}

fn attach_call_error(mut data: EventData, error: &CallError) -> EventData {
    match error {
        CallError::Business(fault) => data.fault(fault),
        CallError::WaitTimeout { wait_timeout_ms } => data
            .attribute("fault_code", u64::from(error.code()))
            .attribute("wait_timeout_ms", *wait_timeout_ms),
        CallError::Connection { .. } | CallError::Protocol { .. } => {
            data = data.attribute("fault_code", u64::from(error.code()));
            data
        }
        CallError::RpcProtocol { rpc_code, .. } => data
            .attribute("fault_code", u64::from(error.code()))
            .attribute("rpc_code", *rpc_code),
    }
}

pub(super) struct Diagnostics {
    guard: Guard,
}

impl Diagnostics {
    pub(super) fn install(data_root: &Path, settings: LogSettings) -> Result<Self, &'static str> {
        if matches!(&settings.output, LogOutput::Stderr) && std::io::stderr().is_terminal() {
            return Err(
                "diagnostic stderr is connected to the terminal; configure an absolute log file or redirect stderr before starting the full-screen UI",
            );
        }
        validate_output(data_root, &settings.output)?;
        let output = match settings.output {
            LogOutput::Stderr => Output::Stderr,
            LogOutput::File { path } => Output::File(path.into()),
        };
        let options = Options {
            service: "minicore-tui",
            service_version: Some(env!("CARGO_PKG_VERSION")),
            level: match settings.level {
                LogLevel::Error => Level::ERROR,
                LogLevel::Warn => Level::WARN,
                LogLevel::Info => Level::INFO,
                LogLevel::Debug => Level::DEBUG,
                LogLevel::Trace => Level::TRACE,
            },
            output,
        };
        let guard = minicore_host_runtime::diagnostics::install(options)
            .map_err(|_| "cannot initialize configured diagnostics")?;
        Ok(Self { guard })
    }

    pub(super) fn health(&self) -> Health {
        self.guard.health()
    }

    pub(super) fn finish(self) {
        // This bounds diagnostic flushing, never accepted work or persistence.
        let _ = self.guard.shutdown(Duration::from_secs(1));
    }
}

fn validate_output(data_root: &Path, output: &LogOutput) -> Result<(), &'static str> {
    let LogOutput::File { path } = output else {
        return Ok(());
    };
    let root = std::fs::canonicalize(data_root).map_err(|_| "cannot resolve Host data root")?;
    let path = Path::new(path);
    let resolved = match std::fs::symlink_metadata(path) {
        Ok(_) => std::fs::canonicalize(path).map_err(|_| "cannot resolve diagnostic output")?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .ok_or("cannot resolve diagnostic output parent")?;
            let name = path
                .file_name()
                .ok_or("cannot resolve diagnostic output file")?;
            std::fs::canonicalize(parent)
                .map_err(|_| "cannot resolve diagnostic output parent")?
                .join(name)
        }
        Err(_) => return Err("cannot inspect diagnostic output"),
    };
    // Diagnostics may never append into Host metadata or Session history.
    if resolved == root.join("host.json")
        || resolved.starts_with(root.join("agents"))
        || resolved.starts_with(root.join("sessions"))
    {
        return Err("diagnostic output conflicts with Host business storage");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostic_append_cannot_target_host_records_or_session_history() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir_all(root.join("agents")).unwrap();
        std::fs::create_dir_all(root.join("sessions").join("s")).unwrap();
        for path in [
            root.join("host.json"),
            root.join("agents/a.json"),
            root.join("sessions/s/history.jsonl"),
        ] {
            assert_eq!(
                validate_output(
                    root,
                    &LogOutput::File {
                        path: path.to_string_lossy().into()
                    }
                ),
                Err("diagnostic output conflicts with Host business storage")
            );
        }
        assert!(
            validate_output(
                root,
                &LogOutput::File {
                    path: root.join("diagnostics.jsonl").to_string_lossy().into()
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn client_scope_diagnostics_emit_metadata_without_message_body() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("client-diag.jsonl");
        let (dispatch, guard) = minicore_host_runtime::diagnostics::prepare(Options {
            service: "minicore-tui",
            service_version: Some("test"),
            level: Level::WARN,
            output: Output::File(file.clone()),
        })
        .unwrap();
        let fault = Fault::new(
            minicore_host_protocol::FaultKind::HostObservationResyncRequired,
            "PRIVATE-BODY-MUST-NOT-LEAK",
        )
        .with_diagnostic_id("d_client01");
        tracing::dispatcher::with_default(&dispatch, || {
            fatal_call_error("host_observation_start", &CallError::Business(fault));
            terminal_error("draw", std::io::ErrorKind::BrokenPipe);
        });
        let _ = guard.shutdown(Duration::from_secs(1));

        let raw = std::fs::read_to_string(&file).unwrap();
        assert!(!raw.contains("PRIVATE-BODY-MUST-NOT-LEAK"));
        let rows: Vec<serde_json::Value> = raw
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["scope"], "CLIENT");
        assert_eq!(rows[0]["event"], "client.fatal_error");
        assert_eq!(rows[0]["fault_code"], 1503);
        assert_eq!(rows[0]["diagnostic_id"], "d_client01");
        assert_eq!(rows[0]["attributes"]["stage"], "host_observation_start");
        assert_eq!(rows[1]["scope"], "CLIENT");
        assert_eq!(rows[1]["event"], "client.terminal_error");
        assert_eq!(rows[1]["attributes"]["stage"], "draw");
        assert_eq!(rows[1]["attributes"]["io_error_kind"], "BrokenPipe");
    }
}
