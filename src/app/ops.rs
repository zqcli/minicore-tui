//! Install results only into their captured resident Session.

use super::{App, NoticeLevel, Session, SessionOp, tasks};
use minicore_host_core::CompactionSource;
use minicore_host_protocol::*;

fn compaction_key(source: &CompactionSource) -> String {
    match source {
        CompactionSource::Manual { operation_id } => format!("m:{operation_id}"),
        CompactionSource::Automatic {
            turn_id,
            load_id,
            response_index,
        } => format!("a:{turn_id}:{load_id}:{response_index}"),
    }
}

fn is_memory_reclaimed_error(session: &Session, error: &str) -> bool {
    session.is_closing_or_closed_memory()
        && (error.contains("AGENT_SESSION_NOT_FOUND") || error.contains("HOST_AGENT_NOT_FOUND"))
}

impl App {
    pub(super) fn adopt(&mut self, opened: tasks::Opened) {
        self.install_opened(opened, true);
    }
    pub(super) fn install_opened(&mut self, mut opened: tasks::Opened, select: bool) -> u64 {
        let target = SessionRef {
            agent_id: opened.info.agent_id.clone(),
            session_id: opened.info.id.clone(),
        };
        if let Some(epoch) = self.resident.find(&target).map(|s| s.epoch) {
            if select {
                self.switch_to(epoch);
            }
            return epoch;
        }
        let epoch = self.nav.next_epoch();
        let mut session = Session::new(
            opened.info,
            opened.state,
            epoch,
            self.host.client.session(target.clone()),
        );
        session.history_upper_bound = opened.history.upper_bound;
        session.queue = Some(opened.inputs);
        if let Some(activity) = opened.context.data.compaction.as_ref()
            && matches!(activity.state, CompactionState::Finished { .. })
        {
            session.reported_compaction = Some(compaction_key(&activity.source));
        }
        session.context = Some(opened.context);
        let records = std::mem::take(&mut opened.history.items);
        session.history = Some(opened.history);
        if let Some(newer) = self.nav.pending_states.remove(&target) {
            session.apply_state(newer);
        }
        self.resident.insert(session);
        self.install_records(epoch, &records);
        if select {
            self.select_session(Some(epoch));
        }
        self.pump_subscription(epoch, opened.subscription);
        let session = self.session_mut(epoch);
        let info_stale = session
            .context
            .as_ref()
            .is_some_and(|context| context.data.config_revision > session.info.config_revision);
        let context_stale = session.context.as_ref().is_none_or(|context| {
            context.data.load_id != session.state.data.load_id
                || context.data.controller_revision < session.state.data.controller_revision
        });
        if info_stale {
            self.refresh_session_info_for(epoch);
        }
        if context_stale {
            self.refresh_context_for(epoch);
        }
        self.refresh_workspace_for(epoch);
        epoch
    }
    pub(super) fn on_op(&mut self, epoch: u64, op: SessionOp) {
        match op {
            SessionOp::Tree(id, focus, result) => self.on_tree(id, focus, result),
            SessionOp::Observed { generation, event } => {
                if self.session_mut(epoch).subscription_generation == generation {
                    self.on_session_event(epoch, *event);
                }
            }
            SessionOp::Baseline {
                generation,
                baseline,
            } => {
                if self.session_mut(epoch).subscription_generation == generation {
                    self.install_baseline(epoch, baseline);
                }
            }
            SessionOp::Subscribe(result) => {
                self.session_mut(epoch).subscription_loading = false;
                match result {
                    Ok(subscription) => {
                        self.session_mut(epoch).observation_error = None;
                        self.pump_subscription(epoch, subscription);
                        self.refresh_history(epoch);
                    }
                    Err(error) => {
                        self.session_mut(epoch).observation_error = Some(error.clone());
                        self.error(error);
                    }
                }
            }
            SessionOp::ObservationEnded {
                generation,
                error,
                resync,
            } => {
                if self.session_mut(epoch).subscription_generation != generation {
                    return;
                }
                self.session_mut(epoch).observation_error = error.clone().or_else(|| {
                    Some("Observation ended; open /session and press r to refresh".into())
                });
                if resync {
                    self.resubscribe(epoch);
                } else if let Some(error) = error {
                    self.error(error);
                }
            }
            SessionOp::State(result) => match result {
                Ok(state) => self.apply_snapshot(epoch, state),
                Err(error) => {
                    if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                        self.error(error);
                    }
                }
            },
            SessionOp::Info(result) => match result {
                Ok(info) => {
                    let session = self.session_mut(epoch);
                    if info.id == session.info.id
                        && info.agent_id == session.info.agent_id
                        && info.config_revision >= session.info.config_revision
                    {
                        let workspace_changed =
                            session.info.config.workspace != info.config.workspace;
                        session.info = info;
                        if workspace_changed {
                            session.branch = None;
                        }
                        let new_workspace = session
                            .info
                            .config
                            .workspace
                            .as_ref()
                            .map(|ws| std::path::PathBuf::from(&ws.path));
                        if workspace_changed
                            || (session.workspace_due && !session.workspace_loading)
                        {
                            session.workspace_due = false;
                            self.refresh_workspace_for(epoch);
                        }
                        if workspace_changed
                            && self.resident.is_current(epoch)
                            && let Some(path) = new_workspace
                        {
                            self.nav.workspace = path;
                        }
                    }
                }
                Err(error) => {
                    if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                        self.error(error);
                    }
                }
            },
            SessionOp::Inputs(result) => {
                let session = self.session_mut(epoch);
                session.inputs_loading = false;
                match result {
                    Ok(inputs) => {
                        if inputs.host_id == session.state.host_id
                            && inputs.host_incarnation == session.state.host_incarnation
                            && inputs.agent_id == session.info.agent_id
                            && inputs.session_id == session.info.id
                            && session.queue.as_ref().is_none_or(|old| {
                                inputs.controller_revision >= old.controller_revision
                            })
                        {
                            session.queue = Some(inputs);
                        }
                    }
                    Err(error) => {
                        if !is_memory_reclaimed_error(session, &error) {
                            self.error(error);
                        }
                    }
                }
                if std::mem::take(&mut self.session_mut(epoch).inputs_due)
                    && !self.session_mut(epoch).is_reclaimed_memory()
                {
                    self.refresh_inputs(epoch);
                }
            }
            SessionOp::Context(result) => {
                self.session_mut(epoch).context_loading = false;
                match result {
                    Ok(context) => {
                        let session = self.session_mut(epoch);
                        if context.source.host_id == session.state.host_id
                            && context.source.host_incarnation == session.state.host_incarnation
                            && context.source.agent_id == session.info.agent_id
                            && context.source.session_id == session.info.id
                            && context.data.load_id == session.state.data.load_id
                            && session.context.as_ref().is_none_or(|old| {
                                context.data.controller_revision >= old.data.controller_revision
                            })
                        {
                            let info_stale =
                                context.data.config_revision > session.info.config_revision;
                            let finished_compaction = context.data.compaction.as_ref().and_then(
                                |activity| match &activity.state {
                                    CompactionState::Finished { result } => {
                                        let key = compaction_key(&activity.source);
                                        if session.reported_compaction.as_deref() == Some(&key) {
                                            None
                                        } else {
                                            session.reported_compaction = Some(key);
                                            Some((
                                                session.address(),
                                                matches!(
                                                    result,
                                                    CompactionOutcome::Compacted { .. }
                                                ),
                                                match result {
                                                    CompactionOutcome::Failed { fault } => {
                                                        Some(fault.clone())
                                                    }
                                                    _ => None,
                                                },
                                            ))
                                        }
                                    }
                                    _ => None,
                                },
                            );
                            session.context = Some(context);
                            if info_stale {
                                self.refresh_session_info_for(epoch);
                            }
                            if let Some((target, compacted, failed)) = finished_compaction {
                                if compacted {
                                    self.refresh_usage_for(&target);
                                }
                                self.refresh_history(epoch);
                                if let Some(fault) = failed {
                                    self.with_notice_for(&target, |app| {
                                        app.notice(
                                            NoticeLevel::Error,
                                            format!("Compaction failed: {fault}"),
                                        );
                                    });
                                }
                            }
                        }
                    }
                    Err(error) => {
                        if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                            self.error(error);
                        }
                    }
                }
                if std::mem::take(&mut self.session_mut(epoch).context_due)
                    && !self.session_mut(epoch).is_reclaimed_memory()
                {
                    self.refresh_context_for(epoch);
                }
            }
            SessionOp::Workspace { revision, result } => {
                self.session_mut(epoch).workspace_loading = false;
                let mut refresh_info = false;
                match result {
                    Ok(workspace) => {
                        let session = self.session_mut(epoch);
                        if session.identity_matches(&workspace.source)
                            && session.info.config.workspace.is_some()
                        {
                            if workspace.config_revision == Some(session.info.config_revision) {
                                session.branch = workspace.data.branch;
                            } else {
                                session.workspace_due = true;
                                refresh_info = true;
                            }
                        }
                    }
                    Err(error) if revision == self.session_mut(epoch).info.config_revision => {
                        if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                            self.error(error);
                        }
                    }
                    Err(_) => {}
                }
                if self.session_mut(epoch).is_reclaimed_memory() {
                    self.session_mut(epoch).workspace_due = false;
                } else if refresh_info {
                    self.refresh_session_info_for(epoch);
                } else if std::mem::take(&mut self.session_mut(epoch).workspace_due) {
                    self.refresh_workspace_for(epoch);
                }
            }
            SessionOp::History(result) => {
                self.session_mut(epoch).history_refreshing = false;
                match result {
                    Ok(mut window) => {
                        if !self.session_mut(epoch).identity_matches(&window.source) {
                            return;
                        }
                        let (shrunk, anchor_mismatch) = {
                            let session = self.session_mut(epoch);
                            let previous_upper = session.history_upper_bound;
                            let shrunk = window.upper_bound < previous_upper;
                            let anchor_mismatch = previous_upper > 0
                                && window
                                    .items
                                    .iter()
                                    .find(|r| r.position == previous_upper - 1)
                                    .is_some_and(|r| {
                                        !session.transcript.matches_history_anchor(
                                            r.position,
                                            r.recorded_at,
                                            r.turn_id.as_ref(),
                                        )
                                    });
                            (shrunk, anchor_mismatch)
                        };
                        if shrunk || anchor_mismatch {
                            let tail_floor = window.lower_bound;
                            window.items.retain(|r| r.position >= tail_floor);
                            let records = std::mem::take(&mut window.items);
                            {
                                let session = self.session_mut(epoch);
                                session.transcript = crate::transcript::Transcript::default();
                                session.completed.clear();
                                session.turn_revisions.clear();
                                session.tool_revisions.clear();
                                session.outputs.clear();
                                session.closed_outputs.clear();
                                session.failed_turn_reads.clear();
                                session.failed_tool_reads.clear();
                                session.loading_older = false;
                                session.jump_to_top = false;
                                session.history_upper_bound = window.upper_bound;
                                session.history = Some(window);
                            }
                            self.set_scroll_for(epoch, super::Scroll::Follow);
                            if self.resident.is_current(epoch) {
                                self.view.reset_for_session();
                            }
                            self.install_records(epoch, &records);
                        } else {
                            let previous_upper = self.session_mut(epoch).history_upper_bound;
                            let mut records = std::mem::take(&mut window.items);
                            records.retain(|r| r.position >= previous_upper);
                            self.install_records(epoch, &records);
                            let session = self.session_mut(epoch);
                            session.history_upper_bound =
                                session.history_upper_bound.max(window.upper_bound);
                            if session.history.is_none() {
                                session.history = Some(window);
                            }
                        }
                    }
                    Err(error) => {
                        if error.contains("SESSION_HISTORY_CURSOR_INVALID") {
                            let session = self.session_mut(epoch);
                            session.history_upper_bound = u64::MAX;
                            session.history_due = true;
                        } else if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                            self.session_mut(epoch).observation_error = Some(error.clone());
                            self.error(error);
                        }
                    }
                }
                if std::mem::take(&mut self.session_mut(epoch).history_due)
                    && !self.session_mut(epoch).is_reclaimed_memory()
                {
                    self.refresh_history(epoch);
                }
            }
            SessionOp::Older { window, result } => {
                if !self.session_mut(epoch).identity_matches(&window.source) {
                    return;
                }
                let has_more = window.has_more();
                {
                    let session = self.session_mut(epoch);
                    session.loading_older = false;
                    session.history = Some(window);
                    session.transcript.bump_first();
                }
                match result {
                    Ok(records) => {
                        let jump_to_top = self.session_mut(epoch).jump_to_top;
                        self.install_records(epoch, &records);
                        if jump_to_top {
                            self.set_scroll_for(
                                epoch,
                                super::Scroll::Anchor {
                                    block: 0,
                                    offset: 0,
                                },
                            );
                            if has_more {
                                self.load_older_for(epoch);
                            } else {
                                self.session_mut(epoch).jump_to_top = false;
                            }
                        }
                    }
                    Err(error) => {
                        self.session_mut(epoch).jump_to_top = false;
                        self.agent_cards.location = None;
                        if error.contains("SESSION_HISTORY_CURSOR_INVALID") {
                            let session = self.session_mut(epoch);
                            session.history = None;
                            session.history_upper_bound = u64::MAX;
                            self.refresh_history(epoch);
                        } else if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                            self.error(error);
                        }
                    }
                }
            }
            SessionOp::Turn(turn, result) => {
                self.session_mut(epoch).turn_reads.remove(&turn);
                match result {
                    Ok(result) => {
                        if result.source.turn_id == turn
                            && self.session_mut(epoch).turn_matches(&result.source)
                        {
                            let session = self.session_mut(epoch);
                            if let Some(error) = session.failed_turn_reads.remove(&turn)
                                && session.observation_error.as_ref() == Some(&error)
                            {
                                session.observation_error = session
                                    .failed_turn_reads
                                    .values()
                                    .chain(session.failed_tool_reads.values())
                                    .next()
                                    .cloned();
                            }
                            self.install_turn(epoch, result);
                        }
                    }
                    Err(error) => {
                        if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                            let error = format!("Turn {turn} result: {error}");
                            self.session_mut(epoch)
                                .failed_turn_reads
                                .insert(turn, error.clone());
                            self.session_mut(epoch).observation_error = Some(error.clone());
                            self.error(error);
                        }
                    }
                }
            }
            SessionOp::Tool(tool, result) => {
                self.session_mut(epoch).tool_reads.remove(&tool);
                match result {
                    Ok(read) => {
                        if read.source.turn.turn_id == tool.turn_id
                            && read.source.tool_call_id == tool.tool_call_id
                            && self.session_mut(epoch).turn_matches(&read.source.turn)
                        {
                            let session = self.session_mut(epoch);
                            if let Some(error) = session.failed_tool_reads.remove(&tool)
                                && session.observation_error.as_ref() == Some(&error)
                            {
                                session.observation_error = session
                                    .failed_turn_reads
                                    .values()
                                    .chain(session.failed_tool_reads.values())
                                    .next()
                                    .cloned();
                            }
                            self.install_tool(epoch, read);
                        }
                    }
                    Err(error) => {
                        if !is_memory_reclaimed_error(self.session_mut(epoch), &error) {
                            let error = format!(
                                "Tool {} in Turn {}: {error}",
                                tool.tool_call_id, tool.turn_id
                            );
                            self.session_mut(epoch)
                                .failed_tool_reads
                                .insert(tool, error.clone());
                            self.session_mut(epoch).observation_error = Some(error.clone());
                            self.error(error);
                        }
                    }
                }
            }
            SessionOp::Output {
                source,
                channel,
                result,
            } => self.output_read_result(epoch, source, channel, result),
            SessionOp::Mutation { label, result } => {
                let skip_memory_refresh = (result.is_ok()
                    && label == "close"
                    && self.session_mut(epoch).info.mode == StorageMode::Memory)
                    || self.session_mut(epoch).is_reclaimed_memory();
                if let Err(error) = result {
                    self.error(format!("{label}: {error}"));
                } else {
                    match label.as_str() {
                        "pause" => {
                            let (addr, is_child, busy) = {
                                let session = self.session_mut(epoch);
                                (
                                    session.address(),
                                    session.info.delegated_by.is_some(),
                                    session.is_busy(),
                                )
                            };
                            let active_children = super::overlay::async_tasks_for(self, &addr)
                                .iter()
                                .filter(|item| item.is_running(self))
                                .count();
                            let message = if is_child {
                                if busy {
                                    "Child session paused (pauses before next step)".to_owned()
                                } else {
                                    "Child session paused".to_owned()
                                }
                            } else if active_children > 0 {
                                format!(
                                    "Session paused (also paused {} active {})",
                                    active_children,
                                    if active_children == 1 {
                                        "subagent"
                                    } else {
                                        "subagents"
                                    }
                                )
                            } else if busy {
                                "Session paused (pauses before next step)".to_owned()
                            } else {
                                "Session paused".to_owned()
                            };
                            self.flash_text(message);
                        }
                        "resume" => {
                            let is_child = self.session_mut(epoch).info.delegated_by.is_some();
                            self.flash_text(if is_child {
                                "Child session resumed"
                            } else {
                                "Session resumed"
                            });
                        }
                        _ => {}
                    }
                }
                if !skip_memory_refresh {
                    self.refresh_control_for(epoch);
                    self.refresh_inputs(epoch);
                    self.refresh_session_details_for(epoch);
                }
                self.refresh_catalogs();
            }
            SessionOp::Cancelled { turn_id, result } => {
                if let Err(error) = result {
                    if let Some(live) = &mut self.session_mut(epoch).live
                        && live.turn_id == turn_id
                    {
                        live.interrupting = false;
                    }
                    self.error(format!("Cancel Turn {turn_id}: {error}"));
                }
                self.refresh_control_for(epoch);
                self.refresh_inputs(epoch);
            }
            SessionOp::Answered {
                turn_id,
                load_id,
                interaction_id,
                result,
            } => {
                if let Err(error) = result {
                    if let Some(pending) = &mut self.session_mut(epoch).interaction
                        && pending.turn_id == turn_id
                        && pending.load_id == load_id
                        && pending.data.interaction_id == interaction_id
                    {
                        pending.submitted = false;
                    }
                    self.error(format!("Answer interaction {interaction_id}: {error}"));
                }
                self.refresh_control_for(epoch);
            }
            SessionOp::Recalled { removed, error } => {
                for record in removed {
                    if self.resident.is_current(epoch) {
                        self.restore_to_composer(&record.input.text);
                    } else {
                        self.session_mut(epoch).returned.push(record.input.text);
                    }
                }
                if let Some(error) = error {
                    self.error(error);
                }
                self.refresh_inputs(epoch);
                self.refresh_control_for(epoch);
            }
            SessionOp::ChangeFiles(view_id, result) => {
                if self.resident.is_current(epoch) {
                    self.on_change_files(view_id, result);
                }
            }
            SessionOp::DiffFile(query, result) => {
                if self.resident.is_current(epoch) {
                    self.on_diff_file(query, result);
                }
            }
        }
    }
}
