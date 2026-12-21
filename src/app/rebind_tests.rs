use super::*;
use crate::testing::{NativeHost, real_bounded};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use minicore_host_protocol::{AgentConfig, AgentCreate, CallOptions, OperationId, StorageMode};

fn press(app: &mut App, code: KeyCode) {
    if let Some(action) = app.on_key(KeyEvent::new(code, KeyModifiers::NONE)) {
        app.on_action(action);
    }
}

#[tokio::test(start_paused = true)]
async fn agent_picker_previews_then_rebinds_the_same_resident_and_fences_old_state() {
    let host = NativeHost::new().await;
    let client = host.client.session(host.target.session_id.clone());
    let info = client.info(CallOptions::default()).await.unwrap();
    let state = client.state(CallOptions::default()).await.unwrap();
    let original_model = info.config.model.clone();
    let target = other_agent(&host).await;
    let (tx, mut rx) = tokio::sync::mpsc::channel(MESSAGE_CAPACITY);
    let mut app = App::new(host.client.clone(), tx, std::env::temp_dir());
    app.catalog.agents = tasks::catalogs(&host.client, None, false)
        .await
        .unwrap()
        .agents;
    app.feedback.ready = true;
    app.open_panel(Panel::Agents);
    press(&mut app, KeyCode::Enter);
    assert!(app.resident.current().is_none());
    assert!(app.overlay.is_none());
    assert!(commands::execute("default-session", "").is_none());
    let history = crate::history::HistoryWindow::tail(&client, 60)
        .await
        .unwrap();
    app.resident
        .insert(Session::new(info, state.clone(), 1, client, history));
    app.resident.select(Some(1));
    app.open_panel(Panel::Agents);
    press(&mut app, KeyCode::Enter);
    assert!(app.overlay.is_none());
    assert_eq!(app.current_agent_id(), Some(&host.target.agent_id));
    app.open_panel(Panel::Agents);
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Enter);
    assert!(
        matches!(&app.overlay, Overlay::AgentRebind(panel) if panel.loading && panel.target_agent_id == target)
    );
    press(&mut app, KeyCode::Enter);
    assert!(!app.resident.current().unwrap().binding_pending);
    real_bounded(async {
        while matches!(&app.overlay, Overlay::AgentRebind(panel) if panel.loading) {
            app.on_msg(rx.recv().await.unwrap());
        }
    })
    .await;
    let Overlay::AgentRebind(panel) = &app.overlay else {
        panic!("preview closed")
    };
    assert!(
        panel
            .preview
            .as_ref()
            .is_some_and(|p| p.model_compatible && p.overrides.model.is_none()),
        "{panel:?}"
    );
    assert_eq!(app.current_agent_id(), Some(&host.target.agent_id));
    let Overlay::AgentRebind(panel) = &mut app.overlay else {
        unreachable!()
    };
    panel
        .preview
        .as_mut()
        .unwrap()
        .blocking_reasons
        .push("Retire the active team scope before rebinding".into());
    for cancel in [KeyCode::Char('n'), KeyCode::Esc] {
        press(&mut app, KeyCode::PageDown);
        assert!(matches!(&app.overlay,Overlay::AgentRebind(panel) if panel.scroll>0));
        press(&mut app, KeyCode::Char('t'));
        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(&app.overlay,Overlay::AgentRebind(panel) if panel.confirm_retire && panel.scroll==0 && !panel.submitting)
        );
        press(&mut app, cancel);
        assert!(
            matches!(&app.overlay,Overlay::AgentRebind(panel) if !panel.confirm_retire && panel.team_active())
        );
    }
    press(&mut app, KeyCode::Char('t'));
    assert_eq!(
        app.on_key(KeyEvent::from(KeyCode::Char('y'))),
        Some(Action::RetireTeamScope)
    );
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('r'));
    real_bounded(async {
        while matches!(&app.overlay, Overlay::AgentRebind(panel) if panel.loading) {
            app.on_msg(rx.recv().await.unwrap());
        }
    })
    .await;
    press(&mut app, KeyCode::Char('y'));
    assert!(app.resident.current().unwrap().binding_pending);
    real_bounded(async {
        while app.resident.current().unwrap().binding_pending {
            app.on_msg(rx.recv().await.unwrap());
        }
    })
    .await;
    assert!(app.overlay.is_none(), "{:?}", app.overlay);
    let resident = app.resident.find(&host.target).unwrap();
    assert_eq!(resident.info.agent_id, target);
    assert_eq!(resident.info.config.model, original_model);
    assert_eq!(resident.epoch, 1);
    assert!(resident.binding_revision() > state.binding_revision);
    let mut stale = state;
    stale.data.controller_revision += 100;
    assert!(!app.resident.current_mut().unwrap().apply_state(stale));
    assert_eq!(app.current_agent_id(), Some(&target));
    drop(app);
    host.finish().await;
}

use super::tests::{
    harness::Harness,
    inbox::{launch_member, settle},
};
use minicore_host_protocol::{
    SessionMembershipChangeKind, SessionMembershipChanged, SessionReconcileResult,
};

pub(super) async fn other_agent(host: &NativeHost) -> AgentId {
    let mut config = AgentConfig::default();
    config.session_defaults.model = "fixture/gated".parse().unwrap();
    host.client
        .create_agent(
            AgentCreate {
                operation_id: OperationId::new().unwrap(),
                name: "Other agent".into(),
                mode: StorageMode::Memory,
                config,
                initial_message: None,
            },
            CallOptions::default(),
        )
        .await
        .unwrap()
        .agent_id
        .unwrap()
}

fn change_binding(app: &mut App) {
    let session = app.resident.current().unwrap();
    let event = SessionMembershipChanged {
        host_id: session.state.host_id.clone(),
        host_incarnation: session.state.host_incarnation.clone(),
        agent_id: session.info.agent_id.clone(),
        session_id: session.info.id.clone(),
        binding_revision: session.binding_revision() + 1,
        change: SessionMembershipChangeKind::Left {
            to_agent_id: AgentId::new().unwrap(),
        },
    };
    app.on_host_state(minicore_host_core::StateEvent::Membership(event));
}

async fn retirement_confirmation() -> Harness {
    let mut h = Harness::from_native(NativeHost::with_agent_tool().await).await;
    let target = other_agent(&h.native).await;
    h.app.composer.set_text("Coordinate a worker");
    h.app.on_action(Action::Submit { follow: false });
    let root = h.next_call().await;
    let (parent, worker, child) =
        launch_member(&mut h, root, "create-worker", "worker", "Check results").await;
    assert_ne!(child.session_id, h.native.target.session_id);
    worker.text("Verified");
    worker.finish();
    // Wait for the actual result handoff while the parent is still gated.
    h.until(|app| {
        let data = &app.resident.current().unwrap().state.data;
        !data.agent_next_step.is_empty() || !data.agent_next_turn.is_empty()
    })
    .await;
    parent.text("Done");
    parent.finish();
    settle(&mut h).await;
    h.app.refresh_catalogs();
    h.until(|app| app.catalog.agents.iter().any(|a| a.id == target))
        .await;
    h.app.open_panel(Panel::Agents);
    h.type_text("Other agent");
    h.press(KeyCode::Enter);
    h.until(|app| !matches!(&app.overlay, Overlay::AgentRebind(p) if p.loading))
        .await;
    assert!(
        matches!(&h.app.overlay, Overlay::AgentRebind(p) if p.target_agent_id == target && p.team_active()),
        "{:?}",
        h.app.overlay
    );
    h.press(KeyCode::Char('t'));
    assert!(matches!(&h.app.overlay, Overlay::AgentRebind(p) if p.confirm_retire));
    h
}

#[tokio::test]
async fn retiring_real_team_refreshes_preview_without_rebinding() {
    let mut h = retirement_confirmation().await;
    let before = h.app.resident.current().unwrap();
    let revision = before.binding_revision();
    let generation = before.preview_generation;
    assert!(
        matches!(&h.app.overlay, Overlay::AgentRebind(p) if p.preview.as_ref().unwrap().binding_revision == revision)
    );
    let action = h.app.on_key(KeyEvent::from(KeyCode::Char('y'))).unwrap();
    assert_eq!(action, Action::RetireTeamScope);
    h.app.on_action(action);
    assert!(h.app.resident.current().unwrap().binding_pending);
    h.until(|app| {
        !app.resident.current().unwrap().binding_pending
            && !matches!(&app.overlay, Overlay::AgentRebind(p) if p.loading)
    })
    .await;
    assert!(
        matches!(&h.app.overlay, Overlay::AgentRebind(p) if !p.confirm_retire && !p.submitting && p.error.is_none() && p.preview.as_ref().is_some_and(|preview| preview.blocking_reasons.is_empty() && preview.binding_revision == revision)),
        "{:?}",
        h.app.overlay
    );
    let session = h.app.resident.current().unwrap();
    assert!(session.preview_generation > generation);
    let info = session.client.info(tasks::options()).await.unwrap();
    assert_eq!(info.agent_id, h.native.target.agent_id);
    assert_eq!(info.binding_revision, revision);
    h.finish().await;
}

#[tokio::test]
async fn membership_change_cancels_team_retirement_confirmation() {
    let mut h = retirement_confirmation().await;
    change_binding(&mut h.app);
    assert!(
        matches!(&h.app.overlay, Overlay::AgentRebind(p) if !p.confirm_retire && p.loading && p.preview.is_none())
    );
    h.press(KeyCode::Char('y'));
    assert!(!h.app.resident.current().unwrap().binding_pending);
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn old_reconcile_success_does_not_clear_a_newer_pending_switch() {
    let mut h = Harness::opened().await;
    let first = OperationId::new().unwrap();
    let second = OperationId::new().unwrap();
    let session = h.app.resident.current_mut().unwrap();
    let epoch = session.epoch;
    session.sync_reconcile(Some(first.clone()));
    session.binding_pending = true;
    let result = SessionReconcileResult {
        resolved_agent_id: session.info.agent_id.clone(),
        binding_revision: session.binding_revision(),
        config_revision: session.info.config_revision,
    };
    let mut newer = session.state.clone();
    newer.data.controller_revision += 1;
    newer.data.pending_reconcile_operation_id = Some(second.clone());
    h.app.apply_snapshot(epoch, newer);
    h.app.on_op(
        epoch,
        SessionOp::Reconciled {
            reconciled_operation_id: first,
            result: Ok(result),
        },
    );
    let current = h.app.resident.current().unwrap();
    assert_eq!(
        current.info.pending_reconcile_operation_id.as_ref(),
        Some(&second)
    );
    assert_eq!(
        current.pending_reconcile.as_ref().map(|(_, id)| id),
        Some(&second)
    );
    assert!(h.render_text(110, 24).contains("/reconcile to continue"));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn late_authoritative_history_enriches_live_finish_across_membership_change() {
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use minicore_host_core::{ActivityEvent, ObservationEvent};
    use minicore_host_protocol::{RemoteDeliveryState, TurnIdentity};
    use serde_json::json;
    let mut h = Harness::opened().await;
    let session = h.app.resident.current().unwrap();
    let epoch = session.epoch;
    let source = TurnIdentity {
        session: session.identity(),
        turn_id: "00000000000000000001".parse().unwrap(),
        load_id: None,
    };
    let mut page = crate::history::HistoryWindow::tail(&session.client, 60)
        .await
        .unwrap();
    let stamp = "2026-11-13T00:00:00Z";
    let reason = "\nAGY rejected the request\nOriginal diagnostic line\n";
    let fault = minicore_host_protocol::Fault::new(
        minicore_host_protocol::FaultKind::TurnModelUpstreamUnclassified,
        reason,
    );
    let data = serde_json::from_value(json!({
        "history_position":0,"recorded_at":stamp,"finished_at":stamp,
        "state":"finished","runner_revision":5,"config_revision":0,"outcome":"failed",
        "requests":1,"tool_rounds":0,"phase":null,"model_retry":null,"model_attempts":[1],"fault":fault
    })).unwrap();
    h.app.on_session_event(
        epoch,
        ObservationEvent::Activity(ActivityEvent::TurnFinished {
            source: source.clone(),
            data: Box::new(data),
        }),
    );
    let live = h.app.resident.current().unwrap();
    assert!(live.history_gate.loading);
    assert!(
        h.app
            .feedback
            .last_error
            .as_ref()
            .unwrap()
            .contains(&format!("(4299)\n{reason}"))
    );
    assert!(
        matches!(live.transcript.blocks(), [Block::TurnEnd { fault_code: Some(4299), reason: Some(text), .. }] if text == reason)
    );
    assert!(
        live.transcript
            .history_source(0)
            .unwrap()
            .execution
            .is_none()
    );
    page.upper_bound = 1;
    page.items.push(serde_json::from_value(json!({
        "position":0,"recorded_at":stamp,"turn_id":source.turn_id,
        "kind":"turn_finished","finished_at":stamp,"requests":1,"tool_rounds":0,
        "model_attempts":[1],"outcome":"failed","reason":reason,
        "execution":{"agent_id":source.session.agent_id,"source":"agy","usage_scope":"turn_aggregate"},
        "remote_delivery":"uncertain_or_interrupted"
    })).unwrap());
    change_binding(&mut h.app);
    let generation = h.app.session_mut(epoch).subscription_generation;
    h.app.on_op(
        epoch,
        SessionOp::History {
            generation,
            result: Ok(page),
        },
    );
    let session = h.app.resident.current().unwrap();
    assert_ne!(session.info.agent_id, source.session.agent_id);
    assert!(matches!(
        session.transcript.blocks(),
        [Block::TurnEnd { .. }]
    ));
    let saved = session.transcript.history_source(0).unwrap();
    assert_eq!(
        saved.execution.as_ref().unwrap().agent_id,
        source.session.agent_id
    );
    assert_eq!(
        saved.remote_delivery,
        Some(RemoteDeliveryState::UncertainOrInterrupted)
    );
    h.ctrl(KeyCode::Char('o'));
    let screen = h.render_text(120, 30);
    assert!(screen.contains("failed [4299]"), "{screen}");
    assert!(screen.contains("│ AGY rejected the request"), "{screen}");
    assert!(screen.contains("│ Original diagnostic line"), "{screen}");
    assert!(
        screen.contains(&format!("Agent {} · agy", source.session.agent_id)),
        "{screen}"
    );
    assert!(
        screen.contains("Remote delivery uncertain or interrupted"),
        "{screen}"
    );
    let lines: Vec<_> = screen.lines().collect();
    let row = lines
        .iter()
        .position(|line| line.contains("AGY rejected"))
        .unwrap();
    assert_eq!(lines[row - 1].trim(), "│");
    assert_eq!(lines[row + 2].trim(), "│");
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        assert!(h.app.on_mouse(MouseEvent {
            kind,
            column: 6,
            row: row as u16,
            modifiers: KeyModifiers::NONE,
        }));
    }
    let details = h.app.view_text();
    assert!(
        details.starts_with(&format!("Agent: {}\n", source.session.agent_id)),
        "{details}"
    );
    assert!(details.ends_with(reason), "{details}");
    h.finish().await;
}
