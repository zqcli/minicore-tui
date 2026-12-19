//! Terminal state; Host owners remain authoritative for execution and persistence.

pub mod actions;
mod agent_cards;
pub mod commands;
pub mod composer;
mod control;
pub mod diff;
mod draft;
pub mod files;
pub mod filter_list;
pub mod find;
pub mod inbox;
pub mod keys;
mod live;
mod local_files;
pub mod mermaid;
mod mouse;
mod msg;
mod notify;
mod ops;
pub mod overlay;
pub mod panels;
pub mod paste;
#[cfg(test)]
mod rebind_tests;
pub(crate) mod resident;
pub mod scrollbar;
pub mod selection;
pub mod session;
pub mod state;
pub(crate) mod tasks;
pub mod templates;
#[cfg(test)]
mod tests;
pub mod tree;
pub mod unconfirmed;
pub mod usage;
pub mod workspace;

use std::path::PathBuf;
use std::time::Duration;

use minicore_host::HostClient;
use minicore_host_protocol::{AgentId, SessionRef};

use crate::transcript::Block;
use crate::transcript::layout::Layout;
use crate::ui::transcript::RenderState;
use crate::ui::views;

pub use actions::{Action, Answer};
pub use filter_list::{FilterList, ListNavOutcome};
pub use live::{ReturnEntry, ReturnOverlay};
pub use msg::{Msg, NetworkSelected, Ready, Reloaded};
pub use overlay::{Overlay, Panel, Sidebar, TaskFocus};
pub use panels::ActiveWorkspace;
pub use session::{LiveStatus, LiveTurn, PendingInteraction, Session};
use state::PendingCreation;
pub use state::{
    CatalogState, DOUBLE_CLICK, DockState, FLASH_TTL, Fatal, FeedbackState, HostRuntime,
    LaunchSettings, NOTICE_TTL, NavState, Notice, NoticeLevel, Press, Scroll, UiHits, ViewState,
};
pub use tasks::{MESSAGE_CAPACITY, SessionOp, Tx, bootstrap};

pub struct App {
    pub workspace: ActiveWorkspace,
    pub panels: panels::PanelSupervisor,
    pub host: HostRuntime,
    pub resident: resident::Sessions,
    pub catalog: CatalogState,
    pub nav: NavState,
    pub composer: composer::Composer,
    pub dock: DockState,
    pub view: ViewState,
    pub hits: UiHits,
    pub feedback: FeedbackState,
    pub overlay: Overlay,
    pub sidebar: Option<overlay::Sidebar>,
    pub usage_cache: usage::UsageCache,
    pub(crate) agent_cards: agent_cards::Cards,
}

impl App {
    pub fn new(client: HostClient, tx: Tx, workspace: PathBuf) -> Self {
        let mut usage_cache = usage::UsageCache::default();
        // Prewarm the process local timezone off the draw path so `ui::draw` performs zero I/O.
        usage_cache.time_zone = Some(crate::ui::blocks::local_zone().clone());
        Self {
            workspace: ActiveWorkspace::Agent,
            panels: panels::PanelSupervisor::default(),
            host: HostRuntime::new(client, tx),
            resident: resident::Sessions::default(),
            catalog: CatalogState::default(),
            nav: NavState::new(workspace),
            composer: composer::Composer::new(),
            dock: DockState::default(),
            view: ViewState::default(),
            hits: UiHits::default(),
            feedback: FeedbackState::default(),
            overlay: Overlay::None,
            sidebar: None,
            usage_cache,
            agent_cards: agent_cards::Cards::default(),
        }
    }

    pub fn tick(&mut self) {
        self.feedback.expire();
        self.view.expire();
        self.step_drag_scroll();
    }

    /// Next wake deadline while left-mouse drag is held at a scrollable edge.
    /// `None` whenever no edge drag is active (preserving zero idle timers).
    pub fn next_drag_scroll_at(&self) -> Option<tokio::time::Instant> {
        self.view.drag_scroll.map(|edge| edge.next_step_at())
    }

    pub fn animating(&self) -> bool {
        self.workspace == ActiveWorkspace::Agent
            && (self.resident.current().is_some_and(Session::animating)
                || overlay::has_running_tasks(self))
    }

    pub fn next_expiry(&self) -> Option<tokio::time::Instant> {
        self.feedback.next_expiry(self.view.scrolled_at)
    }

    pub fn declared_context_window(&self, session: &Session) -> Option<u64> {
        self.catalog.context_window(&session.info.config.model)
    }

    pub fn scrollbar_shown(&self) -> bool {
        self.view.scrollbar_grab.is_some()
            || self
                .tasks_sidebar()
                .is_some_and(|tb| tb.fallback.scrollbar_grab.is_some())
            || self
                .view
                .scrolled_at
                .is_some_and(|at| at.elapsed() < FLASH_TTL)
    }

    /// Scrollbar thumb glyph shared by the main transcript and Tasks detail pane:
    /// thickened while grabbed, shown briefly after scrolling/hovering, hidden when idle.
    pub fn scrollbar_glyph(&self, grabbed: bool) -> Option<&'static str> {
        self.scrollbar_shown()
            .then_some(if grabbed { "█" } else { "┃" })
    }

    pub fn notice(&mut self, level: NoticeLevel, text: impl Into<String>) {
        let text = text.into();
        let background = self
            .feedback
            .notice_target
            .as_ref()
            .and_then(|target| self.resident.find(target))
            .filter(|s| !self.resident.is_current(s.epoch));
        let text = background.map_or_else(
            || text.clone(),
            |s| {
                format!(
                    "\"{}\": {text}",
                    s.info.title.as_deref().unwrap_or(s.info.id.as_str())
                )
            },
        );
        self.push_notice(level, text);
    }

    pub(super) fn with_notice_for(&mut self, target: &SessionRef, op: impl FnOnce(&mut Self)) {
        let previous = self.feedback.notice_target.replace(target.clone());
        op(self);
        self.feedback.notice_target = previous;
    }

    pub(super) fn set_last_error(&mut self, text: String) {
        self.feedback.last_error = Some(text.clone());
        if let Overlay::Error {
            text: open, scroll, ..
        } = &mut self.overlay
        {
            *open = text;
            *scroll = 0;
        }
    }

    pub(super) fn push_notice(&mut self, level: NoticeLevel, text: String) {
        if level == NoticeLevel::Error {
            let full = match &self.feedback.notice_target {
                Some(target) => tasks::session_error(target, &text),
                None => text.clone(),
            };
            self.set_last_error(full);
        }
        self.feedback.push_notice(level, text);
    }

    pub fn error(&mut self, error: impl std::fmt::Display) {
        self.notice(NoticeLevel::Error, error.to_string());
    }

    pub(super) fn session_mut(&mut self, epoch: u64) -> &mut Session {
        self.resident
            .get_mut(epoch)
            .expect("matched resident Session")
    }

    pub fn can_operate(&self) -> bool {
        self.host.can_operate()
    }

    pub(super) fn require_control(&mut self) -> bool {
        if self.can_operate() {
            true
        } else if self.host.remote.is_some() {
            self.notice(
                NoticeLevel::Error,
                "Remote access is active; run /remote off to restore terminal control",
            );
            false
        } else {
            self.notice(NoticeLevel::Error, "This Host connection is read-only");
            false
        }
    }

    pub fn current_agent_id(&self) -> Option<&AgentId> {
        self.resident
            .current()
            .map(|s| &s.info.agent_id)
            .or(self.catalog.selected_agent.as_ref())
    }

    pub(super) fn next_operation(&mut self) -> u64 {
        self.host.next_operation()
    }

    pub(super) fn request_quit(&mut self) {
        self.feedback.quit = true;
    }

    pub fn is_busy(&self) -> bool {
        self.resident.current().is_some_and(Session::is_busy)
    }

    pub fn creating_session(&self) -> bool {
        self.dock
            .pending_creations
            .contains_key(&self.nav.open_generation)
    }

    pub(crate) fn active_editor(&self) -> &composer::Composer {
        if matches!(
            self.overlay,
            Overlay::Unconfirmed {
                mode: unconfirmed::ReviewMode::Edit(_),
                ..
            }
        ) {
            return &self.dock.unconfirmed_editor;
        }
        &self.composer
    }

    pub(crate) fn active_editor_mut(&mut self) -> &mut composer::Composer {
        if matches!(
            self.overlay,
            Overlay::Unconfirmed {
                mode: unconfirmed::ReviewMode::Edit(_),
                ..
            }
        ) {
            return &mut self.dock.unconfirmed_editor;
        }
        &mut self.composer
    }

    pub(crate) fn flash_text(&mut self, text: impl Into<String>) {
        self.feedback.set_flash(text);
    }

    pub(crate) fn close_overlay(&mut self) {
        self.restore_parent_overlay(None);
    }

    pub(in crate::app) fn set_overlay(&mut self, next: Overlay) {
        let was_usage = matches!(self.overlay, Overlay::Usage(_));
        self.overlay = next;
        if was_usage && !matches!(self.overlay, Overlay::Usage(_)) {
            self.leave_usage();
        }
    }

    pub(super) fn restore_parent_overlay(&mut self, parent: Option<Box<Overlay>>) {
        self.set_overlay(parent.map_or(Overlay::None, |parent| *parent));
        if self.overlay.is_none() {
            self.sync_sessions_catalog();
        }
    }

    /// Scrolls the evicted fallback preview in `Sidebar::Tasks`.
    pub(crate) fn tasks_fallback_scroll_by(&mut self, delta: isize) {
        let Some(tb) = self.tasks_sidebar_mut() else {
            return;
        };
        if tb.fallback.scroll_by(delta) {
            self.view.mark_scrolled();
        }
    }

    /// Jumps the evicted fallback preview in `Sidebar::Tasks` to row `top`.
    pub(crate) fn tasks_fallback_scroll_to(&mut self, top: usize) {
        if let Some(tb) = self.tasks_sidebar_mut() {
            tb.fallback.scroll_to(top);
            self.view.mark_scrolled();
        }
    }

    /// Jumps the evicted fallback preview in `Sidebar::Tasks` to row 0.
    pub(crate) fn tasks_fallback_jump_to_top(&mut self) {
        if let Some(tb) = self.tasks_sidebar_mut() {
            tb.fallback.jump_to_top();
            self.view.mark_scrolled();
        }
    }

    /// Pins the evicted fallback preview in place when toggling folds.
    pub(crate) fn tasks_fallback_pin_view(&mut self) {
        if let Some(tb) = self.tasks_sidebar_mut() {
            tb.fallback.pin_view();
        }
    }

    pub fn has_interaction(&self) -> bool {
        self.resident
            .current()
            .is_some_and(|session| session.interaction.is_some())
    }

    pub fn compacting(&self) -> bool {
        self.resident.current().is_some_and(Session::compacting)
    }

    /// Status-line text while something is in flight.
    pub fn status_label(&self) -> Option<&'static str> {
        self.resident.current().and_then(Session::status_label)
    }

    /// Elapsed time of the running turn, for the status line.
    pub fn busy_elapsed(&self) -> Option<Duration> {
        self.resident
            .current()
            .and_then(|session| session.live.as_ref())
            .map(|live| live.started.elapsed())
    }

    /// The transcript blocks, or an empty slice when no session is open.
    pub fn transcript_blocks(&self) -> &[Block] {
        self.resident
            .current()
            .map_or(&[], |session| session.transcript.blocks())
    }

    /// Rows the transcript showed in the last frame.
    pub fn viewport_rows(&self) -> usize {
        self.view.layout.viewport.height
    }

    /// Moves the transcript view by `delta` rows, switching to an anchored
    /// position so new output cannot move what is being read.
    pub fn scroll_by(&mut self, delta: isize) {
        if delta > 0
            && let Some(session) = self.resident.current_mut()
        {
            session.jump_to_top = false;
        }
        let layout = &self.view.layout;
        let total = layout.total_rows();
        let height = layout.viewport.height;
        if total <= height {
            // A fold can leave the top pinned below row zero even on a short page.
            if self.view.held {
                self.scroll_to(0);
            }
            if delta < 0 {
                self.load_older();
            }
            return;
        }
        let max_top = total - height;
        let top = match self.view.scroll {
            Scroll::Follow => max_top,
            Scroll::Anchor { block, offset } => layout.anchor_row(block, offset).min(max_top),
        };
        self.scroll_to(top.saturating_add_signed(delta));
    }

    /// Holds the top of the view where it is, so a block that folds or unfolds
    /// grows or shrinks downward instead of pushing the rows above it up.
    pub fn pin_view(&mut self) {
        if self.view.scroll == Scroll::Follow {
            let (block, offset) = self.view.layout.anchor(self.view.layout.viewport.top);
            self.view.scroll = Scroll::Anchor { block, offset };
        }
        self.view.held = true;
    }

    /// Jumps the foreground transcript to the very top, loading earlier pages if needed.
    pub fn jump_to_top(&mut self) {
        self.view.held = false;
        self.view.scroll = Scroll::Anchor {
            block: 0,
            offset: 0,
        };
        if let Some(session) = self.resident.current_mut()
            && session
                .history
                .as_ref()
                .is_some_and(crate::history::HistoryWindow::has_more)
        {
            session.jump_to_top = true;
            self.load_older();
        }
    }

    /// Puts transcript row `top` at the top of the view; the bottom follows.
    pub fn scroll_to(&mut self, top: usize) {
        self.view.held = false;
        if let Some(session) = self.resident.current_mut() {
            session.jump_to_top = false;
        }
        let (max_top, upwards, near_top, anchor) = {
            let layout = &self.view.layout;
            (
                layout.total_rows().saturating_sub(layout.viewport.height),
                top <= layout.viewport.top,
                top <= layout.viewport.height.max(1),
                layout.anchor(top),
            )
        };
        self.view.mark_scrolled();
        if top >= max_top {
            self.view.scroll = Scroll::Follow;
            return;
        }
        let (block, offset) = anchor;
        self.view.scroll = Scroll::Anchor { block, offset };
        // Reaching the top screenful asks for the next page regardless of
        // whether leading blocks are folded or absorbed.
        if upwards && (near_top || block <= 1) {
            self.load_older();
        }
    }

    fn selection_layout(&self) -> &Layout<RenderState> {
        if self.tasks_fallback_active()
            && let Some(tb) = self.tasks_sidebar()
        {
            &tb.fallback.layout
        } else {
            &self.view.layout
        }
    }

    /// The drag as text across the full logical row range, whether on-screen
    /// or scrolled off-screen during a multi-screen drag.
    pub fn selected_text(&self, drag: selection::Drag) -> Option<String> {
        let text = if let Some(surface) = &self.view.view_surface {
            let width = surface.area.width;
            selection::text(
                |row| surface.lines.get(row).map(|line| (line.clone(), 0..width)),
                width,
                drag,
            )
        } else {
            let layout = self.selection_layout();
            selection::text(
                |row| {
                    let line = layout.doc_line(row)?;
                    Some((line.to_string(), crate::ui::rails::content_cells(line)))
                },
                layout.viewport.width,
                drag,
            )
        };
        (!text.is_empty()).then_some(text)
    }

    /// Copies the complete content of the current detail view for `c`.
    pub fn copy_view(&mut self) {
        let text = self.view_text();
        if text.trim().is_empty() {
            self.notice(NoticeLevel::Info, "Nothing to copy here");
        } else {
            self.copy(text);
        }
    }

    fn view_text(&self) -> String {
        match &self.overlay {
            Overlay::Diff(diff) => diff::text(diff),
            Overlay::Error { text, .. } => crate::wrap::sanitize(text).into_owned(),
            _ => {
                let session = self.resident.current();
                let declared_window = session.and_then(|s| self.declared_context_window(s));
                views::context::text(session, declared_window, self.view.styles)
            }
        }
    }
}
