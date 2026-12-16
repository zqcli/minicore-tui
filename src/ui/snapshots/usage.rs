use super::*;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

fn host_usage(fields: Value) -> minicore_host_core::UsageQueryResult {
    let mut value = serde_json::to_value(minicore_host_core::UsageQueryResult::default()).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

fn install_session_usage(
    app: &mut App,
    target: minicore_host_protocol::SessionRef,
    result: minicore_host_core::UsageQueryResult,
) {
    app.usage_cache.sessions.insert(
        target,
        crate::app::usage::SessionUsage {
            source: None,
            state: crate::app::usage::UsageQueryState::Ready(Box::new(result)),
        },
    );
    app.usage_cache.revision += 1;
    app.usage_cache.layout.clear();
}

fn usage_fixture() -> Fixture {
    use minicore_host_core::{
        ContextBoundModel, ContextHistory, ContextOccupancy, ContextOccupancySource,
        ContextQueuedInputs, ContextResponseUsage, ContextTurnBinding, SessionContextData,
        SessionContextSnapshot, UsageScope,
    };
    use minicore_host_protocol::{CompactionSettings, Residency};
    use minicore_host_runtime::model::Usage;

    let mut fixture = app();
    conversation(&mut fixture);
    let now = "2026-11-28T10:30:00Z".parse::<jiff::Timestamp>().unwrap();
    let tz = jiff::tz::TimeZone::UTC;
    fixture.usage_cache.clock_override = Some((now, tz));

    let target = fixture.resident.current().unwrap().address();
    let session_usage = host_usage(json!({
        "tokens": {"total":194200,"input":24800,"output":8400,"generated_output":8400,
            "cache_read":148600,"cache_write":12400,"cache_hit_pct":80.0},
        "requests_total":10,
        "messages":{"user":18,"assistant":34,"tool":86,"err":4},
        "rates":{"active_rpm":3.333,"peak_rpm":5,"active_tpm":64733.0,"peak_tpm":99750,
            "avg_ttft_ms":1120.0,"speed_tok_s":67.9},
        "by_model":[
            {"model":"anthropic/sonnet-4-5","requests":9,"input":22500,"output":7650,
             "reasoning":0,"cache_read":138600,"cache_write":11700,"total":180450,"sessions":1,"cache_hit_pct":80.2},
            {"model":"anthropic/haiku-4-5","requests":1,"input":2300,"output":750,
             "reasoning":0,"cache_read":10000,"cache_write":700,"total":13750,"sessions":1,"cache_hit_pct":76.9}],
        "by_tool":[{"name":"read_file","calls":32,"ok":32},{"name":"bash","calls":28,"ok":25},
                   {"name":"edit_file","calls":18,"ok":18},{"name":"grep","calls":8,"ok":8}]
    }));

    // Populate context snapshot for CONTEXT WINDOW (LAST REQ): 68.4k / 200k (34.2%).
    let session = fixture.resident.current_mut().unwrap();
    session.context = Some(SessionContextSnapshot {
        source: minicore_host_protocol::SessionIdentity {
            host_id: native_id(1).parse().unwrap(),
            host_incarnation: native_id(1).parse().unwrap(),
            agent_id: target.agent_id.clone(),
            session_id: target.session_id.clone(),
        },
        data: SessionContextData {
            controller_revision: 1,
            residency: Residency::Loaded,
            load_id: Some(native_id(1).parse().unwrap()),
            history_loaded: true,
            config_revision: 0,
            model: "anthropic/sonnet-4-5".parse().unwrap(),
            source: minicore_host_protocol::AgentSource::Native,
            occupancy: Some(ContextOccupancy {
                used_tokens: Some(68_400),
                window_tokens: Some(200_000),
                source: ContextOccupancySource::LastRequest,
            }),
            reasoning: minicore_host_protocol::ReasoningPreference::Auto,
            compaction_settings: CompactionSettings::default(),
            active_turn: Some(ContextTurnBinding {
                turn_id: turn_id(1),
                load_id: native_id(1).parse().unwrap(),
                config_revision: 0,
                model: ContextBoundModel {
                    model: "anthropic/sonnet-4-5".parse().unwrap(),
                    context_window: 200_000,
                },
                reasoning: minicore_host_protocol::ReasoningPreference::Auto,
                compaction_settings: CompactionSettings::default(),
                context_used_tokens: None,
                context_window_tokens: None,
            }),
            queued_inputs: ContextQueuedInputs {
                next_step: 0,
                next_turn: 0,
                agent_next_step: 0,
                agent_next_turn: 0,
            },
            history: Some(ContextHistory {
                position: 40,
                raw_items: 40,
                effective_items: 40,
                projection: None,
                latest_response: Some(ContextResponseUsage {
                    raw_item_index: 39,
                    model: "anthropic/sonnet-4-5".parse().unwrap(),
                    covered_by_compaction: false,
                    predates_compaction: false,
                    scope: UsageScope::SingleRequest,
                    valid_for_current_context: true,
                    prompt_tokens: Some(68_400),
                    generated_tokens: Some(800),
                    usage: Usage::new(10_400, 800, 0)
                        .with_cache_read_tokens(Some(50_000))
                        .with_cache_write_tokens(Some(8_000)),
                }),
            }),
            compaction: None,
            block_reason: None,
        },
    });

    if let Some(session) = fixture.resident.current_mut() {
        session.info.config.web_search = Some(minicore_host_protocol::WebSearchMode::Live);
        session.info.config.tools = ["read", "write", "edit", "apply_patch", "bash", "agent"]
            .into_iter()
            .map(|name| minicore_host_protocol::ToolBinding {
                name: name.to_owned(),
            })
            .collect();
    }
    fixture.catalog.models.push(
        serde_json::from_value(json!({
            "model": "gpt-6-luna",
            "provider": "openai",
            "context_window": 200_000,
            "supported_reasoning": ["auto", "low", "medium", "high", "max"],
            "supports_tools": true,
            "supports_web_search": true
        }))
        .unwrap(),
    );
    fixture
        .catalog
        .providers
        .push(minicore_host_core::ProviderDescription {
            name: "openai".into(),
            api: minicore_host_core::ProviderApi::Responses,
            stream: None,
            request_timeout_ms: None,
            default_network: minicore_host_core::DIRECT_NETWORK.into(),
            active_network: minicore_host_core::DIRECT_NETWORK.into(),
            custom_header_count: 0,
        });
    install_session_usage(&mut fixture, target, session_usage);

    fixture
}

// Ready-state layout is tested against a native response, not reconstructed history.
fn overall_fixture() -> minicore_host_core::UsageQueryResult {
    minicore_host_core::UsageQueryResult {
        tokens: minicore_host_core::UsageTokenTotals {
            total: Some(14_820_000),
            total_coverage: None,
            input: Some(1_900_000),
            output: Some(412_000),
            generated_output: Some(820_000),
            reasoning: Some(408_000),
            cache_read: Some(12_100_000),
            cache_write: Some(400_000),
            cache_hit_pct: Some(84.6),
        },
        rates: minicore_host_core::UsageRateTotals {
            active_rpm: Some(3.8),
            peak_rpm: Some(14),
            active_tpm: Some(128_000.0),
            peak_tpm: Some(612_000),
            avg_ttft_ms: Some(1_120.0),
            speed_tok_s: Some(64.5),
        },
        sessions_total: 110,
        main_sessions: 42,
        delegated_sessions: 68,
        requests_total: 618,
        active_days: 18,
        current_streak: 7,
        longest_streak: 14,
        peak_day_tokens: 3_980_000,
        daily: vec![
            minicore_host_core::DailyUsageRow {
                date: "2026-11-28".into(),
                input: 320_000,
                output: 60_000,
                reasoning: 40_000,
                cache_read: 1_900_000,
                cache_write: 80_000,
                total: 2_400_000,
                total_coverage: None,
                requests: 42,
                sessions: 5,
                top_model: Some("cus-resp/gpt-6.1-sol".into()),
            },
            minicore_host_core::DailyUsageRow {
                date: "2026-11-27".into(),
                input: 450_000,
                output: 80_000,
                reasoning: 50_000,
                cache_read: 3_300_000,
                cache_write: 100_000,
                total: 3_980_000,
                total_coverage: None,
                requests: 64,
                sessions: 8,
                top_model: Some("cus-resp/gpt-6.1-sol".into()),
            },
            minicore_host_core::DailyUsageRow {
                date: "2026-11-26".into(),
                input: 210_000,
                output: 40_000,
                reasoning: 30_000,
                cache_read: 900_000,
                cache_write: 20_000,
                total: 1_200_000,
                total_coverage: None,
                requests: 28,
                sessions: 4,
                top_model: Some("anthropic/sonnet-4-5".into()),
            },
        ],
        today_date: "2026-11-28".into(),
        today_label: "Nov 28".into(),
        now_hour: 14,
        hourly_tokens: [
            0, 0, 0, 0, 0, 0, 0, 0, 180_000, 520_000, 910_000, 420_000, 120_000, 190_000, 60_000,
            0, 0, 0, 0, 0, 0, 0, 0, 0,
        ],
        today_tokens: Some(2_400_000),
        today_total_coverage: None,
        by_model: vec![
            minicore_host_core::ModelUsageRow {
                model: "cus-resp/gpt-6.1-sol".into(),
                requests: 242,
                input: 900_000,
                output: 210_000,
                reasoning: 200_000,
                cache_read: 7_100_000,
                cache_write: 190_000,
                total: 8_600_000,
                total_coverage: None,
                cache_hit_pct: Some(88.7),
                sessions: 38,
            },
            minicore_host_core::ModelUsageRow {
                model: "anthropic/sonnet-4-5".into(),
                requests: 210,
                input: 600_000,
                output: 120_000,
                reasoning: 140_000,
                cache_read: 3_600_000,
                cache_write: 140_000,
                total: 4_600_000,
                total_coverage: None,
                cache_hit_pct: Some(85.7),
                sessions: 48,
            },
            minicore_host_core::ModelUsageRow {
                model: "openai/gpt-5.4".into(),
                requests: 166,
                input: 400_000,
                output: 82_000,
                reasoning: 68_000,
                cache_read: 1_400_000,
                cache_write: 70_000,
                total: 1_620_000,
                total_coverage: None,
                cache_hit_pct: Some(77.7),
                sessions: 24,
            },
        ],
        by_key: vec![
            minicore_host_core::KeyUsageRow {
                key_profile: "cus-resp · CUS_RESP_API_KEY".into(),
                provider: "cus-resp".into(),
                api_key_env: Some("CUS_RESP_API_KEY".into()),
                requests: 412,
                total: 11_300_000,
                total_coverage: None,
                models: vec!["cus-resp/gpt-6.1-sol".into()],
                sessions: 68,
                last_used_ms: 1_795_852_800_000,
            },
            minicore_host_core::KeyUsageRow {
                key_profile: "openai · OPENAI_API_KEY".into(),
                provider: "openai".into(),
                api_key_env: Some("OPENAI_API_KEY".into()),
                requests: 206,
                total: 3_520_000,
                total_coverage: None,
                models: vec!["openai/gpt-5.4".into()],
                sessions: 42,
                last_used_ms: 1_795_840_000_000,
            },
        ],
        top_sessions: vec![
            minicore_host_core::SessionUsageRow {
                agent_id: native_id(1).parse().unwrap(),
                session_id: native_id(1).parse().unwrap(),
                title: Some("Code Review 0.13.4".into()),
                preview: None,
                model: "cus-resp/gpt-6.1-sol".into(),
                is_delegated: false,
                delegated_tasks: 14,
                requests: 64,
                total: 3_980_000,
                total_coverage: None,
                cache_hit_pct: Some(92.4),
                last_activity_ms: 1_795_852_800_000,
                ephemeral: false,
                delegated_by: None,
                delegation_root: None,
                member_name: None,
            },
            minicore_host_core::SessionUsageRow {
                agent_id: native_id(1).parse().unwrap(),
                session_id: native_id(2).parse().unwrap(),
                title: Some("review-delegation".into()),
                preview: None,
                model: "anthropic/sonnet-4-5".into(),
                is_delegated: true,
                delegated_tasks: 0,
                requests: 22,
                total: 1_310_000,
                total_coverage: None,
                cache_hit_pct: Some(84.0),
                last_activity_ms: 1_795_842_000_000,
                ephemeral: true,
                delegated_by: None,
                delegation_root: None,
                member_name: None,
            },
            minicore_host_core::SessionUsageRow {
                agent_id: native_id(1).parse().unwrap(),
                session_id: native_id(3).parse().unwrap(),
                title: Some("Usage Dashboard".into()),
                preview: None,
                model: "openai/gpt-5.4".into(),
                is_delegated: false,
                delegated_tasks: 2,
                requests: 18,
                total: 890_000,
                total_coverage: None,
                cache_hit_pct: Some(80.1),
                last_activity_ms: 1_795_830_000_000,
                ephemeral: false,
                delegated_by: None,
                delegation_root: None,
                member_name: None,
            },
        ],
        available_models: vec!["cus-resp/gpt-6.1-sol".into()],
        available_keys: vec!["cus-resp · CUS_RESP_API_KEY".into()],
        messages: Default::default(),
        by_tool: Vec::new(),
        partial_usage: None,
        compaction_usage: None,
    }
}

fn complete_overall_fixture(app: &mut App) {
    app.on_msg(Msg::UsageOverallLoaded {
        generation: app.usage_cache.generation,
        result: Ok(Box::new(overall_fixture())),
    });
}

#[test]
fn quota_table_aligns_windows_percentages_and_local_resets() {
    let quota = serde_json::from_value(json!({"profiles": [{
        "source": minicore_host_protocol::AgentSource::External("agy".parse().unwrap()),
        "profile": "default", "agents": ["agy"], "status": "ok",
        "groups": [
            {"name": "Gemini Models", "buckets": [
                {"id": "a", "name": "Weekly Limit Remaining", "window": "weekly",
                 "remaining_pct": 20, "resets_at": "2026-12-15T01:49:57+08:00"},
                {"id": "b", "name": "Five Hour Limit Remaining", "window": "5h",
                 "remaining_pct": 96}
            ]},
            {"name": "Claude and GPT models", "buckets": [
                {"id": "c", "name": "", "window": "weekly", "remaining_pct": 100}
            ]},
            {"name": "模型组", "buckets": [
                {"id": "d", "name": "", "window": "24h", "remaining_pct": 0},
                {"id": "e", "name": "每日", "remaining_pct": 50},
                {"id": "7d", "name": "", "remaining_pct": 10},
                {"id": "f", "name": "", "window": "5h", "remaining_pct": 0.1},
                {"id": "g", "name": "", "window": "weekly", "remaining_pct": 99.9}
            ]}
        ]
    }]}))
    .unwrap();
    for (width, bar, pct_col) in [(118, 48, 84), (62, 9, 45), (60, 7, 43), (36, 0, 34)] {
        let mut lines = Vec::new();
        crate::ui::views::usage::append_quota_section(
            &mut lines,
            Some(&quota),
            false,
            None,
            width,
            false,
            Styles::of(Palette::plain()),
        );
        let rows: Vec<_> = lines.iter().map(ToString::to_string).collect();
        assert!(rows.iter().all(|row| crate::wrap::width(row) <= width));
        assert!(rows[0].ends_with("[r] refresh"));
        assert!(rows[1].starts_with("agy · default (agy)"));
        assert!(rows[1].ends_with("ok"));
        assert!(rows[3].starts_with("Gemini Models          Weekly"));
        assert!(rows[4].starts_with("                       5h"));
        assert!(rows[5].starts_with("Claude and GPT models  Weekly"));
        assert!(rows[6].contains("24h"));
        assert!(rows[7].contains("每日"));
        assert!(rows[8].contains("7d"));
        assert!(rows[9].contains("<1%"));
        assert!(rows[10].contains(">99%"));
        for row in &rows[3..] {
            let (before, _) = row.split_once('%').unwrap();
            assert_eq!(crate::wrap::width(before), pct_col);
        }
        if bar > 0 {
            assert!(rows[2].contains("Window  Remaining"));
            assert!(rows[2].ends_with("Resets (local)"));
            // local_zone() is UTC in tests.
            assert!(rows[3].ends_with("20%  12-14 17:49"));
            assert!(rows[4].ends_with("░   96%  —"));
            assert_eq!(rows[5].matches('█').count(), bar);
            assert_eq!(rows[6].matches('░').count(), bar);
            assert_eq!(rows[9].matches('█').count(), 1);
            assert_eq!(rows[10].matches('░').count(), 1);
        } else {
            assert!(rows[4].ends_with("96%"));
        }
    }

    // The extra rows trigger a scrollbar even at standard desktop heights.
    let Fixture { mut app, _runtime } = usage_fixture();
    let _rt = _runtime.enter();
    app.open_usage(crate::usage::UsageTab::Overall);
    complete_overall_fixture(&mut app);
    app.on_msg(Msg::UsageQuotaLoaded {
        generation: app.usage_cache.generation,
        result: Ok(Box::new(quota)),
    });
    let Overlay::Usage(view) = &mut app.overlay else {
        unreachable!()
    };
    view.scroll = 1000;
    let screen = render(&mut app, 120, 34);
    assert!(screen.contains("[r] refresh"), "{screen}");
    assert!(
        screen.lines().any(|row| {
            row.contains("agy · default (agy)") && row.contains("ok") && row.contains('┃')
        }),
        "{screen}"
    );
}

#[test]
fn usage_session_view_120x34() {
    let mut app = usage_fixture();
    let _rt = app._runtime.enter();
    app.overlay = Overlay::Usage(crate::app::usage::UsageOverlay::new(
        crate::usage::UsageTab::Session,
    ));
    snapshot("usage-session-120x34", render(&mut app, 120, 34));
}

#[test]
fn usage_overall_view_120x34() {
    let Fixture { mut app, _runtime } = usage_fixture();
    let _rt = _runtime.enter();
    app.open_usage(crate::usage::UsageTab::Overall);
    complete_overall_fixture(&mut app);
    snapshot("usage-overall-120x34", render(&mut app, 120, 34));
}

#[test]
fn usage_session_view_80x28() {
    let mut app = usage_fixture();
    let _rt = app._runtime.enter();
    app.overlay = Overlay::Usage(crate::app::usage::UsageOverlay::new(
        crate::usage::UsageTab::Session,
    ));
    snapshot("usage-session-80x28", render(&mut app, 80, 28));
}

#[test]
fn usage_overall_view_80x28() {
    let Fixture { mut app, _runtime } = usage_fixture();
    let _rt = _runtime.enter();
    app.open_usage(crate::usage::UsageTab::Overall);
    complete_overall_fixture(&mut app);
    snapshot("usage-overall-80x28", render(&mut app, 80, 28));
}

#[test]
fn usage_session_view_64x28() {
    let mut app = usage_fixture();
    let _rt = app._runtime.enter();
    app.overlay = Overlay::Usage(crate::app::usage::UsageOverlay::new(
        crate::usage::UsageTab::Session,
    ));
    snapshot("usage-session-64x28", render(&mut app, 64, 28));
}

#[test]
fn usage_overall_view_64x28() {
    let Fixture { mut app, _runtime } = usage_fixture();
    let _rt = _runtime.enter();
    app.open_usage(crate::usage::UsageTab::Overall);
    complete_overall_fixture(&mut app);
    snapshot("usage-overall-64x28", render(&mut app, 64, 28));
}

#[test]
fn usage_top_sessions_reveals_before_opening() {
    use crossterm::event::{MouseEvent, MouseEventKind};

    let Fixture { mut app, _runtime } = usage_fixture();
    let _rt = _runtime.enter();
    let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
    app.open_usage(crate::usage::UsageTab::Overall);
    app.on_key(key(KeyCode::Char('k')));
    app.on_key(key(KeyCode::Char('k')));
    let loading = render(&mut app, 64, 28);
    assert!(!loading.contains("enter open"), "{loading}");
    assert!(!loading.contains("c copy"), "{loading}");
    complete_overall_fixture(&mut app);
    let first = render(&mut app, 64, 28);
    assert!(first.contains("▸ Code Review 0.13.4"), "{first}");
    assert!(first.contains("enter open"), "{first}");

    app.on_key(key(KeyCode::Down));
    let second = render(&mut app, 64, 28);
    assert!(second.contains("▸ review-delegation"), "{second}");
    assert!(app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 3,
        row: 5,
        modifiers: KeyModifiers::NONE,
    }));
    let away = render(&mut app, 64, 28);
    assert!(!away.contains("▸ review-delegation"), "{away}");
    assert!(away.contains("enter locate"), "{away}");
    app.on_key(key(KeyCode::Char('r')));
    assert!(render(&mut app, 64, 28).contains("Loading usage"));
    complete_overall_fixture(&mut app);
    let refreshed = render(&mut app, 64, 28);
    assert_eq!(
        refreshed, away,
        "refresh must preserve the reading position"
    );
    app.on_key(key(KeyCode::Enter));
    let located = render(&mut app, 64, 28);
    assert!(located.contains("▸ review-delegation"), "{located}");

    app.on_key(key(KeyCode::PageUp));
    let away = render(&mut app, 64, 28);
    assert!(!away.contains("▸ review-delegation"), "{away}");
    app.on_key(key(KeyCode::Up));
    let first = render(&mut app, 64, 28);
    assert!(first.contains("▸ Code Review 0.13.4"), "{first}");

    // A batched key or a replaced snapshot must not open an unseen destination.
    app.on_key(key(KeyCode::Down));
    app.on_key(key(KeyCode::Enter));
    let second = render(&mut app, 64, 28);
    assert!(second.contains("▸ review-delegation"), "{second}");
    app.on_key(key(KeyCode::Char('1')));
    complete_overall_fixture(&mut app);
    app.on_key(key(KeyCode::Enter));
    let first = render(&mut app, 64, 28);
    assert!(first.contains("▸ Code Review 0.13.4"), "{first}");
    app.on_key(key(KeyCode::Enter));
    assert!(app.overlay.is_none());
}

#[test]
fn usage_view_narrow_no_color_and_interactions() {
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };

    let mut app = usage_fixture();
    let _rt = app._runtime.enter();
    app.overlay = Overlay::Usage(crate::app::usage::UsageOverlay::new(
        crate::usage::UsageTab::Session,
    ));

    // Full-screen read-only usage view hides the inactive composer and caret.
    let backend = TestBackend::new(80, 28);
    let mut terminal = Terminal::new(backend).unwrap();
    let mut caret = None;
    terminal
        .draw(|frame| {
            caret = crate::ui::draw(frame, &mut app);
        })
        .unwrap();
    assert!(caret.is_none(), "usage view must hide composer caret");
    let rendered_80 = render(&mut app, 80, 28);
    assert!(
        !rendered_80.contains("view open") && !rendered_80.contains("Message…"),
        "full-screen read-only usage view must hide the inactive composer:\n{rendered_80}"
    );
    assert!(
        rendered_80.contains("← Usage"),
        "full-screen usage view must show back title:\n{rendered_80}"
    );

    // Narrow <60 cols stacks bottom columns and wraps KPIs to 3x4 without panicking.
    let narrow_session = render(&mut app, 52, 56);
    assert!(narrow_session.contains("Usage"), "{narrow_session}");
    assert!(narrow_session.contains("BY MODEL"), "{narrow_session}");
    assert!(narrow_session.contains("TOP TOOLS"), "{narrow_session}");
    assert!(
        narrow_session.contains("ACTIVE FEATURES"),
        "{narrow_session}"
    );
    assert!(
        narrow_session.contains("ENABLED TOOLS (6)"),
        "{narrow_session}"
    );
    assert!(
        narrow_session.contains("trigger 95%") && narrow_session.contains("target 50%"),
        "compaction must display both trigger and target percentages:\n{narrow_session}"
    );
    // On shorter 52x28 terminals, Down/PageDown scrolls cleanly to the stacked panes.
    app.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    let narrow_scrolled = render(&mut app, 52, 28);
    assert!(narrow_scrolled.contains("TOP TOOLS"), "{narrow_scrolled}");

    // Tab switches to Overall, `m` cycles Metric, `t` cycles Range, `c` shows Copied badge.
    app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Usage(u) if u.tab == crate::usage::UsageTab::Overall
    ));
    complete_overall_fixture(&mut app);
    let overall_80 = render(&mut app, 80, 28);
    assert!(overall_80.contains("ACTIVITY HEATMAP"), "{overall_80}");
    // Heatmap Sunday row must have no blank tail — future cells use solid blocks too.
    let sun_line = overall_80
        .lines()
        .find(|line| line.trim_start().starts_with("Sun"))
        .expect("heatmap Sunday row");
    assert_eq!(
        sun_line.matches("██").count(),
        24,
        "all 24 weeks including future Sunday cell must be filled with solid blocks: {sun_line:?}"
    );

    app.on_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Usage(u) if u.metric == crate::usage::UsageMetric::Sessions
    ));
    app.on_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Usage(u) if u.range == crate::usage::UsageRange::Days90
    ));
    // Direct range shortcuts 1..5 select 7d/30d/90d/1y/All-Time.
    app.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Usage(u) if u.range == crate::usage::UsageRange::Days7
    ));
    app.on_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Usage(u) if u.range == crate::usage::UsageRange::Year1
    ));
    app.on_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::NONE));
    assert!(matches!(
        &app.overlay,
        Overlay::Usage(u) if u.range == crate::usage::UsageRange::AllTime
    ));
    // `d` toggles include_delegated and reflects `Main only` in top subtitle.
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    let main_only = render(&mut app, 60, 20);
    let title = main_only.lines().next().unwrap();
    assert!(title.contains("← Usage · All-Time · Main only"), "{title}");
    assert_eq!(title.matches("Overall").count(), 1, "{title}");
    assert!(title.contains("[Overall]"), "{title}");
    assert!(!main_only.contains("tab tab"), "{main_only}");
    assert!(main_only.contains("esc back"), "{main_only}");
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    complete_overall_fixture(&mut app);
    // `k` cycles Models -> Keys -> Sessions -> Models.
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    let keys_view = render(&mut app, 80, 28);
    assert!(keys_view.contains("BY KEY · PROVIDER"), "{keys_view}");
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    let sessions_view = render(&mut app, 80, 28);
    assert!(sessions_view.contains("TOP SESSIONS"), "{sessions_view}");
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
    // `c` dispatches an async clipboard write that completes with `Msg::Flash`;
    // deliver the completion synchronously in this pure rendering test.
    app.on_msg(Msg::Flash("Copied usage summary".into()));
    let with_copied = render(&mut app, 80, 28);
    assert!(with_copied.contains("✓ Copied"), "{with_copied}");

    // Wide 180x42 terminal fills the full viewport width without a narrow cap.
    let wide_overall = render(&mut app, 180, 42);
    let top_rule = wide_overall.lines().nth(1).expect("top rule row");
    assert_eq!(
        top_rule.matches('─').count(),
        178,
        "full-screen usage header rule must span full symmetric inner width: {top_rule:?}"
    );
    let wide_sun = wide_overall
        .lines()
        .find(|line| line.trim_start().starts_with("Sun"))
        .expect("wide heatmap Sunday row");
    assert_eq!(
        wide_sun.matches("██").count(),
        58,
        "wide 180-col heatmap must fill full width (58 weeks): {wide_sun:?}"
    );

    // NO_COLOR plain palette renders cleanly without colors using shade blocks.
    app.view.styles = Styles::of(Palette::plain());
    let plain = render(&mut app, 80, 28);
    assert!(plain.contains("ACTIVITY HEATMAP"), "{plain}");
    assert!(plain.contains("░░"), "plain mode uses shade tiles: {plain}");

    // Clicking the `← Usage` back header closes the view.
    let back = app.hits.usage_hit.back_btn;
    assert!(!back.is_empty(), "back button hit rect must be populated");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: back.x,
        row: back.y,
        modifiers: KeyModifiers::NONE,
    });
    assert!(app.overlay.is_none());
}

#[test]
fn usage_scroll_shares_offscreen_copy_text_until_width_or_snapshot_changes() {
    let Fixture { mut app, _runtime } = usage_fixture();
    let _rt = _runtime.enter();
    app.open_usage(crate::usage::UsageTab::Overall);
    complete_overall_fixture(&mut app);

    let _ = render(&mut app, 100, 12);
    let top = app.view.view_surface.clone().unwrap();
    assert!(
        top.lines
            .iter()
            .skip(usize::from(top.area.height))
            .any(|line| line.contains("BY MODEL"))
    );

    app.on_key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE));
    let _ = render(&mut app, 100, 12);
    let scrolled = app.view.view_surface.as_ref().unwrap();
    assert!(scrolled.scroll > top.scroll);
    assert!(Arc::ptr_eq(&top.lines, &scrolled.lines));

    let _ = render(&mut app, 52, 12);
    let resized = app.view.view_surface.as_ref().unwrap().lines.clone();
    assert!(!Arc::ptr_eq(&top.lines, &resized));

    app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    let mut refreshed = overall_fixture();
    refreshed.tokens.total = Some(42_000);
    app.on_msg(Msg::UsageOverallLoaded {
        generation: app.usage_cache.generation,
        result: Ok(Box::new(refreshed)),
    });
    let _ = render(&mut app, 52, 12);
    let changed = &app.view.view_surface.as_ref().unwrap().lines;
    assert!(!Arc::ptr_eq(&resized, changed));
    assert!(changed.iter().any(|line| line.contains("42k")));
}

#[test]
fn usage_overall_uses_only_the_requested_host_snapshot() {
    let Fixture { mut app, _runtime } = usage_fixture();
    let _rt = _runtime.enter();
    app.open_usage(crate::usage::UsageTab::Overall);
    let pending = render(&mut app, 100, 30);
    assert!(pending.contains("Loading usage from Host…"), "{pending}");
    assert!(!pending.contains("TOTAL TOK"), "{pending}");

    let all_time = app.usage_cache.generation;
    complete_overall_fixture(&mut app);
    let ready = render(&mut app, 100, 30);
    assert!(ready.contains("14.82M"), "{ready}");

    app.on_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
    app.on_msg(Msg::UsageOverallLoaded {
        generation: all_time,
        result: Ok(Box::new(overall_fixture())),
    });
    let pending = render(&mut app, 100, 30);
    assert!(pending.contains("7d · Main only"), "{pending}");
    assert!(pending.contains("Loading usage from Host…"), "{pending}");
    assert!(!pending.contains("TOTAL TOK"), "{pending}");

    app.on_msg(Msg::UsageOverallLoaded {
        generation: app.usage_cache.generation,
        result: Err("test query fault".into()),
    });
    let failed = render(&mut app, 100, 30);
    assert!(failed.contains("Usage unavailable · r retry"), "{failed}");
    assert!(!failed.contains("TOTAL TOK"), "{failed}");

    app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    let mut filtered = overall_fixture();
    filtered.tokens.total = Some(42_000);
    filtered.top_sessions.clear();
    app.on_msg(Msg::UsageOverallLoaded {
        generation: app.usage_cache.generation,
        result: Ok(Box::new(filtered)),
    });
    let retried = render(&mut app, 100, 30);
    assert!(retried.contains("42k"), "{retried}");
    assert!(!retried.contains("14.82M"), "{retried}");
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    app.on_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
    let empty = render(&mut app, 120, 36);
    assert!(empty.contains("TOP SESSIONS"), "{empty}");
    assert!(!empty.contains("enter open"), "{empty}");
    assert!(!empty.contains("↑/↓ select"), "{empty}");
}

#[test]
#[ignore = "dumps true-color Ratatui buffers to JSON for visual QA screenshots"]
fn dump_usage_frames_for_visual_qa() {
    use ratatui::style::{Color, Modifier};
    let out_dir = std::env::var("USAGE_DUMP_DIR").expect("set USAGE_DUMP_DIR");
    std::fs::create_dir_all(&out_dir).unwrap();

    fn color_json(c: Color) -> String {
        match c {
            Color::Rgb(r, g, b) => format!("[{r},{g},{b}]"),
            _ => "null".to_string(),
        }
    }

    let cases: &[(&str, crate::usage::UsageTab, u16, u16, bool)] = &[
        (
            "session_180x42_dark",
            crate::usage::UsageTab::Session,
            180,
            42,
            true,
        ),
        (
            "overall_180x42_dark",
            crate::usage::UsageTab::Overall,
            180,
            42,
            true,
        ),
        (
            "overall_180x42_light",
            crate::usage::UsageTab::Overall,
            180,
            42,
            false,
        ),
        (
            "session_120x34_dark",
            crate::usage::UsageTab::Session,
            120,
            34,
            true,
        ),
        (
            "overall_120x34_dark",
            crate::usage::UsageTab::Overall,
            120,
            34,
            true,
        ),
        (
            "session_120x34_light",
            crate::usage::UsageTab::Session,
            120,
            34,
            false,
        ),
        (
            "overall_120x34_light",
            crate::usage::UsageTab::Overall,
            120,
            34,
            false,
        ),
        (
            "session_80x28_dark",
            crate::usage::UsageTab::Session,
            80,
            28,
            true,
        ),
        (
            "overall_80x28_dark",
            crate::usage::UsageTab::Overall,
            80,
            28,
            true,
        ),
        (
            "overall_64x28_dark",
            crate::usage::UsageTab::Overall,
            64,
            28,
            true,
        ),
    ];

    for &(name, tab, w, h, dark) in cases {
        let mut app = usage_fixture();
        let _rt = app._runtime.enter();
        app.view.styles = Styles::of(if dark {
            Palette::dark()
        } else {
            Palette::light()
        });
        if tab == crate::usage::UsageTab::Overall {
            app.open_usage(tab);
            complete_overall_fixture(&mut app.app);
        } else {
            app.overlay = Overlay::Usage(crate::app::usage::UsageOverlay::new(tab));
        }
        let backend = TestBackend::new(w, h);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                crate::ui::draw(frame, &mut app);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut rows = Vec::with_capacity(h as usize);
        for y in 0..h {
            let mut cells = Vec::with_capacity(w as usize);
            for x in 0..w {
                let c = &buf[(x, y)];
                let sym = serde_json::to_string(c.symbol()).unwrap();
                let bold = c.modifier.contains(Modifier::BOLD);
                let dim = c.modifier.contains(Modifier::DIM);
                let italic = c.modifier.contains(Modifier::ITALIC);
                cells.push(format!(
                    "{{\"s\":{sym},\"fg\":{},\"bg\":{},\"b\":{bold},\"d\":{dim},\"i\":{italic}}}",
                    color_json(c.fg),
                    color_json(c.bg),
                ));
            }
            rows.push(format!("[{}]", cells.join(",")));
        }
        let json = format!(
            "{{\"width\":{w},\"height\":{h},\"dark\":{dark},\"rows\":[{}]}}",
            rows.join(",")
        );
        std::fs::write(format!("{out_dir}/{name}.json"), json).unwrap();
    }

    // Also dump the new 0.13.4 Host-backed Overall `BY KEY · PROVIDER` and `TOP SESSIONS` panes.
    let mut host_app = usage_fixture();
    let _rt = host_app._runtime.enter();
    host_app.open_usage(crate::usage::UsageTab::Overall);
    complete_overall_fixture(&mut host_app.app);
    for (name, pane) in [
        ("overall_120x34_keys_dark", crate::usage::OverallPane::Keys),
        (
            "overall_120x34_sessions_dark",
            crate::usage::OverallPane::Sessions,
        ),
    ] {
        let mut ov = crate::app::usage::UsageOverlay::new(crate::usage::UsageTab::Overall);
        ov.pane = pane;
        host_app.overlay = Overlay::Usage(ov);
        let backend = TestBackend::new(120, 34);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|frame| {
                crate::ui::draw(frame, &mut host_app);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut rows = Vec::with_capacity(34);
        for y in 0..34u16 {
            let mut cells = Vec::with_capacity(120);
            for x in 0..120u16 {
                let c = &buf[(x, y)];
                let sym = serde_json::to_string(c.symbol()).unwrap();
                let bold = c.modifier.contains(Modifier::BOLD);
                let dim = c.modifier.contains(Modifier::DIM);
                let italic = c.modifier.contains(Modifier::ITALIC);
                cells.push(format!(
                    "{{\"s\":{sym},\"fg\":{},\"bg\":{},\"b\":{bold},\"d\":{dim},\"i\":{italic}}}",
                    color_json(c.fg),
                    color_json(c.bg),
                ));
            }
            rows.push(format!("[{}]", cells.join(",")));
        }
        let json = format!(
            "{{\"width\":120,\"height\":34,\"dark\":true,\"rows\":[{}]}}",
            rows.join(",")
        );
        std::fs::write(format!("{out_dir}/{name}.json"), json).unwrap();
    }
}

#[test]
fn usage_session_renders_active_outbound_and_custom_header_count() {
    use minicore_host_core::{
        ModelDescription, NetworkDescription, ProviderApi, ProviderDescription,
    };

    let mut app = usage_fixture();
    let _rt = app._runtime.enter();
    let active_model = app.resident.current().unwrap().info.config.model.clone();
    app.catalog.models = vec![ModelDescription {
        model: active_model,
        provider: "edge".into(),
        context_window: 200_000,
        supported_reasoning: vec![minicore_host_protocol::ReasoningPreference::Auto],
        default_reasoning: None,
        supports_tools: true,
        supports_web_search: true,
        web_search: None,
        stream: None,
    }];
    app.catalog.providers = vec![ProviderDescription {
        name: "edge".into(),
        api: ProviderApi::Responses,
        stream: None,
        request_timeout_ms: None,
        default_network: "edge_socks".into(),
        active_network: "edge_socks".into(),
        custom_header_count: 2,
    }];
    app.catalog.networks = vec![NetworkDescription {
        name: "edge_socks".into(),
        description: None,
        is_default: false,
        proxy: Some("$EDGE_SOCKS_PROXY".into()),
        no_proxy: None,
        has_ca_cert: false,
        connect_timeout_ms: None,
        available: true,
        unavailable_reason: None,
    }];
    app.overlay = Overlay::Usage(crate::app::usage::UsageOverlay::new(
        crate::usage::UsageTab::Session,
    ));

    let rendered = render(&mut app, 120, 36);
    assert!(
        rendered.contains("Network")
            && rendered.contains("edge_socks ($EDGE_SOCKS_PROXY) · 2 headers"),
        "expected network and header count in /usage Session:\n{rendered}"
    );
}

#[test]
fn usage_session_switches_between_main_subagents_and_combined() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use minicore_host_core::{
        ModelUsageRow, SessionUsageRow, ToolUsageRow, UsageMessageTotals, UsageQueryResult,
        UsageRateTotals, UsageTokenTotals,
    };
    use minicore_host_protocol::{SessionId, SessionRef};

    let mut app = usage_fixture();
    let _rt = app._runtime.enter();
    let main_ref = app.resident.current().unwrap().address();
    let child_a_id: SessionId = native_id(101).parse().unwrap();
    let child_b_id: SessionId = native_id(102).parse().unwrap();
    let child_a = SessionRef {
        agent_id: main_ref.agent_id.clone(),
        session_id: child_a_id.clone(),
    };
    let child_b = SessionRef {
        agent_id: main_ref.agent_id.clone(),
        session_id: child_b_id.clone(),
    };

    // Add one catalog subagent (`edge_audit`) and one reclaimed ephemeral subagent (`reviewer`).
    let mut child_a_summary = super::catalog(app.resident.current().unwrap());
    child_a_summary.id = child_a_id.clone();
    child_a_summary.title = Some("edge_audit".into());
    child_a_summary.delegated_by = Some(main_ref.clone());
    child_a_summary.delegation_root = Some(main_ref.clone());
    app.catalog.agents[0].sessions.push(child_a_summary);

    let child_a_usage = host_usage(json!({
        "tokens":{"total":15500,"input":4000,"output":1000,"generated_output":1000,
            "cache_read":10000,"cache_write":500,"cache_hit_pct":69.0},
        "requests_total":1,"messages":{"user":1,"assistant":2,"tool":3,"err":0},
        "by_model":[{"model":"openai/gpt-5.4","requests":1,"input":4000,"output":1000,
             "reasoning":0,"cache_read":10000,"cache_write":500,"total":15500,"sessions":1}],
        "by_tool":[{"name":"bash","calls":3,"ok":3}]
    }));

    // Reclaimed Memory subagent (`reviewer`) comes purely from Host's scoped usage ledger.
    let reviewer_host = UsageQueryResult {
        tokens: UsageTokenTotals {
            total: Some(9_000),
            total_coverage: None,
            input: Some(2_000),
            output: Some(1_000),
            generated_output: Some(1_000),
            reasoning: None,
            cache_read: Some(6_000),
            cache_write: None,
            cache_hit_pct: Some(75.0),
        },
        rates: UsageRateTotals::default(),
        sessions_total: 1,
        delegated_sessions: 1,
        requests_total: 1,
        by_model: vec![ModelUsageRow {
            model: "openai/gpt-5.4-mini".into(),
            requests: 1,
            input: 2_000,
            output: 1_000,
            reasoning: 0,
            cache_read: 6_000,
            cache_write: 0,
            total: 9_000,
            total_coverage: None,
            cache_hit_pct: Some(75.0),
            sessions: 1,
        }],
        messages: UsageMessageTotals {
            user: 1,
            assistant: 1,
            tool: 2,
            err: 0,
        },
        by_tool: vec![ToolUsageRow {
            name: "read".into(),
            calls: 2,
            ok: 2,
        }],
        ..UsageQueryResult::default()
    };
    let tree = UsageQueryResult {
        tokens: UsageTokenTotals {
            total: Some(88_000),
            total_coverage: None,
            input: Some(20_000),
            output: Some(8_000),
            generated_output: Some(8_000),
            reasoning: None,
            cache_read: Some(60_000),
            cache_write: None,
            cache_hit_pct: Some(75.0),
        },
        sessions_total: 3,
        main_sessions: 1,
        delegated_sessions: 2,
        requests_total: 6,
        top_sessions: vec![SessionUsageRow {
            agent_id: child_b.agent_id.clone(),
            session_id: child_b.session_id.clone(),
            title: None,
            preview: None,
            model: "openai/gpt-5.4-mini".into(),
            is_delegated: true,
            delegated_tasks: 0,
            requests: 1,
            total: 9_000,
            total_coverage: None,
            cache_hit_pct: Some(75.0),
            last_activity_ms: 1_795_860_010_000,
            ephemeral: true,
            delegated_by: Some(main_ref.clone()),
            delegation_root: Some(main_ref.clone()),
            member_name: Some("reviewer".into()),
        }],
        ..UsageQueryResult::default()
    };
    app.open_usage(crate::usage::UsageTab::Session);
    let original_generation = app.usage_cache.generation;
    app.on_msg(Msg::UsageSessionTreeLoaded {
        generation: original_generation,
        root: main_ref.clone(),
        result: Ok(Box::new(tree.clone())),
    });

    // Default selection is Main, with switcher strip listing Main, subagents, and All (+2).
    let main_screen = render(&mut app, 120, 36);
    assert!(main_screen.contains("[Main]"), "{main_screen}");
    assert!(main_screen.contains("edge_audit"), "{main_screen}");
    assert!(main_screen.contains("reviewer"), "{main_screen}");
    assert!(main_screen.contains("All (+2)"), "{main_screen}");
    assert!(main_screen.contains("←/→ agent"), "{main_screen}");
    let narrow = render(&mut app, 60, 20);
    assert!(narrow.contains("[Main]"), "{narrow}");
    assert!(!narrow.contains("tab tab"), "{narrow}");
    assert!(narrow.contains("esc back"), "{narrow}");

    // Right arrow switches to first subagent (`edge_audit`) using the exact same Session layout.
    app.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    install_session_usage(&mut app, child_a.clone(), child_a_usage);
    let child_a_screen = render(&mut app, 120, 36);
    assert!(child_a_screen.contains("[edge_audit]"), "{child_a_screen}");
    assert!(
        child_a_screen.contains("edge_audit · subagent"),
        "{child_a_screen}"
    );
    assert!(child_a_screen.contains("15.5k"), "{child_a_screen}");
    assert!(child_a_screen.contains("TOP TOOLS"), "{child_a_screen}");
    assert!(child_a_screen.contains("bash"), "{child_a_screen}");

    // Next right arrow switches to reclaimed Memory subagent (`reviewer`).
    app.on_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
    install_session_usage(&mut app, child_b.clone(), reviewer_host);
    let child_b_screen = render(&mut app, 120, 36);
    assert!(child_b_screen.contains("[reviewer]"), "{child_b_screen}");
    assert!(child_b_screen.contains("(memory)"), "{child_b_screen}");
    assert!(child_b_screen.contains("9k"), "{child_b_screen}");
    assert!(child_b_screen.contains("read"), "{child_b_screen}");

    // `a` jumps to combined `All (+2)` rollup and labels context window as Main.
    app.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
    app.on_msg(Msg::UsageSessionTreeLoaded {
        generation: original_generation,
        root: main_ref.clone(),
        result: Ok(Box::new(tree.clone())),
    });
    let loading = render(&mut app, 120, 36);
    assert!(loading.contains("[All (+2)]"), "{loading}");
    assert!(loading.contains("Loading usage from Host"), "{loading}");
    assert!(!loading.contains("88k"), "{loading}");
    assert!(!loading.contains("MAIN CONTEXT WINDOW"), "{loading}");

    let generation = app.usage_cache.generation;
    app.on_msg(Msg::UsageSessionTreeLoaded {
        generation,
        root: main_ref.clone(),
        result: Err("ledger unavailable".into()),
    });
    let failed = render(&mut app, 120, 36);
    assert!(failed.contains("ledger unavailable"), "{failed}");
    assert!(failed.contains("[All (+2)]"), "{failed}");
    assert!(!failed.contains("88k"), "{failed}");
    assert!(!failed.contains("MAIN CONTEXT WINDOW"), "{failed}");
    app.feedback.notices.clear();
    let after_notice = render(&mut app, 120, 36);
    assert!(
        after_notice.contains("Usage unavailable · r retry"),
        "{after_notice}"
    );
    assert!(
        !after_notice.contains("ledger unavailable"),
        "no extra persistent Usage error: {after_notice}"
    );

    app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
    let generation = app.usage_cache.generation;
    app.on_msg(Msg::UsageSessionTreeLoaded {
        generation,
        root: main_ref,
        result: Ok(Box::new(tree)),
    });
    let combined_screen = render(&mut app, 120, 36);
    assert!(combined_screen.contains("[All (+2)]"), "{combined_screen}");
    assert!(
        combined_screen.contains("MAIN CONTEXT WINDOW (LAST REQ)"),
        "{combined_screen}"
    );
    assert!(combined_screen.contains("88k"), "{combined_screen}");

    // Drawing Overall must not replace the Session target, even when too small for a body.
    for (height, expected) in [(36, "[All (+2)]"), (3, "[reviewer]")] {
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        render(&mut app, 120, height);
        app.on_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let screen = render(&mut app, 120, 36);
        assert!(screen.contains(expected), "{screen}");
        app.on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
    }

    // Clicking the `Main` chip switches back cleanly.
    let main_rect = app.hits.usage_hit.target_hits[0].0;
    assert!(app.on_mouse(crossterm::event::MouseEvent {
        kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: main_rect.x + 1,
        row: main_rect.y,
        modifiers: KeyModifiers::NONE,
    }));
    let back_to_main = render(&mut app, 120, 36);
    assert!(back_to_main.contains("[Main]"), "{back_to_main}");
}
