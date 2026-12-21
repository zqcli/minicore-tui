use super::*;
use crate::ui::theme::{Palette, Styles};
use minicore_host_core::SessionTreeNode;
use ratatui::{Terminal, backend::TestBackend};

fn id(n: usize) -> SessionTreeAnchor {
    SessionTreeAnchor::Message(n as u64)
}

fn node(n: usize, parent: Option<usize>, _depth: u32) -> SessionTreeNode {
    SessionTreeNode {
        anchor: id(n),
        parent: parent.map(id),
        kind: SessionTreeNodeKind::Assistant,
        preview: Some(format!("reply {n}")),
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
            copy_anchor: None,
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
    // Active subtree T4 → T6 precedes the inactive subtree.
    let user_turns: Vec<SessionTreeAnchor> = tree
        .rows
        .iter()
        .filter(|r| r.kind == RowKind::Assistant)
        .filter_map(|r| r.anchor.clone())
        .collect();
    assert_eq!(user_turns, [id(1), id(4), id(6), id(2), id(3), id(5)]);
    // Active path: Root -> T1 -> T4 -> T6 (T2, T3, T5 are inactive).
    let active_users: Vec<SessionTreeAnchor> = tree
        .rows
        .iter()
        .filter(|r| r.kind == RowKind::Assistant && r.on_active_path)
        .filter_map(|r| r.anchor.clone())
        .collect();
    assert_eq!(active_users, [id(1), id(4), id(6)]);
    // The active branch stays first and its continuation retains the sibling stem.
    let row_of = |t: usize| {
        tree.rows
            .iter()
            .find(|r| r.kind == RowKind::Assistant && r.anchor == Some(id(t)))
            .unwrap()
    };
    assert_eq!(row_of(1).branch, RowBranch::Linear);
    assert!(row_of(1).stems.is_empty());
    assert_eq!(row_of(2).branch, RowBranch::ForkLast);
    assert_eq!(row_of(4).branch, RowBranch::ForkMid);
    assert_eq!(row_of(6).branch, RowBranch::Continuation);
    assert_eq!(row_of(6).stems.len(), 1);
    assert!(row_of(6).stems[0].bar);
    tree.set_view_filter(TreeFilter::User);
    assert_eq!(tree.current().unwrap().kind, RowKind::Root);
    tree.set_view_filter(TreeFilter::Replies);
}

#[test]
fn page_preserves_native_order_ancestry_and_copy_boundaries() {
    let mut tree = state(
        SessionTreeData {
            start_offset: 0,
            copy_anchor: None,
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
        ["Start of conversation", "reply 1", "reply 3", "reply 2"]
    );
    assert_eq!(tree.current().unwrap().anchor, Some(id(3)));
    assert_eq!(tree.rows[3].parent, Some(id(1)));
    tree.list.filter = "reply 2".into();
    tree.filter_changed();
    assert_eq!(tree.current().unwrap().anchor, Some(id(2)));
    tree.mode = TreeMode::Fork;
    tree.list.filter.clear();
    tree.filter_changed();
    assert_eq!(tree.visible, [0, 1, 2, 3]);
}

#[test]
fn fifty_thousand_turn_history_needs_only_fifty_render_rows() {
    let began = std::time::Instant::now();
    let data = SessionTreeData {
        copy_anchor: None,
        selected: Some(id(50_000)),
        start_offset: 49_950,
        nodes: (49_951..=50_000)
            .map(|n| node(n, Some(n - 1), (n - 1) as u32))
            .collect(),
        next_offset: None,
    };
    let mut tree = state(data, TreeMode::Browse);
    let build = began.elapsed();
    assert_eq!(tree.rows.len(), 50);
    assert_eq!(tree.current().unwrap().anchor, Some(id(50_000)));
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
    eprintln!("tree 50k-position page: 50 rows, build {build:?}, 100 narrow frames {draw:?}");
}

#[test]
fn failed_branch_shows_saved_messages_and_read_only_output() {
    let mut failed = vec![
        node(1, None, 0),
        node(2, Some(1), 1),
        node(3, Some(2), 2),
        node(4, Some(3), 3),
        node(5, Some(4), 4),
    ];
    failed[1].kind = SessionTreeNodeKind::User;
    failed[1].preview = Some("Continue".into());
    failed[3].kind = SessionTreeNodeKind::Partial;
    failed[4].kind = SessionTreeNodeKind::Failed;
    let tree = state(
        SessionTreeData {
            selected: Some(id(5)),
            copy_anchor: Some(id(3)),
            nodes: failed.clone(),
            ..Default::default()
        },
        TreeMode::Browse,
    );
    assert_eq!(tree.current().unwrap().kind, RowKind::Failed);
    assert_eq!(tree.rows[2].text, "Continue");
    assert_eq!(tree.rows[3].text, "reply 3");
    assert!(!tree.rows[4].kind.can_select());
    let tree = state(
        SessionTreeData {
            nodes: failed,
            ..Default::default()
        },
        TreeMode::Fork,
    );
    assert_eq!(tree.visible, [0, 1, 2, 3]);
}
