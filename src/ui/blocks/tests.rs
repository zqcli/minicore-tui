use super::tool::card_body;
use super::*;
use crate::transcript::UserKind;
use crate::transcript::block::CompactionScope;
use crate::transcript::{ChangeSummary, EXPANDED_ROWS, RequestKey, RunUsage, ToolCall, ToolState};
use crate::ui::rails::content_cells;
use crate::ui::theme::Palette;
use minicore_host_protocol::{ToolCallRef, TurnId};
use std::time::Duration;

fn styles() -> Styles {
    Styles::of(Palette::dark())
}

fn fold() -> Fold {
    Fold {
        expanded: false,
        groups_expanded: false,
        show_reasoning: true,
    }
}

fn expanded() -> Fold {
    Fold {
        expanded: true,
        groups_expanded: true,
        show_reasoning: true,
    }
}

fn text(lines: &[Line<'static>]) -> Vec<String> {
    lines
        .iter()
        .map(|line| line.to_string().trim_end().to_owned())
        .collect()
}

fn assistant(text: &str, reasoning: &str, streaming: bool) -> Block {
    Block::Assistant {
        key: RequestKey::response(turn_id(), 0),
        reasoning: reasoning.into(),
        text: text.into(),
        streaming,
        partial: false,
        expanded: None,
    }
}

#[test]
fn a_user_card_is_a_padded_surface_behind_the_rail() {
    let block = Block::User {
        text: "hello world".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    };
    let lines = render(&block, styles(), 40, fold());
    assert_eq!(text(&lines), ["▎", "▎ hello world", "▎"]);
    for line in &lines {
        assert_eq!(wrap::width(&line.to_string()), 40, "full width: {line:?}");
        assert_eq!(line.spans[0].style.bg, None, "the rail cell has no surface");
        assert_eq!(line.spans[1].style.bg, Some(Palette::dark().composer_bg));
    }
}

#[test]
fn user_text_keeps_its_lines_and_long_pastes_fold() {
    let block = Block::User {
        text: "Error: boom\n    at foo (a.js:1:1)\n    at bar (b.js:2:2)".into(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    };
    assert_eq!(
        text(&render(&block, styles(), 40, fold())),
        [
            "▎",
            "▎ Error: boom",
            "▎     at foo (a.js:1:1)",
            "▎     at bar (b.js:2:2)",
            "▎"
        ]
    );
    let long = Block::User {
        text: (0..40).map(|i| format!("log line {i}\n")).collect(),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    };
    let folded = text(&render(&long, styles(), 40, fold()));
    assert!(
        folded.contains(&"▎ … 30 more lines".to_owned()),
        "{folded:?}"
    );
    assert!(!folded.iter().any(|row| row.contains("log line 39")));
    let open = text(&render(&long, styles(), 40, expanded()));
    assert!(open.iter().any(|row| row.contains("log line 39")));
}

#[test]
fn steering_blocks_are_labelled() {
    let block = Block::User {
        text: "focus on tests".into(),
        kind: UserKind::Steering,
        at: None,
        expanded: None,
    };
    let body = text(&render(&block, styles(), 40, fold()));
    assert!(
        body[1].contains("focus on tests") && body[1].ends_with("↗ steering"),
        "{body:?}"
    );
}

fn turn_id() -> TurnId {
    "00000000000000000001".parse().unwrap()
}

fn sent(stamp: &str) -> Option<Timestamp> {
    serde_json::from_value(serde_json::json!(stamp)).ok()
}

#[test]
fn the_stamp_reads_in_the_given_zone_and_the_date_follows_it() {
    let at = sent("2026-10-20T21:38:05.250Z").unwrap();
    let zone = |hours| TimeZone::fixed(jiff::tz::Offset::constant(hours));
    assert_eq!(stamp_label(at, &zone(0)), "21:38 · 10/20/2026");
    assert_eq!(stamp_label(at, &zone(-5)), "16:38 · 10/20/2026");
    assert_eq!(stamp_label(at, &zone(8)), "05:38 · 10/21/2026");
    let early = sent("2026-01-02T03:04:00Z").unwrap();
    assert_eq!(stamp_label(early, &zone(0)), "03:04 · 01/02/2026");
}

#[test]
fn a_stamped_card_shows_the_time_inline_when_single_line_and_below_when_narrow_or_multiline() {
    let card = |kind, at| Block::User {
        text: "hello".into(),
        kind,
        at,
        expanded: None,
    };
    let at = sent("2026-10-20T21:38:00Z");
    let prompt = render(&card(UserKind::Prompt, at), styles(), 40, fold());
    assert_eq!(prompt.len(), 3, "single-line card fits timestamp inline");
    assert!(
        prompt[1].to_string().contains("hello")
            && prompt[1]
                .to_string()
                .trim_end()
                .ends_with("21:38 · 10/20/2026"),
        "{:?}",
        text(&prompt)
    );
    assert_eq!(wrap::width(&prompt[1].to_string()), 40);
    let meta_span = prompt[1]
        .spans
        .iter()
        .find(|span| span.content.contains("21:38"))
        .expect("inline timestamp span");
    assert_eq!(meta_span.style.fg, Some(Palette::dark().meta));
    assert_eq!(meta_span.style.bg, Some(Palette::dark().composer_bg));

    let steer = render(&card(UserKind::Steering, at), styles(), 40, fold());
    assert_eq!(
        steer[2].to_string().trim_end(),
        "▎ 21:38 · 10/20/2026 · ↗ steering"
    );
}

#[test]
fn assistant_prose_is_markdown_at_the_thinking_column() {
    let block = assistant("## Title\n\nsome **bold** prose", "plan", false);
    let body = text(&render(&block, styles(), 60, fold()));
    assert_eq!(body[0], "∴ plan");
    assert_eq!(body[1], "");
    assert_eq!(
        body[2], "  Title",
        "the reply has no rail but the same column"
    );
    assert!(
        !body.iter().any(|line| line.contains("**")),
        "markdown markers are not shown: {body:?}"
    );
}

#[test]
fn folded_thinking_follows_only_until_reply_or_stream_end() {
    let reasoning = "one\ntwo\nthree\nfour\nfive";
    for (reply, streaming, preview) in [
        ("", true, "five"),
        (" \n", true, "five"),
        ("the answer", true, "one"),
        ("", false, "one"),
        ("the answer", false, "one"),
    ] {
        let folded = text(&render(
            &assistant(reply, reasoning, streaming),
            styles(),
            60,
            fold(),
        ));
        assert_eq!(folded[0], format!("∴ {preview}  +4"));
    }
    let open = text(&render(
        &assistant("the answer", reasoning, false),
        styles(),
        60,
        expanded(),
    ));
    assert_eq!(open[0], "▎ one", "{open:?}");
    assert!(open.iter().all(|line| !line.contains("ctrl+o")));
}

#[test]
fn thinking_is_dim_italic_with_bold_headings() {
    let block = assistant("", "**Reading the tests**\nthen run them", false);
    let lines = render(&block, styles(), 60, expanded());
    assert_eq!(text(&lines), ["▎ Reading the tests", "▎ then run them"]);
    let heading = &lines[0].spans[2].style;
    assert!(
        heading
            .add_modifier
            .contains(Modifier::BOLD | Modifier::ITALIC)
    );
    assert_eq!(lines[1].spans[2].style, thinking_style(styles()));
    assert_eq!(
        lines[0].spans[0].style.fg,
        Some(Palette::dark().thinking_rail)
    );
}

#[test]
fn one_thinking_block_can_open_while_the_rest_stay_folded() {
    let mut block = assistant("", "a\nb\nc\nd", false);
    if let Block::Assistant { expanded, .. } = &mut block {
        *expanded = Some(true);
    }
    assert_eq!(render(&block, styles(), 60, fold()).len(), 4);
}

#[test]
fn hidden_thinking_is_one_row() {
    let block = assistant("answer", "a\nb\nc\nd", false);
    let hidden = Fold {
        expanded: true,
        groups_expanded: true,
        show_reasoning: false,
    };
    let body = text(&render(&block, styles(), 60, hidden));
    assert_eq!(body, ["▎ Thinking...", "", "  answer"]);
}

fn call() -> ToolCall {
    let mut call = ToolCall::new(
        ToolCallRef {
            turn_id: turn_id(),
            tool_call_id: "c".parse().unwrap(),
        },
        "bash",
    );
    call.detail = "$ python3 -m unittest".into();
    call.state = ToolState::Succeeded;
    call.duration = Some(Duration::from_millis(400));
    call.exit_code = Some(0);
    call.output = vec!["Ran 30 tests".into(), "OK".into()];
    call.output_dropped = 12;
    call
}

fn card(call: ToolCall, fold: Fold) -> Vec<String> {
    text(&render(&Block::Tool(Box::new(call)), styles(), 60, fold))
}

#[test]
fn a_folded_tool_is_one_row_of_glyph_name_subject_and_facts() {
    assert_eq!(
        card(call(), fold()),
        [format!(
            "✓ bash   python3 -m unittest{}0.4s",
            " ".repeat(27)
        )]
    );
}

fn quiet(state: ToolState) -> ToolCall {
    let mut quiet = call();
    quiet.state = state;
    quiet.duration = None;
    quiet.exit_code = None;
    quiet.output.clear();
    quiet.output_dropped = 0;
    quiet
}

// Running is a native state, independent of observing its local start time.
fn started() -> ToolCall {
    let mut started = quiet(ToolState::Running);
    started.started_at = Some(std::time::Instant::now());
    started
}

#[test]
fn a_started_tool_without_output_says_running_at_the_right() {
    assert_eq!(
        card(started(), fold()),
        [format!(
            "● bash   python3 -m unittest{}running",
            " ".repeat(24)
        )]
    );
}

#[test]
fn a_running_tool_shows_its_latest_output_under_the_row() {
    let mut running = started();
    running.push_output("one\ntwo\nthree\nfour\n");
    let body = card(running, fold());
    assert_eq!(body[1..], ["  │ two", "  │ three", "  │ four"]);
}

#[test]
fn an_expanded_started_card_without_output_says_running_as_its_body() {
    let body = card(started(), expanded());
    assert!(
        body[0].starts_with("● bash   python3 -m unittest"),
        "{body:?}"
    );
    assert_eq!(
        body[1..],
        [
            "  ▎",
            "  ▎ $ python3 -m unittest",
            "  ▎",
            "  ▎ running…",
            "  ▎",
        ]
    );
}

#[test]
fn the_running_row_is_chrome_that_a_selection_skips() {
    let block = Block::Tool(Box::new(started()));
    let lines = render(&block, styles(), 60, expanded());
    let row = lines
        .iter()
        .find(|line| line.to_string().contains("running…"))
        .unwrap();
    assert_eq!(content_cells(row), 0..0);
}

#[test]
fn a_settled_card_looks_the_same_as_one_that_kept_all_its_output() {
    let mut bash = call();
    for line in 0..400 {
        bash.push_output(&format!("line {line}\n"));
    }
    let mut read = call();
    read.name = "read".into();
    read.output = (0..400).map(|line| format!("line {line}")).collect();
    read.output_lines = Some(400);
    for call in [bash, read] {
        let mut settled = call.clone();
        settled.settle();
        assert!(settled.output.len() < call.output.len());
        for fold in [fold(), expanded()] {
            assert_eq!(card(settled.clone(), fold), card(call.clone(), fold));
        }
    }
}

#[test]
fn folded_card_rows_are_one_line_and_cut_at_the_edge() {
    let mut long = call();
    long.detail = format!("$ cd app &&\n  {}", "x".repeat(80));
    let body = card(long, fold());
    assert_eq!(body.len(), 1, "{body:?}");
    assert!(body[0].starts_with("✓ bash   cd app && xxx"), "{body:?}");
    assert!(body[0].ends_with("…  0.4s"), "{body:?}");
    assert!(
        wrap::width(&body[0]) < 60,
        "the scrollbar column stays free"
    );
}

#[test]
fn a_card_is_colored_by_its_state() {
    let palette = Palette::dark();
    for (state, rail, surface) in [
        (ToolState::Running, palette.card_rail, palette.card_bg),
        (
            ToolState::Succeeded,
            palette.card_success_rail,
            palette.card_success_bg,
        ),
        (
            ToolState::Failed,
            palette.card_failure_rail,
            palette.card_failure_bg,
        ),
    ] {
        let mut card = call();
        card.state = state;
        let lines = render(&Block::Tool(Box::new(card)), styles(), 60, expanded());
        // Line 0 is the kept header; line 1 is the indented top pad row (`  ` + `▎` + surface).
        assert_eq!(lines[1].spans[1].style.fg, Some(rail));
        assert_eq!(lines[1].spans[2].style.bg, Some(surface));
    }
}

#[test]
fn only_a_failing_exit_code_is_shown_and_it_is_red() {
    let mut failing = call();
    failing.exit_code = Some(1);
    let lines = render(&Block::Tool(Box::new(failing)), styles(), 60, fold());
    let exit = lines[0]
        .spans
        .iter()
        .find(|span| span.content == "exit 1")
        .expect("the exit code is in the title row");
    assert_eq!(exit.style.fg, Some(Palette::dark().failure));
    assert!(!card(call(), fold())[0].contains("exit"));
}

#[test]
fn an_expanded_bash_card_shows_the_command_output_and_time() {
    let mut long = call();
    long.exit_code = Some(2);
    long.arguments = Some(serde_json::json!({"command":"cd app\npython3 -m unittest"}));
    let body = card(long, expanded());
    assert!(body[0].starts_with("✗ bash   cd app"), "{body:?}");
    assert!(body[0].ends_with("0.4s · exit 2"), "{body:?}");
    assert_eq!(
        body[1..],
        [
            "  ▎",
            "  ▎ $ cd app",
            "  ▎ python3 -m unittest",
            "  ▎",
            "  ▎ … 12 earlier lines",
            "  ▎ Ran 30 tests",
            "  ▎ OK",
            "  ▎",
            "  ▎ Took 0.4s · exit 2",
            "  ▎",
        ]
    );
}

#[test]
fn hidden_line_counts_mark_the_truncated_end_and_are_meta_chrome() {
    let mut read = call();
    read.name = "read".into();
    read.output_lines = Some(500);
    let mut whole = call();
    whole.output_dropped = 0;
    for (call, hint, before) in [
        (call(), Some("  ▎ … 12 earlier lines"), true),
        (read, Some("  ▎ … 498 more lines"), false),
        (whole, None, false),
    ] {
        let lines = render(&Block::Tool(Box::new(call)), styles(), 60, expanded());
        let rows = text(&lines);
        assert!(!rows.iter().any(|row| row.contains("full output")));
        if let Some(hint) = hint {
            let at = rows.iter().position(|row| row == hint).unwrap();
            let body = rows
                .iter()
                .position(|row| row == "  ▎ Ran 30 tests")
                .unwrap();
            assert_eq!(at < body, before, "{rows:?}");
            assert_eq!(lines[at].spans[3].style.fg, Some(Palette::dark().meta));
            assert!(lines[at].style.sub_modifier.contains(Modifier::HIDDEN));
        } else {
            assert!(!rows.iter().any(|row| row.starts_with("  ▎ …")), "{rows:?}");
        }
    }
}

#[test]
fn expanded_titles_keep_header_and_bold_wrapped_subject_when_needed() {
    let mut read = call();
    read.name = "read".into();
    read.detail = "src/app.py:1-40".into();
    read.exit_code = None;
    let lines = render(&Block::Tool(Box::new(read)), styles(), 60, expanded());
    // Short single-line read keeps its header row without repeating inside the card.
    assert!(lines[0].to_string().starts_with("✓ read   src/app.py:1-40"));
    assert_eq!(text(&lines)[1], "  ▎");
    assert!(
        !text(&lines)[1..]
            .iter()
            .any(|row| row.contains("src/app.py:1-40"))
    );

    // Long clipped path expands in bold inside the indented card.
    let mut long_read = call();
    long_read.name = "read".into();
    long_read.detail =
        "src/very/deeply/nested/module/components/service/handler_impl.rs:1-40".into();
    long_read.exit_code = None;
    let long_lines = render(&Block::Tool(Box::new(long_read)), styles(), 60, expanded());
    assert!(long_lines[2].to_string().starts_with("  ▎ src/very/"));
    assert!(
        long_lines[2].spans[3]
            .style
            .add_modifier
            .contains(Modifier::BOLD)
    );
}

fn patch_card() -> ToolCall {
    let mut card = call();
    card.name = "apply_patch".into();
    card.exit_code = None;
    card.output = vec!["Applied".into()];
    card.set_arguments(&serde_json::json!({"patch":
        "diff --git a/app.py b/app.py\nindex 1..2 100644\n--- a/app.py\n+++ b/app.py\n\
         @@ -1,2 +1,3 @@\n def greet(name):\n+    \"\"\"Greet.\"\"\"\n     return name"
    }));
    card
}

#[test]
fn a_patch_card_shows_the_proposal_without_claiming_applied_line_counts() {
    let folded = card(patch_card(), fold());
    assert!(folded[0].starts_with("✓ apply_patch app.py"), "{folded:?}");
    assert!(folded[0].ends_with("0.4s"), "{folded:?}");
    assert_eq!(folded.len(), 1);

    let lines = render(
        &Block::Tool(Box::new(patch_card())),
        styles(),
        60,
        expanded(),
    );
    let body = text(&lines);
    // Expanding keeps the folded header row and unfolds the indented colored diff below it.
    assert!(body[0].starts_with("✓ apply_patch app.py"), "{body:?}");
    assert!(body[0].ends_with("0.4s"), "{body:?}");
    assert_eq!(body[1], "  ▎");
    assert!(body.iter().any(|row| row == "  ▎ @@ -1,2 +1,3 @@"));
    let added = body
        .iter()
        .position(|row| row == "  ▎ +    \"\"\"Greet.\"\"\"")
        .unwrap();
    assert_eq!(lines[added].spans[3].style.fg, Some(Palette::dark().added));
    // The patch is the body; its argument JSON is not repeated.
    assert!(
        !body.iter().any(|row| row.contains("\"patch\":")),
        "{body:?}"
    );
}

#[test]
fn large_patch_bodies_count_hidden_lines_without_collecting_them() {
    let mut patch = patch_card();
    patch.set_arguments(&serde_json::json!({"patch":format!(
        "*** Begin Patch\n{}*** End Patch\n", "+line\n@@\n".repeat(10_000)
    )}));
    let expanded = card_body(&patch);
    assert_eq!(expanded.lines, vec!["+line"; EXPANDED_ROWS]);
    assert_eq!(expanded.hidden, 10_000 - EXPANDED_ROWS);
}

#[test]
fn a_truncated_read_counts_every_line_it_leaves_out() {
    let mut read = call();
    read.name = "read".into();
    read.detail = "large.txt:1-2000".into();
    read.duration = None;
    read.exit_code = None;
    read.output_dropped = 0;
    read.output_lines = Some(2000);
    read.output = Vec::new();
    // Structured metadata identifies a preview cut inside line 5.
    read.truncated = true;
    read.push_output("1: alpha\n2: beta\n3: gamma\n4: delta\n1");
    assert!(card(read.clone(), fold())[0].ends_with("2000 lines"));
    let open = card(read, expanded());
    assert_eq!(
        open[1..8],
        [
            "  ▎",
            "  ▎ 1: alpha",
            "  ▎ 2: beta",
            "  ▎ 3: gamma",
            "  ▎ 4: delta",
            "  ▎ 1",
            "  ▎ … 1995 more lines",
        ]
    );
}

#[test]
fn a_card_from_history_shows_its_unloaded_line_count() {
    for name in ["bash", "read"] {
        let mut card = call();
        card.name = name.into();
        card.output = Vec::new();
        card.output_lines = Some(42);
        let folded = self::card(card.clone(), fold());
        assert!(folded[0].ends_with("42 lines"), "{folded:?}");
        let open = self::card(card, expanded());
        assert!(open.contains(&"  ▎ … 42 lines".to_owned()), "{open:?}");
    }
}

#[test]
fn one_card_can_be_expanded_while_the_others_stay_folded() {
    let mut one = call();
    one.expanded = Some(true);
    let body = card(one, fold());
    assert_eq!(
        body.last().unwrap(),
        "  ▎",
        "an expanded card ends on its pad row"
    );
}

#[test]
fn an_expanded_card_is_bounded() {
    let mut long = call();
    long.output = (0..400).map(|index| format!("line {index}")).collect();
    let open = card(long, expanded());
    assert!(open.len() <= 212, "{}", open.len());
    assert!(open.contains(&"  ▎ line 399".to_owned()));
}

#[test]
fn tool_output_is_sanitized_before_it_reaches_the_terminal() {
    let mut dirty = call();
    dirty.output = vec!["\u{1b}[31mred\u{1b}[0m".into()];
    let body = card(dirty, expanded());
    assert!(body.iter().any(|line| line.contains("red")));
    assert!(!body.iter().any(|line| line.contains('\u{1b}')));
}

#[test]
fn a_turn_end_line_is_quiet_and_names_the_write_count() {
    let block = Block::TurnEnd {
        turn_id: turn_id(),
        outcome: TurnOutcome::Completed,
        reason: None,
        fault_code: None,
        finished_at: sent("2026-10-20T21:41:07Z"),
        duration: Some(Duration::from_secs(187)),
        requests: 12,
        tool_rounds: 11,
        changes: ChangeSummary::new(3),
    };
    let lines = render(&block, styles(), 100, fold());
    assert_eq!(
        lines[0].to_string(),
        "  completed · 21:41:07 · 3m07s · 12 requests · 11 tool rounds · 3 file writes · /diff"
    );
    assert_eq!(lines[0].spans[1].style.fg, Some(Palette::dark().meta));
    assert_eq!(lines[0].spans[2].style.fg, Some(Palette::dark().dim));
    let narrow = render(&block, styles(), 54, fold());
    assert_eq!(
        narrow[0].to_string(),
        "  completed · 21:41:07 · 3m07s · 3 file writes · /diff"
    );
}

fn ended(outcome: TurnOutcome, writes: usize) -> Block {
    Block::TurnEnd {
        turn_id: turn_id(),
        outcome,
        reason: None,
        fault_code: None,
        finished_at: None,
        duration: Some(Duration::from_secs(31)),
        requests: 3,
        tool_rounds: 6,
        changes: ChangeSummary::new(writes),
    }
}

#[test]
fn a_turn_end_line_that_changed_files_points_to_the_diff_when_it_fits() {
    let interrupted = TurnOutcome::Cancelled;
    let line = |block: &Block, width| text(&render(block, styles(), width, fold()))[0].clone();
    assert_eq!(
        line(&ended(interrupted, 2), 100),
        "  cancelled · 31s · 6 tool rounds · 2 file writes · /diff"
    );
    assert_eq!(
        line(&ended(TurnOutcome::Completed, 0), 80),
        "  completed in 31s · 3 requests · 6 tool rounds"
    );
    // On tight widths, secondary request/round counts drop first so diff
    // stats and `· /diff` stay intact; when even that cannot fit, `· /diff`
    // is dropped whole rather than clipped.
    assert_eq!(
        line(&ended(TurnOutcome::Completed, 2), 68),
        "  completed in 31s · 6 tool rounds · 2 file writes · /diff"
    );
    let narrow_expected = "  completed in 31s · 2 file writes";
    assert_eq!(
        line(
            &ended(TurnOutcome::Completed, 2),
            wrap::width(narrow_expected) as u16 + 2
        ),
        narrow_expected
    );
}

fn compaction_block(summary: Option<&str>) -> Block {
    Block::Compaction {
        turn_id: None,
        scope: CompactionScope::Native {
            source_position: 190,
            covered_items: 177,
        },
        context_tokens: None,
        summary: summary.unwrap_or_default().into(),
        expanded: None,
    }
}

#[test]
fn a_compaction_marker_is_one_divider_row_that_opens_its_summary() {
    let folded = render(
        &compaction_block(Some("kept the plan")),
        styles(),
        90,
        fold(),
    );
    assert_eq!(folded.len(), 1);
    let row = folded[0].to_string();
    assert!(
        row.contains(" Context compacted · 177 items · 190 positions "),
        "{row}"
    );
    assert_eq!(wrap::width(&row), 89, "the rule stops at the scrollbar");
    assert_eq!(content_cells(&folded[0]), 0..0, "a divider is chrome");
    let open = text(&render(
        &compaction_block(Some("kept the plan")),
        styles(),
        90,
        expanded(),
    ));
    assert_eq!(open[1], "▎ kept the plan", "{open:?}");
    let bare = text(&render(&compaction_block(None), styles(), 90, fold()));
    assert!(bare[0].contains(" Context compacted · 177 items · 190 positions "));
}

#[test]
fn an_external_compaction_marker_renders_backend_id_and_optional_tokens() {
    let bare = Block::Compaction {
        turn_id: None,
        scope: CompactionScope::External {
            compaction_id: "acp-cmp-1".into(),
        },
        context_tokens: None,
        summary: String::new(),
        expanded: None,
    };
    let bare_rows = render(&bare, styles(), 90, fold());
    assert_eq!(bare_rows.len(), 1);
    let bare_line = bare_rows[0].to_string();
    assert!(
        bare_line.contains(" Context compacted · external · acp-cmp-1 "),
        "{bare_line}"
    );
    assert!(!bare_line.contains("items"), "{bare_line}");
    assert!(!bare_line.contains("position"), "{bare_line}");

    let detailed = Block::Compaction {
        turn_id: None,
        scope: CompactionScope::External {
            compaction_id: "acp-cmp-2".into(),
        },
        context_tokens: Some(minicore_host_protocol::CompactionContextTokens {
            before_tokens: 20_000,
            after_tokens: 8_300,
        }),
        summary: "Retained backend checkpoint".into(),
        expanded: None,
    };
    let folded = render(&detailed, styles(), 90, fold());
    assert_eq!(folded.len(), 1);
    let row = folded[0].to_string();
    assert!(
        row.contains(" Context compacted · external · acp-cmp-2 · 8.3k −58.5% "),
        "{row}"
    );
    let open = text(&render(&detailed, styles(), 90, expanded()));
    assert_eq!(open[1], "▎ Retained backend checkpoint", "{open:?}");
}

#[test]
fn compaction_dividers_center_by_display_columns_without_overflow() {
    for heading in [
        compaction_label(&CompactionScope::Native {
            source_position: 2153,
            covered_items: 2042,
        }),
        compaction_label(&CompactionScope::External {
            compaction_id: "acp-cmp-42".into(),
        }),
        "历史摘要 · e\u{301} · 🚀".to_owned(),
    ] {
        for width in [8, 9, 16, 45, 64, 80, 90, 120, 180] {
            for expanded in [false, true] {
                let rows = summary(&heading, "保留的摘要", styles(), width, expanded, true);
                let row = &rows[0];
                let left = wrap::width(&row.spans[0].content);
                let right = wrap::width(&row.spans[2].content);
                assert!(left.abs_diff(right) <= 1, "{width}: {row}");
                assert!(left >= 2 && right >= 2, "rules flank the label: {row}");
                assert_eq!(wrap::width(&row.to_string()), width - 1, "{row}");
                assert_eq!(content_cells(row), 0..0);
            }
        }
    }
}

#[test]
fn an_imported_summary_does_not_claim_compaction_coverage() {
    let block = Block::Summary {
        text: "Retained summary".into(),
    };
    let body = text(&render(&block, styles(), 80, expanded())).join("\n");
    assert!(body.starts_with("─ History summary ─"), "{body}");
    assert!(body.contains("Retained summary"));
    assert!(!body.contains("compacted"));
}

#[test]
fn earlier_history_names_the_hidden_items() {
    let history = Block::EarlierHistory { hidden_items: 40 };
    let body = text(&render(&history, styles(), 40, fold()));
    assert!(body[0].contains("40 earlier items"));
}

#[test]
fn tool_lifecycle_only_labels_running_work_and_has_no_live_timer() {
    for name in ["bash", "read", "apply_patch"] {
        for state in [
            ToolState::Pending,
            ToolState::Running,
            ToolState::Succeeded,
            ToolState::Failed,
            ToolState::Denied,
            ToolState::Cancelled,
        ] {
            for mode in [fold(), expanded()] {
                let mut call = quiet(state);
                call.name = name.into();
                call.started_at = Some(std::time::Instant::now());
                let body = card(call, mode).join("\n");
                assert_eq!(
                    body.contains("running…"),
                    state == ToolState::Running && mode.expanded,
                    "{name} {state:?} {mode:?}: {body}"
                );
                assert!(!body.chars().any(|ch| "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏".contains(ch)), "{body}");
                assert!(!body.contains("0.0s"), "{body}");
            }
        }
    }
    assert_eq!(
        card(quiet(ToolState::Pending), fold()),
        ["● bash   python3 -m unittest"]
    );
}

#[test]
fn a_failed_patch_gives_its_reason_instead_of_a_change_count() {
    let mut failed = patch_card();
    failed.state = ToolState::Failed;
    failed.duration = None;
    failed.output = vec![
        "tool invocation is invalid".into(),
        "no hunk matched".into(),
    ];
    let body = card(failed.clone(), fold());
    assert_eq!(body.len(), 1, "folded, a failure is one row: {body:?}");
    assert!(body[0].starts_with("✗ apply_patch app.py"), "{body:?}");
    assert!(body[0].ends_with("failed"), "{body:?}");
    assert!(!body[0].contains("+1"), "{body:?}");
    let open = card(failed, expanded()).join("\n");
    assert!(open.contains("tool invocation is invalid"), "{open}");
}

#[test]
fn a_completed_tool_with_a_failed_file_result_shows_the_result_error() {
    let mut call = patch_card();
    call.result_error = Some("No matching file".into());
    call.output = vec!["No matching file".into()];
    let block = Block::Tool(Box::new(call));
    let collapsed = render(&block, styles(), 70, fold());
    let rows = text(&collapsed);
    assert_eq!(rows.len(), 1, "the reason waits in the card: {rows:?}");
    assert!(!rows[0].contains("+1"), "failed changes are not applied");
    assert!(rows[0].starts_with("✗"), "{rows:?}");
    let expanded = text(&render(&block, styles(), 70, expanded())).join("\n");
    assert!(expanded.contains("No matching file"), "{expanded}");
    assert!(
        !expanded
            .lines()
            .any(|row| row == "  ▎ +    \"\"\"Greet.\"\"\"")
    );
    assert!(matches!(block, Block::Tool(call) if call.state == ToolState::Succeeded));
}

#[test]
fn a_bash_card_shows_the_command_that_ran_not_the_summary() {
    let mut bash = call();
    bash.set_arguments(&serde_json::json!({
        "command":"\ngit diff -- README.md && git diff --check\necho done"
    }));
    bash.detail = "git diff --check && git diff --".into();
    assert!(
        card(bash, fold())[0].starts_with("✓ bash   git diff -- README.md && git diff --check"),
        "the first command line, not the summary"
    );
}

#[test]
fn narrow_widths_never_overflow() {
    let mut open = call();
    open.expanded = Some(true);
    for block in [
        Block::User {
            text: "a very long word without any break opportunity at all".into(),
            kind: UserKind::Prompt,
            at: None,
            expanded: None,
        },
        assistant(
            "```rust\nfn main() { println!(\"wide code\"); }\n```",
            "one\ntwo\nthree\nfour",
            false,
        ),
        Block::Tool(Box::new(call())),
        Block::Tool(Box::new(open)),
        compaction_block(Some("summary")),
        ended(TurnOutcome::Failed, 0),
    ] {
        for width in 3..12 {
            for line in render(&block, styles(), width, fold()) {
                assert!(
                    crate::wrap::width(&line.to_string()) <= width as usize,
                    "{:?} at width {width}: {line:?}",
                    block.turn_id()
                );
            }
        }
    }
}

#[test]
fn turn_end_lines_preserve_native_tool_rounds() {
    assert_eq!(
        turn_end_line(
            &TurnOutcome::Failed,
            Some(Duration::from_millis(20)),
            1,
            0,
            None,
        ),
        "failed · 0.0s"
    );
    assert_eq!(
        turn_end_line(
            &TurnOutcome::Completed,
            Some(Duration::from_secs(5)),
            1,
            1,
            ChangeSummary::new(1),
        ),
        "completed in 5.0s · 1 request · 1 tool round · 1 file write"
    );
    assert_eq!(
        turn_end_line(&TurnOutcome::Completed, None, 8, 7, None),
        "completed · 8 requests · 7 tool rounds"
    );
    assert_eq!(
        turn_end_line(&TurnOutcome::Completed, None, 0, 0, None),
        "completed"
    );
    assert_eq!(format_duration(Duration::from_secs(187)), "3m07s");
}

#[test]
fn a_partial_response_is_visible_and_its_label_is_excluded_from_copy() {
    let mut block = assistant("retained text", "", false);
    if let Block::Assistant { partial, .. } = &mut block {
        *partial = true;
    }
    let lines = render(&block, styles(), 60, fold());
    assert!(
        text(&lines)
            .iter()
            .any(|line| line.contains("Partial model response"))
    );
    assert!(content_cells(lines.last().unwrap()).is_empty());
    for width in 3..20 {
        assert!(
            render(&block, styles(), width, fold())
                .iter()
                .all(|line| { crate::wrap::width(&line.to_string()) <= width as usize })
        );
    }
}

#[test]
fn expanded_tools_show_complete_arguments_and_delegated_session_identity() {
    let mut call = call();
    // A tool whose input is not already its subject or body shows its JSON.
    call.name = "fetch".into();
    call.set_arguments(&serde_json::json!({"command":"cargo test", "timeout_ms":30000}));
    call.delegations.push(
        serde_json::from_value(serde_json::json!({
            "parent":{"agent_id":"00000000000000000002","session_id":"00000000000000000003"},
            "origin":{"turn_id":call.key.turn_id(),"tool_call_id":call.key.tool_call_id()},
            "child":{"agent_id":"00000000000000000002","session_id":"00000000000000000003"},
            "task_message_id":"00000000000000000004",
            "outcome":null
        }))
        .unwrap(),
    );
    let block = Block::Tool(Box::new(call));
    let rendered = text(&render(&block, styles(), 80, expanded())).join("\n");
    assert!(rendered.contains("\"timeout_ms\": 30000"), "{rendered}");
    assert!(
        rendered.contains("Child Agent: 00000000000000000002"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Child Session: 00000000000000000003"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Task Message: 00000000000000000004"),
        "{rendered}"
    );
    for width in 3..20 {
        assert!(
            render(&block, styles(), width, expanded())
                .iter()
                .all(|line| { crate::wrap::width(&line.to_string()) <= width as usize })
        );
    }
}

#[test]
fn long_tool_result_errors_wrap_instead_of_truncating_to_one_line() {
    let mut call = call();
    call.name = "agent".into();
    call.state = ToolState::Failed;
    call.output.clear();
    call.result_error = Some(
        "cannot create session: target agent configuration rejected because workspace path does not match allowed root".into(),
    );
    let rows = text(&render(
        &Block::Tool(Box::new(call)),
        styles(),
        48,
        expanded(),
    ));
    let joined = rows.join("\n");
    assert!(joined.contains("cannot create session:"), "{joined}");
    assert!(joined.contains("allowed root"), "{joined}");
}

#[test]
fn cancelled_and_denied_tools_use_neutral_card_surface() {
    for state in [ToolState::Cancelled, ToolState::Denied] {
        let mut call = call();
        call.state = state;
        let rows = render(&Block::Tool(Box::new(call)), styles(), 60, expanded());
        let surface_bg = rows[1].spans.last().unwrap().style.bg;
        assert_eq!(surface_bg, styles().card().bg);
        assert_ne!(surface_bg, styles().card_failure().bg);
    }
}

#[test]
fn worked_hides_latest_step_and_folds_final_thinking_while_working_shows_latest() {
    let mut summary = GroupSummary {
        live: true,
        started_at: sent("2026-10-20T21:38:05Z"),
        tools: 2,
        latest: Some((StepKind::Running, "bash sleep 1".into())),
        ..GroupSummary::default()
    };
    let working = Grouping::Head {
        turn: turn_id(),
        segment: 0,
        summary: Box::new(summary.clone()),
        open: false,
    };
    let working_rows = text(&render_with(
        &Block::Tool(Box::new(call())),
        &working,
        styles(),
        70,
        fold(),
    ));
    assert_eq!(working_rows.len(), 2, "{working_rows:?}");
    assert!(
        working_rows[0].contains("Working · 21:38:05 · 2 tools"),
        "{working_rows:?}"
    );
    assert!(working_rows[1].contains("bash sleep 1"), "{working_rows:?}");

    summary.live = false;
    let worked = Grouping::Head {
        turn: turn_id(),
        segment: 0,
        summary: Box::new(summary),
        open: false,
    };
    let worked_rows = text(&render_with(
        &Block::Tool(Box::new(call())),
        &worked,
        styles(),
        70,
        fold(),
    ));
    assert_eq!(
        worked_rows.len(),
        1,
        "closed Worked shows only its summary: {worked_rows:?}"
    );
    assert!(
        worked_rows[0].contains("Worked · 21:38:05 · 2 tools"),
        "{worked_rows:?}"
    );

    let final_reply = assistant(
        "Final answer text.",
        "Compiling weather citations\nDone",
        false,
    );
    let closed_tail = text(&render_with(
        &final_reply,
        &Grouping::Tail {
            turn: turn_id(),
            segment: 0,
            summary: None,
            open: false,
        },
        styles(),
        70,
        fold(),
    ));
    assert_eq!(
        closed_tail,
        ["  Final answer text."],
        "closed Worked keeps final thinking folded"
    );
    let open_tail = text(&render_with(
        &final_reply,
        &Grouping::Tail {
            turn: turn_id(),
            segment: 0,
            summary: None,
            open: true,
        },
        styles(),
        70,
        fold(),
    ));
    assert!(
        open_tail[0].contains("∴ Compiling weather citations  +1"),
        "{open_tail:?}"
    );
    assert!(
        open_tail.iter().any(|row| row == "  Final answer text."),
        "{open_tail:?}"
    );
}

#[test]
fn group_rows_show_cumulative_run_usage_and_waiting_on_tasks() {
    let mut summary = GroupSummary {
        live: true,
        tools: 2,
        waiting_on_tasks: true,
        ..GroupSummary::default()
    };
    let row = |summary: &GroupSummary| group_row(summary, false, styles(), 90);
    assert_eq!(row(&summary).to_string(), "▸ Waiting on tasks · 2 tools");

    summary.waiting_on_tasks = false;
    summary.run_usage = Some(RunUsage {
        prompt: Some(12_000),
        generated: Some(180),
        cache_read: None,
        provider_total: None,
        ..RunUsage::default()
    });
    assert_eq!(row(&summary).to_string(), "▸ Working · 2 tools · ↑12k ↓180");

    summary.live = false;
    summary.run_usage = Some(RunUsage {
        prompt: Some(26_800),
        generated: Some(520),
        cache_read: Some(23_400),
        provider_total: None,
        ..RunUsage::default()
    });
    let worked = row(&summary);
    assert_eq!(
        worked.to_string(),
        "▸ Worked · 2 tools · ↑26.8k ↓520 · cache 87.3%"
    );
    assert_eq!(worked.spans.last().unwrap().style, styles().success());

    summary.run_usage = Some(RunUsage {
        prompt: Some(26_800),
        generated: Some(520),
        cache_read: Some(23_400),
        prompt_incomplete: true,
        cache_read_incomplete: true,
        ..RunUsage::default()
    });
    assert_eq!(
        row(&summary).to_string(),
        "▸ Worked · 2 tools · ↑26.8k+ ↓520"
    );

    summary.run_usage = None;
    assert_eq!(row(&summary).to_string(), "▸ Worked · 2 tools");
}

#[test]
fn compaction_metrics_fit_on_one_line_at_45_columns() {
    let mut block = compaction_block(Some("kept the plan"));
    let Block::Compaction { context_tokens, .. } = &mut block else {
        unreachable!()
    };
    *context_tokens = Some(minicore_host_protocol::CompactionContextTokens {
        before_tokens: 128_000,
        after_tokens: 42_000,
    });
    for width in [45, 90] {
        let rows = render(&block, styles(), width, fold());
        assert_eq!(rows.len(), 1);
        let row = rows[0].to_string();
        assert!(
            row.contains("177 items · 190 positions · 42k −67.2%"),
            "{row}"
        );
        assert!(!row.contains("ctrl+o"), "{row}");
    }
}

#[test]
fn failed_tool_cards_wrap_errors_and_flag_signal_or_timeout_bash_runs() {
    use minicore_host_core::local_tools::CommandStatus;

    let mut killed = ToolCall::new(
        minicore_host_protocol::ToolCallRef {
            turn_id: turn_id(),
            tool_call_id: "call_killed".parse().unwrap(),
        },
        "bash",
    );
    killed.state = ToolState::Succeeded;
    killed.command_status = Some(CommandStatus::Exited);
    killed.signal = Some(9);
    let killed_rows = text(&render(
        &Block::Tool(Box::new(killed)),
        styles(),
        80,
        fold(),
    ));
    assert!(killed_rows[0].contains("✗"), "{killed_rows:?}");
    assert!(killed_rows[0].contains("signal 9"), "{killed_rows:?}");

    let mut timed = ToolCall::new(
        minicore_host_protocol::ToolCallRef {
            turn_id: turn_id(),
            tool_call_id: "call_timed".parse().unwrap(),
        },
        "bash",
    );
    timed.state = ToolState::Failed;
    timed.command_status = Some(CommandStatus::TimedOut);
    let timed_rows = text(&render(&Block::Tool(Box::new(timed)), styles(), 80, fold()));
    assert!(timed_rows[0].contains("✗"), "{timed_rows:?}");
    assert!(timed_rows[0].contains("timed out"), "{timed_rows:?}");

    let mut long_err = ToolCall::new(
        minicore_host_protocol::ToolCallRef {
            turn_id: turn_id(),
            tool_call_id: "call_err".parse().unwrap(),
        },
        "edit",
    );
    long_err.state = ToolState::Failed;
    let tail_token = "END_OF_LONG_TOOL_ERROR_MARKER";
    long_err.result_error = Some(format!(
        "Target text did not match the file after checking the requested range; {tail_token}"
    ));
    long_err.output = vec![format!(
        "Target text did not match the file after checking the requested range; {tail_token} (not_found)"
    )];
    let expanded = text(&render(
        &Block::Tool(Box::new(long_err)),
        styles(),
        52,
        Fold {
            expanded: true,
            ..fold()
        },
    ));
    let joined = expanded.join("\n");
    assert!(joined.contains(tail_token), "{joined}");
}

#[test]
fn interrupted_web_search_renders_neutral_incomplete_status_without_live_dot() {
    use crate::transcript::{WebSearchKey, WebSearchStep};
    use minicore_host_runtime::model::{WebSearchCall, WebSearchPhase};

    let ts = sent("2026-10-20T21:38:00Z").unwrap();
    let key = WebSearchKey {
        request: RequestKey::response(turn_id(), 0),
        id: "ws_1".into(),
    };
    let mut step = WebSearchStep::new_live(key.clone(), WebSearchPhase::Searching, None, ts);
    assert!(step.settle_interrupted());
    assert!(!step.is_live());
    assert_eq!(
        step.phases.last().map(|entry| entry.phase),
        Some(WebSearchPhase::Incomplete)
    );

    let lines = render(&Block::WebSearch(Box::new(step)), styles(), 80, expanded());
    let rows = text(&lines);
    assert!(
        rows.iter().any(|row| row.contains("⊘ incomplete")),
        "{rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("Web search incomplete")),
        "{rows:?}"
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.contains("Provider returned an incomplete web search")),
        "{rows:?}"
    );
    let progress = lines
        .iter()
        .find(|line| line.to_string().contains("Progress"))
        .expect("progress row");
    let progress_text = progress.to_string();
    assert!(progress_text.contains("→ ⊘ incomplete"), "{progress_text}");
    assert!(!progress_text.contains('●'), "{progress_text}");
    assert!(!progress_text.contains('…'), "{progress_text}");
    let incomplete_glyph = progress
        .spans
        .iter()
        .find(|span| span.content.contains('⊘'))
        .expect("incomplete glyph span");
    assert_eq!(incomplete_glyph.style.fg, styles().meta().fg);

    // History-only searching step settled without live timing omits Progress
    // and keeps duration unset.
    let call = WebSearchCall::new("ws_hist", WebSearchPhase::Searching, None).unwrap();
    let mut hist = WebSearchStep::from_history(key, &call, ts);
    assert!(hist.settle_interrupted());
    assert!(hist.phases.is_empty());
    assert!(hist.duration.is_none());
    let hist_rows = text(&render(
        &Block::WebSearch(Box::new(hist)),
        styles(),
        80,
        expanded(),
    ));
    assert!(!hist_rows.iter().any(|row| row.contains("Progress")));
    assert!(
        hist_rows
            .iter()
            .any(|row| row.contains("Web search incomplete")),
        "{hist_rows:?}"
    );
}
