use std::sync::Arc;

use minicore_host_core::HistoryRecordData;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::json;

use super::{RenderState, highlight, inner};
use crate::app::selection;
use crate::transcript::layout::{Fold, Layout, Viewport};
use crate::transcript::{Block, Grouping, RequestKey, Transcript};
use crate::ui::blocks;
use crate::ui::theme::{Palette, Styles};

fn reversed(style: Style) -> bool {
    style.add_modifier.contains(Modifier::REVERSED)
}

fn text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn assistant(index: u64, text: &str, reasoning: &str, streaming: bool) -> Block {
    Block::Assistant {
        key: RequestKey::response("00000000000000000001".parse().unwrap(), index),
        reasoning: reasoning.into(),
        text: text.into(),
        streaming,
        partial: false,
        expanded: None,
    }
}

fn tool_history() -> Vec<HistoryRecordData> {
    let mut records = Vec::new();
    for (index, name) in ["alpha", "beta", "gamma"].into_iter().enumerate() {
        let mut content = vec![json!({"type":"tool_call","data":{
            "tool_call_id":name,"name":name,"arguments":{},"call_index":0
        }})];
        if index == 2 {
            content.insert(
                0,
                json!({"type":"reasoning","data":{
                    "text":"First step\nSecond step\nThird step\nLast step"
                }}),
            );
        }
        let common = json!({
            "recorded_at":"2026-11-15T10:00:00Z",
            "turn_id":"00000000000000000001","response_index":index
        });
        for (position, item) in [
            (
                index * 2,
                json!({"kind":"assistant","response":{
                    "content":content,"finish_reason":"tool_calls","usage":{}
                }}),
            ),
            (
                index * 2 + 1,
                json!({"kind":"tool_result","tool_call_id":name,
                    "name":name,"result":{"outcome":"success","output":{
                        "content":format!("{name}-before\n\n\n{name}-after")
                    }}
                }),
            ),
        ] {
            let mut record = common.clone();
            record["position"] = json!(position);
            record
                .as_object_mut()
                .unwrap()
                .extend(item.as_object().unwrap().clone());
            records.push(serde_json::from_value(record).unwrap());
        }
    }
    records
}

fn prepare_layout(
    layout: &mut Layout<RenderState>,
    transcript: &Transcript,
    width: u16,
    fold: Fold,
) -> Vec<Line<'static>> {
    let styles = Styles::of(Palette::dark());
    let blocks = transcript.blocks();
    layout.state.prepare((width, styles), blocks);
    let mut render = |state: &mut RenderState, index: usize, _: &Block| {
        state.render_at(transcript, index, (width, fold, styles))
    };
    layout.prepare(transcript, width, fold, &mut render);
    while layout.settle(transcript, 0, 1000, &mut render) {}
    layout.viewport = Viewport {
        top: 0,
        height: layout.total_rows(),
        width,
        origin: (0, 0),
        scrollbar_x: width.saturating_sub(1),
    };
    layout
        .visible(0, layout.total_rows())
        .into_iter()
        .cloned()
        .collect()
}

#[test]
fn banner_fits_narrow_cells_and_excludes_chrome_from_copy() {
    let path = std::path::Path::new("/long directory/工作区/示例项目");
    for width in 0..=60 {
        let rows = super::welcome::header(Styles::of(Palette::dark()), width, Some(path));
        assert_eq!(rows.len(), 5);
        for row in &rows {
            assert!(row.width() <= usize::from(width), "{width}: {row}");
            assert!(crate::ui::rails::content_cells(row).is_empty());
        }
        if width >= 20 {
            assert!(rows[2].to_string().ends_with("示例项目"));
        }
    }
}

#[test]
fn empty_assistants_stay_invisible_at_narrow_and_normal_widths() {
    let styles = Styles::of(Palette::dark());
    for width in (0..=10).chain([60]) {
        for blank in ["", " \n\t"] {
            for streaming in [true, false] {
                let block = assistant(0, blank, blank, streaming);
                let mut state = RenderState::default();
                let rows = state.render(&block, &Grouping::None, (width, Fold::default(), styles));
                assert_eq!(
                    rows.iter_from(0).count(),
                    0,
                    "width {width}, streaming {streaming}"
                );
            }
        }
        let mut partial = assistant(0, "", "", false);
        if let Block::Assistant { partial, .. } = &mut partial {
            *partial = true;
        }
        assert!(!blocks::render(&partial, styles, width, Fold::default()).is_empty());
    }
}

#[test]
fn native_tool_only_responses_keep_one_gap_during_streaming_and_history_reload() {
    let records = tool_history();
    for width in [24, 72] {
        for (expanded, show_reasoning) in
            [(false, true), (true, true), (false, false), (true, false)]
        {
            let fold = Fold {
                expanded,
                groups_expanded: expanded,
                show_reasoning,
            };
            let canonical = Transcript::from_history(&records);
            let mut live = Transcript::default();
            for block in canonical.blocks() {
                let mut block = block.clone();
                if let Block::Assistant { streaming, .. } = &mut block {
                    *streaming = true;
                }
                live.push(block);
            }
            // The app folds a live run as it goes.
            live.regroup(&"00000000000000000001".parse().unwrap());
            let mut layout = Layout::<RenderState>::default();
            let streamed = prepare_layout(&mut layout, &live, width, fold);
            live.install_history_records(&records);
            let finalized = prepare_layout(&mut layout, &live, width, fold);
            assert_eq!(streamed, finalized, "width {width}, fold {fold:?}");
            let mut reloaded = Transcript::from_history(&records);
            let mut reload_layout = Layout::<RenderState>::default();
            assert_eq!(
                finalized,
                prepare_layout(&mut reload_layout, &reloaded, width, fold)
            );
            for index in 0..3 {
                let key = RequestKey::response("00000000000000000001".parse().unwrap(), index);
                assert!(live.has_canonical_response(&key));
                assert!(reloaded.has_canonical_response(&key));
            }
            assert_eq!(live.len(), 6, "empty canonical identities remain installed");

            let mut next = 0;
            for (index, block) in live.blocks().iter().enumerate() {
                let body = blocks::render_with(
                    block,
                    live.grouping(index),
                    Styles::of(Palette::dark()),
                    width,
                    fold,
                );
                if body.is_empty() {
                    continue;
                }
                if next > 0 {
                    assert_eq!(
                        finalized[next].to_string(),
                        "",
                        "one separator before block {index}"
                    );
                    assert_eq!(layout.hit(2, next as u16), None);
                    next += 1;
                }
                assert_eq!(&finalized[next..next + body.len()], body.as_slice());
                for offset in 0..body.len() {
                    assert_eq!(layout.hit(2, (next + offset) as u16), Some((index, offset)));
                    let (anchor, row) = layout.anchor(next + offset);
                    assert_eq!(layout.anchor_row(anchor, row), next + offset);
                }
                next += body.len();
            }
            assert_eq!(next, finalized.len(), "no trailing separator");
            let copied = selection::text(
                |row| {
                    layout
                        .doc_line(row)
                        .map(|line| (line.to_string(), super::super::rails::content_cells(line)))
                },
                layout.viewport.width,
                selection::Drag {
                    from: selection::Point { col: 0, row: 0 },
                    to: selection::Point {
                        col: width - 1,
                        row: next - 1,
                    },
                },
            );
            // A closed run shows only its newest step.
            assert_eq!(
                copied.contains("alpha") && copied.contains("beta"),
                expanded,
                "{copied:?}"
            );
            assert!(copied.contains("gamma"), "{copied:?}");
            assert!(
                !copied.contains('▎')
                    && !copied.contains("Thinking...")
                    && !copied.contains("to expand")
            );
            assert_eq!(
                copied.contains("Last step"),
                show_reasoning && expanded,
                "{fold:?} {width}: {copied:?}"
            );

            let rendered = reload_layout.stats.blocks_rendered;
            reloaded.install_history_records(&records);
            assert_eq!(
                prepare_layout(&mut reload_layout, &reloaded, width, fold),
                finalized
            );
            assert_eq!(
                reload_layout.stats.blocks_rendered, rendered,
                "unchanged history reuses rows"
            );
        }
    }
}

#[test]
fn layout_preserves_blank_lines_inside_tool_output_and_fenced_code() {
    let mut transcript = Transcript::from_history(&tool_history());
    transcript.push(assistant(3, "", "", false));
    transcript.push(assistant(
        4,
        "```text\ncode-before\n\n\ncode-after\n```",
        "",
        false,
    ));
    let rows = prepare_layout(
        &mut Layout::default(),
        &transcript,
        72,
        Fold {
            expanded: true,
            groups_expanded: true,
            show_reasoning: true,
        },
    );
    for name in ["alpha", "code"] {
        let before = rows
            .iter()
            .position(|line| line.to_string().contains(&format!("{name}-before")))
            .unwrap();
        let after = rows
            .iter()
            .position(|line| line.to_string().contains(&format!("{name}-after")))
            .unwrap();
        assert_eq!(after - before, 3, "two content blank lines in {name}");
    }
}

#[test]
fn a_stream_follows_its_request_when_the_blocks_around_it_move() {
    let live = |request_index, text: &str| Block::Assistant {
        key: RequestKey::response("00000000000000000001".parse().unwrap(), request_index),
        reasoning: String::new(),
        text: text.into(),
        streaming: true,
        partial: false,
        expanded: None,
    };
    let fold = Fold {
        expanded: false,
        groups_expanded: false,
        show_reasoning: true,
    };
    let key = (60, fold, Styles::of(Palette::dark()));
    let first = live(0, "one\n\ntwo is long enough to leave a prefix\n\nthree");
    let second = live(1, "beta");
    let mut state = RenderState::default();
    state.prepare((key.0, key.2), &[first.clone(), second.clone()]);
    state.render(&first, &Grouping::None, key);
    state.render(&second, &Grouping::None, key);
    state.prepare((key.0, key.2), std::slice::from_ref(&second));
    let rendered = state.render(&second, &Grouping::None, key);
    let rows: Vec<String> = rendered.iter_from(0).map(Line::to_string).collect();
    let want: Vec<String> = blocks::render(&second, key.2, 60, fold)
        .iter()
        .map(Line::to_string)
        .collect();
    assert_eq!(rows, want);
}

#[test]
fn folding_keeps_streamed_markdown_and_matches_a_full_render() {
    let request = RequestKey::response("00000000000000000001".parse().unwrap(), 0);
    let block = Block::Assistant {
        key: request.clone(),
        reasoning: "# Plan\n\nFirst step\nSecond step\nThird step\nFourth step".into(),
        text: "Stable **paragraph**.\n\nA changing tail.".into(),
        streaming: true,
        partial: false,
        expanded: None,
    };
    let styles = Styles::of(Palette::dark());
    for shape in 0..3 {
        let mut transcript = Transcript::default();
        if shape == 2 {
            transcript.push(Transcript::from_history(&tool_history()).blocks()[1].clone());
        }
        transcript.push(block.clone());
        let index = transcript.len() - 1;
        if shape != 0 {
            transcript.regroup(request.turn_id().unwrap());
        }
        let block = &transcript.blocks()[index];
        let grouping = transcript.grouping(index);
        for width in [8, 24, 60] {
            let mut state = RenderState::default();
            state.prepare((width, styles), transcript.blocks());
            // The first delta can turn an ungrouped response into a member.
            state.render(block, &Grouping::None, (width, Fold::default(), styles));
            let (mut reply_prefix, mut reasoning_prefix) = (None, None);
            for (expanded, show_reasoning) in [
                (true, false),
                (true, true),
                (false, true),
                (false, false),
                (true, false),
                (true, true),
            ] {
                let fold = Fold {
                    expanded,
                    groups_expanded: expanded,
                    show_reasoning,
                };
                let rendered = state.render(block, grouping, (width, fold, styles));
                let expected = blocks::render_with(block, grouping, styles, width, fold);
                assert_eq!(
                    rendered.iter_from(0).collect::<Vec<_>>(),
                    expected.iter().collect::<Vec<_>>(),
                    "shape {shape}, width {width}, fold {fold:?}"
                );
                let stream = state.streams.get_mut(&request).expect("seeded stream");
                let reply = &stream.text.rows(&styles)[0];
                assert!(Arc::ptr_eq(
                    reply_prefix.get_or_insert_with(|| reply.clone()),
                    reply
                ));
                let reasoning = stream.reasoning.rows(&styles).first();
                if let Some(prefix) = &reasoning_prefix {
                    assert!(reasoning.is_some_and(|chunk| Arc::ptr_eq(prefix, chunk)));
                } else if show_reasoning && (shape == 0 || expanded && width >= 24) {
                    reasoning_prefix = Some(reasoning.expect("visible streamed reasoning").clone());
                } else {
                    // Hidden reasoning and the narrow grouped fallback do
                    // not warm a stream's reasoning cache.
                    assert!(reasoning.is_none());
                }
            }
        }
    }
}

#[test]
fn folded_thinking_returns_to_the_start_on_reply_and_history_reload() {
    let fold = Fold {
        groups_expanded: true,
        show_reasoning: true,
        expanded: false,
    };
    let preview = |rows: &[Line<'static>]| {
        rows.iter()
            .map(Line::to_string)
            .find(|line| line.contains('∴'))
            .expect("folded thinking")
    };
    let mut transcript = Transcript::default();
    let block = assistant(0, "", "First step\nLast step", true);
    let turn = block.turn_id().unwrap().clone();
    transcript.push(block);
    transcript.regroup(&turn);
    let mut layout = Layout::default();
    let thinking = prepare_layout(&mut layout, &transcript, 60, fold);
    assert_eq!(preview(&thinking).trim(), "∴ Last step  +1");

    if let Some(Block::Assistant { text, .. }) = transcript.block_mut(0) {
        text.push_str("Answer");
    }
    transcript.regroup(&turn);
    let replying = prepare_layout(&mut layout, &transcript, 60, fold);
    assert_eq!(preview(&replying).trim(), "∴ First step  +1");
    assert!(replying.last().unwrap().to_string().contains("Answer"));

    let history = Transcript::from_history(&tool_history());
    let restored = prepare_layout(&mut Layout::default(), &history, 60, fold);
    assert_eq!(preview(&restored).trim(), "∴ First step  +3");
}

#[test]
fn history_result_renders_the_native_failure_and_member_over_conflicting_xml() {
    let child = json!({"agent_id":"00000000000000000002","session_id":"00000000000000000003"});
    let record = serde_json::from_value(json!({
        "position":0, "recorded_at":"2026-11-15T10:00:00Z", "kind":"user",
        "turn_id":"00000000000000000001",
        "source":{"kind":"agent","source":child,"member":"sender","message_kind":"result"},
        "delegations":[{
            "parent":{"agent_id":"00000000000000000002","session_id":"00000000000000000004"},
            "origin":{"turn_id":"00000000000000000005","tool_call_id":"dispatch"},
            "child":child,"name":"worker","task_message_id":"00000000000000000006","outcome":"failed"
        }],
        "text":"<delegation-result member=\"other\" session=\"wrong\" outcome=\"completed\">\npartial answer\n</delegation-result>"
    }))
    .unwrap();
    let transcript = Transcript::from_history(&[record]);
    let summary = transcript.delegated_summary(0).unwrap();
    assert_eq!(summary.member, Some("worker"));
    assert_eq!(summary.session_id, "00000000000000000003");
    assert_eq!(summary.outcome, "failed");
    assert_eq!(summary.answer, Some("partial answer"));
    let fold = Fold {
        groups_expanded: true,
        ..Fold::default()
    };
    let rows = prepare_layout(&mut Layout::default(), &transcript, 100, fold);
    assert!(
        rows.iter()
            .map(text)
            .any(|row| row.contains("✗ ← From worker [final]") && row.contains("failed"))
    );
}

#[test]
fn live_preview_only_invalidates_a_closed_tool_head_including_after_settle() {
    let mut transcript = Transcript::default();
    transcript.push(Transcript::from_history(&tool_history()).blocks()[1].clone());
    let tail = assistant(1, "initial", "", true);
    let turn = tail.turn_id().unwrap().clone();
    let key = RequestKey::response(turn.clone(), 1);
    transcript.push(tail);
    transcript.regroup(&turn);
    let mut layout = Layout::default();
    let open = Fold {
        groups_expanded: true,
        expanded: true,
        ..Fold::default()
    };
    let closed = Fold {
        groups_expanded: false,
        ..open
    };
    let append = |transcript: &mut Transcript, delta: &str| {
        let Block::Assistant { text, .. } = transcript.assistant_mut(&key) else {
            unreachable!()
        };
        text.push_str(delta);
        assert!(transcript.refresh_stream_group(&key));
    };
    prepare_layout(&mut layout, &transcript, 80, open);
    let before = layout.stats.blocks_rendered;
    append(&mut transcript, " first");
    prepare_layout(&mut layout, &transcript, 80, open);
    assert_eq!(layout.stats.blocks_rendered, before + 1);
    let rows = prepare_layout(&mut layout, &transcript, 80, closed);
    assert!(text(&rows[1]).contains("initial first"));
    append(&mut transcript, " second");
    let rows = prepare_layout(&mut layout, &transcript, 80, closed);
    assert!(text(&rows[1]).contains("initial first second"));
}

#[test]
fn ctrl_t_hides_and_restores_the_live_thinking_preview_even_under_a_tool_head() {
    let mut transcript = Transcript::default();
    transcript.push(Transcript::from_history(&tool_history()).blocks()[1].clone());
    let tail = assistant(1, "", "private heading", true);
    let turn = tail.turn_id().unwrap().clone();
    transcript.push(tail);
    transcript.regroup(&turn);
    let mut layout = Layout::default();
    for show_reasoning in [true, false, true] {
        let fold = Fold {
            show_reasoning,
            ..Fold::default()
        };
        let rows = prepare_layout(&mut layout, &transcript, 60, fold);
        assert_eq!(rows.len(), 2);
        let preview = rows[1].to_string();
        assert_eq!(preview.contains("private heading"), show_reasoning);
        assert_eq!(preview.contains("Thinking..."), !show_reasoning);
    }
}

#[test]
fn hidden_reasoning_skips_layout_and_expanded_chunks_survive_tail_updates() {
    let key = RequestKey::response("00000000000000000001".parse().unwrap(), 0);
    let mut block = Block::Assistant {
        key: key.clone(),
        reasoning: "# Plan\n\nStable **reasoning**.\n\nNext step.".into(),
        text: String::new(),
        streaming: true,
        partial: false,
        expanded: None,
    };
    let styles = Styles::of(Palette::dark());
    let mut state = RenderState::default();
    let mut fold = Fold {
        expanded: true,
        groups_expanded: true,
        show_reasoning: false,
    };
    let hidden = state.render(&block, &Grouping::None, (60, fold, styles));
    assert!(
        hidden
            .iter_from(0)
            .any(|line| line.to_string().contains("Thinking..."))
    );
    assert!(
        state
            .streams
            .get_mut(&key)
            .unwrap()
            .reasoning
            .rows(&styles)
            .is_empty()
    );
    fold.show_reasoning = true;
    state.render(&block, &Grouping::None, (60, fold, styles));
    let first = state.streams[&key].thinking[0].1.clone();
    if let Block::Assistant { reasoning, .. } = &mut block {
        reasoning.push_str(" More details.");
    }
    let actual = state.render(&block, &Grouping::None, (60, fold, styles));
    assert!(Arc::ptr_eq(&first, &state.streams[&key].thinking[0].1));
    let expected = blocks::render(&block, styles, 60, fold);
    assert_eq!(
        actual.iter_from(0).collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
}

#[test]
fn a_selection_keeps_the_row_text_and_styles_only_its_cells() {
    let line = Line::from(vec![
        Span::raw("abcd"),
        Span::styled("efgh", Style::default().fg(Color::Red)),
    ]);
    let marked = highlight(&line, 2, 6);
    let parts: Vec<(&str, bool)> = marked
        .spans
        .iter()
        .map(|span| (span.content.as_ref(), reversed(span.style)))
        .collect();
    assert_eq!(text(&marked), "abcdefgh");
    assert_eq!(
        parts,
        vec![("ab", false), ("cd", true), ("ef", true), ("gh", false),],
        "only the dragged cells are reversed"
    );
    assert_eq!(
        marked.spans[2].style.fg,
        Some(Color::Red),
        "a selected span keeps its colours"
    );
    assert_eq!(marked.spans[3].style.fg, Some(Color::Red));
}

#[test]
fn a_selection_over_a_whole_row_styles_it_without_splitting() {
    let line = Line::raw("row");
    let marked = highlight(&line, 0, 3);
    assert_eq!(marked.spans.len(), 1);
    assert_eq!(marked.spans[0].content, "row");
    assert!(reversed(marked.spans[0].style));
}

#[test]
fn a_selection_never_splits_a_wide_character() {
    let line = Line::raw("日本");
    let marked = highlight(&line, 0, 2);
    assert_eq!(text(&marked), "日本");
    assert_eq!(marked.spans[0].content, "日");
    assert!(reversed(marked.spans[0].style));
    assert!(!reversed(marked.spans[1].style));
}

#[test]
fn the_gutter_is_one_column_when_there_is_room() {
    assert_eq!(inner(Rect::new(0, 2, 80, 10)), Rect::new(1, 2, 78, 10));
    assert_eq!(inner(Rect::new(0, 2, 19, 10)), Rect::new(1, 2, 18, 10));
    assert_eq!(inner(Rect::new(0, 0, 0, 10)).width, 0);
}

fn render_tick(
    transcript: &Transcript,
    width: u16,
    fold: Fold,
    elapsed: std::time::Duration,
) -> Vec<Line<'static>> {
    let styles = Styles::of(Palette::dark());
    let mut layout = Layout::<RenderState>::default();
    let base = prepare_layout(&mut layout, transcript, width, fold);
    let mut animated: Vec<std::borrow::Cow<'_, Line<'static>>> =
        base.iter().map(std::borrow::Cow::Borrowed).collect();
    super::animate_live_steps(&mut animated, transcript, &layout, fold, styles, elapsed);
    animated
        .into_iter()
        .map(std::borrow::Cow::into_owned)
        .collect()
}

#[test]
fn settled_thinking_stays_static_across_ticks_while_live_thinking_pulses() {
    use minicore_host_protocol::{TurnId, TurnOutcome};
    use std::collections::HashMap;
    use std::time::Duration;

    let styles = Styles::of(Palette::dark());
    let tick0 = Duration::from_millis(0);
    let tick1 = Duration::from_millis(80);
    let p0 = format!("{} ", super::super::status::pulse(tick0));
    let p1 = format!("{} ", super::super::status::pulse(tick1));
    assert_ne!(p0, p1);

    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let folded_group = Fold {
        expanded: false,
        groups_expanded: false,
        show_reasoning: true,
    };
    let open_group = Fold {
        expanded: false,
        groups_expanded: true,
        show_reasoning: true,
    };
    fn static_glyph<'a>(rows: &'a [Line<'static>], snippet: &str) -> &'a Span<'static> {
        rows.iter()
            .find(|line| text(line).contains(snippet))
            .and_then(|line| line.spans.iter().find(|span| span.content == "∴ "))
            .expect("static thinking glyph span")
    }

    // Cancelled turn with thinking and partial text settled into Worked.
    let mut settled_partial = Transcript::default();
    settled_partial.push(assistant(0, "partial reply", "settled plan", true));
    settled_partial.push(Block::TurnEnd {
        turn_id: turn.clone(),
        outcome: TurnOutcome::Cancelled,
        finished_at: None,
        reason: None,
        fault_code: None,
        duration: None,
        requests: 1,
        tool_rounds: 0,
        changes: None,
    });
    let changed = settled_partial.settle_turns_streams(&HashMap::from([(
        turn.clone(),
        Some(TurnOutcome::Cancelled),
    )]));
    assert!(changed.contains(&turn));
    settled_partial.regroup_turns(changed);

    let closed0 = render_tick(&settled_partial, 80, folded_group, tick0);
    let closed1 = render_tick(&settled_partial, 80, folded_group, tick1);
    assert_eq!(closed0, closed1);
    let closed_text: Vec<String> = closed0.iter().map(text).collect();
    assert!(closed_text.iter().any(|row| row.contains("Worked")));
    assert!(closed_text.iter().any(|row| row.contains("partial reply")));
    assert!(
        closed_text
            .iter()
            .any(|row| row.contains("Partial model response"))
    );
    assert!(
        !closed_text
            .iter()
            .any(|row| row.contains(&p0) || row.contains(&p1))
    );

    let open0 = render_tick(&settled_partial, 80, open_group, tick0);
    let open1 = render_tick(&settled_partial, 80, open_group, tick1);
    assert_eq!(open0, open1);
    assert_eq!(
        static_glyph(&open0, "settled plan").style.fg,
        styles.meta().fg
    );
    assert!(
        !open0
            .iter()
            .map(text)
            .any(|row| row.contains(&p0) || row.contains(&p1))
    );

    // Cancelled thinking-only turn without TurnEnd still renders static `∴`
    // in both folded Working preview and expanded group views.
    let mut settled_thinking = Transcript::default();
    settled_thinking.push(assistant(0, "", "interrupted plan", true));
    let changed = settled_thinking.settle_turns_streams(&HashMap::from([(
        turn.clone(),
        Some(TurnOutcome::Cancelled),
    )]));
    settled_thinking.regroup_turns(changed);

    for fold in [folded_group, open_group] {
        let rows0 = render_tick(&settled_thinking, 80, fold, tick0);
        let rows1 = render_tick(&settled_thinking, 80, fold, tick1);
        assert_eq!(rows0, rows1, "fold {fold:?}");
        assert_eq!(
            static_glyph(&rows0, "interrupted plan").style.fg,
            styles.meta().fg
        );
        assert!(
            !rows0
                .iter()
                .map(text)
                .any(|row| row.contains(&p0) || row.contains(&p1))
        );
    }

    // Active streaming thinking continues pulsing across ticks in both views.
    let mut live = Transcript::default();
    live.push(assistant(0, "", "active plan", true));
    live.regroup(&turn);

    for fold in [folded_group, open_group] {
        let rows0 = render_tick(&live, 80, fold, tick0);
        let rows1 = render_tick(&live, 80, fold, tick1);
        assert_ne!(rows0, rows1, "fold {fold:?}");
        let pulse0 = rows0
            .iter()
            .find(|line| text(line).contains(&format!("{p0}active plan")))
            .and_then(|line| line.spans.iter().find(|span| span.content == p0.as_str()))
            .expect("tick0 pulse span");
        let pulse1 = rows1
            .iter()
            .find(|line| text(line).contains(&format!("{p1}active plan")))
            .and_then(|line| line.spans.iter().find(|span| span.content == p1.as_str()))
            .expect("tick1 pulse span");
        assert_eq!(pulse0.style.fg, styles.accent().fg);
        assert_eq!(pulse1.style.fg, styles.accent().fg);
    }
}

#[test]
fn settled_interrupted_web_search_renders_static_incomplete_in_expanded_worked_group() {
    use crate::transcript::WebSearchKey;
    use minicore_host_protocol::{Timestamp, TurnId, TurnOutcome};
    use minicore_host_runtime::model::WebSearchPhase;
    use std::collections::HashMap;
    use std::time::Duration;

    let styles = Styles::of(Palette::dark());
    let tick0 = Duration::from_millis(0);
    let tick1 = Duration::from_millis(80);
    let p0 = super::super::status::pulse(tick0);
    let p1 = super::super::status::pulse(tick1);
    let turn: TurnId = "00000000000000000001".parse().unwrap();
    let ts: Timestamp = serde_json::from_value(json!("2026-10-20T21:38:00Z")).unwrap();

    let mut transcript = Transcript::default();
    // Pair the search with a reasoning step so the finished turn folds into Worked.
    transcript.push(assistant(0, "", "checking docs", true));
    transcript.upsert_web_search(
        WebSearchKey {
            request: RequestKey::response(turn.clone(), 0),
            id: "ws_1".into(),
        },
        WebSearchPhase::Searching,
        None,
        ts,
    );
    transcript.push(Block::TurnEnd {
        turn_id: turn.clone(),
        outcome: TurnOutcome::Cancelled,
        finished_at: None,
        reason: None,
        fault_code: None,
        duration: None,
        requests: 1,
        tool_rounds: 0,
        changes: None,
    });
    let changed = transcript.settle_turns_streams(&HashMap::from([(
        turn.clone(),
        Some(TurnOutcome::Cancelled),
    )]));
    assert!(changed.contains(&turn));
    transcript.regroup_turns(changed);

    let Block::WebSearch(step) = &transcript.blocks()[0] else {
        panic!("expected web search block");
    };
    assert_eq!(step.phase, WebSearchPhase::Incomplete);
    assert!(!step.is_live());
    assert_eq!(
        step.phases.last().map(|entry| entry.phase),
        Some(WebSearchPhase::Incomplete)
    );
    assert!(matches!(
        transcript.grouping(0),
        Grouping::Head { summary, .. } if !summary.live
    ));

    let fold = Fold {
        expanded: true,
        groups_expanded: true,
        show_reasoning: true,
    };
    let rows0 = render_tick(&transcript, 80, fold, tick0);
    let rows1 = render_tick(&transcript, 80, fold, tick1);
    assert_eq!(rows0, rows1);

    let lines: Vec<String> = rows0.iter().map(text).collect();
    assert!(lines.iter().any(|row| row.contains("Worked")), "{lines:?}");
    assert!(
        lines.iter().any(|row| row.contains("⊘ incomplete")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|row| row.contains("Web search incomplete")),
        "{lines:?}"
    );
    assert!(
        !lines
            .iter()
            .any(|row| row.contains("Provider returned an incomplete web search")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|row| row.contains('●')
            || row.contains(p0)
            || row.contains(p1)
            || row.contains(blocks::search::LIVE_ELAPSED_SLOT)),
        "{lines:?}"
    );

    let progress = rows0
        .iter()
        .find(|line| text(line).contains("Progress"))
        .expect("progress row");
    let progress_text = text(progress);
    assert!(progress_text.contains("→ ⊘ incomplete"), "{progress_text}");
    assert!(!progress_text.contains('…'), "{progress_text}");
    let incomplete_glyph = progress
        .spans
        .iter()
        .find(|span| span.content.contains('⊘'))
        .expect("incomplete glyph span");
    assert_eq!(incomplete_glyph.style.fg, styles.meta().fg);
    assert_ne!(incomplete_glyph.style.fg, styles.accent().fg);
}
