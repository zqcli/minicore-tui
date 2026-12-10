//! The one picker or view that owns input at a time. Its state lives in the
//! variant, so closing it drops everything it held.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::diff::DiffState;
use super::filter_list::FilterList;
use super::{Action, App, NoticeLevel, commands, find};
use crate::app::picker::fuzzy_match;
use crate::ui::sheets;
use minicore_host_core::{AgentSummary, ModelDescription, SessionSummary};
use minicore_host_protocol::{AgentId, SessionId, SessionRef};

/// Scope filter tab inside the `/sessions` (`Ctrl+R`) bottom sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionScope {
    #[default]
    All,
    Running,
    Workspace,
}

/// Counts driving the `/sessions` scope tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionScopeCounts {
    pub total: usize,
    pub running: usize,
    pub same_workspace: usize,
    pub has_multi_workspace: bool,
}

/// Active keyboard focus inside a two-pane conversation workspace (`/sessions`, `/tasks`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskFocus {
    List,
    Detail,
    Composer,
}

/// Persistent `/sessions` (`Ctrl+R`) left sidebar shell that coexists with the
/// foreground `Ctrl+E` conversation engine, bottom sheets, and sub-views.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionsSidebar {
    pub list: FilterList,
    pub selected_target: Option<SessionRef>,
    /// Display order, refreshed on open and catalog updates.
    pub rows: Vec<SessionRef>,
    /// Scope filter tab (`All` / `Running` / `Workspace`).
    pub scope: SessionScope,
    pub focus: TaskFocus,
    pub detail_open: bool,
    /// Inline rename draft `(target, draft_title)` in the left pane header.
    pub renaming: Option<(SessionRef, String)>,
    pub hit: crate::ui::views::split::SplitHitAreas,
    pub tab_hits: Vec<(ratatui::layout::Rect, SessionScope)>,
    pub tasks_hit: Option<ratatui::layout::Rect>,
    pub inbox_hit: Option<ratatui::layout::Rect>,
}

impl SessionsSidebar {
    pub fn new(rows: Vec<SessionRef>, current: Option<SessionRef>) -> Self {
        let selected = current
            .as_ref()
            .and_then(|cur| rows.iter().position(|r| r == cur))
            .unwrap_or(0);
        let selected_target = rows.get(selected).cloned().or(current);
        Self {
            list: FilterList::with_selected(selected),
            selected_target,
            rows,
            scope: SessionScope::All,
            focus: TaskFocus::List,
            detail_open: false,
            renaming: None,
            hit: crate::ui::views::split::SplitHitAreas::default(),
            tab_hits: Vec::new(),
            tasks_hit: None,
            inbox_hit: None,
        }
    }
}

/// Minimal read-only fallback viewer state used only when a selected task's
/// Host Session was evicted/reclaimed (e.g. a temporary `StorageMode::Memory`
/// child) or when the selected item is a standalone delegated history summary.
pub struct EvictedPreviewState {
    pub layout: crate::transcript::layout::Layout<crate::ui::transcript::RenderState>,
    pub scroll: super::Scroll,
    pub held: bool,
    pub scrollbar_grab: Option<usize>,
    pub fallback_scroll: usize,
    pub fallback_scrollbar: Option<(ratatui::layout::Rect, usize)>,
    pub unavailable_target: Option<SessionRef>,
}

impl Default for EvictedPreviewState {
    fn default() -> Self {
        Self {
            layout: crate::transcript::layout::Layout::default(),
            scroll: super::Scroll::Follow,
            held: false,
            scrollbar_grab: None,
            fallback_scroll: 0,
            fallback_scrollbar: None,
            unavailable_target: None,
        }
    }
}

impl std::fmt::Debug for EvictedPreviewState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EvictedPreviewState")
            .field("scroll", &self.scroll)
            .field("held", &self.held)
            .field("scrollbar_grab", &self.scrollbar_grab)
            .field("fallback_scroll", &self.fallback_scroll)
            .field("unavailable_target", &self.unavailable_target)
            .finish()
    }
}

impl EvictedPreviewState {
    pub fn reset(&mut self) {
        self.layout.clear();
        self.scroll = super::Scroll::Follow;
        self.held = false;
        self.scrollbar_grab = None;
        self.fallback_scroll = 0;
        self.fallback_scrollbar = None;
        self.unavailable_target = None;
    }

    pub(crate) fn scroll_by(&mut self, delta: isize) -> bool {
        let total = self.layout.total_rows();
        let height = self.layout.viewport.height;
        if total == 0 {
            self.fallback_scroll = self.fallback_scroll.saturating_add_signed(delta);
            return true;
        }
        if total <= height {
            return false;
        }
        let max_top = total - height;
        let top = match self.scroll {
            super::Scroll::Follow => max_top,
            super::Scroll::Anchor { block, offset } => {
                self.layout.anchor_row(block, offset).min(max_top)
            }
        };
        self.scroll_to(top.saturating_add_signed(delta));
        true
    }

    pub(crate) fn scroll_to(&mut self, top: usize) {
        self.held = false;
        let max_top = self
            .layout
            .total_rows()
            .saturating_sub(self.layout.viewport.height);
        if top >= max_top {
            self.scroll = super::Scroll::Follow;
        } else {
            let (block, offset) = self.layout.anchor(top);
            self.scroll = super::Scroll::Anchor { block, offset };
        }
    }

    pub(crate) fn jump_to_top(&mut self) {
        self.held = false;
        self.fallback_scroll = 0;
        self.scroll = super::Scroll::Anchor {
            block: 0,
            offset: 0,
        };
    }

    pub(crate) fn pin_view(&mut self) {
        if self.scroll == super::Scroll::Follow {
            let (block, offset) = self.layout.anchor(self.layout.viewport.top);
            self.scroll = super::Scroll::Anchor { block, offset };
        }
        self.held = true;
    }
}

/// Persistent `/tasks` (`Ctrl+B`) left sidebar shell that browses delegated
/// tasks of an anchored `root` conversation while reusing the foreground
/// `Ctrl+E` conversation engine for live/retained child sessions.
#[derive(Debug)]
pub struct TasksSidebar {
    pub root: SessionRef,
    pub list: FilterList,
    pub selected_target: Option<SessionRef>,
    pub focus: TaskFocus,
    pub detail_open: bool,
    pub hit: crate::ui::views::split::SplitHitAreas,
    pub inbox_hit: Option<ratatui::layout::Rect>,
    pub tasks_hit: Option<ratatui::layout::Rect>,
    pub tab_hits: Vec<(ratatui::layout::Rect, usize)>,
    pub fallback: Box<EvictedPreviewState>,
}

impl TasksSidebar {
    pub fn new(root: SessionRef) -> Self {
        Self {
            root,
            list: FilterList::new(),
            selected_target: None,
            focus: TaskFocus::List,
            detail_open: false,
            hit: crate::ui::views::split::SplitHitAreas::default(),
            inbox_hit: None,
            tasks_hit: None,
            tab_hits: Vec::new(),
            fallback: Box::default(),
        }
    }
}

/// Persistent left sidebar workspace (`/sessions` via `Ctrl+R` or `/tasks`
/// via `Ctrl+B`) that coexists with the foreground `Ctrl+E` conversation engine,
/// bottom sheets, and full-screen sub-views.
#[derive(Debug)]
pub enum Sidebar {
    Sessions(SessionsSidebar),
    Tasks(TasksSidebar),
}

impl Sidebar {
    pub fn focus(&self) -> TaskFocus {
        match self {
            Self::Sessions(sb) => sb.focus,
            Self::Tasks(tb) => tb.focus,
        }
    }

    pub fn set_focus(&mut self, focus: TaskFocus) {
        match self {
            Self::Sessions(sb) => sb.focus = focus,
            Self::Tasks(tb) => tb.focus = focus,
        }
    }

    pub fn detail_open(&self) -> bool {
        match self {
            Self::Sessions(sb) => sb.detail_open,
            Self::Tasks(tb) => tb.detail_open,
        }
    }

    pub fn set_detail_open(&mut self, open: bool) {
        match self {
            Self::Sessions(sb) => sb.detail_open = open,
            Self::Tasks(tb) => tb.detail_open = open,
        }
    }

    pub fn list(&self) -> &FilterList {
        match self {
            Self::Sessions(sb) => &sb.list,
            Self::Tasks(tb) => &tb.list,
        }
    }

    pub fn list_mut(&mut self) -> &mut FilterList {
        match self {
            Self::Sessions(sb) => &mut sb.list,
            Self::Tasks(tb) => &mut tb.list,
        }
    }

    pub fn hit(&self) -> &crate::ui::views::split::SplitHitAreas {
        match self {
            Self::Sessions(sb) => &sb.hit,
            Self::Tasks(tb) => &tb.hit,
        }
    }

    pub fn as_sessions(&self) -> Option<&SessionsSidebar> {
        match self {
            Self::Sessions(sb) => Some(sb),
            Self::Tasks(_) => None,
        }
    }

    pub fn as_sessions_mut(&mut self) -> Option<&mut SessionsSidebar> {
        match self {
            Self::Sessions(sb) => Some(sb),
            Self::Tasks(_) => None,
        }
    }

    pub fn as_tasks(&self) -> Option<&TasksSidebar> {
        match self {
            Self::Tasks(tb) => Some(tb),
            Self::Sessions(_) => None,
        }
    }

    pub fn as_tasks_mut(&mut self) -> Option<&mut TasksSidebar> {
        match self {
            Self::Tasks(tb) => Some(tb),
            Self::Sessions(_) => None,
        }
    }
}

#[derive(Debug)]
pub enum Overlay {
    None,
    /// An irreversible action, stated with what it affects; only `y` runs it.
    Confirm {
        title: String,
        lines: Vec<String>,
        action: super::Action,
        /// Parent picker/view to restore after confirming or cancelling.
        return_to: Option<Box<Overlay>>,
    },
    Unconfirmed {
        selected: usize,
        mode: super::unconfirmed::ReviewMode,
    },
    /// The inline command list; its filter is the composer's `/name`.
    Palette {
        selected: usize,
    },
    Agents(FilterList),
    AgentDelete {
        agent_id: AgentId,
        name: String,
        sessions: Vec<(SessionId, String)>,
        selected: usize,
        /// Parent picker/view to restore after confirming or cancelling.
        return_to: Option<Box<Overlay>>,
    },
    Models(FilterList),
    Network(FilterList),
    Reasoning {
        selected: usize,
    },
    /// The inline Host file browser; its filter never edits the draft.
    Files(Box<super::files::FileBrowser>),
    /// Interactive workspace directory switcher (`/workspace` or footer click).
    Workspace(Box<super::workspace::WorkspacePicker>),
    Context {
        scroll: usize,
    },
    /// `/session`; facts come from its native info, state and context.
    SessionInfo {
        scroll: usize,
    },
    Help(FilterList),
    Error {
        text: String,
        scroll: usize,
        visible_rows: usize,
    },
    /// `/remote`: exposes the embedded Host over WSS/WS and displays
    /// live connection details while terminal control is handed off.
    Remote {
        show_key: bool,
        scroll: usize,
    },
    Diff(Box<DiffState>),
    Tree(Box<super::tree::TreeState>),
    Mermaid(Box<super::mermaid::Mermaid>),
    /// Find in the transcript.
    Find {
        query: String,
        matches: Vec<find::FindMatch>,
        current: usize,
    },
    /// `/usage` full-screen usage and activity view.
    Usage(super::usage::UsageOverlay),
    /// Unified bottom sheet for queued User & Agent inbox messages.
    Inbox {
        tab: super::inbox::InboxTab,
        target_scope: Option<(SessionRef, String)>,
        list: FilterList,
        filtering: bool,
        confirm_delete: Option<super::inbox::InboxEntryKey>,
        return_to: Option<Box<Overlay>>,
    },
}

impl Overlay {
    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    /// A full-screen view, which hides the transcript and the keys of the composer.
    pub fn is_view(&self) -> bool {
        matches!(
            self,
            Self::Diff(_)
                | Self::Mermaid(_)
                | Self::Help(_)
                | Self::Error { .. }
                | Self::Context { .. }
                | Self::SessionInfo { .. }
                | Self::Remote { .. }
                | Self::Usage(_)
        )
    }
}

/// A picker or view a command or key opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Panel {
    Unconfirmed,
    Sessions,
    Agents,
    AgentDelete,
    Models,
    Network,
    Reasoning,
    Delegations,
    Files,
    Workspace,
    Context,
    SessionInfo,
    Help,
    Error,
    Diff,
    Find,
}

/// Generalized async task view item projected from native Host state. Today
/// populated by delegated Agent sessions; future async commands/tools join the
/// same list without changing the inspector UI.
pub enum AsyncTaskItem<'a> {
    Agent(&'a crate::transcript::agent_card::AgentCard),
    StandaloneDelegated {
        summary: crate::ui::delegated::Summary,
    },
}

impl<'a> AsyncTaskItem<'a> {
    pub fn kind_label(&self) -> &'static str {
        match self {
            Self::Agent(_) | Self::StandaloneDelegated { .. } => "agent",
        }
    }

    pub fn session_id(&self) -> &str {
        match self {
            Self::Agent(card) => card.key.child.session_id.as_str(),
            Self::StandaloneDelegated { summary } => summary.session_id.as_str(),
        }
    }

    pub fn short_id(&self) -> &str {
        short_session_id(self.session_id())
    }

    pub fn task_name(&self) -> Option<&str> {
        match self {
            Self::Agent(card) => card
                .association
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty()),
            Self::StandaloneDelegated { .. } => None,
        }
    }

    pub fn parent_session(&self) -> Option<&SessionRef> {
        match self {
            Self::Agent(card) => Some(&card.association.parent),
            Self::StandaloneDelegated { .. } => None,
        }
    }

    pub fn dispatched_by(
        &self,
        root: Option<&SessionRef>,
        names: &std::collections::HashMap<String, String>,
    ) -> Option<String> {
        let parent = self.parent_session()?;
        if root.is_some_and(|r| r == parent) {
            return Some("from main".to_owned());
        }
        let short = short_session_id(parent.session_id.as_str());
        if let Some(name) = names.get(parent.session_id.as_str()) {
            Some(format!("from {name} ({short})"))
        } else {
            Some(format!("from #{short}"))
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Agent(card) => crate::ui::agent_cards::task(card),
            Self::StandaloneDelegated { summary, .. } => {
                if let Some(member) = summary.member.as_deref().filter(|m| !m.trim().is_empty()) {
                    crate::wrap::sanitize(member.trim()).into_owned()
                } else if let Some(answer) = summary
                    .answer
                    .as_deref()
                    .and_then(|text| text.lines().find(|line| !line.trim().is_empty()))
                {
                    crate::wrap::sanitize(answer.trim()).into_owned()
                } else {
                    format!("Delegated Session {}", self.short_id())
                }
            }
        }
    }

    /// Authoritative unified lifecycle status for this async task item (`None` = released/unloaded).
    pub fn effective_status(&self, app: &App) -> Option<minicore_host_protocol::SessionStatus> {
        match self {
            Self::Agent(card) => {
                if card.history_unavailable {
                    return None;
                }
                if let Some(session) = app.resident.find(&card.key.child) {
                    return Some(session.status());
                }
                if let Some(state) = &card.state {
                    return Some(state.data.status);
                }
                if let Some(summary) = app.session_summary(&card.key.child) {
                    return Some(summary.status);
                }
                card.live_status()
            }
            Self::StandaloneDelegated { .. } => None,
        }
    }

    /// Orthogonal outcome of the most recently settled Turn, if any.
    pub fn effective_last_outcome(&self, app: &App) -> Option<minicore_host_protocol::TurnOutcome> {
        match self {
            Self::Agent(card) => app
                .resident
                .find(&card.key.child)
                .and_then(|s| s.last_outcome())
                .or_else(|| card.state.as_ref().and_then(|s| s.data.last_outcome))
                .or_else(|| {
                    app.session_summary(&card.key.child)
                        .and_then(|s| s.last_outcome)
                })
                .or_else(|| card.outcome()),
            Self::StandaloneDelegated { summary, .. } => match summary.outcome.as_str() {
                "completed" => Some(minicore_host_protocol::TurnOutcome::Completed),
                "failed" => Some(minicore_host_protocol::TurnOutcome::Failed),
                "cancelled" => Some(minicore_host_protocol::TurnOutcome::Cancelled),
                _ => None,
            },
        }
    }

    pub fn status_label(&self, app: &App) -> String {
        match self {
            Self::Agent(card) => {
                let state_data = app
                    .resident
                    .find(&card.key.child)
                    .map(|s| &s.state.data)
                    .or_else(|| card.state.as_ref().map(|s| &s.data));
                crate::ui::agent_cards::status_with_state(
                    card,
                    state_data,
                    self.effective_status(app),
                    self.effective_last_outcome(app),
                )
            }
            Self::StandaloneDelegated { summary, .. } => match summary.outcome.as_str() {
                "failed" => "released · failed".to_owned(),
                "cancelled" => "released · cancelled".to_owned(),
                _ => "released".to_owned(),
            },
        }
    }

    pub fn agent_name(&self, app: &App) -> Option<String> {
        match self {
            Self::Agent(card) => card
                .agent_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or_else(|| {
                    app.catalog
                        .agents
                        .iter()
                        .find(|a| a.id == card.key.child.agent_id)
                        .map(|a| a.name.clone())
                        .filter(|s| !s.trim().is_empty())
                }),
            Self::StandaloneDelegated { .. } => None,
        }
    }

    pub fn agent_short_id(&self) -> Option<&str> {
        match self {
            Self::Agent(card) => Some(short_session_id(card.key.child.agent_id.as_str())),
            Self::StandaloneDelegated { .. } => None,
        }
    }

    pub fn role_name(&self, app: &App) -> Option<String> {
        match self {
            Self::Agent(card) => app
                .resident
                .find(&card.key.child)
                .map(|s| s.info.config.role.name.clone())
                .filter(|r| !r.trim().is_empty())
                .or_else(|| {
                    app.session_summary(&card.key.child)
                        .map(|s| s.role.clone())
                        .filter(|r| !r.trim().is_empty())
                })
                .or_else(|| {
                    card.role_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|r| !r.is_empty())
                        .map(str::to_owned)
                })
                .or_else(|| {
                    app.catalog
                        .agents
                        .iter()
                        .find(|a| a.id == card.key.child.agent_id)
                        .map(|a| a.role.clone())
                        .filter(|r| !r.trim().is_empty())
                }),
            Self::StandaloneDelegated { .. } => None,
        }
    }

    pub fn pending_inbox(&self, app: &App) -> (usize, usize) {
        match self {
            Self::Agent(card) => {
                super::inbox::session_pending_counts(app, &card.key.child, card.state.as_ref())
            }
            Self::StandaloneDelegated { .. } => (0, 0),
        }
    }

    pub fn needs_input(&self, app: &App) -> bool {
        self.effective_status(app) == Some(minicore_host_protocol::SessionStatus::WaitingInput)
    }

    pub fn is_running(&self, app: &App) -> bool {
        matches!(
            self.effective_status(app),
            Some(
                minicore_host_protocol::SessionStatus::Running
                    | minicore_host_protocol::SessionStatus::Compacting
                    | minicore_host_protocol::SessionStatus::Blocked
            )
        )
    }

    pub fn is_idle(&self, app: &App) -> bool {
        self.effective_status(app) == Some(minicore_host_protocol::SessionStatus::Idle)
    }

    pub fn is_closed(&self, app: &App) -> bool {
        matches!(
            self.effective_status(app),
            Some(
                minicore_host_protocol::SessionStatus::Closing
                    | minicore_host_protocol::SessionStatus::Closed
            ) | None
        )
    }

    pub fn is_failed(&self, app: &App) -> bool {
        !self.is_running(app)
            && !self.needs_input(app)
            && self.effective_last_outcome(app) == Some(minicore_host_protocol::TurnOutcome::Failed)
    }

    pub fn is_paused(&self, app: &App) -> bool {
        self.effective_status(app) == Some(minicore_host_protocol::SessionStatus::Paused)
    }

    pub fn is_compacting(&self, app: &App) -> bool {
        self.effective_status(app) == Some(minicore_host_protocol::SessionStatus::Compacting)
    }

    /// Concise live status / tool rounds / inbox indicator for row 2 of the 2-line Tasks card.
    pub fn status_line(&self, app: &App) -> String {
        match self {
            Self::Agent(card) => {
                let mut detail = self.status_label(app);
                if let Some((_, turn)) = &card.turn
                    && turn.tool_rounds > 0
                {
                    detail.push_str(&format!(
                        " · {}",
                        crate::ui::blocks::plural(turn.tool_rounds, "tool round")
                    ));
                }
                let (steer, follow) = self.pending_inbox(app);
                if steer > 0 || follow > 0 {
                    let mut badge = Vec::new();
                    if steer > 0 {
                        badge.push(format!("{steer}⇥"));
                    }
                    if follow > 0 {
                        badge.push(format!("{follow}↳"));
                    }
                    detail.push_str(&format!(" · {}", badge.join(" ")));
                }
                detail
            }
            Self::StandaloneDelegated { .. } => {
                format!("{} · unloaded origin", self.status_label(app))
            }
        }
    }

    fn priority(&self, app: &App) -> u8 {
        match self.effective_status(app) {
            Some(minicore_host_protocol::SessionStatus::WaitingInput) => 0,
            Some(
                minicore_host_protocol::SessionStatus::Running
                | minicore_host_protocol::SessionStatus::Compacting
                | minicore_host_protocol::SessionStatus::Blocked,
            ) => 1,
            Some(minicore_host_protocol::SessionStatus::Paused) => 2,
            Some(minicore_host_protocol::SessionStatus::Idle) => {
                if self.effective_last_outcome(app)
                    == Some(minicore_host_protocol::TurnOutcome::Failed)
                {
                    3
                } else {
                    4
                }
            }
            Some(
                minicore_host_protocol::SessionStatus::Closing
                | minicore_host_protocol::SessionStatus::Closed,
            )
            | None => 5,
        }
    }

    pub fn glyph(
        &self,
        app: &App,
        styles: crate::ui::theme::Styles,
    ) -> (&'static str, ratatui::style::Style) {
        crate::ui::agent_cards::glyph_for(
            self.effective_status(app),
            self.effective_last_outcome(app),
            styles,
        )
    }

    pub fn matches_filter(&self, filter: &str, app: &App) -> bool {
        let query = filter.trim();
        if query.is_empty() {
            return true;
        }
        let agent = self.agent_name(app).unwrap_or_default();
        let role = self.role_name(app).unwrap_or_default();
        let mut status = self.status_label(app);
        match self.effective_status(app) {
            Some(minicore_host_protocol::SessionStatus::WaitingInput) => {
                status.push_str(" waiting_input needs input");
            }
            Some(minicore_host_protocol::SessionStatus::Running) => {
                status.push_str(" running");
            }
            Some(minicore_host_protocol::SessionStatus::Compacting) => {
                status.push_str(" compacting running");
            }
            Some(minicore_host_protocol::SessionStatus::Blocked) => {
                status.push_str(" blocked running");
            }
            Some(minicore_host_protocol::SessionStatus::Paused) => {
                status.push_str(" paused");
            }
            Some(minicore_host_protocol::SessionStatus::Idle) => {
                status.push_str(" idle");
            }
            Some(minicore_host_protocol::SessionStatus::Closing) => {
                status.push_str(" closing closed");
            }
            Some(minicore_host_protocol::SessionStatus::Closed) => {
                status.push_str(" closed");
            }
            None => {
                status.push_str(" released closed");
            }
        }
        match self.effective_last_outcome(app) {
            Some(minicore_host_protocol::TurnOutcome::Failed) => status.push_str(" failed"),
            Some(minicore_host_protocol::TurnOutcome::Cancelled) => status.push_str(" cancelled"),
            Some(minicore_host_protocol::TurnOutcome::Completed) => {
                status.push_str(" completed done");
            }
            None => {}
        }
        let (member, task_text, ids) = match self {
            Self::Agent(card) => (
                card.association.name.as_deref().unwrap_or(""),
                card.task.as_str(),
                format!(
                    "{} {} {}",
                    card.key.child.session_id,
                    card.key.child.agent_id,
                    card.association.parent.session_id,
                ),
            ),
            Self::StandaloneDelegated { summary } => (
                summary.member.as_deref().unwrap_or(""),
                summary.answer.as_deref().unwrap_or(""),
                summary.session_id.clone(),
            ),
        };
        let agent_id = match self {
            Self::Agent(card) => card.key.child.agent_id.as_str(),
            Self::StandaloneDelegated { .. } => "",
        };
        let combined = format!(
            "{} {} {} {} {} {}",
            self.kind_label(),
            member,
            agent,
            role,
            task_text,
            status,
        );
        let combined_lower = combined.to_lowercase();
        let ids_lower = ids.to_lowercase();
        let field_matches = |haystack: &str, needle: &str| -> bool {
            let needle = needle.trim();
            if needle.is_empty() {
                return true;
            }
            haystack.to_lowercase().contains(&needle.to_lowercase())
                || fuzzy_match(haystack, needle)
        };
        for raw_token in query.split_whitespace() {
            let lower = raw_token.to_lowercase();
            let matched = if let Some(val) = lower
                .strip_prefix("agent:")
                .or_else(|| lower.strip_prefix("a:"))
            {
                field_matches(&agent, val) || field_matches(agent_id, val)
            } else if let Some(val) = lower
                .strip_prefix("role:")
                .or_else(|| lower.strip_prefix("r:"))
            {
                field_matches(&role, val)
            } else if let Some(val) = lower
                .strip_prefix("status:")
                .or_else(|| lower.strip_prefix("s:"))
            {
                field_matches(&status, val)
            } else {
                combined_lower.contains(&lower)
                    || ids_lower.contains(&lower)
                    || fuzzy_match(&combined, raw_token)
            };
            if !matched {
                return false;
            }
        }
        true
    }

    pub fn copy_text(&self) -> String {
        match self {
            Self::Agent(card) => crate::ui::agent_cards::copy_text(card),
            Self::StandaloneDelegated { summary, .. } => crate::ui::delegated::copy_text(summary),
        }
    }

    pub fn open_target(&self) -> Option<(SessionRef, bool)> {
        match self {
            Self::Agent(card) => Some((card.association.child.clone(), card.history_unavailable)),
            Self::StandaloneDelegated { .. } => None,
        }
    }

    pub fn origin_target(&self) -> Option<(SessionRef, minicore_host_protocol::ToolCallRef)> {
        match self {
            Self::Agent(card) => Some((
                card.association.parent.clone(),
                card.association.origin.clone(),
            )),
            Self::StandaloneDelegated { .. } => None,
        }
    }
}

/// The root conversation whose delegated tasks are currently in scope:
/// the anchored `root` when `Sidebar::Tasks` is open, else the current session.
pub(crate) fn tasks_root(app: &App) -> Option<SessionRef> {
    if let Some(tb) = app.tasks_sidebar() {
        Some(tb.root.clone())
    } else {
        app.resident.current().map(super::Session::address)
    }
}

/// Cards in the same precedence order as the Tasks list: `root` transcript
/// newest first, followed by root-scoped cards retained outside that transcript.
fn task_cards_for<'a>(
    resident: &'a super::resident::Sessions,
    cards: &'a super::agent_cards::Cards,
    root: &SessionRef,
) -> impl Iterator<Item = &'a crate::transcript::agent_card::AgentCard> {
    let root_owned = root.clone();
    resident
        .find(root)
        .into_iter()
        .flat_map(|session| {
            session
                .transcript
                .blocks()
                .iter()
                .rev()
                .filter_map(|block| match block {
                    crate::transcript::Block::Tool(call) => call.agent_card.as_deref(),
                    _ => None,
                })
        })
        .chain(cards.cards_for_root(root_owned, resident))
}

/// Resolve one explicitly selected child under `root` without building, filtering
/// and sorting the entire Tasks list. An active delegation still wins over an older result.
pub(crate) fn task_card_for<'a>(
    resident: &'a super::resident::Sessions,
    cards: &'a super::agent_cards::Cards,
    root: &SessionRef,
    target: &SessionRef,
) -> Option<&'a crate::transcript::agent_card::AgentCard> {
    let mut completed = None;
    for card in
        task_cards_for(resident, cards, root).filter(|card| &card.association.child == target)
    {
        if card.outcome().is_none() {
            return Some(card);
        }
        completed.get_or_insert(card);
    }
    completed
}

/// Unique agent tasks under `root`, without parsing historical result messages or
/// sorting the visible list. Animation needs only this live-state projection.
fn agent_tasks_for<'a>(
    app: &'a App,
    root: &SessionRef,
) -> impl Iterator<Item = &'a crate::transcript::agent_card::AgentCard> {
    let (active, completed): (Vec<_>, Vec<_>) =
        task_cards_for(&app.resident, &app.agent_cards, root)
            .partition(|card| card.outcome().is_none());
    let mut seen = std::collections::HashSet::new();
    active
        .into_iter()
        .chain(completed)
        .filter(move |card| seen.insert(card.key.child.session_id.as_str()))
}

pub(super) fn has_running_tasks(app: &App) -> bool {
    let Some(root) = tasks_root(app) else {
        return false;
    };
    agent_tasks_for(app, &root).any(|card| AsyncTaskItem::Agent(card).is_running(app))
}

#[derive(Default)]
pub(crate) struct TaskCounts {
    pub needs_input: usize,
    pub running: usize,
    pub paused: usize,
    pub idle: usize,
    pub failed: usize,
    pub closed: usize,
}

pub(crate) fn task_counts(app: &App, items: &[AsyncTaskItem<'_>]) -> TaskCounts {
    use minicore_host_protocol::{SessionStatus, TurnOutcome};
    let mut counts = TaskCounts::default();
    for item in items {
        match item.effective_status(app) {
            Some(SessionStatus::WaitingInput) => counts.needs_input += 1,
            Some(SessionStatus::Running | SessionStatus::Compacting | SessionStatus::Blocked) => {
                counts.running += 1
            }
            Some(SessionStatus::Paused) => counts.paused += 1,
            Some(SessionStatus::Idle) => {
                counts.idle += 1;
                counts.failed +=
                    usize::from(item.effective_last_outcome(app) == Some(TurnOutcome::Failed));
            }
            Some(SessionStatus::Closing | SessionStatus::Closed) | None => counts.closed += 1,
        }
    }
    counts
}

/// All async tasks for `root`, aggregated per unique child Session.
pub(crate) fn task_items_for<'a>(app: &'a App, root: &SessionRef) -> Vec<AsyncTaskItem<'a>> {
    let mut items: Vec<_> = agent_tasks_for(app, root)
        .map(AsyncTaskItem::Agent)
        .collect();
    let mut seen_sessions: std::collections::HashSet<_> = items
        .iter()
        .map(|item| item.session_id().to_owned())
        .collect();
    if let Some(session) = app.resident.find(root) {
        for block in session.transcript.blocks().iter().rev() {
            if let crate::transcript::Block::User {
                kind: crate::transcript::UserKind::Delegated,
                text,
                ..
            } = block
                && let Some(summary) = crate::ui::delegated::summary(text)
                && seen_sessions.insert(summary.session_id.clone())
            {
                items.push(AsyncTaskItem::StandaloneDelegated { summary });
            }
        }
    }
    items
}

/// All async tasks for the active scope (`TasksSidebar.root` when open, else current).
/// The activity dock can count these without paying for display order.
pub(crate) fn task_items(app: &App) -> Vec<AsyncTaskItem<'_>> {
    let Some(root) = tasks_root(app) else {
        return Vec::new();
    };
    task_items_for(app, &root)
}

/// Tasks list for `root`, ordered: waiting input, running, paused, failed, idle, closed/released.
pub fn async_tasks_for<'a>(app: &'a App, root: &SessionRef) -> Vec<AsyncTaskItem<'a>> {
    let mut items = task_items_for(app, root);
    items.sort_by_key(|item| item.priority(app));
    items
}

/// Tasks list order: waiting input, running, paused, failed, idle, then closed/released.
pub fn async_tasks(app: &App) -> Vec<AsyncTaskItem<'_>> {
    let mut items = task_items(app);
    items.sort_by_key(|item| item.priority(app));
    items
}

pub fn matching_async_tasks<'a>(
    app: &App,
    items: &'a [AsyncTaskItem<'a>],
    filter: &str,
) -> Vec<&'a AsyncTaskItem<'a>> {
    items
        .iter()
        .filter(|item| item.matches_filter(filter, app))
        .collect()
}

impl Panel {
    /// Whether the panel reads a session, so a draft has nothing to show in it.
    fn needs_session(&self) -> bool {
        matches!(self, Self::Context | Self::SessionInfo | Self::Diff)
    }
}

/// One selectable entry inside the `/network` bottom sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkChoice {
    pub name: String,
    pub description: Option<String>,
    pub proxy: Option<String>,
    pub no_proxy: Option<String>,
    pub has_ca_cert: bool,
    pub connect_timeout_ms: Option<u64>,
    pub is_direct: bool,
    pub available: bool,
    pub unavailable_reason: Option<String>,
}

/// The outbound network choices matching `filter` (by name, description, or proxy).
pub fn matching_networks<'a>(choices: &'a [NetworkChoice], filter: &str) -> Vec<&'a NetworkChoice> {
    let query = filter.trim();
    choices
        .iter()
        .filter(|choice| {
            if query.is_empty() {
                return true;
            }
            fuzzy_match(&choice.name, query)
                || choice
                    .description
                    .as_deref()
                    .is_some_and(|desc| fuzzy_match(desc, query))
                || choice
                    .proxy
                    .as_deref()
                    .is_some_and(|proxy| fuzzy_match(proxy, query))
        })
        .collect()
}

/// The models whose id fuzzy-matches `filter`, in catalog order.
pub fn matching_models<'a>(
    models: &'a [ModelDescription],
    filter: &str,
) -> Vec<&'a ModelDescription> {
    models
        .iter()
        .filter(|model| fuzzy_match(model.model.as_str(), filter.trim()))
        .collect()
}

pub fn session_title(info: &SessionSummary) -> Option<&str> {
    info.title
        .as_deref()
        .filter(|title| !title.trim().is_empty())
}

/// A preview is a display fallback, never a persisted or editable title.
pub fn session_label(info: &SessionSummary) -> &str {
    session_title(info)
        .or_else(|| {
            info.first_user_preview
                .as_deref()
                .filter(|text| !text.is_empty())
        })
        .unwrap_or_else(|| short_session_id(info.id.as_str()))
}

/// The folder a session's workspace ends in.
pub fn workspace_name(info: &SessionSummary) -> Option<Cow<'_, str>> {
    Path::new(&info.workspace.as_ref()?.path)
        .file_name()
        .map(|name| name.to_string_lossy())
}

/// The first six symbols of a native ID, enough to scan a picker row.
pub fn short_session_id(id: &str) -> &str {
    &id[..id.len().min(6)]
}

pub fn session_target(info: &SessionSummary) -> SessionRef {
    SessionRef {
        agent_id: info.agent_id.clone(),
        session_id: info.id.clone(),
    }
}

pub fn matching_agents<'a>(agents: &'a [AgentSummary], filter: &str) -> Vec<&'a AgentSummary> {
    let query = filter.to_lowercase();
    agents
        .iter()
        .filter(|agent| {
            format!("{} {}", agent.name, agent.id)
                .to_lowercase()
                .contains(&query)
        })
        .collect()
}

pub fn matching_sessions<'a>(
    rows: impl IntoIterator<Item = &'a SessionSummary>,
    filter: &str,
) -> Vec<&'a SessionSummary> {
    let filter = filter.trim();
    rows.into_iter()
        .filter(|info| {
            info.delegated_by.is_none()
                && (filter.is_empty()
                    || fuzzy_match(session_label(info), filter)
                    || info
                        .first_user_preview
                        .as_deref()
                        .is_some_and(|text| fuzzy_match(text, filter))
                    || fuzzy_match(info.id.as_str(), filter)
                    || fuzzy_match(info.agent_id.as_str(), filter)
                    || workspace_name(info).is_some_and(|name| fuzzy_match(&name, filter)))
        })
        .collect()
}

/// Orders top-level and forked sessions as a DFS forest grouped by `tree_parent`.
/// Each root family and sibling group is sorted by the most recent activity in
/// its subtree so working inside a forked child keeps its family at the top.
/// Missing parents and defensive cycles promote cleanly to top-level roots.
#[cfg(test)]
pub(crate) fn order_session_tree<'a>(sessions: &[&'a SessionSummary]) -> Vec<&'a SessionSummary> {
    order_session_tree_by(sessions, |info| (usize::MAX, false, info.last_activity_at))
}

/// Orders `sessions` in DFS parent→child tree order while ranking every root
/// and sibling subtree by its best `(live_rank, same_workspace, last_activity_at)`.
/// Because sorting happens at the subtree level before DFS emission, forked
/// children always remain grouped directly under their parent.
pub(crate) fn order_session_tree_by<'a, F>(
    sessions: &[&'a SessionSummary],
    mut priority: F,
) -> Vec<&'a SessionSummary>
where
    F: FnMut(&SessionSummary) -> (usize, bool, minicore_host_protocol::Timestamp),
{
    let n = sessions.len();
    if n <= 1 {
        return sessions.to_vec();
    }
    let index_by_ref: HashMap<(&AgentId, &SessionId), usize> = sessions
        .iter()
        .enumerate()
        .map(|(i, s)| ((&s.agent_id, &s.id), i))
        .collect();

    let mut parent_of: Vec<Option<usize>> = vec![None; n];
    for (i, s) in sessions.iter().enumerate() {
        let Some(parent_ref) = &s.tree_parent else {
            continue;
        };
        let Some(&p) = index_by_ref.get(&(&parent_ref.agent_id, &parent_ref.session_id)) else {
            continue;
        };
        if p == i {
            continue;
        }
        parent_of[i] = Some(p);
    }

    // Break any defensive cycle by detaching the back-edge into a root.
    let mut state = vec![0u8; n]; // 0 = unvisited, 1 = visiting, 2 = done
    for start in 0..n {
        if state[start] != 0 {
            continue;
        }
        let mut cur = start;
        let mut chain = Vec::new();
        while state[cur] == 0 {
            state[cur] = 1;
            chain.push(cur);
            if let Some(p) = parent_of[cur] {
                if state[p] == 1 {
                    parent_of[cur] = None;
                    break;
                }
                cur = p;
            } else {
                break;
            }
        }
        for node in chain {
            state[node] = 2;
        }
    }

    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots = Vec::new();
    for (i, parent) in parent_of.iter().enumerate() {
        match parent {
            Some(p) => children[*p].push(i),
            None => roots.push(i),
        }
    }

    type Rank = (usize, bool, minicore_host_protocol::Timestamp);
    let node_rank: Vec<Rank> = sessions.iter().map(|s| priority(s)).collect();
    let mut subtree_rank: Vec<Option<Rank>> = vec![None; n];

    fn better(a: Rank, b: Rank) -> bool {
        // Smaller live_rank wins; then same_workspace=true wins; then newer timestamp wins.
        (a.0, std::cmp::Reverse((a.1, a.2))) < (b.0, std::cmp::Reverse((b.1, b.2)))
    }

    fn compute_rank(
        i: usize,
        node_rank: &[Rank],
        children: &[Vec<usize>],
        memo: &mut [Option<Rank>],
    ) -> Rank {
        if let Some(rank) = memo[i] {
            return rank;
        }
        let mut best = node_rank[i];
        for &c in &children[i] {
            let child_rank = compute_rank(c, node_rank, children, memo);
            if better(child_rank, best) {
                best = child_rank;
            }
        }
        memo[i] = Some(best);
        best
    }
    for i in 0..n {
        compute_rank(i, &node_rank, &children, &mut subtree_rank);
    }

    let cmp = |&a: &usize, &b: &usize| {
        let ra = subtree_rank[a].unwrap();
        let rb = subtree_rank[b].unwrap();
        (ra.0, std::cmp::Reverse((ra.1, ra.2)))
            .cmp(&(rb.0, std::cmp::Reverse((rb.1, rb.2))))
            .then_with(|| {
                sessions[b]
                    .last_activity_at
                    .cmp(&sessions[a].last_activity_at)
            })
            .then_with(|| sessions[a].agent_id.cmp(&sessions[b].agent_id))
            .then_with(|| sessions[a].id.cmp(&sessions[b].id))
    };
    roots.sort_by(cmp);
    for list in &mut children {
        list.sort_by(cmp);
    }

    let mut out = Vec::with_capacity(n);
    fn emit<'a>(
        i: usize,
        sessions: &[&'a SessionSummary],
        children: &[Vec<usize>],
        out: &mut Vec<&'a SessionSummary>,
    ) {
        out.push(sessions[i]);
        for &c in &children[i] {
            emit(c, sessions, children, out);
        }
    }
    for r in roots {
        emit(r, sessions, &children, &mut out);
    }
    out
}

impl App {
    /// Native Agent catalogs are the sole owner of Session summaries.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionSummary> {
        self.catalog.sessions()
    }

    pub fn session_summary(&self, target: &SessionRef) -> Option<&SessionSummary> {
        self.catalog.session_summary(target)
    }

    /// Whether a top-level Session is currently running or actively awaiting
    /// user attention (`running`, `waiting_input`, `paused`, `compacting`, `blocked`).
    pub(crate) fn session_is_running(&self, info: &SessionSummary) -> bool {
        let target = session_target(info);
        if let Some(live) = self.resident.find(&target) {
            return live.status().is_active();
        }
        info.status.is_active()
    }

    pub(crate) fn picker_session_rows(&self, rows: &[SessionRef]) -> Vec<&SessionSummary> {
        let catalog: HashMap<_, _> = self
            .sessions()
            .map(|info| ((&info.agent_id, &info.id), info))
            .collect();
        rows.iter()
            .filter_map(|target| {
                catalog
                    .get(&(&target.agent_id, &target.session_id))
                    .copied()
            })
            .collect()
    }

    pub(crate) fn picker_sessions_scoped(
        &self,
        rows: &[SessionRef],
        scope: SessionScope,
        filter: &str,
    ) -> Vec<&SessionSummary> {
        self.filter_picker_sessions(&self.picker_session_rows(rows), scope, filter)
    }

    pub(crate) fn filter_picker_sessions<'a>(
        &self,
        rows: &[&'a SessionSummary],
        scope: SessionScope,
        filter: &str,
    ) -> Vec<&'a SessionSummary> {
        let workspace = self.nav.workspace.to_string_lossy();
        matching_sessions(
            rows.iter().copied().filter(|info| match scope {
                SessionScope::All => true,
                SessionScope::Running => self.session_is_running(info),
                SessionScope::Workspace => info
                    .workspace
                    .as_ref()
                    .is_some_and(|value| value.path == workspace),
            }),
            filter,
        )
    }

    pub(crate) fn sessions_scope_counts(&self, rows: &[SessionRef]) -> SessionScopeCounts {
        self.count_picker_sessions(&self.picker_session_rows(rows))
    }

    /// Count and filter one resolved catalog, rather than rebuilding the lookup
    /// separately for the scope tabs and rows on every frame.
    pub(crate) fn count_picker_sessions(&self, rows: &[&SessionSummary]) -> SessionScopeCounts {
        let workspace = self.nav.workspace.to_string_lossy();
        let mut running = 0usize;
        let mut same_workspace = 0usize;
        let mut other_ws = false;
        for info in rows {
            if self.session_is_running(info) {
                running += 1;
            }
            if info
                .workspace
                .as_ref()
                .is_some_and(|value| value.path == workspace)
            {
                same_workspace += 1;
            } else if info.workspace.is_some() {
                other_ws = true;
            }
        }
        SessionScopeCounts {
            total: rows.len(),
            running,
            same_workspace,
            has_multi_workspace: other_ws && same_workspace > 0,
        }
    }

    pub fn sessions_sidebar(&self) -> Option<&SessionsSidebar> {
        self.sidebar.as_ref().and_then(Sidebar::as_sessions)
    }

    pub fn sessions_sidebar_mut(&mut self) -> Option<&mut SessionsSidebar> {
        self.sidebar.as_mut().and_then(Sidebar::as_sessions_mut)
    }

    pub fn tasks_sidebar(&self) -> Option<&TasksSidebar> {
        self.sidebar.as_ref().and_then(Sidebar::as_tasks)
    }

    pub fn tasks_sidebar_mut(&mut self) -> Option<&mut TasksSidebar> {
        self.sidebar.as_mut().and_then(Sidebar::as_tasks_mut)
    }

    /// Whether any left sidebar (`/sessions` or `/tasks`) is currently visible.
    pub fn is_sidebar_visible(&self) -> bool {
        self.sidebar.is_some() && !self.overlay.is_view()
    }

    /// Whether the `/sessions` left sidebar split workspace is currently visible.
    pub fn sessions_sidebar_visible(&self) -> bool {
        self.is_sessions_sidebar_visible()
    }

    pub fn is_sessions_sidebar_visible(&self) -> bool {
        self.sessions_sidebar().is_some() && !self.overlay.is_view()
    }

    /// Whether the `/tasks` left sidebar split workspace is currently visible.
    pub fn is_tasks_sidebar_visible(&self) -> bool {
        self.tasks_sidebar().is_some() && !self.overlay.is_view()
    }

    /// Whether either two-pane conversation workspace (`/sessions` or `/tasks`) owns the layout.
    pub fn is_split_view_visible(&self) -> bool {
        self.is_sidebar_visible()
    }

    /// Active pane focus when `/sessions` or `/tasks` is visible.
    pub fn active_split_focus(&self) -> Option<TaskFocus> {
        self.sidebar
            .as_ref()
            .filter(|_| self.is_sidebar_visible())
            .map(Sidebar::focus)
    }

    /// Locate a selected task by identity when anchored, without jumping to another row.
    pub(crate) fn tasks_sidebar_index(
        &self,
        matched: &[&AsyncTaskItem<'_>],
        selected: usize,
        target: Option<&SessionRef>,
    ) -> Option<usize> {
        if let Some(target) = target {
            return matched.iter().position(|item| {
                matches!(item, AsyncTaskItem::Agent(card) if &card.association.child == target)
            });
        }
        (!matched.is_empty()).then(|| selected.min(matched.len() - 1))
    }

    /// Live/retained child target selected in `Sidebar::Tasks`, if backed by an
    /// openable Host Session (returns `None` for evicted/standalone/empty/vanished items).
    pub fn tasks_selected_live_target(&self) -> Option<SessionRef> {
        let tb = self.tasks_sidebar().filter(|_| !self.overlay.is_view())?;
        if let Some(target) = &tb.selected_target {
            if tb.fallback.unavailable_target.as_ref() == Some(target) {
                return None;
            }
            let card = task_card_for(&self.resident, &self.agent_cards, &tb.root, target)?;
            if card.history_unavailable
                || !AsyncTaskItem::Agent(card).matches_filter(&tb.list.filter, self)
            {
                return None;
            }
            return Some(target.clone());
        }
        let all = async_tasks_for(self, &tb.root);
        let matched = matching_async_tasks(self, &all, &tb.list.filter);
        let (target, unavailable) = self
            .tasks_sidebar_index(&matched, tb.list.selected, None)
            .and_then(|idx| matched[idx].open_target())?;
        if unavailable || tb.fallback.unavailable_target.as_ref() == Some(&target) {
            return None;
        }
        Some(target)
    }

    /// Whether `Sidebar::Tasks` is visible and rendering the read-only fallback
    /// preview (evicted/reclaimed child, standalone history summary, loading,
    /// vanished target, or empty task list) instead of a live foreground child.
    pub fn tasks_fallback_active(&self) -> bool {
        if !self.is_tasks_sidebar_visible() {
            return false;
        }
        let Some(target) = self.tasks_selected_live_target() else {
            return true;
        };
        self.resident
            .current()
            .is_none_or(|session| session.address() != target)
    }

    /// Whether the active right-pane/foreground conversation can receive direct user input.
    pub fn active_session_can_send(&self) -> bool {
        if self.tasks_fallback_active() {
            return false;
        }
        self.resident
            .current()
            .is_none_or(|session| session.status().can_send())
    }

    /// The row the open `/sessions` sidebar currently has selected.
    pub(crate) fn selected_session(&self) -> Option<&SessionSummary> {
        let sb = self.sessions_sidebar()?;
        let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.list.filter);
        let index =
            self.session_sidebar_index(&shown, sb.list.selected, sb.selected_target.as_ref())?;
        shown.get(index).copied()
    }

    /// Opens a picker or view, seeding it from the current state.
    pub fn open_panel(&mut self, panel: Panel) {
        if panel == Panel::Sessions {
            self.open_sessions_sidebar();
            return;
        }
        if panel == Panel::Delegations {
            self.open_tasks_sidebar(None, None);
            return;
        }
        if panel == Panel::AgentDelete {
            if let Some(id) = self.current_agent_id().cloned() {
                self.confirm_agent_delete(id);
            } else {
                self.notice(NoticeLevel::Info, "Select an Agent first");
            }
            return;
        }
        if panel == Panel::Unconfirmed {
            self.open_unconfirmed();
            return;
        }
        if panel == Panel::Files {
            self.open_files();
            return;
        }
        if panel == Panel::Workspace {
            self.open_workspace_picker();
            return;
        }
        if self.resident.current().is_none() {
            let hint = match panel {
                _ if panel.needs_session() => Some("No session is open"),
                _ => None,
            };
            if let Some(hint) = hint {
                // The command list the panel was picked from closes too.
                self.overlay = Overlay::None;
                self.notice(NoticeLevel::Info, hint);
                return;
            }
        }
        self.overlay = match panel {
            Panel::Unconfirmed | Panel::AgentDelete | Panel::Files | Panel::Workspace => {
                unreachable!("confirmation panels open before session panels")
            }
            Panel::Delegations | Panel::Sessions => {
                unreachable!("handled by sidebar openers")
            }
            Panel::Agents => Overlay::Agents(FilterList::with_selected(
                self.catalog
                    .agents
                    .iter()
                    .position(|agent| Some(&agent.id) == self.current_agent_id())
                    .unwrap_or(0),
            )),
            Panel::Models => Overlay::Models(FilterList::with_selected(self.current_model_row())),
            Panel::Network => {
                let choices = self.network_choices();
                let active = self.effective_network();
                let selected = choices
                    .iter()
                    .position(|choice| choice.name == active)
                    .unwrap_or(0);
                Overlay::Network(FilterList::with_selected(selected))
            }
            Panel::Reasoning => {
                let current = self.reasoning();
                let levels = self.reasoning_levels();
                Overlay::Reasoning {
                    selected: levels
                        .iter()
                        .position(|level| Some(*level) == current)
                        .unwrap_or(0),
                }
            }
            Panel::Context => {
                self.refresh_context();
                Overlay::Context { scroll: 0 }
            }
            Panel::SessionInfo => {
                self.refresh_context();
                Overlay::SessionInfo { scroll: 0 }
            }
            Panel::Help => Overlay::Help(FilterList::new()),
            Panel::Error => Overlay::Error {
                text: self
                    .feedback
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "No operation error has been recorded.".into()),
                scroll: 0,
                visible_rows: 0,
            },
            Panel::Diff => {
                Overlay::Diff(Box::new(self.open_diff(super::diff::DiffMode::Workspace)))
            }
            Panel::Find => Overlay::Find {
                query: String::new(),
                matches: Vec::new(),
                current: 0,
            },
        };
    }

    /// Opens the `Ctrl+B` Async Tasks sidebar focused on the given child Session.
    pub fn open_delegation_for(&mut self, child_session_id: &str) {
        self.open_tasks_sidebar(None, Some(child_session_id.to_owned()));
    }

    pub(super) fn confirm_agent_delete(&mut self, agent_id: AgentId) {
        let Some(agent) = self
            .catalog
            .agents
            .iter()
            .find(|agent| agent.id == agent_id)
        else {
            self.notice(NoticeLevel::Error, "Agent is no longer in the catalog");
            return;
        };
        let name = agent.name.clone();
        let sessions = agent
            .sessions
            .iter()
            .map(|session| {
                (
                    session.id.clone(),
                    session
                        .title
                        .clone()
                        .unwrap_or_else(|| short_session_id(session.id.as_str()).to_owned()),
                )
            })
            .collect();
        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
        let return_to = (!parent.is_none()).then(|| Box::new(parent));
        self.overlay = Overlay::AgentDelete {
            agent_id,
            name,
            sessions,
            selected: 0,
            return_to,
        };
    }

    /// The command name typed after `/` while the draft is a one-line command.
    pub fn palette_query(&self) -> Option<&str> {
        let text = self.composer.text();
        if !commands::is_command_line(text) {
            return None;
        }
        let (name, _) = commands::parse(text)?;
        if name == "cmd" && self.template_query().is_none() {
            return None;
        }
        Some(name)
    }

    /// Lookup mode for the canonical prefix and the menu entry. A space
    /// after a template name leaves lookup mode so the draft accepts arguments.
    pub fn template_query(&self) -> Option<&str> {
        let text = self.composer.text();
        if !commands::is_command_line(text) {
            return None;
        }
        let rest = text.strip_prefix('/')?;
        if rest == "cmd" {
            return Some("");
        }
        let (prefix, tail) = rest.split_once(char::is_whitespace)?;
        let query = tail.trim_start_matches([' ', '\t']);
        (matches!(prefix, "cmd" | "command") && !query.contains(char::is_whitespace))
            .then_some(query)
    }

    /// The command and the partial argument while the draft is `/name arg`
    /// for a command whose argument completes.
    pub fn palette_arg(&self) -> Option<(&str, &str)> {
        let text = self.composer.text();
        if !commands::is_command_line(text) {
            return None;
        }
        let (name, rest) = text.strip_prefix('/')?.split_once(char::is_whitespace)?;
        matches!(
            name,
            "model" | "reasoning" | "network" | "theme" | "approval" | "remote"
        )
        .then_some((name, rest.trim()))
    }

    /// The command list's rows as `(name, description)`: the commands for the
    /// typed name, or the values the command accepts for its argument.
    pub fn palette_rows(&self) -> Vec<(String, String)> {
        if let Some(query) = self.template_query() {
            return commands::template_filter(&self.catalog.templates, query)
                .into_iter()
                .map(|entry| {
                    (
                        entry.name.to_owned(),
                        format!("{} {}", entry.args, entry.description)
                            .trim()
                            .to_owned(),
                    )
                })
                .collect();
        }
        if let Some((name, filter)) = self.palette_arg() {
            return self.arg_rows(name, filter);
        }
        let Some(query) = self.palette_query() else {
            return Vec::new();
        };
        commands::filter(query, &self.catalog.templates)
            .into_iter()
            .map(|command| {
                let mut detail = if command.args.is_empty() {
                    command.description.to_owned()
                } else {
                    format!("{} — {}", command.args, command.description)
                };
                if let Some(current) = self.current_value(command.name) {
                    detail = format!("now {current} · {detail}");
                }
                (command.name.to_owned(), detail)
            })
            .collect()
    }

    /// Every selectable outbound network profile (`direct` plus every named
    /// profile reported by Host `network.list`).
    pub fn network_choices(&self) -> Vec<NetworkChoice> {
        if self.catalog.networks.is_empty() {
            return vec![NetworkChoice {
                name: minicore_host_core::DIRECT_NETWORK.to_owned(),
                description: Some("Direct connection (no proxy)".to_owned()),
                proxy: None,
                no_proxy: None,
                has_ca_cert: false,
                connect_timeout_ms: None,
                is_direct: true,
                available: true,
                unavailable_reason: None,
            }];
        }
        self.catalog
            .networks
            .iter()
            .map(|net| {
                let is_direct = net.name == minicore_host_core::DIRECT_NETWORK;
                let description = net
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| is_direct.then(|| "Direct connection (no proxy)".to_owned()));
                NetworkChoice {
                    name: net.name.clone(),
                    description,
                    proxy: net.proxy.clone(),
                    no_proxy: net.no_proxy.clone(),
                    has_ca_cert: net.has_ca_cert,
                    connect_timeout_ms: net.connect_timeout_ms,
                    is_direct,
                    available: net.available,
                    unavailable_reason: net.unavailable_reason.clone(),
                }
            })
            .collect()
    }

    /// The value a setting command would change, shown before it runs.
    pub(crate) fn current_value(&self, name: &str) -> Option<String> {
        match name {
            "model" => self.model_id().map(str::to_owned),
            "reasoning" => self
                .reasoning()
                .map(|level| sheets::reasoning_label(level).to_owned()),
            "network" => Some(self.effective_network().to_owned()),
            "approval" => self
                .resident
                .current()
                .map(|session| approval_label(session.info.config.execution.approval).to_owned()),
            "theme" => Some(
                match self.view.theme {
                    crate::config::ThemeKind::Dark => "dark",
                    crate::config::ThemeKind::Light => "light",
                }
                .to_owned(),
            ),
            _ => None,
        }
    }

    fn arg_rows(&self, name: &str, filter: &str) -> Vec<(String, String)> {
        let described = |values: &[(&str, &str)]| -> Vec<(String, String)> {
            values
                .iter()
                .map(|(value, detail)| ((*value).to_owned(), (*detail).to_owned()))
                .collect()
        };
        let mut rows: Vec<(String, String)> = match name {
            "model" => self
                .catalog
                .models
                .iter()
                .map(|model| (model.model.to_string(), sheets::model_details(model)))
                .collect(),
            "reasoning" => self
                .reasoning_levels()
                .iter()
                .map(|level| {
                    (
                        sheets::reasoning_label(*level).to_owned(),
                        sheets::reasoning_description(*level).to_owned(),
                    )
                })
                .collect(),
            "network" => self
                .network_choices()
                .into_iter()
                .map(|choice| {
                    let detail = choice
                        .description
                        .or(choice.proxy)
                        .unwrap_or_else(|| "Configured outbound profile".to_owned());
                    (choice.name, detail)
                })
                .collect(),
            "theme" => described(&[
                ("dark", "Light text on a dark terminal"),
                ("light", "Dark text on a light terminal"),
            ]),
            "approval" => described(&[
                ("ask", "Ask before mutating or outside-workspace tool calls"),
                (
                    "auto",
                    "Run inside- and outside-workspace tool calls without asking",
                ),
            ]),
            "remote" => described(&[
                (
                    "on",
                    "Start remote WSS/WS server and show connection overlay",
                ),
                (
                    "off",
                    "Cancel startup or stop remote access and restore terminal control",
                ),
                ("key", "Generate a fresh one-time access key"),
            ]),
            _ => unreachable!(),
        };
        rows.retain(|(value, _)| fuzzy_match(value, filter));
        rows.sort_by_key(|(value, _)| (value != filter, !value.starts_with(filter)));
        rows
    }

    /// Copies the foreground session's id.
    pub(super) fn copy_session_id(&mut self) {
        if let Some(session) = self.resident.current() {
            let id = session.info.id.to_string();
            self.copy_with_label(id, "Session ID copied");
        }
    }

    /// Ctrl+N in the sessions sidebar: edits the selected session's title.
    pub(super) fn start_rename(&mut self) {
        let Some(info) = self.selected_session() else {
            return;
        };
        let title = info.title.clone().unwrap_or_default();
        let target = session_target(info);
        if let Some(sb) = self.sessions_sidebar_mut() {
            sb.renaming = Some((target, title));
        }
    }

    /// Keys while a title is being typed in the sessions sidebar.
    pub(super) fn on_rename_key(&mut self, key: KeyEvent) -> Option<Action> {
        let sb = self.sessions_sidebar_mut()?;
        let (target, title) = sb.renaming.as_mut()?;
        match key.code {
            KeyCode::Enter => {
                let title = std::mem::take(title);
                let target = target.clone();
                sb.renaming = None;
                return Some(Action::RenameSession { target, title });
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                title.clear();
            }
            KeyCode::Backspace => {
                title.pop();
            }
            KeyCode::Char(character) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                title.push(character);
            }
            KeyCode::Esc => {
                sb.renaming = None;
            }
            _ => {}
        }
        None
    }

    /// Where the whitespace-delimited word before the cursor begins.
    pub(super) fn word_start(&self) -> usize {
        self.composer.text()[..self.composer.cursor()]
            .char_indices()
            .rfind(|(_, ch)| ch.is_whitespace())
            .map_or(0, |(at, ch)| at + ch.len_utf8())
    }

    /// The model picker opens on the current model.
    fn current_model_row(&self) -> usize {
        let current = self.model_id();
        self.catalog
            .models
            .iter()
            .position(|model| Some(model.model.as_str()) == current)
            .unwrap_or(0)
    }

    /// The known sessions ordered as intact parent→child trees: the live
    /// session's tree first (on screen, then most recently left), then trees in
    /// the current workspace, then newest subtree activity first.
    pub(crate) fn session_rows(&self) -> Vec<SessionRef> {
        let workspace = self.nav.workspace.to_string_lossy();
        let live = |info: &SessionSummary| match self.resident.current() {
            Some(session)
                if session.info.id == info.id && session.info.agent_id == info.agent_id =>
            {
                0
            }
            _ => self
                .resident
                .others()
                .position(|session| {
                    session.info.id == info.id && session.info.agent_id == info.agent_id
                })
                .map_or(usize::MAX, |at| at + 1),
        };
        let sessions = self
            .sessions()
            .filter(|info| info.delegated_by.is_none())
            .collect::<Vec<_>>();
        order_session_tree_by(&sessions, |info| {
            let same_ws = info
                .workspace
                .as_ref()
                .is_some_and(|value| value.path == workspace);
            (live(info), same_ws, info.last_activity_at)
        })
        .into_iter()
        .map(session_target)
        .collect()
    }
}

pub(crate) fn approval_label(mode: minicore_host_protocol::ApprovalMode) -> &'static str {
    match mode {
        minicore_host_protocol::ApprovalMode::Ask => "ask",
        minicore_host_protocol::ApprovalMode::Auto => "auto",
    }
}
