use minicore_host_core::local_tools::{CommandResult, OutputData};
use minicore_host_core::{ToolInvocationData, ToolResultData};
use minicore_host_protocol::ToolCallRef;
use minicore_host_runtime::tools::ToolResultOutcome;
use serde_json::Value;

use super::format::{append_capped_to, json_lines, json_tail};
use super::{EXPANDED_ROWS, OUTPUT_TAIL_BYTES, ToolCall, ToolState};

fn card() -> ToolCall {
    ToolCall::new(
        ToolCallRef {
            turn_id: "00000000000000000001".parse().unwrap(),
            tool_call_id: "call".parse().unwrap(),
        },
        "bash",
    )
}

#[test]
fn complete_input_borrows_the_native_arguments() {
    for (name, key) in [
        ("bash", "command"),
        ("write", "content"),
        ("apply_patch", "patch"),
    ] {
        let mut call = card();
        call.name = name.into();
        let input = "printf '你好'\n".repeat(300);
        let arguments = serde_json::json!({key:input,"timeout_seconds":5});
        call.set_arguments(&arguments);
        let stored = call.arguments.as_ref().unwrap()[key].as_str().unwrap();
        assert_eq!(call.arguments.as_ref(), Some(&arguments));
        assert_eq!(call.expanded_input(), Some(input.as_str()));
        assert_eq!(call.expanded_input().unwrap().as_ptr(), stored.as_ptr());
    }
}

#[test]
fn argument_display_is_cached_bounded_utf8_while_native_arguments_stay_complete() {
    let mut call = card();
    let command = "中🙂\n\"quoted\"".repeat(20_000);
    let arguments = serde_json::json!({"command":command,"timeout_seconds":5});
    call.set_arguments(&arguments);
    let (display, truncated) = call.argument_display().unwrap();
    assert!(truncated);
    assert!(display.len() <= OUTPUT_TAIL_BYTES);
    assert!(display.starts_with("{\n  \"command\": \"中🙂\\n\\\"quoted\\\""));
    assert!(!display.contains('\u{fffd}'));
    let address = display.as_ptr();
    let cached = display.to_owned();
    call.push_output("one new output line\n");
    assert_eq!(call.argument_display().unwrap().0.as_ptr(), address);
    assert_eq!(call.argument_display().unwrap().0, cached);
    assert_eq!(call.arguments.as_ref(), Some(&arguments));
    assert_eq!(call.expanded_input(), arguments["command"].as_str());
}

#[test]
fn huge_output_keeps_bounded_capacity_without_splitting_characters() {
    for size in [1024 * 1024, 8 * 1024 * 1024] {
        for character in ["x", "中🙂"] {
            let mut call = card();
            call.push_output(&character.repeat(size / character.len()));
            call.settle();
            assert!(call.output[0].len() <= OUTPUT_TAIL_BYTES);
            assert!(call.output[0].capacity() <= OUTPUT_TAIL_BYTES);
            assert!(call.output[0].ends_with('…'));
            call.push_output("\ntail");
            assert_eq!(call.output_content().last(), Some(&"tail"));
        }
    }
}

#[test]
fn a_capped_append_keeps_the_utf8_prefix_across_chunks() {
    for chunks in [["ab", "中🙂xyz"], ["ab中🙂", "xyz"]] {
        let mut line = String::new();
        assert!(!append_capped_to(&mut line, chunks[0], 10));
        assert!(append_capped_to(&mut line, chunks[1], 10));
        assert_eq!(line, "ab中…");
    }
    let mut line = String::new();
    assert!(!append_capped_to(&mut line, "0123456789", 10));
    assert!(append_capped_to(&mut line, "x", 10));
    assert_eq!(line, "0123456…");
}

#[test]
fn terminal_input_result_is_not_reopened_by_a_late_start() {
    let mut call = card();
    call.apply_result(&ToolResultData {
        outcome: ToolResultOutcome::InputProvided,
        output: minicore_host_runtime::tools::ToolOutput::new("accepted").unwrap(),
    });
    call.apply_invocation(&ToolInvocationData {
        name: "question".into(),
        arguments: serde_json::json!({"question":"continue?"}),
    });
    assert_eq!(call.state, ToolState::Succeeded);
    assert!(call.started_at.is_none());
}

#[test]
fn late_verified_stream_output_replaces_the_result_fallback_once() {
    let mut call = card();
    call.apply_result(&ToolResultData {
        outcome: ToolResultOutcome::Success,
        output: minicore_host_runtime::tools::ToolOutput::new("fallback result").unwrap(),
    });
    call.push_output("actual ");
    call.push_output("stream");
    assert_eq!(call.output_content(), ["actual stream"]);
    assert_eq!(call.state, ToolState::Succeeded);
}

fn result(value: impl serde::Serialize) -> ToolResultData {
    ToolResultData {
        outcome: ToolResultOutcome::Success,
        output: minicore_host_runtime::tools::ToolOutput::new(
            serde_json::to_string(&value).unwrap(),
        )
        .unwrap(),
    }
}

#[test]
fn team_inspect_shows_authoritative_capacity_without_changing_the_result() {
    let mut call = card();
    call.name = "agent".into();
    let args = serde_json::json!({"action": "inspect", "target": "team"});
    call.set_arguments(&args);
    assert_eq!(call.header_detail(), "inspect team");

    let value = serde_json::json!({
        "kind": "team.inspect",
        "members": [],
        "delegation_capacity": {"used": 9, "limit": 6}
    });
    call.apply_result(&result(&value));
    call.set_arguments(&args);
    assert_eq!(call.header_detail(), "inspect team · 9/6 slots used");
    assert_eq!(
        serde_json::from_str::<Value>(&call.output_content().join("\n")).unwrap(),
        value
    );

    call.set_arguments(&serde_json::json!({"action":"inspect"}));
    assert_eq!(call.header_detail(), "inspect team · 9/6 slots used");
    for (args, title) in [
        (
            serde_json::json!({"action":"inspect","target":"self"}),
            "inspect self",
        ),
        (
            serde_json::json!({"action":"inspect","member":"worker"}),
            "inspect worker",
        ),
        (
            serde_json::json!({"action":"control","command":"cancel","member":"worker"}),
            "cancel worker",
        ),
        (
            serde_json::json!({"action":"control","command":"close","scope":true}),
            "close scope",
        ),
        (
            serde_json::json!({"action":"send","target":"member","member":"worker","text":"go"}),
            "→ To worker [steer] · go",
        ),
    ] {
        call.set_arguments(&args);
        assert_eq!(call.header_detail(), title);
    }

    let mut older = card();
    older.name = "agent".into();
    older.set_arguments(&args);
    older.apply_result(&result(serde_json::json!({"members": []})));
    assert_eq!(older.header_detail(), "inspect team");
}

#[test]
fn native_command_result_supplies_real_streams_and_exit_status() {
    use minicore_host_core::local_tools::{CommandFileChanges, CommandStatus, CommandStream};
    let mut call = card();
    call.set_arguments(&serde_json::json!({"command":"\n  printf actual","cwd":"."}));
    let command = CommandResult {
        status: CommandStatus::Exited,
        pid: 12,
        exit_code: Some(3),
        signal: None,
        process_waited: true,
        cleanup_confirmed: true,
        stdout: CommandStream {
            output: OutputData::Utf8("actual\n".into()),
            complete: true,
            omitted_bytes: 0,
            full_output_path: None,
        },
        stderr: CommandStream {
            output: OutputData::Utf8("diagnostic\n".into()),
            complete: true,
            omitted_bytes: 0,
            full_output_path: None,
        },
        file_changes: CommandFileChanges::Unknown,
        cleanup_errors: Vec::new(),
    };
    call.apply_result(&result(&command));
    assert_eq!(call.header_detail(), "$ printf actual");
    assert_eq!(call.exit_code, Some(3));
    assert_eq!(
        call.output_content(),
        ["actual", "── stderr ──", "diagnostic"]
    );
    assert_eq!(call.state, ToolState::Succeeded);
    let mut bytes = command;
    bytes.stdout.output = OutputData::Bytes(vec![255, 0]);
    let mut binary = card();
    binary.apply_result(&result(bytes));
    let shown = binary.output.join("\n");
    assert!(shown.contains("\"encoding\":\"bytes\",\"data\":[255,0]"));
    assert!(!shown.contains('\u{fffd}'));
    assert_eq!(binary.exit_code, Some(3));
}

#[test]
fn large_native_result_previews_keep_decoded_recent_lines() {
    use minicore_host_core::local_tools::{CommandFileChanges, CommandStatus, CommandStream};
    let text = format!(
        "{}last first\n\nlast second\n",
        "actual output 日本語\n".repeat(600)
    );
    let command = CommandResult {
        status: CommandStatus::Exited,
        pid: 12,
        exit_code: Some(3),
        signal: None,
        process_waited: true,
        cleanup_confirmed: true,
        stdout: CommandStream {
            output: OutputData::Utf8(text.clone()),
            complete: true,
            omitted_bytes: 0,
            full_output_path: None,
        },
        stderr: CommandStream {
            output: OutputData::Utf8("diagnostic\n".into()),
            complete: true,
            omitted_bytes: 0,
            full_output_path: None,
        },
        file_changes: CommandFileChanges::Unknown,
        cleanup_errors: Vec::new(),
    };
    let mut bash = card();
    bash.push_output("older observed output");
    bash.apply_preview_result(&result(command));
    assert_eq!(bash.exit_code, Some(3));
    assert!(bash.output_content().ends_with(&[
        "last first",
        "",
        "last second",
        "── stderr ──",
        "diagnostic"
    ]));
    assert!(bash.truncated);
    assert!(
        bash.output.iter().map(|line| line.len() + 1).sum::<usize>()
            <= super::super::agent_card::PREVIEW_BYTES + 1
    );

    let mut read = card();
    read.name = "read".into();
    read.apply_preview_result(&result(
        serde_json::json!({"status":"ok","kind":"file","text":text}),
    ));
    assert!(
        read.output_content()
            .ends_with(&["last first", "", "last second"])
    );
    assert!(read.truncated);
    assert!(!read.output.join("\n").contains("\\n"));
    assert!(
        read.output.iter().map(|line| line.len() + 1).sum::<usize>()
            <= super::super::agent_card::PREVIEW_BYTES + 1
    );

    read.apply_preview_result(&result(serde_json::json!({"status":"ok","kind":"file","text":format!("{}final\n", "x\n".repeat(300))})));
    assert_eq!(read.output_content().last(), Some(&"final"));
}

#[test]
fn generic_result_previews_keep_the_actual_json_tail() {
    let value = serde_json::json!({"rows": (0..5000).collect::<Vec<_>>()});
    let mut call = card();
    call.name = "agent".into();
    call.apply_preview_result(&result(&value));
    let shown = call.output.join("\n");
    assert!(shown.contains("4999"));
    assert!(shown.ends_with('}'));
    assert!(call.truncated);
    let unicode = serde_json::json!({"text": format!("{}last", "日本語".repeat(5000))});
    for value in [&value, &unicode] {
        let (tail, truncated, dropped_lines) = json_tail(value);
        let full = serde_json::to_string_pretty(value).unwrap();
        assert!(truncated);
        assert_eq!(
            tail,
            super::super::agent_card::tail(&full, super::super::agent_card::PREVIEW_BYTES)
        );
        assert_eq!(dropped_lines + tail.split('\n').count(), json_lines(value));
    }
}

#[test]
fn native_read_result_keeps_its_head_and_arguments_do_not_hide_it() {
    let mut call = card();
    call.name = "read".into();
    let arguments = serde_json::json!({"path":"src/lib.rs","offset":1,"limit":500});
    call.set_arguments(&arguments);
    let text: String = (0..500).map(|line| format!("line {line}\n")).collect();
    call.apply_result(&result(serde_json::json!({
        "status":"ok","kind":"file","path":"src/lib.rs","offset":1,
        "lines":500,"text":text,"next_offset":null,"eof":true
    })));
    assert_eq!(call.arguments.as_ref(), Some(&arguments));
    assert!(call.expanded_input().is_none());
    assert_eq!(call.output.first().map(String::as_str), Some("line 0"));
    assert_eq!(call.output.last().map(String::as_str), Some("line 199"));
    assert_eq!(call.output_lines, Some(500));
}

#[test]
fn native_file_failure_does_not_change_the_execution_outcome() {
    let mut call = card();
    call.name = "write".into();
    call.set_arguments(&serde_json::json!({"path":"file","content":"proposed"}));
    call.apply_result(&result(serde_json::json!({
        "status":"failed","error":{"code":"filesystem","message":"permission denied"}
    })));
    assert_eq!(call.state, ToolState::Succeeded);
    assert_eq!(call.result_error.as_deref(), Some("permission denied"));
    assert!(call.output.join("\n").contains("permission denied"));
    assert_eq!(call.expanded_input(), Some("proposed"));
}

#[test]
fn native_edit_arguments_keep_the_complete_requested_replacement() {
    let mut call = card();
    call.name = "edit".into();
    let arguments = serde_json::json!({
        "path":"file","old_text":"one\ntwo\n","new_text":"three\n","replace_all":true
    });
    call.set_arguments(&arguments);
    assert_eq!(call.arguments.as_ref(), Some(&arguments));
    assert_eq!(call.expanded_input(), Some("-one\n-two\n+three\n"));
}

#[test]
fn the_head_budget_accounts_for_all_retained_lines() {
    let mut call = card();
    call.name = "read".into();
    call.apply_result(&ToolResultData {
        outcome: ToolResultOutcome::Success,
        output: minicore_host_runtime::tools::ToolOutput::new(
            format!("{}\n", "中".repeat(10_000)).repeat(5),
        )
        .unwrap(),
    });
    assert!(call.output.iter().map(|line| line.len() + 1).sum::<usize>() <= OUTPUT_TAIL_BYTES);
    assert!(call.truncated);
}

#[test]
fn json_results_keep_a_bounded_preview_and_the_complete_line_count() {
    let value = serde_json::json!({"rows":(0..2000).map(|index| serde_json::json!({"index":index,"text":"中🙂".repeat(100)})).collect::<Vec<_>>()});
    let full = serde_json::to_string_pretty(&value).unwrap();
    let mut call = card();
    call.name = "fixture".into();
    call.apply_result(&result(value));
    assert!(call.truncated);
    assert!(call.output.iter().map(|line| line.len() + 1).sum::<usize>() <= OUTPUT_TAIL_BYTES);
    assert!(call.output.len() <= EXPANDED_ROWS);
    assert_eq!(call.output_lines, Some(full.lines().count()));
    assert!(!call.output.join("\n").contains('\u{fffd}'));
    assert_eq!(call.output.first().unwrap(), "{");
}

#[test]
fn json_line_counts_include_empty_containers_and_escaped_newlines() {
    for value in [
        serde_json::json!(null),
        serde_json::json!([]),
        serde_json::json!({}),
        serde_json::json!({"a":[{},[],"one\ntwo",{"b":[1,2]}]}),
    ] {
        assert_eq!(
            json_lines(&value),
            serde_json::to_string_pretty(&value)
                .unwrap()
                .lines()
                .count()
        );
    }
}

#[test]
fn unrecognized_bash_json_keeps_the_pretty_result_tail() {
    let value = serde_json::json!({"rows":(0..300).collect::<Vec<_>>()});
    let pretty = serde_json::to_string_pretty(&value).unwrap();
    let mut call = card();
    call.apply_result(&result(value));
    let expected = pretty.lines().collect::<Vec<_>>();
    assert_eq!(call.output_lines, Some(expected.len()));
    assert_eq!(
        call.output_content(),
        expected[expected.len() - call.output.len()..]
    );
    assert!(call.output.len() > 1);
}

#[test]
fn huge_unrecognized_bash_json_stays_bounded_to_output_tail_budget() {
    let value = serde_json::json!({
        "rows": (0..10_000).map(|i| format!("row-{i}-中")).collect::<Vec<_>>()
    });
    let mut call = card();
    call.apply_result(&result(&value));
    assert!(call.truncated);
    assert!(call.output.iter().map(|line| line.len() + 1).sum::<usize>() <= OUTPUT_TAIL_BYTES);
    let joined = call.output.join("\n");
    assert!(joined.contains("row-9999-中"));
    assert!(joined.ends_with('}'));
    assert!(!joined.contains('\u{fffd}'));
    assert_eq!(call.output_lines, Some(10_004));
    assert_eq!(call.output_dropped, 9_804);
    assert_eq!(
        call.output_dropped + call.output.len(),
        call.output_lines.unwrap()
    );
    // Preview path shares the exact trailing-empty-line rule and counts dropped prefix lines.
    let mut preview_call = card();
    preview_call.apply_preview_result(&result(&value));
    assert_eq!(preview_call.output_lines, Some(10_004));
    assert_eq!(preview_call.output_content().len(), EXPANDED_ROWS);
    assert_eq!(preview_call.output_dropped, 9_804);
    assert_eq!(
        preview_call.output_dropped + preview_call.output_content().len(),
        preview_call.output_lines.unwrap()
    );
    // Plain bash output with and without a trailing newline preserves line-count conservation.
    let with_trailing = (0..250).map(|i| format!("line-{i}\n")).collect::<String>();
    let without_trailing = (0..250)
        .map(|i| format!("line-{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    for (text, has_sentinel) in [(with_trailing, true), (without_trailing, false)] {
        let mut plain = card();
        let raw = ToolResultData {
            outcome: ToolResultOutcome::Success,
            output: minicore_host_runtime::tools::ToolOutput::new(text).unwrap(),
        };
        plain.apply_result(&raw);
        assert_eq!(plain.output_content().len(), EXPANDED_ROWS);
        assert_eq!(
            plain.output.len(),
            EXPANDED_ROWS + usize::from(has_sentinel)
        );
        assert_eq!(plain.output_dropped, 50);
        assert_eq!(
            plain.output_dropped + plain.output_content().len(),
            plain.output_lines.unwrap()
        );
    }
}

#[test]
fn argument_subject_uses_explicit_tool_fields_and_leaves_unknown_empty() {
    for (name, args, expected) in [
        (
            "bash",
            serde_json::json!({"command": "echo hi\nnext", "path": "ignored"}),
            "echo hi",
        ),
        (
            "read",
            serde_json::json!({"path": "src/main.rs", "command": "ignored"}),
            "src/main.rs",
        ),
        ("write", serde_json::json!({"path": "out.txt"}), "out.txt"),
        (
            "edit",
            serde_json::json!({"path": "a.rs", "old_text": "a", "new_text": "b"}),
            "a.rs",
        ),
        ("search", serde_json::json!({"query": "rust"}), "rust"),
        (
            "custom_tool",
            serde_json::json!({"command": "secret", "path": "foo", "description": "bar"}),
            "",
        ),
    ] {
        let mut full = card();
        full.name = name.into();
        full.set_arguments(&args);
        assert_eq!(full.detail, expected, "{name}");

        let mut preview = card();
        preview.name = name.into();
        preview.set_preview_arguments(&args);
        assert_eq!(preview.detail, expected, "preview {name}");
    }
}

#[test]
fn failed_status_without_message_preserves_structured_diagnostics() {
    let mut call = card();
    call.name = "read".into();
    call.apply_result(&result(serde_json::json!({
        "status": "failed",
        "error": { "code": "eacces", "path": "/restricted" }
    })));
    let err = call.result_error.as_deref().unwrap();
    assert!(err.contains("eacces"), "{err}");
    assert!(err.contains("/restricted"), "{err}");
    assert_ne!(err, "failed");
    let body = call.output.join("\n");
    assert!(
        body.contains("eacces") && body.contains("/restricted"),
        "{body}"
    );
}

#[test]
fn agent_wait_result_keeps_actual_body_without_detail_prefix_guessing() {
    let mut call = card();
    call.name = "agent".into();
    call.set_arguments(&serde_json::json!({"action": "wait", "members": ["w1"]}));
    let payload = serde_json::json!({"status": "input_available", "messages": 2});
    call.apply_result(&result(&payload));
    let body = call.output.join("\n");
    assert!(body.contains("\"input_available\""), "{body}");
    assert!(body.contains("\"messages\": 2"), "{body}");
}
