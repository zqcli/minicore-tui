//! The one theme layer: a `Palette` holds a theme's colors, `Styles` turns them
//! into the role styles the renderers ask for. `NO_COLOR` is a palette with no
//! colors, so every role keeps its attributes and drops its color.

use ratatui::style::{Color, Modifier, Style};

use crate::config::ThemeKind;

/// The colors of one theme; `Color::Reset` means the terminal's own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Palette {
    pub text: Color,
    /// Secondary text: hints, durations, metadata.
    pub dim: Color,
    /// Faint text inside cards and markers.
    pub faint: Color,
    /// Timestamps, card hints and footer separators.
    pub meta: Color,
    pub accent: Color,
    /// The editor, user and pending-card rail; also the footer's model and token counts.
    pub user_rail: Color,
    /// The thinking rail; also the footer's cache and context figures.
    pub thinking_rail: Color,
    pub notice_rail: Color,
    pub status_rail: Color,
    pub composer_bg: Color,
    /// Subtle surface fill for bottom sheets and floating completion popups.
    pub sheet_bg: Color,
    pub paste_bg: Color,
    pub selection_bg: Color,
    pub selection_fg: Color,
    pub border: Color,
    pub success: Color,
    pub failure: Color,
    pub warning: Color,
    pub mint: Color,
    pub amber: Color,
    pub heading: Color,
    pub inline_code: Color,
    pub code_block: Color,
    pub added: Color,
    pub removed: Color,
    pub hunk: Color,
    pub tool_title: Color,
    pub tool_output: Color,
    /// Tool card bands and rails per state: running, done, failed.
    pub card_bg: Color,
    pub card_success_bg: Color,
    pub card_failure_bg: Color,
    pub card_rail: Color,
    pub card_success_rail: Color,
    pub card_failure_rail: Color,
    /// Usage view thresholds, message segments and heatmap tile colors.
    pub ctx_low: Color,
    pub ctx_mid: Color,
    pub ctx_high: Color,
    pub msg_user: Color,
    pub msg_assistant: Color,
    pub msg_tool: Color,
    pub msg_err: Color,
    /// Subtle tile fill for out-of-range / future calendar cells (never left blank).
    pub heatmap_future: Color,
    /// Heatmap ramp: level 0 (quiet date) through level 4 (peak activity).
    pub heatmap: [Color; 5],
}

impl Palette {
    pub fn dark() -> Self {
        // Two rail colours only: the user's accent and failure. Every other
        // rail is one neutral grey; state is in glyphs, not bands of colour.
        Self {
            text: Color::Rgb(0xd9, 0xde, 0xed),
            // Clear 3-step Catppuccin Mocha grey ramp for secondary text roles.
            dim: Color::Rgb(166, 173, 200),
            faint: Color::Rgb(98, 104, 128),
            meta: Color::Rgb(131, 139, 167),
            accent: Color::Rgb(137, 180, 250),
            user_rail: Color::Rgb(137, 180, 250),
            thinking_rail: Color::Rgb(88, 91, 112),
            notice_rail: Color::Rgb(88, 91, 112),
            status_rail: Color::Rgb(88, 91, 112),
            composer_bg: Color::Rgb(49, 50, 68),
            sheet_bg: Color::Rgb(35, 37, 52),
            paste_bg: Color::Rgb(69, 71, 90),
            selection_bg: Color::Rgb(0x4c, 0x5a, 0x86),
            selection_fg: Color::Rgb(245, 245, 250),
            border: Color::Rgb(88, 91, 112),
            success: Color::Rgb(166, 227, 161),
            failure: Color::Rgb(243, 139, 168),
            warning: Color::Rgb(249, 226, 175),
            mint: Color::Rgb(166, 227, 161),
            amber: Color::Rgb(249, 226, 175),
            heading: Color::Rgb(137, 180, 250),
            inline_code: Color::Rgb(0xcb, 0xa6, 0xf7),
            code_block: Color::Rgb(166, 173, 200),
            added: Color::Rgb(166, 227, 161),
            removed: Color::Rgb(243, 139, 168),
            hunk: Color::Rgb(180, 190, 254),
            tool_title: Color::Rgb(205, 214, 244),
            tool_output: Color::Rgb(166, 173, 200),
            card_bg: Color::Rgb(40, 43, 61),
            card_success_bg: Color::Rgb(40, 43, 61),
            card_failure_bg: Color::Rgb(54, 41, 49),
            card_rail: Color::Rgb(88, 91, 112),
            card_success_rail: Color::Rgb(88, 91, 112),
            card_failure_rail: Color::Rgb(243, 139, 168),
            ctx_low: Color::Rgb(137, 180, 250),
            ctx_mid: Color::Rgb(249, 226, 175),
            ctx_high: Color::Rgb(243, 139, 168),
            msg_user: Color::Rgb(137, 180, 250),
            msg_assistant: Color::Rgb(203, 166, 247),
            msg_tool: Color::Rgb(166, 227, 161),
            msg_err: Color::Rgb(243, 139, 168),
            heatmap_future: Color::Rgb(0x1E, 0x24, 0x33),
            heatmap: [
                Color::Rgb(0x32, 0x3B, 0x52),
                Color::Rgb(0x0E, 0x44, 0x29),
                Color::Rgb(0x00, 0x6D, 0x32),
                Color::Rgb(0x26, 0xA6, 0x41),
                Color::Rgb(0x39, 0xD3, 0x53),
            ],
        }
    }

    pub fn light() -> Self {
        Self {
            text: Color::Rgb(0x2b, 0x2f, 0x38),
            dim: Color::Rgb(0x4c, 0x4f, 0x69),
            faint: Color::Rgb(0x8c, 0x8f, 0xa1),
            meta: Color::Rgb(0x6c, 0x6f, 0x85),
            accent: Color::Rgb(0x1e, 0x66, 0xf5),
            user_rail: Color::Rgb(0x1e, 0x66, 0xf5),
            thinking_rail: Color::Rgb(0xac, 0xb0, 0xbe),
            notice_rail: Color::Rgb(0xac, 0xb0, 0xbe),
            status_rail: Color::Rgb(0xac, 0xb0, 0xbe),
            composer_bg: Color::Rgb(0xe6, 0xe9, 0xef),
            sheet_bg: Color::Rgb(0xf2, 0xf4, 0xf8),
            paste_bg: Color::Rgb(0xcc, 0xd0, 0xda),
            selection_bg: Color::Rgb(0xa8, 0xbd, 0xe8),
            selection_fg: Color::Rgb(0x2b, 0x2f, 0x38),
            border: Color::Rgb(0xac, 0xb0, 0xbe),
            success: Color::Rgb(0x40, 0xa0, 0x2b),
            failure: Color::Rgb(0xd2, 0x0f, 0x39),
            warning: Color::Rgb(0xdf, 0x8e, 0x1d),
            mint: Color::Rgb(0x40, 0xa0, 0x2b),
            amber: Color::Rgb(0xdf, 0x8e, 0x1d),
            heading: Color::Rgb(0x1e, 0x66, 0xf5),
            inline_code: Color::Rgb(0x1e, 0x66, 0xf5),
            code_block: Color::Rgb(0x5c, 0x5f, 0x77),
            added: Color::Rgb(0x40, 0xa0, 0x2b),
            removed: Color::Rgb(0xd2, 0x0f, 0x39),
            hunk: Color::Rgb(0x72, 0x87, 0xfd),
            tool_title: Color::Rgb(0x4c, 0x4f, 0x69),
            tool_output: Color::Rgb(0x5c, 0x5f, 0x77),
            card_bg: Color::Rgb(0xe8, 0xec, 0xf8),
            card_success_bg: Color::Rgb(0xe8, 0xec, 0xf8),
            card_failure_bg: Color::Rgb(0xf8, 0xe6, 0xea),
            card_rail: Color::Rgb(0xac, 0xb0, 0xbe),
            card_success_rail: Color::Rgb(0xac, 0xb0, 0xbe),
            card_failure_rail: Color::Rgb(0xd2, 0x0f, 0x39),
            ctx_low: Color::Rgb(0x1e, 0x66, 0xf5),
            ctx_mid: Color::Rgb(0xdf, 0x8e, 0x1d),
            ctx_high: Color::Rgb(0xd2, 0x0f, 0x39),
            msg_user: Color::Rgb(0x1e, 0x66, 0xf5),
            msg_assistant: Color::Rgb(0x88, 0x39, 0xef),
            msg_tool: Color::Rgb(0x40, 0xa0, 0x2b),
            msg_err: Color::Rgb(0xd2, 0x0f, 0x39),
            heatmap_future: Color::Rgb(0xE8, 0xED, 0xF5),
            heatmap: [
                Color::Rgb(0xCB, 0xD5, 0xE1),
                Color::Rgb(0x9B, 0xE9, 0xA8),
                Color::Rgb(0x40, 0xC4, 0x63),
                Color::Rgb(0x30, 0xA1, 0x4E),
                Color::Rgb(0x21, 0x6E, 0x39),
            ],
        }
    }

    /// No colors at all, per `NO_COLOR`.
    pub fn plain() -> Self {
        Self::default()
    }

    /// The palette for `kind`, or the plain one when `NO_COLOR` is set.
    pub fn for_kind(kind: ThemeKind) -> Self {
        if std::env::var_os("NO_COLOR").is_some() {
            return Self::plain();
        }
        match kind {
            ThemeKind::Dark => Self::dark(),
            ThemeKind::Light => Self::light(),
        }
    }
}

fn fg(color: Color) -> Style {
    if color == Color::Reset {
        Style::new()
    } else {
        Style::new().fg(color)
    }
}

fn bg(color: Color) -> Style {
    if color == Color::Reset {
        Style::new()
    } else {
        Style::new().bg(color)
    }
}

/// The styles the UI asks for by role, so no renderer names a raw color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Styles {
    palette: Palette,
}

impl Styles {
    pub fn of(palette: Palette) -> Self {
        Self { palette }
    }

    pub fn text(&self) -> Style {
        fg(self.palette.text)
    }

    pub fn dim(&self) -> Style {
        fg(self.palette.dim)
    }

    pub fn faint(&self) -> Style {
        fg(self.palette.faint)
    }

    pub fn accent(&self) -> Style {
        fg(self.palette.accent)
    }

    pub fn success(&self) -> Style {
        fg(self.palette.success)
    }

    pub fn failure(&self) -> Style {
        fg(self.palette.failure)
    }

    pub fn warning(&self) -> Style {
        fg(self.palette.warning)
    }

    pub fn added(&self) -> Style {
        fg(self.palette.added)
    }

    pub fn removed(&self) -> Style {
        fg(self.palette.removed)
    }

    pub fn hunk(&self) -> Style {
        fg(self.palette.hunk)
    }

    pub fn bold(&self) -> Style {
        self.text().add_modifier(Modifier::BOLD)
    }

    /// Titles of views and sheets.
    pub fn title(&self) -> Style {
        self.accent().add_modifier(Modifier::BOLD)
    }

    pub fn link(&self) -> Style {
        self.accent().add_modifier(Modifier::UNDERLINED)
    }

    pub fn user_rail(&self) -> Style {
        fg(self.palette.user_rail)
    }

    pub fn reasoning_rail(&self) -> Style {
        fg(self.palette.thinking_rail)
    }

    /// Inline code: colored, no band.
    pub fn code(&self) -> Style {
        fg(self.palette.inline_code)
    }

    pub fn code_block(&self) -> Style {
        fg(self.palette.code_block)
    }

    pub fn heading(&self) -> Style {
        fg(self.palette.heading).add_modifier(Modifier::BOLD)
    }

    pub fn meta(&self) -> Style {
        fg(self.palette.meta)
    }

    pub fn mint(&self) -> Style {
        fg(self.palette.mint)
    }

    pub fn amber(&self) -> Style {
        fg(self.palette.amber)
    }

    pub fn border(&self) -> Style {
        fg(self.palette.border)
    }

    pub fn notice_rail(&self) -> Style {
        fg(self.palette.notice_rail)
    }

    pub fn status_rail(&self) -> Style {
        fg(self.palette.status_rail)
    }

    pub fn tool_title(&self) -> Style {
        fg(self.palette.tool_title)
    }

    pub fn tool_output(&self) -> Style {
        fg(self.palette.tool_output)
    }

    /// A `[paste #N …]` chip inside the composer.
    pub fn paste_chip(&self) -> Style {
        bg(self.palette.paste_bg)
            .patch(fg(self.palette.user_rail))
            .add_modifier(Modifier::BOLD)
    }

    pub fn composer(&self) -> Style {
        bg(self.palette.composer_bg)
    }

    /// Subtle surface fill behind bottom sheets and floating completion popups.
    pub fn sheet(&self) -> Style {
        bg(self.palette.sheet_bg)
    }

    /// High-contrast foreground paired with [`Self::highlight`] on selected rows.
    pub fn selection_fg(&self) -> Style {
        fg(self.palette.selection_fg)
    }

    /// The tool card band for a state that is neither done nor failed.
    pub fn card(&self) -> Style {
        bg(self.palette.card_bg)
    }

    pub fn card_success(&self) -> Style {
        bg(self.palette.card_success_bg)
    }

    pub fn card_failure(&self) -> Style {
        bg(self.palette.card_failure_bg)
    }

    pub fn card_rail(&self) -> Style {
        fg(self.palette.card_rail)
    }

    pub fn card_success_rail(&self) -> Style {
        fg(self.palette.card_success_rail)
    }

    pub fn card_failure_rail(&self) -> Style {
        fg(self.palette.card_failure_rail)
    }

    /// Mouse selection; reverse video when the palette has no colors.
    pub fn selection(&self) -> Style {
        if self.palette.selection_bg == Color::Reset {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            bg(self.palette.selection_bg).patch(fg(self.palette.selection_fg))
        }
    }

    /// The band behind the highlighted row of a list.
    pub fn highlight(&self) -> Style {
        bg(self.palette.selection_bg)
    }

    /// A unified-diff line, colored by its first character.
    pub fn patch(&self, line: &str) -> Style {
        match line.chars().next() {
            Some('+') => self.added(),
            Some('-') => self.removed(),
            Some('@') => self.dim(),
            _ => self.text(),
        }
    }

    pub fn is_plain(&self) -> bool {
        self.palette.text == Color::Reset
    }

    pub fn ctx_bar(&self, pct: f64) -> Style {
        let color = if pct >= 90.0 {
            self.palette.ctx_high
        } else if pct >= 70.0 {
            self.palette.ctx_mid
        } else {
            self.palette.ctx_low
        };
        fg(color)
    }

    pub fn msg_segment(&self, index: usize) -> Style {
        let color = match index {
            0 => self.palette.msg_user,
            1 => self.palette.msg_assistant,
            2 => self.palette.msg_tool,
            _ => self.palette.msg_err,
        };
        fg(color)
    }

    pub fn heatmap_future(&self) -> Style {
        fg(self.palette.heatmap_future)
    }

    pub fn heatmap_level(&self, level: u8) -> Style {
        let idx = usize::from(level).min(4);
        fg(self.palette.heatmap[idx])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_plain_palette_drops_every_color_but_keeps_attributes() {
        let styles = Styles::of(Palette::plain());
        for style in [
            styles.text(),
            styles.dim(),
            styles.accent(),
            styles.user_rail(),
            styles.composer(),
            styles.sheet(),
            styles.card(),
            styles.card_failure(),
            styles.highlight(),
            styles.selection(),
            styles.added(),
            styles.code(),
            styles.patch("+added"),
        ] {
            assert_eq!(style.fg, None, "{style:?}");
            assert_eq!(style.bg, None, "{style:?}");
        }
        assert!(styles.bold().add_modifier.contains(Modifier::BOLD));
        assert!(styles.title().add_modifier.contains(Modifier::BOLD));
        assert!(styles.selection().add_modifier.contains(Modifier::REVERSED));
    }

    #[test]
    fn palettes_keep_their_own_roles() {
        let dark = Styles::of(Palette::dark());
        let light = Styles::of(Palette::light());
        assert_ne!(dark.text().fg, light.text().fg);
        assert_ne!(dark.composer().bg, light.composer().bg);
        assert_eq!(dark.user_rail().fg, Some(Palette::dark().user_rail));
    }

    #[test]
    fn diff_lines_are_colored_by_their_prefix() {
        let palette = Palette::dark();
        let styles = Styles::of(palette);
        assert_eq!(styles.patch("+added").fg, Some(palette.added));
        assert_eq!(styles.patch("-removed").fg, Some(palette.removed));
        assert_eq!(styles.patch("@@ hunk @@").fg, Some(palette.dim));
        assert_eq!(styles.patch(" context").fg, Some(palette.text));
    }
}
