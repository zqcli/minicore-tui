//! Read-only extension results, bounded before wrapping or caching.
use std::io::{self, Write};

use ratatui::{Frame, layout::Rect, text::Line};
use serde_json::Value;

use super::page;
use crate::app::{overlay::ExtensionViewState, selection};
use crate::ui::{chrome, theme::Styles};
use crate::wrap;

const MAX_DEPTH: usize = 32;
const MAX_LINES: usize = 2_000;
const MAX_BYTES: usize = 128 * 1024;
const TRUNCATED: &str = "… JSON truncated (display limit)";

#[derive(Default)]
struct JsonWriter {
    bytes: Vec<u8>,
    breaks: usize,
}

impl Write for JsonWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = bytes.len().min(MAX_BYTES - self.bytes.len());
        self.bytes.extend_from_slice(&bytes[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl JsonWriter {
    fn indent(&mut self, depth: usize) -> io::Result<()> {
        self.breaks += 1;
        if self.breaks >= MAX_LINES {
            return Err(io::ErrorKind::WriteZero.into());
        }
        self.write_all(b"\n")?;
        self.write_all(&[b' '; MAX_DEPTH * 2][..depth * 2])
    }

    fn string(&mut self, text: &str) -> io::Result<()> {
        // Bound even the scan for the first character requiring a JSON escape.
        let end = text.floor_char_boundary(MAX_BYTES - self.bytes.len());
        serde_json::to_writer(self, &text[..end])?;
        if end < text.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    fn value(&mut self, data: &Value, depth: usize) -> io::Result<()> {
        if depth == MAX_DEPTH && (data.is_array() || data.is_object()) {
            return Err(io::ErrorKind::WriteZero.into());
        }
        match data {
            Value::String(text) => self.string(text),
            Value::Array(items) => self.container(depth, b"[]", items.iter().map(|v| (None, v))),
            Value::Object(items) => self.container(
                depth,
                b"{}",
                items.iter().map(|(k, v)| (Some(k.as_str()), v)),
            ),
            _ => write!(self, "{data}"),
        }
    }

    fn container<'a>(
        &mut self,
        depth: usize,
        delimiters: &[u8; 2],
        items: impl Iterator<Item = (Option<&'a str>, &'a Value)>,
    ) -> io::Result<()> {
        self.write_all(&delimiters[..1])?;
        let mut empty = true;
        for (key, value) in items {
            if !empty {
                self.write_all(b",")?;
            }
            empty = false;
            self.indent(depth + 1)?;
            if let Some(key) = key {
                self.string(key)?;
                self.write_all(b": ")?;
            }
            self.value(value, depth + 1)?;
        }
        if !empty {
            self.indent(depth)?;
        }
        self.write_all(&delimiters[1..])
    }
}

pub(crate) fn bounded_json(data: &Value) -> String {
    let mut writer = JsonWriter::default();
    let truncated = writer.value(data, 0).is_err();
    let mut text = String::from_utf8_lossy(&writer.bytes).into_owned();
    if truncated {
        text.truncate(text.floor_char_boundary(MAX_BYTES - TRUNCATED.len() - 1));
        if writer.breaks >= MAX_LINES - 1 {
            text.truncate(text.rfind('\n').unwrap_or_default());
        }
        text.push('\n');
        text.push_str(TRUNCATED);
    }
    text
}

#[derive(Debug)]
pub(crate) struct Layout {
    key: (usize, Styles),
    body: chrome::LaidOutLines,
}

pub(super) fn render(
    frame: &mut Frame,
    area: Rect,
    styles: Styles,
    panel: &mut ExtensionViewState,
    selection: Option<selection::Drag>,
) -> selection::ViewSurface {
    let width = usize::from(area.width.saturating_sub(2)).max(1);
    let key = (width, styles);
    let cached = panel
        .layout
        .take()
        .filter(|layout| layout.key == key)
        .unwrap_or_else(|| {
            let (text, style) = match &panel.result {
                None => ("Loading…", styles.dim()),
                Some(Err(error)) => (error.as_str(), styles.failure()),
                Some(Ok(json)) => (json.as_str(), styles.code()),
            };
            let mut rows = wrap::wrap_prefix(&wrap::sanitize(text), width, MAX_LINES + 1);
            if rows.len() > MAX_LINES {
                rows.truncate(MAX_LINES - 1);
                rows.push(TRUNCATED.to_owned());
            }
            let lines = panel
                .has_next_page
                .then(|| Line::styled("Current page only · More results available", styles.dim()))
                .into_iter()
                .chain(rows.into_iter().map(|row| Line::styled(row, style)))
                .collect();
            Layout {
                key,
                body: chrome::LaidOutLines::new(lines),
            }
        });
    let (clamped, visible, surface) = page::render(
        frame,
        area,
        styles,
        page::Page {
            title: &format!("/{}:{}", panel.extension_id, panel.command),
            hints: &[("↑↓", "scroll"), ("esc", "close")],
            filter: None,
            lines: &cached.body,
            scroll: panel.scroll,
            selection,
        },
    );
    panel.layout = Some(cached);
    panel.visible_rows = visible;
    panel.scroll = clamped;
    surface
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pretty_json_preserves_escaped_values() {
        let value = json!({"key\n": [true, "\"\t🌍", -3, {}, [], null]});
        let text = bounded_json(&value);
        assert!(text.starts_with("{\n  \"key\\n\": [\n    true,"));
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
    }

    #[test]
    fn limits_depth_lines_bytes_and_keys() {
        let deep = (0..=MAX_DEPTH).fold(Value::Null, |v, _| Value::Array(vec![v]));
        for value in [
            deep,
            json!(vec![0; MAX_LINES]),
            json!("🌍".repeat(MAX_BYTES)),
            json!({("x".repeat(MAX_BYTES)): 1}),
        ] {
            let text = bounded_json(&value);
            assert!(text.ends_with(TRUNCATED));
            assert!(text.len() <= MAX_BYTES);
            assert!(text.lines().count() <= MAX_LINES);
        }
    }
}
