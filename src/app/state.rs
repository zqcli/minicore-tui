//! Cohesive domain state structs composed by [`super::App`].

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use minicore_host::HostClient;
use minicore_host_core::{
    AgentSummary, HostStateData, ModelDescription, NetworkDescription, ProviderDescription,
    SessionSnapshot, SessionSummary,
};
use minicore_host_protocol::{
    AgentId, BindingRevision, ControllerRevision, ExtensionCommandDescription,
    ExtensionHealthState, ExtensionPackageDescription, HostExtensionsSnapshot, MessageMode,
    ModelRef, NullablePatch, ReasoningPreference, SessionConfigPatch, SessionIdentity,
    SessionOverrides, SessionRef, Timestamp, WebSearchMode, WorkspaceRef,
};
use ratatui::layout::Rect;

use crate::config::{ConfigDirectory, Remote, ThemeKind};
use crate::transcript::layout::Layout;
use crate::ui::panel::SheetHitArea;
use crate::ui::theme::{Palette, Styles};
use crate::ui::transcript::RenderState;
use crate::ui::views::usage::UsageHitAreas;

use super::{
    ReturnEntry, ReturnOverlay, Tx, actions, composer, inbox, local_files, selection, tasks,
    templates, unconfirmed,
};

pub const NOTICE_TTL: Duration = Duration::from_secs(5);
pub const FLASH_TTL: Duration = Duration::from_secs(1);
pub const DOUBLE_CLICK: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchSettings {
    pub model: Option<ModelRef>,
    pub reasoning: Option<ReasoningPreference>,
    pub web_search: Option<WebSearchMode>,
}

impl LaunchSettings {
    pub(super) fn creation_overrides(&self, workspace: Option<&Path>) -> SessionOverrides {
        SessionOverrides(SessionConfigPatch {
            model: self.model.clone(),
            reasoning: self.reasoning,
            web_search: self.web_search,
            workspace: workspace.map_or(NullablePatch::Clear, |path| {
                NullablePatch::Set(WorkspaceRef {
                    path: path.to_string_lossy().into_owned(),
                })
            }),
            ..Default::default()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeLevel {
    Info,
    /// How to use a command; not an operation error, so not kept for /error.
    Usage,
    Error,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub level: NoticeLevel,
    pub text: String,
    pub at: tokio::time::Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scroll {
    Follow,
    Anchor { block: usize, offset: u16 },
}

#[derive(Clone, Debug)]
pub struct Press {
    pub link: Option<Arc<str>>,
    pub cell: (u16, u16),
    pub point: selection::Point,
    pub at: tokio::time::Instant,
    pub clicks: u8,
    pub word: Option<Range<u16>>,
    pub is_view: bool,
}

#[derive(Clone, Debug)]
pub struct Fatal {
    pub reason: String,
}

pub(super) struct PendingCreation {
    pub entry: Option<composer::Entry>,
    pub mode: MessageMode,
    pub workspace: Option<(u64, PathBuf)>,
}

/// Embedded Host connection, background tasks, config directory, and remote server runtime.
pub struct HostRuntime {
    pub client: HostClient,
    pub host_state: Option<HostStateData>,
    pub tx: Tx,
    pub(super) tasks: tasks::Tasks,
    pub local_files: local_files::LocalFiles,
    pub config_directory: Option<ConfigDirectory>,
    pub(super) reloading: bool,
    pub op_seq: u64,
    pub remote_config: Remote,
    pub remote: Option<crate::host::RemoteServer>,
    pub(super) remote_start: actions::RemoteStartup,
}

impl HostRuntime {
    pub fn new(client: HostClient, tx: Tx) -> Self {
        Self {
            client,
            host_state: None,
            tx,
            tasks: tasks::Tasks::default(),
            local_files: local_files::LocalFiles::default(),
            config_directory: None,
            reloading: false,
            op_seq: 0,
            remote_config: Remote::default(),
            remote: None,
            remote_start: actions::RemoteStartup::Idle,
        }
    }
    pub fn can_operate(&self) -> bool {
        self.client.initial_info().can_operate && self.remote.is_none()
    }
    pub(super) fn next_operation(&mut self) -> u64 {
        self.op_seq = self
            .op_seq
            .checked_add(1)
            .expect("local operation sequence");
        self.op_seq
    }
}

#[derive(Default)]
pub enum ExtensionsState {
    #[default]
    Loading,
    Ready(HostExtensionsSnapshot),
    Failed(String),
}

impl ExtensionsState {
    pub(super) fn ready(package: &ExtensionPackageDescription) -> bool {
        package.enabled && package.health == ExtensionHealthState::Ready
    }

    pub fn command(
        &self,
        id: &str,
        name: &str,
    ) -> Result<
        (
            &HostExtensionsSnapshot,
            &ExtensionPackageDescription,
            &ExtensionCommandDescription,
        ),
        String,
    > {
        let snapshot = match self {
            Self::Loading => return Err("Extension catalog is loading".into()),
            Self::Failed(reason) => {
                return Err(format!("Extension catalog failed to load: {reason}"));
            }
            Self::Ready(snapshot) => snapshot,
        };
        let package = snapshot
            .packages
            .iter()
            .find(|p| p.id.as_str() == id)
            .ok_or("Extension unavailable")?;
        if !package.enabled || package.health == ExtensionHealthState::Disabled {
            return Err("Extension disabled".into());
        }
        if !Self::ready(package) {
            return Err(format!("Extension unavailable: {:?}", package.health));
        }
        let command = package
            .commands
            .iter()
            .find(|c| c.name == name)
            .ok_or("Extension command unavailable")?;
        Ok((snapshot, package, command))
    }

    pub fn commands(&self) -> impl Iterator<Item = (&str, &ExtensionCommandDescription)> {
        let packages = match self {
            Self::Ready(snapshot) => snapshot.packages.as_slice(),
            _ => &[],
        };
        packages
            .iter()
            .filter(|p| Self::ready(p))
            .flat_map(|p| p.commands.iter().map(move |c| (p.id.as_str(), c)))
    }
}

/// Fills missing delegation origin fields without clearing known values or
/// fabricating `root` from `parent`. Returns whether either field changed.
pub(super) fn merge_delegation_origin(
    delegated_by: &mut Option<SessionRef>,
    delegation_root: &mut Option<SessionRef>,
    parent: Option<&SessionRef>,
    root: Option<&SessionRef>,
) -> bool {
    let mut changed = false;
    if delegated_by.is_none()
        && let Some(parent) = parent
    {
        *delegated_by = Some(parent.clone());
        changed = true;
    }
    if delegation_root.is_none()
        && let Some(root) = root
    {
        *delegation_root = Some(root.clone());
        changed = true;
    }
    changed
}

#[derive(Clone, Debug, Default)]
pub(super) struct PendingCatalogUpdate {
    pub activity: Option<Timestamp>,
    pub delegated_by: Option<SessionRef>,
    pub delegation_root: Option<SessionRef>,
}

/// Host-authoritative catalogs (agents, models, providers, networks, templates) and launch defaults.
#[derive(Default)]
pub struct CatalogState {
    pub extensions: ExtensionsState,
    pub agents: Vec<AgentSummary>,
    pub selected_agent: Option<AgentId>,
    pub(crate) loading: bool,
    // Only events racing an in-flight catalog read need replay against its reply.
    pub(super) pending_updates: HashMap<SessionRef, PendingCatalogUpdate>,
    pub(super) due: bool,
    pub(super) config_due: bool,
    /// Order configuration snapshots and their reducer messages with network selections.
    pub(super) configuration_reads: Arc<tokio::sync::Mutex<()>>,
    pub models: Vec<ModelDescription>,
    pub providers: Vec<ProviderDescription>,
    pub networks: Vec<NetworkDescription>,
    pub templates: Vec<templates::Template>,
    pub launch: LaunchSettings,
}

impl CatalogState {
    pub fn sessions(&self) -> impl Iterator<Item = &SessionSummary> {
        self.agents.iter().flat_map(|agent| &agent.sessions)
    }
    pub fn session_summary(&self, target: &SessionRef) -> Option<&SessionSummary> {
        self.agents
            .iter()
            .find(|agent| agent.id == target.agent_id)?
            .sessions
            .iter()
            .find(|session| session.id == target.session_id)
    }

    fn session_summary_mut(&mut self, target: &SessionRef) -> Option<&mut SessionSummary> {
        self.agents
            .iter_mut()
            .find(|agent| agent.id == target.agent_id)?
            .sessions
            .iter_mut()
            .find(|session| session.id == target.session_id)
    }

    pub(super) fn note_activity(&mut self, source: SessionIdentity, at: Timestamp) {
        let target = SessionRef {
            agent_id: source.agent_id,
            session_id: source.session_id,
        };
        self.advance_activity(&target, at);
        if self.loading {
            let pending = self.pending_updates.entry(target).or_default();
            pending.activity = Some(pending.activity.map_or(at, |known| known.max(at)));
        }
    }

    pub(super) fn advance_activity(&mut self, target: &SessionRef, at: Timestamp) {
        if let Some(row) = self.session_summary_mut(target) {
            row.last_activity_at = row.last_activity_at.max(at);
        }
    }

    pub(super) fn advance_delegation(
        &mut self,
        target: &SessionRef,
        parent: Option<&SessionRef>,
        root: Option<&SessionRef>,
    ) -> bool {
        let Some(row) = self.session_summary_mut(target) else {
            return false;
        };
        merge_delegation_origin(
            &mut row.delegated_by,
            &mut row.delegation_root,
            parent,
            root,
        )
    }

    /// Records observed delegation origin on an existing catalog row and, while
    /// a catalog read is in flight, in `pending_updates`.
    /// Returns `(row_changed, became_delegated)`.
    pub(super) fn note_delegation(
        &mut self,
        child: &SessionRef,
        parent: Option<&SessionRef>,
        root: Option<&SessionRef>,
    ) -> (bool, bool) {
        if parent.is_none() && root.is_none() {
            return (false, false);
        }
        let (row_changed, became_delegated) = if let Some(row) = self.session_summary_mut(child) {
            let was_delegated = row.delegated_by.is_some();
            let changed = merge_delegation_origin(
                &mut row.delegated_by,
                &mut row.delegation_root,
                parent,
                root,
            );
            (changed, !was_delegated && row.delegated_by.is_some())
        } else {
            (false, false)
        };
        if self.loading {
            let pending = self.pending_updates.entry(child.clone()).or_default();
            merge_delegation_origin(
                &mut pending.delegated_by,
                &mut pending.delegation_root,
                parent,
                root,
            );
        }
        (row_changed, became_delegated)
    }

    pub fn context_window(&self, model: &ModelRef) -> Option<u64> {
        self.models
            .iter()
            .find(|m| &m.model == model)
            .map(|m| m.context_window)
    }
}

#[derive(Default)]
pub(super) struct WorkspaceRequests {
    latest: AtomicU64,
    /// Serialize writes so new updates read the revision after any admitted write.
    pub write: tokio::sync::Mutex<()>,
}

impl WorkspaceRequests {
    pub(super) fn begin(&self, request: u64) {
        self.latest.store(request, Ordering::Relaxed);
    }

    pub(super) fn is_current(&self, request: u64) -> bool {
        self.latest.load(Ordering::Relaxed) == request
    }
}

/// Workspace binding, session navigation, return stack, and in-flight open state.
pub struct NavState {
    pub workspace: PathBuf,
    /// `--workspace`, the startup directory, or the user's `/workspace` selection.
    /// New Sessions use it (`None` = cleared / no workspace); opening another
    /// Session only changes `workspace`.
    pub launch_workspace: Option<PathBuf>,
    pub(super) workspace_requests: Arc<WorkspaceRequests>,
    pub(super) workspace_target: Option<super::resident::Target>,
    pub return_stack: Vec<ReturnEntry>,
    pub(super) pending_restore: Option<(SessionRef, ReturnOverlay)>,
    pub loading_session: bool,
    pub(super) open_generation: u64,
    pub(super) opening_target: Option<(u64, SessionRef)>,
    pub epoch: u64,
    pub(super) pending_states: HashMap<SessionRef, SessionSnapshot>,
}

impl NavState {
    pub fn new(workspace: PathBuf) -> Self {
        Self {
            launch_workspace: Some(workspace.clone()),
            workspace,
            workspace_requests: Arc::default(),
            workspace_target: None,
            return_stack: Vec::new(),
            pending_restore: None,
            loading_session: false,
            open_generation: 0,
            opening_target: None,
            epoch: 0,
            pending_states: HashMap::new(),
        }
    }
    pub(super) fn cancel_navigation(&mut self) {
        self.open_generation += 1;
        self.opening_target = None;
        self.loading_session = false;
        self.pending_restore = None;
    }
    pub(super) fn clear_return_stack(&mut self) {
        self.return_stack.clear();
        self.pending_restore = None;
    }
    pub(super) fn next_epoch(&mut self) -> u64 {
        self.epoch += 1;
        self.epoch
    }
}

/// Draft persistence, unconfirmed send review, inbox queues/edits, and external editor handoff.
#[derive(Default)]
pub struct DockState {
    pub draft: composer::Entry,
    pub local_inputs: VecDeque<unconfirmed::LocalInput>,
    pub unconfirmed_editor: composer::Composer,
    pub(super) pending_creations: HashMap<u64, PendingCreation>,
    pub inbox_queues: HashMap<SessionRef, inbox::CachedInboxQueue>,
    pub(super) inbox_reads: HashMap<SessionRef, (BindingRevision, inbox::InboxRead)>,
    /// A removal receipt can precede both the state event and the next inputs read.
    pub(super) inbox_floors: HashMap<SessionRef, (BindingRevision, ControllerRevision)>,
    pub inbox_waiting: std::collections::HashSet<SessionRef>,
    pub inbox_edit: Option<inbox::InboxEditTarget>,
    pub(super) inbox_edit_handoff: Option<inbox::InboxEditHandoff>,
    pub edit_request: Option<String>,
    pub editor: Vec<String>,
    pub armed_unknown: Option<String>,
}

/// Transcript viewport, folds, theme/styles, layout cache, and pointer text selection.
pub struct ViewState {
    pub scroll: Scroll,
    /// A fold pinned the view: its anchor holds even past the end, so a
    /// collapse closes toward the row clicked instead of pulling the view down.
    /// Scrolling releases it.
    pub held: bool,
    pub tools_expanded: bool,
    pub groups_expanded: bool,
    pub show_reasoning: bool,
    pub theme: ThemeKind,
    pub styles: Styles,
    pub layout: Layout<RenderState>,
    pub selection: Option<selection::Drag>,
    pub drag_scroll: Option<selection::EdgeScroll>,
    pub view_surface: Option<selection::ViewSurface>,
    pub press: Option<Press>,
    pub scrollbar_grab: Option<usize>,
    pub scrolled_at: Option<tokio::time::Instant>,
    pub last_frame_area: Option<Rect>,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            scroll: Scroll::Follow,
            held: false,
            tools_expanded: false,
            groups_expanded: false,
            show_reasoning: true,
            theme: ThemeKind::Dark,
            styles: Styles::of(Palette::dark()),
            layout: Layout::default(),
            selection: None,
            drag_scroll: None,
            view_surface: None,
            press: None,
            scrollbar_grab: None,
            scrolled_at: None,
            last_frame_area: None,
        }
    }
}

impl ViewState {
    pub fn set_theme(&mut self, theme: ThemeKind) {
        self.theme = theme;
        self.styles = Styles::of(Palette::for_kind(theme));
    }
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.drag_scroll = None;
    }
    pub fn reset_for_session(&mut self) {
        self.layout.clear();
        self.held = false;
        self.scrollbar_grab = None;
        self.clear_selection();
    }
    pub fn mark_scrolled(&mut self) {
        self.scrolled_at = Some(tokio::time::Instant::now());
    }
    pub fn expire(&mut self) {
        self.scrolled_at = self.scrolled_at.filter(|at| at.elapsed() < FLASH_TTL);
    }
}

/// Frame-recorded hit geometry and pointer drag state for dock, sheets, and views.
pub struct UiHits {
    pub pty_exit_rect: Rect,
    pub pty_viewport: Option<(crate::pty::PanelInstanceId, Rect)>,
    pub pty_modal_outer: Option<Rect>,
    pub composer_area: Rect,
    pub composer_max_rows: usize,
    pub composer_dragging: bool,
    pub sheet_hit: SheetHitArea,
    /// Last clicked row in a bottom sheet or completion popup, for double-click confirm.
    pub sheet_click: Option<(usize, tokio::time::Instant)>,
    /// True while dragging the right-edge scrollbar of an open bottom sheet.
    pub sheet_scrollbar_dragging: bool,
    pub sidebar_scrollbar_grab: Option<usize>,
    pub user_queue_hit: Rect,
    pub inbox_badge_hit: Rect,
    pub workspace_hit: Rect,
    pub usage_hit: UsageHitAreas,
}

impl Default for UiHits {
    fn default() -> Self {
        Self {
            composer_area: Rect::default(),
            pty_exit_rect: Rect::default(),
            pty_viewport: None,
            pty_modal_outer: None,
            composer_max_rows: crate::ui::composer::MIN_ROWS,
            composer_dragging: false,
            sheet_hit: SheetHitArea::default(),
            sheet_click: None,
            sheet_scrollbar_dragging: false,
            sidebar_scrollbar_grab: None,
            user_queue_hit: Rect::default(),
            inbox_badge_hit: Rect::default(),
            workspace_hit: Rect::default(),
            usage_hit: UsageHitAreas::default(),
        }
    }
}

impl UiHits {
    /// Clears per-frame rendered hit areas at the start of [`crate::ui::draw`].
    pub fn reset_frame(&mut self) {
        self.pty_exit_rect = Rect::default();
        self.pty_viewport = None;
        self.pty_modal_outer = None;
        self.composer_area = Rect::default();
        self.sheet_hit = SheetHitArea::default();
        self.user_queue_hit = Rect::default();
        self.inbox_badge_hit = Rect::default();
        self.workspace_hit = Rect::default();
        self.usage_hit = UsageHitAreas::default();
    }
}

/// Global notices, errors, transient flash badges, notifications, and lifecycle flags.
pub struct FeedbackState {
    pub notices: VecDeque<Notice>,
    pub(super) notice_target: Option<SessionRef>,
    pub last_error: Option<String>,
    pub flash: Option<(String, tokio::time::Instant)>,
    pub ring: bool,
    pub notifier: crate::title::Notifier,
    pub quit: bool,
    pub quit_armed: Option<tokio::time::Instant>,
    pub ready: bool,
    pub fatal: Option<Fatal>,
    pub started: Instant,
}

impl Default for FeedbackState {
    fn default() -> Self {
        Self {
            notices: VecDeque::new(),
            notice_target: None,
            last_error: None,
            flash: None,
            ring: false,
            notifier: crate::title::Notifier::default(),
            quit: false,
            quit_armed: None,
            ready: false,
            fatal: None,
            started: Instant::now(),
        }
    }
}

impl FeedbackState {
    pub fn set_flash(&mut self, text: impl Into<String>) {
        self.notices.clear();
        self.flash = Some((text.into(), tokio::time::Instant::now()));
    }
    pub fn push_notice(&mut self, level: NoticeLevel, text: String) {
        self.flash = None;
        self.notices.push_back(Notice {
            level,
            text,
            at: tokio::time::Instant::now(),
        });
        while self.notices.len() > 2 {
            self.notices.pop_front();
        }
    }
    pub fn expire(&mut self) {
        self.notices
            .retain(|notice| notice.at.elapsed() < NOTICE_TTL);
        self.flash = self.flash.take().filter(|(_, at)| at.elapsed() < FLASH_TTL);
    }
    pub fn next_expiry(
        &self,
        scrolled_at: Option<tokio::time::Instant>,
    ) -> Option<tokio::time::Instant> {
        self.notices
            .iter()
            .map(|n| n.at + NOTICE_TTL)
            .chain(self.flash.iter().map(|(_, at)| *at + FLASH_TTL))
            .chain(scrolled_at.map(|at| at + FLASH_TTL))
            .min()
    }
}
