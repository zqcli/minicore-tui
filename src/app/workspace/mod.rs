//! Interactive workspace picker (`/workspace`, footer click) and path binding
//! for draft/new sessions (`/new [path]`) and open sessions (`session.update`).

mod browse;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use minicore_host_protocol::{DirectoryEntry, NullablePatch, SessionConfigPatch, WorkspaceRef};

use crate::app::filter_list::FilterList;
use crate::app::{App, Msg, NoticeLevel, Overlay, picker};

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
    pub id: u64,
    pub directory: String,
    pub parent: Option<String>,
    pub list: FilterList,
    pub entries: Vec<DirectoryEntry>,
    pub roots: Vec<String>,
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
        let matches = |s: &str| picker::fuzzy_match(s, query);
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
            .chain(self.roots.iter().map(|path| Root(path)))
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

    pub(in crate::app) fn request_workspace_change(
        &mut self,
        raw: String,
        start_new_session: bool,
    ) {
        if !self.require_control() {
            return;
        }
        let base = if let Overlay::Workspace(picker) = &self.overlay
            && !picker.directory.is_empty()
        {
            PathBuf::from(&picker.directory)
        } else {
            self.active_workspace_path()
                .map(PathBuf::from)
                .unwrap_or_else(|| self.nav.workspace.clone())
        };
        let resolved = resolve_workspace_path(&raw, &base);
        let request = self.next_operation();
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
                start_new_session,
                result,
            }
        });
    }

    pub(in crate::app) fn on_workspace_validated(
        &mut self,
        _request: u64,
        start_new_session: bool,
        result: Result<PathBuf, String>,
    ) {
        let canonical = match result {
            Ok(path) => path,
            Err(error) => {
                if let Overlay::Workspace(picker) = &mut self.overlay {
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
        self.nav.launch_workspace = Some(canonical.clone());
        self.nav.workspace = canonical;
        if matches!(self.overlay, Overlay::Workspace(_)) {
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

    pub(in crate::app) fn clear_workspace(&mut self) {
        if !self.require_control() {
            return;
        }
        self.nav.launch_workspace = None;
        if matches!(self.overlay, Overlay::Workspace(_)) {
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
}
