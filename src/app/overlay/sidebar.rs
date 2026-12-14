//! Persistent left sidebar shells (`/sessions` and `/tasks`) and sidebar predicates.

use minicore_host_protocol::{SessionRef, Timestamp};

use crate::app::filter_list::FilterList;
use crate::app::{App, Scroll};

/// Shared Sessions and Tasks list scope.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionScope {
    #[default]
    All,
    Active,
    Recently,
}

impl SessionScope {
    pub(super) fn includes(
        self,
        active: impl FnOnce() -> bool,
        activity: impl FnOnce() -> Option<Timestamp>,
        now_ms: i64,
    ) -> bool {
        match self {
            Self::All => true,
            Self::Active => active(),
            Self::Recently => within_last_day(activity(), now_ms),
        }
    }
}

fn within_last_day(activity: Option<Timestamp>, now_ms: i64) -> bool {
    activity.is_some_and(|at| at.unix_milliseconds() >= now_ms - 86_400_000)
}

/// Counts before text filtering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionScopeCounts {
    pub total: usize,
    pub active: usize,
    pub recent: usize,
}

impl SessionScopeCounts {
    pub(super) fn add(&mut self, active: bool, at: Option<Timestamp>, now_ms: i64) {
        self.total += 1;
        self.active += usize::from(active);
        self.recent += usize::from(within_last_day(at, now_ms));
    }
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
    /// Display order, refreshed on open and scope changes.
    pub rows: Vec<SessionRef>,
    /// Scope filter tab (`All` / `Active` / `Recently`).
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
    pub scroll: Scroll,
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
            scroll: Scroll::Follow,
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
        self.scroll = Scroll::Follow;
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
        let max_top = total.saturating_sub(height);
        if max_top == 0 && !self.held {
            return false;
        }
        let top = match self.scroll {
            Scroll::Follow => max_top,
            Scroll::Anchor { block, offset } => self.layout.anchor_row(block, offset).min(max_top),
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
            self.scroll = Scroll::Follow;
        } else {
            let (block, offset) = self.layout.anchor(top);
            self.scroll = Scroll::Anchor { block, offset };
        }
    }

    pub(crate) fn jump_to_top(&mut self) {
        self.held = false;
        self.fallback_scroll = 0;
        self.scroll = Scroll::Anchor {
            block: 0,
            offset: 0,
        };
    }

    pub(crate) fn pin_view(&mut self) {
        if self.scroll == Scroll::Follow {
            let (block, offset) = self.layout.anchor(self.layout.viewport.top);
            self.scroll = Scroll::Anchor { block, offset };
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
    pub scope: SessionScope,
    /// Rank by the same child ID used to merge cards and standalone results.
    pub(in crate::app) ranks: std::collections::HashMap<String, usize>,
    pub(in crate::app) selected_history: Option<String>,
    pub list: FilterList,
    pub selected_target: Option<SessionRef>,
    pub focus: TaskFocus,
    pub detail_open: bool,
    pub hit: crate::ui::views::split::SplitHitAreas,
    pub inbox_hit: Option<ratatui::layout::Rect>,
    pub tasks_hit: Option<ratatui::layout::Rect>,
    pub tab_hits: Vec<(ratatui::layout::Rect, SessionScope)>,
    pub fallback: Box<EvictedPreviewState>,
}

impl TasksSidebar {
    pub fn new(root: SessionRef) -> Self {
        Self {
            root,
            scope: SessionScope::All,
            ranks: Default::default(),
            selected_history: None,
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
    pub(crate) fn scope(&self) -> SessionScope {
        match self {
            Self::Sessions(sb) => sb.scope,
            Self::Tasks(tb) => tb.scope,
        }
    }

    pub(crate) fn tab_hits(&self) -> &[(ratatui::layout::Rect, SessionScope)] {
        match self {
            Self::Sessions(sb) => &sb.tab_hits,
            Self::Tasks(tb) => &tb.tab_hits,
        }
    }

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

impl App {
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
}
