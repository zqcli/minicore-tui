//! Terminal rendering fixtures use native Host values and an in-process connection.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use minicore_host::HostClient;
use minicore_host_core::{
    AgentSummary, Host, ResourceFuture, ResourceResolver, SessionInfo, SessionSnapshot,
    SessionSummary, TurnStateData,
};
use minicore_host_protocol::MessageMode::{FollowUp, Steer};
use minicore_host_protocol::{
    Fault, FaultKind, MessageMode, Scheduling, SessionConfig, SessionRef, SessionStatus, Timestamp,
    ToolCallRef, TurnId, TurnOutcome,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::app::{App, LiveTurn, Msg, Overlay, Scroll, Session};
use crate::transcript::{Block, ChangeSummary, RequestKey, ToolCall, ToolState, UserKind};
use crate::ui::theme::{Palette, Styles};

pub(super) struct Fixture {
    pub app: App,
    pub _runtime: tokio::runtime::Runtime,
}
impl std::ops::Deref for Fixture {
    type Target = App;
    fn deref(&self) -> &App {
        &self.app
    }
}
impl std::ops::DerefMut for Fixture {
    fn deref_mut(&mut self) -> &mut App {
        &mut self.app
    }
}
struct NoExecution;
impl ResourceResolver for NoExecution {
    fn validate(&self, _: &SessionConfig) -> Result<(), Fault> {
        Ok(())
    }
    fn resolve<'a>(&'a self, _: &'a SessionConfig) -> ResourceFuture<'a> {
        Box::pin(async {
            Err(Fault::new(
                FaultKind::SessionResourceMissing,
                "render fixture has no execution resources",
            ))
        })
    }
}

pub(super) fn native_id(index: u64) -> String {
    format!("{index:020}")
}
pub(super) fn turn_id(index: u64) -> TurnId {
    native_id(index).parse().unwrap()
}
fn stamp(value: &str) -> Option<Timestamp> {
    Some(serde_json::from_value(json!(value)).unwrap())
}

pub(super) fn app() -> Fixture {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let client = runtime.block_on(async {
        HostClient::in_process(Host::memory(Arc::new(NoExecution)).unwrap()).unwrap()
    });
    let (tx, _rx) = mpsc::channel::<Msg>(crate::app::tasks::MESSAGE_CAPACITY);
    let mut app = App::new(client, tx, PathBuf::from("/work/minicore-tui"));
    app.view.styles = Styles::of(Palette::dark());
    app.feedback.ready = true;
    app.catalog.agents = vec![agent(1, "Coder")];
    app.catalog.selected_agent = Some(native_id(1).parse().unwrap());
    let session = session(&app, 1, "Cache the parser");
    app.catalog.agents[0].sessions = vec![catalog(&session)];
    app.resident.insert(session);
    app.resident.select(Some(1));
    Fixture {
        app,
        _runtime: runtime,
    }
}

pub(super) fn info(index: u64, title: &str) -> SessionInfo {
    let mut config = serde_json::to_value(SessionConfig::default()).unwrap();
    config["model"] = json!("gpt-6-luna");
    config["reasoning"] = json!("max");
    config["workspace"] = json!({"path":"/work/minicore-tui"});
    serde_json::from_value(json!({
        "id":native_id(index),"agent_id":native_id(1),"title":title,"mode":"memory",
        "origin": { "kind": "user" },
        "created_at":"2026-10-20T21:38:00Z","last_activity_at":"2026-10-20T21:38:00Z",
        "binding_revision":0,"external_continuity":{"kind":"none"},
        "pending_reconcile_operation_id":null,
        "agent_config_revision":0,"config_revision":0,"config":config
    }))
    .unwrap()
}
fn owned_work() -> Value {
    json!({"model":false,"tools":[],"preparing":false,"compaction":null,"tool_cleanup":false,"scope_cleanup":false,"result_handoff":false})
}
pub(super) fn session(app: &App, index: u64, title: &str) -> Session {
    let info = info(index, title);
    let target = SessionRef {
        agent_id: info.agent_id.clone(),
        session_id: info.id.clone(),
    };
    let state: SessionSnapshot = serde_json::from_value(json!({
        "host_id":native_id(1),"host_incarnation":native_id(1),"agent_id":info.agent_id,"session_id":info.id,
        "binding_revision":info.binding_revision,
        "data":{"binding_revision":info.binding_revision,"external_continuity":info.external_continuity,
        "pending_reconcile_operation_id":null,
        "owned_work":owned_work(),"end_reason":null,"deletion":null,"mode":"memory","controller_revision":0,
        "lifecycle":"open","scheduling":"auto","pause_reasons":[],"residency":"loaded","load_id":native_id(1),"runner_revision":0,
        "active_turn_id":null,"pending_interactions":[],"next_step":[],"next_turn":[],
        "block_reason":null,"last_result":null}
    })).unwrap();
    let history =
        crate::history::HistoryWindow::empty_tail(minicore_host_protocol::SessionIdentity {
            host_id: state.host_id.clone(),
            host_incarnation: state.host_incarnation.clone(),
            agent_id: state.agent_id.clone(),
            session_id: state.session_id.clone(),
        });
    Session::new(info, state, index, app.host.client.session(target), history)
}
pub(super) fn catalog(session: &Session) -> SessionSummary {
    let info = &session.info;
    let state = &session.state.data;
    SessionSummary {
        origin: info.origin.clone(),
        binding_revision: info.binding_revision,
        created_at: info.created_at,
        last_activity_at: Timestamp::now(),
        workspace: info.config.workspace.clone(),
        model: info.config.model.clone(),
        reasoning: info.config.reasoning,
        id: info.id.clone(),
        agent_id: info.agent_id.clone(),
        role: "assistant".into(),
        title: info.title.clone(),
        first_user_preview: info.first_user_preview.clone(),
        mode: info.mode,
        config_revision: info.config_revision,
        status: session.status(),
        last_outcome: session.last_outcome(),
        lifecycle: state.lifecycle,
        scheduling: state.scheduling,
        pause_reasons: state.pause_reasons.clone(),
        residency: state.residency,
        active_turn_id: state.active_turn_id.clone(),
        next_step: state.next_step.len(),
        next_turn: state.next_turn.len(),
        agent_next_step: state.agent_next_step.len(),
        agent_next_turn: state.agent_next_turn.len(),
        pending_interactions: state.pending_interactions.len(),
        owned_work: state.owned_work.clone(),
        block_reason: state.block_reason.clone(),
        deletion: None,
        end_reason: None,
        forked_from: info.forked_from.clone(),
        tree_parent: info.tree_parent.clone(),
        delegated_by: info.delegated_by.clone(),
        delegation_root: info.delegation_root.clone(),
    }
}
fn agent(index: u64, name: &str) -> AgentSummary {
    serde_json::from_value(json!({"id":native_id(index),"host_id":native_id(1),"name":name,"mode":"memory","lifecycle":"active",
        "config_revision":0,"deletion":null,"sessions":[]})).unwrap()
}
pub(super) fn live(index: u64) -> LiveTurn {
    let state: TurnStateData = serde_json::from_value(
        json!({"state":"running","runner_revision":0,"config_revision":0,
        "outcome":null,"requests":1,"tool_rounds":0,"phase":"model","model_retry":null,
        "model_attempts":[1],"fault":null,"cleanup_faults":[]}),
    )
    .unwrap();
    LiveTurn {
        turn_id: turn_id(index),
        load_id: Some(native_id(1).parse().unwrap()),
        state,
        started: tokio::time::Instant::now(),
        bound_at: None,
        running_tool: None,
        running_search: None,
        interrupting: false,
    }
}
pub(super) fn set_running(session: &mut Session, live: LiveTurn) {
    session.state.data.active_turn_id = Some(live.turn_id.clone());
    session.state.data.status = SessionStatus::Running;
    session.live = Some(live);
}
fn tool() -> ToolCall {
    let mut call = ToolCall::new(
        ToolCallRef {
            turn_id: turn_id(1),
            tool_call_id: "call_1".parse().unwrap(),
        },
        "bash",
    );
    call.detail = "$ cargo test --lib".into();
    call.state = ToolState::Succeeded;
    call.duration = Some(std::time::Duration::from_millis(4200));
    call.exit_code = Some(0);
    call.output = vec!["running 131 tests".into(), "test result: ok".into()];
    call.output_dropped = 14;
    call
}

fn conversation(app: &mut App) {
    let session = app.resident.current_mut().expect("session");
    let transcript = &mut session.transcript;
    transcript.push(Block::User {
        text: "Why does the parser re-parse the whole message on every delta?".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    });
    transcript.push(Block::Assistant {
        key: RequestKey::response(turn_id(1), 0),
        reasoning: "The layout cache only keyed on the block revision...".into(),
        text: "It does not any more. The **streaming renderer** keeps the stable prefix and\nre-renders only the tail, so a delta costs one small parse.".into(),
        streaming: false,
        partial: false,
        expanded: None,
    });
    transcript.push(Block::Tool(Box::new(tool())));
    transcript.push(Block::TurnEnd {
        turn_id: turn_id(1),
        outcome: TurnOutcome::Completed,
        reason: None,
        fault_code: None,
        finished_at: None,
        duration: Some(std::time::Duration::from_secs(12)),
        requests: 2,
        tool_rounds: 1,
        changes: ChangeSummary::new(2),
    });
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("terminal");
    crate::terminal::draw_frame(&mut terminal, |frame| crate::ui::draw(frame, app)).expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let mut out = String::new();
    for row in 0..buffer.area.height {
        let mut line = String::new();
        for column in 0..buffer.area.width {
            line.push_str(buffer[(column, row)].symbol());
        }
        out.push_str(line.trim_end_matches(' '));
        out.push('\n');
    }
    out
}

/// Compares `rendered` with the checked-in frame `tests/snapshots/{name}.txt`,
/// reviewed with the code that draws it; `UPDATE_SNAPSHOTS=1 cargo test` writes it.
fn snapshot(name: &str, rendered: String) {
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.txt"));
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::write(file, rendered).expect("write snapshot");
        return;
    }
    let expected = std::fs::read_to_string(&file).unwrap_or_else(|error| {
        panic!("{}: {error}; UPDATE_SNAPSHOTS=1 creates it", file.display())
    });
    assert_eq!(expected, rendered, "frame differs from {name}.txt");
}

#[test]
fn idle_screen_shows_the_rail_composer_and_footer() {
    let mut app = app();
    conversation(&mut app);
    snapshot("idle", render(&mut app, 70, 20));
}

#[test]
fn expanded_cards_show_hidden_lines_at_the_cut() {
    let mut app = app();
    let mut read = tool();
    read.name = "read".into();
    read.detail = "src/main.rs:1-40".into();
    read.duration = None;
    read.exit_code = None;
    read.output = vec!["1: fn main() {".into(), "2:     run();".into()];
    read.output_dropped = 0;
    read.output_lines = Some(40);
    let transcript = &mut app.resident.current_mut().unwrap().transcript;
    transcript.push(Block::Tool(Box::new(tool())));
    transcript.push(Block::Tool(Box::new(read)));
    app.view.tools_expanded = true;
    snapshot("expanded-cards", render(&mut app, 70, 32));
}

#[test]
fn the_draft_is_the_welcome_header_over_the_editor_and_the_footer() {
    let mut app = app();
    app.resident = Default::default();
    app.catalog.launch.model = Some("gpt-6-luna".parse().unwrap());
    app.catalog.launch.reasoning = Some(minicore_host_protocol::ReasoningPreference::Max);
    let screen = render(&mut app, 70, 14);
    snapshot("draft", screen.clone());
    assert!(!screen.contains("No session"), "a draft shows no status");

    app.feedback.ready = false;
    let screen = render(&mut app, 70, 16);
    assert!(screen.contains("██▄  ▄██  MiniCore  v"), "{screen}");
    assert!(screen.contains("Starting MiniCore Host…"), "{screen}");
}

#[test]
fn the_screen_shows_earlier_content_while_streaming() {
    let mut app = app();
    conversation(&mut app);
    let session = app.resident.current_mut().expect("session");
    session.transcript.push(Block::User {
        text: "Now stream a longer answer.".into(),
        kind: UserKind::Prompt,
        at: stamp("2026-10-20T21:41:09Z"),
        expanded: None,
    });
    session.transcript.push(Block::Assistant {
        key: RequestKey::response(turn_id(2), 0),
        reasoning: "I should explain the anchor rule first, then show it.".into(),
        text: "An anchored view keeps its block and row, so\nnew output below never moves the text you\nare reading. Only scrolling to the end returns\nto following.".into(),
        streaming: true,
        partial: false,
        expanded: None,
    });
    snapshot("streaming", render(&mut app, 70, 20));
}

fn conversation_with_follow_up(app: &mut App) {
    conversation(app);
    let transcript = &mut app.resident.current_mut().unwrap().transcript;
    transcript.push(Block::User {
        text: "How does the cache handle edits?\nShow an example.".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    });
}

#[test]
fn an_anchored_view_does_not_move_when_content_grows() {
    let mut app = app();
    conversation_with_follow_up(&mut app);
    // Scroll up: the anchor is the first user block.
    app.view.scroll = Scroll::Anchor {
        block: 0,
        offset: 0,
    };
    let before = render(&mut app, 70, 20);
    let session = app.resident.current_mut().expect("session");
    session.transcript.push(Block::Assistant {
        key: RequestKey::response(turn_id(3), 0),
        reasoning: String::new(),
        text: (0..60)
            .map(|index| format!("appended line {index}"))
            .collect::<Vec<_>>()
            .join("\n\n"),
        streaming: true,
        partial: false,
        expanded: None,
    });
    let after = render(&mut app, 70, 20);
    assert_eq!(
        before.lines().take(10).collect::<Vec<_>>(),
        after.lines().take(10).collect::<Vec<_>>(),
        "the anchored top must not be replaced:\n{before}\n---\n{after}"
    );
    assert!(
        after.contains("↓ Jump to latest message · End"),
        "the label marks content below an anchored view:\n{after}"
    );
    assert!(
        matches!(app.view.scroll, Scroll::Anchor { .. }),
        "{:?}",
        app.view.scroll
    );
}

#[test]
fn the_editor_grows_with_its_content_and_caps_at_twelve_rows() {
    let mut app = app();
    app.composer.set_text(
        &(0..20)
            .map(|index| format!("line {index} of a long draft"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let rendered = render(&mut app, 60, 60);
    let editor_rows = rendered
        .lines()
        .filter(|line| line.starts_with(" ▎"))
        .count();
    assert_eq!(
        editor_rows, 12,
        "the editor caps at twelve rows:\n{rendered}"
    );
    assert!(rendered.contains("line 19 of a long draft"), "{rendered}");
}

#[test]
fn the_footer_reports_model_and_reasoning_without_duplicate_status() {
    let mut app = app();
    app.composer.set_text("hello");
    let rendered = render(&mut app, 80, 12);
    let footer = rendered.lines().last().unwrap_or_default();
    assert!(footer.starts_with(" ▸ minicore-tui"), "{footer}");
    assert!(
        footer.contains("gpt-6-luna/max · ask"),
        "model/reasoning and approval live on the left preserving hyphens: {footer}"
    );
    assert!(
        !footer.contains('@'),
        "an unknown branch is left out: {footer}"
    );
    assert!(
        !footer.contains("ctx"),
        "no context before it is known: {footer}"
    );
    assert!(
        !footer.contains('↑'),
        "no token totals before any usage: {footer}"
    );
}

#[test]
fn the_footer_shows_current_request_usage_and_context_percent_and_folds_overflow_badges() {
    let mut app = app();
    app.catalog.models.push(
        serde_json::from_value(json!({
            "model": "gpt-6-luna",
            "provider": "openai",
            "context_window": 200_000,
            "supported_reasoning": ["auto", "max"],
            "supports_tools": true,
            "supports_web_search": true
        }))
        .unwrap(),
    );
    let session = app.resident.current_mut().unwrap();
    session.branch = Some("main".into());
    session.info.config.web_search = Some(minicore_host_protocol::WebSearchMode::Live);
    session.info.config.execution.approval = minicore_host_protocol::ApprovalMode::Auto;
    session.context = Some(context(
        session,
        json!({"input_tokens":50500,"output_tokens":1800,"cache_read_tokens":33800}),
        Some(84_300),
        Some(1_800),
    ));
    let rendered = render(&mut app, 110, 12);
    let footer = rendered.lines().last().unwrap();
    assert!(footer.contains("minicore-tui@main"), "{footer}");
    assert!(footer.contains("gpt-6-luna/max · web · auto"), "{footer}");
    // 50,500 + 33,800 = 84,300 / 200,000 = 42.2% (reuses ContextUsage::from_context + format_compact_tokens)
    let expected_ratio = crate::usage::ContextUsage::from_context(
        app.resident.current().unwrap().context.as_ref(),
        Some(200_000),
    )
    .format_ratio(false)
    .unwrap();
    assert!(
        footer.ends_with(&format!("{expected_ratio} ↓1.8k R33.8k")),
        "latest request usage + context % pinned at bottom-right: {footer}"
    );

    // At this width the title and branch yield before the web badge folds.
    let narrow = render(&mut app, 65, 12);
    let narrow_footer = narrow.lines().last().unwrap();
    assert!(narrow_footer.contains("▸ minicore-tui"), "{narrow_footer}");
    assert!(narrow_footer.contains("gpt-6-luna/max"), "{narrow_footer}");
    assert!(narrow_footer.contains("auto"), "{narrow_footer}");
    assert!(
        narrow_footer.contains("+1"),
        "overflow badge should fold into +1: {narrow_footer}"
    );
    assert!(
        narrow_footer.ends_with(&expected_ratio),
        "compact footer keeps context occupancy ratio visible: {narrow_footer}"
    );
    assert_eq!(crate::wrap::width(footer), 109);
    let tight = render(&mut app, 48, 12);
    let tight = tight.lines().last().unwrap();
    assert!(
        tight.contains("▸ minic")
            && tight.contains("gpt-6")
            && tight.contains("auto")
            && tight.ends_with(&expected_ratio),
        "{tight}"
    );
    for columns in [60, 50, 30] {
        let narrow = render(&mut app, columns, 12);
        assert!(
            narrow
                .lines()
                .all(|row| crate::wrap::width(row) <= columns as usize)
        );
    }
}

#[test]
fn the_footer_uses_latest_request_not_cumulative_totals_and_handles_post_compaction() {
    let mut app = app();
    app.catalog.models.push(
        serde_json::from_value(json!({
            "model": "gpt-6-luna",
            "provider": "openai",
            "context_window": 372_000,
            "supported_reasoning": ["auto", "max"],
            "supports_tools": true,
            "supports_web_search": true
        }))
        .unwrap(),
    );
    let session = app.resident.current_mut().unwrap();
    // Simulate cumulative transcript totals (e.g. 500k input across 10 older turns)
    // vs latest single request (18k total prompt = 1.5k uncached + 16.5k cache_read).
    session.transcript.record_usage(
        1,
        serde_json::from_value(json!({"input_tokens":500_000,"output_tokens":9_000})).unwrap(),
    );
    session.context = Some(context(
        session,
        json!({"input_tokens":1500,"output_tokens":55,"cache_read_tokens":16500}),
        Some(18_000),
        Some(55),
    ));
    let rendered = render(&mut app, 110, 12);
    let footer = rendered.lines().last().unwrap();
    assert!(
        footer.ends_with("18k/372k (4.8%) ↓55 R16.5k"),
        "footer must show latest request + context %, not cumulative 500k: {footer}"
    );
    assert!(!footer.contains("500k"), "{footer}");

    // Post-compaction: latest_response is covered by compaction -> shows `—/372k` matching `/usage`.
    let session = app.resident.current_mut().unwrap();
    session
        .context
        .as_mut()
        .unwrap()
        .data
        .history
        .as_mut()
        .unwrap()
        .latest_response
        .as_mut()
        .unwrap()
        .covered_by_compaction = true;
    let post = render(&mut app, 110, 12);
    let post_footer = post.lines().last().unwrap();
    assert!(
        post_footer.ends_with("—/372k"),
        "post-compaction footer must match /usage (—/372k): {post_footer}"
    );
}

#[test]
fn the_footer_shows_latest_decode_speed_and_folds_before_output() {
    let mut app = app();
    app.catalog.models.push(
        serde_json::from_value(json!({
            "model": "gpt-6-luna",
            "provider": "openai",
            "context_window": 200_000,
            "supported_reasoning": ["auto", "max"],
            "supports_tools": true,
            "supports_web_search": true
        }))
        .unwrap(),
    );
    let session = app.resident.current_mut().unwrap();
    session.branch = Some("main".into());
    session.context = Some(context(
        session,
        json!({"input_tokens":50500,"output_tokens":1800,"reasoning_tokens":0,"cache_read_tokens":33800}),
        Some(84_300),
        Some(1_800),
    ));
    let response = minicore_host_core::ModelResponseData {
        model: Some("gpt-6-luna".parse().unwrap()),
        content: Vec::new(),
        finish_reason: minicore_host_runtime::model::ModelFinishReason::Stop,
        usage: minicore_host_runtime::model::Usage::new(50_500, 1_800, 0)
            .with_cache_read_tokens(Some(33_800)),
        usage_scope: minicore_host_core::UsageScope::SingleRequest,
        prompt_tokens: Some(84_300),
        generated_tokens: Some(1_800),
        timing: Some(minicore_host_runtime::model::ModelTiming {
            first_token_ms: Some(500),
            duration_ms: Some(26_815),
        }),
    };
    // 1800 / (26.815 - 0.500) = 68.402... -> 68.4t/s
    session.transcript.record_response_metrics(5, &response);

    let wide = render(&mut app, 118, 12);
    let wide_footer = wide.lines().last().unwrap();
    assert!(
        wide_footer.ends_with("84.3k/200k (42.1%) ↓1.8k R33.8k 68.4t/s"),
        "wide footer shows latest authoritative decode speed: {wide_footer}"
    );

    // Tightening drops R33.8k first while keeping speed, then drops speed before ↓1.8k.
    let no_cache = render(&mut app, 97, 12);
    let no_cache_footer = no_cache.lines().last().unwrap();
    assert!(
        no_cache_footer.ends_with("84.3k/200k (42.1%) ↓1.8k 68.4t/s"),
        "cache folds before speed: {no_cache_footer}"
    );

    let no_speed = render(&mut app, 89, 12);
    let no_speed_footer = no_speed.lines().last().unwrap();
    assert!(
        no_speed_footer.ends_with("84.3k/200k (42.1%) ↓1.8k"),
        "speed folds before output: {no_speed_footer}"
    );

    // A retained suffix response is no longer current when its prompt predates compaction.
    let session = app.resident.current_mut().unwrap();
    let mut projected = session.context.clone().unwrap();
    projected.data.occupancy = Some(minicore_host_core::ContextOccupancy {
        used_tokens: None,
        window_tokens: Some(200_000),
        source: minicore_host_core::ContextOccupancySource::Unknown,
    });
    projected
        .data
        .history
        .as_mut()
        .unwrap()
        .latest_response
        .as_mut()
        .unwrap()
        .valid_for_current_context = false;
    let previous = session.context.replace(projected);
    let projected = render(&mut app, 118, 12);
    let footer = projected.lines().last().unwrap();
    assert!(!footer.contains("t/s"), "stale decode speed: {footer}");
    app.resident.current_mut().unwrap().context = previous;

    // Newer response without timing honestly clears speed rather than repeating the old one.
    let no_timing = minicore_host_core::ModelResponseData {
        timing: None,
        ..response
    };
    app.resident
        .current_mut()
        .unwrap()
        .transcript
        .record_response_metrics(6, &no_timing);
    let cleared = render(&mut app, 118, 12);
    assert!(
        !cleared.lines().last().unwrap().contains("t/s"),
        "response without timing must not retain prior response speed: {}",
        cleared.lines().last().unwrap()
    );
}

pub(super) fn context(
    session: &Session,
    usage: Value,
    prompt_tokens: Option<u64>,
    generated_tokens: Option<u64>,
) -> minicore_host_core::SessionContextSnapshot {
    serde_json::from_value(json!({
        "host_id":session.state.host_id,"host_incarnation":session.state.host_incarnation,"agent_id":session.info.agent_id,"session_id":session.info.id,
        "data":{"controller_revision":0,"residency":"loaded","load_id":native_id(1),"history_loaded":true,"config_revision":0,
        "model":"gpt-6-luna","source":"native","compaction_settings":session.info.config.execution.compaction,"active_turn":null,
        "queued_inputs":{"next_step":0,"next_turn":0},"history":{"position":8,"raw_items":6,"effective_items":6,"projection":null,
        "latest_response":{"raw_item_index":5,"model":"gpt-6-luna","covered_by_compaction":false,"scope":"single_request","valid_for_current_context":true,"usage":usage,"prompt_tokens":prompt_tokens,"generated_tokens":generated_tokens}},"compaction":null,
        "block_reason":null}
    })).unwrap()
}

#[test]
fn context_view_distinguishes_reported_occupancy_from_turn_usage() {
    use minicore_host_core::{ContextOccupancy, ContextOccupancySource, UsageScope};

    let mut app = app();
    let session = app.resident.current_mut().unwrap();
    let mut snapshot = context(session, json!({}), Some(1_830_372), Some(800));
    snapshot.data.source = minicore_host_protocol::AgentSource::External("agy".parse().unwrap());
    snapshot.data.occupancy = Some(ContextOccupancy {
        used_tokens: Some(278_900),
        window_tokens: Some(512_000),
        source: ContextOccupancySource::ExternalReported,
    });
    let response = snapshot
        .data
        .history
        .as_mut()
        .unwrap()
        .latest_response
        .as_mut()
        .unwrap();
    response.scope = UsageScope::TurnAggregate;
    response.valid_for_current_context = false;
    session.context = Some(snapshot);
    app.overlay = Overlay::Context { scroll: 0 };

    let screen = render(&mut app, 110, 18);
    assert!(
        screen.contains("278.9k / 512k (54.5%) · reported"),
        "{screen}"
    );
    assert!(screen.contains("external (agy)"), "{screen}");
    assert!(screen.contains("gpt-6-luna (turn aggregate)"), "{screen}");
    assert!(
        screen.contains("Usage totals cover the entire turn."),
        "{screen}"
    );
    let footer = screen.lines().last().unwrap();
    assert!(footer.ends_with("278.9k/512k (54.5%)"), "{footer}");
}

#[test]
fn context_usage_requires_matching_model_and_proven_prompt_count() {
    use crate::usage::{ContextUsage, CurrentRequestUsage};
    let fixture = app();
    let session = fixture.resident.current().unwrap();
    let mut snapshot = context(
        session,
        json!({"input_tokens":1500,"output_tokens":55,"cache_read_tokens":16500}),
        None,
        None,
    );
    assert_eq!(
        ContextUsage::from_context(Some(&snapshot), Some(200_000)).used,
        None
    );
    assert_eq!(
        CurrentRequestUsage::from_context(Some(&snapshot), Some(200_000)).output,
        None
    );
    let response = snapshot
        .data
        .history
        .as_mut()
        .unwrap()
        .latest_response
        .as_mut()
        .unwrap();
    response.prompt_tokens = Some(0);
    response.generated_tokens = Some(0);
    assert_eq!(
        ContextUsage::from_context(Some(&snapshot), Some(200_000)).used,
        Some(0)
    );
    let response = snapshot
        .data
        .history
        .as_mut()
        .unwrap()
        .latest_response
        .as_mut()
        .unwrap();
    response.prompt_tokens = Some(18_000);
    response.generated_tokens = Some(55);
    assert_eq!(
        ContextUsage::from_context(Some(&snapshot), Some(200_000)).used,
        Some(18_000)
    );
    snapshot.data.model = "another-model".parse().unwrap();
    let mismatch = CurrentRequestUsage::from_context(Some(&snapshot), Some(200_000));
    assert_eq!(
        (mismatch.context.used, mismatch.output, mismatch.cache_read),
        (None, None, None)
    );
    // An active turn uses its bound model, not a newly selected next-turn model.
    snapshot.data.active_turn = Some(minicore_host_core::ContextTurnBinding {
        turn_id: turn_id(1),
        load_id: native_id(1).parse().unwrap(),
        config_revision: 0,
        model: minicore_host_core::ContextBoundModel {
            model: "gpt-6-luna".parse().unwrap(),
            context_window: 100_000,
        },
        reasoning: minicore_host_protocol::ReasoningPreference::Auto,
        compaction_settings: session.info.config.execution.compaction.clone(),
        context_used_tokens: None,
        context_window_tokens: None,
    });
    let bound = CurrentRequestUsage::from_context(Some(&snapshot), Some(200_000));
    assert_eq!(
        (bound.context.used, bound.context.limit),
        (Some(18_000), Some(100_000))
    );
    snapshot
        .data
        .history
        .as_mut()
        .unwrap()
        .latest_response
        .as_mut()
        .unwrap()
        .covered_by_compaction = true;
    let compacted = CurrentRequestUsage::from_context(Some(&snapshot), Some(200_000));
    assert_eq!(
        (
            compacted.context.used,
            compacted.output,
            compacted.cache_read
        ),
        (None, None, None)
    );
}

/// The last transcript row never touches the stack below it, and the
/// composer's tint spans the whole row.
#[test]
fn a_blank_row_separates_the_transcript_and_the_composer_band_is_full_width() {
    let mut app = app();
    for index in 0..40 {
        app.resident
            .current_mut()
            .expect("session")
            .transcript
            .push(Block::User {
                text: format!("prompt {index}"),
                kind: UserKind::Prompt,
                at: None,
                expanded: None,
            });
    }
    let backend = TestBackend::new(50, 14);
    let mut terminal = Terminal::new(backend).expect("terminal");
    crate::terminal::draw_frame(&mut terminal, |frame| crate::ui::draw(frame, &mut app))
        .expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let row = |y: u16| -> String {
        (0..50)
            .map(|x| buffer[(x, y)].symbol())
            .collect::<String>()
            .trim_end()
            .to_owned()
    };
    let composer = terminal.backend().cursor_position().y;
    assert_eq!(
        row(composer),
        " ▎ Message… · / commands · @ files",
        "the empty editor shows its subtle contextual placeholder on column 2"
    );
    assert_eq!(row(composer - 1), " ▎", "the editor's top pad row");
    assert_eq!(
        row(composer - 2),
        "",
        "one gap row; an idle activity line takes no row"
    );
    assert_eq!(row(composer - 3).trim(), "▎", "the card's bottom pad row");
    assert!(
        row(composer - 4).contains("prompt 39"),
        "{}",
        row(composer - 4)
    );
    assert_eq!(
        buffer[(0u16, composer)].bg,
        Color::Reset,
        "the left gutter is never painted"
    );
    assert_eq!(
        buffer[(48u16, composer)].bg,
        Palette::dark().composer_bg,
        "the band fills the symmetric inner width"
    );
    assert_eq!(
        buffer[(49u16, composer)].bg,
        Color::Reset,
        "the right gutter is never painted"
    );
}

#[test]
fn the_status_spinner_moves_with_time() {
    use std::time::Duration;
    let frames: std::collections::HashSet<&str> = (0..10)
        .map(|step| crate::ui::status::spinner(Duration::from_millis(step * 80)))
        .collect();
    assert_eq!(frames.len(), 10, "every tick shows the next frame");
    assert_eq!(
        crate::ui::status::spinner(Duration::from_millis(800)),
        crate::ui::status::spinner(Duration::ZERO)
    );
}

#[test]
fn a_fatal_host_error_explains_how_to_quit() {
    let mut app = app();
    app.feedback.fatal = Some(crate::app::Fatal {
        reason: "Host connection closed".into(),
    });
    let rendered = render(&mut app, 60, 14);
    assert!(rendered.contains("Fatal error") && rendered.contains("Host connection closed"));
    assert!(rendered.to_lowercase().contains("press q"));
}

#[test]
fn a_narrow_terminal_keeps_every_row_within_the_width() {
    let mut app = app();
    conversation(&mut app);
    let rendered = render(&mut app, 30, 24);
    for line in rendered.lines() {
        assert!(
            crate::wrap::width(line) <= 30,
            "a row exceeds the terminal width: {line:?}"
        );
    }
}

#[test]
fn typing_keeps_the_draft_visible_and_marked_with_the_rail() {
    let mut app = app();
    for character in "hello".chars() {
        let key = crossterm::event::KeyEvent::new(
            crossterm::event::KeyCode::Char(character),
            crossterm::event::KeyModifiers::NONE,
        );
        assert_eq!(app.on_key(key), None);
    }
    let rendered = render(&mut app, 40, 10);
    assert!(rendered.contains(" ▎ hello"), "{rendered}");
    assert!(
        !rendered.contains("Message…"),
        "the placeholder is gone once there is a draft:\n{rendered}"
    );
}

#[test]
fn an_open_overlay_is_not_drawn_over_the_composer() {
    let mut app = app();
    app.composer.set_text("draft");
    app.overlay = Overlay::Help(crate::app::FilterList::new());
    let rendered = render(&mut app, 40, 10);
    assert!(rendered.contains("← Help"), "{rendered}");
    assert!(
        !rendered.contains(" ▎ draft"),
        "read-only full-screen views hide the inactive composer:\n{rendered}"
    );
    assert_eq!(
        app.composer.text(),
        "draft",
        "hiding the composer preserves the user's draft"
    );
}

#[test]
fn the_session_view_identifies_its_agent_and_native_storage_mode() {
    let mut app = app();
    app.overlay = Overlay::SessionInfo { scroll: 0 };
    let screen = render(&mut app, 100, 24);
    assert!(screen.contains("Coder"), "{screen}");
    assert!(screen.contains("storage     memory"), "{screen}");
    assert!(!screen.contains("allowed"), "{screen}");
}

#[test]
fn a_read_only_view_hides_the_composer_and_keys_typed_in_it_do_not_edit_the_draft() {
    let mut app = app();
    app.overlay = Overlay::Help(crate::app::FilterList::new());
    let rendered = render(&mut app, 60, 12);
    assert!(rendered.contains("← Help"), "{rendered}");
    assert!(!rendered.contains("view open"), "{rendered}");
    assert!(!rendered.contains("Message…"), "{rendered}");
    app.on_key(crossterm::event::KeyEvent::from(
        crossterm::event::KeyCode::Char('x'),
    ));
    assert!(app.composer.is_empty(), "the view owns the keys");

    app.overlay = Overlay::None;
    let rendered = render(&mut app, 60, 12);
    assert!(rendered.contains("Message…"), "{rendered}");
}

pub(super) fn queue(app: &mut App, messages: &[(&str, MessageMode)]) {
    let session = app.resident.current_mut().unwrap();
    let rows: Vec<Value> = messages.iter().enumerate().map(|(index,(text,mode))| json!({
        "input":{"message_id":native_id(index as u64+1),"text":text,"mode":mode},"source":{"kind":"user"},
        "queue":mode.requested_queue(),"order":index as u64+1
    })).collect();
    session.queue = Some(serde_json::from_value(json!({
        "host_id":session.state.host_id,"host_incarnation":session.state.host_incarnation,"agent_id":session.info.agent_id,"session_id":session.info.id,
        "controller_revision":0,"next_step":rows.iter().filter(|row| row["queue"] == "next-step").collect::<Vec<_>>(),
        "next_turn":rows.iter().filter(|row| row["queue"] == "next-turn").collect::<Vec<_>>()
    })).unwrap());
}

/// The activity line when it carries key hints, trimmed.
fn hint_row(rendered: &str) -> Option<&str> {
    rendered
        .lines()
        .find(|line| {
            [
                "steer ·",
                "queued ·",
                "⏸ Paused",
                "alt+x interrupt",
                "/inbox",
            ]
            .iter()
            .any(|hint| line.contains(hint))
        })
        .map(str::trim)
}

#[test]
fn the_dock_lists_queued_messages_in_the_order_the_agent_runs_them_with_the_keys() {
    let mut app = app();
    conversation(&mut app);
    running_bash(&mut app);
    queue(
        &mut app,
        &[
            ("focus on the parser first", Steer),
            ("and the changelog", Steer),
            ("then update the docs", FollowUp),
        ],
    );
    app.composer.set_text("one more thing");
    snapshot("dock-queue", render(&mut app, 70, 20));
}

#[test]
fn observation_failure_stays_visible_without_claiming_an_empty_history() {
    let mut app = app();
    conversation(&mut app);
    app.resident.current_mut().unwrap().observation_error =
        Some("History read interrupted; refresh required".into());
    assert!(render(&mut app, 70, 14).contains("History read interrupted; refresh required"));
}

#[test]
fn a_paused_queue_says_how_to_go_on() {
    let mut app = app();
    queue(&mut app, &[("after the stop", FollowUp)]);
    let state = &mut app.resident.current_mut().unwrap().state.data;
    state.scheduling = Scheduling::Paused;
    state.status = SessionStatus::Paused;
    let paused = render(&mut app, 70, 12);
    assert!(
        paused.contains("after the stop · click / alt+↑ edit"),
        "{paused}"
    );
    let activity = hint_row(&paused).unwrap();
    assert!(activity.starts_with("⏸ Paused  ") && activity.ends_with("/continue resumes"));
    app.composer.set_text("draft");
    let drafting = render(&mut app, 70, 12);
    let activity = hint_row(&drafting).unwrap();
    assert!(activity.starts_with("⏸ Paused  ") && activity.ends_with("enter sends"));
}

#[test]
fn delegated_result_notifications_stay_out_of_the_dock_queue_preview() {
    let mut app = app();
    let session = app.resident.current_mut().unwrap();
    let child_agent = native_id(10);
    let child_a = native_id(11);
    let child_b = native_id(12);
    let result_xml = format!(
        "<delegation-result outcome=\"completed\" session=\"{child_a}\">\nok\n</delegation-result>"
    );
    let user_rows = vec![json!({
        "input": {"message_id": native_id(1), "text": "also check Wuhan", "mode": Steer},
        "source": {"kind": "user"},
        "queue": "next-step",
        "order": 1
    })];
    let agent_rows = vec![
        json!({
            "input": {"message_id": native_id(2), "text": result_xml, "mode": Steer},
            "source": {"kind": "agent", "source": {"agent_id": child_agent, "session_id": child_a}, "message_kind": "result"},
            "delegations": [{
                "parent": session.address(),
                "child": {"agent_id": child_agent, "session_id": child_a},
                "origin": {"turn_id": native_id(4), "tool_call_id": "dispatch"},
                "task_message_id": native_id(5), "name": "worker", "outcome": "failed"
            }],
            "queue": "next-step",
            "order": 1
        }),
        json!({
            "input": {"message_id": native_id(3), "text": result_xml, "mode": Steer},
            "source": {"kind": "agent", "source": {"agent_id": child_agent, "session_id": child_b}, "message_kind": "result"},
            "queue": "next-step",
            "order": 2
        }),
    ];
    session.queue = Some(
        serde_json::from_value(json!({
            "host_id": session.state.host_id,
            "host_incarnation": session.state.host_incarnation,
            "agent_id": session.info.agent_id,
            "session_id": session.info.id,
            "controller_revision": 0,
            "next_step": user_rows,
            "next_turn": [],
            "agent_next_step": agent_rows,
            "agent_next_turn": []
        }))
        .unwrap(),
    );
    session.state.data.scheduling = Scheduling::Paused;
    session.state.data.status = SessionStatus::Paused;
    let items = crate::app::inbox::collect_items(&app, None);
    assert!(items[1].is_result_notification());
    assert_eq!(items[1].preview(), "[result] worker · failed");
    let rendered = render(&mut app, 100, 14);
    assert!(rendered.contains("also check Wuhan"), "{rendered}");
    assert!(!rendered.contains("<delegation-result"), "{rendered}");
    assert!(!rendered.contains(&child_a), "{rendered}");
    let hints = hint_row(&rendered).unwrap();
    assert!(
        hints.starts_with("⏸ Paused  ") && hints.contains("/continue resumes"),
        "{hints}"
    );
    assert!(hints.contains("2⇥ · /inbox"), "{hints}");

    sessions_detail(&mut app);
    for focus in [
        crate::app::TaskFocus::List,
        crate::app::TaskFocus::Detail,
        crate::app::TaskFocus::Composer,
    ] {
        app.sessions_sidebar_mut().unwrap().focus = focus;
        let screen = render(&mut app, 120, 26);
        let hit = app.hits.inbox_badge_hit;
        assert!(!hit.is_empty(), "{screen}");
        let row = screen.lines().nth(usize::from(hit.y)).unwrap();
        assert!(
            row.contains("⏸ Paused") && row.ends_with("/continue resumes  2⇥ · /inbox"),
            "{screen}"
        );
        // At 32 columns the optional action gives way, never the paused state.
        let narrow = render(&mut app, 32, 24);
        let row = hint_row(&narrow).unwrap();
        assert!(
            row.starts_with("⏸ Paused") && row.ends_with("2⇥ · /inbox"),
            "{narrow}"
        );
    }
}

#[test]
fn open_working_group_only_spins_actually_streaming_thinking_blocks() {
    let mut app = app();
    let turn: TurnId = native_id(1).parse().unwrap();
    {
        let session = app.resident.current_mut().unwrap();
        let mut tool = ToolCall::new(
            ToolCallRef {
                turn_id: turn.clone(),
                tool_call_id: "call-1".parse().unwrap(),
            },
            "read",
        );
        tool.set_state(ToolState::Succeeded);
        session.transcript.push(Block::User {
            text: "check weather".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        });
        session.transcript.push(Block::Assistant {
            key: RequestKey::response(turn.clone(), 0),
            reasoning: "Fetching weather".into(),
            text: String::new(),
            streaming: false,
            partial: false,
            expanded: None,
        });
        session.transcript.push(Block::Tool(Box::new(tool)));
        session.transcript.push(Block::Assistant {
            key: RequestKey::response(turn.clone(), 1),
            reasoning: "Checking forecasts\nVerifying sources".into(),
            text: String::new(),
            streaming: true,
            partial: false,
            expanded: None,
        });
        session.transcript.regroup(&turn);
    }

    // Closed Working: latest step is streaming thinking, so it spins.
    let closed = render(&mut app, 80, 18);
    let latest_line = closed
        .lines()
        .find(|line| line.contains("Verifying sources"))
        .expect("latest thinking row");
    assert!(
        !latest_line.contains("∴ Verifying sources"),
        "live thinking should spin while closed: {latest_line:?}"
    );

    // Open Working: Head block is finished (`streaming: false`), so it stays `∴`;
    // only the bottom streaming block spins.
    app.resident
        .current_mut()
        .unwrap()
        .transcript
        .toggle_group(1);
    let open = render(&mut app, 80, 22);
    let head_line = open
        .lines()
        .find(|line| line.contains("Fetching weather"))
        .expect("head thinking row");
    assert!(
        head_line.contains("∴ Fetching weather"),
        "finished head thinking must not spin when open: {head_line:?}"
    );
    let bottom_line = open
        .lines()
        .find(|line| line.contains("Verifying sources"))
        .expect("bottom thinking row");
    assert!(
        !bottom_line.contains("∴ Verifying sources"),
        "active bottom thinking should spin when open: {bottom_line:?}"
    );

    // Once the bottom thinking finishes (`streaming: false`), closed Working settles back to `∴`.
    {
        let session = app.resident.current_mut().unwrap();
        session.transcript.toggle_group(1);
        if let Some(Block::Assistant { streaming, .. }) = session.transcript.block_mut(3) {
            *streaming = false;
        }
        session.transcript.regroup(&turn);
    }
    let settled = render(&mut app, 80, 18);
    let settled_line = settled
        .lines()
        .find(|line| line.contains("Checking forecasts"))
        .expect("settled first thinking row");
    assert!(
        settled_line.contains("∴ Checking forecasts"),
        "settled thinking must not spin while closed: {settled_line:?}"
    );
}

#[test]
fn the_dock_hint_follows_what_the_keys_can_do() {
    let mut app = app();
    assert_eq!(hint_row(&render(&mut app, 70, 12)), None, "idle");

    running_bash(&mut app);
    let hints = |app: &mut App| hint_row(&render(app, 90, 12)).map(str::to_owned);
    let running = hints(&mut app).unwrap();
    assert!(
        running.starts_with("⠋ Working 0m · running bash"),
        "{running}"
    );
    assert!(running.ends_with("  alt+x interrupt"), "{running}");

    // Plain Esc never interrupts or arms cancellation in the main conversation.
    app.escape();
    let after_esc = hints(&mut app).unwrap();
    assert!(after_esc.ends_with("  alt+x interrupt"), "{after_esc}");

    app.composer.set_text("draft");
    let drafting = hints(&mut app).unwrap();
    assert!(
        drafting.ends_with("  enter steer · alt+enter follow-up"),
        "{drafting}"
    );

    queue(&mut app, &[("later", FollowUp)]);
    let rendered = render(&mut app, 90, 12);
    assert!(
        rendered.contains("↳ later · click / alt+↑ edit"),
        "{rendered}"
    );
    let queued = hint_row(&rendered).unwrap().to_owned();
    assert!(
        queued.ends_with("  enter steer · alt+enter follow-up"),
        "{queued}"
    );

    // An Agent inbox item appears on the activity status bar right side, never in the user bar.
    {
        let session = app.resident.current_mut().unwrap();
        let child_agent = native_id(10);
        let child_session = native_id(11);
        let agent_rows = vec![json!({
            "input": {"message_id": native_id(9), "text": "status update", "mode": Steer},
            "source": {"kind": "agent", "source": {"agent_id": child_agent, "session_id": child_session}, "member": "worker-a"},
            "queue": "next-step",
            "order": 1
        })];
        let q = session.queue.as_mut().unwrap();
        q.agent_next_step = serde_json::from_value(Value::Array(agent_rows)).unwrap();
    }
    app.composer.clear();
    let waiting = hints(&mut app).unwrap();
    assert!(
        waiting.ends_with("  alt+x interrupt  1⇥ · /inbox"),
        "{waiting}"
    );

    // A narrow dock drops the mode hint before the inbox badge and keeps the status.
    app.composer.set_text("draft");
    let narrow = hint_row(&render(&mut app, 60, 12)).unwrap().to_owned();
    assert!(
        narrow.starts_with("⠋ Working 0m · running bash"),
        "{narrow}"
    );
    assert!(narrow.ends_with("  1⇥ · /inbox"), "{narrow}");
    assert!(!narrow.contains("enter steer"), "{narrow}");
}

#[test]
fn a_queue_shows_its_count_and_text_within_the_dock_width() {
    let mut app = app();
    queue(
        &mut app,
        &[("a very long follow-up message that cannot fit", FollowUp)],
    );
    let rendered = render(&mut app, 30, 12);
    assert!(rendered.contains("↳ a very long"), "{rendered}");
    assert!(rendered.contains("· click"), "{rendered}");
    assert!(rendered.lines().all(|row| crate::wrap::width(row) <= 30));
}

#[test]
fn a_running_turn_shows_its_whole_minutes_in_the_activity_line_only() {
    let mut app = app();
    running_bash(&mut app);
    let rendered = render(&mut app, 110, 14);
    let working = rendered
        .lines()
        .find(|line| line.contains("Working"))
        .unwrap();
    assert!(working.contains("Working 0m · running bash"), "{working}");
    assert!(!rendered.lines().last().unwrap().contains("0m"));
}

/// A left press and release on one cell: a click, not a drag.
fn click(app: &mut App, column: u16, row: u16) {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        app.on_mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        });
    }
}

fn row_of(screen: &str, prefix: &str) -> u16 {
    screen
        .lines()
        .position(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("no row starts with {prefix:?}:\n{screen}")) as u16
}

#[test]
fn clicking_a_hidden_lines_row_collapses_the_expanded_card_without_opening_an_overlay() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    let folded = render(app, 70, 30);
    let header = row_of(&folded, " ✓ bash");
    click(app, 10, header);
    let expanded = render(app, 70, 30);
    assert!(expanded.contains("… 14 earlier lines"), "{expanded}");
    assert!(!app.view.tools_expanded, "only that card changed");

    click(app, 10, row_of(&expanded, "   ▎ … 14 earlier lines"));
    assert!(matches!(app.overlay, Overlay::None), "{:?}", app.overlay);
    let refolded = render(app, 70, 30);
    assert!(!refolded.contains("… 14 earlier lines"), "{refolded}");
}

#[test]
fn clicking_the_body_or_the_footer_of_an_expanded_card_collapses_it() {
    for prefix in ["   ▎ test result: ok", "   ▎ Took 4.2s"] {
        let mut fixture = app();
        let _runtime = fixture._runtime.enter();
        let app = &mut fixture.app;
        conversation(app);
        let folded = render(app, 70, 34);
        click(app, 10, row_of(&folded, " ✓ bash"));
        let open = render(app, 70, 34);
        assert!(open.contains("   ▎ $ cargo test --lib"), "{open}");
        click(app, 10, row_of(&open, prefix));
        let collapsed = render(app, 70, 34);
        assert!(
            !collapsed.contains("   ▎ $ cargo test --lib"),
            "a click on {prefix:?} left the card open:\n{collapsed}"
        );
        assert!(matches!(app.overlay, Overlay::None), "{:?}", app.overlay);
    }
}

#[test]
fn a_drag_across_an_expanded_card_body_selects_and_leaves_it_open() {
    use crossterm::event::MouseEventKind::{Down, Drag, Up};
    let mut fixture = app();
    // The copy is queued on the runtime and never runs.
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    let folded = render(app, 70, 30);
    click(app, 10, row_of(&folded, " ✓ bash"));
    let open = render(app, 70, 30);
    let body = row_of(&open, "   ▎ running 131 tests");
    left(app, Down, 5, body);
    left(app, Drag, 12, body + 1);
    left(app, Up, 12, body + 1);
    assert!(app.view.selection.is_some());
    assert!(matches!(app.overlay, Overlay::None), "{:?}", app.overlay);
    let after = render(app, 70, 30);
    assert!(after.contains("   ▎ $ cargo test --lib"), "{after}");
}

#[test]
fn a_card_opens_downward_from_its_header_by_click_or_ctrl_o() {
    for by_click in [true, false] {
        let mut fixture = app();
        let app = &mut fixture.app;
        conversation(app);
        let session = app.resident.current_mut().unwrap();
        let mut call = tool();
        call.state = ToolState::Running;
        call.duration = None;
        call.exit_code = None;
        call.output = (1..=12).map(|index| format!("item {index}")).collect();
        call.output_dropped = 0;
        session.transcript.push(Block::Tool(Box::new(call)));
        let folded = render(app, 70, 20);
        let header = |screen: &str| {
            let rows: Vec<&str> = screen.lines().collect();
            rows.iter().rposition(|row| {
                [" ⠐ ", " ⠰ ", " ⠴ ", " ⠶ ", " ⠦ ", " ⠆ ", " ⠂ ", " ⠒ "]
                    .iter()
                    .any(|prefix| row.starts_with(&format!("{prefix}bash")))
            })
        };
        let before = header(&folded).expect("running card");
        if by_click {
            click(app, 10, before as u16);
        } else {
            app.on_key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char('o'),
                crossterm::event::KeyModifiers::CONTROL,
            ));
        }
        let expanded = render(app, 70, 20);
        assert!(expanded.contains("▎ $ cargo test --lib"), "{expanded}");
        if by_click {
            // A click expands below the header without moving preceding rows.
            assert_eq!(
                expanded.lines().take(3).collect::<Vec<_>>(),
                folded.lines().take(3).collect::<Vec<_>>()
            );
            assert!(
                expanded
                    .lines()
                    .nth(before + 2)
                    .unwrap()
                    .contains("$ cargo test --lib")
            );
        }
    }
}

#[test]
fn collapsing_a_card_at_the_end_closes_in_place_until_the_view_scrolls() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    // Leave room for the first expanded row above the jump label.
    conversation_with_follow_up(app);
    let folded = render(app, 70, 16);
    let header = row_of(&folded, " ✓ bash");
    click(app, 10, header);
    let open = render(app, 70, 16);
    assert_eq!(row_of(&open, " ✓ bash"), header, "{open}");
    assert!(
        open.lines()
            .nth(header as usize + 1)
            .is_some_and(|line| line.starts_with("   ▎")),
        "{open}"
    );
    // The card folds back toward its kept header; nothing above it moves, even
    // though the shorter transcript leaves rows free below.
    click(app, 10, header);
    let collapsed = render(app, 70, 16);
    assert_eq!(
        open.lines().take(header as usize).collect::<Vec<_>>(),
        collapsed.lines().take(header as usize).collect::<Vec<_>>(),
        "{collapsed}"
    );
    assert_eq!(row_of(&collapsed, " ✓ bash"), header, "{collapsed}");
    assert!(
        !collapsed
            .lines()
            .nth(header as usize + 1)
            .is_some_and(|line| line.starts_with("   ▎")),
        "{collapsed}"
    );
    // Scrolling to the end follows again with no blank rows.
    app.scroll_to(usize::MAX);
    let followed = render(app, 70, 16);
    let end = |screen: &str| row_of(screen, "   completed in 12s");
    assert_eq!(end(&followed), end(&folded), "{followed}");
    assert_eq!(app.view.scroll, Scroll::Follow);
}

pub(super) fn failed_turn(app: &mut App, reason: &str) {
    let transcript = &mut app.resident.current_mut().unwrap().transcript;
    transcript.push(Block::User {
        text: "Summarise the changes".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    });
    transcript.push(Block::TurnEnd {
        turn_id: turn_id(1),
        outcome: TurnOutcome::Failed,
        reason: Some(reason.into()),
        fault_code: None,
        finished_at: stamp("2026-10-20T21:38:47Z"),
        duration: Some(std::time::Duration::from_secs(47)),
        requests: 1,
        tool_rounds: 2,
        changes: None,
    });
}
fn rate_limited() -> &'static str {
    "Rate limit reached for gpt-6-luna in organization org-7Zq on tokens per min (TPM): Limit 30000, Used 29250, Requested 4012.\nPlease try again in 8.524s. Visit https://platform.example/account/rate-limits to learn more."
}

#[test]
fn a_failed_turn_names_the_provider_status_the_hint_and_clips_a_long_message() {
    let mut app = app();
    failed_turn(&mut app, rate_limited());
    snapshot("failed-provider", render(&mut app, 80, 16));
}

#[test]
fn ctrl_o_opens_the_whole_provider_message_and_closes_it_again() {
    let mut app = app();
    failed_turn(&mut app, rate_limited());
    app.view.tools_expanded = true;
    let open = render(&mut app, 80, 16);
    snapshot("failed-provider-expanded", open);
    app.view.tools_expanded = false;
    let shut = render(&mut app, 80, 16);
    assert!(shut.contains("full message"), "{shut}");
    assert!(!shut.contains("to learn more"), "{shut}");
}

#[test]
fn a_short_host_failure_keeps_its_actual_message() {
    let mut app = app();
    failed_turn(&mut app, "Model request timed out");
    failed_turn(&mut app, "Output limit reached");
    snapshot("failed-plain", render(&mut app, 80, 18));
}

#[test]
fn clicking_a_failed_turn_opens_its_complete_safe_message() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    let reason = format!("{}\nFinal detail 中文\u{1b}[2J", rate_limited());
    failed_turn(app, &reason);
    let folded = render(app, 80, 20);
    click(app, 5, row_of(&folded, "   failed"));
    assert!(matches!(&app.overlay, Overlay::Error { text, .. } if text.contains(&reason)));
    let details = render(app, 100, 25);
    assert!(details.contains("Error details"), "{details}");
    assert!(details.contains("Final detail 中 文"), "{details}");
    assert!(!details.contains('\u{1b}'));
}

#[test]
fn a_drag_over_a_failed_turn_takes_the_message_without_rails_hints_or_ellipsis() {
    let mut app = app();
    failed_turn(&mut app, rate_limited());
    let screen = render(&mut app, 80, 16);
    let first = row_of(&screen, "   failed");
    let area = app.view.layout.viewport.area();
    let top = app.view.layout.viewport.top;
    let total = app.view.layout.total_rows();
    let drag = crate::app::selection::Drag {
        from: crate::app::selection::point_from_screen(area, top, total, (area.x, first)).unwrap(),
        to: crate::app::selection::point_from_screen(area, top, total, (79, first + 6)).unwrap(),
    };
    let text = app.selected_text(drag).expect("text");
    assert_eq!(
        text,
        "Rate limit reached for gpt-6-luna in organization org-7Zq on tokens per\n\
         min (TPM): Limit 30000, Used 29250, Requested 4012.\n\
         Please try again in 8.524s. Visit"
    );
}

#[test]
fn clicking_a_turn_end_line_opens_the_git_diff() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    let screen = render(app, 70, 20);
    click(app, 5, row_of(&screen, "   completed"));
    assert!(
        matches!(&app.overlay, Overlay::Diff(_)),
        "{:?}",
        app.overlay
    );
}

#[test]
fn a_drag_over_a_card_header_selects_instead_of_toggling() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut fixture = app();
    // The copy is queued on the runtime and never runs.
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    let screen = render(app, 70, 20);
    let header = row_of(&screen, " ✓ bash");
    for (kind, column) in [
        (MouseEventKind::Down(MouseButton::Left), 2),
        (MouseEventKind::Drag(MouseButton::Left), 8),
        (MouseEventKind::Up(MouseButton::Left), 8),
    ] {
        app.on_mouse(MouseEvent {
            kind,
            column,
            row: header,
            modifiers: KeyModifiers::NONE,
        });
    }
    let after = render(app, 70, 20);
    assert!(
        !after.contains(" ▎ $ cargo test --lib"),
        "still folded:\n{after}"
    );
}

#[test]
fn a_drag_across_a_card_takes_its_text_without_rails_or_hints() {
    let mut fixture = app();
    let app = &mut fixture.app;
    conversation(app);
    let screen = render(app, 70, 20);
    let header = row_of(&screen, " ✓ bash");
    let area = app.view.layout.viewport.area();
    let top = app.view.layout.viewport.top;
    let total = app.view.layout.total_rows();
    let drag = crate::app::selection::Drag {
        from: crate::app::selection::point_from_screen(area, top, total, (1, header)).unwrap(),
        to: crate::app::selection::point_from_screen(area, top, total, (69, header)).unwrap(),
    };
    assert_eq!(
        app.selected_text(drag).as_deref(),
        Some("bash   cargo test --lib")
    );
}

#[test]
fn the_gutter_column_stays_blank_and_ignores_clicks() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    let welcome = render(app, 70, 20);
    assert!(
        welcome.contains(concat!("██▄  ▄██  MiniCore  v", env!("CARGO_PKG_VERSION"))),
        "{welcome}"
    );
    assert!(
        welcome.contains("██    ██  ctrl+r sessions   f1 help"),
        "{welcome}"
    );
    assert!(
        welcome.contains("Message… · / commands · @ files"),
        "{welcome}"
    );
    assert!(welcome.contains("/work/minicore-tui"), "{welcome}");
    conversation(app);
    let screen = render(app, 70, 20);
    assert_eq!(app.view.layout.state.header_rows, 5);
    let area = app.view.layout.viewport.area();
    assert_eq!(area.x, 1);
    for line in screen.lines().take(area.height as usize) {
        assert!(!line.starts_with(|c: char| c != ' '), "{line:?}\n{screen}");
    }
    let header = row_of(&screen, " ✓ bash");
    click(app, 0, header);
    assert!(
        !render(app, 70, 20).contains(" ▎ $ cargo test --lib"),
        "still folded"
    );
}

/// A transcript whose block 0 is the card, so the welcome header sits in front of it.
fn card_first(app: &mut App) {
    let session = app.resident.current_mut().expect("session");
    session.transcript.push(Block::Tool(Box::new(tool())));
}

#[test]
fn a_click_on_a_card_in_block_0_maps_below_the_welcome_header() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    card_first(app);
    let folded = render(app, 70, 30);
    click(app, 10, row_of(&folded, " ✓ bash"));
    let expanded = render(app, 70, 30);
    assert!(expanded.contains("   ▎ $ cargo test --lib"), "{expanded}");

    click(app, 10, row_of(&expanded, "   ▎ … 14 earlier lines"));
    assert!(matches!(app.overlay, Overlay::None), "{:?}", app.overlay);
    let refolded = render(app, 70, 30);
    assert!(!refolded.contains("… 14 earlier lines"), "{refolded}");
}

#[test]
fn a_click_on_a_welcome_header_row_does_nothing() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    card_first(app);
    let welcome = render(app, 70, 30);
    let rows = app.view.layout.state.header_rows as u16;
    assert_eq!(rows, 5);
    for row in 0..rows {
        click(app, 10, row);
    }
    assert_eq!(render(app, 70, 30), welcome);
    assert!(matches!(app.overlay, Overlay::None), "{:?}", app.overlay);
}

fn sessions_detail(app: &mut App) {
    let current = app.resident.current().unwrap().address();
    let mut sidebar = crate::app::overlay::SessionsSidebar::new(app.session_rows(), Some(current));
    sidebar.focus = crate::app::TaskFocus::Detail;
    sidebar.detail_open = true;
    app.sidebar = Some(crate::app::Sidebar::Sessions(sidebar));
}

#[test]
fn banner_scrolls_with_the_first_turn_and_stays_out_of_same_width_detail() {
    let mut fixture = app();
    let app = &mut fixture.app;
    let initial = render(app, 70, 30);
    conversation(app);
    let full = render(app, 70, 30);
    assert_eq!(
        initial.lines().take(5).collect::<Vec<_>>(),
        full.lines().take(5).collect::<Vec<_>>()
    );
    assert_eq!(full.matches("MiniCore  v").count(), 1);
    sessions_detail(app);
    let pane = render(app, 70, 30);
    assert!(
        pane.contains("Why does the parser") && !pane.contains("MiniCore  v"),
        "{pane}"
    );
    app.sidebar = None;
    assert_eq!(render(app, 70, 30), full);
    let tail = render(app, 70, 16);
    assert!(
        !tail.contains("MiniCore  v") && tail.contains("completed in"),
        "{tail}"
    );
    app.scroll_to(0);
    let start = render(app, 70, 16);
    assert!(
        start.contains("MiniCore  v") && start.contains("Why does the parser"),
        "{start}"
    );
}

#[test]
fn message_jumps_and_sidebar_keep_the_first_prompt_at_the_top() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut fixture = app();
    let app = &mut fixture.app;
    conversation_with_follow_up(app);
    conversation(app);
    render(app, 70, 18);
    app.jump_to_top();
    let jump = |app: &mut App, code| {
        app.on_key(KeyEvent::new(code, KeyModifiers::CONTROL));
        render(app, 70, 18)
    };
    let first = jump(app, KeyCode::Down);
    assert_eq!(row_of(&first, " ▎ Why does the parser"), 1, "{first}");
    let second = jump(app, KeyCode::Down);
    assert_eq!(row_of(&second, " ▎ How does the cache"), 2, "{second}");
    assert_eq!(jump(app, KeyCode::Up), first);

    sessions_detail(app);
    let detail = render(app, 70, 18);
    assert!(detail.contains("Why does the parser"), "{detail}");
    app.sidebar = None;
    assert_eq!(render(app, 70, 18), first);
}

fn left(
    app: &mut App,
    kind: fn(crossterm::event::MouseButton) -> crossterm::event::MouseEventKind,
    column: u16,
    row: u16,
) {
    app.on_mouse(crossterm::event::MouseEvent {
        kind: kind(crossterm::event::MouseButton::Left),
        column,
        row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    });
}

#[test]
fn a_double_click_selects_a_word_and_a_triple_click_the_row() {
    use crossterm::event::MouseEventKind::{Down, Up};
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    let screen = render(app, 70, 20);
    let row = screen
        .lines()
        .position(|line| line.contains("re-renders only the tail"))
        .expect("answer row") as u16;
    let column = screen
        .lines()
        .nth(row as usize)
        .unwrap()
        .find("re-renders")
        .unwrap() as u16
        + 3;
    let selected = |app: &App| app.view.selection.and_then(|drag| app.selected_text(drag));
    for _ in 0..2 {
        left(app, Down, column, row);
        left(app, Up, column, row);
    }
    assert_eq!(selected(app).as_deref(), Some("re-renders"));
    left(app, Down, column, row);
    left(app, Up, column, row);
    assert_eq!(
        selected(app).as_deref(),
        Some("prefix and re-renders only the tail, so a delta costs one small"),
        "the row without its indent"
    );
    left(app, Down, column, row);
    assert_eq!(app.view.selection, None, "a fourth press starts over");
}

#[test]
fn a_detached_view_shows_the_jump_label_and_clicking_it_follows() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    conversation(app);
    let screen = render(app, 70, 20);
    assert!(!screen.contains("Jump to latest"), "following:\n{screen}");
    app.scroll_by(-3);
    let screen = render(app, 70, 20);
    let area = app.view.layout.viewport.area();
    let last = screen.lines().nth(area.bottom() as usize - 1).unwrap();
    assert!(last.contains("↓ Jump to latest message · End"), "{screen}");
    let column = last.find("Jump").unwrap() as u16;
    click(app, column, area.bottom() - 1);
    assert_eq!(app.view.scroll, Scroll::Follow);
}

#[test]
fn the_entire_jump_row_shields_actions_and_selection() {
    use crossterm::event::MouseEventKind::{Down, Drag, Up};
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    conversation(app);
    failed_turn(app, "visible detail\nhidden failure");
    render(app, 70, 20);
    let area = app.view.layout.viewport.area();
    let bar = area.bottom() - 1;
    // Keep the same top so the failure's last line goes under the new bar.
    let top = app.view.layout.viewport.top;
    app.pin_view();
    failed_turn(app, "later failure");
    let screen = render(app, 70, 20);
    assert!(screen.contains("Jump to latest"), "{screen}");
    let covered = app.view.layout.row_text(bar).unwrap();
    assert!(covered.contains("hidden failure"), "{covered}");
    for x in [area.x, area.right() - 1] {
        click(app, x, bar);
        assert!(app.overlay.is_none());
        assert!(matches!(app.view.scroll, Scroll::Anchor { .. }));
    }
    for x in [area.x + 4, area.x + area.width / 2, area.right() - 1] {
        left(app, Down, x, bar);
        left(app, Drag, x, bar - 2);
        left(app, Up, x, bar - 2);
        assert_eq!(app.view.selection, None);
    }
    left(app, Down, area.x, bar - 2);
    left(app, Drag, area.x + 10, bar);
    assert!(app.view.drag_scroll.is_some());
    left(app, Up, area.x + 10, bar);
    let drag = app.view.selection.unwrap();
    assert_eq!(drag.to.row, top + usize::from(area.height) - 2);
    assert_eq!(app.selected_text(drag).unwrap().trim(), "visible detail");

    // An upward drag can start on real text before Jump appears over it.
    click(app, area.x + area.width / 2, bar);
    assert_eq!(app.view.scroll, Scroll::Follow);
    render(app, 70, 20);
    left(app, Down, area.x + 8, bar);
    left(app, Drag, area.x, bar - 1);
    app.scroll_to(top);
    render(app, 70, 20);
    left(app, Up, area.x, bar - 2);
    let drag = app.view.selection.unwrap();
    assert_eq!(drag.to.row, top + usize::from(area.height) - 3);
}

#[test]
fn manually_opened_working_stays_put_until_end_resumes_following() {
    use crossterm::event::{KeyCode, KeyEvent};
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    let turn = turn_id(1);
    let t = &mut app.resident.current_mut().unwrap().transcript;
    t.push(Block::User {
        text: "Show progress".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    });
    let index = t.push(Block::Assistant {
        key: RequestKey::response(turn.clone(), 0),
        reasoning: String::new(),
        text: "First step".into(),
        streaming: true,
        partial: false,
        expanded: None,
    });
    t.regroup(&turn);
    let closed = render(app, 80, 24);
    assert_eq!(app.view.scroll, Scroll::Follow);
    let row = closed
        .lines()
        .position(|s| s.contains("▸ Working"))
        .unwrap() as u16;
    click(app, 6, row);
    let open = render(app, 80, 24);
    assert!(open.lines().nth(row.into()).unwrap().contains("▾ Working"));
    let append = |app: &mut App, suffix: &str| {
        let t = &mut app.resident.current_mut().unwrap().transcript;
        let Some(Block::Assistant { text, .. }) = t.block_mut(index) else {
            panic!("missing streaming assistant");
        };
        text.push_str(suffix);
        t.regroup(&turn);
        render(app, 80, 24)
    };
    let grown = append(app, &"\n\nMore output".repeat(30));
    assert!(grown.lines().nth(row.into()).unwrap().contains("▾ Working"));
    assert!(grown.contains("First step"), "{grown}");
    assert!(grown.contains("Jump to latest"), "{grown}");
    app.on_key(KeyEvent::from(KeyCode::End));
    assert_eq!(app.view.scroll, Scroll::Follow);
    let tail = append(app, "\n\nLatest output");
    assert!(tail.contains("Latest output"), "{tail}");
    assert!(!tail.contains("Jump to latest"));
}

#[test]
fn wheel_up_reveals_earlier_steps_after_a_working_card_folds_to_one_page() {
    use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};

    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    app.view.groups_expanded = true;
    app.view.tools_expanded = true;
    let session = app.resident.current_mut().unwrap();
    set_running(session, live(1));
    let mut call = ToolCall::new(
        ToolCallRef {
            turn_id: turn_id(1),
            tool_call_id: "call_2".parse().unwrap(),
        },
        "bash",
    );
    call.state = ToolState::Running;
    call.output = (0..30).map(|i| format!("progress {i}")).collect();
    session.transcript.push(Block::Tool(Box::new(tool())));
    session.transcript.push(Block::Tool(Box::new(call)));
    session.transcript.regroup(&turn_id(1));

    let open = render(app, 98, 32);
    let row = row_of(&open, "     ▎ progress 28");
    click(app, 10, row);
    let pinned = render(app, 98, 32);
    assert!(app.view.layout.total_rows() <= app.viewport_rows());
    assert!(!pinned.contains("cargo test"), "{pinned}");
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 10,
        row,
        modifiers: KeyModifiers::NONE,
    });
    let restored = render(app, 98, 32);
    assert!(restored.contains("cargo test"), "{restored}");
    assert_eq!(app.view.layout.viewport.top, 0);
}

#[test]
fn the_scrollbar_shows_after_a_scroll_and_its_track_jumps() {
    use crossterm::event::MouseEventKind::{Down, Drag, Up};
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    for _ in 0..3 {
        conversation(app);
    }
    let screen = render(app, 70, 20);
    assert!(!screen.contains('┃'), "hidden until a scroll:\n{screen}");
    app.scroll_by(-1);
    let screen = render(app, 70, 20);
    let area = app.view.layout.viewport.area();
    let bar: String = screen
        .lines()
        .take(area.height as usize)
        .map(|line| line.chars().nth(69).unwrap_or(' '))
        .collect();
    assert!(
        bar.ends_with('┃') && bar.starts_with('│'),
        "thumb at the bottom: {bar:?}"
    );
    left(app, Down, 69, area.y);
    let view = app.view.layout.viewport;
    let (_, len) =
        crate::app::scrollbar::thumb(view.height, app.view.layout.total_rows(), view.top).unwrap();
    assert_eq!(
        app.view.scrollbar_grab,
        Some(len / 2),
        "a track press grabs the thumb's centre"
    );
    render(app, 70, 20);
    assert_eq!(app.view.layout.viewport.top, 0, "and jumps it to the top");
    left(app, Drag, 69, area.bottom() - 1);
    left(app, Up, 69, area.bottom() - 1);
    assert_eq!(app.view.scroll, Scroll::Follow, "dragged to the end");
    assert_eq!(app.view.selection, None, "the bar never selects");
}

fn running_bash(app: &mut App) {
    let session = app.resident.current_mut().unwrap();
    let mut live = live(2);
    live.running_tool = Some("bash".into());
    set_running(session, live);
    app.feedback.started = std::time::Instant::now();
}

#[test]
fn worked_group_row_omits_failed_count() {
    let summary = crate::transcript::GroupSummary {
        duration: Some(Duration::from_secs(75)),
        tools: 4,
        ..Default::default()
    };
    let line = crate::ui::blocks::group_row(&summary, false, Styles::of(Palette::dark()), 80);
    let text = line.to_string();
    assert!(text.contains("Worked 1m15s · 4 tools"), "{text:?}");
    assert!(!text.contains("failed"), "{text:?}");
}

#[test]
fn editor_working_line_omits_tool_rounds_and_keeps_flash_visible() {
    let mut fixture = app();
    let app = &mut fixture.app;
    running_bash(app);
    app.resident
        .current_mut()
        .unwrap()
        .live
        .as_mut()
        .unwrap()
        .state
        .tool_rounds = 7;
    app.feedback.flash = Some(("Copied!".into(), tokio::time::Instant::now()));
    let screen = render(app, 90, 18);
    assert!(screen.contains("Working"), "{screen}");
    assert!(!screen.contains("tool round"), "{screen}");
    assert!(screen.contains("✓ Copied!"), "{screen}");
}

#[test]
fn working_and_editor_stay_aligned_across_sidebar_and_feedback_changes() {
    let mut fixture = app();
    let app = &mut fixture.app;
    running_bash(app);
    let session = app.resident.current_mut().unwrap();
    session.live.as_mut().unwrap().bound_at = stamp("2026-10-20T21:38:05Z");
    let current = app.resident.current().unwrap().address();
    let check = |app: &mut App| {
        let screen = render(app, 120, 28);
        let editor = app.hits.composer_area;
        let lines: Vec<_> = screen.lines().collect();
        let y = usize::from(editor.y);
        assert!(
            lines[y - 2].contains("Working · 21:38:05 · 0m · running bash"),
            "{screen}"
        );
        for row in [y - 3, y - 1] {
            assert!(
                lines[row]
                    .chars()
                    .skip(usize::from(editor.x))
                    .all(char::is_whitespace),
                "{screen}"
            );
        }
        if app.is_sidebar_visible() {
            assert!(lines[0].contains("→/tab read"), "{screen}");
            assert_eq!(screen.matches("→/tab read").count(), 1);
        }
        (editor.y, lines.last().unwrap().to_string())
    };
    let (y, _) = check(app);
    app.sidebar = Some(crate::app::Sidebar::Sessions(
        crate::app::overlay::SessionsSidebar::new(app.session_rows(), Some(current)),
    ));
    assert_eq!(check(app).0, y);
    app.notice(crate::app::NoticeLevel::Error, "Copy failed");
    let (after_error, footer) = check(app);
    assert_eq!(after_error, y);
    assert!(footer.ends_with("✗ Copy failed · /error"));
    app.feedback.set_flash("Copied");
    let (after_copy, footer) = check(app);
    assert_eq!(after_copy, y);
    assert!(footer.ends_with("✓ Copied"));
    assert_eq!(app.feedback.last_error.as_deref(), Some("Copy failed"));
}

#[test]
fn sidebar_focus_preserves_running_status_and_only_offers_draft_actions_when_editing() {
    use crate::app::TaskFocus;
    let mut fixture = app();
    let _guard = fixture._runtime.enter();
    let app = &mut fixture.app;
    conversation(app);
    running_bash(app);
    sessions_detail(app);
    for width in [64, 120] {
        for focus in [TaskFocus::List, TaskFocus::Detail, TaskFocus::Composer] {
            let sidebar = app.sessions_sidebar_mut().unwrap();
            sidebar.focus = focus;
            sidebar.detail_open = focus != TaskFocus::List;
            let screen = render(app, width, 28);
            let title = screen.lines().next().unwrap();
            assert!(
                title.contains("1 active") && title.contains("esc "),
                "{screen}"
            );
            let row = screen
                .lines()
                .nth(usize::from(app.hits.composer_area.y - 2))
                .unwrap();
            assert!(
                row.contains("Working 0m · running bash") && row.ends_with("alt+x interrupt"),
                "{screen}"
            );
        }
    }
    app.composer.set_text("draft");
    assert!(render(app, 120, 28).contains("enter steer"));
    let body = app.view.layout.viewport.area();
    click(app, body.x + 2, body.y + 2);
    assert_eq!(app.active_split_focus(), Some(TaskFocus::Detail));
    let screen = render(app, 120, 28);
    assert!(
        screen.contains("alt+x interrupt") && !screen.contains("enter steer"),
        "{screen}"
    );
}

#[test]
fn waiting_on_tasks_separates_main_and_tasks_status() {
    let mut fixture = app();
    let app = &mut fixture.app;
    let session = app.resident.current_mut().unwrap();
    let turn = turn_id(9);
    let mut live_turn = live(9);
    live_turn.running_tool = Some("agent".into());
    set_running(session, live_turn);

    let key = ToolCallRef {
        turn_id: turn.clone(),
        tool_call_id: "call_wait_1".parse().unwrap(),
    };
    let (call, _) = session.transcript.ensure_tool(&key, "agent");
    call.set_arguments(&serde_json::json!({
        "action": "wait",
        "members": ["rev-context-audit"]
    }));
    call.set_state(ToolState::Running);
    session.transcript.regroup(&turn);

    assert_eq!(session.status_label(), Some("Waiting on tasks"));
    let screen = render(app, 100, 18);
    assert!(
        screen.contains("◌ Waiting on tasks (rev-context-audit"),
        "expected passive Waiting on tasks dock row:\n{screen}"
    );
    assert!(
        screen.contains("Message… (wakes main)"),
        "expected LiveWaiting composer placeholder:\n{screen}"
    );
    assert!(
        screen.contains("alt+x interrupt"),
        "expected interrupt hint on right:\n{screen}"
    );
    assert!(
        !screen.contains("running agent"),
        "passive wait must not show spinning running agent:\n{screen}"
    );
}

#[test]
fn transcript_pulse_is_distinct_from_editor_spinner() {
    let frames: Vec<&str> = (0..8)
        .map(|step| crate::ui::status::pulse(Duration::from_millis(step * 80)))
        .collect();
    assert_eq!(frames, vec!["⠐", "⠰", "⠴", "⠶", "⠦", "⠆", "⠂", "⠒"]);
    assert_eq!(
        crate::ui::status::pulse(Duration::from_millis(640)),
        crate::ui::status::pulse(Duration::ZERO)
    );
    assert_ne!(
        crate::ui::status::pulse(Duration::ZERO),
        crate::ui::status::spinner(Duration::ZERO)
    );
}

#[test]
fn fullscreen_views_display_flash_feedback_on_bottom_bar() {
    let mut fixture = app();
    let app = &mut fixture.app;

    // Conversation (idle & busy), Tasks, and full-screen panels must all render
    // transient flash feedback at the exact same bottom-right footer position,
    // appearing exactly once per frame.
    let assert_footer_flash = |app: &mut App, label: &str| {
        app.feedback.flash = Some((label.to_owned(), tokio::time::Instant::now()));
        let screen = render(app, 90, 18);
        let badge = format!("✓ {label}");
        assert_eq!(
            screen.matches(&badge).count(),
            1,
            "flash must appear once:\n{screen}"
        );
        let last_row = screen.lines().last().expect("footer row");
        assert!(
            last_row.trim_end().ends_with(&badge),
            "flash must be right-aligned on the global footer row:\n{screen}"
        );
    };

    app.overlay = Overlay::None;
    assert_footer_flash(app, "Copied!");

    running_bash(app);
    assert_footer_flash(app, "Copied!");

    let root = app.resident.current().unwrap().address();
    app.sidebar = Some(crate::app::Sidebar::Tasks(
        crate::app::overlay::TasksSidebar::new(root),
    ));
    assert_footer_flash(app, "Copied!");

    let current = app.resident.current().map(crate::app::Session::address);
    app.sidebar = Some(crate::app::Sidebar::Sessions(
        crate::app::overlay::SessionsSidebar::new(app.session_rows(), current),
    ));
    assert_footer_flash(app, "Copied!");
    app.sidebar = None;

    app.overlay = Overlay::SessionInfo { scroll: 0 };
    assert_footer_flash(app, "Session ID copied");

    app.overlay = Overlay::Remote {
        show_key: true,
        scroll: 0,
    };
    assert_footer_flash(app, "Access key copied");

    app.overlay = Overlay::Error {
        text: "sample error".into(),
        scroll: 0,
        visible_rows: 0,
    };
    assert_footer_flash(app, "Copied!");

    app.overlay = Overlay::Context { scroll: 0 };
    app.feedback.flash = None;
    app.notice(crate::app::NoticeLevel::Error, "Clipboard unavailable");
    let screen = render(app, 90, 18);
    assert_eq!(screen.matches("✗ Clipboard unavailable").count(), 1);
    assert!(
        screen
            .trim_end()
            .ends_with("✗ Clipboard unavailable · /error"),
        "{screen}"
    );
}

#[test]
fn multi_screen_drag_auto_scrolls_and_copies_full_logical_range() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    let body = (0..40)
        .map(|i| format!("row-{i:02} content line"))
        .collect::<Vec<_>>()
        .join("\n");
    app.overlay = Overlay::Error {
        text: body,
        scroll: 0,
        visible_rows: 0,
    };
    let _ = render(app, 60, 12);
    let surface = app.view.view_surface.clone().expect("error view surface");
    assert!(surface.total_rows >= 40);
    assert!(usize::from(surface.area.height) < surface.total_rows);

    // Start drag on row 1 of the error view and drag past the bottom edge.
    let start_row = surface.area.y + 1;
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: surface.area.x,
        row: start_row,
        modifiers: KeyModifiers::NONE,
    });
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Drag(MouseButton::Left),
        column: surface.area.x + 10,
        row: surface.area.bottom() + 2,
        modifiers: KeyModifiers::NONE,
    });
    assert!(
        app.view.drag_scroll.is_some(),
        "dragging past bottom edge arms accelerating auto-scroll"
    );
    assert!(
        app.next_drag_scroll_at().is_some(),
        "event loop wakes while edge drag is active"
    );

    // Advance several edge-scroll ticks (simulating sustained hold).
    for _ in 0..8 {
        if let Some(edge) = &mut app.view.drag_scroll {
            edge.last_step_at -= Duration::from_millis(60);
            edge.started_at -= Duration::from_millis(400);
        }
        app.tick();
        let _ = render(app, 60, 12);
    }

    let Overlay::Error { scroll, .. } = app.overlay else {
        panic!("expected Error overlay");
    };
    assert!(
        scroll > 10,
        "expected auto-scroll to advance viewport, scroll={scroll}"
    );

    // Releasing mouse clears drag_scroll (zero idle timer) and copies the full
    // multi-screen range including rows that scrolled off the top.
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: surface.area.x + 10,
        row: surface.area.bottom() + 2,
        modifiers: KeyModifiers::NONE,
    });
    assert!(
        app.view.drag_scroll.is_none(),
        "mouse up disables drag timer"
    );
    assert!(
        app.next_drag_scroll_at().is_none(),
        "zero idle timer after release"
    );
    let copied = app
        .view
        .selection
        .and_then(|drag| app.selected_text(drag))
        .expect("full logical selection");
    assert!(
        copied.contains("row-01 content line"),
        "anchor row preserved: {copied:?}"
    );
    assert!(
        copied.contains("row-15 content line"),
        "scrolled-in rows included: {copied:?}"
    );
}

#[test]
fn subagent_final_feedback_renders_as_mirror_tool_step_and_expands_inline() {
    use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    let turn = turn_id(1);
    {
        let session = app.resident.current_mut().unwrap();
        let t = &mut session.transcript;
        t.push(Block::User {
            text: "Check auth boundaries".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        });
        t.push(Block::Tool(Box::new(tool())));
        let delegated = t.push(Block::User {
            text: "<delegation-result member=\"reviewer\" outcome=\"completed\" session=\"js4v6g27e0es9cmaksxk\">\nAuth boundary verified.\nNo regressions found.\n</delegation-result>".into(),
            kind: UserKind::Delegated,
            at: None,
            expanded: None,
        });
        let child = SessionRef {
            agent_id: native_id(1).parse().unwrap(),
            session_id: "js4v6g27e0es9cmaksxk".parse().unwrap(),
        };
        t.set_delegated_provenance(
            delegated,
            minicore_host_protocol::MessageSource::agent_with(
                child.clone(),
                minicore_host_protocol::AgentSenderContext {
                    member: Some("reviewer".into()),
                    agent_name: None,
                    role: None,
                    relation: Some(minicore_host_protocol::AgentMessageRelation::Child),
                    message_kind: Some(minicore_host_protocol::AgentMessageKind::Result),
                },
            ),
            minicore_host_protocol::DelegationAssociation {
                parent: SessionRef {
                    agent_id: native_id(1).parse().unwrap(),
                    session_id: native_id(2).parse().unwrap(),
                },
                root: None,
                origin: ToolCallRef {
                    turn_id: turn.clone(),
                    tool_call_id: "dispatch-reviewer".parse().unwrap(),
                },
                child,
                name: Some("reviewer".into()),
                task_message_id: native_id(10).parse().unwrap(),
                outcome: Some(TurnOutcome::Completed),
                terminal_turn_id: Some(turn.clone()),
            },
        );
        t.identify_user(delegated, Some(turn.clone()), None);
        t.push(Block::Assistant {
            key: RequestKey::response(turn.clone(), 1),
            reasoning: String::new(),
            text: "All checks passed.".into(),
            streaming: false,
            partial: false,
            expanded: None,
        });
        t.push(Block::TurnEnd {
            turn_id: turn.clone(),
            outcome: TurnOutcome::Completed,
            reason: None,
            fault_code: None,
            finished_at: None,
            duration: Some(Duration::from_secs(12)),
            requests: 2,
            tool_rounds: 2,
            changes: None,
        });
        t.regroup(&turn);
    }

    // Subagent final feedback folds inside `Worked` alongside the Turn's tools
    // so the main timeline stays clean; expanding `Worked` reveals the inline
    // `✓ ← From reviewer [final]` row, which toggles its mirror card on click.
    let closed = render(app, 96, 22);
    assert!(closed.contains("▸ Worked 12s · 1 tool"), "{closed}");
    assert!(closed.contains("All checks passed."), "{closed}");
    assert!(
        !closed.contains("✓ ← From reviewer [final]"),
        "folded inside Worked by default:\n{closed}"
    );

    // Click the `▸ Worked` header to open the group.
    let worked_row = closed
        .lines()
        .position(|line| line.contains("▸ Worked 12s"))
        .expect("Worked header row") as u16;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        app.on_mouse(MouseEvent {
            kind,
            column: 10,
            row: worked_row,
            modifiers: KeyModifiers::NONE,
        });
    }
    let group_open = render(app, 96, 26);
    assert!(
        group_open.contains("✓ ← From reviewer [final]"),
        "{group_open}"
    );
    assert!(
        group_open.contains("Auth boundary verified."),
        "{group_open}"
    );
    assert!(
        !group_open.contains("← From reviewer (#js4v6g)"),
        "delegated row starts folded inside open Worked:\n{group_open}"
    );

    // Clicking the delegated final row toggles its mirror card inline (no jump to Ctrl+B).
    let final_row = group_open
        .lines()
        .position(|line| line.contains("← From reviewer [final]"))
        .expect("delegated final row") as u16;
    for kind in [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ] {
        app.on_mouse(MouseEvent {
            kind,
            column: 10,
            row: final_row,
            modifiers: KeyModifiers::NONE,
        });
    }
    assert!(
        app.overlay.is_none(),
        "clicking row toggles inline card instead of jumping"
    );
    let expanded = render(app, 96, 30);
    assert!(
        expanded.contains("← From reviewer (#js4v6g) · final · completed"),
        "{expanded}"
    );
    assert!(expanded.contains("No regressions found."), "{expanded}");
}

#[test]
fn bidirectional_agent_messages_use_distinct_colors_directions_inside_work_groups() {
    let mut fixture = app();
    let _runtime = fixture._runtime.enter();
    let app = &mut fixture.app;
    let turn = turn_id(2);
    let palette = Palette::dark();

    let mut send_call = ToolCall::new(
        ToolCallRef {
            turn_id: turn.clone(),
            tool_call_id: "send-out".parse().unwrap(),
        },
        "agent",
    );
    send_call.set_arguments(&json!({
        "action": "send",
        "member": "worker",
        "mode": "steer",
        "text": "Apply LRU cap and add tests"
    }));
    send_call.set_state(ToolState::Succeeded);

    let child_source = minicore_host_protocol::MessageSource::agent_with(
        SessionRef {
            agent_id: native_id(1).parse().unwrap(),
            session_id: native_id(99).parse().unwrap(),
        },
        minicore_host_protocol::AgentSenderContext {
            member: Some("worker".into()),
            agent_name: Some("Coder".into()),
            role: None,
            relation: Some(minicore_host_protocol::AgentMessageRelation::Child),
            message_kind: Some(minicore_host_protocol::AgentMessageKind::Message),
        },
    );

    {
        let session = app.resident.current_mut().unwrap();
        let t = &mut session.transcript;
        t.push(Block::User {
            text: "Coordinate cache fix".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        });
        let incoming = t.push(Block::AgentMessage {
            text: "Found leak at cache.rs:142, add LRU cap?".into(),
            source: child_source,
            mode: Some(MessageMode::Steer),
            at: None,
            expanded: None,
        });
        t.identify_user(incoming, Some(turn.clone()), None);
        t.push(Block::Tool(Box::new(send_call)));
        let final_msg = t.push(Block::User {
            text: "<delegation-result member=\"worker\" outcome=\"completed\" session=\"js4v6g27e0es9cmaksxk\">\nLRU cap added and 42 tests pass.\n</delegation-result>".into(),
            kind: UserKind::Delegated,
            at: None,
            expanded: None,
        });
        let child = SessionRef {
            agent_id: native_id(1).parse().unwrap(),
            session_id: "js4v6g27e0es9cmaksxk".parse().unwrap(),
        };
        t.set_delegated_provenance(
            final_msg,
            minicore_host_protocol::MessageSource::agent_with(
                child.clone(),
                minicore_host_protocol::AgentSenderContext {
                    member: Some("worker".into()),
                    agent_name: None,
                    role: None,
                    relation: Some(minicore_host_protocol::AgentMessageRelation::Child),
                    message_kind: Some(minicore_host_protocol::AgentMessageKind::Result),
                },
            ),
            minicore_host_protocol::DelegationAssociation {
                parent: SessionRef {
                    agent_id: native_id(1).parse().unwrap(),
                    session_id: native_id(2).parse().unwrap(),
                },
                root: None,
                origin: ToolCallRef {
                    turn_id: turn.clone(),
                    tool_call_id: "dispatch-worker".parse().unwrap(),
                },
                child,
                name: Some("worker".into()),
                task_message_id: native_id(11).parse().unwrap(),
                outcome: Some(TurnOutcome::Completed),
                terminal_turn_id: Some(turn.clone()),
            },
        );
        t.identify_user(final_msg, Some(turn.clone()), None);
        t.regroup(&turn);
    }

    // Closed live group collapses all three under `Working`.
    let closed_live = render(app, 100, 20);
    assert!(closed_live.contains("▸ Working"), "{closed_live}");
    assert!(
        !closed_live.contains("→ To worker [steer]"),
        "inter-agent steps fold inside Working by default:\n{closed_live}"
    );

    // Expanded group shows all three with distinct direction & color cues.
    app.view.groups_expanded = true;
    let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, app);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let row_text = |y: u16| -> String { (0..100).map(|x| buf[(x, y)].symbol()).collect() };
    let find_row = |needle: &str| -> u16 {
        (0..20)
            .find(|&y| row_text(y).contains(needle))
            .unwrap_or_else(|| panic!("missing {needle:?} in screen"))
    };

    let in_y = find_row("← From worker [steer]");
    let out_y = find_row("→ To worker [steer]");
    let final_y = find_row("✓ ← From worker [final]");

    // Incoming ordinary message uses warm amber on both rail `│` and `← From worker`.
    let in_arrow_x = (0..100).find(|&x| buf[(x, in_y)].symbol() == "←").unwrap();
    assert_eq!(buf[(in_arrow_x, in_y)].fg, palette.amber);
    // Outgoing send uses cool `hunk` color on `→ To worker`.
    let out_arrow_x = (0..100).find(|&x| buf[(x, out_y)].symbol() == "→").unwrap();
    assert_eq!(buf[(out_arrow_x, out_y)].fg, palette.hunk);
    // Settled final result uses success green on `← From worker`.
    let final_arrow_x = (0..100)
        .find(|&x| buf[(x, final_y)].symbol() == "←")
        .unwrap();
    assert_eq!(buf[(final_arrow_x, final_y)].fg, palette.success);
    assert_ne!(palette.amber, palette.hunk);
    assert_ne!(palette.hunk, palette.success);
}

#[test]
fn live_web_search_in_working_expands_on_click_and_updates_in_place() {
    use crossterm::event::{
        KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    };
    use minicore_host_core::{ActivityEvent, ObservationEvent, WebSearchEventData};
    use minicore_host_protocol::{ModelOutputIdentity, Timestamp, TurnIdentity};
    use minicore_host_runtime::model::{WebSearchAction, WebSearchPhase, WebSearchSource};

    let mut fixture = app();
    let app = &mut fixture.app;
    let turn: TurnId = native_id(1).parse().unwrap();
    let (epoch, generation, session_identity) = {
        let s = app.resident.current().unwrap();
        (
            s.epoch,
            s.subscription_generation,
            minicore_host_protocol::SessionIdentity {
                host_id: s.state.host_id.clone(),
                host_incarnation: s.state.host_incarnation.clone(),
                agent_id: s.info.agent_id.clone(),
                session_id: s.info.id.clone(),
            },
        )
    };
    let model_source = ModelOutputIdentity {
        turn: TurnIdentity {
            session: session_identity,
            turn_id: turn.clone(),
            load_id: None,
        },
        response_index: 0,
    };
    {
        let s = app.resident.current_mut().unwrap();
        set_running(s, live(1));
        s.transcript.push(Block::User {
            text: "Check Rust 2024 release notes".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        });
    }

    let push_search = |app: &mut App, phase: WebSearchPhase, action: Option<WebSearchAction>| {
        app.on_msg(crate::app::Msg::Session(
            epoch,
            Box::new(crate::app::tasks::SessionOp::Observed {
                generation,
                event: Box::new(ObservationEvent::Activity(ActivityEvent::WebSearch {
                    source: model_source.clone(),
                    data: WebSearchEventData {
                        id: "ws_1".into(),
                        phase,
                        action,
                        recorded_at: Timestamp::now(),
                    },
                })),
            }),
        ));
    };

    // 1. Live in_progress -> searching updates Working preview and Activity Line.
    push_search(app, WebSearchPhase::InProgress, None);
    push_search(app, WebSearchPhase::Searching, None);

    // Keep the live progress visible but the completed source below the fold.
    let mut terminal = Terminal::new(TestBackend::new(100, 29)).unwrap();
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, app);
        })
        .unwrap();
    let render_screen = |terminal: &Terminal<TestBackend>| -> Vec<String> {
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect()
    };
    let rows = render_screen(&terminal);
    let screen = rows.join("\n");
    assert!(screen.contains("Working · 1 search"), "{screen}");
    assert!(screen.contains("search searching web…"), "{screen}");
    assert!(screen.contains("searching web"), "activity line: {screen}");

    // 2. Clicking the live `search searching web…` preview row opens Working
    //    AND expands the live search card in one click.
    let preview_y = rows
        .iter()
        .position(|row| row.contains("search searching web…"))
        .expect("preview row") as u16;
    let click = |y: u16| MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 8,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    let release = |y: u16| MouseEvent {
        kind: MouseEventKind::Up(MouseButton::Left),
        column: 8,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    assert!(app.on_mouse(click(preview_y)));
    assert!(app.on_mouse(release(preview_y)));
    assert!(matches!(app.view.scroll, Scroll::Anchor { .. }));

    terminal
        .draw(|frame| {
            crate::ui::draw(frame, app);
        })
        .unwrap();
    let expanded_live = render_screen(&terminal).join("\n");
    assert!(expanded_live.contains("Status"), "{expanded_live}");
    assert!(expanded_live.contains("searching"), "{expanded_live}");
    assert!(expanded_live.contains("Progress"), "{expanded_live}");
    assert!(
        expanded_live.contains("Waiting for provider search results…"),
        "{expanded_live}"
    );

    // 3. Completion + enriched sources update the SAME open card in place!
    push_search(
        app,
        WebSearchPhase::Completed,
        Some(WebSearchAction::Search {
            query: Some("rust 2024 edition".into()),
            queries: Vec::new(),
            sources: vec![WebSearchSource::Url {
                url: "https://doc.rust-lang.org/edition-guide/rust-2024/".into(),
            }],
        }),
    );
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, app);
        })
        .unwrap();
    let expanded_done = render_screen(&terminal).join("\n");
    assert!(
        expanded_done.contains("rust 2024 edition"),
        "{expanded_done}"
    );
    assert!(expanded_done.contains("Sources (1)"), "{expanded_done}");
    assert!(expanded_done.contains("completed"), "{expanded_done}");
    assert!(expanded_done.contains("Jump to latest"), "{expanded_done}");
    assert_eq!(app.view.layout.viewport.top, 0);
    // The source URL grew below the pinned viewport; End reveals it without refolding.
    app.on_key(KeyEvent::from(KeyCode::End));
    terminal
        .draw(|frame| {
            crate::ui::draw(frame, app);
        })
        .unwrap();
    let tail = render_screen(&terminal).join("\n");
    assert!(
        tail.contains("https://doc.rust-lang.org/edition-guide/rust-2024/"),
        "{tail}"
    );
    assert!(!tail.contains("Jump to latest"), "{tail}");
}

mod overlays;
mod usage;
