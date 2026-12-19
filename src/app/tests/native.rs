use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use minicore_host_protocol::{
    CompactionOutcome, CompactionState, ExecutionSettings, MessageMode, OperationId,
    SessionConfigPatch, SessionOverrides, SessionRef, SessionStatus, TurnId, TurnOutcome,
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
    .unwrap()
    .session;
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
    real_bounded(h.native.client.session(&target.session_id).compact(
        minicore_host_protocol::BindingExpectation::Current {},
        OperationId::new().unwrap(),
        Default::default(),
    ))
    .await
    .expect("native compaction admission");
}

fn compaction_result<'a>(app: &'a App, target: &SessionRef) -> Option<&'a CompactionOutcome> {
    match &app
        .resident
        .find(target)?
        .context
        .as_ref()?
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
    h.app.feedback.notices.clear();
    request_compaction(&mut h, &target).await;
    let call = h.next_call().await;
    h.until(App::compacting).await;
    assert!(h.notices().is_empty(), "admission is not a terminal result");
    let anchor = crate::app::Scroll::Anchor {
        block: 0,
        offset: 1,
    };
    h.app.view.scroll = anchor;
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
    assert_eq!(h.app.view.scroll, anchor);
    assert!(matches!(h.app.overlay, crate::app::Overlay::None));
    let screen = h.render_text(180, 30);
    assert!(
        screen.contains(&expected),
        "ordinary conversation must show the native fault"
    );
    assert_eq!(h.app.view.scroll, anchor);

    let finished = h.app.resident.find(&target).unwrap().state.clone();
    h.app.apply_snapshot(epoch, finished.clone());
    h.app.apply_snapshot(epoch, preparing);
    assert_eq!(h.notices(), [expected.as_str()]);
    h.app.feedback.notices.clear();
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
            .owned_work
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
    assert_eq!(h.app.view.scroll, anchor);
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
        h.app.feedback.notices.clear();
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
                .owned_work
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
    h.app.feedback.notices.clear();
    request_compaction(&mut h, &target).await;
    h.until(|app| {
        matches!(
            compaction_result(app, &target),
            Some(CompactionOutcome::Unchanged {})
        )
    })
    .await;
    assert!(h.notices().is_empty());

    compaction_history(&mut h, &target).await;
    request_compaction(&mut h, &target).await;
    let cancelled = h.next_call().await;
    h.until(App::compacting).await;
    // Plain Esc never interrupts compaction; Alt+X cancels immediately.
    h.press(KeyCode::Esc);
    assert!(
        !h.render_text(90, 18)
            .contains("Press Esc again to cancel compaction")
    );
    assert!(!cancelled.context.cancellation.is_cancelled());
    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
    h.until(|app| {
        matches!(
            compaction_result(app, &target),
            Some(CompactionOutcome::Cancelled {})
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
        execution: None,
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
        Msg::Created(_, Ok(target)) => target.session.clone(),
        _ => panic!("native Session creation failed"),
    }
}

fn submit(h: &mut Harness, text: &str, follow: bool) {
    h.app.composer.set_text(text);
    h.app.on_action(Action::Submit { follow });
}

#[tokio::test]
async fn approval_only_plain_enter_activates_the_armed_selection() {
    use crate::app::Answer;
    use crate::testing::production::with_approval_tool;

    let (native, mut provider) = real_bounded(with_approval_tool()).await;
    let mut h = Harness::from_native(native).await;
    let target = h.native.target.clone();
    submit(&mut h, "request approval fixture tool", false);
    h.until(App::has_interaction).await;
    provider.request().await;
    tokio::time::pause();
    for code in [
        KeyCode::Char('y'),
        KeyCode::Char('n'),
        KeyCode::Enter,
        KeyCode::Esc,
    ] {
        h.app.resident.current_mut().unwrap().armed_at =
            tokio::time::Instant::now() + crate::app::session::ARM_AFTER;
        for _ in 0..4 {
            tokio::time::advance(std::time::Duration::from_millis(100)).await;
            assert!(h.app.on_key(KeyEvent::from(code)).is_none());
        }
        tokio::time::advance(crate::app::session::ARM_AFTER).await;
        let mut repeat = KeyEvent::from(code);
        repeat.kind = crossterm::event::KeyEventKind::Repeat;
        assert!(h.app.on_key(repeat).is_none());
    }
    tokio::time::resume();
    let now = tokio::time::Instant::now();
    h.app.resident.current_mut().unwrap().armed_at = now + crate::app::session::ARM_AFTER;
    assert!(h.app.on_key(KeyEvent::from(KeyCode::Enter)).is_none());
    h.app.resident.current_mut().unwrap().armed_at = now;
    for direction in [KeyCode::Down, KeyCode::Up] {
        h.press(direction);
        for modifiers in [
            KeyModifiers::SHIFT,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        ] {
            assert!(
                h.app
                    .on_key(KeyEvent::new(KeyCode::Enter, modifiers))
                    .is_none()
            );
        }
    }
    assert_eq!(provider.executions(), 0);
    assert!(
        h.app
            .on_key(KeyEvent::new(
                KeyCode::Up,
                KeyModifiers::CONTROL | KeyModifiers::ALT,
            ))
            .is_none()
    );
    assert!(
        h.app
            .on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::CONTROL))
            .is_none()
    );
    for (code, expected) in [
        (KeyCode::Char('y'), Answer::Allow),
        (KeyCode::Char('n'), Answer::Deny),
        (KeyCode::Esc, Answer::Deny),
    ] {
        assert!(
            matches!(h.app.on_key(KeyEvent::from(code)), Some(Action::Answer(actual)) if actual == expected)
        );
    }
    h.press(KeyCode::Enter);
    h.until(|app| terminal_count(app, &target) == 1).await;
    assert_eq!(provider.executions(), 1);
    provider.request().await;
    h.finish().await;
    provider.finish().await;
}

#[tokio::test(start_paused = true)]
async fn resumed_session_activity_survives_a_stale_catalog_read() {
    use minicore_host_protocol::Timestamp;

    let mut h = Harness::opened().await;
    let target = h.native.target.clone();
    h.until(|app| !app.catalog.loading).await;
    let old = Timestamp::from_unix_milliseconds(0).unwrap();
    let row = &mut h.app.catalog.agents[0].sessions[0];
    row.first_user_preview = Some("Previous work".into());
    row.last_activity_at = old;
    h.app.catalog.loading = true;
    let stale = crate::app::Ready {
        agents: h.app.catalog.agents.clone(),
        config: None,
        selected_agent: None,
    };
    let activity = |app: &App| app.session_summary(&target).unwrap().last_activity_at;
    submit(&mut h, "Resume yesterday's work", false);
    let call = h.next_call().await;
    h.until(|app| activity(app) > old).await;
    let accepted = activity(&h.app);
    h.app.on_msg(Msg::Catalogs(Ok(stale)));
    assert_eq!(activity(&h.app), accepted);
    assert!(h.app.catalog.pending_activity.is_empty());

    call.text("Done");
    call.finish();
    h.until(|app| terminal_count(app, &target) == 1).await;
    let info = h
        .native
        .client
        .session(&target.session_id)
        .info(Default::default())
        .await
        .unwrap();
    h.until(|app| activity(app) == info.last_activity_at).await;
    h.finish().await;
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
    let selected_label = |app: &App| {
        app.selected_session()
            .map(|s| crate::app::overlay::session_label(s).to_owned())
            .unwrap()
    };
    let rename_buffer = |app: &App| -> Option<String> {
        app.sessions_sidebar()
            .and_then(|sb| sb.renaming.as_ref().map(|(_, buf)| buf.clone()))
    };
    let id = target.session_id.as_str();
    assert!(h.app.live(&target).is_none());
    h.app.composer.set_text("/sessions");
    h.press(KeyCode::Enter);
    h.app.on_paste(id);
    assert_eq!(selected_label(&h.app), PROMPT);
    h.ctrl(KeyCode::Char('e'));
    h.until(|app| app.live(&target).is_some()).await;
    let opened = h.app.resident.current().unwrap();
    assert_eq!(opened.address(), target);
    assert_eq!(opened.info.title, None);
    assert_eq!(opened.auto_title().as_deref(), Some(PROMPT));

    h.ctrl(KeyCode::Char('r'));
    assert_eq!(selected_label(&h.app), PROMPT);
    h.app.on_paste(PROMPT);
    assert_eq!(selected_label(&h.app), PROMPT);
    h.press(KeyCode::Esc);
    h.ctrl(KeyCode::Char('r'));
    h.ctrl(KeyCode::Char('d'));
    assert!(matches!(
        &h.app.overlay,
        crate::app::Overlay::Confirm { lines, .. } if lines[0].starts_with(PROMPT)
    ));
    h.press(KeyCode::Char('n'));
    assert!(h.app.is_sessions_sidebar_visible());
    h.ctrl(KeyCode::Char('n'));
    assert!(h.render_text(110, 24).contains(PROMPT));
    assert_eq!(rename_buffer(&h.app).as_deref(), Some(""));
    h.type_text(TITLE);
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.sessions()
            .any(|s| s.id == target.session_id && s.title.as_deref() == Some(TITLE))
    })
    .await;
    h.app.on_paste("prj mrc");
    assert_eq!(selected_label(&h.app), TITLE);
    h.ctrl(KeyCode::Char('u'));
    h.app.on_paste(PROMPT);
    assert_eq!(selected_label(&h.app), TITLE);
    h.ctrl(KeyCode::Char('e'));
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.info.title.as_deref() == Some(TITLE))
    })
    .await;
    h.ctrl(KeyCode::Char('r'));
    h.ctrl(KeyCode::Char('n'));
    assert_eq!(rename_buffer(&h.app).as_deref(), Some(TITLE));
    for _ in TITLE.chars() {
        h.press(KeyCode::Backspace);
    }
    h.press(KeyCode::Enter);
    h.until(|app| {
        app.sessions()
            .any(|s| s.id == target.session_id && s.title.is_none())
    })
    .await;
    assert_eq!(selected_label(&h.app), PROMPT);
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
            .dock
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
    h.until(|app| terminal_count(app, &target) == 1 && app.dock.local_inputs.is_empty())
        .await;
    assert_eq!(h.app.resident.current().unwrap().address(), existing);
    assert_eq!(h.app.composer.text(), "draft in existing session");
    assert!(h.app.resident.find(&target).unwrap().unseen);
    let history = HistoryWindow::tail(&h.native.client.session(existing.session_id), 60)
        .await
        .unwrap();
    assert!(
        history.items.is_empty(),
        "navigation must not receive the pending first input"
    );
    assert!(h.app.dock.pending_creations.is_empty());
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
    h.until(|app| terminal_count(app, &first_target) == 1 && app.dock.local_inputs.is_empty())
        .await;
    assert_eq!(h.app.resident.current().unwrap().address(), second_target);
    assert!(h.app.dock.pending_creations.is_empty());
    assert_eq!(terminal_count(&h.app, &first_target), 1);
    assert_eq!(terminal_count(&h.app, &second_target), 1);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn launch_model_override_is_consumed_by_only_the_initial_open() {
    let mut h = Harness::opened().await;
    let initial = h.another_session().await;
    let later = h.another_session().await;
    h.app.catalog.launch.model = Some("fixture/initial-override".parse().unwrap());
    h.open(&initial).await;
    let first = h
        .native
        .client
        .session(initial.session_id)
        .info(Default::default())
        .await
        .unwrap();
    assert_eq!(first.config.model.as_str(), "fixture/initial-override");
    h.open(&later).await;
    let later = h
        .native
        .client
        .session(later.session_id)
        .info(Default::default())
        .await
        .unwrap();
    assert_eq!(later.config.model.as_str(), "fixture/gated");
    assert!(h.app.catalog.launch.model.is_none());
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
            && app.dock.local_inputs.is_empty()
            && session.turn_reads.is_empty()
            && session.transcript.blocks().iter().any(|block| {
                matches!(block, Block::Assistant { text, streaming: false, .. } if text == &reply)
            })
    })
    .await;

    let transcript = h.render_text(30, 40);
    let viewport = h.app.view.layout.viewport;
    let (x, y) = (viewport.origin.1..viewport.origin.1 + viewport.height as u16)
        .rev()
        .find_map(|y| {
            let row = h.app.view.layout.row_line(y)?;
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
        if view.x == view.width() - usize::from(view.body.width) && view.grab.is_none()));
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
            && app.dock.local_inputs.is_empty()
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
        .session(target.session_id)
        .turn_result(turn, Default::default())
        .await
        .unwrap();
    assert_eq!(result.info().unwrap().outcome, Some(TurnOutcome::Completed));
    assert!(result.partials().is_empty());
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
        app.dock.local_inputs.is_empty()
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
        .session(&target.session_id)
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
        .session(target.session_id)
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
        app.dock.local_inputs.is_empty()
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
    // Plain Esc never interrupts an active Turn; Alt+X interrupts only the
    // foreground session while leaving background sessions running.
    h.press(KeyCode::Esc);
    assert!(!original_call.context.cancellation.is_cancelled());
    assert!(h.render_text(90, 18).contains("alt+x interrupt"));
    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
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
    let session = client.session(target.session_id);
    let opts = crate::app::tasks::options;
    session
        .delete(
            minicore_host_protocol::BindingExpectation::Current {},
            OperationId::new().unwrap(),
            true,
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

    // Plain Esc never interrupts an active Turn.
    h.app.escape();
    assert!(!call_one.context.cancellation.is_cancelled());

    // Finish turn one and start turn two.
    call_one.text("done one");
    call_one.finish();
    h.until(|app| app.resident.current().is_some_and(|s| !s.is_busy()))
        .await;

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

    // Plain Esc still never interrupts turn two; Alt+X interrupts it immediately.
    h.app.escape();
    assert!(!call_two.context.cancellation.is_cancelled());
    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.live.as_ref().is_some_and(|live| live.interrupting) || !s.is_busy())
    })
    .await;
    assert!(call_two.context.cancellation.is_cancelled());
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
    first.tool(
        "call_1",
        serde_json::json!({ "action": "inspect", "target": "self" }),
    );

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
    let screen = h.render_text(110, 24);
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

#[tokio::test(start_paused = true)]
async fn closing_memory_session_retains_readable_history_without_reclaimed_errors() {
    use minicore_host_protocol::{SessionLifecycle, StorageMode};

    let mut h = Harness::opened().await;
    let first = h.native.target.clone();
    let other = h.another_session().await;

    submit(&mut h, "keep this memory conversation readable", false);
    let call = h.next_call().await;
    call.text("saved in resident memory");
    call.finish();
    h.until(|app| terminal_count(app, &first) == 1 && !app.is_busy())
        .await;

    assert_eq!(
        h.app.resident.current().unwrap().info.mode,
        StorageMode::Memory
    );
    h.app.on_action(Action::CloseSession(
        h.app.resident.current().unwrap().target(),
    ));
    h.until(|app| {
        app.resident
            .find(&first)
            .is_some_and(|session| session.is_reclaimed_memory())
            && !app.sessions().any(|row| row.id == first.session_id)
            && !app.catalog.loading
    })
    .await;

    h.open(&other).await;
    assert_eq!(h.app.resident.current().unwrap().address(), other);
    h.open(&first).await;
    assert_eq!(h.app.resident.current().unwrap().address(), first);

    let current = h.app.resident.current_mut().unwrap();
    current.history.as_mut().unwrap().next_cursor = Some("stale-cursor".into());
    h.app.on_action(Action::LoadOlder);

    let closed = h.app.resident.current().unwrap();
    assert_eq!(closed.state.data.lifecycle, SessionLifecycle::Closed);
    assert!(closed.is_reclaimed_memory());
    assert!(!closed.loading_older);
    assert!(closed.history.as_ref().unwrap().next_cursor.is_none());
    assert_eq!(
        closed.transcript.last_answer(),
        Some("saved in resident memory")
    );
    assert!(
        h.app.feedback.last_error.is_none(),
        "{:?}",
        h.app.feedback.last_error
    );
    assert!(
        h.notices()
            .iter()
            .all(|notice| !notice.contains("AGENT_SESSION_NOT_FOUND") && !notice.contains("2202")),
        "{:?}",
        h.notices()
    );
    h.finish().await;
}

#[tokio::test]
async fn launch_model_override_adapts_reasoning_and_skips_closed_sessions() {
    use std::{collections::BTreeMap, sync::Arc};

    use minicore_host::HostClient;
    use minicore_host_core::{
        Host, HostConfig, ModelSettings, PreparedHostConfiguration, ProviderApi, ProviderSettings,
        ResourceFuture, ResourceResolver,
    };
    use minicore_host_protocol::{
        AgentConfig, Fault, FaultKind, ReasoningPreference, SessionConfig, SessionLifecycle,
    };
    use tokio::sync::mpsc;

    use crate::app::tasks;

    struct ValidatingModelsDouble;
    impl ResourceResolver for ValidatingModelsDouble {
        fn validate(&self, config: &SessionConfig) -> Result<(), Fault> {
            if config.model.as_str() == "p/target" && config.reasoning == ReasoningPreference::XHigh
            {
                return Err(Fault::new(
                    FaultKind::SessionConfigInvalid,
                    "p/target does not support xhigh reasoning",
                ));
            }
            Ok(())
        }
        fn resolve<'a>(&'a self, _: &'a SessionConfig) -> ResourceFuture<'a> {
            Box::pin(async {
                Err(Fault::new(
                    FaultKind::SessionResourceMissing,
                    "unused fixture resolve",
                ))
            })
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let host_config = HostConfig {
        name: "Launch override fixture".into(),
        providers: BTreeMap::from([(
            "p".into(),
            ProviderSettings {
                baseurl: "http://127.0.0.1:1/v1".into(),
                api: ProviderApi::ChatCompletions,
                api_key_env: "MINICORE_UNUSED_FIXTURE_KEY".into(),
                request_timeout_ms: None,
                stream: None,
                network: None,
                headers: Vec::new(),
            },
        )]),
        models: vec![
            ModelSettings {
                model: "p/legacy".parse().unwrap(),
                provider: "p".into(),
                provider_model: "legacy".into(),
                context_window: 128_000,
                supported_reasoning: vec![ReasoningPreference::XHigh],
                default_reasoning: Some(ReasoningPreference::XHigh),
                supports_tools: true,
                web_search: None,
                stream: None,
            },
            ModelSettings {
                model: "p/target".parse().unwrap(),
                provider: "p".into(),
                provider_model: "target".into(),
                context_window: 128_000,
                supported_reasoning: vec![ReasoningPreference::Medium, ReasoningPreference::High],
                default_reasoning: Some(ReasoningPreference::Medium),
                supports_tools: true,
                web_search: None,
                stream: None,
            },
        ],
        ..HostConfig::default()
    };
    let host = Host::open_configured(directory.path(), host_config, move |c| async move {
        PreparedHostConfiguration::new(c, Arc::new(ValidatingModelsDouble), Vec::new(), None)
    })
    .await
    .unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();

    let mut agent_config = AgentConfig::default();
    agent_config.session_defaults.model = "p/legacy".parse().unwrap();
    agent_config.session_defaults.reasoning = ReasoningPreference::XHigh;
    let open_target = tasks::create_agent(
        &client,
        "Persistent Agent".into(),
        agent_config,
        SessionOverrides::default(),
    )
    .await
    .unwrap();
    let closed_target = tasks::create_session(
        &client,
        open_target.agent_id.clone(),
        SessionOverrides::default(),
    )
    .await
    .unwrap()
    .session;
    let closed_client = client.session(&closed_target.session_id);
    closed_client
        .close(
            minicore_host_protocol::BindingExpectation::Current {},
            OperationId::new().unwrap(),
            tasks::options(),
        )
        .await
        .unwrap();
    real_bounded(async {
        while closed_client
            .state(tasks::options())
            .await
            .unwrap()
            .data
            .lifecycle
            != SessionLifecycle::Closed
        {
            tokio::task::yield_now().await;
        }
    })
    .await;

    let (tx, mut messages) = mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx, directory.path().to_path_buf());
    tasks::bootstrap(
        client.clone(),
        app.host.tx.clone(),
        Some(open_target.agent_id.clone()),
    )
    .await;
    real_bounded(async {
        while !(app.feedback.ready
            && app
                .catalog
                .models
                .iter()
                .any(|m| m.model.as_str() == "p/target"))
        {
            app.on_msg(messages.recv().await.expect("App message stream ended"));
            assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
        }
    })
    .await;

    app.catalog.launch.model = Some("p/target".parse().unwrap());
    app.open_session(open_target.clone());
    real_bounded(async {
        while app.nav.loading_session
            || !app
                .resident
                .current()
                .is_some_and(|session| session.address() == open_target)
        {
            app.on_msg(messages.recv().await.expect("App message stream ended"));
            assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
        }
    })
    .await;
    let opened = app.resident.current().unwrap();
    assert_eq!(opened.info.config.model.as_str(), "p/target");
    assert_eq!(opened.info.config.reasoning, ReasoningPreference::Medium);
    assert!(app.catalog.launch.model.is_none());
    assert!(
        app.feedback.last_error.is_none(),
        "{:?}",
        app.feedback.last_error
    );

    app.catalog.launch.model = Some("p/target".parse().unwrap());
    app.open_session(closed_target.clone());
    real_bounded(async {
        while app.nav.loading_session
            || !app
                .resident
                .current()
                .is_some_and(|session| session.address() == closed_target)
        {
            app.on_msg(messages.recv().await.expect("App message stream ended"));
            assert!(app.feedback.fatal.is_none(), "{:?}", app.feedback.fatal);
        }
    })
    .await;
    let closed = app.resident.current().unwrap();
    assert_eq!(closed.state.data.lifecycle, SessionLifecycle::Closed);
    assert_eq!(closed.info.config.model.as_str(), "p/legacy");
    assert_eq!(closed.info.config.reasoning, ReasoningPreference::XHigh);
    assert!(app.catalog.launch.model.is_none());
    assert!(
        app.feedback.last_error.is_none(),
        "{:?}",
        app.feedback.last_error
    );

    super::management::finish_host(app, messages, host, client).await;
}

#[tokio::test(start_paused = true)]
async fn sessions_unavailable_and_blocked_tasks_preserve_target_and_idle_invariants() {
    use minicore_host_core::DelegationAssociation;
    use minicore_host_protocol::{BlockReason, Fault, FaultKind, MessageId, ToolCallRef};

    let mut h = Harness::opened().await;
    let first = h.native.target.clone();
    let second = h.another_session().await;
    h.until(|app| app.sessions().any(|row| row.id == second.session_id))
        .await;

    // 1. In `/sessions`, if opening `second` fails while `first` remains resident,
    //    submission and composer focus must be blocked so drafts never leak into `first`.
    h.app.open_sessions_sidebar();
    if let Some(sb) = h.app.sessions_sidebar_mut() {
        sb.selected_target = Some(second.clone());
        sb.focus = crate::app::TaskFocus::Composer;
    }
    h.app.nav.open_generation += 1;
    let generation = h.app.nav.open_generation;
    h.app.nav.opening_target = Some((generation, second.clone()));
    h.app.nav.loading_session = true;
    h.app.on_msg(Msg::Opened(
        generation,
        second.clone(),
        Err("SESSION_HISTORY_LOAD_FAILED".into()),
    ));

    assert_eq!(h.app.resident.current().unwrap().address(), first);
    assert!(h.app.sessions_unavailable_active());
    assert!(h.app.sidebar_fallback_active());
    assert!(!h.app.active_session_can_send());
    h.app.composer.set_text("must not route to first");
    h.app.on_action(Action::Submit { follow: false });
    assert!(h.app.dock.local_inputs.is_empty());
    assert_eq!(h.app.composer.text(), "must not route to first");
    h.app
        .on_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
    assert_eq!(
        h.app.sessions_sidebar().map(|sb| sb.focus),
        Some(crate::app::TaskFocus::List)
    );
    h.app.close_sessions_sidebar();
    h.app.composer.set_text("");

    // 2. A `Blocked` child task must be counted as `blocked` (never `running`) and
    //    must not arm the idle animation spinner timer (`app.animating()`).
    let turn_id = TurnId::new().unwrap();
    let origin = ToolCallRef {
        turn_id: turn_id.clone(),
        tool_call_id: "call_blocked".parse().unwrap(),
    };
    let association = DelegationAssociation {
        root: Some(first.clone()),
        parent: first.clone(),
        origin: origin.clone(),
        child: second.clone(),
        name: Some("worker".into()),
        task_message_id: MessageId::new().unwrap(),
        outcome: None,
        terminal_turn_id: None,
    };
    let mut card = crate::transcript::agent_card::AgentCard::new(
        h.native.client.initial_info().host_incarnation.clone(),
        association,
    );
    let mut blocked_snapshot = h.app.resident.find(&first).unwrap().state.clone();
    blocked_snapshot.agent_id = second.agent_id.clone();
    blocked_snapshot.session_id = second.session_id.clone();
    blocked_snapshot.data.status = SessionStatus::Blocked;
    blocked_snapshot.data.block_reason = Some(BlockReason {
        message: "disk full".into(),
        resolution: "free disk space and /continue".into(),
        fault: Some(Fault::new(
            FaultKind::SessionHistoryWriteFailed,
            "disk full",
        )),
    });
    card.state = Some(blocked_snapshot);
    {
        let transcript = &mut h.app.resident.find_mut(&first).unwrap().transcript;
        let (call, _) = transcript.ensure_tool(&origin, "agent");
        call.agent_card = Some(Box::new(card));
    }

    assert!(!h.app.animating());
    let tasks = crate::app::overlay::async_tasks_for(&h.app, &first);
    let counts = crate::app::overlay::task_counts(&h.app, &tasks);
    assert_eq!(counts.running, 0);
    assert_eq!(counts.blocked, 1);

    // An idle child whose last turn failed belongs only in the failed count.
    let transcript = &mut h.app.resident.find_mut(&first).unwrap().transcript;
    let (call, _) = transcript.ensure_tool(&origin, "agent");
    let card = call.agent_card.as_mut().unwrap();
    let state = card.state.as_mut().unwrap();
    state.data.status = SessionStatus::Idle;
    state.data.block_reason = None;
    state.data.last_outcome = Some(TurnOutcome::Failed);
    let tasks = crate::app::overlay::async_tasks_for(&h.app, &first);
    let counts = crate::app::overlay::task_counts(&h.app, &tasks);
    assert_eq!(counts.failed, 1);
    assert_eq!(counts.idle, 0);
    assert!(h.render_text(120, 26).contains("Tasks: 1 failed"));
    h.app.sidebar = Some(crate::app::Sidebar::Tasks(
        crate::app::overlay::TasksSidebar::new(first),
    ));
    let screen = h.render_text(120, 26);
    assert!(
        screen
            .lines()
            .next()
            .unwrap()
            .contains("Async Tasks · 1 failed"),
        "{screen}"
    );

    h.finish().await;
}

#[tokio::test]
async fn ctrl_arrows_navigate_only_human_messages_in_the_focused_conversation() {
    use crate::app::Scroll;
    use crate::transcript::UserKind;

    let mut h = Harness::opened().await;
    let transcript = &mut h.app.resident.current_mut().unwrap().transcript;
    let user = |kind| Block::User {
        text: format!("{kind:?}"),
        kind,
        at: None,
        expanded: None,
    };
    let first = transcript.push(user(UserKind::Prompt));
    transcript.push(Block::AgentMessage {
        source: minicore_host_protocol::MessageSource::Agent {
            source: h.native.target.clone(),
            member: None,
            message_kind: None,
            agent_name: None,
            relation: None,
            role: None,
        },
        text: "agent input".into(),
        mode: None,
        at: None,
        expanded: None,
    });
    transcript.push(user(UserKind::Delegated));
    let steer = transcript.push(user(UserKind::Steering));
    let last = transcript.push(user(UserKind::FollowUp));
    h.render_text(120, 24);
    let anchor = |app: &App, block| Scroll::Anchor {
        block,
        offset: app.view.layout.state.header_rows_for(block) as u16,
    };
    h.app.view.scroll = anchor(&h.app, steer);
    h.app.composer.set_text("first line\nsecond line");
    h.press(KeyCode::Up);
    h.app.resident.current_mut().unwrap().jump_to_top = true;
    h.key(KeyCode::Down, KeyModifiers::CONTROL | KeyModifiers::SHIFT);
    assert_eq!(h.app.view.scroll, anchor(&h.app, steer));
    assert!(h.app.resident.current().unwrap().jump_to_top);
    h.ctrl(KeyCode::Up);
    assert_eq!(h.app.view.scroll, anchor(&h.app, first));
    assert!(!h.app.resident.current().unwrap().jump_to_top);
    h.app.resident.current_mut().unwrap().jump_to_top = true;
    h.ctrl(KeyCode::Up);
    assert!(h.app.resident.current().unwrap().jump_to_top);
    h.ctrl(KeyCode::Down);
    assert_eq!(h.app.view.scroll, anchor(&h.app, steer));
    assert!(!h.app.resident.current().unwrap().jump_to_top);
    assert_eq!(h.app.composer.text(), "first line\nsecond line");

    h.app.open_sessions_sidebar();
    h.render_text(120, 24);
    h.app.view.scroll = anchor(&h.app, steer);
    h.ctrl(KeyCode::Up);
    assert_eq!(h.app.view.scroll, anchor(&h.app, steer));
    h.press(KeyCode::Right);
    h.ctrl(KeyCode::Up);
    assert_eq!(h.app.view.scroll, anchor(&h.app, first));
    h.ctrl(KeyCode::Down);
    assert_eq!(h.app.view.scroll, anchor(&h.app, steer));
    h.ctrl(KeyCode::Down);
    assert_eq!(h.app.view.scroll, anchor(&h.app, last));
    h.app.resident.current_mut().unwrap().jump_to_top = true;
    h.ctrl(KeyCode::Down);
    assert_eq!(h.app.view.scroll, Scroll::Follow);
    assert!(!h.app.resident.current().unwrap().jump_to_top);
    h.finish().await;
}

async fn assert_sessions_interrupt_matches_selection(open_failed: bool) {
    let mut h = Harness::opened().await;
    let first = h.native.target.clone();
    let second = h.another_session().await;
    h.until(|app| app.sessions().any(|row| row.id == second.session_id))
        .await;
    h.app.composer.set_text("Keep A running while inspecting B");
    h.app.on_action(Action::Submit { follow: false });
    let call_a = h.next_call().await;
    h.until(|app| {
        app.resident
            .current()
            .is_some_and(|s| s.state.data.active_turn_id.is_some() && s.live.is_some())
    })
    .await;
    h.app.open_sessions_sidebar();
    if let Some(sb) = h.app.sessions_sidebar_mut() {
        sb.selected_target = Some(second.clone());
        sb.focus = crate::app::TaskFocus::List;
    }
    h.app.nav.open_generation += 1;
    let generation = h.app.nav.open_generation;
    h.app.nav.opening_target = Some((generation, second.clone()));
    h.app.nav.loading_session = true;
    if open_failed {
        h.app.on_msg(Msg::Opened(
            generation,
            second,
            Err("SESSION_HISTORY_LOAD_FAILED".into()),
        ));
    }
    assert_eq!(h.app.resident.current().unwrap().address(), first);
    assert!(h.app.sessions_unavailable_active());
    for hidden in [false, true] {
        if hidden {
            h.app.open_panel(crate::app::Panel::Help);
        }
        h.key(KeyCode::Char('x'), KeyModifiers::ALT);
        assert!(
            !h.app
                .resident
                .current()
                .unwrap()
                .live
                .as_ref()
                .unwrap()
                .interrupting
        );
        assert!(!call_a.context.cancellation.is_cancelled());
    }
    // A retained selection with no matching row is not an operation target.
    h.app.overlay = crate::app::Overlay::None;
    h.app.sessions_sidebar_mut().unwrap().list.filter = "no matching session".into();
    assert!(h.app.selected_session().is_none());
    h.key(KeyCode::Char('x'), KeyModifiers::ALT);
    assert!(
        !h.app
            .resident
            .current()
            .unwrap()
            .live
            .as_ref()
            .unwrap()
            .interrupting
    );
    assert!(!call_a.context.cancellation.is_cancelled());
    call_a.finish();
    h.until(|app| !app.is_busy()).await;
    h.finish().await;
}

#[tokio::test]
async fn sidebar_sessions_unavailable_alt_x_must_not_cancel_previous_session() {
    assert_sessions_interrupt_matches_selection(true).await;
}

#[tokio::test]
async fn sidebar_sessions_loading_alt_x_must_not_cancel_previous_session() {
    assert_sessions_interrupt_matches_selection(false).await;
}

#[tokio::test(start_paused = true)]
async fn first_input_and_launch_settings_never_follow_a_rebound_creation() {
    use crate::app::{rebind_tests::other_agent, tasks};
    for return_to_original in [false, true] {
        let mut h = Harness::opened().await;
        h.app.select_session(None);
        submit(&mut h, "for the initial binding only", false);
        let created = take_created(&mut h).await;
        let target = created_target(&created);
        let client = h.native.client.session(&target.session_id);
        let mut destinations = vec![other_agent(&h.native).await];
        if return_to_original {
            destinations.push(target.agent_id.clone());
        }
        for agent in destinations {
            let preview = client
                .rebind_preview(agent, Default::default(), tasks::options())
                .await
                .unwrap();
            client
                .rebind(OperationId::new().unwrap(), preview, tasks::options())
                .await
                .unwrap();
        }
        let before = client.info(tasks::options()).await.unwrap();
        assert_eq!(before.agent_id == target.agent_id, return_to_original);
        assert!(
            tasks::apply_initial_settings(
                &h.native.client,
                &target.agent_id,
                &target.session_id,
                SessionOverrides(SessionConfigPatch {
                    model: Some("fixture/unintended".parse().unwrap()),
                    ..Default::default()
                })
            )
            .await
            .is_err()
        );
        assert_eq!(
            client.info(tasks::options()).await.unwrap().config_revision,
            before.config_revision
        );
        h.app.on_msg(created);
        h.until(|app| app.dock.pending_creations.is_empty()).await;
        assert_eq!(h.app.composer.text(), "for the initial binding only");
        assert!(
            h.notices()
                .contains(&"Session binding changed before initial send · input retained")
        );
        assert!(h.app.dock.local_inputs.is_empty());
        assert!(
            HistoryWindow::tail(&client, 60)
                .await
                .unwrap()
                .items
                .is_empty()
        );
        h.finish().await;
    }
}
