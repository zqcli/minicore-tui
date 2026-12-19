//! Render-path timings over a long session. Ignored by default; run with
//! `cargo test --release -- --ignored --nocapture perf`.

use super::snapshots::{self, turn_id};
use crate::app::{App, Scroll};
use crate::transcript::{Block, RequestKey, ToolCall, ToolState, Transcript, UserKind};
use minicore_host_protocol::{ToolCallRef, TurnOutcome, TurnPhase};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::time::{Duration, Instant};

const BLOCKS: usize = 5000;
const WIDTH: u16 = 140;
const HEIGHT: u16 = 45;

struct Bench {
    app: App,
    terminal: Terminal<TestBackend>,
    _runtime: tokio::runtime::Runtime,
}

impl Bench {
    fn new() -> Self {
        let snapshots::Fixture { app, _runtime } = snapshots::app();
        Self {
            app,
            terminal: Terminal::new(TestBackend::new(WIDTH, HEIGHT)).expect("terminal"),
            _runtime,
        }
    }

    fn transcript(&mut self) -> &mut Transcript {
        &mut self.app.resident.current_mut().expect("session").transcript
    }

    fn draw(&mut self) -> Duration {
        let start = Instant::now();
        crate::terminal::draw_frame(&mut self.terminal, |frame| {
            crate::ui::draw(frame, &mut self.app)
        })
        .expect("draw");
        start.elapsed()
    }

    fn resize(&mut self, width: u16) {
        self.terminal.backend_mut().resize(width, HEIGHT);
    }
}

fn user(index: usize) -> Block {
    Block::User {
        text: format!("Prompt {index}: please look at the parser and explain why it is slow."),
        kind: UserKind::Prompt,
        at: None,
        expanded: None,
    }
}

fn answer(index: usize) -> Block {
    Block::Assistant {
        key: RequestKey::response(turn_id(index as u64), 0),
        reasoning: "Read the module first.\nThen compare the two paths.".into(),
        text: format!(
            "## Result {index}\n\nThe parser **re-reads** the whole input on every call, which \
             is `O(n)` per delta.\n\n- cache the prefix\n- re-parse only the tail\n- keep the \
             rows shared\n\n```rust\nfn main() {{\n    println!(\"{index}\");\n}}\n```"
        ),
        streaming: false,
        partial: false,
        expanded: None,
    }
}

/// A bash card whose output is close to the 400-line, 64 KiB bound.
fn tool(index: usize) -> Block {
    let mut call = ToolCall::new(
        ToolCallRef {
            turn_id: turn_id(index as u64),
            tool_call_id: format!("call_{index}").parse().unwrap(),
        },
        "bash",
    );
    call.detail = format!("$ cargo test --lib module_{index}");
    call.arguments =
        Some(serde_json::json!({"command":format!("cargo test --lib module_{index}")}));
    call.state = ToolState::Succeeded;
    call.exit_code = Some(0);
    call.duration = Some(Duration::from_millis(1200));
    call.output = (0..400)
        .map(|line| {
            format!(
                "{line:>3} test module_{index}::case_{line} ... ok {}",
                "-".repeat(110)
            )
        })
        .collect();
    call.output_lines = Some(400);
    Block::Tool(Box::new(call))
}

fn turn_end(index: usize) -> Block {
    Block::TurnEnd {
        turn_id: turn_id(index as u64),
        outcome: TurnOutcome::Completed,
        reason: None,
        fault_code: None,
        finished_at: None,
        duration: Some(Duration::from_secs(9)),
        requests: 2,
        tool_rounds: 2,
        changes: None,
    }
}

fn long_session() -> Bench {
    let mut bench = Bench::new();
    let transcript = bench.transcript();
    for turn in 0..BLOCKS / 5 {
        transcript.push(user(turn));
        transcript.push(answer(turn));
        transcript.push(tool(turn * 2));
        transcript.push(tool(turn * 2 + 1));
        transcript.push(turn_end(turn));
    }
    bench
}

/// About 50 KB of markdown: headings, prose, lists and fenced code.
fn long_answer() -> String {
    let mut text = String::new();
    let mut section = 0;
    while text.len() < 50_000 {
        text.push_str(&format!("## Section {section}\n\n"));
        text.push_str(&"The renderer keeps a stable prefix and parses the tail again. ".repeat(6));
        text.push_str("\n\n- first point\n- second point\n- third point\n\n```rust\n");
        for line in 0..10 {
            text.push_str(&format!("let value_{line} = compute({section}, {line});\n"));
        }
        text.push_str("```\n\n");
        section += 1;
    }
    text
}

/// Bytes of tool output the transcript keeps.
fn retained_output(transcript: &Transcript) -> usize {
    transcript
        .blocks()
        .iter()
        .map(|block| match block {
            Block::Tool(call) => call.output.iter().map(String::capacity).sum(),
            _ => 0,
        })
        .sum()
}

fn micros(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e6
}

fn percentile(samples: &mut [Duration], p: f64) -> Duration {
    samples.sort();
    samples[((samples.len() - 1) as f64 * p) as usize]
}

fn mean_micros(samples: &[Duration]) -> f64 {
    samples.iter().map(|sample| micros(*sample)).sum::<f64>() / samples.len() as f64
}

#[test]
#[ignore]
fn perf() {
    let built = Instant::now();
    let mut bench = long_session();
    println!("build {BLOCKS} blocks: {:?}", built.elapsed());
    println!("first draw: {:?}", bench.draw());

    let mut steady: Vec<Duration> = (0..300).map(|_| bench.draw()).collect();
    println!(
        "steady draw: p50 {:.0}us p95 {:.0}us max {:.0}us",
        micros(percentile(&mut steady, 0.5)),
        micros(percentile(&mut steady, 0.95)),
        micros(*steady.last().unwrap()),
    );

    let text = long_answer();
    let key = RequestKey::response(turn_id(90000), 0);
    bench.transcript().push(user(BLOCKS));
    let step = text.len().div_ceil(200);
    let mut frames = Vec::new();
    for delta in text.as_bytes().chunks(step) {
        let delta = std::str::from_utf8(delta).expect("ascii");
        if let Block::Assistant { text, .. } = bench.transcript().assistant_mut(&key) {
            text.push_str(delta);
        }
        frames.push(bench.draw());
    }
    let (start, end) = (mean_micros(&frames[..5]), mean_micros(&frames[195..]));
    println!(
        "streaming {} bytes in {} deltas: first 5 frames {start:.0}us, last 5 frames {end:.0}us, ratio {:.1}x, max {:.0}us",
        text.len(),
        frames.len(),
        end / start,
        micros(*frames.iter().max().unwrap()),
    );

    for expanded in [true, false] {
        bench.app.view.tools_expanded = expanded;
        println!("ctrl+o -> expanded={expanded}: {:?}", bench.draw());
    }
    bench.app.view.tools_expanded = true;
    bench.draw();
    bench.app.view.scroll = Scroll::Anchor {
        block: BLOCKS / 2,
        offset: 0,
    };
    println!("jump into stale cards after ctrl+o: {:?}", bench.draw());
    let pages: Vec<Duration> = (0..10)
        .map(|_| {
            bench.app.scroll_by(-(HEIGHT as isize));
            bench.draw()
        })
        .collect();
    println!(
        "page up over stale cards: mean {:.0}us max {:.0}us",
        mean_micros(&pages),
        micros(*pages.iter().max().unwrap()),
    );
    bench.app.view.scroll = Scroll::Follow;
    bench.app.view.tools_expanded = false;
    bench.draw();

    bench.app.view.show_reasoning = !bench.app.view.show_reasoning;
    println!("ctrl+t: {:?}", bench.draw());

    bench.resize(WIDTH - 20);
    println!("width {WIDTH} -> {}: {:?}", WIDTH - 20, bench.draw());

    let transcript = bench.transcript();
    for index in (0..20).rev() {
        transcript.insert(0, user(10_000 + index));
    }
    println!("prepend 20 items: {:?}", bench.draw());

    println!(
        "retained tool output: {} bytes",
        retained_output(bench.transcript())
    );
    let transcript = bench.transcript();
    let long: Vec<_> = (0..transcript.len()).filter(|at| {
        matches!(&transcript.blocks()[*at], Block::Tool(call) if call.output_content().len() > crate::transcript::EXPANDED_ROWS)
    }).collect();
    for at in long {
        if let Some(Block::Tool(call)) = transcript.block_mut(at) {
            call.settle();
        }
    }
    println!(
        "retained tool output after settling: {} bytes",
        retained_output(bench.transcript())
    );
    println!("draw after settling every card: {:?}", bench.draw());
}

/// A turn in flight at the end of a 150-block history: a streaming answer, a
/// running bash card, the Working line and a filled footer.
fn busy_session() -> Bench {
    let mut bench = Bench::new();
    let transcript = bench.transcript();
    for turn in 0..30 {
        transcript.push(user(turn));
        transcript.push(answer(turn));
        transcript.push(tool(turn * 2));
        transcript.push(tool(turn * 2 + 1));
        transcript.push(turn_end(turn));
    }
    transcript.push(user(30));
    let mut running = tool(60);
    if let Block::Tool(call) = &mut running {
        call.state = ToolState::Running;
        call.started_at = Some(Instant::now());
        call.duration = None;
        call.exit_code = None;
        call.output.truncate(12);
    }
    transcript.push(running);
    let key = RequestKey::response(turn_id(90000), 1);
    if let Block::Assistant {
        text, reasoning, ..
    } = transcript.assistant_mut(&key)
    {
        *reasoning = "Compare the two paths.\nThe cache key is the problem.".into();
        text.push_str(&long_answer()[..3000]);
    }
    let mut live = snapshots::live(90000);
    live.state.phase = Some(TurnPhase::Model);
    live.state.requests = 2;
    live.running_tool = Some("bash".into());
    let session = bench.app.resident.current_mut().expect("session");
    snapshots::set_running(session, live);
    session.branch = Some("perf".into());
    session.context = Some(snapshots::context(
        session,
        serde_json::json!({"input_tokens":1234567,"output_tokens":45678,"cache_read_tokens":987654}),
        Some(2_222_221),
        Some(45_678),
    ));
    bench.draw();
    bench
}

fn report(name: &str, samples: &mut [Duration]) {
    println!(
        "{name}: mean {:.0}us p50 {:.0}us p95 {:.0}us",
        mean_micros(samples),
        micros(percentile(samples, 0.5)),
        micros(percentile(samples, 0.95)),
    );
}

#[test]
#[ignore]
fn busy_frame() {
    let mut bench = busy_session();
    let mut ticks: Vec<Duration> = (0..500)
        .map(|_| {
            bench.app.tick();
            bench.draw()
        })
        .collect();
    report("tick frame", &mut ticks);

    let key = RequestKey::response(turn_id(90000), 1);
    let mut events: Vec<Duration> = (0..500)
        .map(|_| {
            if let Block::Assistant { text, .. } = bench.transcript().assistant_mut(&key) {
                text.push_str("and so on, ");
            }
            bench.draw()
        })
        .collect();
    report("event frame", &mut events);
}

/// The first delta creates a group; later deltas refresh its live tail.
#[test]
#[ignore]
fn grouped_stream() {
    let text = long_answer();
    let turn = turn_id(90000);
    let key = RequestKey::response(turn.clone(), 1);
    for (mode, groups, tools) in [
        ("expanded", true, true),
        ("work groups only", true, false),
        ("collapsed", false, false),
    ] {
        for preceding_tool in [false, true] {
            let mut bench = Bench::new();
            bench.app.view.groups_expanded = groups;
            bench.app.view.tools_expanded = tools;
            bench.transcript().push(user(90000));
            if preceding_tool {
                bench.transcript().push(tool(90000));
            }
            let mut frames = Vec::new();
            let mut updates = Vec::new();
            for delta in text.as_bytes().chunks(text.len().div_ceil(200)) {
                let started = Instant::now();
                let transcript = bench.transcript();
                if let Block::Assistant { text, .. } = transcript.assistant_mut(&key) {
                    text.push_str(std::str::from_utf8(delta).expect("ascii"));
                }
                let incremental = transcript.refresh_stream_group(&key);
                if !incremental {
                    transcript.regroup(&turn);
                }
                frames.push(bench.draw());
                updates.push(started.elapsed());
                assert_eq!(incremental, frames.len() > 1);
                if frames.len() == 1 {
                    let layout = &bench.app.view.layout;
                    let rows = layout.visible(0, layout.total_rows());
                    let has = |s: &str| rows.iter().any(|row| row.to_string().contains(s));
                    assert_eq!(has("Section 0"), groups);
                    assert_eq!(has("::case_"), preceding_tool && tools);
                }
            }
            println!(
                "{mode} Working, preceding_tool={preceding_tool}, {} bytes, {} deltas",
                text.len(),
                frames.len()
            );
            println!(
                "draw first 5 {:.0}us, last 5 {:.0}us",
                mean_micros(&frames[..5]),
                mean_micros(&frames[frames.len() - 5..])
            );
            report("draw", &mut frames);
            report("update + draw", &mut updates);
        }
    }
}

#[test]
#[ignore]
fn mermaid_view() {
    for (name, source) in [
        (
            "tall",
            format!(
                "flowchart TD\n{}",
                (0..55)
                    .map(|i| format!("N{i}[步骤 {i}] --> N{}[步骤 {}]\n", i + 1, i + 1))
                    .collect::<String>()
            ),
        ),
        (
            "wide",
            format!(
                "sequenceDiagram\n{}\nA0->>A19: 请求\n",
                (0..20)
                    .map(|i| format!("participant A{i} as 主机节点{i}\n"))
                    .collect::<String>()
            ),
        ),
    ] {
        let mut bench = Bench::new();
        let started = Instant::now();
        let view = crate::app::mermaid::Mermaid::new(source);
        let open = started.elapsed();
        println!(
            "Mermaid {name}: {} rows, open layout {:.0}us",
            view.total_rows(),
            micros(open)
        );
        bench.app.overlay = crate::app::Overlay::Mermaid(Box::new(view));
        bench.draw();
        let mut frames: Vec<_> = (0..350)
            .map(|i| {
                if let crate::app::Overlay::Mermaid(view) = &mut bench.app.overlay {
                    view.x = view.width().saturating_sub(140).saturating_sub(i % 32);
                    view.y = i % 75;
                }
                bench.draw()
            })
            .collect();
        assert!(frames.iter().any(|frame| !frame.is_zero()));
        report(&format!("Mermaid {name} pan"), &mut frames);
    }
}
