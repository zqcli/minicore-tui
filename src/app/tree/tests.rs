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
    tree.list.filter = "reply 2".into();
    tree.filter_changed();
    assert_eq!(tree.current().unwrap().turn_id, Some(id(2)));
    tree.mode = TreeMode::Fork;
    tree.list.filter.clear();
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
    let mut hit = crate::ui::panel::SheetHitArea::default();
    let began = std::time::Instant::now();
    for _ in 0..100 {
        terminal
            .draw(|f| {
                hit = crate::ui::views::tree::render(
                    f,
                    f.area(),
                    styles,
                    &mut tree,
                    &Default::default(),
                );
            })
            .unwrap();
    }
    let draw = began.elapsed();
    assert_eq!(tree.visible.as_ptr(), allocation);
    let y = usize::from(hit.list_y) + tree.list.selected - tree.list.scroll;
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
