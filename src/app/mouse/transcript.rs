//! Transcript scrollbar thumb, jump-to-tail label, block clicks, and fold toggling.

use crate::app::{App, Overlay, Panel, Scroll, mermaid, scrollbar};
use crate::transcript::{Block, Grouping, Transcript};

impl App {
    /// The thumb's rows when `cell` is on the transcript's scrollbar column
    /// and there is something to scroll.
    pub(super) fn scrollbar_thumb(&self, (column, row): (u16, u16)) -> Option<(usize, usize)> {
        let viewport = self.view.layout.viewport;
        let area = viewport.area();
        let on_bar = column == viewport.scrollbar_x && row >= area.y && row < area.bottom();
        on_bar
            .then(|| scrollbar::thumb(viewport.height, self.view.layout.total_rows(), viewport.top))
            .flatten()
    }

    /// Scrolls so the held thumb, `grab` rows below its top, follows the pointer.
    pub(super) fn drag_scrollbar(&mut self, row: u16, grab: usize) {
        let viewport = self.view.layout.viewport;
        let total = self.view.layout.total_rows();
        let Some((_, len)) = scrollbar::thumb(viewport.height, total, viewport.top) else {
            return;
        };
        let first = row as isize - viewport.origin.1 as isize - grab as isize;
        self.scroll_to(scrollbar::thumb_top(viewport.height, total, len, first));
    }

    /// Whether `cell` is on the jump label, which shows while the view is
    /// detached from the tail.
    fn on_jump_label(&self, (column, row): (u16, u16)) -> bool {
        let viewport = self.view.layout.viewport;
        let area = viewport.area();
        viewport.top + viewport.height < self.view.layout.total_rows()
            && row + 1 == area.bottom()
            && column
                .checked_sub(area.x)
                .is_some_and(|column| scrollbar::jump_label(area.width).contains(&column))
    }

    /// Toggles cards and thinking, follows the tail, or opens the Git diff.
    /// Returns whether the click was handled by an interactive target.
    pub(super) fn click_transcript(&mut self, (column, row): (u16, u16)) -> bool {
        if !self.overlay.is_none() {
            return false;
        }
        if self.on_jump_label((column, row)) {
            self.view.scroll = Scroll::Follow;
            return true;
        }
        let Some((index, line)) = self.view.layout.hit(column, row) else {
            return false;
        };
        // Block 0's rows start with the welcome header.
        let header = if index == 0 {
            self.view.layout.state.header_rows
        } else {
            0
        };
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
                    text,
                    ..
                } => crate::ui::delegated::summary(text).map(|summary| summary.session_id),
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
        let following = matches!(self.view.scroll, Scroll::Follow);
        let Some(session) = self.resident.current_mut() else {
            return false;
        };
        if let Some(keep_follow) = toggle_fold(
            &mut session.transcript,
            index,
            line == header,
            &text,
            (all_expanded, groups_expanded),
            following,
        ) {
            if !keep_follow {
                self.pin_view();
            }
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
                let text = format!(
                    "Agent: {}\nSession: {}\nTurn: {turn_id}\n\n{}{reason}",
                    session.info.agent_id,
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
                changes: Some(changes),
                ..
            }) if !changes.is_empty() => {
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
    (all_expanded, groups_expanded): (bool, bool),
    following: bool,
) -> Option<bool> {
    match transcript.grouping(index) {
        Grouping::Head { summary, open, .. }
            if header || (!(*open ^ groups_expanded) && summary.live) =>
        {
            let closed_live = !(*open ^ groups_expanded) && summary.live;
            let keep_follow = following && closed_live;
            let expand_search = closed_live
                && !header
                && summary
                    .latest
                    .as_ref()
                    .is_some_and(|(_, preview)| preview.starts_with("search "));
            transcript.toggle_group(index);
            if expand_search {
                transcript.expand_group_latest_web_search(index);
            }
            return Some(keep_follow);
        }
        Grouping::Tail {
            summary: Some(_), ..
        } if header => {
            transcript.toggle_group(index);
            return Some(false);
        }
        _ => {}
    }
    match transcript.blocks().get(index) {
        Some(Block::Tool(call)) if call.is_expanded(all_expanded) || !text.is_empty() => {
            if let Some(Block::Tool(call)) = transcript.block_mut(index) {
                call.toggle_expanded(all_expanded);
                return Some(false);
            }
        }
        Some(Block::WebSearch(step)) if step.is_expanded(all_expanded) || !text.is_empty() => {
            if let Some(Block::WebSearch(step)) = transcript.block_mut(index) {
                step.toggle_expanded(all_expanded);
                return Some(false);
            }
        }
        Some(Block::Assistant { .. })
            if text.starts_with(crate::ui::rails::RAIL) || text.starts_with('∴') =>
        {
            if let Some(Block::Assistant { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return Some(false);
            }
        }
        Some(Block::Compaction { summary, .. })
            if (header || !text.is_empty()) && !summary.trim().is_empty() =>
        {
            if let Some(Block::Compaction { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return Some(false);
            }
        }
        Some(Block::AgentMessage { .. }) => {
            if let Some(Block::AgentMessage { expanded, .. }) = transcript.block_mut(index) {
                let open = !expanded.unwrap_or(all_expanded);
                *expanded = (open != all_expanded).then_some(open);
                return Some(false);
            }
        }
        _ => {}
    }
    None
}
