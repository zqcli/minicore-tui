use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::POINTER;
use super::chrome::{elide_path_left, truncate};
use super::sheet::Sheet;
use super::types::{Align, Cell, ColumnSpec, Kind, Row, Tone};
use crate::ui::theme::Styles;
use crate::wrap::{self, sanitize, width};

/// Horizontal breathing gap between adjacent structured columns.
const COL_GAP: usize = 2;

impl Row {
    pub(super) fn fitted_label(&self, cells: usize) -> String {
        if !self.path_label || cells == 0 {
            return truncate(&self.label, cells);
        }
        match self.label.strip_suffix('/') {
            Some(path) => format!("{}/", elide_path_left(path, cells - 1)),
            None => elide_path_left(&self.label, cells),
        }
    }
}

impl Sheet {
    /// Where the details start in a [`Kind::Column`] sheet.
    pub(super) fn label_column(&self) -> usize {
        let widest = self
            .rows
            .iter()
            .map(|row| {
                let lw = width(&row.label);
                if row.args.is_empty() {
                    lw
                } else {
                    lw + 1 + width(&row.args)
                }
            })
            .max();
        widest.map_or(0, |widest| (widest + 2).clamp(12, 34))
    }

    /// Resolves aligned widths for `lead_columns` and `columns` given available
    /// body width, hiding low-priority columns first so primary text stays legible.
    pub(super) fn resolve_columns(&self, body_avail: usize) -> (Vec<usize>, Vec<usize>) {
        if self.lead_columns.is_empty() && self.columns.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut lead: Vec<usize> = self
            .lead_columns
            .iter()
            .enumerate()
            .map(|(idx, spec)| {
                if body_avail < spec.min_screen {
                    return 0;
                }
                let measured = self
                    .rows
                    .iter()
                    .filter_map(|r| r.lead_cells.get(idx))
                    .map(Cell::display_width)
                    .max()
                    .unwrap_or(0);
                if measured == 0 {
                    0
                } else {
                    measured.clamp(spec.min_width, spec.max_width)
                }
            })
            .collect();

        let mut trail: Vec<usize> = self
            .columns
            .iter()
            .enumerate()
            .map(|(idx, spec)| {
                if body_avail < spec.min_screen {
                    return 0;
                }
                let measured = self
                    .rows
                    .iter()
                    .filter_map(|r| r.cells.get(idx))
                    .map(Cell::display_width)
                    .max()
                    .unwrap_or(0);
                if measured == 0 {
                    0
                } else {
                    measured.clamp(spec.min_width, spec.max_width)
                }
            })
            .collect();

        let min_primary = if body_avail >= 36 {
            20
        } else {
            (body_avail / 2).max(8)
        };
        let total_cost = |l: &[usize], t: &[usize]| -> usize {
            l.iter()
                .chain(t.iter())
                .filter(|&&w| w > 0)
                .map(|&w| w + COL_GAP)
                .sum()
        };

        // Drop lowest-priority non-pinned columns until primary text retains `min_primary`.
        while total_cost(&lead, &trail) + min_primary > body_avail {
            let mut drop_candidate: Option<(bool, usize, u8)> = None;
            for (i, &w) in trail.iter().enumerate() {
                if w == 0 || self.columns[i].priority == ColumnSpec::PINNED {
                    continue;
                }
                let p = self.columns[i].priority;
                if drop_candidate.is_none_or(|(_, _, best_p)| p < best_p) {
                    drop_candidate = Some((false, i, p));
                }
            }
            for (i, &w) in lead.iter().enumerate() {
                if w == 0 || self.lead_columns[i].priority == ColumnSpec::PINNED {
                    continue;
                }
                let p = self.lead_columns[i].priority;
                if drop_candidate.is_none_or(|(_, _, best_p)| p < best_p) {
                    drop_candidate = Some((true, i, p));
                }
            }
            let Some((is_lead, idx, _)) = drop_candidate else {
                break;
            };
            if is_lead {
                lead[idx] = 0;
            } else {
                trail[idx] = 0;
            }
        }
        (lead, trail)
    }

    pub(super) fn row_line(
        &self,
        styles: Styles,
        cells: usize,
        column: usize,
        lead_widths: &[usize],
        trail_widths: &[usize],
        index: usize,
    ) -> Line<'static> {
        let row = &self.rows[index - self.row_window.map_or(0, |(first, _)| first)];
        let selected = self.selected == Some(index);
        let current = row.mark == Some(true);

        let compact_mark = !self.columns.is_empty() && cells < 20;
        let pointer = match (selected, compact_mark && current) {
            (true, _) => "▎ ",
            (false, true) => "✓ ",
            (false, false) => "  ",
        };
        let mark = match row.mark {
            _ if compact_mark => "",
            Some(true) => "✓ ",
            Some(false) => "  ",
            None => "",
        };
        let pointer_style = if selected {
            styles.accent().add_modifier(Modifier::BOLD)
        } else {
            styles.accent()
        };
        let mark_style = if current {
            if selected {
                styles.selection_fg().add_modifier(Modifier::BOLD)
            } else {
                styles.accent().add_modifier(Modifier::BOLD)
            }
        } else {
            Style::default()
        };

        let label_style = resolve_primary_style(row.tone, selected, current, styles);
        let detail_style = if selected {
            styles.text()
        } else {
            styles.dim()
        };
        let args_style = if selected {
            styles.text()
        } else {
            styles.meta()
        };
        let badge_style = if selected {
            styles.text()
        } else {
            styles.meta()
        };

        let room = cells.saturating_sub(POINTER + width(mark));
        let mut spans = vec![
            Span::styled(pointer, pointer_style),
            Span::styled(mark, mark_style),
        ];

        // Structured columns path (used by Sessions, Inbox, Agents, Models, Workspace, etc.)
        if !self.lead_columns.is_empty() || !self.columns.is_empty() {
            let lead_cost: usize = lead_widths
                .iter()
                .filter(|&&w| w > 0)
                .map(|&w| w + COL_GAP)
                .sum();
            let visible_trail: Vec<(usize, usize)> = trail_widths
                .iter()
                .copied()
                .enumerate()
                .filter(|&(_, w)| w > 0)
                .collect();
            let trail_cells_sum: usize = visible_trail.iter().map(|&(_, w)| w).sum();
            let inter_trail_gaps = visible_trail.len().saturating_sub(1) * COL_GAP;
            let trail_lead_gap = if visible_trail.is_empty() {
                0
            } else if room >= lead_cost + trail_cells_sum + inter_trail_gaps + COL_GAP + 2 {
                COL_GAP
            } else if room > lead_cost + trail_cells_sum + inter_trail_gaps {
                1
            } else {
                0
            };
            let trail_cost = trail_lead_gap + trail_cells_sum + inter_trail_gaps;

            for (idx, &col_w) in lead_widths.iter().enumerate() {
                if col_w == 0 {
                    continue;
                }
                let cell = row.lead_cells.get(idx);
                push_aligned_cell(
                    &mut spans,
                    cell,
                    col_w,
                    self.lead_columns[idx].align,
                    selected,
                    styles,
                );
                spans.push(Span::raw(" ".repeat(COL_GAP)));
            }

            let primary_room = room.saturating_sub(lead_cost + trail_cost);
            let mut primary_used = 0usize;
            if primary_room > 0 {
                if !row.custom_prefix.is_empty() {
                    let pref_w: usize = row.custom_prefix.iter().map(|s| width(&s.content)).sum();
                    if pref_w < primary_room {
                        primary_used += pref_w;
                        for sp in &row.custom_prefix {
                            spans.push(sp.clone());
                        }
                    }
                } else if !row.prefix.is_empty() {
                    let pref_w = width(&row.prefix);
                    if pref_w < primary_room {
                        let pref_style = if selected {
                            styles.text()
                        } else {
                            styles.card_rail()
                        };
                        primary_used += pref_w;
                        spans.push(Span::styled(row.prefix.clone(), pref_style));
                    }
                }

                let label_budget = primary_room.saturating_sub(primary_used);
                let args_clean = sanitize(&row.args);
                let label = row.fitted_label(label_budget);
                let lw = width(&label);
                spans.push(Span::styled(label, label_style));
                primary_used += lw;

                if !args_clean.is_empty() && primary_room > primary_used + 3 {
                    let arg =
                        wrap::truncate(&args_clean, primary_room.saturating_sub(primary_used + 1));
                    primary_used += 1 + width(&arg);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(arg, args_style));
                }
            }

            let trailing_pad = room.saturating_sub(lead_cost + primary_used + trail_cost);
            if trailing_pad > 0 && !visible_trail.is_empty() {
                spans.push(Span::raw(" ".repeat(trailing_pad)));
            }

            for (pos, &(idx, col_w)) in visible_trail.iter().enumerate() {
                let gap = if pos == 0 { trail_lead_gap } else { COL_GAP };
                if gap > 0 {
                    spans.push(Span::raw(" ".repeat(gap)));
                }
                let cell = row.cells.get(idx);
                push_aligned_cell(
                    &mut spans,
                    cell,
                    col_w.min(room),
                    self.columns[idx].align,
                    selected,
                    styles,
                );
            }

            return finish_row_line(spans, selected, styles);
        }

        // Simple rows (including the custom prefix used by /tree).
        let badge = sanitize(&row.badge);
        let badge_w = if !badge.is_empty() && room > width(&badge) + 12 {
            width(&badge)
        } else {
            0
        };
        let badge_reserve = if badge_w > 0 { badge_w + 2 } else { 0 };
        let body_room = room.saturating_sub(badge_reserve);

        let detail = sanitize(&row.detail);

        let args_clean = sanitize(&row.args);
        let used_in_body = match self.kind {
            Kind::Arrow => {
                let mut used = 0usize;
                if !row.custom_prefix.is_empty() {
                    used += row
                        .custom_prefix
                        .iter()
                        .map(|s| width(&s.content))
                        .sum::<usize>();
                    spans.extend(row.custom_prefix.iter().cloned());
                } else if !row.prefix.is_empty() {
                    used += width(&row.prefix);
                    spans.push(Span::styled(
                        row.prefix.clone(),
                        if selected {
                            styles.text()
                        } else {
                            styles.card_rail()
                        },
                    ));
                }
                let label = row.fitted_label(body_room.saturating_sub(used));
                used += width(&label);
                spans.push(Span::styled(label, label_style));
                if !args_clean.is_empty() && body_room > used + 3 {
                    let arg = wrap::truncate(&args_clean, body_room.saturating_sub(used + 1));
                    used += 1 + width(&arg);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(arg, args_style));
                }
                if !detail.is_empty() && body_room > used + 2 {
                    let d = wrap::truncate(&detail, body_room.saturating_sub(used + 1));
                    used += 1 + width(&d);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(d, detail_style));
                }
                used
            }
            Kind::Column => {
                let col_cap = column.min(body_room.saturating_sub(4).max(8));
                let label = row.fitted_label(col_cap);
                let mut left_w = width(&label);
                spans.push(Span::styled(label, label_style));
                if !args_clean.is_empty() && col_cap > left_w + 2 {
                    let arg = wrap::truncate(&args_clean, col_cap.saturating_sub(left_w + 1));
                    left_w += 1 + width(&arg);
                    spans.push(Span::raw(" "));
                    spans.push(Span::styled(arg, args_style));
                }
                let mut used = left_w;
                let detail_room = body_room.saturating_sub(column);
                if !detail.is_empty() && detail_room > 6 {
                    let gap = column.saturating_sub(left_w).max(1);
                    let d = wrap::truncate(&detail, body_room.saturating_sub(left_w + gap));
                    used = left_w + gap + width(&d);
                    spans.push(Span::raw(" ".repeat(gap)));
                    spans.push(Span::styled(d, detail_style));
                }
                used
            }
        };

        if badge_w > 0 {
            let pad = room.saturating_sub(used_in_body + badge_w).max(2);
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(Span::styled(badge.into_owned(), badge_style));
        }

        finish_row_line(spans, selected, styles)
    }
}

fn finish_row_line(spans: Vec<Span<'static>>, selected: bool, styles: Styles) -> Line<'static> {
    let line = Line::from(spans);
    if selected {
        let style = if styles.is_plain() {
            Style::new().add_modifier(Modifier::REVERSED)
        } else {
            styles.highlight()
        };
        line.style(style)
    } else {
        line
    }
}

/// Contrast-protected foreground for a row's primary label: neutral primary
/// text by default, crisp high-contrast `selection_fg + BOLD` when selected
/// (never blue-on-blue), while preserving semantic success/warning/failure.
fn resolve_primary_style(tone: Tone, selected: bool, current: bool, styles: Styles) -> Style {
    if selected {
        return match tone {
            Tone::Success => styles.success().add_modifier(Modifier::BOLD),
            Tone::Failure => styles.failure().add_modifier(Modifier::BOLD),
            Tone::Warning => styles.warning().add_modifier(Modifier::BOLD),
            Tone::Plain | Tone::Accent | Tone::Dim | Tone::Faint => {
                styles.selection_fg().add_modifier(Modifier::BOLD)
            }
        };
    }
    let base = match tone {
        Tone::Plain => styles.text(),
        Tone::Accent => styles.accent(),
        Tone::Dim => styles.dim(),
        Tone::Faint => styles.faint(),
        Tone::Success => styles.success(),
        Tone::Failure => styles.failure(),
        Tone::Warning => styles.warning(),
    };
    if current && matches!(tone, Tone::Plain | Tone::Dim | Tone::Accent) {
        base.add_modifier(Modifier::BOLD)
    } else {
        base
    }
}

/// Contrast-protected style for a secondary column cell or micro-glyph.
fn resolve_cell_style(tone: Tone, selected: bool, is_glyph: bool, styles: Styles) -> Style {
    if selected {
        return match tone {
            Tone::Success => styles.success().add_modifier(Modifier::BOLD),
            Tone::Failure => styles.failure().add_modifier(Modifier::BOLD),
            Tone::Warning => styles.warning().add_modifier(Modifier::BOLD),
            Tone::Accent if is_glyph => styles.selection_fg().add_modifier(Modifier::BOLD),
            Tone::Plain | Tone::Accent => styles.selection_fg(),
            Tone::Dim | Tone::Faint => styles.text(),
        };
    }
    match tone {
        Tone::Plain => styles.text(),
        Tone::Accent => styles.accent(),
        Tone::Dim => styles.dim(),
        Tone::Faint => styles.faint(),
        Tone::Success => styles.success(),
        Tone::Failure => styles.failure(),
        Tone::Warning => styles.warning(),
    }
}

fn push_aligned_cell(
    spans: &mut Vec<Span<'static>>,
    cell: Option<&Cell>,
    col_w: usize,
    align: Align,
    selected: bool,
    styles: Styles,
) {
    let Some(cell) = cell.filter(|c| !c.is_empty()) else {
        spans.push(Span::raw(" ".repeat(col_w)));
        return;
    };
    let glyph_w = cell.glyph.map_or(0, |(g, _)| width(g));
    let text_budget = col_w.saturating_sub(glyph_w);
    let clean = wrap::truncate(&sanitize(&cell.text), text_budget);
    let used = glyph_w + width(&clean);
    let pad = col_w.saturating_sub(used);

    if align == Align::Right && pad > 0 {
        spans.push(Span::raw(" ".repeat(pad)));
    }
    if let Some((glyph, g_tone)) = cell.glyph
        && glyph_w <= col_w
    {
        spans.push(Span::styled(
            glyph,
            resolve_cell_style(g_tone, selected, true, styles),
        ));
    }
    if !clean.is_empty() {
        spans.push(Span::styled(
            clean,
            resolve_cell_style(cell.tone, selected, false, styles),
        ));
    }
    if align == Align::Left && pad > 0 {
        spans.push(Span::raw(" ".repeat(pad)));
    }
}
