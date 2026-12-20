//! Projection of an immutable snapshot; the title and exit target belong to the TUI.
use crate::{
    app::{App, Overlay, filter_list::sanitize_single_line, panels::PanelState},
    config::extensions::{PanelSlot, PanelSpec},
    pty::{PanelInstanceId, PtySnapshot},
};
use ratatui::{
    Frame,
    buffer::{Buffer, CellWidth},
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Clear},
};
use unicode_width::UnicodeWidthStr;

const MODAL_MAX_DEFAULT_WIDTH: u16 = 120;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ModalLayout {
    pub halo: Rect,
    pub outer: Rect,
    pub border_inner: Rect,
    pub viewport: Rect,
    pub title_bar: Rect,
}

pub(crate) fn modal_layout(area: Rect, spec: &PanelSpec) -> ModalLayout {
    let scale = |size: u16, pct: u16| {
        ((u32::from(size) * u32::from(pct) / 100) as u16)
            .max(3)
            .min(size)
    };
    let w = match spec.width_percent {
        Some(pct) => scale(area.width, pct),
        None => scale(area.width, 75).min(MODAL_MAX_DEFAULT_WIDTH),
    };
    let h = scale(area.height, spec.height_percent.unwrap_or(70));
    let outer = Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    );
    let halo_x = outer.x.saturating_sub(2).max(area.x);
    let halo_y = outer.y.saturating_sub(1).max(area.y);
    let halo_right = outer.right().saturating_add(2).min(area.right());
    let halo_bottom = outer.bottom().saturating_add(1).min(area.bottom());
    let halo = Rect::new(
        halo_x,
        halo_y,
        halo_right.saturating_sub(halo_x),
        halo_bottom.saturating_sub(halo_y),
    );
    let border_inner = Block::bordered().inner(outer);
    let pad_x = if border_inner.width >= 36 {
        2
    } else if border_inner.width >= 16 {
        1
    } else {
        0
    };
    let pad_y = u16::from(border_inner.height >= 10);
    let viewport = Rect::new(
        border_inner.x.saturating_add(pad_x),
        border_inner.y.saturating_add(pad_y),
        border_inner.width.saturating_sub(pad_x.saturating_mul(2)),
        border_inner.height.saturating_sub(pad_y.saturating_mul(2)),
    );
    let title_bar = Rect::new(
        outer.x.saturating_add(2).min(outer.right()),
        outer.y,
        outer.width.saturating_sub(4),
        1.min(outer.height),
    );
    ModalLayout {
        halo,
        outer,
        border_inner,
        viewport,
        title_bar,
    }
}

pub(crate) fn initial_viewport(area: Rect, spec: &PanelSpec) -> (u16, u16) {
    let (rows, cols) = match spec.slot {
        PanelSlot::Modal => {
            let viewport = modal_layout(area, spec).viewport;
            (viewport.height, viewport.width)
        }
        PanelSlot::Workspace => (area.height.saturating_sub(1), area.width),
    };
    crate::pty::clamp_size(rows, cols)
}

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
    let (viewport, border_inner, mut bar, button) = if modal {
        let layout = modal_layout(area, &panel.spec);
        app.hits.pty_modal_outer = Some(layout.outer);
        let buf = frame.buffer_mut();
        dim_backdrop(buf, area, layout.halo, styles.faint().fg);
        scrub_halo_wide_boundaries(buf, area, layout.halo);
        frame.render_widget(Clear, layout.halo);
        let border = Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(styles.border());
        frame.render_widget(border, layout.outer);
        (
            layout.viewport,
            Some(layout.border_inner),
            layout.title_bar,
            " × F6 ",
        )
    } else {
        (
            Rect::new(area.x, area.y + 1, area.width, area.height - 1),
            None,
            Rect { height: 1, ..area },
            "[Agent F6]",
        )
    };
    app.hits.pty_viewport = Some((id, viewport));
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
    if let Some(badge) = crate::ui::chrome::feedback_badge(&app.feedback, bar.width.into(), styles)
    {
        let badge = Line::from(badge);
        let width = (badge.width() as u16).min(bar.width);
        bar.width -= width;
        frame.render_widget(badge, Rect::new(bar.right(), bar.y, width, 1));
        bar.width = bar.width.saturating_sub(1);
    }
    let title_line = if modal {
        let clean_title = sanitize_single_line(&panel.spec.title);
        let lead = format!(" {clean_title} ");
        let lead_width = lead.width() as u16;
        let suffix = format!("· {} ", panel.key.slash_command());
        let suffix_width = suffix.width() as u16;
        if bar.width >= lead_width.saturating_add(suffix_width) {
            Line::from(vec![
                Span::styled(lead, styles.title()),
                Span::styled(suffix, styles.dim()),
            ])
        } else {
            Line::styled(lead, styles.title())
        }
    } else {
        Line::styled(
            format!(
                "[Panel] {} · {}",
                sanitize_single_line(&panel.spec.title),
                panel.key.slash_command()
            ),
            styles.title(),
        )
    };
    frame.render_widget(title_line, bar);
    if viewport.is_empty() {
        return None;
    }
    paint(frame, viewport, &panel.snapshot);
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
            return (row < viewport.height && col < viewport.width)
                .then(|| Position::new(viewport.x + col, viewport.y + row));
        }
    };
    let status = Rect::new(
        viewport.x,
        border_inner.unwrap_or(viewport).bottom() - 1,
        viewport.width,
        1,
    );
    frame.render_widget(Clear, status);
    frame.render_widget(Line::styled(message, styles.warning()), status);
    None
}

fn dim_backdrop(buf: &mut Buffer, area: Rect, halo: Rect, faint_fg: Option<Color>) {
    for y in area.y..area.bottom() {
        let in_halo_y = y >= halo.y && y < halo.bottom();
        for x in area.x..area.right() {
            if in_halo_y && x >= halo.x && x < halo.right() {
                continue;
            }
            let cell = &mut buf[(x, y)];
            if let Some(fg) = faint_fg {
                cell.set_fg(fg);
            }
            cell.set_bg(Color::Reset);
            cell.modifier.insert(Modifier::DIM);
        }
    }
}

fn scrub_halo_wide_boundaries(buf: &mut Buffer, area: Rect, halo: Rect) {
    for y in halo.y..halo.bottom() {
        if halo.x > area.x {
            // Match ratatui-core 0.1.2 CellWidth so ForcedWidth, 3-col glyphs (U+17D8),
            // and halfwidth dakuten/handakuten (U+FF9E/U+FF9F) match Buffer diff width.
            for x in area.x..halo.x {
                let width = buf[(x, y)].cell_width();
                let end = x.saturating_add(width);
                if width > 1 && end > halo.x {
                    for clear_x in x..halo.x {
                        buf[(clear_x, y)].set_symbol(" ");
                    }
                    break;
                }
            }
        }
        if halo.right() < area.right() {
            let right = halo.right();
            for x in halo.x..right {
                let width = buf[(x, y)].cell_width();
                let end = x.saturating_add(width).min(area.right());
                if width > 1 && end > right {
                    for clear_x in right..end {
                        buf[(clear_x, y)].set_symbol(" ");
                    }
                    break;
                }
            }
            if buf[(right, y)].cell_width() == 0 {
                buf[(right, y)].set_symbol(" ");
            }
        }
    }
}

fn paint(frame: &mut Frame, area: Rect, snapshot: &PtySnapshot) {
    let buf = frame.buffer_mut();
    for row in 0..area.height.min(snapshot.rows) {
        for col in 0..area.width.min(snapshot.cols) {
            let Some(cell) = snapshot.cell(row, col) else {
                continue;
            };
            if cell.wide_continuation || cell.text.as_str().cell_width() > area.width - col {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{Palette, Styles};

    fn panel_spec(
        slot: PanelSlot,
        width_percent: Option<u16>,
        height_percent: Option<u16>,
    ) -> PanelSpec {
        PanelSpec {
            id: "quota".into(),
            title: "Quota".into(),
            slot,
            requires_backend: false,
            width_percent,
            height_percent,
            command: "quota".into(),
            args: Vec::new(),
            cwd: None,
        }
    }

    #[test]
    fn modal_layout_matches_default_padding_halo_and_clamping() {
        let default_modal = panel_spec(PanelSlot::Modal, None, None);
        let layout = modal_layout(Rect::new(0, 0, 100, 30), &default_modal);
        assert_eq!(layout.outer, Rect::new(12, 4, 75, 21));
        assert_eq!(layout.halo, Rect::new(10, 3, 79, 23));
        assert_eq!(layout.border_inner, Rect::new(13, 5, 73, 19));
        assert_eq!(layout.viewport, Rect::new(15, 6, 69, 17));
        assert_eq!(layout.title_bar, Rect::new(14, 4, 71, 1));
        assert_eq!(
            initial_viewport(Rect::new(0, 0, 100, 30), &default_modal),
            (17, 69)
        );

        let wide = modal_layout(Rect::new(0, 0, 200, 40), &default_modal);
        assert_eq!(wide.outer.width, MODAL_MAX_DEFAULT_WIDTH);
        let explicit = modal_layout(
            Rect::new(0, 0, 200, 40),
            &panel_spec(PanelSlot::Modal, Some(80), Some(50)),
        );
        assert_eq!(explicit.outer.width, 160);
        assert_eq!(explicit.outer.height, 20);

        let workspace = panel_spec(PanelSlot::Workspace, None, None);
        assert_eq!(
            initial_viewport(Rect::new(0, 0, 100, 30), &workspace),
            (29, 100)
        );
    }

    #[test]
    fn modal_layout_scales_padding_and_degrades_on_tiny_terminals() {
        let full = panel_spec(PanelSlot::Modal, Some(100), Some(100));
        assert_eq!(
            modal_layout(Rect::new(0, 0, 38, 12), &full).viewport,
            Rect::new(3, 2, 32, 8)
        );
        assert_eq!(
            modal_layout(Rect::new(0, 0, 37, 11), &full).viewport,
            Rect::new(2, 1, 33, 9)
        );
        assert_eq!(
            modal_layout(Rect::new(0, 0, 18, 10), &full).viewport,
            Rect::new(2, 1, 14, 8)
        );
        assert_eq!(
            modal_layout(Rect::new(0, 0, 17, 10), &full).viewport,
            Rect::new(1, 1, 15, 8)
        );
        for area in [
            Rect::new(0, 0, 3, 3),
            Rect::new(0, 0, 2, 2),
            Rect::new(0, 0, 1, 1),
        ] {
            let layout = modal_layout(area, &full);
            assert!(layout.halo.x >= area.x && layout.halo.right() <= area.right());
            assert!(layout.title_bar.x <= layout.outer.right());
            assert_eq!(initial_viewport(area, &full), (1, 2));
        }
    }

    #[test]
    fn backdrop_dims_outside_halo_and_scrubs_wide_boundary_cells() {
        let area = Rect::new(0, 0, 20, 7);
        let halo = Rect::new(5, 1, 10, 5);
        let mut buf = Buffer::empty(area);
        let style = Style::new().fg(Color::White).bg(Color::Blue);
        buf.set_string(3, 1, "\u{17d8}", style);
        buf.set_string(13, 1, "\u{17d8}", style);
        buf.set_string(4, 2, "只回复一个数字100", style);
        buf.set_string(4, 3, "ｶﾞ", style);
        buf.set_string(14, 3, "ｶﾞ", style);
        buf[(4, 4)].set_symbol("\u{ff9e}");
        buf[(15, 4)].set_symbol("\u{ff9e}");
        buf[(15, 5)].set_symbol("");
        let dark = Styles::of(Palette::dark());
        dim_backdrop(&mut buf, area, halo, dark.faint().fg);
        scrub_halo_wide_boundaries(&mut buf, area, halo);
        assert_eq!(buf[(3, 1)].symbol(), " ");
        assert_eq!(buf[(4, 1)].symbol(), " ");
        assert_eq!(buf[(15, 1)].symbol(), " ");
        assert_eq!(buf[(4, 2)].symbol(), " ");
        assert_eq!(buf[(4, 2)].bg, Color::Reset);
        assert_eq!(buf[(4, 2)].fg, dark.faint().fg.unwrap());
        assert!(buf[(4, 2)].modifier.contains(Modifier::DIM));
        assert_eq!(buf[(15, 2)].symbol(), " ");
        assert_eq!(buf[(6, 2)].bg, Color::Blue);
        assert!(!buf[(6, 2)].modifier.contains(Modifier::DIM));
        assert_eq!(buf[(4, 3)].symbol(), " ");
        assert_eq!(buf[(15, 3)].symbol(), " ");
        // In ratatui-core 0.1.2 `CellWidth`, standalone U+FF9E has width 2, so at
        // `halo.x - 1` it crosses into `halo` and is scrubbed, while at `halo.right()`
        // it stays outside `halo` and is preserved.
        assert_eq!(buf[(4, 4)].symbol(), " ");
        assert_eq!(buf[(15, 4)].symbol(), "\u{ff9e}");
        assert_eq!(buf[(15, 5)].symbol(), " ");

        let mut plain_buf = Buffer::empty(area);
        plain_buf[(0, 0)]
            .set_symbol("A")
            .set_fg(Color::Reset)
            .set_bg(Color::Yellow);
        let plain = Styles::of(Palette::plain());
        dim_backdrop(&mut plain_buf, area, halo, plain.faint().fg);
        assert_eq!(plain_buf[(0, 0)].fg, Color::Reset);
        assert_eq!(plain_buf[(0, 0)].bg, Color::Reset);
        assert!(plain_buf[(0, 0)].modifier.contains(Modifier::DIM));
    }

    #[test]
    fn paint_clips_wide_keycap_snapshot_in_single_column_viewport() {
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(1).unwrap(),
            std::num::NonZeroU16::new(2).unwrap(),
            0,
        );
        parser.process("#\u{fe0f}\u{20e3}".as_bytes());
        let snapshot = PtySnapshot::from(parser.screen());
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(1, 1)).unwrap();
        terminal
            .draw(|frame| {
                paint(frame, Rect::new(0, 0, 1, 1), &snapshot);
            })
            .unwrap();
        assert_eq!(terminal.backend().buffer()[(0, 0)].symbol(), " ");

        // Standalone U+FF9E has ratatui CellWidth 2; clipping it in the last column
        // avoids skipping adjacent borders and prevents ratatui diff OOB on the next frame.
        let mut parser = vt100::Parser::new(
            std::num::NonZeroU16::new(1).unwrap(),
            std::num::NonZeroU16::new(2).unwrap(),
            0,
        );
        parser.process("\x1b[44m\u{ff9e}".as_bytes());
        let colored = PtySnapshot::from(parser.screen());
        let blank = PtySnapshot::blank(1, 2);
        terminal
            .draw(|frame| {
                paint(frame, Rect::new(0, 0, 1, 1), &colored);
            })
            .unwrap();
        assert_eq!(terminal.backend().buffer()[(0, 0)].symbol(), " ");
        terminal
            .draw(|frame| {
                paint(frame, Rect::new(0, 0, 1, 1), &blank);
            })
            .unwrap();
        assert_eq!(terminal.backend().buffer()[(0, 0)].symbol(), " ");
    }
}
