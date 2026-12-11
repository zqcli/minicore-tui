//! On-demand conversation history pages. Host owns ancestry and mutations.

mod load;
mod nav;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use minicore_host_core::{SessionTreeData, SessionTreeNode};
use minicore_host_protocol::{SessionForkOrigin, SessionForkPlacement, SessionRef, TurnId};
use ratatui::layout::Rect;

use crate::app::filter_list::FilterList;
use crate::app::tasks;

const PAGE: u16 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeMode {
    Browse,
    Fork,
    Duplicate,
}
impl TreeMode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Browse => "Tree",
            Self::Fork => "Fork from history",
            Self::Duplicate => "Duplicate from history",
        }
    }
    pub fn placement(self) -> Option<SessionForkPlacement> {
        match self {
            Self::Browse => None,
            Self::Fork => Some(SessionForkPlacement::Child),
            Self::Duplicate => Some(SessionForkPlacement::Sibling),
        }
    }
}

/// Which row types are shown in `/tree` (`Tab` cycles in Browse mode).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeFilter {
    All,
    User,
    Replies,
}

impl TreeFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::User, Self::Replies];

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::User => "User",
            Self::Replies => "Replies",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::All => Self::User,
            Self::User => Self::Replies,
            Self::Replies => Self::All,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Root,
    User,
    Assistant,
}

/// One enclosing fork level's vertical continuation column (`│  ` or `   `).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeStem {
    pub bar: bool,
    pub active: bool,
}

/// Connector glyph drawn immediately before a row's role/text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowBranch {
    Root,
    Linear,
    Detached,
    ForkMid,
    ForkLast,
    Continuation,
}

#[derive(Debug)]
pub struct TreeRow {
    pub kind: RowKind,
    pub turn_id: Option<TurnId>,
    pub parent: Option<TurnId>,
    pub text: String,
    /// Single-line whitespace-collapsed preview precomputed when the page loads
    /// so `ui::views::tree::render` performs zero string splitting per frame.
    pub preview: String,
    pub depth: usize,
    pub current: bool,
    pub on_active_path: bool,
    pub detached_parent: bool,
    pub stems: Vec<TreeStem>,
    pub branch: RowBranch,
    /// Ancestor stems and branch connector of the owning Turn, used when an
    /// `Assistant` row is promoted to primary display (`Replies`/`Fork` modes).
    pub turn_stems: Vec<TreeStem>,
    pub turn_branch: RowBranch,
}

#[derive(Clone, Debug)]
pub enum PageFocus {
    Current,
    First,
    Last,
    Row(Option<TurnId>, RowKind),
}

#[derive(Debug)]
pub struct TreeState {
    pub id: u64,
    pub target: SessionRef,
    pub mode: TreeMode,
    pub view_filter: TreeFilter,
    pub source: Option<SessionForkOrigin>,
    pub parent: Option<SessionRef>,
    pub rows: Vec<TreeRow>,
    pub visible: Vec<usize>,
    pub list: FilterList,
    pub start_offset: u64,
    pub next_offset: Option<u64>,
    pub turn_count: usize,
    pub filtering: bool,
    pub loading: bool,
    load_task: Option<tokio::task::AbortHandle>,
    pub pending: bool,
    pub error: Option<String>,
    pub sheet_area: Rect,
    pub area: Rect,
    pub mode_tabs: Vec<(Rect, TreeFilter)>,
    last_click: Option<(usize, Instant)>,
}

impl Drop for TreeState {
    fn drop(&mut self) {
        if let Some(task) = self.load_task.take() {
            task.abort();
        }
    }
}

impl TreeState {
    #[cfg(test)]
    pub(crate) fn for_view_test(target: SessionRef, mode: TreeMode, data: SessionTreeData) -> Self {
        let mut tree = Self {
            id: 1,
            target,
            mode,
            view_filter: if mode == TreeMode::Browse {
                TreeFilter::All
            } else {
                TreeFilter::Replies
            },
            source: None,
            parent: None,
            rows: Vec::new(),
            visible: Vec::new(),
            list: FilterList::new(),
            start_offset: 0,
            next_offset: None,
            turn_count: 0,
            filtering: false,
            loading: false,
            load_task: None,
            pending: false,
            error: None,
            sheet_area: Rect::default(),
            area: Rect::default(),
            mode_tabs: Vec::new(),
            last_click: None,
        };
        tree.install(data, PageFocus::Current);
        tree
    }

    pub fn effective_filter(&self) -> TreeFilter {
        if self.mode == TreeMode::Browse {
            self.view_filter
        } else {
            TreeFilter::Replies
        }
    }

    fn install(&mut self, data: SessionTreeData, focus: PageFocus) {
        self.start_offset = data.start_offset;
        self.next_offset = data.next_offset;
        self.turn_count = data.nodes.len();
        self.rows = tree_rows(data);
        self.filter_changed();
        self.list.selected = match focus {
            PageFocus::First => 0,
            PageFocus::Last => self.visible.len().saturating_sub(1),
            PageFocus::Current => self
                .visible
                .iter()
                .position(|&i| self.rows[i].current)
                .unwrap_or(0),
            PageFocus::Row(id, kind) => self
                .visible
                .iter()
                .position(|&i| self.rows[i].turn_id == id && self.rows[i].kind == kind)
                .unwrap_or(0),
        };
        self.loading = false;
        self.error = None;
    }

    pub fn current(&self) -> Option<&TreeRow> {
        self.visible.get(self.list.selected).map(|&i| &self.rows[i])
    }
}

fn collapse_preview(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(256));
    for word in text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        if out.len() >= 256 {
            break;
        }
    }
    out
}

/// Reconstructs the real parent-child tree for the loaded page via DFS using
/// branch-only indentation (linear turns stay vertically aligned; only forks
/// with 2+ children add a branch level). Nodes whose parent lives on an earlier
/// unloaded page are honestly marked as detached sub-roots (`RowBranch::Detached`).
fn tree_rows(data: SessionTreeData) -> Vec<TreeRow> {
    let n = data.nodes.len();
    let mut rows = Vec::with_capacity(n * 2 + 1);
    let index_by_id: HashMap<TurnId, usize> = data
        .nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.turn_id.clone(), i))
        .collect();

    // Trace active path upward from `data.selected` through parents on this page.
    let mut active_indices = HashSet::new();
    let mut cursor = data.selected.clone();
    while let Some(turn_id) = cursor {
        let Some(&idx) = index_by_id.get(&turn_id) else {
            break;
        };
        if !active_indices.insert(idx) {
            break;
        }
        cursor = data.nodes[idx].parent.clone();
    }

    let mut children_of: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut top_attached = Vec::new();
    let mut top_detached = Vec::new();
    for (i, node) in data.nodes.iter().enumerate() {
        match &node.parent {
            None => top_attached.push(i),
            Some(parent_id) => {
                if let Some(&p_idx) = index_by_id.get(parent_id) {
                    children_of[p_idx].push(i);
                } else {
                    top_detached.push(i);
                }
            }
        }
    }

    let root_active =
        data.selected.is_none() || top_attached.iter().any(|&i| active_indices.contains(&i));

    if data.start_offset == 0 {
        rows.push(TreeRow {
            kind: RowKind::Root,
            turn_id: None,
            parent: None,
            text: "Start of conversation".into(),
            preview: "Start of conversation".into(),
            depth: 0,
            current: data.selected.is_none(),
            on_active_path: root_active,
            detached_parent: false,
            stems: Vec::new(),
            branch: RowBranch::Root,
            turn_stems: Vec::new(),
            turn_branch: RowBranch::Root,
        });
    }

    struct Ctx<'a> {
        nodes: &'a [SessionTreeNode],
        selected: Option<&'a TurnId>,
        children_of: &'a [Vec<usize>],
        active_indices: &'a HashSet<usize>,
        rows: &'a mut Vec<TreeRow>,
    }

    #[derive(Clone, Copy)]
    enum EmitKind {
        RootLinear,
        Detached,
        InBranchLinear,
        Fork { is_last: bool, later_active: bool },
    }

    fn emit_subtree(ctx: &mut Ctx<'_>, idx: usize, ancestors: &mut Vec<TreeStem>, kind: EmitKind) {
        let node = &ctx.nodes[idx];
        let on_active = ctx.active_indices.contains(&idx);
        let is_current = ctx.selected == Some(&node.turn_id);
        let detached_parent = matches!(kind, EmitKind::Detached);

        let turn_stems = ancestors.clone();
        let turn_branch = match kind {
            EmitKind::RootLinear => RowBranch::Linear,
            EmitKind::Detached => RowBranch::Detached,
            EmitKind::InBranchLinear => RowBranch::Continuation,
            EmitKind::Fork { is_last: false, .. } => RowBranch::ForkMid,
            EmitKind::Fork { is_last: true, .. } => RowBranch::ForkLast,
        };

        let pushed_stem = match kind {
            EmitKind::Fork {
                is_last,
                later_active,
            } => {
                ancestors.push(TreeStem {
                    bar: !is_last,
                    active: later_active,
                });
                true
            }
            _ => false,
        };

        let paired_branch = match kind {
            EmitKind::RootLinear | EmitKind::Detached => RowBranch::Linear,
            EmitKind::InBranchLinear | EmitKind::Fork { .. } => RowBranch::Continuation,
        };
        let depth = ancestors.len();

        let has_prompt = node.prompt.is_some();
        if let Some(prompt) = &node.prompt {
            let text = crate::wrap::sanitize(prompt).into_owned();
            let preview = collapse_preview(&text);
            ctx.rows.push(TreeRow {
                kind: RowKind::User,
                turn_id: Some(node.turn_id.clone()),
                parent: node.parent.clone(),
                text,
                preview,
                depth,
                current: false,
                on_active_path: on_active,
                detached_parent,
                stems: turn_stems.clone(),
                branch: turn_branch,
                turn_stems: turn_stems.clone(),
                turn_branch,
            });
        }

        let reply_stems = if has_prompt {
            ancestors.clone()
        } else {
            turn_stems.clone()
        };
        let reply_branch = if has_prompt {
            paired_branch
        } else {
            turn_branch
        };

        let reply_text = node
            .reply
            .as_deref()
            .map(|reply| crate::wrap::sanitize(reply).into_owned())
            .unwrap_or_else(|| "Completed Turn".into());
        let reply_preview = collapse_preview(&reply_text);
        ctx.rows.push(TreeRow {
            kind: RowKind::Assistant,
            current: is_current,
            on_active_path: on_active,
            detached_parent,
            turn_id: Some(node.turn_id.clone()),
            parent: node.parent.clone(),
            text: reply_text,
            preview: reply_preview,
            depth,
            stems: reply_stems,
            branch: reply_branch,
            turn_stems,
            turn_branch,
        });

        let children = &ctx.children_of[idx];
        if children.len() == 1 {
            let child_kind = if ancestors.is_empty() {
                EmitKind::RootLinear
            } else {
                EmitKind::InBranchLinear
            };
            emit_subtree(ctx, children[0], ancestors, child_kind);
        } else if children.len() > 1 {
            for (pos, &child_idx) in children.iter().enumerate() {
                let is_last = pos + 1 == children.len();
                let later_active = children[pos + 1..]
                    .iter()
                    .any(|&sib| ctx.active_indices.contains(&sib));
                emit_subtree(
                    ctx,
                    child_idx,
                    ancestors,
                    EmitKind::Fork {
                        is_last,
                        later_active,
                    },
                );
            }
        }

        if pushed_stem {
            ancestors.pop();
        }
    }

    let mut ctx = Ctx {
        nodes: &data.nodes,
        selected: data.selected.as_ref(),
        children_of: &children_of,
        active_indices: &active_indices,
        rows: &mut rows,
    };
    let mut ancestors = Vec::new();

    // Emit true children of Root: fork if Root itself has 2+ branches.
    if top_attached.len() == 1 {
        emit_subtree(
            &mut ctx,
            top_attached[0],
            &mut ancestors,
            EmitKind::RootLinear,
        );
    } else if top_attached.len() > 1 {
        for (pos, &idx) in top_attached.iter().enumerate() {
            let is_last = pos + 1 == top_attached.len();
            let later_active = top_attached[pos + 1..]
                .iter()
                .any(|&sib| ctx.active_indices.contains(&sib));
            emit_subtree(
                &mut ctx,
                idx,
                &mut ancestors,
                EmitKind::Fork {
                    is_last,
                    later_active,
                },
            );
        }
    }

    // Emit detached sub-roots (whose parent resides on an earlier unloaded page).
    for &idx in &top_detached {
        emit_subtree(&mut ctx, idx, &mut ancestors, EmitKind::Detached);
    }

    rows
}

/// A confirmed mutation is not repeated if its subsequent opening read fails.
pub struct TreeOpened {
    pub target: SessionRef,
    pub draft: Option<String>,
    pub opened: Result<Box<tasks::Opened>, String>,
}
