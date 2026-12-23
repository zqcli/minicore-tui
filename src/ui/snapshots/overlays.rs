use super::*;

fn approval() -> crate::app::PendingInteraction {
    interaction(
        json!({"kind":"approval","prompt":"Allow tool `write` for this call?","risk":"medium"}),
        "write",
        "call_w",
    )
}
fn interaction(request: Value, name: &str, call: &str) -> crate::app::PendingInteraction {
    crate::app::PendingInteraction {
        data:serde_json::from_value(json!({"interaction_id":native_id(1),"tool_call_id":call,"name":name,"request":request})).unwrap(),
        turn_id:turn_id(9),load_id:native_id(1).parse().unwrap(),selected:0,review_page:0,submitted:false,
    }
}

fn set_interaction(session: &mut Session, pending: crate::app::PendingInteraction) {
    let state = &mut session.state.data;
    state.active_turn_id = Some(pending.turn_id.clone());
    state.pending_interactions = vec![pending.data.clone()];
    state.status = SessionStatus::WaitingInput;
    session.interaction = Some(pending);
}

#[test]
fn an_approval_shows_the_tool_its_target_and_its_input() {
    let mut app = app();
    let session = app.resident.current_mut().unwrap();
    let mut previous = ToolCall::new(
        ToolCallRef {
            turn_id: turn_id(8),
            tool_call_id: "call_w".parse().unwrap(),
        },
        "write",
    );
    previous.detail = "previous-turn.txt".into();
    previous.arguments = Some(serde_json::json!({"content":"Wrong turn input"}));
    session.transcript.push(Block::Tool(Box::new(previous)));
    let mut call = ToolCall::new(
        ToolCallRef {
            turn_id: turn_id(9),
            tool_call_id: "call_w".parse().unwrap(),
        },
        "write",
    );
    call.detail = "notes/approval.txt".into();
    call.arguments = Some(serde_json::json!({"content":"Approval fixture executed.\nsecond line"}));
    session.transcript.push(Block::Tool(Box::new(call)));
    set_interaction(session, approval());
    let rendered = render(&mut app, 80, 24);
    assert!(rendered.contains("write  notes/approval.txt"), "{rendered}");
    assert!(
        rendered.contains("Approval fixture executed.") && rendered.contains("Allow once"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Waiting for approval") && rendered.contains("esc deny"),
        "{rendered}"
    );
    assert!(!rendered.contains("allow for session"));
    assert!(!rendered.contains("Wrong turn input"));
}

#[test]
fn patch_approval_pages_show_every_host_path_and_keep_the_answer_rows() {
    use crossterm::event::{KeyCode, KeyEvent};

    let additions: Vec<_> = (0..13).map(|i| format!("Add new-{i:02}.txt")).collect();
    let delete = format!(
        "Delete {}danger-last.txt (outside workspace)",
        "long-directory/".repeat(10)
    );
    let prompt = format!(
        "Allow apply_patch on 14 files?\n{}\n{delete}",
        additions.join("\n")
    );
    for (width, height, palette) in [(120, 34, Palette::dark()), (64, 16, Palette::light())] {
        let mut fixture = app();
        let _guard = fixture._runtime.enter();
        let app = &mut fixture.app;
        app.view.styles = Styles::of(palette);
        set_interaction(
            app.resident.current_mut().unwrap(),
            interaction(
                json!({"kind":"approval","prompt":prompt,"risk":"high"}),
                "apply_patch",
                "call_patch",
            ),
        );

        let first = render(app, width, height);
        let pages = app.hits.sheet_hit.page_count;
        assert_eq!(pages > 1, width == 64);
        assert!(first.contains("Allow apply_patch on 14 files?"), "{first}");
        assert_eq!(first.contains("→ review paths"), pages > 1);
        let mut seen = String::new();
        for _ in 0..pages {
            let rendered = render(app, width, height);
            assert_eq!(app.hits.sheet_hit.list_rows, 2, "{rendered}");
            assert!(rendered.contains("Risk: high"), "{rendered}");
            seen.push_str(&rendered);
            assert!(app.on_key(KeyEvent::from(KeyCode::Right)).is_none());
        }
        for addition in &additions {
            assert!(seen.contains(addition), "{addition} missing from {seen}");
        }
        let last = render(app, width, height);
        assert!(last.contains("danger-last.txt"), "{last}");
        for _ in 0..pages {
            assert!(app.on_key(KeyEvent::from(KeyCode::Left)).is_none());
        }
        assert_eq!(render(app, width, height), first);
    }
}

#[test]
fn pending_and_submitted_interactions_allow_session_navigation_without_losing_the_answer() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    app.composer.set_text("conversation draft");
    let original = app.resident.current().unwrap().address();
    let request = json!({"kind":"approval","prompt":"Allow this call?","risk":"low"});
    for submitted in [false, true] {
        let session = app.resident.current_mut().unwrap();
        let mut pending = interaction(request.clone(), "bash", "call-approval");
        pending.submitted = submitted;
        let turn_id = pending.turn_id.clone();
        let interaction_id = pending.data.interaction_id.clone();
        set_interaction(session, pending);
        assert!(
            app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
                .is_none()
        );
        assert!(app.is_sessions_sidebar_visible());
        let list = render(app, 120, 34);
        let top = app.view.layout.viewport.origin;
        assert!(
            list.lines().next().unwrap().contains("enter review"),
            "{list}"
        );
        assert!(
            list.contains("needs approval") && list.contains("Waiting for approval"),
            "{list}"
        );
        app.on_key(KeyEvent::from(KeyCode::Tab));
        let detail = render(app, 120, 34);
        assert_eq!(app.view.layout.viewport.origin, top);
        assert!(
            detail.contains("needs approval") && detail.contains("Waiting for approval"),
            "{detail}"
        );
        app.on_key(KeyEvent::from(KeyCode::Esc));
        app.on_key(KeyEvent::from(KeyCode::Esc));
        assert!(!app.is_sessions_sidebar_visible());
        let session = app.resident.current().unwrap();
        let pending = session.interaction.as_ref().unwrap();
        assert_eq!(session.address(), original);
        assert_eq!(pending.turn_id, turn_id);
        assert_eq!(pending.data.interaction_id, interaction_id);
        assert_eq!(pending.submitted, submitted);
        assert_eq!(app.composer.text(), "conversation draft");
    }
}

#[test]
fn the_sessions_picker_shows_live_and_unloaded_sessions_across_agents() {
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    let mut running = session(app, 2, "Port the lexer");
    set_running(&mut running, live(2));
    let mut asking = session(app, 3, "Clean the build");
    set_interaction(&mut asking, approval());
    let mut done = session(app, 4, "Write the docs");
    done.unseen = true;
    let mut other = catalog(&session(app, 5, "Review the parser"));
    other.agent_id = native_id(2).parse().unwrap();
    other.residency = minicore_host_protocol::Residency::Unloaded;
    app.catalog.agents.push(agent(2, "Reviewer"));
    app.catalog.agents[0]
        .sessions
        .extend([catalog(&running), catalog(&asking), catalog(&done)]);
    app.catalog.agents[1].sessions.push(other);
    for session in [running, asking, done] {
        app.resident.insert(session);
    }
    app.open_panel(crate::app::Panel::Sessions);
    let rendered = render(app, 110, 30);
    assert!(
        rendered.contains("Reviewer") && rendered.contains("Port the lexer"),
        "{rendered}"
    );
    snapshot("sessions-picker-live", rendered);
}

/// Returns the 2-line card slice (`title_row + meta_row`) in the left pane of the
/// split `/sessions` workspace for the item whose metadata row carries `short_id`.
fn session_picker_card(screen: &str, short_id: &str) -> (String, String) {
    let lines: Vec<&str> = screen.lines().collect();
    let idx = lines
        .iter()
        .position(|line| {
            let left = line.split('│').next().unwrap_or(line);
            left.contains(short_id)
        })
        .unwrap_or_else(|| panic!("missing Session {short_id}:\n{screen}"));
    let title_row = idx
        .checked_sub(1)
        .and_then(|i| lines.get(i))
        .map(|line| line.split('│').next().unwrap_or(line).to_owned())
        .unwrap_or_default();
    let meta_row = lines[idx]
        .split('│')
        .next()
        .unwrap_or(lines[idx])
        .to_owned();
    (title_row, meta_row)
}

#[test]
fn session_picker_keeps_ids_when_distinct_long_titles_clip_alike() {
    const FIRST: u64 = 11_111_100_000_000_000_001;
    const SECOND: u64 = 12_222_200_000_000_000_002;
    let prefix = "Daily inventory review: inspect source inputs, validate business rules, compare reports, and prepare the requested updates for";
    for phase in ["unloaded", "running", "current"] {
        let mut fixture = app();
        let _guard = fixture._runtime.enter();
        let app = &mut fixture.app;
        for (index, suffix) in [(FIRST, "CASE_CHARLIE"), (SECOND, "CASE_DELTA")] {
            let mut session = session(app, index, &format!("{prefix} {suffix}"));
            if phase == "unloaded" {
                let mut info = catalog(&session);
                info.residency = minicore_host_protocol::Residency::Unloaded;
                app.catalog.agents[0].sessions.push(info);
            } else {
                set_running(&mut session, live(index));
                app.catalog.agents[0].sessions.push(catalog(&session));
                app.resident.insert(session);
            }
        }
        if phase == "current" {
            app.resident.select(Some(FIRST));
        }
        app.open_panel(crate::app::Panel::Sessions);
        let screen = render(app, 134, 24);
        let (first_title, first_meta) = session_picker_card(&screen, "111111");
        let (second_title, second_meta) = session_picker_card(&screen, "122222");
        assert!(
            first_title.contains('…') && second_title.contains('…'),
            "{screen}"
        );
        assert!(
            first_meta.contains("111111") && second_meta.contains("122222"),
            "{screen}"
        );
        if phase == "current" {
            assert!(first_title.trim_start().starts_with('▎'), "{screen}");
            assert_eq!(
                first_title.trim_start().strip_prefix('▎').unwrap(),
                second_title.trim_start(),
                "{screen}"
            );
        }
    }
}

#[test]
fn session_picker_keeps_ids_for_duplicate_and_renamed_titles() {
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    for index in [11_111_100_000_000_000_001, 12_222_200_000_000_000_002] {
        let session = session(app, index, "SAME_NAME_CONTROL");
        app.catalog.agents[0].sessions.push(catalog(&session));
    }
    app.open_panel(crate::app::Panel::Sessions);
    let screen = render(app, 110, 24);
    for id in ["111111", "122222"] {
        let (title, meta) = session_picker_card(&screen, id);
        assert!(title.contains("SAME_NAME_CONTROL"), "{screen}");
        assert!(meta.contains("Coder") && meta.contains(id), "{screen}");
    }

    let first_id = native_id(11_111_100_000_000_000_001);
    let first = app.catalog.agents[0]
        .sessions
        .iter_mut()
        .find(|info| info.id.as_str() == first_id)
        .unwrap();
    first.title = Some("RENAMED_SESSION".into());
    app.open_panel(crate::app::Panel::Sessions);
    let renamed = render(app, 110, 24);
    assert!(
        session_picker_card(&renamed, "111111")
            .0
            .contains("RENAMED_SESSION")
    );
    assert!(
        session_picker_card(&renamed, "122222")
            .0
            .contains("SAME_NAME_CONTROL")
    );

    if let Some(sb) = app.sessions_sidebar_mut() {
        sb.list.filter = "RENAMED_SESSION".into();
    }
    let filtered = render(app, 110, 24);
    assert!(
        session_picker_card(&filtered, "111111")
            .0
            .contains("RENAMED_SESSION")
    );
    assert!(!filtered.contains("122222"));
    app.open_panel(crate::app::Panel::Sessions);
    let reopened = render(app, 110, 24);
    assert!(
        session_picker_card(&reopened, "111111")
            .0
            .contains("RENAMED_SESSION")
    );
    assert!(
        session_picker_card(&reopened, "122222")
            .0
            .contains("SAME_NAME_CONTROL")
    );
}

#[test]
fn session_picker_keeps_ids_when_narrow_rows_have_long_unicode_metadata() {
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    app.catalog.agents[0].name = "工作代理名称".repeat(20);
    for (index, suffix) in [
        (11_111_100_000_000_000_001, "甲"),
        (12_222_200_000_000_000_002, "乙"),
    ] {
        let title = format!("{}{suffix}", "共享会话标题".repeat(20));
        let mut session = session(app, index, &title);
        session.info.config.workspace = Some(
            serde_json::from_value(json!({"path":format!("/work/{}", "项目工作区".repeat(20))}))
                .unwrap(),
        );
        set_running(&mut session, live(index));
        app.catalog.agents[0].sessions.push(catalog(&session));
        app.resident.insert(session);
    }
    app.open_panel(crate::app::Panel::Sessions);
    for columns in [32, 48, 80, 120] {
        let screen = render(app, columns, 24);
        for id in ["111111", "122222"] {
            let (title, meta) = session_picker_card(&screen, id);
            assert!(title.contains('…'), "columns={columns}\n{screen}");
            assert!(meta.contains(id), "columns={columns}\n{screen}");
        }
    }
}

fn install_terminal(app: &mut App, record: Value) {
    let session = app.resident.current().unwrap();
    let op = crate::app::SessionOp::Older {
        window: session.history.clone(),
        result: Ok(vec![serde_json::from_value(record).unwrap()]),
    };
    app.on_msg(Msg::Session(session.epoch, Box::new(op)));
}

#[test]
fn history_attribution_tracks_binding_without_rewriting_the_turn() {
    let mut app = app();
    install_terminal(
        &mut app,
        json!({
            "position":0,"recorded_at":"2026-11-13T10:00:05Z","turn_id":native_id(1),
            "execution":{"agent_id":native_id(1),"source":"native","usage_scope":"single_request"},
            "remote_delivery":"uncertain_or_interrupted",
            "kind":"turn_finished","finished_at":"2026-11-13T10:00:05Z",
            "requests":1,"tool_rounds":0,"model_attempts":[1],"outcome":"completed","reason":null
        }),
    );
    let label = format!("Agent {} · native", native_id(1));
    assert!(!render(&mut app, 90, 24).contains(&label));
    let session = app.resident.current_mut().unwrap();
    session.info.agent_id = native_id(2).parse().unwrap();
    session.pending_reconcile = Some((
        session.state.host_incarnation.clone(),
        native_id(3).parse().unwrap(),
    ));
    let changed = render(&mut app, 90, 24);
    for fact in [
        label.as_str(),
        "Remote delivery uncertain · check",
        "/reconcile",
    ] {
        assert!(changed.contains(fact), "{changed}");
    }
    assert!(!changed.contains("F8 review"));
    app.resident.current_mut().unwrap().info.agent_id = native_id(1).parse().unwrap();
    assert!(!render(&mut app, 90, 24).contains(&label));
}

#[test]
fn uncertain_delivery_stays_with_its_turn_until_confirmed_delivery() {
    fn finish(app: &mut App, position: u64, id: &str, delivery: &str) {
        install_terminal(
            app,
            json!({
                "position":position,"recorded_at":"2026-11-13T10:00:05Z","turn_id":id,
                "kind":"turn_finished","finished_at":"2026-11-13T10:00:05Z",
                "requests":1,"tool_rounds":0,"model_attempts":[1],"outcome":"completed",
                "remote_delivery":delivery
            }),
        );
    }

    let mut app = app();
    let old = "12345600000000000001";
    finish(&mut app, 2, old, "uncertain_or_interrupted");
    finish(&mut app, 2, &native_id(2), "delivered");
    assert!(render(&mut app, 90, 24).contains("Remote delivery uncertain · check"));
    finish(&mut app, 3, &native_id(3), "not_dispatched");
    finish(&mut app, 1, &native_id(1), "delivered");
    set_running(app.resident.current_mut().unwrap(), live(4));
    for palette in [Palette::dark(), Palette::light()] {
        app.view.styles = Styles::of(palette);
        for width in [90, 40] {
            let screen = render(&mut app, width, 24);
            let label = "Turn 123456 · Delivery uncertain";
            assert!(screen.contains(label), "{screen}");
            let dock = crate::ui::status::dock(&app, app.view.styles, width, 24, true);
            assert!(dock.above.iter().flat_map(|line| &line.spans).any(|span| {
                span.content.starts_with(label) && span.style == app.view.styles.warning()
            }));
            assert!(!screen.contains("F8 review"));
        }
    }
    finish(&mut app, 4, &native_id(4), "delivered");
    finish(&mut app, 2, old, "uncertain_or_interrupted");
    let screen = render(&mut app, 90, 24);
    assert!(!screen.contains("check before resending"), "{screen}");
    assert!(
        screen.contains("Remote delivery uncertain or interrupted"),
        "{screen}"
    );
    let latest = native_id(5);
    finish(&mut app, 5, &latest, "uncertain_or_interrupted");
    assert!(render(&mut app, 90, 24).contains("check before resending"));
    finish(&mut app, 5, &latest, "delivered");
    finish(&mut app, 5, &latest, "uncertain_or_interrupted");
    assert!(!render(&mut app, 90, 24).contains("check before resending"));
}

#[test]
fn saved_terminal_provenance_updates_cached_rows_in_either_order() {
    let live = json!({
        "position":0,"recorded_at":"2026-11-13T10:00:05Z","turn_id":native_id(1),
        "kind":"turn_finished","finished_at":"2026-11-13T10:00:05Z",
        "requests":1,"tool_rounds":0,"model_attempts":[1],"outcome":"completed","reason":null
    });
    let mut saved = live.clone();
    saved["execution"] =
        json!({"agent_id":native_id(2),"source":"agy","usage_scope":"turn_aggregate"});
    saved["remote_delivery"] = json!("uncertain_or_interrupted");
    let label = format!("Agent {} · agy", native_id(2));
    for (saved_first, records) in [(false, [&live, &saved]), (true, [&saved, &live])] {
        let mut app = app();
        for (i, record) in records.into_iter().enumerate() {
            let record = serde_json::from_value(record.clone()).unwrap();
            app.resident
                .current_mut()
                .unwrap()
                .transcript
                .install_history_records(&[record]);
            let screen = render(&mut app, 80, 20);
            let expected = i > 0 || saved_first;
            assert_eq!(screen.contains(&label), expected, "{screen}");
            assert_eq!(
                screen.contains("Remote delivery uncertain or interrupted"),
                expected,
                "{screen}"
            );
        }
    }
}

fn switch_fixture() -> Fixture {
    use crate::app::overlay::AgentRebindOverlay;
    let mut app = app();
    let session = app.resident.current().unwrap();
    app.overlay = Overlay::AgentRebind(Box::new(AgentRebindOverlay {
        scroll: 0,
        confirm_retire: false,
        session_id: session.info.id.clone(),
        current_agent_id: session.info.agent_id.clone(),
        target_agent_id: native_id(2).parse().unwrap(),
        target_agent_name: "Reviewer".into(),
        preview: Some(serde_json::from_value(json!({
            "host_incarnation":native_id(1),"host_config_revision":0,"session_id":native_id(1),
            "binding_revision":0,"session_config_revision":0,"source_agent_id":native_id(1),
            "target_agent_id":native_id(2),"target_agent_config_revision":0,
            "source_changed":false,"model_compatible":true,"effective_model":"gpt-6-luna",
            "effective_external_cwd_fallback":false,"history_coverage":{"kind":"unknown"},
            "capacity_status":{"kind":"unknown"},"tools_diff":{"added":["read"],"removed":["write"]},
            "approval_diff":{"from":"auto","to":"ask"},"cross_backend_disclosure":false,
            "blocking_reasons":[],"overrides":{}
        })).unwrap()),
        error: None,
        loading: false,
        submitting: false,
        model_override: None,
        return_to: None,
    }));
    app
}

#[test]
fn external_switch_shows_local_history_without_claiming_replay() {
    use minicore_host_protocol::{
        AgentSource, ExternalContinuity, ExternalHistoryCoverage, ExternalSessionRef,
    };
    let mut app = switch_fixture();
    let agy = AgentSource::External("agy".parse().unwrap());
    let mut target = agent(2, "Reviewer");
    target.source = agy.clone();
    app.catalog.agents.push(target);
    let session = app.resident.current_mut().unwrap();
    session.info.config.source = agy.clone();
    session.info.external_continuity = ExternalContinuity::Confirmed {
        reference: ExternalSessionRef {
            external_agent: agy,
            session_id: "remote-session".into(),
            resume_domain: None,
        },
        binding_revision: session.binding_revision(),
        route_generation: 1,
        confirmed_position_exclusive: 4,
        coverage: ExternalHistoryCoverage::CompactHandoff {
            omitted_turns: 2,
            truncated_items: 1,
        },
    };
    session.state.data.external_continuity = session.info.external_continuity.clone();
    let screen = render(&mut app, 92, 20);
    for label in [
        "Model preserved · Same adapter",
        "Local history preserved",
        "Local history · coverage unknown",
        "Current remote handoff · compact handoff · 2 turns omitted · 1 item truncated",
    ] {
        assert!(screen.contains(label), "{screen}");
    }
    assert!(
        !screen.contains("reset") && !screen.contains("resend"),
        "{screen}"
    );
    let session = app.resident.current_mut().unwrap();
    let ExternalContinuity::Confirmed {
        binding_revision, ..
    } = &mut session.info.external_continuity
    else {
        unreachable!()
    };
    *binding_revision += 1;
    session.state.data.external_continuity = session.info.external_continuity.clone();
    let stale = render(&mut app, 80, 20);
    assert!(
        stale.contains("Local history · coverage unknown"),
        "{stale}"
    );
    assert!(!stale.contains("Current remote handoff"), "{stale}");
}

#[test]
fn narrow_switch_preview_scrolls_and_retirement_has_its_own_review() {
    use crossterm::event::{KeyCode, KeyEvent};

    let mut app = switch_fixture();
    let Overlay::AgentRebind(state) = &mut app.overlay else {
        unreachable!()
    };
    let preview = state.preview.as_mut().unwrap();
    preview
        .blocking_reasons
        .push("Retire the active team scope before rebinding".into());
    preview
        .blocking_reasons
        .extend((0..18).map(|n| format!("Blocker {n}")));
    preview.effective_workspace = Some(
        serde_json::from_value(
            json!({"path":format!("/work/{}end-of-path", "nested/".repeat(80))}),
        )
        .unwrap(),
    );
    preview.tools_diff.added = (0..110).map(|i| format!("tool-{i:03}")).collect();
    let top = render(&mut app, 80, 20);
    assert!(top.contains("↑↓") && top.contains("t retire team"), "{top}");
    assert!(!top.contains("tool-109"));
    let Overlay::AgentRebind(state) = &mut app.overlay else {
        unreachable!()
    };
    state.scroll = 21;
    let middle = render(&mut app, 80, 20);
    assert!(
        middle.contains("end-of-path") && middle.contains("Approval · Auto → Ask"),
        "{middle}"
    );
    let Overlay::AgentRebind(state) = &mut app.overlay else {
        unreachable!()
    };
    state.scroll = usize::MAX;
    let bottom = render(&mut app, 80, 20);
    for label in [
        "Switch Agent",
        "t retire team",
        "tool-109",
        "Tools removed · write",
    ] {
        assert!(bottom.contains(label), "{bottom}");
    }
    let Overlay::AgentRebind(state) = &mut app.overlay else {
        unreachable!()
    };
    assert!(state.scroll > 21 && state.scroll < usize::MAX);
    assert_eq!(app.on_key(KeyEvent::from(KeyCode::Char('t'))), None);
    let review = render(&mut app, 80, 20);
    for label in [
        "Retire team scope?",
        "Root Session · 00000000000000000001",
        "reclaim memory members",
        "Detach persistent members",
        "Drain pending handoffs",
        "y confirm retire",
        "n/esc back",
    ] {
        assert!(review.contains(label), "{review}");
    }
    assert!(!review.contains("enter confirm"));
    assert_eq!(app.on_key(KeyEvent::from(KeyCode::Char('n'))), None);
    assert_eq!(render(&mut app, 80, 20), top);
}

#[test]
fn switch_preview_keeps_disclosure_and_actions_tied_to_host_facts() {
    let mut app = switch_fixture();
    let same = render(&mut app, 92, 32);
    for label in [
        "Model preserved · Same adapter",
        "Tools added · read",
        "Tools removed · write",
        "Approval · Auto → Ask",
        "enter confirm",
    ] {
        assert!(same.contains(label), "{same}");
    }
    let Overlay::AgentRebind(state) = &mut app.overlay else {
        unreachable!()
    };
    let preview = state.preview.as_mut().unwrap();
    preview.source_changed = true;
    preview.cross_backend_disclosure = true;
    preview.effective_external_cwd_fallback = true;
    preview
        .blocking_reasons
        .push("Retire the active team scope before rebinding".into());
    let blocked = render(&mut app, 92, 32);
    for label in [
        "different backend",
        "Local history · coverage unknown",
        "Capacity · unknown",
        "Estimates cover the original effective history",
        "Targets with tool support can use find_history",
        "fallback directory",
        "Blocked",
        "t retire team",
    ] {
        assert!(blocked.contains(label), "{blocked}");
    }
    assert!(!blocked.contains("enter confirm"));
    let Overlay::AgentRebind(state) = &mut app.overlay else {
        unreachable!()
    };
    let preview = state.preview.as_mut().unwrap();
    preview.blocking_reasons.clear();
    preview.model_compatible = false;
    preview.effective_model = None;
    preview.suggested_model = Some("new-model".parse().unwrap());
    let incompatible = render(&mut app, 68, 26);
    assert!(incompatible.contains("Suggested model · new-model"));
    assert!(incompatible.contains("m use suggested model"));
    assert!(!incompatible.contains("enter confirm"));
}

#[test]
fn the_agent_picker_uses_real_owners_including_stopped_agents() {
    let mut app = app();
    let mut other = agent(2, "Reviewer");
    other.lifecycle = minicore_host_protocol::AgentLifecycle::Stopped;
    app.catalog.agents.push(other);
    app.open_panel(crate::app::Panel::Agents);
    let rendered = render(&mut app, 90, 18);
    assert!(rendered.contains("n new session"));
    assert!(!rendered.contains("enter switch"));
    assert!(
        rendered.contains("Coder") && rendered.contains("Reviewer") && rendered.contains("stopped"),
        "{rendered}"
    );
    snapshot("agents-picker", rendered);
    let Overlay::Agents(list) = &mut app.overlay else {
        unreachable!()
    };
    list.filter = "Review".into();
    let filtered = render(&mut app, 90, 18);
    assert!(filtered.contains("enter switch"));
    assert!(filtered.contains("ctrl+n new session"));
}

#[test]
fn deleting_an_agent_requires_a_key_and_keeps_the_captured_session_scope() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = app();
    let child = catalog(&session(&app, 2, "Captured session"));
    app.catalog.agents[0].sessions = vec![child.clone()];
    app.open_panel(crate::app::Panel::AgentDelete);
    assert!(app.on_key(KeyEvent::from(KeyCode::Enter)).is_none());
    assert!(matches!(app.overlay, Overlay::AgentDelete { .. }));
    let screen = render(&mut app, 100, 20);
    assert!(
        screen.contains("Captured session")
            && screen.contains("Permanently delete Agent and 1 session"),
        "{screen}"
    );
    let later = catalog(&session(&app, 3, "Later session"));
    app.catalog.agents[0].sessions.push(later);
    match app.on_key(KeyEvent::from(KeyCode::Char('y'))) {
        Some(crate::app::Action::DeleteAgent {
            agent_id,
            session_ids,
        }) => {
            assert_eq!(agent_id, child.agent_id);
            assert_eq!(session_ids, vec![child.id]);
        }
        other => panic!("expected captured deletion, got {other:?}"),
    }
}

#[test]
fn session_picker_identity_and_confirmation_include_the_owning_agent() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    let original = app.resident.current().unwrap().address();
    let mut same_id = app.catalog.agents[0].sessions[0].clone();
    same_id.id = native_id(200_000_000_000_000).parse().unwrap();
    same_id.agent_id = native_id(2).parse().unwrap();
    same_id.title = Some("Other Agent's session".into());
    app.catalog.agents.push(agent(2, "Reviewer"));
    app.catalog.agents[1].sessions.push(same_id.clone());
    app.open_panel(crate::app::Panel::Sessions);
    let screen = render(app, 110, 24);
    assert!(screen.contains("▎  Coder · 000000"), "{screen}");
    assert!(screen.contains("    Reviewer · 000002"), "{screen}");
    let confirmed = |app: &App| match &app.overlay {
        Overlay::Confirm {
            action: crate::app::Action::DeleteSession(target),
            ..
        } => target.session.clone(),
        _ => panic!("deletion needs explicit confirmation"),
    };
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(confirmed(app), original);
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.is_sessions_sidebar_visible());
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    let switching = render(app, 110, 24);
    assert!(switching.contains("Loading conversation…"), "{switching}");
    assert!(switching.contains("  ○ Cache the parser"), "{switching}");
    assert!(switching.contains("▎  Reviewer · 000002"), "{switching}");
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(
        confirmed(app),
        crate::app::overlay::session_target(&same_id)
    );
}

#[test]
fn session_rename_keeps_its_target_when_the_catalog_reorders() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    let original = app.resident.current().unwrap().target();
    let other = catalog(&session(app, 2, "Later session"));
    app.catalog.agents[0].sessions.push(other);
    app.open_panel(crate::app::Panel::Sessions);
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    if let Some(sb) = app.sessions_sidebar_mut() {
        sb.rows.reverse();
    }
    app.on_key(KeyEvent::from(KeyCode::Char('!')));
    assert_eq!(
        app.on_key(KeyEvent::from(KeyCode::Enter)),
        Some(crate::app::Action::RenameSession {
            target: original,
            title: "Cache the parser!".to_owned(),
        })
    );
}

#[test]
fn rapid_second_click_on_a_foldable_row_toggles_instead_of_selecting_a_word() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    let folded = render(app, 70, 30);
    let header = row_of(&folded, " ✓ bash");
    click(app, 5, header);
    let expanded = render(app, 70, 30);
    assert!(expanded.contains(" ▎ $ cargo test --lib"), "{expanded}");
    assert!(app.view.selection.is_none());
    // Immediately clicking the same cell within DOUBLE_CLICK collapses again
    // without triggering double-click word selection.
    click(app, 5, header);
    assert!(
        app.view.selection.is_none(),
        "toggle click must not select word"
    );
    let collapsed = render(app, 70, 30);
    assert!(!collapsed.contains(" ▎ $ cargo test --lib"), "{collapsed}");
}

#[test]
fn busy_child_session_shows_cancel_hint_alongside_esc_back() {
    let mut app = app();
    let parent = app.resident.current().unwrap().address();
    let child = session(&app, 2, "Child worker");
    let child_target = child.address();
    app.resident.insert(child);
    app.resident.select(Some(2));
    let mut tasks = crate::app::overlay::TasksSidebar::new(parent.clone());
    tasks.selected_target = Some(child_target.clone());
    app.nav.return_stack.push(crate::app::ReturnEntry {
        active: child_target,
        host_session: parent,
        restore: crate::app::ReturnOverlay::Tasks(Box::new(tasks)),
    });
    running_bash(&mut app);
    let rendered = render(&mut app, 110, 14);
    let activity = rendered
        .lines()
        .find(|line| line.contains("Working 0m"))
        .unwrap_or_default();
    assert!(activity.contains("↰ esc tasks"), "{activity}");
    assert!(activity.contains("alt+x interrupt"), "{activity}");
}

#[test]
fn find_opens_a_closed_work_group_to_reveal_its_match() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut app = app();
    let mut first = tool();
    first.detail = "$ echo alpha_unique".into();
    let mut second = tool();
    second.key = crate::transcript::ToolKey::Call(ToolCallRef {
        turn_id: turn_id(1),
        tool_call_id: "call_2".parse().unwrap(),
    });
    second.detail = "$ echo beta_step".into();
    let transcript = &mut app.resident.current_mut().unwrap().transcript;
    transcript.push(Block::Tool(Box::new(first)));
    transcript.push(Block::Tool(Box::new(second)));
    transcript.regroup(&turn_id(1));
    assert!(!transcript.grouping(0).is_open());

    app.open_panel(crate::app::Panel::Find);
    for ch in "alpha_unique".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let transcript = &app.resident.current().unwrap().transcript;
    assert!(
        transcript.grouping(0).is_open(),
        "Find must open the enclosing work group"
    );
}

#[test]
fn slash_popup_floats_above_composer_and_double_click_confirms_sheets() {
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    let mut app = app();
    app.composer.set_text("/tas");
    app.overlay = Overlay::Palette { selected: 0 };
    let screen = render(&mut app, 110, 24);
    let lines: Vec<&str> = screen.lines().collect();
    let popup_row = lines
        .iter()
        .position(|line| line.contains("─ Commands"))
        .expect("floating Commands header");
    let composer_row = lines
        .iter()
        .position(|line| line.contains("▎ /tas"))
        .expect("pinned composer row");
    assert!(
        popup_row < composer_row,
        "slash popup must float above the pinned composer:\n{screen}"
    );
    assert!(
        screen.contains("ctrl+b"),
        "hotkey badge in palette:\n{screen}"
    );

    app.composer.set_text("/wss ");
    assert!(app.palette_rows().is_empty());
    app.composer.set_text("/remote ");
    assert_eq!(app.palette_rows().len(), 3);

    // Single click on row 1 of the Agents sheet highlights without closing;
    // double-click on a different Agent opens a preview without committing.
    app.overlay = Overlay::None;
    app.composer.set_text("");
    let second_agent = crate::ui::snapshots::agent(2, "Reviewer");
    app.catalog.agents.push(second_agent);
    app.open_panel(crate::app::Panel::Agents);
    let _ = render(&mut app, 100, 20);
    assert!(app.hits.sheet_hit.list_rows >= 2, "expected agent rows");
    let click_y = app.hits.sheet_hit.list_y + 1;
    let click_x = app.hits.sheet_hit.area.x + 3;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: click_x,
        row: click_y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(
        matches!(&app.overlay, Overlay::Agents(list) if list.selected == 1),
        "single click must select row 1 without dismissing"
    );
    {
        let _guard = app._runtime.enter();
        app.app.on_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: click_x,
            row: click_y,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(
        matches!(&app.overlay, Overlay::AgentRebind(state) if state.target_agent_name == "Reviewer" && state.loading)
    );
    assert_eq!(
        app.resident.current().unwrap().info.agent_id.as_str(),
        native_id(1)
    );

    // Unified /diff split view supports live filename filtering and detail focus.
    let mut diff = crate::app::diff::DiffState::default();
    diff.set_files(vec![
        crate::app::diff::DiffFile {
            path: "src/ui/chrome.rs".into(),
            kind: minicore_host_core::workspace::ChangeKind::Added,
            lines: Some((120, 0)),
            failed: false,
            change_refs: Vec::new(),
        },
        crate::app::diff::DiffFile {
            path: "src/ui/views/diff.rs".into(),
            kind: minicore_host_core::workspace::ChangeKind::Modified,
            lines: Some((42, 18)),
            failed: false,
            change_refs: Vec::new(),
        },
    ]);
    app.overlay = Overlay::Diff(Box::new(diff));
    let wide = render(&mut app, 110, 20);
    assert!(wide.contains("Git diff · 2 files · +162 −18"), "{wide}");
    for ch in "diff".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let filtered = render(&mut app, 110, 20);
    assert!(filtered.contains("showing 1/2"), "{filtered}");
    assert!(filtered.contains("src/ui/views/diff.rs"), "{filtered}");
    app.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
    assert!(matches!(&app.overlay, Overlay::Diff(d) if d.list.filter.is_empty()));
    app.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Diff(d) if d.focus == crate::ui::views::split::PaneFocus::Detail
    ));
}

#[test]
fn sessions_sort_running_by_full_id_then_by_visible_age_and_id() {
    use SessionStatus::{Idle, Paused, Running};

    let mut app = app();
    let now = Timestamp::now().unix_milliseconds();
    let row = |id, seconds: i64, status| {
        let mut row = app.catalog.agents[0].sessions[0].clone();
        row.id = native_id(id).parse().unwrap();
        row.last_activity_at = Timestamp::from_unix_milliseconds(now - seconds * 1000).unwrap();
        row.status = status;
        row
    };
    let mut fork = row(1, 6900, Idle);
    fork.tree_parent = Some(crate::app::overlay::session_target(&row(5, 0, Idle)));
    let mut other = agent(2, "Reviewer");
    let mut same_id = row(2, 3800, Idle);
    same_id.agent_id = other.id.clone();
    other.sessions.push(same_id);
    app.catalog.agents[0].sessions = vec![
        row(9, 0, Running),
        row(6, 8 * 86400, Idle),
        row(2, 3900, Idle),
        row(5, 13 * 86400, Idle),
        row(8, 500, Running),
        row(3, 8000, Idle),
        row(7, 2 * 86400, Running),
        fork,
        row(4, 600, Paused),
    ];
    app.catalog.agents.insert(0, other);
    let order = app.session_rows();
    let ids: Vec<_> = order
        .iter()
        .map(|r| r.session_id.as_str().parse::<u64>().unwrap())
        .collect();
    assert_eq!(ids, [7, 8, 9, 4, 1, 2, 2, 3, 5, 6]);
    assert!(order[5].agent_id < order[6].agent_id);
}

#[test]
fn sessions_recent_cutoff_and_passive_refresh_never_retarget_the_draft() {
    use crate::app::overlay::SessionScope::Recently;
    use crate::app::{Panel, Ready, TaskFocus};

    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    let now = Timestamp::now().unix_milliseconds();
    let mut other = app.catalog.agents[0].sessions[0].clone();
    other.id = native_id(2).parse().unwrap();
    app.catalog.agents[0].sessions.push(other);
    app.open_panel(Panel::Sessions);
    app.select_sessions_scope(Recently);
    let order = app.sessions_sidebar().unwrap().rows.clone();
    app.sessions_sidebar_mut().unwrap().focus = TaskFocus::Composer;
    app.composer.set_text("Only for the first Session");

    let mut agents = app.catalog.agents.clone();
    agents[0].sessions[1].status = SessionStatus::Running;
    agents[0].sessions[0].last_activity_at =
        Timestamp::from_unix_milliseconds(now - 86_400_000).unwrap();
    let rows = agents[0].sessions.iter().collect::<Vec<_>>();
    for (sample, count) in [(now, 2), (now + 1, 1)] {
        assert_eq!(app.count_picker_sessions(&rows, sample).recent, count);
        assert_eq!(
            app.filter_picker_sessions(&rows, Recently, "", sample)
                .len(),
            count
        );
    }
    agents[0].sessions[0].last_activity_at =
        Timestamp::from_unix_milliseconds(now - 86_400_001).unwrap();
    agents[0].sessions.reverse();
    app.on_msg(Msg::Catalogs(Ok(Ready {
        agents,
        config: None,
        selected_agent: None,
    })));
    assert_eq!(app.sessions_sidebar().unwrap().rows, order);
    assert!(app.selected_session().is_none());
    assert_eq!(app.resident.current().unwrap().address(), order[0]);
    assert_eq!(app.composer.text(), "Only for the first Session");
    app.select_sessions_scope(crate::app::overlay::SessionScope::All);
    let sb = app.sessions_sidebar().unwrap();
    assert_eq!(sb.rows[0], order[1]);
    assert_eq!(sb.selected_target.as_ref(), Some(&order[0]));
}

#[test]
fn sessions_picker_filters_active_and_recent_sessions_and_cycles_tabs() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use minicore_host_protocol::TurnId;

    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    let mut running = app.catalog.agents[0].sessions[0].clone();
    running.id = "11111111111111111111".parse().unwrap();
    running.title = Some("Active build task".into());
    running.active_turn_id = Some(TurnId::new().unwrap());
    running.status = SessionStatus::Running;

    let mut idle = app.catalog.agents[0].sessions[0].clone();
    idle.id = "22222222222222222222".parse().unwrap();
    idle.title = Some("Finished archive".into());
    idle.active_turn_id = None;

    let mut paused = idle.clone();
    paused.id = "33333333333333333333".parse().unwrap();
    paused.title = Some("Paused review".into());
    paused.status = SessionStatus::Paused;
    paused.last_activity_at = Timestamp::from_unix_milliseconds(0).unwrap();
    app.catalog.agents[0].sessions = vec![running, paused, idle];
    app.open_panel(crate::app::Panel::Sessions);

    let all_view = render(app, 96, 20);
    assert!(
        all_view.contains("[All (3)] Active (2)  Recently (2)"),
        "{all_view}"
    );
    assert!(
        all_view.lines().next().unwrap().contains("2 active"),
        "{all_view}"
    );
    assert!(all_view.contains("Active build task"), "{all_view}");
    assert!(all_view.contains("Finished archive"), "{all_view}");

    // The Active scope includes paused sessions as well as running ones.
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    let running_view = render(app, 96, 20);
    assert!(running_view.contains("Active build task"), "{running_view}");
    assert!(running_view.contains("Paused review"), "{running_view}");
    assert!(
        !running_view.contains("Finished archive"),
        "idle session must be excluded under Active tab:\n{running_view}"
    );

    // Recently is independent of Active and always available, even in one workspace.
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    let recent = render(app, 180, 20);
    assert!(
        recent.contains("All (3)  Active (2) [Recently (2)]"),
        "{recent}"
    );
    assert!(recent.contains("Active build task") && recent.contains("Finished archive"));
    assert!(!recent.contains("Paused review"));
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    let back_all = render(app, 96, 20);
    assert!(back_all.contains("Finished archive"), "{back_all}");

    // Tab focuses the right-pane transcript detail; Esc returns focus to the list.
    app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert_eq!(
        app.active_split_focus(),
        Some(crate::app::overlay::TaskFocus::Detail)
    );
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(
        app.active_split_focus(),
        Some(crate::app::overlay::TaskFocus::List)
    );
}

#[test]
fn network_picker_shows_direct_and_configured_profiles_with_descriptions_and_filters() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use minicore_host_core::NetworkDescription;

    let mut app = app();
    app.catalog.models.push(
        serde_json::from_value(json!({
            "model":"gpt-6-luna", "provider":"fixture", "context_window":8192,
            "supported_reasoning":["auto"], "supports_tools":true, "supports_web_search":false
        }))
        .unwrap(),
    );
    let mut provider = crate::testing::http_provider("fixture");
    provider.default_network = Some("hk_socks".into());
    app.catalog.providers.push(provider);
    app.catalog.networks = vec![
        NetworkDescription {
            name: "direct".into(),
            description: None,
            is_default: false,
            proxy: None,
            no_proxy: None,
            has_ca_cert: false,
            connect_timeout_ms: None,
            available: true,
            unavailable_reason: None,
        },
        NetworkDescription {
            name: "hk_socks".into(),
            description: Some("Hong Kong SOCKS5 relay".into()),
            is_default: true,
            proxy: Some("socks5h://127.0.0.1:7890".into()),
            no_proxy: None,
            has_ca_cert: false,
            connect_timeout_ms: None,
            available: true,
            unavailable_reason: None,
        },
        NetworkDescription {
            name: "corp_http".into(),
            description: Some("Corporate HTTP gateway".into()),
            is_default: false,
            proxy: Some("http://127.0.0.1:8080".into()),
            no_proxy: None,
            has_ca_cert: false,
            connect_timeout_ms: None,
            available: true,
            unavailable_reason: None,
        },
    ];
    app.open_panel(crate::app::Panel::Network);

    let view = render(&mut app, 96, 22);
    assert!(view.contains("Network"), "{view}");
    assert!(view.contains("3 networks"), "{view}");
    assert!(view.contains("direct"), "{view}");
    assert!(view.contains("Direct connection (no proxy)"), "{view}");
    assert!(view.contains("hk_socks"), "{view}");
    assert!(view.contains("Hong Kong SOCKS5 relay"), "{view}");
    assert!(view.contains("corp_http"), "{view}");
    assert!(view.contains("Corporate HTTP gateway"), "{view}");

    // Typing filters by description and Enter returns Action::SetNetwork.
    for ch in "Corporate".chars() {
        app.on_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
    }
    let filtered = render(&mut app, 96, 22);
    assert!(filtered.contains("1 of 3"), "{filtered}");
    assert!(filtered.contains("corp_http"), "{filtered}");
    assert!(!filtered.contains("hk_socks"), "{filtered}");

    let action = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    assert_eq!(
        action,
        Some(crate::app::Action::SetNetwork(Some("corp_http".into())))
    );
}
