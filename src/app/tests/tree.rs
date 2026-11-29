use crossterm::event::KeyCode;
use minicore_host_protocol::{SessionDeleteRequest, SessionTreeRequest};

use super::harness::Harness;
use crate::{
    app::{
        Action, App, Overlay, tasks,
        tree::{RowKind, TreeMode},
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
    tree.selected = tree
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
        tree.selected = 1;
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
    assert!(
        h.native.calls.try_recv().is_err(),
        "restoring a draft must not invoke the model"
    );
    h.finish().await;
}

#[tokio::test]
async fn fork_and_duplicate_keep_independent_history_and_explicit_source_navigation() {
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    complete(&mut h, "inherited", "inherited answer").await;
    tree(&mut h, TreeMode::Fork).await;
    if let Overlay::Tree(t) = &h.app.overlay {
        assert!(t.visible.iter().all(|&i| t.rows[i].kind != RowKind::User));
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
        .session(child.clone())
        .delete(
            SessionDeleteRequest {
                operation_id: tasks::operation_id().unwrap(),
                close: true,
            },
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
        .session(original)
        .tree(SessionTreeRequest::default(), tasks::options())
        .await
        .unwrap();
    assert_eq!(
        native_tree.data.nodes.len(),
        1,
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
        (1, 50, 100)
    );
    assert_eq!(page.current().unwrap().text, "answer 51");
    assert_eq!(page.next_offset, None);
    page.selected = 0;
    h.press(KeyCode::Up);
    h.until(|app| matches!(&app.overlay, Overlay::Tree(t) if !t.loading))
        .await;
    let Overlay::Tree(page) = &h.app.overlay else {
        panic!("tree missing")
    };
    assert_eq!(
        (page.start_offset, page.turn_count, page.rows.len()),
        (0, 1, 3)
    );
    assert_eq!(page.current().unwrap().text, "answer 1");
    assert_eq!(page.next_offset, Some(1));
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
    assert_eq!((page.start_offset, page.turn_count), (1, 50));
    assert_eq!(page.current().unwrap().text, "prompt 2");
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
        (0, 50, 101)
    );
    assert_eq!(page.current().unwrap().kind, RowKind::Root);
    h.finish().await;
}
