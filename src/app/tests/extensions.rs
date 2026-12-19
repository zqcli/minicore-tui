use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use minicore_host_protocol::*;
use serde_json::json;

use super::harness::Harness;
use crate::app::state::ExtensionsState;
use crate::app::{Action, Msg, Overlay};

#[tokio::test(start_paused = true)]
async fn discovered_command_round_trips_through_host_without_session() {
    use super::management::{finish_host, until};
    use crate::app::{App, tasks};
    use minicore_host::HostClient;
    use minicore_host_core::{
        Host, HostConfig, extensions::*, runtime_resources::HostResourceBuilder,
    };
    use std::sync::Arc;

    struct Fixture;
    impl ExtensionPackage for Fixture {
        fn id(&self) -> ExtensionId {
            "fixture".parse().unwrap()
        }
        fn register(&self, registrar: &mut PackageRegistrar) -> Result<(), Fault> {
            registrar.register_command_provider(Arc::new(Fixture))
        }
    }
    impl CommandProvider for Fixture {
        fn extension_id(&self) -> &str {
            "fixture"
        }
        fn commands(&self) -> Vec<ExtensionCommandDescription> {
            vec![ExtensionCommandDescription {
                name: "show".into(),
                description: "Show fixture".into(),
                scope: ExtensionCommandScope::Host,
            }]
        }
        fn call(
            &self,
            ctx: CommandContext,
        ) -> futures_util::future::BoxFuture<'_, Result<CommandOutput, Fault>> {
            Box::pin(async move {
                Ok(CommandOutput {
                    data: json!({"args":ctx.args, "session":ctx.session}),
                })
            })
        }
    }
    let prepared = HostResourceBuilder::builtins()
        .unwrap()
        .with_extension(Fixture)
        .unwrap()
        .prepare(HostConfig::default())
        .await
        .unwrap();
    let host = Host::memory_configured(prepared).unwrap();
    let client = HostClient::in_process(host.clone()).unwrap();
    let (tx, mut messages) = tokio::sync::mpsc::channel(tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client.clone(), tx.clone(), std::env::temp_dir());
    tasks::bootstrap(client.clone(), tx, None).await;
    until(&mut app, &mut messages, |app| app.feedback.ready).await;
    app.composer.set_text(r#"/fixture:show {"count":4}"#);
    assert!(app.on_key(KeyCode::Enter.into()).is_none());
    assert!(matches!(&app.overlay, Overlay::ExtensionView(panel) if panel.loading()));
    until(
        &mut app,
        &mut messages,
        |app| matches!(&app.overlay, Overlay::ExtensionView(panel) if !panel.loading()),
    )
    .await;
    let Overlay::ExtensionView(panel) = &app.overlay else {
        panic!()
    };
    let json = panel.result.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(json).unwrap(),
        json!({"args":{"count":4}, "session":null})
    );
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, &mut app);
        })
        .unwrap();
    let screen = terminal.backend().to_string();
    assert!(screen.contains("\"count\": 4"));
    finish_host(app, messages, host, client).await;
}

pub(super) fn catalog(h: &Harness, enabled: bool) -> ExtensionsState {
    ExtensionsState::Ready(HostExtensionsSnapshot {
        host_incarnation: h.native.client.initial_info().host_incarnation.clone(),
        config_revision: ConfigRevision::default(),
        packages: vec![ExtensionPackageDescription {
            id: "fixture".parse().unwrap(),
            kind: ExtensionKind::Builtin,
            enabled,
            health: if enabled {
                ExtensionHealthState::Ready
            } else {
                ExtensionHealthState::Disabled
            },
            tools: vec![],
            hook_points: vec![],
            model_provider: false,
            external_agent: None,
            commands: vec![ExtensionCommandDescription {
                name: "show".into(),
                description: "Show fixture".into(),
                scope: ExtensionCommandScope::Session,
            }],
        }],
    })
}

#[tokio::test(start_paused = true)]
async fn fuzzy_backend_command_requires_explicit_second_enter() {
    let mut h = Harness::opened().await;
    h.app.catalog.extensions = catalog(&h, true);
    h.type_text("/fixtureshow");
    h.press(KeyCode::Enter);
    assert_eq!(h.app.composer.text().trim(), "/fixture:show");
    assert!(h.app.overlay.is_none());
    let mut repeat = KeyEvent::from(KeyCode::Enter);
    repeat.kind = KeyEventKind::Repeat;
    assert!(h.app.on_key(repeat).is_none());
    assert!(h.app.overlay.is_none());
    h.press(KeyCode::Enter);
    assert!(matches!(h.app.overlay, Overlay::ExtensionView(_)));
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn reserved_input_never_falls_through_even_on_repeat_or_follow_up() {
    let mut h = Harness::opened().await;
    let before = h.app.transcript_blocks().len();
    for (state, input, notice) in [
        (ExtensionsState::Loading, "/fixture:show", "loading"),
        (
            ExtensionsState::Failed("offline".into()),
            "/fixture:show arg",
            "failed to load: offline",
        ),
        (catalog(&h, false), "/fixture:show", "disabled"),
        (catalog(&h, true), "/missing:show text", "unavailable"),
        (catalog(&h, true), "/fixture:sh", "command unavailable"),
    ] {
        h.app.catalog.extensions = state;
        h.app.composer.set_text(input);
        h.app.overlay = Overlay::Palette { selected: 0 };
        assert!(!h.render_text(100, 24).contains("enter sends as prompt"));
        for modifiers in [
            KeyModifiers::NONE,
            KeyModifiers::NONE,
            KeyModifiers::ALT,
            KeyModifiers::CONTROL,
        ] {
            h.key(KeyCode::Enter, modifiers);
            assert!(
                h.notices().iter().any(|n| n.contains(notice)),
                "{:?}",
                h.notices()
            );
            assert_eq!(h.app.composer.text(), input);
            assert_eq!(h.app.transcript_blocks().len(), before);
            assert!(h.app.dock.local_inputs.is_empty());
        }
    }
    h.app.on_action(Action::Submit { follow: false });
    assert!(h.app.dock.local_inputs.is_empty());
    h.app.resident.select(None);
    h.app.composer.set_text("/fixture:show");
    h.press(KeyCode::Enter);
    assert!(h.notices().iter().any(|n| n.contains("Select a Session")));
    assert!(h.native.calls.try_recv().is_err());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn explicit_escape_sends_literal_extension_text() {
    let mut h = Harness::opened().await;
    h.type_text("//fixture:show text");
    h.press(KeyCode::Enter);
    let call = h.next_call().await;
    let users = call.users();
    assert_eq!(users.len(), 1);
    assert_eq!(users[0].split_once("\n\n").unwrap().1, "/fixture:show text");
    call.text("ok");
    call.finish();
    h.until(|app| !app.is_busy()).await;
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn f8_blocks_reserved_edits_but_can_retry_the_original_literal() {
    use crate::app::unconfirmed::ReviewMode;

    let mut h = Harness::opened().await;
    h.type_text("//fixture:show original");
    h.press(KeyCode::Enter);
    let id = h.app.dock.local_inputs[0].id;
    h.app.on_msg(Msg::LocalPushed(
        id,
        Err(CallError::WaitTimeout { wait_timeout_ms: 1 }),
    ));
    let call = h.next_call().await;
    h.until(|app| app.is_busy()).await;
    call.text("ok");
    call.finish();
    h.until(|app| !app.is_busy()).await;

    h.press(KeyCode::F(8));
    h.press(KeyCode::Char('e'));
    let edited = "/fixture:show edited";
    h.app.dock.unconfirmed_editor.set_text(edited);
    h.press(KeyCode::Enter);
    h.press(KeyCode::Char('y'));
    assert!(
        matches!(h.app.overlay, Overlay::Unconfirmed { mode: ReviewMode::Edit(i), .. } if i == id)
    );
    assert_eq!(h.app.dock.unconfirmed_editor.text(), edited);
    assert!(h.notices().iter().any(|n| n.contains("Reserved extension")));
    assert_eq!(h.app.dock.local_inputs.len(), 1);
    assert!(h.native.calls.try_recv().is_err());

    h.press(KeyCode::Esc);
    h.press(KeyCode::Char('r'));
    h.press(KeyCode::Char('y'));
    let retry = &h.app.dock.local_inputs[1];
    assert_eq!(retry.retry_of, Some(id));
    assert_eq!(retry.entry.text(), "/fixture:show original");
    assert_ne!(retry.message_id, h.app.dock.local_inputs[0].message_id);
    let call = h.next_call().await;
    h.until(|app| app.is_busy()).await;
    call.text("ok");
    call.finish();
    h.until(|app| !app.is_busy()).await;
    h.finish().await;
}

fn pending(h: &Harness) -> (u64, ExtensionCallResult) {
    let Overlay::ExtensionView(panel) = &h.app.overlay else {
        panic!()
    };
    assert!(panel.loading());
    (
        panel.panel_instance_id,
        ExtensionCallResult {
            host_incarnation: panel.host_incarnation.clone(),
            config_revision: panel.config_revision,
            operation_id: panel.operation_id.clone(),
            extension_id: panel.extension_id.clone(),
            command: panel.command.clone(),
            data: json!({"count":123, "rows":vec![0; 3000]}),
        },
    )
}

#[tokio::test(start_paused = true)]
async fn host_scope_ignores_selected_session_and_navigation() {
    let mut h = Harness::opened().await;
    let ExtensionsState::Ready(mut snapshot) = catalog(&h, true) else {
        panic!()
    };
    snapshot.packages[0].commands[0].scope = ExtensionCommandScope::Host;
    h.app.catalog.extensions = ExtensionsState::Ready(snapshot);
    assert!(h.app.resident.current().is_some());
    h.app.open_extension("fixture", "show", "").unwrap();
    let Overlay::ExtensionView(panel) = &h.app.overlay else {
        panic!()
    };
    assert!(panel.session_ref.is_none() && panel.session_revision.is_none());
    let (instance, result) = pending(&h);
    h.app.resident.select(None);
    assert!(
        h.app
            .on_msg(Msg::ExtensionCalled(instance, Ok(Box::new(result))))
    );
    let screen = h.render_text(100, 24);
    assert!(screen.contains("\"count\": 123"));
    h.press(KeyCode::Char('q'));
    h.app.open_extension("fixture", "show", "").unwrap();
    let (instance, result) = pending(&h);
    h.press(KeyCode::Esc);
    assert!(h.notices().iter().any(|n| n.contains("not cancelled")));
    assert!(
        !h.app
            .on_msg(Msg::ExtensionCalled(instance, Ok(Box::new(result))))
    );
    assert!(h.app.overlay.is_none());
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn session_view_only_shows_current_bounded_json_and_consumes_paste() {
    let mut h = Harness::opened().await;
    h.app.catalog.extensions = catalog(&h, true);
    h.type_text("/fixture:sh");
    assert_eq!(h.app.palette_rows()[0].0, "fixture:show");
    assert!(h.render_text(100, 24).contains("/fixture:show"));
    h.press(KeyCode::Tab);
    h.type_text("two words");
    h.press(KeyCode::Enter);
    let Overlay::ExtensionView(panel) = &h.app.overlay else {
        panic!()
    };
    assert_eq!(panel.session_ref.as_ref(), Some(&h.native.target));
    assert_eq!(
        panel.session_revision,
        Some(h.app.resident.current().unwrap().info.config_revision)
    );
    let (instance, result) = pending(&h);
    let reply = |id| Msg::ExtensionCalled(id, Ok(Box::new(result.clone())));
    assert!(!h.app.on_msg(reply(instance - 1)));
    assert!(h.render_text(100, 24).contains("Loading"));
    assert!(h.app.on_msg(reply(instance)));
    assert!(!h.app.on_msg(reply(instance)));
    h.app.on_paste("ignored");
    assert_eq!(h.app.composer.text(), "");
    assert!(h.render_text(100, 24).contains("\"count\": 123"));
    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let area = h.app.view.view_surface.as_ref().unwrap().area;
    let mouse = |kind, row| MouseEvent {
        kind,
        column: area.x + 1,
        row,
        modifiers: KeyModifiers::NONE,
    };
    assert!(h.app.on_mouse(mouse(MouseEventKind::ScrollDown, area.y)));
    h.render_text(100, 24);
    assert!(matches!(&h.app.overlay, Overlay::ExtensionView(panel) if panel.scroll == 1));
    let down = MouseEventKind::Down(MouseButton::Left);
    let drag = MouseEventKind::Drag(MouseButton::Left);
    assert!(h.app.on_mouse(mouse(down, area.y)));
    assert!(h.app.on_mouse(mouse(drag, area.bottom())));
    assert!(matches!(&h.app.overlay, Overlay::ExtensionView(panel) if panel.scroll == 2));
    h.app.view.clear_selection();
    h.press(KeyCode::End);
    assert!(h.render_text(100, 24).contains("JSON truncated"));
    h.press(KeyCode::Esc);
    h.app.open_extension("fixture", "show", "").unwrap();
    assert!(!h.app.on_msg(reply(instance)));
    let (next, mut result) = pending(&h);
    result.operation_id = OperationId::new().unwrap();
    assert!(
        h.app
            .on_msg(Msg::ExtensionCalled(next, Ok(Box::new(result))))
    );
    assert!(h.render_text(100, 24).contains("context mismatch"));
    h.press(KeyCode::Esc);
    h.app.open_extension("fixture", "show", "").unwrap();
    let (next, result) = pending(&h);
    h.app.resident.select(None);
    assert!(
        h.app
            .on_msg(Msg::ExtensionCalled(next, Ok(Box::new(result))))
    );
    assert!(h.app.overlay.is_none());
    h.finish().await;
}
