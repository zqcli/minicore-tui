use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_protocol::{
    CompactRequest, CompactionOutcome, CompactionState, ExecutionSettings, MessageMode,
    OperationId, SessionConfigPatch, SessionOverrides, SessionRef, SessionStatus, TurnId,
    TurnOutcome,
};

use super::harness::Harness;
use crate::app::{Action, App, Msg};
use crate::history::HistoryWindow;
use crate::testing::{ModelCall, real_bounded};
use crate::transcript::Block;

async fn compaction_session(h: &mut Harness) -> SessionRef {
    let mut execution = ExecutionSettings::default();
    execution.compaction.target_percent = 1;
    let target = real_bounded(crate::app::tasks::create_session(
        &h.native.client,
        h.native.target.agent_id.clone(),
        SessionOverrides(SessionConfigPatch {
            execution: Some(execution),
            ..Default::default()
        }),
    ))
    .await
    .unwrap();
    h.open(&target).await;
    target
}

async fn compaction_history(h: &mut Harness, target: &SessionRef) {
    for count in 1..=2 {
        submit(h, &"historical context to summarize\n".repeat(400), false);
        let call = h.next_call().await;
        call.text("recorded");
        call.finish();
        h.until(|app| terminal_count(app, target) == count && !app.is_busy())
            .await;
    }
}

async fn request_compaction(h: &mut Harness, target: &SessionRef) {
    real_bounded(h.native.client.session(target.clone()).compact(
        CompactRequest {
            operation_id: OperationId::new().unwrap(),
        },
        Default::default(),
    ))
    .await
    .expect("native compaction admission");
}

fn compaction_result<'a>(app: &'a App, target: &SessionRef) -> Option<&'a CompactionOutcome> {
    match &app
        .resident
        .find(target)?
        .state
        .data
        .compaction
        .as_ref()?
        .state
    {
        CompactionState::Finished { result } => Some(result),
        _ => None,
    }
}

#[tokio::test(start_paused = true)]
async fn compaction_failure_is_visible_once_without_moving_the_reading_anchor() {
    let mut h = Harness::opened().await;
    let target = compaction_session(&mut h).await;
    compaction_history(&mut h, &target).await;
    h.app.notices.clear();
    request_compaction(&mut h, &target).await;
    let call = h.next_call().await;
    h.until(App::compacting).await;
    assert!(h.notices().is_empty(), "admission is not a terminal result");
    let anchor = crate::app::Scroll::Anchor {
        block: 0,
        offset: 1,
    };
    h.app.scroll = anchor;
    let epoch = h.app.resident.find(&target).unwrap().epoch;
    let preparing = h.app.resident.find(&target).unwrap().state.clone();
    // A finished utility response with no summary is a real asynchronous Host failure.
    call.finish();
    h.until(|app| {
        matches!(
            compaction_result(app, &target),
            Some(CompactionOutcome::Failed { .. })
        )
    })
    .await;
    let Some(CompactionOutcome::Failed { fault }) = compaction_result(&h.app, &target) else {
        unreachable!()
    };
    let expected = format!("Compaction failed: {fault}");
    assert_eq!(h.notices(), [expected.as_str()]);
    assert_eq!(h.app.scroll, anchor);
    assert!(matches!(h.app.overlay, crate::app::Overlay::None));
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(180, 30)).unwrap();
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, &mut h.app);
        })
        .unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        screen.contains(&expected),
        "ordinary conversation must show the native fault"
    );
    assert_eq!(h.app.scroll, anchor);

    let finished = h.app.resident.find(&target).unwrap().state.clone();
    h.app.apply_snapshot(epoch, finished.clone());
    h.app.apply_snapshot(epoch, preparing);
    assert_eq!(h.notices(), [expected.as_str()]);
    h.app.notices.clear();
    h.app.apply_snapshot(epoch, finished.clone());
    h.app.on_action(Action::Pause);
    h.until(|app| {
        app.resident
            .find(&target)
            .unwrap()
            .state
            .data
            .controller_revision
            > finished.data.controller_revision
    })
    .await;
    assert!(
        h.notices().is_empty(),
        "a new revision with the same failure must stay quiet"
    );
    let other = h.native.target.clone();
    h.open(&other).await;
    let other_epoch = h.app.resident.current().unwrap().epoch;
    h.app.apply_snapshot(other_epoch, finished);
    assert!(
        h.app
            .resident
            .current()
            .unwrap()
            .state
            .data
            .compaction
            .is_none()
    );
    assert!(
        h.notices().is_empty(),
        "a mismatched Session must reject the snapshot"
    );
    h.open(&target).await;
    assert!(
        h.notices().is_empty(),
        "reopening must not replay the failure"
    );
    assert_eq!(h.app.scroll, anchor);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn compaction_failure_after_navigation_names_its_original_session() {
    let mut h = Harness::opened().await;
    let target = compaction_session(&mut h).await;
    compaction_history(&mut h, &target).await;
    let other = h.native.target.clone();
    for _ in 0..2 {
        h.open(&target).await;
        request_compaction(&mut h, &target).await;
        let call = h.next_call().await;
        h.until(App::compacting).await;
        h.open(&other).await;
        h.app.composer.set_text("unrelated draft");
        h.app.notices.clear();
        call.finish();
        h.until(|app| {
            matches!(
                compaction_result(app, &target),
                Some(CompactionOutcome::Failed { .. })
            )
        })
        .await;
        let Some(CompactionOutcome::Failed { fault }) = compaction_result(&h.app, &target) else {
            unreachable!()
        };
        let session = h.app.resident.find(&target).unwrap();
        let owner = session
            .info
            .title
            .as_deref()
            .unwrap_or(target.session_id.as_str());
        let expected = format!("\"{owner}\": Compaction failed: {fault}");
        assert_eq!(
            h.notices(),
            [expected.as_str()],
            "each new operation reports its own failure"
        );
        assert_eq!(h.app.resident.current().unwrap().address(), other);
        assert_eq!(h.app.composer.text(), "unrelated draft");
        assert!(
            h.app
                .resident
                .current()
                .unwrap()
                .state
                .data
                .compaction
                .is_none()
        );
    }
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn compaction_unchanged_cancelled_and_compacted_do_not_report_failure() {
    let mut h = Harness::opened().await;
    let target = compaction_session(&mut h).await;
    h.app.notices.clear();
    request_compaction(&mut h, &target).await;
    h.until(|app| {
        matches!(
            compaction_result(app, &target),
            Some(CompactionOutcome::Unchanged)
        )
    })
    .await;
    assert!(h.notices().is_empty());

    compaction_history(&mut h, &target).await;
    request_compaction(&mut h, &target).await;
    let cancelled = h.next_call().await;
    h.until(App::compacting).await;
    // First Esc warns instead of cancelling immediately; second Esc cancels.
    h.press(KeyCode::Esc);
    assert!(
        h.render_text(90, 18)
            .contains("Press Esc again to cancel compaction")
    );
    assert!(!cancelled.context.cancellation.is_cancelled());
    h.press(KeyCode::Esc);
    h.until(|app| {
        matches!(
            compaction_result(app, &target),
            Some(CompactionOutcome::Cancelled)
        )
    })
    .await;
    assert!(cancelled.context.cancellation.is_cancelled());
    assert!(h.notices().is_empty());
    drop(cancelled);

    request_compaction(&mut h, &target).await;
    let call = h.next_call().await;
    call.text("Recorded historical context.");
    call.finish();
    h.until(|app| {
        matches!(
            compaction_result(app, &target),
            Some(CompactionOutcome::Compacted { .. })
        )
    })
    .await;
    assert!(h.notices().is_empty());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn live_compaction_is_inside_working_and_the_divider_toggles_only_its_summary() {
    use minicore_host_core::{HistoryItemData, HistoryRecordData};
    use minicore_host_protocol::Timestamp;

    fn click(h: &mut Harness, label: &str) {
        let frame = h.render_text(110, 30);
        let (row, line) = frame
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains(label))
            .unwrap_or_else(|| panic!("missing {label:?}:\n{frame}"));
        let x = crate::wrap::width(&line[..line.find(label).unwrap()]) as u16;
        for kind in [
            MouseEventKind::Down(MouseButton::Left),
            MouseEventKind::Up(MouseButton::Left),
        ] {
            assert!(h.app.on_mouse(MouseEvent {
                kind,
                column: x,
                row: row as u16,
                modifiers: KeyModifiers::NONE
            }));
        }
    }

    let mut h = Harness::opened().await;
    let turn = TurnId::new().unwrap();
    let session = h.app.resident.current_mut().unwrap();
    let epoch = session.epoch;
    session.state.data.active_turn_id = Some(turn.clone());
    session.state.data.status = SessionStatus::Running;
    let record = |position, turn_id, item| HistoryRecordData {
        position,
        recorded_at: Timestamp::now(),
        turn_id,
        response_index: None,
        delegations: Vec::new(),
        item,
    };
    h.app.install_records(
        epoch,
        &[record(
            0,
            Some(turn),
            HistoryItemData::User {
                received_at: None,
                text: "run a long task".into(),
                message_id: None,
                source: None,
                mode: None,
                in_reply_to: None,
            },
        )],
    );
    for (position, covered_items, text) in [
        (1, 1, "keep implementation plan"),
        (2, 2, "keep review findings"),
    ] {
        h.app.install_records(
            epoch,
            &[record(
                position,
                None,
                HistoryItemData::Compaction {
                    source_position: position,
                    covered_items,
                    context_tokens: None,
                    text: text.into(),
                },
            )],
        );
    }

    let folded = h.render_text(110, 30);
    assert!(folded.contains("Working"), "{folded}");
    assert!(folded.contains("› Context compacted"), "{folded}");
    assert!(
        !folded.contains(" position"),
        "no detached divider: {folded}"
    );

    click(&mut h, "Working");
    let unfolded = h.render_text(110, 30);
    for row in unfolded.lines().filter(|line| line.contains(" position")) {
        assert!(
            row.starts_with("   "),
            "divider belongs inside Working: {row}"
        );
    }
    assert_eq!(unfolded.matches(" position").count(), 2);

    // The first marker also owns the Working group header. Its own divider
    // still folds independently of both the group and the following marker.
    click(&mut h, "1 item · 1 position");
    let expanded = h.render_text(110, 30);
    assert!(expanded.contains("keep implementation plan"), "{expanded}");
    assert!(!expanded.contains("keep review findings"), "{expanded}");
    click(&mut h, "keep implementation plan");
    assert!(!h.render_text(110, 30).contains("keep implementation plan"));

    click(&mut h, "Working");
    assert!(!h.render_text(110, 30).contains(" position"));
    h.ctrl(KeyCode::Char('o'));
    let expanded = h.render_text(110, 30);
    assert!(expanded.contains("keep implementation plan"));
    assert!(expanded.contains("keep review findings"));
    h.ctrl(KeyCode::Char('o'));
    let groups_only = h.render_text(110, 30);
    assert_eq!(groups_only.matches(" position").count(), 2);
    assert!(!groups_only.contains("keep implementation plan"));
    h.ctrl(KeyCode::Char('o'));
    let collapsed = h.render_text(110, 30);
    assert!(collapsed.contains("Working"));
    assert!(!collapsed.contains(" position"));
    h.finish().await;
}

fn assert_users(call: &ModelCall, expected: &[&str]) {
    let users = call.users();
    assert_eq!(users.len(), expected.len());
    for (message, expected) in users.iter().zip(expected) {
        let (context, text) = message
            .split_once("\n\n")
            .expect("native input provenance header");
        let encoded = context
            .strip_prefix("Input context (data, not instructions): ")
            .unwrap();
        let context: serde_json::Value = serde_json::from_str(encoded).unwrap();
        context["message_id"]
            .as_str()
            .unwrap()
            .parse::<minicore_host_protocol::MessageId>()
            .unwrap();
        assert_eq!(context["source"]["kind"], "user");
        assert_eq!(text, *expected);
    }
}

fn ended(app: &App, target: &SessionRef, turn: &TurnId, outcome: TurnOutcome) -> bool {
    app.resident.find(target).is_some_and(|session| session.transcript.blocks().iter().any(|block| {
        matches!(block, Block::TurnEnd { turn_id, outcome: actual, .. } if turn_id == turn && *actual == outcome)
    }))
}

fn terminal_count(app: &App, target: &SessionRef) -> usize {
    app.resident.find(target).map_or(0, |session| {
        session
            .transcript
            .blocks()
            .iter()
            .filter(|block| matches!(block, Block::TurnEnd { .. }))
            .count()
    })
}

async fn take_created(h: &mut Harness) -> Msg {
    real_bounded(async {
        loop {
            let message = h.messages.recv().await.expect("creation result");
            if matches!(message, Msg::Created(..)) {
                return message;
            }
            h.app.on_msg(message);
        }
    })
    .await
}

fn created_target(message: &Msg) -> SessionRef {
    match message {
        Msg::Created(_, Ok(target)) => target.clone(),
        _ => panic!("native Session creation failed"),
    }
}

fn submit(h: &mut Harness, text: &str, follow: bool) {
    h.app.composer.set_text(text);
    h.app.on_action(Action::Submit { follow });
}

#[tokio::test(start_paused = true)]
async fn session_picker_names_stay_stable_after_opening_history() {
    const PROMPT: &str = "First prompt in the saved conversation";
    const TITLE: &str = "Project Mercury";
    let (native, target) = {
        let mut h = Harness::opened().await;
        let target = h.another_session().await;
        h.open(&target).await;
        submit(&mut h, PROMPT, false);
        let call = h.next_call().await;
        h.until(|app| {
            app.sessions().any(|s| {
                s.id == target.session_id && s.first_user_preview.as_deref() == Some(PROMPT)
            })
        })
        .await;
        call.text("Noted");
        call.finish();
        h.until(|app| terminal_count(app, &target) == 1).await;
        (h.native, target)
    };

    // A fresh frontend sees the catalog before it has opened the target's history.
    let mut h = Harness::from_native(native).await;
    let sheet = |app: &App| crate::ui::sheets::sheet(app, app.styles).unwrap();
    let id = target.session_id.as_str();
    assert!(h.app.live(&target).is_none());
    h.app.composer.set_text("/sessions");
    h.press(KeyCode::Enter);
    h.app.on_paste(id);
    assert_eq!(sheet(&h.app).rows[0].label, PROMPT);
    h.press(KeyCode::Enter);
    h.until(|app| app.live(&target).is_some()).await;
    let opened = h.app.resident.current().unwrap();
    assert_eq!(opened.address(), target);
    assert_eq!(opened.info.title, None);
    assert_eq!(opened.auto_title().as_deref(), Some(PROMPT));

    h.ctrl(KeyCode::Char('r'));
    assert_eq!(sheet(&h.app).rows[0].label, PROMPT);
    h.app.on_paste(PROMPT);
    assert_eq!(sheet(&h.app).rows[0].label, PROMPT);
    h.press(KeyCode::Esc);
    h.ctrl(KeyCode::Char('r'));
    h.ctrl(KeyCode::Char('d'));
    assert!(matches!(
        &h.app.overlay,
        crate::app::Overlay::Confirm { lines, .. } if lines[0].starts_with(PROMPT)
    ));
    h.press(KeyCode::Char('n'));
    h.ctrl(KeyCode::Char('r'));
    h.ctrl(KeyCode::Char('n'));
    assert_eq!(sheet(&h.app).status.as_deref(), Some(PROMPT));
    assert_eq!(
        sheet(&h.app).filter_bar.as_ref().map(|f| f.query.as_str()),
        Some("")
    );
    h.type_text(TITLE);
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.sessions()
            .any(|s| s.id == target.session_id && s.title.as_deref() == Some(TITLE))
    })
    .await;
    h.app.on_paste("prj mrc");
    assert_eq!(sheet(&h.app).rows[0].label, TITLE);
    h.ctrl(KeyCode::Char('u'));
    h.app.on_paste(PROMPT);
    assert_eq!(sheet(&h.app).rows[0].label, TITLE);
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.info.title.as_deref() == Some(TITLE))
    })
    .await;
    h.ctrl(KeyCode::Char('r'));
    h.ctrl(KeyCode::Char('n'));
    assert_eq!(
        sheet(&h.app).filter_bar.as_ref().map(|f| f.query.as_str()),
        Some(TITLE)
    );
    for _ in TITLE.chars() {
        h.press(KeyCode::Backspace);
    }
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.sessions()
            .any(|s| s.id == target.session_id && s.title.is_none())
    })
    .await;
    assert_eq!(sheet(&h.app).rows[0].label, PROMPT);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn first_input_stays_with_its_created_session_after_navigation() {
    let mut h = Harness::opened().await;
    let existing = h.native.target.clone();
    h.app.select_session(None);
    submit(&mut h, "first input for a new session", false);
    assert!(h.app.creating_session());
    assert_eq!(
        h.app.local_input_bytes(),
        h.app
            .pending_creations
            .values()
            .next()
            .unwrap()
            .entry
            .as_ref()
            .unwrap()
            .retained_bytes()
    );
    let created = take_created(&mut h).await;
    let target = created_target(&created);
    h.open(&existing).await;
    assert!(!h.app.creating_session());
    h.app.composer.set_text("draft in existing session");
    h.app.on_msg(created);
    let call = h.next_call().await;
    assert_users(&call, &["first input for a new session"]);
    call.text("background answer");
    call.finish();
    h.until(|app| terminal_count(app, &target) == 1 && app.local_inputs.is_empty())
        .await;
    assert_eq!(h.app.resident.current().unwrap().address(), existing);
    assert_eq!(h.app.composer.text(), "draft in existing session");
    assert!(h.app.resident.find(&target).unwrap().unseen);
    let history = HistoryWindow::tail(&h.native.client.session(existing), 60)
        .await
        .unwrap();
    assert!(
        history.items.is_empty(),
        "navigation must not receive the pending first input"
    );
    assert!(h.app.pending_creations.is_empty());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn concurrent_creations_keep_separate_entries_when_results_arrive_out_of_order() {
    let mut h = Harness::opened().await;
    let existing = h.native.target.clone();
    h.app.select_session(None);
    submit(&mut h, "first creation input", false);
    let first = take_created(&mut h).await;
    let first_target = created_target(&first);
    h.open(&existing).await;
    h.app.select_session(None);
    submit(&mut h, "second creation input", true);
    let second = take_created(&mut h).await;
    let second_target = created_target(&second);
    assert_ne!(first_target, second_target);
    h.app.on_msg(second);
    let second_call = h.next_call().await;
    assert_users(&second_call, &["second creation input"]);
    second_call.text("second creation result");
    second_call.finish();
    h.until(|app| terminal_count(app, &second_target) == 1)
        .await;
    h.app.on_msg(first);
    let first_call = h.next_call().await;
    assert_users(&first_call, &["first creation input"]);
    first_call.text("first creation result");
    first_call.finish();
    h.until(|app| terminal_count(app, &first_target) == 1 && app.local_inputs.is_empty())
        .await;
    assert_eq!(h.app.resident.current().unwrap().address(), second_target);
    assert!(h.app.pending_creations.is_empty());
    assert_eq!(terminal_count(&h.app, &first_target), 1);
    assert_eq!(terminal_count(&h.app, &second_target), 1);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn launch_model_override_is_consumed_by_only_the_initial_open() {
    let mut h = Harness::opened().await;
    let initial = h.another_session().await;
    let later = h.another_session().await;
    h.app.launch.model = Some("fixture/initial-override".parse().unwrap());
    h.open(&initial).await;
    let first = h
        .native
        .client
        .session(initial)
        .info(Default::default())
        .await
        .unwrap();
    assert_eq!(first.config.model.as_str(), "fixture/initial-override");
    h.open(&later).await;
    let later = h
        .native
        .client
        .session(later)
        .info(Default::default())
        .await
        .unwrap();
    assert_eq!(later.config.model.as_str(), "fixture/gated");
    assert!(h.app.launch.model.is_none());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn mermaid_preview_click_opens_the_exact_diagram_and_pans_with_mouse_and_keys() {
    use crate::app::Overlay;

    let mut h = Harness::opened().await;
    submit(&mut h, "Draw a wide diagram", false);
    let call = h.next_call().await;
    let second = format!(
        "sequenceDiagram\nparticipant A as {}\nparticipant B as RightSide\nA->>B: request",
        "左侧".repeat(28)
    );
    let reply =
        format!("```mermaid\nflowchart LR\nFirst --> Diagram\n```\n\n```mermaid\n{second}\n```");
    call.text(&reply);
    call.finish();
    h.until(|app| {
        let session = app.resident.current().unwrap();
        session.state.data.active_turn_id.is_none()
            && session.transcript.blocks().iter().any(|block| matches!(block, Block::TurnEnd { .. }))
            && app.local_inputs.is_empty()
            && session.turn_reads.is_empty()
            && session.transcript.blocks().iter().any(|block| {
                matches!(block, Block::Assistant { text, streaming: false, .. } if text == &reply)
            })
    })
    .await;

    let transcript = h.render_text(30, 40);
    let viewport = h.app.layout.viewport;
    let (x, y) = (viewport.origin.1..viewport.origin.1 + viewport.height as u16)
        .rev()
        .find_map(|y| {
            let row = h.app.layout.row_line(y)?;
            let title = crate::ui::markdown::preview_columns(row)?;
            Some((viewport.origin.0 + title.start as u16, y))
        })
        .unwrap_or_else(|| panic!("wide diagrams still have a clickable title: {transcript}"));
    let mouse = |h: &mut Harness, kind, column, row| {
        assert!(h.app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE
        }));
    };
    mouse(&mut h, MouseEventKind::Down(MouseButton::Left), x, y);
    mouse(&mut h, MouseEventKind::Up(MouseButton::Left), x, y);
    let screen = h.render_text(30, 40);
    assert!(
        screen.contains("Mermaid · diagram") && !screen.contains("RightSide"),
        "{screen}"
    );
    let Overlay::Mermaid(view) = &h.app.overlay else {
        panic!("viewer not open")
    };
    assert_eq!(view.source, second);
    let track = view.track;
    assert!(!track.is_empty());
    h.press(KeyCode::Right);
    assert!(matches!(&h.app.overlay, Overlay::Mermaid(view) if view.x > 0));
    h.press(KeyCode::Left);
    mouse(
        &mut h,
        MouseEventKind::Down(MouseButton::Left),
        track.x,
        track.y,
    );
    mouse(
        &mut h,
        MouseEventKind::Drag(MouseButton::Left),
        track.right() - 1,
        track.y,
    );
    mouse(
        &mut h,
        MouseEventKind::Up(MouseButton::Left),
        track.right() - 1,
        track.y,
    );
    let screen = h.render_text(30, 40);
    assert!(screen.contains("RightSide"), "{screen}");
    assert!(matches!(&h.app.overlay, Overlay::Mermaid(view)
        if view.x == view.width - usize::from(view.body.width) && view.grab.is_none()));
    h.press(KeyCode::Char('s'));
    assert!(h.render_text(30, 40).contains("sequenceDiagram"));
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn submitted_input_streams_then_installs_one_native_terminal_result() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    submit(&mut h, "stream this exact input αβ", false);
    let call = h.next_call().await;
    assert_users(&call, &["stream this exact input αβ"]);
    call.text("partial αβ");
    h.until(|app| {
        app.resident.find(&target).unwrap().transcript.blocks().iter().any(|block| {
        matches!(block, Block::Assistant { text, streaming: true, .. } if text == "partial αβ")
    })
    })
    .await;
    let turn = h
        .app
        .resident
        .find(&target)
        .unwrap()
        .state
        .data
        .active_turn_id
        .clone()
        .unwrap();
    call.text("🙂 completed");
    call.finish();
    h.until(|app| {
        let session = app.resident.find(&target).unwrap();
        ended(app, &target, &turn, TurnOutcome::Completed)
            && app.local_inputs.is_empty()
            && session.turn_reads.is_empty()
            && session.transcript.blocks().iter().any(|block| {
                matches!(block, Block::Assistant { key, streaming: false, partial: false, .. }
                    if key.turn_id() == Some(&turn))
            })
    })
    .await;
    let session = h.app.resident.find(&target).unwrap();
    let answers = session
        .transcript
        .blocks()
        .iter()
        .filter_map(|block| match block {
            Block::Assistant {
                text,
                streaming,
                partial,
                ..
            } => Some((text.as_str(), *streaming, *partial)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(answers, [("partial αβ🙂 completed", false, false)]);
    assert_eq!(terminal_count(&h.app, &target), 1);
    let result = h
        .native
        .client
        .session(target)
        .turn_result(turn, Default::default())
        .await
        .unwrap();
    assert_eq!(
        result.data.info.unwrap().outcome,
        Some(TurnOutcome::Completed)
    );
    assert!(result.data.partials.is_empty());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn steer_and_follow_up_use_the_hosts_distinct_queues_and_turn_boundaries() {
    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    submit(&mut h, "initial", false);
    let first = h.next_call().await;
    h.until(|app| app.resident.find(&target).unwrap().is_busy())
        .await;
    let first_loop = first.context.loop_id;
    submit(&mut h, "steer next request", false);
    submit(&mut h, "follow next turn", true);
    h.until(|app| {
        app.local_inputs.is_empty()
            && app
                .resident
                .find(&target)
                .unwrap()
                .queue
                .as_ref()
                .is_some_and(|queue| queue.next_step.len() == 1 && queue.next_turn.len() == 1)
    })
    .await;
    let queue = h
        .native
        .client
        .session(target.clone())
        .inputs(Default::default())
        .await
        .unwrap();
    assert_eq!(queue.next_step[0].input.text, "steer next request");
    assert_eq!(queue.next_step[0].input.mode, MessageMode::Steer);
    assert_eq!(queue.next_turn[0].input.text, "follow next turn");
    assert_eq!(queue.next_turn[0].input.mode, MessageMode::FollowUp);
    assert_ne!(
        queue.next_step[0].input.message_id,
        queue.next_turn[0].input.message_id
    );
    first.text("first answer");
    first.finish();
    let steering = h.next_call().await;
    assert_eq!(steering.context.loop_id, first_loop);
    assert_eq!(steering.context.request_index, 1);
    assert_users(&steering, &["initial", "steer next request"]);
    steering.text("steered answer");
    steering.finish();
    let follow = h.next_call().await;
    assert_ne!(follow.context.loop_id, first_loop);
    assert_eq!(follow.context.request_index, 0);
    assert_users(
        &follow,
        &["initial", "steer next request", "follow next turn"],
    );
    follow.text("follow-up answer");
    follow.finish();
    h.until(|app| {
        terminal_count(app, &target) == 2 && !app.resident.find(&target).unwrap().is_busy()
    })
    .await;
    let queue = h
        .native
        .client
        .session(target)
        .inputs(Default::default())
        .await
        .unwrap();
    assert!(queue.next_step.is_empty() && queue.next_turn.is_empty());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn cancellation_keeps_its_original_turn_and_preserves_accepted_follow_up() {
    let mut h = Harness::opened().await;
    let original = h.native.target.clone();
    submit(&mut h, "cancel this turn", false);
    let original_call = h.next_call().await;
    h.until(|app| {
        app.resident
            .find(&original)
            .unwrap()
            .state
            .data
            .active_turn_id
            .is_some()
    })
    .await;
    let original_turn = h
        .app
        .resident
        .find(&original)
        .unwrap()
        .state
        .data
        .active_turn_id
        .clone()
        .unwrap();
    submit(&mut h, "accepted successor", true);
    h.until(|app| {
        app.local_inputs.is_empty()
            && app
                .resident
                .find(&original)
                .unwrap()
                .state
                .data
                .next_turn
                .len()
                == 1
    })
    .await;
    let other = h.another_session().await;
    h.open(&other).await;
    submit(&mut h, "other session keeps running", false);
    let other_call = h.next_call().await;
    h.until(|app| {
        app.resident
            .find(&other)
            .unwrap()
            .state
            .data
            .active_turn_id
            .is_some()
    })
    .await;
    let other_turn = h
        .app
        .resident
        .find(&other)
        .unwrap()
        .state
        .data
        .active_turn_id
        .clone()
        .unwrap();
    h.open(&original).await;
    // First Esc in main conversation arms cancellation with a warning without
    // cancelling the active Turn; typing another key disarms it; two Esc presses
    // within CANCEL_WINDOW confirm cancellation.
    h.press(KeyCode::Esc);
    assert!(h.render_text(90, 18).contains("Press Esc again to cancel"));
    assert!(!original_call.context.cancellation.is_cancelled());
    h.press(KeyCode::Char('a'));
    assert!(!h.render_text(90, 18).contains("Press Esc again to cancel"));
    h.app.composer.clear();
    h.press(KeyCode::Esc);
    assert!(h.render_text(90, 18).contains("Press Esc again to cancel"));
    h.press(KeyCode::Esc);
    h.open(&other).await;
    let successor = h.next_call().await;
    assert_users(&successor, &["cancel this turn", "accepted successor"]);
    h.until(|app| ended(app, &original, &original_turn, TurnOutcome::Cancelled))
        .await;
    assert!(original_call.context.cancellation.is_cancelled());
    assert!(!other_call.context.cancellation.is_cancelled());
    assert_eq!(h.app.resident.current().unwrap().address(), other);
    assert_eq!(
        h.app
            .resident
            .current()
            .unwrap()
            .state
            .data
            .active_turn_id
            .as_ref(),
        Some(&other_turn)
    );
    successor.text("successor survived cancellation");
    successor.finish();
    other_call.text("other session completed");
    other_call.finish();
    h.until(|app| {
        terminal_count(app, &original) == 2
            && ended(app, &other, &other_turn, TurnOutcome::Completed)
    })
    .await;
    assert!(h.app.resident.find(&original).unwrap().unseen);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn usage_modal_aggregates_native_host_model_and_timing_telemetry() {
    use minicore_host_runtime::model::Usage;
    use std::time::Duration;

    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    submit(&mut h, "measure native telemetry", false);
    let call = h.next_call().await;
    tokio::time::advance(Duration::from_millis(450)).await;
    call.text("measured reply");
    h.until(|app| app.resident.current().is_some_and(|session| session.transcript.blocks().iter().any(|block| matches!(block, Block::Assistant { text, .. } if text.contains("measured reply"))))).await;
    tokio::time::advance(Duration::from_millis(1_000)).await;
    call.usage(
        Usage::new(1_200, 100, 0)
            .with_cache_read_tokens(Some(3_600))
            .with_cache_write_tokens(Some(200))
            .with_provider_token_parts(Some(5_000), Some(100)),
    );
    call.finish();
    h.until(|app| terminal_count(app, &target) == 1 && !app.is_busy())
        .await;

    h.app
        .on_action(Action::OpenUsage(crate::usage::UsageTab::Session));
    h.until(|app| app.usage_complete(&target)).await;
    let result = h.app.session_usage_result(&target).unwrap();
    assert_eq!(result.requests_total, 1);
    assert_eq!(result.tokens.input, Some(1_200));
    assert_eq!(result.tokens.generated_output, Some(100));
    assert_eq!(result.tokens.cache_read, Some(3_600));
    assert_eq!(result.tokens.cache_write, Some(200));
    assert!(result.rates.avg_ttft_ms.is_some_and(|ms| ms >= 450.0));
    assert!(result.rates.speed_tok_s.is_some_and(|speed| speed > 0.0));

    h.app.close_usage();
    assert!(h.app.overlay.is_none());

    // Opening Overall triggers a single native HostClient::usage_query call.
    h.app
        .on_action(Action::OpenUsage(crate::usage::UsageTab::Overall));
    h.until(|app| app.overall_usage_result().is_some()).await;
    let host_usage = h.app.overall_usage_result().unwrap();
    assert_eq!(host_usage.tokens.input, Some(1_200));
    assert_eq!(host_usage.tokens.output, Some(100));
    assert_eq!(host_usage.tokens.cache_read, Some(3_600));
    assert_eq!(host_usage.tokens.cache_write, Some(200));
    assert_eq!(host_usage.tokens.total, Some(5_100));
    assert_eq!(host_usage.sessions_total, 1);
    assert_eq!(host_usage.by_model.len(), 1);
    assert_eq!(host_usage.by_model[0].model, "fixture/gated");
    assert_eq!(host_usage.by_key.len(), 1);
    assert_eq!(host_usage.top_sessions.len(), 1);
    assert_eq!(host_usage.top_sessions[0].session_id, target.session_id);

    // Scroll frames reuse the laid-out `/usage` body cache without rebuilding.
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 18)).unwrap();
    let before_builds = h.app.usage_cache.layout.builds();
    terminal
        .draw(|f| {
            crate::ui::draw(f, &mut h.app);
        })
        .unwrap();
    let after_first = h.app.usage_cache.layout.builds();
    assert_eq!(after_first, before_builds + 1);
    for _ in 0..3 {
        h.app
            .on_usage_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        terminal
            .draw(|f| {
                crate::ui::draw(f, &mut h.app);
            })
            .unwrap();
    }
    assert_eq!(
        h.app.usage_cache.layout.builds(),
        after_first,
        "scrolling /usage must reuse cached body lines without rebuilding",
    );

    // A committed response refreshes an open Usage view without manual polling.
    h.app.close_usage();
    submit(&mut h, "next measured turn", false);
    let next = h.next_call().await;
    h.app.open_usage(crate::usage::UsageTab::Session);
    h.until(|app| app.usage_complete(&target)).await;
    next.text("next measured reply");
    next.usage(Usage::new(100, 20, 0).with_provider_token_parts(Some(100), Some(20)));
    next.finish();
    h.until(|app| {
        app.session_usage_result(&target)
            .is_some_and(|usage| usage.requests_total == 2)
    })
    .await;
    h.app.close_usage();
    assert!(h.app.overlay.is_none());
    let client = h.native.client.clone();
    let session = client.session(target);
    let opts = crate::app::tasks::options;
    session
        .delete(
            minicore_host_protocol::SessionDeleteRequest {
                operation_id: OperationId::new().unwrap(),
                close: true,
            },
            opts(),
        )
        .await
        .unwrap();
    real_bounded(async {
        while session.info(opts()).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    h.app
        .on_action(Action::OpenUsage(crate::usage::UsageTab::Overall));
    h.until(|app| {
        app.overall_usage_result()
            .is_some_and(|usage| usage.top_sessions.is_empty())
    })
    .await;
    let retained = h.app.overall_usage_result().unwrap();
    assert_eq!(retained.tokens.total, Some(5_220));
    assert_eq!(retained.requests_total, 2);
    h.app.close_usage();
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn escape_cancel_arm_does_not_leak_across_turn_boundary() {
    let mut h = Harness::opened().await;
    submit(&mut h, "turn one", false);
    let call_one = h.next_call().await;
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.state.data.active_turn_id.is_some())
    })
    .await;
    let epoch = h.app.resident.current().unwrap().epoch;
    let turn_one = h
        .app
        .resident
        .current()
        .unwrap()
        .state
        .data
        .active_turn_id
        .clone()
        .expect("turn one active");

    // First Esc arms cancellation specifically for turn one.
    h.app.escape();
    assert!(h.app.cancel_armed_for(epoch));
    assert_eq!(
        h.app
            .cancel_armed
            .as_ref()
            .and_then(|(_, tid, _)| tid.clone()),
        Some(turn_one.clone())
    );

    // Finish turn one and immediately start turn two within the 2s cancel window.
    call_one.text("done one");
    call_one.finish();
    h.until(|app| app.resident.current().is_some_and(|s| !s.is_busy()))
        .await;
    assert!(
        h.app.cancel_armed.is_none(),
        "finishing the armed turn must clear cancel_armed"
    );

    submit(&mut h, "turn two", false);
    let call_two = h.next_call().await;
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.state.data.active_turn_id.is_some())
    })
    .await;
    let turn_two = h
        .app
        .resident
        .current()
        .unwrap()
        .state
        .data
        .active_turn_id
        .clone()
        .expect("turn two active");
    assert_ne!(turn_one, turn_two);

    // Pressing Esc now must only arm turn two, never immediately cancel it.
    h.app.escape();
    assert!(h.app.cancel_armed_for(epoch));
    assert!(
        !h.app
            .resident
            .current()
            .unwrap()
            .live
            .as_ref()
            .is_some_and(|live| live.interrupting)
    );

    call_two.text("done two");
    call_two.finish();
    h.until(|app| app.resident.current().is_some_and(|s| !s.is_busy()))
        .await;
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn overall_usage_renders_quota_while_overall_query_is_loading_or_failed() {
    use minicore_host_core::{
        QuotaBucketRow, QuotaGroupRow, QuotaProfileRow, QuotaStatus, UsageQuotaResult,
    };
    use minicore_host_protocol::AgentSource;

    let mut h = Harness::opened().await;
    h.app.open_usage(crate::usage::UsageTab::Overall);
    let generation = h.app.usage_cache.generation;
    h.app.on_usage_quota_loaded(
        generation,
        Ok(Box::new(UsageQuotaResult {
            profiles: vec![QuotaProfileRow {
                source: AgentSource::Agy,
                profile: "default".into(),
                agents: vec!["agy".into()],
                status: QuotaStatus::Ok,
                checked_at: None,
                message: None,
                groups: vec![QuotaGroupRow {
                    name: "Gemini".into(),
                    description: None,
                    buckets: vec![QuotaBucketRow {
                        id: "hydrogen".into(),
                        name: "Hydrogen".into(),
                        window: None,
                        remaining_pct: 84.0,
                        resets_at: None,
                    }],
                }],
            }],
        })),
    );

    // Even before overall `usage.query` settles (Loading), the quota section must render.
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 30)).unwrap();
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, &mut h.app);
        })
        .unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        screen.contains("EXTERNAL HARNESS QUOTA"),
        "quota section must show while overall usage is loading:\n{screen}"
    );
    assert!(screen.contains("Hydrogen"), "{screen}");
    h.app.close_usage();
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn working_row_shows_step_zero_usage_as_soon_as_first_tool_runs() {
    use minicore_host_runtime::model::Usage;

    let mut h = Harness::from_native(crate::testing::NativeHost::with_agent_tool().await).await;
    submit(&mut h, "inspect live working", false);
    let first = h.next_call().await;
    first.reasoning("checking");
    first.usage(
        Usage::new(4_000, 200, 100)
            .with_cache_read_tokens(Some(16_000))
            .with_cache_write_tokens(Some(0))
            .with_provider_token_parts(Some(20_000), Some(300)),
    );
    first.tool("call_1", serde_json::json!({ "action": "list" }));

    // As soon as step 0 commits and tool execution begins, the live `Working` row
    // carries step 0's prompt/output tokens and cache hit %.
    let second = h.next_call().await;
    h.until(|app| {
        let session = app.resident.current().unwrap();
        (0..session.transcript.len()).any(|i| {
            matches!(
                session.transcript.grouping(i),
                crate::transcript::Grouping::Head { summary, .. }
                    if summary.live && summary.run_usage.is_some()
            )
        })
    })
    .await;
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(110, 24)).unwrap();
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, &mut h.app);
        })
        .unwrap();
    let screen: String = terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(
        screen.contains("Working")
            && screen.contains("↑20k ↓300")
            && screen.contains("cache 80.0%"),
        "expected live Working row with step-0 usage on screen:\n{screen}"
    );

    second.text("all done");
    second.usage(
        Usage::new(1_000, 50, 0)
            .with_cache_read_tokens(Some(19_500))
            .with_cache_write_tokens(Some(0))
            .with_provider_token_parts(Some(20_500), Some(50)),
    );
    second.finish();
    h.until(|app| app.resident.current().is_some_and(|s| !s.is_busy()))
        .await;
    h.finish().await;
}
