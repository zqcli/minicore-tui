use std::path::Path;

use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_core::workspace::{ChangeKind, DiffLineKind};
use minicore_host_protocol::{NullablePatch, SessionConfigPatch, SessionOverrides, WorkspaceRef};

use super::harness::Harness;
use crate::app::diff::{DiffFile, DiffLocation, DiffMode, DiffQuery, DiffRow, DiffState, text};
use crate::app::{Overlay, Panel, tasks};

fn git(path: &Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn refreshing_diff_preserves_path_and_reloads_the_selected_worktree_content() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    for name in ["a", "b", "c"] {
        std::fs::write(dir.path().join(name), format!("{name} baseline\n")).unwrap();
    }
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "fixture"]);
    std::fs::write(dir.path().join("b"), "b changed\n").unwrap();
    std::fs::write(dir.path().join("c"), "c initial\n").unwrap();

    let mut h = Harness::opened().await;
    let target = tasks::create_session(
        &h.native.client,
        h.native.target.agent_id.clone(),
        SessionOverrides(SessionConfigPatch {
            workspace: NullablePatch::Set(WorkspaceRef {
                path: dir.path().to_str().unwrap().into(),
            }),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .session;
    h.open(&target).await;
    h.app.open_panel(Panel::Diff);
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if d.files.len() == 2 && text(d).contains("+b changed")))
        .await;
    h.press(KeyCode::Down);
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if text(d).contains("+c initial")))
        .await;

    std::fs::write(dir.path().join("a"), "a changed\n").unwrap();
    std::fs::write(dir.path().join("c"), "c refreshed\nsecond added line\n").unwrap();
    h.press(KeyCode::F(5));
    h.press(KeyCode::Up);
    assert!(matches!(&h.app.overlay, Overlay::Diff(d)
        if d.current().is_some_and(|f| f.path == "b")
        && d.read_queries().is_empty()
        && d.status.starts_with("Refreshing")));
    h.press(KeyCode::Down);
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if d.files.len() == 3))
        .await;
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert_eq!(diff.current().map(|f| f.path.as_str()), Some("c"));
    assert!(
        diff.rows().is_empty(),
        "old hunks must be invalidated before the new read"
    );
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if text(d).contains("+c refreshed")))
        .await;
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert_eq!(diff.current().unwrap().lines, Some((2, 1)));
    assert!(diff.files[..2].iter().all(|f| f.lines.is_none()));
    assert!(diff.read_queries().is_empty());

    std::fs::write(dir.path().join("c"), "c baseline\n").unwrap();
    h.press(KeyCode::F(5));
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if d.files.len() == 2))
        .await;
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert_eq!(diff.current().map(|f| f.path.as_str()), Some("b"));
    assert!(diff.rows().is_empty());
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if text(d).contains("+b changed")))
        .await;
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn diff_end_and_home_reach_wrapped_content_in_a_narrow_viewport() {
    let mut h = Harness::opened().await;
    let mut diff = DiffState::default();
    diff.set_files(vec![DiffFile {
        path: "long.rs".into(),
        kind: ChangeKind::Modified,
        lines: Some((1, 0)),
        failed: false,
        change_refs: Vec::new(),
    }]);
    diff.set_rows(vec![DiffRow::Line {
        kind: DiffLineKind::Added,
        gutter: "  1 ".into(),
        text: format!("{}TAIL_MARKER", "long text ".repeat(100)),
    }]);
    h.app.overlay = Overlay::Diff(Box::new(diff));
    h.press(KeyCode::Right);
    let top = h.render_text(48, 16);
    assert!(!top.contains("TAIL_MARKER"));
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    let page = diff.visible_rows.saturating_sub(2).max(1);
    h.press(KeyCode::PageDown);
    h.render_text(48, 16);
    assert!(matches!(&h.app.overlay, Overlay::Diff(d) if d.scroll == page));
    h.press(KeyCode::PageUp);
    assert_eq!(h.render_text(48, 16), top);
    h.press(KeyCode::End);
    let end = h.render_text(48, 16);
    assert!(end.contains("TAIL_MARKER"), "{end}");
    h.press(KeyCode::Home);
    assert_eq!(h.render_text(48, 16), top);
    h.finish().await;
}

#[tokio::test]
async fn session_diff_tab_needs_no_git_workspace_and_ignores_previous_view_results() {
    use minicore_host_protocol::CallError;
    let mut h = Harness::opened().await;
    h.app.open_panel(Panel::Diff);
    let previous = h.app.host.op_seq;
    h.press(KeyCode::Tab);
    h.app.on_change_files(
        previous,
        Err(CallError::Protocol {
            message: "old list failure".into(),
        }),
    );
    h.app.on_diff_file(
        DiffQuery {
            view_id: previous,
            file: 0,
        },
        Ok(Vec::new()),
    );
    assert!(
        matches!(&h.app.overlay, Overlay::Diff(diff) if diff.status == "Loading recorded Session changes…")
    );
    h.until(|app| matches!(&app.overlay, Overlay::Diff(diff) if diff.status == "No recorded Session changes")).await;
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert!(diff.workspace.is_none());
    assert_eq!(diff.mode, DiffMode::Session);
    // Tab toggles back to Git mode cleanly.
    h.press(KeyCode::Tab);
    assert!(matches!(&h.app.overlay, Overlay::Diff(diff) if diff.mode == DiffMode::Workspace));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn diff_wheel_browses_files_without_changing_the_hunk() {
    let mut h = Harness::opened().await;
    let mut diff = DiffState::default();
    diff.set_files(
        (0..40)
            .map(|n| DiffFile {
                path: format!("file{n:02}.txt"),
                kind: ChangeKind::Modified,
                lines: None,
                failed: false,
                change_refs: Vec::new(),
            })
            .collect(),
    );
    diff.set_rows(
        (0..60)
            .map(|n| DiffRow::Note(format!("line {n}")))
            .collect(),
    );
    diff.scroll = 4;
    h.app.overlay = Overlay::Diff(Box::new(diff));
    h.render_text(120, 24);
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    let list = diff.hit.list_area;
    for (kind, first) in [
        (MouseEventKind::ScrollDown, 1),
        (MouseEventKind::ScrollUp, 0),
    ] {
        assert!(h.app.on_mouse(MouseEvent {
            kind,
            column: list.x + 1,
            row: list.y + 3,
            modifiers: KeyModifiers::NONE
        }));
        h.render_text(120, 24);
        let Overlay::Diff(diff) = &h.app.overlay else {
            unreachable!()
        };
        assert_eq!(diff.hit.list_first, first);
        assert_eq!(diff.current().unwrap().path, "file00.txt");
        assert_eq!((diff.scroll, diff.rows().len()), (4, 60));
        assert!(diff.read_queries().is_empty());
    }
    h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: list.x + 1,
        row: list.y + 3,
        modifiers: KeyModifiers::NONE,
    });
    h.render_text(60, 20);
    h.press(KeyCode::Enter);
    h.render_text(60, 20);
    assert!(
        matches!(&h.app.overlay, Overlay::Diff(diff) if diff.hit.list_first == 0 && !diff.hit.list_area.is_empty())
    );
    h.press(KeyCode::Enter);
    h.render_text(60, 20);
    assert!(matches!(&h.app.overlay, Overlay::Diff(diff) if !diff.hit.detail_area.is_empty()));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn session_diff_tabs_filter_files_and_right_enters_hunks() {
    let mut h = Harness::opened().await;
    // These in-memory paths must not inherit fuzzy matches from a random temp-dir prefix.
    let root = std::path::PathBuf::from("diff-workspace");
    let mut diff = DiffState::default();
    diff.mode = DiffMode::Session;
    diff.workspace = Some(root.clone());
    let file = |path: std::path::PathBuf| DiffFile {
        path: path.to_string_lossy().into_owned(),
        kind: ChangeKind::Modified,
        lines: None,
        failed: false,
        change_refs: Vec::new(),
    };
    diff.set_files(vec![
        file(root.join("a.rs")),
        file(root.with_file_name("diff-other").join("b.rs")),
    ]);
    h.app.overlay = Overlay::Diff(Box::new(diff));
    h.ctrl(KeyCode::Right);
    assert!(
        matches!(&h.app.overlay, Overlay::Diff(diff) if diff.location == DiffLocation::Inside && diff.matching_indices() == [0])
    );
    h.press(KeyCode::Right);
    h.render_text(60, 16);
    assert!(
        matches!(&h.app.overlay, Overlay::Diff(diff) if diff.focus == crate::ui::views::split::PaneFocus::Detail)
    );
    h.ctrl(KeyCode::Right);
    h.render_text(60, 16);
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert_eq!(diff.location, DiffLocation::Outside);
    assert_eq!(diff.matching_indices(), [1]);
    let all = diff.tabs[0].0;
    assert!(h.app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: all.x + 1,
        row: all.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(
        matches!(&h.app.overlay, Overlay::Diff(diff) if diff.location == DiffLocation::All && diff.matching_indices() == [0, 1])
    );
    h.press(KeyCode::Esc);
    h.type_text("b.rs");
    assert!(matches!(&h.app.overlay, Overlay::Diff(diff) if diff.matching_indices() == [1]));
    h.finish().await;
}

#[tokio::test]
async fn diff_tab_switch_and_file_navigation_use_in_memory_cache_until_refresh_or_close() {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    for name in ["a", "b"] {
        std::fs::write(dir.path().join(name), format!("{name} baseline\n")).unwrap();
    }
    git(dir.path(), &["add", "."]);
    git(dir.path(), &["commit", "-qm", "fixture"]);
    std::fs::write(dir.path().join("a"), "a first\n").unwrap();
    std::fs::write(dir.path().join("b"), "b first\n").unwrap();

    let mut h = Harness::opened().await;
    let target = tasks::create_session(
        &h.native.client,
        h.native.target.agent_id.clone(),
        SessionOverrides(SessionConfigPatch {
            workspace: NullablePatch::Set(WorkspaceRef {
                path: dir.path().to_str().unwrap().into(),
            }),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .session;
    h.open(&target).await;
    h.app.open_panel(Panel::Diff);
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if d.files.len() == 2 && text(d).contains("+a first")))
        .await;

    // Merely showing the list must not start any other file reads.
    assert!(matches!(&h.app.overlay, Overlay::Diff(d)
        if d.files[1].lines.is_none() && d.cached_file_count() == 1 && d.read_queries().is_empty()));
    h.press(KeyCode::Down);
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if text(d).contains("+b first")))
        .await;
    h.press(KeyCode::Up);
    h.press(KeyCode::Down);
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert_eq!(diff.current().map(|f| f.path.as_str()), Some("b"));
    assert_eq!(diff.cached_file_count(), 2);
    assert!(
        text(diff).contains("+b first"),
        "cached file hunks should render synchronously without waiting for an RPC"
    );

    // Modify disk while on Session tab to verify switching back to Git uses the in-memory cache.
    h.press(KeyCode::Tab);
    assert!(
        matches!(&h.app.overlay, Overlay::Diff(d) if d.mode == DiffMode::Session && d.is_tab_cached(DiffMode::Workspace))
    );
    h.until(
        |app| matches!(&app.overlay, Overlay::Diff(d) if d.status == "No recorded Session changes"),
    )
    .await;
    std::fs::write(dir.path().join("b"), "b edited later\n").unwrap();

    // Switching back to Git restores the cached snapshot synchronously (no Loading state, keeps selection).
    h.press(KeyCode::Tab);
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert_eq!(diff.mode, DiffMode::Workspace);
    assert!(diff.is_tab_cached(DiffMode::Session));
    assert_eq!(diff.current().map(|f| f.path.as_str()), Some("b"));
    assert_eq!(diff.files.len(), 2);
    assert!(
        text(diff).contains("+b first"),
        "tab switch back to Git must reuse the in-memory cache instead of re-fetching"
    );

    // Switching to Session again also restores synchronously from memory.
    h.press(KeyCode::Tab);
    let Overlay::Diff(diff) = &h.app.overlay else {
        unreachable!()
    };
    assert_eq!(diff.mode, DiffMode::Session);
    assert_eq!(diff.status, "No recorded Session changes");

    // Switching back to Git and pressing F5 clears the current tab cache and reloads disk edits.
    h.press(KeyCode::Tab);
    h.press(KeyCode::F(5));
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if text(d).contains("+b edited later")))
        .await;

    // Closing `/diff` drops all in-memory cache; reopening reads fresh workspace state.
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    std::fs::write(dir.path().join("b"), "b after reopen\n").unwrap();
    h.app.open_panel(Panel::Diff);
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if d.files.len() == 2 && text(d).contains("+a first")))
        .await;
    h.press(KeyCode::Down);
    h.until(|app| matches!(&app.overlay, Overlay::Diff(d) if text(d).contains("+b after reopen")))
        .await;
    h.finish().await;
}

#[tokio::test]
async fn rapid_diff_selection_queues_once_and_rejects_duplicate_completions() {
    use minicore_host_core::workspace::ChangeRef;
    use minicore_host_protocol::ToolCallRef;
    let mut h = Harness::opened().await;
    let mut diff = DiffState::default();
    let reference = ChangeRef::Tool {
        session_id: h.native.target.session_id.clone(),
        index: 0,
        tool_call: ToolCallRef {
            turn_id: "00000000000000000002".parse().unwrap(),
            tool_call_id: "fixture".parse().unwrap(),
        },
    };
    diff.set_files(
        ["a", "b", "c", "d"]
            .into_iter()
            .map(|path| DiffFile {
                path: path.into(),
                kind: ChangeKind::Modified,
                lines: None,
                failed: false,
                change_refs: vec![reference.clone()],
            })
            .collect(),
    );
    h.app.overlay = Overlay::Diff(Box::new(diff));
    let queries = |app: &crate::app::App| match &app.overlay {
        Overlay::Diff(diff) => diff.read_queries().to_vec(),
        _ => unreachable!(),
    };
    h.app.load_selected_diff();
    let a = queries(&h.app)[0];
    // New selections can use a second slot, but never start unbounded reads.
    for index in [1, 2, 3, 0] {
        if let Overlay::Diff(diff) = &mut h.app.overlay {
            diff.select(index);
        }
        h.app.load_selected_diff();
        let active = queries(&h.app);
        assert_eq!(active.len(), 2);
        assert!(active.contains(&a));
        assert!(active.iter().any(|query| query.file == 1));
    }
    let b = queries(&h.app)
        .into_iter()
        .find(|query| query.file == 1)
        .unwrap();
    h.app.on_diff_file(a, Ok(Vec::new()));
    // A is now shown; no background read may consume the second slot.
    assert_eq!(queries(&h.app), std::slice::from_ref(&b));
    if let Overlay::Diff(diff) = &mut h.app.overlay {
        diff.scroll = 7;
    }
    h.app.on_diff_file(a, Ok(Vec::new()));
    assert!(matches!(&h.app.overlay, Overlay::Diff(diff)
        if diff.scroll == 7 && diff.read_queries() == std::slice::from_ref(&b)));
    // Select D while B remains unresolved: D must start immediately, ahead of C.
    if let Overlay::Diff(diff) = &mut h.app.overlay {
        diff.select(3);
    }
    h.app.load_selected_diff();
    let d = queries(&h.app)
        .into_iter()
        .find(|query| query.file == 3)
        .unwrap();
    assert_eq!(queries(&h.app).len(), 2);
    // Ignore abandoned selections. When both slots are busy, start just
    // the current selection as soon as one slot is freed.
    if let Overlay::Diff(diff) = &mut h.app.overlay {
        diff.select(2);
    }
    h.app.load_selected_diff();
    assert_eq!(queries(&h.app).len(), 2);
    h.app.on_diff_file(d, Ok(Vec::new()));
    let c = queries(&h.app).into_iter().find(|q| q.file == 2).unwrap();
    h.app.on_diff_file(c, Ok(Vec::new()));
    assert_eq!(queries(&h.app), std::slice::from_ref(&b));
    h.app.on_diff_file(b, Ok(Vec::new()));
    assert!(queries(&h.app).is_empty());
    h.finish().await;
}
