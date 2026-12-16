use crossterm::event::{KeyCode, KeyModifiers};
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
                requires_session: false,
            }]
        }
        fn call(
            &self,
            ctx: CommandContext,
        ) -> futures_util::future::BoxFuture<'_, Result<CommandOutput, Fault>> {
            Box::pin(async move {
                Ok(CommandOutput {
                    data: json!({"args":ctx.args, "cursor":ctx.cursor, "session":ctx.session}),
                    next_cursor: Some("two".into()),
                    revision_token: None,
                    actions: vec![],
                    raw_view: None,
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
    let mut previous = None;
    for (key, cursor) in [(KeyCode::Enter, None), (KeyCode::Char('n'), Some("two"))] {
        assert!(app.on_key(key.into()).is_none());
        assert!(matches!(&app.overlay, Overlay::ExtensionView(panel) if panel.loading));
        until(
            &mut app,
            &mut messages,
            |app| matches!(&app.overlay, Overlay::ExtensionView(panel) if !panel.loading),
        )
        .await;
        let Overlay::ExtensionView(panel) = &app.overlay else {
            panic!()
        };
        let result = panel
            .result
            .as_ref()
            .unwrap_or_else(|| panic!("{:?}", panel.error));
        assert_eq!(
            result.data,
            json!({"args":{"count":4}, "cursor":cursor, "session":null})
        );
        assert_ne!(previous.as_ref(), Some(&result.operation_id));
        previous = Some(result.operation_id.clone());
    }
    finish_host(app, messages, host, client).await;
}

fn catalog(h: &Harness, enabled: bool) -> ExtensionsState {
    ExtensionsState::Ready(HostExtensionsSnapshot {
        host_incarnation: h.native.client.initial_info().host_incarnation.clone(),
        config_revision: ConfigRevision::default(),
        external_agents: vec![],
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
            external_agent: None,
            commands: vec![ExtensionCommandDescription {
                name: "show".into(),
                description: "Show fixture".into(),
                requires_session: true,
            }],
        }],
    })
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

#[tokio::test(start_paused = true)]
async fn global_action_cannot_bypass_view_or_item_safeguards() {
    let mut h = Harness::opened().await;
    h.app.catalog.extensions = catalog(&h, true);
    h.type_text("/fixture:show");
    h.press(KeyCode::Enter);
    let Overlay::ExtensionView(panel) = &h.app.overlay else {
        panic!()
    };
    let guarded =
        json!({"id":"change","label":"Change","confirm":"Proceed?","requires_revision_token":true});
    let result = ExtensionCallResult {
        host_incarnation: panel.host_incarnation.clone(),
        config_revision: panel.config_revision,
        operation_id: OperationId::new().unwrap(),
        extension_id: panel.extension_id.clone(),
        command: panel.command.clone(),
        data: json!(null),
        revision_token: None,
        next_cursor: None,
        actions: serde_json::from_value(json!([
            {"id":"change","label":"Change","requires_revision_token":false}
        ]))
        .unwrap(),
        view_warning: None,
        view: Some(
            serde_json::from_value(json!({
                "kind":"list", "title":"Rows", "actions":[guarded], "items":[
                    {"id":"1","title":"First"},
                    {"id":"2","title":"Second","actions":[guarded]}
                ]
            }))
            .unwrap(),
        ),
    };
    let reply = Msg::ExtensionCalled(
        panel.panel_instance_id,
        panel.request_seq,
        Ok(Box::new(result)),
    );
    assert!(h.app.on_msg(reply));
    for item in [None, Some("2")] {
        let Overlay::ExtensionView(panel) = &h.app.overlay else {
            panic!()
        };
        let actions = panel.actions();
        assert_eq!(actions.len(), 1);
        assert_eq!(actions[0].0, item);
        assert_eq!(actions[0].1.confirm.as_deref(), Some("Proceed?"));
        assert!(actions[0].1.requires_revision_token);
        h.press(KeyCode::Enter);
        assert!(
            h.notices()
                .iter()
                .any(|n| n.contains("requires a revision token"))
        );
        h.press(KeyCode::Down);
    }
    h.finish().await;
}

#[tokio::test(start_paused = true)]
async fn panel_correlates_replies_filters_confirms_and_closes_without_reopening() {
    let mut h = Harness::opened().await;
    h.app.catalog.extensions = catalog(&h, true);
    h.type_text("/fixture:sh");
    assert_eq!(h.app.palette_rows()[0].0, "fixture:show");
    assert!(h.render_text(100, 24).contains("/fixture:show"));
    h.press(KeyCode::Tab);
    h.type_text("two words");
    h.press(KeyCode::Enter);
    assert!(h.app.overlay.is_view());
    let Overlay::ExtensionView(panel) = &h.app.overlay else {
        panic!()
    };
    assert_eq!(panel.args, Some(json!("two words")));
    assert_eq!(panel.session_ref.as_ref(), Some(&h.native.target));
    let instance = panel.panel_instance_id;
    let seq = panel.request_seq;
    let mut result = ExtensionCallResult {
        host_incarnation: panel.host_incarnation.clone(), config_revision: panel.config_revision,
        operation_id: OperationId::new().unwrap(), extension_id: panel.extension_id.clone(), command: panel.command.clone(),
        data: json!({"fallback":123}), revision_token: Some("v1".into()), next_cursor: Some("page2".into()), actions: vec![], view_warning: None,
        view: Some(serde_json::from_value(json!({"kind":"list", "title":"Rows\n\u{1b}[31mTest", "summary":"Overview", "items":[
            {"id":"1","title":"First"}, {"id":"2","title":"Second","subtitle":"Details","badge":"active", "actions":[{"id":"change","label":"Change","confirm":"Proceed?","requires_revision_token":true}]}
        ]})).unwrap()),
    };
    let reply = |seq, result: &ExtensionCallResult| {
        Msg::ExtensionCalled(instance, seq, Ok(Box::new(result.clone())))
    };
    assert!(!h.app.on_msg(reply(seq - 1, &result)));
    assert!(h.render_text(100, 24).contains("Loading"));
    assert!(h.app.on_msg(reply(seq, &result)));
    h.press(KeyCode::Down);
    let text = h.render_text(100, 24);
    for value in [
        "Rows Test",
        "Overview",
        "Second",
        "Details",
        "active",
        "Change",
        "next page",
    ] {
        assert!(text.contains(value), "{value}: {text}");
    }
    assert!(!text.contains('\u{1b}'));
    h.type_text("/sec");
    h.press(KeyCode::Enter);
    assert!(!h.render_text(100, 24).contains("First"));
    h.press(KeyCode::Enter);
    let Overlay::Confirm {
        action: Action::ExtensionAction { input, .. },
        return_to: Some(parent),
        ..
    } = &h.app.overlay
    else {
        panic!()
    };
    assert_eq!(input.item_id.as_deref(), Some("2"));
    assert_eq!(input.revision_token.as_deref(), Some("v1"));
    assert!(
        matches!(parent.as_ref(), Overlay::ExtensionView(p) if p.request_seq == seq && !p.loading)
    );
    h.press(KeyCode::Esc);
    h.press(KeyCode::Enter);
    h.press(KeyCode::Char('y'));
    assert!(
        matches!(&h.app.overlay, Overlay::ExtensionView(p) if p.loading && p.request_seq == seq + 1)
    );
    assert!(!h.app.on_msg(reply(seq, &result)));
    result.view = Some(
        serde_json::from_value(json!({"kind":"detail", "title":"Report", "sections":[
            {"kind":"key_values","items":[{"key":"Count","value":"42"}]},
            {"kind":"markdown","content":"**Summary**"},
            {"kind":"table","table":{"columns":["Name","Code"],"rows":[["Alice","B"]]}}
        ]}))
        .unwrap(),
    );
    assert!(h.app.on_msg(reply(seq + 1, &result)));
    let text = h.render_text(100, 24);
    for value in ["Report", "Count", "42", "Summary", "Name", "Alice"] {
        assert!(text.contains(value), "{text}");
    }
    assert!(!text.contains("**Summary**"));
    h.press(KeyCode::Char('n'));
    result.view = None;
    result.view_warning = Some("Invalid view".into());
    assert!(h.app.on_msg(reply(seq + 2, &result)));
    let text = h.render_text(100, 24);
    assert!(
        text.contains("Invalid view") && text.contains("\"fallback\": 123"),
        "{text}"
    );
    h.press(KeyCode::Char('n'));
    h.press(KeyCode::Esc);
    assert!(h.app.overlay.is_none());
    assert!(h.notices().iter().any(|n| n.contains("not cancelled")));
    assert!(!h.app.on_msg(reply(seq + 3, &result)));
    h.app.composer.set_text("/fixture:show");
    h.press(KeyCode::Enter);
    assert!(!h.app.on_msg(reply(seq, &result)));
    assert!(
        matches!(&h.app.overlay, Overlay::ExtensionView(p) if p.loading && p.panel_instance_id != instance)
    );
    h.press(KeyCode::Esc);
    h.finish().await;
}
