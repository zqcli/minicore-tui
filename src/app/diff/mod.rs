//! The diff view: its state and the reads that fill it.

mod load;
mod nav;
#[cfg(test)]
mod tests;

pub use load::{DiffFiles, read_changes, read_diffs};

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;

use minicore_host_core::workspace::{
    ChangeKind, ChangeRef, ChangeScope, DiffLine, DiffLineKind as LineKind, DiffResult,
};

use crate::app::filter_list::FilterList;
use crate::app::tasks::Tasks;
use crate::wrap::sanitize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffMode {
    #[default]
    Workspace,
    Session,
}

impl DiffMode {
    pub const ALL: [Self; 2] = [Self::Workspace, Self::Session];

    pub fn title(self) -> &'static str {
        match self {
            Self::Workspace => "Git diff",
            Self::Session => "Session diff",
        }
    }

    pub fn tab_label(self) -> &'static str {
        match self {
            Self::Workspace => "Git",
            Self::Session => "Session",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Workspace => Self::Session,
            Self::Session => Self::Workspace,
        }
    }

    fn slot(self) -> usize {
        match self {
            Self::Workspace => 0,
            Self::Session => 1,
        }
    }

    fn scope(self) -> ChangeScope {
        match self {
            Self::Workspace => ChangeScope::Workspace,
            Self::Session => ChangeScope::Session,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Workspace => "working-tree changes",
            Self::Session => "recorded Session changes",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiffLocation {
    #[default]
    All,
    Inside,
    Outside,
}

impl DiffLocation {
    pub const ALL: [Self; 3] = [Self::All, Self::Inside, Self::Outside];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Inside => "Inside",
            Self::Outside => "Outside",
        }
    }
}

/// A file index is valid only for the list installed in this generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiffQuery {
    pub view_id: u64,
    pub file: usize,
}

/// One row of a file's diff, before it is styled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiffRow {
    Blank,
    /// Dim text: the separator between records, or why there is no diff.
    Note(String),
    /// `@@ -a,b +c,d @@`
    Hunk(String),
    /// A diff line: the dim `old new` line-number gutter, then the text.
    Line {
        kind: LineKind,
        gutter: String,
        text: String,
    },
}

impl DiffRow {
    /// The row as `c` copies it: without the line-number gutter.
    pub fn body(&self) -> String {
        match self {
            Self::Blank => String::new(),
            Self::Note(text) | Self::Hunk(text) => text.clone(),
            Self::Line { kind, text, .. } => format!("{}{text}", sign(*kind)),
        }
    }
}

/// Added and removed lines of one path's records.
pub fn measure(pages: &[DiffResult]) -> (usize, usize) {
    pages
        .iter()
        .flat_map(|page| &page.hunks)
        .flat_map(|hunk| &hunk.lines)
        .filter(|line| line.line_byte_offset == 0)
        .fold((0, 0), |(added, removed), line| match line.kind {
            LineKind::Added => (added + 1, removed),
            LineKind::Removed => (added, removed + 1),
            LineKind::Context => (added, removed),
        })
}

pub fn sign(kind: LineKind) -> &'static str {
    match kind {
        LineKind::Added => "+",
        LineKind::Removed => "-",
        LineKind::Context => " ",
    }
}

/// The text of the diff view: the file's path, then its rows.
pub fn text(diff: &DiffState) -> String {
    let mut out = String::new();
    if let Some(file) = diff.current() {
        out.push_str(&file.path);
        out.push('\n');
    }
    for row in &diff.rows {
        out.push_str(&row.body());
        out.push('\n');
    }
    out
}

/// Rows for every change record of one file, told apart by a separator naming the tool.
pub fn rows(pages: &[DiffResult], tools: &[Option<String>]) -> Vec<DiffRow> {
    if pages.len() <= 1 {
        return match pages.first() {
            Some(page) => hunk_rows(page),
            None => vec![DiffRow::Note("No differences.".into())],
        };
    }
    let mut rows = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        let position = format!("change {} of {}", index + 1, pages.len());
        let label = match tools.get(index).and_then(Option::as_deref) {
            Some(tool) => format!("── {tool} · {position} ──"),
            None => format!("── {position} ──"),
        };
        if index > 0 {
            rows.push(DiffRow::Blank);
        }
        rows.push(DiffRow::Note(label));
        rows.extend(hunk_rows(page));
    }
    rows
}

/// Turns one `changes.diff` page into rows.
pub(crate) fn hunk_rows(page: &DiffResult) -> Vec<DiffRow> {
    if page.binary {
        return vec![DiffRow::Note("Binary file: the diff is not shown.".into())];
    }
    if page.hunks.is_empty() {
        return vec![DiffRow::Note("No differences.".into())];
    }
    let digits = page
        .hunks
        .iter()
        .flat_map(|hunk| {
            [
                hunk.old_start + hunk.old_count,
                hunk.new_start + hunk.new_count,
            ]
        })
        .max()
        .unwrap_or(0)
        .to_string()
        .len();
    let mut rows = Vec::new();
    for hunk in &page.hunks {
        rows.push(DiffRow::Hunk(format!(
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_count, hunk.new_start, hunk.new_count
        )));
        // A long line arrives as several fragments; only the last one is
        // `line_complete`. They are joined back into one row.
        let mut pending: Option<(&DiffLine, String)> = None;
        for line in &hunk.lines {
            let (first, text) = match pending.take() {
                Some((first, mut text)) => {
                    text.push_str(&line.text);
                    (first, text)
                }
                None => (line, line.text.clone()),
            };
            if line.line_complete {
                rows.push(diff_row(first, &text, digits));
            } else {
                pending = Some((first, text));
            }
        }
        if let Some((first, text)) = pending {
            rows.push(diff_row(first, &text, digits));
        }
    }
    if !page.complete {
        rows.push(DiffRow::Note("… the diff continues".into()));
    }
    rows
}

fn diff_row(line: &DiffLine, text: &str, digits: usize) -> DiffRow {
    let number = |index: Option<usize>| index.map_or(String::new(), |index| index.to_string());
    // Diff text carries the original line terminator; the row already ends.
    DiffRow::Line {
        kind: line.kind,
        gutter: format!(
            "{:>digits$} {:>digits$} ",
            number(line.old_index),
            number(line.new_index)
        ),
        text: sanitize(text.trim_end_matches(['\n', '\r'])).into_owned(),
    }
}

/// One selectable file in a diff.
#[derive(Debug, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub kind: ChangeKind,
    /// Added and removed lines, once the path's hunks have been read; unknown
    /// until then, because an unmeasured row must not claim `0`.
    pub lines: Option<(usize, usize)>,
    /// The read failed, so the row is not left looking unmeasured.
    pub failed: bool,
    /// Host-issued change references for this path.
    pub change_refs: Vec<ChangeRef>,
}

const MAX_CACHED_DIFF_FILES: usize = 32;
const MAX_CACHED_DIFF_ROWS: usize = 2_000;

/// Bounded in-memory cache entry for one file's rendered diff rows and status
/// within the currently open `/diff` view. Never persisted to disk.
#[derive(Clone, Debug)]
struct CachedFileDiff {
    rows: Vec<DiffRow>,
    status: String,
}

/// One tab's content and navigation state, kept while `/diff` remains open.
/// Both the active and inactive tab use the same representation.
#[derive(Debug, Default)]
pub struct DiffTab {
    pub workspace: Option<PathBuf>,
    pub workspace_warning: Option<String>,
    pub location: DiffLocation,
    pub files: Vec<DiffFile>,
    /// Filtered indices, rebuilt only when the list or filter changes.
    visible: Vec<usize>,
    pub list: FilterList,
    pub focus: crate::ui::views::split::PaneFocus,
    pub detail_open: bool,
    pub scroll: usize,
    rows: Vec<DiffRow>,
    pub status: String,
    loaded: bool,
    row_cache: HashMap<usize, CachedFileDiff>,
    /// Unique indices into `files`, with a newly selected file at the front.
    pending: VecDeque<usize>,
}

/// Diff content plus the active view's hit areas and read generation.
#[derive(Debug, Default)]
pub struct DiffState {
    pub mode: DiffMode,
    pub mode_tabs: Vec<(ratatui::layout::Rect, DiffMode)>,
    pub tabs: Vec<(ratatui::layout::Rect, DiffLocation)>,
    pub visible_rows: usize,
    pub hit: crate::ui::views::split::SplitHitAreas,
    pub layout: crate::ui::views::diff::DiffLayout,
    active: DiffTab,
    cached_tabs: [Option<DiffTab>; 2],
    /// Page reads end when this generation or the whole view is dropped.
    reads: Tasks,
    /// At most two reads. Only a new selection can use the second slot.
    in_flight: Vec<DiffQuery>,
    /// Refreshed and switched views reject every older completion.
    view_id: u64,
}

impl std::ops::Deref for DiffState {
    type Target = DiffTab;

    fn deref(&self) -> &DiffTab {
        &self.active
    }
}

impl std::ops::DerefMut for DiffState {
    fn deref_mut(&mut self) -> &mut DiffTab {
        &mut self.active
    }
}
