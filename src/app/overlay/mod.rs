//! The one picker or view that owns input at a time. Its state lives in the
//! variant, so closing it drops everything it held.

mod panel;
mod pickers;
mod sessions;
mod sidebar;
mod task_item;
mod tasks;

use minicore_host_protocol::{
    AgentId, ConfigRevision, ExtensionId, HostIncarnation, ModelRef, OperationId, SessionId,
    SessionRebindPreview, SessionRef,
};

use super::diff::DiffState;
use super::filter_list::FilterList;
use super::find;

pub(crate) use pickers::approval_label;
pub use pickers::{matching_agents, matching_models, matching_networks, network_description};
pub use sessions::{
    matching_sessions, session_label, session_target, session_title, short_session_id,
};
pub(crate) use sessions::{session_age, session_display_label};
pub(crate) use sidebar::SessionScopeCounts;
pub use sidebar::{
    EvictedPreviewState, SessionScope, SessionsSidebar, Sidebar, TaskFocus, TasksSidebar,
};
pub use task_item::AsyncTaskItem;
pub(super) use tasks::has_running_tasks;
pub(crate) use tasks::{TaskCounts, task_card_for, task_counts, task_items};
pub use tasks::{async_tasks, async_tasks_for};

/// Rendering and acceptance share the same rows even during Host rediscovery.
#[derive(Debug)]
pub struct PanelSwitcherState {
    pub list: FilterList,
    pub rows: Vec<(crate::pty::PanelKey, String)>,
}

#[derive(Debug)]
pub struct AgentRebindOverlay {
    pub scroll: usize,
    pub confirm_retire: bool,
    pub session_id: SessionId,
    pub current_agent_id: AgentId,
    pub target_agent_id: AgentId,
    pub target_agent_name: String,
    pub loading: bool,
    pub submitting: bool,
    pub preview: Option<SessionRebindPreview>,
    pub error: Option<String>,
    pub model_override: Option<ModelRef>,
    pub return_to: Option<Box<Overlay>>,
}
impl AgentRebindOverlay {
    pub fn team_active(&self) -> bool {
        self.preview.as_ref().is_some_and(|p| {
            p.blocking_reasons
                .iter()
                .any(|reason| reason.contains("active team scope"))
        })
    }
}
#[derive(Debug)]
pub enum Overlay {
    AgentRebind(Box<AgentRebindOverlay>),
    None,
    PtyModal(crate::pty::PanelInstanceId),
    PanelSwitcher(PanelSwitcherState),
    PtyPasteConfirm {
        instance_id: crate::pty::PanelInstanceId,
        text: String,
    },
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
    ExtensionView(Box<ExtensionViewState>),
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
        target_scope: Option<super::inbox::InboxScope>,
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
                | Self::ExtensionView(_)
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

/// One command result. Closing the view drops only its local waiter.
#[derive(Debug)]
pub struct ExtensionViewState {
    pub host_incarnation: HostIncarnation,
    pub config_revision: ConfigRevision,
    pub session_ref: Option<SessionRef>,
    pub session_revision: Option<ConfigRevision>,
    pub operation_id: OperationId,
    pub panel_instance_id: u64,
    pub extension_id: ExtensionId,
    pub command: String,
    pub result: Option<Result<String, String>>,
    pub(crate) layout: Option<crate::ui::views::extension_view::Layout>,
    pub scroll: usize,
    pub visible_rows: usize,
    pub(in crate::app) waiter: Option<tokio::task::JoinHandle<()>>,
}

impl ExtensionViewState {
    pub fn loading(&self) -> bool {
        self.result.is_none()
    }
}

impl Drop for ExtensionViewState {
    fn drop(&mut self) {
        if let Some(waiter) = self.waiter.take() {
            waiter.abort();
        }
    }
}
