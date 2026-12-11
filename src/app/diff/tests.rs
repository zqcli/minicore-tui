use minicore_host_core::workspace::{
    ChangeOrigin, ChangeRecord, DiffComparison, DiffCursor, DiffHunk, EditOutcome,
};
use minicore_host_protocol::ToolCallRef;

use super::load::{group_files, merge_diff_page};
use super::*;
use crate::app::Tx;

#[test]
fn session_files_keep_applied_snapshot_refs_in_order_without_a_net_diff() {
    let record = |path: &str, index, outcome| {
        let mut change_ref = fragmented_diff("", 0, true).change_ref;
        if let ChangeRef::Tool { index: held, .. } = &mut change_ref {
            *held = index;
        }
        ChangeRecord {
            change_ref,
            path: path.into(),
            kind: ChangeKind::Modified,
            origin: ChangeOrigin::Tool,
            details_available: true,
            edit_outcome: Some(outcome),
        }
    };
    let mut unchanged = record("unchanged.rs", 5, EditOutcome::Applied);
    unchanged.kind = ChangeKind::Unchanged;
    let mut unknown = record("unavailable.rs", 6, EditOutcome::Applied);
    unknown.kind = ChangeKind::Unknown;
    unknown.details_available = false;
    let records = vec![
        record("a.rs", 0, EditOutcome::Applied),
        record("b.rs", 1, EditOutcome::Applied),
        record("a.rs", 2, EditOutcome::NotApplied),
        record("a.rs", 3, EditOutcome::Applied),
        record("uncertain.rs", 4, EditOutcome::Unknown),
        unchanged,
        unknown,
    ];
    let files = group_files(records, DiffMode::Session);
    assert_eq!(
        files
            .iter()
            .map(|file| file.path.as_str())
            .collect::<Vec<_>>(),
        ["a.rs", "b.rs", "unavailable.rs"]
    );
    assert_eq!(
        files[0]
            .change_refs
            .iter()
            .map(|reference| match reference {
                ChangeRef::Tool { index, .. } => *index,
                _ => panic!("tool ref expected"),
            })
            .collect::<Vec<_>>(),
        [0, 3]
    );
}

#[test]
fn location_filters_use_path_components_and_the_current_workspace() {
    let base = std::env::temp_dir();
    let root = base.join("project");
    let inside = root.join("src/a.rs").to_string_lossy().into_owned();
    let outside = base
        .join("project-other/b.rs")
        .to_string_lossy()
        .into_owned();
    let mut diff = state();
    diff.mode = DiffMode::Session;
    diff.workspace = Some(root);
    diff.files[0].path = inside.clone();
    diff.files[1].path = outside.clone();
    diff.set_rows(vec![DiffRow::Note("selected snapshot".into())]);
    assert!(!diff.set_location(DiffLocation::Inside));
    assert_eq!(diff.matching_indices(), [0]);
    assert_eq!(
        diff.rows().len(),
        1,
        "same file keeps its displayed snapshot"
    );
    assert!(diff.set_location(DiffLocation::Outside));
    assert_eq!(diff.current().unwrap().path, outside);
    assert!(diff.rows().is_empty());
    diff.workspace = Some(base.join("project-other"));
    diff.set_location(DiffLocation::Inside);
    assert_eq!(
        diff.matching_indices(),
        [1],
        "classification uses the current workspace"
    );
    diff.list.filter = "absent".into();
    diff.refresh_visible();
    assert!(diff.matching_indices().is_empty());
    diff.list.filter.clear();
    diff.workspace = None;
    diff.location = DiffLocation::All;
    diff.refresh_visible();
    assert!(!diff.has_location_tabs());
    assert!(!diff.set_location(DiffLocation::Outside));
    assert_eq!(diff.matching_indices(), [0, 1]);
}

fn state() -> DiffState {
    let file = |path: &str| DiffFile {
        path: path.into(),
        kind: ChangeKind::Modified,
        lines: None,
        failed: false,
        change_refs: Vec::new(),
    };
    let mut diff = DiffState::default();
    diff.set_files(vec![file("a.rs"), file("b.rs")]);
    diff
}

#[test]
fn selecting_a_file_drops_the_previous_files_diff() {
    let mut diff = state();
    diff.set_rows(vec![DiffRow::Blank]);
    diff.scroll = 3;
    diff.select(1);
    assert_eq!(diff.current().map(|file| file.path.as_str()), Some("b.rs"));
    assert!(diff.rows.is_empty() && diff.scroll == 0);
    diff.set_files(Vec::new());
    assert_eq!((diff.current(), diff.list.selected), (None, 0));
}

#[test]
fn switching_tabs_moves_complete_state_and_requeues_the_unfinished_read_once() {
    let mut diff = state();
    diff.view_id = 1;
    diff.focus = crate::ui::views::split::PaneFocus::Detail;
    diff.scroll = 9;
    diff.set_rows(vec![DiffRow::Note("kept".into())]);
    diff.in_flight.push(DiffQuery {
        view_id: 1,
        file: 0,
    });
    diff.pending.push_back(1);
    assert!(!diff.switch_tab(DiffMode::Session, 2));
    assert!(diff.in_flight.is_empty());
    assert!(diff.files.is_empty());
    diff.loaded = true;
    diff.status = "No recorded Session changes".into();
    assert!(diff.switch_tab(DiffMode::Workspace, 3));
    assert_eq!(diff.focus, crate::ui::views::split::PaneFocus::Detail);
    assert_eq!(diff.scroll, 9);
    assert_eq!(diff.rows(), &[DiffRow::Note("kept".into())]);
    assert_eq!(diff.pending, [0, 1]);
    assert_eq!(diff.view_id, 3);
    assert!(diff.switch_tab(DiffMode::Session, 4));
    assert_eq!(diff.status, "No recorded Session changes");
    assert!(diff.pending.is_empty());
}

#[tokio::test]
async fn retiring_the_diff_reads_drops_a_pending_page_on_tab_refresh_and_close() {
    use crate::testing::real_bounded;
    use tokio::sync::{mpsc, oneshot};

    async fn hold_page(diff: &DiffState, tx: &Tx) -> oneshot::Sender<()> {
        let (started, waiting) = oneshot::channel();
        let (continue_read, next_page) = oneshot::channel();
        diff.reads.spawn_session(tx.clone(), 1, async move {
            started.send(()).unwrap();
            next_page.await.unwrap();
            panic!("retired diff read advanced to another page");
        });
        real_bounded(waiting).await.unwrap();
        continue_read
    }

    let (tx, _messages) = mpsc::channel(1);
    let mut diff = state();
    let mut page = hold_page(&diff, &tx).await;
    diff.switch_tab(DiffMode::Session, 1);
    real_bounded(page.closed()).await;

    let mut page = hold_page(&diff, &tx).await;
    diff.refresh(2);
    real_bounded(page.closed()).await;

    let mut page = hold_page(&diff, &tx).await;
    drop(diff);
    real_bounded(page.closed()).await;
}

fn fragmented_diff(text: &str, offset: usize, complete: bool) -> DiffResult {
    DiffResult {
        change_ref: ChangeRef::Tool {
            session_id: "00000000000000000001".parse().unwrap(),
            index: 0,
            tool_call: ToolCallRef {
                turn_id: "00000000000000000002".parse().unwrap(),
                tool_call_id: "call".parse().unwrap(),
            },
        },
        comparison: DiffComparison::ToolBeforeAfter,
        origin: ChangeOrigin::Tool,
        hunks: vec![DiffHunk {
            old_start: 0,
            old_count: 0,
            new_start: 1,
            new_count: 1,
            lines: vec![DiffLine {
                kind: LineKind::Added,
                old_index: None,
                new_index: Some(1),
                line_byte_offset: offset,
                text: text.into(),
                line_complete: complete,
            }],
        }],
        binary: false,
        stale: false,
        versions_refreshed: false,
        next_cursor: (!complete).then_some(DiffCursor {
            fingerprint: "fixture".into(),
            hunk_index: 0,
            line_index: 0,
            line_byte_offset: 3,
        }),
        complete,
        truncated: !complete,
    }
}

#[test]
fn native_unicode_fragments_join_once_and_keep_one_based_line_numbers() {
    let mut first = fragmented_diff("你", 0, false);
    merge_diff_page(&mut first, fragmented_diff("好\n", 3, true));
    assert_eq!(measure(std::slice::from_ref(&first)), (1, 0));
    assert!(first.complete && !first.truncated);
    let rendered = hunk_rows(&first);
    assert_eq!(rendered[0], DiffRow::Hunk("@@ -0,0 +1,1 @@".into()));
    assert_eq!(
        rendered[1],
        DiffRow::Line {
            kind: LineKind::Added,
            gutter: "  1 ".into(),
            text: "你好".into()
        }
    );
    assert_eq!(rendered.len(), 2);
}

#[tokio::test]
async fn head_to_worktree_versions_refreshed_without_stale_shows_no_workspace_changed_notice() {
    use minicore_host_core::workspace::{StatusEntry, StatusEntryKind};

    let native = crate::testing::real_bounded(crate::testing::NativeHost::new()).await;
    let (tx, _messages) = tokio::sync::mpsc::channel(1);
    let mut app = crate::app::App::new(native.client.clone(), tx, std::env::temp_dir());

    let mut diff = state();
    diff.view_id = 1;
    let query_fresh = DiffQuery {
        view_id: 1,
        file: 0,
    };
    let query_stale = DiffQuery {
        view_id: 1,
        file: 1,
    };
    diff.in_flight.push(query_fresh);
    app.overlay = crate::app::Overlay::Diff(Box::new(diff));

    let workspace_diff = |path: &str, stale: bool| DiffResult {
        change_ref: ChangeRef::Workspace {
            workspace_scope: "/repo".into(),
            head_oid: Some("0123456789abcdef".into()),
            entry: StatusEntry {
                path: path.into(),
                kind: StatusEntryKind::Ordinary,
                index_status: None,
                worktree_status: Some("M".into()),
                original_path: None,
                submodule: false,
            },
        },
        comparison: DiffComparison::HeadToWorktree,
        origin: ChangeOrigin::WorkspaceUnknown,
        hunks: vec![DiffHunk {
            old_start: 1,
            old_count: 0,
            new_start: 1,
            new_count: 1,
            lines: vec![DiffLine {
                kind: LineKind::Added,
                old_index: None,
                new_index: Some(1),
                line_byte_offset: 0,
                text: "changed\n".into(),
                line_complete: true,
            }],
        }],
        binary: false,
        stale,
        versions_refreshed: true,
        next_cursor: None,
        complete: true,
        truncated: false,
    };

    app.on_diff_file(query_fresh, Ok(vec![workspace_diff("a.rs", false)]));
    let crate::app::Overlay::Diff(diff) = &mut app.overlay else {
        panic!("diff overlay expected");
    };
    assert!(
        diff.status.is_empty(),
        "unexpected status for fresh HeadToWorktree diff: {}",
        diff.status
    );

    diff.select(1);
    diff.in_flight.push(query_stale);
    app.on_diff_file(query_stale, Ok(vec![workspace_diff("b.rs", true)]));
    let crate::app::Overlay::Diff(diff) = &app.overlay else {
        panic!("diff overlay expected");
    };
    assert_eq!(
        diff.status,
        "Workspace changed after the file list; this diff shows the latest available versions."
    );

    app.host.local_files.finish().await;
    drop(app);
    native.finish().await;
}
