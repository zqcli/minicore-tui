//! Bounded output formatting, diff counting, and header summaries for tool calls.

use std::collections::VecDeque;

use serde_json::Value;

use super::{EXPANDED_ROWS, OUTPUT_TAIL_BYTES, OUTPUT_TAIL_LINES, ToolCall};
use crate::transcript::agent_card::PREVIEW_BYTES;

impl ToolCall {
    pub fn header_detail(&self) -> String {
        if let Some((used, limit)) = self.delegation_capacity
            && self.agent_action() == Some("inspect")
            && self
                .arguments
                .as_ref()
                .and_then(|arguments| arguments.pointer("/target/kind"))
                .and_then(Value::as_str)
                == Some("team")
        {
            return format!("{} · {used}/{limit} slots used", self.detail);
        }
        if self.name == "bash"
            && let Some(command) = self
                .expanded_input()
                .and_then(|input| input.lines().find(|line| !line.trim().is_empty()))
        {
            return format!("$ {}", command.trim());
        }
        if !self.detail.is_empty() {
            return self.detail.clone();
        }
        self.patch_paths().join(", ")
    }

    fn patch_paths(&self) -> Vec<&str> {
        let mut paths = Vec::new();
        for line in self.expanded_input().unwrap_or("").lines() {
            let path = [
                "*** Update File: ",
                "*** Add File: ",
                "*** Delete File: ",
                "*** Move to: ",
                "+++ b/",
                "--- a/",
            ]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix))
            .map(str::trim);
            if let Some(path) = path
                && !path.is_empty()
                && !paths.contains(&path)
            {
                paths.push(path);
            }
        }
        paths
    }

    pub fn line_changes(&self) -> Option<(usize, usize)> {
        let input = self.expanded_input()?;
        match self.name.as_str() {
            "write" => Some((input.lines().count(), 0)),
            "edit" | "apply_patch" => {
                let mut counts = (0, 0);
                for line in input.lines() {
                    if line.starts_with("+++ ") || line.starts_with("--- ") {
                        continue;
                    }
                    match line.as_bytes().first() {
                        Some(b'+') => counts.0 += 1,
                        Some(b'-') => counts.1 += 1,
                        _ => {}
                    }
                }
                // An edit's text is one replacement; replace_all repeats it.
                let times = if self.name == "edit" {
                    self.replacements.unwrap_or(1).max(1)
                } else {
                    1
                };
                Some((counts.0 * times, counts.1 * times))
            }
            _ => None,
        }
    }

    pub fn settle(&mut self) {
        let content = self.output_content().len();
        if content <= EXPANDED_ROWS {
            return;
        }
        if self.name == "bash" {
            let drop = self.output.len().saturating_sub(EXPANDED_ROWS + 1);
            self.output.drain(..drop);
            self.output_dropped += drop;
        } else {
            self.output_lines = Some(self.output_lines.unwrap_or(0).max(content));
            self.output.truncate(EXPANDED_ROWS);
        }
        self.output.shrink_to_fit();
    }

    pub(super) fn push_head(&mut self, content: &str) {
        let mut bytes = 0;
        for line in content.lines().take(OUTPUT_TAIL_LINES) {
            let remaining = OUTPUT_TAIL_BYTES.saturating_sub(bytes + 1);
            if remaining < '…'.len_utf8() {
                break;
            }
            let mut kept = String::new();
            self.truncated |= append_capped_to(&mut kept, line, remaining);
            bytes += kept.len() + 1;
            self.output.push(kept);
        }
        self.truncated |= content.lines().count() > self.output.len();
    }

    /// The caller supplies only verified contiguous UTF-8 from the SDK OutputBuffer.
    pub fn push_output(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.output_from_result {
            self.output.clear();
            self.output_dropped = 0;
            self.truncated = false;
            self.output_from_result = false;
        }
        let mut pieces = text.split('\n');
        let first = pieces.next().expect("split has one piece");
        if let Some(line) = self.output.last_mut() {
            self.truncated |= append_capped(line, first);
        } else {
            let mut line = String::new();
            self.truncated |= append_capped(&mut line, first);
            self.output.push(line);
        }
        for piece in pieces {
            let mut line = String::new();
            self.truncated |= append_capped(&mut line, piece);
            self.output.push(line);
        }
        let mut drop = self.output.len().saturating_sub(OUTPUT_TAIL_LINES);
        let mut bytes: usize = self.output[drop..].iter().map(|line| line.len() + 1).sum();
        while bytes > OUTPUT_TAIL_BYTES && drop + 1 < self.output.len() {
            bytes -= self.output[drop].len() + 1;
            drop += 1;
        }
        if drop > 0 {
            self.output.drain(..drop);
            self.output_dropped += drop;
            self.truncated = true;
        }
    }
}

pub(super) fn json_display(value: &Value) -> (String, bool) {
    struct DisplayWriter {
        bytes: Vec<u8>,
        truncated: bool,
    }
    impl std::io::Write for DisplayWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let remaining = OUTPUT_TAIL_BYTES.saturating_sub(self.bytes.len());
            let count = bytes.len().min(remaining);
            self.bytes.extend_from_slice(&bytes[..count]);
            if count < bytes.len() {
                self.truncated = true;
                if count == 0 {
                    return Err(std::io::Error::other("JSON display budget reached"));
                }
            }
            Ok(count)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = DisplayWriter {
        bytes: Vec::new(),
        truncated: false,
    };
    let formatted = serde_json::to_writer_pretty(&mut writer, value);
    debug_assert!(formatted.is_ok() || writer.truncated);
    if let Err(error) = std::str::from_utf8(&writer.bytes) {
        writer.bytes.truncate(error.valid_up_to());
    }
    (
        String::from_utf8(writer.bytes).expect("JSON display ends at a UTF-8 boundary"),
        writer.truncated,
    )
}

pub(super) fn json_tail(value: &Value) -> (String, bool) {
    #[derive(Default)]
    struct TailWriter {
        bytes: VecDeque<u8>,
        truncated: bool,
    }
    impl std::io::Write for TailWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let discard = (self.bytes.len() + bytes.len()).saturating_sub(PREVIEW_BYTES);
            self.truncated |= discard > 0;
            let previous = self.bytes.len();
            self.bytes.drain(..discard.min(previous));
            self.bytes
                .extend(&bytes[discard.saturating_sub(previous)..]);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut writer = TailWriter::default();
    serde_json::to_writer_pretty(&mut writer, value).expect("JSON values serialize");
    let bytes = writer
        .bytes
        .into_iter()
        .skip_while(|byte| *byte & 0xc0 == 0x80)
        .collect();
    (
        String::from_utf8(bytes).expect("JSON tail starts at a UTF-8 boundary"),
        writer.truncated,
    )
}

/// Pretty JSON escapes string newlines; only nonempty containers add rows.
pub(super) fn json_lines(value: &Value) -> usize {
    match value {
        Value::Array(values) if !values.is_empty() => {
            2 + values.iter().map(json_lines).sum::<usize>()
        }
        Value::Object(values) if !values.is_empty() => {
            2 + values.values().map(json_lines).sum::<usize>()
        }
        _ => 1,
    }
}

fn append_capped(line: &mut String, text: &str) -> bool {
    append_capped_to(line, text, OUTPUT_TAIL_BYTES)
}

pub(super) fn append_capped_to(line: &mut String, text: &str, limit: usize) -> bool {
    if line.len() >= limit && line.ends_with('…') {
        return !text.is_empty();
    }
    if text.len() <= limit.saturating_sub(line.len()) {
        line.push_str(text);
        return false;
    }
    line.reserve_exact(limit.saturating_sub(line.len()));
    let mut end = limit - '…'.len_utf8();
    if line.len() > end {
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        line.truncate(end);
    } else {
        end -= line.len();
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        line.push_str(&text[..end]);
    }
    line.push('…');
    true
}

/// `create session · task`, `send · task`, `wait for delegated results`: the
/// action an `agent` call takes, in place of its JSON.
pub(super) fn agent_subject(arguments: &Value) -> String {
    let field = |key: &str| arguments.get(key).and_then(Value::as_str).unwrap_or("");
    let first_line = |text: &str| {
        text.lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim()
            .to_owned()
    };
    let target_label = || -> Option<String> {
        let target = arguments.get("target")?;
        if let Some(member) = target.get("member").and_then(Value::as_str)
            && !member.trim().is_empty()
        {
            return Some(member.trim().to_owned());
        }
        match target.get("kind").and_then(Value::as_str) {
            Some("parent") => Some("parent".to_owned()),
            Some("children") => Some("children".to_owned()),
            Some("team") => Some("team".to_owned()),
            _ => target
                .get("session_id")
                .and_then(Value::as_str)
                .filter(|id| !id.trim().is_empty())
                .map(|id| format!("#{}", crate::app::overlay::short_session_id(id.trim()))),
        }
    };
    match field("action") {
        "wait" => {
            if let Some(members) = arguments.get("members").and_then(Value::as_array) {
                let names: Vec<&str> = members.iter().filter_map(Value::as_str).collect();
                if !names.is_empty() {
                    return format!("wait for {}", names.join(", "));
                }
            }
            "wait for delegated results".into()
        }
        "create" => {
            let task = first_line(field("text"));
            let member = field("member").trim();
            let what = if !member.is_empty() {
                format!("create {member}")
            } else {
                let resource = field("resource").trim();
                if resource.is_empty() {
                    "create".to_owned()
                } else {
                    format!("create {resource}")
                }
            };
            if task.is_empty() {
                what
            } else {
                format!("{what} · {task}")
            }
        }
        "send" => {
            let line = first_line(field("text"));
            let mode = match field("mode") {
                "follow_up" => "follow-up",
                _ => "steer",
            };
            match target_label() {
                Some(label) if !line.is_empty() => format!("→ To {label} [{mode}] · {line}"),
                Some(label) => format!("→ To {label} [{mode}]"),
                None if !line.is_empty() => format!("→ To target [{mode}] · {line}"),
                None => format!("→ To target [{mode}]"),
            }
        }
        "inspect" => match target_label() {
            Some(label) => format!("inspect {label}"),
            None => "inspect".to_owned(),
        },
        "control" => {
            let op = field("operation");
            match (op, target_label()) {
                ("", _) => "control".to_owned(),
                (op, Some(label)) => format!("{op} {label}"),
                (op, None) => op.to_owned(),
            }
        }
        "" => String::new(),
        action => action.to_owned(),
    }
}
