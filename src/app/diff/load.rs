//! Async Host diff reads, pagination, change grouping, and prefetch queue.

use std::collections::HashMap;
use std::path::PathBuf;

use minicore_host::SessionClient;
use minicore_host_core::workspace::{
    ChangeKind, ChangeRecord, ChangeRef, ChangesListRequest, DiffComparison, DiffRequest,
    DiffResult, EditOutcome,
};
use minicore_host_protocol::{CallError, CallOptions, SessionIdentity};

use super::{
    DiffFile, DiffLocation, DiffMode, DiffQuery, DiffState, MAX_CACHED_DIFF_FILES,
    MAX_CACHED_DIFF_ROWS, measure, rows,
};
use crate::app::{App, Overlay, Session, SessionOp, Tx};

impl DiffState {
    pub(super) fn request_files(&self, tx: Tx, session: &Session) {
        let client = session.client.clone();
        let source = session.identity();
        let workspace = session
            .info
            .config
            .workspace
            .as_ref()
            .map(|root| root.path.clone());
        let view_id = self.view_id;
        let mode = self.mode;
        self.reads.spawn_session(tx, session.epoch, async move {
            SessionOp::ChangeFiles(
                view_id,
                read_changes(&client, &source, mode, workspace).await,
            )
        });
    }
}

impl App {
    /// Fills the file column, then reads every path once for its counts.
    pub(in crate::app) fn on_change_files(
        &mut self,
        view_id: u64,
        result: Result<DiffFiles, CallError>,
    ) {
        let Overlay::Diff(diff) = &mut self.overlay else {
            return;
        };
        if diff.view_id != view_id {
            return;
        }
        let list = match result {
            Ok(list) => list,
            Err(error) => {
                diff.status = crate::fault::call_error(&error);
                return;
            }
        };
        // Workspace change references describe Git status, not content versions;
        // refresh the counts and hunks even when those references are unchanged.
        diff.workspace = list.workspace;
        diff.workspace_warning = list.workspace_warning;
        if !diff.has_location_tabs() {
            diff.location = DiffLocation::All;
        }
        diff.set_files(group_files(list.records, diff.mode));
        if diff.files.is_empty() {
            diff.status = format!("No {}", diff.mode.description());
            return;
        }
        diff.pending = (0..diff.files.len()).collect();
        // Paint the current selection first, then measure the remaining files.
        self.load_selected_diff();
        self.measure_next_diff_row();
    }

    /// Prefetch one path at a time, leaving the second slot for a new selection.
    /// If both slots are occupied, that selection stays at the queue's front.
    pub(super) fn measure_next_diff_row(&mut self) {
        let (Overlay::Diff(diff), Some(session)) = (&mut self.overlay, self.resident.current())
        else {
            return;
        };
        if diff.in_flight.len() >= 2
            || (!diff.in_flight.is_empty() && diff.pending.front().copied() != diff.current_index())
        {
            return;
        }
        let Some(file) = diff.pending.pop_front() else {
            return;
        };
        let query = DiffQuery {
            view_id: diff.view_id,
            file,
        };
        diff.in_flight.push(query);
        let refs = diff.files[file].change_refs.clone();
        let client = session.client.clone();
        let source = session.identity();
        diff.reads
            .spawn_session(self.host.tx.clone(), session.epoch, async move {
                SessionOp::DiffFile(query, read_diffs(&client, &source, refs).await)
            });
    }

    /// Reads the selected file's records; serves directly from the in-memory
    /// per-tab cache when already loaded, otherwise fetches and measures it.
    pub(in crate::app) fn load_selected_diff(&mut self) {
        let Overlay::Diff(diff) = &mut self.overlay else {
            return;
        };
        // The old list may remain visible during refresh, but its indices
        // must not be used for reads in the new generation.
        let Some(file) = diff
            .current_index()
            .filter(|&index| diff.loaded && !diff.files[index].change_refs.is_empty())
        else {
            return;
        };
        if let Some(cached) = diff.row_cache.get(&file).cloned() {
            diff.set_rows(cached.rows);
            diff.status = cached.status;
            return;
        }
        let query = DiffQuery {
            view_id: diff.view_id,
            file,
        };
        if diff.in_flight.contains(&query) {
            return;
        }
        diff.pending.retain(|&index| index != file);
        diff.pending.push_front(file);
        self.measure_next_diff_row();
    }

    pub(in crate::app) fn on_diff_file(
        &mut self,
        query: DiffQuery,
        result: Result<Vec<DiffResult>, CallError>,
    ) {
        let Overlay::Diff(diff) = &mut self.overlay else {
            return;
        };
        let Some(index) = diff.in_flight.iter().position(|pending| pending == &query) else {
            return;
        };
        diff.in_flight.swap_remove(index);
        let shown = diff.current_index() == Some(query.file);
        let file = &mut diff.active.files[query.file];
        match result {
            Ok(pages) => {
                let (added, removed) = measure(&pages);
                file.lines = Some((added, removed));
                file.failed = false;
                let approx_lines: usize = pages
                    .iter()
                    .flat_map(|page| &page.hunks)
                    .map(|hunk| hunk.lines.len())
                    .sum();
                let should_cache = approx_lines <= MAX_CACHED_DIFF_ROWS
                    && (shown
                        || diff.row_cache.len() < MAX_CACHED_DIFF_FILES
                        || diff.row_cache.contains_key(&query.file));
                if shown || should_cache {
                    let tools: Vec<Option<String>> = pages
                        .iter()
                        .map(|page| {
                            let ChangeRef::Tool { tool_call, .. } = &page.change_ref else {
                                return None;
                            };
                            Some(
                                self.resident
                                    .current()?
                                    .transcript
                                    .find_tool(tool_call)?
                                    .name
                                    .clone(),
                            )
                        })
                        .collect();
                    let built_rows = rows(&pages, &tools);
                    // Records with equal before and after content have no hunks.
                    let unchanged = pages
                        .iter()
                        .all(|page| page.hunks.is_empty() && !page.binary);
                    let file_status = if unchanged {
                        "No line changes (content unchanged).".into()
                    } else if pages
                        .iter()
                        .any(|page| page.stale || page.versions_refreshed)
                    {
                        "Workspace changed after the file list; this diff shows the latest available versions.".into()
                    } else {
                        String::new()
                    };
                    if shown {
                        if should_cache {
                            diff.cache_file_diff(
                                query.file,
                                built_rows.clone(),
                                file_status.clone(),
                                true,
                            );
                        }
                        diff.set_rows(built_rows);
                        diff.scroll = 0;
                        diff.status = file_status;
                    } else if should_cache {
                        diff.cache_file_diff(query.file, built_rows, file_status, false);
                    }
                }
            }
            Err(error) => {
                file.failed = true;
                if shown {
                    diff.set_rows(Vec::new());
                    diff.status = crate::fault::call_error(&error);
                }
            }
        }
        self.measure_next_diff_row();
    }
}

/// Group actual tool writes by their resolved path without combining snapshots.
pub(super) fn group_files(records: Vec<ChangeRecord>, mode: DiffMode) -> Vec<DiffFile> {
    let mut files: Vec<DiffFile> = Vec::new();
    let mut paths = HashMap::new();
    for record in records {
        if mode == DiffMode::Session
            && (record.edit_outcome != Some(EditOutcome::Applied)
                || record.kind == ChangeKind::Unchanged)
        {
            continue;
        }
        if let Some(&index) = paths.get(&record.path) {
            let file: &mut DiffFile = &mut files[index];
            file.change_refs.push(record.change_ref);
        } else {
            paths.insert(record.path.clone(), files.len());
            files.push(DiffFile {
                path: record.path,
                kind: record.kind,
                lines: None,
                failed: false,
                change_refs: vec![record.change_ref],
            });
        }
    }
    files
}

pub struct DiffFiles {
    pub records: Vec<ChangeRecord>,
    pub workspace: Option<PathBuf>,
    pub workspace_warning: Option<String>,
}

pub async fn read_changes(
    client: &SessionClient,
    source: &SessionIdentity,
    mode: DiffMode,
    workspace: Option<String>,
) -> Result<DiffFiles, CallError> {
    // Resolve once outside rendering; journal paths refer to actual files, not
    // the spelling of a symlink used to enter the workspace.
    let (workspace, workspace_warning) = if mode == DiffMode::Session {
        match workspace {
            Some(path) => match tokio::task::spawn_blocking(move || std::fs::canonicalize(path))
                .await
                .expect("workspace path resolution task")
            {
                Ok(path) => (Some(path), None),
                Err(error) => (
                    None,
                    Some(format!(
                        "Workspace unavailable; location filters disabled: {error}"
                    )),
                ),
            },
            None => (None, None),
        }
    } else {
        (None, None)
    };
    let mut records = Vec::new();
    let mut cursor = None;
    loop {
        let page = client
            .changes_list(
                ChangesListRequest {
                    scope: mode.scope(),
                    cursor: cursor.clone(),
                    limit: 200,
                },
                CallOptions::default(),
            )
            .await?;
        if &page.source != source {
            return Err(CallError::Protocol {
                message: "workspace changes belong to another Session or Host incarnation".into(),
            });
        }
        let page = page.data;
        if page.next_cursor.is_some() && page.next_cursor == cursor {
            return Err(CallError::Protocol {
                message: "workspace changes cursor did not advance".into(),
            });
        }
        records.extend(page.records);
        cursor = page.next_cursor;
        if cursor.is_none() {
            return Ok(DiffFiles {
                records,
                workspace,
                workspace_warning,
            });
        }
    }
}

pub async fn read_diffs(
    client: &SessionClient,
    source: &SessionIdentity,
    references: Vec<ChangeRef>,
) -> Result<Vec<DiffResult>, CallError> {
    let mut diffs = Vec::new();
    for change_ref in references {
        let comparison = match change_ref {
            ChangeRef::Tool { .. } => DiffComparison::ToolBeforeAfter,
            ChangeRef::Workspace { .. } => DiffComparison::HeadToWorktree,
        };
        let mut cursor = None;
        let mut complete: Option<DiffResult> = None;
        loop {
            let page = client
                .changes_diff(
                    DiffRequest {
                        change_ref: change_ref.clone(),
                        comparison,
                        context_lines: 3,
                        max_bytes: 64 * 1024,
                        cursor: cursor.clone(),
                    },
                    CallOptions::default(),
                )
                .await?;
            if &page.source != source
                || page.data.change_ref != change_ref
                || page.data.comparison != comparison
            {
                return Err(CallError::Protocol {
                    message: "workspace diff belongs to another source or comparison".into(),
                });
            }
            let page = page.data;
            if page.next_cursor.is_some() && page.next_cursor == cursor {
                return Err(CallError::Protocol {
                    message: "workspace diff cursor did not advance".into(),
                });
            }
            cursor = page.next_cursor.clone();
            match &mut complete {
                None => complete = Some(page),
                Some(held) => merge_diff_page(held, page),
            }
            if cursor.is_none() {
                break;
            }
        }
        diffs.push(complete.expect("one diff page was read"));
    }
    Ok(diffs)
}

pub(super) fn merge_diff_page(held: &mut DiffResult, page: DiffResult) {
    for hunk in page.hunks {
        if let Some(previous) = held.hunks.last_mut()
            && (
                previous.old_start,
                previous.old_count,
                previous.new_start,
                previous.new_count,
            ) == (
                hunk.old_start,
                hunk.old_count,
                hunk.new_start,
                hunk.new_count,
            )
        {
            previous.lines.extend(hunk.lines);
        } else {
            held.hunks.push(hunk);
        }
    }
    held.complete = page.complete;
    held.truncated = page.truncated;
    held.next_cursor = page.next_cursor;
    held.stale |= page.stale;
    held.versions_refreshed |= page.versions_refreshed;
}
