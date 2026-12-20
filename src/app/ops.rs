//! Install results only into their captured resident Session.

use super::{App, NoticeLevel, Session, SessionOp, tasks};
use minicore_host_core::CompactionSource;
use minicore_host_protocol::*;

pub(super) fn compaction_key(source: &CompactionSource) -> String {
    match source {
        CompactionSource::Manual { operation_id } => format!("m:{operation_id}"),
        CompactionSource::Automatic {
            turn_id,
            load_id,
            response_index,
        } => format!("a:{turn_id}:{load_id}:{response_index}"),
    }
}

fn invalid_cursor(error: &crate::history::HistoryError) -> bool {
    matches!(error, crate::history::HistoryError::Host(CallError::Business(fault)) if fault.kind() == Some(FaultKind::SessionHistoryCursorInvalid))
}

impl App {
    fn report_read_error(&mut self, epoch: u64, error: &CallError) {
        if let Some(error) = self.session_mut(epoch).read_error(error) {
            self.error(error);
        }
    }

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
            self.host.client.session(&target.session_id),
        );
        session.history_upper_bound = opened.history.upper_bound;
        if let Some(activity) = opened.context.data.compaction.as_ref()
            && matches!(activity.state, CompactionState::Finished { .. })
        {
            session.reported_compaction = Some(compaction_key(&activity.source));
        }
        session.context = Some(opened.context);
        let records = std::mem::take(&mut opened.history.items);
        session.history = Some(opened.history);
        let opened_binding = session.binding_revision();
        let mut info_delegation_backfilled = false;
        if let Some(delegation) = session.state.data.delegation.as_deref() {
            info_delegation_backfilled |= super::state::merge_delegation_origin(
                &mut session.info.delegated_by,
                &mut session.info.delegation_root,
                Some(&delegation.parent),
                delegation.root.as_ref(),
            );
        }
        let prior_delegation = (
            session.info.delegated_by.clone(),
            session.info.delegation_root.clone(),
        );
        if let Some(newer) = self.nav.pending_states.remove(&target) {
            session.apply_state(newer);
        }
        info_delegation_backfilled |= session.info.delegated_by != prior_delegation.0
            || session.info.delegation_root != prior_delegation.1;
        let owner = session.target();
        if let Some(row) = self
            .catalog
            .session_summary(&owner.session)
            .filter(|row| row.binding_revision == owner.binding_revision)
        {
            info_delegation_backfilled |= super::state::merge_delegation_origin(
                &mut session.info.delegated_by,
                &mut session.info.delegation_root,
                row.delegated_by.as_ref(),
                row.delegation_root.as_ref(),
            );
        }
        if opened_binding == owner.binding_revision
            && let Some(pending) = self.catalog.pending_updates.get(&owner.session)
        {
            info_delegation_backfilled |= super::state::merge_delegation_origin(
                &mut session.info.delegated_by,
                &mut session.info.delegation_root,
                pending.delegated_by.as_ref(),
                pending.delegation_root.as_ref(),
            );
        }
        let opened_delegation = session
            .state
            .data
            .delegation
            .as_deref()
            .map(|d| (d.parent.clone(), d.root.clone()));
        // Promotion retires pending nonresident replies, even after a later eviction.
        self.dock.inbox_reads.remove(&target);
        let waiting = self.dock.inbox_waiting.remove(&target);
        let cached = self.dock.inbox_queues.remove(&target);
        self.resident.insert(session);
        if let Some(cached) = cached.filter(|q| q.binding_revision == owner.binding_revision) {
            self.install_inbox_queue(&owner, cached.list);
        }
        if opened_binding == owner.binding_revision {
            self.install_inbox_queue(&owner, opened.inputs);
        }
        if waiting {
            self.refresh_inbox_target(owner.session.clone());
        } else if self.session_mut(epoch).queue.is_none() {
            self.refresh_inputs(epoch);
        }
        self.reconcile_inbox_confirmation();
        self.install_records(epoch, &records);
        if select {
            self.select_session(Some(epoch));
        }
        self.pump_subscription(epoch, opened.subscription, false);
        if let Some((parent, root)) = opened_delegation {
            self.observe_delegation_origin(&owner.session, Some(&parent), root.as_ref(), true);
        }
        let session = self.session_mut(epoch);
        let info_stale = session.binding_revision() != opened_binding
            || info_delegation_backfilled
            || session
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
            SessionOp::Preview(generation, result) => self.on_preview(epoch, generation, result),
            SessionOp::Rebound(result) => self.on_rebound(epoch, result),
            SessionOp::Retired(result) => self.on_retired(epoch, result),
            SessionOp::Reconciled {
                reconciled_operation_id,
                result,
            } => self.on_reconciled(epoch, reconciled_operation_id, result),
            SessionOp::Tree(id, focus, result) => self.on_tree(id, focus, result),
            SessionOp::Observed { generation, event } => {
                if self.session_mut(epoch).subscription_generation == generation {
                    self.on_session_event(epoch, *event);
                }
            }
            SessionOp::Baseline {
                generation,
                is_resubscribe,
                baseline,
            } => {
                if self.session_mut(epoch).subscription_generation == generation {
                    self.install_baseline(epoch, is_resubscribe, baseline);
                }
            }
            SessionOp::Subscribe(result) => {
                self.session_mut(epoch).subscription_loading = false;
                match result {
                    Ok(subscription) => {
                        self.session_mut(epoch).observation_error = None;
                        self.pump_subscription(epoch, subscription, true);
                        self.refresh_history(epoch);
                    }
                    Err(error) => {
                        let error = crate::fault::call_error_details(&error);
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
                let error = error.as_ref().map(crate::fault::call_error_details);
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
                Err(error) => self.report_read_error(epoch, &error),
            },
            SessionOp::Info(generation, controller, result) => match result {
                Ok(info) => self.install_info(epoch, generation, controller, info),
                Err(error) => self.report_read_error(epoch, &error),
            },
            SessionOp::Inputs(revision, result) => {
                let session = self.session_mut(epoch);
                let due = session.inputs_gate.finish();
                let target = session.address();
                let result = match result {
                    Ok(list) => Some(Ok(list)),
                    Err(error) => session.read_error(&error).map(Err),
                };
                if let Some(result) = result {
                    self.on_inbox_inputs(target, revision, result);
                }
                if due && !self.session_mut(epoch).is_reclaimed_memory() {
                    self.refresh_inputs(epoch);
                }
            }
            SessionOp::Context(result) => {
                let due = self.session_mut(epoch).context_gate.finish();
                match result {
                    Ok(context) => {
                        let session = self.session_mut(epoch);
                        if context.source.host_id == session.state.host_id
                            && context.source.host_incarnation == session.state.host_incarnation
                            && context.source.agent_id == session.info.agent_id
                            && context.source.session_id == session.info.id
                            && context.data.config_revision >= session.info.config_revision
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
                                            let failed = match result {
                                                CompactionOutcome::Failed { fault } => {
                                                    Some(fault.clone())
                                                }
                                                _ => None,
                                            };
                                            Some((session.address(), failed))
                                        }
                                    }
                                    _ => None,
                                },
                            );
                            session.context = Some(*context);
                            if info_stale {
                                self.refresh_session_info_for(epoch);
                            }
                            if let Some((target, failed)) = finished_compaction {
                                self.refresh_usage_for(&target);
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
                    Err(error) => self.report_read_error(epoch, &error),
                }
                if due && !self.session_mut(epoch).is_reclaimed_memory() {
                    self.refresh_context_for(epoch);
                }
            }
            SessionOp::Workspace { revision, result } => {
                let due = self.session_mut(epoch).workspace_gate.finish();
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
                                session.workspace_gate.due = true;
                                refresh_info = true;
                            }
                        }
                    }
                    Err(error) if revision == self.session_mut(epoch).info.config_revision => {
                        self.report_read_error(epoch, &error);
                    }
                    Err(_) => {}
                }
                if self.session_mut(epoch).is_reclaimed_memory() {
                    self.session_mut(epoch).workspace_gate.clear();
                } else if refresh_info {
                    self.refresh_session_info_for(epoch);
                } else if due {
                    self.refresh_workspace_for(epoch);
                }
            }
            SessionOp::History { generation, result } => {
                let due = self.session_mut(epoch).history_gate.finish();
                let will_retry = due && !self.session_mut(epoch).is_reclaimed_memory();
                match result {
                    Ok(window) if !window.same_log(&self.session_mut(epoch).identity()) => {}
                    Ok(mut window) => {
                        window.source.agent_id = self.session_mut(epoch).info.agent_id.clone();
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
                            self.reopen_history(epoch);
                            return;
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
                            self.apply_pending_tool_outputs(epoch, generation);
                        }
                    }
                    Err(error) => {
                        if invalid_cursor(&error) {
                            self.reopen_history(epoch);
                            return;
                        }
                        if !will_retry {
                            let session = self.session_mut(epoch);
                            if generation == session.subscription_generation
                                && session
                                    .pending_tool_outputs
                                    .as_ref()
                                    .is_some_and(|(pending_gen, _)| *pending_gen == generation)
                            {
                                session.pending_tool_outputs = None;
                            }
                        }
                        if let Some(error) = self.session_mut(epoch).history_error(&error) {
                            self.session_mut(epoch).observation_error = Some(error.clone());
                            self.error(error);
                        }
                    }
                }
                if will_retry {
                    self.refresh_history(epoch);
                }
            }
            SessionOp::HistoryReopened(result) => match result {
                Ok(opened) => {
                    let target = self.session_mut(epoch).address();
                    self.replace_session_history(target, None, Ok(opened), false);
                }
                Err(error) => {
                    let session = self.session_mut(epoch);
                    session.history_gate.loading = false;
                    session.observation_error = Some(error.clone());
                    self.error(error);
                }
            },
            SessionOp::Older { mut window, result } => {
                let session = self.session_mut(epoch);
                if !window.same_log(&session.identity()) {
                    return;
                }
                window.source.agent_id = session.info.agent_id.clone();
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
                        if invalid_cursor(&error) {
                            self.reopen_history(epoch);
                        } else if let Some(error) = self.session_mut(epoch).history_error(&error) {
                            self.error(error);
                        }
                    }
                }
            }
            SessionOp::Turn(turn, result) => {
                self.session_mut(epoch).turn_reads.remove(&turn);
                match result {
                    Ok(result) => self.install_turn(epoch, &turn, result),
                    Err(error) => {
                        if let Some(error) = self.session_mut(epoch).read_error(&error) {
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
                            let recovered = session.failed_tool_reads.remove(&tool);
                            session.clear_read_error(recovered);
                            self.install_tool(epoch, read);
                        }
                    }
                    Err(error) => {
                        if let Some(error) = self.session_mut(epoch).read_error(&error) {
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
            SessionOp::Mutation {
                binding_revision,
                label,
                result,
            } => {
                if self.session_mut(epoch).binding_revision() != binding_revision {
                    if let Err(error) = result {
                        self.error(format!("{label}: {error}"));
                    }
                    return;
                }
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
