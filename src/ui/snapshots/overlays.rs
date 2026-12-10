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
        turn_id:turn_id(9),load_id:native_id(1).parse().unwrap(),selected:0,submitted:false,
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
            tool_call_id: "call_w".to_owned().into(),
        },
        "write",
    );
    previous.detail = "previous-turn.txt".into();
    previous.arguments = Some(serde_json::json!({"content":"Wrong turn input"}));
    session.transcript.push(Block::Tool(Box::new(previous)));
    let mut call = ToolCall::new(
        ToolCallRef {
            turn_id: turn_id(9),
            tool_call_id: "call_w".to_owned().into(),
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
fn a_choice_question_uses_input_wording_and_its_native_choice_index() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = app();
    let pending = interaction(
        json!({"kind":"tool_input","request":{"prompt":"Which branch?","choices":["main","feature"],"answer_kind":"single_choice"}}),
        "question",
        "question",
    );
    set_interaction(app.resident.current_mut().unwrap(), pending);
    let screen = render(&mut app, 90, 24);
    assert!(screen.contains("Waiting for input"), "{screen}");
    assert!(screen.contains("esc cancel turn"), "{screen}");
    assert!(!screen.contains("Waiting for approval"), "{screen}");
    assert!(app.on_key(KeyEvent::from(KeyCode::Char('y'))).is_none());
    app.on_key(KeyEvent::from(KeyCode::Down));
    assert_eq!(
        app.on_key(KeyEvent::from(KeyCode::Enter)),
        Some(crate::app::Action::Answer(crate::app::Answer::Choice(1)))
    );
}

#[test]
fn pending_and_submitted_interactions_allow_session_navigation_without_losing_the_answer() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    app.composer.set_text("conversation draft");
    let original = app.resident.current().unwrap().address();
    for request in [
        json!({"kind":"approval","prompt":"Allow this call?","risk":"low"}),
        json!({"kind":"tool_input","request":{"prompt":"Choose","choices":["one","two"],"answer_kind":"single_choice"}}),
        json!({"kind":"tool_input","request":{"prompt":"Answer","choices":[],"answer_kind":"text"}}),
    ] {
        for submitted in [false, true] {
            let session = app.resident.current_mut().unwrap();
            let mut pending = interaction(request.clone(), "question", "call-question");
            pending.submitted = submitted;
            let turn_id = pending.turn_id.clone();
            let interaction_id = pending.data.interaction_id.clone();
            set_interaction(session, pending);
            session.interaction_editor.set_text("retained answer");
            assert!(
                app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL))
                    .is_none()
            );
            assert!(app.sessions_sidebar_visible());
            app.on_key(KeyEvent::from(KeyCode::Esc));
            assert!(!app.sessions_sidebar_visible());
            let session = app.resident.current().unwrap();
            let pending = session.interaction.as_ref().unwrap();
            assert_eq!(session.address(), original);
            assert_eq!(pending.turn_id, turn_id);
            assert_eq!(pending.data.interaction_id, interaction_id);
            assert_eq!(pending.submitted, submitted);
            assert_eq!(session.interaction_editor.text(), "retained answer");
            assert_eq!(app.composer.text(), "conversation draft");
        }
    }
}

#[test]
fn a_text_question_uses_its_separate_editor_without_exposing_the_draft() {
    let mut app = app();
    app.composer.set_text("unsent conversation draft");
    let session = app.resident.current_mut().unwrap();
    let pending = interaction(
        json!({"kind":"tool_input","request":{"prompt":"Which branch should be used?","choices":[],"answer_kind":"text"}}),
        "question",
        "question",
    );
    set_interaction(session, pending);
    session.interaction_editor.set_text("feature/answer-editor");
    let rendered = render(&mut app, 90, 25);
    assert!(
        rendered.contains("Which branch should be used?") && rendered.contains("question · input"),
        "{rendered}"
    );
    assert!(
        rendered.contains("feature/answer-editor") && rendered.contains("Waiting for input"),
        "{rendered}"
    );
    assert!(
        !rendered.contains("unsent conversation draft") && !rendered.contains("Allow once"),
        "{rendered}"
    );
    assert_eq!(app.composer.text(), "unsent conversation draft");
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
    app.agents.push(agent(2, "Reviewer"));
    app.agents[0]
        .sessions
        .extend([catalog(&running), catalog(&asking), catalog(&done)]);
    app.agents[1].sessions.push(other);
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
                app.agents[0].sessions.push(info);
            } else {
                set_running(&mut session, live(index));
                app.agents[0].sessions.push(catalog(&session));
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
            assert!(
                first_title.contains('◆') && !second_title.contains('◆'),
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
        app.agents[0].sessions.push(catalog(&session));
    }
    app.open_panel(crate::app::Panel::Sessions);
    let screen = render(app, 110, 24);
    for id in ["111111", "122222"] {
        let (title, meta) = session_picker_card(&screen, id);
        assert!(title.contains("SAME_NAME_CONTROL"), "{screen}");
        assert!(meta.contains("Coder") && meta.contains(id), "{screen}");
    }

    let first_id = native_id(11_111_100_000_000_000_001);
    let first = app.agents[0]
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

    if let Some(sb) = &mut app.sessions_sidebar {
        sb.filter = "RENAMED_SESSION".into();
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
    app.agents[0].name = "工作代理名称".repeat(20);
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
        app.agents[0].sessions.push(catalog(&session));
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

#[test]
fn the_agent_picker_uses_real_owners_including_stopped_agents() {
    let mut app = app();
    let mut other = agent(2, "Reviewer");
    other.lifecycle = minicore_host_protocol::AgentLifecycle::Stopped;
    app.agents.push(other);
    app.open_panel(crate::app::Panel::Agents);
    let rendered = render(&mut app, 90, 18);
    assert!(
        rendered.contains("Coder") && rendered.contains("Reviewer") && rendered.contains("stopped"),
        "{rendered}"
    );
    snapshot("agents-picker", rendered);
}

#[test]
fn deleting_an_agent_requires_a_key_and_keeps_the_captured_session_scope() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut app = app();
    let child = catalog(&session(&app, 2, "Captured session"));
    app.agents[0].sessions = vec![child.clone()];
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
    app.agents[0].sessions.push(later);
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
    let mut same_id = app.agents[0].sessions[0].clone();
    same_id.agent_id = native_id(2).parse().unwrap();
    same_id.title = Some("Other Agent's session".into());
    app.agents.push(agent(2, "Reviewer"));
    app.agents[1].sessions.push(same_id.clone());
    app.open_panel(crate::app::Panel::Sessions);
    let screen = render(app, 110, 24);
    let current_marks = screen
        .lines()
        .filter(|line| line.contains('│'))
        .map(|line| line.split('│').next().unwrap_or(""))
        .filter(|left| left.contains("◆ "))
        .count();
    assert_eq!(current_marks, 1, "{screen}");
    let confirmed = |app: &App| match &app.overlay {
        Overlay::Confirm {
            action: crate::app::Action::DeleteSession(target),
            ..
        } => target.clone(),
        _ => panic!("deletion needs explicit confirmation"),
    };
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
    assert_eq!(confirmed(app), original);
    app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(app.sessions_sidebar_visible());
    app.on_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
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
    let original = app.resident.current().unwrap().address();
    let other = catalog(&session(app, 2, "Later session"));
    app.agents[0].sessions.push(other);
    app.open_panel(crate::app::Panel::Sessions);
    app.on_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::CONTROL));
    if let Some(sb) = &mut app.sessions_sidebar {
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
    assert!(app.selection.is_none());
    // Immediately clicking the same cell within DOUBLE_CLICK collapses again
    // without triggering double-click word selection.
    click(app, 5, header);
    assert!(app.selection.is_none(), "toggle click must not select word");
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
    app.return_stack.push(crate::app::ReturnEntry {
        active: child_target.clone(),
        host_session: parent,
        restore: crate::app::ReturnOverlay::Tasks {
            filter: String::new(),
            selected_child: child_target,
            detail_open: false,
            parent_return: None,
            restore_sessions: None,
        },
    });
    running_bash(&mut app);
    let rendered = render(&mut app, 110, 14);
    let activity = rendered
        .lines()
        .find(|line| line.contains("Working 0m"))
        .unwrap_or_default();
    assert!(activity.contains("↰ esc tasks"), "{activity}");
    assert!(activity.contains("ctrl+esc interrupt"), "{activity}");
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
        tool_call_id: "call_2".to_owned().into(),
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
    // double-click on the same row confirms and closes the sheet.
    app.overlay = Overlay::None;
    app.composer.set_text("");
    let second_agent = crate::ui::snapshots::agent(2, "Reviewer");
    app.agents.push(second_agent);
    app.open_panel(crate::app::Panel::Agents);
    let _ = render(&mut app, 100, 20);
    assert!(app.sheet_hit.list_rows >= 2, "expected agent rows");
    let click_y = app.sheet_hit.list_y + 1;
    let click_x = app.sheet_hit.area.x + 3;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: click_x,
        row: click_y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(
        matches!(app.overlay, Overlay::Agents { selected: 1, .. }),
        "single click must select row 1 without dismissing"
    );
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: click_x,
        row: click_y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(
        app.overlay.is_none(),
        "double click on the same sheet row must confirm and close"
    );

    // Unified /diff split view supports live filename filtering and detail focus.
    let mut diff = crate::app::diff::DiffState::default();
    diff.set_files(vec![
        crate::app::diff::DiffFile {
            path: "src/ui/chrome.rs".into(),
            kind: minicore_host_workspace::ChangeKind::Added,
            lines: Some((120, 0)),
            failed: false,
            change_refs: Vec::new(),
        },
        crate::app::diff::DiffFile {
            path: "src/ui/views/diff.rs".into(),
            kind: minicore_host_workspace::ChangeKind::Modified,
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
    assert!(matches!(&app.overlay, Overlay::Diff(d) if d.filter.is_empty()));
    app.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Diff(d) if d.focus == crate::ui::views::split::PaneFocus::Detail
    ));
}

#[test]
fn sessions_picker_running_scope_filters_active_sessions_and_tabs_cycle() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use minicore_host_protocol::TurnId;

    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    let mut running = app.agents[0].sessions[0].clone();
    running.id = "11111111111111111111".parse().unwrap();
    running.title = Some("Active build task".into());
    running.active_turn_id = Some(TurnId::new().unwrap());
    running.status = SessionStatus::Running;

    let mut idle = app.agents[0].sessions[0].clone();
    idle.id = "22222222222222222222".parse().unwrap();
    idle.title = Some("Finished archive".into());
    idle.active_turn_id = None;

    app.agents[0].sessions = vec![running, idle];
    app.open_panel(crate::app::Panel::Sessions);

    let all_view = render(app, 96, 20);
    assert!(all_view.contains("All (2)"), "{all_view}");
    assert!(all_view.contains("Running (1)"), "{all_view}");
    assert!(all_view.contains("Active build task"), "{all_view}");
    assert!(all_view.contains("Finished archive"), "{all_view}");

    // Shift+Tab switches to Running scope showing only running sessions.
    app.on_key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT));
    let running_view = render(app, 96, 20);
    assert!(running_view.contains("Active build task"), "{running_view}");
    assert!(
        !running_view.contains("Finished archive"),
        "idle session must be excluded under Running tab:\n{running_view}"
    );

    // Next Shift+Tab cycles back to All when only one workspace exists.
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
    app.networks = vec![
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
