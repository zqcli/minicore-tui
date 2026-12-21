//! A terminal projection of one explicitly addressed Host Session.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use minicore_host::SessionClient;
use minicore_host_core::{
    InteractionRequestData, PendingInteractionData, SessionContextSnapshot, SessionInfo,
    SessionSnapshot, TurnStateData,
};
use minicore_host_protocol::*;

use super::{Scroll, composer::Entry, tasks::Tasks};
use crate::history::HistoryWindow;
use crate::transcript::{Block, Transcript};

pub const ARM_AFTER: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefreshGate {
    pub loading: bool,
    pub due: bool,
}

impl RefreshGate {
    pub fn begin(&mut self) -> bool {
        if self.loading {
            self.due = true;
            return false;
        }
        self.loading = true;
        self.due = false;
        true
    }

    pub fn finish(&mut self) -> bool {
        self.loading = false;
        std::mem::take(&mut self.due)
    }

    pub fn clear(&mut self) {
        self.due = false;
    }
}

pub(crate) struct TurnDelivery {
    pub position: u64,
    pub turn_id: TurnId,
    pub state: RemoteDeliveryState,
}

pub struct Session {
    pub info: SessionInfo,
    pub pending_reconcile: Option<(HostIncarnation, OperationId)>,
    pub pending_bootstrap_fit: Option<BootstrapFitPolicy>,
    pub pending_history_scope: Option<HistoryScope>,
    pub(crate) last_external_delivery: Option<TurnDelivery>,
    pub(super) binding_pending: bool,
    pub(super) preview_generation: u64,
    pub(super) info_generation: u64,
    pub epoch: u64,
    pub client: SessionClient,
    pub state: SessionSnapshot,
    pub transcript: Transcript,
    pub history: HistoryWindow,
    /// Catch-up advances independently of the backward cursor's fixed window.
    pub history_upper_bound: u64,
    pub loading_older: bool,
    pub jump_to_top: bool,
    pub history_gate: RefreshGate,
    pub live: Option<LiveTurn>,
    pub queue: Option<InputList>,
    pub inputs_gate: RefreshGate,
    pub context: Option<SessionContextSnapshot>,
    pub reported_compaction: Option<String>,
    pub context_gate: RefreshGate,
    pub branch: Option<String>,
    pub(super) workspace_gate: RefreshGate,
    pub interaction: Option<PendingInteraction>,
    pub armed_at: tokio::time::Instant,
    pub draft: Entry,
    pub returned: Vec<String>,
    pub unseen: bool,
    pub scroll: Scroll,
    pub observation_error: Option<String>,
    pub subscription_generation: u64,
    pub(super) subscription_loading: bool,
    pub(super) subscription_task: Option<tokio::task::AbortHandle>,
    pub(super) tasks: Tasks,
    pub(super) outputs: Vec<super::control::OutputChannel>,
    pub(super) closed_outputs: Vec<OutputPosition>,
    pub(super) pending_tool_outputs: Option<(u64, Vec<(OutputPosition, bool)>)>,
    pub(super) completed: HashSet<TurnId>,
    pub(super) turn_reads: HashSet<TurnId>,
    pub(super) tool_reads: HashSet<ToolCallRef>,
    pub(super) failed_turn_reads: HashMap<TurnId, String>,
    pub(super) failed_tool_reads: HashMap<ToolCallRef, String>,
    pub(super) turn_revisions: HashMap<TurnId, (Option<LoadId>, u64)>,
    pub(super) tool_revisions: HashMap<ToolCallRef, (Option<LoadId>, u64, bool)>,
}

pub(super) fn is_session_unavailable(error: &CallError) -> bool {
    matches!(
        error,
        CallError::Business(fault)
            if matches!(
                fault.kind(),
                Some(FaultKind::AgentSessionNotFound | FaultKind::HostAgentNotFound)
            )
    )
}

impl Session {
    pub(super) fn clear_read_error(&mut self, recovered: Option<String>) {
        if recovered.is_some() && self.observation_error == recovered {
            self.observation_error = self
                .failed_turn_reads
                .values()
                .chain(self.failed_tool_reads.values())
                .next()
                .cloned();
        }
    }

    pub(super) fn read_error(&self, error: &CallError) -> Option<String> {
        (!(self.is_closing_or_closed_memory() && is_session_unavailable(error)))
            .then(|| crate::fault::call_error_details(error))
    }

    pub(super) fn history_error(&self, error: &crate::history::HistoryError) -> Option<String> {
        match error {
            crate::history::HistoryError::Host(call) => self.read_error(call),
            _ => Some(crate::fault::history_error_details(error)),
        }
    }
}

pub struct LiveTurn {
    pub turn_id: TurnId,
    pub load_id: Option<LoadId>,
    pub state: TurnStateData,
    pub started: tokio::time::Instant,
    pub bound_at: Option<Timestamp>,
    pub running_tool: Option<String>,
    pub running_search: Option<String>,
    pub interrupting: bool,
}

pub struct PendingInteraction {
    pub data: PendingInteractionData,
    pub turn_id: TurnId,
    pub load_id: LoadId,
    pub selected: usize,
    pub review_page: usize,
    pub submitted: bool,
}

impl PendingInteraction {
    pub fn request(&self) -> &InteractionRequestData {
        &self.data.request
    }
    pub fn tool_name(&self) -> &str {
        &self.data.name
    }
    pub fn tool_call_id(&self) -> &ToolCallId {
        &self.data.tool_call_id
    }
    pub fn options(&self) -> Vec<&str> {
        let InteractionRequestData::Approval { .. } = &self.data.request;
        vec!["Allow once", "Deny"]
    }
    pub fn prompt(&self) -> &str {
        let InteractionRequestData::Approval { prompt, .. } = &self.data.request;
        prompt
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveStatus {
    Idle,
    Running,
    Approval,
    Compacting,
}

impl Session {
    pub fn binding_revision(&self) -> BindingRevision {
        self.state.binding_revision
    }
    pub(super) fn take_draft(&mut self) -> Entry {
        std::mem::take(&mut self.draft).with_returned(std::mem::take(&mut self.returned))
    }

    pub fn new(
        info: SessionInfo,
        state: SessionSnapshot,
        epoch: u64,
        client: SessionClient,
        history: HistoryWindow,
    ) -> Self {
        let mut session = Self {
            pending_reconcile: info
                .pending_reconcile_operation_id
                .clone()
                .or_else(|| state.data.pending_reconcile_operation_id.clone())
                .map(|id| (state.host_incarnation.clone(), id)),
            info_generation: 0,
            pending_bootstrap_fit: None,
            pending_history_scope: None,
            last_external_delivery: None,
            binding_pending: false,
            preview_generation: 0,
            info,
            state,
            epoch,
            client,
            transcript: Transcript::default(),
            history_upper_bound: history.upper_bound,
            history,
            loading_older: false,
            jump_to_top: false,
            history_gate: RefreshGate::default(),
            live: None,
            queue: None,
            inputs_gate: RefreshGate::default(),
            context: None,
            reported_compaction: None,
            context_gate: RefreshGate::default(),
            branch: None,
            workspace_gate: RefreshGate::default(),
            interaction: None,
            armed_at: tokio::time::Instant::now(),
            draft: Entry::default(),
            returned: Vec::new(),
            unseen: false,
            scroll: Scroll::Follow,
            observation_error: None,
            subscription_generation: 0,
            subscription_loading: false,
            subscription_task: None,
            tasks: Tasks::default(),
            outputs: Vec::new(),
            closed_outputs: Vec::new(),
            pending_tool_outputs: None,
            completed: HashSet::new(),
            turn_reads: HashSet::new(),
            tool_reads: HashSet::new(),
            failed_turn_reads: HashMap::new(),
            failed_tool_reads: HashMap::new(),
            turn_revisions: HashMap::new(),
            tool_revisions: HashMap::new(),
        };
        session.merge_state_origin();
        session.sync_interaction();
        session
    }
    pub fn address(&self) -> SessionRef {
        SessionRef {
            agent_id: self.info.agent_id.clone(),
            session_id: self.info.id.clone(),
        }
    }
    pub fn paused(&self) -> bool {
        self.state.data.scheduling == Scheduling::Paused
    }
    pub fn is_reclaimed_memory(&self) -> bool {
        self.info.mode == StorageMode::Memory
            && self.state.data.lifecycle == SessionLifecycle::Closed
    }
    pub fn is_closing_or_closed_memory(&self) -> bool {
        self.info.mode == StorageMode::Memory && self.state.data.lifecycle != SessionLifecycle::Open
    }
    pub fn is_busy(&self) -> bool {
        self.state.data.active_turn_id.is_some() || self.state.data.owned_work.preparing
    }
    /// True when an active Turn has reached a safe paused step boundary in Host
    /// (`scheduling == Paused` and `live.state.phase == None`).
    pub fn is_paused_at_boundary(&self) -> bool {
        self.paused()
            && self.state.data.active_turn_id.is_some()
            && !self.state.data.owned_work.preparing
            && self.live.as_ref().is_some_and(|live| {
                !live.interrupting
                    && live.state.state == TurnState::Running
                    && live.state.phase.is_none()
            })
    }
    /// True when this session's active Turn is passively blocked only on
    /// `agent(wait)` (so background tasks are doing the work while the main
    /// conversation is ready to wake immediately on user input).
    pub fn waiting_on_tasks(&self) -> Option<crate::transcript::WaitingOnTasks> {
        if self.interaction.is_some()
            || self.compacting()
            || self.paused()
            || self.state.data.owned_work.preparing
        {
            return None;
        }
        let turn_id = self.state.data.active_turn_id.as_ref()?;
        let live = self.live.as_ref()?;
        if live.interrupting || live.state.state != TurnState::Running {
            return None;
        }
        self.transcript.waiting_on_tasks(turn_id)
    }
    pub fn compacting(&self) -> bool {
        self.state
            .data
            .owned_work
            .compaction
            .as_ref()
            .is_some_and(|activity| !activity.state.finished())
    }
    /// Authoritative unified lifecycle status from Host (Main and Subagent alike).
    pub fn status(&self) -> SessionStatus {
        self.state.data.status
    }
    /// Orthogonal outcome of the most recently settled Turn, if any.
    pub fn last_outcome(&self) -> Option<TurnOutcome> {
        self.state.data.last_outcome
    }
    pub fn live_status(&self) -> LiveStatus {
        match self.status() {
            SessionStatus::WaitingInput => LiveStatus::Approval,
            SessionStatus::Compacting => LiveStatus::Compacting,
            SessionStatus::Running => LiveStatus::Running,
            SessionStatus::Idle
            | SessionStatus::Paused
            | SessionStatus::Blocked
            | SessionStatus::Closing
            | SessionStatus::Closed => LiveStatus::Idle,
        }
    }
    pub(super) fn animating(&self) -> bool {
        self.interaction.is_some()
            || self.compacting()
            || (self.is_busy() && !self.is_paused_at_boundary())
    }

    pub fn status_label(&self) -> Option<&'static str> {
        self.animating().then(|| {
            if self.interaction.is_some() {
                "Waiting for input"
            } else if self.compacting() {
                "Compacting"
            } else if self.state.data.owned_work.preparing {
                "Preparing"
            } else {
                match self.live.as_ref().map(|live| live.state.state) {
                    Some(TurnState::Cancelling) => "Cancelling",
                    Some(TurnState::Finalizing) => "Finishing",
                    _ if self.waiting_on_tasks().is_some() => "Waiting on tasks",
                    _ => "Working",
                }
            }
        })
    }
    pub(super) fn loaded_history_floor(&self) -> Option<u64> {
        self.history.has_more().then_some(self.history.lower_bound)
    }
    pub fn hidden_items(&self) -> usize {
        self.loaded_history_floor().unwrap_or(0) as usize
    }
    pub fn auto_title(&self) -> Option<String> {
        self.transcript
            .blocks()
            .iter()
            .find_map(|block| match block {
                Block::User { text, .. } | Block::AgentMessage { text, .. } => {
                    Some(crate::wrap::truncate(
                        &crate::wrap::sanitize(
                            text.lines()
                                .find(|line| !line.trim().is_empty())
                                .unwrap_or(""),
                        ),
                        80,
                    ))
                }
                _ => None,
            })
    }
    pub(super) fn identity(&self) -> SessionIdentity {
        SessionIdentity {
            host_id: self.state.host_id.clone(),
            host_incarnation: self.state.host_incarnation.clone(),
            agent_id: self.info.agent_id.clone(),
            session_id: self.info.id.clone(),
        }
    }

    pub fn identity_matches(&self, source: &SessionIdentity) -> bool {
        source.host_id == self.state.host_id
            && source.host_incarnation == self.state.host_incarnation
            && source.agent_id == self.info.agent_id
            && source.session_id == self.info.id
    }

    pub fn turn_matches(&self, source: &TurnIdentity) -> bool {
        self.identity_matches(&source.session)
            && (self.state.data.active_turn_id.as_ref() != Some(&source.turn_id)
                || self.state.data.load_id.is_none()
                || source.load_id.is_none()
                || self.state.data.load_id == source.load_id)
            && self
                .turn_revisions
                .get(&source.turn_id)
                .is_none_or(|(load, _)| {
                    load.is_none() || source.load_id.is_none() || load == &source.load_id
                })
    }

    pub(super) fn sync_reconcile(&mut self, operation: Option<OperationId>) {
        self.info.pending_reconcile_operation_id = operation.clone();
        self.pending_reconcile = operation.map(|id| (self.state.host_incarnation.clone(), id));
    }
    pub(super) fn install_binding(&mut self, agent: AgentId, revision: BindingRevision) {
        if revision <= self.info.binding_revision || revision < self.state.binding_revision {
            return;
        }
        self.sync_reconcile(None);
        self.state.data.pending_reconcile_operation_id = None;
        self.info.agent_id = agent.clone();
        self.info.binding_revision = revision;
        self.history.source.agent_id = agent.clone();
        self.state.agent_id = agent;
        self.state.binding_revision = revision;
        self.state.data.binding_revision = revision;
        self.info.external_continuity = ExternalContinuity::None {};
        self.state.data.external_continuity = ExternalContinuity::None {};
        self.pending_bootstrap_fit = None;
        self.pending_history_scope = None;
        self.branch = None;
        self.context = None;
        self.queue = None;
    }

    pub(super) fn origin_presence(&self) -> (bool, bool) {
        (
            self.info.delegated_by.is_some(),
            self.info.delegation_root.is_some(),
        )
    }

    fn merge_state_origin(&mut self) {
        if let Some(delegation) = self.state.data.delegation.as_deref() {
            super::state::merge_delegation_origin(
                &mut self.info.delegated_by,
                &mut self.info.delegation_root,
                Some(&delegation.parent),
                delegation.root.as_ref(),
            );
        }
    }

    pub fn apply_state(&mut self, snapshot: SessionSnapshot) -> bool {
        let previous_controller = self.state.data.controller_revision;
        let previous_load = self.state.data.load_id.clone();
        let previous_active = self.state.data.active_turn_id.clone();
        if !merge_snapshot(&mut self.state, snapshot) {
            return false;
        }
        if self.state.binding_revision > self.info.binding_revision {
            let continuity = self.state.data.external_continuity.clone();
            let pending = self.state.data.pending_reconcile_operation_id.clone();
            self.install_binding(self.state.agent_id.clone(), self.state.binding_revision);
            self.state.data.external_continuity = continuity;
            self.state.data.pending_reconcile_operation_id = pending;
        }
        self.merge_state_origin();
        if self.state.data.controller_revision > previous_controller {
            self.sync_reconcile(self.state.data.pending_reconcile_operation_id.clone());
        }
        self.info.external_continuity = self.state.data.external_continuity.clone();
        if self.state.data.load_id != previous_load {
            self.context = None;
        }
        if self.live.as_ref().is_some_and(|live| {
            Some(&live.turn_id) != self.state.data.active_turn_id.as_ref()
                || live.load_id != self.state.data.load_id
        }) {
            self.live = None;
        }
        if let Some(live) = &mut self.live {
            live.running_tool = self
                .state
                .data
                .owned_work
                .tools
                .iter()
                .find(|tool| tool.state == minicore_host_core::ToolCallState::Running)
                .map(|tool| tool.name.clone());
        }
        if previous_active != self.state.data.active_turn_id {
            let changed = self.transcript.history_projection(
                self.state.data.active_turn_id.as_ref(),
                self.history_upper_bound,
                &[],
            );
            self.transcript.regroup_turns(changed);
        }
        self.sync_interaction();
        true
    }

    pub fn sync_interaction(&mut self) {
        let state = &self.state.data;
        let Some((data, turn_id, load_id)) = state
            .pending_interactions
            .first()
            .zip(state.active_turn_id.as_ref())
            .zip(state.load_id.as_ref())
            .map(|((data, turn), load)| (data, turn, load))
        else {
            self.interaction = None;
            return;
        };
        if self.interaction.as_ref().is_some_and(|pending| {
            pending.data.interaction_id == data.interaction_id
                && pending.turn_id == *turn_id
                && pending.load_id == *load_id
        }) {
            return;
        }
        self.interaction = Some(PendingInteraction {
            data: data.clone(),
            turn_id: turn_id.clone(),
            load_id: load_id.clone(),
            selected: 0,
            review_page: 0,
            submitted: false,
        });
        self.armed_at = tokio::time::Instant::now() + ARM_AFTER;
    }
}

pub(super) fn merge_snapshot(current: &mut SessionSnapshot, incoming: SessionSnapshot) -> bool {
    if incoming.host_id != current.host_id
        || incoming.host_incarnation != current.host_incarnation
        || incoming.binding_revision < current.binding_revision
        || incoming.binding_revision != incoming.data.binding_revision
        || (incoming.binding_revision == current.binding_revision
            && incoming.agent_id != current.agent_id)
        || incoming.session_id != current.session_id
    {
        return false;
    }
    let old = &current.data;
    let next = &incoming.data;
    let controller = next.controller_revision > old.controller_revision;
    let same_load = next.load_id == old.load_id;
    let runner =
        (same_load && next.runner_revision > old.runner_revision) || (!same_load && controller);
    let rebound = incoming.binding_revision > current.binding_revision;
    if rebound {
        current.agent_id = incoming.agent_id;
        current.binding_revision = incoming.binding_revision;
        current.data.binding_revision = incoming.binding_revision;
        current.data.external_continuity = incoming.data.external_continuity.clone();
    }
    if !controller && !runner {
        return rebound;
    }
    if controller && runner {
        current.data = incoming.data;
        return true;
    }
    // Take controller facts from the newer controller revision and runner
    // facts from the newer runner revision. The resulting status belongs to
    // this combined state, not either of its source snapshots.
    let state = &mut current.data;
    let runner = if controller {
        std::mem::replace(state, incoming.data)
    } else {
        incoming.data
    };
    state.runner_revision = runner.runner_revision;
    state.active_turn_id = runner.active_turn_id;
    state.pending_interactions = runner.pending_interactions;
    let work = *runner.owned_work;
    state.owned_work.model = work.model;
    state.owned_work.tools = work.tools;
    state.owned_work.tool_cleanup = work.tool_cleanup;
    state.owned_work.scope_cleanup = work.scope_cleanup;
    state.owned_work.result_handoff = work.result_handoff;
    state.status = SessionStatus::derive(
        state.lifecycle,
        state.block_reason.is_some(),
        !state.pending_interactions.is_empty(),
        state.scheduling,
        state
            .owned_work
            .compaction
            .as_ref()
            .is_some_and(|activity| !activity.state.finished()),
        state.active_turn_id.is_some() || state.owned_work.preparing,
    );
    true
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(task) = self.subscription_task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(
        controller: u64,
        runner: u64,
        load: &str,
        turn: Option<&str>,
        scheduling: Scheduling,
    ) -> SessionSnapshot {
        let status = match (scheduling, turn) {
            (Scheduling::Paused, _) => SessionStatus::Paused,
            (_, Some(_)) => SessionStatus::Running,
            _ => SessionStatus::Idle,
        };
        serde_json::from_value(serde_json::json!({
            "host_id":"00000000000000000001", "host_incarnation":"00000000000000000002",
            "agent_id":"00000000000000000003", "session_id":"00000000000000000004",
            "binding_revision":0, "data": {"binding_revision":0,"external_continuity":{"kind":"none"},
                "owned_work":{"model":turn.is_some(),"tools":[],"preparing":false,"compaction":null,"tool_cleanup":false,"scope_cleanup":false,"result_handoff":false},
                "end_reason":null,"mode":"memory","controller_revision":controller,"lifecycle":"open","status":status,"scheduling":scheduling,"pause_reasons":[],
                "residency":"loaded","load_id":load,"runner_revision":runner,"active_turn_id":turn,"pending_interactions":[],"next_step":[],"next_turn":[],
                "block_reason":null,"last_result":null
            }
        })).unwrap()
    }

    #[test]
    fn controller_and_runner_versions_merge_independently_in_one_load() {
        let load = "00000000000000000005";
        let first = "00000000000000000006";
        let second = "00000000000000000007";
        let mut current = snapshot(10, 20, load, Some(first), Scheduling::Paused);
        assert!(merge_snapshot(
            &mut current,
            snapshot(11, 19, load, None, Scheduling::Auto)
        ));
        assert_eq!(current.data.scheduling, Scheduling::Auto);
        assert_eq!(current.data.runner_revision, 20);
        assert_eq!(current.data.status, SessionStatus::Running);
        assert_eq!(
            current.data.active_turn_id.as_ref().unwrap().as_str(),
            first
        );
        assert!(merge_snapshot(
            &mut current,
            snapshot(9, 21, load, Some(second), Scheduling::Paused)
        ));
        assert_eq!(current.data.controller_revision, 11);
        assert_eq!(current.data.scheduling, Scheduling::Auto);
        assert_eq!(current.data.runner_revision, 21);
        assert_eq!(current.data.status, SessionStatus::Running);
        assert_eq!(
            current.data.active_turn_id.as_ref().unwrap().as_str(),
            second
        );
        assert!(merge_snapshot(
            &mut current,
            snapshot(9, 22, load, None, Scheduling::Paused)
        ));
        assert_eq!(current.data.active_turn_id, None);
        assert_eq!(current.data.status, SessionStatus::Idle);
    }

    #[test]
    fn a_retired_load_cannot_win_with_a_larger_runner_revision() {
        let old = "00000000000000000005";
        let new = "00000000000000000008";
        let turn = "00000000000000000006";
        let mut current = snapshot(10, 20, old, Some(turn), Scheduling::Auto);
        assert!(merge_snapshot(
            &mut current,
            snapshot(11, 1, new, Some(turn), Scheduling::Paused)
        ));
        assert!(!merge_snapshot(
            &mut current,
            snapshot(10, 999, old, Some(turn), Scheduling::Auto)
        ));
        assert_eq!(current.data.load_id.as_ref().unwrap().as_str(), new);
        assert_eq!(current.data.runner_revision, 1);
        assert_eq!(current.data.scheduling, Scheduling::Paused);
        assert_eq!(current.data.status, SessionStatus::Paused);
    }
}
