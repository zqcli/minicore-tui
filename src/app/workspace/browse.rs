//! Interactive `/workspace` directory browser, mkdir, and keyboard navigation.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent};
use minicore_host::HostClient;
use minicore_host_protocol::{
    DirectoryEntry, DirectoryListRequest, DirectoryListResult, DirectoryMkdirRequest,
    DirectoryMkdirResult, SessionRef,
};

use super::{WorkspacePicker, WorkspaceRow, looks_like_path, resolve_workspace_path};
use crate::app::filter_list::sanitize_single_line;
use crate::app::{App, Msg, Overlay, keys, tasks};

pub(in crate::app) async fn list_entries(
    client: &HostClient,
    path: String,
    include_files: bool,
    workspace_session: Option<SessionRef>,
) -> Result<DirectoryListResult, String> {
    let mut request = DirectoryListRequest {
        path,
        hidden: false,
        include_files,
        workspace_session,
        cursor: None,
        // Both pickers filter the complete result; only remote reads need bounded wire pages.
        limit: if client.host().is_some() {
            usize::MAX
        } else {
            500
        },
    };
    let mut entries = Vec::new();
    loop {
        let mut page = client
            .workspace_list(request.clone(), tasks::options())
            .await
            .map_err(|e| crate::fault::call_error(&e))?;
        let Some(cursor) = page.next_cursor.take() else {
            if !entries.is_empty() {
                entries.append(&mut page.entries);
                page.entries = entries;
            }
            return Ok(page);
        };
        entries.append(&mut page.entries);
        request.cursor = Some(cursor);
    }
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
                self.nav
                    .launch_workspace
                    .as_ref()
                    .map(|p| p.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| self.nav.workspace.to_string_lossy().into_owned());
        let id = self.next_operation();
        let recent = self.recent_workspaces();
        self.overlay = Overlay::Workspace(Box::new(WorkspacePicker {
            id,
            directory: start.clone(),
            recent,
            ..WorkspacePicker::default()
        }));
        self.browse_workspace(start);
    }

    fn browse_workspace(&mut self, path: String) {
        let request = self.next_operation();
        let Overlay::Workspace(picker) = &mut self.overlay else {
            return;
        };
        picker.pending = Some(request);
        picker.error = None;
        let client = self.host.client.clone();
        let embedded = client.host().is_some();
        self.spawn_msg(async move {
            let roots: Vec<String> = match client.workspace_roots(tasks::options()).await {
                Ok(result) => result.roots.into_iter().map(|entry| entry.path).collect(),
                Err(error) => {
                    return Msg::WorkspaceListed {
                        request,
                        roots: None,
                        result: Err(crate::fault::call_error(&error)),
                    };
                }
            };
            let result = if !roots.is_empty() {
                list_entries(&client, path, false, None).await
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
                roots: Some(roots),
                result,
            }
        });
    }

    pub(in crate::app) fn on_workspace_listed(
        &mut self,
        request: u64,
        roots: Option<Vec<String>>,
        result: Result<DirectoryListResult, String>,
    ) {
        let Overlay::Workspace(picker) = &mut self.overlay else {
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
                picker.list.filter.clear();
                picker.list.reset_selection();
                picker.error = None;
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
            if let Overlay::Workspace(picker) = &mut self.overlay {
                picker.error = Some("Enter a single valid folder name".into());
            }
            return;
        }
        let request = self.next_operation();
        let use_host_rpc = match &mut self.overlay {
            Overlay::Workspace(picker) => {
                let Some(roots) = &picker.roots else {
                    picker.error =
                        Some("Cannot create a folder without available workspace roots".into());
                    return;
                };
                let use_host_rpc = !roots.is_empty();
                picker.pending = Some(request);
                picker.error = None;
                use_host_rpc
            }
            _ => return,
        };
        let client = self.host.client.clone();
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
                        .map_err(|e| crate::fault::call_error(&e))?;
                    match receipt.result {
                        DirectoryMkdirResult::Created { path } => Ok(path),
                        DirectoryMkdirResult::Failed { error } => {
                            Err(crate::fault::summary(&error))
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

    pub(in crate::app) fn on_workspace_created(
        &mut self,
        request: u64,
        result: Result<String, String>,
    ) {
        let Overlay::Workspace(picker) = &mut self.overlay else {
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

    pub(in crate::app) fn edit_workspace_filter(&mut self, text: &str) {
        let Overlay::Workspace(picker) = &mut self.overlay else {
            return;
        };
        if let Some(name) = &mut picker.creating {
            name.push_str(&sanitize_single_line(text));
        } else {
            picker.list.paste_single_line(text);
        }
        picker.error = None;
    }

    pub(in crate::app) fn on_workspace_key(&mut self, key: KeyEvent) {
        let ctrl = keys::is_ctrl(key);
        let alt = keys::is_alt(key);
        let code = keys::ascii_key(key.code);
        let creating = matches!(
            &self.overlay,
            Overlay::Workspace(picker) if picker.creating.is_some()
        );
        if creating {
            match code {
                KeyCode::Esc => {
                    if let Overlay::Workspace(picker) = &mut self.overlay {
                        picker.creating = None;
                        picker.error = None;
                    }
                }
                KeyCode::Enter if !ctrl && !alt => {
                    if let Overlay::Workspace(picker) = &self.overlay
                        && let Some(name) = picker.creating.clone()
                    {
                        let parent = picker.directory.clone();
                        self.create_workspace_dir(parent, name);
                    }
                }
                KeyCode::Char('u') if ctrl => {
                    if let Overlay::Workspace(picker) = &mut self.overlay
                        && let Some(name) = &mut picker.creating
                    {
                        name.clear();
                        picker.error = None;
                    }
                }
                KeyCode::Backspace => {
                    if let Overlay::Workspace(picker) = &mut self.overlay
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
            KeyCode::Esc => self.close_overlay(),
            KeyCode::Up => self.overlay_move(-1),
            KeyCode::Down => self.overlay_move(1),
            KeyCode::PageUp => self.overlay_move(-8),
            KeyCode::PageDown => self.overlay_move(8),
            KeyCode::Char('n') if ctrl => {
                if let Overlay::Workspace(picker) = &mut self.overlay {
                    picker.creating = Some(String::new());
                    picker.error = None;
                }
            }
            KeyCode::Char('d') if ctrl => self.clear_workspace(),
            KeyCode::Char('v') if ctrl || alt => self.paste_clipboard(),
            KeyCode::Left if !ctrl && !alt => {
                if let Overlay::Workspace(picker) = &self.overlay
                    && picker.pending.is_none()
                    && let Some(parent) = picker.parent.clone()
                {
                    self.browse_workspace(parent);
                }
            }
            KeyCode::Right | KeyCode::Tab if !ctrl && !alt => self.descend_workspace(),
            KeyCode::Enter if !ctrl && !alt => self.accept_workspace(),
            KeyCode::Backspace if !ctrl && !alt => {
                let parent_jump = match &mut self.overlay {
                    Overlay::Workspace(picker) => {
                        if picker.list.pop_char() {
                            picker.error = None;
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
            _ => {
                if let Overlay::Workspace(picker) = &mut self.overlay
                    && picker.list.handle_filter_key(key).is_consumed()
                {
                    picker.error = None;
                }
            }
        }
    }

    pub(in crate::app) fn descend_workspace(&mut self) {
        let target = match &self.overlay {
            Overlay::Workspace(picker) => {
                if picker.pending.is_some() {
                    return;
                }
                if looks_like_path(&picker.list.filter) {
                    let base = PathBuf::from(&picker.directory);
                    Some(
                        resolve_workspace_path(&picker.list.filter, &base)
                            .to_string_lossy()
                            .into_owned(),
                    )
                } else {
                    match picker.rows().get(picker.list.selected) {
                        Some(WorkspaceRow::CurrentDir(_)) | None => None,
                        Some(row) => Some(row.path().to_owned()),
                    }
                }
            }
            _ => None,
        };
        if let Some(path) = target {
            self.browse_workspace(path);
        }
    }

    pub(in crate::app) fn accept_workspace(&mut self) {
        enum Decision {
            None,
            Browse(String),
            Apply(String),
        }
        let decision = match &self.overlay {
            Overlay::Workspace(picker) => {
                if picker.pending.is_some() {
                    Decision::None
                } else if looks_like_path(&picker.list.filter) {
                    Decision::Apply(picker.list.filter.trim().to_owned())
                } else {
                    match picker.rows().get(picker.list.selected) {
                        Some(WorkspaceRow::ParentDir(path)) => Decision::Browse((*path).to_owned()),
                        Some(row) => Decision::Apply(row.path().to_owned()),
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
