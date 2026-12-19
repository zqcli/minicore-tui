use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::*;
use crate::app::filter_list;
use crate::ui::theme::{Palette, Styles};
use crate::wrap::width;

fn text(line: &Line) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

fn capture(sheet: &Sheet, width: u16) -> Vec<String> {
    let styles = Styles::of(Palette::dark());
    sheet
        .lines(styles, width, sheet.height())
        .iter()
        .map(text)
        .collect()
}

fn rows(count: usize) -> Vec<Row> {
    (0..count)
        .map(|index| Row::new(format!("row {index:02}"), format!("{index:02}")))
        .collect()
}

#[test]
fn the_frame_carries_the_title_and_hints_above_with_breathing_room() {
    let sheet = Sheet::new("Title")
        .footer(vec![
            FooterItem::key("enter", "open"),
            FooterItem::key("esc", "close"),
        ])
        .status("3 sessions")
        .rows(rows(2))
        .selected(Some(0));
    // Top border (1) + hints (1) + divider (1) + top pad (1) + rows (2) + bottom pad (1) + bottom rule (1).
    assert_eq!(sheet.height(), 8);
    let lines = capture(&sheet, 40);
    assert_eq!(lines[0], format!("─ Title {} 3 sessions ─", "─".repeat(19)));
    assert!(lines[1].starts_with("  enter open "), "{:?}", lines[1]);
    assert!(lines[1].ends_with("esc close"), "{:?}", lines[1]);
    assert!(lines[2].starts_with("  ─"), "{:?}", lines[2]);
    assert_eq!(lines[3], "");
    assert_eq!(lines[4], "▎ row 00 00");
    assert_eq!(lines[5], "  row 01 01");
    assert_eq!(lines[6], "");
    assert_eq!(lines[7], "─".repeat(40));
}

#[test]
fn a_search_sheet_puts_the_toolbar_above_hints_and_divider() {
    let sheet = Sheet::new("Model")
        .search("gpt")
        .footer(vec![
            FooterItem::key("enter", "select"),
            FooterItem::key("esc", "close"),
        ])
        .rows(rows(1));
    let lines = capture(&sheet, 40);
    assert_eq!(lines[1], "  / gpt▌");
    assert!(
        lines[2].contains("enter select") && lines[2].contains("esc close"),
        "{lines:?}"
    );
    assert!(lines[3].starts_with("  ─"), "{lines:?}");
    assert_eq!(lines[4], "");
    assert!(lines[5].contains("row 00"), "{lines:?}");
    assert_eq!(lines[6], "");
}

#[test]
fn overflow_lists_render_a_tracked_scrollbar_and_top_progress_without_an_extra_row() {
    let palette = Palette::dark();
    let styles = Styles::of(palette);
    let sheet = Sheet::new("Models")
        .status("25 models")
        .rows(rows(25))
        .selected(Some(12));
    // Top border + top pad + MAX_ROWS + bottom pad + bottom border (no dedicated `(13/25)` line).
    assert_eq!(sheet.height(), 1 + 1 + MAX_ROWS as u16 + 1 + 1);
    let mut terminal = Terminal::new(TestBackend::new(40, sheet.height())).unwrap();
    let mut hit = SheetHitArea::default();
    terminal
        .draw(|frame| {
            hit = render_hit(frame, frame.area(), styles, &sheet);
        })
        .unwrap();
    let buffer = terminal.backend().buffer();
    let top: String = (0..40).map(|x| buffer[(x, 0)].symbol()).collect();
    assert!(top.contains("13/25 · 25 models"), "{top:?}");
    assert!(hit.scrollbar.is_some());
    let sb_x = 39;
    let track: String = (hit.list_y..hit.list_y + MAX_ROWS as u16)
        .map(|y| buffer[(sb_x, y)].symbol())
        .collect();
    assert!(track.contains('┃') && track.contains('│'), "{track:?}");
}

#[test]
fn a_short_list_has_no_scrollbar() {
    let styles = Styles::of(Palette::dark());
    let sheet = Sheet::new("Models").rows(rows(10)).selected(Some(3));
    let mut terminal = Terminal::new(TestBackend::new(30, sheet.height())).unwrap();
    let mut hit = SheetHitArea::default();
    terminal
        .draw(|frame| {
            hit = render_hit(frame, frame.area(), styles, &sheet);
        })
        .unwrap();
    assert!(hit.scrollbar.is_none());
}

#[test]
fn a_cramped_area_shrinks_the_list_and_keeps_the_selection() {
    let styles = Styles::of(Palette::dark());
    let sheet = Sheet::new("Models")
        .footer(vec![FooterItem::key("esc", "close")])
        .rows(rows(25))
        .selected(Some(20));
    let lines: Vec<String> = sheet.lines(styles, 30, 8).iter().map(text).collect();
    assert_eq!(lines.len(), 8);
    assert!(lines[1].contains("esc close"), "{:?}", lines[1]);
    assert!(lines.iter().any(|line| line.starts_with("▎ row 20")));
    assert_eq!(lines[7], "─".repeat(30));
}

#[test]
fn windowed_rows_preserve_rendering_selection_and_scrollbar_geometry() {
    let styles = Styles::of(Palette::dark());
    let build = |rows| {
        Sheet::new("Files")
            .footer(vec![FooterItem::key("enter", "open")])
            .columns(vec![ColumnSpec::right(6, 6, 32, 3)])
            .max_rows(8)
            .rows(rows)
    };
    for total in [0usize, 1, 8, 9, 25] {
        let all: Vec<_> = (0..total)
            .map(|index| {
                Row::new(format!("entry {index}"), "").cells(vec![Cell::new(
                    if index % 3 == 0 { "folder" } else { "file" },
                    Tone::Dim,
                )])
            })
            .collect();
        for selected in [0, total / 2, total.saturating_sub(1)] {
            let selection = (total > 0).then_some(selected);
            let window = filter_list::window(selected, total, 8);
            let full = build(all.clone()).selected(selection);
            let partial = build(Vec::new())
                .windowed_rows(all[window.clone()].to_vec(), window.start, total)
                .selected(selection);
            assert_eq!(full.height(), partial.height());
            for width in [20, 80] {
                for height in [4, 7, 12, 30] {
                    let mut full_terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                    let mut partial_terminal =
                        Terminal::new(TestBackend::new(width, height)).unwrap();
                    let mut expected = SheetHitArea::default();
                    let mut actual = SheetHitArea::default();
                    full_terminal
                        .draw(|frame| expected = render_hit(frame, frame.area(), styles, &full))
                        .unwrap();
                    partial_terminal
                        .draw(|frame| actual = render_hit(frame, frame.area(), styles, &partial))
                        .unwrap();
                    assert_eq!(
                        full_terminal.backend().buffer(),
                        partial_terminal.backend().buffer()
                    );
                    assert_eq!(expected, actual);
                }
            }
        }
    }
}

#[test]
fn structured_columns_align_vertically_and_protect_selected_contrast() {
    for palette in [Palette::dark(), Palette::light()] {
        let styles = Styles::of(palette);
        let sheet = Sheet::new("Sessions")
            .columns(vec![
                ColumnSpec::left(8, 12, 48, 2),
                ColumnSpec::right(3, 5, 30, 3),
            ])
            .rows(vec![
                Row::new("Alpha session", "").mark(true).cells(vec![
                    Cell::with_glyph("● ", Tone::Warning, "paused", Tone::Dim),
                    Cell::new("now", Tone::Faint),
                ]),
                Row::new("Beta", "").mark(false).cells(vec![
                    Cell::with_glyph("○ ", Tone::Faint, "idle", Tone::Faint),
                    Cell::new("12m", Tone::Faint),
                ]),
            ])
            .selected(Some(0));
        let mut terminal = Terminal::new(TestBackend::new(60, sheet.height())).unwrap();
        let mut hit = SheetHitArea::default();
        terminal
            .draw(|frame| hit = render_hit(frame, frame.area(), styles, &sheet))
            .unwrap();
        let buf = terminal.backend().buffer();
        let row0 = hit.list_y;
        let row1 = hit.list_y + 1;
        // Unselected rows inherit the terminal's native background (`Color::Reset`), matching the transcript.
        assert_eq!(buf[(5, row1)].bg, ratatui::style::Color::Reset);
        // Selected row gets selection_bg + high-contrast selection_fg + BOLD.
        let sel_label = &buf[(4, row0)];
        assert_eq!(sel_label.bg, palette.selection_bg);
        assert_eq!(sel_label.fg, palette.selection_fg);
        assert!(sel_label.modifier.contains(Modifier::BOLD));
        // Both rows align their status dot at the exact same x column.
        let dot0 = (0..60).find(|&x| buf[(x, row0)].symbol() == "●");
        let dot1 = (0..60).find(|&x| buf[(x, row1)].symbol() == "○");
        assert_eq!(dot0, dot1);
        assert!(dot0.is_some());
    }
}

#[test]
fn toolbar_combines_filter_and_clickable_tabs_on_one_row() {
    let styles = Styles::of(Palette::dark());
    let sheet = Sheet::new("Inbox")
        .filter_bar(FilterBar::filter("", false).placeholder("filter"))
        .tabs(vec![
            TabItem::new(0, "All (3)", true),
            TabItem::new(1, "Agent (1)", false),
            TabItem::new(2, "User (2)", false),
        ])
        .rows(rows(2));
    let mut terminal = Terminal::new(TestBackend::new(80, sheet.height())).unwrap();
    let mut hit = SheetHitArea::default();
    terminal
        .draw(|frame| {
            hit = render_hit(frame, frame.area(), styles, &sheet);
        })
        .unwrap();
    assert_eq!(hit.tabs.len(), 3);
    assert!(hit.filter.is_some());
    // Row 0: title, row 1: toolbar, row 2: section divider, row 3: top breathing pad, row 4: list.
    assert_eq!(hit.list_y, 4);
    let tab1 = hit.tabs[1].0;
    assert_eq!(hit.tab_at(tab1.x + 1, tab1.y), Some(1));
}

#[test]
fn toolbar_uses_the_same_cell_budget_for_drawing_and_clicks() {
    let styles = Styles::of(Palette::dark());
    let sheet = Sheet::new("Tabs")
        .filter_bar(FilterBar::filter("", false))
        .tabs(vec![
            TabItem::new(0, "宽", false),
            TabItem::new(9, "X", false),
        ]);
    let draw = |sheet: &Sheet, width, height| {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut hit = SheetHitArea::default();
        terminal
            .draw(|frame| {
                hit = render_hit(frame, frame.area(), styles, sheet);
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let row: String = (0..width).map(|x| buf[(x, 1)].symbol()).collect();
        (hit, row)
    };
    // The labels occupy 4 + 3 cells, including their inactive padding.
    let (wide, row) = draw(&sheet, 25, 3);
    assert!(wide.in_filter(15, 1));
    assert!(!wide.in_filter(16, 1));
    assert_eq!(wide.tab_at(17, 1), None);
    assert_eq!(wide.tab_at(18, 1), Some(0));
    assert_eq!(wide.tab_at(21, 1), Some(0));
    assert_eq!(wide.tab_at(22, 1), Some(9));
    assert!(!row.contains('['));
    assert!(capture(&sheet, 25)[1].ends_with(" 宽  X "));

    let (narrow, _) = draw(&sheet, 24, 3);
    assert!(narrow.filter.is_none());
    assert_eq!(narrow.tab_at(2, 1), Some(0));
    assert_eq!(narrow.tab_at(6, 1), Some(9));
    let (clipped, _) = draw(&sheet, 7, 3);
    assert_eq!(clipped.tabs[1].0.width, 1);
    assert_eq!(clipped.tab_at(7, 1), None);

    let sheet = sheet.search("q");
    let (filtered, row) = draw(&sheet, 24, 3);
    assert!(filtered.in_filter(23, 1));
    assert!(filtered.tabs.is_empty());
    assert!(!row.contains('宽'));
    let (hidden, _) = draw(&sheet, 25, 2);
    assert!(hidden.filter.is_none() && hidden.tabs.is_empty());
}

#[test]
fn structured_footer_renders_prompts_without_bolding_first_word_as_key() {
    let palette = Palette::dark();
    let styles = Styles::of(palette);
    let line = hint_line_items(
        &[
            FooterItem::prompt("Remove queued message?", Tone::Failure),
            FooterItem::key("y", "remove"),
            FooterItem::key("n/esc", "cancel"),
        ],
        styles,
        72,
    );
    let rendered = text(&line);
    assert!(rendered.contains("Remove queued message?"), "{rendered:?}");
    assert!(rendered.ends_with("n/esc cancel"), "{rendered:?}");
    // Entire prompt span uses failure color (not split on first space).
    assert!(
        line.spans
            .iter()
            .any(|s| s.content == "Remove queued message?" && s.style.fg == Some(palette.failure))
    );
}

#[test]
fn path_rows_keep_the_directory_marker_within_the_label_budget() {
    let row = Row::path("very-long-parent/目录/");
    assert_eq!(row.fitted_label(0), "");
    assert_eq!(row.fitted_label(1), "/");
    assert_eq!(row.fitted_label(7), "…/目录/");
    assert_eq!(Row::path("../").fitted_label(3), "../");
    assert_eq!(Row::new("abcdef/", "").fitted_label(4), "abc…");
    let sheet = Sheet::new("Workspace")
        .columns(vec![ColumnSpec::right(6, 6, 38, 3)])
        .rows(vec![Row::path(format!("{}tail/", "x".repeat(60)))]);
    for width in [32, 48] {
        assert!(capture(&sheet, width).iter().any(|s| s.contains("tail/")));
    }
}

#[test]
fn left_path_elision_keeps_trailing_directory_segments() {
    assert_eq!(
        elide_path_left(
            "~/.gemini/antigravity-cli/brain/scratch/live_0143_audit/demo-infra",
            32
        ),
        "…/live_0143_audit/demo-infra"
    );
    assert_eq!(elide_path_left("~/short", 20), "~/short");
    assert_eq!(elide_path_left("a-very-long-single-name", 10), "…ngle-name");
}

#[test]
fn the_border_uses_the_border_colour_across_the_width() {
    let palette = Palette::dark();
    let styles = Styles::of(palette);
    let sheet = Sheet::new("T");
    let mut terminal = Terminal::new(TestBackend::new(20, sheet.height())).unwrap();
    terminal
        .draw(|frame| render(frame, frame.area(), styles, &sheet))
        .unwrap();
    let buffer = terminal.backend().buffer();
    let last = sheet.height() - 1;
    for (x, y) in [(0u16, 0u16), (19, 0), (0, last), (19, last)] {
        assert_eq!(buffer[(x, y)].symbol(), "─");
        assert_eq!(buffer[(x, y)].fg, palette.border);
    }
}

#[test]
fn control_characters_never_reach_the_terminal() {
    let sheet = Sheet::new("Ti\u{1b}]52;x\u{7}tle")
        .footer(vec![FooterItem::prompt("h\u{1b}[2Jint", Tone::Plain)])
        .rows(vec![Row::new("a\u{1b}[31mred", "b\u{7}")]);
    let joined = capture(&sheet, 60).join("\n");
    assert!(joined.contains("hint"), "{joined:?}");
    assert!(!joined.contains('\u{1b}'), "{joined:?}");
    assert!(!joined.contains('\u{7}'), "{joined:?}");
}

#[test]
fn truncation_keeps_the_leading_cells_and_marks_the_cut() {
    assert_eq!(truncate("short", 10), "short");
    assert_eq!(truncate("abcdef", 4), "abc…");
    assert_eq!(truncate("abcdef", 0), "");
    assert_eq!(truncate("中文中文", 5), "中文…");
}

#[test]
fn fixed_notes_height_prevents_sheet_height_bounce() {
    let short = Sheet::new("Sessions")
        .rows(rows(3))
        .notes(vec![Line::raw("  meta")])
        .notes_height(2);
    let full = Sheet::new("Sessions")
        .rows(rows(3))
        .notes(vec![Line::raw("  meta"), Line::raw("  › preview")])
        .notes_height(2);
    let tall = Sheet::new("Sessions")
        .rows(rows(3))
        .notes(vec![
            Line::raw("  meta"),
            Line::raw("  line 2"),
            Line::raw("  line 3"),
        ])
        .notes_height(2);
    assert_eq!(short.height(), full.height());
    assert_eq!(full.height(), tall.height());
    assert_eq!(capture(&short, 40).len(), usize::from(short.height()));
}

#[test]
fn body_text_wraps_instead_of_being_cut() {
    let lines = body_lines(
        "Write to src/main.rs and then run the tests?",
        20,
        Style::default(),
    );
    assert!(lines.len() > 1);
    for line in &lines {
        assert!(width(&text(line)) <= 20);
    }
}

#[test]
fn input_only_and_confirm_sheets_adapt_header_divider_and_breathing_room() {
    // Input-only sheet (Find / Rename): no dangling divider below hints.
    let find = Sheet::new("Find")
        .status("1 of 4")
        .filter_bar(FilterBar::filter("needle", true))
        .footer(vec![
            FooterItem::key("enter", "next"),
            FooterItem::key("esc", "close"),
        ]);
    assert_eq!(find.height(), 4);
    let find_lines = capture(&find, 44);
    assert_eq!(find_lines[1], "  / needle▌");
    assert!(
        find_lines[2].contains("enter next") && find_lines[2].ends_with("esc close"),
        "{find_lines:?}"
    );
    assert_eq!(find_lines[3], "─".repeat(44));

    // Notes-only sheet (Confirm): header hints + divider + breathing pads around notes.
    let confirm = Sheet::new("Close Session")
        .notes(vec![Line::raw("  Close current session?")])
        .footer(vec![
            FooterItem::key("y", "confirm"),
            FooterItem::key("n/esc", "cancel"),
        ]);
    assert_eq!(confirm.height(), 7);
    let confirm_lines = capture(&confirm, 44);
    assert!(confirm_lines[1].contains("y confirm") && confirm_lines[1].ends_with("n/esc cancel"));
    assert!(confirm_lines[2].starts_with("  ─"));
    assert_eq!(confirm_lines[3], "");
    assert_eq!(confirm_lines[4], "  Close current session?");
    assert_eq!(confirm_lines[5], "");
    assert_eq!(confirm_lines[6], "─".repeat(44));
}
