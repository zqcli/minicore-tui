//! Block insertion, mutation, history ordering, and delegation linking.

use std::collections::{HashMap, HashSet};

use minicore_host_protocol::{MessageId, Timestamp, ToolCallRef, TurnId, TurnOutcome};
use minicore_host_runtime::model::{WebSearchAction, WebSearchPhase};

use super::{
    Block, BlockMeta, HistorySource, ParentActions, RequestKey, ToolCall, ToolState, Transcript,
    UserIdentity, UserKind, WebSearchKey, WebSearchStep, agent_card,
};

impl Transcript {
    /// One card per delegation: later sends into a child and the result it
    /// delivers belong to the card of the call that started it, when that card
    /// is loaded. Otherwise they keep their own blocks.
    pub fn link_delegations(&mut self) {
        let mut by_session: HashMap<&str, usize> = HashMap::new();
        let mut by_task = HashMap::new();
        let mut by_member: HashMap<&str, usize> = HashMap::new();
        let mut by_turn: HashMap<TurnId, Vec<usize>> = HashMap::new();
        let mut settled: HashSet<usize> = HashSet::new();
        let mut parent: HashMap<usize, ParentActions> = HashMap::new();
        let mut results: HashMap<usize, usize> = HashMap::new();
        let mut absorbed = vec![false; self.blocks.len()];
        for (index, block) in self.blocks.iter().enumerate() {
            match block {
                Block::Tool(call) if call.agent_card.is_some() => {
                    let card = call.agent_card.as_deref().expect("checked");
                    by_session.insert(card.key.child.session_id.as_str(), index);
                    by_task.insert((&card.key.child, &card.key.task_message_id), index);
                    if let Some(member) = card
                        .association
                        .name
                        .as_deref()
                        .or_else(|| call.agent_target())
                        .map(str::trim)
                        .filter(|member| !member.is_empty())
                    {
                        by_member.insert(member, index);
                    }
                    if let Some(turn) = call.key.turn_id() {
                        by_turn.entry(turn.clone()).or_default().push(index);
                    }
                }
                Block::Tool(call) if call.is_delegation_receipt() => {
                    let Some(card) = call
                        .delegations
                        .first()
                        .and_then(|first| by_session.get(first.child.session_id.as_str()))
                        .copied()
                    else {
                        continue;
                    };
                    // `agent send` stays visible as a first-class tool row in the
                    // sender's transcript rather than being absorbed into the card.
                    settled.remove(&card);
                    parent.entry(card).or_default().sends += 1;
                }
                // The parent's other dealings with a child: shown in its card
                // when they worked, as their own rows when they failed.
                Block::Tool(call) if call.name == "agent" && call.delegations.is_empty() => {
                    let Some(arguments) = call.arguments.as_ref() else {
                        continue;
                    };
                    if matches!(
                        call.state,
                        ToolState::Failed | ToolState::Denied | ToolState::Cancelled
                    ) || call.result_error.is_some()
                    {
                        continue;
                    }
                    let target = call.agent_target();
                    let card = target.and_then(|name| by_member.get(name)).copied();
                    match (call.agent_action(), card) {
                        (Some("wait"), _) => {
                            let explicit_members: Vec<usize> = arguments
                                .get("members")
                                .and_then(|value| value.as_array())
                                .map(|items| {
                                    items
                                        .iter()
                                        .filter_map(|item| {
                                            item.as_str().and_then(|m| by_member.get(m)).copied()
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            let targets: Vec<usize> = if !explicit_members.is_empty() {
                                explicit_members
                            } else if let Some(cards) =
                                call.key.turn_id().and_then(|turn| by_turn.get(turn))
                            {
                                let active: Vec<usize> = cards
                                    .iter()
                                    .copied()
                                    .filter(|card| !settled.contains(card))
                                    .collect();
                                if active.is_empty() {
                                    cards.clone()
                                } else {
                                    active
                                }
                            } else {
                                continue;
                            };
                            absorbed[index] = true;
                            let waiting =
                                matches!(call.state, ToolState::Pending | ToolState::Running);
                            for card in targets {
                                let actions = parent.entry(card).or_default();
                                if waiting {
                                    actions.waiting = true;
                                } else {
                                    actions.waits += 1;
                                    actions.waited += call.duration.unwrap_or_default();
                                }
                            }
                        }
                        (Some("send"), _) if target == Some("children") => {
                            // The Host may accept a broadcast for only some children.
                            if let Some(super::tool_call::AgentReceipt::Children(delivered)) =
                                &call.agent_receipt
                            {
                                for id in delivered {
                                    if let Some(&card) = by_session.get(id.as_str()) {
                                        settled.remove(&card);
                                        parent.entry(card).or_default().sends += 1;
                                    }
                                }
                            }
                        }
                        (Some("send"), Some(card)) => {
                            settled.remove(&card);
                            parent.entry(card).or_default().sends += 1;
                        }
                        (Some("inspect"), Some(card)) => {
                            parent.entry(card).or_default().inspections += 1
                        }
                        (Some("control"), Some(card)) => {
                            absorbed[index] = true;
                            parent.entry(card).or_default().changes += 1;
                        }
                        _ => {}
                    }
                }
                Block::User {
                    kind: UserKind::Delegated,
                    ..
                } => {
                    let card = self.metadata[index].delegated.as_deref().and_then(|facts| {
                        by_task.get(&(&facts.association.child, &facts.association.task_message_id))
                    });
                    if let Some(&card) = card {
                        settled.insert(card);
                        results.insert(card, index);
                    }
                }
                _ => {}
            }
        }
        for (index, absorbed) in absorbed.into_iter().enumerate() {
            let mut changed = self.metadata[index].absorbed != absorbed;
            self.metadata[index].absorbed = absorbed;
            // A result links only to a card that preceded it in the scan.
            let (through_card, later) = self.blocks.split_at_mut(index + 1);
            if let Block::Tool(call) = &mut through_card[index]
                && let Some(card) = call.agent_card.as_deref_mut()
            {
                let actions = parent.remove(&index).unwrap_or_default();
                let result = results.remove(&index).map(|at| {
                    let Block::User { text, .. } = &later[at - index - 1] else {
                        unreachable!("indexed delegation result")
                    };
                    text.as_str()
                });
                if card.parent != actions {
                    card.parent = actions;
                    changed = true;
                }
                if card.result.as_deref() != result {
                    card.result = result.map(str::to_owned);
                    changed = true;
                }
            }
            if changed {
                self.bump(index);
            }
        }
    }

    pub fn retain_recent(&mut self, count: usize) -> bool {
        let dropped = self.blocks.len().saturating_sub(count);
        if dropped == 0 {
            return false;
        }
        self.mark_mutated();
        self.blocks.drain(..dropped);
        self.metadata.drain(..dropped);
        true
    }

    pub fn push(&mut self, block: Block) -> usize {
        let index = self.blocks.len();
        self.insert(index, block);
        index
    }

    pub(crate) fn insert(&mut self, index: usize, block: Block) {
        let meta = BlockMeta::default();
        self.mutation_epoch = meta.revision;
        self.blocks.insert(index, block);
        self.metadata.insert(index, meta);
    }

    pub fn block_mut(&mut self, index: usize) -> Option<&mut Block> {
        if index >= self.blocks.len() {
            return None;
        }
        self.bump(index);
        self.blocks.get_mut(index)
    }

    pub fn identify_user(
        &mut self,
        index: usize,
        turn_id: Option<TurnId>,
        message_id: Option<MessageId>,
    ) {
        self.mark_mutated();
        self.metadata[index].user = Some(UserIdentity {
            turn_id,
            message_id,
        });
    }

    pub(crate) fn ensure_tool(&mut self, key: &ToolCallRef, name: &str) -> (&mut ToolCall, bool) {
        let at = self.tool_index(key);
        let index = at
            .unwrap_or_else(|| self.push(Block::Tool(Box::new(ToolCall::new(key.clone(), name)))));
        self.bump(index);
        let Block::Tool(call) = &mut self.blocks[index] else {
            unreachable!()
        };
        (call, at.is_none())
    }

    pub fn find_tool_mut(&mut self, key: &ToolCallRef) -> Option<&mut ToolCall> {
        let at = self.tool_index(key)?;
        self.bump(at);
        match &mut self.blocks[at] {
            Block::Tool(call) => Some(call),
            _ => unreachable!(),
        }
    }

    /// Removes a matching tool block only if it has no positioned history
    /// sources, returning its detached agent card when found.
    pub(crate) fn remove_unpositioned_tool(
        &mut self,
        key: &ToolCallRef,
    ) -> Option<Option<Box<agent_card::AgentCard>>> {
        let at = self
            .blocks
            .iter()
            .zip(&self.metadata)
            .rposition(|(block, meta)| {
                meta.history.is_empty()
                    && matches!(block, Block::Tool(call) if call.key.call_ref() == Some(key))
            })?;
        let Block::Tool(mut call) = self.blocks.remove(at) else {
            unreachable!()
        };
        let card = call.agent_card.take();
        let relink = card.is_some() || call.name == "agent" || call.is_delegation_receipt();
        self.metadata.remove(at);
        self.mark_mutated();
        if relink {
            self.link_delegations();
        }
        self.regroup(&key.turn_id);
        Some(card)
    }

    /// Removes all unpositioned blocks belonging to a Turn confirmed to lie
    /// below the loaded history floor, returning any detached agent cards.
    pub(crate) fn remove_unpositioned_turn(
        &mut self,
        turn: &TurnId,
    ) -> (bool, Vec<(ToolCallRef, Box<agent_card::AgentCard>)>) {
        let mut removed = false;
        let mut relink = false;
        let mut detached = Vec::new();
        for at in (0..self.blocks.len()).rev() {
            if !self.metadata[at].history.is_empty() || self.turn_of(at) != Some(turn) {
                continue;
            }
            let block = self.blocks.remove(at);
            self.metadata.remove(at);
            removed = true;
            if let Block::Tool(mut call) = block {
                let card = call.agent_card.take();
                relink |= card.is_some() || call.name == "agent" || call.is_delegation_receipt();
                if let (Some(call_ref), Some(card)) = (call.key.call_ref().cloned(), card) {
                    detached.push((call_ref, card));
                }
            }
        }
        if removed {
            self.mark_mutated();
            if relink {
                self.link_delegations();
            }
            self.regroup(turn);
        }
        (removed, detached)
    }

    /// Removes unpositioned Assistant and WebSearch blocks for a single response
    /// confirmed to lie below the loaded history floor.
    pub(crate) fn remove_unpositioned_response(&mut self, target: &RequestKey) -> bool {
        let mut removed = false;
        for at in (0..self.blocks.len()).rev() {
            if !self.metadata[at].history.is_empty() {
                continue;
            }
            let key = match &self.blocks[at] {
                Block::Assistant { key, .. } => key,
                Block::WebSearch(step) => &step.key.request,
                _ => continue,
            };
            if key == target {
                self.blocks.remove(at);
                self.metadata.remove(at);
                removed = true;
            }
        }
        if removed {
            self.mark_mutated();
            if let Some(turn_id) = target.turn_id() {
                self.regroup(turn_id);
            }
        }
        removed
    }

    /// Removes unpositioned streaming Assistant and WebSearch blocks already
    /// superseded by committed history watermarks or a strictly newer turn.
    pub fn retire_unpositioned_responses(
        &mut self,
        floors: &HashMap<TurnId, u64>,
        active_turn: Option<&TurnId>,
    ) -> bool {
        let mut removed = false;
        for at in (0..self.blocks.len()).rev() {
            if !self.metadata[at].history.is_empty() {
                continue;
            }
            let key = match &self.blocks[at] {
                Block::Assistant { key, .. } => key,
                Block::WebSearch(step) => &step.key.request,
                _ => continue,
            };
            let RequestKey::Response {
                turn_id,
                response_index,
            } = key
            else {
                continue;
            };
            let superseded = floors
                .get(turn_id)
                .is_some_and(|floor| *response_index < *floor)
                || active_turn.is_some_and(|current| turn_id != current);
            if superseded {
                self.blocks.remove(at);
                self.metadata.remove(at);
                removed = true;
            }
        }
        if removed {
            self.mark_mutated();
        }
        removed
    }

    /// Settles live assistant streams and hosted web searches belonging to
    /// turns that have finished, returning the turns whose blocks changed.
    pub fn settle_turns_streams(
        &mut self,
        finished: &HashMap<TurnId, Option<TurnOutcome>>,
    ) -> HashSet<TurnId> {
        let mut changed = HashSet::new();
        if finished.is_empty() {
            return changed;
        }
        for index in 0..self.blocks.len() {
            let turn = match &mut self.blocks[index] {
                Block::Assistant {
                    key,
                    streaming,
                    partial,
                    ..
                } if *streaming => {
                    let Some(turn) = key.turn_id() else {
                        continue;
                    };
                    let Some(outcome) = finished.get(turn) else {
                        continue;
                    };
                    *streaming = false;
                    if matches!(outcome, Some(TurnOutcome::Cancelled | TurnOutcome::Failed)) {
                        *partial = true;
                    }
                    turn.clone()
                }
                Block::WebSearch(step) if step.is_live() => {
                    let Some(turn) = step.key.request.turn_id() else {
                        continue;
                    };
                    if !finished.contains_key(turn) {
                        continue;
                    }
                    let turn = turn.clone();
                    if !step.settle_interrupted() {
                        continue;
                    }
                    turn
                }
                _ => continue,
            };
            self.bump(index);
            changed.insert(turn);
        }
        changed
    }

    /// Move the observer-owned card without invalidating its immutable dispatch
    /// row unless the edit changes that row's visible facts.
    pub(crate) fn swap_agent_card(
        &mut self,
        key: &ToolCallRef,
        card: Option<Box<agent_card::AgentCard>>,
        visible_change: bool,
    ) -> Option<Box<agent_card::AgentCard>> {
        let at = self.tool_index(key)?;
        if visible_change {
            self.bump(at);
        } else {
            self.mark_mutated();
        }
        let Block::Tool(call) = &mut self.blocks[at] else {
            unreachable!()
        };
        std::mem::replace(&mut call.agent_card, card)
    }

    pub fn assistant_mut(&mut self, key: &RequestKey) -> &mut Block {
        let at = self
            .blocks
            .iter()
            .rposition(|block| matches!(block, Block::Assistant { key: known, .. } if known == key))
            .unwrap_or_else(|| {
                self.push(Block::Assistant {
                    key: key.clone(),
                    reasoning: String::new(),
                    text: String::new(),
                    streaming: true,
                    partial: false,
                    expanded: None,
                })
            });
        self.bump(at);
        &mut self.blocks[at]
    }

    /// Upserts a live provider-hosted web search step in chronological order
    /// before its response's final assistant reply, preserving user fold state.
    pub(crate) fn upsert_web_search(
        &mut self,
        key: WebSearchKey,
        phase: WebSearchPhase,
        action: Option<WebSearchAction>,
        recorded_at: Timestamp,
    ) -> bool {
        if let Some(at) = self
            .blocks
            .iter()
            .rposition(|block| matches!(block, Block::WebSearch(step) if step.key == key))
        {
            let Block::WebSearch(step) = &mut self.blocks[at] else {
                unreachable!()
            };
            // A replay can fill missing live timing even when the phase is unchanged.
            let timing_missing = step.started_at.is_none() || step.recorded_at.is_none();
            let changed = step.apply_live_update(phase, action, recorded_at);
            if changed {
                self.bump(at);
            } else if timing_missing {
                self.mark_mutated();
            }
            return changed;
        }
        let step = Box::new(WebSearchStep::new_live(
            key.clone(),
            phase,
            action,
            recorded_at,
        ));
        // Insert before any streaming Assistant block of the same response so
        // search steps sit above the synthesized reply during live streaming
        // just as they do after history reconciliation.
        let insert_at = self.blocks.iter().rposition(
            |block| matches!(block, Block::Assistant { key: req, .. } if req == &key.request),
        );
        self.insert(insert_at.unwrap_or(self.len()), Block::WebSearch(step));
        true
    }

    pub(super) fn add_history_source(&mut self, at: usize, source: HistorySource) {
        let sources = &mut self.metadata[at].history;
        if !sources.contains(&source) {
            sources.push(source);
            sources.sort_by_key(|source| (source.position, source.part));
        }
        self.bump(at);
    }

    pub(super) fn sort_history(&mut self) {
        if self.metadata.iter().all(|meta| !meta.history.is_empty()) {
            let key = |at: usize| {
                let first = &self.metadata[at].history[0];
                (first.position, first.part)
            };
            if (0..self.blocks.len()).map(key).is_sorted() {
                return;
            }
            let mut order: Vec<_> = (0..self.blocks.len()).collect();
            order.sort_by_key(|&at| key(at));
            self.apply_order(order);
            return;
        }
        let order = {
            let mut turn_end_pos: HashMap<&TurnId, u64> = HashMap::new();
            let mut turn_unpositioned_end: HashSet<&TurnId> = HashSet::new();
            let mut turn_max_pos: HashMap<&TurnId, u64> = HashMap::new();
            for at in 0..self.blocks.len() {
                let sources = &self.metadata[at].history;
                if sources.is_empty() {
                    if let Block::TurnEnd { turn_id, .. } = &self.blocks[at] {
                        turn_unpositioned_end.insert(turn_id);
                    }
                    continue;
                }
                if let Block::TurnEnd { turn_id, .. } = &self.blocks[at] {
                    let pos = sources[0].position;
                    turn_end_pos
                        .entry(turn_id)
                        .and_modify(|min| *min = (*min).min(pos))
                        .or_insert(pos);
                }
                let owner = self.turn_of(at);
                for source in sources {
                    if let Some(turn_id) = source.turn_id.as_ref().or(owner) {
                        turn_max_pos
                            .entry(turn_id)
                            .and_modify(|max| *max = (*max).max(source.position))
                            .or_insert(source.position);
                    }
                }
            }
            let key = |at: usize| {
                if let Some(first) = self.metadata[at].history.first() {
                    return (first.position, 1u8, first.part);
                }
                if let Block::TurnEnd { turn_id, .. } = &self.blocks[at] {
                    if let Some(&max_pos) = turn_max_pos.get(turn_id) {
                        return (max_pos, 3, 0);
                    }
                    return (u64::MAX, 4, 0);
                }
                if let Some(turn_id) = self.turn_of(at) {
                    if let Some(&end_pos) = turn_end_pos.get(turn_id) {
                        return (end_pos, 0, 0);
                    }
                    if turn_unpositioned_end.contains(turn_id)
                        && let Some(&max_pos) = turn_max_pos.get(turn_id)
                    {
                        return (max_pos, 2, 0);
                    }
                }
                (u64::MAX, 4, 0)
            };
            if (0..self.blocks.len()).map(key).is_sorted() {
                return;
            }
            let mut order: Vec<_> = (0..self.blocks.len()).collect();
            order.sort_by_key(|&at| key(at));
            order
        };
        self.apply_order(order);
    }

    fn apply_order(&mut self, order: Vec<usize>) {
        self.mark_mutated();
        let mut blocks: Vec<_> = std::mem::take(&mut self.blocks)
            .into_iter()
            .map(Some)
            .collect();
        let mut metadata: Vec<_> = std::mem::take(&mut self.metadata)
            .into_iter()
            .map(Some)
            .collect();
        for at in order {
            self.blocks.push(blocks[at].take().expect("permutation"));
            self.metadata
                .push(metadata[at].take().expect("permutation"));
        }
    }
}
