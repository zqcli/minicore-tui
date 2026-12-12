//! On-demand Host directory browsing. Picking a file inserts only a text reference.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent};
use minicore_host_protocol::{
    DirectoryEntry, DirectoryListRequest, DirectoryListResult, SessionRef,
};

use super::filter_list::FilterList;
use super::{App, Msg, NoticeLevel, Overlay, tasks};

#[derive(Debug, Default)]
pub struct FileBrowser {
    pub id: u64,
    pub directory: String,
    pub list: FilterList,
    entries: Vec<DirectoryEntry>,
    matches: Vec<usize>,
    pub pending: Option<(u64, String)>,
    pub error: Option<String>,
    draft_version: u64,
    cursor: usize,
}

impl FileBrowser {
    pub fn rows(&self) -> impl ExactSizeIterator<Item = &DirectoryEntry> {
        self.matches.iter().map(|&index| &self.entries[index])
    }

    fn refilter(&mut self) {
        let query = self.list.filter.trim();
        self.matches = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| super::picker::fuzzy_match(&entry.name, query))
            .map(|(index, _)| index)
            .collect();
    }
}

/// Paths are references, not shell arguments or attachments. Quote whitespace
/// and escapes so a path with spaces remains visibly one reference.
pub(crate) fn path_reference(path: &Path, workspace: &Path) -> String {
    let relative = path.strip_prefix(workspace).ok();
    #[cfg(windows)]
    let relative = relative.or_else(|| relative_to_verbatim_workspace(path, workspace));
    quote_reference(relative.unwrap_or(path))
}

fn quote_reference(path: &Path) -> String {
    let path = path.to_string_lossy();
    if path
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '"' | '\\'))
    {
        format!(
            "@{}",
            serde_json::to_string(path.as_ref()).expect("path string")
        )
    } else {
        format!("@{path}")
    }
}

#[cfg(windows)]
fn relative_to_verbatim_workspace<'a>(path: &'a Path, workspace: &Path) -> Option<&'a Path> {
    use std::path::{Component, Prefix};

    // Host directory results use ordinary spelling when the path permits it,
    // while the Session's workspace can retain its verbatim Windows prefix.
    if !path.is_absolute() || !workspace.is_absolute() {
        return None;
    }
    let mut path = path.components();
    let mut workspace = workspace.components();
    let (Some(Component::Prefix(path_prefix)), Some(Component::Prefix(workspace_prefix))) =
        (path.next(), workspace.next())
    else {
        return None;
    };
    let same_root = match (path_prefix.kind(), workspace_prefix.kind()) {
        (Prefix::Disk(a), Prefix::VerbatimDisk(b)) => a == b,
        (Prefix::UNC(a, b), Prefix::VerbatimUNC(c, d)) => a == c && b == d,
        _ => false,
    };
    (same_root && workspace.all(|part| path.next() == Some(part))).then_some(path.as_path())
}

impl App {
    pub(super) fn reference_session(&self) -> Option<SessionRef> {
        match &self.dock.inbox_edit {
            Some(edit) => Some(edit.target.session.clone()),
            None => self.current_ref(),
        }
    }

    fn reference_workspace(&self) -> Option<&Path> {
        if let Some(edit) = &self.dock.inbox_edit {
            let target = &edit.target.session;
            // An Inbox edit may target a Session that has never been opened here.
            let workspace = match self.resident.find(target) {
                Some(session) => session.info.config.workspace.as_ref(),
                None => self.session_summary(target)?.workspace.as_ref(),
            };
            return workspace.map(|workspace| Path::new(&workspace.path));
        }
        Some(
            self.active_workspace_path()
                .map_or(self.nav.workspace.as_path(), Path::new),
        )
    }

    pub(super) fn open_files(&mut self) {
        self.composer.place_cursor(self.composer.cursor(), false);
        let Some(workspace) = self.reference_workspace() else {
            self.notice(NoticeLevel::Error, "Inbox target workspace unavailable");
            return;
        };
        let directory = workspace.to_string_lossy().into_owned();
        let id = self.next_operation();
        self.overlay = Overlay::Files(Box::new(FileBrowser {
            id,
            directory: directory.clone(),
            draft_version: self.composer.version(),
            cursor: self.composer.cursor(),
            ..FileBrowser::default()
        }));
        self.browse_files(directory);
    }

    fn browse_files(&mut self, path: String) {
        let request = self.next_operation();
        let Overlay::Files(browser) = &mut self.overlay else {
            return;
        };
        browser.pending = Some((request, browser.list.filter.clone()));
        browser.error = None;
        let client = self.host.client.clone();
        let workspace_session = self.reference_session();
        self.spawn_msg(async move {
            let result = async {
                let mut entries = Vec::new();
                let mut cursor = None;
                loop {
                    let mut page = client
                        .workspace_list(
                            DirectoryListRequest {
                                path: path.clone(),
                                hidden: false,
                                include_files: true,
                                workspace_session: workspace_session.clone(),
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
            .await;
            Msg::Files(request, result)
        });
    }

    pub(super) fn on_files(&mut self, request: u64, result: Result<DirectoryListResult, String>) {
        let Overlay::Files(browser) = &mut self.overlay else {
            return;
        };
        if browser
            .pending
            .as_ref()
            .is_none_or(|(id, _)| *id != request)
        {
            return;
        }
        let (_, query) = browser.pending.take().unwrap();
        match result {
            Err(error) => browser.error = Some(error),
            Ok(result) if result.is_file => {
                // The user may have corrected the path while its lookup was pending.
                if browser.list.filter == query {
                    self.pick_file(result.path);
                }
            }
            Ok(mut result) => {
                result
                    .entries
                    .sort_by(|a, b| (a.is_file, &a.name).cmp(&(b.is_file, &b.name)));
                if let Some(parent) = result.parent {
                    result.entries.insert(
                        0,
                        DirectoryEntry {
                            name: "..".into(),
                            path: parent,
                            is_file: false,
                        },
                    );
                }
                browser.directory = result.path;
                browser.entries = result.entries;
                if browser.list.filter == query {
                    browser.list.filter.clear();
                }
                browser.refilter();
                browser.list.reset_selection();
            }
        }
    }

    pub(super) fn edit_file_filter(&mut self, text: &str) {
        let Overlay::Files(browser) = &mut self.overlay else {
            return;
        };
        browser.list.paste_single_line(text);
        browser.refilter();
        browser.error = None;
    }

    pub(super) fn on_files_key(&mut self, key: KeyEvent) {
        let ctrl = super::keys::is_ctrl(key);
        let alt = super::keys::is_alt(key);
        let code = super::keys::ascii_key(key.code);
        match code {
            KeyCode::Esc => self.close_overlay(),
            KeyCode::Up => self.overlay_move(-1),
            KeyCode::Down => self.overlay_move(1),
            KeyCode::PageUp => self.overlay_move(-8),
            KeyCode::PageDown => self.overlay_move(8),
            KeyCode::Enter | KeyCode::Tab if key.modifiers.is_empty() => self.accept_file(),
            KeyCode::Char('v') if ctrl || alt => self.paste_clipboard(),
            _ => {
                if let Overlay::Files(browser) = &mut self.overlay
                    && browser.list.handle_filter_key(key).is_consumed()
                {
                    browser.refilter();
                    browser.error = None;
                }
            }
        }
    }

    pub(super) fn accept_file(&mut self) {
        let Overlay::Files(browser) = &self.overlay else {
            return;
        };
        if browser.pending.is_some() {
            return;
        }
        if Path::new(&browser.list.filter).is_absolute() {
            self.browse_files(browser.list.filter.clone());
            return;
        }
        let Some(entry) = browser.rows().nth(browser.list.selected) else {
            return;
        };
        let path = entry.path.clone();
        if entry.is_file {
            self.pick_file(path);
        } else {
            self.browse_files(path);
        }
    }

    fn pick_file(&mut self, path: String) {
        let Overlay::Files(browser) = std::mem::replace(&mut self.overlay, Overlay::None) else {
            return;
        };
        self.close_overlay();
        if self.composer.version() != browser.draft_version
            || self.composer.cursor() != browser.cursor
        {
            return;
        }
        if self.composer.text()[..self.composer.cursor()].ends_with('@') {
            self.composer
                .extend_selection(|composer| composer.move_left());
        }
        self.insert_path_references(&[PathBuf::from(path)]);
    }

    /// Shared by the chooser and explicit clipboard file/image paste. This
    /// neither reads a file nor grants Host access to its location.
    pub(crate) fn insert_path_references(&mut self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let workspace = self.reference_workspace();
        let mut text = paths
            .iter()
            .map(|path| match workspace {
                Some(base) => path_reference(path, base),
                None => quote_reference(path),
            })
            .collect::<Vec<_>>()
            .join(" ");
        let start = self
            .composer
            .selection()
            .map_or(self.composer.cursor(), |range| range.start);
        if self.composer.text()[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| !ch.is_whitespace())
        {
            text.insert(0, ' ');
        }
        text.push(' ');
        self.composer.insert(&text);
    }
}
