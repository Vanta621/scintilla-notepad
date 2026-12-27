use super::*;

#[test]
fn typing_groups_and_undo_redo() {
    let mut b = EditorBuffer::new("");
    for c in "hello world".chars() {
        b.type_char(c);
    }
    assert_eq!(b.text(), "hello world");
    b.undo();
    assert_eq!(b.text(), "hello ");
    b.undo();
    assert_eq!(b.text(), "");
    assert!(!b.can_undo());
    b.redo();
    assert_eq!(b.text(), "hello ");
    b.redo();
    assert_eq!(b.text(), "hello world");
}

#[test]
fn backspace_groups() {
    let mut b = EditorBuffer::new("abcdef");
    b.collapse(6);
    b.backspace();
    b.backspace();
    b.backspace();
    assert_eq!(b.text(), "abc");
    b.undo();
    assert_eq!(b.text(), "abcdef");
}

#[test]
fn stale_range_beyond_end_clamps_instead_of_panicking() {
    let mut b = EditorBuffer::new("abc");
    b.ime_commit(Some((100, 110)), "x");
    assert_eq!(b.text(), "abcx");
    b.undo();
    assert_eq!(b.text(), "abc");
    b.ime_commit(Some((110, 100)), "y");
    assert_eq!(b.text(), "abcy");
}

#[test]
fn insert_text_is_single_undo_step() {
    let mut b = EditorBuffer::new("x");
    b.collapse(1);
    b.insert_text("pasted\r\ntext");
    assert_eq!(b.text(), "xpasted\ntext");
    b.undo();
    assert_eq!(b.text(), "x");
}

#[test]
fn correct_word_merges_into_typing_undo_step() {
    let mut b = EditorBuffer::new("");
    for c in "teh ".chars() {
        b.type_char(c);
    }
    assert_eq!(b.text(), "teh ");
    b.correct_word((0, 3), "the");
    assert_eq!(b.text(), "the ");
    assert_eq!(b.cursor(), 3);
    // One undo removes the correction together with the typing.
    b.undo();
    assert_eq!(b.text(), "");
    b.redo();
    assert_eq!(b.text(), "the ");
    // A second correction of the same word merges into the same
    // original typing step again.
    b.correct_word((0, 3), "tha");
    assert_eq!(b.text(), "tha ");
    b.undo();
    assert_eq!(b.text(), "");
}

#[test]
fn random_op_sequences_preserve_invariants_and_undo_roundtrip() {
    let initial = "alpha beta\ngamma delta\n\nepsilon zeta";
    let mut b = EditorBuffer::new(initial);
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    let type_chars = ['a', 'b', ' ', '\n', '.', '_'];
    for _ in 0..600 {
        match next() % 22 {
            0 => {
                let c = type_chars[next() % type_chars.len()];
                b.type_char(c);
            }
            1 => b.insert_text("xy"),
            2 => {
                let _ = b.backspace();
            }
            3 => {
                let _ = b.delete();
            }
            4 => {
                let _ = b.delete_word_before();
            }
            5 => {
                let _ = b.delete_word_after();
            }
            6 => b.move_left(false),
            7 => b.move_right(true),
            8 => b.move_word_left(false),
            9 => b.move_word_right(true),
            10 => b.move_up(false, None),
            11 => b.move_down(true, None),
            12 => b.move_home(false, None),
            13 => b.move_end(true, None),
            14 => b.move_page(false, None, 3, next() % 2 == 0),
            15 => b.move_paragraph_up(next() % 2 == 0),
            16 => b.move_paragraph_down(next() % 2 == 0),
            17 => {
                let _ = b.delete_to_line_start();
            }
            18 => {
                let _ = b.delete_to_line_end();
            }
            19 => {
                b.toggle_overwrite();
            }
            20 => {
                let _ = b.undo();
            }
            _ => {
                let _ = b.redo();
            }
        }
        let len = b.len_chars();
        assert!(b.cursor() <= len, "caret out of bounds");
        assert!(b.selection_anchor() <= len, "anchor out of bounds");
        let (s, e) = b.selection();
        assert!(s <= e && e <= len, "selection out of bounds");
    }
    let final_text = b.text();
    while !b.undo_stack.is_empty() {
        b.undo();
    }
    assert_eq!(b.text(), initial, "undo-all must restore initial text");
    while !b.redo_stack.is_empty() {
        b.redo();
    }
    assert_eq!(b.text(), final_text, "redo-all must restore final text");
}

#[test]
fn delete_to_line_boundaries() {
    let mut b = EditorBuffer::new("abc\ndef\nghi");
    b.collapse(6);
    b.delete_to_line_start();
    assert_eq!(b.text(), "abc\nf\nghi");
    assert_eq!(b.cursor(), 4);
    b.delete_to_line_end();
    assert_eq!(b.text(), "abc\n\nghi");
    assert_eq!(b.cursor(), 4);
    b.delete_to_line_start();
    assert_eq!(b.text(), "abc\n\nghi");
    b.collapse(9);
    b.delete_to_line_end();
    assert_eq!(b.text(), "abc\n\nghi");
    b.set_selection(5, 8);
    b.delete_to_line_end();
    assert_eq!(b.text(), "abc\n\n");
}

#[test]
fn overwrite_typing_replaces_grapheme() {
    let mut b = EditorBuffer::new("abc\ndef");
    assert!(!b.overwrite_mode());
    assert!(b.toggle_overwrite());
    b.collapse(1);
    b.type_char('X');
    assert_eq!(b.text(), "aXc\ndef");
    assert_eq!(b.cursor(), 2);
    b.collapse(3);
    b.type_char('Y');
    assert_eq!(b.text(), "aXcY\ndef");
    assert!(!b.toggle_overwrite());
    b.collapse(0);
    b.type_char('Z');
    assert_eq!(b.text(), "ZaXcY\ndef");
    let mut b = EditorBuffer::new("abc");
    b.toggle_overwrite();
    b.collapse(1);
    b.ime_commit(None, "X");
    assert_eq!(b.text(), "aXc");
    assert_eq!(b.cursor(), 2);
}

#[test]
fn replace_all_single_undo() {
    let mut b = EditorBuffer::new("x x x");
    b.replace_all(&[(0, 1), (2, 3), (4, 5)], "yy");
    assert_eq!(b.text(), "yy yy yy");
    b.undo();
    assert_eq!(b.text(), "x x x");
    b.redo();
    assert_eq!(b.text(), "yy yy yy");
}

#[test]
fn ime_commit_does_not_keep_marked_range() {
    let mut b = EditorBuffer::new("");
    b.ime_commit(None, "a");
    b.ime_commit(None, "b");
    b.ime_commit(None, "c");
    assert_eq!(b.text(), "abc");
    assert_eq!(b.marked_range(), None);
}

#[test]
fn replay_commit_stream_then_backspace() {
    let mut b = EditorBuffer::new("ab\ncd");
    b.collapse(1);
    for c in "XYZ ".chars() {
        b.ime_commit(None, &c.to_string());
    }
    assert_eq!(b.text(), "aXYZ b\ncd");
    for _ in 0..4 {
        b.backspace();
    }
    assert_eq!(b.text(), "ab\ncd");
    b.ime_commit(None, "Q");
    assert_eq!(b.text(), "aQb\ncd");
}

#[test]
fn replay_composition_then_commit() {
    let mut b = EditorBuffer::new("");
    b.ime_replace(None, "h");
    b.ime_replace(None, "he");
    b.ime_commit(None, "he");
    b.ime_replace(None, "l");
    b.ime_commit(None, "l");
    b.ime_replace(None, "lo");
    b.ime_commit(None, "lo");
    assert_eq!(b.text(), "hello");
}

#[test]
fn backspace_clears_marked_range() {
    let mut b = EditorBuffer::new("");
    b.ime_replace(None, "ab");
    assert_eq!(b.marked_range(), Some((0, 2)));
    b.backspace();
    assert_eq!(b.text(), "a");
    assert_eq!(b.marked_range(), None);
}

#[test]
fn ime_replace_merges_composition() {
    let mut b = EditorBuffer::new("");
    b.ime_replace(None, "h");
    b.ime_replace(None, "he");
    b.ime_replace(None, "hello");
    assert_eq!(b.text(), "hello");
    b.undo();
    assert_eq!(b.text(), "");
}

#[test]
fn preview_collapses_and_truncates() {
    assert_eq!(live_preview("  a\n b\t c  ", 90), "a b c");
    let truncated = live_preview("one two three four", 7);
    assert!(truncated.starts_with("one two"));
    assert!(truncated.ends_with('…'));
    let b = EditorBuffer::new("Apple, Banana,\nGrapes");
    assert_eq!(b.live_tab_preview(90), "Apple, Banana, Grapes");
}

#[test]
fn ctrl_delete_word() {
    let mut b = EditorBuffer::new("foo bar");
    b.collapse(4);
    b.delete_word_after();
    assert_eq!(b.text(), "foo ");
    b.undo();
    assert_eq!(b.text(), "foo bar");
    b.collapse(7);
    b.delete_word_before();
    assert_eq!(b.text(), "foo ");
}

#[test]
fn utf16_conversion_roundtrip() {
    let b = EditorBuffer::new("a🙂漢z");
    assert_eq!(b.char_to_utf16(2), 3);
    assert_eq!(b.utf16_to_char(3), 2);
    assert_eq!(b.char_to_utf16(4), 5);
}

#[test]
fn counts() {
    let b = EditorBuffer::new("one two\nthree  four");
    assert_eq!(b.len_chars(), 19);
    assert_eq!(b.word_count(), Some(4));
}

#[test]
fn empty_replace_preserves_redo_and_adds_no_undo_step() {
    let mut b = EditorBuffer::new("abc");
    b.collapse(3);
    b.type_char('d');
    assert_eq!(b.text(), "abcd");
    b.undo();
    assert_eq!(b.text(), "abc");
    assert!(b.can_redo());
    b.ime_commit(None, "");
    assert!(b.can_redo());
    b.insert_text("");
    assert!(b.can_redo());
    assert_eq!(b.text(), "abc");
    assert_eq!(b.cursor(), 3);
    b.redo();
    assert_eq!(b.text(), "abcd");
    b.undo();
    assert_eq!(b.text(), "abc");
    assert!(!b.can_undo());
}

#[test]
fn replace_all_with_dotcapital_ranges() {
    let mut b = EditorBuffer::new("İİa");
    b.replace_all(&[(2, 3)], "x");
    assert_eq!(b.text(), "İİx");
    b.undo();
    assert_eq!(b.text(), "İİa");
    b.redo();
    assert_eq!(b.text(), "İİx");
}

#[test]
fn mouse_selection_clears_marked_range() {
    let mut b = EditorBuffer::new("hello");
    b.ime_replace(None, "he");
    assert_eq!(b.marked_range(), Some((0, 2)));
    b.set_selection(3, 4);
    assert_eq!(b.marked_range(), None);

    let mut b = EditorBuffer::new("hello");
    b.ime_replace(None, "he");
    assert_eq!(b.marked_range(), Some((0, 2)));
    b.extend_selection_to(4);
    assert_eq!(b.marked_range(), None);
}

#[test]
fn ime_selection_preserves_marked_and_merges_undo() {
    let mut b = EditorBuffer::new("");
    b.ime_replace(None, "h");
    b.set_ime_selection(0, 1);
    assert_eq!(b.marked_range(), Some((0, 1)));
    assert_eq!(b.selection(), (0, 1));
    b.ime_replace(None, "he");
    b.set_ime_selection(0, 2);
    assert_eq!(b.marked_range(), Some((0, 2)));
    b.ime_replace(None, "hel");
    assert_eq!(b.text(), "hel");
    assert_eq!(b.marked_range(), Some((0, 3)));
    b.undo();
    assert_eq!(b.text(), "");
    assert!(!b.can_undo());
    b.redo();
    assert_eq!(b.text(), "hel");
}

#[test]
fn undo_stack_is_unbounded() {
    let mut b = EditorBuffer::new("");
    // One transaction per word+space group (type_char merges the
    // whitespace into the word chunk, then ends the group).
    for _ in 0..250 {
        b.type_char('a');
        b.type_char(' ');
    }
    let mut undos = 0usize;
    while b.undo() {
        undos += 1;
    }
    assert_eq!(undos, 250, "undo history must not evict steps");
}

#[test]
fn indent_and_dedent_multiline_in_single_undo_steps() {
    let mut b = EditorBuffer::new("alpha\nbeta\ngamma");
    // Select across alpha and beta (trailing newline excluded).
    b.set_selection(2, 11);
    b.indent_lines();
    assert_eq!(b.text(), "\talpha\n\tbeta\ngamma");
    assert_eq!(b.selection(), (3, 13));

    assert!(b.dedent_lines());
    assert_eq!(b.text(), "alpha\nbeta\ngamma");
    assert_eq!(b.selection(), (2, 11));

    // Single undo restores the indented state; second restores original.
    b.undo();
    assert_eq!(b.text(), "\talpha\n\tbeta\ngamma");
    b.undo();
    assert_eq!(b.text(), "alpha\nbeta\ngamma");
    assert!(!b.can_undo());

    // Dedent strips up to 4 spaces on single line without selection.
    let mut s = EditorBuffer::new("      hi");
    s.collapse(6);
    assert!(s.dedent_lines());
    assert_eq!(s.text(), "  hi");
    assert_eq!(s.cursor(), 2);
}

#[test]
fn move_lines_up_and_down_handles_eof_without_newline() {
    let mut b = EditorBuffer::new("one\ntwo\nthree");
    b.collapse(10); // inside "three" (no trailing '\n')
    assert!(b.move_lines_up());
    assert_eq!(b.text(), "one\nthree\ntwo");
    assert_eq!(b.cursor(), 6);
    assert!(b.move_lines_down());
    assert_eq!(b.text(), "one\ntwo\nthree");
    assert_eq!(b.cursor(), 10);
    assert!(!b.move_lines_down(), "already at last line");

    b.undo();
    assert_eq!(b.text(), "one\nthree\ntwo");
    b.undo();
    assert_eq!(b.text(), "one\ntwo\nthree");
}

#[test]
fn duplicate_line_and_selection_are_single_undo() {
    let mut b = EditorBuffer::new("first\nsecond");
    b.collapse(8); // "se|cond"
    b.duplicate_selection_or_line();
    assert_eq!(b.text(), "first\nsecond\nsecond");
    assert_eq!(b.cursor(), 15); // "se|cond" on the copy
    b.undo();
    assert_eq!(b.text(), "first\nsecond");

    b.set_selection(0, 5);
    b.duplicate_selection_or_line();
    assert_eq!(b.text(), "firstfirst\nsecond");
    assert_eq!(b.selection(), (5, 10));
    b.undo();
    assert_eq!(b.text(), "first\nsecond");
}
