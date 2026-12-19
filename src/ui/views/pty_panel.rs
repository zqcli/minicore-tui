//! Projection of an immutable snapshot; the title and exit target belong to the TUI.
use crate::{
    app::{App, Overlay, filter_list::sanitize_single_line, panels::PanelState},
    config::extensions::PanelSlot,
    pty::{PanelInstanceId, PtySnapshot},
};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::Line,
    widgets::{Block, Clear},
};
use unicode_width::UnicodeWidthStr;

pub(in crate::ui) fn draw(
    frame: &mut Frame,
    app: &mut App,
    id: PanelInstanceId,
) -> Option<Position> {
    let panel = &app.panels.instances[&id];
    let styles = app.view.styles;
    let area = frame.area();
    if area.is_empty() {
        return None;
    }
    let modal = panel.spec.slot == PanelSlot::Modal;
    let (inner, mut bar, button) = if modal {
        let scale = |size: u16, pct: u16| {
            ((u32::from(size) * u32::from(pct) / 100) as u16)
                .max(3)
                .min(size)
        };
        let w = scale(area.width, panel.spec.width_percent.unwrap_or(75));
        let h = scale(area.height, panel.spec.height_percent.unwrap_or(70));
        let outer = Rect::new(
            area.x + (area.width - w) / 2,
            area.y + (area.height - h) / 2,
            w,
            h,
        );
        let border = Block::bordered().border_style(styles.border());
        let inner = border.inner(outer);
        frame.render_widget(Clear, outer);
        frame.render_widget(border, outer);
        (inner, Rect::new(inner.x, outer.y, inner.width, 1), "[× F6]")
    } else {
        (
            Rect::new(area.x, area.y + 1, area.width, area.height - 1),
            Rect { height: 1, ..area },
            "[Agent F6]",
        )
    };
    app.hits.pty_viewport = Some((id, inner));
    let take_right = |bar: &mut Rect, text: &str| {
        let width = (text.width() as u16).min(bar.width);
        bar.width -= width;
        Rect::new(bar.right(), bar.y, width, 1)
    };
    app.hits.pty_exit_rect = take_right(&mut bar, button);
    frame.render_widget(
        Line::styled(button, styles.accent()),
        app.hits.pty_exit_rect,
    );
    if app.has_interaction() {
        let warning = " Agent approval pending ";
        frame.render_widget(
            Line::styled(warning, styles.warning()),
            take_right(&mut bar, warning),
        );
    }
    let title = format!(
        "[Panel] {} · {}",
        sanitize_single_line(&panel.spec.title),
        panel.key.slash_command()
    );
    if let Some(badge) = crate::ui::chrome::feedback_badge(&app.feedback, bar.width.into(), styles)
    {
        let badge = Line::from(badge);
        let width = (badge.width() as u16).min(bar.width);
        bar.width -= width;
        frame.render_widget(badge, Rect::new(bar.right(), bar.y, width, 1));
        bar.width = bar.width.saturating_sub(1);
    }
    frame.render_widget(Line::styled(title, styles.title()), bar);
    if inner.is_empty() {
        return None;
    }
    paint(frame, inner, &panel.snapshot);
    let message = match &panel.state {
        PanelState::Exited { code, summary } => {
            let code = code.map_or_else(|| "unknown".to_owned(), |n| n.to_string());
            format!("Exited ({code}) · r restart · F6 return · {summary}")
        }
        PanelState::Failed(error) => format!("Failed · r restart · F6 return · {error}"),
        PanelState::Restarting => "Restarting · F6 return".into(),
        PanelState::Running if matches!(app.overlay, Overlay::PtyPasteConfirm { .. }) => {
            "Send control characters to panel? y/Enter send · n/Esc cancel".into()
        }
        PanelState::Running => {
            let (row, col) = panel.snapshot.cursor?;
            return (row < inner.height && col < inner.width)
                .then(|| Position::new(inner.x + col, inner.y + row));
        }
    };
    let status = Rect::new(inner.x, inner.bottom() - 1, inner.width, 1);
    frame.render_widget(Clear, status);
    frame.render_widget(Line::styled(message, styles.warning()), status);
    None
}

fn paint(frame: &mut Frame, area: Rect, snapshot: &PtySnapshot) {
    let buf = frame.buffer_mut();
    for row in 0..area.height.min(snapshot.rows) {
        for col in 0..area.width.min(snapshot.cols) {
            let Some(cell) = snapshot.cell(row, col) else {
                continue;
            };
            if cell.wide_continuation || cell.text.width() > usize::from(area.width - col) {
                continue;
            }
            let mut style = Style::default().fg(cell.fg).bg(cell.bg);
            for (on, modifier) in [
                (cell.bold, Modifier::BOLD),
                (cell.italic, Modifier::ITALIC),
                (cell.underline, Modifier::UNDERLINED),
                (cell.inverse, Modifier::REVERSED),
            ] {
                if on {
                    style = style.add_modifier(modifier);
                }
            }
            let text = if cell.text.is_empty() {
                " "
            } else {
                cell.text.as_str()
            };
            buf[(area.x + col, area.y + row)]
                .set_symbol(text)
                .set_style(style);
        }
    }
}
