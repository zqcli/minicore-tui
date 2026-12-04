use super::*;

#[test]
fn clearing_while_still_typing_can_be_undone() {
    let mut editor = Composer::new();
    for ch in "长草稿".chars() {
        editor.type_char(ch);
    }
    editor.clear();
    assert!(editor.is_empty());
    assert!(editor.undo());
    assert_eq!(editor.text(), "长草稿");
}

#[test]
fn bounded_pastes_validate_normalized_bytes_without_losing_the_existing_selection() {
    let mut editor = Composer::new();
    editor.insert("abcd");
    assert!(!editor.insert_bounded("\t", 6));
    assert_eq!(editor.text(), "abcd");
    editor.extend_selection(Composer::move_home);
    assert!(editor.insert_bounded("\t", 6));
    assert_eq!(editor.text(), "    ");
    assert!(editor.undo());
    assert_eq!(editor.text(), "abcd");
}

fn composer(text: &str) -> Composer {
    let mut composer = Composer::new();
    composer.set_text(text);
    composer
}

fn move_to_start(composer: &mut Composer) {
    while composer.move_up() {}
    composer.move_home();
}

fn big_paste(lines: usize) -> String {
    (0..lines).map(|i| format!("line {i}\n")).collect()
}

fn submit_all(c: &mut Composer, prompts: &[&str]) {
    for prompt in prompts {
        c.insert(prompt);
        c.submit();
    }
}

#[test]
fn a_paste_chip_survives_a_history_round_trip() {
    let payload = big_paste(15);
    let mut c = Composer::new();
    c.insert(&payload);
    c.submit();
    c.insert("half typed ");
    c.insert(&payload);
    let draft = c.display();

    assert!(c.history_prev());
    assert_eq!(c.display(), "[paste #1 +15 lines]", "the recalled prompt");
    assert_eq!(c.text(), payload);
    assert!(c.history_next());
    assert_eq!(c.display(), draft, "the live draft keeps its chip");
    assert_eq!(c.pastes().len(), 1);
}

#[test]
fn a_repeated_prompt_is_recorded_once() {
    let mut c = Composer::new();
    submit_all(&mut c, &["same", "same", "other", "same"]);
    let mut recalled = Vec::new();
    while c.history_prev() {
        recalled.push(c.text().to_owned());
    }
    assert_eq!(recalled, ["same", "other", "same"]);
}

#[test]
fn history_records_restore_prompts_and_chips_in_a_new_composer() {
    let payload = big_paste(15);
    let mut c = Composer::new();
    submit_all(&mut c, &["first", "second\nline"]);
    c.insert("before ");
    c.insert(&payload);
    c.insert(" after");
    c.submit();

    let mut restarted = Composer::with_history(c.history_records());
    assert!(restarted.history_prev());
    assert_eq!(restarted.display(), "before [paste #1 +15 lines] after");
    assert_eq!(restarted.text(), format!("before {payload} after"));
    assert!(restarted.history_prev());
    assert_eq!(restarted.text(), "second\nline");
    assert!(restarted.history_prev());
    assert_eq!(restarted.text(), "first");
    assert!(!restarted.history_prev());
}

#[test]
fn history_records_keep_only_the_newest_prompts() {
    let mut c = Composer::new();
    for index in 0..HISTORY_STEPS + 5 {
        c.insert(&format!("prompt {index}"));
        c.submit();
    }
    let saved = c.history_records();
    assert_eq!(saved.len(), HISTORY_STEPS);
    assert_eq!(saved[0].text, "prompt 5");
    assert_eq!(
        saved.last().unwrap().text,
        format!("prompt {}", HISTORY_STEPS + 4)
    );
}

#[test]
fn oversized_history_remains_recallable_but_is_not_saved() {
    let mut c = Composer::new();
    let limit = "x".repeat(MAX_RECORD_BYTES);
    let oversized = format!("{limit}é");
    submit_all(&mut c, &[&limit, &oversized]);

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.jsonl");
    crate::prompt_history::save(&path, &c.history_records()).unwrap();
    let saved = crate::prompt_history::load(&path);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].text, limit);
    assert!(c.history_prev());
    assert_eq!(c.text(), oversized);
}

#[test]
fn a_damaged_chip_range_in_the_file_leaves_plain_text() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("history.jsonl");
    std::fs::write(
        &file,
        "{\"text\":\"héllo\",\"pastes\":[{\"start\":0,\"end\":2}]}\n",
    )
    .unwrap();
    let mut c = Composer::with_history(crate::prompt_history::load(&file));
    assert!(c.history_prev());
    assert_eq!(c.text(), "héllo");
    assert!(c.pastes().is_empty());
}

#[test]
fn the_version_moves_with_the_text_and_not_with_the_cursor() {
    let mut c = composer("one\ntwo");
    let before = c.version();
    c.move_up();
    c.move_home();
    c.move_word_right();
    assert_eq!(c.version(), before, "moving is not an edit");
    c.type_char('x');
    assert_ne!(c.version(), before);
    let typed = c.version();
    assert!(c.undo());
    assert_ne!(c.version(), typed, "undo changes the text too");
}

#[test]
fn undo_memory_is_bounded_for_a_large_draft() {
    let mut c = composer(&"x".repeat(UNDO_BYTES / 4));
    for _ in 0..40 {
        c.insert("y");
    }
    assert!(c.undo.len() <= 4, "kept {} steps", c.undo.len());
    assert!(c.undo(), "the newest step is always kept");
}

#[test]
fn delete_word_right_removes_the_next_word_and_is_one_undo_step() {
    let mut c = composer("alpha beta  gamma");
    c.end_gesture();
    move_to_start(&mut c);
    c.delete_word_right();
    assert_eq!(c.text(), " beta  gamma");
    c.delete_word_right();
    assert_eq!(c.text(), "  gamma");
    assert_eq!(c.cursor(), 0);
    assert!(c.undo());
    assert_eq!(c.text(), " beta  gamma");
    c.move_end();
    c.delete_word_right();
    assert_eq!(c.text(), " beta  gamma", "nothing after the cursor");
}

#[test]
fn delete_word_right_stops_before_a_chip_and_then_takes_it_whole() {
    let mut c = composer("ab");
    c.insert(&big_paste(12));
    c.insert(" tail");
    move_to_start(&mut c);
    c.delete_word_right();
    assert_eq!(c.display(), "[paste #1 +12 lines] tail");
    c.delete_word_right();
    assert_eq!(
        c.display(),
        " tail",
        "the whole chip, not a line of its payload"
    );
    assert!(c.pastes().is_empty());
}

#[test]
fn pasted_text_is_normalized_before_it_reaches_the_agent() {
    let mut c = Composer::new();
    c.insert("one\r\ntwo\rthree\tfour\u{7}five");
    assert_eq!(c.text(), "one\ntwo\nthree    fourfive");
    assert!(!c.text().contains('\r'));
}

#[test]
fn a_pasted_byte_order_mark_is_dropped() {
    let mut c = Composer::new();
    c.insert("\u{feff}作用abc");
    assert_eq!(c.text(), "作用abc");
    assert_eq!(c.cursor, c.text().len());
}

#[test]
fn a_saved_prompt_with_a_byte_order_mark_is_recalled_without_it() {
    let entry = Entry::from_record(Record {
        text: "\u{feff}ab\u{feff}cd".into(),
        pastes: vec![3..5, 8..10],
    });
    assert_eq!(entry.text, "abcd");
    let ranges: Vec<_> = entry.pastes.iter().map(|p| p.range.clone()).collect();
    assert_eq!(ranges, [0..2, 2..4]);
}

#[test]
fn text_from_the_editor_is_normalized_too() {
    // An editor that saves CRLF must not hand the Agent a literal CR.
    let mut c = Composer::new();
    c.set_text("alpha\r\nbeta\rgamma");
    assert_eq!(c.text(), "alpha\nbeta\ngamma");
    assert!(!c.text().contains('\r'));
    assert_eq!(c.cursor, c.text().len(), "the cursor sits at the end");
}

#[test]
fn paste_token_counts_follow_the_normalized_text() {
    let mut c = Composer::new();
    c.insert(&"line\r\n".repeat(TOKEN_LINES + 1));
    assert_eq!(c.pastes.len(), 1, "a long paste becomes one token");
    assert_eq!(c.text().matches('\n').count(), TOKEN_LINES + 1);
}

#[test]
fn typing_and_deleting_respect_graphemes() {
    let mut c = Composer::new();
    c.type_char('a');
    c.type_char('中');
    c.type_char('😀');
    c.end_gesture();
    assert_eq!(c.text(), "a中😀");
    c.backspace();
    assert_eq!(c.text(), "a中");
    c.backspace();
    assert_eq!(c.text(), "a");
    c.end_gesture();
    c.move_home();
    c.delete();
    assert_eq!(c.text(), "");
}

#[test]
fn multi_codepoint_graphemes_are_one_step() {
    let family = "👨‍👩‍👧‍👦";
    let mut c = composer(family);
    c.move_home();
    c.move_right();
    assert_eq!(c.cursor(), family.len());
    c.move_left();
    assert_eq!(c.cursor(), 0);
    c.delete();
    assert_eq!(c.text(), "");
}

#[test]
fn home_and_end_stay_on_the_current_line() {
    let mut c = composer("one\ntwo");
    assert_eq!(c.cursor(), 7);
    c.move_home();
    assert_eq!(c.cursor(), 4);
    c.move_end();
    assert_eq!(c.cursor(), 7);
    assert!(c.move_up());
    assert_eq!(c.cursor(), 3);
    c.move_home();
    assert_eq!(c.cursor(), 0);
    assert!(c.move_down());
    assert_eq!(c.cursor(), 4);
}

#[test]
fn vertical_movement_keeps_the_display_column() {
    let mut c = composer("abcdef\nxyz\nabcdef");
    move_to_start(&mut c);
    c.move_right();
    c.move_right();
    assert_eq!(c.cursor(), 2);
    assert!(c.move_down());
    assert_eq!(c.cursor(), 9);
    assert!(c.move_down());
    assert_eq!(c.cursor(), 13);
    assert!(c.move_up());
    assert_eq!(c.cursor(), 9);
}

#[test]
fn vertical_movement_clamps_to_short_lines_and_remembers_the_column() {
    let mut c = composer("abcdef\nxy\nabcdef");
    move_to_start(&mut c);
    c.move_right();
    c.move_right();
    c.move_right();
    assert_eq!(c.cursor(), 3);
    assert!(c.move_down());
    assert_eq!(c.cursor(), 9, "the short line ends at column 2");
    assert!(c.move_down());
    assert_eq!(c.cursor(), 13, "the preferred column is still 3");
}

#[test]
fn vertical_movement_reports_the_edges() {
    let mut c = composer("one\ntwo");
    assert!(!c.move_down());
    c.move_up();
    assert!(!c.move_up());
}

#[test]
fn word_motions_stop_at_word_boundaries() {
    let mut c = composer("alpha beta gamma");
    move_to_start(&mut c);
    c.move_word_right();
    assert_eq!(c.cursor(), 6);
    c.move_word_right();
    assert_eq!(c.cursor(), 11);
    c.move_word_right();
    assert_eq!(c.cursor(), 16);
    c.move_word_right();
    assert_eq!(c.cursor(), 16, "the end of the draft is a stop");
    c.move_word_left();
    assert_eq!(c.cursor(), 11);
    c.move_word_left();
    assert_eq!(c.cursor(), 6);
    c.move_word_left();
    assert_eq!(c.cursor(), 0);
}

#[test]
fn word_deletion_stops_at_the_previous_word_start() {
    let mut c = composer("alpha beta gamma");
    c.delete_word_left();
    assert_eq!(c.text(), "alpha beta ");
    c.delete_word_left();
    assert_eq!(c.text(), "alpha ");
    c.delete_word_left();
    assert_eq!(c.text(), "");
}

#[test]
fn line_deletion_is_bounded_by_the_line() {
    let mut c = composer("one\ntwo three");
    c.delete_to_line_start();
    assert_eq!(c.text(), "one\n");
    let mut c = composer("one\ntwo three");
    c.move_home();
    c.move_right();
    c.delete_to_line_end();
    assert_eq!(c.text(), "one\nt");
}

#[test]
fn undo_and_redo_restore_text_and_cursor() {
    let mut c = Composer::new();
    c.insert("hello");
    c.insert(" world");
    assert_eq!(c.text(), "hello world");
    assert!(c.undo());
    assert_eq!(c.text(), "hello");
    assert!(c.undo());
    assert_eq!(c.text(), "");
    assert!(!c.undo());
    assert!(c.redo());
    assert_eq!(c.text(), "hello");
    assert!(c.redo());
    assert_eq!(c.text(), "hello world");
    assert!(!c.redo());
}

#[test]
fn one_typing_gesture_is_one_undo_step() {
    let mut c = Composer::new();
    for ch in "typed".chars() {
        c.type_char(ch);
    }
    c.end_gesture();
    assert!(c.undo());
    assert_eq!(c.text(), "");
}

#[test]
fn large_paste_becomes_a_token_and_keeps_the_payload() {
    let payload = big_paste(40);
    let mut c = Composer::new();
    c.insert(&payload);
    assert_eq!(c.pastes().len(), 1);
    assert_eq!(c.display(), "[paste #1 +40 lines]");
    assert_eq!(c.text(), payload);
    assert_eq!(c.display_cursor(), c.display().len());
}

#[test]
fn backspace_removes_a_whole_paste_token() {
    let payload = big_paste(40);
    let mut c = Composer::new();
    c.insert("before ");
    c.insert(&payload);
    assert_eq!(c.text(), format!("before {payload}"));
    c.end_gesture();
    c.backspace();
    assert_eq!(c.text(), "before ");
    assert!(c.pastes().is_empty());
}

#[test]
fn deletion_never_leaves_half_a_paste() {
    let payload = big_paste(40);
    let mut c = Composer::new();
    c.insert(&payload);
    c.insert("tail");
    c.end_gesture();
    c.delete_word_left();
    assert!(c.pastes().is_empty());
    assert_eq!(c.text(), "");
}

#[test]
fn the_cursor_steps_over_a_paste_token() {
    let payload = big_paste(40);
    let mut c = Composer::new();
    c.insert(&payload);
    let end = c.text().len();
    assert_eq!(c.cursor(), end, "the cursor sits after the inserted token");
    c.end_gesture();
    c.move_left();
    assert_eq!(c.cursor(), 0);
    c.move_right();
    assert_eq!(c.cursor(), end);
}

#[test]
fn word_motion_steps_over_a_paste_token() {
    let payload = big_paste(40);
    let mut c = Composer::new();
    c.insert(&payload);
    let end = c.text().len();
    c.move_word_right();
    assert_eq!(c.cursor(), end);
    c.end_gesture();
    c.move_word_left();
    assert_eq!(c.cursor(), 0);
}

#[test]
fn small_pastes_stay_plain_text() {
    let mut c = Composer::new();
    c.insert("a short paste");
    assert!(c.pastes().is_empty());
    assert_eq!(c.display(), "a short paste");
}

#[test]
fn display_cursor_accounts_for_tokens() {
    let mut c = Composer::new();
    c.insert(&big_paste(40));
    c.insert("tail");
    assert_eq!(c.display(), "[paste #1 +40 lines]tail");
    assert_eq!(c.display_cursor(), c.display().len());
    c.end_gesture();
    c.move_home();
    assert_eq!(c.display_cursor(), 0);
    c.move_right();
    assert_eq!(c.display_cursor(), "[paste #1 +40 lines]".len());
}

#[test]
fn text_edits_shift_paste_ranges() {
    let payload = big_paste(40);
    let mut c = Composer::new();
    c.insert(&payload);
    let before = c.pastes()[0].range.clone();
    c.end_gesture();
    move_to_start(&mut c);
    c.insert("> ");
    assert_eq!(c.pastes()[0].range.start, before.start + 2);
    assert_eq!(c.text(), format!("> {payload}"));
}

#[test]
fn tokens_render_as_single_lines_for_movement() {
    let payload = big_paste(40);
    let mut c = composer("head\n");
    c.insert(&payload);
    c.insert("tail");
    assert_eq!(c.display(), "head\n[paste #1 +40 lines]tail");
    c.move_home();
    assert_eq!(c.cursor(), 5);
    assert!(!c.move_down(), "the token line is the last line");
    assert!(c.move_up());
    assert_eq!(c.cursor(), 0);
}

/// One long payload line, so a display offset equals a buffer offset in
/// the head and only the token shifts the tail.
fn pasted() -> Composer {
    let mut c = Composer::new();
    c.insert("before ");
    c.insert(&"x".repeat(TOKEN_CHARS + 1));
    c.insert("after");
    c
}

fn token_end(c: &Composer) -> usize {
    let token = c.pastes()[0].label(1);
    let shown = c.projection().text();
    shown.find(&token).expect("the paste shows as its token") + token.len()
}

#[test]
fn the_cell_after_a_token_maps_past_the_payload() {
    let c = pasted();
    assert_eq!(
        &c.text()[c.projection().raw(token_end(&c))..],
        "after",
        "the trailing edge is the position after the paste, not inside it"
    );
}

#[test]
fn move_end_and_typing_stay_after_the_trailing_text() {
    let mut c = pasted();
    c.move_end();
    let end = c.cursor();
    assert_eq!(end, c.text().len());
    c.type_char('!');
    assert!(c.text().ends_with("after!"), "{:?}", c.text());
    assert_eq!(c.pastes().len(), 1, "the payload stays one token");
}

#[test]
fn ctrl_e_and_end_keep_the_cursor_out_of_a_payload() {
    let mut c = pasted();
    c.move_home();
    assert_eq!(c.cursor(), 0);
    c.move_down();
    assert!(
        c.pastes()
            .iter()
            .all(|paste| !paste.range.contains(&c.cursor())),
        "the cursor never lands inside a payload"
    );
    c.move_end();
    assert_eq!(c.cursor(), c.text().len());
}

#[test]
fn a_recall_ends_the_typing_gesture() {
    let mut c = Composer::new();
    c.insert("first");
    assert_eq!(c.submit(), "first");
    c.type_char('d');
    c.type_char('r');
    c.type_char('a');
    c.type_char('f');
    c.type_char('t');
    assert!(c.history_prev(), "recall the submitted prompt");
    assert_eq!(c.text(), "first");
    c.type_char('!');
    assert_eq!(c.text(), "first!");
    assert!(c.undo(), "the edit after the recall is undoable");
    assert_eq!(
        c.text(),
        "first",
        "undo stops at the recalled draft, not the pre-recall typing"
    );
    assert!(c.undo());
    assert_eq!(
        c.text(),
        "",
        "the pre-recall typing stays its own step, ending where it began"
    );
}

#[test]
fn a_kill_does_not_swallow_the_typing_before_it() {
    let mut c = Composer::new();
    c.end_gesture();
    for ch in "alpha beta".chars() {
        c.type_char(ch);
    }
    c.delete_word_left();
    assert_eq!(c.text(), "alpha ");
    // First undo restores only the killed word; the typing stays put.
    assert!(c.undo());
    assert_eq!(c.text(), "alpha beta");
}

#[test]
fn a_word_delete_is_one_undoable_step() {
    let mut c = composer("alpha beta gamma");
    c.end_gesture();
    c.delete_word_left();
    assert_eq!(c.text(), "alpha beta ");
    assert!(c.undo());
    assert_eq!(c.text(), "alpha beta gamma");
}

#[test]
fn clear_is_undoable_and_keeps_earlier_undo_steps() {
    let mut c = composer("draft");
    c.insert(" more");
    c.clear();
    assert!(c.is_empty());
    assert!(c.undo(), "clearing the draft is itself an undo step");
    assert_eq!(c.text(), "draft more");
    assert!(c.undo(), "the typing before the clear is still undoable");
    assert_eq!(c.text(), "draft");
}

#[test]
fn submitted_prompts_are_recalled_newest_first() {
    let mut c = Composer::new();
    for prompt in ["first", "second"] {
        c.insert(prompt);
        assert_eq!(c.submit(), prompt);
    }
    assert!(c.is_empty());
    assert!(c.history_prev());
    assert_eq!(c.text(), "second");
    assert!(c.history_prev());
    assert_eq!(c.text(), "first");
    assert!(!c.history_prev());
    assert!(c.history_next());
    assert_eq!(c.text(), "second");
    assert!(c.history_next());
    assert_eq!(c.text(), "");
    assert!(!c.history_next());
}

#[test]
fn recall_restores_the_live_draft() {
    let mut c = Composer::new();
    c.insert("submitted");
    c.submit();
    c.insert("work in progress");
    assert!(c.history_prev());
    assert_eq!(c.text(), "submitted");
    assert!(c.history_next());
    assert_eq!(c.text(), "work in progress");
}

#[test]
fn vertical_motion_never_splits_a_wide_character() {
    let mut c = composer("ab中d\nc中");
    assert!(c.move_up());
    assert_eq!(c.cursor(), 2);
    assert!(c.move_down());
    assert_eq!(c.cursor(), c.text().len());
    c.move_home();
    assert_eq!(&c.text()[c.cursor()..], "c中");
}

#[test]
fn empty_submissions_are_not_recorded_in_history() {
    let mut c = Composer::new();
    c.insert("   ");
    c.submit();
    assert!(!c.history_prev());
}

#[test]
fn shift_arrows_extend_shrink_reverse_and_never_split_graphemes() {
    let mut c = composer("a中e\u{301}👨‍👩‍👧‍👦z");
    c.extend_selection(Composer::move_left);
    assert_eq!(c.selected_text(), Some("z"));
    c.extend_selection(Composer::move_left);
    assert_eq!(c.selected_text(), Some("👨‍👩‍👧‍👦z"));
    c.extend_selection(Composer::move_right);
    assert_eq!(c.selected_text(), Some("z"));
    c.extend_selection(Composer::move_right);
    assert!(c.selection().is_none());
    c.place_cursor(1, false);
    c.extend_selection(Composer::move_left);
    assert_eq!(c.selected_text(), Some("a"));
    c.extend_selection(Composer::move_right);
    c.extend_selection(Composer::move_right);
    assert_eq!(c.selected_text(), Some("中"));
    c.move_right();
    assert_eq!(c.cursor(), "a中".len());
    assert!(c.selection().is_none());
}

#[test]
fn typing_pasting_newline_and_delete_replace_selection_in_one_undo_step() {
    for operation in 0..4 {
        let mut c = composer("one中two");
        c.place_cursor(3, false);
        c.place_cursor(6, true);
        match operation {
            0 => c.type_char('X'),
            1 => c.insert("X\nY"),
            2 => c.newline(),
            _ => c.backspace(),
        }
        assert_eq!(
            c.text(),
            ["oneXtwo", "oneX\nYtwo", "one\ntwo", "onetwo"][operation]
        );
        assert!(c.selection().is_none());
        assert!(c.undo());
        assert_eq!(c.text(), "one中two");
        assert_eq!(c.selected_text(), Some("中"));
        assert!(c.redo());
        assert!(c.selection().is_none());
    }
}

#[test]
fn paste_payload_is_selected_replaced_and_restored_as_an_atomic_chip() {
    let mut c = composer("prefix ");
    let payload = "line\n".repeat(12);
    c.insert(&payload);
    c.extend_selection(Composer::move_left);
    assert_eq!(c.selected_text(), Some(payload.as_str()));
    c.type_char('X');
    assert_eq!(c.text(), "prefix X");
    assert!(c.pastes().is_empty());
    c.undo();
    assert_eq!(c.pastes().len(), 1);
    assert_eq!(c.selected_text(), Some(payload.as_str()));
}

#[test]
fn selecting_in_a_recalled_prompt_keeps_the_draft_to_return_to() {
    let mut c = composer("first");
    c.submit();
    c.type_char('d');
    assert!(c.history_prev());
    c.extend_selection(Composer::move_left);
    c.place_cursor(0, false);
    assert!(c.history_next());
    assert_eq!(c.text(), "d");
}

mod undo_gesture_tests {
    use super::*;

    /// Typing, then undo, then redo: the ordinary editing loop must work
    /// without the caller having to close the gesture first.
    #[test]
    fn type_undo_redo_is_one_round_trip() {
        let mut c = Composer::new();
        for ch in "word".chars() {
            c.type_char(ch);
        }
        assert!(c.undo(), "undo after typing must do something");
        assert_eq!(c.text(), "");
        assert!(c.redo());
        assert_eq!(c.text(), "word");
    }

    /// An undo that closes a live gesture must not also swallow the earlier
    /// step: one Ctrl+Z after two separate words removes the second word.
    #[test]
    fn undo_closes_the_gesture_and_takes_one_step() {
        let mut c = Composer::new();
        for ch in "one ".chars() {
            c.type_char(ch);
        }
        c.end_gesture();
        for ch in "two".chars() {
            c.type_char(ch);
        }
        assert!(c.undo());
        assert_eq!(c.text(), "one ");
        assert!(c.undo());
        assert_eq!(c.text(), "");
        assert!(c.redo());
        assert_eq!(c.text(), "one ");
    }

    #[test]
    fn undo_after_a_paste_removes_the_whole_paste() {
        let mut c = Composer::new();
        c.type_char('a');
        c.end_gesture();
        c.insert("pasted");
        assert!(c.undo());
        assert_eq!(c.text(), "a");
        assert!(c.redo());
        assert_eq!(c.text(), "apasted");
    }

    #[test]
    fn forward_delete_after_pasting_or_typing_is_a_separate_undo_step() {
        for typed in [false, true] {
            let mut c = Composer::new();
            if typed {
                for ch in "abc".chars() {
                    c.type_char(ch);
                }
            } else {
                c.insert("abc");
            }
            c.move_home();
            c.delete();
            assert_eq!(c.text(), "bc");
            assert_eq!(c.cursor(), 0);
            assert!(c.undo());
            assert_eq!(c.text(), "abc");
            assert_eq!(c.cursor(), 0);
            assert!(c.undo());
            assert!(c.is_empty());
            assert!(!c.undo());
            assert!(c.redo());
            assert_eq!(c.text(), "abc");
            assert!(c.redo());
            assert_eq!(c.text(), "bc");
            assert_eq!(c.cursor(), 0);
            assert!(!c.redo());
        }
    }

    #[test]
    fn forward_delete_after_undo_discards_the_redo_branch() {
        let mut c = Composer::new();
        c.insert("abc");
        c.type_char('x');
        assert!(c.undo());
        assert_eq!(c.text(), "abc");
        c.move_home();
        c.delete();
        assert_eq!(c.text(), "bc");
        assert!(!c.redo());
        assert!(c.undo());
        assert_eq!(c.text(), "abc");
        assert!(c.redo());
        assert_eq!(c.text(), "bc");
        assert!(!c.redo());
    }

    #[test]
    fn forward_delete_at_the_end_preserves_redo_without_an_edit() {
        let mut c = Composer::new();
        c.insert("abc");
        c.type_char('x');
        assert!(c.undo());
        assert_eq!(c.text(), "abc");
        let version = c.version();
        c.delete();
        assert_eq!(c.text(), "abc");
        assert_eq!(c.cursor(), 3);
        assert_eq!(c.version(), version);
        assert!(c.redo());
        assert_eq!(c.text(), "abcx");
        assert!(c.undo());
        assert_eq!(c.text(), "abc");
        assert!(c.undo());
        assert!(c.is_empty());
        assert!(!c.undo());
    }

    #[test]
    fn forward_delete_restores_preloaded_graphemes_and_cursor() {
        for grapheme in ["中", "e\u{301}", "👨‍👩‍👧‍👦"] {
            let text = format!("a{grapheme}z");
            let mut c = Composer::new();
            c.set_text(&text);
            c.place_cursor(1, false);
            c.delete();
            assert_eq!(c.text(), "az");
            assert_eq!(c.cursor(), 1);
            assert!(c.undo());
            assert_eq!(c.text(), text);
            assert_eq!(c.cursor(), 1);
            assert!(!c.undo());
            assert!(c.redo());
            assert_eq!(c.text(), "az");
            assert_eq!(c.cursor(), 1);
            assert!(!c.redo());
        }
    }

    #[test]
    fn forward_delete_restores_a_whole_paste_chip_and_its_selection() {
        let payload = "line\n".repeat(12);
        for selected in [false, true] {
            let mut c = Composer::new();
            c.set_text("head ");
            c.insert(&payload);
            c.insert(" tail");
            c.place_cursor(5, false);
            if selected {
                c.place_cursor(5 + payload.len(), true);
            }
            let cursor = c.cursor();
            let anchor = c.anchor;
            let pastes = c.pastes().to_vec();
            c.delete();
            assert_eq!(c.text(), "head  tail");
            assert_eq!(c.cursor(), 5);
            assert!(c.selection().is_none());
            assert!(c.pastes().is_empty());
            assert!(c.undo());
            assert_eq!(c.text(), format!("head {payload} tail"));
            assert_eq!(c.cursor(), cursor);
            assert_eq!(c.anchor, anchor);
            assert_eq!(c.pastes(), pastes);
            assert!(c.undo());
            assert_eq!(c.text(), format!("head {payload}"));
            assert!(c.redo());
            assert_eq!(c.text(), format!("head {payload} tail"));
            assert_eq!(c.cursor(), cursor);
            assert_eq!(c.anchor, anchor);
            assert_eq!(c.pastes(), pastes);
            assert!(c.redo());
            assert_eq!(c.text(), "head  tail");
            assert_eq!(c.cursor(), 5);
            assert!(c.selection().is_none());
            assert!(c.pastes().is_empty());
        }
    }

    #[test]
    fn undo_after_a_kill_restores_the_killed_text() {
        let mut c = Composer::new();
        for ch in "keep this".chars() {
            c.type_char(ch);
        }
        c.end_gesture();
        c.delete_word_left();
        assert_eq!(c.text(), "keep ");
        assert!(c.undo());
        assert_eq!(c.text(), "keep this");
    }

    #[test]
    fn undo_after_a_clear_restores_the_draft() {
        let mut c = Composer::new();
        for ch in "draft".chars() {
            c.type_char(ch);
        }
        c.end_gesture();
        c.clear();
        assert_eq!(c.text(), "");
        assert!(c.undo());
        assert_eq!(c.text(), "draft");
    }

    /// Redo must not resurrect a typing gesture either: after undo + new
    /// typing, the old redo branch is gone.
    #[test]
    fn typing_after_undo_drops_the_redo_branch() {
        let mut c = Composer::new();
        for ch in "ab".chars() {
            c.type_char(ch);
        }
        assert!(c.undo());
        c.type_char('c');
        assert!(!c.redo(), "the abandoned branch is not reachable");
        assert_eq!(c.text(), "c");
    }
}
