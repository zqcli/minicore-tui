use super::*;
use crate::ui::theme::Palette;

fn styles() -> Styles {
    Styles::of(Palette::dark())
}

fn plain(text: &str, width: usize) -> Vec<String> {
    render_reply(text, width, &styles(), Style::default())
        .iter()
        .map(|line| line.to_string())
        .collect()
}

fn styled(text: &str, width: usize) -> Vec<Line<'static>> {
    render(text, width, &styles(), Style::default())
}

/// The style of the first span containing `needle`.
fn style_of(lines: &[Line<'static>], needle: &str) -> Style {
    lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.content.contains(needle))
        .unwrap_or_else(|| panic!("no span with {needle:?} in {lines:?}"))
        .style
}

#[test]
fn headings_use_the_heading_style_by_level() {
    let source = "# One\n\n## Two\n\n### Three\n\n#### Four";
    assert_eq!(
        plain(source, 40),
        ["One", "", "Two", "", "Three", "", "Four"]
    );
    let lines = styled(source, 40);
    let heading = styles().heading();
    assert_eq!(style_of(&lines, "One"), heading);
    assert_eq!(style_of(&lines, "Two"), styles().bold());
    // Deeper levels step down cleanly without noisy underlines.
    assert_eq!(
        style_of(&lines, "Three"),
        styles().dim().add_modifier(Modifier::BOLD)
    );
    assert!(heading.add_modifier.contains(Modifier::BOLD));
    assert_eq!(heading.fg, Some(Palette::dark().heading));
}

#[test]
fn renders_setext_headings() {
    assert_eq!(plain("Title\n=====\n\nbody", 40), ["Title", "", "body"]);
}

#[test]
fn inline_code_is_colored_without_backticks() {
    assert_eq!(plain("Use `cargo test` now.", 40), ["Use cargo test now."]);
    let lines = styled("Use `cargo test` now.", 40);
    assert_eq!(style_of(&lines, "cargo test"), styles().code());
    assert_eq!(style_of(&lines, "cargo test").bg, None);
    let heading = styled("## Run `x`", 40);
    assert_eq!(
        style_of(&heading, "x"),
        styles().heading().patch(styles().code()),
        "code inside a heading keeps the heading weight"
    );
}

#[test]
fn bold_italic_and_strikethrough_add_modifiers() {
    let lines = styled("**b** *i* ~~s~~ ***bi***", 40);
    assert_eq!(plain("**b** *i* ~~s~~ ***bi***", 40), ["b i s bi"]);
    assert_eq!(style_of(&lines, "b").add_modifier, Modifier::BOLD);
    assert_eq!(style_of(&lines, "i").add_modifier, Modifier::ITALIC);
    assert_eq!(style_of(&lines, "s").add_modifier, Modifier::CROSSED_OUT);
    assert_eq!(
        style_of(&lines, "bi").add_modifier,
        Modifier::BOLD | Modifier::ITALIC
    );
}

#[test]
fn dark_mocha_distinguishes_inline_code_from_links_without_changing_light() {
    use ratatui::style::Color;

    let input = "`example` [docs](https://example.test)";
    for (palette, code, link) in [
        (
            Palette::dark(),
            Color::Rgb(0xcb, 0xa6, 0xf7),
            Color::Rgb(0x89, 0xb4, 0xfa),
        ),
        (
            Palette::light(),
            Color::Rgb(0x1e, 0x66, 0xf5),
            Color::Rgb(0x1e, 0x66, 0xf5),
        ),
    ] {
        let styles = Styles::of(palette);
        let lines = render(input, 80, &styles, styles.text());
        assert_eq!(style_of(&lines, "example").fg, Some(code));
        let link_style = style_of(&lines, "docs");
        assert_eq!(link_style.fg, Some(link));
        assert!(link_style.add_modifier.contains(Modifier::UNDERLINED));
    }
}

#[test]
fn renders_links_with_their_target_once() {
    assert_eq!(
        plain("see [the docs](https://example.com/docs) here", 80),
        ["see the docs (https://example.com/docs) here"]
    );
    assert_eq!(
        plain("[https://example.com](https://example.com)", 60),
        ["https://example.com"]
    );
    assert_eq!(
        plain("[**bold** label](https://x.y)", 60),
        ["bold label (https://x.y)"],
        "a label of several spans is compared as a whole"
    );
    let lines = styled("see [the docs](https://example.com/docs)", 80);
    assert_eq!(style_of(&lines, "the docs"), styles().link());
    assert_eq!(style_of(&lines, "(https"), styles().dim());
}

#[test]
fn list_bullets_take_the_bullet_color() {
    assert_eq!(plain("- one\n- two", 40), ["- one", "- two"]);
    assert_eq!(plain("1. first\n2. second", 40), ["1. first", "2. second"]);
    assert_eq!(plain("3. three\n4. four", 40), ["3. three", "4. four"]);
    let lines = styled("- one\n\n1. first", 40);
    assert_eq!(style_of(&lines, "- "), styles().meta());
    assert_eq!(style_of(&lines, "1. "), styles().meta());
}

#[test]
fn nested_lists_indent_four_spaces_per_level() {
    let lines = plain("- one\n- two\n  - nested\n    - deeper\n- three", 40);
    assert_eq!(
        lines,
        [
            "- one",
            "- two",
            "    - nested",
            "        - deeper",
            "- three"
        ]
    );
    let ordered = plain("1. a\n   - b\n2. c", 40);
    assert_eq!(ordered, ["1. a", "    - b", "2. c"]);
}

#[test]
fn wrapped_items_align_under_their_text() {
    assert_eq!(
        plain("- alpha beta gamma delta", 12),
        ["- alpha beta", "  gamma", "  delta"]
    );
    assert_eq!(
        plain("- top\n  - alpha beta gamma", 16),
        ["- top", "    - alpha beta", "      gamma"]
    );
    assert_eq!(
        plain("- [ ] alpha beta gamma", 16),
        ["☐ alpha beta", "  gamma"]
    );
}

#[test]
fn task_boxes_replace_the_bullet() {
    let lines = styled("- [x] done\n- [ ] todo", 40);
    assert_eq!(plain("- [x] done\n- [ ] todo", 40), ["☑ done", "☐ todo"]);
    assert_eq!(style_of(&lines, "☑ "), styles().meta());
    assert_eq!(style_of(&lines, "done"), Style::default());
}

#[test]
fn loose_list_items_are_separated_by_one_blank_line() {
    assert_eq!(
        plain("- a\n\n- b\n\n- c\n\nafter", 40),
        ["- a", "", "- b", "", "- c", "", "after"]
    );
}

#[test]
fn hard_breaks_in_an_item_continue_under_the_text() {
    assert_eq!(plain("- a  \n  b", 40), ["- a", "  b"]);
}

#[test]
fn block_quotes_draw_a_border_and_italic_dim_text() {
    assert_eq!(plain("> quoted text", 40), ["│ quoted text"]);
    assert_eq!(plain("> a\n>\n> b", 40), ["│ a", "│", "│ b"]);
    assert_eq!(plain("> a\n> > b", 40), ["│ a", "│", "│ │ b"]);
    let lines = styled("> **q**", 40);
    assert_eq!(style_of(&lines, "│ "), styles().faint());
    assert_eq!(
        style_of(&lines, "q"),
        styles()
            .dim()
            .add_modifier(Modifier::ITALIC | Modifier::BOLD)
    );
    let wrapped = plain("> alpha beta gamma", 12);
    assert_eq!(wrapped, ["│ alpha beta", "│ gamma"]);
}

#[test]
fn rules_span_the_width_up_to_eighty_cells() {
    let rule = plain("a\n\n---\n\nb", 10);
    assert_eq!(rule, ["a", "", "─".repeat(10).as_str(), "", "b"]);
    assert_eq!(plain("---", 120), ["─".repeat(80)]);
    assert_eq!(style_of(&styled("---", 20), "─"), styles().faint());
}

#[test]
fn closed_mermaid_renders_chinese_flowcharts_and_sequences() {
    for fence in ["```", "~~~~"] {
        for source in [
            "flowchart LR\n  A[主会话] <--> B[子代理]",
            "sequenceDiagram\n  participant A as 主会话\n  participant B as 子代理\n  A->>B: 请求\n  B-->>A: 回复",
        ] {
            let rows = plain(&format!("{fence}mermaid\n{source}\n{fence}"), 80);
            assert_eq!(rows[0], "│ ↗ Mermaid preview");
            assert!(rows.iter().all(|row| wrap::width(row) <= 80));
            let text = rows.join("\n");
            assert!(text.contains("主会话") && text.contains("子代理"), "{text}");
            assert!(text.contains('─'), "{text}");
            assert!(text.contains('◄') && text.contains('►'), "{text}");
            assert!(!text.contains(source.lines().next().unwrap()), "{text}");
        }
    }
}

#[test]
fn open_unsupported_or_nested_mermaid_keeps_source() {
    let flow = "```mermaid\nflowchart LR\n  A[Long label] --> B[Other label]";
    for (source, width) in [
        (flow.to_owned(), 80),
        (format!("{flow}\n    ```"), 80),
        (
            "> ```mermaid\n> flowchart LR\n> A --> B\n> ```".to_owned(),
            80,
        ),
        ("```mermaid\npie\n\"A\" : 1\n```".to_owned(), 80),
    ] {
        let rows = plain(&source, width);
        assert!(rows[0].contains("mermaid") && !rows[0].contains("preview"));
        assert!(rows.iter().all(|row| wrap::width(row) <= width));
    }
}

#[test]
fn wide_mermaid_keeps_a_link_and_click_ordinals_skip_unsupported_fences() {
    let text = "```mermaid\npie\n\"A\" : 1\n```\n\n```mermaid\nflowchart LR\nA --> B\n```\n\n```mermaid\nsequenceDiagram\nparticipant A as Long label\nparticipant B as Other label\nA->>B: request\n```";
    let rows = render_reply(text, 12, &styles(), Style::default());
    assert_eq!(rows.iter().filter_map(preview_columns).count(), 2);
    assert!(
        rows.iter()
            .any(|row| row.to_string().contains("sequenceDi"))
    );
    assert!(preview_source(text, 0).unwrap().starts_with("flowchart LR"));
    assert!(
        preview_source(text, 1)
            .unwrap()
            .starts_with("sequenceDiagram")
    );
    assert_eq!(preview_source(text, 2), None);
}

#[test]
fn mermaid_stream_waits_for_a_complete_closing_line() {
    let styles = styles();
    let mut stream = StreamRenderer::new(80, styles.text()).previews();
    stream.push("```mermaid\nflowchart LR\nA --> B\n");
    assert_eq!(stream.rows(&styles)[0][0].to_string(), "│ mermaid");
    stream.push("```");
    assert_eq!(stream.rows(&styles)[0][0].to_string(), "│ mermaid");
    stream.push("\n");
    assert_eq!(
        stream.rows(&styles)[0][0].to_string(),
        "│ ↗ Mermaid preview"
    );
    stream.push("\nThen continue.");
    assert_eq!(
        stream.rows(&styles)[0][0].to_string(),
        "│ ↗ Mermaid preview"
    );
}

#[test]
fn code_blocks_name_their_language_and_indent_the_body_without_fences() {
    let lines = plain("```rust\nfn main() {\n    body();\n}\n```", 40);
    assert_eq!(lines, ["│ rust", "│ fn main() {", "│     body();", "│ }"]);
    let rendered = styled("```py\nx = 1\n```", 40);
    assert_eq!(style_of(&rendered, "py").fg, styles().faint().fg);
    assert_eq!(style_of(&rendered, "x = 1"), styles().code_block());
    assert!(
        rendered
            .iter()
            .flat_map(|line| line.spans.iter())
            .all(|span| span.style.bg.is_none())
    );
    assert_eq!(plain("```\na\n\nb\n```", 40), ["│ a", "│", "│ b"]);
    assert_eq!(
        plain("```\nabcdefghij\n```", 8),
        ["│ abcdef", "│ ghij"],
        "long code lines break by cells and keep the chrome rail"
    );
}

#[test]
fn code_blocks_in_list_items_follow_the_item_text() {
    assert_eq!(
        plain("- run:\n\n  ```sh\n  ls\n  ```", 40),
        ["- run:", "  sh", "    ls"]
    );
}

#[test]
fn tables_draw_a_box_with_bold_headers_and_one_header_rule() {
    let lines = plain("| name | value |\n|---|---|\n| a | 1 |\n| bb | 22 |\n", 60);
    assert_eq!(
        lines,
        [
            "┌──────┬───────┐",
            "│ name │ value │",
            "├──────┼───────┤",
            "│ a    │ 1     │",
            "│ bb   │ 22    │",
            "└──────┴───────┘",
        ]
    );
    let rendered = styled("| h |\n|---|\n| `c` |", 40);
    assert!(
        style_of(&rendered, "h")
            .add_modifier
            .contains(Modifier::BOLD)
    );
    assert_eq!(style_of(&rendered, "c"), styles().code());
}

#[test]
fn shrunk_tables_wrap_the_widest_column() {
    let source = "| k | description |\n|---|---|\n| a | one two three four |\n";
    let lines = plain(source, 20);
    assert!(
        lines.iter().all(|line| wrap::width(line) <= 20),
        "{lines:?}"
    );
    assert_eq!(
        lines,
        [
            "┌───┬──────────────┐",
            "│ k │ description  │",
            "├───┼──────────────┤",
            "│ a │ one two      │",
            "│   │ three four   │",
            "└───┴──────────────┘",
        ]
    );
}

#[test]
fn table_cells_take_inline_html_and_breaks() {
    let text = plain("| A | B |\n|---|---|\n| x | y<br>z |\n\nAfter.", 40);
    assert!(text.iter().any(|row| row.contains("yz")), "{text:?}");
    assert_eq!(text.last().unwrap(), "After.");
    assert_eq!(text[text.len() - 2], "");
}

#[test]
fn renders_narrow_tables_as_labelled_lines() {
    let lines = plain("| name | value |\n|---|---|\n| aa | 1 |\n", 12);
    let joined = lines.join("\n");
    assert!(joined.contains("name: aa"), "{joined}");
    assert!(joined.contains("value: 1"), "{joined}");
}

#[test]
fn drops_html_tags_instead_of_leaking_markup() {
    assert_eq!(plain("a <b>bold</b> word", 40), ["a bold word"]);
}

#[test]
fn wraps_prose_between_words() {
    let lines = plain("alpha beta gamma delta epsilon zeta", 12);
    assert!(lines.iter().all(|line| wrap::width(line) <= 12));
    assert_eq!(lines.join(" "), "alpha beta gamma delta epsilon zeta");
}

#[test]
fn exactly_one_blank_row_follows_every_block_but_the_last() {
    let source =
        "# head\n\npara\n- item\n\n> quote\n\n---\n\n```\ncode\n```\n\n| a |\n|---|\n| b |\n\nend";
    assert_eq!(
        plain(source, 20),
        [
            "head",
            "",
            "para",
            "",
            "- item",
            "",
            "│ quote",
            "",
            "─".repeat(20).as_str(),
            "",
            "│ code",
            "",
            "┌───┐",
            "│ a │",
            "├───┤",
            "│ b │",
            "└───┘",
            "",
            "end",
        ]
    );
    assert_eq!(
        plain("first\n\nsecond\n\nthird", 40),
        ["first", "", "second", "", "third"]
    );
    assert_eq!(plain("- item\n\npara", 40), ["- item", "", "para"]);
}

#[test]
fn strips_ansi_from_agent_text() {
    assert_eq!(plain("\u{1b}[31mred\u{1b}[0m text", 40), ["red text"]);
}

#[test]
fn narrow_width_falls_back_to_plain_wrapping() {
    let lines = plain("some text here", 3);
    assert!(lines.iter().all(|line| wrap::width(line) <= 3));
}

#[test]
fn cjk_bold_adjacent_to_fullwidth_punctuation_renders_bold_outside_code() {
    let lines = styled("**提示：**另有内容，以及这是**「重点」**说明。", 80);
    assert_eq!(
        plain("**提示：**另有内容，以及这是**「重点」**说明。", 80),
        ["提示：另有内容，以及这是「重点」说明。"]
    );
    assert_eq!(style_of(&lines, "提示：").add_modifier, Modifier::BOLD);
    assert_eq!(style_of(&lines, "「重点」").add_modifier, Modifier::BOLD);
    assert_eq!(style_of(&lines, "另有").add_modifier, Modifier::empty());
    assert_eq!(
        plain("Keep `**提示：**另有` literal.", 80),
        ["Keep **提示：**另有 literal."]
    );
    assert_eq!(plain("```\n**提示：**另有\n```", 80), ["│ **提示：**另有"]);
}

#[test]
fn cjk_emphasis_does_not_leak_markers_into_indented_code() {
    assert_eq!(plain("    **提示：**另有", 80), ["│ **提示：**另有"]);
    assert_eq!(
        plain("**提示：**正文\n\n    **提示：**代码", 80),
        ["提示：正文", "", "│ **提示：**代码"]
    );
}

#[test]
fn literal_private_use_characters_remain_in_code_and_text() {
    assert_eq!(plain("literal \u{E000}", 80), ["literal \u{E000}"]);
    assert_eq!(
        plain("    \u{E000} **提示：**代码", 80),
        ["│ \u{E000} **提示：**代码"]
    );
    assert_eq!(
        plain("`\u{E000} **提示：**代码`", 80),
        ["\u{E000} **提示：**代码"]
    );
}
