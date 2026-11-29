//! On-demand conversation history pages. Host owns ancestry and mutations.

use super::{App, LaunchSettings, Msg, NoticeLevel, Overlay, SessionOp, tasks};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_core::SessionTreeData;
use minicore_host_protocol::{
    SessionForkOrigin, SessionForkPlacement, SessionForkRequest, SessionRef, SessionTreeRequest,
    SessionTreeSelectRequest, TurnId,
};
use ratatui::layout::Rect;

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
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Root,
    User,
    Assistant,
}

#[derive(Debug)]
pub struct TreeRow {
    pub kind: RowKind,
    pub turn_id: Option<TurnId>,
    pub parent: Option<TurnId>,
    pub text: String,
    pub depth: usize,
    pub current: bool,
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
    pub area: Rect,
    pub first: usize,
}
impl Drop for TreeState {
    fn drop(&mut self) {
        if let Some(task) = self.load_task.take() {
            task.abort();
        }
    }
}
impl TreeState {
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
        self.visible = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                ((self.mode == TreeMode::Browse || row.kind != RowKind::User)
                    && super::picker::fuzzy_match(&row.text, self.filter.trim()))
                .then_some(i)
            })
            .collect();
        self.selected = 0;
    }
}

// Pages are chronological, not a complete DFS tree. Preserve their order and
// explicit parent identities rather than inventing connections between neighbors.
fn tree_rows(data: SessionTreeData) -> Vec<TreeRow> {
    let mut rows = Vec::with_capacity(data.nodes.len() * 2 + 1);
    if data.start_offset == 0 {
        rows.push(TreeRow {
            kind: RowKind::Root,
            turn_id: None,
            parent: None,
            text: "Start of conversation".into(),
            depth: 0,
            current: data.selected.is_none(),
        });
    }
    for node in data.nodes {
        let depth = node.depth as usize * 2 + 1;
        if let Some(prompt) = node.prompt {
            rows.push(TreeRow {
                kind: RowKind::User,
                turn_id: Some(node.turn_id.clone()),
                parent: node.parent.clone(),
                text: crate::wrap::sanitize(&prompt).into_owned(),
                depth,
                current: false,
            });
        }
        rows.push(TreeRow {
            kind: RowKind::Assistant,
            current: data.selected.as_ref() == Some(&node.turn_id),
            turn_id: Some(node.turn_id),
            parent: node.parent,
            text: node
                .reply
                .map(|reply| crate::wrap::sanitize(&reply).into_owned())
                .unwrap_or_else(|| "Completed Turn".into()),
            depth: depth + 1,
        });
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
            area: Rect::default(),
            first: 0,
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
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if tree.filtering {
            match key.code {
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
                KeyCode::Char(ch) if !ctrl => {
                    tree.filter.push(ch);
                    tree.filter_changed();
                }
                KeyCode::Up => tree.move_by(-1),
                KeyCode::Down => tree.move_by(1),
                _ => {}
            }
            return;
        }
        let page = tree.area.height.max(1) as isize;
        match key.code {
            KeyCode::Esc => self.overlay = Overlay::None,
            KeyCode::Up | KeyCode::Char('k') => self.move_tree(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_tree(1),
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
            KeyCode::Char('/') => tree.filtering = true,
            KeyCode::Char('c') => {
                tree.filter.clear();
                self.load_tree_page(None, PAGE, PageFocus::Current);
            }
            KeyCode::Char('r') => {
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
            KeyCode::Char('f') => self.choose_tree_row(Some(SessionForkPlacement::Child)),
            KeyCode::Char('d') => self.choose_tree_row(Some(SessionForkPlacement::Sibling)),
            KeyCode::Char('g') => {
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
            MouseEventKind::Down(MouseButton::Left)
                if tree.area.contains((event.column, event.row).into()) =>
            {
                tree.selected = (tree.first + usize::from(event.row - tree.area.y))
                    .min(tree.visible.len().saturating_sub(1));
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
                        self.return_to = None;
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
        let mut tree = TreeState {
            id: 1,
            target: SessionRef {
                agent_id: format!("{:020}", 1).parse().unwrap(),
                session_id: format!("{:020}", 2).parse().unwrap(),
            },
            mode,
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
            area: Rect::default(),
            first: 0,
        };
        tree.install(data, PageFocus::Current);
        tree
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
