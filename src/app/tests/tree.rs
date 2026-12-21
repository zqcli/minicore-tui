use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use minicore_host_protocol::SessionTreeRequest;

use super::harness::Harness;
use crate::{
    app::{
        Action, App, Overlay, tasks,
        tree::{RowKind, TreeFilter, TreeMode},
    },
    transcript::Block,
};

fn users(app: &App) -> Vec<&str> {
    app.resident
        .current()
        .unwrap()
        .transcript
        .blocks()
        .iter()
        .filter_map(|block| match block {
            Block::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn reply_finished(app: &App, reply: &str) -> bool {
    let blocks = app.resident.current().unwrap().transcript.blocks();
    let turn = blocks.iter().find_map(|block| match block {
        Block::Assistant {
            text,
            streaming: false,
            key,
            ..
        } if text == reply => key.turn_id(),
        _ => None,
    });
    !app.is_busy()
        && turn.is_some_and(|turn| {
            blocks
                .iter()
                .any(|block| matches!(block, Block::TurnEnd { turn_id, .. } if turn_id == turn))
        })
}

async fn complete(h: &mut Harness, prompt: &str, reply: &str) {
    h.app.composer.set_text(prompt);
    h.app.on_action(Action::Submit { follow: false });
    let call = h.next_call().await;
    call.text(reply);
    call.finish();
    h.until(|app| reply_finished(app, reply)).await;
}

async fn tree(h: &mut Harness, mode: TreeMode) {
    h.app.on_action(Action::OpenTree(mode));
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
}

fn select_row(h: &mut Harness, kind: RowKind, text: &str) {
    let Overlay::Tree(tree) = &mut h.app.overlay else {
        panic!("tree missing")
    };
    tree.list.selected = tree
        .visible
        .iter()
        .position(|&i| tree.rows[i].kind == kind && tree.rows[i].text == text)
        .unwrap();
}

#[tokio::test]
async fn selecting_a_reply_replaces_the_route_and_new_input_branches_from_it() {
    let mut h = Harness::opened().await;
    complete(&mut h, "one", "answer one").await;
    complete(&mut h, "two", "answer two").await;
    let old_epoch = h.app.resident.current().unwrap().epoch;
    tree(&mut h, TreeMode::Browse).await;
    select_row(&mut h, RowKind::Assistant, "answer one");
    h.press(KeyCode::Enter);
    h.until(|app| app.overlay.is_none() && app.resident.current().unwrap().epoch != old_epoch)
        .await;
    assert_eq!(users(&h.app), ["one"]);
    h.app.composer.set_text("alternate");
    h.app.on_action(Action::Submit { follow: false });
    let call = h.next_call().await;
    assert_eq!(
        call.users()
            .into_iter()
            .map(|message| message
                .split_once("\n\n")
                .expect("native input provenance")
                .1)
            .collect::<Vec<_>>(),
        ["one", "alternate"]
    );
    call.text("alternate answer");
    call.finish();
    h.until(|app| reply_finished(app, "alternate answer")).await;
    assert_eq!(users(&h.app), ["one", "alternate"]);
    tree(&mut h, TreeMode::Browse).await;
    let screen = h.render_text(90, 22);
    assert!(
        screen.contains("answer two") && screen.contains("alternate answer"),
        "{screen}"
    );
    select_row(&mut h, RowKind::Assistant, "answer two");
    h.press(KeyCode::Enter);
    h.until(|app| app.overlay.is_none() && users(app) == ["one", "two"])
        .await;
    h.finish().await;
}

#[tokio::test]
async fn prompt_selection_restores_exact_long_text_without_sending_or_overwriting_a_draft() {
    let mut h = Harness::opened().await;
    let prompt = format!(
        "Original full prompt 中文\n{}tail",
        "more content ".repeat(300)
    );
    complete(&mut h, &prompt, "finished").await;
    tree(&mut h, TreeMode::Browse).await;
    if let Overlay::Tree(tree) = &mut h.app.overlay {
        tree.list.selected = 1;
    }
    h.app.composer.set_text("unsent draft");
    h.press(KeyCode::Enter);
    assert_eq!(h.app.composer.text(), "unsent draft");
    assert!(matches!(&h.app.overlay, Overlay::Tree(t) if !t.pending));
    h.app.composer.set_text("");
    h.press(KeyCode::Enter);
    h.until(|app| app.overlay.is_none()).await;
    assert_eq!(h.app.composer.text(), prompt);
    assert!(users(&h.app).is_empty());
    for modifiers in [KeyModifiers::NONE, KeyModifiers::ALT, KeyModifiers::CONTROL] {
        let mut repeat = KeyEvent::new(KeyCode::Enter, modifiers);
        repeat.kind = KeyEventKind::Repeat;
        assert!(h.app.on_key(repeat).is_none());
        assert_eq!(h.app.composer.text(), prompt);
    }
    assert_eq!(
        h.app.on_key(KeyCode::Enter.into()),
        Some(Action::Submit { follow: false })
    );
    assert!(
        h.native.calls.try_recv().is_err(),
        "restoring a draft must not invoke the model"
    );
    h.finish().await;
}

#[tokio::test]
async fn repeated_enter_cannot_execute_a_palette_command_or_a_restored_command() {
    let mut h = Harness::opened().await;
    let mut repeat = KeyEvent::from(KeyCode::Enter);
    repeat.kind = KeyEventKind::Repeat;
    h.type_text("/tree");
    assert!(h.app.on_key(repeat).is_none());
    assert!(matches!(h.app.overlay, Overlay::Palette { .. }));
    h.press(KeyCode::Esc);
    h.app.composer.set_text("/tree");
    assert!(h.app.on_key(repeat).is_none());
    assert_eq!(h.app.composer.text(), "/tree");
    assert_eq!(
        h.app.on_key(KeyCode::Enter.into()),
        Some(Action::OpenTree(TreeMode::Browse))
    );
    h.finish().await;
}

#[tokio::test]
async fn reopening_history_retires_only_the_old_tree_and_ignores_its_late_prompt() {
    use crate::app::{LaunchSettings, SessionOp, tree::TreeResult};

    let mut h = Harness::opened().await;
    complete(&mut h, "original", "done").await;
    let target = h.native.target.clone();
    let opened = tasks::open(
        h.native.client.clone(),
        target.clone(),
        LaunchSettings::default(),
        None,
    )
    .await
    .unwrap();
    tree(&mut h, TreeMode::Browse).await;
    let session = h.app.resident.current().unwrap();
    let epoch = session.epoch;
    let mut source = session.identity();
    source.agent_id = minicore_host_protocol::AgentId::new().unwrap();
    let Overlay::Tree(sheet) = &mut h.app.overlay else {
        unreachable!()
    };
    let id = sheet.id;
    sheet.pending = true;
    h.app.on_op(epoch, SessionOp::HistoryReopened(Ok(opened)));
    assert!(h.app.overlay.is_none());
    assert!(!h.app.resident.is_current(epoch));
    tree(&mut h, TreeMode::Browse).await;
    let reply = || {
        Ok(TreeResult::Prompt {
            source: source.clone(),
            text: "original".into(),
        })
    };
    h.app.on_tree_changed(id, target.clone(), reply());
    assert!(h.app.composer.is_empty());
    let Overlay::Tree(sheet) = &mut h.app.overlay else {
        unreachable!()
    };
    sheet.pending = true;
    let id = sheet.id;
    h.app.on_tree_changed(id, target.clone(), reply());
    assert_eq!(h.app.composer.text(), "original");
    h.app.composer.clear();
    tree(&mut h, TreeMode::Browse).await;
    let Overlay::Tree(sheet) = &mut h.app.overlay else {
        unreachable!()
    };
    sheet.frozen.as_mut().unwrap().binding_revision += 1;
    sheet.pending = true;
    let id = sheet.id;
    h.app.on_tree_changed(id, target, reply());
    assert!(h.app.composer.is_empty());
    assert!(h.app.overlay.is_none());
    h.finish().await;
}

#[tokio::test]
async fn fork_and_duplicate_keep_independent_history_and_explicit_source_navigation() {
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    complete(&mut h, "inherited", "inherited answer").await;
    tree(&mut h, TreeMode::Fork).await;
    if let Overlay::Tree(t) = &h.app.overlay {
        assert!(t.visible.iter().any(|&i| t.rows[i].kind == RowKind::User));
    }
    h.press(KeyCode::Enter);
    h.until(|app| app.overlay.is_none() && app.resident.current().unwrap().address() != original)
        .await;
    let child = h.app.resident.current().unwrap().address();
    assert_eq!(
        h.app.resident.current().unwrap().info.tree_parent,
        Some(original.clone())
    );
    assert_eq!(users(&h.app), ["inherited"]);
    complete(&mut h, "child only", "child answer").await;
    h.app.on_action(Action::DuplicateSession);
    h.until(|app| app.overlay.is_none() && app.resident.current().unwrap().address() != child)
        .await;
    let sibling = h.app.resident.current().unwrap().address();
    assert_eq!(
        h.app.resident.current().unwrap().info.tree_parent,
        Some(original.clone())
    );
    assert_eq!(
        h.app
            .resident
            .current()
            .unwrap()
            .info
            .forked_from
            .as_ref()
            .unwrap()
            .session,
        child
    );
    assert_eq!(users(&h.app), ["inherited", "child only"]);
    tree(&mut h, TreeMode::Browse).await;
    h.press(KeyCode::Char('g'));
    h.until(|app| app.overlay.is_none() && app.resident.current().unwrap().address() == child)
        .await;
    assert_eq!(users(&h.app), ["inherited", "child only"]);
    h.open(&sibling).await;
    h.native
        .client
        .session(&child.session_id)
        .delete(
            minicore_host_protocol::BindingExpectation::Current {},
            tasks::operation_id().unwrap(),
            true,
            tasks::options(),
        )
        .await
        .unwrap();
    tree(&mut h, TreeMode::Browse).await;
    h.press(KeyCode::Char('g'));
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if t.error.is_some() && !t.pending))
        .await;
    assert_eq!(h.app.resident.current().unwrap().address(), sibling);
    h.press(KeyCode::Esc);
    complete(&mut h, "still usable", "yes").await;
    let native_tree = h
        .native
        .client
        .session(original.session_id)
        .tree(SessionTreeRequest::default(), tasks::options())
        .await
        .unwrap();
    assert_eq!(
        native_tree
            .data
            .nodes
            .iter()
            .filter_map(|row| row.preview.as_deref())
            .collect::<Vec<_>>(),
        ["inherited", "inherited answer"],
        "copy execution must not change source history"
    );
    h.finish().await;
}

#[tokio::test]
async fn late_branch_result_stays_on_its_original_session_after_navigation() {
    use crate::app::Msg;
    use crate::testing::real_bounded;
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    let other = h.another_session().await;
    complete(&mut h, "one", "answer one").await;
    complete(&mut h, "two", "answer two").await;
    tree(&mut h, TreeMode::Browse).await;
    select_row(&mut h, RowKind::Assistant, "answer one");
    h.press(KeyCode::Enter);
    let result = real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if matches!(&msg, Msg::TreeChanged { .. }) {
                break msg;
            }
            h.app.on_msg(msg);
        }
    })
    .await;
    h.open(&other).await;
    h.app.composer.set_text("keep this unrelated draft");
    h.app.on_msg(result);
    assert_eq!(h.app.resident.current().unwrap().address(), other);
    assert_eq!(h.app.composer.text(), "keep this unrelated draft");
    h.open(&original).await;
    assert_eq!(users(&h.app), ["one"]);
    h.finish().await;
}

#[tokio::test]
async fn history_opens_at_current_page_and_reads_neighbors_only_on_navigation() {
    let mut h = Harness::opened().await;
    for n in 1..=51 {
        complete(&mut h, &format!("prompt {n}"), &format!("answer {n}")).await;
    }
    tree(&mut h, TreeMode::Browse).await;
    let Overlay::Tree(page) = &mut h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(
        (page.start_offset, page.turn_count, page.rows.len()),
        (52, 50, 50)
    );
    assert_eq!(page.current().unwrap().text, "answer 51");
    assert_eq!(page.next_offset, None);
    page.list.selected = 0;
    h.press(KeyCode::Up);
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
    let Overlay::Tree(page) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(
        (page.start_offset, page.turn_count, page.rows.len()),
        (2, 50, 50)
    );
    assert_eq!(page.current().unwrap().text, "answer 26");
    assert_eq!(page.next_offset, Some(52));
    let request_id = page.id;
    h.press(KeyCode::Char('/'));
    h.type_text("answer 51");
    let Overlay::Tree(page) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(
        page.id, request_id,
        "page-local filtering must not start any history read"
    );
    assert!(page.visible.is_empty());
    assert!(h.render_text(90, 22).contains("Filter this page"));
    h.press(KeyCode::Esc);
    h.press(KeyCode::Right);
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
    let Overlay::Tree(page) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!((page.start_offset, page.turn_count), (52, 50));
    assert_eq!(page.current().unwrap().text, "prompt 27");
    h.press(KeyCode::Char('c'));
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
    let Overlay::Tree(page) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(page.current().unwrap().text, "answer 51");
    h.press(KeyCode::Home);
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
    let Overlay::Tree(page) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(
        (page.start_offset, page.turn_count, page.rows.len()),
        (0, 50, 51)
    );
    assert_eq!(page.current().unwrap().kind, RowKind::Root);
    h.finish().await;
}

#[tokio::test]
async fn stale_older_reply_after_external_branch_switch_is_rejected() {
    use crate::app::{Msg, SessionOp};
    use minicore_host_protocol::SessionTreeSelectRequest;

    let mut h = Harness::opened().await;
    for n in 1..=22 {
        complete(
            &mut h,
            &format!("old prompt {n}"),
            &format!("old answer {n}"),
        )
        .await;
    }
    h.until(|app| {
        let s = app.resident.current().unwrap();
        s.history_upper_bound == 66 && !s.history_gate.loading
    })
    .await;
    let target = h.native.target.clone();
    let client = h.native.client.session(&target.session_id);
    let tree = client
        .tree(SessionTreeRequest::default(), tasks::options())
        .await
        .unwrap();
    let turn1 = tree
        .data
        .nodes
        .iter()
        .find(|node| node.preview.as_deref() == Some("old answer 1"))
        .unwrap()
        .anchor
        .clone();

    // Reopening uses the normal production 60-record tail and an older-page cursor.
    h.app.resident.remove(&target);
    h.open(&target).await;
    let epoch = h.app.resident.current().unwrap().epoch;
    assert_eq!(h.app.resident.current().unwrap().history.lower_bound, 6);
    h.app.on_action(Action::LoadOlder);
    // Hold the actual completed native read to deterministically model its delivery
    // being delayed behind a subsequent history refresh.
    let delayed_older = crate::testing::real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if matches!(&msg, Msg::Session(e, op) if *e == epoch && matches!(op.as_ref(), SessionOp::Older { .. })) {
                break msg;
            }
            h.app.on_msg(msg);
        }
    }).await;

    client
        .tree_select(
            SessionTreeSelectRequest {
                binding: minicore_host_protocol::BindingExpectation::Current {},
                anchor: Some(turn1),
                edit_prompt: false,
            },
            tasks::options(),
        )
        .await
        .unwrap();
    h.app.composer.set_text("Keep this draft during refresh");
    h.app.refresh_history(epoch);
    let reopened = crate::testing::real_bounded(async {
        loop {
            let msg = h.messages.recv().await.unwrap();
            if matches!(&msg, Msg::Session(e, op) if *e == epoch && matches!(op.as_ref(), SessionOp::HistoryReopened(_))) {
                break msg;
            }
            h.app.on_msg(msg);
        }
    }).await;
    // A passive refresh of A must not cancel an in-flight navigation to B.
    let other = h.another_session().await;
    h.until(|app| app.sessions().any(|row| row.id == other.session_id))
        .await;
    h.app.open_sessions_sidebar();
    h.app.sessions_sidebar_mut().unwrap().selected_target = Some(other.clone());
    h.app.request_session_open(other.clone());
    h.app.on_msg(reopened);
    assert!(h.app.nav.loading_session);
    assert_eq!(
        h.app.nav.opening_target.as_ref().map(|(_, target)| target),
        Some(&other)
    );
    assert_eq!(h.app.composer.text(), "Keep this draft during refresh");
    assert_eq!(
        h.app.sessions_sidebar().unwrap().selected_target.as_ref(),
        Some(&other)
    );
    assert_ne!(h.app.resident.current().unwrap().epoch, epoch);
    assert_eq!(users(&h.app), ["old prompt 1"]);
    h.app.on_msg(delayed_older);
    assert_eq!(
        users(&h.app),
        ["old prompt 1"],
        "a successful old-branch page must not repopulate the new branch"
    );
    assert_eq!(h.app.resident.current().unwrap().history.upper_bound, 3);
    h.until(|app| app.resident.current().is_some_and(|s| s.address() == other))
        .await;
    assert_eq!(
        h.app.resident.find(&target).unwrap().draft.text(),
        "Keep this draft during refresh"
    );
    h.finish().await;
}

#[tokio::test]
async fn tree_sheet_mouse_clicks_filter_tabs_and_drags_scrollbar_without_confirming() {
    let mut h = Harness::opened().await;
    for n in 1..=10 {
        complete(&mut h, &format!("prompt {n}"), &format!("answer {n}")).await;
    }
    tree(&mut h, TreeMode::Browse).await;

    let left_down = |column, row| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let left_drag = |column, row| MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let left_up = |column, row| MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    let tab_rect = |app: &App, target_id: usize| {
        app.hits
            .sheet_hit
            .tabs
            .iter()
            .find(|&&(_, id)| id == target_id)
            .unwrap()
            .0
    };

    h.screen(90, 22);
    let filter_rect = h.app.hits.sheet_hit.filter.unwrap();
    assert!(!h.app.hits.sheet_hit.contains(2, 0));
    h.app.view.press = None;
    assert!(!h.app.on_mouse(left_down(2, 0)));
    assert!(!h.app.on_mouse(left_drag(3, 0)));
    assert!(!h.app.on_mouse(left_up(3, 0)));
    assert!(h.app.view.press.is_none());
    assert!(h.app.view.selection.is_none());
    assert_eq!(h.app.hits.sheet_hit.tabs.len(), 3);
    assert!(
        h.app.hits.sheet_hit.scrollbar.is_some(),
        "overflowing tree sheet should expose a scrollbar hit rect"
    );

    // 1. Left-clicking the filter bar focuses in-page filtering.
    assert!(h.app.on_mouse(left_down(filter_rect.x + 1, filter_rect.y)));
    assert!(matches!(&h.app.overlay, Overlay::Tree(t) if t.filtering));
    h.press(KeyCode::Esc);
    assert!(matches!(&h.app.overlay, Overlay::Tree(t) if !t.filtering));

    // 2. Left-clicking the User and Replies view tabs switches filters.
    h.screen(90, 22);
    let user_tab = tab_rect(&h.app, 1);
    assert!(h.app.on_mouse(left_down(user_tab.x + 1, user_tab.y)));
    let Overlay::Tree(t) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(t.view_filter, TreeFilter::User);
    assert!(
        t.visible
            .iter()
            .all(|&i| t.rows[i].kind != RowKind::Assistant)
    );

    h.screen(90, 22);
    let replies_tab = tab_rect(&h.app, 2);
    assert!(h.app.on_mouse(left_down(replies_tab.x + 1, replies_tab.y)));
    let Overlay::Tree(t) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(t.view_filter, TreeFilter::Replies);
    assert!(t.visible.iter().all(|&i| t.rows[i].kind != RowKind::User));

    h.screen(90, 22);
    let all_tab = tab_rect(&h.app, 0);
    assert!(h.app.on_mouse(left_down(all_tab.x + 1, all_tab.y)));
    if let Overlay::Tree(t) = &mut h.app.overlay {
        assert_eq!(t.view_filter, TreeFilter::All);
        t.list.selected = 0;
    }

    // 3. Clicking the bottom of the scrollbar track and dragging moves selection
    // proportionally and never triggers double-click row confirmation.
    h.screen(90, 22);
    let sb = h.app.hits.sheet_hit.scrollbar.unwrap();
    assert!(sb.height >= 3, "expected multi-row scrollbar: {sb:?}");
    let total = match &h.app.overlay {
        Overlay::Tree(t) => t.visible.len(),
        _ => panic!("tree missing"),
    };
    let bottom_y = sb.bottom() - 1;
    let mid_y = sb.y + sb.height / 2;
    let top_y = sb.y;

    assert!(h.app.on_mouse(left_down(sb.x, bottom_y)));
    assert!(h.app.hits.sheet_scrollbar_dragging);
    let Overlay::Tree(t) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert!(!t.pending);
    assert_eq!(t.list.selected, total - 1);

    assert!(h.app.on_mouse(left_drag(sb.x, mid_y)));
    let Overlay::Tree(t) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert!(!t.pending);
    assert!(t.list.selected > 0 && t.list.selected < total - 1);

    assert!(h.app.on_mouse(left_drag(sb.x, top_y)));
    let Overlay::Tree(t) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert!(!t.pending);
    assert_eq!(t.list.selected, 0);

    assert!(h.app.on_mouse(left_up(sb.x, top_y)));
    assert!(!h.app.hits.sheet_scrollbar_dragging);

    // Rapidly clicking the scrollbar track twice must never trigger choose_tree_row.
    for _ in 0..2 {
        assert!(h.app.on_mouse(left_down(sb.x, bottom_y)));
        assert!(h.app.on_mouse(left_up(sb.x, bottom_y)));
    }
    assert!(h.app.hits.sheet_click.is_none());
    let Overlay::Tree(t) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert!(!t.pending);
    assert_eq!(t.list.selected, total - 1);

    h.finish().await;
}

#[tokio::test]
async fn slash_tree_shows_failed_input_and_can_fork_it_as_an_unsent_draft() {
    let mut h = Harness::opened().await;
    complete(&mut h, "base question", "base answer").await;
    h.submit_call("continue after failure")
        .await
        .fail("test provider failure");
    h.until(|app| !app.is_busy() && users(app) == ["base question", "continue after failure"])
        .await;

    h.type_text("/tree");
    h.press(KeyCode::Enter);
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
    let screen = h.render_text(90, 24);
    assert!(screen.contains("continue after failure"), "{screen}");
    assert!(screen.contains("failed:"), "{screen}");

    let original = h.native.target.clone();
    select_row(&mut h, RowKind::User, "continue after failure");
    h.press(KeyCode::Char('f'));
    h.until(|app| app.overlay.is_none() && app.resident.current().unwrap().address() != original)
        .await;
    assert_eq!(users(&h.app), ["base question"]);
    assert_eq!(h.app.composer.text(), "continue after failure");
    assert!(h.native.calls.try_recv().is_err());
    h.finish().await;
}

#[tokio::test]
async fn tree_fork_before_saved_tool_result_shows_interrupted_without_running_again() {
    use crate::transcript::ToolState;

    let mut h = Harness::with_agent_tool().await;
    let call = h.submit_call("check team").await;
    call.text("Checking now");
    call.tool(
        "inspect",
        serde_json::json!({"action":"inspect","target":"team"}),
    );
    let next = h.next_call().await;
    next.text("Check complete");
    next.finish();
    h.until(|app| reply_finished(app, "Check complete")).await;

    tree(&mut h, TreeMode::Browse).await;
    select_row(&mut h, RowKind::Assistant, "Checking now");
    let source = h.native.target.clone();
    h.press(KeyCode::Char('f'));
    h.until(|app| app.overlay.is_none() && app.resident.current().unwrap().address() != source)
        .await;

    let session = h.app.resident.current().unwrap();
    assert_eq!(
        session.transcript.tool_calls().next().unwrap().state,
        ToolState::Interrupted
    );
    assert!(!session.is_busy());
    let screen = h.render_text(90, 24);
    assert!(screen.contains("Interrupted"), "{screen}");
    assert!(!screen.contains("Worked"), "{screen}");
    assert!(h.native.calls.try_recv().is_err());
    h.finish().await;
}
