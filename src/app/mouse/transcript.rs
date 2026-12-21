//! Transcript scrollbar thumb, jump-to-tail label, block clicks, and fold toggling.

use crate::app::{App, Overlay, Panel, mermaid, scrollbar};
use crate::transcript::{Block, Grouping, Transcript};

impl App {
    pub(super) fn transcript_scrollbar_geom(&self) -> scrollbar::ScrollbarGeom {
        let viewport = self.view.layout.viewport;
        scrollbar::ScrollbarGeom {
            origin_y: viewport.origin.1,
            height: viewport.height,
            total: self.view.layout.total_rows(),
            top: viewport.top,
            scrollbar_x: viewport.scrollbar_x,
        }
    }

    /// The thumb's rows when `cell` is on the transcript's scrollbar column
    /// and there is something to scroll.
    pub(super) fn scrollbar_thumb(&self, cell: (u16, u16)) -> Option<(usize, usize)> {
        self.transcript_scrollbar_geom().hit_thumb(cell)
    }

    /// Scrolls so the held thumb, `grab` rows below its top, follows the pointer.
    pub(super) fn drag_scrollbar(&mut self, row: u16, grab: usize) {
        if let Some(top) = self.transcript_scrollbar_geom().drag_top(row, grab) {
            self.scroll_to(top);
        }
    }

    /// The whole row is cleared; only the centered label is actionable.
    pub(super) fn jump_label_at_row(&self, row: u16) -> Option<std::ops::Range<u16>> {
        let layout = self.selection_layout();
        let viewport = layout.viewport;
        let area = viewport.area();
        if area.is_empty()
            || row != area.bottom() - 1
            || viewport.top + viewport.height >= layout.total_rows()
        {
            return None;
        }
        let label = scrollbar::jump_label(area.width);
        Some(area.x + label.start..area.x + label.end)
    }

    /// Toggles cards and thinking, follows the tail, or opens the Git diff.
    /// Returns whether the click was handled by an interactive target.
    pub(super) fn click_transcript(
        &mut self,
        (column, row): (u16, u16),
        link: Option<std::sync::Arc<str>>,
    ) -> bool {
        if !self.overlay.is_none() {
            return false;
        }
        if let Some(label) = self.jump_label_at_row(row) {
            if label.contains(&column) {
                self.scroll_to(usize::MAX);
            }
            return true;
        }
        if let Some(href) = link {
            if self.view.layout.link_at(column, row) == Some(&href) {
                self.on_action(crate::app::Action::OpenLink(href));
            }
            return true;
        }
        let Some((index, line)) = self.view.layout.hit(column, row) else {
            return false;
        };
        let header = self.view.layout.state.header_rows_for(index);
        if line < header {
            return false;
        }
        if self
            .view
            .layout
            .viewport
            .area()
            .contains((column, row).into())
            && let Some(columns) = self
                .view
                .layout
                .row_line(row)
                .and_then(crate::ui::markdown::preview_columns)
            && columns.contains(&usize::from(column - self.view.layout.viewport.origin.0))
            && let Some(Block::Assistant { text, .. }) = self
                .resident
                .current()
                .and_then(|session| session.transcript.blocks().get(index))
        {
            let ordinal = self
                .view
                .layout
                .block_lines(index)
                .take(line)
                .filter(|row| crate::ui::markdown::preview_columns(row).is_some())
                .count();
            if let Some(source) = crate::ui::markdown::preview_source(text, ordinal) {
                self.overlay = Overlay::Mermaid(Box::new(mermaid::Mermaid::new(source)));
                return true;
            }
        }
        let all_expanded = self.view.tools_expanded;
        let groups_expanded = self.view.groups_expanded;
        let text = self
            .view
            .layout
            .row_text(row)
            .unwrap_or_default()
            .trim()
            .to_owned();
        let height = self.view.layout.content_height(index);
        let async_target = self.resident.current().and_then(|session| {
            match session.transcript.blocks().get(index)? {
                Block::Tool(call) if call.agent_card.is_some() => {
                    let card = call.agent_card.as_deref()?;
                    Some(card.key.child.session_id.as_str())
                }
                Block::User {
                    kind: crate::transcript::UserKind::Delegated,
                    ..
                } => session.transcript.delegated_session(index),
                Block::AgentMessage {
                    source:
                        minicore_host_protocol::MessageSource::Agent {
                            source,
                            relation: Some(minicore_host_protocol::AgentMessageRelation::Child),
                            ..
                        },
                    ..
                } => Some(source.session_id.as_str()),
                _ => None,
            }
        });
        // Clicking a delegated dispatch row (folded or on its footer) or an
        // expanded delegated-result / child-message footer opens the Ctrl+B Async
        // Tasks Inspector focused on that child Session. Clicking a header/body
        // toggles its inline card, just like `agent send`.
        let open_inspector = async_target.filter(|_| {
            let is_group_head = self.resident.current().is_some_and(|session| {
                matches!(
                    session.transcript.grouping(index),
                    crate::transcript::Grouping::Head { .. }
                ) && line == header
            });
            !is_group_head
                && self.resident.current().is_some_and(|session| {
                    match session.transcript.blocks().get(index) {
                        Some(Block::User {
                            kind: crate::transcript::UserKind::Delegated,
                            expanded,
                            ..
                        }) => expanded.unwrap_or(all_expanded) && line + 2 == height,
                        Some(Block::AgentMessage { expanded, .. }) => {
                            expanded.unwrap_or(all_expanded) && line + 2 == height
                        }
                        Some(Block::Tool(call)) if call.agent_card.is_some() => {
                            !call.is_expanded(all_expanded) || line + 2 == height
                        }
                        _ => false,
                    }
                })
        });
        if let Some(session_id) = open_inspector {
            let child_message = self.resident.current().and_then(|session| {
                match session.transcript.blocks().get(index)? {
                    Block::AgentMessage {
                        source:
                            minicore_host_protocol::MessageSource::Agent {
                                source,
                                relation: Some(minicore_host_protocol::AgentMessageRelation::Child),
                                ..
                            },
                        ..
                    } => Some(source.clone()),
                    _ => None,
                }
            });
            if let Some(child) = child_message {
                self.open_task_child_message(child);
            } else {
                self.open_tasks_sidebar(None, Some(session_id.to_owned()));
            }
            return true;
        }
        let Some(session) = self.resident.current_mut() else {
            return false;
        };
        if toggle_fold(
            &mut session.transcript,
            index,
            line == header,
            &text,
            all_expanded,
            groups_expanded,
        ) {
            self.pin_view();
            return true;
        }
        match session.transcript.blocks().get(index) {
            Some(Block::User {
                kind: crate::transcript::UserKind::Delegated,
                ..
            }) => {
                if let Some(Block::User { expanded, .. }) = session.transcript.block_mut(index) {
                    let open = !expanded.unwrap_or(all_expanded);
                    *expanded = (open != all_expanded).then_some(open);
                    self.pin_view();
                    return true;
                }
            }
            Some(Block::TurnEnd {
                turn_id,
                reason: Some(reason),
                fault_code,
                ..
            }) if !reason.is_empty() => {
                let agent = session
                    .transcript
                    .history_source(index)
                    .and_then(|source| source.execution.as_ref())
                    .map_or(&session.info.agent_id, |execution| &execution.agent_id);
                let text = format!(
                    "Agent: {agent}\nSession: {}\nTurn: {turn_id}\n\n{}{reason}",
                    session.info.id,
                    fault_code
                        .map(|code| format!("[{code}] "))
                        .unwrap_or_default()
                );
                self.overlay = Overlay::Error {
                    text,
                    scroll: 0,
                    visible_rows: 0,
                };
                return true;
            }
            Some(Block::TurnEnd {
                changes: Some(_), ..
            }) => {
                self.open_panel(Panel::Diff);
                return true;
            }
            _ => {}
        }
        false
    }
}

/// The pane decides whether to pin its view; the transcript owns the fold.
fn toggle_fold(
    transcript: &mut Transcript,
    index: usize,
    header: bool,
    text: &str,
    all_expanded: bool,
    groups_expanded: bool,
) -> bool {
    match transcript.grouping(index) {
        Grouping::Head { summary, open, .. }
            if header || (!(*open ^ groups_expanded) && summary.live) =>
        {
            let expand_search = !header
                && summary
                    .latest
                    .as_ref()
                    .is_some_and(|(_, preview)| preview.starts_with("search "));
            transcript.toggle_group(index);
            if expand_search {
                transcript.expand_group_latest_web_search(index);
            }
            return true;
        }
        Grouping::Tail {
            summary: Some(_), ..
        } if header => {
            return transcript.toggle_group(index);
        }
        _ => {}
    }
    match transcript.blocks().get(index) {
        Some(Block::Tool(call)) if call.is_expanded(all_expanded) || !text.is_empty() => {
            if let Some(Block::Tool(call)) = transcript.block_mut(index) {
                call.toggle_expanded(all_expanded);
                return true;
            }
        }
        Some(Block::WebSearch(step)) if step.is_expanded(all_expanded) || !text.is_empty() => {
            if let Some(Block::WebSearch(step)) = transcript.block_mut(index) {
                step.toggle_expanded(all_expanded);
                return true;
            }
        }
        Some(Block::Assistant { .. })
            if text.starts_with(crate::ui::rails::RAIL) || text.starts_with('∴') =>
        {
            if let Some(Block::Assistant { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return true;
            }
        }
        Some(Block::Compaction { summary, .. })
            if (header || !text.is_empty()) && !summary.trim().is_empty() =>
        {
            if let Some(Block::Compaction { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return true;
            }
        }
        Some(Block::AgentMessage { .. }) => {
            if let Some(Block::AgentMessage { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return true;
            }
        }
        _ => {}
    }
    false
}
