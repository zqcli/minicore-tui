//! Terminal state; Host owners remain authoritative for execution and persistence.

pub mod actions;
mod agent_cards;
pub mod commands;
pub mod composer;
mod control;
pub mod diff;
mod draft;
pub mod files;
pub mod find;
pub mod inbox;
pub mod keys;
mod live;
mod local_files;
pub mod mermaid;
mod mouse;
mod notify;
mod ops;
pub mod overlay;
pub mod paste;
pub mod picker;
pub(crate) mod resident;
pub mod scrollbar;
pub mod selection;
pub mod session;
pub(crate) mod tasks;
pub mod templates;
#[cfg(test)]
mod tests;
pub mod tree;
pub mod unconfirmed;
pub mod usage;
pub mod workspace;

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use minicore_host_core::{
    ActivityEvent, AgentSummary, ModelDescription, ObservationEvent, SessionSnapshot, StateEvent,
};
use minicore_host_protocol::*;
use minicore_host_transport::HostClient;

use crate::config::ThemeKind;
use crate::transcript::Block;
use crate::transcript::layout::Layout;
use crate::ui::theme::{Palette, Styles};
use crate::ui::transcript::RenderState;
use crate::ui::views;

pub use actions::{Action, Answer};
pub use live::{ReturnEntry, ReturnOverlay};
pub use overlay::{Overlay, Panel, TaskFocus};
pub use session::{LiveStatus, LiveTurn, PendingInteraction, Session};
pub use tasks::{MESSAGE_CAPACITY, SessionOp, Tx, bootstrap};

/// Shared state for the Tasks and Sessions conversation panes.
pub struct TaskInspector {
    pub layout: Layout<RenderState>,
    pub target: Option<SessionRef>,
    pub loading: Option<SessionRef>,
    pub loading_task: Option<tokio::task::AbortHandle>,
    loading_generation: u64,
    pub scroll: Scroll,
    pub held: bool,
    /// Active scrollbar thumb grab offset (rows below thumb top) while dragging
    /// the Tasks right-hand detail scrollbar.
    pub scrollbar_grab: Option<usize>,
    /// Fallback line scroll used only for non-Session read-only items.
    pub fallback_scroll: usize,
    /// Scrollbar geometry `(area, total_lines)` when rendering fallback lines.
    pub fallback_scrollbar: Option<(ratatui::layout::Rect, usize)>,
    pub composer: composer::Composer,
    /// Unsent drafts keyed by child SessionRef so switching tasks never leaks text.
    pub drafts: HashMap<SessionRef, composer::Entry>,
    pub hit: crate::ui::views::split::SplitHitAreas,
    /// Persistent first visible item index in the left list pane so scrolling
    /// stays smooth instead of jumping to the bottom on every render.
    pub list_scroll: usize,
    pub list_free_scroll: bool,
    /// Clickable `Inbox · ... · ctrl+i` badge inside the detail facts header.
    pub inbox_hit: Option<ratatui::layout::Rect>,
    pub tasks_hit: Option<ratatui::layout::Rect>,
    pub tab_hits: Vec<(ratatui::layout::Rect, overlay::SessionScope)>,
    /// Selected row index inside the Tasks composer `/` command completion sheet.
    pub slash_selected: usize,
    /// Set by `Esc` while editing a `/` command in Tasks so the popup stays hidden until re-triggered.
    pub slash_dismissed: bool,
}

impl Default for TaskInspector {
    fn default() -> Self {
        Self {
            layout: Layout::default(),
            target: None,
            loading: None,
            loading_task: None,
            loading_generation: 0,
            scroll: Scroll::Follow,
            held: false,
            scrollbar_grab: None,
            fallback_scroll: 0,
            fallback_scrollbar: None,
            composer: composer::Composer::new(),
            drafts: HashMap::new(),
            hit: crate::ui::views::split::SplitHitAreas::default(),
            list_scroll: 0,
            list_free_scroll: false,
            inbox_hit: None,
            tasks_hit: None,
            tab_hits: Vec::new(),
            slash_selected: 0,
            slash_dismissed: false,
        }
    }
}

impl TaskInspector {
    fn cancel_loading(&mut self) {
        if let Some(task) = self.loading_task.take() {
            task.abort();
        }
        self.loading = None;
    }
}

impl Drop for TaskInspector {
    fn drop(&mut self) {
        self.cancel_loading();
    }
}

pub enum Msg {
    Ready(Result<Ready, String>),
    Catalogs(Result<Ready, String>),
    RefreshCatalogs(Result<(), String>),
    SessionRenamed(SessionRef, Result<(), String>),
    HostObserved(Box<ObservationEvent>),
    HostBaseline(SubscribeResult<StateEvent>),
    HostObservationError(String),
    AgentCardRead(
        crate::transcript::agent_card::DelegationKey,
        Box<agent_cards::Read>,
    ),
    Opened(u64, SessionRef, Result<Box<tasks::Opened>, String>),
    InspectorOpened(u64, SessionRef, Result<Box<tasks::Opened>, String>),
    TreeChanged {
        id: u64,
        source: SessionRef,
        result: Result<tree::TreeOpened, String>,
    },
    Created(u64, Result<SessionRef, String>),
    CreationOpened(u64, SessionRef, Result<Box<tasks::Opened>, String>),
    AgentCreated(u64, Result<SessionRef, String>),
    Reloaded(Result<Box<Reloaded>, String>),
    Session(u64, Box<SessionOp>),
    Files(u64, Result<DirectoryListResult, String>),
    WorkspaceListed {
        request: u64,
        roots: Vec<String>,
        result: Result<DirectoryListResult, String>,
    },
    WorkspaceCreated {
        request: u64,
        result: Result<String, String>,
    },
    WorkspaceValidated {
        request: u64,
        start_new_session: bool,
        result: Result<PathBuf, String>,
    },
    ClipboardPasted(
        paste::PasteTarget,
        Result<crate::clipboard::PastePayload, String>,
    ),
    LocalPushed(u64, Result<MessageAccepted, CallError>),
    Failed(String),
    Notice(NoticeLevel, String),
    DraftEdited(String),
    Flash(String),
    RemoteStarted(Result<Box<crate::host::RemoteServer>, String>),
    RemoteStatus(minicore_host_core::NetworkStatus),
    RemoteFailed(String),
    UsageOverallLoaded {
        generation: u64,
        result: Result<Box<minicore_host_core::UsageQueryResult>, String>,
    },
    UsageQuotaLoaded {
        generation: u64,
        result: Result<Box<minicore_host_core::UsageQuotaResult>, String>,
    },
    UsageSessionTreeLoaded {
        generation: u64,
        root: SessionRef,
        result: Result<Box<minicore_host_core::UsageQueryResult>, String>,
    },
    UsageSessionLoaded {
        read: u64,
        result: Result<Box<minicore_host_core::UsageQueryResult>, String>,
        target: SessionRef,
        info: Option<Box<minicore_host_core::SessionInfo>>,
        context: Option<Box<minicore_host_core::SessionContextSnapshot>>,
    },
    InboxInputs(SessionRef, Result<InputList, String>),
    InboxEditSent {
        target: SessionRef,
        follow: bool,
        result: Result<
            (
                Option<minicore_host_protocol::Fault>,
                Result<InputList, String>,
            ),
            String,
        >,
    },
    InboxRemoved {
        target: SessionRef,
        message_id: MessageId,
        edit: Option<inbox::PendingInboxEdit>,
        result: Result<(), CallError>,
    },
    NetworkSelected(Result<Box<NetworkSelected>, String>),
}

pub struct NetworkSelected {
    pub result: minicore_host_protocol::NetworkSelectResult,
    pub providers: Option<Vec<minicore_host_core::ProviderDescription>>,
    pub networks: Option<Vec<minicore_host_core::NetworkDescription>>,
    pub host_resources: Option<minicore_host_core::HostResourceSummary>,
}

pub struct Ready {
    pub models: Option<Vec<ModelDescription>>,
    pub providers: Option<Vec<minicore_host_core::ProviderDescription>>,
    pub networks: Option<Vec<minicore_host_core::NetworkDescription>>,
    pub host_resources: Option<minicore_host_core::HostResourceSummary>,
    pub agents: Vec<AgentSummary>,
    pub selected_agent: Option<AgentId>,
}

pub struct Reloaded {
    pub result: HostReloadResult,
    pub templates: Option<Vec<templates::Template>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchSettings {
    pub model: Option<ModelRef>,
    pub reasoning: Option<ReasoningPreference>,
    pub web_search: Option<minicore_host_protocol::WebSearchMode>,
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
}

pub struct App {
    pub client: HostClient,
    pub host_state: Option<minicore_host_core::HostStateData>,
    pub tx: Tx,
    pub(super) tasks: tasks::Tasks,
    pub local_files: local_files::LocalFiles,
    pub workspace: PathBuf,
    /// `--workspace`, the startup directory, or the user's `/workspace` selection.
    /// New Sessions use it (`None` = cleared / no workspace); opening another
    /// Session only changes `workspace`.
    pub launch_workspace: Option<PathBuf>,
    pub return_stack: Vec<ReturnEntry>,
    pending_restore: Option<(SessionRef, ReturnOverlay)>,
    pub resident: resident::Sessions,
    pub draft_text: String,
    pub ring: bool,
    pub agents: Vec<AgentSummary>,
    pub selected_agent: Option<AgentId>,
    pub(super) catalog_loading: bool,
    pub(super) catalog_due: bool,
    pub(super) model_catalog_due: bool,
    pub models: Vec<ModelDescription>,
    pub providers: Vec<minicore_host_core::ProviderDescription>,
    pub networks: Vec<minicore_host_core::NetworkDescription>,
    pub host_resources: Option<minicore_host_core::HostResourceSummary>,
    pub launch: LaunchSettings,
    pub composer: composer::Composer,
    pub local_inputs: VecDeque<unconfirmed::LocalInput>,
    pub unconfirmed_editor: composer::Composer,
    pub(super) pending_creations: HashMap<u64, PendingCreation>,
    pub composer_area: ratatui::layout::Rect,
    pub composer_max_rows: usize,
    pub composer_dragging: bool,
    pub sheet_hit: crate::ui::panel::SheetHitArea,
    /// Last clicked row in a bottom sheet or completion popup, for double-click confirm.
    pub sheet_click: Option<(usize, tokio::time::Instant)>,
    /// True while dragging the right-edge scrollbar of an open bottom sheet.
    pub sheet_scrollbar_dragging: bool,
    pub user_queue_hit: ratatui::layout::Rect,
    pub inbox_badge_hit: ratatui::layout::Rect,
    pub workspace_hit: ratatui::layout::Rect,
    pub inbox_queues: HashMap<SessionRef, InputList>,
    pub inbox_edit: Option<inbox::InboxEditTarget>,
    pub usage_hit: crate::ui::views::usage::UsageHitAreas,
    pub usage_cache: usage::UsageCache,
    pub notices: VecDeque<Notice>,
    pub last_error: Option<String>,
    pub scroll: Scroll,
    /// A fold pinned the view: its anchor holds even past the end, so a
    /// collapse closes toward the row clicked instead of pulling the view down.
    /// Scrolling releases it.
    pub held: bool,
    pub tools_expanded: bool,
    pub groups_expanded: bool,
    pub show_reasoning: bool,
    pub quit: bool,
    pub quit_armed: Option<tokio::time::Instant>,
    pub ready: bool,
    pub fatal: Option<Fatal>,
    pub started: Instant,
    pub op_seq: u64,
    pub theme: ThemeKind,
    pub overlay: Overlay,
    pub overlay_return: Option<Box<Overlay>>,
    pub sessions_sidebar: Option<overlay::SessionsSidebar>,
    pub styles: Styles,
    pub selection: Option<selection::Drag>,
    pub drag_scroll: Option<selection::EdgeScroll>,
    pub view_surface: Option<selection::ViewSurface>,
    pub press: Option<Press>,
    pub scrollbar_grab: Option<usize>,
    pub scrolled_at: Option<tokio::time::Instant>,
    pub flash: Option<(String, tokio::time::Instant)>,
    pub layout: Layout<RenderState>,
    pub edit_request: Option<String>,
    pub loading_session: bool,
    pub(super) open_generation: u64,
    pub(super) opening_target: Option<(u64, SessionRef)>,
    pub epoch: u64,
    pub templates: Vec<templates::Template>,
    pub config_directory: Option<crate::config::ConfigDirectory>,
    pub(super) reloading: bool,
    pub editor: Vec<String>,
    pub armed_unknown: Option<String>,
    pub notifier: crate::title::Notifier,
    pub(super) notice_target: Option<SessionRef>,
    pub(super) pending_states: HashMap<SessionRef, SessionSnapshot>,
    pub(crate) agent_cards: agent_cards::Cards,
    pub(super) agent_location: Option<(SessionRef, ToolCallRef)>,
    pub task_inspector: TaskInspector,
    pub remote_config: crate::config::Remote,
    pub remote: Option<crate::host::RemoteServer>,
    remote_start: actions::RemoteStartup,
}

pub const NOTICE_TTL: Duration = Duration::from_secs(5);
pub const FLASH_TTL: Duration = Duration::from_secs(1);
pub const DOUBLE_CLICK: Duration = Duration::from_millis(500);

impl App {
    pub fn new(client: HostClient, tx: Tx, workspace: PathBuf) -> Self {
        Self {
            client,
            host_state: None,
            tx,
            tasks: tasks::Tasks::default(),
            local_files: local_files::LocalFiles::default(),
            launch_workspace: Some(workspace.clone()),
            return_stack: Vec::new(),
            pending_restore: None,
            workspace,
            resident: resident::Sessions::default(),
            draft_text: String::new(),
            ring: false,
            agents: Vec::new(),
            selected_agent: None,
            catalog_loading: false,
            catalog_due: false,
            model_catalog_due: false,
            models: Vec::new(),
            providers: Vec::new(),
            networks: Vec::new(),
            host_resources: None,
            launch: LaunchSettings::default(),
            composer: composer::Composer::new(),
            local_inputs: VecDeque::new(),
            unconfirmed_editor: composer::Composer::new(),
            pending_creations: HashMap::new(),
            composer_area: ratatui::layout::Rect::default(),
            composer_max_rows: crate::ui::composer::MIN_ROWS,
            composer_dragging: false,
            sheet_hit: crate::ui::panel::SheetHitArea::default(),
            sheet_click: None,
            sheet_scrollbar_dragging: false,
            user_queue_hit: ratatui::layout::Rect::default(),
            inbox_badge_hit: ratatui::layout::Rect::default(),
            workspace_hit: ratatui::layout::Rect::default(),
            inbox_queues: HashMap::new(),
            inbox_edit: None,
            usage_hit: crate::ui::views::usage::UsageHitAreas::default(),
            usage_cache: usage::UsageCache::default(),
            notices: VecDeque::new(),
            last_error: None,
            scroll: Scroll::Follow,
            held: false,
            tools_expanded: false,
            groups_expanded: false,
            show_reasoning: true,
            quit: false,
            quit_armed: None,
            ready: false,
            fatal: None,
            started: Instant::now(),
            op_seq: 0,
            theme: ThemeKind::Dark,
            overlay: Overlay::None,
            overlay_return: None,
            sessions_sidebar: None,
            styles: Styles::of(Palette::dark()),
            selection: None,
            drag_scroll: None,
            view_surface: None,
            press: None,
            scrollbar_grab: None,
            scrolled_at: None,
            flash: None,
            layout: Layout::default(),
            edit_request: None,
            loading_session: false,
            open_generation: 0,
            opening_target: None,
            epoch: 0,
            templates: Vec::new(),
            config_directory: None,
            reloading: false,
            editor: Vec::new(),
            armed_unknown: None,
            notifier: crate::title::Notifier::default(),
            notice_target: None,
            pending_states: HashMap::new(),
            agent_cards: agent_cards::Cards::default(),
            agent_location: None,
            task_inspector: TaskInspector::default(),
            remote_config: crate::config::Remote::default(),
            remote: None,
            remote_start: actions::RemoteStartup::Idle,
        }
    }
    /// Applies a message and reports whether a frame may have changed.
    pub fn on_msg(&mut self, msg: Msg) -> bool {
        // The Host-wide subscription observes child cards. Ordinary output for
        // every other Session is handled by its own subscription, if resident.
        if let Msg::HostObserved(event) = &msg
            && matches!(
                event.as_ref(),
                ObservationEvent::Activity(
                    ActivityEvent::ModelOutput { .. }
                        | ActivityEvent::WebSearch { .. }
                        | ActivityEvent::ToolOutput { .. },
                )
            )
            && control::event_turn(event).is_some_and(|source| self.agent_key(source).is_none())
        {
            return false;
        }
        match msg {
            Msg::LocalPushed(id, result) => self.on_local_pushed(id, result),
            Msg::Failed(reason) => self.fatal = Some(Fatal { reason }),
            Msg::Ready(result) => match result {
                Ok(ready) => {
                    self.install_catalogs(ready);
                    self.templates = templates::load(self.config_directory.as_ref());
                    self.start_host_observation();
                }
                Err(reason) => {
                    crate::host::diagnostics::fatal("bootstrap", None);
                    self.fatal = Some(Fatal { reason });
                }
            },
            Msg::Catalogs(result) => {
                self.catalog_loading = false;
                match result {
                    Ok(ready) => self.install_catalogs(ready),
                    Err(error) => self.notice(NoticeLevel::Error, error),
                }
                if std::mem::take(&mut self.catalog_due) {
                    self.refresh_catalogs();
                }
            }
            Msg::SessionRenamed(target, result) => {
                if let Some(epoch) = self.resident.find(&target).map(|session| session.epoch) {
                    self.refresh_session_info_for(epoch);
                }
                self.with_notice_for(&target, |app| {
                    app.on_msg(Msg::RefreshCatalogs(result));
                });
            }
            Msg::RefreshCatalogs(result) => {
                if let Err(error) = result {
                    self.error(error);
                }
                self.refresh_catalogs();
            }
            Msg::HostObserved(event) => self.host_observed(*event),
            Msg::HostBaseline(baseline) => {
                if self.ready {
                    self.refresh_configuration_catalogs();
                }
                self.host_baseline(baseline);
            }
            Msg::HostObservationError(error) => self.agent_observation_error(error),
            Msg::AgentCardRead(key, read) => self.agent_card_read(key, *read),
            Msg::Opened(generation, target, result) => {
                if self.opening_target.as_ref() != Some(&(generation, target.clone())) {
                    return false;
                }
                self.opening_target = None;
                self.loading_session = false;
                let restore = self.pending_restore.take();
                match result {
                    Ok(opened) => {
                        self.adopt(*opened);
                        if self.sessions_sidebar.is_some() {
                            self.resident.evict_idle_except(Some(&target), 8);
                        }
                        if let Some((expected, restore)) = restore
                            && expected == target
                        {
                            self.apply_return_overlay(restore);
                        }
                    }
                    Err(error) => {
                        if let Some((expected, restore)) = restore
                            && expected == target
                        {
                            match restore {
                                ReturnOverlay::Tasks {
                                    parent_return: Some(parent),
                                    ..
                                } => self.restore_parent_overlay(Some(parent)),
                                other => {
                                    if let Some(active) =
                                        self.resident.current().map(Session::address)
                                    {
                                        self.return_stack.push(ReturnEntry {
                                            active,
                                            host_session: expected,
                                            restore: other,
                                        });
                                    }
                                }
                            }
                        } else if self
                            .return_stack
                            .last()
                            .is_some_and(|entry| entry.active == target)
                            && let Some(entry) = self.return_stack.pop()
                        {
                            self.apply_return_overlay(entry.restore);
                        }
                        self.with_notice_for(&target, |app| app.notice(NoticeLevel::Error, error));
                    }
                }
            }
            Msg::InspectorOpened(generation, target, result) => {
                if generation != self.task_inspector.loading_generation
                    || self.task_inspector.loading.as_ref() != Some(&target)
                {
                    return false;
                }
                self.task_inspector.loading = None;
                self.task_inspector.loading_task = None;
                match result {
                    Ok(opened) => {
                        if self.resident.find(&target).is_none() {
                            self.install_opened(*opened, false);
                            self.resident.evict_idle_except(Some(&target), 8);
                        }
                        self.load_session_usage(target, false);
                        self.task_inspector.layout.clear();
                    }
                    Err(error) => {
                        self.with_notice_for(&target, |app| app.notice(NoticeLevel::Error, error));
                    }
                }
            }
            Msg::Created(generation, result) => match result {
                Ok(target) => {
                    self.refresh_catalogs();
                    let client = self.client.clone();
                    self.spawn_msg(async move {
                        let result =
                            tasks::open(client, target.clone(), LaunchSettings::default()).await;
                        Msg::CreationOpened(generation, target, result)
                    });
                }
                Err(error) => self.creation_failed(generation, error),
            },
            Msg::CreationOpened(generation, target, result) => match result {
                Ok(opened) => {
                    let creation = self
                        .pending_creations
                        .remove(&generation)
                        .expect("creation owns its opened result");
                    let select = generation == self.open_generation;
                    if select {
                        self.clear_return_stack();
                        self.loading_session = false;
                    }
                    let epoch = self.install_opened(*opened, select);
                    debug_assert_eq!(self.resident.get(epoch).unwrap().address(), target);
                    if let Some(entry) = creation.entry {
                        self.push_local_input(epoch, entry, creation.mode, None);
                    }
                }
                Err(error) => {
                    self.with_notice_for(&target, |app| app.creation_failed(generation, error))
                }
            },
            Msg::AgentCreated(generation, result) => match result {
                Ok(target) => {
                    if generation == self.open_generation {
                        self.selected_agent = Some(target.agent_id.clone());
                        self.select_session(None);
                        self.open_session(target);
                    }
                    self.refresh_catalogs();
                }
                Err(error) => self.notice(NoticeLevel::Error, error),
            },
            Msg::Reloaded(result) => {
                self.reloading = false;
                match result {
                    Ok(reloaded) => match reloaded.result {
                        HostReloadResult::Applied {
                            config_revision, ..
                        } => {
                            if let Some(templates) = reloaded.templates {
                                self.templates = templates;
                            }
                            self.refresh_configuration_catalogs();
                            self.notice(NoticeLevel::Info, format!("Host configuration {config_revision} and declared Agents applied"));
                        }
                        HostReloadResult::PartiallyApplied {
                            config_revision,
                            agents,
                            session_error,
                        } => {
                            if let Some(templates) = reloaded.templates {
                                self.templates = templates;
                            }
                            self.refresh_configuration_catalogs();
                            let failed = agents
                                .iter()
                                .filter_map(|result| match result {
                                    AgentConfigurationResult::Failed { key, error, .. } => {
                                        Some(format!("{key}: {error}"))
                                    }
                                    AgentConfigurationResult::Created { key, receipt }
                                        if !result.succeeded() =>
                                    {
                                        let cause = [
                                            ("Agent", &receipt.result.steps.agent),
                                            ("default Session", &receipt.result.steps.session),
                                        ]
                                        .into_iter()
                                        .find_map(|(step, result)| match result {
                                            CreateStep::Failed { error } => {
                                                Some(format!("{step}: {error}"))
                                            }
                                            _ => None,
                                        })
                                        .unwrap_or_else(|| {
                                            "Agent or default Session creation is incomplete".into()
                                        });
                                        Some(format!("{key}: {cause}"))
                                    }
                                    _ => None,
                                })
                                .chain(
                                    session_error
                                        .iter()
                                        .map(|error| format!("Session model update: {error}")),
                                )
                                .collect::<Vec<_>>()
                                .join(", ");
                            self.notice(NoticeLevel::Error, format!("Host configuration {config_revision} partially applied. Failed updates: {failed}"));
                        }
                        HostReloadResult::RestartRequired { fields, .. } => {
                            let fields = fields
                                .iter()
                                .map(|field| match field {
                                    RestartField::RemoteListen => "remote listener",
                                    RestartField::Logging => "logging",
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            self.notice(NoticeLevel::Info, format!("Host configuration requires a restart for: {fields}. The current configuration remains active"));
                        }
                        _ => unreachable!("reload worker returns a completed native result"),
                    },
                    Err(error) => self.notice(NoticeLevel::Error, error),
                }
            }
            Msg::Session(epoch, op) => {
                if let Some(target) = self.resident.get(epoch).map(Session::address) {
                    self.with_notice_for(&target, |app| app.on_op(epoch, *op));
                }
            }
            Msg::TreeChanged { id, source, result } => self.on_tree_changed(id, source, result),
            Msg::Files(request, result) => self.on_files(request, result),
            Msg::WorkspaceListed {
                request,
                roots,
                result,
            } => self.on_workspace_listed(request, roots, result),
            Msg::WorkspaceCreated { request, result } => self.on_workspace_created(request, result),
            Msg::WorkspaceValidated {
                request,
                start_new_session,
                result,
            } => self.on_workspace_validated(request, start_new_session, result),
            Msg::ClipboardPasted(target, result) => self.on_clipboard_pasted(target, result),
            Msg::Notice(level, text) => self.notice(level, text),
            Msg::DraftEdited(draft) => self.composer.restore_text(&draft),
            Msg::Flash(text) => self.flash_text(text),
            Msg::InboxInputs(target, result) => self.on_inbox_inputs(target, result),
            Msg::InboxEditSent {
                target,
                follow,
                result,
            } => self.on_inbox_edit_sent(target, follow, result),
            Msg::InboxRemoved {
                target,
                message_id,
                edit,
                result,
            } => self.on_inbox_removed(target, message_id, edit, result),
            Msg::NetworkSelected(result) => self.on_network_selected(result),
            Msg::RemoteStarted(result) => self.on_remote_started(result),
            Msg::RemoteStatus(status) => {
                if let Some(remote) = &mut self.remote {
                    remote.status = status;
                }
            }
            Msg::RemoteFailed(error) => self.on_remote_failed(error),
            Msg::UsageOverallLoaded { generation, result } => {
                self.on_usage_overall_loaded(generation, result)
            }
            Msg::UsageQuotaLoaded { generation, result } => {
                self.on_usage_quota_loaded(generation, result)
            }
            Msg::UsageSessionTreeLoaded {
                generation,
                root,
                result,
            } => self.on_usage_session_tree_loaded(generation, root, result),
            Msg::UsageSessionLoaded {
                read,
                result,
                target,
                info,
                context,
            } => self.on_usage_session_loaded(
                read,
                target,
                result,
                info.map(|v| *v),
                context.map(|v| *v),
            ),
        }
        self.retire_removed_sessions();
        self.retire_agent_observers();
        self.resolve_agent_location();
        true
    }
    fn install_catalogs(&mut self, ready: Ready) {
        if let Some(models) = ready.models {
            self.models = models;
        }
        if let Some(providers) = ready.providers {
            self.providers = providers;
        }
        if let Some(networks) = ready.networks {
            self.networks = networks;
        }
        if let Some(resources) = ready.host_resources {
            self.host_resources = Some(resources);
        }
        self.agents = ready.agents;
        if self
            .selected_agent
            .as_ref()
            .is_none_or(|id| !self.agents.iter().any(|agent| &agent.id == id))
        {
            self.selected_agent = ready
                .selected_agent
                .filter(|id| self.agents.iter().any(|agent| &agent.id == id))
                .or_else(|| self.agents.first().map(|agent| agent.id.clone()));
        }
        let observed: Vec<_> = self
            .pending_states
            .values()
            .cloned()
            .chain(self.resident.iter().map(|session| session.state.clone()))
            .collect();
        for snapshot in observed {
            self.project_catalog_state(&snapshot);
        }
        if self.sessions_sidebar.is_some() {
            let order = self.session_rows();
            if let Some(sb) = &mut self.sessions_sidebar {
                sb.rows = order;
            }
            self.reconcile_sessions_sidebar();
        }
        if let Overlay::Agents { filter, selected } = &mut self.overlay {
            let visible = overlay::matching_agents(&self.agents, filter).len();
            *selected = (*selected).min(visible.saturating_sub(1));
        }
        self.refresh_agent_names();
    }
    pub fn tick(&mut self) {
        self.notices.retain(|notice| {
            notice.level == NoticeLevel::Error || notice.at.elapsed() < NOTICE_TTL
        });
        self.flash = self.flash.take().filter(|(_, at)| at.elapsed() < FLASH_TTL);
        self.scrolled_at = self.scrolled_at.filter(|at| at.elapsed() < FLASH_TTL);
        self.step_drag_scroll();
    }
    /// Next wake deadline while left-mouse drag is held at a scrollable edge.
    /// `None` whenever no edge drag is active (preserving zero idle timers).
    pub fn next_drag_scroll_at(&self) -> Option<tokio::time::Instant> {
        self.drag_scroll.map(|edge| edge.next_step_at())
    }
    pub fn animating(&self) -> bool {
        self.status_label().is_some()
            || (self.overlay.is_split_conversation()
                && self.inspected_session().is_some_and(Session::is_busy))
            || overlay::has_running_tasks(self)
    }
    pub fn next_expiry(&self) -> Option<tokio::time::Instant> {
        self.notices
            .iter()
            .filter(|n| n.level == NoticeLevel::Info)
            .map(|n| n.at + NOTICE_TTL)
            .chain(self.flash.iter().map(|(_, at)| *at + FLASH_TTL))
            .chain(self.scrolled_at.map(|at| at + FLASH_TTL))
            .min()
    }
    pub fn declared_context_window(&self, session: &Session) -> Option<u64> {
        self.models
            .iter()
            .find(|m| m.model == session.info.config.model)
            .map(|m| m.context_window)
    }

    pub fn scrollbar_shown(&self) -> bool {
        self.scrollbar_grab.is_some()
            || self.task_inspector.scrollbar_grab.is_some()
            || self.scrolled_at.is_some_and(|at| at.elapsed() < FLASH_TTL)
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
        let previous = self.notice_target.replace(target.clone());
        op(self);
        self.notice_target = previous;
    }
    pub(super) fn set_last_error(&mut self, text: String) {
        self.last_error = Some(text.clone());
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
            let full = match &self.notice_target {
                Some(target) => tasks::session_error(target, &text),
                None => text.clone(),
            };
            self.set_last_error(full);
        }
        self.notices.push_back(Notice {
            level,
            text,
            at: tokio::time::Instant::now(),
        });
        while self.notices.len() > 2 {
            self.notices.pop_front();
        }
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
        self.client.initial_info().can_operate && self.remote.is_none()
    }
    pub(super) fn require_control(&mut self) -> bool {
        if self.can_operate() {
            true
        } else if self.remote.is_some() {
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
            .or(self.selected_agent.as_ref())
    }
    pub(super) fn next_operation(&mut self) -> u64 {
        self.op_seq = self
            .op_seq
            .checked_add(1)
            .expect("local operation sequence");
        self.op_seq
    }
    pub(super) fn request_quit(&mut self) {
        self.quit = true;
    }
    pub fn is_busy(&self) -> bool {
        self.resident.current().is_some_and(Session::is_busy)
    }

    pub fn creating_session(&self) -> bool {
        self.pending_creations.contains_key(&self.open_generation)
    }

    pub(crate) fn active_editor(&self) -> &composer::Composer {
        if matches!(
            self.overlay,
            Overlay::Unconfirmed {
                mode: unconfirmed::ReviewMode::Edit(_),
                ..
            }
        ) {
            return &self.unconfirmed_editor;
        }
        if self.overlay.is_split_conversation() {
            if let Some(session) = self.inspected_session()
                && session
                    .interaction
                    .as_ref()
                    .is_some_and(|pending| pending.is_text())
            {
                return &session.interaction_editor;
            }
            return &self.task_inspector.composer;
        }
        if self.overlay.is_none()
            && let Some(session) = self.resident.current()
            && session
                .interaction
                .as_ref()
                .is_some_and(|pending| pending.is_text())
        {
            return &session.interaction_editor;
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
            return &mut self.unconfirmed_editor;
        }
        if self.overlay.is_split_conversation() {
            let text_target = self
                .inspected_target()
                .and_then(|(target, unavailable)| (!unavailable).then_some(target))
                .filter(|target| {
                    self.resident
                        .find(target)
                        .and_then(|s| s.interaction.as_ref())
                        .is_some_and(|pending| pending.is_text())
                });
            if let Some(target) = text_target
                && let Some(session) = self.resident.find_mut(&target)
            {
                return &mut session.interaction_editor;
            }
            return &mut self.task_inspector.composer;
        }
        if self.overlay.is_none()
            && let Some(session) = self.resident.current_mut()
            && session
                .interaction
                .as_ref()
                .is_some_and(|pending| pending.is_text())
        {
            return &mut session.interaction_editor;
        }
        &mut self.composer
    }

    /// Locate the selected Session by identity, not its position in the live priority list.
    pub(crate) fn inspector_index(
        &self,
        matched: &[&overlay::AsyncTaskItem<'_>],
        selected: usize,
    ) -> Option<usize> {
        if let Some(target) = &self.task_inspector.target {
            return matched.iter().position(|item| {
                matches!(item, overlay::AsyncTaskItem::Agent(card) if &card.association.child == target)
            });
        }
        (!matched.is_empty()).then(|| selected.min(matched.len() - 1))
    }

    pub(crate) fn session_sidebar_index(
        &self,
        shown: &[&minicore_host_core::SessionSummary],
        selected: usize,
        target: Option<&SessionRef>,
    ) -> Option<usize> {
        target
            .and_then(|target| {
                shown.iter().position(|info| {
                    info.agent_id == target.agent_id && info.id == target.session_id
                })
            })
            .or_else(|| (!shown.is_empty()).then(|| selected.min(shown.len() - 1)))
    }

    pub(crate) fn flash_text(&mut self, text: impl Into<String>) {
        self.flash = Some((text.into(), tokio::time::Instant::now()));
    }

    pub(super) fn sync_inspector_selection(&mut self) {
        let next = match &self.overlay {
            Overlay::Delegations {
                filter, selected, ..
            } => {
                let all = overlay::async_tasks(self);
                let matched = overlay::matching_async_tasks(self, &all, filter);
                self.inspector_index(&matched, *selected)
            }
            _ => None,
        };
        if let Some(next) = next
            && let Overlay::Delegations { selected, .. } = &mut self.overlay
        {
            *selected = next;
        }
    }

    /// The selected `Ctrl+B` task conversation, and whether its history is unavailable.
    pub fn inspected_target(&self) -> Option<(SessionRef, bool)> {
        let Overlay::Delegations {
            filter, selected, ..
        } = &self.overlay
        else {
            return None;
        };
        if let Some(target) = &self.task_inspector.target {
            let unavailable = overlay::task_card(&self.resident, &self.agent_cards, target)
                .is_none_or(|card| {
                    card.history_unavailable
                        || !overlay::AsyncTaskItem::Agent(card).matches_filter(filter, self)
                });
            return Some((target.clone(), unavailable));
        }
        let all = overlay::async_tasks(self);
        let matched = overlay::matching_async_tasks(self, &all, filter);
        self.inspector_index(&matched, *selected)
            .and_then(|idx| matched[idx].open_target())
    }

    /// Whether the currently selected `Ctrl+B` task can receive direct messages.
    pub fn inspected_can_send(&self) -> bool {
        let Some((target, unavailable)) = self.inspected_target() else {
            return false;
        };
        if unavailable {
            return false;
        }
        if let Some(session) = self.resident.find(&target) {
            return session.status().can_send();
        }
        if let Some(summary) = self.session_summary(&target) {
            return summary.status.can_send();
        }
        true
    }

    /// The live resident `Session` for the task selected inside `Ctrl+B`, if loaded.
    pub fn inspected_session(&self) -> Option<&Session> {
        let (target, unavailable) = self.inspected_target()?;
        (!unavailable)
            .then(|| self.resident.find(&target))
            .flatten()
    }

    /// Mutable access to the live resident `Session` selected inside `Ctrl+B`.
    pub fn inspected_session_mut(&mut self) -> Option<&mut Session> {
        let (target, unavailable) = self.inspected_target()?;
        if unavailable {
            return None;
        }
        self.resident.find_mut(&target)
    }

    /// Loads the explicitly selected split row without switching the foreground session.
    /// Call `sync_inspector_selection` first to preserve identity after a background reorder.
    pub fn ensure_inspector_session(&mut self) {
        let selection = match &self.overlay {
            Overlay::Delegations {
                filter, selected, ..
            } => {
                let all = overlay::async_tasks(self);
                let matched = overlay::matching_async_tasks(self, &all, filter);
                matched
                    .get((*selected).min(matched.len().saturating_sub(1)))
                    .and_then(|item| item.open_target())
            }
            _ => None,
        };
        self.set_inspector_target(selection.as_ref().map(|(target, _)| target.clone()));
        let Some((target, false)) = selection else {
            self.task_inspector.cancel_loading();
            return;
        };
        if self.resident.find(&target).is_some() {
            self.load_session_usage(target, false);
            return;
        }
        if self.task_inspector.loading.as_ref() == Some(&target) {
            return;
        }
        self.task_inspector.loading = Some(target.clone());
        self.task_inspector.loading_generation += 1;
        let generation = self.task_inspector.loading_generation;
        let client = self.client.clone();
        let tx = self.tx.clone();
        self.task_inspector.loading_task = Some(
            tokio::spawn(async move {
                let result = tasks::open(client, target.clone(), LaunchSettings::default()).await;
                let _ = tx
                    .send(Msg::InspectorOpened(generation, target, result))
                    .await;
            })
            .abort_handle(),
        );
    }

    fn set_inspector_target(&mut self, target: Option<SessionRef>) {
        let inspector = &mut self.task_inspector;
        if inspector.target == target {
            return;
        }
        inspector.cancel_loading();
        if let Some(prev) = inspector.target.take() {
            if inspector.composer.is_empty() {
                inspector.drafts.remove(&prev);
            } else {
                inspector
                    .drafts
                    .insert(prev, inspector.composer.take_submission());
            }
        }
        inspector.composer = composer::Composer::new();
        if let Some(saved) = target
            .as_ref()
            .and_then(|target| inspector.drafts.remove(target))
        {
            inspector.composer.restore_submission(saved);
        }
        inspector.target = target;
        inspector.layout.clear();
        inspector.scroll = Scroll::Follow;
        inspector.held = false;
        inspector.scrollbar_grab = None;
        inspector.fallback_scroll = 0;
        inspector.fallback_scrollbar = None;
        inspector.slash_selected = 0;
        inspector.slash_dismissed = false;
        self.selection = None;
        self.drag_scroll = None;
    }

    pub(crate) fn close_overlay(&mut self) {
        if let Some(parent) = self.overlay_return.take() {
            self.restore_parent_overlay(Some(parent));
        } else {
            self.restore_parent_overlay(None);
        }
    }

    pub(super) fn restore_tasks_parent_overlay(&mut self, parent: Option<Box<Overlay>>) {
        self.restore_parent_overlay(parent);
    }

    pub(super) fn restore_parent_overlay(&mut self, parent: Option<Box<Overlay>>) {
        self.overlay = parent.map_or(Overlay::None, |parent| *parent);
        if self.overlay.is_none() && self.sessions_sidebar.is_some() {
            let order = self.session_rows();
            if let Some(sb) = &mut self.sessions_sidebar {
                sb.rows = order;
            }
            self.reconcile_sessions_sidebar();
        }
        self.sync_inspector_selection();
        self.ensure_inspector_session();
    }

    pub(crate) fn reconcile_sessions_sidebar(&mut self) {
        let Some(sb) = &self.sessions_sidebar else {
            return;
        };
        if sb.scope == overlay::SessionScope::Workspace
            && !self.sessions_scope_counts(&sb.rows).has_multi_workspace
            && let Some(sb) = &mut self.sessions_sidebar
        {
            sb.scope = overlay::SessionScope::All;
        }
        let Some(sb) = &self.sessions_sidebar else {
            return;
        };
        let prev_target = sb.selected_target.clone();
        let shown = self.picker_sessions_scoped(&sb.rows, sb.scope, &sb.filter);
        let next_index =
            self.session_sidebar_index(&shown, sb.selected, sb.selected_target.as_ref());
        let next_target = next_index.map(|idx| overlay::session_target(shown[idx]));
        if let Some(sb) = &mut self.sessions_sidebar {
            sb.selected = next_index.unwrap_or(0);
            if next_target.is_some() {
                sb.selected_target.clone_from(&next_target);
            }
            if next_target.is_some()
                && next_target != prev_target
                && sb.focus == overlay::TaskFocus::Composer
            {
                sb.focus = overlay::TaskFocus::List;
                sb.detail_open = false;
            }
        }
        if let Some(target) = next_target
            && Some(&target) != prev_target.as_ref()
        {
            self.activate_sidebar_session(target);
        }
    }

    /// Scrolls the `Ctrl+B` right-hand child conversation pane by `delta` rows.
    pub fn inspector_scroll_by(&mut self, delta: isize) {
        if delta > 0
            && let Some(session) = self.inspected_session_mut()
        {
            session.jump_to_top = false;
        }
        let layout = &self.task_inspector.layout;
        let total = layout.total_rows();
        let height = layout.viewport.height;
        if total == 0 {
            self.task_inspector.fallback_scroll = self
                .task_inspector
                .fallback_scroll
                .saturating_add_signed(delta);
            self.scrolled_at = Some(tokio::time::Instant::now());
            return;
        }
        if total <= height {
            if delta < 0 {
                self.load_older_inspected();
            }
            return;
        }
        let max_top = total - height;
        let top = match self.task_inspector.scroll {
            Scroll::Follow => max_top,
            Scroll::Anchor { block, offset } => layout.anchor_row(block, offset).min(max_top),
        };
        self.inspector_scroll_to(top.saturating_add_signed(delta));
    }

    /// Jumps the `Ctrl+B` right-hand child conversation pane to row `top`.
    pub fn inspector_scroll_to(&mut self, top: usize) {
        self.task_inspector.held = false;
        if let Some(session) = self.inspected_session_mut() {
            session.jump_to_top = false;
        }
        let layout = &self.task_inspector.layout;
        let max_top = layout.total_rows().saturating_sub(layout.viewport.height);
        self.scrolled_at = Some(tokio::time::Instant::now());
        if top >= max_top {
            self.task_inspector.scroll = Scroll::Follow;
            return;
        }
        let upwards = top <= layout.viewport.top;
        let near_top = top <= layout.viewport.height.max(1);
        let (block, offset) = layout.anchor(top);
        self.task_inspector.scroll = Scroll::Anchor { block, offset };
        if upwards && (near_top || block <= 1) {
            self.load_older_inspected();
        }
    }

    /// Jumps the `Ctrl+B` child conversation to the very top, loading earlier pages if needed.
    pub fn inspector_jump_to_top(&mut self) {
        self.task_inspector.held = false;
        self.task_inspector.fallback_scroll = 0;
        self.scrolled_at = Some(tokio::time::Instant::now());
        self.task_inspector.scroll = Scroll::Anchor {
            block: 0,
            offset: 0,
        };
        if let Some(session) = self.inspected_session_mut()
            && session
                .history
                .as_ref()
                .is_some_and(crate::history::HistoryWindow::has_more)
        {
            session.jump_to_top = true;
            self.load_older_inspected();
        }
    }

    /// Pins the `Ctrl+B` right-hand pane while toggling a fold in place.
    pub fn inspector_pin_view(&mut self) {
        if self.task_inspector.scroll == Scroll::Follow {
            let (block, offset) = self
                .task_inspector
                .layout
                .anchor(self.task_inspector.layout.viewport.top);
            self.task_inspector.scroll = Scroll::Anchor { block, offset };
        }
        self.task_inspector.held = true;
    }

    /// Sends the `Ctrl+B` Tasks composer text to the selected child session, or runs a scoped slash command.
    pub fn submit_inspector_composer(&mut self, follow: bool) {
        if !self.ready || !self.overlay.is_split_conversation() {
            return;
        }
        let trimmed = self.task_inspector.composer.text().trim();
        if !follow
            && let Some((name, arg)) = commands::parse(trimmed)
            && (commands::is_task_command(name)
                || commands::is_builtin(name)
                || commands::bare_word(trimmed).is_some())
        {
            let name = name.to_owned();
            let arg = arg.to_owned();
            let _ = self.task_inspector.composer.take_submission();
            self.task_inspector.slash_selected = 0;
            self.task_inspector.slash_dismissed = false;
            self.execute_task_command(&name, &arg);
            return;
        }
        if !self.require_control() {
            return;
        }
        let Some((target, unavailable)) = self.inspected_target() else {
            return;
        };
        if unavailable {
            self.notice(
                NoticeLevel::Error,
                "Child Session history is unavailable; cannot send input",
            );
            return;
        }
        let Some((epoch, lifecycle, busy)) = self.resident.find(&target).map(|session| {
            (
                session.epoch,
                session.state.data.lifecycle,
                session.is_busy(),
            )
        }) else {
            self.sync_inspector_selection();
            self.ensure_inspector_session();
            self.notice(NoticeLevel::Info, "Loading session; try again in a moment");
            return;
        };
        if lifecycle != SessionLifecycle::Open {
            self.notice(
                NoticeLevel::Error,
                "Session is closed and cannot receive new messages",
            );
            return;
        }
        if self.task_inspector.composer.text().trim_end().is_empty() {
            return;
        }
        if !self.local_input_room(
            self.task_inspector.composer.text().len()
                + std::mem::size_of_val(self.task_inspector.composer.pastes()),
        ) {
            self.notice(
                NoticeLevel::Error,
                "Local input confirmation budget is full; F8 to review retained inputs",
            );
            return;
        }
        let entry = self.task_inspector.composer.take_submission();
        self.task_inspector.slash_selected = 0;
        self.task_inspector.slash_dismissed = false;
        if !busy {
            self.task_inspector.scroll = Scroll::Follow;
        }
        self.push_local_input(
            epoch,
            entry,
            if follow {
                MessageMode::FollowUp
            } else {
                MessageMode::Steer
            },
            None,
        );
    }

    pub(crate) fn copy_selected_session(&mut self) {
        let Some(info) = self.selected_session() else {
            return;
        };
        let target = overlay::session_target(info);
        if let Some(answer) = self
            .resident
            .find(&target)
            .and_then(|session| session.transcript.last_answer())
            .map(str::to_owned)
        {
            self.copy(answer);
        } else {
            self.copy_with_label(target.session_id.to_string(), "Session ID copied");
        }
    }

    /// Executes a slash command from the `Ctrl+B` Tasks composer.
    pub(super) fn execute_task_command(&mut self, name: &str, arg: &str) {
        let prefill = |app: &mut Self, text: &str| {
            app.task_inspector.composer.clear();
            app.task_inspector.composer.insert(text);
            app.task_inspector.slash_selected = 0;
            app.task_inspector.slash_dismissed = false;
        };

        let open_subview = |app: &mut Self, panel: Panel| {
            let parent = std::mem::replace(&mut app.overlay, Overlay::None);
            if !parent.is_none() {
                app.overlay_return = Some(Box::new(parent));
            }
            app.open_panel(panel);
        };

        // Global UI / navigation commands that do not require an open child session.
        match name {
            "theme" => {
                match arg {
                    "" => prefill(self, "/theme "),
                    "dark" => self.on_action(Action::SetTheme(crate::config::ThemeKind::Dark)),
                    "light" => self.on_action(Action::SetTheme(crate::config::ThemeKind::Light)),
                    _ => self.notice(NoticeLevel::Usage, "Usage: /theme [dark|light]"),
                }
                return;
            }
            "help" => {
                open_subview(self, Panel::Help);
                return;
            }
            "error" => {
                open_subview(self, Panel::Error);
                return;
            }
            "usage" => {
                let target = self.inspected_target().map(|(t, _)| t);
                let parent = std::mem::replace(&mut self.overlay, Overlay::None);
                if !parent.is_none() {
                    self.overlay_return = Some(Box::new(parent));
                }
                match arg {
                    "" | "session" => {
                        self.open_usage_with_target(crate::usage::UsageTab::Session, target);
                    }
                    "overall" | "all" => self.open_usage(crate::usage::UsageTab::Overall),
                    _ => {
                        self.close_overlay();
                        self.notice(NoticeLevel::Usage, "Usage: /usage [session|overall]");
                    }
                }
                return;
            }
            "context" => {
                if let Some(epoch) = self.inspected_session().map(|s| s.epoch) {
                    self.refresh_context_for(epoch);
                }
                open_subview(self, Panel::Context);
                return;
            }
            "session" => {
                if let Some(epoch) = self.inspected_session().map(|s| s.epoch) {
                    self.refresh_context_for(epoch);
                }
                open_subview(self, Panel::SessionInfo);
                return;
            }
            "diff" => {
                open_subview(self, Panel::Diff);
                return;
            }
            "copy" => {
                self.copy_selected_delegation();
                return;
            }
            "open" => {
                self.open_selected_delegation();
                return;
            }
            "tasks" => {
                self.notice(
                    NoticeLevel::Usage,
                    "Use /sessions to select a session's tasks",
                );
                return;
            }
            "stop" | "cancel" => {
                self.interrupt_active();
                return;
            }
            "inbox" => {
                match arg {
                    "" | "all" => self.open_inbox_for_selected_task(),
                    "agent" => {
                        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
                        self.open_inbox(inbox::InboxTab::Agent, Some(Box::new(parent)));
                    }
                    "user" => {
                        let parent = std::mem::replace(&mut self.overlay, Overlay::None);
                        self.open_inbox(inbox::InboxTab::User, Some(Box::new(parent)));
                    }
                    _ => self.notice(NoticeLevel::Usage, "Usage: /inbox [all|agent|user]"),
                }
                return;
            }
            _ => {}
        }

        if !commands::is_task_command(name) {
            if commands::is_builtin(name) {
                self.notice(
                    NoticeLevel::Usage,
                    format!("/{name} is only available in the main view"),
                );
            } else {
                let known = commands::task_commands().into_iter().map(|cmd| cmd.name);
                let hint = match commands::closest(name, known) {
                    Some(suggestion) => format!("Did you mean /{suggestion}?"),
                    None => "Type / to see available commands".to_owned(),
                };
                self.notice(
                    NoticeLevel::Usage,
                    format!("Unknown command /{name} · {hint}"),
                );
            }
            return;
        }

        let Some((target, unavailable)) = self.inspected_target() else {
            self.notice(NoticeLevel::Usage, "Select a session first");
            return;
        };
        if unavailable {
            self.notice(NoticeLevel::Error, "Selected child session is unavailable");
            return;
        }
        if name == "rename" {
            if arg.is_empty() {
                prefill(self, "/rename ");
            } else {
                self.rename_target(target, arg.to_owned());
            }
            return;
        }
        let Some((epoch, client, config, lifecycle)) = self.resident.find(&target).map(|session| {
            (
                session.epoch,
                session.client.clone(),
                session.info.config.clone(),
                session.state.data.lifecycle,
            )
        }) else {
            self.sync_inspector_selection();
            self.ensure_inspector_session();
            self.notice(NoticeLevel::Info, "Loading session; try again in a moment");
            return;
        };

        match name {
            "export" => {
                self.spawn_msg(tasks::export(
                    client,
                    (!arg.is_empty()).then(|| arg.to_owned()),
                ));
            }
            "pause" => {
                if lifecycle != SessionLifecycle::Open {
                    self.notice(NoticeLevel::Error, "Child session is closed");
                } else {
                    self.session_control_for(epoch, "pause");
                }
            }
            "continue" => {
                if lifecycle != SessionLifecycle::Open {
                    self.notice(NoticeLevel::Error, "Child session is closed");
                } else {
                    self.session_control_for(epoch, "resume");
                }
            }
            "close" => {
                if lifecycle != SessionLifecycle::Open {
                    self.notice(NoticeLevel::Info, "Child session is already closed");
                } else {
                    let label = self
                        .resident
                        .find(&target)
                        .and_then(|s| s.info.title.as_deref())
                        .map(|title| format!("{title} · {}", target.session_id))
                        .unwrap_or_else(|| target.session_id.to_string());
                    let parent = std::mem::replace(&mut self.overlay, Overlay::None);
                    let return_to = (!parent.is_none()).then(|| Box::new(parent));
                    self.overlay = Overlay::Confirm {
                        title: "Close Child Session".into(),
                        lines: vec![
                            label,
                            "A closed session cannot receive further messages; its history stays readable.".into(),
                        ],
                        action: Action::CloseTarget(target),
                        return_to,
                    };
                }
            }
            "compact" => {
                self.compact_for(epoch);
            }
            "model" => {
                if arg.is_empty() {
                    prefill(self, "/model ");
                } else {
                    let models = self.selectable_models_for(config.source);
                    match commands::resolve_model(&models, arg) {
                        Ok(model) => self.update_session_for(
                            epoch,
                            self.model_patch(Some(config.model.as_str()), model.model.clone()),
                        ),
                        Err(error) => self.notice(NoticeLevel::Error, error),
                    }
                }
            }
            "reasoning" => {
                if arg.is_empty() {
                    prefill(self, "/reasoning ");
                } else if let Some(level) = commands::parse_reasoning(arg) {
                    self.update_session_for(
                        epoch,
                        SessionConfigPatch {
                            reasoning: Some(level),
                            ..Default::default()
                        },
                    );
                } else {
                    self.notice(
                        NoticeLevel::Usage,
                        "Usage: /reasoning [auto|disabled|low|medium|high|xhigh|max|ultra]",
                    );
                }
            }
            "search" => {
                let model_desc = self.models.iter().find(|m| m.model == config.model);
                let mode = match arg {
                    "" => match config.web_search {
                        Some(WebSearchMode::Live | WebSearchMode::Cached) => WebSearchMode::Off,
                        _ => WebSearchMode::Live,
                    },
                    "live" => WebSearchMode::Live,
                    "cached" => WebSearchMode::Cached,
                    "off" => WebSearchMode::Off,
                    _ => {
                        self.notice(NoticeLevel::Usage, "Usage: /search [live|cached|off]");
                        return;
                    }
                };
                if mode != WebSearchMode::Off && model_desc.is_some_and(|m| !m.supports_web_search)
                {
                    self.notice(
                        NoticeLevel::Usage,
                        "Web search is not supported by this model",
                    );
                    return;
                }
                self.update_session_for(
                    epoch,
                    SessionConfigPatch {
                        web_search: Some(mode),
                        ..Default::default()
                    },
                );
            }
            "approval" => match arg {
                "" => prefill(self, "/approval "),
                "ask" => {
                    let mut execution = config.execution;
                    execution.approval = ApprovalMode::Ask;
                    self.update_session_for(
                        epoch,
                        SessionConfigPatch {
                            execution: Some(execution),
                            ..Default::default()
                        },
                    );
                }
                "auto" => {
                    let mut execution = config.execution;
                    execution.approval = ApprovalMode::Auto;
                    self.update_session_for(
                        epoch,
                        SessionConfigPatch {
                            execution: Some(execution),
                            ..Default::default()
                        },
                    );
                }
                _ => self.notice(NoticeLevel::Usage, "Usage: /approval [ask|auto]"),
            },
            _ => {}
        }
    }

    pub fn has_interaction(&self) -> bool {
        self.resident
            .current()
            .is_some_and(|session| session.interaction.is_some())
    }

    pub fn inspected_has_interaction(&self) -> bool {
        self.inspected_session()
            .is_some_and(|session| session.interaction.is_some())
    }

    /// Target session inspected by `/context` and `/session` (supports opening from `/tasks`).
    pub fn view_target_session(&self) -> Option<&Session> {
        if matches!(
            self.overlay_return.as_deref(),
            Some(Overlay::Delegations { .. })
        ) && let Some(target) = &self.task_inspector.target
            && let Some(session) = self.resident.find(target)
        {
            return Some(session);
        }
        self.resident.current()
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
        self.layout.viewport.height
    }

    /// Moves the transcript view by `delta` rows, switching to an anchored
    /// position so new output cannot move what is being read.
    pub fn scroll_by(&mut self, delta: isize) {
        if delta > 0
            && let Some(session) = self.resident.current_mut()
        {
            session.jump_to_top = false;
        }
        let layout = &self.layout;
        let total = layout.total_rows();
        let height = layout.viewport.height;
        if total <= height {
            // Nothing to scroll, but a short page is when older history is
            // worth asking for.
            if delta < 0 {
                self.load_older();
            }
            return;
        }
        let max_top = total - height;
        let top = match self.scroll {
            Scroll::Follow => max_top,
            Scroll::Anchor { block, offset } => layout.anchor_row(block, offset).min(max_top),
        };
        self.scroll_to(top.saturating_add_signed(delta));
    }

    /// Holds the top of the view where it is, so a block that folds or unfolds
    /// grows or shrinks downward instead of pushing the rows above it up.
    pub fn pin_view(&mut self) {
        if self.scroll == Scroll::Follow {
            let (block, offset) = self.layout.anchor(self.layout.viewport.top);
            self.scroll = Scroll::Anchor { block, offset };
        }
        self.held = true;
    }

    /// Jumps the foreground transcript to the very top, loading earlier pages if needed.
    pub fn jump_to_top(&mut self) {
        self.held = false;
        self.scroll = Scroll::Anchor {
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
        self.held = false;
        if let Some(session) = self.resident.current_mut() {
            session.jump_to_top = false;
        }
        let layout = &self.layout;
        let max_top = layout.total_rows().saturating_sub(layout.viewport.height);
        self.scrolled_at = Some(tokio::time::Instant::now());
        if top >= max_top {
            self.scroll = Scroll::Follow;
            return;
        }
        let upwards = top <= layout.viewport.top;
        let near_top = top <= layout.viewport.height.max(1);
        let (block, offset) = layout.anchor(top);
        self.scroll = Scroll::Anchor { block, offset };
        // Reaching the top screenful asks for the next page regardless of
        // whether leading blocks are folded or absorbed.
        if upwards && (near_top || block <= 1) {
            self.load_older();
        }
    }

    fn selection_layout(&self) -> &Layout<RenderState> {
        if self.overlay.is_split_conversation() {
            &self.task_inspector.layout
        } else {
            &self.layout
        }
    }

    /// The drag as text across the full logical row range, whether on-screen
    /// or scrolled off-screen during a multi-screen drag.
    pub fn selected_text(&self, drag: selection::Drag) -> Option<String> {
        let text = if let Some(surface) = &self.view_surface {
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
                let session = self.view_target_session();
                let declared_window = session.and_then(|s| self.declared_context_window(s));
                views::context::text(session, declared_window, self.styles)
            }
        }
    }
}
