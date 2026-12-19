use crossterm::event::KeyCode;
use minicore_host_core::NetworkStatus;

use super::harness::Harness;
use crate::app::{Action, Msg, Overlay, actions::RemoteStartup};

#[tokio::test]
async fn remote_command_hands_off_control_rotates_key_and_reclaims_on_escape() {
    let mut harness = Harness::opened().await;
    assert!(harness.app.can_operate());

    // Start plain local WS on an ephemeral loopback port (no TLS paths configured).
    harness
        .app
        .on_action(Action::RemoteStart(Some("ws://127.0.0.1:0".into())));
    harness.until(|app| app.host.remote.is_some()).await;

    assert!(matches!(
        harness.app.overlay,
        Overlay::Remote { show_key: true, .. }
    ));
    assert!(!harness.app.can_operate());
    let key1 = harness.app.host.remote.as_ref().unwrap().access_key.clone();
    assert_eq!(key1.len(), 24);

    // Overlay renders the address, listening mode, and plaintext access key.
    let screen = harness.render_text(100, 28);
    assert!(screen.contains("Remote WS · waiting for web"), "{screen}");
    assert!(screen.contains(&key1), "{screen}");
    assert!(screen.contains("reverse proxy / CF -> WSS"), "{screen}");

    // Press 's' to hide the key.
    harness.press(KeyCode::Char('s'));
    let masked = harness.render_text(100, 28);
    assert!(!masked.contains(&key1), "{masked}");
    assert!(masked.contains("••••"), "{masked}");

    // A remote network peer connects with the generated key and becomes operator.
    let host = harness.app.host.client.host().unwrap();
    let remote_conn = host.connect_network(&key1).unwrap();
    assert!(remote_conn.initial_info().can_operate);
    harness
        .until(|app| {
            app.host.remote.as_ref().is_some_and(|r| {
                r.status
                    == NetworkStatus {
                        connections: 1,
                        operator_is_network: true,
                    }
            })
        })
        .await;
    let active = harness.render_text(100, 28);
    assert!(active.contains("Remote WS · web operating"), "{active}");

    // Press 'r' to rotate key: generates a fresh key and kicks the old network peer.
    harness.press(KeyCode::Char('r'));
    let key2 = harness.app.host.remote.as_ref().unwrap().access_key.clone();
    assert_ne!(key1, key2);
    assert!(host.connect_network(&key1).is_err());
    let remote_conn2 = host.connect_network(&key2).unwrap();
    assert!(remote_conn2.initial_info().can_operate);

    // Press Esc to stop remote access, revoke remote peer, and reclaim terminal operator control.
    harness.press(KeyCode::Esc);
    assert!(harness.app.host.remote.is_none());
    assert!(harness.app.overlay.is_none());
    assert!(harness.app.can_operate());
    assert!(host.connect_network(&key2).is_err());
}

#[tokio::test]
async fn fixed_remote_key_survives_restart_and_cannot_be_rotated_in_memory() {
    let mut h = Harness::opened().await;
    let host = h.app.host.client.host().unwrap();
    let key = crate::host::remote::generate_access_key().unwrap();
    h.app.host.remote_config.access_key = Some(key.clone());

    for _ in 0..2 {
        h.type_text("/remote ws://127.0.0.1:0");
        h.press(KeyCode::Enter);
        h.until(|app| app.host.remote.is_some()).await;
        let screen = h.render_text(100, 28);
        assert!(screen.contains("•••••••• (fixed)"));
        assert!(!screen.contains(&key) && !screen.contains("rotate key"));
        h.press(KeyCode::Char('s'));
        assert!(h.render_text(100, 28).contains(&key));

        assert!(host.connect_network("wrong").is_err());
        let peer = host.connect_network(&key).unwrap();
        assert!(peer.initial_info().can_operate);
        h.press(KeyCode::Char('r'));
        assert!(h.notices().iter().any(|msg| msg.contains("Fixed key")));
        assert!(host.network_status().operator_is_network);
        h.press(KeyCode::Esc);
        assert!(host.connect_network(&key).is_err());
        assert!(h.app.can_operate());
    }
    h.finish().await;
}

#[tokio::test]
async fn missing_remote_key_variable_does_not_start_a_random_listener() {
    let mut h = Harness::opened().await;
    h.app.host.remote_config.access_key = Some("$MINICORE_TEST_MISSING_REMOTE_KEY".into());
    h.type_text("/remote ws://127.0.0.1:0");
    h.press(KeyCode::Enter);
    h.until(|app| app.host.remote_start == RemoteStartup::Idle)
        .await;
    assert!(h.app.host.remote.is_none() && h.app.can_operate());
    assert!(
        h.notices()
            .iter()
            .any(|msg| msg.contains("remote.access_key"))
    );
    h.finish().await;
}

#[tokio::test]
async fn remote_rejects_mismatched_tls_pair() {
    let mut harness = Harness::opened().await;
    harness.app.host.remote_config.tls_cert = Some("/nonexistent/cert.pem".into());
    harness.app.host.remote_config.tls_key = None;

    harness
        .app
        .on_action(Action::RemoteStart(Some("wss://127.0.0.1:0".into())));
    assert_eq!(harness.app.host.remote_start, RemoteStartup::Idle);

    assert!(harness.app.host.remote.is_none());
    assert!(harness.app.can_operate());
    assert!(
        harness
            .notices()
            .iter()
            .any(|msg| msg.contains("tls_cert") && msg.contains("tls_key")),
        "{:?}",
        harness.notices()
    );
}

#[tokio::test]
async fn remote_off_cancels_pending_start_before_handoff_and_key_replacement() {
    let mut h = Harness::opened().await;
    let host = h.app.host.client.host().unwrap();
    h.type_text("/remote ws://127.0.0.1:0");
    h.press(KeyCode::Enter);
    let RemoteStartup::Pending(generation) = h.app.host.remote_start else {
        panic!("expected pending startup");
    };

    // Hold the completed loopback startup outside the reducer until after /remote off.
    let result = take_start(&mut h, generation).await;
    let cancelled_key = result.as_ref().unwrap().access_key.clone();
    h.type_text("/remote off");
    h.press(KeyCode::Enter);
    assert_eq!(
        h.app.host.remote_start,
        RemoteStartup::Cancelling(generation)
    );
    assert!(h.app.host.remote.is_none());
    assert!(h.app.can_operate());

    // Do not overlap startups: dropping the old server revokes its Host key override.
    h.type_text("/remote ws://127.0.0.1:0");
    h.press(KeyCode::Enter);
    assert_eq!(
        h.app.host.remote_start,
        RemoteStartup::Cancelling(generation)
    );
    h.press(KeyCode::F(1));
    assert!(matches!(h.app.overlay, Overlay::Help(_)));
    assert!(h.app.on_msg(Msg::RemoteStarted(generation, result)));
    assert_eq!(h.app.host.remote_start, RemoteStartup::Idle);
    assert!(h.app.host.remote.is_none());
    assert!(matches!(h.app.overlay, Overlay::Help(_)));
    assert!(host.connect_network(&cancelled_key).is_err());
    h.another_session().await; // The actual Host still recognizes terminal operation rights.

    h.press(KeyCode::Esc);
    h.app.host.remote_config.access_key = Some("  ".into());
    h.type_text("/remote ws://127.0.0.1:0");
    h.press(KeyCode::Enter);
    h.until(|app| app.host.remote.is_some()).await;
    let fresh_key = h.app.host.remote.as_ref().unwrap().access_key.clone();
    assert_ne!(fresh_key, cancelled_key);
    let connection = host.connect_network(&fresh_key).unwrap();
    assert!(connection.initial_info().can_operate);
    h.press(KeyCode::Esc);
    assert!(host.connect_network(&fresh_key).is_err());
    h.another_session().await;
    h.finish().await;
}

#[tokio::test]
async fn remote_supports_protocol_config_command_override_external_ipv4_ipv6_and_restart() {
    let mut harness = Harness::opened().await;
    // Config specifies ws:// with public_url and TLS cert paths; explicit ws://
    // in config must stay plain WS and display public_url when no CLI override is given.
    harness.app.host.remote_config.listen = Some("ws://127.0.0.1:0".into());
    harness.app.host.remote_config.public_url = Some("wss://proxy.example.com/".into());
    harness.app.host.remote_config.tls_cert = Some("/nonexistent/cert.pem".into());
    harness.app.host.remote_config.tls_key = Some("/nonexistent/key.pem".into());

    harness.app.on_action(Action::RemoteStart(None));
    harness.until(|app| app.host.remote.is_some()).await;
    let first_key = {
        let remote = harness.app.host.remote.as_ref().unwrap();
        assert!(!remote.tls);
        assert_eq!(remote.display_url, "wss://proxy.example.com/");
        assert!(remote.used_public_url);
        remote.access_key.clone()
    };

    // Invalid protocol override while running reports an error without dropping the live server.
    harness
        .app
        .on_action(Action::RemoteStart(Some("http://0.0.0.0:0".into())));
    assert!(
        harness
            .notices()
            .iter()
            .any(|msg| msg.contains("unsupported remote protocol")),
        "{:?}",
        harness.notices()
    );
    assert_eq!(
        harness.app.host.remote.as_ref().unwrap().access_key,
        first_key,
        "invalid override must keep existing remote listener intact"
    );

    // Command override with ws://0.0.0.0:0 hot-restarts onto IPv4 all-interfaces external bind
    // and derives display_url from the overridden endpoint rather than stale config public_url.
    harness
        .app
        .on_action(Action::RemoteStart(Some("ws://0.0.0.0:0".into())));
    harness
        .until(|app| {
            app.host
                .remote
                .as_ref()
                .is_some_and(|r| r.listen_addr.ip().is_unspecified() && r.listen_addr.is_ipv4())
        })
        .await;
    let second_key = {
        let remote = harness.app.host.remote.as_ref().unwrap();
        assert!(!remote.tls);
        assert!(remote.is_external());
        assert!(remote.is_wildcard());
        assert!(!remote.used_public_url);
        assert!(remote.display_url.starts_with("ws://0.0.0.0:"));
        assert_ne!(remote.access_key, first_key);
        remote.access_key.clone()
    };
    let screen_v4 = harness.render_text(100, 30);
    assert!(screen_v4.contains("external · all IPv4"), "{screen_v4}");
    assert!(
        screen_v4.contains("Exposed on non-loopback interface over plain WS"),
        "{screen_v4}"
    );
    assert!(
        screen_v4.contains("listening on all IPv4 interfaces"),
        "{screen_v4}"
    );

    // Command override with IPv6 loopback hot-restarts cleanly onto [::1].
    harness
        .app
        .on_action(Action::RemoteStart(Some("ws://[::1]:0".into())));
    harness
        .until(|app| {
            app.host
                .remote
                .as_ref()
                .is_some_and(|r| r.listen_addr.is_ipv6())
        })
        .await;
    {
        let remote = harness.app.host.remote.as_ref().unwrap();
        assert!(remote.listen_addr.is_ipv6());
        assert!(!remote.is_external());
        assert!(remote.display_url.starts_with("ws://[::1]:"));
        assert_ne!(remote.access_key, second_key);
    }

    // Explicit wss:// without TLS cert/key fails before stopping the live listener.
    harness.app.host.remote_config.tls_cert = None;
    harness.app.host.remote_config.tls_key = None;
    let live_gen = harness.app.host.remote.as_ref().unwrap().generation;
    let live_key = harness.app.host.remote.as_ref().unwrap().access_key.clone();
    harness
        .app
        .on_action(Action::RemoteStart(Some("wss://[::1]:0".into())));
    assert_eq!(
        harness.app.host.remote.as_ref().unwrap().access_key,
        live_key,
        "invalid TLS override must keep existing remote listener intact"
    );
    // Explicit wss:// pointing at nonexistent TLS files also fails before stopping the live WS listener.
    harness.app.host.remote_config.tls_cert = Some("/nonexistent/cert.pem".into());
    harness.app.host.remote_config.tls_key = Some("/nonexistent/key.pem".into());
    harness
        .app
        .on_action(Action::RemoteStart(Some("wss://[::1]:0".into())));
    harness
        .until(|app| app.host.remote_start == RemoteStartup::Idle)
        .await;
    assert!(
        harness
            .notices()
            .last()
            .is_some_and(|msg| msg.contains("cannot read TLS certificate chain")),
        "{:?}",
        harness.notices()
    );
    assert_eq!(
        harness.app.host.remote.as_ref().unwrap().generation,
        live_gen,
        "unreadable TLS files must not restart existing remote listener"
    );
    assert_eq!(
        harness.app.host.remote.as_ref().unwrap().access_key,
        live_key,
        "unreadable TLS files must keep existing remote listener intact"
    );
    let host = harness.app.host.client.host().unwrap();
    assert!(
        host.connect_network(&live_key).is_ok(),
        "existing WS listener must remain usable after failed TLS switch"
    );
    harness.app.host.remote_config.tls_cert = None;
    harness.app.host.remote_config.tls_key = None;
    harness.press(KeyCode::Esc);
    assert!(harness.app.host.remote.is_none());
    // Explicit empty/whitespace remote.listen is rejected rather than defaulting to plain WS.
    harness.app.host.remote_config.listen = Some("   ".into());
    harness.app.on_action(Action::RemoteStart(None));
    assert_eq!(harness.app.host.remote_start, RemoteStartup::Idle);
    assert!(harness.app.host.remote.is_none());
    assert!(
        harness
            .notices()
            .iter()
            .any(|msg| msg.contains("remote listen address is empty")),
        "{:?}",
        harness.notices()
    );
    harness.app.host.remote_config.listen = None;
    harness
        .app
        .on_action(Action::RemoteStart(Some("wss://[::1]:0".into())));
    assert_eq!(harness.app.host.remote_start, RemoteStartup::Idle);
    assert!(harness.app.host.remote.is_none());
    assert!(harness.app.can_operate());
    assert!(
        harness
            .notices()
            .iter()
            .any(|msg| msg.contains("wss:// requires remote.tls_cert and remote.tls_key")),
        "{:?}",
        harness.notices()
    );
    harness.finish().await;
}

#[tokio::test]
async fn remote_exit_rebuilds_history_after_remote_tree_select() {
    use minicore_host_protocol::{
        MessageId, MessageInput, MessageMode, SendMessage, SessionTreeRequest,
        SessionTreeSelectRequest,
    };

    use crate::transcript::Block;

    let mut harness = Harness::opened().await;
    let target = minicore_host_protocol::SessionTarget::from(&harness.native.target);

    harness
        .app
        .on_action(Action::RemoteStart(Some("ws://127.0.0.1:0".into())));
    harness.until(|app| app.host.remote.is_some()).await;
    let key = harness.app.host.remote.as_ref().unwrap().access_key.clone();
    let host = harness.app.host.client.host().unwrap();
    let remote_conn = host.connect_network(&key).unwrap();
    assert!(remote_conn.initial_info().can_operate);
    let caller = remote_conn.caller();

    for (prompt, reply) in [
        ("remote prompt one", "remote reply one"),
        ("remote prompt two", "remote reply two"),
    ] {
        host.send(
            &caller,
            SendMessage::new(
                MessageInput {
                    message_id: MessageId::new().unwrap(),
                    mode: MessageMode::FollowUp,
                    text: prompt.into(),
                    in_reply_to: None,
                },
                target.clone(),
            ),
        )
        .unwrap();
        let call = harness.next_call().await;
        call.text(reply);
        call.finish();
        harness
            .until(|app| {
                let session = app.resident.current().unwrap();
                !session.is_busy()
                    && !session.history_gate.loading
                    && session.transcript.blocks().iter().any(|block| {
                        matches!(
                            block,
                            Block::Assistant {
                                text,
                                streaming: false,
                                ..
                            } if text == reply
                        )
                    })
            })
            .await;
    }
    assert_eq!(
        harness.app.resident.current().unwrap().history_upper_bound,
        6
    );

    let tree = host
        .session_tree(&caller, &target, SessionTreeRequest::default())
        .await
        .unwrap();
    let turn1 = tree
        .data
        .nodes
        .iter()
        .find(|node| node.prompt.as_deref() == Some("remote prompt one"))
        .unwrap()
        .turn_id
        .clone();
    host.session_tree_select(
        &caller,
        &target,
        SessionTreeSelectRequest {
            binding: minicore_host_protocol::BindingExpectation::Current {},
            reset_remote: false,
            turn_id: Some(turn1.clone()),
            edit_prompt: false,
        },
    )
    .await
    .unwrap();

    harness.press(KeyCode::Esc);
    assert!(harness.app.host.remote.is_none());
    assert!(harness.app.overlay.is_none());
    assert!(harness.app.can_operate());
    harness
        .until(|app| {
            let session = app.resident.current().unwrap();
            !session.history_gate.loading
                && !session.inputs_gate.loading
                && !session.context_gate.loading
                && session.history_upper_bound == 3
        })
        .await;

    {
        let session = harness.app.resident.current().unwrap();
        assert_eq!(session.history_upper_bound, 3);
        assert!(session.transcript.blocks().iter().any(|block| {
            matches!(block, Block::Assistant { text, .. } if text == "remote reply one")
        }));
        assert!(!session.transcript.blocks().iter().any(|block| {
            matches!(block, Block::User { text, .. } if text == "remote prompt two")
        }));
        assert!(!session.transcript.blocks().iter().any(|block| {
            matches!(block, Block::Assistant { text, .. } if text == "remote reply two")
        }));
        assert!(
            harness.app.feedback.last_error.is_none(),
            "{:?}",
            harness.app.feedback.last_error
        );
    }
    let screen = harness.render_text(100, 28);
    assert!(screen.contains("remote reply one"), "{screen}");
    assert!(!screen.contains("remote prompt two"), "{screen}");
    assert!(!screen.contains("remote reply two"), "{screen}");

    // Also verify same-length branch switch (anchor_mismatch) when upper_bound stays equal.
    harness
        .app
        .on_action(Action::RemoteStart(Some("ws://127.0.0.1:0".into())));
    harness.until(|app| app.host.remote.is_some()).await;
    let key2 = harness.app.host.remote.as_ref().unwrap().access_key.clone();
    let remote_conn2 = host.connect_network(&key2).unwrap();
    let caller2 = remote_conn2.caller();

    host.send(
        &caller2,
        SendMessage::new(
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::FollowUp,
                text: "branch alpha prompt".into(),
                in_reply_to: None,
            },
            target.clone(),
        ),
    )
    .unwrap();
    let call_a = harness.next_call().await;
    call_a.text("branch alpha reply");
    call_a.finish();
    harness
        .until(|app| {
            let session = app.resident.current().unwrap();
            !session.is_busy()
                && !session.history_gate.loading
                && session.history_upper_bound == 6
                && session.transcript.blocks().iter().any(|block| {
                    matches!(
                        block,
                        Block::Assistant {
                            text,
                            streaming: false,
                            ..
                        } if text == "branch alpha reply"
                    )
                })
        })
        .await;

    host.session_tree_select(
        &caller2,
        &target,
        SessionTreeSelectRequest {
            binding: minicore_host_protocol::BindingExpectation::Current {},
            reset_remote: false,
            turn_id: Some(turn1),
            edit_prompt: false,
        },
    )
    .await
    .unwrap();
    host.send(
        &caller2,
        SendMessage::new(
            MessageInput {
                message_id: MessageId::new().unwrap(),
                mode: MessageMode::FollowUp,
                text: "branch beta prompt".into(),
                in_reply_to: None,
            },
            target,
        ),
    )
    .unwrap();
    let call_b = harness.next_call().await;
    call_b.text("branch beta reply");
    call_b.finish();
    harness
        .until(|app| {
            let session = app.resident.current().unwrap();
            !session.is_busy()
                && !session.history_gate.loading
                && session.transcript.blocks().iter().any(|block| {
                    matches!(
                        block,
                        Block::Assistant {
                            text,
                            streaming: false,
                            ..
                        } if text == "branch beta reply"
                    )
                })
        })
        .await;

    harness.press(KeyCode::Esc);
    harness
        .until(|app| {
            let session = app.resident.current().unwrap();
            !session.history_gate.loading
                && !session.inputs_gate.loading
                && !session.context_gate.loading
                && session.history_upper_bound == 6
        })
        .await;
    {
        let session = harness.app.resident.current().unwrap();
        assert_eq!(session.history_upper_bound, 6);
        assert!(session.transcript.blocks().iter().any(|block| {
            matches!(block, Block::Assistant { text, .. } if text == "branch beta reply")
        }));
        assert!(!session.transcript.blocks().iter().any(|block| {
            matches!(block, Block::User { text, .. } if text == "branch alpha prompt")
        }));
        assert!(!session.transcript.blocks().iter().any(|block| {
            matches!(block, Block::Assistant { text, .. } if text == "branch alpha reply")
        }));
        assert!(
            harness.app.feedback.last_error.is_none(),
            "{:?}",
            harness.app.feedback.last_error
        );
    }
    harness.finish().await;
}

async fn take_start(
    h: &mut Harness,
    generation: u64,
) -> Result<Box<crate::host::RemoteServer>, String> {
    crate::testing::real_bounded(async {
        loop {
            match h.messages.recv().await.unwrap() {
                Msg::RemoteStarted(id, result) if id == generation => break result,
                message => {
                    h.app.on_msg(message);
                }
            }
        }
    })
    .await
}

#[tokio::test]
async fn failed_operator_release_revokes_uninstalled_key() {
    let mut h = Harness::opened().await;
    let host = h.app.host.client.host().unwrap();
    h.app
        .on_action(Action::RemoteStart(Some("ws://127.0.0.1:0".into())));
    let RemoteStartup::Pending(id) = h.app.host.remote_start else {
        panic!("expected pending startup");
    };
    let server = take_start(&mut h, id).await.unwrap();
    let key = server.access_key.clone();
    h.app.host.client.close();
    h.app.on_msg(Msg::RemoteStarted(id, Ok(server)));
    assert_eq!(h.app.host.remote_start, RemoteStartup::Idle);
    assert!(h.app.host.remote.is_none());
    assert!(h.app.feedback.last_error.is_some());
    assert!(host.connect_network(&key).is_err());
    h.finish().await;
}

#[tokio::test]
async fn restart_ignores_late_events_and_accepts_immediate_failure_after_install() {
    let mut h = Harness::opened().await;
    let start = Action::RemoteStart(Some("ws://127.0.0.1:0".into()));
    h.app.on_action(start.clone());
    h.until(|app| app.host.remote.is_some()).await;
    let old = h.app.host.remote.as_ref().unwrap().generation;
    h.app.on_action(start);
    let RemoteStartup::Pending(id) = h.app.host.remote_start else {
        panic!("expected pending restart");
    };
    assert_ne!(old, id);
    let stale = || Msg::RemoteStarted(old, Err("stale startup".into()));
    assert!(!h.app.on_msg(stale()));
    assert_eq!(h.app.host.remote_start, RemoteStartup::Pending(id));
    let result = take_start(&mut h, id).await;
    assert!(h.app.on_msg(Msg::RemoteStarted(id, result)));
    assert!(!h.app.on_msg(stale()));
    assert!(!h.app.on_msg(Msg::RemoteStatus(
        old,
        NetworkStatus {
            connections: 10,
            operator_is_network: true,
        },
    )));
    assert!(!h.app.on_msg(Msg::RemoteFailed(old, "old listener".into())));
    let server = h.app.host.remote.as_ref().unwrap();
    assert_eq!(server.generation, id);
    assert_eq!(server.status.connections, 0);
    assert!(!h.app.can_operate());
    h.app.on_msg(Msg::RemoteFailed(id, "early failure".into()));
    assert!(h.app.host.remote.is_none());
    assert!(h.app.can_operate());
    assert!(h.notices().iter().any(|n| n.contains("early failure")));
    h.finish().await;
}
