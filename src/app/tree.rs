//! On-demand conversation history pages. Host owns ancestry and mutations.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use super::{App, LaunchSettings, Msg, NoticeLevel, Overlay, SessionOp, tasks};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_core::{SessionTreeData, SessionTreeNode};
use minicore_host_protocol::{
    SessionForkOrigin, SessionForkPlacement, SessionForkRequest, SessionRef, SessionTreeRequest,
    SessionTreeSelectRequest, TurnId,
};
use ratatui::layout::Rect;

const PAGE: u16 = 50;
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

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
    pub selected: usize,
    pub start_offset: u64,
    pub next_offset: Option<u64>,
    pub turn_count: usize,
    pub filter: String,
    pub filtering: bool,
    pub loading: bool,
    load_task: Option<tokio::task::AbortHandle>,
    pub pending: bool,
    pub error: Option<String>,
    pub sheet_area: Rect,
    pub area: Rect,
    pub mode_tabs: Vec<(Rect, TreeFilter)>,
    pub first: usize,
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
            selected: 0,
            start_offset: 0,
            next_offset: None,
            turn_count: 0,
            filter: String::new(),
            filtering: false,
            loading: false,
            load_task: None,
            pending: false,
            error: None,
            sheet_area: Rect::default(),
            area: Rect::default(),
            mode_tabs: Vec::new(),
            first: 0,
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

    pub fn set_view_filter(&mut self, filter: TreeFilter) {
        if self.mode != TreeMode::Browse || self.view_filter == filter {
            return;
        }
        let previous = self.current().map(|row| (row.turn_id.clone(), row.kind));
        self.view_filter = filter;
        self.filter_changed();
        if let Some((turn_id, kind)) = previous
            && let Some(pos) = self
                .visible
                .iter()
                .position(|&i| self.rows[i].turn_id == turn_id && self.rows[i].kind == kind)
                .or_else(|| {
                    self.visible
                        .iter()
                        .position(|&i| self.rows[i].turn_id == turn_id)
                })
        {
            self.selected = pos;
        }
    }

    fn install(&mut self, data: SessionTreeData, focus: PageFocus) {
        self.start_offset = data.start_offset;
        self.next_offset = data.next_offset;
        self.turn_count = data.nodes.len();
        self.rows = tree_rows(data);
        self.filter_changed();
        self.selected = match focus {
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
        self.visible.get(self.selected).map(|&i| &self.rows[i])
    }
    pub fn move_by(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.visible.len().saturating_sub(1));
    }
    pub fn filter_changed(&mut self) {
        let view_filter = self.effective_filter();
        let query = self.filter.trim();
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                let kind_ok = match view_filter {
                    TreeFilter::All => true,
                    TreeFilter::User => row.kind != RowKind::Assistant,
                    TreeFilter::Replies => row.kind != RowKind::User,
                };
                (kind_ok && super::picker::fuzzy_match(&row.text, query)).then_some(i)
            })
            .collect();
        self.selected = 0;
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

impl App {
    fn prepare_tree(&mut self, mode: TreeMode) -> bool {
        let id = self.next_operation();
        let Some(session) = self.resident.current() else {
            self.notice(NoticeLevel::Info, "No session is open");
            return false;
        };
        self.overlay = Overlay::Tree(Box::new(TreeState {
            id,
            target: session.address(),
            mode,
            view_filter: if mode == TreeMode::Browse {
                TreeFilter::All
            } else {
                TreeFilter::Replies
            },
            source: session.info.forked_from.clone(),
            parent: session.info.tree_parent.clone(),
            rows: Vec::new(),
            visible: Vec::new(),
            selected: 0,
            start_offset: 0,
            next_offset: None,
            turn_count: 0,
            filter: String::new(),
            filtering: false,
            loading: false,
            load_task: None,
            pending: false,
            error: None,
            sheet_area: Rect::default(),
            area: Rect::default(),
            mode_tabs: Vec::new(),
            first: 0,
            last_click: None,
        }));
        true
    }
    pub(super) fn open_tree(&mut self, mode: TreeMode) {
        if self.prepare_tree(mode) {
            self.load_tree_page(None, PAGE, PageFocus::Current);
        }
    }
    fn load_tree_page(&mut self, offset: Option<u64>, limit: u16, focus: PageFocus) {
        let id = self.next_operation();
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        let Some(session) = self.resident.find(&tree.target) else {
            return;
        };
        let epoch = session.epoch;
        let expected = session.state.clone();
        let client = session.client.clone();
        tree.id = id;
        tree.loading = true;
        tree.error = None;
        if let Some(task) = tree.load_task.take() {
            task.abort();
        }
        let tx = self.tx.clone();
        let task = tokio::spawn(async move {
            let result = async {
                let page = client
                    .tree(SessionTreeRequest { offset, limit }, tasks::options())
                    .await
                    .map_err(|e| e.to_string())?;
                if page.source.host_id != expected.host_id
                    || page.source.host_incarnation != expected.host_incarnation
                    || page.source.agent_id != expected.agent_id
                    || page.source.session_id != expected.session_id
                {
                    return Err(
                        "Tree page belongs to a different Session or Host incarnation".into(),
                    );
                }
                if page
                    .data
                    .next_offset
                    .is_some_and(|next| next <= page.data.start_offset)
                {
                    return Err("Tree pagination did not advance".into());
                }
                Ok(page.data)
            }
            .await;
            let _ = tx
                .send(Msg::Session(
                    epoch,
                    Box::new(SessionOp::Tree(id, focus, result)),
                ))
                .await;
        });
        tree.load_task = Some(task.abort_handle());
    }
    pub(super) fn on_tree(
        &mut self,
        id: u64,
        focus: PageFocus,
        result: Result<SessionTreeData, String>,
    ) {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        if tree.id != id {
            return;
        }
        tree.loading = false;
        match result {
            Ok(page) => tree.install(page, focus),
            Err(error) => tree.error = Some(error),
        }
    }
    fn tree_page(&mut self, forward: bool) {
        let Overlay::Tree(tree) = &self.overlay else {
            return;
        };
        if tree.loading || tree.pending {
            return;
        }
        let request = if forward {
            tree.next_offset
                .map(|offset| (offset, PAGE, PageFocus::First))
        } else if tree.start_offset > 0 {
            let count = tree.start_offset.min(u64::from(PAGE)) as u16;
            Some((tree.start_offset - u64::from(count), count, PageFocus::Last))
        } else {
            None
        };
        if let Some((offset, limit, focus)) = request {
            self.load_tree_page(Some(offset), limit, focus);
        }
    }
    fn move_tree(&mut self, delta: isize) {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        let edge = if delta < 0 {
            tree.selected == 0
        } else {
            tree.selected + 1 >= tree.visible.len()
        };
        if edge && tree.filter.trim().is_empty() {
            self.tree_page(delta > 0);
        } else {
            tree.move_by(delta);
        }
    }
    pub(super) fn duplicate_session(&mut self) {
        if !self.require_control() {
            return;
        }
        if !self.prepare_tree(TreeMode::Duplicate) {
            return;
        }
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        tree.loading = false;
        tree.pending = true;
        let id = tree.id;
        let source = tree.target.clone();
        let client = self.client.clone();
        self.spawn_msg(async move {
            let result = async {
                let session = client.session(source.clone());
                let selected = session
                    .tree(
                        SessionTreeRequest {
                            offset: None,
                            limit: 1,
                        },
                        tasks::options(),
                    )
                    .await
                    .map_err(|e| e.to_string())?
                    .data
                    .selected;
                let target = session
                    .fork_session(
                        SessionForkRequest {
                            operation_id: tasks::operation_id()?,
                            turn_id: selected,
                            placement: SessionForkPlacement::Sibling,
                        },
                        tasks::options(),
                    )
                    .await
                    .map_err(|e| e.to_string())?
                    .data;
                let opened = tasks::open(client, target.clone(), LaunchSettings::default()).await;
                Ok(TreeOpened {
                    target,
                    draft: None,
                    opened,
                })
            }
            .await;
            Msg::TreeChanged { id, source, result }
        });
    }

    pub(super) fn on_tree_key(&mut self, key: KeyEvent) {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        if tree.pending {
            return;
        }
        if tree.loading {
            if key.code == KeyCode::Esc {
                self.overlay = Overlay::None;
            }
            return;
        }
        if matches!(key.code, KeyCode::Left | KeyCode::Right) {
            self.tree_page(key.code == KeyCode::Right);
            return;
        }
        let ctrl = super::keys::is_ctrl(key);
        let plain = super::keys::is_plain(key);
        let code = super::keys::ascii_key(key.code);
        if tree.filtering {
            match code {
                KeyCode::Esc => {
                    tree.filter.clear();
                    tree.filter_changed();
                    tree.filtering = false;
                }
                KeyCode::Enter => tree.filtering = false,
                KeyCode::Backspace => {
                    tree.filter.pop();
                    tree.filter_changed();
                }
                KeyCode::Char('u') if ctrl => {
                    tree.filter.clear();
                    tree.filter_changed();
                }
                KeyCode::Char(_) if !ctrl => {
                    if let KeyCode::Char(ch) = key.code {
                        tree.filter.push(ch);
                        tree.filter_changed();
                    }
                }
                KeyCode::Up => tree.move_by(-1),
                KeyCode::Down => tree.move_by(1),
                _ => {}
            }
            return;
        }
        let page = tree.area.height.max(1) as isize;
        match code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Char('q') if plain => self.overlay = Overlay::None,
            KeyCode::Up | KeyCode::Char('k') if plain => self.move_tree(-1),
            KeyCode::Down | KeyCode::Char('j') if plain => self.move_tree(1),
            KeyCode::PageUp => self.move_tree(-page),
            KeyCode::PageDown => self.move_tree(page),
            KeyCode::Home => {
                tree.filter.clear();
                tree.filter_changed();
                if tree.start_offset != 0 {
                    self.load_tree_page(Some(0), PAGE, PageFocus::First);
                }
            }
            KeyCode::End => tree.move_by(isize::MAX),
            KeyCode::Char('/') if plain => tree.filtering = true,
            KeyCode::Tab => {
                let next = tree.view_filter.next();
                tree.set_view_filter(next);
            }
            KeyCode::Char('c') if plain => {
                tree.filter.clear();
                self.load_tree_page(None, PAGE, PageFocus::Current);
            }
            KeyCode::Char('r') if plain => {
                let offset = tree.start_offset;
                let limit = if tree.turn_count == 0 {
                    PAGE
                } else {
                    tree.turn_count as u16
                };
                let focus = tree.current().map_or(PageFocus::First, |row| {
                    PageFocus::Row(row.turn_id.clone(), row.kind)
                });
                self.load_tree_page(Some(offset), limit, focus);
            }
            KeyCode::Enter => {
                let placement = tree.mode.placement();
                self.choose_tree_row(placement);
            }
            KeyCode::Char('f') if plain => self.choose_tree_row(Some(SessionForkPlacement::Child)),
            KeyCode::Char('d') if plain => {
                self.choose_tree_row(Some(SessionForkPlacement::Sibling))
            }
            KeyCode::Char('g') if plain => {
                if let Some(source) = tree.source.clone() {
                    self.change_tree(source.session, source.turn_id, false, None);
                }
            }
            _ => {}
        }
    }
    pub(super) fn on_tree_mouse(&mut self, event: MouseEvent) -> bool {
        let Overlay::Tree(tree) = &mut self.overlay else {
            return false;
        };
        if tree.pending || tree.loading {
            return false;
        }
        match event.kind {
            MouseEventKind::ScrollUp => self.move_tree(-1),
            MouseEventKind::ScrollDown => self.move_tree(1),
            MouseEventKind::Down(MouseButton::Left) => {
                let pos = (event.column, event.row).into();
                if let Some(&(_, filter)) =
                    tree.mode_tabs.iter().find(|(rect, _)| rect.contains(pos))
                {
                    tree.set_view_filter(filter);
                    return true;
                }
                if tree.area.contains(pos) && !tree.visible.is_empty() {
                    let row = (tree.first + usize::from(event.row - tree.area.y))
                        .min(tree.visible.len().saturating_sub(1));
                    let now = Instant::now();
                    let double = tree.last_click.is_some_and(|(prev, at)| {
                        prev == row && now.duration_since(at) <= DOUBLE_CLICK
                    });
                    tree.selected = row;
                    tree.last_click = if double { None } else { Some((row, now)) };
                    if double {
                        let placement = tree.mode.placement();
                        self.choose_tree_row(placement);
                    }
                    return true;
                }
                return false;
            }
            _ => return false,
        }
        true
    }
    fn choose_tree_row(&mut self, placement: Option<SessionForkPlacement>) {
        let Overlay::Tree(tree) = &self.overlay else {
            return;
        };
        if tree.loading || tree.pending || tree.error.is_some() {
            return;
        }
        let Some(row) = tree.current() else { return };
        if placement.is_some() && row.kind == RowKind::User {
            self.notice(NoticeLevel::Info, "Select a completed reply to copy through that Turn, or the previous reply to copy before this prompt");
            return;
        }
        let edit_prompt = row.kind == RowKind::User;
        if edit_prompt && !self.composer.text().is_empty() {
            self.notice(
                NoticeLevel::Info,
                "Save or clear your draft before restoring a historical prompt",
            );
            return;
        }
        self.change_tree(
            tree.target.clone(),
            row.turn_id.clone(),
            edit_prompt,
            placement,
        );
    }

    fn change_tree(
        &mut self,
        target: SessionRef,
        turn_id: Option<TurnId>,
        edit_prompt: bool,
        placement: Option<SessionForkPlacement>,
    ) {
        if !self.require_control() {
            return;
        }
        let Overlay::Tree(tree) = &mut self.overlay else {
            return;
        };
        tree.pending = true;
        tree.error = None;
        let id = tree.id;
        let source = tree.target.clone();
        let client = self.client.clone();
        self.spawn_msg(async move {
            let result = async {
                let session = client.session(target.clone());
                let (target, draft) = if let Some(placement) = placement {
                    (
                        session
                            .fork_session(
                                SessionForkRequest {
                                    operation_id: tasks::operation_id()?,
                                    turn_id,
                                    placement,
                                },
                                tasks::options(),
                            )
                            .await
                            .map_err(|e| e.to_string())?
                            .data,
                        None,
                    )
                } else {
                    let selection = session
                        .tree_select(
                            SessionTreeSelectRequest {
                                turn_id,
                                edit_prompt,
                            },
                            tasks::options(),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    (target, selection.data.draft)
                };
                let opened = tasks::open(client, target.clone(), LaunchSettings::default()).await;
                Ok(TreeOpened {
                    target,
                    draft,
                    opened,
                })
            }
            .await;
            Msg::TreeChanged { id, source, result }
        });
    }

    pub(super) fn on_tree_changed(
        &mut self,
        id: u64,
        source: SessionRef,
        result: Result<TreeOpened, String>,
    ) {
        let owns_view = matches!(&self.overlay, Overlay::Tree(tree) if tree.id == id);
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                if let Overlay::Tree(tree) = &mut self.overlay
                    && tree.id == id
                {
                    tree.pending = false;
                    tree.error = Some(error);
                } else {
                    self.with_notice_for(&source, |app| app.error(error));
                }
                return;
            }
        };
        let current = self
            .resident
            .current()
            .is_some_and(|s| s.address() == result.target);
        // Route history has changed. A new epoch drops old subscriptions, reads,
        // cursors, tools, usage/layout caches and the old transcript together.
        let previous_draft = if current {
            let text = self.composer.text().to_owned();
            self.composer.set_text("");
            (!text.is_empty()).then_some(text)
        } else {
            self.resident
                .find(&result.target)
                .and_then(|s| s.draft.clone())
        };
        let returned = self
            .resident
            .find_mut(&result.target)
            .map(|session| std::mem::take(&mut session.returned))
            .unwrap_or_default();
        self.resident.remove(&result.target);
        if self.task_inspector.target.as_ref() == Some(&result.target) {
            self.task_inspector.layout.clear();
            self.task_inspector.scroll = super::Scroll::Follow;
        }
        let draft = result.draft.or(previous_draft);
        match result.opened {
            Ok(opened) => {
                let epoch = self.install_opened(*opened, false);
                self.session_mut(epoch).draft = draft;
                self.session_mut(epoch).returned = returned;
                if owns_view || current {
                    self.select_session(Some(epoch));
                    if result.target != source {
                        self.clear_return_stack();
                    }
                }
                self.refresh_catalogs();
            }
            Err(error) => {
                if owns_view {
                    self.overlay = Overlay::None;
                }
                if current {
                    let draft = draft
                        .into_iter()
                        .chain(returned)
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    self.composer.set_text(&draft);
                }
                self.notice(NoticeLevel::Error, format!("History change saved, but opening Session {} failed: {error}. Reopen it from /sessions without repeating the action.", result.target.session_id));
                self.refresh_catalogs();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{Palette, Styles};
    use minicore_host_core::SessionTreeNode;
    use ratatui::{Terminal, backend::TestBackend};
    fn id(n: usize) -> TurnId {
        format!("{n:020}").parse().unwrap()
    }
    fn node(n: usize, parent: Option<usize>, depth: u32) -> SessionTreeNode {
        SessionTreeNode {
            turn_id: id(n),
            parent: parent.map(id),
            depth,
            prompt: Some(format!("prompt {n}")),
            reply: Some(format!("reply {n}")),
        }
    }
    fn state(data: SessionTreeData, mode: TreeMode) -> TreeState {
        TreeState::for_view_test(
            SessionRef {
                agent_id: format!("{:020}", 1).parse().unwrap(),
                session_id: format!("{:020}", 2).parse().unwrap(),
            },
            mode,
            data,
        )
    }
    #[test]
    fn dfs_groups_interleaved_branches_and_lights_active_path() {
        // Chronological append order interleaves branches:
        // T1 -> T2 -> T3, then branch T4 from T1, then T5 from T2, then T6 from T4 (selected).
        let mut tree = state(
            SessionTreeData {
                start_offset: 0,
                selected: Some(id(6)),
                nodes: vec![
                    node(1, None, 0),
                    node(2, Some(1), 1),
                    node(3, Some(2), 2),
                    node(4, Some(1), 1),
                    node(5, Some(2), 2),
                    node(6, Some(4), 2),
                ],
                next_offset: None,
            },
            TreeMode::Browse,
        );
        // DFS groups T2's children (T3, T5) under T2 before T4 -> T6!
        let user_turns: Vec<TurnId> = tree
            .rows
            .iter()
            .filter(|r| r.kind == RowKind::User)
            .filter_map(|r| r.turn_id.clone())
            .collect();
        assert_eq!(user_turns, [id(1), id(2), id(3), id(5), id(4), id(6)]);
        // Active path: Root -> T1 -> T4 -> T6 (T2, T3, T5 are inactive).
        let active_users: Vec<TurnId> = tree
            .rows
            .iter()
            .filter(|r| r.kind == RowKind::User && r.on_active_path)
            .filter_map(|r| r.turn_id.clone())
            .collect();
        assert_eq!(active_users, [id(1), id(4), id(6)]);
        // T1 is linear (0 stems), T2 is ForkMid, T4 is ForkLast, T6 is linear under T4 (1 stem, no bar).
        let row_of = |t: usize| {
            tree.rows
                .iter()
                .find(|r| r.kind == RowKind::User && r.turn_id == Some(id(t)))
                .unwrap()
        };
        assert_eq!(row_of(1).branch, RowBranch::Linear);
        assert!(row_of(1).stems.is_empty());
        assert_eq!(row_of(2).branch, RowBranch::ForkMid);
        assert_eq!(row_of(4).branch, RowBranch::ForkLast);
        assert_eq!(row_of(6).branch, RowBranch::Continuation);
        assert_eq!(row_of(6).stems.len(), 1);
        assert!(!row_of(6).stems[0].bar);
        // Tab filter cycles All -> User -> Replies while preserving current Turn.
        tree.set_view_filter(TreeFilter::User);
        assert!(
            tree.visible
                .iter()
                .all(|&i| tree.rows[i].kind != RowKind::Assistant)
        );
        assert_eq!(tree.current().unwrap().turn_id, Some(id(6)));
        tree.set_view_filter(TreeFilter::Replies);
        assert!(
            tree.visible
                .iter()
                .all(|&i| tree.rows[i].kind != RowKind::User)
        );
        assert_eq!(tree.current().unwrap().turn_id, Some(id(6)));
    }
    #[test]
    fn page_preserves_native_order_ancestry_and_copy_boundaries() {
        let mut tree = state(
            SessionTreeData {
                start_offset: 0,
                selected: Some(id(3)),
                nodes: vec![node(1, None, 0), node(2, Some(1), 1), node(3, Some(1), 1)],
                next_offset: None,
            },
            TreeMode::Browse,
        );
        assert_eq!(
            tree.rows
                .iter()
                .map(|r| r.text.as_str())
                .collect::<Vec<_>>(),
            [
                "Start of conversation",
                "prompt 1",
                "reply 1",
                "prompt 2",
                "reply 2",
                "prompt 3",
                "reply 3"
            ]
        );
        assert_eq!(tree.current().unwrap().turn_id, Some(id(3)));
        assert_eq!(tree.rows[5].parent, Some(id(1)));
        tree.filter = "reply 2".into();
        tree.filter_changed();
        assert_eq!(tree.current().unwrap().turn_id, Some(id(2)));
        tree.mode = TreeMode::Fork;
        tree.filter.clear();
        tree.filter_changed();
        assert_eq!(tree.visible, [0, 2, 4, 6]);
    }
    #[test]
    fn fifty_thousand_turn_history_needs_only_one_hundred_render_rows() {
        let began = std::time::Instant::now();
        let data = SessionTreeData {
            selected: Some(id(50_000)),
            start_offset: 49_950,
            nodes: (49_951..=50_000)
                .map(|n| node(n, Some(n - 1), (n - 1) as u32))
                .collect(),
            next_offset: None,
        };
        let mut tree = state(data, TreeMode::Browse);
        let build = began.elapsed();
        assert_eq!(tree.rows.len(), 100);
        assert_eq!(tree.current().unwrap().turn_id, Some(id(50_000)));
        let allocation = tree.visible.as_ptr();
        let mut terminal = Terminal::new(TestBackend::new(45, 18)).unwrap();
        let styles = Styles::of(Palette::dark());
        let began = std::time::Instant::now();
        for _ in 0..100 {
            terminal
                .draw(|f| crate::ui::views::tree::render(f, f.area(), styles, &mut tree))
                .unwrap();
        }
        let draw = began.elapsed();
        assert_eq!(tree.visible.as_ptr(), allocation);
        let y = usize::from(tree.area.y) + tree.selected - tree.first;
        let line: String = terminal
            .backend()
            .buffer()
            .content()
            .chunks(45)
            .nth(y)
            .unwrap()
            .iter()
            .map(|c| c.symbol())
            .collect();
        assert!(
            line.contains("reply 50000"),
            "deep indentation hid the selected row: {line}"
        );
        eprintln!(
            "tree 50k-position page: 50 Turns/100 rows, build {build:?}, 100 narrow frames {draw:?}"
        );
    }
}
