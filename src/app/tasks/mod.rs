//! Native Host calls running outside the terminal reducer.

mod catalog;
mod io;
mod session;

use minicore_host::ClientSubscription;
use minicore_host_core::*;
use minicore_host_protocol::*;
use tokio::sync::mpsc;

use super::{App, Msg};
use crate::history::HistoryWindow;

pub use catalog::{
    AgentWait, bootstrap, create_agent, create_session, observe_agent, select_network,
};
#[cfg(test)]
pub(in crate::app) use catalog::{apply_initial_settings, catalogs};
pub use io::{export, update};
pub use session::open;
#[cfg(test)]
pub use session::subscribe_session;
pub(super) use session::{native_session_subscription, output};

pub type Tx = mpsc::Sender<Msg>;
pub const MESSAGE_CAPACITY: usize = 256;
const PAGE: u64 = 60;

#[derive(Debug, Default)]
pub struct Tasks(std::cell::RefCell<Vec<tokio::task::AbortHandle>>);
impl Tasks {
    pub fn spawn(&self, work: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.0.borrow_mut();
        tasks.retain(|task| !task.is_finished());
        tasks.push(tokio::spawn(work).abort_handle());
    }

    pub(super) fn spawn_session(
        &self,
        tx: Tx,
        epoch: u64,
        work: impl Future<Output = SessionOp> + Send + 'static,
    ) {
        self.spawn(async move {
            let _ = tx.send(Msg::Session(epoch, Box::new(work.await))).await;
        });
    }
}
impl Drop for Tasks {
    fn drop(&mut self) {
        for task in self.0.get_mut() {
            task.abort();
        }
    }
}

pub struct Opened {
    pub info: SessionInfo,
    pub state: SessionSnapshot,
    pub history: HistoryWindow,
    pub inputs: InputList,
    pub context: SessionContextSnapshot,
    pub subscription: ClientSubscription,
}

pub enum OutputRead {
    Model(ModelTextSnapshot),
    Tool(ToolTextSnapshot),
}

pub enum SessionOp {
    Preview(u64, Result<Box<SessionRebindPreview>, CallError>),
    Rebound(Result<Box<SessionRebindResult>, CallError>),
    Retired(Result<(), CallError>),
    Reconciled {
        reconciled_operation_id: OperationId,
        result: Result<SessionReconcileResult, CallError>,
    },
    Observed {
        generation: u64,
        event: Box<ObservationEvent>,
    },
    Baseline {
        generation: u64,
        is_resubscribe: bool,
        baseline: SubscribeResult<StateEvent>,
    },
    Subscribe(Result<ClientSubscription, CallError>),
    ObservationEnded {
        generation: u64,
        error: Option<CallError>,
        resync: bool,
    },
    State(Result<SessionSnapshot, CallError>),
    Info(u64, ControllerRevision, Result<SessionInfo, CallError>),
    Inputs(BindingRevision, Result<InputList, CallError>),
    Context(Result<Box<SessionContextSnapshot>, CallError>),
    Workspace {
        revision: ConfigRevision,
        result: Result<WorkspaceSnapshot<minicore_host_core::workspace::StatusResult>, CallError>,
    },
    History {
        generation: u64,
        result: Result<HistoryWindow, crate::history::HistoryError>,
    },
    HistoryReopened(Result<Box<Opened>, String>),
    Older {
        window: HistoryWindow,
        result: Result<Vec<HistoryRecordData>, crate::history::HistoryError>,
    },
    Turn(TurnId, Result<TurnResultSnapshot, CallError>),
    Tool(ToolCallRef, Result<ToolCallSnapshot, CallError>),
    Output {
        source: OutputSource,
        channel: String,
        request_id: u64,
        result: Result<OutputRead, CallError>,
    },
    Mutation {
        binding_revision: BindingRevision,
        label: String,
        result: Result<(), String>,
    },
    Cancelled {
        turn_id: TurnId,
        result: Result<(), String>,
    },
    Answered {
        turn_id: TurnId,
        load_id: LoadId,
        interaction_id: InteractionId,
        result: Result<(), String>,
    },
    Recalled {
        removed: Vec<QueuedInputRecord>,
        error: Option<String>,
    },
    Tree(
        u64,
        super::tree::PageFocus,
        Result<minicore_host_core::SessionTreeData, String>,
    ),
    ChangeFiles(u64, Result<super::diff::DiffFiles, CallError>),
    DiffFile(
        super::diff::DiffQuery,
        Result<Vec<minicore_host_core::workspace::DiffResult>, CallError>,
    ),
}

pub fn operation_id() -> Result<OperationId, String> {
    OperationId::new().map_err(|error| error.to_string())
}
pub fn options() -> CallOptions {
    CallOptions::default()
}

pub(super) fn session_error(target: &SessionRef, error: impl std::fmt::Display) -> String {
    format!(
        "Agent: {}\nSession: {}\n\n{error}",
        target.agent_id, target.session_id
    )
}

impl App {
    pub(super) fn spawn_for(
        &self,
        epoch: u64,
        work: impl Future<Output = SessionOp> + Send + 'static,
    ) {
        self.resident
            .get(epoch)
            .expect("resident task target")
            .tasks
            .spawn_session(self.host.tx.clone(), epoch, work);
    }
    pub(super) fn spawn_msg(&self, work: impl Future<Output = Msg> + Send + 'static) {
        let tx = self.host.tx.clone();
        self.host.tasks.spawn(async move {
            let _ = tx.send(work.await).await;
        });
    }
}
