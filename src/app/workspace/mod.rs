//! Interactive workspace picker (`/workspace`, footer click) and path binding
//! for draft/new sessions (`/new [path]`) and open sessions (`session.update`).

mod browse;
pub(super) use browse::list_entries;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use minicore_host_protocol::{AgentId, DirectoryEntry, MessageMode, SessionRef};

use crate::app::filter_list::{self, FilterList};
use crate::app::{App, LaunchSettings, Msg, Overlay, resident::Target};

/// Ownership captured when an asynchronous workspace validation starts.
pub enum WorkspaceOrigin {
    Draft,
    Session(Target),
    NewSession {
        generation: u64,
        agent_id: Option<AgentId>,
        launch: LaunchSettings,
    },
}

pub struct WorkspaceChange {
    pub(in crate::app) request: u64,
    picker_id: Option<u64>,
    pub(in crate::app) path: Option<PathBuf>,
}

impl WorkspaceChange {
    fn confirmation(&self) -> String {
        self.path.as_deref().map_or_else(
            || "Workspace cleared".into(),
            |path| format!("Workspace set to {}", workspace_label(path)),
        )
    }
}

/// Validated `/new <path>` input for the shared Session creation path.
pub(in crate::app) struct WorkspaceLaunch {
    pub generation: u64,
    pub agent_id: Option<AgentId>,
    pub launch: LaunchSettings,
    pub request: u64,
    pub path: PathBuf,
}

#[derive(Clone, Copy)]
pub enum WorkspaceRow<'a> {
    CurrentDir(&'a str),
    ParentDir(&'a str),
    Folder(&'a DirectoryEntry),
    Recent(&'a str),
    Root(&'a str),
}

impl<'a> WorkspaceRow<'a> {
    pub fn path(self) -> &'a str {
        match self {
            Self::CurrentDir(path)
            | Self::ParentDir(path)
            | Self::Recent(path)
            | Self::Root(path) => path,
            Self::Folder(entry) => &entry.path,
        }
    }
}

#[derive(Debug, Default)]
pub struct WorkspacePicker {
    pub(in crate::app) target: Option<Target>,
    pub id: u64,
    pub directory: String,
    pub parent: Option<String>,
    pub list: FilterList,
    pub entries: Vec<DirectoryEntry>,
    pub roots: Option<Vec<String>>,
    pub recent: Vec<String>,
    /// Inline new-folder name input toggled via `Ctrl+N`.
    pub creating: Option<String>,
    pub pending: Option<u64>,
    pub error: Option<String>,
}

impl WorkspacePicker {
    pub fn rows(&self) -> Vec<WorkspaceRow<'_>> {
        use WorkspaceRow::{CurrentDir, Folder, ParentDir, Recent, Root};

        let query = self.list.filter.trim();
        let matches = |s: &str| filter_list::fuzzy_match(s, query);
        let mut rows = Vec::new();
        let mut seen = HashSet::new();

        let directory = self.directory.as_str();
        if !directory.is_empty() && matches(directory) {
            rows.push(CurrentDir(directory));
            seen.insert(directory);
        }
        if query.is_empty()
            && let Some(path) = &self.parent
        {
            rows.push(ParentDir(path));
        }
        for entry in &self.entries {
            if !entry.is_file && (matches(&entry.name) || matches(&entry.path)) {
                rows.push(Folder(entry));
                seen.insert(entry.path.as_str());
            }
        }
        for path in self
            .recent
            .iter()
            .map(|path| Recent(path))
            .chain(self.roots.iter().flatten().map(|path| Root(path)))
        {
            let key = path.path();
            if !seen.contains(key) && (matches(key) || matches(&display_path(key))) {
                rows.push(path);
                seen.insert(key);
            }
        }
        rows
    }
}

/// Returns whether user input looks like an explicit path (`~`, `/...`, `./...`, `../...`,
/// or Windows drive/separator path) rather than a fuzzy filter word.
pub fn looks_like_path(input: &str) -> bool {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return false;
    }
    trimmed == "~"
        || trimmed.starts_with("~/")
        || trimmed.starts_with("~\\")
        || trimmed == "."
        || trimmed == ".."
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with(".\\")
        || trimmed.starts_with("..\\")
        || Path::new(trimmed).is_absolute()
        || trimmed.contains('/')
        || trimmed.contains('\\')
}

/// Expands leading `~` and resolves relative paths against `base`.
pub fn resolve_workspace_path(raw: &str, base: &Path) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    let expanded = if trimmed == "~" {
        crate::config::home_dir()
            .ok_or_else(|| "Cannot expand '~': home directory could not be resolved".to_owned())?
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        crate::config::home_dir()
            .ok_or_else(|| "Cannot expand '~': home directory could not be resolved".to_owned())?
            .join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    Ok(if expanded.is_absolute() {
        expanded
    } else {
        base.join(expanded)
    })
}

pub fn display_path(path: &str) -> String {
    crate::ui::transcript::home_relative(Path::new(path))
        .display()
        .to_string()
}

fn workspace_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

impl App {
    /// Active workspace path for the current Session, or draft launch workspace when no Session is open.
    pub fn active_workspace_path(&self) -> Option<&str> {
        match self.resident.current() {
            Some(session) => session
                .info
                .config
                .workspace
                .as_ref()
                .map(|ws| ws.path.as_str()),
            None => self.nav.launch_workspace.as_deref().and_then(Path::to_str),
        }
    }

    fn workspace_target(&self) -> Option<Target> {
        if let Overlay::Workspace(picker) = &self.overlay {
            picker.target.clone()
        } else {
            self.resident.current().map(crate::app::Session::target)
        }
    }
    fn begin_workspace_change(&mut self) -> (u64, Option<u64>) {
        self.nav.workspace_target = None;
        let request = self.next_operation();
        self.nav.workspace_requests.begin(request);
        let picker_id = if let Overlay::Workspace(picker) = &mut self.overlay {
            picker.pending = Some(request);
            picker.error = None;
            Some(picker.id)
        } else {
            None
        };
        (request, picker_id)
    }

    fn workspace_picker_for(
        &mut self,
        request: u64,
        picker_id: Option<u64>,
    ) -> Option<&mut WorkspacePicker> {
        match &mut self.overlay {
            Overlay::Workspace(picker)
                if Some(picker.id) == picker_id && picker.pending == Some(request) =>
            {
                Some(picker)
            }
            _ => None,
        }
    }

    fn current_workspace_response(&mut self, request: u64, picker_id: Option<u64>) -> bool {
        let current = self.nav.workspace_requests.is_current(request);
        if !current && let Some(picker) = self.workspace_picker_for(request, picker_id) {
            picker.pending = None;
        }
        current
    }

    fn close_workspace_picker_for(&mut self, request: u64, picker_id: Option<u64>) {
        if self.workspace_picker_for(request, picker_id).is_some() {
            self.overlay = Overlay::None;
        }
    }

    fn workspace_error(
        &mut self,
        request: u64,
        picker_id: Option<u64>,
        target: Option<&SessionRef>,
        error: String,
    ) {
        if let Some(picker) = self.workspace_picker_for(request, picker_id) {
            picker.pending = None;
            picker.error = Some(error);
        } else if let Some(target) = target {
            self.with_notice_for(target, |app| app.error(error));
        } else {
            self.error(error);
        }
    }

    pub(in crate::app) fn request_workspace_change(
        &mut self,
        raw: String,
        start_new_session: bool,
    ) {
        if !self.require_control() {
            return;
        }
        let origin = if start_new_session {
            // Claim navigation order before validation can finish out of order.
            self.nav.cancel_navigation();
            WorkspaceOrigin::NewSession {
                generation: self.nav.open_generation,
                agent_id: self.current_agent_id().cloned(),
                launch: self.catalog.launch.clone(),
            }
        } else {
            self.workspace_target()
                .map_or(WorkspaceOrigin::Draft, WorkspaceOrigin::Session)
        };
        let base = if let Overlay::Workspace(picker) = &self.overlay
            && !picker.directory.is_empty()
        {
            PathBuf::from(&picker.directory)
        } else {
            self.active_workspace_path()
                .map(PathBuf::from)
                .unwrap_or_else(|| self.nav.workspace.clone())
        };
        let resolved = match resolve_workspace_path(&raw, &base) {
            Ok(path) => path,
            Err(error) => {
                if let Overlay::Workspace(picker) = &mut self.overlay {
                    picker.error = Some(error);
                } else {
                    self.error(error);
                }
                return;
            }
        };
        let (request, origin_picker_id) = self.begin_workspace_change();
        if let WorkspaceOrigin::Session(target) = &origin {
            self.nav.workspace_target = Some(target.clone());
        }
        let embedded = self.host.client.host().is_some();
        self.spawn_msg(async move {
            let result = if embedded {
                tokio::task::spawn_blocking(move || {
                    let canonical = std::fs::canonicalize(&resolved).map_err(|error| {
                        format!("Workspace not found ({}): {error}", resolved.display())
                    })?;
                    if !canonical.is_dir() {
                        return Err(format!(
                            "Workspace is not a directory: {}",
                            canonical.display()
                        ));
                    }
                    Ok(canonical)
                })
                .await
                .unwrap_or_else(|e| Err(format!("Workspace check failed: {e}")))
            } else {
                Ok(resolved)
            };
            Msg::WorkspaceValidated {
                request,
                origin_picker_id,
                origin,
                result,
            }
        });
    }

    pub(in crate::app) fn on_workspace_validated(
        &mut self,
        request: u64,
        picker_id: Option<u64>,
        origin: WorkspaceOrigin,
        result: Result<PathBuf, String>,
    ) {
        if !self.current_workspace_response(request, picker_id) {
            return;
        }
        let path = match result {
            Ok(path) => path,
            Err(error) => {
                let target = match &origin {
                    WorkspaceOrigin::Session(target) => Some(&target.session),
                    _ => None,
                };
                self.nav.workspace_target = None;
                self.workspace_error(request, picker_id, target, error);
                return;
            }
        };
        if !self.require_control() {
            if let Some(picker) = self.workspace_picker_for(request, picker_id) {
                picker.pending = None;
            }
            return;
        }
        match origin {
            WorkspaceOrigin::NewSession {
                generation,
                agent_id,
                launch,
            } => {
                self.close_workspace_picker_for(request, picker_id);
                self.start_session_creation(
                    None,
                    MessageMode::Steer,
                    Some(WorkspaceLaunch {
                        generation,
                        agent_id,
                        launch,
                        request,
                        path,
                    }),
                );
            }
            origin => {
                let change = WorkspaceChange {
                    request,
                    picker_id,
                    path: Some(path),
                };
                if let WorkspaceOrigin::Session(target) = origin {
                    self.update_workspace_target(target, change);
                } else {
                    self.apply_draft_workspace(change);
                }
            }
        }
    }

    pub(in crate::app) fn on_workspace_session_created(
        &mut self,
        request: u64,
        path: PathBuf,
        selected: bool,
    ) {
        if self.nav.workspace_requests.is_current(request) {
            self.flash_text(format!("New session in {}", workspace_label(&path)));
            if selected {
                self.nav.launch_workspace = Some(path);
            }
        }
    }

    pub(in crate::app) fn on_session_workspace_updated(
        &mut self,
        target: SessionRef,
        change: WorkspaceChange,
        result: Result<bool, String>,
    ) {
        if result.is_ok() {
            if let Some(epoch) = self.resident.find(&target).map(|session| session.epoch) {
                self.refresh_session_details_for(epoch);
            }
            self.refresh_catalogs();
        }
        if !self.current_workspace_response(change.request, change.picker_id) {
            return;
        }
        self.nav.workspace_target = None;
        match result {
            Ok(busy) => {
                self.close_workspace_picker_for(change.request, change.picker_id);
                let mut message = change.confirmation();
                if self.current_ref().as_ref() != Some(&target) {
                    let name = self
                        .resident
                        .find(&target)
                        .map(|session| self.session_label(session.epoch))
                        .or_else(|| self.catalog.session_summary(&target)?.title.clone())
                        .unwrap_or_else(|| target.session_id.to_string());
                    message.push_str(&format!(" for \"{name}\""));
                } else if let Some(path) = change.path {
                    self.nav.launch_workspace = Some(path);
                }
                if busy {
                    message.push_str(" (next turn)");
                }
                self.flash_text(message);
            }
            Err(error) => {
                self.workspace_error(change.request, change.picker_id, Some(&target), error);
            }
        }
    }

    fn apply_draft_workspace(&mut self, change: WorkspaceChange) {
        self.close_workspace_picker_for(change.request, change.picker_id);
        self.flash_text(change.confirmation());
        if self.resident.current().is_none()
            && !self.nav.loading_session
            && let Some(path) = &change.path
        {
            self.nav.workspace = path.clone();
        }
        self.nav.launch_workspace = change.path;
    }

    pub(in crate::app) fn clear_workspace(&mut self) {
        if !self.require_control() {
            return;
        }
        let (request, picker_id) = self.begin_workspace_change();
        let change = WorkspaceChange {
            request,
            picker_id,
            path: None,
        };
        if let Some(target) = self.workspace_target() {
            self.nav.workspace_target = Some(target.clone());
            // A plain /new uses the cleared default even while the Host write is pending.
            self.nav.launch_workspace = None;
            self.update_workspace_target(target, change);
        } else {
            self.apply_draft_workspace(change);
        }
    }
}
