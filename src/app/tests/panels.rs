use super::harness::Harness;
use crate::app::{
    Overlay,
    commands::{ExtensionInput, extension},
};
use crossterm::event::KeyCode;

#[tokio::test(start_paused = true)]
async fn reclaim_gate_rejects_disconnected_and_timed_out_workers() {
    use crate::app::panels::PanelSupervisor;
    let (tx, rx) = tokio::sync::watch::channel(false);
    assert!(
        PanelSupervisor::wait_for_stop(vec![rx.clone()], 5)
            .await
            .unwrap_err()
            .contains("timed out")
    );
    drop(tx);
    assert!(
        PanelSupervisor::wait_for_stop(vec![rx], 5)
            .await
            .unwrap_err()
            .contains("failed")
    );
}

#[tokio::test]
async fn reserved_grammar_never_becomes_a_prompt() {
    assert_eq!(
        extension("/agy:show arg"),
        Some(ExtensionInput::Backend {
            id: "agy",
            command: "show",
            args: "arg"
        })
    );
    assert_eq!(
        extension("/agy:ui:quota  one two "),
        Some(ExtensionInput::Panel {
            id: "agy",
            panel: "quota",
            arg: " one two "
        })
    );
    assert_eq!(extension("//agy:ui:quota"), None);
    let mut h = Harness::opened().await;
    for text in [
        "/foo:ui:",
        "/foo:bar:baz",
        "/:ui:x",
        "/foo:",
        "/foo:ui:x:y",
        "/agy:ui:-x",
        "/a:b!",
    ] {
        assert_eq!(extension(text), Some(ExtensionInput::InvalidReserved));
        h.app.composer.set_text(text);
        h.app.overlay = Overlay::Palette { selected: 0 };
        h.press(KeyCode::Enter);
        assert_eq!(h.app.composer.text(), text);
        assert!(h.notices().iter().any(|n| n.contains("Reserved")));
        assert!(h.app.dock.local_inputs.is_empty());
    }
    h.app.composer.set_text("//agy:ui:quota");
    h.press(KeyCode::Enter);
    let call = h.next_call().await;
    assert_eq!(
        call.users()[0].split_once("\n\n").unwrap().1,
        "/agy:ui:quota"
    );
    call.text("ok");
    call.finish();
    h.until(|a| !a.is_busy()).await;
    h.finish().await;
}

#[cfg(any(unix, windows))]
mod real {
    use super::*;
    use crate::{
        app::{
            Action, ActiveWorkspace, Answer, App, Msg,
            panels::{PanelCatalogState, PanelState},
        },
        config::ConfigDirectory,
        pty::{LaunchStage, PanelInstanceId, PanelKey, PtySignal},
        testing::{production::with_approval_tool, real_bounded},
    };
    use crossterm::event::{
        KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use serde_json::json;
    use tokio::time::{self, Duration, Instant};

    const FIXTURE: &str = "app::tests::panels::real::panel_fixture";
    const MARKER: &str = "minicore-panel-child";

    #[test]
    #[ignore = "PTY child launched by the panel tests"]
    fn panel_fixture() {
        // Extra positional arguments are additional exact libtest filters. Only
        // the child receives the marker, so `cargo test -- --ignored` won't block.
        let mut args = std::env::args();
        if !args.any(|arg| arg == MARKER) {
            return;
        }
        let args: Vec<_> = args.collect();
        if let Some(path) = args.first().and_then(|arg| arg.strip_prefix("stamp:")) {
            std::fs::write(path, "started").unwrap();
        }
        if std::env::var_os("PATH").is_none() {
            println!("\nPATH absent");
        }
        println!("\nREADY {} {}", 1 + args.len(), args.join(" "));
        assert!(std::io::stdin().read_line(&mut String::new()).unwrap() > 0);
        if args.iter().any(|arg| arg == "exit0") {
            std::process::exit(0);
        }
        std::process::exit(7);
    }

    fn setup(h: &mut Harness) -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let dir = ConfigDirectory::resolve(Some(temp.path()), None).unwrap();
        let command = std::env::current_exe().unwrap();
        let panel = |id: &str, slot: &str, backend: bool| {
            json!({
                "id":id, "title":id, "slot":slot, "requires_backend":backend,
                "command":command, "args":["--ignored", "--nocapture", "--exact", FIXTURE, MARKER]
            })
        };
        let json = json!({"extensions":{
            "agy":{"ui":{"tui":{"panels":[panel("desk","workspace",false),panel("quota","modal",false)]}}},
            "fixture":{"ui":{"tui":{"panels":[panel("backend","workspace",true),panel("local","workspace",false)]}}}
        }});
        std::fs::write(dir.extensions_file(), json.to_string()).unwrap();
        h.app.host.config_directory = Some(dir);
        h.app.reload_panels();
        temp
    }
    fn run(h: &mut Harness, text: &str) {
        h.app.composer.set_text(text);
        h.press(KeyCode::Enter);
    }
    async fn fresh_f6(h: &mut Harness) {
        time::pause();
        time::advance(Duration::from_millis(200)).await;
        h.press(KeyCode::F(6));
        time::resume();
    }
    async fn ready(h: &mut Harness) -> PanelInstanceId {
        h.until(|app| {
            app.focused_panel().is_some_and(|id| {
                app.panels.instances[&id]
                    .snapshot
                    .cells
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .contains("READY 1")
            })
        })
        .await;
        h.app.focused_panel().unwrap()
    }

    fn exclude_path_at(h: &mut Harness, stage: LaunchStage) {
        let host = h.app.host.client.host().unwrap();
        let ui = std::thread::current().id();
        h.app.panels.launch_hook = Some(std::sync::Arc::new(move |at| {
            if stage == at {
                assert_ne!(std::thread::current().id(), ui);
                // Do not let the worker continue until publication has completed.
                std::thread::scope(|scope| {
                    scope.spawn(|| host.exclude_tool_environment_variable("PATH"));
                });
            }
        }));
    }

    #[tokio::test]
    async fn worker_filters_live_host_exclusions_without_reading_host_json() {
        let mut h = Harness::opened().await;
        let temp = setup(&mut h);
        std::fs::write(temp.path().join("host.json"), "{").unwrap();
        h.app.reload_panels();
        assert_eq!(h.app.panels.choice_count(), 3);
        exclude_path_at(&mut h, LaunchStage::BeforeEnvironment);
        run(&mut h, "/agy:ui:desk");
        ready(&mut h).await;
        assert!(h.render_text(100, 25).contains("PATH absent"));
        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
    }

    #[tokio::test]
    async fn changed_exclusions_before_spawn_reject_the_launch_and_show_the_error() {
        let mut h = Harness::opened().await;
        let temp = setup(&mut h);
        let stamp = temp.path().join("started");
        exclude_path_at(&mut h, LaunchStage::BeforeSpawn);
        run(&mut h, &format!("/agy:ui:desk stamp:{}", stamp.display()));
        let id = h.app.focused_panel().unwrap();
        let panel = &h.app.panels.instances[&id];
        assert!(matches!(panel.state, PanelState::Failed(_)));
        assert!(panel.handle.is_none());
        assert!(h.render_text(120, 25).contains("exclusions changed"));
        h.app.shutdown_panels().await.unwrap();
        assert!(!stamp.try_exists().unwrap());
        h.finish().await;
    }

    #[tokio::test]
    async fn panel_write_errors_are_visible_without_moving_the_viewport_or_exit_target() {
        for command in ["/agy:ui:desk", "/agy:ui:quota"] {
            let mut h = Harness::opened().await;
            let _temp = setup(&mut h);
            run(&mut h, command);
            let id = ready(&mut h).await;
            h.render_text(100, 25);
            let viewport = h.app.hits.pty_viewport;
            let exit = h.app.hits.pty_exit_rect;
            h.app.panel_write_failed(crate::pty::PtyWriteError::Full);
            assert!(h.render_text(100, 25).contains("Queue full"));
            h.app.panels.instances[&id]
                .handle
                .as_ref()
                .unwrap()
                .request_stop();
            h.press(KeyCode::Char('x'));
            assert!(h.render_text(100, 25).contains("Input closed"));
            assert_eq!(h.app.hits.pty_viewport, viewport);
            assert_eq!(h.app.hits.pty_exit_rect, exit);
            h.app.shutdown_panels().await.unwrap();
            h.finish().await;
        }
    }

    #[tokio::test]
    async fn fuzzy_modal_command_requires_explicit_second_enter() {
        let mut h = Harness::opened().await;
        let _temp = setup(&mut h);
        h.type_text("/agyquota");
        h.press(KeyCode::Enter);
        assert_eq!(h.app.composer.text().trim(), "/agy:ui:quota");
        assert!(h.app.overlay.is_none());
        assert!(h.app.panels.instances.is_empty());
        let mut repeat = KeyEvent::from(KeyCode::Enter);
        repeat.kind = KeyEventKind::Repeat;
        assert!(h.app.on_key(repeat).is_none());
        assert!(h.app.overlay.is_none());
        assert!(h.app.panels.instances.is_empty());
        h.press(KeyCode::Enter);
        assert!(matches!(h.app.overlay, Overlay::PtyModal(_)));
        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
    }

    #[tokio::test]
    async fn stale_switcher_choice_never_opens_its_replacement_or_answers_approval() {
        let (native, mut provider) = real_bounded(with_approval_tool()).await;
        let mut h = Harness::from_native(native).await;
        let _temp = setup(&mut h);
        run(&mut h, "approval fixture");
        h.until(App::has_interaction).await;
        provider.request().await;
        time::pause();
        time::advance(crate::app::session::ARM_AFTER).await;
        assert!(Instant::now() >= h.app.resident.current().unwrap().armed_at);
        h.app.catalog.extensions = super::super::extensions::catalog(&h, true);
        h.app.reconcile_panels_with_host();
        h.press(KeyCode::F(6));
        for _ in 0..4 {
            time::advance(Duration::from_millis(100)).await;
            h.press(KeyCode::F(6));
            assert!(matches!(h.app.overlay, Overlay::PanelSwitcher(_)));
        }
        h.press(KeyCode::Down);
        h.press(KeyCode::Down);
        h.app.catalog.extensions = super::super::extensions::catalog(&h, false);
        h.app.reconcile_panels_with_host();
        assert_eq!(
            h.app.panels.choices("")[2].0,
            PanelKey::new("fixture", "local")
        );
        assert!(h.render_text(110, 25).contains("/fixture:ui:backend"));
        for _ in 0..3 {
            assert!(h.app.on_key(KeyEvent::from(KeyCode::Enter)).is_none());
            assert!(matches!(h.app.overlay, Overlay::PanelSwitcher(_)));
            assert!(
                h.notices()
                    .iter()
                    .any(|n| n.contains("/fixture:ui:backend unavailable"))
            );
            assert!(h.app.panels.instances.is_empty());
        }
        h.press(KeyCode::Esc);
        assert!(h.app.overlay.is_none());
        assert!(h.app.on_key(KeyEvent::from(KeyCode::Enter)).is_none());
        time::advance(crate::app::session::ARM_AFTER).await;
        h.press(KeyCode::F(6));
        assert!(matches!(h.app.overlay, Overlay::PanelSwitcher(_)));
        time::advance(Duration::from_millis(200)).await;
        h.press(KeyCode::F(6));
        assert!(h.app.overlay.is_none());
        assert!(h.app.on_key(KeyEvent::from(KeyCode::Enter)).is_none());
        time::resume();
        assert_eq!(provider.executions(), 0);
        h.app.on_action(Action::Answer(Answer::Deny));
        h.until(|a| !a.is_busy() && !a.has_interaction()).await;
        provider.request().await;
        h.finish().await;
        provider.finish().await;
    }

    #[tokio::test]
    async fn workspace_modal_completion_and_restart_use_immutable_frames() {
        let mut h = Harness::opened().await;
        let _temp = setup(&mut h);
        h.type_text("/agydesk");
        assert!(h.render_text(110, 25).contains("[workspace] desk"));
        h.press(KeyCode::Enter);
        assert!(h.app.panels.instances.is_empty());
        assert_eq!(h.app.composer.text().trim(), "/agy:ui:desk");
        h.press(KeyCode::Enter);
        let id = ready(&mut h).await;
        let screen = h.render_text(100, 30);
        assert!(
            screen.contains("[Panel] desk · /agy:ui:desk")
                && screen.contains("READY 1")
                && screen.contains("[Agent F6]"),
            "{screen}"
        );
        assert_eq!(h.app.panels.instances[&id].snapshot.rows, 24);
        h.app.sync_pty_viewport();
        h.until(|a| a.panels.instances[&id].snapshot.rows == 29)
            .await;
        let mut repeat = KeyEvent::from(KeyCode::F(6));
        repeat.kind = KeyEventKind::Repeat;
        h.app.on_key(repeat);
        assert_eq!(h.app.focused_panel(), Some(id));
        h.press(KeyCode::F(6));
        assert_eq!(h.app.workspace, ActiveWorkspace::Agent);
        assert!(matches!(
            h.app.panels.instances[&id].state,
            PanelState::Running
        ));
        fresh_f6(&mut h).await;
        assert!(matches!(h.app.overlay, Overlay::PanelSwitcher(_)));
        h.press(KeyCode::Down);
        h.press(KeyCode::Enter);
        let modal = ready(&mut h).await;
        assert!(matches!(h.app.overlay,Overlay::PtyModal(m) if m==modal));
        let screen = h.render_text(100, 30);
        assert!(
            screen.contains("/agy:ui:quota")
                && !screen.contains("[Panel] quota")
                && screen.contains("READY 1")
                && screen.contains("× F6"),
            "{screen}"
        );
        assert_eq!(h.app.hits.pty_viewport.unwrap().1.width, 69);
        let mut done = h.app.panels.instances[&modal]
            .handle
            .as_ref()
            .unwrap()
            .reclaimed();
        h.app.on_paste("one\ntwo");
        assert!(matches!(h.app.overlay, Overlay::PtyPasteConfirm { .. }));
        h.press(KeyCode::Esc);
        assert!(matches!(h.app.overlay, Overlay::PtyModal(_)));
        fresh_f6(&mut h).await;
        real_bounded(async {
            done.wait_for(|v| *v).await.unwrap();
        })
        .await;
        assert!(!h.app.panels.instances.contains_key(&modal));
        run(&mut h, "/agy:ui:desk");
        assert_eq!(h.app.focused_panel(), Some(id));
        h.screen(80, 24);
        let exit = h.app.hits.pty_exit_rect;
        assert!(h.app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: exit.x,
            row: exit.y,
            modifiers: KeyModifiers::NONE
        }));
        let line = format!("/agy:ui:desk {}", "x".repeat(4097));
        run(&mut h, &line);
        assert_eq!(h.app.composer.text(), line);
        assert!(h.app.overlay.is_none());
        // Composer normalization strips C0 bytes. Also exercise the launch boundary directly.
        h.app
            .open_pty_panel(PanelKey::new("agy", "desk"), "x\0y".into(), true);
        assert!(h.app.overlay.is_none());
        assert_eq!(h.app.composer.text(), line);
        run(&mut h, "/agy:ui:desk one ; two");
        assert!(matches!(
            h.app.overlay,
            Overlay::Confirm {
                action: Action::RestartPanel { .. },
                ..
            }
        ));
        h.press(KeyCode::Char('y'));
        h.until(|a| a.focused_panel().is_some_and(|new| new != id))
            .await;
        h.until(|app| {
            app.focused_panel().is_some_and(|cur| {
                cur != id
                    && app.panels.instances[&cur]
                        .snapshot
                        .cells
                        .iter()
                        .map(|cell| cell.text.as_str())
                        .collect::<String>()
                        .contains("READY 2 one ; two")
            })
        })
        .await;
        let new = h.app.focused_panel().unwrap();
        assert!(h.render_text(100, 24).contains("READY 2 one ; two"));
        for (instance_id, config_epoch) in [
            (id, h.app.panels.config_epoch),
            (new, h.app.panels.config_epoch + 1),
        ] {
            assert!(!h.app.on_msg(Msg::Pty(PtySignal::Exited {
                key: PanelKey::new("agy", "desk"),
                instance_id,
                config_epoch,
                code: Some(0),
                summary: String::new(),
                clean: true,
            })));
            assert!(matches!(
                h.app.panels.instances[&new].state,
                PanelState::Running
            ));
        }
        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
    }

    #[tokio::test]
    async fn modal_shell_renders_rounded_scrim_and_protects_cjk_left_border() {
        use ratatui::{
            Terminal,
            backend::TestBackend,
            layout::Rect,
            style::{Color, Modifier},
        };
        use unicode_width::UnicodeWidthStr;

        let mut h = Harness::opened().await;
        let _temp = setup(&mut h);
        run(
            &mut h,
            "只回复一个数字100\n只回复一个数字100\n只回复一个数字100\n只回复一个数字100\n只回复一个数字100",
        );
        let call = h.next_call().await;
        call.text("ok");
        call.finish();
        h.until(|a| !a.is_busy()).await;

        h.screen(100, 30);
        run(&mut h, "/agy:ui:quota");
        let modal = ready(&mut h).await;
        assert_eq!(h.app.panels.instances[&modal].snapshot.rows, 17);
        assert_eq!(h.app.panels.instances[&modal].snapshot.cols, 69);

        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|frame| {
                crate::ui::draw(frame, &mut h.app);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let outer = h.app.hits.pty_modal_outer.unwrap();
        assert_eq!(outer, Rect::new(12, 4, 75, 21));
        assert_eq!(h.app.hits.pty_viewport.unwrap().1, Rect::new(15, 6, 69, 17));
        let halo = Rect::new(10, 3, 79, 23);

        assert_eq!(buf[(outer.x, outer.y)].symbol(), "╭");
        assert_eq!(buf[(outer.right() - 1, outer.y)].symbol(), "╮");
        assert_eq!(buf[(outer.x, outer.bottom() - 1)].symbol(), "╰");
        assert_eq!(buf[(outer.right() - 1, outer.bottom() - 1)].symbol(), "╯");
        assert_eq!(buf[(outer.x + 1, outer.y)].symbol(), "─");
        assert_eq!(buf[(outer.right() - 2, outer.y)].symbol(), "─");

        for y in halo.y..halo.bottom() {
            for x in halo.x..halo.right() {
                if y < outer.y || y >= outer.bottom() || x < outer.x || x >= outer.right() {
                    assert_eq!(buf[(x, y)].symbol(), " ");
                    assert_eq!(buf[(x, y)].bg, Color::Reset);
                }
            }
            assert!(buf[(halo.x - 1, y)].symbol().width() <= 1);
        }

        let msg_row = (outer.y + 1..outer.bottom() - 1)
            .find(|&y| buf[(3, y)].symbol() == "只")
            .expect("dimmed CJK user message row behind modal");
        assert_eq!(buf[(9, msg_row)].symbol(), " ");
        assert_eq!(buf[(outer.x, msg_row)].symbol(), "│");
        assert_eq!(buf[(outer.right() - 1, msg_row)].symbol(), "│");
        assert!(buf[(3, msg_row)].modifier.contains(Modifier::DIM));
        assert_eq!(buf[(3, msg_row)].bg, Color::Reset);
        if let Some(faint_fg) = h.app.view.styles.faint().fg {
            assert_eq!(buf[(3, msg_row)].fg, faint_fg);
        }

        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
    }

    #[tokio::test]
    async fn modal_exit_zero_closes_nonzero_stays_and_backdrop_click_dismisses() {
        let mut h = Harness::opened().await;
        let _temp = setup(&mut h);
        run(&mut h, "/agy:ui:quota");
        let first = ready(&mut h).await;
        assert!(h.app.on_msg(Msg::Pty(PtySignal::Exited {
            key: PanelKey::new("agy", "quota"),
            instance_id: first,
            config_epoch: h.app.panels.config_epoch,
            code: Some(0),
            summary: "ConPTY I/O cleanup failed".into(),
            clean: false,
        })));
        assert_eq!(h.app.focused_panel(), Some(first));
        assert!(matches!(
            h.app.panels.instances[&first].state,
            PanelState::Exited { code: Some(0), .. }
        ));
        let unclean_screen = h.render_text(100, 30);
        assert!(
            unclean_screen.contains("Exited (0)")
                && unclean_screen.contains("ConPTY I/O cleanup failed"),
            "{unclean_screen}"
        );
        let outer = h.app.hits.pty_modal_outer.unwrap();
        assert!(!h.app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: outer.x,
            row: outer.y,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(h.app.focused_panel(), Some(first));
        assert!(h.app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: outer.x - 1,
            row: outer.y,
            modifiers: KeyModifiers::NONE,
        }));
        assert!(h.app.overlay.is_none());
        assert!(h.app.focused_panel().is_none());
        assert!(!h.app.panels.instances.contains_key(&first));
        assert!(!h.app.panels.auto_close_guard);

        run(&mut h, "/agy:ui:quota exit0");
        h.until(|app| {
            app.focused_panel().is_some_and(|id| {
                app.panels.instances[&id]
                    .snapshot
                    .cells
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<String>()
                    .contains("READY 2 exit0")
            })
        })
        .await;
        let clean_modal = h.app.focused_panel().unwrap();
        let done = h.app.panels.instances[&clean_modal]
            .handle
            .as_ref()
            .unwrap()
            .reclaimed();
        h.app.composer.set_text("do not send");
        h.press(KeyCode::Enter);
        h.until(|a| a.overlay.is_none() && !a.panels.instances.contains_key(&clean_modal))
            .await;
        assert!(*done.borrow());
        assert!(h.app.panels.auto_close_guard);
        assert!(h.app.on_key(KeyEvent::from(KeyCode::Enter)).is_none());
        let mut repeat = KeyEvent::from(KeyCode::Enter);
        repeat.kind = KeyEventKind::Repeat;
        assert!(h.app.on_key(repeat).is_none());
        assert_eq!(h.app.composer.text(), "do not send");
        assert!(h.app.dock.local_inputs.is_empty());
        assert!(!h.app.is_busy());
        h.screen(100, 30);
        assert!(!h.app.panels.auto_close_guard);

        run(&mut h, "/agy:ui:quota");
        let nonzero = ready(&mut h).await;
        assert!(h.app.on_msg(Msg::Pty(PtySignal::Exited {
            key: PanelKey::new("agy", "quota"),
            instance_id: nonzero,
            config_epoch: h.app.panels.config_epoch,
            code: Some(7),
            summary: "failed".into(),
            clean: false,
        })));
        assert_eq!(h.app.focused_panel(), Some(nonzero));
        assert!(matches!(
            h.app.panels.instances[&nonzero].state,
            PanelState::Exited { code: Some(7), .. }
        ));
        assert!(h.render_text(100, 30).contains("Exited (7)"));
        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
    }

    #[tokio::test]
    async fn modal_paste_confirm_and_auto_close_guard_block_stray_keys() {
        let mut h = Harness::opened().await;
        let _temp = setup(&mut h);
        h.app.composer.set_text("keep draft");
        fresh_f6(&mut h).await;
        h.press(KeyCode::Down);
        h.press(KeyCode::Enter);
        let first = ready(&mut h).await;
        h.app.on_paste("one\ntwo");
        assert!(matches!(
            h.app.overlay,
            Overlay::PtyPasteConfirm { instance_id, .. } if instance_id == first
        ));
        assert!(h.app.on_msg(Msg::Pty(PtySignal::Exited {
            key: PanelKey::new("agy", "quota"),
            instance_id: first,
            config_epoch: h.app.panels.config_epoch,
            code: Some(0),
            summary: String::new(),
            clean: true,
        })));
        assert!(matches!(h.app.overlay, Overlay::PtyModal(id) if id == first));
        assert!(!h.app.panels.auto_close_guard);
        assert!(matches!(
            h.app.panels.instances[&first].state,
            PanelState::Exited { code: Some(0), .. }
        ));
        let mut repeat = KeyEvent::from(KeyCode::Enter);
        repeat.kind = KeyEventKind::Repeat;
        for key in [
            KeyEvent::from(KeyCode::Enter),
            repeat,
            KeyEvent::from(KeyCode::Char('y')),
        ] {
            assert!(h.app.on_key(key).is_none());
        }
        assert_eq!(h.app.composer.text(), "keep draft");
        assert!(h.app.dock.local_inputs.is_empty());
        assert!(!h.app.is_busy());
        fresh_f6(&mut h).await;
        assert!(!h.app.panels.auto_close_guard);
        assert!(h.app.overlay.is_none());

        fresh_f6(&mut h).await;
        h.press(KeyCode::Down);
        h.press(KeyCode::Enter);
        let second = ready(&mut h).await;
        assert!(h.app.on_msg(Msg::Pty(PtySignal::Exited {
            key: PanelKey::new("agy", "quota"),
            instance_id: second,
            config_epoch: h.app.panels.config_epoch,
            code: Some(0),
            summary: String::new(),
            clean: true,
        })));
        assert!(h.app.overlay.is_none());
        assert!(h.app.panels.auto_close_guard);
        let mut repeat = KeyEvent::from(KeyCode::Enter);
        repeat.kind = KeyEventKind::Repeat;
        assert!(h.app.on_key(KeyEvent::from(KeyCode::Enter)).is_none());
        assert!(h.app.on_key(repeat).is_none());
        h.app.on_paste("stray paste");
        assert!(!h.app.on_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: 5,
            row: 5,
            modifiers: KeyModifiers::NONE,
        }));
        assert_eq!(h.app.composer.text(), "keep draft");
        assert!(h.app.dock.local_inputs.is_empty());
        assert!(!h.app.is_busy());

        h.screen(100, 30);
        assert!(!h.app.panels.auto_close_guard);
        h.press(KeyCode::Enter);
        let call = h.next_call().await;
        call.text("ok");
        call.finish();
        h.until(|a| !a.is_busy()).await;
        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
    }

    #[tokio::test]
    async fn exit_and_focus_return_cannot_answer_hidden_approval() {
        let (native, mut provider) = real_bounded(with_approval_tool()).await;
        let mut h = Harness::from_native(native).await;
        let _temp = setup(&mut h);
        run(&mut h, "/agy:ui:desk");
        let id = ready(&mut h).await;
        h.press(KeyCode::F(6));
        run(&mut h, "approval fixture");
        h.until(App::has_interaction).await;
        provider.request().await;
        h.app.resident.current_mut().unwrap().armed_at = Instant::now();
        fresh_f6(&mut h).await;
        h.press(KeyCode::Enter);
        assert!(h.render_text(100, 24).contains("Agent approval pending"));
        for key in [
            KeyCode::F(8),
            KeyCode::Esc,
            KeyCode::Char('y'),
            KeyCode::Enter,
        ] {
            h.press(key);
        }
        h.until(|a| {
            matches!(
                a.panels.instances[&id].state,
                PanelState::Exited { code: Some(7), .. }
            )
        })
        .await;
        assert!(h.render_text(100, 24).contains("Exited (7)"));
        h.press(KeyCode::Enter);
        h.press(KeyCode::Char('y'));
        assert_eq!(h.app.focused_panel(), Some(id));
        let now = Instant::now();
        fresh_f6(&mut h).await;
        assert!(h.app.resident.current().unwrap().armed_at >= now + crate::app::session::ARM_AFTER);
        for key in [KeyCode::Char('y'), KeyCode::Enter, KeyCode::Esc] {
            assert!(h.app.on_key(KeyEvent::from(key)).is_none());
        }
        assert_eq!(provider.executions(), 0);
        h.app.on_action(Action::Answer(Answer::Deny));
        h.until(|a| !a.is_busy() && !a.has_interaction()).await;
        provider.request().await;
        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
        provider.finish().await;
    }

    #[tokio::test]
    async fn backend_loss_and_broken_local_reload_revoke_only_panels() {
        let mut h = Harness::opened().await;
        let temp = setup(&mut h);
        h.until(|a| !a.catalog.loading).await;
        for enabled in [false, true] {
            h.app.catalog.extensions = super::super::extensions::catalog(&h, true);
            h.app.reconcile_panels_with_host();
            run(&mut h, "/fixture:ui:backend");
            ready(&mut h).await;
            h.app.catalog.extensions = if enabled {
                crate::app::state::ExtensionsState::Loading
            } else {
                super::super::extensions::catalog(&h, false)
            };
            h.app.reconcile_panels_with_host();
            assert!(h.app.panels.instances.is_empty());
        }
        h.app.catalog.extensions = super::super::extensions::catalog(&h, true);
        h.app.reconcile_panels_with_host();
        run(&mut h, "/agy:ui:desk");
        ready(&mut h).await;
        std::fs::write(
            temp.path().join("extensions.json"),
            r#"{"extensions":{"agy":{"ui":{"tui":[]}}}}"#,
        )
        .unwrap();
        h.app
            .on_msg(Msg::Reloaded(Err("Host reload unavailable".into())));
        assert!(matches!(h.app.panels.catalog, PanelCatalogState::Failed(_)));
        assert!(h.app.panels.instances.is_empty());
        assert_eq!(h.app.workspace, ActiveWorkspace::Agent);
        assert!(h.app.catalog.extensions.command("fixture", "show").is_ok());
        run(&mut h, "ordinary message");
        let call = h.next_call().await;
        call.text("ok");
        call.finish();
        h.until(|a| !a.is_busy()).await;
        h.app.shutdown_panels().await.unwrap();
        h.finish().await;
    }

    #[tokio::test]
    async fn remote_handoff_waits_for_active_and_closing_panels() {
        remote_handoff(false).await;
        remote_handoff(true).await;
    }

    async fn remote_handoff(close_modal_first: bool) {
        let mut h = Harness::opened().await;
        let _temp = setup(&mut h);
        run(&mut h, "/agy:ui:desk");
        let desk = ready(&mut h).await;
        h.press(KeyCode::F(6));
        run(&mut h, "/agy:ui:quota");
        ready(&mut h).await;
        let done: Vec<_> = h
            .app
            .panels
            .instances
            .values()
            .map(|p| p.handle.as_ref().unwrap().reclaimed())
            .collect();
        assert_eq!(done.len(), 2);
        if close_modal_first {
            // Enter remote mode without waiting for the modal's reclaim event.
            fresh_f6(&mut h).await;
            assert!(h.app.overlay.is_none());
            assert_eq!(h.app.panels.instances.len(), 1);
            assert!(h.app.panels.instances.contains_key(&desk));
        }
        h.app
            .on_action(Action::RemoteStart(Some("ws://127.0.0.1:0".into())));
        assert!(h.app.can_operate());
        assert!(h.app.panels.instances.is_empty());
        assert!(!h.app.panels.local_ui_allowed);
        run(&mut h, "/agy:ui:desk");
        assert!(h.app.panels.instances.is_empty());
        h.until(|a| a.host.remote.is_some()).await;
        assert!(done.iter().all(|rx| *rx.borrow()));
        assert!(!h.app.can_operate());
        h.app.on_action(Action::RemoteStop);
        assert!(h.app.panels.local_ui_allowed);
        assert!(h.app.panels.instances.is_empty());
        h.finish().await;
    }
}
