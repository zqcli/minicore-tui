//! Diff tab state, filtering, location scoping, selection, and row caching.

use std::path::Path;

use super::{
    CachedFileDiff, DiffFile, DiffLocation, DiffMode, DiffQuery, DiffRow, DiffState, DiffTab,
    MAX_CACHED_DIFF_FILES, MAX_CACHED_DIFF_ROWS,
};
use crate::app::{App, Overlay, picker, tasks::Tasks};

impl DiffState {
    pub fn set_files(&mut self, files: Vec<DiffFile>) {
        let selected_path = self.current().map(|file| file.path.clone());
        self.files = files;
        self.loaded = true;
        self.row_cache.clear();
        self.refresh_visible();
        let selected = selected_path
            .and_then(|path| {
                self.visible
                    .iter()
                    .position(|&index| self.files[index].path == path)
            })
            .unwrap_or(self.list.selected.min(self.visible.len().saturating_sub(1)));
        self.select(selected);
    }

    /// Recomputes cached [`Self::matching_indices`] after `files`, `filter`,
    /// `location`, or `workspace` changes.
    pub fn refresh_visible(&mut self) {
        let DiffTab {
            list,
            visible,
            files,
            location,
            workspace,
            ..
        } = &mut self.active;
        let query = list.filter.trim();
        visible.clear();
        for (idx, file) in files.iter().enumerate() {
            let location_matches = match *location {
                DiffLocation::All => true,
                location => {
                    workspace
                        .as_ref()
                        .is_some_and(|root| Path::new(&file.path).starts_with(root))
                        == (location == DiffLocation::Inside)
                }
            };
            if location_matches && (query.is_empty() || picker::fuzzy_match(&file.path, query)) {
                visible.push(idx);
            }
        }
    }

    /// Cached indices into `self.files` that match the current `filter` and `location`.
    pub fn matching_indices(&self) -> &[usize] {
        &self.visible
    }

    /// Selects a filtered row and drops the previous row's diff at once: the
    /// pane never shows one file's diff under another file's name.
    pub fn select(&mut self, index: usize) {
        let len = self.visible.len();
        self.list.selected = index.min(len.saturating_sub(1));
        self.scroll = 0;
        self.set_rows(Vec::new());
        if self.loaded {
            self.status.clear();
        }
    }

    pub fn rows(&self) -> &[DiffRow] {
        &self.rows
    }

    pub fn set_rows(&mut self, rows: Vec<DiffRow>) {
        self.rows = rows;
        self.layout.clear();
    }

    pub fn prepare_layout(&mut self, width: usize, styles: crate::ui::theme::Styles) {
        self.layout.prepare(&self.active.rows, width, styles);
    }

    pub fn has_location_tabs(&self) -> bool {
        self.mode == DiffMode::Session && self.workspace.is_some()
    }

    pub fn set_location(&mut self, location: DiffLocation) -> bool {
        if !self.has_location_tabs() || self.location == location {
            return false;
        }
        let file = self.current_index();
        self.location = location;
        self.refresh_visible();
        let selected = file.and_then(|file| self.visible.iter().position(|&i| i == file));
        if let Some(selected) = selected {
            self.list.selected = selected;
            false
        } else {
            self.select(0);
            true
        }
    }

    pub fn current(&self) -> Option<&DiffFile> {
        self.current_index().map(|index| &self.files[index])
    }

    pub(super) fn current_index(&self) -> Option<usize> {
        let idx = self.list.selected_clamped(self.visible.len())?;
        self.visible.get(idx).copied()
    }

    fn retire_reads(&mut self, view_id: u64) -> Vec<DiffQuery> {
        self.reads = Tasks::default();
        self.view_id = view_id;
        std::mem::take(&mut self.in_flight)
    }

    pub(super) fn refresh(&mut self, view_id: u64) {
        drop(self.retire_reads(view_id));
        self.loaded = false;
        self.row_cache.clear();
        self.pending.clear();
        self.set_rows(Vec::new());
        self.status = format!("Refreshing {}…", self.mode.description());
    }

    /// Move the tab without copying it. Outstanding reads stop and are queued
    /// for when the user returns; already enqueued completions stay stale.
    pub(super) fn switch_tab(&mut self, mode: DiffMode, view_id: u64) -> bool {
        for query in self.retire_reads(view_id).into_iter().rev() {
            self.pending.push_front(query.file);
        }
        let next = self.cached_tabs[mode.slot()].take().unwrap_or_default();
        let previous = std::mem::replace(&mut self.active, next);
        self.cached_tabs[self.mode.slot()] = previous.loaded.then_some(previous);
        self.mode = mode;
        self.layout.clear();
        self.loaded
    }

    pub(super) fn cache_file_diff(
        &mut self,
        file: usize,
        rows: Vec<DiffRow>,
        status: String,
        evict: bool,
    ) {
        if rows.len() > MAX_CACHED_DIFF_ROWS {
            return;
        }
        if !self.row_cache.contains_key(&file) && self.row_cache.len() >= MAX_CACHED_DIFF_FILES {
            if !evict {
                return;
            }
            // This is the selected file, not yet in the full cache.
            let victim = *self.row_cache.keys().next().expect("full diff cache");
            self.row_cache.remove(&victim);
        }
        self.row_cache.insert(file, CachedFileDiff { rows, status });
    }

    #[cfg(test)]
    pub(crate) fn read_queries(&self) -> &[DiffQuery] {
        &self.in_flight
    }

    #[cfg(test)]
    pub(crate) fn is_tab_cached(&self, mode: DiffMode) -> bool {
        self.cached_tabs[mode.slot()].is_some()
    }

    #[cfg(test)]
    pub(crate) fn cached_file_count(&self) -> usize {
        self.row_cache.len()
    }
}

impl App {
    pub(in crate::app) fn open_diff(&mut self, mode: DiffMode) -> DiffState {
        let mut diff = DiffState {
            view_id: self.next_operation(),
            mode,
            ..Default::default()
        };
        if let Some(session) = self.resident.current() {
            diff.status = format!("Loading {}…", mode.description());
            diff.request_files(self.host.tx.clone(), session);
        } else {
            diff.status = "No Session selected.".into();
        }
        diff
    }

    /// Re-reads the selected source while `/diff` stays open.
    pub(in crate::app) fn refresh_diff(&mut self) {
        let view_id = self.next_operation();
        let (Overlay::Diff(diff), Some(session)) = (&mut self.overlay, self.resident.current())
        else {
            return;
        };
        diff.refresh(view_id);
        diff.request_files(self.host.tx.clone(), session);
    }

    pub(in crate::app) fn select_diff_mode(&mut self, mode: DiffMode) {
        if !matches!(&self.overlay, Overlay::Diff(diff) if diff.mode != mode) {
            return;
        }
        let view_id = self.next_operation();
        let (Overlay::Diff(diff), Some(session)) = (&mut self.overlay, self.resident.current())
        else {
            return;
        };
        if !diff.switch_tab(mode, view_id) {
            diff.status = format!("Loading {}…", mode.description());
            diff.request_files(self.host.tx.clone(), session);
            return;
        }
        if diff.rows.is_empty() && diff.current().is_some() {
            self.load_selected_diff();
        }
        self.measure_next_diff_row();
    }

    pub(in crate::app) fn select_diff_location(&mut self, location: DiffLocation) {
        if let Overlay::Diff(diff) = &mut self.overlay
            && diff.set_location(location)
        {
            self.load_selected_diff();
        }
    }
}
