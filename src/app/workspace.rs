//! Interactive workspace picker (`/workspace`, footer click) and path binding
//! for draft/new sessions (`/new [path]`) and open sessions (`session.update`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent};
use minicore_host_protocol::{
    DirectoryEntry, DirectoryListRequest, DirectoryListResult, DirectoryMkdirRequest,
    DirectoryMkdirResult, NullablePatch, SessionConfigPatch, WorkspaceRef,
};

use super::{App, Msg, NoticeLevel, Overlay, tasks};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceRowKind {
    CurrentDir,
    ParentDir,
    Folder,
    Recent,
    Root,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceRow {
    pub kind: WorkspaceRowKind,
    pub label: String,
    pub detail: String,
    pub path: String,
    pub is_active: bool,
}

#[derive(Debug, Default)]
pub struct WorkspacePicker {
    pub id: u64,
    pub directory: String,
    pub parent: Option<String>,
    pub filter: String,
    pub entries: Vec<DirectoryEntry>,
    pub roots: Vec<String>,
    pub recent: Vec<String>,
    /// Inline new-folder name input toggled via `Ctrl+N`.
    pub creating: Option<String>,
    pub pending: Option<u64>,
    pub error: Option<String>,
}

impl WorkspacePicker {
    pub fn rows(&self, active_workspace: Option<&str>) -> Vec<WorkspaceRow> {
        let query = self.filter.trim();
        let mut rows = Vec::new();
        let mut seen = HashSet::new();

        if !self.directory.is_empty() {
            let dir_name = Path::new(&self.directory)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| self.directory.clone());
            if query.is_empty()
                || super::picker::fuzzy_match(&dir_name, query)
                || super::picker::fuzzy_match(&self.directory, query)
            {
                rows.push(WorkspaceRow {
                    kind: WorkspaceRowKind::CurrentDir,
                    label: format!(". ({dir_name})"),
                    detail: "select current directory".into(),
                    path: self.directory.clone(),
                    is_active: active_workspace == Some(self.directory.as_str()),
                });
                seen.insert(self.directory.clone());
            }
        }

        if query.is_empty()
            && let Some(parent) = &self.parent
        {
            rows.push(WorkspaceRow {
                kind: WorkspaceRowKind::ParentDir,
                label: "../".into(),
                detail: "parent directory".into(),
                path: parent.clone(),
                is_active: false,
            });
        }

        for entry in &self.entries {
            if entry.is_file {
                continue;
            }
            if !super::picker::fuzzy_match(&entry.name, query)
                && !super::picker::fuzzy_match(&entry.path, query)
            {
                continue;
            }
            seen.insert(entry.path.clone());
            rows.push(WorkspaceRow {
                kind: WorkspaceRowKind::Folder,
                label: format!("{}/", entry.name),
                detail: "folder".into(),
                path: entry.path.clone(),
                is_active: active_workspace == Some(entry.path.as_str()),
            });
        }

        for recent in &self.recent {
            if seen.contains(recent) {
                continue;
            }
            let display = display_path(recent);
            let name = Path::new(recent)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| display.clone());
            if !super::picker::fuzzy_match(&name, query)
                && !super::picker::fuzzy_match(&display, query)
                && !super::picker::fuzzy_match(recent, query)
            {
                continue;
            }
            seen.insert(recent.clone());
            rows.push(WorkspaceRow {
                kind: WorkspaceRowKind::Recent,
                label: display,
                detail: "recent".into(),
                path: recent.clone(),
                is_active: active_workspace == Some(recent.as_str()),
            });
        }

        for root in &self.roots {
            if seen.contains(root) {
                continue;
            }
            let display = display_path(root);
            if !super::picker::fuzzy_match(&display, query)
                && !super::picker::fuzzy_match(root, query)
            {
                continue;
            }
            seen.insert(root.clone());
            rows.push(WorkspaceRow {
                kind: WorkspaceRowKind::Root,
                label: display,
                detail: "root".into(),
                path: root.clone(),
                is_active: active_workspace == Some(root.as_str()),
            });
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
pub fn resolve_workspace_path(raw: &str, base: &Path) -> PathBuf {
    let trimmed = raw.trim();
    let expanded = if trimmed == "~" {
        crate::config::home_dir().unwrap_or_else(|| PathBuf::from(trimmed))
    } else if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        match crate::config::home_dir() {
            Some(home) => home.join(rest),
            None => PathBuf::from(trimmed),
        }
    } else {
        PathBuf::from(trimmed)
    };
    if expanded.is_absolute() {
        expanded
    } else {
        base.join(expanded)
    }
}

pub fn display_path(path: &str) -> String {
    crate::ui::transcript::home_relative(Path::new(path))
        .display()
        .to_string()
}

fn local_list_dirs(path: &Path) -> Result<DirectoryListResult, String> {
    let canonical = std::fs::canonicalize(path)
        .map_err(|error| format!("Cannot open {}: {error}", path.display()))?;
    if !canonical.is_dir() {
        return Err(format!("Not a directory: {}", canonical.display()));
    }
    let mut entries = Vec::new();
    let read = std::fs::read_dir(&canonical)
        .map_err(|error| format!("Cannot read {}: {error}", canonical.display()))?;
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let entry_path = entry.path();
        let is_dir = file_type.is_dir() || (file_type.is_symlink() && entry_path.is_dir());
        if !is_dir {
            continue;
        }
        entries.push(DirectoryEntry {
            name,
            path: entry_path.to_string_lossy().into_owned(),
            is_file: false,
        });
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    let parent = canonical
        .parent()
        .filter(|p| *p != canonical.as_path())
        .map(|p| p.to_string_lossy().into_owned());
    Ok(DirectoryListResult {
        path: canonical.to_string_lossy().into_owned(),
        parent,
        is_file: false,
        entries,
        next_cursor: None,
    })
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
            None => self.launch_workspace.as_deref().and_then(Path::to_str),
        }
    }

    fn recent_workspaces(&self) -> Vec<String> {
        let mut pairs: Vec<(minicore_host_protocol::Timestamp, String)> = self
            .sessions()
            .filter_map(|summary| {
                let path = summary.workspace.as_ref()?.path.clone();
                (!path.trim().is_empty()).then_some((summary.last_activity_at, path))
            })
            .collect();
        pairs.sort_by_key(|a| std::cmp::Reverse(a.0));
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (_, path) in pairs {
            if seen.insert(path.clone()) {
                out.push(path);
            }
        }
        out
    }

    pub fn open_workspace_picker(&mut self) {
        let start = self
            .active_workspace_path()
            .map(str::to_owned)
            .or_else(|| {
                self.launch_workspace
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| self.workspace.to_string_lossy().into_owned());
        let id = self.next_operation();
        let recent = self.recent_workspaces();
        self.overlay = Overlay::Workspace {
            selected: 0,
            picker: Box::new(WorkspacePicker {
                id,
                directory: start.clone(),
                recent,
                ..WorkspacePicker::default()
            }),
        };
        self.browse_workspace(start);
    }

    fn browse_workspace(&mut self, path: String) {
        let request = self.next_operation();
        let Overlay::Workspace { picker, .. } = &mut self.overlay else {
            return;
        };
        picker.pending = Some(request);
        picker.error = None;
        let client = self.client.clone();
        let embedded = client.host().is_some();
        self.spawn_msg(async move {
            let roots: Vec<String> = client
                .workspace_roots(tasks::options())
                .await
                .map(|res| res.roots.into_iter().map(|entry| entry.path).collect())
                .unwrap_or_default();
            let result = if !roots.is_empty() {
                async {
                    let mut entries = Vec::new();
                    let mut cursor = None;
                    loop {
                        let mut page = client
                            .workspace_list(
                                DirectoryListRequest {
                                    path: path.clone(),
                                    hidden: false,
                                    include_files: false,
                                    workspace_session: None,
                                    cursor,
                                    limit: 500,
                                },
                                tasks::options(),
                            )
                            .await
                            .map_err(|e| e.to_string())?;
                        entries.append(&mut page.entries);
                        cursor = page.next_cursor.take();
                        if cursor.is_none() {
                            page.entries = entries;
                            break Ok(page);
                        }
                    }
                }
                .await
            } else if embedded {
                let target = PathBuf::from(&path);
                tokio::task::spawn_blocking(move || local_list_dirs(&target))
                    .await
                    .unwrap_or_else(|e| Err(format!("Directory listing failed: {e}")))
            } else {
                Err("Host has no configured workspace_roots for remote browsing".into())
            };
            Msg::WorkspaceListed {
                request,
                roots,
                result,
            }
        });
    }

    pub(super) fn on_workspace_listed(
        &mut self,
        request: u64,
        roots: Vec<String>,
        result: Result<DirectoryListResult, String>,
    ) {
        let Overlay::Workspace { selected, picker } = &mut self.overlay else {
            return;
        };
        if picker.pending != Some(request) {
            return;
        }
        picker.pending = None;
        picker.roots = roots;
        match result {
            Err(error) => picker.error = Some(error),
            Ok(mut listed) => {
                listed.entries.sort_by_key(|a| a.name.to_lowercase());
                picker.directory = listed.path;
                picker.parent = listed.parent;
                picker.entries = listed.entries;
                picker.filter.clear();
                picker.error = None;
                *selected = 0;
            }
        }
    }

    fn create_workspace_dir(&mut self, parent: String, name: String) {
        let name = name.trim().to_owned();
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            if let Overlay::Workspace { picker, .. } = &mut self.overlay {
                picker.error = Some("Enter a single valid folder name".into());
            }
            return;
        }
        let request = self.next_operation();
        let use_host_rpc = match &mut self.overlay {
            Overlay::Workspace { picker, .. } => {
                picker.pending = Some(request);
                picker.error = None;
                !picker.roots.is_empty()
            }
            _ => return,
        };
        let client = self.client.clone();
        let embedded = client.host().is_some();
        self.spawn_msg(async move {
            let result = if use_host_rpc {
                async {
                    let receipt = client
                        .workspace_mkdir(
                            DirectoryMkdirRequest {
                                operation_id: tasks::operation_id()?,
                                parent,
                                name,
                            },
                            tasks::options(),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    match receipt.result {
                        DirectoryMkdirResult::Created { path } => Ok(path),
                        DirectoryMkdirResult::Failed { error } => Err(error.to_string()),
                        DirectoryMkdirResult::Creating {} => {
                            Err("Directory creation is still in progress".into())
                        }
                    }
                }
                .await
            } else if embedded {
                let target = PathBuf::from(&parent).join(&name);
                tokio::task::spawn_blocking(move || {
                    std::fs::create_dir(&target)
                        .map_err(|e| format!("Cannot create {}: {e}", target.display()))?;
                    let canonical = std::fs::canonicalize(&target).unwrap_or(target);
                    Ok(canonical.to_string_lossy().into_owned())
                })
                .await
                .unwrap_or_else(|e| Err(format!("Directory creation failed: {e}")))
            } else {
                Err("Host has no configured workspace_roots for remote directory creation".into())
            };
            Msg::WorkspaceCreated { request, result }
        });
    }

    pub(super) fn on_workspace_created(&mut self, request: u64, result: Result<String, String>) {
        let Overlay::Workspace { picker, .. } = &mut self.overlay else {
            return;
        };
        if picker.pending != Some(request) {
            return;
        }
        picker.pending = None;
        match result {
            Err(error) => picker.error = Some(error),
            Ok(path) => {
                picker.creating = None;
                picker.error = None;
                let name = Path::new(&path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.clone());
                self.flash_text(format!("Created {name}/"));
                self.browse_workspace(path);
            }
        }
    }

    pub(super) fn request_workspace_change(&mut self, raw: String, start_new_session: bool) {
        if !self.require_control() {
            return;
        }
        let base = if let Overlay::Workspace { picker, .. } = &self.overlay
            && !picker.directory.is_empty()
        {
            PathBuf::from(&picker.directory)
        } else {
            self.active_workspace_path()
                .map(PathBuf::from)
                .unwrap_or_else(|| self.workspace.clone())
        };
        let resolved = resolve_workspace_path(&raw, &base);
        let request = self.next_operation();
        let embedded = self.client.host().is_some();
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
                start_new_session,
                result,
            }
        });
    }

    pub(super) fn on_workspace_validated(
        &mut self,
        _request: u64,
        start_new_session: bool,
        result: Result<PathBuf, String>,
    ) {
        let canonical = match result {
            Ok(path) => path,
            Err(error) => {
                if let Overlay::Workspace { picker, .. } = &mut self.overlay {
                    picker.error = Some(error);
                } else {
                    self.notice(NoticeLevel::Error, error);
                }
                return;
            }
        };
        let label = canonical
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| canonical.display().to_string());
        let path_str = canonical.to_string_lossy().into_owned();
        self.launch_workspace = Some(canonical.clone());
        self.workspace = canonical;
        if matches!(self.overlay, Overlay::Workspace { .. }) {
            self.overlay = Overlay::None;
        }
        if start_new_session {
            self.create_session();
            self.flash_text(format!("New session in {label}"));
            return;
        }
        if let Some(session) = self.resident.current() {
            let busy = session.is_busy();
            self.update_session(SessionConfigPatch {
                workspace: NullablePatch::Set(WorkspaceRef { path: path_str }),
                ..Default::default()
            });
            self.flash_text(if busy {
                format!("Workspace set to {label} (next turn)")
            } else {
                format!("Workspace set to {label}")
            });
        } else {
            self.flash_text(format!("Workspace set to {label}"));
        }
    }

    pub(super) fn clear_workspace(&mut self) {
        if !self.require_control() {
            return;
        }
        self.launch_workspace = None;
        if matches!(self.overlay, Overlay::Workspace { .. }) {
            self.overlay = Overlay::None;
        }
        if let Some(session) = self.resident.current() {
            let busy = session.is_busy();
            self.update_session(SessionConfigPatch {
                workspace: NullablePatch::Clear,
                ..Default::default()
            });
            self.flash_text(if busy {
                "Workspace cleared (next turn)"
            } else {
                "Workspace cleared"
            });
        } else {
            self.flash_text("Workspace cleared");
        }
    }

    pub(super) fn edit_workspace_filter(&mut self, text: &str) {
        let Overlay::Workspace { selected, picker } = &mut self.overlay else {
            return;
        };
        let flat = text.replace(['\r', '\n'], " ");
        let clean = crate::wrap::sanitize(&flat);
        if let Some(name) = &mut picker.creating {
            name.push_str(&clean);
        } else {
            picker.filter.push_str(&clean);
            *selected = 0;
        }
        picker.error = None;
    }

    pub(super) fn on_workspace_key(&mut self, key: KeyEvent) {
        let ctrl = super::keys::is_ctrl(key);
        let alt = super::keys::is_alt(key);
        let code = super::keys::ascii_key(key.code);
        let creating = matches!(
            &self.overlay,
            Overlay::Workspace { picker, .. } if picker.creating.is_some()
        );
        if creating {
            match code {
                KeyCode::Esc => {
                    if let Overlay::Workspace { picker, .. } = &mut self.overlay {
                        picker.creating = None;
                        picker.error = None;
                    }
                }
                KeyCode::Enter if !ctrl && !alt => {
                    if let Overlay::Workspace { picker, .. } = &self.overlay
                        && let Some(name) = picker.creating.clone()
                    {
                        let parent = picker.directory.clone();
                        self.create_workspace_dir(parent, name);
                    }
                }
                KeyCode::Char('u') if ctrl => {
                    if let Overlay::Workspace { picker, .. } = &mut self.overlay
                        && let Some(name) = &mut picker.creating
                    {
                        name.clear();
                        picker.error = None;
                    }
                }
                KeyCode::Backspace => {
                    if let Overlay::Workspace { picker, .. } = &mut self.overlay
                        && let Some(name) = &mut picker.creating
                    {
                        name.pop();
                        picker.error = None;
                    }
                }
                KeyCode::Char(_) if !ctrl && !alt => {
                    if let KeyCode::Char(ch) = key.code {
                        self.edit_workspace_filter(&ch.to_string());
                    }
                }
                _ => {}
            }
            return;
        }

        match code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up => self.overlay_move(-1),
            KeyCode::Down => self.overlay_move(1),
            KeyCode::PageUp => self.overlay_move(-8),
            KeyCode::PageDown => self.overlay_move(8),
            KeyCode::Char('n') if ctrl => {
                if let Overlay::Workspace { picker, .. } = &mut self.overlay {
                    picker.creating = Some(String::new());
                    picker.error = None;
                }
            }
            KeyCode::Char('d') if ctrl => self.clear_workspace(),
            KeyCode::Char('u') if ctrl => {
                if let Overlay::Workspace { selected, picker } = &mut self.overlay {
                    picker.filter.clear();
                    picker.error = None;
                    *selected = 0;
                }
            }
            KeyCode::Char('v') if ctrl || alt => self.paste_clipboard(),
            KeyCode::Left if !ctrl && !alt => {
                if let Overlay::Workspace { picker, .. } = &self.overlay
                    && picker.pending.is_none()
                    && let Some(parent) = picker.parent.clone()
                {
                    self.browse_workspace(parent);
                }
            }
            KeyCode::Right | KeyCode::Tab if !ctrl && !alt => self.descend_workspace(),
            KeyCode::Enter if !ctrl && !alt => self.accept_workspace(),
            KeyCode::Backspace => {
                let parent_jump = match &mut self.overlay {
                    Overlay::Workspace { selected, picker } => {
                        if !picker.filter.is_empty() {
                            picker.filter.pop();
                            picker.error = None;
                            *selected = 0;
                            None
                        } else if picker.pending.is_none() {
                            picker.parent.clone()
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                if let Some(parent) = parent_jump {
                    self.browse_workspace(parent);
                }
            }
            KeyCode::Char(_) if !ctrl && !alt => {
                if let KeyCode::Char(ch) = key.code {
                    self.edit_workspace_filter(&ch.to_string());
                }
            }
            _ => {}
        }
    }

    pub(super) fn descend_workspace(&mut self) {
        let active = self.active_workspace_path().map(str::to_owned);
        let target = match &self.overlay {
            Overlay::Workspace { selected, picker } => {
                if picker.pending.is_some() {
                    return;
                }
                if looks_like_path(&picker.filter) {
                    let base = PathBuf::from(&picker.directory);
                    Some(
                        resolve_workspace_path(&picker.filter, &base)
                            .to_string_lossy()
                            .into_owned(),
                    )
                } else {
                    let rows = picker.rows(active.as_deref());
                    rows.get(*selected).and_then(|row| match row.kind {
                        WorkspaceRowKind::CurrentDir => None,
                        WorkspaceRowKind::ParentDir
                        | WorkspaceRowKind::Folder
                        | WorkspaceRowKind::Recent
                        | WorkspaceRowKind::Root => Some(row.path.clone()),
                    })
                }
            }
            _ => None,
        };
        if let Some(path) = target {
            self.browse_workspace(path);
        }
    }

    pub(super) fn accept_workspace(&mut self) {
        let active = self.active_workspace_path().map(str::to_owned);
        enum Decision {
            None,
            Browse(String),
            Apply(String),
        }
        let decision = match &self.overlay {
            Overlay::Workspace { selected, picker } => {
                if picker.pending.is_some() {
                    Decision::None
                } else if looks_like_path(&picker.filter) {
                    Decision::Apply(picker.filter.trim().to_owned())
                } else {
                    let rows = picker.rows(active.as_deref());
                    match rows.get(*selected) {
                        Some(row) if row.kind == WorkspaceRowKind::ParentDir => {
                            Decision::Browse(row.path.clone())
                        }
                        Some(row) => Decision::Apply(row.path.clone()),
                        None => Decision::None,
                    }
                }
            }
            _ => Decision::None,
        };
        match decision {
            Decision::None => {}
            Decision::Browse(path) => self.browse_workspace(path),
            Decision::Apply(path) => self.request_workspace_change(path, false),
        }
    }
}
